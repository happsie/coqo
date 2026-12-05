// SPDX-License-Identifier: Apache-2.0

//! `mods/*` against an in-process daemon (#924, ADR 0055): local mods
//! installed, listed, turned on with the right and a wrong consent hash, a
//! changed manifest needing consent again, turned off, removed with and
//! without their data, a broken lock, and session tokens refused. No mod
//! process runs yet (the host is #926): a mod that is on stays `starting`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use coqo_client::{DaemonPaths, connect};
use coqo_protocol::daemon::{Shutdown, ShutdownParams};
use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::{
    self as mm, EnableParams, GitSource, IdParams, InspectParams, InstallParams, ListParams,
    LocalSource, ModInfo, ModProblems, ModSource, ModState, ModsChanged, RemoveParams,
};
use coqo_protocol::{Client, ClientConfig, Method as _, ProtocolError, SessionToken, Topic as _};
use coqo_storage::DataDirs;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::task::JoinHandle;

const TIMEOUT: Duration = Duration::from_secs(10);

const MANIFEST: &str = r#"
api = 1
id = "me.scratchpad"
name = "Scratchpad"
version = "0.1.0"
description = "Notes beside the code."
run = ["node", "main.js"]

[permissions]
coqo = ["workspace.read"]
network = ["notes.example"]

[[tabs]]
id = "notes"
title = "Notes"
icon = "file-text"

[[panes]]
id = "recent"
title = "Recent notes"
order = 20

[[commands]]
id = "open"
title = "Scratchpad: Open"
tab = "notes"

[[status_items]]
id = "count"
side = "end"

[[tools]]
name = "list_notes"
description = "List the notes."
input_schema = { type = "object" }
"#;

/// A temporary data directory, config and mod folders, and the daemon on
/// them, in-process (so the test can mint a session token).
struct Env {
    tmp: TempDir,
}

struct Daemon {
    client: Client,
    paths: DaemonPaths,
    auth: coqod::auth::Auth,
    serving: JoinHandle<anyhow::Result<()>>,
}

impl Env {
    fn new() -> Self {
        Self {
            tmp: tempfile::tempdir().unwrap(),
        }
    }

    fn data(&self) -> PathBuf {
        self.tmp.path().join("data")
    }

    fn lock_path(&self) -> PathBuf {
        self.data().join("mods").join("installed.toml")
    }

    /// A mod folder `name` with `manifest`, canonical.
    fn mod_folder(&self, name: &str, manifest: &str) -> PathBuf {
        let dir = self.tmp.path().join("mods").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("coqo-mod.toml"), manifest).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    async fn start(&self) -> Daemon {
        let paths = DaemonPaths::at(self.tmp.path().join("run"));
        let lock = coqod::daemon::acquire(&paths).unwrap();
        let auth = lock.auth().clone();
        let listener = coqod::daemon::bind(&paths).unwrap();
        let policy = coqod::IdlePolicy {
            stop_services_after: None,
            exit_after: None,
        };
        let serving = tokio::spawn(coqod::daemon::serve_with(
            paths.clone(),
            DataDirs::at(self.data()),
            policy,
            lock,
            listener,
            coqod::workspace::Trash::Folder(self.tmp.path().join("trash")),
            self.tmp.path().join("config"),
        ));
        let (client, _) = connect(&paths, ClientConfig::new("coqod-mods-tests", "test"))
            .await
            .unwrap();
        Daemon {
            client,
            paths,
            auth,
            serving,
        }
    }
}

impl Daemon {
    async fn stop(self) {
        self.client
            .request::<Shutdown>(ShutdownParams { force: true })
            .await
            .unwrap();
        tokio::time::timeout(TIMEOUT, self.serving)
            .await
            .expect("the daemon stops")
            .unwrap()
            .unwrap();
    }

    async fn list(&self) -> mm::ModsList {
        self.client
            .request::<mm::List>(ListParams {})
            .await
            .unwrap()
    }

    async fn only(&self) -> ModInfo {
        let list = self.list().await;
        assert_eq!(list.lock_problem, None);
        assert_eq!(list.mods.len(), 1, "{:?}", list.mods);
        list.mods.into_iter().next().unwrap()
    }

    async fn install(
        &self,
        dir: &Path,
        enable: bool,
        hash: Option<&str>,
    ) -> Result<ModInfo, ProtocolError> {
        self.client
            .request::<mm::Install>(InstallParams {
                source: local(dir),
                enable,
                consent_sha256: hash.map(str::to_owned),
            })
            .await
    }

    async fn enable(&self, id: &str, hash: &str) -> Result<ModInfo, ProtocolError> {
        self.client
            .request::<mm::Enable>(EnableParams {
                id: id.into(),
                consent_sha256: hash.into(),
            })
            .await
    }

    async fn remove(&self, id: &str, keep_data: bool) -> Result<(), ProtocolError> {
        self.client
            .request::<mm::Remove>(RemoveParams {
                id: id.into(),
                keep_data,
            })
            .await
    }
}

fn local(dir: &Path) -> ModSource {
    ModSource::Local(LocalSource {
        path: dir.to_str().unwrap().to_owned(),
    })
}

fn code<T: std::fmt::Debug>(result: &Result<T, ProtocolError>) -> Option<i64> {
    match result {
        Ok(v) => panic!("expected an error, got {v:?}"),
        Err(e) => e.rpc().map(|e| e.code),
    }
}

fn hash_of(info: &ModInfo) -> String {
    info.consent
        .as_ref()
        .expect("consent info")
        .consent_sha256
        .clone()
}

/// The next `mods/changes` event.
async fn next_change(changes: &mut coqo_protocol::Subscription<mm::Changes>) -> ModsChanged {
    tokio::time::timeout(TIMEOUT, changes.next())
        .await
        .expect("a mods/changes event")
        .expect("the subscription is open")
        .unwrap()
        .event
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_mod_is_installed_listed_and_turned_on_and_off() {
    let env = Env::new();
    let dir = env.mod_folder("scratchpad", MANIFEST);
    let d = env.start().await;
    assert_eq!(d.list().await, mm::ModsList::default());

    // Inspecting reads the manifest and installs nothing.
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: local(&dir),
        })
        .await
        .unwrap();
    assert_eq!(plan.id.as_deref(), Some("me.scratchpad"));
    assert_eq!(plan.version.as_deref(), Some("0.1.0"));
    assert!(!plan.installed);
    assert_eq!(plan.problems, vec![]);
    let consent = plan.consent.clone().unwrap();
    assert_eq!(consent.run, ["node", "main.js"]);
    assert_eq!(consent.folder, dir.to_str().unwrap());
    assert_eq!(consent.coqo, ["workspace.read"]);
    assert_eq!(consent.network, ["notes.example"]);
    assert_eq!(consent.tools[0].name, "list_notes");
    assert_eq!(consent.consent_sha256.len(), 64);
    assert!(!consent.granted);
    assert_eq!(d.list().await.mods, vec![]);

    // Installed, off.
    let mut changes = d
        .client
        .subscribe::<mm::Changes>(ListParams {}, None)
        .await
        .unwrap();
    let info = d.install(&dir, false, None).await.unwrap();
    assert_eq!(next_change(&mut changes).await.generation, 1);
    assert_eq!(info.id, "me.scratchpad");
    assert_eq!(info.name, "Scratchpad");
    assert_eq!(info.state, ModState::Off);
    assert_eq!(info.source, local(&dir));
    assert_eq!((info.pin.as_ref(), info.upstream.as_ref()), (None, None));
    assert_eq!(info.contributions.tabs[0].id, "notes");
    assert_eq!(info.contributions.panes[0].order, 20);
    assert_eq!(info.contributions.commands[0].tab.as_deref(), Some("notes"));
    assert_eq!(info.contributions.status_items[0].order, 500);
    assert_eq!(d.only().await, info);
    let hash = hash_of(&info);
    assert_eq!(hash, consent.consent_sha256);
    let lock = std::fs::read_to_string(env.lock_path()).unwrap();
    assert!(
        lock.contains("me.scratchpad") && !lock.contains("[mod.grant]"),
        "{lock}"
    );
    // `upstream` is on the wire, as null.
    let raw = d
        .client
        .request_raw(mm::List::NAME, Some(json!({})))
        .await
        .unwrap();
    assert_eq!(raw["mods"][0]["upstream"], Value::Null);

    // The same id again: refused.
    assert_eq!(
        code(&d.install(&dir, false, None).await),
        Some(mcodes::MOD_EXISTS)
    );

    // A wrong hash: refused, still off, nothing granted.
    let wrong = d.enable("me.scratchpad", &"0".repeat(64)).await;
    assert_eq!(code(&wrong), Some(mcodes::MOD_CONSENT_MISMATCH));
    assert_eq!(d.only().await.state, ModState::Off);
    assert!(!d.only().await.consent.unwrap().granted);
    assert_eq!(
        code(&d.enable("me.unknown", &hash).await),
        Some(mcodes::MOD_UNKNOWN)
    );

    // The right hash: on, granted, and (with no host yet) starting.
    let generation = next_change(&mut changes).await.generation;
    let on = d.enable("me.scratchpad", &hash).await.unwrap();
    assert!(next_change(&mut changes).await.generation > generation);
    assert_eq!(on.state, ModState::Starting);
    assert!(on.consent.as_ref().unwrap().granted);
    assert_eq!(d.only().await, on);
    let lock = std::fs::read_to_string(env.lock_path()).unwrap();
    assert!(
        lock.contains(&format!("consent_sha256 = \"{hash}\"")),
        "{lock}"
    );
    assert!(lock.contains("coqo = [\"workspace.read\"]"), "{lock}");

    // Off: the grant is kept.
    let off = d
        .client
        .request::<mm::Disable>(IdParams {
            id: "me.scratchpad".into(),
        })
        .await
        .unwrap();
    assert_eq!(off.state, ModState::Off);
    assert!(off.consent.unwrap().granted);
    assert!(
        std::fs::read_to_string(env.lock_path())
            .unwrap()
            .contains(&hash)
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_manifest_needs_consent_again() {
    let env = Env::new();
    let dir = env.mod_folder("scratchpad", MANIFEST);
    let d = env.start().await;
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: local(&dir),
        })
        .await
        .unwrap();
    let first = plan.consent.unwrap().consent_sha256;
    // Installed and turned on in one go, with the hash the dialog showed.
    let info = d.install(&dir, true, Some(&first)).await.unwrap();
    assert_eq!(info.state, ModState::Starting);

    // A new name and version need no fresh consent: across a restart it
    // starts again.
    std::fs::write(
        dir.join("coqo-mod.toml"),
        MANIFEST
            .replace("\"Scratchpad\"", "\"Scratchpad 2\"")
            .replace("0.1.0", "0.2.0"),
    )
    .unwrap();
    d.stop().await;
    let d = env.start().await;
    let info = d.only().await;
    assert_eq!(
        (info.name.as_str(), info.version.as_str()),
        ("Scratchpad 2", "0.2.0")
    );
    assert_eq!(info.state, ModState::Starting);
    assert_eq!(hash_of(&info), first);

    // A new permission does: after a restart it is not started.
    let more = MANIFEST.replace(
        "coqo = [\"workspace.read\"]",
        "coqo = [\"workspace.read\", \"workspace.write\"]",
    );
    std::fs::write(dir.join("coqo-mod.toml"), &more).unwrap();
    d.stop().await;
    let d = env.start().await;
    let info = d.only().await;
    assert_eq!(info.state, ModState::NeedsConsent);
    let consent = info.consent.clone().unwrap();
    assert!(!consent.granted);
    assert_eq!(consent.coqo, ["workspace.read", "workspace.write"]);
    let second = consent.consent_sha256;
    assert_ne!(second, first);
    // The old hash is refused; the new one turns it on.
    assert_eq!(
        code(&d.enable("me.scratchpad", &first).await),
        Some(mcodes::MOD_CONSENT_MISMATCH)
    );
    let on = d.enable("me.scratchpad", &second).await.unwrap();
    assert_eq!(on.state, ModState::Starting);

    // Changed while it runs: turning it on with the hash the user last saw
    // reads the manifest again, refuses, and stops it.
    std::fs::write(
        dir.join("coqo-mod.toml"),
        MANIFEST.replace("\"main.js\"", "\"other.js\""),
    )
    .unwrap();
    assert_eq!(
        code(&d.enable("me.scratchpad", &second).await),
        Some(mcodes::MOD_CONSENT_MISMATCH)
    );
    let info = d.only().await;
    assert_eq!(info.state, ModState::NeedsConsent);
    assert_eq!(info.consent.unwrap().run, ["node", "other.js"]);

    // A manifest broken by hand: failed, with its problems.
    std::fs::write(
        dir.join("coqo-mod.toml"),
        MANIFEST.replace("api = 1", "api = \"one\""),
    )
    .unwrap();
    let broken = d.enable("me.scratchpad", &second).await;
    assert_eq!(code(&broken), Some(mcodes::MOD_INVALID));
    let info = d.only().await;
    assert_eq!(info.state, ModState::Failed);
    assert_eq!(info.problems[0].field, "api");
    assert!(info.message.unwrap().contains("api"));
    assert_eq!(info.consent, None);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_deletes_the_data_unless_kept() {
    let env = Env::new();
    let a = env.mod_folder("a", &MANIFEST.replace("me.scratchpad", "me.a"));
    let b = env.mod_folder("b", &MANIFEST.replace("me.scratchpad", "me.b"));
    let d = env.start().await;
    let info = d.install(&a, false, None).await.unwrap();
    d.enable("me.a", &hash_of(&info)).await.unwrap();
    d.install(&b, false, None).await.unwrap();
    let data = |id: &str| env.data().join("mod-data").join(id);
    for id in ["me.a", "me.b"] {
        std::fs::create_dir_all(data(id)).unwrap();
        std::fs::write(data(id).join("notes.json"), "{}").unwrap();
    }
    assert_eq!(d.list().await.mods.len(), 2);

    d.remove("me.a", false).await.unwrap();
    assert!(!data("me.a").exists());
    d.remove("me.b", true).await.unwrap();
    assert!(data("me.b").join("notes.json").exists());
    assert_eq!(d.list().await.mods, vec![]);
    let lock = std::fs::read_to_string(env.lock_path()).unwrap();
    assert!(!lock.contains("me.a") && !lock.contains("me.b"), "{lock}");
    // The mods' own folders are never touched.
    assert!(a.join("coqo-mod.toml").exists() && b.join("coqo-mod.toml").exists());
    assert_eq!(
        code(&d.remove("me.a", false).await),
        Some(mcodes::MOD_UNKNOWN)
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_sources_install_nothing() {
    let env = Env::new();
    let d = env.start().await;
    let git = ModSource::Git(GitSource {
        url: "https://github.com/acme/mod.git".into(),
        reference: None,
        subdir: None,
    });
    let inspect = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: git.clone(),
        })
        .await;
    assert_eq!(code(&inspect), Some(mcodes::MOD_INVALID));
    let install = d
        .client
        .request::<mm::Install>(InstallParams {
            source: git,
            enable: false,
            consent_sha256: None,
        })
        .await;
    assert_eq!(code(&install), Some(mcodes::MOD_INVALID));

    let relative = ModSource::Local(LocalSource {
        path: "mods/a".into(),
    });
    let r = d
        .client
        .request::<mm::Inspect>(InspectParams { source: relative })
        .await;
    assert_eq!(code(&r), Some(mcodes::MOD_INVALID));
    let empty = env.tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let r = d.install(&empty, false, None).await;
    assert_eq!(code(&r), Some(mcodes::MOD_INVALID));
    assert!(r.unwrap_err().to_string().contains("no coqo-mod.toml"));

    // A manifest with errors: every problem comes back as `data`; inspect
    // shows them too.
    let bad = env.mod_folder(
        "bad",
        &MANIFEST
            .replace("me.scratchpad", "Bad")
            .replace("\"workspace.read\"", "\"root\""),
    );
    let e = d.install(&bad, false, None).await.unwrap_err();
    let rpc = e.rpc().unwrap();
    assert_eq!(rpc.code, mcodes::MOD_INVALID);
    let data: ModProblems = serde_json::from_value(rpc.data.clone().unwrap()).unwrap();
    let fields: Vec<_> = data.problems.iter().map(|p| p.field.as_str()).collect();
    assert_eq!(fields, ["id", "permissions.coqo[0]"]);
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: local(&bad),
        })
        .await
        .unwrap();
    assert_eq!((plan.id, plan.consent), (None, None));
    assert_eq!(plan.problems.len(), 2);

    // Turning on at install without the hash: nothing is installed.
    let good = env.mod_folder("good", MANIFEST);
    let r = d.install(&good, true, None).await;
    assert_eq!(code(&r), Some(mcodes::MOD_CONSENT_MISMATCH));
    assert_eq!(d.list().await.mods, vec![]);
    assert!(!env.lock_path().exists());
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broken_lock_starts_nothing_and_is_reported() {
    let env = Env::new();
    let dir = env.mod_folder("scratchpad", MANIFEST);
    let hash = coqo_mods::consent_sha256(&coqo_mods::manifest::parse(MANIFEST).manifest.unwrap());
    let good = format!(
        "version = 1\n[[mod]]\nid = \"me.scratchpad\"\nenabled = true\n\
         [mod.source]\nlocal = \"{}\"\n\
         [mod.grant]\nconsent_sha256 = \"{hash}\"\ncoqo = [\"workspace.read\"]\ngranted_at = \"2026-12-05T09:00:00Z\"\n",
        dir.display()
    );
    std::fs::create_dir_all(env.lock_path().parent().unwrap()).unwrap();
    std::fs::write(env.lock_path(), format!("{good}[[mod]]\nid = 3\n")).unwrap();

    let d = env.start().await;
    let list = d.list().await;
    assert_eq!(list.mods, vec![]);
    let problem = list.lock_problem.expect("the lock's problem");
    assert!(
        problem.contains("installed.toml") && problem.contains("mod[1].id"),
        "{problem}"
    );
    // Nothing changes while it is broken, and the file is left alone.
    let other = env.mod_folder("other", &MANIFEST.replace("me.scratchpad", "me.other"));
    assert_eq!(
        code(&d.install(&other, false, None).await),
        Some(mcodes::MOD_INVALID)
    );
    assert_eq!(
        code(&d.enable("me.scratchpad", &hash).await),
        Some(mcodes::MOD_INVALID)
    );
    assert!(
        std::fs::read_to_string(env.lock_path())
            .unwrap()
            .ends_with("id = 3\n")
    );

    // Fixed by hand: read again, and the mod starts.
    let mut changes = d
        .client
        .subscribe::<mm::Changes>(ListParams {}, None)
        .await
        .unwrap();
    std::fs::write(env.lock_path(), &good).unwrap();
    let info = d.only().await;
    assert_eq!(info.state, ModState::Starting);
    assert!(info.consent.unwrap().granted);
    next_change(&mut changes).await;
    d.stop().await;
}

/// A session token (what an agent's `coqod mcp` gets) reaches none of
/// `mods/*`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_tokens_are_forbidden() {
    let env = Env::new();
    let dir = env.mod_folder("scratchpad", MANIFEST);
    let d = env.start().await;
    d.install(&dir, false, None).await.unwrap();
    let token: SessionToken = d
        .auth
        .issue_ticket("ws-a", "session-1", coqod::auth::TICKET_TTL)
        .unwrap();
    let mut config = ClientConfig::new("coqod-mods-tests", "test");
    config.token = Some(token);
    let (agent, _) = connect(&d.paths, config).await.unwrap();
    let id = json!({ "id": "me.scratchpad" });
    let source = json!({ "source": { "local": { "path": dir.to_str().unwrap() } } });
    for (name, params) in [
        (mm::List::NAME, json!({})),
        (mm::Inspect::NAME, source.clone()),
        (mm::Install::NAME, source),
        (
            mm::Enable::NAME,
            json!({ "id": "me.scratchpad", "consentSha256": "x" }),
        ),
        (mm::Disable::NAME, id.clone()),
        (mm::Remove::NAME, id),
    ] {
        let e = agent.request_raw(name, Some(params)).await.unwrap_err();
        assert_eq!(
            e.rpc().map(|e| e.code),
            Some(coqo_protocol::codes::FORBIDDEN),
            "{name}: {e}"
        );
    }
    let e = agent
        .subscribe::<mm::Changes>(ListParams {}, None)
        .await
        .unwrap_err();
    assert_eq!(
        e.rpc().map(|e| e.code),
        Some(coqo_protocol::codes::FORBIDDEN),
        "{}: {e}",
        mm::Changes::NAME
    );
    // Nothing changed.
    assert_eq!(d.only().await.state, ModState::Off);
    drop(agent);
    d.stop().await;
}
