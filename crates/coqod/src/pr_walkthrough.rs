// SPDX-License-Identifier: Apache-2.0

//! `prs/walkthrough` and `prs/importWalkthrough`: a change request's code
//! walkthrough (PLAN §7.6 and §7.8, issue #109, ADR 0020 "PR
//! walkthroughs").
//!
//! - **Stored.** A walkthrough published in a change request's local
//!   worktree (#108) is linked to the change request when it is published
//!   ([`WalkthroughService::link_prs`]: the walkthrough's `pr`, with the
//!   head commit it was made for). [`PrWalkthroughs::find`] returns the
//!   newest one whose workspace is still open in the daemon, `outdated` when
//!   the change request's head has moved since.
//! - **Committed.** Otherwise, a walkthrough the change request adds or
//!   changes under `.coqo/walkthroughs/` (ADR 0020's committed storage): the
//!   host's file list names it, and it is read at the head through the
//!   host (`prs/file`), with no checkout. At most
//!   [`MAX_COMMITTED_READS`] files are read; the newest wins. Playing it
//!   needs the code: after `prs/checkout`, [`PrWalkthroughs::import`]
//!   stores it in the worktree's workspace, linked to the change request.
//! - **The head** comes from the host on every `find` (one details request;
//!   the merge base is memoised by `coqo-githost`), so a push since the
//!   walkthrough was made is noticed even between inbox polls.
//!
//! **Access:** both routes take the daemon token.

#[cfg(test)]
mod tests;

use std::sync::Arc;

use coqo_protocol::methods::codes;
use coqo_protocol::methods::pr_walkthrough::{
    self as pwm, COMMITTED_PREFIX, FindResult, ImportParams, ImportResult, MAX_COMMITTED_READS,
    PrWalkthrough,
};
use coqo_protocol::methods::prs::{PrFileContent, PrFileParams, PrFileStatus, PrParams, PrSide};
use coqo_protocol::methods::walkthroughs::{Walkthrough, WalkthroughPr};
use coqo_protocol::methods::workspace::WorkspaceParams;
use coqo_protocol::{Access, ErrorObject, Router};

use crate::pr_view::PrService;
use crate::walkthroughs::{PrIndex, WalkthroughService};
use crate::workspace::WorkspaceService;

/// Whether `path` names a committed walkthrough: a `.json` file directly in
/// `.coqo/walkthroughs/`.
fn is_committed_walkthrough(path: &str) -> bool {
    path.strip_prefix(COMMITTED_PREFIX)
        .is_some_and(|name| !name.contains('/') && name.len() > ".json".len())
        && path.ends_with(".json")
}

/// The daemon's PR walkthroughs. See the module docs.
#[derive(Debug)]
pub struct PrWalkthroughs {
    prs: Arc<PrService>,
    walkthroughs: Arc<WalkthroughService>,
    workspaces: Arc<WorkspaceService>,
    index: Arc<dyn PrIndex>,
}

impl PrWalkthroughs {
    /// Over the PR view's host reads, the walkthroughs, the workspaces, and
    /// the change requests' worktrees.
    pub fn new(
        prs: Arc<PrService>,
        walkthroughs: Arc<WalkthroughService>,
        workspaces: Arc<WorkspaceService>,
        index: Arc<dyn PrIndex>,
    ) -> Arc<Self> {
        Arc::new(Self {
            prs,
            walkthroughs,
            workspaces,
            index,
        })
    }

    /// `prs/walkthrough`.
    pub async fn find(&self, p: PrParams) -> Result<FindResult, ErrorObject> {
        let (head, merge_base) = self.prs.revisions(&p.id).await?;
        for w in self.walkthroughs.for_change(&p.id)? {
            let Some(link) = &w.pr else { continue };
            // Its worktree was removed (and the workspace with it): it has
            // nothing to play in.
            if self
                .workspaces
                .get(WorkspaceParams {
                    id: w.workspace.clone(),
                })
                .await
                .is_err()
            {
                continue;
            }
            return Ok(FindResult {
                walkthrough: PrWalkthrough::Stored {
                    id: w.id.clone(),
                    workspace: w.workspace.clone(),
                    head_sha: link.head_sha.clone(),
                    outdated: link.head_sha != head,
                },
                head_sha: head,
                merge_base,
            });
        }
        let walkthrough = self.committed(&p, &head).await?;
        Ok(FindResult {
            head_sha: head,
            merge_base,
            walkthrough,
        })
    }

    /// The newest walkthrough the change request commits, read at `head`.
    async fn committed(&self, p: &PrParams, head: &str) -> Result<PrWalkthrough, ErrorObject> {
        let files = self.prs.files(p).await?;
        let candidates = files
            .files
            .iter()
            .filter(|f| f.status != PrFileStatus::Removed && is_committed_walkthrough(&f.path))
            .take(MAX_COMMITTED_READS);
        let mut best: Option<(String, Walkthrough)> = None;
        for f in candidates {
            let read = self
                .prs
                .file(&PrFileParams {
                    id: p.id.clone(),
                    path: f.path.clone(),
                    side: PrSide::Head,
                })
                .await?;
            let PrFileContent::Text { text } = read else {
                continue;
            };
            match serde_json::from_str::<Walkthrough>(&text) {
                Ok(w) if !w.steps.is_empty() => {
                    if best
                        .as_ref()
                        .is_none_or(|(_, b)| w.created_at > b.created_at)
                    {
                        best = Some((f.path.clone(), w));
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::debug!(path = %f.path, error = %e, "not a walkthrough");
                }
            }
        }
        Ok(match best {
            Some((path, w)) => PrWalkthrough::Committed {
                path,
                head_sha: head.to_owned(),
                title: w.title,
                steps: u32::try_from(w.steps.len()).unwrap_or(u32::MAX),
            },
            None => PrWalkthrough::None,
        })
    }

    /// `prs/importWalkthrough`.
    pub async fn import(&self, p: ImportParams) -> Result<ImportResult, ErrorObject> {
        if !is_committed_walkthrough(&p.path) {
            return Err(ErrorObject::invalid_params(format!(
                "{} is not a committed walkthrough (a .json file in {COMMITTED_PREFIX})",
                p.path
            )));
        }
        let worktree = self.index.worktree_of(&p.id).ok_or_else(|| {
            ErrorObject::new(
                codes::PR_NO_WORKTREE,
                format!("#{} has no local worktree; check it out first", p.id.number),
            )
        })?;
        let (head, merge_base) = self.prs.revisions(&p.id).await?;
        let read = self
            .prs
            .file(&PrFileParams {
                id: p.id.clone(),
                path: p.path.clone(),
                side: PrSide::Head,
            })
            .await?;
        let text = match read {
            PrFileContent::Text { text } => text,
            PrFileContent::Missing => {
                return Err(ErrorObject::new(
                    codes::NOT_FOUND,
                    format!("{} is not in #{} at its head", p.path, p.id.number),
                ));
            }
            PrFileContent::Binary | PrFileContent::TooLarge { .. } => {
                return Err(ErrorObject::new(
                    codes::INVALID_WALKTHROUGH,
                    format!("{} is not a walkthrough", p.path),
                ));
            }
        };
        let doc: Walkthrough = serde_json::from_str(&text).map_err(|e| {
            ErrorObject::new(
                codes::INVALID_WALKTHROUGH,
                format!("{} is not a walkthrough: {e}", p.path),
            )
        })?;
        let link = WalkthroughPr {
            id: p.id.clone(),
            head_sha: head,
        };
        let w = self
            .walkthroughs
            .import(&worktree.workspace, doc, &p.path, link, &merge_base)
            .await?;
        Ok(ImportResult {
            id: w.id,
            workspace: w.workspace,
        })
    }
}

/// Register `prs/walkthrough` and `prs/importWalkthrough` on `router`.
pub fn register(router: Router, svc: Arc<PrWalkthroughs>) -> Router {
    let find = Arc::clone(&svc);
    let import = svc;
    router
        .method_with::<pwm::FindWalkthrough, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&find);
            async move { svc.find(p).await }
        })
        .method_with::<pwm::ImportWalkthrough, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&import);
            async move { svc.import(p).await }
        })
}
