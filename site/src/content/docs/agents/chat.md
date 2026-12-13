---
title: Chat
description: Talk to an agent about your project, and control how it works.
---

A chat is a tab. It shows one agent session and has a composer at the bottom.

## Send a message

Type in the composer. Type `@` to mention a file. Type `/` for commands and skills. Click **Send**.

While the agent works, a message you send waits in a queue and goes out when the turn ends. Click **Stop** to end the turn.

To add an image, paste it or drop it on the tab. PNG, JPEG, GIF and WebP work, up to 20 per message.

## The status strip

The strip above the composer shows the state, the agent's status line and its progress.

## The footer

- **Agent and model.** The model chip opens a menu with the model and effort.
- **Session settings.** The slider chip shows the current mode. Its menu has the agent's modes and the Skeleton and Walkthrough choices.
- **Context meter.** A small bar shows how full the context is. Hover it for the numbers.
- **Icons.** One shows or hides tool calls. The other continues the chat in the terminal.

## Modes

The agent's own modes are listed in Session settings. Claude Code's plan mode is one of them.

Skeleton and Walkthrough each have three choices:

- **Always:** every change gets one.
- **Auto:** the agent decides.
- **Never:** the agent is not offered the tool.

Read [the skeleton](/coqo/understand/skeleton/) and [the walkthrough](/coqo/understand/walkthrough/).

## Permission cards

When the agent wants to run a command or edit a file, a card shows what it wants. Choose a button to answer. Tick "Remember for this workspace" to save the answer as a rule.
