// SPDX-License-Identifier: Apache-2.0

//! The skeleton review (PLAN §7.11, ADR 0035, ADR 0036, ADR 0054, design
//! board 9).
//!
//! An agent proposes a skeleton before it writes a change
//! (`propose_skeleton`): the code of the change with real declarations,
//! `TODO(skeleton):` pseudo-code blocks and not-implemented placeholders for
//! bodies, one element per file, and the decisions that are the user's
//! (ADR 0054). The review is where approval comes to mean understanding
//! (principle 9):
//!
//! - **The `skeleton` tab** ([`review::SkeletonReview`]): the header (title,
//!   revision, plan mode, the agent's open questions, and from r2 the "r2 vs
//!   r1" / "r2 vs working tree" control), a side panel (the intent, the
//!   decisions, the questions, and an older revision's text steps), the
//!   code in the shared diff view, and the footer with **Next unseen**,
//!   **Send back** and **Approve and build**.
//! - **The code** is the review surface of board 4 ([`crate::diff::DiffView`],
//!   ADR 0021) over a [`source::SkeletonDiffSource`]: each file as it is in
//!   the worktree (or as r1 proposed it) against the proposal with the
//!   user's draft applied. Its file list is the outline, and its "viewed"
//!   tick is the seen mark ([`review::overlay`] draws the rest).
//! - **Seen** (ADR 0035 Decision 9, ADR 0054): an element is seen once every
//!   changed line of its file has been on screen with the tab focused, for
//!   about a second each, in any order and across visits, or by the tick.
//!   A removed or only moved file is seen by its header. Commenting on lines
//!   counts them. The review reports it with `skeletons/markSeen`.
//! - **Decisions** are the board-2 card under their `at` line (or the
//!   element's first change), "Needed to approve"; an option or the user's
//!   own words go to `skeletons/answer`. The first unanswered one is open
//!   when a revision opens, and **Done** opens the next.
//! - **Review comments** go on any lines of the proposed text and stay
//!   pending in the tab until **Send back**.
//! - **Editing is editing the code:** a file's **Edit** puts its proposed
//!   text in a code editor; **Save** is one `skeletons/edit`, the daemon
//!   keeps the draft and marks the element seen. **Revert to proposal**
//!   drops it.
//! - **Approve** is disabled with the reason beside it until every decision
//!   is answered and every element seen. The daemon checks the same gate
//!   (`SKELETON_NOT_REVIEWED`). A revision in the text form of an older
//!   Coqo can only be sent back.
//! - **A large skeleton** (over [`SPLIT_LINES`] changed lines or
//!   [`SPLIT_FILES`] files) gets a banner with its size and a suggestion to
//!   send it back to be split. It never blocks Approve.
//!
//! [`OpenSkeletonReview`] opens the review: the skeleton alert and the
//! chat's skeleton card dispatch it.

pub mod model;
pub mod review;
pub mod source;

use coqo_protocol::methods::skeletons::{Element, ElementKind, Shape, Skeleton, SkeletonId};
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

/// Changed lines above which the review suggests a split (ADR 0054).
pub const SPLIT_LINES: u32 = 400;
/// Files above which the review suggests a split.
pub const SPLIT_FILES: usize = 8;

/// The note "Suggest a split" puts in the send-back field.
pub const SPLIT_NOTE: &str = "This skeleton is too large to review well. Please split it into smaller skeletons, each one reviewable on its own, and propose the first.";

/// The skeleton actions every workbench window handles.
fn window_actions(
    el: coqo_ui::gpui::Stateful<coqo_ui::gpui::Div>,
    cx: &mut coqo_ui::gpui::Context<crate::shell::Shell>,
) -> coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
    use coqo_ui::gpui::InteractiveElement as _;
    el.on_action(
        cx.listener(|shell, action: &OpenSkeletonReview, window, cx| {
            open_action(shell.dock(), action, window, cx)
        }),
    )
    .on_action(cx.listener(|shell, action: &OpenSkeletonChat, window, cx| {
        let session = coqo_protocol::methods::agents::SessionId(action.session.clone());
        crate::chat::open_session(shell.dock().downgrade(), session, window, cx)
    }))
}

/// Register the `skeleton` tab kind.
pub fn init(cx: &mut App) {
    crate::shell::window_actions::register(cx, "skeleton", window_actions);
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

/// The flow steps of `s`, all elements together: only a revision in the
/// text form of an older Coqo has any.
pub fn step_count(s: &Skeleton) -> usize {
    s.elements
        .iter()
        .filter_map(|e| e.flow.as_ref())
        .map(|f| f.steps.len())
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

/// What the review calls element `e`: its symbol and glyph (`ƒ` function,
/// `C` class or type, `E` enum or constant, `T` tests).
///
/// A file is named by the first declaration its proposed text has, else
/// its id; an older revision's flow by the symbol its anchor is in (or its
/// anchored code's first line).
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
            let shape = e.shape.as_ref();
            if shape.is_some_and(|s| is_test_path(&s.path)) {
                let label = shape
                    .and_then(first_declaration)
                    .map_or_else(|| e.id.clone(), |(name, _)| name);
                return (label, "T");
            }
            match shape.and_then(first_declaration) {
                Some((name, glyph)) => (name, glyph),
                None => (e.id.clone(), "·"),
            }
        }
    }
}

fn is_test_path(path: &str) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    path.split('/').any(|p| p == "tests" || p == "test")
        || name.contains("test")
        || name.contains("spec.")
}

/// The first declaration an element's proposed text has, as (name, glyph).
fn first_declaration(shape: &Shape) -> Option<(String, &'static str)> {
    declaration_in(shape.stub.as_deref()?)
}

/// The first declaration in `code`, as (name, glyph): `fn`, `class`, … and
/// the name after it.
pub fn declaration_in(code: &str) -> Option<(String, &'static str)> {
    let stub = code;
    const KINDS: &[(&str, &str)] = &[
        ("fn", "ƒ"),
        ("fun", "ƒ"),
        ("def", "ƒ"),
        ("func", "ƒ"),
        ("function", "ƒ"),
        ("class", "C"),
        ("struct", "C"),
        ("trait", "C"),
        ("interface", "C"),
        ("type", "C"),
        ("object", "C"),
        ("record", "C"),
        ("enum", "E"),
        ("const", "E"),
    ];
    for line in stub.lines() {
        let code = line.trim_start();
        if ["//", "/*", "*", "#", "--", "\"\"\""]
            .iter()
            .any(|c| code.starts_with(c))
        {
            continue;
        }
        let words: Vec<&str> = line
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .collect();
        for (ix, w) in words.iter().enumerate() {
            if let Some((_, glyph)) = KINDS.iter().find(|(k, _)| k == w)
                && let Some(name) = words.get(ix + 1)
                && !KINDS.iter().any(|(k, _)| k == name)
                && name.chars().next().is_some_and(|c| !c.is_ascii_digit())
            {
                return Some(((*name).to_owned(), glyph));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
