// SPDX-License-Identifier: Apache-2.0

//! Scratch files (#673): the `scratch` tab kind, an untitled note tab
//! ("Scratch 1", "Scratch 2", …) to type in right away.
//!
//! - **New scratch file** (palette, and the file tree's context menu) opens
//!   one in the window's workspace: plain text in the normal editor
//!   (selection, search, undo).
//! - **Kept until closed.** The text lives in the daemon's workspace
//!   database (`scratch/*`), never in the repository: the tab writes it back
//!   after a pause in typing ([`WRITE_QUIET`]), on reconnect, when the tab
//!   goes away with its window and when the app quits. The layout keeps the
//!   tab (its workspace, id and title), so after a restart of the UI or of
//!   `coqod` the tab comes back with its text.
//! - **Closing never asks.** Closing the tab forgets the scratch file at
//!   once, empty or not (retried after a reconnect if the daemon was away).
//! - **Language.** The header's language button picks the highlighting
//!   without saving (kept with the text).
//! - **Save as…** (the header's button, `Ctrl S` / `Cmd S`) asks for a path
//!   in the workspace, defaulting to the folder selected in the file tree,
//!   writes the file (`scratch/saveAs`, never over an existing one) and
//!   puts an ordinary file tab in the scratch tab's place: the extension
//!   picks the language.
//!
//! Scratch files are not buffers: agents don't see them, and they are not
//! in the file tree or git status until saved.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use coqo_protocol::methods::{
    codes,
    scratch::{self as sm, PutScratchParams, SaveScratchParams, ScratchId, ScratchParams},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, Dock, TabItem},
    editor::{CodeEditor, EditOrigin, EditorEdits},
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Global,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
        deferred, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    popup::popup,
    serde_json::{Value, json},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};
use futures_util::{
    FutureExt as _,
    future::{LocalBoxFuture, Shared},
};

use super::{editor::FileEditor, tree::FileTree};
use crate::{
    daemon::{Daemon, DaemonError, DaemonEvent, DaemonHandle},
    workspace::Workspaces,
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    scratch,
    [
        /// Open a new scratch file in the window's workspace.
        NewScratchFile,
        /// Save the scratch file as a file in the workspace.
        SaveScratchAs,
    ]
);

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "scratch";
/// How long typing pauses before the text is written back.
pub const WRITE_QUIET: Duration = Duration::from_millis(400);

const KEY_CONTEXT: &str = "ScratchEditor";
#[cfg(target_os = "macos")]
const SAVE_KEY: &str = "cmd-s";
#[cfg(not(target_os = "macos"))]
const SAVE_KEY: &str = "ctrl-s";

/// Register the tab kind and the commands.
pub fn init(cx: &mut App) {
    use crate::commands::{self, Command};
    commands::register(
        cx,
        [
            Command::new(
                "files.new_scratch",
                "New scratch file",
                "File",
                NewScratchFile,
            ),
            Command::new(
                "scratch.save_as",
                "Save scratch file as…",
                "File",
                SaveScratchAs,
            )
            .key(SAVE_KEY)
            .context(KEY_CONTEXT),
        ],
    );
    coqo_ui::dock::register_tab_kind(cx, KIND, restore);
}

/// The scratch tabs alive in this process, so a split of one (which
/// rebuilds the tab from its saved state) doesn't make a second editor on
/// the same text.
#[derive(Default)]
struct Live(HashMap<(WorkspaceId, ScratchId), WeakEntity<ScratchEditor>>);

impl Global for Live {}

fn is_live(workspace: &WorkspaceId, id: &ScratchId, cx: &App) -> bool {
    cx.try_global::<Live>().is_some_and(|live| {
        live.0
            .get(&(workspace.clone(), id.clone()))
            .is_some_and(|tab| tab.upgrade().is_some())
    })
}

/// Deletes that failed while the daemon was away, sent again once it is
/// back.
#[derive(Default)]
struct PendingDeletes {
    params: Vec<ScratchParams>,
    _reconnects: Option<Subscription>,
}

impl Global for PendingDeletes {}

fn retry_later(params: ScratchParams, cx: &mut App) {
    let watching = cx
        .try_global::<PendingDeletes>()
        .is_some_and(|p| p._reconnects.is_some());
    let reconnects = match (watching, Daemon::global(cx)) {
        (false, Some(daemon)) => Some(cx.subscribe(&daemon, |_, event, cx| {
            if *event == DaemonEvent::Connected {
                let pending = std::mem::take(&mut cx.default_global::<PendingDeletes>().params);
                for params in pending {
                    forget(params, None, cx);
                }
            }
        })),
        _ => None,
    };
    let pending = cx.default_global::<PendingDeletes>();
    pending.params.push(params);
    if reconnects.is_some() {
        pending._reconnects = reconnects;
    }
}

/// Send `scratch/delete` once `after` (the tab's last write) is done.
fn forget(params: ScratchParams, after: Option<Chain>, cx: &mut App) {
    let Some(daemon) = handle(cx) else {
        retry_later(params, cx);
        return;
    };
    cx.spawn(async move |cx| {
        if let Some(after) = after {
            after.await;
        }
        match daemon.request::<sm::Delete>(params.clone()).await {
            Ok(_) => {}
            Err(DaemonError::NotConnected) => {
                cx.update(|cx| retry_later(params, cx));
            }
            Err(e) => eprintln!("coqo: couldn't forget scratch file {}: {e}", params.id),
        }
    })
    .detach();
}

fn handle(cx: &App) -> Option<DaemonHandle> {
    Daemon::global(cx).map(|d| d.read(cx).handle())
}

/// A new scratch file id: unique enough within a workspace.
fn new_id() -> ScratchId {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    ScratchId(format!("s{nanos:x}-{:x}-{n:x}", std::process::id()))
}

/// "Scratch N" with the smallest N no open scratch tab of `dock` has.
fn next_title(dock: &Entity<Dock>, cx: &App) -> String {
    let dock = dock.read(cx);
    let taken: Vec<String> = dock
        .tree()
        .tabs()
        .into_iter()
        .filter_map(|t| dock.tab(t.id)?.downcast::<ScratchEditor>())
        .map(|tab| tab.read(cx).title.clone())
        .collect();
    (1..)
        .map(|n| format!("Scratch {n}"))
        .find(|title| !taken.contains(title))
        .expect("an unused number")
}

/// Open a new scratch file in the window's workspace, in `dock`'s active
/// group. Nothing happens without a workspace.
pub fn new_scratch(dock: WeakEntity<Dock>, window: &mut Window, cx: &mut App) {
    let Some(dock) = dock.upgrade() else {
        return;
    };
    let Some(workspace) = Workspaces::for_window(window, cx)
        .and_then(|w| w.read(cx).current().map(|info| info.id.clone()))
    else {
        return;
    };
    let title = next_title(&dock, cx);
    let tab = cx.new(|cx| ScratchEditor::new(workspace, new_id(), title, true, window, cx));
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}

/// Recreate a saved scratch tab; its text comes from the daemon.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let id = ScratchId(state.get("id")?.as_str()?.to_owned());
    if !sm::is_valid_id(&id.0) || is_live(&workspace, &id, cx) {
        // A split of an open one: one editor per scratch file.
        return None;
    }
    let title = state
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Scratch")
        .to_owned();
    Some(AnyTab::new(cx.new(|cx| {
        ScratchEditor::new(workspace, id, title, false, window, cx)
    })))
}

/// The tab's writes, in order: each waits for the one before.
type Chain = Shared<LocalBoxFuture<'static, ()>>;

/// What the tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Asking the daemon for the text.
    Loading,
    /// The editor.
    Text,
    /// The daemon couldn't give the text (tried again on reconnect).
    Error(String),
}

/// The Save as… field.
struct SaveAs {
    root: RootId,
    /// The root's name, shown before the path in a multi-root workspace.
    root_name: Option<String>,
    input: Entity<PromptInput>,
    error: Option<String>,
    saving: bool,
    _events: Subscription,
}

/// A scratch tab.
pub struct ScratchEditor {
    workspace: WorkspaceId,
    id: ScratchId,
    title: String,
    /// A `coqo-syntax` language id; `None` is plain text.
    language: Option<String>,
    content: Content,
    editor: Option<Entity<CodeEditor>>,
    focus: FocusHandle,
    /// Bumped by every edit and language change.
    revision: u64,
    /// The revision the daemon has.
    written: u64,
    /// The last write (or the delete) sent, which the next one waits for.
    chain: Option<Chain>,
    /// The write waiting for typing to pause.
    _quiet: Option<Task<()>>,
    _loading: Option<Task<()>>,
    /// The tab is gone (closed or saved): nothing more is written.
    done: bool,
    save_as: Option<SaveAs>,
    picker_open: bool,
    /// The file tab that takes this tab's place once saved.
    successor: Option<AnyTab>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ScratchEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScratchEditor")
            .field("workspace", &self.workspace)
            .field("id", &self.id)
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

impl ScratchEditor {
    /// A scratch tab: `fresh` for a new one (empty, nothing to load), else
    /// one whose text the daemon has.
    pub fn new(
        workspace: WorkspaceId,
        id: ScratchId,
        title: String,
        fresh: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let me = cx.weak_entity();
        cx.default_global::<Live>()
            .0
            .insert((workspace.clone(), id.clone()), me);
        let mut subscriptions = vec![
            cx.on_release(|this, cx| this.released(cx)),
            cx.on_app_quit(|this, cx| this.flush(cx)),
        ];
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(
                cx.subscribe_in(&daemon, window, |this, _, event, window, cx| {
                    if *event == DaemonEvent::Connected {
                        this.reconnected(window, cx);
                    }
                }),
            );
        }
        let mut this = Self {
            workspace,
            id,
            title,
            language: None,
            content: Content::Loading,
            editor: None,
            focus: cx.focus_handle(),
            revision: 0,
            written: 0,
            chain: None,
            _quiet: None,
            _loading: None,
            done: false,
            save_as: None,
            picker_open: false,
            successor: None,
            _subscriptions: subscriptions,
        };
        if fresh {
            this.show_text(String::new(), window, cx);
        } else {
            this.load(window, cx);
        }
        this
    }

    /// What the tab shows.
    #[cfg(test)]
    pub fn content(&self) -> &Content {
        &self.content
    }

    /// The editor, once the text is there.
    #[cfg(test)]
    pub fn editor(&self) -> Option<&Entity<CodeEditor>> {
        self.editor.as_ref()
    }

    /// The scratch file's id.
    #[cfg(test)]
    pub fn id(&self) -> &ScratchId {
        &self.id
    }

    /// The tab's title.
    #[cfg(test)]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The highlighted language, `None` for plain text.
    #[cfg(test)]
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Whether the daemon has the latest text.
    pub fn is_written(&self) -> bool {
        self.written == self.revision
    }

    /// The Save as… field, while it is open.
    #[cfg(test)]
    pub fn save_as_input(&self) -> Option<&Entity<PromptInput>> {
        self.save_as.as_ref().map(|s| &s.input)
    }

    /// Why the last Save as… failed.
    #[cfg(test)]
    pub fn save_as_error(&self) -> Option<&str> {
        self.save_as.as_ref().and_then(|s| s.error.as_deref())
    }

    fn params(&self) -> ScratchParams {
        ScratchParams {
            workspace: self.workspace.clone(),
            id: self.id.clone(),
        }
    }

    // ---- loading ----------------------------------------------------------

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = handle(cx).filter(DaemonHandle::is_connected) else {
            // `reconnected` loads.
            return;
        };
        let get = daemon.request::<sm::Get>(self.params());
        self._loading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = get.await;
            this.update_in(cx, |this, window, cx| {
                this._loading = None;
                match result {
                    Ok(file) => {
                        this.language = file.language;
                        this.show_text(file.text, window, cx);
                    }
                    // Never written (closed before typing, say): empty.
                    Err(DaemonError::Rpc(e)) if e.code == codes::NOT_FOUND => {
                        this.show_text(String::new(), window, cx);
                    }
                    Err(DaemonError::NotConnected) => {}
                    Err(e) => {
                        this.content = Content::Error(e.to_string());
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    fn show_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let language = self.language.clone();
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(text, window, cx);
            editor.set_language(language.as_deref(), cx);
            editor
        });
        self._subscriptions.push(cx.subscribe_in(
            &editor,
            window,
            |this, _, edits: &EditorEdits, window, cx| {
                if edits.origin == EditOrigin::Local {
                    this.changed(window, cx);
                }
            },
        ));
        if self.focus.is_focused(window) {
            editor.update(cx, |editor, cx| editor.focus(window, cx));
        }
        self.editor = Some(editor);
        self.content = Content::Text;
        cx.notify();
    }

    fn reconnected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        if self.editor.is_none() {
            if self._loading.is_none() {
                self.load(window, cx);
            }
        } else if !self.is_written() {
            self.write(cx);
        }
    }

    // ---- writing back -----------------------------------------------------

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revision += 1;
        self._quiet = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(WRITE_QUIET).await;
            this.update(cx, |this, cx| this.write(cx)).ok();
        }));
        cx.notify();
    }

    /// Write the text back now, after the writes before.
    fn write(&mut self, cx: &mut Context<Self>) {
        self._quiet = None;
        if self.done || self.is_written() {
            return;
        }
        let (Some(editor), Some(daemon)) = (self.editor.as_ref(), handle(cx)) else {
            return;
        };
        if !daemon.is_connected() {
            // `reconnected` writes.
            return;
        }
        let params = PutScratchParams {
            workspace: self.workspace.clone(),
            id: self.id.clone(),
            title: self.title.clone(),
            text: editor.read(cx).text(cx),
            language: self.language.clone(),
        };
        let revision = self.revision;
        let prior = self.chain.take();
        let write = cx.spawn(async move |this, cx| {
            if let Some(prior) = prior {
                prior.await;
            }
            let result = daemon.request::<sm::Put>(params).await;
            this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.written = this.written.max(revision);
                    cx.notify();
                }
                Err(DaemonError::NotConnected) => {}
                Err(e) => eprintln!("coqo: couldn't keep scratch file {}: {e}", this.id),
            })
            .ok();
        });
        self.chain = Some(Self::chained(write, cx));
    }

    /// Run `task` to the end even if the tab goes away, and return it for
    /// the next write to wait on.
    fn chained(task: Task<()>, cx: &mut App) -> Chain {
        let chain = task.boxed_local().shared();
        cx.foreground_executor().spawn(chain.clone()).detach();
        chain
    }

    /// The app quits: write what is left and wait for it.
    fn flush(&mut self, cx: &mut Context<Self>) -> impl std::future::Future<Output = ()> + use<> {
        self.write(cx);
        let chain = self.chain.clone();
        async move {
            if let Some(chain) = chain {
                chain.await;
            }
        }
    }

    /// The tab went away without being closed (its window closed, the
    /// workspace switched): keep what was typed last.
    fn released(&mut self, cx: &mut App) {
        if let Some(live) = cx.try_global::<Live>()
            && live
                .0
                .get(&(self.workspace.clone(), self.id.clone()))
                .is_some_and(|tab| tab.upgrade().is_none())
        {
            cx.global_mut::<Live>()
                .0
                .remove(&(self.workspace.clone(), self.id.clone()));
        }
        if self.done || self.is_written() {
            return;
        }
        let (Some(editor), Some(daemon)) = (self.editor.as_ref(), handle(cx)) else {
            return;
        };
        let params = PutScratchParams {
            workspace: self.workspace.clone(),
            id: self.id.clone(),
            title: self.title.clone(),
            text: editor.read(cx).text(cx),
            language: self.language.clone(),
        };
        let prior = self.chain.take();
        cx.foreground_executor()
            .spawn(async move {
                if let Some(prior) = prior {
                    prior.await;
                }
                if let Err(e) = daemon.request::<sm::Put>(params).await {
                    eprintln!("coqo: couldn't keep a scratch file: {e}");
                }
            })
            .detach();
    }

    // ---- language -----------------------------------------------------------

    fn toggle_picker(&mut self, cx: &mut Context<Self>) {
        self.picker_open = !self.picker_open;
        cx.notify();
    }

    /// Screenshots: show the language menu.
    #[cfg(test)]
    pub fn open_picker_for_tests(&mut self, cx: &mut Context<Self>) {
        self.picker_open = true;
        cx.notify();
    }

    /// Highlight the text as `language` (`None`: plain text).
    pub fn set_language(
        &mut self,
        language: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picker_open = false;
        if language == self.language {
            cx.notify();
            return;
        }
        self.language = language;
        if let Some(editor) = &self.editor {
            let language = self.language.clone();
            editor.update(cx, |editor, cx| {
                editor.set_language(language.as_deref(), cx)
            });
        }
        self.changed(window, cx);
    }

    fn language_label(&self) -> SharedString {
        self.language
            .as_deref()
            .and_then(coqo_syntax::Language::by_id)
            .map_or("Plain text", |l| l.name())
            .into()
    }

    // ---- save as ----------------------------------------------------------

    /// Ask for a path to save to: in the folder selected in the file tree,
    /// else the workspace's first root.
    pub fn start_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done || self.editor.is_none() {
            return;
        }
        if let Some(save) = &self.save_as {
            let focus = save.input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            return;
        }
        let Some(info) = Workspaces::for_window(window, cx)
            .and_then(|w| w.read(cx).current().cloned())
            .filter(|info| info.id == self.workspace)
        else {
            return;
        };
        let Some(first) = info.roots.first() else {
            return;
        };
        let selected = FileTree::for_window(window, cx)
            .and_then(|tree| tree.read(cx).selected_folder())
            .filter(|(root, _)| info.roots.iter().any(|r| r.id == *root));
        let (root, folder) = selected.unwrap_or((first.id, String::new()));
        let root_name = (info.roots.len() > 1)
            .then(|| info.roots.iter().find(|r| r.id == root))
            .flatten()
            .map(|r| r.name.clone());
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let input = cx.new(|cx| {
            let mut input = PromptInput::new("path/to/notes.md", 1, 1, window, cx);
            input.set_text(prefix, window, cx);
            input
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            PromptInputEvent::Submit => this.finish_save_as(window, cx),
            PromptInputEvent::Cancel => this.cancel_save_as(window, cx),
            PromptInputEvent::Changed => {
                if let Some(save) = this.save_as.as_mut()
                    && save.error.take().is_some()
                {
                    cx.notify();
                }
            }
            PromptInputEvent::Key(_) | PromptInputEvent::PasteImage => {}
        });
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.save_as = Some(SaveAs {
            root,
            root_name,
            input,
            error: None,
            saving: false,
            _events: events,
        });
        self.picker_open = false;
        cx.notify();
    }

    fn cancel_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_as.take().is_some() {
            if let Some(editor) = &self.editor {
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
            cx.notify();
        }
    }

    /// Write the file, then hand the tab's place to a file tab on it.
    fn finish_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let Some(save) = self.save_as.as_mut() else {
            return;
        };
        if save.saving {
            return;
        }
        let path = save.input.read(cx).text(cx).trim().to_owned();
        if path.is_empty() || path.ends_with('/') {
            save.error = Some("Name the file, such as notes.md".into());
            cx.notify();
            return;
        }
        let Some(daemon) = handle(cx).filter(DaemonHandle::is_connected) else {
            save.error = Some("coqod isn't connected".into());
            cx.notify();
            return;
        };
        save.saving = true;
        let root = save.root;
        let params = SaveScratchParams {
            workspace: self.workspace.clone(),
            id: self.id.clone(),
            root,
            path,
            text: editor.read(cx).text(cx),
        };
        // After the writes before, so none of them lands after the save.
        let prior = self.chain.take();
        let saved = cx.spawn_in(window, async move |this, cx| {
            if let Some(prior) = prior {
                prior.await;
            }
            let result = daemon.request::<sm::SaveAs>(params).await;
            this.update_in(cx, |this, window, cx| this.saved(root, result, window, cx))
                .ok();
        });
        self.chain = Some(Self::chained(saved, cx));
        cx.notify();
    }

    fn saved(
        &mut self,
        root: RootId,
        result: Result<sm::SavedScratch, DaemonError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(saved) => {
                self.done = true;
                self.save_as = None;
                let workspace = self.workspace.clone();
                super::finder::RecentFiles::touch(&workspace, root, &saved.path, cx);
                let file =
                    cx.new(|cx| FileEditor::new(workspace, root, saved.path.clone(), window, cx));
                if let Some(focus) = TabItem::focus_handle(file.read(cx), cx) {
                    window.focus(&focus, cx);
                }
                self.successor = Some(AnyTab::new(file));
            }
            Err(e) => {
                if let Some(save) = self.save_as.as_mut() {
                    save.saving = false;
                    save.error = Some(match e {
                        DaemonError::Rpc(e) if e.code == codes::ALREADY_EXISTS => {
                            "A file with that name exists".into()
                        }
                        DaemonError::Rpc(e) => e.message,
                        e => e.to_string(),
                    });
                }
            }
        }
        cx.notify();
    }
}

impl TabItem for ScratchEditor {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.title.clone().into()
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::FilePen)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(format!("{}/{}", self.workspace, self.id).into())
    }

    fn save(&self, _: &App) -> Value {
        // Never the text: the layout is no place for it.
        json!({ "workspace": self.workspace.0, "id": self.id.0, "title": self.title })
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        match &self.editor {
            Some(editor) => Some(editor.read(cx).focus_handle(cx)),
            None => Some(self.focus.clone()),
        }
    }

    fn on_close(&mut self, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        self._quiet = None;
        forget(self.params(), self.chain.take(), cx);
    }

    fn take_successor(&mut self, _: &mut Context<Self>) -> Option<AnyTab> {
        self.successor.take()
    }
}

impl ScratchEditor {
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let bar = div()
            .id("scratch-header")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .h(px(28.))
            .px(px(14.))
            .gap(px(6.))
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla());
        if let Some(save) = &self.save_as {
            let border = if save.error.is_some() {
                p.rose.hsla()
            } else {
                p.blue.alpha(0.6)
            };
            return bar
                .child(div().flex_none().child("Save as"))
                .children(save.root_name.clone().map(|name| {
                    div()
                        .flex_none()
                        .text_color(p.text_subtle.hsla())
                        .child(format!("{name}/"))
                }))
                .child(
                    div()
                        .id("scratch-save-as-field")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(420.))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .px(px(6.))
                        .rounded(px(6.))
                        .bg(p.panel_raised.hsla())
                        .border_1()
                        .border_color(border)
                        .overflow_hidden()
                        .text_color(p.text.hsla())
                        .child(save.input.clone()),
                )
                .children(save.error.clone().map(|error| {
                    div()
                        .id("scratch-save-as-error")
                        .test_support()
                        .flex_none()
                        .text_color(p.rose.hsla())
                        .child(error)
                }))
                .into_any_element();
        }
        let text_button = |id: &'static str| {
            div()
                .id(id)
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(p.surface.hsla()).text_color(p.text.hsla()))
        };
        bar.child(
            text_button("scratch-language")
                .child(self.language_label())
                .child(icon(Icon::ChevronDown, px(11.), p.text_subtle.hsla()))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(cx))),
        )
        .child(div().flex_1())
        .child(
            text_button("scratch-save-as")
                .child("Save as…")
                .on_click(cx.listener(|this, _, window, cx| this.start_save_as(window, cx))),
        )
        .into_any_element()
    }

    fn render_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut languages: Vec<&'static coqo_syntax::Language> =
            coqo_syntax::languages().iter().collect();
        languages.sort_by_key(|l| l.name().to_lowercase());
        let row = |id: SharedString, label: SharedString, selected: bool| {
            div()
                .id(coqo_ui::gpui::ElementId::Name(id))
                .test_support()
                .flex()
                .items_center()
                .gap(px(8.))
                .mx(px(6.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(8.))
                .cursor_pointer()
                .text_color(p.text.hsla())
                .hover(|s| s.bg(p.surface_selected.hsla()))
                .when(selected, |row| row.bg(p.surface_selected.hsla()))
                .child(label)
        };
        let mut card = popup("scratch-language-menu", cx)
            .test_support()
            .w(px(200.))
            .py(px(6.))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.picker_open = false;
                cx.notify();
            }))
            .child(
                row(
                    "scratch-language-plain".into(),
                    "Plain text".into(),
                    self.language.is_none(),
                )
                .on_click(cx.listener(|this, _, window, cx| this.set_language(None, window, cx))),
            );
        for lang in languages {
            let id = lang.id();
            card = card.child(
                row(
                    format!("scratch-language-{id}").into(),
                    lang.name().into(),
                    self.language.as_deref() == Some(id),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_language(Some(id.to_owned()), window, cx)
                })),
            );
        }
        // Deferred: drawn over the editor, whatever it paints (#889).
        deferred(div().absolute().top(px(30.)).left(px(10.)).child(card))
            .with_priority(3)
            .into_any_element()
    }
}

impl Render for ScratchEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let body = match (&self.content, &self.editor) {
            (Content::Text, Some(editor)) => div()
                .flex_1()
                .min_h_0()
                .pt(px(6.))
                .child(editor.clone())
                .into_any_element(),
            (Content::Error(e), _) => div()
                .id("scratch-message")
                .test_support()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(icon(Icon::FilePen, px(24.), p.text_subtle.hsla()))
                .child(
                    div()
                        .font_weight(coqo_ui::gpui::FontWeight::SEMIBOLD)
                        .child("Couldn't load the scratch file"),
                )
                .child(
                    div()
                        .text_size(m.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child(e.clone()),
                )
                .into_any_element(),
            _ => div()
                .id("scratch-message")
                .test_support()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(m.text_sm)
                .text_color(p.text_muted.hsla())
                .child("Loading…")
                .into_any_element(),
        };
        let header = (self.content == Content::Text).then(|| self.render_header(cx));
        let picker = self.picker_open.then(|| self.render_picker(cx));
        div()
            .id("scratch-editor")
            .test_support()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &SaveScratchAs, window, cx| this.start_save_as(window, cx)),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .children(header)
            .child(body)
            .children(picker)
    }
}

/// The scratch-file actions every workbench window handles.
pub fn window_actions(
    el: coqo_ui::gpui::Stateful<coqo_ui::gpui::Div>,
    cx: &mut coqo_ui::gpui::Context<crate::shell::Shell>,
) -> coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
    use coqo_ui::gpui::InteractiveElement as _;
    el.on_action(cx.listener(|shell, _: &NewScratchFile, window, cx| {
        new_scratch(shell.dock().downgrade(), window, cx)
    }))
}
