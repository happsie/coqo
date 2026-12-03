// SPDX-License-Identifier: Apache-2.0

//! The MCP resources every `coqo-editor` server offers: fixed documents
//! agents read on demand (`resources/list`, `resources/read`).
//!
//! | URI | What |
//! |---|---|
//! | `coqo://schemas/walkthrough.json` | JSON Schema of what `publish_walkthrough` takes |
//! | `coqo://schemas/skeleton.json` | JSON Schema of what `propose_skeleton` takes |

use coqo_protocol::methods::{skeletons, walkthroughs};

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
        description: "JSON Schema of a skeleton as propose_skeleton takes it: text steps \
                      anchored to existing code (flow) or under a file added, removed or moved \
                      (shape), and the decisions that are the user's.",
        mime_type: "application/schema+json",
        text: skeletons::SCHEMA_JSON,
    },
];

/// Every resource.
pub fn all() -> &'static [StaticResource] {
    ALL
}
