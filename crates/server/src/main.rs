use std::path::PathBuf;

use clap::Parser;
use curator_server::config::Config;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "curator-server",
    version,
    about = "Self-hosted Cargo registry server"
)]
struct Args {
    /// Path to a TOML config file.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let args = Args::parse();
    let config = Config::load(args.config.as_deref())?;
    config.validate()?;
    curator_server::run(config).await
}
