// SPDX-License-Identifier: Apache-2.0

//! A walkthrough attached to its change request: one collapsible comment,
//! with the `Walkthrough` embedded (PLAN §7.6, issue #234, ADR 0020
//! "Attached to the PR").
//!
//! # The comment
//!
//! Plain markdown with a little HTML, which every provider's comments take:
//!
//! ```text
//! <!-- coqo-walkthrough:v1 id=<walkthrough id> -->
//! <details>
//! <summary><b>Coqo walkthrough: <title></b> · N steps</summary>
//!
//! <summary text>
//!
//! #### 1. <step title>
//! <kind> · [`src/a.rs:2-5`](<link to the file at the head commit>)
//! <what> / **Why.** <why> / risks
//! ...
//! <details>
//! <summary>Walkthrough data, for Coqo</summary>
//!
//! ```json
//! {"id": ..., "steps": [...]}
//! ```
//! </details></details>
//! ```
//!
//! - **One per walkthrough id.** The marker names the id. [`attach`] looks
//!   for it through the conversation and edits that comment; it never posts
//!   a second, and refuses (rather than guess) when the conversation is too
//!   long to have been read to the end.
//! - **The data** is the last fenced `json` block: the `Walkthrough` as
//!   published, without the reader's progress, resolutions, storage or
//!   change-request link. [`parse`] reads it back and checks it ([`validate`])
//!   as strictly as `walkthroughs/create` does: sizes, ids, the dependency
//!   graph, paths that stay in the repository. A comment whose marker and
//!   data disagree, whose JSON is not a walkthrough, or that breaks a limit
//!   is refused with the reason.
//! - **Links** point at the files at the PR's head commit
//!   ([`blob_url`]); a provider without a known link layout gets plain
//!   `path:line` text.
//!
//! Anyone who can comment can write such a comment, so what is parsed is
//! never trusted: the player resolves its anchors against the PR's own
//! files, like those of a committed walkthrough.

#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::sync::Arc;

use coqo_githost::{CommentId, ProviderKind};
use coqo_protocol::methods::inbox::ChangeRef;
use coqo_protocol::methods::prs::{PrEvent, PrParams};
use coqo_protocol::methods::walkthroughs::{
    self as wtm, MAX_NOTE, MAX_PR_COMMENT, MAX_RISKS, MAX_STEP_ANCHORS, MAX_STEPS, MAX_TEXT,
    MAX_TITLE, MAX_TRIVIAL_HUNKS, PR_COMMENT_MARKER, RiskSeverity, Step, Walkthrough,
};
use futures_util::future::BoxFuture;

use crate::pr_view::PrService;
use crate::walkthroughs::PrAttach;
use crate::walkthroughs::validate;

/// The marker line for walkthrough `id`.
pub fn marker(id: &str) -> String {
    format!("{PR_COMMENT_MARKER}{id} -->")
}

/// The walkthrough as embedded: what is the same for every reader.
pub fn embedded(w: &Walkthrough) -> Walkthrough {
    let mut doc = w.clone();
    doc.step_states.clear();
    doc.storage = wtm::WalkthroughStorage::default();
    doc.pr = None;
    for a in doc.steps.iter_mut().flat_map(|s| s.anchors.iter_mut()) {
        a.resolution = None;
    }
    doc
}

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

/// Where the rendering links to.
#[derive(Clone, Debug)]
pub struct Links {
    /// The provider.
    pub kind: ProviderKind,
    /// The web UI's base URL.
    pub web_url: String,
    /// `owner/name`.
    pub repo: String,
    /// The head commit the walkthrough is of.
    pub head_sha: String,
}

fn step_kind(step: &Step) -> String {
    serde_json::to_value(step.kind)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
        .unwrap_or_default()
}

/// Neutralise the HTML a step's text could use to break out of the comment's
/// structure (its own `details` blocks and the data fence).
fn tame(text: &str) -> String {
    text.replace("</details>", "&lt;/details&gt;")
        .replace("<!--", "&lt;!--")
        .replace("```json", "``` json")
}

/// The comment for `w`: marker, the steps as markdown, the data.
///
/// # Errors
///
/// When the comment would be longer than [`MAX_PR_COMMENT`].
pub fn render(w: &Walkthrough, links: &Links) -> Result<String, String> {
    let steps = w.steps.len();
    let data = serde_json::to_string(&embedded(w)).map_err(|e| format!("cannot encode it: {e}"))?;
    let mut out = String::new();
    let _ = writeln!(out, "{}", marker(&w.id.0));
    let _ = writeln!(
        out,
        "<details>\n<summary><b>Coqo walkthrough: {}</b> · {steps} step{}</summary>\n",
        tame(&w.title).replace(['<', '>'], ""),
        if steps == 1 { "" } else { "s" },
    );
    let _ = writeln!(out, "{}\n", tame(&w.summary));
    for (i, s) in w.steps.iter().enumerate() {
        let _ = writeln!(out, "#### {}. {}\n", i + 1, tame(&s.title));
        let mut places = Vec::new();
        for a in &s.anchors {
            let span = a.anchor.range;
            let first = span.start.line + 1;
            let last = if span.end.col == 0 && span.end.line > span.start.line {
                span.end.line
            } else {
                span.end.line + 1
            }
            .max(first);
            let label = if first == last {
                format!("{}:{first}", a.anchor.path)
            } else {
                format!("{}:{first}-{last}", a.anchor.path)
            };
            places.push(
                match blob_url(
                    links.kind,
                    &links.web_url,
                    &links.repo,
                    &links.head_sha,
                    &a.anchor.path,
                    (first, last),
                ) {
                    Some(url) => format!("[`{label}`]({url})"),
                    None => format!("`{label}`"),
                },
            );
        }
        let _ = writeln!(out, "_{}_ · {}\n", step_kind(s), places.join(" · "));
        if !s.what.trim().is_empty() {
            let _ = writeln!(out, "{}\n", tame(s.what.trim()));
        }
        if !s.why.trim().is_empty() {
            let _ = writeln!(out, "**Why.** {}\n", tame(s.why.trim()));
        }
        for r in &s.risks {
            let sev = match r.severity {
                RiskSeverity::Low => "low",
                RiskSeverity::Med => "medium",
                RiskSeverity::High => "high",
            };
            let _ = writeln!(out, "- **Risk ({sev}):** {}", tame(&r.text));
        }
        if !s.risks.is_empty() {
            out.push('\n');
        }
    }
    let _ = writeln!(
        out,
        "<details>\n<summary>Walkthrough data, for Coqo</summary>\n\n```json\n{data}\n```\n\n</details>\n</details>"
    );
    if out.len() > MAX_PR_COMMENT {
        return Err(format!(
            "the comment would be {} bytes; at most {MAX_PR_COMMENT} are posted",
            out.len()
        ));
    }
    Ok(out)
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.starts_with('/')
        && !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..")
}

/// The limits `walkthroughs/create` applies, for a stored walkthrough read
/// from a comment.
///
/// # Errors
///
/// The first one broken, as a sentence.
pub fn validate(w: &Walkthrough) -> Result<(), String> {
    let n = w.steps.len();
    if n == 0 || n > MAX_STEPS {
        return Err(format!(
            "it has {n} steps; a walkthrough has 1 to {MAX_STEPS}"
        ));
    }
    if w.title.trim().is_empty() || w.title.chars().count() > MAX_TITLE {
        return Err(format!("its title is empty or over {MAX_TITLE} characters"));
    }
    if w.summary.len() > MAX_TEXT {
        return Err(format!("its summary is over {MAX_TEXT} bytes"));
    }
    if w.trivial_hunks.len() > MAX_TRIVIAL_HUNKS {
        return Err(format!("it lists over {MAX_TRIVIAL_HUNKS} trivial hunks"));
    }
    for h in &w.trivial_hunks {
        if !valid_path(&h.path) {
            return Err(format!("a trivial hunk has the path {:?}", h.path));
        }
    }
    let mut index = std::collections::BTreeMap::new();
    for (i, s) in w.steps.iter().enumerate() {
        if !validate::valid_id(&s.id) {
            return Err(format!("step {} has the id {:?}", i + 1, s.id));
        }
        if index.insert(s.id.as_str(), i).is_some() {
            return Err(format!("two steps have the id {:?}", s.id));
        }
    }
    let mut edges = std::collections::BTreeMap::new();
    for (i, s) in w.steps.iter().enumerate() {
        let at = format!("step {:?}", s.id);
        if s.title.trim().is_empty() || s.title.chars().count() > MAX_TITLE {
            return Err(format!(
                "{at} has an empty title or one over {MAX_TITLE} characters"
            ));
        }
        if s.what.len() > MAX_TEXT || s.why.len() > MAX_TEXT {
            return Err(format!("{at} has text over {MAX_TEXT} bytes"));
        }
        if s.anchors.is_empty() || s.anchors.len() > MAX_STEP_ANCHORS {
            return Err(format!(
                "{at} has {} anchors; a step has 1 to {MAX_STEP_ANCHORS}",
                s.anchors.len()
            ));
        }
        for a in &s.anchors {
            if !valid_path(&a.anchor.path) {
                return Err(format!("{at} is anchored to the path {:?}", a.anchor.path));
            }
            let r = a.anchor.range;
            if r.end.line < r.start.line || a.anchor.text.len() > MAX_TEXT {
                return Err(format!(
                    "{at} has an anchor that is not a range of the file"
                ));
            }
        }
        if s.risks.len() > MAX_RISKS || s.risks.iter().any(|r| r.text.chars().count() > MAX_NOTE) {
            return Err(format!("{at} has too many risks, or one too long"));
        }
        let mut deps = Vec::new();
        for d in &s.depends_on {
            match index.get(d.as_str()) {
                Some(&j) if j != i => deps.push(j),
                _ => return Err(format!("{at} depends on {d:?}, which is not another step")),
            }
        }
        edges.insert(i, deps);
        for c in &s.criteria_refs {
            if !w.acceptance_criteria.iter().any(|a| &a.id == c) {
                return Err(format!(
                    "{at} refers to the criterion {c:?}, which is not listed"
                ));
            }
        }
    }
    if !validate::cycles(n, &edges).is_empty() {
        return Err("its steps depend on each other in a circle".into());
    }
    Ok(())
}

/// The walkthrough id a comment's marker names; `None` for a comment that
/// does not start with one.
pub fn marker_id(body: &str) -> Option<String> {
    let rest = body.trim_start().strip_prefix(PR_COMMENT_MARKER)?;
    let line = rest.lines().next()?;
    Some(line.strip_suffix(" -->").unwrap_or(line).trim().to_owned())
}

/// The walkthrough a comment holds: `None` for a comment that is not one of
/// Coqo's (no marker).
///
/// # Errors
///
/// A Coqo comment that cannot be read as a walkthrough: no data, JSON that
/// is not a walkthrough, a marker that names another walkthrough than the
/// data, or a broken limit ([`validate`]).
pub fn parse(body: &str) -> Result<Option<Walkthrough>, String> {
    let Some(rest) = body.trim_start().strip_prefix(PR_COMMENT_MARKER) else {
        return Ok(None);
    };
    let line = rest.lines().next().unwrap_or_default();
    let Some(named) = line.strip_suffix(" -->").map(str::trim) else {
        return Err("its marker is not closed".into());
    };
    let fence = "\n```json\n";
    let Some(at) = body.rfind(fence) else {
        return Err("it has no walkthrough data".into());
    };
    let after = &body[at + fence.len()..];
    let Some(end) = after.find("\n```") else {
        return Err("its walkthrough data is not closed".into());
    };
    let doc: Walkthrough = serde_json::from_str(&after[..end])
        .map_err(|e| format!("its data is not a walkthrough: {e}"))?;
    if doc.id.0 != named {
        return Err(format!(
            "it was changed: the marker names {named:?} but the data is {:?}",
            doc.id.0
        ));
    }
    validate(&doc)?;
    Ok(Some(doc))
}

/// One Coqo comment found on a change request.
#[derive(Clone, Debug)]
pub struct Found {
    /// The walkthrough id its marker names.
    pub marker_id: String,
    /// Its id on the host.
    pub comment: String,
    /// Its web page.
    pub url: String,
    /// What it holds, or why it cannot be read.
    pub walkthrough: Result<Walkthrough, String>,
}

/// The Coqo walkthrough comments of a change request and whether the
/// conversation was cut short.
#[derive(Debug)]
pub struct Comments {
    /// In conversation order.
    pub found: Vec<Found>,
    /// The host has more than was read.
    pub truncated: bool,
}

/// The walkthrough comments of `id`'s conversation.
pub async fn comments(prs: &PrService, id: &ChangeRef) -> Result<Comments, String> {
    let conversation = prs
        .conversation(&PrParams { id: id.clone() })
        .await
        .map_err(|e| e.message)?;
    let mut found = Vec::new();
    for item in conversation.items {
        let PrEvent::Comment {
            id: comment,
            body,
            url,
            ..
        } = item.event
        else {
            continue;
        };
        let Some(marker_id) = marker_id(&body) else {
            continue;
        };
        found.push(Found {
            marker_id,
            comment,
            url,
            walkthrough: parse(&body).and_then(|w| w.ok_or_else(|| "no marker".to_owned())),
        });
    }
    Ok(Comments {
        found,
        truncated: conversation.truncated,
    })
}

/// Posts and updates walkthrough comments through the change request's
/// host.
#[derive(Debug)]
pub struct PrAttachments {
    prs: Arc<PrService>,
}

impl PrAttachments {
    /// Over the PR view's host reads.
    pub fn new(prs: Arc<PrService>) -> Arc<Self> {
        Arc::new(Self { prs })
    }

    async fn attach(&self, w: &Walkthrough, change: &ChangeRef) -> Result<String, String> {
        let (githost_change, host) = self.prs.host(change).map_err(|e| e.message)?;
        let caps = host.capabilities();
        let provider = host.provider();
        let head_sha =
            w.pr.as_ref()
                .map(|p| p.head_sha.clone())
                .or_else(|| w.scope.head_commit.clone())
                .unwrap_or_default();
        let links = Links {
            kind: provider.kind,
            web_url: provider.web_url.clone(),
            repo: format!("{}/{}", change.repo.owner, change.repo.name),
            head_sha,
        };
        let body = render(w, &links)?;
        // The one comment of this walkthrough, if it was posted before.
        let existing = comments(&self.prs, change).await?;
        // The marker names the walkthrough even when the data is not
        // readable any more: that comment is this one.
        let already = existing.found.iter().find(|f| f.marker_id == w.id.0);
        if let Some(f) = already {
            if !caps.edit_comments {
                return Err(format!(
                    "{} cannot edit comments, and the walkthrough is already posted at {}",
                    provider.host, f.url
                ));
            }
            let c = host
                .edit_comment(&CommentId(f.comment.clone()), &body)
                .await
                .map_err(|e| crate::pr_view::error_object(&e).message)?;
            return Ok(c.url);
        }
        if existing.truncated {
            return Err(
                "the conversation is too long to check whether the walkthrough is already posted"
                    .into(),
            );
        }
        let c = host
            .post_comment(&githost_change, &body)
            .await
            .map_err(|e| crate::pr_view::error_object(&e).message)?;
        Ok(c.url)
    }
}

impl PrAttach for PrAttachments {
    fn attach<'a>(
        &'a self,
        w: &'a Walkthrough,
        change: &'a ChangeRef,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(self.attach(w, change))
    }
}
