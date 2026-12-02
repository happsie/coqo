// SPDX-License-Identifier: Apache-2.0

//! How providers register, and how the session manager finds them.
//!
//! A provider contributes two things under the same id:
//!
//! - its metadata to [`points::AgentProviders`] (`agent_providers`), for the
//!   provider picker;
//! - its runtime, an `Arc<dyn AgentProvider>`, to [`AgentProviderImpls`].
//!
//! [`register_provider`] does both, and adds the provider's
//! `agents.<id>.auto_compact_at` setting (#602). Each provider is a separate
//! contribution, not a service: the service registry keeps one active
//! provider per service id, and Coqo runs several agent providers at once.
//!
//! The session manager reads providers through [`ProviderRegistry`], which
//! the kernel's [`ContributionRegistry`] (what `coqod` registers providers
//! in, #147) and [`StaticProviders`] implement.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind, Setting};
use coqo_kernel::{ContributionPoint, ContributionRegistry, KernelError, Registrar, points};
use coqo_protocol::methods::agents::{self as agm, ProviderInfo, ProviderKind};

use crate::provider::AgentProvider;

/// Runtimes of in-process agent providers, keyed by provider id (the same id
/// as their [`AgentProviderInfo`] in `agent_providers`):
/// `agent_provider_impls` takes `Arc<dyn AgentProvider>`.
#[derive(Debug, Clone, Copy, Default)]
pub struct AgentProviderImpls;

impl ContributionPoint for AgentProviderImpls {
    const ID: &'static str = "agent_provider_impls";
    type Value = Arc<dyn AgentProvider>;
}

/// Registers an in-process provider: its metadata in `agent_providers` and
/// its runtime in [`AgentProviderImpls`] (declared here if it is not yet).
pub fn register_provider(
    cx: &Registrar,
    info: AgentProviderInfo,
    provider: Arc<dyn AgentProvider>,
) -> Result<(), KernelError> {
    cx.declare::<AgentProviderImpls>()?;
    let id = info.id.clone();
    cx.contribute_as::<AgentProviderImpls>(id.clone(), provider)?;
    let setting = auto_compact_setting(&info);
    if let Err(e) = cx.contribute::<points::AgentProviders>(info) {
        let _ = cx.withdraw::<AgentProviderImpls>(&id);
        return Err(e);
    }
    // The meter works without it (the full window), so the provider stays.
    match setting {
        Ok(setting) => {
            if let Err(error) = cx.contribute::<points::Settings>(setting) {
                tracing::warn!(provider = %id, %error, "no auto-compact setting");
            }
        }
        Err(error) => tracing::warn!(provider = %id, %error, "no auto-compact setting"),
    }
    Ok(())
}

/// The provider's "Auto-compact at" setting (#602), keyed by its id
/// ([`agm::auto_compact_setting`]): where the agent compacts its context,
/// which the chat's context meter measures against. ACP reports only the
/// window, so the user says it; empty is the full window.
fn auto_compact_setting(info: &AgentProviderInfo) -> Result<Setting, KernelError> {
    let key = agm::auto_compact_setting(info.id.as_str()).parse()?;
    Ok(
        Setting::string(key, format!("{}: auto-compact at", info.name), "")
            .with_description(format!(
                "Where {} compacts its context, as a percent of the context window (80%) \
             or in tokens (160000, 160k). The chat's context meter measures to it. \
             Empty: the full window the agent reports.",
                info.name
            ))
            .user_only(),
    )
}

/// Where the session manager finds providers.
pub trait ProviderRegistry: Send + Sync + 'static {
    /// Every known provider. Those without a runtime are listed as not
    /// available.
    fn providers(&self) -> Vec<ProviderInfo>;

    /// The runtime of provider `id`, if it is available.
    fn provider(&self, id: &str) -> Option<Arc<dyn AgentProvider>>;
}

fn kind(kind: AgentProviderKind) -> ProviderKind {
    match kind {
        AgentProviderKind::Acp => ProviderKind::Acp,
        AgentProviderKind::Terminal => ProviderKind::Terminal,
        AgentProviderKind::Native => ProviderKind::Native,
    }
}

/// [`ProviderInfo`] for `info`, with `provider` its runtime if available.
pub fn provider_info(
    info: &AgentProviderInfo,
    provider: Option<&Arc<dyn AgentProvider>>,
) -> ProviderInfo {
    let status = provider.and_then(|p| p.status());
    ProviderInfo {
        id: info.id.as_str().to_owned(),
        name: info.name.clone(),
        kind: kind(info.kind),
        description: info.description.clone(),
        available: provider.is_some() && status.as_ref().is_none_or(|s| s.ready),
        capabilities: provider.map(|p| p.capabilities()),
        status,
        roles: provider.map(|p| p.roles()).unwrap_or_default(),
    }
}

type Entry = (AgentProviderInfo, Arc<dyn AgentProvider>);

/// A fixed set of providers, for tests and for wiring providers by hand.
#[derive(Default)]
pub struct StaticProviders {
    providers: RwLock<BTreeMap<String, Entry>>,
}

impl fmt::Debug for StaticProviders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let providers = self
            .providers
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        f.debug_list().entries(providers.keys()).finish()
    }
}

impl StaticProviders {
    /// No providers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) a provider.
    pub fn add(&self, info: AgentProviderInfo, provider: Arc<dyn AgentProvider>) {
        let mut providers = self
            .providers
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        providers.insert(info.id.as_str().to_owned(), (info, provider));
    }

    /// Builder-style [`add`](Self::add).
    pub fn with(self, info: AgentProviderInfo, provider: Arc<dyn AgentProvider>) -> Self {
        self.add(info, provider);
        self
    }
}

impl ProviderRegistry for StaticProviders {
    fn providers(&self) -> Vec<ProviderInfo> {
        let providers = self
            .providers
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        providers
            .values()
            .map(|(info, p)| provider_info(info, Some(p)))
            .collect()
    }

    fn provider(&self, id: &str) -> Option<Arc<dyn AgentProvider>> {
        let providers = self
            .providers
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        providers.get(id).map(|(_, p)| Arc::clone(p))
    }
}

/// The providers registered with [`register_provider`]: metadata in
/// `agent_providers`, runtimes in [`AgentProviderImpls`]. Read on every
/// lookup.
impl ProviderRegistry for ContributionRegistry {
    fn providers(&self) -> Vec<ProviderInfo> {
        self.contributions_of::<points::AgentProviders>()
            .unwrap_or_default()
            .iter()
            .map(|c| provider_info(&c.value, self.provider(c.id.as_str()).as_ref()))
            .collect()
    }

    fn provider(&self, id: &str) -> Option<Arc<dyn AgentProvider>> {
        let id = id.parse().ok()?;
        let c = self.get_of::<AgentProviderImpls>(&id).ok()??;
        Some(Arc::clone(&*c.value))
    }
}

#[cfg(test)]
mod tests {
    use coqo_kernel::Registries;
    use coqo_kernel::contrib::SettingType;

    use super::*;
    use crate::testing::ScriptedProvider;

    #[test]
    fn every_provider_gets_an_auto_compact_setting_keyed_by_its_id() {
        let registries = Registries::new();
        for (id, name) in [("claude-acp", "Claude Code"), ("other", "Other agent")] {
            let info = AgentProviderInfo {
                id: id.parse().unwrap(),
                name: name.into(),
                kind: AgentProviderKind::Acp,
                description: None,
            };
            let cx = registries.registrar(format!("p-{id}").parse().unwrap());
            register_provider(&cx, info, Arc::new(ScriptedProvider::new())).unwrap();
        }
        let settings = registries
            .contributions
            .contributions_of::<points::Settings>()
            .unwrap();
        let mut keys: Vec<_> = settings.iter().map(|c| c.value.key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "agents.claude-acp.auto_compact_at",
                "agents.other.auto_compact_at"
            ]
        );
        let setting = settings
            .iter()
            .map(|c| &c.value)
            .find(|s| s.key.as_str().contains("claude"))
            .unwrap();
        assert_eq!(setting.ty, SettingType::String);
        assert_eq!(setting.default_value(), serde_json::json!(""));
        assert_eq!(setting.title_or_key(), "Claude Code: auto-compact at");
    }
}
