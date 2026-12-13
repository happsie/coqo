---
title: Supported languages
description: Each language, its server, and what Coqo installs for it.
---

Every language below has syntax highlighting, folding and an outline, with no server.

Rust, TypeScript, TSX, JavaScript, Java, Kotlin, Go, PHP, Python, JSON, TOML, Markdown, YAML, HTML, CSS and XML.

## Language servers

| Language | Server | What Coqo installs |
|---|---|---|
| Rust | rust-analyzer | The official release. With `rustup`, it also adds the `rust-src` component so the standard library can be opened. |
| TypeScript, JavaScript | vtsls | The npm package, and Node.js if you have no Node.js 18 or newer. Uses the project's own TypeScript and Prettier. |
| HTML, CSS, JSON, ESLint, Emmet | vscode-langservers-extracted, ESLint, emmet-language-server | Installed with TypeScript. They have no switch and run while TypeScript is on. |
| Java | Eclipse JDT LS | JDT LS, and a JDK 25 if you have no full JDK that new. |
| Kotlin | kotlin-lsp | kotlin-lsp, plus the JDKs or Maven the project's import needs. |
| Java, Kotlin | IntelliJ server | Nothing. It runs only when you pick it, with your own install and licence. |
| Go | gopls | gopls, built with your Go. Coqo installs Go if there is none. |
| PHP | Phpactor | A pinned release. Needs your PHP 8. |
| PHP | Intelephense | Nothing. Used only when you have it. Some features need your licence. |
| Python | basedpyright | basedpyright in a private virtual environment. |
| Python | pyright | The npm package. |
| Python | Ruff | Installed with Python. Runs only in projects with `ruff.toml`, `.ruff.toml` or `[tool.ruff]`. |

## Which copy runs

Your own copy wins. Coqo looks at the `lsp.<server>.command` setting, then your `PATH`, then its own install. Python also looks in the project's virtual environment before `PATH`.

Where a language has more than one server, the first one installed runs. To choose one, set it in Settings → **Intellisense**, for example **PHP server**. A server you choose runs alone. If it is missing, nothing takes its place.

Settings → **Language servers** lists Coqo's own copies, with **Update**, **Roll back** and **Remove**.
