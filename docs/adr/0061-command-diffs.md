# 61. A command that changes files shows its diff

- **Status:** Accepted
- **Date:** 2026-12-06
- **Issue:** #1106, epic #1088. Found by the real-Codex check (#1092, ADR 0060).

## Context

An edit tool call carries a `diff` (path, old text, new text). The chat shows it on the call's card and in the permission prompt, the session panel counts it under Changes, and provenance records the file as written by the session.

Codex often changes files through its shell instead: `printf '%s\n' … > hello.txt`, `sed -i`, `apply_patch` run as a command. That is an `execute` tool call with no diff. The user approves a command and never sees the change. Claude Code's `Bash` can do the same.

The maintainer chose (2026-12-06): the daemon diffs the workspace around each command call and attaches the changes to the call as a diff, so such a change shows exactly as an edit does.

## Decision

### Where: the session manager, for every agent

`crates/agents` does it (`command_diffs.rs` reads the work tree, `manager/command_diffs.rs` follows the calls). It decides from the tool call's ACP `kind` and `status` only, so it covers any agent whose commands change files. Nothing in it knows Codex.

- **Which calls:** a tool call of kind `execute`, first reported while a turn runs and before it ended. History that is replayed or imported is never followed.
- **A call that has a diff gets none from Coqo.** An edit tool is not an `execute` call, and a command whose agent reports diffs itself keeps exactly those.

### How changes are found: two snapshots through git

A **snapshot** is `git status` of the work tree the command runs in: `HEAD`, and every path that differs from it (modified, staged, deleted, untracked; ignored files never), with the text of each of those files. A file that is clean at a snapshot is as `HEAD` has it, so its text is read from the commit, and only when a diff needs it. Renames show as a deletion and an addition.

The changes of a command are the files whose text differs between the snapshot before it and the one after it. So a file the user had already changed is diffed from what it was just before the command, not from `HEAD`; a `git commit` changes nothing; a `git checkout -- file` shows the file going back.

- **Read only.** Snapshots go through `coqo-git`, which reads with `gix`: no `git` process, the index is not refreshed, no object is written, no file is touched. (`git stash create` was the other candidate; it writes objects into the repository.)
- **The folder** is the command's own (`rawInput.cwd` or `workdir`, when the agent gives an absolute one), else the session's. An agent working in another work tree is followed there.
- **Not a git repository: no diff.** Never an error, nothing in the transcript. The same when git can't read the folder.

### When: the baseline is taken ahead of the command

The daemon hears of a command when the agent starts it. A snapshot taken at that moment would often already hold what a fast command wrote, and the change would be lost. So the "before" is a **baseline** kept per session:

- taken when the turn starts. The prompt is sent to the agent once it is there, waiting at most 2 s; a slower work tree is still read, and the agent just isn't kept waiting. A turn cancelled during that wait ends as cancelled without reaching the agent;
- taken again whenever a tool call that may change files ends (every kind except `read`, `search`, `think`, `fetch` and `switch_mode`);
- dropped when the turn ends.

A command's "before" is the baseline when its call is first reported. Its "after" is a snapshot taken when the call completes or fails; that snapshot is the new baseline. A file whose size and time did not change between two snapshots is not read again.

**Only what changed while the command ran** (#1356, 2026-12-14). The baseline can be minutes older than the command: the agent read and thought since, and reads do not take a new one. Whatever someone else wrote in that time (another chat in the same work tree, the user) differed between the two snapshots and was shown as the command's, so a chat could count hundreds of lines it never touched. So a changed file last written more than 2 s before the daemon heard of the command is left out: a command can't write before it starts. The 2 s is a bound, not a signal (no agent says when its command started): it covers the report's trip to the daemon and file systems that keep times to the second. A deleted file has no time and stays. A call that an earlier turn left running gets no diff when it ends in a later one.

One worker task per session does this, off the session's lock, with the reading on blocking threads, one step at a time in the order the session recorded the updates. The agent is never blocked by it and nothing is written into its work tree.

### Output: the edit's `diff` content, on the same call

When the command's call has ended and files changed, Coqo records one more `tool_call_update` for it: the call's content as the agent gave it, followed by one `diff` per changed file (absolute path, old text or none for a new file, new text; a deleted file has its old text and an empty new one). No new protocol type and no new UI: the call's card, the Changes list and the review flow take it as any edit. It arrives a moment after the call's `completed`, possibly after `turn_ended` when the turn was stopped. If the agent later sends that call's content again, the diffs are kept. Provenance records the files as `write`, as for an edit (a diff that reaches a completed call counts).

### Caps

| What | Cap | Past it |
|---|---|---|
| Changed paths in a work tree | 2000 | no snapshot, so no diff |
| A file shown as a diff (either side) | 256 KiB, text (UTF-8) | counted |
| File text kept in one snapshot | 8 MiB | further files followed by size and time, counted when they change |
| Diffs on one call | 20 files, 1 MiB of text | counted |
| Files read from a commit for one call | 200 | counted (when `HEAD` did not move) |

Counted files are one text line after the diffs: "3 more files changed" (or "1 file changed" when none could be shown, a binary file say).

### What it can't tell apart

- **Commands that overlap in time.** What changed while several ran goes to the call that ends first; the others start again from that moment, so no change is shown twice.
- **An edit tool while a command runs.** Files another tool call names (its diffs, locations and `rawInput` paths) are left to that call. Since #1356 that includes another chat's tool calls during its turns, and the files another chat's command was shown to change: several chats can work in one work tree.
- **Anything else that writes while the command runs.** A change by the user, or by an agent outside Coqo, while the command runs is shown on the command. Provenance's `turn` evidence has the same limit.
- **Two calls back to back.** A command that starts within the few milliseconds it takes to snapshot after the previous call may have its change shown on that previous command, or, after an edit tool, not at all.
- **Outside the folder's repository,** and ignored files: not seen.
- A file a command emptied and one it deleted both show an empty new side.

## Consequences

- Codex's shell edits, and any agent's, show as diffs in the chat, count in Changes, and are the session's in the review.
- `coqo-agents` depends on `coqo-git`.
- Every turn costs one `git status` at its start and one after each tool call that may change files, plus reading the changed files that are new since the last snapshot. On a very large work tree that is noticeable CPU, never a wait for the agent beyond the 2 s at the turn's start.
- A transcript grows by the text of what commands changed, within the caps.
- The diff is of the whole command. A command that changes a file twice shows the net change.

## Tests

- `crates/agents/src/command_diffs.rs`: a new, a modified and a deleted file; a file that was already changed; a change put back and a commit; an ignored file; a folder outside git; a repository with no commit; each cap; skipped paths; that a snapshot changes nothing in the repository.
- `crates/agents/tests/sessions.rs`: the diff lands on the command's call after its content and survives the agent's later content; overlapping commands and an edit tool; a call with its own diff and a folder outside git get nothing.
- `crates/acp-host/tests/fake_agent.rs`: the fake ACP agent in Codex mode writes a file with a command (`shell <path> <line>`), and the call then carries the diff.
- `crates/coqod`: provenance records such a file as written; the real-Codex check's `diff` passes when the command that wrote the file carries it.
