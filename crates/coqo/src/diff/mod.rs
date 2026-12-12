// SPDX-License-Identifier: Apache-2.0

//! The review surface of board 4 (PLAN §7.7, issue #93, ADR 0021): a file
//! list with "viewed" checkboxes, and one file's diff side by side or
//! unified, over any [`DiffSource`].
//!
//! - **Data:** a [`DiffSource`] lists the files and loads each one's
//!   [`FileDiff`] (with full context, so every fold can open). The view
//!   loads them all, so counts, hashes and "viewed" are known up front, and
//!   reloads when the source's `watch` says so. A [lazy](DiffSource::lazy)
//!   source (a pull request with hundreds of files) is loaded one file at a
//!   time, when the file is shown; its files' [`SourceFile::hash`] keep the
//!   "viewed" marks. So is any diff of more than [`large::BIG_DIFF_FILES`]
//!   files, and a huge or generated file waits for "Load diff" ([`large`]).
//! - **Body:** [`coqo_ui::diff`]: syntax and word highlights, folds,
//!   selection, gutter markers and slots.
//! - **Viewed:** per workspace and source identity, keyed by the file's
//!   [content hash](patch::content_hash), so a mark clears itself when the
//!   change does ([`viewed`]). An owner that keeps the marks itself (the
//!   skeleton review's seen marks, which the daemon keeps) hands them in
//!   with [`DiffView::set_external_viewed`] and hears the reader's ticks as
//!   [`DiffViewEvent::ViewedSet`].
//! - **Staging:** when the source can stage, each hunk has a gutter button,
//!   and a line selection (drag the line numbers) can be staged or unstaged
//!   from the file header.
//! - **Discard:** when the source can discard (the unstaged diff, #226), the
//!   selection's lines, or a hunk, can be thrown away too, after a
//!   confirmation that says it can't be undone.
//! - **Hooks for later views:** [`DiffOverlay`]s add gutter markers, slots
//!   under lines (comment threads, #94), tints and an "add" affordance;
//!   [`LineRef`] / [`LineRange`] address lines; [`DiffView::scroll_to`]
//!   reveals one (walkthrough steps, #100).

// The review API serves #94, #100 and the PR view; tests use all of it.

pub mod anchor;
pub mod large;
pub mod lines;
pub mod patch;
pub mod source;
pub mod viewed;

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use coqo_protocol::methods::git::{FileChange, FileDiff, LineSelection};
use coqo_ui::{
    ActiveTokens as _,
    collapse::{self, Fold, SharedCollapse},
    diff::{
        DiffBody, DiffMode, DiffViewer, DiffViewerEvent, GutterMarker, LineRange, LineRef,
        LineTint, Patch, Slot,
    },
    gpui::{
        AnyElement, App, AppContext as _, Context, Div, DragMoveEvent, ElementId, Entity,
        EventEmitter, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, Pixels, Render, ScrollStrategy, SharedString, Stateful,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
        WeakEntity, Window, base::ObservedElement, div, px, uniform_list,
    },
    resize::{Axis, edge},
    widgets::{
        ButtonKind, FluentBuilder as _, Icon, TestSupportExt as _, button, button_frame,
        header_row, icon, raised, section_label, segment, segmented,
    },
};

pub use source::{DiffSource, SourceFile, Staging};

use crate::{files::glyph, resize::PanelSize, workspace::Workspaces};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    diff_review,
    [
        /// Scroll to the next run of changes.
        NextHunk,
        /// Scroll to the previous run of changes.
        PreviousHunk,
        /// Show the next file.
        NextFile,
        /// Show the previous file.
        PreviousFile,
        /// Mark the shown file viewed, or not.
        ToggleViewed,
        /// Switch between side by side and unified.
        ToggleMode,
    ]
);

const KEY_CONTEXT: &str = "DiffReview";

/// Changed lines of a file the user asked to discard, before the yes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDiscard {
    pub path: String,
    pub lines: LineSelection,
}

/// Bind the review keys. Plain letters: the diff is read-only, and
/// [`keys::binding`] keeps them out of a text field inside it (a comment).
pub fn init(cx: &mut App) {
    use crate::commands::Command;
    let command = |id: &'static str,
                   title: &'static str,
                   key: &'static str,
                   action: Box<dyn coqo_ui::gpui::Action>| {
        Command::new_boxed(id, title, "Diff", action)
            .key(key)
            .context(KEY_CONTEXT)
    };
    crate::commands::register(
        cx,
        [
            command("diff.next_hunk", "Next change", "j", Box::new(NextHunk)),
            command(
                "diff.previous_hunk",
                "Previous change",
                "k",
                Box::new(PreviousHunk),
            ),
            command("diff.next_file", "Next file", "shift-j", Box::new(NextFile)),
            command(
                "diff.previous_file",
                "Previous file",
                "shift-k",
                Box::new(PreviousFile),
            ),
            command(
                "diff.toggle_viewed",
                "Mark file viewed",
                "v",
                Box::new(ToggleViewed),
            ),
            command(
                "diff.toggle_mode",
                "Toggle side by side / unified",
                "m",
                Box::new(ToggleMode),
            ),
        ],
    );
}

/// Extra content for a [`DiffView`]'s body, for the file shown. Comment
/// threads (#94) and walkthrough steps (#100) plug in here.
///
/// Markers share one gutter lane with the view's own staging buttons,
/// which come first: a line shows the first marker given for it. Ids must
/// be unique across overlays.
pub trait DiffOverlay: 'static {
    /// Markers in the gutter lane.
    fn markers(&self, _path: &str, _diff: &FileDiff, _cx: &App) -> Vec<GutterMarker> {
        Vec::new()
    }

    /// Draw one of this overlay's markers (a small focusable control).
    fn render_marker(
        &self,
        _marker: &GutterMarker,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        div().into_any_element()
    }

    /// Content under lines or the file header.
    fn slots(&self, _path: &str, _diff: &FileDiff, _cx: &App) -> Vec<Slot> {
        Vec::new()
    }

    /// Draw one of this overlay's slots.
    fn render_slot(&self, _slot: &Slot, _window: &mut Window, _cx: &mut App) -> AnyElement {
        div().into_any_element()
    }

    /// Backgrounds over lines.
    fn tints(&self, _path: &str, _diff: &FileDiff, _cx: &App) -> Vec<LineTint> {
        Vec::new()
    }

    /// Whether lines can be "added to" (a "+" beside the hovered line and
    /// the selection); [`on_add`](Self::on_add) then gets the lines. The
    /// first overlay that wants it gets it.
    fn wants_add(&self) -> bool {
        false
    }

    fn on_add(&self, _range: &LineRange, _window: &mut Window, _cx: &mut App) {}

    /// A phrase at the end of the header's summary line, after the totals
    /// ("made by Claude in \"Volume discount\"", #286).
    fn summary(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// Content at the right of the header card, after the layout toggle (a
    /// review's pending count and its send button).
    fn header(&self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        None
    }

    /// A badge on a file's row in the file list, before its counts
    /// ("1 pending").
    fn file_badge(&self, _path: &str, _cx: &App) -> Option<AnyElement> {
        None
    }

    /// Content in the shown file's header, before the sides: actions on the
    /// file ("Edit", #851).
    fn file_actions(&self, _path: &str, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        None
    }

    /// A note at the bottom of the file list, above the key hints.
    fn files_note(&self, _cx: &App) -> Option<AnyElement> {
        None
    }

    /// A line for the hint under the body ("Press + beside a line to
    /// comment").
    fn hint(&self, _cx: &App) -> Option<SharedString> {
        None
    }
}

/// What a [`DiffView`] reports.
#[derive(Clone, Debug, PartialEq)]
pub enum DiffViewEvent {
    /// Another file is shown.
    FileSelected(String),
    /// The selected lines changed.
    SelectionChanged(Option<LineRange>),
    /// A file was marked viewed or not.
    ViewedChanged,
    /// With [external marks](DiffView::set_external_viewed): the reader
    /// ticked `path` viewed, or not. The view shows it at once; the owner
    /// keeps it, and hands the marks in again.
    ViewedSet { path: String, viewed: bool },
    /// The files were (re)loaded from the source.
    Loaded,
}

/// Where the file list is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Failed(String),
}

/// A loaded file.
#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    Diff {
        diff: FileDiff,
        hash: String,
        hunks: Vec<patch::ReviewHunk>,
    },
    Failed(String),
}

impl Loaded {
    fn new(diff: FileDiff) -> Self {
        Loaded::Diff {
            hash: patch::content_hash(&diff),
            hunks: patch::hunks(&diff),
            diff,
        }
    }

    fn hash(&self) -> Option<&str> {
        match self {
            Loaded::Diff { hash, .. } => Some(hash),
            Loaded::Failed(_) => None,
        }
    }
}

/// The review surface. See the module docs.
pub struct DiffView {
    source: Rc<dyn DiffSource>,
    workspaces: Option<WeakEntity<Workspaces>>,
    viewer: DiffViewer,
    status: Status,
    files: Vec<SourceFile>,
    /// What the file list shows for each file, in list order.
    labels: Vec<SharedString>,
    loaded: HashMap<String, Loaded>,
    /// A big diff (#244): files load as they are shown, not all up front.
    big: bool,
    /// Loaded diffs of a changed file the source has not re-read yet.
    stale: HashSet<String>,
    /// Deferred files (huge or generated) the reader asked to load.
    forced: HashSet<String>,
    file_scroll: UniformListScrollHandle,
    /// The files list's width, dragged by the handle beside it.
    files_width: PanelSize,
    /// Whether the files list is folded away (#769).
    files_fold: SharedCollapse,
    /// Whether the view has a file list at all. A git diff opened from the
    /// Git pane has none: the pane beside it is the list (#1170).
    file_list: bool,
    /// Whether the view draws its own header row. An owner with a header of
    /// its own (the skeleton review) draws [`stepper`] and [`mode_toggle`]
    /// in it instead.
    own_header: bool,
    selected: Option<String>,
    /// The path and hash installed in the viewer.
    shown: Option<(String, String)>,
    /// The lines of the shown diff, to find the reader's place in the next.
    shown_lines: anchor::SideLines,
    viewed: viewed::Viewed,
    /// The marks an owner keeps instead ([`Self::set_external_viewed`]).
    external_viewed: Option<HashSet<String>>,
    overlays: Vec<Rc<dyn DiffOverlay>>,
    selection: Option<LineRange>,
    /// A failed stage, shown until dismissed.
    error: Option<String>,
    /// Changed lines of the shown file waiting for a yes to be discarded.
    pending_discard: Option<PendingDiscard>,
    /// Viewed marks asked for on files that were still loading.
    pending_viewed: HashMap<String, bool>,
    staging: bool,
    /// The hunk to reveal after the next reload (the one after a staged hunk).
    reveal_hunk: Option<usize>,
    focus: FocusHandle,
    _loading: Option<Task<()>>,
    /// A lazy source's files being loaded.
    fetching: HashMap<String, Task<()>>,
    _staging: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for DiffView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiffView")
            .field("identity", &self.source.identity())
            .field("status", &self.status)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<DiffViewEvent> for DiffView {}

/// The shown file's header, in parts: see [`DiffView::file_parts`].
struct FileParts {
    lead: Vec<AnyElement>,
    path: AnyElement,
    trail: Vec<AnyElement>,
}

/// A button of a discard confirmation: raised (Cancel), or tinted with
/// `fill` (the discard itself).
pub fn confirm_button(
    id: &'static str,
    label: impl Into<SharedString>,
    fill: Option<coqo_ui::Rgb>,
    text_size: Pixels,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let t = cx.tokens();
    let el = div()
        .flex()
        .flex_none()
        .items_center()
        .h(t.metrics.control_height)
        .px(px(12.))
        .rounded(t.metrics.radius_control)
        .text_size(text_size)
        .whitespace_nowrap()
        .font_weight(FontWeight::SEMIBOLD);
    let el = match fill {
        Some(fill) => el
            .bg(fill.alpha(0.18))
            .border_1()
            .border_color(fill.alpha(0.45))
            .text_color(fill.hsla()),
        None => raised(el, cx).text_color(t.palette.text.hsla()),
    };
    el.id(id)
        .test_support()
        .cursor_pointer()
        .child(label.into())
}

impl DiffView {
    /// A view over `source`, showing `select` (or the first file) once
    /// loaded.
    pub fn new(
        source: Rc<dyn DiffSource>,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspaces = Workspaces::for_window(window, cx);
        let (mode, viewed) = workspaces
            .as_ref()
            .map(|w| {
                let w = w.read(cx);
                (
                    w.state(viewed::MODE_KEY)
                        .and_then(|v| v.as_str())
                        .and_then(DiffMode::parse),
                    viewed::Viewed::from_value(w.state(&viewed::viewed_key(&source.identity()))),
                )
            })
            .unwrap_or((None, viewed::Viewed::default()));
        let viewer = DiffViewer::new(mode.unwrap_or_default(), cx);
        let mut subscriptions = vec![viewer.subscribe(cx, |this, event, cx| {
            if let DiffViewerEvent::SelectionChanged(range) = event {
                this.selection = range.clone();
                cx.emit(DiffViewEvent::SelectionChanged(range.clone()));
                cx.notify();
            }
        })];
        let weak = cx.entity().downgrade();
        if let Some(watch) = source.watch(
            Rc::new(move |cx| {
                weak.update(cx, |this, cx| this.refresh(cx)).ok();
            }),
            window,
            cx,
        ) {
            subscriptions.push(watch);
        }
        let mut this = Self {
            source,
            workspaces: workspaces.map(|w| w.downgrade()),
            viewer,
            status: Status::Loading,
            files: Vec::new(),
            labels: Vec::new(),
            loaded: HashMap::new(),
            big: false,
            stale: HashSet::new(),
            forced: HashSet::new(),
            file_scroll: UniformListScrollHandle::new(),
            files_width: PanelSize::load(&viewed::FILES_WIDTH, window, cx),
            files_fold: SharedCollapse::default(),
            file_list: true,
            own_header: true,
            selected: select,
            shown: None,
            shown_lines: anchor::SideLines::default(),
            viewed,
            external_viewed: None,
            overlays: Vec::new(),
            selection: None,
            error: None,
            staging: false,
            pending_discard: None,
            pending_viewed: HashMap::new(),
            reveal_hunk: None,
            focus: cx.focus_handle(),
            _loading: None,
            fetching: HashMap::new(),
            _staging: None,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    /// The source shown.
    pub fn source(&self) -> &Rc<dyn DiffSource> {
        &self.source
    }

    /// The diff body's state, for views that drive it directly.
    pub fn viewer(&self) -> &DiffViewer {
        &self.viewer
    }

    /// The shown file's lines on screen, as of the last frame (#851).
    pub fn visible_lines(&self, cx: &App) -> Vec<LineRef> {
        self.viewer.visible_lines(cx)
    }

    #[cfg(test)]
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The files, in list order.
    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }

    /// A file's diff, once loaded.
    pub fn file_diff(&self, path: &str) -> Option<&FileDiff> {
        match self.loaded.get(path)? {
            Loaded::Diff { diff, .. } => Some(diff),
            Loaded::Failed(_) => None,
        }
    }

    /// The hunks of the shown file.
    pub fn hunks(&self) -> &[patch::ReviewHunk] {
        match self.selected.as_ref().and_then(|p| self.loaded.get(p)) {
            Some(Loaded::Diff { hunks, .. }) => hunks,
            _ => &[],
        }
    }

    /// The shown file.
    pub fn selected_file(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// The selected lines of the shown file.
    #[cfg(test)]
    pub fn selection(&self) -> Option<&LineRange> {
        self.selection.as_ref()
    }

    /// A failed stage.
    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub fn mode(&self, cx: &App) -> DiffMode {
        self.viewer.mode(cx)
    }

    /// Add content to the body. See [`DiffOverlay`].
    pub fn add_overlay(&mut self, overlay: Rc<dyn DiffOverlay>, cx: &mut Context<Self>) {
        self.overlays.push(overlay);
        cx.notify();
    }

    /// Show the file list, or leave it out (#1170). Without it the view has
    /// no fold strip and no drag edge either; the header's [`stepper`]
    /// moves between files, and the shown file's header carries its
    /// "viewed" mark and badges. The caller that has a list of its own
    /// beside the view (the Git pane) turns it off; the default is on.
    pub fn set_file_list(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.file_list != shown {
            self.file_list = shown;
            cx.notify();
        }
    }

    /// Whether the view shows its file list.
    #[cfg(test)]
    pub fn has_file_list(&self) -> bool {
        self.file_list
    }

    /// Draw the header row, or leave it to an owner that has one (the
    /// skeleton review puts [`stepper`] and [`mode_toggle`] in its own).
    pub fn set_own_header(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.own_header != shown {
            self.own_header = shown;
            cx.notify();
        }
    }

    /// The shown file's place in the list, from 1, and how many files.
    pub fn position(&self) -> (Option<usize>, usize) {
        let at = self
            .selected
            .as_ref()
            .and_then(|p| self.files.iter().position(|f| &f.path == p))
            .map(|i| i + 1);
        (at, self.files.len())
    }

    /// Files, added and deleted lines over the whole diff.
    pub fn totals(&self) -> (usize, u32, u32) {
        let (adds, dels) = self
            .files
            .iter()
            .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
        (self.files.len(), adds, dels)
    }

    /// The overlays' badges for `path` ("1 pending"), as the file list
    /// shows them: for a list drawn elsewhere (the Git pane's rows).
    pub fn file_badges(&self, path: &str, cx: &App) -> Vec<AnyElement> {
        self.overlays
            .iter()
            .filter_map(|o| o.file_badge(path, cx))
            .collect()
    }

    /// Reload the file list and every file.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let files = self.source.files(cx);
        self._loading = Some(cx.spawn(async move |this, cx| {
            let files = files.await;
            let files = match files {
                Ok(files) => files,
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.status = Status::Failed(err);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let big = files.len() > large::BIG_DIFF_FILES;
            if this
                .update(cx, |this, _| this.source.lazy() || big)
                .unwrap_or(false)
            {
                this.update(cx, |this, cx| this.listed(files, cx)).ok();
                return;
            }
            // A small diff loads every file at once, so counts and hashes
            // are known up front; huge or generated files wait to be asked.
            let Ok(calls) = this.update(cx, |this, cx| {
                files
                    .iter()
                    .map(|f| {
                        (large::deferral(f).is_none() || this.forced.contains(&f.path))
                            .then(|| this.source.file(f, cx))
                    })
                    .collect::<Vec<_>>()
            }) else {
                return;
            };
            let diffs = futures::future::join_all(calls.into_iter().map(|call| async move {
                match call {
                    Some(call) => Some(call.await),
                    None => None,
                }
            }))
            .await;
            this.update(cx, |this, cx| this.loaded_some(files, diffs, cx))
                .ok();
        }));
    }

    #[cfg(test)]
    pub(crate) fn loaded(
        &mut self,
        files: Vec<SourceFile>,
        diffs: Vec<Result<FileDiff, String>>,
        cx: &mut Context<Self>,
    ) {
        self.loaded_some(files, diffs.into_iter().map(Some).collect(), cx);
    }

    /// Every file but the deferred ones is loaded (`None`).
    fn loaded_some(
        &mut self,
        files: Vec<SourceFile>,
        diffs: Vec<Option<Result<FileDiff, String>>>,
        cx: &mut Context<Self>,
    ) {
        let previous: Vec<String> = self.files.iter().map(|f| f.path.clone()).collect();
        self.big = false;
        self.stale.clear();
        self.fetching.clear();
        self.loaded = files
            .iter()
            .zip(diffs)
            .filter_map(|(f, d)| {
                let loaded = match d? {
                    Ok(diff) => Loaded::new(diff),
                    Err(err) => Loaded::Failed(err),
                };
                Some((f.path.clone(), loaded))
            })
            .collect();
        self.set_files(files);
        self.after_listing(previous, cx);
    }

    /// A big diff's (or a lazy source's) files are listed: keep the diffs
    /// whose change is the same, mark the others stale (the shown file
    /// stays on screen until its new diff arrives), and load what is near
    /// the shown file.
    pub(crate) fn listed(&mut self, files: Vec<SourceFile>, cx: &mut Context<Self>) {
        let previous: Vec<String> = self.files.iter().map(|f| f.path.clone()).collect();
        let same: HashSet<String> = files
            .iter()
            .filter(|f| {
                f.hash.is_some()
                    && self
                        .files
                        .iter()
                        .any(|g| g.path == f.path && g.hash == f.hash)
            })
            .map(|f| f.path.clone())
            .collect();
        let present: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
        self.loaded
            .retain(|path, _| present.contains(path.as_str()));
        self.stale = self
            .loaded
            .keys()
            .filter(|path| !same.contains(*path))
            .cloned()
            .collect();
        self.fetching.retain(|path, _| same.contains(path));
        self.big = true;
        self.set_files(files);
        self.after_listing(previous, cx);
    }

    fn set_files(&mut self, files: Vec<SourceFile>) {
        self.forced
            .retain(|path| files.iter().any(|f| &f.path == path));
        // A name the list has twice gets its folder's name
        // (`pricing/mod.rs`).
        let mut names: HashMap<&str, usize> = HashMap::new();
        for f in &files {
            *names
                .entry(f.path.rsplit('/').next().unwrap_or(&f.path))
                .or_default() += 1;
        }
        self.labels = files
            .iter()
            .map(|f| {
                let (folder, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
                let parent = folder.rsplit('/').next().unwrap_or("");
                if names.get(name).copied().unwrap_or(0) > 1 && !parent.is_empty() {
                    format!("{parent}/{name}").into()
                } else {
                    name.to_owned().into()
                }
            })
            .collect();
        self.files = files;
    }

    /// A lazy source's file `path` was loaded (or failed).
    pub(crate) fn file_loaded(
        &mut self,
        path: &str,
        diff: Result<FileDiff, String>,
        cx: &mut Context<Self>,
    ) {
        self.fetching.remove(path);
        self.stale.remove(path);
        let loaded = match diff {
            Ok(diff) => Loaded::new(diff),
            Err(err) => Loaded::Failed(err),
        };
        self.loaded.insert(path.to_owned(), loaded);
        self.forget_moved_marks(cx);
        if self.selected.as_deref() == Some(path) {
            self.install(cx);
        }
        if let Some(viewed) = self.pending_viewed.remove(path)
            && self.hash_of(path).is_some()
        {
            self.set_viewed(path, viewed, cx);
        }
        cx.notify();
    }

    /// Load `path` unless it is current, loading, or waiting to be asked
    /// for ([`large::deferral`]).
    fn ensure_loaded(&mut self, path: &str, cx: &mut Context<Self>) {
        // A failed read is tried again the next time the file is asked for.
        let current = matches!(self.loaded.get(path), Some(l) if !matches!(l, Loaded::Failed(_)))
            && !self.stale.contains(path);
        if self.fetching.contains_key(path) || current {
            return;
        }
        let Some(file) = self.files.iter().find(|f| f.path == path).cloned() else {
            return;
        };
        if large::deferral(&file).is_some() && !self.forced.contains(path) {
            return;
        }
        let call = self.source.file(&file, cx);
        let key = path.to_owned();
        let task = cx.spawn(async move |this, cx| {
            let diff = call.await;
            this.update(cx, |this, cx| this.file_loaded(&key, diff, cx))
                .ok();
        });
        self.fetching.insert(path.to_owned(), task);
    }

    /// Load the shown file, and in a big local diff the files next to it,
    /// so stepping through the list is instant without reading every file.
    fn load_around(&mut self, path: &str, cx: &mut Context<Self>) {
        self.ensure_loaded(path, cx);
        if !self.big || self.source.lazy() {
            return;
        }
        let Some(at) = self.files.iter().position(|f| f.path == path) else {
            return;
        };
        let near: Vec<String> = (at.saturating_sub(large::PREFETCH)
            ..=(at + large::PREFETCH).min(self.files.len().saturating_sub(1)))
            .filter_map(|i| self.files.get(i))
            .map(|f| f.path.clone())
            .collect();
        for path in near {
            self.ensure_loaded(&path, cx);
        }
    }

    /// Whether `path` is loaded or being loaded (a lazy source's files are
    /// only once shown).
    pub fn is_requested(&self, path: &str) -> bool {
        self.loaded.contains_key(path) || self.fetching.contains_key(path)
    }

    /// Why the diff of `path` is not loaded until asked for, if it is so.
    pub fn deferral(&self, path: &str) -> Option<large::Deferral> {
        if self.forced.contains(path) || self.loaded.contains_key(path) {
            return None;
        }
        self.files
            .iter()
            .find(|f| f.path == path)
            .and_then(large::deferral)
    }

    /// Read the shown file again after a failure ("Try again").
    pub fn retry_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.ensure_loaded(path, cx);
        cx.notify();
    }

    /// Load the diff of a huge or generated file ("Load diff").
    pub fn load_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.forced.insert(path.to_owned());
        self.ensure_loaded(path, cx);
        cx.notify();
    }

    /// Whether the big diff has only some files loaded.
    #[cfg(test)]
    pub fn is_big(&self) -> bool {
        self.big
    }

    /// How many files' diffs are loaded.
    #[cfg(test)]
    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    /// The loaded entry of `path`, unless it is stale and not the file on
    /// screen (the source re-reads it first).
    fn current(&self, path: &str) -> Option<&Loaded> {
        if self.stale.contains(path) && self.shown.as_ref().is_none_or(|(p, _)| p != path) {
            return None;
        }
        self.loaded.get(path)
    }

    /// Forget "viewed" marks of files whose change moved on.
    fn forget_moved_marks(&mut self, cx: &mut Context<Self>) {
        if self.external_viewed.is_some() {
            return;
        }
        let mut viewed = std::mem::take(&mut self.viewed);
        let forgot = viewed.retain_current(
            self.files
                .iter()
                .map(|f| (f.path.as_str(), self.hash_ref(f))),
        );
        self.viewed = viewed;
        if forgot {
            self.save_viewed(cx);
        }
    }

    /// The files' list is in: keep the selection, forget stale marks.
    fn after_listing(&mut self, previous: Vec<String>, cx: &mut Context<Self>) {
        self.status = Status::Ready;
        self.forget_moved_marks(cx);
        // Keep the shown file; if it went away, show its neighbour.
        let keep = self
            .selected
            .as_ref()
            .is_some_and(|p| self.files.iter().any(|f| &f.path == p));
        if !keep {
            let at = self
                .selected
                .as_ref()
                .and_then(|p| previous.iter().position(|q| q == p))
                .unwrap_or(0);
            self.selected = self
                .files
                .get(at.min(self.files.len().saturating_sub(1)))
                .map(|f| f.path.clone());
            if let Some(path) = &self.selected {
                cx.emit(DiffViewEvent::FileSelected(path.clone()));
            }
        }
        if let Some(path) = self.selected.clone() {
            self.load_around(&path, cx);
            self.scroll_list_to(&path);
        }
        self.install(cx);
        cx.emit(DiffViewEvent::Loaded);
        cx.notify();
    }

    /// Keep `path` in view in the file list.
    fn scroll_list_to(&self, path: &str) {
        if let Some(ix) = self.files.iter().position(|f| f.path == path) {
            self.file_scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    /// The fingerprint "viewed" keeps for `path`: the source's, or the
    /// loaded diff's content hash.
    fn hash_of(&self, path: &str) -> Option<String> {
        self.files
            .iter()
            .find(|f| f.path == path)
            .and_then(|f| self.hash_ref(f))
            .map(str::to_owned)
    }

    /// [`hash_of`](Self::hash_of) for a listed file, without a lookup. A
    /// stale diff's hash is no longer the file's.
    fn hash_ref<'a>(&'a self, file: &'a SourceFile) -> Option<&'a str> {
        file.hash.as_deref().or_else(|| {
            if self.stale.contains(&file.path) {
                return None;
            }
            self.loaded.get(&file.path).and_then(Loaded::hash)
        })
    }

    /// Put the shown file's diff in the body, if it changed.
    fn install(&mut self, cx: &mut Context<Self>) {
        let current = self.selected.as_ref().and_then(|p| match self.current(p) {
            Some(Loaded::Diff { diff, hash, .. }) => Some((p.clone(), hash.clone(), diff)),
            _ => None,
        });
        let Some((path, hash, diff)) = current else {
            if self.shown.take().is_some() {
                self.viewer.set_patches(&[], cx).ok();
            }
            self.pending_discard = None;
            return;
        };
        if self.shown.as_ref() == Some(&(path.clone(), hash.clone())) {
            return;
        }
        let patch = Patch {
            text: patch::to_patch(diff),
            language: coqo_ui::editor::language_for_path(&path).map(SharedString::from),
        };
        let lines = anchor::SideLines::of(diff);
        // A refresh of the file on screen keeps the reader's place.
        let place = self
            .shown
            .as_ref()
            .is_some_and(|(shown, _)| *shown == path)
            .then(|| self.viewer.place(cx));
        if let Err(err) = self.viewer.set_patches(&[patch], cx) {
            self.loaded.insert(path, Loaded::Failed(err.to_string()));
            self.shown = None;
            return;
        }
        if let Some(place) = place {
            let place = anchor::map_place(&self.shown_lines, &lines, &place);
            self.viewer.restore(&place, cx);
        }
        self.shown_lines = lines;
        self.shown = Some((path, hash));
        self.selection = None;
        // The diff changed under the question: its line numbers are stale.
        self.pending_discard = None;
        if let Some(ix) = self.reveal_hunk.take() {
            let hunks = self.hunks();
            if let Some(h) = hunks.get(ix.min(hunks.len().saturating_sub(1))) {
                let at = h.first.clone();
                self.viewer.scroll_to(&at, cx);
            }
        }
    }

    /// Show `path`.
    pub fn select_file(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(path) {
            return;
        }
        self.selected = Some(path.to_owned());
        self.reveal_hunk = None;
        self.pending_discard = None;
        self.load_around(path, cx);
        self.scroll_list_to(path);
        self.install(cx);
        cx.emit(DiffViewEvent::FileSelected(path.to_owned()));
        cx.notify();
    }

    fn step_file(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = self
            .selected
            .as_ref()
            .and_then(|p| self.files.iter().position(|f| &f.path == p));
        let next = match at {
            Some(at) => at
                .saturating_add_signed(by)
                .min(self.files.len().saturating_sub(1)),
            None => 0,
        };
        if let Some(path) = self.files.get(next).map(|f| f.path.clone()) {
            self.select_file(&path, cx);
        }
    }

    pub fn next_file(&mut self, cx: &mut Context<Self>) {
        self.step_file(1, cx);
    }

    pub fn previous_file(&mut self, cx: &mut Context<Self>) {
        self.step_file(-1, cx);
    }

    pub fn next_hunk(&mut self, cx: &mut Context<Self>) {
        self.viewer.next_change(cx);
    }

    pub fn previous_hunk(&mut self, cx: &mut Context<Self>) {
        self.viewer.previous_change(cx);
    }

    /// Show `at`, selecting its file and opening its fold.
    pub fn scroll_to(&mut self, at: &LineRef, cx: &mut Context<Self>) {
        self.select_file(&at.path, cx);
        self.viewer.scroll_to(at, cx);
    }

    /// Select lines of the shown file (or clear the selection).
    #[cfg(test)]
    pub fn select_lines(&mut self, range: Option<&LineRange>, cx: &mut Context<Self>) {
        self.viewer.set_selection(range, cx);
        self.selection = self.viewer.selection(cx);
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.viewer.mode(cx) == mode {
            return;
        }
        self.viewer.set_mode(mode, cx);
        self.write_state(viewed::MODE_KEY, mode.as_str().into(), cx);
        cx.notify();
    }

    /// The files list's width on screen.
    #[cfg(test)]
    pub fn files_width(&self) -> Pixels {
        self.files_width.get()
    }

    fn resize_files(&mut self, e: &DragMoveEvent<DraggedFilesEdge>, cx: &mut Context<Self>) {
        self.files_width.drag_from_start(e, FILES_GRIP, cx);
    }

    pub fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        let mode = self.viewer.mode(cx).toggled();
        self.set_mode(mode, cx);
    }

    /// Whether `path` is marked viewed with its current change.
    pub fn is_viewed(&self, path: &str) -> bool {
        if let Some(marks) = &self.external_viewed {
            return marks.contains(path);
        }
        self.hash_of(path)
            .is_some_and(|h| self.viewed.is_viewed(path, &h))
    }

    /// [`Self::is_viewed`] for a listed file, without a lookup.
    fn file_viewed(&self, file: &SourceFile) -> bool {
        match &self.external_viewed {
            Some(marks) => marks.contains(&file.path),
            None => self
                .hash_ref(file)
                .is_some_and(|h| self.viewed.is_viewed(&file.path, h)),
        }
    }

    /// Viewed files and all files.
    pub fn viewed_count(&self) -> (usize, usize) {
        let viewed = self.files.iter().filter(|f| self.file_viewed(f)).count();
        (viewed, self.files.len())
    }

    /// Let the owner keep the "viewed" marks: `viewed` is the paths marked
    /// now. From then on the view neither keeps nor stores marks of its
    /// own; a tick shows at once and is reported as
    /// [`DiffViewEvent::ViewedSet`], and the owner hands the marks in again
    /// once it has them (the skeleton review's seen marks, #851).
    pub fn set_external_viewed(&mut self, viewed: HashSet<String>, cx: &mut Context<Self>) {
        if self.external_viewed.as_ref() != Some(&viewed) {
            self.external_viewed = Some(viewed);
            cx.notify();
        }
    }

    /// Mark `path` viewed (at its current change) or not.
    pub fn set_viewed(&mut self, path: &str, viewed: bool, cx: &mut Context<Self>) {
        if let Some(marks) = &mut self.external_viewed {
            if marks.contains(path) == viewed || !self.files.iter().any(|f| f.path == path) {
                return;
            }
            if viewed {
                marks.insert(path.to_owned());
            } else {
                marks.remove(path);
            }
            cx.emit(DiffViewEvent::ViewedSet {
                path: path.to_owned(),
                viewed,
            });
            cx.notify();
            return;
        }
        let Some(hash) = self.hash_of(path) else {
            // Not loaded (or stale): read it, and mark it when it arrives.
            self.ensure_loaded(path, cx);
            if self.fetching.contains_key(path) {
                self.pending_viewed.insert(path.to_owned(), viewed);
            }
            return;
        };
        if self.is_viewed(path) == viewed {
            return;
        }
        self.viewed.set(path, &hash, viewed);
        self.save_viewed(cx);
        cx.emit(DiffViewEvent::ViewedChanged);
        cx.notify();
    }

    pub fn toggle_viewed(&mut self, path: &str, cx: &mut Context<Self>) {
        let viewed = self.is_viewed(path);
        self.set_viewed(path, !viewed, cx);
    }

    fn save_viewed(&mut self, cx: &mut Context<Self>) {
        let key = viewed::viewed_key(&self.source.identity());
        self.write_state(&key, self.viewed.to_value(), cx);
    }

    fn write_state(&self, key: &str, value: coqo_ui::serde_json::Value, cx: &mut Context<Self>) {
        let Some(workspaces) = self.workspaces.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        let write = workspaces.update(cx, |w, cx| w.set_state(key, value, cx));
        cx.background_spawn(async move {
            if let Err(err) = write.await {
                eprintln!("coqo: couldn't save the diff view's state: {err}");
            }
        })
        .detach();
    }

    /// Stage (or unstage) hunk `ix` of the shown file.
    pub fn stage_hunk(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let Some(Loaded::Diff { diff, hunks, .. }) = self.loaded.get(&path) else {
            return;
        };
        let Some(hunk) = hunks.get(ix) else {
            return;
        };
        // A binary file, or a file one side lacks, goes whole: `git add` /
        // `git restore --staged` handle what a patch of lines cannot (an
        // added or deleted file). A text file's only hunk still goes as
        // lines, so the daemon's stale check refuses edits the reader hasn't
        // seen instead of staging the whole work-tree file.
        let whole = diff.binary || diff.old.is_none() || diff.new.is_none();
        let lines = (!whole).then(|| hunk.lines.clone());
        self.reveal_hunk = Some(ix);
        self.run_stage(path, lines, cx);
    }

    /// Stage (or unstage) the changed lines of the selection.
    pub fn stage_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(range)) = (self.selected.clone(), self.selection.clone()) else {
            return;
        };
        let Some(diff) = self.file_diff(&path) else {
            return;
        };
        let lines = patch::selection(diff, &range);
        if lines.removed.is_empty() && lines.added.is_empty() {
            self.error = Some("The selection has no changed lines".into());
            cx.notify();
            return;
        }
        self.run_stage(path, Some(lines), cx);
    }

    fn run_stage(
        &mut self,
        path: String,
        lines: Option<coqo_protocol::methods::git::LineSelection>,
        cx: &mut Context<Self>,
    ) {
        if self.staging || self.source.staging().is_none() {
            return;
        }
        self.staging = true;
        self.error = None;
        let call = self.source.stage(&path, lines, cx);
        self._staging = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.staging = false;
                if let Err(err) = result {
                    this.error = Some(err);
                    this.reveal_hunk = None;
                }
                this.refresh(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Whether a stage is in flight.
    #[cfg(test)]
    pub fn is_staging(&self) -> bool {
        self.staging
    }

    /// The discard waiting for a yes, if any.
    #[cfg(test)]
    pub fn pending_discard(&self) -> Option<&PendingDiscard> {
        self.pending_discard.as_ref()
    }

    /// Ask before discarding the selection's changed lines.
    pub fn request_discard_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(range)) = (self.selected.clone(), self.selection.clone()) else {
            return;
        };
        let Some(diff) = self.file_diff(&path) else {
            return;
        };
        let lines = patch::selection(diff, &range);
        self.ask_discard(path, lines, cx);
    }

    /// Ask before discarding hunk `ix` of the shown file.
    #[cfg(test)]
    pub fn request_discard_hunk(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let Some(Loaded::Diff { hunks, .. }) = self.loaded.get(&path) else {
            return;
        };
        let Some(hunk) = hunks.get(ix) else {
            return;
        };
        let lines = hunk.lines.clone();
        self.ask_discard(path, lines, cx);
    }

    fn ask_discard(&mut self, path: String, lines: LineSelection, cx: &mut Context<Self>) {
        if !self.source.can_discard() {
            return;
        }
        if lines.removed.is_empty() && lines.added.is_empty() {
            self.error = Some("The selection has no changed lines".into());
        } else {
            self.pending_discard = Some(PendingDiscard { path, lines });
        }
        cx.notify();
    }

    pub fn cancel_discard(&mut self, cx: &mut Context<Self>) {
        if self.pending_discard.take().is_some() {
            cx.notify();
        }
    }

    /// The user said yes: discard the lines.
    pub fn confirm_discard(&mut self, cx: &mut Context<Self>) {
        if self.staging {
            return;
        }
        let Some(PendingDiscard { path, lines }) = self.pending_discard.take() else {
            return;
        };
        self.staging = true;
        self.error = None;
        self.selection = None;
        let call = self.source.discard(&path, lines, cx);
        self._staging = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.staging = false;
                if let Err(err) = result {
                    this.error = Some(err);
                }
                this.refresh(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn render_discard(&self, pending: &PendingDiscard, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let n = pending.lines.removed.len() + pending.lines.added.len();
        let name = pending.path.rsplit('/').next().unwrap_or(&pending.path);
        let lines = if n == 1 { "line" } else { "lines" };
        let added = pending.lines.added.len();
        let removed = pending.lines.removed.len();
        let what = match (added, removed) {
            (_, 0) => format!(
                "{added} added {} go",
                if added == 1 { "line" } else { "lines" }
            ),
            (0, _) => format!(
                "{removed} removed {} come back",
                if removed == 1 { "line" } else { "lines" }
            ),
            _ => format!("{added} added lines go and {removed} removed lines come back"),
        };
        let button = |id: &'static str, label: String, fill: Option<coqo_ui::Rgb>, cx: &App| {
            confirm_button(id, label, fill, px(12.), cx)
        };
        div()
            .id("diff-discard-confirm")
            .test_support()
            .occlude()
            .flex()
            .items_center()
            .gap(px(10.))
            .mx_3()
            .mb_2()
            .px_3()
            .py_2()
            .rounded(px(10.))
            .bg(p.surface.hsla())
            .border_1()
            .border_color(p.border_strong.hsla())
            .text_size(m.text_sm)
            .child(icon(Icon::Undo, px(14.), p.rose.hsla()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(format!("Discard {n} changed {lines} in “{name}”?")),
                    )
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(format!(
                                "{what}: the file goes back to its staged version there. This can't be undone."
                            )),
                    ),
            )
            .child(
                button("diff-discard-cancel", "Cancel".into(), None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_discard(cx))),
            )
            .child(
                button("diff-discard-ok", format!("Discard {n} {lines}"), Some(p.rose), cx)
                    .when(self.staging, |b| b.opacity(0.6))
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_discard(cx))),
            )
            .into_any_element()
    }

    /// The header row (#1170): the title, the facts (`head vs base · N
    /// files · +a −d`, and the overlays' phrases), the file stepper, the
    /// layout toggle and the overlays' actions, on one line.
    fn render_header(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let extra: Vec<AnyElement> = self
            .overlays
            .iter()
            .filter_map(|o| o.header(window, cx))
            .collect();
        let summaries: Vec<SharedString> =
            self.overlays.iter().filter_map(|o| o.summary(cx)).collect();
        let view = cx.entity().downgrade();
        let stepper = stepper_of(self, view.clone(), cx);
        let toggle = mode_toggle_of(self, view, cx);
        // Without a file list, the shown file is the header's title (board
        // Next-Git: one header row): its viewed mark, change letter and
        // path, its own counts, and its actions at the row's end.
        let file = (!self.file_list)
            .then_some(self.selected.as_ref())
            .flatten()
            .and_then(|s| self.files.iter().find(|f| &f.path == s))
            .cloned();
        let parts = file.as_ref().map(|f| self.file_parts(f, window, cx));
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let (n, adds, dels) = self.totals();
        let files = if n == 1 { "file" } else { "files" };
        let (facts, adds, dels, tip): (String, u32, u32, Option<SharedString>) = match &file {
            // The view's title and totals stay in the facts' tooltip.
            Some(f) => (
                format!(
                    "{} vs {}",
                    self.source.head_label(),
                    self.source.base_label()
                ),
                f.additions,
                f.deletions,
                Some(
                    format!(
                        "{} · {} vs {} · {n} {files} · +{adds} −{dels}",
                        self.source.title(),
                        self.source.head_label(),
                        self.source.base_label(),
                    )
                    .into(),
                ),
            ),
            None => (
                format!(
                    "{} vs {} · {n} {files} ·",
                    self.source.head_label(),
                    self.source.base_label(),
                ),
                adds,
                dels,
                None,
            ),
        };
        let (lead, title, trail) = match parts {
            Some(FileParts { lead, path, trail }) => (lead, path, trail),
            None => (
                Vec::new(),
                div()
                    .min_w_0()
                    .max_w(px(320.))
                    .text_size(m.text_md)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text.hsla())
                    .truncate()
                    .child(self.source.title())
                    .into_any_element(),
                Vec::new(),
            ),
        };
        div()
            .id("diff-header")
            .test_support()
            .flex()
            .flex_none()
            // What doesn't fit wraps, rather than leave the view.
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .gap_y_1()
            .min_h(m.header_height)
            .px_3()
            .py(px(4.))
            .border_b_1()
            .border_color(p.border.hsla())
            .children(lead)
            .child(title)
            .child(
                div()
                    .id("diff-summary")
                    .test_support()
                    .flex_1()
                    .min_w(px(80.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                    })
                    .child(div().flex_none().child(facts))
                    .child(
                        div()
                            .flex_none()
                            .font_family(m.font_mono.clone())
                            .text_color(p.green.hsla())
                            .child(format!("+{adds}")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(m.font_mono.clone())
                            .text_color(p.rose.hsla())
                            .child(format!("−{dels}")),
                    )
                    .children(summaries.into_iter().enumerate().map(|(i, s)| {
                        let tip = s.clone();
                        div()
                            .id(("diff-summary-extra", i))
                            .test_support()
                            .min_w_0()
                            .truncate()
                            .child(format!("· {s}"))
                            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                    })),
            )
            .child(stepper)
            .child(toggle)
            .children(extra)
            .children(trail)
    }

    /// The shown file's header parts: before its path (the viewed mark and
    /// the change letter, without a file list), the path, and after it (its
    /// badges, the overlays' actions, discard and stage of the selected
    /// lines). The file row over the code draws them, or, without a file
    /// list, the view's header row.
    fn file_parts(&self, f: &SourceFile, window: &mut Window, cx: &mut Context<Self>) -> FileParts {
        let actions: Vec<AnyElement> = self
            .overlays
            .iter()
            .filter_map(|o| o.file_actions(&f.path, window, cx))
            .collect();
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let name = f.path.rsplit('/').next().unwrap_or(&f.path);
        let staging = self.source.staging();
        let stage_lines = self
            .selection
            .as_ref()
            .zip(self.file_diff(&f.path))
            .map(|(r, d)| patch::selection(d, r))
            .filter(|s| !s.removed.is_empty() || !s.added.is_empty());
        let mut lead: Vec<AnyElement> = Vec::new();
        // Without a file list, its viewed mark and its badges come here
        // (#1170).
        if !self.file_list {
            let ix = self
                .files
                .iter()
                .position(|g| g.path == f.path)
                .unwrap_or(0);
            let path = f.path.clone();
            let word = self.source.viewed_word();
            let tip: SharedString = if self.file_viewed(f) {
                format!("Marked {word}").into()
            } else {
                format!("Mark {word}").into()
            };
            lead.push(
                viewed_box(("diff-viewed", ix), self.file_viewed(f), cx)
                    .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_viewed(&path, cx)))
                    .into_any_element(),
            );
        }
        lead.push(glyph::render(name, cx).into_any_element());
        let full = match &f.orig_path {
            Some(orig) => format!("{orig} → {}", f.path),
            None => f.path.clone(),
        };
        let tip = full.clone();
        // The name in semibold, its folder before it in the regular weight
        // and subtle colour (#1225); the folder gives way first. A rename
        // shows both paths whole.
        let (folder, shown) = match (&f.orig_path, f.path.rsplit_once('/')) {
            (None, Some((dir, file))) => (Some(format!("{dir}/")), file.to_owned()),
            _ => (None, full),
        };
        let path = div()
            .id("diff-path")
            .test_support()
            .flex()
            .flex_shrink_1()
            .min_w(px(60.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(if self.file_list {
                m.text_md
            } else {
                m.text_title
            })
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .children(folder.map(|d| {
                div()
                    .flex_shrink_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(p.text_subtle.hsla())
                    .child(d)
            }))
            .child(
                div()
                    .flex_shrink_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text.hsla())
                    .child(shown),
            )
            .into_any_element();
        let mut trail: Vec<AnyElement> = Vec::new();
        let badges = if self.file_list {
            Vec::new()
        } else {
            self.file_badges(&f.path, cx)
        };
        if !badges.is_empty() {
            trail.push(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .text_size(m.text_xs)
                    .children(badges)
                    .into_any_element(),
            );
        }
        trail.extend(actions);
        if let Some(lines) = stage_lines.clone().filter(|_| self.source.can_discard()) {
            let n = lines.removed.len() + lines.added.len();
            trail.push(
                button_frame(ButtonKind::Raised, false, cx)
                    .id("diff-discard-lines")
                    .test_support()
                    .text_color(p.rose.hsla())
                    .child(format!(
                        "Discard {n} {}…",
                        if n == 1 { "line" } else { "lines" }
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_discard_selection(cx);
                    }))
                    .into_any_element(),
            );
        }
        if let Some((staging, lines)) = staging.zip(stage_lines) {
            let n = lines.removed.len() + lines.added.len();
            let verb = match staging {
                Staging::Stage => "Stage",
                Staging::Unstage => "Unstage",
            };
            trail.push(
                button_frame(ButtonKind::Raised, false, cx)
                    .id("diff-stage-lines")
                    .test_support()
                    .child(format!(
                        "{verb} {n} {}",
                        if n == 1 { "line" } else { "lines" }
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.stage_selection(cx)))
                    .into_any_element(),
            );
        }
        FileParts { lead, path, trail }
    }

    /// One row of the file list.
    fn render_file_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let f = &self.files[i];
        let selected = self.selected.as_deref() == Some(f.path.as_str());
        let is_viewed = self.file_viewed(f);
        let label = self.labels.get(i).cloned().unwrap_or_default();
        let badges: Vec<AnyElement> = self
            .overlays
            .iter()
            .filter_map(|o| o.file_badge(&f.path, cx))
            .collect();
        let path = f.path.clone();
        let toggle_path = f.path.clone();
        let letter = f.change.letter();
        let letter_color = match f.change {
            FileChange::Added => p.green,
            FileChange::Deleted => p.rose,
            FileChange::Untracked => p.text_subtle,
            FileChange::TypeChanged => p.lavender,
            _ => p.sand,
        };
        let checkbox = viewed_box(("diff-viewed", i), is_viewed, cx).on_click(cx.listener(
            move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_viewed(&toggle_path, cx);
            },
        ));
        let full = match &f.orig_path {
            Some(orig) => format!("{orig} → {}", f.path),
            None => f.path.clone(),
        };
        // One line (#1170): the change letter, the name, the overlays'
        // badges, the counts and the viewed mark; the path in the tooltip.
        // The selected row is a plain fill (#1225); the viewed mark leads,
        // as on the board.
        coqo_ui::widgets::list_row(("diff-file", i), cx)
            .test_support()
            .w_full()
            .rounded(px(8.))
            .cursor_pointer()
            .map(|d| {
                if selected {
                    d.bg(p.surface_selected.hsla())
                } else {
                    d.hover(|d| d.bg(p.surface.hsla()))
                }
            })
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(full.clone(), cx))
            .child(checkbox)
            .child(
                div()
                    .w(px(10.))
                    .flex_none()
                    .font_family(m.font_mono.clone())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(letter_color.hsla())
                    .child(letter.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(if is_viewed {
                        p.text_muted.hsla()
                    } else {
                        p.text.hsla()
                    })
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .text_size(m.text_xs)
                    .children(badges)
                    .child(file_stats(f, cx)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_file(&path, cx);
                window.focus(&this.viewer.focus_handle(cx), cx);
            }))
            .into_any_element()
    }

    /// Fold or unfold the files list, as the user asked.
    fn set_files_folded(&mut self, folded: bool, cx: &mut Context<Self>) {
        let mut c = self.files_fold.get();
        c.set(folded);
        self.files_fold.set(c);
        cx.notify();
    }

    /// The folded files list: a slim strip with the button that unfolds it.
    fn render_folded_files(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let (viewed, total) = self.viewed_count();
        div()
            .id("diff-files-folded")
            .test_support()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .p(px(6.))
            .border_r_1()
            .border_color(p.border.hsla())
            .child(collapse::toggle(
                "diff-files-unfold",
                Fold::Side,
                true,
                cx.listener(|this, _, _, cx| this.set_files_folded(false, cx)),
                cx,
            ))
            .child(
                div()
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(format!("{viewed}/{total}")),
            )
            .into_any_element()
    }

    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let (viewed, total) = self.viewed_count();
        let notes: Vec<AnyElement> = self
            .overlays
            .iter()
            .filter_map(|o| o.files_note(cx))
            .collect();
        div()
            .id("diff-files")
            .test_support()
            .w(self.files_width.get())
            .min_w(self.files_width.min())
            .flex_shrink_1()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p_2()
            .border_r_1()
            .border_color(p.border.hsla())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .h(px(26.))
                    .pr_1()
                    .child(section_label("Files", cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .id("diff-viewed-count")
                                    .test_support()
                                    .text_size(m.text_label)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_subtle.hsla())
                                    .child(format!(
                                        "{viewed} of {total} {}",
                                        self.source.viewed_word()
                                    )),
                            )
                            .child(collapse::toggle(
                                "diff-files-fold",
                                Fold::Side,
                                false,
                                cx.listener(|this, _, _, cx| this.set_files_folded(true, cx)),
                                cx,
                            )),
                    ),
            )
            .child(
                div()
                    .id("diff-file-list")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    // Only the rows in view are built, so a list of thousands
                    // of files costs the same per frame as a short one.
                    .child(
                        uniform_list(
                            "diff-file-rows",
                            self.files.len(),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .map(|i| this.render_file_row(i, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.file_scroll)
                        .size_full(),
                    ),
            )
            .children(notes)
    }

    fn render_main(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let message = |id: &'static str, text: String, color: coqo_ui::Rgb| {
            div()
                .id(id)
                .test_support()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(m.text_sm)
                .text_color(color.hsla())
                .child(text)
                .into_any_element()
        };
        let body = match &self.status {
            Status::Loading => message("diff-loading", "Loading…".into(), p.text_subtle),
            Status::Failed(err) => message("diff-failed", err.clone(), p.rose),
            Status::Ready if self.files.is_empty() => {
                message("diff-empty", "No changes".into(), p.text_subtle)
            }
            Status::Ready => match self.selected.as_ref().and_then(|s| self.current(s)) {
                None => match self
                    .selected
                    .as_ref()
                    .and_then(|s| Some((s, self.deferral(s)?)))
                {
                    Some((path, why)) => self.render_deferred(path, why, cx),
                    None => message("diff-loading", "Loading…".into(), p.text_subtle),
                },
                Some(Loaded::Failed(err)) => {
                    let path = self.selected.clone().unwrap_or_default();
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .child(message("diff-failed", err.clone(), p.rose))
                        .child(
                            button("diff-retry", "Try again", ButtonKind::Raised, cx)
                                .test_support()
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.retry_file(&path, cx)),
                                ),
                        )
                        .into_any_element()
                }
                Some(Loaded::Diff { diff, .. }) if diff.binary => {
                    message("diff-binary", "Binary file differs".into(), p.text_subtle)
                }
                Some(Loaded::Diff { diff, .. }) if diff.hunks.is_empty() => {
                    message("diff-no-lines", "No line changes".into(), p.text_subtle)
                }
                Some(Loaded::Diff { diff, .. }) => self.render_body(diff, window, cx),
            },
        };
        let file = self
            .selected
            .as_ref()
            .and_then(|s| self.files.iter().find(|f| &f.path == s))
            .cloned();
        // The file row over the code: one fixed row on a hairline (board
        // Next-Skeleton). Without a file list and with the view's own
        // header, the header row carries it instead (board Next-Git).
        let merged = !self.file_list && self.own_header;
        let header = file.filter(|_| !merged).map(|f| {
            let FileParts { lead, path, trail } = self.file_parts(&f, window, cx);
            header_row(cx)
                .gap(px(10.))
                .px_4()
                .text_size(m.text_md)
                .children(lead)
                .child(path)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .gap(px(4.))
                        .text_size(px(12.))
                        .child(
                            div()
                                .text_color(p.green.hsla())
                                .child(format!("+{}", f.additions)),
                        )
                        .child(
                            div()
                                .text_color(p.rose.hsla())
                                .child(format!("−{}", f.deletions)),
                        ),
                )
                .child(div().flex_1())
                .children(trail)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .child(
                            div()
                                .text_color(p.text_subtle.hsla())
                                .child(self.source.base_label()),
                        )
                        .child(div().text_color(p.text_subtle.hsla()).child("→"))
                        .child(
                            div()
                                .text_color(p.text_muted.hsla())
                                .child(self.source.head_label()),
                        ),
                )
        });
        let file = self
            .selected
            .as_ref()
            .and_then(|s| self.files.iter().find(|f| &f.path == s));
        let error = self.error.clone().map(|err| {
            div()
                .id("diff-error")
                .test_support()
                .mx_3()
                .mb_2()
                .px_3()
                .py_2()
                .rounded(px(10.))
                .bg(p.rose.alpha(0.12))
                .text_size(m.text_sm)
                .text_color(p.rose.hsla())
                .cursor_pointer()
                .child(err)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.error = None;
                    cx.notify();
                }))
        });
        let mut hints: Vec<SharedString> = Vec::new();
        if let Some(s) = self.source.staging() {
            let verb = match s {
                Staging::Stage => "stage",
                Staging::Unstage => "unstage",
            };
            hints.push(
                if self.source.can_discard() {
                    format!(
                        "Drag line numbers to select lines to {verb} or discard, or use a hunk's button to {verb}"
                    )
                } else {
                    format!("Drag line numbers to select lines, or use a hunk's button, to {verb}")
                }
                .into(),
            );
        }
        hints.extend(self.overlays.iter().filter_map(|o| o.hint(cx)));
        let hint = (file.is_some() && !hints.is_empty()).then(|| {
            div()
                .id("diff-hint")
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .mx_4()
                .my_2()
                .text_size(px(12.))
                .text_color(p.text_subtle.hsla())
                .child(div().flex_1().h(px(1.)).bg(p.surface.hsla()))
                .child(hints.join(" · "))
                .child(div().flex_1().h(px(1.)).bg(p.surface.hsla()))
        });
        // Without a file list, the overlays' notes under it go under the
        // body (#1170).
        let notes: Vec<AnyElement> = if self.file_list {
            Vec::new()
        } else {
            self.overlays
                .iter()
                .filter_map(|o| o.files_note(cx))
                .collect()
        };
        let has_notes = !notes.is_empty();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(p.panel.hsla())
            .overflow_hidden()
            .children(header)
            .children(
                self.pending_discard
                    .as_ref()
                    .filter(|d| self.selected.as_ref() == Some(&d.path))
                    .map(|d| self.render_discard(d, cx)),
            )
            .children(error)
            // The code runs flush under the header's hairline: no card.
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(body),
            )
            .children(hint)
            .when(has_notes, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .flex_col()
                        .gap(px(6.))
                        .mx_3()
                        .mb_3()
                        .children(notes),
                )
            })
            .into_any_element()
    }

    /// A huge or generated file: say so, and load it on request.
    fn render_deferred(
        &self,
        path: &str,
        why: large::Deferral,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let path = path.to_owned();
        div()
            .id("diff-deferred")
            .test_support()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .text_size(m.text_sm)
            .text_color(p.text_subtle.hsla())
            .child(why.message())
            .child(
                button("diff-load", "Load diff", ButtonKind::Raised, cx)
                    .test_support()
                    .on_click(cx.listener(move |this, _, _, cx| this.load_file(&path, cx))),
            )
            .into_any_element()
    }

    fn render_body(&self, diff: &FileDiff, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let path = diff.path.as_str();
        // Who draws each marker: the view's staging buttons, or an overlay.
        #[derive(Clone, Copy)]
        enum Owner {
            Stage(usize),
            Overlay(usize),
        }
        let mut owners: HashMap<ElementId, Owner> = HashMap::new();
        let mut markers = Vec::new();
        if let Some(staging) = self.source.staging() {
            let label = match staging {
                Staging::Stage => "Stage hunk",
                Staging::Unstage => "Unstage hunk",
            };
            for (i, h) in self.hunks().iter().enumerate() {
                let id = ElementId::from(("diff-stage-hunk", i));
                owners.insert(id.clone(), Owner::Stage(i));
                markers.push(GutterMarker {
                    id,
                    at: h.first.clone(),
                    label: label.into(),
                });
            }
        }
        let mut slots = Vec::new();
        let mut slot_owners: HashMap<ElementId, usize> = HashMap::new();
        let mut tints = Vec::new();
        for (i, overlay) in self.overlays.iter().enumerate() {
            for marker in overlay.markers(path, diff, cx) {
                owners.insert(marker.id.clone(), Owner::Overlay(i));
                markers.push(marker);
            }
            for slot in overlay.slots(path, diff, cx) {
                slot_owners.insert(slot.id.clone(), i);
                slots.push(slot);
            }
            tints.extend(overlay.tints(path, diff, cx));
        }
        let overlays: Rc<[Rc<dyn DiffOverlay>]> = self.overlays.clone().into();
        let view = cx.entity().downgrade();
        let staging = self.source.staging();
        let marker_overlays = overlays.clone();
        let mut body = DiffBody::new(&self.viewer)
            .size_full()
            .tints(tints)
            .markers(markers, move |marker, window, cx| {
                match owners.get(&marker.id).copied() {
                    Some(Owner::Stage(ix)) => {
                        stage_button(&marker.id, ix, staging, view.clone(), cx)
                    }
                    Some(Owner::Overlay(i)) => marker_overlays[i].render_marker(marker, window, cx),
                    None => div().into_any_element(),
                }
            });
        if !slots.is_empty() {
            let slot_overlays = overlays.clone();
            body = body.slots(slots, move |slot, window, cx| {
                match slot_owners.get(&slot.id) {
                    Some(i) => slot_overlays[*i].render_slot(slot, window, cx),
                    None => div().into_any_element(),
                }
            });
        }
        if let Some(adder) = overlays.iter().find(|o| o.wants_add()).cloned() {
            body = body.on_add(move |range, window, cx| adder.on_add(range, window, cx));
        }
        body.into_any_element()
    }
}

/// A hunk's stage (or unstage) button in the gutter lane.
fn stage_button(
    id: &ElementId,
    ix: usize,
    staging: Option<Staging>,
    view: WeakEntity<DiffView>,
    cx: &App,
) -> AnyElement {
    let p = &cx.tokens().palette;
    let sign = match staging {
        Some(Staging::Unstage) => "−",
        _ => "+",
    };
    div()
        .id(id.clone())
        .test_support()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.sage.hsla())
        .cursor_pointer()
        .hover(|d| d.bg(p.surface_strong.hsla()))
        .child(sign)
        .on_click(move |_, _, cx| {
            view.update(cx, |this, cx| this.stage_hunk(ix, cx)).ok();
        })
        .into_any_element()
}

/// A file's "viewed" mark: a 16 px box, or a `sage` one with a check once
/// viewed. The caller adds the click. The file list, the shown file's header
/// in a view without a list, and the Git pane's rows (#1170) use it.
pub fn viewed_box(
    id: impl Into<ElementId>,
    viewed: bool,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let t = cx.tokens();
    let p = &t.palette;
    // A 16 px box in a 22 px hit box, so it is easy to hit.
    let mark = div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .map(|d| {
            if viewed {
                d.bg(p.sage.hsla())
                    .child(icon(Icon::Check, px(12.), p.ground.hsla()))
            } else {
                d.border_1().border_color(p.border_strong.hsla())
            }
        });
    div()
        .id(id)
        .test_support()
        .size(t.metrics.icon_button_sm)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(mark)
}

/// A file's counts: `+a` in `green` and `−d` in `rose` (only those that
/// aren't zero), or "binary".
pub fn file_stats(f: &SourceFile, cx: &App) -> Div {
    stats(f.additions, f.deletions, f.binary, cx)
}

/// [`file_stats`] from the numbers.
pub fn stats(additions: u32, deletions: u32, binary: bool, cx: &App) -> Div {
    let p = &cx.tokens().palette;
    if binary {
        return div().text_color(p.text_subtle.hsla()).child("binary");
    }
    div()
        .flex()
        .flex_none()
        .gap(px(4.))
        .when(additions > 0, |d| {
            d.child(
                div()
                    .text_color(p.green.hsla())
                    .child(format!("+{additions}")),
            )
        })
        .when(deletions > 0, |d| {
            d.child(
                div()
                    .text_color(p.rose.hsla())
                    .child(format!("−{deletions}")),
            )
        })
}

/// The header's file stepper (#1170): previous, "2 of 4", next. It moves
/// between files as `Shift J` / `Shift K` do; the tooltip of the position
/// says how many files are viewed.
pub fn stepper(view: &Entity<DiffView>, cx: &App) -> AnyElement {
    stepper_of(view.read(cx), view.downgrade(), cx)
}

fn stepper_of(v: &DiffView, view: WeakEntity<DiffView>, cx: &App) -> AnyElement {
    let (at, total) = v.position();
    let (viewed, _) = v.viewed_count();
    let word = v.source.viewed_word();
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let arrow = |id: &'static str, glyph: Icon, enabled: bool, tip: &'static str, by: isize| {
        let view = view.clone();
        div()
            .id(id)
            .test_support()
            .size(m.icon_button)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .child(icon(
                glyph,
                px(14.),
                if enabled {
                    p.text_muted.hsla()
                } else {
                    p.text_subtle.hsla()
                },
            ))
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip, cx))
            .when(!enabled, |d| d.opacity(0.5))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(p.surface_strong.hsla()))
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.step_file(by, cx)).ok();
                    })
            })
    };
    let first = at.is_none_or(|a| a <= 1);
    let last = at.is_none_or(|a| a >= total);
    let tip: SharedString = format!("{viewed} of {total} {word}").into();
    div()
        .id("diff-stepper")
        .test_support()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .child(arrow(
            "diff-step-previous",
            Icon::ChevronLeft,
            !first,
            "Previous file",
            -1,
        ))
        .child(
            div()
                .id("diff-step-position")
                .test_support()
                .px(px(4.))
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .whitespace_nowrap()
                .child(match at {
                    Some(at) => format!("{at} of {total}"),
                    None => format!("{total} {}", if total == 1 { "file" } else { "files" }),
                })
                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx)),
        )
        .child(arrow(
            "diff-step-next",
            Icon::ChevronRight,
            !last,
            "Next file",
            1,
        ))
        .into_any_element()
}

/// The layout toggle: a segmented control, "Side by side" | "Unified".
pub fn mode_toggle(view: &Entity<DiffView>, cx: &App) -> AnyElement {
    mode_toggle_of(view.read(cx), view.downgrade(), cx)
}

fn mode_toggle_of(v: &DiffView, view: WeakEntity<DiffView>, cx: &App) -> AnyElement {
    let mode = v.viewer.mode(cx);
    let p = &cx.tokens().palette;
    let segment = |id: &'static str, label: &'static str, this_mode: DiffMode| {
        let view = view.clone();
        segment(id, label, mode == this_mode, cx)
            .test_support()
            .on_click(move |_, _, cx| {
                view.update(cx, |v, cx| v.set_mode(this_mode, cx)).ok();
            })
    };
    segmented(p.ground, cx)
        .child(segment("diff-mode-split", "Side by side", DiffMode::Split))
        .child(segment("diff-mode-unified", "Unified", DiffMode::Unified))
        .into_any_element()
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.selected.clone();
        div()
            .id("diff-view")
            .test_support()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NextHunk, _, cx| this.next_hunk(cx)))
            .on_action(cx.listener(|this, _: &PreviousHunk, _, cx| this.previous_hunk(cx)))
            .on_action(cx.listener(|this, _: &NextFile, _, cx| this.next_file(cx)))
            .on_action(cx.listener(|this, _: &PreviousFile, _, cx| this.previous_file(cx)))
            .on_action(cx.listener(move |this, _: &ToggleViewed, _, cx| {
                if let Some(path) = &path {
                    this.toggle_viewed(path, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleMode, _, cx| this.toggle_mode(cx)))
            .relative()
            .child(collapse::probe(
                self.files_fold.clone(),
                cx.entity_id(),
                |size| size.width < FILES_FOLD_BELOW,
            ))
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.tokens().palette.panel.hsla())
            .when(self.own_header, |d| d.child(self.render_header(window, cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .on_drag_move(cx.listener(
                        |this, e: &DragMoveEvent<DraggedFilesEdge>, _, cx| this.resize_files(e, cx),
                    ))
                    .map(|row| {
                        if !self.file_list {
                            return row;
                        }
                        if self.files_fold.get().collapsed() {
                            return row.child(self.render_folded_files(cx));
                        }
                        row.child(self.render_files(cx)).child(
                            edge(
                                "diff-files-handle",
                                Axis::Width,
                                FILES_GRIP,
                                DraggedFilesEdge,
                            )
                            .test_support(),
                        )
                    })
                    .child(self.render_main(window, cx)),
            )
    }
}

/// The files list folds on its own in a view narrower than this (#769).
const FILES_FOLD_BELOW: Pixels = px(760.);

/// The width of the files list's resize handle.
const FILES_GRIP: Pixels = px(10.);

/// The drag payload of the files list's resize handle.
#[derive(Clone, Copy, Debug)]
struct DraggedFilesEdge;

impl coqo_ui::gpui::Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
pub(crate) mod tests;
