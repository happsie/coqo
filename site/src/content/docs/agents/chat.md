---
title: Chat
description: Talk to an agent about your project, and control how it works.
---

A chat is a tab where you work with one agent.

![A chat asking to create a test file, above the composer](../../../assets/agents/chat-dark.png)

## Send a message

- Type `@` to mention a file, or `/` for the agent's commands and skills.
- Click **Send**. **Stop** ends the agent's turn.
- A message sent during a turn waits, and goes when the turn ends.
- Paste or drop images: PNG, JPEG, GIF or WebP, up to 20.

## The composer

A strip above the prompt shows the state and progress. The footer has:

- **The agent.** You can change it until the first message.
- **The model chip**, such as "Opus · High", for model and effort.
- **Session settings** (the sliders icon): the agent's modes and options, **Skeleton** and **Walkthrough**.
- **The context meter.** Hover it for the numbers.
- **Show tool calls** or **Hide tool calls** (the wrench icon).
- **Continue in the terminal** (Claude Code only). It moves the session to `claude` in a terminal tab, and back.

## Skeleton and Walkthrough

Each has three choices:

- **Always:** every change gets one.
- **Auto:** the agent decides.
- **Never:** the agent is not offered the tool.

The defaults are in Settings → **Skeleton** and **Walkthrough**. Read [the skeleton](/coqo/understand/skeleton/) and [the walkthrough](/coqo/understand/walkthrough/).

## Permission cards

When the agent wants to run a command or change a file, a card asks you. Tick **Remember for this workspace** to save your answer as a rule. The session panel lists rules under **Remembered permissions**.
