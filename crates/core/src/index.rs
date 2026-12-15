//! Sparse index lines: the serde model, file parsing and rendering.
//!
//! The raw [`serde_json::Value`] of each line is the source of truth that the
//! server stores. The typed [`IndexLine`] is only a view used for validation
//! and lookups, so fields this crate does not know about survive untouched.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One version entry of a sparse index file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexLine {
    pub name: String,
    pub vers: String,
    #[serde(default)]
    pub deps: Vec<IndexDep>,
    pub cksum: String,
    #[serde(default)]
    pub features: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub yanked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features2: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_version: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

/// A dependency entry inside an [`IndexLine`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexDep {
    pub name: String,
    pub req: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default = "default_true")]
    pub default_features: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

fn default_true() -> bool {
    true
}

/// Parses an index file body, one JSON object per line.
///
/// Returns each parsed line together with its raw [`Value`], and the number
/// of lines that were skipped because they were not valid JSON or did not
/// deserialize to [`IndexLine`]. Blank lines are ignored and not counted as
/// skipped.
#[must_use]
pub fn parse_index_file(body: &str) -> (Vec<(IndexLine, Value)>, usize) {
    let mut lines = Vec::new();
    let mut skipped = 0;
    for text in body.lines() {
        if text.trim().is_empty() {
            continue;
        }
        let Ok(raw) = serde_json::from_str::<Value>(text) else {
            skipped += 1;
            continue;
        };
        match IndexLine::deserialize(&raw) {
            Ok(line) => lines.push((line, raw)),
            Err(_) => skipped += 1,
        }
    }
    (lines, skipped)
}

/// Sets the `yanked` key of a raw index line, leaving every other key as is.
///
/// The key is inserted when it is missing. A non-object value is left alone.
pub fn set_yanked(raw: &mut Value, yanked: bool) {
    if let Value::Object(map) = raw {
        map.insert("yanked".to_owned(), Value::Bool(yanked));
    }
}

/// Renders raw index lines as a file: one compact JSON object per line, each
/// terminated by `\n`.
pub fn render_index_file(lines: impl IntoIterator<Item = Value>) -> String {
    let mut out = String::new();
    for line in lines {
        // `Display` for `Value` is compact JSON and cannot fail.
        out.push_str(&line.to_string());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const V2_LINE: &str = r#"{"name":"foo","vers":"1.0.0","deps":[],"cksum":"abc","features":{},"yanked":false,"v":2,"features2":{"x":["dep:y"]},"future_key":{"a":1}}"#;

    #[test]
    fn roundtrip_preserves_unknown_fields() {
        let (lines, skipped) = parse_index_file(V2_LINE);
        assert_eq!(skipped, 0);
        assert_eq!(lines.len(), 1);

        let (_, mut raw) = lines.into_iter().next().unwrap();
        set_yanked(&mut raw, true);
        let out = render_index_file([raw]);

        assert!(out.contains(r#""future_key":{"a":1}"#), "{out}");
        assert!(out.contains(r#""yanked":true"#), "{out}");
        assert!(out.contains(r#""features2":{"x":["dep:y"]}"#), "{out}");
        assert!(out.ends_with('\n'));
        assert_eq!(out.lines().count(), 1);
    }

    #[test]
    fn malformed_line_skipped() {
        let body = format!(
            "{}\n{{not json\n{}\n",
            r#"{"name":"a","vers":"1.0.0","cksum":"1"}"#,
            r#"{"name":"a","vers":"1.0.1","cksum":"2"}"#,
        );
        let (lines, skipped) = parse_index_file(&body);
        assert_eq!(lines.len(), 2);
        assert_eq!(skipped, 1);
    }

    #[test]
    fn empty_file() {
        let (lines, skipped) = parse_index_file("");
        assert_eq!(lines.len(), 0);
        assert_eq!(skipped, 0);
    }

    #[test]
    fn blank_lines_are_not_skipped() {
        let body = "\n{\"name\":\"a\",\"vers\":\"1.0.0\",\"cksum\":\"1\"}\n\n";
        let (lines, skipped) = parse_index_file(body);
        assert_eq!(lines.len(), 1);
        assert_eq!(skipped, 0);
    }

    #[test]
    fn minimal_line_parses_with_defaults() {
        let body = r#"{"name":"a","vers":"1.0.0","cksum":"1"}"#;
        let (lines, skipped) = parse_index_file(body);
        assert_eq!(skipped, 0);
        let (line, _) = &lines[0];
        assert_eq!(line.deps.len(), 0);
        assert!(line.features.is_empty());
        assert!(!line.yanked);
        assert_eq!(line.v, None);
    }

    #[test]
    fn dep_default_features_defaults_to_true() {
        let body = r#"{"name":"a","vers":"1.0.0","cksum":"1","deps":[{"name":"d","req":"^1"}]}"#;
        let (lines, _) = parse_index_file(body);
        assert!(lines[0].0.deps[0].default_features);
    }

    #[test]
    fn set_yanked_inserts_missing_key() {
        let mut raw = json!({"name":"a","vers":"1.0.0","cksum":"1"});
        set_yanked(&mut raw, true);
        assert_eq!(raw["yanked"], json!(true));
        assert_eq!(raw["name"], json!("a"));
        assert_eq!(raw["cksum"], json!("1"));
    }

    #[test]
    fn render_is_compact_and_newline_terminated() {
        let out = render_index_file([json!({"a":1}), json!({"b":[true]})]);
        assert_eq!(out, "{\"a\":1}\n{\"b\":[true]}\n");
    }
}
