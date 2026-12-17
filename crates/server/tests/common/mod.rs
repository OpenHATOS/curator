// Re-exports the shared harness for this crate's integration tests. Each test
// crate uses a different subset of the helpers, hence the allow.
#![allow(unused_imports)]

use std::io::Write;

pub use curator_server::testing::*;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

/// The path the mock advisory-db serves its snapshot at.
pub const ADVISORY_DB_PATH: &str = "/advisory-db/tar.gz";

/// A minimal advisory file: a front matter block, a title and a body.
#[allow(dead_code)]
pub fn advisory_file(id: &str, package: &str) -> String {
    format!(
        "```toml\n[advisory]\nid = \"{id}\"\npackage = \"{package}\"\ndate = \"2024-03-25\"\n\n\
         [versions]\npatched = [\">=1.0.0\"]\n```\n\n# Problem in {package}\n\nSomething is wrong.\n"
    )
}

/// An advisory-db snapshot as a `tar.gz`. Each entry is `(path under crates/, body)`,
/// below the top-level directory GitHub puts in every tarball.
#[allow(dead_code)]
pub fn advisory_snapshot(files: &[(&str, String)]) -> Vec<u8> {
    let mut archive = tar::Builder::new(Vec::new());
    for (name, body) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(u64::try_from(body.len()).expect("body length fits u64"));
        header.set_mode(0o644);
        archive
            .append_data(
                &mut header,
                format!("advisory-db-main/crates/{name}"),
                body.as_bytes(),
            )
            .expect("append entry");
    }
    let tar_bytes = archive.into_inner().expect("finish tar");
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&tar_bytes).expect("gzip tar");
    gzip.finish().expect("finish gzip")
}

/// Serves `files` as one snapshot with `etag`. The mock answers one request, so
/// the next mounted mock answers the one after.
#[allow(dead_code)]
pub async fn serve_advisory_snapshot(
    advisory_db: &MockServer,
    etag: &str,
    files: &[(&str, String)],
) {
    Mock::given(method("GET"))
        .and(path(ADVISORY_DB_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("ETag", etag)
                .set_body_bytes(advisory_snapshot(files)),
        )
        .up_to_n_times(1)
        .mount(advisory_db)
        .await;
}
