// SPDX-License-Identifier: Apache-2.0

//! A workspace root's paths against its repository's. git names files from
//! the work tree's top, which may be above the root: the root's folder in
//! the repository is its `prefix` ([`RepoInfo::prefix`], `""` at the top).
//!
//! [`RepoInfo::prefix`]: coqo_protocol::methods::git::RepoInfo::prefix

/// The repository-relative path of the root-relative `path`.
pub fn repo_path(prefix: &str, path: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        path.to_owned()
    } else {
        format!("{prefix}/{path}")
    }
}

/// The root-relative path of the repository-relative `path`, if it is in
/// the root.
pub fn root_path(prefix: &str, path: &str) -> Option<String> {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return Some(path.to_owned());
    }
    path.strip_prefix(prefix)
        .and_then(|p| p.strip_prefix('/'))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{repo_path, root_path};

    #[test]
    fn paths_map_between_the_root_and_the_repository() {
        assert_eq!(root_path("", "a/b.rs").as_deref(), Some("a/b.rs"));
        assert_eq!(
            root_path("services/api", "services/api/src/cart.rs").as_deref(),
            Some("src/cart.rs")
        );
        // Outside the root, or a sibling folder sharing the name's start.
        assert_eq!(root_path("services/api", "services/web/x.rs"), None);
        assert_eq!(root_path("services/api", "services/api2/x.rs"), None);
        assert_eq!(
            repo_path("services/api", "src/cart.rs"),
            "services/api/src/cart.rs"
        );
        assert_eq!(repo_path("", "src/cart.rs"), "src/cart.rs");
        // A folder entry keeps its slash; a prefix written with one works.
        assert_eq!(
            root_path("services/api/", "services/api/out/").as_deref(),
            Some("out/")
        );
        assert_eq!(repo_path("services/api/", "out"), "services/api/out");
    }
}
