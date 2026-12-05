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

use std::collections::{BTreeMap, HashMap, HashSet};

use coqo_protocol::methods::lsp::{
    self as lspm, Diagnostic, FileDiagnostics, LspEvent, Severity, Target,
};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    gpui::{App, AppContext as _, Context, Entity, EntityId, Global, Subscription},
    slots::{Slot, Slots},
};

use crate::resume::{Resumable, Update};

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
    /// This file's identity without its diagnostics.
    pub(crate) fn clone_without_diagnostics(&self) -> Self {
        Self {
            target: self.target.clone(),
            uri: self.uri.clone(),
            server: self.server.clone(),
            rev: self.rev,
            generation: self.generation,
            diagnostics: Vec::new(),
        }
    }

    /// A sort key: workspace files by path first, then by server.
    fn order(&self) -> Key {
        key(&self.target, &self.server)
    }

    fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for d in &self.diagnostics {
            match Level::of(d) {
                Level::Error => counts.errors += 1,
                Level::Warning => counts.warnings += 1,
                Level::Info => counts.info += 1,
            }
        }
        counts
    }
}

/// The order key of a file: see [`FileProblems::order`].
type Key = (u8, String, String);

/// The key of `target`'s set from `server`. A target's sets are next to
/// each other, from the smallest key (server `""`) on.
fn key(target: &Target, server: &str) -> Key {
    let (kind, path) = match target {
        Target::Workspace { root, path } => (0, format!("{}/{path}", root.0)),
        Target::External { path } => (1, path.clone()),
        Target::Virtual { name, .. } => (2, name.clone()),
    };
    (kind, path, server.to_owned())
}

struct Entry {
    /// Kept in path order, so a push costs one insert, not a sort of all.
    files: BTreeMap<Key, FileProblems>,
    /// The counts of `files`, kept current by each push.
    counts: Counts,
    /// The snapshot of `lsp/problems`, then `lsp/events` after it. Dropping
    /// it stops following; it resnapshots after a `RESUME_GAP`.
    _feed: Entity<Resumable<lspm::ProblemsResult, LspEvent>>,
    _follow: Subscription,
}

/// The diagnostics of every workspace a window shows. See the module docs.
#[derive(Default)]
pub struct Problems {
    workspaces: HashMap<WorkspaceId, Entry>,
    /// The views that follow each workspace; it is followed while any does.
    holders: HashMap<WorkspaceId, HashSet<EntityId>>,
    /// The last [`FileProblems::generation`] given out.
    generation: u64,
}

struct GlobalProblems(Entity<Problems>);

impl Global for GlobalProblems {}

/// Create the app's [`Problems`] and the status bar's count.
pub fn init(cx: &mut App) {
    let problems = cx.new(|_| Problems::default());
    cx.set_global(GlobalProblems(problems));
    Slots::register(cx, Slot::StatusBarStart, "problems", 10, view::status_item);
    view::init(cx);
}

impl Problems {
    pub fn global(cx: &App) -> Option<Entity<Problems>> {
        cx.try_global::<GlobalProblems>().map(|g| g.0.clone())
    }

    /// `holder` (a view) follows `workspace`'s diagnostics, until it calls
    /// [`unwatch`](Self::unwatch) (or is released: call it then). The
    /// workspace is followed once, however many views hold it. It starts from the daemon's
    /// snapshot (`lsp/problems`), not from the start of the event log, which
    /// the daemon trims; it follows the log from there, and takes a fresh
    /// snapshot after a gap or a reconnect (see [`Resumable`]).
    pub fn watch(&mut self, workspace: WorkspaceId, holder: EntityId, cx: &mut Context<Self>) {
        self.holders
            .entry(workspace.clone())
            .or_default()
            .insert(holder);
        if self.workspaces.contains_key(&workspace) {
            return;
        }
        let ws = workspace.clone();
        let feed = cx.new(|cx| {
            Resumable::follow::<lspm::Problems, lspm::Events>(
                lspm::ServersParams {
                    workspace: workspace.clone(),
                },
                |result| result.seq,
                lspm::EventsParams {
                    workspace: workspace.clone(),
                },
                cx,
            )
        });
        let follow = cx.subscribe(&feed, move |this, _, update, cx| match update {
            Update::Snapshot(snapshot) => this.replace(&ws, snapshot.files.clone(), cx),
            Update::Event(item) => {
                if let LspEvent::Diagnostics(fd) = &item.event {
                    this.received(&ws, fd.clone(), cx);
                }
            }
        });
        self.workspaces.insert(
            workspace,
            Entry {
                files: BTreeMap::new(),
                counts: Counts::default(),
                _feed: feed,
                _follow: follow,
            },
        );
    }

    /// `holder` no longer follows `workspace`; the last one to let go stops
    /// the feed and frees its diagnostics.
    pub fn unwatch(&mut self, workspace: &WorkspaceId, holder: EntityId, cx: &mut Context<Self>) {
        let Some(holders) = self.holders.get_mut(workspace) else {
            return;
        };
        holders.remove(&holder);
        if holders.is_empty() {
            self.holders.remove(workspace);
            if self.workspaces.remove(workspace).is_some() {
                cx.notify();
            }
        }
    }

    /// Whether `workspace` is followed.
    #[cfg(test)]
    pub fn is_watching(&self, workspace: &WorkspaceId) -> bool {
        self.workspaces.contains_key(workspace)
    }

    /// A snapshot replaces everything known of `workspace`.
    fn replace(
        &mut self,
        workspace: &WorkspaceId,
        files: Vec<FileDiagnostics>,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.workspaces.get_mut(workspace) {
            entry.files.clear();
            entry.counts = Counts::default();
        }
        for fd in files {
            self.received(workspace, fd, cx);
        }
        cx.notify();
    }

    fn received(&mut self, workspace: &WorkspaceId, fd: FileDiagnostics, cx: &mut Context<Self>) {
        let Some(entry) = self.workspaces.get_mut(workspace) else {
            return;
        };
        self.generation += 1;
        let file = FileProblems {
            target: fd.target,
            uri: fd.uri,
            server: fd.server,
            rev: fd.rev,
            generation: self.generation,
            diagnostics: fd.diagnostics,
        };
        let key = file.order();
        let old = if file.diagnostics.is_empty() {
            entry.files.remove(&key)
        } else {
            let new = file.counts();
            entry.counts.errors += new.errors;
            entry.counts.warnings += new.warnings;
            entry.counts.info += new.info;
            entry.files.insert(key, file)
        };
        if let Some(old) = old {
            let old = old.counts();
            entry.counts.errors -= old.errors;
            entry.counts.warnings -= old.warnings;
            entry.counts.info -= old.info;
        }
        cx.notify();
    }

    /// The files with problems, in path order.
    pub fn files(&self, workspace: &WorkspaceId) -> Vec<&FileProblems> {
        self.workspaces
            .get(workspace)
            .map(|e| e.files.values().collect())
            .unwrap_or_default()
    }

    /// `target`'s sets, one per server, found by key rather than by a walk
    /// over every file: each file tab asks on every push.
    pub fn files_for<'a>(
        &'a self,
        workspace: &WorkspaceId,
        target: &'a Target,
    ) -> impl Iterator<Item = &'a FileProblems> + 'a {
        let start = key(target, "");
        let (kind, path) = (start.0, start.1.clone());
        self.workspaces
            .get(workspace)
            .into_iter()
            .flat_map(move |e| e.files.range(start.clone()..))
            .take_while(move |(k, _)| k.0 == kind && k.1 == path)
            .map(|(_, f)| f)
            .filter(move |f| f.target == *target)
    }

    pub fn counts(&self, workspace: &WorkspaceId) -> Counts {
        self.workspaces
            .get(workspace)
            .map(|e| e.counts)
            .unwrap_or_default()
    }
}
