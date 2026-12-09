# 62. Walkthrough mode: always, auto, never

- **Status:** Accepted
- **Date:** 2026-12-09
- **Issue:** #1152

## Context

Skeletons have a mode (`skeleton.mode`, ADR 0035 and 0036): a setting with a per-workspace override, and each chat's own choice. Walkthroughs had none. Coqo's guide tells every agent to publish a walkthrough when it finishes a change, and whether one arrives is up to the agent.

The maintainer asked for the same three modes for walkthroughs, in the chat and as a setting for all projects, and chose how `always` is enforced (2026-12-09): Coqo reminds the agent, and blocks nothing.

## Decision

### The mode

`walkthrough.mode` is `always`, `auto` (the default) or `never`.

- **The setting** is in the user's `settings.toml`, with the per-workspace override in `.coqo/settings.toml` every setting has. It is in its own Settings section, "Walkthrough".
- **Each chat** can choose its own in the composer's Session menu, next to Skeleton (`sessions/setWalkthroughMode`). The choice is stored with the session (`agent_sessions.walkthrough_mode`, migration 29) and survives a restart. It goes with the chat when its agent is switched before the first prompt.
- **The mode in effect** is the session's own, else the setting's (`walkthroughs/mode`).

### never

The session's `coqod mcp` bridge reads the mode before the agent's first `tools/list`, follows `walkthroughs/modeChanged`, and leaves `publish_walkthrough` out of its tool list. A change of mode reaches the agent as `notifications/tools/list_changed`. This is what `skeleton.mode = never` does for `propose_skeleton`.

### auto

No enforcement. The guide the agent gets decides, as before this ADR.

### always: a reminder

The session manager (`crates/agents`) follows two facts per session, folded from the transcript so they survive a restart:

- **files changed since the last walkthrough:** a tool call of kind `edit`, or any tool call that carries a diff (a command that wrote files, ADR 0061), completed. A published walkthrough clears it.
- **Coqo asked since the user's last prompt.**

When a turn ends and all of these hold, the daemon sends the session one prompt asking for the walkthrough:

- the mode in effect is `always`;
- the turn ended normally (`end_turn`) and the session is `done`: not cancelled, not failed, and the agent isn't waiting for the user (`needs_input`, `blocked`);
- files changed since the last walkthrough;
- Coqo has not asked since the user's last prompt;
- the session has a workspace (so it has the editor tools) and isn't closed, and the turn wasn't a command from Settings.

The prompt is a normal turn with `PromptSource::WalkthroughReminder`. The chat shows it as a row of its own ("Coqo asked for a walkthrough of the change"), not as the user's words; it doesn't title the chat and isn't what Retry sends.

Asking counts as having asked about that change: if the agent answers that there is nothing to walk through, later turns that change nothing more are not followed by another reminder. Changes made after the reminder count again, after the user's next prompt.

If another prompt reaches the session first (a message the user queued in the chat), the reminder is dropped. The files are still unexplained, so the turn that prompt starts ends with the same check.

Nothing is refused or blocked. `skeleton.mode = always` refuses edits because a skeleton comes before the change; a walkthrough comes after it, so there is nothing to hold back.

### Not done

- **The coverage guard is unchanged.** A walkthrough that leaves hunks uncovered still counts as published; the reader sees the flagged hunks as before.
- **The guide's text doesn't change with the mode.** Under `never` the guide still names `publish_walkthrough`; the tool is not in the list, as with `propose_skeleton`.

## Consequences

- A reminder costs one extra turn when the agent forgot, and none when it published.
- The session is `done` for a moment before the reminder's turn starts, so whatever follows `done` sees it twice: the "done" alert, and the note a parent gets about a child (ADR 0057).
- The edit detection is the tool call's kind and its diffs. An agent that changes files in a way Coqo sees neither as an edit nor as a diff (outside git, ADR 0061) gets no reminder.
- An edit outside the workspace's code (a scratch file) also triggers the reminder; the prompt lets the agent say so in one line.
