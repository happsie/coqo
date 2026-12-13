---
title: Getting started
description: From a fresh install to your first reviewed change.
tableOfContents: false
---

Coqo runs your own Claude Code or Codex. You ask for a change, then read what it did.

1. Install [Claude Code](https://docs.claude.com/en/docs/claude-code/overview) or the Codex CLI, and sign in there. Coqo has no login of its own. Claude Code chats also need Node.js 22 or newer. Codex needs Node.js 20 or newer.
2. Install Coqo. See [Install](/coqo/start/install/).
3. Start Coqo. On macOS, open Coqo from Spotlight or Launchpad. On Linux, run `coqo` or use your app launcher.
4. The first window says **No workspace open**. Click **Open Folder…** in the sidebar, or the dashed **+** on the rail, and pick your project. You can also run `coqo <folder>`.
5. Click **New chat** in the middle of the window.
6. Before your first message, click the agent chip under the message field to pick Claude Code or Codex. An agent that is not ready shows a setup button on its row. Sign-in buttons such as **Open `claude` in a terminal** run the agent's own login.
7. Describe the change and send it. Answer the permission cards when the agent asks to run or edit something.
8. When the agent is done, click **Review diff** at the top right of the chat. The Git pane in the sidebar lists the same files.
9. If the agent published a walkthrough, open its card in the chat and go through it step by step. See [Walkthrough](/coqo/understand/walkthrough/).
10. Click the bolt icon at the top right of the tabs to turn a language on for code navigation. See [Languages](/coqo/languages/overview/).
