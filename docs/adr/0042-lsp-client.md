# 42. The LSP client: one manager in the daemon, servers routed per file, provider-neutral `lsp/*` routes

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #47 (LSP client framework), the base for #48 (bolt), #451 (navigation), #452 (managed installs), #453 (Rust), #49/#81/#82/#448/#449 (languages) and #83 / spike #8 (mixed Java and Kotlin). PLAN §7.1, §7.1.1.

## Context

Language intelligence is opt-in per language (PLAN §7.1.1) and lives in the daemon, so servers stay indexed when the UI restarts. The maintainer's priorities: "Mixed Java and Kotlin project needs to work. And what I am really looking for in the LSP is code navigation. That's the killer." That gives these requirements:

1. Navigation must be complete and fast. That covers definition, declaration, type definition, implementation, references, document and workspace symbols, and both hierarchies (type: supertypes and subtypes; call: incoming and outgoing).
2. Several servers can serve one workspace, routed per file. Two servers can even serve the same file (a language server and a linter).
3. Results can point outside the workspace: into a jar or decompiled class (`jdt://`, `jar:`, `jrt:`), into the cargo registry or `rust-src`, or into another server's files. They must carry enough for #83 to stitch Java and Kotlin together later.
4. Coqo buffers are daemon-authoritative and use UTF-8 byte offsets (ADR 0006, 0010). Servers speak UTF-16 (sometimes UTF-8) `line`/`character`, and LSP breaks lines at `\n`, `\r\n` *and* a lone `\r`.
5. A crashed server must come back with the user's unsaved text, not the disk's.
6. Installing servers is #452's job, but the registry must already be shaped for it.

## Decision

### Crates and layers

- **`coqo-lsp-client`** (`crates/lsp-client`) has no daemon dependencies beyond `coqo-kernel`'s supervisor and `coqo-protocol`'s types:
  - `rpc`: JSON-RPC over stdio, with `$/cancelRequest` sent when a request future is dropped.
  - `server`: one initialised connection, its capabilities, and the server→client requests.
  - `text`: rope mirrors and position conversion.
  - `convert`: LSP to provider-neutral types.
  - `registry`: server definitions and command resolution.
  - `manager`: `LspManager`, which owns every instance of every workspace.
  - `mock`: a scripted stdio server for tests.
- **`coqod::lsp`** joins the manager to the daemon:
  - the buffers' lifecycle and changes feed the mirrors;
  - `fs/changes` becomes `workspace/didChangeWatchedFiles`;
  - edits go through the buffers' write path;
  - `lsp.<server>.command` comes from settings.
- It is a daemon module, not the `lsp` mod PLAN §7.1.1 had planned: the mod boundary is deferred for now. The manager's API is the seam a mod would wrap.
- The manager talks to the daemon through one trait, `LspHost { command_override, apply_edits }`. Tests use `DiskHost`.

### Instances, routing and multiple servers

- **An instance is keyed by (workspace, server, project root).**
  - The project root is the outermost folder (or, per definition, the nearest) with one of the server's root markers (`pom.xml`, `Cargo.toml`, `go.mod`, …) within the workspace root, so a multi-module Maven build gets one JDT LS; without a marker, the workspace root.
  - Each instance is told about every workspace root as a workspace folder (`workspace/workspaceFolders`). When a root is added or removed, a running instance whose server advertises `workspace.workspaceFolders.changeNotifications` gets `workspace/didChangeWorkspaceFolders`; others are told nothing until they restart (#867).
- **Requests go to every enabled server whose document filter matches the file.**
  - List answers (locations, symbols, hovers, completions, code actions, inlay hints, diagnostics) are merged and de-duplicated.
  - Single answers (signature help, prepare rename, semantic tokens) come from the first server in registry order.
  - A failing server does not fail the route: its error goes into the result's `problems`.
  - So `.java` goes to JDT LS and `.kt` to kotlin-lsp in one Maven project, and a linter can sit beside a language server on the same file.
- **Workspace symbols ask every running server of the workspace.**
- **Requests never start servers.** With nothing running for a file, a route fails with `LSP_NOT_RUNNING`, whose data lists the servers that could serve it. The bolt (#48) decides; `lsp/start` and `lsp/stop` switch a server on or off per workspace.
- **Stale requests are superseded.**
  - A request of the same kind from the same caller (connection) cancels the older one. Kinds are completion, hover, signature help, the goto family, references, highlights, code actions and workspace symbols; inlay hints and semantic tokens are per caller and file.
  - The superseded route fails with `LSP_CANCELLED`, and the server gets `$/cancelRequest`.

### Text sync and positions

- **Mirrors.** Each open buffer of a file some server handles is mirrored in a rope at the buffer's revision.
  - A buffer change (sorted byte edits against the revision before) becomes one `didChange`.
  - For incremental servers its edits are sent last to first, so each range is valid against the server's text at that point. This is computed once per position encoding in use.
  - Full-sync servers get the whole text.
  - A mirror that misses a change (a lag, an edit that does not apply) is reset from the buffer's head with a full-text change.
- **A request may carry the buffer revision** its position refers to. It waits briefly (`sync_wait`, 250 ms) for the mirror to reach it, and results carry the revision they were computed against.
- **Positions** on the routes are `Pos{line, col}`: Coqo lines (`\n`) and UTF-8 byte columns.
  - The client offers `utf-8` then `utf-16`, and converts with the mirror's text (or the file's, or the virtual document's).
  - Server positions count LSP lines (`\n`, `\r\n`, lone `\r`).
  - A change that splits a `\r\n` is widened to cover the pair, so no position Coqo sends falls inside a line break.
- **Watched files.** Servers register `didChangeWatchedFiles` watchers dynamically, and the workspace watcher's changes matching their globs are forwarded.

### Results and non-file URIs

Every location is a `Location { target, uri, range, selection?, origin?, server }`. `uri` is the server's own; `target` says what it is:

- `Workspace { root, path }`: a file under a workspace root.
- `External { path }`: a file on disk outside the workspace, such as the cargo registry, `rust-src`, a JDK `src.zip` that was unpacked, or `node_modules` elsewhere. **Read-only:** edits to it are refused.
- `Virtual { scheme, name, binary_name, archive, fetchable }`: `jdt://contents/<jar>/<pkg>/<Class>.class`, `jar:file:…!/a/b/C.class` and `jrt:/module/…`.
  - `binary_name` (`com.acme.Foo`) and `archive` (the jar) are parsed from the URI. That is the key #83 can stitch on: a Kotlin result in a class that JDT LS has as source, or the reverse.
  - `fetchable` means the defining server can return its text. `lsp/virtualDocument` asks it with the definition's `content_request` (`java/classFileContents`), or LSP 3.18 `workspace/textDocumentContent`, and caches it.
  - Reading jars directly (`jar:` from kotlin-lsp) is a follow-up; it needs a zip reader.

Hierarchy items, completions and code actions are returned with opaque **handles**. The manager keeps the raw server item per handle, so expanding a hierarchy, resolving a completion or applying an action goes back to the same server instance. A handle from a restarted instance, or of the wrong kind, is `LSP_STALE_HANDLE`.

### Edits

- Rename, code actions (including the edits a server sends with `workspace/applyEdit` while its command runs) and formatting are applied through `LspHost::apply_edits`. In the daemon that is `BufferService::replace_in_file_as`:
  - an open buffer gets one change with origin `replace` (`format` for formatting), refused with `STALE_EDIT` if the buffer moved past the revision the server computed against;
  - a file that is not open is rewritten atomically, keeping its encoding and line endings.
- Edits to `External` or `Virtual` targets are refused. A file is inside the workspace only as a client's path is (`fs/read`): no `..` after the root (a URI's `%2F..` decodes to one) and a real path, symlinks followed, inside a root (#843).
- Results list every file's edits, and what was applied or failed, so the UI can preview before applying (`apply: false`).

### Client capabilities

Full capabilities are offered:

- position encodings; work-done progress;
- `workspace/configuration`, answered from the definition's settings;
- `applyEdit` and `documentChanges`; dynamic watched files; workspace folders;
- snippets with resolve, signature help with label offsets, link support for the goto family;
- hierarchical document symbols, code-action literals and resolve, prepare rename;
- push and pull diagnostics, both hierarchies, semantic tokens, inlay hints, and refresh requests.

`$/progress` and `window/showMessage` become events.

### Lifecycle, crashes and budgets

- Instances run under the kernel supervisor in their own process group, with restart `Always`: backoff from 250 ms, doubling up to 30 s, at most 5 restarts, reset after 60 s of running.
- On a crash:
  - the instance goes `Restarting`, with the exit status in its message;
  - its pushed diagnostics are cleared;
  - after `initialize` the new process is sent every mirrored document of its root, **with the live buffer text, unsaved edits included**;
  - requests in flight fail with a problem; requests arriving meanwhile wait up to `start_timeout` for it.
- When the supervisor gives up, the state is `Failed`, and the instance stays listed with its message and notice until `lsp/start` replaces it and tries again (#625). Before, it was removed, and its bolt row read "sleeping" with nothing said: a vtsls with no Node.js on `PATH` (its `#!/usr/bin/env node` exits 127) gave no clue. Servers that run on Node.js read that line on stderr as a notice that says to install Node.js (`lang::web::node_notice`).
- `lsp/stop` sends `shutdown` and then `exit`, and the process is stopped if it hangs (`shutdown_timeout`, 3 s).
- **Idle:** an instance with no open buffer in its project root for 30 minutes is shut down. Its server stays enabled, and opening a file of that root starts it again.
- **Workspace closed or removed:** its servers stop and the manager forgets it; the ⚡ bolt decides what runs again when it next opens (#853). A root added or removed reaches the manager at once, so files in a new root get their servers, and the instances of projects under a removed root stop then, not at the idle sweep (#867). A `lsp/start` that was still deciding when the workspace closed (the bolt applying a settings change, or an install finishing) enables and starts nothing, even if the workspace has opened again by then: each opening is a new session, and an instance only starts for a server enabled in the current one (#867).
- State is `Missing`, `Starting`, `Indexing` (while the project loads: work-done progress is open, or the server's ready signal has not arrived), `Ready`, `Restarting`, `Failed` or `Stopped`, with pid, tree RSS (`tree_usage`), restarts and progress, on `lsp/servers` and the `lsp/events` topic.
- **Latency budget:** the client must add under 5 ms to a definition round trip. Measured over the mock (Linux, debug build):

  | Path | p50 |
  |---|---|
  | Through the manager | 0.18–0.25 ms |
  | Through the protocol routes (client → daemon → manager → server) | 0.45–0.48 ms |

  The tests assert it.
- Requests time out after 30 s per server.

### Registry, command resolution and the install seam (#452)

- A `ServerDef` has:
  - id and name;
  - command candidates, args and env;
  - document filters (language id plus globs);
  - root markers and root mode;
  - initialization options and settings;
  - virtual schemes and their content request;
  - version args;
  - an optional probe command;
  - an optional **`install` recipe** and the **runtime** it needs;
  - **launchers** that are not the server (added with #453; see below);
  - an optional **root finder**, **options** and **configure** function (added with #453; see "Language integrations" below).
- Recipes are one of:
  - `Npm { package, version, bin }`;
  - `Archive { url_template, version, format: gz | tar.gz | zip | plain, assets: [{ platform, asset, sha256 }], entry }`;
  - `GoInstall { module, version, bin }`.
- Runtimes are `Runtime { name: node | java | go, min_major }`.
- **The command resolves**, in order, from:
  1. the user's `lsp.<id>.command` setting. It is user-only, because a repository's settings must not choose a program to run.
  2. the project's own copy (#487): the definition's `project_bins` (`node_modules/.bin/vtsls` and the other npm servers' bins, `vendor/bin/phpactor`, `node_modules/.bin/intelephense`) in the server's project root and the folders above it, up to the workspace root, nearest first. A project that pins its server gets that version, the way Prettier and php-cs-fixer are already the project's (see "Formatter" below). It is the same trust: the program comes from the repository, and runs only once the user turns its language on. A copy that appears later (`npm install`) is picked up on the next start;
  3. `PATH`, skipping a hit that is one of the definition's launchers (followed through symlinks). rustup's `~/.cargo/bin/rust-analyzer` is a link to `rustup` and fails with "unknown binary" when the component isn't installed, so it is not taken for rust-analyzer;
  4. the definition's probe (`rustup which rust-analyzer`);
  5. the managed folder `<data>/language-servers/<id>/<version>/<entry>`, or the newest version present.
- Which one won is reported as `CommandInfo { path, source: user | project | path | known | managed, version, tried }`, with the version from `version_args`. Settings and the bolt show it; `langservers/list` takes the window's workspace, so Settings → Language servers says "In the project" for a project's copy.
- A server whose command is found nowhere is in state `Missing`, and `lsp/start` fails with `LSP_SERVER_MISSING`, whose data includes what was tried and the install recipe. **#452 adds installing into that layout, and fills in the `sha256` values; nothing else changes.**
- **Built in:** vtsls, Eclipse JDT LS, kotlin-lsp, phpactor, intelephense, gopls and rust-analyzer.
  - rust-analyzer: see "Language integrations" below.

### Language integrations (#453, then #49, #81, #82, #448, #449)

Each language's servers are built in a module of `coqo_lsp_client::lang` (`lang::rust`), which `Registry::builtin` calls in priority order. A module owns what is specific to its language; the manager stays generic.

- **Install recipe**, version pinned with each asset's SHA-256, for #452. The user's own copy is preferred: `PATH`, then the probe, then the managed copy.
- **Project roots** the way the build tool finds them. Root markers are enough for most servers. A `root_finder` (`fn(file, top) -> Option<root>`) covers the rest, and is tried first.
- **Options** (`ServerOption`, key `lsp.<id>.<key>`): typed (boolean, string, enum, string list), with a default and a description. The workbench's settings mod registers them in the "Language servers" section. Options that pick a path or a program are user-only; the others may also be set in a repository's `.coqo/settings.toml`.
- **Configure** (`fn(&ServerDef, &ConfigContext) -> Configured`). From the instance's project root, Coqo's data folder (`ManagerConfig::data_dir`) and the options as set (`LspHost::server_options`, read for the workspace before each start), it computes the instance's `initializationOptions` and settings. The settings answer `workspace/configuration` and are sent with `didChangeConfiguration`. A changed option applies when the server next starts. Without a configure function, the definition's static options and settings are used.
- **Formatter** (`ExternalFormatter`, #49): a formatter the project brings, such as Prettier.
  - `lsp/format` (whole document) runs it instead of the server's formatting, when all of these hold: the file's server is running (the bolt is on), the file matches the formatter's patterns, its switch option isn't `false`, and the project has the program. The program is the nearest `local_bin` (`node_modules/.bin/prettier`) at or above the file, within the workspace root.
  - It runs in the folder that holds that `node_modules`, with the text on stdin; `{path}` in its arguments is the file's path. The result is one edit covering only the changed middle, and the result's `server` is the formatter's name.
  - If it fails, the route fails with its first stderr line. Without a program, or for range formatting, the server formats.
- **Organize imports on save** (#487): with `editor.organize_imports_on_save` (off by default; a repository may set it), the file tab asks `lsp/codeActions` for `only: ["source.organizeImports"]` over the whole file and applies the first such action with `lsp/applyCodeAction`, before format on save. A server without one is skipped, and a failure never blocks the save.
- **Indentation** (#498): with `fileIndent`, `lsp/format` sends the file's own indentation as `tabSize` and `insertSpaces`: its `.editorconfig` (nearest files first, up to `root = true`), else what its text uses (tabs, or the most common step of its space indents); the request's `tabSize` and `insertSpaces` fill in what neither says. Format on save sets it, with the `editor.tab_size` and `editor.insert_spaces` settings as the fallback.
- **Tests:**
  - unit tests of the root rule and the configuration in the module;
  - a real-server test against a fixture under `fixtures/` (`crates/lsp-client/tests/<language>.rs`, sharing `tests/common`). It skips when the server isn't installed, and finds it like Coqo does or at `COQO_TEST_<SERVER>`.

**Rust (rust-analyzer, #453):**

- **Command:** `lsp.rust-analyzer.command`, then `PATH` (rustup's proxy skipped), then `rustup which rust-analyzer`, then the managed copy of the official GitHub release (per-platform `.gz`, pinned to a weekly tag, SHA-256 from the release).
- **Roots follow Cargo.** The file's package is the nearest `Cargo.toml` above it. Its workspace is the nearest manifest at or above that with a `[workspace]` table, else the package itself. A nearer `rust-project.json` is a root of its own. The nearest workspace is used, not the outermost `Cargo.toml`, so a Cargo workspace nested in a repository (a fixture) gets its own instance, as Cargo sees it.
- **Options:**
  - `check_command`: `check` or `clippy`. Only these two values are accepted; no override command is passed through.
  - `features` and `all_features`.
  - `target_dir` (user-only).
- **Target dir.** By default it is `<data>/rust-analyzer-target/<project>-<hash of root>`. rust-analyzer's build scripts, proc macros and flycheck then never take the `target/` lock the user's `cargo build` holds, and never invalidate its artifacts. `shared` uses the project's own target dir, and any other value is a path. Without a data folder (tools, tests) it uses rust-analyzer's own `target/rust-analyzer`.
- **Diagnostics.** rust-analyzer's native diagnostics and flycheck's (`cargo check`/`clippy` on save, pushed) are both LSP diagnostics. `lsp/diagnostics` now merges a server's pushed set with its pulled one, rather than taking only the pulled one, so flycheck's count too (#50 counts them).
- **Navigation** into std (`rust-src`) and the cargo registry gives `External` targets. Std needs the `rust-src` component or `RUST_SRC_PATH`. When the project's toolchain lacks it and rustup manages that toolchain, Coqo runs `rustup component add rust-src` in the project before rust-analyzer starts (#623), bounded to three minutes. A toolchain rustup doesn't manage (a distro's Rust) gets a notice naming its sysroot and the package to install.
- **Saying why a project doesn't load** (#623). When the project fails to load, `experimental/serverStatus` says only "Failed to load workspaces.", and the reason is in rust-analyzer's log (`FetchWorkspaceError: …`, logged at its default level). The notice comes from that log line, whichever of the two arrives first: cargo's error for a broken `Cargo.toml`, or "install Rust with rustup" when there is no cargo or rustc.
- **Inlay hints** are not asked for until the editor has inline virtual text (#133).

**TypeScript and JavaScript (vtsls, `lang::web`, #49):**

- **Command:** `lsp.vtsls.command`, then the project's `node_modules/.bin/vtsls`, then `vtsls` on `PATH`, then the managed npm install of `@vtsls/language-server` (pinned, Node.js 18 or later).
- **Roots:** the outermost `tsconfig.json`, `jsconfig.json` or `package.json`. One tsserver per repository serves all of its `tsconfig` projects.
- **The project's TypeScript.** The nearest `node_modules/typescript/lib` with a `tsserver.js`, at or above the root, becomes `typescript.tsdk`, so diagnostics match the project's `tsc`. A TypeScript without `tsserver.js` (a native-only build) is skipped. `lsp.vtsls.workspace_typescript = false` uses vtsls's bundled TypeScript instead.
- **Formatting** uses the project's Prettier (`lsp.vtsls.prettier`, on by default), else TypeScript's formatter.
- **Memory (#825).** tsserver's heap limit (`maxTsServerMemory`) is half of the computer's memory, between 4 and 16 GB. `lsp.vtsls.max_memory` (`8G`, `6144m`) overrides it. A fixed 4 GB was too little for VS Code's own `src`: tsserver ran out of memory while it loaded the project, vtsls restarted it every 25 s, and navigation never had a loaded project. When vtsls logs `TSServer exited` with a crash (an error-level `window/logMessage`, which now reaches the definition's notice hook), the bolt's row says that tsserver crashed and where to raise its memory.
- **Navigation** into `node_modules` `.d.ts` files gives `Workspace` targets when they're inside the workspace root, and `External` ones otherwise.
- **Companions of TypeScript** (`companion_of: ["typescript"]`; ADR 0044). They run while the bolt is on for TypeScript, and have no switch of their own:
  - **ESLint** (`vscode-eslint-language-server`) uses the project's own `eslint` and config (flat or legacy). Its settings are VS Code's, with `workspaceFolder` set per root. Its custom requests (`eslint/confirmESLintExecution` and the like) get fixed answers through `ServerDef::replies`.
  - **HTML, CSS (with SCSS and Less) and JSON** come from `vscode-langservers-extracted`. The JSON server handles only `file:` schemas, so it never downloads one. `tsconfig*.json` files are `jsonc`.
  - **Emmet** (`emmet-language-server`) gives abbreviation completions in HTML, CSS and JSX/TSX.
  - The HTML, CSS and JSON servers also format with the project's Prettier when it has one.
  - Each companion starts as soon as its own install is done, after vtsls's (#625): ESLint no longer waits a minute for the others' installs.
- **Workspace symbols** are named as declared: vtsls, like VS Code, adds `()` to a function's or a method's name (`App()`), and the converter drops it, so a server's symbol has the name the outline and the symbol index give it, and the palette's search (`symbols/search`) matches it to the index's entry for the same place (#625).
- **Checked end to end** with `checklist_vtsls` in `crates/coqod/tests/real_servers/web.rs` (#625, [testing.md](../testing.md)).

**Per-instance launch** (#465, `ServerDef::launch`, `fn(&ServerDef, program, &ConfigContext) -> Result<Launch, String>`): how one instance runs, from the program found and its project root: `Launch { program, args, env }`. It runs before the process starts (blocking, on a worker), so it may create folders and look at the install. An error says why the server cannot run; the instance is `Failed` with that message. Without one, the program runs with the definition's static arguments.

**Java (Eclipse JDT LS, `lang::java`, #81):**

- **Command:** `lsp.jdtls.command`, then `jdtls` on `PATH`, then the managed copy. When the program belongs to a JDT LS install (`plugins/org.eclipse.equinox.launcher_*.jar` above it, through symlinks: Homebrew's `jdtls` is one), Coqo runs `java -jar` on the launcher itself, so neither Python nor the launcher script is needed. Another program gets the script's flags (`--java-executable`, `--jvm-arg`).
- **Its runtime:** JDT LS 1.63 and later need Java 25 (older ones, 21), which can differ from the project's JDK. Coqo uses `lsp.jdtls.java_home`, then `JAVA_HOME`, then the newest JDK installed (`/usr/lib/jvm`, `/Library/Java/JavaVirtualMachines`, SDKMAN!, asdf, mise, `~/.jdks`, Homebrew), then `java` on `PATH`. Without one new enough, the instance fails, saying which Java it needs and what it found.
- **The project's JDKs:** every JDK found, and the ones in `lsp.jdtls.jdks`, go to `java.configuration.runtimes` (`JavaSE-21`, one per major version), `JAVA_HOME`'s the default. A project built with `--release 21` then compiles against a JDK 21, even though JDT LS runs on 25. A JRE without `ct.sym` cannot.
- **Per-project state:** `-data <data>/lsp-cache/jdtls/<project>-<hash>/workspace` (the Maven import and the index), and a writable `-configuration` next to it, with the install's `config_<os>` as the read-only shared area. Both are kept when the server stops, so turning Java off and on reuses the import. Without a data folder (tools), they go under the system's temp folder.
- **No scrub:** Coqo always passes JDT core preferences with `cleanOutputFolder=ignore` (and `recreateModifiedClassFileInOutputFolder=ignore`) through `java.settings.url`, the file `<data>/lsp-cache/jdtls/coqo-jdt.prefs`. JDT LS then leaves the Kotlin compiler's classes in `target/classes` (ADR 0041).
- **Settings,** sent in `initializationOptions.settings` too (the Maven import starts before `didChangeConfiguration`): Maven and Gradle import on, `updateBuildConfiguration: automatic`, autobuild, formatting, and references into decompiled sources. For speed on large projects (#621): no reference or implementation code lenses (Coqo shows none), and no sources-jar downloads during the import. Options `max_heap` (`-Xmx`, 2G) and the user-only `java_home`, `jdks` and `gradle_wrappers` (the SHA-256 sums of Gradle wrappers to trust, `java.imports.gradle.wrapper.checksums`: JDT LS refuses to import with a wrapper it doesn't know).
- **What stops the import is a notice on the bolt's row** (#621), naming what to do: a runtime without `javac` (and the package that adds it), an error on a build file or a project, a Maven module JDT LS skipped (`language/eventNotification` *ProjectsImported* without it), an unknown Gradle wrapper (with its SHA-256), a Gradle build that needs a JDK.
- **Ready** on `language/status` `ServiceReady`. **Navigation** into libraries and the JDK gives `jdt://` targets with their binary names, read with `java/classFileContents`.

### Protocol

- **Methods** (`lsp/*`):
  - `servers`, `start`, `stop`;
  - `definition`, `declaration`, `typeDefinition`, `implementation`, `references`, `highlights`;
  - `documentSymbols`, `workspaceSymbols`;
  - `prepareTypeHierarchy`, `supertypes`, `subtypes`, `prepareCallHierarchy`, `incomingCalls`, `outgoingCalls`;
  - `virtualDocument`;
  - `hover`, `signatureHelp`, `completion`, `resolveCompletion`;
  - `prepareRename`, `rename`, `codeActions`, `applyCodeAction`;
  - `inlayHints`, `semanticTokens`, `format`, `diagnostics`.
- **Topic:** `lsp/events`, with server state, progress, messages and pushed diagnostics.
- Documents are addressed as (workspace, root, root-relative path) plus an optional revision.
- **Error codes:**

  | Code | Name |
  |---|---|
  | 2601 | `LSP_NOT_RUNNING` |
  | 2602 | `LSP_NO_SERVER` |
  | 2603 | `LSP_SERVER_ERROR` |
  | 2604 | `LSP_CANCELLED` |
  | 2605 | `LSP_STALE_HANDLE` |
  | 2606 | `LSP_SERVER_MISSING` |
  | 2607 | `LSP_UNSUPPORTED` |
  | 1206 | `STALE_EDIT` (buffers) |

- All `lsp/*` routes take the **daemon token only**: agents get no language-server tools (ADR 0014).

### What ADR 0041 (mixed Java and Kotlin) asks of this, and the seam #83 adds

[ADR 0041](0041-jvm-mixed-navigation.md) (spike S1) lists what #47 must give jvm-mixed. This PR delivers:

- several servers per root, routed by file;
- pass-through of `jdt://`, `jar:` and `jrt:` URIs, with read-only content through the server's content request;
- per-server `initializationOptions` and `workspace/configuration` answers from the definition;
- `didChangeWatchedFiles` from the workspace watcher;
- pull diagnostics with push fallback.

Two seams are left to **#83**, which needs them first. They are designed here so that #83 adds them without reshaping the manager:

- **Request middleware.** A `RequestHook` would be registered for a set of servers (`jdtls` plus `kotlin-lsp`), and wraps the manager's per-route fan-out.
  - Its `after(cx, route, request, results)` sees the request and the merged results.
  - Through `cx` it can send follow-up requests to another instance of the same root (`cx.request(server, method, params)`) and return the results it merged.
  - It runs before results leave the manager, so it works in Coqo coordinates: `Location` and `HierarchyItem`, with `Target::Virtual { binary_name, archive }` as the join key. It also sees the raw server items behind hierarchy handles.
  - It covers definition, references, implementation, both hierarchies (prepare and expand) and workspace symbols, as ADR 0041 requires. Mapping a class-file target to source is one such hook: a `Virtual` location whose `binary_name` the other server has as source is replaced by that `Workspace` location.
  - Hooks are a list on `LspManager`, called in order. With none registered, routes behave as now.
  - **As built (#83):** `coqo_lsp_client::hook::RequestHook`, a list in `ManagerConfig::hooks` (`hook::builtin()` by default: mixed Java and Kotlin, `lang::jvm`). Its `after(mgr, route, doc, at, result)` covers definition, declaration, type definition, implementation and references. Instead of a `cx.request` in server coordinates, a hook asks other servers through the manager in Coqo coordinates (`nav_raw`, `document_symbols`, `server_symbols`), which run no hooks, so a hook can't loop. Two lifecycle calls were added: `ready` (an instance's ready signal arrived) and `saved` (a mirrored document was saved), and `LspManager::notify_changed` sends `didChangeWatchedFiles` for files Coqo writes where the workspace watcher doesn't look (build output). Hierarchies and workspace symbols are not wrapped yet: workspace symbols are already merged across both servers, and the hierarchies are #83's follow-up.
- **Readiness signals** (added with #81). A `ServerDef` has an optional `ready: ReadySignal { method, pointer, value }` (`ServerDef::ready_when`):
  - kotlin-lsp: `intellij/workspaceImportState` with `/phase` equal to `"FINISHED"`;
  - JDT LS: `language/status` with `/type` equal to `"ServiceReady"`.
  - rust-analyzer: `experimental/serverStatus` with `/quiescent` equal to `true` (Coqo advertises `experimental.serverStatusNotification`, #522). Without it the instance went `Ready` the moment `initialize` returned, before `cargo metadata` had run.
  - An instance with one stays `Indexing` after `initialize` until that notification arrives, rather than going `Ready` when work-done progress ends. A restart waits for it again. Requests are answered meanwhile; the state only says the project is still loading.
  - **The signal decides, both ways** (#520). After it, work-done progress is background work: the instance stays `Ready` and the progress is still listed. IntelliJ-family servers (kotlin-lsp, the IntelliJ server) report thousands of short "Indexing" tasks a minute for as long as they run while answering requests normally; counting those as loading kept the bolt at "indexing 0%" forever. Servers without a signal are `Indexing` while their progress runs, as before.
  - Work in progress is listed oldest first, so the bolt shows the long-running import or index rather than the latest short task. The bolt service does not re-publish a `Ready` server's progress as a language change.
- **A notification after document syncs** (#1043). A `ServerDef` has an optional `after_sync: AfterSync { method, delay }` (`ServerDef::after_sync`): `method` with the document's URI is sent once `delay` has passed since the server's last `didOpen` or `didChange`. A burst of edits sends one.
  - JDT LS: `java/validateDocument` after 500 ms. It works around a lost wake-up in Eclipse's job pool, which JDT LS runs on (`org.eclipse.core.jobs`, `WorkerPool.startJob`, in JDT LS 1.63.0):
    - `didOpen` and `didChange` schedule JDT LS's "Validate documents" job with a delay of at most 400 ms, and `jobQueued()` wakes one sleeping worker for it.
    - A worker that has been idle for more than `BEST_BEFORE` (60 s) finds the job not due yet and expires, instead of sleeping until it is. No other worker was woken.
    - The job then starts only when another worker's own 60 s sleep ends, and every request waits for it (`waitForLifecycleJobs`): JDT LS answered nothing for a file for up to a minute after it was opened or edited. The JVM matrix hit it on two- and four-core machines: the first clicks in a Java file opened 20 s after another did nothing.
    - `java/validateDocument` is JDT LS's own notification (VS Code sends it when an editor gets the focus). It schedules the diagnostics job, which wakes another worker, and that one finds the validation due and runs it. Its only other effect is that the document's diagnostics are published again.
    - Its handler runs on the JVM's common pool, like every JDT LS request, and a request waiting for the validation keeps its thread until the job has run, even after it is cancelled. The pool's default size is one thread fewer than the machine has cores, so on two cores the first request after a `didOpen` held the only thread and the notification never ran. JDT LS is therefore started with `-Djava.util.concurrent.ForkJoinPool.common.parallelism` at 16, or the default where that is more.
    - Nothing JDT LS or the JVM can be started with changes the job pool itself (its sizes and the 60 s are constants), so the workaround is a message. Both go once this is fixed in a JDT LS that Coqo pins.
- **A project that failed to load is said, not hidden** (#522). The instance's notice (the bolt row's message) comes from the server's own words: rust-analyzer's `serverStatus` `health` `warning`/`error` with its message (cleared by `ok`); an IntelliJ-family `intellij/workspaceImportState` with phase `FAILED`, or a folder whose `status` is `FAILED` or `BLOCKED` (#82: kotlin-lsp 271 ends a failed Maven or Gradle import with phase `FINISHED` and the folder `FAILED`, and a folder with no build, or with both Gradle and Maven, as `BLOCKED`); and, for any server, the first `window/showMessage` of type Error that its definition does not read itself. A restart clears it; the new process says it again. Before, rust-analyzer's "Failed to load workspaces" reached only `lsp/events`, the row read "indexed", and every click found nothing. A ready row with a message reads "problem" in rose.
  - **kotlin-lsp says the cause, not only the summary** (#82). Its import log (`intellij/importLog`) names a cause with a clear fix before the import state's short "Gradle sync failed": a Gradle toolchain JDK the machine lacks ("The Gradle build needs JDK 17, which isn't installed…"), or Maven it can't run (no `mvnw` and no `mvn` on `PATH`). Its definition keeps the first notice (`ServerDef::keep_first_notice`), so the summary does not replace the cause; a new import (`started`) or one that works clears it. Its custom notifications are read in `lang::kotlin` only, so a protocol change in the pre-1.0 server touches one module.
- **A silent loading server is "not responding"** (#516). An instance `Starting` or `Indexing` that has said nothing (no message, no line on stderr) for `ManagerConfig::stall_after` (60 s) is `stalled` in `lsp/servers`. The bolt row reads "not responding" in rose, and its message says "The Kotlin server isn't responding: it has said nothing for a while as it loads the project. Restart it, or open its log." Anything the server says clears it. A server that reports progress, or the IntelliJ family's steady background tasks, is never stalled. "Restart language server" (a file tab's command) stops and starts it.
- **Every instance has a log** (#516) at `<data>/lsp-logs/<server>/<project>-<hash>.log`. It holds the server's stderr and every LSP message both ways, cut at 2,000 characters. It begins afresh when the instance starts and moves to `….previous.log` at 2 MiB, so it stays small enough to open. `lsp/servers` and the bolt row give its path. "Show language server log" (a file tab's command) opens it read-only, and so does a click on a row's "problem" or "not responding" word. The IntelliJ family also keeps its own detailed log under its `--system-path` (`system/log/intellij-server.log`).

## Consequences

- #48 builds the bolt on `lsp/servers`, `lsp/start`, `lsp/stop` and `lsp/events`. #451 builds navigation on the goto routes, the hierarchies and `virtualDocument`, and opens `External` targets read-only by path. Both get results that are already merged across servers and already in Coqo coordinates.
- One process per (server, project root): a monorepo with many Cargo workspaces or Maven projects starts several. That matches what each server expects; a per-server "one instance per workspace" mode can be added if memory demands it.
- Every buffer of a handled file is mirrored even while no server runs. This costs one rope per open file, and lets a server start with the live text.
- **Follow-ups:**
  - reading `jar:` entries directly (zip);
  - per-workspace server settings overrides;
  - `workspace/didRenameFiles` on moves (a move is sent as close plus open now);
  - diagnostics for files no buffer has open, beyond what servers push;
  - #83: the request middleware and the readiness signals above, then the stitching on `binary_name`.
