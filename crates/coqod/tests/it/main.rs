// SPDX-License-Identifier: Apache-2.0

//! coqod's integration tests, in one test binary (#739). Each file under
//! `tests/` used to be its own binary, and each linked the whole daemon: a
//! build linked a dozen binaries of hundreds of MB. Run one module with
//! `cargo test -p coqod --test it lifecycle::`.
//!
//! Three stay binaries of their own:
//! - `code_hosts_logs` and `secrets_logs` install the process-wide tracing
//!   subscriber;
//! - `real_servers` is opt-in (`#[ignore]`) and documented under that name
//!   in docs/testing.md.

mod agent_terminals;
mod change_map_lsp;
mod home;
mod home_real_claude;
mod intellisense;
mod lifecycle;
mod lsp;
mod lsp_tools;
mod mcp;
mod mods;
mod orchestrator_plain;
mod provenance;
mod real_codex;
mod run;
mod security;
mod spawn_race;
mod symbols_lsp;
mod version;
