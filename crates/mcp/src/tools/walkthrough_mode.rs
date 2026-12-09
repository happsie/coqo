// SPDX-License-Identifier: Apache-2.0

//! `walkthrough.mode = never` (issue #1152): the session's bridge leaves
//! `publish_walkthrough` out of its tool list. [`sync`] reads the session's
//! mode (`walkthroughs/mode`) before the agent's first `tools/list` and
//! follows `walkthroughs/modeChanged`; each change of the list reaches the
//! agent as `notifications/tools/list_changed`, as for any registry change.

use std::sync::Arc;

use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::walkthroughs::{
    GetMode, ModeChanged, WalkthroughMode, WalkthroughModeParams,
};
use coqo_protocol::{Client, ProtocolError, codes};
use futures_util::StreamExt as _;

use super::PublishWalkthroughTool;
use crate::registry::{BoxFuture, Tool, ToolRegistry};

/// The tools `never` takes away.
const WALKTHROUGH_TOOLS: [&str; 1] = ["publish_walkthrough"];

/// Offer the walkthrough tools in `registry` under `mode`, or not.
pub fn apply(registry: &ToolRegistry, mode: WalkthroughMode) {
    if mode == WalkthroughMode::Never {
        let remove = WALKTHROUGH_TOOLS.map(String::from);
        registry.update(&remove, Vec::new());
        return;
    }
    let tools: [Arc<dyn Tool>; 1] = [Arc::new(PublishWalkthroughTool)];
    let missing: Vec<Arc<dyn Tool>> = tools
        .into_iter()
        .filter(|t| registry.get(&t.definition().name).is_none())
        .collect();
    if !missing.is_empty() {
        for error in registry.update(&[], missing) {
            tracing::warn!(error = %error, "cannot register a walkthrough tool");
        }
    }
}

/// Whether the daemon has no `walkthroughs/mode` (an older build, or a test
/// daemon): the tools stay.
fn unsupported(e: &ProtocolError) -> bool {
    e.rpc().is_some_and(|e| e.code == codes::METHOD_NOT_FOUND)
}

async fn read(daemon: &Client, params: &WalkthroughModeParams, registry: &ToolRegistry) {
    match daemon.request::<GetMode>(params.clone()).await {
        Ok(r) => apply(registry, r.mode),
        Err(e) => tracing::warn!(error = %e, "cannot read the walkthrough mode"),
    }
}

/// Keep the walkthrough tools in line with `session`'s mode until the
/// connection closes. Reads the mode once before it returns the follow-up
/// future, so the agent's first `tools/list` is right.
pub async fn sync(daemon: Client, session: &str, registry: ToolRegistry) -> BoxFuture<'static, ()> {
    let done: BoxFuture<'static, ()> = Box::pin(std::future::ready(()));
    let params = WalkthroughModeParams {
        session: SessionId(session.to_owned()),
    };
    // Subscribe first, so no change between the read and the subscription
    // is missed.
    let changes = match daemon.subscribe::<ModeChanged>(params.clone(), None).await {
        Ok(changes) => changes,
        Err(e) if unsupported(&e) => return done,
        Err(e) => {
            tracing::warn!(error = %e, "cannot follow the walkthrough mode");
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
