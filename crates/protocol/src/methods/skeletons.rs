// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*`: the skeleton an agent proposes before it writes a change,
//! Coqo's plan mode (PLAN §7.11, ADR 0036, ADR 0064).
//!
//! A skeleton is a **map with steps** on Coqo's code graph, with no proposed
//! code (ADR 0064). The agent sends a [`SkeletonDraft`]
//! (`skeleton.schema.json`, [`SCHEMA_JSON`]) with the `propose_skeleton` MCP
//! tool, which sends it as [`Create`]: the existing symbols it changes
//! (`touches`), the new ones (`new`, with a signature), the calls it adds or
//! removes (links), the logic of each box as numbered steps (or parts of at
//! most seven steps), and the decisions at the step where they arise. Coqo
//! computes the callers and callees of the touched symbols itself
//! ([`ComputedGraph`], kept as `proposedGraph` for the drift check) and
//! checks every reference against the symbol index. A draft with problems
//! is refused ([`INVALID_SKELETON`](super::codes::INVALID_SKELETON), every
//! problem in [`SkeletonProblems`]) and nothing is stored.
//!
//! The code form of ADR 0054 (stub files written on approval) and the text
//! form of ADR 0051 are gone. A row stored in them loads as a revision with
//! no boxes, which can be sent back but not approved.
//!
//! # Revisions
//!
//! A session has one skeleton, and every proposal in the session is its
//! next **revision** (1, 2, …), all of them kept. A new proposal
//! supersedes the open one (and an approved one: the agent found the shape
//! wrong); a revision that was sent back stays `changes_requested`. Ids are
//! the agent's and stable across revisions; Coqo computes what changed by
//! id ([`RevisionDelta`]) and carries an answer over when its decision and
//! the step it sits at are unchanged.
//!
//! # Review and approval
//!
//! The user answers decisions ([`Answer`]) and writes [`Feedback`]
//! (comment / edit / remove on a box, part, step or planned link, and
//! comments on a decision), kept in the daemon until [`SendBack`] sends
//! them (the next revision answers each in `responses`) or [`Approve`]
//! takes them along (`withNotes`: edits and removals applied, comments as
//! notes). Approval is gated on open decisions only
//! ([`SKELETON_NOT_REVIEWED`](super::codes::SKELETON_NOT_REVIEWED)); there
//! is no seen state. Approving switches the session out of the provider's
//! read-only mode and **writes nothing**: the outcome carries the
//! [`ApprovedSkeleton`], the contract for the build.
//!
//! # How a proposal ends
//!
//! Approved, sent back (`changes_requested`), superseded by the next
//! revision, or abandoned. The [`SkeletonOutcome`] says which and carries
//! what the user said; the agent hears it with the session's next prompt
//! (`propose_skeleton` returns once the revision is stored, #560). A closed
//! session abandons it. A stopped turn does not: the revision stays under
//! review, and an outcome no tool call waited for reaches the agent with
//! the session's next prompt.
//!
//! # For the UI
//!
//! [`List`] a workspace's skeletons (the latest revision of each), [`Get`]
//! one revision, [`Answer`] decisions and add [`Feedback`], then [`Approve`]
//! or [`SendBack`]; and follow [`Changes`]. After the build, [`Drift`] says
//! how the code compares with the approved revision ([`DriftReport`], ADR
//! 0064 §8); a walkthrough of the session carries the same report as it
//! was when published. Each proposal and each outcome
//! is also a `SessionUpdate::Skeleton` in the session's transcript.
//!
//! **Access:** a session token may [`Create`] and [`Watch`] skeletons of
//! its own workspace and agent session only, and read its latest approved
//! one ([`Approved`]); everything else takes the daemon token.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agents::SessionId;
use super::symbols::{EdgeConfidence, LanguageSource, LinkSource, LinksFrom};
use super::syntax::SymbolKind;
use super::workspace::{RootId, WorkspaceId};
use crate::method::{Method, Topic};

/// The JSON Schema of a [`SkeletonDraft`]: what `propose_skeleton` takes,
/// and the MCP resource [`SCHEMA_URI`]. Generated from these types
/// (`COQO_BLESS=1 cargo test -p coqo-protocol schema`).
pub const SCHEMA_JSON: &str = include_str!("../../../../protocol/schema/skeleton.schema.json");
/// Where agents read [`SCHEMA_JSON`] (an MCP resource of `coqo-editor`).
pub const SCHEMA_URI: &str = "coqo://schemas/skeleton.json";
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
/// Most decisions in one skeleton.
pub const MAX_DECISIONS: usize = 20;
/// Most options a decision offers.
pub const MAX_OPTIONS: usize = 6;
/// Longest title, in characters.
pub const MAX_TITLE: usize = 200;
/// Longest summary or question (markdown), in bytes.
pub const MAX_TEXT: usize = 16 * 1024;
/// Longest one-line text (a note, a step, an option), in characters.
pub const MAX_LINE: usize = 300;
/// Longest id, in characters.
pub const MAX_ID: usize = 32;
/// Longest answer, comment or edit, in bytes.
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

/// A skeleton as a **map with steps** (ADR 0064): the existing symbols the
/// change touches, the new ones it adds, how they call each other, and the
/// logic of each as numbered steps in plain words. No code except
/// signatures (and a new type's members). Coqo computes who calls the
/// touched symbols and what they call from its code graph; give only what
/// the graph cannot know. Ids are `[a-z0-9][a-z0-9-]{0,31}`: box, link
/// and decision ids are unique across the skeleton; part, step and failure
/// ids are unique within their box (every box may have its `s1`). The same
/// thing keeps its id in the next revision. Call the graph tool (`map_symbols`) first, for
/// the symbols you touch. Nothing is written when the user approves it;
/// then build it keeping each box's name, place and signature, and if the
/// code needs another box, signature or call, propose a new revision
/// first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(title = "Coqo skeleton"))]
#[serde(deny_unknown_fields)]
pub struct SkeletonDraft {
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
    pub decisions: Vec<DecisionDraft>,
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
    /// Unique across the skeleton (with link and decision ids): `b1`,
    /// `refund-partial`.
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
    /// Its own name: `refundPartial`. Not the name of a symbol already in
    /// that container (file, class or module): to change that one, use
    /// `touches`.
    #[cfg_attr(test, schemars(length(min = 1)))]
    pub name: String,
    /// What it is.
    pub kind: NewKind,
    /// Accepted here too as the box's `signature` (its place is on the
    /// box); if both are given they must be the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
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
    /// Unique within its box (with its steps and failures).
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
    /// Unique within its box (`s1`, `s2`, … in every box). A step
    /// reworded keeps its id.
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
    /// Unique within its box (with its parts and steps).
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
    /// The caller: always a box of the change (`{ "box": "b1" }`). A
    /// planned link from a box with steps is named by one of its steps
    /// (`call`).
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
pub struct DecisionDraft {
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
    /// Unique within its box.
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
    /// Unique within its box.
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

    /// Every step with the number the user reads (`5`, `6.1`), depth first.
    /// Numbers run through the whole box: a part does not restart them.
    pub fn numbered(&self) -> Vec<(String, &Step)> {
        fn walk<'a>(
            steps: &'a [Step],
            prefix: &str,
            n: &mut u32,
            out: &mut Vec<(String, &'a Step)>,
        ) {
            for s in steps {
                let number = if prefix.is_empty() {
                    *n += 1;
                    n.to_string()
                } else {
                    *n += 1;
                    format!("{prefix}.{n}")
                };
                out.push((number.clone(), s));
                let mut k = 0;
                walk(&s.steps, &number, &mut k, out);
            }
        }
        let mut out = Vec::new();
        let mut n = 0;
        match self {
            Self::Steps(steps) => walk(steps, "", &mut n, &mut out),
            Self::Parts(parts) => {
                for p in parts {
                    walk(&p.steps, "", &mut n, &mut out);
                }
            }
        }
        out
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
    /// Unique within its box.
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
    /// Unique across the skeleton (with link and decision ids).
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
    /// Callers of a touched box left off the map, by box id.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub box_more_callers: std::collections::BTreeMap<String, u32>,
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
    /// A refresh only (`skeletons/refreshGraph`): the touched boxes whose
    /// symbol, and the links whose existing end, are no longer in the code.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<Target>,
}

impl ComputedGraph {
    /// The node with `key`.
    pub fn node(&self, key: &str) -> Option<&GraphNode> {
        self.nodes.iter().find(|n| n.key == key)
    }
}

/// How a graph computed again differs from the one the review shows (ADR
/// 0064 §3, "The graph over time"). Empty: nothing to announce.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct GraphChanges {
    /// Callers added (by key).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub callers_added: u32,
    /// Callers gone.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub callers_gone: u32,
    /// Callees and link ends added.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub callees_added: u32,
    /// Callees and link ends gone.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub callees_gone: u32,
    /// Calls added between boxes and nodes that were there.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub edges_added: u32,
    /// Calls gone between boxes and nodes still there.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub edges_gone: u32,
    /// Likely calls that are certain now.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub confirmed: u32,
    /// Certain calls that are only likely now.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub weakened: u32,
    /// Languages whose language server answers now and didn't, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers_ready: Vec<String>,
    /// Touched boxes and links no longer in the code (the new graph's
    /// `gone`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<Target>,
}

impl GraphChanges {
    /// How `new` differs from `old`: nodes and calls by key, confidences,
    /// languages a server answers for now, and what is gone.
    pub fn between(old: &ComputedGraph, new: &ComputedGraph) -> Self {
        let mut c = Self::default();
        let caller = |n: &GraphNode| n.role == GraphRole::Caller;
        for n in &new.nodes {
            if old.node(&n.key).is_none() {
                if caller(n) {
                    c.callers_added += 1;
                } else {
                    c.callees_added += 1;
                }
            }
        }
        for n in &old.nodes {
            if new.node(&n.key).is_none() {
                if caller(n) {
                    c.callers_gone += 1;
                } else {
                    c.callees_gone += 1;
                }
            }
        }
        let edge = |g: &ComputedGraph, e: &GraphEdge| {
            g.edges
                .iter()
                .find(|x| x.from == e.from && x.to == e.to)
                .map(|x| x.confidence)
        };
        // A call to or from a node added or gone is counted with the node.
        let has = |g: &ComputedGraph, end: &GraphEnd| match end {
            GraphEnd::Box(_) => true,
            GraphEnd::Node(k) => g.node(k).is_some(),
        };
        for e in &new.edges {
            match edge(old, e) {
                None if has(old, &e.from) && has(old, &e.to) => c.edges_added += 1,
                None => {}
                Some(was) if was != e.confidence => {
                    if e.confidence == EdgeConfidence::Certain {
                        c.confirmed += 1;
                    } else {
                        c.weakened += 1;
                    }
                }
                Some(_) => {}
            }
        }
        c.edges_gone = old
            .edges
            .iter()
            .filter(|e| edge(new, e).is_none() && has(new, &e.from) && has(new, &e.to))
            .count() as u32;
        for l in &new.sources {
            let before = old.sources.iter().find(|o| o.language == l.language);
            if l.used == LinksFrom::IndexAndServer
                && before.is_none_or(|o| o.used != LinksFrom::IndexAndServer)
            {
                c.servers_ready.push(l.language.clone());
            }
        }
        c.gone = new.gone.clone();
        c
    }

    /// Nothing changed.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// What changed, in words: "Kotlin's language server answers now · 3
    /// more callers · 1 likely link confirmed · 1 box no longer in the
    /// code".
    pub fn describe(&self) -> String {
        let n = |k: u32, one: &str, many: &str| {
            if k == 1 {
                format!("1 {one}")
            } else {
                format!("{k} {many}")
            }
        };
        let mut out: Vec<String> = self
            .servers_ready
            .iter()
            .map(|l| {
                let mut name = l.clone();
                if let Some(first) = name.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                format!("{name}'s language server answers now")
            })
            .collect();
        let pairs = [
            (self.callers_added, "more caller", "more callers"),
            (self.callers_gone, "caller gone", "callers gone"),
            (self.callees_added, "more callee", "more callees"),
            (self.callees_gone, "callee gone", "callees gone"),
            (self.edges_added, "call added", "calls added"),
            (self.edges_gone, "call gone", "calls gone"),
            (
                self.confirmed,
                "likely link confirmed",
                "likely links confirmed",
            ),
            (
                self.weakened,
                "certain link now likely",
                "certain links now likely",
            ),
        ];
        for (k, one, many) in pairs {
            if k > 0 {
                out.push(n(k, one, many));
            }
        }
        let boxes = self.gone.iter().filter(|t| t.box_id.is_some()).count() as u32;
        let links = self.gone.iter().filter(|t| t.link.is_some()).count() as u32;
        if boxes > 0 {
            out.push(format!(
                "{} no longer in the code",
                n(boxes, "box", "boxes")
            ));
        }
        if links > 0 {
            out.push(format!(
                "{} no longer in the code",
                n(links, "link's end", "links' ends")
            ));
        }
        out.join(" · ")
    }
}

/// Params of [`RefreshGraph`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RefreshGraphParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// A revision under review.
    pub revision: u32,
    /// Store the new graph as the revision's `graph`; without it the graph
    /// is only computed and compared (whether to announce a change).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub apply: bool,
}

/// Result of [`RefreshGraph`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct GraphRefresh {
    /// How the graph computed now differs from the one the review shows.
    pub changes: GraphChanges,
    /// The revision with the new graph stored, when `apply`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skeleton: Option<Box<Skeleton>>,
}

/// A planned or removed link, as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlannedLink {
    /// Unique across the skeleton (with box and decision ids).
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
    /// A step of the box (id; step ids are unique within their box only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// A part of the box (id; unique within the box only).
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

    /// A key unique in a revision: a step or a part with its box (`b1/s2`,
    /// as `skeleton_refs` spell it), else [`id`](Self::id) (box, link and
    /// decision ids are unique across the skeleton), with `#signature` for
    /// a box's signature.
    pub fn key(&self) -> String {
        match (&self.box_id, self.step.as_ref().or(self.part.as_ref())) {
            (Some(b), Some(id)) => format!("{b}/{id}"),
            (Some(b), None) if self.field == Some(BoxField::Signature) => {
                format!("{b}#signature")
            }
            _ => self.id().to_owned(),
        }
    }

    /// In words: "step `b1/s9`", "box `b2`'s signature". A step or a
    /// part is named with its box, as the walkthrough's `skeleton_refs`
    /// spell it.
    pub fn describe(&self) -> String {
        let scoped = |id: &str| match &self.box_id {
            Some(b) => format!("{b}/{id}"),
            None => id.to_owned(),
        };
        if let Some(s) = &self.step {
            format!("step `{}`", scoped(s))
        } else if let Some(p) = &self.part {
            format!("part `{}`", scoped(p))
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

    /// What changed from `previous` to `current` (both maps), by id
    /// (ADR 0064 §3): a box, part, step, link or decision is added when its
    /// id is new, removed when its id is gone, and changed when its words,
    /// call, signature, members, place (part, parent step) or a decision's
    /// question or options changed. A part or step is known by its box and
    /// its id (ids are unique within a box only), so one that moves to
    /// another box is removed and added. An id that names another kind of
    /// thing now is removed and added.
    pub fn between(previous: &Skeleton, current: &Skeleton) -> Self {
        let before = map_items(previous);
        let after = map_items(current);
        let mut delta = Self {
            against: previous.revision,
            ..Self::default()
        };
        for (id, kind, target, content) in &after {
            match before.iter().find(|(i, ..)| i == id) {
                Some((_, k, _, c)) if k == kind => {
                    if c != content {
                        delta.changed.push(target.clone());
                    }
                }
                Some((_, _, t, _)) => {
                    delta.removed.push(t.clone());
                    delta.added.push(target.clone());
                }
                None => delta.added.push(target.clone()),
            }
        }
        for (id, _, target, _) in &before {
            if !after.iter().any(|(i, ..)| i == id) {
                delta.removed.push(target.clone());
            }
        }
        delta
    }
}

/// Every box, part, step, link and decision of a map: its key (a part or
/// step's is `box/id`), kind, target and what counts for
/// [`RevisionDelta::between`].
fn map_items(s: &Skeleton) -> Vec<(String, &'static str, Target, Value)> {
    let mut out = Vec::new();
    for b in &s.boxes {
        out.push((
            b.id.clone(),
            "box",
            Target::of_box(&b.id),
            serde_json::json!({
                "origin": b.origin, "change": b.change, "note": b.note,
                "signature": b.signature, "members": b.members,
                "failures": b.failures, "data": b.data,
            }),
        ));
        for p in b.body.parts() {
            out.push((
                format!("{}/{}", b.id, p.id),
                "part",
                Target::of_part(&b.id, &p.id),
                serde_json::json!({ "box": b.id, "title": p.title, "summary": p.summary }),
            ));
        }
        for (part, at) in b.body.all_steps() {
            out.push((
                format!("{}/{}", b.id, at.step.id),
                "step",
                Target::of_step(&b.id, &at.step.id),
                serde_json::json!({
                    "box": b.id, "part": part.map(|p| &p.id), "parent": at.parent,
                    "text": at.step.text, "call": at.step.call,
                }),
            ));
        }
    }
    for l in &s.links {
        out.push((
            l.id.clone(),
            "link",
            Target::of_link(&l.id),
            serde_json::json!({ "kind": l.kind, "from": l.from, "to": l.to }),
        ));
    }
    for d in &s.decisions {
        out.push((
            d.id.clone(),
            "decision",
            Target::of_decision(&d.id),
            serde_json::json!({
                "question": d.question, "options": d.options, "box": d.box_id, "step": d.step,
            }),
        ));
    }
    out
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

// ---- the drift check (ADR 0064 §8) ------------------------------------------------

/// What a drift item says about the code against the approved map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DriftKind {
    /// A new box has no definition with its container and name in its
    /// file, or a touched box was not changed (or is gone).
    BoxMissing,
    /// A changed symbol is no box: a new symbol, an existing one changed,
    /// a private helper.
    BoxExtra,
    /// A box approved as `remove` still exists.
    BoxNotRemoved,
    /// A box's signature is not the approved one (or today's, for a touched
    /// box whose signature was not to change), whitespace normalised.
    SignatureChanged,
    /// A planned link has no call from its `from` to its `to` in the code.
    LinkMissing,
    /// A box calls a symbol it did not call before and no link planned.
    LinkUnplanned,
    /// A removed link's call is still there.
    LinkNotRemoved,
    /// A file of no box changed outside any definition (or in a language
    /// Coqo does not map).
    ChangeOutside,
}

impl DriftKind {
    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BoxMissing => "box_missing",
            Self::BoxExtra => "box_extra",
            Self::BoxNotRemoved => "box_not_removed",
            Self::SignatureChanged => "signature_changed",
            Self::LinkMissing => "link_missing",
            Self::LinkUnplanned => "link_unplanned",
            Self::LinkNotRemoved => "link_not_removed",
            Self::ChangeOutside => "change_outside",
        }
    }
}

/// How sure the drift check is of an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DriftCertainty {
    /// A fact: the code differs from the approved map.
    Differs,
    /// It may differ: the item rests on a link the index only guessed, on
    /// a call the index may have missed, on a search cut short, or on a
    /// file Coqo does not map. `reason` says which.
    CantConfirm,
}

/// One difference between the code and the approved map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DriftItem {
    /// Stable across checks: a hash of its kind and what it is about (not
    /// of line numbers), so an explanation sticks. `d` and 8 hex digits.
    pub id: String,
    /// What differs.
    pub kind: DriftKind,
    /// A fact, or can't confirm.
    pub certainty: DriftCertainty,
    /// The approved box or link it is about; absent for `box_extra` and
    /// `change_outside`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    /// The real symbol, when there is one (its lines as they are now).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<GraphSymbol>,
    /// The root of `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// Where to look, relative to the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The lines, 0-based, `end` inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<super::editor::LineRange>,
    /// What the map says: a signature, a link's ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the code has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    /// The item in one sentence, for the agent and the user.
    pub text: String,
    /// `cant_confirm` only: why not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The agent's one-line explanation (`drift_notes` of its walkthrough).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
}

impl DriftItem {
    /// The item in a line: its text, why it can't be confirmed, and the
    /// agent's explanation.
    pub fn line(&self) -> String {
        let mut line = self.text.clone();
        if let Some(r) = &self.reason {
            line.push_str(&format!(" Can't confirm: {r}."));
        }
        if let Some(e) = &self.explanation {
            line.push_str(&format!(" Explained: {e}"));
        }
        line
    }
}

/// The agent's one-line explanation of a drift item, in its walkthrough
/// (`drift_notes`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DriftNote {
    /// The drift item's id (`d1a2b3c4d`), from `publish_walkthrough`'s
    /// result.
    pub item: String,
    /// One line: why the code differs from the approved skeleton.
    #[cfg_attr(test, schemars(length(min = 1, max = 300)))]
    pub text: String,
}

/// How a build compares with its approved skeleton (ADR 0064 §8): what
/// differs, what can't be confirmed, and the approved steps no walkthrough
/// step covers. A report, never a gate: nothing is refused or rewritten.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DriftReport {
    /// The skeleton.
    pub skeleton: SkeletonId,
    /// The approved revision compared with.
    pub revision: u32,
    /// The change compared: the walkthrough's scope, else the work tree of
    /// the first box's root against `HEAD`.
    pub scope: super::walkthroughs::WalkthroughScope,
    /// The walkthrough whose steps cover the approved steps and whose
    /// `drift_notes` explain items; absent when the session has published
    /// none since the approval (then `uncovered` is empty: not checked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walkthrough: Option<super::walkthroughs::WalkthroughId>,
    /// When, Unix milliseconds.
    pub computed_at: i64,
    /// What differs, boxes first, then links, then changes outside.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<DriftItem>,
    /// Approved steps (`{ box, step }`) that no walkthrough step covers
    /// with an anchor inside the definition its box became.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncovered: Vec<Target>,
    /// Per language, where the code's links came from (the index, a ready
    /// language server).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<LanguageSource>,
    /// Why it could not be computed (no diff, no index); then there are no
    /// items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

impl DriftReport {
    /// Items that are facts.
    pub fn differs(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.certainty == DriftCertainty::Differs)
            .count()
    }

    /// Items that can't be confirmed.
    pub fn cant_confirm(&self) -> usize {
        self.items.len() - self.differs()
    }

    /// Items the agent explained.
    pub fn explained(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.explanation.is_some())
            .count()
    }

    /// Nothing differs, nothing unconfirmed, every step covered, and it
    /// was computed.
    pub fn is_clean(&self) -> bool {
        self.unavailable.is_none() && self.items.is_empty() && self.uncovered.is_empty()
    }

    /// Its counts, for a list (a walkthrough's summary).
    pub fn counts(&self) -> DriftCounts {
        DriftCounts {
            skeleton: self.skeleton.clone(),
            revision: self.revision,
            differs: self.differs() as u32,
            cant_confirm: self.cant_confirm() as u32,
            explained: self.explained() as u32,
            uncovered: self.uncovered.len() as u32,
            unavailable: self.unavailable.is_some(),
        }
    }
}

/// A drift report in numbers, for the places that list walkthroughs (the
/// session panel's stage line, #1274).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DriftCounts {
    /// The skeleton.
    pub skeleton: SkeletonId,
    /// The approved revision compared with.
    pub revision: u32,
    /// Items that are facts.
    #[serde(default)]
    pub differs: u32,
    /// Items that can't be confirmed.
    #[serde(default)]
    pub cant_confirm: u32,
    /// Items the agent explained.
    #[serde(default)]
    pub explained: u32,
    /// Approved steps no walkthrough step covers.
    #[serde(default)]
    pub uncovered: u32,
    /// The report could not be computed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unavailable: bool,
}

impl DriftCounts {
    /// Items of either certainty.
    pub fn items(&self) -> u32 {
        self.differs + self.cant_confirm
    }
}

/// Params of [`Drift`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DriftParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// An approved revision. Default: the latest approved one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
}

// ---- the skeleton as stored and served --------------------------------------------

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
    /// Unique across the skeleton (with box and link ids).
    pub id: String,
    /// The question (markdown).
    pub question: String,
    /// The choices; empty for a free-text answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// The box it is about (id). Absent only in a row stored by an older
    /// Coqo.
    #[serde(rename = "box", default, skip_serializing_if = "Option::is_none")]
    pub box_id: Option<String>,
    /// The step of that box where it arises (id); absent when it belongs to
    /// the box as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// The user's answer; absent until they give one. Approving waits for
    /// every decision's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<DecisionAnswer>,
}

/// What stands between a revision and its approval: open decisions only
/// (ADR 0064 §6).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ReviewGaps {
    /// Decisions (ids) without an answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unanswered: Vec<String>,
}

impl ReviewGaps {
    /// Nothing left: the revision may be approved.
    pub fn is_empty(&self) -> bool {
        self.unanswered.is_empty()
    }
}

impl std::fmt::Display for ReviewGaps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.unanswered.is_empty() {
            return Ok(());
        }
        write!(
            f,
            "{} decision{} not answered ({})",
            self.unanswered.len(),
            if self.unanswered.len() == 1 { "" } else { "s" },
            self.unanswered.join(", ")
        )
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

/// How a proposal ended, and what the user said: what the agent hears with
/// the session's next prompt. Approving and sending back produce it; the
/// daemon also makes one when a revision is superseded or abandoned. The
/// decisions' answers are on the skeleton itself.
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
    /// Approved: the mode the session goes on in (its ACP mode id), set
    /// with `session/set_mode` before the agent heard of the approval;
    /// absent when the mode was left as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Superseded: the revision that replaced it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<u32>,
    /// The feedback items it ended with: sent back (state `sent`; the next
    /// revision answers each in `responses`), or approved with (state
    /// `applied`: edits and removals applied to
    /// [`approved`](Self::approved), comments its `notes`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feedback: Vec<FeedbackItem>,
    /// Approved: the record the agent builds from and the drift check
    /// compares the build with. Nothing is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Box<ApprovedSkeleton>>,
    /// When, Unix milliseconds.
    pub at: i64,
}

impl SkeletonOutcome {
    /// An outcome with nothing but its verdict, now-ish (`at`).
    pub fn new(verdict: SkeletonVerdict, at: i64) -> Self {
        Self {
            verdict,
            note: None,
            mode: None,
            superseded_by: None,
            feedback: Vec::new(),
            approved: None,
            at,
        }
    }
}

/// One revision of a proposed skeleton: a map with steps (ADR 0064).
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
    /// The intent: the change and its approach (markdown).
    pub summary: String,
    /// The boxes of the change, in the agent's order. Empty only in a row
    /// stored by an older Coqo (the code form), which cannot be approved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boxes: Vec<MapBox>,
    /// The agent's planned and removed links.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PlannedLink>,
    /// Coqo's graph around the touched boxes as computed when the revision
    /// was stored and checked against. It never changes; the drift check
    /// (#1272) works from the approved record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_graph: Option<ComputedGraph>,
    /// A refresh of the graph the user took (`skeletons/refreshGraph`,
    /// #1268); absent: the review shows
    /// [`proposed_graph`](Self::proposed_graph).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<ComputedGraph>,
    /// The user's choices, with their answers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<Decision>,
    /// What the user said about this revision (`skeletons/feedback`),
    /// pending until sent back or approved with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feedback: Vec<FeedbackItem>,
    /// The agent's answers to the feedback the revision before was sent
    /// back with, one per item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub responses: Vec<Response>,
    /// What changed against the revision before, by id; absent for
    /// revision 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<RevisionDelta>,
    /// What the checks noticed without refusing the draft (the tool result
    /// lists them after "Proposed").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Where it is.
    pub state: SkeletonState,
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
    /// What still has to happen before this revision may be approved: every
    /// decision answered, and nothing else (ADR 0064 §6). The daemon
    /// refuses an approval while any is left, and the review keeps Approve
    /// disabled.
    pub fn review_gaps(&self) -> ReviewGaps {
        ReviewGaps {
            unanswered: self
                .decisions
                .iter()
                .filter(|d| d.answer.is_none())
                .map(|d| d.id.clone())
                .collect(),
        }
    }

    /// The graph the review shows: a refresh the user took, else the one
    /// proposed.
    pub fn shown_graph(&self) -> Option<&ComputedGraph> {
        self.graph.as_ref().or(self.proposed_graph.as_ref())
    }

    /// The box with `id`.
    pub fn map_box(&self, id: &str) -> Option<&MapBox> {
        self.boxes.iter().find(|b| b.id == id)
    }

    /// Feedback items not sent yet.
    pub fn pending_feedback(&self) -> impl Iterator<Item = &FeedbackItem> {
        self.feedback
            .iter()
            .filter(|f| f.state == FeedbackState::Pending)
    }

    /// Carry `previous`'s answers over to this, its next revision, and fill
    /// in [`delta`](Self::delta). A decision keeps its answer when it is
    /// unchanged (question, options, box, step) and so is the step it sits
    /// at (the box, for a decision on the box).
    pub fn carry_review(&mut self, previous: &Skeleton) {
        let delta = RevisionDelta::between(previous, self);
        for d in &mut self.decisions {
            let place = match (&d.box_id, &d.step) {
                (Some(b), Some(st)) => Target::of_step(b, st),
                (Some(b), None) => Target::of_box(b),
                _ => Target::default(),
            };
            let place_kept = !delta.changed.contains(&place) && !delta.added.contains(&place);
            d.answer = previous
                .decisions
                .iter()
                .find(|p| {
                    place_kept
                        && p.id == d.id
                        && p.question == d.question
                        && p.options == d.options
                        && p.box_id == d.box_id
                        && p.step == d.step
                })
                .and_then(|p| p.answer.clone());
        }
        self.delta = Some(delta);
    }

    /// This revision in a list.
    pub fn summary(&self) -> SkeletonSummary {
        SkeletonSummary {
            id: self.id.clone(),
            revision: self.revision,
            workspace: self.workspace.clone(),
            session: self.created_by.session.clone(),
            title: self.title.clone(),
            state: self.state,
            boxes: self.boxes.len() as u32,
            steps: self.boxes.iter().map(MapBox::step_count).sum::<usize>() as u32,
            decisions: self.decisions.len() as u32,
            answered: self.decisions.iter().filter(|d| d.answer.is_some()).count() as u32,
            feedback: self.pending_feedback().count() as u32,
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
    /// How many boxes ("4 boxes · 16 steps · 2 decisions").
    #[serde(default)]
    pub boxes: u32,
    /// How many steps, in every box at every level.
    #[serde(default)]
    pub steps: u32,
    /// How many decisions.
    #[serde(default)]
    pub decisions: u32,
    /// How many of them are answered.
    #[serde(default)]
    pub answered: u32,
    /// Feedback items not sent yet ("Send back · n", "Approve · n notes").
    #[serde(default, skip_serializing_if = "is_zero")]
    pub feedback: u32,
    /// How it ended, once it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<SkeletonVerdict>,
    /// Proposed, Unix milliseconds.
    pub created_at: i64,
    /// When it ended, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<i64>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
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
    /// Approve with the feedback items not sent yet ("Approve · 2 notes"):
    /// their edits and removals are applied to the approved record and
    /// their comments go with it as notes. A revision with pending items is
    /// not approved without it, so no item the user did not see counted
    /// goes along.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_notes: bool,
}

/// What [`Feedback`] does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FeedbackOp {
    /// A new item on `target`, saying `action`.
    Add,
    /// A pending item (`item`) says `action` now.
    Update,
    /// A pending item (`item`) goes.
    Discard,
}

/// Params of [`Feedback`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FeedbackParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// Add, update or discard.
    pub op: FeedbackOp,
    /// The item (`f3`), for `update` and `discard`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// What it is about, for `add`: a box (and its `note` or `signature`),
    /// a step or part of a box, a planned or removed link, or a decision
    /// (comments only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    /// What it says, for `add` and `update`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<FeedbackAction>,
}

/// Params of [`Approved`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ApprovedParams {
    /// The session's workspace.
    pub workspace: WorkspaceId,
    /// The agent session.
    pub session: String,
}

/// Result of [`Approved`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ApprovedResult {
    /// The session's latest approved revision (its outcome carries the
    /// approved record); absent when none was approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skeleton: Option<Skeleton>,
}

/// Params of [`SendBack`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SendBackSkeletonParams {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision under review.
    pub revision: u32,
    /// What to change, about the skeleton as a whole (markdown). The
    /// pending feedback items go with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One thing wrong with a draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SkeletonProblem {
    /// Where, as a JSON path into the draft: `boxes[2].steps[0].text`
    /// (empty for the whole draft).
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
    /// Its review state changed: a decision answered, feedback written.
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

/// `skeletons/get`: one revision, as stored. An unknown id or revision is
/// [`UNKNOWN_SKELETON`](super::codes::UNKNOWN_SKELETON).
#[derive(Debug)]
pub enum Get {}
impl Method for Get {
    const NAME: &'static str = "skeletons/get";
    type Params = SkeletonParams;
    type Result = Skeleton;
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
/// while a decision is unanswered. Then, before the agent hears of it, the
/// session leaves the provider's read-only mode (`session/set_mode`).
/// Nothing is written: the outcome carries the [`ApprovedSkeleton`], with
/// the pending feedback applied when `withNotes`.
/// Result: the revision, approved.
#[derive(Debug)]
pub enum Approve {}
impl Method for Approve {
    const NAME: &'static str = "skeletons/approve";
    type Params = ApproveSkeletonParams;
    type Result = Skeleton;
}

/// `skeletons/sendBack`: the user sends a revision back with a note;
/// always allowed. Its pending feedback items are sent (`sent`, in the
/// outcome's `feedback`), and the next revision must answer each in
/// `responses`. Result: the revision.
#[derive(Debug)]
pub enum SendBack {}
impl Method for SendBack {
    const NAME: &'static str = "skeletons/sendBack";
    type Params = SendBackSkeletonParams;
    type Result = Skeleton;
}

/// `skeletons/feedback`: the user comments on, edits or removes a box, part,
/// step or planned link of a map under review, or comments on a decision
/// (ADR 0064 §5); or changes or discards an item not sent yet. Items wait in
/// the daemon until [`SendBack`] or [`Approve`]. An edit of a link's end is
/// checked as the agent's links are. Result: the revision with its items.
#[derive(Debug)]
pub enum Feedback {}
impl Method for Feedback {
    const NAME: &'static str = "skeletons/feedback";
    type Params = FeedbackParams;
    type Result = Skeleton;
}

/// `skeletons/approved`: the session's latest approved skeleton, for the
/// MCP resource [`APPROVED_URI`] (the agent's instructions, kept across a
/// compaction). A session token may read its own.
#[derive(Debug)]
pub enum Approved {}
impl Method for Approved {
    const NAME: &'static str = "skeletons/approved";
    type Params = ApprovedParams;
    type Result = ApprovedResult;
}

/// `skeletons/refreshGraph`: compute a revision's graph again against the
/// index (and a ready language server) as it is now, and say how it
/// differs from the one shown; with `apply`, store it as `graph`
/// (`proposedGraph` stays as proposed). ADR 0064 §3.
#[derive(Debug)]
pub enum RefreshGraph {}
impl Method for RefreshGraph {
    const NAME: &'static str = "skeletons/refreshGraph";
    type Params = RefreshGraphParams;
    type Result = GraphRefresh;
}

/// `skeletons/drift`: how the code compares with an approved revision
/// (ADR 0064 §8), computed now: against the session's latest walkthrough
/// since the approval (its scope, its steps' `skeleton_refs`, its
/// `drift_notes`), else the work tree of the first box's root against
/// `HEAD`. A report, never a gate. An unknown skeleton is
/// [`UNKNOWN_SKELETON`](super::codes::UNKNOWN_SKELETON); a skeleton with no
/// approved revision (or a `revision` that was not approved) is invalid
/// params.
#[derive(Debug)]
pub enum Drift {}
impl Method for Drift {
    const NAME: &'static str = "skeletons/drift";
    type Params = DriftParams;
    type Result = DriftReport;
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

    #[test]
    fn graph_changes_name_a_ready_server_confirmed_links_and_what_is_gone() {
        let c = GraphChanges {
            callers_added: 3,
            confirmed: 1,
            servers_ready: vec!["kotlin".into()],
            gone: vec![
                Target::of_box("b1"),
                Target::of_link("l1"),
                Target::of_link("l2"),
            ],
            ..GraphChanges::default()
        };
        assert_eq!(
            c.describe(),
            "Kotlin's language server answers now · 3 more callers · 1 likely link confirmed · 1 box no longer in the code · 2 links' ends no longer in the code"
        );
        assert!(GraphChanges::default().is_empty());
        assert!(
            GraphChanges::between(&ComputedGraph::default(), &ComputedGraph::default()).is_empty()
        );
    }

    fn draft_json() -> Value {
        json!({
            "title": "Partial refunds",
            "summary": "Refunds may be partial, never above what was paid.",
            "boxes": [{
                "id": "b1",
                "touches": { "path": "src/refund.rs", "name": "RefundService.refund" },
                "note": "Takes an amount",
                "signature": "fn refund(&self, amount: u64) -> Result<()>",
                "steps": [
                    { "id": "s1", "text": "Check the amount", "steps": [
                        { "id": "s2", "text": "Reject above what was paid" },
                    ]},
                    { "id": "s3", "text": "Pay it back", "call": "l1" },
                    { "id": "s4", "text": "Log it", "call": { "symbol": { "path": "src/log.rs", "name": "log" } } },
                ],
                "failures": [{ "id": "f1", "when": "the PSP times out", "then": "nothing changes", "step": "s3" }],
            }, {
                "id": "b2",
                "new": { "path": "src/psp.rs", "name": "partial", "kind": "function" },
                "note": "The PSP call",
                "signature": "fn partial(amount: u64) -> Result<()>",
            }],
            "links": [{ "id": "l1", "kind": "planned", "from": { "box": "b1" }, "to": { "box": "b2" } }],
            "decisions": [{ "id": "d1", "question": "Allow after 90 days?", "options": ["Yes", "No"], "box": "b1", "step": "s1" }],
            "responses": [{ "feedback": "f3", "outcome": "done_differently", "note": "Split it" }],
        })
    }

    #[test]
    fn the_draft_round_trips_and_refuses_unknown_fields() {
        let v = draft_json();
        let draft: SkeletonDraft = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(draft.boxes.len(), 2);
        assert!(
            matches!(draft.boxes[0].steps[1].call, Some(CallRefDraft::Link(ref l)) if l == "l1")
        );
        assert!(matches!(
            draft.boxes[0].steps[2].call,
            Some(CallRefDraft::Symbol { .. })
        ));
        assert!(matches!(draft.links[0].from, EndDraft::Box { ref id } if id == "b1"));
        assert_eq!(draft.decisions[0].box_id, "b1");
        assert_eq!(serde_json::to_value(&draft).unwrap(), v);
        let mut bad = v;
        bad["boxes"][0]["content"] = json!("fn x() {}");
        assert!(serde_json::from_value::<SkeletonDraft>(bad).is_err());
    }

    fn symbol(name: &str, line: u32) -> GraphSymbol {
        GraphSymbol {
            root: RootId(0),
            path: "src/refund.rs".into(),
            name: name.into(),
            container: vec!["RefundService".into()],
            kind: Some(SymbolKind::Method),
            language: "rust".into(),
            start_line: line,
            end_line: line + 9,
            signature: Some("fn refund(&self)".into()),
        }
    }

    fn step(id: &str, text: &str, steps: Vec<Step>) -> Step {
        Step {
            id: id.into(),
            text: text.into(),
            call: None,
            steps,
        }
    }

    pub(super) fn skeleton() -> Skeleton {
        Skeleton {
            id: SkeletonId("partial-refunds-3f2a9c1b".into()),
            revision: 1,
            workspace: WorkspaceId("ws-1".into()),
            title: "Partial refunds".into(),
            summary: "s".into(),
            boxes: vec![MapBox {
                id: "b1".into(),
                origin: BoxOrigin::Existing {
                    symbol: symbol("refund", 41),
                },
                change: BoxChange::Modify,
                note: "Takes an amount".into(),
                signature: None,
                members: vec![],
                body: Body::Steps(vec![
                    step("s1", "Check the amount", vec![step("s2", "Reject", vec![])]),
                    Step {
                        call: Some(StepCall::Link("l1".into())),
                        ..step("s3", "Pay it back", vec![])
                    },
                ]),
                failures: vec![],
                data: None,
                unchecked: None,
            }],
            links: vec![PlannedLink {
                id: "l1".into(),
                kind: LinkKind::Planned,
                from: GraphEnd::Box("b1".into()),
                to: GraphEnd::Node("0:src/psp.rs:Psp.pay:3".into()),
                on_graph: None,
            }],
            proposed_graph: Some(ComputedGraph::default()),
            graph: None,
            decisions: vec![Decision {
                id: "d1".into(),
                question: "q".into(),
                options: vec!["Yes".into(), "No".into()],
                box_id: Some("b1".into()),
                step: Some("s1".into()),
                answer: None,
            }],
            feedback: vec![],
            responses: vec![],
            delta: None,
            warnings: vec![],
            state: SkeletonState::Proposed,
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
    fn steps_are_numbered_through_the_box_and_its_branches() {
        let s = skeleton();
        let numbers: Vec<(String, &str)> = s.boxes[0]
            .body
            .numbered()
            .into_iter()
            .map(|(n, st)| (n, st.id.as_str()))
            .collect();
        assert_eq!(
            numbers,
            [("1".into(), "s1"), ("1.1".into(), "s2"), ("2".into(), "s3")]
        );
        // A part does not restart them.
        let parts = Body::Parts(vec![
            Part {
                id: "p1".into(),
                title: "Check".into(),
                summary: "x".into(),
                steps: vec![step("a", "A", vec![]), step("b", "B", vec![])],
            },
            Part {
                id: "p2".into(),
                title: "Pay".into(),
                summary: "y".into(),
                steps: vec![step("c", "C", vec![step("d", "D", vec![])])],
            },
        ]);
        let numbers: Vec<String> = parts.numbered().into_iter().map(|(n, _)| n).collect();
        assert_eq!(numbers, ["1", "2", "3", "3.1"]);
    }

    #[test]
    fn approval_waits_for_open_decisions_only() {
        let mut s = skeleton();
        assert_eq!(s.review_gaps().to_string(), "1 decision not answered (d1)");
        s.decisions[0].answer = Some(DecisionAnswer {
            option: Some("No".into()),
            text: None,
            at: 9,
        });
        assert!(s.review_gaps().is_empty());
        let sum = s.summary();
        assert_eq!(
            (sum.boxes, sum.steps, sum.decisions, sum.answered),
            (1, 3, 1, 1)
        );
    }

    #[test]
    fn the_delta_is_computed_by_id() {
        let prev = skeleton();
        let mut next = prev.clone();
        next.revision = 2;
        // s2 reworded, s3 removed, s4 added, the link's end moved, a new
        // decision.
        let Body::Steps(steps) = &mut next.boxes[0].body else {
            unreachable!()
        };
        steps[0].steps[0].text = "Reject above what was paid".into();
        steps.pop();
        steps.push(step("s4", "Pay it back in part", vec![]));
        next.links[0].to = GraphEnd::Node("0:src/psp.rs:Psp.partial:9".into());
        next.decisions.push(Decision {
            id: "d2".into(),
            ..next.decisions[0].clone()
        });
        let d = RevisionDelta::between(&prev, &next);
        assert_eq!(d.against, 1);
        assert_eq!(
            d.added,
            [Target::of_step("b1", "s4"), Target::of_decision("d2")]
        );
        assert_eq!(d.removed, [Target::of_step("b1", "s3")]);
        assert_eq!(
            d.changed,
            [Target::of_step("b1", "s2"), Target::of_link("l1")]
        );
        // Nothing changed: an empty delta.
        assert!(RevisionDelta::between(&prev, &prev).is_empty());
        // A step moved into another parent counts as changed (its place).
        let mut moved = prev.clone();
        let Body::Steps(steps) = &mut moved.boxes[0].body else {
            unreachable!()
        };
        let s2 = steps[0].steps.remove(0);
        steps.push(s2);
        assert_eq!(
            RevisionDelta::between(&prev, &moved).changed,
            [Target::of_step("b1", "s2")]
        );
    }

    /// `prev` with a second box whose steps reuse b1's ids (`s1`, `s2`, `s3`)
    /// and a decision at its `s1`.
    fn two_boxes_with_the_same_step_ids() -> Skeleton {
        let mut s = skeleton();
        let mut b2 = s.boxes[0].clone();
        b2.id = "b2".into();
        b2.origin = BoxOrigin::Existing {
            symbol: symbol("partial", 80),
        };
        b2.body = Body::Steps(vec![
            step(
                "s1",
                "Load the payment",
                vec![step("s2", "Lock it", vec![])],
            ),
            step("s3", "Save it", vec![]),
        ]);
        s.boxes.push(b2);
        s.decisions.push(Decision {
            id: "d2".into(),
            box_id: Some("b2".into()),
            step: Some("s1".into()),
            ..s.decisions[0].clone()
        });
        s
    }

    #[test]
    fn steps_with_the_same_id_in_two_boxes_stay_distinct_in_the_delta() {
        let mut prev = two_boxes_with_the_same_step_ids();
        for d in &mut prev.decisions {
            d.answer = Some(DecisionAnswer {
                option: Some("No".into()),
                text: None,
                at: 7,
            });
        }
        let mut next = prev.clone();
        next.revision = 2;
        for d in &mut next.decisions {
            d.answer = None;
        }
        // b2's s1 reworded, b2's s3 removed; b1's steps of the same ids
        // stay as they were.
        let Body::Steps(steps) = &mut next.boxes[1].body else {
            unreachable!()
        };
        steps[0].text = "Load the payment and its refunds".into();
        steps.pop();
        let d = RevisionDelta::between(&prev, &next);
        assert_eq!(d.changed, [Target::of_step("b2", "s1")]);
        assert_eq!(d.removed, [Target::of_step("b2", "s3")]);
        assert!(d.added.is_empty(), "{d:?}");
        // b1's s1 is unchanged, so its decision keeps its answer; b2's s1
        // changed, so its decision is open again.
        next.carry_review(&prev);
        assert!(next.decisions[0].answer.is_some());
        assert!(next.decisions[1].answer.is_none());
        // A step that moves to another box is removed there and added here.
        let mut moved = prev.clone();
        let Body::Steps(steps) = &mut moved.boxes[0].body else {
            unreachable!()
        };
        let s3 = steps.pop().unwrap();
        let Body::Steps(other) = &mut moved.boxes[1].body else {
            unreachable!()
        };
        other.push(Step {
            id: "s9".into(),
            ..s3
        });
        let d = RevisionDelta::between(&prev, &moved);
        assert_eq!(d.removed, [Target::of_step("b1", "s3")]);
        assert_eq!(d.added, [Target::of_step("b2", "s9")]);
    }

    #[test]
    fn a_step_or_part_is_keyed_and_described_with_its_box() {
        assert_eq!(Target::of_step("b1", "s2").key(), "b1/s2");
        assert_eq!(Target::of_part("b1", "p1").key(), "b1/p1");
        assert_eq!(Target::of_box("b1").key(), "b1");
        assert_eq!(
            Target {
                field: Some(BoxField::Signature),
                ..Target::of_box("b1")
            }
            .key(),
            "b1#signature"
        );
        assert_eq!(Target::of_link("l1").key(), "l1");
        assert_ne!(
            Target::of_step("b1", "s2").key(),
            Target::of_step("b2", "s2").key()
        );
        assert_eq!(Target::of_step("b2", "s2").describe(), "step `b2/s2`");
        assert_eq!(Target::of_part("b2", "p1").describe(), "part `b2/p1`");
    }

    #[test]
    fn answers_carry_over_when_the_decision_and_its_step_are_unchanged() {
        let mut prev = skeleton();
        prev.decisions[0].answer = Some(DecisionAnswer {
            option: Some("No".into()),
            text: None,
            at: 7,
        });
        let fresh = |s: &Skeleton| {
            let mut s = s.clone();
            s.revision = 2;
            for d in &mut s.decisions {
                d.answer = None;
            }
            s
        };
        let mut same = fresh(&prev);
        same.carry_review(&prev);
        assert!(same.decisions[0].answer.is_some());
        assert!(same.delta.as_ref().unwrap().is_empty());

        // Its step reworded: asked again.
        let mut reworded = fresh(&prev);
        let Body::Steps(steps) = &mut reworded.boxes[0].body else {
            unreachable!()
        };
        steps[0].text = "Check the amount first".into();
        reworded.carry_review(&prev);
        assert!(reworded.decisions[0].answer.is_none());

        // Another step changed: kept.
        let mut other = fresh(&prev);
        let Body::Steps(steps) = &mut other.boxes[0].body else {
            unreachable!()
        };
        steps[1].text = "Pay back".into();
        other.carry_review(&prev);
        assert!(other.decisions[0].answer.is_some());

        // Its options changed: asked again.
        let mut options = fresh(&prev);
        options.decisions[0].options.push("Ask".into());
        options.carry_review(&prev);
        assert!(options.decisions[0].answer.is_none());
    }

    #[test]
    fn the_stored_wire_shape() {
        let s = skeleton();
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(
            v["boxes"][0]["origin"]["existing"]["symbol"]["startLine"],
            41
        );
        assert_eq!(v["boxes"][0]["change"], "modify");
        assert_eq!(
            v["boxes"][0]["body"]["steps"][1]["call"],
            json!({ "link": "l1" })
        );
        assert_eq!(v["links"][0]["from"], json!({ "box": "b1" }));
        assert_eq!(
            v["links"][0]["to"],
            json!({ "node": "0:src/psp.rs:Psp.pay:3" })
        );
        assert_eq!(v["decisions"][0]["box"], "b1");
        assert_eq!(v["decisions"][0]["step"], "s1");
        assert!(v["proposedGraph"].is_object());
        assert!(v.get("elements").is_none());
        assert_eq!(serde_json::from_value::<Skeleton>(v).unwrap(), s);
        assert_eq!(
            symbol("refund", 41).key(),
            "0:src/refund.rs:RefundService.refund:41"
        );
        let item = FeedbackItem {
            id: "f1".into(),
            target: Target::of_step("b1", "s2"),
            action: FeedbackAction::Edit {
                text: "Refuse it".into(),
            },
            state: FeedbackState::Pending,
            revision: 1,
            created_at: 3,
        };
        assert_eq!(
            serde_json::to_value(&item).unwrap(),
            json!({
                "id": "f1", "target": { "box": "b1", "step": "s2" },
                "action": { "kind": "edit", "text": "Refuse it" },
                "state": "pending", "revision": 1, "createdAt": 3,
            })
        );
    }

    #[test]
    fn a_row_of_the_old_code_form_loads_without_boxes() {
        // As ADR 0054's Coqo stored it: elements, a seen review, decisions
        // on elements, an outcome with files written.
        let v = json!({
            "id": "old-1", "revision": 1, "workspace": "ws-1", "title": "Old", "summary": "s",
            "elements": [{ "id": "api", "role": "x", "kind": "shape",
                "shape": { "root": 0, "path": "a.rs", "change": "add", "stub": "fn a() {}" } }],
            "decisions": [{ "id": "d1", "question": "q", "elementRefs": ["api"], "at": "fn a" }],
            "state": "approved",
            "review": { "seen": ["api"] },
            "outcome": { "verdict": "approved", "written": [{ "root": 0, "path": "a.rs", "change": "add" }],
                "edits": [], "comments": [], "at": 9 },
            "createdBy": { "session": "s-1", "agent": "claude-code" },
            "createdAt": 1,
        });
        let s: Skeleton = serde_json::from_value(v).unwrap();
        assert!(s.boxes.is_empty());
        assert_eq!(s.decisions[0].box_id, None);
        assert_eq!(s.outcome.unwrap().verdict, SkeletonVerdict::Approved);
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
        assert_eq!(
            serde_json::to_value(SkeletonOutcome::new(SkeletonVerdict::ChangesRequested, 7))
                .unwrap(),
            json!({ "verdict": "changes_requested", "at": 7 })
        );
    }

    #[test]
    fn the_committed_schema_parses() {
        let schema: Value = serde_json::from_str(SCHEMA_JSON).unwrap();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["boxes"].is_object());
    }
}
