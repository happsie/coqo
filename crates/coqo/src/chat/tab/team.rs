// SPDX-License-Identifier: Apache-2.0

//! The session panel's team card and the child's "Started by" line (ADR
//! 0057, `docs/design/home.md`).
//!
//! A session that started others (their `SessionInfo::parent` is it) shows
//! them in the **TEAM** card under its status card, grouped by project. A
//! row has the child's state dot, title and how long it has been in its
//! state; its branch and status line; its criteria and skeleton stage. A
//! waiting row is tinted sand and says what it waits for. A click opens
//! the child's chat in its own workspace ([`Shell::open_agent`]).
//!
//! The child's status card says "Started by <parent>" above its state
//! pill, a link to the parent's chat. The parent's transcript shows each
//! note the daemon sends it about a child as a system row that links to
//! the child's chat.

use std::collections::HashMap;

use coqo_protocol::methods::{
    agents::{AgentState, ChildNote, CriterionStatus, SessionId, SessionInfo},
    skeletons::SkeletonState,
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Context, Entity, FontWeight, InteractiveElement as _, IntoElement as _,
        ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
        div, prelude::FluentBuilder as _, px,
    },
    widgets::{TestSupportExt as _, section_label, tooltip},
};

use super::ChatTab;
use crate::{
    activity::{AgentActivity, since},
    agents::{AgentTarget, elapsed, title},
    branches::WorkspaceBranches,
    chat::state_color,
    shell::Shell,
    skeleton_status::{WorkspaceSkeletons, skeletons_for},
    walkthrough::marks::{WorkspaceWalkthroughs, walkthroughs_for},
    workspace::KnownWorkspaces,
};

/// What the card follows beyond the session list: the skeletons and
/// walkthroughs of the workspaces the children work in.
#[derive(Default)]
pub(super) struct Team {
    stores: HashMap<WorkspaceId, Stores>,
    /// The branches of the children's workspaces, shared by the app.
    branches: Option<Entity<WorkspaceBranches>>,
    subscriptions: Vec<Subscription>,
}

struct Stores {
    skeletons: Option<Entity<WorkspaceSkeletons>>,
    walkthroughs: Option<Entity<WorkspaceWalkthroughs>>,
}

/// The stage a child is at, from its newest skeleton and whether it
/// published a walkthrough: `Skeleton` while the skeleton is proposed or
/// sent back, `Build` once it is approved, `Walkthrough` when the child
/// is done and published one. Nothing when it has no skeleton.
pub(crate) fn stage(
    skeleton: Option<SkeletonState>,
    walkthrough: bool,
    state: AgentState,
) -> Option<&'static str> {
    if walkthrough && state == AgentState::Done {
        return Some("Walkthrough");
    }
    match skeleton? {
        SkeletonState::Proposed | SkeletonState::ChangesRequested => Some("Skeleton"),
        SkeletonState::Approved => Some("Build"),
        SkeletonState::Superseded | SkeletonState::Abandoned => None,
    }
}

/// Open `session`'s chat in `workspace`: the window switches there, or
/// the window that shows it is focused.
pub(crate) fn open_chat(
    workspace: Option<String>,
    session: SessionId,
    window: &mut Window,
    cx: &mut App,
) {
    let handle = window.window_handle();
    window.defer(cx, move |window, cx| {
        let Some(shell) = Shell::of_window(handle, cx) else {
            return;
        };
        shell.update(cx, |shell, cx| {
            shell.open_agent(
                workspace.map(WorkspaceId),
                AgentTarget::Chat(session),
                window,
                cx,
            );
        });
    });
}

impl ChatTab {
    /// The open sessions this one started, most urgent first.
    pub(crate) fn team(&self, cx: &App) -> Vec<SessionInfo> {
        AgentActivity::global(cx)
            .map(|a| {
                a.read(cx)
                    .children_of(&self.session)
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Follow the skeletons and walkthroughs of the children's workspaces.
    pub(super) fn sync_team(&mut self, cx: &mut Context<Self>) {
        let team = self.team(cx);
        if !team.is_empty() && self.team.branches.is_none() {
            let branches = WorkspaceBranches::global(cx);
            self.team
                .subscriptions
                .push(cx.observe(&branches, |_, _, cx| cx.notify()));
            self.team.branches = Some(branches);
        }
        for child in team {
            let Some(id) = child.workspace.map(WorkspaceId) else {
                continue;
            };
            if let Some(branches) = &self.team.branches {
                branches.update(cx, |b, cx| b.ensure(&id, cx));
            }
            if self.team.stores.contains_key(&id) {
                continue;
            }
            let skeletons = skeletons_for(&id, cx);
            if let Some(store) = &skeletons {
                self.team
                    .subscriptions
                    .push(cx.observe(store, |_, _, cx| cx.notify()));
            }
            let walkthroughs = walkthroughs_for(&id, cx);
            if let Some(store) = &walkthroughs {
                self.team
                    .subscriptions
                    .push(cx.observe(store, |_, _, cx| cx.notify()));
            }
            self.team.stores.insert(
                id,
                Stores {
                    skeletons,
                    walkthroughs,
                },
            );
        }
    }

    /// The child's stage (see [`stage`]).
    fn stage_of(&self, child: &SessionInfo, cx: &App) -> Option<&'static str> {
        let stores = self
            .team
            .stores
            .get(&WorkspaceId(child.workspace.clone()?))?;
        let skeleton = stores
            .skeletons
            .as_ref()
            .and_then(|s| s.read(cx).latest_of(&child.id).map(|s| s.state));
        let walkthrough = stores
            .walkthroughs
            .as_ref()
            .is_some_and(|w| w.read(cx).latest_of(&child.id).is_some());
        stage(skeleton, walkthrough, child.state)
    }

    /// The TEAM card, when the session has children.
    pub(super) fn render_team(&self, cx: &App) -> Option<AnyElement> {
        let team = self.team(cx);
        if team.is_empty() {
            return None;
        }
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let now = (self.clock)();
        let known = KnownWorkspaces::global(cx);
        // The project's name, and the branch the child's worktree has
        // checked out (read once per repository, see `WorkspaceBranches`;
        // blank until it is read).
        let branches = self.team.branches.as_ref().map(|b| b.read(cx));
        let place = |child: &SessionInfo| -> (String, String) {
            let info = child
                .workspace
                .as_ref()
                .and_then(|w| known.as_ref()?.read(cx).get(&WorkspaceId(w.clone())));
            match info {
                Some(w) => (
                    w.project
                        .as_ref()
                        .map_or_else(|| w.name.clone(), |p| p.name.clone()),
                    branches
                        .and_then(|b| b.get(&w.id))
                        .map(str::to_owned)
                        .unwrap_or_default(),
                ),
                None => (String::new(), String::new()),
            }
        };
        // Projects in the order their most urgent child comes.
        type Group<'a> = (String, Vec<(usize, &'a SessionInfo, String)>);
        let mut groups: Vec<Group> = Vec::new();
        for (ix, child) in team.iter().enumerate() {
            let (project, branch) = place(child);
            match groups.iter_mut().find(|(name, _)| *name == project) {
                Some((_, rows)) => rows.push((ix, child, branch)),
                None => groups.push((project, vec![(ix, child, branch)])),
            }
        }
        let mut card = div()
            .id("chat-team")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .text_size(m.text_sm)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(section_label("Team", cx))
                    .child(
                        div()
                            .id("chat-team-count")
                            .test_support()
                            .px_2()
                            .py_1()
                            .text_size(m.text_label)
                            .text_color(p.text_subtle.hsla())
                            .child(team.len().to_string()),
                    ),
            );
        for (gix, (project, rows)) in groups.into_iter().enumerate() {
            card = card.child(
                div()
                    .id(("chat-team-project", gix))
                    .test_support()
                    .px_2()
                    .pt(px(4.))
                    .text_size(m.text_label)
                    .text_color(p.text_subtle.hsla())
                    .child(project),
            );
            for (ix, child, branch) in rows {
                card = card.child(self.render_team_row(ix, child, &branch, now, cx));
            }
        }
        Some(card.into_any_element())
    }

    /// A row's second line, in pieces: `branch`, the status line, the
    /// criteria and the stage.
    fn facts(&self, child: &SessionInfo, branch: &str, cx: &App) -> Vec<String> {
        let status = child.status.as_ref().map(|s| match s.progress {
            Some(pr) => format!("{} · {} of {}", s.text, pr.current, pr.total),
            None => s.text.clone(),
        });
        let mut facts: Vec<String> = [Some(branch.to_owned()).filter(|b| !b.is_empty()), status]
            .into_iter()
            .flatten()
            .collect();
        if !child.criteria.is_empty() {
            let met = child
                .criteria
                .iter()
                .filter(|c| c.status == CriterionStatus::Met)
                .count();
            facts.push(format!("criteria {met}/{}", child.criteria.len()));
        }
        facts.extend(self.stage_of(child, cx).map(str::to_owned));
        facts
    }

    /// What the team card's second line says for `child` (a test hook).
    #[cfg(test)]
    pub(crate) fn team_facts(&self, child: &SessionInfo, cx: &App) -> String {
        let branch = child
            .workspace
            .clone()
            .map(WorkspaceId)
            .zip(self.team.branches.as_ref())
            .and_then(|(id, b)| b.read(cx).get(&id).map(str::to_owned))
            .unwrap_or_default();
        self.facts(child, &branch, cx).join(" · ")
    }

    fn render_team_row(
        &self,
        ix: usize,
        child: &SessionInfo,
        branch: &str,
        now: i64,
        cx: &App,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let waiting = child.state.needs_attention();
        let facts = self.facts(child, branch, cx);
        let reason = waiting.then(|| {
            let reason = child.state_reason.clone().filter(|r| !r.is_empty());
            match (child.state, reason) {
                (AgentState::NeedsInput, Some(r)) => format!("Asks: {r}"),
                (AgentState::NeedsInput, None) => "Waiting for your answer".to_owned(),
                (AgentState::NeedsPermission, Some(r)) => format!("Asks to: {r}"),
                (AgentState::NeedsPermission, None) => "Waiting for your permission".to_owned(),
                (_, Some(r)) => r,
                (_, None) => "Needs your help to go on".to_owned(),
            }
        });
        let (workspace, session) = (child.workspace.clone(), child.id.clone());
        div()
            .id(("chat-team-row", ix))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px_2()
            .py(px(6.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(waiting, |d| d.bg(p.panel_raised.mix(p.sand, 0.12).hsla()))
            .hover(|d| d.bg(p.surface.hsla()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(8.))
                            .rounded_full()
                            .bg(state_color(child.state, p).hsla()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(title(child)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(m.text_label)
                            .text_color(p.text_subtle.hsla())
                            .child(elapsed(now - since(child))),
                    ),
            )
            .when(!facts.is_empty(), |d| {
                d.child(
                    div()
                        .id(("chat-team-facts", ix))
                        .test_support()
                        .truncate()
                        .pl(px(16.))
                        .text_size(m.text_label)
                        .text_color(p.text_muted.hsla())
                        .child(facts.join(" · ")),
                )
            })
            .when_some(reason, |d, reason| {
                d.child(
                    div()
                        .id(("chat-team-reason", ix))
                        .test_support()
                        .truncate()
                        .pl(px(16.))
                        .text_size(m.text_label)
                        .text_color(p.sand.mix(p.text, 0.45).hsla())
                        .child(reason),
                )
            })
            .on_click(move |_, window, cx| {
                open_chat(workspace.clone(), session.clone(), window, cx);
            })
            .into_any_element()
    }

    /// A note the daemon sent this session about one of its children
    /// (`docs/design/home.md`, "Wake notes"): a system row with the child's
    /// state dot then, its title, which opens its chat while it is open,
    /// and what happened, in `text_muted`.
    pub(in crate::chat) fn render_child_note(
        &self,
        ix: usize,
        note: &ChildNote,
        cx: &App,
    ) -> AnyElement {
        let open = AgentActivity::global(cx)
            .and_then(|a| a.read(cx).info(&note.session).map(|i| i.workspace.clone()));
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let session = note.session.clone();
        let rest = format!("· {} {}", note.place, note.text);
        let tip = note.prompt();
        div()
            .id(("chat-child-note", ix))
            .test_support()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(
                div().flex_none().w(px(14.)).flex().justify_center().child(
                    div()
                        .size(px(8.))
                        .rounded_full()
                        .bg(state_color(note.state, p).hsla()),
                ),
            )
            .child(
                div()
                    .id(("chat-child-note-link", ix))
                    .test_support()
                    .flex_none()
                    .max_w(px(280.))
                    .truncate()
                    .text_color(p.text.hsla())
                    .when_some(open, |d, workspace| {
                        d.cursor_pointer()
                            .text_color(p.blue.hsla())
                            .hover(|d| d.underline())
                            .on_click(move |_, window, cx| {
                                open_chat(workspace.clone(), session.clone(), window, cx);
                            })
                    })
                    .child(note.title.clone()),
            )
            .child(
                div()
                    .id(("chat-child-note-text", ix))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(rest)
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            )
            .into_any_element()
    }

    /// "Started by <parent>" for the status card, when a session started
    /// this one. The parent's title opens its chat while it is open.
    pub(super) fn render_started_by(&self, cx: &App) -> Option<AnyElement> {
        let parent = self.latest_info(cx)?.parent.clone()?;
        let activity = AgentActivity::global(cx)?;
        let activity = activity.read(cx);
        let open = activity.info(&parent);
        let name = match open {
            Some(info) => title(info),
            None => activity
                .title_of(&parent)
                .map_or_else(|| "a closed chat".to_owned(), str::to_owned),
        };
        let workspace = open.and_then(|i| i.workspace.clone());
        let is_open = open.is_some();
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        Some(
            div()
                .id("chat-started-by")
                .test_support()
                .flex()
                .gap(px(4.))
                .px_1()
                .text_size(m.text_label)
                .text_color(p.text_subtle.hsla())
                .child("Started by")
                .child(
                    div()
                        .id("chat-started-by-link")
                        .test_support()
                        .min_w_0()
                        .truncate()
                        .when(is_open, |d| {
                            d.cursor_pointer()
                                .text_color(p.blue.hsla())
                                .hover(|d| d.underline())
                                .on_click(move |_, window, cx| {
                                    open_chat(workspace.clone(), parent.clone(), window, cx);
                                })
                        })
                        .child(name),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stage_follows_the_skeleton_and_the_walkthrough() {
        let busy = AgentState::Working;
        assert_eq!(stage(None, false, busy), None);
        assert_eq!(
            stage(Some(SkeletonState::Proposed), false, busy),
            Some("Skeleton")
        );
        assert_eq!(
            stage(Some(SkeletonState::Approved), true, busy),
            Some("Build")
        );
        assert_eq!(
            stage(Some(SkeletonState::Approved), true, AgentState::Done),
            Some("Walkthrough")
        );
        assert_eq!(stage(Some(SkeletonState::Abandoned), false, busy), None);
    }
}
