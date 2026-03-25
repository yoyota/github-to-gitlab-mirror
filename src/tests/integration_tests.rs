// src/tests/integration_tests.rs
// End-to-end integration tests.
//
// Each test wires all layers together:
//   - wiremock HTTP server stands in for GitHub and GitLab APIs
//   - Real git subprocesses run against local bare repositories
//   - Full Migrator::run() pipeline executes
//
// These are the only tests that touch the filesystem and spawn processes.

#[cfg(test)]
mod tests {
    use crate::{config::Config, migrator::Migrator};
    use serde_json::json;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path, path_regex, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn make_bare_repo(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let repo = dir.join(format!("{}.git", name));
        std::process::Command::new("git")
            .args(["init", "--bare", repo.to_str().unwrap()])
            .output()
            .expect("git init --bare failed");
        repo
    }

    fn make_source_repo(
        dir: &std::path::Path,
        name: &str,
    ) -> std::path::PathBuf {
        let repo = dir.join(format!("{}.git", name));
        std::process::Command::new("git")
            .args(["init", "--bare", repo.to_str().unwrap()])
            .output()
            .expect("git init --bare failed");

        let scratch = dir.join(format!("{}-scratch", name));
        assert!(std::process::Command::new("git")
            .args(["clone", repo.to_str().unwrap(), scratch.to_str().unwrap()])
            .status()
            .unwrap()
            .success());
        std::fs::write(scratch.join("README.md"), "hello").unwrap();
        for (k, v) in [("user.email", "test@test.com"), ("user.name", "Test")] {
            assert!(std::process::Command::new("git")
                .args(["-C", scratch.to_str().unwrap(), "config", k, v])
                .status()
                .unwrap()
                .success());
        }
        assert!(std::process::Command::new("git")
            .args(["-C", scratch.to_str().unwrap(), "add", "."])
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args(["-C", scratch.to_str().unwrap(), "commit", "-m", "init"])
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args([
                "-C",
                scratch.to_str().unwrap(),
                "push",
                "origin",
                "HEAD:refs/heads/main"
            ])
            .status()
            .unwrap()
            .success());

        repo
    }

    fn make_config(
        github_base: &str,
        gitlab_base: &str,
        workdir: &str,
        org: &str,
    ) -> Config {
        Config {
            github_org: org.to_string(),
            gitlab_group: "test-group".into(),
            gitlab_host: gitlab_base.trim_start_matches("http://").to_string(),
            gitlab_token: "test-token".into(),
            github_token: "ghp_test".into(),
            workdir: workdir.to_string(),
            concurrency: 2,
            visibility: "private".into(),
            dry_run: false,
            github_api_base: github_base.to_string(),
            gitlab_api_base: gitlab_base.to_string(),
        }
    }

    // Mounts all required GitLab endpoints on the given server.
    async fn mount_gitlab_endpoints(
        server: &MockServer,
        repos: &[(&str, String)], // (repo_name, target_path)
    ) {
        // The gitlab crate calls GET /api/v4/user during client construction
        // to validate the token. Mount it here so build_async() succeeds.
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "id": 1, "username": "test-user" }),
            ))
            .mount(server)
            .await;

        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/[^/]+$"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({ "id": 1, "full_path": "test-group" }),
                ),
            )
            .mount(server)
            .await;

        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/\d+/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(server)
            .await;

        let repos: Vec<(String, String)> = repos
            .iter()
            .map(|(n, p)| (n.to_string(), p.clone()))
            .collect();
        Mock::given(method("POST"))
            .and(path("/api/v4/projects"))
            .respond_with(move |req: &wiremock::Request| {
                // The gitlab crate sends form-encoded bodies for POST.
                // Parse "name=<value>&..." to extract the project name.
                let body_str = String::from_utf8_lossy(&req.body);
                let name = body_str
                    .split('&')
                    .find_map(|pair| {
                        let (k, v) = pair.split_once('=')?;
                        if k == "name" {
                            Some(v.replace('+', " "))
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| "unknown".to_string());
                let target = repos
                    .iter()
                    .find(|(n, _)| n == &name)
                    .map(|(_, p)| p.clone())
                    .unwrap_or_default();
                ResponseTemplate::new(201).set_body_json(json!({
                    "id": 1, "path": name,
                    "ssh_url_to_repo": target,
                    "http_url_to_repo": target,
                }))
            })
            .mount(server)
            .await;
    }

    // ── Full happy-path ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn full_flow_mirrors_two_repos() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("src");
        let tgt_dir = tmp.path().join("tgt");
        let workdir = tmp.path().join("work");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&tgt_dir).unwrap();

        let src_a = make_source_repo(&src_dir, "svc-a");
        let src_b = make_source_repo(&src_dir, "svc-b");
        let tgt_a = make_bare_repo(&tgt_dir, "svc-a");
        let tgt_b = make_bare_repo(&tgt_dir, "svc-b");

        let gh_server = MockServer::start().await;
        let gl_server = MockServer::start().await;

        Mock::given(method("GET")).and(path("/orgs/test-org/repos")).and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 1, "name": "svc-a", "url": "https://api.github.com/repos/test-org/svc-a", "ssh_url": src_a.to_str().unwrap(), "clone_url": "https://github.com/test-org/svc-a.git", "archived": false, "private": false, "default_branch": "main" },
                { "id": 2, "name": "svc-b", "url": "https://api.github.com/repos/test-org/svc-b", "ssh_url": src_b.to_str().unwrap(), "clone_url": "https://github.com/test-org/svc-b.git", "archived": false, "private": false, "default_branch": "main" }
            ]))).mount(&gh_server).await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&gh_server)
            .await;

        mount_gitlab_endpoints(
            &gl_server,
            &[
                ("svc-a", tgt_a.to_str().unwrap().to_string()),
                ("svc-b", tgt_b.to_str().unwrap().to_string()),
            ],
        )
        .await;

        let config = make_config(
            &gh_server.uri(),
            &gl_server.uri(),
            workdir.to_str().unwrap(),
            "test-org",
        );
        let summary = Migrator::new(config).await.unwrap().run().await.unwrap();

        assert_eq!(summary.total, 2);
        assert_eq!(summary.succeeded, 2);
        assert!(
            summary.failed.is_empty(),
            "unexpected failures: {:?}",
            summary.failed
        );
    }

    // ── Dry run ───────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn dry_run_produces_no_side_effects() {
        let tmp = TempDir::new().unwrap();
        let gh_server = MockServer::start().await;
        let gl_server = MockServer::start().await;

        Mock::given(method("GET")).and(path("/orgs/test-org/repos")).and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 1, "name": "repo-1", "url": "https://api.github.com/repos/org/repo-1", "ssh_url": "git@github.com:org/repo-1.git", "clone_url": "https://github.com/org/repo-1.git", "archived": false, "private": false, "default_branch": "main" }
            ]))).mount(&gh_server).await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&gh_server)
            .await;

        // gitlab crate validates token via GET /api/v4/user during build_async()
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "id": 1, "username": "test-user" }),
            ))
            .mount(&gl_server)
            .await;

        // Group resolution still fires in dry-run
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/[^/]+$"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({ "id": 1, "full_path": "test-group" }),
                ),
            )
            .mount(&gl_server)
            .await;

        // POST must never fire
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&gl_server)
            .await;

        let mut config = make_config(
            &gh_server.uri(),
            &gl_server.uri(),
            tmp.path().to_str().unwrap(),
            "test-org",
        );
        config.dry_run = true;

        let summary = Migrator::new(config).await.unwrap().run().await.unwrap();
        assert_eq!(summary.total, 1);
        assert_eq!(summary.succeeded, 0);
    }

    // ── GitLab 401 is fatal ───────────────────────────────────────────────────

    #[tokio::test]
    async fn gitlab_401_on_group_resolution_is_fatal() {
        let tmp = TempDir::new().unwrap();
        let gh_server = MockServer::start().await;
        let gl_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&gh_server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "id": 1, "username": "test-user" }),
            ))
            .mount(&gl_server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/groups/[^/]+$"))
            .respond_with(
                ResponseTemplate::new(401).set_body_string("Unauthorized"),
            )
            .mount(&gl_server)
            .await;

        let config = make_config(
            &gh_server.uri(),
            &gl_server.uri(),
            tmp.path().to_str().unwrap(),
            "test-org",
        );
        assert!(Migrator::new(config).await.unwrap().run().await.is_err());
    }

    // ── One bad repo doesn't stop the rest ────────────────────────────────────

    #[tokio::test]
    async fn bad_clone_url_fails_that_repo_only() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("src");
        let tgt_dir = tmp.path().join("tgt");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&tgt_dir).unwrap();

        let good_src = make_source_repo(&src_dir, "good-repo");
        let good_tgt = make_bare_repo(&tgt_dir, "good-repo");

        let gh_server = MockServer::start().await;
        let gl_server = MockServer::start().await;

        Mock::given(method("GET")).and(path("/orgs/test-org/repos")).and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 1, "name": "good-repo", "url": "https://api.github.com/repos/test-org/good-repo", "ssh_url": good_src.to_str().unwrap(), "clone_url": "https://github.com/test-org/good-repo.git", "archived": false, "private": false, "default_branch": "main" },
                { "id": 2, "name": "bad-repo",  "url": "https://api.github.com/repos/test-org/bad-repo",  "ssh_url": "https://invalid.example/bad.git", "clone_url": "https://invalid.example/bad.git", "archived": false, "private": false, "default_branch": "main" }
            ]))).mount(&gh_server).await;
        Mock::given(method("GET"))
            .and(path("/orgs/test-org/repos"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&gh_server)
            .await;

        let good_tgt_url = good_tgt.to_str().unwrap().to_string();
        mount_gitlab_endpoints(
            &gl_server,
            &[
                ("good-repo", good_tgt_url.clone()),
                ("bad-repo", "/tmp/irrelevant.git".to_string()),
            ],
        )
        .await;

        let config = make_config(
            &gh_server.uri(),
            &gl_server.uri(),
            tmp.path().join("work").to_str().unwrap(),
            "test-org",
        );
        let summary = Migrator::new(config).await.unwrap().run().await.unwrap();

        assert_eq!(summary.total, 2);
        assert_eq!(summary.failed.len(), 1);
        assert_eq!(summary.failed[0].0, "bad-repo");
        assert!(summary.succeeded >= 1, "good-repo should succeed");
    }
}
