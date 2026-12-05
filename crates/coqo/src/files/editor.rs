// SPDX-License-Identifier: Apache-2.0

//! The `file` tab kind: an editor on the daemon's replicated buffer
//! (PLAN §7.1, ADR 0006, ADR 0010).
//!
//! A tab opens the file with `buffer/open`, shows it in a [`CodeEditor`] and
//! drives a [`ClientReplica`]:
//!
//! - **Typing** goes to the replica, which sends `buffer/edit`.
//! - **Changes from elsewhere** (`buffer/changes`: agents, the disk, other
//!   windows and splits) are applied as remote edits, so the cursors stay on
//!   their text and the user's undo history is untouched. They wait while an
//!   IME composition is in progress. Agent and disk changes are tinted for a
//!   moment ([`HIGHLIGHT_FOR`]): sage for an agent, peach for another program,
//!   sand when they overlapped unsaved edits.
//! - **Undo / redo** are the replica's: they revert only this tab's own edits.
//! - **Save** (`Ctrl S` / `Cmd S`) waits for the tab's edits to be
//!   acknowledged, then sends `buffer/save`. A file that changed on disk in
//!   the meantime (`SAVE_CONFLICT`) shows a bar: overwrite it, or reload it
//!   and drop the unsaved edits.
//! - **Reconnects** resubscribe from the last revision and resend the change
//!   in flight; when the daemon can't replay (`RESUME_GAP`), forgot the
//!   buffer (`UNKNOWN_BUFFER`) or rejected an edit, the tab reopens the
//!   buffer with the same replica id and resyncs.
//! - **Closing** the tab sends `buffer/close`.
//!
//! - **Questions** pinned to the file (PLAN §7.5, [`crate::questions`]):
//!   a marker on each anchored line, and the question's popover anchored to
//!   it (a click on the marker, F8, the Questions pane, a chat card). After
//!   `buffer/open` the tab lists its file's questions again, so their ranges
//!   are of the open buffer.
//! - **Walkthrough steps** (#100, [`crate::walkthrough`]): the player sets
//!   numbered step markers ([`FileEditor::set_step_marks`]) and shows its
//!   step popover at a step's lines ([`FileEditor::show_step`]). A question
//!   popover opened meanwhile takes the overlay; closing it brings the step
//!   back. Every other file tab shows the steps of the workspace's active
//!   walkthroughs itself, with the step popover in place (#260, `steps`).
//! - **Review threads** (#258, [`threads`]): a marker on each thread pinned
//!   to the work tree's version of the file, and the diff's thread card in
//!   place on a click, with "Open in diff". "Add review comment"
//!   (`Ctrl/Cmd+Shift+M`, or Alt-click on the ask button) opens the diff's
//!   composer under the selected lines (#311).
//! - **Markers on one line** stack ([`coqo_ui::editor::CodeMarker`]); which
//!   one shows is [`layer`]'s order.
//!
//! Binary, non-UTF-8 and very large files show a message instead.

use std::{
    collections::VecDeque,
    ops::Range,
    time::{Duration, Instant},
};

use coqo_buffers::{ClientReplica, ReplicaError, Rope, UndoGrouping, diff};
use coqo_protocol::methods::{
    buffer::{
        self, BufferChange, BufferId, ChangesParams, CloseParams, EditParams, EditRejected,
        OpenParams, OpenResult, OriginKind, ReplicaId, SaveParams, TextEdit,
    },
    codes,
    fs::{self, EntryKind, FileTooLarge, PathParams, ReadParams},
    lsp as lspm,
    workspace::{RootId, WorkspaceId},
};
use coqo_protocol::{ErrorObject, Sequenced, codes as ProtocolCodes};
use coqo_ui::{
    ActiveTokens as _, Rgb,
    dock::{AnyTab, TabItem},
    editor::{
        self, AskClicked, CodeEditor, CodeMarker, EditOrigin, EditorEdits, HistoryAction,
        MarkerClicked, OverlayAnchor,
    },
    gpui::{
        AnyElement, AnyView, App, AppContext as _, Context, ElementId, Entity, EventEmitter,
        FocusHandle, Focusable as _, FontWeight, Hsla, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
        Subscription, Task, Window, div, px,
    },
    serde_json::{Value, json},
    text::{MarkdownHost, markdown_document},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, raised},
};

use super::navigation::{
    Breadcrumbs, FoldAll, FoldImports, OutlinePanel, OutlineToggled, PreviewSelected,
    ToggleOutline, UnfoldAll,
};
use super::ops::{self, FileEvent, FileEvents};
use super::preview::{self, LinkTarget, PreviewMode};
use crate::{
    daemon::{Daemon, DaemonError, DaemonEvent, EventStream, ServerNotification},
    questions::{
        self, AskAboutCode, QuestionsEvent, WorkspaceQuestions,
        ask::{AskEvent, AskPopover},
        popover::{PopoverEvent, QuestionPopover},
    },
    workspace::{KnownWorkspaces, Workspaces, WorkspacesEvent},
};
use coqo_protocol::methods::questions::{Question, QuestionId, QuestionStatus};

mod blame;
pub mod nav;
pub mod problems;
mod steps;
pub mod threads;

/// Which marker shows when several start on one line (#260): the highest
/// [`CodeMarker::priority`]. What waits on the user comes first, then what
/// others wrote for them, then the user's own notes.
pub mod layer {
    /// A question an agent is blocked on.
    pub const WAITING: u8 = 50;
    /// An agent's question or note.
    pub const QUESTION: u8 = 40;
    /// A review thread, pending or open (#258).
    pub const REVIEW_THREAD: u8 = 30;
    /// A walkthrough step.
    pub const STEP: u8 = 20;
    /// A finding an agent wrote as text and the chat pinned as a note
    /// (#345). Below what anyone made on purpose, above only a resolved
    /// thread: there can be many of them, and they must never hide a
    /// question, a review thread, a walkthrough step or the user's own
    /// thread on the same line.
    pub const FINDING: u8 = 8;
    /// A thread the user started by asking about code (#229).
    pub const OWN_THREAD: u8 = 10;
    /// A resolved review thread (#258).
    pub const RESOLVED_THREAD: u8 = 5;
}

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    file_editor,
    [
        /// Save the file.
        Save,
    ]
);

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "file";

/// Files larger than this open as a message, not in the editor.
pub const MAX_EDITOR_BYTES: u64 = fs::DEFAULT_READ_LIMIT;
/// How long agent and disk changes stay tinted.
pub const HIGHLIGHT_FOR: Duration = Duration::from_millis(2_500);
/// Typing within this long of the previous keystroke, at the same place,
/// joins its undo step.
const UNDO_GROUP_WINDOW: Duration = Duration::from_millis(800);
/// How often held remote changes check whether a composition ended.
const COMPOSITION_POLL: Duration = Duration::from_millis(30);
/// How long typing pauses before the language server's outline is asked
/// again.
const OUTLINE_QUIET: Duration = Duration::from_millis(300);

pub(crate) const KEY_CONTEXT: &str = "FileEditor";

#[cfg(target_os = "macos")]
const SAVE_KEY: &str = "cmd-s";
#[cfg(not(target_os = "macos"))]
const SAVE_KEY: &str = "ctrl-s";

/// Bind the file tab's keys.
pub fn init(cx: &mut App) {
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new("file.save", "Save", "File", Save)
                .key(SAVE_KEY)
                .context(KEY_CONTEXT),
        ],
    );
    super::navigation::init(cx);
    problems::init(cx);
}

/// What the tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Loading,
    /// The editor.
    Text,
    Binary {
        size: u64,
    },
    TooLarge {
        size: u64,
        limit: u64,
    },
    Missing,
    Error(String),
}

/// The bar above the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// `buffer/save` found the file changed on disk; the change was merged
    /// into the buffer.
    SaveConflict,
    /// Saving failed.
    SaveFailed(String),
    /// The file was deleted from the tree while it had unsaved edits: they
    /// stay here, and saving writes the file again.
    Deleted,
}

/// How opening the file went.
enum Opened {
    Buffer(OpenResult),
    Message(Content),
    Failed(DaemonError),
}

/// Tests: while set, a tab's open holds its outcome back until
/// [`FileEditor::release_open`], so the tab stays loading.
#[cfg(test)]
pub struct HoldOpens;

#[cfg(test)]
impl coqo_ui::gpui::Global for HoldOpens {}

/// The open buffer behind a text tab.
struct Session {
    replica: ClientReplica,
    editor: Entity<CodeEditor>,
    /// The breadcrumb bar and the outline panel (#194).
    crumbs: Entity<Breadcrumbs>,
    outline: Entity<OutlinePanel>,
    _edits: Subscription,
    _markers: Subscription,
    _ask: Subscription,
    _outline_toggle: Subscription,
}

/// Markers per question: one per anchor, `question * MARKERS_PER_QUESTION +
/// anchor`.
const MARKERS_PER_QUESTION: u64 = 16;

/// Marker ids from here on are walkthrough steps' ([`StepMark`]); below
/// are questions'.
pub const STEP_MARKER_BASE: u64 = 1 << 62;

/// The fill of the active step's lines and the strength of its outline (#529).
const STEP_BAND: f32 = 0.08;
const STEP_OUTLINE: f32 = 0.6;

/// A walkthrough step's marker (#100): a numbered badge on its lines.
#[derive(Clone, Debug, PartialEq)]
pub struct StepMark {
    /// At least [`STEP_MARKER_BASE`].
    pub id: u64,
    /// 0-based, `end` exclusive, as the daemon resolved them.
    pub lines: Range<u32>,
    pub color: Hsla,
    /// The step's number.
    pub label: SharedString,
    /// Of the active step (#529): drawn as a clear range, a band and an
    /// outline in `color`. The others show their badge and bar only.
    pub active: bool,
}

/// A step marker was clicked (its id).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepMarkerClicked(pub u64);

/// The walkthrough player's popover, shown at a step's marker; also a
/// review thread's card (#258) and composer (#311).
struct StepOverlay {
    view: AnyView,
    /// The marker it points at; else at `lines`, else at the top.
    marker: Option<u64>,
    /// The lines it points at without a marker (0-based, `end` exclusive).
    lines: Option<Range<usize>>,
    /// Scroll the marker near the top and put the cursor there once placed.
    reveal: bool,
    /// Put the keyboard here once placed.
    focus: Option<FocusHandle>,
    /// Placed in the editor.
    placed: bool,
}

/// A question to show once the file is open.
#[derive(Clone, Copy, Debug)]
struct PendingQuestion {
    id: QuestionId,
    focus: bool,
    reveal: bool,
}

/// A file tab.
pub struct FileEditor {
    workspace: WorkspaceId,
    root: RootId,
    path: String,
    content: Content,
    session: Option<Session>,
    focus: FocusHandle,
    /// Bumped per `buffer/changes` subscription; events of older ones are
    /// dropped.
    stream: u64,
    /// Remote changes waiting for an IME composition to end.
    held: VecDeque<BufferChange>,
    /// When and where the last typed edit ended, for undo grouping.
    last_typed: Option<(Instant, usize)>,
    /// A save waiting for this tab's edits to be acknowledged (`true`:
    /// force).
    pending_save: Option<bool>,
    saving: bool,
    /// The pending save's format-on-save step ran (#50).
    formatted: bool,
    formatting: bool,
    notice: Option<Notice>,
    /// The buffer must be reopened and resynced (after a reconnect, a
    /// rejected edit, …) and that hasn't succeeded yet.
    resync_pending: bool,
    /// Another open was asked for while one was in flight.
    open_queued: bool,
    /// The file was deleted while an open was in flight: its outcome is
    /// stale (a buffer it got is closed again).
    open_cancelled: bool,
    /// An open's outcome held back by [`HoldOpens`].
    #[cfg(test)]
    held_open: Option<Option<Opened>>,
    /// A reveal waiting for the file to open.
    pending_reveal: Option<Option<coqo_protocol::methods::editor::Range>>,
    /// A navigation target to reveal once the file opens (#451).
    pending_nav: Option<coqo_protocol::methods::lsp::TextRange>,
    /// The language server's outline being asked for (#451).
    outline_request: Task<()>,
    /// Whether the file's language server was Ready at the last look (its
    /// outline is asked for only then, ADR 0049).
    outline_ready: bool,
    /// The workspace's questions.
    questions: Option<Entity<WorkspaceQuestions>>,
    /// The open question popover.
    popover: Option<(Entity<QuestionPopover>, Subscription)>,
    /// The open ask popover (#229).
    ask: Option<(Entity<AskPopover>, Subscription)>,
    /// A question to show once the file is open (and its markers placed).
    pending_question: Option<PendingQuestion>,
    /// Walkthrough step markers, and the lines each was placed at.
    step_marks: Vec<StepMark>,
    step_placed: std::collections::HashMap<u64, Range<u32>>,
    /// The walkthrough step popover.
    step: Option<StepOverlay>,
    /// The workspace's walkthroughs (#260).
    walkthroughs: Option<Entity<crate::walkthrough::marks::WorkspaceWalkthroughs>>,
    /// A player's own tab: it sets the step markers (#100).
    walkthrough_host: bool,
    /// The active walkthroughs' steps in this file, and the popover of one.
    file_steps: Vec<crate::walkthrough::marks::FileStep>,
    file_step: Option<steps::FileStepPopover>,
    /// The workspace's review threads (#258), this file's markers, the
    /// lines each was placed at, the open card and its state.
    threads: Option<Entity<crate::threads::WorkspaceThreads>>,
    thread_marks: Vec<threads::ThreadMark>,
    thread_placed: std::collections::HashMap<u64, Range<u32>>,
    thread_card: Option<threads::OpenCard>,
    thread_review: Option<Entity<crate::threads::overlay::ReviewState>>,
    /// The composer of a new review thread (#311), and a thread just added
    /// there whose card opens once it is marked.
    thread_composer: Option<threads::OpenComposer>,
    card_pending: Option<coqo_protocol::methods::threads::ThreadId>,
    /// The blame column (#437), and whether it was asked for before the
    /// file opened.
    blame: Option<Entity<crate::git::blame_view::BlameGutter>>,
    blame_wanted: bool,
    /// The outline panel is shown.
    outline_open: bool,
    /// A markdown file's mode: source, rendered or both (#596).
    preview: PreviewMode,
    /// The diagnostic sets given to the editor: server and generation (#498).
    diagnostic_sets: Vec<(String, u64)>,
    /// The servers being asked about the hovered code (#498).
    hover_request: Task<()>,
    _opening: Option<Task<()>>,
    _changes: Option<Task<()>>,
    _saving: Option<Task<()>>,
    _formatting: Option<Task<()>>,
    _reloading: Option<Task<()>>,
    _flushing: Option<Task<()>>,
    _unhighlight: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    /// What follows the open session's editor and the global stores for it;
    /// dropped with the session, so reopening doesn't add them twice.
    _session_subscriptions: Vec<Subscription>,
    /// Lets go of the workspace's diagnostics when the editor is released.
    _problems_hold: Option<Subscription>,
    /// Subscriptions refused in a row, for [`resume_delay`].
    resume_failures: u32,
}

impl std::fmt::Debug for FileEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileEditor")
            .field("workspace", &self.workspace)
            .field("root", &self.root)
            .field("path", &self.path)
            .field("content", &self.content)
            .finish_non_exhaustive()
    }
}

/// How long to wait before subscribing again after `failures` refusals in a
/// row: a second, doubling, up to half a minute.
fn resume_delay(failures: u32) -> Duration {
    Duration::from_secs(1u64 << failures.min(5)).min(Duration::from_secs(30))
}

#[cfg(test)]
mod resume_tests {
    use super::resume_delay;
    use std::time::Duration;

    #[test]
    fn refused_subscriptions_back_off() {
        let secs: Vec<u64> = (0..8).map(|n| resume_delay(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert!(resume_delay(u32::MAX) <= Duration::from_secs(30));
    }
}

/// Recreate a saved file tab (also how a split duplicates one).
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let root = RootId(u32::try_from(state.get("root")?.as_u64()?).ok()?);
    let path = state.get("path")?.as_str()?.to_owned();
    let mode = state
        .get("preview")
        .and_then(Value::as_str)
        .map(PreviewMode::from_name)
        .unwrap_or_default();
    Some(AnyTab::new(cx.new(|cx| {
        let mut tab = FileEditor::new(workspace, root, path, window, cx);
        if preview::is_markdown(tab.file_name()) {
            tab.preview = mode;
        }
        tab
    })))
}

/// The de-duplication key of a file tab.
pub fn key(workspace: &WorkspaceId, root: RootId, path: &str) -> String {
    format!("{workspace}/{root}/{path}")
}

impl FileEditor {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // (Not "recently opened" here: restoring a layout builds tabs too.)
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(
                cx.subscribe_in(&daemon, window, |this, _, event, window, cx| {
                    if *event == DaemonEvent::Connected {
                        this.reconnected(window, cx);
                    }
                }),
            );
            let notifications = daemon.read(cx).notifications();
            subscriptions.push(cx.subscribe_in(
                &notifications,
                window,
                |this, _, note: &ServerNotification, window, cx| this.notified(note, window, cx),
            ));
        }
        if let Some(workspaces) = Workspaces::for_window(window, cx) {
            subscriptions.push(cx.subscribe_in(
                &workspaces,
                window,
                |this, workspaces, event, window, cx| match event {
                    WorkspacesEvent::CurrentChanged => {
                        let ours =
                            workspaces.read(cx).current().map(|w| &w.id) == Some(&this.workspace);
                        if ours && (this.session.is_none() || this.resync_pending) {
                            this.open(window, cx);
                        }
                    }
                    WorkspacesEvent::FsChanged { workspace, changes } => {
                        // The daemon follows the file while it's open; a
                        // message (missing, binary, …) may be stale.
                        if *workspace == this.workspace
                            && changes.root == this.root
                            && this.session.is_none()
                            && (changes.rescan || changes.paths.contains(&this.path))
                        {
                            this.open(window, cx);
                        }
                    }
                },
            ));
        }
        if let Some(events) = FileEvents::global(cx) {
            subscriptions.push(cx.subscribe_in(
                &events,
                window,
                |this, _, event: &FileEvent, window, cx| this.file_event(event, window, cx),
            ));
        }
        subscriptions.push(cx.on_release(|this, cx| this.close(cx)));
        let questions = questions::questions_for(&workspace, cx);
        if let Some(store) = &questions {
            subscriptions.push(cx.subscribe_in(
                store,
                window,
                |this, _, event: &QuestionsEvent, window, cx| {
                    if *event == QuestionsEvent::Changed {
                        this.questions_changed(window, cx);
                    }
                },
            ));
        }
        let walkthroughs = crate::walkthrough::marks::walkthroughs_for(&workspace, cx);
        if let Some(store) = &walkthroughs {
            subscriptions.push(Self::follow_walkthroughs(store, window, cx));
        }
        let threads = crate::threads::threads_for(&workspace, cx);
        if let Some(store) = &threads {
            subscriptions.push(Self::follow_threads(store, window, cx));
        }
        let mut this = Self {
            workspace,
            root,
            path,
            content: Content::Loading,
            session: None,
            focus: cx.focus_handle(),
            stream: 0,
            held: VecDeque::new(),
            last_typed: None,
            pending_save: None,
            saving: false,
            formatted: false,
            formatting: false,
            notice: None,
            resync_pending: false,
            open_queued: false,
            open_cancelled: false,
            #[cfg(test)]
            held_open: None,
            pending_reveal: None,
            pending_nav: None,
            outline_request: Task::ready(()),
            outline_ready: false,
            questions,
            popover: None,
            ask: None,
            pending_question: None,
            step_marks: Vec::new(),
            step_placed: std::collections::HashMap::new(),
            step: None,
            walkthroughs,
            walkthrough_host: false,
            file_steps: Vec::new(),
            file_step: None,
            threads,
            thread_marks: Vec::new(),
            thread_placed: std::collections::HashMap::new(),
            thread_card: None,
            thread_review: None,
            thread_composer: None,
            card_pending: None,
            blame: None,
            blame_wanted: false,
            outline_open: false,
            preview: PreviewMode::default(),
            diagnostic_sets: Vec::new(),
            hover_request: Task::ready(()),
            _opening: None,
            _changes: None,
            _saving: None,
            _formatting: None,
            _reloading: None,
            _flushing: None,
            _unhighlight: None,
            _subscriptions: subscriptions,
            _session_subscriptions: Vec::new(),
            _problems_hold: None,
            resume_failures: 0,
        };
        this.open(window, cx);
        this.walkthroughs_changed(window, cx);
        this.threads_changed(window, cx);
        this
    }

    /// What the tab shows.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn content(&self) -> &Content {
        &self.content
    }

    /// The editor, once the file is open as text.
    pub fn editor(&self) -> Option<&Entity<CodeEditor>> {
        self.session.as_ref().map(|s| &s.editor)
    }

    /// Whether the buffer has unsaved changes.
    pub fn is_dirty(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.replica.is_dirty())
    }

    /// Whether every edit of this tab reached the daemon.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_synced(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.replica.is_synced())
    }

    /// Whether the tab is open with edits the daemon hasn't confirmed yet.
    pub fn has_edits_in_flight(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| !s.replica.is_synced())
    }

    /// The bar above the editor, if any.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// The workspace of the file.
    pub fn workspace(&self) -> &WorkspaceId {
        &self.workspace
    }

    /// The root the path is relative to.
    pub fn root(&self) -> RootId {
        self.root
    }

    /// The file's path, relative to its root.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The buffer text and the editor, once the file is open as text.
    pub fn text_and_editor(&self) -> Option<(&Rope, &Entity<CodeEditor>)> {
        self.session.as_ref().map(|s| (s.replica.text(), &s.editor))
    }

    /// Select `range` and scroll it into view (an agent's `editor/reveal`).
    /// `None` puts the cursor at the top. Waits for the file to open.
    pub fn reveal(
        &mut self,
        range: Option<coqo_protocol::methods::editor::Range>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.as_ref() else {
            self.pending_reveal = Some(range);
            return;
        };
        let bytes = range.map_or(0..0, |r| {
            super::context::byte_range(session.replica.text(), &r)
        });
        session
            .editor
            .update(cx, |editor, cx| editor.reveal(bytes, window, cx));
        cx.notify();
    }

    /// Run `f` on the open editor, if the tab shows one.
    fn with_editor(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CodeEditor, &mut Context<CodeEditor>),
    ) {
        if let Some(session) = &self.session {
            session.editor.update(cx, f);
        }
    }

    /// Show or hide the outline panel.
    pub fn toggle_outline(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.outline_open = !self.outline_open;
        self.sync_outline_toggle(cx);
        cx.notify();
    }

    /// The mode of this tab's preview.
    #[cfg(test)]
    pub fn preview_mode(&self) -> PreviewMode {
        self.preview
    }

    /// Show the file as source, rendered or both. Only markdown has a
    /// preview.
    pub fn set_preview(&mut self, mode: PreviewMode, cx: &mut Context<Self>) {
        let mode = if preview::is_markdown(self.file_name()) {
            mode
        } else {
            PreviewMode::Source
        };
        if self.preview == mode {
            return;
        }
        self.preview = mode;
        self.sync_preview_toggle(cx);
        // The layout saves the mode.
        if let Some(events) = FileEvents::global(cx) {
            let event = FileEvent::ViewChanged {
                workspace: self.workspace.clone(),
                root: self.root,
                path: self.path.clone(),
            };
            events.update(cx, |_, cx| cx.emit(event));
        }
        cx.notify();
    }

    fn sync_preview_toggle(&mut self, cx: &mut Context<Self>) {
        let mode = preview::is_markdown(self.file_name()).then_some(self.preview);
        if let Some(session) = &self.session {
            session
                .crumbs
                .update(cx, |crumbs, cx| crumbs.set_preview(mode, cx));
        }
    }

    /// Wire the preview: the toggle on the bar, and re-rendering with each
    /// edit of the buffer while it shows.
    fn follow_preview(
        &mut self,
        crumbs: &Entity<Breadcrumbs>,
        editor: &Entity<CodeEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_preview_toggle(cx);
        let select = cx.subscribe_in(crumbs, window, |this, _, PreviewSelected(mode), _, cx| {
            this.set_preview(*mode, cx)
        });
        let follow = CodeEditor::observe_state(editor, cx, |this, cx| {
            if this.preview.shows_preview() {
                cx.notify();
            }
        });
        self._session_subscriptions.push(select);
        self._session_subscriptions.push(follow);
    }

    /// The text the preview renders: the buffer's, not the disk's.
    pub fn preview_text(&self, cx: &App) -> Option<String> {
        let session = self.session.as_ref()?;
        Some(session.editor.read(cx).text(cx))
    }

    /// The preview pane: the buffer's text rendered.
    fn render_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let (p, m) = {
            let t = cx.tokens();
            (t.palette.clone(), t.metrics.clone())
        };
        let text = self.preview_text(cx).unwrap_or_default();
        let (workspace, root, path) = (self.workspace.clone(), self.root, self.path.clone());
        let root_dir = KnownWorkspaces::global(cx)
            .and_then(|known| known.read(cx).get(&workspace).cloned())
            .and_then(|info| info.roots.into_iter().find(|r| r.id == root))
            .map(|r| std::path::PathBuf::from(r.path));
        let host = MarkdownHost::default()
            .on_link({
                let (workspace, path) = (workspace.clone(), path.clone());
                move |href, window, cx| {
                    open_preview_link(&workspace, root, &path, href, window, cx);
                }
            })
            .image_path(move |src| preview::resolve_image(root_dir.as_deref()?, &path, src));
        div()
            .id("file-preview")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .px(px(28.))
            .py(px(18.))
            .text_size(m.text_md)
            .text_color(p.text.hsla())
            .child(markdown_document(
                ElementId::Name(
                    format!("file-preview-{}", key(&workspace, root, &self.path)).into(),
                ),
                text,
                &host,
            ))
            .into_any_element()
    }

    fn sync_outline_toggle(&mut self, cx: &mut Context<Self>) {
        let open = self.outline_open;
        if let Some(session) = &self.session {
            session
                .crumbs
                .update(cx, |crumbs, cx| crumbs.set_outline_open(open, cx));
        }
    }

    fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    // ---- the tree's file operations -----------------------------------------

    /// Follow a move or a delete of this file (or a folder holding it).
    fn file_event(&mut self, event: &FileEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FileEvent::Moved {
                workspace,
                root,
                from,
                to,
            } if *workspace == self.workspace && *root == self.root => {
                if let Some(path) = ops::moved_path(&self.path, from, to) {
                    self.moved(path, window, cx);
                }
            }
            FileEvent::Deleted {
                workspace,
                root,
                path,
            } if *workspace == self.workspace
                && *root == self.root
                && ops::is_at_or_under(&self.path, path) =>
            {
                self.deleted(cx);
            }
            FileEvent::Restored {
                workspace,
                root,
                path,
            } if *workspace == self.workspace
                && *root == self.root
                && ops::is_at_or_under(&self.path, path) =>
            {
                self.restored(window, cx);
            }
            _ => {}
        }
    }

    /// The file is now at `path`. The daemon moved its buffer, so the
    /// session carries on; only the path, the title and the language change.
    fn moved(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.path = path;
        self.walkthroughs_changed(window, cx);
        self.threads_changed(window, cx);
        self.blame_moved(cx);
        if let Some(session) = &self.session {
            let path = self.path.clone();
            session
                .crumbs
                .update(cx, |crumbs, cx| crumbs.set_path(path, cx));
            let language = editor::language_for(&self.path, &session.replica.text().to_string());
            session
                .editor
                .update(cx, |editor, cx| editor.set_language(language, cx));
            // The daemon moved the file's questions too (#288), maybe
            // before the tab heard of the move.
            self.sync_markers(cx);
        } else {
            // A message (missing, binary, …) is about the old path.
            self.open(window, cx);
        }
        cx.notify();
    }

    /// The file was deleted. Unsaved edits stay in the tab (saving writes the
    /// file again); a clean tab lets its buffer go and says the file is gone.
    /// A tab still loading ends the same way: the open in flight is stale,
    /// and a buffer it gets is closed again (#312).
    fn deleted(&mut self, cx: &mut Context<Self>) {
        if self.is_dirty() {
            self.notice = Some(Notice::Deleted);
        } else {
            self.close(cx);
            self.open_cancelled = self._opening.is_some();
            self.open_queued = false;
            self.resync_pending = false;
            self.notice = None;
            self.content = Content::Missing;
        }
        cx.notify();
    }

    /// A delete was undone: the file is back. Unsaved edits stay; a tab that
    /// said the file was gone opens it again.
    fn restored(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.notice == Some(Notice::Deleted) {
            self.notice = None;
        }
        if self.session.is_none() && self.content == Content::Missing {
            self.content = Content::Loading;
            self.open(window, cx);
        }
        cx.notify();
    }

    fn daemon(cx: &App) -> Option<Entity<Daemon>> {
        Daemon::global(cx).filter(|d| d.read(cx).is_connected())
    }

    // ---- opening ----------------------------------------------------------

    /// Open the buffer (or reopen it with the same replica, to resync).
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._opening.is_some() {
            self.open_queued = true;
            return;
        }
        if Self::daemon(cx).is_none() {
            return;
        }
        let path = PathParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
        };
        let params = OpenParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            replica: self.session.as_ref().map(|s| s.replica.replica().clone()),
        };
        let first = self.session.is_none();
        self._opening = Some(cx.spawn_in(window, async move |this, cx| {
            let outcome = async {
                if first {
                    // Keep very large files and folders out of the editor.
                    let stat = this
                        .update(cx, |_, cx| {
                            Self::daemon(cx).map(|d| d.read(cx).request::<fs::Stat>(path))
                        })
                        .ok()
                        .flatten()?;
                    match stat.await {
                        Ok(stat) if stat.kind != EntryKind::File => {
                            return Some(Opened::Failed(DaemonError::Rpc(ErrorObject::new(
                                codes::NOT_A_FILE,
                                "not a file",
                            ))));
                        }
                        Ok(stat) if stat.size > MAX_EDITOR_BYTES => {
                            return Some(Opened::Message(Content::TooLarge {
                                size: stat.size,
                                limit: MAX_EDITOR_BYTES,
                            }));
                        }
                        Ok(_) => {}
                        Err(e) => return Some(Opened::Failed(e)),
                    }
                }
                let open = this
                    .update(cx, |_, cx| {
                        Self::daemon(cx).map(|d| d.read(cx).request::<buffer::Open>(params))
                    })
                    .ok()
                    .flatten()?;
                Some(match open.await {
                    Ok(open) => Opened::Buffer(open),
                    Err(e) => Opened::Failed(e),
                })
            };
            let outcome = outcome.await;
            this.update_in(cx, |this, window, cx| {
                #[cfg(test)]
                if cx.has_global::<HoldOpens>() {
                    this.held_open = Some(outcome);
                    cx.notify();
                    return;
                }
                this.open_done(outcome, window, cx);
            })
            .ok();
        }));
    }

    /// The open in flight finished.
    fn open_done(&mut self, outcome: Option<Opened>, window: &mut Window, cx: &mut Context<Self>) {
        self._opening = None;
        if std::mem::take(&mut self.open_cancelled) {
            // The file was deleted meanwhile; the tab says so already.
            if let Some(Opened::Buffer(open)) = outcome {
                Self::close_buffer(open.buffer, open.replica, cx);
            }
        } else {
            match outcome {
                Some(Opened::Buffer(open)) => self.opened(open, window, cx),
                Some(Opened::Message(content)) => self.show(content, cx),
                Some(Opened::Failed(e)) => self.open_failed(e, cx),
                // The connection dropped; `reconnected` opens again.
                None => {}
            }
        }
        if std::mem::take(&mut self.open_queued) {
            self.open(window, cx);
        }
    }

    /// Whether an open is in flight.
    #[cfg(test)]
    pub fn is_opening(&self) -> bool {
        self._opening.is_some()
    }

    /// Whether an open's outcome is held back by [`HoldOpens`].
    #[cfg(test)]
    pub fn holds_open(&self) -> bool {
        self.held_open.is_some()
    }

    /// The buffer an open held back by [`HoldOpens`] got, if any.
    #[cfg(test)]
    pub fn held_buffer(&self) -> Option<(BufferId, ReplicaId)> {
        match &self.held_open {
            Some(Some(Opened::Buffer(open))) => Some((open.buffer, open.replica.clone())),
            _ => None,
        }
    }

    /// Let an open held back by [`HoldOpens`] finish.
    #[cfg(test)]
    pub fn release_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(outcome) = self.held_open.take() {
            self.open_done(outcome, window, cx);
        }
    }

    /// Whether the tab follows its buffer's `buffer/changes`.
    #[cfg(test)]
    pub fn is_subscribed(&self) -> bool {
        self._changes.is_some()
    }

    /// The open buffer's replica id.
    #[cfg(test)]
    pub fn replica(&self) -> Option<ReplicaId> {
        self.session.as_ref().map(|s| s.replica.replica().clone())
    }

    fn show(&mut self, content: Content, cx: &mut Context<Self>) {
        self.content = content;
        cx.notify();
    }

    fn open_failed(&mut self, error: DaemonError, cx: &mut Context<Self>) {
        if self.session.is_some() {
            // A resync failed; keep the text, the next reconnect tries again.
            eprintln!("coqo: cannot reopen {}: {error}", self.path);
            return;
        }
        let content = match &error {
            DaemonError::Rpc(e) if e.code == codes::UNSUPPORTED_ENCODING => {
                Content::Binary { size: 0 }
            }
            DaemonError::Rpc(e) if e.code == codes::FILE_TOO_LARGE => {
                let data = e
                    .data
                    .clone()
                    .and_then(|d| coqo_ui::serde_json::from_value::<FileTooLarge>(d).ok());
                Content::TooLarge {
                    size: data.as_ref().map_or(0, |d| d.size),
                    limit: data.map_or(MAX_EDITOR_BYTES, |d| d.limit),
                }
            }
            DaemonError::Rpc(e) if e.code == codes::NOT_FOUND => Content::Missing,
            // Not reachable yet: a reconnect or the workspace opening retries.
            DaemonError::NotConnected => return,
            DaemonError::Rpc(e)
                if e.code == codes::WORKSPACE_CLOSED || e.code == codes::UNKNOWN_WORKSPACE =>
            {
                return;
            }
            e => Content::Error(e.to_string()),
        };
        if let Content::Binary { .. } = content {
            self.binary_size(cx);
        }
        self.show(content, cx);
    }

    /// Fill in a binary file's size for its message.
    fn binary_size(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let stat = daemon.read(cx).request::<fs::Stat>(PathParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(stat) = stat.await {
                this.update(cx, |this, cx| {
                    if let Content::Binary { size } = &mut this.content {
                        *size = stat.size;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn opened(&mut self, open: OpenResult, window: &mut Window, cx: &mut Context<Self>) {
        let rev = open.rev;
        let first = self.session.is_none();
        self.held.clear();
        self.resync_pending = false;
        match &mut self.session {
            None => {
                let editor = cx.new(|cx| {
                    let mut editor = CodeEditor::new(open.text.clone(), window, cx);
                    editor.set_language(editor::language_for(&self.path, &open.text), cx);
                    editor
                });
                let weak = cx.entity().downgrade();
                editor.update(cx, |editor, cx| {
                    editor.set_navigation(true, cx);
                    // Words from the syntax layer, until the language's server runs (#196).
                    editor.set_word_completion(!self.language_is_on(cx), cx);
                    editor.set_menu_items(vec![
                        editor::MenuItem::new("Go to Definition", crate::codenav::GoToDefinition),
                        editor::MenuItem::new(
                            "Go to Type Definition",
                            crate::codenav::GoToTypeDefinition,
                        ),
                        editor::MenuItem::new(
                            "Go to Implementations",
                            crate::codenav::GoToImplementation,
                        ),
                        editor::MenuItem::new("Peek Definition", crate::codenav::PeekDefinition),
                        editor::MenuItem::new("Find References", crate::codenav::FindReferences),
                        editor::MenuItem::new(
                            "Show Type Hierarchy",
                            crate::codenav::ShowTypeHierarchy,
                        ),
                        editor::MenuItem::new(
                            "Show Call Hierarchy",
                            crate::codenav::ShowCallHierarchy,
                        ),
                        editor::MenuItem::new("Toggle blame", crate::git::history::ToggleBlame),
                        editor::MenuItem::new("File history", crate::git::history::FileHistory),
                        editor::MenuItem::new("Line history", crate::git::history::LineHistory),
                    ]);
                    editor.set_history_handler(move |editor, action, window, cx| {
                        let edits = weak
                            .update(cx, |this, cx| this.history(action, cx))
                            .ok()
                            .flatten();
                        if let Some(edits) = edits {
                            apply_own(editor, &edits, window, cx);
                        }
                    });
                });
                let edits = cx.subscribe_in(&editor, window, |this, _, event, window, cx| {
                    this.editor_edited(event, window, cx)
                });
                // Ctrl/Cmd+click (#451).
                self._session_subscriptions.push(cx.subscribe_in(
                    &editor,
                    window,
                    |this, _, e: &editor::NavigateRequested, window, cx| {
                        this.navigate_at(e.offset, crate::codenav::NavKind::Definition, window, cx)
                    },
                ));
                // Squiggles and the hover card (#498).
                self.follow_problems(&editor, window, cx);
                // The server's outline once the file's language is turned on.
                if let Some(bolt) = crate::intellisense::Bolt::global(cx) {
                    self._session_subscriptions
                        .push(cx.observe(&bolt, |this, _, cx| this.bolt_changed(cx)));
                }
                let markers = cx.subscribe_in(
                    &editor,
                    window,
                    |this, _, clicked: &MarkerClicked, window, cx| {
                        if (threads::THREAD_MARKER_BASE..STEP_MARKER_BASE).contains(&clicked.0) {
                            this.thread_clicked(clicked.0, window, cx);
                            return;
                        }
                        if clicked.0 >= STEP_MARKER_BASE {
                            if !this.file_step_clicked(clicked.0, window, cx) {
                                cx.emit(StepMarkerClicked(clicked.0));
                            }
                            return;
                        }
                        let id = QuestionId(clicked.0 / MARKERS_PER_QUESTION);
                        this.show_question(id, true, false, window, cx);
                    },
                );
                let ask = cx.subscribe_in(
                    &editor,
                    window,
                    |this, _, clicked: &AskClicked, window, cx| {
                        if clicked.alt && this.comments_here() {
                            this.comment_on(clicked.lines.clone(), window, cx);
                        } else {
                            this.ask_about(clicked.lines.clone(), window, cx);
                        }
                    },
                );
                let crumbs = cx.new(|cx| Breadcrumbs::new(editor.clone(), self.path.clone(), cx));
                let outline = cx.new(|cx| OutlinePanel::new(editor.clone(), window, cx));
                let outline_toggle = cx.subscribe_in(
                    &crumbs,
                    window,
                    |this, _, _: &OutlineToggled, window, cx| this.toggle_outline(window, cx),
                );
                if self.questions.is_some() {
                    let tip = Self::ASK_TIP;
                    editor.update(cx, |editor, cx| {
                        editor.set_ask_enabled(true, cx);
                        editor.set_ask_tip(Some(tip.into()), cx);
                    });
                }
                if self.focus.is_focused(window) {
                    editor.update(cx, |editor, cx| editor.focus(window, cx));
                }
                let crumbs_for_preview = crumbs.clone();
                let editor_for_preview = editor.clone();
                self.session = Some(Session {
                    replica: ClientReplica::new(&open),
                    editor,
                    crumbs,
                    outline,
                    _edits: edits,
                    _markers: markers,
                    _ask: ask,
                    _outline_toggle: outline_toggle,
                });
                self.sync_outline_toggle(cx);
                self.follow_preview(&crumbs_for_preview, &editor_for_preview, window, cx);
                self.content = Content::Text;
            }
            Some(session) => match session.replica.resync(&open) {
                Ok(applied) => {
                    let edits = to_editor(&applied.edits);
                    session.editor.update(cx, |editor, cx| {
                        editor.apply_remote_edits(&edits, window, cx)
                    });
                    if let Some(out) = applied.outgoing {
                        Self::send(out, cx);
                    }
                }
                Err(e) => {
                    // Should not happen; start over from the daemon's text.
                    eprintln!("coqo: resync of {} failed ({e}); reloading", self.path);
                    let current = Rope::from_str(&session.editor.read(cx).text(cx));
                    let edits = to_editor(&diff(&current, &Rope::from_str(&open.text)).to_edits());
                    session.editor.update(cx, |editor, cx| {
                        editor.apply_remote_edits(&edits, window, cx)
                    });
                    session.replica = ClientReplica::new(&open);
                }
            },
        }
        self.subscribe(rev, window, cx);
        self.maybe_save(cx);
        if let Some(range) = self.pending_reveal.take() {
            self.reveal(range, window, cx);
        }
        self.reveal_pending_nav(window, cx);
        self.ask_outline(Duration::ZERO, cx);
        // The ranges of a list taken before the buffer opened are of the
        // file on disk; list this file again for the open buffer's.
        self.sync_markers(cx);
        self.sync_diagnostics(cx);
        let (root, path) = (self.root, self.path.clone());
        if let Some(store) = self.questions.clone() {
            store.update(cx, |store, cx| store.relist_file(root, &path, cx));
        }
        self.show_pending_question(window, cx);
        if self.popover.is_none() && self.ask.is_none() {
            self.place_step(window, cx);
        }
        self.show_blame(window, cx);
        // Resolve the walkthroughs' anchors against the open buffer.
        if let Some(store) = self.walkthroughs.clone()
            && !self.walkthrough_host
            && first
        {
            store.update(cx, |store, cx| store.refresh(cx));
        }
        cx.notify();
    }

    // ---- buffer/changes ---------------------------------------------------

    /// Subscribe to `buffer/changes` after `since`.
    fn subscribe(&mut self, since: u64, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(daemon), Some(session)) = (Self::daemon(cx), self.session.as_ref()) else {
            return;
        };
        self.stream += 1;
        let stream = self.stream;
        let subscribe = daemon.read(cx).subscribe_since::<buffer::Changes>(
            ChangesParams {
                buffer: session.replica.buffer(),
            },
            since,
        );
        self._changes = Some(cx.spawn_in(window, async move |this, cx| {
            let mut events: EventStream<Sequenced<BufferChange>> = match subscribe.await {
                Ok(events) => events,
                Err(e) => {
                    this.update_in(cx, |this, window, cx| {
                        this.stream_ended(stream, Some(e), window, cx)
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| this.subscribed(stream, cx)).ok();
            let error = loop {
                match events.next().await {
                    Some(Ok(Sequenced { event: change, .. })) => {
                        let alive = this.update_in(cx, |this, window, cx| {
                            this.received(stream, change, window, cx)
                        });
                        if alive.is_err() {
                            return;
                        }
                    }
                    Some(Err(e)) => break Some(e),
                    None => break None,
                }
            };
            this.update_in(cx, |this, window, cx| {
                this.stream_ended(stream, error, window, cx)
            })
            .ok();
        }));
    }

    /// The subscription is live: resend the change still in flight (the
    /// daemon drops it if the first copy arrived).
    fn subscribed(&mut self, stream: u64, cx: &mut Context<Self>) {
        if stream != self.stream {
            return;
        }
        self.resume_failures = 0;
        if let Some(out) = self.session.as_ref().and_then(|s| s.replica.resend()) {
            Self::send(out, cx);
        }
    }

    fn stream_ended(
        &mut self,
        stream: u64,
        error: Option<DaemonError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if stream != self.stream || self.session.is_none() {
            return;
        }
        self._changes = None;
        match error {
            // The daemon can't replay, or forgot the buffer: reopen.
            Some(DaemonError::Rpc(e))
                if e.code == ProtocolCodes::RESUME_GAP || e.code == codes::UNKNOWN_BUFFER =>
            {
                self.resync(window, cx);
            }
            // The connection dropped: `reconnected` resyncs.
            Some(DaemonError::NotConnected) => {}
            // The daemon refuses the subscription (and would again at once):
            // try again later, further apart each time.
            Some(DaemonError::Rpc(_)) => self.resume_later(stream, window, cx),
            // Fell behind, or the subscription ended: resume from our rev.
            _ => {
                if Self::daemon(cx).is_some() {
                    self.resume(window, cx);
                }
            }
        }
    }

    /// Resubscribe after a pause that grows with every refusal in a row.
    fn resume_later(&mut self, stream: u64, window: &mut Window, cx: &mut Context<Self>) {
        let delay = resume_delay(self.resume_failures);
        self.resume_failures = self.resume_failures.saturating_add(1);
        self._changes = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update_in(cx, |this, window, cx| {
                if this.stream == stream && Self::daemon(cx).is_some() {
                    this.resume(window, cx);
                }
            })
            .ok();
        }));
    }

    /// Resubscribe from the last revision received.
    fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rev) = self.session.as_ref().map(|s| s.replica.rev()) else {
            return;
        };
        self.held.clear();
        self.subscribe(rev, window, cx);
    }

    /// Reopen the buffer with the same replica and catch up from the new
    /// snapshot; pending edits are rebased and sent again.
    fn resync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stream += 1;
        self._changes = None;
        self.held.clear();
        self.resync_pending = true;
        self.open(window, cx);
    }

    /// A new connection. It is usually a new daemon (the old one stopped or
    /// crashed), whose buffer ids say nothing about the old ones, so the tab
    /// reopens its buffer rather than resubscribing by id.
    fn reconnected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            self.resync(window, cx);
        } else {
            self.open(window, cx);
        }
    }

    fn notified(&mut self, note: &ServerNotification, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rejected) = note.parse::<EditRejected>() else {
            return;
        };
        let ours = self.session.as_ref().is_some_and(|s| {
            s.replica.buffer() == rejected.buffer && *s.replica.replica() == rejected.replica
        });
        if ours {
            eprintln!(
                "coqo: an edit to {} was rejected ({}); resyncing",
                self.path, rejected.error.message
            );
            self.resync(window, cx);
        }
    }

    fn received(
        &mut self,
        stream: u64,
        change: BufferChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if stream != self.stream {
            return;
        }
        self.held.push_back(change);
        self.flush_held(window, cx);
    }

    /// Apply the held changes, unless a composition is in progress: its text
    /// isn't in the replica's coordinates yet.
    fn flush_held(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            self.held.clear();
            return;
        };
        if self.held.is_empty() {
            return;
        }
        if session.editor.read(cx).is_composing(cx) {
            if self._flushing.is_none() {
                self._flushing = Some(cx.spawn_in(window, async move |this, cx| {
                    loop {
                        cx.background_executor().timer(COMPOSITION_POLL).await;
                        let done = this.update_in(cx, |this, window, cx| {
                            let composing = this
                                .session
                                .as_ref()
                                .is_some_and(|s| s.editor.read(cx).is_composing(cx));
                            if !composing {
                                this._flushing = None;
                                this.flush_held(window, cx);
                            }
                            !composing
                        });
                        if done.unwrap_or(true) {
                            return;
                        }
                    }
                }));
            }
            return;
        }
        while let Some(change) = self.held.pop_front() {
            if !self.apply_change(change, window, cx) {
                self.held.clear();
                return;
            }
        }
        // A set that waited for this revision.
        self.sync_diagnostics(cx);
    }

    /// Feed one change to the replica and the editor. `false` if the stream
    /// must be restarted.
    fn apply_change(
        &mut self,
        change: BufferChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        match session.replica.receive(&change) {
            Ok(incoming) => {
                // A save, or another window's edit, may have changed it.
                self.sync_composer_blocked(cx);
                let Some(session) = self.session.as_mut() else {
                    return false;
                };
                if !incoming.edits.is_empty() {
                    let edits = to_editor(&incoming.edits);
                    let editor = session.editor.clone();
                    editor.update(cx, |editor, cx| {
                        editor.apply_remote_edits(&edits, window, cx)
                    });
                    // Someone else's edit ends the user's typing run.
                    self.last_typed = None;
                    if let Some(color) = tint(&change, cx) {
                        self.highlight(&editor, &incoming.edits, color, window, cx);
                    }
                }
                if let Some(out) = incoming.outgoing {
                    Self::send(out, cx);
                }
                if incoming.acknowledged {
                    self.maybe_save(cx);
                }
                cx.notify();
                true
            }
            Err(ReplicaError::Gap { .. }) => {
                self.resume(window, cx);
                false
            }
            Err(ReplicaError::Op(e)) => {
                eprintln!(
                    "coqo: a change to {} doesn't apply ({e}); resyncing",
                    self.path
                );
                self.resync(window, cx);
                false
            }
        }
    }

    fn highlight(
        &mut self,
        editor: &Entity<CodeEditor>,
        edits: &[TextEdit],
        color: Rgb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ranges = post_ranges(edits);
        editor.update(cx, |editor, cx| {
            editor.highlight_changes(&ranges, color.hsla(), cx)
        });
        let editor = editor.downgrade();
        self._unhighlight = Some(cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(HIGHLIGHT_FOR).await;
            editor
                .update(cx, |editor, cx| editor.clear_change_highlights(cx))
                .ok();
        }));
    }

    // ---- local edits, undo ------------------------------------------------

    fn editor_edited(&mut self, event: &EditorEdits, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_ask(cx);
        self.ask_outline(OUTLINE_QUIET, cx);
        if event.origin != EditOrigin::Local {
            return;
        }
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let now = Instant::now();
        for (ix, (range, text)) in event.edits.iter().enumerate() {
            // Some paths (an IME commit) report a replacement of far more
            // than changed; keep it to what did, so concurrent edits around
            // it survive and undo stays small.
            let (range, text) = &shrink(session.replica.text(), range.clone(), text);
            let grouping = match self.last_typed {
                _ if ix > 0 => UndoGrouping::Extend,
                Some((at, end))
                    if now.duration_since(at) < UNDO_GROUP_WINDOW
                        && (range.start == end || range.end == end)
                        && !text.contains('\n') =>
                {
                    UndoGrouping::Extend
                }
                _ => UndoGrouping::NewGroup,
            };
            let edit = TextEdit::new(range.clone(), text.clone());
            match session.replica.local_edit(&[edit], grouping) {
                Ok(Some(out)) => Self::send(out, cx),
                Ok(None) => {}
                Err(e) => {
                    eprintln!(
                        "coqo: an edit to {} doesn't apply ({e}); repairing",
                        self.path
                    );
                    self.repair(window, cx);
                    return;
                }
            }
            self.last_typed = Some((now, range.start + text.len()));
        }
        self.note_local_edit(window, cx);
        self.sync_composer_blocked(cx);
        cx.notify();
        // A composition that just ended may have held changes back.
        self.flush_held(window, cx);
    }

    /// Undo or redo this tab's own edits. Returns the edits to apply to the
    /// editor (it is being updated, so the caller applies them).
    fn history(&mut self, action: HistoryAction, cx: &mut Context<Self>) -> Option<Vec<TextEdit>> {
        let session = self.session.as_mut()?;
        let applied = match action {
            HistoryAction::Undo => session.replica.undo(),
            HistoryAction::Redo => session.replica.redo(),
        };
        let applied = match applied {
            Ok(applied) => applied?,
            Err(e) => {
                eprintln!("coqo: undo in {} failed: {e}", self.path);
                return None;
            }
        };
        if let Some(out) = applied.outgoing {
            Self::send(out, cx);
        }
        self.last_typed = None;
        self.sync_composer_blocked(cx);
        cx.notify();
        Some(applied.edits)
    }

    /// Make the editor show the replica's text again (they diverged).
    fn repair(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let editor = session.editor.clone();
        let current = Rope::from_str(&editor.read(cx).text(cx));
        let edits = to_editor(&diff(&current, session.replica.text()).to_edits());
        editor.update(cx, |editor, cx| {
            editor.apply_remote_edits(&edits, window, cx)
        });
        self.last_typed = None;
    }

    fn send(edit: EditParams, cx: &App) {
        if let Some(daemon) = Daemon::global(cx) {
            // Not connected: the replica keeps it in flight, and it is resent
            // after the reconnect.
            let _ = daemon.read(cx).notify::<buffer::Edit>(edit);
        }
    }

    // ---- saving -----------------------------------------------------------

    fn save(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        self.pending_save = Some(force || self.pending_save.unwrap_or(false));
        self.maybe_save(cx);
    }

    /// Send a pending save once every edit of this tab is in the daemon.
    fn maybe_save(&mut self, cx: &mut Context<Self>) {
        let Some(force) = self.pending_save else {
            return;
        };
        let Some(session) = &self.session else {
            return;
        };
        if self.saving || self.formatting || !session.replica.is_synced() {
            return;
        }
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let (organize, format) = (self.organize_imports_on_save(cx), self.format_on_save(cx));
        if !self.formatted && (organize || format) {
            self.format_then_save(&daemon, organize, format, cx);
            return;
        }
        self.formatted = false;
        self.pending_save = None;
        self.saving = true;
        let save = daemon.read(cx).request::<buffer::Save>(SaveParams {
            buffer: session.replica.buffer(),
            force,
        });
        self._saving = Some(cx.spawn(async move |this, cx| {
            let result = save.await;
            this.update(cx, |this, cx| this.saved(result, cx)).ok();
        }));
    }

    /// `editor.format_on_save` is on here and the file's language server runs.
    fn format_on_save(&self, cx: &App) -> bool {
        self.on_save(crate::settings::FORMAT_ON_SAVE, cx)
    }

    /// `editor.organize_imports_on_save` is on here and the file's language
    /// server runs (#487).
    fn organize_imports_on_save(&self, cx: &App) -> bool {
        self.on_save(crate::settings::ORGANIZE_IMPORTS_ON_SAVE, cx)
    }

    fn on_save(&self, key: &str, cx: &App) -> bool {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        crate::settings::get(cx).bool(key, Some(&self.workspace))
            && crate::intellisense::on_for_file(cx, &self.workspace, name)
    }

    /// Organize the buffer's imports, then format it, through its language
    /// server (each if asked), then go on saving. A server that fails or
    /// has nothing to say never blocks the save; one without organize
    /// imports skips it.
    fn format_then_save(
        &mut self,
        daemon: &Entity<Daemon>,
        organize: bool,
        format: bool,
        cx: &mut Context<Self>,
    ) {
        self.formatting = true;
        let organized = organize.then(|| self.organize_imports(daemon, cx));
        // The file's own indentation; the editor settings where it says
        // nothing (#498).
        let settings = crate::settings::get(cx);
        let ws = Some(&self.workspace);
        let tab_size = settings
            .value(crate::settings::TAB_SIZE, ws)
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .unwrap_or(4);
        let insert_spaces = settings
            .value(crate::settings::INSERT_SPACES, ws)
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let params = lspm::FormatParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            range: None,
            rev: None,
            tab_size,
            insert_spaces,
            file_indent: true,
            apply: true,
        };
        let daemon = daemon.downgrade();
        self._formatting = Some(cx.spawn(async move |this, cx| {
            if let Some(organized) = organized {
                organized.await;
            }
            let result = match (format, daemon.upgrade()) {
                (true, Some(daemon)) => {
                    let call = cx.update(|cx| daemon.read(cx).request::<lspm::Format>(params));
                    call.await.map(|_| ())
                }
                _ => Ok(()),
            };
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    eprintln!("coqo: format on save of {} skipped: {e}", this.path);
                }
                this.formatting = false;
                this.formatted = true;
                this.maybe_save(cx);
            })
            .ok();
        }));
    }

    fn saved(&mut self, result: Result<buffer::SaveResult, DaemonError>, cx: &mut Context<Self>) {
        self.saving = false;
        self._saving = None;
        if result.is_ok() {
            self.relist_threads(cx);
        }
        self.notice = match result {
            Ok(_) => None,
            Err(e) if e.code() == Some(codes::SAVE_CONFLICT) => Some(Notice::SaveConflict),
            Err(e) => Some(Notice::SaveFailed(e.to_string())),
        };
        self.maybe_save(cx);
        self.sync_composer_blocked(cx);
        cx.notify();
    }

    /// From the conflict bar: write the buffer over the file.
    fn overwrite(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.save(true, cx);
        cx.notify();
    }

    /// From the conflict bar: drop the unsaved edits and show the file as it
    /// is on disk. Undo brings the edits back.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        self.notice = None;
        let read = daemon.read(cx).request::<fs::ReadFile>(ReadParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            max_bytes: Some(fs::MAX_READ_LIMIT),
        });
        self._reloading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                this._reloading = None;
                match result {
                    Ok(fs::ReadResult {
                        text: Some(text), ..
                    }) => this.replace_text(&text, window, cx),
                    Ok(_) => this.notice = Some(Notice::SaveFailed("the file isn't text".into())),
                    Err(e) => this.notice = Some(Notice::SaveFailed(e.to_string())),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// The open buffer, once the file is open as text.
    pub fn buffer(&self) -> Option<buffer::BufferId> {
        self.session.as_ref().map(|s| s.replica.buffer())
    }

    /// The selected text, if there is exactly one non-empty selection.
    pub fn selected_text(&self, cx: &App) -> Option<String> {
        let session = self.session.as_ref()?;
        let selections = session.editor.read(cx).selections(cx);
        let [range] = selections.as_slice() else {
            return None;
        };
        let text = session.replica.text();
        (!range.is_empty() && range.end <= text.len())
            .then(|| text.slice(range.clone()).to_string())
    }

    /// Apply a project replace's `edits` (`search/replace` held them for
    /// this tab) as one undoable edit of this tab, if the tab is at `rev`
    /// with nothing in flight, so they fit its text. Returns whether they
    /// were applied; if not, the caller has the daemon apply them.
    pub fn apply_replace(
        &mut self,
        rev: u64,
        edits: &[TextEdit],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        if session.replica.rev() != rev || !session.replica.is_synced() || edits.is_empty() {
            return false;
        }
        match session.replica.local_edit(edits, UndoGrouping::NewGroup) {
            Ok(out) => {
                let editor = session.editor.clone();
                editor.update(cx, |editor, cx| apply_own(editor, edits, window, cx));
                if let Some(out) = out {
                    Self::send(out, cx);
                }
                self.last_typed = None;
                cx.notify();
                true
            }
            Err(e) => {
                eprintln!("coqo: cannot replace in {}: {e}", self.path);
                false
            }
        }
    }

    /// Replace the whole text as one undoable edit of this tab.
    fn replace_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let edits = diff(session.replica.text(), &Rope::from_str(text)).to_edits();
        if edits.is_empty() {
            return;
        }
        match session.replica.local_edit(&edits, UndoGrouping::NewGroup) {
            Ok(out) => {
                let editor = session.editor.clone();
                editor.update(cx, |editor, cx| apply_own(editor, &edits, window, cx));
                if let Some(out) = out {
                    Self::send(out, cx);
                }
            }
            Err(e) => eprintln!("coqo: cannot reload {}: {e}", self.path),
        }
        self.last_typed = None;
    }

    // ---- closing ----------------------------------------------------------

    fn close(&mut self, cx: &mut App) {
        let Some(session) = self.session.take() else {
            return;
        };
        self.stream += 1;
        self._changes = None;
        // What belonged to the editor that's gone: made again on reopening.
        self._session_subscriptions.clear();
        if self.blame.take().is_some() {
            self.blame_wanted = true;
        }
        self.diagnostic_sets.clear();
        Self::close_buffer(
            session.replica.buffer(),
            session.replica.replica().clone(),
            cx,
        );
    }

    /// `buffer/close` `replica` of `buffer`.
    fn close_buffer(buffer: BufferId, replica: ReplicaId, cx: &mut App) {
        if let Some(daemon) = Self::daemon(cx) {
            // The request runs on the connection's runtime by itself.
            drop(
                daemon
                    .read(cx)
                    .request::<buffer::Close>(CloseParams { buffer, replica }),
            );
        }
    }

    // ---- questions ----------------------------------------------------------

    /// The open questions and notes pinned to this file.
    fn file_questions(&self, cx: &App) -> Vec<Question> {
        self.questions
            .as_ref()
            .map(|store| {
                store
                    .read(cx)
                    .open_in(self.root, &self.path)
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn questions_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_markers(cx);
        // Close the popover of a question answered or dismissed elsewhere.
        let closed = self.popover.as_ref().is_some_and(|(popover, _)| {
            let id = popover.read(cx).question_id();
            self.questions
                .as_ref()
                .and_then(|s| s.read(cx).get(id).map(|q| q.status != QuestionStatus::Open))
                .unwrap_or(false)
        });
        if closed {
            self.close_popover(window, cx);
        } else if let Some(editor) = self.editor().cloned()
            && let Some((popover, _)) = &self.popover
        {
            // The question's anchor in this file may have appeared or gone.
            let anchor = self.overlay_anchor(popover.read(cx).question_id(), cx);
            let view = popover.clone();
            editor.update(cx, |editor, cx| {
                if editor.overlay_anchor() != Some(anchor) {
                    editor.set_overlay(anchor, view.into(), cx);
                }
            });
        }
        self.show_pending_question(window, cx);
    }

    /// Place a marker on every anchor in this file of its open questions.
    fn sync_markers(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let questions = self.file_questions(cx);
        let editor = session.editor.clone();
        let buffer = session.replica.buffer();
        let exact_rev = session.replica.is_synced().then(|| session.replica.rev());
        let mut markers = Vec::new();
        {
            let code = editor.read(cx);
            for q in &questions {
                let color = questions::marker_color(q, cx).hsla();
                for (ix, a) in q.anchors.iter().enumerate() {
                    if a.anchor.root != self.root || a.anchor.path != self.path {
                        continue;
                    }
                    let Some(span) = a.resolution.range else {
                        continue; // Orphaned: shown in the popover only.
                    };
                    let id = q.id.0 * MARKERS_PER_QUESTION + ix as u64;
                    let ours = a.resolution.buffer == Some(buffer);
                    let range =
                        if ours && a.resolution.rev.is_some() && a.resolution.rev == exact_rev {
                            // In this very text.
                            span.start.offset as usize..span.end.offset as usize
                        } else if let Some(tracked) = code.marker_range(id, cx).filter(|_| ours) {
                            // Edits since: the marker followed them.
                            tracked
                        } else {
                            let lines = questions::span_lines(&span);
                            code.line_start(lines.start as usize, cx)
                                ..code.line_start(lines.end as usize, cx)
                        };
                    let priority = if q.waiting {
                        layer::WAITING
                    } else if q.origin.is_some() {
                        layer::FINDING
                    } else if q.author.is_agent() {
                        layer::QUESTION
                    } else {
                        layer::OWN_THREAD
                    };
                    markers.push(CodeMarker {
                        id,
                        range,
                        color,
                        pulse: q.waiting,
                        priority,
                        ..CodeMarker::default()
                    });
                }
            }
            for mark in &self.step_marks {
                // Kept where edits took it while the daemon's lines agree
                // with the ones it was placed at.
                let tracked = (self.step_placed.get(&mark.id) == Some(&mark.lines))
                    .then(|| code.marker_range(mark.id, cx))
                    .flatten();
                let range = tracked.unwrap_or_else(|| {
                    code.line_start(mark.lines.start as usize, cx)
                        ..code.line_start(mark.lines.end.max(mark.lines.start + 1) as usize, cx)
                });
                markers.push(CodeMarker {
                    id: mark.id,
                    range,
                    color: mark.color,
                    label: Some(mark.label.clone()),
                    priority: layer::STEP,
                    // Only the active step's lines are marked (#529).
                    band: Some(if mark.active { STEP_BAND } else { 0. }),
                    outline: mark.active.then(|| mark.color.opacity(STEP_OUTLINE)),
                    ..CodeMarker::default()
                });
            }
            for mark in &self.thread_marks {
                // As steps: the daemon's lines are of the saved file.
                let tracked = (self.thread_placed.get(&mark.id) == Some(&mark.lines))
                    .then(|| code.marker_range(mark.id, cx))
                    .flatten();
                let range = tracked.unwrap_or_else(|| {
                    code.line_start(mark.lines.start as usize, cx)
                        ..code.line_start(mark.lines.end as usize, cx)
                });
                markers.push(CodeMarker {
                    id: mark.id,
                    range,
                    color: mark.color,
                    icon: Some(Icon::MessageCircle),
                    priority: if mark.resolved {
                        layer::RESOLVED_THREAD
                    } else {
                        layer::REVIEW_THREAD
                    },
                    band: Some(mark.band),
                    ..CodeMarker::default()
                });
            }
        }
        self.step_placed = self
            .step_marks
            .iter()
            .map(|m| (m.id, m.lines.clone()))
            .collect();
        self.thread_placed = self
            .thread_marks
            .iter()
            .map(|m| (m.id, m.lines.clone()))
            .collect();
        if editor.read(cx).markers() != markers {
            editor.update(cx, |editor, cx| editor.set_markers(markers, cx));
        }
    }

    /// Where the popover of question `id` goes: at its first marker in this
    /// file, else (orphaned) at the top.
    fn overlay_anchor(&self, id: QuestionId, cx: &App) -> OverlayAnchor {
        let Some(editor) = self.editor() else {
            return OverlayAnchor::Top;
        };
        let first = id.0 * MARKERS_PER_QUESTION;
        editor
            .read(cx)
            .markers()
            .iter()
            .map(|m| m.id)
            .filter(|m| (first..first + MARKERS_PER_QUESTION).contains(m))
            .min()
            .map_or(OverlayAnchor::Top, OverlayAnchor::Marker)
    }

    /// Show question `id`'s popover at its code (scrolled into view with
    /// `reveal`), with the keyboard in it with `focus`. Waits for the file to
    /// open.
    pub fn show_question(
        &mut self,
        id: QuestionId,
        focus: bool,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_question = Some(PendingQuestion { id, focus, reveal });
        self.show_pending_question(window, cx);
    }

    fn show_pending_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_question else {
            return;
        };
        let (Some(editor), Some(store)) = (self.editor().cloned(), self.questions.clone()) else {
            return;
        };
        // Wait for the question (a fresh one may not be listed yet).
        let Some(status) = store.read(cx).get(pending.id).map(|q| q.status) else {
            return;
        };
        self.pending_question = None;
        if status != QuestionStatus::Open {
            return; // Answered or dismissed meanwhile: nothing to ask.
        }
        self.ask = None;
        // A file tab's step popover gives way for good (the player's comes
        // back once the question closes).
        self.drop_file_step(cx);
        self.drop_thread_card(cx);
        self.drop_thread_composer(cx);
        self.sync_markers(cx);
        let reused = self
            .popover
            .as_ref()
            .filter(|(p, _)| p.read(cx).question_id() == pending.id)
            .map(|(p, _)| p.clone());
        let popover = match reused {
            Some(popover) => popover,
            None => {
                let (root, path) = (self.root, self.path.clone());
                let popover = cx.new(|cx| {
                    QuestionPopover::new(pending.id, store.clone(), root, path, window, cx)
                });
                let closed =
                    cx.subscribe_in(&popover, window, |this, _, event, window, cx| match event {
                        PopoverEvent::Close => this.close_popover(window, cx),
                    });
                self.popover = Some((popover.clone(), closed));
                popover
            }
        };
        let anchor = self.overlay_anchor(pending.id, cx);
        let view = popover.clone();
        editor.update(cx, |editor, cx| {
            editor.set_overlay(anchor, view.into(), cx);
            if pending.reveal
                && let OverlayAnchor::Marker(marker) = anchor
                && let Some(range) = editor.marker_range(marker, cx)
            {
                editor.reveal(range.start..range.start, window, cx);
                editor.scroll_marker_to_top(marker, cx);
            }
        });
        if pending.focus {
            popover.update(cx, |popover, cx| popover.focus(window, cx));
        }
        cx.notify();
    }

    /// Close the popover; the keyboard goes back to the code if it was in it.
    pub fn close_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((popover, _)) = self.popover.take() else {
            return;
        };
        let focused = popover.read(cx).contains_focus(window, cx);
        if let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| {
                editor.clear_overlay(cx);
                if focused {
                    editor.focus(window, cx);
                }
            });
        }
        self.restore_step(cx);
        cx.notify();
    }

    /// Ask an agent about `lines` (0-based, `end` exclusive): open the ask
    /// popover under them, with the keyboard in it.
    pub fn ask_about(
        &mut self,
        lines: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(editor), Some(store)) = (self.editor().cloned(), self.questions.clone()) else {
            return;
        };
        if self.popover.is_some() {
            self.close_popover(window, cx);
        }
        self.drop_file_step(cx);
        self.drop_thread_card(cx);
        self.drop_thread_composer(cx);
        let shown = crate::shell::shown_chats(&self.workspace, cx);
        let sessions = questions::ask::choices(&self.workspace, &shown, cx);
        let (workspace, root, path) = (self.workspace.clone(), self.root, self.path.clone());
        let range = lines.clone();
        let ask =
            cx.new(|cx| AskPopover::new(workspace, root, path, range, store, sessions, window, cx));
        let events = cx.subscribe_in(&ask, window, |this, _, event, window, cx| match event {
            AskEvent::Cancel => this.close_ask(window, cx),
            AskEvent::Asked(id) => {
                this.close_ask(window, cx);
                this.show_question(*id, true, false, window, cx);
            }
        });
        self.ask = Some((ask.clone(), events));
        let view = ask.clone();
        editor.update(cx, |editor, cx| {
            // Edits above or in the lines before it is sent move them (#248).
            let anchor = OverlayAnchor::Tracked {
                start: lines.start,
                end: lines.end,
            };
            editor.set_overlay(anchor, view.into(), cx);
        });
        ask.update(cx, |ask, cx| ask.focus(window, cx));
        cx.notify();
    }

    /// Keep the ask popover's lines where edits took them (its overlay
    /// follows them).
    fn follow_ask(&mut self, cx: &mut Context<Self>) {
        let (Some((ask, _)), Some(editor)) = (&self.ask, self.editor()) else {
            return;
        };
        if let Some(OverlayAnchor::Tracked { start, end }) = editor.read(cx).overlay_anchor() {
            ask.update(cx, |ask, cx| ask.set_lines(start..end, cx));
        }
    }

    /// Whether the ask button's Alt-click starts a review comment here
    /// (#311): not in a walkthrough player's own tab.
    fn comments_here(&self) -> bool {
        self.threads.is_some() && !self.walkthrough_host
    }

    /// The ask button's tooltip. It names no key: the Alt-click's review
    /// comment is not explained in the UI (#372).
    pub(super) const ASK_TIP: &'static str = "Ask an agent";

    /// Ask about the selected lines ([`AskAboutCode`]).
    fn ask_about_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor() else {
            return;
        };
        let lines = editor.read(cx).selected_lines(cx);
        self.ask_about(lines, window, cx);
    }

    /// Close the ask popover; the keyboard goes back to the code if it was
    /// in it.
    pub fn close_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ask, _)) = self.ask.take() else {
            return;
        };
        let focused = ask.read(cx).contains_focus(window, cx);
        if let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| {
                editor.clear_overlay(cx);
                if focused {
                    editor.focus(window, cx);
                }
            });
        }
        self.restore_step(cx);
        cx.notify();
    }

    /// The ask popover, if open.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn ask_popover(&self) -> Option<&Entity<AskPopover>> {
        self.ask.as_ref().map(|(ask, _)| ask)
    }

    /// The question whose popover is open.
    pub fn popover_question(&self, cx: &App) -> Option<QuestionId> {
        self.popover
            .as_ref()
            .map(|(popover, _)| popover.read(cx).question_id())
    }

    /// The popover, if open.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn popover(&self) -> Option<&Entity<QuestionPopover>> {
        self.popover.as_ref().map(|(popover, _)| popover)
    }

    // ---- walkthrough steps (#100) ---------------------------------------------

    /// Show these step markers (replacing the previous ones).
    pub fn set_step_marks(&mut self, marks: Vec<StepMark>, cx: &mut Context<Self>) {
        if self.step_marks != marks {
            self.step_marks = marks;
            self.sync_markers(cx);
            cx.notify();
        }
    }

    /// Show the walkthrough's step popover `view` at step marker `marker`
    /// (at the top without one), scrolling it near the top with `reveal`
    /// and putting the keyboard in `focus`. Replaces a question popover.
    /// Waits for the file to open.
    pub fn show_step(
        &mut self,
        view: AnyView,
        marker: Option<u64>,
        reveal: bool,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask = None;
        self.popover = None;
        self.drop_thread_composer(cx);
        self.step = Some(StepOverlay {
            view,
            marker,
            lines: None,
            reveal,
            focus,
            placed: false,
        });
        self.place_step(window, cx);
    }

    /// Remove the step popover (the markers stay).
    pub fn clear_step(&mut self, cx: &mut Context<Self>) {
        if self.step.take().is_some()
            && self.popover.is_none()
            && self.ask.is_none()
            && let Some(editor) = self.editor().cloned()
        {
            editor.update(cx, |editor, cx| editor.clear_overlay(cx));
        }
        cx.notify();
    }

    /// Whether the step popover is shown in the editor.
    pub fn shows_step(&self) -> bool {
        self.step.as_ref().is_some_and(|s| s.placed) && self.popover.is_none() && self.ask.is_none()
    }

    fn place_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        self.sync_markers(cx);
        let Some(step) = self.step.as_mut() else {
            return;
        };
        let marker = step
            .marker
            .filter(|id| editor.read(cx).markers().iter().any(|m| m.id == *id));
        let anchor = overlay_anchor(marker, step.lines.clone());
        let view = step.view.clone();
        let reveal = std::mem::take(&mut step.reveal);
        let focus = step.focus.take();
        step.placed = true;
        editor.update(cx, |editor, cx| {
            editor.set_shrinking_overlay(anchor, view, cx);
            if reveal
                && let Some(marker) = marker
                && let Some(range) = editor.marker_range(marker, cx)
            {
                editor.reveal(range.start..range.start, window, cx);
                editor.scroll_marker_to_top(marker, cx);
            }
        });
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Put the step popover back after a question's or the ask popover.
    fn restore_step(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(step)) = (self.editor().cloned(), self.step.as_ref()) else {
            return;
        };
        let marker = step
            .marker
            .filter(|id| editor.read(cx).markers().iter().any(|m| m.id == *id));
        let anchor = overlay_anchor(marker, step.lines.clone());
        let view = step.view.clone();
        editor.update(cx, |editor, cx| {
            editor.set_shrinking_overlay(anchor, view, cx)
        });
    }

    /// The 0-based line of the primary cursor, once open.
    pub fn cursor_line(&self, cx: &App) -> Option<u32> {
        let editor = self.editor()?.read(cx);
        let cursor = editor.selections(cx).first()?.start;
        u32::try_from(editor.line_of(cursor, cx)).ok()
    }

    // ---- rendering --------------------------------------------------------

    fn render_notice(&self, notice: &Notice, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let button = |id: &'static str, label: &'static str, cx: &App| {
            raised(div(), cx)
                .id(id)
                .test_support()
                .px(px(12.))
                .py(px(5.))
                .rounded(m.radius_control)
                .text_size(m.text_sm)
                .text_color(p.text.hsla())
                .cursor_pointer()
                .child(label)
        };
        let (color, text) = match notice {
            Notice::SaveConflict => (
                p.sand,
                format!(
                    "{} changed on disk. The change was merged into your unsaved edits.",
                    self.file_name()
                ),
            ),
            Notice::SaveFailed(e) => (p.rose, format!("Couldn't save {}: {e}", self.file_name())),
            Notice::Deleted => (
                p.sand,
                format!(
                    "{} was deleted. Your unsaved edits are still here; save to write the file again.",
                    self.file_name()
                ),
            ),
        };
        let mut bar = div()
            .id("file-notice")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .mx(px(12.))
            .mt(px(6.))
            .px(px(14.))
            .py(px(8.))
            .rounded(m.radius_field)
            .bg(p.surface.hsla())
            .text_size(m.text_sm)
            .child(icon(Icon::CircleAlert, px(14.), color.hsla()))
            .child(div().flex_1().text_color(p.text.hsla()).child(text));
        if *notice == Notice::SaveConflict {
            bar = bar
                .child(
                    button("file-conflict-reload", "Reload from disk", cx)
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                )
                .child(
                    button("file-conflict-overwrite", "Overwrite", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.overwrite(cx))),
                );
        } else {
            bar = bar.child(
                button("file-notice-dismiss", "Dismiss", cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.notice = None;
                        cx.notify();
                    },
                )),
            );
        }
        bar.into_any_element()
    }
}

/// Where a step overlay goes: at its marker if placed, else at its lines,
/// else at the top.
/// Follow a link of a markdown preview of `path`: a file of the workspace
/// opens in Coqo, an address in the browser.
pub(super) fn open_preview_link(
    workspace: &WorkspaceId,
    root: RootId,
    path: &str,
    href: &str,
    window: &mut Window,
    cx: &mut App,
) {
    match preview::resolve_link(path, href) {
        LinkTarget::External(url) => cx.open_url(&url),
        LinkTarget::File(target) => {
            let dock = crate::codenav::Navigator::for_window(window, cx)
                .and_then(|nav| nav.read(cx).dock());
            if let Some(dock) = dock {
                crate::questions::navigate::open_file(&dock, workspace, root, &target, window, cx);
            }
        }
        LinkTarget::Nowhere => {}
    }
}

fn overlay_anchor(marker: Option<u64>, lines: Option<Range<usize>>) -> OverlayAnchor {
    match (marker, lines) {
        (Some(marker), _) => OverlayAnchor::Marker(marker),
        (None, Some(lines)) => OverlayAnchor::Lines {
            start: lines.start,
            end: lines.end,
        },
        (None, None) => OverlayAnchor::Top,
    }
}

/// Apply this tab's own undo, redo or reload to the editor, and put the
/// cursor at the end of the change.
fn apply_own(
    editor: &mut CodeEditor,
    edits: &[TextEdit],
    window: &mut Window,
    cx: &mut Context<CodeEditor>,
) {
    editor.apply_remote_edits(&to_editor(edits), window, cx);
    if let Some(last) = post_ranges(edits).last() {
        let cursor = last.end..last.end;
        editor.set_selections(std::slice::from_ref(&cursor), cx);
    }
}

/// `range` → `text` of `old` without the unchanged text at either end.
fn shrink(old: &Rope, range: Range<usize>, text: &str) -> (Range<usize>, String) {
    if range.is_empty() || text.is_empty() || range.end > old.len() {
        return (range, text.to_owned());
    }
    let replaced = old.slice(range.clone()).to_string();
    let (a, b) = (replaced.as_bytes(), text.as_bytes());
    let mut prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    while !(replaced.is_char_boundary(prefix) && text.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = a.len().min(b.len()) - prefix;
    let mut suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suffix)
        .take_while(|(x, y)| x == y)
        .count();
    while !(replaced.is_char_boundary(a.len() - suffix) && text.is_char_boundary(b.len() - suffix))
    {
        suffix -= 1;
    }
    (
        range.start + prefix..range.end - suffix,
        text[prefix..b.len() - suffix].to_owned(),
    )
}

fn to_editor(edits: &[TextEdit]) -> Vec<editor::TextEdit> {
    edits
        .iter()
        .map(|e| (e.start..e.end, e.text.clone()))
        .collect()
}

/// Where each edit's new text ends up (`edits` sorted, in pre-edit
/// coordinates).
fn post_ranges(edits: &[TextEdit]) -> Vec<Range<usize>> {
    let (mut inserted, mut removed) = (0usize, 0usize);
    edits
        .iter()
        .map(|e| {
            let start = e.start + inserted - removed;
            inserted += e.text.len();
            removed += e.end - e.start;
            start..start + e.text.len()
        })
        .collect()
}

/// The tint for a change made outside this editor, if it gets one.
fn tint(change: &BufferChange, cx: &App) -> Option<Rgb> {
    let p = &cx.tokens().palette;
    if change.conflict {
        return Some(p.sand);
    }
    match change.origin.kind {
        OriginKind::Agent => Some(p.sage),
        OriginKind::Disk => Some(p.peach),
        _ => None,
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024. && unit < UNITS.len() - 1 {
        size /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

impl EventEmitter<StepMarkerClicked> for FileEditor {}

impl TabItem for FileEditor {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.file_name().to_owned().into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.workspace, self.root, &self.path).into())
    }

    fn save(&self, _: &App) -> Value {
        let mut state =
            json!({ "workspace": self.workspace.0, "root": self.root.0, "path": self.path });
        if self.preview != PreviewMode::Source {
            state["preview"] = self.preview.name().into();
        }
        state
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        let mut label = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(super::glyph::render(self.file_name(), cx))
            .child(self.file_name().to_owned());
        // Its language's server runs (the ⚡ bolt, #48).
        if crate::intellisense::on_for_file(cx, &self.workspace, self.file_name()) {
            label = label.child(
                div()
                    .id("file-tab-bolt")
                    .test_support()
                    .flex_none()
                    .child(icon(Icon::Zap, px(11.), p.bolt.hsla())),
            );
        }
        if self.is_dirty() {
            label = label.child(
                div()
                    .id("file-tab-dirty")
                    .test_support()
                    .size(px(7.))
                    .flex_none()
                    .rounded_full()
                    .bg(p.text_muted.hsla()),
            );
        }
        Some(label.into_any_element())
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        match &self.session {
            Some(session) => Some(session.editor.read(cx).focus_handle(cx)),
            None => Some(self.focus.clone()),
        }
    }
}

impl Render for FileEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let message = |title: String, detail: String| {
            div()
                .id("file-message")
                .test_support()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(icon(Icon::File, px(24.), p.text_subtle.hsla()))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(
                    div()
                        .text_size(m.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child(detail),
                )
                .into_any_element()
        };
        let name = self.file_name().to_owned();
        let body = match (&self.content, &self.session) {
            (Content::Text, Some(session)) => div()
                .id("file-editor-text")
                .test_support()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(session.crumbs.clone())
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .pt(px(6.))
                        .flex()
                        .when(self.preview.shows_source(), |row| {
                            row.children(self.blame.clone()).child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .child(session.editor.clone()),
                            )
                        })
                        .when(self.preview.shows_preview(), |row| {
                            row.child(
                                div()
                                    .id("file-preview-pane")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .when(self.preview == PreviewMode::Split, |d| {
                                        d.border_l_1().border_color(p.border.hsla())
                                    })
                                    .child(self.render_preview(cx)),
                            )
                        })
                        .when(self.outline_open && self.preview.shows_source(), |row| {
                            row.child(session.outline.clone())
                        }),
                )
                .into_any_element(),
            (Content::Text, None) | (Content::Loading, _) => {
                message("Loading…".into(), self.path.clone())
            }
            (Content::Binary { size }, _) => {
                let size = if *size > 0 {
                    format!(" ({})", human_size(*size))
                } else {
                    String::new()
                };
                message(
                    "Binary file".into(),
                    format!("{name} isn't UTF-8 text{size}, so it can't be shown."),
                )
            }
            (Content::TooLarge { size, limit }, _) => message(
                "File too large to open".into(),
                format!(
                    "{name} is {}; the editor opens files up to {}.",
                    human_size(*size),
                    human_size(*limit)
                ),
            ),
            (Content::Missing, _) => message(
                "File not found".into(),
                format!("{} was moved or deleted.", self.path),
            ),
            (Content::Error(e), _) => message("Couldn't open the file".into(), e.clone()),
        };
        let notice = self
            .notice
            .clone()
            .map(|notice| self.render_notice(&notice, cx));
        div()
            .id("file-editor")
            .test_support()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Save, _, cx| this.save(false, cx)))
            .on_action(
                cx.listener(|this, _: &crate::intellisense::ShowServerLog, window, cx| {
                    let ws = this.workspace().clone();
                    let name = this.file_name().to_owned();
                    crate::intellisense::show_log_for(&ws, &name, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::intellisense::RestartServer, window, cx| {
                    let ws = this.workspace().clone();
                    let name = this.file_name().to_owned();
                    crate::intellisense::restart_for(&ws, &name, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::GoToDefinition, window, cx| {
                    this.navigate(crate::codenav::NavKind::Definition, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::GoToDeclaration, window, cx| {
                    this.navigate(crate::codenav::NavKind::Declaration, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::GoToTypeDefinition, window, cx| {
                    this.navigate(crate::codenav::NavKind::TypeDefinition, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::GoToImplementation, window, cx| {
                    this.navigate(crate::codenav::NavKind::Implementation, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::FindReferences, window, cx| {
                    this.navigate(crate::codenav::NavKind::References, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::PeekDefinition, window, cx| {
                    this.peek_definition(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::ShowTypeHierarchy, window, cx| {
                    this.show_hierarchy(crate::codenav::hierarchy::HierarchyKind::Type, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::codenav::ShowCallHierarchy, window, cx| {
                    this.show_hierarchy(crate::codenav::hierarchy::HierarchyKind::Call, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &ToggleOutline, window, cx| this.toggle_outline(window, cx)),
            )
            .on_action(cx.listener(|this, _: &problems::NextProblem, window, cx| {
                this.go_to_problem(true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &problems::PreviousProblem, window, cx| {
                    this.go_to_problem(false, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &FoldAll, _, cx| {
                this.with_editor(cx, |editor, cx| editor.fold_all(cx))
            }))
            .on_action(cx.listener(|this, _: &UnfoldAll, _, cx| {
                this.with_editor(cx, |editor, cx| editor.unfold_all(cx))
            }))
            .on_action(cx.listener(|this, _: &FoldImports, _, cx| {
                this.with_editor(cx, |editor, cx| editor.fold_imports(cx))
            }))
            .on_action(cx.listener(|this, _: &AskAboutCode, window, cx| {
                this.ask_about_selection(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::git::history::ToggleBlame, window, cx| {
                    this.toggle_blame(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::git::history::FileHistory, window, cx| {
                    this.file_history(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::git::history::LineHistory, window, cx| {
                    this.line_history(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::threads::AddReviewComment, window, cx| {
                    this.comment_on_selection(window, cx)
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .children(notice)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_ranges_follow_earlier_edits() {
        let edits = [
            TextEdit::new(0..2, "abcd"),
            TextEdit::delete(5..8),
            TextEdit::insert(10, "xy"),
        ];
        // +2 after the first edit, -3 after the second.
        assert_eq!(post_ranges(&edits), vec![0..4, 7..7, 9..11]);
    }

    #[test]
    fn shrink_keeps_only_what_changed() {
        let old = Rope::from_str("fn main() {}\n");
        // A whole-text replacement that only appended "你".
        assert_eq!(
            shrink(&old, 0..13, "fn main() {}\n你"),
            (13..13, "你".to_owned())
        );
        // A replacement in the middle.
        assert_eq!(
            shrink(&old, 0..13, "fn mine() {}\n"),
            (4..7, "ine".to_owned())
        );
        // Multi-byte characters stay whole.
        let old = Rope::from_str("aéb");
        assert_eq!(shrink(&old, 0..4, "aèb"), (1..3, "è".to_owned()));
        // Inserts and deletions are left alone.
        assert_eq!(shrink(&old, 1..1, "x"), (1..1, "x".to_owned()));
        assert_eq!(shrink(&old, 1..3, ""), (1..3, String::new()));
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(human_size(12), "12 bytes");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MB");
    }
}
