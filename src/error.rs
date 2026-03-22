// src/error.rs
use thiserror::Error;

#[derive(Error, Debug)]
pub enum MigrationError {
    #[error("GitHub API error for repo '{repo}': {message}")]
    GitHubApi { repo: String, message: String },

    #[error("GitLab API error for repo '{repo}': {message}")]
    GitLabApi { repo: String, message: String },

    #[error("Git operation failed for repo '{repo}': {message}")]
    GitOperation { repo: String, message: String },

    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Configuration error: {0}")]
    Config(String),
}

pub type Result<T> = std::result::Result<T, MigrationError>;
