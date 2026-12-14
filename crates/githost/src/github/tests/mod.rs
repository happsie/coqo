// SPDX-License-Identifier: Apache-2.0

//! Contract tests: [`GitHub`] against a fake GitHub API serving
//! hand-curated responses (`fixtures/github/*.json`, fake data only: no
//! real tokens, repositories or users).

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{Value, json};

use super::*;
use crate::RateLimitKind;
use crate::auth::{GITHUB, StaticTokens};

mod search;
mod server;
use server::{Req, Resp, Server};

const TOKEN: &str = "test-token-not-real";
/// The fake clock's start: 2026-11-29T10:00:00Z.
const NOW: i64 = 1_795_946_400_000;
/// The fixtures' `resetAt`: 2026-11-29T11:00:00Z.
const RESET: i64 = NOW + 3_600_000;

fn fixture(name: &str) -> Value {
    let text = match name {
        "search_inbox" => include_str!("../../../fixtures/github/search_inbox.json"),
        "details" => include_str!("../../../fixtures/github/details.json"),
        "threads" => include_str!("../../../fixtures/github/threads.json"),
        "reviews" => include_str!("../../../fixtures/github/reviews.json"),
        "checks" => include_str!("../../../fixtures/github/checks.json"),
        "conversation" => include_str!("../../../fixtures/github/conversation.json"),
        "files_page1" => include_str!("../../../fixtures/github/files_page1.json"),
        "files_page2" => include_str!("../../../fixtures/github/files_page2.json"),
        "compare" => include_str!("../../../fixtures/github/compare.json"),
        "mutations" => include_str!("../../../fixtures/github/mutations.json"),
        "errors" => include_str!("../../../fixtures/github/errors.json"),
        other => panic!("no fixture {other}"),
    };
    serde_json::from_str(text).unwrap()
}

fn mutation(name: &str) -> Value {
    fixture("mutations")[name].clone()
}

fn error(name: &str) -> Value {
    fixture("errors")[name].clone()
}

struct Env {
    server: Server,
    gh: GitHub,
    tokens: StaticTokens,
    clock: Arc<AtomicI64>,
}

impl Env {
    /// github.com's API at the fake server.
    async fn new() -> Self {
        let server = Server::start().await;
        let config = GitHubConfig {
            host: "github.com".into(),
            graphql_url: format!("{}/graphql", server.base),
            rest_url: server.base.clone(),
            web_url: "https://github.com".into(),
        };
        Self::with(server, config).await
    }

    async fn with(server: Server, config: GitHubConfig) -> Self {
        let tokens = StaticTokens::new()
            .with(GITHUB, &config.host, &config.rest_url, TOKEN)
            .signed_out(
                GITHUB,
                "signed-out.example.com",
                "https://signed-out.example.com/api/v3",
            );
        let clock = Arc::new(AtomicI64::new(NOW));
        let c = clock.clone();
        let mut gh = GitHub::build(
            config,
            Arc::new(tokens.clone()),
            "coqo/test",
            true,
            Arc::new(move || c.load(Ordering::SeqCst)),
        )
        .unwrap();
        // Reads are resent after a gateway error; don't wait a second.
        gh.set_retry_backoff(std::time::Duration::from_millis(1));
        Self {
            server,
            gh,
            tokens,
            clock,
        }
    }

    fn advance(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

fn repo() -> RepoRef {
    RepoRef::github("acme-example", "checkout-service")
}

fn change(number: u64) -> ChangeRef {
    ChangeRef::new(repo(), number)
}

#[tokio::test]
async fn head_refspec_is_githubs_pull_ref() {
    let env = Env::new().await;
    assert_eq!(
        env.gh.head_refspec(&change(42)).as_deref(),
        Some("refs/pull/42/head")
    );
    // Another provider's, or another host's, is not this account's.
    let gitlab = ChangeRef::new(
        RepoRef::new(ProviderKind::Gitlab, "github.com", "acme", "app"),
        1,
    );
    let ghe = ChangeRef::new(
        RepoRef::new(ProviderKind::Github, "ghe.example.com", "acme", "app"),
        1,
    );
    assert_eq!(env.gh.head_refspec(&gitlab), None);
    assert_eq!(env.gh.head_refspec(&ghe), None);
}

/// Answer GraphQL operations from the fixtures.
fn graphql_fixtures(req: &Req) -> Resp {
    let op = req.operation();
    let body = match op.as_str() {
        "SearchChanges" => fixture("search_inbox"),
        "ChangeDetails" => fixture("details"),
        "Threads" => fixture("threads"),
        "Reviews" => fixture("reviews"),
        "Checks" => fixture("checks"),
        "Conversation" => fixture("conversation"),
        other => mutation(other),
    };
    if body.is_null() {
        return Resp::status(400, &json!({ "message": format!("no fixture for {op}") }));
    }
    Resp::json(&body)
}

// ---- reads ---------------------------------------------------------------------

#[tokio::test]
async fn inbox_sections_are_one_request() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);
    let searches = [
        ChangeSearch::first_page(ChangeQuery::open(ChangeFilter::ReviewRequested)),
        ChangeSearch::first_page(ChangeQuery::open(ChangeFilter::Authored)),
    ];
    let pages = env.gh.search_changes(&searches).await.unwrap();

    let log = env.server.log();
    assert_eq!(log.len(), 1, "one request for every section");
    let req = &log[0];
    assert_eq!(
        (req.method.as_str(), req.path.as_str()),
        ("POST", "/graphql")
    );
    assert_eq!(
        req.header("authorization"),
        Some(&*format!("bearer {TOKEN}"))
    );
    assert_eq!(req.header("user-agent"), Some("coqo/test"));
    assert_eq!(req.header("x-github-api-version"), Some("2022-11-28"));
    assert_eq!(
        req.var("q0"),
        json!("is:pr archived:false is:open review-requested:@me sort:updated-desc")
    );
    assert_eq!(
        req.var("q1"),
        json!("is:pr archived:false is:open author:@me sort:updated-desc")
    );
    assert_eq!(req.var("f0"), json!(50));
    assert_eq!(req.var("a0"), Value::Null);
    let query = req.json()["query"].as_str().unwrap().to_owned();
    assert!(query.contains("s1: search("), "{query}");
    assert!(!query.contains("body"), "the list asks for no bodies");

    assert_eq!(pages.len(), 2);
    let rr = &pages[0];
    assert_eq!(rr.total, Some(3));
    assert_eq!(rr.next, Some(Cursor("Y3Vyc29yOjI=".into())));
    assert_eq!(rr.items.len(), 2, "the issue in the results is skipped");
    let first = &rr.items[0];
    assert_eq!(first.id, change(482));
    assert_eq!(first.id.to_string(), "acme-example/checkout-service#482");
    assert_eq!(first.title, "Add volume discount to checkout");
    assert_eq!(first.state, ChangeState::Open);
    assert!(!first.draft);
    assert_eq!(
        first.author,
        Some(Account {
            login: "alice-example".into(),
            kind: AccountKind::User
        })
    );
    assert_eq!(first.updated_at, 1_795_946_400_000 - 2 * 3_600_000);
    assert_eq!(
        (first.additions, first.deletions, first.changed_files),
        (96, 3, 5)
    );
    assert_eq!(first.checks, Some(CheckState::Success));
    assert_eq!(first.review_decision, Some(ReviewDecision::ReviewRequired));
    assert_eq!(first.head_sha, "1".repeat(40));
    assert_eq!(
        first.review_requests,
        [Reviewer::User {
            login: "octo-viewer".into()
        }]
    );
    assert_eq!(
        first.clone_urls,
        CloneUrls {
            https: Some("https://github.com/acme-example/checkout-service.git".into()),
            ssh: Some("git@github.com:acme-example/checkout-service.git".into()),
        }
    );
    assert_eq!(first.provider_data["node_id"], "PR_kwFAKE0000000482");
    // The clone matches its remotes.
    assert_eq!(
        crate::remote::RemoteKey::parse(first.clone_urls.ssh.as_deref().unwrap()),
        Some(first.id.repo.remote_key())
    );

    let draft = &rr.items[1];
    assert!(draft.draft);
    assert_eq!(draft.author, None, "a deleted account");
    assert_eq!(draft.checks, Some(CheckState::Failure));
    assert_eq!(
        draft.check_counts,
        Some(CheckCounts {
            total: 14,
            passing: 10,
            failing: 3,
            pending: 1
        })
    );
    let activity = draft.activity.as_ref().unwrap();
    assert_eq!((activity.comments, activity.reviews), (4, 2));
    assert_eq!(
        activity.last_commenter.as_ref().map(|a| a.login.as_str()),
        Some("bob-example")
    );
    assert_eq!(
        activity.last_review.as_ref().map(|r| r.state),
        Some(ReviewState::ChangesRequested)
    );
    assert_eq!(first.check_counts, None, "a host that does not count");
    assert_eq!(first.activity, None);
    assert_eq!(draft.review_decision, None);
    assert_eq!(draft.updated_at % 1000, 500, "fractional seconds");
    assert_eq!(
        draft.review_requests,
        [Reviewer::Team {
            org: "acme-example".into(),
            slug: "payments".into()
        }]
    );

    let authored = &pages[1];
    assert_eq!((authored.total, authored.next.as_ref()), (Some(1), None));
    assert_eq!(authored.items[0].checks, None, "no checks at all");
    assert_eq!(
        authored.items[0].author.as_ref().unwrap().kind,
        AccountKind::Bot
    );
    assert_eq!(
        authored.items[0].review_decision,
        Some(ReviewDecision::Approved)
    );

    let limits = env.gh.rate_limit();
    assert_eq!(
        limits.graphql,
        Some(Quota {
            limit: 5000,
            remaining: 4990,
            reset_at: RESET
        })
    );
    assert_eq!(limits.last_graphql_cost, Some(3));
    assert_eq!(limits.backoff_until, None);
}

#[tokio::test]
async fn search_strings() {
    use queries::search_string;
    let q = ChangeQuery {
        filter: ChangeFilter::Any,
        repo: Some(repo()),
        state: ChangeStateFilter::Merged,
        terms: Some("  label:security ".into()),
    };
    assert_eq!(
        search_string(&q),
        "is:pr archived:false is:merged repo:acme-example/checkout-service label:security sort:updated-desc"
    );
    let q = ChangeQuery {
        filter: ChangeFilter::Mentioned,
        state: ChangeStateFilter::Closed,
        ..ChangeQuery::default()
    };
    assert_eq!(
        search_string(&q),
        "is:pr archived:false is:closed is:unmerged mentions:@me sort:updated-desc"
    );
    for (filter, term) in [
        (ChangeFilter::Assigned, "assignee:@me"),
        (ChangeFilter::Involved, "involves:@me"),
    ] {
        let s = search_string(&ChangeQuery {
            state: ChangeStateFilter::All,
            ..ChangeQuery::open(filter)
        });
        assert_eq!(s, format!("is:pr archived:false {term} sort:updated-desc"));
    }
}

/// A search page of `first` pull requests from `start` (newest first),
/// built from the fixture's first node.
fn generated_page(total: u64, start: u64, first: u64) -> Value {
    let template = fixture("search_inbox")["data"]["s0"]["nodes"][0].clone();
    let end = (start + first).min(total);
    let nodes: Vec<Value> = (start..end)
        .map(|i| {
            let mut n = template.clone();
            n["number"] = json!(1000 + i);
            n["id"] = json!(format!("PR_kwFAKE{i:010}"));
            n["title"] = json!(format!("Change {i}"));
            n
        })
        .collect();
    json!({
        "issueCount": total,
        "pageInfo": {
            "hasNextPage": end < total,
            "endCursor": format!("cursor:{end}"),
        },
        "nodes": nodes,
    })
}

#[tokio::test]
async fn pages_through_150_changes_without_n_plus_1() {
    let env = Env::new().await;
    env.server.handle(|req| {
        assert_eq!(req.operation(), "SearchChanges");
        let start = req
            .var("a0")
            .as_str()
            .map_or(0, |c| c.trim_start_matches("cursor:").parse().unwrap());
        let first = req.var("f0").as_u64().unwrap();
        Resp::json(&json!({
            "data": {
                "s0": generated_page(150, start, first),
                "rateLimit": { "cost": 2, "limit": 5000, "remaining": 4000, "resetAt": "2026-11-29T11:00:00Z" }
            }
        }))
    });
    let query = ChangeQuery::open(ChangeFilter::Involved);
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let search = ChangeSearch {
            query: query.clone(),
            first: 500, // clamped to 100
            after,
        };
        let mut pages = env
            .gh
            .search_changes(std::slice::from_ref(&search))
            .await
            .unwrap();
        let page = pages.pop().unwrap();
        assert_eq!(page.total, Some(150));
        all.extend(page.items);
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(all.len(), 150);
    let mut numbers: Vec<u64> = all.iter().map(|c| c.id.number).collect();
    numbers.dedup();
    assert_eq!(numbers.len(), 150);
    let log = env.server.log();
    assert_eq!(
        log.len(),
        2,
        "150 changes in two pages of 100, nothing per change"
    );
    assert_eq!(log[0].var("f0"), json!(100));
    assert_eq!(log[1].var("a0"), json!("cursor:100"));
    assert_eq!(env.gh.rate_limit().last_graphql_cost, Some(2));
}

#[tokio::test]
async fn many_searches_are_batched_by_ten() {
    let env = Env::new().await;
    env.server.handle(|req| {
        let n = (0..)
            .take_while(|i| !req.var(&format!("q{i}")).is_null())
            .count();
        let mut data = serde_json::Map::new();
        for i in 0..n {
            data.insert(format!("s{i}"), generated_page(1, 0, 1));
        }
        Resp::json(&json!({ "data": data }))
    });
    let searches: Vec<ChangeSearch> = (0..12)
        .map(|_| ChangeSearch::first_page(ChangeQuery::open(ChangeFilter::Authored)))
        .collect();
    let pages = env.gh.search_changes(&searches).await.unwrap();
    assert_eq!(pages.len(), 12);
    assert_eq!(env.server.log().len(), 2);
}

#[tokio::test]
async fn details_are_batched_and_a_missing_one_is_its_own_error() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);
    let elsewhere = ChangeRef::new(
        RepoRef::new(
            ProviderKind::Github,
            "ghe.example.com",
            "acme-example",
            "checkout-service",
        ),
        1,
    );
    let results = env
        .gh
        .change_details(&[change(482), change(9999), elsewhere])
        .await
        .unwrap();
    let log = env.server.log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].var("k0"), json!(482));
    assert_eq!(log[0].var("k1"), json!(9999));
    assert_eq!(
        log[0].var("k2"),
        Value::Null,
        "another host's change is not asked for"
    );

    let d = results[0].as_ref().unwrap();
    assert_eq!(d.summary.id, change(482));
    assert_eq!(d.summary.checks, Some(CheckState::Pending));
    assert!(d.body.starts_with("Applies a discount"));
    assert_eq!(
        (d.base_ref.as_str(), d.head_ref.as_str()),
        ("main", "feature/volume-discount")
    );
    assert_eq!(d.base_sha, "0000000000000000000000000000000000000aaa");
    assert_eq!(
        d.head_repo,
        Some(RepoRef::github("alice-example", "checkout-service"))
    );
    assert_eq!(d.mergeable, Mergeable::Mergeable);
    assert_eq!(d.merge_state, MergeState::Blocked);
    assert_eq!(d.labels.len(), 2);
    assert_eq!(d.labels[0].color, "0e8a16");
    assert_eq!(d.assignees[0].login, "bob-example");
    assert_eq!((d.closed_at, d.merged_at), (None, None));
    assert_eq!(d.provider_data["is_cross_repository"], true);
    assert!(matches!(&results[1], Err(GitHostError::NotFound { what }) if what.contains("#9999")));
    assert!(matches!(&results[2], Err(GitHostError::NotFound { .. })));

    // 45 at once are three requests (20, 20, 5).
    env.server.clear();
    let many: Vec<ChangeRef> = (0..45).map(|_| change(482)).collect();
    let results = env.gh.change_details(&many).await.unwrap();
    assert_eq!(results.len(), 45);
    assert_eq!(env.server.log().len(), 3);
}

#[tokio::test]
async fn threads_with_positions_and_states() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);
    let page = env.gh.threads(&change(482), None).await.unwrap();
    let req = &env.server.log()[0];
    assert_eq!(req.operation(), "Threads");
    assert_eq!(
        (
            req.var("owner"),
            req.var("name"),
            req.var("number"),
            req.var("after")
        ),
        (
            json!("acme-example"),
            json!("checkout-service"),
            json!(482),
            Value::Null
        )
    );
    assert_eq!(page.total, Some(3));
    assert_eq!(page.next, Some(Cursor("dGhyZWFkczoy".into())));

    let range = &page.items[0];
    assert_eq!(range.id, ThreadId("PRRT_kwFAKEthread0001".into()));
    assert_eq!(range.subject, ThreadSubject::Line);
    assert_eq!(
        (range.side, range.start_side),
        (DiffSide::Right, Some(DiffSide::Right))
    );
    assert_eq!((range.start_line, range.line), (Some(42), Some(43)));
    assert!(!range.outdated && !range.resolved && range.can_resolve && !range.can_unresolve);
    assert_eq!(range.comments.len(), 2);
    assert!(!range.comments_truncated);
    let root = &range.comments[0];
    assert_eq!(root.state, CommentState::Submitted);
    assert_eq!(root.review, Some(ReviewId("PRR_kwFAKEreview001".into())));
    assert!(root.diff_hunk.as_deref().unwrap().starts_with("@@ -40,3"));
    let reply = &range.comments[1];
    assert_eq!(reply.state, CommentState::Pending);
    assert_eq!(reply.reply_to, Some(root.id.clone()));
    assert!(reply.edited_at.is_some());
    assert!(reply.body.contains("```suggestion"));

    let file = &page.items[1];
    assert_eq!(file.subject, ThreadSubject::File);
    assert_eq!(file.line, None);
    assert!(file.outdated && file.resolved && file.can_unresolve);
    assert_eq!(file.resolved_by.as_ref().unwrap().login, "alice-example");
    assert!(file.comments_truncated);
    assert_eq!(
        file.comments[0].commit_sha, None,
        "outdated: not on the head"
    );
    assert_eq!(file.comments[0].author, None);

    let left = &page.items[2];
    assert_eq!(
        (left.side, left.start_side, left.line),
        (DiffSide::Left, None, Some(15))
    );
    assert!(left.comments.is_empty());

    // The next page passes the cursor.
    env.gh
        .threads(&change(482), page.next.as_ref())
        .await
        .unwrap();
    assert_eq!(env.server.log()[1].var("after"), json!("dGhyZWFkczoy"));
}

#[tokio::test]
async fn reviews_checks_and_conversation() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);

    let reviews = env.gh.reviews(&change(482), None).await.unwrap();
    assert_eq!(reviews.items.len(), 2);
    assert_eq!(reviews.items[0].state, ReviewState::ChangesRequested);
    assert_eq!(
        reviews.items[0].submitted_at,
        Some(NOW - 3 * 3_600_000 + 5_000)
    );
    assert_eq!(reviews.items[1].state, ReviewState::Pending);
    assert_eq!(reviews.items[1].submitted_at, None);
    assert_eq!(reviews.next, None);

    let checks = env.gh.checks(&change(482), None).await.unwrap();
    assert_eq!(checks.head_sha, "1".repeat(40));
    assert_eq!(checks.state, Some(CheckState::Failure));
    assert_eq!(checks.checks.items.len(), 3);
    match &checks.checks.items[0] {
        Check::Run {
            name,
            suite,
            status,
            conclusion,
            required,
            completed_at,
            ..
        } => {
            assert_eq!(name, "test (ubuntu-latest)");
            assert_eq!(suite.as_deref(), Some("CI"), "the workflow's name");
            assert_eq!(
                (*status, *conclusion),
                (RunStatus::Completed, Some(RunConclusion::Success))
            );
            assert!(*required);
            assert!(completed_at.is_some());
        }
        other => panic!("{other:?}"),
    }
    match &checks.checks.items[1] {
        Check::Run {
            suite,
            status,
            conclusion,
            ..
        } => {
            assert_eq!(
                suite.as_deref(),
                Some("Lint App"),
                "the app's name without a workflow"
            );
            assert_eq!((*status, *conclusion), (RunStatus::InProgress, None));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        &checks.checks.items[2],
        Check::Status { context, state: CheckState::Failure, required: true, .. } if context == "ci/legacy"
    ));

    let conversation = env.gh.conversation(&change(482), None).await.unwrap();
    let kinds: Vec<&TimelineEvent> = conversation.items.iter().map(|i| &i.event).collect();
    assert_eq!(kinds.len(), 7);
    assert!(
        matches!(kinds[0], TimelineEvent::Committed { headline, .. } if headline == "Add volume discount")
    );
    assert_eq!(
        conversation.items[0].actor.as_ref().unwrap().login,
        "alice-example"
    );
    assert!(matches!(
        kinds[1],
        TimelineEvent::ReviewRequested { reviewer: Some(Reviewer::Team { slug, .. }) } if slug == "payments"
    ));
    assert!(matches!(kinds[2], TimelineEvent::Comment(c) if c.body.contains("old engine")));
    assert!(matches!(
        kinds[3],
        TimelineEvent::Reviewed {
            state: ReviewState::ChangesRequested,
            ..
        }
    ));
    assert_eq!(
        conversation.items[3].at,
        NOW - 3 * 3_600_000 + 5_000,
        "a review is at its submission"
    );
    assert!(matches!(
        kinds[4],
        TimelineEvent::ForcePushed {
            before: Some(_),
            after: Some(_)
        }
    ));
    assert_eq!(kinds[5], &TimelineEvent::ReadyForReview);
    assert!(matches!(kinds[6], TimelineEvent::Merged { sha: Some(s) } if s.starts_with("5555")));
}

#[tokio::test]
async fn a_change_without_checks() {
    let env = Env::new().await;
    env.server.handle(|_| {
        Resp::json(&json!({ "data": { "repository": { "pullRequest": {
            "headRefOid": "abc",
            "commits": { "nodes": [ { "commit": { "oid": "abc", "statusCheckRollup": null } } ] }
        } } } }))
    });
    let checks = env.gh.checks(&change(1), None).await.unwrap();
    assert_eq!((checks.state, checks.checks.items.len()), (None, 0));
}

#[tokio::test]
async fn files_page_with_etags() {
    let env = Env::new().await;
    let base = env.server.base.clone();
    env.server.handle(move |req| {
        let page1 = "/repos/acme-example/checkout-service/pulls/482/files?per_page=100&page=1";
        let page2 = "/repos/acme-example/checkout-service/pulls/482/files?per_page=100&page=2";
        let limits = |r: Resp| {
            r.with("x-ratelimit-limit", "5000")
                .with("x-ratelimit-remaining", "4321")
                .with("x-ratelimit-reset", "1795950000")
        };
        if req.path == page1 {
            if req.header("if-none-match") == Some("W/\"files-1\"") {
                return limits(Resp {
                    status: 304,
                    headers: vec![("ETag".into(), "W/\"files-1\"".into())],
                    body: Vec::new(),
                });
            }
            return limits(
                Resp::json(&fixture("files_page1"))
                    .with("ETag", "W/\"files-1\"")
                    .with(
                        "Link",
                        &format!("<{base}{page2}>; rel=\"next\", <{base}{page2}>; rel=\"last\""),
                    ),
            );
        }
        if req.path == page2 {
            return Resp::json(&fixture("files_page2")).with(
                "Link",
                &format!("<{base}{page1}>; rel=\"prev\", <{base}{page1}>; rel=\"first\""),
            );
        }
        Resp::status(404, &json!({ "message": "Not Found" }))
    });

    let first = env.gh.files(&change(482), None).await.unwrap();
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.next, Some(Cursor("2".into())));
    let f = &first.items[0];
    assert_eq!(
        (f.path.as_str(), f.status),
        (
            "src/main/java/acme/CheckoutService.java",
            FileStatus::Modified
        )
    );
    assert_eq!((f.additions, f.deletions), (4, 1));
    assert!(f.patch.as_deref().unwrap().starts_with("@@ -40,3 +40,5 @@"));
    let renamed = &first.items[1];
    assert_eq!(renamed.status, FileStatus::Renamed);
    assert_eq!(
        renamed.previous_path.as_deref(),
        Some("src/main/kotlin/acme/DiscountService.kt")
    );

    // Again: a conditional request, answered from the cache.
    let again = env.gh.files(&change(482), None).await.unwrap();
    assert_eq!(again, first);
    let log = env.server.log();
    assert_eq!(log[0].header("if-none-match"), None);
    assert_eq!(log[0].header("accept"), Some("application/vnd.github+json"));
    assert_eq!(log[1].header("if-none-match"), Some("W/\"files-1\""));

    let second = env
        .gh
        .files(&change(482), first.next.as_ref())
        .await
        .unwrap();
    assert_eq!(second.next, None, "no rel=next: the last page");
    assert_eq!(second.items[0].status, FileStatus::Added);
    assert_eq!(second.items[0].patch, None, "binary: no patch");
    assert_eq!(second.items[1].status, FileStatus::Removed);

    assert_eq!(
        env.gh.rate_limit().rest,
        Some(Quota {
            limit: 5000,
            remaining: 4321,
            reset_at: 1_795_950_000_000
        })
    );
}

#[tokio::test]
async fn raw_files_and_missing_ones() {
    let env = Env::new().await;
    env.server.handle(|req| {
        if req.path
            == "/repos/acme-example/checkout-service/contents/docs/old%20pricing.md?ref=abc123"
        {
            assert_eq!(
                req.header("accept"),
                Some("application/vnd.github.raw+json")
            );
            return Resp::bytes(b"# Pricing\n").with("ETag", "\"blob\"");
        }
        Resp::status(404, &json!({ "message": "Not Found" }))
    });
    let bytes = env
        .gh
        .file_at(&repo(), "docs/old pricing.md", "abc123")
        .await
        .unwrap();
    assert_eq!(bytes.as_deref(), Some(&b"# Pricing\n"[..]));
    let missing = env
        .gh
        .file_at(&repo(), "src/new.rs", "abc123")
        .await
        .unwrap();
    assert_eq!(missing, None);
}

#[tokio::test]
async fn merge_base_is_asked_once() {
    let env = Env::new().await;
    env.server.handle(|req| {
        assert_eq!(
            req.path,
            "/repos/acme-example/checkout-service/compare/aaa...111?per_page=1"
        );
        Resp::json(&fixture("compare"))
    });
    for _ in 0..3 {
        let sha = env.gh.merge_base(&repo(), "aaa", "111").await.unwrap();
        assert_eq!(sha, "0000000000000000000000000000000000000bbb");
    }
    assert_eq!(env.server.log().len(), 1);
}

#[tokio::test]
async fn enterprise_urls_and_tokens() {
    let server = Server::start().await;
    let config = GitHubConfig::enterprise("ghe.example.test", &server.base);
    assert_eq!(config.graphql_url, format!("{}/api/graphql", server.base));
    assert_eq!(config.rest_url, format!("{}/api/v3", server.base));
    let env = Env::with(server, config).await;
    env.server.handle(|req| {
        if req.path == "/api/graphql" {
            return graphql_fixtures(req);
        }
        if req
            .path
            .starts_with("/api/v3/repos/platform/payments/pulls/7/files")
        {
            return Resp::json(&fixture("files_page2"));
        }
        Resp::status(404, &json!({ "message": "Not Found" }))
    });
    assert_eq!(env.gh.provider().host, "ghe.example.test");
    let pages = env
        .gh
        .search_changes(&[ChangeSearch::first_page(ChangeQuery::open(
            ChangeFilter::Authored,
        ))])
        .await
        .unwrap();
    // Ids name the Enterprise host.
    let id = &pages[0].items[0].id;
    assert_eq!(
        (id.repo.provider, id.repo.host.as_str()),
        (ProviderKind::Github, "ghe.example.test")
    );

    let ghe_change = ChangeRef::new(
        RepoRef::new(
            ProviderKind::Github,
            "ghe.example.test",
            "platform",
            "payments",
        ),
        7,
    );
    assert_eq!(
        env.gh.files(&ghe_change, None).await.unwrap().items.len(),
        2
    );
    // A github.com change is not this host's: no request.
    let before = env.server.log().len();
    let err = env.gh.files(&change(482), None).await.unwrap_err();
    assert!(matches!(err, GitHostError::NotFound { .. }), "{err:?}");
    assert_eq!(env.server.log().len(), before);
    assert!(
        env.server
            .log()
            .iter()
            .all(|r| r.header("authorization") == Some(&*format!("bearer {TOKEN}")))
    );
}

// ---- rate limits -------------------------------------------------------------------

#[tokio::test]
async fn primary_limit_backs_off_until_the_reset() {
    let env = Env::new().await;
    let reset_secs = (NOW + 600_000) / 1000;
    env.server.handle(move |_| {
        Resp::status(403, &error("primary_limit"))
            .with("x-ratelimit-limit", "5000")
            .with("x-ratelimit-remaining", "0")
            .with("x-ratelimit-reset", &reset_secs.to_string())
    });
    let err = env.gh.files(&change(482), None).await.unwrap_err();
    assert_eq!(
        err,
        GitHostError::RateLimited {
            host: "github.com".into(),
            kind: RateLimitKind::Primary,
            reset_at: NOW + 600_000
        }
    );
    assert!(err.is_transient());
    assert_eq!(env.gh.rate_limit().backoff_until, Some(NOW + 600_000));
    assert_eq!(env.gh.rate_limit().rest.unwrap().remaining, 0);

    // Until the reset, nothing goes out.
    env.advance(300_000);
    let again = env.gh.files(&change(482), None).await.unwrap_err();
    assert!(matches!(again, GitHostError::RateLimited { .. }));
    assert_eq!(env.server.log().len(), 1);
    // GraphQL is another bucket: it still goes out.
    env.server.handle(graphql_fixtures);
    env.gh.threads(&change(482), None).await.unwrap();
    assert_eq!(env.server.log().len(), 2);

    // After the reset, REST goes out again.
    env.advance(300_001);
    env.server.handle(|_| Resp::json(&fixture("files_page2")));
    env.gh.files(&change(482), None).await.unwrap();
    assert_eq!(env.server.log().len(), 3);
    assert_eq!(env.gh.rate_limit().backoff_until, None);
}

#[tokio::test]
async fn an_empty_bucket_blocks_the_next_request() {
    let env = Env::new().await;
    env.server.handle(|req| {
        let mut body = graphql_fixtures(req);
        let mut v: Value = serde_json::from_slice(&body.body).unwrap();
        v["data"]["rateLimit"] =
            json!({ "cost": 1, "limit": 5000, "remaining": 0, "resetAt": "2026-11-29T11:00:00Z" });
        body.body = serde_json::to_vec(&v).unwrap();
        body
    });
    // This one succeeds, and empties the bucket.
    env.gh.reviews(&change(482), None).await.unwrap();
    let err = env.gh.reviews(&change(482), None).await.unwrap_err();
    assert!(
        matches!(err, GitHostError::RateLimited { reset_at, kind: RateLimitKind::Primary, .. } if reset_at == RESET)
    );
    assert_eq!(env.server.log().len(), 1);
}

#[tokio::test]
async fn graphql_rate_limited_error() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);
    // Learn the quota first, then hit the limit.
    env.gh.reviews(&change(482), None).await.unwrap();
    env.server
        .handle(|_| Resp::json(&error("graphql_rate_limited")));
    let err = env.gh.threads(&change(482), None).await.unwrap_err();
    assert!(
        matches!(err, GitHostError::RateLimited { kind: RateLimitKind::Primary, reset_at, .. } if reset_at == RESET)
    );
    assert_eq!(env.gh.rate_limit().backoff_until, Some(RESET));
}

#[tokio::test]
async fn secondary_limits_back_off_exponentially_or_as_told() {
    let env = Env::new().await;
    env.server
        .handle(|_| Resp::status(403, &error("secondary_limit")));
    let wait = |e: GitHostError| match e {
        GitHostError::RateLimited {
            kind: RateLimitKind::Secondary,
            reset_at,
            ..
        } => reset_at,
        other => panic!("{other:?}"),
    };
    let t1 = wait(env.gh.reviews(&change(482), None).await.unwrap_err());
    assert_eq!(t1, NOW + 60_000);
    env.advance(60_000);
    let t2 = wait(env.gh.reviews(&change(482), None).await.unwrap_err());
    assert_eq!(t2, NOW + 60_000 + 120_000, "doubled");

    // Retry-After wins; 429 is a secondary limit too.
    env.advance(120_000);
    env.server.handle(|_| {
        Resp::status(429, &json!({ "message": "slow down" })).with("Retry-After", "30")
    });
    let t3 = wait(env.gh.reviews(&change(482), None).await.unwrap_err());
    assert_eq!(t3, NOW + 180_000 + 30_000);

    // A success resets the doubling.
    env.advance(30_000);
    env.server.handle(graphql_fixtures);
    env.gh.reviews(&change(482), None).await.unwrap();
    env.server
        .handle(|_| Resp::status(403, &error("secondary_limit")));
    let t4 = wait(env.gh.reviews(&change(482), None).await.unwrap_err());
    assert_eq!(t4, NOW + 210_000 + 60_000);
}

// ---- errors ------------------------------------------------------------------------

#[tokio::test]
async fn errors_are_typed() {
    let env = Env::new().await;

    env.server
        .handle(|_| Resp::status(401, &error("bad_credentials")));
    let err = env.gh.files(&change(482), None).await.unwrap_err();
    assert!(
        matches!(&err, GitHostError::Auth { host, message } if host == "github.com" && message == "Bad credentials")
    );
    assert!(!err.is_transient());
    let err = env.gh.threads(&change(482), None).await.unwrap_err();
    assert!(matches!(err, GitHostError::Auth { .. }));
    assert_eq!(
        env.tokens.rejections(),
        [
            ("github".to_owned(), "github.com".to_owned()),
            ("github".to_owned(), "github.com".to_owned())
        ],
        "auth hears about every 401"
    );

    env.server
        .handle(|_| Resp::status(403, &error("saml_forbidden")));
    let err = env.gh.files(&change(482), None).await.unwrap_err();
    assert!(
        matches!(&err, GitHostError::Forbidden { message } if message.contains("SAML")),
        "{err:?}"
    );

    env.server
        .handle(|_| Resp::status(404, &json!({ "message": "Not Found" })));
    let err = env.gh.files(&change(482), None).await.unwrap_err();
    assert!(
        matches!(&err, GitHostError::NotFound { what } if what == "acme-example/checkout-service#482")
    );

    env.server
        .handle(|_| Resp::status(422, &error("unprocessable")));
    let err = env.gh.files(&change(482), None).await.unwrap_err();
    assert!(matches!(&err, GitHostError::Rejected { message } if message == "Validation Failed"));

    env.server
        .handle(|_| Resp::status(502, &json!({ "message": "Bad Gateway" })));
    let err = env.gh.threads(&change(482), None).await.unwrap_err();
    assert_eq!(
        err,
        GitHostError::Server {
            host: "github.com".into(),
            status: 502
        }
    );
    assert!(err.is_transient());

    env.server
        .handle(|_| Resp::json(&error("graphql_not_found")));
    let err = env.gh.threads(&change(482), None).await.unwrap_err();
    assert!(matches!(err, GitHostError::NotFound { .. }), "{err:?}");

    env.server.handle(|_| Resp::bytes(b"<html>not json</html>"));
    let err = env.gh.threads(&change(482), None).await.unwrap_err();
    assert!(matches!(err, GitHostError::Protocol { .. }), "{err:?}");

    env.server
        .handle(|_| Resp::json(&error("graphql_rejected")));
    let err = env
        .gh
        .add_thread(
            &ReviewId("PRR_x".into()),
            &NewThread::line("a.rs", DiffSide::Right, 999, "x"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GitHostError::Rejected { message } if message == "Line could not be resolved")
    );

    assert!(!format!("{err} {err:?}").contains(TOKEN));
}

#[tokio::test]
async fn signed_out_and_unreachable_hosts() {
    let server = Server::start().await;
    let gh = GitHub::build(
        GitHubConfig::enterprise("signed-out.example.com", &server.base),
        Arc::new(StaticTokens::new().signed_out(GITHUB, "signed-out.example.com", "x")),
        "coqo/test",
        true,
        Arc::new(|| NOW),
    )
    .unwrap();
    let cr = ChangeRef::new(
        RepoRef::new(ProviderKind::Github, "signed-out.example.com", "a", "b"),
        1,
    );
    let err = gh.threads(&cr, None).await.unwrap_err();
    assert!(
        matches!(&err, GitHostError::Auth { message, .. } if message.contains("Not signed in")),
        "{err:?}"
    );
    let err = gh.files(&cr, None).await.unwrap_err();
    assert!(matches!(err, GitHostError::Auth { .. }), "{err:?}");
    assert!(server.log().is_empty(), "no request without a token");

    // Nothing listens on this port.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let unreachable = Env::with(
        Server::start().await,
        GitHubConfig {
            host: "github.com".into(),
            graphql_url: format!("http://127.0.0.1:{port}/graphql"),
            rest_url: format!("http://127.0.0.1:{port}"),
            web_url: "https://github.com".into(),
        },
    )
    .await;
    let err = unreachable.gh.threads(&change(1), None).await.unwrap_err();
    assert!(matches!(err, GitHostError::Network { .. }), "{err:?}");
    assert!(err.is_transient());
}

#[tokio::test]
async fn redirects_stay_on_the_host() {
    let env = Env::new().await;
    env.server.handle(|req| {
        if req.path.starts_with("/repos/acme-example/old-name/") {
            return Resp::status(301, &json!({})).with(
                "Location",
                "/repos/acme-example/checkout-service/pulls/1/files?per_page=100&page=1",
            );
        }
        if req.path.starts_with("/repos/acme-example/elsewhere/") {
            return Resp::status(301, &json!({})).with("Location", "http://127.0.0.2:1/steal");
        }
        Resp::json(&fixture("files_page2"))
    });
    let renamed = ChangeRef::new(RepoRef::github("acme-example", "old-name"), 1);
    assert_eq!(env.gh.files(&renamed, None).await.unwrap().items.len(), 2);
    assert_eq!(env.server.log().len(), 2);
    let elsewhere = ChangeRef::new(RepoRef::github("acme-example", "elsewhere"), 1);
    let err = env.gh.files(&elsewhere, None).await.unwrap_err();
    assert!(
        matches!(&err, GitHostError::Protocol { message, .. } if message.contains("another host")),
        "{err:?}"
    );
}

// ---- writes --------------------------------------------------------------------------

#[tokio::test]
async fn review_writes() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);
    let cr = change(482);

    assert_eq!(env.gh.viewer().await.unwrap().login, "octo-viewer");
    assert_eq!(env.gh.viewer().await.unwrap().login, "octo-viewer");
    assert_eq!(env.server.log().len(), 1, "the viewer is asked once");

    let pending = env.gh.pending_review(&cr).await.unwrap().unwrap();
    assert_eq!(pending.id, ReviewId("PRR_kwFAKEpending01".into()));

    // Starting a review needs the node id: looked up once, since no list
    // taught it.
    env.server.clear();
    let review = env.gh.start_review(&cr, None).await.unwrap();
    assert_eq!(
        (review.id.as_str(), review.state),
        ("PRR_kwFAKEpending02", ReviewState::Pending)
    );
    let log = env.server.log();
    assert_eq!(
        log.iter().map(Req::operation).collect::<Vec<_>>(),
        ["ChangeId", "StartReview"]
    );
    assert_eq!(log[1].var("change"), json!("PR_kwFAKE0000000482"));
    assert_eq!(log[1].var("commit"), Value::Null);
    env.server.clear();
    env.gh.start_review(&cr, Some("abc")).await.unwrap();
    assert_eq!(env.server.log().len(), 1, "the node id is remembered");
    assert_eq!(env.server.log()[0].var("commit"), json!("abc"));

    // A range thread, and a file thread.
    env.server.clear();
    let new = NewThread {
        start_line: Some(14),
        ..NewThread::line(
            "src/main/kotlin/acme/Discounts.kt",
            DiffSide::Right,
            15,
            "Blocking call without a timeout.",
        )
    };
    let thread = env.gh.add_thread(&review.id, &new).await.unwrap();
    assert_eq!(thread.comments[0].state, CommentState::Pending);
    let req = &env.server.log()[0];
    assert_eq!(req.var("review"), json!("PRR_kwFAKEpending02"));
    assert_eq!(
        (
            req.var("line"),
            req.var("side"),
            req.var("startLine"),
            req.var("startSide"),
            req.var("subject")
        ),
        (
            json!(15),
            json!("RIGHT"),
            json!(14),
            json!("RIGHT"),
            json!("LINE")
        )
    );
    env.server.clear();
    env.gh
        .add_thread(
            &review.id,
            &NewThread::file("docs/pricing.md", "Out of date."),
        )
        .await
        .unwrap();
    let req = &env.server.log()[0];
    assert_eq!(
        (
            req.var("line"),
            req.var("side"),
            req.var("startLine"),
            req.var("subject")
        ),
        (Value::Null, Value::Null, Value::Null, json!("FILE"))
    );
    let bad = NewThread {
        line: None,
        ..NewThread::line("a", DiffSide::Left, 1, "x")
    };
    assert!(matches!(
        env.gh.add_thread(&review.id, &bad).await,
        Err(GitHostError::Rejected { .. })
    ));

    // A reply in the pending review, and one posted at once.
    env.server.clear();
    let thread_id = ThreadId("PRRT_kwFAKEthread0001".into());
    let reply = env
        .gh
        .reply(&thread_id, Some(&review.id), "Agreed, logging it.")
        .await
        .unwrap();
    assert_eq!(
        reply.reply_to,
        Some(CommentId("PRRC_kwFAKEcomment01".into()))
    );
    env.gh.reply(&thread_id, None, "Now.").await.unwrap();
    let log = env.server.log();
    assert_eq!(log[0].var("review"), json!("PRR_kwFAKEpending02"));
    assert_eq!(log[1].var("review"), Value::Null);

    // A suggestion is a comment body.
    env.server.clear();
    let body = crate::suggestion("Log it:", "log.info(\"discount\");");
    env.gh
        .reply(&thread_id, Some(&review.id), &body)
        .await
        .unwrap();
    assert_eq!(
        env.server.log()[0].var("body"),
        json!("Log it:\n\n```suggestion\nlog.info(\"discount\");\n```")
    );

    let edited = env
        .gh
        .edit_review_comment(&reply.id, "Agreed, logging it at info.")
        .await
        .unwrap();
    assert!(edited.edited_at.is_some());
    env.gh.delete_review_comment(&reply.id).await.unwrap();

    env.gh.set_thread_resolved(&thread_id, true).await.unwrap();
    env.gh.set_thread_resolved(&thread_id, false).await.unwrap();

    env.server.clear();
    for (verdict, event) in [
        (Verdict::Comment, "COMMENT"),
        (Verdict::Approve, "APPROVE"),
        (Verdict::RequestChanges, "REQUEST_CHANGES"),
    ] {
        let submitted = env
            .gh
            .submit_review(&review.id, verdict, Some("Two small things."))
            .await
            .unwrap();
        assert!(submitted.submitted_at.is_some());
        assert_eq!(env.server.log().last().unwrap().var("event"), json!(event));
    }
    env.gh.discard_review(&review.id).await.unwrap();

    env.server.clear();
    let posted = env
        .gh
        .post_comment(&cr, "Walkthrough attached.")
        .await
        .unwrap();
    assert_eq!(posted.id, CommentId("IC_kwFAKEcomment20".into()));
    assert_eq!(
        env.server.log()[0].var("subject"),
        json!("PR_kwFAKE0000000482")
    );
    let edited = env
        .gh
        .edit_comment(&posted.id, "Walkthrough attached (updated).")
        .await
        .unwrap();
    assert!(edited.body.ends_with("(updated)."));

    let ops: Vec<String> = env.server.log().iter().map(Req::operation).collect();
    assert_eq!(ops, ["PostComment", "EditComment"]);
}

#[tokio::test]
async fn opening_a_change_request() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);
    let new = NewChange {
        base: "main".into(),
        head: "loyalty-discount".into(),
        title: "Add a loyalty discount".into(),
        body: "Gives returning customers 5% off.".into(),
        draft: true,
    };
    let created = env.gh.create_change(&repo(), &new).await.unwrap();
    assert_eq!(created.id, change(501));
    assert_eq!(
        created.url,
        "https://github.com/acme-example/checkout-service/pull/501"
    );
    assert!(created.draft);

    let log = env.server.log();
    assert_eq!(
        log.iter().map(Req::operation).collect::<Vec<_>>(),
        ["RepositoryId", "CreateChange"]
    );
    assert_eq!(
        (log[0].var("owner"), log[0].var("name")),
        (json!("acme-example"), json!("checkout-service"))
    );
    let req = &log[1];
    assert_eq!(
        (
            req.var("repo"),
            req.var("base"),
            req.var("head"),
            req.var("title"),
            req.var("body"),
            req.var("draft")
        ),
        (
            json!("R_kwFAKErepo0001"),
            json!("main"),
            json!("loyalty-discount"),
            json!("Add a loyalty discount"),
            json!("Gives returning customers 5% off."),
            json!(true)
        )
    );

    // The node id came with it: a review needs no lookup.
    env.server.clear();
    env.gh.start_review(&change(501), None).await.unwrap();
    assert_eq!(
        env.server
            .log()
            .iter()
            .map(Req::operation)
            .collect::<Vec<_>>(),
        ["StartReview"]
    );

    // GitHub refuses a second one for the same head.
    env.server.handle(|req| match req.operation().as_str() {
        "CreateChange" => Resp::json(&json!({
            "data": { "createPullRequest": null },
            "errors": [{
                "type": "UNPROCESSABLE",
                "message": "A pull request already exists for acme-example:loyalty-discount."
            }]
        })),
        _ => graphql_fixtures(req),
    });
    let err = env.gh.create_change(&repo(), &new).await.unwrap_err();
    assert!(
        matches!(&err, GitHostError::Rejected { message } if message.contains("already exists")),
        "{err:?}"
    );

    // Another host's repository is not this account's.
    let other = RepoRef::new(ProviderKind::Github, "ghe.example.com", "a", "b");
    let err = env.gh.create_change(&other, &new).await.unwrap_err();
    assert!(matches!(err, GitHostError::NotFound { .. }), "{err:?}");
}

#[tokio::test]
async fn a_listed_change_needs_no_id_lookup() {
    let env = Env::new().await;
    env.server.handle(graphql_fixtures);
    env.gh
        .search_changes(&[ChangeSearch::first_page(ChangeQuery::open(
            ChangeFilter::ReviewRequested,
        ))])
        .await
        .unwrap();
    env.server.clear();
    env.gh.start_review(&change(482), None).await.unwrap();
    let ops: Vec<String> = env.server.log().iter().map(Req::operation).collect();
    assert_eq!(ops, ["StartReview"]);
}

#[test]
fn capabilities_and_provider() {
    let gh = GitHub::new(
        GitHubConfig::for_host("github.com"),
        Arc::new(StaticTokens::new()),
        "coqo/test",
    )
    .unwrap();
    assert_eq!(
        gh.provider(),
        &Provider {
            kind: ProviderKind::Github,
            host: "github.com".into(),
            web_url: "https://github.com".into(),
        }
    );
    let caps = gh.capabilities();
    assert!(
        caps.pending_reviews && caps.suggestions && caps.resolvable_threads && caps.batched_search
    );
}

#[tokio::test]
async fn production_client_refuses_plain_http() {
    let gh = GitHub::new(
        GitHubConfig::enterprise("x", "http://127.0.0.1:1"),
        Arc::new(StaticTokens::new().with(GITHUB, "x", "http://127.0.0.1:1/api/v3", TOKEN)),
        "coqo/test",
    )
    .unwrap();
    let err = gh
        .threads(
            &ChangeRef::new(RepoRef::new(ProviderKind::Github, "x", "a", "b"), 1),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, GitHostError::Protocol { message, .. } if message.contains("non-https")),
        "{err:?}"
    );
}

/// Writes every GraphQL document to `$GITHOST_GRAPHQL_DUMP` (a directory),
/// to validate them against GitHub's public schema (ADR 0039):
/// `GITHOST_GRAPHQL_DUMP=/some/dir cargo test -p coqo-githost -- --ignored dump_graphql`.
#[test]
#[ignore = "a tool: dumps the GraphQL documents for a schema check"]
fn dump_graphql() {
    let dir = std::env::var("GITHOST_GRAPHQL_DUMP").expect("set GITHOST_GRAPHQL_DUMP");
    for (name, doc) in queries::all() {
        std::fs::write(format!("{dir}/{name}.graphql"), doc).unwrap();
    }
}

// ---- gateway errors ----------------------------------------------------------------

/// The requests for `operation` in the log, with their `first`.
fn firsts(env: &Env, operation: &str, var: &str) -> Vec<Value> {
    env.server
        .log()
        .iter()
        .filter(|r| r.operation() == operation)
        .map(|r| r.var(var))
        .collect()
}

#[tokio::test]
async fn a_read_is_sent_again_after_a_gateway_error() {
    let env = Env::new().await;
    let calls = Arc::new(AtomicI64::new(0));
    let c = calls.clone();
    env.server
        .handle(move |req| match c.fetch_add(1, Ordering::SeqCst) {
            0 => Resp::status(502, &json!({ "message": "Bad Gateway" })),
            1 => Resp::status(503, &json!({ "message": "Service Unavailable" })),
            _ => graphql_fixtures(req),
        });
    let page = env.gh.threads(&change(482), None).await.unwrap();
    assert!(!page.items.is_empty());
    assert_eq!(
        firsts(&env, "Threads", "first"),
        [json!(50), json!(50), json!(50)],
        "the same read, twice more"
    );
}

#[tokio::test]
async fn a_mutation_is_never_sent_twice() {
    let env = Env::new().await;
    env.server.handle(|req| {
        if req.operation() == "StartReview" {
            Resp::status(502, &json!({ "message": "Bad Gateway" }))
        } else {
            graphql_fixtures(req)
        }
    });
    let err = env.gh.start_review(&change(501), None).await.unwrap_err();
    assert!(
        matches!(err, GitHostError::Server { status: 502, .. }),
        "{err:?}"
    );
    let sent = env
        .server
        .log()
        .iter()
        .filter(|r| r.operation() == "StartReview")
        .count();
    assert_eq!(sent, 1, "it may have gone through");
}

#[tokio::test]
async fn a_page_github_cannot_finish_is_asked_for_again_smaller() {
    let env = Env::new().await;
    env.server.handle(|req| {
        if req.var("first") == json!(50) {
            Resp::status(502, &json!({ "message": "Bad Gateway" }))
        } else {
            graphql_fixtures(req)
        }
    });
    let page = env.gh.threads(&change(482), None).await.unwrap();
    assert!(!page.items.is_empty());
    assert_eq!(
        firsts(&env, "Threads", "first"),
        [json!(50), json!(50), json!(50), json!(25)]
    );

    // Never below 10: a host that keeps failing is an error.
    env.server.clear();
    env.server
        .handle(|_| Resp::status(502, &json!({ "message": "Bad Gateway" })));
    let err = env.gh.conversation(&change(482), None).await.unwrap_err();
    assert!(
        matches!(err, GitHostError::Server { status: 502, .. }),
        "{err:?}"
    );
    let mut asked = firsts(&env, "Conversation", "first");
    asked.dedup();
    assert_eq!(asked, [json!(50), json!(25), json!(12), json!(10)]);
}

#[tokio::test]
async fn searches_github_cannot_finish_together_go_one_at_a_time() {
    let env = Env::new().await;
    env.server.handle(|req| {
        assert_eq!(req.operation(), "SearchChanges");
        let together = !req.var("q1").is_null();
        let first = req.var("f0").as_u64().unwrap();
        if together || first > 25 {
            return Resp::status(502, &json!({ "message": "Bad Gateway" }));
        }
        Resp::json(&json!({
            "data": {
                "s0": generated_page(120, 0, first),
                "rateLimit": { "cost": 1, "limit": 5000, "remaining": 4000, "resetAt": "2026-11-29T11:00:00Z" }
            }
        }))
    });
    let searches = [
        ChangeSearch::first_page(ChangeQuery::open(ChangeFilter::ReviewRequested)),
        ChangeSearch::first_page(ChangeQuery::open(ChangeFilter::Authored)),
    ];
    let pages = env.gh.search_changes(&searches).await.unwrap();
    assert_eq!(pages.len(), 2);
    for page in &pages {
        assert_eq!(page.items.len(), 25);
        assert_eq!(page.total, Some(120));
        assert_eq!(
            page.next,
            Some(Cursor("cursor:25".into())),
            "the rest is a page away"
        );
    }
    let log = env.server.log();
    let singles: Vec<(Value, Value)> = log
        .iter()
        .filter(|r| r.var("q1").is_null())
        .map(|r| (r.var("q0"), r.var("f0")))
        .collect();
    let mut asked = singles.clone();
    asked.dedup();
    assert_eq!(
        asked,
        [
            (searches_q(&searches[0]), json!(50)),
            (searches_q(&searches[0]), json!(25)),
            (searches_q(&searches[1]), json!(50)),
            (searches_q(&searches[1]), json!(25)),
        ],
        "each search alone, then a smaller page"
    );
}

fn searches_q(s: &ChangeSearch) -> Value {
    json!(queries::search_string(&s.query))
}

#[test]
fn reviewed_by_me_excludes_own_changes() {
    let q = ChangeQuery::open(ChangeFilter::ReviewedByMe);
    assert_eq!(
        queries::search_string(&q),
        "is:pr archived:false is:open reviewed-by:@me -author:@me sort:updated-desc"
    );
}

#[test]
fn the_viewers_review_is_read_and_compared_with_the_head() {
    let mut node = json!({
        "id": "PR_1", "number": 5, "title": "T", "url": "https://github.com/acme/x/pull/5",
        "state": "OPEN", "isDraft": false,
        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
        "headRefOid": "bbb",
        "repository": { "name": "x", "owner": { "login": "acme" }, "url": "https://github.com/acme/x", "sshUrl": null },
        "author": null,
        "commits": { "nodes": [] },
        "viewerLatestReview": { "state": "CHANGES_REQUESTED", "commit": { "oid": "aaa" } }
    });
    let parse = |n: &Value| {
        serde_json::from_value::<raw::RawSummary>(n.clone())
            .unwrap()
            .into_model("github.com")
    };
    let c = parse(&node);
    let r = c.activity.as_ref().unwrap().viewer_review.as_ref().unwrap();
    assert_eq!(r.state, ReviewState::ChangesRequested);
    assert_eq!(r.commit_sha.as_deref(), Some("aaa"));
    assert!(c.needs_re_review(), "reviewed on aaa, head is bbb");

    node["viewerLatestReview"]["commit"]["oid"] = json!("bbb");
    assert!(
        !parse(&node).needs_re_review(),
        "unchanged since the review"
    );

    node["viewerLatestReview"] = Value::Null;
    assert!(!parse(&node).needs_re_review(), "never reviewed");

    node["viewerLatestReview"] = json!({ "state": "PENDING", "commit": { "oid": "aaa" } });
    assert!(
        !parse(&node).needs_re_review(),
        "a pending review is not one"
    );
}

/// The sections' request stays as light as it was: only the search for the
/// changes the user reviewed asks for their review. On every row of every
/// section GitHub answered the request with a 502.
#[test]
fn only_the_reviewed_search_asks_for_the_viewers_review() {
    assert!(!queries::search(4, false).contains("viewerLatestReview"));
    assert!(queries::search(1, true).contains("viewerLatestReview"));
}
