// SPDX-License-Identifier: Apache-2.0

//! The inbox in the global database (`inbox_accounts`, `inbox_read`;
//! global migration 20): each account's last snapshot, and when the user
//! last opened each change request.
//!
//! Synchronous and short: the service calls it under its lock.

use std::collections::HashMap;
use std::path::Path;

use coqo_storage::{GlobalDb, StorageError};
use rusqlite::params;

use super::AccountSnapshot;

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

/// The inbox tables.
#[derive(Debug)]
pub(crate) struct Store {
    db: GlobalDb,
}

impl Store {
    /// Opens (creating and migrating if needed) the global database at
    /// `path`.
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            db: GlobalDb::open_path(path)?,
        })
    }

    /// Every stored account snapshot, by `(provider, host)`. One that no
    /// longer parses (an older shape) is skipped: the next poll replaces it.
    pub fn accounts(&self) -> Result<Vec<((String, String), AccountSnapshot)>> {
        let conn = self.db.connection();
        let mut stmt = conn.prepare(
            "SELECT provider, host, snapshot FROM inbox_accounts ORDER BY provider, host",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (provider, host, json) = row?;
            match serde_json::from_str(&json) {
                Ok(snapshot) => out.push(((provider, host), snapshot)),
                Err(e) => {
                    tracing::warn!(%provider, %host, error = %e, "skipping a stored inbox snapshot");
                }
            }
        }
        Ok(out)
    }

    /// Store `snapshot` as the account's last.
    pub fn save_account(
        &self,
        provider: &str,
        host: &str,
        snapshot: &AccountSnapshot,
    ) -> Result<()> {
        self.db.connection().execute(
            "INSERT INTO inbox_accounts (provider, host, snapshot) VALUES (?1, ?2, ?3) \
             ON CONFLICT (provider, host) DO UPDATE SET snapshot = excluded.snapshot",
            params![provider, host, serde_json::to_string(snapshot)?],
        )?;
        Ok(())
    }

    /// Forget an account (removed from the code hosts).
    pub fn remove_account(&self, provider: &str, host: &str) -> Result<()> {
        self.db.connection().execute(
            "DELETE FROM inbox_accounts WHERE provider = ?1 AND host = ?2",
            params![provider, host],
        )?;
        Ok(())
    }

    /// When the user last opened each change request: the `updated_at` they
    /// saw, by change key.
    pub fn read(&self) -> Result<HashMap<String, i64>> {
        let conn = self.db.connection();
        let mut stmt = conn.prepare("SELECT change, read_at FROM inbox_read")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Record that the change requests were read as of their `read_at`.
    pub fn set_read(&mut self, entries: &[(String, i64)]) -> Result<()> {
        let tx = self.db.connection_mut().transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO inbox_read (change, read_at) VALUES (?1, ?2) \
                 ON CONFLICT (change) DO UPDATE SET read_at = excluded.read_at",
            )?;
            for (change, at) in entries {
                stmt.execute(params![change, at])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forget the read marks of change requests that left the inbox.
    pub fn forget_read(&mut self, changes: &[String]) -> Result<()> {
        let tx = self.db.connection_mut().transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM inbox_read WHERE change = ?1")?;
            for change in changes {
                stmt.execute([change])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
