// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*`: the skeleton an agent proposes before it writes a change,
//! Coqo's plan mode (PLAN §7.11, issue #274, ADR 0036).
//!
//! A skeleton is the change's structure as **code** (ADR 0054): one
//! element per file, with the real declarations and, where the logic will
//! go, pseudo-code comment blocks (`TODO(skeleton):`) and not-implemented
//! placeholders; plus the **decisions** the user has to make. An agent
//! writes a [`SkeletonDraft`] (the format `skeleton.schema.json` describes,
//! [`SCHEMA_JSON`]) and proposes it with the `propose_skeleton` MCP tool,
//! which sends it as [`Create`]. The daemon checks the whole draft first
//! (an existing file's `edits` applied to it, each `old_text` found once)
//! and refuses one with problems
//! ([`INVALID_SKELETON`](super::codes::INVALID_SKELETON), every problem in
//! [`SkeletonProblems`]); nothing is stored then. It stores each element
//! as a [`Shape`] whose `stub` is the file's whole proposed text.
//!
//! Revisions stored before ADR 0054 may hold **flow** elements (intent
//! steps anchored in existing code) or shapes with no stub: they still load,
//! and can be sent back, but not approved.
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
//! The user ends it with [`Approve`] (which writes the approved stubs into
//! the worktree, all of them or none, and switches the session out of the
//! provider's read-only mode before the agent hears of it) or [`SendBack`]
//! (nothing is written). A closed session abandons it. A stopped turn does
//! not: the revision stays under review, and an outcome no tool call waited
//! for reaches the agent with the session's next prompt.
//!
//! # The user's edits
//!
//! While a revision is under review the user may edit its stubs and flow
//! steps ([`Edit`]). The edits are a **draft** the daemon keeps with the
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
//! state), [`Edit`] stubs and steps, then [`Approve`] or [`SendBack`]; and
//! follow [`Changes`]. Each proposal and each outcome is also a
//! `SessionUpdate::Skeleton` in the session's transcript.
//!
//! **Access:** a session token may [`Create`] and [`Watch`] skeletons of
//! its own workspace and agent session only, and read its latest approved
//! one ([`Approved`]); everything else takes the daemon token.
//!
//! # The map form (ADR 0064)
//!
//! Behind the dev setting `skeleton.form = "map"` (off by default until
//! #1278), a skeleton is a **map with steps** on Coqo's code graph, with no
//! proposed code. The agent sends a [`MapDraft`] (`skeleton-map.schema.json`,
//! [`MAP_SCHEMA_JSON`]): the existing symbols it changes (`touches`), the
//! new ones (`new`, with a signature), planned and removed links, the logic
//! of each box as numbered steps (or parts of at most seven steps), and the
//! decisions at the step where they arise. Coqo computes the callers and
//! callees of the touched symbols itself ([`ComputedGraph`], kept as
//! `proposedGraph`) and checks every reference against the index. The
//! stored revision has `form: map`, its [`MapBox`]es and [`PlannedLink`]s.
//!
//! The user reviews it with [`Answer`] (decisions) and [`Feedback`]
//! (comment / edit / remove on a box, part, step, planned link or a
//! decision's comment), then [`SendBack`] (the items go to the agent, whose
//! next revision answers each in `responses`) or [`Approve`] (gated on
//! open decisions only; pending items go with it as notes and edits).
//! Approving writes nothing; the outcome carries the [`ApprovedSkeleton`].
//! There is no seen state in the map form.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agents::SessionId;
use super::editor::LineRange;
use super::questions::{AnchorResolution, CodeAnchor};
use super::symbols::{EdgeConfidence, LanguageSource, LinkSource};
use super::syntax::SymbolKind;
use super::workspace::{RootId, WorkspaceId};
use crate::method::{Method, Topic};

/// The JSON Schema of a [`SkeletonDraft`]: what `propose_skeleton` takes,
/// and the MCP resource [`SCHEMA_URI`]. Generated from these types
/// (`COQO_BLESS=1 cargo test -p coqo-protocol schema`).
pub const SCHEMA_JSON: &str = include_str!("../../../../protocol/schema/skeleton.schema.json");
/// Where agents read [`SCHEMA_JSON`] (an MCP resource of `coqo-editor`).
pub const SCHEMA_URI: &str = "coqo://schemas/skeleton.json";
/// The JSON Schema of a [`MapDraft`] (ADR 0064), the map form behind
/// `skeleton.form = "map"`. Generated like [`SCHEMA_JSON`].
pub const MAP_SCHEMA_JSON: &str =
    include_str!("../../../../protocol/schema/skeleton-map.schema.json");
/// Where agents read [`MAP_SCHEMA_JSON`] (an MCP resource of `coqo-editor`).
pub const MAP_SCHEMA_URI: &str = "coqo://schemas/skeleton-map.json";
/// The MCP resource with the session's latest approved skeleton as the
/// agent's instructions ([`Approved`]), so they survive a compaction.
pub const APPROVED_URI: &str = "coqo://skeletons/approved";

/// Most boxes in one map (ADR 0064).
pub const MAX_BOXES: usize = 40;
/// Most planned and removed links in one map.
pub const MAX_LINKS: usize = 120;
/// Most steps in one box, all levels together.
pub const MAX_BOX_STEPS: usize = 60;
/// Most steps at one level (a box without parts, a part, a step's
/// branches), and most parts in a box: a hard seven.
pub const MAX_LEVEL_STEPS: usize = 7;
/// How deep branches nest: a step, its branch, the branch's branch.
pub const MAX_DEPTH: usize = 3;
/// Most members of a new type.
pub const MAX_MEMBERS: usize = 40;
/// Most failures of a box.
pub const MAX_FAILURES: usize = 20;
/// Longest signature, in bytes.
pub const MAX_SIGNATURE: usize = 2 * 1024;

/// Most elements in one skeleton. A larger one is a reason to split the
/// task, not to skim it.
pub const MAX_ELEMENTS: usize = 60;
/// Most intent steps in one flow element: a stored revision from before
/// ADR 0054, whose steps the user can still edit.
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
/// Longest proposed file, in bytes: an `add`'s content, or a `modify`'s
/// file with its edits applied (ADR 0035 saw a 467-line one, about 20 KiB).
pub const MAX_STUB: usize = 128 * 1024;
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

/// The two kinds of stored element. Every element proposed since ADR 0054
/// is a `shape`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ElementKind {
    /// A file the change adds, modifies, removes or moves, with its
    /// proposed text.
    Shape,
    /// Before ADR 0054: logic added inside existing code, as ordered intent
    /// steps anchored between the statements where it will go.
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
    /// A new file (it must not exist yet), given as its `content`.
    Add,
    /// An existing file changes, given as `edits` to it.
    Modify,
    /// An existing file is deleted.
    Remove,
    /// An existing file (`moved_from`) moves to `path`, which must not
    /// exist yet; with `edits` if it changes too.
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
/// structure as **code**, before its bodies are written (ADR 0054). Every
/// element is one file. Declarations are real (types, fields, signatures,
/// imports); a new body is a pseudo-code comment block that starts with
/// `TODO(skeleton):`, then the language's not-implemented placeholder
/// (`todo!()`, `TODO()`, `throw new UnsupportedOperationException("todo")`);
/// a change inside an existing body is such a block at the exact spot.
/// It is written to compile. Coqo writes it into the worktree when the user
/// approves it, and nothing before. Coqo fills in the id, revision, author
/// and time.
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
    /// The files of the change, one element each: 1 to 60.
    #[cfg_attr(test, schemars(length(min = 1, max = 60)))]
    pub elements: Vec<ElementDraft>,
    /// The choices that are the user's, each about one or more elements:
    /// at most 20. The user answers every one before approving.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 20)))]
    pub decisions: Vec<DecisionDraft>,
}

/// One file of a skeleton: what happens to it, and its code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ElementDraft {
    /// Unique within the skeleton (letters, digits, `.`, `_`, `-`; at most
    /// 32): `refund-api`, `e1`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[A-Za-z0-9._-]{1,32}$")))]
    pub id: String,
    /// One line: what this file is for in the change (for `remove`, why it
    /// goes).
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub role: String,
    /// The file, relative to the root or absolute inside the workspace.
    pub path: String,
    /// Root id from `editor_context`. Default: the first root, or the root
    /// an absolute path is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// `add` (a new file, with `content`), `modify` (an existing file, with
    /// `edits`), `remove`, or `move` (from `moved_from`, with `edits` if it
    /// changes too).
    pub change: ShapeChange,
    /// The file it moves from (same root); only for `move`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<String>,
    /// For `add`: the whole new file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// For `modify` (and a `move` whose file changes): replacements applied
    /// in order to the file as it is now. Each `old_text` must occur exactly
    /// once in the file as the edits before it left it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<CodeEditDraft>,
}

/// One replacement in an existing file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CodeEditDraft {
    /// Text that occurs exactly once in the file: include enough of the
    /// lines around it to make it unique.
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub old_text: String,
    /// What replaces it.
    pub new_text: String,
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
    /// A line of the first element's code as proposed (whitespace around it
    /// ignored), occurring once there: the question sits on it. Default: the
    /// element's first change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

// ---- the map draft (ADR 0064): what agents propose with `skeleton.form = "map"` ---

/// A skeleton as a **map with steps** (ADR 0064): the existing symbols the
/// change touches, the new ones it adds, how they call each other, and the
/// logic of each as numbered steps in plain words. No code except
/// signatures (and a new type's members). Coqo computes who calls the
/// touched symbols and what they call from its code graph; give only what
/// the graph cannot know. Ids (`[a-z0-9][a-z0-9-]{0,31}`) are unique across
/// the whole skeleton, whatever they name, and the same thing keeps its id
/// in the next revision. Nothing is written when the user approves it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(title = "Coqo skeleton map"))]
#[serde(deny_unknown_fields)]
pub struct MapDraft {
    /// The change, in a few words ("Partial refunds"); at most 200
    /// characters.
    #[cfg_attr(test, schemars(length(min = 1, max = 200)))]
    pub title: String,
    /// The intent: the change and its approach in a few sentences
    /// (markdown, at most 16 KiB).
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub summary: String,
    /// The change: 1 to 40 boxes, each an existing symbol it touches or a
    /// new one it adds.
    #[cfg_attr(test, schemars(length(min = 1, max = 40)))]
    pub boxes: Vec<BoxDraft>,
    /// Calls the change adds (`planned`) or takes away (`removed`); at
    /// most 120. Calls that exist and stay are Coqo's to compute: leave
    /// them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 120)))]
    pub links: Vec<LinkDraft>,
    /// The choices that are the user's, each at the box (and step) where
    /// it arises; at most 20. The user answers every one before approving.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 20)))]
    pub decisions: Vec<MapDecisionDraft>,
    /// From revision 2 on: one answer to every feedback item the user sent
    /// back with the revision before, by its id (`f1`, …).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub responses: Vec<ResponseDraft>,
}

/// One box of the map: give exactly one of `touches` (an existing symbol)
/// and `new` (one the change adds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BoxDraft {
    /// Unique across the skeleton: `b1`, `refund-partial`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[a-z0-9][a-z0-9-]{0,31}$")))]
    pub id: String,
    /// An existing symbol the change touches. Find it with the graph tool
    /// (`map_symbols`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touches: Option<SymbolRefDraft>,
    /// With `touches`: `modify` (the default) or `remove`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<TouchChange>,
    /// A symbol the change adds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<NewBoxDraft>,
    /// One line: what changes in it, or what it is for.
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub note: String,
    /// Its declaration without a body, as code (at most 2 KiB). Required
    /// for a new function, method or field; on a touched box only when
    /// the signature changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// A new type's fields or variants, each a name and one line; at most
    /// 40. Only for a new type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 40)))]
    pub members: Vec<Member>,
    /// What it will do, as numbered steps in plain words: at most 7 at one
    /// level, branches at most 3 deep, 60 in all. Either `steps` or
    /// `parts`, not both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepDraft>,
    /// More than seven steps: group them into named parts of at most 7
    /// steps each (at most 7 parts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PartDraft>,
    /// What can go wrong, each at the step where it happens; at most 20.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 20)))]
    pub failures: Vec<FailureDraft>,
    /// The data it reads and writes, as names (not checked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<DataDraft>,
}

/// An existing symbol, by its file and name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SymbolRefDraft {
    /// The file it is defined in, relative to the root or absolute inside
    /// the workspace.
    pub path: String,
    /// Root id from `editor_context`. Default: the first root, or the root
    /// an absolute path is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// Its name with its containers, dotted: `RefundService.refund`.
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub name: String,
    /// The 1-based first line of its declaration: picks one among
    /// overloads or same-named definitions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(range(min = 1)))]
    pub line: Option<u32>,
}

/// What happens to a touched symbol.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TouchChange {
    /// It changes (the default).
    #[default]
    Modify,
    /// It goes away.
    Remove,
}

/// What a new box is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum NewKind {
    /// A free function.
    Function,
    /// A function of a type.
    Method,
    /// A class, struct, enum, interface, trait or type alias.
    Type,
    /// A field or property.
    Field,
    /// A constant or static.
    Constant,
    /// A module, namespace or package.
    Module,
}

impl NewKind {
    /// Its name on the wire, and in refusals.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Method => "method",
            Self::Type => "type",
            Self::Field => "field",
            Self::Constant => "constant",
            Self::Module => "module",
        }
    }

    /// Whether a new box of this kind needs its `signature`.
    pub fn needs_signature(self) -> bool {
        matches!(self, Self::Function | Self::Method | Self::Field)
    }
}

/// A symbol the change adds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NewBoxDraft {
    /// The file it goes in (it may not exist yet), relative to the root or
    /// absolute inside the workspace.
    pub path: String,
    /// Root id from `editor_context`. Default: the first root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// The type or module it goes in, dotted (`RefundService`); absent
    /// for a top-level symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// Its own name: `refundPartial`.
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub name: String,
    /// What it is.
    pub kind: NewKind,
}

/// A member of a new type: a field or a variant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// Its name: `Rejected`.
    pub name: String,
    /// One line: what it is ("the policy's reason").
    pub text: String,
}

/// A named group of at most seven steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PartDraft {
    /// Unique across the skeleton.
    #[cfg_attr(test, schemars(regex(pattern = r"^[a-z0-9][a-z0-9-]{0,31}$")))]
    pub id: String,
    /// Its name: "Check the request".
    pub title: String,
    /// One line: what it does.
    pub summary: String,
    /// Its steps: 1 to 7.
    #[cfg_attr(test, schemars(length(min = 1, max = 7)))]
    pub steps: Vec<StepDraft>,
}

/// One step in plain words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StepDraft {
    /// Unique across the skeleton. A step reworded keeps its id.
    #[cfg_attr(test, schemars(regex(pattern = r"^[a-z0-9][a-z0-9-]{0,31}$")))]
    pub id: String,
    /// One line, at most 300 characters.
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub text: String,
    /// This step is that call: a link id of the draft (`"l4"`), or
    /// `{ "symbol": … }` for a call its touched box already makes today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<CallRefDraft>,
    /// Its branches ("If the payment has line items:" holds 6.1, 6.2): at
    /// most 7, nested at most 3 levels deep.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 7)))]
    pub steps: Vec<StepDraft>,
}

/// What a step calls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum CallRefDraft {
    /// A planned link of the draft, by id.
    Link(String),
    /// A symbol its (touched) box calls today, on Coqo's graph.
    Symbol {
        /// The symbol.
        symbol: SymbolRefDraft,
    },
}

/// Something that can go wrong.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FailureDraft {
    /// Unique across the skeleton.
    #[cfg_attr(test, schemars(regex(pattern = r"^[a-z0-9][a-z0-9-]{0,31}$")))]
    pub id: String,
    /// When: "the PSP times out".
    pub when: String,
    /// Then: "the payment is unchanged and the result is Pending".
    pub then: String,
    /// The step of this box where it happens (id).
    pub step: String,
}

/// The data a box reads and writes, as words.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DataDraft {
    /// What it reads: `capturedAmount`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    /// What it writes: `refundedAmount`, `status`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<String>,
}

/// A call the change adds or takes away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    /// A call the change adds.
    Planned,
    /// A call the change removes.
    Removed,
}

impl LinkKind {
    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Removed => "removed",
        }
    }
}

/// A planned or removed call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LinkDraft {
    /// Unique across the skeleton: `l1`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[a-z0-9][a-z0-9-]{0,31}$")))]
    pub id: String,
    /// `planned` (the change adds it) or `removed` (it goes away).
    pub kind: LinkKind,
    /// The caller: a box of the change (a removed link's always is).
    pub from: EndDraft,
    /// The callee: a box, or an existing symbol.
    pub to: EndDraft,
}

/// An end of a link: a box of the change, or an existing symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum EndDraft {
    /// A box (id).
    Box {
        /// The box id.
        #[serde(rename = "box")]
        id: String,
    },
    /// An existing symbol.
    Symbol {
        /// The symbol.
        symbol: SymbolRefDraft,
    },
}

/// A choice that is the user's, at the box (and step) where it arises.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MapDecisionDraft {
    /// Unique across the skeleton: `d1`.
    #[cfg_attr(test, schemars(regex(pattern = r"^[a-z0-9][a-z0-9-]{0,31}$")))]
    pub id: String,
    /// The question, in markdown.
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub question: String,
    /// The choices, one line each: none (a free-text answer) or 2 to 6.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, schemars(length(max = 6)))]
    pub options: Vec<String>,
    /// The box it is about (id).
    #[serde(rename = "box")]
    pub box_id: String,
    /// The step of that box where it arises (id); absent when it belongs
    /// to no step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

/// How a feedback item was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ResponseOutcome {
    /// Done as asked.
    Done,
    /// Done, in another way (the note says how).
    DoneDifferently,
    /// Not done (the note says why).
    Declined,
}

impl ResponseOutcome {
    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::DoneDifferently => "done_differently",
            Self::Declined => "declined",
        }
    }
}

/// The agent's answer to one feedback item the user sent back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ResponseDraft {
    /// The feedback item's id (`f3`).
    pub feedback: String,
    /// `done`, `done_differently` or `declined`.
    pub outcome: ResponseOutcome,
    /// One line: what was done, or why not.
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub note: String,
}

// ---- the map as stored and served (camelCase) -------------------------------------

/// Which form a stored revision is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SkeletonForm {
    /// Code, one element per file (ADR 0054). Stored revisions without a
    /// `form` are code or text.
    #[default]
    Code,
    /// Text steps anchored in existing code (ADR 0051): read-only.
    Text,
    /// A map with steps on Coqo's code graph (ADR 0064).
    Map,
}

impl SkeletonForm {
    /// Its name on the wire and in `settings.toml` (`skeleton.form`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Text => "text",
            Self::Map => "map",
        }
    }
}

/// An existing symbol, as Coqo's index has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct GraphSymbol {
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path relative to the root.
    pub path: String,
    /// Its own name.
    pub name: String,
    /// Its containers, outermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub container: Vec<String>,
    /// What it is; absent for a symbol in a file the index does not map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SymbolKind>,
    /// The file's language id (`kotlin`); empty when unknown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    /// Its first and last line, 0-based, inclusive.
    pub start_line: u32,
    /// Its last line, 0-based, inclusive.
    pub end_line: u32,
    /// Its declaration without the body, whitespace normalised, as it is
    /// today; absent for languages without signature rules (Python, data
    /// files), which compare names only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl GraphSymbol {
    /// `Container.name`.
    pub fn qualified(&self) -> String {
        if self.container.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.container.join("."), self.name)
        }
    }

    /// Its node key: `<root>:<path>:<Container.name>:<startLine>`.
    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.root.0,
            self.path,
            self.qualified(),
            self.start_line
        )
    }
}

/// Where a box comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum BoxOrigin {
    /// An existing symbol the change touches.
    Existing {
        /// The symbol as it is today.
        symbol: GraphSymbol,
    },
    /// A symbol the change adds.
    #[serde(rename_all = "camelCase")]
    New {
        /// The root.
        root: RootId,
        /// The file, relative to the root.
        path: String,
        /// Its containers, outermost first (empty: top level).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        container: Vec<String>,
        /// Its name.
        name: String,
        /// What it is.
        kind: NewKind,
        /// The file does not exist yet.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_file: bool,
    },
}

/// What the change does to a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BoxChange {
    /// A new symbol.
    Add,
    /// An existing symbol changes.
    Modify,
    /// An existing symbol goes away.
    Remove,
}

/// One step, as stored. Its number (5, 6.1) is computed from the order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// Unique across the skeleton.
    pub id: String,
    /// One line.
    pub text: String,
    /// The call this step makes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<StepCall>,
    /// Its branches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
}

/// The call a step makes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum StepCall {
    /// A planned link (id).
    Link(String),
    /// A computed edge of its box: the callee's node key in the graph.
    Computed(String),
}

/// A named group of steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Part {
    /// Unique across the skeleton.
    pub id: String,
    /// Its name.
    pub title: String,
    /// One line.
    pub summary: String,
    /// Its steps.
    pub steps: Vec<Step>,
}

/// What a box will do: steps, or parts of steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Body {
    /// Steps (none: a box with a note only).
    Steps(Vec<Step>),
    /// Named parts.
    Parts(Vec<Part>),
}

impl Default for Body {
    fn default() -> Self {
        Self::Steps(Vec::new())
    }
}

/// Every step of `steps` and their branches, depth first, with the id of
/// the step each is a branch of.
fn walk_steps<'a>(steps: &'a [Step], parent: Option<&'a str>, out: &mut Vec<StepAt<'a>>) {
    for s in steps {
        out.push(StepAt { step: s, parent });
        walk_steps(&s.steps, Some(&s.id), out);
    }
}

/// A step and where it sits in its box.
#[derive(Clone, Copy, Debug)]
pub struct StepAt<'a> {
    /// The step.
    pub step: &'a Step,
    /// The step it is a branch of.
    pub parent: Option<&'a str>,
}

impl Body {
    /// Every step, depth first, with the part it is in and the step it is
    /// a branch of.
    pub fn all_steps(&self) -> Vec<(Option<&Part>, StepAt<'_>)> {
        match self {
            Self::Steps(steps) => {
                let mut out = Vec::new();
                walk_steps(steps, None, &mut out);
                out.into_iter().map(|s| (None, s)).collect()
            }
            Self::Parts(parts) => parts
                .iter()
                .flat_map(|p| {
                    let mut out = Vec::new();
                    walk_steps(&p.steps, None, &mut out);
                    out.into_iter().map(move |s| (Some(p), s))
                })
                .collect(),
        }
    }

    /// The parts, if it has them.
    pub fn parts(&self) -> &[Part] {
        match self {
            Self::Parts(p) => p,
            Self::Steps(_) => &[],
        }
    }

    /// Whether it has no steps.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Steps(s) => s.is_empty(),
            Self::Parts(p) => p.is_empty(),
        }
    }
}

/// Something that can go wrong in a box.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Failure {
    /// Unique across the skeleton.
    pub id: String,
    /// When.
    pub when: String,
    /// Then.
    pub then: String,
    /// The step (id) where it happens.
    pub step: String,
}

/// One box of a stored map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapBox {
    /// Unique across the skeleton.
    pub id: String,
    /// An existing symbol, or a new one.
    pub origin: BoxOrigin,
    /// `add` (new), `modify` or `remove`.
    pub change: BoxChange,
    /// One line: what changes in it, or what it is for.
    pub note: String,
    /// The signature the change gives it: a new box's, or a touched box's
    /// new one; absent when a touched box keeps today's
    /// (`origin.existing.symbol.signature`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// A new type's members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<Member>,
    /// Its steps or parts.
    #[serde(default)]
    pub body: Body,
    /// What can go wrong.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<Failure>,
    /// What it reads and writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<DataDraft>,
    /// Why the index could not check it (its file's language is not
    /// mapped): no computed links. Absent when checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchecked: Option<String>,
}

impl MapBox {
    /// Its name with its containers: `RefundService.refund`.
    pub fn qualified(&self) -> String {
        match &self.origin {
            BoxOrigin::Existing { symbol } => symbol.qualified(),
            BoxOrigin::New {
                container, name, ..
            } => {
                if container.is_empty() {
                    name.clone()
                } else {
                    format!("{}.{name}", container.join("."))
                }
            }
        }
    }

    /// Its file.
    pub fn file(&self) -> (RootId, &str) {
        match &self.origin {
            BoxOrigin::Existing { symbol } => (symbol.root, &symbol.path),
            BoxOrigin::New { root, path, .. } => (*root, path),
        }
    }

    /// How many steps, every level.
    pub fn step_count(&self) -> usize {
        self.body.all_steps().len()
    }
}

/// An end of a computed edge or a planned link.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum GraphEnd {
    /// A box of the change (id).
    Box(String),
    /// A node of the graph (its key).
    Node(String),
}

/// What a node is to the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum GraphRole {
    /// It calls a touched box.
    Caller,
    /// A touched box calls it.
    Callee,
    /// Only a planned or removed link ends at it.
    Target,
}

/// An existing symbol on the map that is not a box.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    /// `<root>:<path>:<Container.name>:<startLine>`.
    pub key: String,
    /// The symbol.
    pub symbol: GraphSymbol,
    /// Caller, callee, or a link's target.
    pub role: GraphRole,
    /// It is a test.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test: bool,
    /// Callers left off the map.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_callers: u32,
}

/// A computed call or use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    /// The caller.
    pub from: GraphEnd,
    /// The callee.
    pub to: GraphEnd,
    /// A fact, or likely (matched by name).
    pub confidence: EdgeConfidence,
    /// Call or use sites.
    pub sites: u32,
    /// The index, a language server, or both.
    #[serde(default)]
    pub source: LinkSource,
    /// The index says certain and a language server didn't list it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disputed: bool,
}

/// Coqo's graph around the touched boxes: computed, never the agent's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ComputedGraph {
    /// Callers and callees of the touched boxes, and every existing symbol
    /// a planned or removed link ends at.
    #[serde(default)]
    pub nodes: Vec<GraphNode>,
    /// The computed calls between boxes and nodes.
    #[serde(default)]
    pub edges: Vec<GraphEdge>,
    /// Calls that only matched several definitions by name: left out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub ambiguous_calls: u32,
    /// The time budget ran out: callers may be missing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// How long it took.
    #[serde(default)]
    pub elapsed_ms: u64,
    /// Per language, where the links came from (#1264).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<LanguageSource>,
    /// When, Unix milliseconds.
    #[serde(default)]
    pub computed_at: i64,
}

impl ComputedGraph {
    /// The node with `key`.
    pub fn node(&self, key: &str) -> Option<&GraphNode> {
        self.nodes.iter().find(|n| n.key == key)
    }
}

/// A planned or removed link, as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlannedLink {
    /// Unique across the skeleton.
    pub id: String,
    /// Planned or removed.
    pub kind: LinkKind,
    /// The caller.
    pub from: GraphEnd,
    /// The callee.
    pub to: GraphEnd,
    /// A removed link: how the graph knows the call today; absent when it
    /// doesn't ("not on the graph"). Always absent for a planned link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_graph: Option<EdgeConfidence>,
}

/// What a feedback item, a delta entry or a drift item is about. Exactly
/// one shape: `{ box, field? }`, `{ box, step }`, `{ box, part }`,
/// `{ link }` or `{ decision }`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Target {
    /// The box (id).
    #[serde(rename = "box", default, skip_serializing_if = "Option::is_none")]
    pub box_id: Option<String>,
    /// With `box` only: its `note` (the default) or its `signature`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<BoxField>,
    /// A step of the box (id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// A part of the box (id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// A planned or removed link (id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// A decision (id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
}

impl Target {
    /// A box.
    pub fn of_box(id: &str) -> Self {
        Self {
            box_id: Some(id.to_owned()),
            ..Self::default()
        }
    }

    /// A step of a box.
    pub fn of_step(box_id: &str, step: &str) -> Self {
        Self {
            box_id: Some(box_id.to_owned()),
            step: Some(step.to_owned()),
            ..Self::default()
        }
    }

    /// A part of a box.
    pub fn of_part(box_id: &str, part: &str) -> Self {
        Self {
            box_id: Some(box_id.to_owned()),
            part: Some(part.to_owned()),
            ..Self::default()
        }
    }

    /// A link.
    pub fn of_link(id: &str) -> Self {
        Self {
            link: Some(id.to_owned()),
            ..Self::default()
        }
    }

    /// A decision.
    pub fn of_decision(id: &str) -> Self {
        Self {
            decision: Some(id.to_owned()),
            ..Self::default()
        }
    }

    /// The id it names last: the step, part, link or decision, else the
    /// box.
    pub fn id(&self) -> &str {
        self.step
            .as_deref()
            .or(self.part.as_deref())
            .or(self.link.as_deref())
            .or(self.decision.as_deref())
            .or(self.box_id.as_deref())
            .unwrap_or("")
    }

    /// In words: "step `s9`", "box `b2`'s signature".
    pub fn describe(&self) -> String {
        if let Some(s) = &self.step {
            format!("step `{s}`")
        } else if let Some(p) = &self.part {
            format!("part `{p}`")
        } else if let Some(l) = &self.link {
            format!("link `{l}`")
        } else if let Some(d) = &self.decision {
            format!("decision `{d}`")
        } else if let Some(b) = &self.box_id {
            match self.field {
                Some(BoxField::Signature) => format!("box `{b}`'s signature"),
                _ => format!("box `{b}`"),
            }
        } else {
            "the skeleton".to_owned()
        }
    }
}

/// Which words of a box a feedback item is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BoxField {
    /// Its note (the default).
    #[default]
    Note,
    /// Its signature.
    Signature,
}

/// What a feedback item asks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FeedbackAction {
    /// A comment on the target (markdown).
    Comment {
        /// What the user says.
        text: String,
    },
    /// The user's words in place of the target's: a step's text, a part's
    /// `title\nsummary`, a box's note or signature, or a planned link's
    /// new end (a box id, or `path:Name`).
    Edit {
        /// The new words.
        text: String,
    },
    /// The target goes: a step with its branches, a part with its steps,
    /// a box with its links and decisions, a link.
    Remove,
}

impl FeedbackAction {
    /// `comment`, `edit` or `remove`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Comment { .. } => "comment",
            Self::Edit { .. } => "edit",
            Self::Remove => "remove",
        }
    }

    /// Its words, if any.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Comment { text } | Self::Edit { text } => Some(text),
            Self::Remove => None,
        }
    }
}

/// Where a feedback item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FeedbackState {
    /// Written, not sent yet: the user may change or discard it.
    Pending,
    /// Sent back to the agent; its next revision answers it.
    Sent,
    /// Carried into an approval (an edit or removal applied, a comment as
    /// a note).
    Applied,
}

/// One thing the user said about a revision of a map (ADR 0064 §5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FeedbackItem {
    /// Coqo's: `f1`, `f2`, … unique in the skeleton across revisions.
    pub id: String,
    /// What it is about.
    pub target: Target,
    /// Comment, edit or remove.
    pub action: FeedbackAction,
    /// Pending, sent or applied.
    pub state: FeedbackState,
    /// The revision it was written on.
    pub revision: u32,
    /// Written, Unix milliseconds.
    pub created_at: i64,
}

/// The agent's answer to a feedback item, as stored on the next revision.
pub type Response = ResponseDraft;

/// What changed between a revision and the one before, by id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RevisionDelta {
    /// The revision before.
    pub against: u32,
    /// Boxes, parts, steps, links and decisions new in this revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Target>,
    /// Those of the revision before that are gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Target>,
    /// Those whose words, call, signature, members, place (box, part,
    /// parent step), or a decision's question or options, changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<Target>,
}

impl RevisionDelta {
    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

/// What an approval of a map records: the contract the drift check
/// compares the build with (ADR 0064 §6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ApprovedSkeleton {
    /// The revision approved.
    pub revision: u32,
    /// The boxes, with the user's edits applied and removals dropped.
    pub boxes: Vec<MapBox>,
    /// The planned and removed links, the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PlannedLink>,
    /// Every decision, answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<Decision>,
    /// The comments approved with: the agent follows or answers them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<FeedbackItem>,
    /// What the user rewrote, so the agent knows whose words they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited: Vec<Target>,
    /// The graph as the user reviewed it.
    pub graph: ComputedGraph,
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

/// A shape element's file and stub, as stored.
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
    /// The whole file as proposed: an `add`'s content, or the file with
    /// the draft's edits applied (ADR 0054). Absent for `remove`, for a
    /// `move` that does not change the file, and in some revisions stored
    /// before ADR 0054.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stub: Option<String>,
    /// The `text_hash` (ADR 0013) of the existing file (`moved_from` for a
    /// move) as Coqo saw it when proposed (the open buffer, else the disk),
    /// so approving can tell that it changed since; absent for `add`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hash: Option<String>,
}

/// One intent step, as stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FlowStep {
    /// Unique within the skeleton.
    pub id: String,
    /// The intent, one line.
    pub text: String,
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
    /// shape the same file, change and stub; for a flow the same anchored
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
                    && x.stub == y.stub
            }
            (None, None) => true,
            _ => false,
        };
        let same_flow = match (&self.flow, &previous.flow) {
            (Some(x), Some(y)) => {
                same_anchor(&x.anchor, &y.anchor)
                    && x.steps.len() == y.steps.len()
                    && x.steps.iter().zip(&y.steps).all(|(s, t)| {
                        s.id == t.id && s.text == t.text && same_anchor(&s.after, &t.after)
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
    /// The line of the first element's proposed text the question sits on
    /// (ADR 0054); absent: the element's first change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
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
    /// The flow step it is on (id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// The lines it is on, 0-based, `end` inclusive: of the element's stub
    /// (shape) or of its file (flow).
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
    /// The change as a unified diff against the proposal: of the stub
    /// (shape), or of the steps one per line (flow).
    pub diff: String,
}

/// A file approving wrote into the worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct WrittenFile {
    /// The root.
    pub root: RootId,
    /// `/`-separated path relative to the root.
    pub path: String,
    /// What was done to it.
    pub change: ShapeChange,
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
    /// Approved: the files written into the worktree.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub written: Vec<WrittenFile>,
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
            written: Vec::new(),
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
            written: self.outcome.as_ref().map_or(0, |o| o.written.len() as u32),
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
    /// Approved: how many files its approval wrote into the worktree.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub written: u32,
    /// Proposed, Unix milliseconds.
    pub created_at: i64,
    /// When it ended, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<i64>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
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

/// One flow step as the user edited it.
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
    /// The 1-based line of the file as it is now that the step's code goes
    /// after, inside the flow's anchored code. Default: where the step
    /// goes now (an existing step), else where the step before it goes
    /// (for the first, where the proposal's first step goes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_line: Option<u32>,
}

/// Params of [`Edit`]: the user's edit of one element, which replaces
/// their earlier edit of it. `stub` for a shape, `steps` for a flow;
/// neither drops the element's edit (back to the proposal).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct EditSkeletonParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// The element (id).
    pub element: String,
    /// A shape's new stub: the whole file as it will be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stub: Option<String>,
    /// A flow's steps, all of them, in the order the code runs: reworded,
    /// reordered, added or deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<StepEdit>>,
}

/// A file an approval could not write as approved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonConflict {
    /// The root.
    pub root: RootId,
    /// `/`-separated path relative to the root.
    pub path: String,
    /// What is in the way: it changed since the proposal, it is there now
    /// (or gone), or it has unsaved changes in an editor.
    pub reason: String,
}

/// The `data` of [`SKELETON_CONFLICT`](super::codes::SKELETON_CONFLICT).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonConflicts {
    /// Every file in the way.
    pub files: Vec<SkeletonConflict>,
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
/// (`session/set_mode`) and the approved stubs, with the user's edits, are
/// written into the worktree: all of them or none. A file in the way is
/// [`SKELETON_CONFLICT`](super::codes::SKELETON_CONFLICT), and the revision
/// stays under review. Result: the revision, approved.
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

/// `skeletons/edit`: the user edits a stub or a flow's steps in the
/// review. Kept as the revision's draft in the daemon, never written to a
/// file before approval; it marks the element seen. Result: the revision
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
            "elements": [{
                "id": "api",
                "role": "The refund entry point",
                "path": "src/refund.rs",
                "change": "add",
                "content": "/// Refunds part of an order.\npub fn refund(order: OrderId, amount: Money) -> Result<()> {\n    // TODO(skeleton): check the amount, then call the gateway\n    todo!()\n}\n",
            }, {
                "id": "checks",
                "role": "Guard the amount",
                "path": "src/orders.rs",
                "change": "modify",
                "edits": [{
                    "old_text": "    let order = load(id)?;\n",
                    "new_text": "    let order = load(id)?;\n    // TODO(skeleton): reject if amount > remaining refundable\n",
                }],
            }],
            "decisions": [{
                "id": "d1",
                "question": "Allow refunds after 90 days?",
                "options": ["Yes", "No"],
                "element_refs": ["checks"],
                "at": "// TODO(skeleton): reject if amount > remaining refundable",
            }],
        })
    }

    #[test]
    fn draft_round_trips() {
        let v = draft_json();
        let draft: SkeletonDraft = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(draft.elements[0].change, ShapeChange::Add);
        assert!(draft.elements[0].content.is_some());
        assert_eq!(draft.elements[1].edits.len(), 1);
        assert!(draft.decisions[0].at.is_some());
        assert_eq!(serde_json::to_value(&draft).unwrap(), v);
        // Unknown fields are refused, so typos do not pass silently.
        let mut bad = v.clone();
        bad["elements"][0]["movedFrom"] = json!("a.rs");
        assert!(serde_json::from_value::<SkeletonDraft>(bad).is_err());
        // The text form of ADR 0051 is not a draft any more.
        let mut steps = v;
        steps["elements"][0]["kind"] = json!("shape");
        assert!(serde_json::from_value::<SkeletonDraft>(steps).is_err());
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
            elements: vec![
                Element {
                    id: "api".into(),
                    role: "Entry".into(),
                    kind: ElementKind::Shape,
                    shape: Some(Shape {
                        root: RootId(0),
                        path: "src/refund.rs".into(),
                        change: ShapeChange::Modify,
                        moved_from: None,
                        stub: Some("pub fn refund() {}".into()),
                        base_hash: Some("fnv1a64:1".into()),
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
                at: None,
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
            at: None,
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

        // A stub changes, a step only moves down a line with its code
        // (same anchored text): only the shape counts as changed.
        let mut moved = same.clone();
        moved.elements[0].shape.as_mut().unwrap().stub = Some("pub fn refund(x: u32) {}".into());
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
        assert_eq!(
            v["elements"][0]["shape"],
            json!({
                "root": 0, "path": "src/refund.rs", "change": "modify",
                "stub": "pub fn refund() {}", "baseHash": "fnv1a64:1",
            })
        );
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
