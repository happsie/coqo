// SPDX-License-Identifier: Apache-2.0

//! The wake service and `await_agent` (#992) over the real router, with
//! the fake agent: a parent hears once when its child is done or waits, a
//! busy one hears once its turn ends (one prompt, one note per child), a
//! closed one never, and a restart replays nothing. `await_agent` returns
//! as soon as what it waits for holds.

use super::*;

async fn set_status(h: &Harness, session: &SessionId, text: &str, state: agm::StatusState) {
    h.ui.request::<agm::SetStatus>(SetStatusParams {
        session: session.clone(),
        status: text.into(),
        state: Some(state),
        progress: None,
    })
    .await
    .unwrap();
}

/// `session`'s whole transcript.
async fn transcript(h: &Harness, session: &SessionId) -> Vec<agm::SessionUpdate> {
    let head = head(h, session).await;
    let mut out = Vec::new();
    if head == 0 {
        return out;
    }
    let mut feed = updates(h, session, 0).await;
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let update = feed.next().await.unwrap().unwrap();
            out.push(update.event);
            if update.seq >= head {
                return;
            }
        }
    })
    .await
    .expect("the transcript");
    out
}

/// The notes of each prompt from Coqo in `updates`.
fn notes_in(updates: &[agm::SessionUpdate]) -> Vec<Vec<agm::ChildNote>> {
    updates
        .iter()
        .filter_map(|u| match u {
            agm::SessionUpdate::UserMessage {
                from: Some(agm::PromptSource::Child { notes }),
                content,
            } => {
                let texts: Vec<String> = notes.iter().map(agm::ChildNote::prompt).collect();
                let sent: Vec<String> = content
                    .iter()
                    .map(|c| match c {
                        agm::ContentBlock::Text { text } => text.clone(),
                        other => panic!("{other:?}"),
                    })
                    .collect();
                assert_eq!(sent, texts, "one text block per note");
                Some(notes.clone())
            }
            _ => None,
        })
        .collect()
}

/// The notes of the next prompt from Coqo on `feed`, once its turn ended.
async fn next_notes(feed: &mut coqo_protocol::Subscription<agm::Updates>) -> Vec<agm::ChildNote> {
    tokio::time::timeout(TIMEOUT, async {
        let mut notes = None;
        loop {
            match feed.next().await.unwrap().unwrap().event {
                agm::SessionUpdate::UserMessage {
                    from: Some(agm::PromptSource::Child { notes: n }),
                    ..
                } => notes = Some(n),
                agm::SessionUpdate::TurnEnded { .. } => {
                    if let Some(n) = notes.take() {
                        return n;
                    }
                }
                _ => {}
            }
        }
    })
    .await
    .expect("a note")
}

/// Waits until the wake service has handled every change so far: a new
/// parent in `ws` hears that its new child is done. The service handles
/// changes in order, one at a time.
async fn caught_up(h: &Harness, ws: &WorkspaceInfo) {
    let parent = h.session(ws, "Sentinel", None).await;
    let child = h.session(ws, "Sentinel's child", Some(&parent)).await;
    let mut feed = updates(h, &parent.session, head(h, &parent.session).await).await;
    set_status(h, &child.session, "Nothing to do", agm::StatusState::Done).await;
    let notes = next_notes(&mut feed).await;
    assert_eq!(notes[0].session, child.session);
}

#[tokio::test]
async fn an_idle_parent_gets_one_note_when_its_child_is_done() {
    let t = team().await;
    let (home, child) = (&t.home.session, &t.child.session);
    t.h.ui
        .request::<agm::SetCriteria>(SetCriteriaParams {
            session: child.clone(),
            criteria: vec![
                CriterionInput {
                    id: Some("AC1".into()),
                    text: Some("The lexer has its own module".into()),
                    status: Some(CriterionStatus::Met),
                    evidence: None,
                },
                CriterionInput {
                    id: Some("AC2".into()),
                    text: Some("Tests pass".into()),
                    status: None,
                    evidence: None,
                },
            ],
            replace: true,
        })
        .await
        .unwrap();
    let mut feed = updates(&t.h, home, head(&t.h, home).await).await;
    set_status(
        &t.h,
        child,
        "Split into three modules.",
        agm::StatusState::Done,
    )
    .await;
    let notes = next_notes(&mut feed).await;
    assert_eq!(
        notes,
        [agm::ChildNote {
            session: child.clone(),
            title: "Split the parser".into(),
            place: "alpha · feature".into(),
            state: agm::AgentState::Done,
            text: "is done: Split into three modules; 1 of 2 criteria met.".into(),
        }]
    );
    // A normal turn: the parent ran it, and is done.
    assert_eq!(session_info(&t.h, home).await.state, agm::AgentState::Done);

    // Once: changes while it stays done wake nobody; waiting for the user
    // does, with the reason.
    t.h.ui
        .request::<agm::Rename>(agm::RenameParams {
            session: child.clone(),
            title: "Split the parser up".into(),
        })
        .await
        .unwrap();
    t.h.ui
        .request::<agm::SetStatus>(SetStatusParams {
            session: child.clone(),
            status: "Tidying up".into(),
            state: None,
            progress: None,
        })
        .await
        .unwrap();
    set_status(&t.h, child, "Which cache?", agm::StatusState::Blocked).await;
    let notes = next_notes(&mut feed).await;
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].state, agm::AgentState::Blocked);
    assert_eq!(
        notes[0].prompt(),
        "Agent *Split the parser up* (alpha · feature) is waiting for the user: Which cache? \
         The user answers in the child's worktree."
    );
    assert_eq!(notes_in(&transcript(&t.h, home).await).len(), 2);
}

#[tokio::test]
async fn a_busy_parent_gets_one_merged_note_after_its_turn() {
    let t = team().await;
    let home = &t.home.session;
    let other =
        t.h.session(&t.beta.workspace, "Fix the build", Some(&t.home))
            .await;
    let release = Arc::new(Notify::new());
    t.h.agent.push_turn(working(&release));
    let mut feed = updates(&t.h, home, head(&t.h, home).await).await;
    t.h.ui
        .request::<agm::Prompt>(agm::PromptParams {
            session: home.clone(),
            content: vec![agm::ContentBlock::text("Plan the release")],
        })
        .await
        .unwrap();

    // Both children finish during the parent's turn; the child's newer
    // note replaces its older one.
    let child = &t.child.session;
    set_status(&t.h, child, "Which parser?", agm::StatusState::Blocked).await;
    set_status(&t.h, child, "Parser split", agm::StatusState::Done).await;
    set_status(&t.h, &other.session, "Build fixed", agm::StatusState::Done).await;
    caught_up(&t.h, &t.alpha.workspace).await;
    assert!(
        notes_in(&transcript(&t.h, home).await).is_empty(),
        "nothing during the turn"
    );

    release.notify_one();
    let notes = next_notes(&mut feed).await;
    let got: Vec<(&SessionId, &str)> = notes
        .iter()
        .map(|n| (&n.session, n.text.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (child, "is done: Parser split."),
            (&other.session, "is done: Build fixed."),
        ]
    );
    assert_eq!(notes[1].place, "beta · main");
    assert_eq!(notes_in(&transcript(&t.h, home).await).len(), 1);
}

#[tokio::test]
async fn permission_requests_never_wake_the_parent_but_done_does() {
    let t = team().await;
    let (home, child) = (&t.home.session, &t.child.session);
    let ask = |n: usize| coqo_agents::PermissionAsk {
        title: format!("Run command {n}"),
        tool_call: None,
        options: vec![agm::PermissionOption {
            id: "allow-once".into(),
            name: "Allow once".into(),
            kind: agm::PermissionOptionKind::AllowOnce,
        }],
        questions: Vec::new(),
    };
    let mut steps: Vec<Step> = (0..5).map(|n| Step::Permission(ask(n))).collect();
    // The turn goes on after the requests, so the child isn't done yet.
    let release = Arc::new(Notify::new());
    steps.extend(working(&release));
    t.h.agent.push_turn(steps);

    let mut home_feed = updates(&t.h, home, head(&t.h, home).await).await;
    let mut child_feed = updates(&t.h, child, head(&t.h, child).await).await;
    t.h.ui
        .request::<agm::Prompt>(agm::PromptParams {
            session: child.clone(),
            content: vec![agm::ContentBlock::text("Go")],
        })
        .await
        .unwrap();
    let mut answered = 0;
    tokio::time::timeout(TIMEOUT, async {
        while answered < 5 {
            let update = child_feed.next().await.unwrap().unwrap();
            if let agm::SessionUpdate::PermissionRequested(r) = update.event {
                // The state is the child's own, and still visible.
                assert_eq!(
                    session_info(&t.h, child).await.state,
                    agm::AgentState::NeedsPermission
                );
                t.h.ui
                    .request::<agm::RespondPermission>(agm::RespondPermissionParams {
                        session: child.clone(),
                        request_id: r.id,
                        outcome: agm::PermissionOutcome::Selected {
                            option_id: "allow-once".into(),
                        },
                        remember: false,
                    })
                    .await
                    .unwrap();
                answered += 1;
            }
        }
    })
    .await
    .expect("five requests");
    caught_up(&t.h, &t.alpha.workspace).await;
    assert!(
        notes_in(&transcript(&t.h, home).await).is_empty(),
        "no note for a permission request"
    );

    // Working, then done: it wakes once, for done.
    assert_eq!(
        session_info(&t.h, child).await.state,
        agm::AgentState::Working
    );
    release.notify_one();
    let notes = next_notes(&mut home_feed).await;
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].state, agm::AgentState::Done);
    assert_eq!(notes_in(&transcript(&t.h, home).await).len(), 1);
}

#[tokio::test]
async fn a_closed_parent_is_not_woken() {
    let t = team().await;
    let home = &t.home.session;
    t.h.ui
        .request::<agm::Close>(agm::SessionParams {
            session: home.clone(),
        })
        .await
        .unwrap();
    set_status(
        &t.h,
        &t.child.session,
        "Parser split",
        agm::StatusState::Done,
    )
    .await;
    caught_up(&t.h, &t.alpha.workspace).await;
    assert!(notes_in(&transcript(&t.h, home).await).is_empty());
}

#[tokio::test]
async fn a_restart_replays_no_notes() {
    let t = team().await;
    let (home, child) = (t.home.session.clone(), t.child.session.clone());
    let alpha = t.alpha.workspace.clone();
    let mut feed = updates(&t.h, &home, head(&t.h, &home).await).await;
    set_status(&t.h, &child, "Parser split", agm::StatusState::Done).await;
    next_notes(&mut feed).await;
    drop(feed);
    let Team { h, .. } = t;

    // After a restart, a change to the done child that isn't a new state
    // wakes nobody.
    let h = h.restart().await;
    h.ui.request::<agm::Rename>(agm::RenameParams {
        session: child.clone(),
        title: "Split the parser up".into(),
    })
    .await
    .unwrap();
    caught_up(&h, &alpha).await;
    assert_eq!(notes_in(&transcript(&h, &home).await).len(), 1);
}

#[tokio::test]
async fn await_agent_returns_when_one_child_is_done_and_reports_a_question() {
    let t = team().await;
    let home = &t.home.session;
    let child = &t.child.session;
    let other =
        t.h.session(&t.beta.workspace, "Fix the build", Some(&t.home))
            .await;
    let both = json!([child.0, other.session.0]);

    // `any`: one child done is enough.
    let mut feed = updates(&t.h, home, head(&t.h, home).await).await;
    let (result, ()) = tokio::join!(
        t.home.call(
            "await_agent",
            json!({ "sessions": both, "until": "any", "timeout_s": 30 }),
        ),
        set_status(&t.h, &other.session, "Build fixed", agm::StatusState::Done),
    );
    let result = result.unwrap();
    assert!(!result.is_error, "{}", result.text);
    let v = result.structured.unwrap();
    assert_eq!(v["met"], true, "{v}");
    assert_eq!(v["sessions"][0]["state"], "idle", "{v}");
    assert_eq!(v["sessions"][1]["state"], "done", "{v}");
    assert_eq!(v["sessions"][1]["status"], "Build fixed");
    // `done` waits for both: not yet, after its timeout.
    let (_, v) = t
        .home
        .ok(
            "await_agent",
            json!({ "sessions": both, "until": "done", "timeout_s": 1 }),
        )
        .await;
    assert_eq!(v["met"], false, "{v}");

    // `needs_input`: with the child's question. The parent's note about
    // the other child has run first, so their turns don't mix.
    next_notes(&mut feed).await;
    let release = Arc::new(Notify::new());
    t.h.agent.push_turn([
        Step::State(agm::AgentState::NeedsInput, Some("Which cache?".into())),
        Step::Wait(Arc::clone(&release)),
        Step::Stop(StopReason::EndTurn),
    ]);
    let (result, ()) = tokio::join!(
        t.home.call(
            "await_agent",
            json!({ "sessions": [child.0], "until": "needs_input", "timeout_s": 30 }),
        ),
        async {
            t.h.ui
                .request::<agm::Prompt>(agm::PromptParams {
                    session: child.clone(),
                    content: vec![agm::ContentBlock::text("Split the parser")],
                })
                .await
                .unwrap();
        },
    );
    let result = result.unwrap();
    assert!(!result.is_error, "{}", result.text);
    let v = result.structured.unwrap();
    assert_eq!(v["met"], true, "{v}");
    assert_eq!(v["sessions"][0]["state"], "needs_input");
    assert_eq!(v["sessions"][0]["question"], "Which cache?");
    assert!(
        result.text.contains("asks: Which cache?"),
        "{}",
        result.text
    );
    release.notify_one();

    // Only sessions in reach: beta's chat is out of alpha's, and so is
    // the caller itself.
    let refused = t
        .alpha
        .refused("await_agent", json!({ "sessions": [t.beta.session.0] }))
        .await;
    assert!(refused.contains("no open agent session"), "{refused}");
    let refused = t
        .home
        .refused("await_agent", json!({ "sessions": [home.0] }))
        .await;
    assert!(refused.contains("yourself"), "{refused}");
}
