// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*`: the skeleton an agent proposes before it writes a change,
//! Coqo's plan mode (PLAN §7.11, issue #274, ADR 0036).
//!
//! A skeleton is the change's structure without its details, and it is
//! text only (#753, ADR 0051): every element is a list of one-line intent
//! **steps**, each with an optional longer `detail`. A **flow** element's
//! steps sit between the existing statements where its code will go; a
//! **shape** element is a file the change adds, removes or moves, with its
//! steps under the file. There is no code in a skeleton. Plus the
//! **decisions** the user has to make. An agent writes a [`SkeletonDraft`] (the format
//! `skeleton.schema.json` describes, [`SCHEMA_JSON`]) and proposes it with
//! the `propose_skeleton` MCP tool, which sends it as [`Create`] and waits
//! on [`Watch`] until the user approves it or sends it back. The daemon
//! checks the whole draft first and refuses one with problems
//! ([`INVALID_SKELETON`](super::codes::INVALID_SKELETON), every problem in
//! [`SkeletonProblems`]); nothing is stored then.
//!
//! # Revisions
//!
//! A session has one skeleton, and every proposal in the session is its
//! next **revision** (1, 2, …), all of them kept. A new proposal
//! supersedes the open one (and an approved one: the agent found the shape
//! wrong); a revision that was sent back stays `changes_requested`.
//!
//! # Approval means understanding
//!
//! The review state is part of the stored skeleton: each decision's
//! [`answer`](Decision::answer) and the elements the user has
//! [`seen`](SkeletonReview::seen) in place. A skeleton can be approved
//! only once every decision is answered and every element seen
//! ([`Skeleton::review_gaps`]); the daemon enforces it
//! ([`SKELETON_NOT_REVIEWED`](super::codes::SKELETON_NOT_REVIEWED)), so a
//! client cannot approve past it. The agent never approves its own.
//!
//! # How a proposal ends
//!
//! Approved, sent back (`changes_requested`), superseded by the next
//! revision, or abandoned. The [`SkeletonOutcome`] says which and carries
//! what the user said; the agent hears it with the session's next prompt
//! (`propose_skeleton` returns once the revision is stored, #560).
//! The user ends it with [`Approve`] (which switches the session out of the
//! provider's read-only mode before the agent hears of it; nothing is
//! written: the agent builds from the approved steps, #753) or
//! [`SendBack`]. A closed session abandons it. A stopped turn does
//! not: the revision stays under review, and an outcome no tool call waited
//! for reaches the agent with the session's next prompt.
//!
//! # The user's edits
//!
//! While a revision is under review the user may edit its steps
//! ([`Edit`]). The edits are a **draft** the daemon keeps with the
//! revision, never written to a file before approval: [`Get`] returns the
//! proposal with the draft applied and lists the edited elements in
//! [`SkeletonReview::edited`]; the outcome's `edits` are the draft as
//! diffs against the proposal.
//!
//! # For the UI
//!
//! [`List`] a workspace's skeletons (the latest revision of each), [`Get`]
//! one revision with its flow anchors resolved against the files as they
//! are now, mark elements [`MarkSeen`] (or clear the mark, [`UnmarkSeen`]) and [`Answer`] decisions (the review
//! state), [`Edit`] steps, then [`Approve`] or [`SendBack`]; and
//! follow [`Changes`]. Each proposal and each outcome is also a
//! `SessionUpdate::Skeleton` in the session's transcript.
//!
//! **Access:** a session token may [`Create`] and [`Watch`] skeletons of
//! its own workspace and agent session only; everything else takes the
//! daemon token.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agents::SessionId;
use super::editor::LineRange;
use super::questions::{AnchorResolution, CodeAnchor};
use super::workspace::{RootId, WorkspaceId};
use crate::method::{Method, Topic};

/// The JSON Schema of a [`SkeletonDraft`]: what `propose_skeleton` takes,
/// and the MCP resource [`SCHEMA_URI`]. Generated from these types
/// (`COQO_BLESS=1 cargo test -p coqo-protocol schema`).
pub const SCHEMA_JSON: &str = include_str!("../../../../protocol/schema/skeleton.schema.json");
/// Where agents read [`SCHEMA_JSON`] (an MCP resource of `coqo-editor`).
pub const SCHEMA_URI: &str = "coqo://schemas/skeleton.json";

/// Most elements in one skeleton. A larger one is a reason to split the
/// task, not to skim it.
pub const MAX_ELEMENTS: usize = 60;
/// Most intent steps in one flow element.
pub const MAX_FLOW_STEPS: usize = 20;
/// Most decisions in one skeleton.
pub const MAX_DECISIONS: usize = 20;
/// Most options a decision offers.
pub const MAX_OPTIONS: usize = 6;
/// Longest title, in characters.
pub const MAX_TITLE: usize = 200;
/// Longest summary or question (markdown), in bytes.
pub const MAX_TEXT: usize = 16 * 1024;
/// Longest one-line text (an element's role, a step, an option), in
/// characters.
pub const MAX_LINE: usize = 300;
/// Most steps of one shape element.
pub const MAX_SHAPE_STEPS: usize = 20;
/// Longest step detail (markdown), in bytes: a few short paragraphs.
pub const MAX_DETAIL: usize = 4 * 1024;
/// Longest element, step or decision id, in characters.
pub const MAX_ID: usize = 32;
/// Longest answer or comment, in bytes.
pub const MAX_ANSWER: usize = 16 * 1024;

/// Identifies a skeleton across its revisions: a slug of its first title
/// and a random suffix, e.g. `refund-limits-3f2a9c1b`. Assigned by the
/// daemon.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct SkeletonId(pub String);

impl std::fmt::Display for SkeletonId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The two kinds of element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ElementKind {
    /// A file the change adds, removes or moves, with steps saying what is
    /// in it (or why it goes). No code.
    Shape,
    /// Logic added or changed inside existing code, as ordered intent steps
    /// anchored between the statements where it will go.
    Flow,
}

impl ElementKind {
    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shape => "shape",
            Self::Flow => "flow",
        }
    }
}

/// What a shape element does to its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ShapeChange {
    /// A new file (it must not exist yet).
    Add,
    /// An existing file changes. Only revisions proposed before skeletons
    /// were text only (#753) have it; a proposal now says what changes in
    /// an existing file with a flow element anchored where it goes.
    Modify,
    /// An existing file is deleted.
    Remove,
    /// An existing file (`moved_from`) moves to `path`, which must not
    /// exist yet.
    Move,
}

impl ShapeChange {
    /// Every change, as the outline marks them.
    pub const ALL: [Self; 4] = [Self::Add, Self::Modify, Self::Remove, Self::Move];

    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Modify => "modify",
            Self::Remove => "remove",
            Self::Move => "move",
        }
    }
}

/// Where a skeleton revision is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SkeletonState {
    /// Waiting for the user's review; the session is `needs_input`.
    #[default]
    Proposed,
    /// The user sent it back with comments; the agent proposes the next
    /// revision.
    ChangesRequested,
    /// The user approved it: it is the contract the change is checked
    /// against.
    Approved,
    /// A later revision replaced it (proposed while it was open, or after
    /// it was approved).
    Superseded,
    /// It ended without a review: the turn was cancelled or the session
    /// stopped.
    Abandoned,
}

impl SkeletonState {
    /// Still waiting for the user.
    pub fn is_open(self) -> bool {
        self == Self::Proposed
    }

    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::ChangesRequested => "changes_requested",
            Self::Approved => "approved",
            Self::Superseded => "superseded",
            Self::Abandoned => "abandoned",
        }
    }
}

// ---- the draft: what agents propose (`skeleton.schema.json`) ----------------------

/// A skeleton as an agent proposes it with `propose_skeleton`: the change's
/// structure before it is written, as text only. Every element is one-line
/// intent steps, each a branch, an ordering constraint, a side effect, an
/// error path, a boundary or a public name and signature in words that the
/// user could disagree with, with an optional `detail` for the longer
/// explanation. Flow elements put their steps between the lines of existing
/// code where they go; shape elements are files the change adds, removes
/// or moves, with their steps. There is no code in it, and approving writes
/// nothing: the agent builds from it. Coqo fills in the id, revision,
/// author and time. Lines are 1-based.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(title = "Coqo skeleton"))]
#[serde(deny_unknown_fields)]
pub struct SkeletonDraft {
    /// The change, in a few words ("Partial refunds").
    #[cfg_attr(test, schemars(length(min = 1, max = 200)))]
    pub title: String,
    /// The change and its approach in two to five sentences (markdown).
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub summary: String,
    /// The acceptance criteria (ids, from `set_acceptance_criteria`) the
    /// skeleton is meant to meet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criteria_refs: Vec<String>,
    /// The pieces of the change: 1 to 60.
    #[cfg_attr(test, schemars(length(min = 1, max = 60)))]
    pub elements: Vec<ElementDraft>,
    /// The choices that are the user's, each about one or more elements:
    /// at most 20. The user answers every one before approving.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 20)))]
    pub decisions: Vec<DecisionDraft>,
}

/// One piece of a skeleton: `flow` (with `flow`) for code that goes into
/// an existing file, or `shape` (with `shape`) for a file added, removed or
/// moved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ElementDraft {
    /// Unique within the skeleton (letters, digits, `.`, `_`, `-`; at most
    /// 32): `refund-api`, `e1`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[A-Za-z0-9._-]{1,32}$")))]
    pub id: String,
    /// One line: what this piece is for.
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub role: String,
    /// `flow` for what goes into existing code; `shape` for a file added,
    /// removed or moved.
    pub kind: ElementKind,
    /// The file and its steps; required for (and only for) `shape`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<ShapeDraft>,
    /// Where the logic goes and its steps; required for (and only for)
    /// `flow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<FlowDraft>,
}

/// A shape element's file and steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ShapeDraft {
    /// The file, relative to the root or absolute inside the workspace.
    pub path: String,
    /// Root id from `editor_context`. Default: the first root, or the root
    /// an absolute path is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// `add` (a new file), `remove` or `move` (from `moved_from`). What
    /// changes in an existing file is a `flow` element.
    pub change: ShapeChange,
    /// The file it moves from (same root); only for `move`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<String>,
    /// What the file holds or why it goes, as intent steps: 1 to 20. For a
    /// new file, its public names and signatures in words ("`RefundPolicy`:
    /// what is left to refund on an order"), one per step.
    #[cfg_attr(test, schemars(length(min = 1, max = 20)))]
    pub steps: Vec<ShapeStepDraft>,
}

/// One step of a shape element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ShapeStepDraft {
    /// Unique within the skeleton: `p1`, `policy-type`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[A-Za-z0-9._-]{1,32}$")))]
    pub id: String,
    /// One line the user could disagree with.
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub text: String,
    /// The longer explanation, when one line is not enough (markdown, at
    /// most 4 KiB). The user opens it under the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(length(max = 4096)))]
    pub detail: Option<String>,
}

/// A flow element's place in the existing code and its steps. One anchor
/// per element: logic that goes into two places is two flow elements
/// (ADR 0036).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FlowDraft {
    /// The existing code the logic goes into (usually the function), as
    /// the file is now.
    pub anchor: FlowAnchorDraft,
    /// The intent steps, in the order the code runs: 1 to 20.
    #[cfg_attr(test, schemars(length(min = 1, max = 20)))]
    pub steps: Vec<FlowStepDraft>,
}

/// Lines of an existing file, as it is now (open buffers with their
/// unsaved edits).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FlowAnchorDraft {
    /// The file, relative to the root or absolute inside the workspace.
    pub path: String,
    /// Root id. Default: the first root, or the root an absolute path is
    /// in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// First line, 1-based.
    #[cfg_attr(test, schemars(range(min = 1)))]
    pub start_line: u32,
    /// Last line, 1-based, inclusive. Default: `start_line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(range(min = 1)))]
    pub end_line: Option<u32>,
    /// Code that must be in those lines (a line of it is enough;
    /// whitespace is ignored), so a stale line number is caught.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One intent step of a flow element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FlowStepDraft {
    /// Unique within the skeleton: `s1`, `reject-over-refund`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[A-Za-z0-9._-]{1,32}$")))]
    pub id: String,
    /// One line the user could disagree with: "Reject if amount > remaining
    /// refundable", not "loop over the line items".
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub text: String,
    /// The longer explanation, when one line is not enough (markdown, at
    /// most 4 KiB). The user opens it under the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(length(max = 4096)))]
    pub detail: Option<String>,
    /// The 1-based line of the anchored code this step's code goes after
    /// (inside the anchor's lines). Default: where the step before goes;
    /// for the first step, after the anchor's first line (e.g. the
    /// function's signature).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(range(min = 1)))]
    pub after_line: Option<u32>,
}

/// A choice that is the user's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DecisionDraft {
    /// Unique among the decisions: `d1`, `currency`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[A-Za-z0-9._-]{1,32}$")))]
    pub id: String,
    /// The question, in markdown.
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub question: String,
    /// The choices, as short labels: none (a free-text answer) or 2 to 6.
    /// The user can also answer in their own words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 6)))]
    pub options: Vec<String>,
    /// The elements (ids) it is about: at least one. The question is shown
    /// on the first.
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub element_refs: Vec<String>,
}

// ---- the skeleton as stored and served --------------------------------------------

/// Code a skeleton is pinned to, and where it is now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonAnchor {
    /// The code as proposed (ADR 0013).
    pub anchor: CodeAnchor,
    /// Where it is now: set by [`Get`], absent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<AnchorResolution>,
}

/// A shape element's file and steps, as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path relative to the root.
    pub path: String,
    /// What happens to the file.
    pub change: ShapeChange,
    /// The file it moves from (same root), for `move`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<String>,
    /// What the file holds or why it goes. Empty only in revisions
    /// proposed before skeletons were text only (#753).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<ShapeStep>,
}

/// One step of a shape element, as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ShapeStep {
    /// Unique within the skeleton.
    pub id: String,
    /// The intent, one line.
    pub text: String,
    /// The longer explanation (markdown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One intent step, as stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FlowStep {
    /// Unique within the skeleton.
    pub id: String,
    /// The intent, one line.
    pub text: String,
    /// The longer explanation (markdown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The line its code goes after, pinned as a one-line anchor (shown as
    /// a ghost line under it).
    pub after: SkeletonAnchor,
}

/// A flow element's place and steps, as stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Flow {
    /// The existing code the logic goes into.
    pub anchor: SkeletonAnchor,
    /// The steps, in the order the code runs.
    pub steps: Vec<FlowStep>,
}

/// One piece of a stored skeleton.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Element {
    /// Unique within the skeleton.
    pub id: String,
    /// What this piece is for, one line.
    pub role: String,
    /// Shape or flow.
    pub kind: ElementKind,
    /// For `shape`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<Shape>,
    /// For `flow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<Flow>,
}

impl Element {
    /// Whether this element is `previous` (an element of the revision
    /// before) as the user reviewed it: the same id, role and kind; for a
    /// shape the same file, change and steps; for a flow the same anchored
    /// code and the same steps after the same lines. Line numbers that only
    /// moved do not count as a change.
    pub fn unchanged_from(&self, previous: &Element) -> bool {
        let same_anchor = |x: &SkeletonAnchor, y: &SkeletonAnchor| {
            x.anchor.root == y.anchor.root
                && x.anchor.path == y.anchor.path
                && x.anchor.text_hash == y.anchor.text_hash
        };
        let same_shape = match (&self.shape, &previous.shape) {
            (Some(x), Some(y)) => {
                x.root == y.root
                    && x.path == y.path
                    && x.change == y.change
                    && x.moved_from == y.moved_from
                    && x.steps == y.steps
            }
            (None, None) => true,
            _ => false,
        };
        let same_flow = match (&self.flow, &previous.flow) {
            (Some(x), Some(y)) => {
                same_anchor(&x.anchor, &y.anchor)
                    && x.steps.len() == y.steps.len()
                    && x.steps.iter().zip(&y.steps).all(|(s, t)| {
                        s.id == t.id
                            && s.text == t.text
                            && s.detail == t.detail
                            && same_anchor(&s.after, &t.after)
                    })
            }
            (None, None) => true,
            _ => false,
        };
        self.id == previous.id
            && self.role == previous.role
            && self.kind == previous.kind
            && same_shape
            && same_flow
    }
}

/// The user's answer to a decision: one of its options, their own words,
/// or both.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DecisionAnswer {
    /// The option chosen, by its label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    /// The answer in the user's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// When, Unix milliseconds.
    pub at: i64,
}

/// A choice that is the user's, and their answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    /// Unique among the decisions.
    pub id: String,
    /// The question (markdown).
    pub question: String,
    /// The choices; empty for a free-text answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// The elements it is about (ids), at least one.
    pub element_refs: Vec<String>,
    /// The user's answer; absent until they give one. Approving waits for
    /// every decision's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<DecisionAnswer>,
}

/// The user's progress through a revision's review.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonReview {
    /// The elements (ids) the user has seen, in element order. The UI
    /// decides when an element counts as seen (once every changed line of
    /// it has been on screen in the review, ADR 0035; opening it from the
    /// outline only navigates) and reports it with `skeletons/markSeen`;
    /// the daemon records it. Approving waits for every element.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<String>,
    /// The elements (ids) that are new or changed since the previous
    /// revision ([`Element::unchanged_from`]), in element order; empty for
    /// revision 1. A changed element is to be seen again and the decisions
    /// on it answered again; an unchanged one keeps both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    /// The elements (ids) the user edited in this revision's review
    /// ([`Edit`]), in element order. [`Get`] returns them with the edits
    /// applied; the stored proposal stays as the agent sent it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited: Vec<String>,
}

/// What stands between a revision and its approval.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ReviewGaps {
    /// Decisions (ids) without an answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unanswered: Vec<String>,
    /// Elements (ids) not seen yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unseen: Vec<String>,
}

impl ReviewGaps {
    /// Nothing left: the revision may be approved.
    pub fn is_empty(&self) -> bool {
        self.unanswered.is_empty() && self.unseen.is_empty()
    }
}

impl std::fmt::Display for ReviewGaps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        if !self.unanswered.is_empty() {
            parts.push(format!(
                "{} decision{} not answered ({})",
                self.unanswered.len(),
                if self.unanswered.len() == 1 { "" } else { "s" },
                self.unanswered.join(", ")
            ));
        }
        if !self.unseen.is_empty() {
            parts.push(format!(
                "{} element{} not seen ({})",
                self.unseen.len(),
                if self.unseen.len() == 1 { "" } else { "s" },
                self.unseen.join(", ")
            ));
        }
        f.write_str(&parts.join("; "))
    }
}

/// Who proposed a skeleton.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonAuthor {
    /// The agent session.
    pub session: SessionId,
    /// Its provider (`claude-code`), or `agent` if the session is unknown.
    pub agent: String,
}

/// The `skeleton.mode` setting and a session's own choice: when the agent
/// proposes a skeleton (PLAN §7.11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SkeletonMode {
    /// Every change starts with a skeleton. ACP sessions start in the
    /// agent's plan mode, and file edits are refused until one is approved.
    Always,
    /// The agent decides, by the size of the change.
    #[default]
    Auto,
    /// No skeletons: `propose_skeleton` is not offered.
    Never,
}

impl SkeletonMode {
    /// Its name on the wire and in `settings.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Auto => "auto",
            Self::Never => "never",
        }
    }

    /// The mode named `s`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "always" => Some(Self::Always),
            "auto" => Some(Self::Auto),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

/// Params of [`GetMode`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SkeletonModeParams {
    /// The agent session.
    pub session: SessionId,
}

/// Result of [`GetMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonModeResult {
    /// The mode in effect: the session's own choice, else the setting's.
    pub mode: SkeletonMode,
}

/// `skeletons/mode`: the skeleton mode in effect for a session. The
/// `coqod mcp` bridge reads it to leave out the skeleton tools under
/// `never`.
#[derive(Debug)]
pub enum GetMode {}
impl Method for GetMode {
    const NAME: &'static str = "skeletons/mode";
    type Params = SkeletonModeParams;
    type Result = SkeletonModeResult;
}

/// Event of [`ModeChanged`]: some session's mode, or the setting, may have
/// changed; ask again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonModeChanged {}

/// `skeletons/modeChanged`: a session's skeleton mode or the setting
/// changed. Live only.
#[derive(Debug)]
pub enum ModeChanged {}
impl Topic for ModeChanged {
    const NAME: &'static str = "skeletons/modeChanged";
    type Params = SkeletonModeParams;
    type Event = SkeletonModeChanged;
}

/// How a proposal ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SkeletonVerdict {
    /// Approved: the agent builds it.
    Approved,
    /// Sent back with comments: the agent proposes the next revision.
    ChangesRequested,
    /// The agent proposed the next revision first.
    Superseded,
    /// Ended without a review (the turn was cancelled, the session
    /// stopped).
    Abandoned,
}

impl SkeletonVerdict {
    /// The state a revision with this outcome is in.
    pub fn state(self) -> SkeletonState {
        match self {
            Self::Approved => SkeletonState::Approved,
            Self::ChangesRequested => SkeletonState::ChangesRequested,
            Self::Superseded => SkeletonState::Superseded,
            Self::Abandoned => SkeletonState::Abandoned,
        }
    }
}

/// A comment the user left in the review, on an element, a step or lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonComment {
    /// The element it is on (id); absent for the skeleton as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<String>,
    /// The step it is on (id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// The lines it is on, 0-based, `end` inclusive: of a flow's file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<LineRange>,
    /// What the user wrote (markdown).
    pub text: String,
}

/// What the user changed in one element during the review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonEdit {
    /// The element (id).
    pub element: String,
    /// The change as a unified diff against the proposal, of the steps one
    /// per line.
    pub diff: String,
}

/// How a proposal ended, and what the user said: what the agent hears with
/// the session's next prompt. Approving and sending back
/// (#275) produce it; the daemon also makes one when a revision is
/// superseded. The decisions' answers are on the skeleton itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SkeletonOutcome {
    /// How it ended.
    pub verdict: SkeletonVerdict,
    /// What the user said about the skeleton as a whole (sending it back:
    /// what to change).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The user's comments, each on its element, step or lines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<SkeletonComment>,
    /// What the user changed, per element (approved: these are part of the
    /// contract; sent back: what the next revision should take on).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<SkeletonEdit>,
    /// Approved: the mode the session goes on in (its ACP mode id), set
    /// with `session/set_mode` before the agent heard of the approval;
    /// absent when the mode was left as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Superseded: the revision that replaced it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<u32>,
    /// When, Unix milliseconds.
    pub at: i64,
}

impl SkeletonOutcome {
    /// An outcome with nothing but its verdict, now-ish (`at`).
    pub fn new(verdict: SkeletonVerdict, at: i64) -> Self {
        Self {
            verdict,
            note: None,
            comments: Vec::new(),
            edits: Vec::new(),
            mode: None,
            superseded_by: None,
            at,
        }
    }
}

/// One revision of a proposed skeleton.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Skeleton {
    /// The skeleton, the same for every revision.
    pub id: SkeletonId,
    /// This revision, from 1.
    pub revision: u32,
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The change, in a few words.
    pub title: String,
    /// The change and its approach (markdown).
    pub summary: String,
    /// The acceptance criteria (ids) it is meant to meet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criteria_refs: Vec<String>,
    /// The pieces, in the agent's order.
    pub elements: Vec<Element>,
    /// The user's choices, with their answers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<Decision>,
    /// Where it is.
    pub state: SkeletonState,
    /// The user's progress through the review.
    #[serde(default)]
    pub review: SkeletonReview,
    /// How it ended; absent while it is proposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<SkeletonOutcome>,
    /// Who proposed it.
    pub created_by: SkeletonAuthor,
    /// The session's mode (its ACP mode id, e.g. `plan`) when this revision
    /// was proposed, so approving knows what the session ran in; absent
    /// for a provider without modes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_mode: Option<String>,
    /// Proposed, Unix milliseconds.
    pub created_at: i64,
}

impl Skeleton {
    /// What still has to happen before this revision may be approved:
    /// every decision answered and every element seen. The daemon refuses
    /// an approval while any is left, and the review keeps Approve disabled.
    pub fn review_gaps(&self) -> ReviewGaps {
        ReviewGaps {
            unanswered: self
                .decisions
                .iter()
                .filter(|d| d.answer.is_none())
                .map(|d| d.id.clone())
                .collect(),
            unseen: self
                .elements
                .iter()
                .filter(|e| !self.review.seen.contains(&e.id))
                .map(|e| e.id.clone())
                .collect(),
        }
    }

    /// The elements (ids) of this revision that are new or changed since
    /// `previous`, in element order.
    pub fn changed_since(&self, previous: &Skeleton) -> Vec<String> {
        self.elements
            .iter()
            .filter(|e| {
                !previous
                    .elements
                    .iter()
                    .any(|p| p.id == e.id && e.unchanged_from(p))
            })
            .map(|e| e.id.clone())
            .collect()
    }

    /// Carry `previous`'s review over to this, its next revision: an
    /// unchanged element stays seen, and a decision keeps its answer when
    /// it is unchanged (question, options, elements) and so is every element
    /// it is about. Fills in [`SkeletonReview::changed`].
    pub fn carry_review(&mut self, previous: &Skeleton) {
        let changed = self.changed_since(previous);
        self.review.seen = self
            .elements
            .iter()
            .map(|e| &e.id)
            .filter(|id| previous.review.seen.contains(id) && !changed.contains(id))
            .cloned()
            .collect();
        for d in &mut self.decisions {
            let kept = d.element_refs.iter().all(|e| !changed.contains(e));
            d.answer = previous
                .decisions
                .iter()
                .find(|p| {
                    kept && p.id == d.id
                        && p.question == d.question
                        && p.options == d.options
                        && p.element_refs == d.element_refs
                })
                .and_then(|p| p.answer.clone());
        }
        self.review.changed = changed;
    }

    /// This revision in a list.
    pub fn summary(&self) -> SkeletonSummary {
        let count = |kind| self.elements.iter().filter(|e| e.kind == kind).count() as u32;
        SkeletonSummary {
            id: self.id.clone(),
            revision: self.revision,
            workspace: self.workspace.clone(),
            session: self.created_by.session.clone(),
            title: self.title.clone(),
            state: self.state,
            shapes: count(ElementKind::Shape),
            flows: count(ElementKind::Flow),
            decisions: self.decisions.len() as u32,
            answered: self.decisions.iter().filter(|d| d.answer.is_some()).count() as u32,
            seen: self
                .elements
                .iter()
                .filter(|e| self.review.seen.contains(&e.id))
                .count() as u32,
            verdict: self.outcome.as_ref().map(|o| o.verdict),
            created_at: self.created_at,
            resolved_at: self.outcome.as_ref().map(|o| o.at),
        }
    }
}

/// A skeleton revision in a list, the transcript and change events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SkeletonSummary {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision, from 1.
    pub revision: u32,
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The proposing session.
    pub session: SessionId,
    /// Title.
    pub title: String,
    /// Where it is.
    pub state: SkeletonState,
    /// How many shape elements.
    pub shapes: u32,
    /// How many flow elements.
    pub flows: u32,
    /// How many decisions.
    #[serde(default)]
    pub decisions: u32,
    /// How many of them are answered.
    #[serde(default)]
    pub answered: u32,
    /// How many elements are seen.
    #[serde(default)]
    pub seen: u32,
    /// How it ended, once it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<SkeletonVerdict>,
    /// Proposed, Unix milliseconds.
    pub created_at: i64,
    /// When it ended, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<i64>,
}

impl SkeletonSummary {
    /// How many elements.
    pub fn elements(&self) -> u32 {
        self.shapes + self.flows
    }
}

// ---- params and results ---------------------------------------------------------

/// Params of [`List`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SkeletonListParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// Only this session's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// Every revision, not only each skeleton's latest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_revisions: bool,
}

/// Result of [`List`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonList {
    /// Newest first.
    pub skeletons: Vec<SkeletonSummary>,
}

/// Params of [`Get`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision. Default: the latest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
}

/// Params of [`Create`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CreateSkeletonParams {
    /// The proposing session's workspace.
    pub workspace: WorkspaceId,
    /// The proposing agent session.
    pub session: String,
    /// The [`SkeletonDraft`], as the agent wrote it. Checked by the daemon,
    /// which reports every problem at once, so it is any JSON here.
    #[cfg_attr(test, schemars(with = "SkeletonDraft"))]
    pub skeleton: Value,
}

/// Params of [`Watch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct WatchSkeletonParams {
    /// The proposing session's workspace.
    pub workspace: WorkspaceId,
    /// The proposing agent session.
    pub session: String,
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision. Default: the latest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
}

/// Params of [`MarkSeen`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct MarkSeenParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// The elements (ids) the user has now seen (every changed line of
    /// each on screen, ADR 0035, or marked by hand, #752). Added to those
    /// seen before; for [`UnmarkSeen`], taken out of them.
    pub elements: Vec<String>,
}

/// Params of [`Answer`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
/// Params of [`Answer`]. With neither `option` nor `text` the decision's
/// answer is cleared.
pub struct AnswerDecisionParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// The decision (id).
    pub decision: String,
    /// The option chosen, by its label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    /// The answer in the user's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// The mode a session goes on in after its skeleton is approved, when it
/// was proposed in the provider's read-only mode or in no known mode
/// (ADR 0035): Claude Code's `acceptEdits`.
pub const APPROVED_MODE: &str = "acceptEdits";
/// Claude Code's read-only mode, where a skeleton session runs until its
/// approval.
pub const PLAN_MODE: &str = "plan";

/// Params of [`Approve`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ApproveSkeletonParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// The mode the session goes on in (an ACP mode id it offers).
    /// Default: the mode it was proposed in, or [`APPROVED_MODE`] if that
    /// was [`PLAN_MODE`] or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// What the user says with the approval (markdown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Params of [`SendBack`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SendBackSkeletonParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// What to change, about the skeleton as a whole (markdown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The user's comments, each on its element, step or lines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<SkeletonComment>,
}

/// One step as the user edited it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StepEdit {
    /// The step it is (id); absent for a step the user added, which gets
    /// one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Its text, one line.
    pub text: String,
    /// Its longer explanation (markdown); absent for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// For a flow: the 1-based line of the file as it is now that the
    /// step's code goes after, inside the flow's anchored code. Default: where the step
    /// goes now (an existing step), else where the step before it goes
    /// (for the first, where the proposal's first step goes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_line: Option<u32>,
}

/// Params of [`Edit`]: the user's edit of one element's steps, which
/// replaces their earlier edit of it; no `steps` drops the element's edit
/// (back to the proposal).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct EditSkeletonParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// The element (id).
    pub element: String,
    /// The element's steps, all of them, in order (for a flow, the order
    /// the code runs): reworded, reordered, added or deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<StepEdit>>,
}

/// One thing wrong with a draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonProblem {
    /// Where, as a JSON path into the draft:
    /// `elements[2].flow.steps[0].after_line` (empty for the whole draft).
    pub path: String,
    /// What is wrong and how to fix it.
    pub message: String,
}

impl std::fmt::Display for SkeletonProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

/// The `data` of [`INVALID_SKELETON`](super::codes::INVALID_SKELETON).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonProblems {
    /// Every problem found, in document order.
    pub problems: Vec<SkeletonProblem>,
}

/// Params of the [`Changes`] topic.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonChangesParams {
    /// Only this workspace's skeletons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
}

/// What happened to a skeleton revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SkeletonChangeKind {
    /// An agent proposed it (a new skeleton, or its next revision).
    Proposed,
    /// Its review state changed: an element seen, a decision answered.
    Reviewed,
    /// It ended: approved, sent back, superseded or abandoned.
    Resolved,
}

/// An event of [`Changes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonChange {
    /// What happened.
    pub kind: SkeletonChangeKind,
    /// The revision as it is now.
    pub summary: SkeletonSummary,
}

// ---- methods ---------------------------------------------------------------------

/// `skeletons/list`: a workspace's skeletons, newest first: the latest
/// revision of each, or every revision.
#[derive(Debug)]
pub enum List {}
impl Method for List {
    const NAME: &'static str = "skeletons/list";
    type Params = SkeletonListParams;
    type Result = SkeletonList;
}

/// `skeletons/get`: one revision, its flow anchors resolved against the
/// files as they are now, with the user's draft edits applied (the edited
/// elements in `review.edited`). An unknown id or revision is
/// [`UNKNOWN_SKELETON`](super::codes::UNKNOWN_SKELETON).
#[derive(Debug)]
pub enum Get {}
impl Method for Get {
    const NAME: &'static str = "skeletons/get";
    type Params = SkeletonParams;
    type Result = Skeleton;
}

/// `skeletons/markSeen`: the user opened elements of a revision under
/// review. Result: the revision's summary.
#[derive(Debug)]
pub enum MarkSeen {}
impl Method for MarkSeen {
    const NAME: &'static str = "skeletons/markSeen";
    type Params = MarkSeenParams;
    type Result = SkeletonSummary;
}

/// `skeletons/unmarkSeen`: the user marked elements of a revision under
/// review as not seen yet, by hand (#752). Takes [`MarkSeenParams`]; its
/// `elements` are the ones to clear. Result: the revision's summary.
#[derive(Debug)]
pub enum UnmarkSeen {}
impl Method for UnmarkSeen {
    const NAME: &'static str = "skeletons/unmarkSeen";
    type Params = MarkSeenParams;
    type Result = SkeletonSummary;
}

/// `skeletons/answer`: the user answered (or changed their answer to) a
/// decision of a revision under review. Result: the revision's summary.
#[derive(Debug)]
pub enum Answer {}
impl Method for Answer {
    const NAME: &'static str = "skeletons/answer";
    type Params = AnswerDecisionParams;
    type Result = SkeletonSummary;
}

/// `skeletons/approve`: the user approves a revision under review. Refused
/// with [`SKELETON_NOT_REVIEWED`](super::codes::SKELETON_NOT_REVIEWED)
/// while a decision is unanswered or an element unseen. Then, before the
/// agent hears of it, the session leaves the provider's read-only mode
/// (`session/set_mode`). Nothing is written: the agent builds from the
/// approved steps, with the user's edits. Result: the revision, approved.
#[derive(Debug)]
pub enum Approve {}
impl Method for Approve {
    const NAME: &'static str = "skeletons/approve";
    type Params = ApproveSkeletonParams;
    type Result = Skeleton;
}

/// `skeletons/sendBack`: the user sends a revision back with a note and
/// comments; always allowed. The outcome is `changes_requested`, with the
/// user's edits as diffs. Nothing is written. Result: the revision.
#[derive(Debug)]
pub enum SendBack {}
impl Method for SendBack {
    const NAME: &'static str = "skeletons/sendBack";
    type Params = SendBackSkeletonParams;
    type Result = Skeleton;
}

/// `skeletons/edit`: the user edits an element's steps in the review.
/// Kept as the revision's draft in the daemon, never written to a file;
/// it marks the element seen. Result: the revision
/// as [`Get`] returns it, the draft applied.
#[derive(Debug)]
pub enum Edit {}
impl Method for Edit {
    const NAME: &'static str = "skeletons/edit";
    type Params = EditSkeletonParams;
    type Result = Skeleton;
}

/// `skeletons/create`: an agent proposes a skeleton (the bridge's
/// `propose_skeleton`): the session's skeleton's next revision. A draft
/// with problems is [`INVALID_SKELETON`](super::codes::INVALID_SKELETON)
/// with every problem in `data`, and nothing is stored.
#[derive(Debug)]
pub enum Create {}
impl Method for Create {
    const NAME: &'static str = "skeletons/create";
    type Params = CreateSkeletonParams;
    type Result = Skeleton;
}

/// `skeletons/watch`: how an agent waits for its proposal: the revision
/// now, then every change to it, until it ends (its `outcome`).
#[derive(Debug)]
pub enum Watch {}
impl Topic for Watch {
    const NAME: &'static str = "skeletons/watch";
    type Params = WatchSkeletonParams;
    type Event = Skeleton;
}

/// `skeletons/changes`: skeleton revisions proposed, reviewed or resolved.
/// Live only: list again after (re)subscribing.
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "skeletons/changes";
    type Params = SkeletonChangesParams;
    type Event = SkeletonChange;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::methods::questions::{AnchorPoint, AnchorSpan};

    fn draft_json() -> Value {
        json!({
            "title": "Partial refunds",
            "summary": "Refunds may be partial, never above what was paid.",
            "criteria_refs": ["AC1"],
            "elements": [{
                "id": "api",
                "role": "The refund entry point",
                "kind": "shape",
                "shape": {
                    "path": "src/refund.rs",
                    "change": "add",
                    "steps": [{ "id": "p1", "text": "`refund(order, amount)`: refunds part of an order", "detail": "Returns an error above what is left." }],
                },
            }, {
                "id": "checks",
                "role": "Guard the amount",
                "kind": "flow",
                "flow": {
                    "anchor": { "path": "src/orders.rs", "start_line": 10, "end_line": 20, "text": "fn process_refund" },
                    "steps": [
                        { "id": "s1", "text": "Reject if amount > remaining refundable", "after_line": 11 },
                        { "id": "s2", "text": "Currency must match the order's", "detail": "Compare the ISO codes." },
                    ],
                },
            }],
            "decisions": [{
                "id": "d1",
                "question": "Allow refunds after 90 days?",
                "options": ["Yes", "No"],
                "element_refs": ["checks"],
            }],
        })
    }

    #[test]
    fn draft_round_trips() {
        let v = draft_json();
        let draft: SkeletonDraft = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(draft.elements[0].kind, ElementKind::Shape);
        assert_eq!(
            draft.elements[0].shape.as_ref().unwrap().change,
            ShapeChange::Add
        );
        assert_eq!(
            draft.elements[1].flow.as_ref().unwrap().steps[0].after_line,
            Some(11)
        );
        assert_eq!(serde_json::to_value(&draft).unwrap(), v);
        // Unknown fields are refused, so typos do not pass silently.
        let mut bad = v;
        bad["elements"][0]["shape"]["movedFrom"] = json!("a.rs");
        assert!(serde_json::from_value::<SkeletonDraft>(bad).is_err());
    }

    fn anchor(line: u32) -> SkeletonAnchor {
        let at = |line| AnchorPoint {
            line,
            col: 0,
            offset: 0,
        };
        SkeletonAnchor {
            anchor: CodeAnchor {
                root: RootId(0),
                path: "src/orders.rs".into(),
                range: AnchorSpan {
                    start: at(line),
                    end: at(line + 1),
                },
                text_hash: "fnv1a64:0".into(),
                text: "x".into(),
                prefix: String::new(),
                suffix: String::new(),
                context_before: vec![],
                context_after: vec![],
                symbol: None,
                rev: None,
            },
            resolution: None,
        }
    }

    fn skeleton() -> Skeleton {
        Skeleton {
            id: SkeletonId("partial-refunds-3f2a9c1b".into()),
            revision: 2,
            workspace: WorkspaceId("ws-1".into()),
            title: "Partial refunds".into(),
            summary: "s".into(),
            criteria_refs: vec!["AC1".into()],
            elements: vec![
                Element {
                    id: "api".into(),
                    role: "Entry".into(),
                    kind: ElementKind::Shape,
                    shape: Some(Shape {
                        root: RootId(0),
                        path: "src/refund.rs".into(),
                        change: ShapeChange::Add,
                        moved_from: None,
                        steps: vec![ShapeStep {
                            id: "p1".into(),
                            text: "`refund(order, amount)`".into(),
                            detail: None,
                        }],
                    }),
                    flow: None,
                },
                Element {
                    id: "checks".into(),
                    role: "Guard".into(),
                    kind: ElementKind::Flow,
                    shape: None,
                    flow: Some(Flow {
                        anchor: anchor(9),
                        steps: vec![FlowStep {
                            id: "s1".into(),
                            text: "Reject".into(),
                            detail: None,
                            after: anchor(10),
                        }],
                    }),
                },
            ],
            decisions: vec![Decision {
                id: "d1".into(),
                question: "q".into(),
                options: vec!["Yes".into(), "No".into()],
                element_refs: vec!["checks".into()],
                answer: None,
            }],
            state: SkeletonState::Proposed,
            review: SkeletonReview {
                seen: vec!["api".into()],
                ..SkeletonReview::default()
            },
            outcome: None,
            created_by: SkeletonAuthor {
                session: SessionId("s-1".into()),
                agent: "claude-code".into(),
            },
            session_mode: Some("plan".into()),
            created_at: 5,
        }
    }

    #[test]
    fn a_changed_element_is_seen_and_answered_again() {
        let mut prev = skeleton();
        prev.review.seen = vec!["api".into(), "checks".into()];
        prev.decisions[0].answer = Some(DecisionAnswer {
            option: Some("No".into()),
            text: None,
            at: 7,
        });
        prev.decisions.push(Decision {
            id: "d2".into(),
            question: "Name it refund?".into(),
            options: vec![],
            element_refs: vec!["api".into()],
            answer: Some(DecisionAnswer {
                option: None,
                text: Some("yes".into()),
                at: 8,
            }),
        });

        // Nothing changed: everything carries over.
        let mut same = prev.clone();
        same.review = SkeletonReview::default();
        for d in &mut same.decisions {
            d.answer = None;
        }
        same.carry_review(&prev);
        assert!(same.review.changed.is_empty());
        assert_eq!(same.review.seen, ["api", "checks"]);
        assert!(same.review_gaps().is_empty());

        // A flow's step changes: it is unseen again, and so is the decision
        // on it unanswered; the shape and its decision keep theirs.
        let mut next = same.clone();
        next.review = SkeletonReview::default();
        for d in &mut next.decisions {
            d.answer = None;
        }
        next.elements[1].flow.as_mut().unwrap().steps[0].text = "Reject over-refunds".into();
        next.carry_review(&prev);
        assert_eq!(next.review.changed, ["checks"]);
        assert_eq!(next.review.seen, ["api"]);
        assert!(next.decisions[0].answer.is_none());
        assert_eq!(next.decisions[1].answer.as_ref().unwrap().at, 8);

        // A shape's step is reworded, a flow step only moves down a line
        // with its code (same anchored text): only the shape counts as
        // changed.
        let mut moved = same.clone();
        moved.elements[0].shape.as_mut().unwrap().steps[0].text = "`refund(x)`".into();
        let flow = moved.elements[1].flow.as_mut().unwrap();
        flow.steps[0].after = anchor(11);
        moved.carry_review(&prev);
        assert_eq!(moved.review.changed, ["api"]);
        assert_eq!(moved.review.seen, ["checks"]);
        assert!(moved.decisions[1].answer.is_none());
        assert!(moved.decisions[0].answer.is_some());

        // A new element is changed; a decision whose question changed is
        // asked again.
        let mut grown = same.clone();
        grown.elements.push(Element {
            id: "log".into(),
            ..grown.elements[0].clone()
        });
        grown.decisions[0].question = "Allow refunds after 90 days?".into();
        grown.carry_review(&prev);
        assert_eq!(grown.review.changed, ["log"]);
        assert!(grown.decisions[0].answer.is_none());
        assert_eq!(
            grown.review_gaps().to_string(),
            "1 decision not answered (d1); 1 element not seen (log)"
        );
    }

    #[test]
    fn skeleton_wire_shape() {
        let s = skeleton();
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["id"], "partial-refunds-3f2a9c1b");
        assert_eq!(v["criteriaRefs"], json!(["AC1"]));
        assert_eq!(
            v["elements"][0]["shape"],
            json!({
                "root": 0, "path": "src/refund.rs", "change": "add",
                "steps": [{ "id": "p1", "text": "`refund(order, amount)`" }],
            })
        );
        // A revision stored before skeletons were text only (#753) still
        // reads: its stub and base hash are dropped, a modify stays one.
        let mut old = v.clone();
        old["elements"][0]["shape"] = json!({
            "root": 0, "path": "src/refund.rs", "change": "modify",
            "stub": "pub fn refund() {}", "baseHash": "fnv1a64:1",
        });
        old["outcome"] = json!({ "verdict": "approved", "written": [], "at": 9 });
        let old: Skeleton = serde_json::from_value(old).unwrap();
        let shape = old.elements[0].shape.as_ref().unwrap();
        assert_eq!((shape.change, shape.steps.len()), (ShapeChange::Modify, 0));
        assert_eq!(v["elements"][1]["flow"]["steps"][0]["id"], "s1");
        assert_eq!(v["decisions"][0]["elementRefs"], json!(["checks"]));
        assert_eq!(v["state"], "proposed");
        assert_eq!(v["review"], json!({ "seen": ["api"] }));
        assert_eq!(
            v["createdBy"],
            json!({ "session": "s-1", "agent": "claude-code" })
        );
        assert_eq!(v["sessionMode"], "plan");
        assert!(v.get("outcome").is_none());
        assert_eq!(serde_json::from_value::<Skeleton>(v).unwrap(), s);
    }

    #[test]
    fn approval_waits_for_every_answer_and_every_element() {
        let mut s = skeleton();
        let gaps = s.review_gaps();
        assert_eq!(gaps.unanswered, ["d1"]);
        assert_eq!(gaps.unseen, ["checks"]);
        assert!(!gaps.is_empty());
        assert_eq!(
            gaps.to_string(),
            "1 decision not answered (d1); 1 element not seen (checks)"
        );
        s.decisions[0].answer = Some(DecisionAnswer {
            option: Some("No".into()),
            text: None,
            at: 9,
        });
        s.review.seen.push("checks".into());
        assert!(s.review_gaps().is_empty());

        let sum = s.summary();
        assert_eq!((sum.shapes, sum.flows, sum.elements()), (1, 1, 2));
        assert_eq!((sum.decisions, sum.answered, sum.seen), (1, 1, 2));
        assert_eq!(sum.verdict, None);
    }

    #[test]
    fn outcomes_name_their_state() {
        for (verdict, state) in [
            (SkeletonVerdict::Approved, SkeletonState::Approved),
            (
                SkeletonVerdict::ChangesRequested,
                SkeletonState::ChangesRequested,
            ),
            (SkeletonVerdict::Superseded, SkeletonState::Superseded),
            (SkeletonVerdict::Abandoned, SkeletonState::Abandoned),
        ] {
            assert_eq!(verdict.state(), state);
            assert_eq!(serde_json::to_value(state).unwrap(), json!(state.as_str()));
            assert!(!state.is_open());
        }
        assert!(SkeletonState::Proposed.is_open());
        let mut o = SkeletonOutcome::new(SkeletonVerdict::ChangesRequested, 7);
        o.comments.push(SkeletonComment {
            element: Some("api".into()),
            step: None,
            lines: Some(LineRange { start: 0, end: 1 }),
            text: "Name it `refund_partial`".into(),
        });
        assert_eq!(
            serde_json::to_value(&o).unwrap(),
            json!({
                "verdict": "changes_requested",
                "comments": [{ "element": "api", "lines": { "start": 0, "end": 1 }, "text": "Name it `refund_partial`" }],
                "at": 7,
            })
        );
        for change in ShapeChange::ALL {
            assert_eq!(
                serde_json::to_value(change).unwrap(),
                json!(change.as_str())
            );
        }
    }

    #[test]
    fn the_committed_schema_parses() {
        let schema: Value = serde_json::from_str(SCHEMA_JSON).unwrap();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["elements"].is_object());
    }
}
