// SPDX-License-Identifier: Apache-2.0

//! Mods' status items (#934, ADR 0055 "UI integration", "Status items").
//!
//! A running mod sets what one of its manifest's `[[status_items]]` shows
//! with `status/set { item, text, tone?, icon?, tooltip?, onClick?,
//! workspace? }`; `text: ""` hides it. With a `workspace` (#1000) the value
//! is that workspace's alone and wins there over the global one; its `""`
//! hides the item there (an entry with an empty text is kept for that).
//! Workspace values go when the workspace closes ([`StatusItems::follow_closings`]). [`StatusItems`] keeps every item that shows
//! something and serves them on `mods/statusItems` (daemon token only):
//! the whole set in each event, the current one first, then at most one
//! per [`UPDATE_INTERVAL`] per subscriber, so a mod setting its text in a
//! loop costs a frame, not a queue. The UI registers the slots from
//! `mods/list` and draws what this says.
//!
//! **Refused, and said in the mod's log** (`mods/log`, for its author): an
//! item the manifest doesn't declare, a text over
//! [`MAX_STATUS_TEXT_CHARS`] characters or of more than one line, a tooltip
//! over [`MAX_STATUS_TOOLTIP_CHARS`], an `onClick` that isn't an action
//! object or is an `event` (a status item has no view to send it from),
//! and params that don't parse (an unknown `tone`).
//!
//! **Bounded** (#1021), so a buggy mod can't grow coqod: at most
//! [`MAX_STATUS_SETS_PER_SECOND`] `status/set`s a second per process (the
//! rest are dropped, said once in its log); an `onClick` of at most
//! [`MAX_STATUS_ON_CLICK_BYTES`]; a `workspace` must be open, and one item
//! has values for at most [`MAX_STATUS_WORKSPACES`] workspaces. Whether a
//! workspace is open is asked of the workspace service
//! ([`WorkspaceOpen`]), so a mod's sets go through a queue in their order
//! while one waits for that answer.
//!
//! A mod's items are cleared when its process goes: it stopped, crashed,
//! was turned off or removed. A restarted process sets them again.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use coqo_mods::manifest::Manifest;
use coqo_protocol::methods::mods::{self as mm, ListParams, ModStatusContent, ModStatusItems};
use coqo_protocol::modwire::{
    LogLevel, MAX_STATUS_TEXT_CHARS, MAX_STATUS_TOOLTIP_CHARS, StatusSet, StatusSetParams,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, NotificationMethod as _, Router, Sequenced};
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::watch;

use super::conn::{ModConn, ModHandler};

/// Least time between two events of one `mods/statusItems` subscription.
pub const UPDATE_INTERVAL: Duration = Duration::from_millis(50);

/// Most workspaces one status item may have values for at once
/// ([`HostConfig::status_workspaces`](super::HostConfig::status_workspaces)).
pub const MAX_STATUS_WORKSPACES: usize = 32;

/// Longest `onClick` of `status/set`, in bytes of JSON.
pub const MAX_STATUS_ON_CLICK_BYTES: usize = 8 * 1024;

/// Most `status/set`s a mod's process may send in a second; the rest are
/// dropped, and the mod's log says so once.
pub const MAX_STATUS_SETS_PER_SECOND: u32 = 20;

/// What subscribers see: the set and its number.
#[derive(Debug)]
struct Published {
    seq: u64,
    items: Arc<ModStatusItems>,
}

/// Whether a workspace is open now: the daemon's workspace service.
pub type WorkspaceOpen = Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>;

/// How many `status/set`s a process sent in the current second.
#[derive(Debug)]
struct Rate {
    since: Instant,
    count: u32,
    /// Whether dropping was said in the log (once per process).
    said: bool,
}

/// What [`Rate::take`] decided.
#[derive(Debug, PartialEq, Eq)]
enum Take {
    Yes,
    /// Dropped; `true` the first time, to say so.
    Drop(bool),
}

impl Rate {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            count: 0,
            said: false,
        }
    }

    /// One more at `now`: at most [`MAX_STATUS_SETS_PER_SECOND`] in a
    /// second.
    fn take(&mut self, now: Instant) -> Take {
        if now.duration_since(self.since) >= Duration::from_secs(1) {
            self.since = now;
            self.count = 0;
        }
        if self.count < MAX_STATUS_SETS_PER_SECOND {
            self.count += 1;
            return Take::Yes;
        }
        Take::Drop(!std::mem::replace(&mut self.said, true))
    }
}

/// One process's sets on their way.
#[derive(Debug)]
struct Process {
    conn: Arc<ModConn>,
    rate: Rate,
    /// Sets waiting, in order, behind one whose workspace is checked.
    queue: VecDeque<StatusSetParams>,
    /// Whether a task works through `queue`.
    draining: bool,
}

#[derive(Debug, Default)]
struct State {
    /// By mod, item and workspace (`None`: global): what shows. A
    /// workspace's entry with an empty text hides the item there.
    items: BTreeMap<(String, String, Option<String>), ModStatusContent>,
    /// The process that set a mod's items, by mod id.
    owners: HashMap<String, Arc<ModConn>>,
    /// Each running process's rate and queue, by mod id.
    processes: HashMap<String, Process>,
    /// One more on each workspace closing, so a check that raced one is
    /// done again.
    closings: u64,
}

/// Every running mod's status items. One of the host's handlers, through
/// [`ModDispatch`](super::ModDispatch).
pub struct StatusItems {
    me: Weak<Self>,
    state: Mutex<State>,
    tx: watch::Sender<Published>,
    is_open: WorkspaceOpen,
    /// Most workspaces one item may have values for.
    max_workspaces: usize,
}

impl std::fmt::Debug for StatusItems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatusItems")
            .field("state", &self.state)
            .field("max_workspaces", &self.max_workspaces)
            .finish_non_exhaustive()
    }
}

impl StatusItems {
    /// None set yet. `is_open` says whether a workspace is open; an item
    /// has values for at most `max_workspaces` of them.
    pub fn new(is_open: WorkspaceOpen, max_workspaces: usize) -> Arc<Self> {
        let (tx, _) = watch::channel(Published {
            seq: 0,
            items: Arc::default(),
        });
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            state: Mutex::default(),
            tx,
            is_open,
            max_workspaces,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a notification from a mod is the status items'
    /// (`status/set`).
    pub fn handles(method: &str) -> bool {
        method == StatusSet::NAME
    }

    /// What shows now.
    pub fn current(&self) -> ModStatusItems {
        ModStatusItems::clone(&self.tx.borrow().items)
    }

    /// Publish `state`'s items when they aren't what subscribers saw last.
    fn publish(&self, state: &State) {
        let items = ModStatusItems {
            items: state.items.values().cloned().collect(),
        };
        self.tx.send_if_modified(|p| {
            if *p.items == items {
                return false;
            }
            p.seq += 1;
            p.items = Arc::new(items);
            true
        });
    }

    /// `status/set` from `conn`.
    fn set(&self, conn: &Arc<ModConn>, params: Option<Value>) {
        // Counted before anything else is done with it.
        let take = {
            let mut state = self.state();
            let process = state
                .processes
                .entry(conn.id().to_owned())
                .or_insert_with(|| Process::new(conn));
            if !Arc::ptr_eq(&process.conn, conn) {
                *process = Process::new(conn);
            }
            process.rate.take(Instant::now())
        };
        match take {
            Take::Yes => {}
            Take::Drop(say) => {
                if say {
                    refuse(
                        conn,
                        &format!(
                            "Dropped `status/set`: it sent more than {MAX_STATUS_SETS_PER_SECOND} \
                             in a second. Coqo drops the rest and says so only this once."
                        ),
                    );
                }
                return;
            }
        }
        let p = match params.map(serde_json::from_value::<StatusSetParams>) {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                refuse(
                    conn,
                    &format!("Refused `status/set`: its params aren't valid ({e})"),
                );
                return;
            }
            None => {
                refuse(conn, "Refused `status/set`: it has no params");
                return;
            }
        };
        if let Err(why) = check(&conn.launch().manifest, &p) {
            refuse(
                conn,
                &format!("Refused `status/set` for `{}`: {why}", p.item),
            );
            return;
        }
        let mut state = self.state();
        let Some(process) = state
            .processes
            .get_mut(conn.id())
            .filter(|x| Arc::ptr_eq(&x.conn, conn))
        else {
            // Its process went meanwhile.
            return;
        };
        // A workspace is checked first, and what comes after waits for it.
        if p.workspace.is_some() || process.draining {
            process.queue.push_back(p);
            if !process.draining {
                process.draining = true;
                if let Some(me) = self.me.upgrade() {
                    tokio::spawn(me.drain(Arc::clone(conn)));
                }
            }
            return;
        }
        self.apply(&mut state, conn, p);
    }

    /// Work through `conn`'s queue in order, checking each workspace.
    async fn drain(self: Arc<Self>, conn: Arc<ModConn>) {
        loop {
            let (p, seen) = {
                let mut state = self.state();
                let closings = state.closings;
                let Some(process) = state
                    .processes
                    .get_mut(conn.id())
                    .filter(|x| Arc::ptr_eq(&x.conn, &conn))
                else {
                    return;
                };
                let Some(p) = process.queue.pop_front() else {
                    process.draining = false;
                    return;
                };
                (p, closings)
            };
            let open = match &p.workspace {
                Some(ws) => (self.is_open)(ws.clone()).await,
                None => true,
            };
            let mut state = self.state();
            if state.closings != seen {
                // A workspace closed meanwhile: ask again.
                if let Some(process) = state
                    .processes
                    .get_mut(conn.id())
                    .filter(|x| Arc::ptr_eq(&x.conn, &conn))
                {
                    process.queue.push_front(p);
                    continue;
                }
                return;
            }
            if !state
                .processes
                .get(conn.id())
                .is_some_and(|x| Arc::ptr_eq(&x.conn, &conn))
            {
                return;
            }
            if open {
                self.apply(&mut state, &conn, p);
            } else {
                drop(state);
                let ws = p.workspace.as_deref().unwrap_or_default();
                refuse(
                    &conn,
                    &format!(
                        "Refused `status/set` for `{}`: workspace `{ws}` isn't open",
                        p.item
                    ),
                );
            }
        }
    }

    /// Show `p` from `conn`, within the limit of workspaces.
    fn apply(&self, state: &mut State, conn: &Arc<ModConn>, p: StatusSetParams) {
        let key = (conn.id().to_owned(), p.item.clone(), p.workspace.clone());
        if p.workspace.is_some() && !state.items.contains_key(&key) {
            let set_for = state
                .items
                .keys()
                .filter(|(id, item, ws)| id == conn.id() && *item == p.item && ws.is_some())
                .count();
            if set_for >= self.max_workspaces {
                refuse(
                    conn,
                    &format!(
                        "Refused `status/set` for `{}`: it is set for {set_for} workspaces \
                         already; at most {}",
                        p.item, self.max_workspaces
                    ),
                );
                return;
            }
        }
        state.owners.insert(conn.id().to_owned(), Arc::clone(conn));
        if p.text.is_empty() && p.workspace.is_none() {
            state.items.remove(&key);
        } else {
            state.items.insert(
                key,
                ModStatusContent {
                    mod_id: conn.id().to_owned(),
                    item: p.item,
                    text: p.text,
                    tone: p.tone,
                    icon: p.icon,
                    tooltip: p.tooltip,
                    on_click: p.on_click,
                    workspace: p.workspace,
                },
            );
        }
        self.publish(state);
    }

    /// A workspace closed: its values go.
    pub fn workspace_closed(&self, workspace: &str) {
        let mut state = self.state();
        state.closings += 1;
        let before = state.items.len();
        state
            .items
            .retain(|(_, _, ws), _| ws.as_deref() != Some(workspace));
        if state.items.len() != before {
            self.publish(&state);
        }
    }

    /// Drop a workspace's values whenever one of `closed` closes, until
    /// `shutdown`.
    pub fn follow_closings(
        self: &Arc<Self>,
        mut closed: tokio::sync::broadcast::Receiver<
            coqo_protocol::methods::workspace::WorkspaceId,
        >,
        shutdown: tokio_util::sync::CancellationToken,
    ) {
        use tokio::sync::broadcast::error::RecvError;
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let item = tokio::select! {
                    () = shutdown.cancelled() => return,
                    item = closed.recv() => item,
                };
                let Some(status) = me.upgrade() else { return };
                match item {
                    Ok(ws) => status.workspace_closed(&ws.0),
                    // Missed some: keep what is there; a later close or the
                    // mod's own `""` clears the rest.
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        });
    }

    /// `mods/statusItems`.
    pub fn subscribe(&self) -> EventFeed<ModStatusItems> {
        let mut rx = self.tx.subscribe();
        let first = {
            let p = rx.borrow_and_update();
            (p.seq, Arc::clone(&p.items))
        };
        let head = first.0;
        let events = futures_util::stream::unfold(
            (rx, Some(first), None::<tokio::time::Instant>),
            |(mut rx, first, last)| async move {
                let (seq, items) = match first {
                    Some(first) => first,
                    None => {
                        if let Some(last) = last {
                            tokio::time::sleep_until(last + UPDATE_INTERVAL).await;
                        }
                        rx.changed().await.ok()?;
                        let p = rx.borrow_and_update();
                        (p.seq, Arc::clone(&p.items))
                    }
                };
                let event = Sequenced {
                    seq,
                    event: ModStatusItems::clone(&items),
                };
                Some((Ok(event), (rx, None, Some(tokio::time::Instant::now()))))
            },
        )
        .boxed();
        EventFeed { head, events }
    }
}

impl ModHandler for StatusItems {
    fn disconnected(&self, conn: &Arc<ModConn>) {
        let mut state = self.state();
        if state
            .processes
            .get(conn.id())
            .is_some_and(|x| Arc::ptr_eq(&x.conn, conn))
        {
            // Its queue goes with it; a draining task sees that and stops.
            state.processes.remove(conn.id());
        }
        if !state
            .owners
            .get(conn.id())
            .is_some_and(|c| Arc::ptr_eq(c, conn))
        {
            return;
        }
        state.owners.remove(conn.id());
        state.items.retain(|(id, ..), _| id != conn.id());
        self.publish(&state);
    }

    fn notification(&self, conn: &Arc<ModConn>, method: String, params: Option<Value>) {
        if Self::handles(&method) {
            self.set(conn, params);
        }
    }
}

impl Process {
    fn new(conn: &Arc<ModConn>) -> Self {
        Self {
            conn: Arc::clone(conn),
            rate: Rate::new(Instant::now()),
            queue: VecDeque::new(),
            draining: false,
        }
    }
}

/// Say why a `status/set` did nothing, in the mod's log.
fn refuse(conn: &ModConn, why: &str) {
    tracing::debug!(target: "mod", id = %conn.id(), "{why}");
    conn.log(LogLevel::Warn, why);
}

/// Why `p` can't be shown, if it can't.
fn check(manifest: &Manifest, p: &StatusSetParams) -> Result<(), String> {
    if !manifest.status_items.iter().any(|s| s.id == p.item) {
        return Err("it isn't one of the manifest's status items".into());
    }
    let chars = p.text.chars().count();
    if chars > MAX_STATUS_TEXT_CHARS {
        return Err(format!(
            "its text is {chars} characters; at most {MAX_STATUS_TEXT_CHARS}"
        ));
    }
    if p.text.contains(['\n', '\r']) {
        return Err("its text is more than one line".into());
    }
    if let Some(tooltip) = &p.tooltip {
        let chars = tooltip.chars().count();
        if chars > MAX_STATUS_TOOLTIP_CHARS {
            return Err(format!(
                "its tooltip is {chars} characters; at most {MAX_STATUS_TOOLTIP_CHARS}"
            ));
        }
    }
    if let Some(action) = &p.on_click {
        let bytes = serde_json::to_string(action).map_or(0, |s| s.len());
        if bytes > MAX_STATUS_ON_CLICK_BYTES {
            return Err(format!(
                "its `onClick` is {bytes} bytes of JSON; at most {MAX_STATUS_ON_CLICK_BYTES}"
            ));
        }
        match action.get("type").and_then(Value::as_str) {
            None => return Err("its `onClick` isn't an action".into()),
            Some("event") => {
                return Err(
                    "its `onClick` is an `event`, which only a view can send; use `command`".into(),
                );
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Register `mods/statusItems`, daemon token only.
pub fn register(router: Router, status: Arc<StatusItems>) -> Router {
    router.topic_with::<mm::StatusItems, _, _>(
        Access::daemon(),
        move |_, _p: ListParams, _since| {
            let feed: Result<EventFeed<ModStatusItems>, ErrorObject> = Ok(status.subscribe());
            std::future::ready(feed)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Manifest {
        coqo_mods::manifest::parse(
            r#"
api = 1
id = "me.deploys"
name = "Deploys"
version = "0.1.0"
run = ["./main"]

[[status_items]]
id = "last"
side = "end"
"#,
        )
        .manifest
        .expect("a valid manifest")
    }

    fn params(value: Value) -> StatusSetParams {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn at_most_20_a_second_and_dropping_is_said_once() {
        let start = Instant::now();
        let mut rate = Rate::new(start);
        for _ in 0..MAX_STATUS_SETS_PER_SECOND {
            assert_eq!(rate.take(start), Take::Yes);
        }
        assert_eq!(rate.take(start), Take::Drop(true));
        assert_eq!(
            rate.take(start + Duration::from_millis(999)),
            Take::Drop(false)
        );
        // A new second, a new 20; a drop then isn't said again.
        let next = start + Duration::from_secs(1);
        for _ in 0..MAX_STATUS_SETS_PER_SECOND {
            assert_eq!(rate.take(next), Take::Yes);
        }
        assert_eq!(rate.take(next), Take::Drop(false));
    }

    #[test]
    fn on_click_is_at_most_8_kib() {
        let m = manifest();
        // `{"id":"…","type":"command"}` is 26 bytes and the id.
        let with_id = |n: usize| {
            check(
                &m,
                &params(json!({ "item": "last", "text": "x",
                    "onClick": { "type": "command", "id": "x".repeat(n) } })),
            )
        };
        assert_eq!(with_id(MAX_STATUS_ON_CLICK_BYTES - 26), Ok(()));
        assert_eq!(
            with_id(MAX_STATUS_ON_CLICK_BYTES - 25),
            Err("its `onClick` is 8193 bytes of JSON; at most 8192".into())
        );
    }

    #[test]
    fn only_declared_short_one_line_items_with_an_action_pass() {
        let m = manifest();
        let ok = |v: Value| check(&m, &params(v));
        assert_eq!(ok(json!({ "item": "last", "text": "api v1.42" })), Ok(()));
        assert_eq!(ok(json!({ "item": "last", "text": "" })), Ok(()));
        assert_eq!(
            ok(json!({ "item": "last", "text": "x".repeat(60),
                "onClick": { "type": "command", "id": "refresh" } })),
            Ok(())
        );
        assert_eq!(
            ok(json!({ "item": "other", "text": "x" })),
            Err("it isn't one of the manifest's status items".into())
        );
        assert_eq!(
            ok(json!({ "item": "last", "text": "é".repeat(61) })),
            Err("its text is 61 characters; at most 60".into())
        );
        assert_eq!(
            ok(json!({ "item": "last", "text": "two\nlines" })),
            Err("its text is more than one line".into())
        );
        assert!(
            ok(json!({ "item": "last", "text": "x", "tooltip": "y".repeat(1001) }))
                .unwrap_err()
                .contains("tooltip")
        );
        assert!(
            ok(json!({ "item": "last", "text": "x", "onClick": { "type": "event", "id": "a" } }))
                .unwrap_err()
                .contains("use `command`")
        );
        assert!(
            ok(json!({ "item": "last", "text": "x", "onClick": "refresh" }))
                .unwrap_err()
                .contains("isn't an action")
        );
    }
}
