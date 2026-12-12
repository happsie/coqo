// SPDX-License-Identifier: Apache-2.0

//! The daemon's Language Server Protocol client (PLAN §7.1, §7.1.1; ADR
//! 0042, issue #47).
//!
//! - [`registry`]: server definitions (vtsls, JDT LS, kotlin-lsp, phpactor,
//!   intelephense, gopls, rust-analyzer), file routing, project roots and
//!   command resolution (user setting, `PATH`, managed install).
//! - [`manager`]: [`LspManager`], every server of every workspace: spawned
//!   and supervised per project root, kept in sync with the buffers,
//!   restarted with backoff and resynced after a crash, asked by file.
//! - [`server`]: one initialized session and what the server can do.
//! - [`rpc`]: JSON-RPC over stdio, with `$/cancelRequest` for dropped
//!   requests.
//! - [`text`]: document mirrors and position encodings (UTF-8/16/32).
//! - [`convert`]: server answers to the provider-neutral types of
//!   `coqo_protocol::methods::lsp`, URIs to targets (workspace, external,
//!   virtual).
//! - [`capabilities`]: what Coqo tells servers it can do.
//! - [`mock`]: a scripted language server for tests.
//!
//! The daemon (`coqod`) wires it to its buffers, watcher and settings and
//! serves `lsp/*`; nothing here knows about them, so a spike or another
//! host can use the manager directly with a [`DiskHost`].

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

pub mod capabilities;
pub mod convert;
pub mod hook;
pub mod indent;
pub mod lang;
pub mod log;
pub mod managed;
pub mod manager;
pub mod mock;
pub mod registry;
pub mod rpc;
pub mod runtimes;
pub mod server;
pub mod text;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use coqo_protocol::methods::lsp::{Applied, ApplyFailure};

pub use manager::{
    Caller, DocRef, EditOrigin, HostEdit, Indent, LspHost, LspManager, ManagerConfig,
    PROVIDE_TOKEN, ProvideProgress, Readiness,
};
pub use registry::{Registry, ServerDef};
pub use server::BoxFuture;

/// A host without buffers: edits are written to the files, command
/// overrides come from a map. For tests and tools.
#[derive(Debug, Default)]
pub struct DiskHost {
    overrides: Mutex<HashMap<String, String>>,
    options: Mutex<HashMap<String, BTreeMap<String, serde_json::Value>>>,
}

impl DiskHost {
    /// A host with no overrides.
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Set `server`'s command override.
    pub fn set_override(&self, server: &str, command: &str) {
        self.overrides
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(server.to_owned(), command.to_owned());
    }

    /// Set `server`'s option `key` (`lsp.<server>.<key>`).
    pub fn set_option(&self, server: &str, key: &str, value: serde_json::Value) {
        self.options
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(server.to_owned())
            .or_default()
            .insert(key.to_owned(), value);
    }
}

/// `edits` (UTF-8 columns, against `text`) as byte edits of `text`, sorted:
/// what a buffer change takes.
///
/// # Errors
///
/// If they overlap.
pub fn range_edits_to_bytes(
    text: &str,
    edits: &[coqo_protocol::methods::lsp::RangeEdit],
) -> Result<Vec<coqo_protocol::methods::buffer::TextEdit>, String> {
    let t = text::Text::new(text);
    let mut byte: Vec<coqo_protocol::methods::buffer::TextEdit> = edits
        .iter()
        .map(|e| {
            let start = t.offset(e.range.start);
            let end = t.offset(e.range.end).max(start);
            coqo_protocol::methods::buffer::TextEdit::new(start..end, e.text.clone())
        })
        .collect();
    byte.sort_by_key(|e| (e.start, e.end));
    if byte.windows(2).any(|w| w[0].end > w[1].start) {
        return Err("the edits overlap".into());
    }
    Ok(byte)
}

/// Apply `edits` (UTF-8 columns, against `text`) to `text`.
///
/// # Errors
///
/// If they overlap.
pub fn apply_range_edits(
    text: &str,
    edits: &[coqo_protocol::methods::lsp::RangeEdit],
) -> Result<String, String> {
    let mut out = text.to_owned();
    for e in range_edits_to_bytes(text, edits)?.into_iter().rev() {
        out.replace_range(e.start..e.end, &e.text);
    }
    Ok(out)
}

impl LspHost for DiskHost {
    fn command_override(&self, server: &str) -> Option<String> {
        self.overrides
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(server)
            .cloned()
    }

    fn server_options(
        &self,
        _workspace: &str,
        def: &ServerDef,
    ) -> BTreeMap<String, serde_json::Value> {
        self.options
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&def.id)
            .cloned()
            .unwrap_or_default()
    }

    fn apply_edits(&self, _workspace: &str, edits: Vec<HostEdit>) -> BoxFuture<Applied> {
        Box::pin(async move {
            let mut applied = Applied::default();
            for e in edits {
                let result = std::fs::read_to_string(&e.path)
                    .map_err(|err| err.to_string())
                    .and_then(|text| apply_range_edits(&text, &e.edits))
                    .and_then(|text| std::fs::write(&e.path, text).map_err(|err| err.to_string()));
                match result {
                    Ok(()) => applied.files += 1,
                    Err(message) => applied.failed.push(ApplyFailure {
                        uri: e.uri,
                        message,
                    }),
                }
            }
            applied
        })
    }
}
