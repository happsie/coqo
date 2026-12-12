// SPDX-License-Identifier: Apache-2.0

//! Moving a session to its agent's own CLI and back (#1081).
//!
//! `sessions/openInTerminal` runs the agent's CLI on the session in a daemon
//! terminal (Claude Code: `claude --resume <its session>`). Two processes must
//! never write one session, so the chat's provider session is closed first,
//! and until the CLI is done the session refuses prompts and resumes
//! ([`AgentError::InTerminal`]). It only happens between turns.
//!
//! A session with no history yet (#1233) has nothing to resume: the CLI
//! starts a new conversation under an id its provider chooses
//! ([`CliCommand::session`]), which becomes the session's provider session.
//!
//! When the CLI exits, or on `sessions/backToChat`, the session is the chat's
//! again. Its agent session is loaded in the background with
//! [`ResumeRequest::import`](crate::ResumeRequest::import): the history after
//! the last message Coqo had (all of it, for a conversation the CLI started)
//! is replayed into the transcript, and then a [`Handoff::Chat`] says it is
//! back.
//! That position is persisted (`import_after`), so a daemon restart meanwhile
//! loses nothing: the next resume imports.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use coqo_kernel::BoxFuture;
use coqo_protocol::methods::agents::{Handoff, SessionId, SessionUpdate};
use coqo_protocol::methods::terminal::{TermSize, TerminalId};
use tokio::sync::watch;

use super::{Cli, Inner, Result, Session, SessionManager, lock};
use crate::error::AgentError;
use crate::provider::{CliCommand, CliRequest, ProviderError, SessionContext};

/// How long `sessions/backToChat` waits for the CLI to exit before the
/// session is the chat's again anyway.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// `import_after` when Coqo doesn't know where its transcript ends in the
/// agent's history (its messages had no ids): nothing can be imported.
pub(super) const UNKNOWN_CURSOR: &str = "";

/// `import_after` when the CLI started the session's conversation: all of
/// its history is new to Coqo ([`HistoryImport::All`]). Never an ACP
/// `messageId`.
///
/// [`HistoryImport::All`]: crate::HistoryImport::All
pub(super) const FROM_START: &str = "*";

/// Where agents' CLIs run: the daemon's terminals. `coqod` implements it.
pub trait CliTerminals: Send + Sync + 'static {
    /// Starts `command` for session `session` in a terminal in `cwd`, of
    /// `size` if given.
    fn launch(
        &self,
        session: &SessionId,
        command: CliCommand,
        cwd: PathBuf,
        size: Option<TermSize>,
    ) -> std::result::Result<CliRun, String>;

    /// Ends terminal `terminal`'s process. Nothing if it is gone.
    fn close(&self, terminal: TerminalId);
}

/// A CLI started by [`CliTerminals::launch`].
pub struct CliRun {
    /// The terminal it runs in.
    pub terminal: TerminalId,
    /// Resolves once its process has exited.
    pub exited: BoxFuture<'static, ()>,
}

impl std::fmt::Debug for CliRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CliRun")
            .field("terminal", &self.terminal)
            .finish_non_exhaustive()
    }
}

impl SessionManager {
    /// Lets the session manager run agents' CLIs (`sessions/openInTerminal`)
    /// in `terminals`. Without it, that is unsupported. Set once; later
    /// calls change nothing.
    pub fn set_cli_terminals(&self, terminals: Arc<dyn CliTerminals>) {
        let _ = self.inner.cli_terminals.set(terminals);
    }

    /// Moves session `id` to its agent's own CLI in a terminal, between
    /// turns. Returns the terminal; for a session already in one, that one.
    ///
    /// The move runs in a task of its own: a caller that goes away halfway
    /// (a client that disconnects) never leaves the session half moved.
    pub async fn open_in_terminal(
        &self,
        id: &SessionId,
        size: Option<TermSize>,
    ) -> Result<TerminalId> {
        let this = self.clone();
        let id = id.clone();
        tokio::spawn(async move { this.move_to_terminal(&id, size).await })
            .await
            .map_err(|e| ProviderError::Failed(format!("the move to the terminal failed: {e}")))?
    }

    async fn move_to_terminal(&self, id: &SessionId, size: Option<TermSize>) -> Result<TerminalId> {
        let inner = &self.inner;
        let terminals = inner.cli_terminals.get().cloned().ok_or_else(|| {
            ProviderError::Unsupported("this daemon has no terminals for agents' CLIs".into())
        })?;
        let s = inner.session(id)?;
        // No start or resume meanwhile: those take this lock.
        let _starting = s.live_lock.lock().await;
        let (info, provider_session) = {
            let st = lock(&s.state);
            if let Some(Cli::In { terminal, .. }) = &st.cli {
                return Ok(*terminal);
            }
            if st.info().closed {
                return Err(AgentError::Closed(id.clone()));
            }
            if let Some(reason) = &st.fold.ended {
                return Err(AgentError::Ended {
                    session: id.clone(),
                    reason: reason.clone(),
                });
            }
            if st.turn.is_some() || !st.fold.pending.is_empty() {
                return Err(AgentError::Busy(id.clone()));
            }
            // Nothing to resume yet: the CLI starts the conversation.
            let provider_session = if st.has_history() {
                Some(st.stored.provider_session.clone().ok_or_else(|| {
                    ProviderError::Unsupported(
                        "the agent hasn't started this chat's session yet; send a message first"
                            .into(),
                    )
                })?)
            } else {
                None
            };
            (st.info().clone(), provider_session)
        };
        let provider = inner
            .providers
            .provider(&info.provider)
            .ok_or_else(|| AgentError::UnknownProvider(info.provider.clone()))?;
        let caps = provider.capabilities();
        if !caps.terminal {
            return Err(
                ProviderError::Unsupported("this agent has no CLI to continue in".into()).into(),
            );
        }
        let fresh = provider_session.is_none();
        if fresh && !caps.terminal_start {
            return Err(ProviderError::Unsupported(
                "this agent's CLI can't start the conversation; send a message first".into(),
            )
            .into());
        }
        let cwd = PathBuf::from(&info.cwd);
        let mut command = provider.cli_command(CliRequest {
            context: SessionContext {
                session: id.clone(),
                workspace: info.workspace.clone(),
                cwd: cwd.clone(),
                mcp_servers: inner.servers_for(&s, &info),
            },
            provider_session,
        })?;
        // The conversation the CLI starts is the session's from now on.
        let started = match (fresh, command.session.take()) {
            (false, _) => None,
            (true, Some(session)) => Some(session),
            (true, None) => {
                return Err(ProviderError::Failed(
                    "the agent's CLI didn't say which conversation it starts".into(),
                )
                .into());
            }
        };
        if let Some(title) = &info.title {
            command.title = format!("{}: {title}", command.title);
        }

        // From here the CLI is the session's only writer: no turn starts
        // (prompts check `cli`), and the chat's agent lets go of it.
        let (live, cursor) = {
            let mut st = lock(&s.state);
            if st.turn.is_some() || !st.fold.pending.is_empty() {
                return Err(AgentError::Busy(id.clone()));
            }
            st.cli = Some(Cli::Starting);
            let live = st.live.take();
            let cursor = live
                .as_ref()
                .and_then(|l| l.history_cursor())
                .or_else(|| st.stored.history_cursor.clone());
            (live, cursor)
        };
        if let Some(live) = live
            && let Err(e) = live.close().await
        {
            tracing::warn!(session = %id, error = %e, "closing the agent's session for its CLI failed");
        }
        let run = match terminals.launch(id, command, cwd, size) {
            Ok(run) => run,
            Err(e) => {
                lock(&s.state).cli = None;
                return Err(
                    ProviderError::Failed(format!("cannot start the agent's CLI: {e}")).into(),
                );
            }
        };
        let terminal = run.terminal;
        let (done_tx, done) = watch::channel(false);
        let mut st = lock(&s.state);
        st.cli = Some(Cli::In { terminal, done });
        st.stored.info.terminal = Some(terminal);
        // Whatever happens next, the CLI's exit brings the session back.
        let watcher = self.clone();
        let session = Arc::clone(&s);
        tokio::spawn(async move {
            run.exited.await;
            watcher.inner.returned(&session, terminal);
            let _ = done_tx.send(true);
        });
        if let Some(session) = started {
            // All of the CLI's conversation is new to the transcript.
            st.stored.provider_session = Some(session);
            st.stored.import_after = Some(FROM_START.to_owned());
        } else if st.stored.import_after.is_none() {
            // A second trip before the first was imported keeps the first
            // position: Coqo's transcript still ends there.
            st.stored.import_after = Some(cursor.unwrap_or_else(|| UNKNOWN_CURSOR.to_owned()));
        }
        inner.record(
            &s,
            &mut st,
            SessionUpdate::Handoff(Handoff::Terminal { terminal }),
        )?;
        inner.save_info(&mut st)?;
        Ok(terminal)
    }

    /// Brings session `id` back from its agent's CLI: ends the CLI and
    /// waits (a few seconds at most) for it to exit, so its last writes are
    /// in before the history is loaded. Returns whether it was in a
    /// terminal.
    pub async fn back_to_chat(&self, id: &SessionId) -> Result<bool> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let (terminal, mut done) = match &lock(&s.state).cli {
            Some(Cli::In { terminal, done }) => (*terminal, done.clone()),
            _ => return Ok(false),
        };
        if let Some(terminals) = inner.cli_terminals.get() {
            terminals.close(terminal);
        }
        if tokio::time::timeout(EXIT_WAIT, done.wait_for(|d| *d))
            .await
            .is_err()
        {
            tracing::warn!(session = %id, %terminal, "the agent's CLI hasn't exited; back to the chat anyway");
        }
        inner.returned(&s, terminal);
        Ok(true)
    }
}

impl Inner {
    /// Session `s` is the chat's again, if it was in `terminal`: then its
    /// agent session is loaded in the background, bringing in what the CLI
    /// added.
    fn returned(self: &Arc<Self>, s: &Arc<Session>, terminal: TerminalId) {
        {
            let mut st = lock(&s.state);
            if !matches!(&st.cli, Some(Cli::In { terminal: t, .. }) if *t == terminal) {
                return;
            }
            st.cli = None;
            st.stored.info.terminal = None;
            // The transcript says it is back once what the CLI added is in
            // (`ensure_live`), so that reads in order.
            if let Err(e) = self.save_info(&mut st) {
                tracing::error!(session = %s.id, error = %e, "cannot record the return from the agent's CLI");
            }
            if st.info().closed {
                return;
            }
        }
        let inner = Arc::clone(self);
        let s = Arc::clone(s);
        tokio::spawn(async move {
            if let Err(e) = inner.ensure_live(&s).await {
                tracing::warn!(session = %s.id, error = %e, "cannot load the session back from the agent's CLI; the next prompt tries again");
            }
        });
    }

    /// Ends the CLI of session `s` if it runs in one (closing the session).
    pub(super) fn close_cli(&self, s: &Session) {
        let terminal = {
            let mut st = lock(&s.state);
            let Some(Cli::In { terminal, .. }) = st.cli.take() else {
                return;
            };
            st.stored.info.terminal = None;
            terminal
        };
        if let Some(terminals) = self.cli_terminals.get() {
            terminals.close(terminal);
        }
    }
}
