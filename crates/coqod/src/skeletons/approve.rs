// SPDX-License-Identifier: Apache-2.0

//! What approving a skeleton does before the agent hears of it (ADR 0035
//! Decision 3, ADR 0064 §6): the [`Approver`], the resolve hook the daemon
//! registers on the skeleton service. It switches the session out of the
//! provider's read-only mode with `session/set_mode`, while the agent's
//! tool call is still open: to the mode the user chose, else the mode it
//! was proposed in, else (proposed in `plan`, or in no known mode)
//! `acceptEdits`, and fills in the outcome's `mode`.
//!
//! **Nothing is written** (ADR 0064): the approved record is the agent's
//! instructions, and the agent writes all of the code. Sending back and
//! abandoning do nothing here.

use coqo_agents::SessionManager;
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::skeletons::{
    APPROVED_MODE, PLAN_MODE, Skeleton, SkeletonOutcome, SkeletonVerdict,
};
use futures_util::future::BoxFuture;
use std::sync::Arc;

use super::ResolveHook;

/// Switches an approved skeleton's session out of the read-only mode. See
/// the module docs.
pub struct Approver {
    sessions: Option<SessionManager>,
}

impl std::fmt::Debug for Approver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Approver").finish_non_exhaustive()
    }
}

impl Approver {
    /// The hook over the daemon's sessions.
    pub fn new(sessions: Option<SessionManager>) -> Arc<Self> {
        Arc::new(Self { sessions })
    }

    /// The mode to switch `s`'s session to, from the one it is in:
    /// `None` to leave it.
    fn mode_switch(
        &self,
        s: &Skeleton,
        requested: Option<String>,
    ) -> Result<Option<(String, String)>, ErrorObject> {
        let Some(sessions) = &self.sessions else {
            return Ok(None);
        };
        let session = &s.created_by.session;
        let snap = match sessions.snapshot(session) {
            Ok(snap) if !snap.info.closed => snap,
            _ => return Ok(None),
        };
        let Some(modes) = snap.modes else {
            return match requested {
                Some(m) => Err(ErrorObject::invalid_params(format!(
                    "session {session} has no modes, so it cannot go on in `{m}`"
                ))),
                None => Ok(None),
            };
        };
        let has = |m: &str| modes.available_modes.iter().any(|x| x.id == m);
        let target = match requested {
            Some(m) if has(&m) => m,
            Some(m) => {
                let ids: Vec<&str> = modes
                    .available_modes
                    .iter()
                    .map(|x| x.id.as_str())
                    .collect();
                return Err(ErrorObject::invalid_params(format!(
                    "session {session} has no mode `{m}` (its modes: {})",
                    ids.join(", ")
                )));
            }
            None => match s.session_mode.as_deref() {
                Some(m) if m != PLAN_MODE && has(m) => m.to_owned(),
                _ if has(APPROVED_MODE) => APPROVED_MODE.to_owned(),
                // Nowhere to go that edits: leave it.
                _ => return Ok(None),
            },
        };
        if target == modes.current_mode_id {
            return Ok(None);
        }
        Ok(Some((modes.current_mode_id, target)))
    }

    async fn set_mode(&self, s: &Skeleton, mode: &str) -> Result<(), ErrorObject> {
        let Some(sessions) = &self.sessions else {
            return Ok(());
        };
        sessions
            .set_mode(&s.created_by.session, mode.to_owned())
            .await
            .map_err(|e| e.to_error())
    }

    async fn approve(
        &self,
        s: &Skeleton,
        outcome: &mut SkeletonOutcome,
    ) -> Result<(), ErrorObject> {
        let switch = self.mode_switch(s, outcome.mode.take())?;
        if let Some((from, to)) = &switch {
            self.set_mode(s, to).await.map_err(|e| {
                ErrorObject::new(
                    e.code,
                    format!(
                        "cannot switch the session from `{from}` to `{to}`, so the skeleton is still under review: {}",
                        e.message
                    ),
                )
            })?;
            tracing::debug!(skeleton = %s.id, %from, %to, "skeleton approved: session mode switched");
        }
        outcome.mode = switch.map(|(_, to)| to);
        Ok(())
    }
}

impl ResolveHook for Approver {
    fn before_resolve<'a>(
        &'a self,
        skeleton: &'a Skeleton,
        outcome: &'a mut SkeletonOutcome,
    ) -> BoxFuture<'a, Result<(), ErrorObject>> {
        Box::pin(async move {
            if outcome.verdict != SkeletonVerdict::Approved {
                return Ok(());
            }
            self.approve(skeleton, outcome).await
        })
    }
}
