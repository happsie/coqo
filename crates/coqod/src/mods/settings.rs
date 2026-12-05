// SPDX-License-Identifier: Apache-2.0

//! A mod's own settings (#944, ADR 0055 "Mod settings").
//!
//! A mod declares them in its manifest (`[[settings]]`); [`ModSettings`]
//! keeps what each installed mod declares and tells the
//! [`SettingsService`] about it, so the user's `settings.toml` may hold
//! them under `[mods."<id>"]` (user only: a workspace's file can't). Secret
//! settings never go in a file: they are in the OS keychain under
//! `mod-setting.<id>:<key>` ([`secret_key`]), apart from the
//! `mod.<id>:<name>` keys the mod's own `keychain` calls use.
//!
//! The mod gets them all, secrets included, in `initialize` and in
//! `settings/changed` ([`ModSettings::current`]). Nothing else does:
//! `mods/list` says whether a secret is set, never what it is, and neither
//! message is ever logged ([`SettingValues`]'s `Debug` shows keys only).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use coqo_mods::manifest::Setting;
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::mods::{ModSetting, ModSettingType};
use coqo_protocol::modwire::{SettingValues, SettingsChangedParams};
use coqo_secrets::{SecretKey, Secrets};
use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::settings::SettingsService;

/// The keychain key of mod `id`'s secret setting `key`:
/// `mod-setting.<id>:<key>`. Ids have dots, so the key is the keychain's
/// `<namespace>:<name>` form, never joined with a dot.
pub fn secret_key(id: &str, key: &str) -> Result<SecretKey, ErrorObject> {
    SecretKey::from_parts(&format!("mod-setting.{id}"), key)
        .map_err(|e| crate::secrets::error_object(&e))
}

/// What a mod's process is told of its settings when it starts: the host
/// asks for them at each handshake, so a restart sees the latest.
pub trait ModSettingsSource: Send + Sync {
    /// Mod `id`'s settings now, secrets included.
    fn current(&self, id: &str) -> BoxFuture<'static, SettingsChangedParams>;
}

/// The installed mods' own settings: what each declares, where the values
/// are, and which secrets are set.
pub struct ModSettings {
    /// The daemon's settings; `None` for a service without one (unit
    /// tests), where only defaults and secrets apply.
    service: Option<Arc<SettingsService>>,
    secrets: Secrets,
    /// What each installed mod with a manifest that loads declares.
    declared: Mutex<BTreeMap<String, Arc<Vec<Setting>>>>,
    /// Whether each secret setting is in the keychain, as last seen, by
    /// mod id and key.
    secret_set: Mutex<HashMap<(String, String), bool>>,
    /// What each mod's settings were when they were last compared, for
    /// `settings/changed` and `mods/changes`.
    last: Mutex<HashMap<String, SettingsChangedParams>>,
}

impl std::fmt::Debug for ModSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModSettings")
            .field("declared", &self.lock_declared().keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl ModSettings {
    /// Settings kept in `service` and `secrets`.
    pub fn new(service: Option<Arc<SettingsService>>, secrets: Secrets) -> Arc<Self> {
        Arc::new(Self {
            service,
            secrets,
            declared: Mutex::new(BTreeMap::new()),
            secret_set: Mutex::new(HashMap::new()),
            last: Mutex::new(HashMap::new()),
        })
    }

    /// No settings file and an in-memory keychain: for a [`Mods`](super::Mods)
    /// built without the daemon's services.
    pub fn detached() -> Arc<Self> {
        Self::new(None, Secrets::memory())
    }

    /// The daemon's settings service, if there is one.
    pub fn service(&self) -> Option<&Arc<SettingsService>> {
        self.service.as_ref()
    }

    fn lock_declared(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<Vec<Setting>>>> {
        self.declared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_set(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), bool>> {
        self.secret_set.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take `declared` (mod id → its manifest's settings) as what the
    /// installed mods declare, and tell the settings service.
    pub fn declare(&self, declared: BTreeMap<String, Vec<Setting>>) {
        if let Some(service) = &self.service {
            service.set_mod_settings(
                declared
                    .iter()
                    .filter(|(_, s)| !s.is_empty())
                    .map(|(id, s)| (id.clone(), s.clone()))
                    .collect(),
            );
        }
        *self.lock_declared() = declared
            .into_iter()
            .map(|(id, s)| (id, Arc::new(s)))
            .collect();
    }

    /// What mod `id` declares.
    pub fn declared(&self, id: &str) -> Arc<Vec<Setting>> {
        self.lock_declared().get(id).cloned().unwrap_or_default()
    }

    /// The ids of the mods that declare settings.
    pub fn ids(&self) -> Vec<String> {
        self.lock_declared()
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Read from the keychain whether each of mod `id`'s secret settings
    /// is set, for those not known yet.
    pub async fn learn_secrets(&self, id: &str) {
        for s in self.declared(id).iter().filter(|s| s.is_secret()) {
            let known = self
                .lock_set()
                .contains_key(&(id.to_owned(), s.key.clone()));
            if known {
                continue;
            }
            let set = match secret_key(id, &s.key) {
                Ok(key) => self.secrets.contains(&key).await.unwrap_or_else(|e| {
                    tracing::debug!(target: "mod", id = %id, key = %s.key, error = %e, "can't tell whether a secret setting is set");
                    false
                }),
                Err(_) => false,
            };
            self.lock_set().insert((id.to_owned(), s.key.clone()), set);
        }
    }

    /// The keys of mod `id`'s declared secret settings that are in the
    /// keychain: kept from an earlier install whose data was kept.
    pub async fn secrets_in_keychain(&self, id: &str, settings: &[Setting]) -> Vec<String> {
        let mut set = Vec::new();
        for s in settings.iter().filter(|s| s.is_secret()) {
            let Ok(key) = secret_key(id, &s.key) else {
                continue;
            };
            if self.secrets.contains(&key).await.unwrap_or(false) {
                set.push(s.key.clone());
            }
        }
        set
    }

    fn secret_is_set(&self, id: &str, key: &str) -> bool {
        self.lock_set()
            .get(&(id.to_owned(), key.to_owned()))
            .copied()
            .unwrap_or(false)
    }

    /// Mod `id`'s settings as `mods/list` shows them: what each is, whether
    /// it is set, a non-secret one's value, and whether it is missing.
    /// Never a secret's value. Call [`Self::learn_secrets`] first.
    pub fn describe(&self, id: &str, settings: &[Setting]) -> Vec<ModSetting> {
        let values = self
            .service
            .as_ref()
            .map(|s| s.mod_values(id))
            .unwrap_or_default();
        settings
            .iter()
            .map(|s| {
                let value = (!s.is_secret())
                    .then(|| values.get(&s.key).cloned())
                    .flatten();
                let set = if s.is_secret() {
                    self.secret_is_set(id, &s.key)
                } else {
                    value.is_some()
                };
                let mut info = declaration(s);
                info.missing = s.required && !set && s.default.is_none();
                info.set = set;
                info.value = value;
                info
            })
            .collect()
    }

    /// Put `value` into the keychain as mod `id`'s secret setting `key`.
    /// The caller checked that the manifest declares it.
    pub async fn set_secret(
        &self,
        id: &str,
        key: &str,
        value: coqo_protocol::Secret,
    ) -> Result<(), ErrorObject> {
        let secret = secret_key(id, key)?;
        self.secrets
            .set(&secret, value)
            .await
            .map_err(|e| crate::secrets::error_object(&e))?;
        self.lock_set()
            .insert((id.to_owned(), key.to_owned()), true);
        tracing::info!(target: "mod", id = %id, key = %key, "secret setting stored in the keychain");
        Ok(())
    }

    /// Remove mod `id`'s secret setting `key` from the keychain.
    pub async fn clear_secret(&self, id: &str, key: &str) -> Result<(), ErrorObject> {
        let secret = secret_key(id, key)?;
        self.secrets
            .delete(&secret)
            .await
            .map_err(|e| crate::secrets::error_object(&e))?;
        self.lock_set()
            .insert((id.to_owned(), key.to_owned()), false);
        tracing::info!(target: "mod", id = %id, key = %key, "secret setting removed from the keychain");
        Ok(())
    }

    /// Forget removed mod `id`: unless its data is kept, delete its
    /// `[mods."<id>"]` table, the keychain entries of its secret settings
    /// `secret_keys` and of its own keychain names `own_names`.
    pub async fn forget(
        &self,
        id: &str,
        secret_keys: &[String],
        own_names: &[String],
        keep_data: bool,
    ) {
        self.last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.lock_set().retain(|(mod_id, _), _| mod_id != id);
        if !keep_data {
            self.delete(id, secret_keys, own_names).await;
        }
    }

    /// Whether mod `id` has a settings table in the user's file, or one of
    /// `secret_keys` in the keychain: data a removal left (#1018).
    pub async fn has_data(&self, id: &str, secret_keys: &[String]) -> bool {
        if self.service.as_ref().is_some_and(|s| s.has_mod_values(id)) {
            return true;
        }
        for key in secret_keys {
            if let Ok(secret) = secret_key(id, key)
                && self.secrets.contains(&secret).await.unwrap_or(false)
            {
                return true;
            }
        }
        false
    }

    /// Delete mod `id`'s `[mods."<id>"]` table, the keychain entries of its
    /// secret settings `secret_keys` and of its own names `own_names`.
    pub async fn delete(&self, id: &str, secret_keys: &[String], own_names: &[String]) {
        self.lock_set().retain(|(mod_id, _), _| mod_id != id);
        if let Some(service) = &self.service
            && service.has_mod_values(id)
            && let Err(e) = service.remove_mod_values(id)
        {
            tracing::warn!(target: "mod", id = %id, error = %e.message, "can't delete a mod's settings");
        }
        let settings = secret_keys.iter().map(|k| (secret_key(id, k), k));
        let own = own_names.iter().map(|n| (super::api::secret_key(id, n), n));
        for (key, name) in settings.chain(own) {
            let Ok(key) = key else { continue };
            if let Err(e) = self.secrets.delete(&key).await {
                tracing::warn!(target: "mod", id = %id, name = %name, error = %e, "can't delete a mod's keychain entry");
            }
        }
    }

    /// Mod `id`'s settings now, and whether they differ from when this was
    /// last asked (or never asked).
    pub async fn changed(&self, id: &str) -> Option<SettingsChangedParams> {
        let now = self.values(id).await;
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let was = last.insert(id.to_owned(), now.clone());
        (was.as_ref() != Some(&now)).then_some(now)
    }

    /// Mod `id`'s settings, secrets included: the user's values, else the
    /// defaults; and the required ones that have neither.
    async fn values(&self, id: &str) -> SettingsChangedParams {
        let declared = self.declared(id);
        let values = self
            .service
            .as_ref()
            .map(|s| s.mod_values(id))
            .unwrap_or_default();
        let mut settings = serde_json::Map::new();
        let mut missing = Vec::new();
        for s in declared.iter() {
            let value = if s.is_secret() {
                let read = match secret_key(id, &s.key) {
                    Ok(key) => self.secrets.get(&key).await,
                    Err(_) => Ok(None),
                };
                match read {
                    Ok(secret) => {
                        self.lock_set()
                            .insert((id.to_owned(), s.key.clone()), secret.is_some());
                        secret.map(|v| Value::String(v.expose().to_owned()))
                    }
                    Err(e) => {
                        tracing::warn!(target: "mod", id = %id, key = %s.key, error = %e, "can't read a secret setting from the keychain");
                        None
                    }
                }
            } else {
                values.get(&s.key).cloned().or_else(|| s.default.clone())
            };
            match value {
                Some(value) => {
                    settings.insert(s.key.clone(), value);
                }
                None if s.required => missing.push(s.key.clone()),
                None => {}
            }
        }
        SettingsChangedParams {
            settings: SettingValues(settings),
            missing,
        }
    }
}

impl ModSettingsSource for Arc<ModSettings> {
    fn current(&self, id: &str) -> BoxFuture<'static, SettingsChangedParams> {
        let this = Arc::clone(self);
        let id = id.to_owned();
        Box::pin(async move { this.values(&id).await })
    }
}

/// A setting as the manifest declares it, for `mods/list` and the consent
/// dialog: no state.
pub fn declaration(s: &Setting) -> ModSetting {
    use coqo_mods::manifest::SettingType as T;
    ModSetting {
        key: s.key.clone(),
        title: s.title.clone(),
        description: s.description.clone(),
        kind: match s.ty {
            T::String => ModSettingType::String,
            T::Secret => ModSettingType::Secret,
            T::Boolean => ModSettingType::Boolean,
            T::Number => ModSettingType::Number,
            T::Select => ModSettingType::Select,
        },
        default: s.default.clone(),
        options: s.options.clone(),
        placeholder: s.placeholder.clone(),
        required: s.required,
        pattern: s.pattern.as_ref().map(|p| p.as_str().to_owned()),
        https: s.https,
        min: s.min,
        max: s.max,
        integer: s.integer,
        set: false,
        value: None,
        missing: false,
    }
}
