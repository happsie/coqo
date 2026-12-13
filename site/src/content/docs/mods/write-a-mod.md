---
title: Write a mod
description: A manifest, a program that speaks JSON-RPC, and a view tree are all a mod needs.
---

A mod is a folder with a `coqo-mod.toml` manifest and a program. Coqo starts the program and talks to it over stdin and stdout, one JSON-RPC message per line.

## A minimal mod

`coqo-mod.toml`:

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
      tree: { type: "text", text: "Hello from a mod" },
    } });
  else if (m.id !== undefined)
    send({ id: m.id, error: { code: -32601, message: `${m.method} isn't handled` } });
}).on("close", () => process.exit(0));
```

Load it with Settings → **Mods** → **Install mod** → **From a local folder (development)…**, then **Turn on**.

## The manifest

- `api`, `id`, `name`, `version` and `run` are required. `api` is `1`.
- `id` has two or more dot-separated parts of lowercase letters, digits and `-`, such as `acme.deploys`. It never changes.
- `coqo` under `[permissions]` lists what the mod asks Coqo for, such as `["workspace.read", "git.read"]`. See [Install and permissions](/coqo/mods/install-and-permissions/).
- `[[panes]]`, `[[tabs]]`, `[[commands]]`, `[[status_items]]`, `[[tools]]` and `[[settings]]` declare what it adds. Each pane, tab and command needs an `id` and a `title`.

## Views

Coqo sends `view/open` when a pane or tab is shown. Send `view/render` with that `instance` and a tree. Each tree replaces the last. The node types are `stack`, `section`, `heading`, `text`, `markdown`, `code`, `badge`, `progress`, `list`, `row`, `table`, `empty`, `button`, `input` and `select`. A mod never sets colours or fonts.

## Events

A click sends `view/event` with the element `id` and the current input values. Answer `{}`, or `{ "action": ... }` to open a file, a diff, a URL or a tab. Answer every request. Use stderr for logs, never stdout.

## Develop

After a change, use **Restart** in the card's `⋯` menu. **Show log** opens the mod's log. The sample mod, [`examples/mods/git-glance`](https://github.com/happsie/coqo/tree/main/examples/mods/git-glance), uses a pane, a tab, a command, a status item, a tool and a setting.

To publish, put the mod in a public git repository with the `coqo-mods` topic. Commit everything it runs, because Coqo never runs `npm install`.

The full reference, with every method, permission and limit, is in [`docs/mods/`](https://github.com/happsie/coqo/blob/main/docs/mods/README.md).
