# Fixtures

Sample projects that spikes, language integrations, live trace and end-to-end tests run against. One directory per project, each with its own README describing how to run and debug it.

| Fixture | What it is | Checked in CI by |
|---|---|---|
| [`checkout-service`](checkout-service/) | Multi-module Maven + Spring Boot, Java and Kotlin in the same modules, calling each other both ways; `POST /checkout` | the `fixtures` job: `./mvnw verify` |
| [`jvm-matrix`](jvm-matrix/) | A generator for six Maven projects (Java, Kotlin and mixed, single- and multi-module) and each one's Ctrl/Cmd+clicks with where they must land | the `JVM matrix` workflow, nightly on Linux and macOS: real JDT LS and kotlin-lsp through Coqo's UI |
| [`web-storefront`](web-storefront/) | Vite + React + TypeScript with ESLint, Prettier and Vitest; calls `checkout-service` | the `fixtures` job: lint, format check, type check, `npm test` |
| [`rust-workspace`](rust-workspace/) | A Cargo workspace of two crates, with a trait implemented across them and some std | rust-analyzer's real-server test (`crates/lsp-client/tests/rust_analyzer.rs`), when rust-analyzer is installed |
| [`go-service`](go-service/) | A Go module: an interface implemented in two other packages, a method set, a call chain two levels deep | gopls's real-server test (`crates/lsp-client/tests/go.rs`), when gopls and Go are installed |
| [`python-app`](python-app/) | A Python package with a Ruff config and a dependency (attrs) in its `.venv`: an abstract class implemented twice, a service calling it and the standard library | the Python servers' real-server test (`crates/lsp-client/tests/python.rs`), when basedpyright or pyright, and uv, are installed |
| [`php-app`](php-app/) | A Laravel-style Composer project: an interface implemented in another namespace, a service and a controller calling it | Phpactor's real-server test (`crates/lsp-client/tests/php.rs`), when Phpactor and PHP are installed |

The `fixtures` CI job runs on pushes to `main` and on pull requests that change `fixtures/`.
