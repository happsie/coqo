// SPDX-License-Identifier: Apache-2.0

//! The PR view (PLAN §7.8, issue #106, design board 5's right side): one
//! change request (a GitHub pull request), read from its code host, so it
//! opens whether or not its repository is cloned.
//!
//! - **The tab** ([`view::PrView`], kind [`KIND`], one per change request):
//!   the header (repo · #n, the title, "author wants to merge head into
//!   base", the checks, the local worktree chip and "Open walkthrough"),
//!   then the tabs **Conversation**, **Files**, **Walkthrough** and **AI
//!   review**.
//! - **Files** is the shared diff ([`crate::diff::DiffView`], ADR 0021)
//!   over a [`source::ChangeRequestDiffSource`]: the base side is each file
//!   at the merge base, the head side at the head commit, read lazily, one
//!   file when it is shown. The review threads are on their lines
//!   ([`threads::PrThreadsOverlay`]).
//! - **Conversation**: the description, comments, reviews and a few
//!   timeline events.
//! - **Walkthrough** ([`walkthrough::PrWalkthroughPanel`], #109): the
//!   change request's walkthrough in the player, or "Generate a
//!   walkthrough" with an agent in its local worktree.
//! - **The review** (#107): comments, replies and suggested changes go into
//!   the user's pending review on the host ([`threads`]); "Your review"
//!   ([`review`]) submits it with a verdict.
//! - **AI review** ([`ai_review::PrAiReviewPanel`], #110): "Run <skill> on
//!   this PR" starts an agent in the local worktree with the user's review
//!   skill; its findings come back as drafts ([`drafts`]) in the tab and
//!   the diff, which the user adds to their review, edits or discards.
//! - **Data** comes from the daemon's `prs/*` routes ([`backend`]); a
//!   signed-out or rate-limited account shows what to do instead.
//!
//! [`OpenChangeRequest`] opens the view (the inbox's rows, inbox alerts);
//! an open tab for the same change request is shown instead.

pub mod ai_review;
pub mod backend;
pub mod drafts;
pub mod review;
pub mod source;
pub mod threads;
pub mod view;
pub mod walkthrough;

#[cfg(test)]
mod ai_review_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod walkthrough_tests;

use coqo_protocol::methods::prs::ChangeRef;
use coqo_ui::{
    dock::{AnyTab, Dock, Edge, TabTarget, register_tab_kind},
    gpui::{Action, App, AppContext as _, Entity, Window},
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "pull-request";

/// Open the PR view of change request `id`, or show its tab.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = pr_view, no_json)]
pub struct OpenChangeRequest {
    pub id: ChangeRef,
}

/// The de-duplication key of `id`'s tab: `provider:host/owner/name#n`.
pub fn key(id: &ChangeRef) -> String {
    format!(
        "{}:{}/{}/{}#{}",
        id.repo.provider,
        id.repo.host.to_ascii_lowercase(),
        id.repo.owner,
        id.repo.name,
        id.number
    )
}

/// Register the tab kind.
pub fn init(cx: &mut App) {
    register_tab_kind(cx, KIND, |state, window, cx| {
        view::restore(state, window, cx)
    });
}

/// Open (or show) `id`'s PR view in `dock`.
///
/// A new one goes beside the PR views already open (in their group), else
/// to the right of the PR inbox when the inbox is open, which is board 5's
/// list and view side by side, else into the active group.
pub fn open(
    dock: &Entity<Dock>,
    id: ChangeRef,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<view::PrView>> {
    let d = dock.read(cx);
    if let Some(tab) = d.find_tab(KIND, &key(&id), cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(tab, window, cx));
        return dock
            .read(cx)
            .tab(tab)
            .and_then(AnyTab::downcast::<view::PrView>);
    }
    let tree = d.tree();
    let group_of_kind = |kind: &str| {
        tree.tabs()
            .into_iter()
            .find(|t| t.kind == kind)
            .and_then(|t| tree.group_of(t.id))
    };
    let target = match (group_of_kind(KIND), group_of_kind(crate::inbox::KIND)) {
        (Some(group), _) => TabTarget::Group { group, index: None },
        (None, Some(group)) => TabTarget::Split {
            group,
            edge: Edge::Right,
        },
        (None, None) => TabTarget::Group {
            group: d.active_group(),
            index: None,
        },
    };
    let tab = cx.new(|cx| view::PrView::new(id, window, cx));
    dock.update(cx, |dock, cx| {
        dock.open_tab_at(AnyTab::new(tab.clone()), target, window, cx)
    });
    Some(tab)
}

/// The provider's name as people know it: `GitHub`, `GitLab`, …
pub fn provider_name(provider: &str) -> &str {
    match provider {
        "github" => "GitHub",
        "gitlab" => "GitLab",
        "bitbucket" => "Bitbucket",
        "gitea" => "Gitea",
        other => other,
    }
}

/// The letter of an author's avatar.
pub fn author_letter(login: &str) -> String {
    login
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_owned())
}
