---
title: Glossary
description: The words Coqo uses, in alphabetical order.
---

**Agent session.** See *Session*.

**Agents overview.** One tab listing every agent session in every project, with its state and how long it has waited. A "welcome back" banner sums up what happened while you were away. See [Sessions and alerts](/coqo/agents/sessions-and-alerts/).

**Alert.** Something that needs you: a question, a permission request, a finished turn, a review request, a failed CI run. The bell at the bottom of the rail opens the alert center. See [Sessions and alerts](/coqo/agents/sessions-and-alerts/).

**Anchor.** A pointer into code that survives edits. Questions, walkthrough steps, review comments and skeleton items use it.

**Anchored question.** A question an agent pins to code. It shows as a marker in the gutter and a card with options and a free-text reply. See [Questions](/coqo/understand/questions/).

**Blame.** A column in a file tab showing the commit that last changed each line. See [Git](/coqo/workbench/git/).

**Bolt.** The lightning-bolt button in the tab strip. It turns language servers on and off per language and shows their state. See [Bolt](/coqo/agents/bolt/) and [Languages overview](/coqo/languages/overview/).

**Box.** One symbol in a skeleton's map. A touched box is an existing symbol, and a new box is one the change adds, shown with its signature. A box opens into steps.

**Buffer.** An open file's text. Coqo keeps one copy, so every window and agent sees the same text, including unsaved edits.

**Change map.** A map of a change: the changed symbols in the middle, the code that calls them on the left, and what they call on the right. Links are certain or likely. See [Code graph](/coqo/understand/code-graph/).

**Chat.** A tab showing one agent session's conversation and composer. See [Chat](/coqo/agents/chat/).

**Chats list.** The list of a project's agent sessions at the bottom of the sidebar.

**Child agent.** A session started by an orchestrator, in a worktree of its own. Its questions and reviews come to you.

**Code host.** An account on GitHub or another host that Coqo reads pull requests from. See [Settings](/coqo/workbench/settings/).

**Coqo plugin.** Coqo's own plugin for Claude Code. It carries skills for walkthroughs, skeletons, mods and orchestration, and is loaded into Coqo's Claude sessions only.

**coqod.** The background daemon. It owns projects, files, agent sessions, terminals and git state, and keeps running when you close the window.

**Coverage check.** Coqo compares a walkthrough with the real diff and flags changed hunks that no step covers. See [Walkthrough](/coqo/understand/walkthrough/).

**Decision.** A question inside a skeleton that only you can settle. You answer every decision before approving. See [Skeleton](/coqo/understand/skeleton/).

**Diff view.** The side-by-side or unified view of changes, used for the working tree, a commit or a pull request. See [Diff review](/coqo/understand/diff-review/).

**Dock.** The main area of the window, split into groups of tabs: files, chats, diffs and pull requests. Its layout is saved per worktree. See [Workbench overview](/coqo/workbench/overview/).

**Drift check.** After a skeleton is approved and built, Coqo compares the real change with the approved map and lists what differs. It flags and never blocks. See [Drift](/coqo/understand/drift/).

**Editor.** Coqo's own code editor tab. See [Files and editor](/coqo/workbench/files-and-editor/).

**Findings.** A review skill's output as lines like `src/cart.rs:42 - the sum can overflow`. Coqo turns them into notes in the code.

**Harness.** The agent's own program, such as Claude Code or Codex. Skills, slash commands, plugins and file search belong to the harness, not Coqo. See [Claude and Codex](/coqo/agents/claude-and-codex/).

**Home.** The place behind the house button at the top of the rail. Its chats are orchestrators that work across all your projects. See [Home](/coqo/agents/home/).

**In-code card.** A card drawn over the code next to a marker: a question, a walkthrough step, a skeleton decision or a review thread.

**Language server.** A program that understands one language and answers definitions, references, hover and problems. See [Languages overview](/coqo/languages/overview/).

**Mod.** A program that adds panes, tabs, commands, status items and agent tools to Coqo. See [Mods overview](/coqo/mods/overview/).

**Note.** A comment an agent pins to code. It needs no answer and can be dismissed.

**Orchestrator.** A chat that starts and follows child agents in worktrees. See [Home](/coqo/agents/home/).

**Palette.** The popup opened from the search button in the tab strip. It runs commands, finds files and searches symbols. See [Find](/coqo/workbench/find/).

**Part.** A named group of steps inside a skeleton box, used when a box has more than seven steps.

**Pending review.** Review comments you have written and not yet sent. See [Diff review](/coqo/understand/diff-review/).

**Permission rules.** Saved allow and deny rules for an agent's tool calls, listed in the session panel.

**Planned link.** In a skeleton map, a call or use the agent plans between boxes or to an existing symbol.

**Project.** A repository with all its worktrees, or a folder outside any repository. Each has one button on the rail.

**Provenance.** Which agent session last changed a file, and when. It sets the default target of "Send to agent".

**PR Inbox.** The pull requests that need you, across every signed-in account, including repositories you have not cloned. See [Pull requests](/coqo/understand/pull-requests/).

**Pull requests.** A place in the window, opened from the rail button under Home. It holds the PR Inbox and its pull request tabs. See [Pull requests](/coqo/understand/pull-requests/).

**Rail.** The strip at the far left of the window: Home, Pull requests, one button per project, and at the bottom the sidebar, agents overview, bell and Settings. See [Workbench overview](/coqo/workbench/overview/).

**Review thread.** A comment thread pinned to code, in a local diff or on GitHub.

**Run configuration.** How a service of the project runs: a name, a command, a directory, and optional environment and port. It is defined once for the project and saved in Coqo, or in `.coqo/run.toml` if you choose **Save to repo**. See [Run](/coqo/workbench/run/).

**Scratch file.** An untitled note tab that is never saved to the repository. **Save as…** turns it into a file.

**Session.** An agent conversation. It lives in the daemon, so closing its chat tab does not end it. See [Sessions and alerts](/coqo/agents/sessions-and-alerts/).

**Session panel.** The column at the right of a chat tab. It shows cards for the team, plan, walkthroughs, skeleton and permission rules, and only when there is something in them.

**Skeleton.** Coqo's plan mode. Before writing a change, the agent proposes a map with steps on your code graph and no code. You answer its decisions, comment, and approve. See [Skeleton](/coqo/understand/skeleton/).

**Step.** In a skeleton, one line of what a box will do. In a walkthrough, one stop with a title, what, why and risks.

**Symbol index.** Coqo's index of declarations across the project. It powers symbol search, navigation without a language server, and the code graph. See [Languages overview](/coqo/languages/overview/).

**Syntax highlighting.** Colour, folding and outline for a file, always on, without a language server.

**Terminal.** A terminal tab that keeps running when the window restarts. See [Terminal](/coqo/workbench/terminal/).

**Terminal mode.** A Claude session run in your own `claude` terminal interface, inside a terminal tab, instead of Coqo's chat. A chat can move to it and back between turns.

**View tree.** What a mod sends to draw a pane or tab. Coqo renders it with its own widgets.

**Walkthrough.** An agent's explanation of a change as ordered steps anchored in the diff. See [Walkthrough](/coqo/understand/walkthrough/).

**Welcome back.** The summary banner of what happened while the window was away. It is part of the agents overview.

**Workbench.** The main window: rail, worktree strip, sidebar, dock and status bar. See [Workbench overview](/coqo/workbench/overview/).

**Workspace.** One folder Coqo tracks, with its own files, chats, terminals, git state and layout. In a repository, each worktree is its own workspace.

**Worktree.** A git worktree of a repository, with its own tabs and layout. See [Worktrees](/coqo/workbench/worktrees/).

**Worktree strip.** The row above the sidebar and dock that shows which worktree the window is on. It has one pill per worktree, a switcher, a plus for a new worktree, and the **Run** button.
