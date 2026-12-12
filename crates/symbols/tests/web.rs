// SPDX-License-Identifier: Apache-2.0

//! The code graph's TypeScript, TSX and JavaScript rules (#1262): import
//! facts, the links that must not be made, definitions and JSX callees, and
//! the file as the caller of top-level code. One small fixture per rule.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_symbols::changemap::{ChangeMap, Direction, MapLimits, neighbours};
use coqo_symbols::nav::{self, IndexFiles};
use coqo_symbols::{FileKey, FileSymbols, Pos, Stamp, SymbolIndex, indexed_language};
use coqo_syntax::Document;

/// A workspace in memory.
struct Ws {
    texts: HashMap<FileKey, String>,
    index: SymbolIndex,
}

impl Ws {
    fn new(files: &[(&str, &str)]) -> Self {
        let mut index = SymbolIndex::new();
        let mut texts = HashMap::new();
        for (path, text) in files {
            let key = FileKey::new(0, *path);
            let lang = indexed_language(path).unwrap();
            index.insert(
                key.clone(),
                Stamp::default(),
                Arc::new(FileSymbols::extract(lang, text)),
            );
            texts.insert(key, (*text).to_owned());
        }
        Self { texts, index }
    }

    /// Where the `nth` (0-based) whole word `word` of `path` starts.
    fn pos(&self, path: &str, word: &str, nth: usize) -> Pos {
        let text = &self.texts[&FileKey::new(0, path)];
        let at = text
            .match_indices(word)
            .filter(|(i, _)| {
                let ok = |c: char| c.is_alphanumeric() || c == '_' || c == '#';
                !text[..*i].chars().next_back().is_some_and(ok)
                    && !text[i + word.len()..].chars().next().is_some_and(ok)
            })
            .nth(nth)
            .unwrap_or_else(|| panic!("{word} #{nth} not in {path}"))
            .0;
        let line = text[..at].matches('\n').count();
        let col = text[..at].rsplit('\n').next().unwrap().chars().count();
        Pos::new(line as u32, col as u32)
    }

    /// One layer around the definition whose name is the `nth` `word` of
    /// `path`: `from -> to Confidence xSites` per edge, sorted.
    fn layer(&mut self, path: &str, word: &str, nth: usize, direction: Direction) -> Vec<String> {
        let at = self.pos(path, word, nth);
        let snapshot = self.index.snapshot();
        let listing = self.index.listing();
        let key = FileKey::new(0, path);
        let texts = &self.texts;
        let read = |k: &FileKey| texts.get(k).cloned();
        let m = neighbours(
            &key,
            texts[&key].clone(),
            at,
            direction,
            &listing,
            &read,
            IndexFiles {
                snapshot: &snapshot,
                overlay: &[],
            },
            MapLimits::default(),
        );
        assert_eq!(
            m.nodes.first().map(|n| n.name.as_str()),
            Some(word),
            "no definition at {word}: {m:#?}"
        );
        links(&m)
    }

    fn callers(&mut self, path: &str, word: &str, nth: usize) -> Vec<String> {
        self.layer(path, word, nth, Direction::Callers)
    }

    fn callees(&mut self, path: &str, word: &str, nth: usize) -> Vec<String> {
        self.layer(path, word, nth, Direction::Callees)
    }
}

/// `from (file:line) -> to (file:line) Confidence xSites`, sorted.
fn links(m: &ChangeMap) -> Vec<String> {
    let node = |i: usize| {
        let n = &m.nodes[i];
        format!("{} ({}:{})", n.name, n.file.path, n.lines.0 + 1)
    };
    let mut out: Vec<String> = m
        .edges
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {:?} x{}",
                node(e.from),
                node(e.to),
                e.confidence,
                e.sites
            )
        })
        .collect();
    out.sort();
    out
}

// ---- (a) Import facts -------------------------------------------------------

#[test]
fn a_multi_line_import_links_its_uses() {
    let mut ws = Ws::new(&[
        (
            "src/internal/runtime.js",
            "export function get(signal) {\n  return signal.v;\n}\n\nexport function set(signal, v) {\n  signal.v = v;\n}\n",
        ),
        (
            "src/internal/dom/each.js",
            "import {\n  get,\n  set\n} from '../runtime.js';\n\nexport function each(items) {\n  return get(items);\n}\n",
        ),
        // Another `get`, so the name alone can't tell.
        (
            "src/compiler/scope.js",
            "export function get(name) {\n  return name;\n}\n",
        ),
    ]);
    assert_eq!(
        ws.callers("src/internal/runtime.js", "get", 0),
        ["each (src/internal/dom/each.js:6) -> get (src/internal/runtime.js:1) Certain x1"]
    );
    assert!(ws.callers("src/compiler/scope.js", "get", 0).is_empty());
    assert_eq!(
        ws.callees("src/internal/dom/each.js", "each", 0),
        ["each (src/internal/dom/each.js:6) -> get (src/internal/runtime.js:1) Certain x1"]
    );
}

#[test]
fn a_require_bound_module_links_its_uses() {
    let mut ws = Ws::new(&[
        (
            "lib/cli-engine/hash.js",
            "function hash(str) {\n  return str.length;\n}\n\nmodule.exports = hash;\n",
        ),
        (
            "lib/util.js",
            "function format(s) {\n  return s;\n}\n\nmodule.exports = { format };\n",
        ),
        (
            "lib/cli-engine/cache.js",
            "const hash = require('./hash');\nconst util = require('../util');\nconst { format } = require('../util');\n\nfunction key(file) {\n  return hash(util.format(file)) + format(file);\n}\n\nmodule.exports = { key };\n",
        ),
        ("lib/other.js", "function format(x) {\n  return x;\n}\n"),
        // The module's value under another local name.
        (
            "lib/cli-engine/digest.js",
            "const digest = require('./hash');\n\nfunction sum(file) {\n  return digest(file);\n}\n",
        ),
    ]);
    assert_eq!(
        ws.callees("lib/cli-engine/cache.js", "key", 0),
        [
            "key (lib/cli-engine/cache.js:5) -> format (lib/util.js:1) Certain x2",
            "key (lib/cli-engine/cache.js:5) -> hash (lib/cli-engine/hash.js:1) Certain x1",
        ]
    );
    assert_eq!(
        ws.callers("lib/cli-engine/hash.js", "hash", 0),
        [
            "key (lib/cli-engine/cache.js:5) -> hash (lib/cli-engine/hash.js:1) Certain x1",
            "sum (lib/cli-engine/digest.js:3) -> hash (lib/cli-engine/hash.js:1) Certain x1",
        ]
    );
}

#[test]
fn renamed_namespace_default_and_re_exported_imports_link() {
    let mut ws = Ws::new(&[
        (
            "src/utils/builders.js",
            "function let_builder(id) {\n  return id;\n}\n\nexport function call(f) {\n  return f;\n}\n\nexport { let_builder as let };\n",
        ),
        (
            "src/utils/index.ts",
            "export * from './builders.js';\nexport { default as Cart } from './cart';\n",
        ),
        (
            "src/utils/cart.ts",
            "export default class Cart {\n  total(): number {\n    return 1;\n  }\n}\n",
        ),
        (
            "src/visit.ts",
            "import * as b from './utils/builders.js';\nimport { call as invoke, Cart } from './utils';\n\nexport function visit() {\n  b.let(invoke(1));\n  return new Cart();\n}\n",
        ),
    ]);
    assert_eq!(
        ws.callees("src/visit.ts", "visit", 0),
        [
            "visit (src/visit.ts:4) -> Cart (src/utils/cart.ts:1) Certain x1",
            "visit (src/visit.ts:4) -> call (src/utils/builders.js:5) Certain x1",
            "visit (src/visit.ts:4) -> let_builder (src/utils/builders.js:1) Certain x1",
        ]
    );
    // `b.let(…)` is a use of `let_builder`, exported under another name.
    assert_eq!(
        ws.callers("src/utils/builders.js", "let_builder", 0),
        ["visit (src/visit.ts:4) -> let_builder (src/utils/builders.js:1) Certain x1"]
    );
}

#[test]
fn a_package_import_is_external() {
    let mut ws = Ws::new(&[
        (
            "src/iterate.ts",
            "import { iterate } from 'iterall';\nimport create from 'eslint';\n\nexport function walk(xs: number[]) {\n  iterate(xs);\n  return create();\n}\n",
        ),
        (
            "test/helpers.spec.ts",
            "export function iterate(xs: number[]) {\n  return xs;\n}\n",
        ),
        (
            "tests/fixtures/eslint.config-tick.js",
            "export default function create() {\n  return 1;\n}\n",
        ),
    ]);
    assert!(ws.callees("src/iterate.ts", "walk", 0).is_empty());
    assert!(ws.callers("test/helpers.spec.ts", "iterate", 0).is_empty());
    assert!(
        ws.callers("tests/fixtures/eslint.config-tick.js", "create", 0)
            .is_empty()
    );
}

#[test]
fn a_monorepo_package_is_a_likely_import() {
    let mut ws = Ws::new(&[
        (
            "packages/element/src/index.ts",
            "export { getCommonBounds } from './bounds';\n",
        ),
        (
            "packages/element/src/bounds.ts",
            "export function getCommonBounds(xs: number[]) {\n  return xs;\n}\n",
        ),
        (
            "packages/app/src/stats.ts",
            "import { getCommonBounds } from '@excalidraw/element';\n\nexport function stats(xs: number[]) {\n  return getCommonBounds(xs);\n}\n",
        ),
        (
            "packages/math/src/bounds.ts",
            "export function getCommonBounds(xs: number[]) {\n  return xs;\n}\n",
        ),
    ]);
    assert_eq!(
        ws.callees("packages/app/src/stats.ts", "stats", 0),
        [
            "stats (packages/app/src/stats.ts:3) -> getCommonBounds (packages/element/src/bounds.ts:1) Likely x1"
        ]
    );
}

#[test]
fn an_aliased_namespace_is_a_likely_import() {
    let mut ws = Ws::new(&[
        (
            "src/compiler/utils/builders.js",
            "export function call(callee) {\n  return callee;\n}\n",
        ),
        (
            "src/compiler/visitors/AttachTag.js",
            "import * as b from '#compiler/builders';\n\nexport function AttachTag(node, x) {\n  x.call(node);\n  return b.call(node);\n}\n",
        ),
        (
            "src/runtime/call.js",
            "export function call() {\n  return 0;\n}\n",
        ),
    ]);
    assert_eq!(
        ws.callers("src/compiler/utils/builders.js", "call", 0),
        [
            "AttachTag (src/compiler/visitors/AttachTag.js:3) -> call (src/compiler/utils/builders.js:1) Likely x1"
        ]
    );
}

// ---- (b) Links that must not be made --------------------------------------

#[test]
fn an_unknown_receiver_never_reaches_a_top_level_function() {
    let mut ws = Ws::new(&[
        (
            "src/context.js",
            "export function push(v) {\n  return v;\n}\n",
        ),
        (
            "src/batch.js",
            "export function clear() {\n  return 0;\n}\n",
        ),
        (
            "src/derived.js",
            "export function update(x, derived_cache) {\n  x.push(1);\n  derived_cache.clear();\n}\n",
        ),
    ]);
    assert!(ws.callees("src/derived.js", "update", 0).is_empty());
    assert!(ws.callers("src/context.js", "push", 0).is_empty());
    assert!(ws.callers("src/batch.js", "clear", 0).is_empty());
}

#[test]
fn a_plain_call_never_reaches_a_class_method() {
    let mut ws = Ws::new(&[
        (
            "packages/element/src/Scene.ts",
            "export class Scene {\n  getNonDeletedElements() {\n    return [];\n  }\n}\n",
        ),
        (
            "packages/app/src/render.ts",
            "export function render(els: number[]) {\n  return getNonDeletedElements(els);\n}\n",
        ),
    ]);
    assert!(
        ws.callees("packages/app/src/render.ts", "render", 0)
            .is_empty()
    );
    assert!(
        ws.callers("packages/element/src/Scene.ts", "getNonDeletedElements", 0)
            .is_empty()
    );
}

#[test]
fn overload_signatures_are_not_call_sites() {
    let mut ws = Ws::new(&[(
        "packages/core/services/reflector.service.ts",
        "export class Reflector {\n  public getAllAndOverride<T>(key: string, targets: string[]): T;\n  public getAllAndOverride<T>(key: number, targets: string[]): T;\n  public getAllAndOverride<T>(key: any, targets: string[]): T | undefined {\n    return this.get(key, targets);\n  }\n  get(key: any, t: any) {\n    return key;\n  }\n}\n\nfunction parse(a: string): string;\nfunction parse(a: number): string;\nfunction parse(a: any): string {\n  return String(a);\n}\n\nexport function main() {\n  return parse(1);\n}\n",
    )]);
    let path = "packages/core/services/reflector.service.ts";
    assert!(
        ws.callers(path, "getAllAndOverride", 2).is_empty(),
        "{:?}",
        ws.callers(path, "getAllAndOverride", 2)
    );
    assert_eq!(
        ws.callees(path, "main", 0),
        [format!("main ({path}:18) -> parse ({path}:14) Certain x1")]
    );
}

#[test]
fn a_shorthand_method_is_a_definition_not_a_call() {
    let mut ws = Ws::new(&[
        (
            "lib/rules/eqeqeq.js",
            "module.exports = {\n  create(context) {\n    function report(node) {\n      context.report({\n        node,\n        fix(fixer) {\n          return fixer.replaceText(node, '===');\n        },\n      });\n      context.report({\n        fix(fixer) {\n          return null;\n        },\n      });\n    }\n    return { BinaryExpression: report };\n  },\n};\n",
        ),
        (
            "lib/linter/fix.js",
            "function fix(problem) {\n  return problem;\n}\n\nmodule.exports = { fix };\n",
        ),
    ]);
    assert!(
        ws.callees("lib/rules/eqeqeq.js", "report", 0).is_empty(),
        "{:?}",
        ws.callees("lib/rules/eqeqeq.js", "report", 0)
    );
}

#[test]
fn block_scoped_classes_stay_in_their_block() {
    let mut ws = Ws::new(&[(
        "packages/core/test/module.spec.ts",
        "describe('modules', () => {\n  it('a', () => {\n    class TestController {}\n    @Module({ controllers: [TestController] })\n    class TestModule {}\n  });\n  it('b', () => {\n    class TestController {}\n    @Module({ controllers: [TestController] })\n    class TestModule {}\n  });\n});\n",
    )]);
    let path = "packages/core/test/module.spec.ts";
    assert_eq!(
        ws.callers(path, "TestController", 2),
        [format!(
            "TestModule ({path}:9) -> TestController ({path}:8) Certain x1"
        )]
    );
}

#[test]
fn a_comment_ending_with_a_dot_is_not_a_receiver() {
    let ts = indexed_language("a.ts").unwrap();
    let text = "function a() {\n  // Measure the element.\n  run();\n  cart.total();\n}\n";
    let doc = Document::new(ts, text);
    let run = nav::identifier_at(&doc, text.find("run").unwrap()).unwrap();
    assert_eq!(run.qualifier, None);
    let total = nav::identifier_at(&doc, text.find("total").unwrap()).unwrap();
    assert_eq!(total.qualifier.as_deref(), Some("cart"));
}

#[test]
fn references_of_a_top_level_function_skip_member_calls_of_its_name() {
    let ws = Ws::new(&[
        (
            "src/runtime.js",
            "export function get(signal) {\n  return signal.v;\n}\n",
        ),
        (
            "src/use.js",
            "import { get } from './runtime.js';\n\nexport function read(map, s) {\n  return map.get(s) + get(s);\n}\n",
        ),
    ]);
    let key = FileKey::new(0, "src/runtime.js");
    let text = ws.texts[&key].clone();
    let doc = Document::new(indexed_language("src/runtime.js").unwrap(), text.clone());
    let mut index = ws.index;
    let snapshot = index.snapshot();
    let listing = index.listing();
    let texts = ws.texts.clone();
    let read = |k: &FileKey| texts.get(k).cloned();
    let out = nav::references_at(
        &doc,
        &key,
        text.find("get").unwrap(),
        &listing,
        &read,
        Some(IndexFiles {
            snapshot: &snapshot,
            overlay: &[],
        }),
        nav::RefLimits::default(),
    );
    let places: Vec<String> = out
        .references
        .iter()
        .map(|r| format!("{}:{}:{}", r.file.path, r.start.line + 1, r.start.character))
        .collect();
    // The definition, the import and the plain call; not `map.get`.
    assert_eq!(
        places,
        ["src/runtime.js:1:16", "src/use.js:1:9", "src/use.js:4:22"]
    );
}

// ---- (c) Definitions, JSX callees, `#private` --------------------------------

#[test]
fn a_jsx_element_is_a_callee_once() {
    let mut ws = Ws::new(&[
        (
            "src/components/Island.tsx",
            "export const Island = React.forwardRef((props: any, ref: any) => {\n  return <div ref={ref}>{props.children}</div>;\n});\n",
        ),
        (
            "src/components/Stats.tsx",
            "export const Stats = memo(() => {\n  return <span />;\n});\n",
        ),
        (
            "src/components/LayerUI.tsx",
            "import { Island } from './Island';\nimport { Stats } from './Stats';\n\nexport const LayerUI = () => {\n  return (\n    <Island>\n      <Stats />\n    </Island>\n  );\n};\n",
        ),
    ]);
    assert_eq!(
        ws.callees("src/components/LayerUI.tsx", "LayerUI", 0),
        [
            "LayerUI (src/components/LayerUI.tsx:4) -> Island (src/components/Island.tsx:1) Certain x1",
            "LayerUI (src/components/LayerUI.tsx:4) -> Stats (src/components/Stats.tsx:1) Certain x1",
        ]
    );
    assert_eq!(
        ws.callers("src/components/Island.tsx", "Island", 0),
        [
            "LayerUI (src/components/LayerUI.tsx:4) -> Island (src/components/Island.tsx:1) Certain x1"
        ]
    );
}

#[test]
fn functions_held_by_names_fields_and_properties_are_definitions() {
    let mut ws = Ws::new(&[
        (
            "src/actions/actionElementLock.ts",
            "import { register } from './register';\n\nexport const actionToggleElementLock = register({\n  name: 'toggleElementLock',\n  perform: (elements: number[]) => {\n    return lock(elements);\n  },\n});\n\nconst lock = (els: number[]) => els;\n",
        ),
        (
            "src/actions/register.ts",
            "export const register = (a: any) => a;\n",
        ),
        (
            "src/App.tsx",
            "export class App {\n  onClick = () => {\n    const done = () => this.save();\n    return done();\n  };\n  save() {\n    return 1;\n  }\n}\n",
        ),
    ]);
    // An object literal's arrow property, calling a same-file arrow.
    assert_eq!(
        ws.callees("src/actions/actionElementLock.ts", "perform", 0),
        [
            "perform (src/actions/actionElementLock.ts:5) -> lock (src/actions/actionElementLock.ts:10) Certain x1"
        ]
    );
    // An arrow class field calling a local arrow and a method.
    assert_eq!(
        ws.callees("src/App.tsx", "onClick", 0),
        [
            "onClick (src/App.tsx:2) -> done (src/App.tsx:3) Certain x1",
            "onClick (src/App.tsx:2) -> save (src/App.tsx:6) Certain x1",
        ]
    );
}

#[test]
fn private_methods_have_their_callers() {
    let mut ws = Ws::new(&[(
        "src/reactivity/batch.js",
        "export class Batch {\n  #skips = 0;\n  process() {\n    this.#process_step();\n  }\n  #process_step() {\n    return this.#skips;\n  }\n}\n",
    )]);
    let path = "src/reactivity/batch.js";
    assert_eq!(
        ws.callers(path, "#process_step", 1),
        [format!(
            "process ({path}:3) -> #process_step ({path}:6) Certain x1"
        )]
    );
    assert_eq!(
        ws.callers(path, "#skips", 0),
        [format!(
            "#process_step ({path}:6) -> #skips ({path}:2) Certain x1"
        )]
    );
}

// ---- (d) The file as the caller ----------------------------------------------

#[test]
fn top_level_and_anonymous_callback_code_has_its_file_as_caller() {
    let mut ws = Ws::new(&[
        (
            "src/hash.ts",
            "export function hash(s: string): number {\n  return s.length;\n}\n",
        ),
        (
            "src/hash.spec.ts",
            "import { hash } from './hash';\n\ndescribe('hash', () => {\n  it('counts', () => {\n    expect(hash('ab')).toBe(2);\n  });\n});\n",
        ),
        (
            "src/main.ts",
            "import { hash } from './hash';\n\nconsole.log(hash('x'));\n",
        ),
    ]);
    // The import lines are not callers; the calls are, once each.
    assert_eq!(
        ws.callers("src/hash.ts", "hash", 0),
        [
            "hash.spec.ts (src/hash.spec.ts:1) -> hash (src/hash.ts:1) Certain x1",
            "main.ts (src/main.ts:1) -> hash (src/hash.ts:1) Certain x1",
        ]
    );
}
