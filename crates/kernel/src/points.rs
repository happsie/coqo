// SPDX-License-Identifier: Apache-2.0

//! Contribution points: typed handles for where contributions go.
//!
//! Each point is a marker type implementing [`ContributionPoint`], which
//! names the point's id and the Rust type its contributions carry. Use them
//! with a [`Registrar`](crate::Registrar):
//!
//! ```
//! # use coqo_kernel::{KernelError, Registries, points, contrib::AlertSource};
//! # fn demo() -> Result<(), KernelError> {
//! let registries = Registries::new();
//! let cx = registries.registrar("coqo.ci".parse()?);
//! cx.contribute::<points::AlertSources>(AlertSource {
//!     id: "ci.checks".parse()?,
//!     name: "CI checks".into(),
//!     description: None,
//! })?;
//! # Ok(()) }
//! # demo().unwrap();
//! ```
//!
//! The set is open: a crate that owns a new point (agent provider runtimes,
//! say) defines its own marker type the same way. A point's value type can
//! be plain data, as here, or a runtime handle such as `Arc<dyn Trait>`.

use crate::contrib::{AgentProviderInfo, AlertSource, Setting, SettingsSection};
use crate::id::ContributionPointId;

/// A typed contribution point.
pub trait ContributionPoint: 'static {
    /// The point's id, such as `settings` or `agent_providers`. Must be a
    /// valid [`ContributionPointId`].
    const ID: &'static str;

    /// What each contribution to the point carries.
    type Value: Send + Sync + 'static;

    /// [`ID`](Self::ID) as a [`ContributionPointId`].
    ///
    /// # Panics
    ///
    /// If `ID` is not a valid contribution point id, which is a bug in the
    /// point's definition.
    fn id() -> ContributionPointId {
        ContributionPointId::new(Self::ID).unwrap_or_else(|e| {
            panic!(
                "ContributionPoint::ID of {}: {e}",
                std::any::type_name::<Self>()
            )
        })
    }
}

macro_rules! points {
    ($($(#[$meta:meta])* $name:ident = $id:literal => $value:ty;)*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl ContributionPoint for $name {
                const ID: &'static str = $id;
                type Value = $value;
            }
        )*

        /// Ids of every kernel contribution point, in declaration order.
        /// [`Registries::new`](crate::Registries::new) declares these.
        pub const ALL: &[&str] = &[$($id),*];
    };
}

points! {
    /// Settings schema: `settings` takes [`Setting`].
    Settings = "settings" => Setting;
    /// Settings page sections: `settings_sections` takes
    /// [`SettingsSection`]. See
    /// [`Registrar::register_settings`](crate::Registrar::register_settings).
    SettingsSections = "settings_sections" => SettingsSection;
    /// Agent providers: `agent_providers` takes [`AgentProviderInfo`].
    AgentProviders = "agent_providers" => AgentProviderInfo;
    /// Alert sources: `alert_sources` takes [`AlertSource`].
    AlertSources = "alert_sources" => AlertSource;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_point_id_is_valid_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for id in ALL {
            ContributionPointId::new(*id).unwrap();
            assert!(seen.insert(*id), "{id} listed twice");
        }
        assert_eq!(Settings::id().as_str(), "settings");
    }
}
