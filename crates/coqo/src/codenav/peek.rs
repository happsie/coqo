// SPDX-License-Identifier: Apache-2.0

//! Peek (#451): a definition's code inline, under the line it was asked
//! from, without leaving the file. A card shows the target's lines around
//! it (the target line tinted), its file and language, and Open; with
//! several targets, a list beside the code switches between them. Up/Down
//! switch, Enter opens, Escape closes and returns to the editor.

use std::path::PathBuf;
use std::rc::Rc;

use coqo_protocol::methods::{
    lsp::{self as lspm, Location, Target, VirtualDocumentParams},
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, FontWeight,
        InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
        SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div, px,
    },
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, popover},
};

use super::{
    NavKind, Origin, display_parts, language_of, line_label, navigator,
    source::{self, AnsweredBy},
};
use crate::daemon::Daemon;

/// The peek's key context.
pub const CONTEXT: &str = "NavigationPeek";
/// Lines shown above the target line.
const BEFORE: usize = 3;
/// Lines shown in all.
const LINES: usize = 12;
/// The card's width.
pub const WIDTH: f32 = 720.;

/// What the user chose.
#[derive(Clone, Debug)]
pub enum PeekEvent {
    Open(Box<Location>),
    Dismissed,
}

/// The lines around a target: the first line's number and the lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub first: usize,
    pub lines: Vec<String>,
}

/// A peek card.
pub struct Peek {
    pub(super) origin: Origin,
    locations: Vec<Location>,
    snippets: Vec<Option<Snippet>>,
    source: AnsweredBy,
    selected: usize,
    pub(super) focus: FocusHandle,
    _loading: Vec<Task<()>>,
}

impl EventEmitter<PeekEvent> for Peek {}

impl Focusable for Peek {
    fn focus_handle(&self, _: &coqo_ui::gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Peek {
    pub fn new(
        origin: Origin,
        locations: Vec<Location>,
        source: AnsweredBy,
        roots: Rc<navigator::Roots>,
        cx: &mut Context<Self>,
    ) -> Self {
        let loading = load(&origin.workspace, &locations, roots, cx);
        Self {
            snippets: vec![None; locations.len()],
            origin,
            locations,
            source,
            selected: 0,
            focus: cx.focus_handle(),
            _loading: loading,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn snippet(&self, ix: usize) -> Option<&Snippet> {
        self.snippets.get(ix)?.as_ref()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn source(&self) -> &AnsweredBy {
        &self.source
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        cx.notify();
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        if let Some(location) = self.locations.get(self.selected) {
            cx.emit(PeekEvent::Open(Box::new(location.clone())));
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let n = self.locations.len();
        match e.keystroke.key.as_str() {
            "down" if n > 1 => self.select((self.selected + 1) % n, cx),
            "up" if n > 1 => self.select((self.selected + n - 1) % n, cx),
            "enter" => self.open(cx),
            "escape" => cx.emit(PeekEvent::Dismissed),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_code(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let location = &self.locations[self.selected];
        let target = location.range.start.line as usize;
        let rows: Vec<AnyElement> = match &self.snippets[self.selected] {
            Some(snippet) => snippet
                .lines
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    let n = snippet.first + i;
                    div()
                        .flex()
                        .gap(px(12.))
                        .px(px(10.))
                        .when(n == target, |row| {
                            row.bg(p.sand.hsla().opacity(0.18))
                                .text_color(p.text.hsla())
                        })
                        .child(
                            div()
                                .w(px(32.))
                                .flex_none()
                                .text_right()
                                .text_color(p.text_subtle.hsla())
                                .child(SharedString::from((n + 1).to_string())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(line.replace('\t', "    "))),
                        )
                        .into_any_element()
                })
                .collect(),
            None => vec![
                div()
                    .px(px(10.))
                    .text_color(p.text_subtle.hsla())
                    .child("…")
                    .into_any_element(),
            ],
        };
        div()
            .id("nav-peek-code")
            .test_support()
            .flex_1()
            .min_w_0()
            .py(px(6.))
            .font_family(m.font_mono.clone())
            .text_size(m.text_xs)
            .text_color(p.text_muted.hsla())
            .children(rows)
            .into_any_element()
    }
}

/// Read each target's lines around it, off the UI thread (a virtual
/// document from the server). Each snippet shows as soon as it is read,
/// so a slow decompile holds back no other target.
fn load(
    workspace: &WorkspaceId,
    locations: &[Location],
    roots: Rc<navigator::Roots>,
    cx: &mut Context<Peek>,
) -> Vec<Task<()>> {
    let daemon = Daemon::global(cx);
    locations
        .iter()
        .enumerate()
        .map(|(ix, l)| {
            let line = l.range.start.line as usize;
            let source = match &l.target {
                // An open file with unsaved edits: the server answered
                // against that text, not the disk's.
                _ if roots.buffer(l).is_some() => {
                    roots.buffer(l).map(|t| Source::Text(t.to_owned()))
                }
                Target::Workspace { root, path } => {
                    roots.dirs().find(|(id, _)| id == root).map(|(_, base)| {
                        Source::File(path.split('/').fold(base.clone(), |p, c| p.join(c)))
                    })
                }
                Target::External { path } => Some(Source::File(PathBuf::from(path))),
                Target::Virtual {
                    fetchable: true, ..
                } => daemon.as_ref().map(|d| {
                    Source::Server(Box::pin(d.read(cx).request::<lspm::VirtualDocument>(
                        VirtualDocumentParams {
                            workspace: workspace.clone(),
                            uri: l.uri.clone(),
                            server: l.server.clone(),
                        },
                    )))
                }),
                Target::Virtual { .. } => None,
            };
            cx.spawn(async move |this, cx| {
                let text = match source {
                    Some(Source::Text(text)) => Some(text),
                    Some(Source::File(path)) => {
                        cx.background_spawn(async move { std::fs::read_to_string(path).ok() })
                            .await
                    }
                    Some(Source::Server(request)) => request.await.ok().map(|r| r.text),
                    None => None,
                };
                let snippet = text.map(|t| snippet(&t, line));
                this.update(cx, |this, cx| {
                    if let Some(slot) = this.snippets.get_mut(ix) {
                        *slot = snippet;
                    }
                    cx.notify();
                })
                .ok();
            })
        })
        .collect()
}

enum Source {
    Text(String),
    File(PathBuf),
    Server(
        std::pin::Pin<
            Box<
                dyn Future<Output = Result<lspm::VirtualDocumentResult, crate::daemon::DaemonError>>
                    + Send,
            >,
        >,
    ),
}

/// The lines of `text` around line `line`.
pub fn snippet(text: &str, line: usize) -> Snippet {
    let first = line.saturating_sub(BEFORE);
    Snippet {
        first,
        lines: text
            .lines()
            .skip(first)
            .take(LINES)
            .map(str::to_owned)
            .collect(),
    }
}

impl Render for Peek {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let location = self.locations[self.selected].clone();
        let (name, folder) = display_parts(&location);
        let language = language_of(&location);
        let read_only = !matches!(location.target, Target::Workspace { .. });
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(p.border.hsla())
            .child(crate::files::glyph::render(&name, cx))
            .child(
                div()
                    .flex_none()
                    .text_size(m.text_sm)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text.hsla())
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(SharedString::from(folder)),
            )
            .when(read_only, |row| {
                row.child(icon(Icon::Lock, px(12.), p.text_subtle.hsla()))
            })
            .children(language.map(|l| navigator::language_chip(l, cx)))
            .child(source::chip(
                "nav-peek-source",
                &self.source,
                NavKind::Definition,
                cx,
            ))
            .child(
                div()
                    .id("nav-peek-open")
                    .test_support()
                    .flex_none()
                    .cursor_pointer()
                    .text_size(m.text_sm)
                    .text_color(p.blue.hsla())
                    .hover(|d| d.underline())
                    .on_click(cx.listener(|this, _, _, cx| this.open(cx)))
                    .child("Open"),
            )
            .child(
                div()
                    .id("nav-peek-close")
                    .test_support()
                    .flex_none()
                    .cursor_pointer()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PeekEvent::Dismissed)))
                    .child(icon(Icon::X, px(12.), p.text_subtle.hsla())),
            );
        let list = (self.locations.len() > 1).then(|| {
            div()
                .w(px(200.))
                .flex_none()
                .border_l_1()
                .border_color(p.border.hsla())
                .p(px(4.))
                .children(self.locations.iter().enumerate().map(|(ix, l)| {
                    let (name, _) = display_parts(l);
                    let on = ix == self.selected;
                    div()
                        .id(("nav-peek-item", ix))
                        .test_support()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .text_size(m.text_xs)
                        .when(on, |d| {
                            d.bg(p.surface_selected.hsla()).text_color(p.text.hsla())
                        })
                        .when(!on, |d| {
                            d.text_color(p.text_muted.hsla())
                                .hover(|d| d.bg(p.surface_strong.hsla()))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)))
                        .child(SharedString::from(format!(
                            "{name}:{}",
                            line_label(&l.range)
                        )))
                }))
        });
        popover(cx)
            .id("nav-peek")
            .test_support()
            .key_context(CONTEXT)
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PeekEvent::Dismissed)))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .w(px(WIDTH))
            .max_w_full()
            .p_0()
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .flex()
                    .max_h(px(320.))
                    .child(self.render_code(cx))
                    .children(list),
            )
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn a_snippet_starts_a_few_lines_above_the_target() {
        let text = (0..30)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let s = snippet(&text, 10);
        assert_eq!(s.first, 7);
        assert_eq!(s.lines.len(), LINES);
        assert_eq!(s.lines[3], "line 10");
        assert_eq!(snippet(&text, 1).first, 0);
    }
}
