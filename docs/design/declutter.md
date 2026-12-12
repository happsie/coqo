# Declutter: the compact layout rules

After two weeks of daily use (0.5.1) the UI read as busy: stacked titles, cards inside cards, multi-line rows and explanatory text everywhere. This note is the standing rule set that fixes it. **Every UI change follows it**, and the per-surface notes in this folder describe the result.

The boards are on the private design canvas, page **Declutter** (a "today" row of screenshots and a "proposed" row). Read them with the Artifact tool; the board files are `project/Next-<View>.dc.html` for Chat, Question, Skeleton, Walkthrough, Git, Inbox, PRView, Agents and Settings. The boards show the direction, not every control. Where a board and the app disagree about what exists, the app wins.

## The first rule: nothing is removed

Decluttering moves, shortens and folds. It never deletes.

- **Every action, state and piece of information a view has today is still reachable after the change**, in the same view, in at most one more click or a hover.
- A board that doesn't draw a control is not a request to remove it. The boards were drawn from screenshots and miss newer features.
- Before changing a view, **list every control, state and text it shows** (read its code and its note in this folder, not only the screenshot). After the change, account for each one in the PR: unchanged, moved (where), shortened, or folded (behind what).
- Keys, commands, palette entries, settings, protocol calls and saved layout state don't change.
- Existing tests keep passing without being weakened. A test that asserted a text which moved into a tooltip is updated to find it there, not deleted.
- **If the rules below can't be met without dropping something, or a feature isn't covered here, stop and ask the maintainer.** Don't guess.

## Rules for every surface

1. **One header row per view.** Title, the few facts that matter, and the view's actions share one row. No title above a subtitle above a toolbar. A second row is allowed only for a tab strip or a filter that doesn't fit.
2. **One line per list row.** Name left, state and counts right, truncated with the full text in a tooltip. A second line appears only for something the user must act on (an error, a consent change, a conflict).
3. **Explanations go into tooltips.** Descriptions, helper sentences and "what this is" text move to the tooltip of the thing they explain, or behind a small info icon when the control has no natural hover target. Text that tells the user about a problem or a risk stays on screen.
4. **Hairlines, not nested cards.** A view is one panel. Regions inside it are divided by a 1 px `border` hairline or spacing. A card inside a panel is kept for things that float or need a decision: in-code cards, permission requests, confirmations, popups.
5. **Quiet when fine, visible when not.** A healthy state is an icon, a dot or nothing extra. Text and colour appear when something needs the user: waiting, failed, disconnected, out of date. A zero count shows the icon without the number.
6. **Icons for the fixed set, words for the rest.** Navigation the user sees all day (rail, sidebar pane tabs, split, bolt) is an icon with a tooltip and a count badge. Actions inside a view keep their word unless the icon is unmistakable.
7. **Only rows that need the user carry buttons.** Other rows show their actions on hover or in a `⋯` menu. A primary action is never hover-only.
8. **Fold, and remember.** Anything secondary (session panel, outdated threads, stashes, long option lists) folds to one line that says what is inside ("3 stashes", "8 more languages, all off"). The user's choice is saved where that view already saves its state.
9. **Use the width.** Content fills the tab. No narrow centred column in a wide tab, except running prose (the chat transcript).
10. **Standing rules still hold:** no key hints in UI text ([README.md](README.md)), dropdowns float over content, folds stay inline, tokens only from [tokens.md](tokens.md).

Sizes follow [the thin scale](#the-thin-scale) below.

## The thin scale

The first pass changed structure but kept older, larger sizes in places, so thin and fat parts sat side by side. These numbers, measured from the design boards' rendered controls (0.6.0 shipped them 2 to 6 px under the boards, #1210), are the rule for all UI work. **Sizes come from the shared tokens and widgets ([tokens.md](tokens.md), `crates/ui/src/widgets.rs`) and are never hard-coded in a surface.** A size the scale lacks is added there first.

- **Text:** 13 px base; rows and controls 12.5 px; meta, captions and the status bar 11.5 px. Section captions are 11.5 px in `text_subtle`, sentence case, not upper-case letter-spaced labels. The editor's code, the terminal and the diff's code lines follow the user's font settings; the chat transcript's prose stays 13 to 13.5 px.
- **Window:** 8 px padding around the content, 8 px gaps between rail, sidebar and dock panels. Panels have radius 14.
- **Rail:** 44 px wide; project tiles 36 px, radius 11; rail icon buttons 30 px.
- **Tabs** (dock and sidebar): 30 px high (11 px sideways), radius 9; the tab strip pads them 6 × 8 px.
- **Header row** of a view: 36 to 40 px (38); its controls are compact (24 px) or normal (30 px). **List rows:** 28 px, 12.5 px text, 8 px sideways; **tall rows** (inbox rows, in-code options) 32 px, 13 px text, 10 px sideways.
- **Buttons:** 30 px high, 12 px sideways, radius 9, 12.5 px text. **Compact controls** (segments, a header's and the composer's small controls): 24 px, 10 px sideways, 12 px text. **Small buttons in rows:** 22 px. **Icon buttons** 30 px, 24 px compact, 22 px inside a row. Nothing clickable is under 22 px.
- **Fields:** single-line 30 px high (the height of the buttons beside them, as the boards draw a field and its button), radius 8, 12 to 12.5 px text, 8 px sideways, the quiet `ground` fill with a hairline. A number field is about 56 px wide, a text field 160 to 220 px. Multi-line fields (commit message, comments, the composer) start about two lines high and grow with their text, with the same padding; the composer's text stays 13 to 13.5 px.
- **Switch** 30 × 18. **Segmented choice:** 2 px track padding, segments 24 px high (a 28 px track), 12 px text, on one line.
- **Small text boxes** (key caps, chips, badges, section captions) set a tight line height (1.3 × their size), never GPUI's default 1.618: a key cap is 18 px (10.5 px mono text), a chip 18 px (11.5 px), a count badge 16 px (10 px bold). So any of them fits inside a control of 22 px or more.
- **Fixed-height controls never shrink or wrap.** Rows, menu rows, header rows, buttons, tabs, segments, chips and fields are `flex_none` and `whitespace_nowrap`; a long label ends in an ellipsis with the full text in a tooltip (`row_label`, `truncated_label`, `pill`). Text that can be long (an option's rationale, a note) grows with `min_h` and padding instead of a fixed height.
- **Menus:** rows 26 px. **Popovers:** radius 12.
- **Status bar:** 20 px, 11.5 px text.
- **Cards** are for things that float or need a decision. Regions are divided by 1 px hairlines and spacing, not by nested filled cards.

## The frame

- **No top bar.** The window's content starts with the rail and the worktree strip at the window's padding, the sidebar and the dock under the strip, as on the boards. The top bar's controls (the command search as a compact "Search" button with its key cap, the `TopBarStart` and `TopBarEnd` slot items, the bolt, the `coqod` control) end the tab strip of the dock's top-right group, before its split button, and follow that group through splits and closes. Tabs take the room left and scroll as usual. A narrow strip folds the search to its icon (under 560 px), then the slot items other than the bolt and `coqod` into a `⋯` menu (under 440 px). A window with no workspace says so in the worktree strip and the empty dock. A slim 32 px top bar was tried first (#1164) and rejected after a build: it still read as a bar the boards do not have.
- **`coqod` is a dot.** Connected: a sage dot with a tooltip, and a click opens the same menu (Restart, Stop). Connecting, not connected and stopped keep their text and their button (Retry, Start coqod).
- **Worktree strip (#1230).** Which worktree the window shows is a row of its own on the window's ground, right of the rail, over the sidebar and the dock (board Strip-B2): the project's name, one pill per worktree with a workspace (the shown one in the rail's sage, no border), the all-worktrees chevron (today's switcher list, unchanged) and the plus (New worktree). It stays when the sidebar is closed or folded. Home, a folder in no repository and "No workspace open" take its place on the same row. See [workbench.md](workbench.md#worktree-strip).
- **Sidebar header: one row.** The pane tab strip, with the sidebar's close cross at its end. (It had a first row for the worktree switcher, which moved up to the strip; mods still add panes, and the More dropdown takes what does not fit.)
- **Pane tabs are icons** with the title in a tooltip and a count badge (questions, changed files). A pane with no icon, such as a mod's, keeps its title. The **More** dropdown and the measured overflow stay as they are.
- **CHATS:** one line per chat: state dot, title, short progress or state on the right. The rest is in the tooltip.
- **Status bar:** every item stays in its slot. Each item is as short as it can be: the branch with its ahead and behind counts, agent counts only for states that have any, an icon alone for a zero count.
- **Frame details (#1211), as the boards:** the dock's tab strip has a 1 px hairline under it and a 4 px gap; the selected tab (dock and sidebar) is flat, a `surface_selected` fill, with a `border_strong` hairline in the dock only; a tab's close button is 22 px. Sidebar pane tabs are 30 px icon squares, 2 px apart, a hairline under the strip, their count a pill over the tab's top-right corner. The command search is a 30 px button (the field height; the `coqod` pill beside it is as tall) ("Search" in `text_subtle`, its 18 px key cap inside). The bolt, split and `⋯` buttons are 30 px, the bolt's state shown by its icon colour. The worktree strip's items are flat pills. The status bar starts under the sidebar's content, 14 px between items, in `text_subtle`. Every popup, palette, finder, dropdown and context-menu row is a shared `menu_item` or a `flex_none` row, so a list taller than its room scrolls instead of squashing its rows. Dropdowns are popovers (the `surface` fill, radius 12, its shadow), rows edge to edge. The band under the panels is 28 px: 4 px, the 20 px status bar (`status_bar_height`), 4 px (#1223).
- The rail, tab groups, splits, drag edges and popups don't change.

## By surface

Each entry lists what changes. Everything not listed stays as it is.

### Chat ([chat.md](chat.md))
- The chat's top row (one header row, a hairline under it, the tab's full width) carries the session's summary: on the left a state chip while the session needs the user, **Plan** with its bar and "2 of 4", **Criteria** "1 of 3" (rose "n failed"), **Changes** "3 files +14 −2" (each only when there is one, each opening the session panel at its card); at the right end **Review diff** and an icon button that shows or hides the session panel. No "Session" word or chevron. At a narrow tab the plan's bar goes first, then the labels become icons with counts, then the changed lines; the right-hand group (Review diff, the panel button) always stays.
- A tool call is one line (what, and its result on the right) and opens in place as today.
- A walkthrough in the transcript is one line: title, step count, coverage, and it opens the walkthrough.
- Uncovered hunks never get a standing banner, in the transcript or in the player. The coverage chip turns rose and opens a floating list of the uncovered hunks with the action that asks the agent to explain them.
- The session panel starts closed in a workspace with no saved choice (`PANEL_OPEN_BY_DEFAULT`, one constant to flip back); the row's button and the saved choice decide after that. Every card, its drag edge and saved width stay.
- A charge on an API key stays visible beside the context meter, in the composer's footer row.
- A permission request stays a card (it needs a decision), with the tool and target on one line, the preview, and one row of buttons.
- Composer footer: one row. Agent, model and effort read as one compact control group; mode, walkthrough mode and skeleton mode keep their controls; context use stays in this row, at the right before the tool-calls toggle (the meter, its numbers in its tooltip; #1234 put it back here after #1205 moved it to the top row); plan and billing text move to tooltips.

### Questions and in-code cards ([questions.md](questions.md))
- The Questions pane lists one line per question: state dot, the question, `file:line` on the right. No explainer text at the top.
- The in-code card: the question, then each option on one line (label and its one-line rationale, full text in a tooltip), then the reply field with **Later** and **Send** on the same row.

### Skeleton review ([skeleton.md](skeleton.md)) and diff review ([diff.md](diff.md))
- One header row: title, file and change counts, the layout toggle, the view's actions.
- The header steps through files ("2 of 4", previous, next), so the diff can have the full width.
- The file list is a flat one-line list (state letter, name, counts, seen mark). **The git diff (working tree or staged) has no file list and no fold strip for one, whoever opens it**: the Git pane beside it is the file list, and the header's stepper moves between files. Anything the list offered there that the Git pane's rows and the header don't (a seen mark, per-file counts) moves to one of those two; if something has no home, ask the maintainer. Everywhere else (a pull request's Files tab, a skeleton, a chat's Review diff) the list stays and starts as it does today.
- One action bar. It names what blocks approval and nothing else.

### Walkthrough ([walkthrough.md](walkthrough.md))
- One header row: title, progress, and coverage as a chip that turns rose when hunks are uncovered, with **Explain the rest** beside it.
- Steps are one line each: number, title, a risk dot, a done mark.
- The step card keeps its text and actions in a tighter layout.

### Git pane ([git.md](git.md), [git-history.md](git-history.md))
- Changed files are one line each: the stage button always visible, discard on hover and in the context menu, and the file's added and removed counts always shown.
- Stashes fold to one line with their count.
- The commit box keeps Draft, Commit and its menu on one row.

### PR Inbox ([pr-inbox.md](pr-inbox.md))
- One header row: the filter, the scope chips and refresh.
- One line per pull request: unread dot, title, repository, author, checks, counts, age, and the one action that applies.
- Rate limits and sign-in problems are an inline note under the header, not a banner.

### PR view ([pr-inbox.md](pr-inbox.md))
- One header row: `owner/repo · #n`, title, state chip, branches, checks and the tabs. It still folds in a small tab. The side by side / unified toggle stays in the diff's own header.
- An outdated or resolved thread is one line until opened. A thread with a pending comment or an open reply field of the user's stays open, so unsent text is never hidden.
- The review bar is one row: the pending comment count, the verdict choice and **Submit**.

### Agents ([agents.md](agents.md)) and alerts ([alerts.md](alerts.md))
- One line per agent: state dot, title, workspace, what it is doing, age. Child agents sit under their parent with a nesting guide.
- A row that waits for the user is tinted and carries its buttons (Answer, Allow once, Deny).
- **A click on a row opens its chat.** There is no Watch or Open chat button: the row is the button. Stop and Close show on hover or when the row is selected.
- A filter in the header row, a segmented control: All, Needs you, Working, Done.
- Alerts: one line per alert, with the summary in a tooltip and the action on the row.

### Settings ([settings.md](settings.md))
Settings keep the **v0.5.1 structure**; only their sizes follow the thin scale (#1215). The declutter pass restructured them (#1192, #1199, #1204), which was not intended: the maintainer asked for alignment, not a redesign, so the structure went back and every feature added since stayed.

- **One section per page**, as in v0.5.1: the section list picks a section or a page of its own and the main column shows it. One list in the entries' order, no divider, with the "Workspace overrides are stored in `.coqo/settings.toml`" note at its foot. One scrolling page of every section, in two columns, was tried (#1175, #1186) and rejected by the maintainer as too busy.
- The scope bar with the file's path at its right, file-level problems as banners across the column, then the section card: title, description and the section's notice (for example that a change applies when `coqod` restarts) on screen.
- Each setting shows its title with its description under it, and its control at the right (under the title in a narrow column). A multi-line setting's field is always open, under the title. **Reset** is the word, shown when the edited file sets the value.
- The pages of their own keep their v0.5.1 cards and lines: a mod's description, permission chips and source line; a code host's token source line and every action as a button; a language server's state line and every button; a shortcut's command id under its title with Change and Reset always visible; About's daemon line; a theme's detail line; every page's intro sentence.
- Kept from after v0.5.1: the new settings, the drag edge of the section list, the scroll back to the top on a new section, keyboard selection of a shortcut row, section notices, the Workspace segment's tooltip, sentence-case group captions.
- Sizes come from the shared widgets (`switch`, `segmented`/`segment`, `field_frame`, `button_frame`, `menu_item`), so the thin scale's numbers reach Settings without local copies.

## Keeping the branch current

While this work is on the `declutter` branch, the branch is kept up to date with `main` (a merge of `origin/main`, never a rebase of the shared branch), and each task branch starts from and is rebased onto the latest `origin/declutter`.

## How to apply this to a new view

1. Write down the one thing the view is for. That gets the room.
2. Give it one header row and one-line rows.
3. Put every explanation in a tooltip and every secondary region behind a fold.
4. Check the view at 1440 × 900 and at 900 × 600 ([workbench.md](workbench.md), "Small windows"): nothing overlaps, nothing leaves the window.
5. Update the surface's note here and its screenshots in the same PR.
