# Git glance

Coqo's sample mod. It shows what a mod can do with one dependency-free
`main.js`, and the [authoring guide](../../../docs/mods/README.md) walks
through it.

- **Recent**, a side menu pane: the workspace's last commits. A
  click opens the commit's diff. How many is the setting **Commits to
  show** (Settings → Mods → Git glance → Settings).
- **Glance**, a tab (command **Git glance: Open**, or a click on the
  status item): the changed files, each opening the file, with **Stage**
  on the ones that have unstaged changes; and a search of the workspace
  whose results open at their line.
- A status item with the number of changed files.
- `recent_commits`, a tool for agents (`example_git-glance__recent_commits`).

It needs Node 18 or newer on your `PATH`, and asks Coqo for
`workspace.read`, `git.read` and `git.write` (stage, unstage and commit;
it only stages). It uses no network.

## Run it locally

1. Settings → Mods → **Install mod** → **From a local folder
   (development)…**, and pick this folder.
2. Read what it asks for, and **Turn on**.
3. Open the side menu's **Recent** pane, or run **Git glance:
   Open** from the command palette.

A local mod runs in place: edit `main.js`, then **Restart** in the mod's
`⋯` menu. **Show log** there has its `log` lines and anything it wrote to
stderr.

## Publish your own

A mod is published as a public git repository with `coqo-mod.toml` at its
root, or in a folder that users name when they install it
(`owner/repo#folder`). Add the **`coqo-mods`** topic to the repository so it
shows in Settings → Mods → **Browse**. Coqo installs the exact commit the
user agreed to and never updates it by itself. It never runs `npm install`
or a build, so commit everything the mod runs.

`main.js` takes its types from Coqo's generated `protocol/ts/coqo-mod.ts`
through JSDoc. In your own repository, copy that file next to `main.js` and
change the `import("…")` paths.
