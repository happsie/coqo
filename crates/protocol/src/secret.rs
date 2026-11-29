// SPDX-License-Identifier: Apache-2.0

//! [`Secret`]: a token or key that must never be logged (PLAN §9).
//!
//! Its `Debug` and `Display` print `<redacted>`, so a secret inside a
//! struct, an error or a `tracing` field never shows its value. The value
//! is zeroed when the last copy is dropped (best effort: buffers it passed
//! through on the way in, such as a request frame, are not).
//!
//! It still serializes as the plain string, because the wire needs the
//! value: `secrets/set` carries one from the UI to the daemon. Never
//! serialize a `Secret` into anything but a request to the daemon or the
//! keychain.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

/// What [`Secret`]'s `Debug` and `Display` print instead of the value.
pub const REDACTED: &str = "<redacted>";

/// A secret value (a token, an API key). See the [module docs](self).
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wrap `value`.
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The value. Use it only to hand it to where it is needed (an HTTP
    /// header, the keychain); never format or log it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the value is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

/// Compares in constant time, so a comparison does not leak how much of a
/// guess was right.
impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_bytes().ct_eq(other.0.as_bytes()).into()
    }
}

impl Eq for Secret {}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({REDACTED})")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

#[cfg(test)]
impl schemars::JsonSchema for Secret {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Secret".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "description": "A secret value (a token, an API key). The daemon keeps it in the OS keychain and never logs or returns it.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "canary-3f9c1e7a-never-log-me";

    #[test]
    fn debug_and_display_never_show_the_value() {
        let secret = Secret::new(CANARY);
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
        assert_eq!(format!("{secret}"), "<redacted>");
        assert_eq!(format!("{secret:#?}"), "Secret(<redacted>)");

        #[derive(Debug)]
        #[allow(dead_code)]
        struct Holder {
            token: Secret,
            list: Vec<Secret>,
            maybe: Option<Secret>,
        }
        let holder = Holder {
            token: secret.clone(),
            list: vec![secret.clone()],
            maybe: Some(secret),
        };
        let printed = format!("{holder:?} {holder:#?}");
        assert!(!printed.contains(CANARY), "{printed}");
    }

    #[test]
    fn serializes_as_the_plain_string_for_the_wire() {
        let secret = Secret::new(CANARY);
        let json = serde_json::to_string(&secret).unwrap();
        assert_eq!(json, format!("\"{CANARY}\""));
        let back: Secret = serde_json::from_str(&json).unwrap();
        assert_eq!(back, secret);
        assert_eq!(back.expose(), CANARY);
        let mp = rmp_serde::to_vec_named(&secret).unwrap();
        let back: Secret = rmp_serde::from_slice(&mp).unwrap();
        assert_eq!(back.expose(), CANARY);
    }

    #[test]
    fn compares_by_value() {
        assert_eq!(Secret::new("a"), Secret::from("a"));
        assert_ne!(Secret::new("a"), Secret::new("ab"));
        assert!(Secret::new("").is_empty());
    }
}
