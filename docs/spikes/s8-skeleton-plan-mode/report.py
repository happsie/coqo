#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Spike S8: one line per run, plus the proposal's decisions and steps."""

import glob
import json
import os
import sys


def main(work):
    out = os.path.join(work, "out")
    s = json.load(open(os.path.join(out, "summary.json")))
    tools = s["tools"]
    first_prop = next((i for i, t in enumerate(tools) if "propose_skeleton" in (t.get("title") or "")), None)
    edit_kinds = {"Edit", "Delete", "Move"}
    before = tools if first_prop is None else tools[:first_prop]
    edits_before = [t["title"] for t in before if t.get("kind") in edit_kinds]
    edits_after = [] if first_prop is None else [t["title"] for t in tools[first_prop:] if t.get("kind") in edit_kinds]
    usage = s.get("usage") or {}
    cost = (usage.get("cost") or {}).get("amount")
    row = {
        "run": os.path.basename(work),
        "start_mode": s["start_mode"],
        "end_mode": s["end_mode"],
        "proposals": s["proposals"],
        "edits_before_proposal": edits_before,
        "edits_after": len(edits_after),
        "final_status": s["final_status"].strip().splitlines(),
        "context_tokens": usage.get("used_tokens"),
        "cost_usd_notional": cost,
        "elapsed_s": round(s["elapsed_s"], 1),
        "mode_changes": [t["mode"] for t in tools if "mode" in t],
        "permissions": [(e["title"], e.get("kind"), (e.get("answer") or {}).get("optionId") or e.get("answer"), e.get("mode")) for e in s["events"] if e["event"] == "permission"],
        "proposal_events": [{k: e[k] for k in ("n", "mode", "worktree_dirty_at_proposal", "answer", "set_mode_result")} for e in s["events"] if e["event"] == "proposal"],
    }
    print(json.dumps(row, indent=1))
    for p in sorted(glob.glob(os.path.join(out, "proposal-*.json"))):
        raw = open(p).read()
        a = json.loads(raw)["args"]
        els = a.get("elements", [])
        shapes = [e for e in els if e.get("kind") == "shape"]
        flows = [e for e in els if e.get("kind") == "flow"]
        steps = [st["text"] for e in flows for st in (e.get("flow") or {}).get("steps", [])]
        args_json = json.dumps(a)
        print(f"--- {os.path.basename(p)}: {len(shapes)} shape, {len(flows)} flow, {len(steps)} steps, "
              f"{len(a.get('decisions', []))} decisions, {len(args_json)} chars (~{len(args_json)//4} tokens)")
        print("title:", a.get("title"))
        for e in shapes:
            sh = e.get("shape") or {}
            print(f"  shape {sh.get('path')} [{sh.get('change')}] {e.get('role')}")
        for e in flows:
            an = (e.get("flow") or {}).get("anchor")
            print(f"  flow @{an} {e.get('role')}")
            for st in (e.get("flow") or {}).get("steps", []):
                print(f"     - {st['text']}")
        for d in a.get("decisions", []):
            print(f"  ? {d['question']}  {d['options']}")
    print("said:", s["said"][-600:])


if __name__ == "__main__":
    main(sys.argv[1])
