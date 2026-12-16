//! `curator setup`: the cargo configuration that points a machine at a virtual repo.

use anyhow::{Result, bail};

use crate::config::Ctx;

#[derive(clap::Args, Debug)]
pub struct Args {
    /// The virtual repo to use.
    #[arg(value_name = "VIRTUAL")]
    repo: String,
    /// The name cargo uses for the registry.
    #[arg(long, default_value = "curator")]
    registry_name: String,
}

pub async fn run(ctx: &Ctx, args: &Args) -> Result<()> {
    let settings = ctx.client.get_settings().await?;
    let repo = ctx.client.get_repo(&args.repo).await?;
    if repo.kind != curator_core::api::RepoKind::Virtual {
        bail!("{} is not a virtual repo; setup needs one", args.repo);
    }
    // The public URL, when the server has one, is the address clients really use.
    let base = settings
        .public_url
        .as_deref()
        .filter(|url| !url.is_empty())
        .unwrap_or(ctx.url.as_str())
        .trim_end_matches('/');
    let name = &args.registry_name;
    let repo_name = &args.repo;
    println!("# .cargo/config.toml");
    println!("[registries.{name}]");
    println!("index = \"sparse+{base}/r/{repo_name}/index/\"");
    println!("credential-provider = [\"cargo:token\"]");
    println!();
    println!("[source.crates-io]");
    println!("replace-with = \"{name}\"");
    println!();
    println!("cargo login --registry {name} <token>");
    println!();
    println!(
        "note: crates-io is replaced, so always pass `--registry {name}` to cargo publish/search; requires cargo ≥ 1.74"
    );
    Ok(())
}
