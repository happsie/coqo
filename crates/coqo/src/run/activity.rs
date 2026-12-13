// SPDX-License-Identifier: Apache-2.0

//! Every run of every workspace (ADR 0066), kept current: one
//! [`RunActivity`] per app follows `run/list` + `run/changes` with a
//! [`Resumable`], so a reattach after a daemon or UI restart replays what
//! changed meanwhile or takes a new list. The Run tabs, the strip's Run
//! button and the worktree pills read it.

use std::collections::BTreeMap;

use coqo_protocol::methods::{
    run::{Changes, List, RunEvent, RunInfo, RunList, RunListParams, RunState},
    workspace::WorkspaceId,
};
use coqo_ui::gpui::{App, AppContext as _, Context, Entity, Global, Subscription};

use crate::resume::{Resumable, Update};

/// Every run, by (workspace, configuration). See the module docs.
pub struct RunActivity {
    runs: BTreeMap<(WorkspaceId, String), RunInfo>,
    _feed: Entity<Resumable<RunList, RunEvent>>,
    _subscription: Subscription,
}

impl std::fmt::Debug for RunActivity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunActivity")
            .field("runs", &self.runs.len())
            .finish_non_exhaustive()
    }
}

struct GlobalRuns(Entity<RunActivity>);

impl Global for GlobalRuns {}

/// Create the app's [`RunActivity`], or return it if it was made.
pub fn init(cx: &mut App) -> Entity<RunActivity> {
    if let Some(runs) = RunActivity::global(cx) {
        return runs;
    }
    let runs = cx.new(RunActivity::new);
    cx.set_global(GlobalRuns(runs.clone()));
    runs
}

impl RunActivity {
    fn new(cx: &mut Context<Self>) -> Self {
        let feed = cx.new(|cx| {
            Resumable::follow::<List, Changes>(
                RunListParams {},
                |list| list.seq,
                RunListParams {},
                cx,
            )
        });
        let subscription = cx.subscribe(&feed, |this, _, update, cx| {
            match update {
                Update::Snapshot(list) => {
                    this.runs = list
                        .runs
                        .iter()
                        .map(|r| ((r.workspace.clone(), r.config.clone()), r.clone()))
                        .collect();
                }
                Update::Event(event) => this.apply(event.event.clone()),
            }
            cx.notify();
        });
        Self {
            runs: BTreeMap::new(),
            _feed: feed,
            _subscription: subscription,
        }
    }

    /// The app's runs, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<RunActivity>> {
        cx.try_global::<GlobalRuns>().map(|g| g.0.clone())
    }

    fn apply(&mut self, event: RunEvent) {
        match event {
            RunEvent::Changed { run } => {
                self.runs
                    .insert((run.workspace.clone(), run.config.clone()), run);
            }
            RunEvent::Removed { workspace, config } => {
                self.runs.remove(&(workspace, config));
            }
        }
    }

    /// Take in a run a call returned, before `run/changes` brings it. The
    /// feed may have brought something newer meanwhile (a run that exits at
    /// once is `exited` there before its start's answer says `running`):
    /// that stays.
    pub fn upsert(&mut self, run: RunInfo, cx: &mut Context<Self>) {
        if let Some(known) = self.get(&run.workspace, &run.config)
            && !newer(&run, known)
        {
            return;
        }
        self.apply(RunEvent::Changed { run });
        cx.notify();
    }

    /// The run of `config` in `workspace`, if it ran in this daemon.
    pub fn get(&self, workspace: &WorkspaceId, config: &str) -> Option<&RunInfo> {
        self.runs.get(&(workspace.clone(), config.to_owned()))
    }

    /// `workspace`'s runs, by configuration name.
    pub fn of<'a>(&'a self, workspace: &'a WorkspaceId) -> impl Iterator<Item = &'a RunInfo> {
        self.runs
            .range((workspace.clone(), String::new())..)
            .take_while(move |((w, _), _)| w == workspace)
            .map(|(_, r)| r)
    }

    /// Every run.
    #[cfg(test)]
    pub fn all(&self) -> impl Iterator<Item = &RunInfo> {
        self.runs.values()
    }
}

/// Whether `run`, a call's answer, says more than `known`: a later
/// terminal (terminal ids only grow in a daemon), or the same one ended
/// where `known` still runs.
fn newer(run: &RunInfo, known: &RunInfo) -> bool {
    match run.terminal.0.cmp(&known.terminal.0) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => !(run.state.is_running() && !known.state.is_running()),
    }
}

/// What a worktree pill shows of its worktree's runs (docs/design/run.md,
/// "On the worktree pills").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PillRuns {
    /// Some run runs.
    pub running: bool,
    /// Some run ended with a failure since it last started.
    pub failed: bool,
    /// The tooltip's lines: "Running: API · :43121, Worker", then one per
    /// failure ("Web exited with code 1").
    pub lines: Vec<String>,
}

impl PillRuns {
    /// The pill's state for `workspace`'s runs, or `None` when none runs
    /// or failed (a stopped or cleanly ended run shows nothing).
    pub fn of(workspace: &WorkspaceId, cx: &App) -> Option<Self> {
        let runs = RunActivity::global(cx)?;
        let runs = runs.read(cx);
        let mut running = Vec::new();
        let mut failed = Vec::new();
        for run in runs.of(workspace) {
            match &run.state {
                RunState::Running => running.push(match run.port {
                    Some(port) => format!("{} · :{port}", run.config),
                    None => run.config.clone(),
                }),
                RunState::Exited { code } if run.state.failed() => failed.push(match code {
                    Some(code) => format!("{} exited with code {code}", run.config),
                    None => format!("{} ended by a signal", run.config),
                }),
                _ => {}
            }
        }
        if running.is_empty() && failed.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        if !running.is_empty() {
            lines.push(format!("Running: {}", running.join(", ")));
        }
        Some(Self {
            running: !running.is_empty(),
            failed: !failed.is_empty(),
            lines: lines.into_iter().chain(failed).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::{
        run::{RunInfo, RunState},
        terminal::TerminalId,
        workspace::WorkspaceId,
    };

    use super::newer;

    fn run(terminal: u64, state: RunState) -> RunInfo {
        RunInfo {
            workspace: WorkspaceId("w".into()),
            config: "API".into(),
            terminal: TerminalId(terminal),
            port: None,
            state,
            started_at_ms: 0,
            ended_at_ms: None,
            command: "true".into(),
            cwd: "/".into(),
            agent: None,
        }
    }

    #[test]
    fn a_late_answer_never_hides_what_the_feed_brought() {
        let exited = RunState::Exited { code: Some(3) };
        // The start's answer after the feed's exit: the exit stays.
        assert!(!newer(&run(2, RunState::Running), &run(2, exited)));
        // An older run's answer after a newer run started.
        assert!(!newer(
            &run(1, RunState::Stopped),
            &run(2, RunState::Running)
        ));
        // A stop's answer, a new run's answer.
        assert!(newer(
            &run(2, RunState::Stopped),
            &run(2, RunState::Running)
        ));
        assert!(newer(
            &run(3, RunState::Running),
            &run(2, RunState::Stopped)
        ));
    }
}
