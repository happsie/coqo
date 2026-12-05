// SPDX-License-Identifier: Apache-2.0

//! Links into a repository's web pages: a file, a commit, and the diff
//! between two commits (#932, ADR 0055 "Review on the host").
//!
//! Each builder takes the provider's [`ProviderKind`], the web UI's base
//! URL and the repository's path on it, and answers `None` for a provider
//! whose layout isn't known here (Bitbucket today). [`known_host`] names
//! the kind of the two big public hosts; anything else is learned from the
//! code host accounts the user signed in to.

use std::fmt::Write as _;

use crate::ProviderKind;

fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// The kind and web URL of a host known by name: `github.com` and
/// `gitlab.com`.
pub fn known_host(host: &str) -> Option<(ProviderKind, String)> {
    match host.to_ascii_lowercase().as_str() {
        "github.com" => Some((ProviderKind::Github, "https://github.com".to_owned())),
        "gitlab.com" => Some((ProviderKind::Gitlab, "https://gitlab.com".to_owned())),
        _ => None,
    }
}

/// The web page of `path`, lines `lines` (1-based, inclusive), in `repo`'s
/// `owner/name` at commit `sha` on `web_url`; `None` for a provider whose
/// layout is not known here.
pub fn blob_url(
    kind: ProviderKind,
    web_url: &str,
    repo: &str,
    sha: &str,
    path: &str,
    lines: (u32, u32),
) -> Option<String> {
    let web = web_url.trim_end_matches('/');
    let path = encode_path(path);
    let (a, b) = lines;
    let range = |one: String, many: String| if a == b { one } else { many };
    Some(match kind {
        ProviderKind::Github => format!(
            "{web}/{repo}/blob/{sha}/{path}#{}",
            range(format!("L{a}"), format!("L{a}-L{b}"))
        ),
        ProviderKind::Gitlab => format!(
            "{web}/{repo}/-/blob/{sha}/{path}#{}",
            range(format!("L{a}"), format!("L{a}-{b}"))
        ),
        ProviderKind::Gitea => format!(
            "{web}/{repo}/src/commit/{sha}/{path}#{}",
            range(format!("L{a}"), format!("L{a}-L{b}"))
        ),
        _ => return None,
    })
}

/// The web page of the commit `sha`.
pub fn commit_url(kind: ProviderKind, web_url: &str, repo: &str, sha: &str) -> Option<String> {
    let web = web_url.trim_end_matches('/');
    Some(match kind {
        ProviderKind::Github => format!("{web}/{repo}/commit/{sha}"),
        ProviderKind::Gitlab => format!("{web}/{repo}/-/commit/{sha}"),
        ProviderKind::Gitea => format!("{web}/{repo}/commit/{sha}"),
        _ => return None,
    })
}

/// The web page comparing commit `from` with commit `to`.
pub fn compare_url(
    kind: ProviderKind,
    web_url: &str,
    repo: &str,
    from: &str,
    to: &str,
) -> Option<String> {
    let web = web_url.trim_end_matches('/');
    Some(match kind {
        ProviderKind::Github | ProviderKind::Gitea => {
            format!("{web}/{repo}/compare/{from}...{to}")
        }
        ProviderKind::Gitlab => format!("{web}/{repo}/-/compare/{from}...{to}"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEB: &str = "https://h.example/";

    #[test]
    fn blob_links_follow_the_providers_layout() {
        let url = |kind, lines| blob_url(kind, WEB, "o/r", "abc", "src/a b.rs", lines);
        assert_eq!(
            url(ProviderKind::Github, (3, 5)).as_deref(),
            Some("https://h.example/o/r/blob/abc/src/a%20b.rs#L3-L5")
        );
        assert_eq!(
            url(ProviderKind::Gitlab, (3, 3)).as_deref(),
            Some("https://h.example/o/r/-/blob/abc/src/a%20b.rs#L3")
        );
        assert_eq!(
            url(ProviderKind::Gitea, (3, 5)).as_deref(),
            Some("https://h.example/o/r/src/commit/abc/src/a%20b.rs#L3-L5")
        );
        assert_eq!(url(ProviderKind::Bitbucket, (3, 5)), None);
    }

    #[test]
    fn commit_links_follow_the_providers_layout() {
        let url = |kind| commit_url(kind, WEB, "o/r", "abc");
        assert_eq!(
            url(ProviderKind::Github).as_deref(),
            Some("https://h.example/o/r/commit/abc")
        );
        assert_eq!(
            url(ProviderKind::Gitlab).as_deref(),
            Some("https://h.example/o/r/-/commit/abc")
        );
        assert_eq!(
            url(ProviderKind::Gitea).as_deref(),
            Some("https://h.example/o/r/commit/abc")
        );
        assert_eq!(url(ProviderKind::Bitbucket), None);
    }

    #[test]
    fn compare_links_follow_the_providers_layout() {
        let url = |kind| compare_url(kind, WEB, "o/r", "abc", "def");
        assert_eq!(
            url(ProviderKind::Github).as_deref(),
            Some("https://h.example/o/r/compare/abc...def")
        );
        assert_eq!(
            url(ProviderKind::Gitlab).as_deref(),
            Some("https://h.example/o/r/-/compare/abc...def")
        );
        assert_eq!(
            url(ProviderKind::Gitea).as_deref(),
            Some("https://h.example/o/r/compare/abc...def")
        );
        assert_eq!(url(ProviderKind::Bitbucket), None);
    }

    #[test]
    fn two_hosts_are_known_by_name() {
        assert_eq!(
            known_host("GitHub.com"),
            Some((ProviderKind::Github, "https://github.com".into()))
        );
        assert_eq!(
            known_host("gitlab.com"),
            Some((ProviderKind::Gitlab, "https://gitlab.com".into()))
        );
        assert_eq!(known_host("git.example.com"), None);
    }
}
