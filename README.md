# Coqo

**Agents write the code. Humans keep the knowledge.**

Coqo is an open-source, agent-first desktop editor for macOS and Linux, written in Rust. The agent is the main author, and every feature is designed so that the person who owns the code still understands what was built and why: questions anchored to the lines they're about, code walkthroughs of agent changes, a native diff with comment threads that go back to the agent, a PR inbox, live traces of what actually ran, and a background daemon (`coqod`) that keeps agents working when the window is closed.

> **Status:** early development. Releases are previews for macOS on Apple Silicon and Linux x86_64.

## Installing

Coqo runs your own [Claude Code](https://docs.claude.com/en/docs/claude-code/overview). Install it and sign in there first: Coqo never handles your Claude login.

The install script downloads the latest [release](https://github.com/happsie/coqo/releases), checks its signature, and installs it where Coqo's updater expects it. It needs [minisign](https://jedisct1.github.io/minisign/) to check the signature.

### macOS (Apple Silicon)

```sh
brew install minisign
curl -fsSL https://raw.githubusercontent.com/happsie/coqo/main/scripts/install.sh | sh
open ~/Applications/Coqo.app
```

This installs `~/Applications/Coqo.app`, which Spotlight and Launchpad find as "Coqo". Intel Macs aren't supported yet.

### Linux (x86_64)

```sh
sudo dnf install minisign        # Fedora; Debian/Ubuntu: sudo apt install minisign
curl -fsSL https://raw.githubusercontent.com/happsie/coqo/main/scripts/install.sh | sh
coqo
```

This installs `coqo` and `coqod` in `~/.local/share/coqo/bin`, links them from `~/.local/bin` (add that to your `PATH` if it isn't already), and adds Coqo to your app launcher. It needs glibc 2.35 or newer: Ubuntu 22.04+, Debian 12+ or Fedora 36+.

### A specific version

```sh
curl -fsSL https://raw.githubusercontent.com/happsie/coqo/main/scripts/install.sh | COQO_VERSION=0.1.0 sh
```

### Updates

Coqo checks for new releases itself. When one is out, the status bar shows **Update to vX.Y.Z**. Click it to read the release notes and choose **Update and restart**. Coqo verifies the download, swaps the install, keeps the previous version, and restarts the daemon once no agent is mid-turn. If the new version fails to start, Coqo rolls back to the previous one. You can also run **Check for updates** from the command palette, or turn checking off in Settings → Updates.

Only installs from the script update themselves. A build you run from a checkout (`target/release`) is a development build and never updates.

### Downloading by hand

You can also download `coqo-<version>-<target>.tar.gz` from the [releases page](https://github.com/happsie/coqo/releases) and unpack it to the same place. On macOS, a browser download is quarantined, and since Coqo is signed ad hoc rather than with an Apple Developer ID, macOS refuses to open it. Clear the flag once:

```sh
xattr -dr com.apple.quarantine ~/Applications/Coqo.app
```

The install script avoids this, because `curl` doesn't set the quarantine flag.

### Uninstalling

```sh
# macOS
rm -rf ~/Applications/Coqo.app ~/Applications/Coqo.app.old
# Linux
rm -rf ~/.local/share/coqo/bin ~/.local/share/coqo/bin.old ~/.local/bin/coqo ~/.local/bin/coqod \
  ~/.local/share/applications/coqo.desktop
```

Your settings and chats stay in Coqo's config and data folders. Delete those too for a clean slate.

## Where things are

- **Plan:** [`docs/PLAN.md`](docs/PLAN.md) covers the vision, architecture, mod system, features and roadmap.
- **Architecture decisions:** [`docs/adr/`](docs/adr/) records why the design is the way it is.
- **Work tracking:** [GitHub issues](https://github.com/happsie/coqo/issues), organised by milestone. [`CLAUDE.md`](CLAUDE.md) describes how to pick up and finish an issue.

## Repository layout

```
crates/coqod/          daemon binary (incl. `coqod mcp` mode)
crates/coqo/           UI binary (GPUI) + `coqo` CLI subcommands
crates/kernel/         registry, services, supervisor, event log
crates/protocol/       Coqo Protocol types + schema
crates/mod-api/        public mod API (coqo-mod-api), the only dependency allowed for mods
crates/mod-host-wasm/  wasmtime host + WIT world
crates/mod-host-proc/  Coqo Mod Protocol host
crates/ui/             coqo-ui facade over GPUI + gpui-component
crates/anchors/        anchor model + re-anchoring
crates/syntax/         coqo-syntax: languages, tree-sitter parsing, symbols, folding (no GPUI)
crates/storage/        SQLite + migrations
crates/lsp-client/  crates/dap-client/  crates/acp-host/  crates/mcp/
mods/                  built-in core mods
skills/                agent skills shipped with Coqo
integrations/          Coqo for other tools: the Claude Code plugin (walkthrough skill)
sdk/                   mod SDKs and templates
fixtures/              sample projects for tests and spikes
docs/                  plan, ADRs, design and protocol docs
```

## Building

You need [rustup](https://rustup.rs). The toolchain version is pinned in [`rust-toolchain.toml`](rust-toolchain.toml), and rustup installs it automatically the first time you build.

The UI uses GPUI, which needs a few system libraries on Linux:

```sh
# Fedora
sudo dnf install clang fontconfig-devel freetype-devel wayland-devel libxkbcommon-devel \
  libxkbcommon-x11-devel libxcb-devel libX11-devel openssl-devel libzstd-devel \
  alsa-lib-devel vulkan-loader-devel
# Debian / Ubuntu
sudo apt install clang libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libssl-dev libzstd-dev libasound2-dev libvulkan-dev
```

On macOS, the Xcode command-line tools are enough. Run the app with `cargo run -p coqo --release`. A build from a checkout is a development build: it never updates itself, so use the [install script](#installing) for day-to-day use.

```sh
cargo build --workspace
cargo test --workspace
```

Before opening a PR, also run:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

### Running CI locally

CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) runs the commands above (on PRs: Linux; on `main`: Linux and macOS), plus two policy checks you can run yourself:

```sh
cargo install cargo-deny --locked     # once
cargo deny check                      # licences (GPL/AGPL/LGPL rejected), advisories, bans, sources; see deny.toml
scripts/check-mod-boundary.sh         # crates under mods/ may depend only on coqo-mod-api; needs jq
```

## Licence

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
