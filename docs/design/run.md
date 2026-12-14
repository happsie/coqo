# Run configurations

Running the user's service from the worktree the window shows ([ADR 0066](../adr/0066-run-configurations.md), epic #1313). No design board draws it; it follows board 1's language, [declutter.md](declutter.md) and the strip and dock rules in [workbench.md](workbench.md). Runs live in `coqod` (`crates/coqod/src/run/`); the UI is `crates/coqo/src/run/`.

## Where the configurations come from

A configuration is the **project's**: defined once, listed in every worktree of the repository (or the folder outside one). Only where a run runs changes: `cwd` is relative to the root of the worktree it runs in, and `${WORKTREE}` is that root, both resolved at launch.

- **Saved in Coqo** (the default): `coqod`'s database, keyed by the project. What **Add configuration…** saves unless **Save to repo** is ticked.
- **The repository's `.coqo/run.toml`**, to commit and share (opt-in in the form, or written by hand). Each worktree reads its own checkout's file; a checkout without one (an old branch) lists the main checkout's.
- A configuration moves between the two with the form's **Save to repo** checkbox; nothing is lost on the way.

## The Run button (top bar)

In the top bar, in the dock's top-right corner **right before the bolt** (the `TopBarEnd` slot item `run`, order before the bolt's; [workbench.md](workbench.md)). You run in the worktree the window shows, as the bolt is about that worktree's languages, so the button sits with the bolt and not on the worktree strip (#1340). It acts on the worktree whose window it is in, and never folds into the `⋯` menu:

- **Run button** (`run-button`): a 30 px icon button like the bolt, with the `play` icon only (no words). The chosen configuration's name is in the tooltip ("Run configurations" while none is chosen). The icon is `green` while the chosen configuration runs in this worktree, `text_muted` otherwise. A click runs the chosen configuration in the worktree the window shows and opens its Run tab; while it runs, the click shows its Run tab (restarting is the tab's or the dropdown's). With no configuration chosen, the click opens the dropdown. The tooltip: "Run <name>" (or "Show <name>" while it runs), the command, and the port while it runs. The chosen configuration is per worktree, kept in the workspace's state (`run.selected`); picking a row in the dropdown chooses it.
- **Chevron** (`run-menu`): a 22 px icon button (`ChevronDown`, tooltip "Run configurations") that opens the dropdown under it (`popup::below`, floating over the panels, kept inside the window). A click outside closes it; a row's **Stop** leaves it open. The configurations are read again each time it opens and when the window switches worktree.
- **No workspace, Home, a folder in no repository, Pull requests:** a folder in no repository has the button and chevron too (runs work there too); Home, Pull requests and "No workspace open" do not.

## The dropdown

A popover (`coqo_ui::popup::popup`, radius 12), at least 280 px wide, rows edge to edge:

- **One list**: the file's configurations, then the ones saved in Coqo. No section captions; where each is saved is a small mark on its row.
- **One 26 px row per configuration** (`menu_item`): a 7 px state dot (`green` running, `rose` ended with a failure, none otherwise), the name, and on the right: while it runs, its port (`:43121`, `text_subtle`); the **source mark**, a 12 px `text_subtle` icon (`file-code` for `.coqo/run.toml`, tooltip "In the repository's .coqo/run.toml, shared when committed"; `database` for Coqo, tooltip "Saved in Coqo for this project"); while it runs, a 22 px **Stop** icon button (`square`, tooltip "Stop"); and a 22 px **Edit** icon button (`file-pen`, tooltip "Edit") that opens the form on it. A click on the row chooses the configuration and runs it (or shows its Run tab while it runs). The row's tooltip: the command, `before`, the directory, the env file and the ready pattern.
- **Problems** of the file (and a database that would not open), each one line in `rose` (the file and the message, whole in the tooltip): text that tells the user about a problem stays on screen.
- **Detected** (only when there are suggestions): a `section_label` caption, then one 26 px row per configuration the worktree's build files suggest (`run/detect`, #1319): an empty 7 px dot slot, the name (`text_muted`), the file it came from (`text_subtle`, `text_xs`, at most 140 px) and a 22 px **plus** icon button (tooltip "Save in Coqo") that saves it as it is. A click on the row opens the form on it as a new configuration, to change it or tick **Save to repo**. The row's tooltip: the command, the directory and "Found in <file>". Nothing is saved or run until the user does one of the two; a saved one leaves the section. Read again each time the dropdown opens and after a save.
- A hairline, then **Add configuration…** (`plus`), which opens the form, and **Edit .coqo/run.toml** (`file-code`), which opens the worktree's file in an editor tab, creating it first (a copy of the main checkout's when the worktree was listing that one, else a commented template). With no configurations at all, the list says "No run configurations" (`text_subtle`) above them.

### The form

**Add configuration…** and a row's **Edit** put a form in the dropdown's place (360 px, the worktree form's look: an 11.5 px `text_subtle` caption over each field): **Name**, **Command**, **Directory in the worktree**, **Before**, **Env file**, **Env** (up to four lines, one `NAME=value` a line), **Ready when the output matches** (a regular expression, for agents waiting on the run; #1320), then two checkboxes, **Give it a free port (PORT)** and **Save to repo (.coqo/run.toml)**. The second is unticked for a new configuration, and ticked when editing one from the file: changing it moves the configuration. Then **Delete** (only for one saved in Coqo; a file's is removed in the file, or moved first), **Cancel** and **Save** (primary). Enter saves and Escape cancels in a one-line field. A refused save (an empty name or command, a taken name, a bad env line) says why in `rose` under the checkboxes and keeps the form. Saving returns to the list; the focus goes back where it was before the form opened.

### Trust prompt

Only the file's configurations ask; the ones saved in Coqo never do (the user wrote them). Every run starts in its Run tab (the button, a dropdown row, **Rerun** and the tab's own **Run** all open or focus it first), so the trust prompt is there: when the daemon answers `RUN_UNTRUSTED` (a shared file not trusted yet, or changed since), the tab's body is a `sand` card (it needs a decision): "Run commands from this repository's .coqo/run.toml?", then each configuration of the file on one line (name, then `before && command` in the mono font, cut with the whole text in the tooltip), the sentence "They run as you, in this worktree.", and **Cancel** / **Trust and run** (primary). Trusting runs the configuration that was clicked; **Cancel** runs nothing, and the next **Run** asks again.

## The Run tab

A dock tab (kind `run`, icon `play`, title the configuration's name), one per configuration and worktree (`key` `run:<workspace>:<name>`), saved in the layout as `{ workspace, config }`. It opens beside the active group's tabs when a run starts from the strip or the palette, or is focused if open.

- **Header row** (38 px, a hairline under it, the tab's full width): a 7 px state dot and the state ("Running", "Exited with code 1", "Stopped", "Not running"; `text_muted`, the failure in `rose`); the port as a link chip (`localhost:43121`, a click opens `http://localhost:43121`, tooltip "Open in the browser"); the command, `text_subtle` in the mono font, cut, whole with the directory in the tooltip, and "Started by the agent <title>" when an agent started it (`run_start`, #1320); at the right end **Stop** (while it runs) or **Run** (otherwise), **Restart** and **Clear** (compact 24 px buttons with words).
- **Body:** the run's terminal in the terminal view ([terminal.md](terminal.md)): colours, scrollback, selection and copy, typing into the process. A restart attaches to the new run's terminal. When there is no run (never started in this daemon, or after a coqod restart) the body says "Not running" (`text_subtle`) and the header offers **Run**.
- **Closing the tab** does not stop the run (the button and the dropdown still show it); a tab opens again from the dropdown.
- **Focus:** the tab passes its focus to the output, and a restart's new output takes over the focus the old one had.
- **Errors** (a bad configuration, a missing env file) show on one `rose` line under the header.
- **Agents' runs:** a run an agent starts is the same run as the user's, in the same tab, dropdown row and pill glyph; only the command's tooltip says which agent started it. A file's configuration an agent asks for before the user trusted the file does not run, and no card appears: the agent is told to ask the user, who runs it once from here and sees the trust prompt.

## On the worktree pills

A worktree pill shows a 12 px `play` glyph after the branch while any of its runs runs (`green`), or `rose` when one ended with a failure (not stopped by the user) since it was last started. The pill's tooltip adds a line: "Running: API · :43121, Worker" and, for a failed one, "Web exited with code 1". It never shows for a worktree with no runs, nor for one whose runs were stopped or exited with code 0. The pill's width counts the glyph, so the strip's fit rules hold. The glyph is status and stays on the strip; the button is in the top bar.

## Palette

**Run…** (`run.menu`, opens the dropdown), **Rerun** (`run.rerun`, restarts the chosen configuration in this worktree, or runs it), **Stop run** (`run.stop`, stops it), **Add run configuration…** (`run.add`, opens the dropdown on the form), **Edit .coqo/run.toml** (`run.edit`). No default keys.
