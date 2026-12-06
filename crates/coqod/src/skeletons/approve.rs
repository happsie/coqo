// SPDX-License-Identifier: Apache-2.0

//! What approving a skeleton does before the agent hears of it (issue
//! #275, ADR 0035 Decision 3): the [`Approver`], the resolve hook the
//! daemon registers on the skeleton service.
//!
//! 1. **Check the worktree.** Every file the approved skeleton changes is
//!    as it was proposed (`baseHash`), every file it adds or moves to is
//!    still free, and none has unsaved edits in an editor. Anything in the
//!    way refuses the approval with
//!    [`SKELETON_CONFLICT`](codes::SKELETON_CONFLICT), naming every file;
//!    nothing changes and the revision stays under review.
//! 2. **Switch the mode.** The session leaves the provider's read-only mode
//!    with `session/set_mode`, while the agent's tool call is still open:
//!    to the mode the user chose, else the mode it was proposed in, else
//!    (proposed in `plan`, or in no known mode) `acceptEdits`.
//! 3. **Write the stubs**, with the user's draft edits, through the
//!    daemon's own write path: an open buffer gets the stub as the
//!    session's tracked, revertible change and is saved; a closed file is
//!    written atomically; a removal goes to the trash like `fs/delete`; a
//!    move is `fs/rename`'s, so open buffers and anchors follow. Each file
//!    is recorded as the session's write (provenance, #286). All of them or
//!    none: if one fails, the ones written are put back, and so is the
//!    mode.
//! 4. Fill in `written` (and `mode`) on the outcome, which the service then
//!    stores and returns to the agent.
//!
//! Sending back and abandoning write nothing; this hook does nothing for
//! them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use coqo_agents::SessionManager;
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::buffer::Origin;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::fs::{DeleteParams, RenameParams, RestoreParams};
use coqo_protocol::methods::skeletons::{
    APPROVED_MODE, PLAN_MODE, ShapeChange, Skeleton, SkeletonConflict, SkeletonConflicts,
    SkeletonOutcome, SkeletonVerdict, WrittenFile,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceInfo, WorkspaceParams};
use futures_util::future::BoxFuture;

use super::ResolveHook;
use crate::buffers::{BufferService, WholeWrite};
use crate::path_moves::{PathMove, PathMoves};
use crate::provenance::Signals;
use crate::walkthroughs::current_text;
use crate::workspace::WorkspaceService;

/// Writes an approved skeleton into the worktree and switches its session
/// out of the read-only mode. See the module docs.
pub struct Approver {
    workspaces: Arc<WorkspaceService>,
    buffers: Arc<BufferService>,
    sessions: Option<SessionManager>,
    provenance: Option<Signals>,
    moves: Option<Arc<PathMoves>>,
}

impl std::fmt::Debug for Approver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Approver").finish_non_exhaustive()
    }
}

/// One change to the worktree an approval makes.
#[derive(Debug)]
enum Op {
    /// `add` or `modify`: the whole file.
    Write {
        root: RootId,
        rel: String,
        real: PathBuf,
        text: String,
        change: ShapeChange,
    },
    /// `remove`.
    Remove {
        root: RootId,
        rel: String,
        real: PathBuf,
    },
    /// `move`, with the new text if the stub changes it too.
    Move {
        root: RootId,
        from: String,
        to: String,
        to_real: PathBuf,
        text: Option<String>,
    },
}

/// A change made, and how to put it back.
#[derive(Debug)]
enum Done {
    Wrote {
        real: PathBuf,
        write: WholeWrite,
    },
    Removed {
        root: RootId,
        rel: String,
        real: PathBuf,
        restore: Option<String>,
        bytes: Option<Vec<u8>>,
    },
    Moved {
        root: RootId,
        from: String,
        to: String,
        created: Vec<PathBuf>,
    },
}

/// The folders missing above `path`, outermost first.
fn missing_dirs(path: &Path) -> Vec<PathBuf> {
    let mut created = Vec::new();
    let mut dir = path.parent();
    while let Some(d) = dir {
        if d.exists() {
            break;
        }
        created.push(d.to_path_buf());
        dir = d.parent();
    }
    created.reverse();
    created
}

impl Approver {
    /// The hook over the daemon's files and sessions. `provenance` records
    /// each write as the session's; `moves` lets what is keyed by a path
    /// follow a move.
    pub fn new(
        workspaces: Arc<WorkspaceService>,
        buffers: Arc<BufferService>,
        sessions: Option<SessionManager>,
        provenance: Option<Signals>,
        moves: Option<Arc<PathMoves>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspaces,
            buffers,
            sessions,
            provenance,
            moves,
        })
    }

    /// Where `rel` of `root` is: its real path, checked to stay inside the
    /// root (a symlinked folder must not lead out), whether it exists now.
    fn locate(ws: &WorkspaceInfo, root: RootId, rel: &str) -> Result<(PathBuf, bool), String> {
        let base = ws
            .roots
            .iter()
            .find(|r| r.id == root)
            .map(|r| PathBuf::from(&r.path))
            .ok_or_else(|| "its folder is no longer in the workspace".to_owned())?;
        let base = std::fs::canonicalize(&base).unwrap_or(base);
        let path = base.join(rel);
        let mut existing = path.clone();
        while std::fs::symlink_metadata(&existing).is_err() {
            match existing.parent() {
                Some(p) => existing = p.to_path_buf(),
                None => break,
            }
        }
        match std::fs::canonicalize(&existing) {
            Ok(real) if real.starts_with(&base) => {}
            _ => return Err("it is outside the workspace now".to_owned()),
        }
        let exists = std::fs::symlink_metadata(&path).is_ok();
        let real = if exists {
            std::fs::canonicalize(&path).unwrap_or(path)
        } else {
            path
        };
        Ok((real, exists))
    }

    /// Whether the existing file `rel` is still as proposed (`base`):
    /// `None` if so, else what is in the way.
    async fn unchanged(
        &self,
        ws: &WorkspaceInfo,
        root: RootId,
        rel: &str,
        real: &Path,
        base: Option<&str>,
        will_write: bool,
    ) -> Option<String> {
        let now = match current_text(&self.workspaces, &self.buffers, &ws.id, root, rel).await {
            Ok(t) => Some(coqo_anchors::text_hash(&t.text)),
            Err(e) if e.code == codes::NOT_FOUND => {
                return Some("it was deleted since the proposal".to_owned());
            }
            Err(_) => None,
        };
        if base.is_some() && now.as_deref() != base {
            return Some("it changed since the proposal".to_owned());
        }
        if will_write && self.buffers.is_dirty(&ws.id, real) == Some(true) {
            return Some(
                "it has unsaved changes in an editor; save or revert them, then approve".to_owned(),
            );
        }
        None
    }

    /// What approving `s` does to the worktree, checked against it as it
    /// is now; every file in the way if anything is.
    async fn plan(&self, ws: &WorkspaceInfo, s: &Skeleton) -> Result<Vec<Op>, ErrorObject> {
        let mut ops = Vec::new();
        let mut conflicts = Vec::new();
        let mut conflict = |root: RootId, path: &str, reason: String| {
            conflicts.push(SkeletonConflict {
                root,
                path: path.to_owned(),
                reason,
            });
        };
        // `modify` elements of one file (each stub is the whole file).
        let mut modified: BTreeMap<(RootId, String), (String, String)> = BTreeMap::new();
        for e in &s.elements {
            let Some(shape) = &e.shape else {
                continue;
            };
            let (root, rel) = (shape.root, shape.path.as_str());
            let (real, exists) = match Self::locate(ws, root, rel) {
                Ok(at) => at,
                Err(reason) => {
                    conflict(root, rel, reason);
                    continue;
                }
            };
            let base = shape.base_hash.as_deref();
            match shape.change {
                ShapeChange::Add => {
                    if exists {
                        conflict(
                            root,
                            rel,
                            "it exists now; it did not when proposed".to_owned(),
                        );
                        continue;
                    }
                    ops.push(Op::Write {
                        root,
                        rel: rel.to_owned(),
                        real,
                        text: shape.stub.clone().unwrap_or_default(),
                        change: ShapeChange::Add,
                    });
                }
                ShapeChange::Modify => {
                    let text = shape.stub.clone().unwrap_or_default();
                    if let Some((other, earlier)) = modified.get(&(root, rel.to_owned())) {
                        if *earlier != text {
                            conflict(
                                root,
                                rel,
                                format!("elements {other} and {} change it differently", e.id),
                            );
                        }
                        continue;
                    }
                    modified.insert((root, rel.to_owned()), (e.id.clone(), text.clone()));
                    if let Some(reason) = self.unchanged(ws, root, rel, &real, base, true).await {
                        conflict(root, rel, reason);
                        continue;
                    }
                    ops.push(Op::Write {
                        root,
                        rel: rel.to_owned(),
                        real,
                        text,
                        change: ShapeChange::Modify,
                    });
                }
                ShapeChange::Remove => {
                    if let Some(reason) = self.unchanged(ws, root, rel, &real, base, false).await {
                        conflict(root, rel, reason);
                        continue;
                    }
                    ops.push(Op::Remove {
                        root,
                        rel: rel.to_owned(),
                        real,
                    });
                }
                ShapeChange::Move => {
                    let Some(from) = shape.moved_from.as_deref() else {
                        continue;
                    };
                    if exists {
                        conflict(
                            root,
                            rel,
                            "it exists now; it did not when proposed".to_owned(),
                        );
                        continue;
                    }
                    let from_real = match Self::locate(ws, root, from) {
                        Ok((real, _)) => real,
                        Err(reason) => {
                            conflict(root, from, reason);
                            continue;
                        }
                    };
                    let writes = shape.stub.is_some();
                    if let Some(reason) = self
                        .unchanged(ws, root, from, &from_real, base, writes)
                        .await
                    {
                        conflict(root, from, reason);
                        continue;
                    }
                    ops.push(Op::Move {
                        root,
                        from: from.to_owned(),
                        to: rel.to_owned(),
                        to_real: real,
                        text: shape.stub.clone(),
                    });
                }
            }
        }
        if conflicts.is_empty() {
            return Ok(ops);
        }
        let list: Vec<String> = conflicts
            .iter()
            .map(|c| format!("{}: {}", c.path, c.reason))
            .collect();
        Err(ErrorObject::new(
            codes::SKELETON_CONFLICT,
            format!(
                "skeleton {} revision {} cannot be written as approved, so nothing was written and it is still under review: {}",
                s.id,
                s.revision,
                list.join("; ")
            ),
        )
        .with_data(SkeletonConflicts { files: conflicts }))
    }

    /// The mode to switch `s`'s session to, from the one it is in:
    /// `None` to leave it.
    fn mode_switch(
        &self,
        s: &Skeleton,
        requested: Option<String>,
    ) -> Result<Option<(String, String)>, ErrorObject> {
        let Some(sessions) = &self.sessions else {
            return Ok(None);
        };
        let session = &s.created_by.session;
        let snap = match sessions.snapshot(session) {
            Ok(snap) if !snap.info.closed => snap,
            _ => return Ok(None),
        };
        let Some(modes) = snap.modes else {
            return match requested {
                Some(m) => Err(ErrorObject::invalid_params(format!(
                    "session {session} has no modes, so it cannot go on in `{m}`"
                ))),
                None => Ok(None),
            };
        };
        let has = |m: &str| modes.available_modes.iter().any(|x| x.id == m);
        let target = match requested {
            Some(m) if has(&m) => m,
            Some(m) => {
                let ids: Vec<&str> = modes
                    .available_modes
                    .iter()
                    .map(|x| x.id.as_str())
                    .collect();
                return Err(ErrorObject::invalid_params(format!(
                    "session {session} has no mode `{m}` (its modes: {})",
                    ids.join(", ")
                )));
            }
            None => match s.session_mode.as_deref() {
                Some(m) if m != PLAN_MODE && has(m) => m.to_owned(),
                _ if has(APPROVED_MODE) => APPROVED_MODE.to_owned(),
                // Nowhere to go that edits: leave it.
                _ => return Ok(None),
            },
        };
        if target == modes.current_mode_id {
            return Ok(None);
        }
        Ok(Some((modes.current_mode_id, target)))
    }

    async fn set_mode(&self, s: &Skeleton, mode: &str) -> Result<(), ErrorObject> {
        let Some(sessions) = &self.sessions else {
            return Ok(());
        };
        sessions
            .set_mode(&s.created_by.session, mode.to_owned())
            .await
            .map_err(|e| e.to_error())
    }

    /// Make `op`, adding what was done to `done`.
    async fn apply(
        &self,
        ws: &WorkspaceInfo,
        session: &str,
        op: &Op,
        done: &mut Vec<Done>,
    ) -> Result<(), ErrorObject> {
        match op {
            Op::Write { real, text, .. } => {
                let write = self
                    .buffers
                    .write_whole(&ws.id, &Origin::agent(session), real.clone(), text.clone())
                    .await?;
                done.push(Done::Wrote {
                    real: real.clone(),
                    write,
                });
            }
            Op::Remove { root, rel, real } => {
                let bytes = std::fs::read(real).ok();
                let deleted = self
                    .workspaces
                    .delete_entry(DeleteParams {
                        workspace: ws.id.clone(),
                        root: *root,
                        path: rel.clone(),
                        permanent: false,
                    })
                    .await?;
                done.push(Done::Removed {
                    root: *root,
                    rel: rel.clone(),
                    real: real.clone(),
                    restore: deleted.restore,
                    bytes,
                });
            }
            Op::Move {
                root,
                from,
                to,
                to_real,
                text,
            } => {
                let created = missing_dirs(to_real);
                if let Some(parent) = to_real.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        ErrorObject::new(codes::IO_ERROR, format!("{}: {e}", parent.display()))
                    })?;
                }
                if let Err(e) = self.rename(ws, *root, from, to).await {
                    for d in created.iter().rev() {
                        let _ = std::fs::remove_dir(d);
                    }
                    return Err(e);
                }
                done.push(Done::Moved {
                    root: *root,
                    from: from.clone(),
                    to: to.clone(),
                    created,
                });
                if let Some(text) = text {
                    let write = self
                        .buffers
                        .write_whole(
                            &ws.id,
                            &Origin::agent(session),
                            to_real.clone(),
                            text.clone(),
                        )
                        .await?;
                    done.push(Done::Wrote {
                        real: to_real.clone(),
                        write,
                    });
                }
            }
        }
        Ok(())
    }

    /// `fs/rename` of `from` to `to`: open buffers and what is keyed by the
    /// path follow it.
    async fn rename(
        &self,
        ws: &WorkspaceInfo,
        root: RootId,
        from: &str,
        to: &str,
    ) -> Result<(), ErrorObject> {
        let (from_real, from_rel) = self
            .workspaces
            .entry_path(ws.id.clone(), root, from.to_owned(), false)
            .await?;
        let renamed = self
            .buffers
            .move_files(
                &ws.id,
                &from_real,
                self.workspaces.rename_entry(
                    RenameParams {
                        workspace: ws.id.clone(),
                        root,
                        from: from.to_owned(),
                        to: to.to_owned(),
                    },
                    false,
                ),
            )
            .await?;
        if let Some(moves) = &self.moves {
            moves
                .moved(PathMove {
                    workspace: ws.id.clone(),
                    root,
                    from: from_rel,
                    to: renamed.rel,
                })
                .await;
        }
        Ok(())
    }

    /// Put back what `done` did, last first. Best effort: what cannot be
    /// put back is logged.
    async fn undo(&self, ws: &WorkspaceInfo, session: &str, done: Vec<Done>) {
        for d in done.into_iter().rev() {
            let result = match d {
                Done::Wrote { real, write } => {
                    self.buffers
                        .undo_whole(&Origin::agent(session), real, write)
                        .await
                }
                Done::Removed {
                    root,
                    rel,
                    real,
                    restore,
                    bytes,
                } => {
                    let restored = match restore {
                        Some(restore) => self
                            .workspaces
                            .restore_entry(RestoreParams {
                                workspace: ws.id.clone(),
                                root,
                                path: rel,
                                restore,
                            })
                            .await
                            .map(drop),
                        None => Err(ErrorObject::internal("no restore")),
                    };
                    match (restored, bytes) {
                        (Ok(()), _) => Ok(()),
                        (Err(_), Some(bytes)) => std::fs::write(&real, bytes).map_err(|e| {
                            ErrorObject::new(codes::IO_ERROR, format!("{}: {e}", real.display()))
                        }),
                        (Err(e), None) => Err(e),
                    }
                }
                Done::Moved {
                    root,
                    from,
                    to,
                    created,
                } => {
                    let moved = self.rename(ws, root, &to, &from).await;
                    for d in created.iter().rev() {
                        let _ = std::fs::remove_dir(d);
                    }
                    moved
                }
            };
            if let Err(e) = result {
                tracing::error!(workspace = %ws.id, error = %e.message, "cannot put back a file of a failed skeleton approval");
            }
        }
    }

    async fn approve(
        &self,
        s: &Skeleton,
        outcome: &mut SkeletonOutcome,
    ) -> Result<(), ErrorObject> {
        let ws = self
            .workspaces
            .get(WorkspaceParams {
                id: s.workspace.clone(),
            })
            .await?;
        let session = s.created_by.session.0.as_str();
        let ops = self.plan(&ws, s).await?;
        let switch = self.mode_switch(s, outcome.mode.take())?;
        if let Some((from, to)) = &switch {
            self.set_mode(s, to).await.map_err(|e| {
                ErrorObject::new(
                    e.code,
                    format!(
                        "cannot switch the session from `{from}` to `{to}`, so nothing was written and the skeleton is still under review: {}",
                        e.message
                    ),
                )
            })?;
            tracing::debug!(skeleton = %s.id, %from, %to, "skeleton approved: session mode switched");
        }
        let mut done = Vec::new();
        for op in &ops {
            if let Err(e) = self.apply(&ws, session, op, &mut done).await {
                self.undo(&ws, session, done).await;
                if let Some((from, _)) = &switch
                    && let Err(back) = self.set_mode(s, from).await
                {
                    tracing::warn!(skeleton = %s.id, error = %back.message, "cannot switch the session's mode back");
                }
                return Err(ErrorObject::new(
                    e.code,
                    format!(
                        "the approved stubs could not be written, so none were and skeleton {} revision {} is still under review: {}",
                        s.id, s.revision, e.message
                    ),
                ));
            }
        }
        for op in &ops {
            let (root, path, change, real) = match op {
                Op::Write {
                    root,
                    rel,
                    real,
                    change,
                    ..
                } => (*root, rel, *change, real),
                Op::Remove { root, rel, real } => (*root, rel, ShapeChange::Remove, real),
                Op::Move {
                    root, to, to_real, ..
                } => (*root, to, ShapeChange::Move, to_real),
            };
            if let Some(signals) = &self.provenance {
                signals.wrote(&s.created_by.session, real);
            }
            outcome.written.push(WrittenFile {
                root,
                path: path.clone(),
                change,
            });
        }
        outcome.mode = switch.map(|(_, to)| to);
        tracing::debug!(skeleton = %s.id, revision = s.revision, files = outcome.written.len(), "approved stubs written");
        Ok(())
    }
}

impl ResolveHook for Approver {
    fn before_resolve<'a>(
        &'a self,
        skeleton: &'a Skeleton,
        outcome: &'a mut SkeletonOutcome,
    ) -> BoxFuture<'a, Result<(), ErrorObject>> {
        Box::pin(async move {
            if outcome.verdict != SkeletonVerdict::Approved {
                return Ok(());
            }
            self.approve(skeleton, outcome).await
        })
    }
}
