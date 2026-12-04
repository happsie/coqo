# 41. Java↔Kotlin navigation in one Maven project: JDT LS and kotlin-lsp side by side, with Coqo's classpath glue and stitching (spike S1)

- **Status:** Accepted. Amended by [ADR 0047](0047-intellij-server-for-jvm.md), which made JetBrains' IntelliJ server the v1 path; [ADR 0049](0049-language-servers-defaults-and-layering.md) (2026-12-01) reverses that: this design, JDT LS and kotlin-lsp, is again the default for Java, Kotlin and mixed projects, for everyone, and the IntelliJ server is an opt-in.
- **Date:** 2026-11-29
- **Spike:** S1, issue #8. Prototype and raw results in [`docs/spikes/s1-jvm-mixed/`](../spikes/s1-jvm-mixed/). Fixture: [`fixtures/checkout-service`](../../fixtures/checkout-service/) (#7). Feeds #47 (the LSP client framework), #81 (lang-java), #82 (lang-kotlin), #83 (jvm-mixed) and #451 (code navigation).

## Context

PLAN §7.2 aimed for coexistence: Java and Kotlin in one Maven project, each with its own server, and "jumping from Java code to its Kotlin definition (or the reverse) is not required". On 2026-11-29 the maintainer changed that requirement: "Mixed Java and kotlin project needs to work. And what I am really looking for in the lsp is code navigation. That's the killer." Cross-language navigation is now required: definition, references, implementations, and type and call hierarchy, from Java into Kotlin and from Kotlin into Java, with one experience (#451).

The spike had to measure each credible option on a fixed set of navigation cases, for correctness, cold start, warm latency, memory, and behaviour after editing a Kotlin type that Java uses, both with and without a compile. It then had to choose.

## What we ran

- **Fixture.** `fixtures/checkout-service` has two Maven modules on Spring Boot 4.1.2 and Kotlin 2.3.21, with Java 21 bytecode and the standard mixed build (`kotlin-compile` before `java-compile`). Each module mixes Java and Kotlin. The references cover every interop shape: Java calls a Kotlin class, a top-level function and an extension function through `@file:JvmName`, a `@JvmStatic` function and a plain `Companion.` call, a `const val`, data class getters, an `is`-property and a `@JvmOverloads` constructor. Kotlin reads Java getters as properties. A Kotlin interface is implemented by a Java abstract class, which a Java class and a Kotlin class both extend. A Java interface is implemented in Kotlin.
- **Servers.**
  - JetBrains kotlin-lsp 271.3588.0, the standalone archive from the official GitHub release, running on its bundled JBR 25.
  - Eclipse JDT LS 1.63.0 from download.eclipse.org. It needs Java 25 to run: on 21 it starts but never answers `initialize`.
  - The project JDK was Temurin 21.0.13, with Maven 3.9.16 through `mvnw`.
- **Driver.** A stdlib-Python LSP client (`run.py`) talks to the servers directly. It doesn't use #47.
- **Cases.** 36 fixed cases (`cases.py`):
  - 17 go-to-definition cases: 11 from Java into Kotlin, 4 from Kotlin into Java, and 2 same-language controls;
  - 4 find-references, 3 implementations, 3 type hierarchy, 3 call hierarchy and 2 workspace-symbol cases;
  - completion in both directions, and the diagnostics of a Java file and of a Kotlin file that use the other language.

  A case passes only if every expected location in the other language is found.
- **Measurements.**
  - Cold start: a fresh copy of the workspace, with kotlin-lsp's shared JDK and library caches already filled. The first-ever start is reported separately.
  - A restart: the same workspace, with the servers' indexes on disk.
  - Warm latency: 10 repeats of every case, 340 requests per option.
  - RSS: the server's whole process tree, sampled every 0.5 s.
  - An edit: a new Kotlin function, called from Java.
- **Machine.** Linux, 12 cores and 30 GB. Everything ran under `nice -n 19` while other agents were building, so the absolute latencies are pessimistic.

Options:

| | What | Routing |
|---|---|---|
| **A** | kotlin-lsp alone | every file, `.java` too, goes to kotlin-lsp |
| **B** | JDT LS + kotlin-lsp, as PLAN §7.2 had it | `.java` to JDT LS, `.kt` to kotlin-lsp |
| **B+s** | B, plus Coqo stitching the two servers' answers | as B |
| **B\*** | B, plus Coqo's classpath glue for JDT LS, plus stitching | as B |
| **C** | JetBrains' "Java and Kotlin by IntelliJ IDEA", the same engine as kotlin-lsp with full Java support | not measured: commercial, see below |

## Findings

### Results

| | A · kotlin-lsp alone | B · routed | B+s · stitching only | **B\* · glue + stitching** |
|---|---|---|---|---|
| Cases passed, cold run | 14/36 | 15/36 | 30/36 | **35/36** |
| Cases passed, restart | 14/36 | 15/36 | – | **36/36** |
| Java → Kotlin definitions (11) | 0 | 0 | 11 | **11** |
| Kotlin → Java definitions (4) | 4 | 4 | 4 | **4** |
| References, implementations, hierarchies (13) | 6 | 6 | 9 | **13** |
| Cold start, first Kotlin / Java result | 9.8 s / never | 10.6 / 12.7 s | 12.4 / 10.2 s | 5.0 / 6.0 s |
| Restart, first Kotlin / Java result | 5.0 s / never | 5.1 / 5.3 s | – | 4.6 / 4.8 s |
| Warm definition p50 / p95 | 1.6 / 7.9 ms | 11.2 / 19.2 ms | 18.5 / 322 ms | 6.1 / 61.9 ms |
| Warm, all requests p50 / p95 | 1.9 / 26.9 ms | 10.9 / 33.3 ms | 19.0 / 147 ms | 9.4 / 71.9 ms |
| RSS after the cases | 870 MB | 1.92 GB (896 + 1020) | 3.10 GB (2149 + 955) | 2.24 GB (1137 + 1100) |
| Peak RSS | 973 MB | 2.06 GB | 3.37 GB | 2.24 GB |
| Kotlin classes left in `target/classes` after JDT LS starts | all | **deleted** | **deleted** | all |
| Edit: Java navigates to the new Kotlin function, no compile | never | never | 0.2 s | 0.2 s |
| Edit: Java diagnostics clean after `mvnw compile -pl checkout-app -am` | n/a | never; the compile fails | never; the compile fails | compile 2.3 s, then clean in 0.8 s |

The first-ever start, with empty kotlin-lsp caches, took 18 s to the first Kotlin result and 32 s to finish import and indexing. It peaked at 2.8 GB while indexing the JDK and the dependencies. The 5–12 s cold-start differences between options mostly reflect what kotlin-lsp's shared caches held by then, not the option. The per-case table and the failure details are in [`results.md`](../spikes/s1-jvm-mixed/results.md).

### A: kotlin-lsp alone gives Kotlin-anchored navigation only

- **What works from Kotlin.** Anchored in a `.kt` file, kotlin-lsp crosses into Java well:
  - definitions in Java;
  - references to a Kotlin declaration, including the Java call sites (R01, R02, R04);
  - implementations of a Kotlin interface, both the Java and the Kotlin ones;
  - type hierarchy through Java classes, both ways.

  It is also the fastest option (1.6 ms p50 for definition) and the smallest (870 MB).
- **What fails from Java.** Anchored in a `.java` file, every request returns nothing: definition, references, implementation, hierarchies, completion and diagnostics. That includes Java→Java (D16).
  - The standalone server ships only "Java Base Features (Language Server)": hover, package definitions and a run-main code lens. JetBrains calls it "Kotlin-first" (kotlin-lsp#54, #74, #111).
  - Its incoming call hierarchy also leaves out Java callers (C01; kotlin-lsp#254).
  - kotlin-lsp is in Alpha, and partly closed-source, under JetBrains' terms. Its log reports a license gate ("Licensed") for the free build.

Option A alone can't be the answer: half of all navigation starts in Java.

### C: JetBrains' "Java and Kotlin by IntelliJ IDEA" is commercial

The same `intellij-server` engine with full Java support ships as the VS Code extension `JetBrains.intellij-server`, previewed in August 2026. JetBrains' own documentation says that after a 30-day trial "you need an Ultimate subscription to continue using the extension". Activation is through a JetBrains Account, an activation code or a license server, and the server takes `--eula`, `--license-key` and `--license-server` options. Accepting a EULA or starting a trial on the user's behalf is a human decision, so the spike did not run it. It is likely to be the best single-server experience for users who already pay for IntelliJ. It can't be Coqo's default, which must work for free, but it is a good opt-in backend (#460).

The community `fwcd/kotlin-language-server` (no commits since June 2025, no Java support) was not considered.

### B: JDT LS does not see Kotlin, and it breaks the Maven build

PLAN §7.2 assumed that "JDT LS only sees Kotlin types through compiled classes", and that a Kotlin compile on save would therefore clear Java's false errors. The spike shows that is wrong on both counts:

1. **JDT LS never reads Kotlin classes.** In its own module, the output folder `target/classes` is not on the classpath. In another module, a project dependency resolves through that project's Java sources, not its output. So with m2e's import, every Java file that uses a Kotlin type shows "cannot be resolved" errors, before any edit and after any compile (S03: 7 errors in `CheckoutService.java`).
2. **JDT LS deletes the Kotlin compiler's output.** Its first full build scrubs `target/classes`, so 11 of the 24 class files are gone: every Kotlin class. After that, the user's own incremental `mvn compile` fails ("class file for PaymentResult not found"), until a `mvn clean`. This is the output-directory conflict the original S1 had to look for, and it hurts the user outside Coqo too.
3. m2e also marks `kotlin-maven-plugin` as "Plugin execution not covered by lifecycle configuration" in the pom.

### B\*: Coqo's glue makes JDT LS see Kotlin, and stitching fills the rest

The glue has three parts. Each one is small and each one is measured.

1. **No scrub.** Coqo passes a JDT core preferences file through `java.settings.url` with `org.eclipse.jdt.core.builder.cleanOutputFolder=ignore` (see `jdt-noscrub.prefs`). All 24 classes survive, and `mvn compile` keeps working (rc 0).
2. **Kotlin classes as a library.**
   - **The library.** Coqo copies the Kotlin compiler's output into `target/coqo-kotlin-classes/`. That output is the class files that carry `kotlin.Metadata`. Coqo adds that folder as an exported `lib` entry to each module's `.classpath`.
   - **What it fixes.** JDT LS then resolves every Kotlin type, member, file facade (`Money`), companion and accessor. Its definitions land in the class file, as `jdt://…DiscountService.class`. Java diagnostics are clean, and completion on a Kotlin receiver works (S01).
   - **It survives pom changes.** m2e keeps the entry when the pom changes and the project is updated (`m2e_update.py`), because m2e only rewrites the entries it marks `maven.pomderived`.
   - **The m2e lifecycle mapping.** Another file, through `java.configuration.maven.lifecycleMappings`, makes m2e ignore `kotlin-maven-plugin` (see `m2e-lifecycle-mapping.xml`).
3. **Stitching in the router.** The rules are `Router` in `run.py`, about 200 lines:
   - **Class file to source.** A result in a class file (`jdt://…<package(Class.class`) becomes the Kotlin source location. Coqo takes the class and the member under the cursor, maps `getX` to `x`, `Foo$Companion` to `Foo` and a file facade to its package, and looks up `Class.member` (or `member` within the package) in kotlin-lsp's `workspace/symbol`. This fixes D01–D11.
   - **Reverse references.** When JDT LS knows nothing yet, for example a Kotlin function added after the last compile, Coqo asks kotlin-lsp for Kotlin declarations with that name. It keeps the one whose `references` include the Java position. The new function navigated 0.2 s after the edit, before any compile.
   - **Verified text candidates.** These handle references, callers and implementations in the other language. Coqo finds the identifier, and its Java accessor forms, in the other language's files by text. Each hit's own server must then resolve it to the declaration, so nothing is approximate. This gives Kotlin callers of Java methods (C02), Kotlin uses of Java methods (R03), and Kotlin implementations of Java interfaces and abstract methods (I02, I03, T03).
   - **Merge.** References, implementations, hierarchies and workspace symbols are unions of both servers' answers, with duplicates removed. A hierarchy item in the other language is prepared again on that language's server.

The one cold-run failure (S03) was an ordering problem. The glue entry is written after m2e's first import, and in 10 s JDT LS did not publish the open file's diagnostics again. On the restart, with the entry already in place, all 36 cases pass. #83 must start a build and refresh the diagnostics after it writes the entry.

**Editing a Kotlin type that Java uses.**
- Navigation works at once, through reverse references.
- Java diagnostics keep a false "The method loyaltyBonus(Order) is undefined" error until the Kotlin classes are rebuilt.
- `kotlin:compile` alone can't resolve the sibling module from the reactor, so the compile has to be a lifecycle compile: `mvnw -q -o compile -pl <module> -am`. It took 2.3 s, almost all of it Maven start-up. Coqo then copies the Kotlin classes and sends `didChangeWatchedFiles` to JDT LS, and the Java diagnostics were clean 0.8 s later.
- So the Kotlin-edit-to-clean-Java time is about 3 s with plain Maven. A warm Maven (mvnd) or the Kotlin compile daemon should bring it under a second; #83 measures that.

**B+s, stitching without the glue,** reaches 30/36, but it keeps every false Java error and the deleted classes. Its p95 is worse (322 ms for definition), because every Java→Kotlin definition takes the reverse-reference path. It is the fallback if the classpath glue ever breaks.

**Latency against the budgets.** Warm definition through B\* is 6.1 ms p50 and 62 ms p95 under `nice 19` and parallel builds. That meets "feels instant on a warm server" (#451). The p95 comes from the stitched paths (a `workspace/symbol` round trip, or the reverse references), so #451 should cache the class→source map.

**Memory.** The two servers use about 2.2 GB, and kotlin-lsp peaked at 2.8 GB on its first index. That matches PLAN §7.1.1's 1–3 GB, which is why the bolt keeps them off by default.

## Decision

**Go: option B\*.**
- `.java` goes to JDT LS and `.kt` to kotlin-lsp, with the classpath glue (no scrub, a Kotlin class library, the m2e lifecycle mapping) and the stitching rules above.
- Navigation is one feature across both languages, owned by the router in `jvm-mixed`. It is not two servers side by side.
- Coqo never patches either server or its distribution. Everything is client-side: settings, a `.classpath` entry, a copied class folder, and request routing.

**Fallback,** in this order:
1. **If the classpath glue breaks** (a JDT LS or m2e release drops `cleanOutputFolder`, or strips the entry), fall back to B+s: stitching only, with JDT LS's builder kept away from `target/classes`. Navigation stays (30/36 here), and Java files show a "Kotlin types are not visible to the Java server" banner instead of false errors. Hiding the errors means filtering JDT LS's "cannot be resolved" diagnostics for names that kotlin-lsp resolves.
2. **For users with an IntelliJ subscription,** offer JetBrains' "Java and Kotlin by IntelliJ IDEA" server as an opt-in backend for both languages, launched unmodified with the user's own license. This needs a human decision on terms, EULA and licensing first (#460).
3. **With the bolt off, or no server,** tree-sitter navigation, labelled approximate (#451).

## Consequences

- **#47 (the LSP framework):**
  - More than one server per workspace: two servers attach to the same root, and a request is routed by file (`.java` to one, `.kt` to the other).
  - Language mods can register a **request middleware** that sees a request and its result, can send follow-up requests to another server, and can merge results. Stitching is built on that: `definition`, `references`, `implementation`, `prepareTypeHierarchy` with `typeHierarchy/*`, `prepareCallHierarchy` with `callHierarchy/*`, and `workspace/symbol`.
  - Pass-through for non-`file:` URIs (`jdt://`, `jar:`, `jrt:`), with a hook to map them to a source location, or to open them read-only through the server's content request (`java/classFileContents`, kotlin-lsp's `textDocumentContent`).
  - Per-server `workspace/configuration` answers, `initializationOptions`, and `didChangeWatchedFiles`, including for files that Coqo itself writes (class files, `.classpath`).
  - Pull diagnostics: kotlin-lsp prefers `textDocument/diagnostic`; JDT LS pushes them.
  - The server's custom notifications as readiness signals: kotlin-lsp's `intellij/workspaceImportState` reaching `FINISHED`, and JDT LS's `language/status` `ServiceReady`.
- **#81 (lang-java):**
  - Launch JDT LS ≥ 1.63 on a Java 25 runtime. It can be a different JDK from the project's, which is configured through `java.configuration.runtimes`.
  - Use a per-workspace `-data` directory, and a writable `-configuration` directory with the shared configuration area read-only.
  - Always send `cleanOutputFolder=ignore` through `java.settings.url`, even in pure-Java projects: it costs nothing and protects other compilers' output.
  - JDT LS writes `.project`, `.classpath` and `.settings/` into each module. The maven mod's doctor should check that they are git-ignored.
- **#82 (lang-kotlin):**
  - Launch `bin/intellij-server --stdio --system-path=<per-workspace>`, with telemetry at its default `none`. Its index goes under `~/.cache/JetBrains/IntelliJServer/`, unless the client sets `indexDir`.
  - Expect around 1 GB steady and about 3 GB on the first index.
  - Never send it `.java` documents in a mixed project: it answers nothing for them, and JDT LS owns them.
  - Note kotlin-lsp#254: its incoming calls leave out Java callers, so the stitching rule covers that.
- **#83 (jvm-mixed):** implements this ADR.
  - The router and the stitching rules.
  - The classpath glue: copy the Kotlin output into `target/coqo-kotlin-classes/`, write the `.classpath` entry after m2e's first import, then start a build and refresh diagnostics.
  - Compile on save: a lifecycle compile of the saved module and its dependencies (`compile -pl <m> -am`), then the copy, then `didChangeWatchedFiles`. Its acceptance target is the Java diagnostics clean within 3 s of a `.kt` save on the fixture, and less with mvnd or the Kotlin daemon.
  - A test suite over `fixtures/checkout-service` with these 36 cases, which must stay at 36/36.
  - The maven mod's mixed-project doctor adds these rules: the Kotlin plugin is ordered before javac, both source dirs are set, `kotlin-compile` is the execution id, and the IDE metadata is ignored.
  - **As built (#83, `coqo_lsp_client::lang::jvm`).** A `RequestHook` (ADR 0042) on definition, declaration, type definition, implementation and references, plus the glue and compile on save. Where it differs from the plan above:
    - A class-file target is mapped through the class file itself, not kotlin-lsp's `workspace/symbol`: its `SourceFile` attribute names the `.kt` file (facades and companions included), and the declaration is found by name in that file's text (getters as properties, `Companion` members). It needs no round trip and works while kotlin-lsp still indexes.
    - A Java name JDT LS can't resolve (a Kotlin declaration not compiled yet) is matched by kotlin-lsp's `workspace/symbol` and kept only when kotlin-lsp's references from it reach the Java position. The unsaved text of open `.kt` files is read, so a function typed a moment ago is found.
    - When neither server finds anything, the code navigator falls back to the symbol index and the chip says "<server> found nothing" (#620).
    - The glue starts when JDT LS is ready: the class folders are created and announced to JDT LS (`didChangeWatchedFiles`, `Created`), then the modules never compiled are compiled (`-pl <them> -am`, tests included; a module with Kotlin only in its tests counts as compiled once its test classes are there), then the classes are copied, then each `.classpath` names the folders. A `.classpath` that names a folder JDT LS can't see is a "missing required library" build path error on the module, and "not built since it depends on …" on every module that needs it.
    - **No entry without its folder (#819).** `mvn clean` removes `target/` and with it the class folders, while the `.classpath` entries stay. At JDT LS's next start its import then failed the build of every Kotlin module and of every module that needs one, until the glue's first full compile (minutes on a large reactor) made the folders again; and the Java row kept "JDT LS can't fully import …" after the errors were gone. So, before JDT LS starts (a `RequestHook::starting` hook), every folder a `.classpath` names is made again, and an entry whose folder can't be made is removed. The glue makes and announces the folders before its compile, not after, and writes entries only for folders that are there. A missing-library error on Coqo's own folders is not a row notice: what the glue can't do (a folder or `.classpath` it can't write, a Kotlin compile that failed in a module with no Kotlin classes yet) is said once on the Java row as "Kotlin classes not visible to Java: <reason>", and taken back once it works.
    - Measured through `coqod` on a generated reactor (`checklist_jvm_reactor`: 11 modules under nested aggregators, Java modules that use Kotlin ones, Kotlin only in tests, a Kotlin-only module, a module whose Kotlin compile fails), started cold, again, and after `mvn clean`. Before #819 the run after `mvn clean` had 12 "missing required library" errors on Coqo's folders and 10 "cannot be built"/"not built" errors (22 in all) for the 6 seconds the compile took; after it, none in all three runs.
    - Compile on save compiles only Kotlin (`-Dmaven.main.skip=true`, `-fn`, offline first): JDT LS compiles the Java, and the Kotlin compiler runs on any Java runtime. m2e's lifecycle mapping for `kotlin-maven-plugin` isn't set: its notes on the `pom.xml` are information only.
    - Measured through `coqod` on the fixture (`checklist_jvm_mixed`, JDT LS 1.63.0, kotlin-lsp 271.3588.0): all 36 cases pass, and a function added to an unsaved `.kt` file is found from Java in 0.5 s. A `.kt` save cleared Java's error in 16.2 s (Maven 14.7 s, JDT LS about 1.4 s) on a machine at load average about 25; the Maven command alone took 4.9 to 7.5 s there. That misses S1's 3.1 s, so making it faster is #717.
    - Gradle mixed projects (#718) and the hierarchies (#719) are follow-ups.
- **#451 (code navigation):** mixed Java and Kotlin is one experience. A picker or a results panel can mix `.java` and `.kt` locations. Results in class files are mapped to source, or shown read-only. The class→source map is cached so that p95 stays low.
- **PLAN:** §7.2, the §11 S1 row, the M6 roadmap and decision 7 in §13 are updated. Cross-language navigation is now required, and this design delivers it.
