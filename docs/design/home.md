# Home and the orchestrator

This doc describes Home: a place above every project where chats start, follow and steer agents in worktrees across all of Coqo ([ADR 0057](../adr/0057-home-orchestrator.md), PLAN §7.9). It reuses the workbench (board 1), the chat's session panel and the agents overview (board 6). It adds no visual language of its own: every token below is from [tokens.md](tokens.md).

## The Home button

- **Place:** the top of the rail, above the first project. The rail's pull-request button sits under it as its pair (#1231, [pr-inbox.md](pr-inbox.md#the-pull-requests-place)), then an 8 px gap and a hairline (`border`, 24 px wide, centred) between them and the projects.
- **Button:** 42 px with a 14 px radius, like a project button. It shows a 18 px house icon (`Icon::Home`) instead of initials, in `text_muted`, or in `text` when lit. It is lit with the sage gradient while the window shows Home, as a project button is for the window's own project.
- **Tooltip:** "Home", then up to five busy Home chats with their status dot, title and status line, as a project's tooltip shows them.
- **Badges:** as a project's, counting the Home chats only. A child is counted on its own project's button.
- **Not a project:** it isn't counted in `Ctrl/Cmd+1..9`, can't be dragged, and has no context menu. Clicking it shows Home in this window, or focuses the window that shows it.

## The Home window

Home is an ordinary workspace, so the window is the workbench with the home folder's Files pane, terminals and the CHATS list. The worktree strip reads **Home**, with a house glyph, where a project shows its name and worktrees. Home has no worktrees, so there are no worktree items, chevron or plus. **New chat** in Home starts an orchestrator.

The first time Home is shown and has no chats, the empty dock shows one short text in `text_muted`: "Chats here can start and follow agents in any project's worktrees."

## Asking to start an agent

`start_agent` shows a permission card in the parent's transcript, in the same layout and colours as any permission request ([chat.md](chat.md#permissions)):

- **Title:** "Start an agent in `coqo · parser-split`".
- **Body:** the child's title in `text`, then the prompt in a collapsed code block (four lines, "Show all").
- **Buttons:** **Allow once**, **Allow for this chat** and **Deny**.

Over `agents.max_children`, no card is shown: the tool fails, and the agent says so in the chat.

## Wake notes

When a child is done, fails, is closed, or waits for the user with a question or a block, the daemon sends the parent a note. A permission request sends none: the card, alert and notification are in the child's chat, and the parent can't answer it (the team card still shows the state). The parent's transcript shows it as a system row, not a user message, so it doesn't look as though the user typed it:

- a state dot in the child's status colour, as the team card's (8 px, in a 14 px slot);
- the text "*Split the parser* · coqo · parser-split is done: 4 of 4 criteria met" in `text_muted`;
- the child's title is a link that opens its chat (plain text once the child is closed).

Several notes that arrive during one turn become one row per child: the daemon keeps the newest note of each child and sends them as one prompt when the turn ends.

## The team card

The parent's session panel shows the team card under the status card when the session has children:

- **Header:** `TEAM` in the panel's section style, with a count ("3").
- **Rows:** grouped by project, with the project name as a small `text_subtle` header.
- **A row:** two lines, as the agents overview's rows:
  - first line: the state dot, the child's title, and on the right how long it has been in its state;
  - second line, in `text_muted`: `branch · status line`, then `criteria 2/4` and the skeleton stage (`Skeleton`, `Build` or `Walkthrough`) when there are any.
- **Waiting rows:** a sand tint, as in the overview, with the reason ("Asks: which cache?").
- **Clicking a row** opens the child's chat in its worktree's workspace (`Shell::open_agent`). The window switches workspace, or the window that shows it is focused. Going back is one click on Home, or on "Started by" in the child.

## In the child

The child's status card adds one line above the state pill: "Started by *Release prep*" in `text_subtle`, with the parent's title as a link that opens the parent's chat in Home.

## In the agents overview

Children are listed under their parent: the parent's row first, then its children indented 16 px with a hairline guide, and "3 agents started by *Release prep*" in `text_label` / `text_subtle` (the title in italics) on a line under the parent's row. The line has a chevron, down while the children are listed and right when they are folded away, and a click on it folds or unfolds them. Folded, the line is all that is left of them. A child that started others has the same line under its own row, counting everything below it. Children whose parent is closed are listed on their own, as before, with "Started by *…*" in their meta line; the parent's title is known after a restart too (the UI reads closed sessions once when it finds such a parent).

![The agents overview with Release prep's three children listed and Docs sweep's folded away, dark](screenshots/agents-nested-dark.png)

![The same, light](screenshots/agents-nested-light.png)

## Screenshots

![A parent's session panel with the team card, grouped by project, dark](screenshots/team-dark.png)

![The same, light](screenshots/team-light.png)

![A child's status card with "Started by Release prep", dark](screenshots/started-by-dark.png)

![The same, light](screenshots/started-by-light.png)


## Light appearance

Nothing is specific to light: every colour above is a token, and the house icon uses the text tokens.
