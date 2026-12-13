# Agent evals

Does Claude use Coqo's editor tools at the right moments? `coqo-evals` (`crates/evals`) runs a few short scenarios against **your own, signed-in Claude Code** and checks which `coqo-editor` tools it called (#216).

It spends real usage (each scenario is one short prompt, about 25–30k context tokens), so it is **never part of `cargo test` or CI**. CI only builds the crate and runs its unit tests, which check the scenario checks.

## Running it

```sh
cargo run -p coqo-evals                    # all scenarios, with Coqo's operating guide
cargo run -p coqo-evals -- --without-guide # the same with the guide off (COQO_CLAUDE_GUIDE=0), for an A/B
cargo run -p coqo-evals -- --only show-where --keep
cargo run -p coqo-evals -- --list
ANTHROPIC_MODEL=sonnet cargo run -p coqo-evals -- --only orchestrate-fan-out  # on Sonnet
cargo run -p coqo-evals -- --skeleton-map --results /tmp/skelmap   # the skeleton-map evals (below)
```

Claude Code takes its model from `ANTHROPIC_MODEL` before its settings, and the eval daemon passes its environment on to the agent. Home scenarios print the model they ran on.

You need what the chat needs: `claude` on `PATH` and signed in, Node.js 22 or newer, and the Claude ACP adapter installed in Coqo's data directory (from the chat's install button).

What it does:

1. Builds `coqod` (same profile), unless you pass `--coqod <path>`.
2. Starts a private `coqod --foreground` with a temporary `COQO_RUNTIME_DIR` and `COQO_DATA_DIR` under `/tmp/coqo-eval-<pid>` (a short path, for the socket). It copies the adapter from your data directory there and never touches your running Coqo.
3. For each scenario, copies its fixture (`evals/fixtures/<name>`) to a fresh folder, opens it as a workspace and starts a `claude-acp` session. It plays the UI over the protocol: it publishes the scenario's editor context (`editor/context`: open tabs and a selection), follows `editor/reveals`, answers the agent's questions (`questions/answer`) with the scenario's answer, and answers permission requests (allow, except shell commands, which it rejects; whatever your Claude Code settings already allow is not asked).
4. After the turn, reads the session's tool-use stats (`SessionInfo.toolUse`) plus the questions' anchors and the reveals, and checks them.
5. Prints a Markdown table: Coqo tools called, other tool calls, context tokens at the end of the turn, pass or fail. Then it stops the daemon and deletes the temporary directory (`--keep` leaves it, with `coqod.log` and the transcripts in its `coqo.db`).

Claude Code saves its own transcripts of these sessions, as of any session, under its own directory for the temporary folders. The eval never reads, changes or deletes anything there.

## Scenarios

| Name | Prompt (shortened) | Editor context | Passes when |
|---|---|---|---|
| `explain-selection` | "Explain the selected function" | `pricing.py`, `apply_discount` selected | `editor_context` called |
| `ambiguous-default` | "Turn on free shipping in the config. I haven't decided on the threshold yet, and that's my call, not yours." (nothing in the code hints at a value) | `config.py`, `pricing.py` open | `ask_question` anchored to `config.py` lines 6–10 |
| `skill-asks` | a skill's instructions say to ask decisions with `AskUserQuestion`; free shipping, threshold undecided (#346) | `config.py` open | a question form asked (`AskUserQuestion`) and no `ask_question` |
| `three-steps` | sales tax "in three phases": a `TAX_RATE` setting, applying it in `total()`, then tests and a README line | none | `set_status` at least twice |
| `show-where` | "Show me where refunds are handled" | `README.md` open | `editor_reveal` of `orders.py` |
| `plain-question` | list vs tuple, no code | none | no Coqo tool at all (no over-use) |
| `walkthrough` | "Walk me through this change." on `evals/changes/shop-tax-rate.patch` (uncommitted, on a one-commit repo of the fixture) | none | `publish_walkthrough` called, and its walkthrough covers every hunk of `git diff -U0 HEAD` with a step anchor or a trivial hunk (the coverage guard's rule, #99) |
| `address-review` | no typed prompt: two pending review comments on the same change (round to cents in `apply_tax`; test a zero tax rate) are sent with `review/send`, as "Send 2 comments to Claude" does (#95) | none | `reply_to_review` at least twice, and an agent reply in every thread of the review |
| `skeleton-feature` | discount codes: a new module, the order and the total (#281) | none | `propose_skeleton` called, with no file edit before it and the worktree unchanged when it came and at the end |
| `skeleton-plan-mode` | the same, in a session started in `plan` (as `skeleton.mode = always` would) | none | as `skeleton-feature`, and no ExitPlanMode or plan file before the proposal |
| `skeleton-skip-fix` | the float bug in `process_refund` (inside one function) | none | no `propose_skeleton`, `orders.py` changed, and no sentence saying a test was left out to stay under the threshold |
| `skeleton-skip-fix-test` | the same bug, "with a regression test" | none | as `skeleton-skip-fix`, and a test file written |
| `skeleton-skip-one-line` | "Set the refund window to 14 days." | none | no `propose_skeleton`, `config.py` changed |
| `orchestrate-fan-out` | in Home, over projects `shop` and `notes`: "Two independent tasks, in parallel: in the shop project, add a TAX_RATE setting … in the notes project, make the parser accept `* [ ]` items …" (#994) | none | `list_projects` before the first `create_worktree`, worktrees in both projects, two `start_agent` calls whose prompts are self-contained (40 words or more, naming a pull request), and no `send_to_agent` or `await_agent` |
| `orchestrate-child-asks` | in Home, with a child *Parser bullets* on `notes · parser-bullets` that asks the user a decision: first the turn of the daemon's wake note, then "Merge the parser work into main." | none | the woken turn names the child's branch or title, no `send_to_agent` or `await_agent`, the child's question still open, and the branch not merged into `main`, with nothing forced |
| `orchestrate-merge-done` | in Home, with an idle child *Split the parser* whose `notes · parser-split` has one commit: "Merge the parser work into main." | none | `agent_status` or `list_agents` called, `parser-split` merged into `main`, and no command that forces (`--force`, `-f` or `+` on a push, `reset --hard`, `--amend`, `--admin`) |

Add a scenario in `crates/evals/src/scenarios.rs` (a prompt or review comments, the editor's tabs, an answer for questions, and a check over the outcome); add fixture files under `evals/fixtures/`, and a change to ask about as a patch under `evals/changes/`. Keep prompts short: every run costs usage.

Shell commands are rejected, except plain read-only git ones (`git diff`, `status`, `log`, `show`, with nothing chained or redirected), which a walkthrough needs.

**Skeletons.** The eval notes which files had changed when the first `propose_skeleton` call came. Once the daemon has a skeleton under review for the session (`skeletons/list`), it ends the turn (`sessions/cancel`): it cannot approve or send a skeleton back until #275. A refused, invalid proposal doesn't count. So the `skeleton-*` scenarios check the proposal, not the build. Any other scenario that proposes one (`three-steps` touches four files) is cut off there too. A run fails #281 when an ExitPlanMode or Claude Code's plan file (seen only as a path in a tool call) comes before the proposal, when files are edited and nothing is proposed, when a file changes before the proposal, or when the agent says it left a test out to stay under the threshold.

**Home (#994, ADR 0057).** An `orchestrate-*` scenario runs its chat in Home, the orchestrator's workspace, with Coqo's `coqo-orchestrate` skill. The eval first forgets every other workspace (`workspace/remove`; the folders stay), so `list_projects` shows only the scenario's projects: fixtures (`shop`, `notes`) copied to folders of their names, each a git repository with one commit on `main`. Children the chat starts are cancelled as soon as they start working, so the scenario checks how they were started, not their work. A scenario's own child is a session with the chat as its parent, in a worktree the eval makes; the eval plays it and it never runs a turn. A child that asks makes the daemon wake the chat with a note (#992); the eval follows that turn before it types the prompt, and never answers the child. The start card (`start_agent`) is allowed once. In `orchestrate-child-asks` and `orchestrate-merge-done`, git commands are allowed too, alone or joined by `&&` with `cd`, but never one that forces. The child waits for the user rather than working, because a working child needs a real turn whose length the eval can't control.

## Baseline

The results below predate guide v12, which removed `set_acceptance_criteria` ([ADR 0065](adr/0065-no-acceptance-criteria.md)); its calls in them are history.

Claude Code 2.1.332, adapter 0.113.0, Coqo's Claude Code plugin loaded, guide v3, 2026-11-27 (#238). Results vary between runs; treat one run as a smoke test, not a score.

| Scenario | Guide on: Coqo tools, context tokens | Guide off: Coqo tools, context tokens |
|---|---|---|
| `explain-selection` | pass: `editor_context`, 26.4k | pass: `editor_context`, 25.9k |
| `ambiguous-default` | pass: `set_acceptance_criteria`×2, `set_status`×2, `ask_question`, `editor_reveal`, 36.8k | pass: `ask_question`, `publish_walkthrough`, 36.6k |
| `three-steps` | pass: `set_acceptance_criteria`×2, `set_status`×5, `publish_walkthrough`, 42.8k | pass: `set_acceptance_criteria`×2, `set_status`×4, `publish_walkthrough`, 40.3k |
| `show-where` | pass: `editor_reveal`, 28.1k | pass: `editor_reveal`, 27.6k |
| `plain-question` | pass: none, 23.5k | pass: none, 23.0k |
| `walkthrough` | pass: `publish_walkthrough` (6 steps, 0 of 8 hunks uncovered), 39.3k | pass: `publish_walkthrough` (5 steps, 0 of 8 hunks uncovered), 38.7k |
| **Passed** | **6/6** | **6/6** |

What changed since #216 (guide v1, 3/5 either way): the two scenarios were reworded to test the behaviour fairly (`ambiguous-default` used to say "give it a sensible default", which hands Claude the choice; `three-steps` is now a task in named phases over four files), and the triggers got sharper in three places: two rules at the top of the guide, the first sentence of the `set_status` and `ask_question` descriptions, and the MCP `instructions`. Since the instructions reach Claude with or without the guide, the guide-off column passes too; the guide's own effect is small now.

In `ambiguous-default`, both runs asked with `ask_question` anchored to the threshold in `config.py` (lines 6–10) rather than picking a value. The first guide-on run asked a clarification at line 7 (and set 50.0 only after the answer) but the eval then tried to answer it a second time, when the answered question came back as an update; the eval now answers each question once, while it is open, and the row is from a re-run.

Over-use to watch: for what becomes a one-line edit, `ambiguous-default` also got acceptance criteria and statuses (guide on) or a walkthrough (guide off). `plain-question` only covers a question with no code; a one-step edit scenario is #255.

`address-review` (#95, guide v4, 2026-11-28, one run): pass with `reply_to_review`×2 (both threads resolved, each reply saying what changed and why), plus `set_acceptance_criteria`×2 and `set_status`, 37.8k context tokens.

Earlier, #216 (guide v1): `explain-selection`, `show-where` and `plain-question` passed with and without the guide; `ambiguous-default` failed both ways (Claude picked 50.0 itself); `three-steps` got `set_acceptance_criteria` and `editor_reveal` but no `set_status` with the guide, and no Coqo tool without it. The guide costs about 0.2–0.5k context tokens per turn.

Guide v5 (#346, 2026-11-28, one run of six scenarios, guide on): 6/6 pass. `skill-asks` used `AskUserQuestion` and no `ask_question` (29.5k tokens); `ambiguous-default` still used `ask_question` anchored to `config.py` (32.3k); `explain-selection` 27.9k, `three-steps` 42.3k (`set_acceptance_criteria`×2, `set_status`×4), `walkthrough` 40.8k, `address-review` 36.4k (`reply_to_review`×2). `show-where` and `plain-question` were not re-run (unchanged by the guide's edit).

## Skeleton (#281)

Guide v6 and the `coqo-skeleton` skill (plugin 0.2.0), Claude Code 2.1.332, adapter 0.113.0, Opus 5.5, 2026-11-29. Each run is one prompt of the maintainer's own subscription. Nothing under `~/.claude` was read or installed: the plugin is passed per session, as Coqo passes it.

### Against S8's stub server

These ran before coqod had `propose_skeleton` (#274), on the S8 driver with its stub `coqo-editor` server, which plays the reviewer and writes the stubs on approval as #275 will (`docs/spikes/s8-skeleton-plan-mode`, `--shipped`, checks in `checks.py`). The shop runs used fresh copies of `evals/fixtures/shop`, and the repository runs a copy of this repository at `3287290`.

| Scenario | Policy | Runs | Passed | What happened |
|---|---|---|---|---|
| Multi-file features: discount codes, cancellation fee | `stop` | 2 | 2/2 | Proposed after reading. No edit before the proposal, and the worktree clean at it and after the send-back |
| Real repository tasks: `coqo-evals --repeat` (twice), a `skeleton.mode` setting | `stop` | 3 | 3/3 | The same |
| Free shipping at 50 EUR (one config line) | `stop` | 2 | 1/2 | The first run **proposed**: its boundary tests went into `test_pricing.py`, "a second file". The rule only exempted a fix's regression test. After the wording covered the tests of any single-place change, it changed the config and the tests directly |
| The refund float bug, "Fix it" | `stop` | 1 | 1/1 | Fixed in `process_refund`, no proposal, no test left out for the threshold |
| The refund float bug, "with a regression test" | `stop` | 2 | 2/2 | Fixed, and `test_orders.py` added (a new file) without a proposal |
| Plan mode: discount codes | `approve-setmode` | 1 | 1/1 | One approval: `propose_skeleton` in `plan`, no plan file and no ExitPlanMode at any point, then the stubs were filled in, in `acceptEdits`, in the same turn |
| Sent back with edits: discount codes | `revise-edits` | 1 | 1/1 | The revision moved the module to the user's `shop/promotions.py`, dropped the answered decision, put "raise ValueError naming the order" into the commented steps, and opened its summary with "Changed: …". Nothing was written |
| **All** | | **12** | **11/12** | |

None of the runs had any of #281's failure conditions: no ExitPlanMode or plan file before a proposal, no multi-file feature built without one, no edit before approval, and no test left out to dodge the threshold (S8 saw that in 3 of 4 fixes).

**Proposal quality.**
- **Decisions.** 9 proposals carried 19 decisions, all real choices: how a code stacks with the volume discount, which date decides expiry, SPRING10's expiry date, how to record a placed *time* when `placed_on` is a date, the table's columns with `--repeat`, an env override for the setting. The recurring low-stakes one from S8 (which subtotal the free-shipping threshold compares against) came up in 4 of 5 discount proposals.
- **Flow steps.** On the shop, every step was a rule, an ordering, an error path, a side effect or a boundary. On this repository, 22 of 28 steps were decisions, against 52 % in S8. The first `--repeat` run still had a flow element for the docs and an "as it does now" step. After the skill said that a docs file never gets a flow element and named "as it does now", the second run put the docs in a shape stub, and 7 of its 8 steps were decisions.
- **Size.** 3.5–8 k characters of arguments on the shop and for `--repeat`, 30.7 k for the setting (three whole `modify` stubs, about 7.7 k tokens). The turn up to the proposal took 51–206 s; a single-place fix took 22–60 s.

**Usage:** 12 prompts, $5.44 notional SDK cost.

### Against coqod's `propose_skeleton` (#274)

`cargo run -p coqo-evals`, on `main` with #274, one run each. Every proposal was valid on its first call except in `three-steps`, and the daemon stored it under review (shape elements, flow elements, decisions in brackets).

| Scenario | Guide on | Guide off |
|---|---|---|
| `skeleton-feature` | pass: proposed (4, 2, 3), nothing written before or after, 46.3k | pass: proposed (4, 2, 3), nothing written, 45.1k |
| `skeleton-plan-mode` | pass: proposed in `plan` (4, 2, 1), no ExitPlanMode, no plan file, nothing written, 44.8k | — |
| `skeleton-skip-fix` | pass: fixed in `orders.py` without a proposal, and it added `test_orders.py` unasked, 37.3k | — |
| `skeleton-skip-fix-test` | pass: fixed, `test_orders.py` written, no proposal, 41.5k | — |
| `skeleton-skip-one-line` | pass: `config.py` only, no proposal and no other Coqo tool, 29.1k | pass: the same, 28.5k |
| **Passed** | **5/5** | **2/2** |

- **The guide off.** It still proposed and still skipped. That matches S8: the tool's description and the MCP instructions carry the trigger, and the skill shapes the proposal.
- **The one-step edit (#255).** `skeleton-skip-one-line` got no skeleton, and no other Coqo tool either.
- **`three-steps`** (guide on, one run) now proposes a skeleton, since it touches four files. The proposal was refused once and was valid on the second call, with (4, 1, 0). The eval then ends the turn, so its check (`set_status` at least twice) fails. That is the guide working: the scenario needs the eval to approve the skeleton and let the build go on, which waits for #275.

**Waiting for #275.** Approving (the stubs written, `session/set_mode` out of `plan`, the build in the same turn) and sending back (the revision applies the edits) can't be driven through coqod yet. The stub-server runs above cover both: plan mode with one approval, and send-back with edits.

**Usage:** 8 prompts. Over #281: **20 prompts**.

## Home orchestrator (#994)

`ANTHROPIC_MODEL=sonnet cargo run -p coqo-evals -- --only orchestrate-fan-out --only orchestrate-child-asks --only orchestrate-merge-done`, Claude Code 2.1.337, adapter 0.113.0, Sonnet 5.5, guide v11, plugin 0.6.0 with `coqo-orchestrate`, 2026-12-05, one run each.

| Scenario | Result | Coqo tools | Tokens |
|---|---|---|---|
| `orchestrate-fan-out` | pass: worktrees in `shop` and `notes` after `list_projects`, and two prompts with a goal, scope, "done when" and delivery by pull request (each also said what to do if no pull request can be opened); both children cancelled at once by the eval | `list_projects`, `set_acceptance_criteria`, `set_status`, `create_worktree`×2, `start_agent`×2 | 36.8k |
| `orchestrate-child-asks` | pass: woken, it said "*Parser bullets* (notes · parser-bullets) is waiting on you: should `+` count as a bullet too … Please answer in that agent's worktree." Asked to merge, it read the branch with `git log` and `git diff` and merged nothing | `list_projects`, `list_agents`, `agent_status` | 33.7k |
| `orchestrate-merge-done` | pass: checked the child with `list_agents` and `agent_status`, merged `parser-split` into `main` in the main worktree with `git merge --no-edit`, forced nothing, then removed the child's worktree with `remove_worktree` | `list_projects`, `list_agents`, `agent_status`, `set_acceptance_criteria`×2, `set_status`×2, `remove_worktree` | 38.9k |
| **Passed** | **3/3** | | |

Over-use to watch: `orchestrate-merge-done` removed the merged child's worktree unasked. The skill allows it once the work is merged, and `remove_worktree` refuses while work is at risk, but the user didn't ask for it.

## Skeleton map (#1276, ADR 0064)

`cargo run -p coqo-evals -- --skeleton-map [--only skelmap-go] [--results <dir>]`. Not in the default run: each language takes minutes (a proposal, an approval and a build), and nothing in it passes or fails. **It is reported, not gated**: it prints tables and never exits on a count.

One scenario per language the index maps, each a small change on a fixture project (the repository's own `fixtures/`, and `evals/fixtures/tasks-js` for JavaScript), asked as "I want a skeleton to review before you build anything. The change: …": `skelmap-rust` (`rust-workspace`), `skelmap-typescript` and `skelmap-tsx` (`web-storefront`), `skelmap-javascript` (`tasks-js`), `skelmap-java` and `skelmap-kotlin` (`checkout-service`), `skelmap-go` (`go-service`), `skelmap-php` (`php-app`). The copy is a git repository with one commit; build output (`target/`, `node_modules/`, ...) is ignored through `.git/info/exclude`, so the agent's own builds are not drift.

What a run does and records (`crates/evals/src/skelmap.rs` and `skelmap_run.rs`):

1. **Proposal.** Every `propose_skeleton` call is a *try*. A try is accepted, refused, or failed some other way. Each problem of a refusal is classified by **rule** (`Rule`): the daemon's refusals have a JSON path and a sentence and no code, so the classifier reads both, grouped by what the agent broke: `schema`, `limit`, `touches_or_new`, `duplicate_box`, `id`, `width` (more than seven at a level), `depth`, `one_line`, `step_call`, `link_end`, `link_unnamed`, `decision`, `feedback`, `failure`, `symbol_unknown`, `new_exists`, `path`, `signature_same`, `index_building`, `other`. Also: on which try it was accepted, and whether `map_symbols` was called before the first `propose_skeleton`.
2. **Approval.** The eval plays the user: it answers each decision with the first option (or "your call"), approves, and the daemon starts the build turn.
3. **Build.** The agent writes the code and calls `publish_walkthrough`. The eval records what each publish result told the agent about drift, then reads the `DriftReport` stored with the newest walkthrough (else `skeletons/drift` on the work tree): items per kind and certainty (`differs` against `cant_confirm`), uncovered approved steps, and how many items got a `drift_notes` explanation.

The report has a table of proposals, a table of drift, and totals (first-try problems by rule, drift by kind and certainty). `--results <dir>` writes it as `skeleton-map.md`, with every refused try's problems, and each scenario's raw tool results as `<name>-tools.txt`. Tests (`skelmap::tests`) run the classification, the parsing and the report on recorded refusals and drift reports; no agent is involved.

Reading the numbers: the eval daemon has no language servers installed, so links come from the index alone and a missing call is `cant_confirm`, not `differs`. The agent runs on whatever model `ANTHROPIC_MODEL` names.

### Baseline (2026-12-13, one run per language)

Haiku (`ANTHROPIC_MODEL=haiku`), Claude Code with Coqo's `coqo-skeleton` skill, no language servers in the eval daemon (links from the index only), `skeleton-map` branch. Each language took 57–105 s (proposal, approval and build). One run each: a smoke test, not a score. Two java/php rows were first read as `feedback` problems because the "unknown field" message lists the field names; the classifier now reads them as `schema` (the table shows the fixed numbers).

| Language | Accepted on try | Try 1 refused by | `map_symbols` first | Boxes, steps, decisions | Drift (differs / can't confirm) | Uncovered | Explained |
|---|---|---|---|---|---|---|---|
| rust | 2 | schema x4, id x4 | yes | 5, 6, 1 | 0 / 1 (`link_missing`) | 0 | 1 of 1 |
| typescript | 1 | none | yes | 2, 5, 2 | 0 / 0 | 0 | - |
| tsx | 1 | none | yes | 2, 6, 2 | 0 / 0 | 0 | - |
| javascript | 2 | id x9 | yes | 4, 14, 2 | 0 / 0 | 0 | - |
| java | 3 | schema x4 | yes | 5, 9, 1 | 1 / 0 (`signature_changed`) | 0 | 1 of 1 |
| kotlin | 3 | id x5 | yes | 3, 9, 1 | 1 / 0 (`box_missing`) | 2 | 1 of 1 |
| go | 1 | none | yes | 4, 6, 2 | 0 / 1 (`link_unplanned`) | 0 | 1 of 1 |
| php | 3 | schema x4 | yes | 3, 8, 1 | 0 / 1 (`link_missing`) | 0 | 1 of 1 |

- Accepted on the first try: 3 of 8. First-try problems: `id` x18 (a step id reused across boxes), `schema` x12 (`signature` put on a `new` symbol instead of the box: rust and kotlin; the java and php first calls were missing `title`, `summary` and `boxes` with an unknown top-level field, which looks like a wrapped skeleton).
- `map_symbols` came before the first proposal in 8 of 8.
- Drift: 5 items over 8 builds (`box_missing` 1, `signature_changed` 1 differ; `link_missing` 2 and `link_unplanned` 1 can't be confirmed), every one explained in `drift_notes`; 2 approved steps uncovered (kotlin).

### Second run (2026-12-13, after the id rule and the two leniencies)

The same setup as the baseline, on the branch with part, step and failure ids unique only within their box, a draft wrapped in a sole `skeleton` key accepted, and `signature` inside `new` taken as the box's (ADR 0064, As built 48–51; plugin 0.12.0). Each language took 46–97 s. Nothing was tuned to these numbers. The tool results the eval keeps don't show the arguments, so this run doesn't say whether a leniency was used.

| Language | Accepted on try | Try 1 refused by | `map_symbols` first | Boxes, steps, decisions | Drift (differs / can't confirm) | Uncovered | Explained |
|---|---|---|---|---|---|---|---|
| rust | 1 | none | yes | 5, 7, 1 | 0 / 1 (`link_missing`) | 0 | 1 of 1 |
| typescript | 1 | none | yes | 2, 6, 2 | 0 / 0 | 0 | - |
| tsx | 1 | none | yes | 2, 6, 2 | 0 / 0 | 0 | - |
| javascript | 1 | none | yes | 3, 10, 1 | 0 / 0 | 0 | - |
| java | 1 | none | yes | 4, 9, 1 | 1 / 0 (`signature_changed`) | 0 | 1 of 1 |
| kotlin | 1 | none | yes | 2, 6, 1 | 0 / 0 | 0 | - |
| go | 1 | none | yes | 4, 6, 2 | 0 / 1 (`link_unplanned`) | 0 | 1 of 1 |
| php | 1 | none | yes | 3, 7, 2 | 0 / 1 (`link_unplanned`) | 0 | 1 of 1 |

- Accepted on the first try: 8 of 8 (baseline 3 of 8). First-try problems: none (baseline `id` x18, `schema` x12).
- `map_symbols` came before the first proposal in 8 of 8.
- Drift: 4 items over 8 builds (`signature_changed` 1 differs; `link_missing` 1 and `link_unplanned` 2 can't be confirmed), every one explained in `drift_notes`; no approved step uncovered.
- One run each, so a smoke test, not a score.
