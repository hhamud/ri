//! ri Server - Main entry point

use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Path to the SQLite database that stores server configuration and sessions
    #[arg(short, long, value_name = "PATH")]
    config: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init();
    let args = Args::parse();
    let db_path = match args.config {
        Some(path) => path,
        None => ri_server::runtime_config::default_database_path()?,
    };
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let config = ri_server::server::load_config(&db_path).await?;
    log::info!("📄 Loading configuration from: {}", db_path.display());

    log::info!("🔧 Starting ri Server...");
    log::info!("   Bind address: {}", config.bind_addr);
    log::info!("   Model: {}", config.model.model);

    let server = ri_server::Server::new_with_database(config, &db_path).await?;
    server.run().await?;

    Ok(())
}
