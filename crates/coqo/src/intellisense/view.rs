// SPDX-License-Identifier: Apache-2.0

//! The bolt's chrome (board 1): the top bar's button and its and
//! the status bar's summary and memory. Each is a small view per window
//! over the app's [`Bolt`], so it re-renders when the daemon answers.

use coqo_protocol::methods::intellisense::{LanguageInfo, LanguageState, ListResult};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::popup::popup;
use coqo_ui::{
    ActiveTokens as _, Rgb,
    gpui::{
        AnyElement, AnyWindowHandle, App, AppContext as _, BoxShadow, Context, Empty, Entity,
        EntityId, FontWeight, Global, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
        deferred, div, hsla, point, prelude::FluentBuilder as _, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, raised},
};

use super::{
    Bolt, button_label, is_running, needs_user, row_tooltip, state_word, summary, total_memory,
};
use crate::files::glyph::{self, Glyph};
use crate::settings::language_servers::confirm;
use crate::workspace::{Workspaces, WorkspacesEvent};

/// Which piece of the bolt a [`BoltItem`] draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The top bar's button, with the popover.
    Button,
    /// The status bar's "⚡ Kotlin on · Java · syntax only".
    Summary,
    /// The status bar's "1.4 GB language servers".
    Memory,
}

/// One piece of the bolt in one window.
pub struct BoltItem {
    bolt: Entity<Bolt>,
    part: Part,
    window: AnyWindowHandle,
    workspaces: Option<Entity<Workspaces>>,
    /// The workspace this view holds in [`Bolt`].
    watching: Option<WorkspaceId>,
    _observe: Vec<Subscription>,
}

#[derive(Default)]
struct ItemViews(Vec<(AnyWindowHandle, Part, Entity<BoltItem>)>);

impl Global for ItemViews {}

fn item(part: Part, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(bolt) = Bolt::global(cx) else {
        return Empty.into_any_element();
    };
    let handle = window.window_handle();
    // The window being drawn is not in `cx.windows()` while it draws.
    let open = cx.windows();
    let views = cx.default_global::<ItemViews>();
    views.0.retain(|(h, ..)| *h == handle || open.contains(h));
    if let Some((.., view)) = views.0.iter().find(|(h, p, _)| *h == handle && *p == part) {
        return view.clone().into_any_element();
    }
    let workspaces = Workspaces::for_window(window, cx);
    let view = cx.new(|cx| {
        let mut observe = vec![cx.observe(&bolt, |_, _, cx| cx.notify()), {
            let id = cx.entity_id();
            cx.on_release(move |this: &mut BoltItem, cx| this.release(id, cx))
        }];
        if let Some(workspaces) = &workspaces {
            observe.push(
                cx.subscribe(workspaces, |this: &mut BoltItem, _, event, cx| {
                    if *event == WorkspacesEvent::CurrentChanged {
                        this.watch(cx);
                        cx.notify();
                    }
                }),
            );
        }
        let mut this = BoltItem {
            bolt,
            part,
            window: handle,
            workspaces,
            watching: None,
            _observe: observe,
        };
        this.watch(cx);
        this
    });
    cx.default_global::<ItemViews>()
        .0
        .push((handle, part, view.clone()));
    view.into_any_element()
}

/// The top bar's ⚡ button in `window`.
pub fn top_bar_item(window: &mut Window, cx: &mut App) -> AnyElement {
    item(Part::Button, window, cx)
}

/// The status bar's summary in `window`.
pub fn status_item(window: &mut Window, cx: &mut App) -> AnyElement {
    item(Part::Summary, window, cx)
}

/// The status bar's memory in `window`.
pub fn memory_item(window: &mut Window, cx: &mut App) -> AnyElement {
    item(Part::Memory, window, cx)
}

impl BoltItem {
    fn workspace(&self, cx: &App) -> Option<WorkspaceId> {
        Some(self.workspaces.as_ref()?.read(cx).current()?.id.clone())
    }

    /// Follow the window's workspace's languages.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace(cx);
        if ws == self.watching {
            return;
        }
        let id = cx.entity_id();
        let old = std::mem::replace(&mut self.watching, ws.clone());
        self.bolt.update(cx, |b, cx| {
            if let Some(ws) = ws {
                b.watch(ws, id, cx);
            }
            if let Some(old) = old {
                b.unwatch(&old, id, cx);
            }
        });
    }

    fn release(&mut self, id: EntityId, cx: &mut App) {
        if let Some(ws) = self.watching.take() {
            self.bolt.update(cx, |b, cx| b.unwatch(&ws, id, cx));
        }
    }
}

impl Render for BoltItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.workspace(cx);
        match self.part {
            Part::Button => self.render_button(ws, cx),
            Part::Summary => self.render_summary(ws, cx),
            Part::Memory => self.render_memory(ws, cx),
        }
    }
}

impl BoltItem {
    fn list<'a>(&self, ws: Option<&WorkspaceId>, cx: &'a App) -> Option<&'a ListResult> {
        self.bolt.read(cx).list(ws?)
    }

    fn render_button(&self, ws: Option<WorkspaceId>, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let list = self.list(ws.as_ref(), cx);
        let label = button_label(list);
        let lit = list.is_some_and(|l| l.languages.iter().any(is_running));
        let open = self.bolt.read(cx).is_open_in(self.window);
        let base = div()
            .flex()
            .items_center()
            .gap(px(8.))
            // A 26 px icon button in the slim top bar (#1164).
            .size(px(26.))
            .justify_center()
            .rounded(m.radius_field)
            .text_size(m.text_sm)
            .font_weight(FontWeight::SEMIBOLD);
        // Lit (board 1): a warm bolt-tinted control with a soft glow; calm
        // otherwise.
        let styled = if lit {
            base.bg(p.ground.mix(p.bolt, 0.16).hsla())
                .border_1()
                .border_color(p.ground.mix(p.bolt, 0.32).hsla())
                .text_color(p.bolt.hsla())
                .shadow(vec![BoxShadow {
                    color: p.bolt.hsla().opacity(0.10),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(3.),
                    inset: false,
                }])
        } else {
            raised(base, cx).text_color(p.text_muted.hsla())
        };
        let bolt = self.bolt.clone();
        let window = self.window;
        // The icon is the whole button; the words live in the tooltip.
        let tip: SharedString = match label {
            Some(l) => l.into(),
            None => "Language intelligence: no language servers for this workspace".into(),
        };
        let button = styled
            .id("bolt")
            .test_support()
            .cursor_pointer()
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .on_click(move |_, _, cx| bolt.update(cx, |b, cx| b.toggle(window, cx)))
            .child(icon(
                Icon::Zap,
                px(15.),
                if lit { p.bolt } else { p.text_muted }.hsla(),
            ));
        let card = match (open, ws) {
            (true, Some(ws)) => Some(
                deferred(
                    div()
                        .absolute()
                        .top(px(30.))
                        .right(px(0.))
                        .child(self.render_popover(&ws, cx)),
                )
                .with_priority(3),
            ),
            _ => None,
        };
        div()
            .relative()
            .child(button)
            .children(card)
            .into_any_element()
    }

    fn render_popover(&self, ws: &WorkspaceId, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let bolt = self.bolt.read(cx);
        let list = bolt.list(ws).cloned();
        let error = bolt.error(ws).map(str::to_owned);
        let rows: Vec<AnyElement> = list
            .iter()
            .flat_map(|l| l.languages.iter())
            .map(|lang| self.render_row(ws, lang, cx))
            .collect();
        let empty = list.as_ref().is_none_or(|l| l.languages.is_empty());
        let empty_text = match &list {
            None => "Looking for languages…",
            Some(l) if l.indexing => "Looking for languages…",
            Some(_) => "No files here have a language server Coqo knows.",
        };
        let close = self.bolt.clone();
        popup("bolt-popover", cx)
            .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
            .test_support()
            .w(px(360.))
            .rounded(px(12.))
            .p(px(12.))
            .gap(px(10.))
            .text_size(m.text_md)
            .text_color(p.text.hsla())
            .on_mouse_down_out(move |_, _, cx| close.update(cx, |b, cx| b.close(cx)))
            .child(
                div()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(m.text_md)
                            .child("Language intelligence"),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(p.text_muted.hsla())
                            .child(
                                "Syntax highlighting is always on. The bolt starts full \
                                 language servers (completion, navigation, diagnostics) in the \
                                 daemon, one language at a time.",
                            ),
                    ),
            )
            .child(
                div()
                    .id("bolt-languages")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(rows)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .id("bolt-empty")
                                .test_support()
                                .px(px(12.))
                                .py(px(10.))
                                .text_size(px(12.))
                                .text_color(p.text_subtle.hsla())
                                .child(empty_text),
                        )
                    }),
            )
            .children(error.map(|e| {
                div()
                    .id("bolt-error")
                    .test_support()
                    .text_size(px(12.))
                    .text_color(p.rose.hsla())
                    .child(e)
            }))
            .children(list.as_ref().map(|l| self.render_agents(l, cx)))
            .into_any_element()
    }

    fn render_row(&self, ws: &WorkspaceId, lang: &LanguageInfo, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let running = is_running(lang);
        let (letter, accent) = language_glyph(lang, &p);
        let pending = self.bolt.read(cx).is_pending(ws, &lang.id);
        // What `langservers/list` says about a missing server: what Install
        // fetches, or why Coqo can't install it here.
        let managed = (lang.state == LanguageState::Missing)
            .then(|| self.bolt.read(cx).server(&lang.server).cloned())
            .flatten();
        let blocked = managed.as_ref().and_then(|s| s.blocked.clone());
        let confirm = managed.as_ref().and_then(confirm);
        // Everything the row leaves out: server, memory, what Install fetches,
        // why it can't, the server's own words.
        let searched = managed
            .as_ref()
            .and_then(crate::settings::language_servers::searched);
        let tip: SharedString = row_tooltip(
            lang,
            confirm.as_deref(),
            blocked.as_deref(),
            searched.as_deref(),
        )
        .into();
        let control = match (lang.state, &lang.needs) {
            // The user's own install and license: its docs, never Install.
            (LanguageState::Missing, Some(needs)) => {
                let url = needs.url.clone();
                raised(
                    div()
                        .flex()
                        .items_center()
                        .h(m.control_height_sm)
                        .px(px(8.))
                        .rounded(px(7.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text.hsla()),
                    cx,
                )
                .id(SharedString::from(format!("bolt-docs-{}", lang.id)))
                .test_support()
                .flex_none()
                .cursor_pointer()
                .on_click(move |_, _, cx| cx.open_url(&url))
                .child("Docs")
                .into_any_element()
            }
            (LanguageState::Missing, _) if blocked.is_some() => div().into_any_element(),
            (LanguageState::Missing | LanguageState::Installing, _) => {
                let installing = lang.state == LanguageState::Installing || pending;
                let bolt = self.bolt.clone();
                let (ws, id) = (ws.clone(), lang.id.clone());
                raised(
                    div()
                        .flex()
                        .items_center()
                        .h(m.control_height_sm)
                        .px(px(8.))
                        .rounded(px(7.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text.hsla()),
                    cx,
                )
                .id(SharedString::from(format!("bolt-install-{}", lang.id)))
                .test_support()
                .flex_none()
                .when(!installing, |d| {
                    d.cursor_pointer().on_click(move |_, _, cx| {
                        bolt.update(cx, |b, cx| b.install(&ws, &id, cx));
                    })
                })
                .child(if installing {
                    "Installing…"
                } else {
                    "Install"
                })
                .into_any_element()
            }
            _ => {
                let bolt = self.bolt.clone();
                let (ws, id, on) = (ws.clone(), lang.id.clone(), lang.on);
                switch(
                    SharedString::from(format!("bolt-switch-{}", lang.id)),
                    on,
                    &p,
                )
                .test_support()
                .on_click(move |_, _, cx| bolt.update(cx, |b, cx| b.set(&ws, &id, !on, cx)))
                .into_any_element()
            }
        };
        div()
            .id(SharedString::from(format!("bolt-row-{}", lang.id)))
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(32.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(9.))
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .bg(if running {
                p.surface_selected
            } else {
                p.surface_strong
            }
            .hsla())
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.surface.mix(accent, 0.18).hsla())
                    .text_color(accent.hsla())
                    .font_weight(FontWeight::BOLD)
                    .text_size(if letter.len() > 2 { px(9.5) } else { px(11.) })
                    .child(letter),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(lang.name.clone()),
            )
            .child(
                div()
                    .id(SharedString::from(format!("bolt-state-{}", lang.id)))
                    .test_support()
                    // A server in trouble: its word opens its log (#516).
                    .when_some(
                        lang.log.clone().filter(|_| super::needs_attention(lang)),
                        |d, log| {
                            let (ws, bolt) = (ws.clone(), self.bolt.clone());
                            d.cursor_pointer().on_click(move |_, window, cx| {
                                bolt.update(cx, |b, cx| b.close(cx));
                                super::open_log(&ws, &log, window, cx);
                            })
                        },
                    )
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(m.text_xs)
                    .text_color(
                        if super::needs_attention(lang) {
                            p.rose
                        } else {
                            p.text_subtle
                        }
                        .hsla(),
                    )
                    .child(state_word(lang)),
            )
            // A one-click question (#687: "Trust this Gradle wrapper"); what
            // and why is the row's tooltip.
            .when_some(lang.ask.clone(), |d, ask| {
                let bolt = self.bolt.clone();
                let (ws, id, value) = (ws.clone(), lang.id.clone(), ask.value.clone());
                d.child(
                    raised(
                        div()
                            .flex()
                            .items_center()
                            .h(m.control_height_sm)
                            .px(px(8.))
                            .rounded(px(7.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla()),
                        cx,
                    )
                    .id(SharedString::from(format!("bolt-ask-{}", lang.id)))
                    .test_support()
                    .flex_none()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        bolt.update(cx, |b, cx| b.answer(&ws, &id, &value, cx));
                    })
                    .child(ask.label),
                )
            })
            .child(control)
            .into_any_element()
    }

    fn render_agents(&self, list: &ListResult, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let on = list.agents_wake;
        let bolt = self.bolt.clone();
        div()
            .id("bolt-agents-wake")
            .test_support()
            .flex()
            .gap(px(10.))
            .items_start()
            .cursor_pointer()
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(p.text_muted.hsla())
            .on_click(move |_, _, cx| bolt.update(cx, |b, cx| b.set_agents_wake(!on, cx)))
            .child(
                div()
                    .mt(px(2.))
                    .size(px(14.))
                    .flex_none()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |d| d.bg(p.sage.hsla()))
                    .when(!on, |d| d.border_1().border_color(p.border_strong.hsla()))
                    .children(on.then(|| icon(Icon::Check, px(11.), p.ground.hsla()))),
            )
            .child(div().flex_1().min_w_0().child(format!(
                "Let agents wake a sleeping server for a tool call (sleeps again after {} min idle)",
                list.agent_idle_minutes
            )))
            .into_any_element()
    }

    fn render_summary(&self, ws: Option<WorkspaceId>, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(list) = self
            .list(ws.as_ref(), cx)
            .filter(|l| !l.languages.is_empty())
        else {
            return Empty.into_any_element();
        };
        // Short (#1164): what runs and what needs the user; the off and
        // syntax-only languages are in the tooltip, which says it all.
        let (on, off) = summary(list);
        let attention = needs_user(list);
        let tip: SharedString = [on.clone(), attention.clone(), off]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let nothing = on.is_none() && attention.is_none();
        let bolt = self.bolt.clone();
        let window = self.window;
        div()
            .id("status-bolt")
            .test_support()
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .on_click(move |_, _, cx| bolt.update(cx, |b, cx| b.toggle(window, cx)))
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            // Nothing on: the bolt alone, as the other items at zero.
            .when(nothing, |d| {
                d.child(div().id("status-bolt-none").test_support().child(icon(
                    Icon::Zap,
                    px(12.),
                    p.text_muted.hsla(),
                )))
            })
            .children(on.map(|text| {
                div()
                    .id("status-bolt-on")
                    .test_support()
                    .text_color(p.bolt.hsla())
                    .child(text)
            }))
            .children(attention.map(|text| {
                div()
                    .id("status-bolt-attention")
                    .test_support()
                    .text_color(p.rose.hsla())
                    .child(text)
            }))
            .into_any_element()
    }

    fn render_memory(&self, ws: Option<WorkspaceId>, cx: &mut Context<Self>) -> AnyElement {
        match self.list(ws.as_ref(), cx).and_then(total_memory) {
            // Short (#1164): the chip and the size; the words in the tooltip.
            Some(total) => {
                let size = super::bytes(total);
                let tip = SharedString::from(format!("{size} language servers"));
                let p = cx.tokens().palette.clone();
                div()
                    .id("status-bolt-memory")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                    .child(icon(Icon::Cpu, px(12.), p.text_muted.hsla()))
                    .child(size)
                    .into_any_element()
            }
            None => Empty.into_any_element(),
        }
    }
}

/// The row's letter and accent: the file glyph of the language's first
/// extension (`K` lavender, `J` peach), else its initials in blue.
fn language_glyph(lang: &LanguageInfo, p: &coqo_ui::Palette) -> (String, Rgb) {
    let sample = format!("x.{}", lang.extensions.first().map_or("", String::as_str));
    match glyph::for_name(&sample) {
        Glyph::Letter(letter, accent) => (letter.to_owned(), accent.rgb(p)),
        Glyph::Icon(_) => {
            let initials: String = lang.name.chars().take(3).collect();
            (initials.to_uppercase(), p.blue)
        }
    }
}

/// A switch (board 1): a 30 × 18 track in the bolt's colour, the knob dark
/// and right, when on; muted, the knob left, when off. The clickable box is
/// 22 px high, as the shared switch's.
fn switch(
    id: SharedString,
    on: bool,
    p: &coqo_ui::Palette,
) -> coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .w(px(30.))
        .h(px(22.))
        .cursor_pointer()
        .child(
            div()
                .relative()
                .w(px(30.))
                .h(px(18.))
                .rounded(px(9.))
                .bg(if on { p.bolt } else { p.border_strong }.hsla())
                .shadow(vec![BoxShadow {
                    color: hsla(0., 0., 0., 0.3),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(2.),
                    spread_radius: px(0.),
                    inset: true,
                }])
                .child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .when(on, |k| k.right(px(2.)))
                        .when(!on, |k| k.left(px(2.)))
                        .size(px(14.))
                        .rounded_full()
                        .bg(if on { p.ground } else { p.text_muted }.hsla()),
                ),
        )
}
