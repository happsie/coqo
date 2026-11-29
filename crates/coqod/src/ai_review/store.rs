// SPDX-License-Identifier: Apache-2.0

//! AI review drafts in the global database (`ai_review_drafts`, global
//! migration 22). Synchronous and short: the service calls it under its
//! lock.

use std::path::Path;

use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::ai_review::{AiDraft, DraftId, DraftSeverity, DraftState};
use coqo_protocol::methods::inbox::ChangeRef;
use coqo_protocol::methods::threads::{ThreadId, ThreadLines, ThreadSide};
use coqo_storage::{GlobalDb, StorageError};
use rusqlite::{OptionalExtension, Row, params};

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

/// A draft about to be stored: what the check kept of the agent's input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewDraft {
    pub path: String,
    pub side: ThreadSide,
    pub lines: Option<ThreadLines>,
    pub title: String,
    pub body: String,
    pub suggestion: Option<String>,
    pub severity: DraftSeverity,
}

/// The drafts table.
pub(crate) struct Store {
    db: GlobalDb,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

const COLUMNS: &str = "id, change_ref, head_sha, path, side, start_line, end_line, title, body, \
                       suggestion, severity, skill, session, created_at, state, thread";

fn side_name(s: ThreadSide) -> &'static str {
    match s {
        ThreadSide::Old => "old",
        ThreadSide::New => "new",
    }
}

fn u32_of(v: Option<i64>) -> Option<u32> {
    v.and_then(|n| u32::try_from(n).ok())
}

fn row(r: &Row<'_>) -> rusqlite::Result<AiDraft> {
    let start = u32_of(r.get(5)?);
    let end = u32_of(r.get(6)?);
    let change: ChangeRef = serde_json::from_str(&r.get::<_, String>(1)?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let thread: Option<i64> = r.get(15)?;
    Ok(AiDraft {
        id: DraftId(u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0)),
        change,
        head_sha: r.get(2)?,
        path: r.get(3)?,
        side: if r.get::<_, String>(4)? == "old" {
            ThreadSide::Old
        } else {
            ThreadSide::New
        },
        lines: match (start, end) {
            (Some(start), Some(end)) => Some(ThreadLines { start, end }),
            _ => None,
        },
        title: r.get(7)?,
        body: r.get(8)?,
        suggestion: r.get(9)?,
        severity: DraftSeverity::parse(&r.get::<_, String>(10)?).unwrap_or_default(),
        skill: r.get(11)?,
        session: SessionId(r.get(12)?),
        created_at: r.get(13)?,
        state: if r.get::<_, String>(14)? == "accepted" {
            DraftState::Accepted
        } else {
            DraftState::Open
        },
        thread: thread.and_then(|t| u64::try_from(t).ok()).map(ThreadId),
        outdated: false,
    })
}

impl Store {
    /// Opens (creating and migrating if needed) the global database at
    /// `path`.
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            db: GlobalDb::open_path(path)?,
        })
    }

    /// Store `new` for change request `change` (keyed `key`) at `head`.
    #[allow(clippy::too_many_arguments)]
    pub fn insert(
        &self,
        key: &str,
        change: &ChangeRef,
        head: &str,
        new: &NewDraft,
        skill: Option<&str>,
        session: &SessionId,
        now: i64,
    ) -> Result<AiDraft> {
        let conn = self.db.connection();
        conn.execute(
            "INSERT INTO ai_review_drafts (change, change_ref, head_sha, path, side, start_line, \
             end_line, title, body, suggestion, severity, skill, session, created_at, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'open')",
            params![
                key,
                serde_json::to_string(change)?,
                head,
                new.path,
                side_name(new.side),
                new.lines.map(|l| l.start),
                new.lines.map(|l| l.end),
                new.title,
                new.body,
                new.suggestion,
                new.severity.as_str(),
                skill,
                session.0,
                now,
            ],
        )?;
        let id = DraftId(u64::try_from(conn.last_insert_rowid()).unwrap_or(0));
        self.get(id)?
            .ok_or_else(|| StoreError::Sql(rusqlite::Error::QueryReturnedNoRows))
    }

    /// Draft `id`.
    pub fn get(&self, id: DraftId) -> Result<Option<AiDraft>> {
        Ok(self
            .db
            .connection()
            .query_row(
                &format!("SELECT {COLUMNS} FROM ai_review_drafts WHERE id = ?1"),
                params![i64::try_from(id.0).unwrap_or(i64::MAX)],
                row,
            )
            .optional()?)
    }

    /// Change request `key`'s drafts, oldest first.
    pub fn list(&self, key: &str) -> Result<Vec<AiDraft>> {
        let conn = self.db.connection();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM ai_review_drafts WHERE change = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![key], row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Draft `id` is in the user's pending review, as thread `thread`.
    pub fn accept(&self, id: DraftId, thread: ThreadId) -> Result<Option<AiDraft>> {
        self.db.connection().execute(
            "UPDATE ai_review_drafts SET state = 'accepted', thread = ?2 WHERE id = ?1",
            params![
                i64::try_from(id.0).unwrap_or(i64::MAX),
                i64::try_from(thread.0).unwrap_or(i64::MAX)
            ],
        )?;
        self.get(id)
    }

    /// Remove draft `id`; whether it was there.
    pub fn delete(&self, id: DraftId) -> Result<bool> {
        let n = self.db.connection().execute(
            "DELETE FROM ai_review_drafts WHERE id = ?1",
            params![i64::try_from(id.0).unwrap_or(i64::MAX)],
        )?;
        Ok(n > 0)
    }
}
