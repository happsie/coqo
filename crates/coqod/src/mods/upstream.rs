// SPDX-License-Identifier: Apache-2.0

//! The upstream check (#932, ADR 0055 "The upstream check"): how far each
//! git mod's repository has moved on from its pin, and where to review it.
//!
//! The daemon checks 60 s after it starts and then every 24 h, while
//! `mods.check_for_updates` is on, and on `mods/checkUpdates`. A check
//! fetches into the bare clone and counts ([`Store::check_upstream`]); it
//! never changes the lock, the store's folders or a running mod. The
//! findings are kept in memory, per mod and per pin, and show in
//! `ModInfo.upstream`. A failure (offline, sign-in) is a `problem` line on
//! the finding, never a state of the mod.
//!
//! Each timed round also deletes bare clones no mod uses that were last
//! touched over a day ago: what `mods/inspect` left behind.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use coqo_githost::ProviderKind;
use coqo_githost::remote::RemoteKey;
use coqo_mods::lock::{GitPin, LockSource};
use coqo_mods::store::Upstream;
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::mods::{CheckUpdatesParams, ModUpstream, ModsList};
use futures_util::future::BoxFuture;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{Mods, joined_error, unknown};

/// The first timed check, this long after the daemon starts.
pub const FIRST_CHECK_AFTER: Duration = Duration::from_secs(60);
/// Then one this often.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// An unused bare clone is deleted once it was last touched this long ago.
pub const CLONE_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// A code host the user signed in to: its name, the kind of provider and
/// its web URL.
pub type LinkHost = (String, ProviderKind, String);

/// What the timed checks read.
#[derive(Clone)]
pub struct UpstreamConfig {
    /// `mods.check_for_updates`, read before every timed round.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The code hosts the user added, for the compare links of hosts that
    /// aren't known by name.
    pub hosts: Arc<dyn Fn() -> BoxFuture<'static, Vec<LinkHost>> + Send + Sync>,
    /// The first check after the start, and the one after each.
    pub first: Duration,
    /// The wait between rounds.
    pub every: Duration,
}

impl std::fmt::Debug for UpstreamConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpstreamConfig")
            .field("first", &self.first)
            .field("every", &self.every)
            .finish_non_exhaustive()
    }
}

impl UpstreamConfig {
    /// The production schedule over `enabled` and `hosts`.
    pub fn new(
        enabled: impl Fn() -> bool + Send + Sync + 'static,
        hosts: impl Fn() -> BoxFuture<'static, Vec<LinkHost>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            enabled: Arc::new(enabled),
            hosts: Arc::new(hosts),
            first: FIRST_CHECK_AFTER,
            every: CHECK_EVERY,
        }
    }
}

/// What the last timed round did (observable, so tests wait on it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Round {
    /// Rounds so far, skipped ones included.
    pub number: u64,
    /// Whether the last one checked (false: the setting was off).
    pub checked: bool,
}

/// The pin of a git mod, with its id.
fn git_pins(mods: &[coqo_mods::LockedMod]) -> Vec<(String, GitPin)> {
    mods.iter()
        .filter_map(|m| match &m.source {
            LockSource::Git(pin) => Some((m.id.clone(), pin.clone())),
            LockSource::Local(_) => None,
        })
        .collect()
}

/// `a1b2c3d..9f8e7d6`.
fn range(from: &str, to: &str) -> String {
    format!("{}..{}", &from[..from.len().min(7)], &to[..to.len().min(7)])
}

/// The host's compare page from `from` to `head` of the repository at
/// `url`, when its kind is known (by name, or from the code hosts the user
/// added), and the range; nothing when they are the same commit.
pub(super) fn links(
    url: &str,
    from: &str,
    head: &str,
    hosts: &[LinkHost],
) -> (Option<String>, Option<String>) {
    if head == from {
        return (None, None);
    }
    let compare_url = RemoteKey::parse(url).and_then(|key| {
        let (kind, web) = coqo_githost::known_host(&key.host).or_else(|| {
            hosts
                .iter()
                .find(|(h, _, _)| h.eq_ignore_ascii_case(&key.host))
                .map(|(_, kind, web)| (*kind, web.clone()))
        })?;
        coqo_githost::compare_url(kind, &web, &key.path, from, head)
    });
    (compare_url, Some(range(from, head)))
}

/// The finding as the protocol has it, with the host's links.
fn finding(pin: &GitPin, up: Upstream, hosts: &[LinkHost]) -> ModUpstream {
    let (compare_url, range) = up
        .head
        .as_deref()
        .map(|head| links(&pin.url, &pin.commit, head, hosts))
        .unwrap_or_default();
    ModUpstream {
        track: up.track,
        head: up.head,
        head_date: up.head_date,
        behind: up.behind,
        latest_tag: up.latest_tag,
        warning: up.warning,
        checked_at: coqo_mods::rfc3339(SystemTime::now()),
        compare_url,
        range,
        problem: up.problem,
        pin: pin.commit.clone(),
    }
}

impl Mods {
    /// `mods/checkUpdates`: check one git mod, or every one, now. A local
    /// mod has no upstream and is skipped.
    pub async fn check_updates(
        &self,
        CheckUpdatesParams { id }: CheckUpdatesParams,
    ) -> Result<ModsList, ErrorObject> {
        let pins = {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            let lock = Self::current_lock(&inner);
            if let Some(id) = &id
                && lock.get(id).is_none()
            {
                return Err(unknown(id));
            }
            let mut pins = git_pins(&lock.mods);
            if let Some(id) = &id {
                pins.retain(|(i, _)| i == id);
            }
            // Findings of mods that are gone are forgotten.
            self.upstream
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|k, _| lock.get(k).is_some());
            pins
        };
        let hosts = self.link_hosts().await;
        for (id, pin) in pins {
            let store = Arc::clone(&self.store);
            let checked = pin.clone();
            let up = tokio::task::spawn_blocking(move || store.check_upstream(&checked))
                .await
                .map_err(joined_error)?;
            let mut found = finding(&pin, up, &hosts);
            let mut cache = self.upstream.lock().unwrap_or_else(|e| e.into_inner());
            if found.problem.is_some()
                && let Some(before) = cache.get(&id).filter(|b| b.pin == pin.commit)
            {
                // The last answer still stands, with why this one failed.
                found = ModUpstream {
                    problem: found.problem,
                    checked_at: found.checked_at,
                    ..before.clone()
                };
            }
            cache.insert(id, found);
            drop(cache);
            self.changes.notify();
        }
        Ok(self.list().await)
    }

    /// The code hosts the user added, for compare links.
    pub(super) async fn link_hosts(&self) -> Vec<LinkHost> {
        match self.upstream_config.get() {
            Some(config) => (config.hosts)().await,
            None => Vec::new(),
        }
    }

    /// The findings for `id`, when they are about its current pin.
    pub(super) fn upstream_of(&self, id: &str, pin: &str) -> Option<ModUpstream> {
        self.upstream
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .filter(|u| u.pin == pin)
            .cloned()
    }

    /// Follow the rounds the timer completes.
    pub fn upstream_rounds(&self) -> watch::Receiver<Round> {
        self.rounds.subscribe()
    }

    /// Start the timed checks: the first after `config.first`, then one
    /// every `config.every`, each skipped while the setting is off, until
    /// `shutdown`.
    pub fn start_upstream_checks(
        self: &Arc<Self>,
        config: UpstreamConfig,
        shutdown: CancellationToken,
    ) {
        if self.upstream_config.set(config.clone()).is_err() {
            return;
        }
        let mods = Arc::clone(self);
        tokio::spawn(async move {
            let mut wait = config.first;
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    () = tokio::time::sleep(wait) => {}
                }
                wait = config.every;
                let checked = (config.enabled)();
                if checked {
                    if let Err(e) = mods.check_updates(CheckUpdatesParams::default()).await {
                        tracing::info!(target: "mod", error = %e.message, "the upstream check didn't run");
                    }
                    mods.prune_unused_clones().await;
                }
                mods.rounds.send_modify(|r| {
                    *r = Round {
                        number: r.number + 1,
                        checked,
                    };
                });
            }
        });
    }

    /// Delete the bare clones no mod uses that were last touched over a
    /// day ago.
    async fn prune_unused_clones(&self) {
        let used: Vec<String> = {
            let inner = self.inner.lock().await;
            let Ok(lock) = &inner.lock else {
                return;
            };
            git_pins(&lock.mods)
                .into_iter()
                .map(|(_, p)| p.url)
                .collect()
        };
        // An install holds this while it fetches, so a clone it just made
        // isn't pruned before its lock entry is written.
        let _installing = self.installing.lock().await;
        let store = Arc::clone(&self.store);
        match tokio::task::spawn_blocking(move || store.prune_clones(&used, CLONE_MAX_AGE)).await {
            Ok(0) | Err(_) => {}
            Ok(n) => tracing::info!(target: "mod", deleted = n, "unused repository clones deleted"),
        }
    }
}

/// Whether `mods.check_for_updates` is on (it is by default).
pub fn check_for_updates_on(settings: &crate::settings::SettingsService) -> bool {
    settings
        .set_value(None, crate::settings::workbench::MODS_CHECK_FOR_UPDATES)
        .as_ref()
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// The code hosts the user added, as compare links need them.
pub fn link_hosts(hosts: coqo_host_auth::CodeHosts) -> BoxFuture<'static, Vec<LinkHost>> {
    use coqo_host_auth::TokenSource as _;
    Box::pin(async move {
        hosts
            .hosts()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|h| Some((h.host, ProviderKind::parse(&h.provider)?, h.web_url)))
            .collect()
    })
}

#[cfg(test)]
mod tests;
