// SPDX-License-Identifier: Apache-2.0

//! End-to-end tests: a real protocol client talking to the workspace service
//! through `coqo_protocol::Server::serve` over an in-memory pipe.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use coqo_protocol::methods::codes;
use coqo_protocol::methods::fs::{
    self as fsm, ChangesParams, EntryKind, FileTooLarge, PathParams, ReadParams,
};
use coqo_protocol::methods::workspace::{
    self as wsm, AddRootParams, EventsParams, OpenParams, RemoveRootParams, RenameParams,
    ReorderParams, RootId, SetAppearanceParams, SetStateParams, WorkspaceEvent, WorkspaceInfo,
    WorkspaceParams,
};
use coqo_protocol::{
    Client, ClientConfig, ErrorObject, Method, ProtocolError, Router, Server, ServerConfig,
    Subscription, Topic,
};
use coqo_storage::DataDirs;
use futures_util::StreamExt;
use serde_json::json;
use tempfile::TempDir;

use super::{WatchConfig, WorkspaceService, register};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Harness {
    data: TempDir,
    svc: Arc<WorkspaceService>,
    client: Client,
}

fn service(data: &Path) -> Arc<WorkspaceService> {
    let config = WatchConfig {
        debounce: Duration::from_millis(50),
        ..WatchConfig::default()
    };
    Arc::new(WorkspaceService::open_with(DataDirs::at(data), config).unwrap())
}

async fn connect(svc: &Arc<WorkspaceService>) -> Client {
    let router = register(Router::new(), Arc::clone(svc));
    let server = Server::new(router, ServerConfig::new("coqod", "test"));
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let (client, _notifications) = Client::connect(client_io, ClientConfig::new("test", "test"))
        .await
        .unwrap();
    client
}

impl Harness {
    async fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let svc = service(data.path());
        let client = connect(&svc).await;
        Self { data, svc, client }
    }

    async fn call<M: Method>(&self, params: M::Params) -> M::Result {
        self.client.request::<M>(params).await.unwrap()
    }

    async fn fail<M: Method>(&self, params: M::Params) -> ErrorObject
    where
        M::Result: std::fmt::Debug,
    {
        match self.client.request::<M>(params).await {
            Err(ProtocolError::Rpc(e)) => e,
            other => panic!("{} should fail, got {other:?}", M::NAME),
        }
    }

    async fn open(&self, path: &Path) -> WorkspaceInfo {
        self.call::<wsm::Open>(OpenParams {
            path: Some(path.to_str().unwrap().to_owned()),
            ..OpenParams::default()
        })
        .await
    }
}

async fn next<T: Topic>(sub: &mut Subscription<T>) -> (u64, T::Event) {
    let item = tokio::time::timeout(TIMEOUT, sub.next())
        .await
        .expect("event in time")
        .expect("subscription still open")
        .expect("event ok");
    (item.seq, item.event)
}

fn write(root: &Path, rel: &str, contents: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, contents).unwrap();
}

fn canonical(p: &Path) -> String {
    fs::canonicalize(p).unwrap().to_str().unwrap().to_owned()
}

fn at(ws: &WorkspaceInfo, root: usize, path: &str) -> PathParams {
    PathParams {
        workspace: ws.id.clone(),
        root: ws.roots[root].id,
        path: path.to_owned(),
    }
}

fn read(ws: &WorkspaceInfo, path: &str, max_bytes: Option<u64>) -> ReadParams {
    ReadParams {
        workspace: ws.id.clone(),
        root: ws.roots[0].id,
        path: path.to_owned(),
        max_bytes,
    }
}

fn id(ws: &WorkspaceInfo) -> WorkspaceParams {
    WorkspaceParams { id: ws.id.clone() }
}

// ---- workspaces -------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn open_is_idempotent_per_canonical_path() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let ws = h.open(folder.path()).await;
    assert!(ws.id.0.starts_with("ws-"));
    assert!(ws.open);
    assert_eq!(ws.roots.len(), 1);
    assert_eq!(ws.roots[0].path, canonical(folder.path()));
    assert_eq!(
        ws.name,
        folder.path().file_name().unwrap().to_str().unwrap()
    );

    // The same folder spelled differently is the same workspace.
    let spelled = format!("{}/./", folder.path().display());
    let again = h
        .call::<wsm::Open>(OpenParams {
            path: Some(spelled),
            ..OpenParams::default()
        })
        .await;
    assert_eq!(again.id, ws.id);
    #[cfg(unix)]
    {
        let link_dir = tempfile::tempdir().unwrap();
        let link = link_dir.path().join("link");
        std::os::unix::fs::symlink(folder.path(), &link).unwrap();
        assert_eq!(h.open(&link).await.id, ws.id);
    }

    let list = h.call::<wsm::List>(()).await;
    assert_eq!(list.workspaces.len(), 1);
    assert!(list.seq > 0);
    assert_eq!(h.call::<wsm::Get>(id(&ws)).await.id, ws.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn open_validates_params() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let both = OpenParams {
        path: Some(folder.path().to_str().unwrap().into()),
        id: Some("ws-x".into()),
        name: None,
    };
    assert_eq!(
        h.fail::<wsm::Open>(both).await.code,
        coqo_protocol::codes::INVALID_PARAMS
    );
    assert_eq!(
        h.fail::<wsm::Open>(OpenParams::default()).await.code,
        coqo_protocol::codes::INVALID_PARAMS
    );
    let missing = OpenParams {
        path: Some(folder.path().join("nope").to_str().unwrap().into()),
        ..OpenParams::default()
    };
    assert_eq!(h.fail::<wsm::Open>(missing).await.code, codes::NOT_FOUND);
    let unknown = OpenParams {
        id: Some("ws-unknown".into()),
        ..OpenParams::default()
    };
    assert_eq!(
        h.fail::<wsm::Open>(unknown).await.code,
        codes::UNKNOWN_WORKSPACE
    );
    assert_eq!(
        h.fail::<wsm::Get>(WorkspaceParams {
            id: "ws-unknown".into()
        })
        .await
        .code,
        codes::UNKNOWN_WORKSPACE
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn close_reopen_rename_and_remove() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let ws = h.open(folder.path()).await;

    let closed = h.call::<wsm::Close>(id(&ws)).await;
    assert!(!closed.open);
    // Closing again is a no-op.
    assert!(!h.call::<wsm::Close>(id(&ws)).await.open);

    let reopened = h
        .call::<wsm::Open>(OpenParams {
            id: Some(ws.id.clone()),
            ..OpenParams::default()
        })
        .await;
    assert!(reopened.open);
    assert!(reopened.last_opened_at >= ws.last_opened_at);

    let renamed = h
        .call::<wsm::Rename>(RenameParams {
            id: ws.id.clone(),
            name: "  Backend  ".into(),
        })
        .await;
    assert_eq!(renamed.name, "Backend");
    let empty = RenameParams {
        id: ws.id.clone(),
        name: " ".into(),
    };
    assert_eq!(
        h.fail::<wsm::Rename>(empty).await.code,
        coqo_protocol::codes::INVALID_PARAMS
    );

    // Daemon-side data goes with the workspace; the folder stays.
    let data_dir = DataDirs::at(h.data.path()).workspace_dir(&ws.id.0).unwrap();
    fs::create_dir_all(&data_dir).unwrap();
    write(folder.path(), "keep.txt", b"x");
    assert!(h.call::<wsm::Remove>(id(&ws)).await);
    assert!(!h.call::<wsm::Remove>(id(&ws)).await);
    assert!(!data_dir.exists());
    assert!(folder.path().join("keep.txt").exists());
    assert!(h.call::<wsm::List>(()).await.workspaces.is_empty());
    // A removed workspace's folder gets a new workspace (and a new id).
    assert_ne!(h.open(folder.path()).await.id, ws.id);
}

/// The rail's order (#193): `workspace/reorder` numbers the workspaces it
/// names, says so in a `Changed` event for each one that moved, and keeps
/// it across a restart.
#[tokio::test(flavor = "multi_thread")]
async fn reorder_sets_the_rail_order_for_every_client() {
    let folders: Vec<TempDir> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let data = {
        let h = Harness::new().await;
        let mut ws = Vec::new();
        for folder in &folders {
            ws.push(h.open(folder.path()).await);
        }
        assert!(ws.iter().all(|w| w.rail_position.is_none()));
        let head = h.call::<wsm::List>(()).await.seq;
        let mut sub = h
            .client
            .subscribe::<wsm::Events>(EventsParams::default(), Some(head))
            .await
            .unwrap();

        let order = [ws[2].id.clone(), ws[0].id.clone(), ws[1].id.clone()];
        h.call::<wsm::Reorder>(ReorderParams {
            ids: order.to_vec(),
        })
        .await;
        for (position, id) in (0i64..).zip(&order) {
            match next(&mut sub).await.1 {
                WorkspaceEvent::Changed { workspace } => {
                    assert_eq!(&workspace.id, id);
                    assert_eq!(workspace.rail_position, Some(position));
                }
                other => panic!("expected Changed, got {other:?}"),
            }
        }

        // Only what moved is announced.
        let swapped = [ws[2].id.clone(), ws[1].id.clone(), ws[0].id.clone()];
        h.call::<wsm::Reorder>(ReorderParams {
            ids: swapped.to_vec(),
        })
        .await;
        for id in [&ws[1].id, &ws[0].id] {
            match next(&mut sub).await.1 {
                WorkspaceEvent::Changed { workspace } => assert_eq!(&workspace.id, id),
                other => panic!("expected Changed, got {other:?}"),
            }
        }

        // An unknown workspace fails the whole call: nothing moves.
        let err = h
            .fail::<wsm::Reorder>(ReorderParams {
                ids: vec![ws[0].id.clone(), wsm::WorkspaceId("ws-nope".into())],
            })
            .await;
        assert_eq!(err.code, codes::UNKNOWN_WORKSPACE);
        let first = h.call::<wsm::Get>(id(&ws[0])).await;
        assert_eq!(first.rail_position, Some(2));
        h.data
    };

    // A new service on the same data directory, as after a daemon restart.
    let svc = service(data.path());
    let client = connect(&svc).await;
    let mut list = client.request::<wsm::List>(()).await.unwrap().workspaces;
    list.sort_by_key(|w| w.rail_position);
    let paths: Vec<String> = list.iter().map(|w| w.roots[0].path.clone()).collect();
    assert_eq!(
        paths,
        [2, 1, 0].map(|i| canonical(folders[i].path())),
        "the order survives a restart"
    );
}

/// A rail button's colour and icon (#1150): `workspace/setAppearance`
/// stores them, announces them in a `Changed` event (and only when they
/// change), clears them when left out, checks their shape, and keeps them
/// across a restart.
#[tokio::test(flavor = "multi_thread")]
async fn set_appearance_colours_the_rail_button_for_every_client() {
    let folder = tempfile::tempdir().unwrap();
    let appearance =
        |ws: &WorkspaceInfo, color: Option<&str>, icon: Option<&str>| SetAppearanceParams {
            id: ws.id.clone(),
            color: color.map(Into::into),
            icon: icon.map(Into::into),
        };
    let data = {
        let h = Harness::new().await;
        let ws = h.open(folder.path()).await;
        assert_eq!((ws.color.as_deref(), ws.icon.as_deref()), (None, None));
        let head = h.call::<wsm::List>(()).await.seq;
        let mut sub = h
            .client
            .subscribe::<wsm::Events>(EventsParams::default(), Some(head))
            .await
            .unwrap();

        let set = h
            .call::<wsm::SetAppearance>(appearance(&ws, Some("rose"), Some("rocket")))
            .await;
        assert_eq!(set.color.as_deref(), Some("rose"));
        assert_eq!(set.icon.as_deref(), Some("rocket"));
        match next(&mut sub).await.1 {
            WorkspaceEvent::Changed { workspace } => assert_eq!(workspace, set),
            other => panic!("expected Changed, got {other:?}"),
        }

        // The same again changes nothing and says nothing; the next
        // change is the next event.
        h.call::<wsm::SetAppearance>(appearance(&ws, Some("rose"), Some("rocket")))
            .await;
        let emoji = h
            .call::<wsm::SetAppearance>(appearance(&ws, None, Some(" 🦀 ")))
            .await;
        assert_eq!((emoji.color, emoji.icon.as_deref()), (None, Some("🦀")));
        match next(&mut sub).await.1 {
            WorkspaceEvent::Changed { workspace } => {
                assert_eq!(workspace.icon.as_deref(), Some("🦀"));
                assert_eq!(workspace.color, None);
            }
            other => panic!("expected Changed, got {other:?}"),
        }

        for (color, icon) in [
            (Some("Rose"), None),
            (Some("rose-ish"), None),
            (Some(&*"a".repeat(33)), None),
            (None, Some("two words")),
            (None, Some(&*"x".repeat(65))),
        ] {
            assert_eq!(
                h.fail::<wsm::SetAppearance>(appearance(&ws, color, icon))
                    .await
                    .code,
                coqo_protocol::codes::INVALID_PARAMS,
                "{color:?} {icon:?}"
            );
        }
        let unknown = SetAppearanceParams {
            id: wsm::WorkspaceId("ws-nope".into()),
            color: None,
            icon: None,
        };
        assert_eq!(
            h.fail::<wsm::SetAppearance>(unknown).await.code,
            codes::UNKNOWN_WORKSPACE
        );
        h.call::<wsm::SetAppearance>(appearance(&ws, Some("lavender"), Some("🦀")))
            .await;
        h.data
    };

    // A new service on the same data directory, as after a daemon restart.
    let svc = service(data.path());
    let client = connect(&svc).await;
    let list = client.request::<wsm::List>(()).await.unwrap().workspaces;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].color.as_deref(), Some("lavender"));
    assert_eq!(list[0].icon.as_deref(), Some("🦀"));
}

/// `WorkspaceInfo` from a daemon before #1150 (no `color`, no `icon`)
/// still reads, and one without them writes neither.
#[test]
fn workspace_info_without_appearance_round_trips() {
    let old = json!({
        "id": "ws-1",
        "name": "shop",
        "roots": [{ "id": 0, "path": "/code/shop", "name": "shop" }],
        "createdAt": 1,
        "lastOpenedAt": 2,
        "open": true,
    });
    let info: WorkspaceInfo = serde_json::from_value(old.clone()).unwrap();
    assert_eq!((info.color.as_deref(), info.icon.as_deref()), (None, None));
    assert_eq!(serde_json::to_value(&info).unwrap(), old);
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_root_workspaces() {
    let h = Harness::new().await;
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let ws = h.open(a.path()).await;
    let add = |path: &Path| AddRootParams {
        id: ws.id.clone(),
        path: path.to_str().unwrap().into(),
        name: Some("lib".into()),
    };
    let two = h.call::<wsm::AddRoot>(add(b.path())).await;
    assert_eq!(two.roots.len(), 2);
    assert_eq!(two.roots[1].path, canonical(b.path()));
    assert_eq!(two.roots[1].name, "lib");
    assert_ne!(two.roots[0].id, two.roots[1].id);
    // Adding the same folder again is a no-op.
    assert_eq!(h.call::<wsm::AddRoot>(add(b.path())).await, two);

    // Opening the second root's folder makes a separate workspace: only a
    // workspace's first root identifies it.
    assert_ne!(h.open(b.path()).await.id, ws.id);
    assert_eq!(h.open(a.path()).await.id, ws.id);

    write(b.path(), "lib.rs", b"pub fn f() {}");
    let listed = h.call::<fsm::ListDir>(at(&two, 1, "")).await;
    assert_eq!(listed.entries[0].name, "lib.rs");

    let first = two.roots[0].id;
    let one = h
        .call::<wsm::RemoveRoot>(RemoveRootParams {
            id: ws.id.clone(),
            root: first,
        })
        .await;
    assert_eq!(one.roots.len(), 1);
    assert_eq!(one.roots[0].id, two.roots[1].id);
    let last = RemoveRootParams {
        id: ws.id.clone(),
        root: one.roots[0].id,
    };
    assert_eq!(
        h.fail::<wsm::RemoveRoot>(last).await.code,
        coqo_protocol::codes::INVALID_PARAMS
    );
    let gone = RemoveRootParams {
        id: ws.id.clone(),
        root: first,
    };
    assert_eq!(
        h.fail::<wsm::RemoveRoot>(gone).await.code,
        codes::UNKNOWN_ROOT
    );
    // Root ids are never reused.
    let readded = h.call::<wsm::AddRoot>(add(a.path())).await;
    assert!(readded.roots.iter().all(|r| r.id != first));
    assert_eq!(
        h.fail::<fsm::ListDir>(PathParams {
            workspace: ws.id.clone(),
            root: first,
            path: String::new(),
        })
        .await
        .code,
        codes::UNKNOWN_ROOT
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn state_document() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let ws = h.open(folder.path()).await;
    let set = |key: &str, value| SetStateParams {
        id: ws.id.clone(),
        key: key.into(),
        value,
    };
    h.call::<wsm::SetState>(set("tabs", json!(["src/main.rs", "chat:1"])))
        .await;
    h.call::<wsm::SetState>(set("layout", json!({"sidebar": 240})))
        .await;
    h.call::<wsm::SetState>(set("layout", json!({"sidebar": 300})))
        .await;
    let state = h.call::<wsm::GetState>(id(&ws)).await;
    assert_eq!(state.entries.len(), 2);
    assert_eq!(state.entries["layout"], json!({"sidebar": 300}));
    h.call::<wsm::SetState>(set("tabs", json!(null))).await;
    let state = h.call::<wsm::GetState>(id(&ws)).await;
    assert_eq!(state.entries.keys().collect::<Vec<_>>(), vec!["layout"]);

    assert_eq!(
        h.fail::<wsm::SetState>(set("", json!(1))).await.code,
        coqo_protocol::codes::INVALID_PARAMS
    );
    assert_eq!(
        h.fail::<wsm::SetState>(set(&"k".repeat(129), json!(1)))
            .await
            .code,
        coqo_protocol::codes::INVALID_PARAMS
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn workspaces_and_state_survive_a_daemon_restart() {
    let data = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (before, seq) = {
        let svc = service(data.path());
        let client = connect(&svc).await;
        let ws = client
            .request::<wsm::Open>(OpenParams {
                path: Some(a.path().to_str().unwrap().into()),
                name: Some("App".into()),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        client
            .request::<wsm::AddRoot>(AddRootParams {
                id: ws.id.clone(),
                path: b.path().to_str().unwrap().into(),
                name: None,
            })
            .await
            .unwrap();
        client
            .request::<wsm::SetState>(SetStateParams {
                id: ws.id.clone(),
                key: "tabs".into(),
                value: json!(["README.md"]),
            })
            .await
            .unwrap();
        let list = client.request::<wsm::List>(()).await.unwrap();
        (list.workspaces, list.seq)
    };

    // A new service on the same data directory, as after a daemon restart.
    let svc = service(data.path());
    let client = connect(&svc).await;
    let list = client.request::<wsm::List>(()).await.unwrap();
    assert_eq!(list.workspaces, before);
    assert_eq!(list.seq, seq);
    assert_eq!(list.workspaces[0].name, "App");
    assert_eq!(list.workspaces[0].roots.len(), 2);
    let state = client
        .request::<wsm::GetState>(WorkspaceParams {
            id: before[0].id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(state.entries["tabs"], json!(["README.md"]));

    // The event history survives too, and new seqs continue after it.
    let mut sub = client
        .subscribe::<wsm::Events>(EventsParams::default(), Some(0))
        .await
        .unwrap();
    let kinds: Vec<_> = [
        next(&mut sub).await.1,
        next(&mut sub).await.1,
        next(&mut sub).await.1,
    ]
    .into_iter()
    .map(|e| super::events::kind(&e))
    .collect();
    assert_eq!(
        kinds,
        [
            "workspace.opened",
            "workspace.changed",
            "workspace.stateChanged"
        ]
    );
    client
        .request::<wsm::Close>(WorkspaceParams {
            id: before[0].id.clone(),
        })
        .await
        .unwrap();
    let (s, ev) = next(&mut sub).await;
    assert!(s > seq);
    assert!(matches!(ev, WorkspaceEvent::Closed { .. }));
}

// ---- workspace/events ---------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn events_are_live_resumable_and_filterable() {
    let h = Harness::new().await;
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let mut all = h
        .client
        .subscribe::<wsm::Events>(EventsParams::default(), None)
        .await
        .unwrap();
    assert_eq!(all.head(), 0);

    let wa = h.open(a.path()).await;
    let (s1, e1) = next(&mut all).await;
    assert_eq!(
        e1,
        WorkspaceEvent::Opened {
            workspace: wa.clone()
        }
    );

    let snapshot = h.call::<wsm::List>(()).await;
    assert_eq!(snapshot.seq, s1);

    let mut only_a = h
        .client
        .subscribe::<wsm::Events>(
            EventsParams {
                workspace: Some(wa.id.clone()),
            },
            Some(snapshot.seq),
        )
        .await
        .unwrap();

    let wb = h.open(b.path()).await;
    h.call::<wsm::SetState>(SetStateParams {
        id: wa.id.clone(),
        key: "layout".into(),
        value: json!({"split": true}),
    })
    .await;
    let closed = h.call::<wsm::Close>(id(&wa)).await;

    let (s2, e2) = next(&mut all).await;
    assert_eq!(e2, WorkspaceEvent::Opened { workspace: wb });
    let (s3, e3) = next(&mut all).await;
    assert_eq!(
        e3,
        WorkspaceEvent::StateChanged {
            id: wa.id.clone(),
            key: "layout".into(),
            value: json!({"split": true}),
        }
    );
    let (s4, e4) = next(&mut all).await;
    assert_eq!(e4, WorkspaceEvent::Closed { workspace: closed });
    assert!(s1 < s2 && s2 < s3 && s3 < s4);

    // The filtered feed skips b's event.
    assert_eq!(next(&mut only_a).await.0, s3);
    assert_eq!(next(&mut only_a).await.0, s4);

    // Resuming from an earlier seq replays exactly what came after it.
    let mut resumed = h
        .client
        .subscribe::<wsm::Events>(EventsParams::default(), Some(s2))
        .await
        .unwrap();
    assert_eq!(resumed.head(), s4);
    assert_eq!(next(&mut resumed).await.0, s3);
    assert_eq!(next(&mut resumed).await.0, s4);

    // A seq the log has never reached is a resume gap.
    let err = h
        .client
        .subscribe::<wsm::Events>(EventsParams::default(), Some(s4 + 10))
        .await
        .unwrap_err();
    assert_eq!(err.rpc().unwrap().code, coqo_protocol::codes::RESUME_GAP);
}

#[tokio::test(flavor = "multi_thread")]
async fn events_report_a_gap_when_retention_pruned_them() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let ws = h.open(folder.path()).await;
    for i in 0..3 {
        h.call::<wsm::SetState>(SetStateParams {
            id: ws.id.clone(),
            key: "k".into(),
            value: json!(i),
        })
        .await;
    }
    {
        let db = h.svc.db();
        let retention = coqo_storage::Retention {
            max_events: Some(1),
            max_age: None,
        };
        db.events()
            .prune(&retention, coqo_storage::Timestamp::now())
            .unwrap();
    }
    let err = h
        .client
        .subscribe::<wsm::Events>(EventsParams::default(), Some(0))
        .await
        .unwrap_err();
    assert_eq!(err.rpc().unwrap().code, coqo_protocol::codes::RESUME_GAP);
    // From the head it works.
    let head = h.call::<wsm::List>(()).await.seq;
    h.client
        .subscribe::<wsm::Events>(EventsParams::default(), Some(head))
        .await
        .unwrap();
}

// ---- fs/* ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn list_stat_and_read() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(root, ".gitignore", b"target/\n*.log\n");
    write(root, "src/main.rs", b"fn main() {}\n");
    write(root, "src/lib.rs", b"");
    write(root, "Readme.md", b"# hi\n");
    write(root, "build.log", b"noise");
    write(root, "target/debug/app", b"\x7fELF\xff\xfe");
    write(root, ".git/HEAD", b"ref: refs/heads/main\n");
    write(root, "big.txt", &vec![b'a'; 2048]);
    let ws = h.open(root).await;

    let top = h.call::<fsm::ListDir>(at(&ws, 0, "")).await.entries;
    let names: Vec<_> = top.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            ".git",
            "src",
            "target",
            ".gitignore",
            "big.txt",
            "build.log",
            "Readme.md"
        ]
    );
    let entry = |n: &str| top.iter().find(|e| e.name == n).unwrap();
    assert_eq!(entry("src").kind, EntryKind::Dir);
    assert!(!entry("src").ignored);
    assert!(entry("target").ignored);
    assert!(entry(".git").ignored);
    assert!(entry("build.log").ignored);
    assert!(!entry("Readme.md").ignored);
    assert_eq!(entry("Readme.md").size, 5);
    assert!(entry("Readme.md").mtime.is_some());
    assert!(!entry("Readme.md").symlink);

    let deep = h.call::<fsm::ListDir>(at(&ws, 0, "target/debug")).await;
    assert!(deep.entries.iter().all(|e| e.ignored));

    let stat = h.call::<fsm::Stat>(at(&ws, 0, "src/main.rs")).await;
    assert_eq!(stat.kind, EntryKind::File);
    assert_eq!(stat.size, 13);
    assert!(!stat.ignored);
    assert!(
        h.call::<fsm::Stat>(at(&ws, 0, "target/debug/app"))
            .await
            .ignored
    );
    assert_eq!(
        h.call::<fsm::Stat>(at(&ws, 0, "")).await.kind,
        EntryKind::Dir
    );

    let text = h
        .call::<fsm::ReadFile>(read(&ws, "./src//main.rs", None))
        .await;
    assert_eq!(text.text.as_deref(), Some("fn main() {}\n"));
    assert!(!text.binary);
    assert_eq!(text.size, 13);
    let bin = h
        .call::<fsm::ReadFile>(read(&ws, "target/debug/app", None))
        .await;
    assert!(bin.binary);
    assert_eq!(bin.text, None);
    assert_eq!(bin.size, 6);

    let err = h
        .fail::<fsm::ReadFile>(read(&ws, "big.txt", Some(1024)))
        .await;
    assert_eq!(err.code, codes::FILE_TOO_LARGE);
    let data: FileTooLarge = serde_json::from_value(err.data.unwrap()).unwrap();
    assert_eq!(
        data,
        FileTooLarge {
            size: 2048,
            limit: 1024
        }
    );
    assert_eq!(
        h.fail::<fsm::ReadFile>(read(&ws, "big.txt", Some(fsm::MAX_READ_LIMIT + 1)))
            .await
            .code,
        coqo_protocol::codes::INVALID_PARAMS
    );
    assert_eq!(
        h.fail::<fsm::ReadFile>(read(&ws, "src", None)).await.code,
        codes::NOT_A_FILE
    );
    assert_eq!(
        h.fail::<fsm::ListDir>(at(&ws, 0, "Readme.md")).await.code,
        codes::NOT_A_DIRECTORY
    );
    assert_eq!(
        h.fail::<fsm::Stat>(at(&ws, 0, "missing.rs")).await.code,
        codes::NOT_FOUND
    );
    assert_eq!(
        h.fail::<fsm::Stat>(PathParams {
            workspace: "ws-unknown".into(),
            root: RootId(1),
            path: String::new(),
        })
        .await
        .code,
        codes::UNKNOWN_WORKSPACE
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn paths_cannot_escape_the_workspace() {
    let h = Harness::new().await;
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("repo");
    write(&root, "a.txt", b"inside");
    write(outer.path(), "secret.txt", b"outside");
    let ws = h.open(&root).await;
    for bad in ["../secret.txt", "..", "a/../../secret.txt", "/etc/passwd"] {
        assert_eq!(
            h.fail::<fsm::ReadFile>(read(&ws, bad, None)).await.code,
            codes::PATH_OUTSIDE_WORKSPACE,
            "{bad}"
        );
        assert_eq!(
            h.fail::<fsm::Stat>(at(&ws, 0, bad)).await.code,
            codes::PATH_OUTSIDE_WORKSPACE,
            "{bad}"
        );
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn symlinks_are_confined_to_the_roots() {
    use std::os::unix::fs::symlink;
    let h = Harness::new().await;
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("repo");
    let other = outer.path().join("other");
    write(&root, "real/a.txt", b"inside");
    write(outer.path(), "secret/key.txt", b"outside");
    write(&other, "b.txt", b"second root");
    symlink(outer.path().join("secret/key.txt"), root.join("leak.txt")).unwrap();
    symlink(outer.path().join("secret"), root.join("leakdir")).unwrap();
    symlink(root.join("real/a.txt"), root.join("alias.txt")).unwrap();
    symlink("real", root.join("realdir")).unwrap();
    symlink(root.join("missing"), root.join("broken")).unwrap();
    symlink(other.join("b.txt"), root.join("to-other.txt")).unwrap();
    let ws = h.open(&root).await;

    let entries = h.call::<fsm::ListDir>(at(&ws, 0, "")).await.entries;
    let entry = |n: &str| entries.iter().find(|e| e.name == n).unwrap().clone();
    assert_eq!(entry("leak.txt").kind, EntryKind::Other);
    assert!(entry("leak.txt").symlink);
    assert_eq!(entry("leak.txt").size, 0);
    assert_eq!(entry("leakdir").kind, EntryKind::Other);
    assert_eq!(entry("broken").kind, EntryKind::Other);
    assert_eq!(entry("alias.txt").kind, EntryKind::File);
    assert_eq!(entry("alias.txt").size, 6);
    assert_eq!(entry("realdir").kind, EntryKind::Dir);
    assert!(entry("realdir").symlink);
    assert_eq!(
        entry("to-other.txt").kind,
        EntryKind::Other,
        "not a root yet"
    );

    for bad in ["leak.txt", "leakdir/key.txt", "to-other.txt"] {
        assert_eq!(
            h.fail::<fsm::ReadFile>(read(&ws, bad, None)).await.code,
            codes::PATH_OUTSIDE_WORKSPACE,
            "{bad}"
        );
    }
    assert_eq!(
        h.fail::<fsm::ListDir>(at(&ws, 0, "leakdir")).await.code,
        codes::PATH_OUTSIDE_WORKSPACE
    );
    assert_eq!(
        h.fail::<fsm::Stat>(at(&ws, 0, "broken")).await.code,
        codes::NOT_FOUND
    );
    let alias = h.call::<fsm::ReadFile>(read(&ws, "alias.txt", None)).await;
    assert_eq!(alias.text.as_deref(), Some("inside"));
    let stat = h.call::<fsm::Stat>(at(&ws, 0, "realdir")).await;
    assert!(stat.symlink);
    assert_eq!(stat.kind, EntryKind::Dir);
    assert_eq!(
        h.call::<fsm::ListDir>(at(&ws, 0, "realdir")).await.entries[0].name,
        "a.txt"
    );

    // Once `other` is a root too, a link into it stays inside the workspace.
    h.call::<wsm::AddRoot>(AddRootParams {
        id: ws.id.clone(),
        path: other.to_str().unwrap().into(),
        name: None,
    })
    .await;
    let linked = h
        .call::<fsm::ReadFile>(read(&ws, "to-other.txt", None))
        .await;
    assert_eq!(linked.text.as_deref(), Some("second root"));
}

// ---- fs/changes ---------------------------------------------------------------

async fn changes_until(sub: &mut Subscription<fsm::Changes>, want: &str) -> Vec<fsm::FsChanges> {
    let mut seen = Vec::new();
    loop {
        let (_, batch) = next(sub).await;
        let done = batch.rescan || batch.paths.iter().any(|p| p == want);
        seen.push(batch);
        if done {
            return seen;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_reports_debounced_changes() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(root, ".gitignore", b"target/\n");
    write(root, "src/main.rs", b"");
    fs::create_dir_all(root.join("target/debug")).unwrap();
    let ws = h.open(root).await;
    let mut sub = h
        .client
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: ws.id.clone(),
            },
            None,
        )
        .await
        .unwrap();

    // Noise first: inside an ignored dir and inside .git.
    write(root, "target/debug/app.o", b"x");
    write(root, ".git/index", b"x");
    write(root, "src/new.rs", b"fn f() {}");
    let seen = changes_until(&mut sub, "src/new.rs").await;
    let all: Vec<&String> = seen.iter().flat_map(|b| &b.paths).collect();
    assert!(seen.iter().all(|b| b.root == ws.roots[0].id));
    // Match whole path components: `.gitignore` is not inside `.git`, and
    // late setup events (FSEvents may deliver them after we subscribe) can
    // legitimately mention `.gitignore`, `src/main.rs` or the `target` dir
    // itself (an ignored entry appearing in a visible directory).
    let inside = |p: &str, dir: &str| {
        p.strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    assert!(
        !all.iter()
            .any(|p| inside(p, "target") || inside(p, ".git") || *p == ".git"),
        "{all:?}"
    );

    fs::remove_file(root.join("src/new.rs")).unwrap();
    changes_until(&mut sub, "src/new.rs").await;

    // A second subscriber shares the watcher.
    let mut second = h
        .client
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: ws.id.clone(),
            },
            None,
        )
        .await
        .unwrap();
    write(root, "Cargo.toml", b"[package]");
    changes_until(&mut second, "Cargo.toml").await;
    changes_until(&mut sub, "Cargo.toml").await;

    // Closing the workspace ends the subscriptions.
    h.call::<wsm::Close>(id(&ws)).await;
    let end = tokio::time::timeout(TIMEOUT, async {
        while let Some(item) = sub.next().await {
            item.unwrap();
        }
    })
    .await;
    assert!(end.is_ok(), "subscription ended");
    let err = h
        .client
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: ws.id.clone(),
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(err.rpc().unwrap().code, codes::WORKSPACE_CLOSED);
}

/// With no OS watcher left (the user's inotify instances are used up), the
/// daemon polls (#859): changes still come, in new folders too, and none
/// from ignored ones.
#[tokio::test(flavor = "multi_thread")]
async fn a_polling_watcher_reports_changes_too() {
    let data = tempfile::tempdir().unwrap();
    let config = WatchConfig {
        debounce: Duration::from_millis(50),
        poll: Some(Duration::from_millis(50)),
        ..WatchConfig::default()
    };
    let svc = Arc::new(WorkspaceService::open_with(DataDirs::at(data.path()), config).unwrap());
    let client = connect(&svc).await;
    let h = Harness { data, svc, client };
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(root, ".gitignore", b"target/\n");
    write(root, "src/main.rs", b"");
    fs::create_dir_all(root.join("target/debug")).unwrap();
    let ws = h.open(root).await;
    let mut sub = h
        .client
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: ws.id.clone(),
            },
            None,
        )
        .await
        .unwrap();

    write(root, "target/debug/app.o", b"x");
    write(root, "src/deep/new.rs", b"fn f() {}");
    let seen = changes_until(&mut sub, "src/deep/new.rs").await;
    assert!(seen.iter().all(|b| !b.rescan), "{seen:?}");
    let all: Vec<&String> = seen.iter().flat_map(|b| &b.paths).collect();
    assert!(!all.iter().any(|p| p.starts_with("target/")), "{all:?}");

    // In a folder watched from the start. (Not a file written earlier in
    // the same second: the scan compares whole-second times.)
    write(root, "src/lib.rs", b"");
    changes_until(&mut sub, "src/lib.rs").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_follows_added_roots() {
    let h = Harness::new().await;
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let ws = h.open(a.path()).await;
    let mut sub = h
        .client
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: ws.id.clone(),
            },
            None,
        )
        .await
        .unwrap();
    let two = h
        .call::<wsm::AddRoot>(AddRootParams {
            id: ws.id.clone(),
            path: b.path().to_str().unwrap().into(),
            name: None,
        })
        .await;
    write(b.path(), "added.txt", b"x");
    let seen = changes_until(&mut sub, "added.txt").await;
    let last = seen.last().unwrap();
    assert!(last.rescan || last.root == two.roots[1].id);
}

/// The folders below the workspace's first root with a watch of their own,
/// root-relative (on Linux; elsewhere the roots are watched recursively).
fn watches(h: &Harness, ws: &WorkspaceInfo) -> Vec<String> {
    let root = Path::new(&ws.roots[0].path);
    let watcher = h.svc.watchers().get(&ws.id).cloned().expect("watched");
    watcher
        .watched()
        .iter()
        .filter_map(|d| d.strip_prefix(root).ok()?.to_str().map(str::to_owned))
        .collect()
}

async fn subscribe_changes(h: &Harness, ws: &WorkspaceInfo) -> Subscription<fsm::Changes> {
    h.client
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: ws.id.clone(),
            },
            None,
        )
        .await
        .unwrap()
}

const CACHEDIR_TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n";

/// Issue #308: nothing inside an ignored folder, a nested repository or
/// worktree, a `CACHEDIR.TAG` cache or `node_modules` is watched, and a
/// build writing there makes no events at all.
#[tokio::test(flavor = "multi_thread")]
async fn watcher_puts_no_watches_inside_ignored_folders() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let root = &fs::canonicalize(folder.path()).unwrap();
    write(root, ".git/HEAD", b"ref: refs/heads/main\n");
    write(root, ".gitignore", b"gen/\n");
    write(root, "src/lib.rs", b"");
    write(root, "gen/out.rs", b"");
    write(root, "target/CACHEDIR.TAG", CACHEDIR_TAG);
    write(root, "target/debug/build/x.o", b"");
    write(root, "web/node_modules/left-pad/index.js", b"");
    write(root, ".claude/worktrees/agent/.git", b"gitdir: elsewhere\n");
    write(root, ".claude/worktrees/agent/target/debug/y.o", b"");
    write(root, "vendor/dep/.git/HEAD", b"ref: refs/heads/main\n");
    write(root, "vendor/dep/src/x.rs", b"");
    let ws = h.open(root).await;
    let mut sub = subscribe_changes(&h, &ws).await;
    if cfg!(target_os = "linux") {
        assert_eq!(
            watches(&h, &ws),
            ["", ".claude", ".claude/worktrees", "src", "vendor", "web"]
        );
    }

    // A rebuild: many writes in every kind of ignored folder.
    let watcher = h.svc.watchers().get(&ws.id).cloned().unwrap();
    let before = watcher.events_seen();
    for i in 0..100 {
        for dir in [
            "target/debug/build",
            "web/node_modules/left-pad",
            ".claude/worktrees/agent/target/debug",
            "vendor/dep/src",
            "gen",
        ] {
            write(root, &format!("{dir}/f{i}.o"), b"x");
        }
    }
    write(root, "src/new.rs", b"fn f() {}");
    let seen = changes_until(&mut sub, "src/new.rs").await;
    let all: Vec<&String> = seen.iter().flat_map(|b| &b.paths).collect();
    assert!(
        all.iter().all(|p| !p.ends_with(".o")),
        "nothing from inside ignored folders: {all:?}"
    );
    if cfg!(target_os = "linux") {
        let events = watcher.events_seen() - before;
        assert!(events < 20, "{events} OS events for 500 ignored writes");
    }
}

/// New folders are watched (and what was written in them before their watch
/// is reported), moved ones follow, and a folder that becomes a cache or a
/// repository stops being watched. Renames are still paired (issue #288).
#[tokio::test(flavor = "multi_thread")]
async fn watcher_follows_new_moved_and_newly_ignored_folders() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let root = &fs::canonicalize(folder.path()).unwrap();
    write(root, "src/lib.rs", b"");
    let ws = h.open(root).await;
    let mut renames = h.svc.renames_seen();
    let mut sub = subscribe_changes(&h, &ws).await;

    // Written right after the folders were made, before any watch on them.
    write(root, "src/a/b/x.rs", b"x");
    changes_until(&mut sub, "src/a/b/x.rs").await;
    write(root, "src/a/b/later.rs", b"x");
    changes_until(&mut sub, "src/a/b/later.rs").await;

    // A folder renamed outside Coqo: paired (not on macOS, whose FSEvents
    // reports the halves unpaired), and its files still watched.
    let paired = !cfg!(target_os = "macos");
    fs::rename(root.join("src/a"), root.join("src/c")).unwrap();
    if paired {
        let mv = tokio::time::timeout(TIMEOUT, renames.recv())
            .await
            .expect("rename in time")
            .unwrap();
        assert_eq!((mv.from.as_str(), mv.to.as_str()), ("src/a", "src/c"));
    }
    write(root, "src/c/b/y.rs", b"y");
    changes_until(&mut sub, "src/c/b/y.rs").await;
    // A file renamed outside Coqo, in the moved folder.
    fs::rename(root.join("src/c/b/y.rs"), root.join("src/c/b/z.rs")).unwrap();
    if paired {
        let mv = tokio::time::timeout(TIMEOUT, renames.recv())
            .await
            .expect("rename in time")
            .unwrap();
        assert_eq!(
            (mv.from.as_str(), mv.to.as_str()),
            ("src/c/b/y.rs", "src/c/b/z.rs")
        );
    } else {
        changes_until(&mut sub, "src/c/b/z.rs").await;
    }

    // Cargo makes its target folder, then tags it.
    write(root, "out/debug/a.o", b"");
    write(root, "out/CACHEDIR.TAG", CACHEDIR_TAG);
    write(root, "src/sentinel.rs", b"");
    changes_until(&mut sub, "src/sentinel.rs").await;
    // A worktree added below the root.
    write(root, "src/c/.git", b"gitdir: elsewhere\n");
    write(root, "src/sentinel2.rs", b"");
    changes_until(&mut sub, "src/sentinel2.rs").await;
    if cfg!(target_os = "linux") {
        let watched = watches(&h, &ws);
        assert!(
            !watched
                .iter()
                .any(|d| d.starts_with("out") || d.starts_with("src/c")),
            "{watched:?}"
        );
        assert!(watched.contains(&"src".to_owned()));
    }
    write(root, "out/debug/b.o", b"");
    write(root, "src/c/b/w.rs", b"");
    write(root, "src/sentinel3.rs", b"");
    let seen = changes_until(&mut sub, "src/sentinel3.rs").await;
    let all: Vec<&String> = seen.iter().flat_map(|b| &b.paths).collect();
    assert!(
        !all.iter()
            .any(|p| p.starts_with("out/") || p.starts_with("src/c/")),
        "{all:?}"
    );
}

/// Acceptance benchmark for #22: a 200k-file tree. Run with
/// `cargo test -p coqod --release -- --ignored --nocapture watcher_200k`.
///
/// Measures the time to set up the recursive watch, the daemon's CPU time
/// while the tree is idle, and the time to report a burst of 10k changes.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark: creates 200k files"]
async fn watcher_200k_files_benchmark() {
    use std::time::Instant;
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let t = Instant::now();
    for d in 0..2_000 {
        let dir = root.join(format!("pkg{}/mod{}", d / 50, d));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            fs::write(dir.join(format!("f{f}.rs")), b"").unwrap();
        }
    }
    eprintln!("created 200k files in {:?}", t.elapsed());
    let ws = h.open(root).await;

    let cpu0 = cpu_time();
    let t = Instant::now();
    let mut sub = h
        .client
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: ws.id.clone(),
            },
            None,
        )
        .await
        .unwrap();
    eprintln!(
        "watch setup: {:?} wall, {:?} cpu",
        t.elapsed(),
        cpu_time().zip(cpu0).map(|(a, b)| a - b)
    );

    let cpu0 = cpu_time();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let idle = cpu_time().zip(cpu0).map(|(a, b)| a - b);
    eprintln!("idle for 3 s: {idle:?} cpu");
    if let Some(idle) = idle {
        assert!(idle < Duration::from_millis(300), "idle watcher burns CPU");
    }

    let cpu0 = cpu_time();
    let t = Instant::now();
    for d in 0..100 {
        let dir = root.join(format!("pkg{}/mod{}", d / 50, d));
        for f in 0..100 {
            fs::write(dir.join(format!("f{f}.rs")), b"changed").unwrap();
        }
    }
    let mut reported = 0;
    let mut batches = 0;
    while reported < 10_000 {
        let (_, b) = next(&mut sub).await;
        batches += 1;
        if b.rescan {
            break;
        }
        reported += b.paths.len();
    }
    eprintln!(
        "10k changes reported in {batches} batches, {:?} wall, {:?} cpu",
        t.elapsed(),
        cpu_time().zip(cpu0).map(|(a, b)| a - b)
    );
}

/// This process's user + system CPU time (Linux only).
fn cpu_time() -> Option<Duration> {
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    // Fields after the command name, which is in parentheses.
    let rest = &stat[stat.rfind(')')? + 2..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let ticks: u64 = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    // USER_HZ is 100 on every mainstream Linux configuration.
    Some(Duration::from_millis(ticks * 10))
}

// ---- fs/find ----------------------------------------------------------------

fn find(ws: &WorkspaceInfo, query: &str, limit: Option<u32>) -> fsm::FindParams {
    fsm::FindParams {
        workspace: ws.id.clone(),
        query: query.to_owned(),
        limit,
    }
}

fn paths(found: &fsm::FindResult) -> Vec<&str> {
    found.matches.iter().map(|m| m.path.as_str()).collect()
}

/// Ask `fs/find` until `done` holds for its answer (the index follows the
/// watcher, a debounce window later).
async fn find_until(
    h: &Harness,
    ws: &WorkspaceInfo,
    query: &str,
    done: impl Fn(&fsm::FindResult) -> bool,
) -> fsm::FindResult {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let found = h.call::<fsm::Find>(find(ws, query, None)).await;
        if done(&found) {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "fs/find {query:?} never got there: {found:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn find_ranks_the_indexed_files() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(root, ".gitignore", b"target/\n*.log\n");
    for f in [
        "src/main.rs",
        "src/domain/lib.rs",
        "crates/app/src/main.rs",
        "target/debug/main.rs",
        "main.log",
        "README.md",
        "docs/über.md",
        ".git/main",
    ] {
        write(root, f, b"");
    }
    let ws = h.open(root).await;

    let found = h.call::<fsm::Find>(find(&ws, "main", None)).await;
    assert!(!found.indexing, "the first query waits for the index");
    assert_eq!(
        paths(&found),
        ["src/main.rs", "crates/app/src/main.rs", "src/domain/lib.rs"],
        "ignored files and .git are not indexed"
    );
    assert_eq!(found.total, 3);
    assert_eq!(found.files, 6, "{found:?}");
    assert_eq!(found.matches[0].root, ws.roots[0].id);
    assert_eq!(found.matches[0].positions, [4, 5, 6, 7]);
    assert!(found.matches[0].score > found.matches[2].score);

    // Smart case, limits, non-ASCII positions in bytes.
    assert!(paths(&h.call::<fsm::Find>(find(&ws, "Main", None)).await).is_empty());
    let one = h.call::<fsm::Find>(find(&ws, "main", Some(1))).await;
    assert_eq!((paths(&one), one.total), (vec!["src/main.rs"], 3));
    let uber = h.call::<fsm::Find>(find(&ws, "berm", None)).await;
    assert_eq!(paths(&uber), ["docs/über.md"]);
    assert_eq!(uber.matches[0].positions, [7, 8, 9, 11]);

    // No query: the files nearest the root first.
    let all = h.call::<fsm::Find>(find(&ws, "", Some(3))).await;
    assert_eq!(paths(&all), ["README.md", ".gitignore", "src/main.rs"]);
    assert_eq!(all.total, 6);

    let too_many = h
        .fail::<fsm::Find>(find(&ws, "x", Some(fsm::MAX_FIND_LIMIT + 1)))
        .await;
    assert_eq!(too_many.code, coqo_protocol::codes::INVALID_PARAMS);
    h.call::<wsm::Close>(id(&ws)).await;
    let closed = h.fail::<fsm::Find>(find(&ws, "main", None)).await;
    assert_eq!(closed.code, codes::WORKSPACE_CLOSED);
}

#[tokio::test(flavor = "multi_thread")]
async fn find_follows_creates_renames_and_deletes() {
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(root, ".gitignore", b"*.tmp\n");
    write(root, "src/old.rs", b"");
    write(root, "src/util/helpers.rs", b"");
    let ws = h.open(root).await;
    find_until(&h, &ws, "old", |f| paths(f) == ["src/old.rs"]).await;

    // Created: a file, a folder full of files, an ignored file.
    write(root, "src/fresh.rs", b"");
    write(root, "pkg/deep/er/nested.rs", b"");
    write(root, "scratch.tmp", b"");
    find_until(&h, &ws, "fresh", |f| paths(f) == ["src/fresh.rs"]).await;
    find_until(&h, &ws, "nested", |f| paths(f) == ["pkg/deep/er/nested.rs"]).await;
    assert!(paths(&h.call::<fsm::Find>(find(&ws, "scratch", None)).await).is_empty());

    // Renamed: a file, and a folder with everything in it.
    fs::rename(root.join("src/old.rs"), root.join("src/new.rs")).unwrap();
    fs::rename(root.join("src/util"), root.join("src/tools")).unwrap();
    find_until(&h, &ws, "new.rs", |f| paths(f) == ["src/new.rs"]).await;
    find_until(&h, &ws, "helpers", |f| paths(f) == ["src/tools/helpers.rs"]).await;
    assert!(paths(&h.call::<fsm::Find>(find(&ws, "old", None)).await).is_empty());

    // Deleted: a file and a folder.
    fs::remove_file(root.join("src/fresh.rs")).unwrap();
    fs::remove_dir_all(root.join("pkg")).unwrap();
    find_until(&h, &ws, "fresh", |f| f.matches.is_empty()).await;
    find_until(&h, &ws, "nested", |f| f.matches.is_empty()).await;

    // Ignored after the fact: a `.gitignore` edit.
    write(root, ".gitignore", b"*.tmp\nsrc/tools/\n");
    find_until(&h, &ws, "helpers", |f| f.matches.is_empty()).await;
    write(root, ".gitignore", b"*.tmp\n");
    find_until(&h, &ws, "helpers", |f| !f.matches.is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn find_covers_every_root() {
    let h = Harness::new().await;
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    write(a.path(), "api/handler.rs", b"");
    write(b.path(), "web/handler.ts", b"");
    let ws = h.open(a.path()).await;
    find_until(&h, &ws, "handler", |f| paths(f) == ["api/handler.rs"]).await;
    let two = h
        .call::<wsm::AddRoot>(AddRootParams {
            id: ws.id.clone(),
            path: b.path().to_str().unwrap().into(),
            name: None,
        })
        .await;
    let found = find_until(&h, &two, "handler", |f| f.matches.len() == 2).await;
    let mut roots: Vec<(RootId, &str)> = found
        .matches
        .iter()
        .map(|m| (m.root, m.path.as_str()))
        .collect();
    roots.sort();
    assert_eq!(
        roots,
        [
            (two.roots[0].id, "api/handler.rs"),
            (two.roots[1].id, "web/handler.ts")
        ]
    );
    h.call::<wsm::RemoveRoot>(RemoveRootParams {
        id: ws.id.clone(),
        root: two.roots[0].id,
    })
    .await;
    find_until(&h, &two, "handler", |f| paths(f) == ["web/handler.ts"]).await;
}

/// Acceptance benchmark for #162: `fs/find` over a generated 200k-file
/// tree, through a real client. Run with `cargo test -p coqod --release
/// --lib -- --ignored --nocapture find_200k`. The tree goes under the
/// workspace's `target/` (or `$COQO_BENCH_DIR`), not the system temp dir.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark: creates 200k files"]
async fn find_200k_files_benchmark() {
    use std::time::Instant;
    let base = std::env::var_os("COQO_BENCH_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bench"),
        std::path::PathBuf::from,
    );
    fs::create_dir_all(&base).unwrap();
    let folder = tempfile::tempdir_in(&base).unwrap();
    let root = folder.path();
    let words = [
        "editor", "buffer", "palette", "render", "session", "index", "watch", "tree", "layout",
        "theme",
    ];
    let t = Instant::now();
    let mut n = 0;
    for pkg in 0..20 {
        for module in 0..100 {
            let dir = root.join(format!(
                "packages/pkg{pkg}/src/{}_{module}",
                words[module % words.len()]
            ));
            fs::create_dir_all(&dir).unwrap();
            for f in 0..100 {
                let name = format!("{}{}_{f}.rs", words[(f + pkg) % words.len()], module);
                fs::write(dir.join(name), b"").unwrap();
                n += 1;
            }
        }
    }
    write(root, ".gitignore", b"target/\n");
    eprintln!("created {n} files in {:?}", t.elapsed());

    let h = Harness::new().await;
    let t = Instant::now();
    let ws = h.open(root).await;
    let first = h.call::<fsm::Find>(find(&ws, "", Some(1))).await;
    let built = t.elapsed();
    assert!(!first.indexing);
    assert_eq!(first.files, n + 1);
    eprintln!(
        "index of {} files ready {built:?} after workspace/open",
        first.files
    );

    let mut worst = Duration::ZERO;
    for query in [
        "e",
        "pal",
        "editor",
        "pkg7render",
        "packages/pkg19/src/theme_99/theme",
        "tree42_7.rs",
        "zzzz",
        "",
    ] {
        let mut times = Vec::new();
        let mut last = None;
        for _ in 0..15 {
            let t = Instant::now();
            last = Some(h.call::<fsm::Find>(find(&ws, query, None)).await);
            times.push(t.elapsed());
        }
        times.sort();
        let (median, max) = (times[times.len() / 2], times[times.len() - 1]);
        worst = worst.max(median);
        let last = last.unwrap();
        eprintln!(
            "fs/find {query:?}: median {median:?}, max {max:?} ({} matches, best {:?})",
            last.total,
            last.matches.first().map(|m| &m.path)
        );
    }
    if !cfg!(debug_assertions) {
        assert!(
            worst < Duration::from_millis(50),
            "fs/find too slow: {worst:?}"
        );
    }
}

// ---- token scopes -----------------------------------------------------------

async fn connect_with_token(
    svc: &Arc<WorkspaceService>,
    auth: &crate::auth::Auth,
    token: coqo_protocol::SessionToken,
) -> Client {
    let router = register(Router::new(), Arc::clone(svc));
    let mut config = ServerConfig::new("coqod", "test");
    config.authenticator = Some(Arc::new(auth.clone()));
    let server = Server::new(router, config);
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let mut config = ClientConfig::new("test", "test");
    config.token = Some(token);
    Client::connect(client_io, config).await.unwrap().0
}

fn assert_forbidden(e: &ProtocolError) {
    assert_eq!(
        e.rpc().map(|e| e.code),
        Some(coqo_protocol::codes::FORBIDDEN),
        "{e}"
    );
}

async fn forbidden<M: Method>(client: &Client, params: M::Params)
where
    M::Result: std::fmt::Debug,
{
    match client.request::<M>(params).await {
        Err(e) => assert_forbidden(&e),
        Ok(r) => panic!("{} should be forbidden, got {r:?}", M::NAME),
    }
}

/// A token scoped to workspace A cannot call into workspace B, nor manage
/// workspaces; the daemon token can do everything.
#[tokio::test]
async fn a_session_token_stays_in_its_workspace() {
    let data = tempfile::tempdir().unwrap();
    let svc = service(data.path());
    let auth = crate::auth::Auth::generate().unwrap();
    let admin = connect_with_token(&svc, &auth, auth.daemon_token()).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write(dir_a.path(), "a.txt", b"in a");
    write(dir_b.path(), "b.txt", b"in b");
    let open = |dir: &TempDir| OpenParams {
        path: Some(dir.path().to_str().unwrap().to_owned()),
        ..OpenParams::default()
    };
    let a = admin.request::<wsm::Open>(open(&dir_a)).await.unwrap();
    let b = admin.request::<wsm::Open>(open(&dir_b)).await.unwrap();

    let token = auth
        .issue_ticket(a.id.0.clone(), "session-1", crate::auth::TICKET_TTL)
        .unwrap();
    let agent = connect_with_token(&svc, &auth, token).await;

    // Its own workspace works.
    agent
        .request::<fsm::ReadFile>(read(&a, "a.txt", None))
        .await
        .unwrap();
    agent.request::<fsm::ListDir>(at(&a, 0, "")).await.unwrap();
    agent
        .request::<wsm::Get>(WorkspaceParams { id: a.id.clone() })
        .await
        .unwrap();
    agent
        .subscribe::<wsm::Events>(
            EventsParams {
                workspace: Some(a.id.clone()),
            },
            None,
        )
        .await
        .unwrap();

    // Workspace B does not.
    forbidden::<fsm::ReadFile>(&agent, read(&b, "b.txt", None)).await;
    forbidden::<fsm::ListDir>(&agent, at(&b, 0, "")).await;
    forbidden::<fsm::Stat>(&agent, at(&b, 0, "b.txt")).await;
    forbidden::<wsm::Get>(&agent, WorkspaceParams { id: b.id.clone() }).await;
    forbidden::<wsm::GetState>(&agent, WorkspaceParams { id: b.id.clone() }).await;
    forbidden::<wsm::SetState>(
        &agent,
        SetStateParams {
            id: b.id.clone(),
            key: "k".into(),
            value: json!(1),
        },
    )
    .await;
    for params in [
        EventsParams {
            workspace: Some(b.id.clone()),
        },
        EventsParams::default(),
    ] {
        let e = agent
            .subscribe::<wsm::Events>(params, None)
            .await
            .unwrap_err();
        assert_forbidden(&e);
    }
    let e = agent
        .subscribe::<fsm::Changes>(
            ChangesParams {
                workspace: b.id.clone(),
            },
            None,
        )
        .await
        .unwrap_err();
    assert_forbidden(&e);

    // Managing workspaces needs the daemon token, even for its own.
    forbidden::<wsm::List>(&agent, ()).await;
    forbidden::<wsm::Open>(&agent, open(&dir_b)).await;
    forbidden::<wsm::AddRoot>(
        &agent,
        AddRootParams {
            id: a.id.clone(),
            path: dir_b.path().to_str().unwrap().to_owned(),
            name: None,
        },
    )
    .await;
    forbidden::<wsm::Close>(&agent, WorkspaceParams { id: a.id.clone() }).await;
    // The state document is the UI's.
    forbidden::<wsm::SetState>(
        &agent,
        SetStateParams {
            id: a.id.clone(),
            key: "k".into(),
            value: json!(1),
        },
    )
    .await;

    // The daemon token reaches both.
    admin
        .request::<fsm::ReadFile>(read(&b, "b.txt", None))
        .await
        .unwrap();
    assert_eq!(
        admin
            .request::<wsm::List>(())
            .await
            .unwrap()
            .workspaces
            .len(),
        2
    );
}

// ---- watcher start ----------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn callers_that_ask_at_once_share_one_watcher_start() {
    // Opening starts the file index, which asks for the watcher; the UI's
    // `fs/changes`, `git/changes` and the buffers ask at the same moment.
    // Setting up the watches walks the tree once, not once per caller (#608).
    let h = Harness::new().await;
    let folder = tempfile::tempdir().unwrap();
    for i in 0..50 {
        write(folder.path(), &format!("d{i}/e/f.txt"), b"x");
    }
    let ws = h.open(folder.path()).await;
    let params = || ChangesParams {
        workspace: ws.id.clone(),
    };
    let feeds =
        futures_util::future::join_all((0..4).map(|_| h.svc.fs_changes(params(), None))).await;
    assert!(feeds.iter().all(Result::is_ok));
    assert_eq!(h.svc.watchers_started(), 1);
}
