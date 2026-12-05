// SPDX-License-Identifier: Apache-2.0
// @ts-check
//
// Git glance: Coqo's sample mod (docs/mods/README.md walks through it).
//
// - The pane "Recent" lists the workspace's last commits; a click
//   opens the commit's diff. How many is the setting "Commits to show".
// - The tab "Glance" lists the changed files, each opening the file, with
//   Stage on the ones that have unstaged changes, and searches the
//   workspace.
// - The status item counts the changed files.
// - The tool `recent_commits` gives agents the same commits.
//
// One file, no dependencies, Node 18 or newer: what the pinned commit holds
// is exactly what runs. It speaks JSON-RPC 2.0 on stdin and stdout, one
// message per line. Nothing else may be written to stdout; logs go through
// the `log` notification.
//
// The types come from Coqo's generated protocol/ts/coqo-mod.ts. A mod in
// its own repository copies that file next to main.js.

/** @typedef {import("../../../protocol/ts/coqo-mod").InitializeParams} InitializeParams */
/** @typedef {import("../../../protocol/ts/coqo-mod").SettingsChangedParams} SettingsChangedParams */
/** @typedef {import("../../../protocol/ts/coqo-mod").ViewOpenParams} ViewOpenParams */
/** @typedef {import("../../../protocol/ts/coqo-mod").ViewCloseParams} ViewCloseParams */
/** @typedef {import("../../../protocol/ts/coqo-mod").ViewEventParams} ViewEventParams */
/** @typedef {import("../../../protocol/ts/coqo-mod").ViewNode} ViewNode */
/** @typedef {import("../../../protocol/ts/coqo-mod").ViewAction} ViewAction */
/** @typedef {import("../../../protocol/ts/coqo-mod").ActionResult} ActionResult */
/** @typedef {import("../../../protocol/ts/coqo-mod").ToolCallParams} ToolCallParams */
/** @typedef {import("../../../protocol/ts/coqo-mod").ToolCallResult} ToolCallResult */
/** @typedef {import("../../../protocol/ts/coqo-mod").StatusSetParams} StatusSetParams */
/** @typedef {import("../../../protocol/ts/coqo-mod").ModRequests} ModRequests */
/** @typedef {import("../../../protocol/ts/coqo-mod").ModTopics} ModTopics */
/** @typedef {import("../../../protocol/ts/coqo-mod").WorkspaceRoot} WorkspaceRoot */
/** @typedef {import("../../../protocol/ts/coqo-mod").LogCommit} LogCommit */
/** @typedef {import("../../../protocol/ts/coqo-mod").StatusEntry} StatusEntry */
/** @typedef {import("../../../protocol/ts/coqo-mod").FileMatches} FileMatches */

"use strict";

const readline = require("node:readline");

// ---- JSON-RPC over stdio ----------------------------------------------------

/** @param {object} message */
function send(message) {
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n");
}

/** @param {string} method @param {unknown} params */
function notify(method, params) {
  send({ method, params });
}

/**
 * A line in the mod's log (Settings → Mods → Show log). Never log a
 * setting's value: a secret setting arrives the same way.
 * @param {"error" | "warn" | "info" | "debug"} level @param {string} message
 */
function log(level, message) {
  notify("log", { level, message });
}

/** An error coqod answered: `code` is the JSON-RPC code, `MOD_FORBIDDEN` 2809. */
class RpcError extends Error {
  /** @param {{ code: number, message: string, data?: unknown }} e */
  constructor(e) {
    super(e.message);
    this.code = e.code;
    this.data = e.data;
  }
}

let nextId = 1;
/** @type {Map<number, { resolve: (v: any) => void, reject: (e: RpcError) => void }>} */
const waiting = new Map();

/**
 * Call one of Coqo's methods. The permission it needs must be in the
 * manifest and granted, or the answer is `MOD_FORBIDDEN`.
 * @template {keyof ModRequests} M
 * @param {M} method @param {ModRequests[M]["params"]} params
 * @returns {Promise<ModRequests[M]["result"]>}
 */
function call(method, params) {
  return request(method, params);
}

/** @param {string} method @param {unknown} params @returns {Promise<any>} */
function request(method, params) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve, reject });
    send({ id, method, params });
  });
}

/** @type {Map<number, { event: (e: any) => void, ended: () => void }>} */
const subscriptions = new Map();
/**
 * What came for a subscription before its handlers were in place. Coqo
 * sends a subscription's first event only after the answer that gave its
 * id, but both can arrive in one read, and readline hands over every line
 * of a read before an `await` resumes.
 * @type {Map<number, Array<() => void>>}
 */
const early = new Map();

/** Handle a subscription's event or end now, or once it is registered. @param {number} id @param {() => void} handle */
function forSubscription(id, handle) {
  if (subscriptions.has(id)) handle();
  else early.set(id, [...(early.get(id) ?? []), handle]);
}

/**
 * Subscribe to one of Coqo's topics. Events never arrive before this
 * resolves, so the handlers are in place for the first one.
 * @template {keyof ModTopics} T
 * @param {T} topic @param {ModTopics[T]["params"]} params
 * @param {(event: ModTopics[T]["event"]) => void} event
 * @param {() => void} [ended] when Coqo ends it (a search that is done, a workspace that closed)
 * @returns {Promise<number>} the subscription's id, for `coqo/unsubscribe`
 */
async function subscribe(topic, params, event, ended = () => {}) {
  const { subscription } = await request("coqo/subscribe", { topic, params });
  subscriptions.set(subscription, { event, ended });
  const waited = early.get(subscription) ?? [];
  early.delete(subscription);
  for (const handle of waited) handle();
  return subscription;
}

/** @param {number} subscription */
async function unsubscribe(subscription) {
  if (!subscriptions.has(subscription)) return;
  // Events already on their way are dropped, not kept for later.
  subscriptions.set(subscription, { event: () => {}, ended: () => {} });
  await request("coqo/unsubscribe", { subscription }).catch(() => {});
  subscriptions.delete(subscription);
  early.delete(subscription);
}

/** @type {Record<string, (params: any) => any>} */
const requests = {
  initialize,
  shutdown: () => ({}),
  "view/event": viewEvent,
  "tool/call": toolCall,
  // The command has a `tab`, so Coqo opens the tab without asking us.
  "command/run": () => ({}),
};

/** @type {Record<string, (params: any) => void>} */
const notifications = {
  "view/open": viewOpen,
  "view/close": viewClose,
  "settings/changed": settingsChanged,
  "coqo/event": (p) => forSubscription(p.subscription, () => subscriptions.get(p.subscription)?.event(p.event)),
  "coqo/subscriptionEnded": (p) =>
    forSubscription(p.subscription, () => {
      const sub = subscriptions.get(p.subscription);
      subscriptions.delete(p.subscription);
      sub?.ended();
    }),
};

/** @param {any} message */
async function receive(message) {
  if (message.method === undefined) {
    const pending = waiting.get(message.id);
    waiting.delete(message.id);
    if (message.error) pending?.reject(new RpcError(message.error));
    else pending?.resolve(message.result);
    return;
  }
  if (message.id === undefined) {
    notifications[message.method]?.(message.params);
    return;
  }
  const handler = requests[message.method];
  if (!handler) {
    send({ id: message.id, error: { code: -32601, message: `${message.method} isn't handled` } });
    return;
  }
  try {
    send({ id: message.id, result: await handler(message.params) });
  } catch (e) {
    const error = /** @type {Error} */ (e);
    log("error", `${message.method}: ${error.stack ?? error.message}`);
    send({ id: message.id, error: { code: -32603, message: error.message } });
  }
}

// ---- State ------------------------------------------------------------------

/** "Commits to show". */
let commits = 20;

/**
 * What the mod knows about a workspace it follows: its first root, the
 * commits and changes there, and the git/changes subscription that keeps
 * them fresh.
 * @typedef {{
 *   id: string,
 *   name: string,
 *   roots: WorkspaceRoot[],
 *   root: WorkspaceRoot,
 *   subscription?: number,
 *   repo?: { workdir: string, prefix: string },
 *   commits: LogCommit[],
 *   changes: StatusEntry[],
 *   notRepository: boolean,
 *   error?: string,
 *   loaded: boolean,
 *   refreshing?: ReturnType<typeof setTimeout>,
 *   stageError?: string,
 *   search?: Search,
 * }} Workspace
 */

/**
 * A search in the tab, as its results stream in.
 * @typedef {{
 *   query: string,
 *   subscription?: number,
 *   files: FileMatches[],
 *   done: boolean,
 *   summary?: { files: number, matches: number, limit_hit: boolean },
 *   error?: string,
 * }} Search
 */

/** @type {Map<string, Workspace>} */
const workspaces = new Map();
/** @type {Map<string, Promise<Workspace>>} */
const following = new Map();
/** Workspaces the mod couldn't follow, and why. @type {Map<string, string>} */
const failed = new Map();

/** Open views: instance → what it shows. @type {Map<number, ViewOpenParams>} */
const views = new Map();

/**
 * Stage buttons carry a short id, not the path: an event id is at most
 * 256 bytes, and a path can be longer.
 * @type {Map<string, number>}
 */
const stageIds = new Map();
/** @type {Map<number, string>} */
const stagePaths = new Map();

/** @param {string} path */
function stageId(path) {
  let id = stageIds.get(path);
  if (id === undefined) {
    id = stageIds.size + 1;
    stageIds.set(path, id);
    stagePaths.set(id, path);
  }
  return `stage:${id}`;
}

// ---- Lifecycle --------------------------------------------------------------

/** @param {InitializeParams} params */
function initialize(params) {
  readSettings(params.settings);
  // After the answer: Coqo takes calls only once the handshake is done.
  setImmediate(() => start().catch((e) => log("error", `Start: ${e.message}`)));
  return { api: 1 };
}

async function start() {
  // Subscribe first, then list: a workspace opening in between is in one or
  // both, and `follow` takes it once. One opened later is followed when
  // Coqo says so, with no view of ours open.
  await subscribe("workspace/lifecycle", {}, (event) => {
    if (event.type === "opened") follow(event.workspace.id).catch(() => {});
  });
  const { workspaces: all } = await call("workspace/list", null);
  const open = all.filter((w) => w.open);
  await Promise.all(open.map((w) => follow(w.id).catch(() => {})));
  log("info", `Following ${plural(open.length, "workspace", "workspaces")}`);
}

/** @param {SettingsChangedParams["settings"] | undefined} settings */
function readSettings(settings) {
  const n = Number(settings?.commits);
  commits = Number.isInteger(n) && n >= 1 ? Math.min(n, 200) : 20;
}

/** @param {SettingsChangedParams} params */
function settingsChanged(params) {
  readSettings(params.settings);
  for (const ws of workspaces.values()) refresh(ws);
}

/**
 * Start following workspace `id`: its roots, its repository's commits and
 * changes, and `git/changes` to hear when they change.
 * @param {string} id @returns {Promise<Workspace>}
 */
function follow(id) {
  let promise = following.get(id);
  if (!promise) {
    failed.delete(id);
    promise = (async () => {
      const info = await call("workspace/get", { id });
      /** @type {Workspace} */
      const ws = {
        id,
        name: info.name,
        roots: info.roots,
        root: info.roots[0],
        commits: [],
        changes: [],
        notRepository: false,
        loaded: false,
      };
      workspaces.set(id, ws);
      ws.subscription = await subscribe(
        "git/changes",
        { workspace: id },
        (event) => {
          if (event.root === ws.root.id) refreshSoon(ws);
        },
        () => forget(id),
      );
      await refresh(ws);
      return ws;
    })();
    promise.catch((e) => {
      following.delete(id);
      workspaces.delete(id);
      failed.set(id, e.message);
      log("warn", `Can't follow workspace ${id}: ${e.message}`);
    });
    following.set(id, promise);
  }
  return promise;
}

/** The workspace closed (its git/changes subscription ended). @param {string} id */
function forget(id) {
  following.delete(id);
  workspaces.delete(id);
  setStatus(id, "");
}

/** Several changes in a row are one refresh. @param {Workspace} ws */
function refreshSoon(ws) {
  clearTimeout(ws.refreshing);
  ws.refreshing = setTimeout(() => refresh(ws), 100);
}

/** Read the commits and changes again, then draw. @param {Workspace} ws */
async function refresh(ws) {
  const at = { workspace: ws.id, root: ws.root.id };
  try {
    const [status, log] = await Promise.all([
      call("git/status", at),
      call("git/log", { ...at, limit: commits }),
    ]);
    ws.repo = status.repo;
    // Only what is inside the root: Coqo opens and stages nothing outside it.
    const prefix = status.repo.prefix ? status.repo.prefix + "/" : "";
    ws.changes = status.entries.filter((e) => e.path.startsWith(prefix));
    ws.commits = log.commits;
    ws.notRepository = false;
    ws.error = undefined;
  } catch (e) {
    const error = /** @type {RpcError} */ (e);
    ws.notRepository = error.code === NOT_A_REPOSITORY;
    ws.error = ws.notRepository ? undefined : error.message;
    ws.commits = [];
    ws.changes = [];
  }
  ws.loaded = true;
  renderWorkspace(ws);
}

const NOT_A_REPOSITORY = 1601;
const MOD_FORBIDDEN = 2809;

// ---- Views ------------------------------------------------------------------

/** @param {ViewOpenParams} params */
function viewOpen(params) {
  views.set(params.instance, params);
  const ws = workspaces.get(params.workspace);
  if (ws?.loaded) render(params.instance);
  else follow(params.workspace).then(() => render(params.instance), () => render(params.instance));
}

/** @param {ViewCloseParams} params */
function viewClose(params) {
  views.delete(params.instance);
}

/** Draw every view of `ws`, and its status item. @param {Workspace} ws */
function renderWorkspace(ws) {
  for (const [instance, view] of views) {
    if (view.workspace === ws.id) render(instance);
  }
  const n = ws.changes.length;
  setStatus(ws.id, n === 0 ? "" : `${n} changed`, {
    icon: "git-branch",
    tooltip: `${plural(n, "changed file", "changed files")} in ${ws.name}`,
    onClick: { type: "open_tab", tab: "glance" },
  });
}

/**
 * Set the status item for workspace `id`; `""` hides it. With `workspace`,
 * each window shows its own workspace's count.
 * @param {string} workspace @param {string} text @param {Partial<StatusSetParams>} [rest]
 */
function setStatus(workspace, text, rest = {}) {
  notify("status/set", { item: "changed", workspace, text, ...rest });
}

/** @param {number} instance */
function render(instance) {
  const view = views.get(instance);
  if (!view) return;
  const ws = workspaces.get(view.workspace);
  /** @type {ViewNode} */
  let tree;
  const why = failed.get(view.workspace);
  if (!ws && why) tree = { type: "text", tone: "error", text: `Git glance can't read this workspace: ${why}` };
  else if (!ws || !ws.loaded) tree = { type: "progress", label: "Reading the repository" };
  else if (ws.notRepository)
    tree = {
      type: "empty",
      icon: "git-branch",
      title: "No repository",
      text: "This folder isn't in a git repository.",
    };
  else if (view.view === "recent") tree = recentTree(ws);
  else tree = glanceTree(ws);
  notify("view/render", { instance, tree });
}

/** The pane: one row per commit. @param {Workspace} ws @returns {ViewNode} */
function recentTree(ws) {
  /** @type {ViewNode[]} */
  const rows = ws.commits.map((c) => ({
    type: "row",
    key: c.oid,
    title: c.summary,
    detail: ago(c.time),
    description: `${c.oid.slice(0, 7)} · ${c.author}`,
    icon: "circle-dot",
    badges: c.refs.filter((r) => r !== "HEAD").slice(0, 2).map((text) => ({ text, tone: "info" })),
    // An event, so the mod decides what a click opens; a row could also
    // carry `open_diff` itself.
    onClick: { type: "event", id: `commit:${c.oid}` },
  }));
  /** @type {ViewNode[]} */
  const children = [{ type: "list", empty: "No commits yet", children: rows }];
  if (ws.error) children.unshift({ type: "text", tone: "error", text: ws.error });
  return { type: "stack", gap: "small", children };
}

/** The tab: changed files, then search. @param {Workspace} ws @returns {ViewNode} */
function glanceTree(ws) {
  const workdir = ws.repo?.workdir ?? ws.root.path;
  /** @type {ViewNode[]} */
  const files = ws.changes.map((e) => {
    const unstaged = e.unstaged ?? (e.conflict ? "modified" : null);
    const deleted = (e.unstaged ?? e.staged) === "deleted";
    const absolute = `${workdir}/${e.path}`;
    /** @type {ViewAction} */
    const open = deleted ? { type: "open_diff", path: absolute } : { type: "open_file", path: absolute };
    return {
      type: "row",
      key: e.path,
      title: e.path,
      detail: e.conflict ? "conflict" : (unstaged ?? e.staged ?? ""),
      status: e.conflict ? "error" : unstaged ? "warn" : "ok",
      icon: "file",
      badges: e.staged ? [{ text: "staged", tone: "ok" }] : [],
      onClick: open,
      actions:
        unstaged && !e.path.endsWith("/")
          ? [{ type: "button", id: stageId(e.path), label: "Stage", icon: "plus" }]
          : [],
    };
  });
  /** @type {ViewNode[]} */
  const changes = [{ type: "list", empty: "No changes", children: files }];
  if (ws.stageError) changes.unshift({ type: "text", tone: "error", text: ws.stageError });
  return {
    type: "stack",
    children: [
      { type: "section", title: `Changed files · ${files.length}`, children: changes },
      { type: "section", title: "Search", children: searchTree(ws) },
    ],
  };
}

/** @param {Workspace} ws @returns {ViewNode[]} */
function searchTree(ws) {
  const s = ws.search;
  /** @type {ViewNode[]} */
  const nodes = [
    {
      type: "stack",
      direction: "horizontal",
      gap: "small",
      children: [
        { type: "input", id: "query", placeholder: "Search this workspace", value: s?.query ?? "" },
        { type: "button", id: "search", label: "Search", style: "primary", icon: "search" },
      ],
    },
  ];
  if (!s) return nodes;
  if (s.error) {
    nodes.push({ type: "text", tone: "error", text: s.error });
    return nodes;
  }
  /** @type {import("../../../protocol/ts/coqo-mod").TableRow[]} */
  const rows = [];
  for (const file of s.files) {
    const root = ws.roots.find((r) => r.id === file.root) ?? ws.root;
    for (const m of file.matches) {
      if (rows.length >= 200) break;
      rows.push({
        key: `${file.root}:${file.path}:${m.line}:${m.start}`,
        cells: { file: file.path, line: String(m.line + 1), text: m.preview },
        onClick: { type: "open_file", path: `${root.path}/${file.path}`, line: m.line + 1, column: m.start + 1 },
      });
    }
  }
  if (!s.done) nodes.push({ type: "progress", label: `Searching for “${s.query}”` });
  else if (rows.length === 0) nodes.push({ type: "text", tone: "muted", text: `No matches for “${s.query}”` });
  if (rows.length > 0)
    nodes.push({
      type: "table",
      columns: [
        { id: "file", title: "File" },
        { id: "line", title: "Line", align: "end" },
        { id: "text", title: "Match" },
      ],
      rows,
    });
  if (s.done && s.summary && rows.length > 0) {
    const more = s.summary.limit_hit ? ", more not shown" : "";
    const { matches, files } = s.summary;
    const text = `${plural(matches, "match", "matches")} in ${plural(files, "file", "files")}${more}`;
    nodes.push({ type: "text", tone: "muted", text });
  }
  return nodes;
}

/**
 * A click, an Enter in the search field. The answer may carry one action,
 * which Coqo performs in the window the click came from.
 * @param {ViewEventParams} params @returns {Promise<ActionResult>}
 */
async function viewEvent(params) {
  const view = views.get(params.instance);
  if (!view) return {};
  const ws = await follow(view.workspace);
  const id = params.id;
  if (id.startsWith("commit:")) {
    return { action: { type: "open_diff", commit: id.slice("commit:".length), root: ws.root.path } };
  }
  if (id.startsWith("stage:")) {
    const path = stagePaths.get(Number(id.slice("stage:".length)));
    if (path) await stage(ws, path);
    return {};
  }
  if (id === "search" || (id === "query" && params.kind === "submit")) {
    const query = String(params.values?.query ?? params.value ?? "").trim();
    await search(ws, query);
  }
  return {};
}

/** The write: `git/stage`, which needs `git.write`. @param {Workspace} ws @param {string} path */
async function stage(ws, path) {
  try {
    await call("git/stage", { workspace: ws.id, root: ws.root.id, paths: [path] });
    ws.stageError = undefined;
  } catch (e) {
    const error = /** @type {RpcError} */ (e);
    // MOD_FORBIDDEN says why (a path in `.git`, `.coqo` or `.claude`, or
    // outside the root); show it rather than fail quietly.
    ws.stageError = error.code === MOD_FORBIDDEN ? `Coqo refused: ${error.message}` : `Couldn't stage ${path}: ${error.message}`;
    renderWorkspace(ws);
  }
  // git/changes brings the new status; no refresh needed here.
}

/** `search/run` is a topic: results stream in, then it ends. @param {Workspace} ws @param {string} query */
async function search(ws, query) {
  if (ws.search?.subscription !== undefined) await unsubscribe(ws.search.subscription);
  if (!query) {
    ws.search = undefined;
    renderWorkspace(ws);
    return;
  }
  /** @type {Search} */
  const s = { query, files: [], done: false };
  ws.search = s;
  renderWorkspace(ws);
  try {
    s.subscription = await subscribe(
      "search/run",
      { workspace: ws.id, query: { pattern: query }, max_matches: 200 },
      (event) => {
        if (event.kind === "files") s.files.push(...event.files);
        else {
          s.done = true;
          s.summary = event;
        }
        if (ws.search === s) renderWorkspace(ws);
      },
      () => {
        s.done = true;
        if (ws.search === s) renderWorkspace(ws);
      },
    );
  } catch (e) {
    s.error = `Search failed: ${/** @type {Error} */ (e).message}`;
    s.done = true;
    renderWorkspace(ws);
  }
}

// ---- The tool for agents ----------------------------------------------------

/**
 * `recent_commits`, as agents see it: `example_git-glance__recent_commits`.
 * Coqo checked `args` against the manifest's `input_schema` already.
 * @param {ToolCallParams} params @returns {Promise<ToolCallResult>}
 */
async function toolCall(params) {
  if (params.tool !== "recent_commits") return { text: `Unknown tool ${params.tool}`, isError: true };
  const limit = Number(params.args?.limit ?? commits);
  const info = await call("workspace/get", { id: params.workspace });
  const root = info.roots[0];
  try {
    const { commits: list } = await call("git/log", { workspace: params.workspace, root: root.id, limit });
    const lines = list.map((c) => `${c.oid.slice(0, 7)} ${new Date(c.time * 1000).toISOString().slice(0, 10)} ${c.summary} (${c.author})`);
    return {
      text: lines.length ? lines.join("\n") : "No commits yet.",
      json: {
        commits: list.map((c) => ({ oid: c.oid, summary: c.summary, author: c.author, time: c.time, refs: c.refs })),
      },
    };
  } catch (e) {
    const error = /** @type {RpcError} */ (e);
    if (error.code === NOT_A_REPOSITORY) return { text: `${root.path} isn't in a git repository.`, isError: true };
    throw e;
  }
}

// ---- Helpers ----------------------------------------------------------------

/** "1 file", "3 files". @param {number} n @param {string} one @param {string} many */
function plural(n, one, many) {
  return `${n} ${n === 1 ? one : many}`;
}

/** "3h": how long ago Unix time `t` was. @param {number} t */
function ago(t) {
  const s = Math.max(0, Date.now() / 1000 - t);
  for (const [unit, size] of /** @type {const} */ ([["y", 31536000], ["w", 604800], ["d", 86400], ["h", 3600], ["m", 60]])) {
    if (s >= size) return `${Math.floor(s / size)}${unit}`;
  }
  return "now";
}

// ---- Main -------------------------------------------------------------------

const lines = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    log("warn", `Not JSON: ${line.slice(0, 200)}`);
    return;
  }
  receive(message).catch((e) => log("error", e.stack ?? String(e)));
});
// coqod closes stdin after `shutdown`: then we are done.
lines.on("close", () => process.exit(0));
