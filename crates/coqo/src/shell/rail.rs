// SPDX-License-Identifier: Apache-2.0

//! The workspace rail (design boards 1 and 6, PLAN §7.9).
//!
//! One 36 px tile per **project** (ADR 0028): a repository with the
//! workspaces of all its worktrees, or a workspace in no repository
//! ([`RailProject`]), in the order the user dragged them to, with the project's
//! initials. The window's current project is lit in sage. A badge in the
//! top-right corner counts the project's agent sessions, across all its
//! worktrees, that wait for the user (`sand`), or shows `!` when one
//! failed (`rose`); a dot in the bottom-right corner shows an agent working
//! (`blue`, pulsing) or done (`sage`). Background workspaces keep running
//! in the daemon, so their badges stay live ([`AgentActivity`]). The
//! tooltip lists the busy sessions with the agent's status line. The
//! worktrees themselves are switched in the sidebar (`crate::worktrees`).
//!
//! - **Click** (or `Ctrl/Cmd+1..9`): switch the window to the project's
//!   most recently opened worktree, saving this one's layout and restoring
//!   that one's, or focus the window that already shows it.
//! - **Drag** a button up or down to move its project (#193). The rail
//!   shows where it lands while dragging; dropping stores the order in the
//!   daemon (`workspace/reorder`), so every window's rail and
//!   `Ctrl/Cmd+1..9` follow it, across restarts. New projects go at the
//!   bottom.
//! - **Right-click:** open in a new window, rename (the main worktree's
//!   workspace), give it a colour and an icon, reveal the folder, or remove
//!   the project's workspaces from the list (`workspace/remove`, which never
//!   touches their folders).
//! - **Colour and icon** (#1150): a picker with the tab groups' colours
//!   ([`ClusterColor`]) and *default*, an icon grid ([`Icon::PROJECT`]) with
//!   *none* (the initials). The colour tints the button; the icon replaces
//!   the initials ([`RailGlyph`]; no emoji, see there). The daemon
//!   keeps both on the main worktree's workspace, as the name
//!   (`workspace/setAppearance`), so every window's rail follows.
//! - The project list **scrolls** inside the rail when the projects do not
//!   fit (#1163): Home above and the **+** and the core buttons below stay
//!   whole. A fade marks each cut edge, with a dot on it when a project
//!   past it waits or failed, the lit project is scrolled into view, and a
//!   drag near an edge scrolls the list.
//! - The **Home** button above the projects (ADR 0057, `design/home.md`)
//!   shows the Home workspace in this window, or focuses the window that
//!   shows it. It is not a project: not in `Ctrl/Cmd+1..9`, not draggable,
//!   no context menu. Its badges count the Home chats only.
//! - **+** opens a folder as a new workspace.
//! - The **bell** shows the unread alerts (a `sand` count when one needs
//!   you, `rose` when one failed) and opens the alert center
//!   ([`crate::alerts`]); opening an alert there is a [`RailEvent`] the
//!   window acts on.

use coqo_ui::popup::popup as popup_card;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use coqo_protocol::methods::{
    agents::{AgentState, SessionInfo},
    alerts::Alert,
    workspace::{WorkspaceId, WorkspaceInfo},
};
use coqo_ui::{
    ActiveTokens as _, Appearance, Rgb,
    dock::ClusterColor,
    gpui::{
        Animation, AnimationExt as _, AnyElement, App, AppContext as _, BoxShadow, Context,
        DragMoveEvent, Entity, EventEmitter, FontWeight, Hsla, InteractiveElement as _,
        IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Pixels, Render, ScrollHandle,
        SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
        anchored, deferred, div, hsla, linear_color_stop, linear_gradient, point,
        prelude::FluentBuilder as _, pulsating_between, px,
    },
    input::{PromptInput, PromptInputEvent},
    widgets::{Icon, TestSupportExt as _, corner_badge, icon, kbd, popover, tooltip},
};

use crate::{
    activity::{AgentActivity, WorkspaceActivity},
    alerts::{
        AlertCenter,
        view::{self as alert_view, CenterActions},
    },
    chat::{agent_dot, status_line},
    inbox::Inbox,
    shell::Shell,
    welcome::shortcut,
    windows,
    workspace::{self, KnownWorkspaces, RailProject, Workspaces, initials, prompt_open_folder_in},
};

/// What a rail button's top-right badge says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    /// This many sessions wait for the user (a question, a permission
    /// request, or blocked).
    Waiting(usize),
    /// A session failed, and none waits.
    Error,
}

/// What a rail button's bottom-right dot says, when there is no badge to
/// read first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    /// An agent is running a turn.
    Working,
    /// An agent finished its turn.
    Done,
}

impl Badge {
    pub fn of(activity: WorkspaceActivity) -> Option<Self> {
        if activity.waiting > 0 {
            Some(Self::Waiting(activity.waiting))
        } else if activity.errors > 0 {
            Some(Self::Error)
        } else {
            None
        }
    }
}

impl Dot {
    pub fn of(activity: WorkspaceActivity) -> Option<Self> {
        if activity.working > 0 {
            Some(Self::Working)
        } else if activity.done > 0 {
            Some(Self::Done)
        } else {
            None
        }
    }
}

/// What the rail asks its window to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailEvent {
    /// Open where an alert points (the alert center's row was clicked).
    OpenAlert(Box<Alert>),
    /// Show the agents overview (its button was clicked).
    ShowAgents,
    /// Show Settings (its button was clicked).
    ShowSettings,
    /// Show the PR inbox (its button was clicked).
    ShowInbox,
    /// Open the sidebar, or close it (its button was clicked).
    ToggleSidebar,
}

/// A click on the bell this soon after the alert center closed by a click
/// outside it is that same click: it should not open the center again.
const REOPEN_GUARD: Duration = Duration::from_millis(250);

/// The space between rail buttons.
const RAIL_GAP: Pixels = px(8.);
const RAIL_PAD: Pixels = px(4.);

/// The rail's icon buttons (sidebar, agents, bell, settings):
/// smaller than a project's tile (`Metrics::rail_button`).
const RAIL_ICON: Pixels = px(30.);

/// What the project list keeps free above its first tile and below its last
/// one, inside the scroll area: room for a badge, a dot and the ring round a
/// badge that overhang their tile, which the scroll area would clip.
const LIST_PAD: Pixels = px(6.);

/// How far the project list's scroll area reaches beyond the rail on each
/// side, so the badges overhanging a tile at the rail's side are not cut.
const LIST_BLEED: Pixels = px(4.);

/// The soft edge where the project list is cut, and the distance from the
/// list's edge at which a dragged button scrolls it.
const FADE: Pixels = px(18.);
const DRAG_EDGE: Pixels = px(28.);
/// The chevron on a cut edge's fade: a hit area of the smallest clickable size.
const EDGE_HIT: Pixels = px(22.);

/// The nearest project past a cut edge that needs the user, and how many do.
#[derive(Debug, PartialEq, Eq)]
struct Hidden {
    badge: Badge,
    ix: usize,
    n: usize,
}

impl Hidden {
    /// What the edge's chevron says on hover.
    fn tip(&self, above: bool) -> String {
        let what = match self.badge {
            Badge::Waiting(_) => "waiting",
            Badge::Error => "failed",
        };
        format!(
            "{} {} {what} {}",
            self.n,
            if self.n == 1 { "project" } else { "projects" },
            if above { "above" } else { "below" },
        )
    }
}

/// The projects out of view past one edge of the list (a project is out of
/// view when the middle of its button is) that need the user: waiting ones
/// if any, else failed ones. `at` is the list's scroll offset.
fn hidden_past(
    attention: &[Option<Badge>],
    above: bool,
    at: Pixels,
    view: Pixels,
    pitch: Pixels,
    tile: Pixels,
) -> Option<Hidden> {
    let (mut waiting, mut failed) = (Vec::new(), Vec::new());
    for (ix, badge) in attention.iter().enumerate() {
        let centre = LIST_PAD + pitch * ix as f32 + tile / 2. + at;
        let out = if above {
            centre < px(0.)
        } else {
            centre > view
        };
        match badge {
            Some(Badge::Waiting(_)) if out => waiting.push(ix),
            Some(Badge::Error) if out => failed.push(ix),
            _ => {}
        }
    }
    // Waiting first, as on the button itself.
    let (badge, ixs) = if waiting.is_empty() {
        (Badge::Error, failed)
    } else {
        (Badge::Waiting(1), waiting)
    };
    // Nearest the edge: the last one above, the first one below.
    let nearest = if above { ixs.last() } else { ixs.first() };
    nearest.map(|&ix| Hidden {
        badge,
        ix,
        n: ixs.len(),
    })
}

/// The key of the Home button's badges and dot: no project's index.
const HOME_IX: usize = usize::MAX;

/// A rail button being dragged (#193): the project's place on the rail
/// when the drag started. It renders as the button under the pointer.
#[derive(Debug, Clone)]
pub struct DraggedProject {
    /// Its index on the rail, from 0.
    pub from: usize,
    glyph: RailGlyph,
    color: Option<String>,
    selected: bool,
}

impl Render for DraggedProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let light = t.appearance == Appearance::Light;
        let accent = accent_of(self.color.as_deref(), p);
        let button = div()
            .id("dragged-project")
            .size(m.rail_button)
            .flex()
            .items_center()
            .justify_center()
            .rounded(m.radius_rail)
            .text_size(px(13.))
            .font_weight(FontWeight::BOLD)
            .cursor_grabbing()
            .child(
                self.glyph
                    .render(usize::MAX, glyph_color(self.selected, accent, p).hsla()),
            );
        project_surface(button, self.selected, accent, p, light)
    }
}

/// What a project's rail button shows (#1150).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailGlyph {
    /// The name's initials ([`initials`]): no icon, or one Coqo doesn't know.
    Initials(String),
    /// A bundled icon.
    Icon(Icon),
}

impl RailGlyph {
    /// The glyph of a project called `name` whose stored icon
    /// ([`WorkspaceInfo::icon`]) is `icon`: a bundled icon by its Lucide
    /// name. Anything else (an icon a later Coqo bundles) is the initials.
    ///
    /// No emoji: GPUI draws text with swash, which has no COLRv1, the only
    /// colour emoji font of current Fedora and others, so an emoji came out
    /// blank (#1150).
    pub fn of(name: &str, icon: Option<&str>) -> Self {
        icon.and_then(Icon::from_name)
            .map(Self::Icon)
            .unwrap_or_else(|| Self::Initials(initials(name)))
    }

    /// The glyph inside the 42 px button at place `ix`, in `color`.
    fn render(&self, ix: usize, color: Hsla) -> AnyElement {
        let (id, glyph) = match self {
            Self::Initials(letters) => ("workspace-initials", div().child(letters.clone())),
            Self::Icon(i) => ("workspace-icon", div().child(icon(*i, px(16.), color))),
        };
        glyph
            .id((id, ix))
            .test_support()
            .flex()
            .items_center()
            .into_any_element()
    }
}

/// The accent a stored rail colour ([`WorkspaceInfo::color`]) is drawn
/// in: a tab group's colour, so it reads in every theme. An unknown name
/// is the default.
fn accent_of(color: Option<&str>, p: &coqo_ui::Palette) -> Option<Rgb> {
    color
        .and_then(ClusterColor::from_name)
        .map(|c| p.cluster(c))
}

/// The rail's order of `len` projects while the one at `from` is held over
/// place `to`: indices into the rail, top to bottom.
pub fn drag_order(len: usize, from: usize, to: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    if from < len && to < len {
        let held = order.remove(from);
        order.insert(to, held);
    }
    order
}

/// A rename in progress.
struct Renaming {
    id: WorkspaceId,
    input: Entity<PromptInput>,
    _events: Subscription,
}

/// The colour and icon picker, while open (#1150).
struct Styling {
    /// A workspace of the project, to find its button.
    id: WorkspaceId,
    /// The workspaces it sets ([`RailProject::look_targets`]).
    targets: Vec<WorkspaceId>,
    /// What it shows as chosen: what was last sent, so two quick picks
    /// don't race the daemon's events.
    color: Option<String>,
    icon: Option<String>,
}

/// The rail of one window. See the module docs.
pub struct Rail {
    workspaces: Entity<Workspaces>,
    /// The workspace whose context menu is open.
    menu: Option<WorkspaceId>,
    renaming: Option<Renaming>,
    styling: Option<Styling>,
    /// Whether the alert center is open.
    alerts_open: bool,
    alerts_closed_at: Option<Instant>,
    /// While a button is dragged (#193): where it started, and where it
    /// would land (none while the pointer is off the rail).
    drag: Option<(usize, Option<usize>)>,
    /// The project list's scroll position.
    projects: ScrollHandle,
    /// The project last scrolled into view because it was lit (its first
    /// workspace) and the list's height then, so a scroll by hand is not
    /// undone on every frame.
    revealed: Option<(WorkspaceId, Pixels)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RailEvent> for Rail {}

impl std::fmt::Debug for Rail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rail")
            .field("menu", &self.menu)
            .field("renaming", &self.renaming.as_ref().map(|r| &r.id))
            .finish_non_exhaustive()
    }
}

impl Rail {
    /// The rail of the window showing `workspaces`.
    pub fn new(workspaces: Entity<Workspaces>, cx: &mut Context<Self>) -> Self {
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            this.close_menu(cx);
            this.close_alerts(cx);
            this.finish_rename(false, cx);
            this.close_styling(cx);
        });
        let mut subscriptions = vec![cx.observe(&workspaces, |_, _, cx| cx.notify())];
        if let Some(known) = KnownWorkspaces::global(cx) {
            subscriptions.push(cx.observe(&known, |this, known, cx| {
                // A removed workspace takes its menu with it.
                let known = known.read(cx);
                if this.menu.as_ref().is_some_and(|id| known.get(id).is_none()) {
                    this.menu = None;
                }
                if this
                    .renaming
                    .as_ref()
                    .is_some_and(|r| known.get(&r.id).is_none())
                {
                    this.renaming = None;
                }
                if this
                    .styling
                    .as_ref()
                    .is_some_and(|s| known.get(&s.id).is_none())
                {
                    this.styling = None;
                }
                cx.notify();
            }));
            // Another window shows a workspace the list may not have yet.
            subscriptions.push(
                cx.subscribe(&known, |_, _, _: &workspace::WindowWorkspaceChanged, cx| {
                    cx.notify()
                }),
            );
        }
        if let Some(activity) = AgentActivity::global(cx) {
            subscriptions.push(cx.observe(&activity, |_, _, cx| cx.notify()));
        }
        if let Some(center) = AlertCenter::global(cx) {
            subscriptions.push(cx.observe(&center, |_, _, cx| cx.notify()));
        }
        if let Some(inbox) = Inbox::global(cx) {
            subscriptions.push(cx.observe(&inbox, |_, _, cx| cx.notify()));
        }
        Self {
            workspaces,
            menu: None,
            renaming: None,
            styling: None,
            alerts_open: false,
            alerts_closed_at: None,
            drag: None,
            projects: ScrollHandle::new(),
            revealed: None,
            _subscriptions: subscriptions,
        }
    }

    /// The projects on the rail, top to bottom: every known workspace's,
    /// and those the windows show even before the list has them. A window
    /// shows a workspace when `workspace/open` answers; the list hears of
    /// it from the later `workspace/events` notification, so without these
    /// another window's rail would lag it (#510).
    pub fn list(&self, cx: &App) -> Vec<RailProject> {
        // Home is not a project (ADR 0057): it gets a button of its own.
        let mut list: Vec<WorkspaceInfo> = KnownWorkspaces::global(cx)
            .map(|known| {
                known
                    .read(cx)
                    .all()
                    .iter()
                    .filter(|w| !w.home)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let current = self.workspaces.read(cx).current().cloned();
        for shown in current.into_iter().chain(Workspaces::shown(cx)) {
            if !shown.home && !list.iter().any(|w| w.id == shown.id) {
                list.push(shown);
            }
        }
        RailProject::group(&list)
    }

    /// The Home workspace, once the daemon has listed it.
    pub fn home(&self, cx: &App) -> Option<WorkspaceInfo> {
        KnownWorkspaces::global(cx)?
            .read(cx)
            .all()
            .iter()
            .find(|w| w.home)
            .cloned()
    }

    /// Show Home in this window, or focus the window that shows it.
    pub fn show_home(&mut self, cx: &mut Context<Self>) {
        if let Some(home) = self.home(cx) {
            self.switch_to(home.id, cx);
        }
    }

    /// Where the dragged button would land, while one is dragged.
    #[cfg(test)]
    pub fn drop_at(&self) -> Option<usize> {
        self.drag.and_then(|(_, to)| to)
    }

    /// Follow a dragged button: the place under the pointer, or none while
    /// the pointer is off the rail. Near the top or bottom of the project
    /// list the list scrolls, so a button can be taken to a project that is
    /// out of view.
    fn drag_move(&mut self, e: &DragMoveEvent<DraggedProject>, cx: &mut Context<Self>) {
        let len = self.list(cx).len();
        let pitch = cx.tokens().metrics.rail_button + RAIL_GAP;
        let pos = e.event.position;
        let view = self.projects.bounds();
        if e.bounds.contains(&pos) && view.size.height > px(0.) {
            let step = if pos.y < view.top() + DRAG_EDGE {
                Some(DRAG_EDGE - (pos.y - view.top()).max(px(0.)))
            } else if pos.y > view.bottom() - DRAG_EDGE {
                Some(-(DRAG_EDGE - (view.bottom() - pos.y).max(px(0.))))
            } else {
                None
            };
            if let Some(step) = step {
                self.scroll_projects_by(step / 2., cx);
            }
        }
        let to = e.bounds.contains(&pos).then(|| {
            let y = pos.y - self.projects.bounds().top() - self.projects.offset().y - LIST_PAD
                + RAIL_GAP / 2.;
            ((y / pitch).floor().max(0.) as usize).min(len.saturating_sub(1))
        });
        let drag = Some((e.drag(cx).from, to));
        if drag != self.drag {
            self.drag = drag;
            cx.notify();
        }
    }

    /// Scroll the project list by `dy` (positive shows what is above), kept
    /// inside the list.
    fn scroll_projects_by(&mut self, dy: Pixels, cx: &mut Context<Self>) {
        let at = self.projects.offset();
        let to = (at.y + dy).clamp(-self.projects.max_offset().y, px(0.));
        if to != at.y {
            self.projects.set_offset(point(at.x, to));
            cx.notify();
        }
    }

    /// Scroll the lit project (its place on the rail and its key) into view
    /// when the window has just switched to it, or when the list's height
    /// changed under it; a scroll by hand is left alone otherwise. The list
    /// has no height before its first frame, so it asks for one more.
    fn reveal_lit(
        &mut self,
        lit: Option<(usize, WorkspaceId)>,
        count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((ix, key)) = lit else {
            self.revealed = None;
            return;
        };
        let view = self.projects.bounds().size.height;
        if view <= px(0.) {
            let rail = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                rail.update(cx, |_, cx| cx.notify()).ok();
            });
            return;
        }
        if self.drag.is_some()
            || self
                .revealed
                .as_ref()
                .is_some_and(|(seen, at)| *seen == key && *at == view)
        {
            return;
        }
        self.revealed = Some((key, view));
        self.scroll_to_project(ix, count, cx);
    }

    /// Scroll the list the least that shows project `ix` of `count` whole.
    fn scroll_to_project(&mut self, ix: usize, count: usize, cx: &mut Context<Self>) {
        let view = self.projects.bounds().size.height;
        let tile = cx.tokens().metrics.rail_button;
        let top = LIST_PAD + (tile + RAIL_GAP) * ix as f32;
        // The list's content height, from its parts: its own measure lags a
        // frame behind a project that has just been added.
        let content = LIST_PAD * 2. + (tile + RAIL_GAP) * count as f32 - RAIL_GAP;
        let most = (content - view).max(px(0.));
        let at = self.projects.offset();
        let y = if top + at.y < px(0.) {
            -(top - LIST_PAD)
        } else if top + tile + at.y > view {
            view - top - tile - LIST_PAD
        } else {
            at.y
        };
        let y = y.clamp(-most, px(0.));
        if y != at.y {
            self.projects.set_offset(point(at.x, y));
            cx.notify();
        }
    }

    /// Move the dragged project to where it was dropped, for every window.
    pub fn drop_project(&mut self, dragged: &DraggedProject, cx: &mut Context<Self>) {
        let Some((_, Some(to))) = self.drag.take() else {
            return;
        };
        cx.notify();
        let list = self.list(cx);
        let Some(ids) = RailProject::moved(&list, dragged.from, to) else {
            return;
        };
        // Show it at once; the daemon's events confirm it.
        if let Some(known) = KnownWorkspaces::global(cx) {
            known.update(cx, |known, cx| known.set_rail_order(&ids, cx));
        }
        workspace::reorder(ids, cx);
    }

    /// The workspace whose context menu is open.
    #[cfg(test)]
    pub fn menu(&self) -> Option<&WorkspaceId> {
        self.menu.as_ref()
    }

    /// The name field of a rename in progress.
    #[cfg(test)]
    pub fn rename_input(&self) -> Option<&Entity<PromptInput>> {
        self.renaming.as_ref().map(|r| &r.input)
    }

    /// Switch the window to the `index`th project on the rail (from 0).
    pub fn switch_to_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(project) = self.list(cx).into_iter().nth(index) {
            self.switch_to_project(&project, cx);
        }
    }

    /// Switch to `project`'s most recently opened worktree, unless the
    /// window shows one of its worktrees already. While the window shows a
    /// place (Pull requests, Agents, Settings) it shows none (#1231,
    /// #1358): this leaves the place, also for the project the window had,
    /// as leaving Home does.
    fn switch_to_project(&mut self, project: &RailProject, cx: &mut Context<Self>) {
        let current = self.shown_workspace(cx);
        if current.as_ref().is_some_and(|id| project.contains(id)) {
            self.close_menu(cx);
            return;
        }
        self.switch_to(project.latest().id.clone(), cx);
    }

    /// The workspace the window shows: none while it shows a place, so no
    /// project's button (nor Home) is lit then (#1231, #1358).
    fn shown_workspace(&self, cx: &App) -> Option<WorkspaceId> {
        let w = self.workspaces.read(cx);
        w.current()
            .filter(|_| !w.shows_place())
            .map(|w| w.id.clone())
    }

    fn switch_to(&mut self, id: WorkspaceId, cx: &mut Context<Self>) {
        self.menu = None;
        self.workspaces.update(cx, |w, cx| w.switch_to(id, cx));
        cx.notify();
    }

    /// Whether the alert center is open.
    pub fn alerts_open(&self) -> bool {
        self.alerts_open
    }

    /// Open the alert center, or close it.
    pub fn toggle_alerts(&mut self, cx: &mut Context<Self>) {
        if !self.alerts_open
            && self
                .alerts_closed_at
                .is_some_and(|t| t.elapsed() < REOPEN_GUARD)
        {
            return;
        }
        self.menu = None;
        self.renaming = None;
        self.styling = None;
        self.alerts_open = !self.alerts_open;
        cx.notify();
    }

    fn close_alerts(&mut self, cx: &mut Context<Self>) {
        if self.alerts_open {
            self.alerts_open = false;
            self.alerts_closed_at = Some(Instant::now());
            cx.notify();
        }
    }

    /// Open where `alert` points: the window does it.
    fn open_alert(&mut self, alert: Alert, cx: &mut Context<Self>) {
        self.alerts_open = false;
        cx.emit(RailEvent::OpenAlert(Box::new(alert)));
        cx.notify();
    }

    fn open_menu(&mut self, id: WorkspaceId, cx: &mut Context<Self>) {
        self.alerts_open = false;
        self.renaming = None;
        self.styling = None;
        self.menu = Some(id);
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// Show `id` in a new window (unless a window shows it already: then
    /// that one is focused, as only one window shows a workspace).
    fn open_in_new_window(&mut self, id: WorkspaceId, cx: &mut Context<Self>) {
        self.close_menu(cx);
        if let Some(window) = Workspaces::window_showing(&id, cx) {
            window
                .update(cx, |_, window, _| window.activate_window())
                .ok();
            return;
        }
        match windows::open(cx) {
            Ok((_, shell)) => {
                let workspaces = shell.read(cx).workspaces().clone();
                workspaces.update(cx, |w, cx| w.switch_to(id, cx));
            }
            Err(err) => eprintln!("coqo: failed to open a window: {err:#}"),
        }
    }

    fn start_rename(&mut self, id: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let name = KnownWorkspaces::global(cx)
            .and_then(|known| known.read(cx).get(&id).map(|w| w.name.clone()))
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut input = PromptInput::new("Workspace name", 1, 1, window, cx);
            input.set_text(name, window, cx);
            input
        });
        let events = cx.subscribe(&input, |this, _, event, cx| match event {
            PromptInputEvent::Submit => this.finish_rename(true, cx),
            PromptInputEvent::Cancel => this.finish_rename(false, cx),
            _ => {}
        });
        let focus = coqo_ui::gpui::Focusable::focus_handle(input.read(cx), cx);
        window.focus(&focus, cx);
        self.renaming = Some(Renaming {
            id,
            input,
            _events: events,
        });
        cx.notify();
    }

    /// End the rename, sending the new name if `accept`.
    fn finish_rename(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        if accept {
            let name = renaming.input.read(cx).text(cx);
            workspace::rename(renaming.id, &name, cx);
        }
        cx.notify();
    }

    /// Open the colour and icon picker for `project` (#1150).
    fn start_styling(&mut self, project: &RailProject, cx: &mut Context<Self>) {
        self.menu = None;
        self.styling = Some(Styling {
            id: project.latest().id.clone(),
            targets: project.look_targets(),
            color: project.color.clone(),
            icon: project.icon.clone(),
        });
        cx.notify();
    }

    /// Change the picker's colour (`Some(c)`) and icon (`Some(i)`), and send
    /// both to the daemon.
    fn set_look(
        &mut self,
        color: Option<Option<String>>,
        icon: Option<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(styling) = self.styling.as_mut() else {
            return;
        };
        if let Some(color) = color {
            styling.color = color;
        }
        if let Some(icon) = icon {
            styling.icon = icon;
        }
        workspace::set_appearance(
            styling.targets.clone(),
            styling.color.clone(),
            styling.icon.clone(),
            cx,
        );
        cx.notify();
    }

    /// Pick a bundled icon, or `None` for the initials.
    fn pick_icon(&mut self, icon: Option<Icon>, cx: &mut Context<Self>) {
        self.set_look(None, Some(icon.map(|i| i.name().to_owned())), cx);
    }

    fn close_styling(&mut self, cx: &mut Context<Self>) {
        if self.styling.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the colour and icon picker is open.
    #[cfg(test)]
    pub fn styling_open(&self) -> bool {
        self.styling.is_some()
    }

    /// Show the workspace's first folder in the platform's file manager.
    fn reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.close_menu(cx);
        cx.reveal_path(&path);
    }

    fn remove(&mut self, ids: Vec<WorkspaceId>, cx: &mut Context<Self>) {
        self.close_menu(cx);
        for id in ids {
            workspace::remove(id, cx);
        }
    }
}

impl Render for Rail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.list(cx);
        let current = self.shown_workspace(cx);
        let activity = AgentActivity::global(cx);
        // A drag that ended off the rail leaves nothing behind.
        if !cx.has_active_drag() {
            self.drag = None;
        }
        let dragged = self.drag.map(|(from, _)| from);
        let order = match self.drag {
            Some((from, Some(to))) => drag_order(list.len(), from, to),
            _ => (0..list.len()).collect(),
        };
        // What each place's project asks of the user, for the cut edges.
        let mut attention: Vec<Option<Badge>> = Vec::with_capacity(list.len());
        let mut lit_at = None;
        let mut buttons: Vec<AnyElement> = Vec::with_capacity(list.len());
        for (ix, from) in order.into_iter().enumerate() {
            let project = &list[from];
            // Summed over every worktree of the project.
            let activity = activity
                .as_ref()
                .map(|a| {
                    let a = a.read(cx);
                    project
                        .workspaces
                        .iter()
                        .map(|w| a.of(&w.id.0))
                        .fold(WorkspaceActivity::default(), WorkspaceActivity::sum)
                })
                .unwrap_or_default();
            let selected = current.as_ref().is_some_and(|id| project.contains(id));
            if selected {
                lit_at = Some((ix, project.workspaces[0].id.clone()));
            }
            let held = dragged == Some(from);
            attention.push(Badge::of(activity));
            buttons.push(self.render_workspace(ix, from, project, selected, held, activity, cx));
        }
        self.reveal_lit(lit_at, list.len(), window, cx);
        let open_folder = self.workspaces.downgrade();
        let top = self.render_top(current.as_ref(), cx);
        let list_view = self.list_view(buttons, &attention, cx);
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let muted = p.text_muted.hsla();
        let hover = p.surface.hsla();
        div()
            .id("workspace-rail")
            .test_support()
            .w(m.rail_width)
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(RAIL_GAP)
            .py(RAIL_PAD)
            .on_drag_move(
                cx.listener(|this, e: &DragMoveEvent<DraggedProject>, _, cx| this.drag_move(e, cx)),
            )
            .on_drop(
                cx.listener(|this, dragged: &DraggedProject, _, cx| this.drop_project(dragged, cx)),
            )
            // Three parts: Home and Pull requests above, fixed; the project
            // list, which takes the rest of the height and scrolls; the core
            // buttons below, always whole.
            .child(top)
            .child(list_view)
            // Pinned under the list, never scrolled out of reach: opening a
            // folder is always one click.
            .child(
                rail_tile("add-workspace", cx)
                    .test_support()
                    .border_1()
                    .border_dashed()
                    .border_color(p.border_strong.hsla())
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface.hsla()))
                    .child(icon(Icon::Plus, px(16.), muted))
                    .on_click(move |_, _, cx| prompt_open_folder_in(open_folder.clone(), cx)),
            )
            .child(div().flex_1().min_h_0())
            .child(self.render_sidebar_button(window, cx))
            .child(self.render_agents(window, cx))
            .child(self.render_bell(cx))
            .child(self.render_settings(window, hover, cx))
    }
}

impl Rail {
    /// The Settings button: lit in sage while the window shows Settings
    /// (#1358), as the agents button while it shows the overview.
    fn render_settings(
        &self,
        window: &Window,
        hover: coqo_ui::gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lit = Shell::of_window(window.window_handle(), cx)
            .is_some_and(|shell| shell.read(cx).settings_shown(cx));
        let t = cx.tokens();
        let p = t.palette.clone();
        let light = t.appearance == Appearance::Light;
        let button = rail_button("settings", cx)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(RailEvent::ShowSettings)))
            .tooltip(move |_, cx| {
                cx.new(|_| RailTooltip {
                    name: "Settings".into(),
                    key: Some(shortcut("Ctrl ,")),
                    sessions: Vec::new(),
                })
                .into()
            });
        let button = if lit {
            workspace_surface(button, true, &p, light).child(icon(
                Icon::Settings,
                px(18.),
                p.text.hsla(),
            ))
        } else {
            button.child(icon(Icon::Settings, px(18.), p.text_muted.hsla()))
        };
        button.test_support().into_any_element()
    }
}

impl Rail {
    /// The project list: the buttons in a scroll area that takes the height
    /// the rail has left and scrolls when they do not fit, with a soft fade
    /// at each cut edge. A project out of view that waits for the user or
    /// failed shows as a `sand` or `rose` chevron on the fade of the edge it
    /// is past (its badge cannot be seen); a click scrolls to the nearest
    /// such project, and the tooltip says how many there are.
    fn list_view(
        &self,
        buttons: Vec<AnyElement>,
        attention: &[Option<Badge>],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = attention.len();
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let view = self.projects.bounds().size.height;
        let at = self.projects.offset().y;
        let max = self.projects.max_offset().y;
        let more_above = view > px(0.) && at < px(-0.5);
        let more_below = view > px(0.) && max > px(0.5) && at > -max + px(0.5);
        // A project is out of view when the middle of its button is.
        let pitch = m.rail_button + RAIL_GAP;
        let hidden = |above: bool| hidden_past(attention, above, at, view, pitch, m.rail_button);
        let fade = |id: &'static str, top: bool, hidden: Option<Hidden>| {
            let mut clear = p.ground.hsla();
            clear.a = 0.;
            let (from, to) = if top {
                (p.ground.hsla(), clear)
            } else {
                (clear, p.ground.hsla())
            };
            let el = div()
                .id(id)
                .test_support()
                .absolute()
                .left_0()
                .right_0()
                .h(FADE)
                .flex()
                .justify_center()
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(from, 0.),
                    linear_color_stop(to, 1.),
                ));
            let el = if top {
                el.top_0().items_start()
            } else {
                el.bottom_0().items_end()
            };
            el.children(hidden.map(|Hidden { badge, ix, n }| {
                let (id, color) = match badge {
                    Badge::Waiting(_) => ("rail-more-waiting", p.sand),
                    Badge::Error => ("rail-more-error", p.rose),
                };
                let glyph = if top {
                    Icon::ChevronUp
                } else {
                    Icon::ChevronDown
                };
                let tip = Hidden { badge, ix, n }.tip(top);
                // The hit area is a full 22 px square, reaching past the
                // fade's own edge, away from the list, for what the fade is
                // too low to hold.
                let reach = EDGE_HIT - FADE;
                let hit = div()
                    .id((id, usize::from(top)))
                    .test_support()
                    .absolute()
                    .w(EDGE_HIT)
                    .h(EDGE_HIT)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(icon(glyph, px(14.), color.hsla()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.scroll_to_project(ix, count, cx);
                    }))
                    .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx));
                // The glyph stays centred in the fade, not in the whole area.
                if top {
                    hit.top(-reach).pt(reach)
                } else {
                    hit.bottom(-reach).pb(reach)
                }
            }))
        };
        // Wider than the rail by the bleed on each side, so a badge over a
        // tile's corner is not cut at the rail's edge, and pulled back by
        // the padding so the first tile is a gap from what is above it.
        div()
            .id("rail-projects-area")
            .relative()
            .flex()
            .flex_col()
            .flex_initial()
            .min_h_0()
            .w(m.rail_width + LIST_BLEED * 2.)
            .my(px(-6.))
            .child(
                div()
                    .id("rail-projects")
                    .test_support()
                    .flex_initial()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(RAIL_GAP)
                    .py(LIST_PAD)
                    .overflow_y_scroll()
                    .track_scroll(&self.projects)
                    .children(buttons),
            )
            .when(more_above, |a| {
                a.child(fade("rail-fade-top", true, hidden(true)))
            })
            .when(more_below, |a| {
                a.child(fade("rail-fade-bottom", false, hidden(false)))
            })
            .into_any_element()
    }

    /// The Home button and the hairline under it (`design/home.md`): lit
    /// while the window shows Home, its tooltip lists the busy Home chats,
    /// and its badges count the Home chats only.
    fn render_home(
        &self,
        current: Option<&WorkspaceId>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let home = self.home(cx)?;
        let activity = AgentActivity::global(cx)
            .map(|a| a.read(cx).of(&home.id.0))
            .unwrap_or_default();
        let lit = current == Some(&home.id);
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let light = t.appearance == Appearance::Light;
        let ids = vec![home.id];
        // A core button's size (30 px), as the boards draw Home, so the
        // first project starts where theirs does.
        let button = rail_tile("rail-home", cx)
            .size(m.icon_button)
            .cursor_pointer()
            .hover(|s| s.bg(p.surface.hsla()))
            .on_click(cx.listener(|this, _, _, cx| this.show_home(cx)))
            .tooltip(move |_, cx| {
                let sessions = AgentActivity::global(cx)
                    .map(|a| {
                        let a = a.read(cx);
                        TooltipSession::list(crate::activity::busy_in_any(a.sessions(), &ids))
                    })
                    .unwrap_or_default();
                cx.new(|_| RailTooltip {
                    name: "Home".into(),
                    key: None,
                    sessions,
                })
                .into()
            });
        let button = if lit {
            workspace_surface(button, true, &p, light).child(icon(
                Icon::Home,
                px(16.),
                p.text.hsla(),
            ))
        } else {
            button.child(icon(Icon::Home, px(16.), p.text_muted.hsla()))
        };
        // Badges sit beside the button, not in it (see `render_workspace`).
        let slot = div()
            .relative()
            .size(m.icon_button)
            .flex_none()
            .child(button.test_support())
            .children(
                Badge::of(activity).map(|badge| render_badge(HOME_IX, badge, false, &p, light, cx)),
            )
            .children(Dot::of(activity).map(|dot| render_dot(HOME_IX, dot, &p)));
        Some(slot.into_any_element())
    }

    /// The rail's fixed top (#1231): Home, Pull requests under it as its
    /// pair, and the hairline over the project list. Neither is a project:
    /// no key, no drag, no project menu.
    fn render_top(&self, current: Option<&WorkspaceId>, cx: &mut Context<Self>) -> AnyElement {
        let home = self.render_home(current, cx);
        let inbox = self.render_inbox(cx);
        let hairline = div()
            .id("rail-home-separator")
            .test_support()
            .w(px(20.))
            .h(px(1.))
            .flex_none()
            .bg(cx.tokens().palette.border.hsla());
        div()
            .id("rail-top")
            .test_support()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap(RAIL_GAP)
            .children(home)
            .child(inbox)
            .child(hairline)
            .into_any_element()
    }

    /// The agents overview button (board 6): lit in sage while the window
    /// shows the overview (its Agents place, #1358).
    fn render_agents(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let lit = Shell::of_window(window.window_handle(), cx)
            .is_some_and(|shell| shell.read(cx).agents_shown(cx));
        let t = cx.tokens();
        let p = t.palette.clone();
        let light = t.appearance == Appearance::Light;
        let key: SharedString = shortcut(crate::agents::SHOW_AGENTS_LABEL);
        let button = rail_button("rail-agents", cx)
            .cursor_pointer()
            .hover(|s| s.bg(p.surface.hsla()))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(RailEvent::ShowAgents)))
            .tooltip(move |_, cx| {
                let key = key.clone();
                cx.new(|_| RailTooltip {
                    name: "Agents overview".into(),
                    key: Some(key),
                    sessions: Vec::new(),
                })
                .into()
            });
        let button = if lit {
            workspace_surface(button, true, &p, light).child(icon(
                Icon::LayoutGrid,
                px(18.),
                p.text.hsla(),
            ))
        } else {
            button.child(icon(Icon::LayoutGrid, px(18.), p.text_muted.hsla()))
        };
        button.test_support().into_any_element()
    }

    /// The sidebar button: opens the sidebar when its cross closed it, and
    /// closes it when it is open.
    fn render_sidebar_button(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let open = Shell::of_window(window.window_handle(), cx)
            .is_some_and(|shell| !shell.read(cx).sidebar_collapsed());
        let p = cx.tokens().palette.clone();
        let name: SharedString = if open { "Hide sidebar" } else { "Show sidebar" }.into();
        let color = if open { p.text_muted } else { p.text };
        rail_button("rail-sidebar", cx)
            .test_support()
            .cursor_pointer()
            .hover(|s| s.bg(p.surface.hsla()))
            .child(icon(Icon::Files, px(18.), color.hsla()))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(RailEvent::ToggleSidebar)))
            .tooltip(move |_, cx| {
                let name = name.clone();
                cx.new(|_| RailTooltip {
                    name,
                    key: None,
                    sessions: Vec::new(),
                })
                .into()
            })
            .into_any_element()
    }

    /// The pull-request button (board 5, Strip-PR), under Home and shaped
    /// as it: lit while the window shows the Pull requests place (as Home
    /// while it shows Home), with the number of pull requests that ask for
    /// the user's review in a `sand` badge. A click shows the place
    /// (#1231).
    fn render_inbox(&self, cx: &mut Context<Self>) -> AnyElement {
        let lit = self.workspaces.read(cx).shows_pull_requests();
        let waiting = Inbox::global(cx).map_or(0, |i| i.read(cx).review_requested());
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let light = t.appearance == Appearance::Light;
        let name: SharedString = match waiting {
            0 => "Pull requests".into(),
            1 => "Pull requests · 1 review requested".into(),
            n => format!("Pull requests · {n} reviews requested").into(),
        };
        let button = rail_tile("rail-inbox", cx)
            .size(m.icon_button)
            .cursor_pointer()
            .hover(|s| s.bg(p.surface.hsla()))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(RailEvent::ShowInbox)))
            .tooltip(move |_, cx| {
                let name = name.clone();
                cx.new(|_| RailTooltip {
                    name,
                    key: None,
                    sessions: Vec::new(),
                })
                .into()
            });
        let button = if lit {
            workspace_surface(button, true, &p, light).child(icon(
                Icon::GitPullRequest,
                px(16.),
                p.text.hsla(),
            ))
        } else {
            button.child(icon(Icon::GitPullRequest, px(16.), p.text_muted.hsla()))
        };
        // Dark text on the light accent in the dark appearance, and the other
        // way round, as the workspace badges.
        let text = if light { p.panel_raised } else { p.ground };
        let badge = (waiting > 0).then(|| {
            corner_badge(
                if waiting > 99 {
                    "99+".to_owned()
                } else {
                    waiting.to_string()
                },
                p.sand,
                cx,
            )
            .id("inbox-badge")
            .test_support()
            .text_color(text.hsla())
        });
        div()
            .relative()
            .size(m.icon_button)
            .flex_none()
            .child(button.test_support())
            .children(badge)
            .into_any_element()
    }

    /// The bell, its unread badge, and the alert center when open.
    fn render_bell(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let center = AlertCenter::global(cx);
        let badge = center.as_ref().and_then(|c| c.read(cx).badge());
        let label: SharedString = match badge {
            Some(b) => format!("Alerts · {} unread", b.unread).into(),
            None => "Alerts".into(),
        };
        let bell = rail_button("alerts", cx)
            .test_support()
            .cursor_pointer()
            .when(self.alerts_open, |b| b.bg(p.surface.hsla()))
            .hover(|s| s.bg(p.surface.hsla()))
            .child(icon(
                Icon::Bell,
                px(18.),
                if self.alerts_open {
                    p.text
                } else {
                    p.text_muted
                }
                .hsla(),
            ))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_alerts(cx)))
            .tooltip(move |_, cx| {
                let label = label.clone();
                cx.new(|_| RailTooltip {
                    name: label,
                    key: None,
                    sessions: Vec::new(),
                })
                .into()
            });
        let mut slot = div()
            .relative()
            .size(RAIL_ICON)
            .flex_none()
            .child(bell)
            .children(badge.map(|b| alert_view::bell_badge(b, cx)));
        if self.alerts_open
            && let Some(center) = center
        {
            let rail = cx.entity().downgrade();
            let (dismiss, dnd, all) = (center.downgrade(), center.downgrade(), center.downgrade());
            let actions = CenterActions {
                open: Rc::new(move |alert, _, cx| {
                    let alert = alert.clone();
                    rail.update(cx, |rail, cx| rail.open_alert(alert, cx)).ok();
                }),
                dismiss: Rc::new(move |id, _, cx| {
                    dismiss.update(cx, |c, cx| c.dismiss(id, cx)).ok();
                }),
                toggle_dnd: Rc::new(move |_, cx| {
                    dnd.update(cx, |c, cx| {
                        let on = !c.do_not_disturb();
                        c.set_do_not_disturb(on, cx);
                    })
                    .ok();
                }),
                dismiss_all: Rc::new(move |_, cx| {
                    all.update(cx, |c, cx| c.dismiss_all(cx)).ok();
                }),
            };
            let card = div()
                .id("alerts-popup")
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_alerts(cx)))
                .child(alert_view::center(center.read(cx), &actions, cx));
            slot = slot.child(
                deferred(
                    div()
                        .absolute()
                        .left(beside(RAIL_ICON, &m))
                        .bottom(px(-6.))
                        .child(card),
                )
                .with_priority(3),
            );
        }
        slot.into_any_element()
    }

    /// The button at place `ix` for the project at `from` in the rail's
    /// order (they differ while a button is dragged); `held` dims the
    /// dragged one where it would land.
    #[allow(clippy::too_many_arguments)]
    fn render_workspace(
        &self,
        ix: usize,
        from: usize,
        project: &RailProject,
        selected: bool,
        held: bool,
        activity: WorkspaceActivity,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let light = t.appearance == Appearance::Light;
        let target = project.clone();
        let menu_id = project.latest().id.clone();
        let tooltip_ids: Vec<WorkspaceId> =
            project.workspaces.iter().map(|w| w.id.clone()).collect();
        let name: SharedString = project.name.clone().into();
        // While the picker is open, what it last sent.
        let (color, icon) = match self.styling.as_ref().filter(|s| project.contains(&s.id)) {
            Some(s) => (s.color.clone(), s.icon.clone()),
            None => (project.color.clone(), project.icon.clone()),
        };
        let accent = accent_of(color.as_deref(), &p);
        let glyph = RailGlyph::of(&project.name, icon.as_deref());
        let glyph_el = glyph.render(ix, glyph_color(selected, accent, &p).hsla());
        let dragged = DraggedProject {
            from,
            glyph,
            color,
            selected,
        };
        let key = (ix < 9).then(|| shortcut(&format!("Ctrl {}", ix + 1)));
        let button = div()
            .id(("workspace", ix))
            .relative()
            .size(m.rail_button)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(m.radius_rail)
            .text_size(px(13.))
            .font_weight(FontWeight::BOLD)
            .cursor_pointer()
            .child(glyph_el)
            .on_click(cx.listener(move |this, _, _, cx| this.switch_to_project(&target, cx)))
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    this.open_menu(menu_id.clone(), cx);
                    cx.stop_propagation();
                }),
            )
            .tooltip(move |_, cx| {
                let (name, key) = (name.clone(), key.clone());
                let sessions = AgentActivity::global(cx)
                    .map(|a| {
                        let a = a.read(cx);
                        TooltipSession::list(crate::activity::busy_in_any(
                            a.sessions(),
                            &tooltip_ids,
                        ))
                    })
                    .unwrap_or_default();
                cx.new(|_| RailTooltip {
                    name,
                    key,
                    sessions,
                })
                .into()
            });
        let button = project_surface(button, selected, accent, &p, light).test_support();
        // Badges sit beside the button, not in it: GPUI draws a border over
        // its element's children. On a coloured button they get a ring of
        // the rail's ground, so a sand badge stays apart from a sand button.
        let ringed = accent.is_some();
        let mut slot = div()
            .relative()
            .size(m.rail_button)
            .flex_none()
            .when(held, |s| s.opacity(0.35))
            .child(button)
            .children(
                Badge::of(activity).map(|badge| render_badge(ix, badge, ringed, &p, light, cx)),
            )
            .children(Dot::of(activity).map(|dot| render_dot(ix, dot, &p)));
        if self.menu.as_ref().is_some_and(|id| project.contains(id)) {
            slot = slot.child(self.render_menu(project, cx));
        }
        if let Some(renaming) = self.renaming.as_ref().filter(|r| project.contains(&r.id)) {
            slot = slot.child(render_rename(renaming, cx));
        }
        if let Some(styling) = self.styling.as_ref().filter(|s| project.contains(&s.id)) {
            slot = slot.child(render_styling(styling, project, cx));
        }
        slot.into_any_element()
    }

    fn render_menu(&self, project: &RailProject, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let info = project.latest();
        let shown = Workspaces::window_showing(&info.id, cx).is_some();
        let path = project.folder();
        let several = project.workspaces.len() > 1;
        let item = |id: &'static str, glyph: Icon, label: &'static str, color: Rgb| {
            coqo_ui::widgets::menu_item(id, cx)
                .test_support()
                .text_color(color.hsla())
                .child(icon(glyph, px(14.), color.hsla()))
                .child(label)
        };
        let (new_window, rename, reveal, remove) = (
            info.id.clone(),
            project.main().map(|w| w.id.clone()),
            path.clone(),
            project
                .workspaces
                .iter()
                .map(|w| w.id.clone())
                .collect::<Vec<_>>(),
        );
        let mut card = popup_card("workspace-menu", cx)
            .test_support()
            .w(px(230.))
            .py(px(6.))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(16.))
                    .pt(px(6.))
                    .pb(px(8.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .truncate()
                            .child(project.name.clone()),
                    )
                    .children(path.as_ref().map(|path| {
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .truncate()
                            .child(path.display().to_string())
                    })),
            );
        card = if shown {
            // Only one window shows a workspace.
            card.child(
                item(
                    "workspace-menu-new-window",
                    Icon::Columns,
                    "Open in new window",
                    p.text_subtle,
                )
                .opacity(0.6)
                .cursor_default(),
            )
        } else {
            card.child(
                item(
                    "workspace-menu-new-window",
                    Icon::Columns,
                    "Open in new window",
                    p.text,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_in_new_window(new_window.clone(), cx)
                })),
            )
        };
        card = card
            .children(rename.map(|rename| {
                item("workspace-menu-rename", Icon::FilePen, "Rename…", p.text).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.start_rename(rename.clone(), window, cx)
                    }),
                )
            }))
            .child({
                let project = project.clone();
                item(
                    "workspace-menu-look",
                    Icon::Palette,
                    "Colour and icon…",
                    p.text,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.start_styling(&project, cx)))
            })
            .children(reveal.map(|path| {
                item(
                    "workspace-menu-reveal",
                    Icon::FolderOpen,
                    "Reveal folder",
                    p.text,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.reveal(path.clone(), cx)))
            }))
            .child(
                div()
                    .h(px(1.))
                    .mx(px(12.))
                    .my(px(5.))
                    .bg(p.border_strong.hsla()),
            )
            .child(
                item(
                    "workspace-menu-remove",
                    Icon::Trash,
                    if several {
                        "Remove its worktrees from list"
                    } else {
                        "Remove from list"
                    },
                    p.rose,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.remove(remove.clone(), cx))),
            )
            .child(
                div()
                    .px(px(16.))
                    .pt(px(2.))
                    .pb(px(4.))
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(if several {
                        "Removing never touches the folders."
                    } else {
                        "Removing never touches the folder."
                    }),
            );
        popup(card.into_any_element(), cx)
    }
}

/// A popup to the right of its rail button.
fn popup(card: AnyElement, cx: &App) -> AnyElement {
    let m = &cx.tokens().metrics;
    deferred(
        div()
            .absolute()
            .left(beside(m.rail_button, m))
            .top(px(-6.))
            .child(card),
    )
    .with_priority(3)
    .into_any_element()
}

fn render_rename(renaming: &Renaming, cx: &mut Context<Rail>) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let card = popup_card("workspace-rename", cx)
        .test_support()
        .w(px(260.))
        .p(px(12.))
        .gap(px(8.))
        .text_size(m.text_sm)
        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.finish_rename(false, cx)))
        .child(
            div()
                .text_size(m.text_label)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_subtle.hsla())
                .child("RENAME WORKSPACE"),
        )
        .child(
            div()
                .px(px(10.))
                .py(px(6.))
                .rounded(m.radius_control)
                .bg(p.panel_raised.hsla())
                .border_1()
                .border_color(p.blue.alpha(0.6))
                .child(renaming.input.clone()),
        );
    popup(card.into_any_element(), cx)
}

/// The colour and icon picker (#1150): the tab groups' colours with
/// *default*, and the icon grid with *none* (the initials) first. A pick
/// shows at once and the picker stays open; a click outside closes it. It
/// floats beside the button and keeps inside the window.
fn render_styling(styling: &Styling, project: &RailProject, cx: &mut Context<Rail>) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let label = |text: &'static str| {
        div()
            .text_size(m.text_label)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text_subtle.hsla())
            .child(text)
    };
    let ring = |on: bool| {
        if on {
            p.text.hsla()
        } else {
            hsla(0., 0., 0., 0.)
        }
    };
    let current = ClusterColor::ALL
        .into_iter()
        .find(|c| styling.color.as_deref() == Some(c.name()));
    let swatch = |id: coqo_ui::gpui::ElementId, fill: Option<Rgb>, on: bool| {
        div()
            .id(id)
            .test_support()
            .size(px(22.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_2()
            .border_color(ring(on))
            .cursor_pointer()
            .child(match fill {
                Some(fill) => div().size(px(14.)).rounded_full().bg(fill.hsla()),
                // The default: the plain button's grey, outlined.
                None => div()
                    .size(px(14.))
                    .rounded_full()
                    .bg(p.surface_selected.hsla())
                    .border_1()
                    .border_color(p.border_strong.hsla()),
            })
    };
    let colors = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            swatch(
                "workspace-look-color-default".into(),
                None,
                current.is_none(),
            )
            .tooltip(|_, cx| tooltip("Default", cx))
            .on_click(cx.listener(|this, _, _, cx| this.set_look(Some(None), None, cx))),
        )
        .children(
            ClusterColor::ALL
                .into_iter()
                .enumerate()
                .map(|(ix, color)| {
                    swatch(
                        ("workspace-look-color", ix).into(),
                        Some(p.cluster(color)),
                        current == Some(color),
                    )
                    .tooltip(move |_, cx| tooltip(color.label(), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_look(Some(Some(color.name().to_owned())), None, cx)
                    }))
                }),
        );
    let glyph = RailGlyph::of(&project.name, styling.icon.as_deref());
    let tile = |id: coqo_ui::gpui::ElementId, on: bool| {
        div()
            .id(id)
            .test_support()
            .size(px(28.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .cursor_pointer()
            .text_color(p.text_muted.hsla())
            .when(on, |d| {
                d.bg(p.surface_selected.hsla())
                    .border_1()
                    .border_color(p.border_strong.hsla())
                    .text_color(p.text.hsla())
            })
            .hover(|s| s.bg(p.surface_selected.hsla()).text_color(p.text.hsla()))
    };
    let none = matches!(glyph, RailGlyph::Initials(_));
    let icons = div()
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .child(
            tile("workspace-look-icon-none".into(), none)
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .child(initials(&project.name))
                .tooltip(|_, cx| tooltip("Initials", cx))
                .on_click(cx.listener(|this, _, _, cx| this.pick_icon(None, cx))),
        )
        .children(Icon::PROJECT.into_iter().enumerate().map(|(ix, choice)| {
            let on = glyph == RailGlyph::Icon(choice);
            let color = if on { p.text } else { p.text_muted };
            tile(("workspace-look-icon", ix).into(), on)
                .child(icon(choice, px(16.), color.hsla()))
                .tooltip(move |_, cx| tooltip(choice.name(), cx))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_icon(Some(choice), cx)))
        }));
    // 8 tiles a row: 8 × 28 + 7 × 4, and the card's padding.
    let card = popup_card("workspace-look", cx)
        .test_support()
        .w(px(8. * 28. + 7. * 4. + 2. * 12. + 2.))
        .p(px(12.))
        .gap(px(8.))
        .text_size(m.text_sm)
        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_styling(cx)))
        .child(label("COLOUR"))
        .child(colors)
        .child(label("ICON"))
        .child(icons);
    let m = &cx.tokens().metrics;
    // From the button's top-left corner, as the menu, but kept inside the
    // window: the card is taller than a button low on the rail has room for.
    deferred(
        div().absolute().top_0().left_0().child(
            anchored()
                .offset(point(beside(m.rail_button, m), px(-6.)))
                .snap_to_window_with_margin(px(8.))
                .child(card),
        ),
    )
    .with_priority(3)
    .into_any_element()
}

/// The fill, hairline and shadow of a workspace button (boards 1 and 6):
/// sage-tinted when it is the window's workspace, raised grey otherwise.
fn workspace_surface(
    button: Stateful<coqo_ui::gpui::Div>,
    selected: bool,
    p: &coqo_ui::Palette,
    light: bool,
) -> Stateful<coqo_ui::gpui::Div> {
    project_surface(button, selected, None, p, light)
}

/// What a project button's initials or icon are drawn in: the accent of
/// a coloured button that isn't lit, so it reads as the project's colour
/// even faintly filled.
fn glyph_color(selected: bool, accent: Option<Rgb>, p: &coqo_ui::Palette) -> Rgb {
    match (selected, accent) {
        (true, _) => p.text,
        (false, Some(accent)) => p.text.mix(accent, 0.7),
        (false, None) => p.text_muted,
    }
}

/// [`workspace_surface`] in a project's colour (#1150), `None` for the
/// default. Lit, it is filled with the accent and ringed in it; unlit,
/// only tinted, so the window's project still stands out.
fn project_surface(
    button: Stateful<coqo_ui::gpui::Div>,
    selected: bool,
    accent: Option<Rgb>,
    p: &coqo_ui::Palette,
    light: bool,
) -> Stateful<coqo_ui::gpui::Div> {
    let (highlight, drop) = match (light, selected) {
        (true, _) => (0.9, 0.12),
        (false, true) => (0.08, 0.4),
        (false, false) => (0.05, 0.35),
    };
    let shadows = vec![
        BoxShadow {
            color: hsla(0., 0., 1., highlight),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        BoxShadow {
            color: hsla(0., 0., 0., drop),
            offset: point(px(0.), px(if selected { 3. } else { 2. })),
            blur_radius: px(if selected { 8. } else { 6. }),
            spread_radius: px(0.),
            inset: false,
        },
    ];
    let text = glyph_color(selected, accent, p);
    let (top, bottom, border, hover) = match (selected, accent) {
        (true, None) => {
            // The same sage as the worktree strip's shown item.
            let (top, bottom, ring) = coqo_ui::widgets::lit_sage(p);
            (top, bottom, ring, p.surface_selected)
        }
        (false, None) => (
            p.surface_selected,
            p.surface,
            p.border.mix(p.border_strong, 0.5),
            p.surface_selected.mix(p.border_strong, 0.4),
        ),
        (true, Some(a)) => (
            p.ground.mix(a, 0.42),
            p.ground.mix(a, 0.32),
            p.ground.mix(a, 0.85),
            p.surface_selected,
        ),
        (false, Some(a)) => (
            p.surface_selected.mix(a, 0.16),
            p.surface.mix(a, 0.1),
            p.border.mix(a, 0.4),
            p.surface_selected.mix(a, 0.26),
        ),
    };
    button
        .bg(linear_gradient(
            180.,
            linear_color_stop(top.hsla(), 0.),
            linear_color_stop(bottom.hsla(), 1.),
        ))
        .border_1()
        .border_color(border.hsla())
        .text_color(text.hsla())
        .shadow(shadows)
        .when(!selected, |b| {
            b.hover(|s| s.bg(hover.hsla()).text_color(p.text.hsla()))
        })
}

fn render_badge(
    ix: usize,
    badge: Badge,
    ringed: bool,
    p: &coqo_ui::Palette,
    light: bool,
    cx: &App,
) -> AnyElement {
    let (id, label, color) = match badge {
        Badge::Waiting(n) => (
            "workspace-badge-waiting",
            if n > 9 {
                "9+".to_owned()
            } else {
                n.to_string()
            },
            p.sand,
        ),
        Badge::Error => ("workspace-badge-error", "!".to_owned(), p.rose),
    };
    // Dark text on the light accent in the dark appearance, and the other
    // way round.
    let text = if light { p.panel_raised } else { p.ground };
    corner_badge(label, color, cx)
        .id((id, ix))
        .test_support()
        .text_color(text.hsla())
        .when(ringed, |b| {
            // A ring outside the badge, so its size stays put.
            b.shadow(vec![BoxShadow {
                color: p.ground.hsla(),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(2.),
                inset: false,
            }])
        })
        .into_any_element()
}

fn render_dot(ix: usize, dot: Dot, p: &coqo_ui::Palette) -> AnyElement {
    let (id, color) = match dot {
        Dot::Working => ("workspace-dot-working", p.blue),
        Dot::Done => ("workspace-dot-done", p.sage),
    };
    let el = div()
        .id((id, ix))
        .test_support()
        .absolute()
        .bottom(px(-3.))
        .right(px(-3.))
        .size(px(10.))
        .rounded_full()
        .bg(color.hsla())
        .border_2()
        .border_color(p.ground.hsla());
    match dot {
        Dot::Working => el
            .with_animation(
                ("workspace-dot-pulse", ix),
                Animation::new(std::time::Duration::from_millis(1600))
                    .repeat()
                    .with_easing(pulsating_between(0.45, 1.)),
                |dot, delta| dot.opacity(delta),
            )
            .into_any_element(),
        Dot::Done => el.into_any_element(),
    }
}

/// A project-sized tile (Home, **+**).
fn rail_tile(id: &'static str, cx: &App) -> Stateful<coqo_ui::gpui::Div> {
    let m = &cx.tokens().metrics;
    div()
        .id(id)
        .size(m.rail_button)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(m.radius_rail)
}

/// An icon button of the rail's core items: smaller than a project's tile.
fn rail_button(id: &'static str, _cx: &App) -> Stateful<coqo_ui::gpui::Div> {
    div()
        .id(id)
        .size(RAIL_ICON)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(9.))
}

/// How far a popup beside a rail slot of width `slot` sits from the slot's
/// left edge: past the slot, the rail's margin round it and a gap.
fn beside(slot: Pixels, m: &coqo_ui::theme::Metrics) -> Pixels {
    slot + (m.rail_width - slot) / 2. + m.gap
}

/// Sessions a rail tooltip lists at most.
const TOOLTIP_SESSIONS: usize = 5;

/// A busy session in a rail tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooltipSession {
    pub state: AgentState,
    pub title: SharedString,
    /// The agent's status line, or why it waits.
    pub line: Option<SharedString>,
}

impl TooltipSession {
    /// The first [`TOOLTIP_SESSIONS`] of `sessions`, as
    /// [`crate::activity::busy_in_any`] orders them.
    pub fn list<'a>(sessions: impl IntoIterator<Item = &'a SessionInfo>) -> Vec<Self> {
        sessions
            .into_iter()
            .take(TOOLTIP_SESSIONS)
            .map(|s| Self {
                state: s.state,
                title: s
                    .title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "New chat".into())
                    .into(),
                line: status_line(s).map(Into::into),
            })
            .collect()
    }
}

/// A rail button's tooltip: the workspace's name and its key, and what its
/// busy agents are doing.
pub(crate) struct RailTooltip {
    pub(crate) name: SharedString,
    pub(crate) key: Option<SharedString>,
    pub(crate) sessions: Vec<TooltipSession>,
}

impl Render for RailTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(self.name.clone())
            .children(self.key.clone().map(|key| kbd(key, cx)));
        let rows = self.sessions.iter().enumerate().map(|(ix, s)| {
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .pt(px(5.))
                        .child(agent_dot(s.state, ("rail-tooltip-dot", ix), cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(s.title.clone()))
                        .children(s.line.clone().map(|line| {
                            div()
                                .truncate()
                                .text_size(m.text_label)
                                .text_color(p.text_muted.hsla())
                                .child(line)
                        })),
                )
        });
        popover(cx)
            .flex_col()
            .gap(px(6.))
            .max_w(px(300.))
            .px(px(10.))
            .py(px(6.))
            .text_size(m.text_sm)
            .text_color(p.text.hsla())
            .font_family(m.font_ui.clone())
            .child(header)
            .children(rows)
    }
}

#[cfg(test)]
mod tests;

/// Renders the shell with four projects (one with four worktrees, one a
/// subagent's that the main worktree's chat works in)
/// offscreen to PNGs, for visual review against boards 1 and 6: the rail,
/// its menu, and the sidebar's worktree switcher open. Needs a GPU:
/// `cargo test -p coqo -- --ignored rail_screenshots`. Writes to
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[cfg(test)]
mod screenshots {
    use std::rc::Rc;

    use coqo_protocol::methods::{
        agents::{AgentState, SessionId, SessionInfo, WorktreeActivity},
        git::{Head, RepoInfo, StatusResult, Worktree, WorktreesResult},
        workspace::{ProjectInfo, RootId, WorkspaceId, WorkspaceInfo, WorkspaceRoot},
    };
    use coqo_ui::{
        Appearance,
        dock::store::MemoryLayoutStore,
        gpui::{AppContext as _, point, px, size},
        test::render_offscreen,
    };

    use crate::{
        activity::AgentActivity,
        git::model::{GitModel, RootGit},
        shell::{DEFAULT_WORKSPACE, Shell},
        workspace::{self, KnownWorkspaces},
    };

    const MAIN: &str = "/home/you/code/checkout-service";

    /// The worktrees the strip's screenshots add to checkout-service's three.
    const STRIP_BRANCHES: [&str; 3] = [
        "chore/bump-http-client",
        "feature/loyalty-points-for-returning-customers",
        "spike/new-checkout-flow",
    ];

    fn workspace(ix: i64, name: &str) -> WorkspaceInfo {
        WorkspaceInfo {
            id: WorkspaceId(format!("ws-{ix}")),
            name: name.into(),
            roots: vec![WorkspaceRoot {
                id: RootId(0),
                path: format!("/home/you/code/{name}"),
                name: name.into(),
            }],
            created_at: ix,
            last_opened_at: ix,
            open: true,
            project: Some(ProjectInfo::from_common_dir(&format!(
                "/home/you/code/{name}/.git"
            ))),
            rail_position: None,
            home: false,
            color: None,
            icon: None,
        }
    }

    /// A linked worktree of checkout-service.
    fn worktree(ix: i64, branch: &str) -> WorkspaceInfo {
        let folder = branch.replace('/', "-");
        let mut info = workspace(ix, &folder);
        info.roots[0].path = format!("{MAIN}-worktrees/{folder}");
        info.project = Some(ProjectInfo::from_common_dir(&format!("{MAIN}/.git")));
        info.last_opened_at = 100 + ix;
        info
    }

    fn row(path: &str, branch: &str, main: bool, changes: u32) -> Worktree {
        Worktree {
            path: path.into(),
            branch: Some(branch.into()),
            head: Some("4f1c2ab".into()),
            main,
            locked: false,
            lock_reason: None,
            lock_pid_alive: false,
            prunable: false,
            changes: Some(changes),
        }
    }

    fn session(ix: i64, state: AgentState) -> SessionInfo {
        SessionInfo {
            id: SessionId(format!("s-{ix}")),
            provider: "claude-code".into(),
            workspace: Some(format!("ws-{ix}")),
            cwd: "/".into(),
            title: None,
            state,
            state_reason: None,
            state_since: None,
            status: None,
            tool_use: Vec::new(),
            worktrees: Vec::new(),
            editor_tools: None,
            editor_tools_reason: None,
            terminal: None,
            skeleton_mode: None,
            walkthrough_mode: None,
            mode: None,
            closed: false,
            created_at: 0,
            updated_at: 0,
            parent: None,
        }
    }

    #[test]
    #[ignore = "needs a GPU; run manually"]
    fn rail_screenshots() {
        let dir = std::env::var_os("COQO_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        for (suffix, menu, switcher) in [
            ("", false, false),
            ("-menu", true, false),
            ("-worktrees", false, true),
            ("-worktrees-locked", false, true),
            ("-home", false, false),
            // Colours and icons (#1150), with the picker open.
            ("-look", false, false),
            // Twenty projects in a window 600 px high (#1163): the list
            // scrolls, with a chevron on each cut edge for a project out of
            // view that failed or waits.
            ("-many", false, false),
            // The worktree strip (#1230) with six worktrees, and in a
            // 900 x 600 window, where its items shrink and scroll.
            ("-strip", false, false),
            ("-strip-small", false, false),
        ] {
            for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
                let view = if suffix == "-many" {
                    size(1100., 600.)
                } else if suffix == "-strip-small" {
                    size(900., 600.)
                } else {
                    size(1440., 900.)
                };
                let image = render_offscreen(appearance, view, |window, cx| {
                    workspace::init(None, cx);
                    super::super::init(cx);
                    let list = vec![
                        workspace(1, "checkout-service"),
                        workspace(2, "web-storefront"),
                        workspace(3, "payments-gateway"),
                        workspace(4, "inventory-api"),
                        worktree(5, "feature/volume-discount"),
                        worktree(6, "fix-flaky-it"),
                    ];
                    // Home: its own button, and the window shows it.
                    let home = WorkspaceInfo {
                        project: None,
                        home: true,
                        ..workspace(9, "Home")
                    };
                    let mut list = list;
                    if suffix == "-many" {
                        list = (0..20)
                            .map(|n| workspace(100 + n, &format!("project-{:02}", n + 1)))
                            .collect();
                    }
                    let strip = suffix.starts_with("-strip");
                    if strip {
                        list.extend(STRIP_BRANCHES.iter().enumerate().map(|(ix, b)| {
                            let mut w = worktree(10 + ix as i64, b);
                            w.created_at = 10 + ix as i64;
                            w
                        }));
                    }
                    if suffix == "-look" {
                        // checkout-service (lit), web-storefront and
                        // payments-gateway coloured; two icons.
                        list[0].color = Some("lavender".into());
                        list[0].icon = Some("rocket".into());
                        list[1].color = Some("sand".into());
                        list[1].icon = Some("coffee".into());
                        list[2].color = Some("green".into());
                    }
                    list.push(home.clone());
                    let known = KnownWorkspaces::global(cx).unwrap();
                    known.update(cx, |k, cx| k.set_for_tests(list.clone(), cx));
                    let activity = AgentActivity::global(cx).unwrap();
                    let many = suffix == "-many";
                    activity.update(cx, |a, cx| {
                        a.set_for_tests(
                            if many {
                                // 1 and 2 are above the cut, 18 and 19 below.
                                vec![
                                    session(101, AgentState::Error),
                                    session(106, AgentState::Working),
                                    session(108, AgentState::NeedsInput),
                                    session(109, AgentState::Done),
                                    session(118, AgentState::NeedsInput),
                                ]
                            } else {
                                vec![
                                    session(1, AgentState::NeedsInput),
                                    session(2, AgentState::Working),
                                    session(3, AgentState::Done),
                                    session(4, AgentState::Error),
                                    session(5, AgentState::Working),
                                    session(6, AgentState::NeedsInput),
                                    // Two of the strip's extra worktrees.
                                    session(11, AgentState::Done),
                                    session(12, AgentState::Error),
                                    SessionInfo {
                                        workspace: Some(home.id.0.clone()),
                                        title: Some("Split the parser".into()),
                                        ..session(9, AgentState::Working)
                                    },
                                    // The main worktree's chat, its subagent
                                    // working in `.claude/worktrees` (#359).
                                    SessionInfo {
                                        id: SessionId("s-7".into()),
                                        title: Some("Split pricing".into()),
                                        provider:
                                            coqo_protocol::methods::agents::CLAUDE_PROVIDER_ID
                                                .into(),
                                        worktrees: vec![WorktreeActivity {
                                            path: format!("{MAIN}/.claude/worktrees/agent-a1b2"),
                                            since: 1,
                                        }],
                                        ..session(1, AgentState::Working)
                                    },
                                ]
                            },
                            cx,
                        )
                    });
                    let store = Rc::new(MemoryLayoutStore::default());
                    cx.new(|cx| {
                        let shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                        let current = if suffix == "-home" {
                            home.clone()
                        } else if suffix == "-many" {
                            list[8].clone()
                        } else {
                            list[4].clone()
                        };
                        shell
                            .workspaces()
                            .update(cx, |w, cx| w.set_current_for_tests(current.clone(), cx));
                        let status = StatusResult {
                            repo: RepoInfo {
                                workdir: current.roots[0].path.clone(),
                                prefix: String::new(),
                            },
                            head: Head {
                                branch: Some("feature/volume-discount".into()),
                                ..Head::default()
                            },
                            entries: Vec::new(),
                        };
                        let mut root = RootGit::new(RootId(0));
                        root.status = Some(status);
                        GitModel::for_window(window, cx)
                            .update(cx, |m, cx| m.set_for_tests(current.clone(), vec![root], cx));
                        let mut rows = WorktreesResult {
                            worktrees: vec![
                                row(MAIN, "main", true, 0),
                                row(&current.roots[0].path, "feature/volume-discount", false, 3),
                                row(&list[5].roots[0].path, "fix-flaky-it", false, 1),
                                // Made by Claude Code for a subagent: no
                                // workspace, its work the main chat's.
                                Worktree {
                                    branch: None,
                                    locked: true,
                                    lock_reason: Some(
                                        "claude agent agent-a1b2 (pid 6034 start 26842)".into(),
                                    ),
                                    lock_pid_alive: true,
                                    ..row(
                                        &format!("{MAIN}/.claude/worktrees/agent-a1b2"),
                                        "",
                                        false,
                                        0,
                                    )
                                },
                            ],
                            worktrees_dir: format!("{MAIN}-worktrees"),
                        };
                        if strip {
                            rows.worktrees.extend(STRIP_BRANCHES.iter().map(|b| {
                                let path = format!("{MAIN}-worktrees/{}", b.replace('/', "-"));
                                row(&path, b, false, 0)
                            }));
                        }
                        shell.switcher().update(cx, |s, cx| {
                            s.set_for_tests(rows, switcher, cx);
                            if suffix == "-worktrees-locked" {
                                // The trash of the locked row, asked.
                                s.ask_remove_for_tests(3, cx);
                            }
                        });
                        if menu {
                            shell
                                .rail()
                                .update(cx, |rail, cx| rail.open_menu(list[1].id.clone(), cx));
                        }
                        if suffix == "-many" {
                            shell.rail().update(cx, |rail, cx| {
                                let at = rail.projects.offset();
                                rail.projects.set_offset(point(at.x, px(-130.)));
                                cx.notify();
                            });
                        }
                        if suffix == "-look" {
                            shell.rail().update(cx, |rail, cx| {
                                let project = rail.list(cx).remove(1);
                                rail.start_styling(&project, cx);
                            });
                        }
                        shell
                    })
                })
                .expect("offscreen render");
                let path = dir.join(format!("coqo-rail{suffix}-{name}.png"));
                image.save(&path).expect("save png");
                println!("wrote {}", path.display());
            }
        }
    }
}
