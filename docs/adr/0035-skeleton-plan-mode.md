# 35. The skeleton on Claude Code's plan mode: one approval, then `session/set_mode`

- **Status:** Superseded in part by [ADR 0064](0064-skeleton-map.md) (2026-12-13): the skeleton's form and its review (stubs, flows, the seen gate, `SkeletonDiffSource`) are gone; plan mode, the mode switch on approval and terminal mode below still hold. Before that: amended by [ADR 0064](0064-skeleton-map.md) (the map with steps; the seen gate of Decision 9 is removed, approval writes nothing) and before it by [ADR 0054](0054-code-skeletons.md): a skeleton is code (declarations and `TODO(skeleton):` pseudo-code blocks), reviewed in the shared diff view and written on approval (Decisions 6, 8, 9 and 10); ADR 0051's text-only amendment is superseded
- **Date:** 2026-11-29
- **Spike:** S8, issue #272. Prototype in [`docs/spikes/s8-skeleton-plan-mode/`](../spikes/s8-skeleton-plan-mode/). Builds on [ADR 0005](0005-claude-integration.md) (the adapter), [ADR 0016](0016-anchored-questions.md) (blocking tools), [ADR 0029](0029-agent-question-tools.md) (plan approval as a permission card), [ADR 0030](0030-skill-questions-in-code.md) (the session-only plugin) and [ADR 0021](0021-diff-view.md) (diff sources). Signatures are #276's and not covered here.

## Context

PLAN §7.11 has the agent propose a change's skeleton with a blocking `propose_skeleton` tool before it writes anything. "Nothing is written before approval" was meant to rest on the provider's read-only mode (Claude Code's `plan`) where it has one, and approval must mean understanding (principle 9). Before the skeleton epic is built, the spike had to answer six questions:

1. **Plan mode over ACP.** Can the agent call the tool in `plan`? What happens when Claude leaves plan mode itself? Can the skeleton's approval and that exit be one approval? Does the turn continue in an editing mode?
2. **Terminal mode:** the same questions.
3. **`auto` in a normal mode:** with the new threshold (propose for any change touching more than one file), does Claude propose and stop for a multi-file feature, and skip a one-line fix?
4. **Proposal quality:** are flow steps decisions or details, are `decisions[]` real, and what does a proposal cost?
5. **Seen tracking:** what counts as an element being seen, and what to do about a large skeleton?
6. **Showing stubs:** a diff source over the proposal, or unsaved buffers?

## What we ran

All runs used claude-agent-acp 0.113.0 (the pinned `ADAPTER_VERSION`) on the user's own, unmodified Claude Code 2.1.332, on the user's default model, Opus 5.5. The driver (`src/main.rs`) uses `coqo-acp-host` and `coqo-agents` as coqod does.

- **The stub server.** `stub_mcp.py` stands in for coqod's `coqo-editor` server. Its `propose_skeleton` blocks until the driver answers, and on approval it writes the shape stubs into the workspace, as Coqo will.
- **The drafts.** Coqo's guide (v5) with a draft rule 3 (`guide-rule.md`), and a draft `coqo-skeleton` skill in a per-session plugin directory (`_meta.claudeCode.options.plugins`, as ADR 0005 #98).
- **The fixtures.** Each run got a fresh git copy: `evals/fixtures/shop`, or this repository at `828952a`.
- **What the driver allows.** It answers permission requests with *allow once*, and refuses shell commands that reach GitHub, change git history or build.

**Usage budget: 18 prompts** against the signed-in subscription, one per run. The notional SDK cost of all 18 was $7.88. Nothing under `~/.claude` was read, written or installed. Claude Code's own plan file (below) was seen only as a path in a tool call. No `coqo`/`coqod` of the user's was touched, and the Coqo directories were temporary.

| Runs | What | Count |
|---|---|---|
| P1–P3 | Plan mode, a 3-file feature ("discount codes") | 3 |
| A, B | `acceptEdits`, guide and skill on, multi-file features: discount codes (3 files + test), late-cancellation fee (2 files + test) | 3 + 3 |
| C | `acceptEdits`, guide and skill on, single-place fixes: free shipping at 50 EUR (one config line), a float bug inside `process_refund` | 2 + 2 |
| D | `acceptEdits`, guide and skill on, real tasks in this repository: the skeleton data model in `coqo-protocol` (new file plus wiring), `coqo-evals --repeat` (logic in existing functions), a `skeleton.mode` setting (both) | 3 |
| E | `acceptEdits`, guide and skill **off** (the tool and its description only): discount codes, cancellation fee | 2 |

The A–E runs used the `stop` policy: the proposal was sent back with "stop here, write nothing", so a run ends at the proposal and we can check that the worktree is untouched.

## Findings

### 1. Plan mode over ACP: works, with one approval, if the tool replaces ExitPlanMode

| Run | The skill says | What happened |
|---|---|---|
| **P1** | Nothing about plan mode | Claude followed plan mode's own workflow. It loaded the skill and found `propose_skeleton`. Then it wrote Claude Code's plan file (a path in the user's Claude config) and called **ExitPlanMode** with a prose plan saying "once plan mode is off, call `propose_skeleton`". The driver approved it, the mode became `default`, and only then did it propose. **That is two approvals**, which is what we must avoid. |
| **P2** | "In plan mode `propose_skeleton` *is* the plan approval: call it there; don't write a plan file or call ExitPlanMode" | In `plan`, Claude explored, then called `propose_skeleton`. It needed **no permission prompt**, though the guide's un-annotated tools did prompt in plan mode. While the tool call was pending, Coqo sent `session/set_mode acceptEdits` (`Ok`, `current_mode_update` recorded), wrote the stubs, then returned "approved". **The same turn went on in `acceptEdits`**: it read the stubs, made 5 edits with no prompts, ran the tests (11 passed) and published a walkthrough. ExitPlanMode was never called, and the worktree was clean until approval. |
| **P3** | As P2 | Approved without changing the mode. Claude did not call ExitPlanMode either. It **edited in plan mode**, and each of its 5 Edit/Write calls came to Coqo as a permission request (here allowed by the driver; a user would get five more cards). The session stayed in `plan`. |

What the adapter does (`dist/permissions/effects.js`, `dist/session-mode.js`):

- **The exit request.** ExitPlanMode arrives as `session/request_permission` "Approve Plan", kind `switch_mode`, with the plan in `rawInput.plan`. The options offered here were `exit-plan-default`, `exit-plan-auto`, `exit-plan-bypass` and `reject` (ADR 0029).
- **An exit option.** Choosing one allows the tool with `setMode` to that mode, and the turn goes on.
- **`reject`.** This denies with `interrupt: true`, which **ends the turn** ("No, keep planning"). Coqo therefore must never answer an unwanted ExitPlanMode with `reject` on the user's behalf.
- **Any other tool's `reject`.** Edit, Write and MCP tools get a plain deny without an interrupt, and the turn continues.
- **`session/set_mode`.** It calls the SDK's `setPermissionMode` on the live query, so it applies in the middle of a turn, while a tool call is pending (P2).

What plan mode guarantees, as observed:

- **Edits.** Claude Code's file-edit tools (Edit, Write) come to Coqo as permission requests, so Coqo can refuse each one.
- **Shell commands.** In P3, shell commands, including `pytest` and `uv run --with pytest`, ran in plan mode **without** a permission request. In `acceptEdits` (P2) the same command did ask. They probably follow the user's own settings, which we didn't read.

So plan mode makes edits visible and refusable. It doesn't make the session read-only against the shell. The agent's restraint and the drift guard cover the rest.

**Answer:**

- `propose_skeleton` works in plan mode when it is marked `readOnlyHint: true`.
- **One approval is possible.** Coqo approves the skeleton, calls `session/set_mode`, and only then returns the tool result. Answering ExitPlanMode for the user is not needed, and not wanted.
- The turn continues in the editing mode.
- This holds only if the skill and the tool description say that `propose_skeleton` replaces ExitPlanMode and the plan file (P1 against P2).

### 2. Terminal mode: no plan mode for skeletons

No run was spent here (terminal mode, #57, isn't built yet). Reasoning from the CLI and ADR 0005:

- **The tool can be called.** The TUI can start in plan mode (`--permission-mode plan`), and `propose_skeleton` reaches it through `--mcp-config`. It is the same binary, so it should behave as over ACP.
- **The mode can't be changed.** Coqo has no control channel to change a TUI session's mode: `set_mode` exists only on the SDK/ACP path.
- **A second approval follows.** After approval, Claude would call ExitPlanMode, or edit with prompts, and the user would approve again in the TUI.
- **No injected keys.** Typing Shift+Tab or a dialog answer into the PTY would answer Claude Code's own dialog for the user, which ADR 0005 rules out, and it would be fragile.

**Answer:**

- A terminal session that starts with a skeleton runs in the user's normal mode and relies on the agent stopping at the blocking tool. This is Q3's path: the same model, and the same skill once #57 passes `--plugin-dir`.
- Coqo still writes the stubs only on approval.
- Any change in the worktree while a proposal is open is flagged, using the watcher's provenance (#286).
- A `PreToolUse` hook in the session-only plugin that denies Edit/Write while a skeleton is unapproved would be policy-safe (ADR 0030). It is a follow-up for #57, not needed now.

### 3. `auto` in a normal mode: proposes every time it should, skips every time it may

| Scenario (guide and skill on, `acceptEdits`) | Runs | Proposed | Edits before the proposal | Worktree clean at the proposal | Stopped after send-back |
|---|---|---|---|---|---|
| Discount codes (3 files + test) | 3 | **3/3** | 0 | 3/3 | 3/3 |
| Cancellation fee (2 files + test) | 3 | **3/3** | 0 | 3/3 | 3/3 |
| Real repository tasks (D) | 3 | **3/3** | 0 | 3/3 | 3/3 |
| Free shipping (one config line) | 2 | **0/2** (fixed directly) | — | — | — |
| Refund float bug (inside one function) | 2 | **0/2** (fixed directly) | — | — | — |
| *Guide and skill off* (E), the two features | 2 | 2/2 | 0 | 2/2 | 2/2 |

- **The skip rate on multi-file features is 0/11.** The tool's description alone was enough in E. But without the skill, neither proposal had a flow element, so the skill is what makes the flow steps.
- **One side effect of the threshold.** In 3 of the 4 single-place fixes, Claude said it **left out a test because "that would change a second file"**. The new wording ("any change touching more than one file") makes the agent narrow the change to stay under it. The rule needs two more sentences:
  - a regression test that comes with a single-place fix doesn't count as a second file;
  - never drop work to avoid a skeleton.

### 4. Proposal quality

**Decisions are real.**

- 14 first proposals carried **30 decisions**, 1 to 3 each. **29 are real choices the user can disagree with**:
  - a product rule: is a code valid on its expiry date, and does a second code replace or fail;
  - data the agent can't know: SPRING10's expiry;
  - a model gap the agent found: `placed_on` is a date, so "24 hours" can't be measured;
  - a design fork: one anchor per flow element against an anchor per step, in the PLAN schema itself;
  - a scope call: should the stored Decision carry the answer now.
- **1 is borderline:** "should refunds take the fee into account now", which the request half-answered.
- **None is filler.** No "is this OK?" and no question the code already answers.
- **One recurring low-stakes decision:** whether the free-shipping threshold compares before or after the code. It came up in 8 of 9 discount proposals, though free shipping is off.
- **Gating Approve on answering every decision is sound.** The skill's "real choices only, zero is fine" holds.

**Flow steps are decisions on the fixture, half details on real code.**

| Proposals | Steps | Decisions | Details |
|---|---|---|---|
| Shop, skill on (9 proposals) | 72 | 69 (96 %) | 3 |
| This repository (3 proposals) | 29 | 15 (52 %) | 14 |

- **On the shop:** the 3 details were "`now` defaults to the current time" (twice) and "the refund window check is unchanged".
- **On this repository:** the details were:
  - registration and wiring ("add a bullet to the module list", "`pub mod skeletons;` goes here");
  - docs edits;
  - test lists;
  - "as today" lines.
- The real decisions in the same proposals were good ones: each run gets its own fixture copy, since otherwise reveals leak between runs; a failing run never aborts the loop; and a 0 for `--repeat` is an error.
- **The skill needs two more rules:**
  - wiring, registration, docs and tests are shape, in the `modify` stub, or are left out;
  - a step that says "unchanged" or "as today" doesn't belong.

**Cost per proposal:**

| | Shop (skill on) | Real repository |
|---|---|---|
| The proposal (the tool's arguments) | 4.5–8.7 k chars, **≈ 1.1–2.2 k output tokens** | 3.8 k / 5.8 k / 19.2 k chars, **≈ 1–4.8 k tokens** |
| Stub lines | 69–138 | 0 / 85 / 467 |
| Context at the proposal | ≈ 35.5 k (31 k with guide and skill off) | 56 k / 70 k / 113 k |
| Turn up to the proposal | ≈ 50 s, $0.31 notional | 57–165 s, $0.50–1.29 notional |
| Single-place fix (no skeleton), for comparison | 20–34 s, $0.18–0.22 | — |

- **Other costs.** The guide rule and the skill add about 4 k tokens of context to a session that proposes, because the skill loads. A sent-back revision costs about the same as the first proposal (P1: 7.6 k, then 8.7 k chars).
- **What the money buys.** A proposal costs about as much as exploring the code. The output is small next to the context. The 467-line stub, a whole data-model file, is what a large skeleton looks like (Q5).

### 5. Seen tracking

**Recommendation: an element is seen when all of its changed lines have been on screen in the stub diff.**

- **What counts as on screen.**
  - For a shape element, every line of its stub's changed hunks must have been inside the viewport, while the review tab was focused, for at least about a second per screenful.
  - For a flow element, the same applies to its ghost lines.
  - Lines can be seen in any order and across visits. Unchanged context in a `modify` stub doesn't count.
- **Why not opening it in the outline.** That is a click, so it measures navigation, not reading: a user could click down the outline in ten seconds. It stays a way to get there, not a way to mark it.
- **What also marks lines seen.** Editing or commenting inside an element marks those lines seen.
- **How it looks.** The outline shows each element's seen mark, plus a "next unseen" action.
- **Where it is stored.** With the skeleton's revision, so a new revision resets only the elements that changed.

**A large skeleton.**

- **Show its size first:** elements, files, changed stub lines and steps.
- **Suggest splitting it** above about **300 changed stub lines or 8 files**. The largest proposal here (467 lines in one file) would get the suggestion. All 9 shop proposals and 2 of the 3 repository proposals would not.
- **A suggestion, never a block.** It is a banner with a "send back: split this" action that pre-fills the comment. Approve stays possible once everything has been seen. Seen tracking stays line-based at any size: a large skeleton costs scrolling, which is the point.

### 6. Showing stubs: a skeleton diff source, not unsaved buffers

| | A diff source over the proposal | Unsaved buffers (ADR 0010) |
|---|---|---|
| Nothing written before approval | ✓ The text lives only in the skeleton record | ✗ A save, "save all" or a later autosave writes the proposal to disk |
| New files | ✓ Old side empty | ✗ A buffer is opened for an existing path |
| The user's own unsaved edits in that file | ✓ Untouched: the old side is the file as it is | ✗ Mixed into the same `unsaved` op with the proposal |
| Send back or abandon | ✓ Nothing to undo | ✗ Every buffer must be reverted, and the journal keeps them across restarts |
| Editing before approval | ✓ The new side is editable, and the edits are stored as the revision's draft | ✓ Natural |
| The contract after approval | ✓ The approved text is already the record | ✗ Has to be read back from the buffers |

**Recommendation: a `SkeletonDiffSource` (ADR 0021).**

- **The sides.** Its old side is each file as it is now in the worktree, empty for a new file. Its new side is the proposal's stub with the user's edits.
- **The user's edits** are held by the daemon as the revision's draft (`skeletons/edit`, #279) and are never written to a file.
- **Updates.** `watch` follows `skeletons/changes`.
- **On approval** the daemon writes the draft, all files or none (#275).

## Decision

**Go: the skeleton runs on Claude Code's plan mode over ACP, with one user approval.** The fallback in PLAN §11 (the agent writes the stubs in a normal mode, and Coqo restores the files on send-back) is not needed. In every mode the proposal carries the stubs, and Coqo writes them only on approval.

1. **`propose_skeleton` is read-only to the harness.**
   - Its MCP annotations are `readOnlyHint: true` and `openWorldHint: false`. It writes nothing itself; Coqo writes on the user's approval.
   - Its description and the MCP instructions say that it works in plan mode and **is** the plan approval there.
2. **The skill and the guide say so too.** In plan mode, call `propose_skeleton`. Don't write a plan file or call ExitPlanMode for it.
3. **The order of approval** (`skeletons/approve`, in this order):
   1. Validate and record the approval.
   2. If the session is in `plan` because of the skeleton, call `sessions/setMode` (ACP `session/set_mode`) to the mode the session had before. That is `acceptEdits` if it started in plan, and the user can pick another in the review.
   3. Write the approved stubs.
   4. Return the tool result.

   The turn continues in that mode. Sending back leaves the session in `plan`.
4. **Edits before approval are refused.** While a skeleton session in `plan` has no approved skeleton, Coqo answers Claude Code's file-edit permission requests (Edit, Write, NotebookEdit) itself, with `reject`. That is a plain deny, so the turn continues. A note in the chat says that edits wait for the skeleton. Shell commands keep the user's own rules.
5. **An ExitPlanMode before any skeleton** is shown as the normal plan card (ADR 0029), with a note that no skeleton was proposed. Coqo never answers it. `reject` would end the turn, and allowing it would skip the skeleton.
6. **Terminal mode** doesn't start skeleton sessions in plan mode. It follows the normal-mode path (Q2), and file changes while a proposal is open are flagged.
7. **The `auto` threshold stays at "more than one file".** It gains two sentences: a regression test that comes with a single-place fix doesn't count as a second file, and the agent never drops work to stay under the threshold. *Update (#281):* the first sentence covers the tests of any single-place change, not only a fix's regression test. In the first #281 run, "turn on free shipping at 50 EUR" (one config line) was proposed as a skeleton because its boundary tests went into a second file.
8. **Flow steps are for logic only.** Wiring, registration, docs and tests are shape or are left out. "Unchanged" steps are not steps.
9. **Seen** means every changed line of the element has been on screen in the stub diff, not opened in the outline. The review suggests a split above about 300 changed stub lines or 8 files.
10. **The stubs are shown through a `SkeletonDiffSource`** over the proposal and the user's draft edits, never through file buffers.

## Consequences

- **#274:**
  - the annotations and the plan-mode wording of the tool;
  - whether a flow element has one `anchor` or one per step. A real proposal (D) raised this against PLAN's own example, which puts steps at two points of one function. Every proposal here used one anchor per element, and a second insertion point as a second element; #274 decides;
  - the `stub` of a `modify` element is the whole new file.
- **#275:** the order in Decision 3, the mode it returns to, and a test that the turn continues after `set_mode` (the fake ACP agent records `session/set_mode` mid-turn).
- **#278:** seen tracking as in Decision 9, the size line and the split suggestion, and the `SkeletonDiffSource`.
- **#279:** edits go to the revision's draft in the daemon, not to buffers.
- **#280:** `always` starts ACP sessions in `plan` and refuses edits before approval (Decision 4). Terminal sessions stay in the user's mode.
- **#281:**
  - the skill and the guide take the plan-mode paragraph, the flow-steps rules and the threshold sentences;
  - the evals add a plan-mode scenario (fail if ExitPlanMode or a plan file comes before `propose_skeleton`) and the "skipped a test to dodge the threshold" check;
  - the drafts in the spike directory are the starting point.
- **#57:** pass `--plugin-dir`, so terminal sessions get the skill. The `PreToolUse` guard hook is an option there.
- **Re-check on every adapter bump:**
  - that `reject` on ExitPlanMode interrupts;
  - that `set_mode` applies mid-turn;
  - that a read-only MCP tool needs no prompt in plan mode.

  Those three facts carry this decision.
