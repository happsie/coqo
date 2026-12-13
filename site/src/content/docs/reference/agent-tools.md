---
title: Agent tools
description: The tools Coqo gives an agent through its editor server.
---

Coqo runs an editor server for each agent session. It adds tools only for what the agent's own tools cannot do: your editor, you, and Coqo's features. Reading and searching files stay with the agent.

## Your editor

| Tool | What it does |
|---|---|
| `editor_context` | Reads the active file, selections, visible lines and open tabs. Used when you say "this" or "here". |
| `editor_reveal` | Opens a file and selects a range, to show you code. |

## Asking and telling you

| Tool | What it does |
|---|---|
| `ask_question` | Pins a question to code and waits for your answer there. |
| `await_answer` | Waits for an answer to a question asked without waiting. |
| `annotate` | Pins a note to lines of code. No reply needed. |
| `set_status` | Sets a short status line, progress and state. Shown in the chat list and strip. |

## Plans and reviews

| Tool | What it does |
|---|---|
| `propose_skeleton` | Proposes a change as a map before writing it. Not offered when the skeleton mode is Never. |
| `publish_walkthrough` | Publishes a walkthrough of a finished change. Not offered when the walkthrough mode is Never. |
| `reply_to_review` | Replies in a review thread you sent, and can resolve it. |

## The code

| Tool | What it does |
|---|---|
| `find_symbol` | Finds definitions by name in the symbol index. |
| `find_references_approx` | Finds where a name is used, approximately. |
| `map_symbols` | Returns the callers and callees of symbols the agent names. Used before a skeleton. |
| `lsp_definition`, `lsp_references`, `lsp_implementations`, `lsp_type_hierarchy`, `lsp_call_hierarchy`, `lsp_workspace_symbols` | Ask a running language server. They need the language turned on in [the bolt](/coqo/agents/bolt/). |

## Working across projects

Offered to chats that no other chat started.

| Tool | What it does |
|---|---|
| `list_projects` | Lists projects, worktrees and the agents in them. |
| `list_agents`, `agent_status` | Show agent states. |
| `create_worktree`, `remove_worktree` | Make or remove a worktree. Removal never forces. |
| `start_agent`, `send_to_agent` | Start an agent or send it a follow-up. Starting asks you first. |
| `await_agent` | Waits until agents are done or need you. |

Tools from [mods](/coqo/mods/overview/) appear here too.
