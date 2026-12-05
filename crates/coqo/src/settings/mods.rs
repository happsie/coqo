// SPDX-License-Identifier: Apache-2.0

//! The Mods page of the Settings tab (issue #929, ADR 0055, board 8).
//!
//! A "Mods" heading with **Install mod**, then one card per installed mod:
//! name, a PROCESS badge, the on/off switch, the one-line description, the
//! permission chips (what it can change in sand, what it can read, what it
//! says it uses), the source line and, when it isn't running or off, its
//! state. **Turn on** first shows the consent dialog: what runs, verbatim,
//! and what the mod asks for. The page follows `mods/changes`.

use std::future::Future;
use std::pin::Pin;

use coqo_mods::Permission;
use coqo_protocol::methods::codes::MOD_CONSENT_MISMATCH;
use coqo_protocol::methods::mods::{
    self as mm, EnableParams, IdParams, InspectParams, InstallParams, LocalSource, ModConsent,
    ModContributions, ModInfo, ModPin, ModPlan, ModSource, ModState, ModsList, ProblemSeverity,
    RemoveParams,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, Context, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Task, Window, div, hsla,
        prelude::FluentBuilder as _, px,
    },
    popup,
    widgets::{Icon, TestSupportExt as _, icon, panel, spinner, tooltip},
};

use super::daemon_list::{self, DaemonList};
use super::page::{CustomPage, register_page, switch};
use super::widgets::{button, page_warn, warn};
use crate::daemon::{Daemon, DaemonError};

/// The page's id in the section list.
pub const PAGE: &str = "mods";

/// Register the page: after Language servers (38).
pub fn register(cx: &mut App) {
    register_page(
        cx,
        CustomPage::new(PAGE, "Mods", 40, |window, cx| {
            cx.new(|cx| ModsPage::new(window, cx)).into()
        }),
    );
}

// ---- what the cards and the dialog say -----------------------------------------

/// How a chip is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// It can change something: sand.
    Write,
    /// It can read something: neutral.
    Read,
    /// The author says so; Coqo can't check it.
    Declared,
}

/// One permission chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    /// A stable id: `workspace.write`, `network:host`.
    pub key: String,
    /// What the chip says.
    pub label: String,
    /// What it allows, in one line.
    pub tip: String,
    /// How it's drawn.
    pub tone: Tone,
}

/// The chip's words and its one line of what it allows for a permission id
/// of the manifest; a permission this Coqo doesn't know is shown by its id.
pub fn permission_text(id: &str) -> (String, String, Tone) {
    let Some(permission) = Permission::from_id(id) else {
        return (
            id.to_owned(),
            "A permission this version of Coqo doesn't know.".to_owned(),
            Tone::Read,
        );
    };
    let (label, tip) = match permission {
        Permission::WorkspaceRead => (
            "workspace files",
            "Read your workspaces' files, search them and find symbols.",
        ),
        Permission::GitRead => (
            "git",
            "Read git status, diffs, history, branches and blame.",
        ),
        Permission::AgentsRead => ("agent chats", "Read your agent chats."),
        Permission::EditorRead => (
            "open files and selection",
            "Read which files are open and what is selected.",
        ),
        Permission::Keychain => (
            "keychain",
            "Keep its own secrets in your keychain, under its own name.",
        ),
        Permission::EditsPropose => (
            "propose changes",
            "Propose changes to your files. You accept or reject each one.",
        ),
        Permission::WorkspaceWrite => (
            "change workspace files",
            "Create, change, rename and move to the trash files in your workspaces.",
        ),
        Permission::GitWrite => (
            "stage and commit",
            "Stage and unstage changes and commit what is staged.",
        ),
        Permission::QuestionsWrite => (
            "questions in your code",
            "Pin questions and notes to your code.",
        ),
        Permission::AlertsRaise => (
            "alerts",
            "Raise alerts in Coqo and in system notifications.",
        ),
    };
    let tone = if permission.is_write() {
        Tone::Write
    } else {
        Tone::Read
    };
    (label.to_owned(), tip.to_owned(), tone)
}

/// The chips of a mod's consent: what it can change first, then what it can
/// read, then what it says it uses.
pub fn chips(consent: &ModConsent) -> Vec<Chip> {
    let mut chips: Vec<Chip> = Vec::new();
    for tone in [Tone::Write, Tone::Read] {
        for id in &consent.coqo {
            let (label, tip, t) = permission_text(id);
            if t == tone {
                chips.push(Chip {
                    key: id.clone(),
                    label,
                    tip,
                    tone,
                });
            }
        }
    }
    let declared = "Declared by the mod; Coqo can't check it.";
    for host in &consent.network {
        chips.push(Chip {
            key: format!("network:{host}"),
            label: format!("network: {host}"),
            tip: format!("Says it uses the network at {host}. {declared}"),
            tone: Tone::Declared,
        });
    }
    if !consent.processes.is_empty() {
        chips.push(Chip {
            key: "processes".into(),
            label: "starts processes".into(),
            tip: format!(
                "Says it starts {}. {declared}",
                consent.processes.join(", ")
            ),
            tone: Tone::Declared,
        });
    }
    for path in &consent.files {
        chips.push(Chip {
            key: format!("files:{path}"),
            label: format!("files: {path}"),
            tip: format!("Says it uses {path}. {declared}"),
            tone: Tone::Declared,
        });
    }
    chips
}

/// `~/code/x` for a path in the user's home folder.
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home)
            if !home.is_empty() && path.strip_prefix(&home).is_some_and(|r| r.starts_with('/')) =>
        {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_owned(),
    }
}

/// The source line of a card: `local, unpinned · ~/code/x`, or for a pinned
/// git mod `github.com/acme/m · a1b2c3d` (#932 completes it).
pub fn source_line(source: &ModSource, pin: Option<&ModPin>) -> String {
    match source {
        ModSource::Local(l) => format!("local, unpinned · {}", tilde(&l.path)),
        ModSource::Git(g) => {
            let url = g
                .url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches(".git");
            match pin {
                Some(pin) => format!("{url} · {}", &pin.commit[..pin.commit.len().min(7)]),
                None => url.to_owned(),
            }
        }
    }
}

/// The command as it is run, verbatim: arguments with spaces quoted.
pub fn run_line(run: &[String]) -> String {
    run.iter()
        .map(|a| {
            if a.is_empty() || a.contains(char::is_whitespace) {
                format!("\"{a}\"")
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the card's switch shows on: the mod is turned on, whatever its
/// state is now. A mod that needs consent isn't.
pub fn is_on(state: ModState) -> bool {
    !matches!(state, ModState::Off | ModState::NeedsConsent)
}

// ---- the page ----------------------------------------------------------------------

/// What the consent dialog is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Install this source and turn it on.
    Install(ModSource),
    /// Turn on an installed mod.
    Enable(String),
}

/// The consent dialog: what a mod runs and asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    /// What "Turn on" does.
    pub target: Target,
    /// The mod's name.
    pub name: String,
    /// Its id.
    pub id: String,
    /// Its version.
    pub version: String,
    /// Where it comes from.
    pub source: ModSource,
    /// Its pin, for a git source.
    pub pin: Option<ModPin>,
    /// What it runs and asks for, and the hash "Turn on" sends.
    pub consent: ModConsent,
    /// What it adds.
    pub contributions: ModContributions,
    /// Why the last "Turn on" failed, or that the mod changed under the
    /// dialog.
    pub error: Option<String>,
    /// A "Turn on" is waiting for the daemon.
    pub busy: bool,
}

impl Dialog {
    /// The dialog for an installed mod; `None` when its manifest has errors.
    pub fn for_mod(info: &ModInfo) -> Option<Self> {
        Some(Self {
            target: Target::Enable(info.id.clone()),
            name: info.name.clone(),
            id: info.id.clone(),
            version: info.version.clone(),
            source: info.source.clone(),
            pin: info.pin.clone(),
            consent: info.consent.clone()?,
            contributions: info.contributions.clone(),
            error: None,
            busy: false,
        })
    }

    /// The dialog for what installing a source would do; `None` when the
    /// manifest has errors.
    pub fn for_plan(plan: &ModPlan) -> Option<Self> {
        let id = plan.id.clone()?;
        Some(Self {
            target: Target::Install(plan.source.clone()),
            name: plan.name.clone().unwrap_or_else(|| id.clone()),
            id,
            version: plan.version.clone().unwrap_or_default(),
            source: plan.source.clone(),
            pin: plan.pin.clone(),
            consent: plan.consent.clone()?,
            contributions: plan.contributions.clone(),
            error: None,
            busy: false,
        })
    }
}

/// The two-step Remove of one card.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Removing {
    id: String,
    /// "Also delete its data" is ticked.
    delete_data: bool,
}

type Loaded = Pin<Box<dyn Future<Output = Result<Dialog, String>>>>;

/// The Mods page.
pub struct ModsPage {
    list: DaemonList<ModsList>,
    /// The Install mod menu is open.
    menu: bool,
    /// The card whose overflow menu is open.
    more: Option<String>,
    removing: Option<Removing>,
    dialog: Option<Dialog>,
    /// Why an install, a switch or a remove failed.
    notice: Option<String>,
    _action: Option<Task<()>>,
    _subscriptions: Vec<coqo_ui::gpui::Subscription>,
}

impl ModsPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = daemon_list::on_reconnect(
            |this: &mut Self, cx| {
                this.follow(cx);
                this.fetch(cx);
            },
            cx,
        )
        .into_iter()
        .collect();
        let mut page = Self {
            list: DaemonList::new("the mods"),
            menu: false,
            more: None,
            removing: None,
            dialog: None,
            notice: None,
            _action: None,
            _subscriptions: subscriptions,
        };
        page.follow(cx);
        page.fetch(cx);
        page
    }

    /// The mods, as last fetched.
    pub fn mods(&self) -> &[ModInfo] {
        self.list.value.as_ref().map_or(&[], |l| &l.mods)
    }

    /// The consent dialog, when it is open.
    #[cfg(test)]
    pub fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }

    /// Show `list` without a daemon (tests).
    #[cfg(test)]
    pub fn set_for_tests(
        &mut self,
        list: ModsList,
        dialog: Option<Dialog>,
        cx: &mut Context<Self>,
    ) {
        self.list.value = Some(list);
        self.dialog = dialog;
        cx.notify();
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        self.list.fetch(
            |d| d.request::<mm::List>(mm::ListParams {}),
            |page: &mut Self| &mut page.list,
            cx,
        );
    }

    /// Each `mods/changes` event is a fetch.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.list
            .follow::<Self, mm::Changes>(mm::ListParams {}, |this, cx| this.fetch(cx), cx);
    }

    fn daemon(&mut self, cx: &mut Context<Self>) -> Option<coqo_ui::gpui::Entity<Daemon>> {
        let daemon = Daemon::global(cx);
        if daemon.is_none() {
            self.notice = Some(DaemonError::NotConnected.to_string());
            cx.notify();
        }
        daemon
    }

    /// Run `request`, list again, and put a failure in the notice.
    fn act<T: 'static>(
        &mut self,
        request: impl Future<Output = Result<T, DaemonError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.notice = Some(e.to_string());
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    // ---- install ----------------------------------------------------------------

    /// The OS folder picker, then [`Self::add_local`].
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        self.menu = false;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the mod's folder".into()),
        });
        self._action = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let path = path.display().to_string();
            let _ = this.update(cx, |this, cx| this.add_local(path, cx));
        }));
    }

    /// Inspect the folder `path` and show what installing it would do in the
    /// consent dialog.
    pub fn add_local(&mut self, path: String, cx: &mut Context<Self>) {
        self.menu = false;
        self.notice = None;
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let inspect = daemon.read(cx).request::<mm::Inspect>(InspectParams {
            source: ModSource::Local(LocalSource { path }),
        });
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = inspect.await;
            let _ = this.update(cx, |this, cx| {
                match result.map_err(|e| e.to_string()).and_then(plan_dialog) {
                    Ok(dialog) => this.dialog = Some(dialog),
                    Err(e) => this.notice = Some(e),
                }
                cx.notify();
            });
        }));
    }

    /// The dialog for `target` as the daemon has it now.
    fn load(&mut self, target: Target, cx: &mut Context<Self>) -> Option<Loaded> {
        let daemon = self.daemon(cx)?;
        let d = daemon.read(cx);
        Some(match target {
            Target::Install(source) => {
                let inspect = d.request::<mm::Inspect>(InspectParams { source });
                Box::pin(async move { plan_dialog(inspect.await.map_err(|e| e.to_string())?) })
            }
            Target::Enable(id) => {
                let list = d.request::<mm::List>(mm::ListParams {});
                Box::pin(async move {
                    let list = list.await.map_err(|e| e.to_string())?;
                    let info = list
                        .mods
                        .iter()
                        .find(|m| m.id == id)
                        .ok_or_else(|| format!("The mod {id} isn't installed any more."))?;
                    Dialog::for_mod(info).ok_or_else(|| problems_text(info))
                })
            }
        })
    }

    /// Open the consent dialog for an installed mod.
    fn review(&mut self, id: String, cx: &mut Context<Self>) {
        self.notice = None;
        self.more = None;
        let Some(load) = self.load(Target::Enable(id), cx) else {
            return;
        };
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(dialog) => this.dialog = Some(dialog),
                    Err(e) => this.notice = Some(e),
                }
                cx.notify();
            });
        }));
    }

    /// **Turn on** in the dialog: send the hash it showed. When the manifest
    /// changed since, the daemon refuses and the dialog loads again.
    pub fn turn_on(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.as_mut().filter(|d| !d.busy) else {
            return;
        };
        dialog.busy = true;
        dialog.error = None;
        let target = dialog.target.clone();
        let sha = dialog.consent.consent_sha256.clone();
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let d = daemon.read(cx);
        let request: Pin<Box<dyn Future<Output = Result<ModInfo, DaemonError>>>> = match &target {
            Target::Install(source) => Box::pin(d.request::<mm::Install>(InstallParams {
                source: source.clone(),
                enable: true,
                consent_sha256: Some(sha),
            })),
            Target::Enable(id) => Box::pin(d.request::<mm::Enable>(EnableParams {
                id: id.clone(),
                consent_sha256: sha,
            })),
        };
        cx.notify();
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let reload = match &result {
                Err(e) if e.code() == Some(MOD_CONSENT_MISMATCH) => this
                    .update(cx, |this, cx| this.load(target, cx))
                    .ok()
                    .flatten(),
                _ => None,
            };
            let reloaded = match reload {
                Some(load) => Some(load.await),
                None => None,
            };
            let _ = this.update(cx, |this, cx| {
                match (result, reloaded) {
                    (Ok(_), _) => this.dialog = None,
                    (Err(_), Some(Ok(mut fresh))) => {
                        fresh.error =
                            Some("The mod changed while you were reading. Review it again.".into());
                        this.dialog = Some(fresh);
                    }
                    (Err(e), reloaded) => {
                        let why = match reloaded {
                            Some(Err(why)) => why,
                            _ => e.to_string(),
                        };
                        if let Some(dialog) = this.dialog.as_mut() {
                            dialog.busy = false;
                            dialog.error = Some(why);
                        }
                    }
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    fn cancel_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        cx.notify();
    }

    // ---- the cards ----------------------------------------------------------------

    /// The switch: off turns it off; on turns it on straight away when the
    /// user agreed to this very manifest, and shows the dialog when not.
    pub fn toggle(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(info) = self.mods().iter().find(|m| m.id == id).cloned() else {
            return;
        };
        if is_on(info.state) {
            let Some(daemon) = self.daemon(cx) else {
                return;
            };
            let request = daemon
                .read(cx)
                .request::<mm::Disable>(IdParams { id: info.id });
            self.act(request, cx);
            return;
        }
        match info.consent.as_ref() {
            Some(consent) if consent.granted => {
                let Some(daemon) = self.daemon(cx) else {
                    return;
                };
                let request = daemon.read(cx).request::<mm::Enable>(EnableParams {
                    id: info.id,
                    consent_sha256: consent.consent_sha256.clone(),
                });
                self.act(request, cx);
            }
            Some(_) => self.review(info.id, cx),
            None => self.notice = Some(problems_text(&info)),
        }
        cx.notify();
    }

    /// **Remove** of the second step.
    pub fn remove(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.removing.take() else {
            return;
        };
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<mm::Remove>(RemoveParams {
            id: r.id,
            keep_data: !r.delete_data,
        });
        self.act(request, cx);
        cx.notify();
    }

    fn chip(&self, id: &str, chip: &Chip, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let tip = chip.tip.clone();
        let base = div()
            .id(SharedString::from(format!("{id}-{}", chip.key)))
            .test_support()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(8.))
            .text_size(t.metrics.text_label)
            .child(chip.label.clone());
        let base = match chip.tone {
            Tone::Write => base
                .bg(p.surface.mix(p.sand, 0.18).hsla())
                .text_color(p.sand.hsla()),
            Tone::Read => base
                .bg(p.surface_strong.hsla())
                .text_color(p.text_muted.hsla()),
            Tone::Declared => base
                .bg(p.surface_strong.hsla())
                .text_color(p.text_subtle.hsla()),
        };
        base.tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .into_any_element()
    }

    fn card(&self, m: &ModInfo, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let on = is_on(m.state);
        let name_color = if m.state == ModState::Off {
            p.text_muted.hsla()
        } else {
            p.text.hsla()
        };
        let mod_id = m.id.clone();
        let switch = switch(id("switch"), on, cx)
            .test_support()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(mod_id.clone(), cx)));
        let badge = div()
            .id(id("badge"))
            .test_support()
            .px(px(7.))
            .py(px(1.))
            .rounded(px(7.))
            .text_size(t.metrics.text_label)
            .font_weight(FontWeight::BOLD)
            .bg(p.surface.mix(p.blue, 0.16).hsla())
            .text_color(p.blue.hsla())
            .child("PROCESS");
        // The card's actions live in this one overflow menu: #930 adds Show
        // log and Restart, and a mod's own settings (a later task) add a
        // "Settings" entry that opens that mod's section under its card.
        let more_open = self.more.as_deref() == Some(m.id.as_str());
        let mod_id = m.id.clone();
        let more = div()
            .relative()
            .child(
                div()
                    .id(id("more"))
                    .test_support()
                    .px(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_color(p.text_muted.hsla())
                    .hover(|d| d.bg(p.surface.hsla()))
                    .tooltip(|_, cx| tooltip("More", cx))
                    .child("⋯")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.more = if this.more.as_deref() == Some(mod_id.as_str()) {
                            None
                        } else {
                            Some(mod_id.clone())
                        };
                        cx.notify();
                    })),
            )
            .when(more_open, |d| {
                let mod_id = m.id.clone();
                d.child(popup::below(
                    popup::dropdown(id("more-menu"), cx)
                        .test_support()
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.more = None;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .id(id("remove"))
                                .test_support()
                                .px(px(10.))
                                .py(px(5.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .text_size(t.metrics.text_sm)
                                .text_color(p.rose.hsla())
                                .hover(|d| d.bg(p.surface.hsla()))
                                .child("Remove")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.more = None;
                                    this.removing = Some(Removing {
                                        id: mod_id.clone(),
                                        delete_data: false,
                                    });
                                    cx.notify();
                                })),
                        ),
                ))
            });
        let title = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .id(id("name"))
                    .test_support()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(name_color)
                    .child(m.name.clone()),
            )
            .child(badge)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .id(id("version"))
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(m.version.clone()),
            )
            .child(switch)
            .child(more);
        let description = m.description.clone().map(|text| {
            let full = text.clone();
            div()
                .id(id("description"))
                .test_support()
                .truncate()
                .text_size(t.metrics.text_sm)
                .text_color(p.text_muted.hsla())
                .tooltip(move |_, cx| tooltip(full.clone(), cx))
                .child(text)
        });
        let chips = m.consent.as_ref().map(chips).unwrap_or_default();
        let chip_row = (!chips.is_empty()).then(|| {
            div()
                .id(id("chips"))
                .test_support()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(
                    chips
                        .iter()
                        .map(|c| self.chip(&format!("mod-chip-{}", m.id), c, cx)),
                )
        });
        let source = source_line(&m.source, m.pin.as_ref());
        let source_full = source.clone();
        let source_row = div()
            .id(id("source"))
            .test_support()
            .truncate()
            .text_size(t.metrics.text_xs)
            .text_color(p.text_subtle.hsla())
            .tooltip(move |_, cx| tooltip(source_full.clone(), cx))
            .child(source);
        let state_row = self.state_row(m, cx);
        let problems: Vec<AnyElement> = m
            .problems
            .iter()
            .map(|pr| {
                let text = if pr.field.is_empty() {
                    pr.message.clone()
                } else {
                    format!("{}: {}", pr.field, pr.message)
                };
                match pr.severity {
                    ProblemSeverity::Error => warn(cx).child(text).into_any_element(),
                    ProblemSeverity::Warning => div()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.sand.hsla())
                        .child(text)
                        .into_any_element(),
                }
            })
            .collect();
        let confirm = self
            .removing
            .as_ref()
            .filter(|r| r.id == m.id)
            .map(|r| self.remove_confirm(m, r, cx));
        div()
            .id(id("card"))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(16.))
            .py(px(14.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .child(title)
            .children(description)
            .children(chip_row)
            .child(source_row)
            .children(state_row)
            .when(!problems.is_empty(), |d| {
                d.child(
                    div()
                        .id(id("problems"))
                        .test_support()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(problems),
                )
            })
            .children(confirm)
            .into_any_element()
    }

    /// The state of a mod that is neither running nor off.
    fn state_row(&self, m: &ModInfo, cx: &Context<Self>) -> Option<AnyElement> {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let reason = |fallback: &str| m.message.clone().unwrap_or_else(|| fallback.to_owned());
        let line = |text: String, color| {
            let full = text.clone();
            div()
                .id(id("state"))
                .test_support()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(t.metrics.text_sm)
                .text_color(color)
                .tooltip(move |_, cx| tooltip(full.clone(), cx))
                .child(text)
        };
        let row = div().flex().items_center().gap(px(8.));
        Some(match m.state {
            ModState::Off | ModState::Running => return None,
            ModState::Starting => row
                .child(spinner(id("spinner"), px(14.), p.sand.hsla()))
                .child(line("Starting…".into(), p.text_muted.hsla()))
                .into_any_element(),
            ModState::Stopped => row
                .child(line("Stopped".into(), p.text_muted.hsla()))
                .into_any_element(),
            ModState::Crashed => row
                .child(icon(Icon::CircleAlert, px(14.), p.rose.hsla()))
                .child(line(
                    format!("Crashed: {}", reason("no reason given")),
                    p.rose.hsla(),
                ))
                .into_any_element(),
            ModState::Failed => row
                .child(icon(Icon::CircleAlert, px(14.), p.rose.hsla()))
                .child(line(
                    format!("Can't start: {}", reason("see the problems")),
                    p.rose.hsla(),
                ))
                .into_any_element(),
            ModState::NeedsConsent => {
                let mod_id = m.id.clone();
                let has_consent = m.consent.is_some();
                row.child(line(
                    reason("What it runs or may do changed since you agreed."),
                    p.sand.hsla(),
                ))
                .when(has_consent, |d| {
                    d.child(button(id("review"), "Review", true, cx).on_click(
                        cx.listener(move |this, _, _, cx| this.review(mod_id.clone(), cx)),
                    ))
                })
                .into_any_element()
            }
        })
    }

    fn remove_confirm(&self, m: &ModInfo, r: &Removing, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let delete = r.delete_data;
        div()
            .id(id("remove-confirm"))
            .test_support()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(10.))
            .bg(p.panel.hsla())
            .text_size(t.metrics.text_sm)
            .child(div().flex_1().child(format!("Remove {}?", m.name)))
            .child(
                div()
                    .id(id("remove-data"))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_color(p.text_muted.hsla())
                    .child(
                        div()
                            .size(px(14.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(p.border_strong.hsla())
                            .when(delete, |d| d.bg(p.sage.hsla()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(delete, |d| {
                                d.child(icon(Icon::Check, px(10.), p.ground.hsla()))
                            }),
                    )
                    .child("Also delete its data")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(r) = this.removing.as_mut() {
                            r.delete_data = !r.delete_data;
                        }
                        cx.notify();
                    })),
            )
            .child(
                button(id("remove-go"), "Remove", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
            )
            .child(
                button(id("remove-cancel"), "Cancel", false, cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.removing = None;
                        cx.notify();
                    },
                )),
            )
            .into_any_element()
    }

    fn header(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let menu = self.menu;
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Mods"),
                    )
                    .child(
                        div()
                            .relative()
                            .child(
                                button("mod-install", "Install mod", true, cx).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.menu = !this.menu;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .when(menu, |d| {
                                d.child(popup::below(
                                    popup::dropdown("mod-install-menu", cx)
                                        .test_support()
                                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                            this.menu = false;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .id("mod-install-git")
                                                .test_support()
                                                .px(px(10.))
                                                .py(px(5.))
                                                .text_size(t.metrics.text_sm)
                                                .opacity(0.5)
                                                .tooltip(|_, cx| {
                                                    tooltip("Installing from git isn't available yet.", cx)
                                                })
                                                .child("From a git repository…"),
                                        )
                                        .child(
                                            div()
                                                .id("mod-install-local")
                                                .test_support()
                                                .px(px(10.))
                                                .py(px(5.))
                                                .rounded(px(8.))
                                                .cursor_pointer()
                                                .text_size(t.metrics.text_sm)
                                                .hover(|d| d.bg(p.surface.hsla()))
                                                .child("From a local folder (development)…")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.choose_folder(cx)
                                                })),
                                        ),
                                ))
                            }),
                    ),
            )
            .child(
                div()
                    .text_color(p.text_muted.hsla())
                    .child("Mods add tabs, panes and tools to Coqo. They run as programs on your machine, so each one asks before it starts."),
            )
            .into_any_element()
    }

    // ---- the consent dialog -------------------------------------------------------

    fn dialog_view(&self, d: &Dialog, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let chips = chips(&d.consent);
        let of = |tone: Tone| {
            chips
                .iter()
                .filter(move |c| c.tone == tone)
                .cloned()
                .collect::<Vec<_>>()
        };
        let (writes, reads, declared) = (of(Tone::Write), of(Tone::Read), of(Tone::Declared));
        let heading = |text: &'static str| {
            div()
                .mt(px(6.))
                .text_size(t.metrics.text_label)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_subtle.hsla())
                .child(text.to_uppercase())
        };
        let chip_row = |id: &'static str, list: &[Chip]| {
            div()
                .id(id)
                .test_support()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(list.iter().map(|c| self.chip("mod-consent-chip", c, cx)))
        };
        let meta = format!(
            "{} · {}{}",
            d.id,
            if d.version.is_empty() {
                "no version"
            } else {
                &d.version
            },
            ""
        );
        let c = &d.contributions;
        let mut adds: Vec<(String, String)> = Vec::new();
        let titles = |items: Vec<&str>| items.join(", ");
        if !c.tabs.is_empty() {
            adds.push((
                "Tabs".into(),
                titles(c.tabs.iter().map(|x| x.title.as_str()).collect()),
            ));
        }
        if !c.panes.is_empty() {
            adds.push((
                "Side menu panes".into(),
                titles(c.panes.iter().map(|x| x.title.as_str()).collect()),
            ));
        }
        if !c.commands.is_empty() {
            adds.push((
                "Commands".into(),
                titles(c.commands.iter().map(|x| x.title.as_str()).collect()),
            ));
        }
        if !c.status_items.is_empty() {
            adds.push(("Status items".into(), format!("{}", c.status_items.len())));
        }
        let line = |id: SharedString, label: String, text: String| {
            let full = text.clone();
            div()
                .id(id)
                .test_support()
                .flex()
                .gap(px(8.))
                .text_size(t.metrics.text_sm)
                .child(
                    div()
                        .flex_none()
                        .w(px(110.))
                        .text_color(p.text_muted.hsla())
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .id("mod-consent-text")
                        .truncate()
                        .tooltip(move |_, cx| tooltip(full.clone(), cx))
                        .child(text),
                )
        };
        let card = popup::popup("mod-consent-card", cx)
            .test_support()
            .w(px(560.))
            .max_w(relative_full())
            .gap(px(8.))
            .px(px(20.))
            .py(px(18.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Turn on {}?", d.name)),
            )
            .child(
                div()
                    .id("mod-consent-meta")
                    .test_support()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(meta),
            )
            .child(
                div()
                    .id("mod-consent-source")
                    .test_support()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(source_line(&d.source, d.pin.as_ref())),
            )
            .child(heading("It runs"))
            .child(
                div()
                    .id("mod-consent-run")
                    .test_support()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(9.))
                    .bg(p.ground.hsla())
                    .font_family(t.metrics.font_mono.clone())
                    .text_size(t.metrics.text_sm)
                    .child(run_line(&d.consent.run)),
            )
            .child(
                div()
                    .id("mod-consent-folder")
                    .test_support()
                    .truncate()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(format!("in {}", tilde(&d.consent.folder))),
            )
            .child(
                div()
                    .id("mod-consent-warning")
                    .test_support()
                    .text_size(t.metrics.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child("Runs as you. It can read and change your files and use the network like any program you start. Coqo only limits what it asks Coqo for."),
            )
            .when(!writes.is_empty(), |card| {
                card.child(heading("It can change"))
                    .child(chip_row("mod-consent-write", &writes))
                    .children(writes.iter().map(|c| {
                        div()
                            .text_size(t.metrics.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(format!("{}: {}", c.label, c.tip))
                    }))
            })
            .child(heading("It can read"))
            .child(if reads.is_empty() {
                div()
                    .id("mod-consent-read")
                    .test_support()
                    .text_size(t.metrics.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child("Nothing from Coqo.")
            } else {
                chip_row("mod-consent-read", &reads)
            })
            .when(!declared.is_empty(), |card| {
                card.child(heading("It says it uses"))
                    .child(chip_row("mod-consent-declared", &declared))
            })
            .when(!adds.is_empty() || !d.consent.tools.is_empty(), |card| {
                card.child(heading("It adds"))
            })
            .children(adds.into_iter().map(|(label, text)| {
                line(
                    SharedString::from(format!("mod-consent-adds-{label}")),
                    label,
                    text,
                )
            }))
            .children(d.consent.tools.iter().map(|tool| {
                line(
                    SharedString::from(format!("mod-consent-tool-{}", tool.name)),
                    "Tool for agents".into(),
                    format!("{}: {}", tool.name, tool.description),
                )
            }))
            .when_some(d.error.clone(), |card, e| {
                card.child(warn(cx).id("mod-consent-error").test_support().child(e))
            })
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("mod-consent-cancel", "Cancel", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_dialog(cx))),
                    )
                    .child(
                        button("mod-consent-turn-on", "Turn on", true, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.turn_on(cx))),
                    ),
            );
        div()
            .id("mod-consent")
            .test_support()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .bg(hsla(0., 0., 0., 0.45))
            .child(card)
            .into_any_element()
    }
}

fn relative_full() -> coqo_ui::gpui::Length {
    coqo_ui::gpui::relative(1.).into()
}

/// The dialog for a plan, or why it can't be installed.
fn plan_dialog(plan: ModPlan) -> Result<Dialog, String> {
    if plan.installed {
        return Err(format!(
            "{} is installed already.",
            plan.name.clone().or(plan.id.clone()).unwrap_or_default()
        ));
    }
    let errors: Vec<String> = plan
        .problems
        .iter()
        .filter(|p| p.severity == ProblemSeverity::Error)
        .map(|p| {
            if p.field.is_empty() {
                p.message.clone()
            } else {
                format!("{}: {}", p.field, p.message)
            }
        })
        .collect();
    Dialog::for_plan(&plan).ok_or_else(|| {
        format!(
            "This folder isn't a mod Coqo can load. {}",
            errors.join(" ")
        )
    })
}

/// The manifest's errors of a mod, as one line.
fn problems_text(info: &ModInfo) -> String {
    let errors: Vec<_> = info
        .problems
        .iter()
        .filter(|p| p.severity == ProblemSeverity::Error)
        .map(|p| p.message.as_str())
        .collect();
    if errors.is_empty() {
        format!("{} can't be turned on.", info.name)
    } else {
        format!("{} can't be turned on: {}", info.name, errors.join(" "))
    }
}

impl Render for ModsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = &t.palette;
        let cards: Vec<AnyElement> = self.mods().iter().map(|m| self.card(m, cx)).collect();
        let empty = !self.list.loading()
            && cards.is_empty()
            && self
                .list
                .value
                .as_ref()
                .is_some_and(|l| l.lock_problem.is_none());
        let lock = self
            .list
            .value
            .as_ref()
            .and_then(|l| l.lock_problem.clone());
        let dialog = self.dialog.as_ref().map(|d| self.dialog_view(d, cx));
        div()
            .id("settings-mods")
            .test_support()
            .relative()
            .size_full()
            .child(
                panel(p.panel, cx)
                    .id("settings-mods-scroll")
                    .size_full()
                    .px(px(18.))
                    .py(px(18.))
                    .gap(px(12.))
                    .overflow_y_scroll()
                    .child(self.header(cx))
                    .when_some(self.list.error.clone(), |d, error| {
                        d.child(
                            page_warn(cx)
                                .id("mod-page-error")
                                .test_support()
                                .child(error),
                        )
                    })
                    .when_some(lock, |d, problem| {
                        d.child(
                            page_warn(cx)
                                .id("mod-lock-problem")
                                .test_support()
                                .child(format!("The list of mods can't be read: {problem}")),
                        )
                    })
                    .when_some(self.notice.clone(), |d, notice| {
                        d.child(page_warn(cx).id("mod-notice").test_support().child(notice))
                    })
                    .when(self.list.loading(), |d| {
                        d.child(div().text_color(p.text_muted.hsla()).child("Loading…"))
                    })
                    .when(empty, |d| {
                        d.child(
                            div()
                                .id("mod-empty")
                                .test_support()
                                .text_color(p.text_muted.hsla())
                                .child("No mods installed."),
                        )
                    })
                    .children(cards),
            )
            .children(dialog)
    }
}

#[cfg(test)]
#[path = "mods_tests.rs"]
mod tests;
