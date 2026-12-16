//! `curator resolve`: what each member of a virtual repo says about a crate name.

use anyhow::Result;

use curator_core::api::ResolveResult;

use crate::{
    config::Ctx,
    output::{self, kind_name},
};

#[derive(clap::Args, Debug)]
pub struct Args {
    /// The virtual repo to resolve through.
    repo: String,
    /// The crate name to look up.
    name: String,
}

pub async fn run(ctx: &Ctx, args: &Args) -> Result<()> {
    let result = ctx.client.resolve(&args.repo, &args.name).await?;
    if ctx.json {
        return output::print_json(&result);
    }
    println!("{}", header(&result));
    let rows = result
        .members
        .iter()
        .map(|member| {
            vec![
                member.member.clone(),
                kind_name(member.kind).to_owned(),
                member.state.clone(),
            ]
        })
        .collect();
    println!("{}", output::table(&["member", "kind", "state"], rows));
    if result.multiple_members_have_name {
        println!("note: more than one member has this crate name; the first in order owns it");
    }
    Ok(())
}

/// Who serves the name, or the member at which resolution stops.
fn header(result: &ResolveResult) -> String {
    match (&result.owner, result.fail_closed) {
        (Some(owner), _) => format!("owner: {owner}"),
        (None, true) => {
            let blocker = result
                .members
                .iter()
                .find(|member| member.state == "unavailable")
                .map_or("?", |member| member.member.as_str());
            format!("fail-closed at {blocker}")
        }
        (None, false) => "owner: none".to_owned(),
    }
}
