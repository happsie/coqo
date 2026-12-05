// SPDX-License-Identifier: Apache-2.0

//! The Home orchestrator end to end against the user's own Claude Code
//! (#994, ADR 0057). Opt-in: it spends real usage, so it is `#[ignore]`d
//! and never runs in CI.
//!
//! A real Claude parent in Home starts one child in a new worktree of a
//! project; the child writes a file there; the daemon wakes the parent
//! with a note, and the parent reports the result in the turn the note
//! started, without polling and without a second prompt from the user.
//! The test plays the UI: it allows the start card, the parent's
//! `create_worktree` and the child's file write, and rejects shell
//! commands.
//!
//! It needs what the chat needs: `claude` on `PATH`, signed in, Node.js 22
//! or newer, and the Claude ACP adapter installed in Coqo's data directory
//! (from the chat's install button), or in `COQO_REAL_CLAUDE_ADAPTER`. The
//! adapter is copied to the test's own data directory; nothing of the
//! user's Claude Code configuration is read or changed.
//!
//! ```sh
//! ANTHROPIC_MODEL=sonnet nice -n 19 cargo test -p coqod --test it home_real_claude -- --ignored --nocapture
//! ```

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use coqo_client::{CONFIG_DIR_ENV, DATA_DIR_ENV, DaemonPaths, RUNTIME_DIR_ENV, connect};
use coqo_protocol::methods::agents::{
    self as agm, AgentState, ChangesParams, ContentBlock, CreateSessionParams, ListSessionsParams,
    PermissionOptionKind, PermissionOutcome, PermissionRequest, PromptSource,
    RespondPermissionParams, SessionId, SessionParams, SessionUpdate, ToolKind,
};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams};
use coqo_protocol::{Client, ClientConfig};
use futures_util::StreamExt as _;
use tempfile::TempDir;

const COQOD: &str = env!("CARGO_BIN_EXE_coqod");
/// The Claude provider's id.
const PROVIDER: &str = "claude-acp";
/// How long the whole flow may take: two real agents, each a few turns.
const DEADLINE: Duration = Duration::from_secs(15 * 60);
/// What the child writes.
const FILE: &str = "hello.txt";
const CONTENTS: &str = "hello from the child";
const BRANCH: &str = "e2e-hello";

/// The user's installed adapter, if there is one.
fn installed_adapter() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("COQO_REAL_CLAUDE_ADAPTER") {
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
    let adapter = data.join("claude-acp");
    adapter.join("node_modules").is_dir().then_some(adapter)
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=coqo-e2e",
            "-c",
            "user.email=e2e@coqo.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// The daemon, killed on drop; its log is printed if the test panics.
struct Daemon {
    child: Child,
    log: PathBuf,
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

async fn start(tmp: &TempDir, adapter: &Path) -> (Daemon, Client) {
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(tmp.path().join("config")).unwrap();
    // `cp -a` keeps the adapter's `node_modules/.bin` links.
    let copied = Command::new("cp")
        .arg("-a")
        .arg(adapter)
        .arg(data.join("claude-acp"))
        .status()
        .unwrap();
    assert!(copied.success(), "cannot copy the adapter");
    let log = tmp.path().join("coqod.log");
    let child = Command::new(COQOD)
        .args(["--foreground", "--idle-exit", "30m"])
        .env(RUNTIME_DIR_ENV, tmp.path().join("run"))
        .env(DATA_DIR_ENV, &data)
        .env(CONFIG_DIR_ENV, tmp.path().join("config"))
        .env("COQO_LOG", "info")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let daemon = Daemon { child, log };
    let paths = DaemonPaths::at(tmp.path().join("run"));
    let config = || ClientConfig::new("coqod-home-real-claude", "test");
    let started = tokio::time::Instant::now();
    let client = loop {
        if let Ok((client, mut notes)) = connect(&paths, config()).await {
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

/// The UI's answer: allow once, except shell commands.
fn answer(request: &PermissionRequest) -> PermissionOutcome {
    let shell = request
        .tool_call
        .as_ref()
        .is_some_and(|c| c.kind == Some(ToolKind::Execute));
    let wanted = if shell {
        PermissionOptionKind::RejectOnce
    } else {
        PermissionOptionKind::AllowOnce
    };
    request
        .options
        .iter()
        .find(|o| o.kind == wanted)
        .map_or(PermissionOutcome::Cancelled, |o| {
            PermissionOutcome::Selected {
                option_id: o.id.clone(),
            }
        })
}

async fn respond(client: &Client, session: &SessionId, request: &PermissionRequest) {
    client
        .request::<agm::RespondPermission>(RespondPermissionParams {
            session: session.clone(),
            request_id: request.id,
            outcome: answer(request),
            remember: false,
        })
        .await
        .unwrap();
}

/// Plays the UI for each child of `parent`: answers its permission
/// requests. Never its questions: those are the user's.
fn serve_children(client: Client, parent: SessionId) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut changes = client
            .subscribe::<agm::Changes>(ChangesParams::default(), None)
            .await
            .unwrap();
        let mut served = HashSet::new();
        while let Some(Ok(item)) = changes.next().await {
            let info = item.event;
            if info.parent.as_ref() != Some(&parent) || !served.insert(info.id.clone()) {
                continue;
            }
            eprintln!("child started: {:?} in {}", info.title, info.cwd);
            let client = client.clone();
            tokio::spawn(async move {
                let mut updates = client
                    .subscribe::<agm::Updates>(
                        SessionParams {
                            session: info.id.clone(),
                        },
                        Some(0),
                    )
                    .await
                    .unwrap();
                while let Some(Ok(item)) = updates.next().await {
                    match item.event {
                        SessionUpdate::PermissionRequested(r) if !r.is_question() => {
                            eprintln!("child asks: {}", r.title);
                            respond(&client, &info.id, &r).await;
                        }
                        SessionUpdate::TurnEnded { stop_reason, .. } => {
                            eprintln!("child's turn ended: {stop_reason:?}");
                        }
                        _ => {}
                    }
                }
            });
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Claude Code and the Claude ACP adapter; uses the model (see the module docs)"]
async fn a_home_parent_starts_a_child_is_woken_and_reports() {
    let Some(adapter) = installed_adapter() else {
        eprintln!("the Claude ACP adapter is not installed; skipping");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let (_daemon, client) = start(&tmp, &adapter).await;
    let providers = client.request::<agm::Providers>(()).await.unwrap();
    let claude = providers.iter().find(|p| p.id == PROVIDER);
    assert!(
        claude.is_some_and(|p| p.available),
        "Claude Code is not ready: {claude:?}"
    );

    // A project with one commit on `main`.
    let project = tmp.path().join("greeter");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("README.md"), "# greeter\n\nSays hello.\n").unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-q", "-m", "base"]);
    client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.canonicalize().unwrap().display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();

    // The parent: a chat in Home.
    let home = client
        .request::<wsm::List>(())
        .await
        .unwrap()
        .workspaces
        .into_iter()
        .find(|w| w.home)
        .expect("a Home workspace");
    let parent = client
        .request::<agm::Create>(CreateSessionParams {
            provider: PROVIDER.into(),
            cwd: home.roots[0].path.clone(),
            workspace: Some(home.id.0.clone()),
            title: Some("e2e: orchestrator".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
        .id;
    let children = serve_children(client.clone(), parent.clone());
    let mut updates = client
        .subscribe::<agm::Updates>(
            SessionParams {
                session: parent.clone(),
            },
            Some(0),
        )
        .await
        .unwrap();
    client
        .request::<agm::Prompt>(agm::PromptParams {
            session: parent.clone(),
            content: vec![ContentBlock::text(format!(
                "In the greeter project, start one agent in a new worktree on the branch \
                 `{BRANCH}`. Its whole task: create the file `{FILE}` at the root of its worktree, \
                 containing exactly the line `{CONTENTS}`, and nothing else: no other files, no \
                 tests, no commit, no pull request. When it is done, tell me in one line what it \
                 did."
            ))],
        })
        .await
        .unwrap();

    // Follow the parent until the turn after the one we prompted ends: the
    // turn the child's wake note started.
    let mut turns: Vec<String> = Vec::new();
    let mut said = String::new();
    // The wake notes, as the parent got them.
    let mut notes: Vec<String> = Vec::new();
    let flow = async {
        while let Some(item) = updates.next().await {
            match item.unwrap().event {
                SessionUpdate::PermissionRequested(r) if !r.is_question() => {
                    eprintln!("parent asks: {}", r.title);
                    respond(&client, &parent, &r).await;
                }
                SessionUpdate::UserMessage {
                    from: Some(PromptSource::Child { notes: woken }),
                    ..
                } => {
                    for note in woken {
                        eprintln!("parent woken: {}", note.prompt());
                        notes.push(note.prompt());
                    }
                }
                SessionUpdate::ToolCall(call) => {
                    eprintln!(
                        "parent calls {}",
                        call.name.as_deref().unwrap_or(&call.title)
                    );
                }
                SessionUpdate::AgentMessageChunk {
                    content: ContentBlock::Text { text },
                } => said.push_str(&text),
                SessionUpdate::TurnEnded { stop_reason, .. } => {
                    eprintln!(
                        "parent turn {} ended ({stop_reason:?}): {said}",
                        turns.len() + 1
                    );
                    turns.push(std::mem::take(&mut said));
                    if turns.len() == 2 {
                        return;
                    }
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(DEADLINE, flow)
        .await
        .expect("the parent was not woken and did not report within the deadline");
    children.abort();

    // One child, in a worktree on the branch, with the file written.
    let sessions = client
        .request::<agm::List>(ListSessionsParams::default())
        .await
        .unwrap()
        .sessions;
    let kids: Vec<_> = sessions
        .iter()
        .filter(|s| s.parent.as_ref() == Some(&parent))
        .collect();
    assert_eq!(kids.len(), 1, "{kids:?}");
    let child = kids[0];
    assert_eq!(child.state, AgentState::Done, "{child:?}");
    let written = std::fs::read_to_string(Path::new(&child.cwd).join(FILE))
        .unwrap_or_else(|e| panic!("{FILE} in the child's worktree {}: {e}", child.cwd));
    assert_eq!(written.trim(), CONTENTS);
    let head = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(&child.cwd)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), BRANCH);

    // The parent was woken, not polling: the second turn came from the
    // child's note, with no prompt from us, and it reported the file.
    assert!(
        notes
            .iter()
            .any(|n| n.contains(BRANCH) && n.contains("is done")),
        "the wake notes: {notes:?}"
    );
    let info = client
        .request::<agm::Get>(SessionParams {
            session: parent.clone(),
        })
        .await
        .unwrap()
        .info;
    let used = |name: &str| info.tool_use.iter().any(|u| u.name == name);
    assert!(used("start_agent"), "{:?}", info.tool_use);
    assert!(!used("await_agent"), "it waited instead of being woken");
    assert!(turns[1].contains(FILE), "the report: {}", turns[1]);

    for id in [&parent, &child.id] {
        let _ = client
            .request::<agm::Close>(SessionParams {
                session: id.clone(),
            })
            .await;
    }
}
