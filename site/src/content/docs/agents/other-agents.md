---
title: Other ACP agents
description: OpenCode, Gemini CLI and the other agent CLIs that speak ACP.
---

Coqo also works with agent CLIs that speak the Agent Client Protocol (ACP) themselves. It starts your own, unmodified CLI. You sign in there, never in Coqo.

## Supported agents

| Agent | Command Coqo runs | Sign in |
|---|---|---|
| OpenCode | `opencode acp` | `opencode auth login` |
| Gemini CLI | `gemini --acp` | run `gemini` |
| GitHub Copilot CLI | `copilot --acp --stdio` | run `copilot`, then `/login` |
| Cursor CLI | `cursor-agent acp` | `cursor-agent login` |
| Qwen Code | `qwen --acp` | run `qwen` |
| Goose | `goose acp` | `goose configure` |
| Kiro CLI | `kiro-cli acp` | `kiro-cli login` |
| Auggie | `auggie --acp` | `auggie login` |
| Mistral Vibe | `vibe-acp` | run `vibe` |
| Kimi Code | `kimi acp` | run `kimi`, then `/login` |

## Set up an agent

1. Install the CLI so it is on your `PATH`. Coqo never installs it.
2. Sign in to the CLI in a terminal.
3. Pick the agent in the composer's agent menu.

An agent that is not installed shows in the menu with what to install. To hide these agents, turn off **List the other ACP agents** under **Settings > Other ACP agents**. When an agent needs a login, the chat says how, with a button that opens its sign-in command in a terminal tab.

Some agents can't do everything Claude Code can. An agent that can't resume its sessions can't continue a chat after Coqo's daemon restarts. Start a new chat instead.

## Another ACP agent

Any other agent that speaks ACP on stdio can be added under **Settings > Other ACP agents**: its name, its command and the arguments that start it in ACP mode. Coqo reads them when its daemon starts.
