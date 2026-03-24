// src/github.rs
// GitHub API client — fetches the full repository list for an org,
// handling pagination automatically. Tries `gh` CLI first; falls back
// to the REST API when a GITHUB_TOKEN is provided.

use crate::error::{MigrationError, Result};
use reqwest::Client;
use serde::Deserialize;
use tracing::{debug, info, warn};

#[derive(Debug, Deserialize, Clone)]
pub struct GitHubRepo {
    pub name: String,
    pub ssh_url: String,
    #[allow(dead_code)]
    pub clone_url: String,
    pub archived: bool,
    pub private: bool,
    pub default_branch: String,
}

pub struct GitHubClient {
    client: Client,
    token: String,
    org: String,
    /// Base URL, overridable for tests (default: https://api.github.com)
    base_url: String,
}

impl GitHubClient {
    #[allow(dead_code)]
    pub fn new(org: &str, token: &str) -> Result<Self> {
        Self::new_with_base(org, token, "https://api.github.com")
    }

    pub fn new_with_base(
        org: &str,
        token: &str,
        base_url: &str,
    ) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            "application/vnd.github+json".parse().unwrap(),
        );
        headers.insert("X-GitHub-Api-Version", "2022-11-28".parse().unwrap());
        if !token.is_empty() {
            headers.insert(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", token).parse().unwrap(),
            );
        }

        let client = Client::builder()
            .default_headers(headers)
            .user_agent("github-to-gitlab-mirror/1.0")
            .build()
            .map_err(MigrationError::Http)?;

        Ok(Self {
            client,
            token: token.to_string(),
            org: org.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    /// Returns all repos in the org, walking through every API page.
    pub async fn list_repos(&self) -> Result<Vec<GitHubRepo>> {
        // Try `gh` CLI first (handles SSO orgs transparently).
        if self.token.is_empty() {
            match self.list_repos_via_gh_cli().await {
                Ok(repos) => return Ok(repos),
                Err(_) => {
                    warn!(
                        "gh CLI unavailable or unauthenticated — \
                         falling back to REST API. Set GITHUB_TOKEN to authenticate."
                    );
                }
            }
        }
        self.list_repos_via_api().await
    }

    async fn list_repos_via_gh_cli(&self) -> Result<Vec<GitHubRepo>> {
        let output = tokio::process::Command::new("gh")
            .args([
                "repo",
                "list",
                &self.org,
                "--limit",
                "1000",
                "--json",
                "name,sshUrl,url,isArchived,isPrivate,defaultBranchRef",
            ])
            .output()
            .await
            .map_err(|e| MigrationError::GitOperation {
                repo: "gh-cli".into(),
                message: format!("Failed to invoke gh CLI: {e}"),
            })?;

        if !output.status.success() {
            return Err(MigrationError::GitOperation {
                repo: "gh-cli".into(),
                message: String::from_utf8_lossy(&output.stderr).to_string(),
            });
        }

        #[derive(Deserialize)]
        struct GhRepo {
            name: String,
            #[serde(rename = "sshUrl")]
            ssh_url: String,
            url: String,
            #[serde(rename = "isArchived")]
            is_archived: bool,
            #[serde(rename = "isPrivate")]
            is_private: bool,
            #[serde(rename = "defaultBranchRef")]
            default_branch_ref: Option<serde_json::Value>,
        }

        let raw: Vec<GhRepo> = serde_json::from_slice(&output.stdout)?;
        let repos: Vec<GitHubRepo> = raw
            .into_iter()
            .map(|r| {
                let default_branch = r
                    .default_branch_ref
                    .as_ref()
                    .and_then(|v| v.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("main")
                    .to_string();
                GitHubRepo {
                    name: r.name,
                    ssh_url: r.ssh_url,
                    clone_url: format!("{}.git", r.url),
                    archived: r.is_archived,
                    private: r.is_private,
                    default_branch,
                }
            })
            .collect();

        info!("gh CLI returned {} repositories", repos.len());
        Ok(repos)
    }

    pub async fn list_repos_via_api(&self) -> Result<Vec<GitHubRepo>> {
        self.list_repos_via_api_paged(100).await
    }

    /// Inner implementation with a configurable page size — used directly by
    /// tests so they don't need to synthesise 100-item pages.
    pub async fn list_repos_via_api_paged(
        &self,
        per_page: usize,
    ) -> Result<Vec<GitHubRepo>> {
        let mut all_repos: Vec<GitHubRepo> = Vec::new();
        let mut page = 1u32;

        loop {
            let url = format!(
                "{}/orgs/{}/repos?per_page={}&page={}",
                self.base_url, self.org, per_page, page
            );
            debug!("Fetching GitHub page {}", page);

            let response = self
                .client
                .get(&url)
                .send()
                .await
                .map_err(MigrationError::Http)?;

            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                return Err(MigrationError::GitHubApi {
                    repo: self.org.clone(),
                    message: format!("HTTP {status}: {body}"),
                });
            }

            let batch: Vec<GitHubRepo> =
                response.json().await.map_err(MigrationError::Http)?;
            let count = batch.len();
            all_repos.extend(batch);

            // A batch smaller than per_page means we've reached the last page.
            if count < per_page {
                break;
            }
            page += 1;
        }

        info!(
            "REST API returned {} repositories (across {} pages)",
            all_repos.len(),
            page
        );
        Ok(all_repos)
    }
}
