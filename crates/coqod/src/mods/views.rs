// SPDX-License-Identifier: Apache-2.0

//! Views, events and commands between windows and mods (#927, ADR 0055
//! "coqod ↔ mod: stdio" and "UI ↔ coqod").
//!
//! - **Instances.** A window subscribes to `mods/view` with `{ mod, view,
//!   kind, workspace, params }`. Every subscription with the same mod,
//!   view, kind, workspace and params (compared as canonical JSON) shares
//!   one instance: the mod hears `view/open` once, when the first one
//!   arrives (or when the mod connects), and `view/close` when the last one
//!   goes. `view` must be one of the manifest's tabs or panes of that kind.
//! - **Updates.** Each subscription's first event is the instance's current
//!   state, then each change. The mod's `view/render` replaces the tree;
//!   the latest wins, and an instance publishes at most one update per
//!   [`UPDATE_INTERVAL`], so a mod rendering in a loop costs a frame, not a
//!   queue. Subscribers share the published update (a `watch`), so a slow
//!   one skips to the latest too.
//! - **Limits.** A tree over [`MAX_TREE_BYTES`] of JSON, [`MAX_NODES`] nodes
//!   (a table's rows and cells, a row's badges and a select's options
//!   count too) or [`MAX_DEPTH`] levels is dropped: the view is `failed` with
//!   [`TOO_LARGE`], and the mod's log says which limit. coqod checks the
//!   tree's size and shape only; it never parses it into nodes.
//! - **States.** While the instance is open on the mod's running process,
//!   its state is the view's own (`loading` until the first render, then
//!   `ready`). Otherwise it is the mod's (`off`, `stopped`, `crashed`,
//!   `failed`, `needs_consent`; `loading` while it starts), or `missing`
//!   when no such mod is installed. Each `mods/changes` refreshes it. When
//!   a mod's process connects (a start or a restart), every live instance
//!   of it is opened again.
//! - **Events and commands.** `mods/event` goes to the mod as `view/event`
//!   ([`HostConfig::view_event_timeout`](super::HostConfig)), and
//!   `mods/runCommand` as `command/run` (`command_timeout`), for a command
//!   of the manifest. Their answer's action is passed back as it is. A
//!   command for a mod that is still starting waits for its handshake, at
//!   most `command_timeout`: the palette and the keys offer a mod's
//!   commands from the moment it is on (#1041).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use coqo_mods::manifest::Manifest;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::mods::{
    self as mm, ModState, RunCommandParams, ViewParams, ViewState, ViewUpdate,
};
use coqo_protocol::modview::{
    self, ACTION_TYPES, MAX_DEPTH, MAX_NODES, MAX_TREE_BYTES, NODE_TYPES,
};
use coqo_protocol::modwire::{
    ActionResult, CommandRun, CommandRunParams, LogLevel, MAX_EVENT_ID_BYTES, ViewClose,
    ViewCloseParams, ViewEventCall, ViewEventParams, ViewKind, ViewOpen, ViewOpenParams,
    ViewRender, ViewRenderParams,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, NotificationMethod as _, Router, Sequenced};
use futures_util::StreamExt as _;
use serde_json::Value;
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use super::conn::{ModConn, ModHandler};
use super::{HostConfig, Mods};

/// Least time between two published updates of one instance.
pub const UPDATE_INTERVAL: Duration = Duration::from_millis(50);

/// What a view whose tree was over a limit says.
pub const TOO_LARGE: &str = "This view is too large to show";

/// The view tree primitives and action types this Coqo draws, for
/// `initialize`'s `primitives`.
pub fn primitives() -> Vec<String> {
    NODE_TYPES
        .iter()
        .chain(ACTION_TYPES.iter())
        .map(|s| (*s).to_owned())
        .collect()
}

/// What makes an instance: windows asking for the same key share it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    mod_id: String,
    view: String,
    kind: ViewKind,
    workspace: String,
    /// The params as canonical JSON (keys sorted), so key order doesn't
    /// make another instance.
    params: String,
}

/// A mod's state as a view shows it while the view isn't open on a
/// running process.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Status {
    state: ViewState,
    message: Option<String>,
}

impl Status {
    const MISSING: Self = Self {
        state: ViewState::Missing,
        message: None,
    };

    fn of(state: ModState, message: Option<String>) -> Self {
        let state = match state {
            ModState::Off => ViewState::Off,
            // Running, but this instance isn't open on its process yet.
            ModState::Starting | ModState::Running => ViewState::Loading,
            ModState::Stopped => ViewState::Stopped,
            ModState::Crashed => ViewState::Crashed,
            ModState::Failed => ViewState::Failed,
            ModState::NeedsConsent => ViewState::NeedsConsent,
        };
        let message = match state {
            ViewState::Crashed | ViewState::Failed | ViewState::NeedsConsent => message,
            _ => None,
        };
        Self { state, message }
    }
}

/// What the mod drew in an open instance.
#[derive(Debug)]
enum Drawn {
    /// Nothing since `view/open`.
    Nothing,
    /// Its latest tree.
    Tree(Value),
    /// Its latest tree was over a limit.
    TooLarge,
}

/// What subscribers see: the latest published update and its number.
#[derive(Debug)]
struct Published {
    seq: u64,
    update: Arc<ViewUpdate>,
}

/// An instance's outlet: the update waiting for the next slot, and the
/// published one.
#[derive(Debug)]
struct Feed {
    tx: watch::Sender<Published>,
    pending: Mutex<Option<ViewUpdate>>,
    dirty: Notify,
    stop: CancellationToken,
}

impl Feed {
    fn new(first: ViewUpdate) -> Arc<Self> {
        let (tx, _) = watch::channel(Published {
            seq: 1,
            update: Arc::new(first),
        });
        let feed = Arc::new(Self {
            tx,
            pending: Mutex::new(None),
            dirty: Notify::new(),
            stop: CancellationToken::new(),
        });
        tokio::spawn(Arc::clone(&feed).flush());
        feed
    }

    /// Publish `update` in the next slot; a later one replaces it.
    fn set(&self, update: ViewUpdate) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(update);
        self.dirty.notify_one();
    }

    /// Publish what is pending, at most once per [`UPDATE_INTERVAL`], until
    /// the instance closes.
    async fn flush(self: Arc<Self>) {
        loop {
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return,
                () = self.dirty.notified() => {}
            }
            let next = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            let Some(update) = next else { continue };
            self.tx.send_modify(|p| {
                p.seq += 1;
                p.update = Arc::new(update);
            });
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return,
                () = tokio::time::sleep(UPDATE_INTERVAL) => {}
            }
        }
    }
}

/// One view of one mod for one workspace and params.
#[derive(Debug)]
struct Instance {
    id: u64,
    key: Key,
    /// The params as the first window sent them, for `view/open`.
    params: Value,
    subscribers: usize,
    /// The process it is open on (`view/open` was sent), if any.
    opened: Option<Arc<ModConn>>,
    drawn: Drawn,
    /// The title the mod last rendered.
    title: Option<String>,
    /// The mod's state, as last read: shown while it isn't open.
    status: Status,
    feed: Arc<Feed>,
}

impl Instance {
    fn update(&self) -> ViewUpdate {
        let (state, tree, message) = match (&self.opened, &self.drawn) {
            (Some(_), Drawn::Nothing) => (ViewState::Loading, None, None),
            (Some(_), Drawn::Tree(tree)) => (ViewState::Ready, Some(tree.clone()), None),
            (Some(_), Drawn::TooLarge) => (ViewState::Failed, None, Some(TOO_LARGE.to_owned())),
            (None, _) => (self.status.state, None, self.status.message.clone()),
        };
        ViewUpdate {
            instance: self.id,
            state,
            tree,
            title: self.title.clone(),
            message,
        }
    }

    fn publish(&self) {
        self.feed.set(self.update());
    }

    /// Send `view/open` on `conn`: the mod draws it from scratch.
    fn open_on(&mut self, conn: &Arc<ModConn>) {
        conn.notify_typed::<ViewOpen>(ViewOpenParams {
            instance: self.id,
            view: self.key.view.clone(),
            kind: self.key.kind,
            workspace: self.key.workspace.clone(),
            params: self.params.clone(),
        });
        self.opened = Some(Arc::clone(conn));
        self.drawn = Drawn::Nothing;
        self.publish();
    }
}

#[derive(Debug, Default)]
struct State {
    next_id: u64,
    instances: HashMap<u64, Instance>,
    keys: HashMap<Key, u64>,
    /// Each running mod's process, once its handshake is done.
    conns: HashMap<String, Arc<ModConn>>,
}

impl State {
    fn of_mod<'a>(&'a mut self, id: &'a str) -> impl Iterator<Item = &'a mut Instance> + 'a {
        self.instances
            .values_mut()
            .filter(move |i| i.key.mod_id == id)
    }
}

/// A mod as a view needs it: its state, and its manifest when it loaded.
struct Target {
    status: Status,
    manifest: Option<Arc<Manifest>>,
}

/// Routes views, events and commands between the windows and the mods'
/// processes. The daemon has one; the host tells it about processes through
/// [`ModHandler`] (via [`ModDispatch`](super::ModDispatch)).
pub struct ViewRouter {
    event_timeout: Duration,
    command_timeout: Duration,
    mods: OnceLock<Weak<Mods>>,
    state: Mutex<State>,
    /// Told when a process connects or a mod's state may have changed,
    /// for a command waiting on a mod that is starting.
    changed: Notify,
}

impl fmt::Debug for ViewRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state();
        f.debug_struct("ViewRouter")
            .field("instances", &state.instances.len())
            .field("conns", &state.conns.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

fn not_running(id: &str) -> ErrorObject {
    ErrorObject::new(
        codes::MOD_NOT_RUNNING,
        format!("The mod `{id}` isn't running"),
    )
}

impl ViewRouter {
    /// A router with `config`'s timeouts. [`Self::attach`] it to the mods
    /// before serving.
    pub fn new(config: &HostConfig) -> Arc<Self> {
        Arc::new(Self {
            event_timeout: config.view_event_timeout,
            command_timeout: config.command_timeout,
            mods: OnceLock::new(),
            state: Mutex::new(State::default()),
            changed: Notify::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Read mods' states and manifests from `mods`, and follow
    /// `mods/changes` until `shutdown`.
    pub fn attach(self: &Arc<Self>, mods: &Arc<Mods>, shutdown: CancellationToken) {
        if self.mods.set(Arc::downgrade(mods)).is_err() {
            tracing::warn!(target: "mod", "the view router is attached already");
            return;
        }
        let changes = Arc::clone(&mods.changes.log);
        let router = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Ok(mut feed) = changes.subscribe(None) else {
                    return;
                };
                loop {
                    let next = tokio::select! {
                        biased;
                        () = shutdown.cancelled() => return,
                        next = feed.events.next() => next,
                    };
                    let Some(router) = router.upgrade() else {
                        return;
                    };
                    router.refresh().await;
                    router.changed.notify_waiters();
                    // Fell behind: follow again from now; the refresh
                    // above caught up.
                    if !matches!(next, Some(Ok(_))) {
                        break;
                    }
                }
            }
        });
    }

    /// Mod `id`'s state and manifest; `None` when it isn't installed.
    async fn target(&self, id: &str) -> Option<Target> {
        let mods = self.mods.get()?.upgrade()?;
        let inner = mods.inner.lock().await;
        let info = mods.info(&inner, id)?;
        let manifest = inner.loaded.get(id).and_then(|l| l.manifest.clone());
        Some(Target {
            status: Status::of(info.state, info.message),
            manifest,
        })
    }

    /// Read again the state of every mod that has an instance.
    async fn refresh(&self) {
        let mut ids: Vec<String> = self
            .state()
            .instances
            .values()
            .map(|i| i.key.mod_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        for id in ids {
            let status = self.target(&id).await.map_or(Status::MISSING, |t| t.status);
            let mut state = self.state();
            for instance in state.of_mod(&id) {
                if instance.status != status {
                    instance.status = status.clone();
                    if instance.opened.is_none() {
                        instance.publish();
                    }
                }
            }
        }
    }

    /// `mods/view`.
    pub async fn subscribe(
        self: &Arc<Self>,
        p: ViewParams,
    ) -> Result<EventFeed<ViewUpdate>, ErrorObject> {
        let target = self.target(&p.mod_id).await;
        if let Some(manifest) = target.as_ref().and_then(|t| t.manifest.as_deref()) {
            check_view(manifest, &p.view, p.kind)?;
        }
        let status = target.map_or(Status::MISSING, |t| t.status);
        let key = Key {
            mod_id: p.mod_id,
            view: p.view,
            kind: p.kind,
            workspace: p.workspace,
            params: canonical(&p.params).to_string(),
        };
        let (id, feed) = {
            let mut state = self.state();
            let existing = state.keys.get(&key).copied();
            let id = match existing {
                Some(id) => id,
                None => {
                    state.next_id += 1;
                    let id = state.next_id;
                    let conn = state.conns.get(&key.mod_id).cloned();
                    let mut instance = Instance {
                        id,
                        key: key.clone(),
                        params: p.params,
                        subscribers: 0,
                        opened: None,
                        drawn: Drawn::Nothing,
                        title: None,
                        status: status.clone(),
                        feed: Feed::new(ViewUpdate {
                            instance: id,
                            state: status.state,
                            tree: None,
                            title: None,
                            message: status.message.clone(),
                        }),
                    };
                    if let Some(conn) = conn {
                        instance.open_on(&conn);
                    }
                    tracing::debug!(target: "mod", id = %key.mod_id, view = %key.view, instance = id, "view instance opened");
                    state.keys.insert(key, id);
                    state.instances.insert(id, instance);
                    id
                }
            };
            let instance = state.instances.get_mut(&id).expect("just found or made");
            instance.subscribers += 1;
            if instance.status != status {
                instance.status = status;
                if instance.opened.is_none() {
                    instance.publish();
                }
            }
            (id, Arc::clone(&instance.feed))
        };
        let guard = Subscriber {
            router: Arc::downgrade(self),
            instance: id,
        };
        let mut rx = feed.tx.subscribe();
        let first = {
            let p = rx.borrow_and_update();
            (p.seq, Arc::clone(&p.update))
        };
        let head = first.0;
        let events = futures_util::stream::unfold(
            (rx, Some(first), guard),
            |(mut rx, first, guard)| async move {
                let (seq, update) = match first {
                    Some(first) => first,
                    None => {
                        rx.changed().await.ok()?;
                        let p = rx.borrow_and_update();
                        (p.seq, Arc::clone(&p.update))
                    }
                };
                let event = Sequenced {
                    seq,
                    event: ViewUpdate::clone(&update),
                };
                Some((Ok(event), (rx, None, guard)))
            },
        )
        .boxed();
        Ok(EventFeed { head, events })
    }

    /// One subscription of `instance` ended.
    fn unsubscribe(&self, instance: u64) {
        let mut state = self.state();
        let Some(entry) = state.instances.get_mut(&instance) else {
            return;
        };
        entry.subscribers = entry.subscribers.saturating_sub(1);
        if entry.subscribers > 0 {
            return;
        }
        let entry = state.instances.remove(&instance).expect("just found");
        state.keys.remove(&entry.key);
        entry.feed.stop.cancel();
        if let Some(conn) = &entry.opened {
            conn.notify_typed::<ViewClose>(ViewCloseParams { instance });
        }
        tracing::debug!(target: "mod", id = %entry.key.mod_id, view = %entry.key.view, instance, "view instance closed");
    }

    /// `view/render` from `conn`.
    fn render(&self, conn: &Arc<ModConn>, params: Option<Value>) {
        let p = match params.map(serde_json::from_value::<ViewRenderParams>) {
            Some(Ok(p)) => p,
            _ => {
                conn.log(
                    LogLevel::Warn,
                    "It sent `view/render` without `instance` and `tree`",
                );
                return;
            }
        };
        let checked = check_tree(&p.tree);
        // A title gets the manifest's title checks, so it can't pass for
        // Coqo's own (#1023); the tree is still drawn.
        let title = p.title.filter(|title| {
            match coqo_mods::manifest::title_problem(title, coqo_mods::manifest::MAX_VIEW_TITLE) {
                None => true,
                Some(why) => {
                    conn.log(
                        LogLevel::Warn,
                        &format!(
                            "Refused the title of view instance {}: it {why}",
                            p.instance
                        ),
                    );
                    false
                }
            }
        });
        let mut state = self.state();
        let Some(instance) = state
            .instances
            .get_mut(&p.instance)
            .filter(|i| i.opened.as_ref().is_some_and(|c| Arc::ptr_eq(c, conn)))
        else {
            // Closed meanwhile, or never this process's.
            tracing::debug!(target: "mod", id = %conn.id(), instance = p.instance, "render for a view that isn't open");
            return;
        };
        instance.drawn = match checked {
            Ok(()) => Drawn::Tree(p.tree),
            Err(why) => {
                conn.log(
                    LogLevel::Warn,
                    &format!(
                        "Dropped the tree of view `{}` (instance {}): {why}",
                        instance.key.view, p.instance
                    ),
                );
                Drawn::TooLarge
            }
        };
        if title.is_some() {
            instance.title = title;
        }
        instance.publish();
    }

    /// `mods/event`.
    pub async fn event(&self, p: ViewEventParams) -> Result<ActionResult, ErrorObject> {
        if p.id.len() > MAX_EVENT_ID_BYTES {
            return Err(ErrorObject::invalid_params(format!(
                "An event id is at most {MAX_EVENT_ID_BYTES} bytes"
            )));
        }
        let conn = {
            let state = self.state();
            let Some(instance) = state.instances.get(&p.instance) else {
                return Err(ErrorObject::invalid_params(format!(
                    "View instance {} isn't open",
                    p.instance
                )));
            };
            instance
                .opened
                .clone()
                .ok_or_else(|| not_running(&instance.key.mod_id))?
        };
        conn.call::<ViewEventCall>(p, self.event_timeout)
            .await
            .map_err(super::CallError::into_error)
    }

    /// `mods/runCommand`.
    pub async fn run_command(&self, p: RunCommandParams) -> Result<ActionResult, ErrorObject> {
        let target = self
            .target(&p.mod_id)
            .await
            .ok_or_else(|| super::unknown(&p.mod_id))?;
        let manifest = target.manifest.ok_or_else(|| not_running(&p.mod_id))?;
        if !manifest.commands.iter().any(|c| c.id == p.command) {
            return Err(ErrorObject::invalid_params(format!(
                "The mod `{}` has no command `{}`",
                p.mod_id, p.command
            )));
        }
        let conn = self.started(&p.mod_id).await?;
        conn.call::<CommandRun>(
            CommandRunParams {
                command: p.command,
                workspace: p.workspace,
            },
            self.command_timeout,
        )
        .await
        .map_err(super::CallError::into_error)
    }

    /// Mod `id`'s process once its handshake is done. While the mod is
    /// starting (or running, before the process is registered here) it is
    /// waited for, at most `command_timeout`; in any other state, or past
    /// that, the mod isn't running.
    async fn started(&self, id: &str) -> Result<Arc<ModConn>, ErrorObject> {
        let deadline = tokio::time::Instant::now() + self.command_timeout;
        loop {
            // Listening before looking, so a change in between still wakes
            // this.
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(conn) = self.state().conns.get(id).cloned() {
                return Ok(conn);
            }
            let starting = self
                .target(id)
                .await
                .is_some_and(|t| t.status.state == ViewState::Loading);
            if !starting || tokio::time::timeout_at(deadline, changed).await.is_err() {
                return Err(not_running(id));
            }
        }
    }

    /// Whether a notification from a mod is the views' (`view/render`).
    pub fn handles(method: &str) -> bool {
        method == ViewRender::NAME
    }
}

impl ModHandler for ViewRouter {
    fn primitives(&self) -> Vec<String> {
        primitives()
    }

    /// Open every live instance of the mod on its new process.
    fn connected(&self, conn: &Arc<ModConn>) {
        let mut state = self.state();
        state.conns.insert(conn.id().to_owned(), Arc::clone(conn));
        for instance in state.of_mod(conn.id()) {
            instance.open_on(conn);
        }
        drop(state);
        self.changed.notify_waiters();
    }

    fn disconnected(&self, conn: &Arc<ModConn>) {
        let mut state = self.state();
        if state
            .conns
            .get(conn.id())
            .is_some_and(|c| Arc::ptr_eq(c, conn))
        {
            state.conns.remove(conn.id());
        }
        // The mod's state comes with the next `mods/changes`.
        for instance in state.of_mod(conn.id()) {
            if instance
                .opened
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(c, conn))
            {
                instance.opened = None;
                instance.drawn = Drawn::Nothing;
                instance.publish();
            }
        }
    }

    fn notification(&self, conn: &Arc<ModConn>, method: String, params: Option<Value>) {
        if method == ViewRender::NAME {
            self.render(conn, params);
        } else {
            tracing::debug!(target: "mod", id = %conn.id(), %method, "notification nobody handles");
        }
    }
}

/// Ends one subscription when its stream is dropped.
struct Subscriber {
    router: Weak<ViewRouter>,
    instance: u64,
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        if let Some(router) = self.router.upgrade() {
            router.unsubscribe(self.instance);
        }
    }
}

/// Refuse a `view` the manifest doesn't have as a `kind`.
fn check_view(manifest: &Manifest, view: &str, kind: ViewKind) -> Result<(), ErrorObject> {
    let tab = manifest.tabs.iter().any(|t| t.id == view);
    let pane = manifest.panes.iter().any(|p| p.id == view);
    let (ok, other) = match kind {
        ViewKind::Tab => (tab, pane.then_some("a pane")),
        ViewKind::Pane => (pane, tab.then_some("a tab")),
    };
    if ok {
        return Ok(());
    }
    let what = match kind {
        ViewKind::Tab => "tab",
        ViewKind::Pane => "pane",
    };
    let message = match other {
        Some(other) => format!(
            "`{view}` of the mod `{}` is {other}, not a {what}",
            manifest.id
        ),
        None => format!("The mod `{}` has no {what} `{view}`", manifest.id),
    };
    Err(ErrorObject::invalid_params(message))
}

/// `value` with every object's keys sorted, so equal params compare equal
/// whatever order they were written in.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k.clone(), canonical(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// Counts bytes written, failing once past a limit.
struct Counter {
    written: usize,
    max: usize,
}

impl std::io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written += buf.len();
        if self.written > self.max {
            return Err(std::io::Error::other("over the limit"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Check a tree against the limits: its JSON's size, its nodes and its
/// depth. `Err` says which, for the mod's log.
pub(super) fn check_tree(tree: &Value) -> Result<(), String> {
    let mut counter = Counter {
        written: 0,
        max: MAX_TREE_BYTES,
    };
    if serde_json::to_writer(&mut counter, tree).is_err() {
        return Err(format!(
            "it is over {} MiB of JSON",
            MAX_TREE_BYTES / (1024 * 1024)
        ));
    }
    let mut nodes = 0;
    walk(tree, 1, &mut nodes)
}

/// Count the nodes under `node` (at level `depth`, the root's is 1) as the
/// renderer reads them: the children of `children`, the buttons of
/// `actions`, an `empty`'s `action` button, and the parts a node draws
/// ([`modview::parts`]: a table's columns, rows and cells, a row's badges,
/// a select's options).
fn walk(node: &Value, depth: usize, nodes: &mut usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("it is deeper than {MAX_DEPTH} levels"));
    }
    let object = node.as_object();
    *nodes += 1 + object.map_or(0, modview::parts);
    if *nodes > MAX_NODES {
        return Err(format!("it has more than {MAX_NODES} nodes"));
    }
    let Some(object) = object else {
        return Ok(());
    };
    for key in ["children", "actions"] {
        if let Some(Value::Array(items)) = object.get(key) {
            for item in items {
                walk(item, depth + 1, nodes)?;
            }
        }
    }
    if object.get("type").and_then(Value::as_str) == Some("empty")
        && let Some(button) = object.get("action")
    {
        walk(button, depth + 1, nodes)?;
    }
    Ok(())
}

/// Register `mods/view`, `mods/event` and `mods/runCommand`, daemon token
/// only.
pub fn register(router: Router, views: Arc<ViewRouter>) -> Router {
    let (view, event, command) = (Arc::clone(&views), Arc::clone(&views), views);
    router
        .topic_with::<mm::View, _, _>(Access::daemon(), move |_, p: ViewParams, _since| {
            let views = Arc::clone(&view);
            async move { views.subscribe(p).await }
        })
        .method_with::<mm::Event, _, _>(Access::daemon(), move |_, p: ViewEventParams| {
            let views = Arc::clone(&event);
            async move { views.event(p).await }
        })
        .method_with::<mm::RunCommand, _, _>(Access::daemon(), move |_, p: RunCommandParams| {
            let views = Arc::clone(&command);
            async move { views.run_command(p).await }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn nested(levels: usize) -> Value {
        let mut tree = json!({ "type": "text", "text": "leaf" });
        for _ in 1..levels {
            tree = json!({ "type": "stack", "children": [tree] });
        }
        tree
    }

    fn rows(n: usize) -> Value {
        let rows: Vec<Value> = (0..n)
            .map(|i| json!({ "type": "row", "title": i.to_string() }))
            .collect();
        json!({ "type": "list", "children": rows })
    }

    #[test]
    fn trees_are_checked_against_each_limit() {
        assert_eq!(check_tree(&nested(MAX_DEPTH)), Ok(()));
        assert_eq!(
            check_tree(&nested(MAX_DEPTH + 1)),
            Err("it is deeper than 32 levels".into())
        );
        // The list is a node too.
        assert_eq!(check_tree(&rows(MAX_NODES - 1)), Ok(()));
        assert_eq!(
            check_tree(&rows(MAX_NODES)),
            Err("it has more than 5000 nodes".into())
        );
        let big = json!({ "type": "text", "text": "x".repeat(MAX_TREE_BYTES) });
        assert_eq!(check_tree(&big), Err("it is over 1 MiB of JSON".into()));
        // Buttons of a row and an empty state's button are nodes; an
        // action (a button's `action`, a row's `onClick`) isn't.
        let tree = json!({ "type": "stack", "children": [
            { "type": "row", "title": "a", "onClick": { "type": "event", "id": "a" },
              "actions": [{ "type": "button", "id": "b", "action": { "type": "event", "id": "b" } }] },
            { "type": "empty", "title": "none", "action": { "type": "button", "id": "c" } },
        ] });
        let mut nodes = 0;
        walk(&tree, 1, &mut nodes).unwrap();
        assert_eq!(nodes, 5);
    }

    #[test]
    fn tables_badges_and_options_count_toward_the_nodes() {
        // #1022: a 1000 × 1000 table is ~16 KB of JSON and a million cells.
        let table = |rows: usize, columns: usize| {
            json!({ "type": "table",
                "columns": (0..columns).map(|c| json!({ "id": c.to_string() })).collect::<Vec<_>>(),
                "rows": (0..rows).map(|_| json!({})).collect::<Vec<_>>() })
        };
        assert_eq!(
            check_tree(&table(1_000, 1_000)),
            Err("it has more than 5000 nodes".into())
        );
        // The table, its columns (32 at most are drawn), and per row the row
        // and a cell per column.
        let mut nodes = 0;
        walk(&table(10, 3), 1, &mut nodes).unwrap();
        assert_eq!(nodes, 1 + 3 + 10 * 4);
        let mut nodes = 0;
        walk(&table(10, 40), 1, &mut nodes).unwrap();
        assert_eq!(nodes, 1 + 32 + 10 * 33);
        // A row's badges (8 at most are drawn) and a select's options (200).
        let badges: Vec<Value> = (0..20).map(|i| json!({ "text": i.to_string() })).collect();
        let options: Vec<Value> = (0..1_000)
            .map(|i| json!({ "value": i.to_string() }))
            .collect();
        let tree = json!({ "type": "stack", "children": [
            { "type": "row", "title": "r", "badges": badges },
            { "type": "select", "id": "s", "options": options } ] });
        let mut nodes = 0;
        walk(&tree, 1, &mut nodes).unwrap();
        assert_eq!(nodes, 1 + 1 + 8 + 1 + 200);
        // 1,000 rows of 8 badges are 9,000.
        let rows: Vec<Value> = (0..1_000)
            .map(|i| {
                json!({ "type": "row", "title": i.to_string(),
                "badges": (0..8).map(|b| json!({ "text": b.to_string() })).collect::<Vec<_>>() })
            })
            .collect();
        assert_eq!(
            check_tree(&json!({ "type": "list", "children": rows })),
            Err("it has more than 5000 nodes".into())
        );
    }

    #[test]
    fn params_compare_whatever_their_key_order() {
        let a = json!({ "b": 1, "a": { "y": [1, { "q": 1, "p": 2 }], "x": null } });
        let b = json!({ "a": { "x": null, "y": [1, { "p": 2, "q": 1 }] }, "b": 1 });
        assert_eq!(canonical(&a).to_string(), canonical(&b).to_string());
        assert_ne!(
            canonical(&json!({ "a": 1 })).to_string(),
            canonical(&json!({ "a": 2 })).to_string()
        );
    }

    #[test]
    fn primitives_are_the_nodes_and_the_actions() {
        let all = primitives();
        assert_eq!(all.len(), 15 + ACTION_TYPES.len());
        assert!(all.iter().any(|p| p == "select"));
        assert!(all.iter().any(|p| p == "open_url"));
    }
}
