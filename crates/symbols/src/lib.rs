// SPDX-License-Identifier: Apache-2.0

//! Coqo's workspace symbol index: what "go to symbol", the agents'
//! `find_symbol` and navigation with the ⚡ bolt off stand on (PLAN §7.1.1,
//! ADR 0043).
//!
//! - **Files** ([`FileSymbols`]): the definitions of one file, from the
//!   syntax layer's tags queries (`coqo-syntax`), stored compactly: names,
//!   kinds, container paths and positions. Only code languages are indexed
//!   ([`INDEXED_LANGUAGES`]).
//! - **The index** ([`SymbolIndex`]): every indexed file of a workspace
//!   with the stamp it was read at, and an immutable [`Snapshot`] for
//!   searches. The daemon builds and updates it; this crate does no I/O
//!   but [`persist`].
//! - **Search** ([`search()`]): fuzzy, ranked, filtered by kind and path,
//!   with open buffers' symbols laid over the files they replace.
//! - **Navigation** ([`nav`]): the approximate definition and references of
//!   the identifier at a position, by name, scope and import heuristics.
//! - **Signatures** ([`signature()`]): a definition's declaration without its
//!   body, whitespace normalised, computed on demand (#1271).
//! - **Persistence** ([`persist`]): the index on disk, so a restart is warm.
//!
//! Positions are 0-based lines and characters (Unicode scalar values), as
//! in the editor protocol.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

pub mod changemap;
mod file;
mod fuzzy;
mod index;
mod lang;
pub mod nav;
pub mod persist;
mod resolve;
mod search;
mod signature;
mod web;

pub use file::{
    Arity, FileSymbols, FileSymbolsBuilder, INDEXED_LANGUAGES, Import, LineStarts, MAX_FILE_BYTES,
    MAX_SYMBOLS_PER_FILE, Pos, SymbolRef, family, indexed_language, is_indexed, is_searchable,
    kind_bit,
};
pub use fuzzy::{Matcher, Pattern};
pub use index::{Entry, FileKey, Listing, Snapshot, Stamp, SymbolIndex};
pub use search::{Hit, PathFilter, SearchOutcome, SearchQuery, exact, rescore, search};
pub use signature::{definition, signature, signatures};
