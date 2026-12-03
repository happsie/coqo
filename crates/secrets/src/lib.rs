// SPDX-License-Identifier: Apache-2.0

//! Tokens and keys in the OS keychain (PLAN §9, issue #19, ADR 0037).
//!
//! Secrets live **only** in the OS keychain: Keychain Services on macOS,
//! the Secret Service (GNOME Keyring, KWallet, KeePassXC) over D-Bus on
//! Linux. Never in a file, never in a log. When there is no keychain, every
//! call fails with [`SecretError::Unavailable`]; nothing falls back to a
//! file.
//!
//! - [`Secret`]: the value, whose `Debug` and `Display` print `<redacted>`
//!   and which is zeroed on drop.
//! - [`SecretKey`]: a namespaced key, `<namespace>:<name>`
//!   (`github:github.com`).
//! - [`SecretStore`]: get, set and delete by key, blocking.
//!   [`KeyringStore`] is the OS keychain, [`MemoryStore`] a map for tests.
//! - [`Secrets`]: a cheap handle on a store with async methods (the
//!   blocking calls run on Tokio's blocking pool), what the daemon's
//!   services hold.
//!
//! Errors never carry a value: messages name the key and the keychain's
//! own reason only.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

pub use coqo_protocol::Secret;

mod keyring;

pub use keyring::KeyringStore;

/// The keychain service name Coqo's items are stored under.
pub const SERVICE: &str = "coqo";

/// Longest key accepted, in bytes.
pub const MAX_KEY_LEN: usize = 200;

/// Why a secret could not be read, stored or deleted. Messages never
/// contain a secret's value.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SecretError {
    /// There is no keychain: no Secret Service on Linux, or an unsupported
    /// platform. The message says what to install or start.
    #[error("{0}")]
    Unavailable(String),
    /// The keychain is locked, or the user refused access.
    #[error("{0}")]
    Locked(String),
    /// The key is not `<namespace>:<name>`, or the value is not acceptable
    /// (empty, too long).
    #[error("{0}")]
    Invalid(String),
    /// The keychain failed otherwise.
    #[error("{0}")]
    Failed(String),
}

/// A namespaced key, `<namespace>:<name>`: the namespace is lowercase ASCII
/// letters, digits, `-` and `.`, starting with a letter; the name is
/// printable ASCII without spaces. At most [`MAX_KEY_LEN`] bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SecretKey(String);

impl SecretKey {
    /// Parse and check `key`.
    pub fn new(key: impl Into<String>) -> Result<Self, SecretError> {
        let key = key.into();
        check_key(&key)?;
        Ok(Self(key))
    }

    /// `<namespace>:<name>`, checked like [`Self::new`].
    pub fn from_parts(namespace: &str, name: &str) -> Result<Self, SecretError> {
        Self::new(format!("{namespace}:{name}"))
    }

    /// The whole key.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The part before the first `:`.
    pub fn namespace(&self) -> &str {
        self.0.split_once(':').map_or("", |(ns, _)| ns)
    }

    /// The part after the first `:`.
    pub fn name(&self) -> &str {
        self.0.split_once(':').map_or("", |(_, name)| name)
    }
}

impl fmt::Display for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SecretKey {
    type Err = SecretError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

fn check_key(key: &str) -> Result<(), SecretError> {
    let invalid = |why: &str| {
        Err(SecretError::Invalid(format!(
            "`{}` is not a secret key ({why}); keys are `<namespace>:<name>`, e.g. `github:github.com`",
            key.escape_debug()
        )))
    };
    if key.len() > MAX_KEY_LEN {
        return Err(SecretError::Invalid(format!(
            "a secret key is at most {MAX_KEY_LEN} bytes"
        )));
    }
    let Some((namespace, name)) = key.split_once(':') else {
        return invalid("no `:`");
    };
    let mut chars = namespace.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_lowercase()) {
        return invalid("the namespace must start with a lowercase letter");
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.') {
        return invalid("the namespace may only have lowercase letters, digits, `-` and `.`");
    }
    if name.is_empty() {
        return invalid("the name is empty");
    }
    if !name.chars().all(|c| c.is_ascii_graphic()) {
        return invalid("the name may only have printable ASCII without spaces");
    }
    Ok(())
}

fn check_value(key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
    if value.is_empty() {
        return Err(SecretError::Invalid(format!(
            "the value for {key} is empty; delete the key instead"
        )));
    }
    Ok(())
}

/// Where secrets are kept. Calls block (a keychain may show the user a
/// prompt); [`Secrets`] runs them on Tokio's blocking pool.
pub trait SecretStore: Send + Sync + fmt::Debug {
    /// For people: "macOS Keychain", "Secret Service", "memory".
    fn name(&self) -> &str;

    /// Whether the store answers. `Err(Unavailable)` when there is none.
    fn probe(&self) -> Result<(), SecretError>;

    /// `key`'s value, if it has one.
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError>;

    /// Whether `key` has a value.
    fn contains(&self, key: &SecretKey) -> Result<bool, SecretError> {
        self.get(key).map(|value| value.is_some())
    }

    /// Store `value` under `key`, replacing what was there. Callers check
    /// the value is not empty ([`Secrets::set`] does).
    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError>;

    /// Delete `key`'s value. `Ok(false)` if it had none.
    fn delete(&self, key: &SecretKey) -> Result<bool, SecretError>;
}

/// A cheap, cloneable handle on a [`SecretStore`], with async methods.
#[derive(Clone, Debug)]
pub struct Secrets {
    store: Arc<dyn SecretStore>,
}

impl Secrets {
    /// A handle on `store`.
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self { store }
    }

    /// The OS keychain, Coqo's items under [`SERVICE`]. Opened on first
    /// use, so creating this never connects to anything or prompts.
    pub fn keychain() -> Self {
        Self::new(Arc::new(KeyringStore::new(SERVICE)))
    }

    /// An in-memory store, empty: for tests and in-process daemons, which
    /// must never touch the user's keychain.
    pub fn memory() -> Self {
        Self::new(Arc::new(MemoryStore::new()))
    }

    /// The store's name, for people.
    pub fn name(&self) -> String {
        self.store.name().to_owned()
    }

    async fn blocking<T, F>(&self, f: F) -> Result<T, SecretError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
    {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || f(&*store))
            .await
            .unwrap_or_else(|_| Err(SecretError::Failed("the keychain call panicked".into())))
    }

    /// Whether the store answers.
    pub async fn probe(&self) -> Result<(), SecretError> {
        self.blocking(|s| s.probe()).await
    }

    /// `key`'s value, if it has one. Only the daemon's own services read
    /// values; no protocol route returns one.
    pub async fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        let key = key.clone();
        self.blocking(move |s| s.get(&key)).await
    }

    /// Whether `key` has a value.
    pub async fn contains(&self, key: &SecretKey) -> Result<bool, SecretError> {
        let key = key.clone();
        self.blocking(move |s| s.contains(&key)).await
    }

    /// Store `value` under `key`. An empty value is
    /// [`SecretError::Invalid`].
    pub async fn set(&self, key: &SecretKey, value: Secret) -> Result<(), SecretError> {
        check_value(key, &value)?;
        let key = key.clone();
        self.blocking(move |s| s.set(&key, &value)).await
    }

    /// Delete `key`'s value. `Ok(false)` if it had none.
    pub async fn delete(&self, key: &SecretKey) -> Result<bool, SecretError> {
        let key = key.clone();
        self.blocking(move |s| s.delete(&key)).await
    }
}

/// Secrets in a map, gone when it is dropped: for tests and in-process
/// daemons. Never written anywhere.
#[derive(Default)]
pub struct MemoryStore {
    values: Mutex<HashMap<SecretKey, Secret>>,
    unavailable: Option<String>,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("keys", &self.lock().len())
            .field("unavailable", &self.unavailable.is_some())
            .finish()
    }
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// A store that is not there: every call fails with
    /// [`SecretError::Unavailable`] and `message`, like a Linux desktop
    /// without a Secret Service.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            values: Mutex::default(),
            unavailable: Some(message.into()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<SecretKey, Secret>> {
        self.values.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn check(&self) -> Result<(), SecretError> {
        match &self.unavailable {
            Some(message) => Err(SecretError::Unavailable(message.clone())),
            None => Ok(()),
        }
    }
}

impl SecretStore for MemoryStore {
    fn name(&self) -> &str {
        "memory"
    }

    fn probe(&self) -> Result<(), SecretError> {
        self.check()
    }

    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError> {
        self.check()?;
        Ok(self.lock().get(key).cloned())
    }

    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), SecretError> {
        self.check()?;
        self.lock().insert(key.clone(), value.clone());
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<bool, SecretError> {
        self.check()?;
        Ok(self.lock().remove(key).is_some())
    }
}

#[cfg(test)]
mod tests;
