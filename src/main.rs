// src/main.rs
mod config;
mod error;
mod git;
mod github;
mod gitlab;
mod migrator;

#[cfg(test)]
mod tests;

use clap::Parser;
use colored::*;
use config::Config;
use migrator::Migrator;
use tracing_subscriber::{fmt, EnvFilter};

#[tokio::main]
async fn main() {
    let config = Config::parse();

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("github_to_gitlab=info,reqwest=warn,hyper=warn")
    });
    fmt()
        .with_env_filter(filter)
        .without_time()
        .compact()
        .init();

    print_banner(&config);

    let migrator = match Migrator::new(config).await {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{} {}", "Fatal:".red().bold(), e);
            std::process::exit(1);
        }
    };

    match migrator.run().await {
        Ok(summary) => {
            summary.print();
            if !summary.failed.is_empty() {
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("\n{} {}", "Fatal error:".red().bold(), e);
            std::process::exit(1);
        }
    }
}

fn print_banner(config: &Config) {
    println!("{}", "┌─────────────────────────────────────────┐".dimmed());
    println!(
        "{}  {}  {}",
        "│".dimmed(),
        "GitHub → GitLab Mirror".cyan().bold(),
        "│".dimmed()
    );
    println!("{}", "└─────────────────────────────────────────┘".dimmed());
    println!(
        "  Source:  {} / {}",
        "github.com".dimmed(),
        config.github_org.yellow()
    );
    println!(
        "  Target:  {} / {}",
        config.gitlab_host.dimmed(),
        config.gitlab_group.yellow()
    );
    println!("  Workdir: {}", config.workdir.dimmed());
    if config.dry_run {
        println!("  {}", "[ DRY RUN ]".yellow().bold());
    }
    println!();
}
