#!/usr/bin/env node
// Spike #605: what Claude's ACP adapter tells a client about MCP servers and
// plugins. Throwaway; findings are in docs/adr/0050-mcp-and-plugins-settings.md.
//
//   node probe.mjs <adapter-dir> <claude-binary> <cwd> [prompt ...]
//
// It starts the adapter as Coqo does by default (`node <dir>/node_modules/
// .bin/claude-agent-acp`, CLAUDE_CODE_EXECUTABLE = the user's own `claude`,
// Claude Code session markers removed), opens one session with
// `_meta.claudeCode.emitRawSDKMessages` asking for `system/init`, prints the
// `available_commands_update` names and the init's `mcp_servers` and
// `plugins`, then sends each prompt (default: `/mcp`) and prints the
// agent's text. Use only local commands as prompts (`/mcp`, `/plugin list`):
// they run no model turn. It reads no file under ~/.claude.
import { spawn } from "node:child_process";
import { join } from "node:path";
import { createInterface } from "node:readline";

const [adapterDir, claude, cwd, ...prompts] = process.argv.slice(2);
if (!adapterDir || !claude || !cwd) {
  console.error("usage: node probe.mjs <adapter-dir> <claude-binary> <cwd> [prompt ...]");
  process.exit(2);
}
if (prompts.length === 0) prompts.push("/mcp");

const env = { ...process.env, CLAUDE_CODE_EXECUTABLE: claude };
for (const key of Object.keys(env)) {
  // The same markers `coqo-agent-claude` removes (launch.rs, is_session_marker).
  if (key === "CLAUDECODE" || /^CLAUDE_CODE_(CHILD_SESSION|ENTRYPOINT|SESSION_ID|SSE_PORT)$/.test(key))
    delete env[key];
}
// Coqo's default (`plan_logins: true`) passes no `--hide-claude-auth`.
const child = spawn(process.execPath, [join(adapterDir, "node_modules/.bin/claude-agent-acp")], {
  cwd,
  env,
  stdio: ["pipe", "pipe", "inherit"],
});

let nextId = 1;
const pending = new Map();
const send = (msg) => child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...msg })}\n`);
const request = (method, params) =>
  new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    send({ id, method, params });
  });

let text = "";
const t0 = Date.now();
const at = () => `${((Date.now() - t0) / 1000).toFixed(1)}s`;

createInterface({ input: child.stdout }).on("line", (line) => {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  if (msg.id !== undefined && !msg.method) {
    const waiter = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) waiter?.reject(new Error(JSON.stringify(msg.error)));
    else waiter?.resolve(msg.result);
    return;
  }
  if (msg.id !== undefined) {
    // A request from the agent (permission, elicitation, fs): refuse it.
    console.log(`[${at()}] agent request ${msg.method} (refused)`);
    send({ id: msg.id, error: { code: -32601, message: "not supported by the probe" } });
    return;
  }
  if (msg.method === "_claude/sdkMessage") {
    const m = msg.params?.message;
    if (m?.type === "system" && m.subtype === "init") {
      console.log(`[${at()}] _claude/sdkMessage system/init`);
      console.log("  mcp_servers:", JSON.stringify(m.mcp_servers));
      console.log("  plugins:", JSON.stringify((m.plugins ?? []).map(({ name, version }) => ({ name, version }))));
      console.log("  plugin_errors:", JSON.stringify(m.plugin_errors ?? []));
    } else {
      console.log(`[${at()}] _claude/sdkMessage ${m?.type}/${m?.subtype}`);
    }
    return;
  }
  if (msg.method === "session/update") {
    const u = msg.params.update;
    if (u.sessionUpdate === "available_commands_update") {
      const names = u.availableCommands.map((c) => c.name);
      console.log(`[${at()}] available_commands_update (${names.length}):`, names.join(" "));
      for (const c of u.availableCommands.filter((c) => c.name === "mcp" || c.name === "plugin"))
        console.log(`  /${c.name}: ${c.description} ${c.input?.hint ?? ""}`);
    } else if (u.sessionUpdate === "agent_message_chunk" && u.content?.type === "text") {
      text += u.content.text;
    } else if (u._meta?.claudeCode?.kind === "mcpServerStatus") {
      console.log(`[${at()}] mcpServerStatus notice`, JSON.stringify(u._meta.claudeCode));
    }
    return;
  }
  console.log(`[${at()}] notification ${msg.method}`);
});

const init = await request("initialize", {
  protocolVersion: 1,
  clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, elicitation: { form: {} } },
  clientInfo: { name: "coqo-spike-605", version: "0" },
});
console.log(`[${at()}] initialize: agent ${init.agentInfo?.name} ${init.agentInfo?.version}`);
console.log("  agentCapabilities:", JSON.stringify(init.agentCapabilities));

const session = await request("session/new", {
  cwd,
  mcpServers: [],
  _meta: { claudeCode: { emitRawSDKMessages: [{ type: "system", subtype: "init" }] } },
});
console.log(`[${at()}] session/new ${session.sessionId}`);
await new Promise((r) => setTimeout(r, 3000));

for (const prompt of prompts) {
  text = "";
  const result = await request("session/prompt", {
    sessionId: session.sessionId,
    prompt: [{ type: "text", text: prompt }],
  });
  console.log(`\n[${at()}] ${prompt} -> stopReason ${result.stopReason}\n----\n${text}\n----`);
}

child.stdin.end();
child.kill();
process.exit(0);
