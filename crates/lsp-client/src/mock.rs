// SPDX-License-Identifier: Apache-2.0

//! A scripted language server over stdio, for tests (`coqo-mock-lsp`,
//! `coqod-fake-lsp-server`).
//!
//! It keeps the documents it is sent (applying incremental changes in the
//! encoding it chose) and answers every request Coqo makes from their text,
//! around the word at the request's position:
//!
//! - definition: the word's first occurrence in any open document (a link);
//!   declaration: the same, as a plain location, and none asked at that
//!   occurrence itself; type definition: a `jdt://`
//!   class; implementation: a `jar:` class plus the word's second
//!   occurrence; references and highlights: every occurrence;
//! - symbols: lines `class Name` and `fn name` (functions nest in the class
//!   above them); workspace symbols: those matching the query;
//! - hierarchies: supertype `Base`, subtype `Child`, incoming call from
//!   `caller`, outgoing call to `callee`;
//! - hover `**word**`, a fixed signature, three completions (one resolved
//!   lazily), rename of every occurrence, code actions (one resolved
//!   lazily, one running a command that sends `workspace/applyEdit`, a
//!   quick fix for `TODO` diagnostics, and when asked for
//!   `source.organizeImports`, sorting the `import` lines), inlay hints after `let`, semantic
//!   tokens, formatting (trailing whitespace, and indentation by brace depth
//!   in the options' `tabSize` and `insertSpaces`), pushed and pulled
//!   diagnostics (`TODO`), virtual documents;
//! - on `initialized`: progress (begin, report, end), a message, a watcher
//!   registration for `**/*.conf`, and a `workspace/configuration` request.
//!
//! Scripted behaviour: hovering the word `slow` takes five seconds unless
//! cancelled; the definition of `BROKEN` is an error and `NOWHERE` has none; a change inserting `CRASH_NOW` makes it exit with code 3;
//! a change inserting `READY_NOW` sends the `--on-ready-now` notifications.
//! Test-only requests: `mock/documentText {uri}` → `{text, version}`,
//! `mock/state` → `{config, init_options, cancelled, log, args}` (every
//! method received, and its command-line arguments), `mock/notify {method,
//! params}` → it sends that notification, `mock/stderr {line}` → it writes
//! `line` to stderr.
//!
//! Flags: `--name <id>`, `--encoding utf-8|utf-16` (it picks it if the
//! client offers it), `--sync incremental|full`, `--on-initialized
//! <{method, params}>` (repeatable: notifications it sends once
//! initialized), `--on-ready-now <{method, params}>` (repeatable: sent when
//! a change inserts `READY_NOW`, a server's ready signal on cue),
//! `--define <word>=<uri>` (repeatable: the word's definition is line 0 of
//! that URI, a class file as JDT LS answers, #83), `--refer <word>=<uri>`
//! (repeatable: the word's references include line 0 of that URI, a class
//! file that uses it, #1074), `--folder-changes` (it
//! takes `workspace/didChangeWorkspaceFolders`), `--whole-member` (a
//! definition is a plain location of the whole member, from the `/**`
//! above it to the line after, as JDT LS answers when it has just
//! downloaded a jar's sources, #966), `--attaching` (a word's first
//! definition is a `jdt://` class with no place in it, the empty range at
//! its start, and from then on the name's range in that class: as JDT LS
//! answers when it attaches the jar's sources during the request, #1044),
//! `--calls <json>` (its incoming and outgoing calls come from this call
//! graph: `[{"from": [path, line, col, name], "to": [...]}]`, paths
//! relative to the workspace folder, places a function's name, #1264),
//! `--calls-hang` (incoming and outgoing calls are never answered),
//! `--no-call-hierarchy` (it offers no call hierarchy).

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::text::{Encoding, Text};

/// The word at the request's position, or answer `null` when there is none.
macro_rules! word {
    ($self:ident, $params:ident) => {
        match $self.word_at(&$params) {
            Some(w) => w,
            None => return Some(Value::Null),
        }
    };
}

/// A place in `--calls`: a path relative to the workspace folder, the
/// 0-based line and column of a definition's name (ASCII), and the name.
type ScriptedPlace = (String, u32, u32, String);

/// One call of `--calls`: `from` calls `to`.
#[derive(serde::Deserialize)]
struct ScriptedCall {
    from: ScriptedPlace,
    to: ScriptedPlace,
}

#[derive(Default)]
struct Doc {
    text: Text,
    version: i64,
}

struct Mock {
    name: String,
    enc: Mutex<Encoding>,
    want_utf8: bool,
    full_sync: bool,
    /// It advertises `workspace.workspaceFolders.changeNotifications`.
    folder_changes: bool,
    docs: Mutex<BTreeMap<String, Doc>>,
    /// The workspace folder (`rootUri`): files there that are not open
    /// count for references and rename, as for a real server's index.
    root: Mutex<Option<std::path::PathBuf>>,
    out: Mutex<std::io::Stdout>,
    log: Mutex<Vec<Value>>,
    config: Mutex<Value>,
    init_options: Mutex<Value>,
    cancelled: Mutex<Vec<Value>>,
    running: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Notifications (`{method, params}`) it sends once initialized, after
    /// its own (`--on-initialized`).
    on_initialized: Vec<Value>,
    /// Notifications it sends when a change inserts `READY_NOW`
    /// (`--on-ready-now`).
    on_ready_now: Vec<Value>,
    /// Definitions given by `--define <word>=<uri>`: the word's definition
    /// is line 0 of that URI (a class file, as JDT LS answers).
    defines: HashMap<String, String>,
    /// References given by `--refer <word>=<uri>`: the word's references
    /// include line 0 of that URI (a class file that uses it, as JDT LS
    /// answers).
    refers: Vec<(String, String)>,
    whole_member: bool,
    /// `--attaching`: the words whose definition was asked for (`None`
    /// without the flag).
    attaching: Option<Mutex<std::collections::HashSet<String>>>,
    /// `--calls <json>`: the call graph its call hierarchy answers from.
    calls: Option<Vec<ScriptedCall>>,
    /// `--calls-hang`: incoming and outgoing calls are never answered.
    calls_hang: bool,
    /// `--no-call-hierarchy`: it has no call hierarchy.
    no_call_hierarchy: bool,
    waiting: Mutex<HashMap<String, mpsc::Sender<Value>>>,
    next: AtomicU64,
}

fn read_frame(r: &mut impl BufRead) -> Option<Value> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            if len.is_some() {
                break;
            }
            continue;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; len?];
    r.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whole-word occurrences of `word` in `text`: (line, start col, end col),
/// UTF-8 columns.
fn occurrences(text: &Text, word: &str) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::new();
    if word.is_empty() {
        return out;
    }
    for l in 0..text.lines() as u32 {
        let line = text.line(l);
        let mut from = 0;
        while let Some(i) = line[from..].find(word) {
            let a = from + i;
            let b = a + word.len();
            let before = line[..a].chars().next_back().is_none_or(|c| !is_word(c));
            let after = line[b..].chars().next().is_none_or(|c| !is_word(c));
            if before && after {
                out.push((l, a as u32, b as u32));
            }
            from = b;
        }
    }
    out
}

impl Mock {
    fn send(&self, msg: &Value) {
        let body = serde_json::to_vec(msg).unwrap_or_default();
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        let _ = write!(out, "Content-Length: {}\r\n\r\n", body.len());
        let _ = out.write_all(&body);
        let _ = out.flush();
    }

    fn reply(&self, id: &Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Send a request to the client; the answer arrives on the returned
    /// channel.
    fn request(&self, method: &str, params: Value) -> mpsc::Receiver<Value> {
        let id = format!("m{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), tx);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        rx
    }

    fn enc(&self) -> Encoding {
        *self.enc.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn docs(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Doc>> {
        self.docs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn range(&self, text: &Text, line: u32, a: u32, b: u32) -> Value {
        let enc = self.enc();
        json!({
            "start": text.to_lsp(coqo_protocol::methods::lsp::Pos::new(line, a), enc),
            "end": text.to_lsp(coqo_protocol::methods::lsp::Pos::new(line, b), enc),
        })
    }

    /// The edit that sorts and dedups the `import` lines from the first to
    /// the last, if the file has any.
    fn organize_imports(&self, uri: &str) -> Option<Value> {
        let docs = self.docs();
        let text = &docs.get(uri)?.text;
        let lines: Vec<String> = (0..text.lines() as u32)
            .map(|l| text.line(l).into_owned())
            .collect();
        let imports: Vec<usize> = (0..lines.len())
            .filter(|&l| lines[l].starts_with("import "))
            .collect();
        let (&first, &last) = (imports.first()?, imports.last()?);
        let mut sorted: Vec<&str> = lines[first..=last]
            .iter()
            .map(String::as_str)
            .filter(|l| l.starts_with("import "))
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        let new_text = sorted.join("\n");
        let end = lines[last].len() as u32;
        Some(json!({"range": {
            "start": text.to_lsp(coqo_protocol::methods::lsp::Pos::new(first as u32, 0), self.enc()),
            "end": text.to_lsp(coqo_protocol::methods::lsp::Pos::new(last as u32, end), self.enc()),
        }, "newText": new_text}))
    }

    /// The word at a request's position, with its line and columns.
    /// An open document's text, or, as a real server reads a library's
    /// file it was never sent, a `file:` URI's text on disk.
    fn text_of(&self, uri: &str) -> Option<Text> {
        if let Some(d) = self.docs().get(uri) {
            return Some(d.text.clone());
        }
        let path = crate::convert::uri_path(uri)?;
        Some(Text::new(&std::fs::read_to_string(path).ok()?))
    }

    fn word_at(&self, params: &Value) -> Option<(String, String, u32, u32, u32)> {
        let uri = params.pointer("/textDocument/uri")?.as_str()?.to_owned();
        let p: lsp_types::Position =
            serde_json::from_value(params.get("position")?.clone()).ok()?;
        let text = self.text_of(&uri)?;
        let pos = text.from_lsp(p, self.enc());
        let line = text.line(pos.line);
        let col = pos.col as usize;
        let start = line[..col]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_word(*c))
            .last()
            .map_or(col, |(i, _)| i);
        let end = line[col..]
            .char_indices()
            .find(|(_, c)| !is_word(*c))
            .map_or(line.len(), |(i, _)| col + i);
        (start < end).then(|| {
            (
                uri,
                line[start..end].to_owned(),
                pos.line,
                start as u32,
                end as u32,
            )
        })
    }

    /// The files under the root that are not open, read from disk.
    fn disk_docs(&self) -> Vec<(String, Text)> {
        let Some(root) = self.root.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return Vec::new();
        };
        let open: Vec<String> = self.docs().keys().cloned().collect();
        let mut out = Vec::new();
        let mut dirs = vec![root];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let path = e.path();
                if e.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                if path.is_dir() {
                    dirs.push(path);
                } else if let Ok(uri) = url::Url::from_file_path(&path)
                    && !open.contains(&uri.to_string())
                    && let Ok(text) = std::fs::read_to_string(&path)
                {
                    out.push((uri.to_string(), Text::new(&text)));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Every occurrence of `word` in open documents, by URI.
    fn all(&self, word: &str) -> Vec<(String, Value)> {
        let docs = self.docs();
        let mut out = Vec::new();
        for (uri, d) in docs.iter() {
            for (l, a, b) in occurrences(&d.text, word) {
                out.push((uri.clone(), self.range(&d.text, l, a, b)));
            }
        }
        out
    }

    fn publish(&self, uri: &str) {
        let (diags, version) = {
            let docs = self.docs();
            let Some(d) = docs.get(uri) else { return };
            (self.todo_diagnostics(&d.text), d.version)
        };
        self.notify(
            "textDocument/publishDiagnostics",
            json!({"uri": uri, "version": version, "diagnostics": diags}),
        );
    }

    fn todo_diagnostics(&self, text: &Text) -> Vec<Value> {
        occurrences(text, "TODO")
            .into_iter()
            .map(|(l, a, b)| {
                json!({
                    "range": self.range(text, l, a, b),
                    "severity": 2,
                    "code": "todo",
                    "source": "mock",
                    "message": "found TODO",
                    "tags": [1],
                })
            })
            .collect()
    }

    fn item(&self, uri: &str, name: &str, kind: u32, line: u32, a: u32, b: u32) -> Value {
        let docs = self.docs();
        let r = match docs.get(uri) {
            Some(d) => self.range(&d.text, line, a, b),
            None => {
                json!({"start": {"line": line, "character": a}, "end": {"line": line, "character": b}})
            }
        };
        json!({"name": name, "kind": kind, "detail": format!("{} of {}", name, self.name),
               "uri": uri, "range": r, "selectionRange": r, "data": {"name": name}})
    }

    /// A `--calls` place as a call hierarchy item (a function).
    fn scripted_item(&self, (path, line, col, name): &ScriptedPlace) -> Value {
        let root = self
            .root
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        let uri = url::Url::from_file_path(root.join(path))
            .map(|u| u.to_string())
            .unwrap_or_default();
        let end = col + name.len() as u32;
        let r = json!({"start": {"line": line, "character": col}, "end": {"line": line, "character": end}});
        json!({"name": name, "kind": 12, "uri": uri, "range": r, "selectionRange": r,
               "data": {"name": name}})
    }

    /// The `--calls` answer for `item`: its callers or its callees.
    fn scripted_calls(&self, item: &Value, incoming: bool) -> Value {
        let same = |place: &ScriptedPlace| {
            let it = self.scripted_item(place);
            it["uri"] == item["uri"] && it["name"] == item["name"]
        };
        let calls = self.calls.as_deref().unwrap_or_default();
        let out: Vec<Value> = calls
            .iter()
            .filter(|c| same(if incoming { &c.to } else { &c.from }))
            .map(|c| {
                let other = self.scripted_item(if incoming { &c.from } else { &c.to });
                let key = if incoming { "from" } else { "to" };
                json!({key: other, "fromRanges": [other["range"]]})
            })
            .collect();
        json!(out)
    }

    fn symbols(&self, text: &Text) -> Vec<(String, u32, u32, u32, u32)> {
        // (name, kind, line, start, end)
        let mut out = Vec::new();
        for l in 0..text.lines() as u32 {
            let line = text.line(l);
            for (kw, kind) in [("class ", 5), ("fn ", 12)] {
                if let Some(i) = line.find(kw) {
                    let a = i + kw.len();
                    let b = line[a..]
                        .find(|c: char| !is_word(c))
                        .map_or(line.len(), |j| a + j);
                    if a < b {
                        out.push((line[a..b].to_owned(), kind, l, a as u32, b as u32));
                    }
                }
            }
        }
        out
    }

    fn tokens(&self, text: &Text, lines: std::ops::Range<u32>) -> Vec<u32> {
        let enc = self.enc();
        let mut data = Vec::new();
        let (mut last_line, mut last_start) = (0u32, 0u32);
        for l in lines {
            if l as usize >= text.lines() {
                break;
            }
            let line = text.line(l);
            let mut prev_kw = false;
            let mut i = 0;
            let chars: Vec<(usize, char)> = line.char_indices().collect();
            while i < chars.len() {
                if !is_word(chars[i].1) {
                    i += 1;
                    continue;
                }
                let a = chars[i].0;
                while i < chars.len() && is_word(chars[i].1) {
                    i += 1;
                }
                let b = chars.get(i).map_or(line.len(), |c| c.0);
                let word = &line[a..b];
                let kw = matches!(word, "fn" | "class" | "let");
                let ty = if kw {
                    0
                } else if prev_kw {
                    2
                } else {
                    1
                };
                let mods = u32::from(prev_kw);
                prev_kw = kw;
                let start = crate::text::col_to_units(&line, a as u32, enc);
                let len = crate::text::col_to_units(&line, b as u32, enc) - start;
                let dl = l - last_line;
                let ds = if dl == 0 { start - last_start } else { start };
                data.extend([dl, ds, len, ty, mods]);
                last_line = l;
                last_start = start;
            }
        }
        data
    }

    #[allow(clippy::too_many_lines)]
    fn handle(self: &Arc<Self>, id: Value, method: &str, params: Value) -> Option<Value> {
        let enc = self.enc();
        Some(match method {
            "initialize" => {
                *self.init_options.lock().unwrap_or_else(|e| e.into_inner()) = params
                    .get("initializationOptions")
                    .cloned()
                    .unwrap_or(Value::Null);
                *self.root.lock().unwrap_or_else(|e| e.into_inner()) = params
                    .get("rootUri")
                    .and_then(Value::as_str)
                    .and_then(|u| url::Url::parse(u).ok())
                    .and_then(|u| u.to_file_path().ok());
                let offered: Vec<String> = params
                    .pointer("/capabilities/general/positionEncodings")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let chosen = if self.want_utf8 && offered.iter().any(|e| e == "utf-8") {
                    Encoding::Utf8
                } else {
                    Encoding::Utf16
                };
                *self.enc.lock().unwrap_or_else(|e| e.into_inner()) = chosen;
                let all = json!(true);
                let folders =
                    json!({"supported": true, "changeNotifications": self.folder_changes});
                json!({
                    "serverInfo": {"name": self.name},
                    "capabilities": {
                        "workspace": {"workspaceFolders": folders},
                        "positionEncoding": if chosen == Encoding::Utf8 { "utf-8" } else { "utf-16" },
                        "textDocumentSync": {"openClose": true, "change": if self.full_sync { 1 } else { 2 }, "save": {"includeText": false}},
                        "completionProvider": {"resolveProvider": true, "triggerCharacters": ["."]},
                        "hoverProvider": all, "signatureHelpProvider": {"triggerCharacters": ["("]},
                        "definitionProvider": all, "declarationProvider": all,
                        "typeDefinitionProvider": all, "implementationProvider": all,
                        "referencesProvider": all, "documentHighlightProvider": all,
                        "documentSymbolProvider": all, "workspaceSymbolProvider": all,
                        "typeHierarchyProvider": all, "callHierarchyProvider": !self.no_call_hierarchy,
                        "renameProvider": {"prepareProvider": true},
                        "codeActionProvider": {"resolveProvider": true},
                        "executeCommandProvider": {"commands": ["mock.apply"]},
                        "inlayHintProvider": all,
                        "semanticTokensProvider": {
                            "legend": {"tokenTypes": ["keyword", "variable", "function"], "tokenModifiers": ["declaration"]},
                            "range": true, "full": true,
                        },
                        "documentFormattingProvider": all, "documentRangeFormattingProvider": all,
                        "diagnosticProvider": {"interFileDependencies": false, "workspaceDiagnostics": false},
                    },
                })
            }
            "shutdown" => Value::Null,
            "mock/documentText" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                let docs = self.docs();
                match docs.get(uri) {
                    Some(d) => json!({"text": d.text.to_string_lossless(), "version": d.version}),
                    None => Value::Null,
                }
            }
            "mock/state" => json!({
                "config": *self.config.lock().unwrap_or_else(|e| e.into_inner()),
                "init_options": *self.init_options.lock().unwrap_or_else(|e| e.into_inner()),
                "cancelled": *self.cancelled.lock().unwrap_or_else(|e| e.into_inner()),
                "log": *self.log.lock().unwrap_or_else(|e| e.into_inner()),
                "pid": std::process::id(),
                "args": std::env::args().skip(1).collect::<Vec<_>>(),
            }),
            "mock/notify" => {
                let method = params.get("method").and_then(Value::as_str).unwrap_or("");
                self.notify(method, params.get("params").cloned().unwrap_or_default());
                Value::Null
            }
            "mock/stderr" => {
                let line = params.get("line").and_then(Value::as_str).unwrap_or("");
                eprintln!("{line}");
                Value::Null
            }
            "textDocument/definition" => {
                let (uri, word, l, a, b) = word!(self, params);
                if word == "BROKEN" {
                    self.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "internal error: BROKEN"}}));
                    return None;
                }
                if word == "NOWHERE" {
                    return Some(Value::Null);
                }
                let origin = self.range(&self.text_of(&uri)?, l, a, b);
                if let Some(target) = self.defines.get(&word) {
                    let r = json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}});
                    return Some(json!([{
                        "originSelectionRange": origin,
                        "targetUri": target, "targetRange": r, "targetSelectionRange": r,
                    }]));
                }
                if let Some(asked) = &self.attaching {
                    let first = asked
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(word.clone());
                    let (a, b) = if first { (0, 0) } else { (6, 6 + word.len()) };
                    let line = if first { 0 } else { 2 };
                    return Some(json!([{
                        "uri": format!("jdt://contents/mock.jar/com.acme/{word}.class?=mock"),
                        "range": {
                            "start": {"line": line, "character": a},
                            "end": {"line": line, "character": b},
                        },
                    }]));
                }
                match self.all(&word).into_iter().next() {
                    Some((target, r)) if self.whole_member => {
                        let line = r["start"]["line"].as_u64().unwrap_or(0);
                        let text = self
                            .text_of(&target)
                            .map(|t| t.to_string_lossless())
                            .unwrap_or_default();
                        let lines: Vec<&str> = text.lines().collect();
                        let mut start = line;
                        while start > 0
                            && lines.get(start as usize - 1).is_some_and(|l| {
                                let l = l.trim_start();
                                l.starts_with("/**") || l.starts_with('*')
                            })
                        {
                            start -= 1;
                        }
                        json!([{"uri": target, "range": {
                            "start": {"line": start, "character": 0},
                            "end": {"line": line + 1, "character": 0},
                        }}])
                    }
                    Some((target, r)) => json!([{
                        "originSelectionRange": origin,
                        "targetUri": target, "targetRange": r, "targetSelectionRange": r,
                    }]),
                    None => Value::Null,
                }
            }
            "textDocument/declaration" => {
                let (at, word, l, a, b) = word!(self, params);
                let here = self.range(&self.text_of(&at)?, l, a, b);
                match self.all(&word).into_iter().next() {
                    // Asked at the declaration itself: none, as JDT LS
                    // answers (#1074).
                    Some((uri, r)) if uri == at && r == here => Value::Null,
                    Some((uri, r)) => json!({"uri": uri, "range": r}),
                    None => Value::Null,
                }
            }
            "textDocument/typeDefinition" => {
                let (_, word, ..) = word!(self, params);
                json!([{"uri": format!("jdt://contents/mock.jar/com.acme/{word}.class?=mock"),
                        "range": {"start": {"line": 2, "character": 6}, "end": {"line": 2, "character": 6 + word.len()}}}])
            }
            "textDocument/implementation" => {
                let (_, word, ..) = word!(self, params);
                let mut out = vec![json!({
                    "uri": format!("jar:file:///deps/lib.jar!/com/acme/{word}Impl.class"),
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                })];
                if let Some((uri, r)) = self.all(&word).into_iter().nth(1) {
                    out.push(json!({"uri": uri, "range": r}));
                }
                json!(out)
            }
            "textDocument/references" => {
                let (_, word, ..) = word!(self, params);
                let decl = params
                    .pointer("/context/includeDeclaration")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let mut all = self.all(&word);
                for (uri, text) in self.disk_docs() {
                    for (l, a, b) in occurrences(&text, &word) {
                        all.push((uri.clone(), self.range(&text, l, a, b)));
                    }
                }
                let skip = usize::from(!decl);
                let zero = json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}});
                let refers = self
                    .refers
                    .iter()
                    .filter(|(w, _)| *w == word)
                    .map(|(_, uri)| (uri.clone(), zero.clone()));
                json!(
                    all.into_iter()
                        .skip(skip)
                        .chain(refers)
                        .map(|(uri, r)| json!({"uri": uri, "range": r}))
                        .collect::<Vec<_>>()
                )
            }
            "textDocument/documentHighlight" => {
                let (uri, word, ..) = word!(self, params);
                let docs = self.docs();
                let text = &docs[&uri].text;
                json!(occurrences(text, &word).into_iter().enumerate().map(|(i, (l, a, b))| {
                    json!({"range": self.range(text, l, a, b), "kind": if i == 0 { 3 } else { 2 }})
                }).collect::<Vec<_>>())
            }
            "textDocument/documentSymbol" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let docs = self.docs();
                let Some(d) = docs.get(uri) else {
                    return Some(json!([]));
                };
                let mut out: Vec<Value> = Vec::new();
                for (name, kind, l, a, b) in self.symbols(&d.text) {
                    let r = self.range(&d.text, l, a, b);
                    let sym = json!({"name": name, "kind": kind, "range": r, "selectionRange": r, "children": []});
                    match (kind, out.last_mut()) {
                        (12, Some(class)) if class["kind"] == 5 => {
                            if let Some(c) = class["children"].as_array_mut() {
                                c.push(sym);
                            }
                        }
                        _ => out.push(sym),
                    }
                }
                json!(out)
            }
            "workspace/symbol" => {
                let q = params
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                let docs = self.docs();
                let mut out = Vec::new();
                for (uri, d) in docs.iter() {
                    for (name, kind, l, a, b) in self.symbols(&d.text) {
                        if name.to_lowercase().contains(&q) {
                            out.push(json!({"name": name, "kind": kind, "containerName": self.name,
                                            "location": {"uri": uri, "range": self.range(&d.text, l, a, b)}}));
                        }
                    }
                }
                json!(out)
            }
            "textDocument/prepareTypeHierarchy" => {
                let (uri, word, l, a, b) = word!(self, params);
                json!([self.item(&uri, &word, 5, l, a, b)])
            }
            "typeHierarchy/supertypes" => {
                let uri = params
                    .pointer("/item/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                json!([self.item(uri, "Base", 11, 0, 0, 4)])
            }
            "typeHierarchy/subtypes" => {
                let uri = params
                    .pointer("/item/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                json!([self.item(uri, "Child", 5, 0, 0, 5)])
            }
            "textDocument/prepareCallHierarchy" => {
                let (uri, word, l, a, b) = word!(self, params);
                json!([self.item(&uri, &word, 12, l, a, b)])
            }
            "callHierarchy/incomingCalls" | "callHierarchy/outgoingCalls" if self.calls_hang => {
                return None;
            }
            "callHierarchy/incomingCalls" | "callHierarchy/outgoingCalls"
                if self.calls.is_some() =>
            {
                let item = params.get("item").cloned().unwrap_or_default();
                self.scripted_calls(&item, method == "callHierarchy/incomingCalls")
            }
            "callHierarchy/incomingCalls" => {
                let uri = params
                    .pointer("/item/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let from = self.item(uri, "caller", 12, 0, 0, 2);
                json!([{"from": from, "fromRanges": [from["range"]]}])
            }
            "callHierarchy/outgoingCalls" => {
                let uri = params
                    .pointer("/item/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let to = self.item(uri, "callee", 12, 0, 0, 2);
                json!([{"to": to, "fromRanges": [to["range"]]}])
            }
            "textDocument/hover" => {
                let (uri, word, l, a, b) = word!(self, params);
                if word == "slow" {
                    let flag = Arc::new(AtomicBool::new(false));
                    self.running
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id.to_string(), Arc::clone(&flag));
                    let me = Arc::clone(self);
                    std::thread::spawn(move || {
                        let until = Instant::now() + Duration::from_secs(5);
                        while Instant::now() < until && !flag.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if flag.load(Ordering::Acquire) {
                            me.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32800, "message": "cancelled"}}));
                        } else {
                            me.reply(
                                &id,
                                json!({"contents": {"kind": "markdown", "value": "slow"}}),
                            );
                        }
                    });
                    return None;
                }
                let docs = self.docs();
                json!({"contents": {"kind": "markdown", "value": format!("**{word}** ({})", self.name)},
                       "range": self.range(&docs[&uri].text, l, a, b)})
            }
            "textDocument/signatureHelp" => {
                let label = "fn add(a: i32, b: i32)";
                let units = |s: &str| {
                    crate::text::col_to_units(label, label.find(s).unwrap_or(0) as u32, enc)
                };
                json!({"signatures": [{"label": label, "documentation": "Adds.",
                        "parameters": [
                            {"label": [units("a:"), units(", b")]},
                            {"label": "b: i32", "documentation": {"kind": "markdown", "value": "*b*"}},
                        ]}],
                       "activeSignature": 0, "activeParameter": 1})
            }
            "textDocument/completion" => {
                let word = self.word_at(&params);
                let edit = word.map(|(uri, _, l, a, b)| {
                    let docs = self.docs();
                    json!({"range": self.range(&docs[&uri].text, l, a, b), "newText": "beta(${1:x})"})
                });
                json!({"isIncomplete": false, "items": [
                    {"label": "alpha", "kind": 3, "data": {"id": 1}},
                    {"label": "beta", "kind": 6, "textEdit": edit, "insertTextFormat": 2, "sortText": "b"},
                    {"label": "gamma", "kind": 14, "deprecated": true},
                ]})
            }
            "completionItem/resolve" => {
                let mut item = params;
                item["documentation"] = json!({"kind": "markdown", "value": format!("{} docs", item["label"].as_str().unwrap_or(""))});
                item["detail"] = json!("resolved");
                item
            }
            "textDocument/prepareRename" => {
                let (uri, word, l, a, b) = word!(self, params);
                let docs = self.docs();
                json!({"range": self.range(&docs[&uri].text, l, a, b), "placeholder": word})
            }
            "textDocument/rename" => {
                let (_, word, ..) = word!(self, params);
                let new = params.get("newName").and_then(Value::as_str).unwrap_or("");
                let disk = self.disk_docs();
                let docs = self.docs();
                let open = docs.iter().map(|(uri, d)| (uri, &d.text, Some(d.version)));
                let closed = disk.iter().map(|(uri, t)| (uri, t, None));
                let changes: Vec<Value> = open.chain(closed).filter_map(|(uri, text, version)| {
                    let edits: Vec<Value> = occurrences(text, &word).into_iter()
                        .map(|(l, a, b)| json!({"range": self.range(text, l, a, b), "newText": new}))
                        .collect();
                    (!edits.is_empty()).then(|| json!({"textDocument": {"uri": uri, "version": version}, "edits": edits}))
                }).collect();
                json!({"documentChanges": changes})
            }
            "textDocument/codeAction" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let mut out = vec![
                    json!({"title": "Uppercase word", "kind": "refactor.rewrite", "data": {"uri": uri, "range": params["range"]}}),
                    json!({"title": "Run mock command", "command": {"title": "Run", "command": "mock.apply", "arguments": [uri]}}),
                ];
                let diags = params
                    .pointer("/context/diagnostics")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if let Some(d) = diags.first() {
                    out.push(json!({"title": "Fix TODO", "kind": "quickfix", "isPreferred": true, "diagnostics": [d],
                        "edit": {"changes": {uri.clone(): [{"range": d["range"], "newText": "DONE"}]}}}));
                }
                // Asked for: sort and dedup the `import` lines, when the
                // file has some.
                let only: Vec<&str> = params
                    .pointer("/context/only")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if only.iter().any(|k| "source.organizeImports".starts_with(k))
                    && let Some(edit) = self.organize_imports(&uri)
                {
                    out.push(
                        json!({"title": "Organize imports", "kind": "source.organizeImports",
                        "edit": {"changes": {uri.clone(): [edit]}}}),
                    );
                }
                json!(out)
            }
            "codeAction/resolve" => {
                let mut action = params;
                let uri = action
                    .pointer("/data/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let start: lsp_types::Position = serde_json::from_value(
                    action
                        .pointer("/data/range/start")
                        .cloned()
                        .unwrap_or_default(),
                )
                .unwrap_or_default();
                let docs = self.docs();
                if let Some(d) = docs.get(&uri) {
                    let pos = d.text.from_lsp(start, enc);
                    let line = d.text.line(pos.line);
                    let a = pos.col as usize;
                    let b = line[a..]
                        .find(|c: char| !is_word(c))
                        .map_or(line.len(), |j| a + j);
                    let upper = line[a..b].to_uppercase();
                    action["edit"] = json!({"documentChanges": [{"textDocument": {"uri": uri, "version": d.version},
                        "edits": [{"range": self.range(&d.text, pos.line, a as u32, b as u32), "newText": upper}]}]});
                }
                action
            }
            "workspace/executeCommand" => {
                let uri = params
                    .pointer("/arguments/0")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let me = Arc::clone(self);
                std::thread::spawn(move || {
                    let rx = me.request("workspace/applyEdit", json!({"label": "mock", "edit": {"changes": {uri: [
                        {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "// applied\n"}
                    ]}}}));
                    let answer = rx
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap_or(Value::Null);
                    me.reply(&id, json!({"applied": answer}));
                });
                return None;
            }
            "textDocument/inlayHint" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let r: lsp_types::Range =
                    serde_json::from_value(params["range"].clone()).unwrap_or_default();
                let docs = self.docs();
                let Some(d) = docs.get(uri) else {
                    return Some(json!([]));
                };
                let mut out = Vec::new();
                for l in r.start.line..=r.end.line.min(d.text.lines() as u32) {
                    let line = d.text.line(l);
                    if let Some(i) = line.find("let ") {
                        let a = i + 4;
                        let b = line[a..]
                            .find(|c: char| !is_word(c))
                            .map_or(line.len(), |j| a + j);
                        out.push(json!({"position": d.text.to_lsp(coqo_protocol::methods::lsp::Pos::new(l, b as u32), enc),
                                        "label": [{"value": ": "}, {"value": "i32"}], "kind": 1, "paddingLeft": false, "tooltip": "inferred"}));
                    }
                }
                json!(out)
            }
            "textDocument/semanticTokens/full" | "textDocument/semanticTokens/range" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let docs = self.docs();
                let Some(d) = docs.get(uri) else {
                    return Some(json!({"data": []}));
                };
                let lines = match params.get("range") {
                    Some(r) => {
                        let r: lsp_types::Range =
                            serde_json::from_value(r.clone()).unwrap_or_default();
                        r.start.line..r.end.line + 1
                    }
                    None => 0..d.text.lines() as u32,
                };
                json!({"data": self.tokens(&d.text, lines)})
            }
            "textDocument/formatting" | "textDocument/rangeFormatting" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let docs = self.docs();
                let Some(d) = docs.get(uri) else {
                    return Some(json!([]));
                };
                let lines = match params.get("range") {
                    Some(r) => {
                        let r: lsp_types::Range =
                            serde_json::from_value(r.clone()).unwrap_or_default();
                        r.start.line..r.end.line + 1
                    }
                    None => 0..d.text.lines() as u32,
                };
                let tab = params
                    .pointer("/options/tabSize")
                    .and_then(Value::as_u64)
                    .unwrap_or(4)
                    .max(1) as usize;
                let spaces = params
                    .pointer("/options/insertSpaces")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                // Brace depth before each line, for re-indenting.
                let mut depth = Vec::new();
                let mut level = 0usize;
                for l in 0..d.text.lines() as u32 {
                    let line = d.text.line(l);
                    let closes = line.trim_start().starts_with('}');
                    depth.push(level.saturating_sub(usize::from(closes)));
                    let opened = line.matches('{').count();
                    level = (level + opened).saturating_sub(line.matches('}').count());
                }
                let mut out = Vec::new();
                for l in lines {
                    let line = d.text.line(l);
                    let trimmed = line.trim_end();
                    // Re-indent by brace depth, to the options' unit.
                    let body = trimmed.trim_start_matches([' ', '\t']);
                    if !body.is_empty() {
                        let lead = &trimmed[..trimmed.len() - body.len()];
                        let n = depth.get(l as usize).copied().unwrap_or(0);
                        let want = if spaces {
                            " ".repeat(n * tab)
                        } else {
                            "\t".repeat(n)
                        };
                        if want != lead {
                            out.push(json!({"range": self.range(&d.text, l, 0, lead.len() as u32), "newText": want}));
                        }
                    }
                    if trimmed.len() < line.len() {
                        out.push(json!({"range": self.range(&d.text, l, trimmed.len() as u32, line.len() as u32), "newText": ""}));
                    }
                }
                json!(out)
            }
            "textDocument/diagnostic" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let docs = self.docs();
                let items = docs
                    .get(uri)
                    .map(|d| self.todo_diagnostics(&d.text))
                    .unwrap_or_default();
                json!({"kind": "full", "items": items})
            }
            "java/classFileContents" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                json!(format!(
                    "// decompiled by {}\npackage com.acme;\n\nclass Décompilé {{}}\n// {uri}\n",
                    self.name
                ))
            }
            "workspace/textDocumentContent" => {
                json!({"text": format!("// generic content from {}\n", self.name)})
            }
            _ => {
                self.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("no {method}")}}));
                return None;
            }
        })
    }

    fn on_notification(self: &Arc<Self>, method: &str, params: &Value) {
        match method {
            "initialized" => {
                let me = Arc::clone(self);
                std::thread::spawn(move || {
                    let _ = me
                        .request("window/workDoneProgress/create", json!({"token": "index"}))
                        .recv_timeout(Duration::from_secs(5));
                    me.notify("$/progress", json!({"token": "index", "value": {"kind": "begin", "title": "Indexing", "percentage": 0}}));
                    me.notify("$/progress", json!({"token": "index", "value": {"kind": "report", "message": "half", "percentage": 50}}));
                    me.notify(
                        "$/progress",
                        json!({"token": "index", "value": {"kind": "end"}}),
                    );
                    me.notify(
                        "window/showMessage",
                        json!({"type": 3, "message": format!("{} ready", me.name)}),
                    );
                    let _ = me
                        .request(
                            "client/registerCapability",
                            json!({"registrations": [{
                                "id": "watch-conf", "method": "workspace/didChangeWatchedFiles",
                                "registerOptions": {"watchers": [{"globPattern": "**/*.conf"}]},
                            }]}),
                        )
                        .recv_timeout(Duration::from_secs(5));
                    if let Ok(config) = me
                        .request(
                            "workspace/configuration",
                            json!({"items": [{"section": "mock"}, {"section": "mock.nested"}]}),
                        )
                        .recv_timeout(Duration::from_secs(5))
                    {
                        *me.config.lock().unwrap_or_else(|e| e.into_inner()) = config;
                    }
                    for n in &me.on_initialized {
                        let method = n.get("method").and_then(Value::as_str).unwrap_or("");
                        me.notify(method, n.get("params").cloned().unwrap_or(Value::Null));
                    }
                });
            }
            "exit" => std::process::exit(0),
            "$/cancelRequest" => {
                let id = params.get("id").cloned().unwrap_or_default();
                self.cancelled
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(id.clone());
                if let Some(flag) = self
                    .running
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&id.to_string())
                {
                    flag.store(true, Ordering::Release);
                }
            }
            "textDocument/didOpen" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let text = params
                    .pointer("/textDocument/text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let version = params
                    .pointer("/textDocument/version")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                self.docs().insert(
                    uri.clone(),
                    Doc {
                        text: Text::new(text),
                        version,
                    },
                );
                self.publish(&uri);
            }
            "textDocument/didChange" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let version = params
                    .pointer("/textDocument/version")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let changes: Vec<lsp_types::TextDocumentContentChangeEvent> = params
                    .get("contentChanges")
                    .and_then(|c| serde_json::from_value(c.clone()).ok())
                    .unwrap_or_default();
                if changes.iter().any(|c| c.text.contains("CRASH_NOW")) {
                    std::process::exit(3);
                }
                if changes.iter().any(|c| c.text.contains("READY_NOW")) {
                    for n in &self.on_ready_now {
                        let method = n.get("method").and_then(Value::as_str).unwrap_or("");
                        self.notify(method, n.get("params").cloned().unwrap_or(Value::Null));
                    }
                }
                {
                    let enc = self.enc();
                    let mut docs = self.docs();
                    let d = docs.entry(uri.clone()).or_default();
                    d.text.apply_lsp(&changes, enc);
                    d.version = version;
                }
                self.publish(&uri);
            }
            "textDocument/didClose" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                self.docs().remove(uri);
            }
            _ => {}
        }
    }
}

/// Run the mock on stdin and stdout until `exit` or the end of input.
pub fn run(args: &[String]) {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let mock = Arc::new(Mock {
        name: flag("--name").unwrap_or_else(|| "mock".into()),
        enc: Mutex::new(Encoding::Utf16),
        want_utf8: flag("--encoding").as_deref() == Some("utf-8"),
        full_sync: flag("--sync").as_deref() == Some("full"),
        folder_changes: args.iter().any(|a| a == "--folder-changes"),
        docs: Mutex::default(),
        root: Mutex::default(),
        out: Mutex::new(std::io::stdout()),
        log: Mutex::default(),
        config: Mutex::new(Value::Null),
        init_options: Mutex::new(Value::Null),
        cancelled: Mutex::default(),
        running: Mutex::default(),
        on_initialized: args
            .windows(2)
            .filter(|w| w[0] == "--on-initialized")
            .filter_map(|w| serde_json::from_str(&w[1]).ok())
            .collect(),
        on_ready_now: args
            .windows(2)
            .filter(|w| w[0] == "--on-ready-now")
            .filter_map(|w| serde_json::from_str(&w[1]).ok())
            .collect(),
        defines: args
            .windows(2)
            .filter(|w| w[0] == "--define")
            .filter_map(|w| w[1].split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        refers: args
            .windows(2)
            .filter(|w| w[0] == "--refer")
            .filter_map(|w| w[1].split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        whole_member: args.iter().any(|a| a == "--whole-member"),
        attaching: args.iter().any(|a| a == "--attaching").then(Mutex::default),
        calls: flag("--calls").and_then(|j| serde_json::from_str(&j).ok()),
        calls_hang: args.iter().any(|a| a == "--calls-hang"),
        no_call_hierarchy: args.iter().any(|a| a == "--no-call-hierarchy"),
        waiting: Mutex::default(),
        next: AtomicU64::new(1),
    });
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    while let Some(msg) = read_frame(&mut reader) {
        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        match (method, msg.get("id").cloned()) {
            (Some(method), Some(id)) => {
                if !method.starts_with("mock/") {
                    mock.log
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(json!({"method": method, "id": id}));
                }
                if let Some(result) = mock.handle(id.clone(), &method, params) {
                    mock.reply(&id, result);
                }
            }
            (Some(method), None) => {
                mock.log
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(json!({"method": method, "params": params}));
                mock.on_notification(&method, &params);
            }
            (None, Some(id)) => {
                let key = id
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| id.to_string());
                if let Some(tx) = mock
                    .waiting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key)
                {
                    let _ = tx.send(msg.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            (None, None) => {}
        }
    }
}
