#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Spike S8: a stand-in for coqod's `coqo-editor` MCP server.

It serves a blocking `propose_skeleton` tool plus no-op versions of the
guide's other tools, so Claude sees the same tool list it sees in Coqo.

`propose_skeleton` writes its arguments to `$S8_OUT/proposal-<n>.json` and
blocks (with MCP progress every 5 s) until the driver writes
`$S8_OUT/answer-<n>.json`. If that answer is an approval with
`write_stubs: true`, the stub writes the shape stubs into the workspace
itself before it returns, as Coqo would on approval (PLAN 7.11).

Stdio, newline-delimited JSON-RPC (MCP 2025-06-18). Standard library only.
"""

import json
import os
import sys
import time

OUT = os.environ["S8_OUT"]
CWD = os.environ.get("S8_CWD", os.getcwd())
LOG = open(os.path.join(OUT, "mcp.log"), "a", buffering=1)

SKELETON_DESC = (
    "Propose the skeleton of a change before you write it: where the pieces go (stub code "
    "for the public surface) and the decisions in the logic (ordered intent steps anchored "
    "in existing code), without the details. Blocks until the user approves it or sends it "
    "back. On approval Coqo writes the approved stubs (with the user's edits) and you fill "
    "them in; sent back, you get comments and edits and propose a revision. Call it before "
    "writing code whenever the change touches more than one file, adds files or public "
    "symbols, changes signatures, or adds logic with more than one decision point. Write "
    "nothing before it returns approved."
)

SKELETON_SCHEMA = {
    "type": "object",
    "required": ["title", "summary", "elements"],
    "properties": {
        "title": {"type": "string"},
        "summary": {"type": "string", "description": "Two or three sentences: the approach."},
        "criteria_refs": {"type": "array", "items": {"type": "string"}},
        "elements": {
            "type": "array",
            "items": {
                "type": "object",
                "required": ["id", "role", "kind"],
                "properties": {
                    "id": {"type": "string"},
                    "role": {"type": "string", "description": "One line: what this piece is for."},
                    "kind": {"enum": ["shape", "flow"]},
                    "shape": {
                        "type": "object",
                        "description": "kind=shape: a new or changed file's public surface.",
                        "required": ["path", "change", "stub"],
                        "properties": {
                            "path": {"type": "string"},
                            "change": {"enum": ["add", "modify", "remove", "move"]},
                            "moved_from": {"type": "string"},
                            "stub": {
                                "type": "string",
                                "description": "The whole file as it would be with the stubs: declarations, a one-line doc comment each, bodies unimplemented, empty tests named after the criteria. For modify: the full new file content.",
                            },
                        },
                    },
                    "flow": {
                        "type": "object",
                        "description": "kind=flow: logic added inside existing code.",
                        "required": ["anchor", "steps"],
                        "properties": {
                            "anchor": {
                                "type": "object",
                                "required": ["path", "after_line"],
                                "properties": {
                                    "path": {"type": "string"},
                                    "symbol": {"type": "string"},
                                    "after_line": {"type": "integer", "description": "1-based line the steps go after."},
                                },
                            },
                            "steps": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "required": ["id", "text"],
                                    "properties": {"id": {"type": "string"}, "text": {"type": "string"}},
                                },
                            },
                        },
                    },
                },
            },
        },
        "decisions": {
            "type": "array",
            "items": {
                "type": "object",
                "required": ["id", "question", "options", "element_refs"],
                "properties": {
                    "id": {"type": "string"},
                    "question": {"type": "string"},
                    "options": {"type": "array", "items": {"type": "string"}},
                    "element_refs": {"type": "array", "items": {"type": "string"}},
                },
            },
        },
    },
}

ANY = {"type": "object", "additionalProperties": True}
NOOP = {
    "set_status": "What you are doing now (no-op in the spike).",
    "set_acceptance_criteria": "What done means (no-op in the spike).",
    "annotate": "A non-blocking note on lines (no-op in the spike).",
    "editor_reveal": "Show the user code (no-op in the spike).",
    "editor_context": "The user's open files and selection (empty in the spike).",
    "publish_walkthrough": "Publish a walkthrough (no-op in the spike).",
    "ask_question": "Ask the user a question about specific code; waits for the answer.",
}

TOOLS = [
    {
        "name": "propose_skeleton",
        "description": SKELETON_DESC,
        "inputSchema": SKELETON_SCHEMA,
        "annotations": {"readOnlyHint": True, "openWorldHint": False},
    }
] + [{"name": n, "description": d, "inputSchema": ANY} for n, d in NOOP.items()]


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def log(*a):
    LOG.write(time.strftime("%H:%M:%S ") + " ".join(str(x) for x in a) + "\n")


def text_result(rid, text, error=False):
    send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": text}], "isError": error}})


def write_stubs(args):
    written = []
    for el in args.get("elements", []):
        shape = el.get("shape") if el.get("kind") == "shape" else None
        if not shape or shape.get("change") not in ("add", "modify"):
            continue
        path = os.path.normpath(os.path.join(CWD, shape["path"]))
        if not path.startswith(CWD):
            continue
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(shape["stub"])
        written.append(shape["path"])
    return written


def propose(rid, args, progress):
    n = len([f for f in os.listdir(OUT) if f.startswith("proposal-")]) + 1
    with open(os.path.join(OUT, f"proposal-{n}.json"), "w") as f:
        json.dump({"at": time.time(), "args": args}, f, indent=2)
    log("proposal", n)
    answer_path = os.path.join(OUT, f"answer-{n}.json")
    ticks = 0
    while not os.path.exists(answer_path):
        time.sleep(0.25)
        ticks += 1
        if progress is not None and ticks % 20 == 0:
            send({"jsonrpc": "2.0", "method": "notifications/progress",
                  "params": {"progressToken": progress, "progress": ticks / 4, "message": "Waiting for the user's review"}})
    time.sleep(0.1)
    with open(answer_path) as f:
        answer = json.load(f)
    log("answer", n, answer.get("state"))
    if answer.get("state") == "approved":
        written = write_stubs(args) if answer.get("write_stubs") else []
        text = answer["text"].replace("{written}", ", ".join(written) or "nothing")
    else:
        text = answer["text"]
    text_result(rid, text)


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        method, rid = msg.get("method"), msg.get("id")
        if method == "initialize":
            send({"jsonrpc": "2.0", "id": rid, "result": {
                "protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "coqo-editor", "version": "s8"},
                "instructions": "Coqo's editor tools. propose_skeleton: before a change that touches more than one file, propose its skeleton and wait for approval.",
            }})
        elif method == "tools/list":
            send({"jsonrpc": "2.0", "id": rid, "result": {"tools": TOOLS}})
        elif method == "tools/call":
            name = msg["params"]["name"]
            args = msg["params"].get("arguments") or {}
            progress = (msg["params"].get("_meta") or {}).get("progressToken")
            with open(os.path.join(OUT, "calls.jsonl"), "a") as f:
                f.write(json.dumps({"at": time.time(), "name": name, "args": args}) + "\n")
            log("call", name)
            if name == "propose_skeleton":
                propose(rid, args, progress)
            elif name == "ask_question":
                text_result(rid, "The user answered: go with what you recommend.")
            elif name == "editor_context":
                text_result(rid, json.dumps({"tabs": [], "selection": None}))
            else:
                text_result(rid, "ok")
        elif rid is not None and method:
            send({"jsonrpc": "2.0", "id": rid, "result": {}})


if __name__ == "__main__":
    main()
