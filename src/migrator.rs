// src/migrator.rs
// Orchestrates the full migration pipeline:
//   1. Resolve GitLab group ID
//   2. Fetch all GitHub repos
//   3. For each repo: ensure GitLab project → clone/update → push
//
// Repos are processed concurrently up to `config.concurrency`.

use crate::{
    config::Config,
    error::Result,
    git,
    github::{GitHubClient, GitHubRepo},
    gitlab::{GitLabClient, GitLabProject},
};
use colored::*;
use futures::StreamExt;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Mutex;
use tracing::{error, info};

// ── Public traits (enable dependency injection in tests) ─────────────────────

pub trait RepoSource: Send + Sync {
    fn list_repos(
        &self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<GitHubRepo>>>
                + Send
                + '_,
        >,
    >;
}

pub trait ProjectSink: Send + Sync {
    fn resolve_group_id(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<u64>> + Send + '_>,
    >;

    fn ensure_project(
        &self,
        group_id: u64,
        repo_name: &str,
        visibility: &str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<GitLabProject>> + Send + '_,
        >,
    >;

    fn authenticated_remote(&self, http_url: &str) -> String;
}

pub trait GitRunner: Send + Sync {
    fn clone_mirror(
        &self,
        repo_name: &str,
        source_url: &str,
        workdir: &str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PathBuf>> + Send + '_>,
    >;

    fn fetch_all(
        &self,
        repo_name: &str,
        clone_path: &std::path::Path,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send + '_>,
    >;

    fn push_mirror(
        &self,
        repo_name: &str,
        clone_path: &std::path::Path,
        remote_url: &str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send + '_>,
    >;

    fn bare_clone_path(&self, workdir: &str, repo_name: &str) -> PathBuf;
}

// ── Production trait impls for real clients ───────────────────────────────────

impl RepoSource for GitHubClient {
    fn list_repos(
        &self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Vec<GitHubRepo>>>
                + Send
                + '_,
        >,
    > {
        Box::pin(self.list_repos())
    }
}

impl ProjectSink for GitLabClient {
    fn resolve_group_id(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<u64>> + Send + '_>,
    > {
        Box::pin(self.resolve_group_id())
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
        let repo_name = repo_name.to_string();
        let visibility = visibility.to_string();
        Box::pin(async move {
            self.ensure_project(group_id, &repo_name, &visibility).await
        })
    }

    fn authenticated_remote(&self, http_url: &str) -> String {
        self.authenticated_remote(http_url)
    }
}

/// Real git runner that delegates to the `git` module.
pub struct RealGitRunner;

impl GitRunner for RealGitRunner {
    fn clone_mirror(
        &self,
        repo_name: &str,
        source_url: &str,
        workdir: &str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<PathBuf>> + Send + '_>,
    > {
        let repo_name = repo_name.to_string();
        let source_url = source_url.to_string();
        let workdir = workdir.to_string();
        Box::pin(async move {
            git::clone_mirror(&repo_name, &source_url, &workdir).await
        })
    }

    fn fetch_all(
        &self,
        repo_name: &str,
        clone_path: &std::path::Path,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send + '_>,
    > {
        let repo_name = repo_name.to_string();
        let clone_path = clone_path.to_path_buf();
        Box::pin(async move { git::fetch_all(&repo_name, &clone_path).await })
    }

    fn push_mirror(
        &self,
        repo_name: &str,
        clone_path: &std::path::Path,
        remote_url: &str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send + '_>,
    > {
        let repo_name = repo_name.to_string();
        let clone_path = clone_path.to_path_buf();
        let remote_url = remote_url.to_string();
        Box::pin(async move {
            git::push_mirror(&repo_name, &clone_path, &remote_url).await
        })
    }

    fn bare_clone_path(&self, workdir: &str, repo_name: &str) -> PathBuf {
        git::bare_clone_path(workdir, repo_name)
    }
}

// ── MigrationSummary ──────────────────────────────────────────────────────────

#[derive(Debug, Default)]
pub struct MigrationSummary {
    pub total: usize,
    pub succeeded: usize,
    pub failed: Vec<(String, String)>,
}

impl MigrationSummary {
    pub fn print(&self) {
        println!("\n{}", "═══════ Migration Summary ═══════".bold());
        println!("  Total repos:  {}", self.total);
        println!(
            "  Succeeded:    {}",
            self.succeeded.to_string().green().bold()
        );
        println!(
            "  Failed:       {}",
            self.failed.len().to_string().red().bold()
        );

        if !self.failed.is_empty() {
            println!("\n{}", "Failed repositories:".red().bold());
            for (repo, reason) in &self.failed {
                println!("  {} {}", "✗".red(), repo.yellow());
                println!("    └─ {}", reason.dimmed());
            }
        } else {
            println!(
                "\n{}",
                "✓ All repositories migrated successfully!".green().bold()
            );
        }
    }
}

// ── Migrator ──────────────────────────────────────────────────────────────────

pub struct Migrator {
    config: Arc<Config>,
    github: Arc<dyn RepoSource>,
    gitlab: Arc<dyn ProjectSink>,
    git_runner: Arc<dyn GitRunner>,
}

impl Migrator {
    /// Production constructor — uses real HTTP clients and real git.
    pub async fn new(config: Config) -> Result<Self> {
        let github_base = config.github_api_base.clone();
        let gitlab_base = if config.gitlab_api_base.is_empty() {
            format!("https://{}", config.gitlab_host)
        } else {
            config.gitlab_api_base.clone()
        };

        let github = GitHubClient::new_with_base(
            &config.github_org,
            &config.github_token,
            &github_base,
        )?;
        let gitlab = GitLabClient::new_with_base(
            &config.gitlab_host,
            &config.gitlab_group,
            &config.gitlab_token,
            &gitlab_base,
        )
        .await?;

        Ok(Self {
            github: Arc::new(github),
            gitlab: Arc::new(gitlab),
            git_runner: Arc::new(RealGitRunner),
            config: Arc::new(config),
        })
    }

    /// Test constructor — accepts mock implementations.
    #[cfg(test)]
    pub fn new_with_deps(
        config: Config,
        github: Arc<dyn RepoSource>,
        gitlab: Arc<dyn ProjectSink>,
        git_runner: Arc<dyn GitRunner>,
    ) -> Self {
        Self {
            config: Arc::new(config),
            github,
            gitlab,
            git_runner,
        }
    }

    pub async fn run(&self) -> Result<MigrationSummary> {
        // Step 1: Resolve GitLab group
        println!(
            "{} Resolving GitLab group '{}'…",
            "→".cyan().bold(),
            self.config.gitlab_group.yellow()
        );
        let group_id = self.gitlab.resolve_group_id().await?;
        println!(
            "  {} Group ID: {}",
            "✓".green(),
            group_id.to_string().cyan()
        );

        // Step 2: Fetch GitHub repos
        println!(
            "\n{} Fetching repositories from GitHub org '{}'…",
            "→".cyan().bold(),
            self.config.github_org.yellow()
        );
        let repos = self.github.list_repos().await?;
        println!(
            "  {} Found {} repositories",
            "✓".green(),
            repos.len().to_string().cyan()
        );

        if self.config.dry_run {
            println!(
                "\n{}",
                "Dry-run mode — listing repos only:".yellow().bold()
            );
            for r in &repos {
                println!("  {} {}", "·".dimmed(), r.name);
            }
            return Ok(MigrationSummary {
                total: repos.len(),
                succeeded: 0,
                failed: vec![],
            });
        }

        // Step 3: Mirror each repo concurrently
        let summary = Arc::new(Mutex::new(MigrationSummary {
            total: repos.len(),
            ..Default::default()
        }));

        let concurrency = self.config.concurrency;
        println!(
            "\n{} Starting mirror (concurrency = {})…\n",
            "→".cyan().bold(),
            concurrency
        );

        futures::stream::iter(repos)
            .map(|repo| {
                let config = Arc::clone(&self.config);
                let gitlab = Arc::clone(&self.gitlab);
                let git_runner = Arc::clone(&self.git_runner);
                let summary = Arc::clone(&summary);
                async move {
                    let name = repo.name.clone();
                    match mirror_one(
                        repo,
                        group_id,
                        &config,
                        &*gitlab,
                        &*git_runner,
                    )
                    .await
                    {
                        Ok(_) => {
                            println!(
                                "  {} {}",
                                "✓".green().bold(),
                                name.green()
                            );
                            summary.lock().await.succeeded += 1;
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            println!(
                                "  {} {}  ({})",
                                "✗".red().bold(),
                                name.red(),
                                msg.dimmed()
                            );
                            error!(repo = %name, error = %msg, "Mirror failed");
                            summary.lock().await.failed.push((name, msg));
                        }
                    }
                }
            })
            .buffer_unordered(concurrency)
            .collect::<Vec<_>>()
            .await;

        let summary = Arc::try_unwrap(summary)
            .expect("no other Arc holders")
            .into_inner();
        Ok(summary)
    }
}

// ── Per-repo pipeline ─────────────────────────────────────────────────────────

async fn mirror_one(
    repo: GitHubRepo,
    group_id: u64,
    config: &Config,
    gitlab: &dyn ProjectSink,
    git_runner: &dyn GitRunner,
) -> Result<()> {
    let name = &repo.name;
    let clone_path = git_runner.bare_clone_path(&config.workdir, name);

    // Ensure the GitLab project exists
    let project = gitlab
        .ensure_project(group_id, name, &config.visibility)
        .await?;
    // Inject credentials into the URL returned by the API, not reconstructed from fields.
    let gl_remote = gitlab.authenticated_remote(&project.http_url_to_repo);

    // Clone or update
    if clone_path.exists() {
        info!(repo = %name, "Updating existing bare clone");
        git_runner.fetch_all(name, &clone_path).await?;
    } else {
        info!(repo = %name, "Cloning (mirror) from GitHub");
        let gh_remote = if config.github_token.is_empty() {
            repo.clone_url.clone()
        } else {
            repo.clone_url
                .replacen("https://", &format!("https://{}@", config.github_token), 1)
        };
        git_runner
            .clone_mirror(name, &gh_remote, &config.workdir)
            .await?;
    }

    // Push to GitLab
    info!(repo = %name, project_id = project.id, "Pushing to GitLab");
    git_runner
        .push_mirror(name, &clone_path, &gl_remote)
        .await?;

    Ok(())
}
