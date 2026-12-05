# 49. Language servers: free JVM servers by default, alternatives and additions per language, and the server first when Ready with the symbol index beneath

- **Status:** Accepted. §3 is amended by [ADR 0056](0056-ask-a-loading-server-first.md): a server that is starting or loading the project is asked first, and the index answers only when it finds nothing within 3 s.
- **Date:** 2026-12-01
- **Issue:** #618 (Epic #617). The code is #619 (the registry and the bolt) and #620 (navigation). Supersedes in part [ADR 0047](0047-intellij-server-for-jvm.md) ("JetBrains only in v1" and "Preferred when found"). Makes [ADR 0041](0041-jvm-mixed-navigation.md) the default JVM design again. Amends [ADR 0044](0044-bolt-intellisense-service.md) (a language's servers and its companions) and the 2026-11-30 stance of [ADR 0043](0043-workspace-symbol-index.md)'s #574 amendment. PLAN §7.1.1, §7.2.

## Context

v0.3.0's language servers broke on first real use. On 2026-11-30 the maintainer asked for navigation without a language server first (#574): the symbol index resolves what the code writes down, at once, with nothing installed ([ADR 0043](0043-workspace-symbol-index.md)). Language servers became optional.

For Java and Kotlin, [ADR 0047](0047-intellij-server-for-jvm.md) chose JetBrains' IntelliJ server for v1. It works only for users who hold a JetBrains license, and the free servers ran only behind an experimental setting.

On 2026-12-01 the maintainer set the goal of #617: language servers that work end to end for Java, Kotlin, mixed Java+Kotlin, Go, Rust, PHP, TypeScript/JavaScript/React, HTML/CSS/SCSS, JSON/YAML and Python, turned on from the ⚡ bolt, with no stuck spinner and no dead click. The decisions below are the maintainer's, made that day.

### What the code does today

- **The registry** (`Registry::builtin_with(free_jvm)` in `crates/lsp-client/src/registry.rs`) lists, in order: vtsls, ESLint, the HTML, CSS and JSON servers, Emmet, the IntelliJ server, Phpactor, Intelephense, gopls and rust-analyzer. JDT LS and kotlin-lsp are spliced in after the IntelliJ server only with `free_jvm`. The daemon always registers them, and a gate (`intellisense::Gate`) hides them from the bolt and Settings while `intellisense.jvm_free_servers` is off (#515, #557).
- **Alternatives are implicit.** The bolt (`intellisense::languages`) groups the servers that share a language id into one row, in registry order. `pick_server` runs the user's pick (`intellisense.<language>.server`) when there is one, installed or not, since a pick never falls back (#515). Otherwise it runs the first server installed. `pick` also reuses a `per_language` server that already runs for the other row, when nothing else is picked. Nothing marks a server as "only when picked", so with the free JVM servers on, an installed IntelliJ server wins automatically.
- **PHP** has two such entries, Phpactor then Intelephense. Their order in `builtin_defs` makes Phpactor the default, and `lang::php`'s docs describe the choice by hand. Those docs, the module docs of `coqod`'s `intellisense.rs` and the doc comment of `pick` still say that a pick that isn't installed falls back to the first one installed. `pick_server` and its tests don't.
- **Additions** are `ServerDef::companion_of` (ESLint, Emmet and the HTML/CSS/JSON servers for TypeScript). A companion starts with its language whenever it is installed, and is installed with it. It has no condition on the project.
- **Navigation** (`crates/coqo/src/codenav/navigator.rs`) asks the server first. It falls back to the symbol index when the route fails with `LSP_NOT_RUNNING`, `LSP_NO_SERVER` or `LSP_SERVER_MISSING`, and while a server is loading, when the index has found something. Any other server error ends as "failed", with no fallback. A definition the index resolved jumps with no label, so the UI doesn't say which source answered.
- **Server definitions** are Rust: one module per language under `crates/lsp-client/src/lang/`, as `lang/mod.rs` describes.

## Decision

### 1. Free JVM servers by default

- **Java runs JDT LS, and Kotlin runs JetBrains' kotlin-lsp, for everyone.** Both have pinned install recipes, so turning the language on installs them on demand without sudo ([ADR 0045](0045-language-server-installs.md)). This supersedes ADR 0047's "JetBrains only in v1".
- **`intellisense.jvm_free_servers` goes away,** with its gate. JDT LS and kotlin-lsp are registered like any other server (#619).
- **The IntelliJ server stays, as an opt-in.** It is listed as an alternative for Java and Kotlin, after the free server. It runs only when the user picks it explicitly, in the bolt or in Settings, and never automatically: not when it is the only JVM server found, and not because it is found first. A user who has already picked it keeps the pick. When it is picked for both rows, Java and Kotlin share its one process per project root, as before.
- **ADR 0047's licensing rule stays a hard rule, unchanged.** So do finding the user's install, running it, and its notices.
- **Mixed Java+Kotlin follows [ADR 0041](0041-jvm-mixed-navigation.md)** (#83): routing per file, the classpath glue, compile on save and stitching across the two servers. Cross-language navigation in both directions is required (maintainer, 2026-11-29). Until #83 lands, the symbol index's resolver already crosses between Java and Kotlin (ADR 0043, #574).

### 2. Several servers per language

A language lists its servers in order, in two kinds.

- **Alternatives:** servers that do the same job. One of them runs.
  - The first one installed runs, unless the user picks one explicitly in the bolt or in Settings (`intellisense.<language>.server`).
  - An explicit pick never silently falls back (#515). If the picked server isn't installed, the row says it is missing, with what it needs, and nothing else starts.
  - An alternative can be marked to run only when picked (the IntelliJ server).
  - The bolt row names the server that runs.
- **Additions:** servers that run beside whichever alternative runs. They are today's `companion_of`.
  - An addition starts and stops with its language.
  - It can carry a condition: it runs only in a project that has a marker file or a config table. For example, Ruff runs only in a project with `ruff.toml`, or with `[tool.ruff]` in `pyproject.toml`. Without a condition it runs whenever its language does, as ESLint does today.
- **PHP moves onto this model** (#619): Phpactor, then Intelephense, as alternatives. The behaviour doesn't change.
- **Server definitions stay in Rust,** one module per language under `lang::*`. The maintainer chose not to move them to a data or TOML format now.

### 3. The server first when Ready, the symbol index beneath

- **When a server for the file is enabled and *Ready*, it answers** navigation and hover.
- **When it isn't,** because it is off, missing, starting, indexing or crashed, the symbol index's resolver (#574, ADR 0043) and tree-sitter answer at once. Nothing waits for a server to load.
- **A request the Ready server fails** falls back to the index for that request. The server's error stays in the result's `problems` (#620).
- **The UI says which source answered,** in compact form, with the details in a tooltip.
- This supersedes the 2026-11-30 stance, "navigation without LSP first, LSP optional". A language server is primary when it runs, and the symbol index is the base that is always on.

### 4. Testing

- **No CI job installs language servers.** The maintainer declined one: "I dont want to add more CI overlay. I Will test the LSP manually, since its better anyway."
- CI keeps testing the logic with the scripted mock server: alternatives, explicit picks, conditional additions, and which source answers in each server state.
- The real-server tests in `crates/lsp-client/tests` skip when the server is missing, as [testing.md](../testing.md) describes.
- **Agents check each language against the real server,** locally and in the running app, and list each check in the PR with the server's version.
- **The maintainer's manual test is the acceptance gate.**

### 5. Credit

The model (one small definition per language, alternatives and additions, root markers, installs on demand without sudo, and tree-sitter structure always on with LSP as the upgrade) follows the same principles as OpenIDEA's language model ([github.com/l0ng-ai/openidea](https://github.com/l0ng-ai/openidea)). Coqo copies none of its code or definitions. That is the maintainer's decision.

## What changes in the code

- **#619, the registry and the bolt:**
  - A language's alternatives become an explicit, ordered list, with a "only when picked" mark. Registry order no longer decides by accident.
  - JDT LS and kotlin-lsp are registered by default, before the IntelliJ server. `builtin_with(free_jvm)`, `free_jvm_defs`, `Gate`, `JVM_FREE_SERVERS` and `gated_choice` go.
  - `pick` and `pick_server` never choose the IntelliJ server unless it is picked. That includes `pick`'s reuse of a running `per_language` server, which today needs no pick.
  - With no server installed, turning Java or Kotlin on installs JDT LS or kotlin-lsp. Today, with the IntelliJ server first, the row asks for it instead.
  - `companion_of` gains an optional condition: a marker file, or a TOML table in a file.
  - PHP moves onto alternatives. The stale "falls back to the first installed" text in `lang::php`, `intellisense.rs` and `pick` is corrected.
  - `lang/mod.rs`'s "Adding a language" describes alternatives and additions.
  - [`docs/design/bolt.md`](../design/bolt.md) says the IntelliJ server is the opt-in, not the default.
- **#620, navigation:**
  - The navigator routes by the server's state. Today it falls back only when nothing runs, or while loading when the index found something.
  - A failed request from a Ready server falls back. Today it ends as "failed".
  - Every answer says its source. Today a resolved index answer jumps with no label.
- **The language issues of #617** (Java, Kotlin #82, mixed #83, Go, Rust, PHP, TS/JS/React, HTML/CSS/SCSS, JSON/YAML, Python) each harden one language against its real server under the stance in 4. Python has no server in the registry yet.

## Consequences

- Java and Kotlin work for every user, without a license. Coqo owns the mixed-project glue that ADR 0047 avoided (#83), and runs two JVM servers in a mixed project: about 2.2 GB in spike S1, against one IntelliJ process.
- A user of the IntelliJ server picks it once, and keeps it.
- Navigation never waits on a server and never ends in a dead click. Its answer is exact when a server is Ready, and at least the index's when not, labelled by source.
- One model covers every language with more than one server. PHP stops being a special case, and a linter like Ruff can join a language only where a project uses it.
- Real servers are never run in CI, so a server's release can break a language without a red build. The per-PR real-server checks and the maintainer's manual test are the guard.
- Accepted ADRs aren't rewritten. The status lines of ADR 0041, 0043 and 0047 point here. PLAN §7.1.1 and §7.2, and the S1 row, the M6 roadmap and decision 7 that repeat them, follow this ADR. [testing.md](../testing.md) says what a language PR checks against the real server.
