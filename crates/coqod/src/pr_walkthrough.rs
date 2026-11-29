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
//! - **Attached.** Otherwise, a walkthrough in a comment of the change
//!   request (the author opted in to `walkthroughs.storage = "pr"`, #234):
//!   found through the conversation by its marker
//!   ([`crate::pr_attach`]), validated like a published one, and imported
//!   like a committed one (the `path` is the comment's URL). A comment that
//!   cannot be read is not offered; importing it says why.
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
use coqo_protocol::methods::walkthroughs::{StorageMode, Walkthrough, WalkthroughPr};
use coqo_protocol::methods::workspace::WorkspaceParams;
use coqo_protocol::{Access, ErrorObject, Router};

use crate::pr_attach;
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
        let mut walkthrough = self.committed(&p, &head).await?;
        if walkthrough == PrWalkthrough::None {
            walkthrough = self.attached(&p, &head).await;
        }
        Ok(FindResult {
            head_sha: head,
            merge_base,
            walkthrough,
        })
    }

    /// The newest walkthrough attached to the change request as a comment.
    /// A host that cannot be read here is no walkthrough, not an error: the
    /// tab still offers to generate one.
    async fn attached(&self, p: &PrParams, head: &str) -> PrWalkthrough {
        let found = match pr_attach::comments(&self.prs, &p.id).await {
            Ok(c) => c.found,
            Err(e) => {
                tracing::debug!(error = %e, "cannot read the conversation for walkthroughs");
                return PrWalkthrough::None;
            }
        };
        let best = found
            .into_iter()
            .filter_map(|f| match f.walkthrough {
                Ok(w) => Some((f.url, w)),
                Err(e) => {
                    tracing::debug!(url = %f.url, error = %e, "not a usable walkthrough comment");
                    None
                }
            })
            .max_by_key(|(_, w)| w.created_at);
        match best {
            Some((url, w)) => {
                let made_for = w
                    .scope
                    .head_commit
                    .clone()
                    .unwrap_or_else(|| head.to_owned());
                PrWalkthrough::Attached {
                    comment_url: url,
                    outdated: made_for != head,
                    head_sha: made_for,
                    title: w.title,
                    steps: u32::try_from(w.steps.len()).unwrap_or(u32::MAX),
                }
            }
            None => PrWalkthrough::None,
        }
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
        let attached = p.path.starts_with("https://") || p.path.starts_with("http://");
        if !attached && !is_committed_walkthrough(&p.path) {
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
        if attached {
            return self
                .import_attached(&p, &worktree.workspace, head, &merge_base)
                .await;
        }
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
            .import(
                &worktree.workspace,
                doc,
                &p.path,
                StorageMode::Committed,
                link,
                &merge_base,
            )
            .await?;
        Ok(ImportResult {
            id: w.id,
            workspace: w.workspace,
        })
    }

    /// Import the walkthrough in the comment at `p.path` (its URL).
    async fn import_attached(
        &self,
        p: &ImportParams,
        workspace: &coqo_protocol::methods::workspace::WorkspaceId,
        head: String,
        merge_base: &str,
    ) -> Result<ImportResult, ErrorObject> {
        let invalid = |why: &str| {
            ErrorObject::new(
                codes::INVALID_WALKTHROUGH,
                format!("{} is not a usable walkthrough: {why}", p.path),
            )
        };
        let comments = pr_attach::comments(&self.prs, &p.id)
            .await
            .map_err(|e| ErrorObject::new(codes::CODE_HOST_UNREACHABLE, e))?;
        let found = comments
            .found
            .into_iter()
            .find(|f| f.url == p.path)
            .ok_or_else(|| {
                ErrorObject::new(
                    codes::NOT_FOUND,
                    format!("no walkthrough comment at {} on #{}", p.path, p.id.number),
                )
            })?;
        let doc = found.walkthrough.map_err(|e| invalid(&e))?;
        let link = WalkthroughPr {
            id: p.id.clone(),
            head_sha: head,
        };
        let w = self
            .walkthroughs
            .import(workspace, doc, &p.path, StorageMode::Pr, link, merge_base)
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
