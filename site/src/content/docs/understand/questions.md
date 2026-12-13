---
title: Questions
description: Ask the agent about lines of code, answer the agent's questions, and ask about a skeleton step.
---

A question is pinned to lines of code, so the answer stays beside them. You can ask the agent, and the agent can ask you.

## Ask about code

![The ask popover under two selected lines](../../../assets/understand/ask-dark.png)

1. In a file tab, select lines or put the cursor on a line.
2. Click the speech bubble in the gutter, or press `Ctrl Shift /` (`Cmd Shift /` on macOS).
3. Pick a chat, or **New chat**.
4. Type the question and click **Ask**.

The question becomes a thread under the lines, and the reply streams in. **Resolve** closes the thread.

## Answer the agent

An agent's question shows as a diamond in the gutter and a card at the code.

- Pick an option or type an answer, then click **Send answer**.
- **Later** closes the card. **Dismiss** drops the question.
- `F8` and `Shift F8` go to the next and previous open question.

## The Questions pane

The **Questions** pane in the sidebar lists the worktree's questions. Click a row to open it.

- **Open** shows what still needs an answer. **Answered** shows the history.
- The filter shows **All**, **Agents** or **Yours**.

## Ask about a skeleton step

1. In a [skeleton](/coqo/understand/skeleton/), hover a step and click the sparkles button.
2. Type the question and click **Ask Claude**.

The thread shows under the step. It is not feedback and never blocks **Approve**. The Questions pane lists it as, for example, "skeleton r2 · step b1/s5".
