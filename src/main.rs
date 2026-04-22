//! rmaha — Read-only MCP server for Aha!
//!
//! Exposes Aha! ideas, features, and releases as read-only MCP tools
//! with a SQLite cache and a normalized datastore for historical tracking.

mod aha;
mod cache;
mod datastore;
mod error;
mod format;
mod server;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use rmcp::ServiceExt;
use rmcp::transport::stdio;

use aha::AhaClient;
use cache::{Cache, CachedAha};
use datastore::DataStore;
use server::RmahaServer;

/// Read-only MCP server for Aha!
#[derive(Parser)]
#[command(name = "rmaha", version)]
struct Cli {
    /// Aha! base URL. Overrides AHA_URL from .env.
    #[arg(long, env = "AHA_URL")]
    url: Option<String>,

    /// Aha! Personal Access Token. Overrides AHA_PAT from .env.
    #[arg(long, env = "AHA_PAT")]
    pat: Option<String>,

    /// Aha! product/workspace prefix(es). Comma-separated for multiple (e.g. "COREBIP,TMUIM").
    #[arg(long, env = "AHA_PRODUCT")]
    product: Option<String>,

    /// Path to additional .env file (optional)
    #[arg(long)]
    env_file: Option<String>,

    /// Directory for SQLite databases
    #[arg(long, default_value = "~/.cache/rmaha")]
    cache_dir: String,

    /// Cache TTL in seconds (default: 4 hours)
    #[arg(long, default_value = "14400")]
    ttl: u64,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Sync ideas to local datastore
    Sync {
        #[command(subcommand)]
        action: SyncAction,
    },
}

#[derive(Subcommand)]
enum SyncAction {
    /// Full sync: fetch all ideas and populate datastore
    Full,
    /// Incremental sync: fetch only ideas updated since last sync
    Incremental,
    /// Prune history entries older than N days
    Prune {
        /// Number of days to keep (default: 30)
        #[arg(long, default_value = "30")]
        days: u32,
    },
    /// Show sync status
    Status,
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(path)
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::from_filename(".env");
    let _ = dotenvy::from_path(expand_tilde("~/.config/clio/.env"));

    let cli = Cli::parse();

    if let Some(ref env_file) = cli.env_file {
        let _ = dotenvy::from_path(expand_tilde(env_file));
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let url = cli
        .url
        .or_else(|| std::env::var("AHA_URL").ok())
        .expect("AHA_URL must be set via --url or AHA_URL env var");

    let pat = cli
        .pat
        .or_else(|| std::env::var("AHA_PAT").ok())
        .ok_or_else(|| anyhow::anyhow!("AHA_PAT not set (use --pat or .env file)"))?;

    let cache_dir = expand_tilde(&cli.cache_dir);
    let db_path = cache_dir.join("cache.db");
    let ds_path = cache_dir.join("datastore.db");

    // Handle sync subcommands — no MCP server needed
    if let Some(Command::Sync { action }) = cli.command {
        let product_str = cli
            .product
            .or_else(|| std::env::var("AHA_PRODUCT").ok())
            .ok_or_else(|| anyhow::anyhow!("AHA_PRODUCT not set"))?;
        let products: Vec<&str> = product_str.split(',').map(|s| s.trim()).collect();

        let ds = DataStore::open(&ds_path)?;

        match action {
            SyncAction::Full => {
                let client = AhaClient::new(&url, &pat)?;
                let mut total = crate::datastore::SyncStats { fetched: 0, new: 0, updated: 0 };
                for product in &products {
                    eprintln!("Full sync for {product}...");
                    let stats = ds.sync_full(&client, product).await?;
                    eprintln!("  {} fetched, {} new, {} updated", stats.fetched, stats.new, stats.updated);
                    total.fetched += stats.fetched;
                    total.new += stats.new;
                    total.updated += stats.updated;
                }
                eprintln!("Total: {} fetched, {} new, {} updated", total.fetched, total.new, total.updated);
            }
            SyncAction::Incremental => {
                let client = AhaClient::new(&url, &pat)?;
                let mut total = crate::datastore::SyncStats { fetched: 0, new: 0, updated: 0 };
                for product in &products {
                    eprintln!("Incremental sync for {product}...");
                    let stats = ds.sync_incremental(&client, product).await?;
                    eprintln!("  {} fetched, {} new, {} updated", stats.fetched, stats.new, stats.updated);
                    total.fetched += stats.fetched;
                    total.new += stats.new;
                    total.updated += stats.updated;
                }
                eprintln!("Total: {} fetched, {} new, {} updated", total.fetched, total.new, total.updated);
            }
            SyncAction::Prune { days } => {
                let count = ds.prune(days)?;
                eprintln!("Pruned {count} history entries older than {days} days.");
            }
            SyncAction::Status => {
                let status = ds.sync_status()?;
                eprintln!("Ideas in datastore: {}", status.total_ideas);
                eprintln!("History entries:    {}", status.history_entries);
                eprintln!(
                    "Last sync:          {}",
                    status.last_sync.as_deref().unwrap_or("never")
                );
                eprintln!(
                    "Oldest history:     {}",
                    status.oldest_history.as_deref().unwrap_or("none")
                );
            }
        }

        return Ok(());
    }

    // Default: MCP server mode
    tracing::info!(url = %url, "starting rmaha");

    let client = AhaClient::new(&url, &pat)?;
    let cache = Cache::open(&db_path, cli.ttl)?;
    let cached_aha = CachedAha::new(client, cache, db_path);
    let ds = DataStore::open(&ds_path)?;

    let server = RmahaServer::new(cached_aha, ds, cli.product)
        .serve(stdio())
        .await?;

    server.waiting().await?;
    Ok(())
}
