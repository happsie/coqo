// SPDX-License-Identifier: Apache-2.0

//! The MCP resources every `coqo-editor` server offers: fixed documents
//! agents read on demand (`resources/list`, `resources/read`).
//!
//! | URI | What |
//! |---|---|
//! | `coqo://schemas/walkthrough.json` | JSON Schema of what `publish_walkthrough` takes |
//! | `coqo://schemas/skeleton.json` | JSON Schema of what `propose_skeleton` takes |
//! | `coqo://skeletons/approved` | The session's latest approved skeleton (served by the server, not here) |
//! | `coqo://mods/guide.md` | The mod authoring guide (`docs/mods/README.md`) |
//! | `coqo://mods/protocol.md` | The mod protocol in brief (`protocol/md/coqo-mod.md`) |
//!
//! All are compiled in, so they match the running Coqo and need no network.

use coqo_protocol::methods::{skeletons, walkthroughs};
use coqo_protocol::modref;

/// One resource.
#[derive(Debug)]
pub struct StaticResource {
    /// Its URI.
    pub uri: &'static str,
    /// Its programmatic name.
    pub name: &'static str,
    /// Display title.
    pub title: &'static str,
    /// What it is.
    pub description: &'static str,
    /// Its media type.
    pub mime_type: &'static str,
    /// Its contents.
    pub text: &'static str,
}

const ALL: &[StaticResource] = &[
    StaticResource {
        uri: walkthroughs::SCHEMA_URI,
        name: "walkthrough.schema.json",
        title: "Walkthrough schema",
        description: "JSON Schema of a code walkthrough as publish_walkthrough takes it: steps \
                      in reading order, anchored to code, with what, why and risks.",
        mime_type: "application/schema+json",
        text: walkthroughs::SCHEMA_JSON,
    },
    StaticResource {
        uri: skeletons::SCHEMA_URI,
        name: "skeleton.schema.json",
        title: "Skeleton schema",
        description: "JSON Schema of a skeleton as propose_skeleton takes it: a map on Coqo's \
                      code graph, with the symbols the change touches and adds, their \
                      signatures, their logic as steps, the calls it adds or removes, and the \
                      decisions that are the user's.",
        mime_type: "application/schema+json",
        text: skeletons::SCHEMA_JSON,
    },
    StaticResource {
        uri: modref::GUIDE_URI,
        name: "mods-guide.md",
        title: "Coqo mod guide",
        description: "How to write a Coqo mod, for this Coqo: every coqo-mod.toml field, \
                      settings, the permission table, the protocol and lifecycle, every view \
                      node and action, commands, status items and tools, limits, publishing \
                      and pitfalls.",
        mime_type: "text/markdown",
        text: modref::GUIDE_MD,
    },
    StaticResource {
        uri: modref::PROTOCOL_URI,
        name: "mods-protocol.md",
        title: "Coqo mod protocol",
        description: "What a mod and this Coqo say to each other, in brief: every stdio \
                      message, every method and topic a mod may use with its permission and \
                      params and result shapes, and the view tree and action types.",
        mime_type: "text/markdown",
        text: modref::PROTOCOL_MD,
    },
];

/// Every resource.
pub fn all() -> &'static [StaticResource] {
    ALL
}
