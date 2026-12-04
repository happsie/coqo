// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use coqo_protocol::methods::codes;
use coqo_protocol::methods::secrets::{self as sm, KeyParams, SetParams, StatusParams};
use coqo_protocol::{Client, ClientConfig, ProtocolError, Router, Secret, Server, ServerConfig};
use coqo_secrets::{MemoryStore, SecretKey, Secrets};

use super::register;
use crate::auth::Auth;

const CANARY: &str = "canary-9e41d07b-never-log-me";

struct Fixture {
    auth: Auth,
    server: Server,
    secrets: Secrets,
}

impl Fixture {
    fn new(secrets: Secrets) -> Self {
        let auth = Auth::generate().unwrap();
        let mut config = ServerConfig::new("coqod", "test");
        config.authenticator = Some(Arc::new(auth.clone()));
        let server = Server::new(register(Router::new(), secrets.clone()), config);
        Self {
            auth,
            server,
            secrets,
        }
    }

    async fn connect(&self, token: coqo_protocol::SessionToken) -> Client {
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let server = self.server.clone();
        tokio::spawn(async move { server.serve(server_io).await });
        let mut config = ClientConfig::new("test", "test");
        config.token = Some(token);
        Client::connect(client_io, config).await.unwrap().0
    }

    async fn admin(&self) -> Client {
        self.connect(self.auth.daemon_token()).await
    }
}

fn code<T: std::fmt::Debug>(result: &Result<T, ProtocolError>) -> i64 {
    match result {
        Err(ProtocolError::Rpc(e)) => e.code,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn status_params(keys: &[&str]) -> StatusParams {
    StatusParams {
        keys: keys.iter().map(|k| (*k).to_owned()).collect(),
    }
}

#[tokio::test]
async fn the_ui_sets_checks_and_deletes_but_never_reads_back() {
    let fx = Fixture::new(Secrets::memory());
    let admin = fx.admin().await;
    let key = "githost:github:github.com";

    let status = admin
        .request::<sm::Status>(status_params(&[key, "other:x"]))
        .await
        .unwrap();
    assert!(status.backend.available);
    assert_eq!(status.backend.name, "memory");
    assert!(status.keys.iter().all(|k| !k.set), "{status:?}");

    admin
        .request::<sm::Set>(SetParams {
            key: key.into(),
            value: Secret::new(CANARY),
        })
        .await
        .unwrap();
    let status = admin
        .request::<sm::Status>(status_params(&[key, "other:x"]))
        .await
        .unwrap();
    assert_eq!(
        status
            .keys
            .iter()
            .map(|k| (k.key.as_str(), k.set))
            .collect::<Vec<_>>(),
        [(key, true), ("other:x", false)]
    );
    // The daemon's own services can read it; no route returns it.
    let stored = fx.secrets.get(&SecretKey::new(key).unwrap()).await.unwrap();
    assert_eq!(stored.unwrap().expose(), CANARY);
    let json = serde_json::to_string(&status).unwrap();
    assert!(!json.contains(CANARY), "{json}");

    let deleted = admin
        .request::<sm::Delete>(KeyParams { key: key.into() })
        .await
        .unwrap();
    assert!(deleted.deleted);
    let again = admin
        .request::<sm::Delete>(KeyParams { key: key.into() })
        .await
        .unwrap();
    assert!(!again.deleted);
    assert!(
        !fx.secrets
            .contains(&SecretKey::new(key).unwrap())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_session_token_reaches_no_secrets_route() {
    let fx = Fixture::new(Secrets::memory());
    let token = fx
        .auth
        .issue_ticket("ws", "session", crate::auth::TICKET_TTL)
        .unwrap();
    let agent = fx.connect(token).await;
    let set = agent
        .request::<sm::Set>(SetParams {
            key: "test:x".into(),
            value: Secret::new(CANARY),
        })
        .await;
    assert_eq!(code(&set), coqo_protocol::codes::FORBIDDEN);
    let status = agent
        .request::<sm::Status>(status_params(&["test:x"]))
        .await;
    assert_eq!(code(&status), coqo_protocol::codes::FORBIDDEN);
    let delete = agent
        .request::<sm::Delete>(KeyParams {
            key: "test:x".into(),
        })
        .await;
    assert_eq!(code(&delete), coqo_protocol::codes::FORBIDDEN);
    assert!(
        !fx.secrets
            .contains(&SecretKey::new("test:x").unwrap())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn bad_keys_and_empty_values_are_refused_without_echoing_the_value() {
    let fx = Fixture::new(Secrets::memory());
    let admin = fx.admin().await;
    let bad = admin
        .request::<sm::Set>(SetParams {
            key: "no-namespace".into(),
            value: Secret::new(CANARY),
        })
        .await;
    assert_eq!(code(&bad), codes::INVALID_SECRET_KEY);
    let message = bad.unwrap_err().to_string();
    assert!(message.contains("no-namespace"), "{message}");
    assert!(!message.contains(CANARY), "{message}");

    let empty = admin
        .request::<sm::Set>(SetParams {
            key: "test:x".into(),
            value: Secret::new(""),
        })
        .await;
    assert_eq!(code(&empty), codes::INVALID_SECRET_KEY);

    let status = admin
        .request::<sm::Status>(status_params(&["Bad Key"]))
        .await;
    assert_eq!(code(&status), codes::INVALID_SECRET_KEY);
}

#[tokio::test]
async fn without_a_keychain_the_error_is_clear_and_nothing_is_stored() {
    let message = "No Secret Service is available. Coqo keeps secrets only in the OS keychain, never in a file.";
    let fx = Fixture::new(Secrets::new(Arc::new(MemoryStore::unavailable(message))));
    let admin = fx.admin().await;

    let status = admin
        .request::<sm::Status>(status_params(&["test:x"]))
        .await
        .unwrap();
    assert!(!status.backend.available);
    assert_eq!(status.backend.message.as_deref(), Some(message));
    assert!(status.keys.is_empty());

    let set = admin
        .request::<sm::Set>(SetParams {
            key: "test:x".into(),
            value: Secret::new(CANARY),
        })
        .await;
    assert_eq!(code(&set), codes::SECRETS_UNAVAILABLE);
    let text = set.unwrap_err().to_string();
    assert!(text.contains("never in a file"), "{text}");
    assert!(!text.contains(CANARY), "{text}");

    let delete = admin
        .request::<sm::Delete>(KeyParams {
            key: "test:x".into(),
        })
        .await;
    assert_eq!(code(&delete), codes::SECRETS_UNAVAILABLE);
}
