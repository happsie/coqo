// SPDX-License-Identifier: Apache-2.0

//! Proposed edits (#939, ADR 0055 "Trust and permissions", `edits.propose`):
//! a mod proposes new text for files, or their deletion, and nothing is
//! written unless the user accepts it in Coqo's diff view.
//!
//! - **`mod/proposeEdit`** checks every path as `mod/writeFile`'s are
//!   ([`checked_path`]) and keeps a hash of each file's text as it is now,
//!   an open buffer's included. At most [`MAX_MOD_PROPOSALS`] open per mod,
//!   [`MAX_PROPOSAL_FILES`] files and [`MAX_PROPOSAL_BYTES`] of text each.
//!   Proposed while the mod answers a click (`view/event`,
//!   `command/run`), it is the mod's to open with `open_proposal`;
//!   otherwise Coqo raises its own alert ([`ALERT_SOURCE`]), which opens it.
//! - **`mods/resolveProposal`**: Reject writes nothing. Accept checks every
//!   file first: one whose text changed since the proposal, or that has
//!   unsaved edits in an editor, makes the whole proposal `stale` and
//!   nothing is written. Otherwise each file is written through
//!   [`BufferService::write_whole_confined`] with the mod's origin (an open
//!   buffer gets a revertible change and is saved), reaching the path
//!   checked again just before with no symlink followed (#1031), or
//!   deleted to the trash (by path, through `fs/delete`'s handler); if one
//!   fails, the ones done are put back.
//! - **The mod hears** `edit/resolved` with the outcome (`accepted`,
//!   `rejected`, `stale` with the changed files, `withdrawn`), on its
//!   running process. `mod/withdrawProposal` withdraws one of its own;
//!   turning the mod off or removing it withdraws all of them.
//! - **`mods/proposals`** lists the open ones (the current list first, then
//!   the whole list after each change); **`mods/proposal`** gives one with
//!   each file's text now and as proposed, or its outcome once resolved.
//!   Resolved proposals are kept for [`KEPT_RESOLVED`] answers, in memory
//!   only: after a restart the daemon knows none (`NOT_FOUND`).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use coqo_protocol::methods::alerts::{AlertKind, AlertTarget};
use coqo_protocol::methods::buffer::Origin;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::fs::{DeleteParams, RestoreParams};
use coqo_protocol::methods::mods::{
    self as mm, ListParams, ModProposal, ModProposals, ProposalDetail, ProposalFile, ProposalId,
    ProposalParams, ProposalStatus, ProposalTexts, ResolveProposalParams,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_protocol::modapi::{
    self, EDITS_PROPOSE, MAX_MOD_PROPOSALS, MAX_PROPOSAL_BYTES, MAX_PROPOSAL_FILES,
    MAX_PROPOSAL_TITLE, ProposeEditParams, ProposeEditResult, WithdrawProposalParams,
    WithdrawProposalResult,
};
use coqo_protocol::modwire::{EditResolved, EditResolvedParams, ProposalOutcome};
use coqo_protocol::{Access, ErrorObject, EventFeed, Method as _, Router, Sequenced};
use futures_util::StreamExt as _;
use serde_json::Value;
use tokio::sync::watch;

use super::{
    Intent, ModConn, ModWrites, acting, checked_path, lock, refused, rel_of, shown, to_value,
};
use crate::alerts::NewAlert;
use crate::buffers::WholeWrite;
use crate::walkthroughs::current_text;

/// Coqo's own alert source for a proposal made outside a user's click.
pub const ALERT_SOURCE: &str = "mods.proposal";
/// Resolved proposals kept to answer `mods/proposal` with their outcome.
pub const KEPT_RESOLVED: usize = 200;

/// A file of a proposal, as kept.
#[derive(Clone, Debug)]
struct Held {
    /// Where it is, real.
    real: PathBuf,
    /// The proposed text; `None` deletes it.
    text: Option<String>,
    /// The hash of its text when proposed; `None` when it didn't exist.
    base: Option<String>,
}

#[derive(Debug)]
struct Kept {
    info: ModProposal,
    files: Vec<Held>,
    /// An accept is writing it: nothing else may resolve it meanwhile.
    resolving: bool,
}

#[derive(Debug, Default)]
struct State {
    open: Vec<Kept>,
    resolved: VecDeque<ModProposal>,
}

/// The proposals, open and recently resolved. Part of [`ModWrites`].
#[derive(Debug)]
pub(super) struct Proposals {
    state: Mutex<State>,
    /// The open ones as `mods/proposals` serves them, with a sequence
    /// number.
    list: watch::Sender<(u64, Arc<ModProposals>)>,
}

impl Default for Proposals {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            list: watch::channel((0, Arc::new(ModProposals::default()))).0,
        }
    }
}

impl Proposals {
    /// Publish the open proposals. Under the state's lock.
    fn publish(&self, state: &State) {
        let list = ModProposals {
            proposals: state.open.iter().map(|k| k.info.clone()).collect(),
        };
        self.list.send_modify(|(seq, current)| {
            *seq += 1;
            *current = Arc::new(list);
        });
    }
}

/// A new proposal id: `p-` and 16 random hex digits.
fn new_id() -> ProposalId {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        // Unique enough for one daemon: the time.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes = (now as u64).to_be_bytes();
    }
    ProposalId(format!(
        "p-{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::invalid_params(message.into())
}

fn not_found(id: &ProposalId) -> ErrorObject {
    ErrorObject::new(
        codes::NOT_FOUND,
        format!("Coqo doesn't know the proposal {id}: it was made before the daemon restarted"),
    )
}

/// `"1 file"`, `"3 files"`.
fn files(n: usize) -> String {
    if n == 1 {
        "1 file".to_owned()
    } else {
        format!("{n} files")
    }
}

/// A done write of an accept, to put back if a later one fails.
enum Done {
    Wrote(PathBuf, WholeWrite),
    Removed {
        root: RootId,
        rel: String,
        restore: Option<String>,
    },
}

impl ModWrites {
    /// The hash of file `rel` of `root` as it is now, an open buffer's
    /// text included; `None` when it doesn't exist.
    async fn hash_now(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
        rel: &str,
    ) -> Result<Option<String>, ErrorObject> {
        let services = self.services()?;
        match current_text(
            &services.workspaces,
            &services.buffers,
            workspace,
            root,
            rel,
        )
        .await
        {
            Ok(t) => Ok(Some(coqo_anchors::text_hash(&t.text))),
            Err(e) if e.code == codes::NOT_FOUND => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether `file` of `info` changed since it was proposed, or has
    /// unsaved edits in an editor: then accepting would write over
    /// something the user didn't see.
    async fn changed_since(&self, info: &ModProposal, i: usize, held: &Held) -> bool {
        let Ok(services) = self.services() else {
            return true;
        };
        let file = &info.files[i];
        // Still where the mod may write: the root may have moved since.
        let Ok(root) = self.root(&info.workspace, file.root).await else {
            return true;
        };
        if checked_path(&root, &root, &file.path, false, Intent::Propose).as_ref() != Ok(&held.real)
        {
            return true;
        }
        if services.buffers.is_dirty(&info.workspace, &held.real) == Some(true) {
            return true;
        }
        match self.hash_now(&info.workspace, file.root, &file.path).await {
            Ok(now) => now != held.base,
            Err(_) => true,
        }
    }

    /// `mod/proposeEdit`.
    pub(super) async fn propose(
        &self,
        conn: &ModConn,
        p: Result<ProposeEditParams, ErrorObject>,
    ) -> Result<Value, ErrorObject> {
        let p = p?;
        let name = modapi::ProposeEdit::NAME;
        let services = self.services()?;
        let title = p.title.trim();
        if title.is_empty() {
            return Err(invalid("the proposal has no title"));
        }
        if title.contains(['\n', '\r']) {
            return Err(invalid("a proposal's title is one line"));
        }
        if title.chars().count() > MAX_PROPOSAL_TITLE {
            return Err(invalid(format!(
                "a proposal's title has at most {MAX_PROPOSAL_TITLE} characters"
            )));
        }
        if p.files.is_empty() || p.files.len() > MAX_PROPOSAL_FILES {
            return Err(invalid(format!(
                "a proposal has 1 to {MAX_PROPOSAL_FILES} files"
            )));
        }
        let bytes: usize = p
            .files
            .iter()
            .map(|f| f.text.as_ref().map_or(0, String::len))
            .sum();
        if bytes > MAX_PROPOSAL_BYTES {
            return Err(invalid(format!(
                "a proposal has at most {} MiB of text",
                MAX_PROPOSAL_BYTES / (1024 * 1024)
            )));
        }
        let roots = services.workspaces.roots(p.workspace.clone()).await?;
        let root_id = match p.root {
            Some(r) => r,
            None => roots.first().map(|(id, _)| *id).ok_or_else(|| {
                ErrorObject::new(
                    codes::UNKNOWN_ROOT,
                    format!("workspace {} has no roots", p.workspace),
                )
            })?,
        };
        let root = self.root(&p.workspace, root_id).await?;
        let mut info_files = Vec::with_capacity(p.files.len());
        let mut held = Vec::with_capacity(p.files.len());
        for f in p.files {
            let delete = match (&f.text, f.delete) {
                (Some(_), false) => false,
                (None, true) => true,
                _ => {
                    return Err(invalid(format!(
                        "`{}`: give its `text`, or `delete: true`",
                        shown(&f.path)
                    )));
                }
            };
            let real = checked_path(&root, &root, &f.path, false, Intent::Propose)
                .map_err(|reason| refused(name, EDITS_PROPOSE, reason))?;
            let rel = rel_of(&root, &real);
            if held.iter().any(|h: &Held| h.real == real) {
                return Err(invalid(format!("`{}` is named twice", shown(&rel))));
            }
            if real.is_dir() {
                return Err(invalid(format!("`{}` is a folder", shown(&rel))));
            }
            let base = self.hash_now(&p.workspace, root_id, &rel).await?;
            if delete && base.is_none() {
                return Err(invalid(format!(
                    "`{}` doesn't exist, so it can't be deleted",
                    shown(&rel)
                )));
            }
            info_files.push(ProposalFile {
                root: root_id,
                path: rel,
                delete,
                create: base.is_none(),
                changed: false,
            });
            held.push(Held {
                real,
                text: f.text,
                base,
            });
        }
        let id = new_id();
        let mod_name = self.name_of(conn.id());
        let info = ModProposal {
            id: id.clone(),
            mod_id: conn.id().to_owned(),
            mod_name: mod_name.clone(),
            workspace: p.workspace.clone(),
            title: title.to_owned(),
            status: ProposalStatus::Open,
            files: info_files,
        };
        {
            let mut state = lock(&self.proposals.state);
            let open = state
                .open
                .iter()
                .filter(|k| k.info.mod_id == conn.id())
                .count();
            if open >= MAX_MOD_PROPOSALS {
                return Err(ErrorObject::new(
                    codes::MOD_BUSY,
                    format!("It has {MAX_MOD_PROPOSALS} open proposals already"),
                ));
            }
            state.open.push(Kept {
                info: info.clone(),
                files: held,
                resolving: false,
            });
            self.proposals.publish(&state);
        }
        tracing::debug!(target: "mod", id = %conn.id(), proposal = %id, files = info.files.len(), "a mod proposed an edit");
        // Outside a click, the mod can't open it: Coqo says so itself.
        if !conn.answering_gesture() {
            let raised = services.alerts.raise(NewAlert {
                source: ALERT_SOURCE.to_owned(),
                key: id.0.clone(),
                workspace: Some(p.workspace),
                session: None,
                kind: AlertKind::NeedsYou,
                title: format!(
                    "{mod_name} proposes a change to {}",
                    files(info.files.len())
                ),
                body: Some(info.title.clone()),
                target: Some(AlertTarget::ModProposal {
                    mod_id: conn.id().to_owned(),
                    proposal: id.clone(),
                }),
            });
            if let Err(e) = raised {
                tracing::warn!(target: "mod", proposal = %id, error = %e, "can't raise a proposal's alert");
            }
        }
        to_value(ProposeEditResult { proposal: id })
    }

    /// `mod/withdrawProposal`.
    pub(super) fn withdraw(
        &self,
        conn: &ModConn,
        p: Result<WithdrawProposalParams, ErrorObject>,
    ) -> Result<Value, ErrorObject> {
        let p = p?;
        let owner = {
            let state = lock(&self.proposals.state);
            state
                .open
                .iter()
                .find(|k| k.info.id == p.proposal)
                .map(|k| (k.info.mod_id.clone(), k.resolving))
        };
        let withdrawn = match owner {
            Some((owner, _)) if owner != conn.id() => {
                return Err(refused(
                    modapi::WithdrawProposal::NAME,
                    EDITS_PROPOSE,
                    format!("{} is another mod's proposal", p.proposal),
                ));
            }
            // The user is accepting it: too late.
            Some((_, true)) | None => false,
            Some((_, false)) => self
                .finish(&p.proposal, ProposalOutcome::Withdrawn, &[], false)
                .is_some(),
        };
        to_value(WithdrawProposalResult { withdrawn })
    }

    /// Withdraw every open proposal of the mod `id` (turned off, removed).
    pub(super) fn withdraw_all(&self, id: &str) {
        let ids: Vec<ProposalId> = lock(&self.proposals.state)
            .open
            .iter()
            .filter(|k| k.info.mod_id == id && !k.resolving)
            .map(|k| k.info.id.clone())
            .collect();
        for proposal in ids {
            self.finish(&proposal, ProposalOutcome::Withdrawn, &[], false);
        }
    }

    /// Close the open proposal `id` with `outcome` (`changed` marks a stale
    /// one's files by index), tell its mod, and resolve its alert. `None`
    /// when it isn't open (or an accept is writing it and `writing` is
    /// false).
    ///
    /// The mod hears it on its running process, found by its id: the host
    /// registers a process before it reads anything the process sent after
    /// its `initialize` answer, so a withdrawal it asks for first finds it
    /// too (#1010).
    fn finish(
        &self,
        id: &ProposalId,
        outcome: ProposalOutcome,
        changed: &[usize],
        writing: bool,
    ) -> Option<ModProposal> {
        let info = {
            let mut state = lock(&self.proposals.state);
            let at = state
                .open
                .iter()
                .position(|k| &k.info.id == id && k.resolving == writing)?;
            let mut info = state.open.remove(at).info;
            info.status = match outcome {
                ProposalOutcome::Accepted => ProposalStatus::Accepted,
                ProposalOutcome::Rejected => ProposalStatus::Rejected,
                ProposalOutcome::Stale => ProposalStatus::Stale,
                ProposalOutcome::Withdrawn => ProposalStatus::Withdrawn,
            };
            for &i in changed {
                if let Some(f) = info.files.get_mut(i) {
                    f.changed = true;
                }
            }
            state.resolved.push_back(info.clone());
            while state.resolved.len() > KEPT_RESOLVED {
                state.resolved.pop_front();
            }
            self.proposals.publish(&state);
            info
        };
        if let Ok(services) = self.services()
            && let Err(e) = services.alerts.resolve(ALERT_SOURCE, &id.0)
        {
            tracing::warn!(target: "mod", proposal = %id, error = %e, "can't resolve a proposal's alert");
        }
        let params = EditResolvedParams {
            proposal: id.clone(),
            outcome,
            changed: info
                .files
                .iter()
                .filter(|f| f.changed)
                .map(|f| f.path.clone())
                .collect(),
        };
        let conn = lock(&self.conns)
            .get(&info.mod_id)
            .and_then(std::sync::Weak::upgrade);
        if let Some(conn) = conn {
            conn.notify_typed::<EditResolved>(params);
        } else {
            tracing::debug!(target: "mod", id = %info.mod_id, proposal = %id, "the mod isn't running to hear what became of its proposal");
        }
        tracing::debug!(target: "mod", id = %info.mod_id, proposal = %id, ?outcome, "a proposal was resolved");
        Some(info)
    }

    /// `mods/proposal`.
    pub async fn proposal(&self, p: ProposalParams) -> Result<ProposalDetail, ErrorObject> {
        let found = {
            let state = lock(&self.proposals.state);
            match state.open.iter().find(|k| k.info.id == p.proposal) {
                Some(k) => Ok((k.info.clone(), k.files.clone())),
                None => Err(state
                    .resolved
                    .iter()
                    .rev()
                    .find(|i| i.id == p.proposal)
                    .cloned()),
            }
        };
        let (mut info, held) = match found {
            Ok(open) => open,
            Err(Some(resolved)) => {
                return Ok(ProposalDetail {
                    proposal: resolved,
                    texts: Vec::new(),
                });
            }
            Err(None) => return Err(not_found(&p.proposal)),
        };
        let services = self.services()?;
        let mut texts = Vec::with_capacity(held.len());
        for (i, h) in held.iter().enumerate() {
            let file = &info.files[i];
            let (current, error) = match current_text(
                &services.workspaces,
                &services.buffers,
                &info.workspace,
                file.root,
                &file.path,
            )
            .await
            {
                Ok(t) => (Some(t.text), None),
                Err(e) if e.code == codes::NOT_FOUND => (None, None),
                Err(e) => (None, Some(e.message)),
            };
            texts.push(ProposalTexts {
                current,
                proposed: h.text.clone(),
                error,
            });
            let changed = self.changed_since(&info, i, h).await;
            info.files[i].changed = changed;
        }
        Ok(ProposalDetail {
            proposal: info,
            texts,
        })
    }

    /// `mods/resolveProposal`.
    pub async fn resolve(&self, p: ResolveProposalParams) -> Result<ProposalDetail, ErrorObject> {
        let id = p.proposal;
        let claimed = {
            let mut state = lock(&self.proposals.state);
            match state.open.iter_mut().find(|k| k.info.id == id) {
                Some(k) if !k.resolving => {
                    k.resolving = true;
                    Some((k.info.clone(), k.files.clone()))
                }
                // Another accept is writing it: answer as it is.
                Some(_) => None,
                None => None,
            }
        };
        let Some((info, held)) = claimed else {
            return self.proposal(ProposalParams { proposal: id }).await;
        };
        let outcome = if p.accept {
            self.accept(&info, &held).await
        } else {
            Ok((ProposalOutcome::Rejected, Vec::new()))
        };
        match outcome {
            Ok((outcome, changed)) => {
                self.finish(&id, outcome, &changed, true);
                self.proposal(ProposalParams { proposal: id }).await
            }
            Err(e) => {
                // Nothing written: it stays open.
                let mut state = lock(&self.proposals.state);
                if let Some(k) = state.open.iter_mut().find(|k| k.info.id == id) {
                    k.resolving = false;
                }
                Err(e)
            }
        }
    }

    /// Write `info`'s files, or nothing when one changed since: the
    /// outcome, and the changed files' indices.
    async fn accept(
        &self,
        info: &ModProposal,
        held: &[Held],
    ) -> Result<(ProposalOutcome, Vec<usize>), ErrorObject> {
        let mut changed = Vec::new();
        for (i, h) in held.iter().enumerate() {
            if self.changed_since(info, i, h).await {
                changed.push(i);
            }
        }
        if !changed.is_empty() {
            return Ok((ProposalOutcome::Stale, changed));
        }
        let services = self.services()?;
        let origin = Origin::of_mod(info.mod_id.as_str());
        let mut done = Vec::new();
        for (i, h) in held.iter().enumerate() {
            let file = &info.files[i];
            let result = match &h.text {
                Some(text) => services
                    .buffers
                    .write_whole_confined(&info.workspace, &origin, h.real.clone(), text.clone())
                    .await
                    .map(|write| Done::Wrote(h.real.clone(), write)),
                // Deleted where it was checked, through handles (#1072).
                None => match self
                    .root(&info.workspace, file.root)
                    .await
                    .and_then(|root| {
                        acting(&root, &file.path, false).map_err(|reason| {
                            refused(mm::ResolveProposal::NAME, EDITS_PROPOSE, reason)
                        })
                    }) {
                    Err(e) => Err(e),
                    Ok(rel) => services
                        .workspaces
                        .delete_entry_as(
                            DeleteParams {
                                workspace: info.workspace.clone(),
                                root: file.root,
                                path: rel.clone(),
                                permanent: false,
                            },
                            true,
                        )
                        .await
                        .map(|deleted| Done::Removed {
                            root: file.root,
                            rel,
                            restore: deleted.restore,
                        }),
                },
            };
            match result {
                Ok(d) => done.push(d),
                Err(e) => {
                    self.undo(info, &origin, done).await;
                    // It changed under the write (an edit in between).
                    if e.code == codes::SAVE_CONFLICT {
                        return Ok((ProposalOutcome::Stale, vec![i]));
                    }
                    return Err(ErrorObject::new(
                        e.code,
                        format!(
                            "`{}` couldn't be written, so nothing was: {}",
                            file.path, e.message
                        ),
                    ));
                }
            }
        }
        tracing::debug!(target: "mod", id = %info.mod_id, proposal = %info.id, files = held.len(), "a proposal was written");
        Ok((ProposalOutcome::Accepted, Vec::new()))
    }

    /// Put back what an accept did, last first. Best effort.
    async fn undo(&self, info: &ModProposal, origin: &Origin, done: Vec<Done>) {
        let Ok(services) = self.services() else {
            return;
        };
        for d in done.into_iter().rev() {
            let result = match d {
                Done::Wrote(real, write) => services.buffers.undo_whole(origin, real, write).await,
                Done::Removed {
                    root,
                    rel,
                    restore: Some(restore),
                } => services
                    .workspaces
                    .restore_entry_as(
                        RestoreParams {
                            workspace: info.workspace.clone(),
                            root,
                            path: rel,
                            restore,
                        },
                        true,
                    )
                    .await
                    .map(drop),
                Done::Removed { rel, .. } => Err(ErrorObject::internal(format!(
                    "{rel} can't be brought back"
                ))),
            };
            if let Err(e) = result {
                tracing::error!(target: "mod", proposal = %info.id, error = %e.message, "can't put back a file of a proposal that failed");
            }
        }
    }

    /// `mods/proposals`: the open ones now, then after each change.
    pub fn proposals(&self) -> EventFeed<ModProposals> {
        let mut rx = self.proposals.list.subscribe();
        let first = rx.borrow_and_update().clone();
        let head = first.0;
        let events =
            futures_util::stream::unfold((rx, Some(first)), |(mut rx, first)| async move {
                let (seq, list) = match first {
                    Some(first) => first,
                    None => {
                        rx.changed().await.ok()?;
                        rx.borrow_and_update().clone()
                    }
                };
                let event = Sequenced {
                    seq,
                    event: ModProposals::clone(&list),
                };
                Some((Ok(event), (rx, None)))
            })
            .boxed();
        EventFeed { head, events }
    }

    /// The name of the mod `id`, as the daemon knows it; else its id.
    fn name_of(&self, id: &str) -> String {
        lock(&self.names)
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_owned())
    }
}

/// Register `mods/proposals`, `mods/proposal` and `mods/resolveProposal`,
/// daemon token only.
pub fn register(router: Router, writes: Arc<ModWrites>) -> Router {
    let (list, get, resolve) = (
        Arc::clone(&writes),
        Arc::clone(&writes),
        Arc::clone(&writes),
    );
    router
        .topic_with::<mm::Proposals, _, _>(Access::daemon(), move |_, ListParams {}, _| {
            std::future::ready(Ok(list.proposals()))
        })
        .method_with::<mm::Proposal, _, _>(Access::daemon(), move |_, p: ProposalParams| {
            let writes = Arc::clone(&get);
            async move { writes.proposal(p).await }
        })
        .method_with::<mm::ResolveProposal, _, _>(
            Access::daemon(),
            move |_, p: ResolveProposalParams| {
                let writes = Arc::clone(&resolve);
                async move { writes.resolve(p).await }
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_p_and_16_hex_digits_and_differ() {
        let (a, b) = (new_id(), new_id());
        assert_ne!(a, b);
        let hex = a.0.strip_prefix("p-").unwrap();
        assert_eq!(hex.len(), 16);
        assert!(hex.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn the_list_is_published_with_a_new_sequence_number() {
        let p = Proposals::default();
        let mut rx = p.list.subscribe();
        assert_eq!(rx.borrow_and_update().0, 0);
        p.publish(&State::default());
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow_and_update().0, 1);
    }
}
