//! Output helpers: tables, JSON, human-readable values, and the confirmation
//! that guards destructive commands.

use std::io::{self, IsTerminal, Write};

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use comfy_table::Table;
use curator_core::{api::RepoKind, scope::Scope};
use serde::Serialize;

/// A table with a header row and body rows.
pub fn table(headers: &[&str], rows: Vec<Vec<String>>) -> Table {
    let mut table = Table::new();
    table.set_header(headers);
    for row in rows {
        table.add_row(row);
    }
    table
}

/// Prints `value` as pretty JSON, exactly as the API structured it.
pub fn print_json<T: Serialize + ?Sized>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

/// Prints a confirmation unless JSON output is on, where nothing else is printed.
pub fn say(json: bool, message: impl std::fmt::Display) {
    if !json {
        println!("{message}");
    }
}

pub fn kind_name(kind: RepoKind) -> &'static str {
    match kind {
        RepoKind::Remote => "remote",
        RepoKind::Local => "local",
        RepoKind::Virtual => "virtual",
    }
}

pub fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Read => "read",
        Scope::Publish => "publish",
        Scope::Admin => "admin",
    }
}

pub fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// A timestamp for people: `2026-12-15 19:20 UTC`.
pub fn when(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M UTC").to_string()
}

pub fn opt_when(time: Option<DateTime<Utc>>) -> String {
    time.map_or_else(|| "-".to_owned(), when)
}

/// A byte count in binary units: `512 B`, `3.2 MiB`.
#[allow(clippy::cast_precision_loss)]
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)];
    for (unit, size) in UNITS {
        if bytes >= size {
            return format!("{:.1} {unit}", bytes as f64 / size as f64);
        }
    }
    format!("{bytes} B")
}

/// Asks before a destructive command. `--yes` skips the question. Without a
/// terminal there is nobody to ask, so the command is refused.
///
/// # Errors
///
/// Refused when stdin is not a terminal, and when the answer is not yes.
pub fn confirm(question: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        bail!("refusing without --yes (stdin is not a terminal)");
    }
    eprint!("{question} [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if matches!(answer.trim(), "y" | "Y" | "yes") {
        Ok(())
    } else {
        bail!("aborted")
    }
}
