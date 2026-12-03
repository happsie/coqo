# 24. Agent-drafted commit messages

- **Status:** Accepted
- **Date:** 2026-11-28
- **Issue:** #224 (epic #90; PLAN §7.7, §7.3)

## Context

PLAN §7.7 asks for commits "with an agent-drafted message". The Git pane's commit box (#91) needed a button that asks an agent for a message for what is staged. Four things had to be settled:

- which agent session does the drafting, without changing the user's chats;
- what the agent is told, and how much of a big diff it gets;
- how to keep a drafting agent from doing anything but answering;
- what the user sees while it works, and when nothing can draft.

## Decision

**A short-lived session of its own.** Each draft starts a new session, and closes it when the reply is in or the user cancels:
- **Provider:** the default one: the user's own Claude Code over ACP (`claude-acp`) when it is available, else the first available provider. Coqo only launches the user's unmodified Claude Code (PLAN §7.3).
- **Title:** "Commit message".
- **Workspace:** none, with the root's folder as `cwd`. So the session:
  - isn't listed under CHATS and doesn't count in the workspace's activity badges;
  - isn't covered by the workspace's permission rules;
  - gets no Coqo MCP tools.
- **Mode:** the mode that asks before every change, set first. The user's default may be one that acts on its own (`auto`, `acceptEdits`). The provider names that mode (`ProviderInfo.roles.askingMode`, #640): ACP has no standard for it, and shared code never knows a mode id. Coqo reaches it through the session's modes or a `mode` config option. For Claude Code it is `default` ("Manual").
  - A provider that names no asking mode doesn't draft: the button is off and says why. A session that doesn't offer the named mode, or doesn't end up in it, is closed with a reason before anything is asked. Otherwise a mode that acts without asking would leave nothing to reject.
  - `plan` mode was tried first, against the real Claude Code. In plan mode Claude Code runs the turn on a model of its own (Sonnet), even while the session's `model` option reads Haiku.
- **Settings:** the cheapest settings the agent offers, for this session only, through `sessions/setConfigOption`. They are chosen after the mode is set, because a mode can change the model:
  - the provider's cheap model (`roles.cheapModel`, a part of a model's value or name; Haiku for Claude Code), when the `model` option has one;
  - else the lowest `thought_level` value.
  
  Coqo saves nothing, so the user's chats and their next session keep their own settings.

A user's chat was never used. A draft in the middle of a conversation would interleave with that work and put the whole diff into its context.

**The prompt.** One text block:
- **The ask:**
  - fixed: "write a commit message for the staged changes below", "reply with the commit message only: no preamble, no explanation, no code fences", and "don't use any tools and don't change any files";
  - the guidance on how to write the message comes from the **`git.commit_message_prompt`** setting (Settings → Git, "Commit message instructions", a multi-line text field; a workspace value overrides the user's). Its default, `DEFAULT_COMMIT_MESSAGE_PROMPT` in `coqo-protocol` (re-exported by `coqo-git`), is Conventional Commits: `type(scope): summary` in the imperative, at most 72 characters, then an optional body wrapped at 72 columns, in the style of the repository's recent commits. An empty value falls back to it.
- **Recent commits:** the last 10 commit subjects (`git/log`), so the type and scope habits match.
- **Staged files:** `git/diffFiles` `HEAD` → index, listed with their change kind and line counts (at most 200).
- **The diff:** `git/diff` for each file, printed as `git diff` does.
  - At most 60 files are fetched. Each is capped at 8 000 characters, and the whole diff at 40 000.
  - A diff is cut at a line end and marked "cut for length", and the prompt says when files were left out.

**No tools.** Everything the agent needs is in the prompt, and it is asked not to use tools. In the Manual mode anything else is a permission request, and Coqo rejects every one (`reject_once`, else `reject_always`, else cancelled) and never remembers it.

**The reply.** The agent's message chunks of that turn replace the commit box's text. They are trimmed, and taken out of a code fence or quotes if they came in one. The user edits the message and presses Commit; nothing is committed until then.

**The button.** "Draft" sits beside Commit:
- **Ready:** raised, with the sparkles icon. The tooltip names the provider.
- **Drafting:** "Drafting…" in `sand`, with a loader icon. A click cancels: it closes the session, which cancels its turn, and the commit box keeps what it had.
- **Disabled:** in `text_subtle`. The tooltip gives the reason:
  - coqod isn't connected;
  - no agent is available (with the provider's own setup message);
  - nothing is staged.
- **Failure:** shown in `rose` under the buttons. A click dismisses it.
- **Command:** "Draft commit message" (`git.draft_message`, in the Git group of the command palette, ADR 0023) shows the Git pane and starts a draft.

### Pull requests (#756)

The Git pane's "Create pull request" form (ADR 0039 "Opening a change request") drafts the title and the description the same way: the same session kind (asking mode, no tools, every permission rejected, the cheapest model), titled "Pull request description".

- **Context:** the branch's commits since its merge base with the base (`git/log` with `hide: [merge base]`, at most 50, oldest first), with the whole message of the first 20 (`git/commitDetails`, each capped at 2 000 characters); the files `merge base → HEAD` (`git/diffFiles`); and their diff, capped as above.
- **Guidance:** the **`git.pr_description_prompt`** setting (Settings → Git, "Pull request instructions", multi-line; a workspace value overrides the user's). Its default, `DEFAULT_PR_DESCRIPTION_PROMPT` in `coqo-protocol` (re-exported by `coqo-git`), asks for an imperative title of at most 72 characters and a short description of what changed, why, and how it was tested, inventing nothing. An empty value falls back to it.
- **Fixed rules,** whatever the setting says: the title on the first line, a blank line, then the description in Markdown, and nothing else; no tools.
- **The reply** is split there: the first line (without a `#`, a "Title:" label or emphasis) fills Title, the rest (without a "Description:" label) fills Description. Nothing is posted until the user presses Create.

## Consequences

- A draft costs one short agent turn on the user's own account. Against the real Claude Code a draft took about 4 seconds; most of its roughly 25 000 tokens are Claude Code's own system prompt.
- While a draft runs, its session shows in the agents overview. Its "finished" alert stands only from the turn's end to the close.
- An agent without modes or config options still drafts, with its defaults. Then the prompt and the rejected permissions are what keep it from acting.
- Very large changes are summarised from a partial diff, and the prompt says so. A smarter choice of what to send (by hunk, say) can come later.
- Other agents (Codex, a native provider) get the same flow once they are providers, with no change here.
