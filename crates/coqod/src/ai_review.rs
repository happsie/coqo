// SPDX-License-Identifier: Apache-2.0

//! AI review drafts (PLAN §7.8, issue #110, ADR 0039 *AI review drafts*):
//! comments a review skill drafted, kept here until the user accepts,
//! edits or discards each one.
//!
//! - **Drafts stay in the daemon.** The agent proposes them with the
//!   `coqo-editor` tool `propose_review_comments` ([`AiReviewService::propose`],
//!   `prs/proposeDrafts`, the session's own token). They are stored in
//!   `ai_review_drafts` (global migration 22) per change request, with the
//!   head commit they were checked against. Proposing reads the change
//!   request from its host (its head, and its files with their patches)
//!   and writes nothing there: no review is started, no comment is added.
//! - **Anchors are checked against the change request's diff**
//!   ([`check`]): the file is one the change request changes, the side
//!   exists for it (no base lines for an added file, no head lines for a
//!   removed one), and the lines lie in one hunk of the host's patch for
//!   that side, which is where a host takes review comments. A file the
//!   host shows no patch for takes comments on the whole file only. A
//!   suggested change needs lines of the head and a host with suggestions.
//!   What fails is returned with why, so the agent can correct it.
//! - **Which change request.** The session's workspace is a change
//!   request's local worktree ([`PrIndex::change_of`]), or the session was
//!   named for one with `prs/reviewSession`, which also gives the review
//!   skill's name the drafts show.
//! - **Accepting** ([`AiReviewService::accept`], "Add to my review", with the
//!   user's edit or without) goes through `prs/createThread`'s path
//!   ([`ThreadService::create_host_thread`]): one thread in the user's
//!   **pending** review on the host. Only `prs/submitReview` posts it. A
//!   draft made for an older head is refused, as is accepting one twice.
//! - **Outdated.** `prs/drafts` compares each draft's head with the change
//!   request's head now; a push since flags it.
//!
//! **Access:** `prs/proposeDrafts` takes a session token for its own
//! workspace and session; the other routes the daemon token.

#[cfg(test)]
mod tests;

pub(crate) mod store;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use coqo_githost::{Capabilities, ChangedFile, FileStatus};
use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::ai_review::{
    self as arm, AcceptDraftParams, AcceptDraftResult, AiDraft, DraftChange, DraftChangeKind,
    DraftId, DraftInput, DraftParams, DraftState, DraftsResult, MAX_DRAFTS, MAX_DRAFTS_PER_CALL,
    MAX_TITLE, ProposeParams, ProposeResult, RejectedDraft, ReviewSessionParams,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox::ChangeRef;
use coqo_protocol::methods::prs::{CreateThreadParams, PrParams};
use coqo_protocol::methods::threads::{
    self as tm, MAX_COMMENT, MAX_THREAD_LINES, ThreadLines, ThreadSide,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog};
use coqo_storage::Timestamp;

use self::store::{NewDraft, Store, StoreError};
use crate::pr_view::PrService;
use crate::threads::ThreadService;
use crate::walkthroughs::PrIndex;

/// Live `prs/draftChanges` events kept for late subscribers.
const LOG: usize = 256;
/// Longest review skill name or path.
const MAX_SKILL: usize = 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn storage_error(e: &StoreError) -> ErrorObject {
    ErrorObject::new(codes::STORAGE_ERROR, format!("AI review drafts store: {e}"))
}

fn unknown(id: DraftId) -> ErrorObject {
    ErrorObject::new(
        codes::UNKNOWN_DRAFT,
        format!("no AI review draft {id}; it may have been discarded"),
    )
}

/// The key drafts are kept under: the change request's thread scope.
fn key(id: &ChangeRef) -> String {
    tm::change_scope(id).0
}

// ---- the check --------------------------------------------------------------------

/// A hunk's lines on each side, 1-based and inclusive (`None`: it has none
/// there).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hunk {
    pub old: Option<(u32, u32)>,
    pub new: Option<(u32, u32)>,
}

/// The hunks of a unified diff's patch, from their `@@ -a,b +c,d @@`
/// headers.
pub(crate) fn hunks(patch: &str) -> Vec<Hunk> {
    fn range(spec: &str) -> Option<(u32, u32)> {
        let (start, count) = match spec.split_once(',') {
            Some((s, c)) => (s.parse::<u32>().ok()?, c.parse::<u32>().ok()?),
            None => (spec.parse::<u32>().ok()?, 1),
        };
        (count > 0 && start > 0).then(|| (start, start + count - 1))
    }
    patch
        .lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("@@ ")?;
            let (spec, _) = rest.split_once(" @@")?;
            let mut parts = spec.split_whitespace();
            let old = parts.next()?.strip_prefix('-')?;
            let new = parts.next()?.strip_prefix('+')?;
            Some(Hunk {
                old: range(old),
                new: range(new),
            })
        })
        .collect()
}

fn side_name(s: ThreadSide) -> &'static str {
    match s {
        ThreadSide::Old => "old",
        ThreadSide::New => "new",
    }
}

fn lines_name(l: ThreadLines) -> String {
    if l.start == l.end {
        format!("line {}", l.end)
    } else {
        format!("lines {}–{}", l.start, l.end)
    }
}

/// Check the agent's finding `d` against the change request's `files` and
/// what its host can do. What it keeps, or why not, for the agent.
pub(crate) fn check(
    d: &DraftInput,
    files: &[ChangedFile],
    caps: &Capabilities,
) -> Result<NewDraft, String> {
    let path = d.path.trim().trim_start_matches("./").to_owned();
    if path.is_empty() {
        return Err("`path` is empty".into());
    }
    let title = d.title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err("`title` is empty: say the finding in a few words".into());
    }
    if title.len() > MAX_TITLE {
        return Err(format!(
            "`title` is longer than {MAX_TITLE} bytes: say the finding in a few words, the rest goes in `body`"
        ));
    }
    let body = d.body.trim().to_owned();
    if body.is_empty() {
        return Err("`body` is empty: say what is wrong and why".into());
    }
    let suggestion = d.suggestion.clone();
    let size = title.len() + body.len() + suggestion.as_ref().map_or(0, String::len);
    if size > MAX_COMMENT - 64 {
        return Err(format!("the comment is longer than {MAX_COMMENT} bytes"));
    }
    let file = files
        .iter()
        .find(|f| match d.side {
            ThreadSide::New => f.path == path,
            ThreadSide::Old => f.previous_path.as_deref().unwrap_or(&f.path) == path,
        })
        .ok_or_else(|| {
            let other = files.iter().any(|f| {
                f.path == path || f.previous_path.as_deref() == Some(path.as_str())
            });
            if other {
                format!(
                    "`{path}` is not on the {} side of this pull request's diff (a renamed file's base has its old path)",
                    side_name(d.side)
                )
            } else {
                format!("`{path}` is not one of the files this pull request changes")
            }
        })?;
    match (d.side, file.status) {
        (ThreadSide::New, FileStatus::Removed) => {
            return Err(format!(
                "`{path}` is removed by this pull request: comment on its base lines (side `old`)"
            ));
        }
        (ThreadSide::Old, FileStatus::Added) => {
            return Err(format!(
                "`{path}` is added by this pull request: it has no base lines (side `new`)"
            ));
        }
        _ => {}
    }
    match d.lines {
        None if !caps.file_threads => {
            return Err("this code host takes no comments on a whole file: give `lines`".into());
        }
        None => {}
        Some(l) => {
            if l.start == 0 || l.end < l.start {
                return Err("`lines` are 1-based, and `end` is at or after `start`".into());
            }
            if l.end - l.start >= MAX_THREAD_LINES {
                return Err(format!("comment on at most {MAX_THREAD_LINES} lines"));
            }
            if l.start < l.end && !caps.multi_line_threads {
                return Err(
                    "this code host takes comments on one line only: make `start` and `end` the same line"
                        .into(),
                );
            }
            let Some(patch) = file.patch.as_deref() else {
                return Err(format!(
                    "the code host shows no line diff for `{path}` (binary, or too large): comment on the whole file (omit `lines`)"
                ));
            };
            let ranges: Vec<(u32, u32)> = hunks(patch)
                .into_iter()
                .filter_map(|h| match d.side {
                    ThreadSide::Old => h.old,
                    ThreadSide::New => h.new,
                })
                .collect();
            if !ranges.iter().any(|(a, b)| *a <= l.start && l.end <= *b) {
                let shown: Vec<String> = ranges
                    .iter()
                    .map(|(a, b)| {
                        if a == b {
                            a.to_string()
                        } else {
                            format!("{a}–{b}")
                        }
                    })
                    .collect();
                return Err(format!(
                    "`{path}` {} ({}) is not in one hunk of this pull request's diff, where the host takes comments; its {} lines in the diff are {}",
                    lines_name(l),
                    side_name(d.side),
                    side_name(d.side),
                    if shown.is_empty() {
                        "none".to_owned()
                    } else {
                        shown.join(", ")
                    }
                ));
            }
        }
    }
    if suggestion.is_some() {
        if !caps.suggestions {
            return Err("this code host has no suggested changes: leave `suggestion` out".into());
        }
        if d.side != ThreadSide::New || d.lines.is_none() {
            return Err(
                "a `suggestion` replaces lines of the head: give `lines` on side `new`".into(),
            );
        }
    }
    Ok(NewDraft {
        path,
        side: d.side,
        lines: d.lines,
        title,
        body,
        suggestion,
        severity: d.severity,
    })
}

/// The same finding: a retried call does not draft it twice.
fn same(a: &AiDraft, b: &NewDraft, head: &str) -> bool {
    a.state == DraftState::Open
        && a.head_sha == head
        && a.path == b.path
        && a.side == b.side
        && a.lines == b.lines
        && a.title == b.title
}

// ---- the service ------------------------------------------------------------------

/// The daemon's AI review drafts. See the module docs.
pub struct AiReviewService {
    store: Mutex<Store>,
    prs: Arc<PrService>,
    threads: Arc<ThreadService>,
    index: Arc<dyn PrIndex>,
    /// Which change request each review session reviews, with which skill
    /// (`prs/reviewSession`). In memory: a session is started for a run.
    runs: Mutex<HashMap<SessionId, (ChangeRef, Option<String>)>>,
    /// Drafts being accepted, so two clicks make one thread.
    accepting: Mutex<HashSet<DraftId>>,
    log: Arc<SeqLog<DraftChange>>,
}

impl std::fmt::Debug for AiReviewService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiReviewService").finish_non_exhaustive()
    }
}

impl AiReviewService {
    /// The drafts in the global database at `db`, over the PR view's host
    /// reads, the change requests' threads (for accepting) and their local
    /// worktrees (which change request a session reviews).
    pub fn open(
        db: &Path,
        prs: Arc<PrService>,
        threads: Arc<ThreadService>,
        index: Arc<dyn PrIndex>,
    ) -> Result<Arc<Self>, StoreError> {
        Ok(Arc::new(Self {
            store: Mutex::new(Store::open(db)?),
            prs,
            threads,
            index,
            runs: Mutex::new(HashMap::new()),
            accepting: Mutex::new(HashSet::new()),
            log: Arc::new(SeqLog::new(LOG)),
        }))
    }

    fn emit(&self, kind: DraftChangeKind, draft: &AiDraft) {
        self.log.publish(DraftChange {
            kind,
            draft: draft.clone(),
        });
    }

    /// `prs/draftChanges`.
    pub fn changes(&self) -> Result<EventFeed<DraftChange>, ErrorObject> {
        self.log.subscribe(None)
    }

    /// `prs/reviewSession`.
    pub fn review_session(&self, p: ReviewSessionParams) -> Result<(), ErrorObject> {
        let skill = p
            .skill
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if skill.as_ref().is_some_and(|s| s.len() > MAX_SKILL) {
            return Err(ErrorObject::invalid_params(format!(
                "the review skill is longer than {MAX_SKILL} bytes"
            )));
        }
        lock(&self.runs).insert(p.session, (p.id, skill));
        Ok(())
    }

    /// The change request `session` in `workspace` drafts for, and its
    /// skill.
    fn reviewing(
        &self,
        workspace: &coqo_protocol::methods::workspace::WorkspaceId,
        session: &SessionId,
    ) -> Result<(ChangeRef, Option<String>), ErrorObject> {
        let run = lock(&self.runs).get(session).cloned();
        let worktree = self.index.change_of(workspace, Path::new(""));
        match (worktree, run) {
            (Some(change), Some((named, skill))) if named == change => Ok((change, skill)),
            (Some(change), _) => Ok((change, None)),
            (None, Some(run)) => Ok(run),
            (None, None) => Err(ErrorObject::new(
                codes::NOT_A_PR_WORKTREE,
                "this session is not in a pull request's local worktree, so there is no pull \
                 request to draft review comments for; Coqo's PR view starts review sessions \
                 there",
            )),
        }
    }

    /// `prs/proposeDrafts`. Reads the change request from its host; writes
    /// nothing there.
    pub async fn propose(&self, p: ProposeParams) -> Result<ProposeResult, ErrorObject> {
        let (change, skill) = self.reviewing(&p.workspace, &p.session)?;
        if p.drafts.is_empty() {
            return Err(ErrorObject::invalid_params("no drafts: give at least one"));
        }
        if p.drafts.len() > MAX_DRAFTS_PER_CALL {
            return Err(ErrorObject::invalid_params(format!(
                "at most {MAX_DRAFTS_PER_CALL} drafts a call; send the rest in another"
            )));
        }
        let (head, _) = self.prs.revisions(&change).await?;
        let files = self.prs.changed_files(&change).await?;
        let (_, host) = self.prs.host(&change)?;
        let caps = host.capabilities();
        let key = key(&change);
        let now = Timestamp::now().0;
        let mut added = Vec::new();
        let mut rejected = Vec::new();
        let store = lock(&self.store);
        let mut existing = store.list(&key).map_err(|e| storage_error(&e))?;
        for (index, input) in p.drafts.iter().enumerate() {
            let checked = match check(input, &files, &caps) {
                Ok(c) => c,
                Err(reason) => {
                    rejected.push(RejectedDraft { index, reason });
                    continue;
                }
            };
            if let Some(dup) = existing.iter().find(|d| same(d, &checked, &head)) {
                rejected.push(RejectedDraft {
                    index,
                    reason: format!("already drafted (draft {})", dup.id),
                });
                continue;
            }
            if existing
                .iter()
                .filter(|d| d.state == DraftState::Open)
                .count()
                >= MAX_DRAFTS
            {
                rejected.push(RejectedDraft {
                    index,
                    reason: format!(
                        "this pull request already has {MAX_DRAFTS} drafts waiting for the user"
                    ),
                });
                continue;
            }
            let draft = store
                .insert(
                    &key,
                    &change,
                    &head,
                    &checked,
                    skill.as_deref(),
                    &p.session,
                    now,
                )
                .map_err(|e| storage_error(&e))?;
            existing.push(draft.clone());
            added.push(draft);
        }
        drop(store);
        for d in &added {
            self.emit(DraftChangeKind::Added, d);
        }
        Ok(ProposeResult {
            change,
            head_sha: head,
            added,
            rejected,
        })
    }

    /// `prs/drafts`.
    pub async fn drafts(&self, p: PrParams) -> Result<DraftsResult, ErrorObject> {
        let (head, _) = self.prs.revisions(&p.id).await?;
        let mut drafts = lock(&self.store)
            .list(&key(&p.id))
            .map_err(|e| storage_error(&e))?;
        for d in &mut drafts {
            d.outdated = d.head_sha != head;
        }
        Ok(DraftsResult {
            drafts,
            head_sha: head,
        })
    }

    /// `prs/acceptDraft`: one thread in the user's pending review.
    pub async fn accept(&self, p: AcceptDraftParams) -> Result<AcceptDraftResult, ErrorObject> {
        if !lock(&self.accepting).insert(p.draft) {
            return Err(ErrorObject::new(
                codes::DRAFT_NOT_ACCEPTABLE,
                format!("draft {} is being added already", p.draft),
            ));
        }
        let result = self.accept_once(&p).await;
        lock(&self.accepting).remove(&p.draft);
        result
    }

    async fn accept_once(&self, p: &AcceptDraftParams) -> Result<AcceptDraftResult, ErrorObject> {
        let draft = lock(&self.store)
            .get(p.draft)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| unknown(p.draft))?;
        if draft.state == DraftState::Accepted {
            return Err(ErrorObject::new(
                codes::DRAFT_NOT_ACCEPTABLE,
                format!("draft {} is in your review already", draft.id),
            ));
        }
        let (head, _) = self.prs.revisions(&draft.change).await?;
        if head != draft.head_sha {
            return Err(ErrorObject::new(
                codes::DRAFT_NOT_ACCEPTABLE,
                "this draft was made for an older version of the pull request: the code it is \
                 about may have changed. Discard it, or run the review again",
            ));
        }
        let (body, suggestion) = match &p.edit {
            Some(edit) => (edit.body.clone(), edit.suggestion.clone()),
            None => (draft.comment_body(), draft.suggestion.clone()),
        };
        let thread = self
            .threads
            .create_host_thread(CreateThreadParams {
                id: draft.change.clone(),
                path: draft.path.clone(),
                side: draft.side,
                lines: draft.lines,
                body,
                suggestion,
            })
            .await?;
        let accepted = lock(&self.store)
            .accept(draft.id, thread.id)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| unknown(draft.id))?;
        self.emit(DraftChangeKind::Accepted, &accepted);
        Ok(AcceptDraftResult {
            thread,
            draft: accepted,
        })
    }

    /// `prs/discardDraft`.
    pub fn discard(&self, p: DraftParams) -> Result<(), ErrorObject> {
        let store = lock(&self.store);
        let draft = store
            .get(p.draft)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| unknown(p.draft))?;
        store.delete(p.draft).map_err(|e| storage_error(&e))?;
        drop(store);
        self.emit(DraftChangeKind::Discarded, &draft);
        Ok(())
    }
}

/// Register the AI review drafts' routes on `router`.
pub fn register(router: Router, svc: Arc<AiReviewService>) -> Router {
    let (propose, drafts, accept, discard, session) = (
        Arc::clone(&svc),
        Arc::clone(&svc),
        Arc::clone(&svc),
        Arc::clone(&svc),
        Arc::clone(&svc),
    );
    router
        .method_with::<arm::Propose, _, _>(
            Access::check(|scope, p: &ProposeParams| {
                scope.require_workspace(&p.workspace.0)?;
                scope.require_session(&p.session.0)
            }),
            move |_, p| {
                let svc = Arc::clone(&propose);
                async move { svc.propose(p).await }
            },
        )
        .method_with::<arm::Drafts, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&drafts);
            async move { svc.drafts(p).await }
        })
        .method_with::<arm::AcceptDraft, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&accept);
            async move { svc.accept(p).await }
        })
        .method_with::<arm::DiscardDraft, _, _>(Access::daemon(), move |_, p| {
            std::future::ready(discard.discard(p))
        })
        .method_with::<arm::ReviewSession, _, _>(Access::daemon(), move |_, p| {
            std::future::ready(session.review_session(p))
        })
        .topic_with::<arm::DraftChanges, _, _>(Access::daemon(), move |_, (), _| {
            std::future::ready(svc.changes())
        })
}
