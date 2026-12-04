# 48. Editor MCP restarts: re-arming one-time tokens, not MCP-over-ACP

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #199 (refines [ADR 0012](0012-editor-mcp-bridge.md); builds on #201)

## Context

`coqod mcp` signs in with a one-time token. The daemon issues it each time a session's provider starts or resumes ([ADR 0012](0012-editor-mcp-bridge.md)), because the Claude adapter puts an MCP server's `env` on Claude Code's command line ([ADR 0005](0005-claude-integration.md)).

An agent can restart the server within one provider process: Claude Code's `/mcp reconnect`, or a reconnect after the bridge crashed. It then launches the same command with the same environment, so the new bridge shows a token that is already spent. The tools stay gone until the session next starts or resumes.

The issue offered two fixes.

1. **MCP-over-ACP** (`"type": "acp"`): the daemon serves `coqo-editor` over the ACP connection itself.
2. **Re-arming tokens:** a one-time token becomes valid again for a short window after the connection that redeemed it closes, while its session is open.

Either way, no reusable credential may appear on a command line, and a closed session's bridge must never attach again.

## What the adapter does with MCP-over-ACP

`@agentclientprotocol/claude-agent-acp` 0.113 (the version Coqo installs) does accept `type: "acp"` servers, but Claude Code's MCP client can only reach a command or a URL. So the adapter (`McpOverAcpHttpBridge` in `@agentclientprotocol/sdk` 2.12) serves each `acp` server to Claude Code as an **HTTP endpoint on `127.0.0.1`**:

- The endpoint authenticates with `Authorization: Bearer <HMAC(listener secret, serverId)>`.
- That bearer token is valid for **as long as the ACP connection lives**.
- It is valid for any number of requests, from anyone who has it.
- The adapter hands the endpoint to Claude Code as an `http` server config, URL and headers included.
- The Agent SDK (0.3.331) passes every MCP config to Claude Code as `--mcp-config <json>` **on its command line**.

So MCP-over-ACP with this adapter would put a reusable, connection-long bearer token on `argv`, where any local user can read it through `/proc` or `ps`. The port is loopback TCP, which every local uid can reach, and nothing checks the caller's uid. That is strictly worse than the stdio bridge, whose Unix socket admits only the user's own uid (ADR 0007). The adapter would also need Coqo to implement `mcp/message` in `coqo-acp-host`. And terminal mode (#57) needs the stdio bridge anyway.

## Decision

**Re-arming one-time tokens.** A ticket from `Auth::issue_ticket` is always in one of two states. It is either *armed* until an instant, or *held* by exactly one connection.

| When | The token |
|---|---|
| Issued | armed for `TICKET_TTL` (60 s, unchanged) |
| A `coqo/hello` presents it while armed | held by that connection; refused to everyone else |
| That connection closes | armed again for `REARM_WINDOW` (15 s) from the close |
| The window passes unused | gone for good |
| Its session closes (`revoke_session`) | gone for good, armed or held; a later close does not re-arm it. If the session is reopened, its next start gets a new token, which works (#832) |
| The daemon restarts | gone (tokens are per daemon start) |

**Mechanics.**

- Connections that hold a ticket are `coqod mcp` bridges.
- `Auth`'s `Authenticator::admit` (added for #201) moves a guard into the `revoked` future, which the server holds for the connection's lifetime.
- When the connection closes, the guard first re-arms the ticket and then lowers the session's attachment count. So once a session shows as detached, its token already works again.
- `Authenticator::authenticate` on its own has no guard to release a ticket, so it uses the ticket up.
- Nothing changes on the wire, in the bridge, or in the spec the agent gets.

**Why 15 s.** Claude Code's `/mcp reconnect` stops the old server and starts the new one at once. The old bridge exits when its stdin closes; `coqod mcp` installs no signal handler, so a `SIGTERM` ends it at once too. The kernel then closes its socket, so the daemon sees the close before the new process has started. A bridge redeems its token within a second of starting (ADR 0012 measured 0.5–0.9 s, adapter start included). 15 s covers that many times over and still keeps the window short.

**The stdio bridge stays,** for terminal mode (#57) and for agents without MCP-over-ACP.

## Security

What is on Claude Code's command line is still not a reusable credential in any useful sense:

- **One connection at a time.** While a bridge holds the token, nobody else can use it, not even within a window. A thief cannot add a second connection beside the real bridge.
- **Only in two windows:**
  - before the first use, within `TICKET_TTL` of issue;
  - within `REARM_WINDOW` after the holding connection closed.

  Outside these windows the daemon has forgotten the token.
- **Only while the session lives.** Closing the session drops the token, held or armed, and cuts the bridge. The guard of a cut connection finds nothing to re-arm. A closed session's bridge can never attach again.
- **Same uid only.** The socket's directory and peer-credential checks (ADR 0007) turn everyone else away before the handshake. A same-uid process can already read `coqod.token`, which grants far more. So a same-uid thief who waits for the real bridge to exit gains nothing new. The real bridge then fails to attach, and the session shows "Editor tools: not connected" (#201).

MCP-over-ACP in adapter 0.113 is worse on every point: concurrent use, the whole connection's lifetime, and any uid.

## Consequences

- `/mcp reconnect` in a live Claude session brings the editor tools back, and the session's status goes `connected` → `disconnected` → `connected`.
- A bridge that dies and is restarted more than 15 s later stays out until the session next starts or resumes. Claude Code does not restart a crashed stdio server by itself, so the user's `/mcp reconnect` would come later than that. Re-arming on a user prompt is possible but not done.
- If adapters later serve `acp` servers without putting a reusable credential on a command line (for example over the adapter's own stdio), MCP-over-ACP can be revisited. ADR 0005's follow-up stays open on that condition.
