// src/tests/gitlab_tests.rs
// Unit tests for gitlab.rs — authenticated_remote URL formatting,
// group resolution, find_project exact-match logic, ensure_project
// idempotency, and required headers.

#[cfg(test)]
mod tests {
    use crate::gitlab::GitLabClient;
    use serde_json::json;
    use wiremock::matchers::{header, method, path, path_regex};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// The gitlab crate calls GET /api/v4/user during build_async() to
    /// validate the token. Call this before any new_with_base() invocation.
    async fn mock_auth(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": 1, "username": "test-user" })),
            )
            .mount(server)
            .await;
    }

    async fn client_for(server: &MockServer) -> GitLabClient {
        mock_auth(server).await;
        GitLabClient::new_with_base(
            "gitlab.example.com",
            "test-group",
            "test-token",
            &server.uri(),
        )
        .await
        .unwrap()
    }

    // ── authenticated_remote ──────────────────────────────────────────────────

    #[tokio::test]
    async fn authenticated_remote_injects_token_into_https_url() {
        let server = MockServer::start().await;
        mock_auth(&server).await;
        let c = GitLabClient::new_with_base(
            "gitlab.com",
            "my-group",
            "glpat-abc123",
            &server.uri(),
        )
        .await
        .unwrap();
        assert_eq!(
            c.authenticated_remote("https://gitlab.com/my-group/my-repo.git"),
            "https://oauth2:glpat-abc123@gitlab.com/my-group/my-repo.git"
        );
    }

    #[tokio::test]
    async fn authenticated_remote_self_hosted_https() {
        let server = MockServer::start().await;
        mock_auth(&server).await;
        let c = GitLabClient::new_with_base(
            "git.example.internal",
            "devops",
            "secret",
            &server.uri(),
        )
        .await
        .unwrap();
        assert_eq!(
            c.authenticated_remote(
                "https://git.example.internal/devops/infra.git"
            ),
            "https://oauth2:secret@git.example.internal/devops/infra.git"
        );
    }

    #[tokio::test]
    async fn authenticated_remote_local_path_returned_as_is() {
        let server = MockServer::start().await;
        mock_auth(&server).await;
        let c = GitLabClient::new_with_base("gitlab.com", "org", "tok", &server.uri())
            .await
            .unwrap();
        let local = "/tmp/repos/target.git";
        assert_eq!(c.authenticated_remote(local), local);
    }

    #[tokio::test]
    async fn authenticated_remote_contains_oauth2_prefix() {
        let server = MockServer::start().await;
        mock_auth(&server).await;
        let c =
            GitLabClient::new_with_base("gitlab.com", "org", "mytoken", &server.uri())
                .await
                .unwrap();
        let url = c.authenticated_remote("https://gitlab.com/org/repo.git");
        assert!(url.contains("oauth2:mytoken@"));
    }

    #[tokio::test]
    async fn authenticated_remote_embeds_token_verbatim() {
        let server = MockServer::start().await;
        mock_auth(&server).await;
        let token = "glpat-ABC123_xyz-456";
        let c = GitLabClient::new_with_base("gitlab.com", "org", token, &server.uri())
            .await
            .unwrap();
        assert!(c
            .authenticated_remote("https://gitlab.com/org/repo.git")
            .contains(token));
    }

    // ── resolve_group_id ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn resolve_group_id_parses_response() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/[^/]+$"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({ "id": 99, "full_path": "test-group" }),
                ),
            )
            .mount(&server)
            .await;

        let id = client_for(&server).await.resolve_group_id().await.unwrap();
        assert_eq!(id, 99);
    }

    #[tokio::test]
    async fn resolve_group_id_surfaces_404() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/[^/]+$"))
            .respond_with(
                ResponseTemplate::new(404).set_body_string("Not Found"),
            )
            .mount(&server)
            .await;

        let err = client_for(&server)
            .await
            .resolve_group_id()
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("404") || msg.contains("Could not resolve"),
            "got: {msg}"
        );
    }

    #[tokio::test]
    async fn resolve_group_id_surfaces_401() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/[^/]+$"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        assert!(client_for(&server).await.resolve_group_id().await.is_err());
    }

    // ── find_project ──────────────────────────────────────────────────────────

    #[tokio::test]
    async fn find_project_returns_none_for_empty_list() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/\d+/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;

        assert!(client_for(&server)
            .await
            .find_project(1, "nonexistent")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn find_project_returns_exact_match_only() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path_regex(r"^/api/v4/groups/\d+/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 1, "path": "my-repo",      "ssh_url_to_repo": "git@g/my-repo.git",      "http_url_to_repo": "https://g/my-repo.git" },
                { "id": 2, "path": "my-repo-fork", "ssh_url_to_repo": "git@g/my-repo-fork.git", "http_url_to_repo": "https://g/my-repo-fork.git" }
            ]))).mount(&server).await;

        let result = client_for(&server)
            .await
            .find_project(1, "my-repo")
            .await
            .unwrap();
        assert_eq!(result.unwrap().path, "my-repo");
    }

    #[tokio::test]
    async fn find_project_returns_none_when_no_exact_match() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path_regex(r"^/api/v4/groups/\d+/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 2, "path": "my-repo-fork", "ssh_url_to_repo": "git@g/my-repo-fork.git", "http_url_to_repo": "https://g/my-repo-fork.git" }
            ]))).mount(&server).await;

        assert!(client_for(&server)
            .await
            .find_project(1, "my-repo")
            .await
            .unwrap()
            .is_none());
    }

    // ── ensure_project ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn ensure_project_returns_existing_without_post() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path_regex(r"^/api/v4/groups/\d+/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 7, "path": "existing-repo", "ssh_url_to_repo": "git@g/existing-repo.git", "http_url_to_repo": "https://g/existing-repo.git" }
            ]))).mount(&server).await;

        // POST must never fire
        Mock::given(method("POST"))
            .and(path("/api/v4/projects"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let project = client_for(&server)
            .await
            .ensure_project(1, "existing-repo", "private")
            .await
            .unwrap();
        assert_eq!(project.id, 7);
    }

    #[tokio::test]
    async fn ensure_project_posts_when_project_missing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/\d+/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v4/projects"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 55, "path": "new-repo",
                "ssh_url_to_repo": "git@g/new-repo.git",
                "http_url_to_repo": "https://g/new-repo.git"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let project = client_for(&server)
            .await
            .ensure_project(1, "new-repo", "private")
            .await
            .unwrap();
        assert_eq!(project.id, 55);
    }

    #[tokio::test]
    async fn ensure_project_propagates_post_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/\d+/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v4/projects"))
            .respond_with(
                ResponseTemplate::new(403).set_body_string("Forbidden"),
            )
            .mount(&server)
            .await;

        let err = client_for(&server)
            .await
            .ensure_project(1, "blocked", "private")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("403")
                || err.to_string().contains("Failed to create"),
            "got: {err}"
        );
    }

    // ── PRIVATE-TOKEN header ──────────────────────────────────────────────────

    #[tokio::test]
    async fn requests_send_private_token_header() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/[^/]+$"))
            .and(header("PRIVATE-TOKEN", "test-token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": 1, "full_path": "g" })),
            )
            .expect(1)
            .mount(&server)
            .await;

        client_for(&server).await.resolve_group_id().await.unwrap();
    }
}
