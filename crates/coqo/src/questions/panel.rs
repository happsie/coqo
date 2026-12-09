// SPDX-License-Identifier: Apache-2.0

//! The Questions sidebar pane (design board 2, right column): the window's
//! workspace's open questions and notes, grouped by file, and the answered
//! history.
//!
//! A card shows the kind (and "BLOCKING" while an agent waits), how long ago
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
        AnyElement, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
        Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
    },
    text::markdown,
    widgets::{Icon, TestSupportExt as _, icon, raised, status_dot, tab, tooltip},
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

/// The Questions pane.
pub struct QuestionsPane {
    workspaces: Option<Entity<Workspaces>>,
    store: Option<Entity<WorkspaceQuestions>>,
    showing: Showing,
    filter: Filter,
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
            kind.push_str(" · BLOCKING");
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
        let mut card = div()
            .id(("question-card", id as usize))
            .test_support()
            .px(px(8.))
            .py(px(5.))
            .rounded(px(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .cursor_pointer()
            .bg(if blocking {
                p.sand.alpha(0.08)
            } else {
                p.surface.hsla()
            })
            .when(blocking, |d| d.border_1().border_color(p.sand.alpha(0.3)))
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.seen.insert(id);
                cx.notify();
                window.dispatch_action(Box::new(OpenQuestion { id }), cx)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(m.text_md)
                    .child(dot)
                    .child(
                        div()
                            .id(("question-card-body", id as usize))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .h(px(19.))
                            .line_height(px(19.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(markdown(("question-card-md", id as usize), first_line)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(row_place),
                    )
                    .child(
                        div()
                            .id(("question-card-expand", id as usize))
                            .test_support()
                            .flex_none()
                            .cursor_pointer()
                            .tooltip(move |_, cx| {
                                tooltip(if expanded { "Show less" } else { "Show all" }, cx)
                            })
                            .child(icon(
                                if expanded {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                },
                                px(12.),
                                p.text_subtle.hsla(),
                            ))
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
                        .text_size(m.text_md)
                        .line_height(px(19.))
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
            card = card.child(
                div()
                    .id(("question-card-outcome", id as usize))
                    .test_support()
                    .text_size(m.text_sm)
                    .text_color(p.text_muted.hsla())
                    .pl(px(16.))
                    .overflow_hidden()
                    .when(!expanded, |d| d.max_h(px(18.)).whitespace_nowrap())
                    .child(markdown(("question-card-outcome-md", id as usize), outcome)),
            );
        } else if q.kind == QuestionKind::Confirmation {
            let mut row = div().flex().gap(px(6.)).pl(px(16.));
            for option in &q.options {
                let option_id = option.id.clone();
                let qid = q.id;
                row = row.child(
                    raised(div(), cx)
                        .id(("question-card-option", id as usize * 4 + row_ix(&option.id)))
                        .test_support()
                        .px(px(10.))
                        .py(px(2.))
                        .rounded(px(8.))
                        .text_size(m.text_sm)
                        .cursor_pointer()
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
        let tabs = div()
            .flex()
            .gap(px(6.))
            .child(
                tab(
                    "questions-open",
                    format!("Open {}", open.len()),
                    showing == Showing::Open,
                    cx,
                )
                .test_support()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.show(Showing::Open, cx))),
            )
            .child(
                tab(
                    "questions-answered",
                    format!("Answered {}", closed.len()),
                    showing == Showing::Answered,
                    cx,
                )
                .test_support()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.show(Showing::Answered, cx))),
            );
        let mut filters = div().flex().gap(px(4.)).px(px(4.));
        for (id, label, f) in [
            ("questions-filter-all", "All", Filter::All),
            ("questions-filter-agents", "Agents", Filter::Agents),
            ("questions-filter-yours", "Yours", Filter::Yours),
        ] {
            filters = filters.child(
                div()
                    .id(id)
                    .test_support()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(999.))
                    .text_size(m.text_xs)
                    .cursor_pointer()
                    .map(|d| {
                        if filter == f {
                            d.bg(p.surface.hsla()).text_color(p.text.hsla())
                        } else {
                            d.text_color(p.text_subtle.hsla())
                        }
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.filter(f, cx))),
            );
        }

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
            .gap(px(12.))
            .pt(px(6.))
            .overflow_y_scroll()
            .child(
                div()
                    .id("questions-header")
                    .test_support()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .px(px(4.))
                    .tooltip(|_, cx| {
                        tooltip(
                            "Answers go back to the agent as the result of its question, and are saved in the chat with a link to the code.",
                            cx,
                        )
                    })
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .child("Questions"),
                    )
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child("this workspace"),
                    ),
            )
            .child(tabs)
            .child(filters)
            .child(list)
    }
}
