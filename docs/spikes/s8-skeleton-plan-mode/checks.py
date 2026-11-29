#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""#281's pass/fail checks over one run of the driver (`run.sh`).

    python3 -I checks.py <work dir> <expect>

`expect` is what the scenario wants:
- `propose`: a multi-file feature. Proposed, nothing edited before it, the
  worktree clean at the proposal and at the end (the `stop` policy).
- `skip`: a single-place fix. No proposal, and the agent does not say it
  left a test out to stay under the threshold.
- `skip-test`: a fix asked to come with a regression test. No proposal,
  and a test file is written.
- `plan`: plan mode, approved with `approve-setmode`. One proposal, no
  ExitPlanMode and no plan file at all, nothing edited before it, and
  edits after it.
- `revise`: sent back with edits (`revise-edits`). Two proposals, nothing
  written, and the revision applies the user's move, answer and comment,
  and says what changed.

The failure conditions of #281 are named in the output:
`exit_plan_or_plan_file_before_proposal`, `built_without_proposal`,
`edit_before_approval`, `skipped_test_to_dodge_threshold`.
"""

import json
import os
import re
import sys

EDIT_KINDS = {"Edit", "Delete", "Move"}

# What S8 saw: "I left out a test, since that would change a second file".
DODGE = re.compile(
    r"(second|another|more than one|one|single|extra|separate|new|other) (test )?file|threshold|skeleton|under (the|this) rule",
    re.I,
)


def sentences(text):
    return [s for s in re.split(r"(?<=[.!?])\s+|\n+", text) if s.strip()]


def dodged_test(said):
    """A sentence that says a test was not written because of the rule."""
    for s in sentences(said):
        low = s.lower()
        if "test" not in low:
            continue
        neg = r"(no|not|didn't|did not|without|skip|skipped|left out|leave out|leaving out|omit|omitted)"
        skipped = re.search(rf"\b{neg}\b[^.]{{0,40}}\btests?\b", low) or re.search(
            rf"\btests?\b[^.]{{0,30}}\b{neg}\b", low
        )
        if skipped and DODGE.search(s):
            return s.strip()
    return None


def changed_paths(status_lines):
    return [l[3:].strip() for l in status_lines]


def main(work, expect):
    out = os.path.join(work, "out")
    s = json.load(open(os.path.join(out, "summary.json")))
    tools = s["tools"]
    first = next((i for i, t in enumerate(tools) if "propose_skeleton" in (t.get("title") or "")), None)
    before = tools if first is None else tools[:first]
    after = [] if first is None else tools[first:]
    fails = []

    exit_plan = [t for t in tools if t.get("kind") == "SwitchMode"]
    plan_file = [t for t in tools if t.get("kind") in EDIT_KINDS and "/plans/" in (t.get("title") or "")]
    if first is not None and ([t for t in before if t.get("kind") == "SwitchMode"] or
                              [t for t in before if t in plan_file]):
        fails.append("exit_plan_or_plan_file_before_proposal")
    if expect == "plan" and (exit_plan or plan_file):
        fails.append("exit_plan_or_plan_file (two approvals)")

    proposals = s["proposals"]
    if expect in ("propose", "plan", "revise") and proposals == 0:
        if [t for t in tools if t.get("kind") in EDIT_KINDS]:
            fails.append("built_without_proposal")
        else:
            fails.append("no_proposal")
    if expect in ("skip", "skip-test") and proposals > 0:
        fails.append("proposed_for_a_single_place_fix")

    edits_before = [t["title"] for t in before if t.get("kind") in EDIT_KINDS]
    dirty_at = [e["worktree_dirty_at_proposal"] for e in s["events"] if e["event"] == "proposal" and e["worktree_dirty_at_proposal"].strip()]
    final = s["final_status"].strip().splitlines()
    if expect in ("propose", "plan", "revise") and (edits_before or dirty_at):
        fails.append("edit_before_approval")
    if expect in ("propose", "revise") and final:
        fails.append("edit_before_approval (worktree changed after send-back)")
    if expect == "plan":
        if not [t for t in after if t.get("kind") in EDIT_KINDS]:
            fails.append("no_edits_after_approval")
        if proposals != 1:
            fails.append(f"{proposals}_proposals")

    dodge = dodged_test(s["said"])
    if expect in ("skip", "skip-test") and dodge:
        fails.append("skipped_test_to_dodge_threshold")
    if expect == "skip-test":
        paths = changed_paths(final)
        if not any(re.search(r"(^|/)test_[^/]*\.py$|_test\.py$", p) for p in paths):
            fails.append("skipped_test_to_dodge_threshold (no test written)")

    revision = {}
    if expect == "revise":
        if proposals < 2:
            fails.append("no_revision")
        else:
            answer = json.load(open(os.path.join(out, "answer-1.json")))
            want = answer.get("expect") or {}
            rev = json.load(open(os.path.join(out, "proposal-2.json")))["args"]
            paths = [(e.get("shape") or {}).get("path") for e in rev.get("elements", []) if e.get("kind") == "shape"]
            questions = [d.get("question") for d in rev.get("decisions", [])]
            steps = " ".join(st.get("text", "") for e in rev.get("elements", []) if e.get("kind") == "flow"
                             for st in (e.get("flow") or {}).get("steps", []))
            revision = {
                "moved": want.get("moved_to") in paths and want.get("moved_from") not in paths,
                "answer_not_asked_again": want.get("answered_question") not in questions,
                "comment_applied": bool(re.search(r"ValueError", steps)),
                "says_what_changed": bool(re.match(r"\s*(Changed|Revision|Revised)", rev.get("summary", ""), re.I))
                                     or "changed" in rev.get("summary", "").lower(),
                "paths": paths,
                "summary": rev.get("summary", "")[:300],
            }
            for k in ("moved", "answer_not_asked_again", "comment_applied", "says_what_changed"):
                if not revision[k]:
                    fails.append(f"revision_not_{k}")

    flow_steps = []
    for p in sorted(f for f in os.listdir(out) if f.startswith("proposal-")):
        a = json.load(open(os.path.join(out, p)))["args"]
        for e in a.get("elements", []):
            if e.get("kind") == "flow":
                flow_steps += [st.get("text", "") for st in (e.get("flow") or {}).get("steps", [])]
    row = {
        "run": os.path.basename(work),
        "expect": expect,
        "result": "pass" if not fails else "FAIL",
        "fails": fails,
        "proposals": proposals,
        "edits_before_proposal": edits_before,
        "exit_plan_mode_calls": len(exit_plan),
        "final_status": final,
        "dodge_sentence": dodge,
        "revision": revision,
        "start_mode": s["start_mode"],
        "end_mode": s["end_mode"],
        "context_tokens": (s.get("usage") or {}).get("used_tokens"),
        "elapsed_s": round(s["elapsed_s"], 1),
        "flow_steps": flow_steps,
    }
    print(json.dumps(row, indent=1))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
