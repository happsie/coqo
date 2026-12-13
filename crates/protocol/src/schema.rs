// SPDX-License-Identifier: Apache-2.0

//! Generates the checked-in schema files under `protocol/` from the Rust
//! types, and fails if they are out of date.
//!
//! - `protocol/schema/coqo-protocol.schema.json`: JSON Schema (2020-12) of
//!   every method's params and result, plus a method table.
//! - `protocol/ts/coqo-protocol.ts`: TypeScript types and a typed method map
//!   derived from that schema, a stub for tooling and future clients.
//! - `protocol/schema/walkthrough.schema.json`: JSON Schema of a walkthrough
//!   draft, what agents publish (`publish_walkthrough`, PLAN §7.6).
//! - `protocol/schema/skeleton.schema.json`: JSON Schema of a skeleton draft,
//!   what agents propose (`propose_skeleton`, PLAN §7.11): the map of ADR
//!   0064.
//! - `protocol/schema/coqo-mod.schema.json`, `protocol/ts/coqo-mod.ts`: what
//!   a mod sends and receives (ADR 0055).
//! - `protocol/md/coqo-mod.md`: the same in brief, served to agents as
//!   `coqo://mods/protocol.md` (`crate::modref`).
//!
//! Regenerate with `COQO_BLESS=1 cargo test -p coqo-protocol schema`.

use std::fmt::Write as _;
use std::path::PathBuf;

use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, SchemaGenerator};
use serde_json::{Map, Value, json};

use crate::daemon;
use crate::handshake::{IncompatibleProtocol, PROTOCOL_VERSION};
use crate::message::{ErrorObject, codes};
use crate::method::{Method, NotificationMethod, Topic, builtin};
use crate::methods::{
    self, agents, alerts, buffer, codehosts, editor, fs, git, inbox, intellisense, langservers,
    lsp, mcp, mods, pr_walkthrough, pr_worktree, prs, questions, run, scratch, search, secrets,
    settings, skeletons, symbols, syntax, terminal, themes, threads, update, walkthroughs,
    workspace,
};
use crate::subscription::ResumeGap;

struct Entry {
    name: &'static str,
    kind: &'static str,
    direction: &'static str,
    doc: &'static str,
    params: Value,
    result: Option<Value>,
}

fn request<M: Method>(g: &mut SchemaGenerator, direction: &'static str, doc: &'static str) -> Entry
where
    M::Params: JsonSchema,
    M::Result: JsonSchema,
{
    Entry {
        name: M::NAME,
        kind: "request",
        direction,
        doc,
        params: g.subschema_for::<M::Params>().to_value(),
        result: Some(g.subschema_for::<M::Result>().to_value()),
    }
}

fn notification<N: NotificationMethod>(
    g: &mut SchemaGenerator,
    direction: &'static str,
    doc: &'static str,
) -> Entry
where
    N::Params: JsonSchema,
{
    Entry {
        name: N::NAME,
        kind: "notification",
        direction,
        doc,
        params: g.subschema_for::<N::Params>().to_value(),
        result: None,
    }
}

fn topic<T: Topic>(g: &mut SchemaGenerator, doc: &'static str) -> Entry
where
    T::Params: JsonSchema,
    T::Event: JsonSchema,
{
    Entry {
        name: T::NAME,
        kind: "topic",
        direction: "server→client",
        doc,
        params: g.subschema_for::<T::Params>().to_value(),
        result: Some(g.subschema_for::<T::Event>().to_value()),
    }
}

fn entries(g: &mut SchemaGenerator) -> Vec<Entry> {
    // Types that only appear in error `data`; registered so they are documented.
    g.subschema_for::<ErrorObject>();
    g.subschema_for::<IncompatibleProtocol>();
    g.subschema_for::<ResumeGap>();
    g.subschema_for::<fs::FileTooLarge>();
    g.subschema_for::<prs::RateLimited>();
    g.subschema_for::<walkthroughs::WalkthroughProblems>();
    g.subschema_for::<skeletons::SkeletonProblems>();
    g.subschema_for::<skeletons::ReviewGaps>();
    g.subschema_for::<mods::ModProblems>();
    vec![
        request::<builtin::Hello>(
            g,
            "client→server",
            "Handshake. Always the first request, always JSON.",
        ),
        request::<builtin::Subscribe>(g, "client→server", "Start a subscription to a topic."),
        request::<builtin::Unsubscribe>(
            g,
            "client→server",
            "Stop a subscription. Result is true if it existed.",
        ),
        notification::<builtin::Event>(g, "server→client", "One event of a subscription."),
        notification::<builtin::SubscriptionEnded>(
            g,
            "server→client",
            "The server ended a subscription, with an error if abnormal.",
        ),
        request::<daemon::Status>(
            g,
            "client→server",
            "Daemon version, pid, uptime, attached clients, busy work and idle policy.",
        ),
        request::<daemon::Shutdown>(
            g,
            "client→server",
            "Stop the daemon. Refused while work is busy unless `force` is set.",
        ),
        request::<daemon::RestartWhenIdle>(
            g,
            "client→server",
            "Exit once no agent turn runs (or now), so the next client starts the installed daemon.",
        ),
        request::<update::Status>(g, "client→server", "Where the in-app updater is."),
        request::<update::Check>(
            g,
            "client→server",
            "Check GitHub Releases now; download and verify a newer release.",
        ),
        request::<update::Install>(
            g,
            "client→server",
            "Swap the verified release in and restart the daemon once agents are idle.",
        ),
        request::<themes::Download>(
            g,
            "client→server",
            "Fetch a theme file shared on the web (https only, at most 256 KiB of text).",
        ),
        request::<workspace::Open>(
            g,
            "client→server",
            "Open (creating if needed) the workspace for a folder, or reopen one by id.",
        ),
        request::<workspace::List>(
            g,
            "client→server",
            "Every known workspace, with the event-log seq the snapshot reflects.",
        ),
        request::<workspace::Get>(g, "client→server", "One workspace."),
        request::<workspace::Close>(
            g,
            "client→server",
            "Close a workspace (stops its watchers).",
        ),
        request::<workspace::Remove>(
            g,
            "client→server",
            "Forget a workspace and its daemon-side data. Result is true if it existed.",
        ),
        request::<workspace::AddRoot>(g, "client→server", "Add a folder root to a workspace."),
        request::<workspace::RemoveRoot>(
            g,
            "client→server",
            "Remove a folder root from a workspace.",
        ),
        request::<workspace::Rename>(g, "client→server", "Rename a workspace."),
        request::<workspace::SetAppearance>(
            g,
            "client→server",
            "Set the colour and icon of a workspace's rail button (every client follows the Changed event).",
        ),
        request::<workspace::Reorder>(
            g,
            "client→server",
            "Set the workspace rail's order (every client follows the Changed events).",
        ),
        request::<workspace::GetState>(
            g,
            "client→server",
            "A workspace's persisted state document (tabs, layout, settings overrides).",
        ),
        request::<workspace::SetState>(
            g,
            "client→server",
            "Set (or, with null, remove) one workspace state entry.",
        ),
        topic::<workspace::Events>(
            g,
            "Workspace changes, from the persistent event log (resumable with since).",
        ),
        topic::<workspace::Lifecycle>(
            g,
            "Workspaces opening, closing, changing and being removed, without their state (what a mod may follow).",
        ),
        request::<fs::ListDir>(g, "client→server", "List a directory in a workspace root."),
        request::<fs::Stat>(
            g,
            "client→server",
            "Metadata of one path in a workspace root.",
        ),
        request::<fs::ReadFile>(
            g,
            "client→server",
            "Read a file in a workspace root, up to a size limit.",
        ),
        request::<fs::Create>(
            g,
            "client→server",
            "Create an empty file or a folder in a workspace root (daemon token only).",
        ),
        request::<fs::Rename>(
            g,
            "client→server",
            "Rename or move an entry within a workspace root; open buffers follow it (daemon token only).",
        ),
        request::<fs::CopyEntry>(
            g,
            "client→server",
            "Copy a file or folder within a workspace root, naming the copy ' copy', ' copy 2' where the name is taken (daemon token only).",
        ),
        request::<fs::Delete>(
            g,
            "client→server",
            "Move an entry to the OS trash, or delete it for good with permanent (daemon token only).",
        ),
        request::<fs::Restore>(
            g,
            "client→server",
            "Bring back an entry fs/delete deleted, from the OS trash or Coqo's copy (daemon token only).",
        ),
        request::<fs::Find>(
            g,
            "client→server",
            "Fuzzy-find files in an open workspace from the daemon's file index (daemon token only).",
        ),
        topic::<fs::Changes>(
            g,
            "Debounced file-system changes in an open workspace (live only).",
        ),
        request::<agents::Providers>(
            g,
            "client→server",
            "Every agent provider, with whether it is available.",
        ),
        request::<agents::RunAction>(
            g,
            "client→server",
            "Run a provider's daemon action at the user's request: a setup action (such as installing its adapter), or a row's action from agents/tools with its target.",
        ),
        request::<agents::Tools>(
            g,
            "client→server",
            "A provider's MCP servers and plugins in a workspace, with their actions (null lists: not reported).",
        ),
        request::<agents::ChatCommand>(
            g,
            "client→server",
            "Send a provider action's chat command as a prompt to the workspace's open chats of that provider (marked from: settings).",
        ),
        request::<agents::List>(
            g,
            "client→server",
            "Agent sessions, with the sessions/changes seq the list reflects.",
        ),
        request::<agents::Get>(
            g,
            "client→server",
            "One session's folded state and the seq of its last update.",
        ),
        request::<agents::Create>(
            g,
            "client→server",
            "Start an agent session with a provider.",
        ),
        request::<agents::Prompt>(
            g,
            "client→server",
            "Start a turn; it runs in the daemon and streams on sessions/updates.",
        ),
        request::<agents::ImageData>(
            g,
            "client→server",
            "The bytes of an image a prompt carried, by its coqo-blob: hash.",
        ),
        request::<agents::Cancel>(
            g,
            "client→server",
            "Cancel the running turn. Result is true if one was running.",
        ),
        request::<agents::RespondPermission>(
            g,
            "client→server",
            "Answer a pending permission request.",
        ),
        request::<agents::SetMode>(g, "client→server", "Switch a session's mode."),
        request::<agents::SetSkeletonMode>(
            g,
            "client→server",
            "Set (or clear) a session's own skeleton mode: always, auto or never.",
        ),
        request::<agents::SetWalkthroughMode>(
            g,
            "client→server",
            "Set (or clear) a session's own walkthrough mode: always, auto or never.",
        ),
        request::<agents::SetConfigOption>(
            g,
            "client→server",
            "Change one of a session's config options (model, effort, a toggle, …).",
        ),
        request::<agents::SetStatus>(
            g,
            "client→server",
            "The agent's status line, progress and claimed state (session tokens: own session).",
        ),
        request::<agents::Rename>(
            g,
            "client→server",
            "Give a session the user's title (kept across restarts; the agent's title no longer replaces it).",
        ),
        request::<agents::Reopen>(
            g,
            "client→server",
            "Reopen a closed session; its next prompt resumes the agent's session.",
        ),
        request::<agents::Retry>(
            g,
            "client→server",
            "Send the session's last prompt again, as a new turn.",
        ),
        request::<agents::OpenInTerminal>(
            g,
            "client→server",
            "Move a session to its agent's own CLI in a daemon terminal, between turns.",
        ),
        request::<agents::BackToChat>(
            g,
            "client→server",
            "Bring a session that runs in its agent's CLI back to the chat.",
        ),
        request::<agents::Close>(
            g,
            "client→server",
            "End a session; its transcript stays readable. Result is true if it was open.",
        ),
        request::<agents::PermissionRules>(
            g,
            "client→server",
            "A workspace's permission rules (auto-approve and auto-reject), oldest first.",
        ),
        request::<agents::DeletePermissionRule>(
            g,
            "client→server",
            "Delete a permission rule. Result is true if it existed.",
        ),
        request::<agents::ChangedBy>(
            g,
            "client→server",
            "Which agent sessions last changed files of a workspace, most recent first (with each one's title and provider).",
        ),
        request::<agents::ChangedSince>(
            g,
            "client→server",
            "How many files agent sessions changed since a time (every workspace, or one), in all and by session.",
        ),
        topic::<agents::Updates>(
            g,
            "One session's persisted transcript (resumable with since; seqs per session).",
        ),
        topic::<agents::Changes>(
            g,
            "The latest info of each session whose state, title or mode changed (resumable).",
        ),
        request::<buffer::Open>(
            g,
            "client→server",
            "Open (or join) the buffer of a file: text, rev and a replica id.",
        ),
        notification::<buffer::Edit>(
            g,
            "client→server",
            "A replica's change against base_rev; acknowledged by its own buffer/changes event.",
        ),
        notification::<buffer::EditRejected>(
            g,
            "server→client",
            "A buffer/edit the daemon could not apply; reopen the buffer.",
        ),
        topic::<buffer::Changes>(
            g,
            "Every committed change of a buffer; seq is the buffer rev (resumable with since).",
        ),
        request::<buffer::RevertChange>(
            g,
            "client→server",
            "Undo one change (typically an agent's), transformed past later changes.",
        ),
        request::<buffer::Save>(
            g,
            "client→server",
            "Write the buffer to its file atomically.",
        ),
        request::<buffer::Close>(
            g,
            "client→server",
            "A replica is done with a buffer; it unloads once unsubscribed.",
        ),
        request::<syntax::Symbols>(
            g,
            "client→server",
            "Every symbol of an open buffer (tree-sitter tags), flat, with container paths.",
        ),
        request::<syntax::Outline>(
            g,
            "client→server",
            "The symbols of an open buffer as a tree.",
        ),
        request::<syntax::Folding>(
            g,
            "client→server",
            "The foldable line ranges of an open buffer.",
        ),
        request::<lsp::Servers>(
            g,
            "client→server",
            "Every language server Coqo knows, how it would run, and its instances in the workspace.",
        ),
        request::<lsp::Start>(
            g,
            "client→server",
            "Run a language server in the workspace (the bolt switched on).",
        ),
        request::<lsp::Stop>(
            g,
            "client→server",
            "Shut a language server down in the workspace (the bolt switched off).",
        ),
        request::<lsp::Definition>(
            g,
            "client→server",
            "Where the symbol at a position is defined.",
        ),
        request::<lsp::Declaration>(
            g,
            "client→server",
            "Where the symbol at a position is declared.",
        ),
        request::<lsp::TypeDefinition>(
            g,
            "client→server",
            "Where the type of the symbol at a position is defined.",
        ),
        request::<lsp::Implementation>(
            g,
            "client→server",
            "Implementations and overrides of the symbol at a position.",
        ),
        request::<lsp::References>(g, "client→server", "Every use of the symbol at a position."),
        request::<lsp::Highlights>(
            g,
            "client→server",
            "The symbol's occurrences in its document.",
        ),
        request::<lsp::DocumentSymbols>(
            g,
            "client→server",
            "A document's outline, from its language servers.",
        ),
        request::<lsp::WorkspaceSymbols>(
            g,
            "client→server",
            "Symbols matching a query, from every running server of the workspace.",
        ),
        request::<lsp::PrepareTypeHierarchy>(
            g,
            "client→server",
            "The type at a position, to expand into a type hierarchy.",
        ),
        request::<lsp::Supertypes>(
            g,
            "client→server",
            "The types a hierarchy item extends or implements.",
        ),
        request::<lsp::Subtypes>(
            g,
            "client→server",
            "The types extending or implementing a hierarchy item.",
        ),
        request::<lsp::PrepareCallHierarchy>(
            g,
            "client→server",
            "The callable at a position, to expand into a call hierarchy.",
        ),
        request::<lsp::IncomingCalls>(g, "client→server", "Who calls a hierarchy item."),
        request::<lsp::OutgoingCalls>(g, "client→server", "What a hierarchy item calls."),
        request::<lsp::NavigateOutside>(
            g,
            "client→server",
            "Navigation from a document outside the workspace, asked of the server that showed it.",
        ),
        request::<lsp::VirtualDocument>(
            g,
            "client→server",
            "The read-only text of a virtual location (a class in a jar, decompiled sources).",
        ),
        request::<lsp::HoverInfo>(
            g,
            "client→server",
            "What the servers say about the symbol at a position.",
        ),
        request::<lsp::SignatureHelpInfo>(
            g,
            "client→server",
            "The signature of the call being typed.",
        ),
        request::<lsp::Completion>(g, "client→server", "Completions at the cursor."),
        request::<lsp::ResolveCompletion>(
            g,
            "client→server",
            "A completion's lazily computed details.",
        ),
        request::<lsp::PrepareRename>(
            g,
            "client→server",
            "Whether, and what, can be renamed at a position.",
        ),
        request::<lsp::Rename>(
            g,
            "client→server",
            "Rename a symbol everywhere, optionally applying the edit through the buffers.",
        ),
        request::<lsp::CodeActions>(g, "client→server", "Fixes and refactorings for a range."),
        request::<lsp::ApplyCodeAction>(
            g,
            "client→server",
            "Apply a code action: its edit, then its command.",
        ),
        request::<lsp::InlayHints>(g, "client→server", "Inline hints for a range."),
        request::<lsp::SemanticTokens>(
            g,
            "client→server",
            "Semantic classification of a document or range.",
        ),
        request::<lsp::Format>(
            g,
            "client→server",
            "Format a document or range, optionally applying it.",
        ),
        request::<lsp::Diagnostics>(g, "client→server", "A document's diagnostics now."),
        topic::<lsp::Events>(
            g,
            "Language servers' state, progress, messages and pushed diagnostics in a workspace.",
        ),
        request::<intellisense::List>(
            g,
            "client→server",
            "The ⚡ bolt's languages in a workspace: on or off and why, their server's state and memory (starts what should be on).",
        ),
        request::<intellisense::Set>(
            g,
            "client→server",
            "Switch a language's server on or off in a workspace, and remember it.",
        ),
        request::<intellisense::Install>(
            g,
            "client→server",
            "Install a language's missing server, in the background (fails when Coqo can't install it here).",
        ),
        request::<intellisense::Answer>(
            g,
            "client→server",
            "Answer the one-click question a language's row asks (trust a Gradle wrapper); its server restarts.",
        ),
        topic::<intellisense::Changes>(
            g,
            "A workspace's bolt languages changed; list them again (live only).",
        ),
        request::<langservers::List>(
            g,
            "client→server",
            "Every language server: what runs it (the user's or Coqo's), Coqo's installs, updates and what an install fetches.",
        ),
        request::<langservers::Install>(
            g,
            "client→server",
            "Install or update a server to its pinned version under Coqo's data folder, in the background.",
        ),
        request::<langservers::Cancel>(g, "client→server", "Stop a running server install."),
        request::<langservers::Remove>(g, "client→server", "Delete Coqo's installs of a server."),
        request::<langservers::Rollback>(
            g,
            "client→server",
            "Use the previous version of a server Coqo kept.",
        ),
        topic::<langservers::Changes>(
            g,
            "A server's install changed (progress, finished, removed); list again (live only).",
        ),
        request::<terminal::Spawn>(
            g,
            "client→server",
            "Start a program (or the login shell) in a new daemon-owned PTY.",
        ),
        request::<terminal::List>(g, "client→server", "Every terminal, running or exited."),
        request::<terminal::Snapshot>(
            g,
            "client→server",
            "A terminal's screen and the terminal/output seq it reflects.",
        ),
        request::<terminal::Input>(
            g,
            "client→server",
            "Write to a terminal's PTY. Send the next one after this one's response.",
        ),
        request::<terminal::Resize>(g, "client→server", "Resize a terminal, in cells."),
        request::<terminal::Scroll>(
            g,
            "client→server",
            "Move a terminal's viewport through its scrollback.",
        ),
        request::<terminal::Close>(
            g,
            "client→server",
            "Kill a terminal's process group and forget it. True if it existed.",
        ),
        topic::<terminal::Output>(
            g,
            "A terminal's changed rows (batched at ~60 Hz), title, cwd and exit.",
        ),
        notification::<editor::PublishContext>(
            g,
            "client→server",
            "A UI window's editor context (tabs, selections, visible lines) for its workspace.",
        ),
        request::<editor::GetContext>(
            g,
            "client→server",
            "What the windows showing a workspace have open, focused window first.",
        ),
        request::<editor::Reveal>(
            g,
            "client→server",
            "Ask the UI to open a file and select a range.",
        ),
        topic::<editor::Reveals>(g, "Reveal requests for UIs to act on (live only)."),
        request::<mcp::Tools>(
            g,
            "client→server",
            "The MCP tools the daemon runs, as the coqo-editor bridge offers them.",
        ),
        request::<mcp::Call>(
            g,
            "client→server",
            "Call one of the daemon's MCP tools for an agent session.",
        ),
        topic::<mcp::ToolsChanged>(
            g,
            "The daemon's MCP tools changed; list them again (live only).",
        ),
        request::<questions::List>(
            g,
            "client→server",
            "A workspace's questions and notes, anchors resolved now, with the changes seq.",
        ),
        request::<questions::Get>(g, "client→server", "One question, anchors resolved now."),
        request::<questions::Answer>(g, "client→server", "Answer an open question."),
        request::<questions::Dismiss>(
            g,
            "client→server",
            "Close a question without an answer, or a note.",
        ),
        request::<questions::Ask>(
            g,
            "client→server",
            "The user asks an agent session about code: a thread pinned to it.",
        ),
        request::<questions::Reply>(
            g,
            "client→server",
            "A follow-up in a thread the user started.",
        ),
        request::<questions::Create>(
            g,
            "client→server",
            "An agent asks a question or adds a note pinned to code.",
        ),
        topic::<questions::Changes>(
            g,
            "Questions whose state changed, as their latest state (resumable).",
        ),
        topic::<questions::Watch>(
            g,
            "One question for the agent that asked: its state now, then every change.",
        ),
        request::<git::Status>(
            g,
            "client→server",
            "A root's repository: branch and changed paths.",
        ),
        request::<git::Untracked>(
            g,
            "client→server",
            "The files of one untracked folder, listed on demand.",
        ),
        request::<git::Ignore>(
            g,
            "client→server",
            "Add an untracked folder to the repository's .gitignore.",
        ),
        request::<git::Diff>(
            g,
            "client→server",
            "One file's hunks between two sides (work tree, index, a revision).",
        ),
        request::<git::DiffFiles>(
            g,
            "client→server",
            "The files that differ between two sides, with line counts.",
        ),
        request::<git::Stage>(
            g,
            "client→server",
            "Stage whole files, or chosen lines of one file.",
        ),
        request::<git::Unstage>(
            g,
            "client→server",
            "Unstage whole files, or chosen lines of one file.",
        ),
        request::<git::Discard>(
            g,
            "client→server",
            "Throw away unstaged changes: files or lines back to the index version, untracked files to the trash.",
        ),
        request::<git::Commit>(g, "client→server", "Commit what is staged, or amend."),
        request::<git::Branches>(g, "client→server", "Local and remote branches."),
        request::<git::SwitchBranch>(g, "client→server", "Switch to a branch."),
        request::<git::CreateBranch>(
            g,
            "client→server",
            "Create a branch, and optionally switch to it.",
        ),
        request::<git::StashList>(g, "client→server", "The stash, newest first."),
        request::<git::StashPush>(g, "client→server", "Stash the changes."),
        request::<git::StashPop>(g, "client→server", "Apply a stash and drop it."),
        request::<git::StashApply>(g, "client→server", "Apply a stash and keep it."),
        request::<git::StashDrop>(g, "client→server", "Drop a stash."),
        request::<git::Blame>(
            g,
            "client→server",
            "Which commit last changed each line of a file.",
        ),
        request::<git::CommitDetails>(
            g,
            "client→server",
            "One commit in full: message, author, committer, parents, refs.",
        ),
        request::<git::Log>(
            g,
            "client→server",
            "Commits newest first, a page at a time, with graph lanes.",
        ),
        request::<git::Fetch>(
            g,
            "client→server",
            "Fetch from the current branch's remote (or all), with the user's git; never prompts.",
        ),
        request::<git::Pull>(
            g,
            "client→server",
            "Pull the current branch: fast-forward only unless a mode says rebase or merge.",
        ),
        request::<git::Push>(
            g,
            "client→server",
            "Push the current branch (-u when it has no upstream); never forced.",
        ),
        request::<git::CloneRepo>(
            g,
            "client→server",
            "Clone a repository into a new folder with the user's git; never prompts.",
        ),
        request::<git::Worktrees>(
            g,
            "client→server",
            "Every worktree of a root's repository, with its branch and change count.",
        ),
        request::<git::AddWorktree>(
            g,
            "client→server",
            "Check a branch out in a new worktree and open a workspace on it.",
        ),
        request::<git::RemoveWorktree>(
            g,
            "client→server",
            "Remove a worktree (never forced, never the main one) and forget its workspaces.",
        ),
        topic::<git::Changes>(
            g,
            "A root's repository may have changed: work tree, index, HEAD, refs or stash (live only).",
        ),
        request::<alerts::List>(
            g,
            "client→server",
            "The alerts not dismissed, newest first, with the changes seq.",
        ),
        request::<alerts::MarkRead>(
            g,
            "client→server",
            "Mark alerts (or an agent session's) read.",
        ),
        request::<alerts::Dismiss>(g, "client→server", "Hide alerts."),
        request::<alerts::DismissAll>(g, "client→server", "Hide every alert, or a workspace's."),
        request::<alerts::GetSettings>(
            g,
            "client→server",
            "Do-not-disturb and the alert sources, muted or not.",
        ),
        request::<alerts::SetSettings>(
            g,
            "client→server",
            "Change do-not-disturb or mute sources.",
        ),
        topic::<alerts::Changes>(
            g,
            "Alerts whose state changed, as their latest state (resumable).",
        ),
        request::<walkthroughs::List>(
            g,
            "client→server",
            "A workspace's walkthroughs, newest first.",
        ),
        request::<walkthroughs::Get>(
            g,
            "client→server",
            "One walkthrough, anchors resolved against the files as they are now.",
        ),
        request::<walkthroughs::Delete>(
            g,
            "client→server",
            "Forget a walkthrough (and optionally its committed file).",
        ),
        request::<walkthroughs::SetStepState>(
            g,
            "client→server",
            "Mark a step unread, understood or with a question.",
        ),
        request::<walkthroughs::Create>(
            g,
            "client→server",
            "An agent publishes a walkthrough; every problem of a bad draft is reported at once.",
        ),
        topic::<walkthroughs::Changes>(
            g,
            "Walkthroughs published, updated or deleted (live only).",
        ),
        request::<walkthroughs::GetMode>(
            g,
            "client→server",
            "The walkthrough mode in effect for a session: its own choice, else the walkthrough.mode setting.",
        ),
        topic::<walkthroughs::ModeChanged>(
            g,
            "A session's walkthrough mode or the setting changed; ask again (live only).",
        ),
        request::<threads::List>(
            g,
            "client→server",
            "A workspace's comment threads, anchors resolved now, with the changes seq.",
        ),
        request::<threads::Get>(g, "client→server", "One thread, anchors resolved now."),
        request::<threads::Create>(
            g,
            "client→server",
            "Start a thread on lines of a file version (or the whole file).",
        ),
        request::<threads::Reply>(g, "client→server", "Add the user's comment to a thread."),
        request::<threads::EditComment>(g, "client→server", "Change one of the user's comments."),
        request::<threads::DeleteComment>(
            g,
            "client→server",
            "Delete one of the user's comments; an empty thread goes with it.",
        ),
        request::<threads::Resolve>(g, "client→server", "Mark a thread resolved."),
        request::<threads::Reopen>(g, "client→server", "Open a resolved thread again."),
        request::<threads::Pending>(
            g,
            "client→server",
            "The user's pending review: the comments not sent yet.",
        ),
        request::<threads::Discard>(g, "client→server", "Delete the pending review's comments."),
        request::<threads::SendReview>(
            g,
            "client→server",
            "Send the pending review to an agent session in one prompt, then clear pending.",
        ),
        request::<threads::AgentReply>(
            g,
            "client→server",
            "An agent session replies in a review thread of its workspace, optionally resolving it.",
        ),
        topic::<threads::Changes>(
            g,
            "Threads whose state changed, as their latest state, and deleted ones (resumable).",
        ),
        topic::<search::Run>(
            g,
            "Search a workspace: batches of files with matches as they are searched, then a summary; unsubscribe to cancel.",
        ),
        request::<search::Replace>(
            g,
            "client→server",
            "Replace a search's matches in chosen files: open buffers are edited, other files written.",
        ),
        request::<symbols::Search>(
            g,
            "client→server",
            "Definitions across a workspace by fuzzy name (the tree-sitter symbol index), with kind and path filters.",
        ),
        request::<symbols::DefinitionAt>(
            g,
            "client→server",
            "The approximate definition of the identifier at a position, with no language server.",
        ),
        request::<symbols::ReferencesAt>(
            g,
            "client→server",
            "The approximate references of the identifier at a position, with no language server.",
        ),
        request::<codehosts::List>(
            g,
            "client→server",
            "The code host providers and every host: who is signed in, from where (Coqo's keychain or gh), scopes, problems.",
        ),
        request::<codehosts::Add>(
            g,
            "client→server",
            "Add a code host (a GitHub Enterprise Server) by its address.",
        ),
        request::<codehosts::Remove>(
            g,
            "client→server",
            "Remove a code host and Coqo's token for it.",
        ),
        request::<codehosts::SignIn>(
            g,
            "client→server",
            "Start the OAuth device flow for a host: the code to enter; the daemon waits for the approval.",
        ),
        request::<codehosts::CancelSignIn>(g, "client→server", "Stop a host's device flow."),
        request::<codehosts::SetToken>(
            g,
            "client→server",
            "Check a pasted personal access token with its host and keep it in the keychain.",
        ),
        request::<codehosts::UseGh>(
            g,
            "client→server",
            "Use gh's login for a host, forgetting Coqo's own token for it.",
        ),
        request::<codehosts::SignOut>(
            g,
            "client→server",
            "Forget Coqo's token for a host and stop using gh's; gh stays logged in.",
        ),
        topic::<codehosts::Changes>(g, "Code hosts or sign-ins changed; list again (live only)."),
        request::<inbox::Get>(
            g,
            "client→server",
            "The PR Inbox as last polled: each code-host account's state and the sections' rows.",
        ),
        request::<inbox::Refresh>(
            g,
            "client→server",
            "Poll the code-host accounts now (one, or every one) and return the inbox.",
        ),
        request::<inbox::Focus>(
            g,
            "client→server",
            "The inbox is on screen (poll faster) or not.",
        ),
        request::<inbox::MarkRead>(
            g,
            "client→server",
            "The user opened a change request: its row is read until it changes again.",
        ),
        topic::<inbox::Changes>(g, "The whole inbox each time it changes (live, resumable)."),
        request::<pr_worktree::Checkout>(
            g,
            "client→server",
            "Check a change request out locally: fetch its head and make its one worktree (idempotent). Fails with 1608 when the repository is not cloned.",
        ),
        request::<pr_worktree::LocalStateOf>(
            g,
            "client→server",
            "Where a change request's local worktree stands: none, ready, behind or dirty.",
        ),
        request::<pr_worktree::UpdateWorktree>(
            g,
            "client→server",
            "Fast-forward a change request's worktree to its new head; refused (1609) while it has work in it.",
        ),
        topic::<pr_worktree::Progress>(
            g,
            "What the daemon is doing to change requests' worktrees (live only).",
        ),
        request::<prs::Get>(
            g,
            "client→server",
            "A change request from its code host: header, description, checks, reviews, merge base and the host's capabilities.",
        ),
        request::<prs::Files>(
            g,
            "client→server",
            "The files a change request changes, without their contents.",
        ),
        request::<prs::File>(
            g,
            "client→server",
            "One file of a change request at the merge base or the head, as of the last prs/get.",
        ),
        request::<prs::Threads>(
            g,
            "client→server",
            "A change request's review threads, imported into the thread store: unified threads with their host side.",
        ),
        request::<prs::CreateThread>(
            g,
            "client→server",
            "Start a thread on a change request's line, range or file, in the user's pending review on the host (nothing is posted).",
        ),
        request::<prs::SubmitReview>(
            g,
            "client→server",
            "Submit the user's pending review with a verdict and summary: the only route that posts their review comments.",
        ),
        request::<prs::DiscardReview>(
            g,
            "client→server",
            "Throw away the user's pending review and its comments on the host.",
        ),
        request::<prs::Conversation>(
            g,
            "client→server",
            "A change request's comments and timeline events, oldest first.",
        ),
        request::<prs::Target>(
            g,
            "client→server",
            "Where a change request from a root's current branch would go: host repository, head, base, merge base, pushed or not, and any open one already there.",
        ),
        request::<prs::Create>(
            g,
            "client→server",
            "Open a change request from a root's current branch (pushed to the remote at HEAD) with a title and description.",
        ),
        request::<pr_walkthrough::FindWalkthrough>(
            g,
            "client→server",
            "A change request's walkthrough: stored in Coqo for it (outdated when its head moved), committed in it at its head, or none.",
        ),
        request::<pr_walkthrough::ImportWalkthrough>(
            g,
            "client→server",
            "Store a walkthrough committed in a change request in its local worktree's workspace, linked to it (1610 before prs/checkout).",
        ),
        request::<run::Configs>(
            g,
            "client→server",
            "A workspace's run configurations (the project's, saved in Coqo, and the repository's .coqo/run.toml), the file's problems, and its trust request while it is not trusted.",
        ),
        request::<run::Start>(
            g,
            "client→server",
            "Run a configuration in a workspace, in a daemon terminal (a running one is returned unchanged; 2902 while the shared file is not trusted).",
        ),
        request::<run::Stop>(
            g,
            "client→server",
            "Stop a run (SIGTERM, then SIGKILL after a grace period); answers once it has exited.",
        ),
        request::<run::Restart>(
            g,
            "client→server",
            "Stop a run if it runs, then start its configuration again, read afresh, in a new terminal.",
        ),
        request::<run::Clear>(g, "client→server", "Empty a run's screen and scrollback."),
        request::<run::Trust>(
            g,
            "client→server",
            "Trust a workspace's shared run configurations file in the content with the given hash, for its project.",
        ),
        request::<run::Save>(
            g,
            "client→server",
            "Add or change a run configuration of the project, in Coqo or the repository's file.",
        ),
        request::<run::Move>(
            g,
            "client→server",
            "Move a run configuration between Coqo and the repository's file.",
        ),
        request::<run::Delete>(
            g,
            "client→server",
            "Remove a run configuration saved in Coqo.",
        ),
        request::<run::Detect>(
            g,
            "client→server",
            "Run configurations the worktree's build files suggest; reads only.",
        ),
        request::<run::List>(
            g,
            "client→server",
            "Every run of every workspace, with the run/changes seq.",
        ),
        topic::<run::Changes>(g, "Runs starting, ending and going away (resumable)."),
        request::<scratch::Get>(
            g,
            "client→server",
            "A scratch file of a workspace: its title, text and language (1004 if unknown).",
        ),
        request::<scratch::Put>(
            g,
            "client→server",
            "Create a scratch file or replace its title, text and language (the UI's untitled note tabs).",
        ),
        request::<scratch::Delete>(
            g,
            "client→server",
            "Forget a scratch file: its tab was closed.",
        ),
        request::<scratch::SaveAs>(
            g,
            "client→server",
            "Write a scratch file's text to a new file in the workspace, then forget the scratch file.",
        ),
        request::<secrets::Status>(
            g,
            "client→server",
            "Which keychain the daemon uses, whether it works, and which keys are set (never their values).",
        ),
        request::<secrets::Set>(
            g,
            "client→server",
            "Store a secret in the OS keychain under a namespaced key (daemon token only).",
        ),
        request::<secrets::Delete>(
            g,
            "client→server",
            "Delete a secret from the OS keychain (daemon token only).",
        ),
        request::<mods::List>(
            g,
            "client→server",
            "Every installed mod: source, pin, state, problems, what it asks for and adds (daemon token only).",
        ),
        request::<mods::Search>(
            g,
            "client→server",
            "GitHub repositories with the topic coqo-mods matching a text, with the installed mod each is the source of. Discovery only (daemon token only).",
        ),
        topic::<mods::Changes>(
            g,
            "The installed mods or a mod's state changed; list again (live only).",
        ),
        request::<mods::Inspect>(
            g,
            "client→server",
            "What installing a mod source would do: its manifest, problems, permissions and consent hash. Runs nothing.",
        ),
        request::<mods::Install>(
            g,
            "client→server",
            "Install a mod (a local folder is recorded and run in place); turn it on when the consent hash matches.",
        ),
        request::<mods::Enable>(
            g,
            "client→server",
            "Turn a mod on with the consent hash the user saw; refused when the manifest changed since.",
        ),
        request::<mods::Disable>(g, "client→server", "Turn a mod off and stop it."),
        request::<mods::Remove>(
            g,
            "client→server",
            "Stop a mod, forget it, and delete its data unless kept.",
        ),
        request::<mods::Restart>(
            g,
            "client→server",
            "Stop a mod and start it again, reading its manifest again; clears crashed.",
        ),
        request::<mods::CheckUpdates>(
            g,
            "client→server",
            "Look at how far upstream is ahead of a git mod's pin (or every one's), now. Changes nothing installed.",
        ),
        request::<mods::UpdatePlan>(
            g,
            "client→server",
            "What updating a git mod to a commit (the upstream head by default) or rolling it back changes: the diffs, the repository check, warnings and the consent hash. Changes nothing installed.",
        ),
        request::<mods::Update>(
            g,
            "client→server",
            "Pin a git mod to a commit the user reviewed, keeping the old pin for roll back; needs the consent hash when what it runs or may do changed.",
        ),
        request::<mods::Rollback>(
            g,
            "client→server",
            "Swap a git mod's pin with its previous one; needs the consent hash only when that differs from the current grant.",
        ),
        topic::<mods::Log>(
            g,
            "A mod's log lines: the last 2,000 kept first, then each new one.",
        ),
        topic::<mods::View>(
            g,
            "A mod's tab or pane for a workspace: its state and tree, the current one first, at most one update per 50 ms.",
        ),
        request::<mods::Event>(
            g,
            "client→server",
            "A click, submit or change in a mod's view, for the mod; the answer may carry an action for the window.",
        ),
        request::<mods::RunCommand>(
            g,
            "client→server",
            "Run a mod's palette command; the answer may carry an action for the window.",
        ),
        request::<mods::SetSecretSetting>(
            g,
            "client→server",
            "Put a value for a mod's secret setting into the OS keychain; nothing reads it back (daemon token only).",
        ),
        request::<mods::ClearSecretSetting>(
            g,
            "client→server",
            "Remove a mod's secret setting from the OS keychain (daemon token only).",
        ),
        topic::<mods::StatusItems>(
            g,
            "What the running mods' status items show: the current set first, then each change, at most one per 50 ms.",
        ),
        topic::<mods::Proposals>(
            g,
            "The edits mods proposed that wait for the user, the current list first, then the whole list after each change.",
        ),
        request::<mods::Proposal>(
            g,
            "client→server",
            "One proposed edit: each file's text now and as proposed while it is open, or its outcome.",
        ),
        request::<mods::ResolveProposal>(
            g,
            "client→server",
            "Accept (write every file, or nothing when one changed since) or reject a proposed edit; the mod hears the outcome.",
        ),
        request::<settings::Get>(
            g,
            "client→server",
            "The settings schema (sections and fields), the user's file and workspaces' files.",
        ),
        request::<settings::Set>(
            g,
            "client→server",
            "Write one setting to the user's or a workspace's settings.toml, keeping comments.",
        ),
        topic::<settings::Changes>(
            g,
            "The settings changed (a file, a write, the schema); get them again (live only).",
        ),
        request::<skeletons::List>(
            g,
            "client→server",
            "A workspace's skeletons, newest first: each one's latest revision, or every revision.",
        ),
        request::<skeletons::Get>(g, "client→server", "One skeleton revision, as stored."),
        request::<skeletons::Approve>(
            g,
            "client→server",
            "The user approves a skeleton whose decisions are answered: the session leaves plan mode before the agent hears of it; nothing is written, the outcome carries the approved record.",
        ),
        request::<skeletons::SendBack>(
            g,
            "client→server",
            "The user sends a skeleton back with a note and its pending feedback items; nothing is written.",
        ),
        request::<skeletons::Feedback>(
            g,
            "client→server",
            "The user comments on, edits or removes a part of a skeleton under review, or changes or discards an item not sent yet.",
        ),
        request::<skeletons::Approved>(
            g,
            "client→server",
            "A session's latest approved skeleton: the agent's instructions (the MCP resource coqo://skeletons/approved).",
        ),
        request::<skeletons::RefreshGraph>(
            g,
            "client→server",
            "Compute a skeleton revision's code graph again and say how it differs from the one shown; with apply, store it (the proposed graph stays).",
        ),
        request::<skeletons::Drift>(
            g,
            "client→server",
            "How the code compares with an approved skeleton: what differs, what can't be confirmed, and the steps no walkthrough step covers. A report, never a gate.",
        ),
        request::<skeletons::Answer>(
            g,
            "client→server",
            "The user answered a decision of a skeleton under review.",
        ),
        request::<skeletons::Create>(
            g,
            "client→server",
            "An agent proposes a skeleton (its next revision); every problem of a bad draft is reported at once.",
        ),
        topic::<skeletons::Watch>(
            g,
            "An agent waits for its proposal: the revision now, then each change until it ends.",
        ),
        topic::<skeletons::Changes>(
            g,
            "Skeleton revisions proposed, reviewed or resolved (live only).",
        ),
        request::<skeletons::GetMode>(
            g,
            "client→server",
            "The skeleton mode in effect for a session: its own choice, else the skeleton.mode setting.",
        ),
        topic::<skeletons::ModeChanged>(
            g,
            "A session's skeleton mode or the setting changed; ask again (live only).",
        ),
    ]
}

fn error_codes() -> Value {
    // A list, not `json!`: one macro call this long hits the recursion limit.
    let all: &[(&str, i64)] = &[
        ("PARSE_ERROR", codes::PARSE_ERROR),
        ("INVALID_REQUEST", codes::INVALID_REQUEST),
        ("METHOD_NOT_FOUND", codes::METHOD_NOT_FOUND),
        ("INVALID_PARAMS", codes::INVALID_PARAMS),
        ("INTERNAL_ERROR", codes::INTERNAL_ERROR),
        ("INCOMPATIBLE_PROTOCOL", codes::INCOMPATIBLE_PROTOCOL),
        ("NOT_INITIALIZED", codes::NOT_INITIALIZED),
        ("RESUME_GAP", codes::RESUME_GAP),
        ("UNKNOWN_SUBSCRIPTION", codes::UNKNOWN_SUBSCRIPTION),
        ("REQUEST_CANCELLED", codes::REQUEST_CANCELLED),
        ("UNKNOWN_WORKSPACE", methods::codes::UNKNOWN_WORKSPACE),
        ("UNKNOWN_ROOT", methods::codes::UNKNOWN_ROOT),
        (
            "PATH_OUTSIDE_WORKSPACE",
            methods::codes::PATH_OUTSIDE_WORKSPACE,
        ),
        ("NOT_FOUND", methods::codes::NOT_FOUND),
        ("FILE_TOO_LARGE", methods::codes::FILE_TOO_LARGE),
        ("NOT_A_DIRECTORY", methods::codes::NOT_A_DIRECTORY),
        ("NOT_A_FILE", methods::codes::NOT_A_FILE),
        ("WORKSPACE_CLOSED", methods::codes::WORKSPACE_CLOSED),
        ("IO_ERROR", methods::codes::IO_ERROR),
        ("ALREADY_EXISTS", methods::codes::ALREADY_EXISTS),
        ("PERMISSION_DENIED", methods::codes::PERMISSION_DENIED),
        ("TRASH_FAILED", methods::codes::TRASH_FAILED),
        ("UNAUTHORIZED", codes::UNAUTHORIZED),
        ("FORBIDDEN", codes::FORBIDDEN),
        ("UNKNOWN_SESSION", methods::codes::UNKNOWN_SESSION),
        ("UNKNOWN_PROVIDER", methods::codes::UNKNOWN_PROVIDER),
        ("SESSION_BUSY", methods::codes::SESSION_BUSY),
        ("SESSION_CLOSED", methods::codes::SESSION_CLOSED),
        (
            "UNKNOWN_PERMISSION_REQUEST",
            methods::codes::UNKNOWN_PERMISSION_REQUEST,
        ),
        ("UNSUPPORTED", methods::codes::UNSUPPORTED),
        ("AUTH_REQUIRED", methods::codes::AUTH_REQUIRED),
        ("PROVIDER_ERROR", methods::codes::PROVIDER_ERROR),
        ("STORAGE_ERROR", methods::codes::STORAGE_ERROR),
        ("SESSION_ENDED", methods::codes::SESSION_ENDED),
        ("SESSION_IN_TERMINAL", methods::codes::SESSION_IN_TERMINAL),
        ("UNKNOWN_BUFFER", methods::codes::UNKNOWN_BUFFER),
        ("UNSUPPORTED_ENCODING", methods::codes::UNSUPPORTED_ENCODING),
        ("REVISION_GONE", methods::codes::REVISION_GONE),
        ("INVALID_EDIT", methods::codes::INVALID_EDIT),
        ("SAVE_CONFLICT", methods::codes::SAVE_CONFLICT),
        ("NO_SUCH_TERMINAL", methods::codes::NO_SUCH_TERMINAL),
        ("SPAWN_FAILED", methods::codes::SPAWN_FAILED),
        ("UNKNOWN_TOOL", methods::codes::UNKNOWN_TOOL),
        ("NOT_A_REPOSITORY", methods::codes::NOT_A_REPOSITORY),
        ("STALE_SELECTION", methods::codes::STALE_SELECTION),
        ("GIT_FAILED", methods::codes::GIT_FAILED),
        ("GIT_DIVERGED", methods::codes::GIT_DIVERGED),
        ("GIT_AUTH_FAILED", methods::codes::GIT_AUTH_FAILED),
        ("GIT_PUSH_REJECTED", methods::codes::GIT_PUSH_REJECTED),
        ("GIT_IN_PROGRESS", methods::codes::GIT_IN_PROGRESS),
        ("UNKNOWN_WALKTHROUGH", methods::codes::UNKNOWN_WALKTHROUGH),
        ("INVALID_WALKTHROUGH", methods::codes::INVALID_WALKTHROUGH),
        ("UNKNOWN_THREAD", methods::codes::UNKNOWN_THREAD),
        ("UNKNOWN_COMMENT", methods::codes::UNKNOWN_COMMENT),
        ("NOT_YOUR_COMMENT", methods::codes::NOT_YOUR_COMMENT),
        ("INVALID_QUERY", methods::codes::INVALID_QUERY),
        ("SEARCH_UNAVAILABLE", methods::codes::SEARCH_UNAVAILABLE),
        ("UNKNOWN_SETTING", methods::codes::UNKNOWN_SETTING),
        ("INVALID_SETTING", methods::codes::INVALID_SETTING),
        (
            "SETTINGS_FILE_INVALID",
            methods::codes::SETTINGS_FILE_INVALID,
        ),
        ("UNKNOWN_SKELETON", methods::codes::UNKNOWN_SKELETON),
        ("INVALID_SKELETON", methods::codes::INVALID_SKELETON),
        ("SKELETON_CLOSED", methods::codes::SKELETON_CLOSED),
        (
            "SKELETON_NOT_REVIEWED",
            methods::codes::SKELETON_NOT_REVIEWED,
        ),
        ("SECRETS_UNAVAILABLE", methods::codes::SECRETS_UNAVAILABLE),
        ("SECRETS_LOCKED", methods::codes::SECRETS_LOCKED),
        ("INVALID_SECRET_KEY", methods::codes::INVALID_SECRET_KEY),
        ("SECRETS_FAILED", methods::codes::SECRETS_FAILED),
        ("UNKNOWN_CODE_HOST", methods::codes::UNKNOWN_CODE_HOST),
        ("INVALID_CODE_HOST", methods::codes::INVALID_CODE_HOST),
        ("TOKEN_REJECTED", methods::codes::TOKEN_REJECTED),
        (
            "DEVICE_FLOW_UNAVAILABLE",
            methods::codes::DEVICE_FLOW_UNAVAILABLE,
        ),
        (
            "CODE_HOST_UNREACHABLE",
            methods::codes::CODE_HOST_UNREACHABLE,
        ),
        ("GH_UNAVAILABLE", methods::codes::GH_UNAVAILABLE),
        ("CODE_HOST_SIGNED_OUT", methods::codes::CODE_HOST_SIGNED_OUT),
        (
            "CODE_HOST_AUTH_FAILED",
            methods::codes::CODE_HOST_AUTH_FAILED,
        ),
        ("CODE_HOST_FORBIDDEN", methods::codes::CODE_HOST_FORBIDDEN),
        (
            "CODE_HOST_RATE_LIMITED",
            methods::codes::CODE_HOST_RATE_LIMITED,
        ),
        (
            "CHANGE_REQUEST_NOT_FOUND",
            methods::codes::CHANGE_REQUEST_NOT_FOUND,
        ),
        ("CODE_HOST_REJECTED", methods::codes::CODE_HOST_REJECTED),
        ("MOD_UNKNOWN", methods::codes::MOD_UNKNOWN),
        ("MOD_INVALID", methods::codes::MOD_INVALID),
        ("MOD_CONSENT_MISMATCH", methods::codes::MOD_CONSENT_MISMATCH),
        ("MOD_NOT_RUNNING", methods::codes::MOD_NOT_RUNNING),
        ("MOD_TIMEOUT", methods::codes::MOD_TIMEOUT),
        ("MOD_FETCH_FAILED", methods::codes::MOD_FETCH_FAILED),
        ("MOD_EXISTS", methods::codes::MOD_EXISTS),
        (
            "MOD_REPOSITORY_CHANGED",
            methods::codes::MOD_REPOSITORY_CHANGED,
        ),
        ("MOD_FORBIDDEN", methods::codes::MOD_FORBIDDEN),
        ("MOD_BUSY", methods::codes::MOD_BUSY),
    ];
    Value::Object(
        all.iter()
            .map(|(name, code)| ((*name).to_owned(), json!(code)))
            .collect(),
    )
}

fn generate() -> (Value, Vec<Entry>) {
    let mut g = SchemaSettings::draft2020_12().into_generator();
    let entries = entries(&mut g);
    let defs = g.take_definitions(true);
    let methods: Map<String, Value> = entries
        .iter()
        .map(|e| {
            let mut m = json!({
                "kind": e.kind,
                "direction": e.direction,
                "description": e.doc,
                "params": e.params,
            });
            if let Some(r) = &e.result {
                let key = if e.kind == "topic" { "event" } else { "result" };
                m[key] = r.clone();
            }
            (e.name.to_owned(), m)
        })
        .collect();
    let doc = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$comment": "Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`. Do not edit.",
        "title": "Coqo Protocol",
        "x-protocol-version": PROTOCOL_VERSION,
        "x-framing": "u32 big-endian payload length, then one JSON-RPC 2.0 message (JSON, or MessagePack if negotiated)",
        "x-error-codes": error_codes(),
        "x-methods": methods,
        "$defs": defs,
    });
    (canonical(doc), entries)
}

/// Sort object keys recursively, so the output does not depend on whether
/// serde_json's `preserve_order` feature is unified on in this build.
fn canonical(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, canonical(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

// ---- TypeScript ------------------------------------------------------------

/// `text` as the body of a one-line `/** … */` comment: on one line, and
/// with no `*/` (a glob like `src/**/*.ts`) to end the comment early.
fn ts_doc(text: &str) -> String {
    text.replace('\n', " ").replace("*/", "*\\/")
}

fn ts_type(schema: &Value) -> String {
    ts_render(schema, false)
}

/// [`ts_type`] with every object on one line and no field docs, the tag
/// (a field with a constant value) first: for the mod summary.
fn ts_compact(schema: &Value) -> String {
    ts_render(schema, true)
}

fn ts_render(schema: &Value, compact: bool) -> String {
    let Some(obj) = schema.as_object() else {
        return if schema == &Value::Bool(false) {
            "never".into()
        } else {
            "unknown".into()
        };
    };
    if let Some(r) = obj.get("$ref").and_then(Value::as_str) {
        let name = r.rsplit('/').next().unwrap_or("unknown").to_owned();
        // A reference with fields of its own: an internally tagged enum's
        // newtype variant (`{ kind: "done" }` beside the struct's fields).
        if obj.contains_key("properties") {
            return format!("{name} & {}", ts_object(obj, compact));
        }
        return name;
    }
    if let Some(c) = obj.get("const") {
        return c.to_string();
    }
    if let Some(values) = obj.get("enum").and_then(Value::as_array) {
        return values
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(" | ");
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(variants) = obj.get(key).and_then(Value::as_array) {
            let union = variants
                .iter()
                .map(|v| ts_render(v, compact))
                .collect::<Vec<_>>()
                .join(" | ");
            // Fields shared by every variant (a `#[serde(flatten)]` enum).
            if obj.contains_key("properties") {
                return format!("{} & ({union})", ts_object(obj, compact));
            }
            return union;
        }
    }
    match obj.get("type") {
        Some(Value::Array(types)) => types
            .iter()
            .map(|t| ts_primitive(t.as_str().unwrap_or(""), obj, compact))
            .collect::<Vec<_>>()
            .join(" | "),
        Some(Value::String(t)) => ts_primitive(t, obj, compact),
        _ => "unknown".into(),
    }
}

fn ts_primitive(t: &str, obj: &Map<String, Value>, compact: bool) -> String {
    match t {
        "string" => "string".into(),
        "integer" | "number" => "number".into(),
        "boolean" => "boolean".into(),
        "null" => "null".into(),
        "array" => match obj.get("prefixItems").and_then(Value::as_array) {
            Some(items) => format!(
                "[{}]",
                items
                    .iter()
                    .map(|i| ts_render(i, compact))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            None => {
                let item = obj
                    .get("items")
                    .map_or("unknown".into(), |i| ts_render(i, compact));
                if compact && item.chars().all(|c| c.is_ascii_alphanumeric()) {
                    format!("{item}[]")
                } else {
                    format!("Array<{item}>")
                }
            }
        },
        "object" => ts_object(obj, compact),
        _ => "unknown".into(),
    }
}

fn ts_object(obj: &Map<String, Value>, compact: bool) -> String {
    let Some(props) = obj.get("properties").and_then(Value::as_object) else {
        return "Record<string, unknown>".into();
    };
    let required: Vec<&str> = obj
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let field = |name: &str, prop: &Value| {
        let ty = ts_render(prop, compact);
        if required.contains(&name) {
            return format!("{name}: {ty}");
        }
        // In brief, an optional field may also be null (`serde` takes
        // either), so `| null` goes without saying.
        let ty = match ty.strip_suffix(" | null") {
            Some(t) if compact => t.to_owned(),
            _ => ty,
        };
        format!("{name}?: {ty}")
    };
    if compact {
        if props.is_empty() {
            return "{}".into();
        }
        let (tags, rest): (Vec<_>, Vec<_>) =
            props.iter().partition(|(_, p)| p.get("const").is_some());
        let fields: Vec<String> = tags
            .into_iter()
            .chain(rest)
            .map(|(name, prop)| field(name, prop))
            .collect();
        return format!("{{ {} }}", fields.join("; "));
    }
    let mut out = String::from("{\n");
    for (name, prop) in props {
        if let Some(d) = prop.get("description").and_then(Value::as_str) {
            let _ = writeln!(out, "  /** {} */", ts_doc(d));
        }
        let _ = writeln!(out, "  {};", field(name, prop));
    }
    out.push('}');
    out
}

fn typescript(doc: &Value, entries: &[Entry]) -> String {
    let mut out = String::new();
    out.push_str(
        "// SPDX-License-Identifier: Apache-2.0\n\
         // Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`.\n\
         // Do not edit. Types for the Coqo Protocol, for tooling and future clients.\n\n",
    );
    let _ = writeln!(
        out,
        "export const PROTOCOL_VERSION = {{ major: {}, minor: {} }} as const;\n",
        PROTOCOL_VERSION.major, PROTOCOL_VERSION.minor
    );

    out.push_str(
        "/** JSON-RPC 2.0 error codes used by the protocol. */\nexport const ErrorCodes = {\n",
    );
    for (k, v) in canonical(error_codes()).as_object().unwrap() {
        let _ = writeln!(out, "  {k}: {v},");
    }
    out.push_str("} as const;\n\n");

    out.push_str(
        "export type Id = number | string;\n\n\
         export interface Request<P = unknown> { jsonrpc: \"2.0\"; id: Id; method: string; params?: P }\n\
         export interface Notification<P = unknown> { jsonrpc: \"2.0\"; method: string; params?: P }\n\
         export type Response<R = unknown> =\n  \
           | { jsonrpc: \"2.0\"; id: Id; result: R }\n  \
           | { jsonrpc: \"2.0\"; id: Id | null; error: ErrorObject };\n\
         export type Message = Request | Notification | Response;\n\n",
    );

    let defs = doc["$defs"].as_object().unwrap();
    for (name, schema) in defs {
        if let Some(d) = schema.get("description").and_then(Value::as_str) {
            let _ = writeln!(out, "/** {} */", ts_doc(d));
        }
        let _ = writeln!(out, "export type {name} = {};\n", ts_type(schema));
    }

    out.push_str(
        "/** Requests: method name → params and result. */\nexport interface Requests {\n",
    );
    for e in entries.iter().filter(|e| e.kind == "request") {
        let _ = writeln!(
            out,
            "  /** {} ({}) */\n  \"{}\": {{ params: {}; result: {} }};",
            ts_doc(e.doc),
            e.direction,
            e.name,
            ts_type(&e.params),
            ts_type(e.result.as_ref().unwrap())
        );
    }
    out.push_str(
        "}\n\n/** Notifications: method name → params. */\nexport interface Notifications {\n",
    );
    for e in entries.iter().filter(|e| e.kind == "notification") {
        let _ = writeln!(
            out,
            "  /** {} ({}) */\n  \"{}\": {{ params: {} }};",
            ts_doc(e.doc),
            e.direction,
            e.name,
            ts_type(&e.params)
        );
    }
    out.push_str(
        "}\n\n/** Topics (`coqo/subscribe`): topic name → params and event. */\nexport interface Topics {\n",
    );
    for e in entries.iter().filter(|e| e.kind == "topic") {
        let _ = writeln!(
            out,
            "  /** {} */\n  \"{}\": {{ params: {}; event: {} }};",
            ts_doc(e.doc),
            e.name,
            ts_type(&e.params),
            ts_type(e.result.as_ref().unwrap())
        );
    }
    out.push_str(
        "}\n\n\
         /** Encode one frame: u32 big-endian length, then the JSON payload. */\n\
         export function encodeFrame(message: Message): Uint8Array {\n  \
           const body = new TextEncoder().encode(JSON.stringify(message));\n  \
           const frame = new Uint8Array(4 + body.length);\n  \
           new DataView(frame.buffer).setUint32(0, body.length, false);\n  \
           frame.set(body, 4);\n  \
           return frame;\n\
         }\n",
    );
    out
}

// ---- golden test -----------------------------------------------------------

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn check_or_bless(rel: &str, contents: &str) {
    if rel.ends_with(".ts") {
        // A doc comment ends where its line does: a `*/` inside one (a glob
        // like `src/**/*.ts`) made the file invalid TypeScript.
        for (n, line) in contents.lines().enumerate() {
            if let Some(start) = line.find("/**") {
                let body = &line[start + 3..];
                assert!(
                    body.find("*/") == Some(body.len() - 2),
                    "{rel}:{}: a doc comment must end with its line: {line}",
                    n + 1
                );
            }
        }
    }
    let path = repo_root().join(rel);
    if std::env::var_os("COQO_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        return;
    }
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        current == contents,
        "{rel} is out of date; regenerate with `COQO_BLESS=1 cargo test -p coqo-protocol schema`"
    );
}

#[test]
fn schema_files_are_up_to_date() {
    let (doc, entries) = generate();
    let json = serde_json::to_string_pretty(&doc).unwrap() + "\n";
    check_or_bless("protocol/schema/coqo-protocol.schema.json", &json);
    check_or_bless("protocol/ts/coqo-protocol.ts", &typescript(&doc, &entries));
    let walkthrough = serde_json::to_string_pretty(&walkthrough_schema()).unwrap() + "\n";
    check_or_bless("protocol/schema/walkthrough.schema.json", &walkthrough);
    let skeleton = serde_json::to_string_pretty(&skeleton_schema()).unwrap() + "\n";
    check_or_bless("protocol/schema/skeleton.schema.json", &skeleton);
    let (mod_doc, mod_defs, api) = mod_schema();
    let mod_json = serde_json::to_string_pretty(&mod_doc).unwrap() + "\n";
    check_or_bless("protocol/schema/coqo-mod.schema.json", &mod_json);
    check_or_bless("protocol/ts/coqo-mod.ts", &mod_typescript(&mod_defs, &api));
    check_or_bless("protocol/md/coqo-mod.md", &mod_summary(&mod_defs, &api));
}

/// One method or topic of the mod API, as the mod schema lists it.
struct ModApiEntry {
    entry: Entry,
    permission: &'static str,
}

/// The `$defs` names `schema` refers to.
fn refs(schema: &Value, out: &mut Vec<String>) {
    match schema {
        Value::Object(obj) => {
            if let Some(name) = obj
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/$defs/"))
            {
                out.push(name.to_owned());
            }
            obj.values().for_each(|v| refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
        _ => {}
    }
}

/// The mod API (`modapi::ALLOWLIST`): each entry's params and result as the
/// protocol schema has them (the mod-only methods' own), with the
/// definitions they use and no others.
fn mod_api() -> (Vec<ModApiEntry>, Map<String, Value>) {
    use crate::modapi::{self, AllowedKind};
    let mut g = SchemaSettings::draft2020_12().into_generator();
    let mut all = entries(&mut g);
    all.push(request::<modapi::SecretGet>(
        &mut g,
        "mod→coqod",
        "The value the mod stored under `name` in the keychain, or null.",
    ));
    all.push(request::<modapi::SecretSet>(
        &mut g,
        "mod→coqod",
        "Store a value under `name` in the keychain, replacing what was there.",
    ));
    all.push(request::<modapi::SecretDelete>(
        &mut g,
        "mod→coqod",
        "Delete the value stored under `name` in the keychain.",
    ));
    all.push(request::<modapi::ProposeEdit>(
        &mut g,
        "mod→coqod",
        "Propose new text for files (or their deletion) for the user to review; nothing is written unless they accept, and the outcome comes back as `edit/resolved`.",
    ));
    all.push(request::<modapi::WithdrawProposal>(
        &mut g,
        "mod→coqod",
        "Take back one of the mod's own open proposals.",
    ));
    all.push(request::<modapi::WriteFile>(
        &mut g,
        "mod→coqod",
        "Make `text` the whole of a workspace file, through its open buffer as a revertible change when it has one.",
    ));
    all.push(request::<modapi::CreateQuestion>(
        &mut g,
        "mod→coqod",
        "Pin a question or note to code for the user; the answer comes back as `question/answered`.",
    ));
    all.push(request::<modapi::CloseQuestion>(
        &mut g,
        "mod→coqod",
        "Close one of the mod's own open questions.",
    ));
    all.push(request::<modapi::RaiseAlert>(
        &mut g,
        "mod→coqod",
        "Raise an alert of the mod's own source, or replace the one under `key`.",
    ));
    all.push(request::<modapi::ResolveAlert>(
        &mut g,
        "mod→coqod",
        "Resolve the mod's alert under `key`.",
    ));
    let defs = g.take_definitions(true);
    let mut picked = Vec::new();
    for allowed in modapi::ALLOWLIST {
        let kind = match allowed.kind {
            AllowedKind::Method | AllowedKind::Mod => "request",
            AllowedKind::Topic => "topic",
        };
        let at = all
            .iter()
            .position(|e| e.name == allowed.name && e.kind == kind)
            .unwrap_or_else(|| panic!("`{}` isn't in the schema as a {kind}", allowed.name));
        let mut entry = all.swap_remove(at);
        if kind == "request" {
            entry.direction = "mod→coqod";
        }
        picked.push(ModApiEntry {
            entry,
            permission: allowed.permission,
        });
    }
    // Only the definitions the picked entries reach.
    let mut queue = Vec::new();
    for e in &picked {
        refs(&e.entry.params, &mut queue);
        refs(e.entry.result.as_ref().unwrap_or(&Value::Null), &mut queue);
    }
    let mut used = Map::new();
    while let Some(name) = queue.pop() {
        if used.contains_key(&name) {
            continue;
        }
        let schema = defs
            .get(&name)
            .unwrap_or_else(|| panic!("no definition `{name}`"))
            .clone();
        refs(&schema, &mut queue);
        used.insert(name, schema);
    }
    (picked, used)
}

/// The schema of what a mod sends and receives: the view tree, its actions
/// and `view/event`'s payload, the stdio messages (`initialize`,
/// `shutdown`, `log`, `view/*`, `command/run`, `tool/call` and
/// `status/set`; ADR 0055), and the mod
/// API (`x-methods`: what a mod may call, with the permission each needs).
fn mod_schema() -> (Value, Map<String, Value>, Vec<ModApiEntry>) {
    use crate::modview::{ViewAction, ViewEvent, ViewNode};
    use crate::modwire::{
        ActionResult, CommandRunParams, EditResolvedParams, InitializeParams, InitializeResult,
        LogParams, QuestionAnsweredParams, SettingsChangedParams, ShutdownParams, ShutdownResult,
        StatusSetParams, ToolCallParams, ToolCallResult, ViewCloseParams, ViewEventParams,
        ViewOpenParams, ViewRenderParams,
    };
    let mut g = SchemaSettings::draft2020_12().into_generator();
    g.subschema_for::<ViewNode>();
    g.subschema_for::<ViewAction>();
    g.subschema_for::<ViewEvent>();
    g.subschema_for::<InitializeParams>();
    g.subschema_for::<InitializeResult>();
    g.subschema_for::<ShutdownParams>();
    g.subschema_for::<ShutdownResult>();
    g.subschema_for::<LogParams>();
    g.subschema_for::<ViewOpenParams>();
    g.subschema_for::<ViewCloseParams>();
    g.subschema_for::<ViewRenderParams>();
    g.subschema_for::<ViewEventParams>();
    g.subschema_for::<CommandRunParams>();
    g.subschema_for::<SettingsChangedParams>();
    g.subschema_for::<ActionResult>();
    g.subschema_for::<QuestionAnsweredParams>();
    g.subschema_for::<ToolCallParams>();
    g.subschema_for::<ToolCallResult>();
    g.subschema_for::<StatusSetParams>();
    g.subschema_for::<EditResolvedParams>();
    g.subschema_for::<crate::modapi::ModForbidden>();
    let mut defs = g.take_definitions(true);
    let (api, api_defs) = mod_api();
    for (name, schema) in api_defs {
        match defs.get(&name) {
            Some(own) => assert_eq!(
                own, &schema,
                "`{name}` means two things in the mod schema; rename one"
            ),
            None => {
                defs.insert(name, schema);
            }
        }
    }
    let defs = canonical(Value::Object(defs));
    let defs = defs.as_object().unwrap().clone();
    let methods: Map<String, Value> = api
        .iter()
        .map(|a| {
            let e = &a.entry;
            let mut m = json!({
                "kind": e.kind,
                "direction": e.direction,
                "description": e.doc,
                "permission": a.permission,
                "params": e.params,
            });
            let key = if e.kind == "topic" { "event" } else { "result" };
            m[key] = e.result.clone().unwrap_or(Value::Null);
            (e.name.to_owned(), m)
        })
        .collect();
    let doc = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$comment": "Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`. Do not edit.",
        "title": "Coqo mod protocol",
        "x-methods": canonical(Value::Object(methods)),
        "$defs": defs,
    });
    (doc, defs, api)
}

fn mod_typescript(defs: &Map<String, Value>, api: &[ModApiEntry]) -> String {
    let mut out = String::from(
        "// SPDX-License-Identifier: Apache-2.0\n\
         // Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`.\n\
         // Do not edit. Types for mods: the view tree, its actions, the stdio\n\
         // messages (`initialize`, `shutdown`, `log`, `view/*`, `command/run`,\n\
         // `tool/call`, `status/set`) and the mod API.\n\n",
    );
    for (name, schema) in defs {
        if let Some(d) = schema.get("description").and_then(Value::as_str) {
            let _ = writeln!(out, "/** {} */", ts_doc(d));
        }
        let _ = writeln!(out, "export type {name} = {};\n", ts_type(schema));
    }
    out.push_str(
        "/** The mod API: requests a mod may send, with the permission each needs. */\n\
         export interface ModRequests {\n",
    );
    for a in api.iter().filter(|a| a.entry.kind == "request") {
        let e = &a.entry;
        let _ = writeln!(
            out,
            "  /** {} */\n  \"{}\": {{ permission: \"{}\"; params: {}; result: {} }};",
            ts_doc(e.doc),
            e.name,
            a.permission,
            ts_type(&e.params),
            ts_type(e.result.as_ref().unwrap())
        );
    }
    out.push_str(
        "}\n\n/** Topics a mod may subscribe to (`coqo/subscribe`), with the permission each needs. */\n\
         export interface ModTopics {\n",
    );
    for a in api.iter().filter(|a| a.entry.kind == "topic") {
        let e = &a.entry;
        let _ = writeln!(
            out,
            "  /** {} */\n  \"{}\": {{ permission: \"{}\"; params: {}; event: {} }};",
            ts_doc(e.doc),
            e.name,
            a.permission,
            ts_type(&e.params),
            ts_type(e.result.as_ref().unwrap())
        );
    }
    out.push_str("}\n");
    out
}

/// The stdio messages between coqod and a mod (ADR 0055, "coqod ↔ mod:
/// stdio") and the subscription methods, in the order the summary lists
/// them.
fn mod_messages(g: &mut SchemaGenerator) -> Vec<Entry> {
    use crate::modwire::{
        CommandRun, EditResolved, Initialize, Log, QuestionAnswered, SettingsChanged, Shutdown,
        StatusSet, ToolCall, ViewClose, ViewEventCall, ViewOpen, ViewRender,
    };
    let (to_mod, to_coqod) = ("coqod→mod", "mod→coqod");
    vec![
        request::<Initialize>(
            g,
            to_mod,
            "The first message. Answer `{ api: 1 }` within 10 s, then make your own calls.",
        ),
        request::<Shutdown>(
            g,
            to_mod,
            "Answer `{}` within 2 s; then stdin closes and the process group is stopped.",
        ),
        notification::<SettingsChanged>(
            g,
            to_mod,
            "The user changed a setting: every setting again, as in `initialize`.",
        ),
        notification::<ViewOpen>(
            g,
            to_mod,
            "A window shows one of the mod's views: send `view/render` for `instance`, now and on every change. Sent again after a restart.",
        ),
        notification::<ViewClose>(g, to_mod, "No window shows the instance any more."),
        request::<ViewEventCall>(
            g,
            to_mod,
            "The user clicked, submitted or changed something in a view. Answer within 10 s, with one action or none (never `event` or `command`).",
        ),
        request::<CommandRun>(
            g,
            to_mod,
            "The user ran one of the manifest's commands. Answer within 30 s, with one action or none.",
        ),
        request::<ToolCall>(
            g,
            to_mod,
            "An agent called one of the manifest's tools; `args` match its `input_schema`. Answer within 120 s.",
        ),
        notification::<QuestionAnswered>(
            g,
            to_mod,
            "With `questions.write`: the user answered or dismissed one of the mod's questions.",
        ),
        notification::<EditResolved>(
            g,
            to_mod,
            "With `edits.propose`: one of the mod's proposals is no longer open.",
        ),
        notification::<builtin::Event>(g, to_mod, "One event of a subscription."),
        notification::<builtin::SubscriptionEnded>(
            g,
            to_mod,
            "Coqo ended a subscription (a closed workspace, a finished search; `RESUME_GAP` when the mod fell behind: subscribe again with `since`).",
        ),
        notification::<ViewRender>(
            g,
            to_coqod,
            "The instance's whole tree, and a tab's title. The latest wins, at most one per 50 ms.",
        ),
        notification::<StatusSet>(
            g,
            to_coqod,
            "What one of the manifest's status items shows; `text: \"\"` hides it. Cleared when the process stops.",
        ),
        notification::<Log>(g, to_coqod, "A line for the mod's log in Settings → Mods."),
        request::<builtin::Subscribe>(
            g,
            to_coqod,
            "Subscribe to one of the topics below (with its permission); events arrive as `coqo/event`.",
        ),
        request::<builtin::Unsubscribe>(g, to_coqod, "Stop a subscription."),
    ]
}

/// The first sentence of `text`, on one line.
fn first_sentence(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.find(". ") {
        Some(end) => text[..=end].to_owned(),
        None => text,
    }
}

/// `protocol/md/coqo-mod.md`, served to agents as `coqo://mods/protocol.md`
/// (#1027): what a mod sees, small enough to read whole. Each message,
/// method and topic with its permission, doc and shapes, then every type
/// they use, one line each and without docs (`coqo-mod.ts` has them); a
/// type only one shape uses is written in place.
fn mod_summary(mod_defs: &Map<String, Value>, api: &[ModApiEntry]) -> String {
    use crate::message::codes::{INVALID_PARAMS, METHOD_NOT_FOUND};
    use crate::methods::codes::{MOD_BUSY, MOD_FORBIDDEN};
    use crate::modview::{MAX_DEPTH, MAX_NODES, MAX_TREE_BYTES};
    use crate::modwire::{MAX_EVENT_ID_BYTES, MAX_LINE_BYTES};

    let mut g = SchemaSettings::draft2020_12().into_generator();
    let messages = mod_messages(&mut g);
    let mut defs = mod_defs.clone();
    for (name, schema) in g.take_definitions(true) {
        let schema = canonical(schema);
        match defs.get(&name) {
            Some(own) => assert_eq!(
                own, &schema,
                "`{name}` means two things in the mod summary; rename one"
            ),
            None => {
                defs.insert(name, schema);
            }
        }
    }
    let defs = canonical(Value::Object(defs));
    let defs = defs.as_object().unwrap();

    // How often each type is named; one named once, as a whole params or
    // result, is written there instead of under Types.
    let mut named = Vec::new();
    for e in messages.iter().chain(api.iter().map(|a| &a.entry)) {
        refs(&e.params, &mut named);
        refs(e.result.as_ref().unwrap_or(&Value::Null), &mut named);
    }
    defs.values().for_each(|d| refs(d, &mut named));
    let mut inlined = std::collections::BTreeSet::new();
    let mut shape = |schema: &Value| -> String {
        let only_ref = schema
            .as_object()
            .filter(|o| o.len() == 1)
            .and_then(|o| o.get("$ref"))
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/$defs/"));
        if let Some(name) = only_ref {
            let def = &defs[name];
            if named.iter().filter(|n| *n == name).count() == 1 && def.get("properties").is_some() {
                inlined.insert(name.to_owned());
                return ts_compact(def);
            }
        }
        ts_compact(&canonical(schema.clone()))
    };

    let mut out = String::new();
    let _ = write!(
        out,
        "# The Coqo mod protocol, in brief\n\n\
         <!-- Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`. Do not edit. -->\n\n\
         What a mod and the Coqo this ships with say to each other: every message, every method and topic a mod may use \
         with the permission it needs, and every type they use. The authoring guide explains them \
         (`coqo://mods/guide.md`); each field's own doc is in `protocol/ts/coqo-mod.ts` in Coqo's source. \
         Shapes are TypeScript: a field `x?:` may be absent or null.\n\n\
         **Wire.** JSON-RPC 2.0 on stdin and stdout, one message per line, at most {} MiB a line; \
         nothing else on stdout. Answer every request, `{METHOD_NOT_FOUND}` for one you don't handle. \
         Errors a mod gets: `MOD_FORBIDDEN` ({MOD_FORBIDDEN}: not granted, or a path refused), \
         `MOD_BUSY` ({MOD_BUSY}: a limit), `INVALID_PARAMS` ({INVALID_PARAMS}), and each method's own. \
         A view tree is at most {} MiB, {MAX_NODES} nodes and {MAX_DEPTH} levels deep; an event id at most {MAX_EVENT_ID_BYTES} bytes.\n",
        MAX_LINE_BYTES / (1024 * 1024),
        MAX_TREE_BYTES / (1024 * 1024),
    );
    for (title, direction) in [("Coqo → mod", "coqod→mod"), ("Mod → Coqo", "mod→coqod")] {
        let _ = write!(out, "\n## {title}\n\n");
        for e in messages.iter().filter(|e| e.direction == direction) {
            let _ = write!(out, "- `{}` ({}): {}\n  ", e.name, e.kind, e.doc);
            match &e.result {
                Some(r) => {
                    let (p, r) = (shape(&e.params), shape(r));
                    let _ = writeln!(out, "`{p}` → `{r}`");
                }
                None => {
                    let _ = writeln!(out, "`{}`", shape(&e.params));
                }
            }
        }
    }
    out.push_str(
        "\n## Methods\n\nRequests a mod sends, each with the permission it needs: `params` → `result`.\n\n",
    );
    for a in api.iter().filter(|a| a.entry.kind == "request") {
        let e = &a.entry;
        let (p, r) = (shape(&e.params), shape(e.result.as_ref().unwrap()));
        let _ = writeln!(
            out,
            "- `{}` (`{}`): {}\n  `{p}` → `{r}`",
            e.name,
            a.permission,
            first_sentence(e.doc)
        );
    }
    out.push_str(
        "\n## Topics\n\n`coqo/subscribe { topic, params }`, each with the permission it needs: `params`, then each `coqo/event`'s `event`.\n\n",
    );
    for a in api.iter().filter(|a| a.entry.kind == "topic") {
        let e = &a.entry;
        let (p, r) = (shape(&e.params), shape(e.result.as_ref().unwrap()));
        let _ = writeln!(
            out,
            "- `{}` (`{}`): {}\n  `{p}`, events `{r}`",
            e.name,
            a.permission,
            first_sentence(e.doc)
        );
    }
    out.push_str("\n## Types\n\n```ts\n");
    for (name, schema) in defs {
        if inlined.contains(name) {
            continue;
        }
        // A union of objects (a view node, an action): one variant a line.
        let variants = ["oneOf", "anyOf"]
            .iter()
            .find_map(|k| schema.get(*k).and_then(Value::as_array))
            .filter(|_| schema.get("properties").is_none());
        match variants {
            Some(vs) if vs.len() > 1 && vs.iter().any(|v| v.get("properties").is_some()) => {
                let _ = writeln!(out, "type {name} =");
                for v in vs {
                    let _ = writeln!(out, "  | {}", ts_compact(v));
                }
                out.pop();
                out.push_str(";\n");
            }
            _ => {
                let _ = writeln!(out, "type {name} = {};", ts_compact(schema));
            }
        }
    }
    out.push_str("```\n");
    out
}

#[test]
fn the_mod_summary_is_whole_and_small() {
    use crate::modapi::ALLOWLIST;
    let (_, defs, api) = mod_schema();
    let summary = mod_summary(&defs, &api);
    // Small enough for an agent to read whole (#1027).
    assert!(summary.len() < 30 * 1024, "{} bytes", summary.len());
    // Every allowlisted method and topic, with its permission.
    for allowed in ALLOWLIST {
        let line = format!("- `{}` (`{}`): ", allowed.name, allowed.permission);
        assert!(summary.contains(&line), "the summary lacks {line}");
    }
    // Every stdio message.
    let mut g = SchemaSettings::draft2020_12().into_generator();
    for m in mod_messages(&mut g) {
        let line = format!("- `{}` ({}): ", m.name, m.kind);
        assert!(summary.contains(&line), "the summary lacks {line}");
    }
    // Every type it names is written out.
    let code: String = summary
        .lines()
        .filter(|l| l.starts_with("  `") || l.starts_with("type ") || l.starts_with("  | "))
        .collect::<Vec<_>>()
        .join("\n");
    let mut names: Vec<&str> = code
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.starts_with(|c: char| c.is_ascii_uppercase()))
        .filter(|w| !["Record", "Array"].contains(w))
        .collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        assert!(
            summary.contains(&format!("\ntype {name} =")),
            "`{name}` is named but not written out"
        );
    }
}

#[test]
fn the_mod_schema_lists_the_mod_api() {
    use crate::modapi::{ALLOWLIST, AllowedKind};
    let (doc, _, _) = mod_schema();
    let methods = doc["x-methods"].as_object().unwrap();
    assert_eq!(methods.len(), ALLOWLIST.len());
    for allowed in ALLOWLIST {
        let m = &methods[allowed.name];
        assert_eq!(m["permission"], allowed.permission, "{}", allowed.name);
        let kind = if allowed.kind == AllowedKind::Topic {
            "topic"
        } else {
            "request"
        };
        assert_eq!(m["kind"], kind, "{}", allowed.name);
        assert!(m["params"].is_object(), "{}", allowed.name);
    }
    // Every reference resolves inside the file.
    let mut used = Vec::new();
    refs(&doc, &mut used);
    for name in used {
        assert!(doc["$defs"].get(&name).is_some(), "no definition `{name}`");
    }
}

/// The schema of what agents propose (`propose_skeleton`, served as the MCP
/// resource `coqo://schemas/skeleton.json`): self-contained, with its own
/// `$defs`.
fn skeleton_schema() -> Value {
    let g = SchemaSettings::draft2020_12().into_generator();
    let mut schema = g
        .into_root_schema_for::<skeletons::SkeletonDraft>()
        .to_value();
    let obj = schema.as_object_mut().unwrap();
    obj.insert("$id".into(), json!(skeletons::SCHEMA_URI));
    obj.insert(
        "$comment".into(),
        json!("Generated from crates/protocol (SkeletonDraft) by `COQO_BLESS=1 cargo test -p coqo-protocol schema`. Do not edit."),
    );
    canonical(schema)
}

#[test]
fn the_skeleton_schema_describes_the_draft() {
    let schema = skeleton_schema();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    let required = schema["required"].as_array().unwrap();
    for field in ["title", "summary", "boxes"] {
        assert!(required.contains(&json!(field)), "{field}");
    }
    let b = &schema["$defs"]["BoxDraft"];
    for field in [
        "touches",
        "new",
        "note",
        "signature",
        "steps",
        "parts",
        "failures",
    ] {
        assert!(b["properties"][field].is_object(), "{field}: {b}");
    }
    assert_eq!(b["additionalProperties"], false);
    // No code but signatures (ADR 0064), no acceptance criteria (ADR 0065).
    for field in ["content", "edits", "stub", "criteria_refs", "elements"] {
        assert!(b["properties"][field].is_null(), "{field}: {b}");
        assert!(schema["properties"][field].is_null(), "{field}");
    }
    let decision = &schema["$defs"]["DecisionDraft"];
    assert!(decision["properties"]["box"].is_object(), "{decision}");
    // The committed copy the bridge serves is this schema.
    let committed: Value = serde_json::from_str(skeletons::SCHEMA_JSON).unwrap();
    assert_eq!(
        committed, schema,
        "skeleton.schema.json is out of date; regenerate with `COQO_BLESS=1 cargo test -p coqo-protocol schema`"
    );
}

/// The schema of what agents publish (`publish_walkthrough`, served as the
/// MCP resource `coqo://schemas/walkthrough.json`): self-contained, with
/// its own `$defs`.
fn walkthrough_schema() -> Value {
    let g = SchemaSettings::draft2020_12().into_generator();
    let mut schema = g
        .into_root_schema_for::<walkthroughs::WalkthroughDraft>()
        .to_value();
    let obj = schema.as_object_mut().unwrap();
    obj.insert("$id".into(), json!(walkthroughs::SCHEMA_URI));
    obj.insert(
        "$comment".into(),
        json!("Generated from crates/protocol (WalkthroughDraft) by `COQO_BLESS=1 cargo test -p coqo-protocol schema`. Do not edit."),
    );
    canonical(schema)
}

#[test]
fn the_walkthrough_schema_describes_the_draft() {
    let schema = walkthrough_schema();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    let required = schema["required"].as_array().unwrap();
    for field in ["title", "summary", "scope", "steps"] {
        assert!(required.contains(&json!(field)), "{field}");
    }
    let step = &schema["$defs"]["StepDraft"];
    assert!(step["properties"]["depends_on"].is_object(), "{step}");
    assert_eq!(step["additionalProperties"], false);
    // The committed copy the bridge serves is this schema.
    let committed: Value = serde_json::from_str(walkthroughs::SCHEMA_JSON).unwrap();
    assert_eq!(
        committed, schema,
        "walkthrough.schema.json is out of date; regenerate with `COQO_BLESS=1 cargo test -p coqo-protocol schema`"
    );
}

#[test]
fn schema_covers_every_builtin_method() {
    let (doc, _) = generate();
    let methods = doc["x-methods"].as_object().unwrap();
    for name in [
        builtin::Hello::NAME,
        builtin::Subscribe::NAME,
        builtin::Unsubscribe::NAME,
        builtin::Event::NAME,
        builtin::SubscriptionEnded::NAME,
        daemon::Status::NAME,
        daemon::Shutdown::NAME,
        daemon::RestartWhenIdle::NAME,
        update::Status::NAME,
        update::Check::NAME,
        update::Install::NAME,
        themes::Download::NAME,
        agents::Providers::NAME,
        agents::RunAction::NAME,
        agents::Tools::NAME,
        agents::ChatCommand::NAME,
        agents::Create::NAME,
        agents::Prompt::NAME,
        agents::SetStatus::NAME,
        agents::Rename::NAME,
        agents::Reopen::NAME,
        agents::Retry::NAME,
        agents::OpenInTerminal::NAME,
        agents::BackToChat::NAME,
        agents::PermissionRules::NAME,
        agents::DeletePermissionRule::NAME,
        agents::ChangedBy::NAME,
        agents::ChangedSince::NAME,
        agents::Updates::NAME,
        agents::Changes::NAME,
        buffer::Open::NAME,
        buffer::Edit::NAME,
        buffer::EditRejected::NAME,
        buffer::Changes::NAME,
        buffer::Save::NAME,
        syntax::Symbols::NAME,
        syntax::Outline::NAME,
        syntax::Folding::NAME,
        lsp::Servers::NAME,
        lsp::Start::NAME,
        lsp::Stop::NAME,
        lsp::Definition::NAME,
        lsp::Declaration::NAME,
        lsp::TypeDefinition::NAME,
        lsp::Implementation::NAME,
        lsp::References::NAME,
        lsp::Highlights::NAME,
        lsp::DocumentSymbols::NAME,
        lsp::WorkspaceSymbols::NAME,
        lsp::PrepareTypeHierarchy::NAME,
        lsp::Supertypes::NAME,
        lsp::Subtypes::NAME,
        lsp::PrepareCallHierarchy::NAME,
        lsp::IncomingCalls::NAME,
        lsp::OutgoingCalls::NAME,
        lsp::NavigateOutside::NAME,
        lsp::VirtualDocument::NAME,
        lsp::HoverInfo::NAME,
        lsp::SignatureHelpInfo::NAME,
        lsp::Completion::NAME,
        lsp::ResolveCompletion::NAME,
        lsp::PrepareRename::NAME,
        lsp::Rename::NAME,
        lsp::CodeActions::NAME,
        lsp::ApplyCodeAction::NAME,
        lsp::InlayHints::NAME,
        lsp::SemanticTokens::NAME,
        lsp::Format::NAME,
        lsp::Diagnostics::NAME,
        lsp::Events::NAME,
        intellisense::List::NAME,
        intellisense::Changes::NAME,
        langservers::List::NAME,
        langservers::Changes::NAME,
    ] {
        assert!(methods.contains_key(name), "{name} missing from the schema");
    }
    for def in [
        "Hello",
        "Welcome",
        "ErrorObject",
        "ResumeGap",
        "IncompatibleProtocol",
    ] {
        assert!(doc["$defs"].get(def).is_some(), "{def} missing from $defs");
    }
}

#[test]
fn schema_covers_the_application_methods() {
    let (doc, _) = generate();
    let methods = doc["x-methods"].as_object().unwrap();
    for name in [
        workspace::Open::NAME,
        workspace::List::NAME,
        workspace::Get::NAME,
        workspace::Close::NAME,
        workspace::Remove::NAME,
        workspace::AddRoot::NAME,
        workspace::RemoveRoot::NAME,
        workspace::Rename::NAME,
        workspace::SetAppearance::NAME,
        workspace::Reorder::NAME,
        workspace::GetState::NAME,
        workspace::SetState::NAME,
        fs::ListDir::NAME,
        fs::Stat::NAME,
        fs::ReadFile::NAME,
        fs::Create::NAME,
        fs::Rename::NAME,
        fs::CopyEntry::NAME,
        fs::Delete::NAME,
        fs::Restore::NAME,
        fs::Find::NAME,
        symbols::Search::NAME,
        symbols::DefinitionAt::NAME,
        symbols::ReferencesAt::NAME,
        secrets::Status::NAME,
        secrets::Set::NAME,
        secrets::Delete::NAME,
        run::Configs::NAME,
        run::Start::NAME,
        run::Stop::NAME,
        run::Restart::NAME,
        run::Clear::NAME,
        run::Trust::NAME,
        run::Save::NAME,
        run::Move::NAME,
        run::Delete::NAME,
        run::List::NAME,
        scratch::Get::NAME,
        scratch::Put::NAME,
        scratch::Delete::NAME,
        scratch::SaveAs::NAME,
        codehosts::List::NAME,
        codehosts::Add::NAME,
        codehosts::Remove::NAME,
        codehosts::SignIn::NAME,
        codehosts::CancelSignIn::NAME,
        codehosts::SetToken::NAME,
        codehosts::UseGh::NAME,
        codehosts::SignOut::NAME,
        inbox::Get::NAME,
        inbox::Refresh::NAME,
        inbox::Focus::NAME,
        inbox::MarkRead::NAME,
        pr_worktree::Checkout::NAME,
        pr_worktree::LocalStateOf::NAME,
        pr_worktree::UpdateWorktree::NAME,
        prs::Get::NAME,
        prs::Files::NAME,
        prs::File::NAME,
        prs::Threads::NAME,
        prs::CreateThread::NAME,
        prs::SubmitReview::NAME,
        prs::DiscardReview::NAME,
        prs::Conversation::NAME,
        prs::Target::NAME,
        prs::Create::NAME,
        pr_walkthrough::FindWalkthrough::NAME,
        pr_walkthrough::ImportWalkthrough::NAME,
        mods::List::NAME,
        mods::Search::NAME,
        mods::Inspect::NAME,
        mods::Install::NAME,
        mods::Enable::NAME,
        mods::Disable::NAME,
        mods::Remove::NAME,
        mods::Restart::NAME,
        mods::Event::NAME,
        mods::RunCommand::NAME,
        mods::CheckUpdates::NAME,
        mods::SetSecretSetting::NAME,
        mods::ClearSecretSetting::NAME,
        mods::UpdatePlan::NAME,
        mods::Update::NAME,
        mods::Rollback::NAME,
        mods::Proposal::NAME,
        mods::ResolveProposal::NAME,
    ] {
        assert_eq!(methods[name]["kind"], "request", "{name}");
    }
    for name in [
        workspace::Events::NAME,
        workspace::Lifecycle::NAME,
        fs::Changes::NAME,
        inbox::Changes::NAME,
        pr_worktree::Progress::NAME,
        mods::Changes::NAME,
        mods::Log::NAME,
        mods::View::NAME,
        mods::StatusItems::NAME,
        mods::Proposals::NAME,
        run::Changes::NAME,
    ] {
        assert_eq!(methods[name]["kind"], "topic", "{name}");
        assert!(methods[name].get("event").is_some(), "{name} has no event");
    }
    assert!(doc["$defs"].get("FileTooLarge").is_some());
    assert!(doc["$defs"].get("ModProblems").is_some());
}

/// Wire shapes the UI relies on.
#[test]
fn application_wire_shapes() {
    let ev = workspace::WorkspaceEvent::StateChanged {
        id: "ws-1".into(),
        key: "tabs".into(),
        value: json!([]),
    };
    assert_eq!(
        serde_json::to_value(&ev).unwrap(),
        json!({"type": "stateChanged", "id": "ws-1", "key": "tabs", "value": []})
    );
    let open: workspace::OpenParams = serde_json::from_value(json!({"path": "/src"})).unwrap();
    assert_eq!(open.path.as_deref(), Some("/src"));
    let read: fs::ReadParams = serde_json::from_value(
        json!({"workspace": "ws-1", "root": 1, "path": "a", "maxBytes": 10}),
    )
    .unwrap();
    assert_eq!(read.max_bytes, Some(10));
    let list: fs::PathParams =
        serde_json::from_value(json!({"workspace": "ws-1", "root": 1})).unwrap();
    assert_eq!(list.path, "");
    let create: fs::CreateParams = serde_json::from_value(
        json!({"workspace": "ws-1", "root": 1, "path": "src/new", "kind": "dir"}),
    )
    .unwrap();
    assert_eq!(create.kind, fs::EntryKind::Dir);
    let delete: fs::DeleteParams =
        serde_json::from_value(json!({"workspace": "ws-1", "root": 1, "path": "a"})).unwrap();
    assert!(!delete.permanent);
    assert_eq!(
        serde_json::to_value(&delete).unwrap(),
        json!({"workspace": "ws-1", "root": 1, "path": "a"})
    );
    let find: fs::FindParams = serde_json::from_value(json!({"workspace": "ws-1"})).unwrap();
    assert_eq!((find.query.as_str(), find.limit), ("", None));
    let found = fs::FindResult {
        matches: vec![fs::FindMatch {
            root: workspace::RootId(1),
            path: "src/main.rs".into(),
            score: 42,
            positions: vec![4, 5],
        }],
        total: 1,
        files: 10,
        indexing: false,
    };
    assert_eq!(
        serde_json::to_value(&found).unwrap(),
        json!({
            "matches": [{"root": 1, "path": "src/main.rs", "score": 42, "positions": [4, 5]}],
            "total": 1,
            "files": 10
        })
    );
}

/// The git wire shapes the UI and later clients (diff view, review threads,
/// walkthroughs) rely on.
#[test]
fn git_wire_shapes() {
    use git::{DiffParams, DiffSide, StageParams};
    let p: DiffParams = serde_json::from_value(json!({
        "workspace": "ws-1", "root": 1, "path": "src/a.rs",
        "base": {"rev": "main"}, "head": "worktree"
    }))
    .unwrap();
    assert_eq!(p.base, DiffSide::Rev("main".into()));
    assert_eq!(p.head, DiffSide::Worktree);
    assert_eq!(
        serde_json::to_value(DiffSide::Index).unwrap(),
        json!("index")
    );
    let s: StageParams = serde_json::from_value(json!({
        "workspace": "ws-1", "root": 1, "paths": ["a"], "lines": {"added": [3]}
    }))
    .unwrap();
    assert_eq!(s.lines.unwrap().added, vec![3]);
    let entry = git::StatusEntry {
        path: "a".into(),
        staged: Some(git::FileChange::Added),
        unstaged: Some(git::FileChange::Modified),
        conflict: None,
        orig_path: None,
        files: None,
    };
    assert_eq!(
        serde_json::to_value(&entry).unwrap(),
        json!({"path": "a", "staged": "added", "unstaged": "modified"})
    );
    assert_eq!(entry.letter(), Some('M'));

    // Renames (#226): additive, an `origPath` beside the new path.
    let renamed = git::StatusEntry {
        path: "b.rs".into(),
        staged: Some(git::FileChange::Renamed),
        unstaged: None,
        conflict: None,
        orig_path: Some("a.rs".into()),
        files: None,
    };
    assert_eq!(
        serde_json::to_value(&renamed).unwrap(),
        json!({"path": "b.rs", "staged": "renamed", "origPath": "a.rs"})
    );
    assert_eq!(renamed.letter(), Some('R'));
    let d: DiffParams = serde_json::from_value(json!({
        "workspace": "ws-1", "root": 1, "path": "b.rs", "origPath": "a.rs",
        "base": {"rev": "HEAD"}, "head": "index"
    }))
    .unwrap();
    assert_eq!(d.orig_path.as_deref(), Some("a.rs"));

    // Discard (#226).
    let p: git::DiscardParams = serde_json::from_value(json!({
        "workspace": "ws-1", "root": 1, "paths": ["a"], "lines": {"removed": [2]}
    }))
    .unwrap();
    assert_eq!(p.lines.unwrap().removed, vec![2]);
    assert_eq!(
        serde_json::to_value(git::DiscardResult {
            trashed: vec![git::TrashedFile {
                path: "sub/new.txt".into(),
                root_path: "new.txt".into(),
                restore: Some("t1".into()),
                no_restore: None,
            }],
        })
        .unwrap(),
        json!({"trashed": [{"path": "sub/new.txt", "rootPath": "new.txt", "restore": "t1"}]})
    );
}
