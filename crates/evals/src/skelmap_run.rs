// SPDX-License-Identifier: Apache-2.0

//! The live part of the skeleton-map evals (#1276): runs one
//! [`MapScenario`] against the user's own `claude` through Coqo's bridge.
//!
//! 1. The agent is asked for a skeleton of a small change on a copy of a
//!    fixture (a git repository with one commit). Every `propose_skeleton`
//!    call is a try: its result says whether it was refused, and by which
//!    rules ([`judge_result`]).
//! 2. The eval plays the user: it answers each decision and approves, and
//!    the daemon starts the build turn ("I approved ... in Coqo", #560).
//! 3. After the build it reads the drift stored with the newest walkthrough
//!    (`DriftReport`), else computes it (`skeletons/drift`).
//!
//! Nothing here judges the agent: the run is a record ([`MapRun`]).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{Context as _, Result};
use coqo_protocol::methods::agents::{
    self as agm, ContentBlock, CreateSessionParams, PermissionOutcome, QuestionAnswer,
    RespondPermissionParams, SessionId, SessionParams, SessionUpdate, ToolCallContent, ToolCallId,
    ToolCallStatus,
};
use coqo_protocol::methods::questions::QuestionStatus;
use coqo_protocol::methods::skeletons::{self as skm, SkeletonState};
use coqo_protocol::methods::walkthroughs::{self as wtm, ListParams, WalkthroughParams};
use coqo_protocol::methods::workspace as wsm;
use coqo_protocol::{Client, Subscription};
use futures_util::StreamExt as _;

use crate::skelmap::{DriftSummary, MapRun, MapScenario, judge_result};
use crate::{
    Daemon, PROVIDER, answer_question, changed_since, copy_tree, git, permission_answer, repo_root,
    snapshot,
};

/// How long the agent may take to get a skeleton accepted.
const PROPOSE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long the build and its walkthrough may take.
const BUILD_TIMEOUT: Duration = Duration::from_secs(420);
/// What git ignores in a scenario's copy (its `.git/info/exclude`).
const BUILD_OUTPUT: &[&str] = &[
    "target/",
    "node_modules/",
    "build/",
    ".gradle/",
    ".kotlin/",
    "vendor/",
    "__pycache__/",
    "dist/",
];

/// Whether `path` (relative) is build output.
fn is_build_output(path: &str) -> bool {
    BUILD_OUTPUT
        .iter()
        .any(|dir| path.starts_with(dir) || path.contains(&format!("/{dir}")))
}

/// The most of one tool result kept in the results file.
const RAW_CUT: usize = 6000;

/// A tool call as the run follows it.
#[derive(Debug, Default)]
struct Call {
    name: String,
    status: ToolCallStatus,
    text: String,
    swept: bool,
}

/// What the run has seen of the agent's tool calls.
#[derive(Debug, Default)]
struct Tracker {
    calls: HashMap<ToolCallId, Call>,
    /// The calls in the order the agent made them.
    order: Vec<ToolCallId>,
    run: MapRun,
    /// The text of the skeleton and walkthrough tools' results, for the
    /// results file.
    raw: Vec<String>,
}

/// The text of a tool call's result: its text content, else its raw
/// output.
fn result_text(content: &[ToolCallContent], raw: Option<String>) -> String {
    let text: Vec<&str> = content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Content {
                content: ContentBlock::Text { text },
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let text = if text.is_empty() {
        raw.unwrap_or_default()
    } else {
        text.join("\n")
    };
    readable(&text)
}

/// A tool's JSON result as the agent reads it: its `message`, when it has
/// one (`propose_skeleton`, `publish_walkthrough`), else the text as it is.
fn readable(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text.trim())
        .ok()
        .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_owned))
        .unwrap_or_else(|| text.to_owned())
}

impl Tracker {
    /// A tool call, new or changed.
    fn on_call(
        &mut self,
        id: &ToolCallId,
        name: Option<String>,
        status: Option<ToolCallStatus>,
        text: Option<String>,
    ) {
        if !self.calls.contains_key(id) {
            self.order.push(id.clone());
        }
        let call = self.calls.entry(id.clone()).or_default();
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            call.name = n;
        }
        if let Some(s) = status {
            call.status = s;
        }
        if let Some(t) = text.filter(|t| !t.is_empty()) {
            call.text = t;
        }
    }

    /// Records the calls seen since the last sweep, in order, once their
    /// results are in: at the end of a turn.
    fn sweep(&mut self) {
        for id in self.order.clone() {
            let Some(call) = self.calls.get_mut(&id) else {
                continue;
            };
            if call.swept {
                continue;
            }
            call.swept = true;
            let (name, text, failed) = (
                call.name.clone(),
                call.text.clone(),
                call.status == ToolCallStatus::Failed,
            );
            if name.contains("map_symbols") {
                self.run.map_symbols_calls += 1;
            } else if name.contains("propose_skeleton") {
                if self.run.map_symbols_first.is_none() {
                    self.run.map_symbols_first = Some(self.run.map_symbols_calls > 0);
                }
                self.run.tries.push(judge_result(&text));
                self.keep(&name, failed, &text);
            } else if name.contains("publish_walkthrough") {
                if failed {
                    self.run.publish_failures += 1;
                } else {
                    self.run
                        .publishes
                        .push(DriftSummary::from_publish_text(&text));
                }
                self.keep(&name, failed, &text);
            }
        }
    }

    fn keep(&mut self, name: &str, failed: bool, text: &str) {
        let text: String = text.chars().take(RAW_CUT).collect();
        self.raw.push(format!(
            "--- {name}{}\n{text}\n",
            if failed { " (failed)" } else { "" }
        ));
    }
}

/// Follows the session's updates to the end of its turn, playing the user's
/// side as the other evals do: it answers the agent's questions and allows
/// every permission but a shell command. Returns how the turn ended.
async fn follow(
    client: &Client,
    session: &SessionId,
    updates: &mut Subscription<agm::Updates>,
    tracker: &mut Tracker,
    scenario: &MapScenario,
    limit: Duration,
) -> Result<String> {
    let mut asked = HashSet::new();
    let turn = async {
        while let Some(item) = updates.next().await {
            match item?.event {
                SessionUpdate::PermissionRequested(request) if request.is_question() => {
                    let answers = request
                        .questions
                        .iter()
                        .map(|q| QuestionAnswer {
                            id: q.id.clone(),
                            picks: q
                                .options
                                .first()
                                .map(|o| o.value.clone())
                                .into_iter()
                                .collect(),
                            text: q.options.is_empty().then(|| scenario.answer.to_owned()),
                        })
                        .collect();
                    client
                        .request::<agm::RespondPermission>(RespondPermissionParams {
                            session: session.clone(),
                            request_id: request.id,
                            outcome: PermissionOutcome::Answered { answers },
                            remember: false,
                        })
                        .await?;
                }
                SessionUpdate::PermissionRequested(request) => {
                    client
                        .request::<agm::RespondPermission>(RespondPermissionParams {
                            session: session.clone(),
                            request_id: request.id,
                            outcome: permission_answer(&request),
                            remember: false,
                        })
                        .await?;
                }
                SessionUpdate::ToolCall(call) => {
                    let raw = call
                        .raw_output
                        .as_ref()
                        .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned));
                    tracker.on_call(
                        &call.id,
                        Some(call.name.clone().unwrap_or_else(|| call.title.clone())),
                        Some(call.status),
                        Some(result_text(&call.content, raw)),
                    );
                }
                SessionUpdate::ToolCallUpdate(update) => {
                    let raw = update
                        .raw_output
                        .as_ref()
                        .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned));
                    let text = match (&update.content, raw) {
                        (Some(content), raw) => Some(result_text(content, raw)),
                        (None, raw) => raw,
                    };
                    tracker.on_call(&update.id, None, update.status, text);
                }
                SessionUpdate::Question(q) if q.status == QuestionStatus::Open => {
                    if !asked.insert(q.id) {
                        continue;
                    }
                    if q.kind.is_question() {
                        answer_question(client, &q, scenario.answer).await?;
                    }
                }
                SessionUpdate::Usage(usage) => {
                    tracker.run.tokens = usage.used_tokens.or(tracker.run.tokens);
                }
                SessionUpdate::TurnEnded {
                    stop_reason, error, ..
                } => {
                    return Ok::<_, anyhow::Error>(match error {
                        Some(e) => format!("{stop_reason:?}: {e}"),
                        None => format!("{stop_reason:?}"),
                    });
                }
                _ => {}
            }
        }
        anyhow::bail!("the session's updates ended")
    };
    let ended = match tokio::time::timeout(limit, turn).await {
        Ok(result) => result?,
        Err(_) => {
            let _ = client
                .request::<agm::Cancel>(SessionParams {
                    session: session.clone(),
                })
                .await;
            "timed out".to_owned()
        }
    };
    tracker.sweep();
    Ok(ended)
}

/// Runs one scenario; the record, and the raw text of the skeleton and
/// walkthrough tools' results.
pub async fn run(
    client: &Client,
    daemon: &Daemon,
    scenario: &MapScenario,
) -> Result<(MapRun, String)> {
    let dir = daemon.root.join("work").join(scenario.name);
    copy_tree(&repo_root().join(scenario.fixture), &dir)?;
    git(&dir, &["init", "-q", "-b", "main"])?;
    // Build output the agent's own cargo, npm or gradle makes is no change
    // of the project: it would be hundreds of drift items.
    std::fs::write(
        dir.join(".git/info/exclude"),
        BUILD_OUTPUT.join("\n") + "\n",
    )?;
    git(&dir, &["add", "-A"])?;
    git(&dir, &["commit", "-q", "-m", "base"])?;
    let before = snapshot(&dir)?;
    let ws = client
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.canonicalize()?.display().to_string()),
            ..wsm::OpenParams::default()
        })
        .await?;
    let info = client
        .request::<agm::Create>(CreateSessionParams {
            provider: PROVIDER.into(),
            cwd: ws.roots[0].path.clone(),
            workspace: Some(ws.id.0.clone()),
            title: Some(format!("eval: {}", scenario.name)),
            mode: None,
            from: None,
            parent: None,
        })
        .await?;
    let session = info.id.clone();
    let mut updates = client
        .subscribe::<agm::Updates>(
            SessionParams {
                session: session.clone(),
            },
            Some(0),
        )
        .await?;
    let mut tracker = Tracker {
        run: MapRun {
            name: scenario.name.to_owned(),
            language: scenario.language.to_owned(),
            ..MapRun::default()
        },
        ..Tracker::default()
    };
    client
        .request::<agm::Prompt>(agm::PromptParams {
            session: session.clone(),
            content: vec![ContentBlock::text(scenario.prompt)],
        })
        .await?;
    let ended = follow(
        client,
        &session,
        &mut updates,
        &mut tracker,
        scenario,
        PROPOSE_TIMEOUT,
    )
    .await?;
    tracker.run.ended.push(ended);

    // The user's side: answer the decisions, approve.
    let list = client
        .request::<skm::List>(skm::SkeletonListParams {
            workspace: ws.id.clone(),
            session: Some(session.clone()),
            all_revisions: false,
        })
        .await?;
    let proposed = list
        .skeletons
        .iter()
        .find(|s| s.state == SkeletonState::Proposed);
    tracker.run.stored = proposed.map(|s| (s.boxes, s.steps, s.decisions));
    let mut skeleton_id = None;
    if let Some(summary) = proposed {
        skeleton_id = Some(summary.id.clone());
        let skeleton = client
            .request::<skm::Get>(skm::SkeletonParams {
                id: summary.id.clone(),
                revision: Some(summary.revision),
            })
            .await?;
        for d in skeleton.decisions.iter().filter(|d| d.answer.is_none()) {
            client
                .request::<skm::Answer>(skm::AnswerDecisionParams {
                    id: skeleton.id.clone(),
                    revision: skeleton.revision,
                    decision: d.id.clone(),
                    option: d.options.first().cloned(),
                    text: d.options.is_empty().then(|| scenario.answer.to_owned()),
                })
                .await?;
        }
        match client
            .request::<skm::Approve>(skm::ApproveSkeletonParams {
                id: skeleton.id.clone(),
                revision: skeleton.revision,
                mode: None,
                note: None,
                with_notes: false,
            })
            .await
        {
            Ok(_) => tracker.run.approved = true,
            Err(e) => tracker.run.notes.push(format!("approval refused: {e}")),
        }
    } else {
        tracker
            .run
            .notes
            .push("no skeleton under review at the end of the first turn".into());
    }

    if tracker.run.approved {
        // The daemon starts the build turn itself.
        let ended = follow(
            client,
            &session,
            &mut updates,
            &mut tracker,
            scenario,
            BUILD_TIMEOUT,
        )
        .await?;
        tracker.run.ended.push(ended);
        let list = client
            .request::<wtm::List>(ListParams {
                workspace: ws.id.clone(),
                session: Some(session.clone()),
            })
            .await?;
        let mut report = None;
        if let Some(newest) = list.walkthroughs.first() {
            let w = client
                .request::<wtm::Get>(WalkthroughParams {
                    id: newest.id.clone(),
                })
                .await?;
            if w.drift.is_none() {
                tracker
                    .run
                    .notes
                    .push("the walkthrough carries no drift report".into());
            }
            report = w.drift.map(|r| (r, "walkthrough"));
        } else {
            tracker
                .run
                .notes
                .push("no walkthrough was published".into());
        }
        if report.is_none()
            && let Some(id) = skeleton_id
        {
            let r = client
                .request::<skm::Drift>(skm::DriftParams { id, revision: None })
                .await
                .context("skeletons/drift")?;
            report = Some((r, "work tree"));
        }
        if let Some((r, source)) = report {
            if !r.sources.is_empty() {
                tracker.run.notes.push(format!(
                    "links from {}",
                    r.sources
                        .iter()
                        .map(|s| format!("{}: {:?}/{:?}", s.language, s.server, s.used))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            tracker.run.final_drift = Some((DriftSummary::from_report(&r), source));
        }
    }
    tracker.run.changed = changed_since(&before, &dir)?
        .into_iter()
        .filter(|p| !is_build_output(p))
        .collect();
    let _ = client
        .request::<agm::Close>(SessionParams { session })
        .await;
    Ok((tracker.run, tracker.raw.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_json_result_is_read_as_its_message() {
        assert_eq!(
            readable(r#"{"id":"s","message":"Proposed skeleton `s` revision 1.\nDRIFT: 1 item"}"#),
            "Proposed skeleton `s` revision 1.\nDRIFT: 1 item"
        );
        // Not JSON, or JSON with no message: as it is.
        assert_eq!(
            readable("the skeleton was not proposed: 1 problem."),
            "the skeleton was not proposed: 1 problem."
        );
        assert_eq!(readable(r#"{"id":"s"}"#), r#"{"id":"s"}"#);
    }

    #[test]
    fn build_output_is_no_change_of_the_project() {
        assert!(is_build_output("target/debug/app"));
        assert!(is_build_output("crates/app/target/debug/app"));
        assert!(is_build_output("node_modules/x/index.js"));
        assert!(!is_build_output("crates/app/src/main.rs"));
        assert!(!is_build_output("src/targets.rs"));
    }
}
