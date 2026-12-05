// SPDX-License-Identifier: Apache-2.0

//! Tools for agents developing a mod (#960, ADR 0055 "Agents developing
//! mods"): `mod_check`, `mod_log` and `mod_restart`, called as an agent
//! session calls them (`mcp/call` with its session token). A manifest
//! checked valid and invalid, a tree with a skipped node, a local mod in
//! the workspace logged and restarted with `coqod-fake-mod`, and the
//! refusals: a git mod, a local mod outside the workspace, a folder linked
//! from inside it, a mod that is off or needs consent. No tool can install,
//! enable, disable or remove a mod, grant consent, or touch settings or
//! secrets.

use coqo_git::testing::{Fixture, bare};
use coqo_protocol::methods::mcp::{self as mcpm, CallParams, CallResult, ToolsParams};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, WorkspaceInfo};

use super::host::{log_until, scripted, turn_on};
use super::*;

/// The agent's end: a connection with a session token of the workspace.
pub(super) struct Agent {
    pub(super) client: Client,
    pub(super) workspace: WorkspaceInfo,
}

impl Agent {
    pub(super) async fn connect(d: &Daemon, workspace: WorkspaceInfo) -> Self {
        let token: SessionToken = d
            .auth
            .issue_ticket(workspace.id.0.clone(), "s-1", coqod::auth::TICKET_TTL)
            .unwrap();
        let mut config = ClientConfig::new("coqod-mods-tests", "test");
        config.token = Some(token);
        let (client, _) = connect(&d.paths, config).await.unwrap();
        Self { client, workspace }
    }

    pub(super) async fn call(&self, name: &str, arguments: Value) -> CallResult {
        let Value::Object(arguments) = arguments else {
            panic!("arguments are an object")
        };
        self.client
            .request::<mcpm::Call>(CallParams {
                workspace: self.workspace.id.clone(),
                session: "s-1".into(),
                name: name.into(),
                arguments,
            })
            .await
            .unwrap()
    }

    /// A call that answers; its text and structured result.
    pub(super) async fn ok(&self, name: &str, arguments: Value) -> (String, Value) {
        let r = self.call(name, arguments).await;
        assert!(!r.is_error, "{name}: {}", r.text);
        (r.text, r.structured.unwrap_or_default())
    }

    /// A call that is refused; its text.
    pub(super) async fn refused(&self, name: &str, arguments: Value) -> String {
        let r = self.call(name, arguments).await;
        assert!(r.is_error, "{name} answered: {}", r.text);
        r.text
    }
}

pub(super) async fn open(d: &Daemon, path: &Path) -> WorkspaceInfo {
    d.client
        .request::<wsm::Open>(OpenParams {
            path: Some(path.to_str().unwrap().to_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap()
}

/// A mod folder outside the workspace (`<tmp>/elsewhere/<name>`), id
/// `me.<name>`, serving.
fn outside(env: &Env, name: &str) -> PathBuf {
    let dir = env.tmp.path().join("elsewhere").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("coqo-mod.toml"),
        MANIFEST.replace("me.scratchpad", &format!("me.{name}")),
    )
    .unwrap();
    std::fs::write(dir.join("script.json"), RUNS).unwrap();
    std::fs::canonicalize(dir).unwrap()
}

/// A git mod `me.remote`, installed (off) from a local bare repository.
async fn install_git(env: &Env, d: &Daemon) {
    let work = Fixture::init(&env.tmp.path().join("work"));
    let remote = bare(&env.tmp.path().join("remote.git"));
    work.write(
        "coqo-mod.toml",
        &MANIFEST.replace("me.scratchpad", "me.remote"),
    );
    work.commit_all("Remote mod");
    work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
    d.client
        .request::<mm::Install>(InstallParams {
            source: ModSource::Git(GitSource {
                url: format!("file://{}", remote.display()),
                reference: None,
                subdir: None,
            }),
            enable: false,
            consent_sha256: None,
            commit: None,
        })
        .await
        .unwrap();
}

fn texts(structured: &Value) -> Vec<String> {
    structured["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|l| l["text"].as_str().unwrap().to_owned())
        .collect()
}

/// The tools are offered to agent sessions, and none of them can do what
/// is the user's: install, enable, disable, remove, consent, settings,
/// secrets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mod_tools_are_listed_and_none_is_the_users() {
    let env = Env::new();
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let d = env.start().await;
    let agent = Agent::connect(&d, open(&d, &project).await).await;
    let tools = agent
        .client
        .request::<mcpm::Tools>(ToolsParams {
            workspace: agent.workspace.id.clone(),
        })
        .await
        .unwrap()
        .tools;
    let mods: Vec<_> = tools
        .iter()
        .filter(|t| t.name.starts_with("mod_"))
        .map(|t| (t.name.as_str(), t.read_only))
        .collect();
    assert_eq!(
        mods,
        [
            ("mod_check", true),
            ("mod_log", true),
            ("mod_restart", false)
        ]
    );
    for tool in &tools {
        let what = format!("{} {}", tool.name, Value::Object(tool.input_schema.clone()));
        for word in [
            "install", "enable", "disable", "remove", "consent", "grant", "setting", "secret",
        ] {
            assert!(
                !tool.name.contains(word),
                "{}: an agent tool named for `{word}`",
                tool.name
            );
            if tool.name.starts_with("mod_") {
                assert!(
                    !what.contains(&format!("\"{word}")),
                    "{} takes `{word}`: {what}",
                    tool.name
                );
            }
        }
        assert!(!tool.description.contains('\n'), "{}", tool.name);
    }
    drop(agent);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mod_check_reads_a_manifest_and_a_tree_in_the_workspace() {
    let env = Env::new();
    let dev = env.mod_folder("dev", &MANIFEST.replace("me.scratchpad", "me.dev"));
    env.mod_folder(
        "broken",
        r#"
api = 1
id = "Not An Id"
version = "1"
run = []
icon = "x"

[permissions]
coqo = ["everything"]
"#,
    );
    let elsewhere = outside(&env, "far");
    let d = env.start().await;
    let agent = Agent::connect(&d, open(&d, &env.tmp.path().join("mods")).await).await;

    // Valid: the consent hash and what it covers, and the contributions.
    let (text, out) = agent.ok("mod_check", json!({ "path": "dev" })).await;
    assert!(text.contains("valid."), "{text}");
    assert_eq!(out["valid"], true);
    assert_eq!(out["problems"], json!([]));
    assert_eq!(out["id"], "me.dev");
    assert_eq!(out["folder"], dev.to_str().unwrap());
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: local(&dev),
        })
        .await
        .unwrap();
    let hash = plan.consent.unwrap().consent_sha256;
    assert_eq!(out["consent"]["consentSha256"], hash);
    assert!(text.contains(&hash), "{text}");
    assert_eq!(out["consent"]["api"], 1);
    assert_eq!(
        out["consent"]["run"],
        json!(["coqod-fake-mod", "script.json"])
    );
    assert_eq!(
        out["consent"]["permissions"]["coqo"],
        json!(["workspace.read"])
    );
    assert_eq!(
        out["consent"]["permissions"]["network"],
        json!(["notes.example"])
    );
    assert_eq!(out["consent"]["tools"][0]["name"], "list_notes");
    assert_eq!(out["contributions"]["tabs"][0]["id"], "notes");
    assert_eq!(out["contributions"]["panes"][0]["id"], "recent");
    // The manifest file itself, or the absolute folder, are the same.
    let (_, again) = agent
        .ok("mod_check", json!({ "path": "dev/coqo-mod.toml" }))
        .await;
    assert_eq!(again, out);
    let (_, again) = agent
        .ok("mod_check", json!({ "path": dev.to_str().unwrap() }))
        .await;
    assert_eq!(again, out);

    // Invalid: every problem, with its field; nothing to hash.
    let (text, out) = agent.ok("mod_check", json!({ "path": "broken" })).await;
    assert!(text.contains("the mod can't load"), "{text}");
    assert_eq!(out["valid"], false);
    let problems = out["problems"].as_array().unwrap();
    let field = |f: &str| {
        problems
            .iter()
            .find(|p| p["field"] == f)
            .unwrap_or_else(|| panic!("a problem at `{f}`: {problems:#?}"))
    };
    assert_eq!(field("id")["severity"], "error");
    assert_eq!(field("name")["severity"], "error");
    assert_eq!(field("run")["severity"], "error");
    assert_eq!(field("icon")["severity"], "warning");
    assert!(problems.len() >= 5, "{problems:#?}");
    assert_eq!(out.get("consent"), None);

    // A tree: one node skipped, with where and why.
    let tree = json!({ "type": "stack", "children": [
        { "type": "text", "text": "hello" },
        { "type": "blink", "text": "?" },
    ]});
    let (text, out) = agent
        .ok("mod_check", json!({ "path": "dev", "tree": tree }))
        .await;
    assert_eq!(out["tree"]["nodes"], 2);
    assert_eq!(out["tree"]["dropped"], Value::Null);
    assert_eq!(out["tree"]["skipped"][0]["path"], "/children/1");
    assert!(text.contains("1 part skipped"), "{text}");
    assert!(text.contains("/children/1"), "{text}");
    // One that coqod would drop.
    let mut deep = json!({ "type": "text", "text": "leaf" });
    for _ in 0..40 {
        deep = json!({ "type": "stack", "children": [deep] });
    }
    let (_, out) = agent
        .ok("mod_check", json!({ "path": "dev", "tree": deep }))
        .await;
    assert!(
        out["tree"]["dropped"].as_str().unwrap().contains("deeper"),
        "{out}"
    );

    // Outside the workspace: refused, by path and through a link.
    let e = agent
        .refused("mod_check", json!({ "path": elsewhere.to_str().unwrap() }))
        .await;
    assert!(e.contains("outside this workspace"), "{e}");
    let e = agent
        .refused("mod_check", json!({ "path": "dev/../../elsewhere/far" }))
        .await;
    assert!(e.contains("outside this workspace"), "{e}");
    std::os::unix::fs::symlink(&elsewhere, env.tmp.path().join("mods").join("link")).unwrap();
    let e = agent.refused("mod_check", json!({ "path": "link" })).await;
    assert!(e.contains("outside this workspace"), "{e}");
    let e = agent
        .refused("mod_check", json!({ "path": "nothing" }))
        .await;
    assert!(e.contains("Can't open"), "{e}");

    drop(agent);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mod_log_and_mod_restart_work_on_a_local_mod_in_the_workspace_only() {
    let env = Env::new();
    let dev = scripted(
        &env,
        "dev",
        &json!([{ "stderr": "hello from dev" }, { "initialize": 1 }, { "serve": {} }]),
    );
    let idle = scripted(&env, "idle", &json!([{ "initialize": 1 }, { "serve": {} }]));
    let far = outside(&env, "far");
    let d = env.start().await;
    turn_on(&d, &dev).await;
    turn_on(&d, &far).await;
    d.install(&idle, false, None).await.unwrap();
    install_git(&env, &d).await;
    let agent = Agent::connect(&d, open(&d, &env.tmp.path().join("mods")).await).await;
    d.wait_state("me.dev", ModState::Running).await;
    d.wait_state("me.far", ModState::Running).await;
    log_until(&d, "me.dev", |l| {
        l.iter().any(|l| l.text == "hello from dev")
    })
    .await;

    // The log: what the mod wrote and what Coqo said.
    let (text, out) = agent.ok("mod_log", json!({ "id": "me.dev" })).await;
    assert!(text.starts_with("me.dev: running."), "{text}");
    assert!(text.contains("stderr: hello from dev"), "{text}");
    assert!(
        text.contains("coqo/info: Starting `coqod-fake-mod script.json`"),
        "{text}"
    );
    assert_eq!(out["state"], "running");
    let all = texts(&out);
    assert!(all.contains(&"hello from dev".to_owned()), "{all:?}");
    assert_eq!(out["total"], all.len());
    let (_, out) = agent
        .ok("mod_log", json!({ "id": "me.dev", "lines": 1 }))
        .await;
    assert_eq!(texts(&out), [all.last().unwrap().clone()]);

    // A restart: running again, with only the lines since.
    let (text, out) = agent.ok("mod_restart", json!({ "id": "me.dev" })).await;
    assert!(text.starts_with("Restarted me.dev: running."), "{text}");
    assert_eq!(out["state"], "running");
    let since = texts(&out);
    let starts = |lines: &[String]| lines.iter().filter(|t| t.starts_with("Starting `")).count();
    assert_eq!(starts(&since), 1, "{since:?}");
    let (_, out) = agent.ok("mod_log", json!({ "id": "me.dev" })).await;
    assert_eq!(starts(&texts(&out)), 2);

    // A change that breaks the handshake: failed, and why.
    std::fs::write(
        dev.join("script.json"),
        json!([{ "initialize": 2 }, { "serve": {} }]).to_string(),
    )
    .unwrap();
    let (text, out) = agent.ok("mod_restart", json!({ "id": "me.dev" })).await;
    assert_eq!(out["state"], "failed", "{text}");
    assert!(out["message"].is_string(), "{out}");

    // A manifest that asks for more: it needs the user's consent and
    // doesn't start; the agent is told to ask the user.
    std::fs::write(
        dev.join("script.json"),
        json!([{ "initialize": 1 }, { "serve": {} }]).to_string(),
    )
    .unwrap();
    std::fs::write(
        dev.join("coqo-mod.toml"),
        MANIFEST.replace("me.scratchpad", "me.dev").replace(
            r#"coqo = ["workspace.read"]"#,
            r#"coqo = ["workspace.read", "git.read"]"#,
        ),
    )
    .unwrap();
    let (text, out) = agent.ok("mod_restart", json!({ "id": "me.dev" })).await;
    assert_eq!(out["state"], "needs_consent", "{text}");
    assert!(text.contains("Settings → Mods"), "{text}");
    let e = agent
        .refused("mod_restart", json!({ "id": "me.dev" }))
        .await;
    assert!(e.contains("needs the user's consent"), "{e}");
    assert!(e.contains("Settings → Mods"), "{e}");
    assert_eq!(
        d.list()
            .await
            .mods
            .iter()
            .find(|m| m.id == "me.dev")
            .unwrap()
            .state,
        ModState::NeedsConsent
    );

    // Off: not started.
    let e = agent
        .refused("mod_restart", json!({ "id": "me.idle" }))
        .await;
    assert!(e.contains("turned off"), "{e}");
    assert!(e.contains("Settings → Mods"), "{e}");
    assert_eq!(
        d.list()
            .await
            .mods
            .iter()
            .find(|m| m.id == "me.idle")
            .unwrap()
            .state,
        ModState::Off
    );
    // Its log can still be read.
    agent.ok("mod_log", json!({ "id": "me.idle" })).await;

    // A git mod, and a local one outside the workspace: refused, both
    // tools, and the running one is left alone.
    for tool in ["mod_log", "mod_restart"] {
        let e = agent.refused(tool, json!({ "id": "me.remote" })).await;
        assert!(e.contains("git repository"), "{tool}: {e}");
        let e = agent.refused(tool, json!({ "id": "me.far" })).await;
        assert!(e.contains("outside this workspace"), "{tool}: {e}");
        assert!(e.contains(far.to_str().unwrap()), "{tool}: {e}");
        let e = agent.refused(tool, json!({ "id": "me.nobody" })).await;
        assert!(e.contains("No installed mod"), "{tool}: {e}");
    }
    assert_eq!(
        d.list()
            .await
            .mods
            .iter()
            .find(|m| m.id == "me.far")
            .unwrap()
            .state,
        ModState::Running
    );

    // An agent of a workspace that holds only the far mod may use it.
    let far_agent = Agent::connect(&d, open(&d, &env.tmp.path().join("elsewhere")).await).await;
    let (text, _) = far_agent.ok("mod_log", json!({ "id": "me.far" })).await;
    assert!(text.starts_with("me.far: running."), "{text}");
    let e = far_agent
        .refused("mod_log", json!({ "id": "me.dev" }))
        .await;
    assert!(e.contains("outside this workspace"), "{e}");

    drop((agent, far_agent));
    d.stop().await;
}

/// Fake secrets of the agent-started test, searched for in `mod_log`.
const SETTING_CANARY: &str = "fake-setting-canary-1019-a4e7-not-real";
const SETTING_CANARY2: &str = "fake-setting-canary-1019-b8d2-not-real";
const OWN_CANARY: &str = "fake-own-canary-1019-c3f9-not-real";

/// `me.agentdev`: a host, a token and its own keychain.
const AGENT_DEV: &str = r#"
api = 1
id = "me.agentdev"
name = "Agent dev"
version = "0.1.0"
run = ["coqod-fake-mod", "script.json"]

[permissions]
coqo = ["keychain"]

[[settings]]
key = "host"
title = "Host"
type = "string"

[[settings]]
key = "token"
title = "Token"
type = "secret"
required = true
"#;

/// #1019: code an agent edited and restarted with `mod_restart` runs
/// without the mod's secrets (secret settings and its own keychain
/// entries), so it can't print them into `mod_log`; non-secret settings
/// still reach it. The user's Restart gives them back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_an_agent_started_gets_no_secrets_until_the_user_restarts_it() {
    use coqo_protocol::Secret;
    use coqo_protocol::methods::settings::{self as setm, SetParams};
    const ID: &str = "me.agentdev";
    let env = Env::new();
    let dir = env.mod_folder("agentdev", AGENT_DEV);
    let call = |method: &str, params: Value, label: &str| json!({ "call": { "method": method, "params": params, "as": label } });
    let changed = dir.join("changed.jsonl");
    // The user's process keeps its own entry.
    std::fs::write(
        dir.join("script.json"),
        json!([
            { "initialize": 1 },
            call("mod/secretSet", json!({ "name": "session", "value": OWN_CANARY }), "ownSet"),
            { "settingsTo": changed },
        ])
        .to_string(),
    )
    .unwrap();
    let d = env.start().await;
    turn_on(&d, &dir).await;
    d.wait_state(ID, ModState::Running).await;
    super::api::answers(&d, ID, &[("ownSet", 1)]).await;
    let set_host = |host: &'static str| SetParams {
        key: format!("mods.\"{ID}\".host"),
        value: Some(json!(host)),
        workspace: None,
    };
    let set_token = |value: &str| mm::SecretSettingParams {
        id: ID.into(),
        key: "token".into(),
        value: Secret::new(value),
    };
    d.client
        .request::<setm::Set>(set_host("https://a.example"))
        .await
        .unwrap();
    // One at a time: a secret set before the file change is seen would
    // carry both in one `settings/changed`.
    log_until(&d, ID, |l| l.iter().any(|l| l.text == "settings/changed 1")).await;
    d.client
        .request::<mm::SetSecretSetting>(set_token(SETTING_CANARY))
        .await
        .unwrap();
    log_until(&d, ID, |l| l.iter().any(|l| l.text == "settings/changed 2")).await;

    // The agent edits the code to read every secret, and restarts it.
    let init = dir.join("init.json");
    std::fs::write(
        dir.join("script.json"),
        json!([
            { "initializeSaving": { "api": 1, "to": init } },
            call("mod/secretGet", json!({ "name": "session" }), "ownGet"),
            { "settingsTo": changed },
        ])
        .to_string(),
    )
    .unwrap();
    let agent = Agent::connect(&d, open(&d, &env.tmp.path().join("mods")).await).await;
    let (text, out) = agent.ok("mod_restart", json!({ "id": ID })).await;
    let got: Value = serde_json::from_str(&std::fs::read_to_string(&init).unwrap()).unwrap();
    assert!(
        got["settings"].get("token").is_none(),
        "an agent-started process got the secret setting: {got}"
    );
    assert_eq!(got["settings"]["host"], "https://a.example");
    assert_eq!(got["missing"], json!(["token"]));
    let own = super::api::answers(&d, ID, &[("ownGet", 1)]).await;
    let own = super::api::only(&own, "ownGet");
    assert_eq!(
        super::api::error(&own).0,
        mcodes::MOD_FORBIDDEN,
        "an agent-started process read the mod's own keychain entry: {own}"
    );
    assert!(text.contains("secrets withheld"), "{text}");
    assert!(text.contains("Settings → Mods"), "{text}");
    assert_eq!(out["secretsWithheld"], true, "{out}");
    assert!(d.list().await.mods[0].secrets_withheld);

    // Changed while it runs: still without the secret, with the rest.
    d.client
        .request::<mm::SetSecretSetting>(set_token(SETTING_CANARY2))
        .await
        .unwrap();
    d.client
        .request::<setm::Set>(set_host("https://b.example"))
        .await
        .unwrap();
    log_until(&d, ID, |l| l.iter().any(|l| l.text == "settings/changed 3")).await;
    let text = std::fs::read_to_string(&changed).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(last["settings"]["host"], "https://b.example");
    assert!(last["settings"].get("token").is_none(), "{last}");
    assert_eq!(last["missing"], json!(["token"]));

    // Nothing the agent can read has a secret.
    let (text, _) = agent
        .ok("mod_log", json!({ "id": ID, "lines": 2000 }))
        .await;
    for canary in [SETTING_CANARY, SETTING_CANARY2, OWN_CANARY] {
        assert!(!text.contains(canary), "mod_log has a secret: {text}");
    }

    // The user's Restart: a fresh process with its secrets.
    d.restart(ID).await.unwrap();
    d.wait_state(ID, ModState::Running).await;
    let got: Value = serde_json::from_str(&std::fs::read_to_string(&init).unwrap()).unwrap();
    assert_eq!(got["settings"]["token"], SETTING_CANARY2);
    let own = super::api::answers(&d, ID, &[("ownGet", 2)]).await;
    assert_eq!(
        own["ownGet"][1],
        json!({ "result": { "value": OWN_CANARY } })
    );
    assert!(!d.list().await.mods[0].secrets_withheld);
    drop(agent);
    d.stop().await;
}
