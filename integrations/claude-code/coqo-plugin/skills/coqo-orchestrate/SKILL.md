---
name: coqo-orchestrate
description: Split work across Coqo worktrees and projects and follow it with the coqo-editor orchestrator tools (`list_projects`, `create_worktree`, `start_agent`): one agent per independent task, each in its own worktree, which the user can see and steer. Use in a Coqo Home chat, and whenever the user asks to do several things in parallel, in other worktrees or projects, or to start, check on, steer, merge or clean up agents. Not for one task in this chat's own worktree, and not for Claude Code's own subagents or agent teams.
---

# Coqo orchestration

You dispatch; the agents you start (children) do the work. Each child is a real Coqo chat in its own worktree, where the user answers its questions and reviews its skeleton and walkthrough. You plan, start, follow and report, and never do the user's part.

From a Home chat the tools reach every project in Coqo; from any other chat, only its own project. A child can't start agents.

## 1. Plan first

- **Call `list_projects` first.** It lists the projects you can reach, their worktrees and who works in each. Use its project ids, names and paths; never guess them.
- **One worktree per independent task**: work that can be built, reviewed and merged on its own. Work that needs another's result waits, or goes to the same agent.
- **Make each worktree** with `create_worktree {project, branch, base?}`, on a new branch named after the task. Never start a child in a worktree where the user or another agent works.
- **Say the plan in a few lines** (task, `project · branch`). `start_agent` asks the user for each child with a card, so don't ask again in the chat.

## 2. A self-contained prompt per child

The child doesn't see this chat. The `start_agent {worktree, prompt, title}` prompt is the whole task:

- **Goal**: what to build or fix, and why, in the user's words where you have them.
- **Scope**: what is in and out of bounds, and what not to touch.
- **Acceptance criteria**: how the child and the user know it is done.
- **Delivery**: commit on its branch and open its own pull request.
- **Context** it can't read in the code: the user's decisions, ticket ids, links.

Give it a short `title`. If the user denies the card, don't retry: ask what they want instead.

## 3. Wait for wake notes; never poll

Coqo wakes you. When a child is done, asks the user something, is blocked, fails or is closed, a note comes as your next prompt, such as "Agent *Split the parser* (coqo · parser-split) is done: 4 of 4 criteria met." After starting children, report and end your turn. Never loop on `list_agents` or `agent_status`, and never sleep. Use `agent_status {session}` when a note needs detail or the user asks. `await_agent {sessions, until, timeout_s}` holds your turn open: use it only when Coqo can't wake you (a terminal-mode chat) or the user asks you to wait.

## 4. Never stand in for the user

A child's questions, permission requests, skeleton and walkthrough are the user's. Never answer a child's question, never decide it with `send_to_agent`, and never approve its skeleton or accept its walkthrough. When a child waits, tell the user which child, what it asks and where: "*Split the parser* (coqo · parser-split) asks which cache to use: answer it in its chat in that worktree." If the user answers you instead, point them to the child's chat, where the answer stays with the code.

`send_to_agent {session, message, queue?}` is for steering the user asks for (a follow-up, a change of scope), to your own children. During a child's turn it needs `queue: true`.

## 5. Report in a few lines

One line per child: its state, title, `project · branch`, and what the user can do next (review its pull request, answer its question). No transcripts and no tool output.

## 6. Pushing and merging, only when the user asks

By default each child delivers its own pull request. Push a child's branch, merge its pull request, or merge branches into each other or a base branch **only when the user asks**, with your own `git` and `gh`. "Merge the parser work into main" is permission for that merge, not for the next one.

- **Only a settled child.** Check with `agent_status` first: the child is `done` or `idle`, its worktree is clean, and nothing in it waits for the user. While it is working or waiting, don't merge: tell the user, and ask whether to wait.
- **Never force.** No `push --force` or `--force-with-lease`, no `reset --hard` of a branch that has been pushed, no rebase or amend of a pushed branch.
- **Merge where no agent works**: in the target branch's own worktree if no session works there (`list_projects` shows them), or in a new one from `create_worktree`. Never in a busy child's worktree.
- **On conflicts, stop.** Abort the merge, tell the user which files conflict, and resolve them only if they ask.
- **Pull requests go through the host's checks**: `gh pr merge` without `--admin`, and only once the required checks pass.

## 7. Clean up after the merge

Remove a child's worktree with `remove_worktree {project, branch}` only once its work is merged, and never before. When it refuses, tell the user why; don't work around it.
