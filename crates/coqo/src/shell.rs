// SPDX-License-Identifier: Apache-2.0

//! The workbench window (design board 1): top bar, workspace rail, sidebar
//! panel, the main tab area ([`Dock`]) and the status bar.
//!
//! The chrome is filled through registries in `coqo_ui::slots`: top bar and
//! status bar items ([`Slots`]) and sidebar panes ([`SidebarPanes`]). The
//! built-in items registered by [`init`] are honest placeholders until the
//! daemon, git and language mods exist. Features add the actions every
//! window handles through [`window_actions`] from their own `init`.
//!
//! Each window has its own [`Workspaces`] (the workspace it shows) and dock.
//! The layout (sidebar width and pane, splits and tabs) is saved through a
//! [`LayoutStore`] per workspace, keyed by the workspace id (the app's store
//! keeps it in the daemon, #140), and restored when the window opens or
//! switches to that workspace. While no workspace is open, the layout is
//! saved under the window's local key (`"default"`); the first workspace
//! opened that has no layout of its own adopts it.
//!
//! A window keeps the docks of the last workspaces it left (#1355): switching
//! back to a worktree shows the same dock, its tabs loaded as they were, so
//! the switch draws them in its first frame. Building them again from the
//! saved layout drew every file tab loading for a frame or more (the tabs
//! flickered). A kept dock is shown only while it still holds what the
//! workspace's saved layout says; one another window changed since is built
//! again from that layout.
//!
//! **Pull requests** (#1231, ADR 0063) is a place of the window, not a
//! workspace: it takes over the strip as Home does, and the PR inbox and
//! the PR views live in a second dock ([`Shell::place_dock`]) whose layout
//! is the user's ([`PULL_REQUESTS_KEY`]). While the window shows it
//! ([`Workspaces::shows_pull_requests`]) that dock fills the row and the
//! sidebar is not drawn; the workspace stays current, its dock kept as it
//! was. A tab the user shows in the workspace's dock (a chat, a file, a
//! walkthrough) shows the workspace again, so nothing of a worktree opens
//! inside the place; one shown in the background (an agent's reveal) waits
//! there. An inbox or PR tab never opens in a workspace's dock: ones an old
//! layout holds move into the place. The place's layout says whether it
//! was shown, and a window that starts shows it again if so.

use std::{
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    alerts::Alert,
    editor::Range,
    workspace::{RootId, WorkspaceId},
};

use coqo_ui::{
    ActiveTokens as _,
    collapse::Collapse,
    dock::{
        AnyTab, Dock, DockEvent, PaneTree, TabState,
        store::{LAYOUT_VERSION, LayoutStore, SidebarLayout, WorkbenchLayout},
    },
    gpui::{
        AnyElement, AnyView, AnyWindowHandle, App, AppContext as _, Context, Div, DragMoveEvent,
        ElementId, Entity, FocusHandle, Focusable as _, FontWeight, Global,
        InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
        deferred, div, px,
    },
    resize::{Axis, edge},
    slots::{PaneBuilder, SidebarPanes, Slot, Slots},
    widgets::{
        ButtonSize, FluentBuilder as _, Icon, TestSupportExt as _, icon, icon_button_sized, panel,
        primary_text, tab_frame, tooltip,
    },
};

use crate::{
    activity,
    agents::{self, AgentTarget, away::Presence},
    alerts::{self, AlertCenter, Clicked, Raised},
    chat,
    commands::{
        self,
        palette::{Palette, PaletteEvent, PaletteScope},
    },
    daemon::{self, Daemon, DaemonEvent},
    files::{
        self,
        context::{ContextPublisher, PublishContext, RevealHub, RevealRequest},
        editor::{self as file_editor, FileEditor},
    },
    git,
    inbox::{self, Inbox},
    layout::{DaemonLayoutStore, LAYOUT_KEY, PULL_REQUESTS_KEY},
    questions::{self, QuestionsEvent, navigate},
    welcome,
    workspace::{
        KnownWorkspaces, OpenFolder, SwitchToWorkspace, WindowPlace, Workspaces, WorkspacesEvent,
        prompt_open_folder_in,
    },
    worktrees::{self, WorktreeSwitcher},
};

mod pane_strip;
pub mod questions_badge;
pub mod rail;
mod routing;
pub mod window_actions;

use rail::{Rail, RailEvent};

/// The key a window's layout is saved under while no workspace is open.
pub const DEFAULT_WORKSPACE: &str = "default";

const SAVE_DELAY: Duration = Duration::from_millis(300);
const SIDEBAR_MIN: Pixels = px(180.);
const SIDEBAR_MAX: Pixels = px(520.);
/// The Chats section's shortest dragged height, and what the pane above it
/// keeps (the tab strip not counted).
const CHATS_MIN: Pixels = px(60.);
const PANE_MIN: Pixels = px(160.);
/// The width of the Chats section's resize handle, and the room under it.
const CHATS_GRIP: Pixels = px(6.);
const CHATS_PAD_BOTTOM: Pixels = px(14.);

/// A stored Chats height, within what a drag allows.
fn chats_height(stored: f32) -> Pixels {
    px(stored.max(CHATS_MIN.as_f32()))
}
/// How wide the default sidebar grows to fit its tabs: the editor beside it
/// keeps its room (the in-code cards need it, #587). A drag goes further.
const SIDEBAR_AUTO_MAX: Pixels = px(340.);
/// The gap between the sidebar's pane tabs.
const SIDEBAR_TAB_GAP: f32 = 2.;
/// The sidebar tabs' side padding.
const SIDEBAR_TAB_PAD: f32 = 8.;
/// The size of a sidebar tab's icon.
const SIDEBAR_TAB_ICON: f32 = 14.;
/// Below this window width the sidebar folds on its own (#769).
pub const SIDEBAR_FOLD_BELOW: Pixels = px(1100.);
/// The close button's width and the gap before it, in the tab strip.
const SIDEBAR_CLOSE_BUTTON: f32 = 30.;
/// The width the "More" button of the pane strip needs.
const SIDEBAR_MORE_BUTTON: f32 = 66.;

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    workbench,
    [
        /// Fold or unfold the sidebar.
        ToggleSidebar,
    ]
);

/// What [`init`] sets up: each module's commands, keys, tab kinds, panes,
/// slots and app-wide stores.
///
/// **The order does not matter**, and `tests::modules_set_up_the_same_in_any_order`
/// keeps it so: run backwards, they register the same commands, the same
/// winning key for every key and context, and the same slots and panes in
/// the same places. A module that needs another's store at init makes it
/// itself (`chat` makes the activity), and the registries sort by an order
/// each item gives, not by who came first.
///
/// **What must come first is outside the list**: `coqo_ui::init`, then
/// [`daemon::init`] and [`crate::workspace::init`], because the stores made
/// here follow the daemon and the workspaces they find at creation, and
/// would never follow ones made later. [`init`] and those two check it.
const MODULES: &[Module] = &[
    ("commands", crate::commands::init),
    ("workbench", register_workbench_commands),
    ("welcome", welcome::register),
    ("slots", register_builtin_slots),
    ("daemon-status", daemon::register_status_slot),
    ("intellisense", crate::intellisense::init),
    ("problems", crate::problems::init),
    ("files", files::init),
    ("chat", chat::init),
    ("questions", questions::init),
    ("activity", |cx| {
        activity::init(cx);
    }),
    ("git", crate::git::init),
    ("worktrees", worktrees::init),
    // Run configurations (ADR 0066): the Run tab, the runs, the commands.
    ("run", crate::run::init),
    ("search", crate::search::init),
    ("codenav", crate::codenav::init),
    ("alerts", |cx| {
        alerts::init(cx);
    }),
    ("inbox", crate::inbox::init),
    ("pr-view", crate::pr_view::init),
    ("update", crate::update::init),
    ("diff", crate::diff::init),
    ("walkthrough", crate::walkthrough::init),
    ("skeleton", crate::skeleton::init),
    ("threads", crate::threads::init),
    ("agents", agents::init),
    ("settings", crate::settings::page::init),
    ("mods", crate::mods::init),
    // The terminal's own init needs a backend, which tests leave out.
    ("terminal", |cx| {
        window_actions::register(cx, "terminal", crate::terminal::window_actions)
    }),
];

/// A module of [`MODULES`]: its name, and what sets it up.
type Module = (&'static str, fn(&mut App));

/// [`init`] ran: the daemon and the workspaces are too late now.
struct Initialized;

impl Global for Initialized {}

/// Whether [`init`] ran. [`daemon::init`] and [`crate::workspace::init`]
/// must come before it.
pub fn is_initialized(cx: &App) -> bool {
    cx.has_global::<Initialized>()
}

/// Register the built-in tab kinds, chrome items and sidebar panes
/// ([`MODULES`]). Call once after `coqo_ui::init`, and after
/// [`daemon::init`] and [`crate::workspace::init`] where there are a daemon
/// and workspaces.
pub fn init(cx: &mut App) {
    assert!(
        cx.has_global::<Slots>(),
        "shell::init needs coqo_ui::init first"
    );
    for (_, init) in MODULES {
        init(cx);
    }
    cx.set_global(Initialized);
}

fn register_workbench_commands(cx: &mut App) {
    crate::commands::register(
        cx,
        [crate::commands::Command::new(
            "workbench.toggle_sidebar",
            "Toggle sidebar",
            "Workbench",
            ToggleSidebar,
        )],
    );
}

/// The drag payload of the sidebar's resize edge.
#[derive(Clone, Copy, Debug)]
struct DraggedSidebarEdge;

/// The drag payload of the edge above the sidebar's Chats section.
#[derive(Clone, Copy, Debug)]
struct DraggedChatsEdge;

/// The Pull requests place's dock, while the window shows it (ADR 0063).
struct Place {
    dock: Entity<Dock>,
    _events: Subscription,
}

/// The tab kinds that live in the Pull requests place, never in a
/// workspace's dock.
fn in_place(kind: &str) -> bool {
    kind == inbox::KIND || kind == crate::pr_view::KIND
}

/// The window's controls (the Commands button, the top bar's slot items)
/// in the header of the Agents and Settings places, as the dock's
/// top-right strip has them. A view of its own: they read the shell, which
/// is not readable while it draws.
struct PlaceCorner {
    _subscriptions: [Subscription; 2],
}

impl PlaceCorner {
    fn new(shell: &Entity<Shell>, cx: &mut Context<Self>) -> Self {
        Self {
            _subscriptions: [
                cx.observe(shell, |_, _, cx| cx.notify()),
                cx.observe_global::<Slots>(|_, cx| cx.notify()),
            ],
        }
    }
}

impl Render for PlaceCorner {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        corner_items(None, window, cx)
    }
}

/// The tab kinds of views that are places of their own now (#1358): the
/// agents overview and Settings. A layout saved before holds them as tabs.
fn was_place_tab(kind: &str) -> bool {
    kind == agents::KIND || kind == crate::settings::page::KIND
}

/// Take the inbox and PR view tabs out of a workspace's saved layout (saved
/// there before #1231), to move them into the place. The agents overview's
/// and Settings' tabs (saved before #1358) are dropped: they are places of
/// their own now, with nothing to keep.
fn take_place_tabs(layout: &mut WorkbenchLayout) -> Vec<TabState> {
    let mut tree = PaneTree::from_root(layout.dock.clone());
    if tree.tabs().iter().any(|t| was_place_tab(&t.kind)) {
        tree.retain_tabs(|t| !was_place_tab(&t.kind));
        layout.dock = tree.root().clone();
    }
    let moved: Vec<TabState> = tree
        .tabs()
        .into_iter()
        .filter(|t| in_place(&t.kind))
        .cloned()
        .collect();
    if !moved.is_empty() {
        tree.retain_tabs(|t| !in_place(&t.kind));
        layout.dock = tree.root().clone();
    }
    moved
}

/// The root view of a workbench window.
pub struct Shell {
    /// The workspace's dock: where chats, files and every tab but the
    /// inbox and the PR views open.
    dock: Entity<Dock>,
    /// The Pull requests place, while the window shows it.
    place: Option<Place>,
    /// The docks of workspaces the window showed before, by layout key,
    /// the one it left last at the end (#1355). Switching back shows the
    /// same dock, its tabs as they were, instead of building them again.
    kept_docks: Vec<(SharedString, Entity<Dock>)>,
    /// The agents overview, once the window showed its Agents place
    /// (#1358). Kept while the window shows something else.
    agents_view: Option<Entity<agents::view::AgentsView>>,
    /// The Settings page, once the window showed its Settings place.
    settings_view: Option<Entity<crate::settings::page::SettingsPage>>,
    /// The place [`Shell::sync_place`] last followed.
    synced_place: Option<WindowPlace>,
    /// The window's controls in the Agents and Settings places' header.
    place_corner: Entity<PlaceCorner>,
    /// Code navigation: history, picker and notices (#451).
    navigator: Entity<crate::codenav::Navigator>,
    store: Rc<dyn LayoutStore>,
    workspaces: Entity<Workspaces>,
    rail: Entity<Rail>,
    /// The worktree switcher at the top of the sidebar (ADR 0028).
    switcher: Entity<WorktreeSwitcher>,
    /// The Run button in the top bar, next to the bolt (ADR 0066).
    run_button: Entity<crate::run::RunButton>,
    /// The key the layout is saved under: the workspace id, or `local_key`.
    layout_key: SharedString,
    /// The key while no workspace is open.
    local_key: SharedString,
    sidebar_width: Pixels,
    /// The Chats section's height, once the user dragged it (else its rows').
    chats_height: Option<Pixels>,
    sidebar_pane: Option<SharedString>,
    /// Whether the sidebar's "More" list of panes is open (#1012).
    more_panes_open: bool,
    /// The `⋯` menu of the controls folded off a narrow tab strip is open.
    corner_more_open: bool,
    /// Whether the sidebar is folded, by choice or by the window's width.
    sidebar_fold: Collapse,
    /// Built pane views, with the builder that made them: a pane registered
    /// again gets a fresh view.
    pane_views: HashMap<SharedString, (PaneBuilder, AnyView)>,
    pending_save: Option<Task<()>>,
    /// This window.
    window: AnyWindowHandle,
    /// Publishes the window's editor context for agents (`editor/context`).
    context: ContextPublisher,
    /// The command palette, while open.
    palette: Option<(Entity<Palette>, Subscription)>,
    /// When the palette last closed: the click on the top bar's search that
    /// closed it by landing outside it must not open it again.
    palette_closed_at: Option<Instant>,
    /// The alert shown as a toast, if any.
    toast: Option<Alert>,
    _toast_timer: Option<Task<()>>,
    /// An alert to open once the window shows its workspace.
    pending_alert: Option<Alert>,
    /// An agents overview step to take once the window shows its workspace.
    pending_agent: Option<(WorkspaceId, AgentTarget)>,
    /// A recent entry (Ctrl/Cmd+E) to open once the window shows its workspace.
    pending_recent: Option<(WorkspaceId, files::recent::RecentTarget)>,
    /// The current workspace's questions, for the popovers of questions an
    /// agent starts waiting for.
    _questions: Option<Subscription>,
    /// Whether a tab group shows the PR inbox (told to [`Inbox`]).
    inbox_shown: bool,
    _dock_events: Subscription,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell")
            .field("layout_key", &self.layout_key)
            .field("sidebar_width", &self.sidebar_width)
            .field("sidebar_pane", &self.sidebar_pane)
            .finish_non_exhaustive()
    }
}

impl Shell {
    /// Open a workbench window. It restores the layout saved under
    /// `local_key` until a workspace opens, then that workspace's.
    pub fn new(
        store: Rc<dyn LayoutStore>,
        local_key: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let local_key = local_key.into();
        // Before the dock: restored tabs look up the window's workspace.
        let workspaces = cx.new(|cx| Workspaces::new(window, cx));
        let mut saved = store.load(&local_key).unwrap_or_else(|err| {
            eprintln!("coqo: couldn't load the saved layout, using the default: {err}");
            None
        });
        let moved = saved.as_mut().map(take_place_tabs).unwrap_or_default();
        let dock = new_dock(saved.as_ref(), window, cx);
        let mut subscriptions = vec![
            cx.observe_global::<Slots>(|_, cx| cx.notify()),
            cx.observe_global::<SidebarPanes>(|_, cx| cx.notify()),
            cx.on_app_quit(|this, cx| {
                this.save_now(cx);
                this.store.flush()
            }),
            // A closed window saves its layout.
            cx.on_release(|this, cx| {
                this.save_to_store(cx);
                this.context.withdraw(cx);
                if let Some(inbox) = Inbox::global(cx) {
                    let window = this.window;
                    inbox.update(cx, |inbox, cx| inbox.set_shown(window, false, cx));
                }
            }),
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                this.context.set_focused(window.is_window_active());
                if !window.is_window_active() {
                    this.window_deactivated(window, cx);
                }
                if window.is_window_active()
                    && let Some(list) = crate::chat::list::ChatList::global(cx)
                {
                    list.update(cx, |l, cx| l.window_activated(window, cx));
                }
                ContextPublisher::schedule(this, cx);
            }),
            cx.observe_in(&workspaces, window, |this, _, window, cx| {
                this.drop_stale_pending(cx);
                this.sync_place(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&workspaces, window, |this, _, event, window, cx| {
                if *event == WorkspacesEvent::CurrentChanged {
                    this.workspace_changed(window, cx);
                    this.follow_questions(window, cx);
                    ContextPublisher::schedule(this, cx);
                    this.open_pending_alert(window, cx);
                    this.open_pending_agent(window, cx);
                    this.open_pending_recent(window, cx);
                    this.drop_stale_pending(cx);
                }
            }),
        ];
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.observe(&daemon, |_, _, cx| cx.notify()));
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| {
                if *event == DaemonEvent::Connected {
                    this.context.reconnected();
                    ContextPublisher::schedule(this, cx);
                }
            }));
        }
        if let Some(hub) = RevealHub::global(cx) {
            subscriptions.push(cx.subscribe_in(
                &hub,
                window,
                |this, _, request: &RevealRequest, window, cx| {
                    if request.window == this.window {
                        this.reveal(request, window, cx);
                    }
                },
            ));
        }
        if let Some(known) = KnownWorkspaces::global(cx) {
            subscriptions.push(cx.observe(&known, |_, _, cx| cx.notify()));
            // A forgotten workspace's kept dock goes with it.
            subscriptions.push(cx.subscribe(
                &known,
                |this, _, event: &coqo_protocol::methods::workspace::WorkspaceEvent, _| {
                    if let coqo_protocol::methods::workspace::WorkspaceEvent::Removed { id } = event
                    {
                        this.kept_docks.retain(|(key, _)| key.as_ref() != id.0);
                    }
                },
            ));
        }
        if let Some(activity) = activity::AgentActivity::global(cx) {
            // The status bar's agents item follows the live sessions.
            subscriptions.push(cx.observe(&activity, |_, _, cx| cx.notify()));
        }
        if let Some(events) = files::ops::FileEvents::global(cx) {
            // A file tab followed a rename (or lost its file): save the
            // layout with its new path and tell agents.
            subscriptions.push(
                cx.subscribe(&events, |this, _, _: &files::ops::FileEvent, cx| {
                    this.schedule_save(cx);
                    ContextPublisher::schedule(this, cx);
                }),
            );
        }
        if let Some(presence) = Presence::global(cx) {
            subscriptions.push(cx.observe(&presence, |_, _, cx| cx.notify()));
        }
        if let Some(center) = AlertCenter::global(cx) {
            subscriptions.push(cx.observe(&center, |_, _, cx| cx.notify()));
            subscriptions.push(cx.subscribe_in(
                &center,
                window,
                |this, _, Raised(alert), window, cx| this.maybe_toast(alert, window, cx),
            ));
            subscriptions.push(cx.subscribe_in(
                &center,
                window,
                |this, _, Clicked(alert), window, cx| {
                    // One window answers: the app's active one.
                    let active = Workspaces::global(cx).map(|w| w.entity_id());
                    if active == Some(this.workspaces.entity_id()) {
                        window.activate_window();
                        this.open_alert(alert.clone(), window, cx);
                    }
                },
            ));
        }
        let focus = dock.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let sidebar = saved.map(|l| l.sidebar);
        let rail = cx.new(|cx| Rail::new(workspaces.clone(), cx));
        let switcher = cx.new(|cx| WorktreeSwitcher::new(workspaces.clone(), window, cx));
        let run_button =
            cx.new(|cx| crate::run::RunButton::new(workspaces.clone(), dock.clone(), cx));
        subscriptions.push(cx.subscribe_in(
            &rail,
            window,
            |this, _, event: &RailEvent, window, cx| match event {
                RailEvent::OpenAlert(alert) => this.open_alert((**alert).clone(), window, cx),
                RailEvent::ShowAgents => {
                    commands::hint::clicked("agents.show", window, cx);
                    this.show_agents(window, cx)
                }
                RailEvent::ShowSettings => {
                    commands::hint::clicked("settings.open", window, cx);
                    this.show_settings(None, window, cx)
                }
                RailEvent::ShowInbox => this.show_inbox(window, cx),
                RailEvent::ToggleSidebar => this.toggle_sidebar(cx),
            },
        ));
        ShellWindows::add(window.window_handle(), cx.entity().downgrade(), &dock, cx);
        let navigator = crate::codenav::Navigator::attach(window, cx);
        let mut this = Self {
            navigator,
            _dock_events: dock_events(&dock, cx),
            window: window.window_handle(),
            context: ContextPublisher::new(window),
            dock,
            place: None,
            kept_docks: Vec::new(),
            agents_view: None,
            settings_view: None,
            synced_place: None,
            place_corner: {
                let shell = cx.entity();
                cx.new(|cx| PlaceCorner::new(&shell, cx))
            },
            store,
            workspaces,
            rail,
            switcher,
            run_button,
            layout_key: local_key.clone(),
            local_key,
            sidebar_width: sidebar.as_ref().map_or_else(
                || cx.tokens().metrics.sidebar_width,
                |s| px(s.width).clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            ),
            sidebar_fold: Collapse::with_choice(sidebar.as_ref().and_then(|s| s.collapsed)),
            chats_height: sidebar
                .as_ref()
                .and_then(|s| s.chats_height)
                .map(chats_height),
            sidebar_pane: sidebar.and_then(|s| s.pane).map(Into::into),
            more_panes_open: false,
            corner_more_open: false,
            pane_views: HashMap::new(),
            pending_save: None,
            palette: None,
            palette_closed_at: None,
            toast: None,
            _toast_timer: None,
            pending_alert: None,
            pending_agent: None,
            pending_recent: None,
            _questions: None,
            inbox_shown: false,
            _subscriptions: subscriptions,
        };
        this.follow_questions(window, cx);
        this.restore_place(window, cx);
        this.adopt_place_tabs(moved, window, cx);
        // The keyboard starts in the dock the window draws.
        let focus = this.shown_focus(cx);
        window.focus(&focus, cx);
        ContextPublisher::schedule(&mut this, cx);
        this
    }

    /// Follow the current workspace's questions: a question an agent starts
    /// waiting for opens its popover in a file tab on screen.
    fn follow_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.workspaces.read(cx).current().map(|w| w.id.clone());
        let store = current.and_then(|id| questions::questions_for(&id, cx));
        self._questions = store.map(|store| {
            cx.subscribe_in(&store, window, |this, _, event, window, cx| {
                if let QuestionsEvent::Waiting(id) = event {
                    navigate::show_waiting(&this.dock, &this.workspaces, *id, window, cx);
                }
            })
        });
    }

    /// Open the file of an agent's `editor/reveal` (or show its tab) and
    /// select the range. The agent asked, not the user: while the window
    /// shows Pull requests the file opens in the workspace's dock, where
    /// the user finds it on going back, and the place keeps the window and
    /// the keyboard (ADR 0063).
    fn reveal(&mut self, request: &RevealRequest, window: &mut Window, cx: &mut Context<Self>) {
        let event = &request.event;
        if self.workspaces.read(cx).current().map(|w| &w.id) != Some(&event.workspace) {
            return;
        }
        let hidden = self.shows_place(cx);
        let focused = window.focused(cx);
        let dock = self.dock.clone();
        dock.update(cx, |d, _| d.set_background(true));
        self.open_file_at(
            event.workspace.clone(),
            event.root,
            event.path.clone(),
            event.range,
            window,
            cx,
        );
        dock.update(cx, |d, _| d.set_background(false));
        if hidden && let Some(focused) = focused {
            window.focus(&focused, cx);
        }
    }

    /// Open a file of the window's workspace (or show its tab) and select
    /// `range` (the top if `None`).
    fn open_file_at(
        &mut self,
        workspace: WorkspaceId,
        root: RootId,
        path: String,
        range: Option<Range>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<FileEditor>> {
        let dock = self.dock.clone();
        let key = file_editor::key(&workspace, root, &path);
        // The file finder lists it first next time.
        crate::files::finder::RecentFiles::touch(&workspace, root, &path, cx);
        let open = dock.read(cx).find_tab(file_editor::KIND, &key, cx);
        let file = match open {
            Some(id) => {
                dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
                dock.read(cx)
                    .tab(id)
                    .and_then(AnyTab::downcast::<FileEditor>)
            }
            None => {
                let tab: Entity<FileEditor> =
                    cx.new(|cx| FileEditor::new(workspace, root, path, window, cx));
                dock.update(cx, |dock, cx| {
                    dock.open_tab(AnyTab::new(tab.clone()), window, cx);
                });
                Some(tab)
            }
        };
        if let Some(file) = &file {
            file.update(cx, |file, cx| file.reveal(range, window, cx));
        }
        file
    }

    /// The shell of the window `handle`.
    pub fn of_window(handle: AnyWindowHandle, cx: &App) -> Option<Entity<Shell>> {
        ShellWindows::get(handle, cx)?.shell.upgrade()
    }

    /// The dock of the window `handle`: where its tabs open. The one way to
    /// find a window's dock from outside its shell; it doesn't read the
    /// shell, so it works while the shell is being updated too.
    pub fn dock_of(handle: AnyWindowHandle, cx: &App) -> Option<Entity<Dock>> {
        ShellWindows::get(handle, cx)?.dock.upgrade()
    }

    /// The command palette, while open.
    #[cfg(test)]
    pub fn palette(&self) -> Option<&Entity<Palette>> {
        self.palette.as_ref().map(|(p, _)| p)
    }

    /// The window lost the focus: transient popups don't outlive it.
    pub fn window_deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.palette.as_ref().map(|(p, _)| p.clone()) {
            palette.update(cx, |palette, cx| palette.close(window, cx));
        }
        coqo_ui::dismiss::window_deactivated(cx);
    }

    /// Open the command palette with `text` in its field (`>` for the
    /// commands, `""` for the default mode). Asked again for the mode it
    /// shows, it closes; for another mode, it switches.
    pub fn toggle_palette(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_palette_mode(text, false, window, cx)
    }

    /// [`Shell::toggle_palette`], with the default mode limited to files
    /// when `files_only` (Go to file).
    pub fn toggle_palette_mode(
        &mut self,
        text: &str,
        files_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::commands::palette::Pin;
        let pin = if files_only { Pin::Files } else { Pin::All };
        if let Some((palette, _)) = &self.palette {
            let palette = palette.clone();
            let same = {
                let p = palette.read(cx);
                p.text(cx).trim() == text && (!text.is_empty() || p.pin() == pin)
            };
            palette.update(cx, |palette, cx| {
                if same {
                    palette.close(window, cx);
                } else {
                    palette.set_pin(pin, cx);
                    palette.set_text(text, window, cx);
                    palette.focus(window, cx);
                }
            });
            return;
        }
        // Commands run in the dock on screen; tabs open in the workspace's
        // (which shows it again).
        let fallback = Some(self.shown_focus(cx));
        let workspace = self.workspaces.read(cx).current().map(|c| c.id.clone());
        let scope = PaletteScope::capture(fallback, self.dock.downgrade(), workspace, window, cx);
        let palette = cx.new(|cx| {
            let mut palette = Palette::new(scope, text, window, cx);
            palette.set_pin(pin, cx);
            palette
        });
        let closed = cx.subscribe(&palette, |this, _, event, cx| match event {
            PaletteEvent::Closed => {
                this.palette = None;
                this.palette_closed_at = Some(Instant::now());
                cx.notify();
            }
        });
        palette.update(cx, |palette, cx| palette.focus(window, cx));
        self.palette = Some((palette, closed));
        cx.notify();
    }

    /// Show the agents overview: the window's Agents place, a view of its
    /// own that takes over the window as Pull requests does (#1358). No
    /// worktree's tabs change.
    pub fn show_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_place(WindowPlace::Agents, window, cx);
    }

    /// Show Settings, the window's Settings place (#1358), at `section` if
    /// given (a schema section's id, or a custom page's).
    pub fn show_settings(
        &mut self,
        section: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_place(WindowPlace::Settings, window, cx);
        if let Some(section) = section
            && let Some(view) = self.settings_view.clone()
        {
            view.update(cx, |p, cx| p.select(section, cx));
        }
    }

    /// Show `place` instead of the workspace, with the keyboard in it.
    /// Pull requests goes through [`Shell::with_place`], as it is in one
    /// window at a time.
    fn show_place(&mut self, place: WindowPlace, window: &mut Window, cx: &mut Context<Self>) {
        self.workspaces
            .update(cx, |w, cx| w.set_place(Some(place), cx));
        self.sync_place(window, cx);
        let focus = self.shown_focus(cx);
        window.focus(&focus, cx);
    }

    /// Whether the window shows the agents overview.
    pub fn agents_shown(&self, cx: &App) -> bool {
        self.workspaces.read(cx).place() == Some(WindowPlace::Agents)
    }

    /// Whether the window shows Settings.
    pub fn settings_shown(&self, cx: &App) -> bool {
        self.workspaces.read(cx).place() == Some(WindowPlace::Settings)
    }

    /// The window's agents overview, once it was shown. It is kept while
    /// the window shows something else, so it comes back as it was.
    pub fn agents_view(&self) -> Option<&Entity<agents::view::AgentsView>> {
        self.agents_view.as_ref()
    }

    /// The window's Settings page, once it was shown. Kept as
    /// [`Shell::agents_view`] is.
    pub fn settings_view(&self) -> Option<&Entity<crate::settings::page::SettingsPage>> {
        self.settings_view.as_ref()
    }

    /// Show the PR inbox in the Pull requests place: bring its tab
    /// forward, or open it.
    pub fn show_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_place(window, cx, show_inbox_in);
    }

    /// Open the PR view of change request `id` (#106) in the Pull requests
    /// place, or show its tab.
    pub fn open_change_request(
        &mut self,
        id: coqo_protocol::methods::inbox::ChangeRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_place(window, cx, move |dock, window, cx| {
            crate::pr_view::open(dock, id, window, cx);
        });
    }

    /// Whether the PR inbox is on screen: the shown tab of a tab group of
    /// the place, while the window shows it.
    pub fn inbox_shown(&self, cx: &App) -> bool {
        self.shows_pull_requests(cx)
            && self
                .place_dock()
                .is_some_and(|dock| kind_shown(dock, inbox::KIND, cx))
    }

    // ---- the Pull requests place (#1231) ------------------------------------

    /// The Pull requests place's dock, while the window shows it.
    pub fn place_dock(&self) -> Option<&Entity<Dock>> {
        self.place.as_ref().map(|p| &p.dock)
    }

    /// The dock the window draws: the place's while it shows Pull
    /// requests, else the workspace's.
    pub fn shown_dock(&self, _cx: &App) -> &Entity<Dock> {
        self.place_dock().unwrap_or(&self.dock)
    }

    /// Whether the window shows the Pull requests place.
    pub fn shows_pull_requests(&self, cx: &App) -> bool {
        self.workspaces.read(cx).shows_pull_requests()
    }

    /// Whether the window shows a place (Pull requests, Agents, Settings),
    /// not its workspace.
    pub fn shows_place(&self, cx: &App) -> bool {
        self.workspaces.read(cx).shows_place()
    }

    /// Where the keyboard goes in what the window draws: the dock of the
    /// workspace or of Pull requests, or the Agents or Settings view.
    fn shown_focus(&self, cx: &App) -> FocusHandle {
        self.focus_of(self.workspaces.read(cx).place(), cx)
    }

    fn focus_of(&self, place: Option<WindowPlace>, cx: &App) -> FocusHandle {
        let view = match place {
            Some(WindowPlace::Agents) => self.agents_view().map(|v| v.read(cx).focus_handle(cx)),
            Some(WindowPlace::Settings) => {
                self.settings_view().map(|v| v.read(cx).focus_handle(cx))
            }
            Some(WindowPlace::PullRequests) | None => None,
        };
        view.unwrap_or_else(|| self.shown_dock(cx).read(cx).focus_handle(cx))
    }

    /// Follow [`Workspaces::place`]. For Pull requests: make its dock from
    /// its saved layout when the window shows it, save and drop it when
    /// the window leaves it; whether it is shown is saved with its layout,
    /// for the next start. For Agents and Settings: build the view the
    /// first time. Then move the focus into what is drawn when what had it
    /// is no longer drawn.
    fn sync_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.workspaces.read(cx).place();
        if shown == self.synced_place {
            return;
        }
        let had_focus = self
            .focus_of(self.synced_place, cx)
            .contains_focused(window, cx);
        let pull_requests = shown == Some(WindowPlace::PullRequests);
        if pull_requests != self.place.is_some() {
            if pull_requests {
                self.place = Some(self.load_place(window, cx));
            }
            self.save_place(cx);
            if !pull_requests {
                self.place = None;
            }
        }
        match shown {
            Some(WindowPlace::Agents) if self.agents_view.is_none() => {
                self.agents_view = Some(agents::view::new(window, cx));
            }
            Some(WindowPlace::Settings) if self.settings_view.is_none() => {
                self.settings_view = Some(crate::settings::page::new(window, cx));
            }
            _ => {}
        }
        self.synced_place = shown;
        // A tab opened in the dock now drawn took the focus already.
        if had_focus || window.focused(cx).is_none() {
            let focus = self.shown_focus(cx);
            window.focus(&focus, cx);
        }
        ContextPublisher::schedule(self, cx);
        cx.notify();
    }

    /// The Agents or Settings place while the window shows it: one panel
    /// that fills the row, as a lone tab group would, with no tabs. Its
    /// header row has the place's name and the window's controls, where
    /// the dock's top-right strip has them.
    fn render_place_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (glyph, name, view): (Icon, &str, AnyView) = match self.workspaces.read(cx).place()? {
            WindowPlace::Agents => (Icon::LayoutGrid, "Agents", self.agents_view.clone()?.into()),
            WindowPlace::Settings => (
                Icon::Settings,
                "Settings",
                self.settings_view.clone()?.into(),
            ),
            WindowPlace::PullRequests => return None,
        };
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let header = div()
            .id("place-header")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(6.))
            .min_h(m.tab_height + px(12.))
            .border_b_1()
            .border_color(p.border.hsla())
            .child(
                div()
                    .id("place-title")
                    .aria_label(name)
                    .test_support()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(4.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(glyph, px(14.), p.text_muted.hsla()))
                    .child(name),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("place-corner")
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .child(self.place_corner.clone()),
            );
        Some(
            panel(p.panel, cx)
                .id("place-view")
                .test_support()
                .size_full()
                .child(header)
                .child(div().flex().flex_col().flex_1().min_h_0().child(view))
                .into_any_element(),
        )
    }

    /// The place's saved layout, if there is one this build reads.
    fn saved_place(&self) -> Option<WorkbenchLayout> {
        self.store.load(PULL_REQUESTS_KEY).unwrap_or_else(|err| {
            eprintln!("coqo: couldn't load the Pull requests layout: {err}");
            None
        })
    }

    /// The place's dock, from its saved layout.
    fn load_place(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Place {
        let dock = new_place_dock(self.saved_place().as_ref(), window, cx);
        let events = cx.subscribe(&dock, |this, _, _: &DockEvent, cx| this.schedule_save(cx));
        Place {
            dock,
            _events: events,
        }
    }

    /// The place's layout, as it would be saved, while the window shows
    /// it.
    pub fn place_layout(&self, cx: &App) -> Option<WorkbenchLayout> {
        let dock = self.place_dock()?;
        Some(place_layout_of(dock, self.shows_pull_requests(cx), cx))
    }

    /// Show the Pull requests place again if the window showed it at the
    /// last quit. Not when another window shows it.
    fn restore_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Workspaces::window_with_pull_requests(cx).is_some()
            || !self.saved_place().is_some_and(|l| l.place_shown)
        {
            return;
        }
        self.workspaces
            .update(cx, |w, cx| w.set_pull_requests(true, cx));
        self.sync_place(window, cx);
    }

    /// Save the place's layout, while the window shows it.
    fn save_place(&self, cx: &App) {
        if let Some(layout) = self.place_layout(cx) {
            self.store_place(&layout);
        }
    }

    fn store_place(&self, layout: &WorkbenchLayout) {
        if let Err(err) = self.store.save(PULL_REQUESTS_KEY, layout) {
            eprintln!("coqo: couldn't save the Pull requests layout: {err}");
        }
    }

    /// Show the Pull requests place, then run `then` with its dock. The
    /// window that shows it already is focused instead, and runs `then`:
    /// the place is in one window at a time, as a workspace is (ADR 0063).
    pub fn with_place(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&Entity<Dock>, &mut Window, &mut App) + 'static,
    ) {
        if let Some(other) = Workspaces::window_with_pull_requests(cx).filter(|h| *h != self.window)
            && let Some(shell) = Self::of_window(other, cx)
        {
            other
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    shell.update(cx, |shell, cx| shell.with_place(window, cx, then));
                })
                .ok();
            return;
        }
        self.workspaces
            .update(cx, |w, cx| w.set_pull_requests(true, cx));
        self.sync_place(window, cx);
        if let Some(dock) = self.place_dock().cloned() {
            then(&dock, window, cx);
        }
    }

    /// Move tabs taken from a workspace's old layout into the place: into
    /// the window that shows it, else into its saved layout (through a dock
    /// made for that and dropped, which doesn't show it). One already open
    /// there is kept, not doubled.
    fn adopt_place_tabs(
        &mut self,
        moved: Vec<TabState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if moved.is_empty() {
            return;
        }
        if let Some(other) = Workspaces::window_with_pull_requests(cx).filter(|h| *h != self.window)
            && let Some(shell) = Self::of_window(other, cx)
        {
            other
                .update(cx, |_, window, cx| {
                    shell.update(cx, |shell, cx| shell.adopt_place_tabs(moved, window, cx))
                })
                .ok();
            return;
        }
        let saved = self.saved_place();
        let (dock, live) = match self.place_dock() {
            Some(dock) => (dock.clone(), true),
            None => (new_place_dock(saved.as_ref(), window, cx), false),
        };
        let active = dock.read(cx).active_tab();
        dock.update(cx, |dock, cx| {
            for tab in &moved {
                dock.open_saved_tab(&tab.kind, &tab.state, window, cx);
            }
            // What the place showed stays shown.
            if let Some(active) = active {
                dock.activate_tab(active, window, cx);
            }
        });
        if live {
            self.save_place(cx);
        } else {
            self.store_place(&place_layout_of(&dock, false, cx));
        }
    }

    /// The window's workspace.
    pub fn workspaces(&self) -> &Entity<Workspaces> {
        &self.workspaces
    }

    /// Show the workspace again, if the window shows a place.
    pub fn show_workspace(&mut self, cx: &mut Context<Self>) {
        self.workspaces.update(cx, |w, cx| w.show_workspace(cx));
    }

    /// The window's workspace rail.
    #[cfg(test)]
    pub fn rail(&self) -> &Entity<Rail> {
        &self.rail
    }

    /// The window's Run button.
    pub fn run_button(&self) -> &Entity<crate::run::RunButton> {
        &self.run_button
    }

    /// The window's worktree switcher.
    #[cfg(test)]
    pub fn switcher(&self) -> &Entity<WorktreeSwitcher> {
        &self.switcher
    }

    /// The key the layout is saved under now.
    #[cfg(test)]
    pub fn layout_key(&self) -> &SharedString {
        &self.layout_key
    }

    /// The window shows another workspace (or the same one again, after a
    /// reconnect): switch to its layout.
    fn workspace_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.workspaces.read(cx).current() else {
            // The workspace was removed: nothing to save it to. Show the
            // window's own layout (or the default).
            if self.layout_key != self.local_key {
                self.pending_save = None;
                self.layout_key = self.local_key.clone();
                let saved = self.store.load(&self.local_key).unwrap_or_else(|err| {
                    eprintln!("coqo: couldn't load the saved layout, using the default: {err}");
                    None
                });
                self.apply_layout(saved, window, cx);
            }
            return;
        };
        let key: SharedString = info.id.0.clone().into();
        if key == self.layout_key {
            // Reattached: keep the tabs, and push what may have been saved
            // while the daemon was away.
            self.schedule_save(cx);
            return;
        }
        if let Some(store) = DaemonLayoutStore::global(cx) {
            store.fetched(&key, self.workspaces.read(cx).state(LAYOUT_KEY));
        }
        self.save_now(cx);
        let from_local = self.layout_key == self.local_key;
        let saved = self.store.load(&key).unwrap_or_else(|err| {
            eprintln!("coqo: couldn't load the saved layout, using the default: {err}");
            None
        });
        let previous = std::mem::replace(&mut self.layout_key, key.clone());
        match saved {
            Some(layout) => {
                // The workspace left keeps its dock, and one shown before
                // comes back as it was (#1355).
                let kept = self.take_kept_dock(&key, &layout, cx);
                self.keep_dock(previous);
                self.apply_layout_with(Some(layout), kept, window, cx)
            }
            // The no-workspace layout moves into the workspace (this imports
            // a layout file from before layouts lived in the daemon, once).
            None if from_local => {
                if let Err(err) = self.store.remove(&previous) {
                    eprintln!("coqo: couldn't remove the old layout: {err}");
                }
            }
            None => {
                self.keep_dock(previous);
                self.apply_layout(None, window, cx)
            }
        }
        self.save_now(cx);
    }

    /// Keep the dock the window shows, as workspace `key`'s, to show again
    /// when the window switches back to it (#1355). The window's
    /// no-workspace dock is not kept.
    fn keep_dock(&mut self, key: SharedString) {
        if key == self.local_key {
            return;
        }
        self.kept_docks.retain(|(k, _)| *k != key);
        if self.kept_docks.len() >= crate::workspace::KEPT_WORKSPACES {
            self.kept_docks.remove(0);
        }
        self.kept_docks.push((key, self.dock.clone()));
    }

    /// Workspace `key`'s kept dock, if it still holds what its saved
    /// `layout` says. Another window may have shown the workspace since
    /// and changed it: then the layout is built again, as the newer one.
    fn take_kept_dock(
        &mut self,
        key: &str,
        layout: &WorkbenchLayout,
        cx: &App,
    ) -> Option<Entity<Dock>> {
        let ix = self.kept_docks.iter().position(|(k, _)| k == key)?;
        let (_, dock) = self.kept_docks.remove(ix);
        (dock.read(cx).snapshot(cx) == layout.dock).then_some(dock)
    }

    /// The docks of the workspaces the window showed before, in the order
    /// it left them.
    #[cfg(test)]
    pub fn kept_docks(&self) -> Vec<(SharedString, Entity<Dock>)> {
        self.kept_docks.clone()
    }

    /// Replace the dock and sidebar with `layout` (or the default).
    pub(crate) fn apply_layout(
        &mut self,
        layout: Option<WorkbenchLayout>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_layout_with(layout, None, window, cx)
    }

    /// [`Shell::apply_layout`], showing `kept` as its dock when given: the
    /// dock the window showed for that workspace before, its tabs as they
    /// were, so the switch draws them at once instead of building them
    /// again and drawing them loading first (#1355).
    fn apply_layout_with(
        &mut self,
        mut layout: Option<WorkbenchLayout>,
        kept: Option<Entity<Dock>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = layout.as_mut().map(take_place_tabs).unwrap_or_default();
        let dock = kept.unwrap_or_else(|| new_dock(layout.as_ref(), window, cx));
        self._dock_events = dock_events(&dock, cx);
        // Tabs opened from elsewhere (the navigator …) go to the new dock.
        ShellWindows::set_dock(self.window, &dock, cx);
        self.dock = dock;
        // Panes hold the old dock: build them again.
        self.pane_views.clear();
        let sidebar = layout.map(|l| l.sidebar);
        self.sidebar_width = sidebar.as_ref().map_or_else(
            || cx.tokens().metrics.sidebar_width,
            |s| px(s.width).clamp(SIDEBAR_MIN, SIDEBAR_MAX),
        );
        self.sidebar_fold = Collapse::with_choice(sidebar.as_ref().and_then(|s| s.collapsed));
        self.chats_height = sidebar
            .as_ref()
            .and_then(|s| s.chats_height)
            .map(chats_height);
        self.sidebar_pane = sidebar.and_then(|s| s.pane).map(Into::into);
        // An old layout's inbox and PR tabs go to the place (#1231).
        self.adopt_place_tabs(moved, window, cx);
        let focus = self.shown_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// The main tab area.
    pub fn dock(&self) -> &Entity<Dock> {
        &self.dock
    }

    /// A sidebar pane's view, once it has been shown.
    pub fn sidebar_pane(&self, id: &str) -> Option<AnyView> {
        self.pane_views.get(id).map(|(_, view)| view.clone())
    }

    /// The current layout, as it would be saved.
    pub fn layout(&self, cx: &App) -> WorkbenchLayout {
        WorkbenchLayout {
            version: LAYOUT_VERSION,
            sidebar: SidebarLayout {
                width: self.sidebar_width.as_f32(),
                pane: self.sidebar_pane.as_ref().map(ToString::to_string),
                collapsed: self.sidebar_fold.choice(),
                chats_height: self.chats_height.map(|h| h.as_f32()),
            },
            dock: self.dock.read(cx).snapshot(cx),
            place_shown: false,
        }
    }

    /// Save shortly, coalescing bursts such as a resize drag.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, cx| this.save_now(cx)).ok();
        }));
    }

    /// Save the layout now.
    pub fn save_now(&mut self, cx: &mut Context<Self>) {
        self.pending_save = None;
        self.save_to_store(cx);
    }

    fn save_to_store(&self, cx: &App) {
        let layout = self.layout(cx);
        if let Err(err) = self.store.save(&self.layout_key, &layout) {
            eprintln!("coqo: couldn't save the layout: {err}");
        }
        self.save_place(cx);
    }

    /// Show sidebar pane `id` and return its view, built now if needed.
    pub fn show_pane(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyView> {
        let id = SharedString::from(id.to_owned());
        let view = self.pane_view(&id, window, cx)?;
        self.select_pane(id, cx);
        Some(view)
    }

    /// `Ctrl/Cmd+Shift+F`: the Search pane, its query focused and seeded
    /// with the active editor's selection.
    fn show_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search_for(None, window, cx)
    }

    /// The Search pane with `query` in its field (the palette's "Search for
    /// … in files"), or, without one, the editor's selection.
    pub fn show_search_for(
        &mut self,
        query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = query.or_else(|| {
            let dock = self.dock.read(cx);
            dock.active_tab()
                .and_then(|id| dock.tab(id)?.downcast::<files::editor::FileEditor>())
                .and_then(|f| f.read(cx).selected_text(cx))
        });
        let Some(view) = self.show_pane(crate::search::PANE, window, cx) else {
            return;
        };
        if let Ok(pane) = view.downcast::<crate::search::pane::SearchPane>() {
            pane.update(cx, |pane, cx| pane.focus_query(selection, window, cx));
        }
    }

    /// `F4` / `Shift+F4`: the next or previous match of the Search pane.
    fn step_search(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self
            .sidebar_pane(crate::search::PANE)
            .and_then(|v| v.downcast::<crate::search::pane::SearchPane>().ok());
        if let Some(pane) = pane {
            pane.update(cx, |pane, cx| pane.step(forward, window, cx));
        }
    }

    /// The sidebar's width on screen. A width the user dragged to is kept
    /// as it is (the tab titles shorten with an ellipsis when it is
    /// narrow). The default, which is also what a layout saved without a
    /// drag holds, gives way to what the tab strip needs, so the tabs are
    /// whole when a workspace opens.
    fn shown_sidebar_width(&self, window: &Window, cx: &App) -> Pixels {
        let default = cx.tokens().metrics.sidebar_width;
        if self.sidebar_width == default {
            default.max(sidebar_fit(window, cx).min(SIDEBAR_AUTO_MAX))
        } else {
            self.sidebar_width
        }
    }

    /// Whether the sidebar is folded away.
    pub fn sidebar_collapsed(&self) -> bool {
        self.sidebar_fold.collapsed()
    }

    /// Fold or unfold the sidebar, as the user asked.
    pub fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.sidebar_fold.choice() != Some(collapsed) {
            self.sidebar_fold.set(collapsed);
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Fold the sidebar when it is open, open it when it is folded.
    /// While a place is shown (no sidebar there), it shows the workspace
    /// with its sidebar open.
    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.shows_place(cx) {
            self.show_workspace(cx);
            self.set_sidebar_collapsed(false, cx);
            return;
        }
        let folded = self.sidebar_fold.collapsed();
        self.set_sidebar_collapsed(!folded, cx);
    }

    fn select_pane(&mut self, id: SharedString, cx: &mut Context<Self>) {
        // A pane is the workspace's: showing one leaves Pull requests.
        self.show_workspace(cx);
        // Showing a pane (Search, a commit draft …) unfolds the sidebar.
        if self.sidebar_fold.collapsed() {
            self.set_sidebar_collapsed(false, cx);
        }
        if self.sidebar_pane.as_ref() != Some(&id) {
            self.sidebar_pane = Some(id);
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// The Chats section's top edge is under the pointer: the sidebar's
    /// bottom edge, less what is under the section, less the pointer, is its
    /// height.
    fn resize_chats(&mut self, e: &DragMoveEvent<DraggedChatsEdge>, cx: &mut Context<Self>) {
        let max = (e.bounds.size.height - PANE_MIN).max(CHATS_MIN);
        let height = (e.bounds.bottom() - e.event.position.y - CHATS_PAD_BOTTOM - CHATS_GRIP / 2.)
            .clamp(CHATS_MIN, max);
        if self.chats_height != Some(height) {
            self.chats_height = Some(height);
            self.schedule_save(cx);
            cx.notify();
        }
    }

    fn resize_sidebar(&mut self, e: &DragMoveEvent<DraggedSidebarEdge>, cx: &mut Context<Self>) {
        let m = &cx.tokens().metrics;
        let sidebar_left = e.bounds.left() + m.rail_width + m.gap;
        let width =
            (e.event.position.x - sidebar_left - m.gap / 2.).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        if width != self.sidebar_width {
            self.sidebar_width = width;
            self.schedule_save(cx);
            cx.notify();
        }
    }
}

/// The workspace's dock changed: save the layout and publish the editor
/// context. A tab the user shows there while the window shows Pull
/// requests (a chat a PR started, a file from the palette) shows the
/// workspace again: the place never holds a worktree's chats or files. One
/// shown in the background (an agent's reveal) waits there, and the
/// window stays where the user is.
fn dock_events(dock: &Entity<Dock>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(dock, |this, _, event: &DockEvent, cx| {
        if let DockEvent::TabShown {
            background: false, ..
        } = event
        {
            this.show_workspace(cx);
        }
        this.schedule_save(cx);
        ContextPublisher::schedule(this, cx);
    })
}

/// Bring the inbox tab of `dock` forward, or open it.
fn show_inbox_in(dock: &Entity<Dock>, window: &mut Window, cx: &mut App) {
    if let Some(id) = dock.read(cx).find_tab(inbox::KIND, inbox::KIND, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
        return;
    }
    let tab = inbox::view::new(window, cx);
    dock.update(cx, |dock, cx| dock.open_tab(tab, window, cx));
}

/// Whether a tab of `kind` is the shown tab of a tab group of `dock`.
fn kind_shown(dock: &Entity<Dock>, kind: &str, cx: &App) -> bool {
    let dock = dock.read(cx);
    dock.tree()
        .groups()
        .into_iter()
        .filter_map(|g| g.active_tab())
        .filter_map(|id| dock.tab(id))
        .any(|tab| tab.kind(cx) == kind)
}

impl PublishContext for Shell {
    fn publisher(&mut self) -> &mut ContextPublisher {
        &mut self.context
    }

    fn shown(&self, cx: &App) -> Option<(Entity<Dock>, WorkspaceId)> {
        let workspace = self.workspaces.read(cx).current()?.id.clone();
        Some((self.dock.clone(), workspace))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let palette = self.palette.as_ref().map(|(palette, _)| palette.clone());
        self.sidebar_fold
            .fit(window.viewport_size().width < SIDEBAR_FOLD_BELOW);
        // A place shown: its dock (Pull requests) or its view (Agents,
        // Settings) fills the row, with no sidebar.
        let place = self
            .place_dock()
            .cloned()
            .filter(|_| self.shows_pull_requests(cx));
        let place_view = self.render_place_view(cx);
        let in_place = place.is_some() || place_view.is_some();
        let folded = self.sidebar_fold.collapsed() || in_place;
        // Folded, the sidebar is gone; the rail's button brings it back.
        let sidebar = (!folded).then(|| self.render_sidebar(window, cx));
        let status = status_bar(in_place, window, cx);
        let shown_dock = place_view.unwrap_or_else(|| {
            place
                .unwrap_or_else(|| self.dock.clone())
                .into_any_element()
        });
        let rail = self.rail.clone();
        let workspaces = self.workspaces.downgrade();
        // Chats on screen in a focused window: their alerts are read.
        if window.is_window_active()
            && let Some(center) = AlertCenter::global(cx)
        {
            let visible = self.visible_sessions(cx);
            if !visible.is_empty() {
                cx.defer(move |cx| center.update(cx, |c, cx| c.seen(&visible, cx)));
            }
        }
        // The daemon polls faster while the inbox is on screen.
        let inbox_shown = self.inbox_shown(cx);
        if inbox_shown != self.inbox_shown
            && let Some(inbox) = Inbox::global(cx)
        {
            self.inbox_shown = inbox_shown;
            let window = self.window;
            cx.defer(move |cx| inbox.update(cx, |i, cx| i.set_shown(window, inbox_shown, cx)));
        }
        let toast = self.render_toast(cx);
        let welcome = self.render_welcome(cx);
        div()
            .id("workbench")
            .relative()
            .on_action(move |_: &OpenFolder, _, cx| prompt_open_folder_in(workspaces.clone(), cx))
            .on_action(cx.listener(|this, action: &SwitchToWorkspace, _, cx| {
                this.rail
                    .update(cx, |rail, cx| rail.switch_to_index(action.index, cx))
            }))
            .on_action(
                cx.listener(|this, _: &inbox::ShowInbox, window, cx| this.show_inbox(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &agents::ShowAgents, window, cx| {
                    this.show_agents(window, cx)
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::settings::page::OpenSettings, window, cx| {
                    this.show_settings(None, window, cx)
                },
            ))
            .on_action(cx.listener(
                |this, action: &crate::pr_view::OpenChangeRequest, window, cx| {
                    this.open_change_request(action.id.clone(), window, cx)
                },
            ))
            .on_action(cx.listener(
                |this, action: &crate::settings::page::OpenSettingsAt, window, cx| {
                    this.show_settings(Some(action.section.clone()), window, cx)
                },
            ))
            .on_action(cx.listener(|this, _: &worktrees::SwitchWorktree, _, cx| {
                this.switcher.update(cx, |s, cx| s.open_list(cx))
            }))
            .on_action(cx.listener(|this, _: &worktrees::NewWorktree, window, cx| {
                this.switcher.update(cx, |s, cx| s.start_new(window, cx))
            }))
            .on_action(
                cx.listener(|this, _: &git::DraftCommitMessage, window, cx| {
                    this.draft_commit_message(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &git::CreatePullRequest, window, cx| {
                this.create_pull_request(window, cx)
            }))
            .on_action(cx.listener(|this, _: &commands::OpenCommands, window, cx| {
                this.toggle_palette(commands::COMMANDS_PREFIX, window, cx)
            }))
            .on_action(cx.listener(|this, _: &commands::OpenSearch, window, cx| {
                this.toggle_palette("", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &files::finder::FindFile, window, cx| {
                    this.toggle_palette_mode("", true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &files::recent::OpenRecent, window, cx| {
                    this.toggle_palette(files::recent::PREFIX, window, cx)
                }),
            )
            .map(|el| window_actions::add_all(el, cx))
            .on_action(cx.listener(|this, _: &chat::SessionSwitched, _, cx| this.schedule_save(cx)))
            .on_action(
                cx.listener(|this, _: &crate::search::ShowSearch, window, cx| {
                    this.show_search(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::search::NextMatch, window, cx| {
                    this.step_search(true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::search::PreviousMatch, window, cx| {
                    this.step_search(false, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .size_full()
            .flex()
            .flex_col()
            // As the boards: 8 px round the panels, and a 28 px band under
            // them for the status bar (4 px above it, 4 px below).
            .pt(m.gap)
            .px(m.gap)
            .pb(STATUS_BAND_PAD)
            .bg(p.ground.hsla())
            .font_family(m.font_ui.clone())
            .text_size(m.text_md)
            .text_color(p.text.hsla())
            .child(
                div()
                    .id("body")
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .on_drag_move(cx.listener(
                        |this, e: &DragMoveEvent<DraggedSidebarEdge>, _, cx| {
                            this.resize_sidebar(e, cx)
                        },
                    ))
                    .child(rail)
                    .child(div().w(m.gap).flex_none())
                    .child(
                        // The worktree strip on the window's ground, over the
                        // sidebar and the dock, there whether or not the
                        // sidebar is (#1230); then the panels.
                        div()
                            .id("workbench-column")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.switcher.clone())
                            .child(
                                div()
                                    .id("panels")
                                    .flex()
                                    .flex_1()
                                    .min_h_0()
                                    .pt(m.strip_gap)
                                    .children(sidebar)
                                    .map(|body| {
                                        if folded {
                                            return body;
                                        }
                                        body.child(
                                            edge(
                                                "sidebar-handle",
                                                Axis::Width,
                                                m.gap,
                                                DraggedSidebarEdge,
                                            )
                                            .test_support(),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("main")
                                            .test_support()
                                            .flex()
                                            .flex_col()
                                            .gap(m.gap)
                                            .flex_1()
                                            .min_w_0()
                                            .children(welcome)
                                            .child(
                                                div().flex().flex_1().min_h_0().child(shown_dock),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(status)
            .children(toast)
            // The command palette, centred near the window's top, under the
            // dock's tab strip: its search button sits there, and the strip
            // may be narrow (#1163).
            .children(palette.map(|palette| {
                div()
                    .absolute()
                    .top(m.gap + m.strip_height + m.strip_gap + PALETTE_TOP)
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(deferred(palette).with_priority(2))
            }))
            .child(self.navigator.clone())
    }
}

/// The chats the window showing `workspace` has open: the active tab first,
/// then the other groups' visible tabs, then the rest. To ask about code
/// (#229) in the chat the user is looking at.
pub fn shown_chats(
    workspace: &WorkspaceId,
    cx: &App,
) -> Vec<coqo_protocol::methods::agents::SessionId> {
    shown_chat_tabs(workspace, cx)
        .into_iter()
        .map(|chat| chat.read(cx).session().clone())
        .collect()
}

/// The chats of [`shown_chats`] whose agent changed (or proposed to change)
/// one of `files` (absolute paths, or root-relative ones matched as a path
/// suffix): who made a diff's change, to send its review to (#95).
pub fn chats_that_changed(
    workspace: &WorkspaceId,
    files: &[String],
    cx: &App,
) -> Vec<coqo_protocol::methods::agents::SessionId> {
    let touches = |changed: &str| {
        files.iter().any(|f| {
            changed == f
                || (!f.starts_with('/')
                    && changed
                        .strip_suffix(f.as_str())
                        .is_some_and(|rest| rest.ends_with('/')))
        })
    };
    shown_chat_tabs(workspace, cx)
        .into_iter()
        .filter(|chat| {
            chat.read(cx)
                .transcript()
                .changed_files()
                .iter()
                .any(|(path, ..)| touches(path))
        })
        .map(|chat| chat.read(cx).session().clone())
        .collect()
}

/// The chat tabs of [`shown_chats`], in that order.
fn shown_chat_tabs(workspace: &WorkspaceId, cx: &App) -> Vec<Entity<chat::tab::ChatTab>> {
    let Some(dock) = Workspaces::window_showing(workspace, cx).and_then(|h| Shell::dock_of(h, cx))
    else {
        return Vec::new();
    };
    let dock = dock.read(cx);
    let tree = dock.tree();
    let mut tabs: Vec<_> = dock.active_tab().into_iter().collect();
    let visible = tree.groups().into_iter().filter_map(|g| g.active_tab());
    let rest = tree.tabs().into_iter().map(|t| t.id);
    for id in visible.chain(rest) {
        if !tabs.contains(&id) {
            tabs.push(id);
        }
    }
    tabs.into_iter()
        .filter_map(|id| dock.tab(id)?.downcast::<chat::tab::ChatTab>())
        .collect()
}

/// A workbench window, its shell and the dock it shows.
struct ShellWindow {
    handle: AnyWindowHandle,
    shell: WeakEntity<Shell>,
    dock: WeakEntity<Dock>,
}

/// Every workbench window.
#[derive(Default)]
struct ShellWindows(Vec<ShellWindow>);

impl Global for ShellWindows {}

impl ShellWindows {
    fn add(handle: AnyWindowHandle, shell: WeakEntity<Shell>, dock: &Entity<Dock>, cx: &mut App) {
        let windows = cx.default_global::<ShellWindows>();
        windows.0.retain(|w| w.shell.upgrade().is_some());
        windows.0.push(ShellWindow {
            handle,
            shell,
            dock: dock.downgrade(),
        });
    }

    /// The window `handle` shows `dock` now (a layout replaced it).
    fn set_dock(handle: AnyWindowHandle, dock: &Entity<Dock>, cx: &mut App) {
        let windows = cx.default_global::<ShellWindows>();
        if let Some(w) = windows.0.iter_mut().find(|w| w.handle == handle) {
            w.dock = dock.downgrade();
        }
    }

    fn get(handle: AnyWindowHandle, cx: &App) -> Option<&ShellWindow> {
        cx.try_global::<ShellWindows>()?
            .0
            .iter()
            .find(|w| w.handle == handle)
    }
}

impl Shell {
    /// Sidebar pane `id`'s view in this window, built the first time (and
    /// again when the pane is registered again).
    fn pane_view(
        &mut self,
        id: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyView> {
        let pane = SidebarPanes::all(cx).into_iter().find(|p| &p.id == id)?;
        let fresh = self
            .pane_views
            .get(id)
            .is_some_and(|(build, _)| Rc::ptr_eq(build, &pane.build));
        if !fresh {
            let view = (pane.build)(self.dock.downgrade(), window, cx);
            self.pane_views.insert(id.clone(), (pane.build, view));
        }
        self.pane_views.get(id).map(|(_, view)| view.clone())
    }

    /// "Draft commit message": show the Git pane and start a draft there.
    fn draft_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = SharedString::from(git::PANE);
        self.select_pane(id.clone(), cx);
        let pane = self
            .pane_view(&id, window, cx)
            .and_then(|view| view.downcast::<git::pane::GitPane>().ok());
        if let Some(pane) = pane {
            pane.update(cx, |pane, cx| pane.draft(cx));
        }
    }

    fn create_pull_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = SharedString::from(git::PANE);
        self.select_pane(id.clone(), cx);
        let pane = self
            .pane_view(&id, window, cx)
            .and_then(|view| view.downcast::<git::pane::GitPane>().ok());
        if let Some(pane) = pane {
            pane.update(cx, |pane, cx| pane.open_pr_form(window, cx));
        }
    }

    fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let panes = SidebarPanes::all(cx);
        // A pane that was unregistered (a mod turned off) lets its view go.
        self.pane_views
            .retain(|id, _| panes.iter().any(|p| &p.id == id));
        let active = self
            .sidebar_pane
            .clone()
            .filter(|id| panes.iter().any(|p| &p.id == id))
            .or_else(|| panes.first().map(|p| p.id.clone()));

        // Coqo's own tabs keep their whole titles. What does not fit the
        // sidebar's width goes into the "More" list at the strip's end, mod
        // panes first; the active pane always keeps its tab (#1012).
        let needs: Vec<_> = panes
            .iter()
            .map(|pane| pane_strip::Need {
                width: pane_need(pane, window, cx).as_f32(),
                from_mod: pane.from_mod,
            })
            .collect();
        let active_ix = active
            .as_ref()
            .and_then(|id| panes.iter().position(|p| &p.id == id));
        // The close button ends the strip (#1230).
        let avail = self.shown_sidebar_width(window, cx).as_f32()
            - (m.gap * 2.).as_f32()
            - SIDEBAR_CLOSE_BUTTON
            - 2.
            // Text widths are fractions of a pixel: a strip that fits to the pixel fits.
            + 0.5;
        let shown = pane_strip::split(
            &needs,
            active_ix,
            avail,
            SIDEBAR_TAB_GAP,
            SIDEBAR_MORE_BUTTON,
        );
        let overflow: Vec<_> = panes
            .iter()
            .zip(&shown)
            .filter(|(_, shown)| !**shown)
            .map(|(pane, _)| pane.clone())
            .collect();
        if overflow.is_empty() {
            self.more_panes_open = false;
        }

        let mut strip = div()
            .flex()
            .items_center()
            .gap(px(SIDEBAR_TAB_GAP))
            .px(m.gap)
            .py(px(6.))
            .border_b_1()
            .border_color(p.border.hsla());
        for pane in panes
            .iter()
            .zip(&shown)
            .filter(|(_, s)| **s)
            .map(|(p, _)| p)
        {
            let id = pane.id.clone();
            let selected = active.as_ref() == Some(&id);
            let badge = pane.badge.as_ref().and_then(|badge| badge(window, cx));
            strip = strip.child(
                tab_frame(
                    ElementId::Name(format!("sidebar-{id}").into()),
                    selected,
                    cx,
                )
                // Tighter than the dock's tabs: five of them fit a sidebar.
                .px(px(SIDEBAR_TAB_PAD))
                // The selected pane tab is a plain fill, no hairline.
                .when(selected, |t| {
                    t.border_color(coqo_ui::gpui::transparent_black())
                })
                .relative()
                .gap_0()
                // An icon tab is a square icon button.
                .when(pane.icon.is_some(), |t| {
                    t.w(m.icon_button).px_0().justify_center()
                })
                // An icon, the title in the tooltip; a pane with no icon (a
                // mod's) shows its title.
                .map(|tab| match pane.icon {
                    Some(glyph) => tab.child(icon(
                        glyph,
                        px(SIDEBAR_TAB_ICON),
                        if selected { p.text } else { p.text_muted }.hsla(),
                    )),
                    None => tab.child(pane.title.clone()),
                })
                .children(badge)
                .test_support()
                .cursor_pointer()
                .tooltip({
                    let title = pane.title.clone();
                    move |_, cx| tooltip(title.clone(), cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.select_pane(id.clone(), cx))),
            );
        }
        if !overflow.is_empty() {
            strip = strip.child(self.more_panes(&overflow, cx));
        }

        // The pane tab strip is the header's only row; the close button
        // ends it, in the sidebar's top-right corner (#1230).
        let strip = strip
            .child(div().flex_1())
            .child(self.close_sidebar_button(cx));
        let content = active.and_then(|id| self.pane_view(&id, window, cx));

        panel(p.panel_raised, cx)
            .id("sidebar")
            .test_support()
            .on_drag_move(
                cx.listener(|this, e: &DragMoveEvent<DraggedChatsEdge>, _, cx| {
                    this.resize_chats(e, cx)
                }),
            )
            .w(self.shown_sidebar_width(window, cx))
            .flex_none()
            .child(strip)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .px(m.gap)
                    .children(content),
            )
            .child(
                edge(
                    "sidebar-chats-handle",
                    Axis::Height,
                    CHATS_GRIP,
                    DraggedChatsEdge,
                )
                .test_support(),
            )
            .child(
                div()
                    .id("sidebar-chats-box")
                    .test_support()
                    .flex()
                    .flex_col()
                    .flex_none()
                    // A hairline over Chats and 8 px under it, as the boards.
                    .border_t_1()
                    .border_color(p.border.hsla())
                    .pt(m.gap)
                    .px(m.gap)
                    .pb(CHATS_PAD_BOTTOM)
                    .when_some(self.chats_height, |d, h| {
                        d.h(h + CHATS_PAD_BOTTOM).overflow_y_scroll()
                    })
                    .child(chat::list::render_section(
                        self.dock.downgrade(),
                        window,
                        cx,
                    )),
            )
            .into_any_element()
    }
}

impl Shell {
    /// The "More" button at the end of the tab strip and, when it is open,
    /// the list of the panes that did not fit, hung under it (#1012).
    fn more_panes(
        &self,
        overflow: &[coqo_ui::slots::SidebarPane],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let open = self.more_panes_open;
        let button = tab_frame("sidebar-more", open, cx)
            .px(px(SIDEBAR_TAB_PAD))
            .gap(px(2.))
            .child("More")
            .child(icon(Icon::ChevronDown, px(12.), p.text_muted.hsla()))
            .test_support()
            .cursor_pointer()
            .tooltip(|_, cx| tooltip("More panes", cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.more_panes_open = !this.more_panes_open;
                cx.notify();
            }));
        let mut anchor = div().relative().flex_none().child(button);
        if open {
            let rows = overflow.iter().map(|pane| {
                let id = pane.id.clone();
                let title = pane.title.clone();
                coqo_ui::widgets::menu_item(
                    ElementId::Name(format!("sidebar-more-{id}").into()),
                    cx,
                )
                .test_support()
                .mx_0()
                .text_color(p.text.hsla())
                .overflow_hidden()
                .text_ellipsis()
                .tooltip({
                    let title = title.clone();
                    move |_, cx| tooltip(title.clone(), cx)
                })
                .child(title)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.more_panes_open = false;
                    this.select_pane(id.clone(), cx);
                    cx.notify();
                }))
            });
            let card = coqo_ui::popup::dropdown("sidebar-more-list", cx)
                .test_support()
                .min_w(px(160.))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    if this.more_panes_open {
                        this.more_panes_open = false;
                        cx.notify();
                    }
                }))
                .children(rows);
            // Right-aligned under the button, over the content below.
            anchor = anchor.child(
                deferred(div().absolute().top_full().right_0().mt(px(4.)).child(card))
                    .with_priority(4),
            );
        }
        anchor.into_any_element()
    }

    /// The cross that closes the sidebar, at the end of its pane tab strip
    /// (as the board). The rail's sidebar button opens it again.
    fn close_sidebar_button(&self, cx: &mut Context<Self>) -> AnyElement {
        icon_button_sized("sidebar-close", Icon::X, ButtonSize::Compact, cx)
            .tooltip(|_, cx| tooltip("Hide sidebar", cx))
            .on_click(cx.listener(|this, _, _, cx| this.set_sidebar_collapsed(true, cx)))
            .test_support()
            .into_any_element()
    }
}

/// The width a pane's tab takes in the strip: its icon, or its title in the
/// semibold the selected tab uses, the padding and the 1 px border on each
/// side, and room for a badge.
fn pane_need(pane: &coqo_ui::slots::SidebarPane, window: &Window, cx: &App) -> Pixels {
    use coqo_ui::gpui::{FontWeight, TextRun};
    let m = &cx.tokens().metrics;
    if pane.icon.is_some() {
        return m.icon_button;
    }
    let content = {
        let mut run: TextRun = window.text_style().to_run(pane.title.len());
        run.font.weight = FontWeight::SEMIBOLD;
        window
            .text_system()
            .shape_line(pane.title.clone(), m.text_sm, &[run], None)
            .width
    };
    content + px(2. * SIDEBAR_TAB_PAD + 2.)
}

/// The width the sidebar's tab strip needs to show every tab whole (see
/// [`pane_need`]), at most [`SIDEBAR_MAX`].
fn sidebar_fit(window: &Window, cx: &App) -> Pixels {
    let t = cx.tokens();
    let m = &t.metrics;
    let panes = SidebarPanes::all(cx);
    let mut need = px(0.);
    // Coqo's own panes; a mod's overflow into More instead of widening it.
    for pane in panes.iter().filter(|p| !p.from_mod) {
        need += pane_need(pane, window, cx);
    }
    // The strip's own gaps (4 px) and its padding, the close button and the
    // panel's border.
    need += px(SIDEBAR_TAB_GAP)
        * panes
            .iter()
            .filter(|p| !p.from_mod)
            .count()
            .saturating_sub(1) as f32
        + m.gap * 2.
        + px(SIDEBAR_CLOSE_BUTTON)
        + px(2.);
    need.min(SIDEBAR_MAX)
}

fn region(id: &'static str, el: Div) -> AnyElement {
    el.id(id).test_support().into_any_element()
}

/// The rows of the plus button on every tab strip: a new chat, terminal or
/// scratch file, through the actions the palette has (#1311).
fn new_tab_menu() -> Vec<coqo_ui::dock::NewTabEntry> {
    use coqo_ui::dock::NewTabEntry;
    fn entry(
        id: &'static str,
        label: &'static str,
        icon: Icon,
        action: impl Fn() -> Box<dyn coqo_ui::gpui::Action> + 'static,
    ) -> NewTabEntry {
        NewTabEntry {
            id,
            label: label.into(),
            icon,
            run: Rc::new(move |window, cx| {
                let action = action();
                commands::hint::dispatched(action.as_ref(), window, cx);
                window.dispatch_action(action, cx);
            }),
        }
    }
    vec![
        entry("chat", "New chat", Icon::MessageCircle, || {
            Box::new(chat::NewChat)
        }),
        entry("terminal", "New terminal", Icon::Terminal, || {
            Box::new(crate::terminal::NewTerminal)
        }),
        entry("scratch", "New scratch file", Icon::FileText, || {
            Box::new(files::scratch::NewScratchFile)
        }),
    ]
}

/// A dock showing `layout` (or empty), with the workbench's empty state and
/// new-tab behaviour.
fn new_dock(layout: Option<&WorkbenchLayout>, window: &mut Window, cx: &mut App) -> Entity<Dock> {
    cx.new(|cx| {
        let mut dock = match layout {
            Some(layout) => Dock::restore(layout.dock.clone(), window, cx),
            None => Dock::new(cx),
        };
        dock.set_empty_state(empty_state);
        dock.set_new_tab(|_, cx| welcome::new(cx));
        dock.set_corner_items(corner_items);
        dock.set_new_tab_menu(new_tab_menu());
        dock
    })
}

/// The Pull requests place's dock showing `layout` (or empty): the
/// workbench's dock, with the window's controls at the end of its
/// top-right strip, and its own empty state.
fn new_place_dock(
    layout: Option<&WorkbenchLayout>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Dock> {
    cx.new(|cx| {
        let mut dock = match layout {
            Some(layout) => Dock::restore(layout.dock.clone(), window, cx),
            None => Dock::new(cx),
        };
        dock.set_empty_state(place_empty_state);
        dock.set_new_tab(|_, cx| welcome::new(cx));
        dock.set_corner_items(corner_items);
        dock.set_new_tab_menu(new_tab_menu());
        dock
    })
}

/// `dock` as the place's saved layout, `shown` or not (ADR 0063).
fn place_layout_of(dock: &Entity<Dock>, shown: bool, cx: &App) -> WorkbenchLayout {
    WorkbenchLayout {
        version: LAYOUT_VERSION,
        // The place has no sidebar; the format has the field.
        sidebar: SidebarLayout {
            width: cx.tokens().metrics.sidebar_width.as_f32(),
            pane: None,
            collapsed: None,
            chats_height: None,
        },
        dock: dock.read(cx).snapshot(cx),
        place_shown: shown,
    }
}

/// What the place shows with no tab open: the way back to the inbox.
fn place_empty_state(_: &mut Window, cx: &mut App) -> AnyElement {
    let t = cx.tokens();
    let p = &t.palette;
    div()
        .id("place-empty-state")
        .test_support()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(icon(Icon::GitPullRequest, px(28.), p.text_subtle.hsla()))
        .child(
            div()
                .text_size(t.metrics.text_title)
                .font_weight(FontWeight::SEMIBOLD)
                .child("No pull request open"),
        )
        .child(
            div()
                .text_color(p.text_muted.hsla())
                .child("The inbox lists the pull requests that need you, on every account."),
        )
        .child(
            coqo_ui::widgets::button_frame(coqo_ui::widgets::ButtonKind::Primary, false, cx)
                .id("place-empty-inbox")
                .test_support()
                .mt(px(4.))
                .child("Show the inbox")
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(inbox::ShowInbox), cx);
                }),
        )
        .into_any_element()
}

/// The command palette's top, under the window's padding and the worktree
/// strip: below the tab strip that holds its Commands button.
const PALETTE_TOP: Pixels = px(44.);

/// A click on the Commands button this soon after the palette closed is the
/// click that closed it, from outside: it must not open it again.
const PALETTE_REOPEN_GUARD: Duration = Duration::from_millis(250);

/// Below this strip width the slot items other than Run, the bolt and coqod's
/// control fold into a `⋯` menu.
pub const CORNER_FOLD_MIN: Pixels = px(440.);

/// The slot items that never fold: each is a small icon button with its
/// own popover (the Run button has its chevron too).
const CORNER_KEEP: [&str; 3] = ["run", "bolt", "daemon-status"];

/// What the dock draws at the end of its top-right strip: the Commands
/// button, the `TopBarStart` and `TopBarEnd` slot items, folded to fit
/// `width` (the strip's, at the last frame).
fn corner_items(width: Option<Pixels>, window: &mut Window, cx: &mut App) -> AnyElement {
    let fold = width.is_some_and(|w| w < CORNER_FOLD_MIN);
    let shell = Shell::of_window(window.window_handle(), cx);
    let more_open = shell.as_ref().is_some_and(|s| s.read(cx).corner_more_open);
    let mut items = Slots::render_with_ids(Slot::TopBarStart, window, cx);
    items.extend(Slots::render_with_ids(Slot::TopBarEnd, window, cx));
    let (kept, folded): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|(id, _)| !fold || CORNER_KEEP.contains(&id.as_ref()));
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());

    // Not a search field: the palette runs commands and opens things, so
    // the button is an icon (a prompt) at the size of its neighbours.
    let tip = match commands::keys_label(commands::OPEN_SEARCH, cx) {
        Some(keys) => format!("Commands ({keys})"),
        None => "Commands".to_owned(),
    };
    let search = icon_button_sized("commands-button", Icon::Terminal, ButtonSize::Normal, cx)
        .test_support()
        .on_click(|_, window, cx| {
            if let Some(shell) = Shell::of_window(window.window_handle(), cx) {
                shell.update(cx, |shell, cx| {
                    let just_closed = shell
                        .palette_closed_at
                        .is_some_and(|t| t.elapsed() < PALETTE_REOPEN_GUARD);
                    if shell.palette.is_none() && just_closed {
                        return;
                    }
                    commands::hint::clicked(commands::OPEN_SEARCH, window, cx);
                    shell.toggle_palette("", window, cx)
                });
            }
        })
        .tooltip(move |_, cx| tooltip(tip.clone(), cx));

    let more = (!folded.is_empty()).then(|| {
        let button = div()
            .id("corner-more")
            .test_support()
            .size(m.icon_button)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .rounded(m.radius_control)
            .cursor_pointer()
            .hover(|s| s.bg(p.surface.hsla()))
            .when(more_open, |d| d.bg(p.surface.hsla()))
            .tooltip(|_, cx| tooltip("More controls", cx))
            .children((0..3).map(|_| div().size(px(3.)).rounded_full().bg(p.text_muted.hsla())))
            .on_click(|_, window, cx| {
                if let Some(shell) = Shell::of_window(window.window_handle(), cx) {
                    shell.update(cx, |s, cx| {
                        s.corner_more_open = !s.corner_more_open;
                        cx.notify();
                    });
                }
            });
        let mut anchor = div().relative().flex_none().child(button);
        if more_open {
            let card = coqo_ui::popup::dropdown("corner-more-list", cx)
                .test_support()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(6.))
                .p(px(6.))
                .on_mouse_down_out(|_, window, cx| {
                    if let Some(shell) = Shell::of_window(window.window_handle(), cx) {
                        shell.update(cx, |s, cx| {
                            if s.corner_more_open {
                                s.corner_more_open = false;
                                cx.notify();
                            }
                        });
                    }
                })
                .children(folded.into_iter().map(|(_, el)| el));
            anchor = anchor.child(
                deferred(div().absolute().top_full().right_0().mt(px(4.)).child(card))
                    .with_priority(4),
            );
        }
        anchor
    });

    div()
        .id("top-bar")
        .test_support()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .child(search)
        .children(more)
        .children(kept.into_iter().map(|(_, el)| el))
        .into_any_element()
}

/// The room above and below the status bar: with its 20 px
/// (`status_bar_height`) the band under the panels is 28 px, as the boards
/// draw it.
const STATUS_BAND_PAD: Pixels = px(4.);

/// The status bar items that describe the window's workspace: absent while
/// it shows Pull requests, as in a window with no workspace (#1231).
const WORKSPACE_STATUS_ITEMS: [&str; 4] = ["branch", "problems", "intellisense", "nav-source"];

fn status_bar(pull_requests: bool, window: &mut Window, cx: &mut App) -> AnyElement {
    let items = |slot, window: &mut Window, cx: &mut App| -> Vec<AnyElement> {
        Slots::render_with_ids(slot, window, cx)
            .into_iter()
            .filter(|(id, _)| !(pull_requests && WORKSPACE_STATUS_ITEMS.contains(&id.as_ref())))
            .map(|(_, el)| el)
            .collect()
    };
    let start = items(Slot::StatusBarStart, window, cx);
    let end = items(Slot::StatusBarEnd, window, cx);
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    region(
        "status-bar",
        div()
            // One fixed height, so an item that comes and goes (a count, a
            // chip) never moves the bar (#1036).
            .h(m.status_bar_height)
            .mt(STATUS_BAND_PAD)
            .flex()
            .flex_none()
            .items_center()
            // As the boards: items start under the sidebar's content, 14 px
            // apart, in `text_subtle`.
            .gap(px(14.))
            .pl(m.rail_width + m.gap)
            .pr(px(8.))
            .text_size(m.text_xs)
            .text_color(p.text_subtle.hsla())
            .children(start)
            .child(div().flex_1())
            .children(end),
    )
}

/// The chrome items that exist before any mod does: the shortcut suggestion
/// (`commands::hint`). The problems count is `problems`; the git module
/// registers the status bar's `branch`, the intellisense module the ⚡ bolt.
fn register_builtin_slots(cx: &mut App) {
    Slots::register(
        cx,
        Slot::StatusBarEnd,
        "shortcut-hint",
        0,
        commands::hint::status_item,
    );
}

/// What an empty tab area shows: with a folder open, a button that starts
/// a chat there.
fn empty_state(window: &mut Window, cx: &mut App) -> AnyElement {
    let current = Workspaces::for_window(window, cx)
        .or_else(|| Workspaces::global(cx))
        .and_then(|w| w.read(cx).current().cloned());
    let has_folder = current.as_ref().is_some_and(|w| !w.roots.is_empty());
    let no_workspace = current.is_none();
    let home = current.is_some_and(|w| w.home);
    let t = cx.tokens();
    let p = &t.palette;
    let hint = if home {
        "Chats here can start and follow agents in any project's worktrees."
    } else if has_folder {
        "Chat with an agent or open a file."
    } else {
        "Open a folder to start a workspace, then chat with an agent or open a file."
    };
    div()
        .id("empty-state")
        .test_support()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(icon(Icon::MessageCircle, px(28.), p.text_subtle.hsla()))
        .when(!home, |el| {
            // With the sidebar folded, this says there is no workspace (#1163).
            let title = if no_workspace {
                "No workspace open"
            } else {
                "Nothing open yet"
            };
            el.child(
                div()
                    .id("empty-state-title")
                    .aria_label(title)
                    .test_support()
                    .text_size(t.metrics.text_title)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
        })
        .child(
            div()
                .id("empty-state-hint")
                .test_support()
                .text_color(p.text_muted.hsla())
                .child(hint),
        )
        .when(has_folder, |el| {
            el.child(
                coqo_ui::widgets::button_frame(coqo_ui::widgets::ButtonKind::Primary, false, cx)
                    .id("empty-state-new-chat")
                    .test_support()
                    .mt(px(4.))
                    .child(icon(Icon::Plus, px(13.), primary_text(cx)))
                    .child("New chat")
                    .on_click(|_, window, cx| {
                        commands::hint::dispatched(&chat::NewChat, window, cx);
                        window.dispatch_action(Box::new(chat::NewChat), cx);
                    }),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod switch_tests;

/// Renders the shell offscreen to PNGs for visual review against board 1.
/// Needs a GPU: `cargo test -p coqo -- --ignored shell_screenshots`.
/// Writes to `$COQO_SHOT_DIR` (default: the system temp dir).
#[cfg(test)]
mod screenshots {
    use std::rc::Rc;

    use coqo_ui::{
        Appearance,
        dock::{Edge, store::MemoryLayoutStore},
        gpui::{AppContext as _, size},
        test::render_offscreen,
    };

    use super::{DEFAULT_WORKSPACE, Shell};
    use crate::welcome;

    #[test]
    #[ignore = "needs a GPU; run manually"]
    fn shell_screenshots() {
        let dir = std::env::var_os("COQO_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        for split in [false, true] {
            for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
                let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
                    super::init(cx);
                    let store = Rc::new(MemoryLayoutStore::default());
                    cx.new(|cx| {
                        let shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                        if split {
                            shell.dock().update(cx, |dock, cx| {
                                dock.open_tab(welcome::new(cx), window, cx);
                                dock.split(Edge::Right, window, cx);
                                dock.split(Edge::Bottom, window, cx);
                            });
                        }
                        shell
                    })
                })
                .expect("offscreen render");
                let suffix = if split { "-split" } else { "" };
                let path = dir.join(format!("coqo-shell{suffix}-{name}.png"));
                image.save(&path).expect("save png");
                println!("wrote {}", path.display());
            }
        }
    }

    /// The pane strip with two mod panes in a narrow sidebar and More open
    /// (#1012). `COQO_SHOT_DIR=<dir> cargo test -p coqo --bin coqo -- --ignored pane_strip_screenshots`.
    #[test]
    #[ignore = "needs a GPU; run manually"]
    fn pane_strip_screenshots() {
        use coqo_ui::{
            gpui::{Context, IntoElement, Render, Window, div, px},
            slots::{SidebarPane, SidebarPanes},
        };
        struct Empty;
        impl Render for Empty {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let dir = std::env::var_os("COQO_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
            let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
                super::init(cx);
                for (ix, (id, title)) in [
                    ("mod:glance:recent", "Recent"),
                    ("mod:glance:todo", "Todo list"),
                ]
                .into_iter()
                .enumerate()
                {
                    SidebarPanes::register(
                        cx,
                        SidebarPane::new(id, title, 100 + ix as i32, |_, _, cx| {
                            cx.new(|_| Empty).into()
                        })
                        .from_mod(),
                    );
                }
                let store = Rc::new(MemoryLayoutStore::default());
                cx.new(|cx| {
                    let mut shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                    shell.sidebar_width = px(260.);
                    shell.more_panes_open = true;
                    shell
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("sidebar-pane-strip-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}
