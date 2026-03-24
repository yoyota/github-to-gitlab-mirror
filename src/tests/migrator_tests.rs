// src/tests/migrator_tests.rs
// Unit tests for the migrator orchestration logic using fully mocked
// RepoSource, ProjectSink, and GitRunner implementations. No network
// or real git processes are involved — these run in microseconds.

#[cfg(test)]
mod tests {
    use crate::{
        migrator::Migrator,
        tests::{
            make_repo, test_config, CallLog, MockGitHub, MockGitLab,
            MockGitRunner,
        },
    };
    use std::sync::Arc;
    use tempfile::TempDir;

    async fn run(
        tmp: &TempDir,
        github: MockGitHub,
        gitlab: MockGitLab,
        git: MockGitRunner,
    ) -> (
        crate::error::Result<crate::migrator::MigrationSummary>,
        CallLog, // git call log
    ) {
        let git_calls = git.calls.clone();
        let config = test_config(tmp.path().to_str().unwrap());
        let migrator = Migrator::new_with_deps(
            config,
            Arc::new(github),
            Arc::new(gitlab),
            Arc::new(git),
        );
        (migrator.run().await, git_calls)
    }

    // ── Happy path ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn all_repos_succeed() {
        let tmp = TempDir::new().unwrap();
        let (result, _) = run(
            &tmp,
            MockGitHub::returning(vec![
                make_repo("a"),
                make_repo("b"),
                make_repo("c"),
            ]),
            MockGitLab::new(1),
            MockGitRunner::succeeding(),
        )
        .await;
        let summary = result.unwrap();
        assert_eq!(summary.total, 3);
        assert_eq!(summary.succeeded, 3);
        assert!(summary.failed.is_empty());
    }

    #[tokio::test]
    async fn pushes_each_repo_exactly_once() {
        let tmp = TempDir::new().unwrap();
        let (result, git_calls) = run(
            &tmp,
            MockGitHub::returning(vec![make_repo("r1"), make_repo("r2")]),
            MockGitLab::new(1),
            MockGitRunner::succeeding(),
        )
        .await;
        result.unwrap();
        assert_eq!(git_calls.count_of("push"), 2);
    }

    // ── Dry run ───────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn dry_run_skips_push_and_ensure_project() {
        let tmp = TempDir::new().unwrap();
        let gitlab = MockGitLab::new(1);
        let gitlab_calls = gitlab.calls.clone();
        let git = MockGitRunner::succeeding();
        let git_calls = git.calls.clone();

        let mut config = test_config(tmp.path().to_str().unwrap());
        config.dry_run = true;
        let migrator = Migrator::new_with_deps(
            config,
            Arc::new(MockGitHub::returning(vec![make_repo("repo")])),
            Arc::new(gitlab),
            Arc::new(git),
        );
        let summary = migrator.run().await.unwrap();

        assert_eq!(summary.total, 1);
        assert_eq!(summary.succeeded, 0);
        assert_eq!(
            gitlab_calls.count_of("ensure"),
            0,
            "dry-run must not create projects"
        );
        assert_eq!(git_calls.count_of("push"), 0, "dry-run must not push");
    }

    // ── Partial failure ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn failed_repo_does_not_abort_others() {
        let tmp = TempDir::new().unwrap();
        // clone_error is global — both repos fail at clone; that's fine for
        // this test. The key assertion is that run() returns Ok (not Err).
        let git = MockGitRunner::succeeding().with_clone_error("disk full");
        let (result, _) = run(
            &tmp,
            MockGitHub::returning(vec![make_repo("good"), make_repo("bad")]),
            MockGitLab::new(1),
            git,
        )
        .await;
        let summary =
            result.expect("run() itself should be Ok even when repos fail");
        assert_eq!(summary.total, 2);
        assert_eq!(summary.failed.len(), 2);
    }

    #[tokio::test]
    async fn failed_repo_name_and_reason_recorded() {
        let tmp = TempDir::new().unwrap();
        let git =
            MockGitRunner::succeeding().with_push_error("connection refused");
        let (result, _) = run(
            &tmp,
            MockGitHub::returning(vec![make_repo("failing-repo")]),
            MockGitLab::new(1),
            git,
        )
        .await;
        let summary = result.unwrap();
        assert_eq!(summary.failed[0].0, "failing-repo");
        assert!(summary.failed[0].1.contains("connection refused"));
    }

    #[tokio::test]
    async fn gitlab_project_error_recorded_per_repo() {
        let tmp = TempDir::new().unwrap();
        let gitlab =
            MockGitLab::new(1).with_project_error("namespace quota exceeded");
        let (result, _) = run(
            &tmp,
            MockGitHub::returning(vec![make_repo("repo")]),
            gitlab,
            MockGitRunner::succeeding(),
        )
        .await;
        let summary = result.unwrap();
        assert_eq!(summary.failed.len(), 1);
        assert!(summary.failed[0].1.contains("namespace quota exceeded"));
    }

    // ── Fatal errors ──────────────────────────────────────────────────────────

    #[tokio::test]
    async fn group_resolution_failure_is_fatal() {
        let tmp = TempDir::new().unwrap();
        let gitlab = MockGitLab::new(0).with_group_id_error("group not found");
        let (result, _) = run(
            &tmp,
            MockGitHub::returning(vec![make_repo("repo")]),
            gitlab,
            MockGitRunner::succeeding(),
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn github_list_failure_is_fatal() {
        let tmp = TempDir::new().unwrap();
        let (result, _) = run(
            &tmp,
            MockGitHub::failing("rate limit exceeded"),
            MockGitLab::new(1),
            MockGitRunner::succeeding(),
        )
        .await;
        let err = result.unwrap_err();
        assert!(err.to_string().contains("rate limit exceeded"));
    }

    // ── Clone vs. fetch branch logic ──────────────────────────────────────────

    #[tokio::test]
    async fn uses_fetch_when_bare_clone_exists() {
        let tmp = TempDir::new().unwrap();

        // Pre-create the clone directory so the migrator takes the fetch branch.
        let clone_path = tmp.path().join("repo.git");
        tokio::fs::create_dir_all(&clone_path).await.unwrap();

        let git = MockGitRunner::succeeding();
        let git_calls = git.calls.clone();
        let config = test_config(tmp.path().to_str().unwrap());
        let migrator = Migrator::new_with_deps(
            config,
            Arc::new(MockGitHub::returning(vec![make_repo("repo")])),
            Arc::new(MockGitLab::new(1)),
            Arc::new(git),
        );
        migrator.run().await.unwrap();

        assert_eq!(
            git_calls.count_of("fetch"),
            1,
            "should fetch when clone exists"
        );
        assert_eq!(git_calls.count_of("clone"), 0, "should not re-clone");
    }

    #[tokio::test]
    async fn uses_clone_when_no_bare_clone() {
        let tmp = TempDir::new().unwrap();
        let git = MockGitRunner::succeeding();
        let git_calls = git.calls.clone();
        let config = test_config(tmp.path().to_str().unwrap());
        let migrator = Migrator::new_with_deps(
            config,
            Arc::new(MockGitHub::returning(vec![make_repo("repo")])),
            Arc::new(MockGitLab::new(1)),
            Arc::new(git),
        );
        migrator.run().await.unwrap();

        assert_eq!(
            git_calls.count_of("clone"),
            1,
            "should clone when no existing bare clone"
        );
        assert_eq!(git_calls.count_of("fetch"), 0);
    }
}
