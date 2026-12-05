// SPDX-License-Identifier: Apache-2.0

//! The consent hash (ADR 0055, "The manifest").
//!
//! A SHA-256 over a canonical JSON of the manifest's `api`, `run`,
//! `permissions` and `tools`: what the user agreed to is bound to it. A
//! change to any of these needs fresh consent; a mod's name, version, tabs,
//! panes, commands and status items can change without it.
//!
//! Canonical: object keys sorted by their UTF-8 bytes, no whitespace,
//! strings escaped as `serde_json` escapes them, arrays in their order. The
//! hashed value is the checked manifest's, so how the TOML was written
//! (key order, spacing, comments, an empty `[permissions]` table or none)
//! doesn't change it. Its shape:
//!
//! ```json
//! {"api":1,
//!  "permissions":{"coqo":["git.read"],"files":[],"network":[],"processes":[]},
//!  "run":["node","main.js"],
//!  "tools":[{"description":"…","input_schema":{…},"name":"recent"}]}
//! ```

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::manifest::{Manifest, Permission};

/// The consent hash of `manifest`, as 64 lowercase hex digits.
pub fn consent_sha256(manifest: &Manifest) -> String {
    let p = &manifest.permissions;
    let value = json!({
        "api": manifest.api,
        "run": manifest.run,
        "permissions": {
            "coqo": p.coqo.iter().map(|p| Permission::id(*p)).collect::<Vec<_>>(),
            "network": p.network,
            "processes": p.processes,
            "files": p.files,
        },
        "tools": manifest.tools.iter().map(|t| json!({
            "name": t.name,
            "description": t.description,
            "input_schema": t.input_schema,
        })).collect::<Vec<_>>(),
    });
    let mut canonical = String::new();
    write_canonical(&value, &mut canonical);
    let digest = Sha256::digest(canonical.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// `value` as canonical JSON. Keys are sorted here, whatever order the map
/// keeps (`serde_json`'s `preserve_order` is on in this workspace).
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse;

    const BASE: &str = r#"
        api = 1
        id = "acme.deploys"
        name = "Deploys"
        version = "0.3.0"
        run = ["node", "main.js"]

        [permissions]
        coqo = ["workspace.read", "git.read"]
        network = ["deploys.acme.example"]

        [[tools]]
        name = "recent_deploys"
        description = "List the latest deploys."
        input_schema = { type = "object", properties = { limit = { type = "integer" } } }
    "#;

    fn hash(text: &str) -> String {
        let checked = parse(text);
        let manifest = checked
            .manifest
            .unwrap_or_else(|| panic!("{:?}", checked.problems));
        consent_sha256(&manifest)
    }

    #[test]
    fn it_is_hex_sha256() {
        let h = hash(BASE);
        assert_eq!(h.len(), 64);
        assert!(
            h.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
    }

    #[test]
    fn key_order_whitespace_and_comments_dont_change_it() {
        let reordered = r#"
# A comment.
run=["node","main.js"]
version="0.3.0"
name="Deploys"
id="acme.deploys"
api=1
[[tools]]
input_schema={properties={limit={type="integer"}},type="object"}
description="List the latest deploys."
name="recent_deploys"
[permissions]
network=["deploys.acme.example"]
coqo=["workspace.read","git.read"]
        "#;
        assert_eq!(hash(BASE), hash(reordered));
        // Written as a dotted key rather than an inline table.
        let dotted = BASE.replace(
            r#"input_schema = { type = "object", properties = { limit = { type = "integer" } } }"#,
            "input_schema.type = \"object\"\n        input_schema.properties.limit.type = \"integer\"",
        );
        assert_eq!(hash(BASE), hash(&dotted));
    }

    #[test]
    fn name_version_and_contributions_dont_change_it() {
        let other = BASE
            .replace("name = \"Deploys\"", "name = \"Deploys!\"")
            .replace("version = \"0.3.0\"", "version = \"0.4.0\"")
            + "\n[[tabs]]\nid = \"dashboard\"\ntitle = \"Deploys\"\n";
        assert_eq!(hash(BASE), hash(&other));
    }

    #[test]
    fn an_empty_permissions_table_is_none() {
        let none = "api = 1\nid = \"a.b\"\nname = \"A\"\nversion = \"1.0.0\"\nrun = [\"x\"]\n";
        let empty = format!("{none}[permissions]\n");
        let empty_lists = format!("{none}[permissions]\ncoqo = []\nnetwork = []\n");
        assert_eq!(hash(none), hash(&empty));
        assert_eq!(hash(none), hash(&empty_lists));
    }

    #[test]
    fn any_change_to_run_permissions_or_tools_does() {
        let base = hash(BASE);
        for (what, from, to) in [
            ("run", "\"main.js\"]", "\"main.js\", \"--debug\"]"),
            (
                "run order",
                "[\"node\", \"main.js\"]",
                "[\"main.js\", \"node\"]",
            ),
            ("coqo", "\"git.read\"]", "\"git.read\", \"git.write\"]"),
            (
                "network",
                "[\"deploys.acme.example\"]",
                "[\"evil.example\"]",
            ),
            (
                "processes",
                "network =",
                "processes = [\"kubectl\"]\n        network =",
            ),
            (
                "files",
                "network =",
                "files = [\"~/.kube/config\"]\n        network =",
            ),
            ("tool name", "\"recent_deploys\"", "\"recent\""),
            ("tool description", "latest deploys.", "latest deploys!"),
            ("tool schema", "type = \"integer\"", "type = \"number\""),
            (
                "tool added",
                "[[tools]]",
                "[[tools]]\n        name = \"t2\"\n        description = \"x\"\n        input_schema = {}\n\n        [[tools]]",
            ),
        ] {
            let changed = BASE.replacen(from, to, 1);
            assert_ne!(changed, BASE, "{what}: the replacement didn't apply");
            assert_ne!(hash(&changed), base, "{what}");
        }
    }

    #[test]
    fn canonical_json_sorts_keys_at_every_level() {
        let value: Value =
            serde_json::from_str(r#"{"b":1,"a":{"d":[{"z":1,"y":"é\"\n"}],"c":true}}"#).unwrap();
        assert_eq!(
            canonical_json(&value),
            r#"{"a":{"c":true,"d":[{"y":"é\"\n","z":1}]},"b":1}"#
        );
    }
}
