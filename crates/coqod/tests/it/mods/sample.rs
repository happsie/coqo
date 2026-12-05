// SPDX-License-Identifier: Apache-2.0

//! The sample mod, `examples/mods/git-glance`, end to end (#935, ADR 0055
//! "Testing"): pushed to a local bare repository, inspected and installed
//! pinned to that commit, turned on with the consent hash the plan showed,
//! run by the real `node` from its read-only store folder. On a fixture
//! repository it draws its pane (the commits; a click answers `open_diff`)
//! and its tab (the changed files; Stage stages one through `git.write`;
//! a search lists the match), sets its status item, answers its tool for
//! agents, and follows its setting. Needs `node` 18 or newer on `PATH`;
//! without one it skips, except on CI, which has Node and must run it.

use std::process::Command;

use coqo_git::testing::{Fixture, bare};
use coqo_protocol::methods::mods::{ViewParams, ViewState};
use coqo_protocol::methods::settings::{self as setm, SetParams};
use coqo_protocol::modview::ViewEventKind;
use coqo_protocol::modwire::{ViewEventParams, ViewKind};

use super::devtools::{Agent, open};
use super::*;

const ID: &str = "example.git-glance";

/// The sample's folder in this repository.
fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mods/git-glance")
}

/// Why this machine can't run the sample, if it can't: no `node` 18 or
/// newer on `PATH`.
fn no_node() -> Option<String> {
    let out = match Command::new("node").arg("--version").output() {
        Ok(out) if out.status.success() => out,
        Ok(out) => return Some(format!("`node --version` failed: {}", out.status)),
        Err(e) => return Some(format!("`node` isn't on PATH ({e})")),
    };
    let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let major = version
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|m| m.parse::<u32>().ok());
    match major {
        Some(m) if m >= 18 => None,
        _ => Some(format!("`node` is {version}; the sample needs 18 or newer")),
    }
}

/// Skip without Node, but never on CI: there the test must run.
fn skip() -> bool {
    let Some(why) = no_node() else {
        return false;
    };
    assert!(
        std::env::var_os("CI").is_none(),
        "CI must run the sample mod's test: {why}"
    );
    eprintln!("skipping the sample mod's test: {why}");
    true
}

/// Every node of `tree` whose `type` is `kind`, depth first.
fn nodes<'a>(tree: &'a Value, kind: &str, out: &mut Vec<&'a Value>) {
    if tree["type"] == kind {
        out.push(tree);
    }
    for key in ["children", "actions"] {
        for child in tree[key].as_array().into_iter().flatten() {
            nodes(child, kind, out);
        }
    }
}

fn all<'a>(tree: &'a Value, kind: &str) -> Vec<&'a Value> {
    let mut out = Vec::new();
    nodes(tree, kind, &mut out);
    out
}

fn titles(tree: &Value) -> Vec<&str> {
    all(tree, "row")
        .into_iter()
        .filter_map(|r| r["title"].as_str())
        .collect()
}

/// The row titled `title`.
fn row<'a>(tree: &'a Value, title: &str) -> Option<&'a Value> {
    all(tree, "row").into_iter().find(|r| r["title"] == title)
}

type View = coqo_protocol::Subscription<mm::View>;

async fn view(d: &Daemon, view: &str, kind: ViewKind, workspace: &str) -> View {
    d.client
        .subscribe::<mm::View>(
            ViewParams {
                mod_id: ID.into(),
                view: view.into(),
                kind,
                workspace: workspace.into(),
                params: Value::Null,
            },
            None,
        )
        .await
        .unwrap()
}

/// Read `view` until it is drawn with a tree `done` holds for; its
/// instance and that tree.
async fn until_tree(view: &mut View, done: impl Fn(&Value) -> bool) -> (u64, Value) {
    let mut last = None;
    loop {
        let Ok(next) = tokio::time::timeout(TIMEOUT, view.next()).await else {
            panic!("the view never got there; last: {last:#?}");
        };
        let update = next.expect("the subscription is open").unwrap().event;
        if update.state == ViewState::Ready
            && let Some(tree) = &update.tree
            && done(tree)
        {
            return (update.instance, tree.clone());
        }
        last = Some(update);
    }
}

async fn click(d: &Daemon, instance: u64, id: &str, values: &[(&str, &str)]) -> Option<Value> {
    d.client
        .request::<mm::Event>(ViewEventParams {
            instance,
            id: id.into(),
            kind: ViewEventKind::Click,
            value: None,
            values: values
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        })
        .await
        .unwrap()
        .action
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sample_mod_installs_pinned_and_works_end_to_end() {
    if skip() {
        return;
    }
    let env = Env::new();

    // Its repository: the sample's files, committed and pushed.
    let work = Fixture::init(&env.tmp.path().join("git-glance"));
    for name in ["coqo-mod.toml", "main.js", "README.md"] {
        work.write(name, &std::fs::read_to_string(sample().join(name)).unwrap());
    }
    let commit = work.commit_all("Git glance");
    let remote = bare(&env.tmp.path().join("git-glance.git"));
    work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
    let url = format!("file://{}", remote.display());

    // A project with two commits, a changed file and a new one.
    let project = Fixture::init(&env.tmp.path().join("project"));
    project.write("src/lib.rs", "pub fn first() {}\n");
    let first = project.commit_all("First commit");
    project.write("src/lib.rs", "pub fn first() {}\npub fn needle() {}\n");
    let second = project.commit_all("Add the needle");
    project.write(
        "src/lib.rs",
        "pub fn first() {}\npub fn needle() {}\n// edited\n",
    );
    project.write("notes.txt", "a new file\n");

    let d = env.start().await;

    // Inspected at the branch's head: what runs and what it asks for.
    let source = ModSource::Git(GitSource {
        url: url.clone(),
        reference: None,
        subdir: None,
    });
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: source.clone(),
        })
        .await
        .unwrap();
    assert_eq!(plan.problems, vec![], "the sample's manifest is clean");
    assert_eq!(plan.id.as_deref(), Some(ID));
    assert_eq!(plan.pin.as_ref().unwrap().commit, commit);
    let consent = plan.consent.clone().unwrap();
    assert_eq!(consent.run, ["node", "main.js"]);
    assert_eq!(consent.coqo, ["workspace.read", "git.read", "git.write"]);
    assert_eq!(consent.network, Vec::<String>::new());
    assert_eq!(consent.tools[0].name, "recent_commits");

    // Installed pinned and turned on with that hash.
    let info = d
        .client
        .request::<mm::Install>(InstallParams {
            source,
            enable: true,
            consent_sha256: Some(consent.consent_sha256.clone()),
            commit: Some(commit.clone()),
        })
        .await
        .unwrap();
    assert_eq!(info.pin.as_ref().unwrap().commit, commit);
    d.wait_state(ID, ModState::Running).await;
    let store = env
        .data()
        .join("mods")
        .join("store")
        .join(ID)
        .join(&commit[..12]);
    assert_eq!(
        std::fs::read(store.join("main.js")).unwrap(),
        std::fs::read(sample().join("main.js")).unwrap(),
        "what runs is the pinned commit's main.js"
    );

    let workspace = open(&d, project.path()).await;
    let ws = workspace.id.0.clone();
    let root = workspace.roots[0].path.clone();
    assert_eq!(Path::new(&root), project.path(), "both canonical");

    // The pane: the commits, newest first; a click answers with the diff.
    let mut pane = view(&d, "recent", ViewKind::Pane, &ws).await;
    let (instance, tree) = until_tree(&mut pane, |t| titles(t).len() == 2).await;
    assert_eq!(titles(&tree), ["Add the needle", "First commit"]);
    let newest = row(&tree, "Add the needle").unwrap();
    assert_eq!(newest["key"], second.as_str());
    assert_eq!(row(&tree, "First commit").unwrap()["key"], first.as_str());
    let id = newest["onClick"]["id"]
        .as_str()
        .expect("an event")
        .to_owned();
    assert_eq!(
        click(&d, instance, &id, &[]).await,
        Some(json!({ "type": "open_diff", "commit": second, "root": root }))
    );

    // A folder that isn't a repository: an empty state.
    let folder = env.tmp.path().join("plain");
    std::fs::create_dir_all(&folder).unwrap();
    let plain = open(&d, &folder).await.id.0;
    let mut other = view(&d, "recent", ViewKind::Pane, &plain).await;
    let (_, tree) = until_tree(&mut other, |t| t["type"] == "empty").await;
    assert_eq!(tree["title"], "No repository");

    // The status item counts each workspace's changed files, for its own
    // windows: 2 in the project, hidden in the folder.
    let mut items = d
        .client
        .subscribe::<mm::StatusItems>(ListParams {}, None)
        .await
        .unwrap();
    loop {
        let Ok(next) = tokio::time::timeout(TIMEOUT, items.next()).await else {
            panic!("the status items never got there");
        };
        let now = next.expect("the subscription is open").unwrap().event.items;
        let of = |w: &str| {
            now.iter()
                .find(|i| i.mod_id == ID && i.workspace.as_deref() == Some(w))
        };
        if let (Some(item), Some(hidden)) = (of(&ws), of(&plain))
            && item.text == "2 changed"
        {
            assert_eq!(hidden.text, "");
            assert_eq!(item.item, "changed");
            assert_eq!(item.icon.as_deref(), Some("git-branch"));
            assert_eq!(
                item.on_click,
                Some(json!({ "type": "open_tab", "tab": "glance" }))
            );
            assert!(
                !now.iter().any(|i| i.mod_id == ID && i.workspace.is_none()),
                "nothing global: {now:#?}"
            );
            break;
        }
    }

    // A workspace opened after the mod started, with no view of it open:
    // the mod hears it open (`workspace/lifecycle`) and sets its item.
    let late = Fixture::init(&env.tmp.path().join("late"));
    late.write("a.txt", "a\n");
    late.commit_all("Late");
    late.write("a.txt", "changed\n");
    let late_ws = open(&d, late.path()).await.id.0;
    loop {
        let Ok(next) = tokio::time::timeout(TIMEOUT, items.next()).await else {
            panic!("no status item for the workspace opened later");
        };
        let now = next.expect("the subscription is open").unwrap().event.items;
        if now.iter().any(|i| {
            i.mod_id == ID && i.workspace.as_deref() == Some(&late_ws) && i.text == "1 changed"
        }) {
            break;
        }
    }

    // The tab: the changed files, each opening the file, with Stage.
    let mut tab = view(&d, "glance", ViewKind::Tab, &ws).await;
    let (instance, tree) = until_tree(&mut tab, |t| {
        row(t, "src/lib.rs").is_some() && row(t, "notes.txt").is_some()
    })
    .await;
    let lib = row(&tree, "src/lib.rs").unwrap();
    assert_eq!(
        lib["onClick"],
        json!({ "type": "open_file", "path": format!("{root}/src/lib.rs") })
    );
    assert_eq!(lib["actions"][0]["label"], "Stage");
    let stage = lib["actions"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(click(&d, instance, &stage, &[]).await, None);
    // git/changes brings the new status: staged, with no Stage button.
    let (_, tree) = until_tree(&mut tab, |t| {
        row(t, "src/lib.rs").is_some_and(|r| r["badges"][0]["text"] == "staged")
    })
    .await;
    assert_eq!(row(&tree, "src/lib.rs").unwrap()["actions"], json!([]));
    assert_eq!(
        project.git(&["diff", "--cached", "--name-only"]).trim(),
        "src/lib.rs"
    );

    // Search: the button's event carries the field's value.
    assert_eq!(
        click(&d, instance, "search", &[("query", "needle")]).await,
        None
    );
    let (_, tree) = until_tree(&mut tab, |t| {
        !all(t, "table").is_empty() && t.to_string().contains("1 match in 1 file")
    })
    .await;
    let table = all(&tree, "table")[0];
    assert_eq!(table["rows"].as_array().unwrap().len(), 1);
    let hit = &table["rows"][0];
    assert_eq!(hit["cells"]["file"], "src/lib.rs");
    assert_eq!(hit["cells"]["line"], "2");
    assert_eq!(
        hit["onClick"],
        json!({ "type": "open_file", "path": format!("{root}/src/lib.rs"), "line": 2, "column": 8 })
    );

    // The tool, as an agent in that workspace calls it.
    let agent = Agent::connect(&d, workspace.clone()).await;
    let (text, structured) = agent
        .ok("example_git-glance__recent_commits", json!({ "limit": 1 }))
        .await;
    assert!(text.contains("Add the needle"), "{text}");
    let commits = structured["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0]["oid"], second.as_str());
    assert_eq!(commits[0]["summary"], "Add the needle");

    // "Commits to show" set to 1: the pane draws one.
    d.client
        .request::<setm::Set>(SetParams {
            key: format!("mods.\"{ID}\".commits"),
            value: Some(json!(1)),
            workspace: None,
        })
        .await
        .unwrap();
    let (_, tree) = until_tree(&mut pane, |t| titles(t).len() == 1).await;
    assert_eq!(titles(&tree), ["Add the needle"]);

    drop((pane, other, tab, items, agent));
    d.stop().await;
}
