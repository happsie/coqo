// SPDX-License-Identifier: Apache-2.0

//! Skeletons in the global database (`skeletons`, global migrations 17,
//! 19 and 23): one row per revision, every revision kept, the document with
//! its review state, feedback and outcome, and
//! whether its outcome still has to reach the agent (`unheard`).

use std::path::Path;

use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::skeletons::{Skeleton, SkeletonId, SkeletonState};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_storage::{GlobalDb, StorageError, Timestamp};
use rusqlite::{OptionalExtension, params};

/// Most revisions a list returns.
pub(crate) const LIST_LIMIT: usize = 200;

/// A store failure.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Opening or migrating the database failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// A query failed.
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    /// A stored value could not be (de)serialized.
    #[error("bad stored value: {0}")]
    Json(#[from] serde_json::Error),
}

pub(crate) type Result<T> = std::result::Result<T, StoreError>;

/// The skeletons table.
#[derive(Debug)]
pub(crate) struct Store {
    db: GlobalDb,
}

fn decode(rows: impl Iterator<Item = rusqlite::Result<String>>) -> Result<Vec<Skeleton>> {
    rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            db: GlobalDb::open_path(path)?,
        })
    }

    /// Store a new revision.
    pub fn insert(&self, s: &Skeleton) -> Result<()> {
        self.db.connection().execute(
            "INSERT INTO skeletons (id, revision, workspace, session, state, document, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![
                s.id.0,
                s.revision,
                s.workspace.0,
                s.created_by.session.0,
                s.state.as_str(),
                serde_json::to_string(s)?,
                s.created_at,
            ],
        )?;
        Ok(())
    }

    /// Replace a revision's document (its review state or outcome changed).
    /// Returns whether it exists.
    pub fn update(&self, s: &Skeleton) -> Result<bool> {
        let n = self.db.connection().execute(
            "UPDATE skeletons SET state = ?3, document = ?4, updated_at = ?5
             WHERE id = ?1 AND revision = ?2",
            params![
                s.id.0,
                s.revision,
                s.state.as_str(),
                serde_json::to_string(s)?,
                Timestamp::now().0,
            ],
        )?;
        Ok(n > 0)
    }

    /// A revision, or the latest one.
    pub fn get(&self, id: &SkeletonId, revision: Option<u32>) -> Result<Option<Skeleton>> {
        let doc: Option<String> = self
            .db
            .connection()
            .query_row(
                "SELECT document FROM skeletons
                 WHERE id = ?1 AND (?2 IS NULL OR revision = ?2)
                 ORDER BY revision DESC LIMIT 1",
                params![id.0, revision],
                |r| r.get(0),
            )
            .optional()?;
        doc.map(|d| Ok(serde_json::from_str(&d)?)).transpose()
    }

    /// The latest revision a session proposed.
    pub fn latest_of_session(&self, session: &SessionId) -> Result<Option<Skeleton>> {
        let doc: Option<String> = self
            .db
            .connection()
            .query_row(
                "SELECT document FROM skeletons WHERE session = ?1
                 ORDER BY created_at DESC, revision DESC LIMIT 1",
                params![session.0],
                |r| r.get(0),
            )
            .optional()?;
        doc.map(|d| Ok(serde_json::from_str(&d)?)).transpose()
    }

    /// A session's revisions still under review, oldest first.
    pub fn open_of_session(&self, session: &SessionId) -> Result<Vec<Skeleton>> {
        let conn = self.db.connection();
        let mut stmt = conn.prepare_cached(
            "SELECT document FROM skeletons WHERE session = ?1 AND state = ?2
             ORDER BY created_at, revision",
        )?;
        let rows = stmt.query_map(params![session.0, SkeletonState::Proposed.as_str()], |r| {
            r.get(0)
        })?;
        decode(rows)
    }

    /// Mark whether a revision's outcome still has to reach its agent
    /// (migration 23).
    pub fn set_unheard(&self, id: &SkeletonId, revision: u32, unheard: bool) -> Result<()> {
        self.db.connection().execute(
            "UPDATE skeletons SET unheard = ?3 WHERE id = ?1 AND revision = ?2",
            params![id.0, revision, unheard],
        )?;
        Ok(())
    }

    /// A session's revisions whose outcome has not reached its agent yet,
    /// oldest first.
    pub fn unheard_of_session(&self, session: &SessionId) -> Result<Vec<Skeleton>> {
        let conn = self.db.connection();
        let mut stmt = conn.prepare_cached(
            "SELECT document FROM skeletons WHERE session = ?1 AND unheard = 1
             ORDER BY created_at, revision",
        )?;
        let rows = stmt.query_map(params![session.0], |r| r.get(0))?;
        decode(rows)
    }

    /// A workspace's skeletons (one session's, if given), newest first:
    /// each one's latest revision, or every revision.
    pub fn list(
        &self,
        workspace: &WorkspaceId,
        session: Option<&SessionId>,
        all_revisions: bool,
    ) -> Result<Vec<Skeleton>> {
        let conn = self.db.connection();
        let mut stmt = conn.prepare_cached(
            "SELECT document FROM skeletons s
             WHERE workspace = ?1 AND (?2 IS NULL OR session = ?2)
               AND (?3 OR revision = (SELECT MAX(revision) FROM skeletons t WHERE t.id = s.id))
             ORDER BY created_at DESC, id DESC, revision DESC LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            params![
                workspace.0,
                session.map(|s| s.0.as_str()),
                all_revisions,
                LIST_LIMIT as i64
            ],
            |r| r.get(0),
        )?;
        decode(rows)
    }
}
