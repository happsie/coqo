---
title: Supported languages
description: Each language, its server, and what Coqo installs for it.
---

Syntax highlighting, folding and symbols work for every language in the first table. Language servers are on the bolt and cover the languages in the second.

## Syntax highlighting and symbols

Always on. No server is involved.

Rust, TypeScript, TSX, JavaScript, Java, Kotlin, Go, PHP, Python, JSON, TOML, Markdown, YAML, HTML, CSS and XML.

## Language servers

| Language | Server | What Coqo installs | Notes |
|---|---|---|---|
| Rust | rust-analyzer | The official release, unless you have one on `PATH` or through `rustup`. | Adds the `rust-src` component with `rustup` so std navigation works. |
| TypeScript, JavaScript | vtsls | The npm package, and Node.js if you have no version 18 or newer. | Uses your project's TypeScript and Prettier when it has them. |
| Web companions | ESLint, HTML, CSS, JSON, Emmet | Installed with TypeScript. | No switch of their own. They run while TypeScript is on. |
| Java | Eclipse JDT LS | JDT LS, and a JDK 25 if you have none new enough. | Free. Builds Maven and Gradle projects. |
| Kotlin | kotlin-lsp | kotlin-lsp, plus a JDK or Maven when the project's import needs one. | Free, from JetBrains. |
| Java, Kotlin (opt-in) | IntelliJ server | Nothing. Coqo never installs it. | Needs your own JetBrains licence. Pick it in Settings. |
| Go | gopls | gopls, built with your Go. Coqo installs Go if there is none. | |
| PHP | Phpactor | A pinned release. Needs your PHP 8. | |
| PHP (alternative) | Intelephense | Nothing. Coqo never downloads it. | Used when you have it. Some features need your licence. |
| Python | basedpyright | basedpyright, in a private virtual environment. | Uses the project's virtual environment when it has one. |
| Python (alternative) | pyright | The npm package. | Needs Node.js, which Coqo installs if missing. |
| Python (lint, format) | Ruff | Installed with Python. | Runs only in projects with `ruff.toml`, `.ruff.toml` or `[tool.ruff]`. |

A copy you already have wins over Coqo's: your setting, then `PATH`, then Coqo's install. Coqo's copies are in its data folder and are listed in Settings → Language servers, where you can update, roll back or remove them.

Where a language has alternatives, the first one installed runs. You can pick one in Settings. A server you pick runs alone, and if it is missing, nothing takes its place.
