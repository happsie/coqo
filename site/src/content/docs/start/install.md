---
title: Install
description: Install Coqo on macOS or Linux with the install script.
---

Coqo is released for macOS on Apple silicon and for Linux on x86_64. Intel Macs are not supported yet.

Coqo starts your own Claude Code or Codex, so install one of them and sign in there first.

The script downloads the latest release, checks its signature with [minisign](https://jedisct1.github.io/minisign/) and installs it where the updater expects it.

## macOS

1. Install minisign: `brew install minisign`.
2. Run the script:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/happsie/coqo/main/scripts/install.sh | sh
   ```

3. Open `~/Applications/Coqo.app`. Spotlight and Launchpad list it as Coqo.

## Linux

Linux needs glibc 2.35 or newer: Ubuntu 22.04, Debian 12 or Fedora 36, or later.

1. Install minisign: `sudo dnf install minisign` on Fedora, `sudo apt install minisign` on Debian and Ubuntu.
2. Run the same script as above.
3. Start Coqo with `coqo`, or from your app launcher.

The script puts `coqo` and `coqod` in `~/.local/share/coqo/bin` and links them from `~/.local/bin`. Add `~/.local/bin` to your `PATH` if it is not there.

## A specific version

```sh
curl -fsSL https://raw.githubusercontent.com/happsie/coqo/main/scripts/install.sh | COQO_VERSION=0.1.0 sh
```

## Download by hand

Download `coqo-<version>-<target>.tar.gz` from the [releases page](https://github.com/happsie/coqo/releases) and unpack it to the same place.

macOS refuses to open a browser download, because Coqo is signed ad hoc and not with an Apple Developer ID. Clear the flag once:

```sh
xattr -dr com.apple.quarantine ~/Applications/Coqo.app
```

The script does not need this, because `curl` does not set the flag.
