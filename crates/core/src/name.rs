//! Crate names and sparse index paths.
//!
//! Names are validated against the crates.io rules. Cargo lowercases the
//! sparse index path, so the path is always derived from the lowercase name.

use thiserror::Error;

/// Maximum length of a crate name in characters.
const MAX_LEN: usize = 64;

/// Reasons a string is not a valid crate name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NameError {
    /// The name is empty or longer than 64 characters.
    #[error("crate name must be 1 to 64 characters")]
    Length,
    /// The first character is not an ASCII letter.
    #[error("crate name must start with an ASCII letter")]
    Start,
    /// The name contains a character other than an ASCII letter, digit, `-` or `_`.
    #[error("crate name contains invalid character {0:?}")]
    Char(char),
}

/// A validated crate name. Keeps the original spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateName(String);

impl CrateName {
    /// Validates `s` as a crate name.
    ///
    /// # Errors
    ///
    /// Returns [`NameError`] when the length, first character or any
    /// character breaks the naming rules.
    pub fn parse(s: &str) -> Result<Self, NameError> {
        if s.is_empty() || s.len() > MAX_LEN {
            return Err(NameError::Length);
        }
        if !s.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return Err(NameError::Start);
        }
        if let Some(c) = s
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || *c == '-' || *c == '_'))
        {
            return Err(NameError::Char(c));
        }
        Ok(Self(s.to_owned()))
    }

    /// The name with its original spelling.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name lowercased. This is the form used in index paths.
    #[must_use]
    pub fn lower(&self) -> String {
        self.0.to_ascii_lowercase()
    }

    /// The lowercased name with `-` replaced by `_`. Two names that share
    /// this form are treated as the same crate.
    #[must_use]
    pub fn normalized(&self) -> String {
        normalize(&self.0)
    }
}

/// The normalized form of a crate name: lowercase, with `-` replaced by `_`.
/// [`CrateName::normalized`] is this function applied to a valid name. Use
/// it for any name that may not be a valid [`CrateName`], such as an advisory
/// package, so that lookups match the `crates.normalized_name` column.
#[must_use]
pub fn normalize(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

/// Returns the sparse index path for a lowercase, valid crate name.
///
/// The name must be ASCII and already validated with [`CrateName::parse`].
#[must_use]
pub fn index_path(name_lower: &str) -> String {
    let n = name_lower;
    match n.len() {
        0 => String::new(),
        1 => format!("1/{n}"),
        2 => format!("2/{n}"),
        3 => format!("3/{}/{n}", &n[..1]),
        _ => format!("{}/{}/{n}", &n[..2], &n[2..4]),
    }
}

/// Parses a sparse index path and returns the crate name it addresses.
///
/// Returns `None` unless the path is exactly [`index_path`] of a valid,
/// lowercase name.
#[must_use]
pub fn parse_index_path(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let parsed = CrateName::parse(name).ok()?;
    if parsed.as_str() != parsed.lower() {
        return None;
    }
    (index_path(name) == path).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(index_path("a"), "1/a");
        assert_eq!(index_path("ab"), "2/ab");
        assert_eq!(index_path("abc"), "3/a/abc");
        assert_eq!(index_path("serde"), "se/rd/serde");
        assert_eq!(index_path("foo_bar"), "fo/o_/foo_bar");
    }

    #[test]
    fn parse_paths() {
        assert_eq!(parse_index_path("se/rd/serde").as_deref(), Some("serde"));
        assert_eq!(parse_index_path("3/a/abc").as_deref(), Some("abc"));
        assert_eq!(parse_index_path("xx/rd/serde"), None);
        assert_eq!(parse_index_path("se/rd/Serde"), None); // must be lowercase
    }

    #[test]
    fn normalization() {
        let n = CrateName::parse("Foo-Bar").unwrap();
        assert_eq!(n.lower(), "foo-bar");
        assert_eq!(n.normalized(), "foo_bar");
        assert!(CrateName::parse("1abc").is_err());
        assert!(CrateName::parse("a b").is_err());
        assert!(CrateName::parse(&"a".repeat(65)).is_err());
    }
}
