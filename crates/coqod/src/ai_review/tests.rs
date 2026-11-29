// SPDX-License-Identifier: Apache-2.0

//! AI review drafts against a scripted host (`pr_view::testing::MockHost`,
//! no network): the store, the anchor check against the change request's
//! diff, that proposing never writes to the host, that accepting makes
//! exactly one pending thread, discarding, and drafts going outdated when
//! the head moves.

use std::path::Path;
use std::sync::Arc;

use coqo_githost::registry::HostRegistry;
use coqo_githost::{Capabilities, ChangedFile, FileStatus, GitHost, ProviderKind, RepoRef};
use coqo_kernel::mods::BuiltinMods;
use coqo_protocol::methods::agents::SessionId;
use coqo_protocol::methods::ai_review::{
    self as arm, AcceptDraftParams, DraftChangeKind, DraftEdit, DraftId, DraftInput, DraftParams,
    DraftSeverity, DraftState, ProposeParams, ReviewSessionParams,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::pr_worktree::PrWorktree;
use coqo_protocol::methods::prs::{self as pm, PrParams};
use coqo_protocol::methods::threads::{Author, ThreadLines, ThreadSide};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_protocol::{
    Client, ClientConfig, ErrorObject, Method, ProtocolError, Router, Server, ServerConfig,
};
use coqo_storage::DataDirs;
use futures_util::StreamExt as _;

use super::{AiReviewService, check, hunks, register};
use crate::git::GitService;
use crate::mods::Mods;
use crate::pr_view::PrService;
use crate::pr_view::testing::{Call, MockHost, details};
use crate::threads::ThreadService;
use crate::walkthroughs::PrIndex;
use crate::workspace::WorkspaceService;

const HOST: &str = "github.com";
/// Lines 10–16 of the head (12–13 added), and 40–42 of the base (41
/// removed) against 42–43 of the head.
const PATCH: &str =
    "@@ -10,5 +10,7 @@ fun checkout() {\n a\n b\n+c\n+d\n e\n f\n g\n@@ -40,3 +42,2 @@\n x\n-y\n z";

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

fn file(path: &str, status: FileStatus, patch: Option<&str>) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        previous_path: None,
        status,
        additions: 2,
        deletions: 1,
        patch: patch.map(str::to_owned),
    }
}

fn files() -> Vec<ChangedFile> {
    let mut renamed = file("src/New.kt", FileStatus::Renamed, Some(PATCH));
    renamed.previous_path = Some("src/Old.kt".into());
    vec![
        file("src/DiscountService.kt", FileStatus::Modified, Some(PATCH)),
        file(
            "src/Added.kt",
            FileStatus::Added,
            Some("@@ -0,0 +1,3 @@\n+a\n+b\n+c"),
        ),
        file(
            "src/Gone.kt",
            FileStatus::Removed,
            Some("@@ -1,2 +0,0 @@\n-a\n-b"),
        ),
        file("logo.png", FileStatus::Modified, None),
        renamed,
    ]
}

fn scripted() -> Arc<MockHost> {
    let mock = MockHost::new(HOST);
    {
        let mut s = mock.script();
        s.details.push(details(&repo(), 482, "Add volume discount"));
        s.merge_base = "base0000".into();
        s.files.insert(482, files());
    }
    mock
}

/// The worktree of #482 is workspace `ws-482`.
#[derive(Debug)]
struct Worktrees;

impl PrIndex for Worktrees {
    fn change_of(&self, workspace: &WorkspaceId, _: &Path) -> Option<im::ChangeRef> {
        (workspace.0 == "ws-482").then(|| pr(482))
    }

    fn worktree_of(&self, _: &im::ChangeRef) -> Option<PrWorktree> {
        None
    }
}

fn input(path: &str, lines: Option<(u32, u32)>) -> DraftInput {
    DraftInput {
        path: path.into(),
        side: ThreadSide::New,
        lines: lines.map(|(start, end)| ThreadLines { start, end }),
        title: "Blocking call without a timeout.".into(),
        body: "isMember() calls the loyalty service on every checkout.".into(),
        suggestion: None,
        severity: DraftSeverity::Blocking,
    }
}

struct Harness {
    svc: Arc<AiReviewService>,
    client: Client,
}

async fn harness(data: &Path, host: &Arc<MockHost>) -> Harness {
    let workspaces = Arc::new(WorkspaceService::open(DataDirs::at(data)).unwrap());
    let mods = Mods::load(BuiltinMods::new());
    let git = GitService::new(Arc::clone(&workspaces), mods);
    let db = DataDirs::at(data).global_db();
    let threads = ThreadService::open(&db, workspaces, git, None).unwrap();
    let registry = Arc::new(HostRegistry::new());
    registry.insert(Arc::clone(host) as Arc<dyn GitHost>);
    threads.attach_hosts(Arc::clone(&registry));
    let prs = PrService::new(registry);
    let svc = AiReviewService::open(&db, prs, Arc::clone(&threads), Arc::new(Worktrees)).unwrap();
    let router = register(Router::new(), Arc::clone(&svc));
    let router = crate::threads::register(router, threads);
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

    async fn propose(&self, drafts: Vec<DraftInput>) -> arm::ProposeResult {
        self.call::<arm::Propose>(ProposeParams {
            workspace: WorkspaceId("ws-482".into()),
            session: SessionId("s-review".into()),
            drafts,
        })
        .await
    }
}

/// The calls that touch the user's review on the host, pending or not.
fn review_writes(host: &MockHost) -> Vec<Call> {
    host.calls()
        .into_iter()
        .filter(|c| {
            !matches!(
                c,
                Call::Details(_)
                    | Call::MergeBase(..)
                    | Call::Files
                    | Call::FileAt(..)
                    | Call::Threads
                    | Call::Reviews
                    | Call::Checks
                    | Call::Conversation
            )
        })
        .collect()
}

// ---- the check --------------------------------------------------------------------

#[test]
fn hunks_are_read_from_the_patch_headers() {
    assert_eq!(
        hunks(PATCH),
        [
            super::Hunk {
                old: Some((10, 14)),
                new: Some((10, 16))
            },
            super::Hunk {
                old: Some((40, 42)),
                new: Some((42, 43))
            },
        ]
    );
    let added = hunks("@@ -0,0 +1 @@\n+a");
    assert_eq!(added[0].old, None, "an added file has no base lines");
    assert_eq!(added[0].new, Some((1, 1)));
}

#[test]
fn anchors_are_checked_against_the_diff() {
    let caps = MockHost::new(HOST).capabilities();
    let files = files();
    let ok = |d: DraftInput| check(&d, &files, &caps);
    // Lines in a hunk of the head, a range, a line of the base, the file.
    assert!(ok(input("src/DiscountService.kt", Some((12, 13)))).is_ok());
    assert!(ok(input("./src/DiscountService.kt", Some((15, 15)))).is_ok());
    let mut base = input("src/DiscountService.kt", Some((41, 41)));
    base.side = ThreadSide::Old;
    assert!(ok(base).is_ok());
    assert!(
        ok(input("logo.png", None)).is_ok(),
        "a file without a patch takes file comments"
    );
    let mut renamed = input("src/Old.kt", Some((11, 11)));
    renamed.side = ThreadSide::Old;
    assert!(
        ok(renamed).is_ok(),
        "a renamed file's base has its old path"
    );

    let reason = |d: DraftInput| check(&d, &files, &caps).unwrap_err();
    let outside = reason(input("src/DiscountService.kt", Some((30, 31))));
    assert!(outside.contains("not in one hunk"), "{outside}");
    assert!(
        outside.contains("10–16, 42–43"),
        "says where it can: {outside}"
    );
    let across = reason(input("src/DiscountService.kt", Some((15, 42))));
    assert!(across.contains("not in one hunk"), "{across}");
    let other = reason(input("src/Other.kt", Some((1, 1))));
    assert!(other.contains("not one of the files"), "{other}");
    assert!(reason(input("src/Gone.kt", Some((1, 1)))).contains("removed"));
    let mut added_base = input("src/Added.kt", Some((1, 1)));
    added_base.side = ThreadSide::Old;
    assert!(reason(added_base).contains("no base lines"));
    assert!(reason(input("logo.png", Some((1, 1)))).contains("no line diff"));
    assert!(reason(input("src/DiscountService.kt", Some((0, 1)))).contains("1-based"));
    let mut empty = input("src/DiscountService.kt", Some((12, 12)));
    empty.title = "  ".into();
    assert!(reason(empty).contains("`title` is empty"));
    let mut silent = input("src/DiscountService.kt", Some((12, 12)));
    silent.body = String::new();
    assert!(reason(silent).contains("`body` is empty"));

    // A suggested change: lines of the head on a host with suggestions.
    let mut fix = input("src/DiscountService.kt", Some((12, 12)));
    fix.suggestion = Some("        if (loyalty.isMemberOrFalse(id, timeout = 300.ms)) {".into());
    assert!(ok(fix.clone()).is_ok());
    let mut on_file = fix.clone();
    on_file.lines = None;
    assert!(reason(on_file).contains("replaces lines of the head"));
    let plain = Capabilities {
        suggestions: false,
        file_threads: false,
        multi_line_threads: false,
        ..caps
    };
    assert!(
        check(&fix, &files, &plain)
            .unwrap_err()
            .contains("no suggested changes")
    );
    let range = check(
        &input("src/DiscountService.kt", Some((12, 13))),
        &files,
        &plain,
    );
    assert!(range.unwrap_err().contains("one line only"));
    let whole = check(&input("logo.png", None), &files, &plain);
    assert!(whole.unwrap_err().contains("no comments on a whole file"));
}

// ---- the routes -------------------------------------------------------------------

#[tokio::test]
async fn proposing_stores_drafts_and_never_writes_to_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let mut changes = h.svc.changes().unwrap().events;
    h.call::<arm::ReviewSession>(ReviewSessionParams {
        id: pr(482),
        session: SessionId("s-review".into()),
        skill: Some("acme-backend-review".into()),
    })
    .await;
    let mut fix = input("src/DiscountService.kt", Some((12, 12)));
    fix.suggestion =
        Some("if (loyalty.isMemberOrFalse(order.customerId, timeout = 300.ms)) {".into());
    let r = h
        .propose(vec![
            fix,
            input("src/DiscountService.kt", Some((30, 30))),
            input("logo.png", None),
        ])
        .await;
    assert_eq!(r.change, pr(482));
    assert_eq!(r.head_sha, "head0000");
    assert_eq!(r.added.len(), 2, "{r:#?}");
    assert_eq!(r.rejected.len(), 1);
    assert_eq!(r.rejected[0].index, 1);
    let first = &r.added[0];
    assert_eq!(first.state, DraftState::Open);
    assert_eq!(first.skill.as_deref(), Some("acme-backend-review"));
    assert_eq!(first.head_sha, "head0000");
    assert_eq!(first.severity, DraftSeverity::Blocking);
    assert!(first.suggestion.is_some());
    let event = changes.next().await.unwrap().unwrap();
    assert_eq!(event.event.kind, DraftChangeKind::Added);
    assert_eq!(event.event.draft.id, first.id);

    // Kept by the daemon, across a restart of the service.
    let list = h.call::<arm::Drafts>(PrParams { id: pr(482) }).await;
    assert_eq!(list.drafts, r.added);
    drop(h);
    let again = harness(dir.path(), &gh).await;
    let list = again.call::<arm::Drafts>(PrParams { id: pr(482) }).await;
    assert_eq!(list.drafts, r.added);
    assert!(list.drafts.iter().all(|d| !d.outdated));

    // A retry drafts nothing twice.
    let retry = again
        .propose(vec![input("src/DiscountService.kt", Some((12, 12)))])
        .await;
    assert!(retry.added.is_empty());
    assert!(
        retry.rejected[0].reason.contains("already drafted"),
        "{retry:?}"
    );

    // Only reads reached the host: no pending review, no thread, no post.
    assert!(review_writes(&gh).is_empty(), "{:?}", gh.calls());
    assert!(gh.calls().iter().all(|c| !c.is_visible_write()));
    assert!(gh.script().pending.is_empty());
}

#[tokio::test]
async fn a_session_outside_a_pr_worktree_cannot_draft() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let e = h
        .fail::<arm::Propose>(ProposeParams {
            workspace: WorkspaceId("ws-other".into()),
            session: SessionId("s-chat".into()),
            drafts: vec![input("src/DiscountService.kt", Some((12, 12)))],
        })
        .await;
    assert_eq!(e.code, codes::NOT_A_PR_WORKTREE, "{e:?}");
    let e = h
        .fail::<arm::Propose>(ProposeParams {
            workspace: WorkspaceId("ws-482".into()),
            session: SessionId("s-review".into()),
            drafts: Vec::new(),
        })
        .await;
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    assert!(gh.calls().is_empty(), "refused before reading the host");
}

#[tokio::test]
async fn accepting_adds_exactly_one_pending_thread() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let r = h
        .propose(vec![
            input("src/DiscountService.kt", Some((12, 13))),
            input("src/DiscountService.kt", Some((15, 15))),
        ])
        .await;
    let (a, b) = (r.added[0].id, r.added[1].id);

    let done = h
        .call::<arm::AcceptDraft>(AcceptDraftParams {
            draft: a,
            edit: None,
        })
        .await;
    assert_eq!(done.draft.state, DraftState::Accepted);
    assert_eq!(done.draft.thread, Some(done.thread.id));
    let c = &done.thread.comments[0];
    assert!(c.pending, "in the pending review, not posted");
    assert_eq!(c.author, Author::User, "the user's comment now");
    assert_eq!(
        c.body,
        "**Blocking call without a timeout.** isMember() calls the loyalty service on every checkout."
    );
    assert_eq!(
        done.thread.anchor.lines,
        Some(ThreadLines { start: 12, end: 13 })
    );
    let adds = |gh: &MockHost| {
        gh.calls()
            .into_iter()
            .filter(|c| matches!(c, Call::AddThread { .. }))
            .count()
    };
    assert_eq!(adds(&gh), 1);
    // Accepting it again makes no second thread.
    let e = h
        .fail::<arm::AcceptDraft>(AcceptDraftParams {
            draft: a,
            edit: None,
        })
        .await;
    assert_eq!(e.code, codes::DRAFT_NOT_ACCEPTABLE);
    assert_eq!(adds(&gh), 1);

    // Edited first: the user's text and suggestion go in instead.
    let edited = h
        .call::<arm::AcceptDraft>(AcceptDraftParams {
            draft: b,
            edit: Some(DraftEdit {
                body: "Can this time out?".into(),
                suggestion: Some("check(timeout = 300.ms)".into()),
            }),
        })
        .await;
    let body = &edited.thread.comments[0].body;
    assert!(body.starts_with("Can this time out?"), "{body}");
    assert!(
        body.contains("```suggestion\ncheck(timeout = 300.ms)\n```"),
        "{body}"
    );
    assert_eq!(adds(&gh), 2);

    // Both are in the user's pending review; nothing was posted.
    let threads = h.call::<pm::Threads>(PrParams { id: pr(482) }).await;
    assert_eq!(threads.threads.len(), 2);
    assert!(
        threads
            .threads
            .iter()
            .all(|t| t.comments.iter().all(|c| c.pending))
    );
    assert!(
        gh.calls().iter().all(|c| !c.is_visible_write()),
        "{:?}",
        gh.calls()
    );
    let list = h.call::<arm::Drafts>(PrParams { id: pr(482) }).await;
    assert!(list.drafts.iter().all(|d| d.state == DraftState::Accepted));
}

#[tokio::test]
async fn discarding_removes_the_draft() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let r = h
        .propose(vec![input("src/DiscountService.kt", Some((12, 12)))])
        .await;
    let id = r.added[0].id;
    let mut changes = h.svc.changes().unwrap().events;
    h.call::<arm::DiscardDraft>(DraftParams { draft: id }).await;
    let event = changes.next().await.unwrap().unwrap();
    assert_eq!(event.event.kind, DraftChangeKind::Discarded);
    assert!(
        h.call::<arm::Drafts>(PrParams { id: pr(482) })
            .await
            .drafts
            .is_empty()
    );
    let e = h.fail::<arm::DiscardDraft>(DraftParams { draft: id }).await;
    assert_eq!(e.code, codes::UNKNOWN_DRAFT);
    let e = h
        .fail::<arm::AcceptDraft>(AcceptDraftParams {
            draft: DraftId(id.0),
            edit: None,
        })
        .await;
    assert_eq!(e.code, codes::UNKNOWN_DRAFT);
    assert!(review_writes(&gh).is_empty(), "{:?}", gh.calls());
}

#[tokio::test]
async fn a_draft_goes_outdated_when_the_head_moves() {
    let dir = tempfile::tempdir().unwrap();
    let gh = scripted();
    let h = harness(dir.path(), &gh).await;
    let r = h
        .propose(vec![input("src/DiscountService.kt", Some((12, 12)))])
        .await;
    gh.script().details[0].summary.head_sha = "head1111".into();

    let list = h.call::<arm::Drafts>(PrParams { id: pr(482) }).await;
    assert_eq!(list.head_sha, "head1111");
    assert!(list.drafts[0].outdated);
    assert_eq!(list.drafts[0].head_sha, "head0000", "made for the old head");
    let e = h
        .fail::<arm::AcceptDraft>(AcceptDraftParams {
            draft: r.added[0].id,
            edit: None,
        })
        .await;
    assert_eq!(e.code, codes::DRAFT_NOT_ACCEPTABLE);
    assert!(e.message.contains("older version"), "{e:?}");
    assert!(review_writes(&gh).is_empty(), "{:?}", gh.calls());
    // It can still be discarded.
    h.call::<arm::DiscardDraft>(DraftParams {
        draft: r.added[0].id,
    })
    .await;
}
