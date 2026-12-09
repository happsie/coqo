// SPDX-License-Identifier: Apache-2.0

//! The body of a comment thread's card, whoever keeps the thread: a pull
//! request's review threads ([`crate::pr_view::threads`], kept on the
//! host) and the local threads ([`super::overlay`], kept by coqod) draw
//! their cards with [`render_thread`].
//!
//! What differs between the two is behind [`CardBackend`], which each
//! overlay's state implements:
//!
//! - **What a card shows** ([`CardBackend::thread_view`],
//!   [`CardBackend::comment_view`]): the authors, the comments' state
//!   ("PENDING", or a PR's "SAVING" and "NOT SAVED"), who can edit or
//!   delete what, how replying works, whether and how a thread resolves,
//!   when it folds and what its folded line says.
//! - **What its buttons do**: reply, resolve, edit, delete, discard, and a
//!   PR's retry of a comment that failed to save.
//! - **How it looks** ([`CardLook`]): the two kinds of card have kept their
//!   own spacing, fields and buttons; each difference is one field there.
//! - **Element ids** ([`CardBackend::element`]), so each overlay's ids stay
//!   what they were.

use coqo_protocol::methods::threads::{Author, Comment, CommentId, Thread, ThreadId, ThreadLines};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Context, Div, ElementId, Entity, FontWeight, Hsla,
        InteractiveElement as _, IntoElement, ParentElement as _, Stateful,
        StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
    },
    input::PromptInput,
    text::markdown,
    widgets::{FluentBuilder as _, TestSupportExt as _, popover, tooltip},
};

use super::card::{
    self, FieldLook, error_line, field_box, first_line, flat, go_button, lines_label, raised_button,
};

/// A part of a card, for its element id ([`CardBackend::element`]). The
/// comment parts are numbered by comment, the others by thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The card, or its folded line.
    Thread,
    /// One comment.
    Comment,
    /// A comment's text.
    CommentBody,
    /// A comment's state: "PENDING", "SAVING", "NOT SAVED".
    Badge,
    Edit,
    Delete,
    /// Saves an edit.
    Save,
    /// Cancels an edit.
    CancelEdit,
    /// Sends a comment that failed to save again.
    Retry,
    /// Throws a comment that failed to save away.
    DiscardSend,
    /// Why a comment failed to save.
    SendError,
    /// The closed reply field, which opens it.
    Reply,
    /// Adds the reply.
    SendReply,
    /// Closes the open reply field.
    CancelReply,
    Resolve,
    /// Discards the user's pending comments on the thread.
    DiscardPending,
    /// Opens a folded thread.
    Show,
    /// Folds a resolved thread again.
    Hide,
    /// The thread's last error.
    Error,
    /// The label over the code an outdated thread was written on.
    Stale,
}

/// A comment's state, as its badge says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// In the user's pending review.
    Pending,
    /// On its way to the host.
    Saving,
    /// The host refused it.
    NotSaved,
}

/// What a card shows of one comment.
#[derive(Clone, Debug)]
pub struct CommentView {
    /// The avatar's letter.
    pub letter: String,
    pub name: String,
    /// After the name: "on GitHub · 1h".
    pub meta: Option<String>,
    pub badge: Option<Badge>,
    /// Its write failed: why. Shows with Retry and Discard.
    pub failed: Option<String>,
    /// The field it is edited in, while it is.
    pub editing: Option<Entity<PromptInput>>,
    pub can_edit: bool,
    pub can_delete: bool,
}

/// How a thread is replied to.
#[derive(Clone, Debug)]
pub enum Reply {
    /// A field that is always there, and a Reply button (local threads).
    /// `None` until the field is made.
    Field(Option<Entity<PromptInput>>),
    /// A closed field that opens on a click; dimmed when the thread can't
    /// be replied to (a pull request's).
    Closed { enabled: bool },
    /// The open field, "Add to my review" and Cancel.
    Open(Entity<PromptInput>),
}

/// The Resolve (or reopen) button.
#[derive(Clone, Debug)]
pub struct Resolve {
    pub label: &'static str,
    pub tip: Option<String>,
}

/// What a card shows of a thread, around its comments.
#[derive(Clone, Debug)]
pub struct ThreadView {
    /// Folded to one line: what the line says ("Resolved · \"…\"").
    pub folded: Option<String>,
    /// The folded line is an outdated thread's: a sand dot instead of the
    /// resolved check.
    pub outdated_fold: bool,
    /// Over the comments, for an outdated thread: the label, and the code
    /// it was written on.
    pub stale: Option<(&'static str, Option<String>)>,
    pub border: Hsla,
    /// Under the comments ("More replies on the host").
    pub note: Option<&'static str>,
    /// The thread's last failed write.
    pub error: Option<String>,
    pub reply: Reply,
    pub resolve: Option<Resolve>,
    /// Discard: the user's pending comments on the thread can go.
    pub discard: bool,
    /// Hide: the thread is resolved and shown open.
    pub hide: bool,
}

/// Where a comment's Edit (and Delete) are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Controls {
    /// An "Edit" link in the comment's header.
    Link,
    /// Edit and Delete buttons under the comment.
    Buttons,
}

/// How a card's footer looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FooterLook {
    /// A raised band, its controls centred.
    Bar,
    /// Under the comments, top-aligned.
    Plain,
}

/// How one kind of card looks. The local threads' and a pull request's
/// cards were drawn apart and kept their own spacing; each field is one of
/// the places where they differ.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardLook {
    pub radius: f32,
    pub max_width: Option<f32>,
    /// Sets the UI font, instead of the surface's.
    pub ui_font: bool,
    /// Between a comment's header and its text, and in an edit.
    pub gap: f32,
    pub line_height: Option<f32>,
    /// "· line 19", "· edited", instead of "line 19", "edited".
    pub dots: bool,
    pub field: FieldLook,
    /// Save is the primary button, instead of a raised one.
    pub primary_save: bool,
    pub controls: Controls,
    pub footer: FooterLook,
}

/// The card a thread is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// In the diff, under its lines.
    Inline,
    /// Floating over a file tab's code: a popover that never folds.
    Floating,
}

/// What a card's thread is kept by: what the card shows and what its
/// buttons do. See the module docs.
pub trait CardBackend: Sized + 'static {
    /// How its cards look.
    const LOOK: CardLook;

    /// The element id of `part` of the thread or comment numbered `n`.
    fn element(part: Part, n: u64) -> ElementId;

    /// What the card of `t` shows around its comments; `shown` is where it
    /// shows in the diff (`None`: on the file).
    fn thread_view(&self, t: &Thread, shown: Option<ThreadLines>, cx: &App) -> ThreadView;

    /// What the card shows of comment `c` of `t`.
    fn comment_view(&self, t: &Thread, c: &Comment, cx: &App) -> CommentView;

    /// Open a folded thread, or fold it again.
    fn toggle_expanded(&mut self, thread: ThreadId, cx: &mut Context<Self>);

    /// Open the reply field ([`Reply::Closed`]).
    fn open_reply(&mut self, _thread: ThreadId, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Add the reply field's text to `thread`.
    fn send_reply(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>);

    /// Close the open reply field ([`Reply::Open`]).
    fn cancel_reply(&mut self, _cx: &mut Context<Self>) {}

    /// Resolve `thread`, or reopen it.
    fn toggle_resolved(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>);

    /// Discard the user's pending comments on `thread`.
    fn discard_pending(&mut self, _thread: ThreadId, _cx: &mut Context<Self>) {}

    /// Edit `comment` of `thread` in place.
    fn start_edit(
        &mut self,
        thread: ThreadId,
        comment: CommentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>);

    fn cancel_edit(&mut self, cx: &mut Context<Self>);

    /// Delete `comment` of `thread`.
    fn delete_comment(
        &mut self,
        _thread: ThreadId,
        _comment: CommentId,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    /// Send `comment`, which failed to save, again.
    fn retry_send(&mut self, _comment: CommentId, _cx: &mut Context<Self>) {}

    /// Throw `comment`, which failed to save, away.
    fn discard_send(&mut self, _comment: CommentId, _cx: &mut Context<Self>) {}
}

/// Thread `t`'s card (or its folded line), in `frame`, over `state`:
/// `shown` is where it shows in the diff; `extra` ends its footer.
pub fn render_thread<B: CardBackend>(
    t: &Thread,
    shown: Option<ThreadLines>,
    frame: Frame,
    state: &B,
    weak: WeakEntity<B>,
    extra: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let look = B::LOOK;
    let tk = cx.tokens();
    let (p, m) = (&tk.palette, &tk.metrics);
    let id = t.id;
    let el = |part| B::element(part, id.0);
    let view = state.thread_view(t, shown, cx);
    let inline = frame == Frame::Inline;
    if let Some(summary) = view.folded.filter(|_| inline) {
        let show = flat(el(Part::Show), "Show", cx)
            .test_support()
            .on_click(move |_, _, cx| {
                weak.update(cx, |s, cx| s.toggle_expanded(id, cx)).ok();
            });
        let mark = view.outdated_fold.then_some(card::FoldMark::Outdated);
        return card::resolved_row_marked(el(Part::Thread), summary, show, mark, cx)
            .when_some(look.max_width, |d, w| d.max_w(px(w)))
            .test_support()
            .into_any_element();
    }
    let stale = view.stale.map(|(label, code)| {
        let label = card::stale_label(label, cx)
            .id(el(Part::Stale))
            .test_support();
        card::stale_code(label, code, cx)
    });
    let comments: Vec<AnyElement> = t
        .comments
        .iter()
        .enumerate()
        .map(|(i, c)| render_comment(t, c, i == 0, state, &weak, cx))
        .collect();
    let footer = match look.footer {
        FooterLook::Bar => div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .bg(p.panel_raised.hsla()),
        FooterLook::Plain => div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap(px(8.))
            .px(px(12.))
            .pb(px(10.)),
    };
    let footer =
        footer
            .children(render_reply(id, view.reply, &weak, cx))
            .children(view.resolve.map(|r| {
                let toggle = weak.clone();
                flat(el(Part::Resolve), r.label, cx)
                    .test_support()
                    .when_some(r.tip, |d, tip| {
                        d.tooltip(move |_, cx| tooltip(tip.clone(), cx))
                    })
                    .on_click(move |_, window, cx| {
                        toggle
                            .update(cx, |s, cx| s.toggle_resolved(id, window, cx))
                            .ok();
                    })
            }))
            .when(view.discard, |d| {
                let discard = weak.clone();
                d.child(
                    flat(el(Part::DiscardPending), "Discard", cx)
                        .test_support()
                        .on_click(move |_, _, cx| {
                            discard.update(cx, |s, cx| s.discard_pending(id, cx)).ok();
                        }),
                )
            })
            .when(view.hide && inline, |d| {
                let hide = weak.clone();
                d.child(flat(el(Part::Hide), "Hide", cx).test_support().on_click(
                    move |_, _, cx| {
                        hide.update(cx, |s, cx| s.toggle_expanded(id, cx)).ok();
                    },
                ))
            })
            .children(extra);
    let card = match frame {
        Frame::Floating => popover(cx).rounded(px(look.radius)),
        Frame::Inline => div()
            .mx(px(14.))
            .my(px(8.))
            .flex()
            .flex_col()
            .rounded(px(look.radius))
            .bg(p.surface.hsla()),
    };
    card.id(el(Part::Thread))
        .test_support()
        .when_some(look.max_width, |d, w| d.max_w(px(w)))
        .border_1()
        .border_color(view.border)
        .when(look.ui_font, |d| d.font_family(m.font_ui.clone()))
        .overflow_hidden()
        .children(stale)
        .children(comments)
        .children(view.note.map(|note| {
            div()
                .px(px(12.))
                .pb(px(8.))
                .text_size(px(12.))
                .text_color(p.text_subtle.hsla())
                .child(note)
        }))
        .children(view.error.map(|e| error_line(el(Part::Error), &e, cx)))
        .child(footer)
        .into_any_element()
}

/// An edit's Save.
fn save_button<B: CardBackend>(id: ElementId, cx: &App) -> Stateful<Div> {
    if B::LOOK.primary_save {
        go_button(id, "Save", true, cx)
    } else {
        raised_button(id, "Save", cx)
    }
}

/// The footer's reply controls.
fn render_reply<B: CardBackend>(
    id: ThreadId,
    reply: Reply,
    weak: &WeakEntity<B>,
    cx: &App,
) -> Vec<AnyElement> {
    let look = B::LOOK;
    let p = &cx.tokens().palette;
    let el = |part| B::element(part, id.0);
    match reply {
        Reply::Field(input) => {
            let send = weak.clone();
            let field = input.map(|input| {
                field_box(&input, look.field, cx)
                    .flex_1()
                    .min_w(px(200.))
                    .into_any_element()
            });
            let button = raised_button(el(Part::SendReply), "Reply", cx)
                .test_support()
                .on_click(move |_, window, cx| {
                    send.update(cx, |s, cx| s.send_reply(id, window, cx)).ok();
                })
                .into_any_element();
            field.into_iter().chain([button]).collect()
        }
        Reply::Closed { enabled } => {
            let open = weak.clone();
            vec![
                div()
                    .id(el(Part::Reply))
                    .test_support()
                    .flex_1()
                    .min_w(px(200.))
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.border.hsla())
                    .bg(p.ground.hsla())
                    .text_size(px(12.5))
                    .text_color(p.text_subtle.hsla())
                    .when(!enabled, |d| d.opacity(0.6))
                    .when(enabled, |d| {
                        d.cursor_text()
                            .hover(|d| d.border_color(p.border_strong.hsla()))
                            .on_click(move |_, window, cx| {
                                open.update(cx, |s, cx| s.open_reply(id, window, cx)).ok();
                            })
                    })
                    .child("Reply")
                    .into_any_element(),
            ]
        }
        Reply::Open(input) => {
            let (send, cancel) = (weak.clone(), weak.clone());
            vec![
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(field_box(&input, look.field, cx))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                go_button(el(Part::SendReply), "Add to my review", true, cx)
                                    .test_support()
                                    .on_click(move |_, window, cx| {
                                        send.update(cx, |s, cx| s.send_reply(id, window, cx)).ok();
                                    }),
                            )
                            .child(
                                flat(el(Part::CancelReply), "Cancel", cx)
                                    .test_support()
                                    .on_click(move |_, _, cx| {
                                        cancel.update(cx, |s, cx| s.cancel_reply(cx)).ok();
                                    }),
                            ),
                    )
                    .into_any_element(),
            ]
        }
    }
}

/// One comment of `t`'s card; `first` names the thread's lines.
fn render_comment<B: CardBackend>(
    t: &Thread,
    c: &Comment,
    first: bool,
    state: &B,
    weak: &WeakEntity<B>,
    cx: &App,
) -> AnyElement {
    let look = B::LOOK;
    let tk = cx.tokens();
    let (p, m) = (&tk.palette, &tk.metrics);
    let view = state.comment_view(t, c, cx);
    let (thread, comment) = (t.id, c.id);
    let el = |part| B::element(part, comment.0);
    let dot = if look.dots { "· " } else { "" };
    let avatar = match c.author {
        Author::User => p.sage,
        Author::Agent { .. } => p.lavender,
        Author::Host { .. } => p.blue,
    };
    let editing = view.editing.is_some();
    let link = (look.controls == Controls::Link && view.can_edit && !editing).then(|| {
        let edit = weak.clone();
        div()
            .id(el(Part::Edit))
            .test_support()
            .text_size(px(11.))
            .text_color(p.text_subtle.hsla())
            .cursor_pointer()
            .hover(|d| d.text_color(p.text.hsla()))
            .child("Edit")
            .on_click(move |_, window, cx| {
                edit.update(cx, |s, cx| s.start_edit(thread, comment, window, cx))
                    .ok();
            })
    });
    let buttons =
        (look.controls == Controls::Buttons && (view.can_edit || view.can_delete) && !editing)
            .then(|| {
                let (edit, delete) = (weak.clone(), weak.clone());
                div()
                    .flex()
                    .gap(px(6.))
                    .when(view.can_edit, |d| {
                        d.child(flat(el(Part::Edit), "Edit", cx).test_support().on_click(
                            move |_, window, cx| {
                                edit.update(cx, |s, cx| s.start_edit(thread, comment, window, cx))
                                    .ok();
                            },
                        ))
                    })
                    .when(view.can_delete, |d| {
                        d.child(
                            flat(el(Part::Delete), "Delete", cx)
                                .test_support()
                                .on_click(move |_, window, cx| {
                                    delete
                                        .update(cx, |s, cx| {
                                            s.delete_comment(thread, comment, window, cx)
                                        })
                                        .ok();
                                }),
                        )
                    })
            });
    let retry =
        view.failed.is_some().then(|| {
            let (again, drop) = (weak.clone(), weak.clone());
            div()
                .flex()
                .gap(px(6.))
                .child(flat(el(Part::Retry), "Retry", cx).test_support().on_click(
                    move |_, _, cx| {
                        again.update(cx, |s, cx| s.retry_send(comment, cx)).ok();
                    },
                ))
                .child(
                    flat(el(Part::DiscardSend), "Discard", cx)
                        .test_support()
                        .on_click(move |_, _, cx| {
                            drop.update(cx, |s, cx| s.discard_send(comment, cx)).ok();
                        }),
                )
        });
    let body = match view.editing {
        Some(input) => {
            let (save, cancel) = (weak.clone(), weak.clone());
            div()
                .flex()
                .flex_col()
                .gap(px(look.gap))
                .child(field_box(&input, look.field, cx))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            save_button::<B>(el(Part::Save), cx)
                                .test_support()
                                .on_click(move |_, window, cx| {
                                    save.update(cx, |s, cx| s.save_edit(window, cx)).ok();
                                }),
                        )
                        .child(
                            flat(el(Part::CancelEdit), "Cancel", cx)
                                .test_support()
                                .on_click(move |_, _, cx| {
                                    cancel.update(cx, |s, cx| s.cancel_edit(cx)).ok();
                                }),
                        ),
                )
                .into_any_element()
        }
        None => div()
            .text_size(px(12.5))
            .when_some(look.line_height, |d, h| d.line_height(px(h)))
            .text_color(p.text.hsla())
            .child(markdown(el(Part::CommentBody), c.body.clone()))
            .into_any_element(),
    };
    div()
        .id(el(Part::Comment))
        .test_support()
        .flex()
        .flex_col()
        .gap(px(look.gap))
        .px(px(12.))
        .py(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.))
                .child(card::avatar(view.letter, avatar))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text.hsla())
                        .child(view.name),
                )
                .children(
                    view.meta
                        .map(|meta| div().text_color(p.text_subtle.hsla()).child(meta)),
                )
                .when(first, |d| {
                    d.child(
                        div()
                            .text_color(p.text_subtle.hsla())
                            .child(format!("{dot}{}", lines_label(t.anchor.lines))),
                    )
                })
                .when(c.edited_at.is_some(), |d| {
                    d.child(
                        div()
                            .text_color(p.text_subtle.hsla())
                            .child(format!("{dot}edited")),
                    )
                })
                .child(div().flex_1())
                .children(link)
                .when_some(view.badge, |d, badge| {
                    let (label, bg) = match badge {
                        Badge::Pending => ("PENDING", p.sand.hsla()),
                        Badge::Saving => ("SAVING", p.text_subtle.hsla()),
                        Badge::NotSaved => ("NOT SAVED", p.rose.hsla()),
                    };
                    d.child(
                        div()
                            .id(el(Part::Badge))
                            .test_support()
                            .px(px(7.))
                            .py(px(1.))
                            .rounded(px(7.))
                            .bg(bg)
                            .text_color(p.ground.hsla())
                            .text_size(m.text_label)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label),
                    )
                }),
        )
        .child(body)
        .children(view.failed.map(|e| {
            div()
                .id(el(Part::SendError))
                .test_support()
                .text_size(px(12.))
                .text_color(p.rose.hsla())
                .child(e)
        }))
        .children(retry)
        .children(buttons)
        .into_any_element()
}

/// The first line of a thread's first comment, for its folded line.
pub fn folded_first(t: &Thread) -> String {
    t.comments
        .first()
        .map(|c| first_line(&c.body))
        .unwrap_or_default()
}
