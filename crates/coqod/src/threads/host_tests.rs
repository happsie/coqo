// SPDX-License-Identifier: Apache-2.0

//! A change request's threads end to end against a scripted host
//! (`pr_view::testing::MockHost`, no network): the import mapping (sides,
//! ranges, files, outdated), writes that touch only the user's pending
//! review, resolving, the remote ids across a restart, and the poller
//! keeping imported change requests in step.

use std::path::Path;
use std::sync::Arc;

use coqo_githost::registry::HostRegistry;
use coqo_githost::{
    CommentId as HostCommentId, CommentState, DiffSide as HostSide, GitHost, ProviderKind, RepoRef,
    ReviewThread, ThreadComment, ThreadId as HostThreadId, ThreadSubject, Verdict,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::prs::{
    self as pm, CreateThreadParams, PrParams, PrReviewState, PrThreads, PrVerdict,
    SubmitReviewParams,
};
use coqo_protocol::methods::threads::{
    self as tm, Author, Backend, CommentParams, EditCommentParams, ReplyParams, Thread,
    ThreadLines, ThreadParams, ThreadSide, ThreadStatus,
};
use coqo_protocol::{
    Client, ClientConfig, ErrorObject, Method, ProtocolError, Router, Server, ServerConfig,
};
use coqo_storage::DataDirs;

use super::{ThreadService, register};
use crate::git::GitService;
use crate::pr_view::testing::{Call, MockHost, details, user};
use crate::workspace::WorkspaceService;
use coqo_kernel::Registries;

const HOST: &str = "github.com";

fn repo() -> RepoRef {
    RepoRef::new(ProviderKind::Github, HOST, "acme", "checkout-service")
}

fn pr(number: u64) -> im::ChangeRef {
    im::ChangeRef {
        repo: im::RepoRef {
            provider: "github".into(),
            host: HOST.into(),
            owner: "acme".into(),
            name: "checkout-service".into(),
        },
        number,
    }
}

fn comment(id: &str, login: &str, body: &str, state: CommentState) -> ThreadComment {
    ThreadComment {
        id: HostCommentId(id.into()),
        author: Some(user(login)),
        body: body.into(),
        created_at: 1_795_900_000_000,
        edited_at: None,
        url: String::new(),
        review: None,
        state,
        commit_sha: Some("head0000".into()),
        original_commit_sha: Some("old0000".into()),
        diff_hunk: Some("@@ -5,3 +5,3 @@\n-a\n+b".into()),
        reply_to: None,
        provider_data: serde_json::Value::Null,
    }
}

fn thread(id: &str, side: HostSide, line: Option<u32>) -> ReviewThread {
    ReviewThread {
        id: HostThreadId(id.into()),
        path: "src/Checkout.java".into(),
        subject: ThreadSubject::Line,
        side,
        line,
        start_line: None,
        start_side: None,
        original_line: line,
        original_start_line: None,
        outdated: false,
        resolved: false,
        resolved_by: None,
        can_reply: true,
        can_resolve: true,
        can_unresolve: false,
        comments: vec![comment(
            &format!("{id}-c1"),
            "sara-l",
            "Log the discount?",
            CommentState::Submitted,
        )],
        comments_truncated: false,
        provider_data: serde_json::Value::Null,
    }
}

/// #482 with four threads: a line of the base, a range of the head, the
/// whole file, and an outdated one.
fn scripted() -> Arc<MockHost> {
    let mock = MockHost::new(HOST);
    {
        let mut s = mock.script();
        s.details.push(details(&repo(), 482, "Add volume discount"));
        let left = thread("T1", HostSide::Left, Some(3));
        let mut range = thread("T2", HostSide::Right, Some(7));
        range.start_line = Some(5);
        range.start_side = Some(HostSide::Right);
        range.comments.push(comment(
            "T2-c2",
            "me",
            "Agreed, and round it.",
            CommentState::Submitted,
        ));
        let mut file = thread("T3", HostSide::Right, None);
        file.subject = ThreadSubject::File;
        file.original_line = None;
        let mut outdated = thread("T4", HostSide::Right, None);
        outdated.outdated = true;
        outdated.original_line = Some(9);
        outdated.original_start_line = Some(8);
        outdated.resolved = true;
        outdated.resolved_by = Some(user("jonas-b"));
        s.threads.insert(482, vec![left, range, file, outdated]);
    }
    mock
}

struct Harness {
    svc: Arc<ThreadService>,
    client: Client,
}

async fn harness(data: &Path, host: &Arc<MockHost>) -> Harness {
    let workspaces = Arc::new(WorkspaceService::open(DataDirs::at(data)).unwrap());
    let mods = Registries::new();
    let git = GitService::new(Arc::clone(&workspaces), mods);
    let svc = ThreadService::open(&DataDirs::at(data).global_db(), workspaces, git, None).unwrap();
    let registry = Arc::new(HostRegistry::new());
    registry.insert(Arc::clone(host) as Arc<dyn GitHost>);
    svc.attach_hosts(registry);
    let router = register(Router::new(), Arc::clone(&svc));
    let server = Server::new(router, ServerConfig::new("coqod", "test"));
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let (client, _) = Client::connect(client_io, ClientConfig::new("test", "test"))
        .await
        .unwrap();
    Harness { svc, client }
}

impl Harness {
    async fn call<M: Method>(&self, params: M::Params) -> M::Result {
        self.client.request::<M>(params).await.unwrap()
    }

    async fn fail<M: Method>(&self, params: M::Params) -> ErrorObject
    where
        M::Result: std::fmt::Debug,
    {
        match self.client.request::<M>(params).await {
            Err(ProtocolError::Rpc(e)) => e,
            other => panic!("{} should fail, got {other:?}", M::NAME),
        }
    }

    async fn threads(&self) -> PrThreads {
        self.call::<pm::Threads>(PrParams { id: pr(482) }).await
    }
}

fn by_host_id<'a>(list: &'a PrThreads, id: &str) -> &'a Thread {
    list.threads
        .iter()
        .find(|t| t.host.as_ref().is_some_and(|h| h.id == id))
        .unwrap_or_else(|| panic!("no thread {id} in {list:#?}"))
}

#[tokio::test]
async fn imported_threads_map_sides_ranges_files_and_outdated() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let list = h.threads().await;
    assert_eq!(list.threads.len(), 4);
    let scope = tm::change_scope(&pr(482));
    for t in &list.threads {
        assert_eq!(t.backend, Backend::Host);
        assert_eq!(t.workspace, scope);
        assert_eq!(t.anchor.path, "src/Checkout.java");
        assert_eq!(t.host.as_ref().unwrap().change, pr(482));
    }

    let left = by_host_id(&list, "T1");
    assert_eq!(left.anchor.side, ThreadSide::Old, "LEFT is the base");
    assert_eq!(left.anchor.lines, Some(ThreadLines { start: 3, end: 3 }));
    assert!(!left.anchor.is_orphaned());
    assert_eq!(
        left.comments[0].author,
        Author::Host {
            provider: "github".into(),
            login: "sara-l".into()
        }
    );
    assert!(left.host.as_ref().unwrap().can_reply);

    let range = by_host_id(&list, "T2");
    assert_eq!(range.anchor.side, ThreadSide::New, "RIGHT is the head");
    assert_eq!(range.anchor.lines, Some(ThreadLines { start: 5, end: 7 }));
    assert_eq!(
        range.comments[1].author,
        Author::User,
        "the viewer's comments are the user's"
    );
    assert!(range.comments.iter().all(|c| !c.pending));

    let file = by_host_id(&list, "T3");
    assert_eq!(file.anchor.lines, None, "a thread on the whole file");
    assert!(file.anchor.resolution.is_none());

    let outdated = by_host_id(&list, "T4");
    let host = outdated.host.as_ref().unwrap();
    assert!(host.outdated);
    assert!(
        outdated.anchor.is_orphaned(),
        "outdated is an orphaned anchor"
    );
    assert_eq!(
        outdated.anchor.lines,
        Some(ThreadLines { start: 8, end: 9 }),
        "where it was written"
    );
    assert_eq!(outdated.status, ThreadStatus::Resolved);
    assert_eq!(host.resolved_by.as_deref(), Some("jonas-b"));
    assert!(host.diff_hunk.is_some());

    // Listing again changes nothing: same ids, no new seq.
    let again = h.threads().await;
    assert_eq!(again.seq, list.seq);
    assert_eq!(again.threads, list.threads);
    assert!(gh.calls().iter().all(|c| !c.is_visible_write()));
}

#[tokio::test]
async fn new_threads_replies_edits_and_deletions_stay_in_the_pending_review() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let list = h.threads().await;

    // A new thread on a range of the head starts the pending review.
    let started = h
        .call::<pm::CreateThread>(CreateThreadParams {
            id: pr(482),
            suggestion: None,
            path: "src/Checkout.java".into(),
            side: ThreadSide::New,
            lines: Some(ThreadLines { start: 10, end: 12 }),
            body: "Round with HALF_EVEN.".into(),
        })
        .await;
    assert_eq!(started.backend, Backend::Host);
    assert_eq!(
        started.anchor.lines,
        Some(ThreadLines { start: 10, end: 12 })
    );
    assert_eq!(started.comments.len(), 1);
    assert!(started.comments[0].pending);
    assert_eq!(started.comments[0].author, Author::User);
    let review = gh.script().pending.get(&482).cloned().unwrap().id.0;

    // A file comment, into the same review.
    let on_file = h
        .call::<pm::CreateThread>(CreateThreadParams {
            id: pr(482),
            suggestion: None,
            path: "pom.xml".into(),
            side: ThreadSide::New,
            lines: None,
            body: "Pin the version.".into(),
        })
        .await;
    assert_eq!(on_file.anchor.lines, None);

    // A reply to someone else's thread: pending, even when asked not to be.
    let left = by_host_id(&list, "T1");
    let replied = h
        .call::<tm::Reply>(ReplyParams {
            thread: left.id,
            body: "Yes, at info.".into(),
            pending: false,
        })
        .await;
    let reply = replied.comments.last().unwrap();
    assert!(reply.pending);
    assert_eq!(reply.author, Author::User);

    // Edit and delete the user's pending comments.
    let edited = h
        .call::<tm::EditComment>(EditCommentParams {
            comment: reply.id,
            body: "Yes, at debug.".into(),
        })
        .await;
    assert_eq!(edited.comments.last().unwrap().body, "Yes, at debug.");
    let gone = h
        .call::<tm::DeleteComment>(CommentParams {
            comment: on_file.comments[0].id,
        })
        .await;
    assert!(
        gone.thread.is_none(),
        "its only comment went, and the thread"
    );

    let calls = gh.calls();
    assert!(
        calls.iter().all(|c| !c.is_visible_write()),
        "only the pending review was touched: {calls:#?}"
    );
    assert_eq!(
        calls.iter().filter(|c| **c == Call::StartReview).count(),
        1,
        "one pending review, then reused"
    );
    let adds: Vec<_> = calls
        .iter()
        .filter_map(|c| match c {
            Call::AddThread { review: r, thread } => Some((r.clone(), thread.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(adds.len(), 2);
    assert!(adds.iter().all(|(r, _)| *r == review));
    let (_, ranged) = &adds[0];
    assert_eq!(
        (ranged.side, ranged.start_line, ranged.line, ranged.subject),
        (HostSide::Right, Some(10), Some(12), ThreadSubject::Line)
    );
    assert_eq!(adds[1].1.subject, ThreadSubject::File);
    assert!(calls.iter().any(|c| matches!(
        c,
        Call::Reply { review: Some(r), .. } if *r == review
    )));
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::EditReviewComment { pending: true, .. }))
    );
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::DeleteReviewComment { pending: true, .. }))
    );

    // The host has them as pending in the review, as Coqo does.
    let host_threads = gh.script().threads.get(&482).cloned().unwrap();
    let pending: Vec<_> = host_threads
        .iter()
        .flat_map(|t| &t.comments)
        .filter(|c| c.state == CommentState::Pending)
        .collect();
    assert_eq!(pending.len(), 2, "the range's comment and the reply");
    let after = h.threads().await;
    assert_eq!(after.threads.iter().flat_map(|t| t.pending()).count(), 2);
}

#[tokio::test]
async fn posted_comments_are_not_changed_from_coqo() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let list = h.threads().await;
    let range = by_host_id(&list, "T2");
    let mine = &range.comments[1];
    assert_eq!(mine.author, Author::User);
    let e = h
        .fail::<tm::EditComment>(EditCommentParams {
            comment: mine.id,
            body: "changed".into(),
        })
        .await;
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    let e = h
        .fail::<tm::DeleteComment>(CommentParams { comment: mine.id })
        .await;
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    let theirs = &range.comments[0];
    let e = h
        .fail::<tm::EditComment>(EditCommentParams {
            comment: theirs.id,
            body: "changed".into(),
        })
        .await;
    assert_eq!(e.code, codes::NOT_YOUR_COMMENT);
    assert!(
        gh.calls().iter().all(|c| !matches!(
            c,
            Call::EditReviewComment { .. } | Call::DeleteReviewComment { .. }
        )),
        "nothing reached the host"
    );
}

#[tokio::test]
async fn resolve_and_reopen_go_to_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let list = h.threads().await;
    let left = by_host_id(&list, "T1");
    let resolved = h.call::<tm::Resolve>(ThreadParams { id: left.id }).await;
    assert_eq!(resolved.status, ThreadStatus::Resolved);
    assert_eq!(
        resolved.host.as_ref().unwrap().resolved_by.as_deref(),
        Some("me")
    );
    let reopened = h.call::<tm::Reopen>(ThreadParams { id: left.id }).await;
    assert_eq!(reopened.status, ThreadStatus::Open);
    let calls: Vec<_> = gh
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::SetResolved { .. }))
        .collect();
    assert_eq!(
        calls,
        [
            Call::SetResolved {
                thread: "T1".into(),
                resolved: true
            },
            Call::SetResolved {
                thread: "T1".into(),
                resolved: false
            },
        ]
    );
    assert!(!gh.script().threads[&482][0].resolved);
}

#[tokio::test]
async fn remote_ids_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let (before, started) = {
        let h = harness(dir.path(), &gh).await;
        let before = h.threads().await;
        let started = h
            .call::<pm::CreateThread>(CreateThreadParams {
                id: pr(482),
                suggestion: None,
                path: "src/Checkout.java".into(),
                side: ThreadSide::Old,
                lines: Some(ThreadLines { start: 2, end: 2 }),
                body: "Why was this removed?".into(),
            })
            .await;
        (before, started)
    };

    // A new daemon over the same database.
    let h = harness(dir.path(), &gh).await;
    let after = h.threads().await;
    assert_eq!(after.threads.len(), before.threads.len() + 1);
    for t in &before.threads {
        let same = by_host_id(&after, &t.host.as_ref().unwrap().id);
        assert_eq!(same.id, t.id, "the same Coqo id");
        assert_eq!(
            same.comments.iter().map(|c| c.id).collect::<Vec<_>>(),
            t.comments.iter().map(|c| c.id).collect::<Vec<_>>()
        );
    }
    let mine = after.threads.iter().find(|t| t.id == started.id).unwrap();
    assert!(mine.comments[0].pending, "still in the pending review");

    // A reply after the restart finds the same pending review on the host.
    let starts_before = gh
        .calls()
        .iter()
        .filter(|c| **c == Call::StartReview)
        .count();
    let replied = h
        .call::<tm::Reply>(ReplyParams {
            thread: started.id,
            body: "Also the test.".into(),
            pending: true,
        })
        .await;
    assert!(replied.comments[1].pending);
    let calls = gh.calls();
    assert_eq!(
        calls.iter().filter(|c| **c == Call::StartReview).count(),
        starts_before,
        "no second review"
    );
    assert!(calls.contains(&Call::PendingReview));
    assert!(calls.iter().all(|c| !c.is_visible_write()));
}

#[tokio::test]
async fn changes_on_the_host_reach_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let list = h.threads().await;
    let t1 = by_host_id(&list, "T1").clone();
    {
        let mut s = gh.script();
        let threads = s.threads.get_mut(&482).unwrap();
        threads[0].comments[0].body = "Log the discount, please".into();
        threads[0].comments[0].edited_at = Some(1_795_900_100_000);
        threads[0].comments.push(comment(
            "T1-c2",
            "jonas-b",
            "Will do.",
            CommentState::Submitted,
        ));
        threads.retain(|t| t.id.0 != "T3");
    }
    let after = h.threads().await;
    assert!(after.seq > list.seq);
    assert_eq!(after.threads.len(), 3, "the file thread went");
    let same = by_host_id(&after, "T1");
    assert_eq!(same.id, t1.id);
    assert_eq!(same.comments[0].id, t1.comments[0].id);
    assert_eq!(same.comments[0].body, "Log the discount, please");
    assert_eq!(same.comments[0].edited_at, Some(1_795_900_100_000));
    assert_eq!(same.comments[1].body, "Will do.");
}

#[tokio::test]
async fn the_poller_keeps_imported_change_requests_in_step() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let threads_read = || gh.calls().iter().filter(|c| **c == Call::Threads).count();

    // Nothing imported: a poll reads nothing.
    assert_eq!(h.svc.sync_polled(&[(pr(482), i64::MAX - 1)]).await, 0);
    assert_eq!(threads_read(), 0);

    h.threads().await;
    assert_eq!(threads_read(), 1);
    // Unchanged since the import: not read again; one never opened is
    // never read.
    assert_eq!(
        h.svc
            .sync_polled(&[(pr(482), 1), (pr(7), i64::MAX - 1)])
            .await,
        0
    );
    assert_eq!(threads_read(), 1);
    // Changed on the host since: read again.
    gh.script().threads.get_mut(&482).unwrap()[0].comments[0].body = "edited".into();
    assert_eq!(h.svc.sync_polled(&[(pr(482), i64::MAX - 1)]).await, 1);
    assert_eq!(threads_read(), 2);
    let list = h.threads().await;
    assert_eq!(by_host_id(&list, "T1").comments[0].body, "edited");
}

#[tokio::test]
async fn signed_out_hosts_and_create_checks() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let mut other = pr(1);
    other.repo.host = "ghe.example.com".into();
    let e = h.fail::<pm::Threads>(PrParams { id: other }).await;
    assert_eq!(e.code, codes::CODE_HOST_SIGNED_OUT);
    let e = h
        .fail::<pm::CreateThread>(CreateThreadParams {
            id: pr(482),
            suggestion: None,
            path: "a.rs".into(),
            side: ThreadSide::New,
            lines: Some(ThreadLines { start: 4, end: 2 }),
            body: "x".into(),
        })
        .await;
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    let e = h
        .fail::<pm::CreateThread>(CreateThreadParams {
            id: pr(482),
            suggestion: None,
            path: "a.rs".into(),
            side: ThreadSide::New,
            lines: None,
            body: "  ".into(),
        })
        .await;
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    assert!(
        gh.calls()
            .iter()
            .all(|c| !matches!(c, Call::StartReview | Call::AddThread { .. }))
    );
}

// ---- the review (#107) ------------------------------------------------------

fn new_thread(lines: Option<ThreadLines>, body: &str) -> CreateThreadParams {
    CreateThreadParams {
        id: pr(482),
        path: "src/Checkout.java".into(),
        side: ThreadSide::New,
        lines,
        body: body.into(),
        suggestion: None,
    }
}

/// The PR view sends comments without waiting for the one before: the
/// first ones, sent together, start one pending review between them.
#[tokio::test]
async fn comments_sent_together_start_one_pending_review() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    gh.script().slow_lookup = true;
    let h = harness(dir.path(), &gh).await;
    h.threads().await;

    let line = |n| Some(ThreadLines { start: n, end: n });
    let (a, b, c) = tokio::join!(
        h.call::<pm::CreateThread>(new_thread(line(3), "One.")),
        h.call::<pm::CreateThread>(new_thread(line(5), "Two.")),
        h.call::<pm::CreateThread>(new_thread(None, "Three.")),
    );
    assert!([&a, &b, &c].iter().all(|t| t.comments[0].pending));

    let calls = gh.calls();
    assert_eq!(
        calls.iter().filter(|c| **c == Call::StartReview).count(),
        1,
        "one pending review: {calls:#?}"
    );
    assert_eq!(
        calls.iter().filter(|c| **c == Call::PendingReview).count(),
        1,
        "looked up once, then remembered: {calls:#?}"
    );
}

fn submit(verdict: PrVerdict, body: Option<&str>) -> SubmitReviewParams {
    SubmitReviewParams {
        id: pr(482),
        verdict,
        body: body.map(str::to_owned),
    }
}

#[tokio::test]
async fn nothing_posts_until_the_review_is_submitted() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let list = h.threads().await;
    h.call::<pm::CreateThread>(new_thread(
        Some(ThreadLines { start: 10, end: 12 }),
        "Round with HALF_EVEN.",
    ))
    .await;
    h.call::<tm::Reply>(ReplyParams {
        thread: by_host_id(&list, "T1").id,
        body: "Yes, at info.".into(),
        pending: false,
    })
    .await;
    let review = gh.script().pending.get(&482).cloned().unwrap().id.0;
    let before = gh.calls();
    assert!(
        before.iter().all(|c| !c.is_visible_write()),
        "only pending-review mutations before Submit: {before:#?}"
    );

    let done = h
        .call::<pm::SubmitReview>(submit(
            PrVerdict::RequestChanges,
            Some("  Please round the totals.  "),
        ))
        .await;
    assert_eq!(done.review.state, PrReviewState::ChangesRequested);
    assert_eq!(done.review.body, "Please round the totals.");
    let calls = gh.calls();
    let visible: Vec<&Call> = calls.iter().filter(|c| c.is_visible_write()).collect();
    assert_eq!(
        visible,
        vec![&Call::SubmitReview {
            review: review.clone(),
            verdict: Verdict::RequestChanges,
            body: Some("Please round the totals.".into()),
        }],
        "the submit is the one visible write, with the verdict and the summary"
    );
    // The threads were read again: the comments are posted now.
    assert_eq!(
        done.threads
            .threads
            .iter()
            .flat_map(|t| t.pending())
            .count(),
        0
    );
    assert_eq!(done.threads.threads.len(), 5);
    assert!(gh.script().pending.is_empty());

    // The next comment starts a new pending review.
    h.call::<pm::CreateThread>(new_thread(None, "And the docs."))
        .await;
    let next = gh.script().pending.get(&482).cloned().unwrap().id.0;
    assert_ne!(next, review);
}

#[tokio::test]
async fn a_review_needs_something_to_submit_but_approving_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    h.threads().await;
    for verdict in [PrVerdict::Comment, PrVerdict::RequestChanges] {
        let e = h
            .fail::<pm::SubmitReview>(submit(verdict, Some("  ")))
            .await;
        assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS, "{verdict:?}");
    }
    assert!(
        gh.calls()
            .iter()
            .all(|c| !matches!(c, Call::StartReview | Call::SubmitReview { .. })),
        "refused before the host"
    );
    // Approving needs no comment: an empty review is started and submitted.
    let done = h
        .call::<pm::SubmitReview>(submit(PrVerdict::Approve, None))
        .await;
    assert_eq!(done.review.state, PrReviewState::Approved);
    let calls = gh.calls();
    assert!(calls.contains(&Call::StartReview));
    assert!(calls.iter().any(|c| matches!(
        c,
        Call::SubmitReview {
            verdict: Verdict::Approve,
            body: None,
            ..
        }
    )));
}

#[tokio::test]
async fn a_suggestion_is_the_hosts_suggestion_block() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let replacement = "val total = sum.setScale(2, HALF_EVEN)\nreturn total\n";
    let mut p = new_thread(Some(ThreadLines { start: 14, end: 15 }), "Round it.");
    p.suggestion = Some(replacement.into());
    let t = h.call::<pm::CreateThread>(p).await;
    let expected =
        "Round it.\n\n```suggestion\nval total = sum.setScale(2, HALF_EVEN)\nreturn total\n```";
    assert_eq!(t.comments[0].body, expected);
    assert_eq!(coqo_githost::suggestion("Round it.", replacement), expected);
    let added = gh
        .calls()
        .into_iter()
        .find_map(|c| match c {
            Call::AddThread { thread, .. } => Some(thread),
            _ => None,
        })
        .unwrap();
    assert_eq!(added.body, expected);
    assert_eq!((added.start_line, added.line), (Some(14), Some(15)));
    assert!(t.comments[0].pending);

    // Only on lines of the head.
    let mut base = new_thread(Some(ThreadLines { start: 3, end: 3 }), "");
    base.side = ThreadSide::Old;
    base.suggestion = Some("x".into());
    let e = h.fail::<pm::CreateThread>(base).await;
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    let mut file = new_thread(None, "");
    file.suggestion = Some("x".into());
    let e = h.fail::<pm::CreateThread>(file).await;
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
}

#[tokio::test]
async fn the_pending_review_is_found_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let review = {
        let h = harness(dir.path(), &gh).await;
        h.threads().await;
        h.call::<pm::CreateThread>(new_thread(
            Some(ThreadLines { start: 4, end: 4 }),
            "Log it.",
        ))
        .await;
        gh.script().pending.get(&482).cloned().unwrap().id.0
    };

    // A new daemon: the pending comment is listed again, and submitting
    // finds the review on the host instead of starting another.
    let h = harness(dir.path(), &gh).await;
    let calls_before = gh.calls().len();
    let list = h.threads().await;
    let pending: Vec<_> = list.threads.iter().flat_map(|t| t.pending()).collect();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].body, "Log it.");
    h.call::<pm::SubmitReview>(submit(PrVerdict::Comment, None))
        .await;
    let after = &gh.calls()[calls_before..];
    assert!(after.contains(&Call::PendingReview));
    assert!(!after.contains(&Call::StartReview), "{after:#?}");
    assert!(after.iter().any(|c| matches!(
        c,
        Call::SubmitReview { review: r, verdict: Verdict::Comment, body: None } if *r == review
    )));
}

#[tokio::test]
async fn discarding_throws_the_pending_review_away() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let list = h.threads().await;
    let started = h
        .call::<pm::CreateThread>(new_thread(None, "Pin the version."))
        .await;
    h.call::<tm::Reply>(ReplyParams {
        thread: by_host_id(&list, "T1").id,
        body: "Yes.".into(),
        pending: true,
    })
    .await;
    let review = gh.script().pending.get(&482).cloned().unwrap().id.0;

    let after = h.call::<pm::DiscardReview>(PrParams { id: pr(482) }).await;
    assert_eq!(after.threads.iter().flat_map(|t| t.pending()).count(), 0);
    assert!(
        after.threads.iter().all(|t| t.id != started.id),
        "the new thread went with its only comment"
    );
    assert_eq!(after.threads.len(), 4);
    let calls = gh.calls();
    assert!(calls.contains(&Call::DiscardReview { review }));
    assert!(calls.iter().all(|c| !c.is_visible_write()));
    assert!(gh.script().pending.is_empty());
    // Nothing pending: discarding again asks the host and does nothing.
    h.call::<pm::DiscardReview>(PrParams { id: pr(482) }).await;
    assert_eq!(
        gh.calls()
            .iter()
            .filter(|c| matches!(c, Call::DiscardReview { .. }))
            .count(),
        1
    );
}
