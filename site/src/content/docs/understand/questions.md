---
title: Questions
description: Ask the agent about a place in the code, answer its questions, and ask about a step of a skeleton.
---

A question is pinned to lines of code, so the answer stays next to what it is about. You can ask the agent, and the agent can ask you.

## Ask about code

![The ask popover under two selected lines](../../../assets/understand/ask-dark.png)

1. Select lines in a file tab, or put the cursor on one line.
2. Click the blue speech-bubble button in the gutter, or press `Ctrl Shift /` (`Cmd Shift /` on macOS).
3. Pick a chat: one of your open chats, or **New chat**.
4. Type the question and press `Enter`, or click **Ask**.

The question becomes a thread under the lines, with a blue marker in the gutter. The agent's reply streams into it. Use the field below to reply. **Open in chat** shows the same turn in the chat. **Resolve** closes the thread.

## Questions from the agent

When an agent needs a decision, a diamond marker appears on the lines it asks about, and a card opens at the code. The agent waits until you answer.

- Pick an option, type a reply, or choose Yes, No or **OK**, depending on the question.
- **Later** closes the card. **Dismiss** drops the question.
- `F8` and `Shift F8` jump to the next and previous open question.

## The questions list

The Questions pane in the sidebar lists every question and thread of the current worktree.

- **Open** shows what is unanswered. **Answered** shows the history.
- The filter at the right has **All**, **Agents** and **Yours**.
- Click a row to open it in the editor.

## Ask about a skeleton step

In a [skeleton](/coqo/understand/skeleton/), hover a step and click the sparkles button, "Ask Claude about this step". Type the question and click **Ask Claude**.

The thread sits under the step. It is not feedback: it is not sent back with the skeleton, and it never blocks **Approve**. Click **Resolve** when you are done. The thread stays in the questions list, with its place shown as "skeleton r2 · step b1/s5".
