// SPDX-License-Identifier: Apache-2.0

//! `scratch/*` through a real protocol client, on a real workspace and data
//! directory.

use std::path::Path;
use std::sync::Arc;

use coqo_protocol::methods::codes;
use coqo_protocol::methods::scratch::{
    self as sm, PutScratchParams, SaveScratchParams, ScratchId, ScratchParams,
};
use coqo_protocol::methods::workspace::{self as wsm, RootId, WorkspaceId};
use coqo_protocol::{Client, ClientConfig, Method, ProtocolError, Router, Server, ServerConfig};
use coqo_storage::DataDirs;
use tempfile::TempDir;

use super::{ScratchService, register};
use crate::workspace::{self, WorkspaceService};

struct Harness {
    client: Client,
    workspace: WorkspaceId,
    root: RootId,
}

impl Harness {
    /// A daemon on `data`, with `folder` open as a workspace.
    async fn start(data: &Path, folder: &Path) -> Self {
        let dirs = DataDirs::at(data);
        let workspaces = Arc::new(WorkspaceService::open(dirs.clone()).unwrap());
        let router = workspace::register(Router::new(), Arc::clone(&workspaces));
        let router = register(router, ScratchService::new(workspaces, dirs));
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move { server.serve(server_io).await });
        let (client, _) = Client::connect(client_io, ClientConfig::new("test", "test"))
            .await
            .unwrap();
        let info = client
            .request::<wsm::Open>(wsm::OpenParams {
                path: Some(folder.to_str().unwrap().to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        Self {
            client,
            workspace: info.id,
            root: info.roots[0].id,
        }
    }

    async fn call<M: Method>(&self, params: M::Params) -> Result<M::Result, i64> {
        self.client.request::<M>(params).await.map_err(|e| match e {
            ProtocolError::Rpc(e) => e.code,
            other => panic!("{} failed: {other}", M::NAME),
        })
    }

    fn id(&self, id: &str) -> ScratchParams {
        ScratchParams {
            workspace: self.workspace.clone(),
            id: ScratchId(id.into()),
        }
    }

    async fn put(&self, id: &str, text: &str, language: Option<&str>) -> Result<(), i64> {
        self.call::<sm::Put>(PutScratchParams {
            workspace: self.workspace.clone(),
            id: ScratchId(id.into()),
            title: "Scratch 1".into(),
            text: text.into(),
            language: language.map(str::to_owned),
        })
        .await
    }
}

fn dirs() -> (TempDir, TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

#[tokio::test]
async fn a_scratch_file_is_kept_replaced_and_forgotten() {
    let (data, folder) = dirs();
    let h = Harness::start(data.path(), folder.path()).await;
    assert_eq!(
        h.call::<sm::Get>(h.id("s1")).await,
        Err(codes::NOT_FOUND),
        "nothing yet"
    );

    h.put("s1", "first notes", None).await.unwrap();
    h.put("s1", "fn main() {}", Some("rust")).await.unwrap();
    let file = h.call::<sm::Get>(h.id("s1")).await.unwrap();
    assert_eq!(file.title, "Scratch 1");
    assert_eq!(file.text, "fn main() {}");
    assert_eq!(file.language.as_deref(), Some("rust"));
    assert!(file.updated_at_ms > 0);

    let deleted = h.call::<sm::Delete>(h.id("s1")).await.unwrap();
    assert!(deleted.deleted);
    assert_eq!(h.call::<sm::Get>(h.id("s1")).await, Err(codes::NOT_FOUND));
    assert!(!h.call::<sm::Delete>(h.id("s1")).await.unwrap().deleted);

    // Nothing of it ever reached the folder.
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn scratch_files_survive_a_daemon_restart() {
    let (data, folder) = dirs();
    let h = Harness::start(data.path(), folder.path()).await;
    h.put("s1", "remember the milk", Some("markdown"))
        .await
        .unwrap();
    drop(h);

    let h = Harness::start(data.path(), folder.path()).await;
    let file = h.call::<sm::Get>(h.id("s1")).await.unwrap();
    assert_eq!(file.text, "remember the milk");
    assert_eq!(file.language.as_deref(), Some("markdown"));
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn bad_ids_unknown_workspaces_and_oversized_text_are_refused() {
    let (data, folder) = dirs();
    let h = Harness::start(data.path(), folder.path()).await;
    assert_eq!(
        h.put("../x", "", None).await,
        Err(coqo_protocol::codes::INVALID_PARAMS)
    );
    let too_big = "x".repeat(sm::MAX_TEXT_BYTES + 1);
    assert_eq!(
        h.put("s1", &too_big, None).await,
        Err(coqo_protocol::codes::INVALID_PARAMS)
    );
    let unknown = ScratchParams {
        workspace: WorkspaceId("ws-nope".into()),
        id: ScratchId("s1".into()),
    };
    assert_eq!(
        h.call::<sm::Get>(unknown).await,
        Err(codes::UNKNOWN_WORKSPACE)
    );
}

#[tokio::test]
async fn save_as_writes_a_new_file_and_forgets_the_scratch_file() {
    let (data, folder) = dirs();
    let h = Harness::start(data.path(), folder.path()).await;
    h.put("s1", "old", None).await.unwrap();
    let save = |path: &str| SaveScratchParams {
        workspace: h.workspace.clone(),
        id: ScratchId("s1".into()),
        root: h.root,
        path: path.into(),
        text: "# Notes\n".into(),
    };

    let saved = h.call::<sm::SaveAs>(save("docs/notes.md")).await.unwrap();
    assert_eq!(saved.path, "docs/notes.md");
    assert_eq!(
        std::fs::read_to_string(folder.path().join("docs/notes.md")).unwrap(),
        "# Notes\n"
    );
    assert_eq!(h.call::<sm::Get>(h.id("s1")).await, Err(codes::NOT_FOUND));

    // Never over an existing file, and the scratch file stays.
    h.put("s1", "kept", None).await.unwrap();
    assert_eq!(
        h.call::<sm::SaveAs>(save("docs/notes.md")).await,
        Err(codes::ALREADY_EXISTS)
    );
    assert_eq!(
        std::fs::read_to_string(folder.path().join("docs/notes.md")).unwrap(),
        "# Notes\n"
    );
    assert_eq!(h.call::<sm::Get>(h.id("s1")).await.unwrap().text, "kept");
    assert_eq!(
        h.call::<sm::SaveAs>(save("../outside.md")).await,
        Err(codes::PATH_OUTSIDE_WORKSPACE)
    );
}
