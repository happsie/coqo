// SPDX-License-Identifier: Apache-2.0

//! [`KeyringStore`]: the OS keychain through keyring-rs (ADR 0037).
//!
//! - macOS: Keychain Services (the user's login keychain), a generic
//!   password item with service [`SERVICE`](crate::SERVICE) and the key as
//!   its account.
//! - Linux and the BSDs: the Secret Service over D-Bus (the user's default
//!   collection), an item with attributes `service` and `username` (the
//!   key), labelled `Coqo: <key>` for the keyring app. Values cross D-Bus
//!   encrypted (a Diffie-Hellman session), never in the clear.
//!
//! The platform store is opened on first use, not when the daemon starts,
//! and opened again after a failure, so a keyring started later works
//! without restarting the daemon.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use keyring_core::{CredentialStore, Entry, Error};

use crate::{Secret, SecretError, SecretKey, SecretStore};

/// The OS keychain. See the [module docs](self).
pub struct KeyringStore {
    service: String,
    pub(crate) store: Mutex<Option<Arc<CredentialStore>>>,
}

impl fmt::Debug for KeyringStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringStore")
            .field("backend", &BACKEND)
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

#[cfg(target_os = "macos")]
const BACKEND: &str = "macOS Keychain";
#[cfg(all(unix, not(target_os = "macos")))]
const BACKEND: &str = "Secret Service";
#[cfg(not(unix))]
const BACKEND: &str = "none";

#[cfg(target_os = "macos")]
fn open_platform_store() -> Result<Arc<CredentialStore>, SecretError> {
    apple_native_keyring_store::keychain::Store::new()
        .map(|store| store as Arc<CredentialStore>)
        .map_err(|e| {
            SecretError::Unavailable(format!(
                "The macOS Keychain is not available ({}). Coqo keeps secrets only in the keychain, never in a file.",
                platform_reason(&e)
            ))
        })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_platform_store() -> Result<Arc<CredentialStore>, SecretError> {
    zbus_secret_service_keyring_store::Store::new()
        .map(|store| store as Arc<CredentialStore>)
        .map_err(|e| {
            SecretError::Unavailable(format!(
                "No Secret Service is available ({}). Install and start GNOME Keyring, KWallet or \
                 KeePassXC with its Secret Service integration, then try again. Coqo keeps secrets \
                 only in the OS keychain, never in a file.",
                platform_reason(&e)
            ))
        })
}

#[cfg(not(unix))]
fn open_platform_store() -> Result<Arc<CredentialStore>, SecretError> {
    Err(SecretError::Unavailable(
        "Coqo has no keychain support on this platform".into(),
    ))
}

/// The platform's own reason, from an error that carries no value. Only
/// the variants that wrap a platform error are formatted; the others could
/// carry a secret's bytes and are described without them.
fn platform_reason(e: &Error) -> String {
    match e {
        Error::PlatformFailure(inner) | Error::NoStorageAccess(inner) => inner.to_string(),
        Error::NoDefaultStore => "no default credential store".into(),
        Error::NotSupportedByStore(what) => format!("not supported: {what}"),
        _ => "the keychain returned an error".into(),
    }
}

impl KeyringStore {
    /// Items under `service` (normally [`SERVICE`](crate::SERVICE); tests
    /// use a unique one).
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            store: Mutex::new(None),
        }
    }

    fn platform(&self) -> Result<Arc<CredentialStore>, SecretError> {
        let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(store) = &*store {
            return Ok(Arc::clone(store));
        }
        let opened = open_platform_store()?;
        *store = Some(Arc::clone(&opened));
        Ok(opened)
    }

    /// Forget the platform store after a failure, so the next call opens
    /// it again (the keyring daemon restarted, say).
    fn reset(&self) {
        *self.store.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn entry(&self, key: &SecretKey) -> Result<Entry, SecretError> {
        let store = self.platform()?;
        let label = format!("Coqo: {key}");
        let mut modifiers = HashMap::new();
        if cfg!(all(unix, not(target_os = "macos"))) {
            modifiers.insert("label", label.as_str());
        }
        Entry::new_in_store_with_modifiers(&store, &self.service, key.as_str(), &modifiers)
            .map_err(|e| self.error(key, e))
    }

    /// Map a keyring error to one that never carries a value.
    fn error(&self, key: &SecretKey, e: Error) -> SecretError {
        match e {
            Error::NoStorageAccess(inner) => SecretError::Locked(format!(
                "The {BACKEND} is locked or refused access to {key} ({inner}). Unlock it and try again."
            )),
            Error::PlatformFailure(inner) => {
                self.reset();
                SecretError::Failed(format!("The {BACKEND} failed for {key}: {inner}"))
            }
            Error::NoDefaultStore => {
                self.reset();
                SecretError::Unavailable(format!("The {BACKEND} is not available"))
            }
            Error::BadEncoding(_) => SecretError::Failed(format!(
                "The value stored for {key} is not UTF-8 text; delete it and set it again"
            )),
            Error::BadDataFormat(..) | Error::BadStoreFormat(_) => SecretError::Failed(format!(
                "The value stored for {key} is malformed; delete it and set it again"
            )),
            Error::TooLong(what, max) => {
                SecretError::Invalid(format!("The {what} for {key} is longer than {max}"))
            }
            Error::Invalid(what, why) => {
                SecretError::Invalid(format!("Invalid {what} for {key}: {why}"))
            }
            Error::Ambiguous(items) => SecretError::Failed(format!(
                "{} items in the {BACKEND} match {key}; remove the extra ones in your keychain app",
                items.len()
            )),
            Error::NotSupportedByStore(what) => {
                SecretError::Failed(format!("The {BACKEND} does not support this: {what}"))
            }
            Error::NoEntry => SecretError::Failed(format!("{key} has no value")),
            _ => SecretError::Failed(format!("The {BACKEND} failed for {key}")),
        }
    }
}

impl SecretStore for KeyringStore {
    fn name(&self) -> &str {
        BACKEND
    }

    fn probe(&self) -> Result<(), SecretError> {
        self.platform().map(|_| ())
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        let entry = self.entry(key)?;
        match entry.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(self.error(key, e)),
        }
    }

    fn contains(&self, key: &SecretKey) -> Result<bool, SecretError> {
        // Finds the item without reading its value.
        let entry = self.entry(key)?;
        match entry.get_credential() {
            Ok(_) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(e) => Err(self.error(key, e)),
        }
    }

    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        let entry = self.entry(key)?;
        entry
            .set_password(value.expose())
            .map_err(|e| self.error(key, e))
    }

    fn delete(&self, key: &SecretKey) -> Result<bool, SecretError> {
        let entry = self.entry(key)?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(e) => Err(self.error(key, e)),
        }
    }
}
