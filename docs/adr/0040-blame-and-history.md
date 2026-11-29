# 40. Blame and history: the user's `git` for blame, `git/commitDetails`, a buffer-following blame column

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #437 (blame, card and commit view), #438 (file and line history) and #439 (log graph), all for #225 (epic #90; PLAN §7.7). Amends [ADR 0018](0018-git-mod-and-protocol.md), which had blame read through `gix`.

## Context

#225 asks for blame in the file tab, file and line history, a commit view and a log graph. ADR 0018 settled `git/blame` as a `gix` read covering committed history only, and left the views as follow-ups. Building them raised these questions:

1. **Which engine blames.** `gix-blame` (0.21) has no `--ignore-revs-file`, follows renames differently from `git`, and has no `-L` for line history. The issue asks for `.git-blame-ignore-revs` when the repository has one.
2. **How the column follows the buffer.** Blame is about committed text. The file tab holds edits that aren't saved or committed.
3. **What the card and the commit view need.** `git/blame` gives each commit's summary only. The card shows the whole message, and the commit view also shows the committer, the parents and the refs.
4. **How not to block typing** on a large file.

## Decision

**Blame runs the user's `git`.** `git blame --porcelain <commit> -- <path>`, through the mod's `Repo::git` (the same environment as writes: `LC_ALL=C`, no prompt, no inherited `GIT_DIR`). This is what `git blame` says, by definition: renames, merges, `-C` defaults and the user's `blame.*` config included.
- The revision is resolved with `gix` to a commit id first, so a revision is never read as an option, and a path not in that commit is `NOT_FOUND`.
- When the work tree has a `.git-blame-ignore-revs`, it is passed with `--ignore-revs-file`. If `git` rejects the list (an id that doesn't resolve), the blame runs again without it, and `ignoredRevs` is false.
- `git/blame` gains `text: true` (the blamed file's lines, so the client maps the buffer without a second request), each hunk's `previous` and `previousPath` (the commit before and the path there, for "Blame before this commit"), and `ignoredRevs`.
- Other reads stay on `gix` (ADR 0018), except histories.

**A file's or some lines' history is `git/log` with a `path`** (#438). It runs the user's `git` too: `git log --follow --name-status <commit> -- <path>`, or `git log -M -L<start>,<end>:<path> <commit>` when `lines` are given. `gix` can do neither rename following for one path nor line ranges.
- Each commit carries `path`, the file's name in that commit, read from the name-status (or the patch's `+++` line) and carried back through renames. History rows have no graph.
- `-M` makes line history follow renames even when `diff.renames` is off, as `--follow` always does.
- Pages are cut in the mod, not with `--skip`: with `--follow`, git counts skipped commits before the path filter, so pages would miss commits.
- A line range is about the file at the starting commit. The client maps a selection in an edited buffer onto `HEAD`'s lines first, with the blame column's mapping.

**The log graph is `git/log` as ADR 0018 made it** (#439): a `gix` walk from `HEAD` in commit time order, with each row's lanes. A `git-log` tab draws them, paged as the list scrolls.
- **Search is `git/log` with a `search`** (a field and a text). It runs the user's `git`: `git log --fixed-strings --regexp-ignore-case --grep=<text>` for messages, `--author=<text>` for authors (name or email), and the pathspec `:(icase)*<text>*` for paths (its own wildcards escaped). It is not with `path`, and its rows have no graph, since the matches aren't a connected history. Pages are cut in the mod, as for histories.
- Paging stays `skip`-based. The lanes need the walk from the top, so a page far down costs more than one near the top (below). A resumable walk would make every page cost the same; it is a follow-up (#445), not needed for scrolling, which never waits on a page.

**`git/commitDetails`** returns one commit in full: id, parents, author and committer with their times, the whole message and the refs that point at it. It is a `gix` read. The client caches it per commit id (an id never changes meaning).

**The column follows the buffer.** The client blames the file at `HEAD` and caches the result per (workspace, root, path, `HEAD` id), up to 48 entries. After an edit, a background task maps the buffer's lines onto the blamed text with a Myers line diff (500 ms deadline, `similar`): an unchanged line keeps its commit, and any other line is "Not committed yet". The mapping runs at most once at a time, and an edit during a run schedules one more. A file not in `HEAD` (untracked, or a branch with no commits) is all "Not committed yet". When `HEAD` moves, the column blames the new `HEAD`.

**Nothing of it runs on the UI thread.** The request, the parse into per-line lookups and the mapping are all off the main thread. The UI thread renders only the visible rows.

**The commit view is the shared diff** (ADR 0021) through a `CommitDiffSource`: the first parent (or the empty tree for a root commit) against the commit, with full context. A merge is shown against its first parent, which is what it brought into the branch. The header's title is the subject, its summary says who and when, and the commit's card (message, dates, refs, parents that open their own commit, Copy hash) sits under the file list.

## Measurements

`blame_of_a_twenty_thousand_line_file_does_not_block_the_ui` (a 20,000-line file with 30 commits, each changing 200 lines spread over the file; debug build, in-process daemon, Linux):

| What | Time |
|---|---|
| Toggling the column (the UI thread's share) | 18 ms |
| Until the column is ready, request included | 228 ms over 23 frames |
| Frames while it loads, median / max | 6.3 ms / 28 ms (5.7 ms without the column) |
| A keystroke with the column on, median | 19 ms |
| Mapping the buffer again after typing | 8.5 ms |

The log (#439), on a linear 100,000-commit history:

| What | Time |
|---|---|
| A 300-commit page of `git/log` at the top / 50,000 down / at the end (release, the mod alone) | 2.2 ms / 159 ms / 399 ms |
| A search over all 100,000 commits: message / path (release, the mod alone) | 320 ms / 157 ms |
| The tab's first page, request and render (debug, in-process daemon) | 144 ms |
| Frames while scrolling a screen at a time, median / p95 / max (debug) | 12.6 ms / 13.2 ms / 13.4 ms |

`log_pages_of_a_long_history` (the mod) and `a_long_log_scrolls_smoothly` (the tab) are `#[ignore]`d and print these numbers.

## Consequences

- Blame matches `git blame` exactly, including the ignore list. It needs `git` on the `PATH`, as writes already do.
- The protocol gained one method and optional fields. Older clients ignore them.
- PLAN §4's "gix for reads" now says that blame, line and file history and log search use the CLI.
- The column is not a mod contribution yet. Like the rest of the git UI, it lives in `crates/coqo/src/git/` until the mod API carries UI contributions (#147).
