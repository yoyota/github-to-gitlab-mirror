// src/git.rs
// Thin async wrappers around `git` CLI commands.
// Using the system git binary keeps the dependency tree small and ensures
// credential helpers and SSH agent forwarding work exactly as configured.

use crate::error::{MigrationError, Result};
use std::path::{Path, PathBuf};
use tracing::debug;

async fn run_git(args: &[&str], cwd: Option<&Path>) -> Result<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    debug!("git {}", args.join(" "));

    let output =
        cmd.output()
            .await
            .map_err(|e| MigrationError::GitOperation {
                repo: "git".into(),
                message: format!("Failed to spawn git: {e}"),
            })?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(MigrationError::GitOperation {
            repo: "git".into(),
            message: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }
}

/// Returns the path where a repo's bare clone lives under `workdir`.
pub fn bare_clone_path(workdir: &str, repo_name: &str) -> PathBuf {
    PathBuf::from(workdir).join(format!("{}.git", repo_name))
}

/// Performs a fresh `git clone --mirror` into `<workdir>/<repo>.git`.
pub async fn clone_mirror(
    repo_name: &str,
    source_url: &str,
    workdir: &str,
) -> Result<PathBuf> {
    let target = bare_clone_path(workdir, repo_name);

    tokio::fs::create_dir_all(workdir).await.map_err(|e| {
        MigrationError::GitOperation {
            repo: repo_name.to_string(),
            message: format!("Could not create workdir: {e}"),
        }
    })?;

    run_git(
        &["clone", "--mirror", source_url, target.to_str().unwrap()],
        None,
    )
    .await
    .map_err(|e| MigrationError::GitOperation {
        repo: repo_name.to_string(),
        message: format!("clone --mirror failed: {e}"),
    })?;

    Ok(target)
}

/// Updates an existing bare clone with the latest refs from origin.
pub async fn fetch_all(repo_name: &str, clone_path: &Path) -> Result<()> {
    run_git(&["fetch", "--all", "--prune", "--tags"], Some(clone_path))
        .await
        .map_err(|e| MigrationError::GitOperation {
            repo: repo_name.to_string(),
            message: format!("fetch --all failed: {e}"),
        })?;
    Ok(())
}

/// Pushes all refs to `remote_url` using `--mirror`.
pub async fn push_mirror(
    repo_name: &str,
    clone_path: &Path,
    remote_url: &str,
) -> Result<()> {
    // Remove any previous "gitlab" remote so we can safely re-add it.
    let _ = run_git(&["remote", "remove", "gitlab"], Some(clone_path)).await;

    run_git(&["remote", "add", "gitlab", remote_url], Some(clone_path))
        .await
        .map_err(|e| MigrationError::GitOperation {
            repo: repo_name.to_string(),
            message: format!("remote add failed: {e}"),
        })?;

    run_git(&["push", "--mirror", "gitlab"], Some(clone_path))
        .await
        .map_err(|e| MigrationError::GitOperation {
            repo: repo_name.to_string(),
            message: format!("push --mirror failed: {e}"),
        })?;

    Ok(())
}

/// Removes the bare clone directory from disk.
pub async fn cleanup(repo_name: &str, clone_path: &Path) -> Result<()> {
    tokio::fs::remove_dir_all(clone_path).await.map_err(|e| {
        MigrationError::GitOperation {
            repo: repo_name.to_string(),
            message: format!("cleanup failed: {e}"),
        }
    })
}
