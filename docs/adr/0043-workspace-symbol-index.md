# 43. The workspace symbol index: tree-sitter definitions per workspace in the daemon, warm across restarts, with approximate definition and references

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #301 (workspace symbol search), #205 (the `find_symbol` agent tool), and the fallback navigation #451 builds on (epic #39; PLAN §7.1, §7.1.1, §7.4). Amends [ADR 0025](0025-search-mod.md), which left symbol search as a follow-up in the `search` mod.

## Context

PLAN §7.1.1 puts "tree-sitter symbol search" in the always-on syntax layer: no server process, so a reader without the ⚡ bolt still finds a class by name. #301 asks for it in the palette, #205 asks for the same for agents, and #451 (go to definition and references with the bolt off) needs some navigation without a language server. The questions:

1. **Where the index lives and what feeds it.** It has to follow the disk, ignore what `.gitignore` ignores, see unsaved text, and be warm after a restart.
2. **Which languages, and which definitions.** coqo-syntax ships 15 grammars. Seven are data or markup.
3. **How fast.** The issue's budgets: a 200k-file repository indexes without blocking anything; a query answers in under 20 ms on a million symbols.
4. **How a language server plugs in** (#47's LSP framework, [ADR 0042](0042-lsp-client.md), landed alongside).
5. **What navigation can honestly be offered without types.**

## Decision

**A new crate, `coqo-symbols`, holds the index, the matcher and the navigation heuristics.** It depends on `coqo-syntax` and `memchr` only, so the UI could use it too. The daemon's `SymbolService` (`crates/coqod/src/symbols.rs`) runs one index per open workspace. It lives in the daemon, not in the `search` mod: the index needs the file index and the buffers, which the mod API doesn't carry, and the maintainer has set mods aside for now. ADR 0025's mod keeps project search.

**What is indexed.** Every code language coqo-syntax ships: Rust, TypeScript, TSX, JavaScript, Java, Kotlin, Go and PHP. Go and PHP came with #194. Their tags queries are sharpened here: a Go method's receiver type is its container, only package-level Go constants and variables count, a PHP property is named without its `$` (as `$this->cart` refers to it), and `__construct` is a constructor. CSS, HTML, JSON, Markdown, TOML, XML and YAML are left out on purpose: a `package-lock.json`'s keys would drown every search.
- The definitions are what the tags queries capture: modules, classes, interfaces, traits, structs, enums and their members, type aliases, functions, methods, constructors, fields, constants, variables and macros. Impl blocks are not searchable; their methods are.
- Each definition has its container path, from the enclosing symbols. A new optional `@container` capture names one when nothing encloses it, which is how Go's `func (s *Stack) Push` gets `Stack`.
- Files over 2 MiB, files that aren't UTF-8 and symbols past 20,000 in one file are not indexed.

**Fed by the file index, not a second watcher.**
- The workspace's `FileIndex` (ADR 0024) already lists the non-ignored files and follows the watcher. It now broadcasts each batch it applies (`IndexUpdate`), and `WorkspaceService` says when it starts one.
- Once the file index is ready, the symbol index compares itself with it. A file whose modification time and size are unchanged is not read again. Others are read and parsed on up to four threads (half the cores at most), merged in batches of 512 so searches see a large build's progress.
- After that, each watcher batch re-reads the paths it names and every file under a changed folder, and drops what is gone. A rescan, a `.gitignore` change, a lagged broadcast or a batch of more than 64 paths (a branch switch) compares everything again, which is cheap because unchanged stamps are skipped.
- **Open buffers** are laid over their files at query time. Their definitions are extracted from the buffer's current text and cached per revision, so unsaved edits are found (`source: "buffer"`) and the saved copy of that file is not.

**Saved in the workspace's data folder** (`<data>/workspaces/<id>/symbols.idx`): a small binary format with a magic, a version, the roots and a hash of every language's tags query, so a grammar or query change discards it. It is written atomically (a temporary file, then a rename), when the index first catches up, at most every 30 s after changes, when the workspace closes and when the daemon shuts down.

**Search** (`symbols/search`, the daemon token):
- Takes `query`, optional `kinds`, an optional `path` glob, and `limit` (default 50, at most 500).
- The matcher is fzf-like: a dynamic programme over the name with bonuses for the start, word and camel-case boundaries and runs, plus exact and prefix bonuses and a small length penalty.
- A per-symbol mask of the letters in its name skips most names before any scoring.
- A query with `.`, `::`, `->` or `#` matches the last part against the name and the rest against the container (`Checkout.place`).
- Ties go to types, then functions, then the rest.
- The best `limit` are kept with a partial sort, and above 150,000 symbols the scan runs on up to eight threads.
- The result says `total`, `truncated`, and `indexing` while the first comparison runs. The palette asks again while `indexing` is set, like the file finder.

Results come back in one response, not as a stream as #301's scope suggested: a whole query takes a few milliseconds, so streaming would only add messages.

**The LSP seam.** `WorkspaceSymbolProvider` is a trait with one method, `search(workspace, query, limit)`, registered with `SymbolService::add_provider`.
- The daemon registers one, `LspSymbols`, over the LSP framework's manager (#47, [ADR 0042](0042-lsp-client.md)). It asks every server running in the workspace for `workspace/symbol` (`LspManager::workspace_symbols`). Servers run only while their language's ⚡ bolt is on, so with every bolt off the call fails at once and the index answers alone.
- `symbols/search` merges what providers return (`source: "lsp"`): their entry replaces the index's entry for the same place, and everything is ranked by the same fuzzy score.
- It waits at most 1.5 s for the servers, then answers without them. It keeps only symbols in the workspace's files, since a jar's class or a library's source can't be opened from the palette as a file. It turns the servers' UTF-8 columns into characters against the file's text, or its buffer's when the file is open.

**Fallback navigation** (`symbols/definitionAt`, `symbols/referencesAt`, both answering `approximate: true`):

- **Definition at a position.**
  - It finds the identifier under the position, with its qualifier (`cart` in `cart.total()`), and whether it is called or used as a type.
  - It then tries, in order:
    1. the position is itself a declaration;
    2. a local: a parameter or a local binding in an enclosing scope, found by walking up the tree;
    3. definitions with that exact name, in this file and then in the index, within the language's family (Java and Kotlin together; TypeScript, TSX and JavaScript together).
  - Candidates are ranked by confidence: same file, then a file the imports name (`import shop.Cart`, `from './cart'`), then the same package or folder, then a bare name match.
  - Adjustments: a qualifier that names a container counts for it, and `this`/`self` maps to the enclosing type. A call prefers callables, and a type position prefers types.
  - Each result says its `confidence`.
- **References at a position.**
  - For a local: the identifiers in its scope that resolve to the same declaration (`scoped`), member accesses excluded.
  - Otherwise: every identifier node with that name in the family's files (`name`). Files are found with a `memchr` substring scan first, then parsed, so comments and strings never count. Open buffers are read in their current text.
  - Each reference says whether it is a definition, and has a one-line preview.
  - Limits: 500 results by default (at most 5,000), and a 5-second budget, after which `truncated` is set.

**Access.** `symbols/search` and `symbols/referencesAt` take the daemon token or a session token for its own workspace (`Access::workspace`), for #205's `find_symbol` and `find_references_approx` tools ([ADR 0014](0014-editor-tools-and-mod-tools.md) records that exception to its editor-only rule). `symbols/definitionAt` takes the daemon token only.

## Measurements

Release build, Linux, 12 hardware threads. The benchmarks are `#[ignore]` tests:
- `cargo test --release -p coqo-symbols --test bench -- --ignored --nocapture`;
- `cargo test --release -p coqod --lib symbols::tests::index_200k -- --ignored --nocapture`.

**Query on a million symbols** (50,000 files × 20 definitions of camel-case names drawn from 70 words; the matcher alone):

| Query | Median |
|---|---|
| `p` (matches almost everything) | 9.4 ms |
| `cs` | 5.4 ms |
| `place` | 3.8 ms |
| `placeOrder` | 2.5 ms |
| `CheckoutServ` | 2.9 ms |
| `Checkout.place` | 3.0 ms |
| a query nothing matches | 1.8 ms |

The worst case is under half the 20 ms budget.

**Indexing 200,000 files** (Java, Kotlin, TypeScript and Go in equal parts, 700,000 definitions; through the real daemon, watcher and socket):

| | |
|---|---|
| From opening the workspace to `indexing: false` | 1.9 s (about 100,000 files a second, four parse threads) |
| `workspace/get` during the build | at most 0.2 ms: nothing else waits on the build |
| `symbols/search` during the build | at most 37 ms, while batches are merged |
| `symbols/search` afterwards, through the socket | at most 10.2 ms |
| A restart | ready in 0.4 s, and no file read again |

The files are small, so real repositories take longer per file. The build stays on its own threads, and searches answer from what is indexed so far.

## Accuracy of the fallback navigation

It has no types, no build configuration and no overload resolution. What it gets right and wrong:

- **Right:**
  - locals and parameters, within a file;
  - a name defined once in its family;
  - a name defined in a file the imports name;
  - `this.x` and `self.x` in the enclosing type;
  - Java calling Kotlin and the other way when the names match, for classes, functions and methods.
- **Ranked, not resolved:**
  - `cart.place()` with several `place` methods lists all of them. The one whose container matches the qualifier's name, or whose file is imported, comes first, but a variable named differently from its type (`c.place()`) falls back to the package and then the bare name.
  - Overloads all come back.
- **Missed:**
  - Kotlin properties seen from Java through their getters (`getTotal()` for `val total`);
  - Java names imported with a wildcard from another package;
  - re-exports in TypeScript;
  - definitions made by macros or code generation;
  - PHP's `namespace X;` form, which doesn't nest what follows it;
  - definitions in files over the size cap.
- **References by name** include every identifier with that name in the family, so a common method name (`get`, `run`) is noisy. That is why each reference is labelled `name` and the result `approximate`.
  - A locally scoped reference set (`scoped`) is exact within its file, member accesses aside.
- The ⚡ bolt's language server is the precise answer. #451 uses these routes only when it is off, and says so in the UI.

## Consequences

- #301: the palette's `@` mode and a Symbols section in the mixed list. Each row has the kind's icon, the name with the matched characters lit, "in Container · path", and opens the file at the name.
- Agents: `find_symbol` (name or pattern, kinds, path glob, limit; absolute path, 1-based line, container path) and `find_references_approx` (by position, or by a name it resolves with a search first) on `symbols/search` and `symbols/referencesAt` (#205). The guide's one line tells agents to use `find_symbol` before grepping.
- #451 builds go to definition and find references with the bolt off on `symbols/definitionAt` and `symbols/referencesAt`.
- #83 (or any feature that needs "which symbol is this, and where else is it") can use the same routes, or `coqo-symbols` directly.
- Another source of workspace symbols (a server outside the LSP framework, a mod) is one more `WorkspaceSymbolProvider`.
- The index costs memory: a 48-byte record per definition plus its name, and container text shared between neighbours. That is an estimate of roughly 70 MB in the daemon for a million definitions while the workspace is open (not measured).
- Adding a language means adding its grammar's tags query to coqo-syntax and its id to `INDEXED_LANGUAGES`; the saved indexes rebuild themselves because the query hash changes.
