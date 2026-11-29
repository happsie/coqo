// SPDX-License-Identifier: Apache-2.0

//! `prs/get`, `prs/files`, `prs/file`, `prs/threads` and
//! `prs/conversation`: one change request read from its code host for the
//! PR view (PLAN §7.8, issue #106, ADR 0039 "PR view").
//!
//! - **Which account.** A change request names its provider and host
//!   ([`ChangeRef::repo`](im::ChangeRef)); the route asks that account's
//!   [`GitHost`] in the daemon's registry (`DaemonContext::git_hosts`, kept
//!   in step with sign-ins). No account there is `CODE_HOST_SIGNED_OUT`.
//! - **Remote only.** Everything comes from the host, so a change request
//!   in a repository that is not cloned opens too. Nothing here touches a
//!   clone: no worktree, no fetch, no branch switch (#108 does those).
//! - **Lazy.** `prs/files` lists the files without contents; `prs/file`
//!   reads one file at one side, only when the PR view shows it. The host's
//!   answers are cached by `coqo-githost` (ETags on REST: a `304` costs no
//!   quota), and merge bases are memoised there.
//! - **The commits read.** `prs/get` remembers the change request's head
//!   commit and merge base; `prs/file` reads at those, so the files match
//!   the header the view shows. A `prs/file` before any `prs/get` fetches
//!   them first.
//! - **Errors** are mapped from [`GitHostError`] to protocol codes
//!   ([`error_object`]): signed out, token rejected, forbidden (a scope or
//!   SAML), rate limited (with its reset in `data`), not found, rejected,
//!   unreachable, unsupported.
//!
//! **Access:** every route takes the daemon token.

pub mod testing;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use coqo_githost::registry::HostRegistry;
use coqo_githost::{
    Account, AccountKind, ChangeRef, Check, CheckState, Cursor, DiffSide, FileStatus, GitHost,
    GitHostError, Page, ProviderKind, RepoRef, ReviewState, Reviewer, RunConclusion, RunStatus,
    ThreadSubject, TimelineEvent,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::prs::{
    self as pm, CheckOutcome, MAX_FILE_BYTES, MAX_PAGES, PrActor, PrCheck, PrChecks,
    PrConversation, PrDetails, PrEvent, PrFile, PrFileContent, PrFileParams, PrFileStatus, PrFiles,
    PrOverview, PrParams, PrReview, PrReviewState, PrSide, PrThread, PrThreadComment, PrThreads,
    PrTimelineItem, RateLimited,
};
use coqo_protocol::{Access, ErrorObject, Router};
use futures_util::future::BoxFuture;

// ---- errors ---------------------------------------------------------------------

/// The protocol error for a host's error.
pub fn error_object(e: &GitHostError) -> ErrorObject {
    match e {
        GitHostError::Auth { host, .. } => ErrorObject::new(
            codes::CODE_HOST_AUTH_FAILED,
            format!("{host} rejected the sign-in; sign in again from Settings → Code hosts"),
        ),
        GitHostError::Forbidden { message } => {
            ErrorObject::new(codes::CODE_HOST_FORBIDDEN, message.clone())
        }
        GitHostError::NotFound { what } => ErrorObject::new(
            codes::CHANGE_REQUEST_NOT_FOUND,
            format!("not found: {what}"),
        ),
        GitHostError::RateLimited { reset_at, .. } => {
            ErrorObject::new(codes::CODE_HOST_RATE_LIMITED, e.to_string()).with_data(RateLimited {
                reset_at: *reset_at,
            })
        }
        GitHostError::Rejected { .. } | GitHostError::TooLarge { .. } => {
            ErrorObject::new(codes::CODE_HOST_REJECTED, e.to_string())
        }
        GitHostError::Server { .. }
        | GitHostError::Network { .. }
        | GitHostError::Protocol { .. } => {
            ErrorObject::new(codes::CODE_HOST_UNREACHABLE, e.to_string())
        }
        GitHostError::Unsupported { .. } => ErrorObject::new(codes::UNSUPPORTED, e.to_string()),
    }
}

fn host_error(e: GitHostError) -> ErrorObject {
    error_object(&e)
}

// ---- ids ------------------------------------------------------------------------

fn githost_repo(r: &im::RepoRef) -> Result<RepoRef, ErrorObject> {
    let kind = ProviderKind::parse(&r.provider).ok_or_else(|| {
        ErrorObject::new(
            codes::UNSUPPORTED,
            format!("Coqo cannot read change requests on {} yet", r.provider),
        )
    })?;
    // Host names are case-insensitive; the registry and the hosts use
    // lowercase.
    Ok(RepoRef::new(
        kind,
        r.host.to_ascii_lowercase(),
        &r.owner,
        &r.name,
    ))
}

fn githost_change(c: &im::ChangeRef) -> Result<ChangeRef, ErrorObject> {
    Ok(ChangeRef::new(githost_repo(&c.repo)?, c.number))
}

fn protocol_repo(r: &RepoRef) -> im::RepoRef {
    im::RepoRef {
        provider: r.provider.as_str().to_owned(),
        host: r.host.clone(),
        owner: r.owner.clone(),
        name: r.name.clone(),
    }
}

/// `provider:host/owner/name#number`.
fn key(c: &ChangeRef) -> String {
    format!(
        "{}:{}/{}/{}#{}",
        c.repo.provider.as_str(),
        c.repo.host.to_ascii_lowercase(),
        c.repo.owner,
        c.repo.name,
        c.number
    )
}

// ---- conversions ------------------------------------------------------------------

fn actor(a: &Account) -> PrActor {
    PrActor {
        login: a.login.clone(),
        bot: a.kind == AccountKind::Bot,
    }
}

fn reviewer(r: &Reviewer) -> im::ReviewRequest {
    match r {
        Reviewer::User { login } => im::ReviewRequest::User {
            login: login.clone(),
        },
        Reviewer::Team { org, slug } => im::ReviewRequest::Team {
            org: org.clone(),
            slug: slug.clone(),
        },
    }
}

fn review_state(s: ReviewState) -> PrReviewState {
    match s {
        ReviewState::Pending => PrReviewState::Pending,
        ReviewState::Commented => PrReviewState::Commented,
        ReviewState::Approved => PrReviewState::Approved,
        ReviewState::ChangesRequested => PrReviewState::ChangesRequested,
        ReviewState::Dismissed => PrReviewState::Dismissed,
    }
}

fn checks_state(s: Option<CheckState>) -> im::ChecksState {
    match s {
        None => im::ChecksState::None,
        Some(CheckState::Success) => im::ChecksState::Passing,
        Some(CheckState::Failure | CheckState::Error) => im::ChecksState::Failing,
        Some(CheckState::Pending | CheckState::Expected) => im::ChecksState::Pending,
    }
}

fn check(c: &Check) -> PrCheck {
    match c {
        Check::Run {
            name,
            suite,
            status,
            conclusion,
            required,
            url,
            ..
        } => PrCheck {
            name: name.clone(),
            suite: suite.clone(),
            outcome: match (status, conclusion) {
                (RunStatus::Completed, Some(c)) => match c {
                    RunConclusion::Success => CheckOutcome::Passed,
                    RunConclusion::Neutral | RunConclusion::Skipped | RunConclusion::Stale => {
                        CheckOutcome::Skipped
                    }
                    RunConclusion::Failure
                    | RunConclusion::Cancelled
                    | RunConclusion::TimedOut
                    | RunConclusion::ActionRequired
                    | RunConclusion::StartupFailure => CheckOutcome::Failed,
                },
                (RunStatus::Completed, None) => CheckOutcome::Skipped,
                _ => CheckOutcome::Pending,
            },
            required: *required,
            url: url.clone(),
        },
        Check::Status {
            context,
            state,
            required,
            url,
            ..
        } => PrCheck {
            name: context.clone(),
            suite: None,
            outcome: match state {
                CheckState::Success => CheckOutcome::Passed,
                CheckState::Failure | CheckState::Error => CheckOutcome::Failed,
                CheckState::Pending | CheckState::Expected => CheckOutcome::Pending,
            },
            required: *required,
            url: url.clone(),
        },
    }
}

fn side(s: DiffSide) -> pm::PrDiffSide {
    match s {
        DiffSide::Left => pm::PrDiffSide::Left,
        DiffSide::Right => pm::PrDiffSide::Right,
    }
}

fn file_status(s: FileStatus) -> PrFileStatus {
    match s {
        FileStatus::Added => PrFileStatus::Added,
        FileStatus::Removed => PrFileStatus::Removed,
        FileStatus::Renamed => PrFileStatus::Renamed,
        FileStatus::Copied => PrFileStatus::Copied,
        FileStatus::Modified | FileStatus::Changed | FileStatus::Unchanged => {
            PrFileStatus::Modified
        }
    }
}

/// Bytes as the PR view shows them: text, or why not.
pub fn content(bytes: Option<Vec<u8>>) -> PrFileContent {
    let Some(bytes) = bytes else {
        return PrFileContent::Missing;
    };
    if bytes.len() > MAX_FILE_BYTES {
        return PrFileContent::TooLarge {
            size_bytes: bytes.len() as u64,
        };
    }
    if bytes.contains(&0) {
        return PrFileContent::Binary;
    }
    match String::from_utf8(bytes) {
        Ok(text) => PrFileContent::Text { text },
        Err(_) => PrFileContent::Binary,
    }
}

/// Every page of a list, up to [`MAX_PAGES`]; whether the host had more.
async fn all_pages<'a, T>(
    mut page: impl FnMut(Option<Cursor>) -> BoxFuture<'a, coqo_githost::Result<Page<T>>>,
) -> coqo_githost::Result<(Vec<T>, bool)> {
    let mut items = Vec::new();
    let mut after = None;
    for _ in 0..MAX_PAGES {
        let p = page(after.take()).await?;
        items.extend(p.items);
        match p.next {
            Some(next) => after = Some(next),
            None => return Ok((items, false)),
        }
    }
    Ok((items, true))
}

// ---- the service ------------------------------------------------------------------

/// The commits a change request's files are read at, from its last
/// `prs/get`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Revs {
    head_sha: String,
    merge_base: String,
}

/// The PR view's routes, over the daemon's code-host registry.
#[derive(Debug)]
pub struct PrService {
    hosts: Arc<HostRegistry>,
    revs: Mutex<HashMap<String, Revs>>,
}

impl PrService {
    /// Over `hosts`: one [`GitHost`] per signed-in `(provider, host)`.
    pub fn new(hosts: Arc<HostRegistry>) -> Arc<Self> {
        Arc::new(Self {
            hosts,
            revs: Mutex::new(HashMap::new()),
        })
    }

    /// The change request's id on the host, and its account's host.
    fn host(&self, id: &im::ChangeRef) -> Result<(ChangeRef, Arc<dyn GitHost>), ErrorObject> {
        let change = githost_change(id)?;
        let host = self.hosts.for_repo(&change.repo).ok_or_else(|| {
            ErrorObject::new(
                codes::CODE_HOST_SIGNED_OUT,
                format!(
                    "not signed in to {}; sign in from Settings → Code hosts",
                    id.repo.host
                ),
            )
        })?;
        Ok((change, host))
    }

    fn remember(&self, change: &ChangeRef, revs: Revs) {
        self.revs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key(change), revs);
    }

    fn remembered(&self, change: &ChangeRef) -> Option<Revs> {
        self.revs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key(change))
            .cloned()
    }

    /// The details and merge base of `change`, remembered for `prs/file`.
    async fn details(
        &self,
        change: &ChangeRef,
        host: &dyn GitHost,
    ) -> Result<(coqo_githost::ChangeDetails, String), ErrorObject> {
        let d = host.change(change).await.map_err(host_error)?;
        let merge_base = host
            .merge_base(&change.repo, &d.base_sha, &d.summary.head_sha)
            .await
            .map_err(host_error)?;
        self.remember(
            change,
            Revs {
                head_sha: d.summary.head_sha.clone(),
                merge_base: merge_base.clone(),
            },
        );
        Ok((d, merge_base))
    }

    /// The change request's head commit and merge base now, from its host
    /// (one details request; the merge base is memoised), remembered for
    /// `prs/file` (#109).
    pub async fn revisions(&self, id: &im::ChangeRef) -> Result<(String, String), ErrorObject> {
        let (change, host) = self.host(id)?;
        let (d, merge_base) = self.details(&change, host.as_ref()).await?;
        Ok((d.summary.head_sha, merge_base))
    }

    /// `prs/get`.
    pub async fn get(&self, p: &PrParams) -> Result<PrOverview, ErrorObject> {
        let (change, host) = self.host(&p.id)?;
        let caps = host.capabilities();
        let (d, merge_base) = self.details(&change, host.as_ref()).await?;
        let checks = async {
            if !caps.checks {
                return Ok(None);
            }
            let c = host.checks(&change, None).await?;
            Ok::<_, GitHostError>(Some(PrChecks {
                state: checks_state(c.state),
                checks: c.checks.items.iter().map(check).collect(),
                truncated: c.checks.has_more(),
            }))
        };
        let reviews = all_pages(|after| {
            let (host, change) = (Arc::clone(&host), change.clone());
            Box::pin(async move { host.reviews(&change, after.as_ref()).await })
        });
        let (checks, reviews) = futures_util::future::join(checks, reviews).await;
        let checks = checks.map_err(host_error)?;
        let (reviews, _) = reviews.map_err(host_error)?;
        let s = &d.summary;
        let details = PrDetails {
            id: p.id.clone(),
            url: s.url.clone(),
            title: s.title.clone(),
            body: d.body.clone(),
            state: match s.state {
                coqo_githost::ChangeState::Open => im::ChangeState::Open,
                coqo_githost::ChangeState::Closed => im::ChangeState::Closed,
                coqo_githost::ChangeState::Merged => im::ChangeState::Merged,
            },
            draft: s.draft,
            author: s.author.as_ref().map(actor),
            created_at: s.created_at,
            updated_at: s.updated_at,
            additions: s.additions,
            deletions: s.deletions,
            changed_files: s.changed_files,
            base_ref: d.base_ref.clone(),
            head_ref: d.head_ref.clone(),
            base_sha: d.base_sha.clone(),
            head_sha: s.head_sha.clone(),
            merge_base,
            head_repo: d.head_repo.as_ref().map(protocol_repo),
            review_decision: s.review_decision.map(|r| match r {
                coqo_githost::ReviewDecision::Approved => im::ReviewDecision::Approved,
                coqo_githost::ReviewDecision::ChangesRequested => {
                    im::ReviewDecision::ChangesRequested
                }
                coqo_githost::ReviewDecision::ReviewRequired => im::ReviewDecision::ReviewRequired,
            }),
            review_requests: s.review_requests.iter().map(reviewer).collect(),
            labels: d
                .labels
                .iter()
                .map(|l| pm::PrLabel {
                    name: l.name.clone(),
                    color: l.color.clone(),
                })
                .collect(),
            assignees: d.assignees.iter().map(|a| a.login.clone()).collect(),
            mergeable: match d.mergeable {
                coqo_githost::Mergeable::Mergeable => pm::Mergeable::Mergeable,
                coqo_githost::Mergeable::Conflicting => pm::Mergeable::Conflicting,
                coqo_githost::Mergeable::Unknown => pm::Mergeable::Unknown,
            },
            merged_at: d.merged_at,
            closed_at: d.closed_at,
            clone_urls: im::CloneUrls {
                https: s.clone_urls.https.clone(),
                ssh: s.clone_urls.ssh.clone(),
            },
        };
        Ok(PrOverview {
            details,
            checks,
            reviews: reviews
                .iter()
                .filter(|r| r.state != ReviewState::Pending)
                .map(|r| PrReview {
                    id: r.id.0.clone(),
                    author: r.author.as_ref().map(actor),
                    state: review_state(r.state),
                    body: r.body.clone(),
                    submitted_at: r.submitted_at,
                    url: r.url.clone(),
                })
                .collect(),
            capabilities: crate::inbox::capabilities(caps),
            viewer: None,
        })
    }

    /// `prs/files`.
    pub async fn files(&self, p: &PrParams) -> Result<PrFiles, ErrorObject> {
        let (change, host) = self.host(&p.id)?;
        // GitHub lists at most 3000 files, 100 a page: up to 30 requests,
        // free on reopen (ETags).
        let mut files = Vec::new();
        let mut after: Option<Cursor> = None;
        loop {
            let page = host
                .files(&change, after.as_ref())
                .await
                .map_err(host_error)?;
            files.extend(page.items.into_iter().map(|f| PrFile {
                binary: f.patch.is_none() && f.additions == 0 && f.deletions == 0,
                path: f.path,
                previous_path: f.previous_path,
                status: file_status(f.status),
                additions: f.additions,
                deletions: f.deletions,
            }));
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        let truncated = files.len() >= 3000;
        Ok(PrFiles { files, truncated })
    }

    /// `prs/file`.
    pub async fn file(&self, p: &PrFileParams) -> Result<PrFileContent, ErrorObject> {
        let (change, host) = self.host(&p.id)?;
        let revs = match self.remembered(&change) {
            Some(revs) => revs,
            None => {
                self.details(&change, host.as_ref()).await?;
                self.remembered(&change).ok_or_else(|| {
                    ErrorObject::new(codes::CHANGE_REQUEST_NOT_FOUND, "no commits to read")
                })?
            }
        };
        let sha = match p.side {
            PrSide::Base => &revs.merge_base,
            // The head commit is readable in the target repository, also
            // from a fork (GitHub keeps it under `refs/pull/<n>/head`).
            PrSide::Head => &revs.head_sha,
        };
        let bytes = host
            .file_at(&change.repo, &p.path, sha)
            .await
            .map_err(host_error)?;
        Ok(content(bytes))
    }

    /// `prs/threads`.
    pub async fn threads(&self, p: &PrParams) -> Result<PrThreads, ErrorObject> {
        let (change, host) = self.host(&p.id)?;
        let (threads, truncated) = all_pages(|after| {
            let (host, change) = (Arc::clone(&host), change.clone());
            Box::pin(async move { host.threads(&change, after.as_ref()).await })
        })
        .await
        .map_err(host_error)?;
        Ok(PrThreads {
            threads: threads
                .into_iter()
                .map(|t| PrThread {
                    id: t.id.0,
                    path: t.path,
                    on_file: t.subject == ThreadSubject::File,
                    side: side(t.side),
                    line: t.line,
                    start_line: t.start_line,
                    start_side: t.start_side.map(side),
                    original_line: t.original_line,
                    original_start_line: t.original_start_line,
                    outdated: t.outdated,
                    resolved: t.resolved,
                    resolved_by: t.resolved_by.map(|a| a.login),
                    can_reply: t.can_reply,
                    can_resolve: t.can_resolve || t.can_unresolve,
                    comments: t
                        .comments
                        .into_iter()
                        .map(|c| PrThreadComment {
                            id: c.id.0,
                            author: c.author.as_ref().map(actor),
                            body: c.body,
                            created_at: c.created_at,
                            edited_at: c.edited_at,
                            url: c.url,
                            pending: c.state == coqo_githost::CommentState::Pending,
                            diff_hunk: c.diff_hunk,
                        })
                        .collect(),
                    comments_truncated: t.comments_truncated,
                })
                .collect(),
            truncated,
        })
    }

    /// `prs/conversation`.
    pub async fn conversation(&self, p: &PrParams) -> Result<PrConversation, ErrorObject> {
        let (change, host) = self.host(&p.id)?;
        let (items, truncated) = all_pages(|after| {
            let (host, change) = (Arc::clone(&host), change.clone());
            Box::pin(async move { host.conversation(&change, after.as_ref()).await })
        })
        .await
        .map_err(host_error)?;
        Ok(PrConversation {
            items: items
                .into_iter()
                .map(|i| PrTimelineItem {
                    id: i.id,
                    actor: i.actor.as_ref().map(actor),
                    at: i.at,
                    event: match i.event {
                        TimelineEvent::Comment(c) => PrEvent::Comment {
                            id: c.id.0,
                            body: c.body,
                            edited_at: c.edited_at,
                            url: c.url,
                        },
                        TimelineEvent::Reviewed { state, body, .. } => PrEvent::Reviewed {
                            state: review_state(state),
                            body,
                        },
                        TimelineEvent::Committed { sha, headline } => {
                            PrEvent::Committed { sha, headline }
                        }
                        TimelineEvent::ForcePushed { .. } => PrEvent::ForcePushed,
                        TimelineEvent::ReviewRequested { reviewer: r } => {
                            PrEvent::ReviewRequested {
                                reviewer: r.as_ref().map(reviewer),
                            }
                        }
                        TimelineEvent::ReadyForReview => PrEvent::ReadyForReview,
                        TimelineEvent::ConvertedToDraft => PrEvent::ConvertedToDraft,
                        TimelineEvent::Merged { .. } => PrEvent::Merged,
                        TimelineEvent::Closed => PrEvent::Closed,
                        TimelineEvent::Reopened => PrEvent::Reopened,
                    },
                })
                .collect(),
            truncated,
        })
    }
}

/// Register `prs/get`, `prs/files`, `prs/file`, `prs/threads` and
/// `prs/conversation` on `router`.
pub fn register(router: Router, svc: Arc<PrService>) -> Router {
    let (get, files, file, threads) = (
        Arc::clone(&svc),
        Arc::clone(&svc),
        Arc::clone(&svc),
        Arc::clone(&svc),
    );
    let conversation = svc;
    router
        .method_with::<pm::Get, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&get);
            async move { svc.get(&p).await }
        })
        .method_with::<pm::Files, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&files);
            async move { svc.files(&p).await }
        })
        .method_with::<pm::File, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&file);
            async move { svc.file(&p).await }
        })
        .method_with::<pm::Threads, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&threads);
            async move { svc.threads(&p).await }
        })
        .method_with::<pm::Conversation, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&conversation);
            async move { svc.conversation(&p).await }
        })
}
