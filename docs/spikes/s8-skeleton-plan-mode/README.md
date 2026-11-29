# Spike S8: the skeleton on Claude Code's plan mode

Throwaway prototype for issue #272. The findings and the decision are in [`docs/adr/0035-skeleton-plan-mode.md`](../../adr/0035-skeleton-plan-mode.md).

This directory is its own Cargo workspace, so the Coqo workspace and CI don't build it.

| Path | What it is |
|---|---|
| `src/main.rs` | The driver. It runs one real Claude Code turn over ACP (`coqo-acp-host` and `coqo-agents`, as coqod does) with the stub MCP server, the draft guide rule and the draft skill. It plays the reviewer for every `propose_skeleton` call by `--policy`, answers permission requests, and writes the transcript and a summary. |
| `stub_mcp.py` | A stand-in `coqo-editor` MCP server. `propose_skeleton` blocks until the driver answers it, and on approval writes the shape stubs into the workspace as Coqo would. The guide's other tools are no-ops. |
| `guide-rule.md` | The draft rule 3 that the driver adds to `crates/agent-claude/guide.md`. |
| `plugin/` | Coqo's plugin with the draft `coqo-skeleton` skill, passed per session (`_meta.claudeCode.options.plugins`, i.e. `--plugin-dir`). Nothing is installed into the user's Claude Code configuration. |
| `scenarios/` | The prompts: `plan-*` start in plan mode (as `skeleton.mode = always` would), `shop-*` run on `evals/fixtures/shop`, `coqo-*` on a copy of this repository. |
| `run.sh` | One run: copies a fixture into a fresh git repository, uses temporary Coqo directories, runs the driver, and prints `report.py`'s summary. |
| `report.py` | The proposal's elements, steps and decisions, the edits before and after it, the modes and the permission requests. |

Policies: `stop` (send back and tell the agent to end the turn: the auto-threshold and quality runs), `revise` (send back once with a comment, then approve), `approve-setmode` (call `session/set_mode` to `--edit-mode` while the tool call is pending, then approve), `approve-exitplan` (approve without changing the mode, and answer the ExitPlanMode request when it comes), `revise-edits` (#281: send back once with the user's edits, an answer and a comment, then stop at the revision).

**#281's runs** reuse this driver until coqod's own `propose_skeleton` can be approved and sent back (#275). `--shipped` uses the guide and the plugin as they ship (`crates/agent-claude/guide.md`, `integrations/claude-code/coqo-plugin`) instead of the drafts. `S8_DRIVER` points `run.sh` at a driver built elsewhere (a `CARGO_TARGET_DIR`). `checks.py <work dir> <propose|skip|skip-test|plan|revise>` prints #281's pass or fail and its failure conditions. The results are in [`docs/evals.md`](../../evals.md#skeleton-281).

```sh
export PATH=$HOME/.cargo/bin:$PATH
cargo build --release
S8_WORK=<scratch dir> S8_ADAPTER=<coqo data>/claude-acp/node_modules/.bin/claude-agent-acp \
  ./run.sh p2 ../../../evals/fixtures/shop scenarios/plan-shop-discount-codes.txt --mode plan --policy approve-setmode
```

Each run spends one prompt of your own Claude Code usage. The driver refuses shell commands that reach GitHub, change git history or build.
