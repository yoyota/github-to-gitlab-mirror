// src/tests/mod.rs
// Shared test infrastructure: mock structs, call recorder, and fixture builders.
//
// Mock philosophy
// ───────────────
// The three external boundaries (GitHub API, GitLab API, git subprocess) are
// each expressed as a trait defined in migrator.rs. Tests inject mock structs
// that implement those traits, record every call made, and return pre-programmed
// responses. This keeps tests fast, deterministic, and free of network/disk
// side effects.

pub mod git_tests;
pub mod github_tests;
pub mod gitlab_tests;
pub mod integration_tests;
pub mod migrator_tests;

use crate::{
    error::{MigrationError, Result},
    github::GitHubRepo,
    gitlab::GitLabProject,
    migrator::{GitRunner, ProjectSink, RepoSource},
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

// ── Call recorder ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum RecordedCall {
    ListRepos,
    ResolveGroupId,
    EnsureProject {
        group_id: u64,
        repo_name: String,
        visibility: String,
    },
    AuthenticatedRemote {
        repo_name: String,
    },
    CloneMirror {
        repo_name: String,
        source_url: String,
        workdir: String,
    },
    FetchAll {
        repo_name: String,
    },
    PushMirror {
        repo_name: String,
        remote_url: String,
    },
}

#[derive(Default, Clone)]
pub struct CallLog(pub Arc<Mutex<Vec<RecordedCall>>>);

impl CallLog {
    pub fn push(&self, call: RecordedCall) {
        self.0.lock().unwrap().push(call);
    }
    pub fn calls(&self) -> Vec<RecordedCall> {
        self.0.lock().unwrap().clone()
    }
    #[allow(dead_code)]
    pub fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
    pub fn count_of(&self, kind: &str) -> usize {
        self.calls()
            .iter()
            .filter(|c| match (kind, c) {
                ("clone", RecordedCall::CloneMirror { .. }) => true,
                ("fetch", RecordedCall::FetchAll { .. }) => true,
                ("push", RecordedCall::PushMirror { .. }) => true,
                ("ensure", RecordedCall::EnsureProject { .. }) => true,
                ("resolve", RecordedCall::ResolveGroupId) => true,
                _ => false,
            })
            .count()
    }
}

// ── Mock: GitHub ──────────────────────────────────────────────────────────────

pub struct MockGitHub {
    pub repos: Vec<GitHubRepo>,
    pub error: Option<String>,
    pub calls: CallLog,
}

impl MockGitHub {
    pub fn returning(repos: Vec<GitHubRepo>) -> Self {
        Self {
            repos,
            error: None,
            calls: CallLog::default(),
        }
    }
    pub fn failing(msg: &str) -> Self {
        Self {
            repos: vec![],
            error: Some(msg.into()),
            calls: CallLog::default(),
        }
    }
}

impl RepoSource for MockGitHub {
    fn list_repos(
        &self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<GitHubRepo>>>
                + Send
                + '_,
        >,
    > {
        self.calls.push(RecordedCall::ListRepos);
        let repos = self.repos.clone();
        let error = self.error.clone();
        Box::pin(async move {
            match error {
                Some(msg) => Err(MigrationError::GitHubApi {
                    repo: "mock".into(),
                    message: msg,
                }),
                None => Ok(repos),
            }
        })
    }
}

// ── Mock: GitLab ──────────────────────────────────────────────────────────────

pub struct MockGitLab {
    pub group_id: u64,
    pub group_id_error: Option<String>,
    pub project_error: Option<String>,
    pub calls: CallLog,
    pub host: String,
    pub group: String,
    pub token: String,
}

impl MockGitLab {
    pub fn new(group_id: u64) -> Self {
        Self {
            group_id,
            group_id_error: None,
            project_error: None,
            calls: CallLog::default(),
            host: "gitlab.example.com".into(),
            group: "test-group".into(),
            token: "test-token".into(),
        }
    }
    pub fn with_group_id_error(mut self, msg: &str) -> Self {
        self.group_id_error = Some(msg.into());
        self
    }
    pub fn with_project_error(mut self, msg: &str) -> Self {
        self.project_error = Some(msg.into());
        self
    }
}

impl ProjectSink for MockGitLab {
    fn resolve_group_id(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<u64>> + Send + '_>,
    > {
        self.calls.push(RecordedCall::ResolveGroupId);
        let id = self.group_id;
        let err = self.group_id_error.clone();
        Box::pin(async move {
            match err {
                Some(msg) => Err(MigrationError::GitLabApi {
                    repo: "mock-group".into(),
                    message: msg,
                }),
                None => Ok(id),
            }
        })
    }

    fn ensure_project(
        &self,
        group_id: u64,
        repo_name: &str,
        visibility: &str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<GitLabProject>> + Send + '_,
        >,
    > {
        self.calls.push(RecordedCall::EnsureProject {
            group_id,
            repo_name: repo_name.to_string(),
            visibility: visibility.to_string(),
        });
        let project = make_project(repo_name);
        let err = self.project_error.clone();
        Box::pin(async move {
            match err {
                Some(msg) => Err(MigrationError::GitLabApi {
                    repo: project.path.clone(),
                    message: msg,
                }),
                None => Ok(project),
            }
        })
    }

    fn authenticated_remote(&self, http_url: &str) -> String {
        self.calls.push(RecordedCall::AuthenticatedRemote {
            repo_name: http_url.to_string(),
        });
        http_url.to_string()
    }
}

// ── Mock: Git runner ──────────────────────────────────────────────────────────

pub struct MockGitRunner {
    pub clone_error: Option<String>,
    pub fetch_error: Option<String>,
    pub push_error: Option<String>,
    pub calls: CallLog,
}

impl MockGitRunner {
    pub fn succeeding() -> Self {
        Self {
            clone_error: None,
            fetch_error: None,
            push_error: None,
            calls: CallLog::default(),
        }
    }
    pub fn with_clone_error(mut self, msg: &str) -> Self {
        self.clone_error = Some(msg.into());
        self
    }
    pub fn with_push_error(mut self, msg: &str) -> Self {
        self.push_error = Some(msg.into());
        self
    }
    #[allow(dead_code)]
    pub fn with_fetch_error(mut self, msg: &str) -> Self {
        self.fetch_error = Some(msg.into());
        self
    }
}

impl GitRunner for MockGitRunner {
    fn clone_mirror(
        &self,
        repo_name: &str,
        source_url: &str,
        workdir: &str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PathBuf>> + Send + '_>,
    > {
        self.calls.push(RecordedCall::CloneMirror {
            repo_name: repo_name.to_string(),
            source_url: source_url.to_string(),
            workdir: workdir.to_string(),
        });
        let path = PathBuf::from(workdir).join(format!("{}.git", repo_name));
        let err = self.clone_error.clone();
        Box::pin(async move {
            match err {
                Some(msg) => Err(MigrationError::GitOperation {
                    repo: "mock".into(),
                    message: msg,
                }),
                None => Ok(path),
            }
        })
    }

    fn fetch_all(
        &self,
        repo_name: &str,
        _clone_path: &Path,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send + '_>,
    > {
        self.calls.push(RecordedCall::FetchAll {
            repo_name: repo_name.to_string(),
        });
        let err = self.fetch_error.clone();
        Box::pin(async move {
            match err {
                Some(msg) => Err(MigrationError::GitOperation {
                    repo: "mock".into(),
                    message: msg,
                }),
                None => Ok(()),
            }
        })
    }

    fn push_mirror(
        &self,
        repo_name: &str,
        _clone_path: &Path,
        remote_url: &str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send + '_>,
    > {
        self.calls.push(RecordedCall::PushMirror {
            repo_name: repo_name.to_string(),
            remote_url: remote_url.to_string(),
        });
        let err = self.push_error.clone();
        Box::pin(async move {
            match err {
                Some(msg) => Err(MigrationError::GitOperation {
                    repo: "mock".into(),
                    message: msg,
                }),
                None => Ok(()),
            }
        })
    }

    fn bare_clone_path(&self, workdir: &str, repo_name: &str) -> PathBuf {
        PathBuf::from(workdir).join(format!("{}.git", repo_name))
    }
}

// ── Fixture builders ──────────────────────────────────────────────────────────

pub fn make_repo(name: &str) -> GitHubRepo {
    GitHubRepo {
        name: name.to_string(),
        ssh_url: format!("git@github.com:test-org/{}.git", name),
        clone_url: format!("https://github.com/test-org/{}.git", name),
        archived: false,
        private: false,
        default_branch: "main".into(),
    }
}

pub fn make_project(name: &str) -> GitLabProject {
    GitLabProject {
        id: 42,
        path: name.to_string(),
        ssh_url_to_repo: format!(
            "git@gitlab.example.com:test-group/{}.git",
            name
        ),
        http_url_to_repo: format!(
            "https://gitlab.example.com/test-group/{}.git",
            name
        ),
    }
}

pub fn test_config(workdir: &str) -> crate::config::Config {
    crate::config::Config {
        github_org: "test-org".into(),
        gitlab_group: "test-group".into(),
        gitlab_host: "gitlab.example.com".into(),
        gitlab_token: "test-token".into(),
        github_token: "ghp_test".into(),
        workdir: workdir.to_string(),
        concurrency: 1,
        visibility: "private".into(),
        dry_run: false,
        github_api_base: "https://api.github.com".into(),
        gitlab_api_base: "".into(),
    }
}
