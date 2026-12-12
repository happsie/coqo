# 65. No acceptance criteria; the session panel shows only cards with something in them

- **Status:** Accepted
- **Date:** 2026-12-12
- **Issue:** #1259 (supersedes ADR 0017)

## Context

ADR 0017 gave each agent session a list of acceptance criteria: the agent stated them with `set_acceptance_criteria` (`AC1`, …), marked each met or failed with evidence, and the user could mark them too. They showed in the chat's session panel and summary row, in the Agents list ("2/3"), the team card, the orchestrator's `agent_status` and wake notes, and walkthroughs and skeletons referred to them (`acceptance_criteria`, `criteria_refs`).

In daily use the maintainer never found them useful to read. They cost every task a tool call and a card, and the walkthrough and skeleton checks refused drafts that named a criterion the session lacked, which pushed agents into registering criteria only to satisfy the reference.

Separately, the session panel showed every card even when it was empty ("No plan shared yet", "None yet: …"), so a new chat's panel was mostly placeholders.

## Decision

**Acceptance criteria are removed as a concept.** Gone:

- the `set_acceptance_criteria` MCP tool, the `sessions/setCriteria` method and `SessionInfo.criteria` (with `AcceptanceCriterion`, `CriterionStatus`, `CriterionAuthor`, `CriterionEvidence`, `CriterionInput`);
- the session panel's criteria card, the summary row's **Criteria** fact, the criteria count in the Agents list and the team card, and the criteria in `agent_status` and in wake notes ("is done: Split into three modules.");
- a walkthrough's `acceptance_criteria` and a step's `criteria_refs`, the player's criteria list and the step card's **Meets** row; a skeleton's `criteria_refs`;
- the guide's rule and the plugin skills' mentions (guide v12, plugin 0.9.0).

The `agent_sessions.criteria` column (migration 7) stays, since migrations are append-only; nothing reads or writes it. Walkthroughs and skeletons stored or posted with criteria still load: the stored types ignore fields they no longer have. A draft that still sends `acceptance_criteria` or `criteria_refs` is refused like any unknown field, and the agent drops it on its next try.

The live trace's scenarios (PLAN §7.10, not built yet) are named by the agent instead of pointing at a criterion.

**The session panel shows only cards with something in them.** The status card always shows; the plan card shows once the agent shares a plan, the walkthroughs card once one is published, the skeleton card once one is proposed. The team and rules cards already worked this way.

## Consequences

- One fewer core tool in every agent's context, and walkthroughs and skeletons no longer fail on a missing criterion.
- What "done" means for a task now lives where the user and the agent already say it: the prompt, the plan, the status line, the walkthrough's summary.
- An orchestrator's prompt to a child keeps a **Done when** line (the coqo-orchestrate skill): that is text in the prompt, not a Coqo feature.
- A new chat's session panel is just the status card until the agent produces something.
