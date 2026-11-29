// SPDX-License-Identifier: Apache-2.0

//! The real OS keychain: the macOS Keychain, or the Secret Service on
//! Linux. Ignored by default, since CI runners have no unlocked keychain
//! and a desktop's may prompt. Run it on a desktop with
//!
//! ```sh
//! cargo test -p coqo-secrets --test real_keychain -- --ignored
//! ```
//!
//! Every item it writes is under a service name unique to the run
//! (`coqo-test-<pid>-<nanos>`), never Coqo's own, and it deletes them all,
//! also when an assertion fails.

use std::time::{SystemTime, UNIX_EPOCH};

use coqo_secrets::{KeyringStore, Secret, SecretError, SecretKey, SecretStore as _};

/// Deletes the test's keys when dropped, however the test ends.
struct Cleanup<'a> {
    store: &'a KeyringStore,
    keys: Vec<SecretKey>,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        for key in &self.keys {
            let _ = self.store.delete(key);
        }
    }
}

#[test]
#[ignore = "touches the real OS keychain; run with --ignored on a desktop"]
fn round_trips_through_the_os_keychain() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let service = format!("coqo-test-{}-{nanos}", std::process::id());
    let store = KeyringStore::new(&service);
    match store.probe() {
        Ok(()) => {}
        Err(SecretError::Unavailable(message)) => {
            // The clear error a desktop without a keychain gets.
            assert!(message.contains("never in a file"), "{message}");
            eprintln!("no keychain here: {message}");
            return;
        }
        Err(e) => panic!("{e}"),
    }
    let key = SecretKey::new("test:round-trip").unwrap();
    let other = SecretKey::new("test:other").unwrap();
    let _cleanup = Cleanup {
        store: &store,
        keys: vec![key.clone(), other.clone()],
    };

    assert_eq!(store.get(&key).unwrap(), None);
    assert!(!store.contains(&key).unwrap());

    store.set(&key, &Secret::new("first value")).unwrap();
    assert!(store.contains(&key).unwrap());
    assert_eq!(store.get(&key).unwrap().unwrap().expose(), "first value");
    assert!(!store.contains(&other).unwrap(), "keys are separate");

    store.set(&key, &Secret::new("second value")).unwrap();
    assert_eq!(store.get(&key).unwrap().unwrap().expose(), "second value");

    assert!(store.delete(&key).unwrap());
    assert!(!store.delete(&key).unwrap());
    assert_eq!(store.get(&key).unwrap(), None);
}
