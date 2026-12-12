# Testing

Most Coqo tests are integration tests: a real `coqod` serves on a temporary
socket, a GPUI window renders the UI, and files change on a real disk. Every
one of those runs on its own threads and its own clock, so a test can only
know something happened by looking for it. These rules keep such tests
deterministic. A test that breaks one is a bug, even if it passes today.

## Wait on the state you assert

A test may assert only state it has waited for. The classic flake waits for
one thing and then asserts another:

```rust
ui.wait_for("the file on disk", |_| project.join("a.txt").exists());
assert_eq!(ui.selected(), Some("a.txt")); // the tree may not have caught up
```

The file exists before the tree lists it, so the assertion can run too soon.
On a loaded macOS runner it does. Wait on what you assert:

```rust
ui.wait_until(|ui| assert_eq!(ui.selected(), Some("a.txt")));
```

`test_support::wait_until(state, settle, check)` (crates/coqo) retries
`check` until it stops panicking, running `settle` (run the executor until
parked, render a frame) in between. After `TIMEOUT` it runs `check` once more
and lets that panic through, so the failure shows the assertion's own
`left`/`right`, not "timed out waiting for X". A UI test harness wraps it as
a method:

```rust
fn wait_until<R>(&mut self, check: impl FnMut(&mut Self) -> R) -> R {
    test_support::wait_until(self, Self::settle, check)
}
```

`check` only reads state. It may return a value, such as the row it found,
for the next step to use.

When the wait needs a boolean (`wait_for(what, |ui| ...)`), make the boolean
the whole condition the next assertions rely on, and make `what` say what was
seen on timeout. When an action has several effects (a file on disk, a tree
row, a selection, a toast), wait for the last one the test reads, or for each.

In the daemon's async tests, wait on the event that carries the change, such
as the next `buffer/changes` or `fs/changes` notification, or poll the state
with an `eventually` helper. Don't wait for "some event" and then read state
that a later event brings.

## Never sleep

`sleep` is not synchronisation. A test that sleeps "long enough" for
something to happen is wrong on a slower machine and wastes time on a faster
one. The only sleep allowed is the poll interval inside a wait helper.

If nothing observable tells the test that a thing happened, add something
(a notification, a status field, a `#[cfg(test)]` hook) rather than guessing
a delay. To test that something does *not* happen, make it observable too:
wait for a later event that would come after it, then assert it didn't.

## No retries, no longer timeouts

Don't retry a failing test, a failing step or a failing assertion, and don't
raise a timeout to make a flake go away. `TIMEOUT` (10 s) is already far
beyond what any correct wait needs. A wait that takes longer is waiting for
something that will never come: an event lost to a race, a watcher that
didn't start, a lock held by another test. Find that cause. Earlier flakes
were real product bugs often enough (#313, #324, #376) that a retry would
have shipped them.

## Files and watchers, especially on macOS

Watcher-driven tests (the tree, git status, buffers reloading from disk,
worktrees) are where most flakes have come from. On macOS the watcher is
FSEvents:

- **Events are coalesced and late.** Several writes to one path can arrive
  as one event, after a latency of tens of milliseconds or more. Don't count
  events, and don't expect one event per write.
- **Setup writes can arrive after the watch starts.** Files the fixture wrote
  before subscribing may still show up in the first batch (#165). Assert on
  the paths you care about, not on "nothing else changed".
- **Order isn't guaranteed across paths.** A rename can arrive as a delete
  and a create, in either order, or as a change to the parent folder.
- **A watch takes time to start.** A change made right after subscribing can
  land before the watch is live and be missed (#313). Wait until the watch is
  up (its first listing or status is in), or have the code reconcile once the
  watch starts.

So wait on the resulting state (the tree shows the row, the buffer has the
text), never on a count or a sequence of watcher events. Write files the way
the test means: write aside and rename (like `replace_file` in coqod's buffer
tests) unless the test is about half-written files.

## Isolate every test

- Each test makes its own `tempfile::tempdir()` for the project, the daemon's
  data, its runtime dir (socket and lock), its config and its trash. Never use
  a fixed path, the user's home, `~/.config`, the real trash or the real
  runtime dir. `test_support::TestDaemon` and `Fixture` already do this.
- Nothing is shared between tests through global state: no fixed ports, no
  process-wide environment variables (`std::env::set_var` races every other
  test in the binary), no shared SQLite file.
- Nothing from the network, and nothing that depends on what the machine
  has installed. A language server's needs are the classic trap: on a
  Maven project with no `mvn` on `PATH`, the daemon installs Maven from
  the internet before the server starts, so a test passed where `mvn` is
  installed (CI) and timed out elsewhere when the download was slow
  (#907). `Fixture` gives its daemon Maven as already installed. To check
  that a test binary is hermetic, run it with no network (Linux):
  `unshare -rn sh -c 'ip link set lo up && <test binary>'`.
- Release what you start. A daemon or watcher that outlives its test keeps an
  inotify instance, and enough of those make *other* tests' watchers fail
  (#313). `TempDir` and the test daemon must drop at the end of the test.
- Tests run in parallel (`--test-threads` defaults to the CPU count) and in
  any order. A test must pass alone, and alongside every other test.
- CI runs the tests with [nextest](https://nexte.st), one process per test;
  the stress workflow and most local runs use `cargo test`, many tests per
  process. A test must pass both ways.

## Running tests quickly

Build and run only what you changed, then let CI run the rest:

```sh
nice -n 19 cargo test -p coqo --bin coqo skeleton::   # the UI tests, one module
nice -n 19 cargo test -p coqod --test it lifecycle::  # coqod's integration tests, one module
nice -n 19 cargo test -p coqo-ui --lib fold_tests     # a library's unit tests
nice -n 19 cargo clippy -p coqo --all-targets         # lint only the crate you changed
```

`-p` builds that crate's tests and nothing else. Don't build or test
`--workspace` locally while you iterate; CI does that on every PR.

- **The UI tests** are in the `coqo` binary crate, and its module names
  (`skeleton::`, `files::`, `diff::tests::view::`) are good filters. Pass
  `--bin coqo`: without it, cargo also builds the app itself for
  `tests/version.rs`, which compiles the 130k-line crate a second time.
- **coqod's integration tests** are one test binary, `it`
  (`crates/coqod/tests/it/`), with a module per area: `lifecycle`, `lsp`,
  `security`, `mcp` and so on. Each file used to be a binary of its own, and
  each linked the whole daemon. `code_hosts_logs` and `secrets_logs` stay
  separate because they install the process-wide log subscriber, and so does
  the opt-in `real_servers`.

To run everything the way CI does, use nextest:

```sh
cargo install cargo-nextest --locked        # once; or a prebuilt binary from nexte.st
nice -n 19 cargo nextest run --workspace    # every crate's tests, side by side
nice -n 19 cargo test --workspace --doc     # nextest doesn't run doctests
```

nextest runs the tests of all crates at once, where `cargo test` runs one
test binary after another. On a busy 12-core machine the whole suite took
23 s that way, against 33 s with `cargo test`. Its settings are in
`.config/nextest.toml`, and they are the CI's:

- no retries;
- a test still running after 3 minutes is stopped and fails;
- the tests with a wall-clock budget that used to run in a small binary of
  their own (`coqo-anchors::perf`, `coqo-buffers::latency`,
  `coqo-storage::replay_budget`, and the LSP manager's overhead test) run
  alone.

Builds:

- Dev and test builds keep line tables only, and dependencies no debug info
  (`Cargo.toml`). Panics and backtraces still show file and line. Full debug
  info was about 80% of every binary and most of a target folder's size. To
  inspect variables in a debugger, build with `CARGO_PROFILE_DEV_DEBUG=full`.
- `crates/workspace-hack` (generated by
  [cargo-hakari](https://docs.rs/cargo-hakari), `.config/hakari.toml`) turns
  on the same dependency features for every crate. Without it, cargo picked
  features from the packages each command builds, so `cargo test -p coqod`
  after a `--workspace` build compiled tokio and everything above it again:
  about a minute and 25 GB for each switch. After adding or changing a
  dependency, run `cargo hakari generate && cargo hakari manage-deps`
  (`cargo install cargo-hakari --locked` once); CI fails if you forget. A
  new crate also needs `use coqo_workspace_hack as _;` in its `lib.rs` or
  `main.rs`, or cargo warns that the dependency is unused.
- `cargo test -p coqo` builds coqod with `coqo-updater/loopback-http` and
  every crate asks for proptest the way GPUI does (`[workspace.dependencies]`),
  for the same reason: one feature set for Coqo's own crates too, which
  hakari doesn't cover.
- Cargo never deletes old builds: every change and rebase leaves another copy
  of each binary in `target/`. When a target folder grows, `cargo clean` it,
  or remove a worktree with its `target/` once its PR has merged.
- Dependencies are built with `opt-level = 1` in dev and test builds
  (`Cargo.toml`). The UI tests spend most of their time in GPUI, tree-sitter
  and SQLite, and at `-O0` the suite needed 3.9 times the CPU. The first build
  after a dependency changes is slower; after that, nothing is.
- Linux already links with `rust-lld`, the default since Rust 1.90. mold
  links the largest test binary in 0.75 s instead of 1.3 s, which isn't
  worth setting up, so neither CI nor this repository uses it.
- A shared compiler cache helps when you have several worktrees: install
  [sccache](https://github.com/mozilla/sccache) and set
  `build.rustc-wrapper = "sccache"` in your own `~/.cargo/config.toml`. The
  repository has no `.cargo/config.toml`, because nothing in one would suit
  every machine.
- On a shared or busy machine, `nice -n 19` and `CARGO_BUILD_JOBS` keep a
  build from starving everything else.

## Real language servers

`crates/lsp-client/tests/<language>.rs` run a real server against a fixture.
They **skip** (pass, printing why) when the server is missing, so CI, which
has none, runs them as no-ops. Run them on a machine that has the server,
with `--nocapture` for their timings, and `nice` the build.

No CI job installs language servers ([ADR 0049](adr/0049-language-servers-defaults-and-layering.md)).
A PR that changes a language checks it against the real server, with these
tests and in the running app, and lists each check in the PR with the
server's version. The maintainer's manual test is the acceptance gate.

### The smoke suite: every server the way the user gets there (#516)

`crates/coqod/tests/real_servers.rs` runs one test per server: kotlin-lsp,
JDT LS, rust-analyzer, vtsls, gopls and Phpactor. Each test does what the
user does:

1. A real `coqod` opens a copy of a repository fixture.
2. The bolt switches the language on, which installs Coqo's pinned server if
   it is missing.
3. The row must reach `ready` within the budget, with no message.
4. Definition and references on a known symbol must find something.

The tests are `#[ignore]` and opt-in, because they download servers and the
fixtures' dependencies:

```sh
COQO_REAL_SERVERS=1 \
COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
COQO_SMOKE_BUDGET=<seconds to reach ready, install included; default 600> \
  nice -n 19 cargo test -p coqod --test real_servers -- --ignored --nocapture --test-threads=1
```

- Each test prints one `SMOKE <server> ready in …; definition: … in …;
  references: … in …` line. Paste those lines into the PR.
- A server that can't run on the machine fails and names the reason in the
  row's own words: "needs PHP 8 or newer", "rustup could not choose a
  version of cargo". The suite doesn't skip it. Install what the row asks
  for, or leave that server out of the run by its test name (`smoke_gopls`).
- The daemon uses the test's `PATH`, not the login shell's, so a server
  that is already on `PATH` is found before Coqo's own install.
- The daemon's log is `<data>/smoke-<server>.log`, and each server's own
  log (stderr and LSP messages) is under `<data>/lsp-logs/<server>/`. Both
  stay after the run.

### The code graph with each server (#1264)

`graph_*` in the same binary (`crates/coqod/tests/real_servers/change_map.rs`)
check the change map's merge with a real server: per language, a small
project with a call through a typed receiver that the symbol index misses.
The map of the called method has no such caller with the language off, and
has it, certain and from the server, once the bolt turns it on and its row
is ready. Each prints one `GRAPH <server> …` line. `graph_intelephense`
needs `COQO_CHECKLIST_INTELEPHENSE`, as the PHP checklist does.

```sh
COQO_REAL_SERVERS=1 \
  nice -n 19 cargo test -p coqod --test real_servers graph_ -- --ignored --nocapture --test-threads=1
```

### A language's real-server checklist (#621)

The language issues of #617 share one checklist. For Java (JDT LS) it is
scripted twice, both opt-in like the smoke suite:

- **Through the daemon:** `checklist_jdtls`, in `real_servers.rs`, does
  what the UI asks for, on a copy of a project: the bolt installs and starts
  the server under *Automatic*, then outline, workspace symbols, definition
  into the project, a library jar and the JDK, hover, references,
  implementation, completion, signature help, diagnostics on unsaved text
  and their clearing, format, and a crash (`SIGKILL`) with unsaved text. It
  prints a `CHECK <item>: pass|FAIL — <what it saw>` line per item, for the
  PR. `checklist_jdtls_failures` checks that a broken `pom.xml` and a Java
  too old to run JDT LS end visibly, saying what to do.

  ```sh
  COQO_REAL_SERVERS=1 \
  COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
  COQO_CHECKLIST_PROJECT=<a Maven or Gradle project; default fixtures/checkout-service> \
  COQO_CHECKLIST_FILE=<a Java file in it> \
  COQO_CHECKLIST_SETTINGS=<more settings.toml, such as [lsp.jdtls] options> \
    nice -n 19 cargo test -p coqod --test real_servers checklist_jdtls -- --ignored --nocapture --test-threads=1
  ```

- **Through the UI:** `jdtls_in_the_ui` (`crates/coqo/src/real_jdtls_tests.rs`)
  runs the shell with a real `coqod` and JDT LS on the checkout-service
  fixture: the bolt's row until *Ready*, the outline, hover, definition into
  the project, the JDK and a jar (read-only tabs), references,
  implementation, diagnostics while typing, and format on save. It uses
  Coqo's own install (`COQO_TEST_JDTLS` to name another).

  ```sh
  COQO_REAL_SERVERS=1 nice -n 19 cargo test -p coqo -- --ignored jdtls_in_the_ui --nocapture
  ```

### Ctrl/Cmd+click the way a hand does it (#785)

`jvm_click_in_the_ui` (`crates/coqo/src/real_jvm_click_tests.rs`) runs the
shell with a real `coqod` on any Java, Kotlin or TypeScript project. It turns the
language on through the bolt's own switch, waits for *Ready*, and then, for
each word given, rests the pointer on it, presses the modifier and clicks
without moving. Each click prints a `CLICK` line with where it landed, and
the test fails when a click shows nothing at all. The other UI tests call
`navigate` directly or move the pointer with the modifier held, and #785
hid between the two.

```sh
COQO_REAL_SERVERS=1 \
COQO_CLICK_DATA=<a folder that keeps installed servers and JDKs between runs> \
COQO_CLICK_PROJECT=<a Java, Kotlin or TypeScript project> \
COQO_CLICK_LANG=java|kotlin|typescript \
COQO_CLICK_FILE=<a file in it, relative> \
COQO_CLICK_AT='<text to click>@<chars into it>;…' \
  nice -n 19 cargo test -p coqo --bin coqo -- --ignored jvm_click_in_the_ui --nocapture
```

`COQO_CLICK_MOVING=1` moves the pointer with the modifier held instead.
`COQO_CLICK_SETTLE=1` waits until the server has loaded the file's project
before clicking. A click written `>text@n` clicks in the read-only tab the previous click
opened (a library's sources, #949).
`COQO_CLICK_EARLY=1` clicks as soon as the server is loading the project
instead of waiting for *Ready* (ADR 0056); a test's timers don't run, so
there a click the loading server leaves unanswered shows nothing rather
than the index's answer after 3 s. `COQO_CLICK_LANG` takes any bolt
language (`rust`, `go`, `python` too).
`COQO_CLICK_IDLE=<seconds>` prints the bolt's row for that
long first, which shows a server that keeps crashing (#825: on VS Code's own
`src`, tsserver ran out of a 4 GB heap every 25 s).

### The JVM click matrix (#970)

`jvm_matrix_in_the_ui`, in the same file, turns several languages on at once
and checks every click against where it must land. `fixtures/jvm-matrix/`
holds six generated Maven projects (Java, Kotlin and mixed, single- and
multi-module), their Gradle twins (#1003) and a copy of `checkout-service`,
and each one's clicks: Java ↔ Java, Kotlin ↔ Kotlin and Java ↔ Kotlin both
ways, across modules, into a jar, the JDK and the Kotlin stdlib,
implementations and references. Mixed projects also check that Java using
Kotlin shows no errors (`clean`).

```sh
fixtures/jvm-matrix/run.sh mixed-multi java,kotlin   # one project
fixtures/jvm-matrix/run-all.sh                       # all thirteen
```

Each run starts from a fresh data folder, so Coqo installs JDT LS,
kotlin-lsp and a JDK itself; `COQO_MATRIX_DATA=<folder>` keeps them between
runs. The Gradle twins need a Gradle once, for their wrapper
(`COQO_GRADLE` or `gradle` on `PATH`). The `JVM matrix` workflow runs all
thirteen on Linux and macOS, nightly, by hand, and on pull requests that
change the matrix or the JVM glue. See `fixtures/jvm-matrix/README.md`.

`ts_click_in_the_ui`, in the same file, needs no project. It writes a small
TypeScript monorepo with a relative import, a `paths` alias, a workspace
package, a `.tsx` component and a package's typings in `node_modules`. Then
it checks that each click lands on the definition:

```sh
COQO_REAL_SERVERS=1 COQO_CLICK_DATA=<a folder that keeps vtsls> \
  nice -n 19 cargo test -p coqo --bin coqo -- --ignored ts_click_in_the_ui --nocapture
```

### Kotlin's checklist through the daemon (#82)

`kotlin_checklist_maven` and `kotlin_checklist_gradle`, in the same file,
walk #82's real-server checklist through `coqod`, the way the UI asks: the
bolt turns Kotlin on (installing kotlin-lsp if missing), then hover,
definition (in the project, into the Kotlin standard library, a JAR and the
JDK, with their text), references, implementation, outline, workspace
symbols, completion, signature help, an error in an unsaved buffer that
shows and clears, format document, and a killed server that comes back with
the unsaved text. Each item prints a `CHECK <item>: PASS|FAIL …` line for
the PR. `kotlin_failed_import_is_said` checks that a Maven import that fails
ends ready with a notice that says so.

```sh
COQO_REAL_SERVERS=1 \
COQO_KOTLIN_GRADLE_PROJECT=<a shallow clone of sksamuel/hoplite, for the Gradle run> \
  nice -n 19 cargo test -p coqod --test real_servers kotlin_ -- --ignored --nocapture --test-threads=1
```

- The Maven run uses `fixtures/checkout-service`. Clone the Gradle project
  outside the repository; its first import downloads Gradle, a JDK 11
  toolchain and its dependencies, and takes about ten minutes.
- `crates/lsp-client/tests/kotlin.rs` checks kotlin-lsp itself, without the
  daemon. It finds Coqo's own install (the bolt's), or
  `COQO_TEST_KOTLIN_LSP`.

### TypeScript's checklist (#625)

`web::checklist_vtsls` (`crates/coqod/tests/real_servers/web.rs`) runs
#625's real-server checklist through the routes the UI calls: the bolt
installs vtsls and its companions, then startup, ESLint beside vtsls,
outline, workspace and palette symbols, definition (in the project, on a
JSX tag, into `node_modules` typings), hover, references, implementation,
completion, signature help, diagnostics of vtsls and ESLint on unsaved text
and after the fix, a file outside every `tsconfig`, `.js`/`.mjs`/`.cjs`/`.jsx`
files, format, and a crash with unsaved text. It prints a `CHECK` line per
item and fails naming the failed ones. `web::checklist_vtsls_without_node`
checks that, without Node.js, the row says to install it, before vtsls is
installed and after.

```sh
COQO_REAL_SERVERS=1 \
COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
COQO_CHECKLIST_PROJECT=<a TypeScript project with its packages installed; default: a copy of fixtures/web-storefront, npm ci'd> \
COQO_CHECKLIST_FILE=<a .tsx or .ts file in it; default src/App.tsx> \
  nice -n 19 cargo test -p coqod --test real_servers web:: -- --ignored --nocapture --test-threads=1
```

- A project of your own is checked in place: only unsaved edits, and
  scratch files named `coqo-625-loose*` at its root, which it removes.
- Each daemon gets a fresh data folder, linked to `COQO_SMOKE_DATA_DIR`'s
  `language-servers` and `lsp-logs`, so no unsaved buffer or bolt switch of
  an earlier run comes back.

### Mixed Java and Kotlin through the daemon (#83)

`checklist_jvm_mixed`, in the same file, turns Java and Kotlin on in one
copy of `fixtures/checkout-service` and checks, through `coqod`'s routes:
routing (`.java` to JDT LS, `.kt` to kotlin-lsp), the classpath glue (the
Kotlin classes reach JDT LS, and Java that uses Kotlin has no errors), ADR
0041's navigation cases in both directions (definition, references,
implementation, workspace symbols), a new Kotlin function that Java
navigates to before any compile, and compile on save (the time from the
`.kt` save until Java's error clears, against S1's 3.1 s). It prints a
`CHECK` line per item.

```sh
COQO_REAL_SERVERS=1 \
COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
  nice -n 19 cargo test -p coqod --test real_servers checklist_jvm_mixed -- --ignored --nocapture --test-threads=1
```

- It needs Maven: the fixture's `mvnw` downloads it once.
- Java test sources compile with `javac`, so `JAVA_HOME` should be a
  JDK (with `lib/ct.sym`). On a machine with only a JRE, JDT LS can't build
  the project either (#537), and the checks after the glue fail.
- The stitching itself is unit-tested in `coqo_lsp_client::lang::jvm`
  (class files, `.classpath` entries, Kotlin declarations, compile
  arguments) and through the mock in `crates/lsp-client/tests/manager.rs`.

`checklist_jvm_reactor` (`real_servers/jvm_reactor.rs`, #819) checks the
classpath glue on a larger reactor it generates: 11 modules under nested
aggregators, Java modules that use Kotlin ones, a module with Kotlin only in
its tests, a Kotlin-only module, and a module whose Kotlin compile fails. It
starts the project three times through `coqod`: cold, again, and after
`mvn clean` (every `target/` removed, the `.classpath` entries kept). Each
time no module may get a build path error from Coqo's class folders (read
from JDT LS's log), Java that uses Kotlin must have no errors, and
Java→Kotlin and Java→Java definitions must work. It uses the fixture's
Maven wrapper and dependencies, so run `checklist_jvm_mixed` once first.

```sh
COQO_REAL_SERVERS=1 \
COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
  nice -n 19 cargo test -p coqod --test real_servers checklist_jvm_reactor -- --ignored --nocapture --test-threads=1
```

### Rust's checklist through the daemon (#623)

`checklist_rust_analyzer` walks the same checklist as `checklist_jdtls`
through the daemon on a Cargo project: install or find the server, one
instance at the workspace root, *Indexing* (build scripts and proc macros
included) until *Ready*, then the same items, with definition into the
project, `std` and a registry crate (checked only when `Cargo.lock` has
one). `checklist_rust_analyzer_failures` checks that no Rust toolchain, a
Rust without `rust-src` that rustup doesn't manage, and a broken
`Cargo.toml` each end with a notice saying what to do. Clone a real
workspace with build scripts and proc macros (ripgrep is a good size) into
a scratch folder outside the repo to check it too.

```sh
COQO_REAL_SERVERS=1 \
COQO_CHECKLIST_PROJECT=<a Cargo project; default fixtures/rust-workspace> \
COQO_CHECKLIST_FILE=<a Rust file in it> \
  nice -n 19 cargo test -p coqod --test real_servers checklist_rust_analyzer -- --ignored --nocapture --test-threads=1

### Go's checklist through the daemon (#622)

The same checklist for gopls is in `real_servers/go.rs`. It prints `CHECK <project> <item>: PASS|FAIL …`:

- `go_checklist_fixture` runs on `fixtures/go-service`.
- `go_checklist_workspace` runs on a `go.work` of 18 modules: a shallow clone of getsentry/sentry-go,
  outside the repo. It covers definitions across modules, into the
  standard library and into the module cache.
- `go_checklist_vendored` runs on a copy of that clone after `go work vendor`.
- `go_load_error_is_said`, `go_excluded_file_is_said` and
  `go_missing_go_is_said` check that a `go.mod` that doesn't parse, a file
  its build tags leave out and a machine with no Go end visibly.

```sh
git clone --depth 1 https://github.com/getsentry/sentry-go <scratch>/sentry-go
COQO_REAL_SERVERS=1 \
COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
COQO_GO_WORK_PROJECT=<scratch>/sentry-go \
  nice -n 19 cargo test -p coqod --test real_servers go:: -- --ignored --nocapture --test-threads=1
```


### A machine without a JDK (#687)

Java and Kotlin must work with nothing installed by hand: Coqo installs a
JDK 25 for JDT LS, the build's toolchain JDKs and Maven as managed runtimes
(ADR 0045). Check it with the checklists above on a **fresh data folder**,
with `JAVA_HOME` unset and no JDK on `PATH`. A Java *runtime* may stay (a
JRE without `javac` doesn't qualify, which is the case to check, #659):

```sh
env -u JAVA_HOME PATH=<PATH without any JDK's bin> \
COQO_REAL_SERVERS=1 COQO_SMOKE_DATA_DIR=<an empty folder> \
COQO_CHECKLIST_PROJECT=<a clone of spring-projects/spring-petclinic> \
COQO_CHECKLIST_FILE=src/main/java/org/springframework/samples/petclinic/owner/OwnerController.java \
  nice -n 19 cargo test -p coqod --test real_servers checklist_jdtls -- --ignored --nocapture --test-threads=1
```

For Kotlin, the same with `kotlin_checklist_maven` (checkout-service) and
`kotlin_checklist_toolchain`, which needs
`COQO_KOTLIN_TOOLCHAIN_PROJECT=<a clone of spring-petclinic/spring-petclinic-kotlin>`
(a `build.gradle.kts` with `jvmToolchain(17)`).

Then look under `<data>/runtimes/`: `jdk/25` (JDT LS's), `jdk/17`
(petclinic's `JavaLanguageVersion.of(17)`), and for a Maven project without
`mvnw` under kotlin-lsp, `maven/3.10.2`. The row said "installing JDK 25 …%"
meanwhile; the log (`<data>/checklist-jdtls.log`) has "installed a runtime"
lines. Unit tests cover the rest without the network: a corrupted download
refused (`a_corrupted_runtime_download_is_refused_and_leaves_nothing`), the
user's JDK winning (`the_users_jdk_wins_then_coqos`), an official Gradle
wrapper recorded and an unknown one asking
(`an_official_wrapper_is_recorded_and_another_is_not`,
`an_unknown_gradle_wrapper_asks_and_an_official_one_is_trusted`).

### A machine without Node.js, uv, Python or Go (#688)

TypeScript and the web servers, Python and Go must work with nothing
installed by hand: Coqo installs Node.js, uv (which fetches a Python) and Go
as managed runtimes (ADR 0045). Two checks, each on a fresh data folder:

```sh
# The real pinned runtimes and vtsls, pyright, basedpyright and gopls,
# installed on a PATH with only `env` and `sh`.
mkdir -p <an empty folder>
COQO_REAL_RUNTIMES=<that folder> \
  nice -n 19 cargo test -p coqod --lib real_runtimes_install -- --ignored --nocapture
# TypeScript reaches Ready on a PATH without Node.js, before and after vtsls
# is installed.
COQO_REAL_SERVERS=1 COQO_SMOKE_DATA_DIR=<an empty folder> \
  nice -n 19 cargo test -p coqod --test real_servers checklist_vtsls_without_node -- --ignored --nocapture
```

Then look under `<data>/runtimes/`: `node/26`, `uv/0.13.12`, `go/1.27.4`,
and the Python uv fetched in `.uv-python/`. Unit tests cover the rest
without the network (`an_npm_server_without_node_installs_coqos_node_first`,
`a_go_server_without_go_installs_coqos_go_first`,
`a_python_server_without_uv_or_python_installs_coqos_uv`, and
`the_users_node_wins_else_coqos_goes_first_on_path` in `coqo-lsp-client`).

### Accuracy of navigation without a server (#574)

`accuracy_jvm`, in the same file, measures how often the index's go to
definition (`symbols/definitionAt`) lands where JDT LS or kotlin-lsp do. It
samples call, member and type sites in a Java/Kotlin project with a fixed
seed, then prints the overall top-1, a breakdown by case and by kind of
site, the request latency, and every miss. The results are recorded in
[ADR 0043](adr/0043-workspace-symbol-index.md).

```sh
COQO_REAL_SERVERS=1 \
COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
COQO_ACCURACY_PROJECT=<a project; default fixtures/checkout-service> \
COQO_ACCURACY_SAMPLE=<sites; default 300> \
  nice -n 19 cargo test -p coqod --test real_servers accuracy_jvm -- --ignored --nocapture --test-threads=1
```

- Clone an open-source project to measure into a scratch folder outside
  the repo, at test time. Never vendor it.
- To compare with an older daemon, set `COQO_ACCURACY_COQOD` to its binary.
- Its speed in-process, in release, is `resolve_definitions_in_a_project`
  in `crates/symbols/tests/bench.rs` (`COQO_BENCH_PROJECT`, `COQO_BENCH_SITES`):
  `cargo test --release -p coqo-symbols --test bench -- --ignored --nocapture`.

### Python's checklist (#628)

`python_checklist_fixture` and `python_checklist_project`, in
`crates/coqod/tests/real_servers/python.rs`, run issue #628's checklist
through `coqod`, as the UI asks it: the bolt installs basedpyright and Ruff,
then hover, navigation into the project, its `.venv` and the standard
library, references, implementation, symbols, completion, signature help,
diagnostics (basedpyright's and Ruff's), Ruff's formatting and a crash with
unsaved text. Each prints `CHECK <item>: PASS|FAIL …` lines for the PR. They
need uv, which makes the project's `.venv`. pyright has no implementation
provider, so that item says `N/A` on pyright.

```sh
git clone --depth 1 https://github.com/encode/httpx <scratch>/httpx
COQO_REAL_SERVERS=1 \
COQO_SMOKE_DATA_DIR=<a folder to keep installed servers in, optional> \
COQO_PYTHON_PROJECT=<scratch>/httpx \
COQO_PYTHON_SERVER=<pyright, to check pyright instead; optional> \
  nice -n 19 cargo test -p coqod --test real_servers python_checklist -- --ignored --nocapture --test-threads=1
```

`crates/lsp-client/tests/python.rs` checks the servers directly, with
`COQO_TEST_BASEDPYRIGHT`, `COQO_TEST_PYRIGHT` and `COQO_TEST_RUFF` (Coqo's
installs under `<data>/language-servers/` work).

### JetBrains' IntelliJ server (Java and Kotlin, #460)

The server is licensed to the user, and Coqo never accepts its EULA or
activates it ([ADR 0047](adr/0047-intellij-server-for-jvm.md)). Set it up
first in JetBrains' own flow, on the machine that runs the suite:

1. Install "Java and Kotlin by IntelliJ IDEA" (`JetBrains.intellij-server`)
   in VS Code, open any Maven project, accept the EULA and activate a license
   (IntelliJ IDEA Ultimate, All Products Pack, or the trial). Or use the
   server's own command: `<server>/bin/intellij-server license status`, then
   `license login`.
2. Find its launcher:
   `ls -d ~/.vscode/extensions/jetbrains.intellij-server-*/server/bin/intellij-server`.
3. Run the suite, one test at a time (each imports a project):

   ```sh
   COQO_TEST_INTELLIJ_SERVER=<that path> \
   COQO_TEST_JAVA_HOME=<a JDK 21 or later, optional> \
     nice -n 19 cargo test -p coqo-lsp-client --test intellij -- --nocapture --test-threads=1
   ```

- `s1_mixed_cases` runs spike S1's 36 cases on `fixtures/checkout-service`
  and prints a `PASS`/`FAIL` line per case and a total. It fails naming every
  case that didn't pass.
- `java_only_project` and `kotlin_only_project` check definition (into the
  JDK or the standard library too), references, completion and an error in
  the buffer on a small project of one language.
- Each checks that the running server got none of the licensing flags.
- If the server isn't activated, each test prints `skipped: the server is not
  activated. It says: …`, with the server's own words. Activate it and run
  again.
- The first import downloads the fixture's Maven dependencies, so it needs
  network access, and it can take a few minutes.

Paste the scoreboard into #460 (or the PR), and ADR 0047 records it.

## The Home orchestrator with the real Claude Code (#994)

`home_real_claude` in coqod's `it` binary runs ADR 0057's whole loop against the user's own, signed-in Claude Code: a parent chat in Home starts one child in a new worktree of a project, the child writes a file there, the daemon wakes the parent with a note, and the parent reports the file in the turn the note started. The test plays the UI (it allows the start card, the worktree and the file write, and rejects shell commands) and fails if the parent waited with `await_agent` instead of being woken. It spends real usage, so it is `#[ignore]`d:

```sh
ANTHROPIC_MODEL=sonnet nice -n 19 cargo test -p coqod --test it home_real_claude -- --ignored --nocapture
```

It needs what the chat needs: `claude` on `PATH`, Node.js 22 or newer, and the Claude ACP adapter in Coqo's data directory (or `COQO_REAL_CLAUDE_ADAPTER`), which it copies to its own data directory. Without the adapter it prints why and passes. It reads nothing of the user's Claude Code configuration. Its deadline is 15 minutes, for two real agents' turns, not for a flake: a run that fails on time prints the daemon's log.

## A Codex chat with the real Codex CLI (#1092)

`real_codex` in coqod's `it` binary runs a Codex chat against the user's own Codex CLI, through a real `coqod`, the Codex ACP adapter and the real `coqo-editor` MCP server ([ADR 0060](adr/0060-codex-integration.md)). It is `#[ignore]`d and opt-in, like the real-server tests. It prints `CHECK <item>: PASS|FAIL|SKIP …` lines and fails on any `FAIL`.

- **Without the model** (`COQO_REAL_CODEX=1`): `codex` is found, the adapter is there, a session starts, and its modes, options, commands and billing source arrive (kind, label and plan only). The adapter is copied from `COQO_REAL_CODEX_ADAPTER` or from Coqo's data directory (the chat's install button); otherwise the test installs it with npm into its own temporary data directory, which needs the network.
- **Signed out:** `CHECK signed-out: PASS` and `CHECK session: SKIP Codex is signed out. Run `codex login` …`. The test never signs in: run `codex login` yourself.
- **One small turn** (`COQO_REAL_CODEX_PROMPT=1` too; it uses your plan or API key): in `read-only` mode, a streamed answer, a file edit with its diff behind a permission request, a command with its output, a `coqo-editor` tool call counted as Coqo's; then the daemon restarts and a follow-up shows the session resumed with its context.
- Without `COQO_REAL_CODEX`, or without `codex`, it passes with a `SKIP` line.

It needs what the chat needs: `codex` on `PATH`, signed in, and Node.js 20 or newer with npm. It reads and changes nothing of your Codex configuration.

```sh
COQO_REAL_CODEX=1 COQO_REAL_CODEX_PROMPT=1 \
  nice -n 19 cargo test -p coqod --test it real_codex -- --ignored --nocapture
```

## How fast a workspace loads (#608)

`measure_workspace_load` in `crates/coqo/src/workspace_load_tests.rs`
opens a project in a UI against a real `coqod` served in-process, and
prints when the workspace became current, when the tree showed rows and
when git status arrived, for: opening a new folder, relaunching the UI on a
running daemon, relaunching both, and switching in the rail. A switch back
shows the kept tree and status at once (#649), so it also prints when they
were listed and loaded again. `measure_round_trips_during_first_index_build`
times `git/status` and `fs/list` while a daemon builds a project's first
file and symbol index, and after. Both are `#[ignore]`d, and they only
measure; the CI tests beside them, `shows_the_tree_before_the_daemon_watches_it`
and `switching_back_shows_the_kept_tree_and_git_status`, guard the fast
paths without a clock: the second holds every `fs/list` and `git/status` in
the daemon while it switches back.

```sh
COQO_PERF_PROJECT=<a large repository, e.g. a shallow clone of the Linux kernel> \
COQO_TIMING=1 \
  nice -n 19 cargo test --release -p coqo workspace_load_tests::measure -- --ignored --nocapture --test-threads=1
```

The machine's load moves these numbers a lot: run each a few times and
compare medians, old and new builds taking turns.

- `COQO_TIMING=1` makes the UI print every request's and subscription's
  round trip (`coqo timing: fs/changes 892.9 ms`), in the tests and in the
  app.
- In the daemon, `COQO_LOG=coqo_protocol::timing=debug` logs how long each
  call took; a call over a second is logged at `info` anyway, as
  `slow call`.

## A flake is a bug

A test that fails and then passes on rerun is flaky, and a flaky test is a
bug, in the test or in the product. The first time you see one:

1. Open an issue, "Flaky on <OS> CI: <test path>", with the run link and the
   panic, or comment on the open one. Do this even if a rerun went green.
2. Find the root cause. Reproduce under load: run the test's module 30 times
   with a niced build running alongside (`--test-threads=4`).
3. Fix the cause. Not a sleep, a retry or a longer timeout.
4. Done means 30 runs in a row under load, and two green macOS CI reruns.

The nightly [stress workflow](../.github/workflows/stress.yml) runs the whole
suite several times on Linux and macOS and files these issues itself, with the
label `flaky`. Run it by hand with
`gh workflow run stress.yml -R happsie/coqo -f runs=10`.
