// SPDX-License-Identifier: Apache-2.0

//! Releases, versions and update channels, found without GitHub's REST API.
//!
//! The stable channel learns the latest release's tag from where
//! `releases/latest/download/manifest.json` redirects; the pre channel reads
//! the releases Atom feed (`releases.atom`). Only what the updater needs is
//! read: the tag, the notes and when it was published. None of it is
//! trusted for integrity: the version that counts is the signed manifest's,
//! and the files are checked against it.

use semver::Version;

use crate::UpdateError;

/// The largest releases feed the updater reads (GitHub's lists the ten
/// newest releases with their notes as HTML: a few hundred KiB).
pub const MAX_FEED_BYTES: usize = 4 * 1024 * 1024;

/// The longest release notes kept from the feed.
const MAX_NOTES_CHARS: usize = 64 * 1024;

/// Which releases are offered (`updates.channel`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Channel {
    /// Releases only (`"stable"`, the default): GitHub's latest release,
    /// never a pre-release.
    #[default]
    Stable,
    /// Pre-releases too (`"pre"`): the newest of the recent releases.
    Pre,
}

/// A release found on GitHub, before anything of it is verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The tag, `vX.Y.Z` (checked to be `v` + a version).
    pub tag: String,
    /// The release notes (plain text with `#` headings and `- ` items), if
    /// known.
    pub notes: Option<String>,
    /// When it was published or last updated (RFC 3339), if known.
    pub published_at: Option<String>,
}

/// The version in `tag` (`v` + semver, exactly as the version prints), if
/// it is one. Tags go into download URLs, so nothing else is accepted.
pub fn tag_version(tag: &str) -> Option<Version> {
    let version = Version::parse(tag.strip_prefix('v')?).ok()?;
    (format!("v{version}") == tag).then_some(version)
}

/// Whether `offered` is an update from `current` on `channel`: strictly
/// newer, and not a pre-release unless the channel takes them. Never a
/// downgrade, never the same version again.
pub fn is_update(offered: &Version, current: &Version, channel: Channel) -> bool {
    if !offered.pre.is_empty() && channel == Channel::Stable {
        return false;
    }
    offered > current
}

/// The release to offer from the feed's `releases` on `channel`: the
/// newest by version whose tag is a version, if it is an update from
/// `current`.
pub fn pick(releases: Vec<Release>, current: &Version, channel: Channel) -> Option<Release> {
    releases
        .into_iter()
        .filter_map(|r| Some((tag_version(&r.tag)?, r)))
        .filter(|(v, _)| is_update(v, current, channel))
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, r)| r)
}

/// The releases in GitHub's releases Atom feed, newest first as listed.
/// Each `<entry>`'s tag is the last segment of its `<id>`
/// (`tag:github.com,2008:Repository/<n>/<tag>`); entries whose tag is not a
/// version are skipped. The feed holds no drafts, and says nothing about
/// pre-releases: the version decides (see [`is_update`]).
pub fn parse_feed(bytes: &[u8]) -> Result<Vec<Release>, UpdateError> {
    let bad = |e: &dyn std::fmt::Display| {
        UpdateError::Format(format!("GitHub's releases feed is not valid: {e}"))
    };
    let text = std::str::from_utf8(bytes).map_err(|e| bad(&e))?;
    // No DTDs (roxmltree's default), so no entity expansion.
    let doc = roxmltree::Document::parse(text).map_err(|e| bad(&e))?;
    let root = doc.root_element();
    if root.tag_name().name() != "feed" {
        return Err(bad(&"no <feed>"));
    }
    let mut releases = Vec::new();
    for entry in root
        .children()
        .filter(|c| c.is_element() && c.tag_name().name() == "entry")
    {
        let Some(tag) = child(entry, "id")
            .and_then(|id| id.text())
            .and_then(|id| id.trim().rsplit('/').next())
            .filter(|tag| tag_version(tag).is_some())
        else {
            continue;
        };
        let notes = child(entry, "content")
            .and_then(|c| c.text())
            .map(html_to_text);
        let published_at = child(entry, "updated")
            .and_then(|u| u.text())
            .map(|u| u.trim().to_owned());
        releases.push(Release {
            tag: tag.to_owned(),
            notes,
            published_at,
        });
    }
    Ok(releases)
}

/// The first child element of `node` named `name`.
fn child<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

/// GitHub's rendered release notes (HTML) as the plain text the update
/// popover shows: headings become `## `, list items `- `, block ends line
/// breaks; every other tag is dropped and entities are decoded. The result
/// is shown as text, never as markup.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        push_text(&mut out, &rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            rest = "";
            break;
        };
        let tag = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        match (name.as_str(), closing) {
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => out.push_str("\n## "),
            ("li", false) => out.push_str("\n- "),
            ("br", _)
            | (
                "p" | "ul" | "ol" | "li" | "div" | "pre" | "blockquote" | "h1" | "h2" | "h3" | "h4"
                | "h5" | "h6",
                true,
            ) => out.push('\n'),
            _ => {}
        }
    }
    push_text(&mut out, rest);
    let lines: Vec<String> = out
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty() && l != "-" && l != "##")
        .collect();
    let mut text = lines.join("\n");
    if text.chars().count() > MAX_NOTES_CHARS {
        text = text.chars().take(MAX_NOTES_CHARS).collect();
        text.push('…');
    }
    text
}

/// Append HTML text with its entities decoded and its line breaks as
/// spaces (structure comes from the tags).
fn push_text(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        push_spaced(out, &rest[..amp]);
        let after = &rest[amp + 1..];
        let decoded = after
            .find(';')
            .filter(|&end| end <= 10)
            .and_then(|end| Some((entity(&after[..end])?, end)));
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    push_spaced(out, rest);
}

fn push_spaced(out: &mut String, text: &str) {
    out.extend(text.chars().map(|c| if c == '\n' { ' ' } else { c }));
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            let code = match name.strip_prefix('#')? {
                hex if hex.starts_with(['x', 'X']) => u32::from_str_radix(&hex[1..], 16).ok()?,
                dec => dec.parse().ok()?,
            };
            char::from_u32(code).filter(|c| !c.is_control() || *c == '\n')
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn release(tag: &str) -> Release {
        Release {
            tag: tag.into(),
            notes: None,
            published_at: None,
        }
    }

    #[test]
    fn only_newer_versions_and_pre_releases_only_on_pre() {
        let current = v("0.2.0");
        assert!(is_update(&v("0.2.1"), &current, Channel::Stable));
        assert!(!is_update(&v("0.2.0"), &current, Channel::Stable));
        assert!(
            !is_update(&v("0.1.9"), &current, Channel::Pre),
            "no downgrades"
        );
        assert!(!is_update(&v("0.3.0-rc.1"), &current, Channel::Stable));
        assert!(is_update(&v("0.3.0-rc.1"), &current, Channel::Pre));
        assert!(!is_update(&v("0.2.0-rc.1"), &current, Channel::Pre));
        // From a pre-release, its release is newer.
        assert!(is_update(&v("0.3.0"), &v("0.3.0-rc.2"), Channel::Stable));
    }

    #[test]
    fn tags_are_exactly_v_and_a_version() {
        assert_eq!(tag_version("v0.3.1"), Some(v("0.3.1")));
        assert_eq!(tag_version("v0.3.0-rc.1"), Some(v("0.3.0-rc.1")));
        for bad in ["0.3.1", "v0.3", "v0.3.1/../x", "v0.3.1%2F", "v 0.3.1", "vx"] {
            assert_eq!(tag_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn picks_the_newest_offer() {
        let releases = || {
            vec![
                release("v0.2.1"),
                release("v0.3.0-rc.1"),
                release("not-a-version"),
                release("v0.1.0"),
            ]
        };
        let current = v("0.2.0");
        let pick_tag =
            |channel, current: &Version| pick(releases(), current, channel).map(|r| r.tag);
        assert_eq!(
            pick_tag(Channel::Stable, &current).as_deref(),
            Some("v0.2.1")
        );
        assert_eq!(
            pick_tag(Channel::Pre, &current).as_deref(),
            Some("v0.3.0-rc.1")
        );
        assert_eq!(pick_tag(Channel::Pre, &v("0.3.0")), None);
    }

    #[test]
    fn reads_githubs_feed() {
        let feed = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:media="http://search.yahoo.com/mrss/" xml:lang="en-US">
  <id>tag:github.com,2008:https://github.com/happsie/coqo/releases</id>
  <title>Release notes from coqo</title>
  <entry>
    <id>tag:github.com,2008:Repository/1473466260/v0.3.1</id>
    <updated>2026-11-30T09:12:30Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/happsie/coqo/releases/tag/v0.3.1"/>
    <title>Coqo 0.3.1</title>
    <content type="html">&lt;h2&gt;What&amp;#39;s Changed&lt;/h2&gt;
&lt;ul&gt;
&lt;li&gt;feat(editor): squiggles (&lt;a href=&quot;https://github.com/happsie/coqo/issues/498&quot;&gt;#498&lt;/a&gt;) &amp;amp; more&lt;/li&gt;
&lt;li&gt;fix: &amp;lt;script&amp;gt; is text&lt;/li&gt;
&lt;/ul&gt;</content>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1473466260/nightly</id>
    <updated>2026-11-29T09:12:30Z</updated>
    <title>Nightly</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1473466260/v0.3.0</id>
    <updated>2026-11-29T08:00:00Z</updated>
    <title>Coqo 0.3.0</title>
  </entry>
</feed>"#;
        let releases = parse_feed(feed.as_bytes()).unwrap();
        assert_eq!(releases.len(), 2, "{releases:?}");
        assert_eq!(releases[0].tag, "v0.3.1");
        assert_eq!(
            releases[0].published_at.as_deref(),
            Some("2026-11-30T09:12:30Z")
        );
        assert_eq!(
            releases[0].notes.as_deref(),
            Some(
                "## What's Changed\n- feat(editor): squiggles (#498) & more\n- fix: <script> is text"
            )
        );
        assert_eq!(releases[1].tag, "v0.3.0");
        assert_eq!(releases[1].notes, None);
    }

    #[test]
    fn junk_feeds_are_refused() {
        assert!(parse_feed(b"not xml").is_err());
        assert!(parse_feed(b"<html><entry/></html>").is_err());
        // A DTD (and so entity expansion) is refused.
        let dtd = br#"<?xml version="1.0"?><!DOCTYPE feed [<!ENTITY a "aaaa">]><feed>&a;</feed>"#;
        assert!(parse_feed(dtd).is_err());
        assert_eq!(parse_feed(b"<feed/>").unwrap(), Vec::new());
    }
}
