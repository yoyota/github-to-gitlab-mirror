// src/config.rs
use clap::Parser;

#[derive(Parser, Debug, Clone)]
#[command(
    name = "github_to_gitlab",
    about = "Mirror all repositories from a GitHub organization to a GitLab group",
    version
)]
pub struct Config {
    /// GitHub organization name
    #[arg(long, env = "GITHUB_ORG")]
    pub github_org: String,

    /// GitLab group name (e.g. "my-company")
    #[arg(long, env = "GITLAB_GROUP")]
    pub gitlab_group: String,

    /// GitLab host (default: gitlab.com)
    #[arg(long, env = "GITLAB_HOST", default_value = "gitlab.com")]
    pub gitlab_host: String,

    /// GitLab Personal Access Token (api + write_repository scopes)
    #[arg(long, env = "GITLAB_TOKEN")]
    pub gitlab_token: String,

    /// GitHub Personal Access Token (optional if using `gh` CLI)
    #[arg(long, env = "GITHUB_TOKEN", default_value = "")]
    pub github_token: String,

    /// Working directory for bare clones
    #[arg(long, env = "WORKDIR", default_value = "/tmp/github_mirror")]
    pub workdir: String,

    /// Number of repos to mirror concurrently
    #[arg(long, default_value = "4")]
    pub concurrency: usize,

    /// Visibility for newly created GitLab projects
    #[arg(long, default_value = "private")]
    pub visibility: String,

    /// Dry-run: list repos without cloning or pushing
    #[arg(long, default_value = "false")]
    pub dry_run: bool,

    /// Override the GitHub API base URL (used in tests)
    #[arg(long, hide = true, default_value = "https://api.github.com")]
    pub github_api_base: String,

    /// Override the GitLab API base URL (used in tests)
    #[arg(long, hide = true, default_value = "")]
    pub gitlab_api_base: String,
}
