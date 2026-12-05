// SPDX-License-Identifier: Apache-2.0

//! Prompts that wait for a session's turn to end (ADR 0057): what
//! `send_to_agent` queues for a child (#991), and the notes the wake
//! service has for a parent (#992).
//!
//! A refused prompt (`Busy`) waits in a [`Queue`]. A task follows that
//! session's `sessions/updates` from before the refusal, so it sees the
//! running turn's `turn_ended` even when the session's state doesn't change
//! (a turn that ends in `needs_input` saves nothing, and `sessions/changes`
//! says nothing). Then everything waiting goes as one prompt. If another
//! prompt wins that race, they wait for the next turn's end: no polling,
//! no timers. If the session closes or ends, they are dropped.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use coqo_agents::model::{ContentBlock, PromptSource, SessionId, SessionUpdate};
use coqo_agents::{AgentError, SessionManager};
use futures_util::StreamExt;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something a [`Queue`] holds, and how several become one prompt.
pub trait Batch: Clone + Send + Sync + 'static {
    /// Whether `self` replaces `other` while both wait (one note per child).
    fn replaces(&self, _other: &Self) -> bool {
        false
    }

    /// The prompt that sends `items`, oldest first, and where it comes from.
    fn prompt(items: &[Self]) -> (Vec<ContentBlock>, Option<PromptSource>);
}

/// A follow-up the user's side sends: the text, as typed.
impl Batch for String {
    fn prompt(items: &[Self]) -> (Vec<ContentBlock>, Option<PromptSource>) {
        (
            items.iter().cloned().map(ContentBlock::text).collect(),
            None,
        )
    }
}

/// Items waiting for a session's turn to end, sent as one prompt when it
/// does. A session with an entry has a task following its updates for
/// that `turn_ended`, so it needs no polling.
#[derive(Debug)]
pub struct Queue<M> {
    waiting: Arc<Mutex<HashMap<SessionId, VecDeque<M>>>>,
}

impl<M> Default for Queue<M> {
    fn default() -> Self {
        Self {
            waiting: Arc::default(),
        }
    }
}

impl<M> Clone for Queue<M> {
    fn clone(&self) -> Self {
        Self {
            waiting: Arc::clone(&self.waiting),
        }
    }
}

/// What [`Queue::send`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Sent now: a turn started.
    Now,
    /// Queued until the running turn ends.
    Queued,
}

/// Put `item` last, in place of any it replaces.
fn push<M: Batch>(q: &mut VecDeque<M>, item: M) {
    q.retain(|old| !item.replaces(old));
    q.push_back(item);
}

impl<M: Batch> Queue<M> {
    /// Send `item` to `session` now, or, when its turn runs (or other
    /// items already wait) and `queue` is set, when that turn ends.
    /// Without `queue`, a running turn is [`AgentError::Busy`].
    pub async fn send(
        &self,
        sessions: &SessionManager,
        session: &SessionId,
        item: M,
        queue: bool,
    ) -> Result<Sent, AgentError> {
        {
            let mut waiting = lock(&self.waiting);
            if let Some(q) = waiting.get_mut(session) {
                if !queue {
                    return Err(AgentError::Busy(session.clone()));
                }
                push(q, item);
                return Ok(Sent::Queued);
            }
        }
        // Follow from here, so a turn that ends after the prompt is refused
        // is seen.
        let since = sessions.snapshot(session)?.head;
        let (content, from) = M::prompt(std::slice::from_ref(&item));
        match sessions.prompt_from(session, content, from).await {
            Ok(_) => Ok(Sent::Now),
            Err(AgentError::Busy(_)) if queue => {
                let mut waiting = lock(&self.waiting);
                if let Some(q) = waiting.get_mut(session) {
                    push(q, item);
                } else {
                    waiting.insert(session.clone(), VecDeque::from([item]));
                    tokio::spawn(self.clone().drain(sessions.clone(), session.clone(), since));
                }
                Ok(Sent::Queued)
            }
            Err(e) => Err(e),
        }
    }

    /// Sends `session`'s items each time one of its turns ends after
    /// `since`, until none wait. Gives up on them if it ends.
    async fn drain(self, sessions: SessionManager, session: SessionId, since: u64) {
        // The feed catches up from the store when it falls behind; an error
        // is the store's.
        let mut feed = match sessions.updates(&session, Some(since)) {
            Ok(feed) => feed,
            Err(e) => {
                self.give_up(&session, &e.message);
                return;
            }
        };
        while let Some(item) = feed.events.next().await {
            let update = match item {
                Ok(update) => update,
                Err(e) => {
                    self.give_up(&session, &e.message);
                    return;
                }
            };
            let done = match update.event {
                SessionUpdate::Closed => {
                    self.give_up(&session, "the agent ended");
                    true
                }
                SessionUpdate::TurnEnded { .. } => self.send_waiting(&sessions, &session).await,
                _ => false,
            };
            if done {
                return;
            }
        }
        self.give_up(&session, "its updates ended");
    }

    /// Sends what waits for `session` as one prompt. Returns whether the
    /// queue is done: all sent with none left, or given up.
    async fn send_waiting(&self, sessions: &SessionManager, session: &SessionId) -> bool {
        let items: Vec<M> = match lock(&self.waiting).get_mut(session) {
            Some(q) => q.drain(..).collect(),
            None => return true,
        };
        if items.is_empty() {
            lock(&self.waiting).remove(session);
            return true;
        }
        let (content, from) = M::prompt(&items);
        match sessions.prompt_from(session, content, from).await {
            Ok(_) => {
                // Items queued meanwhile wait for the turn just started.
                let mut waiting = lock(&self.waiting);
                if waiting.get(session).is_some_and(VecDeque::is_empty) {
                    waiting.remove(session);
                    return true;
                }
                false
            }
            // Someone else's prompt won the race: the next end, then.
            Err(AgentError::Busy(_)) => {
                let mut waiting = lock(&self.waiting);
                let q = waiting.entry(session.clone()).or_default();
                for item in items.into_iter().rev() {
                    // A newer one queued meanwhile stays.
                    if !q.iter().any(|newer| newer.replaces(&item)) {
                        q.push_front(item);
                    }
                }
                false
            }
            Err(e) => {
                self.give_up(session, &e.to_string());
                true
            }
        }
    }

    fn give_up(&self, session: &SessionId, why: &str) {
        if let Some(q) = lock(&self.waiting).remove(session)
            && !q.is_empty()
        {
            tracing::warn!(%session, dropped = q.len(), %why, "queued prompts for an agent not sent");
        }
    }
}
