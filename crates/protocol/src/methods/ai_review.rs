// SPDX-License-Identifier: Apache-2.0

//! `prs/*` AI review drafts: a review skill the user chose, run by their own
//! agent in a change request's local worktree, drafts comments that the
//! user accepts, edits or discards (PLAN §7.8, issue #110, ADR 0039 *AI
//! review drafts*).
//!
//! **Drafts are never posted.** They live in the daemon only (global
//! migration 22), per change request and the head commit they were made
//! for. The agent adds them with the `coqo-editor` tool
//! [`PROPOSE_TOOL`] ([`Propose`]); the daemon checks each anchor against
//! the change request's diff and talks to no host but to read it.
//! [`AcceptDraft`] ("Add to my review") turns one into a thread of the
//! user's **pending** review on the host, the same path as
//! `prs/createThread`, so the review footer counts it and only
//! `prs/submitReview` ever posts it. Nothing accepts a draft on its own.
//!
//! # For the UI
//!
//! 1. [`ReviewSession`] (`prs/reviewSession`): before prompting the agent,
//!    say which session reviews which change request with which skill, so
//!    its drafts carry the skill's name.
//! 2. [`Drafts`] (`prs/drafts`): the change request's drafts, open and
//!    accepted, each `outdated` when the change request's head moved since
//!    it was made.
//! 3. [`DraftChanges`] (`prs/draftChanges`, live only): drafts added,
//!    accepted and discarded, as they happen.
//! 4. [`AcceptDraft`] and [`DiscardDraft`].
//!
//! **Access:** [`Propose`] takes the session token of the agent proposing
//! (for its own workspace and session); every other route the daemon
//! token.

use serde::{Deserialize, Serialize};

use super::agents::SessionId;
use super::inbox::ChangeRef;
use super::threads::{Thread, ThreadId, ThreadLines, ThreadSide};
use super::workspace::WorkspaceId;
use crate::method::{Method, Topic};

/// The `coqo-editor` tool an agent proposes review comments with (#110).
pub const PROPOSE_TOOL: &str = "propose_review_comments";
/// Most drafts one [`Propose`] call takes.
pub const MAX_DRAFTS_PER_CALL: usize = 50;
/// Most drafts a change request keeps (open ones; accepted ones are kept
/// beside them).
pub const MAX_DRAFTS: usize = 200;
/// Longest title, in bytes.
pub const MAX_TITLE: usize = 200;

/// Identifies a draft. Assigned by the daemon, never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct DraftId(pub u64);

impl std::fmt::Display for DraftId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// How much a finding matters, as the review skill judged it. Shown to
/// the user; never posted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DraftSeverity {
    /// It must change before merging: a bug, a security hole, data loss.
    Blocking,
    /// It should change: a real problem, not a blocker.
    Important,
    /// Worth considering.
    #[default]
    Suggestion,
    /// A nit: style, naming, wording.
    Nit,
}

impl DraftSeverity {
    /// Its wire name: `blocking`, `important`, `suggestion`, `nit`.
    pub fn as_str(self) -> &'static str {
        match self {
            DraftSeverity::Blocking => "blocking",
            DraftSeverity::Important => "important",
            DraftSeverity::Suggestion => "suggestion",
            DraftSeverity::Nit => "nit",
        }
    }

    /// From its wire name.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "blocking" => DraftSeverity::Blocking,
            "important" => DraftSeverity::Important,
            "suggestion" => DraftSeverity::Suggestion,
            "nit" => DraftSeverity::Nit,
            _ => return None,
        })
    }
}

/// Where a draft stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DraftState {
    /// Waiting for the user: accept, edit or discard.
    #[default]
    Open,
    /// The user added it to their pending review: `thread` is its thread.
    Accepted,
}

/// A comment an AI review drafted. Only the user can make it a comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AiDraft {
    /// The draft.
    pub id: DraftId,
    /// The change request it is for.
    pub change: ChangeRef,
    /// The head commit it was made for.
    pub head_sha: String,
    /// The file, at the head (its old path for a line of a renamed file's
    /// base).
    pub path: String,
    /// `old`: lines of the base (at the merge base); `new`: of the head.
    pub side: ThreadSide,
    /// The lines, 1-based; absent for a comment on the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<ThreadLines>,
    /// The finding in a few words: "Blocking call without a timeout."
    pub title: String,
    /// What and why, in markdown.
    pub body: String,
    /// A suggested change: the text to put in place of `lines` of the
    /// head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// How much it matters.
    pub severity: DraftSeverity,
    /// The review skill that made it (a Claude Code skill's name or a
    /// `SKILL.md` path); absent for Coqo's default review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    /// The agent session that made it.
    pub session: SessionId,
    /// Made, Unix milliseconds.
    pub created_at: i64,
    /// Open or accepted.
    pub state: DraftState,
    /// Accepted: the pending thread it became.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// The change request's head moved since it was made: its lines may no
    /// longer be the ones it is about. It can be read and discarded, not
    /// accepted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outdated: bool,
}

impl AiDraft {
    /// The comment it becomes in the user's review: the title in bold, then
    /// the body ("**Blocking call without a timeout.** isMember() …").
    pub fn comment_body(&self) -> String {
        comment_body(&self.title, &self.body)
    }
}

/// The comment of a draft titled `title` with `body`.
pub fn comment_body(title: &str, body: &str) -> String {
    let (title, body) = (title.trim(), body.trim());
    match (title.is_empty(), body.is_empty()) {
        (true, _) => body.to_owned(),
        (false, true) => format!("**{title}**"),
        (false, false) => format!("**{title}** {body}"),
    }
}

/// One finding, as the agent proposes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DraftInput {
    /// The file, relative to the repository's root, at the head.
    pub path: String,
    /// `new` (default): lines of the head; `old`: removed lines of the
    /// base.
    #[serde(default)]
    pub side: ThreadSide,
    /// The lines, 1-based; omit for a comment on the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<ThreadLines>,
    /// The finding in a few words.
    pub title: String,
    /// What and why, in markdown.
    pub body: String,
    /// The replacement for `lines` of the head, if there is a concrete fix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// How much it matters (default `suggestion`).
    #[serde(default)]
    pub severity: DraftSeverity,
}

/// Params of [`Propose`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ProposeParams {
    /// The session's workspace: a change request's local worktree.
    pub workspace: WorkspaceId,
    /// The agent session proposing.
    pub session: SessionId,
    /// The findings, at most [`MAX_DRAFTS_PER_CALL`].
    pub drafts: Vec<DraftInput>,
}

/// A finding [`Propose`] did not keep, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RejectedDraft {
    /// Its index in `drafts`.
    pub index: usize,
    /// Why, for the agent to fix it: "src/a.rs line 90 is not in the
    /// diff …".
    pub reason: String,
}

/// Result of [`Propose`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposeResult {
    /// The change request the drafts are for.
    pub change: ChangeRef,
    /// The head commit they were checked against.
    pub head_sha: String,
    /// The drafts kept, in order.
    pub added: Vec<AiDraft>,
    /// The ones not kept, with why.
    pub rejected: Vec<RejectedDraft>,
}

/// Result of [`Drafts`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DraftsResult {
    /// Every draft, open and accepted, oldest first.
    pub drafts: Vec<AiDraft>,
    /// The change request's head commit now, which `outdated` compares
    /// with.
    pub head_sha: String,
}

/// The user's edit of a draft before it is added (Edit, then Add).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DraftEdit {
    /// The comment as the user left it (in place of the title and body).
    pub body: String,
    /// The suggested change as the user left it; absent removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

/// Params of [`AcceptDraft`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct AcceptDraftParams {
    /// The draft.
    pub draft: DraftId,
    /// The user's edit; absent adds it as drafted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<DraftEdit>,
}

/// Result of [`AcceptDraft`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct AcceptDraftResult {
    /// The pending thread it became.
    pub thread: Thread,
    /// The draft, accepted.
    pub draft: AiDraft,
}

/// Params of [`DiscardDraft`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DraftParams {
    /// The draft.
    pub draft: DraftId,
}

/// Params of [`ReviewSession`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ReviewSessionParams {
    /// The change request under review.
    pub id: ChangeRef,
    /// The agent session reviewing it (in its local worktree).
    pub session: SessionId,
    /// The review skill it runs; absent for Coqo's default review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
}

/// What happened to a draft, in [`DraftChange`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DraftChangeKind {
    /// The agent proposed it.
    Added,
    /// The user added it to their pending review.
    Accepted,
    /// The user discarded it.
    Discarded,
}

/// The event of [`DraftChanges`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DraftChange {
    /// What happened.
    pub kind: DraftChangeKind,
    /// The draft as it is now (as it was, when discarded).
    pub draft: AiDraft,
}

// ---- methods ---------------------------------------------------------------------

/// `prs/proposeDrafts`: the agent's findings, stored as drafts for the
/// user (the `coqo-editor` tool [`PROPOSE_TOOL`]). Each anchor is checked
/// against the change request's diff; nothing reaches the host.
#[derive(Debug)]
pub enum Propose {}
impl Method for Propose {
    const NAME: &'static str = "prs/proposeDrafts";
    type Params = ProposeParams;
    type Result = ProposeResult;
}

/// `prs/drafts`: a change request's AI review drafts.
#[derive(Debug)]
pub enum Drafts {}
impl Method for Drafts {
    const NAME: &'static str = "prs/drafts";
    type Params = super::prs::PrParams;
    type Result = DraftsResult;
}

/// `prs/acceptDraft`: add a draft (as drafted, or as the user edited it)
/// to the user's **pending** review on the host, like `prs/createThread`.
/// Nothing is posted. Refused for a draft made for an older head.
#[derive(Debug)]
pub enum AcceptDraft {}
impl Method for AcceptDraft {
    const NAME: &'static str = "prs/acceptDraft";
    type Params = AcceptDraftParams;
    type Result = AcceptDraftResult;
}

/// `prs/discardDraft`: throw a draft away. The host never saw it.
#[derive(Debug)]
pub enum DiscardDraft {}
impl Method for DiscardDraft {
    const NAME: &'static str = "prs/discardDraft";
    type Params = DraftParams;
    type Result = ();
}

/// `prs/reviewSession`: agent session `session` reviews change request
/// `id` with `skill`; its drafts say so.
#[derive(Debug)]
pub enum ReviewSession {}
impl Method for ReviewSession {
    const NAME: &'static str = "prs/reviewSession";
    type Params = ReviewSessionParams;
    type Result = ();
}

/// `prs/draftChanges`: drafts added, accepted and discarded (live only).
#[derive(Debug)]
pub enum DraftChanges {}
impl Topic for DraftChanges {
    const NAME: &'static str = "prs/draftChanges";
    type Params = ();
    type Event = DraftChange;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn wire_shapes() {
        let input: DraftInput = serde_json::from_value(json!({
            "path": "src/x.rs",
            "lines": {"start": 3, "end": 4},
            "title": "Off by one",
            "body": "The loop skips the last item.",
        }))
        .unwrap();
        assert_eq!(input.side, ThreadSide::New, "the head by default");
        assert_eq!(input.severity, DraftSeverity::Suggestion);
        assert_eq!(input.suggestion, None);
        assert_eq!(
            serde_json::to_value(DraftSeverity::Blocking).unwrap(),
            json!("blocking")
        );
        for s in [
            DraftSeverity::Blocking,
            DraftSeverity::Important,
            DraftSeverity::Suggestion,
            DraftSeverity::Nit,
        ] {
            assert_eq!(DraftSeverity::parse(s.as_str()), Some(s));
        }
        let accept: AcceptDraftParams = serde_json::from_value(json!({"draft": 4})).unwrap();
        assert_eq!(accept.draft, DraftId(4));
        assert_eq!(accept.edit, None);
    }

    #[test]
    fn the_comment_is_the_title_in_bold_then_the_body() {
        assert_eq!(
            comment_body("Blocking call without a timeout.", "isMember() is slow."),
            "**Blocking call without a timeout.** isMember() is slow."
        );
        assert_eq!(comment_body("", " Just the body. "), "Just the body.");
        assert_eq!(comment_body("Only a title", ""), "**Only a title**");
    }
}
