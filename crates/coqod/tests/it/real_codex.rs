// SPDX-License-Identifier: Apache-2.0

//! A Codex chat end to end against the user's own Codex CLI (#1092, ADR
//! 0060). Opt-in, gated like the real-server tests (ADR 0049): it is
//! `#[ignore]`d, never runs in CI, and passes with a notice when it isn't
//! asked for or Codex isn't there.
//!
//! A real `coqod` runs the Codex ACP adapter on the user's `codex`, with
//! the real `coqo-editor` MCP server. The test plays the UI and prints
//! `CHECK <item>: PASS|FAIL|SKIP …` lines:
//!
//! 1. **Without the model** (`COQO_REAL_CODEX=1`): Codex is found, the
//!    adapter is there (copied from `COQO_REAL_CODEX_ADAPTER` or from
//!    Coqo's data directory, else installed with npm into the test's own
//!    data directory, which needs the network), a session starts, and its
//!    modes, options, commands and billing source arrive. A signed-out
//!    Codex is reported with the sign-in step and ends the run there, as a
//!    skip: the test never signs in.
//! 2. **One small turn** (`COQO_REAL_CODEX_PROMPT=1` too; it uses the
//!    user's plan or API key): a streamed answer, a file edit with its diff
//!    behind a permission request (on the edit's call, or on the command's
//!    when Codex writes the file through the shell, ADR 0061), a command
//!    with its output, a
//!    `coqo-editor` tool call counted as Coqo's; then the daemon restarts
//!    and a follow-up shows the session resumed with its context.
//!
//! It reads nothing of the user's Codex configuration and changes none of
//! it; Codex itself uses its own login, as in the app.
//!
//! ```sh
//! COQO_REAL_CODEX=1 COQO_REAL_CODEX_PROMPT=1 \
//!   nice -n 19 cargo test -p coqod --test it real_codex -- --ignored --nocapture
//! ```

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use coqo_client::{CONFIG_DIR_ENV, DATA_DIR_ENV, DaemonPaths, RUNTIME_DIR_ENV, connect};
use coqo_protocol::methods::agents::{
    self as agm, ContentBlock, CreateSessionParams, PermissionOptionKind, PermissionOutcome,
    PermissionRequest, RespondPermissionParams, RunActionParams, SessionId, SessionParams,
    SessionUpdate, SetModeParams, ToolCall, ToolCallContent, ToolGroup, ToolKind,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::workspace::{self as wsm, OpenParams};
use coqo_protocol::{Client, ClientConfig};
use futures_util::StreamExt as _;
use tempfile::TempDir;

const COQOD: &str = env!("CARGO_BIN_EXE_coqod");
/// The Codex provider's id.
const PROVIDER: &str = "codex-acp";
/// The adapter's folder in a data directory.
const ADAPTER_DIR: &str = "codex-acp";
/// How long a turn may take.
const TURN: Duration = Duration::from_secs(5 * 60);
/// What the agent writes, and what the follow-up asks back.
const FILE: &str = "hello.txt";
const CONTENTS: &str = "hello from codex 7341";
const ECHO: &str = "coqo-e2e-ok";

fn on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1")
}

/// The check lines, and whether any failed.
#[derive(Default)]
struct Checks {
    failed: Vec<String>,
}

impl Checks {
    fn pass(&self, item: &str, detail: impl AsRef<str>) {
        eprintln!("CHECK {item}: PASS {}", detail.as_ref());
    }

    fn skip(&self, item: &str, why: impl AsRef<str>) {
        eprintln!("CHECK {item}: SKIP {}", why.as_ref());
    }

    fn fail(&mut self, item: &str, why: impl AsRef<str>) {
        eprintln!("CHECK {item}: FAIL {}", why.as_ref());
        self.failed.push(item.to_owned());
    }

    fn check(&mut self, item: &str, ok: bool, detail: impl AsRef<str>) {
        if ok {
            self.pass(item, detail);
        } else {
            self.fail(item, detail);
        }
    }
}

/// An adapter the user already has: `COQO_REAL_CODEX_ADAPTER`, or the one
/// in Coqo's data directory (from the chat's install button).
fn installed_adapter() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("COQO_REAL_CODEX_ADAPTER") {
        return Some(PathBuf::from(dir));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let data = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Coqo")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("coqo")
    };
    let adapter = data.join(ADAPTER_DIR);
    adapter.join("node_modules").is_dir().then_some(adapter)
}

/// The daemon, killed on drop; its log is printed if the test panics.
struct Daemon {
    child: Child,
    log: PathBuf,
}

impl Daemon {
    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Not a panic: nothing to print.
        std::mem::forget(self);
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            let log = std::fs::read_to_string(&self.log).unwrap_or_default();
            let tail: Vec<&str> = log.lines().rev().take(60).collect();
            eprintln!("--- coqod log (last lines) ---");
            for line in tail.into_iter().rev() {
                eprintln!("{line}");
            }
        }
    }
}

/// Starts a daemon on `tmp`'s directories (again, after a stop: the same
/// data, so its sessions are there).
async fn start(tmp: &TempDir) -> (Daemon, Client) {
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(tmp.path().join("config")).unwrap();
    let log = tmp.path().join("coqod.log");
    let stderr = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    let child = Command::new(COQOD)
        .args(["--foreground", "--idle-exit", "30m"])
        .env(RUNTIME_DIR_ENV, tmp.path().join("run"))
        .env(DATA_DIR_ENV, &data)
        .env(CONFIG_DIR_ENV, tmp.path().join("config"))
        .env("COQO_LOG", "info")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let daemon = Daemon { child, log };
    let paths = DaemonPaths::at(tmp.path().join("run"));
    let started = tokio::time::Instant::now();
    let client = loop {
        if let Ok((client, mut notes)) =
            connect(&paths, ClientConfig::new("coqod-real-codex", "test")).await
        {
            tokio::spawn(async move { while notes.recv().await.is_some() {} });
            break client;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "coqod did not start"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    (daemon, client)
}

async fn codex(client: &Client) -> agm::ProviderInfo {
    client
        .request::<agm::Providers>(())
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.id == PROVIDER)
        .expect("Codex is a built-in provider")
}

/// The UI's answer: allow once.
fn allow(request: &PermissionRequest) -> PermissionOutcome {
    request
        .options
        .iter()
        .find(|o| o.kind == PermissionOptionKind::AllowOnce)
        .or_else(|| {
            request
                .options
                .iter()
                .find(|o| o.kind == PermissionOptionKind::AllowAlways)
        })
        .map_or(PermissionOutcome::Cancelled, |o| {
            PermissionOutcome::Selected {
                option_id: o.id.clone(),
            }
        })
}

/// What one turn showed.
#[derive(Default)]
struct Turn {
    /// The agent's message, and in how many chunks it came.
    said: String,
    chunks: usize,
    /// The permission requests, by title.
    asked: Vec<String>,
    /// Each tool call as its reports added up.
    calls: Vec<ToolCall>,
    /// Whether a command's output arrived before its call ended.
    streamed_output: bool,
    stop: Option<agm::StopReason>,
}

impl Turn {
    fn call(&mut self, id: &agm::ToolCallId) -> &mut ToolCall {
        if let Some(ix) = self.calls.iter().position(|c| &c.id == id) {
            return &mut self.calls[ix];
        }
        self.calls.push(ToolCall {
            id: id.clone(),
            ..ToolCall::default()
        });
        self.calls.last_mut().unwrap()
    }
}

/// Sends `text` and follows the session to the end of the turn, allowing
/// every permission request once.
async fn turn(client: &Client, session: &SessionId, text: &str) -> Turn {
    let head = client
        .request::<agm::Get>(SessionParams {
            session: session.clone(),
        })
        .await
        .unwrap()
        .head;
    let mut updates = client
        .subscribe::<agm::Updates>(
            SessionParams {
                session: session.clone(),
            },
            Some(head),
        )
        .await
        .unwrap();
    client
        .request::<agm::Prompt>(agm::PromptParams {
            session: session.clone(),
            content: vec![ContentBlock::text(text)],
        })
        .await
        .unwrap();
    let mut seen = Turn::default();
    let flow = async {
        while let Some(item) = updates.next().await {
            match item.unwrap().event {
                SessionUpdate::AgentMessageChunk {
                    content: ContentBlock::Text { text },
                } => {
                    seen.said.push_str(&text);
                    seen.chunks += 1;
                }
                SessionUpdate::PermissionRequested(r) if !r.is_question() => {
                    eprintln!("  asks: {}", r.title);
                    seen.asked.push(r.title.clone());
                    client
                        .request::<agm::RespondPermission>(RespondPermissionParams {
                            session: session.clone(),
                            request_id: r.id,
                            outcome: allow(&r),
                            remember: false,
                        })
                        .await
                        .unwrap();
                }
                SessionUpdate::ToolCall(call) => {
                    eprintln!("  calls: {} ({:?})", call.title, call.kind);
                    let id = call.id.clone();
                    *seen.call(&id) = call;
                }
                SessionUpdate::ToolCallUpdate(u) => {
                    let ended = u.output.as_ref().is_some_and(|o| o.exit.is_some());
                    let more = u.output.as_ref().is_some_and(|o| !o.text.is_empty());
                    if more && !ended {
                        seen.streamed_output = true;
                    }
                    let call = seen.call(&u.id);
                    if let Some(title) = u.title {
                        call.title = title;
                    }
                    if let Some(kind) = u.kind {
                        call.kind = kind;
                    }
                    if let Some(status) = u.status {
                        call.status = status;
                    }
                    if let Some(content) = u.content {
                        call.content = content;
                    }
                    if u.mcp.is_some() {
                        call.mcp = u.mcp;
                    }
                    if let Some(change) = &u.output {
                        call.output.get_or_insert_default().apply(change);
                    }
                }
                SessionUpdate::TurnEnded { stop_reason, .. } => {
                    seen.stop = Some(stop_reason);
                    return;
                }
                _ => {}
            }
        }
    };
    if tokio::time::timeout(TURN, flow).await.is_err() {
        eprintln!("  the turn did not end within {TURN:?}");
    }
    seen
}

/// All the text a call showed: its output, and its text content.
fn shown(call: &ToolCall) -> String {
    let mut text = call
        .output
        .as_ref()
        .map(|o| o.text.clone())
        .unwrap_or_default();
    for content in &call.content {
        if let ToolCallContent::Content {
            content: ContentBlock::Text { text: t },
        } = content
        {
            text.push_str(t);
        }
    }
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the user's Codex CLI; opt in with COQO_REAL_CODEX=1 (see the module docs)"]
async fn a_codex_chat_end_to_end() {
    let mut checks = Checks::default();
    if !on("COQO_REAL_CODEX") {
        checks.skip("codex", "COQO_REAL_CODEX=1 is not set");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    if let Some(adapter) = installed_adapter() {
        // `cp -a` keeps the adapter's `node_modules/.bin` links.
        let copied = Command::new("cp")
            .arg("-a")
            .arg(&adapter)
            .arg(data.join(ADAPTER_DIR))
            .status()
            .unwrap();
        assert!(copied.success(), "cannot copy {}", adapter.display());
    }
    let (daemon, client) = start(&tmp).await;

    // 1. Codex is found, and the adapter is there or installs.
    let mut info = codex(&client).await;
    let status = info.status.clone().expect("the provider reports a status");
    if status.sign_in.is_none() {
        // No `codex` (or the setting names none): nothing to test.
        checks.skip("codex", status.message.unwrap_or_default());
        return;
    }
    checks.pass("codex", "found on PATH");
    if !info.available {
        let Some(install) = status.actions.first() else {
            checks.skip("adapter", status.message.unwrap_or_default());
            return;
        };
        eprintln!("installing the adapter: {}", install.label);
        match client
            .request::<agm::RunAction>(RunActionParams::setup(PROVIDER, install.id.clone()))
            .await
        {
            Ok(after) => info = after,
            Err(e) => {
                checks.fail("adapter", format!("the install failed: {e}"));
                panic!("failed checks: {:?}", checks.failed);
            }
        }
    }
    checks.check(
        "adapter",
        info.available,
        format!("{:?}", info.status.as_ref().and_then(|s| s.message.clone())),
    );
    assert!(info.available, "Codex is not ready: {info:?}");

    // A project to work in.
    // A git repository, as projects are: what a command changes is read
    // through git (ADR 0061).
    let repo = coqo_git::testing::Fixture::init(&tmp.path().join("greeter"));
    repo.write("README.md", "# greeter\n\nSays hello.\n");
    repo.commit_all("first");
    let project = repo.path().to_path_buf();
    let workspace = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();

    // 2. A session starts; signed out is a skip with the way out.
    let created = client
        .request::<agm::Create>(CreateSessionParams {
            provider: PROVIDER.into(),
            cwd: project.display().to_string(),
            workspace: Some(workspace.id.0.clone()),
            title: Some("e2e: codex".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await;
    let session = match created {
        Ok(session) => session.id,
        Err(e) if e.rpc().map(|e| e.code) == Some(codes::AUTH_REQUIRED) => {
            let how = info
                .status
                .and_then(|s| s.sign_in)
                .and_then(|a| a.description)
                .unwrap_or_default();
            checks.pass("signed-out", format!("AUTH_REQUIRED, as it should be: {e}"));
            checks.skip("session", format!("Codex is signed out. {how}"));
            return;
        }
        Err(e) => {
            checks.fail("session", e.to_string());
            panic!("failed checks: {:?}", checks.failed);
        }
    };
    checks.pass("session", "started");

    // What the adapter reports arrives a moment after the session.
    let params = || SessionParams {
        session: session.clone(),
    };
    let started = tokio::time::Instant::now();
    let snap = loop {
        let snap = client.request::<agm::Get>(params()).await.unwrap();
        let settled = snap.modes.is_some() && snap.auth.is_some();
        if settled || started.elapsed() > Duration::from_secs(20) {
            break snap;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let modes: Vec<String> = snap
        .modes
        .iter()
        .flat_map(|m| m.available_modes.iter().map(|m| m.id.clone()))
        .collect();
    checks.check(
        "modes",
        modes.iter().any(|m| m == "read-only"),
        format!(
            "{modes:?}, current {:?}",
            snap.modes.as_ref().map(|m| &m.current_mode_id)
        ),
    );
    let options: Vec<String> = snap
        .config_options
        .iter()
        .map(|o| format!("{}={}", o.id, o.value_name()))
        .collect();
    checks.check("options", !options.is_empty(), format!("{options:?}"));
    eprintln!("commands: {}", snap.available_commands.len());
    match &snap.auth {
        // Kind, label and plan only: never an email.
        Some(auth) => checks.check(
            "billing",
            !format!("{auth:?}").contains('@'),
            format!("{auth:?}"),
        ),
        None => checks.fail("billing", "no auth status arrived"),
    }

    if !on("COQO_REAL_CODEX_PROMPT") {
        checks.skip(
            "turn",
            "COQO_REAL_CODEX_PROMPT=1 is not set (it uses the model)",
        );
        let _ = client.request::<agm::Close>(params()).await;
        assert!(
            checks.failed.is_empty(),
            "failed checks: {:?}",
            checks.failed
        );
        return;
    }

    // 3. One small turn, in the mode that asks before changes.
    client
        .request::<agm::SetMode>(SetModeParams {
            session: session.clone(),
            mode_id: "read-only".into(),
        })
        .await
        .unwrap();
    let seen = turn(
        &client,
        &session,
        &format!(
            "Do exactly these three things, in order, and nothing else. 1. Create the file \
             `{FILE}` in the current directory containing exactly the line `{CONTENTS}`. \
             2. Run the shell command `echo {ECHO}`. 3. Call the `set_status` tool of the \
             `coqo-editor` MCP server with the status \"e2e check\". Then answer in two short \
             sentences saying what you did."
        ),
    )
    .await;
    eprintln!("answer ({} chunks): {}", seen.chunks, seen.said);
    checks.check(
        "turn",
        seen.stop == Some(agm::StopReason::EndTurn),
        format!("{:?}", seen.stop),
    );
    checks.check(
        "streaming",
        seen.chunks > 1 && !seen.said.trim().is_empty(),
        format!("{} chunks", seen.chunks),
    );
    checks.check(
        "permission",
        !seen.asked.is_empty(),
        format!("{:?}", seen.asked),
    );
    // Codex may write the file with an edit tool or with a shell command
    // (`printf … > hello.txt`, #1106). Either way the call that wrote it
    // carries the diff: the agent's own, or the one Coqo adds to a command
    // (ADR 0061).
    let diff = seen.calls.iter().find(|c| {
        c.content.iter().any(|c| {
            matches!(c, ToolCallContent::Diff { path, new_text, .. }
                if path.ends_with(FILE) && new_text.contains(CONTENTS))
        })
    });
    checks.check(
        "diff",
        diff.is_some(),
        match diff {
            Some(c) if c.kind == ToolKind::Execute => {
                format!("on the command that wrote the file: {}", c.title)
            }
            Some(c) => format!("on the edit's tool call: {}", c.title),
            None => "no tool call carries the file's diff".to_owned(),
        },
    );
    let written = std::fs::read_to_string(project.join(FILE)).unwrap_or_default();
    checks.check("edit", written.trim() == CONTENTS, format!("{written:?}"));
    let command = seen
        .calls
        .iter()
        .find(|c| c.kind == ToolKind::Execute && c.mcp.is_none() && shown(c).contains(ECHO));
    checks.check(
        "command",
        command.is_some(),
        format!(
            "output on the call; exit {:?}",
            command.and_then(|c| c.output.as_ref()?.exit)
        ),
    );
    if seen.streamed_output {
        checks.pass("command-stream", "output arrived before the exit");
    } else {
        // `echo` is over before a chunk can come: not a failure.
        checks.skip("command-stream", "the command ended at once");
    }
    let mcp = seen
        .calls
        .iter()
        .find_map(|c| c.mcp.clone().filter(|m| m.server == "coqo-editor"));
    checks.check("mcp", mcp.is_some(), format!("{mcp:?}"));
    let info = client.request::<agm::Get>(params()).await.unwrap().info;
    checks.check(
        "mcp-counted",
        info.tool_use.iter().any(|u| u.group == ToolGroup::Coqo),
        format!("{:?}", info.tool_use),
    );

    // 4. The daemon restarts; the session resumes with its context.
    drop(client);
    daemon.stop();
    let (_daemon, client) = start(&tmp).await;
    let seen = turn(
        &client,
        &session,
        "What exact line did you write into the file earlier? Answer with that line only.",
    )
    .await;
    eprintln!("after the restart: {}", seen.said);
    checks.check(
        "resume",
        seen.said.contains(CONTENTS),
        format!("{:?}", seen.said.trim()),
    );
    let _ = client.request::<agm::Close>(params()).await;
    assert!(
        checks.failed.is_empty(),
        "failed checks: {:?}",
        checks.failed
    );
}
