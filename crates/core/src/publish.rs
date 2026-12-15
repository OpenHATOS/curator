//! Cargo publish request bodies: wire parsing and conversion to index lines.
//!
//! The body is a `u32` little-endian length, the JSON metadata, a `u32`
//! little-endian length, then the `.crate` file bytes.

use std::collections::BTreeMap;

use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Errors from [`parse_publish_body`].
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    /// A length prefix or chunk runs past the end of the body.
    #[error("publish body is truncated")]
    Truncated,
    /// Bytes remain after the `.crate` chunk.
    #[error("publish body has {0} trailing bytes")]
    TrailingBytes(usize),
    /// The metadata chunk is not valid publish metadata JSON.
    #[error("invalid publish metadata JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),
}

/// A parsed `cargo publish` request.
#[derive(Debug, Clone, PartialEq)]
pub struct PublishRequest {
    pub meta: PublishMeta,
    pub crate_bytes: Bytes,
}

/// The metadata cargo sends with a publish. Fields not listed here are ignored.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PublishMeta {
    pub name: String,
    pub vers: String,
    #[serde(default)]
    pub deps: Vec<PublishDep>,
    #[serde(default)]
    pub features: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub links: Option<String>,
    #[serde(default)]
    pub rust_version: Option<String>,
}

/// A dependency as cargo sends it in the publish metadata.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PublishDep {
    pub name: String,
    pub version_req: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default = "default_true")]
    pub default_features: bool,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub registry: Option<String>,
    #[serde(default)]
    pub explicit_name_in_toml: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_kind() -> String {
    "normal".to_owned()
}

/// Splits a publish body into its metadata and `.crate` bytes.
///
/// # Errors
///
/// Returns [`PublishError::Truncated`] when a length prefix or chunk is cut
/// short, [`PublishError::TrailingBytes`] when data follows the `.crate`
/// chunk, and [`PublishError::InvalidJson`] when the metadata is not valid.
pub fn parse_publish_body(body: &[u8]) -> Result<PublishRequest, PublishError> {
    let mut rest = body;
    let json = take_chunk(&mut rest)?;
    let crate_bytes = take_chunk(&mut rest)?;
    if !rest.is_empty() {
        return Err(PublishError::TrailingBytes(rest.len()));
    }
    let meta = serde_json::from_slice(json)?;
    Ok(PublishRequest {
        meta,
        crate_bytes: Bytes::copy_from_slice(crate_bytes),
    })
}

/// Reads one `u32` LE length prefix and the chunk it describes, advancing `rest`.
fn take_chunk<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8], PublishError> {
    let (len_bytes, after) = rest
        .split_first_chunk::<4>()
        .ok_or(PublishError::Truncated)?;
    let len = u32::from_le_bytes(*len_bytes) as usize;
    if after.len() < len {
        return Err(PublishError::Truncated);
    }
    let (chunk, tail) = after.split_at(len);
    *rest = tail;
    Ok(chunk)
}

/// Builds the sparse index line for a publish.
///
/// `cksum` is the hex SHA-256 of the `.crate` bytes. Null `target`,
/// `registry`, `package`, `links` and `rust_version` keys are omitted. Feature
/// values that use `dep:` or `?/` move to `features2`, and the line then
/// carries `"v": 2`.
#[must_use]
pub fn to_index_line(meta: &PublishMeta, cksum: &str) -> Value {
    let mut features = Map::new();
    let mut features2 = Map::new();
    for (feature, values) in &meta.features {
        let uses_v2_syntax = values
            .iter()
            .any(|value| value.contains("dep:") || value.contains("?/"));
        let target = if uses_v2_syntax {
            &mut features2
        } else {
            &mut features
        };
        target.insert(feature.clone(), json!(values));
    }

    let mut line = Map::new();
    line.insert("name".to_owned(), json!(meta.name));
    line.insert("vers".to_owned(), json!(meta.vers));
    line.insert(
        "deps".to_owned(),
        Value::Array(meta.deps.iter().map(index_dep).collect()),
    );
    line.insert("cksum".to_owned(), json!(cksum));
    line.insert("features".to_owned(), Value::Object(features));
    line.insert("yanked".to_owned(), json!(false));
    if let Some(links) = &meta.links {
        line.insert("links".to_owned(), json!(links));
    }
    if !features2.is_empty() {
        line.insert("v".to_owned(), json!(2));
        line.insert("features2".to_owned(), Value::Object(features2));
    }
    if let Some(rust_version) = &meta.rust_version {
        line.insert("rust_version".to_owned(), json!(rust_version));
    }
    Value::Object(line)
}

/// Converts one publish dependency to its index form.
///
/// A renamed dependency takes the alias as `name` and the real crate name as
/// `package`.
fn index_dep(dep: &PublishDep) -> Value {
    let (name, package) = match &dep.explicit_name_in_toml {
        Some(alias) => (alias.clone(), Some(dep.name.clone())),
        None => (dep.name.clone(), None),
    };
    let mut out = Map::new();
    out.insert("name".to_owned(), json!(name));
    out.insert("req".to_owned(), json!(dep.version_req));
    out.insert("features".to_owned(), json!(dep.features));
    out.insert("optional".to_owned(), json!(dep.optional));
    out.insert("default_features".to_owned(), json!(dep.default_features));
    if let Some(target) = &dep.target {
        out.insert("target".to_owned(), json!(target));
    }
    out.insert("kind".to_owned(), json!(dep.kind));
    if let Some(registry) = &dep.registry {
        out.insert("registry".to_owned(), json!(registry));
    }
    if let Some(package) = package {
        out.insert("package".to_owned(), json!(package));
    }
    Value::Object(out)
}

/// The version string used as the uniqueness key within a crate.
///
/// Build metadata is dropped, so `1.0.0+a` and `1.0.0+b` map to the same key.
/// Pre-release identifiers are kept.
#[must_use]
pub fn version_key(v: &semver::Version) -> String {
    let mut v = v.clone();
    v.build = semver::BuildMetadata::EMPTY;
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes a publish body the way cargo does.
    fn encode(meta_json: &str, crate_bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&u32::try_from(meta_json.len()).unwrap().to_le_bytes());
        out.extend_from_slice(meta_json.as_bytes());
        out.extend_from_slice(&u32::try_from(crate_bytes.len()).unwrap().to_le_bytes());
        out.extend_from_slice(crate_bytes);
        out
    }

    fn meta(json: &str) -> PublishMeta {
        serde_json::from_str(json).unwrap()
    }

    const BASE_META: &str = r#"{"name":"foo","vers":"1.0.0","deps":[],"features":{},"authors":["a"],"description":"d","license":"MIT","links":null,"rust_version":null,"badges":{},"readme":null}"#;

    #[test]
    fn parses_cargo_body() {
        let json = r#"{"name":"foo","vers":"1.2.3","deps":[{"name":"serde","version_req":"^1","features":["derive"],"optional":false,"default_features":true,"target":null,"kind":"normal","registry":null,"explicit_name_in_toml":null}],"features":{"default":["serde"]},"authors":["x"],"description":"d","license":"MIT","links":"foo-sys","rust_version":"1.70","readme":null,"badges":{},"categories":[],"keywords":[],"documentation":null,"homepage":null,"repository":null,"readme_file":null}"#;
        let body = encode(json, b"CRATE");

        let req = parse_publish_body(&body).unwrap();

        assert_eq!(req.meta.name, "foo");
        assert_eq!(req.meta.vers, "1.2.3");
        assert_eq!(req.meta.deps.len(), 1);
        assert_eq!(req.meta.deps[0].name, "serde");
        assert_eq!(req.meta.deps[0].version_req, "^1");
        assert_eq!(req.meta.deps[0].features, vec!["derive".to_owned()]);
        assert_eq!(req.meta.deps[0].kind, "normal");
        assert_eq!(req.meta.features["default"], vec!["serde".to_owned()]);
        assert_eq!(req.meta.links.as_deref(), Some("foo-sys"));
        assert_eq!(req.meta.rust_version.as_deref(), Some("1.70"));
        assert_eq!(req.crate_bytes.as_ref(), b"CRATE");
    }

    #[test]
    fn dep_fields_default_when_missing() {
        let json = r#"{"name":"foo","vers":"1.0.0","deps":[{"name":"bar","version_req":"*"}]}"#;
        let req = parse_publish_body(&encode(json, b"")).unwrap();
        let dep = &req.meta.deps[0];
        assert_eq!(dep.features, Vec::<String>::new());
        assert!(!dep.optional);
        assert!(dep.default_features);
        assert_eq!(dep.target, None);
        assert_eq!(dep.kind, "normal");
        assert_eq!(dep.registry, None);
        assert_eq!(dep.explicit_name_in_toml, None);
    }

    #[test]
    fn rejects_truncated() {
        let body = encode(BASE_META, b"CRATE");
        assert!(matches!(
            parse_publish_body(&[]),
            Err(PublishError::Truncated)
        ));
        assert!(matches!(
            parse_publish_body(&body[..2]),
            Err(PublishError::Truncated)
        ));
        assert!(matches!(
            parse_publish_body(&body[..body.len() - 1]),
            Err(PublishError::Truncated)
        ));
        // Crate length prefix present but the crate chunk missing.
        assert!(matches!(
            parse_publish_body(&body[..body.len() - 5]),
            Err(PublishError::Truncated)
        ));
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut body = encode(BASE_META, b"CRATE");
        body.extend_from_slice(b"xy");
        assert!(matches!(
            parse_publish_body(&body),
            Err(PublishError::TrailingBytes(2))
        ));
    }

    #[test]
    fn rejects_invalid_json() {
        let body = encode("{not json", b"x");
        assert!(matches!(
            parse_publish_body(&body),
            Err(PublishError::InvalidJson(_))
        ));
    }

    #[test]
    fn renamed_dep_maps_to_package() {
        let m = meta(
            r#"{"name":"foo","vers":"1.0.0","deps":[{"name":"real-name","version_req":"^2","explicit_name_in_toml":"alias","kind":"dev","target":"cfg(unix)"}]}"#,
        );
        let line = to_index_line(&m, "sum");
        let dep = &line["deps"][0];
        assert_eq!(dep["name"], json!("alias"));
        assert_eq!(dep["package"], json!("real-name"));
        assert_eq!(dep["req"], json!("^2"));
        assert_eq!(dep["kind"], json!("dev"));
        assert_eq!(dep["target"], json!("cfg(unix)"));
    }

    #[test]
    fn unrenamed_dep_has_no_package_key() {
        let m = meta(r#"{"name":"foo","vers":"1.0.0","deps":[{"name":"bar","version_req":"*"}]}"#);
        let line = to_index_line(&m, "sum");
        let dep = line["deps"][0].as_object().unwrap();
        assert!(!dep.contains_key("package"));
        assert!(!dep.contains_key("target"));
        assert!(!dep.contains_key("registry"));
        assert_eq!(dep["name"], json!("bar"));
    }

    #[test]
    fn registry_passthrough() {
        let m = meta(
            r#"{"name":"foo","vers":"1.0.0","deps":[{"name":"bar","version_req":"*","registry":"https://github.com/rust-lang/crates.io-index"}]}"#,
        );
        let line = to_index_line(&m, "sum");
        assert_eq!(
            line["deps"][0]["registry"],
            json!("https://github.com/rust-lang/crates.io-index")
        );
    }

    #[test]
    fn dep_features_go_to_features2() {
        let m = meta(r#"{"name":"foo","vers":"1.0.0","features":{"a":["dep:x"],"b":["c"]}}"#);
        let line = to_index_line(&m, "sum");
        assert_eq!(line["features"], json!({"b":["c"]}));
        assert_eq!(line["features2"], json!({"a":["dep:x"]}));
        assert_eq!(line["v"], json!(2));
    }

    #[test]
    fn weak_dep_syntax_goes_to_features2() {
        let m = meta(r#"{"name":"foo","vers":"1.0.0","features":{"w":["x?/y"]}}"#);
        let line = to_index_line(&m, "sum");
        assert_eq!(line["features"], json!({}));
        assert_eq!(line["features2"], json!({"w":["x?/y"]}));
        assert_eq!(line["v"], json!(2));
    }

    #[test]
    fn plain_line_has_no_v2_keys() {
        let m = meta(r#"{"name":"foo","vers":"1.0.0","features":{"b":["c"]}}"#);
        let line = to_index_line(&m, "sum");
        assert_eq!(line["features"], json!({"b":["c"]}));
        assert!(line.get("v").is_none());
        assert!(line.get("features2").is_none());
    }

    #[test]
    fn index_line_top_level_keys() {
        let m = meta(
            r#"{"name":"foo","vers":"1.0.0-alpha.1","links":"foo-sys","rust_version":"1.70"}"#,
        );
        let line = to_index_line(&m, "abc123");
        assert_eq!(line["name"], json!("foo"));
        assert_eq!(line["vers"], json!("1.0.0-alpha.1"));
        assert_eq!(line["deps"], json!([]));
        assert_eq!(line["cksum"], json!("abc123"));
        assert_eq!(line["yanked"], json!(false));
        assert_eq!(line["links"], json!("foo-sys"));
        assert_eq!(line["rust_version"], json!("1.70"));

        let bare = to_index_line(&meta(BASE_META), "x");
        assert!(bare.get("links").is_none());
        assert!(bare.get("rust_version").is_none());
    }

    #[test]
    fn version_key_strips_build() {
        let v = semver::Version::parse("1.0.0+a").unwrap();
        assert_eq!(version_key(&v), "1.0.0");
        let v = semver::Version::parse("1.0.0-alpha.1").unwrap();
        assert_eq!(version_key(&v), "1.0.0-alpha.1");
    }
}
