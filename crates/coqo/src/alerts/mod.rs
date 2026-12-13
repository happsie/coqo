// SPDX-License-Identifier: Apache-2.0

//! The alert center (design board 6, PLAN §7.9, issue #76): what needs you
//! across workspaces, from the daemon's alert engine (`alerts/*`).
//!
//! - [`AlertCenter`] (one per app) follows `alerts/list` + `alerts/changes`
//!   with a [`Resumable`], so a reattach replays what changed while the UI
//!   was away, and knows do-not-disturb (`alerts/settings`).
//! - The rail's bell ([`view::bell`]) shows the unread count: `sand` when
//!   one needs you, `rose` when one failed. It opens the alert center
//!   ([`view::center`]): the alerts newest first, grouped by workspace, each
//!   opening where it points (the chat tab, the question's code) and
//!   dismissable.
//! - A **toast** ([`view::toast`]) shows a new alert that needs you in the
//!   app's active window, unless that window shows the session's chat or
//!   do-not-disturb is on. It hides after [`TOAST_FOR`].
//! - Opening an alert marks it read, and so does showing its session's chat
//!   in a focused window ([`AlertCenter::seen`]).

// Its macOS settings reader is only called on macOS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod diagnose;
pub mod notify;
pub mod view;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc;

use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::alerts::{
    self as am, Alert, AlertId, AlertKind, AlertList, AlertTarget, ChangesParams, DismissAllParams,
    DismissParams, ListParams, MarkReadParams, SetSettingsParams,
};
use coqo_ui::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, Global, Subscription, Task,
};

use crate::daemon::{Daemon, DaemonEvent};
use crate::resume::{Resumable, Update};

/// How long a toast stays.
pub const TOAST_FOR: Duration = Duration::from_secs(6);

/// What the bell's badge says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BellBadge {
    /// Unread alerts.
    pub unread: usize,
    /// The most pressing kind among them.
    pub kind: AlertKind,
}

/// A new occurrence of an alert, live (not from a snapshot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raised(pub Alert);

/// The id prefix of the alert sources mods contribute (`mod.<id>`).
pub const MOD_SOURCE: &str = "mod.";
/// The core source of the alerts for edits a mod proposed (coqod's
/// `mods::writes::PROPOSAL_ALERTS`).
pub const PROPOSAL_SOURCE: &str = "mods.proposal";

/// The user clicked an alert's OS notification: bring Coqo up and open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clicked(pub Alert);

/// Every alert not dismissed, kept current. See the module docs.
pub struct AlertCenter {
    alerts: HashMap<AlertId, Alert>,
    do_not_disturb: bool,
    /// The display names of the contributed alert sources (`mod.<id>`), as
    /// `alerts/settings` lists them.
    sources: HashMap<String, String>,
    /// Sessions whose alerts are being marked read.
    marking: HashSet<SessionId>,
    notifier: Arc<dyn notify::Notifier>,
    /// The OS notification of each unread alert; dropping one closes it.
    shown: HashMap<AlertId, notify::Shown>,
    clicks: mpsc::UnboundedSender<AlertId>,
    _clicks: Task<()>,
    _feed: Entity<Resumable<AlertList, Alert>>,
    _subscriptions: Vec<Subscription>,
    _settings: Option<Task<()>>,
    /// Do-not-disturb was changed while disconnected; send it on connect.
    dnd_unsent: bool,
}

impl std::fmt::Debug for AlertCenter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertCenter")
            .field("alerts", &self.alerts.len())
            .field("do_not_disturb", &self.do_not_disturb)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<Raised> for AlertCenter {}
impl EventEmitter<Clicked> for AlertCenter {}

struct GlobalCenter(Entity<AlertCenter>);

impl Global for GlobalCenter {}

/// Create the app's [`AlertCenter`]. Call after
/// [`daemon::init`](crate::daemon::init), if there is a daemon.
pub fn init(cx: &mut App) -> Entity<AlertCenter> {
    let center = cx.new(AlertCenter::new);
    cx.set_global(GlobalCenter(center.clone()));
    center
}

/// Whether a Coqo window has the focus: each window's own active state.
/// Not `cx.active_window()`: on macOS that is `NSApp.mainWindow`, which
/// stays set while another app is in front, so no OS notification was ever
/// raised there.
fn any_window_focused(cx: &mut App) -> bool {
    cx.windows().into_iter().any(|window| {
        window
            .update(cx, |_, window, _| window.is_window_active())
            .unwrap_or(false)
    })
}

impl AlertCenter {
    fn new(cx: &mut Context<Self>) -> Self {
        let feed = cx.new(|cx| {
            Resumable::follow::<am::List, am::Changes>(
                ListParams::default(),
                |list| list.seq,
                ChangesParams::default(),
                cx,
            )
        });
        let mut subscriptions = vec![cx.subscribe(&feed, |this, _, update, cx| {
            match update {
                Update::Snapshot(list) => {
                    this.alerts = list.alerts.iter().map(|a| (a.id, a.clone())).collect();
                }
                Update::Event(event) => this.apply(event.event.clone(), cx),
            }
            this.close_settled();
            // An alert of a mod not listed yet: ask who it is.
            if this.alerts.values().any(|a| this.names_unknown_mod(a)) {
                this.fetch_settings(cx);
            }
            cx.notify();
        })];
        let (clicks, mut clicked) = mpsc::unbounded();
        let click_task = cx.spawn(async move |this, cx| {
            while let Some(id) = clicked.next().await {
                let updated = this.update(cx, |this, cx| {
                    if let Some(alert) = this.alerts.get(&id).cloned() {
                        cx.emit(Clicked(alert));
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            alerts: HashMap::new(),
            do_not_disturb: false,
            sources: HashMap::new(),
            marking: HashSet::new(),
            notifier: notify::default_notifier(cx),
            shown: HashMap::new(),
            clicks,
            _clicks: click_task,
            _feed: feed,
            _subscriptions: Vec::new(),
            _settings: None,
            dnd_unsent: false,
        };
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| {
                if *event == DaemonEvent::Connected {
                    if this.dnd_unsent {
                        this.dnd_unsent = false;
                        this.set_do_not_disturb(this.do_not_disturb, cx);
                    } else {
                        this.fetch_settings(cx);
                    }
                }
            }));
            if daemon.read(cx).is_connected() {
                this.fetch_settings(cx);
            }
        }
        this._subscriptions = subscriptions;
        this
    }

    /// The app's alert center, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<AlertCenter>> {
        cx.try_global::<GlobalCenter>().map(|g| g.0.clone())
    }

    /// Replace the alerts, for screenshots without a daemon.
    #[cfg(test)]
    pub fn set_for_tests(&mut self, alerts: Vec<Alert>, cx: &mut Context<Self>) {
        self.alerts = alerts.into_iter().map(|a| (a.id, a)).collect();
        cx.notify();
    }

    fn daemon(cx: &App) -> Option<Entity<Daemon>> {
        Daemon::global(cx).filter(|d| d.read(cx).is_connected())
    }

    fn fetch_settings(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let settings = daemon.read(cx).request::<am::GetSettings>(());
        self._settings = Some(cx.spawn(async move |this, cx| match settings.await {
            Ok(info) => {
                this.update(cx, |this, cx| {
                    this.take_settings(info);
                    cx.notify();
                })
                .ok();
            }
            Err(err) => eprintln!("coqo: couldn't read the alert settings: {err}"),
        }));
    }

    fn take_settings(&mut self, info: am::AlertSettingsInfo) {
        self.do_not_disturb = info.settings.do_not_disturb;
        self.sources = info
            .sources
            .into_iter()
            .filter(|s| s.id.starts_with(MOD_SOURCE))
            .map(|s| (s.id, s.name))
            .collect();
    }

    /// Whether `alert` comes from a mod whose name isn't known yet.
    fn names_unknown_mod(&self, alert: &Alert) -> bool {
        alert.source.starts_with(MOD_SOURCE) && !self.sources.contains_key(&alert.source)
    }

    /// The name of the mod that raised `alert`, `None` for Coqo's own. A
    /// proposal's alert is the core source `mods.proposal`, but it is the
    /// proposing mod's (#1023). A mod not listed (any more) is called by its
    /// id, so an alert never passes for one of Coqo's own.
    pub fn mod_name(&self, alert: &Alert, cx: &App) -> Option<String> {
        let id = match (alert.source.strip_prefix(MOD_SOURCE), &alert.target) {
            (Some(id), _) => id,
            (None, Some(AlertTarget::ModProposal { mod_id, .. }))
                if alert.source == PROPOSAL_SOURCE =>
            {
                mod_id.as_str()
            }
            _ => return None,
        };
        Some(
            self.sources
                .get(&format!("{MOD_SOURCE}{id}"))
                .cloned()
                .unwrap_or_else(|| crate::mods::name_of(id, cx).to_string()),
        )
    }

    /// Notify about a new alert of a mod whose name isn't known: read the
    /// sources again first, so the notification names it.
    fn notify_after_fetch(&mut self, alert: Alert, focused: bool, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            self.notify(&alert, focused, cx);
            return;
        };
        let settings = daemon.read(cx).request::<am::GetSettings>(());
        cx.spawn(async move |this, cx| {
            let info = settings.await;
            this.update(cx, |this, cx| {
                match info {
                    Ok(info) => this.take_settings(info),
                    Err(err) => eprintln!("coqo: couldn't read the alert settings: {err}"),
                }
                this.notify(&alert, focused, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply(&mut self, alert: Alert, cx: &mut Context<Self>) {
        if alert.dismissed {
            self.alerts.remove(&alert.id);
            self.close_settled();
            return;
        }
        let before = self.alerts.get(&alert.id);
        let new = before.is_none_or(|b| b.created_at != alert.created_at || !b.is_active());
        if new && alert.is_unread() {
            cx.emit(Raised(alert.clone()));
            let focused = any_window_focused(cx);
            if self.names_unknown_mod(&alert) {
                self.notify_after_fetch(alert.clone(), focused, cx);
            } else {
                self.notify(&alert, focused, cx);
            }
        }
        self.alerts.insert(alert.id, alert);
        self.close_settled();
    }

    /// Close the OS notifications of alerts that aren't unread any more
    /// (read, resolved, dismissed or gone).
    fn close_settled(&mut self) {
        let alerts = &self.alerts;
        self.shown
            .retain(|id, _| alerts.get(id).is_some_and(Alert::is_unread));
    }

    /// Raise an OS notification for the new `alert` if it should (see
    /// [`notify::should_notify`]). `focused`: a Coqo window has the focus.
    fn notify(&mut self, alert: &Alert, focused: bool, cx: &App) {
        let settings = crate::settings::get(cx);
        let enabled = settings.bool(crate::settings::ALERTS_SYSTEM_NOTIFICATIONS, None)
            && settings.bool(notify::kind_setting(&alert.source), None);
        let send = notify::should_notify(alert, focused, enabled, self.do_not_disturb);
        log::info!(
            target: diagnose::TARGET,
            "alert {:?} ({}, {:?}): window focused {focused}, notifications on {enabled}, \
             do not disturb {}: {}",
            alert.title,
            alert.source,
            alert.kind,
            self.do_not_disturb,
            if send { "notify" } else { "no notification" },
        );
        if !send {
            return;
        }
        let (clicks, id) = (self.clicks.clone(), alert.id);
        let shown = self.notifier.notify(
            notify::Notice::from_source(alert, self.mod_name(alert, cx).as_deref()),
            Box::new(move || {
                clicks.unbounded_send(id).ok();
            }),
        );
        // One per alert: a re-raised alert replaces (and closes) the old.
        self.shown.insert(id, shown);
    }

    /// Use `notifier` for OS notifications, in tests.
    #[cfg(test)]
    pub fn set_notifier_for_tests(&mut self, notifier: Arc<dyn notify::Notifier>) {
        self.notifier = notifier;
    }

    /// The alerts not dismissed, most recently raised first.
    pub fn alerts(&self) -> Vec<&Alert> {
        let mut list: Vec<_> = self.alerts.values().collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        list
    }

    /// One alert.
    pub fn get(&self, id: AlertId) -> Option<&Alert> {
        self.alerts.get(&id)
    }

    /// Whether do-not-disturb is on.
    pub fn do_not_disturb(&self) -> bool {
        self.do_not_disturb
    }

    /// What the bell says, if anything is unread.
    pub fn badge(&self) -> Option<BellBadge> {
        let unread: Vec<_> = self.alerts.values().filter(|a| a.is_unread()).collect();
        let rank = |k: AlertKind| match k {
            AlertKind::NeedsYou => 0,
            AlertKind::Error => 1,
            AlertKind::Info => 2,
            AlertKind::Done => 3,
        };
        let kind = unread.iter().map(|a| a.kind).min_by_key(|k| rank(*k))?;
        Some(BellBadge {
            unread: unread.len(),
            kind,
        })
    }

    /// Mark `ids` read now, and in the daemon.
    pub fn mark_read(&mut self, ids: Vec<AlertId>, cx: &mut Context<Self>) {
        let ids: Vec<_> = ids
            .into_iter()
            .filter(|id| self.alerts.get(id).is_some_and(|a| !a.read))
            .collect();
        if ids.is_empty() || Self::daemon(cx).is_none() {
            // Nothing is changed locally that the daemon wouldn't hear of.
            return;
        }
        for id in &ids {
            if let Some(a) = self.alerts.get_mut(id) {
                a.read = true;
            }
        }
        self.close_settled();
        cx.notify();
        self.send::<am::MarkRead>(
            MarkReadParams { ids, session: None },
            "mark alerts read",
            cx,
        );
    }

    /// The chats of `sessions` are on screen in a focused window: their
    /// alerts are read.
    pub fn seen(&mut self, sessions: &[SessionId], cx: &mut Context<Self>) {
        for session in sessions {
            let unread = self
                .alerts
                .values()
                .any(|a| a.is_unread() && a.session.as_ref() == Some(session));
            if !unread || !self.marking.insert(session.clone()) {
                continue;
            }
            let Some(daemon) = Self::daemon(cx) else {
                self.marking.remove(session);
                continue;
            };
            let marked = daemon.read(cx).request::<am::MarkRead>(MarkReadParams {
                ids: Vec::new(),
                session: Some(session.clone()),
            });
            let session = session.clone();
            cx.spawn(async move |this, cx| {
                let failed = marked.await.err();
                if let Some(err) = &failed {
                    eprintln!("coqo: couldn't mark alerts read: {err}");
                }
                this.update(cx, |this, cx| {
                    this.marking.remove(&session);
                    if failed.is_some() {
                        this.resync(cx);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Dismiss alert `id`.
    pub fn dismiss(&mut self, id: AlertId, cx: &mut Context<Self>) {
        if Self::daemon(cx).is_none() {
            return;
        }
        if self.alerts.remove(&id).is_some() {
            self.close_settled();
            cx.notify();
        }
        self.send::<am::Dismiss>(DismissParams { ids: vec![id] }, "dismiss the alert", cx);
    }

    /// Dismiss every alert.
    pub fn dismiss_all(&mut self, cx: &mut Context<Self>) {
        if Self::daemon(cx).is_none() {
            return;
        }
        self.alerts.clear();
        self.close_settled();
        cx.notify();
        self.send::<am::DismissAll>(DismissAllParams::default(), "dismiss the alerts", cx);
    }

    /// Turn do-not-disturb on or off.
    pub fn set_do_not_disturb(&mut self, on: bool, cx: &mut Context<Self>) {
        self.do_not_disturb = on;
        // Disconnected: keep the choice and send it on the next connect.
        self.dnd_unsent = Self::daemon(cx).is_none();
        cx.notify();
        self.send::<am::SetSettings>(
            SetSettingsParams {
                do_not_disturb: Some(on),
                ..SetSettingsParams::default()
            },
            "change do-not-disturb",
            cx,
        );
    }

    fn send<M: coqo_protocol::Method>(
        &self,
        params: M::Params,
        what: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let sent = daemon.read(cx).request::<M>(params);
        cx.spawn(async move |this, cx| {
            if let Err(err) = sent.await {
                eprintln!("coqo: couldn't {what}: {err}");
                this.update(cx, |this, cx| this.resync(cx)).ok();
            }
        })
        .detach();
    }

    /// A change made here was refused: show what the daemon has, the alerts
    /// from a fresh snapshot and the do-not-disturb setting again.
    fn resync(&mut self, cx: &mut Context<Self>) {
        self._feed.update(cx, |feed, cx| feed.resnapshot(cx));
        // Not a choice waiting to be sent: the daemon's answer stands.
        if !self.dnd_unsent {
            self.fetch_settings(cx);
        }
    }
}

/// How long ago `then` (Unix milliseconds) was, short: `now`, `4m`, `2h`,
/// `3d`.
pub fn age(then: i64, now: i64) -> String {
    let secs = (now - then).max(0) / 1000;
    match secs {
        0..60 => "now".to_owned(),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// Now, Unix milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
