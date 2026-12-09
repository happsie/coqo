// SPDX-License-Identifier: Apache-2.0

//! `walkthrough.mode`: when an agent publishes a walkthrough (ADR 0062,
//! issue #1152).
//!
//! The setting (`always`, `auto` or `never`, default `auto`) has a global
//! value in the user's `settings.toml` and a per-workspace override in
//! `.coqo/settings.toml`. Each chat can choose its own from the composer
//! (`sessions/setWalkthroughMode`), stored with the session so it survives
//! a restart. The mode in effect is the session's own, else the setting's.
//!
//! - `never`: the `coqod mcp` bridge reads the mode (`walkthroughs/mode`),
//!   follows `walkthroughs/modeChanged`, and leaves `publish_walkthrough`
//!   out of its tool list.
//! - `always`: when a turn ends with files changed since the session's last
//!   walkthrough, the session manager asks the agent for one, once per
//!   prompt of the user's (`coqo_agents`' `walkthrough_default` and the
//!   session's fold). Nothing is refused.
//! - `auto`: no enforcement; the guide the agent gets decides.
//!
//! **Access:** a session token may read the mode of its own session; setting
//! it takes the daemon token.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_agents::{SessionManager, WalkthroughDefault};
use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::walkthroughs::{
    GetMode, ModeChanged, WalkthroughMode, WalkthroughModeChanged, WalkthroughModeParams,
    WalkthroughModeResult,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog};
use futures_util::StreamExt as _;
use tokio_util::sync::CancellationToken;

use crate::settings::SettingsService;
use crate::settings::workbench::WALKTHROUGH_MODE;

/// Change events kept for slow subscribers.
const CHANGE_LOG: usize = 16;

/// The `walkthrough.mode` setting for `workspace` (`None`: the user's).
pub fn setting(settings: &SettingsService, workspace: Option<&str>) -> WalkthroughMode {
    settings
        .set_value(workspace, WALKTHROUGH_MODE)
        .as_ref()
        .and_then(|v| v.as_str())
        .and_then(WalkthroughMode::parse)
        .unwrap_or_default()
}

/// What the session manager reads the setting through.
pub fn default_source(settings: Arc<SettingsService>) -> WalkthroughDefault {
    Arc::new(move |workspace| setting(&settings, workspace))
}

/// The daemon's walkthrough-mode service.
#[derive(Debug)]
pub struct WalkthroughModes {
    sessions: SessionManager,
    changes: Arc<SeqLog<WalkthroughModeChanged>>,
}

impl WalkthroughModes {
    /// The service over `sessions`. Announces a change when a session's own
    /// mode changes (`sessions/setWalkthroughMode`) and whenever a settings
    /// file or the schema changes, until `shutdown`.
    pub fn new(
        sessions: SessionManager,
        settings: &SettingsService,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let svc = Arc::new(Self {
            sessions,
            changes: Arc::new(SeqLog::new(CHANGE_LOG)),
        });
        if let Ok(feed) = settings.follow() {
            let watcher = Arc::clone(&svc);
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                let mut events = feed.events;
                loop {
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        event = events.next() => {
                            if event.is_none() {
                                break;
                            }
                            watcher.changes.publish(WalkthroughModeChanged {});
                        }
                    }
                }
            });
        }
        if let Ok(feed) = svc.sessions.changes(None, None) {
            let watcher = Arc::clone(&svc);
            tokio::spawn(async move {
                let mut events = feed.events;
                let mut known: HashMap<SessionId, Option<WalkthroughMode>> = HashMap::new();
                loop {
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        event = events.next() => {
                            let Some(event) = event else { break };
                            let Ok(change) = event else { continue };
                            let info = change.event;
                            let was = known.insert(info.id.clone(), info.walkthrough_mode);
                            // A session first seen with its own choice may
                            // have a bridge that read the old one.
                            let changed = match was {
                                Some(was) => was != info.walkthrough_mode,
                                None => info.walkthrough_mode.is_some(),
                            };
                            if changed {
                                watcher.changes.publish(WalkthroughModeChanged {});
                            }
                        }
                    }
                }
            });
        }
        svc
    }

    fn mode(&self, p: &WalkthroughModeParams) -> Result<WalkthroughModeResult, ErrorObject> {
        Ok(WalkthroughModeResult {
            mode: self
                .sessions
                .walkthrough_mode(&p.session)
                .map_err(ErrorObject::from)?,
        })
    }

    fn follow(&self) -> Result<EventFeed<WalkthroughModeChanged>, ErrorObject> {
        self.changes.subscribe(None)
    }
}

/// Register `walkthroughs/mode` and `walkthroughs/modeChanged` on `router`.
/// (`sessions/setWalkthroughMode` is with the other `sessions/*` methods.)
pub fn register(router: Router, svc: Arc<WalkthroughModes>) -> Router {
    let get = Arc::clone(&svc);
    router
        .method_with::<GetMode, _, _>(
            Access::check(|scope, p: &WalkthroughModeParams| scope.require_session(&p.session.0)),
            move |_, p| std::future::ready(get.mode(&p)),
        )
        .topic_with::<ModeChanged, _, _>(
            Access::check(|scope, p: &WalkthroughModeParams| scope.require_session(&p.session.0)),
            move |_, _, _| std::future::ready(svc.follow()),
        )
}
