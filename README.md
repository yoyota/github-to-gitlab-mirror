# github-to-gitlab

A Rust CLI tool that mirrors every repository from a GitHub organization to a GitLab group — including all branches, tags, and commit history.

---

## Features

- **Full mirror** — `git clone --mirror` + `git push --mirror` replicates every ref
- **Paginated GitHub API** — handles orgs with 100+ repositories automatically
- **Auto-creates GitLab projects** — no manual setup required per repo
- **Idempotent** — re-running fetches updates instead of re-cloning
- **Concurrent** — configurable parallelism (`--concurrency`, default 4)
- **Graceful failures** — one failing repo never aborts the rest
- **Dry-run mode** — preview the repo list without touching anything

---

## Prerequisites

| Tool              | Purpose                         |
| ----------------- | ------------------------------- |
| Rust 1.75+        | [rustup.rs](https://rustup.rs)  |
| `git`             | Must be in `$PATH`              |
| GitHub CLI (`gh`) | Recommended; falls back to PAT  |
| SSH key           | Added to both GitHub and GitLab |

---

## Build

```bash
cargo build --release
# Binary: ./target/release/github_to_gitlab
```

---

## Usage

```bash
export GITHUB_ORG="my-company"
export GITLAB_GROUP="my-company-backup"
export GITLAB_TOKEN="glpat-xxxxxxxxxxxx"   # needs api + write_repository scopes
export GITHUB_TOKEN="ghp_xxxxxxxxxxxx"     # optional if gh CLI is authenticated

./target/release/github_to_gitlab
```

### All flags

```
--github-org       GitHub organization name          [env: GITHUB_ORG]
--gitlab-group     GitLab group name                 [env: GITLAB_GROUP]
--gitlab-host      GitLab host (default: gitlab.com) [env: GITLAB_HOST]
--gitlab-token     GitLab PAT                        [env: GITLAB_TOKEN]
--github-token     GitHub PAT (optional)             [env: GITHUB_TOKEN]
--workdir          Working dir for bare clones       [env: WORKDIR, default: /tmp/github_mirror]
--concurrency      Parallel mirrors (default: 4)
--visibility       GitLab project visibility (default: private)
--dry-run          List repos without cloning
```

### Dry run

```bash
github_to_gitlab --github-org my-company --gitlab-group my-backup \
  --gitlab-token glpat-... --dry-run
```

### Verbose logging

```bash
RUST_LOG=debug github_to_gitlab ...
```

---

## Running tests

```bash
# All tests
cargo test

# Unit tests only (no subprocess, no network)
cargo test --lib

# Integration tests only (real git, wiremock HTTP)
cargo test integration

# With stdout (for debugging)
cargo test -- --nocapture

# Single-threaded (useful when debugging filesystem state)
cargo test -- --test-threads=1
```

---

## Project structure

```
src/
├── main.rs              Entry point, banner, logging setup
├── config.rs            CLI + env config (clap)
├── error.rs             Domain error types (thiserror)
├── github.rs            GitHub API client (gh CLI + REST fallback, pagination)
├── gitlab.rs            GitLab API client (group resolution, project creation)
├── git.rs               Async wrappers around git subprocess
├── migrator.rs          Orchestration: traits, concurrency, summary report
└── tests/
    ├── mod.rs           Shared mocks, call recorder, fixture builders
    ├── git_tests.rs     Unit tests — path construction, subprocess behaviour
    ├── github_tests.rs  Unit tests — pagination, field mapping, headers
    ├── gitlab_tests.rs  Unit tests — URL formatting, idempotency, errors
    ├── migrator_tests.rs  Unit tests — orchestration logic (fully mocked)
    └── integration_tests.rs  E2E tests — wiremock + real git
```

---

## GitLab token scopes

| Scope              | Reason                                |
| ------------------ | ------------------------------------- |
| `api`              | Read/write group and project metadata |
| `write_repository` | Push to repositories                  |

---

## Cron (nightly backup)

```cron
0 2 * * * GITHUB_ORG=my-company GITLAB_GROUP=my-backup GITLAB_TOKEN=glpat-... \
  /opt/bin/github_to_gitlab >> /var/log/github_mirror.log 2>&1
```

---

## Exit codes

| Code | Meaning                                             |
| ---- | --------------------------------------------------- |
| `0`  | All repos mirrored successfully                     |
| `1`  | One or more repos failed, or a fatal error occurred |
