# 66. Run configurations: the project's, saved in coqod or `.coqo/run.toml`; runs in coqod per worktree, a port each

- **Status:** Accepted
- **Date:** 2026-12-13
- **Issue:** #1314 (epic #1313; PLAN §7.1, "tasks/run configurations"); revised by #1328 (configurations are the project's, saved in coqod by default); agent tools added by #1320; detected suggestions by #1319

## Context

Coqo has terminals, but no way to say "this is how the service runs". Working in several worktrees at once (ADR 0028), the user starts the API of `main` in one terminal and the API of `feature/x` in another, remembers which `cd`, which `.env` and which port, and the second one fails because the first holds the port. IntelliJ solves the first half with run configurations; nothing solves the worktree half.

The maintainer approved this design on 2026-12-13:

- a run configuration has a name, a command, a working directory relative to the worktree root, env vars (inline and/or an `.env` file) and an optional pre-run step (a build, say);
- shared configurations are committed as `.coqo/run.toml`, so every worktree has them; personal ones are never committed;
- runs live in **coqod**, so they survive switching worktrees and closing the window, and they are **per worktree**: the same configuration can run in `main` and `feature/x` at once;
- a ▶ Run button with a dropdown in the top bar, next to the bolt (#1340; first on the worktree strip), runs in the worktree the window shows; palette commands; the output in a **Run** tab with stop, restart and clear; a running indicator on the worktree pill;
- a configuration may use `${PORT}`, and Coqo gives each worktree's run a free port;
- start and stop are manual for now. Detecting suggestions, agent control and debugging come later, and this ADR must leave room for a debug launch through DAP (PLAN §7.10).

Later the same day the maintainer refined it (#1328):

- **a configuration is defined once and shows up in every worktree** of the project; only the folder it runs from changes. Nobody creates a configuration per worktree;
- **the default store is coqod's database**, keyed by the project (the repository), never by worktree. Saving to `.coqo/run.toml` in the repository, to commit and share, is **opt-in**: a "Save to repo (.coqo/run.toml)" checkbox in the add and edit form, unticked by default. Configurations already in the file are listed too, and the user can move one from the database to the file and back;
- in the ▶ dropdown both kinds are one list, each marked by a small icon with a tooltip;
- the trust prompt is for the file's configurations only; the database's were written by the user;
- `cwd` is relative to the root of the worktree a run runs in, resolved at launch, and `${WORKTREE}` works in commands and env.

This ADR settles the stores and the file format, the protocol, the process model, ports, the worktree and daemon lifecycles, and whether repository commands need the user's trust.

## Decision

### A configuration is the project's: two stores

A configuration belongs to the **project**: the repository (its git common directory, ADR 0028), or a folder outside one. Every worktree of the repository lists the same configurations; what changes from worktree to worktree is only where a run runs. It is saved in one of two places:

- **In Coqo (the default).** The global database's `run_configs` table (global migration 32), keyed by `(project, name)`, the configuration as JSON (`RunConfigSpec`) and a position for the list's order. "Add configuration…" saves here unless the user ticks **Save to repo (.coqo/run.toml)**. These replace the personal `.coqo/run.local.toml` of the first version of this ADR (which was per worktree, with a fallback to the main checkout's), which is no longer read.
- **In the repository's `.coqo/run.toml`**, to commit and share it, when the user chooses so (or wrote the file). Each worktree's checkout carries its branch's file; **a checkout without the file (an old branch) lists the main checkout's**, so the configurations still appear there. A bare repository has no main checkout and lends nothing.

The list is the file's configurations in file order, then the ones saved in Coqo in their order. A configuration saved in Coqo with the name of one in the file replaces it, with a problem that says the file's is hidden (saving refuses a taken name, so this only comes from a pull). A configuration **moves** between the stores under its name (`run/move`, or the edit form's checkbox): it is written where it goes before it leaves where it was, so a failure never loses it.

Coqo writes the file with `toml_edit`, keeping the user's comments and other tables, and never rewrites a file it cannot parse. It writes the `.coqo/run.toml` of the worktree the window shows; one that did not exist starts as a copy of the main checkout's file the worktree was listing, so nothing it showed goes away. An edit Coqo makes keeps the file trusted when its content was trusted (or there was none), since the user just wrote it; anything else changing the file asks again.

### The file format

`.coqo/run.toml` (the workspace's first root's, else the main checkout's) is an array of `[[config]]` tables, the same fields the form has:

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
ready = 'worker \d+ up'                      # optional: the output says it is ready (a regex)
```

- `name` (required, 1 to 80 characters, unique in its file) is shown everywhere and is the configuration's id.
- `command` (required) and `before` are shell command lines, run by `/bin/sh -c`, so pipes, `&&`, quoting and `$VARS` work as in a terminal.
- `cwd` is relative to the root of the worktree a run runs in, resolved when the run starts (never stored as an absolute path), and must stay inside it (checked on the canonical path). Default: the root.
- `env_file` is a dotenv file relative to the worktree root: `KEY=VALUE` lines, `#` comments, an optional `export ` prefix, values optionally in single or double quotes (no interpolation). A missing file fails the start with its path, since the run would otherwise start half-configured.
- `env` is a table of strings. It wins over `env_file`, which wins over the daemon's environment.
- `${WORKTREE}` is the absolute root of the worktree the run runs in: replaced in `env` values, and set as `WORKTREE` in the environment so the shell expands it in `command` and `before`.
- `port` (bool) asks for a port without mentioning `${PORT}`.
- `ready` is a regular expression (Rust `regex` syntax) the output matches, one line at a time with colours and other escape sequences removed, once the service is ready. Only `run_wait_ready` uses it; without it, ready is the port accepting connections. An invalid one is a problem.
- An unknown key is a problem, so a typo is not silently ignored. A file with problems still offers its valid configurations; the problems are listed (file, and the TOML error or the configuration's name).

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

All routes take the daemon token only. Agents reach runs through the run tools below, which are daemon tools, so no route takes a session token.

| Method | Params | Result |
|---|---|---|
| `run/configs` | `{ workspace }` | `RunConfigs`: the project's configurations (name, source `file`/`coqo`, command, cwd, before, env names, env file, whether it gets a port, and `spec`, the configuration as written with env values, for the edit form), the problems, the file's path, and `trust` (the file's hash and its commands) while the file is not trusted |
| `run/save` | `{ workspace, previous?, config, toFile? }` | `RunConfigs`: add one, or replace `previous` (renaming it, and moving it when `toFile` names the other store). In Coqo, or with `toFile` in the worktree's `.coqo/run.toml` |
| `run/move` | `{ workspace, config, to }` | `RunConfigs`: move one between Coqo and the file, same name |
| `run/delete` | `{ workspace, config }` | `RunConfigs`: remove one saved in Coqo (the file's are removed in the file, or moved first) |
| `run/start` | `{ workspace, config }` | `RunInfo` of the new (or already running) run |
| `run/stop` | `{ workspace, config }` | `RunInfo` once the process has exited |
| `run/restart` | `{ workspace, config }` | `RunInfo` of the new run |
| `run/clear` | `{ workspace, config }` | `()` |
| `run/trust` | `{ workspace, hash }` | `()`: trust the `.coqo/run.toml` whose content has that hash |
| `run/detect` | `{ workspace }` | `RunDetected { suggestions }`: configurations the worktree's build files suggest, each a `spec` and the file it came from, without the ones the project has (#1319) |
| `run/list` | `{}` | `RunList { runs, seq }`: every run of every workspace |
| `run/changes` (topic) | `{}` | `RunEvent`: `changed` with a `RunInfo`, or `removed` with the workspace and configuration |

`RunInfo` is the workspace, the configuration's name, the run's terminal id, the port, the state (`running`, `exited` with its code, `stopped` by the user), when it started and ended, the command and directory it ran with, and `agent` (`{session, title?}`) when an agent started it. A client shows output by attaching to the terminal (`terminal/snapshot` + `terminal/output`), as a terminal tab does. `run/list` and `run/changes` follow the `seq` pattern of `sessions/list` and `sessions/changes`, starting after the daemon's start time like terminal ids, so a reattaching UI resumes or takes a new snapshot.

Errors: `RUN_UNKNOWN_CONFIG` (2901), `RUN_UNTRUSTED` (2902, its data the `trust` of `run/configs`), `RUN_INVALID_CONFIG` (2903: the file's problem with that configuration, a missing env file, a `cwd` outside the root, or a configuration `run/save` refuses: empty, invalid, or a taken name), `RUN_START_FAILED` (2904).

### Security: a trust prompt per repository

`.coqo/run.toml` comes from whoever wrote the repository. A clone of a stranger's repository could name a harmless-looking configuration `Web` whose command deletes the home folder; the user clicks Run expecting `npm run dev`. So, as VS Code's workspace trust and direnv's `allow` do:

- **The file's commands run only once the user has trusted that file's content.** `run/start` of a configuration from the file checks the SHA-256 of `.coqo/run.toml` against the hashes trusted for the project and refuses with `RUN_UNTRUSTED` otherwise. The UI then shows every command the file holds (name, `before`, `command`) with **Trust and run** and **Cancel**; **Trust and run** sends `run/trust` with the hash it showed and starts the run. The daemon re-reads the file at start, so a file changed between the prompt and the start asks again.
- **Trust is per project and per content.** Hashes are kept in `<data dir>/run/trust.json`, under the project's id (the git common directory, ADR 0028), or the root for a folder in no repository. Every worktree with the same file content is trusted at once; a pull or a branch that changes the file asks again, which is the point: the commands changed. Several hashes are kept per project, so switching between branches with different files does not ask every time.
- **Configurations saved in Coqo need no trust:** the user wrote them in Coqo's form; they are not in the repository, and only something already running as the user could write the database.
- The prompt is a confirmation, not a sandbox: a trusted command runs as the user, as it would in a terminal. Nothing ever runs without a click (v1 has no automatic start), and no command runs when the dropdown opens or a file is read.

### Worktree removal and daemon restarts

- **A removed workspace** (`workspace/remove`, or `git/removeWorktree`, which forgets the worktree's workspaces) stops its runs, closes their terminals and forgets them and their ports. Closing a workspace (`workspace/close`, which the UI does not do on a switch) leaves them running.
- **coqod restarts** end every run, as they end every terminal; `daemon/shutdown` lists running runs first and needs `force`. Runs are not restarted by the next daemon in v1: a Run tab restored from the layout says "Not running" with **Run**. Starting services again after a daemon restart without asking would run commands nobody clicked; a later version may offer "run again what was running".
- **A UI restart or reconnect** changes nothing: the runs keep going, and the UI re-reads `run/list` and reattaches each Run tab to its terminal.

### UI

Described in [docs/design/run.md](../design/run.md): the **Run** button and its dropdown at the end of the worktree strip (after the divider), the **Run** tab (kind `run`, one per configuration and worktree, a header row with state, name, port and **Stop**/**Run**, **Restart**, **Clear** over the terminal view), the `play` glyph on worktree pills with the runs in their tooltips, the add and edit form in the dropdown (with **Save to repo (.coqo/run.toml)**, unticked by default), and the palette commands **Run…**, **Rerun**, **Stop run**, **Add run configuration…** and **Edit .coqo/run.toml**. The UI keeps every run in one `RunActivity` (like `AgentActivity`), following `run/list` and `run/changes`.

### Agent tools (v3, #1320)

Managed runs are Coqo's own (one per worktree, a port each, the same run the user sees), so agents get editor tools for them (ADR 0014's rule: only what the harness lacks). They are **daemon MCP tools** (`crates/coqod/src/run/tools.rs`, `McpToolService::add_builtin`), offered to every agent session, children included:

| Tool | What |
|---|---|
| `run_list` | The project's configurations as `run/configs` lists them (command, directory, store, `ready`, whether the file is trusted), each with its run in the worktree: state, port and URL, who started it |
| `run_start` | `{config, restart?}`: start it (a running one is left as it is unless `restart`); answers the port and URL |
| `run_stop` | `{config}`: stop it, as the Run tab's **Stop** |
| `run_logs` | `{config, tail?, since?}`: the output as plain text, the last `tail` lines (200; at most 2000), or the lines from `since` on; answers `next` for the following call |
| `run_wait_ready` | `{config, timeout_seconds?}` (60; at most 600): returns once the output matches `ready`, or, without one, once the port accepts connections on `127.0.0.1`; an error with the last 40 lines when the run ends first or the time runs out |

- **Where.** Every tool acts on the caller's own worktree. An optional `worktree` (a folder or workspace id, as `list_projects` reports them) reaches another one only within the orchestrator's scope (ADR 0057): a worktree of the caller's project, any project for a Home chat, and never anything but its own for a child.
- **Trust.** `run_start` of a file's configuration while the file is not trusted (in its content) is refused before anything starts, and the service refuses it again in `run/start`. The agent is told the user has to run it once from the Run button; no trust card appears for an agent's call, and there is no tool to trust.
- **Whose run.** The agent's run is the same run as the user's: the Run tab, the dropdown and the pill show it, and the Run tab's command tooltip says which agent started it. The user can stop or restart it as any run; a later start by the user clears the attribution.
- **Output.** The terminal keeps the screen; for agents each run also keeps its output as lines (`run/output.rs`, through a tap on the PTY reader): escape sequences removed, a carriage return without a newline starting the line again, the newest 10 000 lines, numbered from the run's start so `since` holds after old lines go. **Clear** empties it too; the numbering goes on.
- **Permissions.** `run_list`, `run_logs` and `run_wait_ready` only read what the Run tab shows, and Coqo allows them without asking (`rules::ALWAYS_ALLOWED`); `run_start` and `run_stop` go through the agent's permission request like other MCP tools.

### Detected suggestions (v2, #1319)

Coqo suggests configurations from the worktree's build files, in a **Detected** section of the ▶ dropdown. `run/detect` (`crates/coqod/src/run/detect.rs`) reads the worktree root and the folders up to two levels under it (hidden folders, `node_modules`, `target`, `build`, `dist` and other output skipped; at most 400 folders):

| Found | Suggestion |
|---|---|
| `package.json` with a `dev`, `start` or `serve` script | `npm run <script>` (`pnpm`, `yarn` or `bun` when its lock file is there) in that folder, with a port (`PORT`, which most dev servers read) |
| `Cargo.toml` of a package with `src/main.rs` or `[[bin]]` | `cargo run` in that folder; in a cargo workspace `cargo run -p <package>` from the root; `--bin <name>` when it has several |
| `pom.xml` with `spring-boot-maven-plugin` | `mvn spring-boot:run` (or the module's or root's `mvnw`) in that folder, `SERVER_PORT = "${PORT}"` |
| `build.gradle(.kts)` with `org.springframework.boot` | `gradle bootRun` (or `gradlew`) in that folder, `SERVER_PORT = "${PORT}"` |
| `compose.yaml` or `docker-compose.yml` at the root | `docker compose up` |
| a root Makefile target named `run`, `dev`, `serve`, `server`, `start`, `up` or `watch` | `make <target>` |
| a root `Procfile` entry | its command, with a port when it says `$PORT` |

- **Read only.** Detection reads files; it runs no tool (no `npm`, `cargo metadata` or `gradle`) and writes nothing. A suggestion the project has already (the same command in the same directory) is left out, and names are made unique (`web dev 2`).
- **Accepting saves it.** A suggestion is never saved or run by itself. Its **plus** saves it in Coqo as it is (`run/save`); a click on the row opens the add form filled in, where the user can change it or tick **Save to repo** (written with `toml_edit`, the file's comments kept). It then runs like any configuration. There is no "run once without saving": a run is keyed by a saved configuration's name.

### Phases

1. **v1, manual (#1315 to #1318):** everything above.
2. **v2, detection (#1319, built):** see *Detected suggestions* above.
3. **v3, agent tools (#1320, built):** see *Agent tools* above.
4. **v4, debugging (#1321):** see below.

### Room for debugging (v4)

A debug launch is a run with a `mode`. `run/start` will take an optional `mode` (`run`, the default, or `debug`); v1 does not add the field, and adding an optional one later is compatible. A configuration will get an optional `[config.debug]` table naming the adapter (`jvm`, `node`, …, or detected from the project) and its settings. In debug mode the service starts the same command with the adapter's switch in the environment (JDWP through `JAVA_TOOL_OPTIONS`, `--inspect` through `NODE_OPTIONS`) on a second port Coqo assigns as it does `PORT`, then attaches the DAP client (PLAN §7.10, `crates/dap-client`; the JVM adapter chosen by spike S2) to it. The run stays a run: one Run tab with the debug controls added, one stop that ends the process and the debug session, the same per-worktree key, so a debug run of `feature/x` and a plain run of `main` coexist. The trace's `trace_launch` can start from a run configuration the same way.

## Consequences

- Services run where the agents work, one per worktree, without port clashes, and keep running across window switches and UI restarts.
- A run is a terminal, so the run service adds little process code: spawning, output, scrollback, busy guards and shutdown are the terminals'. The terminal gains a stop with a chosen signal and grace period, and a clear.
- Configurations are defined once per project: every worktree lists them, saved in Coqo unless the user chooses the repository's file. The file asks for trust once per content; changing it outside Coqo asks again. Configurations saved in Coqo never ask.
- Runs do not survive a daemon restart in v1, and a hard-coded port still collides across worktrees.
- New: `crates/coqod/src/run/`, `coqo_protocol::methods::run`, error codes 2901 to 2904, `<data dir>/run/trust.json`, the global database's `run_configs` (migration 32), the UI's `RunActivity`, Run tab, strip button with its form, and pill glyph.
