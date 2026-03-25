// src/gitlab.rs
// GitLab API client — resolves group IDs, ensures projects exist,
// and returns authenticated push URLs.
//
// Uses the `gitlab` crate (maintained by Kitware) for type-safe,
// endpoint-based access to the GitLab REST API v4.

use crate::error::{MigrationError, Result};
use gitlab::api::{self as _, AsyncQuery};
use gitlab::api::common::VisibilityLevel;
use gitlab::GitlabBuilder;
use serde::Deserialize;
use tracing::debug;

pub struct GitLabClient {
    client: gitlab::AsyncGitlab,
    token: String,
    pub host: String,
    pub group: String,
}

#[derive(Debug, Deserialize)]
pub struct GitLabGroup {
    pub id: u64,
    #[allow(dead_code)]
    pub full_path: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct GitLabProject {
    pub id: u64,
    pub path: String,
    #[allow(dead_code)]
    pub ssh_url_to_repo: String,
    pub http_url_to_repo: String,
}

impl GitLabClient {
    pub async fn new(host: &str, group: &str, token: &str) -> Result<Self> {
        Self::new_with_base(host, group, token, &format!("https://{}", host)).await
    }

    pub async fn new_with_base(
        host: &str,
        group: &str,
        token: &str,
        base_url: &str,
    ) -> Result<Self> {
        // Extract the bare host[:port] from the base URL for the gitlab builder.
        let is_http = base_url.starts_with("http://");
        let builder_host = base_url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');

        let mut builder = GitlabBuilder::new(builder_host, token);
        if is_http {
            builder.insecure();
        }

        let client = builder
            .build_async()
            .await
            .map_err(|e| MigrationError::Config(e.to_string()))?;

        Ok(Self {
            client,
            token: token.to_string(),
            host: host.to_string(),
            group: group.to_string(),
        })
    }

    /// Resolves the numeric group ID required for project creation.
    pub async fn resolve_group_id(&self) -> Result<u64> {
        debug!("Resolving GitLab group: {}", self.group);

        let endpoint = gitlab::api::groups::Group::builder()
            .group(self.group.as_str())
            .build()
            .map_err(|e| MigrationError::Config(e.to_string()))?;

        let group: GitLabGroup = endpoint
            .query_async(&self.client)
            .await
            .map_err(|e| MigrationError::GitLabApi {
                repo: self.group.clone(),
                message: format!("Could not resolve group '{}': {}", self.group, e),
            })?;

        Ok(group.id)
    }

    /// Returns the existing project if found, or `None`.
    pub async fn find_project(
        &self,
        group_id: u64,
        repo_name: &str,
    ) -> Result<Option<GitLabProject>> {
        let endpoint = gitlab::api::groups::projects::GroupProjects::builder()
            .group(group_id)
            .search(repo_name)
            .build()
            .map_err(|e| MigrationError::Config(e.to_string()))?;

        let projects: Vec<GitLabProject> = endpoint
            .query_async(&self.client)
            .await
            .map_err(|e| MigrationError::GitLabApi {
                repo: repo_name.to_string(),
                message: e.to_string(),
            })?;

        // Search returns fuzzy matches — only return an exact path match.
        Ok(projects.into_iter().find(|p| p.path == repo_name))
    }

    /// Ensures a project exists, creating it if needed. Returns the project.
    pub async fn ensure_project(
        &self,
        group_id: u64,
        repo_name: &str,
        visibility: &str,
    ) -> Result<GitLabProject> {
        if let Some(existing) = self.find_project(group_id, repo_name).await? {
            debug!("Project '{}' already exists on GitLab", repo_name);
            return Ok(existing);
        }

        debug!("Creating GitLab project '{}'", repo_name);

        let vis = match visibility {
            "public" => VisibilityLevel::Public,
            "internal" => VisibilityLevel::Internal,
            _ => VisibilityLevel::Private,
        };

        let endpoint = gitlab::api::projects::CreateProject::builder()
            .name(repo_name)
            .path(repo_name)
            .namespace_id(group_id)
            .visibility(vis)
            .initialize_with_readme(false)
            .build()
            .map_err(|e| MigrationError::Config(e.to_string()))?;

        let project: GitLabProject = endpoint
            .query_async(&self.client)
            .await
            .map_err(|e| MigrationError::GitLabApi {
                repo: repo_name.to_string(),
                message: format!("Failed to create project: {}", e),
            })?;

        Ok(project)
    }

    /// Injects the token into the project's http_url_to_repo so `git push`
    /// never prompts for credentials. Local file paths are returned unchanged.
    pub fn authenticated_remote(&self, http_url: &str) -> String {
        if !http_url.starts_with("http://") && !http_url.starts_with("https://") {
            return http_url.to_string();
        }
        if let Some(rest) = http_url.strip_prefix("https://") {
            return format!("https://oauth2:{}@{}", self.token, rest);
        }
        if let Some(rest) = http_url.strip_prefix("http://") {
            return format!("http://oauth2:{}@{}", self.token, rest);
        }
        http_url.to_string()
    }
}
