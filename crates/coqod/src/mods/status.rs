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
//! A mod's items are cleared when its process goes: it stopped, crashed,
//! was turned off or removed. A restarted process sets them again.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use coqo_mods::manifest::Manifest;
use coqo_protocol::methods::mods::{self as mm, ListParams, ModStatusContent, ModStatusItems};
use coqo_protocol::modwire::{
    LogLevel, MAX_STATUS_TEXT_CHARS, MAX_STATUS_TOOLTIP_CHARS, StatusSet, StatusSetParams,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, NotificationMethod as _, Router, Sequenced};
use futures_util::StreamExt as _;
use serde_json::Value;
use tokio::sync::watch;

use super::conn::{ModConn, ModHandler};

/// Least time between two events of one `mods/statusItems` subscription.
pub const UPDATE_INTERVAL: Duration = Duration::from_millis(50);

/// What subscribers see: the set and its number.
#[derive(Debug)]
struct Published {
    seq: u64,
    items: Arc<ModStatusItems>,
}

#[derive(Debug, Default)]
struct State {
    /// By mod, item and workspace (`None`: global): what shows. A
    /// workspace's entry with an empty text hides the item there.
    items: BTreeMap<(String, String, Option<String>), ModStatusContent>,
    /// The process that set a mod's items, by mod id.
    owners: HashMap<String, Arc<ModConn>>,
}

/// Every running mod's status items. One of the host's handlers, through
/// [`ModDispatch`](super::ModDispatch).
#[derive(Debug)]
pub struct StatusItems {
    state: Mutex<State>,
    tx: watch::Sender<Published>,
}

impl StatusItems {
    /// None set yet.
    pub fn new() -> Arc<Self> {
        let (tx, _) = watch::channel(Published {
            seq: 0,
            items: Arc::default(),
        });
        Arc::new(Self {
            state: Mutex::default(),
            tx,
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
        state.owners.insert(conn.id().to_owned(), Arc::clone(conn));
        let key = (conn.id().to_owned(), p.item.clone(), p.workspace.clone());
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
        self.publish(&state);
    }

    /// A workspace closed: its values go.
    pub fn workspace_closed(&self, workspace: &str) {
        let mut state = self.state();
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
