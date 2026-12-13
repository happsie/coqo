// SPDX-License-Identifier: Apache-2.0

//! The Git sidebar pane (board 1's "Git" tab): the branch and its picker,
//! Fetch, Pull and Push beside it (#398, [`super::network`]), a commit box,
//! changed files grouped staged / unstaged (conflicts on their own) with
//! per-file stage and unstage, and the stash list.
//!
//! The branch picker is a popover over the pane, as the worktree switcher's
//! list is: it lists the local branches and ends with **New branch…**,
//! which asks for the name in the popover.
//!
//! Clicking a file opens its diff tab (staged: `HEAD` → index; unstaged:
//! index → work tree). With several roots that are repositories, chips at
//! the top pick which one the pane shows. "Draft" beside Commit asks an
//! agent for the message ([`super::draft`]).
//!
//! A renamed file shows as `R old → new` (#226). Discard (the arrow on an
//! unstaged row, or "Discard all") asks first, in a card that says what
//! each file loses: tracked files go back to their index version, and
//! untracked ones go to the trash, which the note after it can undo.

use coqo_ui::popup::popup;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    git::{self as gm, Branch, ChangedFile, FileChange, StatusEntry},
    workspace::RootId,
};
use coqo_ui::{
    ActiveTokens as _, Rgb,
    dock::{AnyTab, Dock},
    gpui::{
        AnyElement, AnyView, App, AppContext as _, Context, Entity, EntityId, FontWeight,
        InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _,
        Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
        WeakEntity, Window, deferred, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    theme::Metrics,
    widgets::{
        ButtonKind, FluentBuilder as _, Icon, TestSupportExt as _, button_frame, field_frame,
        field_frame_multiline, icon, icon_button, menu_item, popover, raised, section_label,
        spinner,
    },
};

use crate::{daemon::Daemon, diff::DiffView, files::editor::FileEditor, workspace::Workspaces};

use super::{
    diff::{self, DiffTab},
    draft::{CommitDrafter, DraftEvent, DraftRequest, DraftState},
    model::{GitModel, GitModelEvent, RootGit, StashAction},
    network,
    pr_form::{PrForm, PrFormEvent},
};

/// The pane's rows are 26 px, as on board Next-Git: the menu rows' height.
pub(super) fn row_height(cx: &App) -> coqo_ui::gpui::Pixels {
    cx.tokens().metrics.menu_row_height
}

/// How much faster a row's folder shrinks than its name, so the folder
/// gives way first.
pub(super) const FOLDER_GIVES_WAY: f32 = 1000.;

/// Whether the stash list is open, in the workspace's state (#1170).
const STASHES_OPEN_KEY: &str = "ui.git.stashes_open";

/// A click on the branch button right after a click outside closed the
/// picker is that same click: it must not open it again.
const REOPEN_GUARD: Duration = Duration::from_millis(250);

/// The picker's "New branch" form.
struct NewBranchForm {
    name: Entity<PromptInput>,
    _events: Subscription,
}

/// Which list a file row is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Staged,
    Unstaged,
    Conflicts,
}

impl Group {
    fn id(self) -> &'static str {
        match self {
            Group::Staged => "git-staged-row",
            Group::Unstaged => "git-unstaged-row",
            Group::Conflicts => "git-conflict-row",
        }
    }
}

/// A discard waiting for the user's yes (#226): what it would throw away.
#[derive(Debug)]
pub struct PendingDiscard {
    pub root: RootId,
    /// The rows to discard, as they were when asked.
    pub entries: Vec<StatusEntry>,
    /// Each tracked file's unstaged line counts (`git/diffFiles` index →
    /// work tree), once in.
    pub stats: Option<Vec<ChangedFile>>,
    /// Names of open tabs with unsaved edits to these files.
    pub dirty: Vec<String>,
    _load: Option<Task<()>>,
}

impl PendingDiscard {
    fn tracked(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.unstaged != Some(FileChange::Untracked))
            .count()
    }

    fn untracked(&self) -> usize {
        self.entries.len() - self.tracked()
    }
}

/// Whether the pane offers to discard `entry`'s unstaged change: a tracked
/// file's change, or an untracked file. An intent-to-add file, an unstaged
/// rename, a conflict or a nested repository is left to the user.
pub fn discardable(entry: &StatusEntry) -> bool {
    entry.conflict.is_none()
        && !entry.path.ends_with('/')
        && matches!(
            entry.unstaged,
            Some(
                FileChange::Modified
                    | FileChange::Deleted
                    | FileChange::TypeChanged
                    | FileChange::Untracked
            )
        )
}

/// The paths a whole-file stage or unstage of `entry` takes: a rename's
/// old path goes with it, so the pair moves together.
fn row_paths(entry: &StatusEntry, change: Option<FileChange>) -> Vec<String> {
    let mut paths = vec![entry.path.clone()];
    if change == Some(FileChange::Renamed)
        && let Some(orig) = &entry.orig_path
    {
        paths.push(orig.clone());
    }
    paths
}

/// The width the rows keep for a file's line counts (`+120 −48`).
const COUNTS_WIDTH: f32 = 60.;

/// Each side's counts for a pane made without a daemon (screenshots).
#[cfg(test)]
#[derive(Default)]
pub struct CountsForTests(pub HashMap<(RootId, bool), HashMap<String, ChangedFile>>);

#[cfg(test)]
impl coqo_ui::gpui::Global for CountsForTests {}

/// The Git pane's view.
pub struct GitPane {
    dock: WeakEntity<Dock>,
    model: Entity<GitModel>,
    message: Entity<PromptInput>,
    /// Drafts the commit message with an agent (#224).
    drafter: Entity<CommitDrafter>,
    /// The "Create pull request" form (#756).
    pr_form: Entity<PrForm>,
    /// The picker's "New branch" form, while it asks for a name.
    new_branch: Option<NewBranchForm>,
    picker_open: bool,
    /// When a click outside last closed the picker.
    picker_closed_at: Option<Instant>,
    pending_discard: Option<PendingDiscard>,
    /// Untracked folders: which are open, a trash waiting for a yes (#457).
    pub(super) folders: super::folders::Folders,
    /// The file row whose menu is open (right-click), by group and path.
    row_menu: Option<(Group, String)>,
    /// The open diff tabs the rows follow (#1170).
    watched: Vec<(EntityId, Subscription)>,
    /// The window's workspaces, which keep whether the stash list is open
    /// (#1170).
    workspaces: Option<WeakEntity<Workspaces>>,
    /// The user's last open or close of the stash list, until the saved
    /// state has it.
    stashes_open: Option<bool>,
    /// Each side's line counts per file, by root and side (`true`:
    /// staged), for the rows (#1170). Kept until the next load lands.
    counts: HashMap<(RootId, bool), HashMap<String, ChangedFile>>,
    /// The loads in flight, one per side: a newer one replaces (and
    /// cancels) the last.
    count_loads: HashMap<(RootId, bool), Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// What a file row's menu acts on.
struct RowMenu {
    group: Group,
    entry: StatusEntry,
    /// What staging the row takes (a rename's old path too).
    paths: Vec<String>,
    can_discard: bool,
    /// The row's side's diff tab, when open.
    view: Option<Entity<DiffView>>,
}

impl std::fmt::Debug for GitPane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitPane")
            .field("picker_open", &self.picker_open)
            .finish_non_exhaustive()
    }
}

/// A status letter's colour (board 1: `M` sand, `A` green).
fn letter_color(letter: char, cx: &App) -> Rgb {
    super::decorations::tone(letter).rgb(&cx.tokens().palette)
}

impl GitPane {
    pub fn new(dock: WeakEntity<Dock>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            if this.picker_open {
                this.close_picker(cx);
            }
        });
        let model = GitModel::for_window(window, cx);
        let message = cx.new(|cx| PromptInput::new("Commit message", 2, 8, window, cx));
        let drafter = cx.new(CommitDrafter::new);
        let pr_form = cx.new(|cx| PrForm::new(model.clone(), window, cx));
        let mut subscriptions = vec![
            cx.observe(&pr_form, |_, _, cx| cx.notify()),
            // The pull request just opened, or the one already open: in the
            // Pull requests place (#1231).
            cx.subscribe_in(&pr_form, window, |_, _, event, window, cx| {
                let PrFormEvent::Show(id) = event;
                if let Some(shell) = crate::shell::Shell::of_window(window.window_handle(), cx) {
                    let id = id.clone();
                    window.defer(cx, move |window, cx| {
                        shell.update(cx, |shell, cx| shell.open_change_request(id, window, cx));
                    });
                }
            }),
            cx.observe(&model, |this, _, cx| {
                this.folders_changed(cx);
                cx.notify();
            }),
            cx.subscribe(&model, |this, _, event, cx| {
                use coqo_protocol::methods::git::GitChangeKind as Kind;
                let GitModelEvent::Changed { root, kinds } = event else {
                    return;
                };
                if kinds.contains(&Kind::Worktree) {
                    this.refresh_folders(*root, cx);
                }
                // The rows' counts: one load per side the change touches.
                if kinds
                    .iter()
                    .any(|k| matches!(k, Kind::Worktree | Kind::Index))
                {
                    this.load_counts(*root, false, cx);
                }
                if kinds.iter().any(|k| matches!(k, Kind::Index | Kind::Head)) {
                    this.load_counts(*root, true, cx);
                }
            }),
            cx.observe(&drafter, |_, _, cx| cx.notify()),
            // The draft fills the commit box, to edit before committing.
            cx.subscribe_in(&drafter, window, |this, _, event, window, cx| {
                if let DraftEvent::Drafted { root, message } = event
                    && Some(*root) == this.root(cx)
                {
                    this.message
                        .update(cx, |m, cx| m.set_text(message, window, cx));
                }
            }),
            cx.subscribe_in(&model, window, |this, _, event, window, cx| {
                if let GitModelEvent::Committed { root, .. } = event
                    && Some(*root) == this.root(cx)
                {
                    this.message.update(cx, |m, cx| m.set_text("", window, cx));
                }
            }),
            cx.subscribe(&message, |this, _, event, cx| {
                if *event == PromptInputEvent::Submit {
                    this.commit(cx);
                }
            }),
        ];
        // The History section is about the active file tab.
        if let Some(dock) = dock.upgrade() {
            subscriptions.push(cx.observe(&dock, |_, _, cx| cx.notify()));
        }
        Self {
            dock,
            model,
            message,
            drafter,
            pr_form,
            new_branch: None,
            picker_open: false,
            picker_closed_at: None,
            pending_discard: None,
            folders: Default::default(),
            row_menu: None,
            watched: Vec::new(),
            workspaces: Workspaces::for_window(window, cx).map(|w| w.downgrade()),
            stashes_open: None,
            #[cfg(not(test))]
            counts: HashMap::new(),
            // Screenshots, without a daemon, set the counts beforehand.
            #[cfg(test)]
            counts: cx
                .try_global::<CountsForTests>()
                .map(|c| c.0.clone())
                .unwrap_or_default(),
            count_loads: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Whether the branch picker is open.
    #[cfg(test)]
    pub fn is_picker_open(&self) -> bool {
        self.picker_open
    }

    /// Open the branch picker, or close it.
    pub fn toggle_picker(&mut self, cx: &mut Context<Self>) {
        if !self.picker_open
            && self
                .picker_closed_at
                .is_some_and(|t| t.elapsed() < REOPEN_GUARD)
        {
            return;
        }
        if self.picker_open {
            self.close_picker(cx);
        } else {
            self.picker_open = true;
            cx.notify();
        }
    }

    fn close_picker(&mut self, cx: &mut Context<Self>) {
        self.picker_open = false;
        self.new_branch = None;
        cx.notify();
    }

    /// The picker's "New branch…": ask for the name in the popover.
    pub fn start_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker_open = true;
        let name = cx.new(|cx| PromptInput::new("Branch name", 1, 1, window, cx));
        let events = cx.subscribe(&name, |this, _, event, cx| match event {
            PromptInputEvent::Submit => this.create_branch(cx),
            PromptInputEvent::Cancel => {
                this.new_branch = None;
                cx.notify();
            }
            _ => {}
        });
        let focus = coqo_ui::gpui::Focusable::focus_handle(name.read(cx), cx);
        window.focus(&focus, cx);
        self.new_branch = Some(NewBranchForm {
            name,
            _events: events,
        });
        cx.notify();
    }

    /// The "New branch" form's name field, while it is open.
    #[cfg(test)]
    pub fn new_branch_input(&self) -> Option<Entity<PromptInput>> {
        self.new_branch.as_ref().map(|f| f.name.clone())
    }

    /// Create the branch the form names at `HEAD` and switch to it.
    pub fn create_branch(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.new_branch else {
            return;
        };
        let name = form.name.read(cx).text(cx).trim().to_owned();
        let Some(root) = self.root(cx) else {
            return;
        };
        if name.is_empty() {
            return;
        }
        self.model
            .update(cx, |m, cx| m.create_branch(root, name, cx));
        self.close_picker(cx);
    }

    /// The discard waiting for a yes, if any.
    #[cfg(test)]
    pub fn pending_discard(&self) -> Option<&PendingDiscard> {
        self.pending_discard.as_ref()
    }

    /// The discard waiting for a yes, to fill in (screenshots).
    #[cfg(test)]
    pub fn pending_discard_mut(&mut self) -> Option<&mut PendingDiscard> {
        self.pending_discard.as_mut()
    }

    /// Ask before discarding `entries` of the shown root: the card says what
    /// each loses, from the unstaged line counts.
    pub fn request_discard(&mut self, entries: Vec<StatusEntry>, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx) else {
            return;
        };
        let entries: Vec<StatusEntry> = entries.into_iter().filter(discardable).collect();
        if entries.is_empty() {
            return;
        }
        let model = self.model.read(cx);
        let load = model
            .workspace()
            .map(|w| w.id.clone())
            .zip(Daemon::global(cx))
            .map(|(workspace, daemon)| {
                daemon
                    .read(cx)
                    .request::<gm::DiffFiles>(gm::DiffFilesParams {
                        workspace,
                        root,
                        base: gm::DiffSide::Index,
                        head: gm::DiffSide::Worktree,
                    })
            });
        let dirty = self.dirty_tabs(root, &entries, cx);
        let load = load.map(|call| {
            cx.spawn(async move |this, cx| {
                let result = call.await;
                this.update(cx, |this, cx| {
                    if let (Some(p), Ok(r)) = (this.pending_discard.as_mut(), result) {
                        p.stats = Some(r.files);
                        cx.notify();
                    }
                })
                .ok();
            })
        });
        self.pending_discard = Some(PendingDiscard {
            root,
            entries,
            stats: None,
            dirty,
            _load: load,
        });
        cx.notify();
    }

    /// The user said yes: discard what the card lists.
    pub fn confirm_discard(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.pending_discard.take() else {
            return;
        };
        let paths = p.entries.into_iter().map(|e| e.path).collect();
        self.model.update(cx, |m, cx| m.discard(p.root, paths, cx));
        cx.notify();
    }

    pub fn cancel_discard(&mut self, cx: &mut Context<Self>) {
        self.pending_discard = None;
        cx.notify();
    }

    /// Names of this window's file tabs with unsaved edits to `entries`.
    fn dirty_tabs(&self, root: RootId, entries: &[StatusEntry], cx: &App) -> Vec<String> {
        let (Some(dock), Some(model)) = (self.dock.upgrade(), Some(self.model.read(cx))) else {
            return Vec::new();
        };
        let (Some(workspace), Some(status)) = (
            model.workspace().map(|w| w.id.clone()),
            model.root(root).and_then(|r| r.status.as_ref()),
        ) else {
            return Vec::new();
        };
        let git_path = |rel: &str| super::paths::repo_path(&status.repo.prefix, rel);
        let dock = dock.read(cx);
        let mut names: Vec<String> = dock
            .tree()
            .tabs()
            .into_iter()
            .filter_map(|t| dock.tab(t.id)?.downcast::<FileEditor>())
            .filter_map(|tab| {
                let tab = tab.read(cx);
                let path = git_path(tab.path());
                (tab.workspace() == &workspace
                    && tab.root() == root
                    && tab.is_dirty()
                    && entries.iter().any(|e| e.path == path))
                .then(|| {
                    tab.path()
                        .rsplit('/')
                        .next()
                        .unwrap_or(tab.path())
                        .to_owned()
                })
            })
            .collect();
        names.dedup();
        names
    }

    pub fn model(&self) -> &Entity<GitModel> {
        &self.model
    }

    #[cfg(test)]
    pub fn message_input(&self) -> &Entity<PromptInput> {
        &self.message
    }

    #[cfg(test)]
    pub fn pr_form(&self) -> &Entity<PrForm> {
        &self.pr_form
    }

    /// Open the "Create pull request" form for the shown root's branch.
    pub fn open_pr_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root(cx) {
            self.pr_form.update(cx, |f, cx| f.open(root, window, cx));
        }
    }

    /// The pull-request button beside Push: opens (or closes) the form.
    fn render_pr_button(&self, repo: &RootGit, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let on_branch = repo
            .status
            .as_ref()
            .is_some_and(|s| s.head.branch.is_some());
        let open = self.pr_form.read(cx).root() == Some(repo.root);
        let tip: SharedString = if on_branch {
            "Create a pull request".into()
        } else {
            "Switch to a branch first: HEAD is detached".into()
        };
        let root = repo.root;
        // A flat icon button beside Fetch, Pull and Push (board Next-Git).
        div()
            .size(m.icon_button)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(m.radius_control)
            .id("git-pr-open")
            .test_support()
            .child(icon(
                Icon::GitPullRequest,
                px(13.),
                if open {
                    p.sage.hsla()
                } else if on_branch {
                    p.text_muted.hsla()
                } else {
                    p.text_subtle.hsla()
                },
            ))
            .when(!on_branch, |b| b.opacity(0.7))
            .when(on_branch, |b| {
                b.cursor_pointer()
                    .hover(|s| s.bg(p.surface_strong.hsla()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pr_form.update(cx, |f, cx| f.toggle(root, window, cx));
                    }))
            })
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .into_any_element()
    }

    #[cfg(test)]
    pub fn drafter(&self) -> &Entity<CommitDrafter> {
        &self.drafter
    }

    /// The root shown ([`GitModel::shown_root`]).
    pub fn root(&self, cx: &App) -> Option<RootId> {
        self.model.read(cx).shown_root()
    }

    /// The rows of `group` in the shown root, top to bottom.
    #[cfg(test)]
    pub fn rows(&self, group: Group, cx: &App) -> Vec<StatusEntry> {
        let Some(root) = self.root(cx).and_then(|r| self.model.read(cx).root(r)) else {
            return Vec::new();
        };
        rows(root, group).into_iter().cloned().collect()
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx) else {
            return;
        };
        let message = self.message.read(cx).text(cx);
        let staged = self
            .model
            .read(cx)
            .root(root)
            .is_some_and(|r| r.staged().next().is_some());
        if message.trim().is_empty() || !staged || self.model.read(cx).is_busy() {
            return;
        }
        self.model.update(cx, |m, cx| m.commit(root, message, cx));
    }

    fn open_diff(&mut self, entry: &StatusEntry, staged: bool, window: &mut Window, cx: &mut App) {
        let Some(dock) = self.dock.upgrade() else {
            return;
        };
        let (Some(root), Some(workspace)) = (
            self.root(cx),
            self.model.read(cx).workspace().map(|w| w.id.clone()),
        ) else {
            return;
        };
        let key = diff::key(&workspace, root, staged);
        let path = entry.path.clone();
        if let Some(open) = dock.read(cx).find_tab(diff::KIND, &key, cx) {
            let tab = dock
                .read(cx)
                .tab(open)
                .and_then(|t| t.downcast::<DiffTab>());
            if let Some(tab) = tab {
                let view = tab.read(cx).view().clone();
                view.update(cx, |v, cx| v.select_file(&path, cx));
            }
            dock.update(cx, |dock, cx| dock.activate_tab(open, window, cx));
            return;
        }
        let tab: Entity<DiffTab> =
            cx.new(|cx| DiffTab::new(workspace, root, staged, Some(path), window, cx));
        dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
    }

    fn render_roots(&self, shown: RootId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.model.read(cx);
        let repos: Vec<_> = model
            .roots()
            .iter()
            .filter(|r| r.status.is_some())
            .map(|r| (r.root, r.name.clone()))
            .collect();
        if repos.len() < 2 {
            return None;
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .px_2()
                .children(repos.into_iter().map(|(root, name)| {
                    let selected = root == shown;
                    let chip = div()
                        .flex()
                        .items_center()
                        .h(m.control_height_sm)
                        .px_2()
                        .rounded(px(7.))
                        .text_size(m.text_xs);
                    let chip = if selected {
                        raised(chip, cx).text_color(p.text.hsla())
                    } else {
                        chip.text_color(p.text_muted.hsla())
                    };
                    chip.id(("git-root", root.0 as usize))
                        .test_support()
                        .cursor_pointer()
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.select_root(root, cx));
                        }))
                }))
                .into_any_element(),
        )
    }

    fn render_branch(&self, repo: &RootGit, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let name = repo.head_label().unwrap_or_default();
        let track = repo.tracking_label();
        let tip: SharedString = match &track {
            Some(track) => format!("{name} · {track}").into(),
            None => name.clone().into(),
        };
        // The branch takes the row's room; Fetch, Pull, Push and the PR
        // button are flat icons beside it, 2 px apart (board Next-Git), so
        // the name keeps its width. The full name is in the tooltip.
        let button = raised(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .h(m.control_height)
                .px(px(8.))
                .rounded(m.radius_control)
                .text_size(px(12.))
                .whitespace_nowrap(),
            cx,
        )
        .id("git-branch")
        .test_support()
        .cursor_pointer()
        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
        .child(icon(Icon::GitBranch, px(13.), p.text_muted.hsla()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(p.text.hsla())
                .child(name),
        )
        .when_some(track, |d, track| {
            d.child(
                div()
                    .id("git-tracking")
                    .test_support()
                    .flex_none()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(track),
            )
        })
        .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(cx)));
        let row = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(button)
            .child(network::buttons(&self.model, repo, cx))
            .child(self.render_pr_button(repo, cx))
            .when(self.picker_open, |row| {
                row.child(
                    deferred(
                        div()
                            .absolute()
                            .left(px(0.))
                            .right(px(0.))
                            .top(m.control_height + px(4.))
                            .child(self.render_picker(repo, cx)),
                    )
                    .with_priority(3),
                )
            });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px_2()
            .child(row)
            .children(network::notice(&self.model, "git-remote", true, false, cx))
            // Only while it shows something: an empty child would add a gap.
            .when(self.pr_form.read(cx).shows_anything(), |d| {
                d.child(self.pr_form.clone())
            })
            .into_any_element()
    }

    /// The branch picker's popover: the local branches (a click switches),
    /// then "New branch…" or its form.
    fn render_picker(&self, repo: &RootGit, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let root = repo.root;
        // Where HEAD is comes from the status, as on the button: the list
        // can be a switch behind, and clicking the branch HEAD just left
        // would then do nothing.
        let locals: Vec<_> = repo
            .branches
            .iter()
            .filter(|b| !b.remote)
            .map(|b| Branch {
                current: repo.is_current(b),
                ..b.clone()
            })
            .collect();
        let rows = locals.into_iter().enumerate().map(|(ix, b)| {
            let name = b.name.clone();
            menu_item(("git-branch-item", ix), cx)
                .test_support()
                .when(b.current, |d| d.bg(p.surface_selected.hsla()))
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .children(b.current.then(|| icon(Icon::Check, px(13.), p.sage.hsla()))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if b.current { p.text } else { p.text_muted }.hsla())
                        .when(b.current, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(b.name.clone()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_picker(cx);
                    if !b.current {
                        let name = name.clone();
                        this.model
                            .update(cx, |m, cx| m.switch_branch(root, name, cx));
                    }
                }))
        });
        let rows: Vec<_> = rows.collect();
        let new = match &self.new_branch {
            Some(form) => self.render_new_branch(form, cx),
            None => menu_item("git-new-branch", cx)
                .test_support()
                .text_color(p.text.hsla())
                .child(icon(Icon::Plus, px(14.), p.text.hsla()))
                .child("New branch…")
                .on_click(cx.listener(|this, _, window, cx| this.start_new_branch(window, cx)))
                .into_any_element(),
        };
        popup("git-branch-picker", cx)
            .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
            .test_support()
            .w_full()
            .min_w(px(220.))
            .py(px(4.))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.picker_open {
                    this.picker_closed_at = Some(Instant::now());
                    this.close_picker(cx);
                }
            }))
            .child(section_label("Branches", cx).px(px(12.)))
            .children(rows)
            .child(
                div()
                    .h(px(1.))
                    .mx(px(8.))
                    .my(px(4.))
                    .bg(p.border_strong.hsla()),
            )
            .child(new)
            .into_any_element()
    }

    /// "New branch": the name, then Create (the worktree switcher's form).
    fn render_new_branch(&self, form: &NewBranchForm, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let busy = self.model.read(cx).is_busy();
        div()
            .id("git-new-branch-form")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .py(px(4.))
            .child(section_label("New branch", cx).px_0())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child("Branch, from HEAD"),
                    )
                    .child(
                        field_frame(cx)
                            .id("git-new-branch-name")
                            .test_support()
                            .w_full()
                            .child(form.name.clone()),
                    ),
            )
            .child(
                div().flex().items_center().child(div().flex_1()).child(
                    button_frame(ButtonKind::Primary, false, cx)
                        .id("git-new-branch-create")
                        .test_support()
                        .child(if busy { "Creating…" } else { "Create" })
                        .on_click(cx.listener(|this, _, _, cx| this.create_branch(cx))),
                ),
            )
            .into_any_element()
    }

    fn render_commit(&self, repo: &RootGit, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let staged = repo.staged().count();
        let has_message = !self.message.read(cx).text(cx).trim().is_empty();
        let busy = self.model.read(cx).is_busy();
        let enabled = staged > 0 && has_message && !busy;
        let label = match staged {
            0 => "Commit".to_owned(),
            1 => "Commit 1 file".to_owned(),
            n => format!("Commit {n} files"),
        };
        // The shared frame (never wraps); it takes the row's room and, in a
        // very narrow sidebar, its label ends in an ellipsis instead.
        let button = if enabled {
            button_frame(ButtonKind::Primary, false, cx)
        } else {
            button_frame(ButtonKind::Raised, false, cx)
                .cursor_default()
                .text_color(p.text_subtle.hsla())
        };
        let draft = self.render_draft(repo, cx);
        let draft_error = match self.drafter.read(cx).state() {
            DraftState::Failed(err) => Some(
                div()
                    .id("git-draft-error")
                    .test_support()
                    .px_1()
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .cursor_pointer()
                    .child(format!("Couldn't draft a message: {err}"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.drafter.update(cx, |d, cx| d.cancel(cx));
                    })),
            ),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .child(
                // About two lines high to start (board: `rows=2`).
                field_frame_multiline(cx)
                    .id("git-message")
                    .test_support()
                    .min_h(Metrics::line(m.text_sm) * 2. + px(8.))
                    .child(self.message.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        button
                            .id("git-commit")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(icon(
                                Icon::Check,
                                px(13.),
                                if enabled {
                                    p.ground.hsla()
                                } else {
                                    p.text_subtle.hsla()
                                },
                            ))
                            .child(div().min_w_0().truncate().child(label))
                            .on_click(cx.listener(|this, _, _, cx| this.commit(cx))),
                    )
                    .child(draft),
            )
            .children(draft_error)
            .into_any_element()
    }

    /// The "Draft" button beside Commit: asks an agent for a message
    /// (#224). While it drafts it reads "Drafting…" and a click stops it.
    fn render_draft(&self, repo: &RootGit, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let drafter = self.drafter.read(cx);
        let drafting = drafter.is_drafting();
        let unavailable = drafter.unavailable(repo.staged().count(), cx);
        let provider = drafter.provider().map(|p| p.name.clone());
        let base = button_frame(ButtonKind::Raised, false, cx)
            .id("git-draft")
            .test_support();
        let (tip, button): (SharedString, _) = if drafting {
            (
                "Stop drafting".into(),
                base.cursor_pointer()
                    .text_color(p.sand.hsla())
                    .child(spinner("git-draft-spinner", px(13.), p.sand.hsla()))
                    .child("Drafting…")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.drafter.update(cx, |d, cx| d.cancel(cx));
                    })),
            )
        } else if let Some(why) = unavailable {
            (
                why.into(),
                base.text_color(p.text_subtle.hsla())
                    .child(icon(Icon::Sparkles, px(13.), p.text_subtle.hsla()))
                    .child("Draft"),
            )
        } else {
            (
                format!(
                    "Ask {} to draft a message from the staged changes",
                    provider.as_deref().unwrap_or("the agent")
                )
                .into(),
                base.cursor_pointer()
                    .text_color(p.text.hsla())
                    .child(icon(Icon::Sparkles, px(13.), p.text_muted.hsla()))
                    .child("Draft")
                    .on_click(cx.listener(|this, _, _, cx| this.draft(cx))),
            )
        };
        button
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .into_any_element()
    }

    /// Ask the agent for a message for what the shown root has staged.
    pub fn draft(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx) else {
            return;
        };
        let model = self.model.read(cx);
        let staged = model.root(root).map_or(0, |r| r.staged().count());
        if !self.drafter.read(cx).can_start(staged, cx) {
            return;
        }
        let Some(workspace) = model.workspace() else {
            return;
        };
        let Some(cwd) = workspace
            .roots
            .iter()
            .find(|r| r.id == root)
            .map(|r| r.path.clone())
        else {
            return;
        };
        let request = DraftRequest {
            workspace: workspace.id.clone(),
            root,
            cwd,
        };
        self.drafter.update(cx, |d, cx| d.start(request, cx));
    }

    fn render_group(
        &self,
        repo: &RootGit,
        group: Group,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let entries: Vec<StatusEntry> = rows(repo, group).into_iter().cloned().collect();
        if entries.is_empty() && group == Group::Conflicts {
            return None;
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let root = repo.root;
        let title = match group {
            Group::Staged => "Staged",
            Group::Unstaged => "Changes",
            Group::Conflicts => "Conflicts",
        };
        let paths: Vec<String> = entries
            .iter()
            .flat_map(|e| {
                row_paths(
                    e,
                    if group == Group::Staged {
                        e.staged
                    } else {
                        e.unstaged
                    },
                )
            })
            .collect();
        let discardable: Vec<StatusEntry> = entries
            .iter()
            .filter(|e| group == Group::Unstaged && discardable(e))
            .cloned()
            .collect();
        // Links with a 22 px hit box.
        let discard_all = (!discardable.is_empty()).then(|| {
            button_frame(ButtonKind::Ghost, true, cx)
                .id("git-discard-all")
                .test_support()
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .child("Discard all")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_discard(discardable.clone(), cx);
                }))
        });
        let all = (!entries.is_empty()).then(|| {
            let (id, text, stage) = match group {
                Group::Staged => ("git-unstage-all", "Unstage all", false),
                _ => ("git-stage-all", "Stage all", true),
            };
            button_frame(ButtonKind::Ghost, true, cx)
                .id(id)
                .test_support()
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let paths = paths.clone();
                    this.model.update(cx, |m, cx| {
                        if stage {
                            m.stage(root, paths, cx);
                        } else {
                            m.unstage(root, paths, cx);
                        }
                    });
                }))
        });
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            // The pane's 6 px gap is the space above (#1225).
            .pt(px(2.))
            .child(section_label(format!("{title} · {}", entries.len()), cx))
            .child(div().flex_1())
            .children(discard_all)
            .children(all);
        let confirm = self
            .pending_discard
            .as_ref()
            .filter(|p| group == Group::Unstaged && p.root == root)
            .map(|pending| self.render_discard(pending, cx));
        let summary = (group == Group::Unstaged)
            .then(|| super::folders::summary(&entries))
            .flatten();
        let rows = entries.into_iter().enumerate().flat_map(|(ix, entry)| {
            if group == Group::Unstaged && super::folders::is_folder(&entry) {
                self.render_folder(root, ix, &entry, cx)
            } else {
                vec![self.render_row(group, ix, entry, cx)]
            }
        });
        let empty = (group != Group::Conflicts).then(|| {
            div()
                .px_2()
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .child(match group {
                    Group::Staged => "Nothing staged",
                    _ => "No changes",
                })
        });
        let rows: Vec<AnyElement> = rows.collect();
        Some(
            div()
                .flex()
                .flex_col()
                .child(header)
                .children(summary.map(|text| {
                    div()
                        .id("git-untracked-summary")
                        .test_support()
                        .px_2()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(text)
                }))
                .children(confirm)
                .when(rows.is_empty(), |d| d.children(empty))
                .children(rows)
                .into_any_element(),
        )
    }

    pub(super) fn render_row(
        &self,
        group: Group,
        ix: usize,
        entry: StatusEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let change = match group {
            Group::Staged => entry.staged,
            _ => entry.unstaged,
        };
        let letter = if group == Group::Conflicts {
            'U'
        } else {
            change.map_or(' ', FileChange::letter)
        };
        let trimmed = entry.path.trim_end_matches('/');
        let (dir, name) = match trimmed.rsplit_once('/') {
            Some((d, n)) => (Some(d.to_owned()), n.to_owned()),
            None => (None, trimmed.to_owned()),
        };
        let name = if entry.path.ends_with('/') {
            format!("{name}/")
        } else {
            name
        };
        // `old → new`: the old name if it stayed in its folder, else the
        // old path.
        let name = match (&entry.orig_path, change) {
            (Some(orig), Some(FileChange::Renamed)) => {
                let (orig_dir, orig_name) = orig.rsplit_once('/').unwrap_or(("", orig));
                let from = if Some(orig_dir) == dir.as_deref().or(Some("")) {
                    orig_name
                } else {
                    orig
                };
                format!("{from} → {name}")
            }
            _ => name,
        };
        let staged = group == Group::Staged;
        let root = self.root(cx);
        let (button_id, button_icon) = match group {
            Group::Staged => ("git-unstage", Icon::Minus),
            _ => ("git-stage", Icon::Plus),
        };
        let paths = row_paths(&entry, change);
        let can_discard = group == Group::Unstaged && discardable(&entry);
        // The diff tab of this side, when open: its counts, viewed marks
        // and badges show on the rows, since a diff the pane opens has no
        // file list of its own (#1170).
        let shown = match group {
            Group::Conflicts => None,
            _ => self.diff_view(staged, cx),
        };
        let (stats, viewed, badges, selected) = match &shown {
            Some((view, active)) => {
                let v = view.read(cx);
                let file = v.files().iter().find(|f| f.path == entry.path);
                (
                    file.map(|f| crate::diff::file_stats(f, cx)),
                    file.map(|f| v.is_viewed(&f.path)),
                    v.file_badges(&entry.path, cx),
                    *active && v.selected_file() == Some(entry.path.as_str()),
                )
            }
            None => (None, None, Vec::new(), false),
        };
        // Without the tab, the side's own counts (#1170): every row has them.
        let stats = stats.or_else(|| {
            let counts = self.counts.get(&(root?, staged))?;
            let f = counts.get(&entry.path)?;
            Some(crate::diff::stats(f.additions, f.deletions, f.binary, cx))
        });
        // The counts' slot keeps its width, so a row does not shift when
        // they land.
        let stats = (group != Group::Conflicts).then(|| {
            div()
                .id(("git-counts", ix))
                .test_support()
                .flex_none()
                .min_w(px(COUNTS_WIDTH))
                .flex()
                .justify_end()
                .text_size(m.text_xs)
                .children(stats)
        });
        let viewed = viewed.zip(shown.as_ref()).map(|(viewed, (view, _))| {
            let (view, path) = (view.clone(), entry.path.clone());
            let tip: SharedString = if viewed {
                "Viewed".into()
            } else {
                "Mark viewed".into()
            };
            crate::diff::viewed_box(("git-viewed", ix), viewed, cx)
                .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |v, cx| v.toggle_viewed(&path, cx));
                })
        });
        let group_name: SharedString = format!("{}-{ix}", group.id()).into();
        let discard = can_discard.then(|| {
            let entry = entry.clone();
            div()
                .id(("git-discard", ix))
                .test_support()
                .size(m.icon_button_sm)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                // On hover (or on the row whose diff is shown), and in the
                // row's menu (#1170).
                .when(!selected, |d| {
                    d.opacity(0.)
                        .group_hover(group_name.clone(), |s| s.opacity(1.))
                })
                .hover(|s| s.bg(p.surface_strong.hsla()))
                .tooltip(|_, cx| tooltip("Discard changes…".into(), cx))
                .child(icon(Icon::Undo, px(13.), p.text_muted.hsla()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.request_discard(vec![entry.clone()], cx);
                }))
        });
        let stage_paths = paths.clone();
        // An icon, as on the board, not a text glyph.
        let action = icon_button((button_id, ix), button_icon, true, cx)
            .test_support()
            .tooltip(move |_, cx| tooltip(if staged { "Unstage" } else { "Stage" }.into(), cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.stage_paths(root, staged, stage_paths.clone(), cx);
            }));
        let color = letter_color(letter, cx);
        let full: SharedString = match (&entry.orig_path, change) {
            (Some(orig), Some(FileChange::Renamed)) => format!("{orig} → {}", entry.path).into(),
            _ => entry.path.clone().into(),
        };
        let menu_open = self
            .row_menu
            .as_ref()
            .is_some_and(|(g, path)| *g == group && *path == entry.path);
        let menu = menu_open.then(|| {
            self.render_row_menu(
                RowMenu {
                    group,
                    entry: entry.clone(),
                    paths,
                    can_discard,
                    view: shown.as_ref().map(|(v, _)| v.clone()),
                },
                cx,
            )
        });
        let menu_key = (group, entry.path.clone());
        div()
            .id((group.id(), ix))
            .test_support()
            .group(group_name)
            .relative()
            .w_full()
            .flex_none()
            .h(row_height(cx))
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(8.))
            .pr(px(4.))
            .rounded(px(9.))
            .text_size(m.text_sm)
            .whitespace_nowrap()
            .cursor_pointer()
            .when(selected, |d| d.bg(p.surface_selected.hsla()))
            .when(!selected, |d| d.hover(|s| s.bg(p.surface.hsla())))
            .tooltip(move |_, cx| tooltip(full.clone(), cx))
            .child(
                div()
                    .w(px(10.))
                    .flex_none()
                    .font_family(m.font_mono.clone())
                    .text_size(m.text_xs)
                    .text_color(color.hsla())
                    .child(letter.to_string()),
            )
            .child(
                // The name, then its folder: the folder gives way first, then
                // a long name ends in an ellipsis (the path is in the row's
                // tooltip).
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(6.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(p.text.hsla())
                            .child(name),
                    )
                    .children(dir.map(|d| {
                        div()
                            .min_w_0()
                            .flex_shrink(FOLDER_GIVES_WAY)
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(d)
                    })),
            )
            .children(badges.into_iter().map(|b| {
                div()
                    .flex_none()
                    .text_size(m.text_xs)
                    .child(b)
                    .into_any_element()
            }))
            .children(stats)
            .children(viewed)
            .children(discard)
            .child(action)
            .children(menu)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    this.row_menu = Some(menu_key.clone());
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_diff(&entry, staged, window, cx);
            }))
            .into_any_element()
    }

    /// Stage (or unstage, from the staged list) `paths` of `root`.
    fn stage_paths(
        &mut self,
        root: Option<RootId>,
        staged: bool,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = root else { return };
        self.model.update(cx, |m, cx| {
            if staged {
                m.unstage(root, paths, cx);
            } else {
                m.stage(root, paths, cx);
            }
        });
    }

    /// Load the line counts of `root`'s `staged` side for the rows: one
    /// `git/diffFiles` call, off the UI thread. The rows keep the last
    /// counts until it lands.
    fn load_counts(&mut self, root: RootId, staged: bool, cx: &mut Context<Self>) {
        let Some((workspace, daemon)) = self
            .model
            .read(cx)
            .workspace()
            .map(|w| w.id.clone())
            .zip(Daemon::global(cx))
        else {
            return;
        };
        let (base, head) = if staged {
            (gm::DiffSide::head(), gm::DiffSide::Index)
        } else {
            (gm::DiffSide::Index, gm::DiffSide::Worktree)
        };
        let call = daemon
            .read(cx)
            .request::<gm::DiffFiles>(gm::DiffFilesParams {
                workspace,
                root,
                base,
                head,
            });
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.count_loads.remove(&(root, staged));
                if let Ok(r) = result {
                    let files = r.files.into_iter().map(|f| (f.path.clone(), f)).collect();
                    this.counts.insert((root, staged), files);
                    cx.notify();
                }
            })
            .ok();
        });
        self.count_loads.insert((root, staged), task);
    }

    /// A row's counts, as the shown root's `staged` side has them.
    #[cfg(test)]
    pub fn counts(&self, staged: bool, path: &str, cx: &App) -> Option<(u32, u32)> {
        let root = self.model.read(cx).shown_root()?;
        let f = self.counts.get(&(root, staged))?.get(path)?;
        Some((f.additions, f.deletions))
    }

    /// Load the shown root's counts the first time the rows need them.
    fn ensure_counts(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.model.read(cx).shown_root() else {
            return;
        };
        for staged in [false, true] {
            let key = (root, staged);
            if !self.counts.contains_key(&key) && !self.count_loads.contains_key(&key) {
                self.load_counts(root, staged, cx);
            }
        }
    }

    /// The open diff tab of the shown root's `staged` side, and whether it
    /// is the active tab.
    fn diff_view(&self, staged: bool, cx: &App) -> Option<(Entity<DiffView>, bool)> {
        let dock = self.dock.upgrade()?;
        let model = self.model.read(cx);
        let root = model.shown_root()?;
        let key = diff::key(&model.workspace()?.id, root, staged);
        let dock = dock.read(cx);
        let id = dock.find_tab(diff::KIND, &key, cx)?;
        let view = dock.tab(id)?.downcast::<DiffTab>()?.read(cx).view().clone();
        Some((view, dock.active_tab() == Some(id)))
    }

    /// Redraw when an open diff tab's marks or files change: the rows show
    /// them.
    fn watch_diffs(&mut self, cx: &mut Context<Self>) {
        let views: Vec<Entity<DiffView>> = [false, true]
            .into_iter()
            .filter_map(|staged| self.diff_view(staged, cx).map(|(v, _)| v))
            .collect();
        self.watched
            .retain(|(id, _)| views.iter().any(|v| v.entity_id() == *id));
        for view in views {
            if !self.watched.iter().any(|(id, _)| *id == view.entity_id()) {
                let sub = cx.observe(&view, |_, _, cx| cx.notify());
                self.watched.push((view.entity_id(), sub));
            }
        }
    }

    /// The menu of a file row (right-click): what its buttons do, and its
    /// diff's viewed mark.
    fn render_row_menu(&self, menu: RowMenu, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let root = self.root(cx);
        let staged = menu.group == Group::Staged;
        let item = |id: &'static str, glyph: Icon, label: SharedString, color: Rgb| {
            menu_item(id, cx)
                .test_support()
                .text_color(color.hsla())
                .child(icon(glyph, px(14.), p.text_muted.hsla()))
                .child(label)
        };
        let open_entry = menu.entry.clone();
        let mut items = vec![
            item(
                "git-menu-open",
                Icon::FileCode,
                "Open changes".into(),
                p.text,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.row_menu = None;
                this.open_diff(&open_entry, staged, window, cx);
            }))
            .into_any_element(),
        ];
        {
            let paths = menu.paths.clone();
            items.push(
                item(
                    "git-menu-stage",
                    if staged { Icon::ArrowDown } else { Icon::Plus },
                    if staged { "Unstage" } else { "Stage" }.into(),
                    p.text,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.row_menu = None;
                    this.stage_paths(root, staged, paths.clone(), cx);
                }))
                .into_any_element(),
            );
        }
        if menu.can_discard {
            let entry = menu.entry.clone();
            items.push(
                item(
                    "git-menu-discard",
                    Icon::Undo,
                    "Discard changes…".into(),
                    p.rose,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.row_menu = None;
                    this.request_discard(vec![entry.clone()], cx);
                }))
                .into_any_element(),
            );
        }
        if let Some(view) = menu.view {
            let path = menu.entry.path.clone();
            let listed = view.read(cx).files().iter().any(|f| f.path == path);
            if listed {
                let viewed = view.read(cx).is_viewed(&path);
                items.push(
                    item(
                        "git-menu-viewed",
                        Icon::Eye,
                        if viewed {
                            "Mark not viewed"
                        } else {
                            "Mark viewed"
                        }
                        .into(),
                        p.text,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.row_menu = None;
                        view.update(cx, |v, cx| v.toggle_viewed(&path, cx));
                        cx.notify();
                    }))
                    .into_any_element(),
                );
            }
        }
        deferred(
            div().absolute().top(row_height(cx)).right(px(4.)).child(
                popover(cx)
                    .id("git-row-menu")
                    .occlude()
                    .test_support()
                    .min_w(px(180.))
                    .py(px(4.))
                    .text_size(m.text_sm)
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.row_menu = None;
                        cx.notify();
                    }))
                    .children(items),
            ),
        )
        .with_priority(3)
        .into_any_element()
    }

    fn render_stashes(&self, repo: &RootGit, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let root = repo.root;
        let push = button_frame(ButtonKind::Ghost, true, cx)
            .id("git-stash-push")
            .test_support()
            .text_size(m.text_xs)
            .text_color(p.text_subtle.hsla())
            .child("Stash changes")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.model.update(cx, |m, cx| m.stash_push(root, cx));
            }));
        let action = |id: &'static str,
                      ix: usize,
                      text: &'static str,
                      what: StashAction,
                      index: u32,
                      oid: String,
                      cx: &mut Context<Self>| {
            div()
                .id((id, ix))
                .test_support()
                .flex()
                .items_center()
                .h(m.control_height_sm)
                .px(px(6.))
                .rounded(px(6.))
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_strong.hsla()).text_color(p.text.hsla()))
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model
                        .update(cx, |m, cx| m.stash(root, index, oid.clone(), what, cx));
                }))
        };
        let rows: Vec<AnyElement> = repo
            .stashes
            .iter()
            .enumerate()
            .map(|(ix, s)| {
                div()
                    .id(("git-stash", ix))
                    .test_support()
                    .flex_none()
                    .h(row_height(cx))
                    .whitespace_nowrap()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl(px(8.))
                    .pr(px(4.))
                    .text_size(m.text_sm)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(p.text_muted.hsla())
                            .child(s.message.clone()),
                    )
                    .child(action(
                        "git-stash-apply",
                        ix,
                        "Apply",
                        StashAction::Apply,
                        s.index,
                        s.oid.clone(),
                        cx,
                    ))
                    .child(action(
                        "git-stash-pop",
                        ix,
                        "Pop",
                        StashAction::Pop,
                        s.index,
                        s.oid.clone(),
                        cx,
                    ))
                    .child(action(
                        "git-stash-drop",
                        ix,
                        "Drop",
                        StashAction::Drop,
                        s.index,
                        s.oid.clone(),
                        cx,
                    ))
                    .into_any_element()
            })
            .collect();
        // Folded to one line with the count (#1170); a click opens the
        // list in place.
        let n = repo.stashes.len();
        let open = self.stashes_open(cx);
        let title = if n == 0 {
            "Stashes".to_owned()
        } else {
            format!("Stashes · {n}")
        };
        let head = div()
            .id("git-stashes-fold")
            .test_support()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(2.))
            .when(n > 0, |d| {
                // The chevron in the captions' column, the title after it
                // (board Next-Git, #1225).
                d.pl_2()
                    .cursor_pointer()
                    .child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        px(12.),
                        p.text_subtle.hsla(),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_stashes_open(!open, cx);
                    }))
                    .tooltip(move |_, cx| {
                        tooltip(
                            if open {
                                "Hide the stashes"
                            } else {
                                "Show the stashes"
                            }
                            .into(),
                            cx,
                        )
                    })
            })
            .child(section_label(title, cx).when(n > 0, |d| d.pl(px(4.))));
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(row_height(cx))
                    .child(head)
                    .child(push),
            )
            .when(open, |d| d.children(rows))
            .into_any_element()
    }

    /// Whether the stash list is open: the user's last choice, kept in the
    /// workspace's state; folded at first.
    pub fn stashes_open(&self, cx: &App) -> bool {
        self.stashes_open.unwrap_or_else(|| {
            self.workspaces
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .and_then(|w| w.read(cx).state(STASHES_OPEN_KEY).and_then(|v| v.as_bool()))
                .unwrap_or(false)
        })
    }

    /// Open or fold the stash list, and remember it.
    pub fn set_stashes_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.stashes_open = Some(open);
        cx.notify();
        let Some(workspaces) = self.workspaces.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        let write = workspaces.update(cx, |w, cx| w.set_state(STASHES_OPEN_KEY, open.into(), cx));
        cx.background_spawn(async move {
            if let Err(err) = write.await {
                eprintln!("coqo: couldn't save the stash list's state: {err}");
            }
        })
        .detach();
    }

    /// The active tab, if it is a file tab of `root`.
    pub fn active_file(&self, root: RootId, cx: &App) -> Option<Entity<FileEditor>> {
        let dock = self.dock.upgrade()?;
        let dock = dock.read(cx);
        let tab = dock.tab(dock.active_tab()?)?.downcast::<FileEditor>()?;
        let workspace = self.model.read(cx).workspace()?.id.clone();
        let ours = {
            let t = tab.read(cx);
            t.root() == root && t.workspace() == &workspace
        };
        ours.then_some(tab)
    }

    /// History (#437): the active file's blame.
    fn render_history(&self, repo: &RootGit, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let file = self.active_file(repo.root, cx);
        let height = row_height(cx);
        let row = |id: &'static str, icon_name: Icon, text: String, detail: String| {
            div()
                .id(id)
                .test_support()
                .flex_none()
                .h(height)
                .mx_1()
                .px_2()
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap_2()
                .whitespace_nowrap()
                .text_size(m.text_sm)
                .text_color(p.text_muted.hsla())
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_strong.hsla()).text_color(p.text.hsla()))
                .child(icon(icon_name, px(13.), p.text_subtle.hsla()))
                .child(text)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(detail),
                )
        };
        let body: AnyElement = match file {
            Some(tab) => {
                let name = {
                    let path = tab.read(cx).path();
                    path.rsplit('/').next().unwrap_or(path).to_owned()
                };
                let label = if tab.read(cx).shows_blame() {
                    "Hide blame"
                } else {
                    "Show blame"
                };
                let history = tab.clone();
                div()
                    .flex()
                    .flex_col()
                    .child(
                        row(
                            "git-history-blame",
                            Icon::History,
                            label.into(),
                            name.clone(),
                        )
                        .on_click(cx.listener(move |_, _, window, cx| {
                            tab.update(cx, |tab, cx| tab.toggle_blame(window, cx));
                            cx.notify();
                        })),
                    )
                    .child(
                        row(
                            "git-history-file",
                            Icon::History,
                            "File history".into(),
                            name,
                        )
                        .on_click(cx.listener(move |_, _, window, cx| {
                            history.update(cx, |tab, cx| tab.file_history(window, cx));
                        })),
                    )
                    .into_any_element()
            }
            // No file open: the two rows, dimmed, say why in their tooltip
            // instead of a sentence on screen (rule 3).
            None => {
                let why = "Open a file of this repository for its blame and history";
                let off = |id: &'static str, text: &'static str| {
                    row(id, Icon::History, text.into(), String::new())
                        .opacity(0.5)
                        .cursor_default()
                        .tooltip(move |_, cx| tooltip(why.into(), cx))
                };
                div()
                    .flex()
                    .flex_col()
                    .child(off("git-history-blame-off", "Show blame"))
                    .child(off("git-history-file-off", "File history"))
                    .into_any_element()
            }
        };
        // The whole repository's log (#439).
        let log = self.model.read(cx).workspace().map(|w| {
            let action = super::history::OpenLog {
                workspace: w.id.clone(),
                root: repo.root,
            };
            row(
                "git-history-log",
                Icon::GitBranch,
                "Git log".into(),
                repo.name.clone(),
            )
            .on_click(move |_, window, cx| window.dispatch_action(Box::new(action.clone()), cx))
        });
        // The code around the changes (#883).
        let map = self.model.read(cx).workspace().map(|w| {
            let action = super::history::OpenChangeMap {
                workspace: w.id.clone(),
                root: repo.root,
            };
            row(
                "git-change-map",
                Icon::ListTree,
                "Change map".into(),
                repo.name.clone(),
            )
            .on_click(move |_, window, cx| window.dispatch_action(Box::new(action.clone()), cx))
        });
        div()
            .flex()
            .flex_col()
            .child(section_label("History", cx))
            .children(log)
            .children(map)
            .child(body)
            .into_any_element()
    }

    /// The card asking before a discard: each file and what it loses.
    fn render_discard(&self, pending: &PendingDiscard, cx: &mut Context<Self>) -> AnyElement {
        const SHOWN: usize = 6;
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let base = |path: &str| {
            let path = path.trim_end_matches('/');
            path.rsplit('/').next().unwrap_or(path).to_owned()
        };
        let (tracked, untracked) = (pending.tracked(), pending.untracked());
        let title = match (pending.entries.as_slice(), tracked, untracked) {
            ([one], 0, _) => format!("Move “{}” to the trash?", base(&one.path)),
            ([one], _, _) => format!("Discard the changes to “{}”?", base(&one.path)),
            (_, 0, n) => format!("Move {n} untracked files to the trash?"),
            (all, _, _) => format!("Discard the changes to {} files?", all.len()),
        };
        let mut detail = Vec::new();
        if tracked > 0 {
            detail.push(if tracked == 1 {
                "The file goes back to its staged version (or the last commit's). This can't be undone."
            } else {
                "Tracked files go back to their staged version (or the last commit's). This can't be undone."
            });
        }
        if untracked > 0 {
            detail.push(if untracked == 1 && tracked == 0 {
                "It isn't tracked: it moves to the trash, and Undo brings it back."
            } else {
                "Untracked files move to the trash, and Undo brings them back."
            });
        }
        let lost = |e: &StatusEntry| -> String {
            match e.unstaged {
                Some(FileChange::Untracked) => "untracked".into(),
                Some(FileChange::Deleted) => "brings it back".into(),
                _ => match pending
                    .stats
                    .as_ref()
                    .and_then(|s| s.iter().find(|f| f.path == e.path))
                {
                    Some(f) if f.binary => "binary change".into(),
                    Some(f) => format!("+{} −{}", f.additions, f.deletions),
                    None if pending.stats.is_some() => "changed".into(),
                    None => "…".into(),
                },
            }
        };
        let files: Vec<AnyElement> = pending
            .entries
            .iter()
            .take(SHOWN)
            .enumerate()
            .map(|(ix, e)| {
                div()
                    .id(("git-discard-file", ix))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(m.text_xs)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_family(m.font_mono.clone())
                            .text_color(p.text.hsla())
                            .child(e.path.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(m.font_mono.clone())
                            .text_color(p.text_subtle.hsla())
                            .child(lost(e)),
                    )
                    .into_any_element()
            })
            .collect();
        let more = pending.entries.len().saturating_sub(SHOWN);
        let unsaved = (!pending.dirty.is_empty()).then(|| {
            format!(
                "Unsaved edits in {} stay in the open tab; saving writes them again.",
                pending.dirty.join(", ")
            )
        });
        let button = |id: &'static str, label: &'static str, fill: Option<Rgb>, cx: &App| {
            crate::diff::confirm_button(id, label, fill, m.text_sm, cx)
        };
        let confirm = if tracked == 0 {
            "Move to Trash"
        } else {
            "Discard"
        };
        let busy = self.model.read(cx).is_busy();
        div()
            .id("git-discard-confirm")
            .test_support()
            .occlude()
            .flex()
            .flex_col()
            .gap(px(8.))
            .mx(px(2.))
            .my(px(4.))
            .p(px(12.))
            .rounded(m.radius_field)
            .bg(p.surface.hsla())
            .border_1()
            .border_color(p.border_strong.hsla())
            .text_size(m.text_sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(
                        if tracked == 0 {
                            Icon::Trash
                        } else {
                            Icon::Undo
                        },
                        px(14.),
                        p.rose.hsla(),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .children(files)
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child(format!("and {more} more")),
                        )
                    }),
            )
            .child(
                div()
                    .id("git-discard-detail")
                    .test_support()
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(detail.join(" ")),
            )
            .children(unsaved.map(|text| {
                div()
                    .id("git-discard-unsaved")
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(icon(Icon::CircleAlert, px(12.), p.sand.hsla()))
                    .child(div().flex_1().min_w_0().child(text))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        button("git-discard-cancel", "Cancel", None, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_discard(cx))),
                    )
                    .child(
                        button("git-discard-ok", confirm, Some(p.rose), cx)
                            .when(busy, |b| b.opacity(0.6))
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_discard(cx))),
                    ),
            )
            .into_any_element()
    }

    /// What the last discard did, with Undo while its trash moves can be
    /// undone.
    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.model.read(cx);
        let notice = model.notice()?.clone();
        let undo = model.can_undo_discard(cx);
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        Some(
            div()
                .id("git-discard-notice")
                .test_support()
                .flex()
                .items_center()
                .gap(px(8.))
                .mx_2()
                .px(px(10.))
                .py(px(4.))
                .rounded(m.radius_field)
                .bg(p.surface.hsla())
                .text_size(m.text_xs)
                .text_color(p.text.hsla())
                .child(icon(Icon::Check, px(13.), p.green.hsla()))
                .child(div().flex_1().min_w_0().child(notice.text))
                .when(undo, |d| {
                    // Controls of at least 22 px (#1225).
                    d.child(
                        button_frame(ButtonKind::Ghost, true, cx)
                            .id("git-discard-undo")
                            .test_support()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.sage.hsla())
                            .child("Undo")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.update(cx, |m, cx| m.undo_discard(cx));
                            })),
                    )
                })
                .child(
                    icon_button("git-discard-notice-close", Icon::X, true, cx)
                        .test_support()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.dismiss_notice(cx));
                        })),
                )
                .into_any_element(),
        )
    }

    fn note(text: impl Into<SharedString>, cx: &App) -> AnyElement {
        let t = cx.tokens();
        div()
            .px_2()
            .py_1()
            .text_size(t.metrics.text_sm)
            .text_color(t.palette.text_subtle.hsla())
            .child(text.into())
            .into_any_element()
    }
}

pub(super) fn tooltip(text: SharedString, cx: &mut App) -> AnyView {
    cx.new(|_| Tip(text)).into()
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        popover(cx)
            .px(px(10.))
            .py(px(6.))
            .max_w(px(320.))
            .text_size(t.metrics.text_sm)
            .text_color(t.palette.text.hsla())
            .font_family(t.metrics.font_ui.clone())
            .child(self.0.clone())
    }
}

fn rows(repo: &RootGit, group: Group) -> Vec<&StatusEntry> {
    match group {
        Group::Staged => repo.staged().collect(),
        Group::Unstaged => repo.unstaged().collect(),
        Group::Conflicts => repo.conflicts().collect(),
    }
}

impl Render for GitPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.watch_diffs(cx);
        self.ensure_counts(cx);
        let model = self.model.read(cx);
        let root = self.root(cx);
        let repo = root.and_then(|r| model.root(r)).cloned();
        let error = model.error().map(ToOwned::to_owned);
        let loading = root.is_some_and(|r| model.is_loading(r));
        let has_workspace = model.workspace().is_some();
        let t = cx.tokens();
        let p = t.palette.clone();
        let m = t.metrics.clone();
        let mut pane = div()
            .id("sidebar-git-pane")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            // 6 px under the pane strip and between groups (board
            // Next-Git, #1225).
            .pt(px(6.))
            .gap(px(6.))
            .overflow_y_scroll();
        let body: Vec<AnyElement> = match (&repo, has_workspace) {
            (_, false) => vec![Self::note("No folder open", cx)],
            (None, true) => vec![Self::note("No repository", cx)],
            (Some(_), _) if loading => vec![Self::note("Loading…", cx)],
            (Some(r), _) if r.status.is_none() => vec![Self::note(
                r.unavailable
                    .clone()
                    .unwrap_or_else(|| "No repository".into()),
                cx,
            )],
            (Some(r), _) => {
                let mut parts = Vec::new();
                parts.extend(self.render_roots(r.root, cx));
                parts.push(self.render_branch(r, cx));
                parts.push(self.render_commit(r, cx));
                parts.extend(self.render_group(r, Group::Conflicts, cx));
                parts.extend(self.render_group(r, Group::Staged, cx));
                parts.extend(self.render_group(r, Group::Unstaged, cx));
                parts.push(self.render_stashes(r, cx));
                parts.push(self.render_history(r, cx));
                parts
            }
        };
        if let Some(err) = error {
            pane = pane.child(
                div()
                    .id("git-error")
                    .test_support()
                    .mx_2()
                    .px_2()
                    .py_1()
                    .rounded(m.radius_control)
                    .bg(p.rose.alpha(0.12))
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .cursor_pointer()
                    .child(err)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.update(cx, |m, cx| m.dismiss_error(cx));
                    })),
            );
        }
        if let Some(notice) = self.render_notice(cx) {
            pane = pane.child(notice);
        }
        pane.children(body)
    }
}
