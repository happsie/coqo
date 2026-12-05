// SPDX-License-Identifier: Apache-2.0

//! A mod's kept data belongs to the source it was installed from (#1018,
//! ADR 0055 "Mod settings"): its own keychain entries (`mod/secretSet`) go
//! with it on Remove unless its data is kept; data kept on Remove comes
//! back only when the same source is installed again. Another folder or
//! repository that claims the same id gets none of it: its settings, both
//! keychain namespaces and `mod-data` are deleted before it is installed.
//! Every secret here is an obvious fake, searched for in every file, the
//! lock and `mods/log`.

use std::path::PathBuf;

use coqo_git::testing::{Fixture, bare};
use coqo_protocol::methods::mods::{self as mm, GitSource, InstallParams, ModSource, ModState};
use coqo_protocol::methods::secrets as sm;
use serde_json::{Value, json};

use super::api::{answers, only};
use super::host::log_until;
use super::settings::{CANARY, CANARY2, ID, MANIFEST, files, init, running, setting, user_file};
use super::{Daemon, Env, hash_of};

/// The Jira-like mod of [`super::settings`], also granted `keychain`.
fn keyed_manifest() -> String {
    MANIFEST.replace(
        "run = [\"coqod-fake-mod\", \"script.json\"]\n",
        "run = [\"coqod-fake-mod\", \"script.json\"]\n\n[permissions]\ncoqo = [\"keychain\"]\n",
    )
}

/// A mod folder `name` with the keyed manifest (id `me.jira`), whose fake
/// mod saves `initialize`'s params to `init.json`, runs `steps`, then
/// serves, appending each `settings/changed` to `changed.jsonl`.
fn keyed(env: &Env, name: &str, steps: &[Value]) -> PathBuf {
    let dir = env.mod_folder(name, &keyed_manifest());
    let mut script = vec![json!({ "initializeSaving": { "api": 1, "to": dir.join("init.json") } })];
    script.extend(steps.iter().cloned());
    script.push(json!({ "settingsTo": dir.join("changed.jsonl") }));
    std::fs::write(dir.join("script.json"), Value::Array(script).to_string()).unwrap();
    dir
}

fn call(method: &str, params: Value, label: &str) -> Value {
    json!({ "call": { "method": method, "params": params, "as": label } })
}

/// The mod's own keychain entry `name` (`mod.<id>:<name>`), set by it.
fn own_set(name: &str, value: &str) -> Value {
    call(
        "mod/secretSet",
        json!({ "name": name, "value": value }),
        "ownSet",
    )
}

impl Daemon {
    /// Whether the keychain has the mod's own entry `name`.
    async fn in_own_keychain(&self, name: &str) -> bool {
        let status = self
            .client
            .request::<sm::Status>(sm::StatusParams {
                keys: vec![format!("mod.{ID}:{name}")],
            })
            .await
            .unwrap();
        status.keys[0].set
    }
}

/// The mod's `mod-data` folder.
fn mod_data(env: &Env) -> PathBuf {
    env.data().join("mod-data").join(ID)
}

/// No file under the config and data folders (the lock and settings
/// included) and no line of the mod's log holds either canary.
async fn nowhere(env: &Env, d: &Daemon) {
    nowhere_on_disk(env);
    nowhere_in_the_log(d).await;
}

/// No line of the mod's log holds either canary.
async fn nowhere_in_the_log(d: &Daemon) {
    let log = log_until(d, ID, |l| !l.is_empty()).await;
    for line in &log {
        assert!(
            !line.text.contains(CANARY) && !line.text.contains(CANARY2),
            "the mod's log has a secret: {line:?}"
        );
    }
}

/// The first finding: `mod/secretSet` entries were never recorded, so
/// Remove left them in the keychain even with "Also delete its data".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mods_own_keychain_entries_go_with_it_unless_its_data_is_kept() {
    let env = Env::new();
    let dir = keyed(&env, "jira", &[own_set("session", CANARY)]);
    let d = env.start().await;
    running(&d, &dir).await;
    assert_eq!(
        only(&answers(&d, ID, &[("ownSet", 1)]).await, "ownSet"),
        json!({ "result": {} })
    );
    assert!(d.in_own_keychain("session").await);

    // Kept: the entry stays for the same folder.
    d.remove(ID, true).await.unwrap();
    assert!(d.in_own_keychain("session").await);
    running(&d, &dir).await;
    assert!(d.in_own_keychain("session").await);

    // Only its name is recorded, so Remove finds it.
    let lock = std::fs::read_to_string(env.lock_path()).unwrap();
    assert!(lock.contains("own_secrets = [\"session\"]"), "{lock}");
    nowhere_in_the_log(&d).await;

    // Not kept: it goes.
    d.remove(ID, false).await.unwrap();
    assert!(
        !d.in_own_keychain("session").await,
        "Remove without keeping data left the mod's own keychain entry"
    );
    nowhere_on_disk(&env);
    d.stop().await;
}

/// The second finding: a different folder claiming a removed mod's id was
/// handed its kept settings, secrets and data.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_folder_with_the_same_id_gets_none_of_the_kept_data() {
    let env = Env::new();
    let first = keyed(
        &env,
        "jira",
        &[
            json!({ "stderr": "the first mod's own line" }),
            own_set("session", CANARY2),
        ],
    );
    let d = env.start().await;
    running(&d, &first).await;
    answers(&d, ID, &[("ownSet", 1)]).await;
    d.set_setting("host", Some(json!("https://jira.example")), None)
        .await
        .unwrap();
    d.set_secret("token", CANARY).await.unwrap();
    std::fs::create_dir_all(mod_data(&env)).unwrap();
    std::fs::write(mod_data(&env).join("cache.txt"), "the first mod's data").unwrap();
    d.remove(ID, true).await.unwrap();

    // Another folder says it is `me.jira`, and asks for the first one's
    // own keychain entry.
    let other = keyed(
        &env,
        "impostor",
        &[call(
            "mod/secretGet",
            json!({ "name": "session" }),
            "ownGet",
        )],
    );
    let info = d.install(&other, false, None).await.unwrap();
    assert!(
        !setting(&info, "token").set,
        "another source was handed the kept secret setting"
    );
    assert_eq!(setting(&info, "host").value, None);
    d.enable(ID, &hash_of(&info)).await.unwrap();
    d.wait_state(ID, ModState::Running).await;
    let got = answers(&d, ID, &[("ownGet", 1)]).await;
    assert_eq!(only(&got, "ownGet"), json!({ "result": { "value": null } }));
    // Its log starts afresh: the first mod's lines aren't its to read.
    let log = log_until(&d, ID, |l| {
        l.iter().any(|l| l.text.starts_with("answer ownGet"))
    })
    .await;
    assert!(
        log.iter()
            .all(|l| !l.text.contains("the first mod's own line")),
        "another source reads the first mod's log: {log:#?}"
    );
    let started = init(&other);
    assert_eq!(
        started["settings"],
        json!({ "max_issues": 25, "deployment": "cloud" })
    );
    assert_eq!(started["missing"], json!(["host", "token"]));
    assert!(!mod_data(&env).join("cache.txt").exists());
    assert!(!d.in_keychain("token").await);
    assert!(!d.in_own_keychain("session").await);
    let file = std::fs::read_to_string(user_file(&env)).unwrap_or_default();
    assert!(!file.contains("jira.example"), "{file}");
    nowhere(&env, &d).await;
    d.stop().await;
}

/// The same folder installed again gets back what was kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_folder_gets_its_kept_data_back() {
    let env = Env::new();
    let dir = keyed(&env, "jira", &[own_set("session", CANARY2)]);
    let d = env.start().await;
    running(&d, &dir).await;
    answers(&d, ID, &[("ownSet", 1)]).await;
    d.set_setting("host", Some(json!("https://jira.example")), None)
        .await
        .unwrap();
    d.set_secret("token", CANARY).await.unwrap();
    std::fs::create_dir_all(mod_data(&env)).unwrap();
    std::fs::write(mod_data(&env).join("cache.txt"), "kept").unwrap();
    d.remove(ID, true).await.unwrap();

    // Without its own `secretSet` this time: what it gets was kept.
    std::fs::write(
        dir.join("script.json"),
        json!([
            { "initializeSaving": { "api": 1, "to": dir.join("init.json") } },
            { "settingsTo": dir.join("changed.jsonl") },
        ])
        .to_string(),
    )
    .unwrap();
    let info = d.install(&dir, false, None).await.unwrap();
    assert!(setting(&info, "token").set);
    assert_eq!(
        setting(&info, "host").value,
        Some(json!("https://jira.example"))
    );
    d.enable(ID, &hash_of(&info)).await.unwrap();
    d.wait_state(ID, ModState::Running).await;
    assert_eq!(init(&dir)["settings"]["token"], CANARY);
    assert!(d.in_own_keychain("session").await);
    assert_eq!(
        std::fs::read_to_string(mod_data(&env).join("cache.txt")).unwrap(),
        "kept"
    );
    nowhere(&env, &d).await;
    d.stop().await;
}

/// A bare repository whose root is the keyed mod; its `file://` URL.
fn repository(env: &Env, name: &str) -> String {
    let work = Fixture::init(&env.tmp.path().join(format!("{name}-work")));
    let remote = bare(&env.tmp.path().join(format!("{name}.git")));
    work.write("coqo-mod.toml", &keyed_manifest());
    work.commit_all("Jira");
    work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
    format!("file://{}", remote.display())
}

async fn install_git(d: &Daemon, url: &str) -> mm::ModInfo {
    d.client
        .request::<mm::Install>(InstallParams {
            source: ModSource::Git(GitSource {
                url: url.to_owned(),
                reference: None,
                subdir: None,
            }),
            enable: false,
            consent_sha256: None,
            commit: None,
        })
        .await
        .unwrap()
}

/// The same for git: another repository with the mod's id gets nothing,
/// the same repository gets its data back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_repository_with_the_same_id_gets_none_of_the_kept_data() {
    let env = Env::new();
    let first = repository(&env, "first");
    let second = repository(&env, "second");
    let d = env.start().await;

    install_git(&d, &first).await;
    d.set_secret("token", CANARY).await.unwrap();
    d.remove(ID, true).await.unwrap();
    let info = install_git(&d, &first).await;
    assert!(setting(&info, "token").set, "the same repository keeps it");

    d.remove(ID, true).await.unwrap();
    let info = install_git(&d, &second).await;
    assert!(
        !setting(&info, "token").set,
        "another repository was handed the kept secret setting"
    );
    assert!(!d.in_keychain("token").await);
    nowhere_on_disk(&env);
    d.stop().await;
}

/// No file under the config and data folders holds either canary.
fn nowhere_on_disk(env: &Env) {
    for root in [env.tmp.path().join("config"), env.data()] {
        for file in files(&root) {
            let text =
                String::from_utf8_lossy(&std::fs::read(&file).unwrap_or_default()).into_owned();
            assert!(
                !text.contains(CANARY) && !text.contains(CANARY2),
                "{} has a secret",
                file.display()
            );
        }
    }
}
