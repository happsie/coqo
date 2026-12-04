// SPDX-License-Identifier: Apache-2.0

//! A server's edits are only written inside the workspace: not through a
//! `..` in the path (a URI's `%2F..` decodes to one), and not through a
//! symlink out of a root (#843).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use coqo_lsp_client::{EditOrigin, HostEdit, LspHost};
use coqo_protocol::methods::lsp::{Pos, RangeEdit, TextRange};
use coqo_protocol::methods::workspace::OpenParams;
use coqo_storage::DataDirs;

use super::Host;
use crate::buffers::{BufferConfig, BufferService};
use crate::workspace::WorkspaceService;

/// `root/` (the workspace) and `outside.txt` next to it.
struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
    workspace: String,
    host: Host,
}

async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let root = base.join("root");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.txt"), "old\n").unwrap();
    let outside = base.join("outside.txt");
    std::fs::write(&outside, "old\n").unwrap();
    let data = DataDirs::at(base.join("data"));
    let workspaces = Arc::new(WorkspaceService::open(data.clone()).unwrap());
    let info = workspaces
        .open_workspace(OpenParams {
            path: Some(root.to_string_lossy().into_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let buffers = BufferService::new(Arc::clone(&workspaces), data, BufferConfig::default());
    Env {
        _dir: dir,
        root,
        outside,
        workspace: info.id.0,
        host: Host {
            buffers,
            workspaces,
            settings: None,
            provider: Mutex::new(None),
        },
    }
}

/// Replace the first line of `path` with `new`.
fn edit(path: PathBuf) -> HostEdit {
    HostEdit {
        uri: format!("file://{}", path.display()),
        path,
        expected_rev: None,
        edits: vec![RangeEdit {
            range: TextRange::new(Pos::new(0, 0), Pos::new(0, 3)),
            text: "new".into(),
        }],
        origin: EditOrigin::Refactor,
    }
}

#[tokio::test]
async fn edits_inside_the_workspace_are_written() {
    let env = env().await;
    let applied = env
        .host
        .apply_edits(&env.workspace, vec![edit(env.root.join("src/a.txt"))])
        .await;
    assert_eq!(applied.files, 1, "{applied:?}");
    assert_eq!(
        std::fs::read_to_string(env.root.join("src/a.txt")).unwrap(),
        "new\n"
    );
}

#[tokio::test]
async fn an_edit_that_climbs_out_of_the_root_is_refused() {
    let env = env().await;
    // Lexically under the root, really next to it.
    let climbing = env.root.join("src/../../outside.txt");
    assert!(climbing.starts_with(&env.root));
    let applied = env
        .host
        .apply_edits(&env.workspace, vec![edit(climbing)])
        .await;
    assert_eq!(applied.files + applied.buffers, 0, "{applied:?}");
    assert_eq!(applied.failed.len(), 1, "{applied:?}");
    assert_eq!(std::fs::read_to_string(&env.outside).unwrap(), "old\n");
}

#[cfg(unix)]
#[tokio::test]
async fn an_edit_through_a_symlink_out_of_the_root_is_refused() {
    let env = env().await;
    std::os::unix::fs::symlink(env.outside.parent().unwrap(), env.root.join("linked")).unwrap();
    let applied = env
        .host
        .apply_edits(
            &env.workspace,
            vec![edit(env.root.join("linked/outside.txt"))],
        )
        .await;
    assert_eq!(applied.files + applied.buffers, 0, "{applied:?}");
    assert_eq!(applied.failed.len(), 1, "{applied:?}");
    assert_eq!(std::fs::read_to_string(&env.outside).unwrap(), "old\n");
}
