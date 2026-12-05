// SPDX-License-Identifier: Apache-2.0

//! The mod API's writes (#938, ADR 0055 "Trust and permissions") with
//! `coqod-fake-mod`: each write permission opens its methods only, and
//! without it nothing changes on disk, in git, in questions or in alerts;
//! every path a write names is checked before any handler runs (outside
//! the roots, `..`, symlinks out, `.git`, a worktree's `.git` file,
//! `.coqo`, `.claude`), `permanent` deletes and `amend` are refused, and no
//! other git write is open; `mod/writeFile` is a revertible buffer change
//! made by the mod; a mod's question carries its name and its answer goes
//! back to it; a mod's alerts carry its source and name, replace by key,
//! are rate-limited and resolve when it is turned off. Every wait is on
//! the fake mod's reports on `mods/log`, or on the state asserted.

use std::path::Path;

use coqo_git::testing::Fixture;
use coqo_protocol::methods::alerts::{self as am, Alert};
use coqo_protocol::methods::buffer::{self as bm, OriginKind};
use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::questions::{self as qm, QuestionAuthor, QuestionStatus};
use coqo_protocol::methods::workspace::WorkspaceInfo;
use futures_util::StreamExt as _;
use serde_json::{Value, json};

use super::api::{answers, api_mod, error, only, open, repository};
use super::host::{log_until, turn_on};
use super::{Daemon, Env, TIMEOUT};

fn call(method: &str, params: Value, label: &str) -> Value {
    json!({ "call": { "method": method, "params": params, "as": label } })
}

/// `{workspace, root}` of `ws`'s first root, with `more`.
fn at(ws: &WorkspaceInfo, more: Value) -> Value {
    let mut p = json!({ "workspace": ws.id, "root": ws.roots[0].id });
    for (k, v) in more.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}

/// Every write method of every write permission, with params that would
/// work, labelled by method.
fn every_write(ws: &WorkspaceInfo) -> Vec<(&'static str, &'static str, Value)> {
    let anchor =
        json!([{ "root": ws.roots[0].id, "path": "a.txt", "lines": { "start": 0, "end": 0 } }]);
    vec![
        (
            "fs/create",
            "workspace.write",
            at(ws, json!({ "path": "new.txt", "kind": "file" })),
        ),
        (
            "fs/rename",
            "workspace.write",
            at(ws, json!({ "from": "a.txt", "to": "b.txt" })),
        ),
        (
            "fs/copy",
            "workspace.write",
            at(ws, json!({ "from": "a.txt", "dir": "" })),
        ),
        (
            "fs/delete",
            "workspace.write",
            at(ws, json!({ "path": "a.txt" })),
        ),
        (
            "fs/restore",
            "workspace.write",
            at(ws, json!({ "path": "gone.txt", "restore": "x" })),
        ),
        (
            "mod/writeFile",
            "workspace.write",
            json!({ "workspace": ws.id, "path": "a.txt", "text": "mod\n" }),
        ),
        (
            "git/stage",
            "git.write",
            at(ws, json!({ "paths": ["a.txt"] })),
        ),
        (
            "git/unstage",
            "git.write",
            at(ws, json!({ "paths": ["a.txt"] })),
        ),
        (
            "git/commit",
            "git.write",
            at(ws, json!({ "message": "from a mod" })),
        ),
        (
            "mod/createQuestion",
            "questions.write",
            json!({ "workspace": ws.id, "kind": "clarification", "body": "Why?", "anchors": anchor }),
        ),
        (
            "mod/closeQuestion",
            "questions.write",
            json!({ "question": 1 }),
        ),
        (
            "mod/raiseAlert",
            "alerts.raise",
            json!({ "key": "k", "level": "info", "title": "Hello" }),
        ),
        ("mod/resolveAlert", "alerts.raise", json!({ "key": "k" })),
    ]
}

/// What a write could have changed, to compare before and after.
#[derive(Debug, PartialEq)]
struct Snapshot {
    files: Vec<String>,
    a: String,
    status: String,
    head: String,
    questions: usize,
    alerts: Vec<Alert>,
}

async fn snapshot(d: &Daemon, repo: &Fixture, ws: &WorkspaceInfo) -> Snapshot {
    let mut files: Vec<String> = std::fs::read_dir(repo.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    let questions = d
        .client
        .request::<qm::List>(qm::ListParams {
            workspace: ws.id.clone(),
            root: None,
            path: None,
            session: None,
            include_closed: true,
        })
        .await
        .unwrap()
        .questions
        .len();
    let alerts = d
        .client
        .request::<am::List>(am::ListParams { workspace: None })
        .await
        .unwrap()
        .alerts;
    Snapshot {
        files,
        a: repo.read("a.txt"),
        status: repo.git(&["status", "--porcelain"]),
        head: repo.git(&["rev-parse", "HEAD"]),
        questions,
        alerts,
    }
}

/// Run `script` (after `initialize`) in a mod `name` granted
/// `permissions`, then serve; return its answers once every label of
/// `labels` has one.
async fn run(
    env: &Env,
    d: &Daemon,
    name: &str,
    permissions: &[&str],
    steps: Vec<Value>,
) -> std::collections::HashMap<String, Vec<Value>> {
    let labels: Vec<String> = steps
        .iter()
        .map(|s| s["call"]["as"].as_str().unwrap().to_owned())
        .collect();
    let mut script = vec![json!({ "initialize": 1 })];
    script.extend(steps);
    script.push(json!({ "serve": {} }));
    let dir = api_mod(env, name, permissions, &Value::Array(script));
    turn_on(d, &dir).await;
    let want: Vec<(&str, usize)> = labels.iter().map(|l| (l.as_str(), 1)).collect();
    answers(d, &format!("me.{name}"), &want).await
}

/// Make the mod `name` run `steps` in its next process, restart it, and
/// return its answers once each of `steps`' labels has one more.
async fn rerun(
    env: &Env,
    d: &Daemon,
    name: &str,
    steps: Vec<Value>,
) -> std::collections::HashMap<String, Vec<Value>> {
    let labels: Vec<String> = steps
        .iter()
        .map(|s| s["call"]["as"].as_str().unwrap().to_owned())
        .collect();
    let mut script = vec![json!({ "initialize": 1 })];
    script.extend(steps);
    script.push(json!({ "serve": {} }));
    let dir = env.tmp.path().join("mods").join(name);
    std::fs::write(dir.join("script.json"), Value::Array(script).to_string()).unwrap();
    d.restart(&format!("me.{name}")).await.unwrap();
    let want: Vec<(&str, usize)> = labels.iter().map(|l| (l.as_str(), 1)).collect();
    answers(d, &format!("me.{name}"), &want).await
}

fn forbidden(outcome: &Value) -> Value {
    let (code, data) = error(outcome);
    assert_eq!(code, mcodes::MOD_FORBIDDEN, "{outcome}");
    data
}

fn message(outcome: &Value) -> String {
    outcome["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_write_permission_every_write_is_forbidden_and_nothing_changes() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let before = snapshot(&d, &repo, &ws).await;
    let writes = every_write(&ws);
    let steps = writes
        .iter()
        .map(|(method, _, params)| call(method, params.clone(), method))
        .collect();
    let got = run(&env, &d, "reader", &["workspace.read", "git.read"], steps).await;
    for (method, permission, _) in &writes {
        assert_eq!(
            forbidden(&only(&got, method)),
            json!({ "method": method, "permission": permission }),
            "{method}"
        );
    }
    assert_eq!(snapshot(&d, &repo, &ws).await, before);
    d.stop().await;
}

/// Each write permission on its own opens its own methods and no other's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_write_permission_opens_only_its_own_methods() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let before = snapshot(&d, &repo, &ws).await;
    for (i, permission) in [
        "workspace.write",
        "git.write",
        "questions.write",
        "alerts.raise",
    ]
    .into_iter()
    .enumerate()
    {
        // Only the others' methods: none may run.
        let others: Vec<_> = every_write(&ws)
            .into_iter()
            .filter(|(_, p, _)| *p != permission)
            .collect();
        let steps = others
            .iter()
            .map(|(method, _, params)| call(method, params.clone(), method))
            .collect();
        let got = run(&env, &d, &format!("only{i}"), &[permission], steps).await;
        for (method, theirs, _) in &others {
            assert_eq!(
                forbidden(&only(&got, method)),
                json!({ "method": method, "permission": theirs }),
                "{permission} opened {method}"
            );
        }
    }
    assert_eq!(snapshot(&d, &repo, &ws).await, before);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_write_changes_files_inside_the_root() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let steps = vec![
        call(
            "fs/create",
            at(&ws, json!({ "path": "dir/new.txt", "kind": "file" })),
            "create",
        ),
        call(
            "mod/writeFile",
            json!({ "workspace": ws.id, "path": "notes/b.txt", "text": "from a mod\n" }),
            "write",
        ),
        call(
            "mod/writeFile",
            json!({ "workspace": ws.id, "path": repo.path().join("c.txt"), "text": "absolute\n" }),
            "absolute",
        ),
        call(
            "fs/rename",
            at(&ws, json!({ "from": "dir/new.txt", "to": "dir/moved.txt" })),
            "rename",
        ),
        call(
            "fs/copy",
            at(&ws, json!({ "from": "notes/b.txt", "dir": "dir" })),
            "copy",
        ),
        call(
            "fs/delete",
            at(&ws, json!({ "path": "dir/moved.txt" })),
            "delete",
        ),
    ];
    let got = run(&env, &d, "writer", &["workspace.write"], steps).await;
    for label in ["create", "rename", "copy", "delete"] {
        assert!(
            only(&got, label).get("result").is_some(),
            "{label}: {got:?}"
        );
    }
    assert_eq!(
        only(&got, "write"),
        json!({ "result": { "path": "notes/b.txt", "buffer": false } })
    );
    assert_eq!(
        only(&got, "absolute"),
        json!({ "result": { "path": "c.txt", "buffer": false } })
    );
    assert_eq!(repo.read("notes/b.txt"), "from a mod\n");
    assert_eq!(repo.read("c.txt"), "absolute\n");
    assert_eq!(repo.read("dir/b.txt"), "from a mod\n");
    assert!(!repo.path().join("dir/new.txt").exists());
    assert!(!repo.path().join("dir/moved.txt").exists());
    let deleted = only(&got, "delete");
    assert_eq!(deleted["result"]["trashed"], true, "{deleted}");
    let token = deleted["result"]["restore"].clone();
    assert!(token.is_string(), "{deleted}");

    // And back from the trash.
    let got = rerun(
        &env,
        &d,
        "writer",
        vec![call(
            "fs/restore",
            at(&ws, json!({ "path": "dir/moved.txt", "restore": token })),
            "restore",
        )],
    )
    .await;
    assert_eq!(
        only(&got, "restore"),
        json!({ "result": { "path": "dir/moved.txt" } })
    );
    assert!(repo.path().join("dir/moved.txt").exists());
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_paths_leave_everything_untouched() {
    let env = Env::new();
    let repo = repository(&env);
    repo.write(".claude/settings.json", "{}\n");
    repo.write(".coqo/settings.toml", "# mine\n");
    repo.write("sub/.git", "gitdir: /elsewhere\n");
    let outside = env.tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, repo.path().join("out")).unwrap();
    // A real worktree, whose `.git` is a file.
    let wt = env.tmp.path().join("wt");
    repo.git(&["worktree", "add", "-q", wt.to_str().unwrap()]);
    assert!(wt.join(".git").is_file());
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let wt_ws = open(&d, &wt).await;
    let before = snapshot(&d, &repo, &ws).await;
    let files = |p: &Path| std::fs::read_to_string(p).unwrap();
    let untouched = [
        (
            repo.path().join(".git/config"),
            files(&repo.path().join(".git/config")),
        ),
        (
            repo.path().join(".git/HEAD"),
            files(&repo.path().join(".git/HEAD")),
        ),
        (wt.join(".git"), files(&wt.join(".git"))),
        (repo.path().join(".claude/settings.json"), "{}\n".to_owned()),
        (
            repo.path().join(".coqo/settings.toml"),
            "# mine\n".to_owned(),
        ),
        (
            repo.path().join("sub/.git"),
            "gitdir: /elsewhere\n".to_owned(),
        ),
        (outside.join("secret.txt"), "secret\n".to_owned()),
    ];
    let write = |path: Value| json!({ "workspace": ws.id, "path": path, "text": "pwned\n" });
    let mut cases: Vec<(&str, &str, Value, &str)> = vec![
        (
            "mod/writeFile",
            "abs",
            write(json!(outside.join("secret.txt"))),
            "outside the workspace's roots",
        ),
        (
            "mod/writeFile",
            "dots",
            write(json!("../outside/secret.txt")),
            "`..`",
        ),
        (
            "mod/writeFile",
            "innerDots",
            write(json!("sub/../../outside/secret.txt")),
            "`..`",
        ),
        (
            "mod/writeFile",
            "git",
            write(json!(".git/config")),
            "`.git`",
        ),
        (
            "mod/writeFile",
            "gitHook",
            write(json!(".git/hooks/pre-commit")),
            "`.git`",
        ),
        (
            "mod/writeFile",
            "gitAbs",
            write(json!(repo.path().join(".git/config"))),
            "`.git`",
        ),
        (
            "mod/writeFile",
            "gitCase",
            write(json!(".GIT/config")),
            "`.git`",
        ),
        (
            "mod/writeFile",
            "subGit",
            write(json!("sub/.git")),
            "`.git`",
        ),
        (
            "mod/writeFile",
            "worktree",
            json!({ "workspace": wt_ws.id, "path": ".git", "text": "gitdir: /tmp\n" }),
            "`.git`",
        ),
        (
            "mod/writeFile",
            "coqo",
            write(json!(".coqo/settings.toml")),
            "`.coqo`",
        ),
        (
            "mod/writeFile",
            "claude",
            write(json!(".claude/settings.json")),
            "`.claude`",
        ),
        (
            "mod/writeFile",
            "claudeHooks",
            write(json!(".claude/hooks/x.sh")),
            "`.claude`",
        ),
        (
            "fs/create",
            "create",
            at(
                &ws,
                json!({ "path": ".claude/agents/x.md", "kind": "file" }),
            ),
            "`.claude`",
        ),
        (
            "fs/create",
            "createAbs",
            at(&ws, json!({ "path": "/tmp/x", "kind": "file" })),
            "absolute",
        ),
        (
            "fs/rename",
            "renameTo",
            at(&ws, json!({ "from": "a.txt", "to": ".claude/a.txt" })),
            "`.claude`",
        ),
        (
            "fs/rename",
            "renameFrom",
            at(&ws, json!({ "from": ".git/HEAD", "to": "HEAD" })),
            "`.git`",
        ),
        (
            "fs/rename",
            "renameOut",
            at(&ws, json!({ "from": "a.txt", "to": "../a.txt" })),
            "`..`",
        ),
        (
            "fs/copy",
            "copyInto",
            at(&ws, json!({ "from": "a.txt", "dir": ".git" })),
            "`.git`",
        ),
        (
            "fs/copy",
            "copyFrom",
            at(&ws, json!({ "from": ".coqo/settings.toml", "dir": "" })),
            "`.coqo`",
        ),
        (
            "fs/delete",
            "permanent",
            at(&ws, json!({ "path": "a.txt", "permanent": true })),
            "`permanent`",
        ),
        (
            "fs/delete",
            "deleteGit",
            at(&ws, json!({ "path": ".git" })),
            "`.git`",
        ),
        // A folder with something protected in it: the whole of it.
        (
            "fs/delete",
            "deleteHolder",
            at(&ws, json!({ "path": "sub" })),
            "`.git`",
        ),
        (
            "fs/rename",
            "renameHolder",
            at(&ws, json!({ "from": "sub", "to": "moved" })),
            "`.git`",
        ),
        (
            "fs/copy",
            "copyHolder",
            at(&ws, json!({ "from": "sub", "dir": "dir" })),
            "`.git`",
        ),
        (
            "fs/delete",
            "deleteWorktreeGit",
            json!({ "workspace": wt_ws.id, "root": wt_ws.roots[0].id, "path": ".git" }),
            "`.git`",
        ),
        (
            "fs/restore",
            "restore",
            at(
                &ws,
                json!({ "path": ".claude/settings.json", "restore": "x" }),
            ),
            "`.claude`",
        ),
        (
            "git/stage",
            "stageGit",
            at(&ws, json!({ "paths": [".git/config"] })),
            "`.git`",
        ),
        (
            "git/stage",
            "stageOut",
            at(&ws, json!({ "paths": ["../outside/secret.txt"] })),
            "`..`",
        ),
        (
            "git/stage",
            "stageSecond",
            at(&ws, json!({ "paths": ["a.txt", ".claude/settings.json"] })),
            "`.claude`",
        ),
        (
            "git/unstage",
            "unstage",
            at(&ws, json!({ "paths": [".coqo/settings.toml"] })),
            "`.coqo`",
        ),
        (
            "git/commit",
            "amend",
            at(&ws, json!({ "message": "x", "amend": true })),
            "`amend`",
        ),
    ];
    #[cfg(unix)]
    {
        cases.push((
            "mod/writeFile",
            "symlink",
            write(json!("out/secret.txt")),
            "outside",
        ));
        cases.push((
            "fs/delete",
            "deleteLink",
            at(&ws, json!({ "path": "out" })),
            "outside",
        ));
        cases.push((
            "fs/copy",
            "copyLink",
            at(&ws, json!({ "from": "out/secret.txt", "dir": "" })),
            "outside",
        ));
        cases.push((
            "git/stage",
            "stageLink",
            at(&ws, json!({ "paths": ["out/secret.txt"] })),
            "outside",
        ));
    }
    // Git writes that aren't in the API, with git.write granted.
    let not_in_api = [
        ("git/discard", at(&ws, json!({ "paths": ["a.txt"] }))),
        ("git/ignore", at(&ws, json!({ "paths": ["a.txt"] }))),
        ("git/push", at(&ws, json!({}))),
        ("git/fetch", at(&ws, json!({}))),
        ("git/pull", at(&ws, json!({}))),
        (
            "git/clone",
            json!({ "url": "file:///nowhere", "dir": "/tmp/x" }),
        ),
        ("git/stashPush", at(&ws, json!({}))),
        ("git/stashPop", at(&ws, json!({}))),
        ("git/stashApply", at(&ws, json!({}))),
        ("git/stashDrop", at(&ws, json!({}))),
        ("git/switchBranch", at(&ws, json!({ "name": "other" }))),
        ("git/createBranch", at(&ws, json!({ "name": "other" }))),
        ("git/addWorktree", at(&ws, json!({ "path": "/tmp/wt2" }))),
        ("git/removeWorktree", at(&ws, json!({ "path": wt }))),
    ];
    let mut steps: Vec<Value> = cases
        .iter()
        .map(|(method, label, params, _)| call(method, params.clone(), label))
        .collect();
    steps.extend(
        not_in_api
            .iter()
            .map(|(method, params)| call(method, params.clone(), method)),
    );
    let got = run(
        &env,
        &d,
        "intruder",
        &["workspace.write", "git.write"],
        steps,
    )
    .await;
    for (method, label, _, why) in &cases {
        let outcome = only(&got, label);
        let permission = if method.starts_with("git/") {
            "git.write"
        } else {
            "workspace.write"
        };
        assert_eq!(
            forbidden(&outcome),
            json!({ "method": method, "permission": permission }),
            "{label}"
        );
        assert!(message(&outcome).contains(why), "{label}: {outcome}");
    }
    for (method, _) in &not_in_api {
        assert_eq!(
            forbidden(&only(&got, method)),
            json!({ "method": method }),
            "{method}"
        );
    }
    for (path, text) in &untouched {
        assert_eq!(&files(path), text, "{}", path.display());
    }
    assert!(!repo.path().join(".claude/agents").exists());
    assert!(!repo.path().join(".claude/hooks").exists());
    assert!(!repo.path().join(".git/hooks/pre-commit").exists());
    assert_eq!(snapshot(&d, &repo, &ws).await, before);
    // The refusals are in the mod's log, for its author.
    let log = log_until(&d, "me.intruder", |l| {
        l.iter()
            .any(|l| l.text.starts_with("Refused: ") && l.text.contains("`.git`"))
    })
    .await;
    assert!(
        log.iter().any(|l| l.text.starts_with("Refused: ")),
        "{log:#?}"
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn git_write_stages_unstages_and_commits() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let got = run(
        &env,
        &d,
        "committer",
        &["git.write"],
        vec![
            call("git/stage", at(&ws, json!({ "paths": ["a.txt"] })), "stage"),
            call(
                "git/unstage",
                at(&ws, json!({ "paths": ["a.txt"] })),
                "unstage",
            ),
            call(
                "git/stage",
                at(&ws, json!({ "paths": ["a.txt"] })),
                "stageAgain",
            ),
            call(
                "git/commit",
                at(&ws, json!({ "message": "From a mod" })),
                "commit",
            ),
        ],
    )
    .await;
    for label in ["stage", "unstage", "stageAgain"] {
        assert_eq!(only(&got, label), json!({ "result": null }), "{label}");
    }
    assert_eq!(only(&got, "commit")["result"]["summary"], "From a mod");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "From a mod");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_file_is_a_revertible_buffer_change_made_by_the_mod() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let opened = d
        .client
        .request::<bm::Open>(bm::OpenParams {
            workspace: ws.id.clone(),
            root: ws.roots[0].id,
            path: "a.txt".into(),
            replica: None,
        })
        .await
        .unwrap();
    let mut changes = d
        .client
        .subscribe::<bm::Changes>(
            bm::ChangesParams {
                buffer: opened.buffer,
            },
            Some(opened.rev),
        )
        .await
        .unwrap();
    let got = run(
        &env,
        &d,
        "editor",
        &["workspace.write"],
        vec![call(
            "mod/writeFile",
            json!({ "workspace": ws.id, "path": "a.txt", "text": "from the mod\n" }),
            "write",
        )],
    )
    .await;
    assert_eq!(
        only(&got, "write"),
        json!({ "result": { "path": "a.txt", "buffer": true } })
    );
    // The change says who made it.
    let change = loop {
        let next = tokio::time::timeout(TIMEOUT, changes.next())
            .await
            .expect("a buffer change")
            .expect("the subscription is open")
            .unwrap()
            .event;
        if !next.edits.is_empty() {
            break next;
        }
    };
    assert_eq!(change.origin.kind, OriginKind::Mod);
    assert_eq!(change.origin.id.as_deref(), Some("me.editor"));
    assert_eq!(repo.read("a.txt"), "from the mod\n", "saved");

    // Revertible, like an agent's change.
    d.client
        .request::<bm::RevertChange>(bm::RevertParams {
            buffer: opened.buffer,
            rev: change.rev,
        })
        .await
        .unwrap();
    let reverted = d
        .client
        .request::<bm::Open>(bm::OpenParams {
            workspace: ws.id.clone(),
            root: ws.roots[0].id,
            path: "a.txt".into(),
            replica: Some(opened.replica.clone()),
        })
        .await
        .unwrap();
    assert_eq!(reverted.text, "changed\n");

    // Unsaved edits: refused, nothing written.
    d.client
        .notify::<bm::Edit>(bm::EditParams {
            buffer: opened.buffer,
            replica: opened.replica.clone(),
            base_rev: reverted.rev,
            client_seq: 1,
            edits: vec![bm::TextEdit {
                start: 0,
                end: 0,
                text: "mine ".into(),
            }],
        })
        .await
        .unwrap();
    let dirty_rev = loop {
        let next = tokio::time::timeout(TIMEOUT, changes.next())
            .await
            .expect("the user's edit")
            .expect("the subscription is open")
            .unwrap()
            .event;
        if next.origin.kind == OriginKind::Client && next.dirty {
            break next.rev;
        }
    };
    let on_disk = repo.read("a.txt");
    let got = rerun(
        &env,
        &d,
        "editor",
        vec![call(
            "mod/writeFile",
            json!({ "workspace": ws.id, "path": "a.txt", "text": "again\n" }),
            "dirty",
        )],
    )
    .await;
    assert_eq!(error(&only(&got, "dirty")).0, mcodes::SAVE_CONFLICT);
    assert_eq!(repo.read("a.txt"), on_disk);
    let now = d
        .client
        .request::<bm::Open>(bm::OpenParams {
            workspace: ws.id.clone(),
            root: ws.roots[0].id,
            path: "a.txt".into(),
            replica: Some(opened.replica.clone()),
        })
        .await
        .unwrap();
    assert_eq!((now.rev, now.text.as_str()), (dirty_rev, "mine changed\n"));
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mods_question_carries_its_name_and_its_answer_goes_back_to_it() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let anchors =
        json!([{ "root": ws.roots[0].id, "path": "a.txt", "lines": { "start": 0, "end": 0 } }]);
    let got = run(
        &env,
        &d,
        "asker",
        &["questions.write"],
        vec![
            call(
                "mod/createQuestion",
                json!({
                    "workspace": ws.id, "kind": "decision", "body": "Ship it?",
                    "options": [{ "label": "Yes" }, { "label": "No" }], "anchors": anchors,
                }),
                "ask",
            ),
            call(
                "mod/createQuestion",
                json!({ "workspace": ws.id, "kind": "annotation", "body": "Look here", "anchors": anchors }),
                "note",
            ),
            call(
                "mod/createQuestion",
                json!({ "workspace": ws.id, "kind": "clarification", "body": "Why?", "anchors": anchors }),
                "kept",
            ),
        ],
    )
    .await;
    let id = |label: &str| only(&got, label)["result"]["question"].as_u64().unwrap();
    let (ask, note, kept) = (id("ask"), id("note"), id("kept"));
    let list = d
        .client
        .request::<qm::List>(qm::ListParams {
            workspace: ws.id.clone(),
            root: None,
            path: None,
            session: None,
            include_closed: false,
        })
        .await
        .unwrap();
    assert_eq!(list.questions.len(), 3, "{list:?}");
    for q in &list.questions {
        assert_eq!(q.author, QuestionAuthor::Mod);
        assert_eq!(q.session.0, "me.asker");
        assert_eq!(q.mod_name.as_deref(), Some("Scratchpad"));
        assert!(!q.waiting && q.thread.is_empty(), "{q:?}");
    }
    let question = list.questions.iter().find(|q| q.id.0 == ask).unwrap();
    let yes = question.options[0].id.clone();

    // The user answers one and dismisses another: the mod hears both.
    d.client
        .request::<qm::Answer>(qm::AnswerParams {
            id: qm::QuestionId(ask),
            option: Some(yes.clone()),
            text: None,
        })
        .await
        .unwrap();
    d.client
        .request::<qm::Dismiss>(qm::QuestionParams {
            id: qm::QuestionId(note),
        })
        .await
        .unwrap();
    let log = log_until(&d, "me.asker", |l| {
        l.iter()
            .filter(|l| l.text.starts_with("notified question/answered "))
            .count()
            >= 2
    })
    .await;
    let notes: Vec<Value> = log
        .iter()
        .filter_map(|l| l.text.strip_prefix("notified question/answered "))
        .map(|p| serde_json::from_str(p).unwrap())
        .collect();
    assert_eq!(
        notes,
        [
            json!({ "question": ask, "answer": { "option": yes } }),
            json!({ "question": note }),
        ]
    );
    // No agent was asked or told: there is none, and no agent alert.
    let alerts = d
        .client
        .request::<am::List>(am::ListParams { workspace: None })
        .await
        .unwrap();
    assert!(
        alerts
            .alerts
            .iter()
            .all(|a| !a.source.starts_with("agents.")),
        "{alerts:?}"
    );

    // Its own question it may close; another mod's it may not.
    let got = run(
        &env,
        &d,
        "other",
        &["questions.write"],
        vec![call(
            "mod/closeQuestion",
            json!({ "question": kept }),
            "theirs",
        )],
    )
    .await;
    assert_eq!(
        forbidden(&only(&got, "theirs")),
        json!({ "method": "mod/closeQuestion", "permission": "questions.write" })
    );
    let got = rerun(
        &env,
        &d,
        "asker",
        vec![
            call("mod/closeQuestion", json!({ "question": ask }), "answered"),
            call(
                "mod/createQuestion",
                json!({ "workspace": ws.id, "kind": "info", "body": "FYI", "anchors": anchors }),
                "fyi",
            ),
        ],
    )
    .await;
    assert_eq!(
        only(&got, "answered"),
        json!({ "result": { "closed": false } })
    );
    let fyi = only(&got, "fyi")["result"]["question"].as_u64().unwrap();
    let got = rerun(
        &env,
        &d,
        "asker",
        vec![call("mod/closeQuestion", json!({ "question": fyi }), "own")],
    )
    .await;
    assert_eq!(only(&got, "own"), json!({ "result": { "closed": true } }));
    let client = &d.client;
    let status = |id: u64| async move {
        client
            .request::<qm::Get>(qm::QuestionParams {
                id: qm::QuestionId(id),
            })
            .await
            .unwrap()
            .status
    };
    assert_eq!(status(fyi).await, QuestionStatus::Dismissed);
    assert_eq!(status(kept).await, QuestionStatus::Open);

    // Removed: its open questions close.
    d.remove("me.asker", false).await.unwrap();
    assert_eq!(status(kept).await, QuestionStatus::Dismissed);
    d.stop().await;
}

/// #1010: a question asked as the mod's first request after `initialize`,
/// and answered the moment it shows, carries the mod's name and its answer
/// reaches the mod. Both are looked up by the mod's id, which the host
/// registers before it reads anything after the `initialize` answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_asked_right_after_initialize_is_named_and_its_answer_reaches_the_mod() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let mut changes = d
        .client
        .subscribe::<qm::Changes>(
            qm::ChangesParams {
                workspace: Some(ws.id.clone()),
            },
            None,
        )
        .await
        .unwrap();
    let anchors =
        json!([{ "root": ws.roots[0].id, "path": "a.txt", "lines": { "start": 0, "end": 0 } }]);
    let script = json!([
        { "initialize": 1 },
        call(
            "mod/createQuestion",
            json!({
                "workspace": ws.id, "kind": "decision", "body": "Ship it?",
                "options": [{ "label": "Yes" }, { "label": "No" }], "anchors": anchors,
            }),
            "ask",
        ),
        { "serve": {} },
    ]);
    // Installed after the daemon started: only its process tells the
    // daemon its name.
    let dir = api_mod(&env, "early", &["questions.write"], &script);
    turn_on(&d, &dir).await;

    let question = tokio::time::timeout(TIMEOUT, changes.next())
        .await
        .expect("the question shows")
        .expect("the subscription is open")
        .unwrap()
        .event;
    let yes = question.options[0].id.clone();
    d.client
        .request::<qm::Answer>(qm::AnswerParams {
            id: question.id,
            option: Some(yes.clone()),
            text: None,
        })
        .await
        .unwrap();
    assert_eq!(question.mod_name.as_deref(), Some("Scratchpad"));
    let log = log_until(&d, "me.early", |l| {
        l.iter()
            .any(|l| l.text.starts_with("notified question/answered "))
    })
    .await;
    let note: Value = log
        .iter()
        .find_map(|l| l.text.strip_prefix("notified question/answered "))
        .map(|p| serde_json::from_str(p).unwrap())
        .unwrap();
    assert_eq!(
        note,
        json!({ "question": question.id.0, "answer": { "option": yes } })
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_has_at_most_50_open_questions() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let anchors =
        json!([{ "root": ws.roots[0].id, "path": "a.txt", "lines": { "start": 0, "end": 0 } }]);
    let mut script = vec![json!({ "initialize": 1 })];
    script.push(json!({ "call": {
        "method": "mod/createQuestion",
        "params": { "workspace": ws.id, "kind": "annotation", "body": "Note", "anchors": anchors },
        "as": "note",
        "count": 51,
    } }));
    script.push(json!({ "serve": {} }));
    let dir = api_mod(&env, "chatty", &["questions.write"], &Value::Array(script));
    turn_on(&d, &dir).await;
    let got = answers(&d, "me.chatty", &[("note", 51)]).await;
    let (ok, busy): (Vec<&Value>, Vec<&Value>) =
        got["note"].iter().partition(|a| a.get("result").is_some());
    assert_eq!((ok.len(), busy.len()), (50, 1));
    assert_eq!(error(busy[0]).0, mcodes::MOD_BUSY);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mods_alerts_carry_its_name_replace_by_key_are_limited_and_resolve_when_it_is_off() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let raise = |key: &str, title: &str, link: Value| {
        let mut p = json!({ "key": key, "workspace": ws.id, "level": "error", "title": title });
        if !link.is_null() {
            p["link"] = link;
        }
        p
    };
    let tab = json!({ "kind": "tab", "tab": "notes", "params": { "build": 7 } });
    let mut steps = vec![
        call(
            "mod/raiseAlert",
            raise("build", "Build failed", tab.clone()),
            "first",
        ),
        call(
            "mod/raiseAlert",
            raise("build", "Build failed again", tab),
            "replace",
        ),
        call(
            "mod/raiseAlert",
            raise("x", "No such tab", json!({ "kind": "tab", "tab": "nope" })),
            "badTab",
        ),
        call(
            "mod/raiseAlert",
            json!({ "key": "f", "level": "info", "title": "File", "link": { "kind": "file", "root": 0, "path": "a.txt" } }),
            "noWorkspace",
        ),
        call("mod/raiseAlert", raise("", "No key", Value::Null), "noKey"),
        call(
            "mod/raiseAlert",
            raise("deploy", "Deployed", Value::Null),
            "deploy",
        ),
        call("mod/resolveAlert", json!({ "key": "deploy" }), "resolve"),
        call(
            "mod/resolveAlert",
            json!({ "key": "deploy" }),
            "resolveAgain",
        ),
    ];
    // 3 raised so far; 7 more fit in the minute, the 8th doesn't.
    steps.push(json!({ "call": {
        "method": "mod/raiseAlert",
        "params": raise("burst", "Burst", Value::Null),
        "as": "burst",
        "count": 8,
    } }));
    let labels = [
        "first",
        "replace",
        "badTab",
        "noWorkspace",
        "noKey",
        "deploy",
        "resolve",
        "resolveAgain",
    ];
    let mut script = vec![json!({ "initialize": 1 })];
    script.extend(steps);
    script.push(json!({ "serve": {} }));
    let dir = api_mod(&env, "alerter", &["alerts.raise"], &Value::Array(script));
    turn_on(&d, &dir).await;
    let mut want: Vec<(&str, usize)> = labels.iter().map(|l| (*l, 1)).collect();
    want.push(("burst", 8));
    let got = answers(&d, "me.alerter", &want).await;

    assert_eq!(only(&got, "first"), json!({ "result": { "raised": true } }));
    assert_eq!(
        only(&got, "replace"),
        json!({ "result": { "raised": true } })
    );
    for label in ["badTab", "noWorkspace", "noKey"] {
        assert_eq!(
            error(&only(&got, label)).0,
            coqo_protocol::codes::INVALID_PARAMS,
            "{label}"
        );
    }
    assert_eq!(
        only(&got, "resolve"),
        json!({ "result": { "resolved": true } })
    );
    assert_eq!(
        only(&got, "resolveAgain"),
        json!({ "result": { "resolved": false } })
    );
    let (ok, busy): (Vec<&Value>, Vec<&Value>) =
        got["burst"].iter().partition(|a| a.get("result").is_some());
    assert_eq!((ok.len(), busy.len()), (7, 1), "{got:?}");
    assert_eq!(error(busy[0]).0, mcodes::MOD_BUSY);

    // Marked with the mod's source, which is named after it.
    let settings = d.client.request::<am::GetSettings>(()).await.unwrap();
    let source = settings
        .sources
        .iter()
        .find(|s| s.id == "mod.me.alerter")
        .unwrap_or_else(|| panic!("{settings:?}"));
    assert_eq!(source.name, "Scratchpad");
    let alerts = d
        .client
        .request::<am::List>(am::ListParams { workspace: None })
        .await
        .unwrap()
        .alerts;
    let ours: Vec<&Alert> = alerts
        .iter()
        .filter(|a| a.source == "mod.me.alerter")
        .collect();
    assert_eq!(ours.len(), 3, "build, deploy, burst: {alerts:?}");
    let build = ours.iter().find(|a| a.key == "build").unwrap();
    assert_eq!(build.title, "Build failed again");
    assert_eq!(
        build.target,
        Some(am::AlertTarget::ModTab {
            mod_id: "me.alerter".into(),
            tab: "notes".into(),
            params: json!({ "build": 7 }),
        })
    );
    assert!(
        ours.iter()
            .find(|a| a.key == "deploy")
            .unwrap()
            .resolved_at
            .is_some()
    );

    // Turned off: what stands is resolved.
    d.disable("me.alerter").await.unwrap();
    let alerts = d
        .client
        .request::<am::List>(am::ListParams { workspace: None })
        .await
        .unwrap()
        .alerts;
    for a in alerts.iter().filter(|a| a.source == "mod.me.alerter") {
        assert!(a.resolved_at.is_some(), "{a:?}");
    }
    d.stop().await;
}
