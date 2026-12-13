---
title: Agent tools
description: The tools Coqo gives an agent through its editor server.
---

Coqo gives each agent session extra tools through an MCP server named `coqo-editor`. The tools cover your editor, you and Coqo's features. Reading and searching files stay with the agent's own tools.

## Your editor

| Tool | What it does |
|---|---|
| `editor_context` | Reads the active file, selections, visible lines and open tabs. |
| `editor_reveal` | Opens a file and selects a range, to show you code. |

## Asking and telling you

| Tool | What it does |
|---|---|
| `ask_question` | Pins a question to code and waits for your answer there. |
| `await_answer` | Waits for the answer to a question asked without waiting. |
| `annotate` | Pins a note to lines of code. No reply needed. |
| `set_status` | Sets the session's status line, progress and state. |

## Plans and reviews

| Tool | What it does |
|---|---|
| `propose_skeleton` | Proposes a change as a map with steps before any code is written. Not offered when the skeleton mode is **Never**. |
| `publish_walkthrough` | Publishes a walkthrough of a finished change. Not offered when the walkthrough mode is **Never**. |
| `reply_to_review` | Replies in a review thread you sent, and can resolve it. |

## The code

| Tool | What it does |
|---|---|
| `find_symbol` | Finds definitions by name in the symbol index. |
| `find_references_approx` | Finds uses of a name by name and scope, without types. |
| `map_symbols` | Maps the callers and callees of symbols the agent names. |
| `lsp_definition`, `lsp_references`, `lsp_implementations`, `lsp_type_hierarchy`, `lsp_call_hierarchy`, `lsp_workspace_symbols` | Ask a language server. The file's language must be on in [the bolt](/coqo/agents/bolt/), or the bolt must let agents wake it. |

The symbol index tools work with no language server.

## Working with other agents

Offered to chats that no other chat started. A Home chat reaches every project. A chat in a project reaches only that project.

| Tool | What it does |
|---|---|
| `list_projects` | Lists projects, worktrees and the agents in them. |
| `list_agents`, `agent_status` | Show agents and their state. |
| `create_worktree`, `remove_worktree` | Make or remove a worktree. Removal never forces. |
| `start_agent` | Starts an agent in a worktree with a prompt. Asks you first. |
| `send_to_agent` | Sends a follow-up to an agent this chat started. |
| `await_agent` | Waits until agents are done or need you. |

Tools from [mods](/coqo/mods/overview/) are offered through the same server.
