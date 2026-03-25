# CLAUDE.md

This file tells Claude how to work in this codebase. Read it fully before making any changes.

---

## What this project does

`github_to_gitlab` is a Rust CLI that mirrors every repository from a GitHub organization to a GitLab group. It uses `git clone --mirror` and `git push --mirror` so every branch, tag, and commit is replicated exactly. The tool is designed to run on a schedule as a backup job.

---

## Build and run

```bash
# Build
cargo build --release

# Run (environment variables are the preferred way to configure)
export GITHUB_ORG="my-company"
export GITLAB_GROUP="my-company-backup"
export GITLAB_TOKEN="glpat-..."
export GITHUB_TOKEN="ghp-..."        # optional if gh CLI is authenticated
./target/release/github_to_gitlab

# Dry-run (lists repos, no cloning or pushing)
./target/release/github_to_gitlab --dry-run

# Verbose logging
RUST_LOG=debug ./target/release/github_to_gitlab
```

---

## Running tests

```bash
# Full suite
cargo test

# Unit tests only — fast, no network, no subprocess
cargo test --lib

# Integration tests only — real git subprocesses + wiremock HTTP
cargo test integration

# Show stdout (useful when debugging)
cargo test -- --nocapture

# Single-threaded (useful when debugging filesystem state)
cargo test -- --test-threads=1

# One specific test
cargo test bare_clone_path_appends_dot_git
```

Tests must pass before any PR. Never skip or `#[ignore]` a test without explaining why in a comment.

---

## Project structure

```
src/
├── main.rs              Entry point: parses config, sets up logging, calls Migrator::run()
├── config.rs            All CLI flags and env vars (clap). Add new settings here.
├── error.rs             MigrationError enum. Add new variants here, not ad-hoc strings.
├── git.rs               Async wrappers around the git binary. No business logic here.
├── github.rs            GitHub API client: list_repos() with gh CLI + REST fallback.
├── gitlab.rs            GitLab API client: resolve_group_id(), ensure_project(), authenticated_remote().
├── migrator.rs          Orchestration: traits, Migrator struct, concurrent pipeline, MigrationSummary.
└── tests/
    ├── mod.rs           Shared mocks (MockGitHub, MockGitLab, MockGitRunner), CallLog, fixtures.
    ├── git_tests.rs     Unit tests for git.rs — path math and subprocess behaviour.
    ├── github_tests.rs  Unit tests for github.rs — pagination, field mapping, headers.
    ├── gitlab_tests.rs  Unit tests for gitlab.rs — URL formatting, idempotency, error codes.
    ├── migrator_tests.rs  Unit tests for orchestration — fully mocked, no I/O.
    └── integration_tests.rs  End-to-end tests — wiremock + real git against local bare repos.
```

---

## Architecture: the three traits

The most important design decision in this codebase is that the `Migrator` struct never touches the network or the filesystem directly. Instead it works through three traits defined at the top of `migrator.rs`:

```
RepoSource   →  GitHubClient  (production) / MockGitHub  (tests)
ProjectSink  →  GitLabClient  (production) / MockGitLab  (tests)
GitRunner    →  RealGitRunner (production) / MockGitRunner (tests)
```

`Migrator::new()` builds real implementations. `Migrator::new_with_deps()` (test-only, gated with `#[cfg(test)]`) accepts mock implementations. This is the only way to write unit tests for orchestration logic without network access.

**Do not bypass this pattern.** If you need the `Migrator` to do something new, add a method to the appropriate trait first and provide both a real implementation and a mock.

---

## Adding a new feature — checklist

1. **New config flag** — add it to `Config` in `config.rs` with a `#[arg(...)]` attribute. Use `env = "..."` so it is also settable via environment variable.

2. **New API call** — add the method to the appropriate client (`github.rs` or `gitlab.rs`). If the migrator needs to call it, add it to the corresponding trait in `migrator.rs` and implement it on both the real client and the mock in `tests/mod.rs`.

3. **New error case** — add a variant to `MigrationError` in `error.rs`. Include the `repo` name in the variant payload whenever the error is repo-specific.

4. **New git operation** — add a free function to `git.rs` following the existing pattern (accept `repo_name: &str` as first argument; return `Result<_>`). Then add the method to the `GitRunner` trait, implement it on `RealGitRunner`, and add a no-op or programmable version to `MockGitRunner`.

5. **Tests** — every new function needs at least:
   - A unit test for the happy path
   - A unit test for the primary failure mode
   - An update to the relevant mock if a new trait method was added

---

## Test infrastructure

### MockGitHub
Controls what `list_repos()` returns.
```rust
MockGitHub::returning(vec![make_repo("alpha"), make_repo("beta")])
MockGitHub::failing("rate limit exceeded")
```

### MockGitLab
Controls what `resolve_group_id()` and `ensure_project()` return.
```rust
MockGitLab::new(42)                              // group_id = 42, all calls succeed
MockGitLab::new(0).with_group_id_error("not found")
MockGitLab::new(1).with_project_error("quota exceeded")
```

### MockGitRunner
Controls which git operations succeed or fail.
```rust
MockGitRunner::succeeding()
MockGitRunner::succeeding().with_clone_error("disk full")
MockGitRunner::succeeding().with_push_error("connection refused")
```

### CallLog / RecordedCall
Every mock records its calls into a `CallLog`. Use `count_of()` to assert how many times a specific operation ran:
```rust
let git = MockGitRunner::succeeding();
let log = git.calls.clone();
// ... run migrator ...
assert_eq!(log.count_of("push"),  2);
assert_eq!(log.count_of("clone"), 2);
assert_eq!(log.count_of("fetch"), 0);
```
Valid `count_of` keys: `"clone"`, `"fetch"`, `"push"`, `"ensure"`, `"resolve"`.

### Fixtures
```rust
make_repo("my-repo")     // returns a GitHubRepo with sensible defaults
make_project("my-repo")  // returns a GitLabProject with sensible defaults
test_config(workdir)     // returns a Config pointing at a tempdir
```

### wiremock (HTTP-layer tests)
`github_tests.rs` and `gitlab_tests.rs` use `wiremock::MockServer`. Start a server, mount `Mock` expectations, pass `server.uri()` as the base URL. wiremock panics on drop if an `expect(N)` was not met — use this to assert that certain requests were or were not made.

### tempfile (filesystem tests)
Use `TempDir::new().unwrap()` for any test that creates files or directories. `TempDir` deletes its directory on drop, so tests never leave state behind.

---

## URL and path conventions

### GitLab authenticated remote
Format: `https://oauth2:<token>@<host>/<group>/<repo>.git`

Constructed by `GitLabClient::authenticated_remote()`. The token is embedded so `git push` never prompts for credentials. This URL is never logged — do not add logging that would print it.

### GitLab API URLs
Handled by the `gitlab` crate via `GitlabBuilder::new(host, token)`. In tests, pass the wiremock server's URI as `base_url` to `GitLabClient::new_with_base()`. Note: `build_async()` calls `GET /api/v4/user` during construction — every test must mock this endpoint.

### GitHub API URLs
Handled by `octocrab::OctocrabBuilder::base_uri(url)`. In tests, pass the wiremock server's URI as the base URL to `GitHubClient::new_with_base()`. Never hardcode `https://api.github.com`.

### Bare clone paths
`git::bare_clone_path(workdir, repo_name)` returns `<workdir>/<repo_name>.git`. Always use this function — never construct bare clone paths manually.

---

## Error handling rules

- Always use `MigrationError` variants. Never use `.unwrap()` or `anyhow` in production code paths.
- Include the repo name in every error that is repo-specific. The `repo` field on `GitHubApi`, `GitLabApi`, and `GitOperation` variants is mandatory.
- `Migrator::run()` returns `Err` only for fatal errors (group resolution failure, GitHub list failure). Per-repo failures are collected into `MigrationSummary::failed` and the run continues.
- `?` is fine everywhere inside `mirror_one()` — failures bubble up to the `match` in `run()` which records them without aborting.

---

## Concurrency model

`Migrator::run()` uses `futures::stream::buffer_unordered(concurrency)` to process repos in parallel. `concurrency` comes from `--concurrency` (default 4). The `MigrationSummary` is behind a `tokio::sync::Mutex` so concurrent tasks can safely record results.

When adding any shared state that needs to be updated by concurrent tasks, use `Arc<tokio::sync::Mutex<T>>` following the existing pattern. Do not use `std::sync::Mutex` inside async code.

---

## What not to do

- **Do not add `unwrap()` in production code.** The only allowed `unwrap()` calls are in test code and in places where the invariant is truly unbreakable (e.g. `Arc::try_unwrap` after a `collect` that consumes all task handles).
- **Do not print the GitLab token.** The `authenticated_remote()` URL embeds the token — never pass this to `tracing::info!` or `println!`.
- **Do not hardcode API base URLs.** Always use `self.base_url` in clients so tests can redirect to a wiremock server.
- **Do not bypass the traits.** `mirror_one()` accepts `&dyn ProjectSink` and `&dyn GitRunner`. Do not change these to concrete types.
- **Do not add `tokio-process` as a direct dependency.** The `git.rs` module uses `tokio::process::Command` which is part of `tokio` with the `full` feature already enabled.
- **Do not create files in `/tmp` directly in tests.** Always use `tempfile::TempDir` so cleanup is automatic.

---

## Dependencies

| Crate                            | Purpose                                                      |
| -------------------------------- | ------------------------------------------------------------ |
| `tokio` (full)                   | Async runtime, process spawning, filesystem ops              |
| `octocrab`                       | GitHub API client — org repo listing with pagination         |
| `gitlab`                         | GitLab API client (Kitware) — group/project management       |
| `reqwest` (json, rustls-tls)     | HTTP transport layer used by octocrab/gitlab internally      |
| `serde` / `serde_json`           | JSON serialisation for API request/response bodies           |
| `clap` (derive, env)             | CLI argument parsing and env var binding                     |
| `thiserror`                      | Derive macro for `MigrationError`                            |
| `futures`                        | `StreamExt::buffer_unordered` for concurrent repo processing |
| `tracing` / `tracing-subscriber` | Structured logging; `RUST_LOG` controls verbosity            |
| `colored`                        | Terminal colour output in the summary and progress lines     |
| **dev only** `wiremock`          | HTTP mock server for API-layer unit tests                    |
| **dev only** `tempfile`          | Auto-cleaning temporary directories for filesystem tests     |

To add a new dependency: add it to `[dependencies]` in `Cargo.toml`, then run `cargo build` to verify it resolves. Prefer crates that are already in the dependency tree before adding new ones.
