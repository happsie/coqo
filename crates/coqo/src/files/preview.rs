// SPDX-License-Identifier: Apache-2.0

//! The rendered preview of a markdown file tab (#596): the modes, and where
//! a preview's links and images point. The text rendered is the tab's
//! buffer, not the disk, so a side-by-side preview follows each keystroke.
//! See `docs/design/files.md`.

use std::path::{Path, PathBuf};

/// How a markdown file tab shows its file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewMode {
    /// The source only: how every file shows.
    #[default]
    Source,
    /// The rendered document only.
    Preview,
    /// The source and, beside it, the rendered document.
    Split,
}

impl PreviewMode {
    /// The name saved with the layout.
    pub fn name(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Preview => "preview",
            Self::Split => "split",
        }
    }

    /// The mode saved as `name`; an unknown one is the source.
    pub fn from_name(name: &str) -> Self {
        match name {
            "preview" => Self::Preview,
            "split" => Self::Split,
            _ => Self::Source,
        }
    }

    pub fn shows_source(self) -> bool {
        self != Self::Preview
    }

    pub fn shows_preview(self) -> bool {
        self != Self::Source
    }
}

/// Whether `name` is a markdown file, which has a preview.
pub fn is_markdown(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx")
}

/// Where a link of a preview goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// An address for the browser: `http:`, `https:` or `mailto:` only.
    External(String),
    /// A file of the workspace, root-relative.
    File(String),
    /// Somewhere in this document, or nowhere that can be opened.
    Nowhere,
}

/// Where the link `href` written in the file `file` (root-relative) points.
pub fn resolve_link(file: &str, href: &str) -> LinkTarget {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return LinkTarget::Nowhere;
    }
    if let Some(rest) = href.strip_prefix("//") {
        return LinkTarget::External(format!("https://{rest}"));
    }
    if has_scheme(href) {
        // A file from a cloned repository is not trusted: any other scheme
        // (`file:`, a custom app's) could launch a program with one click.
        return if is_web_link(href) {
            LinkTarget::External(href.to_owned())
        } else {
            LinkTarget::Nowhere
        };
    }
    match join(file, href) {
        Some(path) => LinkTarget::File(path),
        None => LinkTarget::Nowhere,
    }
}

/// The file on disk an image `src` of the file `file` is, under the root
/// folder `root_dir`; `None` for a remote or embedded image.
pub fn resolve_image(root_dir: &Path, file: &str, src: &str) -> Option<PathBuf> {
    let src = src.trim();
    if src.is_empty() || src.starts_with("//") || has_scheme(src) {
        return None;
    }
    join(file, src).map(|path| root_dir.join(path))
}

/// Whether `href` (which has a scheme) is one the browser may open.
fn is_web_link(href: &str) -> bool {
    href.split_once(':').is_some_and(|(scheme, _)| {
        ["http", "https", "mailto"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
    })
}

fn has_scheme(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else {
        return false;
    };
    scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// `dest` (relative to `file`'s folder, or to the root with a leading `/`),
/// without query and fragment, as a normalised root-relative path. `None`
/// when it leaves the root.
fn join(file: &str, dest: &str) -> Option<String> {
    let dest = dest.split(['#', '?']).next().unwrap_or_default();
    let dest = percent_decode(dest);
    let mut parts: Vec<&str> = Vec::new();
    let relative = if let Some(rooted) = dest.strip_prefix('/') {
        rooted
    } else {
        parts.extend(file.split('/').filter(|p| !p.is_empty()));
        parts.pop();
        dest.as_str()
    };
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_resolve_against_the_files_folder() {
        use LinkTarget::*;
        assert_eq!(resolve_link("docs/a.md", "b.md"), File("docs/b.md".into()));
        assert_eq!(
            resolve_link("docs/a.md", "./x/b.md#top"),
            File("docs/x/b.md".into())
        );
        assert_eq!(
            resolve_link("docs/a.md", "../README.md"),
            File("README.md".into())
        );
        assert_eq!(
            resolve_link("docs/a.md", "/src/lib.rs"),
            File("src/lib.rs".into())
        );
        assert_eq!(
            resolve_link("a.md", "my%20file.md"),
            File("my file.md".into())
        );
        assert_eq!(resolve_link("a.md", "../out.md"), Nowhere);
        assert_eq!(resolve_link("a.md", "#section"), Nowhere);
    }

    #[test]
    fn external_links_go_to_the_browser() {
        use LinkTarget::*;
        assert_eq!(
            resolve_link("a.md", "https://example.com/x"),
            External("https://example.com/x".into())
        );
        assert_eq!(
            resolve_link("a.md", "mailto:me@example.com"),
            External("mailto:me@example.com".into())
        );
        assert_eq!(
            resolve_link("a.md", "//example.com"),
            External("https://example.com".into())
        );
        assert_eq!(
            resolve_link("a.md", "HTTP://example.com"),
            External("HTTP://example.com".into())
        );
    }

    #[test]
    fn links_with_other_schemes_open_nothing() {
        for href in [
            "file:///Users/me/tool.app",
            "smb://server/share",
            "someapp://do-something",
            "C:\\tools\\run.exe",
        ] {
            assert_eq!(resolve_link("a.md", href), LinkTarget::Nowhere, "{href}");
        }
    }

    #[test]
    fn images_are_found_next_to_the_file() {
        let root = Path::new("/w");
        assert_eq!(
            resolve_image(root, "docs/a.md", "img/p.png"),
            Some(PathBuf::from("/w/docs/img/p.png"))
        );
        assert_eq!(resolve_image(root, "a.md", "https://x.io/p.png"), None);
        assert_eq!(
            resolve_image(root, "a.md", "data:image/png;base64,AA"),
            None
        );
    }

    #[test]
    fn modes_round_trip_through_their_names() {
        for mode in [
            PreviewMode::Source,
            PreviewMode::Preview,
            PreviewMode::Split,
        ] {
            assert_eq!(PreviewMode::from_name(mode.name()), mode);
        }
        assert_eq!(PreviewMode::from_name("nonsense"), PreviewMode::Source);
    }
}
