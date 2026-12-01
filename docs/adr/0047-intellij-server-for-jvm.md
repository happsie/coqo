# 47. Java and Kotlin for v1: JetBrains' IntelliJ server, the user's own install and license, one process for both

- **Status:** Accepted; superseded in part by [ADR 0049](0049-language-servers-defaults-and-layering.md) (2026-12-01): JDT LS and kotlin-lsp are the default for everyone, and the IntelliJ server runs only when the user picks it. "JetBrains only in v1" and "Preferred when found" no longer hold. The licensing rule, finding the install, running it and the notices stay.
- **Date:** 2026-11-29
- **Issue:** #460 (Epic #80). Builds on [ADR 0042](0042-lsp-client.md) (the LSP client: launch, ready signal, resolution), [ADR 0044](0044-bolt-intellisense-service.md) (the ⚡ bolt) and [ADR 0045](0045-language-server-installs.md) (installs). Amends [ADR 0041](0041-jvm-mixed-navigation.md): for v1, its JDT LS + kotlin-lsp design moves to *Later · after v1*.

## Context

Spike S1 ([ADR 0041](0041-jvm-mixed-navigation.md)) made cross-language Java↔Kotlin navigation work with two free servers, JDT LS and kotlin-lsp. That needs a lot of Coqo code to get there: routing per file, classpath glue, compile on save, and stitching the two servers' answers (#81, #82, #83). JetBrains' "Java and Kotlin by IntelliJ IDEA" server (`intellij-server`, the VS Code extension `JetBrains.intellij-server`) is one headless IntelliJ for both languages. It has IntelliJ's own cross-language navigation, so none of that glue is needed.

The server is commercial. Its docs say that "after the preview period, using the extension will require an Ultimate subscription". The maintainer has IntelliJ IDEA Ultimate at work, and decided on 2026-11-29 (#460):

- **For v1, Java, Kotlin and mixed Java+Kotlin projects use the IntelliJ server.** #81 (merged as #483), #82, #83 and #465 move to *Later · after v1*. Their seams stay: `ServerDef::launch` for per-project arguments, `ReadySignal`, and JDK discovery.
- **The licensing rule below** is a hard rule, with the same stance as PLAN §7.3 for Claude.

## Decision

### The licensing rule (hard)

- Coqo launches only the user's **own, unmodified** install of the server.
- Coqo never downloads, bundles or redistributes it. It has **no install recipe**: the bolt never offers Install, and Coqo's installer can't install it.
- Coqo never accepts the EULA, starts a trial, or handles license keys, license servers or JetBrains sign-in. The user does all of that in JetBrains' own flow, in VS Code or with the server's own `intellij-server license` command. Concretely, Coqo:
  - never passes `--eula`, `--license-key`, `--license-key-file`, `--license-server`, `--region` or `--data-sharing`;
  - never sets `INTELLIJ_SERVER_EULA`, `INTELLIJ_SERVER_LICENSE*` or `JETBRAINS_LICENSE_SERVER`;
  - never sends `eulaHash` in `initializationOptions`;
  - never calls the server's `jetbrains/licensing/*` requests (login, trial, activation code, license server).

  `lang::intellij::NEVER_PASSED` lists those flags, and unit tests and the real-server suite (which checks the running process's arguments) both assert that none of them is passed. The user's own environment goes to the server unchanged: Coqo neither adds licensing variables nor removes them.
- When the server isn't activated, Coqo shows **what the server says**, plainly, followed by "Activate it in JetBrains' own flow." (see Notices below).

This works for a user who has set up the server, because it remembers their consent itself. Its `--help` says the accepted EULA hash "is remembered for the user and machine, so only the first launch requires it". The nvim plugin's docs (below) say a JetBrains Account signed in on the machine, for example through IntelliJ IDEA or Toolbox, is found "by itself". An install the user accepted and activated in VS Code, or with the server's own command, therefore starts under Coqo as it is.

### Finding the user's install

`lang::intellij::server()` has no recipe, but it has two new seams on `ServerDef`. Command resolution ([`registry::resolve`]) tries, in order:

1. the user's `lsp.intellij-server.command` setting;
2. `intellij-server` on `PATH`;
3. **known install places** (`ServerDef::locate`, `lang::intellij::known_installs`), given the user's home folder:
   - the VS Code extension's folder, in VS Code, Insiders, Cursor, VSCodium or Windsurf: `~/.<editor>/extensions/jetbrains.intellij-server-<version>-<platform>/server/bin/intellij-server`, newest version first. The extension's `.vsix` carries the server under `extension/server/` (nvim plugin docs, below);
   - JetBrains Toolbox apps (`~/.local/share/JetBrains/Toolbox/apps`, `~/Library/Application Support/JetBrains/Toolbox/apps`; the new layout `<app>/`, the old `<app>/ch-*/<build>/`, and macOS bundles' `Contents/`) that carry a `bin/intellij-server`. No JetBrains page documents a Toolbox-installed server yet. This only looks, in case one does.

   Only folder names are listed and launchers checked. Nothing in the editors' settings or in JetBrains' config folders is read. Resolution reports this as source `known` ("Yours · your own install" on Settings → Language servers). The daemon passes its `HOME`, and tests and tools pass none, so they never look there;
4. Coqo's managed installs (none for this server).

The free kotlin-lsp's launcher is also called `intellij-server` (nvim-lspconfig's `kotlin_lsp` preset runs `intellij-server --stdio`). A second seam, `ServerDef::accept`, skips a program found anywhere that isn't the server. For this server it reads only the install's own `product-info.json` and rejects `"name": "kotlin-server"`. `PATH` lookup now tries every match in order, so a kotlin-lsp earlier on `PATH` doesn't hide the IntelliJ server later on it.

### Running it

- `intellij-server --stdio --system-path=<data>/lsp-cache/intellij-server/<project>-<hash>`, the stdio mode its `--help` documents ("Run `intellij-server` in stdio mode"). `--system-path` is "Path for the config, the system directory and the lock of this server. One server owns it; another server needs another path", so each project root gets its own. Its indexes "go under the caches directory of the user", so they are shared and kept when the bolt turns a language off.
- **The project JDK.** It is the user's `lsp.intellij-server.java_home` if that is a JDK, else the first JDK of #81's discovery (`JAVA_HOME`, then the newest in the usual places). A runtime without `javac` is skipped. It goes in as `JAVA_HOME` in the server's environment (Maven and Gradle imports), and as `initializationOptions.defaultSdk` ("path of the JDK used for symbol resolution", from the ihxjava and Zed bridges below). The server runs on its own bundled JBR.
- **Heap.** `lsp.intellij-server.max_heap` (such as `4g`) appends `-Xmx` to `IJ_JAVA_OPTIONS`, after any options the user already set. Unset, the server keeps its own default ("a maximum heap size of 2 GB by default", JetBrains' troubleshooting page).
- **kotlin-lsp runs the same way** (#521; `lang::kotlin`, with `intellisense.jvm_free_servers`): it is the same launcher, so it gets `--system-path=<data>/lsp-cache/kotlin-lsp/<project>-<hash>`, the project JDK and `lsp.kotlin-lsp.java_home` / `max_heap`. Started without `--system-path`, it made a new folder under the temp folder on every start (its config, system directory and log) and never removed it.
- **Ready.** `intellij/workspaceImportState` reports `phase` `IN_PROGRESS`, then `FINISHED`, `FAILED` or `CANCELLED` (the same notification as kotlin-lsp, #82). A `ReadySignal` now takes several values (`ReadySignal::any`, `ServerDef::ready_when_any`), and any phase that ends the import settles the instance.
- **Library classes and the JDK** are `jar:` and `jrt:` virtual documents, fetched with `workspace/textDocumentContent`.
- **Roots:** the outermost `pom.xml`, `build.gradle(.kts)` or `settings.gradle(.kts)`, as for JDT LS.

### One process for Java and Kotlin

The server's documents are `java` (`*.java`) and `kotlin` (`*.kt`, `*.kts`), and it is first in the registry, before JDT LS and kotlin-lsp, whose definitions stay unchanged. A new flag, `ServerDef::per_language`, makes the bolt give each of its languages its own row, with each row listing its servers as `[intellij-server, jdtls]` and `[intellij-server, kotlin-lsp]`. The manager keeps one instance per (workspace, server, project root), so Java and Kotlin share **one process per project root**.

- **Preferred when found; a choice never falls back (#515).** *(Superseded by [ADR 0049](0049-language-servers-defaults-and-layering.md): the IntelliJ server runs only when picked. A pick still never falls back.)* With no choice, a row runs the first server installed, so the IntelliJ server wins when it is found. A choice (`intellisense.<language>.server`) is final: if that server isn't found, the row shows it as missing, with its `needs` label and docs, and nothing else starts, even when another server of the language is installed. A shared server that is already running for the other row is picked first only when it is the choice (or there is none).
- **On while either row is on.** Turning one row off doesn't stop a server that the other row, on or woken by an agent, runs. Both rows show its state and memory, and the status bar's total counts it once.
- **Not found:** both rows are Missing and the bolt says a short **"Needs IntelliJ server"** (the `needs` label, `ServerDef::needs`, trimmed to its first clause), with a **Docs** link to [Get started in VS Code](https://www.jetbrains.com/help/intellij-vscode/get_started_vs_code.html). There is never an Install button. `intellisense/install` answers UNSUPPORTED with the full text ("Needs JetBrains' IntelliJ server (your license)") and the docs' address, and turning the language on doesn't try to install it. **Settings → Language servers** lists where Coqo looked (`ManagedServer.tried`: `lsp.intellij-server.command`, `PATH`, the VS Code-family extension folders and the Toolbox apps) and offers **Choose…**, a file picker that sets `lsp.intellij-server.command`. The bolt carries none of that text.

### JetBrains only in v1 (#515)

*Superseded by [ADR 0049](0049-language-servers-defaults-and-layering.md): the free servers are the default, and `intellisense.jvm_free_servers` goes away.*

JDT LS and kotlin-lsp stay in the code and their tests, but `Registry::builtin()` doesn't register them: they are not in the bolt, Settings → Language servers or the install recipes. The experimental user setting `intellisense.jvm_free_servers` (default off) offers them after the IntelliJ server ("Later, after v1", #82, #83). It applies at once (#557): the daemon's manager always registers them, and a gate (`intellisense::Gate`) leaves them out of the bolt's rows and Settings → Language servers while the setting is off; turning it off stops a free server that runs. A row whose picked server is gated says so in its message ("kotlin-lsp is picked for Kotlin in Settings, but it runs only with … on") and runs the IntelliJ server meanwhile. The settings schema always holds their keys (`intellisense.java.server`, `lsp.jdtls.command`), so a stored value stays valid either way.

### Does IDEA Ultimate ship the launcher? (#515)

Not documented. JetBrains' docs ([Get started in VS Code](https://www.jetbrains.com/help/intellij-vscode/get_started_vs_code.html), [About](https://www.jetbrains.com/help/intellij-vscode/About-instance.html)) distribute the server only as the VS Code Marketplace extension `JetBrains.intellij-server` (also for Cursor), and say nothing of a `bin/intellij-server` inside IntelliJ IDEA's own install. Without a documented location Coqo adds no guessed `/Applications/IntelliJ IDEA*.app` or Linux paths to `known_installs`; the Toolbox probes (which only look for a launcher) stay. If the launcher turns up in an IDE install, add its path there; the user can also point `lsp.intellij-server.command` at it with Choose….

### Notices: the server's own words

The server starts without a license, but it "refuses every request with ServerCancelled ('Request refused: no active JetBrains license')" and pushes `jetbrains/licensing/state` with `featuresDeclined` and a `parkedReason` (nvim plugin, below). A third seam, `ServerDef::notice`, turns what a server says into a notice on its instance (`InstanceInfo.notice`, published as a `State` event). It looks at notifications and at stderr lines: the manager now keeps an instance's last stderr lines, and a restart's message ends with the last one ("exited (exit status: 1): …"). For this server:

- `jetbrains/licensing/state` with `featuresDeclined`: "The IntelliJ server declines its features: StartedUnlicensed. Activate it in JetBrains' own flow.";
- with a `graceDeadline`: "The IntelliJ server's license lapsed; it keeps working until … Activate it in JetBrains' own flow.";
- with `activeLicense.status` `Valid`: the notice is cleared;
- a stderr line about its EULA or license being missing, verbatim, followed by the note.

The bolt row shows the notice in place of other messages, except a start error. Coqo only reads these notices. It never answers them with a licensing request.

### Tests

- **CI (no server):**
  - `lang::intellij` unit tests: no licensing flags or variables, one `--system-path` per project, the JDK choice, the VS Code and Toolbox places, kotlin-lsp skipped, the ready phases, and the notices;
  - a mock-server manager test: a notice from a notification and from stderr, cleared by a valid license, and the exit message;
  - the bolt's daemon tests with the scripted server standing in for it: Java and Kotlin share one process, which stays up while either row is on, and a missing server is Missing with `needs` and is never installed;
  - UI tests: the Docs link and no Install, and shared memory counted once.
- **The real server** (`crates/lsp-client/tests/intellij.rs`):
  - S1's 36 cases on `fixtures/checkout-service`, with no stitching, as a scoreboard that fails naming each case that didn't pass;
  - a Java-only and a Kotlin-only Maven project: definition (into the JDK or the standard library too), references, completion, and an error that comes and goes in the buffer;
  - a check that the running process got none of the licensing flags.

  The suite skips when the server isn't installed, or when it says it isn't activated (printing what it said). It isn't activated on the development machine, so the maintainer runs it where it is; see [testing.md](../testing.md). This ADR records the S1 results once that run is done.

## Consequences

- v1's JVM support costs one server's integration instead of three issues of glue. In exchange, it only works for users who hold a JetBrains license, and Coqo can't fix the server's bugs.
- If the server's licensing protocol, folder layout or `product-info.json` name changes, detection and notices degrade gracefully: the server isn't found, or its refusals show as plain request errors. It never leads Coqo to act on the user's behalf.
- The free path, JDT LS and kotlin-lsp with ADR 0041's glue, stays in the registry and can come back after v1 (#82, #83). Users who bring those servers themselves already get them per row.

## Sources

- JetBrains, *Java and Kotlin by IntelliJ IDEA*:
  - [About](https://www.jetbrains.com/help/intellij-vscode/About-instance.html): one LSP server for Java 25 and Kotlin 2.4, with Maven, Gradle and Bazel;
  - [Get started in VS Code](https://www.jetbrains.com/help/intellij-vscode/get_started_vs_code.html): the extension `JetBrains.intellij-server`; on first start the user accepts the EULA and the data sharing policy, then activates a license (JetBrains Account, activation code, license server, or a 30-day trial); "After the preview period, using the extension will require an Ultimate subscription";
  - [Advanced configuration and troubleshooting](https://www.jetbrains.com/help/intellij-vscode/Advanced-configuration-and-troubleshooting.html): `intellij-server.log` under the per-workspace `system/log`, the 2 GB default heap, `intellij.additionalJvmArgs`.
- The server's own `intellij-server --help` (the same launcher as kotlin-lsp 271.3588.0): `--stdio`, `--system-path`, `--eula` and that the accepted hash is remembered per user and machine, `--license-key`, `--license-key-file`, `--license-server`, `--data-sharing`, `--region`, the `license` command, and `IJ_JAVA_OPTIONS`.
- Community clients of the same server, read for its protocol only:
  - [AlexandrosAlexiou/intellij-server.nvim](https://github.com/AlexandrosAlexiou/intellij-server.nvim): `docs/installation.md` (the vsix layout `extension/server/bin/intellij-server`, licensing) and `lua/intellij-server/licensing.lua` (`jetbrains/licensing/state`, `featuresDeclined`, `parkedReason`, `graceDeadline`, refused requests);
  - [ChromMob/ihxjava](https://github.com/ChromMob/ihxjava) (`--stdio --eula … --system-path …`, `defaultSdk`);
  - [zcg/intellij-lsp-zed](https://github.com/zcg/intellij-lsp-zed) (`eulaHash`, `defaultSdk`, `jar://`/`jrt://` through `workspace/textDocumentContent`);
  - [yashLadha/intellij.nvim](https://github.com/yashLadha/intellij.nvim) (`intellij/workspaceImportState` phases).

  Unlike these clients, Coqo never handles the EULA hash or licensing.
