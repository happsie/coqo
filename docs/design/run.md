# Run configurations

Running the user's service from the worktree the window shows ([ADR 0066](../adr/0066-run-configurations.md), epic #1313). No design board draws it; it follows board 1's language, [declutter.md](declutter.md) and the strip and dock rules in [workbench.md](workbench.md). Runs live in `coqod` (`crates/coqod/src/run/`); the UI is `crates/coqo/src/run/`.

## Where the configurations come from

- `.coqo/run.toml` in the worktree: shared, committed. See the ADR for the format.
- `.coqo/run.local.toml`: personal, never committed (Coqo adds it to `.git/info/exclude` when it creates it). A linked worktree without its own uses the main worktree's. A personal configuration with a shared one's name replaces it.

## The Run button (worktree strip)

At the end of the [worktree strip](workbench.md#worktree-strip), after its divider, so it never moves with the pills:

- **Run button** (`run-button`): a 28 px strip item (`strip_pill`, not lit) with the `play` icon and the chosen configuration's name (`text_muted`, at most 160 px, ellipsis, whole in the tooltip), or "Run" while none is chosen. The icon is `green` while the chosen configuration runs in this worktree, `text_subtle` otherwise. A click runs the chosen configuration in the worktree the window shows and opens its Run tab; while it runs, the click shows its Run tab (restarting is the tab's or the dropdown's). With no configuration chosen, the click opens the dropdown. The tooltip: "Run <name>" (or "Show <name>" while it runs), the command, and the port while it runs. The chosen configuration is per worktree, kept in the workspace's state (`run.selected`); picking a row in the dropdown chooses it.
- **Chevron** (`run-menu`): a strip icon button (`ChevronDown`, tooltip "Run configurations") that opens the dropdown under it (`popup::below`, floating over the panels, kept inside the window). A click outside closes it; a row's **Stop** leaves it open. The configurations are read again each time it opens and when the window switches worktree.
- **No workspace, Home, a folder in no repository, Pull requests:** a folder in no repository has the button and chevron (runs work there too); Home, Pull requests and "No workspace open" do not.

## The dropdown

A popover (`coqo_ui::popup::popup`, radius 12), at least 280 px wide, rows edge to edge:

- **Shared** and **Personal** section captions (11.5 px, `text_subtle`), each only with something under it.
- **One 26 px row per configuration** (`menu_item`): a 7 px state dot (`green` running, `rose` ended with a failure, none otherwise), the name, and on the right, while it runs, its port (`:43121`, `text_subtle`) and a 22 px **Stop** icon button (`square`, tooltip "Stop"). A click on the row chooses the configuration and runs it (or shows its Run tab while it runs). The row's tooltip: the command, `before`, the directory, the env file, and "shared" or "personal".
- **Problems** of either file, each one line in `rose` (the file and the message, whole in the tooltip): text that tells the user about a problem stays on screen.
- A hairline, then **Edit run configurations** and **Edit personal run configurations**, which open the file in an editor tab, creating it first from a commented template when it is missing (the personal one also into `.git/info/exclude`). With no configurations at all, the list says "No run configurations" (`text_subtle`) above them.

### Trust prompt

Every run starts in its Run tab (the button, a dropdown row, **Rerun** and the tab's own **Run** all open or focus it first), so the trust prompt is there: when the daemon answers `RUN_UNTRUSTED` (a shared file not trusted yet, or changed since), the tab's body is a `sand` card (it needs a decision): "Run commands from this repository's .coqo/run.toml?", then each configuration of the file on one line (name, then `before && command` in the mono font, cut with the whole text in the tooltip), the sentence "They run as you, in this worktree.", and **Cancel** / **Trust and run** (primary). Trusting runs the configuration that was clicked; **Cancel** runs nothing, and the next **Run** asks again.

## The Run tab

A dock tab (kind `run`, icon `play`, title the configuration's name), one per configuration and worktree (`key` `run:<workspace>:<name>`), saved in the layout as `{ workspace, config }`. It opens beside the active group's tabs when a run starts from the strip or the palette, or is focused if open.

- **Header row** (38 px, a hairline under it, the tab's full width): a 7 px state dot and the state ("Running", "Exited with code 1", "Stopped", "Not running"; `text_muted`, the failure in `rose`); the port as a link chip (`localhost:43121`, a click opens `http://localhost:43121`, tooltip "Open in the browser"); the command, `text_subtle` in the mono font, cut, whole with the directory and the start time in the tooltip; at the right end **Stop** (while it runs) or **Run** (otherwise), **Restart** and **Clear** (compact 24 px buttons with words).
- **Body:** the run's terminal in the terminal view ([terminal.md](terminal.md)): colours, scrollback, selection and copy, typing into the process. A restart attaches to the new run's terminal. When there is no run (never started in this daemon, or after a coqod restart) the body says "Not running" (`text_subtle`) and the header offers **Run**.
- **Closing the tab** does not stop the run (the strip and the dropdown still show it); a tab opens again from the dropdown.
- **Focus:** the tab passes its focus to the output, and a restart's new output takes over the focus the old one had.
- **Errors** (a bad configuration, a missing env file) show on one `rose` line under the header.

## On the worktree pills

A worktree pill shows a 12 px `play` glyph after the branch while any of its runs runs (`green`), or `rose` when one ended with a failure (not stopped by the user) since it was last started. The pill's tooltip adds a line: "Running: API · :43121, Worker" and, for a failed one, "Web exited with code 1". It never shows for a worktree with no runs, nor for one whose runs were stopped or exited with code 0. The pill's width counts the glyph, so the strip's fit rules hold.

## Palette

**Run…** (`run.menu`, opens the strip's dropdown), **Rerun** (`run.rerun`, restarts the chosen configuration in this worktree, or runs it), **Stop run** (`run.stop`, stops it), **Edit run configurations** (`run.edit`), **Edit personal run configurations** (`run.edit_personal`). No default keys.
