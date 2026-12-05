// SPDX-License-Identifier: Apache-2.0

//! The walkthrough in the review surface (ADR 0021): its change as a
//! [`DiffSource`], and its steps as a [`DiffOverlay`].
//!
//! - [`WalkthroughDiffSource`]: the scope's base (the commit it resolved to
//!   when published) against its head: the working tree for a `worktree`
//!   scope (untracked files included, as in the Git pane), else the head
//!   commit. So "View as diff" shows exactly the walkthrough's change.
//! - [`StepOverlay`]: a numbered marker on each step's first line (a click
//!   goes to the step), a bar and outline over the current step's lines, and the step
//!   popover in a slot under them.
//!
//! Anchors are lines of the files as they are now, so they are placed on
//! the new side.

use std::{cell::RefCell, rc::Rc};

use coqo_protocol::methods::{
    git::{self as gm, DiffSide, FileChange, FileDiff, GitChangeKind},
    walkthroughs::{ScopeKind, Walkthrough},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    diff::{GutterMarker, LineAccent, LineRange, LineRef, LineTint, Side, Slot, SlotTarget},
    gpui::{
        AnyElement, AnyView, App, ElementId, Entity, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _,
        Styled as _, Subscription, WeakEntity, Window, div, px,
    },
    widgets::TestSupportExt as _,
};
use futures::future::BoxFuture;

use super::player::WalkthroughPlayer;
use crate::{
    daemon::{Daemon, DaemonError},
    diff::{
        DiffOverlay, DiffSource, SourceFile,
        source::{FULL_CONTEXT, SourceError},
    },
    git::model::{GitModel, GitModelEvent},
};

fn message(err: DaemonError) -> SourceError {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

/// A walkthrough's change. See the module docs.
pub struct WalkthroughDiffSource {
    id: String,
    workspace: WorkspaceId,
    root: RootId,
    base: DiffSide,
    head: DiffSide,
    base_label: SharedString,
    head_label: SharedString,
    worktree: bool,
    model: Entity<GitModel>,
}

impl std::fmt::Debug for WalkthroughDiffSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalkthroughDiffSource")
            .field("id", &self.id)
            .field("base", &self.base)
            .field("head", &self.head)
            .finish_non_exhaustive()
    }
}

impl WalkthroughDiffSource {
    pub fn new(w: &Walkthrough, window: &mut Window, cx: &mut App) -> Self {
        let s = &w.scope;
        let base_rev = s
            .base_commit
            .clone()
            .or_else(|| s.base.clone())
            .unwrap_or_else(|| "HEAD".to_owned());
        let worktree = s.kind == ScopeKind::Worktree;
        let head = if worktree {
            DiffSide::Worktree
        } else {
            DiffSide::Rev(
                s.head_commit
                    .clone()
                    .or_else(|| s.head.clone())
                    .unwrap_or_else(|| "HEAD".to_owned()),
            )
        };
        let base_label = s.base.clone().unwrap_or_else(|| "HEAD".to_owned());
        let head_label = if worktree {
            "working tree".to_owned()
        } else {
            s.head.clone().unwrap_or_else(|| "HEAD".to_owned())
        };
        Self {
            id: w.id.0.clone(),
            workspace: w.workspace.clone(),
            root: s.root,
            base: DiffSide::Rev(base_rev),
            head,
            base_label: base_label.into(),
            head_label: head_label.into(),
            worktree,
            model: GitModel::for_window(window, cx),
        }
    }
}

impl WalkthroughDiffSource {
    /// The root's folder within its repository (`""` at the top).
    fn prefix(&self, cx: &App) -> String {
        self.model
            .read(cx)
            .root(self.root)
            .and_then(|r| r.status.as_ref())
            .map(|s| s.repo.prefix.clone())
            .unwrap_or_default()
    }
}

/// The root-relative path of the repository-relative `path`, if it is in
/// the root: walkthrough anchors are root-relative, so the diff names its
/// files that way.
fn root_relative(prefix: &str, path: &str) -> Option<String> {
    if prefix.is_empty() {
        return Some(path.to_owned());
    }
    path.strip_prefix(prefix)
        .and_then(|p| p.strip_prefix('/'))
        .map(str::to_owned)
}

/// The repository-relative path of the root-relative `path`.
fn repo_relative(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        path.to_owned()
    } else {
        format!("{prefix}/{path}")
    }
}

impl DiffSource for WalkthroughDiffSource {
    fn identity(&self) -> String {
        format!("walkthrough:{}", self.id)
    }

    fn base_label(&self) -> SharedString {
        self.base_label.clone()
    }

    fn head_label(&self) -> SharedString {
        self.head_label.clone()
    }

    fn files(&self, cx: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let prefix = self.prefix(cx);
        let call = daemon
            .read(cx)
            .request::<gm::DiffFiles>(gm::DiffFilesParams {
                workspace: self.workspace.clone(),
                root: self.root,
                base: self.base.clone(),
                head: self.head.clone(),
            });
        // `git diff` leaves untracked files out; a change in the working
        // tree includes the files it added.
        let status = self.worktree.then(|| {
            daemon.read(cx).request::<gm::Status>(gm::StatusParams {
                workspace: self.workspace.clone(),
                root: self.root,
                collapse_untracked: false,
            })
        });
        Box::pin(async move {
            let untracked: Vec<String> = match status {
                Some(status) => status
                    .await
                    .map_err(message)?
                    .entries
                    .into_iter()
                    .filter(|e| e.unstaged == Some(FileChange::Untracked) && !e.path.ends_with('/'))
                    .map(|e| e.path)
                    .collect(),
                None => Vec::new(),
            };
            let mut files: Vec<SourceFile> = call
                .await
                .map_err(message)?
                .files
                .into_iter()
                .filter_map(|f| {
                    // Only the root's files, named relative to it.
                    Some(SourceFile {
                        path: root_relative(&prefix, &f.path)?,
                        change: f.change,
                        orig_path: f.orig_path.and_then(|o| root_relative(&prefix, &o)),
                        additions: f.additions,
                        deletions: f.deletions,
                        binary: f.binary,
                        hash: None,
                    })
                })
                .collect();
            for path in untracked.iter().filter_map(|p| root_relative(&prefix, p)) {
                if !files.iter().any(|f| f.path == path) {
                    files.push(SourceFile {
                        path,
                        change: FileChange::Untracked,
                        orig_path: None,
                        additions: 0,
                        deletions: 0,
                        binary: false,
                        hash: None,
                    });
                }
            }
            files.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(files)
        })
    }

    fn file(
        &self,
        file: &SourceFile,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let prefix = self.prefix(cx);
        let call = daemon.read(cx).request::<gm::Diff>(gm::DiffParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: repo_relative(&prefix, &file.path),
            orig_path: file.orig_path.as_deref().map(|o| repo_relative(&prefix, o)),
            base: self.base.clone(),
            head: self.head.clone(),
            context: Some(FULL_CONTEXT),
        });
        Box::pin(async move {
            let mut diff = call.await.map_err(message)?;
            // Back to the root's names, as `files` lists them.
            if let Some(path) = root_relative(&prefix, &diff.path) {
                diff.path = path;
            }
            diff.orig_path = diff.orig_path.and_then(|o| root_relative(&prefix, &o));
            Ok(diff)
        })
    }

    fn watch(
        &self,
        changed: Rc<dyn Fn(&mut App)>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Subscription> {
        if !self.worktree {
            return None; // Commits do not change.
        }
        let root = self.root;
        Some(
            cx.subscribe(&self.model, move |_, event: &GitModelEvent, cx| {
                let GitModelEvent::Changed { root: r, kinds } = event else {
                    return;
                };
                let ours = [
                    GitChangeKind::Worktree,
                    GitChangeKind::Index,
                    GitChangeKind::Head,
                ];
                if *r == root && kinds.iter().any(|k| ours.contains(k)) {
                    changed(cx);
                }
            }),
        )
    }
}

/// One step anchor in the diff.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffMark {
    /// The step's index.
    pub step: usize,
    /// Root-relative, as the diff names its files.
    pub path: String,
    /// 1-based, inclusive, on the new side.
    pub start: u32,
    pub end: u32,
    /// The anchor the popover is at.
    pub current: bool,
    /// An anchor of the current step: marked as a range (#529).
    pub active: bool,
}

#[derive(Default)]
struct OverlayState {
    marks: Vec<DiffMark>,
    popover: Option<AnyView>,
}

/// The steps over a [`crate::diff::DiffView`]. See the module docs.
pub struct StepOverlay {
    state: RefCell<OverlayState>,
    player: WeakEntity<WalkthroughPlayer>,
}

impl StepOverlay {
    pub fn new(player: WeakEntity<WalkthroughPlayer>) -> Self {
        Self {
            state: RefCell::default(),
            player,
        }
    }

    /// Show these marks, and `popover` under the current one.
    pub fn set(&self, marks: Vec<DiffMark>, popover: Option<AnyView>) {
        let mut state = self.state.borrow_mut();
        state.marks = marks;
        state.popover = popover;
    }

    /// The marks shown.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn marks(&self) -> Vec<DiffMark> {
        self.state.borrow().marks.clone()
    }

    fn marker_id(ix: usize) -> ElementId {
        ElementId::NamedInteger("walkthrough-diff-step".into(), ix as u64)
    }
}

impl DiffOverlay for StepOverlay {
    fn markers(&self, path: &str, _diff: &FileDiff, _cx: &App) -> Vec<GutterMarker> {
        let state = self.state.borrow();
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for (ix, m) in state.marks.iter().enumerate() {
            // One marker per line: the current step's wins.
            if m.path != path || seen.contains(&m.start) {
                continue;
            }
            let first = state
                .marks
                .iter()
                .position(|o| o.path == path && o.start == m.start && o.current)
                .unwrap_or(ix);
            seen.push(m.start);
            out.push(GutterMarker {
                id: Self::marker_id(first),
                at: LineRef::new(path.to_owned(), Side::New, m.start),
                label: format!("Step {}", state.marks[first].step + 1).into(),
            });
        }
        out
    }

    fn render_marker(
        &self,
        marker: &GutterMarker,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let state = self.state.borrow();
        let Some(mark) = state
            .marks
            .iter()
            .enumerate()
            .find(|(ix, _)| Self::marker_id(*ix) == marker.id)
            .map(|(_, m)| m.clone())
        else {
            return div().into_any_element();
        };
        let p = &cx.tokens().palette;
        let color = if mark.current {
            p.sage.hsla()
        } else {
            p.sage.hsla().opacity(0.55)
        };
        let player = self.player.clone();
        let step = mark.step;
        div()
            .id(marker.id.clone())
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(
                div()
                    .min_w(px(16.))
                    .h(px(16.))
                    .px(px(2.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(color)
                    .text_color(p.panel.hsla())
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .child((step + 1).to_string()),
            )
            .on_click(move |_, window, cx| {
                player
                    .update(cx, |player, cx| player.go_to(step, 0, true, window, cx))
                    .ok();
            })
            .into_any_element()
    }

    fn slots(&self, path: &str, _diff: &FileDiff, _cx: &App) -> Vec<Slot> {
        let state = self.state.borrow();
        if state.popover.is_none() {
            return Vec::new();
        }
        state
            .marks
            .iter()
            .filter(|m| m.current && m.path == path)
            .take(1)
            .map(|m| Slot {
                id: "walkthrough-diff-popover".into(),
                at: SlotTarget::Line(LineRef::new(path.to_owned(), Side::New, m.end)),
            })
            .collect()
    }

    fn render_slot(&self, _slot: &Slot, _window: &mut Window, _cx: &mut App) -> AnyElement {
        let state = self.state.borrow();
        match &state.popover {
            Some(view) => div()
                .px(px(16.))
                .py(px(10.))
                .max_w(px(760.))
                .child(view.clone())
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn tints(&self, path: &str, diff: &FileDiff, cx: &App) -> Vec<LineTint> {
        let sand = cx.tokens().palette.sand;
        step_tints(
            path,
            diff,
            &self.state.borrow().marks,
            sand.alpha(0.08),
            sand.hsla(),
        )
    }
}

/// The rows of the current step's anchors in `diff` as range markers (#529): a sand bar and
/// outline over a very light sand fill, drawn above the add and remove
/// tints, which stay visible. One tint per row, so that a removed row
/// between the range's lines is inside the box too; the box opens on the
/// first row of each run in a hunk and closes on its last.
fn step_tints(
    path: &str,
    diff: &FileDiff,
    marks: &[DiffMark],
    fill: coqo_ui::gpui::Hsla,
    accent: coqo_ui::gpui::Hsla,
) -> Vec<LineTint> {
    let mut out = Vec::new();
    for m in marks.iter().filter(|m| m.active && m.path == path) {
        let in_range = |l: &gm::DiffLine| {
            l.kind != gm::LineKind::Removed
                && l.new_line.is_some_and(|n| (m.start..=m.end).contains(&n))
        };
        for hunk in &diff.hunks {
            let first = hunk.lines.iter().position(in_range);
            let last = hunk.lines.iter().rposition(in_range);
            let (Some(first), Some(last)) = (first, last) else {
                continue;
            };
            for (ix, line) in hunk.lines.iter().enumerate().take(last + 1).skip(first) {
                let (side, n) = match (line.kind, line.old_line, line.new_line) {
                    (gm::LineKind::Removed, Some(old), _) => (Side::Old, old),
                    (_, _, Some(new)) => (Side::New, new),
                    _ => continue,
                };
                out.push(LineTint {
                    range: LineRange::lines(path.to_owned(), side, n, n),
                    color: fill,
                    accent: Some(LineAccent {
                        color: accent,
                        top: ix == first,
                        bottom: ix == last,
                    }),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use coqo_ui::gpui::hsla;

    use super::*;

    fn line(kind: gm::LineKind, old: Option<u32>, new: Option<u32>) -> gm::DiffLine {
        gm::DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: String::new(),
            newline: true,
        }
    }

    /// Lines 1-2 context, old 3 removed, new 3-4 added, 5 context.
    fn diff() -> FileDiff {
        use gm::LineKind::{Added, Context, Removed};
        FileDiff {
            path: "a.rs".into(),
            orig_path: None,
            old: None,
            new: None,
            binary: false,
            hunks: vec![gm::Hunk {
                old_start: 1,
                old_lines: 4,
                new_start: 1,
                new_lines: 5,
                section: None,
                lines: vec![
                    line(Context, Some(1), Some(1)),
                    line(Context, Some(2), Some(2)),
                    line(Removed, Some(3), None),
                    line(Added, None, Some(3)),
                    line(Added, None, Some(4)),
                    line(Context, Some(4), Some(5)),
                ],
            }],
            additions: 2,
            deletions: 1,
        }
    }

    fn mark(step: usize, start: u32, end: u32, current: bool) -> DiffMark {
        DiffMark {
            step,
            path: "a.rs".into(),
            start,
            end,
            current,
            active: current,
        }
    }

    fn tints(marks: &[DiffMark]) -> Vec<LineTint> {
        step_tints(
            "a.rs",
            &diff(),
            marks,
            hsla(0.1, 0.5, 0.5, 0.08),
            hsla(0.1, 0.5, 0.5, 1.),
        )
    }

    /// (side, line, top, bottom) of each tint.
    fn rows(t: &[LineTint]) -> Vec<(Side, u32, bool, bool)> {
        t.iter()
            .map(|t| {
                let a = t.accent.expect("an accent");
                (t.range.start.0, t.range.start.1, a.top, a.bottom)
            })
            .collect()
    }

    #[test]
    fn the_current_range_is_marked_over_added_and_removed_rows() {
        // Lines 2-4 of the new side: a context line, the removed row
        // between it and the additions (inside the box), the two additions.
        let t = tints(&[mark(0, 2, 4, true)]);
        assert_eq!(
            rows(&t),
            [
                (Side::New, 2, true, false),
                (Side::Old, 3, false, false),
                (Side::New, 3, false, false),
                (Side::New, 4, false, true),
            ]
        );
    }

    #[test]
    fn a_range_of_additions_alone_is_one_closed_box() {
        let t = tints(&[mark(0, 3, 4, true)]);
        assert_eq!(
            rows(&t),
            [(Side::New, 3, true, false), (Side::New, 4, false, true)]
        );
    }

    #[test]
    fn only_the_current_anchor_is_marked_and_each_range_of_a_step_is() {
        // Another step's range is not marked.
        assert!(tints(&[mark(1, 1, 2, false)]).is_empty());
        // Two ranges (anchors) of the step: the current one only, as the
        // player flags it; the other shows its badge only.
        let t = tints(&[mark(0, 1, 1, false), mark(0, 5, 5, true)]);
        assert_eq!(rows(&t), [(Side::New, 5, true, true)]);
        // Both flagged: both boxes.
        let t = tints(&[mark(0, 1, 1, true), mark(0, 5, 5, true)]);
        assert_eq!(
            rows(&t),
            [(Side::New, 1, true, true), (Side::New, 5, true, true)]
        );
    }

    #[test]
    fn no_marks_no_tints() {
        assert!(tints(&[]).is_empty());
    }

    #[test]
    fn switching_the_step_moves_the_marker() {
        let first = rows(&tints(&[mark(0, 1, 2, true), mark(1, 3, 4, false)]));
        let second = rows(&tints(&[mark(0, 1, 2, false), mark(1, 3, 4, true)]));
        assert_eq!(
            first,
            [(Side::New, 1, true, false), (Side::New, 2, false, true)]
        );
        assert_eq!(
            second,
            [(Side::New, 3, true, false), (Side::New, 4, false, true)]
        );
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::{repo_relative, root_relative};

    #[test]
    fn paths_map_between_the_root_and_the_repository() {
        assert_eq!(root_relative("", "a/b.rs").as_deref(), Some("a/b.rs"));
        assert_eq!(
            root_relative("services/api", "services/api/src/cart.rs").as_deref(),
            Some("src/cart.rs")
        );
        // Outside the root, or a sibling folder sharing the name's start.
        assert_eq!(root_relative("services/api", "services/web/x.rs"), None);
        assert_eq!(root_relative("services/api", "services/api2/x.rs"), None);
        assert_eq!(
            repo_relative("services/api", "src/cart.rs"),
            "services/api/src/cart.rs"
        );
        assert_eq!(repo_relative("", "src/cart.rs"), "src/cart.rs");
    }
}
