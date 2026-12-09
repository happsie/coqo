// SPDX-License-Identifier: Apache-2.0

//! Session persistence in the global database (`agent_sessions`,
//! `agent_session_updates`; global migrations 3, 5, 7, 9 and 13), and the workspaces'
//! permission rules (`agent_permission_rules`; global migration 4).
//!
//! Synchronous and short: the manager calls it while holding a session's
//! lock, so updates are written in the order they are streamed.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use coqo_protocol::methods::agents::{
    AcceptanceCriterion, AgentState, AgentStatus, PermissionRule, PermissionRuleId,
    PermissionRuleSpec, RuleDecision, SessionId, SessionInfo, SessionUpdate, ToolKind, ToolUse,
};
use coqo_protocol::methods::skeletons::SkeletonMode;
use coqo_protocol::methods::walkthroughs::WalkthroughMode;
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

/// Where a session's title came from. A user's title is never replaced;
/// an agent's replaces one derived from the prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleSource {
    /// Derived from the first prompt.
    Prompt,
    /// Reported by the provider (ACP `session_info_update`).
    Agent,
    /// Given by the user (`sessions/create`, `sessions/rename`).
    User,
}

impl TitleSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Agent => "agent",
            Self::User => "user",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "prompt" => Self::Prompt,
            "agent" => Self::Agent,
            _ => Self::User,
        }
    }
}

/// A session row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSession {
    /// The session as listed.
    pub info: SessionInfo,
    /// The provider's own session id, for resume.
    pub provider_session: Option<String>,
    /// Where `info.title` came from; `None` while it has none.
    pub title_source: Option<TitleSource>,
    /// The id of the last message the agent sent (ACP `messageId`), as of
    /// the last turn's end: where Coqo's transcript ends in the agent's own
    /// history.
    pub history_cursor: Option<String>,
    /// Set while what the agent's CLI added (`sessions/openInTerminal`)
    /// waits to be brought into the transcript: its history after this
    /// message is replayed into it on the next resume.
    pub import_after: Option<String>,
}

/// Agent sessions and their transcripts in `coqo.db`.
#[derive(Debug)]
pub struct SessionStore {
    db: Mutex<GlobalDb>,
}

fn i64_of(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn u64_of(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn state_str(state: AgentState) -> String {
    match serde_json::to_value(state) {
        Ok(serde_json::Value::String(s)) => s,
        _ => "idle".to_owned(),
    }
}

fn parse_state(s: &str) -> AgentState {
    serde_json::from_value(serde_json::Value::String(s.to_owned())).unwrap_or(AgentState::Error)
}

const SELECT: &str = "SELECT id, provider, workspace, cwd, title, state, state_reason, mode, \
                      closed, created_at, updated_at, provider_session, change_seq, \
                      state_since, status, criteria, tool_use, title_source, \
                      skeleton_mode, parent, history_cursor, import_after, \
                      walkthrough_mode \
                      FROM agent_sessions";

/// A stored status; one that no longer parses is dropped (it is only a
/// hint), not an error.
fn parse_status(json: Option<String>) -> Option<AgentStatus> {
    serde_json::from_str(&json?).ok()
}

/// Stored acceptance criteria; ones that no longer parse are dropped with
/// a warning rather than failing the session.
fn parse_criteria(json: Option<String>) -> Vec<AcceptanceCriterion> {
    let Some(json) = json else {
        return Vec::new();
    };
    serde_json::from_str(&json).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "dropping stored acceptance criteria that do not parse");
        Vec::new()
    })
}

/// Stored tool-use stats; ones that no longer parse are dropped (they are
/// only stats).
fn parse_tool_use(json: Option<String>) -> Vec<ToolUse> {
    json.and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default()
}

fn session_row(row: &Row<'_>) -> rusqlite::Result<(StoredSession, u64)> {
    let state: String = row.get(5)?;
    let title: Option<String> = row.get(4)?;
    // A titled row from before migration 13 has no source: only
    // `sessions/create` titled sessions then.
    let title_source = row
        .get::<_, Option<String>>(17)?
        .map(|s| TitleSource::parse(&s))
        .or_else(|| title.as_ref().map(|_| TitleSource::User));
    Ok((
        StoredSession {
            info: SessionInfo {
                id: SessionId(row.get(0)?),
                provider: row.get(1)?,
                workspace: row.get(2)?,
                cwd: row.get(3)?,
                title,
                state: parse_state(&state),
                state_reason: row.get(6)?,
                state_since: row.get(13)?,
                status: parse_status(row.get(14)?),
                criteria: parse_criteria(row.get(15)?),
                tool_use: parse_tool_use(row.get(16)?),
                mode: row.get(7)?,
                worktrees: Vec::new(),
                editor_tools: None,
                editor_tools_reason: None,
                terminal: None,
                skeleton_mode: row
                    .get::<_, Option<String>>(18)?
                    .and_then(|m| SkeletonMode::parse(&m)),
                walkthrough_mode: row
                    .get::<_, Option<String>>(22)?
                    .and_then(|m| WalkthroughMode::parse(&m)),
                closed: row.get(8)?,
                created_at: row.get(9)?,
                updated_at: row.get(10)?,
                parent: row.get::<_, Option<String>>(19)?.map(SessionId),
            },
            provider_session: row.get(11)?,
            title_source,
            history_cursor: row.get(20)?,
            import_after: row.get(21)?,
        },
        u64_of(row.get(12)?),
    ))
}

impl SessionStore {
    /// Opens (creating and migrating if needed) the global database at
    /// `path`, normally `DataDirs::global_db()`.
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            db: Mutex::new(GlobalDb::open_path(path)?),
        })
    }

    /// A private in-memory store, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Ok(Self {
            db: Mutex::new(GlobalDb::open_in_memory()?),
        })
    }

    fn db(&self) -> MutexGuard<'_, GlobalDb> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Inserts or updates a session row with change seq `change_seq`.
    pub fn save(&self, session: &StoredSession, change_seq: u64) -> Result<()> {
        let i = &session.info;
        let status = i.status.as_ref().map(serde_json::to_string).transpose()?;
        let criteria = (!i.criteria.is_empty())
            .then(|| serde_json::to_string(&i.criteria))
            .transpose()?;
        let tool_use = (!i.tool_use.is_empty())
            .then(|| serde_json::to_string(&i.tool_use))
            .transpose()?;
        let db = self.db();
        db.connection()
            .prepare_cached(
                "INSERT INTO agent_sessions (id, provider, workspace, cwd, title, state,
                     state_reason, mode, closed, provider_session, created_at, updated_at,
                     change_seq, state_since, status, criteria, tool_use, title_source,
                     skeleton_mode, parent, history_cursor, import_after,
                     walkthrough_mode)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                     ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
                 ON CONFLICT (id) DO UPDATE SET
                     title = excluded.title, state = excluded.state,
                     state_reason = excluded.state_reason, mode = excluded.mode,
                     closed = excluded.closed, provider_session = excluded.provider_session,
                     updated_at = excluded.updated_at, change_seq = excluded.change_seq,
                     state_since = excluded.state_since, status = excluded.status,
                     criteria = excluded.criteria, tool_use = excluded.tool_use,
                     title_source = excluded.title_source,
                     skeleton_mode = excluded.skeleton_mode,
                     history_cursor = excluded.history_cursor,
                     import_after = excluded.import_after,
                     walkthrough_mode = excluded.walkthrough_mode",
            )?
            .execute(params![
                i.id.0,
                i.provider,
                i.workspace,
                i.cwd,
                i.title,
                state_str(i.state),
                i.state_reason,
                i.mode,
                i.closed,
                session.provider_session,
                i.created_at,
                i.updated_at,
                i64_of(change_seq),
                i.state_since,
                status,
                criteria,
                tool_use,
                session.title_source.map(TitleSource::as_str),
                i.skeleton_mode.map(SkeletonMode::as_str),
                i.parent.as_ref().map(|p| p.0.as_str()),
                session.history_cursor,
                session.import_after,
                i.walkthrough_mode.map(WalkthroughMode::as_str),
            ])?;
        Ok(())
    }

    /// One session.
    pub fn get(&self, id: &SessionId) -> Result<Option<StoredSession>> {
        let db = self.db();
        let row = db
            .connection()
            .prepare_cached(&format!("{SELECT} WHERE id = ?1"))?
            .query_row([&id.0], session_row)
            .optional()?;
        Ok(row.map(|(s, _)| s))
    }

    /// Sessions, most recently updated first.
    pub fn list(&self, workspace: Option<&str>, include_closed: bool) -> Result<Vec<SessionInfo>> {
        let db = self.db();
        let mut stmt = db.connection().prepare_cached(&format!(
            "{SELECT} WHERE (?1 IS NULL OR workspace = ?1) AND (?2 OR closed = 0)
             ORDER BY updated_at DESC, id"
        ))?;
        let rows = stmt
            .query_map(params![workspace, include_closed], session_row)?
            .map(|r| r.map(|(s, _)| s.info))
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Ids of sessions whose stored state says a turn may have been
    /// running: `working`, `needs_permission`, or `needs_input` (a question
    /// waits mid-turn, but an agent's own `needs_input` can outlive its
    /// turn, so the manager checks those against the transcript).
    pub fn running(&self) -> Result<Vec<SessionId>> {
        let db = self.db();
        let mut stmt = db.connection().prepare_cached(
            "SELECT id FROM agent_sessions WHERE state IN (?1, ?2, ?3) ORDER BY id",
        )?;
        let rows = stmt
            .query_map(
                params![
                    state_str(AgentState::Working),
                    state_str(AgentState::NeedsPermission),
                    state_str(AgentState::NeedsInput)
                ],
                |r| r.get(0).map(SessionId),
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// The newest change seq (0 if none).
    pub fn change_head(&self) -> Result<u64> {
        let db = self.db();
        let v: i64 = db.connection().query_row(
            "SELECT COALESCE(MAX(change_seq), 0) FROM agent_sessions",
            [],
            |r| r.get(0),
        )?;
        Ok(u64_of(v))
    }

    /// Up to `limit` sessions changed after `after`, oldest change first,
    /// each with its latest change seq.
    pub fn changes_since(
        &self,
        after: u64,
        workspace: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(u64, SessionInfo)>> {
        let db = self.db();
        let mut stmt = db.connection().prepare_cached(&format!(
            "{SELECT} WHERE change_seq > ?1 AND (?2 IS NULL OR workspace = ?2)
             ORDER BY change_seq LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(
                params![i64_of(after), workspace, i64_of(limit as u64)],
                session_row,
            )?
            .map(|r| r.map(|(s, seq)| (seq, s.info)))
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Appends update `seq` to session `id`'s transcript.
    pub fn append(&self, id: &SessionId, seq: u64, update: &SessionUpdate, ts: i64) -> Result<()> {
        let payload = serde_json::to_value(update)?;
        let kind = payload
            .get("update")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let db = self.db();
        db.connection()
            .prepare_cached(
                "INSERT INTO agent_session_updates (session, seq, kind, payload, ts)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![id.0, i64_of(seq), kind, payload.to_string(), ts])?;
        Ok(())
    }

    /// Seq of session `id`'s last update (0 if none).
    pub fn head(&self, id: &SessionId) -> Result<u64> {
        let db = self.db();
        let v: i64 = db.connection().query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM agent_session_updates WHERE session = ?1",
            [&id.0],
            |r| r.get(0),
        )?;
        Ok(u64_of(v))
    }

    /// Up to `limit` updates of session `id` after `after`, oldest first.
    pub fn updates_since(
        &self,
        id: &SessionId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<(u64, SessionUpdate)>> {
        let db = self.db();
        let mut stmt = db.connection().prepare_cached(
            "SELECT seq, payload FROM agent_session_updates
             WHERE session = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
        )?;
        let rows: Vec<(i64, String)> = stmt
            .query_map(params![id.0, i64_of(after), i64_of(limit as u64)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter()
            .map(|(seq, payload)| Ok((u64_of(seq), serde_json::from_str(&payload)?)))
            .collect()
    }

    // ---- prompt images (`prompt_images`, global migration 25) -----------------

    /// Stores an image under `hash` (the hex sha256 of `data`). Storing one
    /// that is already there changes nothing.
    pub fn put_image(&self, hash: &str, mime_type: &str, data: &[u8], ts: i64) -> Result<()> {
        let db = self.db();
        db.connection()
            .prepare_cached(
                "INSERT OR IGNORE INTO prompt_images (hash, mime_type, data, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![hash, mime_type, data, ts])?;
        Ok(())
    }

    /// The image stored under `hash`: its MIME type and bytes.
    pub fn image(&self, hash: &str) -> Result<Option<(String, Vec<u8>)>> {
        let db = self.db();
        let row = db
            .connection()
            .prepare_cached("SELECT mime_type, data FROM prompt_images WHERE hash = ?1")?
            .query_row([hash], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row)
    }

    // ---- permission rules (`agent_permission_rules`, global migration 4) -----

    /// The folder roots of workspace `workspace` (from `workspace_roots`,
    /// which the workspace service keeps), in order. Empty if it has none.
    pub fn workspace_roots(&self, workspace: &str) -> Result<Vec<PathBuf>> {
        let db = self.db();
        let mut stmt = db.connection().prepare_cached(
            "SELECT path FROM workspace_roots WHERE workspace = ?1 ORDER BY position, root_id",
        )?;
        let rows = stmt
            .query_map([workspace], |r| r.get::<_, String>(0).map(PathBuf::from))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Workspace `workspace`'s permission rules, oldest first.
    pub fn rules(&self, workspace: &str) -> Result<Vec<PermissionRule>> {
        let db = self.db();
        let mut stmt = db
            .connection()
            .prepare_cached(&format!("{RULE_SELECT} WHERE workspace = ?1 ORDER BY id"))?;
        let rows = stmt
            .query_map([workspace], rule_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Creates a rule, or changes the decision of the workspace's rule with
    /// the same tool and pattern. Returns the rule.
    pub fn put_rule(
        &self,
        workspace: &str,
        spec: &PermissionRuleSpec,
        decision: RuleDecision,
        ts: i64,
    ) -> Result<PermissionRule> {
        let db = self.db();
        let rule = db
            .connection()
            .prepare_cached(&format!(
                "INSERT INTO agent_permission_rules (workspace, tool, pattern, decision, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (workspace, tool, pattern) DO UPDATE SET
                     decision = excluded.decision, created_at = excluded.created_at
                 RETURNING {RULE_COLUMNS}"
            ))?
            .query_row(
                params![
                    workspace,
                    tool_str(spec.tool)?,
                    spec.pattern,
                    decision_str(decision)?,
                    ts
                ],
                rule_row,
            )?;
        Ok(rule)
    }

    /// Deletes a rule. Returns whether it existed.
    pub fn delete_rule(&self, id: PermissionRuleId) -> Result<bool> {
        let db = self.db();
        let n = db
            .connection()
            .prepare_cached("DELETE FROM agent_permission_rules WHERE id = ?1")?
            .execute([i64_of(id.0)])?;
        Ok(n > 0)
    }
}

const RULE_COLUMNS: &str = "id, workspace, tool, pattern, decision, created_at";
const RULE_SELECT: &str =
    "SELECT id, workspace, tool, pattern, decision, created_at FROM agent_permission_rules";

fn json_str(v: serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    }
}

fn tool_str(tool: ToolKind) -> Result<String> {
    Ok(json_str(serde_json::to_value(tool)?))
}

fn decision_str(decision: RuleDecision) -> Result<String> {
    Ok(json_str(serde_json::to_value(decision)?))
}

fn bad_column(e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into())
}

fn rule_row(row: &Row<'_>) -> rusqlite::Result<PermissionRule> {
    Ok(PermissionRule {
        id: PermissionRuleId(u64_of(row.get(0)?)),
        workspace: row.get(1)?,
        tool: serde_json::from_value(serde_json::Value::String(row.get(2)?)).map_err(bad_column)?,
        pattern: row.get(3)?,
        decision: serde_json::from_value(serde_json::Value::String(row.get(4)?))
            .map_err(bad_column)?,
        created_at: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use coqo_protocol::methods::agents::{
        ContentBlock, CriterionAuthor, CriterionEvidence, CriterionStatus, StatusProgress,
        StatusState,
    };

    fn session(id: &str, ws: Option<&str>, updated_at: i64) -> StoredSession {
        StoredSession {
            info: SessionInfo {
                id: SessionId(id.into()),
                provider: "fake".into(),
                workspace: ws.map(Into::into),
                cwd: "/w".into(),
                title: None,
                state: AgentState::Idle,
                state_reason: None,
                state_since: None,
                status: None,
                criteria: Vec::new(),
                tool_use: Vec::new(),
                mode: None,
                worktrees: Vec::new(),
                editor_tools: None,
                editor_tools_reason: None,
                terminal: None,
                skeleton_mode: None,
                walkthrough_mode: None,
                closed: false,
                created_at: 1,
                updated_at,
                parent: None,
            },
            provider_session: Some("p-1".into()),
            title_source: None,
            history_cursor: Some("msg_1".into()),
            import_after: None,
        }
    }

    #[test]
    fn sessions_and_updates_round_trip() {
        let store = SessionStore::open_in_memory().unwrap();
        let mut a = session("a", Some("ws"), 10);
        store.save(&a, 1).unwrap();
        store.save(&session("b", None, 20), 2).unwrap();
        a.info.state = AgentState::Working;
        a.info.updated_at = 30;
        a.info.state_since = Some(30);
        a.info.status = Some(AgentStatus {
            text: "Running the tests".into(),
            state: Some(StatusState::Working),
            progress: Some(StatusProgress {
                current: 2,
                total: 5,
            }),
            turn: Some(1),
            updated_at: 29,
        });
        a.info.criteria = vec![AcceptanceCriterion {
            id: "AC1".into(),
            text: "100+ units get 10% off".into(),
            status: CriterionStatus::Met,
            evidence: vec![CriterionEvidence {
                text: "test volume_discount passes".into(),
                path: Some("/w/src/lib.rs".into()),
                line: Some(12),
            }],
            changed_by: CriterionAuthor::Agent,
            updated_at: 28,
        }];
        store.save(&a, 3).unwrap();

        assert_eq!(store.get(&a.info.id).unwrap(), Some(a.clone()));
        let ids: Vec<_> = store
            .list(None, false)
            .unwrap()
            .into_iter()
            .map(|i| i.id.0)
            .collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(store.list(Some("ws"), false).unwrap().len(), 1);
        assert_eq!(store.running().unwrap(), vec![SessionId("a".into())]);
        assert_eq!(store.change_head().unwrap(), 3);
        let changes = store.changes_since(1, None, 10).unwrap();
        assert_eq!(
            changes
                .iter()
                .map(|(s, i)| (*s, i.id.0.as_str()))
                .collect::<Vec<_>>(),
            [(2, "b"), (3, "a")]
        );

        let u = SessionUpdate::AgentMessageChunk {
            content: ContentBlock::text("hi"),
        };
        assert_eq!(store.head(&a.info.id).unwrap(), 0);
        store.append(&a.info.id, 1, &u, 5).unwrap();
        store
            .append(&a.info.id, 2, &SessionUpdate::Closed, 6)
            .unwrap();
        assert_eq!(store.head(&a.info.id).unwrap(), 2);
        assert_eq!(
            store.updates_since(&a.info.id, 1, 10).unwrap(),
            vec![(2, SessionUpdate::Closed)]
        );
        assert_eq!(store.updates_since(&a.info.id, 0, 1).unwrap(), vec![(1, u)]);
    }

    /// A child's parent (ADR 0057) is stored with it, and is still there
    /// when the store opens again, as after a daemon restart.
    #[test]
    fn a_sessions_parent_survives_reopening() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("coqo.db");
        let mut child = session("child", Some("ws"), 10);
        child.info.parent = Some(SessionId("home-chat".into()));
        {
            let store = SessionStore::open(&path).unwrap();
            store
                .save(&session("home-chat", Some("home"), 5), 1)
                .unwrap();
            store.save(&child, 2).unwrap();
            // An update keeps it.
            child.info.updated_at = 11;
            store.save(&child, 3).unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.get(&child.info.id).unwrap(), Some(child.clone()));
        let parents: Vec<_> = store
            .list(None, false)
            .unwrap()
            .into_iter()
            .map(|i| (i.id.0, i.parent.map(|p| p.0)))
            .collect();
        assert_eq!(
            parents,
            [
                ("child".to_owned(), Some("home-chat".to_owned())),
                ("home-chat".to_owned(), None)
            ]
        );
        let changed: Vec<_> = store
            .changes_since(2, None, 10)
            .unwrap()
            .into_iter()
            .map(|(_, i)| i.parent)
            .collect();
        assert_eq!(changed, [Some(SessionId("home-chat".into()))]);
    }

    #[test]
    fn rules_upsert_list_and_delete() {
        let store = SessionStore::open_in_memory().unwrap();
        {
            let db = store.db();
            db.connection()
                .execute_batch(
                    "INSERT INTO workspaces (id, name, created_at, last_opened_at)
                         VALUES ('ws', 'app', 0, 0), ('other', 'o', 0, 0);
                     INSERT INTO workspace_roots (workspace, root_id, position, path, name)
                         VALUES ('ws', 2, 1, '/b', 'b'), ('ws', 1, 0, '/a', 'a');",
                )
                .unwrap();
        }
        assert_eq!(
            store.workspace_roots("ws").unwrap(),
            [PathBuf::from("/a"), PathBuf::from("/b")]
        );
        assert!(store.workspace_roots("none").unwrap().is_empty());

        let spec = |tool, pattern: &str| PermissionRuleSpec {
            tool,
            pattern: pattern.into(),
        };
        let test = store
            .put_rule(
                "ws",
                &spec(ToolKind::Execute, "cargo test"),
                RuleDecision::Allow,
                5,
            )
            .unwrap();
        let src = store
            .put_rule(
                "ws",
                &spec(ToolKind::Edit, "src/**"),
                RuleDecision::Allow,
                6,
            )
            .unwrap();
        store
            .put_rule("other", &spec(ToolKind::Read, "**"), RuleDecision::Allow, 7)
            .unwrap();
        assert_eq!(store.rules("ws").unwrap(), [test.clone(), src.clone()]);
        assert_eq!(test.workspace, "ws");
        assert_eq!(test.created_at, 5);

        // The same tool and pattern again changes the decision, in place.
        let flipped = store
            .put_rule(
                "ws",
                &spec(ToolKind::Execute, "cargo test"),
                RuleDecision::Reject,
                8,
            )
            .unwrap();
        assert_eq!(flipped.id, test.id);
        assert_eq!(flipped.decision, RuleDecision::Reject);
        assert_eq!(store.rules("ws").unwrap().len(), 2);

        assert!(store.delete_rule(src.id).unwrap());
        assert!(!store.delete_rule(src.id).unwrap());
        assert_eq!(store.rules("ws").unwrap(), [flipped]);
        // Rules go with their workspace.
        store
            .db()
            .connection()
            .execute("DELETE FROM workspaces WHERE id = 'ws'", [])
            .unwrap();
        assert!(store.rules("ws").unwrap().is_empty());
        assert!(
            store
                .put_rule("gone", &spec(ToolKind::Read, "**"), RuleDecision::Allow, 9)
                .is_err(),
            "only for a known workspace"
        );
    }
}
