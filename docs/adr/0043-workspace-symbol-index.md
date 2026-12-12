# 43. The workspace symbol index: tree-sitter definitions per workspace in the daemon, warm across restarts, with approximate definition and references

- **Status:** Accepted; amended 2026-11-30 by #574 (a scoped resolver for Java and Kotlin, below); its "navigation without a language server first" stance is superseded by [ADR 0049](0049-language-servers-defaults-and-layering.md): a Ready server answers, and the index answers whenever the file's server isn't Ready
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
- The result says `total`, `truncated`, and `indexing` while the first comparison runs. While it runs, a search first waits for it, at most 2 s (`SEARCH_WAIT`), like `fs/find` waits for the file index; it answers as soon as the index catches up. The palette asks again while `indexing` is set, like the file finder, with no pause of its own: the daemon paces the asks (#651). A timer in the UI runs on GPUI's clock, which a test's executor moves only while it blocks, so the tests' palette searches never ended.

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

**Access.** `symbols/search` and `symbols/referencesAt` take the daemon token or a session token for its own workspace (`Access::workspace`), for #205's `find_symbol` and `find_references_approx` tools ([ADR 0014](0014-editor-tools-and-mod-tools.md) records that exception to its editor-only rule). `symbols/definitionAt` takes the daemon token only. `symbols/namedMap`, the change map of named symbols, takes both too, for the `map_symbols` tool ([ADR 0052](0052-change-map.md), #1258).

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

The files are small, so real repositories take longer per file. The build stays on its own threads, and searches answer from what is indexed so far. (Measured before #651: since then a search during the first build waits for it, up to 2 s, so its time during the build is mostly that wait.)

## Accuracy of the fallback navigation

*This section describes the by-name heuristics. For Java and Kotlin they are now the last step after the resolver of the amendment below, and the misses it lists for those languages are fixed there.*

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

## Amendment (#574): a scoped, import- and type-aware resolver for Java and Kotlin

v0.3.0's language servers broke on first real use, and navigation is the feature people reach for first. The maintainer asked to try navigation without a language server first: instant, never "loading", nothing installed. The by-name heuristics above are honest but noisy on exactly the calls that matter (`order.total()` with three `total` methods in the project). #574 adds a resolver over the same index that reads what the code *writes down*: imports, packages, declared types, supertypes, constructors and arity. It does no inference.

### Resolution order

For an identifier that is not on a definition's own name and not a local (those two steps stay first and unchanged), `coqo_symbols::resolve` works out what kind of site it is and resolves it:

1. **Its kind of site**, from the language's adapter (`crates/symbols/src/lang/`):
   - a path in an `import` or `package`;
   - a type name (`Order`, `shop.Order`, `Order.Status`), and whether it is constructed (`new Order(1)`, Kotlin `Order(1)` or `: Base(1)`), with how many arguments;
   - a member after a receiver (`x.name`, `x.name(…)`, `x::name`), with how many arguments;
   - a bare name, called or not.
2. **A bare name:** members of the enclosing types, innermost first, and their supertypes; then the file's top level.
3. **A top-level name** (a type, a Kotlin top-level function):
   1. the same file, nested types included where visible;
   2. explicit imports and aliases (`import a.B`, `import a.B as C`, `import static a.B.m`);
   3. the same package (for the default package, the same folder);
   4. wildcard imports;
   5. the language's implicit names, `java.lang.*` and Kotlin's default imports. These are **external**: there is nowhere in the workspace to go, so nothing jumps.
4. **A member:** the receiver's type, then that type's members, breadth first through its supertypes and type aliases. Overloads are chosen by arity, with varargs and Kotlin default parameters taken into account. A constructor call goes to the constructor that fits; for a Kotlin class without one, it goes to the class. JVM interop works in both directions: Java `getTotal()` reaches Kotlin `val total`, and Kotlin `order.status` reaches Java `getStatus()`, preferring the getter. A member that isn't found while the supertype chain leaves the workspace, or one of `Object`/`Any`'s members, is external. If the type has no such member, Kotlin extension functions in scope come next, and they are never certain.
5. **A receiver's type** comes from what is written:
   - a local's or parameter's declared type;
   - `var x = new T(…)`, or Kotlin `val x = T(…)`;
   - a field's or property's declared type, or a Kotlin property initialized with `T(…)`;
   - a method's declared return type, for chains like `repo.find(id).total()`;
   - a cast (`(Order) x`, `x as Order`), `this`, `super`, or a type name (static access, Kotlin companion objects).
   - An inferred type (a lambda parameter, `val x = compute()`, generics bound at the call) is **unknown**, and the by-name ranking of the old heuristics answers it.
6. **The outcome:**
   - `resolved` is set when each step was certain and exactly one definition remains;
   - `external` is set when the name is in a library;
   - otherwise several candidates fall through to the old ranking (a best guess).

### What the index stores

Per file, besides the definitions:

- its package;
- its imports, each with a path, an alias, and whether it is a wildcard or static.

Per definition:

- a `detail`: the declared type of a field or property, the return type of a function, the supertypes of a type, or the aliased type of an alias. A Kotlin extension function's receiver type is kept after the separator.
- an `arity` byte: the parameter count, plus whether there are varargs or defaults.

Java records' components are indexed as fields (the Java tags query gained them).

Extraction runs once per file, in the index build, from the parse that already happens. The adapter reads the definition's node: `lang::definition_node` walks up from its name. Nothing else is parsed.

The saved index format went from version 1 to 2. Its queries hash now includes `ADAPTERS_VERSION`, so a change to what an adapter extracts rebuilds saved indexes the same way a query change does.

### Incremental updates

Nothing new to keep up to date:

- the index's files are replaced per file, as before;
- open buffers lay their current text over the snapshot, as before;
- a request resolves against that snapshot and overlay.

The daemon keeps the last eight files it analyzed for navigation (`nav::Analyzed`: the parse, its symbols, and their facts), keyed by buffer revision or file stamp. A second click in the same file doesn't parse it again, and an edit makes a new revision, so the next click sees it. The overlay reuses that analysis instead of parsing the buffer a second time.

### Per-language adapters

`lang::Adapter` is the one place that knows a grammar:

- `facts`: the package and imports;
- `detail`: types, supertypes and arity;
- `site`: the kind of site at an identifier;
- `expr`: what a receiver expression is;
- `binding_type`: a local's declared type, or its initializer;
- `implicit`: the names the language imports by itself.

Java and Kotlin share one JVM family, so Java resolves into Kotlin and the other way. TypeScript, Rust, Go and PHP keep the by-name heuristics until their adapters are written: one PR per language group, under #574 or its follow-ups.

### References

With the index at hand, `references_at` first resolves the definition under the cursor. If that is certain, each name-matched identifier in the family is checked with the same resolver, in its own file's language:

- it resolves to that definition: `resolved`;
- it resolves elsewhere (a local, another class's method of the same name, a library): left out;
- the resolver can't tell (an inferred receiver): kept as `name`, a possible reference.

A constructor stands for its class, so the references of `Order` include `new Order(…)`. Names that differ (Kotlin `val total` read from Java as `getTotal()`) aren't searched yet. When the definition isn't certain, references stay by name, as before.

### In the UI and for agents

- With the bolt off, or a server still loading, go to definition (Ctrl/Cmd+click, F12) acts on the outcome:
  - a resolved definition jumps with no label, like a server's answer;
  - a ranked one says "a best guess", and its picker is labelled "best guess";
  - an external one says "it is defined outside the workspace" and doesn't jump.
- References stay labelled approximate.
- `find_references_approx` marks resolved references `(resolved)` and says how many were resolved and how many are possible. Its structured output carries each one's `confidence`.
- Hover-lite (showing the declared type and signature from `detail`) needs a hover UI that Coqo doesn't have yet. It is left to a follow-up issue.

### Measured accuracy

The harness is `accuracy_jvm` in `crates/coqod/tests/real_servers.rs` (see docs/testing.md). It:

- samples call, member and type sites in a project with a fixed seed;
- asks JDT LS and kotlin-lsp (`intellisense.jvm_free_servers=true`, in a temp data dir) for the definition of each;
- asks `symbols/definitionAt` through the daemon's socket;
- compares the two by file and line.

A site where the server's target is in a library counts as right only when the index doesn't jump. A site the server has no answer for isn't counted.

| | checkout-service fixture (Java + Kotlin) | Apache Commons Lang 3.17.0 (Java, 500 files, 12.7k definitions) |
|---|---|---|
| Sites sampled | 300 | 300 |
| **Overall top-1** | **98.7%** (296/300) | **93.7%** (281/300) |
| Server's target in the workspace | 97.2% (105/108) | 85.5% (100/117) |
| Server's target in a library, index doesn't jump | 99.5% (191/192) | 98.9% (181/183) |
| Answers marked *resolved* that are right | **100%** of 104 | **98.9%** of 88 |
| Unique name | 100% of 66 | 100% of 38 |
| Ambiguous name | 92.9% of 42 | 78.5% of 79 |
| By case: resolved through a declared receiver type | 100% (51/51) | 100% (42/42) |
| By case: resolved as an enclosing type's member | 100% (2/2) | 100% (13/13) |
| By case: resolved through imports, package or file | 100% (51/51) | 96.3% (26/27) |
| By case: a local | n/a | 100% (6/6) |
| By case: ranked guess (inferred or unknown types, same-arity overloads) | 25% (1/4) | 44.8% (13/29) |

Where it is still wrong:

- **Fixture:** a lambda parameter's record accessors (`lines.forEach(line -> line.sku())`). The parameter's type is inferred.
- **Commons Lang:**
  - overloads with the same arity that differ only by parameter types (`ArrayUtils.isSameLength(int[], int[])` against `(long[], long[])`, `insert`, `removeAll`, `nullToEmpty`). They are ranked, labelled a best guess, and listed in the picker;
  - an anonymous class's `toString`.
- **The one resolved answer that disagreed:** the qualifier `Functions` in `new Functions.FailableBiConsumer<…>() {}`. JDT LS answers the nested interface; the index answers the outer class.

The reference answers come from JDT LS and kotlin-lsp, at Coqo's pinned versions. Commons Lang was cloned at test time into a scratch folder outside the repo and is not vendored.

### Measured speed

- **In-process,** release, `resolve_definitions_in_a_project` in `crates/symbols/tests/bench.rs`, on Commons Lang: 2,000 sites in 312 files. The largest files are around 9,000 lines.

  | | p50 | p95 | p99 | max |
  |---|---|---|---|---|
  | No cache (parse and resolve each time) | 3.95 ms | 30.7 ms | 34.9 ms | 38.8 ms |
  | First request in a file (parse, analyze, resolve; one per file, so large files weigh less than in the row above) | 0.81 ms | 6.5 ms | 12.3 ms | 38.6 ms |
  | **Warm** (file analyzed) | **0.18 ms** | **2.7 ms** | 6.7 ms | 9.0 ms |

- **Through the socket,** debug build, each site in a different file: on the fixture, p50 1.6 ms and p95 2.8 ms. On Commons Lang, p50 16 ms and p95 99 ms, dominated by parsing very large files in a debug build.
- **Indexing Commons Lang** in-process, release: 500 files in 0.5 s.

The warm budget (under 20 ms) holds with a wide margin. The first click in a very large file pays for one parse.

## Amendment (#1271): a definition's signature

A definition's **signature** is its declaration without its body, whitespace normalised, so two spellings of one declaration are equal and a changed parameter, return type or modifier is not. The skeleton map shows it for a box the agent will change (ADR 0064) and the drift check compares it with the approved one. `Document::signature(&Symbol)` (`coqo-syntax`) computes it on demand from the file's text and the definition's syntax node; `coqo_symbols::signature(doc, &SymbolRef)` and `signatures(doc)` serve index entries. The saved index does not hold it, so its format is unchanged.

It is built token by token from the tree and joined by one set of spacing rules, so whitespace, line breaks, trailing commas and comments never matter. It exists for Rust, TypeScript, TSX, JavaScript, Java, Kotlin, Go and PHP. Python and the data languages return `None`: they compare names only.

| | In the signature | Left out |
|---|---|---|
| Function, method, constructor | Modifiers and visibility, name, generics, parameters with types and defaults, return type, `where` / `throws` / `extends` clauses | The body |
| Type (class, struct, trait, interface, enum, module, impl, record) | Its header: modifiers, name, type parameters, supertypes, bounds, a record's components, Go's `type`, `struct` and `interface` keywords | Its members (each is a definition of its own) |
| Field, constant, variable | Modifiers, name and declared type | The initialiser, so `const X: u32 = 5` is `const X: u32` |
| Enum member | Its name (Rust: also a variant's payload, `B(i32)`) | Arguments, values |
| Function-valued constant (`const f = (a) => ...`) | `const f = (a: number): string`: parameters and return type | The body |
| Type alias | The aliased type (TypeScript object types are `{}`: their members are definitions) | |
| Declaration without a body (trait or interface method, abstract method, overload signature) | The whole declaration, without its `;` | |

- **Comments, attributes, annotations and decorators** are not part of a signature: they are metadata, and their order means nothing.
- **Modifier order** is sorted in Java, Kotlin and PHP (`public static` equals `static public`); in Rust and TypeScript the grammar fixes it.
- **`export`** (TypeScript, JavaScript) and the introducing keyword (`const`, `let`, Go's `type`, `const`, `var`) are part of it; Rust's `pub` is a modifier, Go's visibility is its name's case.
- **Inferred types** are not visible to a syntax tree: `const X = 5` is `const X`, so a change of a value's type alone is not a signature change. A language server could close this gap later.
- A declaration with several names (`public $x, $y;`) gives each name its own element.

## Consequences

- #301: the palette's `@` mode and a Symbols section in the mixed list. Each row has the kind's icon, the name with the matched characters lit, "in Container · path", and opens the file at the name.
- Agents: `find_symbol` (name or pattern, kinds, path glob, limit; absolute path, 1-based line, container path) and `find_references_approx` (by position, or by a name it resolves with a search first) on `symbols/search` and `symbols/referencesAt` (#205). The guide's one line tells agents to use `find_symbol` before grepping.
- #451 builds go to definition and find references with the bolt off on `symbols/definitionAt` and `symbols/referencesAt`.
- #83 (or any feature that needs "which symbol is this, and where else is it") can use the same routes, or `coqo-symbols` directly.
- Another source of workspace symbols (a server outside the LSP framework, a mod) is one more `WorkspaceSymbolProvider`.
- The index costs memory: a 48-byte record per definition plus its name, and container text shared between neighbours. That is an estimate of roughly 70 MB in the daemon for a million definitions while the workspace is open (not measured).
- Adding a language means adding its grammar's tags query to coqo-syntax and its id to `INDEXED_LANGUAGES`; the saved indexes rebuild themselves because the query hash changes.
