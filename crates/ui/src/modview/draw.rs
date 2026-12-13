// SPDX-License-Identifier: Apache-2.0

//! How each primitive looks. Tokens only: a mod never sets a colour, a font
//! or a size (docs/design/mods.md).

use coqo_protocol::modview::{
    Align, BadgeSpec, ButtonStyle, Cell, Column, Direction, Gap, ParsedNode, RowStatus,
    SelectOption, TableRow, Tone, ViewAction, ViewEventKind, ViewNode, cut_str,
};
use gpui_kit::{
    AnyElement, App, Context, ElementId, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled, StyledText,
    Window, canvas, div, prelude::FluentBuilder as _, px, relative,
};

use super::{Field, ModView};
use crate::editor::highlight_spans;
use crate::popup::{below, dropdown};
use crate::text::{MarkdownHost, markdown_document};
use crate::theme::{ActiveTokens as _, Palette, Rgb};
use crate::widgets::{
    Icon, TestSupportExt as _, icon, primary, primary_text, raised, spinner, status_dot, tooltip,
};

/// A row's height, as the file tree's.
pub(super) const ROW_H: f32 = 26.;
/// A list with more rows than this is drawn a window at a time.
const VIRTUAL_MIN: usize = 120;
/// A single-line field's height (an `input` and a `select`), border
/// included, so the two line up in a row.
const FIELD_H: f32 = 26.;
/// A row's height with the 1 px between rows.
const ITEM_H: f32 = ROW_H + 1.;
/// Rows built above and below the viewport.
const OVERSCAN: usize = 12;

/// One row of a flattened list.
struct Flat<'a> {
    node: &'a ParsedNode,
    path: String,
    depth: usize,
    slot: bool,
}

/// What each level of a tree row indents by, as the file tree's.
const INDENT: f32 = 13.;

/// The tokens a render reads, copied once.
struct Look {
    p: Palette,
    sm: Pixels,
    md: Pixels,
    xs: Pixels,
    label: Pixels,
    mono: SharedString,
    ui: SharedString,
    field_radius: Pixels,
}

impl Look {
    fn new(cx: &App) -> Self {
        let t = cx.tokens();
        Self {
            p: t.palette.clone(),
            sm: t.metrics.text_sm,
            md: t.metrics.text_md,
            xs: t.metrics.text_xs,
            label: t.metrics.text_label,
            mono: t.metrics.font_mono.clone(),
            ui: t.metrics.font_ui.clone(),
            field_radius: t.metrics.radius_field,
        }
    }

    /// The text colour of a tone: sage, sand, rose and blue for the four
    /// that mean something.
    fn tone(&self, tone: Tone) -> Rgb {
        match tone {
            Tone::Default => self.p.text,
            Tone::Muted => self.p.text_muted,
            Tone::Ok => self.p.sage,
            Tone::Warn => self.p.sand,
            Tone::Error => self.p.rose,
            Tone::Info => self.p.blue,
        }
    }

    fn status(&self, status: RowStatus) -> Rgb {
        match status {
            RowStatus::Ok => self.p.sage,
            RowStatus::Warn => self.p.sand,
            RowStatus::Error => self.p.rose,
            RowStatus::Info => self.p.blue,
            RowStatus::Running => self.p.sand,
        }
    }
}

/// Whether any of these rows has rows under it.
fn has_nested(rows: &[ParsedNode]) -> bool {
    rows.iter().any(|r| !r.children.is_empty())
}

fn eid(kind: &str, path: &str) -> SharedString {
    format!("mv-{kind}-{path}").into()
}

/// A one-line text: cut with an ellipsis, with the full text in a tooltip.
fn line(id: impl Into<ElementId>, text: &str, tip: Option<&str>) -> impl Styled + IntoElement {
    let text: SharedString = text.to_owned().into();
    let tip: SharedString = tip.unwrap_or(text.as_ref()).to_owned().into();
    div()
        .id(id)
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .aria_label(text.clone())
        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
        .test_support()
        .child(text)
}

/// A small pill.
fn pill(id: impl Into<ElementId>, spec: &BadgeSpec, look: &Look) -> impl IntoElement {
    let (fg, bg) = match spec.tone {
        Tone::Default => (look.p.text, look.p.surface_strong.hsla()),
        Tone::Muted => (look.p.text_subtle, look.p.surface.hsla()),
        tone => (
            look.tone(tone),
            look.p.surface.mix(look.tone(tone), 0.16).hsla(),
        ),
    };
    let text: SharedString = spec.text.clone().into();
    div()
        .id(id)
        .flex_none()
        .max_w(px(160.))
        .px(px(7.))
        .py(px(1.))
        .rounded_full()
        .bg(bg)
        .text_color(fg.hsla())
        .text_size(look.label)
        .font_weight(FontWeight::MEDIUM)
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .aria_label(text.clone())
        .test_support()
        .child(text)
}

fn kind_icon(name: Option<&String>, color: Hsla, size: f32) -> Option<AnyElement> {
    Some(icon(Icon::from_name(name?)?, px(size), color).into_any_element())
}

/// The event id a click on `action` reports.
/// The tooltip line that says where a click goes, for an `open_url`: "Opens
/// <url>", so a view's link never hides where it leads (#1023).
pub(super) fn link_tip(action: Option<&ViewAction>) -> Option<String> {
    match action? {
        ViewAction::OpenUrl { url } => Some(format!("Opens {url}")),
        _ => None,
    }
}

fn event_id(action: &ViewAction) -> String {
    match action {
        ViewAction::Event { id } | ViewAction::Command { id } => id.clone(),
        _ => String::new(),
    }
}

/// `source` with images turned into their alt text: a mod's Markdown never
/// loads a remote image.
pub(super) fn strip_images(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find(['!', '<']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if let Some(inner) = tail.strip_prefix('!').filter(|t| t.starts_with('[')) {
            if let Some(alt_len) = balanced(inner, '[', ']') {
                let alt = &inner[1..alt_len - 1];
                let after = &inner[alt_len..];
                let consumed = match after.chars().next() {
                    Some('(') => balanced(after, '(', ')'),
                    Some('[') => balanced(after, '[', ']'),
                    _ => Some(0),
                };
                if let Some(n) = consumed {
                    out.push_str(alt);
                    rest = &after[n..];
                    continue;
                }
            }
        } else if tail
            .as_bytes()
            .get(..4)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"<img"))
            && let Some(end) = tail.find('>')
        {
            rest = &tail[end + 1..];
            continue;
        }
        out.push_str(&tail[..1]);
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// The length of the bracketed run at the start of `s` (which starts with
/// `open`), nesting counted.
fn balanced(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
    }
    None
}

impl ModView {
    pub(super) fn draw_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let look = Look::new(cx);
        let root = self.root.clone();
        self.virtual_drawn.clear();
        let body = self.draw(&root, "0", 0, &look, window, cx);
        let drawn = &self.virtual_drawn;
        self.virtual_tops
            .borrow_mut()
            .retain(|path, _| drawn.contains(path));
        let skipped = self.skipped.len();
        let reasons: SharedString = {
            let mut text: Vec<String> = self
                .skipped
                .iter()
                .take(20)
                .map(|s| {
                    format!(
                        "{}: {}",
                        if s.path.is_empty() { "/" } else { &s.path },
                        s.reason
                    )
                })
                .collect();
            if skipped > 20 {
                text.push(format!("and {} more", skipped - 20));
            }
            text.join("\n").into()
        };
        div()
            .id("mv-root")
            .test_support()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(8.))
            .overflow_y_scroll()
            .text_size(look.md)
            .text_color(look.p.text.hsla())
            .font_family(look.ui.clone())
            .child(body)
            .when(skipped > 0, |d| {
                let label: SharedString = format!(
                    "Coqo skipped {skipped} part{} of this view",
                    if skipped == 1 { "" } else { "s" }
                )
                .into();
                d.child(
                    div()
                        .id("mv-skipped")
                        .flex_none()
                        .px_2()
                        .text_size(look.xs)
                        .text_color(look.p.text_subtle.hsla())
                        .aria_label(label.clone())
                        .tooltip(move |_, cx| tooltip(reasons.clone(), cx))
                        .test_support()
                        .child(label),
                )
            })
    }

    fn draw(
        &mut self,
        n: &ParsedNode,
        path: &str,
        depth: usize,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match &n.node {
            ViewNode::Stack { direction, gap, .. } => {
                let gap = match gap {
                    Gap::None => 0.,
                    Gap::Small => 4.,
                    Gap::Normal => 8.,
                };
                let kids: Vec<AnyElement> = n
                    .children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| self.draw(c, &format!("{path}.{i}"), depth, look, window, cx))
                    .collect();
                let base = div()
                    .id(eid("stack", path))
                    .test_support()
                    .flex()
                    .gap(px(gap))
                    .min_w_0();
                match direction {
                    Direction::Vertical => base.flex_col().w_full(),
                    Direction::Horizontal => base.flex_row().items_center().w_full(),
                }
                .children(kids)
                .into_any_element()
            }
            ViewNode::Section { title, .. } => self.draw_section(n, title, path, look, window, cx),
            ViewNode::Heading { text, level } => {
                let (size, color, weight) = match level.unwrap_or(1) {
                    0 | 1 => (px(16.), look.p.text, FontWeight::SEMIBOLD),
                    2 => (px(14.), look.p.text, FontWeight::SEMIBOLD),
                    _ => (look.sm, look.p.text_muted, FontWeight::SEMIBOLD),
                };
                line(eid("heading", path), text, None)
                    .w_full()
                    .text_size(size)
                    .font_weight(weight)
                    .text_color(color.hsla())
                    .into_any_element()
            }
            ViewNode::Text { text, tone, mono } => div()
                .id(eid("text", path))
                .w_full()
                .min_w_0()
                .text_color(look.tone(*tone).hsla())
                .when(*mono, |d| {
                    d.font_family(look.mono.clone()).text_size(look.sm)
                })
                .aria_label(SharedString::from(text.clone()))
                .test_support()
                .child(SharedString::from(text.clone()))
                .into_any_element(),
            ViewNode::Markdown { text } => {
                let weak = cx.entity().downgrade();
                let host = MarkdownHost::default().on_link(move |url, _, cx| {
                    let url = url.to_owned();
                    weak.update(cx, |this, cx| this.open_link(url, cx)).ok();
                });
                div()
                    .id(eid("markdown", path))
                    .w_full()
                    .min_w_0()
                    .aria_label(SharedString::from(text.clone()))
                    .test_support()
                    .child(markdown_document(
                        eid("markdown-text", path),
                        strip_images(text),
                        &host,
                    ))
                    .into_any_element()
            }
            ViewNode::Code { text, language } => {
                let spans = language
                    .as_deref()
                    .and_then(|l| {
                        coqo_syntax::Language::by_id(l)
                            .or_else(|| coqo_syntax::Language::for_path(&format!("file.{l}")))
                    })
                    .map(|l| highlight_spans(l.id(), text, cx))
                    .unwrap_or_default();
                let shown =
                    StyledText::new(SharedString::from(text.clone())).with_highlights(spans);
                div()
                    .id(eid("code", path))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(look.field_radius)
                    .bg(look.p.surface.hsla())
                    .text_size(look.sm)
                    .font_family(look.mono.clone())
                    .text_color(look.p.text.hsla())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .aria_label(SharedString::from(text.clone()))
                    .aria_description(SharedString::from(language.clone().unwrap_or_default()))
                    .test_support()
                    .child(shown)
                    .into_any_element()
            }
            ViewNode::Badge { text, tone } => div()
                .flex()
                .child(pill(
                    eid("badge", path),
                    &BadgeSpec {
                        text: text.clone(),
                        tone: *tone,
                    },
                    look,
                ))
                .into_any_element(),
            ViewNode::Progress { value, label } => {
                let value = value.filter(|v| v.is_finite()).map(|v| v.clamp(0., 1.));
                let bar: AnyElement = match value {
                    Some(v) => div()
                        .id(eid("progress", path))
                        .flex_1()
                        .h(px(6.))
                        .rounded_full()
                        .bg(look.p.surface_strong.hsla())
                        .overflow_hidden()
                        .aria_numeric_value(v)
                        .test_support()
                        .child(
                            div()
                                .h_full()
                                .w(relative(v as f32))
                                .rounded_full()
                                .bg(look.p.sage.hsla()),
                        )
                        .into_any_element(),
                    None => div()
                        .id(eid("progress", path))
                        .flex_1()
                        .flex()
                        .items_center()
                        .test_support()
                        .child(spinner(
                            eid("progress-spin", path),
                            px(14.),
                            look.p.sand.hsla(),
                        ))
                        .into_any_element(),
                };
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(look.sm)
                    .text_color(look.p.text_muted.hsla())
                    .when_some(label.as_ref(), |d, l| {
                        d.child(line(eid("progress-label", path), l, None).max_w(relative(0.5)))
                    })
                    .child(bar)
                    .into_any_element()
            }
            ViewNode::List { empty, .. } => {
                if n.children.is_empty() {
                    return div()
                        .id(eid("list", path))
                        .w_full()
                        .py(px(12.))
                        .flex()
                        .justify_center()
                        .text_size(look.sm)
                        .text_color(look.p.text_subtle.hsla())
                        .test_support()
                        .child(line(
                            eid("list-empty", path),
                            empty.as_deref().unwrap_or_default(),
                            None,
                        ))
                        .into_any_element();
                }
                if n.children
                    .iter()
                    .all(|c| matches!(c.node, ViewNode::Row { .. }))
                {
                    let mut flat = Vec::new();
                    self.flatten(&n.children, path, 0, has_nested(&n.children), &mut flat);
                    if flat.len() > VIRTUAL_MIN {
                        return self.draw_virtual_list(path, &flat, look, window, cx);
                    }
                }
                let slot = has_nested(&n.children);
                let rows: Vec<AnyElement> = n
                    .children
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        self.draw_in_tree(c, &format!("{path}.{i}"), 0, slot, look, window, cx)
                    })
                    .collect();
                div()
                    .id(eid("list", path))
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .test_support()
                    .children(rows)
                    .into_any_element()
            }
            ViewNode::Row { .. } => self.draw_row(n, path, depth, false, true, look, window, cx),
            ViewNode::Table { columns, rows } => self.draw_table(n, columns, rows, path, look, cx),
            ViewNode::Empty {
                icon: name,
                title,
                text,
                ..
            } => {
                let action = n
                    .actions
                    .first()
                    .map(|a| self.draw(a, &format!("{path}.a0"), 0, look, window, cx));
                div()
                    .id(eid("empty", path))
                    .w_full()
                    .py(px(24.))
                    .px(px(16.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .text_center()
                    .test_support()
                    .children(kind_icon(name.as_ref(), look.p.text_subtle.hsla(), 28.))
                    .when_some(title.as_ref(), |d, t| {
                        d.child(
                            line(eid("empty-title", path), t, None)
                                .max_w_full()
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                    })
                    .when_some(text.as_ref(), |d, t| {
                        d.child(
                            div()
                                .text_size(look.sm)
                                .text_color(look.p.text_muted.hsla())
                                .child(SharedString::from(t.clone())),
                        )
                    })
                    .children(action.map(|a| div().mt(px(6.)).child(a)))
                    .into_any_element()
            }
            ViewNode::Button { .. } => self.draw_button(n, path, look, cx),
            ViewNode::Input { id, .. } => {
                let Some(slot) = self.inputs.get(id) else {
                    return div().into_any_element();
                };
                let field = match &slot.field {
                    Field::Line(e) => e.clone().into_any_element(),
                    Field::Secret(e) => e.clone().into_any_element(),
                };
                let secret = matches!(slot.field, Field::Secret(_));
                let single = !secret && !slot.shape.0;
                div()
                    .id(eid("input", path))
                    .w_full()
                    .min_w(px(60.))
                    .when(!secret, |d| {
                        d.px(px(8.))
                            .rounded(look.field_radius)
                            .bg(look.p.ground.hsla())
                            .border_1()
                            .border_color(look.p.border.hsla())
                            .text_size(look.sm)
                    })
                    // The text field brings its own padding: one line is
                    // centred in a select's height and the rest is cut, so
                    // the two line up in a row.
                    .when(single, |d| {
                        d.h(px(FIELD_H)).flex().items_center().overflow_hidden()
                    })
                    .when(!secret && !single, |d| d.py(px(3.)))
                    .aria_label(SharedString::from(id.clone()))
                    .test_support()
                    .child(field)
                    .into_any_element()
            }
            ViewNode::Select { id, options, .. } => self.draw_select(id, options, path, look, cx),
        }
    }

    /// The rows of a list as the one column they are drawn in: expanded
    /// rows are followed by their children.
    fn flatten<'a>(
        &self,
        rows: &'a [ParsedNode],
        path: &str,
        depth: usize,
        slot: bool,
        out: &mut Vec<Flat<'a>>,
    ) {
        for (i, row) in rows.iter().enumerate() {
            let at = format!("{path}.{i}");
            out.push(Flat {
                node: row,
                path: at.clone(),
                depth,
                slot,
            });
            let ViewNode::Row { key, title, .. } = &row.node else {
                continue;
            };
            let key = key.as_ref().unwrap_or(title);
            if !row.children.is_empty() && self.is_expanded(key) {
                self.flatten(&row.children, &at, depth + 1, true, out);
            }
        }
    }

    /// The rows of a list or table of `count` rows at `path` to build:
    /// those in (and just around) the viewport. Every row is `ITEM_H` tall,
    /// so the range is arithmetic. With it, a marker to put at the top of
    /// the rows: it finds where they start in the scrolled content after
    /// layout, and draws the view again when that moved.
    fn visible_rows(
        &mut self,
        path: &str,
        count: usize,
        cx: &mut Context<Self>,
    ) -> (usize, usize, AnyElement) {
        let viewport: f32 = match self.scroll.bounds().size.height {
            h if h > px(0.) => h.into(),
            _ => 1000.,
        };
        let scrolled: f32 = (-self.scroll.offset().y).into();
        self.virtual_drawn.insert(path.to_owned());
        let top = self.virtual_tops.borrow().get(path).copied().unwrap_or(0.);
        let first = (((scrolled - top) / ITEM_H).floor().max(0.) as usize).saturating_sub(OVERSCAN);
        let last = ((((scrolled - top + viewport) / ITEM_H).ceil().max(0.)) as usize + OVERSCAN)
            .min(count);
        let first = first.min(last);
        let (scroll, tops, weak, key) = (
            self.scroll.clone(),
            self.virtual_tops.clone(),
            cx.entity().downgrade(),
            path.to_owned(),
        );
        let marker = canvas(
            |bounds, _, _| bounds,
            move |_, bounds, _, cx| {
                let offset: f32 = scroll.offset().y.into();
                let at: f32 = (bounds.top() - scroll.bounds().top()).into();
                let content_top = at - offset;
                let moved = {
                    let mut tops = tops.borrow_mut();
                    let top = tops.entry(key.clone()).or_insert(0.);
                    let moved = (*top - content_top).abs() > 0.5;
                    *top = content_top;
                    moved
                };
                if moved {
                    weak.update(cx, |_, cx| cx.notify()).ok();
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(1.))
        .h(px(1.))
        .into_any_element();
        (first, last, marker)
    }

    /// A list too long to lay out whole: only the rows in (and just around)
    /// the viewport are built, between two spacers that keep the scroll
    /// height.
    fn draw_virtual_list(
        &mut self,
        path: &str,
        flat: &[Flat<'_>],
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (first, last, marker) = self.visible_rows(path, flat.len(), cx);
        let rows: Vec<AnyElement> = flat[first..last]
            .iter()
            .map(|f| {
                div()
                    .h(px(ITEM_H))
                    .child(self.draw_row(f.node, &f.path, f.depth, f.slot, false, look, window, cx))
                    .into_any_element()
            })
            .collect();
        div()
            .id(eid("list", path))
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .test_support()
            .child(marker)
            .child(div().h(px(first as f32 * ITEM_H)).flex_none())
            .children(rows)
            .child(div().h(px((flat.len() - last) as f32 * ITEM_H)).flex_none())
            .into_any_element()
    }

    /// A child of a list or of a row: a row keeps the chevron's place when
    /// one of its siblings has a chevron.
    #[allow(clippy::too_many_arguments)] // where a node is: its path, depth and chevron place
    fn draw_in_tree(
        &mut self,
        n: &ParsedNode,
        path: &str,
        depth: usize,
        slot: bool,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match n.node {
            ViewNode::Row { .. } => self.draw_row(n, path, depth, slot, true, look, window, cx),
            _ => self.draw(n, path, depth, look, window, cx),
        }
    }

    /// A titled group that folds, as the sidebar's groups do.
    fn draw_section(
        &mut self,
        n: &ParsedNode,
        title: &str,
        path: &str,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folded = self.is_folded(title);
        let key = title.to_owned();
        let buttons: Vec<AnyElement> = n
            .actions
            .iter()
            .enumerate()
            .map(|(i, a)| self.draw(a, &format!("{path}.a{i}"), 0, look, window, cx))
            .collect();
        let head = div()
            .id(eid("section-head", path))
            .w_full()
            .h(px(ROW_H))
            .px_2()
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .rounded(px(9.))
            .hover(|s| s.bg(look.p.surface.hsla()))
            .aria_expanded(!folded)
            .test_support()
            .on_click(cx.listener(move |this, _, _, cx| {
                let entry = this.folded.entry(key.clone()).or_insert(false);
                *entry = !*entry;
                cx.notify();
            }))
            .child(icon(
                if folded {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                px(12.),
                look.p.text_subtle.hsla(),
            ))
            .child(
                line(eid("section-title", path), title, Some(title))
                    .flex_1()
                    .text_size(look.label)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(look.p.text_subtle.hsla()),
            )
            .children(buttons);
        let body = (!folded).then(|| {
            let kids: Vec<AnyElement> = n
                .children
                .iter()
                .enumerate()
                .map(|(i, c)| self.draw(c, &format!("{path}.{i}"), 0, look, window, cx))
                .collect();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .pl(px(4.))
                .children(kids)
        });
        div()
            .id(eid("section", path))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .aria_label(SharedString::from(title.to_owned()))
            .test_support()
            .child(head)
            .children(body)
            .into_any_element()
    }

    /// A one-line row: status, icon, title, detail, badges, hover actions.
    #[allow(clippy::too_many_arguments)] // where a node is: its path, depth and chevron place
    fn draw_row(
        &mut self,
        n: &ParsedNode,
        path: &str,
        depth: usize,
        slot: bool,
        nested: bool,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ViewNode::Row {
            key,
            title,
            detail,
            description,
            icon: icon_name,
            status,
            badges,
            on_click,
            ..
        } = &n.node
        else {
            return div().into_any_element();
        };
        let key = key.clone().unwrap_or_else(|| title.clone());
        let has_children = !n.children.is_empty();
        let open = has_children && self.is_expanded(&key);
        let clickable = has_children || on_click.is_some();
        let group: SharedString = format!("mv-rowgroup-{path}").into();
        let link = link_tip(on_click.as_ref());
        let tip: SharedString = [
            Some(title.as_str()),
            detail.as_deref(),
            description.as_deref(),
            link.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
        .into();
        let actions: Vec<AnyElement> = n
            .actions
            .iter()
            .enumerate()
            .map(|(i, a)| self.draw(a, &format!("{path}.a{i}"), 0, look, window, cx))
            .collect();
        let click = on_click.clone();
        let toggle = key.clone();
        let row = div()
            .id(eid("row", path))
            .group(group.clone())
            .w_full()
            .h(px(ROW_H))
            .pl(px(8. + INDENT * depth as f32))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(9.))
            .text_size(look.sm)
            .text_color(look.p.text_muted.hsla())
            .when(clickable, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(look.p.surface.hsla()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if has_children {
                            let entry = this.expanded.entry(toggle.clone()).or_insert(false);
                            *entry = !*entry;
                            cx.notify();
                        }
                        if let Some(action) = click.clone() {
                            let id = event_id(&action);
                            this.fire(action, id, ViewEventKind::Click, None, cx);
                        }
                    }))
            })
            .aria_label(SharedString::from(title.clone()))
            .aria_description(SharedString::from(detail.clone().unwrap_or_default()))
            .when(has_children, |d| d.aria_expanded(open))
            .test_support()
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .when(has_children || slot, |d| {
                // The chevron's place, kept by rows beside one that has one.
                d.child(div().w(px(12.)).flex_none().when(has_children, |d| {
                    d.child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        px(12.),
                        look.p.text_subtle.hsla(),
                    ))
                }))
            })
            .when_some(*status, |d, s| {
                d.child(match s {
                    RowStatus::Running => {
                        spinner(eid("row-spin", path), px(12.), look.p.sand.hsla())
                            .into_any_element()
                    }
                    s => status_dot(look.status(s), false).into_any_element(),
                })
            })
            .children(kind_icon(
                icon_name.as_ref(),
                look.p.text_subtle.hsla(),
                14.,
            ))
            .child(
                div()
                    .id(eid("row-title", path))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(look.p.text.hsla())
                    .test_support()
                    .child(SharedString::from(title.clone())),
            )
            .when_some(detail.as_ref(), |d, text| {
                d.child(
                    div()
                        .max_w(relative(0.4))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(look.xs)
                        .text_color(look.p.text_subtle.hsla())
                        .child(SharedString::from(text.clone())),
                )
            })
            .children(
                badges
                    .iter()
                    .enumerate()
                    .map(|(i, b)| pill(eid("row-badge", &format!("{path}.{i}")), b, look)),
            )
            .when(!actions.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .children(actions),
                )
            });
        let children: Vec<AnyElement> = if open && nested {
            // A tree level keeps the chevron's place on every row.
            let slot = true;
            n.children
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    self.draw_in_tree(c, &format!("{path}.{i}"), depth + 1, slot, look, window, cx)
                })
                .collect()
        } else {
            Vec::new()
        };
        if children.is_empty() {
            return row.into_any_element();
        }
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(row)
            .children(children)
            .into_any_element()
    }

    fn draw_table(
        &mut self,
        _n: &ParsedNode,
        columns: &[Column],
        rows: &[TableRow],
        path: &str,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cell_box = |align: Align| {
            let d = div().flex_1().min_w_0().flex().items_center();
            match align {
                Align::Start => d.justify_start(),
                Align::Center => d.justify_center(),
                Align::End => d.justify_end(),
            }
        };
        let head = columns.iter().any(|c| c.title.is_some()).then(|| {
            div()
                .id(eid("table-head", path))
                .w_full()
                .h(px(ROW_H))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_b_1()
                .border_color(look.p.border.hsla())
                .text_size(look.label)
                .font_weight(FontWeight::MEDIUM)
                .text_color(look.p.text_subtle.hsla())
                .test_support()
                .children(columns.iter().enumerate().map(|(i, c)| {
                    cell_box(c.align).child(line(
                        eid("table-col", &format!("{path}.{i}")),
                        &c.title.clone().unwrap_or_default(),
                        c.title.as_deref(),
                    ))
                }))
        });
        // A long table is drawn a window of rows at a time, as a long list.
        let (first, last, marker) = if rows.len() > VIRTUAL_MIN {
            let (first, last, marker) = self.visible_rows(&format!("{path}.body"), rows.len(), cx);
            (first, last, Some(marker))
        } else {
            (0, rows.len(), None)
        };
        let virtual_rows = marker.is_some();
        let body: Vec<AnyElement> = rows[first..last]
            .iter()
            .enumerate()
            .map(|(r, row)| {
                let at = format!("{path}.{}", first + r);
                let click = row.on_click.clone();
                let cells: Vec<AnyElement> = columns
                    .iter()
                    .enumerate()
                    .map(|(c, col)| {
                        let id = eid("table-cell", &format!("{at}.{c}"));
                        let inner = match row.cells.get(&col.id) {
                            Some(Cell::Text(t)) => line(id, t, None).into_any_element(),
                            Some(Cell::Badge(b)) => pill(id, b, look).into_any_element(),
                            None => div().into_any_element(),
                        };
                        cell_box(col.align).child(inner).into_any_element()
                    })
                    .collect();
                let row = div()
                    .id(eid("table-row", &at))
                    .w_full()
                    .h(px(ROW_H))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(9.))
                    .text_size(look.sm)
                    .text_color(look.p.text.hsla())
                    .when(click.is_some(), |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(look.p.surface.hsla()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(action) = click.clone() {
                                    let id = event_id(&action);
                                    this.fire(action, id, ViewEventKind::Click, None, cx);
                                }
                            }))
                    })
                    .test_support()
                    .children(cells);
                if virtual_rows {
                    div().h(px(ITEM_H)).child(row).into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect();
        let body = match marker {
            Some(marker) => div()
                .relative()
                .w_full()
                .flex()
                .flex_col()
                .child(marker)
                .child(div().h(px(first as f32 * ITEM_H)).flex_none())
                .children(body)
                .child(div().h(px((rows.len() - last) as f32 * ITEM_H)).flex_none())
                .into_any_element(),
            None => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(1.))
                .children(body)
                .into_any_element(),
        };
        div()
            .id(eid("table", path))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(1.))
            .test_support()
            .children(head)
            .child(body)
            .into_any_element()
    }

    fn draw_button(
        &mut self,
        n: &ParsedNode,
        path: &str,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ViewNode::Button {
            id,
            label,
            style,
            icon: icon_name,
            disabled,
            action,
        } = &n.node
        else {
            return div().into_any_element();
        };
        let reason = n.action_error.clone();
        let off = *disabled || reason.is_some();
        let action = action
            .clone()
            .or_else(|| id.clone().map(|id| ViewAction::Event { id }));
        let tip: SharedString = match (&reason, link_tip(action.as_ref())) {
            (Some(r), _) => format!("{label}\n{r}").into(),
            (None, Some(link)) => format!("{label}\n{link}").into(),
            (None, None) => label.clone().into(),
        };
        let button_id = id.clone().unwrap_or_default();
        let base = div()
            .flex_none()
            .max_w(px(220.))
            .h(cx.tokens().metrics.control_height)
            .px(px(12.))
            .rounded(cx.tokens().metrics.radius_control)
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(look.sm)
            .whitespace_nowrap();
        let (base, fg) = match style {
            ButtonStyle::Primary => (primary(base, cx), primary_text(cx)),
            ButtonStyle::Secondary => (raised(base, cx), look.p.text.hsla()),
            ButtonStyle::Danger => (
                raised(base, cx).border_color(look.p.rose.alpha(0.5)),
                look.p.rose.hsla(),
            ),
        };
        let el = base
            .text_color(fg)
            .id(eid("button", path))
            .aria_label(SharedString::from(label.clone()))
            .when(off, |d| d.opacity(0.5))
            .when(!off && action.is_some(), |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(action) = action.clone() {
                            let id = if button_id.is_empty() {
                                event_id(&action)
                            } else {
                                button_id.clone()
                            };
                            this.fire(action, id, ViewEventKind::Click, None, cx);
                        }
                    }))
            })
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .test_support()
            .children(kind_icon(icon_name.as_ref(), fg, 14.))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(SharedString::from(label.clone())),
            );
        el.into_any_element()
    }

    fn draw_select(
        &mut self,
        id: &str,
        options: &[SelectOption],
        path: &str,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self
            .selects
            .get(id)
            .map(|s| s.value.clone())
            .unwrap_or_default();
        let shown = options
            .iter()
            .find(|o| o.value == current)
            .map(|o| o.label.clone().unwrap_or_else(|| o.value.clone()))
            .unwrap_or(current.clone());
        let open = self.open_select.as_deref() == Some(id);
        let owner = id.to_owned();
        let head = div()
            .id(eid("select", path))
            .w_full()
            .min_w(px(60.))
            .h(px(FIELD_H))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(look.field_radius)
            .bg(look.p.ground.hsla())
            .border_1()
            .border_color(look.p.border.hsla())
            .text_size(look.sm)
            .cursor_pointer()
            .aria_label(SharedString::from(shown.clone()))
            .aria_expanded(open)
            .test_support()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_select = if this.open_select.as_deref() == Some(owner.as_str()) {
                    None
                } else {
                    Some(owner.clone())
                };
                cx.notify();
            }))
            .child(line(eid("select-value", path), &shown, None).flex_1())
            .child(icon(Icon::ChevronDown, px(12.), look.p.text_subtle.hsla()));
        let card = open.then(|| {
            let rows: Vec<AnyElement> = options
                .iter()
                .enumerate()
                .map(|(i, o)| {
                    let (select, value) = (id.to_owned(), o.value.clone());
                    let chosen = o.value == current;
                    let text = o.label.clone().unwrap_or_else(|| o.value.clone());
                    div()
                        .id(eid("select-option", &format!("{path}.{i}")))
                        .h(px(ROW_H))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(9.))
                        .text_size(look.sm)
                        .text_color(look.p.text.hsla())
                        .cursor_pointer()
                        .hover(|s| s.bg(look.p.surface.hsla()))
                        .when(chosen, |d| d.bg(look.p.surface_selected.hsla()))
                        .aria_label(SharedString::from(text.clone()))
                        .aria_selected(chosen)
                        .test_support()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_select = None;
                            let changed = this.selects.get_mut(&select).is_some_and(|s| {
                                std::mem::replace(&mut s.value, value.clone()) != value
                            });
                            cx.notify();
                            if changed {
                                this.fire(
                                    ViewAction::Event { id: select.clone() },
                                    select.clone(),
                                    ViewEventKind::Change,
                                    Some(value.clone()),
                                    cx,
                                );
                            }
                        }))
                        .child(div().w(px(12.)).children(
                            chosen.then(|| icon(Icon::Check, px(12.), look.p.sage.hsla())),
                        ))
                        .child(
                            line(
                                eid("select-option-text", &format!("{path}.{i}")),
                                &text,
                                None,
                            )
                            .flex_1(),
                        )
                        .into_any_element()
                })
                .collect();
            let close = cx.listener(|this, _: &gpui_kit::MouseDownEvent, _, cx| {
                this.open_select = None;
                cx.notify();
            });
            below(
                dropdown(eid("select-card", path), cx)
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .on_mouse_down_out(close)
                    .children(rows),
            )
        });
        div()
            .relative()
            .w_full()
            .child(head)
            .children(card)
            .into_any_element()
    }

    /// A link in Markdown was clicked: `open_url`'s rules (https and http).
    pub(super) fn open_link(&mut self, url: String, cx: &mut Context<Self>) {
        let url = cut_str(&url).to_owned();
        if url.starts_with("https://") || url.starts_with("http://") {
            self.fire(
                ViewAction::OpenUrl { url },
                String::new(),
                ViewEventKind::Click,
                None,
                cx,
            );
        }
    }
}
