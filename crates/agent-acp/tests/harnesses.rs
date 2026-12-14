// SPDX-License-Identifier: Apache-2.0

//! The harness providers end to end, with a stand-in: a shell script named
//! like the harness (`opencode`) that runs the scripted ACP agent
//! (`coqo-fake-harness-acp`) as a plain ACP agent. No network, no real
//! harness.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coqo_agent_acp::{Harness, HarnessOptions, HarnessProvider, catalogue, provider_info};
use coqo_agents::model::*;
use coqo_agents::{
    AgentError, AgentProvider as _, ManagerOptions, McpServer, ProviderError, SessionManager,
    SessionStore, StaticProviders,
};
use futures_util::StreamExt;
use serde_json::Value;

const TIMEOUT: Duration = Duration::from_secs(20);
const FAKE: &str = env!("CARGO_BIN_EXE_coqo-fake-harness-acp");

/// Writes an executable script through a child process, so this process
/// never holds it open for writing: a test that forks meanwhile would
/// inherit the descriptor, and running the script would fail with ETXTBSY.
fn script(path: &Path, body: &str) {
    use std::io::Write as _;
    let mut sh = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

struct Env {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    bin: PathBuf,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let (root, bin) = (base.join("ws"), base.join("bin"));
        for d in [&root, &bin] {
            std::fs::create_dir_all(d).unwrap();
        }
        Self {
            _dir: dir,
            base,
            root,
            bin,
        }
    }

    /// Installs `name` on the fake `PATH`: the fake agent, plain ACP, with
    /// `FAKE_ACP_*` switches turned on by marker files in the base dir.
    fn install(&self, name: &str) {
        let base = self.base.display();
        script(
            &self.bin.join(name),
            &format!(
                "#!/bin/sh\n\
                 export FAKE_ACP_LOG='{base}/agent.log'\n\
                 export FAKE_ACP_PLAIN=1\n\
                 if [ -f '{base}/signed-out' ]; then export FAKE_ACP_SIGNED_OUT=1; fi\n\
                 if [ -f '{base}/minimal' ]; then export FAKE_ACP_MINIMAL=1; fi\n\
                 exec '{FAKE}' \"$@\"\n"
            ),
        );
    }

    fn provider(&self, harness: Harness) -> HarnessProvider {
        let mut options = HarnessOptions {
            path: Some(std::env::join_paths([self.bin.as_path()]).unwrap()),
            ..HarnessOptions::default()
        };
        options.acp.start_timeout = TIMEOUT;
        options.acp.request_timeout = TIMEOUT;
        HarnessProvider::new(harness, options)
    }

    fn manager(&self, harness: &Harness) -> SessionManager {
        let provider = self.provider(harness.clone());
        let providers = StaticProviders::new().with(provider_info(harness), Arc::new(provider));
        let store = SessionStore::open(&self.base.join("coqo.db")).unwrap();
        let options = ManagerOptions {
            mcp_servers: Some(Arc::new(|_: &SessionInfo| {
                vec![McpServer {
                    name: "coqo-editor".into(),
                    command: "/usr/bin/coqod".into(),
                    args: vec!["mcp".into()],
                    env: Vec::new(),
                }]
            })),
            ..ManagerOptions::default()
        };
        SessionManager::open(store, Arc::new(providers), options).unwrap()
    }

    fn params(&self, provider: &str) -> CreateSessionParams {
        CreateSessionParams {
            provider: provider.into(),
            cwd: self.root.display().to_string(),
            workspace: Some("ws-1".into()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        }
    }

    fn logged(&self, event: &str) -> Vec<Value> {
        std::fs::read_to_string(self.base.join("agent.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v["event"] == event)
            .map(|v| v["data"].clone())
            .collect()
    }
}

fn opencode() -> Harness {
    catalogue()
        .into_iter()
        .find(|h| h.id == "opencode-acp")
        .unwrap()
}

fn info(manager: &SessionManager, id: &str) -> ProviderInfo {
    manager
        .providers()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap()
}

async fn until(
    manager: &SessionManager,
    id: &SessionId,
    since: u64,
    done: impl Fn(&SessionUpdate) -> bool,
) -> Vec<SessionUpdate> {
    let mut feed = manager.updates(id, Some(since)).unwrap().events;
    let mut out = Vec::new();
    tokio::time::timeout(TIMEOUT, async {
        while let Some(item) = feed.next().await {
            let event = item.unwrap().event;
            let stop = done(&event);
            out.push(event);
            if stop {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out; got {out:?}"));
    out
}

fn turn_ended(u: &SessionUpdate) -> bool {
    matches!(u, SessionUpdate::TurnEnded { .. })
}

fn said(updates: &[SessionUpdate]) -> String {
    updates
        .iter()
        .filter_map(|u| match u {
            SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
            } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_runs_as_the_users_own_cli_with_coqos_tools() {
    let env = Env::new();
    let harness = opencode();
    let manager = env.manager(&harness);

    // Not installed: listed, not available, with what to install. Coqo
    // installs nothing.
    let listed = info(&manager, "opencode-acp");
    assert_eq!(listed.name, "OpenCode");
    assert!(!listed.available);
    let status = listed.status.unwrap();
    assert!(status.actions.is_empty() && status.sign_in.is_none());
    assert!(status.message.unwrap().contains("npm i -g opencode-ai"));
    let err = manager
        .create(env.params("opencode-acp"))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AgentError::Provider(ProviderError::Failed(m)) if m.contains("isn't installed")),
        "{err:?}"
    );

    // The user installs it.
    env.install("opencode");
    let listed = info(&manager, "opencode-acp");
    assert!(listed.available, "{listed:?}");
    assert_eq!(listed.roles.plan_mode.as_deref(), Some("plan"));

    let session = manager.create(env.params("opencode-acp")).await.unwrap();
    let snap = manager.snapshot(&session.id).unwrap();
    manager
        .prompt(&session.id, vec![ContentBlock::text("say pong")])
        .await
        .unwrap();
    let updates = until(&manager, &session.id, snap.head, turn_ended).await;
    assert_eq!(said(&updates), "pong");

    // Its own executable with `acp`, nothing set in its environment; the
    // `coqo-editor` MCP server in `session/new`; never `authenticate`.
    let starts = env.logged("start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(starts[0]["args"], serde_json::json!(["acp"]));
    let new = &env.logged("session/new")[0];
    assert_eq!(new["cwd"], env.root.display().to_string());
    assert_eq!(new["mcpServers"][0]["name"], "coqo-editor");
    assert!(env.logged("authenticate").is_empty());
    manager.close(&session.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_out_harness_offers_its_own_login_in_a_terminal() {
    let env = Env::new();
    env.install("opencode");
    std::fs::write(env.base.join("signed-out"), "").unwrap();
    let manager = env.manager(&opencode());

    let err = manager
        .create(env.params("opencode-acp"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, AgentError::Provider(ProviderError::AuthRequired(_))),
        "{err:?}"
    );
    let listed = info(&manager, "opencode-acp");
    assert!(listed.available);
    let sign_in = listed.status.unwrap().sign_in.unwrap();
    assert_eq!(sign_in.label, "Open `opencode auth login` in a terminal");
    assert_eq!(
        sign_in.run,
        ProviderActionRun::Terminal {
            program: env.bin.join("opencode").display().to_string(),
            args: vec!["auth".into(), "login".into()],
        }
    );
    // Coqo never signs in for the user.
    assert!(env.logged("authenticate").is_empty());
}

/// A harness with only what ACP requires: no modes, images, system prompt,
/// `session/load` or `session/resume`. Chats work; what it lacks is
/// reported, and a chat it can't take back says so instead of hanging.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_minimal_harness_degrades_and_says_so() {
    let env = Env::new();
    env.install("my-agent");
    std::fs::write(env.base.join("minimal"), "").unwrap();
    let harness = Harness::custom("Mine", "my-agent", "--acp");
    let provider = env.provider(harness.clone());
    // Before it runs, the provider can only claim what ACP agents may do.
    assert!(provider.capabilities().resume);

    let id = {
        let manager = env.manager(&harness);
        let session = manager.create(env.params("custom-acp")).await.unwrap();
        let snap = manager.snapshot(&session.id).unwrap();
        assert!(snap.modes.is_none(), "{:?}", snap.modes);
        manager
            .prompt(&session.id, vec![ContentBlock::text("say hi")])
            .await
            .unwrap();
        let updates = until(&manager, &session.id, snap.head, turn_ended).await;
        assert_eq!(said(&updates), "hi");
        assert_eq!(env.logged("start")[0]["args"], serde_json::json!(["--acp"]));
        // No system prompt for an agent that doesn't take one.
        assert!(env.logged("session/new")[0].get("systemPrompt").is_none());
        // Once it runs, it reports no images and no resume.
        let caps = info(&manager, "custom-acp").capabilities.unwrap();
        assert!(!caps.images && !caps.resume, "{caps:?}");
        manager.shutdown().await;
        session.id
    };

    // After a restart the chat can't come back: the prompt fails with a
    // reason, within the timeout.
    let manager = env.manager(&harness);
    let result = tokio::time::timeout(
        TIMEOUT,
        manager.prompt(&id, vec![ContentBlock::text("say again")]),
    )
    .await
    .expect("no hang");
    let err = result.expect_err("the chat can't come back");
    assert!(err.to_string().contains("can't resume"), "{err}");
    assert!(env.logged("session/load").is_empty());
    assert!(env.logged("session/resume").is_empty());
    manager.shutdown().await;
}

/// Against the real harness named by `COQO_REAL_HARNESS` (a catalogue id,
/// such as `opencode-acp`), found on this machine's `PATH`: `initialize`
/// and `session/new` through the ACP host, with no prompt (no model runs)
/// and no sign-in. Not run in CI:
///
/// ```sh
/// COQO_REAL_HARNESS=opencode-acp cargo test -p coqo-agent-acp --test harnesses -- --ignored
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a real harness CLI installed"]
async fn a_real_harness_starts_a_session() {
    let Ok(id) = std::env::var("COQO_REAL_HARNESS") else {
        eprintln!("COQO_REAL_HARNESS is not set; nothing to do");
        return;
    };
    let harness = catalogue()
        .into_iter()
        .find(|h| h.id == id)
        .expect("a catalogue id");
    let dir = tempfile::tempdir().unwrap();
    let mut options = HarnessOptions::default();
    options.acp.start_timeout = Duration::from_secs(60);
    options.acp.request_timeout = Duration::from_secs(60);
    let provider = HarnessProvider::new(harness.clone(), options);
    assert!(provider.detect().is_some(), "{id} isn't on PATH");
    let providers = StaticProviders::new().with(provider_info(&harness), Arc::new(provider));
    let store = SessionStore::open(&dir.path().join("coqo.db")).unwrap();
    let manager =
        SessionManager::open(store, Arc::new(providers), ManagerOptions::default()).unwrap();
    let session = manager
        .create(CreateSessionParams {
            provider: id.clone(),
            cwd: dir.path().display().to_string(),
            workspace: Some("real".into()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap_or_else(|e| panic!("{id}: {e}"));
    let snap = manager.snapshot(&session.id).unwrap();
    eprintln!(
        "{id}: modes {:?}; config options {:?}",
        snap.modes.as_ref().map(|m| m
            .available_modes
            .iter()
            .map(|a| a.id.clone())
            .collect::<Vec<_>>()),
        snap.config_options
            .iter()
            .map(|o| o.id.clone())
            .collect::<Vec<_>>()
    );
    eprintln!("{id}: capabilities {:?}", info(&manager, &id).capabilities);
    manager.close(&session.id).await.unwrap();
}
