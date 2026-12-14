---
title: Glossary
description: The words Coqo uses, in alphabetical order.
---

**Agents overview.** A view that lists every agent session in every project, opened with the four-squares button on the rail. It opens in its own view, not as a tab in a project. Click a project on the rail to go back. See [Sessions and alerts](/coqo/agents/sessions-and-alerts/).

**Alert.** Something that needs you, such as a question, a permission request or a finished turn. The bell on the rail opens the alert center.

**Bolt.** The lightning button in the tab strip. It turns language servers on and off per language. See [The bolt](/coqo/agents/bolt/).

**Box.** One symbol in a skeleton's map, either existing code the change touches or new code it adds. A box holds steps.

**Change map.** A map of a change: the changed symbols in the middle, their callers on the left and what they call on the right. See [Code graph](/coqo/understand/code-graph/).

**Chat.** A tab where you work with one agent session. See [Chat](/coqo/agents/chat/).

**Chats.** The list of the project's chats at the bottom of the sidebar. Closed chats are under **History**.

**Code host.** An account on GitHub that Coqo reads pull requests from.

**Coqo plugin.** Skills that Coqo loads into its own Claude Code sessions, such as `/coqo:walkthrough`. Coqo never installs it into your Claude Code setup.

**coqod.** Coqo's background daemon. It runs your agents, terminals and language servers, and keeps them running when you close the window.

**Coverage.** How many changed hunks a walkthrough's steps cover, such as "Coverage 7/9 hunks".

**Decision.** A question in a skeleton that only you can settle. You answer every decision before you can approve.

**Dock.** The main area of the window, where tabs open in groups.

**Drift.** After an approved skeleton is built, Coqo reports where the code differs from the map. It never blocks anything. See [Drift](/coqo/understand/drift/).

**Home.** The place behind the house button at the top of the rail. Its chats can start and follow agents in all your projects. See [Home](/coqo/agents/home/).

**Language server.** A program that understands one language and answers navigation, hover and problems. See [Languages overview](/coqo/languages/overview/).

**Mod.** A program that adds panes, tabs, commands, status items and agent tools to Coqo. See [Mods overview](/coqo/mods/overview/).

**Note.** A comment an agent pins to your code. It needs no answer.

**Palette.** The popup that runs commands and finds files and symbols. See [Find](/coqo/workbench/find/).

**PR Inbox.** The pull requests that need you, across your code host accounts. See [Pull requests](/coqo/understand/pull-requests/).

**Project.** A repository with all its worktrees, or a folder outside any repository. Each project has one button on the rail.

**Question.** A question an agent pins to your code. You answer it there. See [Questions](/coqo/understand/questions/).

**Rail.** The strip at the far left of the window, with Home, Pull requests, your projects, and buttons for the sidebar, agents overview, alerts and Settings.

**Review thread.** A comment thread on a line of a diff. See [Diff review](/coqo/understand/diff-review/).

**Run configuration.** A saved way to run part of the project: a name, a command and where to run it. See [Run](/coqo/workbench/run/).

**Scratch file.** An untitled note tab that is not part of the project. **Save as…** turns it into a file.

**Session.** One conversation with an agent. It lives in `coqod`, so it outlives the window.

**Session panel.** The column at the right of a chat, with cards for the team, plan, walkthroughs, skeleton and remembered permissions.

**Skeleton.** A plan the agent proposes before it writes code: a map of boxes and steps on your code, with no code in it. You answer its decisions and approve it or send it back. See [Skeleton](/coqo/understand/skeleton/).

**Step.** One line of what a skeleton box will do. In a walkthrough, one stop in the explanation.

**Symbol index.** Coqo's own index of the declarations in your project. It answers symbol search and navigation without a language server.

**Team.** The agents a chat started, shown in its session panel.

**Walkthrough.** An agent's explanation of a finished change, as steps anchored in the diff. See [Walkthrough](/coqo/understand/walkthrough/).

**Welcome back.** A banner that sums up what your agents did while you were away.

**Workspace.** One folder Coqo has open. In a repository, each worktree is its own workspace.

**Worktree.** A git worktree of a repository, with its own tabs and layout. See [Worktrees](/coqo/workbench/worktrees/).

**Worktree strip.** The row above the sidebar and dock that shows the current worktree and has the **Run** button.
