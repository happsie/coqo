// SPDX-License-Identifier: Apache-2.0

//! `scratch/*`: scratch files (#673), untitled note tabs.
//!
//! A scratch file is a row of the workspace database's `scratch_files`
//! table (workspace migration 3), in Coqo's data directory and never in the
//! repository, so it outlives the UI and the daemon until its tab is closed
//! (`scratch/delete`) or it is saved as a file (`scratch/saveAs`). The UI
//! owns the text and writes it back whole; the daemon only keeps it.
//!
//! Scratch files are not buffers: no agent tool, file listing or git
//! status sees them. Every route takes the daemon token only.

use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use coqo_protocol::methods::codes;
use coqo_protocol::methods::fs::{self as fsm, EntryKind};
use coqo_protocol::methods::scratch::{
    self as sm, MAX_TEXT_BYTES, PutScratchParams, SaveScratchParams, SavedScratch, ScratchDeleted,
    ScratchFile, ScratchId, ScratchParams, is_valid_id,
};
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, Router};
use coqo_storage::{DataDirs, StorageError, WorkspaceDb};
use rusqlite::{OptionalExtension as _, params};

use crate::workspace::WorkspaceService;

/// Keeps the workspaces' scratch files.
#[derive(Debug)]
pub struct ScratchService {
    workspaces: Arc<WorkspaceService>,
    dirs: DataDirs,
}

fn storage(e: impl Into<StorageError>) -> ErrorObject {
    let e = e.into();
    tracing::error!(error = %e, "scratch file storage error");
    ErrorObject::internal(format!("storage error: {e}"))
}

fn check_id(id: &ScratchId) -> Result<(), ErrorObject> {
    if is_valid_id(&id.0) {
        Ok(())
    } else {
        Err(ErrorObject::invalid_params(format!(
            "a scratch file id is 1–{} ASCII letters, digits, `-` and `_`",
            sm::MAX_ID_BYTES
        )))
    }
}

fn check_text(text: &str) -> Result<(), ErrorObject> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(ErrorObject::invalid_params(format!(
            "a scratch file holds at most {MAX_TEXT_BYTES} bytes"
        )));
    }
    Ok(())
}

fn not_found(id: &ScratchId) -> ErrorObject {
    ErrorObject::new(codes::NOT_FOUND, format!("no scratch file {id}"))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl ScratchService {
    pub fn new(workspaces: Arc<WorkspaceService>, dirs: DataDirs) -> Arc<Self> {
        Arc::new(Self { workspaces, dirs })
    }

    /// Run `f` on `workspace`'s database, off the async workers, once the
    /// workspace is known.
    async fn with_db<R: Send + 'static>(
        &self,
        workspace: WorkspaceId,
        f: impl FnOnce(&WorkspaceDb) -> Result<R, ErrorObject> + Send + 'static,
    ) -> Result<R, ErrorObject> {
        self.workspaces
            .get(WorkspaceParams {
                id: workspace.clone(),
            })
            .await?;
        let dirs = self.dirs.clone();
        tokio::task::spawn_blocking(move || {
            let db = WorkspaceDb::open(&dirs, &workspace.0).map_err(storage)?;
            f(&db)
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("scratch task failed: {e}")))?
    }

    /// `scratch/get`.
    pub async fn get(&self, p: ScratchParams) -> Result<ScratchFile, ErrorObject> {
        check_id(&p.id)?;
        self.with_db(p.workspace, move |db| {
            let row = db
                .connection()
                .query_row(
                    "SELECT title, text, language, updated_at FROM scratch_files WHERE id = ?1",
                    [&p.id.0],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, i64>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(storage)?;
            let (title, text, language, updated) = row.ok_or_else(|| not_found(&p.id))?;
            Ok(ScratchFile {
                id: p.id,
                title,
                text,
                language,
                updated_at_ms: u64::try_from(updated).unwrap_or(0),
            })
        })
        .await
    }

    /// `scratch/put`.
    pub async fn put(&self, p: PutScratchParams) -> Result<(), ErrorObject> {
        check_id(&p.id)?;
        check_text(&p.text)?;
        self.with_db(p.workspace, move |db| {
            let updated = i64::try_from(now_ms()).unwrap_or(i64::MAX);
            db.connection()
                .execute(
                    "INSERT INTO scratch_files (id, title, text, language, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (id) DO UPDATE SET title = excluded.title,
                         text = excluded.text, language = excluded.language,
                         updated_at = excluded.updated_at",
                    params![p.id.0, p.title, p.text, p.language, updated],
                )
                .map_err(storage)?;
            Ok(())
        })
        .await
    }

    /// `scratch/delete`.
    pub async fn delete(&self, p: ScratchParams) -> Result<ScratchDeleted, ErrorObject> {
        check_id(&p.id)?;
        self.with_db(p.workspace, move |db| {
            let n = db
                .connection()
                .execute("DELETE FROM scratch_files WHERE id = ?1", [&p.id.0])
                .map_err(storage)?;
            Ok(ScratchDeleted { deleted: n > 0 })
        })
        .await
    }

    /// `scratch/saveAs`: make the file as `fs/create` does (never over an
    /// existing entry), write the text into it, then forget the scratch
    /// file. A write that fails takes the new file away again.
    pub async fn save_as(&self, p: SaveScratchParams) -> Result<SavedScratch, ErrorObject> {
        check_id(&p.id)?;
        check_text(&p.text)?;
        let created = self
            .workspaces
            .create_entry(fsm::CreateParams {
                workspace: p.workspace.clone(),
                root: p.root,
                path: p.path.clone(),
                kind: EntryKind::File,
            })
            .await?;
        let (real, _) = self
            .workspaces
            .entry_path(p.workspace.clone(), p.root, created.path.clone(), false)
            .await?;
        let text = p.text;
        let written = tokio::task::spawn_blocking(move || write_new(&real, &text))
            .await
            .map_err(|e| ErrorObject::internal(format!("scratch task failed: {e}")))?;
        if let Err(e) = written {
            return Err(ErrorObject::new(
                codes::IO_ERROR,
                format!("{}: {e}", created.path),
            ));
        }
        self.delete(ScratchParams {
            workspace: p.workspace,
            id: p.id,
        })
        .await?;
        Ok(SavedScratch { path: created.path })
    }
}

/// Write `text` into the empty file `fs/create` just made; remove it if
/// that fails.
fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text).inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

/// Register `scratch/*`. Every route takes the daemon token only: agents
/// never see scratch files.
pub fn register(router: Router, svc: Arc<ScratchService>) -> Router {
    let s = Arc::clone(&svc);
    let router = router.method_with::<sm::Get, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.get(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<sm::Put, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.put(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<sm::Delete, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.delete(p).await }
    });
    router.method_with::<sm::SaveAs, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&svc);
        async move { s.save_as(p).await }
    })
}

#[cfg(test)]
mod tests;
