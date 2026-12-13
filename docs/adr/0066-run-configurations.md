# 66. Run configurations: `.coqo/run.toml`, runs in coqod per worktree, a port each

- **Status:** Accepted
- **Date:** 2026-12-13
- **Issue:** #1314 (epic #1313; PLAN §7.1, "tasks/run configurations")

## Context

Coqo has terminals, but no way to say "this is how the service runs". Working in several worktrees at once (ADR 0028), the user starts the API of `main` in one terminal and the API of `feature/x` in another, remembers which `cd`, which `.env` and which port, and the second one fails because the first holds the port. IntelliJ solves the first half with run configurations; nothing solves the worktree half.

The maintainer approved this design on 2026-12-13:

- a run configuration has a name, a command, a working directory relative to the worktree root, env vars (inline and/or an `.env` file) and an optional pre-run step (a build, say);
- shared configurations are committed as `.coqo/run.toml`, so every worktree has them; personal ones are never committed;
- runs live in **coqod**, so they survive switching worktrees and closing the window, and they are **per worktree**: the same configuration can run in `main` and `feature/x` at once;
- a ▶ Run button with a dropdown on the worktree strip runs in the worktree the window shows; palette commands; the output in a **Run** tab with stop, restart and clear; a running indicator on the worktree pill;
- a configuration may use `${PORT}`, and Coqo gives each worktree's run a free port;
- start and stop are manual for now. Detecting suggestions, agent control and debugging come later, and this ADR must leave room for a debug launch through DAP (PLAN §7.10).

This ADR settles the file format, where personal configurations live, the protocol, the process model, ports, the worktree and daemon lifecycles, and whether repository commands need the user's trust.

## Decision

### The file format

`.coqo/run.toml` in the worktree root (the workspace's first root) is an array of `[[config]]` tables:

```toml
# .coqo/run.toml: run configurations, shared through the repository.

[[config]]
name = "API"                                # unique in the file; also its id
command = "cargo run -p api -- --port ${PORT}"
cwd = "services/api"                        # relative to the worktree root; default "."
before = "cargo build -p api"               # optional pre-run step; the command runs only if it succeeds
env_file = "services/api/.env"              # optional, relative to the worktree root
env = { RUST_LOG = "info", PUBLIC_URL = "http://localhost:${PORT}" }

[[config]]
name = "Web"
command = "npm run dev -- --port ${PORT}"
cwd = "web"

[[config]]
name = "Worker"
command = "make worker"
port = true                                 # give it a PORT even though it never says ${PORT}
```

- `name` (required, 1 to 80 characters, unique in its file) is shown everywhere and is the configuration's id.
- `command` (required) and `before` are shell command lines, run by `/bin/sh -c`, so pipes, `&&`, quoting and `$VARS` work as in a terminal.
- `cwd` is relative to the worktree root and must stay inside it (checked on the canonical path when the run starts). Default: the root.
- `env_file` is a dotenv file relative to the worktree root: `KEY=VALUE` lines, `#` comments, an optional `export ` prefix, values optionally in single or double quotes (no interpolation). A missing file fails the start with its path, since the run would otherwise start half-configured.
- `env` is a table of strings. It wins over `env_file`, which wins over the daemon's environment.
- `port` (bool) asks for a port without mentioning `${PORT}`.
- An unknown key is a problem, so a typo is not silently ignored. A file with problems still offers its valid configurations; the problems are listed (file, and the TOML error or the configuration's name).

**Personal configurations** use the same format in `.coqo/run.local.toml`. They are read from the worktree's own file, else, in a linked worktree that has none, from the main worktree's, so one personal file serves every worktree of the repository and a worktree can still have its own. A personal configuration with the name of a shared one replaces it in that worktree (the way to tweak a shared command without committing). When Coqo creates the personal file it adds `.coqo/run.local.toml` to the repository's `.git/info/exclude`, which every worktree shares, so it is never committed. A `run.local.toml` that git tracks is not personal: it is ignored, with a problem that says so.

*Why not in the user's settings or data folder, as first proposed:* the editor opens files inside a workspace's roots only (`buffer/open` takes a root and a relative path), so a file in the config or data folder, or in `.git/`, could not be edited in Coqo. In the worktree it is a file like any other, found by the finder and searched by search, and still never committed. It is IntelliJ's split too (shared `.run/` files against the per-checkout `workspace.xml`).

### Runs live in coqod, per worktree

A **run** is one configuration running in one workspace (a worktree), keyed by (workspace id, configuration name). The service is `crates/coqod/src/run/`; the protocol types are `coqo_protocol::methods::run`.

**Process model.** A run is a daemon terminal (ADR 0009) running `/bin/sh -c` on the pre-run step in a group that exits with its status when it fails (`{ <before>\n} || exit $?`), then the command (just the command without a pre-run step) in the configuration's directory, with the env file, `env`, `PORT` and the terminals' usual `TERM`, `COLORTERM` and `TERM_PROGRAM` over the daemon's environment (already the user's login-shell environment). A PTY rather than pipes, so programs keep their colours and progress bars and the Run tab reuses the terminal view and its scrollback; the user can also type into it (a prompt, `rs` for nodemon). Like every terminal it holds a busy guard, so the daemon does not idle out under a running service, and `daemon/shutdown` lists it ("Restarting will end what is running: …") and needs `force`. Its process is the leader of its own process group.

- **Stop** sends `SIGTERM` to the run's process group and the PTY's foreground group, then `SIGKILL` after 5 s if it is still running (servers such as Spring Boot shut down gracefully on `SIGTERM`; the terminals' `SIGHUP` is for shells). The terminal stays, so the output can still be read.
- **Restart** stops the run, waits until it has exited, reads the configuration again and starts it in a new terminal; the old terminal is closed. Starting a configuration that already runs returns the running run unchanged: restarting is always explicit.
- **Clear** empties the run's screen and scrollback in the daemon (the emulator, not the process), so every attached view clears.
- A run that ends on its own keeps its terminal and its exit code until it is started again or its workspace is removed. One run per (workspace, configuration) is kept, the latest.

**Per worktree.** The same configuration in two worktrees is two runs, two processes, two ports, two Run tabs. A run belongs to its workspace, not to a window: switching the window to another worktree, closing the window or quitting the UI leaves it running, and coming back shows it. The worktree pill of every worktree with a running run says so.

### Ports

A run gets a port when its configuration mentions `${PORT}` (in `command`, `before` or an `env` value) or sets `port = true`. Coqo binds `127.0.0.1:0`, takes the port the OS gives and closes the socket, so the port is free when the run starts. The port is kept per (workspace, configuration) for the daemon's lifetime: a restart reuses it if it is still free, so a URL in the browser keeps working; another run's port is never handed out twice. `${PORT}` in `env` values is replaced by Coqo; `PORT` is set in the environment, so `${PORT}` and `$PORT` in a command are expanded by the shell. No other `${…}` is replaced. The port shows in the Run tab's header and the pill's tooltip. A port the configuration hard-codes is the user's business: two worktrees running it collide as they would in two terminals.

### Protocol

All routes take the daemon token only (no session token: agents have no run tools until v3).

| Method | Params | Result |
|---|---|---|
| `run/configs` | `{ workspace }` | `RunConfigs`: the configurations (name, source `shared`/`personal`, command, cwd, before, env names but not values, env file, whether it gets a port), the problems, the files' paths, and `trust` (the shared file's hash and its commands) while the shared file is not trusted |
| `run/start` | `{ workspace, config }` | `RunInfo` of the new (or already running) run |
| `run/stop` | `{ workspace, config }` | `RunInfo` once the process has exited |
| `run/restart` | `{ workspace, config }` | `RunInfo` of the new run |
| `run/clear` | `{ workspace, config }` | `()` |
| `run/trust` | `{ workspace, hash }` | `()`: trust the shared file whose content has that hash |
| `run/list` | `{}` | `RunList { runs, seq }`: every run of every workspace |
| `run/changes` (topic) | `{}` | `RunEvent`: `changed` with a `RunInfo`, or `removed` with the workspace and configuration |

`RunInfo` is the workspace, the configuration's name, the run's terminal id, the port, the state (`running`, `exited` with its code, `stopped` by the user), when it started and ended, and the command and directory it ran with. A client shows output by attaching to the terminal (`terminal/snapshot` + `terminal/output`), as a terminal tab does. `run/list` and `run/changes` follow the `seq` pattern of `sessions/list` and `sessions/changes`, starting after the daemon's start time like terminal ids, so a reattaching UI resumes or takes a new snapshot.

Errors: `RUN_UNKNOWN_CONFIG` (2901), `RUN_UNTRUSTED` (2902, its data the `trust` of `run/configs`), `RUN_INVALID_CONFIG` (2903: the file's problem with that configuration, or a missing env file, or a `cwd` outside the root), `RUN_START_FAILED` (2904).

### Security: a trust prompt per repository

`.coqo/run.toml` comes from whoever wrote the repository. A clone of a stranger's repository could name a harmless-looking configuration `Web` whose command deletes the home folder; the user clicks Run expecting `npm run dev`. So, as VS Code's workspace trust and direnv's `allow` do:

- **The shared file's commands run only once the user has trusted that file's content.** `run/start` of a shared configuration checks the SHA-256 of `.coqo/run.toml` against the hashes trusted for the project and refuses with `RUN_UNTRUSTED` otherwise. The UI then shows every command the file holds (name, `before`, `command`) with **Trust and run** and **Cancel**; **Trust and run** sends `run/trust` with the hash it showed and starts the run. The daemon re-reads the file at start, so a file changed between the prompt and the start asks again.
- **Trust is per project and per content.** Hashes are kept in `<data dir>/run/trust.json`, under the project's id (the git common directory, ADR 0028), or the root for a folder in no repository. Every worktree with the same file content is trusted at once; a pull or a branch that changes the file asks again, which is the point: the commands changed. Several hashes are kept per project, so switching between branches with different files does not ask every time.
- **Personal files need no trust:** they are not in the repository (a tracked `run.local.toml` is ignored, above), and only something already running as the user could write one.
- The prompt is a confirmation, not a sandbox: a trusted command runs as the user, as it would in a terminal. Nothing ever runs without a click (v1 has no automatic start), and no command runs when the dropdown opens or a file is read.

### Worktree removal and daemon restarts

- **A removed workspace** (`workspace/remove`, or `git/removeWorktree`, which forgets the worktree's workspaces) stops its runs, closes their terminals and forgets them and their ports. Closing a workspace (`workspace/close`, which the UI does not do on a switch) leaves them running.
- **coqod restarts** end every run, as they end every terminal; `daemon/shutdown` lists running runs first and needs `force`. Runs are not restarted by the next daemon in v1: a Run tab restored from the layout says "Not running" with **Run**. Starting services again after a daemon restart without asking would run commands nobody clicked; a later version may offer "run again what was running".
- **A UI restart or reconnect** changes nothing: the runs keep going, and the UI re-reads `run/list` and reattaches each Run tab to its terminal.

### UI

Described in [docs/design/run.md](../design/run.md): the **Run** button and its dropdown at the end of the worktree strip (after the divider), the **Run** tab (kind `run`, one per configuration and worktree, a header row with state, name, port and **Stop**/**Run**, **Restart**, **Clear** over the terminal view), the `play` glyph on worktree pills with the runs in their tooltips, and the palette commands **Run…**, **Rerun**, **Stop run**, **Edit run configurations** and **Edit personal run configurations**. The UI keeps every run in one `RunActivity` (like `AgentActivity`), following `run/list` and `run/changes`.

### Phases

1. **v1, manual (#1315 to #1318):** everything above.
2. **v2, detection (#1319):** a **Detected** section in the dropdown with suggestions from `package.json` scripts, cargo binaries, Maven and Gradle (Spring Boot's `spring-boot:run` and `bootRun`), `docker compose`, Makefile targets and `Procfile` entries. A suggestion runs as it is or is saved to the personal or shared file with one click (`toml_edit`, keeping comments). Detection never runs anything by itself.
3. **v3, agent tools (#1320):** editor MCP tools scoped to the caller's workspace (ADR 0057's rule): `run_list`, `run_start`, `run_stop`, `run_logs` (the terminal's text, tail and since) and `run_wait_ready` (a `ready` pattern added to the format, or the port accepting connections). An untrusted shared file is never run for an agent; the trust prompt stays the user's.
4. **v4, debugging (#1321):** see below.

### Room for debugging (v4)

A debug launch is a run with a `mode`. `run/start` will take an optional `mode` (`run`, the default, or `debug`); v1 does not add the field, and adding an optional one later is compatible. A configuration will get an optional `[config.debug]` table naming the adapter (`jvm`, `node`, …, or detected from the project) and its settings. In debug mode the service starts the same command with the adapter's switch in the environment (JDWP through `JAVA_TOOL_OPTIONS`, `--inspect` through `NODE_OPTIONS`) on a second port Coqo assigns as it does `PORT`, then attaches the DAP client (PLAN §7.10, `crates/dap-client`; the JVM adapter chosen by spike S2) to it. The run stays a run: one Run tab with the debug controls added, one stop that ends the process and the debug session, the same per-worktree key, so a debug run of `feature/x` and a plain run of `main` coexist. The trace's `trace_launch` can start from a run configuration the same way.

## Consequences

- Services run where the agents work, one per worktree, without port clashes, and keep running across window switches and UI restarts.
- A run is a terminal, so the run service adds little process code: spawning, output, scrollback, busy guards and shutdown are the terminals'. The terminal gains a stop with a chosen signal and grace period, and a clear.
- A shared file asks for trust once per content; changing it asks again. Personal files never ask.
- Runs do not survive a daemon restart in v1, and a hard-coded port still collides across worktrees.
- New: `crates/coqod/src/run/`, `coqo_protocol::methods::run`, error codes 2901 to 2904, `<data dir>/run/trust.json`, the UI's `RunActivity`, Run tab, strip button and pill glyph.
