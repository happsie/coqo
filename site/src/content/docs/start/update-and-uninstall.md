---
title: Update and uninstall
description: How Coqo updates itself, and how to remove it.
---

Coqo installed by the script checks GitHub releases for new versions. A build from a checkout is a development build and never updates.

## Update

1. When a release is out, the status bar shows **Update to vX.Y.Z**. Click it.
2. Read the release notes.
3. Click **Update and restart**.

Coqo checks the download's signature, keeps the previous version and restarts. The daemon restarts once no agent turn is running. Until then the status bar reads "Restarting the daemon when agents are idle". **Restart now** asks before it stops running turns.

If the new version fails to start, Coqo goes back to the previous one. The status bar shows **vX.Y.Z rolled back**. That version is not offered again.

To check now, run **Check for updates** in the command palette.

### Settings

In Settings, open **Updates**:

- **Check for updates** off: Coqo never contacts GitHub for updates.
- **Channel** `pre`: pre-releases are offered too.

In `settings.toml` these are `updates.check` and `updates.channel`.

## Uninstall

macOS:

```sh
rm -rf ~/Applications/Coqo.app ~/Applications/Coqo.app.old
```

Linux:

```sh
rm -rf ~/.local/share/coqo/bin ~/.local/share/coqo/bin.old ~/.local/bin/coqo ~/.local/bin/coqod \
  ~/.local/share/applications/coqo.desktop
```

Your settings and chats stay in Coqo's config and data folders. Delete them for a clean slate.

| | Config | Data |
| --- | --- | --- |
| macOS | `~/Library/Application Support/Coqo` | `~/Library/Application Support/Coqo` |
| Linux | `~/.config/coqo` | `~/.local/share/coqo` |
