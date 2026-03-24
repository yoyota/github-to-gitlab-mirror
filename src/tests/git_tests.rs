// src/tests/git_tests.rs
// Unit tests for git.rs — path construction, directory management,
// and real subprocess behaviour against local bare repositories.

#[cfg(test)]
mod tests {
    use crate::git;
    use std::path::PathBuf;
    use tempfile::TempDir;

    // ── bare_clone_path ───────────────────────────────────────────────────────

    #[test]
    fn bare_clone_path_appends_dot_git() {
        let path = git::bare_clone_path("/tmp/mirror", "my-repo");
        assert_eq!(path, PathBuf::from("/tmp/mirror/my-repo.git"));
    }

    #[test]
    fn bare_clone_path_handles_nested_workdir() {
        let path = git::bare_clone_path("/var/data/mirror/2024", "api-service");
        assert_eq!(
            path,
            PathBuf::from("/var/data/mirror/2024/api-service.git")
        );
    }

    #[test]
    fn bare_clone_path_trailing_slash_normalised() {
        let with_slash = git::bare_clone_path("/tmp/mirror/", "repo");
        let without_slash = git::bare_clone_path("/tmp/mirror", "repo");
        assert_eq!(with_slash, without_slash);
    }

    #[test]
    fn bare_clone_path_hyphenated_repo_name() {
        let path = git::bare_clone_path("/tmp", "my-org-backend-service");
        assert_eq!(path, PathBuf::from("/tmp/my-org-backend-service.git"));
    }

    #[test]
    fn bare_clone_path_dotted_repo_name_preserved() {
        let path = git::bare_clone_path("/tmp", "infra.k8s");
        assert_eq!(path, PathBuf::from("/tmp/infra.k8s.git"));
    }

    #[test]
    fn bare_clone_path_correct_parent_and_filename() {
        let path = git::bare_clone_path("/workdir", "repo");
        assert_eq!(path.file_name().unwrap(), "repo.git");
        assert_eq!(path.parent().unwrap(), PathBuf::from("/workdir"));
    }

    // ── clone_mirror: workdir creation ───────────────────────────────────────

    #[tokio::test]
    async fn clone_mirror_creates_workdir_before_git_call() {
        let tmp = TempDir::new().unwrap();
        let workdir = tmp.path().join("does_not_exist_yet");

        // Invalid remote — git will fail, but workdir should be created first.
        let _ = git::clone_mirror(
            "repo",
            "https://invalid.example/repo.git",
            workdir.to_str().unwrap(),
        )
        .await;

        assert!(workdir.exists(), "workdir should exist even when git fails");
    }

    #[tokio::test]
    async fn clone_mirror_returns_correct_path_on_success() {
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("source.git");
        let workdir = tmp.path().join("work");

        std::process::Command::new("git")
            .args(["init", "--bare", source.to_str().unwrap()])
            .output()
            .unwrap();

        let result = git::clone_mirror(
            "source",
            source.to_str().unwrap(),
            workdir.to_str().unwrap(),
        )
        .await;
        let clone_path =
            result.expect("clone_mirror should succeed for a local bare repo");

        assert_eq!(clone_path, workdir.join("source.git"));
        assert!(clone_path.exists());
    }

    #[tokio::test]
    async fn clone_mirror_error_names_the_repo() {
        let tmp = TempDir::new().unwrap();
        let result = git::clone_mirror(
            "my-missing-repo",
            "https://does-not-exist.invalid/repo.git",
            tmp.path().to_str().unwrap(),
        )
        .await;

        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("my-missing-repo"),
            "error message should contain the repo name"
        );
    }

    // ── cleanup ───────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn cleanup_removes_directory() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("repo.git");
        tokio::fs::create_dir_all(&target).await.unwrap();

        git::cleanup("repo", &target).await.unwrap();
        assert!(!target.exists());
    }

    #[tokio::test]
    async fn cleanup_errors_on_missing_directory() {
        let tmp = TempDir::new().unwrap();
        let missing = tmp.path().join("never_created.git");
        assert!(git::cleanup("x", &missing).await.is_err());
    }

    // ── fetch_all / push_mirror error propagation ─────────────────────────────

    #[tokio::test]
    async fn fetch_all_errors_on_plain_directory() {
        let tmp = TempDir::new().unwrap();
        assert!(git::fetch_all("not-a-repo", tmp.path()).await.is_err());
    }

    #[tokio::test]
    async fn push_mirror_errors_on_nonexistent_remote() {
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("src.git");
        let clone_dir = tmp.path().join("clone.git");

        std::process::Command::new("git")
            .args(["init", "--bare", source.to_str().unwrap()])
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args([
                "clone",
                "--mirror",
                source.to_str().unwrap(),
                clone_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();

        let result = git::push_mirror(
            "clone",
            &clone_dir,
            "https://does-not-exist.invalid/repo.git",
        )
        .await;

        assert!(result.is_err());
    }

    // ── round-trip: clone → push → cleanup ───────────────────────────────────

    #[tokio::test]
    async fn clone_push_cleanup_round_trip() {
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("source.git");
        let target = tmp.path().join("target.git");
        let workdir = tmp.path().join("work");
        // Scratch dir used to create a commit in the source bare repo.
        let scratch = tmp.path().join("scratch");

        // Create source bare repo.
        std::process::Command::new("git")
            .args(["init", "--bare", source.to_str().unwrap()])
            .output()
            .unwrap();

        // Create target bare repo (simulates GitLab).
        std::process::Command::new("git")
            .args(["init", "--bare", target.to_str().unwrap()])
            .output()
            .unwrap();

        // Clone source into a working tree, commit a file, then push back.
        // This gives the bare source repo at least one ref so push --mirror works.
        assert!(std::process::Command::new("git")
            .args([
                "clone",
                source.to_str().unwrap(),
                scratch.to_str().unwrap()
            ])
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

        // Now the actual test: mirror-clone → mirror-push → cleanup.
        let clone_path = git::clone_mirror(
            "source",
            source.to_str().unwrap(),
            workdir.to_str().unwrap(),
        )
        .await
        .unwrap();

        git::push_mirror("source", &clone_path, target.to_str().unwrap())
            .await
            .unwrap();

        git::cleanup("source", &clone_path).await.unwrap();
        assert!(!clone_path.exists());
    }
}
