// SPDX-License-Identifier: Apache-2.0

//! Run configurations (ADR 0066, #1315) against the real `coqod`: a small
//! shell process in a temporary worktree starts, prints, and stops; the
//! same configuration runs in two worktrees at once on two ports; a run
//! outlives its client; repository commands wait for the user's trust; a
//! removed workspace's runs stop. Each test has its own folders.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use coqo_client::{CONFIG_DIR_ENV, DATA_DIR_ENV, DaemonPaths, RUNTIME_DIR_ENV, connect};
use coqo_protocol::daemon::{Shutdown, ShutdownParams};
use coqo_protocol::methods::run::{
    self as rm, ConfigsParams, MoveParams, RunConfigSpec, RunConfigs, RunEvent, RunInfo,
    RunListParams, RunParams, RunSource, RunState, SaveParams, TrustParams, TrustRequest,
};
use coqo_protocol::methods::terminal::{self as tm, TerminalRef};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Client, ClientConfig};
use futures_util::StreamExt as _;
use tempfile::TempDir;

const COQOD: &str = env!("CARGO_BIN_EXE_coqod");
const TIMEOUT: Duration = Duration::from_secs(10);

/// Prints its port, then waits to be stopped; on SIGTERM says so and exits.
const SERVE: &str = r#"
[[config]]
name = "Serve"
command = "trap 'echo got TERM; exit 0' TERM; echo \"serving on ${PORT} in $(pwd) as $GREETING\"; while :; do sleep 0.1; done"
cwd = "app"
before = "echo building"
env_file = "app/.env"
env = { URL = "http://localhost:${PORT}/" }
"#;

struct Env {
    tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        let env = Self {
            tmp: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(env.tmp.path().join("config")).unwrap();
        env
    }

    fn paths(&self) -> DaemonPaths {
        DaemonPaths::at(self.tmp.path().join("run"))
    }

    async fn start(&self) -> Daemon {
        let child = Command::new(COQOD)
            .args(["--foreground", "--idle-exit", "5m"])
            .env(RUNTIME_DIR_ENV, self.tmp.path().join("run"))
            .env(DATA_DIR_ENV, self.tmp.path().join("data"))
            .env(CONFIG_DIR_ENV, self.tmp.path().join("config"))
            // Not the developer's login shell (issue #505).
            .env(coqo_kernel::shell_env::SHELL_ENV_VAR, "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let daemon = Daemon { child };
        let paths = self.paths();
        eventually("the socket accepts clients", || async {
            connect(&paths, config()).await.is_ok()
        })
        .await;
        daemon
    }

    async fn client(&self) -> Client {
        connect(&self.paths(), config()).await.unwrap().0
    }

    /// A git repository with a committed `.coqo/run.toml` holding `toml`,
    /// an `app` folder and its `.env`.
    fn repo(&self, toml: &str) -> PathBuf {
        let repo = self.tmp.path().join("repo");
        std::fs::create_dir_all(repo.join(".coqo")).unwrap();
        std::fs::create_dir_all(repo.join("app")).unwrap();
        std::fs::write(repo.join(".coqo/run.toml"), toml).unwrap();
        std::fs::write(repo.join("app/keep"), "").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "."]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        );
        // Not committed, as a real `.env` would not be.
        std::fs::write(repo.join("app/.env"), "GREETING=hello-main\n").unwrap();
        repo
    }

    /// A linked worktree of `repo` on a new branch, with its own `.env`.
    fn worktree(&self, repo: &Path, branch: &str) -> PathBuf {
        let path = self.tmp.path().join(branch);
        git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ],
        );
        std::fs::write(path.join("app/.env"), format!("GREETING=hello-{branch}\n")).unwrap();
        path
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

/// A daemon this test started; killed when dropped.
struct Daemon {
    child: Child,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn config() -> ClientConfig {
    ClientConfig::new("coqod-run-tests", "test")
}

async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !check().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting until {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn open(client: &Client, path: &Path) -> WorkspaceInfo {
    client
        .request::<wsm::Open>(OpenParams {
            path: Some(path.to_string_lossy().into_owned()),
            id: None,
            name: None,
        })
        .await
        .unwrap()
}

fn serve(ws: &WorkspaceInfo) -> RunParams {
    RunParams {
        workspace: ws.id.clone(),
        config: "Serve".into(),
    }
}

/// The text of a terminal's screen.
async fn screen(client: &Client, run: &RunInfo) -> String {
    client
        .request::<tm::Snapshot>(TerminalRef { id: run.terminal })
        .await
        .unwrap()
        .screen
        .text()
}

/// Wait until the run's screen shows `text`, and return the screen.
async fn wait_for_output(client: &Client, run: &RunInfo, text: &str) -> String {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let shown = screen(client, run).await;
        if shown.contains(text) {
            return shown;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the run never printed {text:?}; its screen:\n{shown}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Trust the workspace's shared file as `run/configs` shows it.
async fn trust(client: &Client, ws: &WorkspaceInfo) -> TrustRequest {
    let configs = client
        .request::<rm::Configs>(ConfigsParams {
            workspace: ws.id.clone(),
        })
        .await
        .unwrap();
    let request = configs.trust.expect("an untrusted shared file");
    client
        .request::<rm::Trust>(TrustParams {
            workspace: ws.id.clone(),
            hash: request.hash.clone(),
        })
        .await
        .unwrap();
    request
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists() || {
        // macOS: no /proc; kill -0 answers.
        cfg!(target_os = "macos")
            && Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
    }
}

#[tokio::test]
async fn a_run_starts_prints_and_stops_once_trusted() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let daemon = env.start().await;
    let client = env.client().await;
    let ws = open(&client, &repo).await;

    let configs = client
        .request::<rm::Configs>(ConfigsParams {
            workspace: ws.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(configs.configs.len(), 1, "{configs:?}");
    let c = &configs.configs[0];
    assert_eq!(
        (c.name.as_str(), c.source, c.cwd.as_str()),
        ("Serve", RunSource::File, "app")
    );
    assert!(c.port);
    assert_eq!(c.env, ["URL"]);
    // The whole of it, for the edit form.
    let spec = c.spec.as_ref().unwrap();
    assert_eq!(spec.env["URL"], "http://localhost:${PORT}/");
    let request = configs.trust.clone().expect("not trusted yet");
    assert_eq!(request.commands[0].before.as_deref(), Some("echo building"));

    // Untrusted: refused, with what to show the user.
    let err = client.request::<rm::Start>(serve(&ws)).await.unwrap_err();
    let err = err.rpc().expect("an rpc error");
    assert_eq!(err.code, rm::RUN_UNTRUSTED);
    let data: TrustRequest = serde_json::from_value(err.data.clone().unwrap()).unwrap();
    assert_eq!(data, request);
    assert!(
        client
            .request::<rm::List>(RunListParams {})
            .await
            .unwrap()
            .runs
            .is_empty()
    );

    trust(&client, &ws).await;
    let run = client.request::<rm::Start>(serve(&ws)).await.unwrap();
    assert_eq!(run.state, RunState::Running);
    let port = run.port.expect("a port");
    let app = std::fs::canonicalize(repo.join("app")).unwrap();
    assert_eq!(Path::new(&run.cwd), app);
    let shown = wait_for_output(&client, &run, &format!("serving on {port}")).await;
    assert!(
        shown.contains("building"),
        "the pre-run step ran first:\n{shown}"
    );
    assert!(
        shown.contains(&format!("in {} as hello-main", app.display())),
        "{shown}"
    );

    // Starting it again returns the same run.
    let again = client.request::<rm::Start>(serve(&ws)).await.unwrap();
    assert_eq!(again.terminal, run.terminal);

    let stopped = client.request::<rm::Stop>(serve(&ws)).await.unwrap();
    assert_eq!(stopped.state, RunState::Stopped);
    assert!(stopped.ended_at_ms.is_some());
    // It got SIGTERM, and its output stays readable.
    wait_for_output(&client, &stopped, "got TERM").await;

    // A changed file asks again.
    std::fs::write(repo.join(".coqo/run.toml"), format!("{SERVE}\n# changed\n")).unwrap();
    let err = client.request::<rm::Restart>(serve(&ws)).await.unwrap_err();
    assert_eq!(err.rpc().unwrap().code, rm::RUN_UNTRUSTED);
    env_stop(&env, daemon).await;
}

#[tokio::test]
async fn the_same_configuration_runs_in_two_worktrees_on_two_ports() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let feature = env.worktree(&repo, "feature");
    let _daemon = env.start().await;
    let client = env.client().await;
    let main_ws = open(&client, &repo).await;
    let feature_ws = open(&client, &feature).await;
    // One trust covers every worktree with the same file.
    trust(&client, &main_ws).await;
    let configs = client
        .request::<rm::Configs>(ConfigsParams {
            workspace: feature_ws.id.clone(),
        })
        .await
        .unwrap();
    assert!(configs.trust.is_none(), "trusted for the project");

    let a = client.request::<rm::Start>(serve(&main_ws)).await.unwrap();
    let b = client
        .request::<rm::Start>(serve(&feature_ws))
        .await
        .unwrap();
    assert_ne!(a.terminal, b.terminal);
    let (pa, pb) = (a.port.unwrap(), b.port.unwrap());
    assert_ne!(pa, pb, "each worktree's run has its own port");
    wait_for_output(&client, &a, &format!("serving on {pa}")).await;
    let shown = wait_for_output(&client, &b, &format!("serving on {pb}")).await;
    assert!(shown.contains("as hello-feature"), "its own .env:\n{shown}");

    let list = client.request::<rm::List>(RunListParams {}).await.unwrap();
    let running: Vec<_> = list
        .runs
        .iter()
        .filter(|r| r.state == RunState::Running)
        .map(|r| r.workspace.clone())
        .collect();
    assert_eq!(running.len(), 2, "{list:?}");

    // Stopping one leaves the other running.
    client.request::<rm::Stop>(serve(&main_ws)).await.unwrap();
    let list = client.request::<rm::List>(RunListParams {}).await.unwrap();
    let state_of = |ws: &WorkspaceInfo| {
        list.runs
            .iter()
            .find(|r| r.workspace == ws.id)
            .map(|r| r.state)
    };
    assert_eq!(state_of(&main_ws), Some(RunState::Stopped));
    assert_eq!(state_of(&feature_ws), Some(RunState::Running));

    // A restart keeps the port, in a new terminal.
    let restarted = client
        .request::<rm::Restart>(serve(&main_ws))
        .await
        .unwrap();
    assert_eq!(restarted.port, Some(pa));
    assert_ne!(restarted.terminal, a.terminal);
    client.request::<rm::Stop>(serve(&main_ws)).await.unwrap();
    client
        .request::<rm::Stop>(serve(&feature_ws))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_run_outlives_its_client_and_a_new_one_follows_it() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let _daemon = env.start().await;
    let run = {
        let client = env.client().await;
        let ws = open(&client, &repo).await;
        trust(&client, &ws).await;
        let run = client.request::<rm::Start>(serve(&ws)).await.unwrap();
        wait_for_output(&client, &run, "serving on").await;
        run
        // The client disconnects here, as a closing UI does.
    };
    let client = env.client().await;
    let list = client.request::<rm::List>(RunListParams {}).await.unwrap();
    assert_eq!(list.runs.len(), 1);
    assert_eq!(list.runs[0], run, "still running, unchanged");
    wait_for_output(&client, &run, "serving on").await;

    // The new client follows it from the list's seq.
    let mut changes = client
        .subscribe::<rm::Changes>(RunListParams {}, Some(list.seq))
        .await
        .unwrap();
    client
        .request::<rm::Stop>(RunParams {
            workspace: run.workspace.clone(),
            config: run.config.clone(),
        })
        .await
        .unwrap();
    let event = tokio::time::timeout(TIMEOUT, changes.next())
        .await
        .expect("an event")
        .unwrap()
        .unwrap()
        .event;
    match event {
        RunEvent::Changed { run: changed } => {
            assert_eq!(changed.terminal, run.terminal);
            assert_eq!(changed.state, RunState::Stopped);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn removing_a_workspace_stops_its_runs() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let _daemon = env.start().await;
    let client = env.client().await;
    let ws = open(&client, &repo).await;
    trust(&client, &ws).await;
    let run = client.request::<rm::Start>(serve(&ws)).await.unwrap();
    wait_for_output(&client, &run, "serving on").await;
    let pid = client
        .request::<tm::Snapshot>(TerminalRef { id: run.terminal })
        .await
        .unwrap()
        .info
        .pid
        .expect("a pid");
    assert!(alive(pid));

    client
        .request::<wsm::Remove>(WorkspaceParams { id: ws.id.clone() })
        .await
        .unwrap();
    eventually("the run is forgotten", || async {
        client
            .request::<rm::List>(RunListParams {})
            .await
            .unwrap()
            .runs
            .is_empty()
    })
    .await;
    eventually("its process is gone", || async { !alive(pid) }).await;
}

#[tokio::test]
async fn a_run_that_exits_reports_its_code_and_clear_empties_it() {
    let env = Env::new();
    let repo = env.repo(
        "[[config]]\nname = \"Fail\"\ncommand = \"echo failing; exit 3\"\n\
         [[config]]\nname = \"BadBefore\"\nbefore = \"exit 4\"\ncommand = \"echo never\"\n",
    );
    let _daemon = env.start().await;
    let client = env.client().await;
    let ws = open(&client, &repo).await;
    trust(&client, &ws).await;
    let params = |config: &str| RunParams {
        workspace: ws.id.clone(),
        config: config.into(),
    };
    let run = client.request::<rm::Start>(params("Fail")).await.unwrap();
    assert_eq!(run.port, None, "no ${{PORT}}, no port");
    let ended = |config: &'static str| {
        let client = &client;
        async move {
            client
                .request::<rm::List>(RunListParams {})
                .await
                .unwrap()
                .runs
                .into_iter()
                .find(|r| r.config == config)
                .filter(|r| !r.state.is_running())
        }
    };
    eventually("Fail ends", || async { ended("Fail").await.is_some() }).await;
    assert_eq!(
        ended("Fail").await.unwrap().state,
        RunState::Exited { code: Some(3) }
    );
    wait_for_output(&client, &run, "failing").await;
    client.request::<rm::Clear>(params("Fail")).await.unwrap();
    eventually("the screen is empty", || async {
        screen(&client, &run).await.trim().is_empty()
    })
    .await;

    client
        .request::<rm::Start>(params("BadBefore"))
        .await
        .unwrap();
    eventually("BadBefore ends", || async {
        ended("BadBefore").await.is_some()
    })
    .await;
    assert_eq!(
        ended("BadBefore").await.unwrap().state,
        RunState::Exited { code: Some(4) },
        "a failed pre-run step ends the run with its code"
    );

    let err = client
        .request::<rm::Start>(params("Nope"))
        .await
        .unwrap_err();
    assert_eq!(err.rpc().unwrap().code, rm::RUN_UNKNOWN_CONFIG);
}

fn spec(name: &str, command: &str) -> RunConfigSpec {
    RunConfigSpec {
        name: name.into(),
        command: command.into(),
        ..RunConfigSpec::default()
    }
}

async fn save(
    client: &Client,
    ws: &WorkspaceInfo,
    config: RunConfigSpec,
    to_file: bool,
) -> RunConfigs {
    client
        .request::<rm::Save>(SaveParams {
            workspace: ws.id.clone(),
            previous: None,
            config,
            to_file,
        })
        .await
        .unwrap()
}

fn listed(configs: &RunConfigs) -> Vec<(&str, RunSource)> {
    configs
        .configs
        .iter()
        .map(|c| (c.name.as_str(), c.source))
        .collect()
}

#[tokio::test]
async fn configurations_saved_in_coqo_need_no_trust_and_a_missing_env_file_is_reported() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let _daemon = env.start().await;
    let client = env.client().await;
    let ws = open(&client, &repo).await;
    save(&client, &ws, spec("Mine", "echo mine; sleep 30"), false).await;
    let mut no_env = spec("NoEnv", "true");
    no_env.env_file = Some("missing.env".into());
    let configs = save(&client, &ws, no_env, false).await;
    assert_eq!(
        listed(&configs),
        [
            ("Serve", RunSource::File),
            ("Mine", RunSource::Coqo),
            ("NoEnv", RunSource::Coqo)
        ]
    );
    assert!(configs.trust.is_some(), "the file still asks");
    // Never written to the repository.
    let file = std::fs::read_to_string(repo.join(".coqo/run.toml")).unwrap();
    assert!(!file.contains("Mine"), "{file}");
    let params = |config: &str| RunParams {
        workspace: ws.id.clone(),
        config: config.into(),
    };
    let run = client.request::<rm::Start>(params("Mine")).await.unwrap();
    wait_for_output(&client, &run, "mine").await;
    let err = client
        .request::<rm::Start>(params("NoEnv"))
        .await
        .unwrap_err();
    let err = err.rpc().unwrap();
    assert_eq!(err.code, rm::RUN_INVALID_CONFIG);
    assert!(err.message.contains("missing.env"), "{err:?}");
    client.request::<rm::Stop>(params("Mine")).await.unwrap();

    // A taken name, an empty command.
    for config in [spec("Serve", "x"), spec("Empty", " ")] {
        let err = client
            .request::<rm::Save>(SaveParams {
                workspace: ws.id.clone(),
                previous: None,
                config,
                to_file: false,
            })
            .await
            .unwrap_err();
        assert_eq!(err.rpc().unwrap().code, rm::RUN_INVALID_CONFIG);
    }

    // Edited (renamed in place) and deleted.
    let configs = client
        .request::<rm::Save>(SaveParams {
            workspace: ws.id.clone(),
            previous: Some("NoEnv".into()),
            config: spec("Fine", "true"),
            to_file: false,
        })
        .await
        .unwrap();
    assert_eq!(
        listed(&configs),
        [
            ("Serve", RunSource::File),
            ("Mine", RunSource::Coqo),
            ("Fine", RunSource::Coqo)
        ]
    );
    let configs = client.request::<rm::Delete>(params("Mine")).await.unwrap();
    assert_eq!(
        listed(&configs),
        [("Serve", RunSource::File), ("Fine", RunSource::Coqo)]
    );
    let err = client
        .request::<rm::Delete>(params("Serve"))
        .await
        .unwrap_err();
    assert_eq!(err.rpc().unwrap().code, rm::RUN_UNKNOWN_CONFIG);
}

/// Saved to the repository's file, and moved back and forth: the user's
/// own edits through Coqo keep a trusted file trusted, and nothing is lost.
#[tokio::test]
async fn a_configuration_moves_between_coqo_and_the_file() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let _daemon = env.start().await;
    let client = env.client().await;
    let ws = open(&client, &repo).await;
    trust(&client, &ws).await;
    let mut worker = spec("Worker", "echo working");
    worker.cwd = Some("app".into());
    let configs = save(&client, &ws, worker.clone(), true).await;
    assert_eq!(
        listed(&configs),
        [("Serve", RunSource::File), ("Worker", RunSource::File)]
    );
    assert!(
        configs.trust.is_none(),
        "still trusted after Coqo's own edit"
    );
    let text = std::fs::read_to_string(repo.join(".coqo/run.toml")).unwrap();
    assert!(
        text.contains("trap 'echo got TERM"),
        "the rest stays: {text}"
    );
    assert!(text.contains("name = \"Worker\""), "{text}");

    let to = |name: &str, to: RunSource| MoveParams {
        workspace: ws.id.clone(),
        config: name.into(),
        to,
    };
    let configs = client
        .request::<rm::Move>(to("Worker", RunSource::Coqo))
        .await
        .unwrap();
    assert_eq!(
        listed(&configs),
        [("Serve", RunSource::File), ("Worker", RunSource::Coqo)]
    );
    assert_eq!(configs.configs[1].spec.as_ref(), Some(&worker));
    let text = std::fs::read_to_string(repo.join(".coqo/run.toml")).unwrap();
    assert!(!text.contains("Worker"), "{text}");
    let configs = client
        .request::<rm::Move>(to("Serve", RunSource::Coqo))
        .await
        .unwrap();
    assert_eq!(
        listed(&configs),
        [("Worker", RunSource::Coqo), ("Serve", RunSource::Coqo)]
    );
    let configs = client
        .request::<rm::Move>(to("Serve", RunSource::File))
        .await
        .unwrap();
    assert_eq!(
        listed(&configs),
        [("Serve", RunSource::File), ("Worker", RunSource::Coqo)]
    );
    assert!(configs.trust.is_none());
    let err = client
        .request::<rm::Move>(to("Serve", RunSource::File))
        .await
        .unwrap_err();
    assert_eq!(err.rpc().unwrap().code, rm::RUN_UNKNOWN_CONFIG);

    // The edit form's checkbox: saving a file's configuration to Coqo,
    // renamed, moves it.
    let mut edited = configs.configs[0].spec.clone().unwrap();
    edited.name = "Served".into();
    let configs = client
        .request::<rm::Save>(SaveParams {
            workspace: ws.id.clone(),
            previous: Some("Serve".into()),
            config: edited,
            to_file: false,
        })
        .await
        .unwrap();
    assert_eq!(
        listed(&configs),
        [("Worker", RunSource::Coqo), ("Served", RunSource::Coqo)]
    );
    let text = std::fs::read_to_string(repo.join(".coqo/run.toml")).unwrap();
    assert!(!text.contains("Serve"), "{text}");
}

/// One project, configurations defined once (the maintainer's rule, ADR
/// 0066): one saved in Coqo from the main checkout is listed in a linked
/// worktree, and a run of it there resolves `cwd` and `${WORKTREE}`
/// against that worktree.
#[tokio::test]
async fn saved_configurations_are_the_projects_and_run_in_each_worktree() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let feature = env.worktree(&repo, "feature");
    let _daemon = env.start().await;
    let client = env.client().await;
    let main_ws = open(&client, &repo).await;
    let mut where_ = spec(
        "Where",
        // To a file, not the screen: these paths are long enough on macOS
        // that the screen wraps the line.
        "echo \"in $(pwd) for ${WORKTREE} with $AT\" > where.txt; echo written; sleep 30",
    );
    where_.cwd = Some("app".into());
    where_.env.insert("AT".into(), "${WORKTREE}/app".into());
    save(&client, &main_ws, where_, false).await;

    let ws = open(&client, &feature).await;
    let root = ws.roots[0].path.clone();
    let configs = client
        .request::<rm::Configs>(ConfigsParams {
            workspace: ws.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        listed(&configs),
        [("Serve", RunSource::File), ("Where", RunSource::Coqo)]
    );
    let run = client
        .request::<rm::Start>(RunParams {
            workspace: ws.id.clone(),
            config: "Where".into(),
        })
        .await
        .unwrap();
    let want = format!("in {root}/app for {root} with {root}/app");
    wait_for_output(&client, &run, "written").await;
    let wrote = std::fs::read_to_string(format!("{root}/app/where.txt")).unwrap();
    assert_eq!(wrote.trim_end(), want);
    client
        .request::<rm::Stop>(RunParams {
            workspace: ws.id.clone(),
            config: "Where".into(),
        })
        .await
        .unwrap();
}

/// A checkout without `.coqo/run.toml` (an old branch) lists the main
/// checkout's shared configurations.
#[tokio::test]
async fn a_checkout_without_the_shared_file_uses_the_main_checkouts() {
    let env = Env::new();
    let repo = env.repo(SERVE);
    let old = env.worktree(&repo, "old");
    git(&old, &["rm", "-q", ".coqo/run.toml"]);
    assert!(!old.join(".coqo/run.toml").exists());
    let _daemon = env.start().await;
    let client = env.client().await;
    let ws = open(&client, &old).await;
    trust(&client, &ws).await;
    let run = client.request::<rm::Start>(serve(&ws)).await.unwrap();
    let root = ws.roots[0].path.clone();
    wait_for_output(&client, &run, &format!("in {root}/app as hello-old")).await;
    client.request::<rm::Stop>(serve(&ws)).await.unwrap();
}

/// Stop `daemon` with `force` (a run keeps it busy) and wait for it.
async fn env_stop(env: &Env, mut daemon: Daemon) {
    env.client()
        .await
        .request::<Shutdown>(ShutdownParams { force: true })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while daemon.child.try_wait().unwrap().is_none() {
        assert!(tokio::time::Instant::now() < deadline, "coqod did not exit");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// The agents' run tools (#1320), through `coqod mcp` as an agent runs it.
// A real daemon mints session tokens only for agent sessions, so the
// bridge gets the daemon token, as in `mcp.rs`; the tools then act on the
// bridge's workspace, as they do for a session.

/// The agent's end of a `coqod mcp` process.
struct Agent {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
    next_id: u64,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Agent {
    /// `coqod mcp` for workspace `ws`, initialized.
    fn spawn(env: &Env, ws: &WorkspaceInfo) -> Self {
        let run = env.tmp.path().join("run");
        let token = coqo_client::RuntimeDir::open(&run)
            .unwrap()
            .unwrap()
            .read_token()
            .unwrap()
            .expect("a token file");
        let mut child = Command::new(COQOD)
            .args(["mcp", "--workspace", &ws.id.0, "--session", "s-agent"])
            .env(RUNTIME_DIR_ENV, &run)
            .env(coqo_client::SESSION_TOKEN_ENV, token.expose())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut agent = Self {
            stdin: child.stdin.take().unwrap(),
            stdout: std::io::BufReader::new(child.stdout.take().unwrap()),
            child,
            next_id: 1,
        };
        let init = agent.request(
            "initialize",
            serde_json::json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test-agent", "version": "0" },
            }),
        );
        assert_eq!(
            init["result"]["serverInfo"]["name"], "coqo-editor",
            "{init}"
        );
        agent.send(serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        agent
    }

    fn send(&mut self, message: serde_json::Value) {
        use std::io::Write as _;
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        use std::io::BufRead as _;
        let id = self.next_id;
        self.next_id += 1;
        self.send(
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
        );
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "stdout closed"
            );
            let message: serde_json::Value =
                serde_json::from_str(&line).expect("only MCP on stdout");
            if message["id"] == serde_json::json!(id) {
                return message;
            }
        }
    }

    /// Call `tool`: its text, and whether it is an error.
    fn call(&mut self, tool: &str, args: serde_json::Value) -> (String, bool) {
        let reply = self.request(
            "tools/call",
            serde_json::json!({ "name": tool, "arguments": args }),
        );
        let result = &reply["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (text, result["isError"].as_bool().unwrap_or(false))
    }

    fn tool_names(&mut self) -> Vec<String> {
        self.request("tools/list", serde_json::json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// The run of `config` in `ws`, as `run/list` reports it.
async fn listed_run(client: &Client, ws: &WorkspaceInfo, config: &str) -> Option<RunInfo> {
    client
        .request::<rm::List>(RunListParams {})
        .await
        .unwrap()
        .runs
        .into_iter()
        .find(|r| r.workspace == ws.id && r.config == config)
}

#[tokio::test]
async fn agents_start_wait_read_and_stop_a_run_through_coqod_mcp() {
    let env = Env::new();
    let daemon = env.start().await;
    let client = env.client().await;
    let repo = env.repo(SERVE);
    let ws = open(&client, &repo).await;
    let mut ready = spec(
        "Api",
        "echo booting; sleep 0.2; printf '\\033[32mlistening on %s\\033[0m\\n' \"$PORT\"; \
         while :; do sleep 0.1; done",
    );
    ready.ready = Some(r"listening on \d+".into());
    ready.port = true;
    save(&client, &ws, ready, false).await;

    let mut agent = Agent::spawn(&env, &ws);
    let names = agent.tool_names();
    for tool in [
        "run_list",
        "run_start",
        "run_stop",
        "run_logs",
        "run_wait_ready",
    ] {
        assert!(names.iter().any(|n| n == tool), "{tool} in {names:?}");
    }

    let (list, error) = agent.call("run_list", serde_json::json!({}));
    assert!(!error, "{list}");
    assert!(list.contains("Serve"), "{list}");
    assert!(list.contains("not trusted yet"), "{list}");
    assert!(list.contains("Api: `echo booting"), "{list}");
    assert!(list.contains("saved in Coqo"), "{list}");

    let (started, error) = agent.call("run_start", serde_json::json!({"config": "Api"}));
    assert!(!error, "{started}");
    let run = listed_run(&client, &ws, "Api").await.expect("a run");
    let port = run.port.expect("a port");
    assert!(
        started.contains(&format!("http://localhost:{port}")),
        "{started}"
    );
    let by = run.agent.expect("started by the agent");
    assert_eq!(by.session, "s-agent");

    let (waited, error) = agent.call("run_wait_ready", serde_json::json!({"config": "Api"}));
    assert!(!error, "{waited}");
    assert!(waited.contains(&format!("listening on {port}")), "{waited}");

    let (logs, error) = agent.call("run_logs", serde_json::json!({"config": "Api"}));
    assert!(!error, "{logs}");
    assert!(logs.contains("booting\nlistening on"), "{logs}");
    // Colours are gone from the text.
    assert!(!logs.contains('\u{1b}'), "{logs}");
    assert!(logs.contains("pass since: 2"), "{logs}");
    let (later, _) = agent.call("run_logs", serde_json::json!({"config": "Api", "since": 2}));
    assert!(later.contains("No new lines"), "{later}");

    // Starting it again leaves it running.
    let (again, error) = agent.call("run_start", serde_json::json!({"config": "Api"}));
    assert!(!error && again.contains("already running"), "{again}");
    assert_eq!(
        listed_run(&client, &ws, "Api").await.unwrap().terminal,
        run.terminal
    );

    let (stopped, error) = agent.call("run_stop", serde_json::json!({"config": "Api"}));
    assert!(!error && stopped.contains("Stopped Api"), "{stopped}");
    assert_eq!(
        listed_run(&client, &ws, "Api").await.unwrap().state,
        RunState::Stopped
    );

    drop(agent);
    env_stop(&env, daemon).await;
}

#[tokio::test]
async fn agents_never_run_an_untrusted_file_and_hear_why_a_run_ended() {
    let env = Env::new();
    let daemon = env.start().await;
    let client = env.client().await;
    let repo = env.repo(SERVE);
    let ws = open(&client, &repo).await;
    let mut fails = spec("Fails", "echo boom; exit 3");
    fails.ready = Some("never printed".into());
    save(&client, &ws, fails, false).await;
    let mut agent = Agent::spawn(&env, &ws);

    // The file's configuration waits for the user's trust; the agent
    // can't give it.
    let (refused, error) = agent.call("run_start", serde_json::json!({"config": "Serve"}));
    assert!(error, "{refused}");
    assert!(refused.contains("has not trusted"), "{refused}");
    assert!(refused.contains("Run button"), "{refused}");
    assert!(listed_run(&client, &ws, "Serve").await.is_none());
    let (restart, error) = agent.call(
        "run_start",
        serde_json::json!({"config": "Serve", "restart": true}),
    );
    assert!(error && restart.contains("has not trusted"), "{restart}");
    assert!(listed_run(&client, &ws, "Serve").await.is_none());

    // Once the user trusts it, the agent may run it.
    trust(&client, &ws).await;
    let (started, error) = agent.call("run_start", serde_json::json!({"config": "Serve"}));
    assert!(!error, "{started}");
    let (stopped, error) = agent.call("run_stop", serde_json::json!({"config": "Serve"}));
    assert!(!error, "{stopped}");

    // A run that exits before it is ready: the wait says so, with its
    // output.
    let (_, error) = agent.call("run_start", serde_json::json!({"config": "Fails"}));
    assert!(!error);
    let (waited, error) = agent.call(
        "run_wait_ready",
        serde_json::json!({"config": "Fails", "timeout_seconds": 20}),
    );
    assert!(error, "{waited}");
    assert!(waited.contains("exited with code 3"), "{waited}");
    assert!(waited.contains("boom"), "{waited}");

    // Unknown names list the ones there are; another worktree is out of
    // a session's reach unless the orchestrator's scope says otherwise.
    let (unknown, error) = agent.call("run_logs", serde_json::json!({"config": "Nope"}));
    assert!(error && unknown.contains("has not run"), "{unknown}");
    let (unknown, error) = agent.call("run_start", serde_json::json!({"config": "Nope"}));
    assert!(
        error && unknown.contains("there are: Serve, Fails"),
        "{unknown}"
    );
    let (elsewhere, error) = agent.call(
        "run_list",
        serde_json::json!({"worktree": "/somewhere/else"}),
    );
    assert!(error && elsewhere.contains("own worktree"), "{elsewhere}");

    drop(agent);
    env_stop(&env, daemon).await;
}

// Detected suggestions (#1319).

#[tokio::test]
async fn detected_suggestions_are_read_only_until_saved_and_saving_keeps_the_files_comments() {
    let env = Env::new();
    let daemon = env.start().await;
    let client = env.client().await;
    let repo = env.repo(&format!("# the team's services\n{SERVE}"));
    std::fs::write(
        repo.join("app/package.json"),
        r#"{"scripts": {"dev": "vite", "test": "vitest"}}"#,
    )
    .unwrap();
    std::fs::write(repo.join("Procfile"), "worker: bin/worker\n").unwrap();
    let ws = open(&client, &repo).await;
    let detect = || async {
        client
            .request::<rm::Detect>(ConfigsParams {
                workspace: ws.id.clone(),
            })
            .await
            .unwrap()
            .suggestions
    };
    let found = detect().await;
    let names: Vec<&str> = found.iter().map(|s| s.spec.name.as_str()).collect();
    assert_eq!(names, ["worker", "app dev"]);
    let dev = found.iter().find(|s| s.spec.name == "app dev").unwrap();
    assert_eq!(dev.from, "app/package.json");
    assert_eq!(dev.spec.cwd.as_deref(), Some("app"));
    // Detecting saved and ran nothing.
    let configs = client
        .request::<rm::Configs>(ConfigsParams {
            workspace: ws.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(listed(&configs), [("Serve", RunSource::File)]);
    assert!(
        client
            .request::<rm::List>(RunListParams {})
            .await
            .unwrap()
            .runs
            .is_empty()
    );

    // Accepted into the repository's file: valid TOML, comment kept.
    let configs = save(&client, &ws, dev.spec.clone(), true).await;
    assert!(configs.problems.is_empty(), "{:?}", configs.problems);
    assert_eq!(
        listed(&configs),
        [("Serve", RunSource::File), ("app dev", RunSource::File)]
    );
    let text = std::fs::read_to_string(repo.join(".coqo/run.toml")).unwrap();
    assert!(text.starts_with("# the team's services\n"), "{text}");
    // Accepted in Coqo.
    let worker = found.iter().find(|s| s.spec.name == "worker").unwrap();
    save(&client, &ws, worker.spec.clone(), false).await;
    assert!(detect().await.is_empty());

    env_stop(&env, daemon).await;
}
