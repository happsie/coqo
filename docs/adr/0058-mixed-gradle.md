# 58. Mixed Java and Kotlin in a Gradle project: an init script for JDT LS's import, and the glue compiling with `gradlew`

- **Status:** Accepted. Amends [ADR 0041](0041-jvm-mixed-navigation.md), whose glue was Maven only.
- **Date:** 2026-12-05
- **Issue:** #1003 (spike and implementation), epic #617. Checked by the JVM click matrix's Gradle twins (#970).

## Context

ADR 0041 makes JDT LS see a mixed Maven project's Kotlin as classes: Coqo copies the Kotlin compiler's classes out of `target/classes` and adds the copy to each module's `.classpath`, which m2e keeps. Gradle projects had none of this. In the JVM matrix's Gradle twins (the same sources as the Maven projects, Gradle 9.2.1, Kotlin DSL, `kotlin("jvm") 2.3.21`):

- Java and Kotlin alone, single- and multi-module, passed every click.
- Mixed projects passed 17 of 18. Java → Kotlin clicks landed only because the stitching's "not compiled yet" path asked kotlin-lsp.
- JDT LS published false errors on Java that uses Kotlin (`Cart cannot be resolved to a type`, `ItemKt cannot be resolved`), and Find References from a Java method missed its Java callers that go through Kotlin types.

Editing `.classpath` doesn't work for Gradle. JDT LS's Gradle import (Buildship) builds the classpath from Gradle's Eclipse model on every sync, so an edit is lost at the next one.

## Decision

1. **An init script, passed to JDT LS's import.** Coqo writes `coqo-kotlin-classes.gradle` into JDT LS's state folder under its data folder. It passes the script as `java.import.gradle.arguments: ["--init-script", <path>]`; JDT LS reads that setting as a list, so a path with spaces ("Application Support") stays one argument. For each project with the `org.jetbrains.kotlin.jvm` plugin, the script adds `build/classes/kotlin/main` (an exported library) and `build/classes/kotlin/test` (a library with the `test` attribute) to `eclipse.classpath` through `file.whenMerged`, and creates both folders. Buildship applies it on every sync, so the entries survive a re-import. Nothing is written into the project or `~/.gradle`, and a build from the terminal never runs the script.
2. **No copy.** The Kotlin Gradle plugin writes only Kotlin's classes to `build/classes/kotlin/*` (`javac` writes to `build/classes/java/*`), so JDT LS reads them where they are. The class-file-to-source mapping looks there as well as in Maven's copy folders.
3. **The glue compiles with Gradle.** When JDT LS is ready and a Kotlin project has no classes yet (a fresh clone), and again whenever a `.kt` file is saved, Coqo runs `gradlew -q --console=plain --continue --offline compileKotlin`, adding `compileTestKotlin` for tests. It runs this in the project root, falling back to `gradle` on `PATH`, and repeats online if the offline run lacked something. Selecting tasks by name covers every project without mapping folders to Gradle paths, and Gradle's up-to-date checks skip the projects nothing changed in. Coqo then tells JDT LS which class files were created, changed or deleted, as it does for Maven.
4. **A JDK for the build.** Gradle compiles the Java that Kotlin depends on, so it needs `javac`, not just a runtime. The build gets `JAVA_HOME`, else the first JDK Coqo finds, counting the ones it installed (#687). Gradle also gets the toolchain environment JDT LS's import has, so a `jvmToolchain(17)` build finds Coqo's JDKs. The Maven glue now finds Coqo's JDKs the same way.
5. **Workspaces imported before this.** JDT LS re-syncs a Gradle project it already knows only when a build file changes; deleting its file digests doesn't trigger a sync either (measured). So each project's state folder records the SHA-256 of the init script its workspace was imported with. When it differs (an older Coqo had no script) and the project has Kotlin, Coqo removes the JDT LS workspace before starting it, and the project is imported again, as on first open.
6. **Maven first.** A project root with Maven modules that have Kotlin keeps the Maven glue; only otherwise does a root with Kotlin Gradle projects get the Gradle glue.

## Measured

On Linux, through Coqo's UI with real JDT LS 1.63 and kotlin-lsp (`fixtures/jvm-matrix`, Gradle twins with a Java 17 toolchain):

| Project (Gradle) | Before | After |
|---|---|---|
| java-single, java-multi | 13/13, 13/13 | 13/13, 13/13 |
| kotlin-single, kotlin-multi | 11/11, 11/11 | 11/11, 11/11 |
| mixed-single, mixed-multi | 17/18, 17/18, with false errors | 19/19, 19/19, including "no errors in `Checkout.java`" |

The mixed Maven projects still pass 19/19, with the same new error check. A workspace imported without the script showed the false errors on reopening until rule 5 was added, then none.

## Not covered

- Android (`com.android.*`) and Kotlin Multiplatform projects: the script acts on `org.jetbrains.kotlin.jvm` only.
- A build folder moved from `build/` (`layout.buildDirectory`): neither the script nor the glue follows it.
- A Gradle that can't run on any JDK Coqo finds: the compile fails, and the Java row says which projects have no Kotlin classes, as with Maven.
