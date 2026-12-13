// SPDX-License-Identifier: Apache-2.0

//! The git chrome outside the pane (board 1, #227): the count of changed
//! files on the sidebar's "Git" tab, in `sand`, and the branch in the status
//! bar.
//!
//! The branch is a button (#398): it opens a menu with Fetch, Pull and
//! Push, which stays open to show "Pulling…" and then what happened. While
//! one runs the status bar says so, and its result shows there for a few
//! seconds too, so a fetch started from the palette is seen without the Git
//! pane. For as long, the result shows as a toast at the window's bottom
//! right (#1299); the Git pane itself keeps only a failure, with its offers.
//!
//! Both describe the root the Git pane shows ([`GitModel::shown_root`]).
//! Each is a small view kept per window over the window's [`GitModel`], so
//! it re-renders by itself when `git/changes` lands, with no help from the
//! shell.

use coqo_ui::popup::popup;
use std::time::{Duration, Instant};

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        Anchor, AnyElement, AnyWindowHandle, App, AppContext as _, Context, Empty, Entity,
        FontWeight, Global, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, anchored,
        deferred, div, point, px,
    },
    widgets::{FluentBuilder as _, Glyph, Icon, TestSupportExt as _, glyph, icon, popover},
};

use super::model::{GitModel, GitModelEvent, RemoteOp};
use super::network;

/// How long a result shows in the status bar.
const FLASH_FOR: Duration = Duration::from_secs(6);
/// A click on the branch right after a click outside closed the menu is
/// that same click.
const REOPEN_GUARD: Duration = Duration::from_millis(250);

/// What the status bar shows without a repository.
pub const NO_REPOSITORY: &str = "No repository";

/// Which piece of chrome a [`GitChrome`] view draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromePart {
    /// The count after "Git" in the sidebar's tab strip.
    Badge,
    /// The branch in the status bar.
    Branch,
}

/// A piece of git chrome in one window.
pub struct GitChrome {
    model: Entity<GitModel>,
    part: ChromePart,
    /// The branch's menu is open.
    menu_open: bool,
    menu_closed_at: Option<Instant>,
    /// Show the last result until then.
    flash_until: Option<Instant>,
    _flash: Option<Task<()>>,
    _observe: Vec<Subscription>,
}

impl std::fmt::Debug for GitChrome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitChrome")
            .field("part", &self.part)
            .finish_non_exhaustive()
    }
}

/// Each window's chrome views: the badge, then the branch.
#[derive(Default)]
struct ChromeViews(Vec<(AnyWindowHandle, Entity<GitChrome>, Entity<GitChrome>)>);

impl Global for ChromeViews {}

impl GitChrome {
    fn new(model: Entity<GitModel>, part: ChromePart, cx: &mut Context<Self>) -> Self {
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            if this.menu_open {
                this.menu_open = false;
                cx.notify();
            }
        });
        let mut observe = vec![cx.observe(&model, |_, _, cx| cx.notify())];
        if part == ChromePart::Branch {
            observe.push(cx.subscribe(&model, |this, _, event, cx| {
                if let GitModelEvent::Remote { ok, quiet, .. } = event
                    // A quiet fetch that worked says nothing new.
                    && !(*quiet && *ok)
                {
                    this.flash(cx);
                }
            }));
        }
        Self {
            _observe: observe,
            model,
            part,
            menu_open: false,
            menu_closed_at: None,
            flash_until: None,
            _flash: None,
        }
    }

    /// Show the last result in the status bar for a while.
    fn flash(&mut self, cx: &mut Context<Self>) {
        if self.menu_open {
            return;
        }
        self.flash_until = Some(Instant::now() + FLASH_FOR);
        self._flash = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH_FOR).await;
            this.update(cx, |this, cx| {
                this.flash_until = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Whether the last fetch, pull or push shows in the status bar now.
    #[cfg(test)]
    pub fn is_flashing(&self) -> bool {
        self.flash_until.is_some()
    }

    /// Whether the branch's menu is open.
    #[cfg(test)]
    pub fn is_menu_open(&self) -> bool {
        self.menu_open
    }

    /// Open the branch's menu (Fetch, Pull, Push), or close it.
    pub fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        if !self.menu_open
            && self
                .menu_closed_at
                .is_some_and(|t| t.elapsed() < REOPEN_GUARD)
        {
            return;
        }
        self.menu_open = !self.menu_open;
        self.flash_until = None;
        cx.notify();
    }

    /// What the status bar adds after the branch: "Pulling…" while it
    /// runs, then the result for a while.
    pub fn activity(&self, cx: &App) -> Option<(String, bool)> {
        let model = self.model.read(cx);
        if let Some(run) = model.remote_run().filter(|r| !r.quiet) {
            return Some((run.op.running().to_owned(), false));
        }
        if self.flash_until.is_some_and(|t| Instant::now() < t) {
            return model.remote_notice().map(|n| (n.text.clone(), n.failed));
        }
        None
    }

    /// `window`'s view of `part`, made on first use. The views hold the
    /// window's [`GitModel`]; they go when the window does.
    pub fn for_window(part: ChromePart, window: &mut Window, cx: &mut App) -> Entity<GitChrome> {
        let handle = window.window_handle();
        // The window being drawn is not in `cx.windows()` while it draws.
        let open = cx.windows();
        let views = cx.default_global::<ChromeViews>();
        views.0.retain(|(h, ..)| *h == handle || open.contains(h));
        let found = views
            .0
            .iter()
            .find(|(h, ..)| *h == handle)
            .map(|(_, b, r)| match part {
                ChromePart::Badge => b.clone(),
                ChromePart::Branch => r.clone(),
            });
        if let Some(view) = found {
            return view;
        }
        let model = GitModel::for_window(window, cx);
        let badge = cx.new(|cx| GitChrome::new(model.clone(), ChromePart::Badge, cx));
        let branch = cx.new(|cx| GitChrome::new(model, ChromePart::Branch, cx));
        cx.default_global::<ChromeViews>()
            .0
            .push((handle, badge.clone(), branch.clone()));
        match part {
            ChromePart::Badge => badge,
            ChromePart::Branch => branch,
        }
    }

    #[cfg(test)]
    pub fn model(&self) -> &Entity<GitModel> {
        &self.model
    }

    /// The badge's number: the shown root's changed files, `None` when
    /// there are none (or no status yet).
    pub fn changed_files(&self, cx: &App) -> Option<usize> {
        let model = self.model.read(cx);
        let root = model.root(model.shown_root()?)?;
        root.status.as_ref()?;
        Some(root.changed_files()).filter(|n| *n > 0)
    }

    /// The status bar's text: the branch (or detached `HEAD`) with `↑n ↓m`
    /// against the upstream, or [`NO_REPOSITORY`].
    pub fn branch_text(&self, cx: &App) -> String {
        let model = self.model.read(cx);
        let Some(root) = model.shown_root().and_then(|r| model.root(r)) else {
            return NO_REPOSITORY.into();
        };
        match (root.head_label(), root.tracking_label()) {
            (Some(head), Some(track)) => format!("{head} {track}"),
            (Some(head), None) => head,
            (None, _) => NO_REPOSITORY.into(),
        }
    }
}

impl Render for GitChrome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.tokens().palette.clone();
        match self.part {
            ChromePart::Badge => match self.changed_files(cx) {
                // A pill at the tab's top right corner, as the Questions
                // tab's: it takes no room of its own, so the tab keeps its
                // 30 px square (#1223).
                Some(n) => coqo_ui::widgets::badge(n.to_string(), p.sand, cx)
                    .id("sidebar-git-badge")
                    .test_support()
                    .absolute()
                    .top(px(1.))
                    .right(px(0.))
                    .into_any_element(),
                None => Empty.into_any_element(),
            },
            ChromePart::Branch => {
                let has_repo = self.model.read(cx).shown_root().is_some_and(|r| {
                    self.model
                        .read(cx)
                        .root(r)
                        .is_some_and(|r| r.status.is_some())
                });
                let activity = self.activity(cx);
                let item = div()
                    .id("status-branch")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(4.))
                    .rounded(px(6.))
                    .child(icon(Icon::GitBranch, px(12.), p.text_muted.hsla()))
                    .child(self.branch_text(cx))
                    .children(activity.map(|(text, failed)| {
                        div()
                            .id("status-git-activity")
                            .test_support()
                            .max_w(px(360.))
                            .truncate()
                            .text_color(if failed { p.rose } else { p.text_subtle }.hsla())
                            .child(format!("· {text}"))
                    }))
                    .when(has_repo, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(p.surface.hsla()))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(cx)))
                    });
                let menu = (self.menu_open && has_repo).then(|| {
                    deferred(
                        div()
                            .absolute()
                            .left(px(0.))
                            .bottom(px(24.))
                            .child(self.render_menu(cx)),
                    )
                    .with_priority(3)
                });
                let toast = self.render_toast(window, cx);
                div()
                    .relative()
                    .child(item)
                    .children(menu)
                    .children(toast)
                    .into_any_element()
            }
        }
    }
}

impl GitChrome {
    /// The last fetch, pull or push's result as a toast at the window's
    /// bottom right, while it flashes (#1299). Its × ends the flash.
    fn render_toast(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.menu_open || !self.flash_until.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        let model = self.model.read(cx);
        if model.remote_run().is_some_and(|r| !r.quiet) {
            return None;
        }
        let notice = model.remote_notice()?.clone();
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let card = popover(cx)
            .id("git-toast")
            .occlude()
            .test_support()
            .w(px(340.))
            .px(px(12.))
            .py(px(10.))
            .flex_row()
            .items_start()
            .gap(px(8.))
            .text_size(m.text_sm)
            .text_color(p.text.hsla())
            .child(icon(
                if notice.failed {
                    Icon::CircleAlert
                } else {
                    Icon::Check
                },
                px(14.),
                if notice.failed { p.rose } else { p.green }.hsla(),
            ))
            .child(
                div()
                    .id("git-toast-text")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .child(notice.text),
            )
            .child(
                div()
                    .id("git-toast-close")
                    .test_support()
                    .flex_none()
                    .cursor_pointer()
                    .child(icon(Icon::X, px(12.), p.text_subtle.hsla()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.flash_until = None;
                        this._flash = None;
                        cx.notify();
                    })),
            );
        // Where the alerts' toast sits: 18 px from the right, above the
        // status bar.
        let size = window.viewport_size();
        Some(
            deferred(
                anchored()
                    .anchor(Anchor::BottomRight)
                    .position(point(size.width - px(18.), size.height - px(40.)))
                    .child(card),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    /// The branch's menu: what the last operation did, then Fetch, Pull
    /// and Push.
    fn render_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let model = self.model.read(cx);
        let repo = model.shown_root().and_then(|r| model.root(r)).cloned();
        let running = model.remote_run();
        let rows: Vec<AnyElement> = [RemoteOp::Fetch, RemoteOp::Pull, RemoteOp::Push]
            .into_iter()
            .map(|op| {
                let (detail, ok) = repo
                    .as_ref()
                    .map(|r| (network::detail(op, r), network::describe(op, r).1))
                    .unwrap_or_default();
                let enabled = ok && running.is_none();
                let this_runs = running.is_some_and(|r| r.op == op);
                let label = match op {
                    RemoteOp::Fetch => "Fetch",
                    RemoteOp::Pull => "Pull",
                    RemoteOp::Push => "Push",
                };
                let root = repo.as_ref().map(|r| r.root);
                let model = self.model.clone();
                coqo_ui::widgets::menu_item(network::op_id("status-git", op), cx)
                    .test_support()
                    .text_color(if enabled { p.text } else { p.text_subtle }.hsla())
                    .child(glyph(
                        "status-git-op-spinner",
                        match (this_runs, op) {
                            (true, _) => Glyph::Spinner,
                            (_, RemoteOp::Fetch) => Icon::RefreshCw.into(),
                            (_, RemoteOp::Pull) => Icon::ArrowDown.into(),
                            (_, RemoteOp::Push) => Icon::ArrowUp.into(),
                        },
                        px(13.),
                        if this_runs { p.sand } else { p.text_muted }.hsla(),
                    ))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(detail),
                    )
                    .when(enabled, |d| {
                        d.cursor_pointer().on_click(move |_, _, cx| {
                            if let Some(root) = root {
                                model.update(cx, |m, cx| m.start_remote(root, op, None, cx));
                            }
                        })
                    })
                    .into_any_element()
            })
            .collect();
        let notice = network::notice(&self.model, "status-git", false, true, cx)
            .map(|n| div().px(px(8.)).pb(px(4.)).child(n));
        popup("status-git-menu", cx)
            .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
            .test_support()
            .w(px(300.))
            .py(px(4.))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.menu_open {
                    this.menu_open = false;
                    this.menu_closed_at = Some(Instant::now());
                    cx.notify();
                }
            }))
            .children(notice)
            .children(rows)
            .into_any_element()
    }
}

/// The Git tab's badge in `window`.
pub fn badge(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    Some(GitChrome::for_window(ChromePart::Badge, window, cx).into_any_element())
}

/// The status bar's branch in `window`.
pub fn status_branch(window: &mut Window, cx: &mut App) -> AnyElement {
    GitChrome::for_window(ChromePart::Branch, window, cx).into_any_element()
}
