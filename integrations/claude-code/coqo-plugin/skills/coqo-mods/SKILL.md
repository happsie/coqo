---
name: coqo-mods
description: Make, change or debug a Coqo mod, a program with a coqo-mod.toml that adds panes, tabs, commands, status items, settings or agent tools to Coqo over JSON-RPC. Use when the user asks for a Coqo mod or for something new in Coqo's side menu, tabs or status bar that a mod can add (tickets, CI, deploys, TODOs), when you edit a coqo-mod.toml or a mod's main.js, and when a mod fails, crashes or draws wrong (mod_check, mod_log, mod_restart, mod_view). Not for Claude Code plugins, skills, hooks or MCP servers, and not for Coqo's own Rust code.
---

# Coqo mods

A mod is a folder with a `coqo-mod.toml` and a program Coqo runs next to its daemon. It speaks JSON-RPC on stdin and stdout, draws by sending view trees that Coqo renders with its own widgets, and reaches the workspace only through Coqo's methods, each behind a permission the user grants.

This skill is how to work. **The reference ships with Coqo**, matching the version that runs, as two MCP resources of the `coqo-editor` server; read them with your MCP resource tool rather than guessing a field or a param:

- **`coqo://mods/guide.md`**, the authoring guide: every manifest field, the permission table, every view node and action, the messages, the limits. Read the section you need.
- **`coqo://mods/protocol.md`**, the protocol in brief, small enough to read whole: every message, and the **params and result of each method and topic** (`fs/read`, `search/run`, `git/status`, …) with the permission it needs.

Outside Coqo, with no `coqo-editor` server, fetch the same from Coqo's source: https://raw.githubusercontent.com/happsie/coqo/main/docs/mods/README.md and https://raw.githubusercontent.com/happsie/coqo/main/protocol/md/coqo-mod.md (that is `main`, which may differ from the user's Coqo). The sample, `examples/mods/git-glance` in the same repository, uses most of the API.

## The loop

1. **Ask what you can't know**: which service and API (which tracker, which CI), unless the user said. Don't assume the worked example's Jira. Then **scaffold** in a folder inside the workspace (`mods/<name>/`, or the root of a repository made for the mod): `coqo-mod.toml`, `main.js` (start from `references/starter.js` in this skill's folder), a short `README.md`.
2. **`mod_check { path }`** until it reports no errors and no warnings. An unknown icon or key is only a warning, but it draws nothing.
3. **Ask the user to load it**: Settings → Mods → **Install mod** → **From a local folder (development)…**, pick the folder, read what it asks for, **Turn on**. Then, if it has settings, **Settings** in the card's `⋯` menu. Say why you can't: an agent can never install a mod, turn it on, agree to its permissions, or read or set its settings. Those stay the user's. Never ask for a token in the chat.
4. **After every change**, `mod_restart { id }`: it reads the manifest again, restarts the process and answers the state and the log since. `mod_log { id }` reads more. A change to `api`, `run`, `permissions` or `tools` leaves the mod **needs consent**: ask the user to **Review** it on the card.
   **A process you start runs without its secrets**: secret settings are absent from `initialize` and `settings/changed` and listed in `missing`, and `mod/secretGet` returns `MOD_FORBIDDEN`. Handle a missing token gracefully (an `empty` state whose button's action is `open_settings`). To test with the real secrets, ask the user to **Restart** the mod from its `⋯` menu in Settings → Mods. You can never obtain them: don't retry `mod_restart` hoping to (its answer says `secretsWithheld: true`).
5. **Check what it draws**: `mod_view { id, view }` opens a pane or tab (`params` for a tab's) for your workspace and answers what the mod really rendered: the tree, its title, the state, and every part Coqo would skip and why. Fix until nothing is skipped. It clicks nothing. `mod_check { path, tree }` checks a tree you build by hand the same way.
6. **Smoke-test without Coqo**: `node --check main.js`, then pipe the handshake in and read what it sends back:
   ```sh
   printf '%s\n' \
     '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"api":1,"settings":{},"missing":[]}}' \
     '{"jsonrpc":"2.0","method":"view/open","params":{"instance":1,"view":"<pane id>","kind":"pane","workspace":"w1","params":null}}' \
     | node main.js
   ```
   The first `view/render` line is a tree to give `mod_check`. Calls the mod makes go unanswered here, so you see the loading state. Don't write a fake host to see more: `mod_view` shows the real thing.

The `mod_*` tools exist only in Coqo's own agent sessions, and only for a local mod whose folder is inside your workspace. Without them, do steps 1 and 6 and tell the user how to load it.

## The shape to build

- **Node 18 or newer, one dependency-free `main.js`** (global `fetch`, `node:` modules only), or one Python 3 file with only the standard library. Coqo never runs `npm install` or a build: the pinned commit is exactly what runs. No `npx`, no bundler step the user must repeat.
- **`references/starter.js`** has the plumbing right: one JSON-RPC 2.0 message per line, an answer to every request (`-32601` for unknown ones), `initialize` answered `{ api: 1 }` before the mod makes its own calls, `shutdown` answered `{}`, exit when stdin closes, early subscription events kept, rejections caught. Copy it; add handlers to `requests` and `notifications`.
- **stdout is the protocol.** Log with the `log` notification (or stderr), never `console.log`.
- **Types** (optional): `protocol/ts/coqo-mod.ts` in Coqo's source, copied next to `main.js` and used through JSDoc (`@ts-check`), as git-glance does.
- **One process serves every workspace and window.** Key state by workspace id and view `instance`. After a restart Coqo sends `view/open` again for every instance shown: keep nothing you can't rebuild.

## The manifest

```toml
api = 1
id = "me.todos"
name = "Todos"
version = "0.1.0"
description = "TODO and FIXME comments in this workspace."
run = ["node", "main.js"]

[permissions]
coqo = ["workspace.read"]

[[panes]]
id = "todos"
title = "Todos"
icon = "check"
```

What fails most:

- **`id`**: two or more dot-separated parts of lowercase letters, digits and `-` (`me.todos`), never starting `coqo.`. It keys the user's grant, settings and data: never change it.
- **`name`**: 1–40 characters, and not Coqo's or an agent's (`Claude`, `Codex`, …).
- **`run`**: no shell, so no `&&`, `~` or `$VAR`. A `run[0]` with a `/` is inside the mod's folder (`./bin/mod`); without one it is on the user's `PATH` (`node`, `python3`). The working directory is the mod's folder.
- **Contribution ids** (panes, tabs, commands, status items): lowercase letters, digits and `-`. **Tool names** and **setting keys**: a lowercase letter, then lowercase letters, digits and `_`.
- **Icons** only from the guide's list. `ticket`, `todo`, `list` or `bug` draw nothing; `check`, `circle-dot`, `file-text`, `list-tree`, `bell`, `git-branch`, `globe`, `search` and `zap` do.
- **`order`** is 0–899. Contributions are static: nothing is added while the mod runs.
- **`input_schema`** is a TOML table: an inline table, or `[tools.input_schema]` right after its `[[tools]]`.

## Views that look like Coqo's own

- **A pane is a `list` of one-line `row`s**: a short `title`, `detail` on the right (a count, an age, a key), at most two `badges`, a `status` dot, and the rest in `description`, which is the tooltip. Long text belongs in a tab.
- **Group with `section`s** (a title with a count, `actions` for Refresh). Give every `list` its `empty` text, and use an `empty` node for a view with nothing to show or a missing setup.
- **Every state draws something**: `progress` while loading, an error with a way to retry, never a spinner that can't end. If reading a workspace fails, render the failure.
- **Tones, not colours** (`muted`, `ok`, `warn`, `error`, `info`). Pane titles are one short word: the side menu strip is narrow. Pluralise counts ("1 file", "3 files"), and show people's words, not raw API values ("In progress", not `in_progress`). No key-hint text ("press Enter to…").
- **Actions or events.** When the target is known as you render, put the action on the node: `open_file`, `open_diff`, `open_url`, `open_tab` with `params`, `open_settings`, `command`. Use an `event` (a button `id`, or `{ "type": "event", "id": … }`) only when the mod must do something, and answer `view/event` with `{}` or `{ "action": … }` (never an `event` or a `command`: Coqo refuses those as answers).
- **Forms**: `input`s plus a button. The button's event carries every field in `values`; Enter in a field is `submit` with the field's `id`.
- **Re-render** when the data changes: subscribe to `git/changes` or `fs/changes`, wait about 100 ms for the burst to end, read again and send the whole tree. Cap long lists (say 200 rows) and say how many more there are.

```json
{
  "type": "section",
  "title": "Todos · 2",
  "actions": [{ "type": "button", "id": "refresh", "label": "Refresh", "icon": "refresh-cw" }],
  "children": [
    {
      "type": "list",
      "empty": "No TODOs",
      "children": [
        { "type": "row", "key": "a", "title": "Handle the empty cart", "detail": "cart.rs:14", "icon": "file-code", "onClick": { "type": "open_file", "path": "src/cart.rs", "line": 14 } },
        { "type": "row", "key": "b", "title": "Retry on 503", "detail": "api.ts:88", "icon": "file-code", "badges": [{ "text": "FIXME", "tone": "warn" }], "onClick": { "type": "open_file", "path": "web/api.ts", "line": 88 } }
      ]
    }
  ]
}
```

## Permissions: ask for the least

`permissions.coqo` gates Coqo's methods: reads are `workspace.read` (files, search, the workspaces), `git.read`, `agents.read` (chat sessions), `editor.read` (open files, selection) and `keychain` (the mod's own keys); writes are `edits.propose` (changes the user reviews), `workspace.write`, `git.write` (stage, commit), `questions.write` and `alerts.raise`. The guide's table lists every method under each. A mod that only talks to a web service needs none; name its hosts in `permissions.network` (shown to the user, not enforced). Prefer `edits.propose` to `workspace.write` when the user should see a change before it lands.

`MOD_FORBIDDEN` (2809) means a grant is missing or a path was refused (`.git` or git's own folder, `.coqo`, `.claude`, outside a root; a direct write of `CLAUDE.md`, `AGENTS.md`, `.mcp.json` and the like, which only a proposal may change; a read under `.claude`). Show its message in the view and tell the user which permission and why. Never work around it, for example by reading the workspace with `node:fs`: adding a permission is a manifest change the user consents to.

## Settings and secrets

```toml fragment
[[settings]]
key = "host"
title = "Server address"
type = "string"
https = true
required = true
placeholder = "https://ci.example.com"

[[settings]]
key = "token"
title = "API token"
type = "secret"
required = true
```

- They arrive in `initialize`'s `settings` (value, else default) and `missing` (required keys without a value), and again, whole, in `settings/changed`: re-read and re-render. While something is missing, draw an `empty` state whose button's action is `open_settings`.
- A `secret` is kept in the keychain and arrives like any value. Never log `initialize`'s or `settings/changed`'s params, and never put a secret in a tree, a log line, stderr, an error message, an event id, a tool result, a file, the manifest or the environment. The `keychain` permission is for secrets the mod creates itself, not for settings.

## Tools, status items, commands, proposals

- **`[[tools]]`**: agents in Coqo see `<id with dots as _>__<name>`. Write the description for the model (what it returns, when to use it). Answer `tool/call` within 120 s with `{ text, json? }`, or `{ text, isError: true }`. Its `workspace` is the agent's.
- **`[[status_items]]`** show nothing until `status/set`, and are cleared whenever the process stops: set them after every start. Pass `workspace` for a value that belongs to one workspace. `text` is one line of at most 60 characters, `""` hides it, and `onClick` can't be an `event` (use a `command`).
- **`[[commands]]`** show in the palette by `title` ("Todos: Refresh"). One with `tab` opens that tab; any other sends `command/run`, answered `{}` or `{ action }`.
- **Proposals** (`edits.propose`): `mod/proposeEdit` writes nothing until the user accepts it in Coqo's diff view; answer a click with `open_proposal`.

## Pitfalls that bit real mods

- **Events before your handler.** A subscription's first `coqo/event` can arrive in the same read as the `coqo/subscribe` answer, and readline delivers every line before the `await` resumes. Keep events for ids not yet registered (the starter does).
- **Table cells hold only text or badges.** For clickable items with buttons, use rows with `actions`.
- **Event ids are at most 256 bytes.** Map a short id (`stage:3`) to the data; never put a path in one.
- **No topic for workspaces opening** (yet, #1005). Follow `workspace/list`'s open ones at start, and any other the first time a view, command or tool call names it.
- **`open_file` paths** are relative to the workspace's first root, or absolute inside a root. Search results are relative to their `root`; git paths to the repository (`git/status`'s `repo.workdir`).
- **Status items vanish on every restart.** Set them again in your start.
- **A rejected promise kills Node.** Wrap async startup in `.catch`; the starter also logs unhandled rejections.
- **A failed follow must render**, or the view spins forever.
- **Pane titles**: one short word. **Counts**: pluralised.
- **Answer every request**, errors included: an unanswered `view/event` fails after 10 s, a `tool/call` holds the agent for 120 s.

## Publishing and updates

A public git repository with `coqo-mod.toml` at its root, or in a folder users name (`owner/repo#folder`), and the **`coqo-mods`** topic so it shows in Settings → Mods → **Browse**. Commit everything the mod runs, tag SemVer releases, and say in the README what it needs (Node 18) and what it reaches. Users pin a commit and update only after reading the diff. A change to `run`, `permissions` or `tools` makes every user consent again, so keep those rare and say why in the changelog.

## Rules every mod keeps

- **The Claude policy**: never read Claude's credentials (`~/.claude`, Claude Code's keychain entries), never wrap or replace the `claude` binary, never proxy its traffic. Never write a `.claude` folder; Coqo refuses mod writes there, and mod reads under `.claude` and `~/.claude.json`. Change `CLAUDE.md`, `AGENTS.md` or `.mcp.json` only through `mod/proposeEdit`.
- Act only on the user's gesture, through the actions Coqo performs; never open things on your own.

## A worked example

`references/ticket-mod.md`: a Jira-style ticket mod with host and token settings, a pane, a tab and a command, no `coqo` permission, and the tree its pane draws.
