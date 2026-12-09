// SPDX-License-Identifier: Apache-2.0

//! The ⚡ bolt (board 1, PLAN §7.1.1, #48): which languages' servers run in
//! the window's workspace.
//!
//! - The top bar's button, "Intellisense · 1 of 3", opens a popover with one
//!   switch per language found in the workspace, its server, state and
//!   memory, and the agent policy ("Let agents wake a sleeping server").
//!   A language whose server is missing shows "Not installed" and Install,
//!   or, for a server the user brings under their own license (JetBrains'
//!   IntelliJ server for Java and Kotlin, ADR 0047), what it needs and a
//!   link to its docs: never Install.
//! - The status bar says which languages are on ("⚡ Kotlin on"), which are
//!   syntax only, and how much memory the servers take.
//! - A file tab whose language is on carries a ⚡ ([`on_for_file`]).
//!
//! The daemon decides (`intellisense/*`); [`Bolt`] holds its last answer per
//! workspace, follows `intellisense/changes`, and asks again every few
//! seconds while a server runs, for its memory.

mod view;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use coqo_protocol::methods::intellisense::{
    self as ism, LanguageInfo, LanguageState, ListParams, ListResult,
};
use coqo_protocol::methods::langservers::{self as lsm, ManagedServer};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    gpui::{
        AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, Global, Task, Window,
    },
    slots::{Slot, Slots},
};
use serde_json::json;

use crate::daemon::{Daemon, DaemonEvent};

/// `intellisense.agents_wake` (the daemon's setting).
pub const AGENTS_WAKE: &str = "intellisense.agents_wake";
/// How often the list is asked again while a server runs (its memory).
const POLL: Duration = Duration::from_secs(4);

/// How long to wait before following the changes again after the stream
/// ended.
const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);
/// A click on the button right after a click outside closed the popover is
/// that same click.
const REOPEN_GUARD: Duration = Duration::from_millis(250);

/// One workspace's bolt.
#[derive(Default)]
struct Entry {
    list: Option<ListResult>,
    error: Option<String>,
    /// A fetch is in flight; `again`: another one was asked for meanwhile.
    fetching: bool,
    again: bool,
    _changes: Option<Task<()>>,
    _poll: Option<Task<()>>,
}

/// The bolt's state for every workspace a window shows.
#[derive(Default)]
pub struct Bolt {
    workspaces: HashMap<WorkspaceId, Entry>,
    /// The views that follow each workspace; it is followed while any does.
    /// Kept apart from `workspaces`: a reconnect rebuilds those.
    holders: HashMap<WorkspaceId, HashSet<EntityId>>,
    /// Languages whose switch was flipped and not answered yet.
    pending: HashSet<(WorkspaceId, String)>,
    /// What `langservers/list` says about the servers (id to server): the
    /// confirm line and the runtime problem of a Not installed row.
    servers: HashMap<String, ManagedServer>,
    open_in: Option<AnyWindowHandle>,
    closed_at: Option<Instant>,
    _daemon: Option<coqo_ui::gpui::Subscription>,
}

struct GlobalBolt(Entity<Bolt>);

impl Global for GlobalBolt {}

/// Register the bolt's chrome: the top bar's button, the status bar's
/// summary and memory.
pub fn init(cx: &mut App) {
    let bolt = cx.new(|cx| {
        let mut bolt = Bolt::default();
        coqo_ui::dismiss::on_window_deactivated(cx, Bolt::close);
        if let Some(daemon) = Daemon::global(cx) {
            bolt._daemon = Some(cx.subscribe(
                &daemon,
                |this: &mut Bolt, _, event: &DaemonEvent, cx| {
                    if matches!(event, DaemonEvent::Connected) {
                        this.workspaces.clear();
                        let held: Vec<(WorkspaceId, Vec<EntityId>)> = this
                            .holders
                            .iter()
                            .map(|(ws, h)| (ws.clone(), h.iter().copied().collect()))
                            .collect();
                        for (ws, holders) in held {
                            for holder in holders {
                                this.watch(ws.clone(), holder, cx);
                            }
                        }
                    }
                },
            ));
        }
        bolt
    });
    cx.set_global(GlobalBolt(bolt));
    let file = crate::files::editor::KEY_CONTEXT;
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new(
                "intellisense.show_log",
                "Show language server log",
                "Intellisense",
                ShowServerLog,
            )
            .context(file),
            crate::commands::Command::new(
                "intellisense.restart",
                "Restart language server",
                "Intellisense",
                RestartServer,
            )
            .context(file),
        ],
    );
    Slots::register(cx, Slot::TopBarEnd, "bolt", 0, view::top_bar_item);
    Slots::register(
        cx,
        Slot::StatusBarStart,
        "intellisense",
        20,
        view::status_item,
    );
    Slots::register(
        cx,
        Slot::StatusBarEnd,
        "intellisense-memory",
        20,
        view::memory_item,
    );
}

/// Whether `file_name`'s language has intellisense on in `workspace` (the
/// tab's ⚡).
pub fn on_for_file(cx: &App, workspace: &WorkspaceId, file_name: &str) -> bool {
    let Some(bolt) = Bolt::global(cx) else {
        return false;
    };
    let Some(ext) = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
    else {
        return false;
    };
    bolt.read(cx).list(workspace).is_some_and(|l| {
        l.languages
            .iter()
            .any(|lang| is_running(lang) && lang.extensions.contains(&ext))
    })
}

/// The bolt's row for `file_name`'s language in `workspace`, if the
/// language has a server.
pub fn language_for_file(
    cx: &App,
    workspace: &WorkspaceId,
    file_name: &str,
) -> Option<LanguageInfo> {
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())?;
    Bolt::global(cx)?
        .read(cx)
        .list(workspace)?
        .languages
        .iter()
        .find(|lang| lang.extensions.contains(&ext))
        .cloned()
}

use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    intellisense,
    [
        /// Open the log of the file's language server.
        ShowServerLog,
        /// Restart the file's language server.
        RestartServer,
    ]
);

/// Whether the bolt has `workspace`'s languages yet: until its first
/// `intellisense/list` answers, a file's language is unknown, not absent.
fn languages_known(cx: &App, workspace: &WorkspaceId) -> bool {
    Bolt::global(cx).is_some_and(|b| b.read(cx).list(workspace).is_some())
}

/// What to say when `language_for_file` found nothing (#545).
fn no_language(cx: &App, workspace: &WorkspaceId) -> String {
    if languages_known(cx, workspace) {
        "This file's language has no language server".into()
    } else {
        "Coqo is still finding this workspace's language servers".into()
    }
}

/// Say `text` the way navigation does (a notice over the workbench).
fn say(text: String, window: &mut Window, cx: &mut App) {
    if let Some(nav) = crate::codenav::Navigator::for_window(window, cx) {
        nav.update(cx, |nav, cx| nav.say(text, window, cx));
    }
}

/// "Show language server log" for `file_name` in `workspace` (#516).
pub fn show_log_for(workspace: &WorkspaceId, file_name: &str, window: &mut Window, cx: &mut App) {
    match language_for_file(cx, workspace, file_name) {
        Some(LanguageInfo { log: Some(log), .. }) => open_log(workspace, &log, window, cx),
        Some(lang) => say(
            format!("The {} server has no log yet: it has not run", lang.name),
            window,
            cx,
        ),
        None => say(no_language(cx, workspace), window, cx),
    }
}

/// "Restart language server" for `file_name` in `workspace` (#516).
pub fn restart_for(workspace: &WorkspaceId, file_name: &str, window: &mut Window, cx: &mut App) {
    let Some(lang) = language_for_file(cx, workspace, file_name) else {
        say(no_language(cx, workspace), window, cx);
        return;
    };
    if !is_running(&lang) {
        say(format!("Intellisense is off for {}", lang.name), window, cx);
        return;
    }
    if let Some(bolt) = Bolt::global(cx) {
        bolt.update(cx, |b, cx| b.restart(workspace, &lang.server, cx));
    }
    say(format!("Restarting the {} server", lang.name), window, cx);
}

/// Open the language server log at `path` (#516), read-only, in `window`'s
/// dock.
pub fn open_log(workspace: &WorkspaceId, path: &str, window: &mut Window, cx: &mut App) {
    use coqo_protocol::methods::lsp::{Location, Pos, Target, TextRange};
    let Some(nav) = crate::codenav::Navigator::for_window(window, cx) else {
        return;
    };
    let location = Location {
        target: Target::External {
            path: path.to_owned(),
        },
        uri: format!("file://{path}"),
        range: TextRange::new(Pos::new(0, 0), Pos::new(0, 0)),
        selection: None,
        origin: None,
        server: "log".into(),
    };
    // After the action that asked (a file tab's) is done with its tab.
    let workspace = workspace.clone();
    window.defer(cx, move |window, cx| {
        nav.update(cx, |nav, cx| {
            nav.jump(&workspace, &location, None, window, cx)
        });
    });
}

/// Whether the language is on (or awake for an agent) and its server can
/// run.
pub fn is_running(lang: &LanguageInfo) -> bool {
    (lang.on || lang.woken_by_agent)
        && !matches!(
            lang.state,
            LanguageState::Missing | LanguageState::Installing | LanguageState::Failed
        )
}

impl Bolt {
    /// The app's bolt, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<Bolt>> {
        cx.try_global::<GlobalBolt>().map(|g| g.0.clone())
    }

    /// The daemon's last answer for `workspace`.
    pub fn list(&self, workspace: &WorkspaceId) -> Option<&ListResult> {
        self.workspaces.get(workspace)?.list.as_ref()
    }

    /// The last failure for `workspace` (a switch that did not apply).
    pub fn error(&self, workspace: &WorkspaceId) -> Option<&str> {
        self.workspaces.get(workspace)?.error.as_deref()
    }

    /// The Language servers page's entry for `server`.
    pub fn server(&self, server: &str) -> Option<&ManagedServer> {
        self.servers.get(server)
    }

    pub fn is_pending(&self, workspace: &WorkspaceId, language: &str) -> bool {
        self.pending
            .contains(&(workspace.clone(), language.to_owned()))
    }

    /// Whether the popover is open in `window`.
    pub fn is_open_in(&self, window: AnyWindowHandle) -> bool {
        self.open_in == Some(window)
    }

    /// Open the popover in `window`, or close it.
    pub fn toggle(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.open_in == Some(window) {
            self.close(cx);
            return;
        }
        if self.closed_at.is_some_and(|t| t.elapsed() < REOPEN_GUARD) {
            return;
        }
        self.open_in = Some(window);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open_in.take().is_some() {
            self.closed_at = Some(Instant::now());
            cx.notify();
        }
    }

    /// `holder` (a view) follows `workspace`'s languages until it calls
    /// [`unwatch`](Self::unwatch). They are followed once, however many
    /// views hold them: listed, and again on every change.
    pub fn watch(&mut self, workspace: WorkspaceId, holder: EntityId, cx: &mut Context<Self>) {
        self.holders
            .entry(workspace.clone())
            .or_default()
            .insert(holder);
        if self.workspaces.contains_key(&workspace) {
            return;
        }
        if !Daemon::global(cx).is_some_and(|d| d.read(cx).is_connected()) {
            return;
        }
        let ws = workspace.clone();
        let follow = cx.spawn(async move |this, cx| {
            // A stream that ends while connected (this client lagged, or the
            // subscription failed) is subscribed again, then the list is
            // fetched for what was missed. It stops when the daemon goes: a
            // new connection watches again.
            loop {
                let Ok(Some(changes)) = this.update(cx, |_, cx| {
                    Daemon::global(cx)
                        .filter(|d| d.read(cx).is_connected())
                        .map(|d| {
                            d.read(cx).subscribe::<ism::Changes>(ListParams {
                                workspace: ws.clone(),
                            })
                        })
                }) else {
                    return;
                };
                if let Ok(mut stream) = changes.await {
                    while let Some(Ok(_)) = stream.next().await {
                        if this.update(cx, |this, cx| this.fetch(&ws, cx)).is_err() {
                            return;
                        }
                    }
                }
                cx.background_executor().timer(RESUBSCRIBE_DELAY).await;
                if this.update(cx, |this, cx| this.fetch(&ws, cx)).is_err() {
                    return;
                }
            }
        });
        let ws = workspace.clone();
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let running = this.update(cx, |this, cx| {
                    let running = this.list(&ws).is_some_and(|l| {
                        // Only a server that runs changes by itself (memory,
                        // indexing). Missing, Failed and Installing rows wait
                        // for a change event.
                        l.languages.iter().any(|l| {
                            l.rss_bytes.is_some()
                                || matches!(
                                    l.state,
                                    LanguageState::Starting
                                        | LanguageState::Indexing
                                        | LanguageState::Ready
                                )
                        })
                    });
                    if running {
                        this.fetch(&ws, cx);
                    }
                });
                if running.is_err() {
                    return;
                }
            }
        });
        self.workspaces.insert(
            workspace.clone(),
            Entry {
                _changes: Some(follow),
                _poll: Some(poll),
                ..Entry::default()
            },
        );
        self.fetch(&workspace, cx);
    }

    /// `holder` no longer follows `workspace`; the last one to let go stops
    /// its subscription and poll.
    pub fn unwatch(&mut self, workspace: &WorkspaceId, holder: EntityId, cx: &mut Context<Self>) {
        let Some(holders) = self.holders.get_mut(workspace) else {
            return;
        };
        holders.remove(&holder);
        if holders.is_empty() {
            self.holders.remove(workspace);
            if self.workspaces.remove(workspace).is_some() {
                cx.notify();
            }
        }
    }

    /// Whether `workspace` is followed.
    #[cfg(test)]
    pub fn is_watching(&self, workspace: &WorkspaceId) -> bool {
        self.holders.contains_key(workspace)
    }

    /// Ask the daemon for `workspace`'s languages.
    fn fetch(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        let Some(entry) = self.workspaces.get_mut(workspace) else {
            return;
        };
        if entry.fetching {
            entry.again = true;
            return;
        }
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        entry.fetching = true;
        let call = daemon.read(cx).request::<ism::List>(ListParams {
            workspace: workspace.clone(),
        });
        let ws = workspace.clone();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(entry) = this.workspaces.get_mut(&ws) else {
                    return;
                };
                entry.fetching = false;
                let changed;
                match result {
                    Ok(list) => {
                        let missing = list
                            .languages
                            .iter()
                            .any(|l| l.state == LanguageState::Missing);
                        let was_missing = entry.list.as_ref().is_some_and(|l| {
                            l.languages
                                .iter()
                                .any(|l| l.state == LanguageState::Missing)
                        });
                        changed = entry.list.as_ref() != Some(&list) || entry.error.is_some();
                        entry.list = Some(list);
                        entry.error = None;
                        // The servers' install info changes when a row turns
                        // Missing, not on every poll.
                        if missing && (!was_missing || this.servers.is_empty()) {
                            this.fetch_servers(cx);
                        }
                    }
                    Err(e) => {
                        let text = error_text(&e);
                        changed = entry.error.as_deref() != Some(text.as_str());
                        entry.error = Some(text);
                    }
                }
                let Some(entry) = this.workspaces.get_mut(&ws) else {
                    return;
                };
                if std::mem::take(&mut entry.again) {
                    this.fetch(&ws, cx);
                }
                if changed {
                    cx.notify();
                    // File tabs read the bolt for their ⚡.
                    cx.refresh_windows();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Ask the daemon what installing each server would fetch, and what
    /// blocks it (a missing runtime).
    fn fetch_servers(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<lsm::List>(lsm::ListParams::default());
        cx.spawn(async move |this, cx| {
            if let Ok(list) = call.await {
                this.update(cx, |this, cx| {
                    this.servers = list
                        .servers
                        .into_iter()
                        .map(|s| (s.id.clone(), s))
                        .collect();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Switch `language` on or off in `workspace`.
    pub fn set(
        &mut self,
        workspace: &WorkspaceId,
        language: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        // Shown at once; the daemon's answer replaces it.
        if let Some(row) = self.row_mut(workspace, language) {
            row.on = on;
            row.woken_by_agent = false;
        }
        self.pending
            .insert((workspace.clone(), language.to_owned()));
        cx.notify();
        let call = daemon.read(cx).request::<ism::Set>(ism::SetParams {
            workspace: workspace.clone(),
            language: language.to_owned(),
            on,
        });
        self.answer_with(workspace, language, call, cx);
    }

    /// Restart `server` in `workspace` (#516): stop it, then start it.
    pub fn restart(&mut self, workspace: &WorkspaceId, server: &str, cx: &mut Context<Self>) {
        use coqo_protocol::methods::lsp as lspm;
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let params = lspm::ServerParams {
            workspace: workspace.clone(),
            server: server.to_owned(),
        };
        let stop = daemon.read(cx).request::<lspm::Stop>(params.clone());
        // Its row says how the start goes (a failed start: "stopped" and
        // why), so the answers themselves are not shown.
        cx.spawn(async move |_, cx| {
            let _ = stop.await;
            let start = daemon.update(cx, |d, _| d.request::<lspm::Start>(params));
            let _ = start.await;
        })
        .detach();
    }

    /// Answer the question `language`'s row asks with `value` (#687: trust
    /// a Gradle wrapper); its server restarts.
    pub fn answer(
        &mut self,
        workspace: &WorkspaceId,
        language: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        self.pending
            .insert((workspace.clone(), language.to_owned()));
        cx.notify();
        let call = daemon.read(cx).request::<ism::Answer>(ism::AnswerParams {
            workspace: workspace.clone(),
            language: language.to_owned(),
            value: value.to_owned(),
        });
        self.answer_with(workspace, language, call, cx);
    }

    /// Install `language`'s missing server.
    pub fn install(&mut self, workspace: &WorkspaceId, language: &str, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        self.pending
            .insert((workspace.clone(), language.to_owned()));
        cx.notify();
        let call = daemon.read(cx).request::<ism::Install>(ism::InstallParams {
            workspace: workspace.clone(),
            language: language.to_owned(),
        });
        self.answer_with(workspace, language, call, cx);
    }

    fn answer_with(
        &mut self,
        workspace: &WorkspaceId,
        language: &str,
        call: impl Future<Output = Result<LanguageInfo, crate::daemon::DaemonError>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let (ws, lang) = (workspace.clone(), language.to_owned());
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&(ws.clone(), lang.clone()));
                match result {
                    Ok(row) => {
                        if let Some(old) = this.row_mut(&ws, &lang) {
                            *old = row;
                        }
                        if let Some(e) = this.workspaces.get_mut(&ws) {
                            e.error = None;
                        }
                    }
                    Err(e) => {
                        if let Some(entry) = this.workspaces.get_mut(&ws) {
                            entry.error = Some(error_text(&e));
                        }
                    }
                }
                this.fetch(&ws, cx);
                cx.notify();
                cx.refresh_windows();
            })
            .ok();
        })
        .detach();
    }

    /// Let agents wake sleeping servers, or not (the user's setting).
    pub fn set_agents_wake(&mut self, on: bool, cx: &mut Context<Self>) {
        for entry in self.workspaces.values_mut() {
            if let Some(list) = &mut entry.list {
                list.agents_wake = on;
            }
        }
        crate::settings::set(cx, AGENTS_WAKE, Some(json!(on)), None);
        cx.notify();
    }

    fn row_mut(&mut self, workspace: &WorkspaceId, language: &str) -> Option<&mut LanguageInfo> {
        self.workspaces
            .get_mut(workspace)?
            .list
            .as_mut()?
            .languages
            .iter_mut()
            .find(|l| l.id == language)
    }

    /// Show `list` for `workspace` without the daemon, for tests and
    /// screenshots.
    #[cfg(test)]
    pub fn set_for_tests(
        &mut self,
        workspace: WorkspaceId,
        list: ListResult,
        cx: &mut Context<Self>,
    ) {
        self.workspaces.insert(
            workspace,
            Entry {
                list: Some(list),
                ..Entry::default()
            },
        );
        cx.notify();
        cx.refresh_windows();
    }

    /// Show the Language servers page's answer, without the daemon.
    #[cfg(test)]
    pub fn set_servers_for_tests(&mut self, servers: Vec<ManagedServer>, cx: &mut Context<Self>) {
        self.servers = servers.into_iter().map(|s| (s.id.clone(), s)).collect();
        cx.notify();
        cx.refresh_windows();
    }

    /// Open the popover in `window`, for tests and screenshots.
    #[cfg(test)]
    pub fn open_for_tests(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        self.open_in = Some(window);
        cx.notify();
    }
}

// ---- text -------------------------------------------------------------------------

/// "1.4 GB", "350 MB".
pub fn bytes(n: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let mb = n as f64 / MB;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{} MB", mb.round().max(1.0))
    }
}

/// The row's second line: "kotlin-lsp · indexed · 1.4 GB", "jdtls ·
/// sleeping · ~1.1 GB when on", "jdtls · Not installed".
pub fn detail(lang: &LanguageInfo) -> String {
    let mut parts = vec![lang.server_label.clone()];
    let state = match lang.state {
        LanguageState::Sleeping => "sleeping".to_owned(),
        LanguageState::Starting => "starting…".to_owned(),
        LanguageState::Indexing => match lang.progress.as_ref().and_then(|p| p.percentage) {
            Some(pc) => format!("indexing {pc}%"),
            None => "indexing…".to_owned(),
        },
        LanguageState::Ready => "indexed".to_owned(),
        LanguageState::Failed if lang.expired => "expired".to_owned(),
        LanguageState::Failed => "stopped after crashes".to_owned(),
        LanguageState::Missing => match &lang.needs {
            Some(needs) => needs.label.clone(),
            None => "Not installed".to_owned(),
        },
        LanguageState::Installing => match lang.progress.as_ref().and_then(|p| p.percentage) {
            Some(pc) => format!("installing {pc}%"),
            None => "installing…".to_owned(),
        },
    };
    parts.push(state);
    match (lang.rss_bytes, lang.estimate_bytes, lang.state) {
        (Some(rss), _, _) => parts.push(bytes(rss)),
        (None, Some(est), LanguageState::Sleeping) => {
            parts.push(format!("~{} when on", bytes(est)))
        }
        _ => {}
    }
    if lang.woken_by_agent {
        parts.push("woken by an agent".into());
    }
    parts.join(" · ")
}

/// What a failed call says: the daemon's own words, never a bare "error"
/// (#818).
pub fn error_text(e: &crate::daemon::DaemonError) -> String {
    let text = e.to_string();
    let t = text.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("error") {
        match e.code() {
            Some(code) => format!("The language server failed without saying why (code {code})"),
            None => "The language server failed without saying why".to_owned(),
        }
    } else {
        text
    }
}

/// Whether the row needs the user's eye: its server stopped, or it runs but
/// says what keeps it from working (a project that failed to load, #522).
pub fn needs_attention(lang: &LanguageInfo) -> bool {
    if lang.stalled {
        return true;
    }
    match lang.state {
        LanguageState::Failed => true,
        LanguageState::Ready | LanguageState::Indexing => lang.message.is_some(),
        _ => false,
    }
}

/// The row's one short state word: "ready", "indexing 40%", "sleeping",
/// "missing", "problem" (ready, but its server says what is wrong), "not
/// responding" (#516). The rest is [`row_tooltip`].
pub fn state_word(lang: &LanguageInfo) -> String {
    if lang.stalled {
        return "not responding".to_owned();
    }
    match lang.state {
        LanguageState::Ready if lang.message.is_some() => "problem".to_owned(),
        LanguageState::Sleeping => "sleeping".to_owned(),
        LanguageState::Starting => "starting".to_owned(),
        LanguageState::Indexing => match lang.progress.as_ref().and_then(|p| p.percentage) {
            Some(pc) => format!("indexing {pc}%"),
            None => "indexing".to_owned(),
        },
        LanguageState::Ready => "ready".to_owned(),
        // Its server's build has expired and nothing replaces it (#817).
        LanguageState::Failed if lang.expired => "expired".to_owned(),
        LanguageState::Failed => "stopped".to_owned(),
        LanguageState::Missing => "missing".to_owned(),
        LanguageState::Installing => {
            // What it needs before it starts (#687): "installing JDK 25".
            let what = installing_what(lang)
                .map(|w| format!(" {w}"))
                .unwrap_or_default();
            match lang.progress.as_ref().and_then(|p| p.percentage) {
                Some(pc) => format!("installing{what} {pc}%"),
                None => format!("installing{what}"),
            }
        }
    }
}

/// What a server's row installs besides the server, from its message
/// ("Installing JDK 25 for JDT LS…" is `JDK 25`), #687.
pub fn installing_what(lang: &LanguageInfo) -> Option<String> {
    let rest = lang.message.as_deref()?.strip_prefix("Installing ")?;
    let what = rest.split(" for ").next()?.trim_end_matches('…').trim();
    (!what.is_empty() && what.len() <= 24).then(|| what.to_owned())
}

/// The row's tooltip: [`detail`], then what Install fetches, why it can't
/// install, where a server you bring was looked for (#515), the server's
/// own words, and which copy of it runs and why another was skipped
/// (#817), one per line.
pub fn row_tooltip(
    lang: &LanguageInfo,
    confirm: Option<&str>,
    blocked: Option<&str>,
    searched: Option<&str>,
) -> String {
    let mut lines = vec![detail(lang)];
    lines.extend(
        [
            confirm,
            blocked,
            searched,
            lang.message.as_deref(),
            lang.note.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::to_owned),
    );
    lines.join("\n")
}

/// The button's tooltip and accessible label: "Language intelligence:
/// Kotlin on, Java and Go off", or `None` when the workspace has no
/// language with a server. The button itself shows only the bolt.
pub fn button_label(list: Option<&ListResult>) -> Option<String> {
    let list = list?;
    if list.languages.is_empty() {
        return None;
    }
    let (on, off): (Vec<&LanguageInfo>, Vec<&LanguageInfo>) =
        list.languages.iter().partition(|l| is_running(l));
    let names = |ls: &[&LanguageInfo]| match ls {
        [] => String::new(),
        [one] => one.name.clone(),
        [init @ .., last] => format!(
            "{} and {}",
            init.iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            last.name
        ),
    };
    let mut parts = Vec::new();
    if !on.is_empty() {
        parts.push(format!("{} on", names(&on)));
    }
    if !off.is_empty() {
        parts.push(format!("{} off", names(&off)));
    }
    Some(format!("Language intelligence: {}", parts.join(", ")))
}

/// The status bar's summary: ("⚡ Kotlin on", "Java, Go · syntax only").
pub fn summary(list: &ListResult) -> (Option<String>, Option<String>) {
    let (on, off): (Vec<&LanguageInfo>, Vec<&LanguageInfo>) =
        list.languages.iter().partition(|l| is_running(l));
    let names = |ls: &[&LanguageInfo]| {
        ls.iter()
            .map(|l| l.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let on = (!on.is_empty()).then(|| format!("⚡ {} on", names(&on)));
    let off = (!off.is_empty()).then(|| {
        if on.is_none() {
            "Syntax only".to_owned()
        } else {
            format!("{} · syntax only", names(&off))
        }
    });
    (on, off)
}

/// The languages switched on whose server needs the user (#1164): it
/// failed, is not installed, or is being installed, as "Java failed",
/// "Go not installed", "Rust installing". The status bar shows these beside
/// what runs; off and syntax-only languages are only in its tooltip.
pub fn needs_user(list: &ListResult) -> Option<String> {
    let parts: Vec<String> = list
        .languages
        .iter()
        .filter(|l| l.on)
        .filter_map(|l| {
            let what = match l.state {
                LanguageState::Failed => "failed",
                LanguageState::Missing => "not installed",
                LanguageState::Installing => "installing",
                _ => return None,
            };
            Some(format!("{} {what}", l.name))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Memory of every running server, if any runs; a server two languages
/// share (Java and Kotlin) counts once.
pub fn total_memory(list: &ListResult) -> Option<u64> {
    let mut seen = HashSet::new();
    list.languages
        .iter()
        .filter(|l| seen.insert(l.server.as_str()))
        .filter_map(|l| l.rss_bytes)
        .reduce(|a, b| a + b)
}
