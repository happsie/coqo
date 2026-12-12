# 52. The change map: a code graph around a change, from the symbol index, for every language

- **Status:** Proposed (spike #798). The engine is go; the view waits for a design board. Amended 2026-12-12 (#1258): the map of named symbols, and the agent's `map_symbols` tool. Amended 2026-12-12 (#1264): the hybrid of open question 4 is decided, a ready language server's calls are merged over the index.
- **Date:** 2026-12-04
- **Issue:** #798. Builds on [ADR 0043](0043-workspace-symbol-index.md) (the symbol index and its navigation) and the coverage guard's hunks ([ADR 0020](0020-walkthroughs.md)).

## Context

Reading a change is easier with a map: what it changed, how those pieces call each other, what calls them (the blast radius) and what they now call. The maintainer asked how hard this is for **every** language Coqo ships, and to get something rendering inside Coqo.

Outside Coqo, code-graph tools (MCP servers and PR bots) all use the same recipe:

1. tree-sitter extracts definitions and call sites;
2. a registry of names resolves each call in order: the file's imports, then the same file or module, then a name that's unique in the project, then fuzzy matching;
3. every edge carries a confidence.

Examples:
- [code-review-graph](https://github.com/tirth8205/code-review-graph): PR blast radius, impact precision 0.55 on average in its own benchmark;
- [Codebase-Memory](https://arxiv.org/abs/2603.27277): a 6-step cascade, with type passes for Go and C/C++ only;
- [code-graph-mcp](https://github.com/danweinerdev/code-graph-mcp): Rust, edges tagged `resolved` or `heuristic`;
- [stack-graphs](https://github.com/github/stack-graphs): GitHub's precise name binding, archived in Sep 2025.

None publishes call-edge precision.

Coqo's index already does most of that recipe: definitions for 8 languages, the ranking above, and a resolver for Java and Kotlin that uses imports and types (#574). So the spike adds no new indexer and no external tool. It is built in Rust in `coqo-symbols` and `coqod`.

## Decision

**A change map engine in `coqo-symbols`** (`changemap.rs`), over what the index already has.

- **Changed symbols.**
  - Each hunk maps to the innermost definitions its lines overlap: a method rather than its class, a field when only the field changed.
  - Lines outside every definition, such as imports, are counted, not mapped.
  - Each node gets only the added lines that fall inside it, so one new file doesn't credit its whole length to every function.
- **Callees.** Every call or type use inside a changed callable is resolved with `nav::definition_in`, the same code as fallback go-to-definition. An edge is kept when the best candidate is found by the resolver, the same file, an import, the package or an enclosing type, or is the only definition of that name. A call that only matches several definitions by name is left out and counted, not guessed. **A call on a receiver of unknown type** (`items.map(…)`) needs the resolver, or `self`/`this` within the same file, because otherwise a library's `map` would link to the one workspace function named `map`. That one rule took a real Coqo commit (f80a92ce) from 187 nodes and 289 edges to 82 and 89, and removed nearly all the visible false callees.
- **Callers.** For each changed symbol:
  1. `nav::references_at` lists the references (the JVM ones are checked by the resolver);
  2. each site is **checked back**: what `definition_in` ranks first at the site must be the changed symbol;
  3. the caller is the innermost definition around the site.

  A caller through an unknown receiver counts only when the name has one definition in the workspace. At most 8 callers per symbol are kept, the surest and busiest first, and the rest are counted (`+N callers`).
- **Certain or likely: every link says whether it is a fact** (amended after the spike, at the maintainer's request: "if a link is non-factual, add something that tells that", without brittle mapping logic). There is one rule and no per-language resolution:
  - **certain** means the Java/Kotlin resolver proved the link (declared types, imports), or it is a plain call (no receiver, or `self`/`this`/`$this`) of a definition in the same file;
  - **likely** is everything else that was kept: matched by an import, the package, an enclosing type, or a name defined once in the workspace.

  The tab draws certain links solid and likely links dashed. A caller or callee card whose only links are likely carries a **likely** tag, and the legend's tooltip says what it means.
- **Tests.** A test is a node like any other, but its callees are not followed. Tests are kept as callers: "which tests exercise this change" is a signal.
- **Limits.** 40 changed symbols (the most changed first), 400 references read per symbol, and an 8 s budget in the daemon.

**`symbols/changeMap`** (daemon token only): the work tree of a root against a revision (default `HEAD`), untracked files included.
- The hunks come from `walkthroughs::coverage::scope_hunks`, and the files from the open buffers or the disk.
- The result has nodes (role `changed`, `caller` or `callee`, `+added −removed`, `test`, `moreCallers`) and edges (confidence and site count), plus what was left out: `unmappedHunks`, `moreChanged`, `ambiguousCalls`, `truncated`.

**A prototype view: the `change-map` tab** (the palette's **Change map**, Git category).
- Three columns: callers, then the changed symbols grouped by file, then callees. That's a layered layout, not a force-directed graph.
- Each column is ordered by the mean height of what its nodes link to in the column next to it towards the middle (a barycentre pass, outwards), and each card sits level with its links unless that would overlap the card above. The layout is deterministic, so it doesn't jump on refresh.
- Links between two changed symbols arc out to the right of the middle column.
- **One more layer, on demand.** A caller card has ◀, which adds *its* callers one column further left; a callee card has ▶ (functions and methods only), which adds what *it* calls one column further right. The same button folds the layer away, and with it any layers opened from there. A layer that finds nothing says so. Each click is one **`symbols/neighbours`** call (daemon token only): the callers or callees of any definition, by the same rules and limits as the map. Nodes already on the map are reused, not copied.
- **The columns spread over the tab's whole width** (190–290 px cards, the rest goes to the links). The map scrolls sideways only when the layers don't fit.
- Hovering a card brings out its links and dims the rest; a click opens the symbol.
- The header says how the map was made: per language, where its links came from (#1264, below; "From the symbol index, no language server" only when none answered), how many calls were left out, and whether time ran out.

## Measurements

The engine runs in a release build (`cargo test --release -p coqo-symbols --test changemap -- --ignored --nocapture`, `COQO_MAP_REV=<commit>`). The tab runs in a debug build through the daemon (`change_map_screenshots`, `COQO_MAP_FOLDER=<folder>`).

| Change | Map | Time |
|---|---|---|
| Shop fixture (3 changed symbols, 2 callers, 1 callee) | exact | 4 ms |
| Coqo f80a92ce: 6 files, 31 changed symbols | 82 nodes, 89 edges, 563 calls left out | 1.7 s (release; reading the 1,273 files and building the index took a further 4.6 s on one thread) |
| This spike's own work tree: 14 files, 184 changed symbols (40 shown) | 137 nodes, 180 edges, 458 calls left out, callers search timed out | 9.3 s (debug) |

**Where the time goes:** the callers search. Each changed symbol scans every file's text for its name (`memchr`), then parses the files that match. Building the map for f80a92ce scanned 35,950 file texts for 31 symbols.

**Precision, by hand, on f80a92ce:** no language server ran in this spike.
- **Callees:** 28 of 30 were right. The 2 wrong ones were gpui's `Window` matched to a workspace struct `Window`, and a third-party method matched by unique name.
- **Callers:** 13 of 21 were right. All 8 wrong ones were the same mistake: `Placement::…` in `third_party/` belongs to another `Placement` (gpui's), and Rust has no import facts in the index, so a type path's name can't be told apart from another crate's.
- On this spike's own change, the same cause gave false callers of the new free function `layout` (other code calling a different `layout`), plus `Target` and `Window` pointing at the wrong same-name types.

**Readability:** a change of a few dozen symbols reads well. A change made mostly of new files, like this spike, turns into a dense fan of links between the new file's own symbols. Those links need bundling per file, or the new file folded into one node.

**Every language, one small change each** (`crates/symbols/tests/changemap.rs`): Rust, TypeScript, TSX (a JSX element as the call), JavaScript, Java, Kotlin, Go and PHP all find the caller in another file, the plain call in the same file (always **certain**), and the call into another file. The only fix it took was PHP's `$this->`. Python is indexed but left out for now.

## Consequences and follow-ups

- **Go for the engine.** Every language gets a useful map now, with no language server. The engine's misses come from one missing fact, not from the approach.
- **Import facts for Rust, TypeScript/JavaScript, Go and PHP come first.** They're what Java and Kotlin already have, and the main source of both callee and caller errors. That's #574's adapter work, brought forward: one PR per language group.
- **Call sites in the index** (question 1 of #798): store each definition's call-site names in the per-file pass. The callers search then reads only the files that call the name, instead of scanning every file per changed symbol, which removes the 8 s budget problem. The saved index format version goes up.
- **Precision against a language server** (question 3 of #798) is not measured yet. The ground truth is rust-analyzer's and JDT LS's call hierarchies, with the ⚡ bolt on. The **hybrid** (question 4) follows from it: with the bolt on, ask the server for just the changed symbols' incoming and outgoing calls, and label the edges `lsp`. Decided in #1264 (the amendment below).
- **The view needs a design board** before it ships beyond a prototype (maintainer). Open points:
  - bundling links per file and folding new files;
  - grouping callers and callees by file or module;
  - where it lives: beside the diff, in the walkthrough player (steps as nodes; uncovered symbols like the coverage guard's hunks), or in the skeleton (planned versus actual, as a visual drift guard);
  - a PR scope (`base..head`) as well as the work tree.
- **Considered and not taken:**
  - **An external code-graph MCP server as a sidecar.** It would parse the repository a second time, keep a second index fresh, and push UI data through an agent-tool shape. The index already has the definitions, the ranking and the watcher.
  - **stack-graphs.** It's more precise by design, but archived. Read it as a design, not a dependency.
  - **A force-directed layout.** It moves on every refresh and turns into a hairball. The map is one hop around a known centre, which a layered layout shows directly.

## Amendment 2026-12-12: PHP links (#1261)

A hand-judged measurement (BookStack, YOURLS, kanboard) found that every wrong **certain** PHP link had one cause: a bare builtin or framework helper (`time()`, `date()`, `redirect()`, `trans()`) bound to a method of the same name in the same file. It also found that calls through inherited methods and top-level code were missed. PHP now has a resolver adapter (`lang/php.rs`), like Java and Kotlin:

- **A call with no receiver is a function.** It never matches a method, not even one in the same class. Lookup order: the file, a `use function` import, the file's namespace, then the global namespace. A name the workspace defines no function for is PHP's or a library's (external). There is no list of builtins. Several definitions of one function (declared conditionally) are not certain.
- **`use` imports resolve by namespace.** The namespace is the file's package and imports are full paths (`\` written as `.`). `use Illuminate\Http\Request` is not `BookStack\Http\Request`. A qualified name (`\A\B`, `A\B`, `namespace\B`) resolves to its full path.
- **Inheritance.** A class's supertypes are its traits (`use LogsActivity;`), then what it `extends`, then what it `implements`: the order PHP looks a method up in. `$this->m()`, `self::m()` and `static::m()` walk them. `parent::m()` starts at the class it extends. When the chain reaches a class outside the workspace (a framework base class) and the method isn't found, the call is external.
- **A variable is never a caller.** `$update` holds a value, not the method `update`. Only a static property (`self::$count`) is a member.
- **The file is the caller of top-level code.** A call outside every definition (a script's or a template's top level) gets the file as its caller: a `Module` node named after the file. This rule is not PHP-specific, and other languages (#1262, JS/TS) reuse it.
- **Vendored code** (any `vendor/` folder) is never a callee, in any language.

**What PHP's graph can't see** (not knowable without running code):
- **facades** (`Theme::dispatch()` reaches `ThemeService::dispatch` through `__callStatic`). A static call on a workspace class that doesn't declare the member is *unknown*, not external, so the name ranking can still link it as **likely** when the name is unique;
- **container lookups by string** (`app('x')`, `$container['x']`);
- **`__get` and `__call` magic** (kanboard's `$this->taskFinderModel`);
- **hooks and other string callables** (`yourls_add_filter('x', 'fn')`, `call_user_func`, route tables).

**Typed receivers are left to the language server.** The adapter reads no declared property, parameter or return types: `$this->pageQueries->findVisibleByIdOrFail()` (constructor-promoted property) and `$x->m()` stay with the name ranking, as **likely** at best. #1264 asks a ready language server for incoming and outgoing calls, with the index as the base.

**Measured again** with the same symbols (neighbours of 39 symbols across the three repos, every caller counted including those past the 8-caller limit). The commit maps were not re-run.

| | before: certain / likely | after: certain / likely |
|---|---|---|
| Callees | 20 / 39 | 54 / 0 |
| Callers | 29 / 1111 | 992 / 33 |

- The links that went away were read at their sites (every distinct case; a sample of the 129 `time()` sites): bare builtins or Laravel helpers (`time()` ×129 sites in kanboard, `trans()`, `redirect()`, `config()`, `dispatch()`, `empty()`, `reset()` into `vendor/`), `$update` variables, and `Illuminate\Http\Request` matched to `BookStack\Http\Request`.
- New certain links: inherited `$this->checkOwnablePermission()` (BookStack, 88 callers, likely before) and `$this->getProject()` (kanboard, 0 → 134 callers), plus `parent::getProject()`. Unique global functions (`yourls_*`, BookStack's `user()`) are now certain. Five top-level `yourls_redirect(…)` call sites now have their files as callers.
- Still missing: `findVisibleByIdOrFail` (0 of 14 callers) and `getUrl`, both called through injected properties (#1264), and kanboard's calls through `__get`.

## Amendment 2026-12-12: Rust's scoping rules (#1260)

A hand-judged measurement (starship and axum, 6 commits and 27 symbols) found that in Rust about 1 in 5 **certain** links was wrong, and that callers of `Type::method()` on a generic type were never found. The skeleton map plans on this graph (epic #1256), so the name ranking now follows Rust's own rules (`crates/symbols/src/lang/rust.rs`). Rust still has no resolver adapter: the rules only drop what a name *can't* be, and say which definition a path names.

- **Generic impls.** An `impl Route<E>`, `impl<'a> Context<'a>` or `impl Trait for &'a Foo` stands for `Route`, `Context`, `Foo` when a path names it, so `Route::new` finds its callers and callees.
- **Associated items** (anything in an `impl` or a `trait`) are reached through a path or a receiver, never by a bare name. A bare `Future`, `Output`, `Error` is never some impl's `type Future`; a bare call `parse()` is never a method `parse`. `Self::X` is an item of the enclosing impl's type, and an associated type only of that very block. A path through a generic parameter in scope (`T::Rejection`, `F::Future`) is left out: only a language server knows it.
- **Receivers.** `x.name(…)` is a method and `x.name` a field, of a type still unknown; never a free function. A field is named bare only in `Foo { name: … }`.
- **Paths.** `Type::name` is an item of that type, or a trait's method reached through it (ranked below the type's own). `module::name` is an item of the file `module.rs`, a folder `module/` or an inline `mod module`. A name right before `::` is a type or a module, never a function. `self::`, `super::` and `crate::` name a module's items.
- **Scopes.** An item of an inline module (`mod tests`) or a function body (a fn-local `macro_rules!`) is visible by its bare name only inside it, or in another file only through an import of that module, so an explicit `use` wins. Each file is a module of its own: the same folder is no package.
- **Namespaces.** `name!` is a macro and `name(` never is. Tokens inside a `macro_rules!` body are a pattern, neither calls nor callers, and Rust has no top-level callers (#1261's file node): a `use` line is an import and an `impl` header names a type without calling it.
- **The standard library.** The prelude's names (`Ok`, `Err`, `Some`, `None`, `Vec`, `Option`, …) and names a `use std::…` (or `core`, `alloc`) brings in are external unless the file defines or imports them otherwise. A `use` is read whole, even across lines.
- **Tests.** Functions in an inline `mod tests` are tests (their callees are not followed).
- **References of a path-only item.** An associated function without `self`, a constant, a type or a variant is only reached as `Type::name` or `Self::name`. Its references (the callers search, and find references) read only the files that name the type, and only those paths in them, so a common name such as `new` no longer fills the 400-reference limit with other types' `new`.

**Measured again** with the same harness, outputs and judging rule (every changed edge judged by reading the source at both ends; unchanged edges keep the earlier judgement):

| Rust, starship + axum | Before | After |
|---|---|---|
| Certain callees, right | 55 / 69 | 57 / 57 |
| Certain callers, right | 56 / 66 | 54 / 54 |
| Callers of `StringFormatter::new` | 0 of 142 sites | 142 of 142 |
| Callers of `Route::new` | 0 of 12 sites | 12 of 12 |
| Callers of `Module::new` | 0 of 3 sites | 3 of 3 |

All 14 wrong certain callees and all 10 wrong certain callers are gone. The cost: 6 certain callees from tests are no longer drawn (tests' callees are not followed once a test in `mod tests` is known as one), and 2 certain callers plus 5 likely links that a `macro_rules!` body really makes once expanded (`top_level_handler_fn` calling `on`) are dropped with the body's tokens. Likely links: 17 wrong ones gone, 7 right ones lost (the 5 above, one test callee, one that matched only by a coincidence of file name), and 198 gained, all judged right (the 110 below one by one, the rest by group from samples): each `xxx::module(…)` now goes to its own file (110 links, not one), methods called through a receiver no longer tie with free functions of the same name, and the path-only callers above.

**What Rust still can't see without a language server:**
- the type of a receiver (`router.route(…)`, `svc.call(…)`): a method defined more than once is left out, which is why `Router::route` still finds 11 of its 538 call sites;
- trait dispatch: which impl's `call` a `Service::call` reaches, and a trait's own associated types (`type Future;` in a `trait` is not indexed);
- generic parameters (`T::new()`), type aliases of a type (`type R = Route<E>; R::new()`), `use … as` renames and re-exports (`pub use`), which the import ranking reads as text;
- what a macro expands to, `macro_rules!` and procedural alike.

## Amendment 2026-12-12: TypeScript and JavaScript links (#1262)

A hand-judged measurement (nest and excalidraw in TypeScript, eslint and svelte in JavaScript) found that what the graph showed for the web family was mostly right, and that much was missing: multi-line imports (svelte's runtime `get`: 0 of 30+ callers), `require`-bound modules, JSX children (`LayerUI` renders 43 components, 0 shown), `#private` methods, code in `describe`/`it` callbacks. Imports were matched as line text. Five certain links were wrong: overload signatures counted as call sites, a class in one `it` block linked to its namesake in another, and a shorthand method (`fix(fixer) {…}`) read as a call. The web family now has its own resolver (`web.rs`), next to the JVM and PHP adapters:

- **Import facts.** The index stores each file's bindings with their module specifiers: `import` in every form (default, named, renamed, namespace, multi-line, `import x = require(…)`), top-level `require` bindings (`const x = require('./x')`, `const { a } = require(…)`), and exports (`export { a as b }`, `export … from`, `export *`, `export default`, `module.exports = …`, `exports.a = …`). A relative specifier is a path, tried with the family's extensions and `index` files (`./cart.js` in TypeScript names `cart.ts`). A bare one (`react`, `iterall`) is a package outside the workspace, unless the workspace has exactly one shallowest folder of that name with an `index` file (a monorepo's `@excalidraw/element`): then it is a **likely** import, never a certain one. Re-exports are followed (barrels, `export *`, default re-exports). A file with only re-exports is in the index's snapshot even though it defines nothing.
- **A name on its own** is the innermost visible definition of its file (a class declared in an `it` block stays in that block), else what its import binding names, else a global. JavaScript has no implicit `this`, so it is **never a class member**. In a module (a file that imports or exports), a name defined and imported nowhere is a global: it links to nothing. A same-file `const f = () => …` is the definition, not a local, so its calls are links.
- **Members.** `ns.f` through a namespace import or a `require`d module is that module's export `f`. `Cart.of` and `config.load` are members of the class or object literal the name resolves to. `this.m` and `super.m` are members of the enclosing class and of the classes it `extends` (stored as the class's detail). An unknown receiver (`x.push()`, `cache.clear()`) **never reaches a top-level function**; it reaches a member only as a **likely** link when the receiver is named after the member's file (`container.getModules()`), or when the member's name is defined once in the workspace.
- **Definitions.** Arrow class fields, an object literal's arrow properties (`perform: () => …`) and components wrapped in `memo(…)` or `forwardRef(…)` are definitions (the tags queries changed). Overload signatures, shorthand methods, object keys and JSX attributes are declarations, never call sites; of several overloads, the last one (the implementation) is the target.
- **JSX elements are callees** of the component that renders them, once: the closing tag is not a second site, and a lowercase tag (`<div>`) is an element, not a component.
- **`#private` methods and fields** are searched with their `#`.
- **Other names.** A definition's callers include its uses under the names it is exported as (`export { let_builder as let }`, used as `b.let(…)`) and the local names other files import it as (`const assert = require('./assert')`).
- **The file is the caller** of top-level code and of anonymous callbacks (`describe('…', () => …)`), by the rule of the PHP amendment. Import lines, `export default x`, `module.exports = …` and closing tags are not call sites.
- **Receivers are read from the tree**, so a comment ending with `.` before a call is not a receiver.
- **Certain** means the resolver followed the file's scope and relative imports to exactly one definition. A same-file match the resolver didn't confirm is **likely**.

**What the web graph can't see:**
- **a receiver's type** (`app.actionManager.executeAction(…)`, `this.client.send(…)` through an injected constructor parameter): left to the language server (#1264), which this amendment doesn't try to replace with declared-type reading;
- **interface dispatch** (a call through an interface to the classes that implement it);
- **string and visitor dispatch**: `obj[name]()`, visitor tables (`{ BinaryExpression: report }` called by a walker), event names, route tables, decorators' metadata;
- **path aliases** (`@/components/x` from `tsconfig` `paths`) and package `exports` maps, beyond the monorepo folder rule;
- **dynamic `import()`** and a `require` inside a function.

**Measured again** with the same symbols (neighbours of about 60 symbols in nest, excalidraw, eslint and svelte; every caller counted, including those past the 8-caller limit) and the same 13 commits' maps, before and after, release build:

| | before: certain / likely | after: certain / likely |
|---|---|---|
| Neighbours: callees | 107 / 131 | 233 / 67 |
| Neighbours: callers | 220 / 970 | 598 / 1055 |
| Commit maps: all links | 62 / 107 | 177 / 43 |

- The five wrong certain links are gone (read in the outputs): `Reflector` → `getAllAndOverride` ×2 (the overloads are declarations), `TestModule` → the other block's `TestController` (the `it` callback's file is now the caller of the right one), and eqeqeq's `report` → `fix` ×2.
- Recall on the cases that were 0: svelte's runtime `get` has 81 certain callers (283 sites; 1 likely before), `LayerUI` 53 certain callees (its components and hooks; 1 before), eslint's `hash` 3 certain callers through `require` (0 before), `#skips` 5 callers (0), and the compiler's `b.call(…)` through `import * as b from '#compiler/builders'` 119 callers (115 of them likely: the alias is matched by its path segment; 67 likely before, by unique name). `executeAction` stays at 0 of 66: every call goes through a typed receiver (#1264).
- A sample of the new certain links was read at both ends (about 20, in all four repos: relative imports, JSX tags, `require`, a package-folder import, block scope, the file as caller); all were right. One likely link in the sample was a mock (`mockReflector.getAllAndOverride.mockReturnValue`, by unique name). The likely links were re-counted, not re-judged.
- Index build, one thread, median of three: nest 883 → 905 ms, svelte 505 → 535 ms, excalidraw 844 → 883 ms (more definitions from the query changes, and the import facts). A commit map can take longer, since a site in the web family now builds the resolver's view (excalidraw a0351b8: 0.48 → 1.8 s, within the 8 s budget).

## Amendment (2026-12-12, #1258): the map of named symbols, and as a tool for the agent

The skeleton is being rebuilt on this map (epic #1256). At planning time there is no diff: the agent names the existing symbols it will change, and Coqo answers with the same map for them. The agent asks for it itself.

**The engine: `changemap::named_map`.** The named symbols take the place of the changed ones (role `changed`, nothing added or removed), and steps 2 and 3 above run unchanged: the same callees and callers code, the same checking back, confidence, test rule and limits (40 symbols at the centre, in the order given, the rest counted in `moreChanged`; 8 callers each; 400 references; the 8 s budget). There is no second resolver. For the same symbols the map is the same, and a test per language checks that (below).

**How a symbol is named.** By its **file and its own name**, narrowed only when that is not enough:
- `path` (root-relative, with its root) and `name` (`total`, not `Cart.total`) are required;
- `container`: the innermost containers, outermost first, matched as a suffix (`["Cart"]` matches a method of `shop::Cart`);
- `kinds`: only definitions of these kinds;
- `line`: a line of the definition, from its first to its last (a nested definition of the same name: the innermost).

A file is the place that both a UI (it has the node it shows) and an agent (it has read the file, or used `find_symbol`) know for sure; a name alone is not unique across a workspace, and a position is easy for a UI and hard for an agent. The index has no stable symbol ids, so ids were not taken.

**A name is never guessed.** Each name comes back, in order, as one of:
- `mapped`, with its node;
- `ambiguous`: several definitions match (two `refund`s in one file), with every candidate (its container, kind and lines), and none is mapped;
- `unknown`: none matches, with the file's definitions of that name that the container, kind or line ruled out (often none);
- `noFile`: the file is not one the index has (or an open buffer's). Only files in the index's listing are read, so a made-up path reads nothing;
- `leftOut`: found, but past the limit of 40.

**`symbols/namedMap`**, beside `symbols/changeMap`: `{ workspace, symbols: [SymbolName] }` (at most 100) → `{ map: ChangeMapResult, names: [NamedSymbol] }`. It reads open buffers as the change map does (`with_index`). Unlike `symbols/changeMap`, it takes **a session token for its own workspace** as well as the daemon token (`Access::workspace`, as `symbols/search` and `symbols/referencesAt` do), because the agent's tool calls it from the bridge; it reads nothing the session could not already read with those two.

**The Editor MCP tool `map_symbols`.** It exists because the harness has no equivalent: the agent could rebuild callers and callees with Grep and Reads, but not *this* map, which is what the user will see and what the skeleton's drift check will compare against. Arguments: `symbols`, 1 to 40 of `{ path, name, kind?, line?, root? }`, where `name` may be qualified as the language writes it (`Cart.total`, `Cart::total`, `Cart#total`, `Cart->total`, `Shop\Cart\total`; the part before the last separator is the container). Paths are absolute or root-relative and lines 1-based, as in every Coqo tool. The text answer, per mapped symbol: its place and qualified name, then `called by:` and `calls:`, one line each with `certain` or `likely` and the site count; then `Not mapped:` with each ambiguous or unknown name and its candidates, and how to name it better; then `Left out:` (calls matching several definitions, time ran out, the index still building). The structured answer has the same per symbol (`status`, `callers`, `callees` with `confidence` and `sites`, `moreCallers`, `candidates`).

**Tests.** `crates/symbols/tests/changemap.rs`: every per-language test (Rust, TypeScript, TSX, JavaScript, Java, Kotlin, Go, PHP) also names the diff map's changed symbols by path and name only and checks the same nodes and the same links, each as sure; plus an unknown name, an unknown or outside file, two `refund`s narrowed by container or by line, and the limit. `crates/coqod/src/mcp_tools/bridge_tests.rs` (`map_symbols_end_to_end`): the tool through the bridge on a real daemon.

## Amendment 2026-12-12 (#1264): the hybrid, a ready language server over the index

The four language measurements above found the same blind spot everywhere: calls through a typed or injected receiver (`this.svc.run()`, `$this->pages->findVisible()`, `router.route(…)`, `next.run()`) and interface or trait dispatch. The index can't know a receiver's type in those languages, and the resolvers were deliberately not taught declared-type passes. A language server knows the types. Open question 4 is decided: **the index stays the base, and a ready server adds and corrects.**

**Who is asked.** For each symbol at a map's centre (the diff map's changed symbols, the named map's symbols; not the tab's extra ◀/▶ layers), the daemon looks at its language's servers in the manager (`LspManager::readiness`), without starting anything:
- **ready** (an instance runs and is Ready): asked;
- **loading** (starting, importing, indexing): not asked and not waited for. A loading server's call hierarchy is partial (rust-analyzer answers before it is quiescent), and "the server didn't list it" must mean something before it can drop a link;
- **off** (not switched on in the bolt, stopped, failed, or switched on but not running now, for example released while the daemon was idle), **not installed**, or **none** (Coqo has no server for the language): not asked. The map never starts a server; languages stay the user's choice.

**What is asked.** Of a function or method: `textDocument/prepareCallHierarchy` at its name, then `callHierarchy/incomingCalls` and (not for a test) `outgoingCalls`. Of anything else (a type, a field, a constant), or of a function when the server has no call hierarchy: `textDocument/references`, for its callers only. Only Ready instances are asked (`ready_call_hierarchy`, `ready_references`). The servers are asked concurrently with the index's own callers search and within the **same deadline** (8 s from the request): at the deadline the requests are dropped and what arrived is kept, per side. An answer with a server error is no answer.

**The merge** (`changemap::merge_server`), per symbol and side (callers, callees) that a server answered, even with nothing:
- a link the server lists and the index found is **certain**, source `both`;
- a link only the server lists is added, **certain**, source `server` (a node is made for a caller or callee the index didn't have: the definition the server names, or around the reference; the file for top-level code, as in the PHP amendment; never vendored code or a file the index can't parse);
- a link only the index found stays as it was where the server didn't answer that side. Where it did and didn't list it: a **likely** link is dropped, a **certain** one stays and is **disputed** (both sources are young; a disagreement is worth seeing, not hiding). A callee that can't be called (a type used in the body) is never compared: a call hierarchy doesn't list type uses. Note that a call hierarchy also leaves out a function used as a value, so such a likely caller goes once the server answers.
- the callers limit (8) applies again to the merged callers, the index's callers past the limit included, so `+N callers` counts each caller once.

**On the wire.** Every edge carries `source: index | server | both` and `disputed` (omitted when false), the shape ADR 0064's skeleton map reuses. The result carries `sources`, per language at the centre: `{ language, server: ready | loading | off | notInstalled | none, used: index | indexAndServer, partial }` (`partial`: a ready server didn't answer everything before the deadline). The protocol spells ADR 0064's `not_installed` and `index_and_server` in camelCase, like the rest of it.

**In the tab.** The header has one line per map, e.g. "Rust: index + language server · Kotlin: index, server not ready" (or "server off", "server not installed", "server didn't answer in time"); its tooltip says a loading or off server is not asked and Refresh asks again. The legend's tooltip no longer says "no language server" when one answered. A disputed link is drawn rose, and the legend shows **disputed** (with its tooltip) whenever the map has one. **`map_symbols`** says the same per language in its first line ("links from rust: the index and its language server; kotlin: the index (language server not ready)"), each link adds "from the language server", "confirmed by the language server" or "the language server didn't list it", and the structured answer has `source`, `disputed` per link and `sources`.

**Tests.** `crates/symbols/tests/changemap.rs`: the merge alone (a typed-receiver call added, certain, from the server; a likely link dropped and a certain one disputed; no answer, no change; the callers limit). `crates/coqod/tests/it/change_map_lsp.rs`, with the scripted server (`--calls`, `--calls-hang`, `--no-call-hierarchy` in `coqo_lsp_client::mock`): a ready server through `symbols/namedMap`; off and loading (the map is the index's, says why, and the server got no request); references when there is no call hierarchy; and a server that never answers, cut at a 2 s budget against a 120 s request timeout. `crates/coqod/tests/real_servers/change_map.rs` (opt-in, `graph_*`): per language, the same project's map with the language off and then ready.

**Measured** (`graph_*`, Linux, 2026-12-12): each case's caller was missing from the index's map and present, certain, from the server, once ready.

| Server | The call the index misses | Asked with | Ready in | Map |
|---|---|---|---|---|
| rust-analyzer | `r.route()`, `route` defined on two types | call hierarchy | 1.8 s | 0.17 s |
| vtsls | `this.svc.run()`, an injected constructor parameter | call hierarchy | 0.3 s | 0.24 s |
| JDT LS | `l.post(cents)` in a lambda (`List<Ledger>`); `books.ledger().post()` the index already resolves | call hierarchy | 1.8 s | 1.6 s |
| gopls | `s.orders.Get(id)`, a struct field's type | call hierarchy | 0.3 s | <0.01 s |
| Intelephense (no licence) | `$this->pages->findVisible()`, a constructor-promoted property | references (no call hierarchy) | 0.5 s | 0.01 s |

Phpactor (PHP's default) was not run: the machine has no PHP. kotlin-lsp and Python's servers were not run either. The UI was checked by its tests, not in the running app.
