// SPDX-License-Identifier: Apache-2.0

//! `prs/target` and `prs/create`: opening a change request from the branch
//! a workspace root is on (#755, ADR 0039 "Opening a change request").
//!
//! - **Local first.** The root's repository says where the branch goes:
//!   the remote [`Repo::push`](coqo_git::Repo::push) would push it to, the
//!   branch's name there (`@{push}`), and the remote's default branch, all
//!   from what the clone already knows ([`PushTarget`]). Nothing is fetched
//!   or pushed here; the UI pushes with `git/push` (ADR 0034).
//! - **Which account.** The remote's URL, normalised ([`RemoteKey`]), names
//!   the host; the signed-in account for it is asked. No account is
//!   `CODE_HOST_SIGNED_OUT`; a local path or an unknown host is
//!   `UNSUPPORTED`. Forks (a branch pushed to one repository, the change
//!   request in another) are not supported yet.
//! - **The base.** The one asked for, else the remote's default branch
//!   (`refs/remotes/<remote>/HEAD`), else `main` or `master` if the remote
//!   has it. Its merge base with `HEAD` and the commits ahead come from the
//!   remote-tracking ref (`origin/main`), so a stale local `main` doesn't
//!   matter.
//! - **One per head.** `prs/target` searches the host for an open change
//!   request from this head into this base, checks each hit's head is this
//!   branch in this repository (not a fork's branch of the same name), and
//!   returns it: the UI opens it rather than a second.
//! - **Create** works the repository and head out again rather than trust
//!   the UI, and refuses a branch the remote doesn't have at `HEAD`.
//!
//! **Access:** every route takes the daemon token.

#[cfg(test)]
mod tests;

use std::sync::Arc;

use coqo_git::PushTarget;
use coqo_githost::registry::HostRegistry;
use coqo_githost::remote::RemoteKey;
use coqo_githost::{ChangeFilter, ChangeQuery, ChangeStateFilter, GitHost, NewChange, RepoRef};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::prs::{
    self as pm, PrCreateParams, PrCreated, PrExisting, PrTarget, PrTargetParams,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_protocol::{Access, ErrorObject, Router};

use crate::git::GitService;
use crate::pr_view::{host_error, protocol_repo};

/// How many search hits are checked for being this branch's.
const MAX_CANDIDATES: usize = 5;

/// What the root's repository says about its branch and the base.
#[derive(Clone, Debug)]
struct Local {
    target: PushTarget,
    base: String,
    base_rev: Option<String>,
    merge_base: Option<String>,
    ahead: u32,
}

/// The routes, over the git service (for the roots' repositories) and the
/// daemon's code-host registry.
#[derive(Debug)]
pub struct PrCreateService {
    git: Arc<GitService>,
    hosts: Arc<HostRegistry>,
}

impl PrCreateService {
    pub fn new(git: Arc<GitService>, hosts: Arc<HostRegistry>) -> Arc<Self> {
        Arc::new(Self { git, hosts })
    }

    /// The root's branch, where it is pushed, and the base.
    async fn local(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
        base: Option<String>,
    ) -> Result<Local, ErrorObject> {
        if let Some(b) = &base
            && !valid_branch(b)
        {
            return Err(ErrorObject::invalid_params(format!(
                "not a branch name: {b:?}"
            )));
        }
        self.git
            .with_repo(workspace, root, move |repo| {
                let target = repo.push_target()?;
                let on_remote = |b: &str| {
                    repo.commit_of(&format!("refs/remotes/{}/{b}", target.remote))
                        .is_some()
                };
                let base = base.unwrap_or_else(|| {
                    [
                        target.default_branch.as_deref(),
                        Some("main"),
                        Some("master"),
                    ]
                    .into_iter()
                    .flatten()
                    .find(|b| on_remote(b))
                    .or(target.default_branch.as_deref())
                    .unwrap_or("main")
                    .to_owned()
                });
                let (base_rev, merge_base, ahead) = if on_remote(&base) {
                    // The full ref: a local branch named `origin/main`
                    // can't stand in for it.
                    let full = format!("refs/remotes/{}/{base}", target.remote);
                    let merge_base = repo.merge_base(&full, "HEAD")?;
                    let ahead = repo.count_commits(&full, "HEAD")?;
                    (Some(format!("{}/{base}", target.remote)), merge_base, ahead)
                } else {
                    (None, None, 0)
                };
                Ok(Local {
                    target,
                    base,
                    base_rev,
                    merge_base,
                    ahead,
                })
            })
            .await
    }

    /// The signed-in account for the host `remote` (at `url`) is on, and
    /// the repository there.
    fn host_repo(
        &self,
        remote: &str,
        url: &str,
    ) -> Result<(RepoRef, Arc<dyn GitHost>), ErrorObject> {
        let key = RemoteKey::parse(url).ok_or_else(|| {
            ErrorObject::new(
                codes::UNSUPPORTED,
                format!("{remote} isn't on a code host, so there's nowhere to open a pull request"),
            )
        })?;
        let host = self
            .hosts
            .all()
            .into_iter()
            .find(|h| h.provider().host.eq_ignore_ascii_case(&key.host))
            .ok_or_else(|| {
                ErrorObject::new(
                    codes::CODE_HOST_SIGNED_OUT,
                    format!(
                        "not signed in to {}; sign in from Settings → Code hosts",
                        key.host
                    ),
                )
            })?;
        if !host.capabilities().create_changes {
            return Err(ErrorObject::new(
                codes::UNSUPPORTED,
                format!("Coqo can't open pull requests on {} yet", key.host),
            ));
        }
        let (owner, name) = key.path.rsplit_once('/').ok_or_else(|| {
            ErrorObject::new(
                codes::UNSUPPORTED,
                format!("{remote} doesn't name a repository on {}", key.host),
            )
        })?;
        let repo = RepoRef::new(host.provider().kind, key.host.clone(), owner, name);
        Ok((repo, host))
    }

    /// An open change request in `repo` from `head` (in `repo` itself, not
    /// a fork) into `base`. A host that can't be asked right now (rate
    /// limits, the network) doesn't stop the answer: `None`.
    async fn existing(
        &self,
        host: &dyn GitHost,
        repo: &RepoRef,
        head: &str,
        base: &str,
    ) -> Result<Option<PrExisting>, ErrorObject> {
        let query = ChangeQuery {
            filter: ChangeFilter::Any,
            repo: Some(repo.clone()),
            state: ChangeStateFilter::Open,
            terms: Some(format!("head:{head} base:{base}")),
        };
        let page = match host.list_changes(&query, None).await {
            Ok(page) => page,
            Err(e) if e.is_transient() => {
                tracing::warn!(error = %e, "can't look for an open pull request");
                return Ok(None);
            }
            Err(e) => return Err(host_error(e)),
        };
        let ids: Vec<_> = page
            .items
            .iter()
            .take(MAX_CANDIDATES)
            .map(|c| c.id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(None);
        }
        let details = match host.change_details(&ids).await {
            Ok(details) => details,
            Err(e) if e.is_transient() => {
                tracing::warn!(error = %e, "can't check an open pull request");
                return Ok(None);
            }
            Err(e) => return Err(host_error(e)),
        };
        Ok(details.into_iter().flatten().find_map(|d| {
            (d.head_ref == head && d.base_ref == base && d.head_repo.is_none()).then(|| {
                PrExisting {
                    id: im::ChangeRef {
                        repo: protocol_repo(&d.summary.id.repo),
                        number: d.summary.id.number,
                    },
                    url: d.summary.url,
                    title: d.summary.title,
                    draft: d.summary.draft,
                }
            })
        }))
    }

    /// `prs/target`.
    pub async fn target(&self, p: PrTargetParams) -> Result<PrTarget, ErrorObject> {
        let local = self.local(&p.workspace, p.root, p.base).await?;
        let t = &local.target;
        let (repo, host) = self.host_repo(&t.remote, &t.url)?;
        let existing = self
            .existing(host.as_ref(), &repo, &t.remote_branch, &local.base)
            .await?;
        Ok(PrTarget {
            repo: protocol_repo(&repo),
            remote: t.remote.clone(),
            branch: t.branch.clone(),
            head: t.remote_branch.clone(),
            pushed: t.pushed.is_some() && t.pushed == t.head,
            head_sha: t.head.clone(),
            remote_sha: t.pushed.clone(),
            drafts: host.capabilities().drafts,
            base: local.base,
            base_rev: local.base_rev,
            merge_base: local.merge_base,
            ahead: local.ahead,
            existing,
        })
    }

    /// `prs/create`.
    pub async fn create(&self, p: PrCreateParams) -> Result<PrCreated, ErrorObject> {
        let title = p.title.trim();
        if title.is_empty() {
            return Err(ErrorObject::invalid_params("a pull request needs a title"));
        }
        let local = self.local(&p.workspace, p.root, Some(p.base)).await?;
        let t = &local.target;
        if p.branch.as_deref().is_some_and(|b| b != t.branch)
            || p.head_sha.is_some() && p.head_sha != t.head
        {
            return Err(ErrorObject::invalid_params(
                "The branch changed since the form looked at it: open the form again",
            ));
        }
        if t.pushed.is_none() {
            return Err(ErrorObject::invalid_params(format!(
                "{} doesn't have {} yet: push it first",
                t.remote, t.branch
            )));
        }
        if t.pushed != t.head {
            return Err(ErrorObject::invalid_params(format!(
                "{} doesn't have your latest commits on {}: push it first",
                t.remote, t.branch
            )));
        }
        if t.remote_branch == local.base {
            return Err(ErrorObject::invalid_params(format!(
                "{} can't be merged into itself: pick another base",
                local.base
            )));
        }
        let (repo, host) = self.host_repo(&t.remote, &t.url)?;
        let change = NewChange {
            base: local.base.clone(),
            head: t.remote_branch.clone(),
            title: title.to_owned(),
            body: p.body,
            draft: p.draft && host.capabilities().drafts,
        };
        let created = host
            .create_change(&repo, &change)
            .await
            .map_err(host_error)?;
        Ok(PrCreated {
            id: im::ChangeRef {
                repo: protocol_repo(&created.id.repo),
                number: created.id.number,
            },
            url: created.url,
        })
    }
}

/// Whether `name` can be a branch on the remote: no option, space or range
/// (git's own check comes after).
fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && !name.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
}

/// Register `prs/target` and `prs/create` on `router`.
pub fn register(router: Router, svc: Arc<PrCreateService>) -> Router {
    let create = Arc::clone(&svc);
    router
        .method_with::<pm::Target, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&svc);
            async move { svc.target(p).await }
        })
        .method_with::<pm::Create, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&create);
            async move { svc.create(p).await }
        })
}
