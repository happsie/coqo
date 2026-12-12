# Blame, history and commits

This page covers the blame column of the file tab, its commit card, the `git-blame` tab (a file at an older commit) and the `git-commit` tab, from #225 (#437), and the `git-history` tab of a file or of some of its lines (#438). The log graph (#439) will be added here.

- **Code:** `crates/coqo/src/git/` (`blame.rs`, `blame_view.rs`, `blame_tab.rs`, `commit.rs`, `history.rs`, `history_tab.rs`) and `crates/coqo/src/files/editor/blame.rs`.
- **Data:** `git/blame`, `git/commitDetails` and `git/log` with a `path` (and `lines`) ([ADR 0040](../adr/0040-blame-and-history.md)), and the shared diff's `git/diffFiles` and `git/diff`.
- **Boards:** 1 · Workbench (the file tab) and 4 · Diff review (the commit view). The blame column follows the file tab's language; the commit view is board 4's surface with the commit's card where board 4 has its note under the file list.
- **Screenshots:** offscreen renders from `blame_screenshots` and `history_screenshots`.

![Blame beside a file, with Bea's commit card open](screenshots/blame-dark.png)

![A commit in the shared diff, with its card under the files](screenshots/commit-dark.png)

![A file's history across a rename](screenshots/file-history-dark.png)

![The log graph: a feature branch and a fix merged into main](screenshots/log-dark.png)

Light: [blame](screenshots/blame-light.png), [commit](screenshots/commit-light.png), [history](screenshots/file-history-light.png), [log](screenshots/log-light.png).

## Blame column

- **Turning it on:** per file tab, from "Toggle blame" in the palette (Git, in a file tab), from the editor's right-click menu (after the clipboard items) and from the Git pane's History section ("Show blame" / "Hide blame" for the active file). It is off by default and not saved with the layout.
- **Place:** a 288 px column left of the editor's line numbers, on the tab's background, its rows aligned with the editor's lines (23 px, scrolled with them; the wheel over the column scrolls the editor).
- **Rows:** the first line of each run of lines from one commit says the author (`text_muted`), the summary (`text_subtle`, truncated) and the age at the right ("now", "5m", "3h", "4d", "3w", "5mo", "2y"), at `text_xs`. The other lines of the run are empty.
- **Age bar:** a 3 px bar at the column's left edge. A committed line's is `blue`, its opacity from 0.25 (the file's oldest commit) to 1 (its newest). A line not committed yet has a `green` one.
- **Not committed yet:** lines changed or added in the buffer since `HEAD`, and every line of a file `HEAD` doesn't have. It updates as the user types, without asking the daemon again.
- **Hover:** the row's commit is highlighted on every line of it (`surface_selected` at 60%). Resting on a row for 350 ms shows the commit's card as a hoverable tooltip; a click keeps it open until a click outside.
- **States:** "Loading blame…", "Not in a git repository", "Blame isn't available" with git's message under it, in `text_subtle` at the column's top.

## Commit card

A `popover` 400 px wide, under the row:

- An avatar (the author's initial on `surface_strong`), the author in semibold, the age in words ("3 months ago") and the short id in a mono chip.
- The date ("26 Aug 2026") and the email at `text_xs`.
- The subject in semibold `text`, then the body in `text_muted`.
- The refs that point at the commit, as `blue` chips.
- When `.git-blame-ignore-revs` applied, a `text_xs` note saying its commits are skipped.
- Buttons, raised: **Show commit** (the commit tab, showing this file), **Blame before this commit** (the file at the commit's parent, at the same line; only when there is a parent), **History of these lines** (the history tab of the hunk's lines at the blamed commit) and **Copy hash** (it says "Copied" after).

## `git-blame` tab

The file as a commit left it, read-only, with its own blame column. Its header is one row on a hairline (#1213): "`<path>` at `<short id>`", then "Read-only · `<subject>`" at 11.5 px in `text_subtle`, and a compact **Show commit** on the right. Its cards' "Blame before this commit" steps back again. The tab's label is "`<file>` @ `<short id>`" with the `history` icon.

## `git-commit` tab

The shared diff (ADR 0021) of the commit against its first parent, or against the empty tree for a root commit:

- **Header:** the subject as the title. The summary line is the diff's own ("`<id>` vs `<parent>` · files · +/−") followed by "by `<author>`, `<age>`".
- **Commit card** under the file list, on `panel`: the short id and **Copy hash**, the author with the date and email, "Committed by …" when someone else committed it, the body, the refs, and the parents as `blue` chips that open their own commits. A merge says "Parents (a merge, shown against the first)".
- **Tab label:** the `git-branch` icon, the short id and the subject (cut at 32 characters).

## `git-history` tab

The commits that changed a file, following renames (`git log --follow`), or that changed some of its lines (`git log -L`), newest first.

- **Opening it:** "File history" and "Line history" in the palette (Git, in a file tab) and in the editor's right-click menu, "File history" in the Git pane's History section, and "History of these lines" on a blame card. Line history takes the selected lines, or the cursor's line, and maps them onto `HEAD` as the blame column does: an edited line counts as the `HEAD` line it came from, and a selection of only uncommitted lines says "These lines aren't committed yet: they have no history."
- **Header:** one row on a hairline (#1213) with the `history` icon; the summary sits beside the title at 11.5 px in `text_subtle`. The title is "History of `<path>`", or "History of lines 12–18 of `<path>`". The summary says how many commits there are ("200+ commits" while more pages follow), "across renames" when the file had another name, and the starting commit when it isn't `HEAD`.
- **Rows** (28 px, the list row height, virtualised): the short id in `blue` mono, the summary in `text`, up to three refs as `blue` chips (at most 160 px each, ellipsised, whole in the tooltip), "as `<old path>`" in `text_subtle` for commits from before a rename, the author in `text_muted` and the short age. A row is highlighted with `surface_strong` on hover, and a click opens the commit's tab showing the file under its name in that commit.
- **Paging:** 200 commits at a time. The next page is asked for when the list shows a row within 40 of the end.
- **Tab label:** the `history` icon and the file name, or "`<file>` lines 12–18".

## `git-log` tab

A root's history from `HEAD` as a branch graph, newest first (commit time order, as `git log --graph --date-order`).

- **Opening it:** "Git log" in the palette (the window's first repository) and the "Git log" row at the top of the Git pane's History section, with the `git-branch` icon and the root's name. One tab per root: opening it again shows it.
- **Header:** one row on a hairline (#1213) with the `git-branch` icon, the title "Git log" and, beside it at 11.5 px in `text_subtle`, a summary ("300+ commits from HEAD", or "4 found in authors for “bea”"). On its right: the search field (320 px, `surface` with a `border`, the `search` icon, placeholder "Search messages, authors or paths") and a segmented choice, **Message**, **Author** and **Path**; the chosen one is raised. Refs on a row are chips of at most 160 px, a long name ending in an ellipsis with the whole in its tooltip. The search runs 250 ms after the last keystroke, ignores case, and takes the text as is (not a pattern). A path search finds commits that changed any path containing the text.
- **Graph:** a column left of the rows, 8 px of padding then 14 px per lane (at most 16 lanes drawn). Each row draws its `GraphRow` on a canvas: straight 1.5 px lines for a lane passing by or into or out of the commit, an S-curve (a cubic Bézier, bending at the row's middle) when a line changes lanes, and a 9 px dot in the commit's lane. Colours cycle through `blue`, `sage`, `peach`, `lavender`, `rose`, `sand`, `green` by lane. A line keeps its lane's colour; a line out to a parent in another lane (a merge's second parent, or a branch joining back where it forked) takes the branch's colour, the lane further right. Search results have no graph: they aren't a connected history.
- **Rows** (30 px, virtualised): the graph, the short id in `blue` mono, up to four refs as `blue` chips, the summary in `text`, the author in `text_muted` (160 px) and the short age in `text_subtle`. A row is `surface_strong` on hover, and a click opens the commit's tab.
- **Paging:** 300 commits at a time; the next page is asked for when the list shows a row within 60 of the end.
- **Messages:** "Loading the log…", "No commits yet.", "No commits match." and "Couldn't list the log: …", in `text_subtle` under the header.
- **Tab label:** the `git-branch` icon and "Git log".
