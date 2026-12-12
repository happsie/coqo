// SPDX-License-Identifier: Apache-2.0

//! The status bar's problems count and the Problems tab (#50). The tab is
//! built like the references results (`codenav::results`): a file row
//! (chevron, glyph, name, folder, count) with its problems indented under
//! it, each with a severity dot, its message, its source and its line.

use std::collections::BTreeSet;
use std::ops::Range;

use coqo_protocol::methods::lsp::{Diagnostic, Location, Target};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, AnyWindowHandle, App, AppContext as _, Context, Empty, Entity, EntityId,
        FocusHandle, Global, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
        UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px, uniform_list,
    },
    serde_json::Value,
    widgets::{Icon, TestSupportExt as _, icon, section_label, status_dot},
};

use super::{Counts, FileProblems, Level, Problems};
use crate::codenav::{Navigator, display_parts, line_label};
use crate::workspace::{Workspaces, WorkspacesEvent};

/// The tab kind.
pub const KIND: &str = "problems";

pub fn init(cx: &mut App) {
    coqo_ui::dock::register_tab_kind(cx, KIND, |_, _, _| None);
}

/// The dot and text colour of a level.
fn tint(level: Level, cx: &App) -> coqo_ui::Rgb {
    let p = &cx.tokens().palette;
    match level {
        Level::Error => p.rose,
        Level::Warning => p.sand,
        Level::Info => p.text_muted,
    }
}

// ---- the status bar --------------------------------------------------------

/// The status bar's count in one window.
struct StatusItem {
    problems: Entity<Problems>,
    window: AnyWindowHandle,
    workspaces: Option<Entity<Workspaces>>,
    /// The workspace this view holds in [`Problems`].
    watching: Option<WorkspaceId>,
    _observe: Vec<Subscription>,
}

#[derive(Default)]
struct StatusViews(Vec<(AnyWindowHandle, Entity<StatusItem>)>);

impl Global for StatusViews {}

pub fn status_item(window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(problems) = Problems::global(cx) else {
        return Empty.into_any_element();
    };
    let handle = window.window_handle();
    let open = cx.windows();
    let views = cx.default_global::<StatusViews>();
    views.0.retain(|(h, _)| *h == handle || open.contains(h));
    if let Some((_, view)) = views.0.iter().find(|(h, _)| *h == handle) {
        return view.clone().into_any_element();
    }
    let workspaces = Workspaces::for_window(window, cx);
    let view = cx.new(|cx| {
        let mut observe = vec![cx.observe(&problems, |_, _, cx| cx.notify()), {
            let id = cx.entity_id();
            cx.on_release(move |this: &mut StatusItem, cx| this.release(id, cx))
        }];
        if let Some(workspaces) = &workspaces {
            observe.push(
                cx.subscribe(workspaces, |this: &mut StatusItem, _, event, cx| {
                    if *event == WorkspacesEvent::CurrentChanged {
                        this.watch(cx);
                        cx.notify();
                    }
                }),
            );
        }
        let mut this = StatusItem {
            problems,
            window: handle,
            workspaces,
            watching: None,
            _observe: observe,
        };
        this.watch(cx);
        this
    });
    cx.default_global::<StatusViews>()
        .0
        .push((handle, view.clone()));
    view.into_any_element()
}

impl StatusItem {
    fn workspace(&self, cx: &App) -> Option<WorkspaceId> {
        Some(self.workspaces.as_ref()?.read(cx).current()?.id.clone())
    }

    /// Follow the window's current workspace, and let go of the last one.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace(cx);
        if ws == self.watching {
            return;
        }
        let id = cx.entity_id();
        let old = std::mem::replace(&mut self.watching, ws.clone());
        self.problems.update(cx, |p, cx| {
            if let Some(ws) = ws {
                p.watch(ws, id, cx);
            }
            if let Some(old) = old {
                p.unwatch(&old, id, cx);
            }
        });
    }

    fn release(&mut self, id: EntityId, cx: &mut App) {
        if let Some(ws) = self.watching.take() {
            self.problems.update(cx, |p, cx| p.unwatch(&ws, id, cx));
        }
    }
}

impl Render for StatusItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace(cx);
        let counts = workspace
            .as_ref()
            .map(|w| self.problems.read(cx).counts(w))
            .unwrap_or_default();
        let p = cx.tokens().palette.clone();
        let colour = if counts.errors > 0 {
            p.rose
        } else if counts.warnings > 0 {
            p.sand
        } else {
            p.sage
        };
        let window = self.window;
        div()
            .id("status-problems")
            .test_support()
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                let (Some(ws), true) = (workspace.clone(), true) else {
                    return;
                };
                window
                    .update(cx, |_, window, cx| open_tab(&ws, window, cx))
                    .ok();
            })
            // Short (#1164): the dot and the count, the dot alone for none;
            // the words in the tooltip.
            .tooltip({
                let label = SharedString::from(counts.label());
                move |_, cx| coqo_ui::widgets::tooltip(label.clone(), cx)
            })
            .child(status_dot(colour, false))
            .when(counts.total() > 0, |d| d.child(counts.total().to_string()))
    }
}

/// Open the Problems tab of `workspace` in `window`, or show the open one.
pub fn open_tab(workspace: &WorkspaceId, window: &mut Window, cx: &mut App) {
    let Some(dock) = crate::shell::Shell::dock_of(window.window_handle(), cx) else {
        return;
    };
    let key = SharedString::from(workspace.to_string());
    if let Some(id) = dock.read(cx).find_tab(KIND, &key, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
        return;
    }
    let workspace = workspace.clone();
    let tab = cx.new(|cx| ProblemsTab::new(workspace, cx));
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}

// ---- the tab ---------------------------------------------------------------

/// The Problems tab of one workspace.
pub struct ProblemsTab {
    workspace: WorkspaceId,
    problems: Entity<Problems>,
    /// Levels filtered out.
    hidden: BTreeSet<Level>,
    folded: BTreeSet<String>,
    /// The visible rows, as indices into the workspace's files. Rebuilt when the
    /// problems, the filters or the folds change, so a frame only draws the
    /// rows in view and clones nothing.
    rows: Vec<Row>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _observe: Subscription,
}

/// One line of the tab.
#[derive(Clone, Copy, Debug)]
enum Row {
    /// A file: its position in [`Problems::files`] and how many problems show.
    File { file: usize, shown: usize },
    /// A problem: its file, its position in the file's diagnostics, and its
    /// position among all problems (the element id).
    Problem {
        file: usize,
        diagnostic: usize,
        ix: usize,
    },
}

impl std::fmt::Debug for ProblemsTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProblemsTab")
            .field("workspace", &self.workspace)
            .finish_non_exhaustive()
    }
}

impl ProblemsTab {
    pub fn new(workspace: WorkspaceId, cx: &mut Context<Self>) -> Self {
        let problems = Problems::global(cx).expect("problems are initialised");
        let observe = cx.observe(&problems, |this, _, cx| {
            this.rebuild(cx);
            cx.notify();
        });
        let mut this = Self {
            workspace,
            problems,
            hidden: BTreeSet::new(),
            folded: BTreeSet::new(),
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _observe: observe,
        };
        this.rebuild(cx);
        this
    }

    pub fn toggle_level(&mut self, level: Level, cx: &mut Context<Self>) {
        if !self.hidden.remove(&level) {
            self.hidden.insert(level);
        }
        self.rebuild(cx);
        cx.notify();
    }

    /// The fold id of a file.
    fn fold_id(f: &FileProblems) -> String {
        format!("{}/{}", f.server, f.uri)
    }

    /// Lay out the rows: a file row per file with a shown problem, then its
    /// problems in line order unless it is folded.
    fn rebuild(&mut self, cx: &App) {
        let mut rows = Vec::new();
        let mut ix = 0;
        let problems = self.problems.read(cx);
        for (file, f) in problems.files(&self.workspace).into_iter().enumerate() {
            let mut shown: Vec<usize> = (0..f.diagnostics.len())
                .filter(|i| self.shows(Level::of(&f.diagnostics[*i])))
                .collect();
            if shown.is_empty() {
                continue;
            }
            rows.push(Row::File {
                file,
                shown: shown.len(),
            });
            if self.folded.contains(&Self::fold_id(f)) {
                continue;
            }
            shown.sort_by_key(|i| {
                let d = &f.diagnostics[*i];
                (d.range.start.line, d.range.start.col)
            });
            for diagnostic in shown {
                rows.push(Row::Problem {
                    file,
                    diagnostic,
                    ix,
                });
                ix += 1;
            }
        }
        self.rows = rows;
    }

    /// Draw the rows in `range`.
    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // Copy out only the rows in view, so the borrow of the problems ends
        // before the rows are built.
        let visible: Vec<(Row, FileProblems, Option<Diagnostic>)> = {
            let files = self.problems.read(cx).files(&self.workspace);
            range
                .filter_map(|r| {
                    let row = *self.rows.get(r)?;
                    let (file, diagnostic) = match row {
                        Row::File { file, .. } => (file, None),
                        Row::Problem {
                            file, diagnostic, ..
                        } => (file, Some(diagnostic)),
                    };
                    let f = files.get(file)?;
                    let d = match diagnostic {
                        Some(i) => Some(f.diagnostics.get(i)?.clone()),
                        None => None,
                    };
                    let lite = FileProblems {
                        diagnostics: f.diagnostics.first().cloned().into_iter().collect(),
                        ..(*f).clone_without_diagnostics()
                    };
                    Some((row, lite, d))
                })
                .collect()
        };
        visible
            .into_iter()
            .map(|(row, f, d)| match (row, d) {
                (Row::File { file, shown }, _) => self.render_file(file, &f, shown, cx),
                (Row::Problem { ix, .. }, Some(d)) => {
                    self.render_problem(ix, &f.target, &f.uri, &d, cx)
                }
                (Row::Problem { .. }, None) => div().into_any_element(),
            })
            .collect()
    }

    /// Whether `level` is shown.
    pub fn shows(&self, level: Level) -> bool {
        !self.hidden.contains(&level)
    }

    /// Jump to a problem.
    fn open(&mut self, location: Location, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            if let Some(nav) = Navigator::for_window(window, cx) {
                nav.update(cx, |nav, cx| {
                    nav.jump(&workspace, &location, None, window, cx)
                });
            }
        });
    }

    fn render_file(
        &self,
        fix: usize,
        f: &FileProblems,
        shown: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let location = Location {
            target: f.target.clone(),
            uri: f.uri.clone(),
            range: f.diagnostics.first().map(|d| d.range).unwrap_or_default(),
            selection: None,
            origin: None,
            server: f.server.clone(),
        };
        let (name, folder) = display_parts(&location);
        let id = Self::fold_id(f);
        let folded = self.folded.contains(&id);
        let toggle = id;
        div()
            .id(("problems-file", fix))
            .test_support()
            .flex_none()
            .h(m.row_height)
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(6.))
            .rounded(px(9.))
            .cursor_pointer()
            .hover(|el| el.bg(p.surface.hsla()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.folded.remove(&toggle) {
                    this.folded.insert(toggle.clone());
                }
                this.rebuild(cx);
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
            .child(crate::files::glyph::render(&name, cx))
            .child(
                div()
                    .flex_none()
                    .text_size(m.text_sm)
                    .text_color(p.text.hsla())
                    .child(SharedString::from(name.clone())),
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
            .child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .rounded(px(7.))
                    .bg(p.surface_strong.hsla())
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(SharedString::from(shown.to_string())),
            )
            .into_any_element()
    }

    fn render_problem(
        &self,
        ix: usize,
        target: &Target,
        uri: &str,
        d: &Diagnostic,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let level = Level::of(d);
        let location = Location {
            target: target.clone(),
            uri: uri.to_owned(),
            range: d.range,
            selection: None,
            origin: None,
            server: d.server.clone(),
        };
        let line = line_label(&d.range);
        let source = d
            .source
            .clone()
            .into_iter()
            .chain(d.code.clone())
            .collect::<Vec<_>>();
        let full: SharedString = d.message.clone().into();
        div()
            .id(("problem", ix))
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
            .hover(|el| el.bg(p.surface.hsla()))
            .on_click(
                cx.listener(move |this, _, window, cx| this.open(location.clone(), window, cx)),
            )
            .child(status_dot(tint(level, cx), false))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(m.text_sm)
                    .text_color(p.text.hsla())
                    .child(SharedString::from(
                        d.message.lines().next().unwrap_or_default().to_owned(),
                    )),
            )
            .when(!source.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(SharedString::from(source.join(" "))),
                )
            })
            .child(
                div()
                    .flex_none()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(SharedString::from(line)),
            )
            .into_any_element()
    }
}

impl TabItem for ProblemsTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        "Problems".into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(self.workspace.to_string().into())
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
                .child("Problems")
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for ProblemsTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let counts: Counts = self.problems.read(cx).counts(&self.workspace);

        let mut filters = Vec::new();
        for (i, level) in Level::ALL.into_iter().enumerate() {
            let on = self.shows(level);
            filters.push(
                div()
                    .id(("problems-filter", i))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(m.control_height_sm)
                    .px(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(m.text_xs)
                    .when(on, |el| el.bg(p.surface_strong.hsla()))
                    .text_color(if on {
                        p.text.hsla()
                    } else {
                        p.text_subtle.hsla()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_level(level, cx)))
                    .child(status_dot(tint(level, cx), false))
                    .child(SharedString::from(format!(
                        "{} {}",
                        level.label(),
                        counts.of(level)
                    )))
                    .into_any_element(),
            );
        }

        let empty = self.rows.is_empty();

        div()
            .id("problems")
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
                    .child(section_label(counts.label(), cx))
                    .children(filters),
            )
            .when(empty, |el| {
                el.child(
                    div()
                        .id("problems-empty")
                        .test_support()
                        .text_size(m.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child("No problems found by the language servers."),
                )
            })
            .child(
                uniform_list(
                    "problems-rows",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| this.render_rows(range, cx)),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
    }
}
