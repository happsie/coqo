// SPDX-License-Identifier: Apache-2.0

//! `skeleton.mode = never` (issue #280): the session's bridge leaves
//! `propose_skeleton` and `await_skeleton` out of its tool list, so they
//! cost the agent no context. [`sync`] reads the session's mode
//! (`skeletons/mode`) before the agent's first `tools/list` and follows
//! `skeletons/modeChanged`; each change of the list reaches the agent as
//! `notifications/tools/list_changed`, as for any registry change.

use std::sync::Arc;

use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::skeletons::{GetMode, ModeChanged, SkeletonMode, SkeletonModeParams};
use coqo_protocol::{Client, ProtocolError, codes};
use futures_util::StreamExt as _;

use super::{AwaitSkeletonTool, ProposeSkeletonTool};
use crate::registry::{BoxFuture, Tool, ToolRegistry};

/// The tools `never` takes away.
const SKELETON_TOOLS: [&str; 2] = ["propose_skeleton", "await_skeleton"];

/// Offer the skeleton tools in `registry` under `mode`, or not.
pub fn apply(registry: &ToolRegistry, mode: SkeletonMode) {
    if mode == SkeletonMode::Never {
        let remove = SKELETON_TOOLS.map(String::from);
        registry.update(&remove, Vec::new());
        return;
    }
    let tools: [Arc<dyn Tool>; 2] = [Arc::new(ProposeSkeletonTool), Arc::new(AwaitSkeletonTool)];
    let missing: Vec<Arc<dyn Tool>> = tools
        .into_iter()
        .filter(|t| registry.get(&t.definition().name).is_none())
        .collect();
    if !missing.is_empty() {
        for error in registry.update(&[], missing) {
            tracing::warn!(error = %error, "cannot register a skeleton tool");
        }
    }
}

/// Whether the daemon has no `skeletons/mode` (an older build, or a test
/// daemon): the tools stay.
fn unsupported(e: &ProtocolError) -> bool {
    e.rpc().is_some_and(|e| e.code == codes::METHOD_NOT_FOUND)
}

async fn read(daemon: &Client, params: &SkeletonModeParams, registry: &ToolRegistry) {
    match daemon.request::<GetMode>(params.clone()).await {
        Ok(r) => apply(registry, r.mode),
        Err(e) => tracing::warn!(error = %e, "cannot read the skeleton mode"),
    }
}

/// Keep the skeleton tools in line with `session`'s mode until the
/// connection closes. Reads the mode once before it returns the follow-up
/// future, so the agent's first `tools/list` is right.
pub async fn sync(daemon: Client, session: &str, registry: ToolRegistry) -> BoxFuture<'static, ()> {
    let done: BoxFuture<'static, ()> = Box::pin(std::future::ready(()));
    let params = SkeletonModeParams {
        session: SessionId(session.to_owned()),
    };
    // Subscribe first, so no change between the read and the subscription
    // is missed.
    let changes = match daemon.subscribe::<ModeChanged>(params.clone(), None).await {
        Ok(changes) => changes,
        Err(e) if unsupported(&e) => return done,
        Err(e) => {
            tracing::warn!(error = %e, "cannot follow the skeleton mode");
            return done;
        }
    };
    read(&daemon, &params, &registry).await;
    Box::pin(async move {
        let mut changes = changes;
        while let Some(event) = changes.next().await {
            if event.is_err() {
                break;
            }
            read(&daemon, &params, &registry).await;
        }
    })
}
