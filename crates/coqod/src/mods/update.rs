// SPDX-License-Identifier: Apache-2.0

//! Updating and rolling back git mods (#933, ADR 0055, "Update").
//!
//! Coqo never updates a mod by itself: the pin moves only on
//! `mods/update` or `mods/rollback`, which the user sends from the update
//! dialog after `mods/updatePlan` showed what changes.
//!
//! - **The plan** fetches the commit into the bare clone and reads its
//!   manifest there (a roll back reads it from the clone without fetching
//!   when a branch or tag there has it); it extracts and runs nothing. The
//!   commit must be on a branch or tag of the repository (#1024). It diffs what the consent covers (`run`,
//!   permissions, tools) and what the mod adds, checks the repository's
//!   identity on github.com, and carries the upstream check's warnings.
//! - **Consent:** when the new manifest's consent hash isn't the one the
//!   user agreed to, the update needs that hash, exactly as turning the mod
//!   on does. A mod the user never agreed to is off and stays off; turning
//!   it on asks.
//! - **Applying** exports the commit into the store (a folder already
//!   there is replaced, never reused), moves the pin, keeps
//!   the old one as `previous` (with its consent hash, date and track),
//!   restarts the mod on the new folder, and deletes the store folders
//!   that are neither. A roll back is the same move to `previous`, so the
//!   two swap.
//!
//! Updates, roll backs, installs and removes run one at a time
//! (`Mods::installing`).

use std::sync::Arc;

use coqo_mods::lock::{GitPin, LockSource, LockedMod, Previous};
use coqo_mods::manifest::{Checked, Manifest};
use coqo_mods::store::{GitSpec, Resolved, display_name};
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::mods::{
    CheckUpdatesParams, GitSource, ModContributions, ModContributionsDiff, ModInfo, ModListDiff,
    ModPermissionsDiff, ModPin, ModRunChange, ModTool, ModToolsDiff, ModUpdatePlan, ModUpstream,
    RepositoryCheck, RollbackParams, UpdateParams, UpdatePlanParams,
};

use super::upstream::links;
use super::{
    Loaded, Mods, consent, contributions, error, git, grant_for, invalid_manifest, joined_error,
    keep_id, problems, unknown,
};

/// The commit a mod would move to, and its manifest.
struct Target {
    commit: String,
    committed_at: String,
    subject: Option<String>,
    /// What the mod tracks once there.
    track: String,
    checked: Checked,
    /// To export before pinning (#1024: a kept folder is never reused).
    resolved: Box<Resolved>,
}

/// What a plan and an update both work out first.
struct Prepared {
    entry: LockedMod,
    pin: GitPin,
    /// The manifest the mod has now, and its consent hash.
    current: Option<Arc<Manifest>>,
    current_hash: Option<String>,
    target: Target,
    /// `target` is the previous pin.
    rollback: bool,
    repository: RepositoryCheck,
    /// An id to record: none was, and github.com gave one.
    record_id: Option<u64>,
    /// The upstream check's finding about the current pin.
    finding: Option<ModUpstream>,
    /// The new manifest's consent hash.
    hash: Option<String>,
    needs_consent: bool,
}

impl Target {
    fn of(resolved: Resolved) -> Self {
        Self {
            commit: resolved.commit.clone(),
            committed_at: resolved.committed_at.clone(),
            subject: Some(resolved.subject.clone()),
            track: resolved.track.clone(),
            checked: resolved.checked.clone(),
            resolved: Box::new(resolved),
        }
    }
}

fn is_full_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn short(commit: &str) -> &str {
    &commit[..commit.len().min(7)]
}

fn list_diff(old: &[String], new: &[String]) -> ModListDiff {
    ModListDiff {
        added: new.iter().filter(|x| !old.contains(x)).cloned().collect(),
        removed: old.iter().filter(|x| !new.contains(x)).cloned().collect(),
    }
}

/// Items of `new` whose key isn't in `old`, and of `old` not in `new`.
fn by_key<T: Clone>(old: &[T], new: &[T], key: impl Fn(&T) -> &str) -> (Vec<T>, Vec<T>) {
    let has = |list: &[T], k: &str| list.iter().any(|x| key(x) == k);
    (
        new.iter().filter(|x| !has(old, key(x))).cloned().collect(),
        old.iter().filter(|x| !has(new, key(x))).cloned().collect(),
    )
}

fn tools(m: &Manifest) -> Vec<ModTool> {
    m.tools
        .iter()
        .map(|t| ModTool {
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: t.input_schema.clone(),
        })
        .collect()
}

/// What changes from `old` (none when the current manifest has errors) to
/// `new`.
fn diff(
    old: Option<&Manifest>,
    new: &Manifest,
) -> (
    Option<ModRunChange>,
    ModPermissionsDiff,
    ModToolsDiff,
    ModContributionsDiff,
) {
    let ids = |m: &Manifest| -> Vec<String> {
        m.permissions
            .coqo
            .iter()
            .map(|p| p.id().to_owned())
            .collect()
    };
    let empty = Vec::new();
    let pick = |f: fn(&Manifest) -> &Vec<String>| old.map_or(&empty, f);
    let run = match old {
        Some(o) if o.run == new.run => None,
        _ => Some(ModRunChange {
            from: old.map(|o| o.run.clone()).unwrap_or_default(),
            to: new.run.clone(),
        }),
    };
    let permissions = ModPermissionsDiff {
        coqo: list_diff(&old.map(ids).unwrap_or_default(), &ids(new)),
        network: list_diff(pick(|m| &m.permissions.network), &new.permissions.network),
        processes: list_diff(
            pick(|m| &m.permissions.processes),
            &new.permissions.processes,
        ),
        files: list_diff(pick(|m| &m.permissions.files), &new.permissions.files),
    };
    let (old_tools, new_tools) = (old.map(tools).unwrap_or_default(), tools(new));
    let (added, removed) = by_key(&old_tools, &new_tools, |t| t.name.as_str());
    let changed = new_tools
        .iter()
        .filter(|t| {
            old_tools.iter().any(|o| {
                o.name == t.name
                    && (o.description != t.description || o.input_schema != t.input_schema)
            })
        })
        .cloned()
        .collect();
    let tools = ModToolsDiff {
        added,
        removed,
        changed,
    };
    let (o, n) = (
        old.map(contributions).unwrap_or_default(),
        contributions(new),
    );
    let (tabs, tabs_gone) = by_key(&o.tabs, &n.tabs, |x| x.id.as_str());
    let (panes, panes_gone) = by_key(&o.panes, &n.panes, |x| x.id.as_str());
    let (commands, commands_gone) = by_key(&o.commands, &n.commands, |x| x.id.as_str());
    let (items, items_gone) = by_key(&o.status_items, &n.status_items, |x| x.id.as_str());
    let (settings, settings_gone) = by_key(&o.settings, &n.settings, |x| x.key.as_str());
    let contributions = ModContributionsDiff {
        added: ModContributions {
            tabs,
            panes,
            commands,
            status_items: items,
            settings,
        },
        removed: ModContributions {
            tabs: tabs_gone,
            panes: panes_gone,
            commands: commands_gone,
            status_items: items_gone,
            settings: settings_gone,
        },
    };
    (run, permissions, tools, contributions)
}

impl Mods {
    /// `mods/updatePlan`.
    pub async fn update_plan(
        &self,
        UpdatePlanParams { id, commit }: UpdatePlanParams,
    ) -> Result<ModUpdatePlan, ErrorObject> {
        let p = self.prepare(&id, commit).await?;
        let commits = {
            let store = Arc::clone(&self.store);
            let (url, from, to, subdir) = (
                p.pin.url.clone(),
                p.pin.commit.clone(),
                p.target.commit.clone(),
                p.pin.subdir.clone(),
            );
            tokio::task::spawn_blocking(move || {
                store.commits_between(&url, &from, &to, subdir.as_deref())
            })
            .await
            .map_err(joined_error)?
            .ok()
            .flatten()
        };
        let hosts = self.link_hosts().await;
        let (compare_url, range) = links(&p.pin.url, &p.pin.commit, &p.target.commit, &hosts);
        let mut warnings = Vec::new();
        if p.repository == RepositoryCheck::Unchecked {
            warnings.push(format!(
                "GitHub didn't answer, so Coqo couldn't check that {} is still the repository you installed from.",
                display_name(&p.pin.url)
            ));
        }
        let upstream_warning = p
            .finding
            .as_ref()
            .filter(|f| f.head.as_deref() == Some(p.target.commit.as_str()))
            .and_then(|f| f.warning.clone());
        match upstream_warning {
            Some(w) => warnings.push(w),
            None if !p.rollback && commits.is_none() => warnings.push(format!(
                "{} doesn't contain the installed commit {}: this isn't a step forward from what you have.",
                short(&p.target.commit),
                short(&p.pin.commit)
            )),
            None => {}
        }
        let new = p.target.checked.manifest.as_ref();
        let (run_changed, permissions_diff, tools_diff, contributions_diff) = match new {
            Some(n) => diff(p.current.as_deref(), n),
            None => Default::default(),
        };
        let dir = self.store.mod_dir(&id, &p.target.commit);
        let granted = |hash: &str| {
            p.entry
                .grant
                .as_ref()
                .is_some_and(|g| g.consent_sha256 == hash)
        };
        Ok(ModUpdatePlan {
            from: ModPin {
                commit: p.pin.commit.clone(),
                committed_at: p.pin.committed_at.clone(),
                subject: None,
            },
            to: ModPin {
                commit: p.target.commit.clone(),
                committed_at: p.target.committed_at.clone(),
                subject: p.target.subject.clone(),
            },
            track: p.target.track.clone(),
            rollback: p.rollback,
            version_from: p
                .current
                .as_ref()
                .map(|m| m.version.to_string())
                .unwrap_or_default(),
            version_to: new.map(|m| m.version.to_string()),
            name: new.map(|m| m.name.clone()),
            commits,
            run_changed,
            permissions_diff,
            tools_diff,
            contributions_diff,
            needs_consent: p.needs_consent,
            consent: new
                .zip(p.hash.as_deref())
                .map(|(m, hash)| consent(m, &dir, hash, granted(hash))),
            repository_check: p.repository,
            warnings,
            compare_url,
            range,
            problems: problems(&p.target.checked),
            id,
        })
    }

    /// `mods/update`.
    pub async fn update(
        &self,
        UpdateParams {
            id,
            commit,
            consent_sha256,
        }: UpdateParams,
    ) -> Result<ModInfo, ErrorObject> {
        let _installing = self.installing.lock().await;
        self.apply(id, commit, consent_sha256).await
    }

    /// `mods/rollback`.
    pub async fn rollback(
        &self,
        RollbackParams { id, consent_sha256 }: RollbackParams,
    ) -> Result<ModInfo, ErrorObject> {
        let _installing = self.installing.lock().await;
        let previous = {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            let lock = Self::current_lock(&inner);
            let entry = lock.get(&id).ok_or_else(|| unknown(&id))?;
            entry.previous.as_ref().map(|p| p.commit.clone())
        };
        let Some(previous) = previous else {
            return Err(error(
                codes::MOD_INVALID,
                format!("`{id}` has no earlier commit to roll back to"),
            ));
        };
        self.apply(id, previous, consent_sha256).await
    }

    /// The mod `id` and the commit it would move to: `commit`, else what
    /// the upstream check offers (checking first when it has nothing for
    /// the current pin).
    async fn prepare(&self, id: &str, commit: Option<String>) -> Result<Prepared, ErrorObject> {
        let (entry, current, current_hash) = {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            let entry = Self::current_lock(&inner)
                .get(id)
                .cloned()
                .ok_or_else(|| unknown(id))?;
            let loaded = inner.loaded.get(id);
            (
                entry,
                loaded.and_then(|l| l.manifest.clone()),
                loaded.and_then(|l| l.consent_sha256.clone()),
            )
        };
        let LockSource::Git(pin) = entry.source.clone() else {
            return Err(error(
                codes::MOD_INVALID,
                format!(
                    "`{id}` runs from a local folder, which has no updates; Restart reads its manifest again"
                ),
            ));
        };
        let mut finding = self.upstream_of(id, &pin.commit);
        let commit = match commit {
            Some(c) if is_full_commit(&c) => c,
            Some(c) => {
                return Err(error(
                    codes::MOD_INVALID,
                    format!("`{c}` is not a full commit id"),
                ));
            }
            None => {
                if finding.as_ref().is_none_or(|f| f.head.is_none()) {
                    self.check_updates(CheckUpdatesParams {
                        id: Some(id.to_owned()),
                    })
                    .await?;
                    finding = self.upstream_of(id, &pin.commit);
                }
                match finding.as_ref() {
                    Some(ModUpstream {
                        head: Some(head), ..
                    }) => head.clone(),
                    found => {
                        return Err(error(
                            codes::MOD_FETCH_FAILED,
                            found.and_then(|f| f.problem.clone()).unwrap_or_else(|| {
                                format!("Coqo couldn't reach {}", display_name(&pin.url))
                            }),
                        ));
                    }
                }
            }
        };
        if commit == pin.commit {
            return Err(error(
                codes::MOD_INVALID,
                format!("`{id}` is at {} already", short(&commit)),
            ));
        }
        let rollback = entry.previous.as_ref().is_some_and(|p| p.commit == commit);
        let (repository, record_id) = if rollback {
            (RepositoryCheck::None, None)
        } else {
            self.check_repository(&pin).await?
        };
        let mut target = match entry.previous.as_ref().filter(|_| rollback) {
            Some(previous) => self.previous_target(&pin, previous).await?,
            None => {
                // A newer tag the check offered becomes what the mod tracks.
                let reference = finding
                    .as_ref()
                    .filter(|f| f.head.as_deref() == Some(commit.as_str()))
                    .and_then(|f| f.latest_tag.clone())
                    .unwrap_or_else(|| pin.track.clone());
                self.resolve_target(&pin, reference, &commit).await?
            }
        };
        keep_id(&mut target.checked, id);
        let hash = target
            .checked
            .manifest
            .as_ref()
            .map(coqo_mods::consent_sha256);
        let needs_consent = match (&entry.grant, &hash) {
            (Some(grant), Some(hash)) => &grant.consent_sha256 != hash,
            _ => false,
        };
        Ok(Prepared {
            entry,
            pin,
            current,
            current_hash,
            target,
            rollback,
            repository,
            record_id,
            finding,
            hash,
            needs_consent,
        })
    }

    /// Whether `owner/repo` on github.com is still the repository the mod
    /// was installed from: refused when it names another one.
    async fn check_repository(
        &self,
        pin: &GitPin,
    ) -> Result<(RepositoryCheck, Option<u64>), ErrorObject> {
        let now = self.repository_ids.repository_id(&pin.url).await;
        match (pin.repository_id, now) {
            (Some(was), Some(is)) if was == is => Ok((RepositoryCheck::Same, None)),
            (Some(was), Some(is)) => {
                tracing::warn!(target: "mod", url = %display_name(&pin.url), was, is, "the repository was replaced; update refused");
                Err(error(
                    codes::MOD_REPOSITORY_CHANGED,
                    format!(
                        "{} is now a different repository from the one this mod was installed from (it was transferred, renamed or replaced). Coqo won't update from it; remove the mod and install it again if you trust the new one.",
                        display_name(&pin.url)
                    ),
                ))
            }
            (Some(_), None) => Ok((RepositoryCheck::Unchecked, None)),
            (None, now) => Ok((RepositoryCheck::None, now)),
        }
    }

    /// Fetch `commit` (following `reference`) and read its manifest.
    async fn resolve_target(
        &self,
        pin: &GitPin,
        reference: String,
        commit: &str,
    ) -> Result<Target, ErrorObject> {
        let source = GitSource {
            url: pin.url.clone(),
            reference: Some(reference),
            subdir: pin.subdir.clone(),
        };
        let resolved = git::resolve(&self.store, &source, Some(commit.to_owned())).await?;
        Ok(Target::of(resolved))
    }

    /// The previous pin, read from the clone without fetching when the
    /// clone has it on a branch or tag; else fetched and checked like an
    /// update. Its kept store folder is never read: applying exports the
    /// commit again (#1024).
    async fn previous_target(
        &self,
        pin: &GitPin,
        previous: &Previous,
    ) -> Result<Target, ErrorObject> {
        let track = previous.track.clone().unwrap_or_else(|| pin.track.clone());
        let store = Arc::clone(&self.store);
        let spec = GitSpec {
            url: pin.url.clone(),
            reference: Some(track.clone()),
            subdir: pin.subdir.clone(),
        };
        let commit = previous.commit.clone();
        let local =
            tokio::task::spawn_blocking(move || match store.read_local(&spec, &commit)? {
                Some(resolved) if store.on_a_branch_or_tag(&spec.url, &commit)? => {
                    Ok(Some(resolved))
                }
                _ => Ok(None),
            })
            .await
            .map_err(joined_error)?
            .map_err(git::store_error)?;
        match local {
            Some(resolved) => Ok(Target::of(resolved)),
            None => self.resolve_target(pin, track, &previous.commit).await,
        }
    }

    /// Move the pin of `id` to `commit` (the caller holds `installing`).
    async fn apply(
        &self,
        id: String,
        commit: String,
        consent_sha256: Option<String>,
    ) -> Result<ModInfo, ErrorObject> {
        let p = self.prepare(&id, Some(commit)).await?;
        let (Some(m), Some(hash)) = (p.target.checked.manifest.as_ref(), p.hash.clone()) else {
            return Err(invalid_manifest(&p.target.checked));
        };
        let agreed = consent_sha256.as_deref() == Some(hash.as_str());
        if (p.needs_consent || consent_sha256.is_some()) && !agreed {
            return Err(error(
                codes::MOD_CONSENT_MISMATCH,
                format!(
                    "What the mod runs or asks for at {} is not what you agreed to; review it again",
                    short(&p.target.commit)
                ),
            ));
        }
        git::export(&self.store, &id, &p.target.resolved).await?;
        let target = &p.target;
        let (info, old) = {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            let mut next = Self::current_lock(&inner);
            let entry = next.get_mut(&id).ok_or_else(|| unknown(&id))?;
            let previous_hash = p
                .current_hash
                .clone()
                .or_else(|| entry.grant.as_ref().map(|g| g.consent_sha256.clone()))
                .unwrap_or_default();
            let LockSource::Git(pin) = &mut entry.source else {
                return Err(error(
                    codes::MOD_INVALID,
                    "The mod's source changed; try again",
                ));
            };
            if pin.commit != p.pin.commit {
                return Err(error(
                    codes::MOD_INVALID,
                    "The mod's pin changed while the update was prepared; try again",
                ));
            }
            let old = pin.clone();
            pin.commit.clone_from(&target.commit);
            pin.committed_at.clone_from(&target.committed_at);
            pin.track.clone_from(&target.track);
            if pin.repository_id.is_none() {
                pin.repository_id = p.record_id;
            }
            entry.previous = Some(Previous::of(&old, previous_hash));
            if agreed {
                entry.grant = Some(grant_for(m, hash));
            }
            let entry = entry.clone();
            self.save(&mut inner, next)?;
            inner
                .loaded
                .insert(id.clone(), Loaded::read(&self.data, &entry));
            // The new manifest may declare other settings (#944).
            self.sync_settings(&inner);
            // The new folder runs, even when what it may do is the same.
            if inner.started.remove(&id).is_some() {
                self.runtime.stop(&id).await;
            }
            self.start_if_allowed(&mut inner, &id);
            self.after_update(&id, &old, target);
            (self.info_or_unknown(&inner, &id), old)
        };
        let store = Arc::clone(&self.store);
        let (mod_id, keep) = (id.clone(), [target.commit.clone(), old.commit.clone()]);
        match tokio::task::spawn_blocking(move || {
            store.prune_mod(&mod_id, &[keep[0].as_str(), keep[1].as_str()])
        })
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                tracing::warn!(target: "mod", id = %id, error = %e, "can't delete an old pinned folder");
            }
            Err(e) => {
                tracing::warn!(target: "mod", id = %id, error = %e, "can't delete an old pinned folder");
            }
        }
        self.changes.notify();
        tracing::info!(target: "mod", id = %id, from = %old.commit, to = %target.commit, rollback = p.rollback, "mod pin moved");
        info
    }

    /// The upstream finding after the pin moved from `old` to `target`:
    /// when it offered that very commit, the mod is up to date with it;
    /// otherwise it is about a pin the mod no longer has, and is dropped.
    fn after_update(&self, id: &str, old: &GitPin, target: &Target) {
        let mut cache = self.upstream.lock().unwrap_or_else(|e| e.into_inner());
        let reached = cache
            .get(id)
            .filter(|f| f.pin == old.commit && f.head.as_deref() == Some(target.commit.as_str()))
            .map(|f| f.checked_at.clone());
        match reached {
            Some(checked_at) => {
                cache.insert(
                    id.to_owned(),
                    ModUpstream {
                        track: target.track.clone(),
                        head: Some(target.commit.clone()),
                        head_date: Some(target.committed_at.clone()),
                        behind: Some(0),
                        latest_tag: None,
                        warning: None,
                        checked_at,
                        compare_url: None,
                        range: None,
                        problem: None,
                        pin: target.commit.clone(),
                    },
                );
            }
            None => {
                cache.remove(id);
            }
        }
    }
}

#[cfg(test)]
mod tests;
