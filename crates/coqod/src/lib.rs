// SPDX-License-Identifier: Apache-2.0

//! `coqod`: the Coqo background daemon (PLAN §4.3).
//!
//! - [`auth`]: peer credentials and session tokens: who may attach.
//! - [`daemon`]: runtime directory, single-instance lock, socket, accept
//!   loop and shutdown; [`DaemonContext`] is the state services get.
//! - [`lifecycle`]: attached clients, busy guards and the idle policy.
//! - [`routes`]: **where services register their protocol routes.**
//! - [`methods`]: `daemon/status` and `daemon/shutdown`.
//! - [`mods`]: **where built-in mods are listed**; loaded and activated at
//!   startup, deactivated at shutdown.
//! - [`agents`]: daemon-owned agent sessions (`agents/*`, `sessions/*`).
//! - [`editor`]: what the user's editor windows show (`editor/*`): the
//!   context UI windows publish, and reveal requests for them.
//! - [`editor_mcp`]: the `coqo-editor` MCP server agents get (`coqod mcp`):
//!   its launch spec, one-time tokens and revocation on session close.
//! - [`mcp_tools`]: the MCP tools mods contribute (`mcp/*`), which the
//!   `coqod mcp` bridge offers next to its core tools.
//! - [`questions`]: questions and notes agents pin to code
//!   (`questions/*`), their anchors kept on the code, and the answers.
//! - [`walkthroughs`]: code walkthroughs agents publish (`walkthroughs/*`):
//!   checked, anchored, stored locally or committed to the repository.
//! - [`skeletons`]: the skeletons agents propose before they write a
//!   change (`skeletons/*`): checked, revised, reviewed and resolved.
//! - [`threads`]: comment threads on diff lines and the pending review
//!   (`threads/*`, `review/*`), anchored to the file version a diff shows.
//! - [`terminal`]: daemon-owned PTYs (`terminal/*`).
//! - [`code_hosts`]: signing in to code hosts (`codehosts/*`: GitHub and
//!   GitHub Enterprise through the keychain, gh or the device flow;
//!   ADR 0038), and the token source the PR Inbox reads.
//! - [`secrets`]: tokens and keys in the OS keychain (`secrets/*`, daemon
//!   token only, never read back; ADR 0037).
//! - [`updates`]: the in-app updater (`update/*`) and
//!   `daemon/restartWhenIdle` (ADR 0031).
//! - [`cli`]: command-line arguments.
//! - [`commands`]: the commands mods contribute (`commands/*`), for the
//!   UI's command palette and keybindings.
//! - [`inbox`]: the PR Inbox (`inbox/*`): polls every signed-in code-host
//!   account, keeps the last snapshot, maps rows to local clones, alerts.
//! - [`git`]: `git/*`, everyday git on a root's repository, from the
//!   `coqo.git` mod, and `git/changes`.
//! - [`buffers`]: replicated text buffers (`buffer/*`): open, edit, save,
//!   disk changes and the unsaved-edit journal.
//! - [`syntax`]: symbols, outline and folding of open buffers
//!   (`syntax/*`, tree-sitter via `coqo-syntax`).
//! - [`intellisense`]: the ⚡ bolt (`intellisense/*`): which languages'
//!   servers run per workspace, and the agent policy for waking them.
//! - [`lsp`]: language servers (`lsp/*`, `coqo-lsp-client`): navigation,
//!   completion, diagnostics and refactorings, fed by the open buffers.
//! - [`workspace`]: workspaces (folder roots), their persisted state, and
//!   file-system access with live change events.
//! - [`file_ops`]: the file tree's create, rename and delete (`fs/create`,
//!   `fs/rename`, `fs/delete`); open buffers follow a rename.
//! - [`path_moves`]: everything else keyed by a path (questions, review
//!   threads, walkthroughs, the editor context) follows a rename too.
//! - [`worktree_activity`]: which other worktrees of its project a
//!   session's tool calls work in (a subagent's `.claude/worktrees/…`).
//! - [`search`]: project search and replace (`search/*`), from the
//!   `coqo.search` mod; open buffers are searched and edited in place.
//!
//! Clients reach the daemon through `coqo-client`, never this crate.

pub mod agents;
pub mod ai_review;
pub mod alerts;
pub mod auth;
pub mod buffers;
pub mod cli;
pub mod code_hosts;
pub mod commands;
pub mod daemon;
pub mod editor;
pub mod editor_mcp;
pub mod file_ops;
pub mod git;
pub mod inbox;
pub mod intellisense;
pub mod langservers;
pub mod lifecycle;
pub mod lsp;
pub mod lsp_tools;
pub mod mcp_tools;
pub mod methods;
pub mod mods;
pub mod path_moves;
pub mod pr_attach;
pub mod pr_view;
pub mod pr_walkthrough;
pub mod pr_worktree;
pub mod provenance;
pub mod questions;
pub mod routes;
pub mod search;
pub mod secrets;
pub mod settings;
pub mod skeleton_mode;
pub mod skeletons;
pub mod symbols;
pub mod syntax;
pub mod terminal;
pub mod threads;
pub mod updates;
pub mod walkthroughs;
pub mod workspace;
pub mod worktree_activity;

pub use daemon::DaemonContext;
pub use lifecycle::{Activity, BusyGuard, IdlePhase, IdlePolicy};
