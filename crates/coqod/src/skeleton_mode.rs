// SPDX-License-Identifier: Apache-2.0

//! `skeleton.mode`: when an agent proposes a skeleton (PLAN §7.11, issue
//! #280).
//!
//! The setting (`always`, `auto` or `never`, default `auto`) has a global
//! value in the user's `settings.toml` and a per-workspace override in
//! `.coqo/settings.toml`. Each chat can choose its own from the composer
//! (`sessions/setSkeletonMode`), stored with the session so it survives a
//! restart. The mode in effect is the session's own, else the setting's.
//!
//! - `never`: the `coqod mcp` bridge reads the mode (`skeletons/mode`),
//!   follows `skeletons/modeChanged`, and leaves `propose_skeleton` and
//!   `await_skeleton` out of its tool list, so they cost no context.
//! - `always`: the session manager starts ACP sessions in the agent's plan
//!   mode and refuses file edits with a plain deny until a skeleton is
//!   approved (`coqo_agents`' `skeleton_default` and the session's fold).
//!   It never answers the agent's plan-mode exit.
//! - `auto`: no enforcement; the guide the agent gets decides.
//!
//! **Access:** a session token may read the mode of its own session; setting
//! it takes the daemon token.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_agents::{SessionManager, SkeletonDefault};
use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::skeletons::{
    GetMode, ModeChanged, SkeletonMode, SkeletonModeChanged, SkeletonModeParams, SkeletonModeResult,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog};
use futures_util::StreamExt as _;
use tokio_util::sync::CancellationToken;

use crate::settings::SettingsService;
use crate::settings::workbench::SKELETON_MODE;

/// Change events kept for slow subscribers.
const CHANGE_LOG: usize = 16;

/// The `skeleton.mode` setting for `workspace` (`None`: the user's).
pub fn setting(settings: &SettingsService, workspace: Option<&str>) -> SkeletonMode {
    settings
        .set_value(workspace, SKELETON_MODE)
        .as_ref()
        .and_then(|v| v.as_str())
        .and_then(SkeletonMode::parse)
        .unwrap_or_default()
}

/// What the session manager reads the setting through.
pub fn default_source(settings: Arc<SettingsService>) -> SkeletonDefault {
    Arc::new(move |workspace| setting(&settings, workspace))
}

/// The daemon's skeleton-mode service.
#[derive(Debug)]
pub struct SkeletonModes {
    sessions: SessionManager,
    changes: Arc<SeqLog<SkeletonModeChanged>>,
}

impl SkeletonModes {
    /// The service over `sessions`. Announces a change when a session's own
    /// mode changes (`sessions/setSkeletonMode`) and whenever a settings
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
                            watcher.changes.publish(SkeletonModeChanged {});
                        }
                    }
                }
            });
        }
        if let Ok(feed) = svc.sessions.changes(None, None) {
            let watcher = Arc::clone(&svc);
            tokio::spawn(async move {
                let mut events = feed.events;
                let mut known: HashMap<SessionId, Option<SkeletonMode>> = HashMap::new();
                loop {
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        event = events.next() => {
                            let Some(event) = event else { break };
                            let Ok(change) = event else { continue };
                            let info = change.event;
                            let was = known.insert(info.id.clone(), info.skeleton_mode);
                            // A session first seen with its own choice may
                            // have a bridge that read the old one.
                            let changed = match was {
                                Some(was) => was != info.skeleton_mode,
                                None => info.skeleton_mode.is_some(),
                            };
                            if changed {
                                watcher.changes.publish(SkeletonModeChanged {});
                            }
                        }
                    }
                }
            });
        }
        svc
    }

    fn mode(&self, p: &SkeletonModeParams) -> Result<SkeletonModeResult, ErrorObject> {
        Ok(SkeletonModeResult {
            mode: self
                .sessions
                .skeleton_mode(&p.session)
                .map_err(ErrorObject::from)?,
        })
    }

    fn follow(&self) -> Result<EventFeed<SkeletonModeChanged>, ErrorObject> {
        self.changes.subscribe(None)
    }
}

/// Register `skeletons/mode` and `skeletons/modeChanged` on `router`.
/// (`sessions/setSkeletonMode` is with the other `sessions/*` methods.)
pub fn register(router: Router, svc: Arc<SkeletonModes>) -> Router {
    let get = Arc::clone(&svc);
    router
        .method_with::<GetMode, _, _>(
            Access::check(|scope, p: &SkeletonModeParams| scope.require_session(&p.session.0)),
            move |_, p| std::future::ready(get.mode(&p)),
        )
        .topic_with::<ModeChanged, _, _>(
            Access::check(|scope, p: &SkeletonModeParams| scope.require_session(&p.session.0)),
            move |_, _, _| std::future::ready(svc.follow()),
        )
}
