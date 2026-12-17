//! `curator status` (who am I, plus statistics) and `curator stats`.

use anyhow::Result;
use curator_core::api::Stats;
use serde_json::json;

use crate::{config::Ctx, output};

pub async fn status(ctx: &Ctx) -> Result<()> {
    let me = ctx.client.me().await?;
    let stats = ctx.client.stats().await?;
    if ctx.json {
        return output::print_json(&json!({ "url": ctx.url.as_str(), "me": me, "stats": stats }));
    }
    println!("url:       {}", ctx.url);
    println!("user:      {}", me.username);
    println!("role: {}", me.role);
    print_stats(&stats);
    Ok(())
}

pub async fn stats(ctx: &Ctx) -> Result<()> {
    let stats = ctx.client.stats().await?;
    if ctx.json {
        return output::print_json(&stats);
    }
    print_stats(&stats);
    Ok(())
}

fn print_stats(stats: &Stats) {
    println!("repos:     {}", stats.repos);
    println!("crates:    {}", stats.crates);
    println!("versions:  {}", stats.versions);
    println!(
        "blob size: {} ({} cached)",
        output::human_bytes(stats.blob_bytes),
        stats.cached_blobs
    );
    for health in &stats.upstreams {
        let verdict = if health.ok {
            "ok".to_owned()
        } else if health.last_checked_at.is_none() {
            "not checked yet".to_owned()
        } else {
            let error = health.last_error.as_deref().unwrap_or("unknown error");
            format!("error: {error}")
        };
        println!("upstream:  {} {verdict}", health.repo);
    }
}
