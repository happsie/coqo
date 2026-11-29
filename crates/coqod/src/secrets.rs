// SPDX-License-Identifier: Apache-2.0

//! `secrets/*`: tokens and keys in the OS keychain (issue #19, ADR 0037).
//!
//! The daemon owns the one [`Secrets`] handle ([`DaemonContext::secrets`]):
//! the OS keychain for a real daemon, an in-memory store for in-process
//! ones (tests), which must never touch the user's keychain. The daemon's
//! own services read values through it; the routes here let the UI store,
//! delete and check keys, **never read a value back**, and take the daemon
//! token only.
//!
//! Nothing here logs a value: requests are logged by key, and
//! [`Secret`](coqo_protocol::Secret) prints `<redacted>` wherever it ends
//! up.
//!
//! [`DaemonContext::secrets`]: crate::DaemonContext::secrets

use coqo_protocol::methods::codes;
use coqo_protocol::methods::secrets::{
    self as sm, BackendStatus, DeleteResult, KeyParams, KeyStatus, SecretsStatus, SetParams,
    StatusParams,
};
use coqo_protocol::{Access, ErrorObject, Router};
use coqo_secrets::{SecretError, SecretKey, Secrets};

/// The protocol error for `e`. Its message never carries a value.
pub fn error_object(e: &SecretError) -> ErrorObject {
    let code = match e {
        SecretError::Unavailable(_) => codes::SECRETS_UNAVAILABLE,
        SecretError::Locked(_) => codes::SECRETS_LOCKED,
        SecretError::Invalid(_) => codes::INVALID_SECRET_KEY,
        _ => codes::SECRETS_FAILED,
    };
    ErrorObject::new(code, e.to_string())
}

fn key(raw: &str) -> Result<SecretKey, ErrorObject> {
    SecretKey::new(raw).map_err(|e| error_object(&e))
}

/// `secrets/status`.
pub async fn status(secrets: &Secrets, params: StatusParams) -> Result<SecretsStatus, ErrorObject> {
    let keys: Vec<SecretKey> = params
        .keys
        .iter()
        .map(|k| key(k))
        .collect::<Result<_, _>>()?;
    let name = secrets.name();
    if let Err(e) = secrets.probe().await {
        return Ok(SecretsStatus {
            backend: BackendStatus {
                name,
                available: false,
                message: Some(e.to_string()),
            },
            keys: Vec::new(),
        });
    }
    let mut statuses = Vec::with_capacity(keys.len());
    for key in keys {
        let set = secrets.contains(&key).await.map_err(|e| error_object(&e))?;
        statuses.push(KeyStatus {
            key: key.to_string(),
            set,
        });
    }
    Ok(SecretsStatus {
        backend: BackendStatus {
            name,
            available: true,
            message: None,
        },
        keys: statuses,
    })
}

/// Register `secrets/*`. Every route takes the daemon token only.
pub fn register(router: Router, secrets: Secrets) -> Router {
    let for_status = secrets.clone();
    let for_set = secrets.clone();
    let for_delete = secrets;
    router
        .method_with::<sm::Status, _, _>(Access::daemon(), move |_, params| {
            let secrets = for_status.clone();
            async move { status(&secrets, params).await }
        })
        .method_with::<sm::Set, _, _>(Access::daemon(), move |_, params: SetParams| {
            let secrets = for_set.clone();
            async move {
                // The value prints as `<redacted>` (the canary test checks).
                tracing::trace!(?params, "secrets/set");
                let SetParams { key: raw, value } = params;
                let key = key(&raw)?;
                secrets.set(&key, value).await.map_err(|e| {
                    tracing::warn!(%key, error = %e, "cannot store a secret");
                    error_object(&e)
                })?;
                tracing::info!(%key, backend = %secrets.name(), "secret stored");
                Ok(())
            }
        })
        .method_with::<sm::Delete, _, _>(Access::daemon(), move |_, KeyParams { key: raw }| {
            let secrets = for_delete.clone();
            async move {
                tracing::trace!(key = %raw, "secrets/delete");
                let key = key(&raw)?;
                let deleted = secrets.delete(&key).await.map_err(|e| {
                    tracing::warn!(%key, error = %e, "cannot delete a secret");
                    error_object(&e)
                })?;
                tracing::info!(%key, deleted, "secret deleted");
                Ok(DeleteResult { deleted })
            }
        })
}

#[cfg(test)]
mod tests;
