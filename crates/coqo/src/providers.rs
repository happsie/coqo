// SPDX-License-Identifier: Apache-2.0

//! The agent providers' display names ("Claude"), for every view that names
//! an agent: review thread replies, the question popover, the diff header.
//!
//! One [`ProviderNames`] per app fetches `agents/providers` on each
//! connection and retries while the connection is up, so a view made before
//! the daemon connected still gets the names. Until they arrive (or for a
//! provider the daemon doesn't list), [`provider_name`] makes one from the
//! id.

use std::{collections::HashMap, time::Duration};

use coqo_protocol::methods::agents::Providers;
use coqo_ui::gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};

use crate::daemon::{Daemon, DaemonError, DaemonEvent};

/// The first wait before asking again after a failed fetch; it doubles up to
/// [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Provider names by id. See the module docs.
pub struct ProviderNames {
    names: HashMap<String, String>,
    _load: Option<Task<()>>,
    _daemon: Option<Subscription>,
}

impl std::fmt::Debug for ProviderNames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderNames")
            .field("names", &self.names)
            .finish_non_exhaustive()
    }
}

struct GlobalNames(Entity<ProviderNames>);

impl Global for GlobalNames {}

impl ProviderNames {
    /// The app's names, made on first use.
    pub fn get_or_init(cx: &mut App) -> Entity<ProviderNames> {
        if let Some(names) = Self::global(cx) {
            return names;
        }
        let names = cx.new(Self::new);
        cx.set_global(GlobalNames(names.clone()));
        names
    }

    /// The app's names, once made.
    pub fn global(cx: &App) -> Option<Entity<ProviderNames>> {
        cx.try_global::<GlobalNames>().map(|g| g.0.clone())
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let daemon = Daemon::global(cx);
        let mut this = Self {
            names: HashMap::new(),
            _load: None,
            _daemon: daemon.as_ref().map(|daemon| {
                cx.subscribe(daemon, |this, _, event, cx| match event {
                    DaemonEvent::Connected => this.load(cx),
                    DaemonEvent::Disconnected => this._load = None,
                })
            }),
        };
        if daemon.is_some_and(|d| d.read(cx).is_connected()) {
            this.load(cx);
        }
        this
    }

    /// Fetch the names, asking again (with a growing wait) while the
    /// connection is up and the fetch fails.
    fn load(&mut self, cx: &mut Context<Self>) {
        self._load = Some(cx.spawn(async move |this, cx| {
            let mut wait = RETRY_FIRST;
            loop {
                let Ok(Some(request)) = this.update(cx, |_, cx| {
                    Daemon::global(cx)
                        .filter(|d| d.read(cx).is_connected())
                        .map(|d| d.read(cx).request::<Providers>(()))
                }) else {
                    return;
                };
                match request.await {
                    Ok(list) => {
                        this.update(cx, |this, cx| {
                            this.names = list.into_iter().map(|p| (p.id, p.name)).collect();
                            cx.notify();
                        })
                        .ok();
                        return;
                    }
                    Err(DaemonError::NotConnected) => return,
                    Err(e) => eprintln!("coqo: couldn't list the agent providers: {e}"),
                }
                cx.background_executor().timer(wait).await;
                wait = (wait * 2).min(RETRY_MAX);
            }
        }));
    }

    /// The display name of `provider`: see [`provider_name`].
    pub fn name(&self, provider: Option<&str>) -> String {
        provider_name(provider, &self.names)
    }
}

/// The display name of `provider` with the app's names (see
/// [`provider_name`]).
pub fn name_of(provider: Option<&str>, cx: &App) -> String {
    match ProviderNames::global(cx) {
        Some(names) => names.read(cx).name(provider),
        None => provider_name(provider, &HashMap::new()),
    }
}

/// A provider's display name: from `names` (the daemon's), else its id
/// without `-acp` and capitalized ("claude-acp" is "Claude"), else "Agent".
pub fn provider_name(provider: Option<&str>, names: &HashMap<String, String>) -> String {
    let Some(provider) = provider else {
        return "Agent".into();
    };
    if let Some(name) = names.get(provider) {
        return name.clone();
    }
    let base = provider.strip_suffix("-acp").unwrap_or(provider);
    let mut c = base.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => "Agent".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::provider_name;

    /// Every view names an agent the same way, before and after the daemon's
    /// names arrive (the question popover used to show the raw id).
    #[test]
    fn names_come_from_the_daemon_else_from_the_id() {
        let none = HashMap::new();
        assert_eq!(provider_name(Some("claude-acp"), &none), "Claude");
        assert_eq!(provider_name(Some("codex"), &none), "Codex");
        assert_eq!(provider_name(Some(""), &none), "Agent");
        assert_eq!(provider_name(None, &none), "Agent");
        let names = HashMap::from([("claude-acp".to_owned(), "Claude Code".to_owned())]);
        assert_eq!(provider_name(Some("claude-acp"), &names), "Claude Code");
    }
}
