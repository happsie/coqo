// SPDX-License-Identifier: Apache-2.0

//! The Questions sidebar pane (design board 2, right column): the window's
//! workspace's open questions and notes, grouped by file, and the answered
//! history.
//!
//! A card shows the kind (and "blocks the agent" while an agent waits), how long ago
//! it was asked, the question's first line and where it is pinned. Clicking
//! a card shows it in its file with the popover open ([`OpenQuestion`]). A
//! confirmation can be answered right on its card (Yes / No).
//!
//! Threads the user started (#229) are listed too; a filter shows all, the
//! agents' questions only, or the user's threads only.

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::questions::{AnswerParams, Question, QuestionKind, QuestionStatus};
use coqo_ui::{
    ActiveTokens as _,
    dock::Dock,
    gpui::{
        AnyElement, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
        WeakEntity, Window, div, prelude::FluentBuilder as _, px,
    },
    popup::{below, dropdown},
    text::markdown,
    theme::Metrics,
    widgets::{
        ButtonKind, ButtonSize, Icon, TestSupportExt as _, button_frame, button_frame_sized, icon,
        icon_button, menu_item, segment, segmented, status_dot, tooltip,
    },
};

use super::{
    OpenQuestion, WorkspaceQuestions, ago_short, anchor_line, answer, answer_text, kind_color,
    kind_label, location, primary_anchor, questions_for,
};
use crate::workspace::{Workspaces, WorkspacesEvent};

/// Which list the pane shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Showing {
    Open,
    Answered,
}

/// Whose questions the pane lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    /// Asked by agents.
    Agents,
    /// Threads the user started.
    Yours,
}

impl Filter {
    fn keeps(self, q: &Question) -> bool {
        match self {
            Filter::All => true,
            Filter::Agents => !q.author.is_user(),
            Filter::Yours => q.author.is_user(),
        }
    }
}

/// The filter's choices: id, label, filter.
const FILTERS: [(&str, &str, Filter); 3] = [
    ("questions-filter-all", "All", Filter::All),
    ("questions-filter-agents", "Agents", Filter::Agents),
    ("questions-filter-yours", "Yours", Filter::Yours),
];

/// The Questions pane.
pub struct QuestionsPane {
    workspaces: Option<Entity<Workspaces>>,
    store: Option<Entity<WorkspaceQuestions>>,
    showing: Showing,
    filter: Filter,
    /// The filter's dropdown is open.
    filter_open: bool,
    /// Cards the user opened out to the whole text.
    expanded: HashSet<u64>,
    /// Questions the user has looked at; the rest are unread.
    seen: HashSet<u64>,
    /// Why answering a card failed, by question.
    errors: HashMap<u64, String>,
    _store: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for QuestionsPane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuestionsPane")
            .field("showing", &self.showing)
            .finish_non_exhaustive()
    }
}

impl QuestionsPane {
    pub fn new(_dock: WeakEntity<Dock>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workspaces = Workspaces::for_window(window, cx);
        let mut subscriptions = Vec::new();
        if let Some(workspaces) = &workspaces {
            subscriptions.push(cx.subscribe(workspaces, |this, _, event, cx| {
                if *event == WorkspacesEvent::CurrentChanged {
                    this.follow_current(cx);
                }
            }));
        }
        let mut this = Self {
            workspaces,
            store: None,
            showing: Showing::Open,
            filter: Filter::All,
            filter_open: false,
            expanded: HashSet::new(),
            seen: HashSet::new(),
            errors: HashMap::new(),
            _store: None,
            _subscriptions: subscriptions,
        };
        this.follow_current(cx);
        this
    }

    fn follow_current(&mut self, cx: &mut Context<Self>) {
        let current = self
            .workspaces
            .as_ref()
            .and_then(|w| w.read(cx).current().map(|c| c.id.clone()));
        self.store = current.and_then(|id| questions_for(&id, cx));
        self._store = self
            .store
            .as_ref()
            .map(|store| cx.observe(store, |_, _, cx| cx.notify()));
        cx.notify();
    }

    /// Show the open questions or the answered ones.
    pub fn show(&mut self, showing: Showing, cx: &mut Context<Self>) {
        self.showing = showing;
        cx.notify();
    }

    /// List only these.
    pub fn filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        cx.notify();
    }

    fn render_card(&self, q: &Question, under_file: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let blocking = q.waiting && q.status == QuestionStatus::Open;
        let mut kind = kind_label(q).to_owned();
        if blocking {
            kind.push_str(" · blocks the agent");
        }
        let body = q.body.trim().to_owned();
        let expanded = self.expanded.contains(&q.id.0);
        let unread = q.status == QuestionStatus::Open && !self.seen.contains(&q.id.0);
        let full_place = primary_anchor(q).map(location).unwrap_or_default();
        // Under a file header the path is already said; the row keeps the line.
        let row_place = match (under_file, full_place.rsplit_once(':')) {
            (true, Some((_, lines))) => format!(":{lines}"),
            _ => full_place.clone(),
        };
        let mut place = full_place.clone();
        if q.anchors.len() > 1 {
            let more = q.anchors.len() - 1;
            place.push_str(&format!(
                " · +{more} anchor{}",
                if more > 1 { "s" } else { "" }
            ));
        }
        let when = match q.closed_at {
            Some(closed) if q.status != QuestionStatus::Open => ago_short(closed),
            _ => ago_short(q.created_at),
        };
        let id = q.id.0;
        let color = kind_color(q, cx);
        let tip = format!(
            "{} · {}{}",
            kind,
            if place.is_empty() {
                "not anchored"
            } else {
                &place
            },
            if unread { " · unread" } else { "" }
        );
        let first_line = body
            .lines()
            .next()
            .unwrap_or_default()
            .trim_start_matches('#')
            .trim()
            .to_owned();
        let dot = if unread {
            status_dot(color, blocking)
                .id(("question-card-unread", id as usize))
                .test_support()
        } else {
            status_dot(color, blocking)
                .opacity(0.45)
                .id(("question-card-read", id as usize))
                .test_support()
        };
        let when_text = when.clone();
        let tip = format!("{tip} · {when_text}\n\n{body}");
        // The question as plain text, up to two lines (#1212: it is what the
        // user acts on); the whole of it, Markdown and all, opens out below.
        let question = coqo_protocol::text::plain(&first_line);
        let (fill, ring) = (
            p.panel_raised.mix(p.sand, 0.06),
            p.panel_raised.mix(p.sand, 0.22),
        );
        let mut card = div()
            .id(("question-card", id as usize))
            .test_support()
            .group(SharedString::from(format!("question-card-{id}")))
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(2.))
            .px(px(8.))
            .py(px(4.))
            .min_h(m.row_height)
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            // Board 2: plain rows; the one that blocks an agent is tinted.
            .when(blocking, |d| {
                d.bg(fill.hsla()).border_1().border_color(ring.hsla())
            })
            .when(!blocking, |d| d.hover(|s| s.bg(p.surface_selected.hsla())))
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.seen.insert(id);
                cx.notify();
                window.dispatch_action(Box::new(OpenQuestion { id }), cx)
            }))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .text_size(m.text_sm)
                    .child(
                        // The dot sits on the first line's middle.
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(Metrics::line(m.text_sm))
                            .child(dot),
                    )
                    .child(
                        div()
                            .id(("question-card-body", id as usize))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_color(if unread { p.text } else { p.text_muted }.hsla())
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(question),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(Metrics::line(m.text_sm))
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_label)
                            .text_color(p.text_subtle.hsla())
                            .child(row_place),
                    )
                    .child(
                        icon_button(
                            ("question-card-expand", id as usize),
                            if expanded {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            },
                            true,
                            cx,
                        )
                        .test_support()
                        .tooltip(move |_, cx| {
                            tooltip(if expanded { "Show less" } else { "Show all" }, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.expanded.remove(&id) {
                                this.expanded.insert(id);
                            }
                            this.seen.insert(id);
                            cx.notify();
                        })),
                    ),
            )
            .when(expanded, |d| {
                d.child(
                    div()
                        .id(("question-card-full", id as usize))
                        .test_support()
                        .pl(px(16.))
                        .pr(px(4.))
                        .pb(px(4.))
                        .text_size(m.text_sm)
                        .child(markdown(
                            ("question-card-full-md", id as usize),
                            body.clone(),
                        )),
                )
            });
        if q.status != QuestionStatus::Open {
            let outcome = match q.status {
                QuestionStatus::Dismissed => "Dismissed".to_owned(),
                _ => format!("**Answered:** {}", answer_text(q).unwrap_or_default()),
            };
            let folded = coqo_protocol::text::plain(&outcome).replace('\n', " ");
            card = card.child(
                div()
                    .id(("question-card-outcome", id as usize))
                    .test_support()
                    .text_size(m.text_sm)
                    .text_color(p.text_muted.hsla())
                    .pl(px(16.))
                    .min_w_0()
                    .map(|d| {
                        if expanded {
                            d.child(markdown(("question-card-outcome-md", id as usize), outcome))
                        } else {
                            d.overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(folded)
                        }
                    }),
            );
        } else if q.kind == QuestionKind::Confirmation {
            let mut row = div().flex().gap(px(6.)).pl(px(16.));
            for option in &q.options {
                let option_id = option.id.clone();
                let qid = q.id;
                row = row.child(
                    button_frame(ButtonKind::Raised, true, cx)
                        .id(("question-card-option", id as usize * 4 + row_ix(&option.id)))
                        .test_support()
                        .child(option.label.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(store) = this.store.clone() {
                                this.errors.remove(&qid.0);
                                let task = answer(
                                    &store,
                                    AnswerParams {
                                        id: qid,
                                        option: Some(option_id.clone()),
                                        text: None,
                                    },
                                    cx,
                                );
                                cx.spawn(async move |this, cx| {
                                    if let Err(e) = task.await {
                                        this.update(cx, |this, cx| {
                                            this.errors.insert(
                                                qid.0,
                                                format!("Couldn't send the answer: {e}"),
                                            );
                                            cx.notify();
                                        })
                                        .ok();
                                    }
                                })
                                .detach();
                            }
                        })),
                );
            }
            card = card.child(row);
            if let Some(e) = self.errors.get(&id) {
                card = card.child(
                    div()
                        .id(("question-card-error", id as usize))
                        .test_support()
                        .text_size(m.text_sm)
                        .text_color(p.rose.hsla())
                        .child(SharedString::from(e.clone())),
                );
            }
        }
        card.into_any_element()
    }
}

/// A stable index for a confirmation's option ids.
fn row_ix(option: &str) -> usize {
    match option {
        "yes" => 0,
        "no" => 1,
        _ => 2,
    }
}

impl Render for QuestionsPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let filter = self.filter;
        let (open, closed): (Vec<Question>, Vec<Question>) = match &self.store {
            Some(store) => {
                let store = store.read(cx);
                // By file, then line.
                let mut open: Vec<Question> = store
                    .open()
                    .into_iter()
                    .filter(|q| filter.keeps(q))
                    .cloned()
                    .collect();
                open.sort_by_cached_key(|q| {
                    let a = primary_anchor(q);
                    (
                        a.map_or(0, |a| a.anchor.root.0),
                        a.map(|a| a.anchor.path.clone()).unwrap_or_default(),
                        a.map_or(0, anchor_line),
                        q.id,
                    )
                });
                let closed = store
                    .closed()
                    .into_iter()
                    .filter(|q| filter.keeps(q))
                    .cloned()
                    .collect();
                (open, closed)
            }
            None => (Vec::new(), Vec::new()),
        };
        let showing = self.showing;
        // Board 2: Open / Answered as a segmented choice; who asked is a
        // small dropdown beside it, so the header stays one row in the
        // sidebar's width.
        let tabs = segmented(p.ground, cx)
            .child(
                segment(
                    "questions-open",
                    counted("Open", open.len()),
                    showing == Showing::Open,
                    cx,
                )
                .test_support()
                .on_click(cx.listener(|this, _, _, cx| this.show(Showing::Open, cx))),
            )
            .child(
                segment(
                    "questions-answered",
                    counted("Answered", closed.len()),
                    showing == Showing::Answered,
                    cx,
                )
                .test_support()
                .on_click(cx.listener(|this, _, _, cx| this.show(Showing::Answered, cx))),
            );
        let filter_menu = self.filter_open.then(|| {
            let mut menu = dropdown("questions-filter-menu", cx)
                .test_support()
                .w(px(150.));
            for (id, label, f) in FILTERS {
                menu = menu.child(
                    menu_item(id, cx)
                        .test_support()
                        .mx_0()
                        .text_color(if filter == f { p.text } else { p.text_muted }.hsla())
                        .child(div().w(px(14.)).flex_none().when(filter == f, |d| {
                            d.child(icon(Icon::Check, px(13.), p.sage.hsla()))
                        }))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter_open = false;
                            this.filter(f, cx);
                        })),
                );
            }
            menu.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.filter_open = false;
                cx.notify();
            }))
        });
        let filter_label = FILTERS
            .iter()
            .find(|(_, _, f)| *f == filter)
            .map_or("All", |(_, label, _)| *label);
        let filters = div()
            .relative()
            .flex_none()
            .child(
                button_frame_sized(ButtonKind::Ghost, ButtonSize::Compact, cx)
                    .id("questions-filter")
                    .test_support()
                    .child(filter_label)
                    .child(icon(Icon::ChevronDown, px(12.), p.text_subtle.hsla()))
                    .tooltip(|_, cx| tooltip("Whose questions: all, the agents' or yours", cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.filter_open = !this.filter_open;
                        cx.notify();
                    })),
            )
            .children(filter_menu.map(|menu| below(div().w(px(150.)).child(menu))));

        let mut list = div().flex().flex_col().gap(px(3.));
        let shown = match showing {
            Showing::Open => &open,
            Showing::Answered => &closed,
        };
        if shown.is_empty() {
            list = list.child(
                div()
                    .id("questions-empty")
                    .test_support()
                    .px_2()
                    .py_1()
                    .text_size(m.text_sm)
                    .text_color(p.text_subtle.hsla())
                    .child(match showing {
                        Showing::Open => "No open questions. When an agent asks about your code, it shows here and in the file.",
                        Showing::Answered => "Nothing answered yet.",
                    }),
            );
        }
        let mut last_file: Option<String> = None;
        for q in shown {
            if showing == Showing::Open {
                let file = primary_anchor(q).map(|a| a.anchor.path.clone());
                if file != last_file {
                    if let Some(file) = &file {
                        list = list.child(
                            div()
                                .pt(px(4.))
                                .px(px(4.))
                                .font_family(m.font_mono.clone())
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child(file.clone()),
                        );
                    }
                    last_file = file;
                }
            }
            list = list.child(self.render_card(
                q,
                showing == Showing::Open && primary_anchor(q).is_some(),
                cx,
            ));
        }

        div()
            .id("questions-pane")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(6.))
            .overflow_y_scroll()
            .child(
                div()
                    .id("questions-header")
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .tooltip(|_, cx| {
                        tooltip(
                            "Questions in this workspace. Answers go back to the agent as the result of its question, and are saved in the chat with a link to the code.",
                            cx,
                        )
                    })
                    .child(tabs)
                    .child(filters),
            )
            .child(list)
    }
}

/// A segment's label with its count: "Open 2", and "Answered" at zero
/// (declutter rule 5: a zero count shows without the number).
pub(crate) fn counted(label: &str, n: usize) -> String {
    match n {
        0 => label.to_owned(),
        n => format!("{label} {n}"),
    }
}
