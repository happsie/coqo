# Writing style for the Coqo docs

The site is for people who use Coqo. Write plain, short text a reader can act on.

## Rules

- Plain, short sentences. Say what a thing is, then how to use it. A page is as long as it needs to be to do the job and no longer; most are under a screen or two.
- Every page starts with one or two sentences that say what the feature is for.
- Only what is true today: every statement is checked against the code, `docs/design/*.md`, `docs/glossary.md` or the README. Nothing planned, nothing guessed. If something can't be confirmed, leave it out and list it in the PR.
- Use the words the UI uses, and the glossary's terms.
- No em dashes and no en dashes used as punctuation. No filler ("simply", "seamless", "powerful", "robust", "leverage", "dive in", "it's worth noting"), no rhetorical questions, no exclamation marks, no emoji, no "we".
- Steps are numbered lists. Options and facts are bullets or small tables. Code, keys, paths and setting names are in code font.
- Keyboard shortcuts belong in `workbench/shortcuts` and where a step needs one; read them from the keymap in the code.
- British spelling, as in the rest of the repo ("licence", "colour").

## Length and wording

- Aim for 250 words or fewer per page. The skeleton page may reach 500. Reference tables are exempt.
- One idea per sentence. Most sentences are under 20 words.
- No intro paragraph that restates the title. No closing summary.
- No semicolon chains. No three-item lists added for rhythm.
- Avoid: "this page explains", "in this section", "note that", "keep in mind", "in order to", "allows you to", "under the hood", "out of the box", "at its core", "whether you're", "a wide range", "ensure", "utilise", "streamline", "comprehensive", "effortless".
- Navigation follows the sidebar order. Starlight's previous and next links at the bottom of each page do the work; don't add your own.

`npm run check` fails on em dashes, spaced en dashes, emoji and the banned words and phrases, and prints a warning for pages over 300 words outside `reference/`.

## Frontmatter

Every page needs:

```yaml
---
title: Files and editor
description: One sentence saying what the page covers.
---
```

Sidebar labels are set in `astro.config.mjs` and are one to three words.
