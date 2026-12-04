// SPDX-License-Identifier: Apache-2.0

//! The skeleton review (PLAN §7.11, issue #278, ADR 0035, ADR 0036, design
//! board 9).
//!
//! An agent proposes a skeleton before it writes a change
//! (`propose_skeleton`, #274): shape elements (files the change adds,
//! removes or moves), flow elements (anchored in the existing code the
//! change goes into) and the decisions that are the user's. A skeleton is
//! text only (ADR 0051, #753): every element is steps, a line of text each
//! with an optional longer `detail`, and no code. Approving writes nothing;
//! the agent builds from the approved steps. The review is where approval
//! comes to mean understanding (principle 9):
//!
//! - **The `skeleton` tab** ([`review::SkeletonReview`]): the header (title,
//!   revision, counts, "plan mode · read-only", "n of m decisions · n of k
//!   seen", and from r2 the "r2 vs r1" / "r2 alone" control), the 300 px
//!   outline (files, then elements with their change tag, role and seen
//!   mark, steps under their element, decision marks, then the decision
//!   cards), the shown file, and the footer with **Next unseen**, **Send
//!   back** and **Approve and build**.
//! - **The files** come from [`source`]: a flow's file is the worktree file,
//!   read with `fs/read`, and its steps are ghost rows at their `after`
//!   anchors, between its lines; a shape's file has no lines, so its steps
//!   are all of it ([`model`]). Each file shows in a read-only code editor,
//!   the rows as its text ([`doc`], #610), so steps, decisions and comments
//!   are markers with the in-code card, as in file tabs. A step's card
//!   shows its detail: the step's line stays one line, and the longer
//!   explanation opens under it.
//! - **Seen** (ADR 0035): an element is seen once every one of its steps
//!   has been on screen with the tab focused, for about a second each, in
//!   any order and across visits, or when the user ticks it in the outline
//!   (#752), or presses **Next unseen** on it. Opening it from the outline
//!   only navigates. Commenting on a step counts for that step. The review reports it with
//!   `skeletons/markSeen`.
//! - **Decisions** are the board-2 card at their element (the editor's
//!   in-code card, #610), marked "Needed to approve"; an option or the
//!   user's own words go to `skeletons/answer`. The first unanswered one is
//!   open when a revision opens (board 9), and **Done** on an answered one
//!   opens the next, so the agent's questions show without a click in the
//!   outline (#561). An open decision outlines every line it is about.
//! - **The agent's questions pinned to code** (`ask_question`) of the
//!   proposing session show in the review too (#561): a marker on every
//!   line of their range when the file is in the review, with the file
//!   tab's question card, a count in the header and a card each in the
//!   outline.
//! - **Review comments** on steps and on a flow's code lines stay pending
//!   in the tab (a marker each, the card on a click) and go back with
//!   **Send back**.
//! - **Approve** is disabled with the reason beside it until every decision
//!   is answered and every element seen. The daemon checks the same gate
//!   (`SKELETON_NOT_REVIEWED`), and its refusal is shown if it ever comes.
//! - **A large skeleton** (over [`SPLIT_STEPS`] steps or [`SPLIT_FILES`]
//!   files) gets a banner with its size and a suggestion to send it back to
//!   be split. It never blocks Approve.
//! - **Editing** (#279): a step is reworded, deleted, moved up or down, or
//!   added (after any line of a flow's code). Each change is a
//!   `skeletons/edit`: the daemon keeps the draft (ADR 0035 Q6), marks the
//!   element seen and lists it in `review.edited`, which the outline, the
//!   file and the footer show as "edited by you". **Revert to proposal**
//!   drops an element's edit. Approve and Send back carry the draft as the
//!   outcome's `edits`. Answers stay.
//!
//! [`OpenSkeletonReview`] opens the review: the skeleton alert and the
//! chat's skeleton card (#282) dispatch it.

pub mod doc;
pub mod model;
pub mod review;
pub mod source;

use coqo_protocol::methods::skeletons::{Element, ElementKind, ShapeChange, Skeleton, SkeletonId};
use coqo_ui::{
    dock::{AnyTab, Dock, register_tab_kind},
    gpui::{Action, App, AppContext as _, Entity, Window},
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

/// Open the review of skeleton `id`, at its latest revision.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = skeleton, no_json)]
pub struct OpenSkeletonReview {
    pub id: String,
}

/// Open the chat of session `session` (the decision popover's "Open in
/// chat").
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = skeleton, no_json)]
pub struct OpenSkeletonChat {
    pub session: String,
}

/// Add a flow step after the line with the cursor (the review's code
/// editor's right-click menu).
#[derive(Clone, Debug, PartialEq, Eq, Default, Action)]
#[action(namespace = skeleton, no_json)]
pub struct AddStepAfterLine;

/// Steps above which the review suggests a split.
pub const SPLIT_STEPS: usize = 40;
/// Files above which the review suggests a split.
pub const SPLIT_FILES: usize = 8;

/// The note "Suggest a split" puts in the send-back field.
pub const SPLIT_NOTE: &str = "This skeleton is too large to review well. Please split it into smaller skeletons, each one reviewable on its own, and propose the first.";

/// Register the `skeleton` tab kind.
pub fn init(cx: &mut App) {
    register_tab_kind(cx, review::KIND, |state, window, cx| {
        review::restore(state, window, cx)
    });
}

/// Open (or show) the review of skeleton `id` in `dock`.
pub fn open(
    dock: &Entity<Dock>,
    id: SkeletonId,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<review::SkeletonReview>> {
    let key = review::key(&id);
    let open = dock.read(cx).find_tab(review::KIND, &key, cx);
    match open {
        Some(tab) => {
            dock.update(cx, |dock, cx| dock.activate_tab(tab, window, cx));
            dock.read(cx)
                .tab(tab)
                .and_then(AnyTab::downcast::<review::SkeletonReview>)
        }
        None => {
            let tab = cx.new(|cx| review::SkeletonReview::new(id, window, cx));
            dock.update(cx, |dock, cx| {
                dock.open_tab(AnyTab::new(tab.clone()), window, cx)
            });
            Some(tab)
        }
    }
}

/// Handle [`OpenSkeletonReview`] in the window's dock.
pub fn open_action(
    dock: &Entity<Dock>,
    action: &OpenSkeletonReview,
    window: &mut Window,
    cx: &mut App,
) {
    open(dock, SkeletonId(action.id.clone()), window, cx);
}

// ---- labels -----------------------------------------------------------------

/// The change tag of a shape: `NEW`, `CHANGED`, `REMOVED`, `MOVED`.
pub fn change_tag(change: ShapeChange) -> &'static str {
    match change {
        ShapeChange::Add => "NEW",
        ShapeChange::Modify => "CHANGED",
        ShapeChange::Remove => "REMOVED",
        ShapeChange::Move => "MOVED",
    }
}

/// Who proposed `s`: "Claude" for Claude Code, else "the agent".
pub fn agent_name(s: &Skeleton) -> &'static str {
    match s.created_by.agent.as_str() {
        "claude-code" | "claude" => "Claude",
        _ => "the agent",
    }
}

/// "1 file", "5 files"; "1 decision", "3 decisions"; ….
pub fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// The flow steps of `s`, all elements together.
pub fn step_count(s: &Skeleton) -> usize {
    s.elements
        .iter()
        .map(|e| {
            e.flow.as_ref().map_or(0, |f| f.steps.len())
                + e.shape.as_ref().map_or(0, |sh| sh.steps.len())
        })
        .sum()
}

/// Whether element `id` of `s` is seen (as the daemon has it).
pub fn is_seen(s: &Skeleton, id: &str) -> bool {
    s.review.seen.iter().any(|e| e == id)
}

/// Whether element `id` of `s` changed since the revision before.
pub fn is_changed(s: &Skeleton, id: &str) -> bool {
    s.revision > 1 && s.review.changed.iter().any(|e| e == id)
}

/// The file name of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folder of a path, with a trailing `/` (`""` at the top).
pub fn folder(path: &str) -> &str {
    match path.rfind('/') {
        Some(ix) => &path[..=ix],
        None => "",
    }
}

/// What the outline calls element `e`: its symbol and glyph (`ƒ` function,
/// `C` class or type, `E` enum or constant, `T` tests).
///
/// A flow is named by the symbol its anchor is in (or its anchored code's
/// first line); a shape by its role, as its file's row above it names the
/// file (`T` for a test file, `·` otherwise).
pub fn element_label(e: &Element) -> (String, &'static str) {
    match e.kind {
        ElementKind::Flow => {
            let label = e
                .flow
                .as_ref()
                .and_then(|f| {
                    let a = &f.anchor.anchor;
                    a.symbol
                        .as_ref()
                        .and_then(|s| s.path.last().cloned())
                        .map(|s| format!("{s}(…)"))
                        .or_else(|| {
                            a.text
                                .lines()
                                .map(str::trim)
                                .find(|l| !l.is_empty())
                                .map(str::to_owned)
                        })
                })
                .unwrap_or_else(|| e.id.clone());
            (label, "ƒ")
        }
        ElementKind::Shape => {
            let test = e.shape.as_ref().is_some_and(|sh| is_test_path(&sh.path));
            let role = e.role.trim();
            let label = if role.is_empty() {
                e.id.clone()
            } else {
                role.to_owned()
            };
            (label, if test { "T" } else { "·" })
        }
    }
}

fn is_test_path(path: &str) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    path.split('/').any(|p| p == "tests" || p == "test")
        || name.contains("test")
        || name.contains("spec.")
}

#[cfg(test)]
mod tests;
