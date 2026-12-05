# 45. Language server installs: pinned upstream releases, verified, under the data folder, the user's own always first

- **Status:** Accepted. Amended 2026-12-02 by #628: the **Pip** recipe (Python servers in a virtualenv of Coqo's own).
- **Date:** 2026-11-29
- **Amended:** 2026-12-02 by #687: managed runtimes (a JDK, Maven), Gradle toolchain JDKs, Gradle wrapper trust.
- **Amended:** 2026-12-02 by #688: Node.js, uv (and the Python it fetches) and Go as managed runtimes, so npm, Python and Go servers need nothing installed by hand.
- **Issue:** #452 (Epic #39). Builds on [ADR 0042](0042-lsp-client.md) (resolution and the managed layout) and [ADR 0044](0044-bolt-intellisense-service.md) (the `ServerInstaller` seam).

## Context

The maintainer wants a language to work as soon as it is turned on: "it would be nice if coqo handles installing servers required if you enable that lsp in settings." No terminal, no `PATH` setup. Installing means fetching and then running someone else's executable, so the trust model has to be explicit: what Coqo fetches, from whom, how it knows the bytes are the right ones, where they go, and what the user agreed to.

## Decision

### Consent

Turning a language on (Settings → Intellisense, or the ⚡ bolt) is the consent to install its server when none is found, and so is **Install** on Settings → Language servers. Nothing is fetched before that. Before the first install, the Language servers page says what is fetched, from where and how big: "Install downloads kotlin-server-271.3588.0.tar.gz (358 MB) from https://download.jetbrains.com/…, checked against its pinned SHA-256." Updates are offered, never applied by themselves.

### The user's own server always wins

Resolution stays ADR 0042's: the user's `lsp.<id>.command`, then the project's own copy (`node_modules/.bin`, `vendor/bin`; #487), then `PATH` (and a probe such as `rustup which`), then Coqo's managed copy. The page shows which one runs and labels it **Yours** (with its path), **In the project** (the window's workspace) or **Managed**. Remove only ever deletes Coqo's copies.

**Unless it has expired** (#817). JetBrains' preview builds stop working on a date. An old kotlin-lsp, for example from Homebrew on `PATH`, prints "This build of kotlin-server has expired." on stderr and exits with code 7. Coqo never restarts a copy that says this. It remembers the program as expired until its file changes, and skips it to resolve the next copy, usually Coqo's managed one. If no other copy is found, Coqo installs its own copy the same way as for a missing server. The bolt tooltip and this page say which copy runs and why the other was skipped. A copy named by `lsp.<id>.command` is never replaced behind the user's back. Coqo's own install is not replaced either, since installing again would fetch the same build. Neither is run: the row says it has expired and what to do.

### Where

Only under `<data>/language-servers/<id>/<version>/`: never system-wide, never on `PATH` or in `~/.local/bin`, never with sudo. `coqo_lsp_client::managed` owns the layout:

```text
<data>/language-servers/<id>/
  <version>/     a finished install; at most two are kept (in use, and one to roll back to)
  current        the version in use, one line, written through a rename
  .staging-*     an install in progress; never a version, never used
  .trash-*       a folder being deleted
```

The managed program is the one `current` names, else the pinned version, else the newest installed. Names starting with `.` are never versions, so a half-finished install can't be picked up.

### How each recipe runs

| Recipe | What runs | Integrity |
|---|---|---|
| **Archive** (JDT LS, kotlin-lsp, phpactor, rust-analyzer) | Coqo downloads it with the updater's HTTPS client: `https` only (plain `http` exists only behind the `loopback-http` test feature, and only for loopback hosts), redirects only to `https`, only a `User-Agent`, no cookies or tokens. The body is capped at the pinned size. | The SHA-256 pinned in the registry, copied from the upstream's own published checksum, is compared **before anything is unpacked**. A mismatch is refused ("does not match the checksum Coqo pins … refused, nothing was installed") and the staging folder is deleted. An asset without a pinned checksum is never fetched. |
| **Npm** (vtsls) | The user's own `npm install --prefix <staging> --ignore-scripts --no-audit --no-fund <package>@<version>`, with their npm configuration (registry, proxy). | npm's lockfile integrity (`sha512` from the registry). **No install scripts run**: none of the pinned servers has a `preinstall`, `install`, `postinstall` or `prepare` script (checked for vtsls 0.3.0), so there is no exception. |
| **GoInstall** (gopls) | The user's own `GOBIN=<staging> GOTOOLCHAIN=local go install <module>@<version>`, where the version is the newest one the user's Go builds (see *gopls and the user's Go* below). | Go's checksum database (`sum.golang.org`). Go never fetches a toolchain for it (`GOTOOLCHAIN=local`). Its module cache is the user's usual one. |
| **Pip** (basedpyright, Ruff; #628) | A virtualenv of Coqo's own in the staging folder (`root/venv`): the user's `uv venv --no-python-downloads` when uv is on `PATH`, else `python3 -m venv`. Then `uv pip install` (or that virtualenv's `python -m pip install`) `--no-deps --require-hashes --only-binary :all: -r requirements.txt`, with the user's index configuration. The program is `root/bin/<bin>`, a launcher Coqo writes: the virtualenv's own console scripts name the staging folder in their `#!` line, so the launcher runs a script with the virtualenv's Python (`venv/bin/python venv/bin/<bin>`), and a binary (Ruff) as it is. | Every package is pinned with the SHA-256 of each wheel Coqo accepts (one per platform), copied from PyPI's published digests, and its dependencies are listed and pinned the same way (`--no-deps`): pip and uv refuse a wheel whose hash isn't listed. **Only wheels install** (`--only-binary :all:`), so no package's build code (`setup.py`) runs; a wheel runs no code when installed. A Python is fetched only by uv, only when there is none on `PATH` (#688, below), and only into Coqo's folder. |

Every install runs in `<id>/.staging-<version>-<random>/`. Only when the program is there and executable is `root/` renamed to `<version>/`; then `current` is written. Anything else (a failure, a cancel, a crash) leaves no version folder; a crash leaves only a staging folder, which nothing uses and the next install deletes. Installs of one server are serialised; a second request while one runs waits and then finds it installed.

### Safe unpacking

The unpacker (`coqod::langservers::unpack`) allows folders, regular files and symbolic links, nothing else (no hard links, devices or FIFOs). Every path must be relative and stay inside the folder (no `..`, no root). A link must be relative and, resolved from its own folder without following anything, stay inside; links are created after every file, and a link whose folder is itself a link is refused, so nothing is ever written through a link. Once every link is made, each is resolved again on disk and must land inside (one that points at nothing must not pass through another link), so a target that climbs out through another link (`x -> .`, `y -> x/..`) is refused too (#843). Files are 0755 or 0644, whatever the archive says (no set-id bits); nothing is written twice; entries (200 000) and unpacked bytes (6 GiB) are capped. The entry program is `chmod +x`'d. Zip is read by a small reader of our own (stored and deflated entries through `flate2`, no zip64, no encryption) rather than a new dependency in the daemon. Both kotlin-lsp archives need links: the bundled JetBrains Runtime has 221 relative links inside its `legal/` folders.

### Runtimes

Coqo detects `node` and `npm` for npm servers (Node ≥ 18), `go` for gopls (1.23.4 or newer; which gopls depends on it), `php` for phpactor, and for the Pip recipe either uv (it finds a Python, or has one of its own) or a Python 3 whose `venv` module can bootstrap pip (`import ensurepip`; Debian and Ubuntu ship it apart, as `python3-venv`). A missing or old one fails the install with a sentence the bolt and the page show. kotlin-lsp's standalone archive brings its own JetBrains Runtime 25, so it needs no JDK to run. JDT LS ≥ 1.63 needs Java 25 (ADR 0041). **What a server needs that Coqo can install, it installs (#687)**: a JDK and Maven, as *managed runtimes* (below), so turning Java or Kotlin on is all the user does. #688 adds Node.js, uv (and through it a Python) and Go the same way (below); `rust-src` is added by rustup at rust-analyzer's start (#704); PHP for Phpactor is not installed yet (see below).

### Node.js, uv and Go (#688, as built)

The principle (maintainer, 2026-12-02): "It should 'just work'. This should be equal for ALL lsps." Turning a language on is all the user does. #688 uses #687's managed runtimes (`<data>/runtimes/<name>/<version>/`, pinned per platform, SHA-256 checked before unpacking, staged then renamed, shared, swept after 30 days unused) for three more runtimes, in `coqo_lsp_client::lang::tools`:

| Runtime | When | Install | Run |
|---|---|---|---|
| **Node.js 26** (LTS, `node/26`) | An npm server (vtsls, ESLint, the vscode HTML, CSS and JSON servers, Emmet, pyright) and no `node` 18 or newer, or no `npm`, on `PATH`. | Coqo's `bin/node lib/node_modules/npm/bin/npm-cli.js install …`, the same flags as the user's npm, with Coqo's `bin/` first on `PATH`. | The servers' `node_modules/.bin` shims start with `#!/usr/bin/env node`, so the server's `PATH` gets Coqo's `bin/` first (`Runtime::on_path`). Before each start, the manager provides it when the user has no qualifying Node (`ServerDef::requirements`), which also marks it used. |
| **uv 0.13.12** (`uv/0.13.12`) | A Python server (basedpyright, Ruff) and neither the user's uv nor a Python 3 whose `venv` can bootstrap pip. | Coqo's uv makes the virtualenv and installs the pinned wheels, exactly as the user's uv does. | Nothing runs on uv afterwards: the virtualenv runs on its Python. |
| **A Python 3.13** (fetched by uv) | A uv (the user's or Coqo's) and no `python3` on `PATH`. | `uv venv --managed-python --python 3.13` with `UV_PYTHON_DOWNLOADS=automatic` and `UV_PYTHON_INSTALL_DIR=<data>/runtimes/.uv-python`: uv downloads python-build-standalone's CPython and checks it against the SHA-256 that the pinned uv release carries, so the trust stays in a pinned, verified binary. A Python on `PATH` is passed with `--no-python-downloads`, as before. | The servers' virtualenvs run on it. `.uv-python` is a dot folder, so the 30-day sweep never removes a Python a virtualenv still needs. |
| **Go 1.27.4** (`go/1.27.4`) | gopls and no `go` on `PATH` at all. | Coqo's `go install` (`GOTOOLCHAIN=local`), which builds the newest pinned gopls (v0.24.0). | gopls loads packages through `go` on its `PATH`, so Coqo's `bin/` goes first there. A user's Go that is too old to build gopls is still theirs to update: the project builds with it, and Coqo doesn't switch a project to another Go behind the user's back (#536). |

The user's own qualifying copy always wins (`tools::user_has`: `node --version` ≥ 18, any `go`). Pins, each checked against the upstream's published checksum and installed for real by `real_runtimes_install_servers_with_nothing_on_path` (ignored, `COQO_REAL_RUNTIMES=<data folder>`):

| Runtime | Release | Platforms · size | Checksum source |
|---|---|---|---|
| Node.js | 26.14.0 (MIT) | linux-x64, linux-arm64, darwin-x64, darwin-arm64 · 58–64 MB (`.tar.gz`) | https://nodejs.org/dist/v26.14.0/SHASUMS256.txt |
| uv | 0.13.12 (MIT/Apache-2.0) | the same four (`*-unknown-linux-gnu`, `*-apple-darwin`) · 15–18 MB | each asset's `.sha256` on the GitHub release `0.13.12` of astral-sh/uv |
| Go | 1.27.4 (BSD-3-Clause) | the same four · 67–72 MB | https://go.dev/dl/?mode=json |

Disk use on linux-x64: Node.js 228 MB, Go 276 MB, uv 38 MB, a Python 109 MB.

**PHP is not installed yet.** Phpactor (MIT) needs PHP 8, and Intelephense is never installed (proprietary, *Licences*), so PHP is the one language that still needs a runtime by hand. There is no PHP CLI release that is official, static and published with checksums the way Node, uv and Go are; the static builds that exist are third-party. A follow-up under #617 decides on a source.

### gopls and the user's Go (#536)

Each gopls release builds only with a recent Go: the `go` line of its `go.mod` (gopls v0.24.0 needs Go 1.27.0, v0.23.0 needs 1.26.0). With an older Go, `go install` either fails (`GOTOOLCHAIN=local`, Fedora's default) or downloads a newer Go toolchain first (`GOTOOLCHAIN=auto`, Go's default). Turning Go on with Go 1.26.5 failed with "gopls@v0.24.0 requires go >= 1.27.0", which the user could act on only by updating Go.

**Decision: pin gopls per Go version.** The recipe carries a table, newest first, of each gopls version and the oldest Go that builds it (`lang/go.rs`, `BY_GO`):

| Go | gopls |
|---|---|
| 1.27.0 and newer | v0.24.0 |
| 1.26.0 | v0.23.0 |
| 1.25.0 | v0.21.1 |
| 1.24.2 | v0.20.0 |
| 1.23.4 | v0.18.1 |

The installer asks the user's Go its version (`go version`, with `GOTOOLCHAIN=local` so it answers for itself, cached like the other runtime checks) and installs the newest gopls that Go builds, always with `GOTOOLCHAIN=local`. That version is the row's pinned version too, so **Update** is offered when the user's Go gets newer and a newer gopls is built, and never for a gopls this Go can't build.

- An older Go than any row (1.22) blocks the install before Go runs: "gopls needs Go 1.23.4 or newer to build; found Go 1.22.9 at /usr/bin/go. Update Go from go.dev, then Install again."
- If Go still refuses (a wrong table, or a Go whose version Coqo can't read, which gets the newest pin), Go's "requires go >= X (running go Y)" becomes "gopls v0.24.0 needs Go 1.27.0 or newer to build; you have Go 1.26.5. Update Go from go.dev, then Install again; nothing was installed."
- The table is refreshed with the pin; each row's Go is the `go` line of `https://proxy.golang.org/golang.org/x/tools/gopls/@v/<version>.mod`.

Rejected:

- **`GOTOOLCHAIN=auto`** for the install: it works with any Go ≥ 1.21, but it downloads a whole Go toolchain (about 70 MB) on top of gopls, a second thing fetched that the consent line didn't name, and it overrides a distribution's deliberate `local` default. gopls loads packages with the user's own `go` command anyway, so a gopls built by that Go loses nothing a newer one could load.
- **Keep the single pin, only reword the error:** correct, but it leaves every user of a slightly older Go (the common case on distributions that lag a release) without a server, for no reason they can fix from Coqo.

### Updates and rollback

Versions are pinned in the registry, so a newer Coqo brings newer pins. When Coqo's copy in use is not the pinned version, the page offers **Update** (the same install, to the new version). The version before is kept, and **Roll back** points `current` at it. A third install deletes the oldest. **Remove** renames `<id>/` to `.trash-*` and deletes it. Each change makes the LSP manager resolve the command again on the next start.

### Pinned versions and checksum sources

Each archive was downloaded once on a developer machine (outside the repository) and its SHA-256 compared with the upstream's published one before pinning; each also unpacked with the unpacker (`real_archives_unpack`, an ignored test, `COQO_LS_ARCHIVES=<folder> cargo test -p coqod --lib real_archives -- --ignored`).

| Server | Version | Platform · asset · size | SHA-256 | Checksum source |
|---|---|---|---|---|
| JDT LS | 1.63.0 | any · `jdt-language-server-1.63.0-202610191322.tar.gz` · 51 143 565 | `b1f2abe0…18bdc4` | https://download.eclipse.org/jdtls/milestones/1.63.0/jdt-language-server-1.63.0-202610191322.tar.gz.sha256 |
| kotlin-lsp | 271.3588.0 | linux-x64 · `kotlin-server-271.3588.0.tar.gz` · 375 052 873 | `0232cf95…e73717` | https://download.jetbrains.com/language-server/kotlin-server/271.3588.0/kotlin-server-271.3588.0.tar.gz.sha256 (linked from the GitHub release `kotlin-lsp/v271.3588.0` of Kotlin/kotlin-lsp) |
| kotlin-lsp | 271.3588.0 | darwin-arm64 · `kotlin-server-271.3588.0-aarch64.sit` (a zip) · 365 630 939 | `db72f02b…51b296` | https://download.jetbrains.com/language-server/kotlin-server/271.3588.0/kotlin-server-271.3588.0-aarch64.sit.sha256 |
| kotlin-lsp | 271.3588.0 | darwin-x64 · `kotlin-server-271.3588.0.sit` (a zip) · 367 589 528 | `75685e72…50cb85a` | https://download.jetbrains.com/language-server/kotlin-server/271.3588.0/kotlin-server-271.3588.0.sit.sha256 (#82) |
| kotlin-lsp | 271.3588.0 | linux-arm64 · `kotlin-server-271.3588.0-aarch64.tar.gz` · 374 031 720 | `a3183575…cf33ff52` | https://download.jetbrains.com/language-server/kotlin-server/271.3588.0/kotlin-server-271.3588.0-aarch64.tar.gz.sha256 (#82) |
| phpactor | 2026.11.22.0 | any · `phpactor.phar` · 4 816 289 | `1ae84e18…690659` | GitHub's asset digest of release `2026.11.22.0` of phpactor/phpactor (`gh api repos/phpactor/phpactor/releases`) |
| rust-analyzer | 2026-11-23 | linux-x64 · `rust-analyzer-x86_64-unknown-linux-gnu.gz` · 15 737 791 | `99748126…7adf13` | GitHub's asset digest of release `2026-11-23` of rust-lang/rust-analyzer |
| rust-analyzer | 2026-11-23 | darwin-arm64 · `rust-analyzer-aarch64-apple-darwin.gz` · 14 346 545 | `9d996784…1bc0a5` | the same (linux-arm64 and darwin-x64 are pinned too, by #453, from the same digests) |
| vtsls | 0.3.0 (npm `@vtsls/language-server`, MIT) | | npm integrity | registry.npmjs.org |
| gopls | v0.24.0, or the newest the user's Go builds (`golang.org/x/tools/gopls`, BSD-3-Clause) | | Go checksum database | proxy.golang.org |
| basedpyright | 1.40.2 (PyPI `basedpyright`, MIT) | any · `basedpyright-1.40.2-py3-none-any.whl` · 13 694 487 | `3a53aeb9…10c690` | PyPI's published digest (`https://pypi.org/pypi/basedpyright/1.40.2/json`) |
| Node.js for basedpyright | 24.19.0 (PyPI `nodejs-wheel-binaries`, MIT) | manylinux and musllinux x64 and arm64, macOS x64 and arm64 · about 61 MB each | six pins | PyPI's published digests |
| Ruff | 0.17.6 (PyPI `ruff`, MIT) | manylinux and musllinux x64 and arm64, macOS x64 and arm64 · about 10 MB each | six pins | PyPI's published digests |
| pyright | 1.1.414 (npm `pyright`, MIT) | | npm integrity | registry.npmjs.org. Not PyPI's `pyright`: that is a wrapper that downloads pyright from npm the first time it runs, unchecked. |

The full hashes are in `crates/lsp-client/src/registry.rs` and, for rust-analyzer, `crates/lsp-client/src/lang/rust.rs`, and for the Python servers, `crates/lsp-client/src/lang/python.rs`. The language issues move the other definitions into `lang/*.rs` (#81, #82, #448, #449, #49) and keep the pins. kotlin-lsp's linux-arm64 and darwin-x64 pins were added in #82, each downloaded and checked against JetBrains' published checksum.

### Licences

Coqo redistributes none of these. It fetches the upstream's own release, from the upstream, on the user's machine and at the user's request, the way a package manager does; nothing is bundled into Coqo, so Coqo's Apache-2.0 licence and its no-GPL rule are untouched. JDT LS is EPL-2.0, rust-analyzer MIT/Apache-2.0, phpactor MIT, vtsls MIT, gopls BSD-3-Clause, basedpyright, pyright, Ruff and `nodejs-wheel-binaries` MIT (Node.js itself is MIT). kotlin-lsp is JetBrains' standalone server under JetBrains' terms (ADR 0041), and the page names the file and its source so the user knows whose software it is. **Intelephense is never installed by Coqo**: it is proprietary freemium software, so it is used only when the user has it (`PATH` or `lsp.intelephense.command`), and Phpactor is PHP's default (#448).

## Consequences

- Turning on Kotlin, Java, TypeScript, PHP or Go with no server installs one, with progress in the bolt and the page, and starts it.
- TypeScript and the web servers, Python and Go need nothing installed by hand either (#688): Node.js, uv (and a Python) and Go come as managed runtimes when the user has none. PHP still needs PHP for Phpactor.
- Java and Kotlin need nothing installed by hand (#687): a JDK, the build's toolchain JDKs and Maven come as managed runtimes, and an official Gradle wrapper is trusted. A first start on a machine without Java downloads one JDK 25 (~140 MB) and, for a build pinning another toolchain, one more.
- A wrong or tampered download can't run: it fails its checksum before it is unpacked, and nothing of it stays.
- Pins age. Each Coqo release should refresh them (a follow-up can automate the check); an old pin keeps working because the user's copy is never touched without Update.
- npm and Go installs depend on the user's toolchains and their configuration (registries, proxies, `GOPROXY`), which is what the user would get by typing the command; Coqo adds no credentials and reads none.
- A Python server's virtualenv is tied to the Python it was made with. If that Python is removed, or replaced by a new minor version, the server stops starting until Remove and Install make a new one (#628). A Python uv fetched for Coqo is never swept, so this applies only to the user's own.
- Tests never download: a local HTTP server serves fake archives, and fake `npm`, `go` and `java` scripts sit on a temporary `PATH`.

## Alternatives considered

- **Install into `~/.local/bin` or with the system package manager.** Rejected: system-wide changes, sudo, and a server Coqo can't roll back or remove cleanly.
- **Trust HTTPS alone, or fetch the upstream's checksum file at install time.** Rejected: a compromised release host would serve a matching checksum. Pinning in the Coqo build moves the trust to Coqo's reviewed source.
- **The `zip` crate.** Rejected for now: its optional codecs bring a large dependency tree into the daemon for one macOS archive; the reader needed here is small.
- **A pinned standalone Node.js download** for users without Node. Deferred: a follow-up if users ask; for now the page says to install Node.js. (#688 does it as a managed runtime.)
- **Runtimes resolved through the Adoptium API at install time** (the newest 17.x). Rejected: the checksum would come from the same place as the download. Pins per major keep the trust in Coqo's reviewed source; a newer Coqo moves them.
- **Gradle's toolchain auto-download.** Rejected: it works only when the build applies a toolchain resolver plugin (most don't, petclinic doesn't), and it downloads into the user's Gradle home without the user's knowledge.
- **Trusting any wrapper, or asking for every wrapper.** Rejected: a wrapper runs code; an official one is checkable, so only an unknown one asks.
