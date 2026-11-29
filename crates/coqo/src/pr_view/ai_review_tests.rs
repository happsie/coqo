// SPDX-License-Identifier: Apache-2.0

//! The PR view's AI review tab against a `coqod` served in-process (the
//! walkthrough tests' fixture: a scripted code host, a fake `prs/checkout`
//! and a scripted agent), with the real `prs/proposeDrafts`, `prs/drafts`,
//! `prs/acceptDraft` and the review threads. The scripted agent's tool call
//! is the route the `propose_review_comments` tool calls, made as its
//! session. No network, no Claude.

use std::sync::Arc;

use coqo_agents::{
    model::ContentBlock as Block,
    testing::{Call, ScriptedProvider},
};
use coqo_protocol::methods::{
    ai_review::{self as arm, DraftInput, DraftSeverity, ProposeParams},
    pr_worktree::CheckoutReason,
    threads::{ThreadLines, ThreadSide},
};
use coqod::pr_view::testing::Call as HostCall;
use tokio::sync::Notify;

use super::{
    ai_review::{PrAiReviewPanel, Stage},
    view::PrView,
    walkthrough_tests::{Env, Ui, open_ui, working},
};
use crate::settings::{self, REVIEW_SKILL};

impl Ui {
    fn ai_panel(
        &mut self,
        view: &coqo_ui::gpui::Entity<PrView>,
    ) -> coqo_ui::gpui::Entity<PrAiReviewPanel> {
        self.cx.read(|cx| view.read(cx).ai_review().clone())
    }

    fn ai_stage(&mut self, view: &coqo_ui::gpui::Entity<PrView>) -> Stage {
        let panel = self.ai_panel(view);
        self.cx.read(|cx| panel.read(cx).stage().clone())
    }
}

fn prompt_of(provider: &ScriptedProvider) -> Option<String> {
    provider.calls().iter().find_map(|c| match c {
        Call::Prompt(blocks) => blocks.iter().find_map(|b| match b {
            Block::Text { text } => Some(text.clone()),
            _ => None,
        }),
        _ => None,
    })
}

#[test]
fn run_reviews_in_the_worktree_and_the_agents_drafts_wait_for_the_user() {
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn(working(&release));
    let env = Env::new(&provider, true);
    let mut ui = open_ui(&env.home, &env.daemon.paths);
    ui.cx
        .update(|cx| settings::set_local(cx, REVIEW_SKILL, "acme-backend-review"));
    let view = ui.open_pr();
    ui.click("pr-tab-ai-review");
    ui.wait_for("the run button", |ui| ui.exists("pr-ai-review-run"));
    assert!(
        env.reasons().is_empty(),
        "showing the tab checks nothing out"
    );

    ui.click("pr-ai-review-run");
    ui.wait_for("the review running", |ui| {
        ui.ai_stage(&view) == Stage::Reviewing
            && ui.exists("pr-ai-review-chat")
            && prompt_of(&provider).is_some()
    });
    // 1. Checked out for the review.
    assert_eq!(env.reasons(), [Some(CheckoutReason::Review)]);
    let worktree = env.worktrees.made.lock().unwrap().clone().unwrap();
    // 2. A session there, asked to run the skill and draft through the tool.
    let started = provider.calls().iter().find_map(|c| match c {
        Call::Start { cwd, .. } => Some(cwd.clone()),
        _ => None,
    });
    assert_eq!(started.as_deref(), Some(worktree.path.as_str()));
    let asked = prompt_of(&provider).unwrap();
    assert!(asked.contains("`acme-backend-review` skill"), "{asked}");
    assert!(asked.contains(arm::PROPOSE_TOOL), "{asked}");
    assert!(
        asked.contains(&format!("git diff {} {}", env.merge_base, env.head)),
        "{asked}"
    );
    assert!(ui.exists("pr-ai-review-progress"));
    let panel = ui.ai_panel(&view);
    let reviewer = ui
        .cx
        .read(|cx| panel.read(cx).reviewer().cloned())
        .expect("the session");
    assert_eq!(reviewer.skill.as_deref(), Some("acme-backend-review"));

    // 3. The agent calls propose_review_comments: one fits the diff, one
    // does not.
    let params = ProposeParams {
        workspace: worktree.workspace.clone(),
        session: reviewer.session.clone(),
        drafts: vec![
            DraftInput {
                path: "src/price.rs".into(),
                side: ThreadSide::New,
                lines: Some(ThreadLines { start: 6, end: 6 }),
                title: "The threshold is a magic number.".into(),
                body: "Name it, so the pricing doc and the code agree.".into(),
                suggestion: None,
                severity: DraftSeverity::Suggestion,
            },
            DraftInput {
                path: "src/price.rs".into(),
                side: ThreadSide::New,
                lines: Some(ThreadLines { start: 40, end: 40 }),
                title: "Off the diff.".into(),
                body: "Not a line of the change.".into(),
                suggestion: None,
                severity: DraftSeverity::Nit,
            },
        ],
    };
    let proposed = env
        .daemon
        .with_client(async move |client| client.request::<arm::Propose>(params).await.unwrap());
    assert_eq!(proposed.added.len(), 1);
    assert_eq!(proposed.rejected.len(), 1);
    let draft = proposed.added[0].id.0;
    assert_eq!(
        proposed.added[0].skill.as_deref(),
        Some("acme-backend-review")
    );
    let card = format!("pr-draft-{draft}");
    ui.wait_for("the draft in the tab", |ui| {
        ui.exists(&card) && ui.exists("pr-tab-ai-review-drafts")
    });
    assert!(ui.exists(&format!("pr-draft-where-{draft}")));
    let writes = |env: &Env| {
        env.host
            .calls()
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    HostCall::PendingReview | HostCall::StartReview | HostCall::AddThread { .. }
                ) || c.is_visible_write()
            })
            .count()
    };
    assert_eq!(writes(&env), 0, "drafting writes nothing to the host");

    // 4. The turn ends: the drafts stay drafts.
    release.notify_one();
    ui.wait_for("the review finished", |ui| {
        ui.ai_stage(&view) == Stage::Finished && ui.exists("pr-ai-review-again")
    });
    assert_eq!(writes(&env), 0, "nothing accepted by itself");

    // 5. The user adds it: one pending thread on the host, nothing posted.
    ui.click(&format!("pr-draft-add-{draft}"));
    // In the tab it stays listed, as in the review.
    ui.wait_for("the pending thread", |ui| {
        ui.exists(&format!("pr-draft-accepted-{draft}"))
    });
    let calls = env.host.calls();
    let adds = calls
        .iter()
        .filter(|c| matches!(c, HostCall::AddThread { .. }))
        .count();
    assert_eq!(adds, 1, "{calls:?}");
    assert!(calls.iter().all(|c| !c.is_visible_write()), "{calls:?}");
    let threads = ui.cx.read(|cx| view.read(cx).threads().clone());
    let (pending, accepted) = ui.cx.read(|cx| {
        let s = threads.read(cx);
        (s.pending_count(), s.accepted_draft_count())
    });
    assert_eq!((pending, accepted), (1, 1));
    drop(env.tmp);
}

#[test]
fn without_a_skill_the_default_review_runs() {
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn(working(&release));
    let env = Env::new(&provider, true);
    let mut ui = open_ui(&env.home, &env.daemon.paths);
    let view = ui.open_pr();
    ui.click("pr-tab-ai-review");
    ui.wait_for("the guidance", |ui| ui.exists("pr-ai-review-choose"));
    assert!(!ui.exists("pr-ai-review-run"));
    ui.click("pr-ai-review-default");
    ui.wait_for("the review running", |ui| {
        ui.ai_stage(&view) == Stage::Reviewing && prompt_of(&provider).is_some()
    });
    let asked = prompt_of(&provider).unwrap();
    assert!(asked.contains("correctness bugs first"), "{asked}");
    assert!(asked.contains(arm::PROPOSE_TOOL), "{asked}");
    assert!(ui.exists("pr-ai-review-running-title"));
    release.notify_one();
    drop(env.tmp);
}
