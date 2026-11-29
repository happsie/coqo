// SPDX-License-Identifier: Apache-2.0

//! Problems (#50): what the language servers say is wrong, at a glance.
//!
//! [`Problems`] (one per app) follows `lsp/events` of every workspace a
//! window shows and keeps each file's last pushed diagnostics. The status
//! bar's "3 problems" reads its counts; clicking it opens the Problems tab
//! ([`view::ProblemsTab`]): problems grouped by file, severity filters, and
//! a click jumps to the place. Both follow the server's pushes, so they
//! change as soon as it publishes.

mod view;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use coqo_protocol::methods::lsp::{
    self as lspm, Diagnostic, FileDiagnostics, LspEvent, Severity, Target,
};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task},
    slots::{Slot, Slots},
};

use crate::daemon::{Daemon, DaemonEvent};

/// How bad, in the three steps the panel filters by. A hint is information;
/// a server that did not say is an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warning,
    Info,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Error, Level::Warning, Level::Info];

    pub fn of(d: &Diagnostic) -> Level {
        match d.severity {
            None | Some(Severity::Error) => Level::Error,
            Some(Severity::Warning) => Level::Warning,
            Some(Severity::Information | Severity::Hint) => Level::Info,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Level::Error => "Errors",
            Level::Warning => "Warnings",
            Level::Info => "Info",
        }
    }
}

/// How many problems of each level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
}

impl Counts {
    pub fn total(&self) -> usize {
        self.errors + self.warnings + self.info
    }

    pub fn of(&self, level: Level) -> usize {
        match level {
            Level::Error => self.errors,
            Level::Warning => self.warnings,
            Level::Info => self.info,
        }
    }

    /// The status bar's text: "0 problems", "1 problem", "3 problems".
    pub fn label(&self) -> String {
        match self.total() {
            1 => "1 problem".to_owned(),
            n => format!("{n} problems"),
        }
    }
}

/// One file's problems, from one server.
#[derive(Clone, Debug)]
pub struct FileProblems {
    pub target: Target,
    pub uri: String,
    pub server: String,
    /// The buffer revision they are for, when the server said.
    pub rev: Option<u64>,
    /// Bumped on every push, so a view applies each set once.
    pub generation: u64,
    pub diagnostics: Vec<Diagnostic>,
}

impl FileProblems {
    /// A sort key: workspace files by path first.
    fn order(&self) -> (u8, String) {
        match &self.target {
            Target::Workspace { root, path } => (0, format!("{}/{path}", root.0)),
            Target::External { path } => (1, path.clone()),
            Target::Virtual { name, .. } => (2, name.clone()),
        }
    }
}

type Key = (String, Target);

#[derive(Default)]
struct Entry {
    files: HashMap<Key, FileProblems>,
    _follow: Option<Task<()>>,
}

/// The diagnostics of every workspace a window shows. See the module docs.
#[derive(Default)]
pub struct Problems {
    workspaces: HashMap<WorkspaceId, Entry>,
    /// The last [`FileProblems::generation`] given out.
    generation: u64,
    _daemon: Option<Subscription>,
}

struct GlobalProblems(Entity<Problems>);

impl Global for GlobalProblems {}

/// Create the app's [`Problems`] and the status bar's count.
pub fn init(cx: &mut App) {
    let problems = cx.new(|cx| {
        let mut this = Problems::default();
        if let Some(daemon) = Daemon::global(cx) {
            this._daemon = Some(cx.subscribe(
                &daemon,
                |this: &mut Problems, _, event: &DaemonEvent, cx| {
                    if matches!(event, DaemonEvent::Connected) {
                        let ids: Vec<WorkspaceId> = this.workspaces.keys().cloned().collect();
                        this.workspaces.clear();
                        for id in ids {
                            this.watch(id, cx);
                        }
                    }
                },
            ));
        }
        this
    });
    cx.set_global(GlobalProblems(problems));
    Slots::register(cx, Slot::StatusBarStart, "problems", 10, view::status_item);
    view::init(cx);
}

impl Problems {
    pub fn global(cx: &App) -> Option<Entity<Problems>> {
        cx.try_global::<GlobalProblems>().map(|g| g.0.clone())
    }

    /// Follow `workspace`'s diagnostics (once). The log is replayed from its
    /// start, so what was pushed before is here too.
    pub fn watch(&mut self, workspace: WorkspaceId, cx: &mut Context<Self>) {
        if self.workspaces.contains_key(&workspace) {
            return;
        }
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let events = daemon.read(cx).subscribe_since::<lspm::Events>(
            lspm::EventsParams {
                workspace: workspace.clone(),
            },
            0,
        );
        let ws = workspace.clone();
        let follow = cx.spawn(async move |this, cx| {
            let Ok(mut stream) = events.await else {
                return;
            };
            while let Some(item) = stream.next().await {
                let Ok(item) = item else { continue };
                if let LspEvent::Diagnostics(fd) = item.event {
                    let alive = this.update(cx, |this, cx| this.received(&ws, fd, cx));
                    if alive.is_err() {
                        return;
                    }
                }
            }
        });
        self.workspaces.insert(
            workspace,
            Entry {
                files: HashMap::new(),
                _follow: Some(follow),
            },
        );
    }

    fn received(&mut self, workspace: &WorkspaceId, fd: FileDiagnostics, cx: &mut Context<Self>) {
        let Some(entry) = self.workspaces.get_mut(workspace) else {
            return;
        };
        self.generation += 1;
        let key = (fd.server.clone(), fd.target.clone());
        if fd.diagnostics.is_empty() {
            entry.files.remove(&key);
        } else {
            entry.files.insert(
                key,
                FileProblems {
                    target: fd.target,
                    uri: fd.uri,
                    server: fd.server,
                    rev: fd.rev,
                    generation: self.generation,
                    diagnostics: fd.diagnostics,
                },
            );
        }
        cx.notify();
    }

    /// The files with problems, in path order.
    pub fn files(&self, workspace: &WorkspaceId) -> Vec<&FileProblems> {
        let mut files: Vec<&FileProblems> = self
            .workspaces
            .get(workspace)
            .map(|e| e.files.values().collect())
            .unwrap_or_default();
        files.sort_by_key(|f| (f.order(), f.server.clone()));
        files
    }

    pub fn counts(&self, workspace: &WorkspaceId) -> Counts {
        let mut counts = Counts::default();
        for f in self.files(workspace) {
            for d in &f.diagnostics {
                match Level::of(d) {
                    Level::Error => counts.errors += 1,
                    Level::Warning => counts.warnings += 1,
                    Level::Info => counts.info += 1,
                }
            }
        }
        counts
    }
}
