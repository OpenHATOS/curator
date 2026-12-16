//! `curator audit`: the audit log, newest first.

use anyhow::Result;

use crate::{config::Ctx, output};

#[derive(clap::Args, Debug)]
pub struct Args {
    /// Keep only entries with this action, such as `repo.create`.
    #[arg(long)]
    action: Option<String>,
    /// Page number, from 1.
    #[arg(long)]
    page: Option<u32>,
}

pub async fn run(ctx: &Ctx, args: &Args) -> Result<()> {
    let page = ctx
        .client
        .audit(args.page, None, args.action.as_deref())
        .await?;
    if ctx.json {
        return output::print_json(&page);
    }
    let rows = page
        .items
        .iter()
        .map(|entry| {
            vec![
                output::when(entry.at),
                entry.actor.clone(),
                entry.action.clone(),
                entry.target.clone(),
            ]
        })
        .collect();
    println!(
        "{}",
        output::table(&["at", "actor", "action", "target"], rows)
    );
    println!("{} entries in total", page.total);
    Ok(())
}
