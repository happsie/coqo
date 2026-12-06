// SPDX-License-Identifier: Apache-2.0

//! The Codex provider end to end, with stand-ins: shell scripts for
//! `codex`, `node` and `npm`, and the scripted ACP agent
//! (`coqo-fake-codex-acp`) as the adapter that "npm" installs. No network,
//! no real Codex.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coqo_agent_codex::{
    ADAPTER_VERSION, CodexOptions, CodexProvider, INSTALL_ACTION, PROVIDER_ID, provider_info,
};
use coqo_agents::model::*;
use coqo_agents::{
    AgentError, ManagerOptions, ProviderError, SessionManager, SessionStore, StaticProviders,
};
use futures_util::StreamExt;
use serde_json::Value;

const TIMEOUT: Duration = Duration::from_secs(20);
const FAKE: &str = env!("CARGO_BIN_EXE_coqo-fake-codex-acp");
/// Set in the re-run of this test binary that has the adapter's switches in
/// its environment.
const INNER: &str = "COQO_CODEX_TEST_INNER";

struct Env {
    dir: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
    codex_real: PathBuf,
    data: PathBuf,
}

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

impl Env {
    /// `codex` (a symlink into `lib/`), `node` and `npm` in `bin/`.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let (root, bin, lib, data) = (
            base.join("ws"),
            base.join("bin"),
            base.join("lib"),
            base.join("data"),
        );
        for d in [&root, &bin, &lib, &data] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Never run: the adapter (here the fake agent) would start it.
        let codex_real = lib.join("codex-0.174.0");
        script(
            &codex_real,
            &format!(
                "#!/bin/sh\necho \"$@\" >> '{}/codex.log'\nexit 0\n",
                base.display()
            ),
        );
        std::os::unix::fs::symlink(&codex_real, bin.join("codex")).unwrap();
        let log = base.join("agent.log");
        // `node --version`, or run the adapter script (the fake agent) with
        // the fake agent's switches.
        script(
            &bin.join("node"),
            &format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = --version ]; then echo v24.1.0; exit 0; fi\n\
                 export FAKE_ACP_LOG='{log}'\n\
                 if [ -f '{base}/signed-out' ]; then export FAKE_ACP_SIGNED_OUT=1; fi\n\
                 exec \"$@\"\n",
                log = log.display(),
                base = base.display(),
            ),
        );
        // `npm install --prefix <dir> … <pkg>@<ver>`: logs its arguments and
        // "installs" the fake agent as the adapter.
        script(
            &bin.join("npm"),
            &format!(
                "#!/bin/sh\n\
                 echo \"$@\" >> '{base}/npm.log'\n\
                 prefix=$3\n\
                 pkg=\"$prefix/node_modules/@agentclientprotocol/codex-acp\"\n\
                 mkdir -p \"$pkg\" \"$prefix/node_modules/.bin\"\n\
                 echo '{{\"version\":\"{ADAPTER_VERSION}\"}}' > \"$pkg/package.json\"\n\
                 ln -sf '{FAKE}' \"$prefix/node_modules/.bin/codex-acp\"\n",
                base = base.display(),
            ),
        );
        Self {
            dir,
            root,
            bin,
            codex_real,
            data,
        }
    }

    fn base(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    fn manager(&self) -> SessionManager {
        self.manager_with(|_| {})
    }

    fn manager_with(&self, change: impl FnOnce(&mut CodexOptions)) -> SessionManager {
        let mut options = CodexOptions::new(&self.data);
        // The stand-ins first; the system's for the scripts' own tools.
        let path = std::env::join_paths([self.bin.as_path(), "/usr/bin".as_ref(), "/bin".as_ref()]);
        options.path = Some(path.unwrap());
        options.acp.start_timeout = TIMEOUT;
        options.acp.request_timeout = TIMEOUT;
        change(&mut options);
        let provider = CodexProvider::new(options);
        let providers = StaticProviders::new().with(provider_info(), Arc::new(provider));
        let store = SessionStore::open(&self.base().join("coqo.db")).unwrap();
        SessionManager::open(store, Arc::new(providers), ManagerOptions::default()).unwrap()
    }

    fn params(&self) -> CreateSessionParams {
        CreateSessionParams {
            provider: PROVIDER_ID.into(),
            cwd: self.root.display().to_string(),
            workspace: Some("ws-1".into()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        }
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.base().join(name)).unwrap_or_default()
    }

    /// The fake agent's log entries of `event` (a request's params).
    fn logged(&self, event: &str) -> Vec<Value> {
        self.read("agent.log")
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v["event"] == event)
            .map(|v| v["data"].clone())
            .collect()
    }
}

fn codex(manager: &SessionManager) -> ProviderInfo {
    manager
        .providers()
        .into_iter()
        .find(|p| p.id == PROVIDER_ID)
        .unwrap()
}

/// The session's updates from seq `since` until one matches `done`.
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

async fn prompt(manager: &SessionManager, id: &SessionId, text: &str) {
    manager
        .prompt(id, vec![ContentBlock::text(text)])
        .await
        .unwrap();
}

/// Re-runs `test` in a child test process whose environment has the
/// adapter's switches, as when coqod starts from a shell that has them.
fn with_adapter_switches(test: &str) -> bool {
    if std::env::var_os(INNER).is_some() {
        return false;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(INNER, "1")
        .env("DEFAULT_AUTH_REQUEST", r#"{"methodId":"chat-gpt"}"#)
        .env("CODEX_PATH", "/somewhere/else/codex")
        .env("CODEX_CONFIG", r#"{"model":"other"}"#)
        .env("CODEX_HOME", "/home/u/.codex-work")
        .status()
        .unwrap();
    assert!(status.success(), "{test} failed with the switches set");
    true
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_on_request_then_chat_with_the_users_codex() {
    if with_adapter_switches("install_on_request_then_chat_with_the_users_codex") {
        return;
    }
    let env = Env::new();
    let manager = env.manager();

    // Not installed: not available, with the install button and a sign-in
    // terminal. Nothing is installed until asked.
    let info = codex(&manager);
    assert_eq!(info.name, "Codex");
    assert!(!info.available);
    let status = info.status.expect("a status");
    assert!(!status.ready);
    assert_eq!(status.actions[0].id, INSTALL_ACTION);
    assert_eq!(
        status.sign_in.unwrap().run,
        ProviderActionRun::Terminal {
            program: env.bin.join("codex").display().to_string(),
            args: vec!["login".into()]
        }
    );
    let err = manager.create(env.params()).await.unwrap_err();
    assert!(
        matches!(&err, AgentError::Provider(ProviderError::Failed(m)) if m.contains("adapter")),
        "{err:?}"
    );
    assert_eq!(env.read("npm.log"), "");

    // The user asks: npm installs the pinned adapter without optional deps
    // (the adapter's own Codex binaries).
    let info = manager
        .run_action(PROVIDER_ID, INSTALL_ACTION.into())
        .await
        .unwrap();
    assert!(info.available, "{info:?}");
    assert!(info.status.unwrap().ready);
    assert_eq!(info.roles.asking_mode.as_deref(), Some("read-only"));
    let npm = env.read("npm.log");
    assert!(npm.contains(&format!(
        "install --prefix {}",
        env.data.join("codex-acp").display()
    )));
    assert!(npm.contains("--omit=optional"), "{npm}");
    assert!(npm.contains(&format!("@agentclientprotocol/codex-acp@{ADAPTER_VERSION}")));

    let session = manager.create(env.params()).await.unwrap();
    let snap = manager.snapshot(&session.id).unwrap();
    assert!(snap.modes.is_some());
    prompt(&manager, &session.id, "say pong").await;
    let updates = until(&manager, &session.id, snap.head, turn_ended).await;
    assert_eq!(said(&updates), "pong");

    // The adapter got the user's codex, resolved, and none of the switches
    // the daemon's environment had: above all no login of the adapter's own.
    let starts = env.logged("start");
    assert_eq!(starts.len(), 1, "{starts:?}");
    let start = &starts[0];
    assert_eq!(start["args"], serde_json::json!([]));
    let vars = &start["env"];
    assert_eq!(vars["CODEX_PATH"], env.codex_real.display().to_string());
    for switch in ["DEFAULT_AUTH_REQUEST", "CODEX_CONFIG"] {
        assert!(vars.get(switch).is_none(), "{switch} leaked: {vars}");
    }
    assert_eq!(
        vars["CODEX_HOME"], "/home/u/.codex-work",
        "the user's own Codex configuration is kept"
    );
    // Coqo never ran `codex` itself, and never asked the adapter to sign in.
    assert_eq!(env.read("codex.log"), "");
    assert!(env.logged("authenticate").is_empty());

    // Installing again is a no-op.
    manager
        .run_action(PROVIDER_ID, INSTALL_ACTION.into())
        .await
        .unwrap();
    assert_eq!(env.read("npm.log").lines().count(), 1);
    manager.close(&session.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_out_codex_asks_for_a_login_in_its_own_terminal() {
    let env = Env::new();
    std::fs::write(env.base().join("signed-out"), "").unwrap();
    let manager = env.manager();
    manager
        .run_action(PROVIDER_ID, INSTALL_ACTION.into())
        .await
        .unwrap();

    let err = manager.create(env.params()).await.unwrap_err();
    assert!(
        matches!(err, AgentError::Provider(ProviderError::AuthRequired(_))),
        "{err:?}"
    );
    // Set up, so the provider stays available: the way out is the sign-in
    // action, Codex's own login command in a terminal.
    let info = codex(&manager);
    assert!(info.available);
    let sign_in = info.status.unwrap().sign_in.unwrap();
    assert_eq!(sign_in.label, "Open `codex login` in a terminal");
    assert!(env.logged("authenticate").is_empty());
    assert_eq!(env.read("codex.log"), "");

    let err = manager
        .run_action(PROVIDER_ID, "nope".into())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        AgentError::Provider(ProviderError::Unsupported(_))
    ));
}

/// The `codex.command` setting names the user's Codex when it is not on
/// the daemon's `PATH`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_command_setting_is_the_codex_the_adapter_runs() {
    let env = Env::new();
    std::fs::remove_file(env.bin.join("codex")).unwrap();
    let missing = env.manager();
    let status = codex(&missing).status.unwrap();
    assert!(status.sign_in.is_none() && status.actions.is_empty());
    assert!(status.message.unwrap().contains("`codex` wasn't found"));

    let command = env.codex_real.clone();
    let manager = env.manager_with(|o| o.command = Some(command));
    manager
        .run_action(PROVIDER_ID, INSTALL_ACTION.into())
        .await
        .unwrap();
    let session = manager.create(env.params()).await.unwrap();
    assert_eq!(
        env.logged("start")[0]["env"]["CODEX_PATH"],
        env.codex_real.display().to_string()
    );
    manager.close(&session.id).await.unwrap();
}

/// A file edit asks first and shows its diff, and the session comes back in
/// a new adapter process after the daemon restarts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_asks_first_and_the_session_resumes_in_a_new_process() {
    let env = Env::new();
    let id = {
        let manager = env.manager();
        manager
            .run_action(PROVIDER_ID, INSTALL_ACTION.into())
            .await
            .unwrap();
        let session = manager.create(env.params()).await.unwrap();
        let id = session.id;
        let since = manager.snapshot(&id).unwrap().head;
        let file = env.root.join("notes.txt");
        prompt(&manager, &id, &format!("edit {} hello", file.display())).await;
        let updates = until(&manager, &id, since, |u| {
            matches!(u, SessionUpdate::PermissionRequested(_))
        })
        .await;
        // The diff is in the tool call before anything is written.
        let diff = updates.iter().find_map(|u| match u {
            SessionUpdate::ToolCall(call) => call.content.iter().find_map(|c| match c {
                ToolCallContent::Diff { path, new_text, .. } => {
                    Some((path.clone(), new_text.clone()))
                }
                _ => None,
            }),
            _ => None,
        });
        assert_eq!(diff, Some((file.display().to_string(), "hello".into())));
        assert!(!file.exists());
        let SessionUpdate::PermissionRequested(request) = updates.last().unwrap().clone() else {
            unreachable!()
        };
        let allow = request
            .options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce)
            .unwrap();
        manager
            .respond_permission(
                &id,
                request.id,
                PermissionOutcome::Selected {
                    option_id: allow.id.clone(),
                },
            )
            .unwrap();
        until(&manager, &id, since + updates.len() as u64, turn_ended).await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
        manager.shutdown().await;
        id
    };

    // A new manager and provider over the same store: a new adapter
    // process, and the same session.
    let manager = env.manager();
    let since = manager.snapshot(&id).unwrap().head;
    prompt(&manager, &id, "say again").await;
    let updates = until(&manager, &id, since, turn_ended).await;
    assert_eq!(said(&updates), "again");
    assert_eq!(env.logged("start").len(), 2);
    assert_eq!(env.logged("session/new").len(), 1);
    let resumed = env.logged("session/resume");
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0]["cwd"], env.root.display().to_string());
    manager.shutdown().await;
}
