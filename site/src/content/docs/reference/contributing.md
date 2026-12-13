---
title: Contributing
description: Build Coqo from source and find the plan, the decisions and the open work.
---

Coqo is Apache-2.0 and written in Rust. The repository is [happsie/coqo](https://github.com/happsie/coqo).

## Where things are

- [`docs/PLAN.md`](https://github.com/happsie/coqo/blob/main/docs/PLAN.md): vision, architecture and roadmap.
- [`docs/adr/`](https://github.com/happsie/coqo/tree/main/docs/adr): why the design is the way it is.
- [`docs/design/`](https://github.com/happsie/coqo/tree/main/docs/design): how each part of the UI is built.
- [Issues](https://github.com/happsie/coqo/issues): the work, grouped by milestone.
- [`CLAUDE.md`](https://github.com/happsie/coqo/blob/main/CLAUDE.md): how to pick up an issue and open a pull request.

## Build

1. Install [rustup](https://rustup.rs). The toolchain is pinned in `rust-toolchain.toml` and installs on the first build.
2. On Linux, install the GPUI libraries.

   ```sh
   # Fedora
   sudo dnf install clang fontconfig-devel freetype-devel wayland-devel libxkbcommon-devel \
     libxkbcommon-x11-devel libxcb-devel libX11-devel openssl-devel libzstd-devel \
     alsa-lib-devel vulkan-loader-devel
   # Debian and Ubuntu
   sudo apt install clang libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev \
     libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libssl-dev libzstd-dev libasound2-dev libvulkan-dev
   ```

   On macOS the Xcode command-line tools are enough.
3. Run the app: `cargo run -p coqo --release`.

A build from a checkout is a development build. It never updates itself.

## Test

Build and test the crate you changed. For example:

```sh
cargo test -p coqo --bin coqo skeleton::
cargo clippy -p coqo --all-targets
```

Before a pull request, also run `cargo fmt --all --check`. CI runs the full suite.

## This site

The docs live in `site/`. Read `site/STYLE.md` first. `npm run check` and `npm run build` in `site/` must pass.
