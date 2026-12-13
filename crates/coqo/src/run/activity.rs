// SPDX-License-Identifier: Apache-2.0

//! Every run of every workspace (ADR 0066), kept current: one
//! [`RunActivity`] per app follows `run/list` + `run/changes` with a
//! [`Resumable`], so a reattach after a daemon or UI restart replays what
//! changed meanwhile or takes a new list. The Run tabs, the strip's Run
//! button and the worktree pills read it.

use std::collections::BTreeMap;

use coqo_protocol::methods::{
    run::{Changes, List, RunEvent, RunInfo, RunList, RunListParams},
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

    /// Take in a run a call returned, before `run/changes` brings it.
    pub fn upsert(&mut self, run: RunInfo, cx: &mut Context<Self>) {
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
