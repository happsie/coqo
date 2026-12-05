// SPDX-License-Identifier: Apache-2.0

//! What the settings pages that show a list from the daemon share (the
//! Code hosts and Language servers pages, and [`super::SettingsSync`]):
//! fetch the list while the daemon is connected, fetch it again on each
//! change event, and start both over when the daemon reconnects. A failed
//! fetch is the page's error; a good one clears it.

use std::future::Future;

use coqo_protocol::Topic;
use coqo_ui::gpui::{App, Context, Entity, Subscription, Task};

use crate::daemon::{Daemon, DaemonError, DaemonEvent};

/// The app's daemon, if it is connected.
pub fn connected(cx: &App) -> Option<Entity<Daemon>> {
    Daemon::global(cx).filter(|d| d.read(cx).is_connected())
}

/// Call `reconnected` each time the daemon connects again. `None` without a
/// daemon. Keep the subscription with the view.
pub fn on_reconnect<V: 'static>(
    reconnected: impl Fn(&mut V, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> Option<Subscription> {
    let daemon = Daemon::global(cx)?;
    Some(cx.subscribe(&daemon, move |this: &mut V, _, event, cx| {
        if *event == DaemonEvent::Connected {
            reconnected(this, cx);
        }
    }))
}

/// Subscribe to `T` and call `changed` for each event, until the stream
/// ends or fails or the view is gone. `None` while the daemon isn't
/// connected. Keep the task with the view.
pub fn follow<V: 'static, T: Topic>(
    params: T::Params,
    changed: impl Fn(&mut V, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> Option<Task<()>> {
    let subscribe = connected(cx)?.read(cx).subscribe::<T>(params);
    Some(cx.spawn(async move |this, cx| {
        let Ok(mut events) = subscribe.await else {
            return;
        };
        while let Some(Ok(_)) = events.next().await {
            if this.update(cx, |this, cx| changed(this, cx)).is_err() {
                break;
            }
        }
    }))
}

/// A list a settings page shows from the daemon, the page-wide error, and
/// the tasks that keep the list current. See the module docs.
pub struct DaemonList<T> {
    /// What is listed, for the error ("the code hosts").
    what: &'static str,
    /// The list as last fetched; `None` until the first fetch answers.
    pub value: Option<T>,
    /// Why the page couldn't do something: the last fetch, or an action.
    pub error: Option<String>,
    _fetch: Option<Task<()>>,
    _follow: Option<Task<()>>,
}

impl<T: 'static> DaemonList<T> {
    /// An empty list of `what` (for the error message).
    pub fn new(what: &'static str) -> Self {
        Self {
            what,
            value: None,
            error: None,
            _fetch: None,
            _follow: None,
        }
    }

    /// Whether the first fetch hasn't answered yet.
    pub fn loading(&self) -> bool {
        self.value.is_none()
    }

    /// Send `request` to the connected daemon (nothing while it isn't) and
    /// keep its answer in the list that `this` finds in its view. A newer
    /// fetch drops an older one.
    pub fn fetch<V: 'static, F>(
        &mut self,
        request: impl FnOnce(&Daemon) -> F,
        this: fn(&mut V) -> &mut Self,
        cx: &mut Context<V>,
    ) where
        F: Future<Output = Result<T, DaemonError>> + 'static,
    {
        let Some(daemon) = connected(cx) else {
            return;
        };
        let request = request(daemon.read(cx));
        self._fetch = Some(cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                let list = this(view);
                match result {
                    Ok(value) => {
                        list.value = Some(value);
                        list.error = None;
                    }
                    Err(e) => list.error = Some(format!("Couldn't list {}: {e}", list.what)),
                }
                cx.notify();
            });
        }));
    }

    /// Follow `T`'s change events: each calls `changed` (a fetch). See
    /// [`follow`].
    pub fn follow<V: 'static, E: Topic>(
        &mut self,
        params: E::Params,
        changed: impl Fn(&mut V, &mut Context<V>) + 'static,
        cx: &mut Context<V>,
    ) {
        if let Some(task) = follow::<V, E>(params, changed, cx) {
            self._follow = Some(task);
        }
    }
}
