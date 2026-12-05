// SPDX-License-Identifier: Apache-2.0

//! One initialized language server session: a process instance (or any
//! stream, in tests) after `initialize`, with what it said it can do.
//!
//! The session answers the server's own requests itself where Coqo's answer
//! is fixed (`workspace/configuration` from the definition's settings,
//! `window/workDoneProgress/create`, watcher registrations, workspace
//! folders, refresh requests). Notifications (diagnostics, progress,
//! messages) and `workspace/applyEdit` go to the [`ServerSink`], the manager.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::capabilities::client_capabilities;
use crate::registry::{AfterSync, Configured, ServerDef};
use crate::rpc::{CallError, Connection, Incoming, METHOD_NOT_FOUND, RpcError};
use crate::text::Encoding;

/// A boxed future.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Where a session's notifications and edit requests go.
pub trait ServerSink: Send + Sync + 'static {
    /// A notification from the server (`textDocument/publishDiagnostics`,
    /// `$/progress`, `window/showMessage`, …).
    fn notification(&self, server: &Arc<Server>, method: &str, params: Value);
    /// `workspace/applyEdit`: apply `params.edit`, and answer with an
    /// `ApplyWorkspaceEditResult`.
    fn apply_edit(&self, server: Arc<Server>, params: Value) -> BoxFuture<Value>;
}

/// How a server wants document changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncKind {
    /// Not at all.
    None,
    /// The whole text each time.
    Full,
    /// Ranged changes.
    Incremental,
}

/// A watcher registration (`workspace/didChangeWatchedFiles`).
#[derive(Debug)]
struct Watch {
    id: String,
    globs: GlobSet,
}

/// One initialized server.
#[derive(Debug)]
pub struct Server {
    def: Arc<ServerDef>,
    config: Configured,
    root: PathBuf,
    /// The workspace's folders as it was last told them: its answer to
    /// `workspace/workspaceFolders`, and what a change is told against.
    folders: Mutex<Vec<PathBuf>>,
    generation: u64,
    conn: Arc<Connection>,
    caps: OnceLock<Value>,
    encoding: OnceLock<Encoding>,
    watches: Mutex<Vec<Watch>>,
    /// Counts `didOpen` and `didChange`, for [`ServerDef::after_sync`].
    synced: Arc<AtomicU64>,
}

/// Send `after` for `uri` over `conn` once its delay has passed, unless
/// another document sync (counted in `synced`) came in the meantime: that
/// one sends its own. Outside a runtime nothing is sent.
fn notify_after_sync(
    conn: &Arc<Connection>,
    synced: &Arc<AtomicU64>,
    after: &AfterSync,
    uri: String,
) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let mine = synced.fetch_add(1, Ordering::SeqCst) + 1;
    let (conn, synced, after) = (Arc::downgrade(conn), Arc::clone(synced), after.clone());
    runtime.spawn(async move {
        tokio::time::sleep(after.delay).await;
        if synced.load(Ordering::SeqCst) != mine {
            return;
        }
        if let Some(conn) = conn.upgrade() {
            conn.notify(&after.method, json!({"textDocument": {"uri": uri}}));
        }
    });
}

/// Why a session did not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// `initialize` failed.
    #[error("initialize failed: {0}")]
    Initialize(CallError),
    /// It took too long.
    #[error("initialize took longer than {0:?}")]
    Timeout(Duration),
}

fn file_uri(p: &Path) -> String {
    url::Url::from_file_path(p)
        .map(|u| u.to_string())
        .unwrap_or_else(|()| format!("file://{}", p.display()))
}

/// A `WorkspaceFolder`.
fn workspace_folder(p: &Path) -> Value {
    json!({
        "uri": file_uri(p),
        "name": p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    })
}

impl Server {
    /// Initialize a server over `conn` for project `root` of a workspace
    /// whose folders are `folders`, configured with `config` (its
    /// definition's, for this root). `generation` numbers the instance
    /// (handles of an older one are stale).
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        def: Arc<ServerDef>,
        config: Configured,
        root: PathBuf,
        folders: Vec<PathBuf>,
        generation: u64,
        conn: Arc<Connection>,
        incoming: mpsc::UnboundedReceiver<Incoming>,
        sink: Arc<dyn ServerSink>,
    ) -> Result<Arc<Self>, StartError> {
        let server = Arc::new(Self {
            def,
            config,
            root,
            folders: Mutex::new(folders),
            generation,
            conn,
            caps: OnceLock::new(),
            encoding: OnceLock::new(),
            watches: Mutex::default(),
            synced: Arc::default(),
        });
        tokio::spawn(serve_incoming(Arc::downgrade(&server), incoming, sink));
        let folders = vec![workspace_folder(&server.root)];
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "Coqo", "version": env!("CARGO_PKG_VERSION")},
            "locale": "en",
            "rootPath": server.root.display().to_string(),
            "rootUri": file_uri(&server.root),
            "initializationOptions": server.config.init_options.clone().unwrap_or(Value::Null),
            "capabilities": client_capabilities(),
            "trace": "off",
            "workspaceFolders": folders,
        });
        let timeout = server.def.init_timeout;
        let result = tokio::time::timeout(timeout, server.conn.request("initialize", params))
            .await
            .map_err(|_| StartError::Timeout(timeout))?
            .map_err(StartError::Initialize)?;
        let caps = result.get("capabilities").cloned().unwrap_or(json!({}));
        let encoding = Encoding::from_lsp(caps.get("positionEncoding").and_then(Value::as_str));
        let _ = server.caps.set(caps);
        let _ = server.encoding.set(encoding);
        server.conn.notify("initialized", json!({}));
        if !server.config.settings.is_null() {
            server.conn.notify(
                "workspace/didChangeConfiguration",
                json!({"settings": server.config.settings}),
            );
        }
        Ok(server)
    }

    /// Its definition.
    pub fn def(&self) -> &Arc<ServerDef> {
        &self.def
    }

    /// Its configuration for this root.
    pub fn config(&self) -> &Configured {
        &self.config
    }

    /// Its id.
    pub fn id(&self) -> &str {
        &self.def.id
    }

    /// The project root it serves.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Its instance number.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The position encoding it chose.
    pub fn encoding(&self) -> Encoding {
        self.encoding.get().copied().unwrap_or_default()
    }

    /// Its raw `ServerCapabilities`.
    pub fn capabilities(&self) -> &Value {
        static NONE: OnceLock<Value> = OnceLock::new();
        self.caps
            .get()
            .unwrap_or_else(|| NONE.get_or_init(|| json!({})))
    }

    /// Whether capability `key` (`definitionProvider`) is on: `true` or an
    /// options object.
    pub fn has(&self, key: &str) -> bool {
        match self.capabilities().get(key) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => true,
        }
    }

    /// Whether `key`'s options have `option` true (`completionProvider`,
    /// `resolveProvider`).
    pub fn has_option(&self, key: &str, option: &str) -> bool {
        self.capabilities()
            .get(key)
            .and_then(|o| o.get(option))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// How it wants document changes.
    pub fn sync_kind(&self) -> SyncKind {
        let sync = self.capabilities().get("textDocumentSync");
        let kind = match sync {
            Some(Value::Number(n)) => n.as_u64(),
            Some(Value::Object(o)) => o.get("change").and_then(Value::as_u64),
            _ => None,
        };
        match kind {
            Some(1) => SyncKind::Full,
            Some(2) => SyncKind::Incremental,
            // Unspecified in an options object means none, but servers that
            // send `openClose` alone still want text; send it whole.
            Some(0) => SyncKind::None,
            _ if sync.is_some() => SyncKind::Full,
            _ => SyncKind::None,
        }
    }

    /// Whether it wants `didOpen`/`didClose`.
    pub fn wants_open_close(&self) -> bool {
        match self.capabilities().get("textDocumentSync") {
            Some(Value::Number(n)) => n.as_u64() != Some(0),
            Some(Value::Object(o)) => o
                .get("openClose")
                .and_then(Value::as_bool)
                .unwrap_or(o.contains_key("change")),
            _ => false,
        }
    }

    /// Whether it wants `didSave`, and with the text.
    pub fn wants_save(&self) -> Option<bool> {
        match self.capabilities().get("textDocumentSync")?.get("save")? {
            Value::Bool(true) => Some(false),
            Value::Object(o) => Some(
                o.get("includeText")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            ),
            _ => None,
        }
    }

    /// The semantic token legend: (types, modifiers).
    pub fn token_legend(&self) -> (Vec<String>, Vec<String>) {
        let legend = self
            .capabilities()
            .get("semanticTokensProvider")
            .and_then(|p| p.get("legend"));
        let names = |key: &str| -> Vec<String> {
            legend
                .and_then(|l| l.get(key))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        (names("tokenTypes"), names("tokenModifiers"))
    }

    /// Whether it registered a watcher matching `path`.
    pub fn watches(&self, path: &Path) -> bool {
        self.watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|w| {
                w.globs.is_match(path) || path.file_name().is_some_and(|n| w.globs.is_match(n))
            })
    }

    /// Whether it registered any watcher.
    pub fn has_watches(&self) -> bool {
        !self
            .watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Whether it wants `workspace/didChangeWorkspaceFolders`: its
    /// `workspace.workspaceFolders.changeNotifications` is `true`, or the
    /// id it registers them under.
    pub fn takes_folder_changes(&self) -> bool {
        match self
            .capabilities()
            .pointer("/workspace/workspaceFolders/changeNotifications")
        {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(id)) => !id.is_empty(),
            _ => false,
        }
    }

    /// The workspace's folders are now `folders`: remember them, and tell a
    /// server that [takes folder changes](Self::takes_folder_changes) what
    /// was added and removed since it was last told. Nothing is sent to one
    /// that doesn't, nor when nothing changed.
    pub fn set_folders(&self, folders: &[PathBuf]) {
        let (added, removed): (Vec<Value>, Vec<Value>) = {
            let mut known = self.folders.lock().unwrap_or_else(|e| e.into_inner());
            let added = folders
                .iter()
                .filter(|f| !known.contains(f))
                .map(|f| workspace_folder(f))
                .collect();
            let removed = known
                .iter()
                .filter(|f| !folders.contains(f))
                .map(|f| workspace_folder(f))
                .collect();
            folders.clone_into(&mut known);
            (added, removed)
        };
        if (added.is_empty() && removed.is_empty()) || !self.takes_folder_changes() {
            return;
        }
        self.conn.notify(
            "workspace/didChangeWorkspaceFolders",
            json!({"event": {"added": added, "removed": removed}}),
        );
    }

    /// Send a notification. A `didOpen` or `didChange` is followed by the
    /// definition's [`after_sync`](ServerDef::after_sync) notification.
    pub fn notify(&self, method: &str, params: Value) {
        let after = match (&self.def.after_sync, method) {
            (Some(after), "textDocument/didOpen" | "textDocument/didChange") => {
                params["textDocument"]["uri"]
                    .as_str()
                    .map(|uri| (after, uri.to_owned()))
            }
            _ => None,
        };
        self.conn.notify(method, params);
        if let Some((after, uri)) = after {
            notify_after_sync(&self.conn, &self.synced, after, uri);
        }
    }

    /// Send a request. Dropping the future cancels it.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.conn.request(method, params).await
    }

    /// Whether the connection is gone.
    pub fn is_closed(&self) -> bool {
        self.conn.is_closed()
    }

    /// Wait until the connection is gone (the process exited).
    pub async fn closed(&self) {
        self.conn.closed().await;
    }

    /// `shutdown`, waiting at most `timeout` for the answer. The owner then
    /// stops the process (its supervisor would restart one that exits on
    /// its own after `exit`).
    pub async fn shutdown(&self, timeout: Duration) {
        let _ = tokio::time::timeout(timeout, self.conn.request("shutdown", Value::Null)).await;
    }

    /// `exit`.
    pub fn exit(&self) {
        self.conn.notify("exit", Value::Null);
    }

    fn register(&self, params: &Value) {
        let Some(regs) = params.get("registrations").and_then(Value::as_array) else {
            return;
        };
        for r in regs {
            if r.get("method").and_then(Value::as_str) != Some("workspace/didChangeWatchedFiles") {
                continue;
            }
            let id = r.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let mut b = GlobSetBuilder::new();
            let watchers = r
                .pointer("/registerOptions/watchers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for w in watchers {
                let (base, pattern) = match w.get("globPattern") {
                    Some(Value::String(p)) => (None, p.clone()),
                    Some(Value::Object(o)) => (
                        o.get("baseUri")
                            .and_then(|b| {
                                b.as_str().or_else(|| b.get("uri").and_then(Value::as_str))
                            })
                            .and_then(|u| url::Url::parse(u).ok()?.to_file_path().ok()),
                        o.get("pattern")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    ),
                    _ => continue,
                };
                let full = match base {
                    Some(base) => format!("{}/{pattern}", base.display()),
                    None => pattern,
                };
                if let Ok(g) = Glob::new(&full) {
                    b.add(g);
                }
            }
            if let Ok(globs) = b.build() {
                self.watches
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Watch { id, globs });
            }
        }
    }

    fn unregister(&self, params: &Value) {
        let ids: Vec<String> = params
            .get("unregisterations")
            .or_else(|| params.get("unregistrations"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|u| u.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        self.watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| !ids.contains(&w.id));
    }
}

async fn serve_incoming(
    server: Weak<Server>,
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    sink: Arc<dyn ServerSink>,
) {
    while let Some(msg) = incoming.recv().await {
        let Some(s) = server.upgrade() else { return };
        match msg {
            Incoming::Notification { method, params } => {
                // Only errors go on, to the definition's notice and ask
                // (vtsls's "TSServer exited", #825); the rest is chatter.
                if method == "window/logMessage" && params["type"].as_u64() != Some(1) {
                    tracing::debug!(server = %s.id(), message = %params["message"].as_str().unwrap_or(""), "server log");
                    continue;
                }
                sink.notification(&s, &method, params);
            }
            Incoming::Request { id, method, params } => {
                let result = match method.as_str() {
                    "workspace/configuration" => {
                        let items = params
                            .get("items")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        Ok(Value::Array(
                            items
                                .iter()
                                .map(|i| s.config.section(i.get("section").and_then(Value::as_str)))
                                .collect(),
                        ))
                    }
                    "client/registerCapability" => {
                        s.register(&params);
                        Ok(Value::Null)
                    }
                    "client/unregisterCapability" => {
                        s.unregister(&params);
                        Ok(Value::Null)
                    }
                    "workspace/workspaceFolders" => Ok(Value::Array(
                        s.folders
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .iter()
                            .map(|f| workspace_folder(f))
                            .collect(),
                    )),
                    "window/showMessageRequest" => {
                        sink.notification(&s, "window/showMessage", params);
                        Ok(Value::Null)
                    }
                    "window/showDocument" => Ok(json!({"success": false})),
                    "workspace/applyEdit" => {
                        let sink = Arc::clone(&sink);
                        let s2 = Arc::clone(&s);
                        let conn = Arc::clone(&s.conn);
                        tokio::spawn(async move {
                            let answer = sink.apply_edit(s2, params).await;
                            conn.respond(id, Ok(answer));
                        });
                        continue;
                    }
                    "window/workDoneProgress/create"
                    | "workspace/semanticTokens/refresh"
                    | "workspace/inlayHint/refresh"
                    | "workspace/diagnostic/refresh"
                    | "workspace/codeLens/refresh"
                    | "workspace/inlineValue/refresh" => Ok(Value::Null),
                    _ => match s.def.replies.iter().find(|(m, _)| *m == method) {
                        Some((_, result)) => Ok(result.clone()),
                        None => Err(RpcError::new(
                            METHOD_NOT_FOUND,
                            format!("Coqo does not handle {method}"),
                        )),
                    },
                };
                s.conn.respond(id, result);
            }
        }
    }
}

#[cfg(test)]
mod after_sync_tests {
    use tokio::io::BufReader;

    use super::*;
    use crate::rpc::read_message;

    /// #1043: the notification follows the last of a burst of document
    /// syncs, once, after its delay.
    #[tokio::test(start_paused = true)]
    async fn the_notification_follows_the_last_sync_once() {
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let (cr, cw) = tokio::io::split(client_io);
        let (conn, _incoming) = Connection::start(cr, cw);
        let (sr, _sw) = tokio::io::split(server_io);
        let mut sr = BufReader::new(sr);
        let synced = Arc::<AtomicU64>::default();
        let after = AfterSync {
            method: "java/validateDocument".into(),
            delay: Duration::from_millis(500),
        };

        let t0 = tokio::time::Instant::now();
        notify_after_sync(&conn, &synced, &after, "file:///a/A.java".into());
        tokio::time::sleep(Duration::from_millis(300)).await;
        notify_after_sync(&conn, &synced, &after, "file:///a/B.java".into());

        let got = read_message(&mut sr).await.unwrap().unwrap();
        assert_eq!(got["method"], "java/validateDocument");
        assert_eq!(got["params"]["textDocument"]["uri"], "file:///a/B.java");
        assert_eq!(t0.elapsed(), Duration::from_millis(800));

        // Nothing for the first: the next message is the marker.
        tokio::time::sleep(Duration::from_secs(5)).await;
        conn.notify("test/end", Value::Null);
        let got = read_message(&mut sr).await.unwrap().unwrap();
        assert_eq!(got["method"], "test/end");
    }
}
