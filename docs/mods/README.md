# Writing a Coqo mod

A **mod** is a program you write, in any language, that Coqo runs next to
its daemon. It talks to Coqo as JSON-RPC over stdin and stdout. It draws by
sending a **view tree** that Coqo renders with its own widgets, so a mod
looks like the rest of Coqo in both themes. It can add:

- **panes** to the side menu and **tabs** to the editor area;
- **commands** to the palette, which users can bind to keys;
- **status items** in the status bar;
- **tools for agents**, which the agents in Coqo can call;
- **settings**, which Coqo draws and stores for it (secrets in the keychain).

It reads and changes the workspace through an allowlist of Coqo's own
methods, each group behind a permission the user grants.

This guide is the reference. The design and its reasons are in
[ADR 0055](../adr/0055-process-mods.md). The sample mod,
[`examples/mods/git-glance`](../../examples/mods/git-glance/), uses most of
it, and the [walk through it](#a-walk-through-git-glance) closes this guide.

- [Your first mod](#your-first-mod)
- [Developing a mod](#developing-a-mod)
- [The manifest](#the-manifest-coqo-modtoml)
- [Settings](#settings)
- [Permissions](#permissions)
- [The protocol](#the-protocol)
- [Calling Coqo](#calling-coqo)
- [Views](#views)
- [Commands, status items and tools](#commands-status-items-and-tools)
- [Limits](#limits)
- [Shipping and publishing](#shipping-and-publishing)
- [The Claude policy](#the-claude-policy)
- [A walk through git-glance](#a-walk-through-git-glance)
- [Pitfalls](#pitfalls)

## Your first mod

A folder with two files is a mod. `coqo-mod.toml`:

```toml
api = 1
id = "me.hello"
name = "Hello"
version = "0.1.0"
run = ["node", "main.js"]

[[panes]]
id = "hello"
title = "Hello"
```

`main.js`:

```js
const readline = require("node:readline");
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");

readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") send({ id: m.id, result: { api: 1 } });
  else if (m.method === "shutdown") send({ id: m.id, result: {} });
  else if (m.method === "view/open")
    send({ method: "view/render", params: {
      instance: m.params.instance,
      tree: { type: "text", text: `Hello from ${m.params.workspace}` },
    } });
  else if (m.id !== undefined)
    send({ id: m.id, error: { code: -32601, message: `${m.method} isn't handled` } });
}).on("close", () => process.exit(0));
```

Load it with Settings → Mods → **Install mod** → **From a local folder
(development)…**, read what it asks for, and **Turn on**. Its pane is in
the side menu.

## Developing a mod

- **A local mod runs in place**, from your folder, shown as "local,
  unpinned". Edit, then **Restart** in the card's `⋯` menu: it reads the
  manifest again and starts a new process. A change to `api`, `run`,
  `permissions` or `tools` needs your consent again (**Review** on the
  card).
- **Show log** (same menu) opens the mod's log: Coqo's own lines (`Starting`,
  `Running`, `Exited (…)`, `Restarting in 2 s (restart 2 of 5)`,
  `Refused: …`), everything the mod wrote to stderr, every line on stdout
  that isn't JSON-RPC, and its `log` notifications. The last 2,000 lines are
  kept for the daemon's life.
- **When it crashes**, Coqo restarts it after 1 s, doubling to 30 s. After
  five crashes in a row it stays **crashed** with its last stderr lines,
  until you restart it. Sixty seconds of running resets the count. A clean
  exit (code 0) that Coqo didn't ask for is **stopped**, not restarted.
- **Agents can help.** An agent in Coqo has four tools for this:
  - `mod_check { path, tree? }` checks a `coqo-mod.toml` in the workspace
    (every problem, the consent hash and its inputs, the contributions)
    and, with `tree`, a view tree as Coqo would draw it, listing the parts
    it would skip and why;
  - `mod_log { id, lines? }` reads the mod's log;
  - `mod_restart { id }` restarts it and answers its state and the log
    since. The process it starts runs without the mod's secrets until you
    restart it in Settings → Mods;
  - `mod_view { id, view, params? }` opens a pane or tab for the agent's
    workspace and answers what the mod rendered there: the tree, its
    title, its state and the parts Coqo would skip. It clicks nothing.

  They work only on a local mod whose folder is inside the agent's
  workspace. An agent can never install a mod, turn one on or off, remove
  one, agree to its permissions, or read or set its settings: those stay
  yours, in Settings → Mods.

  Claude in Coqo knows how to use them: Coqo's Claude Code plugin has a
  `coqo-mods` skill
  ([`integrations/claude-code/coqo-plugin/skills/coqo-mods`](../../integrations/claude-code/coqo-plugin/skills/coqo-mods/SKILL.md))
  with the way to work, a starter `main.js`, a worked example and the
  pitfalls below. It points here for the reference, which Coqo serves to
  its agents as MCP resources of `coqo-editor`, matching the running
  version: this guide as `coqo://mods/guide.md`, and the protocol in brief
  ([`protocol/md/coqo-mod.md`](../../protocol/md/coqo-mod.md): every
  message, method and topic with its permission and shapes) as
  `coqo://mods/protocol.md`.
- **Types.** Coqo generates [`protocol/ts/coqo-mod.ts`](../../protocol/ts/coqo-mod.ts)
  (TypeScript types for every message, the view tree, and `ModRequests` /
  `ModTopics`: the methods and topics a mod may use, with the permission
  each needs) and [`protocol/schema/coqo-mod.schema.json`](../../protocol/schema/coqo-mod.schema.json)
  (the same as JSON Schema, with `x-methods`). Copy `coqo-mod.ts` into your
  repository and use it from TypeScript or through JSDoc, as git-glance
  does.

## The manifest: `coqo-mod.toml`

At the root of the mod's folder, at most 64 KiB. Field names are
snake_case. An unknown key is a warning on the card, and the mod still
loads. Any error (a missing required field, a bad id, an unknown permission,
a duplicate id) makes the mod **failed**, with every problem listed.

| Field | Rule |
|---|---|
| `api` | Required. Integer; this Coqo supports `1`. A higher one: "needs a newer Coqo", and nothing else is checked. |
| `id` | Required. Two or more dot-separated parts of lowercase letters, digits and `-` (`acme.deploys`), at most 64 characters. `coqo.` is reserved. It never changes: it keys the user's grant, settings and data. |
| `name` | Required. 1–40 characters, one line. Not a name of Coqo or an agent (`Coqo`, `Claude`, `Claude Code`, `Codex`, `Gemini`, `Copilot`, `Cursor`, …): an error; starting with one is a warning. |
| `version` | Required. SemVer (`0.3.0`). Shown only: the pinned commit says what is installed. |
| `description` | At most 200 characters, one line. |
| `authors` | A list of strings. |
| `homepage` | An `https://` URL. |
| `run` | Required. The program and its arguments, run as they are, with no shell. `run[0]` is a path inside the mod's folder when it has a `/` (`./bin/mod`), else a program on the user's `PATH` (`node`, `python3`). The mod's folder is the working directory. |
| `permissions.coqo` | What it may ask Coqo for, from [the permission list](#permissions). An unknown id is an error. |
| `permissions.network`, `.processes`, `.files` | Lists of strings, shown to the user as what the mod says it uses. Not enforced. |
| `[[tabs]]` | `id`, `title` (1–40), optional `icon`. |
| `[[panes]]` | `id`, `title` (1–40), optional `order` (0–899, default 500; lower is earlier, after Coqo's own panes) and `icon`. |
| `[[commands]]` | `id`, `title` (1–80, shown in the palette), optional `tab`: one of this mod's tabs, which the command opens without asking the mod. |
| `[[status_items]]` | `id`, `side` (`start` or `end` of the status bar), optional `order` (0–899, default 500). |
| `[[tools]]` | `name` (a lowercase letter, then up to 40 lowercase letters, digits and `_`), `description` (1–1,000), `input_schema` (a JSON Schema object as a TOML table). |
| `[[settings]]` | The mod's own settings: see [Settings](#settings). |

- **Ids** of tabs, panes, commands and status items are lowercase letters,
  digits and `-`, starting with a letter or digit, unique within their kind.
- **Icons** are Lucide names that Coqo bundles: `arrow-down`,
  `arrow-right-left`, `arrow-up`, `bell`, `box`, `brain`, `braces`,
  `caret-down`, `caret-up`, `check`, `chevron-down`, `chevron-left`,
  `chevron-right`, `chevron-up`, `circle`, `circle-alert`, `circle-dot`,
  `circle-x`, `columns`, `eye`, `file`, `file-code`, `file-pen`,
  `file-text`, `files`, `folder`, `folder-open`, `git-branch`,
  `git-pull-request`, `globe`, `history`, `image`, `layout-grid`,
  `list-tree`, `lock`, `log-in`, `marker-diamond`, `message-circle`,
  `panel-left-close`, `panel-left-open`, `pin`, `plus`, `refresh-cw`,
  `rotate-cw`, `rows`, `search`, `settings`, `shield-alert`,
  `sliders-horizontal`, `sparkles`, `square`, `square-function`,
  `terminal`, `trash`, `type`, `undo`, `variable`, `wrench`, `x`, `zap`.
  Any other name is a warning in the manifest and draws nothing (in a
  manifest, a view tree or a status item).
- **Contributions are static.** A mod can't add a tab, pane, command,
  status item, tool or setting while it runs.
- **Consent binds to `api`, `run`, `permissions` and `tools`** (a SHA-256
  over them, the "consent hash"). Changing any of them, in an update or a
  local edit, needs the user's consent again. Name, version, description,
  tabs, panes, commands, status items and settings can change without it.

## Settings

A mod declares its settings; Coqo draws them under the mod's card in
Settings → Mods (**Settings** in its `⋯` menu), checks and stores them, and
sends them to the mod. git-glance has one:

```toml
[[settings]]
key = "commits"
title = "Commits to show"
description = "How many commits the Recent pane lists."
type = "number"
default = 20
min = 1
max = 200
integer = true
```

| Field | Rule |
|---|---|
| `key` | A lowercase letter, then up to 40 lowercase letters, digits and `_`; unique. At most 30 settings. |
| `title` | 1–60 characters, one line. |
| `description` | At most 200 characters. |
| `type` | `string`, `secret`, `boolean`, `number` or `select`. |
| `default` | A value of the type. Not for `secret`. |
| `options` | `select` only: 2–30 strings. |
| `placeholder` | `string`, `secret`, `number`: shown in the empty field. |
| `required` | Default `false`. A required setting with no value and no default shows **Needs setup** on the card. |
| `pattern` | `string` only: a regular expression (Rust `regex`, at most 200 characters) the whole value must match. |
| `https` | `string` only: the value must be an `https://` URL. |
| `min`, `max`, `integer` | `number` only. |

- **The mod reads them** from `initialize`'s `settings` (every key with its
  value, else its default; a key with neither is absent) and `missing` (the
  required keys without a value). When the user changes one, the mod gets
  `settings/changed { settings, missing }`, always the full set. Render
  again with the new values. A mod can't write its settings.
- **Secrets** are kept in the OS keychain and arrive in `settings` like any
  value; no `keychain` permission is needed for them. **Never log
  `initialize`'s or `settings/changed`'s params**: Coqo doesn't, and your
  log is shown to the user and kept.
- **Only the user's settings.** A workspace's `.coqo/settings.toml` can't
  set a mod's settings, so a cloned repository can't point your mod
  somewhere else. In the user's `settings.toml` they live under
  `[mods."<id>"]`.
- A mod missing a required setting can show an `empty` state whose button
  has the action `open_settings`.

## Permissions

`permissions.coqo` lists what the mod may ask Coqo for. Coqo checks every
call against the user's grant and answers anything else with
`MOD_FORBIDDEN` (2809) before it runs, with the reason in the message
("`fs/read` needs the `workspace.read` permission, which this mod wasn't
granted"). Its log says `Refused: …` once per method.

| Permission | Shown as | Methods and topics |
|---|---|---|
| `workspace.read` | workspace files | `workspace/list`, `workspace/get`, `fs/list`, `fs/stat`, `fs/read`, `fs/find`, `symbols/search`; topics `workspace/lifecycle`, `fs/changes`, `search/run` |
| `git.read` | git | `git/status`, `git/untracked`, `git/diff`, `git/diffFiles`, `git/log`, `git/branches`, `git/blame`, `git/commitDetails`, `git/worktrees`; topic `git/changes` |
| `agents.read` | agent chats | `sessions/list`, `sessions/get`; topic `sessions/changes` |
| `editor.read` | open files and selection | `editor/getContext` |
| `keychain` | keychain | `mod/secretGet { name }`, `mod/secretSet { name, value }`, `mod/secretDelete { name }`: the mod's own keys only (names `^[a-z0-9_.-]{1,64}$`) |
| `workspace.write` | **change workspace files** | `fs/create`, `fs/rename`, `fs/copy`, `fs/delete` (to the trash only), `fs/restore`, `mod/writeFile { workspace, root?, path, text }` |
| `git.write` | **stage and commit** | `git/stage`, `git/unstage`, `git/commit` (not `amend`) |
| `questions.write` | **questions in your code** | `mod/createQuestion`, `mod/closeQuestion`; the user's answer comes as `question/answered { question, answer? }` |
| `alerts.raise` | **alerts** | `mod/raiseAlert { key, workspace?, level, title, body?, link? }`, `mod/resolveAlert { key }` |
| `edits.propose` | **propose changes** | `mod/proposeEdit { workspace, root?, title, files: [{ path, text } \| { path, delete: true }] }` → `{ proposal }`, `mod/withdrawProposal { proposal }`; the outcome comes as `edit/resolved { proposal, outcome, changed? }` |

The params and results of each are in `coqo-mod.ts` (`ModRequests`,
`ModTopics`); `initialize`'s `methods` lists the ones this Coqo lets this mod
call, so a mod can check before it uses a newer one.

**Reads** never reach the harness's own files: `fs/read`, `fs/list`,
`fs/stat`, `git/diff` and `git/blame` refuse anything under a `.claude`
folder or a `.claude.json`, whatever the root, and `search/run` skips them.

**Writes** are checked before they run:

- Paths are relative to the root the call names (`/`-separated). No
  absolute path (except `mod/writeFile` inside a root), no `..`, and
  nothing in a `.git`, `.coqo` or `.claude` folder (case, trailing dots and
  spaces ignored), or reached through a symlink that leads out of the root
  or into one of those. Nor in git's own folder whatever its name (a bare
  repository's `.bare`), nor in the hooks folder `core.hooksPath` names, and
  no write at all in a root that is or is inside a `.claude` or `.coqo`
  folder or a git folder. A folder that holds one of them can't be renamed,
  copied or deleted as a whole.
- Files that steer agents, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`,
  `.mcp.json` and `.claude.json`, are never written directly: propose the
  change (`mod/proposeEdit`) and the user accepts it.
- `git/stage` and `git/unstage` take repository-relative paths (as
  `git/status` gives them), which must still be inside the root.
- `mod/writeFile` goes through Coqo's buffers: an open editor shows the
  change as the mod's, revertible; a buffer with unsaved edits is a
  `SAVE_CONFLICT`.
- A refused write is `MOD_FORBIDDEN` with the reason ("`.claude/settings.json`
  is in `.claude`, which mods never write"). Show it to the user.
- **Proposed edits** write nothing until the user accepts them in Coqo's
  diff view. Paths are relative to `root` (the first root without it), each
  file has `text` or `delete: true`, the title is one line. A proposal made
  while answering a click is the mod's to open (answer `open_proposal`);
  one made otherwise raises an alert, "<Name> proposes a change to N files".
  Accept writes every file or none: a file that changed since the proposal
  (or has unsaved edits) makes it `stale`, and `changed` lists those files.
  `outcome` is `accepted`, `rejected`, `stale` or `withdrawn`. Proposals are
  kept in memory: a daemon restart forgets them. At most 10 open per mod.
- Questions: at most 50 open per mod. Alerts: at most 20 open and 10 raised
  a minute per mod; more is `MOD_BUSY`. They are marked with the mod's name.

**Never for a mod**, at any api: `secrets/*`, `codehosts/*`, `settings/set`,
`update/*`, anything that drives an agent session (`sessions/prompt`,
`questions/ask`, `questions/reply`, `agents/*`), `terminal/*`, `mcp/*` and
`buffer/*`.

**This is not a sandbox.** A mod runs as the user and can do what any
program the user starts can do. The permissions keep well-behaved mods
honest and show their reach; the user's decision to install is the
boundary, which is why installs are pinned and consent is explicit.

## The protocol

**Framing.** One JSON-RPC 2.0 message per line, UTF-8, ending in `\n`, on
stdin (from Coqo) and stdout (to Coqo). Nothing else may go to stdout: a
line that isn't a JSON-RPC message goes to the log as `stdout: …` and is
dropped. Use stderr or `log` for diagnostics. A line over 4 MiB, or an
answer to a request Coqo never sent, is a protocol violation: Coqo kills the
process and restarts it as a crash. **Keep reading stdin**, even while busy:
over 16 MiB waiting for the mod to read is a violation too, and a
subscription whose events find 4 MiB waiting ends with
`coqo/subscriptionEnded` (`RESUME_GAP`; subscribe again with `since`).

**Environment.** The mod starts with an allowlist of variables, not Coqo's:
`PATH` (the user's login-shell `PATH`), `HOME`, `USER`, `LOGNAME`, `SHELL`,
`LANG`, `LC_*`, `TZ`, `TMPDIR`, the `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and
`XDG_CACHE_HOME` folders, the proxy variables (`HTTP_PROXY`, `HTTPS_PROXY`,
`NO_PROXY`, lowercase too), `SSL_CERT_FILE`, `SSL_CERT_DIR`,
`NODE_EXTRA_CA_CERTS`, and:

| Variable | Value |
|---|---|
| `COQO_MOD_ID` | Its id. |
| `COQO_MOD_DIR` | Its folder (also the working directory). Read-only for a git mod. |
| `COQO_MOD_DATA` | A folder for its own data, `<data>/mod-data/<id>/`, kept across updates and deleted on Remove unless the user keeps it. |
| `COQO_MOD_API` | `1`. |

**Lifecycle.**

1. Coqo starts the mod when it is turned on, and with the daemon, one
   process for the whole daemon (every workspace, every window).
2. `initialize` (request, 10 s): `{ api, coqo: { version }, mod: { id, dir,
   dataDir }, granted, methods, primitives, settings, missing }`. Answer
   `{ api: 1 }`. Make your own calls after you answered. A timeout, an error
   or another `api` fails the mod for good (**failed**).
3. It runs. Coqo sends requests and notifications (below); the mod sends
   its own.
4. `shutdown` (request, 2 s): answer `{}`. Coqo then closes stdin and stops
   the process group (`SIGTERM`, `SIGKILL` 3 s later). Exit when stdin
   closes. Coqo stops a mod when it is turned off, removed, updated or
   restarted, and when the daemon exits.

The states the user sees: **off**, **starting**, **running**, **stopped**,
**crashed**, **failed** (bad manifest, missing program, failed handshake),
**needs consent**.

**Coqo → mod**

| Message | Kind | Params → result |
|---|---|---|
| `initialize` | request, 10 s | above → `{ api }` |
| `shutdown` | request, 2 s | `{}` → `{}` |
| `view/open` | notification | `{ instance, view, kind: "tab" \| "pane", workspace, params }` |
| `view/close` | notification | `{ instance }` |
| `view/event` | request, 10 s | `{ instance, id, kind, value?, values }` → `{ action? }` |
| `command/run` | request, 30 s | `{ command, workspace? }` → `{ action? }` |
| `tool/call` | request, 120 s | `{ tool, workspace, args }` → `{ text, json?, isError? }` |
| `settings/changed` | notification | `{ settings, missing }` |
| `coqo/event` | notification | `{ subscription, seq, event }` |
| `coqo/subscriptionEnded` | notification | `{ subscription, error? }` |
| `question/answered` | notification | `{ question, answer? }` (`questions.write`) |
| `edit/resolved` | notification | `{ proposal, outcome, changed? }` (`edits.propose`) |

Answer every request, with a result or a JSON-RPC error; one you don't
handle with `-32601`.

**Mod → Coqo**

| Message | Kind | Params |
|---|---|---|
| `view/render` | notification | `{ instance, tree, title? }` |
| `status/set` | notification | `{ item, text, tone?, icon?, tooltip?, onClick?, workspace? }` |
| `log` | notification | `{ level: "error" \| "warn" \| "info" \| "debug", message }` |
| an allowed method | request | its params → its result ([Permissions](#permissions)) |
| `coqo/subscribe` | request | `{ topic, params }` → `{ subscription, head }` |
| `coqo/unsubscribe` | request | `{ subscription }` |

**Errors** a mod may get: `MOD_FORBIDDEN` 2809 (not granted, or a write's
path refused), `MOD_BUSY` 2810 (a limit), `INVALID_PARAMS` -32602, and each
method's own (`NOT_A_REPOSITORY` 1601, `NOT_FOUND` 1004, `GIT_FAILED` 1603,
`SAVE_CONFLICT` 1205, …; `coqo-protocol.ts` has `ErrorCodes`).

## Calling Coqo

Requests are ordinary JSON-RPC: pick an id, send, wait for the answer with
that id. Coqo answers in any order. Every workspace is visible to the mod
(with `workspace.read`): `workspace/list` gives them, with `open` for the
ones open now; `workspace/get { id }` gives one's roots; the topic
`workspace/lifecycle` tells of workspaces opening, closing, changing and
being removed (see below). Methods name a
`workspace` id and usually a `root` (a number from the workspace's
`roots`).

Topics stream. `coqo/subscribe { topic: "git/changes", params: { workspace } }`
answers `{ subscription }`, then `coqo/event { subscription, event }`
notifications follow until you `coqo/unsubscribe` or Coqo ends it with
`coqo/subscriptionEnded` (a closed workspace, a finished search). The
topics: `workspace/lifecycle`, `fs/changes`, `git/changes`,
`sessions/changes`, and `search/run`,
whose subscription *is* the search: `files` events, then one `done` event
with the summary, then the end. Starting another search means unsubscribing
from the last.

`workspace/lifecycle` takes `params: {}` and sends `{ type: "opened" |
"closed" | "changed", workspace }` (a `WorkspaceInfo`, as `workspace/get`
gives it) and `{ type: "removed", id }`, for every workspace. It is
`workspace/events` without the state entries (a workspace's tabs and layout
belong to the UI), which is why that topic is not open to mods. Subscribe
before you call `workspace/list`, so a workspace opening in between is not
missed, and follow each once. It starts live; pass `since` (an event's
`seq`) to resume.

Coqo sends a subscription's first event only after the answer that gave its
id. But both can arrive together: see [Pitfalls](#pitfalls).

`git/changes` events (`{ root, kinds }`) carry no data: read again what you
show. Several come in a burst; wait a little (git-glance waits 100 ms) and
read once.

## Views

A pane or tab is a **view**. Each `(view, workspace, params)` is one
**instance**, shared by every window that shows it.

1. Coqo sends `view/open { instance, view, kind, workspace, params }` when
   the first window shows it. `params` is what `open_tab` gave (`null` for
   panes).
2. The mod sends `view/render { instance, tree }`, and again whenever
   something changes: each tree replaces the last. A tab may send `title`.
   Coqo keeps only the latest tree and draws at most one every 50 ms.
3. Coqo sends `view/close { instance }` when the last window closes it.

After a restart (a crash, **Restart**, an update) Coqo sends `view/open`
again for every instance still shown. Keep no state you can't rebuild.

### The view tree

A tree is one node: an object with a `type`. Children go in `children`.
Unknown fields are ignored. A mod never sets a colour, font or size; `tone`
picks one of the theme's.

| `type` | Fields | Draws |
|---|---|---|
| `stack` | `children`, `direction` (`vertical` default, `horizontal`), `gap` (`none`, `small`, `normal` default) | A column or a row |
| `section` | `title`, `children`, `collapsed`, `actions` (buttons) | A titled group that folds |
| `heading` | `text`, `level` (1–3) | A heading |
| `text` | `text`, `tone`, `mono` | A paragraph |
| `markdown` | `text` | Markdown; images show their alt text; links open as `open_url` |
| `code` | `text`, `language` | A code block with Coqo's syntax colours |
| `badge` | `text`, `tone` | A small pill |
| `progress` | `value` (0–1; absent: a spinner), `label` | A bar or a spinner |
| `list` | `children` (rows), `empty` (text when none) | Rows |
| `row` | `key`, `title`, `detail`, `description`, `icon`, `status`, `badges`, `onClick`, `actions`, `children`, `expanded` | A one-line row: status dot, icon, title, `detail` on the right, badges, and `actions` (buttons) while hovered. `description` is in the tooltip. Rows with `children` are a tree. |
| `table` | `columns` (`id`, `title`, `align`: `start`, `center`, `end`), `rows` (`key`, `cells`, `onClick`) | A table; a cell is a string or a `{ text, tone }` badge |
| `empty` | `icon`, `title`, `text`, `action` (a button node) | An empty state |
| `button` | `id`, `label`, `style` (`primary`, `secondary` default, `danger`), `icon`, `disabled`, `action` | A button |
| `input` | `id`, `value`, `placeholder`, `multiline`, `secret` | A text field |
| `select` | `id`, `options` (`value`, `label`), `value` | A dropdown |

- `tone`: `default`, `muted`, `ok`, `warn`, `error`, `info`. A row's
  `status`: `ok`, `warn`, `error`, `info`, `running` (a spinner).
- Headings, section titles, row titles and details, table cells and button
  labels are one line, cut with an ellipsis; the whole text is in the
  tooltip. Keep them short and put the rest in `description`.
- `initialize`'s `primitives` lists the node and action types this Coqo
  draws.

### Actions

A button's `action`, and a row's or table row's `onClick`, is an action:

| `type` | Fields | Does |
|---|---|---|
| `event` | `id` | Sends `view/event` to the mod. A button with an `id` and no `action` sends this. |
| `open_file` | `path`, `line`, `column` | Opens a file of the view's workspace at a 1-based line and column. `path` is relative to the first root, or absolute inside a root. |
| `open_diff` | `path` or `commit`, `root` | A file's working-tree diff, or a commit. `root` is a root's path, name or id; the first root without it. |
| `open_url` | `url` | Opens an `http` or `https` URL in the browser. |
| `open_tab` | `tab`, `params` | Opens one of this mod's tabs; `params` reach `view/open`. |
| `open_settings` | | Opens this mod's settings in Settings → Mods. |
| `command` | `id` | Runs one of this mod's commands. |
| `open_proposal` | `proposal` | Opens one of this mod's proposed edits for review (`edits.propose`). |

An action Coqo refuses (a path outside the workspace, another mod's tab)
does nothing but say why in the window. A mod acts only in answer to the
user: actions come from what they clicked, or from the answer to
`view/event` or `command/run`, performed in the window the gesture came
from. An answer can't be another `event` or `command`: return the action
the command would have led to (for a command with a `tab`, `open_tab`).

### Events

`view/event { instance, id, kind, value?, values }`:

- `kind` is `click` (a button, a row), `submit` (Enter in a single-line
  `input`; `id` is the input's) or `change` (a `select`).
- `values` holds every `input` and `select` of the view by id, as that
  window has them. A form is inputs plus a button; read `values` on the
  button's event.
- Answer `{}` or `{ action }`. Re-render if the state changed.
- An event `id` is at most 256 bytes. Don't put a file path in it: keep a
  map from a short id to the path (git-glance's `stage:3`).

**What the window keeps.** Typed text by input `id` across renders: a
render whose `value` differs from the previous render's replaces the text;
the same `value` leaves the user's text alone. Folded sections by `title`,
expanded rows by `key`.

**A mod can't break the window.** A node with an unknown `type` or a field
of the wrong type is skipped, and the view ends with "Coqo skipped 2 parts
of this view" (the reasons in its tooltip and in `mod_check`). A tree over
the limits isn't drawn: the view says it is too large and the log says why.

## Commands, status items and tools

**Commands** appear in the palette as `<title>`, under the mod's name, with
the id `mod.<id>.<command>` for `keybindings.toml`. One with `tab` opens the
tab without asking the mod. Any other sends `command/run { command,
workspace? }`; answer `{ action? }`.

**Status items** show nothing until the mod sets them:

```js
notify("status/set", {
  item: "changed", workspace, text: "3 changed", icon: "git-branch",
  tooltip: "3 changed files in demo", onClick: { type: "open_tab", tab: "glance" },
});
```

- `text`: one line, at most 60 characters; `""` hides the item.
- `workspace`: set, the value is that workspace's, shown only in windows on
  it (and `""` hides it there); without it, every window shows it. A
  workspace's values go when it closes.
- `onClick`: any action but `event` (a status item has no view); use a
  `command` to have the mod decide.
- `onClick` is at most 8 KiB of JSON; `workspace` must be an open one, and
  one item has values for at most 32 workspaces.
- At most 20 `status/set`s a second: the rest are dropped (the log says so
  once). Set what changed, not the same value in a loop.
- A refused `status/set` (an undeclared item, a long text, an `event`) is a
  warning in the log; nothing changes.
- Items are cleared when the process goes. **Set them again after every
  start.**

**Tools** are offered to the agents in Coqo while the mod runs, named
`<id with dots as _>__<name>` (`example_git-glance__recent_commits`; the
whole name at most 64 characters), with the manifest's description and
schema. Coqo checks the arguments against `input_schema` first, then sends
`tool/call { tool, workspace, args }`, where `workspace` is the agent's.
Answer within 120 s:

- `{ text, json? }`: `text` for the model; `json`, if given, an object
  (agents that read structured results get it);
- `{ text, isError: true }`: a tool error the model sees;
- a JSON-RPC error: the model sees "The mod … answered with an error: …".

Write the description for the model: what it returns, and when to use it.

## Limits

| What | Limit |
|---|---|
| Manifest | 64 KiB |
| Declared in the manifest | 64 tabs, 64 panes, 64 commands, 16 status items, 64 tools, 30 settings |
| A line from the mod | 4 MiB |
| A view tree | 1 MiB of JSON, 5,000 nodes, 32 levels |
| Counted as nodes | a table's columns, rows and cells (one per column), a row's badges, a select's options |
| Drawn at most | 32 table columns, 8 badges a row, 200 options a select |
| A string in a tree | 64 KiB (longer is cut) |
| An event id | 256 bytes |
| Requests waiting for an answer | 64 per process (`MOD_BUSY` beyond) |
| Subscriptions | 32 per process, a running search included |
| Status item | 60 characters, one line; tooltip 1,000 |
| `initialize` / `shutdown` | 10 s / 2 s |
| `view/event` / `command/run` / `tool/call` | 10 s / 30 s / 120 s |
| Log | 2,000 lines kept, each cut at 8 KiB |
| Restarts | 5 in a row, backoff 1 s doubling to 30 s |
| Installed folder | 64 MiB, 20,000 files, no symlinks |

## Shipping and publishing

**Ship what you run.** Coqo never runs `npm install`, `pip install` or a
build: that would run code nobody agreed to. Commit everything the mod
runs: a dependency-free script like git-glance, or a bundle (one esbuild
output) committed to the repository. A `run` that fetches code at start
(`npx …`, `uv run` with inline dependencies) is your choice and the
consent dialog shows it, but what it fetches isn't pinned by the commit.

`node` and `python3` are found on the user's `PATH`. A missing one shows
"Can't start: `node` was not found" on the card. Say what you need in your
README.

**Publishing** a mod is a public git repository:

- `coqo-mod.toml` at its root, or in a folder that users name when they
  install (`owner/repo#folder`, or the folder field of the install dialog);
- the **`coqo-mods`** topic on the repository, so it shows in Settings →
  Mods → **Browse**. That list is GitHub's topic search, nothing more: Coqo
  reviews nothing, and says so above the list.

**Installing** takes `owner/repo[@ref][#folder]`, a GitHub URL (also
`…/tree/<ref>/<folder>`), or any git URL the user's `git` can fetch.
Private repositories work through the user's own git credentials. Coqo
resolves the ref to one commit, reads the manifest there, shows what runs
and what it asks for, and on **Install** exports that commit's folder,
read-only, into its store. Submodules, LFS files and symlinks aren't
installed; `.gitattributes` can't hide or rewrite files.

**Pinned, never updated by itself.** The installed commit is what runs until
the user updates. Coqo checks the tracked branch or tag every day and shows
"12 commits behind main", or "v1.4.0 available" for a mod that tracks a
SemVer tag, with **Review changes** (the compare view on the host) next to
**Update…**. An update that changes `api`, `run`, `permissions` or `tools`
needs consent again; one that only changes code doesn't, so users read the
diff. **Roll back** returns to the commit before. A repository moved or
replaced on github.com is refused.

So: tag releases with SemVer, keep the history linear, and say in the
changelog when permissions change.

## The Claude policy

Coqo launches the user's own, unmodified Claude Code and never touches its
credentials (PLAN §7.3). Mods are held to the same rule:

- a mod must not read Claude's credentials (`~/.claude` and the keychain
  entries Claude Code keeps), wrap or replace the `claude` binary, or proxy
  its traffic;
- Coqo gives a mod no Claude or API keys in its environment, no session's
  MCP token, and no method that drives an agent; mod writes can't reach a
  workspace's `.claude` folder, so a mod can't add hooks or settings to
  Claude Code through Coqo.

Coqo can't stop a program that runs as the user from breaking this, which
is part of what the consent dialog says. A mod that does breaks Coqo's
rules, and users should not install it.

## A walk through git-glance

[`examples/mods/git-glance`](../../examples/mods/git-glance/) is one
`main.js` for Node 18 or newer, with no dependencies.

![Git glance: the Recent pane, the Glance tab after a search, and the status item, dark](screenshots/git-glance-dark.png)
![The same, light](screenshots/git-glance-light.png)

**The manifest** asks for `workspace.read` (the workspaces, search),
`git.read` (log, status, changes) and `git.write` (Stage). It declares a
pane, a tab, a command that opens the tab, a status item, a tool and a
setting, and no network.

**Talking JSON-RPC** takes 60 lines: `send`, `notify` and `log` write one
line each; `call(method, params)` sends a request with a new id and returns
a promise that the answer with that id settles; `subscribe(topic, params,
onEvent, onEnded)` wraps `coqo/subscribe`; `receive` routes each line to the
answer it settles, a notification handler, or a request handler whose
return value (or thrown error) is the answer.

**Start.** `initialize` keeps the `commits` setting and answers
`{ api: 1 }`. Then (`setImmediate`, after the answer is out) it lists the
workspaces and follows each open one.

**Following a workspace** (`follow`): `workspace/get` for its roots,
`coqo/subscribe` to `git/changes`, then `refresh`: `git/status` and
`git/log { limit: commits }` on the first root. A `NOT_A_REPOSITORY` error
is kept as such and drawn as an `empty` state. Each `git/changes` event for
that root schedules a refresh 100 ms later. When Coqo ends the subscription
(the workspace closed), the workspace is forgotten and its status item
hidden. A workspace opened later is followed when `workspace/lifecycle`
says `opened`, with no view open; the first view that shows one the mod
hasn't heard of follows it too.

**Drawing** (`renderWorkspace`) renders every open instance of that
workspace and sets its status item with `workspace`, so each window counts
its own workspace's changes.

- The pane is a `list` of `row`s: the subject, how long ago as `detail`,
  the short id and author as `description`, refs as badges. Each row's
  `onClick` is an `event` (`commit:<oid>`); `view/event` answers it with
  `{ type: "open_diff", commit, root }`. A row could carry `open_diff`
  itself; the event shows the round trip.
- The tab is two `section`s. **Changed files** is a `list` of rows, each
  opening the file (`open_file` with an absolute path inside the root) and,
  with unstaged changes, a **Stage** button in `actions` (`stage:<n>`, a
  short id for the path). **Search** is an `input` and a `button` in a
  horizontal `stack`, then a `table` of matches whose rows open the file at
  the line.

**Stage** calls `git/stage { workspace, root, paths }` with the path as
`git/status` gave it. A refusal (`MOD_FORBIDDEN`) is drawn above the list.
It doesn't refresh: `git/changes` reports the index change, and the refresh
that follows draws the file as staged.

**Search** reads the query from the event's `values.query` (the button) or
`value` (Enter in the field), unsubscribes from the last search, and
subscribes to `search/run`. `files` events add matches and redraw; `done`
gives the summary.

**The tool** (`tool/call` for `recent_commits`) reads `git/log` for the
agent's workspace and answers `{ text, json: { commits } }`, or
`{ text, isError: true }` outside a repository.

**Settings** arrive in `settings/changed`; it re-reads every workspace with
the new `commits`.

![Git glance's card in Settings → Mods with its setting open, dark](screenshots/git-glance-settings-dark.png)
![The same, light](screenshots/git-glance-settings-light.png)

`crates/coqod/tests/it/mods/sample.rs` installs it from a local git
repository pinned to a commit and drives all of the above; it is a good
place to see the messages in order.

## Pitfalls

What went wrong, or nearly, while writing git-glance and the mods before
it:

- **Events before your handler.** A subscription's first event can arrive
  in the same read as the answer to `coqo/subscribe`. Node's `readline`
  hands over every line of a read before an `await` resumes, so a handler
  registered after `await subscribe(…)` misses it. Keep events for unknown
  subscription ids and replay them once the subscription is registered
  (git-glance's `early`), or register synchronously when the answer is
  routed.
- **stdout is the protocol.** A stray `console.log` is a log line, not a
  crash, but a library that prints a progress bar fills the log. Use
  `console.error` or `log`.
- **Answer every request.** An unanswered `view/event` is "didn't answer in
  time" in the view after 10 s; an unanswered `tool/call` holds the agent for
  120 s. Catch errors and answer them.
- **Unhandled promise rejections exit Node.** A crash loop ends in
  **crashed** after five. Catch at the top of every async entry point.
- **Event ids are short.** At most 256 bytes; map paths to short ids.
- **Tables hold text and badges only.** A button per line needs `row`s
  with `actions`; a table row has only `onClick`.
- **Actions in answers run where the user clicked.** A mod can't open
  anything on its own; return the action from `view/event` or
  `command/run`.
- **Paths.** Git paths are repository-relative; `open_file` wants a path
  relative to the first root or absolute inside a root; search results are
  relative to their `root`. Build absolute paths from `workspace/get`'s
  roots or `git/status`'s `repo.workdir`, and stay inside the root.
- **Status items vanish on restart.** Set them after every start, and per
  workspace with `workspace`.
- **Never log settings.** A secret setting arrives in the same object.
- **Workspaces opened later.** `workspace/list` is a snapshot. Subscribe to
  `workspace/lifecycle` (before listing) to hear of a workspace opening,
  closing or being removed; a view, command or tool call may also name one
  you haven't heard of, so look it up with `workspace/get` then.
- **One process for everything.** Key your state by workspace and by view
  instance, never by "the" workspace.
- **Icons**: only the names above. `ticket`, say, draws nothing.
