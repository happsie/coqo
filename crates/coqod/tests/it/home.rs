// SPDX-License-Identifier: Apache-2.0

//! Home (ADR 0057, #987) against the real `coqod`: the one Home workspace
//! is there from start-up, survives restarts without a second one, can't
//! be removed, follows the `home.folder` setting and is never in a project.
//! Each test has its own data, runtime and config folders.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use coqo_client::{CONFIG_DIR_ENV, DATA_DIR_ENV, DaemonPaths, RUNTIME_DIR_ENV, connect};
use coqo_protocol::daemon::{Shutdown, ShutdownParams};
use coqo_protocol::methods::settings::{Set, SetParams};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Client, ClientConfig, codes};
use tempfile::TempDir;

const COQOD: &str = env!("CARGO_BIN_EXE_coqod");
const TIMEOUT: Duration = Duration::from_secs(10);

struct Env {
    tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        let env = Self {
            tmp: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(env.config()).unwrap();
        env
    }

    fn data(&self) -> PathBuf {
        self.tmp.path().join("data")
    }

    fn config(&self) -> PathBuf {
        self.tmp.path().join("config")
    }

    fn paths(&self) -> DaemonPaths {
        DaemonPaths::at(self.tmp.path().join("run"))
    }

    /// The user's `settings.toml`, before the daemon starts.
    fn settings(&self, toml: &str) {
        std::fs::write(self.config().join("settings.toml"), toml).unwrap();
    }

    async fn start(&self) -> Daemon {
        let child = Command::new(COQOD)
            .args(["--foreground", "--idle-exit", "5m"])
            .env(RUNTIME_DIR_ENV, self.tmp.path().join("run"))
            .env(DATA_DIR_ENV, self.data())
            .env(CONFIG_DIR_ENV, self.config())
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

    /// Stop `daemon` and wait until it has exited.
    async fn stop(&self, mut daemon: Daemon) {
        self.client()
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
    ClientConfig::new("coqod-home-tests", "test")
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

/// Every Home workspace the daemon lists (there must be one).
async fn homes(client: &Client) -> Vec<WorkspaceInfo> {
    client
        .request::<wsm::List>(())
        .await
        .unwrap()
        .workspaces
        .into_iter()
        .filter(|w| w.home)
        .collect()
}

/// The one Home workspace.
async fn home(client: &Client) -> WorkspaceInfo {
    let mut homes = homes(client).await;
    assert_eq!(homes.len(), 1, "exactly one Home: {homes:?}");
    homes.remove(0)
}

fn canonical(path: &Path) -> String {
    path.canonicalize().unwrap().to_str().unwrap().to_owned()
}

fn root_of(ws: &WorkspaceInfo) -> &str {
    assert_eq!(ws.roots.len(), 1, "{ws:?}");
    &ws.roots[0].path
}

#[tokio::test(flavor = "multi_thread")]
async fn home_is_there_from_start_up_and_stays_one_across_restarts() {
    let env = Env::new();
    let daemon = env.start().await;
    let client = env.client().await;
    let first = home(&client).await;
    // `<data dir>/home`, made by the daemon; never the data folder itself.
    let folder = env.data().join("home");
    assert!(folder.is_dir());
    assert_eq!(root_of(&first), canonical(&folder));
    assert_eq!(first.name, "Home");
    assert_eq!(first.project, None);
    // It doesn't open a window or come first among the recently opened.
    assert!(!first.open);
    env.stop(daemon).await;

    let daemon = env.start().await;
    let client = env.client().await;
    assert_eq!(home(&client).await, first);
    env.stop(daemon).await;

    let _daemon = env.start().await;
    assert_eq!(home(&env.client().await).await, first);
}

#[tokio::test(flavor = "multi_thread")]
async fn home_cant_be_removed() {
    let env = Env::new();
    let _daemon = env.start().await;
    let client = env.client().await;
    let before = home(&client).await;
    let err = client
        .request::<wsm::Remove>(WorkspaceParams {
            id: before.id.clone(),
        })
        .await
        .unwrap_err();
    let err = err.rpc().expect("an rpc error");
    assert_eq!(err.code, codes::INVALID_PARAMS);
    assert!(err.message.contains("Home can't be removed"), "{err:?}");
    assert_eq!(home(&client).await, before);
    assert!(env.data().join("home").is_dir());
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_home_folder_re_points_home() {
    let env = Env::new();
    let _daemon = env.start().await;
    let client = env.client().await;
    let before = home(&client).await;
    // Not there yet: the daemon makes it.
    let folder = env.tmp.path().join("orchestrate");
    client
        .request::<Set>(SetParams {
            key: "home.folder".into(),
            value: Some(folder.to_str().unwrap().into()),
            workspace: None,
        })
        .await
        .unwrap();
    eventually("Home to move to the new folder", || async {
        folder.is_dir()
            && homes(&client)
                .await
                .iter()
                .any(|w| w.roots.first().map(|r| r.path.as_str()) == Some(&canonical(&folder)))
    })
    .await;
    let after = home(&client).await;
    // The same workspace, so its chats stay its own.
    assert_eq!(after.id, before.id);
    assert_eq!(root_of(&after), canonical(&folder));
    assert_eq!(after.project, None);

    // Empty again: back to the default folder.
    client
        .request::<Set>(SetParams {
            key: "home.folder".into(),
            value: None,
            workspace: None,
        })
        .await
        .unwrap();
    let default = canonical(&env.data().join("home"));
    eventually("Home to move back", || async {
        homes(&client)
            .await
            .iter()
            .any(|w| w.roots.first().map(|r| r.path.as_str()) == Some(&default))
    })
    .await;
    assert_eq!(home(&client).await.id, before.id);
}

/// A home folder inside a repository (a dotfiles repo, say) never joins
/// that repository's project, at start-up, when opened, or after a
/// restart, while an ordinary workspace there does.
#[tokio::test(flavor = "multi_thread")]
async fn a_home_folder_inside_a_repository_is_in_no_project() {
    let env = Env::new();
    let repo = env.tmp.path().join("dotfiles");
    // A repository as far as project detection goes: it only reads files.
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let folder = repo.join("coqo-home");
    env.settings(&format!(
        "[home]\nfolder = {:?}\n",
        folder.to_str().unwrap()
    ));
    let daemon = env.start().await;
    let client = env.client().await;
    let first = home(&client).await;
    assert_eq!(root_of(&first), canonical(&folder));
    assert_eq!(first.project, None);

    // Opening its folder opens Home, still in no project.
    let opened = client
        .request::<wsm::Open>(OpenParams {
            path: Some(folder.to_str().unwrap().into()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    assert_eq!(opened.id, first.id);
    assert!(opened.home);
    assert_eq!(opened.project, None);
    // An ordinary workspace in the repository is in its project.
    let ordinary = client
        .request::<wsm::Open>(OpenParams {
            path: Some(repo.to_str().unwrap().into()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    assert!(!ordinary.home);
    assert!(ordinary.project.is_some(), "{ordinary:?}");
    env.stop(daemon).await;

    // The daemon looks at every workspace's project again as it starts.
    let _daemon = env.start().await;
    let client = env.client().await;
    let again = home(&client).await;
    assert_eq!(again.id, first.id);
    assert_eq!(again.project, None);
}
