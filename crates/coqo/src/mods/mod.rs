// SPDX-License-Identifier: Apache-2.0

//! Mods in the workbench (issue #930, ADR 0055 "UI integration"): a mod's
//! tabs, side menu panes, palette commands and status items.
//!
//! - [`Mods`]: the installed mods, following `mods/list` and
//!   `mods/changes`. For each mod that is on (any state but `off`) it
//!   registers the mod's panes (`mod:<id>:<pane>`, at `100 + order`),
//!   commands (`mod.<id>.<command>`, in the mod's name's category) and
//!   status items (`mod:<id>:<item>`, at `100 + order`, #934), and
//!   unregisters them when the mod is turned off or removed. It also
//!   follows `mods/statusItems`, what the running mods' items show.
//! - [`status`]: a status item, drawn from what its mod last set.
//! - [`surface::ModSurface`]: one view of a mod (a tab or a pane) for the
//!   window's workspace. It subscribes to `mods/view`, draws the tree with
//!   [`coqo_ui::modview::ModView`], and shows a clear state with a way out
//!   when the mod is loading, off, missing, crashed, failed or needs
//!   consent.
//! - [`tab::ModTab`]: the `mod` tab kind, saved as `{ mod, tab, params }`.
//!   Restoring always builds one, so a tab keeps its place in every state.
//! - [`log::ModLogTab`]: the `mod-log` tab kind, a mod's log, following.
//! - [`actions`]: what a click or a command's answer asks for, performed
//!   in the window it came from, within the rules (inside the workspace's
//!   roots, `http`/`https` only, the mod's own tabs and commands). A
//!   refused action does nothing but log and say so over the workbench.

pub mod actions;
pub mod log;
pub mod proposal;
pub mod status;
pub mod surface;
pub mod tab;

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::mods::{
    self as mm, ListParams, ModInfo, ModState, ModStatusContent, StatusSide,
};
use coqo_ui::{
    dock::register_tab_kind,
    gpui::{
        self, App, AppContext as _, Context, Entity, Global, InteractiveElement as _, SharedString,
        Subscription, Task,
    },
    slots::{SidebarPane, SidebarPanes, Slots},
};

use crate::{
    commands::Command,
    daemon::{Daemon, DaemonEvent},
    settings::daemon_list,
};

/// Run one of a mod's palette commands in this window.
///
/// Buildable from JSON (`{ mod, command }`, both optional) only because
/// GPUI counts an action as handled where the focus is, and so the palette
/// lists it, only when it can build one without arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = mods)]
pub struct RunModCommand {
    /// The mod's id.
    pub mod_id: String,
    /// The command's id in its manifest.
    pub command: String,
}

impl<'de> gpui::private::serde::Deserialize<'de> for RunModCommand {
    fn deserialize<D: gpui::private::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let text = |k: &str| {
            value
                .get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Ok(Self {
            mod_id: text("mod"),
            command: text("command"),
        })
    }
}

impl gpui::private::schemars::JsonSchema for RunModCommand {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "RunModCommand".into()
    }

    fn json_schema(
        _: &mut gpui::private::schemars::SchemaGenerator,
    ) -> gpui::private::schemars::Schema {
        gpui::private::schemars::json_schema!({
            "type": "object",
            "properties": {
                "mod": { "type": "string" },
                "command": { "type": "string" }
            }
        })
    }
}

/// The sidebar pane id of a mod's pane.
pub fn pane_id(mod_id: &str, pane: &str) -> String {
    format!("mod:{mod_id}:{pane}")
}

/// The command id of a mod's command, what `keybindings.toml` names.
pub fn command_id(mod_id: &str, command: &str) -> String {
    format!("mod.{mod_id}.{command}")
}

/// Register the tab kinds, the command handler and the app's [`Mods`].
/// Called by `shell::init`.
pub fn init(cx: &mut App) {
    register_tab_kind(cx, tab::KIND, |state, window, cx| {
        Some(tab::restore(state, window, cx))
    });
    register_tab_kind(cx, log::KIND, |state, window, cx| {
        log::restore(state, window, cx)
    });
    register_tab_kind(cx, proposal::KIND, |state, window, cx| {
        Some(proposal::restore(state, window, cx))
    });
    crate::shell::window_actions::register(cx, "mods", |el, cx| {
        el.on_action(cx.listener(|_, action: &RunModCommand, window, cx| {
            if action.mod_id.is_empty() {
                return;
            }
            // Not inside the shell's update: running it may open tabs.
            let action = action.clone();
            window.defer(cx, move |window, cx| {
                actions::run_command(&action.mod_id, &action.command, window, cx)
            });
        }))
    });
    if !cx.has_global::<GlobalMods>() {
        let mods = cx.new(Mods::new);
        cx.set_global(GlobalMods(mods));
    }
}

struct GlobalMods(Entity<Mods>);

impl Global for GlobalMods {}

/// What a mod registered in the workbench, to see what changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Contributed {
    /// Pane id → (title, order).
    panes: HashMap<String, (String, i32)>,
    /// Command id → (title, category).
    commands: HashMap<String, (String, String)>,
    /// Status item slot id → (side, order).
    status_items: HashMap<String, (StatusSide, i32)>,
}

/// The installed mods, as the daemon lists them, and what the ones that are
/// on add to the workbench. See the module docs.
pub struct Mods {
    list: Vec<ModInfo>,
    /// The first list answered.
    loaded: bool,
    /// What is registered now, by mod.
    registered: HashMap<String, Contributed>,
    /// What the running mods' status items show, by (mod, item).
    /// An entry with a `workspace` is that workspace's; one with an empty
    /// text hides the item there.
    status: HashMap<(String, String, Option<String>), ModStatusContent>,
    _fetch: Option<Task<()>>,
    _follow: Option<Task<()>>,
    _status: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for Mods {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mods")
            .field("mods", &self.list.len())
            .field("registered", &self.registered.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Mods {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| match event {
                DaemonEvent::Connected => {
                    this.follow(cx);
                    this.follow_status(cx);
                    this.fetch(cx);
                }
                DaemonEvent::Disconnected => {
                    this._follow = None;
                    this._status = None;
                    // What they showed may be stale by the time it is back.
                    this.set_status(Vec::new(), cx);
                }
            }));
        }
        let mut mods = Self {
            list: Vec::new(),
            loaded: false,
            registered: HashMap::new(),
            status: HashMap::new(),
            _fetch: None,
            _follow: None,
            _status: None,
            _subscriptions: subscriptions,
        };
        mods.follow(cx);
        mods.follow_status(cx);
        mods.fetch(cx);
        mods
    }

    /// The app's mods, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<Mods>> {
        cx.try_global::<GlobalMods>().map(|g| g.0.clone())
    }

    /// Mod `id`, as last listed.
    pub fn get(&self, id: &str) -> Option<&ModInfo> {
        self.list.iter().find(|m| m.id == id)
    }

    /// Mod `id` of the app's [`Mods`].
    pub fn info(id: &str, cx: &App) -> Option<ModInfo> {
        Self::global(cx)?.read(cx).get(id).cloned()
    }

    #[cfg(test)]
    /// Whether the first list answered.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = daemon_list::connected(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<mm::List>(ListParams {});
        self._fetch = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(list) => this.set_list(list.mods, cx),
                Err(e) => eprintln!("coqo: couldn't list the mods: {e}"),
            })
            .ok();
        }));
    }

    /// What item `item` of mod `mod_id` shows in a window on `workspace`
    /// (`None`: no workspace); `None` when nothing. The workspace's own
    /// value wins over the global one, and an empty one hides the item.
    pub fn status(
        &self,
        mod_id: &str,
        item: &str,
        workspace: Option<&str>,
    ) -> Option<&ModStatusContent> {
        let get = |ws: Option<&str>| {
            self.status
                .get(&(mod_id.to_owned(), item.to_owned(), ws.map(str::to_owned)))
        };
        workspace
            .and_then(|ws| get(Some(ws)))
            .or_else(|| get(None))
            .filter(|c| !c.text.is_empty())
    }

    /// Follow `mods/statusItems`: each event is the whole set.
    fn follow_status(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = daemon_list::connected(cx) else {
            return;
        };
        let subscribe = daemon.read(cx).subscribe::<mm::StatusItems>(ListParams {});
        self._status = Some(cx.spawn(async move |this, cx| {
            let mut events = match subscribe.await {
                Ok(events) => events,
                Err(e) => {
                    eprintln!("coqo: couldn't follow the mods' status items: {e}");
                    return;
                }
            };
            while let Some(Ok(set)) = events.next().await {
                if this
                    .update(cx, |this, cx| this.set_status(set.items, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Show `items` in the status items.
    pub fn set_status(&mut self, items: Vec<ModStatusContent>, cx: &mut Context<Self>) {
        let status: HashMap<_, _> = items
            .into_iter()
            .map(|i| ((i.mod_id.clone(), i.item.clone(), i.workspace.clone()), i))
            .collect();
        if status == self.status {
            return;
        }
        self.status = status;
        cx.notify();
        cx.refresh_windows();
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        if let Some(task) =
            daemon_list::follow::<Self, mm::Changes>(ListParams {}, |this, cx| this.fetch(cx), cx)
        {
            self._follow = Some(task);
        }
    }

    /// Show `list`: register what the mods that are on add, unregister
    /// the rest.
    pub fn set_list(&mut self, list: Vec<ModInfo>, cx: &mut Context<Self>) {
        self.list = list;
        self.loaded = true;
        self.sync(cx);
        cx.notify();
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let wanted: HashMap<String, Contributed> = self
            .list
            .iter()
            .filter(|m| m.state != ModState::Off)
            .map(|m| (m.id.clone(), contributed(m)))
            .collect();
        if wanted == self.registered {
            return;
        }
        let old = std::mem::take(&mut self.registered);
        let mut gone_panes: HashSet<&String> = old.values().flat_map(|c| c.panes.keys()).collect();
        let mut gone_commands: HashSet<&String> =
            old.values().flat_map(|c| c.commands.keys()).collect();
        for (mod_id, c) in &wanted {
            let before = old.get(mod_id);
            for (id, (title, order)) in &c.panes {
                gone_panes.remove(id);
                if before.and_then(|b| b.panes.get(id)) == Some(&(title.clone(), *order)) {
                    continue;
                }
                let pane = id.rsplit(':').next().unwrap_or_default().to_owned();
                let mod_id = mod_id.clone();
                SidebarPanes::register(
                    cx,
                    SidebarPane::new(id.clone(), title.clone(), *order, move |_, window, cx| {
                        let target = surface::ViewTarget::pane(&mod_id, &pane);
                        cx.new(|cx| surface::ModSurface::new(target, window, cx))
                            .into()
                    })
                    .from_mod(),
                );
            }
            for id in c.commands.keys() {
                gone_commands.remove(id);
            }
        }
        for id in gone_panes {
            SidebarPanes::unregister(cx, id);
        }
        let mut gone_items: HashSet<&String> =
            old.values().flat_map(|c| c.status_items.keys()).collect();
        for (mod_id, c) in &wanted {
            for (id, &(side, order)) in &c.status_items {
                gone_items.remove(id);
                if old.get(mod_id).and_then(|b| b.status_items.get(id)) == Some(&(side, order)) {
                    continue;
                }
                let item = id
                    .strip_prefix(&format!("mod:{mod_id}:"))
                    .unwrap_or_default()
                    .to_owned();
                let mod_id = mod_id.clone();
                Slots::register(
                    cx,
                    status::slot(side),
                    id.clone(),
                    order,
                    move |window, cx| status::render(&mod_id, &item, window, cx),
                );
            }
        }
        for id in gone_items {
            Slots::unregister(cx, id);
        }
        let gone_commands: Vec<String> = gone_commands.into_iter().cloned().collect();
        crate::commands::registry::unregister(cx, gone_commands.iter().map(String::as_str));
        let mut added = Vec::new();
        for (mod_id, c) in &wanted {
            for (id, (title, category)) in &c.commands {
                if old.get(mod_id).and_then(|b| b.commands.get(id))
                    == Some(&(title.clone(), category.clone()))
                {
                    continue;
                }
                let command = id
                    .strip_prefix(&format!("mod.{mod_id}."))
                    .unwrap_or_default()
                    .to_owned();
                added.push(Command::new(
                    id.clone(),
                    title.clone(),
                    category.clone(),
                    RunModCommand {
                        mod_id: mod_id.clone(),
                        command,
                    },
                ));
            }
        }
        self.registered = wanted;
        if !added.is_empty() {
            crate::commands::register(cx, added);
        }
        cx.refresh_windows();
    }
}

/// What mod `m` adds to the workbench.
fn contributed(m: &ModInfo) -> Contributed {
    let c = &m.contributions;
    Contributed {
        panes: c
            .panes
            .iter()
            .map(|p| {
                (
                    pane_id(&m.id, &p.id),
                    (p.title.clone(), 100 + i32::try_from(p.order).unwrap_or(899)),
                )
            })
            .collect(),
        commands: c
            .commands
            .iter()
            .map(|cmd| {
                (
                    command_id(&m.id, &cmd.id),
                    (cmd.title.clone(), m.name.clone()),
                )
            })
            .collect(),
        status_items: c
            .status_items
            .iter()
            .map(|s| {
                (
                    status::item_id(&m.id, &s.id),
                    (s.side, 100 + i32::try_from(s.order).unwrap_or(899)),
                )
            })
            .collect(),
    }
}

/// The mod a reveal waits for: the next Mods page to draw scrolls to its
/// card.
#[derive(Default)]
struct PendingReveal(Option<String>);

impl Global for PendingReveal {}

/// Ask the next Mods page that draws to scroll to mod `id`'s card.
pub fn reveal_in_settings(id: &str, cx: &mut App) {
    cx.set_global(PendingReveal(Some(id.to_owned())));
}

/// The mod whose card a Mods page should scroll to, if it is `id`'s; taken.
pub fn take_reveal(present: impl Fn(&str) -> bool, cx: &mut App) -> Option<String> {
    let pending = cx.try_global::<PendingReveal>()?.0.clone()?;
    if !present(&pending) {
        return None;
    }
    cx.set_global(PendingReveal(None));
    Some(pending)
}

/// The name of mod `id`, or the id when it isn't listed.
pub fn name_of(id: &str, cx: &App) -> SharedString {
    Mods::info(id, cx).map_or_else(|| id.to_owned().into(), |m| m.name.into())
}

#[cfg(test)]
mod tests;
