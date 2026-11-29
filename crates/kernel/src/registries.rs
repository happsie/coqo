// SPDX-License-Identifier: Apache-2.0

//! [`Registries`]: the kernel's service and contribution registries, and
//! [`Registrar`], the handle a built-in feature registers through.
//!
//! The daemon creates one [`Registries`] at startup and calls each built-in
//! feature's `register` function with it (`coqo_git::register`,
//! `coqo_search::register`, ...). A feature takes a [`Registrar`] for its
//! own provider id and provides services and contributes to points through
//! it. Nothing is activated or deactivated later: what is registered at
//! startup stays for the daemon's lifetime.

use std::sync::Arc;

use crate::contrib::{Keyed, Setting, SettingsSection};
use crate::contribution::ContributionRegistry;
use crate::error::KernelError;
use crate::id::{ContributionId, ProviderId};
use crate::points::{self, ContributionPoint};
use crate::service::ServiceRegistry;
use crate::typed_service::Service;

/// The kernel's registries. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Registries {
    /// Services by id and version.
    pub services: Arc<ServiceRegistry>,
    /// Contributions by contribution point.
    pub contributions: Arc<ContributionRegistry>,
}

impl Default for Registries {
    fn default() -> Self {
        Self::new()
    }
}

impl Registries {
    /// Empty registries, with the kernel's contribution points
    /// ([`points::ALL`]) declared. A crate that owns a further point
    /// declares it before contributing to it.
    pub fn new() -> Self {
        let contributions = ContributionRegistry::new();
        contributions
            .declare_kernel_points()
            .expect("the kernel's points are declared with their own types");
        Self {
            services: Arc::new(ServiceRegistry::new()),
            contributions: Arc::new(contributions),
        }
    }

    /// A [`Registrar`] that registers as `provider`.
    pub fn registrar(&self, provider: ProviderId) -> Registrar {
        Registrar {
            provider,
            registries: self.clone(),
        }
    }
}

/// What a built-in feature registers through: provide and consume typed
/// [`Service`]s and contribute to typed [`points`], as `provider`. Cheap to
/// clone.
#[derive(Clone, Debug)]
pub struct Registrar {
    provider: ProviderId,
    registries: Registries,
}

impl Registrar {
    /// Who registers.
    pub fn provider(&self) -> &ProviderId {
        &self.provider
    }

    /// Provides `value` as service `S` at [`S::VERSION`](Service::VERSION).
    /// Providing it again replaces the earlier value.
    pub fn provide<S>(&self, value: Arc<S>)
    where
        S: Service + ?Sized,
    {
        self.registries
            .services
            .provide(self.provider.clone(), S::service_ref(), value);
    }

    /// Stops providing service `S` (every major version).
    pub fn withdraw_service<S>(&self)
    where
        S: Service + ?Sized,
    {
        self.registries
            .services
            .withdraw(&self.provider, &S::service_ref().id);
    }

    /// The active provider of service `S`, at [`S::VERSION`](Service::VERSION)
    /// or a later minor version.
    pub fn consume<S>(&self) -> Result<Arc<S>, KernelError>
    where
        S: Service + ?Sized,
    {
        Ok(self.registries.services.consume::<S>(&S::service_ref())?)
    }

    /// Declares point `P`, which the caller's crate owns, before
    /// contributing to it. Declaring it again is a no-op.
    pub fn declare<P>(&self) -> Result<(), KernelError>
    where
        P: ContributionPoint,
    {
        Ok(self.registries.contributions.declare::<P>()?)
    }

    /// Contributes `value` to point `P` under its own id. Contributing the
    /// same id again replaces the value.
    pub fn contribute<P>(&self, value: P::Value) -> Result<(), KernelError>
    where
        P: ContributionPoint,
        P::Value: Keyed,
    {
        let id = value.key().clone();
        self.contribute_as::<P>(id, value)
    }

    /// Contributes `value` to point `P` under `id`, for values without an id
    /// of their own (runtime handles such as agent providers).
    pub fn contribute_as<P>(&self, id: ContributionId, value: P::Value) -> Result<(), KernelError>
    where
        P: ContributionPoint,
    {
        Ok(self
            .registries
            .contributions
            .contribute(&P::id(), self.provider.clone(), id, value)?)
    }

    /// Removes this provider's contribution `id` from point `P`. Returns
    /// whether there was one.
    pub fn withdraw<P>(&self, id: &ContributionId) -> bool
    where
        P: ContributionPoint,
    {
        self.registries
            .contributions
            .withdraw(&P::id(), &self.provider, id)
    }

    /// Registers a settings page `section` with its `fields` (points
    /// `settings_sections` and `settings`). Each field's key must start with
    /// the section's id and a dot (`files.auto_reveal` in `files`), and its
    /// default must be valid for its type. The settings service validates
    /// the user's `settings.toml` against them and the settings page shows
    /// them, a switch, a choice or a text field by type.
    ///
    /// Registering the section again replaces it; registering a field
    /// again replaces that field.
    pub fn register_settings(
        &self,
        section: SettingsSection,
        fields: impl IntoIterator<Item = Setting>,
    ) -> Result<(), KernelError> {
        let fields: Vec<Setting> = fields.into_iter().collect();
        for field in &fields {
            if !section.holds(field.key.as_str()) {
                return Err(KernelError::Failed(format!(
                    "setting `{}` is not in section `{}`: its key must start with `{}.`",
                    field.key, section.id, section.id
                )));
            }
            if let Some(default) = &field.default
                && let Err(e) = field.check_value(default)
            {
                return Err(KernelError::Failed(format!(
                    "setting `{}`: default `{default}`: {e}",
                    field.key
                )));
            }
        }
        self.contribute::<points::SettingsSections>(section)?;
        fields
            .into_iter()
            .try_for_each(|field| self.contribute::<points::Settings>(field))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::Registries;
    use crate::contrib::{Setting, SettingScope, SettingType, SettingsSection};
    use crate::points;

    fn id(s: &str) -> crate::ContributionId {
        s.parse().unwrap()
    }

    #[test]
    fn register_settings_adds_the_section_and_its_fields() {
        let registries = Registries::new();
        let cx = registries.registrar("coqo.files".parse().unwrap());
        cx.register_settings(
            SettingsSection::new(id("files"), "Files").with_order(20),
            [
                Setting::boolean(id("files.auto_reveal"), "Reveal", false),
                Setting::enumeration(id("files.sort"), "Sort", ["name", "kind"], "name"),
            ],
        )
        .unwrap();
        let contributions = &registries.contributions;
        assert_eq!(
            contributions
                .contributions_of::<points::SettingsSections>()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            contributions
                .contributions_of::<points::Settings>()
                .unwrap()
                .len(),
            2
        );

        // A field outside the section, or a bad default, is refused.
        let outside = cx.register_settings(
            SettingsSection::new(id("files"), "Files"),
            [Setting::boolean(id("filesystem.x"), "X", false)],
        );
        assert!(outside.unwrap_err().to_string().contains("`files.`"));
        let bad = cx.register_settings(
            SettingsSection::new(id("files"), "Files"),
            [Setting::enumeration(
                id("files.sort"),
                "Sort",
                ["name"],
                "size",
            )],
        );
        assert!(bad.unwrap_err().to_string().contains("not one of"));
    }

    #[test]
    fn values_are_checked_against_the_type() {
        let theme = Setting::enumeration(
            id("appearance.theme"),
            "Theme",
            ["system", "dark", "light"],
            "system",
        )
        .user_only();
        assert_eq!(theme.scope, SettingScope::User);
        assert_eq!(theme.check_value(&json!("dark")), Ok(()));
        assert_eq!(
            theme.check_value(&json!("blue")).unwrap_err(),
            "`blue` is not one of system, dark, light"
        );
        assert_eq!(
            theme.check_value(&json!(1)).unwrap_err(),
            "expected one of system, dark, light"
        );
        let n = Setting::integer(id("a.n"), "N", 1).with_bounds(Some(1.0), Some(8.0));
        assert_eq!(n.check_value(&json!(4)), Ok(()));
        assert!(n.check_value(&json!(4.5)).is_err());
        assert!(n.check_value(&json!(9)).unwrap_err().contains("maximum"));
        let b = Setting::boolean(id("a.b"), "B", true);
        assert_eq!(
            b.check_value(&json!("yes")).unwrap_err(),
            "expected true or false"
        );
        assert_eq!(b.default_value(), json!(true));
        let mut list = Setting::string(id("a.s"), "S", "");
        list.ty = SettingType::StringList;
        list.default = None;
        assert_eq!(list.default_value(), json!([]));
        assert!(list.check_value(&json!(["a", 1])).is_err());
    }
}
