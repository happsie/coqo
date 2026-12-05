// @ts-check
// A Coqo mod's plumbing: JSON-RPC 2.0 over stdin and stdout, one message per
// line. Copy this file to your mod's main.js and add your mod below the line
// "Your mod". Node 18 or newer, no dependencies. The reference is Coqo's
// docs/mods/README.md.
"use strict";

const readline = require("node:readline");

/** stdout is the protocol: nothing else may be written to it. */
function send(message) {
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n");
}

/** @param {string} method @param {unknown} params */
function notify(method, params) {
  send({ method, params });
}

/**
 * A line in the mod's log (Settings → Mods → Show log, and `mod_log`).
 * Never log settings or anything built from them: secrets arrive there.
 * @param {"error" | "warn" | "info" | "debug"} level @param {string} message
 */
function log(level, message) {
  notify("log", { level, message });
}

const MOD_FORBIDDEN = 2809; // a permission not granted, or a write refused

let nextId = 1;
/** @type {Map<number, { resolve: (v: any) => void, reject: (e: any) => void }>} */
const waiting = new Map();

/**
 * Call one of Coqo's methods. Rejects with an Error whose `code` is the
 * JSON-RPC code (`MOD_FORBIDDEN` when the permission isn't granted).
 * @param {string} method @param {unknown} params @returns {Promise<any>}
 */
function call(method, params) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve, reject });
    send({ id, method, params });
  });
}

/** @type {Map<number, { event: (e: any) => void, ended: (error?: string) => void }>} */
const subscriptions = new Map();
/**
 * What came for a subscription before its handlers were in place: the first
 * event can arrive in the same read as the answer to `coqo/subscribe`, and
 * readline hands over every line of a read before an `await` resumes.
 * @type {Map<number, Array<() => void>>}
 */
const early = new Map();

/** @param {number} id @param {() => void} handle */
function forSubscription(id, handle) {
  if (subscriptions.has(id)) handle();
  else early.set(id, [...(early.get(id) ?? []), handle]);
}

/**
 * Subscribe to a topic (`git/changes`, `fs/changes`, `sessions/changes`,
 * `search/run`); returns the id for `unsubscribe`.
 * @param {string} topic @param {unknown} params
 * @param {(event: any) => void} event @param {(error?: string) => void} [ended]
 */
async function subscribe(topic, params, event, ended = () => {}) {
  const { subscription } = await call("coqo/subscribe", { topic, params });
  subscriptions.set(subscription, { event, ended });
  const waited = early.get(subscription) ?? [];
  early.delete(subscription);
  for (const handle of waited) handle();
  return subscription;
}

/** @param {number} subscription */
async function unsubscribe(subscription) {
  subscriptions.set(subscription, { event: () => {}, ended: () => {} });
  await call("coqo/unsubscribe", { subscription }).catch(() => {});
  subscriptions.delete(subscription);
  early.delete(subscription);
}

/** Requests Coqo sends, by method: return the result, or throw. @type {Record<string, (params: any) => any>} */
const requests = {
  shutdown: () => ({}),
};

/** Notifications Coqo sends, by method. @type {Record<string, (params: any) => void>} */
const notifications = {
  "coqo/event": (p) => forSubscription(p.subscription, () => subscriptions.get(p.subscription)?.event(p.event)),
  "coqo/subscriptionEnded": (p) =>
    forSubscription(p.subscription, () => {
      const sub = subscriptions.get(p.subscription);
      subscriptions.delete(p.subscription);
      sub?.ended(p.error);
    }),
};

/** @param {any} message */
async function receive(message) {
  if (message.method === undefined) {
    // The answer to one of our calls.
    const pending = waiting.get(message.id);
    waiting.delete(message.id);
    if (message.error) pending?.reject(Object.assign(new Error(message.error.message), { code: message.error.code }));
    else pending?.resolve(message.result);
    return;
  }
  if (message.id === undefined) {
    notifications[message.method]?.(message.params);
    return;
  }
  // A request: always answer, or Coqo waits until it times out.
  const handler = requests[message.method];
  if (!handler) {
    send({ id: message.id, error: { code: -32601, message: `${message.method} isn't handled` } });
    return;
  }
  try {
    let result = handler(message.params);
    if (result instanceof Promise) result = await result;
    send({ id: message.id, result: result ?? {} });
  } catch (e) {
    const error = /** @type {Error} */ (e);
    log("error", `${message.method}: ${error.stack ?? error.message}`);
    send({ id: message.id, error: { code: -32603, message: error.message } });
  }
}

const lines = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    log("warn", `Not JSON: ${line.slice(0, 200)}`);
    return;
  }
  receive(message).catch((e) => log("error", String(e?.stack ?? e)));
});
// Coqo closes stdin after `shutdown`.
lines.on("close", () => process.exit(0));
// A rejected promise nobody caught would kill Node: log it instead.
process.on("unhandledRejection", (e) => log("error", `Unhandled: ${/** @type {any} */ (e)?.stack ?? e}`));

// ---- Your mod -----------------------------------------------------------------

requests.initialize = (params) => {
  // params.settings, params.missing, params.granted: keep what you need.
  // Your own calls go after the answer is out, never before.
  setImmediate(() => start().catch((e) => log("error", `Start: ${e.message}`)));
  return { api: 1 };
};

async function start() {}
