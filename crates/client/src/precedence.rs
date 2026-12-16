//! Warnings about the member order of a virtual repo, shared by the CLI and
//! the MCP server so both say the same thing.

use curator_core::api::RepoKind;

/// One line for each remote member that ranks above a local member. A remote
/// above a local wins every name the local holds, so it is worth a warning.
/// A member whose kind is unknown is never warned about.
#[must_use]
pub fn precedence_warnings(members: &[(String, Option<RepoKind>)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, (remote, kind)) in members.iter().enumerate() {
        if *kind != Some(RepoKind::Remote) {
            continue;
        }
        for (local, local_kind) in &members[index + 1..] {
            if *local_kind == Some(RepoKind::Local) {
                lines.push(format!(
                    "warning: remote \"{remote}\" ranks above local \"{local}\""
                ));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str, kind: RepoKind) -> (String, Option<RepoKind>) {
        (name.to_owned(), Some(kind))
    }

    #[test]
    fn remote_above_local_warns() {
        let members = vec![
            member("crates-io", RepoKind::Remote),
            member("private", RepoKind::Local),
        ];
        assert_eq!(
            precedence_warnings(&members),
            vec!["warning: remote \"crates-io\" ranks above local \"private\"".to_owned()]
        );
    }

    #[test]
    fn local_above_remote_is_quiet() {
        let members = vec![
            member("private", RepoKind::Local),
            member("crates-io", RepoKind::Remote),
        ];
        assert_eq!(precedence_warnings(&members), Vec::<String>::new());
    }

    #[test]
    fn unknown_member_is_not_warned_about() {
        let members = vec![
            ("ghost".to_owned(), None),
            member("private", RepoKind::Local),
        ];
        assert_eq!(precedence_warnings(&members), Vec::<String>::new());
    }
}
