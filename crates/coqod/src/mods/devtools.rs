// SPDX-License-Identifier: Apache-2.0

//! Tools for agents developing a mod (#960, ADR 0055, "Agents developing
//! mods"): `mod_check`, `mod_log`, `mod_restart` and `mod_view`, built-in
//! [`DaemonTool`]s of the `coqo-editor` MCP server, so an agent can iterate
//! on a mod the way it runs tests on code.
//!
//! - **`mod_check { path, tree? }`** reads and checks `coqo-mod.toml` in a
//!   folder of the session's workspace with `coqo-mods`: every problem, the
//!   consent hash and what it is taken over, and the contributions. With
//!   `tree`, it also reads a view tree as the UI would and lists the parts
//!   it would skip. Read-only.
//! - **`mod_log { id, lines? }`**: the last lines of a mod's log.
//! - **`mod_restart { id }`**: `mods/restart`, then waits (at most
//!   [`RESTART_WAIT`]) until the mod is no longer starting, and answers its
//!   state, message and the log lines since the restart.
//! - **`mod_view { id, view, kind?, params? }`** (#1028): opens (or shares)
//!   the view's instance for the session's workspace, waits (at most
//!   [`HostConfig::view_wait`](super::HostConfig)) until the mod has
//!   rendered it and stopped rendering for [`VIEW_SETTLE`], and answers
//!   the tree, its title, the state and the parts the UI would skip, at
//!   most [`MAX_VIEW_ANSWER`] bytes of tree. Then it lets the instance go.
//!   It sends no `view/event`: a click would run the mod's handler, maybe
//!   in a process the user started with its secrets, and change a view a
//!   window may be showing.
//!
//! **The line they never cross.** `mod_log`, `mod_restart` and `mod_view`
//! take only a local mod (`source = local`) whose folder, symlinks
//! resolved, is inside one of the calling session's workspace roots: the
//! mod being developed here. `mod_restart` and `mod_view` don't start a mod
//! that is off or needs consent; they tell the agent to ask the user.
//! Nothing here installs, enables, disables or removes a mod, grants
//! consent, or reads or sets a setting or a secret: those stay the user's,
//! in Settings → Mods. A view tree is the mod's own output.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coqo_mods::manifest::{self, Manifest};
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::mods::{
    IdParams, ModContributions, ModInfo, ModLogLine, ModLogSource, ModProblem, ModSource, ModState,
    ProblemSeverity, ViewParams, ViewState, ViewUpdate,
};
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceParams};
use coqo_protocol::modview;
use coqo_protocol::modwire::{LogLevel, ViewKind};
use futures_util::StreamExt as _;
use serde_json::{Map, Value, json};

use super::{LOG_LINES, Mods, ViewRouter};
use crate::mcp_tools::{DaemonTool, McpToolService, ToolFuture, ToolOutput};
use crate::workspace::WorkspaceService;

/// The tools' names.
pub const TOOL_NAMES: [&str; 4] = ["mod_check", "mod_log", "mod_restart", "mod_view"];

/// Log lines `mod_log` answers when it isn't told how many.
pub const DEFAULT_LOG_LINES: usize = 200;

/// Longest `mod_restart` waits for a restarted mod to stop `starting`.
/// A handshake may take 10 s; a mod still starting after this is reported
/// as it is.
pub const RESTART_WAIT: Duration = Duration::from_secs(15);

/// Longest `mod_view` waits for a view to render, by default
/// ([`HostConfig::view_wait`](super::HostConfig)).
pub const VIEW_WAIT: Duration = Duration::from_secs(10);

/// How long a rendered view must go without a new render before
/// `mod_view` answers it, so a mod that draws twice (a first tree, then its
/// data) is answered with the second.
pub const VIEW_SETTLE: Duration = Duration::from_millis(500);

/// Most bytes of a tree's JSON `mod_view` answers; past them its text is
/// cut there and the structured answer has no tree.
pub const MAX_VIEW_ANSWER: usize = 64 * 1024;

/// Most bytes of `mod_view`'s `params` as JSON.
pub const MAX_VIEW_PARAMS: usize = 16 * 1024;

/// Most skipped parts `mod_view` lists; the rest are counted.
const MAX_SKIPPED_LISTED: usize = 50;

/// Most characters of a title `mod_view` answers.
const MAX_TITLE_CHARS: usize = 200;

/// What `mod_restart` says when the process it started has secrets it
/// doesn't get (#1019).
const WITHHELD: &str = "Started by an agent: secrets withheld. Its secret settings \
                        are missing and `mod/secretGet` is refused. Ask the user to restart it \
                        in Settings → Mods (Restart in its ⋯ menu) to test with them.";

/// What `mod_restart` adds to an answer it can't act on itself.
const ASK_THE_USER: &str = "Ask the user to turn it on in Settings → Mods; an agent can't.";

/// Offer the tools through `mcp`. `mod_view` opens views through `views`
/// and waits at most `view_wait` for one.
pub fn register(
    mcp: &McpToolService,
    mods: Arc<Mods>,
    workspaces: Arc<WorkspaceService>,
    views: Arc<ViewRouter>,
    view_wait: Duration,
) {
    let shared = Arc::new(Shared {
        mods,
        workspaces,
        views,
        view_wait,
    });
    for kind in Kind::ALL {
        mcp.add_builtin(Arc::new(ModDevTool {
            kind,
            shared: Arc::clone(&shared),
        }));
    }
}

#[derive(Debug)]
struct Shared {
    mods: Arc<Mods>,
    workspaces: Arc<WorkspaceService>,
    views: Arc<ViewRouter>,
    view_wait: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Check,
    Log,
    Restart,
    View,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Check, Kind::Log, Kind::Restart, Kind::View];

    fn name(self) -> &'static str {
        match self {
            Kind::Check => TOOL_NAMES[0],
            Kind::Log => TOOL_NAMES[1],
            Kind::Restart => TOOL_NAMES[2],
            Kind::View => TOOL_NAMES[3],
        }
    }

    fn description(self) -> &'static str {
        match self {
            Kind::Check => {
                "Check a Coqo mod's coqo-mod.toml in a folder of this workspace (every problem, \
                 the consent hash's inputs, the contributions), and optionally a view tree's \
                 skipped parts."
            }
            Kind::Log => {
                "The last lines (default 200) of the log of a local Coqo mod developed in this \
                 workspace."
            }
            Kind::Restart => {
                "Restart a local Coqo mod developed in this workspace, its manifest read again, \
                 and return its state and the log lines since."
            }
            Kind::View => {
                "What a running local Coqo mod developed in this workspace renders in one of its \
                 panes or tabs for this workspace: the view tree, its title, its state and the \
                 parts Coqo would skip."
            }
        }
    }

    fn schema(self) -> Map<String, Value> {
        let id = json!({"type": "string", "minLength": 1, "description": "The mod's id, as in its coqo-mod.toml (`me.notes`)."});
        let schema = match self {
            Kind::Check => json!({
                "type": "object",
                "required": ["path"],
                "additionalProperties": false,
                "properties": {
                    "path": {"type": "string", "minLength": 1, "description": "The mod's folder (or its coqo-mod.toml): relative to the workspace's first folder, or absolute inside the workspace."},
                    "tree": {"type": "object", "description": "A view tree (one node) to check as the mod would send it in `view/render`."}
                }
            }),
            Kind::Log => json!({
                "type": "object",
                "required": ["id"],
                "additionalProperties": false,
                "properties": {
                    "id": id,
                    "lines": {"type": "integer", "minimum": 1, "maximum": LOG_LINES, "description": "How many of the last lines (default 200)."}
                }
            }),
            Kind::Restart => json!({
                "type": "object",
                "required": ["id"],
                "additionalProperties": false,
                "properties": { "id": id }
            }),
            Kind::View => json!({
                "type": "object",
                "required": ["id", "view"],
                "additionalProperties": false,
                "properties": {
                    "id": id,
                    "view": {"type": "string", "minLength": 1, "description": "The pane's or tab's id in its coqo-mod.toml."},
                    "kind": {"type": "string", "enum": ["pane", "tab"], "description": "Needed only when a pane and a tab have this id."},
                    "params": {"description": "A tab's params, as `open_tab` passes them (default null; at most 16 KiB of JSON)."}
                }
            }),
        };
        match schema {
            Value::Object(o) => o,
            _ => Map::new(),
        }
    }
}

#[derive(Debug)]
struct ModDevTool {
    kind: Kind,
    shared: Arc<Shared>,
}

impl DaemonTool for ModDevTool {
    fn info(&self) -> ToolInfo {
        ToolInfo {
            name: self.kind.name().to_owned(),
            title: None,
            description: self.kind.description().to_owned(),
            input_schema: self.kind.schema(),
            // `mod_view` changes nothing: a window opening the view does
            // the same.
            read_only: self.kind != Kind::Restart,
            provider: "coqod".to_owned(),
        }
    }

    fn call(
        &self,
        workspace: String,
        _session: String,
        args: Map<String, Value>,
    ) -> ToolFuture<'_> {
        Box::pin(async move {
            let roots = self.shared.roots(WorkspaceId(workspace.clone())).await?;
            match self.kind {
                Kind::Check => check(&roots, &args),
                Kind::Log => self.shared.log(&roots, &args).await,
                Kind::Restart => self.shared.restart(&roots, &args).await,
                Kind::View => self.shared.view(&roots, workspace, &args).await,
            }
        })
    }
}

/// The workspace's roots, canonical.
#[derive(Debug)]
struct Roots(Vec<PathBuf>);

impl Roots {
    /// The canonical form of `path` when it is inside a root; else why not.
    fn resolve(&self, path: &Path) -> Result<PathBuf, String> {
        let canonical = std::fs::canonicalize(path)
            .map_err(|e| format!("Can't open {}: {e}", path.display()))?;
        if self.0.iter().any(|root| canonical.starts_with(root)) {
            Ok(canonical)
        } else {
            Err(format!(
                "{} is outside this workspace's folders ({})",
                canonical.display(),
                self.list()
            ))
        }
    }

    fn list(&self) -> String {
        self.0
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl Shared {
    async fn roots(&self, workspace: WorkspaceId) -> Result<Roots, String> {
        let ws = self
            .workspaces
            .get(WorkspaceParams { id: workspace })
            .await
            .map_err(|e| e.message)?;
        // A root that can't be resolved now (removed from disk) holds
        // nothing to check.
        Ok(Roots(
            ws.roots
                .iter()
                .filter_map(|r| std::fs::canonicalize(&r.path).ok())
                .collect(),
        ))
    }

    /// The installed mod `id`, when it is a local one inside `roots`; else
    /// the refusal, saying why.
    async fn local_mod(&self, roots: &Roots, id: &str) -> Result<ModInfo, String> {
        let list = self.mods.list().await;
        if let Some(problem) = list.lock_problem {
            return Err(problem);
        }
        let Some(info) = list.mods.into_iter().find(|m| m.id == id) else {
            return Err(format!(
                "No installed mod has the id `{id}`. The user installs mods in Settings → Mods \
                 (\"From a local folder\" for one in development); an agent can't."
            ));
        };
        let ModSource::Local(local) = &info.source else {
            return Err(format!(
                "`{id}` is installed from a git repository. These tools only work on a local \
                 mod developed in this workspace."
            ));
        };
        roots.resolve(Path::new(&local.path)).map_err(|why| {
            format!(
                "`{id}` can't be used here: {why}. These tools only work on a local mod \
                 developed in this workspace."
            )
        })?;
        Ok(info)
    }

    async fn log(&self, roots: &Roots, args: &Map<String, Value>) -> ToolOutput {
        let id = str_arg(args, "id")?;
        let info = self.local_mod(roots, id).await?;
        let wanted = args
            .get("lines")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_LOG_LINES, |n| {
                usize::try_from(n).unwrap_or(LOG_LINES).clamp(1, LOG_LINES)
            });
        let mut lines = self.lines_after(id, None).await?;
        let total = lines.len();
        lines.drain(..total.saturating_sub(wanted));
        let mut text = format!(
            "{}: {}. The last {} of {total} log lines kept:",
            info.id,
            state_line(&info),
            lines.len()
        );
        if lines.is_empty() {
            text = format!("{}: {}. Its log is empty.", info.id, state_line(&info));
        }
        for line in &lines {
            text.push('\n');
            text.push_str(&log_text(line));
        }
        Ok((
            text,
            Some(json!({
                "id": info.id,
                "state": info.state,
                "message": info.message,
                "total": total,
                "lines": lines,
            })),
        ))
    }

    async fn restart(&self, roots: &Roots, args: &Map<String, Value>) -> ToolOutput {
        let id = str_arg(args, "id")?;
        let info = self.local_mod(roots, id).await?;
        match info.state {
            ModState::Off => {
                return Err(format!(
                    "`{id}` is turned off, so it wasn't restarted. {ASK_THE_USER}"
                ));
            }
            ModState::NeedsConsent => {
                return Err(format!(
                    "`{id}` needs the user's consent ({}), so it wasn't restarted. {ASK_THE_USER}",
                    info.message.as_deref().unwrap_or("it isn't granted")
                ));
            }
            _ => {}
        }
        // What the log and the list say from here on is this restart's.
        let since = self.mods.runtime.log(id).head();
        let mut changes = self
            .mods
            .changes
            .log
            .subscribe(None)
            .map_err(|e| e.message)?
            .events;
        let mut info = self
            .mods
            .restart_by_agent(id)
            .await
            .map_err(|e| e.message)?;
        let deadline = tokio::time::Instant::now() + RESTART_WAIT;
        while info.state == ModState::Starting {
            match tokio::time::timeout_at(deadline, changes.next()).await {
                Ok(Some(Ok(_))) => {}
                // The wait is over, or the change feed ended (the daemon
                // is stopping): answer what it is now.
                Ok(_) | Err(_) => break,
            }
            match self.mods.list().await.mods.into_iter().find(|m| m.id == id) {
                Some(now) => info = now,
                None => return Err(format!("`{id}` was removed meanwhile")),
            }
        }
        let lines = self.lines_after(id, Some(since)).await?;
        let mut text = format!("Restarted {id}: {}.", state_line(&info));
        if info.secrets_withheld {
            text.push_str(&format!(" {WITHHELD}"));
        }
        match info.state {
            ModState::Starting => text.push_str(&format!(
                " It was still starting after {} s; call mod_log to follow it.",
                RESTART_WAIT.as_secs()
            )),
            ModState::NeedsConsent => {
                text.push_str(" What it runs or asks for changed, so it didn't start. ");
                text.push_str(ASK_THE_USER);
            }
            ModState::Off => {
                text.push(' ');
                text.push_str(ASK_THE_USER);
            }
            _ => {}
        }
        for p in &info.problems {
            text.push('\n');
            text.push_str(&problem_text(p));
        }
        if lines.is_empty() {
            text.push_str("\nNo log lines since the restart.");
        } else {
            text.push_str("\nLog since the restart:");
            for line in &lines {
                text.push('\n');
                text.push_str(&log_text(line));
            }
        }
        Ok((
            text,
            Some(json!({
                "id": info.id,
                "state": info.state,
                "message": info.message,
                "problems": info.problems,
                "secretsWithheld": info.secrets_withheld,
                "lines": lines,
            })),
        ))
    }

    async fn view(
        &self,
        roots: &Roots,
        workspace: String,
        args: &Map<String, Value>,
    ) -> ToolOutput {
        let id = str_arg(args, "id")?;
        let view = str_arg(args, "view")?;
        let info = self.local_mod(roots, id).await?;
        match info.state {
            ModState::Running | ModState::Starting => {}
            ModState::Off => {
                return Err(format!("`{id}` is turned off. {ASK_THE_USER}"));
            }
            ModState::NeedsConsent => {
                return Err(format!(
                    "`{id}` needs the user's consent ({}). {ASK_THE_USER}",
                    info.message.as_deref().unwrap_or("it isn't granted")
                ));
            }
            ModState::Stopped | ModState::Crashed | ModState::Failed => {
                return Err(format!(
                    "`{id}` isn't running: {}. Read mod_log, fix it, then mod_restart.",
                    state_line(&info)
                ));
            }
        }
        // Only the views' ids are read: `contributions` also carries the
        // mod's settings, which never go into an answer.
        let kind = view_kind(&info.id, &info.contributions, view, args.get("kind"))?;
        let params = args.get("params").cloned().unwrap_or(Value::Null);
        if serde_json::to_vec(&params).map_or(usize::MAX, |v| v.len()) > MAX_VIEW_PARAMS {
            return Err(format!(
                "`params` is over {} KiB of JSON",
                MAX_VIEW_PARAMS / 1024
            ));
        }
        // Dropped on every way out of here, which lets the instance go.
        let feed = self
            .views
            .subscribe(ViewParams {
                mod_id: id.to_owned(),
                view: view.to_owned(),
                kind,
                workspace,
                params,
            })
            .await
            .map_err(|e| e.message)?;
        let update = settle(feed.events, self.view_wait).await;
        let Some(update) = update else {
            return Err("Coqo is stopping".to_owned());
        };
        Ok(view_answer(&info, view, kind, &update, self.view_wait))
    }

    /// The log lines of `id` kept now: all of them, or those after the
    /// sequence number `since` (all of them when those are gone already).
    async fn lines_after(&self, id: &str, since: Option<u64>) -> Result<Vec<ModLogLine>, String> {
        let params = || IdParams { id: id.to_owned() };
        let resumed = match since {
            Some(since) => self.mods.log(params(), Some(since)).await.ok(),
            None => None,
        };
        // Lines after `since` that the ring no longer keeps: all it keeps.
        let feed = match resumed {
            Some(feed) => feed,
            None => self.mods.log(params(), None).await.map_err(|e| e.message)?,
        };
        let head = feed.head;
        let mut events = feed.events;
        let mut lines = Vec::new();
        if head == 0 || since.is_some_and(|s| s >= head) {
            return Ok(lines);
        }
        // Everything up to the head is kept already, so nothing waits.
        while let Some(line) = events.next().await {
            let line = line.map_err(|e| e.message)?;
            let seq = line.seq;
            lines.push(line.event);
            if seq >= head {
                break;
            }
        }
        Ok(lines)
    }
}

/// Whether `view` is a pane or a tab of the mod: `kind` when given, else
/// the one it is; else why not.
fn view_kind(
    id: &str,
    c: &ModContributions,
    view: &str,
    kind: Option<&Value>,
) -> Result<ViewKind, String> {
    let pane = c.panes.iter().any(|p| p.id == view);
    let tab = c.tabs.iter().any(|t| t.id == view);
    match (kind.and_then(Value::as_str), pane, tab) {
        (Some("pane"), true, _) | (None, true, false) => Ok(ViewKind::Pane),
        (Some("tab"), _, true) | (None, false, true) => Ok(ViewKind::Tab),
        (None, true, true) => Err(format!(
            "`{view}` of `{id}` is a pane and a tab: say which with `kind`"
        )),
        (Some("pane"), false, true) => Err(format!("`{view}` of `{id}` is a tab, not a pane")),
        (Some("tab"), true, false) => Err(format!("`{view}` of `{id}` is a pane, not a tab")),
        (Some(other), _, _) if other != "pane" && other != "tab" => {
            Err("`kind` is `pane` or `tab`".to_owned())
        }
        _ => {
            let ids = |ids: Vec<&str>| {
                if ids.is_empty() {
                    "none".to_owned()
                } else {
                    ids.join(", ")
                }
            };
            Err(format!(
                "`{id}` has no pane or tab `{view}` (panes: {}; tabs: {})",
                ids(c.panes.iter().map(|p| p.id.as_str()).collect()),
                ids(c.tabs.iter().map(|t| t.id.as_str()).collect()),
            ))
        }
    }
}

/// Follow a view's updates until it has rendered and settled: the first
/// that isn't `loading`, then each next one until none comes for
/// [`VIEW_SETTLE`] and the tree shows no indeterminate `progress`. At most
/// `wait` in all. `None` when the feed ended first (the daemon stopping).
async fn settle<S>(mut events: S, wait: Duration) -> Option<ViewUpdate>
where
    S: futures_util::Stream<
            Item = Result<coqo_protocol::Sequenced<ViewUpdate>, coqo_protocol::ErrorObject>,
        > + Unpin,
{
    let deadline = tokio::time::Instant::now() + wait;
    let mut latest: Option<ViewUpdate> = None;
    loop {
        let until = match &latest {
            Some(u) if u.state != ViewState::Loading && !still_loading(u) => {
                deadline.min(tokio::time::Instant::now() + VIEW_SETTLE)
            }
            _ => deadline,
        };
        match tokio::time::timeout_at(until, events.next()).await {
            Ok(Some(Ok(next))) => latest = Some(next.event),
            // Settled, the wait is over, or the feed ended.
            Ok(Some(Err(_)) | None) | Err(_) => return latest,
        }
    }
}

/// Whether `update` is drawn but shows it is still loading: an
/// indeterminate `progress` (no `value`) anywhere in its tree.
fn still_loading(update: &ViewUpdate) -> bool {
    fn spins(node: &Value) -> bool {
        let Some(o) = node.as_object() else {
            return false;
        };
        if o.get("type").and_then(Value::as_str) == Some("progress") && o.get("value").is_none() {
            return true;
        }
        o.get("children")
            .and_then(Value::as_array)
            .is_some_and(|c| c.iter().any(spins))
    }
    update.tree.as_ref().is_some_and(spins)
}

/// `mod_view`'s answer for what `update` shows.
fn view_answer(
    info: &ModInfo,
    view: &str,
    kind: ViewKind,
    update: &ViewUpdate,
    wait: Duration,
) -> (String, Option<Value>) {
    let what = match kind {
        ViewKind::Pane => "pane",
        ViewKind::Tab => "tab",
    };
    let title = update.title.as_deref().map(|t| {
        if t.chars().count() > MAX_TITLE_CHARS {
            format!("{}…", t.chars().take(MAX_TITLE_CHARS).collect::<String>())
        } else {
            t.to_owned()
        }
    });
    let state = serde_json::to_value(update.state).unwrap_or_default();
    let mut text = format!(
        "{} {what} `{view}` (instance {}): {}",
        info.id,
        update.instance,
        state.as_str().unwrap_or_default().replace('_', " ")
    );
    if let Some(message) = &update.message {
        text.push_str(&format!(" ({message})"));
    }
    if let Some(title) = &title {
        text.push_str(&format!(", titled \"{title}\""));
    }
    text.push('.');
    let mut out = json!({
        "id": info.id,
        "view": view,
        "kind": what,
        "instance": update.instance,
        "state": state,
        "title": title,
        "message": update.message,
    });
    let secs = wait.as_secs_f32();
    match update.state {
        ViewState::Loading => text.push_str(&format!(
            " The mod hasn't rendered it after {secs} s. A mod answers each `view/open` with a \
             `view/render` for its instance. Read mod_log."
        )),
        ViewState::Failed if update.message.as_deref() == Some(super::views::TOO_LARGE) => {
            text.push_str(" Coqo dropped its tree for a limit; mod_log says which.");
        }
        ViewState::Ready => {}
        _ => text.push_str(" Read mod_log."),
    }
    let Some(tree) = &update.tree else {
        return (text, Some(out));
    };
    if still_loading(update) {
        text.push_str(&format!(
            " It was still loading (an indeterminate `progress`) after {secs} s."
        ));
    }
    let (root, skipped) = modview::parse_tree(tree);
    let nodes = root.count();
    text.push_str(&format!(" {nodes} node{} drawn", plural(nodes)));
    if skipped.is_empty() {
        text.push_str(", nothing skipped.");
    } else {
        text.push_str(&format!(
            ", {} part{} skipped:",
            skipped.len(),
            plural(skipped.len())
        ));
    }
    let listed: Vec<Value> = skipped
        .iter()
        .take(MAX_SKIPPED_LISTED)
        .map(|s| json!({ "path": s.path, "reason": s.reason }))
        .collect();
    for s in skipped.iter().take(MAX_SKIPPED_LISTED) {
        let at = if s.path.is_empty() {
            "(the root)"
        } else {
            &s.path
        };
        text.push_str(&format!("\n  {at}: {}", s.reason));
    }
    if skipped.len() > MAX_SKIPPED_LISTED {
        text.push_str(&format!(
            "\n  and {} more",
            skipped.len() - MAX_SKIPPED_LISTED
        ));
    }
    let json = tree.to_string();
    let cut = json.len() > MAX_VIEW_ANSWER;
    out["nodes"] = json!(nodes);
    out["skipped"] = json!(listed);
    out["skippedTotal"] = json!(skipped.len());
    out["bytes"] = json!(json.len());
    out["cut"] = json!(cut);
    if cut {
        let mut end = MAX_VIEW_ANSWER;
        while !json.is_char_boundary(end) {
            end -= 1;
        }
        text.push_str(&format!(
            "\nTree, cut at {} KiB of {} KiB:\n{} [cut]",
            MAX_VIEW_ANSWER / 1024,
            json.len().div_ceil(1024),
            &json[..end]
        ));
    } else {
        text.push_str(&format!("\nTree:\n{json}"));
        out["tree"] = tree.clone();
    }
    (text, Some(out))
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `mod_check`.
fn check(roots: &Roots, args: &Map<String, Value>) -> ToolOutput {
    let path = Path::new(str_arg(args, "path")?);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        roots
            .0
            .first()
            .ok_or("this workspace has no folder")?
            .join(path)
    };
    let mut dir = roots.resolve(&path)?;
    if dir.is_file() && dir.file_name().is_some_and(|n| n == manifest::FILE_NAME) {
        dir.pop();
    }
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    // The manifest itself must be in a root too: through a symlink out,
    // its problems would name what is in another file (#1025).
    // It is read where it was checked, with no symlink followed on the way
    // (#1031): one swapped in since isn't read.
    let mut file = dir.join(manifest::FILE_NAME);
    if std::fs::symlink_metadata(&file).is_ok() {
        file = roots.resolve(&file)?;
    }
    #[cfg(test)]
    tests::between_check_and_read();
    let checked = manifest::read_opened(&dir, crate::confined::open_file(&file));
    let problems = super::problems(&checked);
    let errors = checked.errors().count();
    let warnings = checked.warnings().count();
    let mut text = format!(
        "{} in {}: {}",
        manifest::FILE_NAME,
        dir.display(),
        verdict(errors, warnings)
    );
    for p in &problems {
        text.push('\n');
        text.push_str(&problem_text(p));
    }
    let mut out = json!({
        "folder": dir.to_string_lossy(),
        "valid": errors == 0,
        "problems": problems,
    });
    if let Some(m) = &checked.manifest {
        describe(m, &mut text, &mut out);
    }
    if let Some(tree) = args.get("tree") {
        text.push('\n');
        text.push_str(&check_tree(tree, &mut out));
    }
    Ok((text, Some(out)))
}

fn verdict(errors: usize, warnings: usize) -> String {
    let n =
        |count: usize, what: &str| format!("{count} {what}{}", if count == 1 { "" } else { "s" });
    match (errors, warnings) {
        (0, 0) => "valid.".to_owned(),
        (0, w) => format!("valid, with {}.", n(w, "warning")),
        (e, 0) => format!("{}; the mod can't load.", n(e, "error")),
        (e, w) => format!(
            "{} and {}; the mod can't load.",
            n(e, "error"),
            n(w, "warning")
        ),
    }
}

/// A valid manifest's consent inputs and contributions, into the text and
/// the structured answer.
fn describe(m: &Manifest, text: &mut String, out: &mut Value) {
    let hash = coqo_mods::consent_sha256(m);
    let p = &m.permissions;
    let coqo: Vec<&str> = p.coqo.iter().map(|p| p.id()).collect();
    let tools: Vec<Value> = m
        .tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.input_schema,
            })
        })
        .collect();
    let contributions = super::contributions(m);
    out["id"] = json!(m.id);
    out["name"] = json!(m.name);
    out["version"] = json!(m.version.to_string());
    out["consent"] = json!({
        "consentSha256": hash,
        "api": m.api,
        "run": m.run,
        "permissions": {
            "coqo": coqo,
            "network": p.network,
            "processes": p.processes,
            "files": p.files,
        },
        "tools": tools,
    });
    out["contributions"] = serde_json::to_value(&contributions).unwrap_or_default();

    let list = |items: &[String]| {
        if items.is_empty() {
            "none".to_owned()
        } else {
            items.join(", ")
        }
    };
    let names = |ids: Vec<&str>| list(&ids.into_iter().map(str::to_owned).collect::<Vec<_>>());
    text.push_str(&format!(
        "\n`{}` {} {}\nConsent hash {hash}, over (a change to any of these needs the user's consent again):\n  api: {}\n  run: {}\n  permissions.coqo: {}\n  permissions.network: {}\n  permissions.processes: {}\n  permissions.files: {}\n  tools: {}",
        m.id,
        m.name,
        m.version,
        m.api,
        m.run.join(" "),
        names(coqo.clone()),
        list(&p.network),
        list(&p.processes),
        list(&p.files),
        names(m.tools.iter().map(|t| t.name.as_str()).collect()),
    ));
    text.push_str(&format!(
        "\nContributions: tabs {}; panes {}; commands {}; status items {}",
        names(contributions.tabs.iter().map(|t| t.id.as_str()).collect()),
        names(contributions.panes.iter().map(|p| p.id.as_str()).collect()),
        names(
            contributions
                .commands
                .iter()
                .map(|c| c.id.as_str())
                .collect()
        ),
        names(
            contributions
                .status_items
                .iter()
                .map(|s| s.id.as_str())
                .collect()
        ),
    ));
}

/// Read `tree` as coqod and the UI would: coqod's limits, then the UI's
/// node-by-node parse. Its summary line(s); the details go into `out`.
fn check_tree(tree: &Value, out: &mut Value) -> String {
    let dropped = super::views::check_tree(tree).err();
    let (root, skipped) = modview::parse_tree(tree);
    let skipped: Vec<Value> = skipped
        .iter()
        .map(|s| json!({ "path": s.path, "reason": s.reason }))
        .collect();
    out["tree"] = json!({
        "nodes": root.count(),
        "dropped": dropped,
        "skipped": skipped,
    });
    if let Some(why) = &dropped {
        return format!(
            "Tree: coqod would drop it, because {why}; the view would show \"This view is too large to show\"."
        );
    }
    if skipped.is_empty() {
        return format!("Tree: {} nodes, nothing skipped.", root.count());
    }
    let mut text = format!(
        "Tree: {} nodes drawn, {} part{} skipped:",
        root.count(),
        skipped.len(),
        if skipped.len() == 1 { "" } else { "s" }
    );
    for s in &skipped {
        let path = s["path"].as_str().unwrap_or_default();
        let at = if path.is_empty() { "(the root)" } else { path };
        text.push_str(&format!(
            "\n  {at}: {}",
            s["reason"].as_str().unwrap_or_default()
        ));
    }
    text
}

fn str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("`{key}` (a string) is required"))
}

fn state_line(info: &ModInfo) -> String {
    let state = match info.state {
        ModState::Off => "off",
        ModState::Starting => "starting",
        ModState::Running => "running",
        ModState::Stopped => "stopped",
        ModState::Crashed => "crashed",
        ModState::Failed => "failed",
        ModState::NeedsConsent => "needs consent",
    };
    match &info.message {
        Some(message) => format!("{state} ({message})"),
        None => state.to_owned(),
    }
}

fn problem_text(p: &ModProblem) -> String {
    let severity = match p.severity {
        ProblemSeverity::Error => "error",
        ProblemSeverity::Warning => "warning",
    };
    if p.field.is_empty() {
        format!("{severity}: {}", p.message)
    } else {
        format!("{severity} {}: {}", p.field, p.message)
    }
}

/// One log line as text: `stderr: boom`, `coqo/info: Running`.
fn log_text(line: &ModLogLine) -> String {
    let source = match line.source {
        ModLogSource::Coqo => "coqo",
        ModLogSource::Stderr => "stderr",
        ModLogSource::Stdout => "stdout",
        ModLogSource::Mod => "mod",
    };
    let level = line.level.map(|l| match l {
        LogLevel::Error => "/error",
        LogLevel::Warn => "/warn",
        LogLevel::Info => "/info",
        LogLevel::Debug => "/debug",
    });
    format!(
        "{source}{}: {}{}",
        level.unwrap_or_default(),
        line.text,
        if line.cut { " [cut]" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    thread_local! {
        /// What `check` runs between checking the manifest's path and
        /// reading it: the seam a test swaps a path in (#1031).
        static BETWEEN: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    pub(super) fn between_check_and_read() {
        if let Some(f) = BETWEEN.with(|b| b.borrow_mut().take()) {
            f();
        }
    }

    #[test]
    fn a_path_is_inside_only_when_its_canonical_form_is() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("mod")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let roots = Roots(vec![std::fs::canonicalize(&root).unwrap()]);
        assert!(roots.resolve(&root.join("mod")).is_ok());
        assert!(roots.resolve(&root).is_ok());
        assert!(roots.resolve(&root.join("mod/../../outside")).is_err());
        // A name that merely starts like the root is not inside it.
        std::fs::create_dir_all(tmp.path().join("ws2")).unwrap();
        assert!(roots.resolve(&tmp.path().join("ws2")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
            let e = roots.resolve(&root.join("link")).unwrap_err();
            assert!(e.contains("outside this workspace"), "{e}");
        }
    }

    /// A manifest that is a symlink out of the roots isn't read: its
    /// problems would name what is in the file it points at (#1025).
    #[cfg(unix)]
    #[test]
    fn mod_check_doesnt_follow_a_manifest_out_of_the_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("dev")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("credentials.toml"),
            "[registry]\ntoken = \"x\"\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            outside.join("credentials.toml"),
            root.join("dev").join(manifest::FILE_NAME),
        )
        .unwrap();
        let roots = Roots(vec![std::fs::canonicalize(&root).unwrap()]);
        for path in ["dev", "dev/coqo-mod.toml"] {
            let mut args = Map::new();
            args.insert("path".into(), Value::String(path.into()));
            let e = check(&roots, &args).unwrap_err();
            assert!(e.contains("outside this workspace"), "{path}: {e}");
            assert!(!e.contains("registry"), "{path}: {e}");
        }
    }

    /// The manifest checked inside the root, then swapped for a symlink to
    /// a file outside before it is read: what is read is never the file
    /// outside (#1031).
    #[cfg(unix)]
    #[test]
    fn mod_check_reads_the_manifest_it_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("dev")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("credentials.toml");
        std::fs::write(&secret, "[registry]\ntoken = \"x\"\n").unwrap();
        let manifest = root.join("dev").join(manifest::FILE_NAME);
        std::fs::write(&manifest, "id = \"dev\"\n").unwrap();
        let roots = Roots(vec![std::fs::canonicalize(&root).unwrap()]);
        for path in ["dev", "dev/coqo-mod.toml"] {
            let (swapped, secret) = (manifest.clone(), secret.clone());
            BETWEEN.with(|b| {
                *b.borrow_mut() = Some(Box::new(move || {
                    std::fs::remove_file(&swapped).unwrap();
                    std::os::unix::fs::symlink(&secret, &swapped).unwrap();
                }));
            });
            let mut args = Map::new();
            args.insert("path".into(), Value::String(path.into()));
            let text = match check(&roots, &args) {
                Ok(out) => format!("{out:?}"),
                Err(e) => e,
            };
            assert!(!text.contains("registry"), "{path}: {text}");
            // Back to a manifest in the root for the next round.
            std::fs::remove_file(&manifest).unwrap();
            std::fs::write(&manifest, "id = \"dev\"\n").unwrap();
        }
    }

    #[test]
    fn verdicts_count_errors_and_warnings() {
        assert_eq!(verdict(0, 0), "valid.");
        assert_eq!(verdict(0, 2), "valid, with 2 warnings.");
        assert_eq!(verdict(1, 0), "1 error; the mod can't load.");
        assert_eq!(verdict(2, 1), "2 errors and 1 warning; the mod can't load.");
    }

    #[test]
    fn a_view_is_the_pane_or_the_tab_it_names() {
        use coqo_protocol::methods::mods::{ModPane, ModTab};
        let pane = |id: &str| ModPane {
            id: id.into(),
            title: id.into(),
            order: 0,
            icon: None,
        };
        let tab = |id: &str| ModTab {
            id: id.into(),
            title: id.into(),
            icon: None,
        };
        let c = ModContributions {
            panes: vec![pane("recent"), pane("both")],
            tabs: vec![tab("notes"), tab("both")],
            ..ModContributions::default()
        };
        let kind = |view: &str, kind: Option<&str>| {
            view_kind("me.x", &c, view, kind.map(|k| json!(k)).as_ref())
        };
        assert_eq!(kind("recent", None), Ok(ViewKind::Pane));
        assert_eq!(kind("notes", None), Ok(ViewKind::Tab));
        assert_eq!(kind("notes", Some("tab")), Ok(ViewKind::Tab));
        assert_eq!(kind("both", Some("pane")), Ok(ViewKind::Pane));
        assert_eq!(kind("both", Some("tab")), Ok(ViewKind::Tab));
        assert!(
            kind("both", None)
                .unwrap_err()
                .contains("say which with `kind`")
        );
        assert!(
            kind("recent", Some("tab"))
                .unwrap_err()
                .contains("is a pane, not a tab")
        );
        assert!(
            kind("notes", Some("pane"))
                .unwrap_err()
                .contains("is a tab, not a pane")
        );
        assert!(
            kind("recent", Some("view"))
                .unwrap_err()
                .contains("`pane` or `tab`")
        );
        let e = kind("nope", None).unwrap_err();
        assert!(
            e.contains("no pane or tab `nope` (panes: recent, both; tabs: notes, both)"),
            "{e}"
        );
    }

    #[test]
    fn only_an_indeterminate_progress_is_still_loading() {
        let update = |tree: Value| ViewUpdate {
            instance: 1,
            state: ViewState::Ready,
            tree: Some(tree),
            title: None,
            message: None,
        };
        let spinner = json!({ "type": "progress", "label": "Loading" });
        assert!(still_loading(&update(spinner.clone())));
        assert!(still_loading(&update(
            json!({ "type": "section", "children": [{ "type": "stack", "children": [spinner] }] })
        )));
        assert!(!still_loading(&update(
            json!({ "type": "progress", "value": 0.4 })
        )));
        assert!(!still_loading(&update(
            json!({ "type": "text", "text": "progress" })
        )));
    }

    #[test]
    fn tools_never_offer_what_is_the_users() {
        // Names and every argument: nothing installs, enables, disables,
        // removes, consents, or touches settings or secrets.
        for kind in Kind::ALL {
            let name = kind.name();
            let schema = Value::Object(kind.schema()).to_string();
            for word in [
                "install", "enable", "disable", "remove", "consent", "grant", "setting", "secret",
            ] {
                assert!(!name.contains(word), "{name}");
                assert!(!schema.contains(&format!("\"{word}")), "{name}: {schema}");
            }
        }
    }
}
