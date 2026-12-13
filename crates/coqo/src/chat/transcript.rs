// SPDX-License-Identifier: Apache-2.0

//! A chat's transcript, folded from `sessions/updates` into what the chat tab
//! shows: messages, thoughts, tool calls, permission requests and notices,
//! plus the session's plan, modes, usage and billing source.
//!
//! Pure data, so it is tested without a window. [`Transcript::apply`] takes
//! updates in seq order, ignores ones it has seen (a resubscribe may repeat
//! a few), and reports which entries changed so the virtual list only
//! re-measures those.

use std::{cell::OnceCell, collections::HashMap};

use coqo_protocol::methods::agents::{
    AgentState, AuthKind, AuthStatus, AvailableCommand, ChildNote, ContentBlock, Handoff,
    PermissionOutcome, PermissionRequest, PermissionRequestId, PermissionRule, PlanEntry,
    PromptSource, SessionConfigOption, SessionModes, SessionOrigin, SessionUpdate, StopReason,
    ToolCall, ToolCallContent, ToolCallId, ToolCallStatus, ToolCallUpdate, Usage, config_category,
    follow_mode,
};
use coqo_protocol::methods::questions::{Question, QuestionId};
use coqo_protocol::methods::skeletons::{SkeletonId, SkeletonState, SkeletonSummary};
use coqo_protocol::methods::walkthroughs::{WalkthroughId, WalkthroughSummary};

use super::diff::DiffPreview;

/// How the daemon words a provider's sign-in error (`ProviderError::AuthRequired`).
const SIGN_IN_REQUIRED: &str = "sign-in required";

/// The most command output a tool call keeps: its last 64 KiB.
const OUTPUT_LIMIT: usize = 64 * 1024;

/// Where a tool call is, for its row (#603). Decided from ACP's status, the
/// command output the agent shows and whether the turn that started it
/// ended, never from tool names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Live {
    /// Not started yet: its input still streams, or it waits for
    /// permission.
    Pending,
    /// Running.
    Running,
    /// Runs on after its call returned or its turn ended: a background job.
    Background,
    /// Finished or failed, or nothing will end it any more.
    Done,
}

impl Live {
    /// It still runs.
    pub fn runs(self) -> bool {
        matches!(self, Self::Running | Self::Background)
    }
}

/// A tool call, its diffs, and the calls that ran under it.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolEntry {
    pub call: ToolCall,
    /// One per `diff` content item.
    pub diffs: Vec<DiffPreview>,
    /// When the daemon first recorded the call (ms since the Unix epoch).
    pub started_at: Option<i64>,
    /// When the daemon recorded the report that ended it.
    pub ended_at: Option<i64>,
    /// It was still running when its turn ended.
    pub outlived_turn: bool,
    /// Nothing will report its end any more: the turn was stopped or
    /// interrupted, or the chat closed.
    pub abandoned: bool,
    /// The calls that ran under it (a subagent's), in order. A call under
    /// one of these is listed here too.
    pub children: Vec<ToolEntry>,
}

impl ToolEntry {
    fn new(call: ToolCall) -> Self {
        let mut entry = Self {
            started_at: call.at,
            ended_at: None,
            outlived_turn: false,
            abandoned: false,
            children: Vec::new(),
            call,
            diffs: Vec::new(),
        };
        entry.refresh_diffs();
        entry.cap_output();
        if entry.own_live() == Live::Done {
            entry.ended_at = entry.started_at;
        }
        entry
    }

    fn refresh_diffs(&mut self) {
        self.diffs = diffs_of(&self.call.content);
    }

    /// Keeps the last [`OUTPUT_LIMIT`] bytes of the output.
    fn cap_output(&mut self) {
        let Some(output) = &mut self.call.output else {
            return;
        };
        if output.text.len() > OUTPUT_LIMIT {
            let mut cut = output.text.len() - OUTPUT_LIMIT;
            while !output.text.is_char_boundary(cut) {
                cut += 1;
            }
            output.text.drain(..cut);
        }
    }

    /// The call reported again: its new fields, keeping when it started,
    /// what ran under it, and the output it showed when the new report
    /// brings none.
    fn replace(&mut self, call: ToolCall) {
        let was = self.own_live();
        let old = std::mem::replace(&mut self.call, call);
        if self.call.output.as_ref().is_none_or(|o| o.text.is_empty())
            && let Some(old) = old.output.filter(|o| !o.text.is_empty())
        {
            let exit = self.call.output.as_ref().and_then(|o| o.exit);
            self.call.output = Some(coqo_protocol::methods::agents::ToolOutput {
                exit: exit.or(old.exit),
                text: old.text,
            });
        }
        self.refresh_diffs();
        self.cap_output();
        if was != Live::Done && self.own_live() == Live::Done && self.ended_at.is_none() {
            self.ended_at = self.call.at;
        }
    }

    /// Where the call itself is, its children aside.
    fn own_live(&self) -> Live {
        if self.abandoned {
            return Live::Done;
        }
        let output = self.call.output.as_ref();
        let output_runs = output.is_some_and(|o| o.exit.is_none());
        match self.call.status {
            ToolCallStatus::Pending if self.outlived_turn => Live::Done,
            // Output before a status: it runs.
            ToolCallStatus::Pending
                if output_runs && output.is_some_and(|o| !o.text.is_empty()) =>
            {
                Live::Running
            }
            ToolCallStatus::Pending => Live::Pending,
            ToolCallStatus::InProgress if self.outlived_turn => Live::Background,
            ToolCallStatus::InProgress => Live::Running,
            // The call returned, its command runs on.
            ToolCallStatus::Completed if output_runs => Live::Background,
            ToolCallStatus::Completed | ToolCallStatus::Failed => Live::Done,
        }
    }

    /// Where the call is: a call whose subagent still works runs too.
    pub fn live(&self) -> Live {
        let own = self.own_live();
        let child_runs = self.children.iter().any(|c| c.live().runs());
        match own {
            Live::Done if child_runs => Live::Background,
            Live::Pending if child_runs => Live::Running,
            own => own,
        }
    }

    /// The tool call `id` among its children.
    fn child_mut(&mut self, id: &ToolCallId) -> Option<&mut ToolEntry> {
        self.children.iter_mut().find(|c| c.call.id == *id)
    }

    /// The turn that started it ended, or (`stale`) was stopped: a call
    /// still running goes on in the background, or is given up. Whether
    /// anything changed.
    fn turn_ended(&mut self, stale: bool) -> bool {
        let mut changed = false;
        for child in &mut self.children {
            changed |= child.turn_ended(stale);
        }
        let open = matches!(
            self.call.status,
            ToolCallStatus::Pending | ToolCallStatus::InProgress
        );
        if open && !self.abandoned && !self.outlived_turn {
            if stale {
                self.abandoned = true;
            } else {
                self.outlived_turn = true;
            }
            changed = true;
        }
        changed
    }

    /// Nothing will end it any more (the chat closed or ended). Whether
    /// anything changed.
    fn abandon(&mut self) -> bool {
        let mut changed = false;
        for child in &mut self.children {
            changed |= child.abandon();
        }
        if self.own_live() != Live::Done {
            self.abandoned = true;
            changed = true;
        }
        changed
    }

    fn apply(&mut self, update: ToolCallUpdate) {
        let was = self.own_live();
        let at = update.at;
        self.apply_fields(update);
        if was != Live::Done && self.own_live() == Live::Done && self.ended_at.is_none() {
            self.ended_at = at;
        }
    }

    fn apply_fields(&mut self, update: ToolCallUpdate) {
        if let Some(change) = &update.output {
            self.call.output.get_or_insert_default().apply(change);
            self.cap_output();
        }
        let call = &mut self.call;
        if let Some(title) = update.title {
            call.title = title;
        }
        if let Some(kind) = update.kind {
            call.kind = kind;
        }
        if let Some(status) = update.status {
            call.status = status;
        }
        if let Some(locations) = update.locations {
            call.locations = locations;
        }
        if update.raw_input.is_some() {
            call.raw_input = update.raw_input;
        }
        if update.raw_output.is_some() {
            call.raw_output = update.raw_output;
        }
        if let Some(content) = update.content {
            call.content = content;
            self.refresh_diffs();
        }
    }

    /// Lines added and removed over all its diffs.
    pub fn counts(&self) -> (usize, usize) {
        self.diffs
            .iter()
            .fold((0, 0), |(a, r), d| (a + d.added, r + d.removed))
    }
}

/// The diffs among tool call content.
pub fn diffs_of(content: &[ToolCallContent]) -> Vec<DiffPreview> {
    content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Diff {
                path,
                old_text,
                new_text,
            } => Some(DiffPreview::new(path, old_text.as_deref(), new_text)),
            _ => None,
        })
        .collect()
}

/// What a notice line is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// The turn was cancelled or interrupted.
    Stopped,
    /// The agent waits for the user, or is blocked.
    Attention,
    /// The turn or the provider failed.
    Error,
    /// The session was closed.
    Closed,
    /// Something happened to the chat itself (reopened, started from
    /// another chat).
    Info,
}

/// One row of the transcript.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// The user's prompt.
    User {
        content: Vec<ContentBlock>,
    },
    /// A command sent to the agent from Settings (a provider action's
    /// chat command): one compact row, not a bubble. The agent's reply
    /// follows as usual.
    Command {
        text: String,
    },
    /// What the daemon told this session about one of its children (ADR
    /// 0057, "The daemon wakes the parent"): a system row with the child's
    /// state dot and a link to its chat, not the user's words. The agent's
    /// reply follows as usual.
    ChildNote(Box<ChildNote>),
    /// The daemon asked for the walkthrough that walkthrough mode Always
    /// wants (#1152): a system row, not the user's words. The agent's reply
    /// follows as usual.
    WalkthroughAsked,
    /// Where an agent turn starts: the provider and model line.
    TurnStart {
        turn: u64,
        /// The model chosen when the turn started (the session's `model`
        /// config option), if the provider offers that choice.
        model: Option<String>,
    },
    /// Agent output (Markdown), streamed.
    Agent {
        text: String,
    },
    /// Agent reasoning, streamed; collapsed by default.
    Thought {
        text: String,
    },
    Tool(Box<ToolEntry>),
    /// A permission request, and its answer once given.
    Permission {
        request: Box<PermissionRequest>,
        outcome: Option<PermissionOutcome>,
        /// The workspace rule that answered it without asking.
        by_rule: Option<Box<PermissionRule>>,
        /// The rule the user's answer created.
        remembered: Option<Box<PermissionRule>>,
    },
    Notice {
        kind: NoticeKind,
        text: String,
    },
    /// A question or note the agent pinned to code, in its latest state
    /// (asked, then answered or dismissed).
    Question(Box<Question>),
    /// The agent published a code walkthrough: a card that opens it, kept
    /// up to date when the agent publishes it again.
    Walkthrough(Box<WalkthroughSummary>),
    /// The agent published a walkthrough again, replacing it in place: a
    /// line "Walkthrough updated" instead of a second card.
    WalkthroughUpdated(Box<WalkthroughSummary>),
    /// The agent proposed a skeleton revision: a card that opens its
    /// review, updated in place as the revision ends. A later revision is a
    /// card of its own.
    Skeleton(Box<SkeletonSummary>),
}

/// What [`Transcript::apply`] changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Entries before this index were already there; the rest are new.
    pub appended_from: Option<usize>,
    /// Existing entries whose content changed.
    pub updated: Vec<usize>,
    /// Something outside the entries changed (plan, mode, state, …).
    pub meta: bool,
}

impl Changes {
    fn update(&mut self, ix: usize) {
        if self.appended_from.is_none_or(|from| ix < from) && !self.updated.contains(&ix) {
            self.updated.push(ix);
        }
    }

    fn append(&mut self, ix: usize) {
        self.appended_from.get_or_insert(ix);
    }

    pub fn is_empty(&self) -> bool {
        self.appended_from.is_none() && self.updated.is_empty() && !self.meta
    }
}

/// A session's transcript and folded state.
#[derive(Clone, Debug, Default)]
pub struct Transcript {
    /// The last seq applied (0: none).
    pub head: u64,
    pub entries: Vec<Entry>,
    tools: HashMap<ToolCallId, usize>,
    /// The entry of the call each call that ran under another one is listed
    /// under (its top-level ancestor).
    child_tools: HashMap<ToolCallId, usize>,
    permissions: HashMap<PermissionRequestId, usize>,
    questions: HashMap<QuestionId, usize>,
    /// The card of each walkthrough, by id.
    walkthrough_cards: HashMap<WalkthroughId, usize>,
    /// The card of each skeleton revision.
    skeleton_cards: HashMap<(SkeletonId, u32), usize>,
    pub plan: Vec<PlanEntry>,
    pub modes: Option<SessionModes>,
    /// The session's config options (model, effort, …), in the agent's
    /// order.
    pub config_options: Vec<SessionConfigOption>,
    pub commands: Vec<AvailableCommand>,
    pub usage: Option<Usage>,
    pub auth: Option<AuthStatus>,
    pub state: AgentState,
    pub state_reason: Option<String>,
    /// A turn is running.
    pub running: bool,
    pub closed: bool,
    /// Why the agent's session can't be resumed, once it couldn't: the
    /// chat takes no more prompts.
    pub ended: Option<String>,
    /// The chat this one started from.
    pub started_from: Option<SessionOrigin>,
    /// The seq of each prompt's `user_message`, by entry index (to fork
    /// before it).
    prompt_seqs: HashMap<usize, u64>,
    /// The seq of each agent message's first chunk, by entry index: the
    /// message's identity (#345).
    message_seqs: HashMap<usize, u64>,
    /// The provider needs the user to sign in, with its message.
    pub sign_in: Option<String>,
    /// The walkthroughs the agent published, oldest first.
    pub walkthroughs: Vec<WalkthroughSummary>,
    /// [`Self::changed_files`], worked out on first use after a tool call
    /// changed (the session panel shows it on every frame).
    changed_files: OnceCell<Vec<(String, usize, usize)>>,
}

impl Transcript {
    /// Apply a batch of updates.
    pub fn apply_all(
        &mut self,
        updates: impl IntoIterator<Item = (u64, SessionUpdate)>,
    ) -> Changes {
        let mut changes = Changes::default();
        for (seq, update) in updates {
            self.apply(seq, update, &mut changes);
        }
        changes
    }

    /// Apply one update with its seq. Seqs at or below [`Self::head`] are
    /// skipped.
    pub fn apply(&mut self, seq: u64, update: SessionUpdate, changes: &mut Changes) {
        if seq <= self.head {
            return;
        }
        self.head = seq;
        if matches!(
            update,
            SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_)
        ) {
            // Only tool calls carry diffs.
            self.changed_files.take();
        }
        match update {
            SessionUpdate::UserMessage {
                content,
                from: None,
            } => {
                self.prompt_seqs.insert(self.entries.len(), seq);
                self.push(Entry::User { content }, changes);
            }
            SessionUpdate::UserMessage {
                content,
                from: Some(PromptSource::Settings),
            } => {
                let text = content.iter().map(block_text).collect::<Vec<_>>().join(" ");
                self.push(Entry::Command { text }, changes);
            }
            // The daemon's notes about the session's children: a row each.
            SessionUpdate::UserMessage {
                from: Some(PromptSource::Child { notes }),
                ..
            } => {
                for note in notes {
                    self.push(Entry::ChildNote(Box::new(note)), changes);
                }
            }
            // The daemon asked for the walkthrough `always` wants: one line.
            SessionUpdate::UserMessage {
                from: Some(PromptSource::WalkthroughReminder),
                ..
            } => self.push(Entry::WalkthroughAsked, changes),
            SessionUpdate::UserMessageChunk { content } => {
                if let Some(Entry::User { content: blocks }) = self.entries.last_mut() {
                    blocks.push(content);
                    changes.update(self.entries.len() - 1);
                } else {
                    self.push(
                        Entry::User {
                            content: vec![content],
                        },
                        changes,
                    );
                }
            }
            SessionUpdate::AgentMessageChunk { content } => {
                let text = block_text(&content);
                if let Some(Entry::Agent { text: t }) = self.entries.last_mut() {
                    t.push_str(&text);
                    changes.update(self.entries.len() - 1);
                } else {
                    self.message_seqs.insert(self.entries.len(), seq);
                    self.push(Entry::Agent { text }, changes);
                }
            }
            SessionUpdate::AgentThoughtChunk { content } => {
                let text = block_text(&content);
                if let Some(Entry::Thought { text: t }) = self.entries.last_mut() {
                    t.push_str(&text);
                    changes.update(self.entries.len() - 1);
                } else {
                    self.push(Entry::Thought { text }, changes);
                }
            }
            SessionUpdate::ToolCall(call) => {
                if let Some((ix, tool)) = self.tool_mut(&call.id) {
                    tool.replace(call);
                    changes.update(ix);
                } else {
                    let parent = call.parent.clone();
                    self.add_tool(ToolEntry::new(call), parent.as_ref(), changes);
                }
            }
            SessionUpdate::ToolCallUpdate(update) => match self.tool_mut(&update.id) {
                Some((ix, tool)) => {
                    tool.apply(update);
                    changes.update(ix);
                }
                None => {
                    let mut tool = ToolEntry::new(ToolCall {
                        id: update.id.clone(),
                        parent: update.parent.clone(),
                        at: update.at,
                        ..Default::default()
                    });
                    let parent = update.parent.clone();
                    tool.apply(update);
                    self.add_tool(tool, parent.as_ref(), changes);
                }
            },
            SessionUpdate::Plan { entries } => {
                self.plan = entries;
                changes.meta = true;
            }
            SessionUpdate::AvailableCommands { commands } => {
                self.commands = commands;
                changes.meta = true;
            }
            SessionUpdate::Modes(modes) => {
                self.modes = Some(modes);
                changes.meta = true;
            }
            SessionUpdate::CurrentMode { mode_id } => {
                follow_mode(&mut self.config_options, &mode_id);
                if let Some(modes) = &mut self.modes {
                    modes.current_mode_id = mode_id;
                }
                changes.meta = true;
            }
            SessionUpdate::ConfigOptions { config_options } => {
                if let Some(modes) = &mut self.modes {
                    modes.follow(&config_options);
                }
                self.config_options = config_options;
                changes.meta = true;
            }
            SessionUpdate::Usage(usage) => {
                self.usage = Some(usage);
                changes.meta = true;
            }
            SessionUpdate::AuthStatus(auth) => {
                if auth.kind != AuthKind::None {
                    self.sign_in = None;
                }
                self.auth = Some(auth);
                changes.meta = true;
            }
            SessionUpdate::PermissionRequested(request) => {
                self.permissions.insert(request.id, self.entries.len());
                self.push(
                    Entry::Permission {
                        request: Box::new(request),
                        outcome: None,
                        by_rule: None,
                        remembered: None,
                    },
                    changes,
                );
            }
            SessionUpdate::PermissionResolved {
                request_id,
                outcome: answer,
                by_rule: rule,
                remembered: created,
            } => {
                if let Some(&ix) = self.permissions.get(&request_id)
                    && let Entry::Permission {
                        outcome,
                        by_rule,
                        remembered,
                        ..
                    } = &mut self.entries[ix]
                {
                    *outcome = Some(answer);
                    *by_rule = rule.map(Box::new);
                    *remembered = created.map(Box::new);
                    changes.update(ix);
                }
            }
            SessionUpdate::State { state, reason } => {
                self.state = state;
                self.state_reason = reason.clone();
                changes.meta = true;
                // The question card says it already (the agent's own
                // question, or one it pinned to code), and so does the card
                // of a skeleton under review: the review is not the chat's
                // to wait on.
                let asking = state == AgentState::NeedsInput
                    && (self
                        .pending_permissions()
                        .any(PermissionRequest::is_question)
                        || self.code_question_waits()
                        || self.skeleton_under_review());
                if let Some(reason) = reason.filter(|_| !asking) {
                    match state {
                        AgentState::NeedsInput | AgentState::Blocked => {
                            self.push(
                                Entry::Notice {
                                    kind: NoticeKind::Attention,
                                    text: reason,
                                },
                                changes,
                            );
                        }
                        AgentState::Error => self.error(reason, changes),
                        _ => {}
                    }
                }
            }
            SessionUpdate::TurnStarted { turn } => {
                self.running = true;
                changes.meta = true;
                let model = self.model_option().map(SessionConfigOption::value_name);
                self.push(Entry::TurnStart { turn, model }, changes);
            }
            SessionUpdate::TurnEnded {
                stop_reason, error, ..
            } => {
                self.running = false;
                changes.meta = true;
                // A call the agent left running after a normal end goes on
                // in the background; after a stop, an interruption or a
                // failure nothing will report its end.
                let stale = matches!(
                    stop_reason,
                    StopReason::Cancelled | StopReason::Interrupted | StopReason::Error
                );
                self.each_tool(changes, |tool| tool.turn_ended(stale));
                let notice = match stop_reason {
                    StopReason::EndTurn => {
                        self.sign_in = None;
                        None
                    }
                    StopReason::Cancelled => Some((NoticeKind::Stopped, "Stopped".to_owned())),
                    StopReason::Interrupted => Some((
                        NoticeKind::Stopped,
                        "Interrupted: the daemon stopped during this turn".to_owned(),
                    )),
                    StopReason::MaxTokens => Some((
                        NoticeKind::Attention,
                        "Stopped at the token limit".to_owned(),
                    )),
                    StopReason::MaxTurnRequests => Some((
                        NoticeKind::Attention,
                        "Stopped at the request limit for one turn".to_owned(),
                    )),
                    StopReason::Refusal => {
                        Some((NoticeKind::Attention, "The agent declined".to_owned()))
                    }
                    StopReason::Error => {
                        self.error(error.unwrap_or_else(|| "The turn failed".into()), changes);
                        None
                    }
                };
                if let Some((kind, text)) = notice {
                    self.push(Entry::Notice { kind, text }, changes);
                }
            }
            // A question card, updated in place when it is answered or
            // dismissed. While it waits, the card is the state.
            SessionUpdate::Question(question) => match self.questions.get(&question.id) {
                Some(&ix) => {
                    self.entries[ix] = Entry::Question(question);
                    changes.update(ix);
                }
                None => {
                    self.questions.insert(question.id, self.entries.len());
                    self.push(Entry::Question(question), changes);
                }
            },
            SessionUpdate::Skeleton(s) => {
                let key = (s.id.clone(), s.revision);
                match self.skeleton_cards.get(&key) {
                    Some(&ix) => {
                        self.entries[ix] = Entry::Skeleton(s);
                        changes.update(ix);
                    }
                    None => {
                        self.skeleton_cards.insert(key, self.entries.len());
                        self.push(Entry::Skeleton(s), changes);
                    }
                }
            }
            SessionUpdate::Walkthrough(w) => {
                changes.meta = true;
                self.walkthroughs.retain(|o| o.id != w.id);
                self.walkthroughs.push((*w).clone());
                match self.walkthrough_cards.get(&w.id) {
                    // Published again (#253): the card shows the latest and
                    // the chat says so, without a second card.
                    Some(&ix) => {
                        self.entries[ix] = Entry::Walkthrough(w.clone());
                        changes.update(ix);
                        self.push(Entry::WalkthroughUpdated(w), changes);
                    }
                    None => {
                        self.walkthrough_cards
                            .insert(w.id.clone(), self.entries.len());
                        self.push(Entry::Walkthrough(w), changes);
                    }
                }
            }
            SessionUpdate::Closed => {
                self.closed = true;
                self.running = false;
                changes.meta = true;
                self.each_tool(changes, ToolEntry::abandon);
                self.push(
                    Entry::Notice {
                        kind: NoticeKind::Closed,
                        text: "This chat was closed".into(),
                    },
                    changes,
                );
            }
            SessionUpdate::Reopened => {
                self.closed = false;
                changes.meta = true;
                self.push(
                    Entry::Notice {
                        kind: NoticeKind::Info,
                        text: "Reopened".into(),
                    },
                    changes,
                );
            }
            SessionUpdate::Ended { reason } => {
                self.running = false;
                changes.meta = true;
                self.each_tool(changes, ToolEntry::abandon);
                self.push(
                    Entry::Notice {
                        kind: NoticeKind::Error,
                        text: format!("The agent can't resume this chat: {reason}"),
                    },
                    changes,
                );
                self.ended = Some(reason);
            }
            SessionUpdate::StartedFrom(origin) => {
                changes.meta = true;
                let text = match &origin.title {
                    Some(title) => format!(
                        "Continues \u{201c}{title}\u{201d}: its transcript goes to the agent with your first message"
                    ),
                    None => "Continues an earlier chat: its transcript goes to the agent with your first message".into(),
                };
                self.push(
                    Entry::Notice {
                        kind: NoticeKind::Info,
                        text,
                    },
                    changes,
                );
                self.started_from = Some(origin);
            }
            SessionUpdate::Handoff(handoff) => {
                changes.meta = true;
                let (kind, text) = match handoff {
                    Handoff::Terminal { .. } => {
                        (NoticeKind::Info, "Continued in the terminal".into())
                    }
                    Handoff::Chat => (NoticeKind::Info, "Back in the chat".into()),
                    Handoff::NotImported { reason } => (
                        NoticeKind::Attention,
                        format!("The terminal's turns aren't shown here: {reason}"),
                    ),
                };
                self.push(Entry::Notice { kind, text }, changes);
            }
        }
    }

    /// The seq just before the prompt at entry `ix`: a fork from there
    /// leaves that prompt out.
    pub fn before_prompt(&self, ix: usize) -> Option<u64> {
        self.prompt_seqs.get(&ix).map(|seq| seq - 1)
    }

    /// The identity of the agent message at entry `ix`: the seq of its first
    /// chunk.
    pub fn message_seq(&self, ix: usize) -> Option<u64> {
        self.message_seqs.get(&ix).copied()
    }

    /// The entry of the agent message `seq`.
    pub fn message_index(&self, seq: u64) -> Option<usize> {
        self.message_seqs
            .iter()
            .find_map(|(ix, s)| (*s == seq).then_some(*ix))
    }

    /// Whether the agent message at `ix` is complete: something came after
    /// it, or the turn is over.
    pub fn message_done(&self, ix: usize) -> bool {
        ix + 1 < self.entries.len() || !self.running
    }

    /// The paths the tool calls of the turn that holds entry `ix` name
    /// (absolute, as the agent reports them).
    pub fn turn_paths(&self, ix: usize) -> Vec<String> {
        let start = self.entries[..ix]
            .iter()
            .rposition(|e| {
                matches!(
                    e,
                    Entry::User { .. }
                        | Entry::Command { .. }
                        | Entry::ChildNote(_)
                        | Entry::WalkthroughAsked
                        | Entry::TurnStart { .. }
                )
            })
            .unwrap_or(0);
        let mut paths: Vec<String> = Vec::new();
        for entry in &self.entries[start..ix] {
            if let Entry::Tool(tool) = entry {
                for tool in std::iter::once(&**tool).chain(&tool.children) {
                    for l in &tool.call.locations {
                        if !paths.contains(&l.path) {
                            paths.push(l.path.clone());
                        }
                    }
                }
            }
        }
        paths
    }

    /// The tool call `id` and the entry it shows in (its own, or the one
    /// of the call it ran under).
    fn tool_mut(&mut self, id: &ToolCallId) -> Option<(usize, &mut ToolEntry)> {
        if let Some(&ix) = self.tools.get(id) {
            let Entry::Tool(tool) = &mut self.entries[ix] else {
                return None;
            };
            return Some((ix, tool));
        }
        let &ix = self.child_tools.get(id)?;
        let Entry::Tool(group) = &mut self.entries[ix] else {
            return None;
        };
        Some((ix, group.child_mut(id)?))
    }

    /// Adds a new tool call: under the call it ran under when that one is
    /// in the transcript (a subagent's calls under the call that started
    /// it), else as an entry of its own.
    fn add_tool(&mut self, tool: ToolEntry, parent: Option<&ToolCallId>, changes: &mut Changes) {
        let group = parent.and_then(|p| {
            self.tools
                .get(p)
                .or_else(|| self.child_tools.get(p))
                .copied()
        });
        match group {
            Some(ix) => {
                if let Entry::Tool(group) = &mut self.entries[ix] {
                    self.child_tools.insert(tool.call.id.clone(), ix);
                    group.children.push(tool);
                    changes.update(ix);
                }
            }
            None => {
                self.tools.insert(tool.call.id.clone(), self.entries.len());
                self.push(Entry::Tool(Box::new(tool)), changes);
            }
        }
    }

    /// Runs `f` on every tool call entry; marks the entries it changed.
    fn each_tool(&mut self, changes: &mut Changes, mut f: impl FnMut(&mut ToolEntry) -> bool) {
        for (ix, entry) in self.entries.iter_mut().enumerate() {
            if let Entry::Tool(tool) = entry
                && f(tool)
            {
                changes.update(ix);
            }
        }
    }

    /// Whether a tool call shows as running, so its elapsed time ticks.
    pub fn has_live_tools(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e, Entry::Tool(t) if t.live() != Live::Done))
    }

    /// Whether the last prompt can be sent again: there is one, no turn
    /// runs, and the chat is open.
    pub fn can_retry(&self) -> bool {
        !self.running && !self.closed && self.ended.is_none() && !self.prompt_seqs.is_empty()
    }

    /// Record an error, once: the daemon reports a failed turn both as the
    /// turn's end and as the `error` state.
    pub fn error(&mut self, text: String, changes: &mut Changes) {
        if text.contains(SIGN_IN_REQUIRED) {
            self.sign_in = Some(text.clone());
            changes.meta = true;
        }
        let repeated = matches!(
            self.entries.last(),
            Some(Entry::Notice { kind: NoticeKind::Error, text: t }) if *t == text
        );
        if !repeated {
            self.push(
                Entry::Notice {
                    kind: NoticeKind::Error,
                    text,
                },
                changes,
            );
        }
    }

    fn push(&mut self, entry: Entry, changes: &mut Changes) {
        changes.append(self.entries.len());
        self.entries.push(entry);
    }

    /// The current mode's display name.
    /// The `model` config option, if the provider offers a choice of model.
    pub fn model_option(&self) -> Option<&SessionConfigOption> {
        self.config_options
            .iter()
            .find(|o| o.is(config_category::MODEL))
    }

    /// The model to show: the chosen one, else the one the provider's usage
    /// reports name.
    pub fn model_name(&self) -> Option<String> {
        self.model_option()
            .map(SessionConfigOption::value_name)
            .or_else(|| self.usage.as_ref().and_then(|u| u.model.clone()))
    }

    pub fn mode_name(&self) -> Option<&str> {
        let modes = self.modes.as_ref()?;
        modes
            .available_modes
            .iter()
            .find(|m| m.id == modes.current_mode_id)
            .map(|m| m.name.as_str())
            .or(Some(modes.current_mode_id.as_str()))
    }

    /// Whether a question the agent pinned to code waits for the user: its
    /// card is the state, so no notice repeats it.
    pub fn code_question_waits(&self) -> bool {
        self.entries.iter().any(|e| {
            matches!(e, Entry::Question(q) if q.waiting
                && q.status == coqo_protocol::methods::questions::QuestionStatus::Open)
        })
    }

    /// Whether a skeleton revision's card says it is under review.
    pub fn skeleton_under_review(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e, Entry::Skeleton(s) if s.state == SkeletonState::Proposed))
    }

    /// Permission requests still waiting for an answer, oldest first.
    pub fn pending_permissions(&self) -> impl Iterator<Item = &PermissionRequest> {
        self.entries.iter().filter_map(|e| match e {
            Entry::Permission {
                request,
                outcome: None,
                ..
            } => Some(&**request),
            _ => None,
        })
    }

    /// The entry of permission request `id`.
    pub fn permission_index(&self, id: PermissionRequestId) -> Option<usize> {
        self.permissions.get(&id).copied()
    }

    /// The tool call `id`, as reported so far.
    pub fn tool(&self, id: &ToolCallId) -> Option<&ToolEntry> {
        if let Some(&ix) = self.tools.get(id) {
            return match self.entries.get(ix)? {
                Entry::Tool(tool) => Some(tool),
                _ => None,
            };
        }
        match self.entries.get(*self.child_tools.get(id)?)? {
            Entry::Tool(group) => group.children.iter().find(|c| c.call.id == *id),
            _ => None,
        }
    }

    /// Files the agent changed or proposes to change, with `+`/`−` counts
    /// summed per file, in first-touched order. A subagent's edits count.
    /// Worked out again only after a tool call changed.
    pub fn changed_files(&self) -> &[(String, usize, usize)] {
        self.changed_files.get_or_init(|| {
            let mut files: Vec<(String, usize, usize)> = Vec::new();
            let mut at: HashMap<&str, usize> = HashMap::new();
            let tools = self.entries.iter().flat_map(|e| match e {
                Entry::Tool(tool) => std::iter::once(&**tool).chain(&tool.children).collect(),
                _ => Vec::new(),
            });
            for tool in tools {
                for diff in &tool.diffs {
                    match at.get(diff.path.as_str()) {
                        Some(&ix) => {
                            files[ix].1 += diff.added;
                            files[ix].2 += diff.removed;
                        }
                        None => {
                            at.insert(&diff.path, files.len());
                            files.push((diff.path.clone(), diff.added, diff.removed));
                        }
                    }
                }
            }
            files
        })
    }
}

/// A content block as Markdown text.
pub fn block_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text { text } => text.clone(),
        ContentBlock::Image { .. } => "*[image]*".into(),
        ContentBlock::ResourceLink { uri, name, .. } => format!("[{name}]({uri})"),
        ContentBlock::Resource { uri, text, .. } => format!("`{uri}`\n\n```\n{text}\n```\n"),
    }
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::agents::{
        PermissionOption, PermissionOptionKind, PlanEntryStatus, SessionMode, ToolCallStatus,
        ToolKind,
    };

    use super::*;

    fn text(t: &str) -> ContentBlock {
        ContentBlock::text(t)
    }

    fn tool(id: &str) -> ToolCall {
        ToolCall {
            id: ToolCallId(id.into()),
            title: "Write a.txt".into(),
            name: None,
            kind: ToolKind::Edit,
            status: ToolCallStatus::Pending,
            content: vec![ToolCallContent::Diff {
                path: "/w/a.txt".into(),
                old_text: Some("one\n".into()),
                new_text: "one\ntwo\n".into(),
            }],
            locations: vec![],
            raw_input: None,
            raw_output: None,
            ..Default::default()
        }
    }

    #[test]
    fn a_command_from_settings_is_a_compact_row_not_a_prompt() {
        let mut t = Transcript::default();
        t.apply_all([
            (
                1,
                SessionUpdate::UserMessage {
                    from: Some(coqo_protocol::methods::agents::PromptSource::Settings),
                    content: vec![text("/reconnect docs")],
                },
            ),
            (2, SessionUpdate::TurnStarted { turn: 1 }),
            (
                3,
                SessionUpdate::AgentMessageChunk {
                    content: text("Reconnected."),
                },
            ),
        ]);
        assert!(matches!(
            &t.entries[0],
            Entry::Command { text } if text == "/reconnect docs"
        ));
        assert!(matches!(&t.entries.last(), Some(Entry::Agent { text }) if text == "Reconnected."));
        assert!(
            !t.entries.iter().any(|e| matches!(e, Entry::User { .. })),
            "no user bubble"
        );
        assert!(t.prompt_seqs.is_empty(), "not a prompt to fork or retry");
    }

    #[test]
    fn notes_about_children_are_a_row_each_not_a_prompt() {
        let note = |id: &str, title: &str| ChildNote {
            session: coqo_protocol::methods::agents::SessionId(id.into()),
            title: title.into(),
            place: "coqo · split".into(),
            state: AgentState::Done,
            text: "is done.".into(),
        };
        let notes = vec![note("a", "Split"), note("b", "Docs")];
        let mut t = Transcript::default();
        t.apply_all([
            (
                1,
                SessionUpdate::UserMessage {
                    content: notes.iter().map(|n| text(&n.prompt())).collect(),
                    from: Some(PromptSource::Child {
                        notes: notes.clone(),
                    }),
                },
            ),
            (2, SessionUpdate::TurnStarted { turn: 1 }),
        ]);
        assert_eq!(
            t.entries[..2],
            [
                Entry::ChildNote(Box::new(notes[0].clone())),
                Entry::ChildNote(Box::new(notes[1].clone())),
            ]
        );
        assert!(
            !t.entries.iter().any(|e| matches!(e, Entry::User { .. })),
            "no user bubble"
        );
        assert!(t.prompt_seqs.is_empty(), "not a prompt to fork or retry");
    }

    #[test]
    fn a_walkthrough_reminder_is_a_row_not_a_prompt() {
        let mut t = Transcript::default();
        t.apply_all([
            (
                1,
                SessionUpdate::UserMessage {
                    content: vec![text("Coqo: walkthrough mode is Always…")],
                    from: Some(PromptSource::WalkthroughReminder),
                },
            ),
            (2, SessionUpdate::TurnStarted { turn: 1 }),
        ]);
        assert_eq!(t.entries[0], Entry::WalkthroughAsked);
        assert!(
            !t.entries.iter().any(|e| matches!(e, Entry::User { .. })),
            "no user bubble"
        );
        assert!(t.prompt_seqs.is_empty(), "not a prompt to fork or retry");
    }

    #[test]
    fn chunks_stream_into_one_message_and_repeats_are_skipped() {
        let mut t = Transcript::default();
        let c = t.apply_all([
            (
                1,
                SessionUpdate::UserMessage {
                    from: None,
                    content: vec![text("hi")],
                },
            ),
            (2, SessionUpdate::TurnStarted { turn: 1 }),
            (
                3,
                SessionUpdate::AgentThoughtChunk {
                    content: text("hmm"),
                },
            ),
            (
                4,
                SessionUpdate::AgentMessageChunk {
                    content: text("Hel"),
                },
            ),
        ]);
        assert_eq!(c.appended_from, Some(0));
        assert!(t.running);
        let c = t.apply_all([
            (
                4,
                SessionUpdate::AgentMessageChunk {
                    content: text("Hel"),
                },
            ),
            (
                5,
                SessionUpdate::AgentMessageChunk {
                    content: text("lo"),
                },
            ),
        ]);
        assert_eq!(c.updated, vec![3]);
        assert_eq!(c.appended_from, None);
        assert_eq!(
            t.entries[3],
            Entry::Agent {
                text: "Hello".into()
            }
        );
        assert_eq!(t.head, 5);
    }

    #[test]
    fn tool_calls_update_in_place_and_count_their_diffs() {
        let mut t = Transcript::default();
        t.apply_all([(1, SessionUpdate::ToolCall(tool("t1")))]);
        let c = t.apply_all([(
            2,
            SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                id: ToolCallId("t1".into()),
                status: Some(ToolCallStatus::Completed),
                ..ToolCallUpdate::default()
            }),
        )]);
        assert_eq!(c.updated, vec![0]);
        let Entry::Tool(entry) = &t.entries[0] else {
            panic!("{:?}", t.entries[0])
        };
        assert_eq!(entry.call.status, ToolCallStatus::Completed);
        assert_eq!(entry.counts(), (1, 0));
        assert_eq!(t.changed_files(), vec![("/w/a.txt".to_owned(), 1, 0)]);
    }

    /// #879: the changed files are worked out again only after a tool call
    /// changed, not for each streamed chunk of a message.
    #[test]
    fn changed_files_are_kept_until_a_tool_call_changes() {
        let mut t = Transcript::default();
        t.apply_all([(1, SessionUpdate::ToolCall(tool("t1")))]);
        let first = t.changed_files().as_ptr();
        t.apply_all([(
            2,
            SessionUpdate::AgentMessageChunk {
                content: text("Done."),
            },
        )]);
        assert!(std::ptr::eq(t.changed_files().as_ptr(), first), "kept");
        let mut second = tool("t2");
        second.content = vec![ToolCallContent::Diff {
            path: "/w/b.txt".into(),
            old_text: None,
            new_text: "x\ny\n".into(),
        }];
        t.apply_all([(3, SessionUpdate::ToolCall(second))]);
        assert_eq!(
            t.changed_files(),
            vec![("/w/a.txt".to_owned(), 1, 0), ("/w/b.txt".to_owned(), 2, 0)]
        );
        t.apply_all([(4, SessionUpdate::ToolCall(tool("t3")))]);
        assert_eq!(
            t.changed_files(),
            vec![("/w/a.txt".to_owned(), 2, 0), ("/w/b.txt".to_owned(), 2, 0)]
        );
    }

    #[test]
    fn permissions_plan_modes_and_errors() {
        let mut t = Transcript::default();
        t.apply_all([
            (
                1,
                SessionUpdate::Modes(SessionModes {
                    current_mode_id: "default".into(),
                    available_modes: vec![SessionMode {
                        id: "default".into(),
                        name: "Manual".into(),
                        description: None,
                    }],
                }),
            ),
            (
                2,
                SessionUpdate::Plan {
                    entries: vec![PlanEntry {
                        content: "Step".into(),
                        priority: Default::default(),
                        status: PlanEntryStatus::InProgress,
                    }],
                },
            ),
            (
                3,
                SessionUpdate::PermissionRequested(PermissionRequest {
                    id: PermissionRequestId(7),
                    title: "Write a.txt".into(),
                    tool_call: None,
                    options: vec![PermissionOption {
                        id: "allow".into(),
                        name: "Allow".into(),
                        kind: PermissionOptionKind::AllowOnce,
                    }],
                    suggested_rule: None,
                    questions: Vec::new(),
                    detail: None,
                }),
            ),
        ]);
        assert_eq!(t.mode_name(), Some("Manual"));
        assert_eq!(t.plan.len(), 1);
        assert_eq!(t.pending_permissions().count(), 1);
        t.apply_all([(
            4,
            SessionUpdate::PermissionResolved {
                request_id: PermissionRequestId(7),
                outcome: PermissionOutcome::Selected {
                    option_id: "allow".into(),
                },
                by_rule: None,
                remembered: None,
            },
        )]);
        assert_eq!(t.pending_permissions().count(), 0);

        let err = "provider failed: sign-in required: run claude".to_owned();
        t.apply_all([
            (
                5,
                SessionUpdate::TurnEnded {
                    turn: 1,
                    stop_reason: StopReason::Error,
                    error: Some(err.clone()),
                },
            ),
            (
                6,
                SessionUpdate::State {
                    state: AgentState::Error,
                    reason: Some(err.clone()),
                },
            ),
        ]);
        let errors = t
            .entries
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Entry::Notice {
                        kind: NoticeKind::Error,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(errors, 1, "{:?}", t.entries);
        assert_eq!(t.sign_in.as_deref(), Some(err.as_str()));
        assert_eq!(t.state, AgentState::Error);
    }

    #[test]
    fn a_question_is_one_card_updated_as_it_is_answered() {
        use coqo_protocol::methods::{
            agents::SessionId,
            questions::{QuestionAnswer, QuestionKind, QuestionStatus},
            workspace::WorkspaceId,
        };
        let asked = Question {
            id: QuestionId(4),
            workspace: WorkspaceId("w".into()),
            session: SessionId("s".into()),
            author: Default::default(),
            mod_name: None,
            kind: QuestionKind::Clarification,
            severity: None,
            body: "Which rounding mode?".into(),
            options: vec![],
            anchors: vec![],
            status: QuestionStatus::Open,
            answer: None,
            waiting: true,
            thread: vec![],
            created_at: 0,
            closed_at: None,
            origin: None,
            seq: 1,
            skeleton: None,
        };
        let answered = Question {
            status: QuestionStatus::Answered,
            answer: Some(QuestionAnswer {
                option: None,
                text: Some("HALF_EVEN".into()),
            }),
            waiting: false,
            seq: 2,
            ..asked.clone()
        };
        let mut t = Transcript::default();
        let c = t.apply_all([(1, SessionUpdate::Question(Box::new(asked)))]);
        assert_eq!(c.appended_from, Some(0));
        // While it waits the card is the state: no notice repeats it.
        let waits = |reason: &str| SessionUpdate::State {
            state: AgentState::NeedsInput,
            reason: Some(reason.into()),
        };
        t.apply_all([(2, waits("Waiting for your answer: Which rounding mode?"))]);
        assert_eq!(t.entries.len(), 1, "{:?}", t.entries);
        assert_eq!(t.state, AgentState::NeedsInput);
        let c = t.apply_all([(3, SessionUpdate::Question(Box::new(answered.clone())))]);
        assert_eq!((c.appended_from, c.updated), (None, vec![0]));
        assert_eq!(t.entries, vec![Entry::Question(Box::new(answered))]);
        // Once it is answered, a wait is someone else's and says so.
        t.apply_all([(4, waits("Waiting on the build"))]);
        assert!(matches!(
            t.entries.last(),
            Some(Entry::Notice {
                kind: NoticeKind::Attention,
                ..
            })
        ));
    }

    #[test]
    fn a_walkthrough_published_again_updates_its_card() {
        use coqo_protocol::methods::{
            agents::SessionId,
            walkthroughs::{ScopeKind, StorageMode},
            workspace::WorkspaceId,
        };
        let first = WalkthroughSummary {
            id: WalkthroughId("discount-0a1b2c3d".into()),
            workspace: WorkspaceId("w".into()),
            session: SessionId("s".into()),
            title: "Volume discount".into(),
            scope: ScopeKind::Worktree,
            steps: 2,
            understood: 0,
            questions: 0,
            start: None,
            storage: StorageMode::Local,
            coverage: None,
            created_at: 1,
            revision: 0,
            drift: None,
        };
        let again = WalkthroughSummary {
            steps: 3,
            revision: 1,
            created_at: 2,
            ..first.clone()
        };
        let mut t = Transcript::default();
        t.apply_all([(1, SessionUpdate::Walkthrough(Box::new(first)))]);
        let c = t.apply_all([(2, SessionUpdate::Walkthrough(Box::new(again.clone())))]);
        // One card, showing the latest, and a line saying it was updated.
        assert_eq!((c.appended_from, c.updated), (Some(1), vec![0]));
        assert_eq!(
            t.entries,
            vec![
                Entry::Walkthrough(Box::new(again.clone())),
                Entry::WalkthroughUpdated(Box::new(again.clone())),
            ]
        );
        assert_eq!(t.walkthroughs, vec![again]);
    }

    #[test]
    fn a_skeleton_revision_has_one_card_and_a_new_revision_another() {
        use coqo_protocol::methods::{
            agents::SessionId,
            skeletons::{SkeletonState, SkeletonSummary},
            workspace::WorkspaceId,
        };
        let r1 = SkeletonSummary {
            id: SkeletonId("refunds".into()),
            revision: 1,
            workspace: WorkspaceId("w".into()),
            session: SessionId("s".into()),
            title: "Refunds".into(),
            state: SkeletonState::Proposed,
            boxes: 2,
            steps: 1,
            feedback: 0,
            decisions: 1,
            answered: 0,
            verdict: None,
            created_at: 1,
            resolved_at: None,
        };
        let ended = SkeletonSummary {
            state: SkeletonState::Superseded,
            ..r1.clone()
        };
        let r2 = SkeletonSummary {
            revision: 2,
            created_at: 2,
            ..r1.clone()
        };
        let mut t = Transcript::default();
        t.apply_all([(1, SessionUpdate::Skeleton(Box::new(r1)))]);
        let c = t.apply_all([(2, SessionUpdate::Skeleton(Box::new(ended.clone())))]);
        assert_eq!((c.appended_from, c.updated), (None, vec![0]));
        let c = t.apply_all([(3, SessionUpdate::Skeleton(Box::new(r2.clone())))]);
        assert_eq!(c.appended_from, Some(1));
        assert_eq!(
            t.entries,
            vec![
                Entry::Skeleton(Box::new(ended)),
                Entry::Skeleton(Box::new(r2))
            ]
        );
    }

    /// The session waits on a skeleton's review, at each turn's end: the
    /// card says so, and no notice repeats it.
    #[test]
    fn a_skeleton_under_review_adds_no_waiting_notice() {
        use coqo_protocol::methods::{
            agents::SessionId,
            skeletons::{SkeletonState, SkeletonSummary},
            workspace::WorkspaceId,
        };
        let proposed = SkeletonSummary {
            id: SkeletonId("refunds".into()),
            revision: 1,
            workspace: WorkspaceId("w".into()),
            session: SessionId("s".into()),
            title: "Refunds".into(),
            state: SkeletonState::Proposed,
            boxes: 1,
            steps: 0,
            feedback: 0,
            decisions: 0,
            answered: 0,
            verdict: None,
            created_at: 1,
            resolved_at: None,
        };
        let waits = || SessionUpdate::State {
            state: AgentState::NeedsInput,
            reason: Some("Waiting for your review of the skeleton".into()),
        };
        let notices = |t: &Transcript| {
            t.entries
                .iter()
                .filter(|e| matches!(e, Entry::Notice { .. }))
                .count()
        };
        let mut t = Transcript::default();
        t.apply_all([
            (1, SessionUpdate::Skeleton(Box::new(proposed.clone()))),
            (2, waits()),
            (
                3,
                SessionUpdate::State {
                    state: AgentState::Done,
                    reason: None,
                },
            ),
            (4, waits()),
        ]);
        assert!(t.skeleton_under_review());
        assert_eq!(notices(&t), 0, "{:?}", t.entries);
        assert_eq!(t.state, AgentState::NeedsInput);

        // Once it is approved, a wait is someone else's and says so.
        let approved = SkeletonSummary {
            state: SkeletonState::Approved,
            ..proposed
        };
        t.apply_all([
            (5, SessionUpdate::Skeleton(Box::new(approved))),
            (6, waits()),
        ]);
        assert!(!t.skeleton_under_review());
        assert_eq!(notices(&t), 1);
    }

    use coqo_protocol::methods::agents::{ToolExit, ToolOutput, ToolOutputUpdate};

    /// A command's call as the daemon recorded it at `at`.
    fn command(id: &str, status: ToolCallStatus, at: i64) -> ToolCall {
        ToolCall {
            id: ToolCallId(id.into()),
            title: "cargo build".into(),
            kind: ToolKind::Execute,
            status,
            at: Some(at),
            ..Default::default()
        }
    }

    fn update(id: &str, at: i64) -> ToolCallUpdate {
        ToolCallUpdate {
            id: ToolCallId(id.into()),
            at: Some(at),
            ..Default::default()
        }
    }

    fn tool_at(t: &Transcript, ix: usize) -> &ToolEntry {
        match &t.entries[ix] {
            Entry::Tool(tool) => tool,
            other => panic!("not a tool call: {other:?}"),
        }
    }

    fn turn(t: &mut Transcript, seq: u64, stop_reason: StopReason) -> Changes {
        t.apply_all([(
            seq,
            SessionUpdate::TurnEnded {
                turn: 1,
                stop_reason,
                error: None,
            },
        )])
    }

    #[test]
    fn a_command_streams_its_output_and_records_when_it_ran() {
        let mut t = Transcript::default();
        let mut call = command("c1", ToolCallStatus::Pending, 1_000);
        call.output = Some(ToolOutput::default());
        t.apply_all([
            (1, SessionUpdate::TurnStarted { turn: 1 }),
            (2, SessionUpdate::ToolCall(call)),
        ]);
        assert_eq!(tool_at(&t, 1).live(), Live::Pending);
        assert!(t.has_live_tools());
        // Output before any status: it runs.
        let chunk = |text: &str| ToolOutputUpdate {
            text: text.into(),
            ..Default::default()
        };
        let c = t.apply_all([(
            3,
            SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                output: Some(chunk("Compiling\n")),
                ..update("c1", 4_000)
            }),
        )]);
        assert_eq!(c.updated, vec![1]);
        assert_eq!(tool_at(&t, 1).live(), Live::Running);
        t.apply_all([
            (
                4,
                SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                    status: Some(ToolCallStatus::InProgress),
                    output: Some(chunk("Finished\n")),
                    ..update("c1", 5_000)
                }),
            ),
            // The agent reports the call again: its output stays.
            (
                5,
                SessionUpdate::ToolCall(ToolCall {
                    output: Some(ToolOutput::default()),
                    ..command("c1", ToolCallStatus::InProgress, 6_000)
                }),
            ),
        ]);
        let tool = tool_at(&t, 1);
        assert_eq!(tool.live(), Live::Running);
        assert_eq!(tool.started_at, Some(1_000));
        assert_eq!(
            tool.call.output.as_ref().unwrap().text,
            "Compiling\nFinished\n"
        );
        t.apply_all([(
            6,
            SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                status: Some(ToolCallStatus::Completed),
                output: Some(ToolOutputUpdate {
                    exit: Some(ToolExit { code: Some(0) }),
                    ..Default::default()
                }),
                ..update("c1", 9_000)
            }),
        )]);
        let tool = tool_at(&t, 1);
        assert_eq!(tool.live(), Live::Done);
        assert_eq!((tool.started_at, tool.ended_at), (Some(1_000), Some(9_000)));
        assert!(!t.has_live_tools());
    }

    #[test]
    fn a_call_running_when_its_turn_ends_goes_on_in_the_background() {
        // A plain agent: the call stays `in_progress` past the turn.
        let mut t = Transcript::default();
        t.apply_all([
            (1, SessionUpdate::TurnStarted { turn: 1 }),
            (
                2,
                SessionUpdate::ToolCall(command("bg", ToolCallStatus::InProgress, 1)),
            ),
            (
                3,
                SessionUpdate::ToolCall(command("asked", ToolCallStatus::Pending, 1)),
            ),
        ]);
        let c = turn(&mut t, 4, StopReason::EndTurn);
        assert!(c.updated.contains(&1) && c.updated.contains(&2), "{c:?}");
        assert_eq!(tool_at(&t, 1).live(), Live::Background);
        // A call that never started doesn't.
        assert_eq!(tool_at(&t, 2).live(), Live::Done);
        t.apply_all([(
            5,
            SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                status: Some(ToolCallStatus::Completed),
                ..update("bg", 60_000)
            }),
        )]);
        assert_eq!(tool_at(&t, 1).live(), Live::Done);
        assert_eq!(tool_at(&t, 1).ended_at, Some(60_000));

        // A stopped turn gives its running calls up.
        let mut t = Transcript::default();
        t.apply_all([
            (1, SessionUpdate::TurnStarted { turn: 1 }),
            (
                2,
                SessionUpdate::ToolCall(command("c", ToolCallStatus::InProgress, 1)),
            ),
        ]);
        turn(&mut t, 3, StopReason::Cancelled);
        assert_eq!(tool_at(&t, 1).live(), Live::Done);
        assert!(tool_at(&t, 1).abandoned);
    }

    #[test]
    fn a_returned_call_whose_command_runs_on_is_a_background_job_until_it_exits() {
        // The Claude adapter's background command: the call completes, its
        // output has no exit yet.
        let mut t = Transcript::default();
        t.apply_all([
            (1, SessionUpdate::TurnStarted { turn: 1 }),
            (
                2,
                SessionUpdate::ToolCall(ToolCall {
                    output: Some(ToolOutput {
                        text: "Command running in background\n".into(),
                        exit: None,
                    }),
                    ..command("bg", ToolCallStatus::Completed, 1)
                }),
            ),
        ]);
        turn(&mut t, 3, StopReason::EndTurn);
        assert_eq!(tool_at(&t, 1).live(), Live::Background);
        assert!(t.has_live_tools());
        t.apply_all([(
            4,
            SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                output: Some(ToolOutputUpdate {
                    exit: Some(ToolExit { code: None }),
                    ..Default::default()
                }),
                ..update("bg", 90_000)
            }),
        )]);
        assert_eq!(tool_at(&t, 1).live(), Live::Done);
        assert_eq!(tool_at(&t, 1).ended_at, Some(90_000));

        // A closed chat follows none of them any more.
        let mut t = Transcript::default();
        t.apply_all([(
            1,
            SessionUpdate::ToolCall(ToolCall {
                output: Some(ToolOutput::default()),
                ..command("bg", ToolCallStatus::Completed, 1)
            }),
        )]);
        assert_eq!(tool_at(&t, 0).live(), Live::Background);
        t.apply_all([(2, SessionUpdate::Closed)]);
        assert_eq!(tool_at(&t, 0).live(), Live::Done);
    }

    #[test]
    fn a_call_reported_finished_again_gets_its_end_time() {
        let mut t = Transcript::default();
        t.apply_all([
            (1, SessionUpdate::TurnStarted { turn: 1 }),
            (
                2,
                SessionUpdate::ToolCall(command("c1", ToolCallStatus::Pending, 1_000)),
            ),
            (
                3,
                SessionUpdate::ToolCall(command("c1", ToolCallStatus::Completed, 4_000)),
            ),
        ]);
        let tool = tool_at(&t, 1);
        assert_eq!(tool.live(), Live::Done);
        assert_eq!((tool.started_at, tool.ended_at), (Some(1_000), Some(4_000)));
    }

    #[test]
    fn command_output_keeps_its_last_64_kib() {
        let mut t = Transcript::default();
        let mut call = command("c", ToolCallStatus::InProgress, 1);
        call.output = Some(ToolOutput {
            text: "é".repeat(40 * 1024),
            exit: None,
        });
        t.apply_all([(1, SessionUpdate::ToolCall(call))]);
        let text = &tool_at(&t, 0).call.output.as_ref().unwrap().text;
        assert!(text.len() <= OUTPUT_LIMIT && text.len() > OUTPUT_LIMIT - 2);
        assert!(text.chars().all(|c| c == 'é'));
    }

    #[test]
    fn a_subagents_calls_go_under_the_call_that_started_it() {
        let parent = |id: &str| Some(ToolCallId(id.into()));
        let mut t = Transcript::default();
        let task = ToolCall {
            id: ToolCallId("task".into()),
            title: "Find the TODOs".into(),
            kind: ToolKind::Think,
            status: ToolCallStatus::InProgress,
            at: Some(1),
            ..Default::default()
        };
        let mut edit = tool("edit");
        edit.parent = parent("task");
        t.apply_all([
            (1, SessionUpdate::TurnStarted { turn: 1 }),
            (2, SessionUpdate::ToolCall(task)),
            (3, SessionUpdate::ToolCall(edit)),
        ]);
        assert_eq!(t.entries.len(), 2, "{:?}", t.entries);
        // A call under the subagent's call, and one first seen in an update.
        let c = t.apply_all([
            (
                4,
                SessionUpdate::ToolCall(ToolCall {
                    parent: parent("edit"),
                    ..command("nested", ToolCallStatus::InProgress, 2)
                }),
            ),
            (
                5,
                SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                    parent: parent("task"),
                    title: Some("grep TODO".into()),
                    status: Some(ToolCallStatus::Completed),
                    ..update("grep", 3)
                }),
            ),
        ]);
        assert_eq!((c.appended_from, c.updated), (None, vec![1]));
        let group = tool_at(&t, 1);
        let ids: Vec<&str> = group
            .children
            .iter()
            .map(|c| c.call.id.0.as_str())
            .collect();
        assert_eq!(ids, ["edit", "nested", "grep"]);
        assert_eq!(
            t.tool(&ToolCallId("grep".into())).unwrap().call.title,
            "grep TODO"
        );
        // A subagent's edit is one of the session's changes.
        assert_eq!(t.changed_files(), vec![("/w/a.txt".to_owned(), 1, 0)]);

        // The call returns while its subagent still runs: in the background.
        let c = t.apply_all([(
            6,
            SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                status: Some(ToolCallStatus::Completed),
                ..update("task", 4)
            }),
        )]);
        assert_eq!(c.updated, vec![1]);
        assert_eq!(tool_at(&t, 1).live(), Live::Background);
        t.apply_all([(
            7,
            SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                status: Some(ToolCallStatus::Completed),
                ..update("nested", 5)
            }),
        )]);
        assert_eq!(tool_at(&t, 1).live(), Live::Done);

        // A parent the chat never saw: the call stands on its own.
        let c = t.apply_all([(
            8,
            SessionUpdate::ToolCall(ToolCall {
                parent: parent("unknown"),
                ..command("orphan", ToolCallStatus::Completed, 6)
            }),
        )]);
        assert_eq!(c.appended_from, Some(2));
    }
}
