// SPDX-License-Identifier: Apache-2.0

use std::path::PathBuf;
use std::sync::Arc;

use coqo_mods::Permission;
use coqo_protocol::RouteKind;
use coqo_protocol::methods::codes;
use coqo_protocol::modapi::{ALLOWLIST, AllowedKind, never_allowlisted};

use super::*;

fn launch(granted: &[Permission]) -> ModLaunch {
    let manifest = coqo_mods::manifest::parse(
        r#"
api = 1
id = "me.test"
name = "Test"
version = "0.1.0"
description = "A test."
run = ["true"]
"#,
    )
    .manifest
    .expect("a valid manifest");
    ModLaunch {
        id: "me.test".into(),
        dir: PathBuf::from("/nowhere"),
        data_dir: PathBuf::from("/nowhere/data"),
        manifest: Arc::new(manifest),
        granted: granted.to_vec(),
        consent_sha256: "0".repeat(64),
        by_agent: false,
    }
}

fn data(e: &ErrorObject) -> ModForbidden {
    serde_json::from_value(e.data.clone().expect("data")).unwrap()
}

/// The ADR's permissions: the reads this task built, then the writes
/// (#938, #939), which add their entries to the same table.
const ADR_PERMISSIONS: [&str; 10] = [
    "workspace.read",
    "git.read",
    "agents.read",
    "editor.read",
    "keychain",
    "edits.propose",
    "workspace.write",
    "git.write",
    "questions.write",
    "alerts.raise",
];

/// The pin (ADR 0055, "Testing"): every allowlisted name is a route of the
/// daemon's router of the right kind (or a mod-only method, which isn't a
/// route), none is on the never-allowlisted list, and every permission is
/// one of the ADR's.
#[tokio::test]
async fn every_allowlisted_name_is_a_real_route_of_its_kind() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = crate::routes::tests::context(dir.path());
    let routes = crate::routes::router(&ctx).unwrap().routes();
    for allowed in ALLOWLIST {
        let kinds: Vec<RouteKind> = routes
            .iter()
            .filter(|r| r.name == allowed.name)
            .map(|r| r.kind)
            .collect();
        let expected = match allowed.kind {
            AllowedKind::Method => vec![RouteKind::Method],
            AllowedKind::Topic => vec![RouteKind::Topic],
            AllowedKind::Mod => vec![],
        };
        assert_eq!(kinds, expected, "{allowed:?}");
        if allowed.kind == AllowedKind::Mod {
            assert!(allowed.name.starts_with("mod/"), "{allowed:?}");
        }
        assert!(!never_allowlisted(allowed.name), "{allowed:?}");
        assert!(ADR_PERMISSIONS.contains(&allowed.permission), "{allowed:?}");
        assert!(
            Permission::from_id(allowed.permission).is_some(),
            "{allowed:?}"
        );
    }
    // The never list names real routes, so it means something.
    for never in [
        "secrets/set",
        "settings/set",
        "sessions/prompt",
        "questions/ask",
    ] {
        assert!(routes.iter().any(|r| r.name == never), "{never}");
    }
}

/// No git or file route outside the table is open to a mod, whatever it
/// was granted: the git writes beyond stage, unstage and commit (discard,
/// stash, branches, worktrees, anything with a remote) stay closed.
#[tokio::test]
async fn no_other_git_or_fs_route_is_open_to_a_mod() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = crate::routes::tests::context(dir.path());
    let routes = crate::routes::router(&ctx).unwrap().routes();
    let all = launch(&Permission::ALL);
    let mut closed = Vec::new();
    for route in &routes {
        let name = route.name.to_string();
        if !(name.starts_with("git/") || name.starts_with("fs/")) {
            continue;
        }
        if route.kind == RouteKind::Method && modapi::allowed(&name).is_some() {
            continue;
        }
        if route.kind == RouteKind::Topic && check(&name, &all, true).is_ok() {
            continue;
        }
        let e = gate(&name, &all).unwrap_err();
        assert_eq!(data(&e).permission, None, "{name}");
        closed.push(name);
    }
    for name in [
        "git/discard",
        "git/push",
        "git/fetch",
        "git/pull",
        "git/clone",
        "git/stashPush",
        "git/stashPop",
        "git/switchBranch",
        "git/createBranch",
        "git/addWorktree",
        "git/removeWorktree",
        "git/ignore",
    ] {
        assert!(closed.iter().any(|c| c == name), "{name} in {closed:?}");
    }
}

/// Every router write in the table has its own check in
/// [`ModWrites::check`]: none reaches the catch-all refusal, so none goes
/// on unchecked (they fail here only for the empty params).
#[tokio::test]
async fn every_router_write_has_a_path_check() {
    let writes = ModWrites::default();
    let (mut checked, mut reads) = (0, 0);
    for allowed in ALLOWLIST {
        let write = modapi::WRITE_PERMISSIONS.contains(&allowed.permission);
        if allowed.kind != AllowedKind::Method {
            continue;
        }
        let result = writes.check(allowed, Some(&serde_json::json!({}))).await;
        if write {
            let e = result.unwrap_err();
            assert_eq!(
                e.code,
                coqo_protocol::codes::INVALID_PARAMS,
                "{allowed:?}: {e:?}"
            );
            checked += 1;
        } else if PATH_READS.contains(&allowed.name) {
            // Reads that name a path have theirs checked too (#1025).
            let e = result.unwrap_err();
            assert_eq!(
                e.code,
                coqo_protocol::codes::INVALID_PARAMS,
                "{allowed:?}: {e:?}"
            );
            reads += 1;
        } else {
            assert!(result.is_ok(), "{allowed:?}");
        }
    }
    assert_eq!(
        checked, 8,
        "fs/create, rename, copy, delete, restore; git/stage, unstage, commit"
    );
    assert_eq!(reads, PATH_READS.len());
}

/// The router reads that name a path in a root, checked by
/// `ModWrites::check_read`.
const PATH_READS: &[&str] = &["fs/list", "fs/stat", "fs/read", "git/diff", "git/blame"];

#[test]
fn initialize_lists_the_writes_the_grant_opens() {
    assert_eq!(
        methods(&launch(&[Permission::WorkspaceWrite])),
        [
            "fs/create",
            "fs/rename",
            "fs/copy",
            "fs/delete",
            "fs/restore",
            "mod/writeFile"
        ]
    );
    assert_eq!(
        methods(&launch(&[Permission::GitWrite])),
        ["git/stage", "git/unstage", "git/commit"]
    );
    assert_eq!(
        methods(&launch(&[Permission::QuestionsWrite])),
        ["mod/createQuestion", "mod/closeQuestion"]
    );
    assert_eq!(
        methods(&launch(&[Permission::AlertsRaise])),
        ["mod/raiseAlert", "mod/resolveAlert"]
    );
    assert_eq!(
        methods(&launch(&[Permission::EditsPropose])),
        ["mod/proposeEdit", "mod/withdrawProposal"]
    );
}

#[test]
fn granted_calls_pass_the_gate_and_others_are_forbidden() {
    let reads = launch(&[Permission::GitRead]);
    let Ok(Gate::Call(allowed)) = gate("git/status", &reads) else {
        panic!("git/status is granted");
    };
    assert_eq!(allowed.permission, "git.read");
    assert_eq!(gate("coqo/subscribe", &reads), Ok(Gate::Subscribe));
    assert_eq!(gate("coqo/unsubscribe", &reads), Ok(Gate::Unsubscribe));

    // Allowlisted, not granted: names the permission.
    let e = gate("fs/read", &reads).unwrap_err();
    assert_eq!(e.code, codes::MOD_FORBIDDEN);
    assert_eq!(
        data(&e),
        ModForbidden {
            method: "fs/read".into(),
            permission: Some("workspace.read".into()),
        }
    );
    assert!(e.message.contains("`workspace.read`"), "{}", e.message);

    // Never allowlisted, or unknown: no permission opens them.
    let all = launch(&Permission::ALL);
    for name in [
        "secrets/list",
        "settings/set",
        "sessions/prompt",
        "terminal/write",
        "no/such",
    ] {
        let e = gate(name, &all).unwrap_err();
        assert_eq!(e.code, codes::MOD_FORBIDDEN, "{name}");
        assert_eq!(data(&e).permission, None, "{name}");
    }
    // A topic isn't a method, and a method isn't a topic.
    assert!(gate("git/changes", &all).is_err());
    assert!(check("git/status", &all, true).is_err());
    assert!(check("git/changes", &all, true).is_ok());
    assert!(check("git/changes", &reads, true).is_ok());
    assert!(check("fs/changes", &reads, true).is_err());
}

#[test]
fn initialize_lists_what_the_grant_opens() {
    assert_eq!(methods(&launch(&[])), Vec::<String>::new());
    assert_eq!(
        methods(&launch(&[Permission::EditorRead])),
        ["editor/getContext"]
    );
    assert_eq!(
        methods(&launch(&[Permission::Keychain])),
        ["mod/secretGet", "mod/secretSet", "mod/secretDelete"]
    );
    let git = methods(&launch(&[Permission::GitRead]));
    assert_eq!(git.first().map(String::as_str), Some("git/status"));
    assert!(git.contains(&"git/changes".to_owned()), "{git:?}");
    assert_eq!(
        &git[git.len() - 2..],
        ["coqo/subscribe", "coqo/unsubscribe"]
    );
    assert!(!git.iter().any(|m| m.starts_with("fs/")), "{git:?}");
}

#[test]
fn keychain_keys_stay_in_the_mods_namespace() {
    assert_eq!(
        secret_key("acme.jira", "token").unwrap().as_str(),
        "mod.acme.jira:token"
    );
    // A dotted name can't reach another mod's keys: `acme` + `jira.token`
    // is not `acme.jira` + `token`.
    assert_eq!(
        secret_key("acme", "jira.token").unwrap().as_str(),
        "mod.acme:jira.token"
    );
    for bad in ["..", "a..b", "github:github.com", "../token", "Token", ""] {
        let e = secret_key("acme.jira", bad).unwrap_err();
        assert_eq!(e.code, codes::MOD_FORBIDDEN, "{bad}");
    }
}

#[test]
fn in_flight_calls_are_bounded() {
    let in_flight = InFlight::default();
    let mut waiting: Vec<Waiting> = (0..MAX_IN_FLIGHT)
        .map(|_| in_flight.enter().expect("room"))
        .collect();
    assert!(in_flight.enter().is_none(), "one over the limit");
    assert!(in_flight.enter().is_none(), "still over");
    waiting.pop();
    let one_more = in_flight.enter();
    assert!(one_more.is_some(), "one answered, one more fits");
    assert!(in_flight.enter().is_none(), "and no other");
}
