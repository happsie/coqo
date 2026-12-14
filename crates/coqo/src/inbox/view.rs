// SPDX-License-Identifier: Apache-2.0

//! The inbox tab: board 5's left column. See the module docs of
//! [`crate::inbox`] and `docs/design/pr-inbox.md`.

use coqo_ui::popup::{below, popup};
use std::path::PathBuf;
use std::time::Duration;

use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    ActiveTokens as _, Rgb,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, AnyWindowHandle, App, AppContext as _, Context, ElementId, Entity, FocusHandle,
        FontWeight, InteractiveElement as _, IntoElement, ListAlignment, ListOffset, ListState,
        MouseButton, MouseDownEvent, ParentElement as _, PathPromptOptions, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div,
        list, prelude::FluentBuilder as _, px,
    },
    input::{PromptInput, PromptInputEvent},
    widgets::{
        ButtonSize, Glyph, Icon, TestSupportExt as _, field_frame, glyph, glyph_button_sized,
        header_row, icon, list_row_lg, menu_item, pill, popover, status_dot, tooltip,
    },
};

use coqo_protocol::methods::inbox::{
    AccountState, ChangeRef, ChecksState, InboxAccount, InboxRow, RepoRef, ReviewDecision,
    ReviewRequest, SectionKey,
};

use super::{
    AccountKey, Cloning, Filters, Inbox, InboxEvent, KIND, LocalAction, Readiness, listed, repos,
    section_label,
};
use crate::{
    alerts::{age, now_ms},
    pr_view::open_on_label,
    settings::code_hosts,
    shell::Shell,
    workspace::Workspaces,
};

/// How often the ages ("2h") are redrawn.
const TICK: Duration = Duration::from_secs(60);

/// A new inbox tab.
pub fn new(window: &mut Window, cx: &mut App) -> AnyTab {
    AnyTab::new(cx.new(|cx| InboxTab::new(window, cx)))
}

/// An entry of the virtualised list.
#[derive(Debug, Clone)]
enum Item {
    /// A section's label and count.
    Header {
        key: SectionKey,
        count: usize,
        more: bool,
    },
    Row(Box<InboxRow>),
}

/// The element id of `id`'s row.
pub fn row_id(id: &ChangeRef) -> ElementId {
    ElementId::Name(format!("inbox-row-{id}").into())
}

/// The element id of `id`'s local action.
pub fn local_id(id: &ChangeRef) -> ElementId {
    ElementId::Name(format!("inbox-local-{id}").into())
}

/// The inbox tab. See the module docs.
pub struct InboxTab {
    focus: FocusHandle,
    window: AnyWindowHandle,
    /// The window's workspaces, which local actions switch.
    workspaces: Option<WeakEntity<Workspaces>>,
    filter: Entity<PromptInput>,
    filters: Filters,
    repo_menu: bool,
    /// The accounts dropdown is open.
    account_menu: bool,
    /// The row whose context menu is open.
    row_menu: Option<ChangeRef>,
    selected: Option<ChangeRef>,
    items: Vec<Item>,
    list: ListState,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for InboxTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboxTab")
            .field("filters", &self.filters)
            .field("selected", &self.selected)
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl InboxTab {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            if this.repo_menu || this.account_menu || this.row_menu.is_some() {
                this.repo_menu = false;
                this.account_menu = false;
                this.row_menu = None;
                cx.notify();
            }
        });
        let filter =
            cx.new(|cx| PromptInput::new("Filter by repo, author, title", 1, 1, window, cx));
        let mut subscriptions = vec![cx.subscribe(&filter, |this, input, event, cx| {
            if *event == PromptInputEvent::Changed {
                this.filters.text = input.read(cx).text(cx);
                this.rebuild(false, cx);
            }
        })];
        if let Some(inbox) = Inbox::global(cx) {
            subscriptions.push(cx.observe(&inbox, |this, _, cx| this.rebuild(true, cx)));
            subscriptions.push(cx.subscribe(&inbox, |this, _, event, cx| match event {
                InboxEvent::Reveal(id) => this.reveal(id, cx),
            }));
        }
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            focus: cx.focus_handle(),
            window: window.window_handle(),
            workspaces: Workspaces::for_window(window, cx).map(|w| w.downgrade()),
            filter,
            filters: Filters::default(),
            repo_menu: false,
            account_menu: false,
            row_menu: None,
            selected: None,
            items: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            _tick: tick,
            _subscriptions: subscriptions,
        };
        this.rebuild(false, cx);
        this
    }

    /// The filters in force.
    #[cfg(test)]
    pub fn filters(&self) -> &Filters {
        &self.filters
    }

    /// Set the filters (the text field's too).
    pub fn set_filters(&mut self, filters: Filters, window: &mut Window, cx: &mut Context<Self>) {
        let text = filters.text.clone();
        self.filters = filters;
        self.filter
            .update(cx, |input, cx| input.set_text(text, window, cx));
        self.rebuild(false, cx);
    }

    /// The selected row.
    #[cfg(test)]
    pub fn selected(&self) -> Option<&ChangeRef> {
        self.selected.as_ref()
    }

    /// The rows listed, top to bottom, and the sections with their counts.
    #[cfg(test)]
    pub fn listed_rows(&self) -> Vec<ChangeRef> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Row(r) => Some(r.id.clone()),
                Item::Header { .. } => None,
            })
            .collect()
    }

    /// The sections listed, with their counts.
    #[cfg(test)]
    pub fn listed_sections(&self) -> Vec<(SectionKey, usize)> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Header { key, count, .. } => Some((*key, *count)),
                Item::Row(_) => None,
            })
            .collect()
    }

    fn update_filters(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Filters)) {
        f(&mut self.filters);
        self.repo_menu = false;
        self.account_menu = false;
        self.rebuild(false, cx);
    }

    /// List what passes the filters again. `keep_scroll`: where the list
    /// was stays in view (a new snapshot), else it starts at the top.
    fn rebuild(&mut self, keep_scroll: bool, cx: &mut Context<Self>) {
        let inbox = Inbox::global(cx);
        let snapshot = inbox.as_ref().and_then(|i| i.read(cx).snapshot().cloned());
        // An account that went away takes its filter with it.
        if let (Some(account), Some(s)) = (&self.filters.account, &snapshot)
            && !s.accounts.iter().any(|a| &AccountKey::of(a) == account)
        {
            self.filters.account = None;
        }
        let mut items = Vec::new();
        if let Some(snapshot) = &snapshot {
            for section in listed(snapshot, &self.filters) {
                items.push(Item::Header {
                    key: section.key,
                    count: section.rows.len(),
                    more: section.more,
                });
                items.extend(
                    section
                        .rows
                        .into_iter()
                        .map(|r| Item::Row(Box::new(r.clone()))),
                );
            }
        }
        let top = self.list.logical_scroll_top();
        self.items = items;
        self.list.reset(self.items.len());
        if keep_scroll && top.item_ix < self.items.len() {
            self.list.scroll_to(top);
        }
        cx.notify();
    }

    /// Select `id` and scroll it into view, clearing filters that hide it.
    pub fn reveal(&mut self, id: &ChangeRef, cx: &mut Context<Self>) {
        let at = |this: &Self| {
            this.items
                .iter()
                .position(|i| matches!(i, Item::Row(r) if &r.id == id))
        };
        if at(self).is_none() && self.filters.is_active() {
            self.filters = Filters::default();
            self.rebuild(false, cx);
        }
        self.selected = Some(id.clone());
        if let Some(ix) = at(self) {
            if self.list.bounds_for_item(ix).is_some() {
                self.list.scroll_to_reveal_item(ix);
            } else {
                // Not laid out yet, so the list can't tell how far down it
                // is: bring it to the top, under its section's header.
                let header = ix > 0 && matches!(self.items[ix - 1], Item::Header { .. });
                self.list.scroll_to(ListOffset {
                    item_ix: if header { ix - 1 } else { ix },
                    offset_in_item: px(0.),
                });
            }
        }
        cx.notify();
    }

    /// Open `row`: its PR view (#106) in a tab beside the inbox's, and it
    /// is read.
    fn open(&mut self, row: &InboxRow, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(row.id.clone());
        if let Some(inbox) = Inbox::global(cx) {
            inbox.update(cx, |inbox, cx| inbox.mark_read(&row.id, cx));
        }
        if let Some(shell) = Shell::of_window(self.window, cx) {
            let id = row.id.clone();
            window.defer(cx, move |window, cx| {
                shell.update(cx, |shell, cx| shell.open_change_request(id, window, cx));
            });
        }
        cx.notify();
    }

    /// Take `row`'s local action ([`LocalAction`]).
    fn local(&mut self, row: &InboxRow, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(row.id.clone());
        cx.notify();
        match LocalAction::of(row) {
            LocalAction::OpenWorktree {
                workspace: Some(id),
                ..
            }
            | LocalAction::OpenProject { workspace: id } => self.open_workspace(id, window, cx),
            LocalAction::OpenWorktree {
                workspace: None,
                path,
            } => {
                let Some(workspaces) = self.workspaces.clone() else {
                    return;
                };
                window.defer(cx, move |_, cx| {
                    workspaces
                        .update(cx, |w, cx| w.open_path(PathBuf::from(path), cx))
                        .ok();
                });
            }
            LocalAction::Clone => self.pick_clone_folder(row.clone(), cx),
        }
    }

    /// Show workspace `id`: in the window that shows it, or in this one.
    fn open_workspace(&mut self, id: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = Workspaces::window_showing(&id, cx).filter(|h| *h != self.window) {
            handle.update(cx, |_, w, _| w.activate_window()).ok();
            return;
        }
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        // After this update: switching swaps the layout this tab is in.
        window.defer(cx, move |_, cx| {
            workspaces.update(cx, |w, cx| w.switch_to(id, cx)).ok();
        });
    }

    /// Ask where to clone `row`'s repository, then clone it there.
    fn pick_clone_folder(&mut self, row: InboxRow, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(format!("Clone {} here", row.repo).into()),
        });
        cx.spawn(async move |this, cx| {
            let parent = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(err)) => {
                    eprintln!("coqo: couldn't show the folder picker: {err:#}");
                    None
                }
                _ => None,
            };
            if let Some(parent) = parent {
                this.update(cx, |this, cx| this.clone_into(&row, parent, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Clone `row`'s repository into `parent/<name>`, then open it.
    pub fn clone_into(&mut self, row: &InboxRow, parent: PathBuf, cx: &mut Context<Self>) {
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        if let Some(inbox) = Inbox::global(cx) {
            inbox.update(cx, |inbox, cx| {
                inbox.clone_into(row, parent, workspaces, cx)
            });
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = Shell::of_window(self.window, cx) else {
            return;
        };
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, cx| {
                shell.show_settings(Some(code_hosts::PAGE.into()), window, cx)
            });
        });
    }

    fn refresh(&mut self, account: Option<AccountKey>, cx: &mut Context<Self>) {
        if let Some(inbox) = Inbox::global(cx) {
            inbox.update(cx, |inbox, cx| inbox.refresh(account.as_ref(), cx));
        }
    }
}

impl TabItem for InboxTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        // It is the first tab of the Pull requests place (#1231), whose
        // strip says "Pull requests".
        "Inbox".into()
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::GitPullRequest)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(KIND.into())
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

// ---- rendering ----------------------------------------------------------------------

/// "in 12 min", "in 2 h", "in under a minute".
pub fn until(then: i64, now: i64) -> String {
    let mins = (then - now).max(0) / 60_000;
    match mins {
        0 => "in under a minute".to_owned(),
        1..60 => format!("in {mins} min"),
        _ => format!("in {} h {} min", mins / 60, mins % 60),
    }
}

/// What a row's checks say, and in which colour.
fn checks_text(row: &InboxRow, cx: &App) -> Option<(Glyph, String, Rgb)> {
    let p = &cx.tokens().palette;
    let c = row.checks;
    Some(match c.state {
        ChecksState::None => return None,
        ChecksState::Passing => (Icon::Check.into(), "checks".into(), p.green),
        ChecksState::Pending => (Glyph::Spinner, "checks running".into(), p.blue),
        ChecksState::Failing if c.total > 0 && c.failing > 0 => (
            Icon::X.into(),
            format!("{} of {} checks failed", c.failing, c.total),
            p.rose,
        ),
        ChecksState::Failing => (Icon::X.into(), "checks failed".into(), p.rose),
    })
}

/// What a row's review decision says, and in which colour.
fn review_text(row: &InboxRow, cx: &App) -> Option<(&'static str, Rgb)> {
    let p = &cx.tokens().palette;
    Some(match row.review_decision? {
        ReviewDecision::Approved => ("approved", p.green),
        ReviewDecision::ChangesRequested => ("changes requested", p.sand),
        ReviewDecision::ReviewRequired => ("waiting for review", p.text_muted),
    })
}

/// The teams a review is asked from ("team: payments"), for the review
/// requested section.
fn teams(row: &InboxRow) -> Vec<String> {
    row.review_requests
        .iter()
        .filter_map(|r| match r {
            ReviewRequest::Team { slug, .. } => Some(format!("team: {slug}")),
            ReviewRequest::User { .. } => None,
        })
        .collect()
}

impl InboxTab {
    fn render_item(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.items.get(ix).cloned() {
            Some(Item::Header { key, count, more }) => self.render_header(key, count, more, cx),
            Some(Item::Row(row)) => self.render_row(&row, cx),
            None => div().into_any_element(),
        }
    }

    fn render_header(&self, key: SectionKey, count: usize, more: bool, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let label = format!(
            "{} · {count}{}",
            section_label(key),
            if more { "+" } else { "" }
        );
        div()
            .id(("inbox-section", key as usize))
            .test_support()
            .flex_none()
            .pt(px(12.))
            .pb(px(4.))
            .px(px(10.))
            .text_size(m.text_label)
            .font_weight(FontWeight::NORMAL)
            .line_height(coqo_ui::theme::Metrics::tight_line(m.text_label))
            .text_color(p.text_subtle.hsla())
            .child(label)
            .into_any_element()
    }

    fn render_row(&self, row: &InboxRow, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let selected = self.selected.as_ref() == Some(&row.id);
        let now = now_ms();
        let review_section = row.sections.first() == Some(&SectionKey::ReviewRequested);
        // Who: the author, or the teams a review is asked from.
        let teams = if review_section {
            teams(row)
        } else {
            Vec::new()
        };
        let who = if teams.is_empty() {
            row.author.clone()
        } else {
            Some(teams.join(", "))
        };
        let checks = checks_text(row, cx);
        let review = review_text(row, cx);
        // Everything the line shows short is whole in the facts' tooltip.
        let mut tip: Vec<String> = Vec::new();
        tip.extend(who.clone());
        tip.extend(checks.as_ref().map(|(_, text, _)| text.clone()));
        if row.additions > 0 || row.deletions > 0 {
            tip.push(format!("+{} −{}", row.additions, row.deletions));
        }
        tip.extend(review.as_ref().map(|(text, _)| (*text).to_owned()));
        if row.re_review {
            tip.push("new commits since your review".to_owned());
        }
        let facts_tip: SharedString = tip.join(" · ").into();
        // The checks, the counts, the review and the age sit in fixed slots,
        // right-aligned, so they line up from row to row.
        let mut facts = div()
            .id(ElementId::Name(format!("inbox-facts-{}", row.id).into()))
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .text_size(m.text_xs)
            .text_color(p.text_muted.hsla());
        // New commits after the user's own review: it needs another look.
        if row.re_review {
            facts = facts.child(
                div()
                    .flex_none()
                    .text_color(p.sand.hsla())
                    .child("re-review"),
            );
        }
        // "Waiting for review" is the quiet default: it is in the tooltip.
        if let Some((text, color)) = review
            && row.review_decision != Some(ReviewDecision::ReviewRequired)
        {
            facts = facts.child(div().flex_none().text_color(color.hsla()).child(text));
        }
        // Quiet when fine: passing and running checks are an icon; failing
        // ones say how many.
        let short = (row.checks.state == ChecksState::Failing
            && row.checks.total > 0
            && row.checks.failing > 0)
            .then(|| format!("{}/{}", row.checks.failing, row.checks.total));
        let checks_slot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap(px(3.))
            .min_w(px(14.))
            .children(checks.map(|(kind, _, color)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .text_color(color.hsla())
                    .child(glyph("inbox-checks-spinner", kind, px(12.), color.hsla()))
                    .children(short)
            }));
        let counts_slot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap(px(5.))
            .w(px(72.))
            .font_family(m.font_mono.clone())
            .text_size(m.text_label)
            .when(row.additions > 0 || row.deletions > 0, |d| {
                d.child(
                    div()
                        .text_color(p.green.hsla())
                        .child(format!("+{}", row.additions)),
                )
                .child(
                    div()
                        .text_color(p.rose.hsla())
                        .child(format!("−{}", row.deletions)),
                )
            });
        let facts = facts
            .child(checks_slot)
            .child(counts_slot)
            .tooltip(move |_, cx| tooltip(facts_tip.clone(), cx));
        let action = self.render_local(row, cx);
        let full_title: SharedString = row.title.clone().into();
        let full_repo: SharedString = match &who {
            Some(who) => format!("{} #{} · {who}", row.repo, row.number),
            None => format!("{} #{}", row.repo, row.number),
        }
        .into();
        let open = row.clone();
        let menu_id = row.id.clone();
        let menu = (self.row_menu.as_ref() == Some(&row.id)).then(|| self.render_row_menu(row, cx));
        div()
            .id(row_id(&row.id))
            .test_support()
            .relative()
            .flex_none()
            .children(menu)
            .child(
                list_row_lg(("inbox-card", 0usize), cx)
                    .test_support()
                    .gap(px(10.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.surface_selected.hsla()))
                    .when(!selected, |d| d.hover(|s| s.bg(p.surface.hsla())))
                    .on_click(cx.listener(move |this, _, window, cx| this.open(&open, window, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.row_menu = Some(menu_id.clone());
                            this.repo_menu = false;
                            this.account_menu = false;
                            cx.notify();
                        }),
                    )
                    .child(if row.unread {
                        div()
                            .id(ElementId::Name(format!("inbox-unread-{}", row.id).into()))
                            .test_support()
                            .size(px(7.))
                            .flex_none()
                            .rounded_full()
                            .bg(p.blue.hsla())
                            .into_any_element()
                    } else {
                        div().size(px(7.)).flex_none().into_any_element()
                    })
                    .child(
                        div()
                            .id(ElementId::Name(format!("inbox-title-{}", row.id).into()))
                            .test_support()
                            .min_w(px(80.))
                            .max_w(px(520.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(row.title.clone())
                            .tooltip(move |_, cx| tooltip(full_title.clone(), cx)),
                    )
                    .when(row.draft, |d| {
                        d.child(coqo_ui::widgets::chip("Draft", p.text_muted, cx))
                    })
                    .child(
                        div()
                            .id(ElementId::Name(format!("inbox-repo-{}", row.id).into()))
                            .test_support()
                            .flex_1()
                            .min_w(px(90.))
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(full_repo.clone())
                            .tooltip(move |_, cx| tooltip(full_repo.clone(), cx)),
                    )
                    .child(action)
                    .child(facts)
                    .child(
                        div()
                            .flex_none()
                            .w(px(28.))
                            .text_right()
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(age(row.updated_at, now)),
                    ),
            )
            .into_any_element()
    }

    /// The row's context menu: "Open on GitHub" (the host's name).
    fn render_row_menu(&self, row: &InboxRow, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let url = row.url.clone();
        let item = menu_item(
            ElementId::Name(format!("inbox-open-on-host-{}", row.id).into()),
            cx,
        )
        .test_support()
        .text_color(p.text.hsla())
        .child(icon(Icon::Globe, px(14.), p.text_muted.hsla()))
        .child(open_on_label(&row.id.repo.provider))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.open_url(&url);
            this.row_menu = None;
            cx.notify();
        }));
        below(
            div().flex().justify_end().pr(px(14.)).child(
                popover(cx)
                    .id("inbox-row-menu")
                    .occlude()
                    .test_support()
                    .py(px(4.))
                    .text_size(m.text_sm)
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.row_menu = None;
                        cx.notify();
                    }))
                    .child(item),
            ),
        )
        .into_any_element()
    }

    /// The row's local action: a link at the end of its last line, or the
    /// clone's progress or failure.
    fn render_local(&self, row: &InboxRow, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let cloning = Inbox::global(cx).and_then(|i| i.read(cx).cloning(&row.id).cloned());
        let link = |label: String| {
            let tip: SharedString = label.clone().into();
            div()
                .id(local_id(&row.id))
                .test_support()
                .min_w_0()
                .max_w(px(200.))
                .truncate()
                .text_size(cx.tokens().metrics.text_xs)
                .cursor_pointer()
                .text_color(p.blue.hsla())
                .hover(|d| d.underline())
                .child(label)
                .tooltip(move |_, cx| tooltip(tip.clone(), cx))
        };
        match cloning {
            Some(Cloning::Running) => div()
                .id(local_id(&row.id))
                .test_support()
                .flex_none()
                .text_size(cx.tokens().metrics.text_xs)
                .text_color(p.text_subtle.hsla())
                .child("Cloning…")
                .into_any_element(),
            Some(Cloning::Failed(why)) => {
                let target = row.clone();
                let tip: SharedString = why.clone().into();
                div()
                    .flex()
                    .flex_none()
                    .gap(px(8.))
                    .max_w(px(260.))
                    .text_size(cx.tokens().metrics.text_xs)
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!("inbox-clone-error-{}", row.id).into(),
                            ))
                            .test_support()
                            .truncate()
                            .text_color(p.rose.hsla())
                            .child(format!("Couldn't clone: {why}"))
                            .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
                    )
                    .child(link("Try again".into()).on_click(cx.listener(
                        move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.local(&target, window, cx);
                        },
                    )))
                    .into_any_element()
            }
            None => {
                let target = row.clone();
                link(LocalAction::of(row).label(row))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.local(&target, window, cx);
                    }))
                    .into_any_element()
            }
        }
    }

    /// The header's account: its name when there is one, or a dropdown
    /// ("All accounts") between several. The dropdown carries a dot when an
    /// account isn't polled normally.
    fn render_accounts(
        &self,
        accounts: &[InboxAccount],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let name = |a: &InboxAccount| match &a.user {
            Some(user) => format!("@{user} · {}", a.host),
            None => a.host.clone(),
        };
        let problem = |a: &InboxAccount| match a.state {
            AccountState::Ok => None,
            AccountState::RateLimited { .. } => Some(p.sand),
            AccountState::SignedOut | AccountState::Error { .. } => Some(p.rose),
        };
        match accounts {
            [] => None,
            [one] => Some(
                div()
                    .id("inbox-account")
                    .test_support()
                    .flex_none()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(name(one))
                    .into_any_element(),
            ),
            several => {
                let chosen = self
                    .filters
                    .account
                    .as_ref()
                    .and_then(|k| several.iter().find(|a| &AccountKey::of(a) == k));
                let label = chosen.map_or_else(|| "All accounts".to_owned(), name);
                // The button wears the dot of the chosen account, or of the
                // worst one while all are shown.
                let dot = match chosen {
                    Some(a) => problem(a),
                    None => several
                        .iter()
                        .filter_map(problem)
                        .find(|c| *c == p.rose)
                        .or_else(|| several.iter().find_map(problem)),
                };
                let button = pill("inbox-account-menu", label, chosen.is_some(), cx)
                    .test_support()
                    .children(dot.map(|c| status_dot(c, false)))
                    .child(icon(Icon::ChevronDown, px(11.), p.text_muted.hsla()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.account_menu = !this.account_menu;
                        this.repo_menu = false;
                        cx.notify();
                    }));
                let mut slot = div().relative().flex().flex_none().child(button);
                if self.account_menu {
                    let item = |id: ElementId, label: String, dot: Option<Rgb>, on: bool| {
                        menu_item(id, cx)
                            .test_support()
                            .text_color(if on { p.text } else { p.text_muted }.hsla())
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .children(dot.map(|c| status_dot(c, false)))
                    };
                    let mut menu = popup("inbox-account-options", cx)
                        .test_support()
                        .w(px(320.))
                        .py(px(4.))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.account_menu = false;
                            cx.notify();
                        }))
                        .child(
                            item(
                                "inbox-account-all".into(),
                                "All accounts".into(),
                                None,
                                self.filters.account.is_none(),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.update_filters(cx, |f| f.account = None)
                            })),
                        );
                    for (ix, account) in several.iter().enumerate() {
                        let key = AccountKey::of(account);
                        let on = self.filters.account.as_ref() == Some(&key);
                        menu = menu.child(
                            item(
                                ("inbox-account", ix).into(),
                                name(account),
                                problem(account),
                                on,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let key = key.clone();
                                    this.update_filters(cx, |f| f.account = Some(key));
                                },
                            )),
                        );
                    }
                    slot = slot.child(below(menu));
                }
                Some(slot.into_any_element())
            }
        }
    }

    /// A note for each account that isn't polled as it should be: signed
    /// out, rate limited, or failing.
    fn render_notices(&self, accounts: &[InboxAccount], cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let now = now_ms();
        let card = |id: ElementId, glyph: Icon, color: Rgb| {
            div()
                .id(id)
                .test_support()
                .flex()
                .items_center()
                .flex_none()
                .gap(px(8.))
                .px(px(14.))
                .min_h(px(24.))
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .child(icon(glyph, px(13.), color.hsla()))
        };
        let action = |id: ElementId, label: &'static str| {
            div()
                .id(id)
                .test_support()
                .flex_none()
                .cursor_pointer()
                .text_color(p.blue.hsla())
                .hover(|d| d.underline())
                .child(label)
        };
        accounts
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                self.filters
                    .account
                    .as_ref()
                    .is_none_or(|k| k == &AccountKey::of(a))
            })
            .filter_map(|(ix, a)| {
                let host = a.host.clone();
                Some(match &a.state {
                    AccountState::Ok => return None,
                    AccountState::SignedOut => card(
                        ElementId::Name(format!("inbox-signed-out-{ix}").into()),
                        Icon::LogIn,
                        p.sand,
                    )
                    .child(div().flex_1().child(format!("Not signed in to {host}.")))
                    .child(
                        action(
                            ElementId::Name(format!("inbox-sign-in-{ix}").into()),
                            "Sign in from Settings",
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                        ),
                    )
                    .into_any_element(),
                    AccountState::RateLimited { reset_at } => card(
                        ElementId::Name(format!("inbox-rate-limited-{ix}").into()),
                        Icon::CircleAlert,
                        p.sand,
                    )
                    .child(div().flex_1().child(format!(
                        "{host} is rate limited. The inbox refreshes again {}.",
                        until(*reset_at, now)
                    )))
                    .into_any_element(),
                    AccountState::Error { message } => {
                        let key = AccountKey::of(a);
                        card(
                            ElementId::Name(format!("inbox-error-{ix}").into()),
                            Icon::CircleAlert,
                            p.rose,
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(format!("Couldn't refresh {host}: {message}")),
                        )
                        .child(
                            action(
                                ElementId::Name(format!("inbox-retry-{ix}").into()),
                                "Try again",
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.refresh(Some(key.clone()), cx),
                            )),
                        )
                        .into_any_element()
                    }
                })
            })
            .collect()
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let snapshot = Inbox::global(cx).and_then(|i| i.read(cx).snapshot().cloned());
        let caps: Vec<_> = snapshot
            .as_ref()
            .map(|s| s.accounts.iter().filter_map(|a| a.capabilities).collect())
            .unwrap_or_default();
        let drafts = caps.iter().any(|c| c.drafts);
        let checks = caps.iter().any(|c| c.checks);
        let f = &self.filters;
        let repo_label = match &f.repo {
            Some(repo) => repo.to_string(),
            None => "All repositories".into(),
        };
        let mut repo_slot = div().relative().flex().flex_none().min_w_0().child(
            pill("inbox-filter-repo", repo_label, f.repo.is_some(), cx)
                .test_support()
                .max_w(px(220.))
                .child(icon(Icon::ChevronDown, px(11.), p.text_muted.hsla()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.repo_menu = !this.repo_menu;
                    this.account_menu = false;
                    cx.notify();
                })),
        );
        if self.repo_menu {
            let choices = snapshot.as_ref().map(repos).unwrap_or_default();
            let item = |id: ElementId, label: String, count: Option<usize>, on: bool| {
                menu_item(id, cx)
                    .test_support()
                    .text_color(if on { p.text } else { p.text_muted }.hsla())
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .children(count.map(|n| {
                        div()
                            .flex_none()
                            .text_color(p.text_subtle.hsla())
                            .child(n.to_string())
                    }))
            };
            let mut menu = popup("inbox-repo-menu", cx)
                .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
                .test_support()
                .w(px(300.))
                .max_h(px(360.))
                .py(px(4.))
                .text_size(m.text_sm)
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.repo_menu = false;
                    cx.notify();
                }))
                .child(
                    item(
                        "inbox-repo-all".into(),
                        "All repositories".into(),
                        None,
                        f.repo.is_none(),
                    )
                    .on_click(
                        cx.listener(|this, _, _, cx| this.update_filters(cx, |f| f.repo = None)),
                    ),
                );
            let mut options = div()
                .id("inbox-repo-options")
                .flex()
                .flex_col()
                .overflow_y_scroll();
            for (ix, (repo, count)) in choices.into_iter().enumerate() {
                let on = f.repo.as_ref() == Some(&repo);
                options = options.child(
                    item(
                        ("inbox-repo-option", ix).into(),
                        repo.to_string(),
                        Some(count),
                        on,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let repo: RepoRef = repo.clone();
                        this.update_filters(cx, |f| f.repo = Some(repo))
                    })),
                );
            }
            menu = menu.child(options);
            repo_slot = repo_slot.child(below(menu));
        }
        let readiness = f.readiness;
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .child(repo_slot)
            .when(drafts, |d| {
                d.child(
                    pill(
                        "inbox-filter-ready",
                        "Ready",
                        readiness == Readiness::Ready,
                        cx,
                    )
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.update_filters(cx, |f| {
                            f.readiness = if f.readiness == Readiness::Ready {
                                Readiness::All
                            } else {
                                Readiness::Ready
                            }
                        })
                    })),
                )
                .child(
                    pill(
                        "inbox-filter-drafts",
                        "Drafts",
                        readiness == Readiness::Drafts,
                        cx,
                    )
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.update_filters(cx, |f| {
                            f.readiness = if f.readiness == Readiness::Drafts {
                                Readiness::All
                            } else {
                                Readiness::Drafts
                            }
                        })
                    })),
                )
            })
            .when(checks, |d| {
                d.child(
                    pill("inbox-filter-ci", "CI failing", f.ci_failing, cx)
                        .test_support()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_filters(cx, |f| f.ci_failing = !f.ci_failing)
                        })),
                )
            })
            .child(
                pill("inbox-filter-waiting", "Waiting on me", f.waiting_on_me, cx)
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.update_filters(cx, |f| f.waiting_on_me = !f.waiting_on_me)
                    })),
            )
            .into_any_element()
    }

    /// What shows instead of rows: nothing signed in, nothing to do, or
    /// nothing that passes the filters.
    fn render_empty(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.items.is_empty() {
            return None;
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let inbox = Inbox::global(cx);
        let inbox = inbox.as_ref().map(|i| i.read(cx));
        let snapshot = inbox.and_then(|i| i.snapshot());
        let error = inbox.and_then(|i| i.error()).map(str::to_owned);
        let no_accounts = snapshot.is_some_and(|s| s.accounts.is_empty());
        let (id, text, sub): (&str, String, Option<(&str, &str)>) = if let Some(error) = error {
            (
                "inbox-unavailable",
                format!("Couldn't read the inbox: {error}"),
                None,
            )
        } else if snapshot.is_none() {
            ("inbox-loading", "Loading pull requests…".into(), None)
        } else if no_accounts {
            (
                "inbox-no-accounts",
                "No code host account yet.".into(),
                Some(("inbox-no-accounts-sign-in", "Sign in from Settings")),
            )
        } else if self.filters.is_active() {
            (
                "inbox-no-match",
                "No pull requests match the filters.".into(),
                Some(("inbox-clear-filters", "Clear filters")),
            )
        } else {
            (
                "inbox-empty",
                "No open pull requests involve you.".into(),
                None,
            )
        };
        let filtered = self.filters.is_active() && !no_accounts;
        Some(
            div()
                .id(id)
                .test_support()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .py(px(48.))
                .text_color(p.text_subtle.hsla())
                .child(icon(Icon::GitPullRequest, px(28.), p.text_subtle.hsla()))
                .child(text)
                .children(sub.map(|(id, label)| {
                    div()
                        .id(id)
                        .test_support()
                        .text_size(m.text_sm)
                        .cursor_pointer()
                        .text_color(p.blue.hsla())
                        .hover(|d| d.underline())
                        .child(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if filtered {
                                let cleared = Filters {
                                    account: this.filters.account.clone(),
                                    ..Filters::default()
                                };
                                this.set_filters(cleared, window, cx);
                            } else {
                                this.open_settings(window, cx);
                            }
                        }))
                }))
                .into_any_element(),
        )
    }
}

impl Render for InboxTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let inbox = Inbox::global(cx);
        let accounts: Vec<InboxAccount> = inbox
            .as_ref()
            .and_then(|i| i.read(cx).snapshot().map(|s| s.accounts.clone()))
            .unwrap_or_default();
        let refreshing = inbox.as_ref().is_some_and(|i| i.read(cx).is_refreshing());
        // One account is named in the header; several get a row of chips.
        let switcher = self.render_accounts(&accounts, cx);
        let notices = self.render_notices(&accounts, cx);
        let filters = self.render_filters(cx);
        let empty = self.render_empty(cx);
        let field = field_frame(cx)
            .id("inbox-filter")
            .test_support()
            .flex_1()
            .min_w(px(160.))
            .max_w(px(320.))
            .child(self.filter.clone());
        let refresh = glyph_button_sized(
            "inbox-refresh",
            if refreshing {
                Glyph::Spinner
            } else {
                Icon::RefreshCw.into()
            },
            ButtonSize::Normal,
            cx,
        )
        .test_support()
        .tooltip(|_, cx| tooltip("Refresh", cx))
        .on_click(cx.listener(|this, _, _, cx| this.refresh(None, cx)));
        let rows = list(
            self.list.clone(),
            cx.processor(|this, ix: usize, window, cx| this.render_item(ix, window, cx)),
        )
        .flex_1()
        .min_h_0();
        // The one header row: the filter, the scopes, the account, refresh.
        // It wraps only when the tab is too narrow for it.
        let header = header_row(cx)
            .id("inbox-header")
            .test_support()
            .h_auto()
            .min_h(m.header_height)
            .flex_wrap()
            .py(px(4.))
            .gap_y(px(4.))
            .child(
                div()
                    .id("inbox-title")
                    .test_support()
                    .flex_none()
                    .child(icon(Icon::GitPullRequest, px(18.), p.sage.hsla()))
                    .tooltip(|_, cx| tooltip("Pull requests", cx)),
            )
            .child(field)
            .child(filters)
            .child(div().flex_1())
            .children(switcher)
            .child(refresh);
        div()
            .id("inbox")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(m.text_md)
            .text_color(p.text.hsla())
            .child(header)
            .children(notices)
            .children(empty)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px(px(8.))
                    .pb(px(8.))
                    .child(rows),
            )
    }
}
