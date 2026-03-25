// src/tests/github_tests.rs
// Unit tests for github.rs — pagination, field mapping, error handling,
// and required HTTP headers. Uses wiremock to intercept HTTP calls.
//
// Octocrab's Repository model requires at minimum: id (u64), name (String),
// and url (Url). All other fields are Option<_>.

#[cfg(test)]
mod tests {
    use crate::github::GitHubClient;
    use serde_json::json;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn client_for(server: &MockServer, org: &str) -> GitHubClient {
        GitHubClient::new_with_base(org, "ghp_test_token", &server.uri())
            .expect("client creation should succeed")
    }

    /// Minimal repository JSON that satisfies octocrab's Repository model.
    /// `id` and `url` are non-optional in the model; all other fields are Option.
    fn repo_json(id: u64, name: &str) -> serde_json::Value {
        json!({
            "id":           id,
            "name":         name,
            "url":          format!("https://api.github.com/repos/test-org/{}", name),
            "ssh_url":      format!("git@github.com:test-org/{}.git", name),
            "clone_url":    format!("https://github.com/test-org/{}.git", name),
            "archived":     false,
            "private":      false,
            "default_branch": "main"
        })
    }

    // ── Single page ───────────────────────────────────────────────────────────

    #[tokio::test]
    async fn parses_single_page_correctly() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                repo_json(1, "alpha"),
                repo_json(2, "beta")
            ])))
            .mount(&server)
            .await;

        let repos = client_for(&server, "test-org")
            .await
            .list_repos_via_api()
            .await
            .unwrap();
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name, "alpha");
        assert_eq!(repos[1].name, "beta");
    }

    // ── Pagination ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn walks_multiple_pages() {
        let server = MockServer::start().await;
        // Use per_page=3 so we don't need to synthesise 100-item pages.
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                repo_json(1, "r1"),
                repo_json(2, "r2"),
                repo_json(3, "r3")
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([repo_json(4, "r4")])),
            )
            .mount(&server)
            .await;

        let repos = client_for(&server, "test-org")
            .await
            .list_repos_via_api_paged(3)
            .await
            .unwrap();
        assert_eq!(repos.len(), 4);
        let names: Vec<_> = repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["r1", "r2", "r3", "r4"]);
    }

    #[tokio::test]
    async fn stops_on_empty_first_page() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;

        let repos = client_for(&server, "test-org")
            .await
            .list_repos_via_api()
            .await
            .unwrap();
        assert!(repos.is_empty());
    }

    // ── Field mapping ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn maps_all_fields_correctly() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "id":             99,
                "name":           "my-service",
                "url":            "https://api.github.com/repos/acme/my-service",
                "ssh_url":        "git@github.com:acme/my-service.git",
                "clone_url":      "https://github.com/acme/my-service.git",
                "archived":       true,
                "private":        true,
                "default_branch": "develop"
            }])))
            .mount(&server)
            .await;

        let repos = client_for(&server, "test-org")
            .await
            .list_repos_via_api()
            .await
            .unwrap();
        let r = &repos[0];
        assert_eq!(r.name, "my-service");
        assert_eq!(r.ssh_url, "git@github.com:acme/my-service.git");
        assert!(r.archived);
        assert!(r.private);
        assert_eq!(r.default_branch, "develop");
    }

    // ── HTTP errors ───────────────────────────────────────────────────────────

    #[tokio::test]
    async fn surfaces_401_as_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .respond_with(
                ResponseTemplate::new(401)
                    .set_body_json(json!({"message": "Bad credentials"})),
            )
            .mount(&server)
            .await;

        let err = client_for(&server, "test-org")
            .await
            .list_repos_via_api()
            .await
            .unwrap_err();
        // octocrab maps 4xx responses with a JSON body to Error::GitHub,
        // whose Display is "GitHub". Any of these strings indicate the error
        // was propagated correctly.
        let msg = err.to_string();
        assert!(
            msg.contains("401")
                || msg.contains("Unauthorized")
                || msg.contains("Bad credentials")
                || msg.contains("GitHub"),
            "error should surface auth failure; got: {msg}"
        );
    }

    #[tokio::test]
    async fn surfaces_403_as_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .respond_with(
                ResponseTemplate::new(403)
                    .set_body_json(json!({"message": "Forbidden"})),
            )
            .mount(&server)
            .await;

        assert!(client_for(&server, "test-org")
            .await
            .list_repos_via_api()
            .await
            .is_err());
    }

    // ── Required headers ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn sends_authorization_header() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(header("Authorization", "Bearer ghp_test_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;

        client_for(&server, "test-org")
            .await
            .list_repos_via_api()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn sends_github_api_version_header() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(header("X-GitHub-Api-Version", "2022-11-28"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;

        client_for(&server, "test-org")
            .await
            .list_repos_via_api()
            .await
            .unwrap();
    }
}
