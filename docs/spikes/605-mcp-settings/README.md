# Spike #605: MCP servers and plugins in Settings

This is a throwaway probe. The findings and the decision are in [`docs/adr/0050-mcp-and-plugins-settings.md`](../../adr/0050-mcp-and-plugins-settings.md).

`probe.mjs` starts Claude's ACP adapter the way Coqo does by default. It opens one session that asks for the raw `system/init` message (`_meta.claudeCode.emitRawSDKMessages`), and prints:

- the session's `available_commands_update`, including `/mcp` and `/plugin`;
- the init's `mcp_servers`, `plugins` and `plugin_errors`;
- the agent's text for each prompt.

```sh
node probe.mjs ~/.local/share/coqo/claude-acp "$(command -v claude)" /path/to/workspace "/mcp" "/plugin list"
```

Send only local commands, such as `/mcp`, `/plugin list` and `/mcp reconnect <server>`. They run no model turn. The probe reads no file under `~/.claude`.

Don't send `/mcp enable` or `/mcp disable`, or a `/plugin` change. Those change the user's Claude Code configuration.
