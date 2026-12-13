// SPDX-License-Identifier: Apache-2.0

//! Run configurations saved in Coqo (ADR 0066), the default store: the
//! global database's `run_configs` (global migration 32), keyed by project
//! (a repository's git common directory, or a folder outside one), never by
//! worktree, so every worktree of a project lists the same ones.
//!
//! Synchronous and short: the service calls it on a blocking thread.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use coqo_protocol::methods::run::RunConfigSpec;
use coqo_storage::GlobalDb;
use rusqlite::{OptionalExtension as _, params};

use super::config::Config;

/// The `run_configs` table.
#[derive(Debug)]
pub struct RunStore {
    db: Mutex<GlobalDb>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl RunStore {
    /// Open (creating and migrating if needed) the global database at
    /// `path`.
    pub fn open(path: &Path) -> Result<Self, String> {
        let db = GlobalDb::open_path(path).map_err(|e| e.to_string())?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// A store in memory, for tests.
    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self {
            db: Mutex::new(GlobalDb::open_in_memory().unwrap()),
        }
    }

    fn db(&self) -> MutexGuard<'_, GlobalDb> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `project`'s configurations, in their order. A row that no longer
    /// reads (an older shape) is skipped.
    pub fn list(&self, project: &str) -> Result<Vec<Config>, String> {
        let db = self.db();
        let mut stmt = db
            .connection()
            .prepare("SELECT name, spec FROM run_configs WHERE project = ?1 ORDER BY position")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![project], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            let (name, json) = row.map_err(|e| e.to_string())?;
            match serde_json::from_str::<RunConfigSpec>(&json) {
                Ok(spec) => out.push(Config::from_spec(spec)),
                Err(e) => {
                    tracing::warn!(%project, %name, error = %e, "skipping a saved run configuration")
                }
            }
        }
        Ok(out)
    }

    /// Save `config` for `project`. It replaces `previous` (keeping its
    /// place in the list) when given, or goes last.
    pub fn save(
        &self,
        project: &str,
        previous: Option<&str>,
        config: &Config,
    ) -> Result<(), String> {
        let spec = serde_json::to_string(&config.spec()).map_err(|e| e.to_string())?;
        let mut db = self.db();
        let tx = db
            .connection_mut()
            .transaction()
            .map_err(|e| e.to_string())?;
        let kept: Option<i64> = match previous {
            Some(name) => tx
                .query_row(
                    "DELETE FROM run_configs WHERE project = ?1 AND name = ?2 RETURNING position",
                    params![project, name],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?,
            None => None,
        };
        let position = match kept {
            Some(p) => p,
            None => tx
                .query_row(
                    "SELECT COALESCE(MAX(position), -1) + 1 FROM run_configs WHERE project = ?1",
                    params![project],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?,
        };
        tx.execute(
            "INSERT INTO run_configs (project, name, position, spec, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (project, name) DO UPDATE SET \
             position = excluded.position, spec = excluded.spec, updated_at = excluded.updated_at",
            params![project, config.name, position, spec, now_ms()],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// Remove `project`'s `name`; whether it was there.
    pub fn remove(&self, project: &str, name: &str) -> Result<bool, String> {
        self.db()
            .connection()
            .execute(
                "DELETE FROM run_configs WHERE project = ?1 AND name = ?2",
                params![project, name],
            )
            .map(|n| n > 0)
            .map_err(|e| e.to_string())
    }
}
