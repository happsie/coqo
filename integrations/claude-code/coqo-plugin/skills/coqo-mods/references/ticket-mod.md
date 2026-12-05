# Worked example: a ticket mod

A small mod for a Jira-style tracker: the user's open tickets in a pane,
one ticket in a tab, a command to refresh. Its host and token are mod
settings, so the token lives in the keychain. It asks Coqo for no
permission at all: everything it shows comes from the tracker.

## `coqo-mod.toml`

```toml
api = 1
id = "acme.tickets"
name = "Tickets"
version = "0.1.0"
description = "Your open tickets from a Jira-style tracker, and each one in a tab."
run = ["node", "main.js"]

[permissions]
network = ["The tracker address you set"]

[[panes]]
id = "tickets"
title = "Tickets"
icon = "circle-dot"

[[tabs]]
id = "ticket"
title = "Ticket"
icon = "file-text"

[[commands]]
id = "refresh"
title = "Tickets: Refresh"

[[settings]]
key = "host"
title = "Tracker address"
type = "string"
https = true
required = true
placeholder = "https://acme.atlassian.net"

[[settings]]
key = "token"
title = "API token"
description = "A personal access token. Coqo keeps it in your keychain."
type = "secret"
required = true

[[settings]]
key = "query"
title = "Query"
description = "Which tickets the pane lists (JQL)."
type = "string"
default = "assignee = currentUser() AND resolution = Unresolved ORDER BY updated DESC"
```

## `main.js`

Copy `starter.js` to `main.js` and replace everything below "Your mod" with
this:

```js
// ---- Your mod -----------------------------------------------------------------

/** @type {Record<string, any>} */
let settings = {};
/** @type {string[]} */
let missing = [];
/** The pane's state. One list for every workspace: it is the user's, not the workspace's. */
let tickets = /** @type {any[] | null} */ (null);
let error = /** @type {string | null} */ (null);
/** Tickets opened in a tab, by key. @type {Map<string, any>} */
const details = new Map();
/** Open views: instance → view/open params. @type {Map<number, any>} */
const views = new Map();

function readSettings(params) {
  settings = params.settings ?? {};
  missing = params.missing ?? [];
}

requests.initialize = (params) => {
  readSettings(params);
  setImmediate(() => load().catch((e) => log("error", `Load: ${e.message}`)));
  return { api: 1 };
};

notifications["settings/changed"] = (params) => {
  readSettings(params);
  details.clear();
  load().catch((e) => log("error", `Load: ${e.message}`));
};

notifications["view/open"] = (params) => {
  views.set(params.instance, params);
  render(params.instance);
  if (params.view === "ticket") loadTicket(params.params?.key).catch((e) => log("error", e.message));
};
notifications["view/close"] = (params) => views.delete(params.instance);

requests["command/run"] = async () => {
  await load();
  return {};
};

requests["view/event"] = async (params) => {
  if (params.id === "refresh") await load();
  return {};
};

/** GET a path of the tracker's REST API. The error never holds the token. */
async function tracker(path) {
  const response = await fetch(new URL(path, settings.host), {
    headers: { Authorization: `Bearer ${settings.token}`, Accept: "application/json" },
    signal: AbortSignal.timeout(15000),
  });
  if (response.status === 401) throw new Error("The tracker refused the token");
  if (!response.ok) throw new Error(`The tracker answered ${response.status}`);
  return response.json();
}

async function load() {
  if (missing.length > 0) return renderAll();
  error = null;
  try {
    const jql = encodeURIComponent(settings.query ?? "");
    const found = await tracker(`/rest/api/2/search?jql=${jql}&maxResults=100&fields=summary,status,priority`);
    tickets = found.issues;
  } catch (e) {
    error = /** @type {Error} */ (e).message;
  }
  renderAll();
}

/** @param {string | undefined} key */
async function loadTicket(key) {
  if (!key || details.has(key) || missing.length > 0) return;
  try {
    details.set(key, await tracker(`/rest/api/2/issue/${encodeURIComponent(key)}?fields=summary,status,description`));
  } catch (e) {
    details.set(key, { error: /** @type {Error} */ (e).message });
  }
  renderAll();
}

function renderAll() {
  for (const instance of views.keys()) render(instance);
}

/** @param {number} instance */
function render(instance) {
  const view = views.get(instance);
  if (!view) return;
  if (missing.length > 0) {
    notify("view/render", { instance, tree: setup() });
  } else if (view.view === "tickets") {
    notify("view/render", { instance, tree: pane() });
  } else {
    const key = view.params?.key;
    notify("view/render", { instance, tree: tab(key), title: key ?? "Ticket" });
  }
}

function setup() {
  return {
    type: "empty",
    icon: "settings",
    title: "Set up Tickets",
    text: "Add your tracker's address and an API token.",
    action: { type: "button", id: "setup", label: "Open settings", style: "primary", action: { type: "open_settings" } },
  };
}

function pane() {
  if (error) {
    return {
      type: "empty",
      icon: "circle-alert",
      title: "Can't load tickets",
      text: error,
      action: { type: "button", id: "refresh", label: "Try again", icon: "refresh-cw" },
    };
  }
  if (!tickets) return { type: "progress", label: "Loading tickets" };
  const rows = tickets.map((t) => ({
    type: "row",
    key: t.key,
    title: t.fields.summary,
    detail: t.key,
    description: `${t.key} · ${t.fields.status.name}${t.fields.priority ? ` · ${t.fields.priority.name}` : ""}`,
    status: t.fields.status.statusCategory?.key === "indeterminate" ? "info" : undefined,
    onClick: { type: "open_tab", tab: "ticket", params: { key: t.key } },
  }));
  return {
    type: "section",
    title: plural(rows.length, "ticket", "tickets"),
    actions: [{ type: "button", id: "refresh", label: "Refresh", icon: "refresh-cw" }],
    children: [{ type: "list", empty: "No open tickets", children: rows }],
  };
}

/** @param {string | undefined} key */
function tab(key) {
  if (!key) return { type: "empty", icon: "file-text", title: "No ticket", text: "Open one from the Tickets pane." };
  const t = details.get(key);
  if (!t) return { type: "progress", label: `Loading ${key}` };
  if (t.error) return { type: "text", tone: "error", text: `Can't load ${key}: ${t.error}` };
  return {
    type: "stack",
    children: [
      { type: "heading", level: 1, text: `${key} ${t.fields.summary}` },
      { type: "badge", text: t.fields.status.name, tone: "info" },
      { type: "markdown", text: t.fields.description || "_No description._" },
      { type: "button", id: "browse", label: "Open in browser", icon: "globe", action: { type: "open_url", url: new URL(`/browse/${key}`, settings.host).href } },
    ],
  };
}

/** "1 ticket", "3 tickets". */
function plural(n, one, many) {
  return `${n} ${n === 1 ? one : many}`;
}
```

## What the pane draws

With one ticket, `pane()` sends this tree. Check one like it with
`mod_check { path, tree }`:

```json
{
  "type": "section",
  "title": "1 ticket",
  "actions": [{ "type": "button", "id": "refresh", "label": "Refresh", "icon": "refresh-cw" }],
  "children": [
    {
      "type": "list",
      "empty": "No open tickets",
      "children": [
        {
          "type": "row",
          "key": "ACME-12",
          "title": "Login page times out",
          "detail": "ACME-12",
          "description": "ACME-12 · In Progress · High",
          "status": "info",
          "onClick": { "type": "open_tab", "tab": "ticket", "params": { "key": "ACME-12" } }
        }
      ]
    }
  ]
}
```

## Choices worth copying

- **No `permissions.coqo`.** It reads nothing of the workspace, so it asks
  for nothing. It names its network use in `permissions.network`.
- **Settings, not files.** The host and token come from `initialize` and
  `settings/changed`; a missing one draws the setup state with
  `open_settings`. Errors say what failed, never the token or the URL with
  it.
- **Actions where the target is known.** A row opens its tab with
  `open_tab` and `params`; only Refresh, which the mod must do, is an
  event.
- **Every state has a tree**: setup, loading, error with a retry, an empty
  list with its text, and the list.
- **The README** says it needs Node 18 or newer, which tracker APIs it
  calls, and how to create the token.
