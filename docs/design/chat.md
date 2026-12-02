# Chat tab

A chat is a tab like any file (PLAN §7.3, design board 1). The code is in `crates/coqo/src/chat/`; it talks to the daemon's `sessions/*` methods ([protocol README](../../protocol/README.md), `coqo_protocol::methods::agents`).

![A chat tab waiting for permission, dark](screenshots/chat-dark.png)

## Layout

- **Reading column:** the transcript and the composer sit in a centred column at most 760 px wide. The transcript is a virtual list that follows the tail while you are at the bottom.
- **Session panel:** 300 px on the right of the tab, behind a hairline. First the **status card**: a pill with the session's state in capitals (`NEEDS PERMISSION`, `WORKING`, …) in its status colour on an 18 % tint of it (sage idle or done, blue working, sand when it needs you, rose on error, as board 6's agents overview), the agent's status line from `set_status` (else why it waits, else a quiet line such as "Ready for a prompt" in `text_subtle`), and a 4 px progress bar with "2 of 5" when the agent reports progress (else the plan's "Plan: 2 of 4 done" while the session is busy). Then **Plan** (the agent's todo list: sage check done, sand dot in progress, hollow circle pending), **Acceptance criteria**, **Walkthroughs** and **Changes** (every file a tool call edits or proposes to edit, with `+`/`−` line counts; a click opens the file). Open questions and "Review diff" join it with their features (PLAN §7.5, board 4).
- **Acceptance criteria** (#96, `set_acceptance_criteria`): the header has "1 of 3 met" on the right in `text_subtle`. Each row is the status glyph (sage check met, rose circled ✕ failed, sand hollow circle pending, `text_subtle` alert circle for "can't be checked here"), the id in semibold blue (`AC1`, as board 1) and the text beside it. Evidence sits under the text in `text_label` size and `text_muted`; one with a file adds its `path:line` in blue, and a click opens the file at that line. Clicking a glyph marks the criterion (pending → met → failed → pending); a criterion the user marked says "Marked by you" in `text_subtle`, and the agent sees it as "set by the user" in its next tool result. With none set it says "The agent hasn't set any yet".
- **Walkthroughs** (#97, `publish_walkthrough`): when the agent publishes a walkthrough the transcript shows a card on `panel_raised` with a hairline border: a blue file-code glyph, "Walkthrough published: <title> · n steps" in semibold, "Starts at path:line" in `text_label` / `text_muted` (and "Written to .coqo/walkthroughs for you to commit" for a committed one), and a chevron. The session panel's "Walkthroughs" card lists the session's, newest first: glyph, title (truncated) and "n steps" in `text_subtle`; with none it says "None yet: the agent publishes one when it finishes a change". The card and each row open the walkthrough player (#100, [walkthrough.md](walkthrough.md)). **Published again** (#253, the same walkthrough replaced in place): the card shows the latest, and the transcript adds one line instead of a second card: a hairline-bordered row, 10 px radius, a blue rotate glyph, "Walkthrough updated: <title> · n steps" in `text`, its "Coverage n/n hunks" (sage check, or rose with a circle-alert while incomplete) and a chevron; a click opens the player. The panel keeps one row per walkthrough. **Coverage** (#99): with every hunk covered the card adds "Coverage n/n hunks" in `text_label` / `text_muted` after a small sage check ("No changed hunks", "Coverage not checked" when there is no diff). With hunks uncovered it carries board 3's coverage banner instead: 10 px radius, `rose` at 12 % with a 30 % hairline, a rose circle-alert, "12 of 14 changed hunks covered." in semibold rose and, in `text_muted`, "path:lines (+a −r) is not explained by any step and wasn't marked trivial." (or "n hunks are not explained…" followed by up to six hunks as mono blue `path:lines` links with their `+a −r` in `text_subtle`), then an "Ask <agent> to explain it" button (rose 18 % fill, 35 % border) that sends the agent the list, or leaves it in the composer while a turn runs. A link opens the hunk's lines in a file tab without also opening the player. The panel row adds "Coverage 12/14 hunks" under the title, rose with a circle-alert when incomplete and the first three hunks as links, `text_subtle` otherwise.
- **Tab label:** a chat icon and the title; when the session needs you, the icon turns sand (rose on error) and a small "needs input", "needs permission", "blocked" or "error" badge follows the title.
- **Titles** (#172): the daemon titles a chat from the first line of its first prompt (markdown dropped, cut at a word near 50 characters), replaced by the agent's own title when it reports one (Claude Code does, a few seconds in); "New chat" until then. Tabs, CHATS, the agents overview, alerts and the welcome-back banner all show it.
- **Rename in place:** double-click the tab label, or F2 / "Rename chat" in the palette while the chat is focused, and the title becomes a name field (220 px on the tab; the row's width under CHATS, where a double-click on the row opens it): `panel_raised`, 6 px radius, a blue hairline at 60 %. Enter or a click elsewhere saves it with `sessions/rename`; Esc or an empty name leaves the title as it was. A renamed chat keeps its name across restarts, and the agent's title no longer replaces it.

![Renaming a chat on its tab, dark](screenshots/rename-tab-dark.png)
![Renaming a chat under CHATS, light](screenshots/rename-row-light.png)

## Transcript rows

| Row | Look |
|---|---|
| Your prompt | Right-aligned bubble, sage at 16 %, 18 px radius with a 4 px bottom-right corner. Mentions show as mono chips. |
| Turn header | A sand letter tile and "Provider · model", as board 1's "Claude Code · Opus". The model is the one chosen when the turn started (the session's `model` config option), else the one the provider's usage reports name. |
| Agent message | Streaming Markdown (gpui-component's text view, wrapped as `coqo_ui::text::markdown`). |
| Thinking | Collapsed by default ("▸ Thinking"); a click shows the reasoning in muted text. |
| Tool call | A `surface` card, 12 px radius, mono 12 px, one line: kind icon and title; on the right `+n −m` for edits, "failed" in rose, "stopped" in `text_subtle`, or a sage check, and while it runs a turning blue spinner with "running · 12s" (see [Live tool calls](#live-tool-calls-background-jobs-and-subagents-603)). A click expands it: locations as blue links (they open file tabs), the diff (green and rose line tints at 12 %), up to 40 lines of output, and a command's terminal block. |
| Permission request | A sand-tinted card with a sand hairline and the shield icon. The title says what the agent wants, as on board 6: "Wants to run" with the command in a mono chip, or "Wants to edit/create/read/delete" with the workspace-relative path; other tools show the request's own title. Under it, "<provider> asks for permission", then the preview: the command (`$ cargo test -p shop`, mono, on `panel`) or the diff. One button per option the provider offers: "allow once" is the sage primary button, the others are raised; options are ordered allow → reject, once → always, and the click answers with the option's id (`sessions/respondPermission`). When the daemon offers a rule, a tick box reads "Remember for this workspace: commands starting with `cargo test`" (or "edits of `src/**`"). Once answered the card fades to `surface` and says which option was chosen, and "remembered for this workspace" when it made a rule. |
| Rule's answer | A request a workspace rule answered never shows a card: one `text_sm` line with a sage check (rose ✕ for a deny rule), "Allowed by a workspace rule", the rule in a mono chip, and what it allowed ("run cargo test -p shop"). |
| Review sent | A user message that sent a code review from the diff (#95; it carries a `coqo://review` link): a right-aligned `panel_raised` card at 80% of the column, 18 px radius, `sage` hairline at 35%: a `MessageCircle` tile in `sage`, "Review sent: N comments" in semibold, "M threads · unstaged changes · replies land in the threads" muted, a raised **Open diff** (opens or focuses that diff's tab) and **Show** / **Hide** for the message itself, rendered as Markdown under a hairline. |
| Notice | One line: rose for errors, sand when the agent waits or stopped at a limit, muted for "Stopped" and "closed". |

## Live tool calls, background jobs and subagents (#603)

No board covers these, so they follow the tool call card above (`chat/tab/tools.rs`, `chat/transcript.rs`). Rows stay one line; detail is one click away.

![A running command, a background job and a subagent, dark](screenshots/tools-dark.png)

- **Running.** A call that runs shows a blue spinner and "running · 12s" (then "1m 05s", "1h 02m") on the right, ticking once a second. A call that hasn't started (its input still streams, or it waits for permission) says "pending · 3s" in `text_subtle`, without the spinner. The time counts from when the daemon first recorded the call (`ToolCall.at`, the daemon's clock), never from the agent's own numbers.
- **Output while it runs.** When the agent shows a command's output (`ToolCall.output`), a running row shows its last 3 lines under the title in a `panel` box, 11.5 px, with their ANSI colours.
- **Terminal block** (#212). Expanded, the output is a `panel` block of its last 40 lines ("… n earlier lines" above them), ANSI colours mapped onto the palette (red → rose, green, yellow → sand, blue, magenta → lavender, cyan → sage; bold and dim kept), carriage returns overwriting their line, other escapes dropped. Under it, in `text_subtle`: "Exit code 0 · 12s", "Ended · 4m 10s" when the agent knows no code, rose for a non-zero code, or the live label while it runs. The chat keeps the last 64 KiB of a call's output.
- **Background jobs.** A call that runs on after its call returned (the output has no exit yet while the call is `completed`), or that is still `in_progress` when its turn ends, keeps its row live as "in background · 4m 10s" with the spinner, until it ends. When the turn was stopped, interrupted or failed, or the chat closed or ended, its calls stop ticking and say "stopped".
- **Subagents.** Calls that ran under another call (`ToolCall.parent`) are not rows of their own: the call that started them says "3 tool calls" in `text_subtle` before its status, and while it runs its latest call shows under the title (a status glyph, its kind icon and title, its time). Expanded, the row lists every one of them (indented 26 px, 5 px apart: a spinner, a hollow circle while pending, a sage check, a rose ✕), then, once it finished, the subagent's report as markdown under a hairline. A call keeps running while any of its subagent's calls run, so a subagent sent to the background is a background row. Its edits count in the session panel's Changes.
- **Plain ACP agents.** All of this comes from ACP: status, content, and the neutral `output` and `parent` fields. An agent that doesn't say which call a call ran under gets a flat list, and one that shows no command output gets the running row without the tail.

## Permissions

- **Focus.** A new pending request takes the keyboard focus (and scrolls into view if you scrolled away), unless you are typing in the composer: then Enter still sends your message. **Enter** answers with the "allow once" option and **Esc** with "reject once", chosen by kind, never by position; with no "reject once" on offer, Esc stops the turn as usual. After the answer focus goes to the next pending request, or back to the composer.
- **The provider's "always".** Coqo passes whichever option you click to the agent unchanged, so Claude Code's own "always allow" keeps working its way (it saves the rule in Claude's settings). Coqo's rules are separate and only come from the "Remember for this workspace" tick, which works with any option: an allow option makes an allow rule, a reject option a deny rule.
- **Rules** live in the daemon, per workspace (`agents/permissionRules`), and survive restarts. The daemon answers a matching request before it reaches any UI, with the "allow once" option (else "allow always"), or "reject once" (else "reject always") for a deny rule, and the session never goes to `needs_permission`. A deny rule wins over an allow rule. It is an allowlist: anything no rule matches is asked. Rules only match what Coqo can read exactly: a simple command (no `;`, `&&`, pipes, redirections, `$`, backticks, globs, `~` or `..`, no absolute path outside the workspace, no `-c`/`-e`-style flags, and never `rm`, `sudo`, `curl`, a shell and the like), matched word by word as a prefix (`cargo test` matches `cargo test -p shop`, not `cargo testing`); or edits and reads of files that all resolve, symlinks included, inside the workspace's roots, matched by a root-relative glob (`src/**`). The tick box only appears for such requests. Suggested rules stay narrow: the program and its subcommand (`cargo test`, `npm run build`), or the edited file's folder (`src/**`).
- **Rules panel.** The session panel's WORKSPACE RULES card lists the rules: the tool's icon, "Allow" in sage or "Deny" in rose, the pattern in mono, and an ✕ that deletes the rule (`agents/deletePermissionRule`). With no rules it says that every request is asked.
- The tab label says "needs permission" and the sidebar dot turns sand while a request waits.
- **Plan approval.** Claude Code's `ExitPlanMode` is a permission request ("Approve Plan", kind `switch_mode`). Its card says "<provider> asks you to approve its plan" and shows the plan as markdown in a `panel` box that scrolls past 360 px. Its options are the adapter's own ("Yes, manually approve edits", "Yes, and auto-accept edits", "No, keep planning"), with **Enter** and **Esc** as on any permission card.

![A plan waiting for approval, light](screenshots/plan-light.png)

## Questions from the agent (#339)

The agent's own question tools show as a **question card** in the transcript: Claude Code's `AskUserQuestion`, an MCP server's form, and any provider's question that comes as a permission request with `questions`. They are not Coqo's `ask_question` (board 2's anchored questions), but the card borrows that popover's look. [ADR 0029](../adr/0029-agent-question-tools.md) has the protocol side.

![A question card with a single and a multi-select question, dark](screenshots/question-dark.png)

- **The card.** It has a sand tint and hairline, like the permission card. The header has a sand **QUESTION** (or **QUESTIONS**) badge, then "<provider> asks · <header>", and the status on the right: "Waiting for your answer", "Answered", "Skipped", "<provider> stopped waiting" or "Not answered". Each question shows:
  - its header in sand label caps (on a card with several questions; a lone question's header is in the card's header line) and its text in semibold, both exactly as the agent sent them;
  - "Pick any" under a multi-select question;
  - one raised row per option: a number (`1`–`9`) or a tick box for a multi-select, the label in semibold and the description under it. The row under the cursor gets a blue hairline; a picked row gets a sage hairline and tint, and a single-select pick a sage check.
  - an option's preview, in mono on `panel` (14 lines at most), under the options while it is under the cursor or picked;
  - "Or answer in your own words" and a one-line field (up to 4 lines), when the agent takes a typed answer ("Other"), or the field alone for a text or number question.
- **The footer.** No key hint; **Skip** (raised) and **Send answer** (sage primary). A missing answer shows a rose line above the footer: "Pick an answer, or skip the question", "Answer “…” first" or "“…” takes a number".
- **Keys.** These work on the card, never while you type in its field (#266):
  - `1`–`9` pick an option of the question under the cursor.
  - `Up` and `Down` move the cursor, into a question's field and out again (on the field's first or last line).
  - `Space` picks or unticks the option under the cursor.
  - `Enter` sends and `Esc` skips.
  - In the field, `Enter` sends and `Esc` goes back to the options.
  - Focus jumps to a new card unless you are typing a message. A card that starts with a text question puts the focus in its field. Once the card is answered, focus goes back to the composer.
- **Answers** go back through the request that asked, so the agent gets them in the shape its tool expects. **Skip** tells the agent the user skipped. Neither ever leaves the agent hanging.
- **When the agent stopped waiting** (you stopped the turn, or the daemon restarted mid-question) and nothing was said since, the card stays answerable. Its button reads **Send as a message**, and the answers go as the next prompt ("My answer to your question from before: …"), which resumes the session.
- **Answered cards** fade to `surface` and keep one line per question: the question, then the picked labels and the typed text.
- **Waiting state.** While a question waits, the session is `needs_input` with "Waiting for your answer: <question>" as the reason. That shows in the tab badge ("needs input"), the sand dot under CHATS, the session panel, the Agents overview and alerts. A waiting permission request wins over a question: `needs_permission` stays until it is answered.

![A question card, light](screenshots/question-light.png)

## Composer

A `surface` field with an 18 px radius (`chat/tab/composer.rs`). **Enter** sends, **Shift+Enter** adds a line, **Esc** (or the **Stop** button that replaces **Send** while a turn runs) cancels the turn. The placeholder says "Message the agent. @ to mention, / for commands and skills". Below the text is one row that never wraps (#530): the provider chip, a **model chip**, a **session button**, the billing source from the provider's auth status, context use, and **Send** / **Stop** on the right. Cost appears only when it is a real charge (API key or cloud billing). A label that doesn't fit is cut with an ellipsis and has a tooltip with the whole text.

- **Model chip** ("Opus · Medium"): the current value of every select config option the session advertises except the mode, in the agent's order. It opens one menu with a section per option (Model, Effort, …): a check on the current value, the agent's description under each entry in `text_subtle`. Picking a row sends `sessions/setConfigOption` and closes the menu; Up, Down and Enter work in it. A session with no select options has no chip (the model from usage reports shows as a plain label).
- **Session button** (sliders icon, with the mode's name as its label, so "Plan" is visible without opening it): the session menu holds the boolean config options the session advertises (Fast mode, ultracode, thinking, …) as switch rows that flip on a click and leave the menu open, then the **Mode** as a radio group (`sessions/setMode`, or the `mode` config option when the agent has one), then **Skeleton first** (Always, Auto, Never), with where the default comes from under it. Mode and skeleton close the menu on a pick.
- Nothing is hard-coded: an option the session doesn't advertise isn't in either menu.

![The @-mention popover over the composer, dark](screenshots/composer-dark.png)

- **@-mentions.** `@` at the start of a word opens a popover above the composer with fuzzy matches from the session's workspace: up to 8 rows, each with the file glyph, the name with the matched letters in sage, and the folder in `text_subtle`. Matching is smart-case and favours the file name, runs and the starts of path segments. The file list comes from walking the workspace with `fs/list` (ignored files skipped, at most 20,000 files, refreshed when the popover opens after 30 s); the daemon file index of #162 can replace the walk later. Picking a file replaces `@query` with an atomic chip (`@src/cart.rs` in the text, `@cart.rs` on the chip, 12.5 px on `raised_top`, 6 px radius) that edits and deletes as one unit.
- **What a mention sends.** The prompt's text keeps `@path`, and each mentioned file adds a content block after it: an ACP `resource_link` (`file://` URI, file name, size), or an embedded `resource` with the file's text when the provider declares `embeddedContext` and the file is at most 64 KB. The blocks are provider-neutral, so ACP and native providers get the same structured context.
- **Slash commands and skills.** `/` at the start of the prompt opens the session's `available_commands` (the agent's built-in commands and the user's own skills and plugins): `/name` in mono, its argument hint, and its description. Name prefixes rank first. Tab or Enter completes `/name `, and the prompt is sent as text, as ACP expects.
- **Popover keys.** Up and Down choose (wrapping), Enter or Tab accepts, Esc closes. Esc keeps the popover closed until you leave that `@` or `/` word. With no matches the keys go back to the field, so Enter still sends.
- **Provider.** Until the first message, the provider chip is a dropdown (a chevron shows) of the daemon's providers: name, description, a sage check on the current one, unavailable ones dimmed. Picking another provider creates a new session on it (same folder and workspace), closes the empty one, and shows the new one in the same tab. After the first message the chip is a plain label: a chat keeps its provider, so start a new chat to use another.
- **Settings (session config options).** Agents that offer ACP session config options (Claude Code: Model, Effort, Fast mode, Mode, and Agent when you have custom agents) get one chip per option after the provider chip, in the agent's order. A choice from a list is a dropdown chip like board 1's "Opus ▾": the model shows only its name ("Opus"), anything else its name and value ("Effort: High", "Mode: Manual"). The dropdown is the shared card: each entry's name and description, a sage check on the current one, group names as section labels when the agent groups its entries, and the option's description as the hint line; keyboard and mouse alike. An on/off option is a toggle chip with no chevron: raised and muted while off; while on, sage text on sage at 16 % with a 40 % sage hairline. A `speed` option (Fast mode) carries the zap glyph, others a check or an empty circle. A pick calls `sessions/setConfigOption`; the chips follow the agent's `config_options` updates, so a new model that offers other efforts changes the effort chip, and a change the agent makes itself shows up too. Options stay usable during a turn; if the agent refuses a change, the error shows above the composer.
- **Mode.** For an agent with a `mode` option, that option's chip is the mode chip. Otherwise the mode chip is a dropdown of the session's modes with their descriptions (`sessions/setMode`), keyboard and mouse alike.
- **Model.** Without a `model` option, the model is a read-only label from the provider's usage reports.
- **Context meter (#602).** A 28 px bar and "62% of 200k": the tokens in use (`usage_update.used`) against a limit. The limit is where the agent auto-compacts when the user set it, else the full window the agent reports (`usage_update.size`). The bar turns sand past 80 % and rose past 92 % of the limit. Its tooltip gives the tokens and where the limit comes from: "124k of 200k tokens before auto-compaction. Limit: auto-compact at 20% of the 1M window, from Settings › Agents", or "… Limit: the context window the agent reports. The agent may compact before it; set where in Settings › Agents." A setting that is not a limit is ignored, and the tooltip says why.
  - **Where the limit comes from.** No agent reports its compaction threshold. ACP's `usage_update` has `used`, `size`, `cost` and `_meta` only. The Claude adapter (0.113.0) puts the full window in `size`: `result.modelUsage[model].contextWindow`, so 1M on a 1M model whatever its compaction window. Before the first result it can briefly send `getContextUsage().rawMaxTokens`, which the Agent SDK calls "the resolved autocompact window". Its `_meta` carries only `_claude/model`, `_claude/rateLimit` and `_claude/origin`, and it offers no config option for compaction. Its `autoCompactThreshold`/`autoCompactWindow` stay inside Claude Code (`getContextUsage()`, the user's Claude settings), and the compaction sizes (`preTokens`) go only to JetBrains AIR clients. Coqo never reads `~/.claude` (PLAN §7.3).
  - **The setting.** So every provider gets a user setting, `agents.<provider id>.auto_compact_at` ("Claude Code: auto-compact at" in Settings › Agents). `coqo_agents::register_provider` adds it for any agent. It takes a percent of the window (`80%`) or tokens (`160000`, `160k`), and empty means the full window. The chat reads it live (`coqo_protocol::methods::agents::Usage::context_limit`). If an agent ever reports its threshold, it should come in as a neutral `Usage` field mapped in that agent's `AcpExtensions`, and win over the setting.
- **Kept across restarts.** The daemon keeps each session's options. When a session resumes (a daemon restart, an agent crash) and the agent reports a value it forgot (Claude's adapter keeps the model but not the effort), the daemon sets it again.

![The model menu open, dark](screenshots/settings-dark.png)
![The session menu open, dark](screenshots/session-dark.png)
![The session menu open, light](screenshots/session-light.png)
- **History.** Up in an empty composer recalls the last prompt you sent in this chat, with its mention chips; Up and Down step through earlier ones, and Down past the newest empties the field. Editing the recalled text ends the recall.

Popovers and dropdowns share one card: `surface`, a `border_strong` hairline, a 14 px radius and the deep drop shadow of the bolt popover (`widgets::popover`). The selected row is `surface_selected` with a 10 px radius; a hint line in `text_subtle` 11 px closes the card. A dropdown's list stops growing at 360 px and scrolls (Claude offers a dozen models), keeping the keyboard's choice in view.

When the provider needs a login, a sand banner says how to sign in to the agent's own tool (for Claude Code: run `claude` in a terminal and use `/login`). Coqo never handles the login.

## Resume, retry, forks and reopening (#67)

No board covers these, so they follow board 1's chat language ([ADR 0026](../adr/0026-session-resume-and-forks.md)).

- **Retry:** when the last turn failed or was stopped, its notice ends with a small raised **Retry** button (a `RotateCw` glyph, `text_muted`). It sends the last prompt again as a new turn. The palette's "Retry the last prompt" does the same.
- **Fork from here:** under each prompt bubble, right-aligned, a `text_subtle` "Fork from here" with a `GitBranch` glyph. It shows while the prompt is hovered. It opens a new chat with the transcript before that prompt as context, and the prompt in its composer to edit and send. The palette's "Fork chat" forks the whole chat.
- **A new chat from another** starts with an `Info` notice (a `History` glyph in `text_subtle`): "Continues “<title>”: its transcript goes to the agent with your first message".
- **Ended:** when the agent can't resume a chat after a restart, the transcript gets a rose notice "The agent can't resume this chat: <reason>". The composer gives way to "The agent can't resume this chat. Its transcript stays here to read." and a primary **Start a new chat with this context** button, which takes the composer's text along. The tab and row show the rose error dot, with "Can't resume: …" as the reason.
- **Closed:** in place of the composer, "This chat is closed. Its transcript stays here to read." and a primary **Reopen** button. A reopened chat gets a "Reopened" `Info` notice.

![A chat whose agent lost its session after a restart, dark](screenshots/ended-dark.png)
![A failed turn with Retry, and the History list under CHATS, light](screenshots/history-light.png)

## Sidebar

The CHATS section lists the current workspace's open sessions, newest first, with a 7 px status dot: sage for idle and done, sand when it needs input or permission or is blocked, rose on error, and a pulsing blue while working. Under the title, in `text_subtle` at label size, the agent's status line with its progress ("Running the tests · 2 of 5"), or why the session waits; rows without one stay one line. The row of the active chat tab is `surface_selected`. The **+** next to CHATS and `Ctrl Shift N` (`Cmd Shift N` on macOS) start a chat in the workspace with the first available provider. Under the open chats, a collapsed **History** line (a chevron, `text_label` in `text_subtle`) lists the workspace's closed chats: the 10 newest, titled ones only, each with a `History` glyph and its title in `text_subtle`. A click reopens the chat and shows it; the palette's "Reopen closed chat" reopens the newest. Problems (no folder open, no provider installed, sign-in needed) show under the list in sand.

Below a problem go the provider's buttons, in the primary style:

- When a provider isn't set up (Claude Code before its ACP adapter is installed), the list shows the provider's own message and its setup buttons, such as **Install Claude ACP adapter (npm)**. Nothing installs until the button is pressed. While it runs, the list says what is running. When it finishes, the chat starts.
- When the provider needs a login, the button is the provider's sign-in action, for Claude Code **Open `claude` in a terminal**. It opens a terminal tab in the workspace running the user's own `claude`, where they `/login`. The text says "Sign in to the agent in its own tool.", then the action's `description` (Claude's: "Run `claude` in a terminal and use `/login` there."), then "Then send your message again. Coqo never sees or stores your login." An agent without a description gets the neutral sentences only.
- The chat tab's sign-in banner carries the same button and text.

![The CHATS list before Claude's adapter is installed, dark](screenshots/setup-dark.png)

## Agent neutrality (#604)

The chat talks ACP so that any ACP agent can sit behind it (Codex, Gemini, a custom agent), not only Claude Code. This is the rule for which code may know about Claude:

- **May know Claude:** `crates/agent-claude` (finding `claude`, the adapter install, launch, the session `_meta` with its Agent SDK options, the guide, the plugin, the setup and sign-in wording) and terminal mode (`crates/coqod/src/terminal/agent.rs`, which runs the `claude` TUI). In the protocol, `CLAUDE_PROVIDER_ID` names the provider and nothing more.
- **Must stay neutral:** `crates/acp-host`, `crates/agents`, `crates/protocol` and `crates/coqo` (the chat, commit drafts, PR walkthroughs, questions). They decide from ACP alone: a tool call's `kind`, `status`, `content` and locations; a permission option's `kind` and id (never its position or name); session modes and config-option categories; `available_commands`; `usage_update`; `session_info_update`; MCP elicitation forms. They never decide by a tool name (`Bash`, `Edit`, `Task`), a model id (`opus`, `haiku`), a mode id (`plan`, `default`, `acceptEdits`), a slash-command name or a provider id.
- **Words:** user-facing text in shared code says "the agent" or the provider's name (`ProviderInfo.name`). Agent-specific instructions come from the provider: `ProviderStatus.message`, and a `ProviderAction`'s `label` and `description`.
- **The extension hook (#603):** `coqo-acp-host`'s `AcpExtensions` trait (`AcpOptions.extensions`) is where an agent's own `_meta` is read: the client-capability `_meta` to advertise, and what a tool call's `_meta` says (its parent call, its display terminal's output). The default, `AcpStandard`, reads nothing. `coqo-agent-claude`'s `ClaudeExtensions` reads the Claude adapter's shapes and maps them onto neutral protocol fields (`ToolCall.parent`, `ToolCall.output`). #639 moves the remaining hooks below into the same trait.
- **Adapter hooks:** shared code may read a Claude adapter shape only as a labelled hook. Its doc comment says "Adapter hook (Claude)" or names the adapter's shape. It has to be tolerant, so that an agent that doesn't send the shape gets the plain ACP behaviour. Each hook is listed below with the issue that moves it into `crates/agent-claude` (#639). Don't add a hook without a follow-up issue.
- **Roles (#640):** where Coqo needs one of the agent's modes or models for a part (the plan mode for skeleton mode `always`, the mode that asks before every change for commit drafts, the cheap model), the provider names it in `ProviderInfo.roles` (`AgentProvider::roles`, `AcpOptions.roles`). `coqo-agent-claude` names `plan`, `default` and Haiku. Shared code uses the names and never an id of its own; with none, the feature falls back as below.
- **Fallbacks:** when an agent doesn't send something (no plan mode, no tool name, no usage, no sign-in help), the feature degrades safely and visibly. It never assumes Claude.
- **Tests:** fixtures may be shaped like Claude's adapter. Where behaviour depends on the agent, add a run against the fake ACP agent's plain profile too (`FAKE_ACP_PLAIN=1`: no Claude `_meta`, modes `ask` and `auto` without `plan`).

What the #604 review found in shared code, and where each finding goes:

| Where | Assumes | A generic ACP agent | Status |
|---|---|---|---|
| `acp-host` `convert.rs` `tool_name` | `_meta.claudeCode.toolName` | no name; stats count it by kind | hook → #639 |
| `acp-host` `convert.rs` `editor_tools_failed` | the adapter's `mcpServerStatus` notice | no "editor tools failed" banner | hook → #639 |
| `acp-host` `host.rs`, `convert.rs` | legacy `_auth/status_update`; `claudeai` auth kind | ACP `auth/status_update` only | hook → #639 |
| `acp-host` `elicit.rs` | an option preview in `_meta.*.preview` | no preview | hook → #639 |
| `agents` `tool_use.rs` | Claude Code's `mcp__<server>__<tool>` names | `coqo-editor` tools count as the agent's | hook → #639 |
| chat `tab.rs` `COMPACTION_TITLE` | the adapter's "Compact conversation" call | its own title | hook → #639 |
| `agents` `manager.rs` `PLAN_MODE` | the plan mode's id is `plan` | the plan mode its provider names (`ProviderRoles`), through session modes or a `mode` config option; none named: no plan mode, and the skeleton gate still refuses edits | fixed in #640 |
| `git/draft.rs` `ASKING_MODE`, `cheap_settings` | the `default` mode asks; Haiku is cheap | the asking mode and cheap model its provider names; no asking mode named: no draft (the button says why); no cheap model: lowest effort | fixed in #640 |
| `agent-claude` guide, `pr_view/walkthrough.rs` | the guide and the walkthrough skill reach Claude only; the prompt branches on the provider id | no guide; a skill it doesn't have | #641 |
| chat `mod.rs` `PREFERRED_PROVIDER` | Claude first | the user's `agents.default` (empty: Claude Code, the built-in default in `coqo::settings`), else the first available provider | fixed in #642 |
| chat sign-in help | "run `claude` and use `/login`" | neutral text, provider's `description` | fixed in #604 |
| chat rules note, context tooltip | "Claude's permission requests", "Claude Code compacts" | neutral text | fixed in #604 |
| live tool calls, subagents (#603) | the adapter's `_meta.terminal_*` and `_meta.claudeCode.parentToolUseId` | running rows from `status`; a call still running after its turn is a background row; a flat list | `ClaudeExtensions` in `agent-claude` |

The MCP servers and plugins list (`agents/tools`, ADR 0050, #674) follows the rule without a new hook: `AgentProvider::tools` defaults to `None`, which plain ACP agents and `AcpStandard` keep, and the client then says the agent doesn't report them. A provider fills the rows, their labels and their actions; a `ChatCommand` action's text goes to the open chats verbatim, so shared code never parses a slash command. A turn sent from Settings is a `user_message` with `from: settings`, and the chat shows it as one compact row ("From Settings: …") instead of a bubble.

The review found these neutral already: permission cards and rules, which work by ACP kind and raw-input keys such as `command`/`cmd`, `file_path`/`path` and `cwd`/`workdir`. Also the model and mode menus (ACP config-option categories), slash commands (`available_commands`), titles, usage, plan approval (`switch_mode`), elicitation questions and the client capabilities Coqo advertises. The context meter's limit (#602) follows the same rule: it comes from `usage_update` and a setting keyed by provider id, never from a model id or the adapter's `_meta`. Live tool calls and subagents (#603) follow it through the extension hook.

## Reattaching

A chat tab saves only its session id. When it comes back (a new window, a restart), it asks `sessions/get` for the session's info and subscribes to `sessions/updates` from seq 0, so the whole transcript replays, then the live stream follows. After a dropped connection it resubscribes from the last seq it applied; if the daemon can't replay that far (`RESUME_GAP`) it starts over from 0.

## Light appearance

![A chat tab waiting for permission, light](screenshots/chat-light.png)

![The @-mention popover, light](screenshots/composer-light.png)

![The model menu open, light](screenshots/settings-light.png)

To regenerate the screenshots, run `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored chat_screenshots` (offscreen, needs a GPU) and downscale the 2× PNGs to 1440×900 as `chat-<appearance>.png`, `composer-<appearance>.png`, `settings-<appearance>.png`, `question-<appearance>.png`, `plan-<appearance>.png` and `setup-dark.png`. `cargo test -p coqo -- --ignored tool_rows_screenshots` writes `tools-<appearance>.png`.
