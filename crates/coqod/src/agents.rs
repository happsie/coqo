// SPDX-License-Identifier: Apache-2.0

//! Agent sessions (`coqo.agents@1`, PLAN §7.3): the `coqo-agents` session
//! manager, wired to the daemon's storage and busy guards.
//!
//! Sessions are daemon-owned: their turns run here whether or not a UI is
//! attached, each running turn holds a busy guard so the daemon does not
//! idle-exit mid-turn, and transcripts are persisted in `coqo.db`.

use std::any::Any;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use coqo_acp_host::AgentFs;
use coqo_agents::model::SessionId;
use coqo_agents::{KeepAlive, ManagerOptions, SessionManager, SessionStore};
use coqo_protocol::Router;

use crate::buffers::BufferService;
use crate::daemon::DaemonContext;
use crate::editor_mcp;
use crate::lifecycle::Activity;
use crate::provenance::Signals;

/// Busy guards for agent work.
#[derive(Debug, Clone)]
pub struct ActivityKeepAlive(pub Activity);

impl KeepAlive for ActivityKeepAlive {
    fn hold(&self, reason: String) -> Box<dyn Any + Send + Sync> {
        Box::new(self.0.busy(reason))
    }
}

/// ACP agents' file access through the daemon's replicated buffers (ADR
/// 0010): `fs/read_text_file` sees unsaved edits, `fs/write_text_file` into
/// an open buffer is a tracked `agent` change, and tool-call diffs mark the
/// disk write that follows as the session's. With [`provenance`], every
/// `fs/write_text_file` is recorded as the session's change of the file
/// (#286).
///
/// [`provenance`]: crate::provenance
#[derive(Debug, Clone)]
pub struct BufferFs {
    buffers: Arc<BufferService>,
    provenance: Option<Signals>,
}

impl BufferFs {
    /// File access through `buffers`.
    pub fn new(buffers: Arc<BufferService>) -> Self {
        Self {
            buffers,
            provenance: None,
        }
    }

    /// Also report the agents' writes to `signals`.
    #[must_use]
    pub fn with_provenance(mut self, signals: Signals) -> Self {
        self.provenance = Some(signals);
        self
    }
}

impl AgentFs for BufferFs {
    fn expect_write(
        &self,
        session: &SessionId,
        path: &Path,
        old_text: Option<String>,
        new_text: String,
    ) {
        self.buffers
            .expect_agent_write(&session.0, path, old_text, new_text);
    }

    fn open_text(&self, path: &Path) -> Option<String> {
        self.buffers.open_text(path)
    }

    fn replace_open(&self, session: &SessionId, path: &Path, text: &str) -> bool {
        self.buffers.agent_replace(&session.0, path, text).is_some()
    }

    fn wrote(&self, session: &SessionId, path: &Path) {
        if let Some(signals) = &self.provenance {
            signals.wrote(session, path);
        }
    }
}

/// What the session manager reads `agents.<id>.effort` through (#1147):
/// the value for the session's workspace, else the user's. Empty or not a
/// string: none.
pub fn effort_source(
    settings: Arc<crate::settings::SettingsService>,
) -> coqo_agents::EffortDefault {
    Arc::new(move |provider, workspace| {
        settings
            .set_value(workspace, &coqo_agents::effort_setting(provider))
            .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
            .filter(|v| !v.is_empty())
    })
}

/// Opens the session manager on the daemon's global database, reporting
/// what sessions do to `provenance`. Running turns are ended as interrupted
/// when the daemon shuts down (and, after a crash, when it next starts).
pub fn open(
    ctx: &DaemonContext,
    provenance: &Signals,
    skeleton_default: coqo_agents::SkeletonDefault,
    effort_default: coqo_agents::EffortDefault,
    walkthrough_default: coqo_agents::WalkthroughDefault,
) -> Result<SessionManager> {
    let path = ctx.data.global_db();
    let store = SessionStore::open(&path)
        .with_context(|| format!("cannot open agent sessions in {}", path.display()))?;
    // The providers the built-ins registered (`coqo_agents::register_provider`).
    let providers = Arc::clone(&ctx.registries.contributions);
    let options = ManagerOptions {
        keep_alive: Some(Arc::new(ActivityKeepAlive(ctx.activity.clone()))),
        // The `coqo-editor` MCP server (`coqod mcp`) in every session.
        mcp_servers: editor_mcp::source(ctx)?,
        // Who changed which file (#286).
        observer: Some(provenance.observer()),
        // `skeleton.mode`, for `always` (#280).
        skeleton_default: Some(skeleton_default),
        // `agents.<id>.effort`, for new chats (#1147).
        effort_default: Some(effort_default),
        // `walkthrough.mode`, for `always` (#1152).
        walkthrough_default: Some(walkthrough_default),
    };
    let manager = SessionManager::open(store, providers, options)?;
    editor_mcp::revoke_on_close(&manager, ctx.auth.clone(), ctx.shutdown.clone());
    editor_mcp::track_attachments(&manager, &ctx.auth, ctx.shutdown.clone());
    let on_shutdown = manager.clone();
    let shutdown = ctx.shutdown.clone();
    tokio::spawn(async move {
        shutdown.cancelled().await;
        on_shutdown.shutdown().await;
    });
    Ok(manager)
}

/// Registers `agents/*` and `sessions/*`.
pub fn register(router: Router, manager: SessionManager) -> Router {
    coqo_agents::rpc::register(router, manager)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::tests::test_registries;
    use coqo_agents::ProviderRegistry as _;
    use coqo_agents::testing::ScriptedProvider;

    #[test]
    fn providers_come_from_the_registries() {
        let dir = tempfile::tempdir().unwrap();
        let registries = test_registries(dir.path());
        crate::routes::tests::register_fake_agent(&registries, ScriptedProvider::new());
        let providers = Arc::clone(&registries.contributions);
        let listed = providers.providers();
        let fake = listed.iter().find(|p| p.id == "fake").expect("{listed:?}");
        assert!(fake.available);
        assert!(fake.capabilities.is_some_and(|c| c.resume));
        assert!(fake.status.is_none());
        // The built-in Claude provider reports its setup.
        let claude = listed
            .iter()
            .find(|p| p.id == coqo_agent_claude::PROVIDER_ID)
            .expect("{listed:?}");
        assert!(claude.status.is_some());
        assert!(providers.provider("fake").is_some());
        assert!(providers.provider("other").is_none());
    }

    #[test]
    fn keep_alive_holds_a_busy_guard() {
        let activity = Activity::new();
        let keep_alive = ActivityKeepAlive(activity.clone());
        let guard = keep_alive.hold("agent session s-1".into());
        assert_eq!(activity.snapshot().busy, ["agent session s-1"]);
        drop(guard);
        assert!(activity.snapshot().busy.is_empty());
    }
}
