// SPDX-License-Identifier: Apache-2.0

//! The PR view on GPUI's headless platform, over a fixed backend: the
//! header, the tabs, the shared diff with the threads on their lines, a big
//! pull request read lazily, and the account states. The daemon's routes
//! are tested in `coqod` (`pr_view/tests.rs`); the inbox opening the view
//! in `inbox/tests.rs`.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    git::DiffSide,
    inbox::{
        ChangeRef, ChangeState, ChecksState, HostCapabilities, LocalMatch, LocalProject,
        LocalWorktree, RepoRef,
    },
    pr_worktree::{CheckoutResult, LocalState, Phase, PrWorktree, ProgressEvent},
    prs::{
        CheckOutcome, CreateThreadParams, Mergeable, PrActor, PrCheck, PrChecks, PrConversation,
        PrDetails, PrEvent, PrFile, PrFileContent, PrFileStatus, PrFiles, PrOverview,
        PrReviewState, PrSide, PrThreads, PrTimelineItem, PrVerdict, SubmitReviewParams,
    },
    threads::{
        AnchorResolution, AnchorStatus, Author, Backend, Comment, CommentId, HostThread, Thread,
        ThreadAnchor, ThreadId, ThreadLines, ThreadSide, ThreadStatus, change_scope,
    },
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _, Appearance,
    diff::Side,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Context, ElementId, Entity,
        InteractiveElement as _, IntoElement, ParentElement as _, Point, Render, Styled as _,
        Window, WindowBounds, WindowOptions, div, px, size,
    },
    input::PromptInput,
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    backend::{PrError, PrWrite, StaticBackend},
    key,
    source::{build_diff, source_file},
    threads::{Placed, thread_element},
    view::{Checkout, LocalChip, PrTab, PrView, checks_summary, conversation_count},
};
use crate::settings::{code_hosts, page::OpenSettingsAt};

const TIMEOUT: Duration = Duration::from_secs(10);

// ---- fixtures -------------------------------------------------------------------

fn now() -> i64 {
    crate::alerts::now_ms()
}

fn id() -> ChangeRef {
    ChangeRef {
        repo: RepoRef {
            provider: "github".into(),
            host: "github.com".into(),
            owner: "acme".into(),
            name: "checkout-service".into(),
        },
        number: 482,
    }
}

fn actor(login: &str) -> Option<PrActor> {
    Some(PrActor {
        login: login.into(),
        bot: false,
    })
}

fn overview(changed_files: u64) -> PrOverview {
    let checks = (0..6)
        .map(|i| PrCheck {
            name: format!("build ({i})"),
            suite: None,
            outcome: CheckOutcome::Passed,
            required: true,
            url: None,
        })
        .collect();
    PrOverview {
        details: PrDetails {
            id: id(),
            url: "https://github.com/acme/checkout-service/pull/482".into(),
            title: "Volume discount for bulk orders".into(),
            body: "Adds a **volume discount** for orders of 10 units or more.\n\n- loyalty members get a bonus\n- capped by `maxDiscount`".into(),
            state: ChangeState::Open,
            draft: false,
            author: actor("jonas-b"),
            created_at: now() - 3 * 3_600_000,
            updated_at: now() - 3_600_000,
            additions: 42,
            deletions: 3,
            changed_files,
            base_ref: "main".into(),
            head_ref: "feature/volume-discount".into(),
            base_sha: "base0000".into(),
            head_sha: "head0000".into(),
            merge_base: "base0000".into(),
            head_repo: None,
            review_decision: None,
            review_requests: Vec::new(),
            labels: Vec::new(),
            assignees: Vec::new(),
            mergeable: Mergeable::Mergeable,
            merged_at: None,
            closed_at: None,
            clone_urls: Default::default(),
        },
        checks: Some(PrChecks {
            state: ChecksState::Passing,
            checks,
            truncated: false,
        }),
        reviews: Vec::new(),
        capabilities: HostCapabilities {
            pending_reviews: true,
            review_verdicts: true,
            request_changes: true,
            resolvable_threads: true,
            multi_line_threads: true,
            file_threads: true,
            suggestions: true,
            edit_comments: true,
            delete_comments: true,
            checks: true,
            drafts: true,
            ..HostCapabilities::default()
        },
        viewer: Some("me".into()),
    }
}

const SERVICE: &str = "checkout-core/src/main/kotlin/com/acme/checkout/pricing/DiscountService.kt";

const SERVICE_OLD: &str = "\
package com.acme.checkout.pricing

import java.math.BigDecimal

class DiscountService(
    private val config: PricingConfig,
    private val loyalty: LoyaltyClient,
) {
    fun volumeDiscount(order: Order): BigDecimal {
        return BigDecimal.ZERO  // TODO ACME-1423
    }
}
";

const SERVICE_NEW: &str = "\
package com.acme.checkout.pricing

import java.math.BigDecimal

class DiscountService(
    private val config: PricingConfig,
    private val loyalty: LoyaltyClient,
) {
    fun volumeDiscount(order: Order): BigDecimal {
        val units = order.lines.sumOf { it.quantity }
        if (units < config.volumeThreshold) return BigDecimal.ZERO

        var rate = config.volumeRate
        if (loyalty.isMember(order.customerId)) {
            rate += config.loyaltyBonus
        }
        val discount = order.subtotal * rate
        return discount.min(config.maxDiscount)
    }
}
";

const CONFIG: &str = "checkout-core/src/main/kotlin/com/acme/checkout/pricing/PricingConfig.kt";
const CONFIG_OLD: &str = "data class PricingConfig(\n    val saleRate: BigDecimal,\n)\n";
const CONFIG_NEW: &str = "data class PricingConfig(\n    val saleRate: BigDecimal,\n    val volumeThreshold: Int = 10,\n    val volumeRate: BigDecimal = BigDecimal(\"0.05\"),\n    val loyaltyBonus: BigDecimal = BigDecimal(\"0.02\"),\n    val maxDiscount: BigDecimal = BigDecimal(\"50.00\"),\n)\n";
const TEST: &str = "checkout-core/src/test/kotlin/com/acme/checkout/pricing/DiscountServiceTest.kt";
const TEST_NEW: &str = "class DiscountServiceTest {\n    @Test\n    fun `ten units get the volume rate`() {\n        assertEquals(BigDecimal(\"5.00\"), service.volumeDiscount(order(units = 10)))\n    }\n}\n";

fn file(path: &str, status: PrFileStatus, additions: u64, deletions: u64) -> PrFile {
    PrFile {
        path: path.into(),
        previous_path: None,
        status,
        additions,
        deletions,
        binary: false,
    }
}

// Board 5's threads, by their Coqo ids.
const T_HEAD: ThreadId = ThreadId(1);
const T_BASE: ThreadId = ThreadId(2);
const T_OUTDATED: ThreadId = ThreadId(3);
const T_RESOLVED: ThreadId = ThreadId(4);

fn comment(id: u64, login: &str, body: &str) -> Comment {
    Comment {
        id: CommentId(id),
        author: Author::Host {
            provider: "github".into(),
            login: login.into(),
        },
        body: body.into(),
        pending: false,
        created_at: now() - 3_600_000,
        edited_at: None,
    }
}

/// A change request's thread, as `prs/threads` serves it.
fn thread(
    id: ThreadId,
    path: &str,
    side: ThreadSide,
    lines: Option<(u32, u32)>,
    body: &str,
) -> Thread {
    Thread {
        id,
        workspace: change_scope(&self::id()),
        backend: Backend::Host,
        diff: None,
        anchor: ThreadAnchor {
            root: RootId(0),
            path: path.into(),
            side,
            version: DiffSide::Rev("head0000".into()),
            code: None,
            resolution: lines.map(|_| AnchorResolution {
                status: AnchorStatus::Exact,
                range: None,
                buffer: None,
                rev: None,
            }),
            lines: lines.map(|(start, end)| ThreadLines { start, end }),
        },
        status: ThreadStatus::Open,
        comments: vec![comment(id.0 * 10 + 1, "priya-k", body)],
        created_at: now() - 3_600_000,
        updated_at: now() - 3_600_000,
        resolved_at: None,
        seq: id.0,
        host: Some(HostThread {
            change: self::id(),
            id: format!("PRRT_{}", id.0),
            outdated: false,
            resolved_by: None,
            can_reply: true,
            can_resolve: true,
            diff_hunk: None,
            comments_truncated: false,
        }),
    }
}

/// Board 5's threads: one on a head line, one on a base line (a removed
/// line), one outdated, one resolved.
fn board_threads() -> Vec<Thread> {
    let range = thread(
        T_HEAD,
        SERVICE,
        ThreadSide::New,
        Some((14, 16)),
        "Should the loyalty bonus apply before the cap or after it? Product said *after*.",
    );
    let base = thread(
        T_BASE,
        SERVICE,
        ThreadSide::Old,
        Some((10, 10)),
        "Good riddance to this TODO.",
    );
    let mut outdated = thread(
        T_OUTDATED,
        SERVICE,
        ThreadSide::New,
        Some((10, 10)),
        "Name this `units`, not `n`.",
    );
    let host = outdated.host.as_mut().unwrap();
    host.outdated = true;
    host.diff_hunk = Some(
        "@@ -8,3 +8,4 @@\n     fun volumeDiscount(order: Order): BigDecimal {\n+        val n = order.lines.sumOf { it.quantity }".into(),
    );
    outdated.anchor.resolution.as_mut().unwrap().status = AnchorStatus::Orphaned;
    let mut resolved = thread(
        T_RESOLVED,
        CONFIG,
        ThreadSide::New,
        Some((3, 3)),
        "Ten units is the threshold from the pricing doc.",
    );
    resolved.status = ThreadStatus::Resolved;
    resolved.host.as_mut().unwrap().resolved_by = Some("jonas-b".into());
    vec![range, base, outdated, resolved]
}

fn conversation() -> PrConversation {
    PrConversation {
        items: vec![
            PrTimelineItem {
                id: "c1".into(),
                actor: actor("priya-k"),
                at: now() - 2 * 3_600_000,
                event: PrEvent::Comment {
                    id: "c1".into(),
                    body: "Looks good overall; one question on the cap.".into(),
                    edited_at: None,
                    url: "https://github.com/acme/checkout-service/pull/482#issuecomment-1".into(),
                },
            },
            PrTimelineItem {
                id: "p1".into(),
                actor: actor("jonas-b"),
                at: now() - 90 * 60_000,
                event: PrEvent::Committed {
                    sha: "1a2b3c4d5e".into(),
                    headline: "Cap the volume discount".into(),
                },
            },
            PrTimelineItem {
                id: "r1".into(),
                actor: actor("sam-r"),
                at: now() - 60 * 60_000,
                event: PrEvent::Reviewed {
                    state: PrReviewState::Approved,
                    body: String::new(),
                },
            },
        ],
        truncated: false,
    }
}

fn board_backend() -> StaticBackend {
    let mut contents = HashMap::new();
    contents.insert((SERVICE.to_owned(), PrSide::Base), text(SERVICE_OLD));
    contents.insert((SERVICE.to_owned(), PrSide::Head), text(SERVICE_NEW));
    contents.insert((CONFIG.to_owned(), PrSide::Base), text(CONFIG_OLD));
    contents.insert((CONFIG.to_owned(), PrSide::Head), text(CONFIG_NEW));
    contents.insert((TEST.to_owned(), PrSide::Head), text(TEST_NEW));
    StaticBackend {
        overview: Some(Ok(overview(3))),
        files: Some(PrFiles {
            files: vec![
                file(SERVICE, PrFileStatus::Modified, 10, 1),
                file(CONFIG, PrFileStatus::Modified, 4, 0),
                file(TEST, PrFileStatus::Added, 6, 0),
            ],
            truncated: false,
        }),
        contents,
        threads: Some(PrThreads {
            threads: board_threads(),
            truncated: false,
            seq: 4,
        }),
        conversation: Some(conversation()),
        reads: RefCell::default(),
        checkout: None,
        checkouts: Default::default(),
        update: None,
        updates: Default::default(),
        ..Default::default()
    }
}

fn text(t: &str) -> PrFileContent {
    PrFileContent::Text { text: t.into() }
}

// ---- the harness ------------------------------------------------------------------

/// The window's root: the view, and the settings pages it asked for.
struct Root {
    view: Entity<PrView>,
    settings: Rc<RefCell<Vec<String>>>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = Rc::clone(&self.settings);
        div()
            .size_full()
            .bg(cx.tokens().palette.ground.hsla())
            .font_family(cx.tokens().metrics.font_ui.clone())
            .on_action(move |a: &OpenSettingsAt, _, _| {
                settings.borrow_mut().push(a.section.to_string());
            })
            .child(self.view.clone())
    }
}

struct Harness {
    cx: TestAppContext,
    window: AnyWindowHandle,
    view: Entity<PrView>,
    backend: Rc<StaticBackend>,
    settings: Rc<RefCell<Vec<String>>>,
}

fn open(backend: StaticBackend) -> Harness {
    open_at(backend, 900.)
}

fn open_at(backend: StaticBackend, height: f32) -> Harness {
    let cx = TestAppContext::single();
    let backend = Rc::new(backend);
    let settings = Rc::new(RefCell::new(Vec::new()));
    let (window, root) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        crate::diff::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(height)),
            })),
            ..Default::default()
        };
        let (backend, settings) = (Rc::clone(&backend), Rc::clone(&settings));
        coqo_ui::open_window(options, cx, move |window, cx| {
            let view = cx.new(|cx| PrView::with_backend(id(), backend, window, cx));
            cx.new(|_| Root { view, settings })
        })
        .expect("open window")
    });
    let view = cx.read(|cx| root.read(cx).view.clone());
    let mut h = Harness {
        cx,
        window,
        view,
        backend,
        settings,
    };
    h.settle();
    h
}

impl Harness {
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.cx.run_until_parked();
            self.frame(|_, _| ());
        }
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.settle();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
        }
    }

    fn shows(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some_and(|e| e.visible()))
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
        self.settle();
    }

    fn tab(&mut self) -> PrTab {
        self.cx.read(|cx| self.view.read(cx).tab())
    }

    fn reads(&self) -> Vec<(String, PrSide)> {
        self.backend
            .reads
            .borrow()
            .iter()
            .map(|r| (r.path.clone(), r.side))
            .collect()
    }

    fn select_file(&mut self, path: &str) {
        let diff = self
            .cx
            .read(|cx| self.view.read(cx).diff().cloned())
            .expect("the diff");
        let path = path.to_owned();
        diff.update(&mut self.cx, |d, cx| d.select_file(&path, cx));
        self.settle();
    }
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

// ---- the view -----------------------------------------------------------------------

#[test]
fn the_header_renders_and_the_tabs_switch() {
    let mut h = open(board_backend());
    for id in [
        "pr-header",
        "pr-repo",
        "pr-title",
        "pr-merge-line",
        "pr-checks",
        "pr-open-walkthrough",
    ] {
        assert!(h.shows(name(id)), "{id} shows");
    }
    assert_eq!(h.tab(), PrTab::Files, "board 5 opens on Files");
    let title =
        h.cx.update(|cx| coqo_ui::dock::TabItem::title(h.view.read(cx), cx));
    assert_eq!(title.as_ref(), "#482 Volume discount for bulk orders");

    h.click(name("pr-tab-conversation"));
    assert_eq!(h.tab(), PrTab::Conversation);
    assert!(h.shows(name("pr-description")));
    assert!(h.shows(name("pr-item-c1")), "a comment");
    assert!(h.shows(name("pr-item-p1")), "a push");
    assert!(h.shows(name("pr-item-r1")), "a review");

    h.click(name("pr-tab-walkthrough"));
    assert!(h.shows(name(super::walkthrough::ROOT)));
    h.click(name("pr-tab-ai-review"));
    assert!(h.shows(name(super::ai_review::ROOT)));
    h.click(name("pr-tab-files"));
    assert_eq!(h.tab(), PrTab::Files);
    assert!(h.shows(name("diff-body")));
    h.click(name("pr-open-walkthrough"));
    assert_eq!(h.tab(), PrTab::Walkthrough, "#109 opens the player here");
    // The review footer is the Files tab's.
    assert!(!h.shows(name("pr-submit-review")));
}

#[test]
fn threads_sit_on_their_lines_in_the_shared_diff() {
    // Tall enough for the whole file and its cards.
    let mut h = open_at(board_backend(), 1600.);
    assert!(h.shows(name("diff-body")));
    let diff = h.cx.read(|cx| h.view.read(cx).diff().cloned()).unwrap();
    let placed = h.cx.read(|cx| {
        let file = diff.read(cx).file_diff(SERVICE).cloned().expect("loaded");
        h.view.read(cx).threads().read(cx).placed(SERVICE, &file)
    });
    assert_eq!(
        placed,
        vec![
            // A range on the head: lines 14–16 of the new file.
            Placed {
                ix: 0,
                at: Some((Side::New, 14, 16)),
            },
            // A LEFT thread: line 10 of the merge base, the removed line.
            Placed {
                ix: 1,
                at: Some((Side::Old, 10, 10)),
            },
            // Outdated, its line gone: under the file's header.
            Placed { ix: 2, at: None },
        ]
    );
    // The diff has those lines, on those sides.
    let has = |side, line| {
        h.cx.read(|cx| {
            diff.read(cx).viewer().has_line(
                &coqo_ui::diff::LineRef::new(SERVICE.to_owned(), side, line),
                cx,
            )
        })
    };
    assert!(has(Side::New, 16));
    assert!(has(Side::Old, 10));

    for t in [T_HEAD, T_BASE, T_OUTDATED] {
        assert!(h.shows(thread_element(t)), "{t}'s card shows");
    }
    assert!(h.shows(name("pr-thread-outdated-3")));
    assert!(!h.shows(name("pr-thread-outdated-1")));
    assert!(h.shows(("pr-thread-marker", 0usize)), "a gutter marker");
    // The head thread sits below the base one: line 16 of the head comes
    // after line 10 of the base in the diff.
    let top = |h: &mut Harness, id: ThreadId| {
        let id = thread_element(id);
        h.frame(|window, _| window.find(id).bounds().origin.y)
    };
    assert!(top(&mut h, T_HEAD) > top(&mut h, T_BASE));
    // The reply field, a click from a pending reply (#107).
    assert!(h.shows(name("pr-thread-reply-1")));

    // The resolved one is folded until shown.
    h.select_file(CONFIG);
    assert!(h.shows(thread_element(T_RESOLVED)));
    assert!(h.shows(name("pr-thread-show-4")));
    assert!(!h.shows(name("pr-comment-41")));
    h.click(name("pr-thread-show-4"));
    assert!(h.shows(name("pr-comment-41")));
    h.click(name("pr-thread-hide-4"));
    assert!(!h.shows(name("pr-comment-41")));
}

#[test]
fn a_big_pull_request_reads_only_the_files_shown() {
    let mut backend = board_backend();
    let mut files = Vec::new();
    for i in 0..150 {
        let path = format!("src/module_{i:03}.rs");
        backend.contents.insert(
            (path.clone(), PrSide::Base),
            text(&format!("fn f{i}() {{}}\n")),
        );
        backend.contents.insert(
            (path.clone(), PrSide::Head),
            text(&format!("fn f{i}() {{}}\nfn g{i}() {{}}\n")),
        );
        files.push(file(&path, PrFileStatus::Modified, 1, 0));
    }
    backend.overview = Some(Ok(overview(150)));
    backend.files = Some(PrFiles {
        files,
        truncated: false,
    });
    backend.threads = Some(PrThreads {
        threads: Vec::new(),
        truncated: false,
        seq: 0,
    });
    let mut h = open(backend);
    assert!(h.shows(name("diff-body")));
    let diff = h.cx.read(|cx| h.view.read(cx).diff().cloned()).unwrap();
    assert_eq!(h.cx.read(|cx| diff.read(cx).files().len()), 150);
    // The first file, both sides; nothing else.
    assert_eq!(
        h.reads(),
        vec![
            ("src/module_000.rs".to_owned(), PrSide::Base),
            ("src/module_000.rs".to_owned(), PrSide::Head),
        ]
    );
    assert!(h.shows(("diff-file", 0usize)), "the list shows");
    h.select_file("src/module_120.rs");
    h.wait_for("file 120", |h| {
        h.cx.read(|cx| diff.read(cx).file_diff("src/module_120.rs").is_some())
    });
    assert_eq!(h.reads().len(), 4);
    // Back to the first: already in, not read again.
    h.select_file("src/module_000.rs");
    assert_eq!(h.reads().len(), 4);
    assert!(
        !h.cx
            .read(|cx| diff.read(cx).is_requested("src/module_001.rs"))
    );
}

#[test]
fn signed_out_links_to_code_hosts() {
    let mut backend = board_backend();
    backend.overview = Some(Err(PrError::SignedOut {
        host: "github.com".into(),
        rejected: false,
    }));
    backend.files = None;
    let mut h = open(backend);
    assert!(h.shows(name("pr-problem")));
    assert!(!h.shows(name("pr-retry")), "signing in is the way out");
    h.click(name("pr-sign-in"));
    assert_eq!(*h.settings.borrow(), vec![code_hosts::PAGE.to_owned()]);
    assert!(h.reads().is_empty());
}

#[test]
fn a_rate_limit_says_until_when() {
    let mut backend = board_backend();
    let reset_at = crate::alerts::now_ms() + 12 * 60_000;
    backend.overview = Some(Err(PrError::RateLimited { reset_at }));
    let mut h = open(backend);
    assert!(h.shows(name("pr-problem")));
    assert!(h.shows(name("pr-retry")));
    assert!(matches!(
        h.cx.read(|cx| h.view.read(cx).overview().clone()),
        super::view::Load::Failed(PrError::RateLimited { .. })
    ));
}

#[test]
fn a_forbidden_host_says_so() {
    let mut backend = board_backend();
    backend.overview = Some(Err(PrError::Forbidden(
        "Resource protected by organization SAML enforcement".into(),
    )));
    let mut h = open(backend);
    assert!(h.shows(name("pr-problem")));
    assert!(h.shows(name("pr-sign-in")));
}

// ---- the parts ----------------------------------------------------------------------

#[test]
fn the_checks_line_counts_what_ran() {
    let mut o = overview(3);
    assert_eq!(
        checks_summary(&o),
        Some(("all 6 checks passed".into(), ChecksState::Passing))
    );
    let checks = &mut o.checks.as_mut().unwrap().checks;
    checks[0].outcome = CheckOutcome::Failed;
    checks[1].outcome = CheckOutcome::Failed;
    assert_eq!(
        checks_summary(&o),
        Some(("2 of 6 checks failing".into(), ChecksState::Failing))
    );
    o.capabilities.checks = false;
    assert_eq!(checks_summary(&o), None, "the host has no checks");
}

#[test]
fn the_conversation_counts_comments_and_reviews() {
    assert_eq!(conversation_count(&conversation()), 2);
}

#[test]
fn the_local_chip_follows_the_inbox_row() {
    let project = LocalProject {
        workspace: WorkspaceId("ws-1".into()),
        root: RootId(0),
    };
    let cloned = LocalMatch {
        projects: vec![project],
        worktree: None,
    };
    let with = |state: Option<LocalState>| LocalMatch {
        worktree: Some(LocalWorktree {
            path: "/work/checkout-482".into(),
            branch: "pr/482-volume-discount".into(),
            workspace: None,
            state,
        }),
        ..cloned.clone()
    };
    let path = || "/work/checkout-482".to_owned();
    assert_eq!(LocalChip::of(None), LocalChip::Unknown);
    assert_eq!(LocalChip::of(Some(None)), LocalChip::NotCloned);
    assert_eq!(LocalChip::of(Some(Some(&cloned))), LocalChip::CheckOut);
    // A worktree on the branch made outside Coqo: ready, state unknown.
    assert_eq!(LocalChip::of(Some(Some(&with(None)))), LocalChip::Ready);
    let ready = with(Some(LocalState::Ready { path: path() }));
    assert_eq!(LocalChip::of(Some(Some(&ready))), LocalChip::Ready);
    let behind = with(Some(LocalState::Behind {
        path: path(),
        local_sha: "aaa".into(),
        head_sha: "bbb".into(),
    }));
    assert_eq!(LocalChip::of(Some(Some(&behind))), LocalChip::Behind);
    let dirty = with(Some(LocalState::Dirty { path: path() }));
    assert_eq!(LocalChip::of(Some(Some(&dirty))), LocalChip::Dirty);
    let gone = with(Some(LocalState::None));
    assert_eq!(LocalChip::of(Some(Some(&gone))), LocalChip::CheckOut);
}

fn worktree() -> CheckoutResult {
    CheckoutResult {
        worktree: PrWorktree {
            workspace: WorkspaceId("ws-482".into()),
            path: "/data/pr-worktrees/acme-checkout-service-482".into(),
            branch: "pr/482-volume-discount".into(),
        },
        created: true,
    }
}

#[test]
fn check_out_locally_makes_the_worktree() {
    let mut backend = board_backend();
    backend.checkout = Some(Ok(worktree()));
    let mut h = open(backend);
    // Nothing local before the user asks.
    assert_eq!(h.backend.checkouts.get(), 0);
    let view = h.view.clone();
    view.update(&mut h.cx, |v, cx| v.set_local(LocalChip::CheckOut, cx));
    h.settle();
    h.click(name("pr-local"));
    assert_eq!(h.backend.checkouts.get(), 1);
    assert_eq!(
        h.cx.read(|cx| view.read(cx).checkout().clone()),
        Checkout::Done
    );
    // Ready, though the inbox row has not caught up yet.
    assert!(!h.shows(name("pr-local-update")));
    assert!(h.shows(name("pr-local")));
}

#[test]
fn a_checkout_that_fails_says_why_and_can_be_tried_again() {
    let mut backend = board_backend();
    backend.checkout = Some(Err(PrError::Other(
        "acme/checkout-service isn't cloned here".into(),
    )));
    let mut h = open(backend);
    let view = h.view.clone();
    view.update(&mut h.cx, |v, cx| v.set_local(LocalChip::CheckOut, cx));
    h.settle();
    h.click(name("pr-local"));
    assert!(h.shows(name("pr-local-error")));
    h.click(name("pr-local"));
    assert_eq!(h.backend.checkouts.get(), 2);
}

#[test]
fn a_worktree_behind_offers_an_update_and_progress_shows() {
    let mut backend = board_backend();
    backend.update = Some(Err(PrError::Other(
        "Not updated: an agent is working in it".into(),
    )));
    let mut h = open(backend);
    let view = h.view.clone();
    view.update(&mut h.cx, |v, cx| v.set_local(LocalChip::Behind, cx));
    h.settle();
    h.click(name("pr-local-update"));
    assert_eq!(h.backend.updates.get(), 1);
    assert!(h.shows(name("pr-local-error")), "refused while busy");
    // `prs/progress` from a checkout started elsewhere.
    view.update(&mut h.cx, |v, cx| {
        v.on_progress(
            ProgressEvent {
                id: id(),
                phase: Phase::Started,
                message: "Checking out #482 locally…".into(),
            },
            cx,
        )
    });
    h.settle();
    assert_eq!(
        h.cx.read(|cx| view.read(cx).checkout().clone()),
        Checkout::Running("Checking out #482 locally…".into())
    );
    assert!(!h.shows(name("pr-local-update")), "busy while it runs");
}

#[test]
fn a_files_fingerprint_changes_with_the_head() {
    let f = file(SERVICE, PrFileStatus::Modified, 10, 1);
    let a = source_file(&f, "head0000").hash;
    assert_eq!(a, source_file(&f, "head0000").hash);
    assert_ne!(a, source_file(&f, "head1111").hash, "a push");
    let added = source_file(&file(TEST, PrFileStatus::Added, 6, 0), "head0000");
    let d = build_diff(&added, None, Some(TEST_NEW));
    assert!(d.old.is_none() && d.new.is_some());
    assert_eq!((d.additions, d.deletions), (6, 0));
}

#[test]
fn tabs_are_keyed_per_change_request() {
    assert_eq!(key(&id()), "github:github.com/acme/checkout-service#482");
    let mut other = id();
    other.repo.host = "GitHub.com".into();
    assert_eq!(key(&other), key(&id()), "hosts compare without case");
}

#[test]
fn pr_view_text_has_no_key_hints() {
    let source = [
        include_str!("mod.rs"),
        include_str!("view.rs"),
        include_str!("threads.rs"),
        include_str!("review.rs"),
        include_str!("backend.rs"),
        include_str!("source.rs"),
        include_str!("drafts.rs"),
        include_str!("ai_review.rs"),
    ]
    .concat();
    for hint in ["Enter", "Esc", "Ctrl", "Cmd", "press", "⌘"] {
        let found = source
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .filter(|l| l.contains('"'))
            .any(|l| l.contains(hint));
        assert!(!found, "a key hint in the PR view: {hint}");
    }
}

/// The PR view offscreen, for visual review against board 5. Needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored pr_view_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn pr_view_screenshots() {
    use coqo_ui::test::render_offscreen;

    struct Shot(Entity<PrView>);
    impl Render for Shot {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.tokens().palette.ground.hsla())
                .font_family(cx.tokens().metrics.font_ui.clone())
                .child(self.0.clone())
        }
    }

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
            crate::diff::init(cx);
            let backend = board_backend();
            let view = cx.new(|cx| {
                let mut v = PrView::with_backend(id(), Rc::new(board_backend()), window, cx);
                v.inject(&backend, cx);
                v
            });
            // Make the diff and load the shown file now: the backend
            // would answer on the next tick.
            view.update(cx, |v, cx| v.inject_diff(&backend, window, cx));
            cx.new(|_| Shot(view))
        })
        .expect("offscreen render");
        let path = dir.join(format!("pr-view-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

// ---- the review (#107) --------------------------------------------------------------

impl Harness {
    fn threads_state(&self) -> Entity<super::threads::PrThreadsState> {
        self.cx.read(|cx| self.view.read(cx).threads().clone())
    }

    fn writes(&self) -> Vec<PrWrite> {
        self.backend.writes.borrow().clone()
    }

    /// Type `text` into the field `pick` finds in the threads' state.
    fn type_in(
        &mut self,
        text: &str,
        pick: impl Fn(&super::threads::PrThreadsState) -> Option<Entity<PromptInput>>,
    ) {
        let state = self.threads_state();
        let input = self
            .cx
            .read(|cx| pick(state.read(cx)))
            .expect("the field is open");
        let text = text.to_owned();
        self.frame(|window, cx| input.update(cx, |i, cx| i.set_text(text, window, cx)));
        self.settle();
    }

    fn text_of(
        &self,
        pick: impl Fn(&super::threads::PrThreadsState) -> Option<Entity<PromptInput>>,
    ) -> String {
        let state = self.threads_state();
        self.cx.read(|cx| {
            pick(state.read(cx))
                .map(|i| i.read(cx).text(cx))
                .unwrap_or_default()
        })
    }

    fn open_composer(&mut self, side: Side, start: u32, end: u32) {
        let state = self.threads_state();
        let range = coqo_ui::diff::LineRange::lines(SERVICE, side, start, end);
        self.frame(|window, cx| state.update(cx, |s, cx| s.open_composer(&range, window, cx)));
        self.settle();
    }

    fn pending(&self) -> usize {
        let state = self.threads_state();
        self.cx.read(|cx| state.read(cx).pending_count())
    }
}

fn reply_field(s: &super::threads::PrThreadsState) -> Option<Entity<PromptInput>> {
    s.reply_input().cloned()
}

fn edit_field(s: &super::threads::PrThreadsState) -> Option<Entity<PromptInput>> {
    s.edit_input().cloned()
}

fn composer_field(s: &super::threads::PrThreadsState) -> Option<Entity<PromptInput>> {
    s.composer_inputs().map(|(i, _)| i.clone())
}

fn suggestion_field(s: &super::threads::PrThreadsState) -> Option<Entity<PromptInput>> {
    s.composer_inputs().and_then(|(_, s)| s.cloned())
}

fn summary_field(s: &super::threads::PrThreadsState) -> Option<Entity<PromptInput>> {
    Some(s.summary().clone())
}

#[test]
fn nothing_but_the_pending_review_is_written_until_submit() {
    let mut h = open_at(board_backend(), 2400.);
    assert!(h.shows(name("pr-review")), "Your review, under the diff");
    assert!(h.shows(name("pr-submit-review")));

    // A reply, into the pending review.
    h.click(name("pr-thread-reply-1"));
    h.type_in("Agreed: after the cap.", reply_field);
    h.click(name("pr-thread-send-1"));
    assert_eq!(
        h.writes(),
        vec![PrWrite::Reply {
            thread: T_HEAD,
            body: "Agreed: after the cap.".into()
        }]
    );
    assert_eq!(h.text_of(reply_field), "", "the reply field closed");
    assert!(h.shows(name("pr-comment-1001")), "the reply, pending");
    assert_eq!(h.pending(), 1);

    // A new thread on a range of the head, from the composer.
    h.open_composer(Side::New, 14, 15);
    assert!(h.shows(name("pr-composer")));
    h.type_in("Log the bonus.", composer_field);
    h.click(name("pr-composer-add"));
    assert!(!h.shows(name("pr-composer")), "the composer closes");
    assert_eq!(
        h.writes().last(),
        Some(&PrWrite::CreateThread(CreateThreadParams {
            id: id(),
            path: SERVICE.into(),
            side: ThreadSide::New,
            lines: Some(ThreadLines { start: 14, end: 15 }),
            body: "Log the bonus.".into(),
            suggestion: None,
        }))
    );
    assert_eq!(h.pending(), 2);

    // Edit and delete the user's pending comments.
    h.click(name("pr-comment-edit-1001"));
    assert_eq!(h.text_of(edit_field), "Agreed: after the cap.");
    h.type_in("Agreed: after the cap, rounded.", edit_field);
    assert!(h.shows(name("pr-comment-save-1001")), "Save shows");
    h.click(name("pr-comment-save-1001"));
    assert_eq!(
        h.writes().last(),
        Some(&PrWrite::Edit {
            comment: CommentId(1001),
            body: "Agreed: after the cap, rounded.".into()
        })
    );
    h.click(name("pr-comment-delete-1002"));
    assert_eq!(
        h.writes().last(),
        Some(&PrWrite::Delete {
            comment: CommentId(1002)
        })
    );
    assert_eq!(h.pending(), 1);
    // Others' comments, and posted ones, have no Edit.
    assert!(!h.shows(name("pr-comment-edit-11")));

    // Resolving takes effect at once, and is not part of the review.
    h.click(name("pr-thread-resolve-2"));
    assert_eq!(
        h.writes().last(),
        Some(&PrWrite::Resolve {
            thread: T_BASE,
            resolved: true
        })
    );
    assert!(
        h.writes().iter().all(|w| !w.posts()),
        "nothing posted before Submit: {:#?}",
        h.writes()
    );

    // Submit with a verdict and a summary: the one write that posts.
    h.click(name("pr-verdict-request-changes"));
    h.type_in("Please round the totals.", summary_field);
    h.click(name("pr-submit-review"));
    let writes = h.writes();
    assert_eq!(writes.iter().filter(|w| w.posts()).count(), 1);
    assert_eq!(
        writes.last(),
        Some(&PrWrite::Submit(SubmitReviewParams {
            id: id(),
            verdict: PrVerdict::RequestChanges,
            body: Some("Please round the totals.".into()),
        }))
    );
    assert!(h.shows(name("pr-review-submitted")));
    assert_eq!(h.pending(), 0, "the threads were read again");
    let state = h.threads_state();
    h.cx.read(|cx| {
        let s = state.read(cx);
        assert_eq!(s.verdict(), PrVerdict::Comment);
        assert_eq!(s.summary().read(cx).text(cx), "");
        assert_eq!(
            s.submitted(),
            Some("Submitted to GitHub · Changes requested")
        );
    });
}

#[test]
fn submitting_needs_a_click_and_something_to_submit() {
    let mut h = open(board_backend());
    // Nothing pending, no summary, Comment: Submit does nothing.
    h.click(name("pr-submit-review"));
    assert!(h.writes().is_empty());
    // Approving needs no comment.
    h.click(name("pr-verdict-approve"));
    h.click(name("pr-submit-review"));
    assert_eq!(
        h.writes(),
        vec![PrWrite::Submit(SubmitReviewParams {
            id: id(),
            verdict: PrVerdict::Approve,
            body: None,
        })]
    );
    // The provider names the button.
    assert_eq!(
        super::review::submit_label(super::provider_name("github")),
        "Submit to GitHub"
    );
    assert_eq!(
        super::review::submit_label(super::provider_name("gitlab")),
        "Submit to GitLab"
    );
}

#[test]
fn a_suggested_change_starts_from_the_head_lines() {
    let mut h = open_at(board_backend(), 1600.);
    h.open_composer(Side::New, 14, 15);
    assert!(h.shows(name("pr-composer-suggest")));
    h.click(name("pr-composer-suggest"));
    assert!(h.shows(name("pr-composer-suggestion")));
    let head: Vec<&str> = SERVICE_NEW.lines().collect();
    assert_eq!(h.text_of(suggestion_field), head[13..15].join("\n"));
    let better = "        if (loyalty.isMember(order.customerId)) rate += config.loyaltyBonus";
    h.type_in(better, suggestion_field);
    h.type_in("One line reads better.", composer_field);
    h.click(name("pr-composer-add"));
    match h.writes().last() {
        Some(PrWrite::CreateThread(p)) => {
            assert_eq!(p.suggestion.as_deref(), Some(better));
            assert_eq!(p.body, "One line reads better.");
            assert_eq!(p.lines, Some(ThreadLines { start: 14, end: 15 }));
        }
        other => panic!("expected a new thread, got {other:?}"),
    }
    // Not on the base's lines: only the head can be changed.
    h.open_composer(Side::Old, 10, 10);
    assert!(h.shows(name("pr-composer")));
    assert!(!h.shows(name("pr-composer-suggest")));
}

#[test]
fn approve_is_hidden_on_your_own_change_request() {
    let mut backend = board_backend();
    if let Some(Ok(o)) = &mut backend.overview {
        o.viewer = Some("JONAS-B".into());
    }
    let mut h = open(backend);
    assert!(h.shows(name("pr-submit-review")));
    assert!(!h.shows(name("pr-verdict-approve")));
    assert!(!h.shows(name("pr-verdict-request-changes")));
    let state = h.threads_state();
    assert_eq!(
        h.cx.read(|cx| state.read(cx).verdicts()),
        vec![PrVerdict::Comment]
    );

    let mut h = open(board_backend());
    for v in [
        "pr-verdict-comment",
        "pr-verdict-approve",
        "pr-verdict-request-changes",
    ] {
        assert!(
            h.shows(name(v)),
            "{v} shows on someone else's change request"
        );
    }
}

#[test]
fn discarding_the_review_asks_in_the_page_first() {
    let mut h = open_at(board_backend(), 1600.);
    h.click(name("pr-thread-reply-1"));
    h.type_in("Agreed.", reply_field);
    h.click(name("pr-thread-send-1"));
    assert_eq!(h.pending(), 1);

    h.click(name("pr-discard-review"));
    assert!(h.shows(name("pr-discard-confirm-row")));
    assert!(!h.writes().contains(&PrWrite::Discard), "only asked");
    h.click(name("pr-discard-cancel"));
    assert!(!h.shows(name("pr-discard-confirm-row")));
    assert!(!h.writes().contains(&PrWrite::Discard));

    h.click(name("pr-discard-review"));
    h.click(name("pr-discard-confirm"));
    assert_eq!(h.writes().last(), Some(&PrWrite::Discard));
    assert_eq!(h.pending(), 0);
    assert!(
        !h.shows(name("pr-discard-review")),
        "nothing left to discard"
    );
    assert!(h.writes().iter().all(|w| !w.posts()));
}

#[test]
fn the_pending_review_is_shown_again_after_a_restart() {
    // The host keeps the pending review: `prs/threads` lists the user's
    // pending comments again after a restart, and the footer counts them.
    let mut backend = board_backend();
    if let Some(t) = &mut backend.threads {
        t.threads[0].comments.push(Comment {
            id: CommentId(99),
            author: Author::User,
            body: "Mine, from before.".into(),
            pending: true,
            created_at: now(),
            edited_at: None,
        });
    }
    let mut h = open_at(backend, 1600.);
    assert_eq!(h.pending(), 1);
    assert!(h.shows(name("pr-comment-edit-99")));
    assert!(h.shows(name("pr-discard-review")));
    assert_eq!(
        super::review::review_summary(1, 0),
        "1 comment · nothing is posted until you submit"
    );
}

#[test]
fn resolve_says_it_is_not_part_of_the_review() {
    let tip = super::threads::resolve_tip("GitHub", false);
    assert!(
        tip.contains("GitHub") && tip.contains("right away"),
        "{tip}"
    );
    assert!(super::threads::resolve_tip("GitHub", true).starts_with("Reopens"));
    let backend = board_backend();
    backend
        .write_error
        .replace(Some(PrError::Forbidden("Resource not accessible".into())));
    let mut h = open_at(backend, 1600.);
    h.click(name("pr-thread-resolve-1"));
    assert!(
        h.shows(name("pr-thread-error-1")),
        "a refused write says why"
    );
}

/// The review footer offscreen, for visual review against board 5. Needs a
/// GPU: `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored pr_review_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn pr_review_screenshots() {
    use coqo_ui::test::render_offscreen;

    struct Shot(Entity<PrView>);
    impl Render for Shot {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let threads = self.0.read(cx).threads().clone();
            div()
                .size_full()
                .pt(px(10.))
                .bg(cx.tokens().palette.ground.hsla())
                .font_family(cx.tokens().metrics.font_ui.clone())
                .children(super::review::render_review(&threads, cx))
        }
    }

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let image = render_offscreen(appearance, size(1100., 160.), |window, cx| {
            let mut backend = board_backend();
            if let Some(t) = &mut backend.threads {
                t.threads[0].comments.push(Comment {
                    id: CommentId(99),
                    author: Author::User,
                    body: "Mine.".into(),
                    pending: true,
                    created_at: now(),
                    edited_at: None,
                });
            }
            let view = cx.new(|cx| {
                let mut v = PrView::with_backend(id(), Rc::new(board_backend()), window, cx);
                v.inject(&backend, cx);
                v
            });
            let threads = view.read(cx).threads().clone();
            threads.update(cx, |s, cx| s.set_verdict(PrVerdict::RequestChanges, cx));
            cx.new(|_| Shot(view))
        })
        .expect("offscreen render");
        let path = dir.join(format!("pr-review-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

// ---- AI review drafts (#110) ----------------------------------------------------------

mod drafts {
    use coqo_protocol::methods::{
        agents::SessionId,
        ai_review::{AcceptDraftParams, AiDraft, DraftEdit, DraftId, DraftSeverity, DraftState},
    };

    use super::*;
    use crate::pr_view::{
        ai_review::{self, Stage},
        drafts::provenance,
        review::review_summary,
    };
    use crate::settings::{self, REVIEW_SKILL};

    const SUGGESTION: &str =
        "        if (loyalty.isMemberOrFalse(order.customerId, timeout = 300.ms)) {";

    /// Board 5's drafts: on head lines of the service, from the team's
    /// review skill, at the head `head0000`.
    fn board_drafts() -> Vec<AiDraft> {
        let draft = |n: u64, line: u32, severity, title: &str, body: &str| AiDraft {
            id: DraftId(n),
            change: id(),
            head_sha: "head0000".into(),
            path: SERVICE.into(),
            side: ThreadSide::New,
            lines: Some(ThreadLines {
                start: line,
                end: line,
            }),
            title: title.into(),
            body: body.into(),
            suggestion: None,
            severity,
            skill: Some("acme-backend-review".into()),
            session: SessionId("s-review".into()),
            created_at: now(),
            state: DraftState::Open,
            thread: None,
            outdated: false,
        };
        let mut timeout = draft(
            1,
            14,
            DraftSeverity::Blocking,
            "Blocking call without a timeout.",
            "isMember() calls the loyalty service on every checkout. If it is slow, checkout is slow; give it a timeout and treat a timeout as not a member.",
        );
        timeout.suggestion = Some(SUGGESTION.into());
        vec![
            timeout,
            draft(
                2,
                17,
                DraftSeverity::Important,
                "Rounding is left to BigDecimal's default.",
                "The discount has the subtotal's scale times the rate's; round it to cents before the cap.",
            ),
            draft(
                3,
                10,
                DraftSeverity::Nit,
                "`units` could be `quantity`.",
                "The order lines call it quantity.",
            ),
        ]
    }

    fn backend() -> StaticBackend {
        let b = board_backend();
        *b.drafts.borrow_mut() = board_drafts();
        StaticBackend {
            head_sha: "head0000".into(),
            ..b
        }
    }

    impl Harness {
        fn state<R>(&self, f: impl FnOnce(&crate::pr_view::threads::PrThreadsState) -> R) -> R {
            let state = self.threads_state();
            self.cx.read(|cx| f(state.read(cx)))
        }

        fn footer(&self) -> String {
            self.state(|s| review_summary(s.own_pending_count(), s.accepted_draft_count()))
        }

        fn open_drafts(&self) -> usize {
            self.state(|s| s.open_draft_count())
        }
    }

    #[test]
    fn drafts_show_in_the_diff_as_board_5s_card_and_count_on_the_tab() {
        let mut h = open_at(backend(), 2400.);
        h.wait_for("the drafts", |h| h.open_drafts() == 3);
        for id in [
            "pr-draft-1",
            "pr-draft-header-1",
            "pr-draft-skill-1",
            "pr-draft-severity-1",
            "pr-draft-text-1",
            "pr-draft-suggestion-1",
            "pr-draft-add-1",
            "pr-draft-edit-1",
            "pr-draft-discard-1",
            // Line 14 has board 5's thread's marker; line 17 is the draft's.
            "pr-draft-marker-2",
            "pr-draft-2",
            "pr-draft-3",
            "pr-tab-ai-review-drafts",
        ] {
            assert!(h.shows(name(id)), "{id} shows");
        }
        assert!(!h.shows(name("pr-draft-outdated-1")));
        assert!(!h.shows(name("pr-draft-where-1")), "the diff shows where");
        let d = &board_drafts()[0];
        assert_eq!(
            provenance(d),
            "review skill: acme-backend-review · not posted"
        );
        let mut default = d.clone();
        default.skill = None;
        assert_eq!(provenance(&default), "Coqo's default review · not posted");
        // Nothing was written by showing them.
        assert!(h.writes().is_empty());
        assert_eq!(
            h.footer(),
            "No comments yet · nothing is posted until you submit"
        );
    }

    #[test]
    fn add_to_my_review_makes_one_pending_thread_marked_as_an_ai_draft() {
        let mut h = open_at(backend(), 2400.);
        h.wait_for("the drafts", |h| h.open_drafts() == 3);
        h.click(name("pr-draft-add-1"));
        h.wait_for("the thread", |h| h.pending() == 1);
        assert_eq!(
            h.writes(),
            [PrWrite::AcceptDraft(AcceptDraftParams {
                draft: DraftId(1),
                edit: None,
            })]
        );
        let thread = h.state(|s| {
            s.drafts()
                .iter()
                .find(|d| d.id == DraftId(1))
                .and_then(|d| d.thread)
        });
        let thread = thread.expect("accepted, with its thread");
        assert!(h.shows(thread_element(thread)), "the pending thread shows");
        assert!(
            h.shows(name(&format!("pr-thread-ai-{thread}"))),
            "from AI draft"
        );
        assert!(!h.shows(name("pr-draft-1")), "the draft card is gone");
        assert_eq!(h.open_drafts(), 2);
        assert_eq!(
            h.footer(),
            "1 accepted AI draft · nothing is posted until you submit"
        );

        // A comment of the user's own, beside it.
        h.open_composer(Side::New, 10, 10);
        h.type_in("Mine.", composer_field);
        h.click(name("pr-composer-add"));
        h.wait_for("the comment", |h| h.pending() == 2);
        assert_eq!(
            h.footer(),
            "1 comment, 1 accepted AI draft · nothing is posted until you submit"
        );

        // Accepting it again writes nothing more.
        let state = h.threads_state();
        h.frame(|window, cx| state.update(cx, |s, cx| s.accept_draft(DraftId(1), window, cx)));
        h.settle();
        assert_eq!(h.writes().len(), 2);
        assert!(h.writes().iter().all(|w| !w.posts()), "nothing posted");
    }

    #[test]
    fn edit_opens_the_composer_with_the_draft_first() {
        let mut h = open_at(backend(), 2400.);
        h.wait_for("the drafts", |h| h.open_drafts() == 3);
        h.click(name("pr-draft-edit-1"));
        assert!(h.shows(name("pr-composer")));
        assert!(
            !h.shows(name("pr-draft-1")),
            "the composer stands in for it"
        );
        assert_eq!(
            h.text_of(composer_field),
            board_drafts()[0].comment_body(),
            "its text first"
        );
        assert_eq!(h.text_of(suggestion_field), SUGGESTION);
        assert!(h.writes().is_empty(), "nothing until Add");

        h.type_in(
            "Can this time out? It runs on every checkout.",
            composer_field,
        );
        h.click(name("pr-composer-add"));
        h.wait_for("the thread", |h| h.pending() == 1);
        assert_eq!(
            h.writes(),
            [PrWrite::AcceptDraft(AcceptDraftParams {
                draft: DraftId(1),
                edit: Some(DraftEdit {
                    body: "Can this time out? It runs on every checkout.".into(),
                    suggestion: Some(SUGGESTION.into()),
                }),
            })]
        );
        assert!(!h.shows(name("pr-composer")));
        assert_eq!(h.state(|s| s.accepted_draft_count()), 1);
    }

    #[test]
    fn discard_removes_the_draft_and_writes_nothing_to_the_review() {
        let mut h = open_at(backend(), 2400.);
        h.wait_for("the drafts", |h| h.open_drafts() == 3);
        h.click(name("pr-draft-discard-2"));
        h.wait_for("the discard", |h| h.open_drafts() == 2);
        assert_eq!(h.writes(), [PrWrite::DiscardDraft(DraftId(2))]);
        assert!(!h.shows(name("pr-draft-2")));
        assert_eq!(h.pending(), 0);
        assert!(h.backend.drafts.borrow().iter().all(|d| d.id != DraftId(2)));
    }

    #[test]
    fn a_draft_for_an_older_head_is_flagged_and_can_only_be_discarded() {
        let mut b = backend();
        b.head_sha = "head1111".into();
        let mut h = open_at(b, 2400.);
        h.wait_for("the drafts", |h| h.open_drafts() == 3);
        assert!(h.state(|s| s.drafts().iter().all(|d| d.outdated)));
        assert!(h.shows(name("pr-draft-outdated-1")));
        assert!(!h.shows(name("pr-draft-add-1")));
        assert!(!h.shows(name("pr-draft-edit-1")));
        assert!(h.shows(name("pr-draft-discard-1")));
        let state = h.threads_state();
        h.frame(|window, cx| {
            state.update(cx, |s, cx| {
                s.accept_draft(DraftId(1), window, cx);
                s.edit_draft(DraftId(1), window, cx);
            })
        });
        h.settle();
        assert!(h.writes().is_empty(), "never accepted");
        assert!(!h.shows(name("pr-composer")));
    }

    #[test]
    fn the_tab_lists_the_drafts_and_says_how_to_choose_a_skill() {
        let mut h = open_at(backend(), 2400.);
        h.wait_for("the drafts", |h| h.open_drafts() == 3);
        h.click(name("pr-tab-ai-review"));
        let panel = h.cx.read(|cx| h.view.read(cx).ai_review().clone());
        // No skill: guidance, the default review, and Settings.
        assert!(h.shows(name("pr-ai-review-choose")));
        assert!(h.shows(name("pr-ai-review-skill-field")));
        assert!(h.shows(name("pr-ai-review-default")));
        assert!(!h.shows(name("pr-ai-review-run")));
        h.click(name("pr-ai-review-settings"));
        assert_eq!(*h.settings.borrow(), ["review"]);
        // The drafts, with where they are.
        assert!(h.shows(name("pr-ai-review-count")));
        assert!(h.shows(name("pr-draft-where-1")));
        assert!(h.shows(name("pr-draft-add-3")));

        // A skill the agent reported, picked.
        h.cx.update(|cx| {
            panel.update(cx, |p, cx| {
                p.set_known(vec!["acme-backend-review".into()]);
                cx.notify();
            })
        });
        h.settle();
        h.click(name("pr-ai-review-known-acme-backend-review"));
        assert_eq!(
            h.cx.read(|cx| settings::get(cx).value(REVIEW_SKILL, None)),
            Some(coqo_ui::serde_json::Value::String(
                "acme-backend-review".into()
            ))
        );
        assert!(
            h.shows(name("pr-ai-review-run")),
            "Run acme-backend-review on this PR"
        );
        assert!(!h.shows(name("pr-ai-review-choose")));
        assert_eq!(h.cx.read(|cx| panel.read(cx).stage().clone()), Stage::Idle);

        // Typed instead.
        h.cx.update(|cx| settings::set_local(cx, REVIEW_SKILL, ""));
        h.settle();
        assert!(h.shows(name("pr-ai-review-choose")));
        let input = h.cx.read(|cx| panel.read(cx).skill_input().clone());
        h.frame(|window, cx| {
            input.update(cx, |i, cx| {
                i.set_text("~/skills/review/SKILL.md", window, cx)
            })
        });
        h.click(name("pr-ai-review-use"));
        assert_eq!(
            h.cx.read(|cx| panel.read(cx).skill(cx)),
            Some("~/skills/review/SKILL.md".into())
        );
        assert!(h.writes().is_empty(), "choosing writes no review");
    }

    #[test]
    fn the_prompt_runs_the_skill_and_reports_only_through_the_draft_tool() {
        let named = ai_review::prompt(
            &id(),
            "Volume discount",
            "mb1",
            "hd2",
            Some("acme-backend-review"),
        );
        assert!(
            named.starts_with(
                "Use your `acme-backend-review` skill to review pull request acme/checkout-service#482"
            ),
            "{named}"
        );
        assert!(named.contains("`git diff mb1 hd2`"), "{named}");
        assert!(named.contains("propose_review_comments"), "{named}");
        assert!(named.contains("only that way, not in the chat"), "{named}");
        assert!(named.contains("do not post anything"), "{named}");
        let path = ai_review::prompt(&id(), "V", "mb1", "hd2", Some("/team/review/SKILL.md"));
        assert!(
            path.contains("review skill in /team/review/SKILL.md: read that file first"),
            "{path}"
        );
        let default = ai_review::prompt(&id(), "V", "mb1", "hd2", None);
        assert!(
            default.starts_with("Review pull request acme/checkout-service#482"),
            "{default}"
        );
        assert!(default.contains("correctness bugs first"), "{default}");
        assert!(default.contains("propose_review_comments"));

        use coqo_protocol::methods::agents::AvailableCommand;
        let cmd = |name: &str, description: &str| AvailableCommand {
            name: name.into(),
            description: description.into(),
            input_hint: None,
        };
        assert_eq!(
            ai_review::review_skills(&[
                cmd("compact", "Compact the conversation"),
                cmd("acme-backend-review", "The backend team's review"),
                cmd("security-check", "Review the change for security problems"),
                cmd("acme-backend-review", "again"),
            ]),
            ["acme-backend-review", "security-check"]
        );
    }

    #[test]
    fn the_footer_counts_comments_and_accepted_drafts() {
        assert_eq!(
            review_summary(0, 0),
            "No comments yet · nothing is posted until you submit"
        );
        assert_eq!(
            review_summary(2, 0),
            "2 comments · nothing is posted until you submit"
        );
        assert_eq!(
            review_summary(0, 2),
            "2 accepted AI drafts · nothing is posted until you submit"
        );
        assert_eq!(
            review_summary(1, 1),
            "1 comment, 1 accepted AI draft · nothing is posted until you submit"
        );
    }

    /// Board 5's draft card offscreen, for visual review. Needs a GPU:
    /// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored pr_draft_screenshots`.
    #[test]
    #[ignore = "needs a GPU; run manually"]
    fn pr_draft_screenshots() {
        use coqo_ui::test::render_offscreen;

        struct Shot(Entity<PrView>);
        impl Render for Shot {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let threads = self.0.read(cx).threads().clone();
                let s = threads.read(cx);
                let card = s.drafts().first().cloned().map(|d| {
                    crate::pr_view::drafts::render_draft(&d, s, threads.downgrade(), false, cx)
                });
                div()
                    .size_full()
                    .pt(px(6.))
                    .bg(cx.tokens().palette.panel.hsla())
                    .font_family(cx.tokens().metrics.font_ui.clone())
                    .children(card)
            }
        }

        let dir = std::env::var_os("COQO_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
            let image = render_offscreen(appearance, size(820., 250.), |window, cx| {
                let b = backend();
                let view = cx.new(|cx| {
                    let mut v = PrView::with_backend(id(), Rc::new(backend()), window, cx);
                    v.inject(&b, cx);
                    v
                });
                cx.new(|_| Shot(view))
            })
            .expect("offscreen render");
            let path = dir.join(format!("pr-ai-draft-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}
