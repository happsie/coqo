// SPDX-License-Identifier: Apache-2.0

//! The `nav-results` tab kind (#451): "References to total", grouped by
//! file, each reference with its line. Built like the Search pane's results
//! (`docs/design/search.md`): a file row (chevron, glyph, name, folder,
//! count, language) and indented reference rows (the line in mono, the
//! symbol tinted, the line number on the right). Clicking a reference
//! opens it, remembered for back. The header says who answered (the
//! language server or the symbol index, #620); the index's references
//! are labelled approximate.

use std::collections::BTreeSet;
use std::rc::Rc;

use coqo_protocol::methods::lsp::{Location, Target};
use coqo_ui::{
    ActiveTokens as _,
    dock::TabItem,
    gpui::{
        AnyElement, App, Context, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
        Task, Window, div, px,
    },
    serde_json::Value,
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, section_label},
};

use super::{
    NavKind, Navigator, Origin, display_parts, language_of, navigator,
    source::{self, AnsweredBy},
};

/// The tab kind.
pub const KIND: &str = "nav-results";

/// One file's references.
#[derive(Clone, Debug)]
pub struct Group {
    /// The file's name and folder (or a virtual document's).
    pub name: String,
    pub folder: String,
    /// Indexes into the locations.
    pub items: Vec<usize>,
}

/// Group `locations` by document, in the order the server gave them,
/// workspace files first.
pub fn group(locations: &[Location]) -> Vec<Group> {
    let mut groups: Vec<(String, Group)> = Vec::new();
    for (ix, l) in locations.iter().enumerate() {
        let id = match &l.target {
            Target::Workspace { root, path } => format!("0/{}/{path}", root.0),
            _ => format!("1/{}", l.uri),
        };
        match groups.iter_mut().find(|(k, _)| *k == id) {
            Some((_, g)) => g.items.push(ix),
            None => {
                let (name, folder) = display_parts(l);
                groups.push((
                    id,
                    Group {
                        name,
                        folder,
                        items: vec![ix],
                    },
                ));
            }
        }
    }
    groups.sort_by(|a, b| a.0[..1].cmp(&b.0[..1]));
    groups.into_iter().map(|(_, g)| g).collect()
}

/// A references tab.
pub struct ResultsTab {
    origin: Origin,
    locations: Vec<Location>,
    groups: Vec<Group>,
    previews: Vec<Option<String>>,
    approximate: bool,
    source: AnsweredBy,
    folded: BTreeSet<usize>,
    focus: FocusHandle,
    _previews: Task<()>,
}

impl std::fmt::Debug for ResultsTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResultsTab")
            .field("origin", &self.origin)
            .field("locations", &self.locations.len())
            .finish_non_exhaustive()
    }
}

impl ResultsTab {
    pub fn new(
        origin: Origin,
        locations: Vec<Location>,
        approximate: bool,
        source: AnsweredBy,
        roots: Rc<navigator::Roots>,
        cx: &mut Context<Self>,
    ) -> Self {
        let previews =
            navigator::load_previews(locations.clone(), roots, cx, |this: &mut Self, p, _| {
                this.previews = p;
            });
        Self {
            groups: group(&locations),
            origin,
            locations,
            previews: Vec::new(),
            approximate,
            source,
            folded: BTreeSet::new(),
            focus: cx.focus_handle(),
            _previews: previews,
        }
    }

    #[cfg(test)]
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    #[cfg(test)]
    pub fn source(&self) -> &AnsweredBy {
        &self.source
    }

    #[cfg(test)]
    pub fn previews(&self) -> &[Option<String>] {
        &self.previews
    }

    /// Open reference `ix`.
    pub fn open(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(location) = self.locations.get(ix).cloned() else {
            return;
        };
        let workspace = self.origin.workspace.clone();
        // After this tab's update: the jump reads the active tab (this one)
        // for where the user was.
        window.defer(cx, move |window, cx| {
            if let Some(nav) = Navigator::for_window(window, cx) {
                nav.update(cx, |nav, cx| {
                    nav.jump(&workspace, &location, None, window, cx)
                });
            }
        });
    }

    fn title_text(&self) -> String {
        match &self.origin.word {
            Some(w) => format!("References to {w}"),
            None => "References".to_owned(),
        }
    }

    fn render_reference(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let location = &self.locations[ix];
        let preview = self.previews.get(ix).cloned().flatten();
        let word = self.origin.word.clone();
        let line = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_family(m.font_mono.clone())
            .text_size(m.text_xs)
            .text_color(p.text_muted.hsla());
        let full: SharedString = preview
            .clone()
            .map(SharedString::from)
            .unwrap_or_else(|| SharedString::from(display_parts(location).0));
        let line = match (preview, word) {
            (Some(text), Some(word)) if text.contains(word.as_str()) => {
                // The preview lost its indent, so the reference is the last
                // occurrence at or before its column.
                let col = location.range.start.col as usize;
                let at = text
                    .match_indices(word.as_str())
                    .map(|(i, _)| i)
                    .take_while(|i| *i <= col)
                    .last()
                    .unwrap_or(0);
                let (before, rest) = text.split_at(at);
                let (hit, after) = rest.split_at(word.len());
                line.flex()
                    .child(SharedString::from(before.to_owned()))
                    .child(
                        div()
                            .rounded(px(3.))
                            .bg(p.sand.hsla().opacity(0.28))
                            .text_color(p.text.hsla())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(SharedString::from(hit.to_owned())),
                    )
                    .child(SharedString::from(after.to_owned()))
            }
            (Some(text), _) => line.child(SharedString::from(text)),
            (None, _) => line.child(SharedString::from(display_parts(location).0)),
        };
        div()
            .id(("nav-ref", ix))
            .test_support()
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(full.clone(), cx))
            .flex_none()
            .h(m.row_height)
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(26.))
            .pr(px(10.))
            .rounded(px(9.))
            .cursor_pointer()
            .hover(|d| d.bg(p.surface.hsla()))
            .on_click(cx.listener(move |this, _, window, cx| this.open(ix, window, cx)))
            .child(line)
            .child(
                div()
                    .flex_none()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(super::line_label(&location.range)),
            )
            .into_any_element()
    }
}

impl TabItem for ResultsTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.title_text().into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(
            format!(
                "{}/{}/{}:{}:{}",
                self.origin.workspace,
                self.origin.root,
                self.origin.path,
                self.origin.at.line,
                self.origin.at.col
            )
            .into(),
        )
    }

    fn save(&self, _: &App) -> Value {
        Value::Null
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::Search, px(12.), p.text_muted.hsla()))
                .child(self.title_text())
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for ResultsTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let files = self.groups.len();
        let count = self.locations.len();
        let header = format!(
            "{count} {} in {files} {}",
            if count == 1 {
                "reference"
            } else {
                "references"
            },
            if files == 1 { "file" } else { "files" }
        );
        let mut rows: Vec<AnyElement> = Vec::new();
        for (gix, g) in self.groups.clone().into_iter().enumerate() {
            let folded = self.folded.contains(&gix);
            let language = language_of(&self.locations[g.items[0]]);
            rows.push(
                div()
                    .id(("nav-ref-file", gix))
                    .test_support()
                    .flex_none()
                    .h(m.row_height)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.surface.hsla()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.folded.remove(&gix) {
                            this.folded.insert(gix);
                        }
                        cx.notify();
                    }))
                    .child(icon(
                        if folded {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        },
                        px(12.),
                        p.text_subtle.hsla(),
                    ))
                    .child(crate::files::glyph::render(&g.name, cx))
                    .child(
                        div()
                            .flex_none()
                            .text_size(m.text_sm)
                            .text_color(p.text.hsla())
                            .child(SharedString::from(g.name.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(SharedString::from(g.folder.clone())),
                    )
                    .children(language.map(|l| navigator::language_chip(l, cx)))
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .rounded(px(7.))
                            .bg(p.surface_strong.hsla())
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(SharedString::from(g.items.len().to_string())),
                    )
                    .into_any_element(),
            );
            if !folded {
                for ix in g.items {
                    rows.push(self.render_reference(ix, cx));
                }
            }
        }
        div()
            .id("nav-results")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.))
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_label(header, cx))
                    .when(self.approximate, |row| {
                        row.child(
                            div()
                                .id("nav-results-approximate")
                                .test_support()
                                .text_size(m.text_xs)
                                .text_color(p.sand.hsla())
                                .child("· approximate"),
                        )
                    })
                    .child(source::chip(
                        "nav-results-source",
                        &self.source,
                        NavKind::References,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("nav-results-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod unit {
    use super::*;
    use coqo_protocol::methods::{
        lsp::{Pos, TextRange},
        workspace::RootId,
    };

    fn at(target: Target, uri: &str, line: u32) -> Location {
        Location {
            target,
            uri: uri.into(),
            range: TextRange::new(Pos::new(line, 0), Pos::new(line, 1)),
            selection: None,
            origin: None,
            server: "s".into(),
        }
    }

    #[test]
    fn references_group_by_file_workspace_first() {
        let ws = |p: &str| Target::Workspace {
            root: RootId(0),
            path: p.into(),
        };
        let jar = Target::Virtual {
            scheme: "jar".into(),
            name: "List.class".into(),
            binary_name: None,
            archive: Some("/deps/lib.jar".into()),
            fetchable: true,
        };
        let locations = vec![
            at(jar, "jar:x", 0),
            at(ws("src/Cart.kt"), "file:///c", 1),
            at(ws("src/Order.java"), "file:///o", 2),
            at(ws("src/Cart.kt"), "file:///c", 5),
        ];
        let groups = group(&locations);
        let names: Vec<_> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Cart.kt", "Order.java", "List.class"]);
        assert_eq!(groups[0].items, vec![1, 3]);
        assert_eq!(groups[0].folder, "src");
    }
}
