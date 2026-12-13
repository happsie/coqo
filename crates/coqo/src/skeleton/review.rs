// SPDX-License-Identifier: Apache-2.0

//! The `skeleton` tab kind: the review of one skeleton (ADR 0064).
//!
//! A placeholder until the map review is built: it shows the revision's
//! title, where it stands and its counts, lets the user answer the
//! decisions, and keeps **Approve** and **Send back**.

use coqo_protocol::methods::skeletons::{
    self as skm, AnswerDecisionParams, ApproveSkeletonParams, SendBackSkeletonParams, Skeleton,
    SkeletonChangesParams, SkeletonId, SkeletonParams, SkeletonState,
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, FocusHandle, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
        Styled as _, Task, Window, div, px,
    },
    serde_json::{Value, json},
    widgets::{ButtonKind, Icon, TestSupportExt as _, button, icon},
};

use crate::daemon::{Daemon, DaemonError, DaemonEvent};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "skeleton";

/// The de-duplication key of a review tab.
pub fn key(id: &SkeletonId) -> String {
    id.0.clone()
}

/// Recreate a saved review tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let id = SkeletonId(state.get("id")?.as_str()?.to_owned());
    Some(AnyTab::new(
        cx.new(|cx| SkeletonReview::new(id, window, cx)),
    ))
}

/// The review of one skeleton.
pub struct SkeletonReview {
    id: SkeletonId,
    skeleton: Option<Skeleton>,
    error: Option<String>,
    notice: Option<String>,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    _changes: Option<Task<()>>,
    _request: Option<Task<()>>,
    _subscriptions: Vec<coqo_ui::gpui::Subscription>,
}

fn message(err: DaemonError) -> String {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

impl SkeletonReview {
    pub fn new(id: SkeletonId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(
                cx.subscribe_in(&daemon, window, |this, _, event, window, cx| {
                    if *event == DaemonEvent::Connected {
                        this.follow(window, cx);
                        this.load(window, cx);
                    }
                }),
            );
        }
        let mut this = Self {
            id,
            skeleton: None,
            error: None,
            notice: None,
            focus: cx.focus_handle(),
            _load: None,
            _changes: None,
            _request: None,
            _subscriptions: subscriptions,
        };
        this.follow(window, cx);
        this.load(window, cx);
        this
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let subscribe = daemon
            .read(cx)
            .subscribe::<skm::Changes>(SkeletonChangesParams { workspace: None });
        let id = self.id.clone();
        self._changes = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(mut events) = subscribe.await else {
                return;
            };
            while let Some(Ok(change)) = events.next().await {
                if change.summary.id != id {
                    continue;
                }
                if this
                    .update_in(cx, |this, window, cx| this.load(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    /// `skeletons/get`, the latest revision.
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: self.id.clone(),
            revision: None,
        });
        self._load = Some(cx.spawn_in(window, async move |this, cx| {
            let result = get.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(s) => {
                        this.error = None;
                        this.skeleton = Some(s);
                    }
                    Err(e) => this.error = Some(message(e)),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn answer(
        &mut self,
        decision: &str,
        option: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(s), Some(daemon)) = (self.skeleton.as_ref(), Daemon::global(cx)) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<skm::Answer>(AnswerDecisionParams {
                id: s.id.clone(),
                revision: s.revision,
                decision: decision.to_owned(),
                option: Some(option.to_owned()),
                text: None,
            });
        self.request(call, window, cx);
    }

    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(s), Some(daemon)) = (self.skeleton.as_ref(), Daemon::global(cx)) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<skm::Approve>(ApproveSkeletonParams {
                id: s.id.clone(),
                revision: s.revision,
                mode: None,
                note: None,
                with_notes: false,
            });
        self.request(call, window, cx);
    }

    fn send_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(s), Some(daemon)) = (self.skeleton.as_ref(), Daemon::global(cx)) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<skm::SendBack>(SendBackSkeletonParams {
                id: s.id.clone(),
                revision: s.revision,
                note: None,
            });
        self.request(call, window, cx);
    }

    fn request<T: Send + 'static>(
        &mut self,
        call: impl std::future::Future<Output = Result<T, DaemonError>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                if let Err(e) = result {
                    this.notice = Some(message(e));
                }
                this.load(window, cx);
                cx.notify();
            })
            .ok();
        }));
    }
}

impl coqo_ui::gpui::Focusable for SkeletonReview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SkeletonReview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let root = div()
            .id("skeleton-review")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(16.))
            .bg(p.panel.hsla())
            .font_family(m.font_ui.clone())
            .text_size(m.text_md)
            .text_color(p.text.hsla());
        let Some(s) = self.skeleton.clone() else {
            return root.child(
                div()
                    .id("skeleton-loading")
                    .test_support()
                    .text_color(p.text_muted.hsla())
                    .child(
                        self.error
                            .clone()
                            .unwrap_or_else(|| "Loading the skeleton…".to_owned()),
                    ),
            );
        };
        let sum = s.summary();
        let open = s.state == SkeletonState::Proposed;
        let mut root = root
            .child(div().child(SharedString::from(s.title.clone())))
            .child(
                div()
                    .text_color(p.text_muted.hsla())
                    .child(SharedString::from(format!(
                        "r{} · {} · {}, {}, {}",
                        s.revision,
                        crate::chat::tab::skeletons::state_label(s.state),
                        super::count(sum.boxes as usize, "box", "boxes"),
                        super::count(sum.steps as usize, "step", "steps"),
                        super::count(sum.decisions as usize, "decision", "decisions"),
                    ))),
            )
            .child(
                div()
                    .text_color(p.text_subtle.hsla())
                    .child("The map review is coming."),
            );
        for d in &s.decisions {
            let mut row = div()
                .id(SharedString::from(format!("skeleton-decision-{}", d.id)))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(Icon::ListTree, px(13.), p.blue.hsla()))
                .child(SharedString::from(d.question.clone()));
            if let Some(a) = &d.answer {
                let given = a
                    .option
                    .clone()
                    .or_else(|| a.text.clone())
                    .unwrap_or_default();
                row = row.child(
                    div()
                        .text_color(p.sage.hsla())
                        .child(SharedString::from(given)),
                );
            } else if open {
                for (ix, option) in d.options.iter().enumerate() {
                    let (id, label) = (d.id.clone(), option.clone());
                    row = row.child(
                        button(
                            SharedString::from(format!("skeleton-answer-{}-{ix}", d.id)),
                            SharedString::from(option.clone()),
                            ButtonKind::Raised,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.answer(&id, &label, window, cx),
                        )),
                    );
                }
            }
            root = root.child(row);
        }
        if let Some(notice) = self.notice.clone() {
            root = root.child(
                div()
                    .id("skeleton-notice")
                    .test_support()
                    .text_color(p.sand.hsla())
                    .child(notice),
            );
        }
        if open {
            let blocked = !s.review_gaps().is_empty();
            root = root.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button("skeleton-send-back", "Send back", ButtonKind::Raised, cx).on_click(
                            cx.listener(|this, _, window, cx| this.send_back(window, cx)),
                        ),
                    )
                    .child(
                        coqo_ui::widgets::button_frame_enabled(
                            ButtonKind::Primary,
                            false,
                            !blocked,
                            cx,
                        )
                        .id("skeleton-approve")
                        .test_support()
                        .child("Approve")
                        .on_click(cx.listener(|this, _, window, cx| this.approve(window, cx))),
                    ),
            );
        }
        root
    }
}

impl TabItem for SkeletonReview {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        match &self.skeleton {
            Some(s) => format!("Skeleton · {}", s.title).into(),
            None => "Skeleton".into(),
        }
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::ListTree)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.id).into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "id": self.id.0 })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(Icon::ListTree, px(14.), p.blue.hsla()))
                .child(div().max_w(px(240.)).truncate().child(self.title(cx)))
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}
