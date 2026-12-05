// SPDX-License-Identifier: Apache-2.0

//! Where each skeleton revision of a workspace stands (PLAN §7.11, issue
//! #420), for the places that show it without opening the review: the
//! chat's skeleton card and the agents overview's "Waiting for your
//! skeleton approval".
//!
//! The transcript records a skeleton when it is proposed and when it ends,
//! but the counts ("2 of 3 decisions · 4 of 7 seen") move while it is under
//! review. So the card, and the waiting state, read this store, which
//! follows `skeletons/list` and `skeletons/changes`, and fall back to what
//! the transcript recorded.

use std::collections::HashMap;

use coqo_protocol::methods::{
    agents::SessionId,
    skeletons::{
        self as skm, SkeletonChangesParams, SkeletonId, SkeletonListParams, SkeletonState,
        SkeletonSummary,
    },
    workspace::WorkspaceId,
};
use coqo_ui::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, Global, Subscription, Task,
};

use crate::daemon::{Daemon, DaemonEvent};

/// A workspace's skeleton revisions. See the module docs.
pub struct WorkspaceSkeletons {
    workspace: WorkspaceId,
    revisions: HashMap<(SkeletonId, u32), SkeletonSummary>,
    _follow: Option<Task<()>>,
    _daemon: Option<Subscription>,
}

impl std::fmt::Debug for WorkspaceSkeletons {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceSkeletons")
            .field("workspace", &self.workspace)
            .field("revisions", &self.revisions.len())
            .finish_non_exhaustive()
    }
}

/// Something changed.
pub struct SkeletonsChanged;

impl EventEmitter<SkeletonsChanged> for WorkspaceSkeletons {}

#[derive(Default)]
struct Hub(HashMap<WorkspaceId, Entity<WorkspaceSkeletons>>);

impl Global for Hub {}

/// The skeletons of `workspace`, followed from the first call on. `None`
/// without a daemon (some tests).
pub fn skeletons_for(workspace: &WorkspaceId, cx: &mut App) -> Option<Entity<WorkspaceSkeletons>> {
    Daemon::global(cx)?;
    if let Some(store) = cx.default_global::<Hub>().0.get(workspace) {
        return Some(store.clone());
    }
    let id = workspace.clone();
    let store = cx.new(|cx| WorkspaceSkeletons::new(id, cx));
    cx.global_mut::<Hub>()
        .0
        .insert(workspace.clone(), store.clone());
    Some(store)
}

impl WorkspaceSkeletons {
    fn new(workspace: WorkspaceId, cx: &mut Context<Self>) -> Self {
        let daemon = Daemon::global(cx);
        let mut this = Self {
            workspace,
            revisions: HashMap::new(),
            _follow: None,
            _daemon: daemon.as_ref().map(|daemon| {
                cx.subscribe(daemon, |this, _, event, cx| match event {
                    DaemonEvent::Connected => this.follow(cx),
                    DaemonEvent::Disconnected => this._follow = None,
                })
            }),
        };
        if daemon.is_some_and(|d| d.read(cx).is_connected()) {
            this.follow(cx);
        }
        this
    }

    /// Subscribe first, then list, so nothing between the two is missed.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let workspace = self.workspace.clone();
        let subscribe = daemon
            .read(cx)
            .subscribe::<skm::Changes>(SkeletonChangesParams {
                workspace: Some(workspace.clone()),
            });
        let list = daemon.read(cx).request::<skm::List>(SkeletonListParams {
            workspace,
            session: None,
            all_revisions: true,
        });
        self._follow = Some(cx.spawn(async move |this, cx| {
            let Ok(mut events) = subscribe.await else {
                return;
            };
            if let Ok(list) = list.await {
                let ok = this.update(cx, |this, cx| {
                    for s in list.skeletons {
                        this.revisions
                            .entry((s.id.clone(), s.revision))
                            .or_insert(s);
                    }
                    cx.emit(SkeletonsChanged);
                    cx.notify();
                });
                if ok.is_err() {
                    return;
                }
            }
            while let Some(Ok(change)) = events.next().await {
                let ok = this.update(cx, |this, cx| this.received(change.summary, cx));
                if ok.is_err() {
                    return;
                }
            }
        }));
    }

    fn received(&mut self, s: SkeletonSummary, cx: &mut Context<Self>) {
        self.revisions.insert((s.id.clone(), s.revision), s);
        cx.emit(SkeletonsChanged);
        cx.notify();
    }

    /// Revision `revision` of skeleton `id`, as the daemon has it.
    pub fn get(&self, id: &SkeletonId, revision: u32) -> Option<&SkeletonSummary> {
        self.revisions.get(&(id.clone(), revision))
    }

    /// The newest skeleton revision `session` proposed, whatever its state.
    pub fn latest_of(&self, session: &SessionId) -> Option<&SkeletonSummary> {
        self.revisions
            .values()
            .filter(|s| &s.session == session)
            .max_by_key(|s| s.created_at)
    }

    /// The skeleton `session` proposed that waits for the user's review.
    pub fn waiting_for(&self, session: &SessionId) -> Option<&SkeletonSummary> {
        self.revisions
            .values()
            .filter(|s| &s.session == session && s.state == SkeletonState::Proposed)
            .max_by_key(|s| s.created_at)
    }
}
