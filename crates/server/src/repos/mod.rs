//! Repository storage and lookup.

pub mod local;
pub mod model;
pub mod remote;
pub mod singleflight;
pub mod upstream;

use serde_json::Value;

/// What a repo knows about one crate's sparse index file.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexAnswer {
    /// The index lines, effective `yanked` already applied. `stale` marks an
    /// answer served from cache after the upstream could not be reached.
    /// Empty `lines` means the crate is known but has no versions here.
    Found { lines: Vec<Value>, stale: bool },
    /// The repo has no such crate.
    NotFound,
    /// The repo could not answer, with a reason for the client.
    Unavailable(String),
}

/// What a repo knows about one `.crate` download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    /// The file is stored locally under this SHA-256.
    Blob { sha256: String },
    /// The repo has no such version.
    NotFound,
    /// The upstream sent bytes that fail their checksum. Nothing was stored.
    BadGateway(String),
    /// The repo could not answer, with a reason for the client.
    Unavailable(String),
}
