// SPDX-License-Identifier: Apache-2.0

//! A mod's own settings (#944, ADR 0055 "Mod settings") with
//! `coqod-fake-mod`: values round-trip through the user's `settings.toml`
//! under `[mods."<id>"]`, a workspace's file can't set them, bad values are
//! refused; secrets go to the keychain only (set, replaced, cleared) and
//! are found in no file, lock, log or `mods/*` answer; the mod gets them in
//! `initialize` and `settings/changed`; removing the mod deletes both
//! unless its data is kept. Every wait is on `mods/changes` or the fake
//! mod's `settings/changed <n>` line on `mods/log`.

use std::path::{Path, PathBuf};

use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::{
    self as mm, ModInfo, ModLogSource, ModSetting, ModState, SecretSettingParams,
    SecretSettingResult, SettingKeyParams,
};
use coqo_protocol::methods::secrets as sm;
use coqo_protocol::methods::settings::{self as setm, GetParams, SetParams};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams};
use coqo_protocol::{Method as _, NotificationMethod as _, ProtocolError, Secret};
use serde_json::{Value, json};

use super::host::log_until;
use super::{Daemon, Env, code, hash_of};

pub(super) const ID: &str = "me.jira";
/// An obviously fake token: searched for everywhere it must not be.
pub(super) const CANARY: &str = "fake-token-canary-7c1e0b-not-a-real-secret";
pub(super) const CANARY2: &str = "fake-token-canary-2-9d4a11-not-a-real-secret";

pub(super) const MANIFEST: &str = r#"
api = 1
id = "me.jira"
name = "Jira"
version = "0.1.0"
description = "Your Jira issues beside the code."
run = ["coqod-fake-mod", "script.json"]

[[settings]]
key = "host"
title = "Jira host"
type = "string"
https = true
required = true
placeholder = "https://acme.atlassian.net"

[[settings]]
key = "token"
title = "Personal access token"
type = "secret"
required = true

[[settings]]
key = "project"
title = "Default project"
type = "string"
pattern = "^[A-Z][A-Z0-9]{1,9}$"

[[settings]]
key = "max_issues"
title = "Issues to show"
type = "number"
default = 25
min = 1
max = 200
integer = true

[[settings]]
key = "deployment"
title = "Deployment"
type = "select"
options = ["cloud", "server"]
default = "cloud"
"#;

/// The Jira-like mod's folder; its fake mod saves `initialize`'s params to
/// `init.json` and appends each `settings/changed` to `changed.jsonl`, both
/// in its own folder (outside the daemon's config and data folders).
fn jira(env: &Env) -> PathBuf {
    let dir = env.mod_folder("jira", MANIFEST);
    let script = json!([
        { "initializeSaving": { "api": 1, "to": dir.join("init.json") } },
        { "settingsTo": dir.join("changed.jsonl") },
    ]);
    std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
    dir
}

fn key(setting: &str) -> String {
    format!("mods.\"{ID}\".{setting}")
}

pub(super) fn user_file(env: &Env) -> PathBuf {
    env.tmp.path().join("config").join("settings.toml")
}

impl Daemon {
    pub(super) async fn set_setting(
        &self,
        setting: &str,
        value: Option<Value>,
        workspace: Option<wsm::WorkspaceId>,
    ) -> Result<setm::SetResult, ProtocolError> {
        self.client
            .request::<setm::Set>(SetParams {
                key: key(setting),
                value,
                workspace,
            })
            .await
    }

    pub(super) async fn set_secret(
        &self,
        setting: &str,
        value: &str,
    ) -> Result<SecretSettingResult, ProtocolError> {
        self.client
            .request::<mm::SetSecretSetting>(SecretSettingParams {
                id: ID.into(),
                key: setting.into(),
                value: Secret::new(value),
            })
            .await
    }

    async fn clear_secret(&self, setting: &str) -> Result<SecretSettingResult, ProtocolError> {
        self.client
            .request::<mm::ClearSecretSetting>(SettingKeyParams {
                id: ID.into(),
                key: setting.into(),
            })
            .await
    }

    /// Whether the keychain has the mod's secret setting `setting`.
    pub(super) async fn in_keychain(&self, setting: &str) -> bool {
        let status = self
            .client
            .request::<sm::Status>(sm::StatusParams {
                keys: vec![format!("mod-setting.{ID}:{setting}")],
            })
            .await
            .unwrap();
        status.keys[0].set
    }

    /// The mod's info once `check` holds for it, on `mods/changes`.
    async fn wait_info(&self, check: impl Fn(&ModInfo) -> bool) -> ModInfo {
        let mut changes = self
            .client
            .subscribe::<mm::Changes>(mm::ListParams {}, None)
            .await
            .unwrap();
        loop {
            let info = self.list().await.mods.into_iter().find(|m| m.id == ID);
            if let Some(info) = info.filter(|m| check(m)) {
                return info;
            }
            let Ok(next) =
                tokio::time::timeout(super::TIMEOUT, futures_util::StreamExt::next(&mut changes))
                    .await
            else {
                panic!("{ID} never got there: {:#?}", self.list().await);
            };
            next.expect("the subscription is open").unwrap();
        }
    }
}

/// Install the mod and turn it on; it is running.
pub(super) async fn running(d: &Daemon, dir: &Path) {
    let info = d.install(dir, false, None).await.unwrap();
    d.enable(ID, &hash_of(&info)).await.unwrap();
    d.wait_state(ID, ModState::Running).await;
}

pub(super) fn setting<'a>(info: &'a ModInfo, key: &str) -> &'a ModSetting {
    info.contributions
        .settings
        .iter()
        .find(|s| s.key == key)
        .unwrap_or_else(|| panic!("no setting {key}: {info:#?}"))
}

/// The `n`th `settings/changed` the mod's processes got (from 1), once it
/// got it.
async fn changed(d: &Daemon, dir: &Path, n: usize) -> Value {
    let line = format!("settings/changed {n}");
    log_until(d, ID, |lines| lines.iter().any(|l| l.text == line)).await;
    let text = std::fs::read_to_string(dir.join("changed.jsonl")).unwrap();
    let nth = text.lines().nth(n - 1).expect("the line the mod wrote");
    serde_json::from_str(nth).unwrap()
}

pub(super) fn init(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("init.json")).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn values_round_trip_through_the_user_settings_file_and_reach_the_mod() {
    let env = Env::new();
    let dir = jira(&env);
    std::fs::create_dir_all(user_file(&env).parent().unwrap()).unwrap();
    std::fs::write(user_file(&env), "# mine\n").unwrap();
    let d = env.start().await;
    running(&d, &dir).await;

    // Declared, nothing set: the required ones are missing.
    let info = d.only().await;
    let keys: Vec<_> = info
        .contributions
        .settings
        .iter()
        .map(|s| s.key.as_str())
        .collect();
    assert_eq!(
        keys,
        ["host", "token", "project", "max_issues", "deployment"]
    );
    assert!(setting(&info, "host").missing && setting(&info, "token").missing);
    assert!(!setting(&info, "max_issues").missing);
    assert_eq!(setting(&info, "max_issues").default, Some(json!(25)));
    // `initialize` has the defaults and what is missing.
    let first = init(&dir);
    assert_eq!(
        first["settings"],
        json!({ "max_issues": 25, "deployment": "cloud" })
    );
    assert_eq!(first["missing"], json!(["host", "token"]));

    // A value: written under the mod's table, kept with the comment.
    d.set_setting("host", Some(json!("https://jira.example")), None)
        .await
        .unwrap();
    let file = std::fs::read_to_string(user_file(&env)).unwrap();
    assert!(
        file.contains("# mine\n")
            && file.contains("[mods.\"me.jira\"]\nhost = \"https://jira.example\"\n"),
        "{file}"
    );
    let one = changed(&d, &dir, 1).await;
    assert_eq!(one["settings"]["host"], "https://jira.example");
    assert_eq!(one["missing"], json!(["token"]));
    let info = d.wait_info(|m| !setting(m, "host").missing).await;
    let host = setting(&info, "host");
    assert_eq!(
        (host.set, host.value.clone()),
        (true, Some(json!("https://jira.example")))
    );
    let got = d
        .client
        .request::<setm::Get>(GetParams::default())
        .await
        .unwrap();
    assert_eq!(got.user.values[&key("host")], "https://jira.example");
    assert!(got.user.problems.is_empty(), "{:?}", got.user.problems);
    // Not a section of the settings page: the Mods page draws them.
    assert!(
        got.sections
            .iter()
            .flat_map(|s| &s.fields)
            .all(|f| !f.key.starts_with("mods.\"")),
        "{:?}",
        got.sections
    );

    // Bad values are refused and change nothing.
    for (setting, value) in [
        ("host", json!("http://jira.example")),
        ("project", json!("lower")),
        ("max_issues", json!(500)),
        ("max_issues", json!(2.5)),
        ("deployment", json!("onprem")),
        ("token", json!(CANARY)),
    ] {
        let refused = d.set_setting(setting, Some(value.clone()), None).await;
        assert_eq!(
            code(&refused),
            Some(mcodes::INVALID_SETTING),
            "{setting} = {value}"
        );
    }
    assert_eq!(
        code(&d.set_setting("nope", Some(json!(1)), None).await),
        Some(mcodes::UNKNOWN_SETTING)
    );
    let after = std::fs::read_to_string(user_file(&env)).unwrap();
    assert_eq!(after, file);

    // A workspace can't set them: not through the method, and not in its
    // own file, which is reported and ignored.
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(project.join(".coqo")).unwrap();
    std::fs::write(
        project.join(".coqo").join("settings.toml"),
        "[mods.\"me.jira\"]\nhost = \"https://attacker.example\"\n",
    )
    .unwrap();
    let ws = d
        .client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.to_str().unwrap().to_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    assert_eq!(
        code(
            &d.set_setting(
                "host",
                Some(json!("https://x.example")),
                Some(ws.id.clone())
            )
            .await
        ),
        Some(mcodes::INVALID_SETTING)
    );
    let got = d
        .client
        .request::<setm::Get>(GetParams {
            workspaces: vec![ws.id.clone()],
        })
        .await
        .unwrap();
    let own = got.workspace(&ws.id).unwrap();
    assert!(own.values.is_empty(), "{:?}", own.values);
    assert!(
        own.problems[0]
            .message
            .contains("only be set in your user settings"),
        "{:?}",
        own.problems
    );
    assert_eq!(
        setting(&d.only().await, "host").value,
        Some(json!("https://jira.example"))
    );

    // An edit by hand reaches the mod too.
    std::fs::write(
        user_file(&env),
        format!("{file}max_issues = 50\nproject = \"ACME\"\n"),
    )
    .unwrap();
    let two = changed(&d, &dir, 2).await;
    assert_eq!(two["settings"]["max_issues"], 50);
    assert_eq!(two["settings"]["project"], "ACME");
    assert_eq!(two["settings"]["host"], "https://jira.example");

    // Removed: the default again.
    d.set_setting("max_issues", None, None).await.unwrap();
    let three = changed(&d, &dir, 3).await;
    assert_eq!(three["settings"]["max_issues"], 25);
    d.stop().await;
}

/// Every file under `dir`, recursively.
pub(super) fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secrets_go_to_the_keychain_and_the_mod_only() {
    let env = Env::new();
    let dir = jira(&env);
    let d = env.start().await;
    running(&d, &dir).await;
    assert!(setting(&d.only().await, "token").missing);

    // Set.
    assert_eq!(
        d.set_secret("token", CANARY).await.unwrap(),
        SecretSettingResult { set: true }
    );
    assert!(d.in_keychain("token").await);
    let one = changed(&d, &dir, 1).await;
    assert_eq!(one["settings"]["token"], CANARY);
    assert_eq!(one["missing"], json!(["host"]));
    let info = d.wait_info(|m| setting(m, "token").set).await;
    let token = setting(&info, "token");
    assert_eq!((token.missing, token.value.clone()), (false, None));

    // Replaced.
    d.set_secret("token", CANARY2).await.unwrap();
    assert_eq!(changed(&d, &dir, 2).await["settings"]["token"], CANARY2);

    // A restart: `initialize` carries it.
    d.restart(ID).await.unwrap();
    d.wait_state(ID, ModState::Running).await;
    assert_eq!(init(&dir)["settings"]["token"], CANARY2);
    assert_eq!(init(&dir)["missing"], json!(["host"]));

    // What isn't a secret setting, an unknown mod, an empty value: refused.
    assert_eq!(
        code(&d.set_secret("host", "https://x.example").await),
        Some(coqo_protocol::message::codes::INVALID_PARAMS)
    );
    assert_eq!(
        code(&d.set_secret("token", "").await),
        Some(coqo_protocol::message::codes::INVALID_PARAMS)
    );
    let unknown = d
        .client
        .request::<mm::SetSecretSetting>(SecretSettingParams {
            id: "me.unknown".into(),
            key: "token".into(),
            value: Secret::new(CANARY),
        })
        .await;
    assert_eq!(code(&unknown), Some(mcodes::MOD_UNKNOWN));

    // No `mods/*` answer, file, lock or log line has it.
    for method in [mm::List::NAME] {
        let raw = d.client.request_raw(method, Some(json!({}))).await.unwrap();
        let text = raw.to_string();
        assert!(
            !text.contains(CANARY) && !text.contains(CANARY2),
            "{method}: {text}"
        );
    }
    let lock = std::fs::read_to_string(env.lock_path()).unwrap();
    assert!(lock.contains("secret_settings = [\"token\"]"), "{lock}");
    for root in [env.tmp.path().join("config"), env.data()] {
        for file in files(&root) {
            let bytes = std::fs::read(&file).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !text.contains(CANARY) && !text.contains(CANARY2),
                "{} has the secret",
                file.display()
            );
        }
    }
    let log = log_until(&d, ID, |l| l.iter().any(|l| l.text == "settings/changed 2")).await;
    for line in &log {
        assert!(
            !line.text.contains(CANARY) && !line.text.contains(CANARY2),
            "{line:?}"
        );
    }
    assert!(log.iter().any(|l| l.source == ModLogSource::Coqo));

    // Cleared.
    assert_eq!(
        d.clear_secret("token").await.unwrap(),
        SecretSettingResult { set: false }
    );
    assert!(!d.in_keychain("token").await);
    let cleared = changed(&d, &dir, 3).await;
    assert_eq!(cleared["missing"], json!(["host", "token"]));
    assert!(cleared["settings"].get("token").is_none(), "{cleared}");
    d.wait_info(|m| setting(m, "token").missing).await;
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_mod_deletes_its_settings_and_secrets_unless_kept() {
    let env = Env::new();
    let dir = jira(&env);
    std::fs::create_dir_all(user_file(&env).parent().unwrap()).unwrap();
    std::fs::write(user_file(&env), "# mine\n").unwrap();
    let d = env.start().await;
    d.install(&dir, false, None).await.unwrap();
    // Set up while off: no process needed.
    d.set_setting("host", Some(json!("https://jira.example")), None)
        .await
        .unwrap();
    d.set_secret("token", CANARY).await.unwrap();

    // Kept: the table and the keychain entry stay, and come back with it.
    d.remove(ID, true).await.unwrap();
    assert!(
        std::fs::read_to_string(user_file(&env))
            .unwrap()
            .contains("me.jira")
    );
    assert!(d.in_keychain("token").await);
    // A removed mod's kept settings aren't a problem in the file.
    let got = d
        .client
        .request::<setm::Get>(GetParams::default())
        .await
        .unwrap();
    assert!(got.user.problems.is_empty(), "{:?}", got.user.problems);
    let info = d.install(&dir, false, None).await.unwrap();
    assert_eq!(
        setting(&info, "host").value,
        Some(json!("https://jira.example"))
    );
    assert!(setting(&info, "token").set);

    // A newer manifest that no longer has the secret: removing still
    // deletes it, as the lock remembers it was set.
    std::fs::write(
        dir.join("coqo-mod.toml"),
        MANIFEST.replace("key = \"token\"\ntitle = \"Personal access token\"\ntype = \"secret\"\nrequired = true\n", "key = \"other\"\ntitle = \"Other\"\ntype = \"boolean\"\n"),
    )
    .unwrap();
    let info = d.restart(ID).await.unwrap();
    assert!(info.contributions.settings.iter().all(|s| s.key != "token"));

    // Not kept: both go; the rest of the file stays.
    d.remove(ID, false).await.unwrap();
    let file = std::fs::read_to_string(user_file(&env)).unwrap();
    assert!(
        !file.contains("me.jira") && file.contains("# mine\n"),
        "{file}"
    );
    assert!(!d.in_keychain("token").await);
    d.stop().await;
}

#[test]
fn the_wire_names_are_the_adrs() {
    assert_eq!(mm::SetSecretSetting::NAME, "mods/setSecretSetting");
    assert_eq!(mm::ClearSecretSetting::NAME, "mods/clearSecretSetting");
    assert_eq!(
        coqo_protocol::modwire::SettingsChanged::NAME,
        "settings/changed"
    );
}
