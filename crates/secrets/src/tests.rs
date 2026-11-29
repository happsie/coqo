// SPDX-License-Identifier: Apache-2.0

use super::*;

const CANARY: &str = "canary-5b2d8c41-never-log-me";

#[test]
fn keys_are_namespaced() {
    for good in [
        "github:github.com",
        "githost:github:github.com",
        "githost:github:ghe.example.com:8443",
        "openai.api-key:default",
        "a:b",
    ] {
        let key = SecretKey::new(good).unwrap_or_else(|e| panic!("{good}: {e}"));
        assert_eq!(key.as_str(), good);
    }
    let key = SecretKey::from_parts("githost", "github:github.com").unwrap();
    assert_eq!(key.namespace(), "githost");
    assert_eq!(key.name(), "github:github.com");
    assert_eq!(key.to_string(), "githost:github:github.com");

    for bad in [
        "",
        "github",
        ":github.com",
        "GitHub:github.com",
        "1github:x",
        "git hub:x",
        "github:",
        "github:has space",
        "github:tab\t",
        "github:ünïcode",
        "git_hub:x",
    ] {
        let err = SecretKey::new(bad).unwrap_err();
        assert!(matches!(err, SecretError::Invalid(_)), "{bad}: {err:?}");
    }
    let long = format!("ns:{}", "x".repeat(MAX_KEY_LEN));
    assert!(matches!(SecretKey::new(long), Err(SecretError::Invalid(_))));
}

#[tokio::test]
async fn memory_store_gets_sets_and_deletes() {
    let secrets = Secrets::memory();
    let key = SecretKey::new("test:one").unwrap();
    assert_eq!(secrets.get(&key).await.unwrap(), None);
    assert!(!secrets.contains(&key).await.unwrap());
    assert!(!secrets.delete(&key).await.unwrap());

    secrets.set(&key, Secret::new(CANARY)).await.unwrap();
    assert!(secrets.contains(&key).await.unwrap());
    assert_eq!(secrets.get(&key).await.unwrap().unwrap().expose(), CANARY);

    secrets.set(&key, Secret::new("second")).await.unwrap();
    assert_eq!(secrets.get(&key).await.unwrap().unwrap().expose(), "second");

    assert!(secrets.delete(&key).await.unwrap());
    assert_eq!(secrets.get(&key).await.unwrap(), None);
    secrets.probe().await.unwrap();
    assert_eq!(secrets.name(), "memory");
}

#[tokio::test]
async fn an_empty_value_is_refused() {
    let secrets = Secrets::memory();
    let key = SecretKey::new("test:empty").unwrap();
    let err = secrets.set(&key, Secret::new("")).await.unwrap_err();
    assert!(matches!(err, SecretError::Invalid(_)), "{err:?}");
    assert!(!secrets.contains(&key).await.unwrap());
}

#[tokio::test]
async fn an_unavailable_store_fails_every_call_and_stores_nothing() {
    let secrets = Secrets::new(Arc::new(MemoryStore::unavailable("no Secret Service")));
    let key = SecretKey::new("test:one").unwrap();
    let unavailable = |r: Result<(), SecretError>| match r {
        Err(SecretError::Unavailable(m)) => assert_eq!(m, "no Secret Service"),
        other => panic!("{other:?}"),
    };
    unavailable(secrets.probe().await);
    unavailable(secrets.set(&key, Secret::new(CANARY)).await);
    unavailable(secrets.get(&key).await.map(drop));
    unavailable(secrets.contains(&key).await.map(drop));
    unavailable(secrets.delete(&key).await.map(drop));
}

#[test]
fn debug_output_never_shows_values() {
    let store = MemoryStore::new();
    let key = SecretKey::new("test:debug").unwrap();
    store.set(&key, &Secret::new(CANARY)).unwrap();
    let handle = Secrets::new(Arc::new(store));
    let printed = format!("{handle:?} {handle:#?}");
    assert!(!printed.contains(CANARY), "{printed}");
    let keyring = KeyringStore::new(SERVICE);
    assert!(!format!("{keyring:?}").contains(CANARY));
}

#[test]
fn keyring_store_opens_nothing_until_used() {
    // Creating the handle must never connect to D-Bus or the Keychain
    // (and so never prompt): the daemon creates one at every start.
    let store = KeyringStore::new("coqo-test-never-opened");
    assert!(store.store.lock().unwrap().is_none());
}
