// SPDX-License-Identifier: Apache-2.0

//! The Language servers page of the Settings tab (issue #452, ADR 0045).
//!
//! One line per server Coqo knows (name, state, the MANAGED or YOURS tag and
//! its buttons, a `⋯` menu past two; the confirm line, the progress bar and
//! problems are extra lines only while they apply): Not installed (with what Install would
//! fetch, from where and how big), Installing… with a progress bar, or the
//! version in use and whose it is: Coqo's (managed), the project's
//! (`node_modules/.bin`, `vendor/bin` in the window's workspace, #487) or
//! yours (your `lsp.<id>.command`, or on your PATH; yours always wins). Per row:
//! **Install**, **Cancel**, **Update** (a newer Coqo pins a newer
//! version), **Roll back** (to the version kept before) and **Remove**
//! (Coqo's copies only). Turning a language on in the ⚡ bolt or in
//! Intellisense installs its server the same way.

use coqo_protocol::methods::langservers::{
    self as lsm, ListParams, ListResult, ManagedServer, ServerParams,
};
use coqo_protocol::methods::lsp::CommandSource;
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, Context, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
        StatefulInteractiveElement, Styled as _, Subscription, Task, Window, deferred, div,
        prelude::FluentBuilder as _, px, relative,
    },
    popup,
    widgets::{TestSupportExt as _, panel, tooltip},
};

use super::daemon_list::{self, DaemonList};
use super::page::{CustomPage, register_page};
use super::widgets::{page_warn, small_button, warn};
use crate::daemon::{Daemon, DaemonError};
use crate::intellisense::bytes;

/// The page's id in the section list.
pub const PAGE: &str = "language-servers";

/// Register the page: after Intellisense (37), before the servers' command
/// settings (39).
pub fn register(cx: &mut App) {
    register_page(
        cx,
        CustomPage::new(PAGE, "Language servers", 38, |window, cx| {
            cx.new(|cx| LanguageServersPage::new(window, cx)).into()
        }),
    );
}

/// The row's status line: "Not installed", "Installing… 40%", "Installed
/// 1.63.0 · managed by Coqo", "Yours · on your PATH · /usr/bin/gopls".
pub fn status(s: &ManagedServer) -> String {
    if let Some(p) = &s.installing {
        return match p.percentage {
            Some(pc) => format!("Installing… {pc}%"),
            None => "Installing…".to_owned(),
        };
    }
    match &s.in_use {
        None if s.needs.is_some() => "Not found".to_owned(),
        None => "Not installed".to_owned(),
        Some(u) => match u.source {
            CommandSource::Managed => format!(
                "Installed {} · managed by Coqo",
                u.version.as_deref().unwrap_or("")
            ),
            CommandSource::User => format!("Yours · your setting · {}", u.path),
            CommandSource::Path => format!("Yours · on your PATH · {}", u.path),
            CommandSource::Known => format!("Yours · your own install · {}", u.path),
            CommandSource::Project => format!("In the project · {}", u.path),
        },
    }
}

/// What Install (or Update) fetches, said before it does: "Install
/// downloads kotlin-server-271.3588.0.tar.gz (358 MB) from https://…,
/// checked against its pinned SHA-256."
pub fn confirm(s: &ManagedServer) -> Option<String> {
    let offer = s.offer.as_ref()?;
    if s.blocked.is_some() || s.installing.is_some() {
        return None;
    }
    let verb = if s.in_use.is_none() {
        "Install"
    } else if s.update.is_some() {
        "Update"
    } else {
        return None;
    };
    let size = offer.bytes.map(|b| {
        if offer.approximate {
            format!("about {}", bytes(b))
        } else {
            bytes(b)
        }
    });
    Some(match offer.method.as_str() {
        "archive" => format!(
            "{verb} downloads {} ({}) from {}, checked against its pinned SHA-256.",
            offer.what,
            size.unwrap_or_else(|| "size unknown".into()),
            offer.from
        ),
        "npm" => format!(
            "{verb} runs your npm to fetch {}@{} from the npm registry{}, without running its install scripts.",
            offer.what,
            offer.version,
            size.map(|s| format!(", {s}")).unwrap_or_default()
        ),
        "pip" => format!(
            "{verb} runs your uv (or Python's pip) to fetch {} {} from PyPI{}, into a virtualenv of Coqo's own, each wheel checked against its pinned SHA-256.",
            offer.what,
            offer.version,
            size.map(|s| format!(", {s}")).unwrap_or_default()
        ),
        _ => format!(
            "{verb} runs your Go to build {}@{} from the Go module proxy{}.",
            offer.what,
            offer.version,
            size.map(|s| format!(", {s}")).unwrap_or_default()
        ),
    })
}

/// For a server Coqo never installs and that isn't found: what it needs and
/// where Coqo looked (#515).
pub fn searched(s: &ManagedServer) -> Option<String> {
    let needs = s.needs.as_ref().filter(|_| s.in_use.is_none())?;
    let mut text = needs.label.clone();
    if !s.tried.is_empty() {
        text.push_str(". Looked in: ");
        text.push_str(&s.tried.join("; "));
        text.push('.');
    }
    Some(text)
}

/// The row's buttons, by id suffix: `choose` (a server you bring that isn't
/// found), `install`, `cancel`, `update`, `rollback`, `remove`.
pub fn actions(s: &ManagedServer) -> Vec<&'static str> {
    if s.installing.is_some() {
        return vec!["cancel"];
    }
    let mut out = Vec::new();
    if s.needs.is_some() && s.in_use.is_none() {
        out.push("choose");
    }
    let managed = s
        .in_use
        .as_ref()
        .is_some_and(|u| u.source == CommandSource::Managed);
    if s.in_use.is_none() && s.offer.is_some() && s.blocked.is_none() {
        out.push("install");
    }
    if s.update.is_some() && s.blocked.is_none() {
        out.push("update");
    }
    if managed && s.previous.is_some() {
        out.push("rollback");
    }
    if !s.installed.is_empty() {
        out.push("remove");
    }
    out
}

/// How many buttons a row shows; the rest go in its `⋯` menu.
const VISIBLE_ACTIONS: usize = 2;

/// The row's actions split into the buttons on the line and the ones in the
/// `⋯` menu (only when more than two apply).
pub fn split_actions(actions: Vec<&'static str>) -> (Vec<&'static str>, Vec<&'static str>) {
    if actions.len() <= VISIBLE_ACTIONS {
        return (actions, Vec::new());
    }
    let menu = actions[VISIBLE_ACTIONS..].to_vec();
    (actions[..VISIBLE_ACTIONS].to_vec(), menu)
}

fn label(action: &str) -> &'static str {
    match action {
        "install" => "Install",
        "cancel" => "Cancel",
        "update" => "Update",
        "rollback" => "Roll back",
        "choose" => "Choose…",
        _ => "Remove",
    }
}

/// The Language servers page. See the module docs.
pub struct LanguageServersPage {
    /// The window's workspace: its projects' own servers are in use there.
    workspace: Option<WorkspaceId>,
    /// The servers, and why the page couldn't do something.
    list: DaemonList<ListResult>,
    /// The server whose `⋯` menu is open.
    more: Option<String>,
    _action: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl LanguageServersPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workspaces = crate::workspace::Workspaces::for_window(window, cx);
        let workspace = workspaces
            .as_ref()
            .and_then(|w| w.read(cx).current().map(|i| i.id.clone()));
        let mut subscriptions = Vec::new();
        // The window can switch workspace while the page is open: list
        // again for the one it shows now.
        if let Some(workspaces) = workspaces {
            subscriptions.push(cx.subscribe(
                &workspaces,
                |this: &mut Self, workspaces, event, cx| {
                    if *event == crate::workspace::WorkspacesEvent::CurrentChanged {
                        let current = workspaces.read(cx).current().map(|i| i.id.clone());
                        if current != this.workspace {
                            this.workspace = current;
                            this.fetch(cx);
                        }
                    }
                },
            ));
        }
        subscriptions.extend(daemon_list::on_reconnect(
            |this: &mut Self, cx| {
                this.follow(cx);
                this.fetch(cx);
            },
            cx,
        ));
        let mut page = Self {
            workspace,
            list: DaemonList::new("the language servers"),
            more: None,
            _action: None,
            _subscriptions: subscriptions,
        };
        page.follow(cx);
        page.fetch(cx);
        page
    }

    /// The workspace the page lists the servers in use for.
    #[cfg(test)]
    pub fn workspace(&self) -> Option<&WorkspaceId> {
        self.workspace.as_ref()
    }

    /// The servers, as last fetched.
    pub fn servers(&self) -> &[ManagedServer] {
        self.list.value.as_ref().map_or(&[], |l| &l.servers)
    }

    /// Show `list` without a daemon (tests).
    #[cfg(test)]
    pub fn set_for_tests(&mut self, list: ListResult, cx: &mut Context<Self>) {
        self.list.value = Some(list);
        cx.notify();
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let params = ListParams {
            workspace: self.workspace.clone(),
        };
        self.list.fetch(
            |d| d.request::<lsm::List>(params),
            |page: &mut Self| &mut page.list,
            cx,
        );
    }

    /// Each `langservers/changes` event is a fetch.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.list.follow::<Self, lsm::Changes>(
            ListParams::default(),
            |this, cx| this.fetch(cx),
            cx,
        );
    }

    fn act(&mut self, action: &'static str, server: String, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            self.list.error = Some(DaemonError::NotConnected.to_string());
            cx.notify();
            return;
        };
        if action == "choose" {
            self.choose(server, cx);
            return;
        }
        let params = ServerParams { server };
        let d = daemon.read(cx);
        type Answer = std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ManagedServer, DaemonError>>>,
        >;
        let request: Answer = match action {
            "install" | "update" => Box::pin(d.request::<lsm::Install>(params)),
            "cancel" => Box::pin(d.request::<lsm::Cancel>(params)),
            "rollback" => Box::pin(d.request::<lsm::Rollback>(params)),
            _ => Box::pin(d.request::<lsm::Remove>(params)),
        };
        self.list.error = None;
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.list.error = Some(e.to_string());
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    /// A file picker for `lsp.<server>.command`: the program the user
    /// points at is theirs, and runs as it is.
    fn choose(&mut self, server: String, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(format!("Choose the {server} program").into()),
        });
        self._action = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let value = serde_json::Value::String(path.display().to_string());
            let key = format!("lsp.{server}.command");
            cx.update(|cx| {
                // List again once the write is on disk, not before.
                crate::settings::set_then(cx, &key, Some(value), None, move |cx| {
                    this.update(cx, |this, cx| this.fetch(cx)).ok();
                });
            });
        }));
    }

    fn row(&self, s: &ManagedServer, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("ls-{what}-{}", s.id));
        let yours = s
            .in_use
            .as_ref()
            .is_some_and(|u| u.source != CommandSource::Managed);
        let badge = match (&s.in_use, yours) {
            (Some(_), true) => Some(("YOURS", true)),
            (Some(_), false) => Some(("MANAGED", false)),
            _ => None,
        };
        let warn = |id: SharedString, text: String| warn(cx).id(id).test_support().child(text);
        let full_status = status(s);
        let tip = full_status.clone();
        let title = div()
            .flex()
            .items_center()
            .min_h(t.metrics.row_height)
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(s.name.clone()),
            )
            .child(
                div()
                    .id(id("status"))
                    .test_support()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_muted.hsla())
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                    .child(full_status),
            )
            .when_some(badge, |d, (text, sage)| {
                d.child(
                    div()
                        .id(id("badge"))
                        .test_support()
                        .flex_none()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(6.))
                        .text_size(t.metrics.text_label)
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(sage, |d| {
                            d.bg(p.surface.mix(p.sage, 0.25).hsla())
                                .text_color(p.text.hsla())
                        })
                        .when(!sage, |d| {
                            d.bg(p.surface_strong.hsla())
                                .text_color(p.text_muted.hsla())
                        })
                        .child(text),
                )
            });
        let bar = s.installing.as_ref().map(|prog| {
            let fraction = prog
                .percentage
                .map_or(0.05, |pc| pc.min(100) as f32 / 100.0);
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .id(id("progress"))
                        .test_support()
                        .h(px(6.))
                        .w_full()
                        .rounded(px(3.))
                        .bg(p.surface_strong.hsla())
                        .child(
                            div()
                                .h_full()
                                .w(relative(fraction))
                                .rounded(px(3.))
                                .bg(p.sage.hsla()),
                        ),
                )
                .when_some(prog.message.clone(), |d, m| {
                    d.child(
                        div()
                            .text_size(t.metrics.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(m),
                    )
                })
        });
        let confirm_line = confirm(s).map(|text| {
            div()
                .id(id("confirm"))
                .test_support()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(9.))
                .bg(p.panel.hsla())
                .text_size(t.metrics.text_sm)
                .text_color(p.text_muted.hsla())
                .child(text)
        });
        let blocked = s
            .blocked
            .clone()
            .filter(|_| s.in_use.is_none() || s.update.is_some())
            .map(|text| warn(id("blocked"), text));
        let error = s.error.clone().map(|text| warn(id("error"), text));
        let searched_line = searched(s).map(|text| {
            div()
                .id(id("searched"))
                .test_support()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(9.))
                .bg(p.panel.hsla())
                .text_size(t.metrics.text_sm)
                .text_color(p.text_muted.hsla())
                .child(text)
        });
        // Which copy runs and why another was skipped (#817).
        let note = s.note.clone().map(|text| {
            div()
                .id(id("note"))
                .test_support()
                .text_size(t.metrics.text_xs)
                .text_color(p.text_muted.hsla())
                .child(text)
        });
        let (visible, menu) = split_actions(actions(s));
        let mut buttons = div().flex_none().flex().items_center().gap(px(8.));
        for action in visible {
            let server = s.id.clone();
            let strong = matches!(action, "install" | "update");
            buttons = buttons.child(
                small_button(id(action), label(action), strong, cx).on_click(
                    cx.listener(move |this, _, _, cx| this.act(action, server.clone(), cx)),
                ),
            );
        }
        if !menu.is_empty() {
            let open = self.more.as_deref() == Some(s.id.as_str());
            let server = s.id.clone();
            let more = div()
                .relative()
                .child(
                    div()
                        .id(id("more"))
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(t.metrics.icon_button_sm)
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_color(p.text_muted.hsla())
                        .hover(|d| d.bg(p.surface.hsla()))
                        .tooltip(|_, cx| tooltip("More", cx))
                        .child("⋯")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.more = if this.more.as_deref() == Some(server.as_str()) {
                                None
                            } else {
                                Some(server.clone())
                            };
                            cx.notify();
                        })),
                )
                .when(open, |d| {
                    let mut card = popup::dropdown(id("more-menu"), cx)
                        .test_support()
                        .min_w(px(140.))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.more = None;
                            cx.notify();
                        }));
                    for action in menu.iter().copied() {
                        let server = s.id.clone();
                        card = card.child(
                            div()
                                .id(id(action))
                                .test_support()
                                .flex()
                                .items_center()
                                .h(px(26.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_size(t.metrics.text_sm)
                                .text_color(if action == "remove" {
                                    p.rose.hsla()
                                } else {
                                    p.text.hsla()
                                })
                                .hover(|d| d.bg(p.surface.hsla()))
                                .child(label(action))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.more = None;
                                    this.act(action, server.clone(), cx)
                                })),
                        );
                    }
                    d.child(
                        deferred(div().absolute().top_full().right_0().mt(px(4.)).child(card))
                            .with_priority(4),
                    )
                });
            buttons = buttons.child(more);
        }
        let title = title.child(buttons);
        div()
            .id(id("row"))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(t.metrics.row_pad_x)
            .py(px(2.))
            .border_b_1()
            .border_color(p.border.hsla())
            .child(title)
            .children(note)
            .children(bar)
            .children(confirm_line)
            .children(blocked)
            .children(error)
            .children(searched_line)
            .into_any_element()
    }
}

impl Render for LanguageServersPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = &t.palette;
        let rows: Vec<AnyElement> = self.servers().iter().map(|s| self.row(s, cx)).collect();
        let loading = self.list.loading();
        panel(p.panel, cx)
            .id("settings-language-servers")
            .test_support()
            .size_full()
            .px(px(16.))
            .py(px(12.))
            .gap(px(8.))
            .overflow_y_scroll()
            .child(
                div()
                    .id("ls-title")
                    .test_support()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .tooltip(|_, cx| {
                        tooltip(
                            "Turning a language on installs its server when you don't have one. Coqo keeps its copies in its own data folder, never system-wide, and a server you installed yourself always wins.",
                            cx,
                        )
                    })
                    .child("Language servers"),
            )
            .when_some(self.list.error.clone(), |d, error| {
                d.child(page_warn(cx).id("ls-page-error").test_support().child(error))
            })
            .when(loading, |d| {
                d.child(div().text_color(p.text_muted.hsla()).child("Loading…"))
            })
            .child(div().flex().flex_col().children(rows))
    }
}

#[cfg(test)]
#[path = "language_servers_tests.rs"]
mod tests;
