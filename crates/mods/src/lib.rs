// SPDX-License-Identifier: Apache-2.0

//! Process mods (ADR 0055): what a mod is on disk, and what Coqo records
//! about the mods the user installed.
//!
//! - [`manifest`]: `coqo-mod.toml`, read and checked with every rule of the
//!   ADR's field table. Every problem is collected, not just the first;
//!   unknown keys and unknown icons are warnings, the rest are errors.
//! - [`consent`]: the consent hash, a SHA-256 over a canonical JSON of the
//!   manifest's `api`, `run`, `permissions` and `tools`. What the user agreed
//!   to is bound to it.
//! - [`lock`]: `<data>/mods/installed.toml`, the one record of what is
//!   installed, from where, and what the user agreed to. Written atomically;
//!   keys this version doesn't know are kept.
//! - [`store`]: git mods fetched into bare clones, resolved to a commit and
//!   exported read-only through a checked extractor.
//!
//! No GPUI and no daemon types: coqod's mod service (`coqod::mods`) and the
//! UI both build on this crate.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

pub mod consent;
pub mod lock;
pub mod manifest;
pub mod store;
mod time;

pub use consent::consent_sha256;
pub use lock::{Grant, Kept, KeptSource, Lock, LockError, LockSource, LockedMod, Previous};
pub use manifest::{Checked, Manifest, Permission, Problem, Severity};
pub use time::rfc3339;
