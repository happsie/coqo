// SPDX-License-Identifier: Apache-2.0

//! The UI's connection to `coqod` (PLAN §4.3, ADR 0007).
//!
//! GPUI isn't tokio, and the protocol client is. [`Daemon`] owns a small
//! tokio runtime on background threads and runs every request there; the UI
//! awaits the results inside GPUI tasks (`cx.spawn`), so the UI thread never
//! blocks. One [`Daemon`] entity per app lives in a global:
//!
//! ```ignore
//! let daemon = Daemon::global(cx).expect("daemon::init ran");
//! // Requests: an `impl Future` that is `Send`, awaited from a GPUI task.
//! let list = daemon.read(cx).request::<fs::ListDir>(params);
//! cx.spawn(async move |this, cx| {
//!     let entries = list.await?;
//!     this.update(cx, |this, cx| this.show(entries, cx))
//! })
//! .detach();
//! // Topics: a stream of events, ended when the connection drops.
//! let changes = daemon.read(cx).subscribe::<fs::Changes>(params);
//! // React to (re)connects, e.g. to re-list after the daemon restarted.
//! cx.subscribe(&daemon, |this, _, event: &DaemonEvent, cx| { … });
//! ```
//!
//! State that the daemon keeps (workspaces, sessions, buffers) is better
//! followed with [`Resumable`](crate::resume::Resumable): a snapshot plus a
//! subscription from its `seq` that resumes across reconnects. Code without
//! an `App` at hand (a layout store saving on quit) sends requests through a
//! [`DaemonHandle`].
//!
//! On start the daemon is attached to, or spawned (`connect_or_spawn`).
//! When the connection drops (the daemon crashed or was shut down), the
//! daemon reconnects once on its own, spawning a new `coqod`; if that fails
//! it waits for [`Daemon::retry`] (the `daemon-status` pill's Retry button).

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_client::{ConnectError, ConnectOptions, DaemonPaths, connect, connect_or_spawn};
use coqo_protocol::{
    Client, ClientConfig, ErrorObject, Method, Notification, NotificationMethod, ProtocolError,
    Sequenced, Topic, codes,
    daemon::{Shutdown, ShutdownParams},
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, FontWeight, Global,
        InteractiveElement as _, IntoElement as _, ParentElement as _,
        StatefulInteractiveElement as _, Styled as _, Task, deferred, div, px,
    },
    popup::popup,
    serde_json,
    slots::{Slot, Slots},
    widgets::{Icon, TestSupportExt as _, icon, status_dot, tooltip},
};
use futures_util::StreamExt as _;
use tokio::{
    runtime::{Handle, Runtime},
    sync::{mpsc, watch},
};

/// Opt-in round-trip timings: with `COQO_TIMING=1`, every request and
/// subscription prints `coqo timing: <method> <ms>` to stderr, to see what a
/// slow load waits on (issue #608).
mod timing {
    use std::{sync::OnceLock, time::Instant};

    fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("COQO_TIMING").is_some_and(|v| v != "0"))
    }

    pub(super) fn start() -> Option<Instant> {
        on().then(Instant::now)
    }

    pub(super) fn report(method: &str, started: Option<Instant>) {
        if let Some(started) = started {
            let ms = started.elapsed().as_secs_f64() * 1000.;
            eprintln!("coqo timing: {method} {ms:.1} ms");
        }
    }
}

/// The build id this UI announces in the handshake: `$COQO_BUILD` at compile
/// time (release builds), else the version.
pub const BUILD: &str = match option_env!("COQO_BUILD") {
    Some(build) => build,
    None => env!("CARGO_PKG_VERSION"),
};

/// How the UI reaches the daemon.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// The runtime directory (socket and lock).
    pub paths: DaemonPaths,
    /// Handshake identity and how to spawn `coqod`.
    pub options: ConnectOptions,
    /// Start `coqod` when it isn't running. Tests that serve a daemon
    /// in-process turn this off.
    pub spawn: bool,
    /// Tests: how to start a daemon that is served in-process, in place of
    /// spawning `coqod`, when none is running.
    #[cfg(test)]
    pub start: Option<Starter>,
}

/// Starts a daemon in-process (tests, [`DaemonConfig::start`]).
#[cfg(test)]
#[derive(Clone)]
pub struct Starter(
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>,
);

#[cfg(test)]
impl Starter {
    pub fn new(
        f: impl Fn() -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(f))
    }
}

#[cfg(test)]
impl std::fmt::Debug for Starter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Starter")
    }
}

impl DaemonConfig {
    /// The app's defaults: `$COQO_RUNTIME_DIR` or the platform runtime
    /// directory, and `coqod` from `$COQO_DAEMON`, next to `coqo`, or `PATH`.
    pub fn from_env() -> Result<Self, ConnectError> {
        Ok(Self::at(DaemonPaths::from_env()?))
    }

    /// Connect (and spawn) at `paths` with the default options.
    pub fn at(paths: DaemonPaths) -> Self {
        Self {
            paths,
            options: ConnectOptions::new(ClientConfig::new("coqo-ui", BUILD)),
            spawn: true,
            #[cfg(test)]
            start: None,
        }
    }
}

/// Where the connection is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// Attaching, or starting `coqod` and waiting for its socket.
    Connecting,
    /// Attached.
    Connected {
        /// The daemon's build id.
        build: String,
        /// Whether this UI started the daemon.
        spawned: bool,
    },
    /// Not attached; [`Daemon::retry`] tries again.
    Disconnected {
        /// Why, for the status pill's tooltip and the log.
        error: String,
    },
}

/// What the badge's menu can do to the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownAction {
    /// Shut it down; the UI starts a new one and reattaches.
    Restart,
    /// Shut it down and stay detached until **Start coqod**.
    Stop,
}

impl ShutdownAction {
    fn verb(self) -> &'static str {
        match self {
            ShutdownAction::Restart => "Restart",
            ShutdownAction::Stop => "Stop",
        }
    }
}

/// The badge's menu, open in one window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    window: AnyWindowHandle,
    /// Asking before ending work that is running.
    confirm: Option<Confirm>,
    /// Why the last shutdown request failed.
    error: Option<String>,
}

/// What the daemon would end, to confirm first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub action: ShutdownAction,
    /// The busy work the daemon listed (`daemon/shutdown`): agent sessions
    /// and terminals.
    pub busy: Vec<String>,
}

/// Don't reopen the menu on the click that closed it (tests click faster
/// than a person, and without waiting).
const REOPEN_GUARD: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_millis(250)
};

/// Emitted by the [`Daemon`] entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonEvent {
    /// A connection is up (the first one, or a new one after a drop).
    /// Re-fetch whatever you show: live topics don't replay across it.
    Connected,
    /// The connection dropped or an attempt failed.
    Disconnected,
}

/// Why a request didn't produce a result.
#[derive(Debug, Clone, PartialEq)]
pub enum DaemonError {
    /// No connection right now.
    NotConnected,
    /// The daemon answered with an error (codes in
    /// `coqo_protocol::methods::codes`).
    Rpc(ErrorObject),
    /// The connection or the protocol failed.
    Protocol(String),
}

impl DaemonError {
    /// The application error code, if the daemon answered with an error.
    pub fn code(&self) -> Option<i64> {
        match self {
            DaemonError::Rpc(e) => Some(e.code),
            _ => None,
        }
    }

    /// Whether a subscription cannot resume from the requested `seq`
    /// (`RESUME_GAP`): take a fresh snapshot.
    pub fn is_resume_gap(&self) -> bool {
        self.code() == Some(codes::RESUME_GAP)
    }
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DaemonError::NotConnected => f.write_str("not connected to coqod"),
            DaemonError::Rpc(e) => f.write_str(&e.message),
            DaemonError::Protocol(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for DaemonError {}

impl From<ProtocolError> for DaemonError {
    fn from(e: ProtocolError) -> Self {
        match e {
            ProtocolError::Rpc(e) => DaemonError::Rpc(e),
            ProtocolError::Closed => DaemonError::NotConnected,
            other => DaemonError::Protocol(other.to_string()),
        }
    }
}

/// A live topic subscription: events in order, then `None` when the
/// subscription or the connection ends. Dropping it unsubscribes.
#[derive(Debug)]
pub struct EventStream<E> {
    rx: mpsc::UnboundedReceiver<Result<E, DaemonError>>,
}

impl<E> EventStream<E> {
    /// The next event; `None` once the stream has ended.
    pub async fn next(&mut self) -> Option<Result<E, DaemonError>> {
        self.rx.recv().await
    }
}

/// A server → client notification that is not a subscription event, such
/// as `buffer/editRejected`.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerNotification {
    pub method: String,
    pub params: Option<serde_json::Value>,
}

impl ServerNotification {
    /// The params, if this is an `N` notification with valid params.
    pub fn parse<N: NotificationMethod>(&self) -> Option<N::Params> {
        if self.method != N::NAME {
            return None;
        }
        let params = self.params.clone().unwrap_or(serde_json::Value::Null);
        serde_json::from_value(params).ok()
    }
}

/// Emits every [`ServerNotification`] of every connection, in order. Get it
/// with [`Daemon::notifications`]; it outlives reconnects.
#[derive(Debug, Default)]
pub struct ServerNotifications;

impl EventEmitter<ServerNotification> for ServerNotifications {}

/// The UI's daemon connection. See the module docs.
pub struct Daemon {
    /// Kept in an `Option` so dropping can shut it down without blocking.
    runtime: Option<Arc<Runtime>>,
    config: DaemonConfig,
    state: ConnectionState,
    client: Option<Client>,
    /// The same client, for [`DaemonHandle`]s.
    shared: watch::Sender<Option<Client>>,
    /// Client → server notifications of the current connection, in order.
    outbox: Option<mpsc::UnboundedSender<(&'static str, Option<serde_json::Value>)>>,
    /// Bumped per attempt, so a stale attempt's result is ignored.
    generation: u64,
    /// Reconnect once by itself after a drop, not after a failed attempt.
    auto_reconnect: bool,
    /// The user stopped the daemon: no reconnecting until **Start coqod**.
    stopped: bool,
    /// A shutdown the user asked for, until the connection closes.
    shutting_down: Option<ShutdownAction>,
    menu: Option<Menu>,
    menu_closed_at: Option<Instant>,
    _shutdown: Option<Task<()>>,
    notifications: Entity<ServerNotifications>,
    _connecting: Option<Task<()>>,
    _watching: Option<Task<()>>,
    _notifying: Option<Task<()>>,
    /// Ends the live subscriptions with an error, by topic: see
    /// [`Daemon::break_subscriptions`].
    #[cfg(test)]
    breakers: Arc<std::sync::Mutex<Vec<Breaker>>>,
}

/// A live subscription's topic and a call that ends it with an error.
#[cfg(test)]
type Breaker = (&'static str, Box<dyn Fn() -> bool + Send>);

impl std::fmt::Debug for Daemon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Daemon")
            .field("paths", &self.config.paths)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<DaemonEvent> for Daemon {}

struct GlobalDaemon(Entity<Daemon>);

impl Global for GlobalDaemon {}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take().and_then(|rt| Arc::try_unwrap(rt).ok()) {
            runtime.shutdown_background();
        }
    }
}

/// Create the app's [`Daemon`], start connecting, and register the
/// `daemon-status` top-bar pill. Call once after `coqo_ui::init`, and before
/// [`shell::init`](crate::shell::init): the stores it makes follow the daemon
/// only if it is there.
pub fn init(config: DaemonConfig, cx: &mut App) -> Entity<Daemon> {
    debug_assert!(
        !crate::shell::is_initialized(cx),
        "daemon::init must come before shell::init"
    );
    let daemon = cx.new(|cx| Daemon::new(config, cx));
    cx.set_global(GlobalDaemon(daemon.clone()));
    register_status_slot(cx);
    daemon
}

impl Daemon {
    /// A daemon connection that starts connecting right away.
    pub fn new(config: DaemonConfig, cx: &mut Context<Self>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("coqo-daemon-io")
            .enable_all()
            .build()
            .expect("start the daemon connection's runtime");
        let mut this = Self {
            runtime: Some(Arc::new(runtime)),
            config,
            state: ConnectionState::Connecting,
            client: None,
            shared: watch::channel(None).0,
            outbox: None,
            generation: 0,
            auto_reconnect: false,
            stopped: false,
            shutting_down: None,
            menu: None,
            menu_closed_at: None,
            _shutdown: None,
            notifications: cx.new(|_| ServerNotifications),
            _connecting: None,
            _watching: None,
            _notifying: None,
            #[cfg(test)]
            breakers: Arc::default(),
        };
        coqo_ui::dismiss::on_window_deactivated(cx, |this: &mut Self, cx| this.close_menu(cx));
        this.connect(cx);
        this
    }

    /// The app's daemon, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<Daemon>> {
        cx.try_global::<GlobalDaemon>().map(|g| g.0.clone())
    }

    /// Where the connection is.
    pub fn state(&self) -> &ConnectionState {
        &self.state
    }

    /// Whether a connection is up.
    pub fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    /// End every live subscription to `topic` with an error while the
    /// connection stays up, as when this client lags behind or the server
    /// ends a subscription. Returns how many it ended.
    #[cfg(test)]
    pub fn break_subscriptions(&self, topic: &str) -> usize {
        let mut breakers = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        let mut broken = 0;
        breakers.retain(|(name, send)| {
            if *name != topic {
                return true;
            }
            broken += usize::from(send());
            false
        });
        broken
    }

    /// Server → client notifications (not topic events), across reconnects.
    pub fn notifications(&self) -> Entity<ServerNotifications> {
        self.notifications.clone()
    }

    fn runtime(&self) -> &Runtime {
        self.runtime.as_deref().expect("runtime lives until drop")
    }

    fn set_client(&mut self, client: Option<Client>) {
        self.shared.send_replace(client.clone());
        if client.is_none() {
            self.outbox = None;
        }
        self.client = client;
    }

    /// A handle for sending requests without an `App`, e.g. from a layout
    /// store saving on quit. It follows reconnects.
    pub fn handle(&self) -> DaemonHandle {
        DaemonHandle {
            runtime: self.runtime().handle().clone(),
            client: self.shared.subscribe(),
        }
    }

    /// Try to connect again (after a failure). No-op while connected or
    /// connecting.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, ConnectionState::Disconnected { .. }) {
            self.connect(cx);
        }
    }

    /// Whether the user stopped the daemon from the badge's menu.
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// **Start coqod**: start a daemon again after **Stop coqod**.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.stopped {
            self.stopped = false;
            self.connect(cx);
        }
    }

    /// The badge's menu, if open.
    pub fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }

    /// Open the badge's menu in `window`, or close it.
    pub fn toggle_menu(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.menu.as_ref().is_some_and(|m| m.window == window) {
            self.close_menu(cx);
        } else if self.is_connected()
            && !self
                .menu_closed_at
                .is_some_and(|t| t.elapsed() < REOPEN_GUARD)
        {
            self.menu = Some(Menu {
                window,
                confirm: None,
                error: None,
            });
            cx.notify();
        }
    }

    /// Close the badge's menu.
    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.menu_closed_at = Some(Instant::now());
            cx.notify();
        }
    }

    /// **Restart coqod** or **Stop coqod**. The daemon refuses while agents
    /// or terminals are busy and says which; the menu then asks, and
    /// `force` (the confirmation) ends them.
    pub fn shut_down(&mut self, action: ShutdownAction, force: bool, cx: &mut Context<Self>) {
        let request = self.request::<Shutdown>(ShutdownParams { force });
        // Set before asking, so the close that follows the answer is seen
        // as the user's.
        self.shutting_down = Some(action);
        self._shutdown = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(r) if r.stopping => this.menu = None,
                    Ok(r) => {
                        this.shutting_down = None;
                        if let Some(menu) = &mut this.menu {
                            menu.confirm = Some(Confirm {
                                action,
                                busy: r.busy,
                            });
                        }
                    }
                    Err(e) => {
                        this.shutting_down = None;
                        if let Some(menu) = &mut this.menu {
                            menu.error = Some(e.to_string());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.set_client(None);
        self._watching = None;
        self.state = ConnectionState::Connecting;
        cx.notify();

        let paths = self.config.paths.clone();
        let options = self.config.options.clone();
        let spawn = self.config.spawn;
        #[cfg(test)]
        let start = self.config.start.clone();
        let (forward, mut forwarded) = mpsc::unbounded_channel::<Notification>();
        let attempt = self.runtime().spawn(async move {
            let (client, notifications, spawned) = if spawn {
                let c = connect_or_spawn(&paths, &options).await?;
                (c.client, c.notifications, c.spawned)
            } else {
                #[cfg(test)]
                let connected = match connect(&paths, options.client.clone()).await {
                    Err(ConnectError::NotRunning(_)) if start.is_some() => {
                        (start.as_ref().expect("checked").0)().await;
                        connect(&paths, options.client.clone()).await
                    }
                    other => other,
                };
                #[cfg(not(test))]
                let connected = connect(&paths, options.client.clone()).await;
                let (client, notifications) = connected?;
                (client, notifications, false)
            };
            // Hand plain notifications to the UI thread (`notifications()`).
            tokio::spawn(notifications.for_each(move |n| {
                let _ = forward.send(n);
                async {}
            }));
            Ok::<_, ConnectError>((client, spawned))
        });
        let sink = self.notifications.downgrade();
        self._notifying = Some(cx.spawn(async move |_, cx| {
            while let Some(n) = forwarded.recv().await {
                let note = ServerNotification {
                    method: n.method,
                    params: n.params,
                };
                if sink.update(cx, |_, cx| cx.emit(note)).is_err() {
                    break;
                }
            }
        }));
        self._connecting = Some(cx.spawn(async move |this, cx| {
            let result = match attempt.await {
                Ok(result) => result.map_err(|e| {
                    let failure = crate::update::ConnectFailure {
                        daemon_exited: match &e {
                            ConnectError::DaemonExited { reason, status, .. } => Some(
                                reason
                                    .clone()
                                    .unwrap_or_else(|| format!("coqod exited ({status})")),
                            ),
                            _ => None,
                        },
                        incompatible: matches!(
                            e,
                            ConnectError::Protocol(ProtocolError::IncompatibleVersion { .. })
                        ),
                    };
                    (e.to_string(), failure)
                }),
                Err(e) => Err((
                    format!("connecting failed: {e}"),
                    crate::update::ConnectFailure::default(),
                )),
            };
            this.update(cx, |this, cx| this.connected(generation, result, cx))
                .ok();
        }));
    }

    fn connected(
        &mut self,
        generation: u64,
        result: Result<(Client, bool), (String, crate::update::ConnectFailure)>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self._connecting = None;
        match result {
            Ok((client, spawned)) => {
                self.state = ConnectionState::Connected {
                    build: client.welcome().build.clone(),
                    spawned,
                };
                let watched = client.clone();
                let closed = self.runtime().spawn(async move { watched.closed().await });
                self._watching = Some(cx.spawn(async move |this, cx| {
                    let _ = closed.await;
                    this.update(cx, |this, cx| this.lost(generation, cx)).ok();
                }));
                // Client notifications go out one by one, in the order sent.
                let (outbox, mut queued) =
                    mpsc::unbounded_channel::<(&'static str, Option<serde_json::Value>)>();
                let sender = client.clone();
                self.runtime().spawn(async move {
                    while let Some((method, params)) = queued.recv().await {
                        if sender.notify_raw(method, params).await.is_err() {
                            break;
                        }
                    }
                });
                self.outbox = Some(outbox);
                self.set_client(Some(client));
                self.auto_reconnect = true;
                cx.emit(DaemonEvent::Connected);
            }
            Err((error, failure)) => {
                eprintln!("coqo: cannot reach coqod: {error}");
                self.state = ConnectionState::Disconnected { error };
                cx.emit(DaemonEvent::Disconnected);
                // An update's daemon that did not start rolls back (once);
                // an older daemon of another protocol that waits for its
                // agents is tried again shortly (ADR 0031).
                if crate::update::after_connect_failure(&failure, cx)
                    == crate::update::AfterFailure::RetrySoon
                {
                    let delay = cx.background_executor().timer(Duration::from_secs(5));
                    self._connecting = Some(cx.spawn(async move |this, cx| {
                        delay.await;
                        this.update(cx, |this, cx| {
                            if generation == this.generation {
                                this.retry(cx);
                            }
                        })
                        .ok();
                    }));
                }
            }
        }
        cx.notify();
    }

    fn lost(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        self.set_client(None);
        self._watching = None;
        self.state = ConnectionState::Disconnected {
            error: "the connection to coqod closed".into(),
        };
        cx.emit(DaemonEvent::Disconnected);
        cx.notify();
        if self.shutting_down.take() == Some(ShutdownAction::Stop) {
            // Stopped on purpose: no error, and nothing starts it again
            // until the user says so.
            self.stopped = true;
            self.auto_reconnect = false;
            self.state = ConnectionState::Disconnected {
                error: "coqod is stopped".into(),
            };
            cx.notify();
            return;
        }
        if std::mem::take(&mut self.auto_reconnect) {
            // Give a daemon that is shutting down a moment to let go of the
            // socket and lock before we start another.
            let delay = cx.background_executor().timer(Duration::from_millis(250));
            self._connecting = Some(cx.spawn(async move |this, cx| {
                delay.await;
                this.update(cx, |this, cx| {
                    if generation == this.generation {
                        this.connect(cx);
                    }
                })
                .ok();
            }));
        }
    }

    /// Call `M` on the daemon. The future is `Send` and runs the request on
    /// the connection's runtime; await it from a GPUI task.
    pub fn request<M: Method>(
        &self,
        params: M::Params,
    ) -> impl Future<Output = Result<M::Result, DaemonError>> + Send + 'static + use<M> {
        let call = self.client.clone().map(|client| {
            self.runtime().spawn(async move {
                let started = timing::start();
                let result = client.request::<M>(params).await;
                timing::report(M::NAME, started);
                result
            })
        });
        async move {
            match call {
                None => Err(DaemonError::NotConnected),
                Some(call) => match call.await {
                    Ok(result) => result.map_err(DaemonError::from),
                    Err(e) => Err(DaemonError::Protocol(e.to_string())),
                },
            }
        }
    }

    /// Send the notification `N` (fire and forget). Notifications are sent in
    /// the order of these calls.
    pub fn notify<N: NotificationMethod>(&self, params: N::Params) -> Result<(), DaemonError> {
        let outbox = self
            .outbox
            .as_ref()
            .filter(|_| self.client.is_some())
            .ok_or(DaemonError::NotConnected)?;
        let params = serde_json::to_value(&params)
            .map_err(|e| DaemonError::Protocol(format!("params of {}: {e}", N::NAME)))?;
        let params = (!params.is_null()).then_some(params);
        outbox
            .send((N::NAME, params))
            .map_err(|_| DaemonError::NotConnected)
    }

    /// Subscribe to topic `T` from now on (no replay).
    pub fn subscribe<T: Topic>(
        &self,
        params: T::Params,
    ) -> impl Future<Output = Result<EventStream<T::Event>, DaemonError>> + Send + 'static + use<T>
    {
        self.subscribe_with::<T, _>(params, None, |e| e.event)
    }

    /// Subscribe to topic `T`, replaying the events after `since` first,
    /// with their seqs (to resume later from the last one seen). A
    /// `since` the source can no longer replay ends the stream with
    /// [`DaemonError::Rpc`] carrying `RESUME_GAP`.
    pub fn subscribe_since<T: Topic>(
        &self,
        params: T::Params,
        since: u64,
    ) -> impl Future<Output = Result<EventStream<Sequenced<T::Event>>, DaemonError>>
    + Send
    + 'static
    + use<T> {
        self.subscribe_with::<T, _>(params, Some(since), |e| e)
    }

    fn subscribe_with<T: Topic, E: Send + 'static>(
        &self,
        params: T::Params,
        since: Option<u64>,
        map: fn(Sequenced<T::Event>) -> E,
    ) -> impl Future<Output = Result<EventStream<E>, DaemonError>> + Send + 'static + use<T, E>
    {
        #[cfg(test)]
        let breakers = Arc::clone(&self.breakers);
        let call = self.client.clone().map(|client| {
            self.runtime().spawn(async move {
                let started = timing::start();
                let subscription = client.subscribe::<T>(params, since).await;
                timing::report(T::NAME, started);
                let mut subscription = subscription?;
                let (tx, rx) = mpsc::unbounded_channel();
                // A broken subscription ends with the error: nothing after
                // it is forwarded.
                #[cfg(test)]
                let broken = Arc::new(std::sync::atomic::AtomicBool::new(false));
                #[cfg(test)]
                {
                    let (tx, broken) = (tx.clone(), Arc::clone(&broken));
                    let send = move || {
                        broken.store(true, std::sync::atomic::Ordering::SeqCst);
                        let err = DaemonError::Protocol("the subscription broke (test)".into());
                        tx.send(Err(err)).is_ok()
                    };
                    let mut breakers = breakers.lock().unwrap_or_else(|e| e.into_inner());
                    breakers.push((T::NAME, Box::new(send)));
                }
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            item = subscription.next() => {
                                let Some(item) = item else { break };
                                #[cfg(test)]
                                {
                                    if broken.load(std::sync::atomic::Ordering::SeqCst) {
                                        break;
                                    }
                                }
                                let item = item.map(map).map_err(DaemonError::from);
                                if tx.send(item).is_err() {
                                    break;
                                }
                            }
                            () = tx.closed() => break,
                        }
                    }
                });
                Ok::<_, ProtocolError>(EventStream { rx })
            })
        });
        async move {
            match call {
                None => Err(DaemonError::NotConnected),
                Some(call) => match call.await {
                    Ok(result) => result.map_err(DaemonError::from),
                    Err(e) => Err(DaemonError::Protocol(e.to_string())),
                },
            }
        }
    }
}

/// Sends requests over the [`Daemon`]'s current connection without an
/// `App`. Cheap to clone; it follows reconnects and fails with
/// [`DaemonError::NotConnected`] while there is no connection. Code that
/// runs on the connection's runtime (terminal I/O) can also
/// [`spawn`](Self::spawn) there and [wait](Self::wait_for_client) for a
/// connection.
#[derive(Clone)]
pub struct DaemonHandle {
    runtime: Handle,
    client: watch::Receiver<Option<Client>>,
}

impl std::fmt::Debug for DaemonHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonHandle")
            .field("connected", &self.is_connected())
            .finish()
    }
}

impl DaemonHandle {
    fn client(&self) -> Option<Client> {
        self.client.borrow().clone()
    }

    /// Run `task` on the connection's runtime.
    pub fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.runtime.spawn(task);
    }

    /// The live client, waiting up to `wait` for a connection (at startup,
    /// or while reconnecting). Call it on the connection's runtime.
    pub async fn wait_for_client(&self, wait: Duration) -> Result<Client, DaemonError> {
        let mut rx = self.client.clone();
        let live = rx.wait_for(|c| c.as_ref().is_some_and(|c| !c.is_closed()));
        match tokio::time::timeout(wait, live).await {
            Ok(Ok(client)) => client.clone().ok_or(DaemonError::NotConnected),
            _ => Err(DaemonError::NotConnected),
        }
    }

    /// Whether a connection is up.
    pub fn is_connected(&self) -> bool {
        self.client().is_some()
    }

    /// Call `M` on the daemon, like [`Daemon::request`]. The request is sent
    /// right away, even if the future is dropped.
    pub fn request<M: Method>(
        &self,
        params: M::Params,
    ) -> impl Future<Output = Result<M::Result, DaemonError>> + Send + 'static + use<M> {
        let call = self.client().map(|client| {
            self.runtime.spawn(async move {
                let started = timing::start();
                let result = client.request::<M>(params).await;
                timing::report(M::NAME, started);
                result
            })
        });
        async move {
            match call {
                None => Err(DaemonError::NotConnected),
                Some(call) => match call.await {
                    Ok(result) => result.map_err(DaemonError::from),
                    Err(e) => Err(DaemonError::Protocol(e.to_string())),
                },
            }
        }
    }
}

/// The top bar's `daemon-status` badge: connecting, connected (sage dot;
/// a click opens the Restart / Stop menu), not connected with a Retry
/// button, or stopped with a Start coqod button.
pub(crate) fn register_status_slot(cx: &mut App) {
    Slots::register(cx, Slot::TopBarEnd, "daemon-status", 100, |window, cx| {
        let daemon = Daemon::global(cx);
        let (state, stopped) = daemon.as_ref().map_or((None, false), |d| {
            let d = d.read(cx);
            (Some(d.state().clone()), d.is_stopped())
        });
        let handle = window.window_handle();
        let menu = daemon
            .as_ref()
            .and_then(|d| d.read(cx).menu().cloned())
            .filter(|m| m.window == handle);
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let connected = matches!(state, Some(ConnectionState::Connected { .. }));
        let (dot, label, button) = match &state {
            Some(ConnectionState::Connected { .. }) => {
                (status_dot(p.sage, true), "coqod · connected", None)
            }
            Some(ConnectionState::Connecting) => {
                (status_dot(p.text_subtle, false), "coqod · connecting", None)
            }
            Some(ConnectionState::Disconnected { .. }) if stopped => (
                status_dot(p.text_subtle, false),
                "coqod · stopped",
                Some(("daemon-start", "Start coqod")),
            ),
            Some(ConnectionState::Disconnected { .. }) => (
                status_dot(p.rose, false),
                "coqod · not connected",
                Some(("daemon-retry", "Retry")),
            ),
            None => (
                status_dot(p.text_subtle, false),
                "coqod · not connected",
                None,
            ),
        };
        // Quiet when fine (#1164): connected, the pill is its dot alone, with
        // the words in its tooltip; every other state keeps its words.
        let mut pill = div()
            .id("daemon-status")
            .test_support()
            // The height of the buttons beside it in the top bar.
            .h(m.icon_button)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(7.))
            .rounded(m.radius_field)
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(dot);
        if connected {
            let daemon = daemon.clone();
            pill = pill
                .w(m.icon_button)
                .cursor_pointer()
                .hover(|s| s.bg(p.panel_raised.hsla()))
                .tooltip(move |_, cx| tooltip(label, cx))
                .on_click(move |_, _, cx| {
                    if let Some(daemon) = &daemon {
                        daemon.update(cx, |d, cx| d.toggle_menu(handle, cx));
                    }
                });
        } else {
            pill = pill.px(px(12.)).bg(p.panel_raised.hsla()).child(label);
        }
        if let Some((id, text)) = button {
            pill = pill.child(
                div()
                    .id(id)
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .ml(px(4.))
                    .text_color(p.blue.hsla())
                    .cursor_pointer()
                    .child(icon(Icon::RotateCw, px(12.), p.blue.hsla()))
                    .child(text)
                    .on_click(|_, _, cx| {
                        if let Some(daemon) = Daemon::global(cx) {
                            daemon.update(cx, |d, cx| {
                                if d.is_stopped() {
                                    d.start(cx);
                                } else {
                                    d.retry(cx);
                                }
                            });
                        }
                    }),
            );
        }
        let mut slot = div().relative().child(pill);
        if let (Some(menu), Some(daemon)) = (menu, daemon) {
            slot = slot.child(
                deferred(
                    div()
                        .absolute()
                        .right_0()
                        .top(px(30.))
                        .child(menu_card(&menu, &daemon, cx)),
                )
                .with_priority(3),
            );
        }
        slot.into_any_element()
    });
}

/// The badge's menu: Restart and Stop, or the question before ending
/// running work.
fn menu_card(menu: &Menu, daemon: &Entity<Daemon>, cx: &App) -> coqo_ui::gpui::AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let out = daemon.clone();
    let mut card = popup("daemon-menu", cx)
        .test_support()
        .bg(p.panel_raised.hsla())
        .w(px(260.))
        .p(px(6.))
        .gap(px(2.))
        .text_size(m.text_sm)
        .text_color(p.text.hsla())
        .on_mouse_down_out(move |_, _, cx| out.update(cx, |d, cx| d.close_menu(cx)));
    let item = |id: &'static str, text: String| {
        div()
            .id(id)
            .test_support()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(p.panel.hsla()))
            .child(text)
    };
    if let Some(confirm) = &menu.confirm {
        let verb = confirm.action.verb();
        let action = confirm.action;
        card = card
            .p(px(12.))
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{verb} coqod?")),
            )
            .child(div().text_color(p.text_muted.hsla()).child(format!(
                "{} will end what is running:",
                if action == ShutdownAction::Restart {
                    "Restarting"
                } else {
                    "Stopping"
                }
            )));
        for work in confirm.busy.iter().take(8) {
            card = card.child(
                div()
                    .text_color(p.text_muted.hsla())
                    .child(format!("• {work}")),
            );
        }
        if confirm.busy.len() > 8 {
            card = card.child(
                div()
                    .text_color(p.text_muted.hsla())
                    .child(format!("and {} more", confirm.busy.len() - 8)),
            );
        }
        let (cancel, go) = (daemon.clone(), daemon.clone());
        card = card.child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    item("daemon-cancel", "Cancel".into())
                        .on_click(move |_, _, cx| cancel.update(cx, |d, cx| d.close_menu(cx))),
                )
                .child(
                    item("daemon-confirm", format!("{verb} anyway"))
                        .text_color(p.rose.hsla())
                        .on_click(move |_, _, cx| {
                            go.update(cx, |d, cx| d.shut_down(action, true, cx));
                        }),
                ),
        );
    } else {
        let (restart, stop) = (daemon.clone(), daemon.clone());
        card = card
            .child(
                item("daemon-restart", "Restart coqod".into()).on_click(move |_, _, cx| {
                    restart.update(cx, |d, cx| d.shut_down(ShutdownAction::Restart, false, cx));
                }),
            )
            .child(
                item("daemon-stop", "Stop coqod".into()).on_click(move |_, _, cx| {
                    stop.update(cx, |d, cx| d.shut_down(ShutdownAction::Stop, false, cx));
                }),
            );
        if let Some(error) = &menu.error {
            card = card.child(
                div()
                    .px(px(10.))
                    .text_color(p.rose.hsla())
                    .child(error.clone()),
            );
        }
    }
    card.into_any_element()
}
