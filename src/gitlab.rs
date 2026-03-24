// src/gitlab.rs
// GitLab API client — resolves group IDs, ensures projects exist,
// and returns authenticated push URLs.

use crate::error::{MigrationError, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tracing::debug;

pub struct GitLabClient {
    client: Client,
    token: String,
    pub host: String,
    pub group: String,
    /// Full base URL, overridable for tests (default: https://<host>)
    base_url: String,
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

#[derive(Debug, Serialize)]
struct CreateProjectPayload {
    name: String,
    path: String,
    namespace_id: u64,
    visibility: String,
    initialize_with_readme: bool,
}

impl GitLabClient {
    pub fn new(host: &str, group: &str, token: &str) -> Result<Self> {
        let base_url = format!("https://{}", host);
        Self::new_with_base(host, group, token, &base_url)
    }

    pub fn new_with_base(
        host: &str,
        group: &str,
        token: &str,
        base_url: &str,
    ) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "PRIVATE-TOKEN",
            token.parse().map_err(|_| {
                MigrationError::Config("Invalid GitLab token format".into())
            })?,
        );

        let client = Client::builder()
            .default_headers(headers)
            .user_agent("github-to-gitlab-mirror/1.0")
            .build()
            .map_err(MigrationError::Http)?;

        Ok(Self {
            client,
            token: token.to_string(),
            host: host.to_string(),
            group: group.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    fn api_url(&self, path: &str) -> String {
        format!("{}/api/v4/{}", self.base_url, path)
    }

    /// Resolves the numeric group ID required for project creation.
    pub async fn resolve_group_id(&self) -> Result<u64> {
        let encoded = urlencoding::encode(&self.group);
        let url = self.api_url(&format!("groups/{}", encoded));
        debug!("Resolving GitLab group: {}", self.group);

        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(MigrationError::Http)?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(MigrationError::GitLabApi {
                repo: self.group.clone(),
                message: format!(
                    "Could not resolve group '{}'. HTTP {}: {}",
                    self.group, status, body
                ),
            });
        }

        let group: GitLabGroup =
            resp.json().await.map_err(MigrationError::Http)?;
        Ok(group.id)
    }

    /// Returns the existing project if found, or `None`.
    pub async fn find_project(
        &self,
        group_id: u64,
        repo_name: &str,
    ) -> Result<Option<GitLabProject>> {
        let url = self.api_url(&format!(
            "groups/{}/projects?search={}&per_page=10",
            group_id, repo_name
        ));

        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(MigrationError::Http)?;
        let projects: Vec<GitLabProject> =
            resp.json().await.map_err(MigrationError::Http)?;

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
        let payload = CreateProjectPayload {
            name: repo_name.to_string(),
            path: repo_name.to_string(),
            namespace_id: group_id,
            visibility: visibility.to_string(),
            initialize_with_readme: false,
        };

        let url = self.api_url("projects");
        let resp = self
            .client
            .post(&url)
            .json(&payload)
            .send()
            .await
            .map_err(MigrationError::Http)?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(MigrationError::GitLabApi {
                repo: repo_name.to_string(),
                message: format!(
                    "Failed to create project. HTTP {}: {}",
                    status, body
                ),
            });
        }

        let project: GitLabProject =
            resp.json().await.map_err(MigrationError::Http)?;
        Ok(project)
    }

    /// Injects the token into the project's http_url_to_repo so `git push`
    /// never prompts for credentials. Local file paths are returned unchanged.
    pub fn authenticated_remote(&self, http_url: &str) -> String {
        if !http_url.starts_with("http://") && !http_url.starts_with("https://")
        {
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
