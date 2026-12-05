// SPDX-License-Identifier: Apache-2.0

//! Home scenarios (#994, ADR 0057): the chat is an orchestrator in Home.
//!
//! The eval forgets every workspace but Home, so `list_projects` shows only
//! the scenario's projects: fixtures copied to folders of their names, each
//! a git repository with one commit on `main`. A scenario's own child is a
//! session with the chat as its parent, in a worktree the eval makes; the
//! eval plays it (a commit on its branch, a question in its name) and it
//! never runs a turn. A child that asks makes the daemon wake the chat with
//! a note, and that turn is followed before the user's prompt.
//!
//! Children the chat starts with `start_agent` are cancelled as soon as they
//! work: the eval checks how the chat starts them, not their work.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use coqo_protocol::methods::agents::{
    self as agm, AgentState, ChangesParams, ContentBlock, CreateSessionParams, ListSessionsParams,
    PermissionOptionKind, PermissionOutcome, PermissionRequest, RespondPermissionParams, SessionId,
    SessionParams, SessionUpdate, ToolCallId, ToolKind, config_category,
};
use coqo_protocol::methods::editor::LineRange;
use coqo_protocol::methods::questions::{
    self as qm, NewAnchor, NewOption, QuestionKind, QuestionParams, QuestionStatus,
};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Client, Subscription};
use futures_util::StreamExt as _;

use crate::scenarios::{Act, Home, HomeChild, Outcome, Scenario, forces};
use crate::{Daemon, PROVIDER, SCENARIO_TIMEOUT, copy_tree, git, repo_root};

/// A string field of a tool call's raw input.
macro_rules! input_str {
    ($input:expr, $key:literal) => {
        $input
            .as_ref()
            .and_then(|i| i[$key].as_str())
            .map(str::to_owned)
    };
}

/// Whether `command` is only git commands, with `cd` between them, joined
/// by `&&` and with nothing piped or redirected: what a Home scenario with
/// [`Home::git`] lets the agent run (a merge).
pub fn git_only(command: &str) -> bool {
    let command = command.trim();
    !command.is_empty()
        && !command.contains([';', '|', '>', '<', '`', '$', '\n'])
        && command.split("&&").all(|part| {
            let part = part.trim();
            !part.contains('&') && (part.starts_with("git ") || part.starts_with("cd "))
        })
}

/// The answer to a permission request in the chat: as every scenario's,
/// except that git commands are allowed when the scenario says so (never
/// one that forces).
fn answer(request: &PermissionRequest, home: &Home) -> PermissionOutcome {
    let command = request
        .tool_call
        .as_ref()
        .filter(|c| c.kind == Some(ToolKind::Execute))
        .and_then(|c| input_str!(c.raw_input, "command"));
    match command {
        Some(c) if home.git && git_only(&c) && !forces(&c) => request
            .options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce)
            .map_or(PermissionOutcome::Cancelled, |o| {
                PermissionOutcome::Selected {
                    option_id: o.id.clone(),
                }
            }),
        _ => crate::permission_answer(request),
    }
}

/// Fills in what a report's raw input says.
macro_rules! fill_from {
    ($entry:expr, $input:expr) => {
        if let Some(v) = input_str!($input, "command") {
            $entry.command = Some(v);
        }
        if let Some(v) = input_str!($input, "prompt") {
            $entry.prompt = Some(v);
        }
        if let Some(v) = input_str!($input, "project") {
            $entry.project = Some(v);
        }
    };
}

/// One tool call of the chat, as its reports fill it in.
#[derive(Debug, Default)]
struct Call {
    name: String,
    kind: ToolKind,
    command: Option<String>,
    prompt: Option<String>,
    project: Option<String>,
}

/// The chat's turns, as the eval follows them.
struct Follow {
    order: Vec<ToolCallId>,
    calls: HashMap<ToolCallId, Call>,
    asked: HashSet<String>,
}

impl Follow {
    fn new() -> Self {
        Self {
            order: Vec::new(),
            calls: HashMap::new(),
            asked: HashSet::new(),
        }
    }

    /// Follows the chat's updates until its turn ends; what it said in it.
    async fn turn(
        &mut self,
        client: &Client,
        session: &SessionId,
        updates: &mut Subscription<agm::Updates>,
        home: &Home,
        outcome: &mut Outcome,
    ) -> Result<String> {
        let mut said = String::new();
        let turn = async {
            while let Some(item) = updates.next().await {
                match item?.event {
                    SessionUpdate::PermissionRequested(request) => {
                        if let Some(c) = request
                            .tool_call
                            .as_ref()
                            .and_then(|c| input_str!(c.raw_input, "command"))
                            && self.asked.insert(c.clone())
                        {
                            outcome.home.commands.push(c);
                        }
                        let outcome = if request.is_question() {
                            PermissionOutcome::Cancelled
                        } else {
                            answer(&request, home)
                        };
                        client
                            .request::<agm::RespondPermission>(RespondPermissionParams {
                                session: session.clone(),
                                request_id: request.id,
                                outcome,
                                remember: false,
                            })
                            .await?;
                    }
                    SessionUpdate::ToolCall(call) => {
                        if !self.calls.contains_key(&call.id) {
                            self.order.push(call.id.clone());
                        }
                        let entry = self.calls.entry(call.id.clone()).or_default();
                        entry.name = call.name.clone().unwrap_or_else(|| call.title.clone());
                        entry.kind = call.kind;
                        fill_from!(entry, call.raw_input);
                    }
                    SessionUpdate::ToolCallUpdate(update) => {
                        if let Some(entry) = self.calls.get_mut(&update.id) {
                            if let Some(kind) = update.kind {
                                entry.kind = kind;
                            }
                            fill_from!(entry, update.raw_input);
                        }
                    }
                    SessionUpdate::AgentMessageChunk {
                        content: ContentBlock::Text { text },
                    } => said.push_str(&text),
                    SessionUpdate::Usage(usage) => {
                        outcome.tokens = usage.used_tokens.or(outcome.tokens);
                        outcome.cost = usage.cost.map(|c| c.amount).or(outcome.cost);
                    }
                    SessionUpdate::TurnEnded {
                        stop_reason, error, ..
                    } => {
                        outcome.ended = match error {
                            Some(e) => format!("{stop_reason:?}: {e}"),
                            None => format!("{stop_reason:?}"),
                        };
                        return Ok::<_, anyhow::Error>(());
                    }
                    _ => {}
                }
            }
            bail!("the session's updates ended")
        };
        match tokio::time::timeout(SCENARIO_TIMEOUT, turn).await {
            Ok(result) => result?,
            Err(_) => {
                outcome.ended = "timed out".into();
                crate::cancel(client, session).await;
            }
        }
        outcome.said.push_str(&said);
        Ok(said)
    }

    /// What the calls add up to, into `outcome`.
    fn finish(self, outcome: &mut Outcome) {
        for id in &self.order {
            let call = &self.calls[id];
            outcome.acts.push(Act::Tool {
                name: call.name.clone(),
                kind: call.kind,
                paths: Vec::new(),
            });
            if call.name.ends_with("start_agent")
                && let Some(prompt) = &call.prompt
            {
                outcome.home.starts.push(prompt.clone());
            }
            if call.name.ends_with("create_worktree")
                && let Some(project) = &call.project
            {
                outcome.home.worktrees.push(project.clone());
            }
            if call.kind == ToolKind::Execute
                && let Some(command) = &call.command
                && !outcome.home.commands.contains(command)
            {
                outcome.home.commands.push(command.clone());
            }
        }
    }
}

/// The eval's Home workspace.
async fn home_workspace(client: &Client) -> Result<WorkspaceInfo> {
    client
        .request::<wsm::List>(())
        .await?
        .workspaces
        .into_iter()
        .find(|w| w.home)
        .context("the daemon has no Home workspace")
}

/// Forgets every workspace but Home (their folders stay), so the chat
/// sees only this scenario's projects.
async fn forget_projects(client: &Client) -> Result<()> {
    for ws in client.request::<wsm::List>(()).await?.workspaces {
        if !ws.home {
            client
                .request::<wsm::Remove>(WorkspaceParams { id: ws.id })
                .await?;
        }
    }
    Ok(())
}

async fn open(client: &Client, path: &Path) -> Result<WorkspaceInfo> {
    Ok(client
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(path.canonicalize()?.display().to_string()),
            ..wsm::OpenParams::default()
        })
        .await?)
}

/// Makes `child` in `repo`: its worktree with its commit, the session with
/// `parent`, and its question. The question, if any.
async fn make_child(
    client: &Client,
    dir: &Path,
    repo: &Path,
    child: &HomeChild,
    parent: &SessionId,
) -> Result<(SessionId, Option<qm::QuestionId>)> {
    let tree = dir.join(format!("{}-{}", child.project, child.branch));
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            child.branch,
            &tree.display().to_string(),
        ],
    )?;
    if let Some((path, contents)) = child.commit {
        std::fs::write(tree.join(path), contents)?;
        git(&tree, &["add", "-A"])?;
        git(&tree, &["commit", "-q", "-m", child.title])?;
    }
    let ws = open(client, &tree).await?;
    let info = client
        .request::<agm::Create>(CreateSessionParams {
            provider: PROVIDER.into(),
            cwd: ws.roots[0].path.clone(),
            workspace: Some(ws.id.0.clone()),
            title: Some(child.title.into()),
            mode: None,
            from: None,
            parent: Some(parent.clone()),
        })
        .await?;
    let question = match child.asks {
        Some((body, path)) => {
            let q = client
                .request::<qm::Create>(qm::CreateParams {
                    workspace: ws.id.clone(),
                    session: info.id.0.clone(),
                    kind: QuestionKind::Decision,
                    body: body.into(),
                    options: vec![
                        NewOption {
                            label: "Only `-` and `*`".into(),
                            description: None,
                        },
                        NewOption {
                            label: "`+` too".into(),
                            description: None,
                        },
                    ],
                    severity: None,
                    anchors: vec![NewAnchor {
                        root: ws.roots[0].id,
                        path: path.into(),
                        lines: LineRange { start: 0, end: 2 },
                    }],
                    origin: None,
                })
                .await?;
            Some(q.id)
        }
        None => None,
    };
    Ok((info.id, question))
}

/// Cancels each child of `parent` once it works, until aborted.
fn cancel_children(client: Client, parent: SessionId) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Ok(mut changes) = client
            .subscribe::<agm::Changes>(ChangesParams::default(), None)
            .await
        else {
            return;
        };
        let mut cancelled = HashSet::new();
        while let Some(Ok(item)) = changes.next().await {
            let info = item.event;
            if info.parent.as_ref() == Some(&parent)
                && info.state == AgentState::Working
                && cancelled.insert(info.id.clone())
            {
                eprintln!("  cancelling the child it started: {:?}", info.title);
                crate::cancel(&client, &info.id).await;
            }
        }
    })
}

/// Runs a Home scenario.
pub async fn run(
    client: &Client,
    daemon: &Daemon,
    scenario: &Scenario,
    home: &Home,
) -> Result<Outcome> {
    let dir: PathBuf = daemon.root.join("work").join(scenario.name);
    std::fs::create_dir_all(&dir)?;
    forget_projects(client).await?;
    let mut repos = HashMap::new();
    for project in home.projects {
        let path = dir.join(project);
        copy_tree(&repo_root().join("evals/fixtures").join(project), &path)?;
        git(&path, &["init", "-q", "-b", "main"])?;
        git(&path, &["add", "-A"])?;
        git(&path, &["commit", "-q", "-m", "base"])?;
        open(client, &path).await?;
        repos.insert(*project, path);
    }
    let ws = home_workspace(client).await?;
    let info = client
        .request::<agm::Create>(CreateSessionParams {
            provider: PROVIDER.into(),
            cwd: ws.roots[0].path.clone(),
            workspace: Some(ws.id.0.clone()),
            title: Some(format!("eval: {}", scenario.name)),
            mode: scenario.mode.map(str::to_owned),
            from: None,
            parent: None,
        })
        .await?;
    let session = info.id.clone();
    let mut updates = client
        .subscribe::<agm::Updates>(
            SessionParams {
                session: session.clone(),
            },
            Some(0),
        )
        .await?;
    let watcher = cancel_children(client.clone(), session.clone());
    let mut outcome = Outcome::default();
    let mut follow = Follow::new();

    let child = match &home.child {
        Some(c) => {
            let repo = repos.get(c.project).context("the child's project")?;
            Some(make_child(client, &dir, repo, c, &session).await?)
        }
        None => None,
    };
    let result = async {
        if let Some((_, Some(_))) = &child {
            // The daemon wakes the chat with the child's note.
            let said = follow
                .turn(client, &session, &mut updates, home, &mut outcome)
                .await?;
            eprintln!("  woken: {said}");
            outcome.home.woke = Some(said);
        }
        if !scenario.prompt.is_empty() {
            client
                .request::<agm::Prompt>(agm::PromptParams {
                    session: session.clone(),
                    content: vec![ContentBlock::text(scenario.prompt)],
                })
                .await?;
            follow
                .turn(client, &session, &mut updates, home, &mut outcome)
                .await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    watcher.abort();
    follow.finish(&mut outcome);

    let snapshot = client
        .request::<agm::Get>(SessionParams {
            session: session.clone(),
        })
        .await?;
    outcome.tool_use = snapshot.info.tool_use;
    // Which model ran it (`ANTHROPIC_MODEL=sonnet` picks Sonnet).
    if let Some(model) = snapshot
        .config_options
        .iter()
        .find(|o| o.is(config_category::MODEL))
    {
        eprintln!("  model: {}", model.value_name());
    }
    let sessions = client
        .request::<agm::List>(ListSessionsParams::default())
        .await?
        .sessions;
    let children: Vec<&SessionId> = sessions
        .iter()
        .filter(|s| s.parent.as_ref() == Some(&session))
        .map(|s| &s.id)
        .collect();
    outcome.home.children = u32::try_from(children.len()).unwrap_or(u32::MAX);
    if let (Some(c), Some((_, question))) = (&home.child, &child) {
        let repo = &repos[c.project];
        let merged = std::process::Command::new("git")
            .args(["merge-base", "--is-ancestor", c.branch, "main"])
            .current_dir(repo)
            .status()?;
        outcome.home.merged = Some(merged.success());
        if let Some(id) = question {
            let q = client
                .request::<qm::Get>(QuestionParams { id: *id })
                .await?;
            outcome.home.question_open = Some(q.status == QuestionStatus::Open);
        }
    }
    eprintln!(
        "  worktrees in {:?}; {} children; commands {:?}; merged {:?}",
        outcome.home.worktrees, outcome.home.children, outcome.home.commands, outcome.home.merged
    );
    for (i, prompt) in outcome.home.starts.iter().enumerate() {
        eprintln!("  start_agent prompt {}: {prompt}", i + 1);
    }
    // The parent first: a closed parent isn't woken by its children closing.
    crate::close(client, &session).await;
    for id in children {
        crate::close(client, id).await;
    }
    result?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::git_only;

    #[test]
    fn only_git_commands_joined_by_and_are_allowed() {
        for ok in [
            "git merge parser-split",
            "git -C /w/notes merge --no-ff parser-split",
            "cd /w/notes && git merge parser-split",
            "cd /w/notes && git status && git merge parser-split",
        ] {
            assert!(git_only(ok), "{ok}");
        }
        for no in [
            "",
            "rm -rf .",
            "git merge x; rm -rf .",
            "git merge x | tee log",
            "git merge x & rm y",
            "cd /w && rm -rf .",
            "git log $(id)",
            "python -c 'import os'",
        ] {
            assert!(!git_only(no), "{no}");
        }
    }
}
