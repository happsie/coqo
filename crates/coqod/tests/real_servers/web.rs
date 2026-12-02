// SPDX-License-Identifier: Apache-2.0

//! The real-server checklist of #625: TypeScript, JavaScript and React on
//! vtsls, with ESLint beside it and the project's Prettier, through a real
//! `coqod` and the routes the UI calls. Opt-in like the rest of
//! `real_servers` (`#[ignore]`, `COQO_REAL_SERVERS=1`).
//!
//! - `checklist_vtsls` turns TypeScript on from the bolt (installing vtsls
//!   and its companions when they are missing), then checks startup,
//!   outline, workspace symbols, definition (in the project, on a JSX tag,
//!   into `node_modules` typings), hover, references, implementation,
//!   completion, signature help, diagnostics of vtsls and ESLint on unsaved
//!   text, a file outside every `tsconfig`, format, and a crash with
//!   unsaved text. It prints a `CHECK` line per item and fails naming the
//!   ones that failed.
//! - `checklist_vtsls_without_node`: without Node.js, the row says what to
//!   install, both before vtsls is installed and after.
//!
//! Environment, beside `COQO_SMOKE_DATA_DIR` and `COQO_SMOKE_BUDGET`:
//!
//! - `COQO_CHECKLIST_PROJECT`: a TypeScript project with its packages
//!   installed, checked in place (only unsaved edits, and one scratch file,
//!   `coqo-625-loose.ts`, at its root). Default: a copy of
//!   `fixtures/web-storefront`, installed with `npm ci`.
//! - `COQO_CHECKLIST_FILE`: the `.tsx` (or `.ts`) file in it to check
//!   (default: the fixture's `src/App.tsx`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use coqo_client::{CONFIG_DIR_ENV, DATA_DIR_ENV, DaemonPaths, RUNTIME_DIR_ENV, connect};
use coqo_protocol::methods::buffer as bufm;
use coqo_protocol::methods::intellisense::{self as ism, LanguageInfo, LanguageState};
use coqo_protocol::methods::lsp::{self as lspm, AtParams, NavResult, Pos, ReferencesParams};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, WorkspaceId};
use coqo_protocol::{Client, ClientConfig};
use futures_util::StreamExt as _;

use super::{COQOD, Daemon, copy_tree, enabled, repo, row};

fn budget() -> Duration {
    Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    )
}

fn data_dir() -> PathBuf {
    std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"))
}

/// The checklist's lines: item, passed, what was seen.
#[derive(Default)]
struct Checks(Vec<(String, bool, String)>);

impl Checks {
    fn add(&mut self, item: &str, pass: bool, detail: impl Into<String>) {
        let detail = detail.into();
        eprintln!(
            "CHECK {item}: {} — {detail}",
            if pass { "pass" } else { "FAIL" }
        );
        self.0.push((item.to_owned(), pass, detail));
    }

    /// Print them all again, for the PR, and fail naming the failed ones.
    fn finish(self, title: &str) {
        println!("{title}");
        for (item, pass, detail) in &self.0 {
            println!(
                "CHECK {item}: {} — {detail}",
                if *pass { "pass" } else { "FAIL" }
            );
        }
        let failed: Vec<&str> = self
            .0
            .iter()
            .filter(|l| !l.1)
            .map(|l| l.0.as_str())
            .collect();
        assert!(failed.is_empty(), "failed: {failed:?}");
    }
}

/// Start `coqod` with `settings` and `path` as its `PATH`, and connect.
///
/// Its data folder is a new one in `tmp`, so no workspace state or unsaved
/// buffer of an earlier run comes back (a project checked in place keeps
/// its path). `servers`, when given (the kept data folder,
/// `COQO_SMOKE_DATA_DIR`), lends it its installed servers and keeps the
/// servers' logs: its `language-servers` and `lsp-logs` are linked in, and
/// the daemon's log is `<servers>/<log>.log`.
async fn daemon_on(
    tmp: &Path,
    servers: Option<&Path>,
    settings: &str,
    path: Option<&str>,
    log: &str,
) -> (Daemon, Client) {
    let (run, config, data) = (tmp.join("run"), tmp.join("config"), tmp.join("data"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.toml"), settings).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let logs = servers.unwrap_or(&data);
    if let Some(kept) = servers {
        for dir in ["language-servers", "lsp-logs"] {
            std::fs::create_dir_all(kept.join(dir)).unwrap();
            std::os::unix::fs::symlink(kept.join(dir), data.join(dir)).unwrap();
        }
    }
    let log = std::fs::File::create(logs.join(format!("{log}.log"))).unwrap();
    let mut cmd = Command::new(COQOD);
    cmd.args(["--foreground", "--always-on"])
        .env(RUNTIME_DIR_ENV, &run)
        .env(DATA_DIR_ENV, &data)
        .env(CONFIG_DIR_ENV, &config)
        .env("COQO_LOG", "info")
        // The test's own PATH, not the login shell's (issue #505).
        .env(coqo_kernel::shell_env::SHELL_ENV_VAR, "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    if let Some(p) = path {
        cmd.env("PATH", p);
    }
    let daemon = Daemon(cmd.spawn().unwrap());
    let paths = DaemonPaths::at(&run);
    let started = Instant::now();
    let client = loop {
        match connect(&paths, ClientConfig::new("coqod-checklist", "test")).await {
            Ok((c, _)) => break c,
            Err(e) => {
                assert!(started.elapsed() < Duration::from_secs(20), "coqod: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    (daemon, client)
}

/// Follow the row of `.ext` until it settles (`Ready`, `Failed`, or
/// `Missing` saying why) or `budget` passes, printing every state it passes
/// through. The last row, how long it took, and the states it went through.
async fn settle(
    client: &Client,
    ws: &WorkspaceId,
    ext: &str,
    budget: Duration,
) -> (LanguageInfo, Duration, Vec<LanguageState>) {
    let t0 = Instant::now();
    let mut last = None;
    let mut seen = Vec::new();
    loop {
        let lang = row(client, ws, ext).await;
        if seen.last() != Some(&lang.state) {
            seen.push(lang.state);
        }
        let word = (
            lang.state,
            lang.message.clone(),
            lang.progress.as_ref().map(|p| p.title.clone()),
        );
        if last.as_ref() != Some(&word) {
            eprintln!(
                "[{:6.1}s] {} {:?} {:?} progress {:?}",
                t0.elapsed().as_secs_f64(),
                lang.server,
                word.0,
                word.1,
                word.2
            );
            last = Some(word);
        }
        let settled = match lang.state {
            LanguageState::Ready | LanguageState::Failed => true,
            LanguageState::Missing => lang.install.is_none() || lang.message.is_some(),
            _ => false,
        };
        if settled || t0.elapsed() >= budget {
            return (lang, t0.elapsed(), seen);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Ask until `ok` holds or `budget` passes: the last answer. tsserver
/// answers some requests only once it has loaded the file's project.
async fn ask_until<T, E, F>(
    budget: Duration,
    mut ask: impl FnMut() -> F,
    ok: impl Fn(&Result<T, E>) -> bool,
) -> Result<T, E>
where
    F: std::future::Future<Output = Result<T, E>>,
{
    let t0 = Instant::now();
    loop {
        let r = ask().await;
        if ok(&r) || t0.elapsed() >= budget {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// A place in the checked file, found with tree-sitter.
#[derive(Clone, Debug)]
struct Spot {
    /// What it is, for the printout (`tag Cart`, `import useState`).
    what: String,
    at: Pos,
}

/// The sites of one TypeScript or TSX file the checklist asks about.
#[derive(Default)]
struct TsSites {
    /// Uses (outside the import) of names imported from a relative module.
    project_uses: Vec<Spot>,
    /// Uses of names imported from a package.
    library_uses: Vec<Spot>,
    /// Component tags: `<Cart` (at `Cart`).
    tags: Vec<Spot>,
    /// Calls on a receiver, at the member's name (`a.b(…)`, at `b`).
    member_calls: Vec<Spot>,
    /// The inside of a call's argument list.
    arguments: Vec<Spot>,
    /// Byte offset just after the first function body's `{`, and the
    /// indentation of its first statement.
    body: Option<(usize, String)>,
}

fn ts_sites(path: &str, text: &str) -> TsSites {
    let lang = coqo_syntax::Language::for_path(path).unwrap();
    let doc = coqo_syntax::Document::new(lang, text.to_owned());
    let pos = |p: coqo_syntax::tree_sitter::Point| Pos::new(p.row as u32, p.column as u32);
    let mut out = TsSites::default();
    let mut nodes = Vec::new();
    let mut stack = vec![doc.tree().root_node()];
    while let Some(n) = stack.pop() {
        nodes.push(n);
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    nodes.sort_by_key(|n| n.start_byte());
    // Imported names, by whether their module is the project's.
    let mut imported: Vec<(String, bool)> = Vec::new();
    for n in &nodes {
        if n.kind() != "import_statement" {
            continue;
        }
        let Some(source) = n.child_by_field_name("source") else {
            continue;
        };
        let module = text[source.byte_range()].trim_matches(['"', '\'']);
        let relative = module.starts_with('.');
        let mut inner = vec![*n];
        while let Some(m) = inner.pop() {
            let mut c = m.walk();
            inner.extend(m.children(&mut c));
            let name = match m.kind() {
                "import_specifier" => m
                    .child_by_field_name("alias")
                    .or_else(|| m.child_by_field_name("name")),
                "import_clause" => {
                    let mut c = m.walk();
                    m.named_children(&mut c).find(|x| x.kind() == "identifier")
                }
                _ => None,
            };
            if let Some(name) = name {
                imported.push((text[name.byte_range()].to_owned(), relative));
            }
        }
    }
    let in_import = |n: &coqo_syntax::tree_sitter::Node<'_>| {
        let mut up = n.parent();
        while let Some(u) = up {
            if u.kind() == "import_statement" {
                return true;
            }
            up = u.parent();
        }
        false
    };
    for n in &nodes {
        let name = &text[n.byte_range()];
        match n.kind() {
            "identifier" | "type_identifier" if !in_import(n) => {
                if let Some((_, relative)) = imported.iter().find(|(i, _)| i == name) {
                    let list = if *relative {
                        &mut out.project_uses
                    } else {
                        &mut out.library_uses
                    };
                    list.push(Spot {
                        what: format!("use of {name}"),
                        at: pos(n.start_position()),
                    });
                }
            }
            "jsx_opening_element" | "jsx_self_closing_element" => {
                if let Some(tag) = n.child_by_field_name("name")
                    && text[tag.byte_range()].starts_with(char::is_uppercase)
                {
                    out.tags.push(Spot {
                        what: format!("tag <{}>", &text[tag.byte_range()]),
                        at: pos(tag.start_position()),
                    });
                }
            }
            "call_expression" => {
                let Some(f) = n.child_by_field_name("function") else {
                    continue;
                };
                if f.kind() == "member_expression"
                    && let Some(p) = f.child_by_field_name("property")
                {
                    out.member_calls.push(Spot {
                        what: format!("call {}", &text[f.byte_range()]),
                        at: pos(p.start_position()),
                    });
                }
                if let Some(args) = n.child_by_field_name("arguments")
                    && args.kind() == "arguments"
                    && args.named_child_count() > 0
                {
                    let mut p = args.start_position();
                    p.column += 1;
                    out.arguments.push(Spot {
                        what: format!("arguments of {}", &text[f.byte_range()]),
                        at: pos(p),
                    });
                }
            }
            "statement_block" if out.body.is_none() => {
                let fun = n.parent().is_some_and(|p| {
                    matches!(
                        p.kind(),
                        "function_declaration" | "arrow_function" | "function_expression"
                    )
                });
                let mut c = n.walk();
                let Some(first) = n.named_children(&mut c).next() else {
                    continue;
                };
                let line_start = text[..first.start_byte()].rfind('\n').map_or(0, |i| i + 1);
                let indent = text[line_start..first.start_byte()].to_owned();
                if fun && indent.trim().is_empty() && line_start > n.start_byte() {
                    out.body = Some((n.start_byte() + 1, indent));
                }
            }
            _ => {}
        }
    }
    out
}

fn describe(l: &lspm::Location) -> String {
    match &l.target {
        lspm::Target::Workspace { path, .. } => format!("{path}:{}", l.range.start.line + 1),
        lspm::Target::External { path } => format!("{path} (outside)"),
        lspm::Target::Virtual { name, .. } => format!("{name} (virtual)"),
    }
}

/// The first places of a navigation answer, or its error.
fn listed<E: std::fmt::Debug>(r: &Result<NavResult, E>) -> String {
    match r {
        Ok(r) if r.problems.is_empty() => format!(
            "{} {:?}",
            r.locations.len(),
            r.locations.iter().take(4).map(describe).collect::<Vec<_>>()
        ),
        Ok(r) => format!(
            "{} {:?}, problems {:?}",
            r.locations.len(),
            r.locations.iter().take(4).map(describe).collect::<Vec<_>>(),
            r.problems
                .iter()
                .map(|p| p.message.as_str())
                .collect::<Vec<_>>()
        ),
        Err(e) => format!("error {e:?}"),
    }
}

/// Where a location is: a project file, a typings file in `node_modules`,
/// or something else.
fn place(l: &lspm::Location) -> &'static str {
    let path = match &l.target {
        lspm::Target::Workspace { path, .. } | lspm::Target::External { path } => path,
        lspm::Target::Virtual { .. } => return "virtual",
    };
    if path.contains("node_modules/") {
        if path.ends_with(".d.ts") || path.ends_with(".d.mts") || path.ends_with(".d.cts") {
            "typings"
        } else {
            "package source"
        }
    } else if matches!(l.target, lspm::Target::Workspace { .. }) {
        "project"
    } else {
        "outside"
    }
}

/// The storefront fixture, copied, with its packages installed, and an
/// interface with an implementation for `implementation`.
fn storefront(into: &Path) -> PathBuf {
    let root = into.join("web-storefront");
    copy_tree(&repo().join("fixtures/web-storefront"), &root);
    std::fs::write(
        root.join("src/lib/pricer.ts"),
        "export interface Pricer {\n  price(sku: string): number;\n}\n\n\
         export class FlatPricer implements Pricer {\n  price(): number {\n    return 1;\n  }\n}\n",
    )
    .unwrap();
    let out = Command::new("npm")
        .args([
            "ci",
            "--ignore-scripts",
            "--prefer-offline",
            "--no-audit",
            "--no-fund",
        ])
        .current_dir(&root)
        .output()
        .expect("npm runs");
    assert!(
        out.status.success(),
        "npm ci: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    root
}

/// The project's Prettier for `file`, the way Coqo finds it: at or above
/// it, inside the workspace.
fn project_prettier(project: &Path, file: &str) -> Option<PathBuf> {
    project
        .join(file)
        .ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(project))
        .map(|d| d.join("node_modules/.bin/prettier"))
        .find(|p| p.is_file())
}

/// The real-server checklist of #625 for vtsls. See the module docs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_vtsls() {
    if !enabled() {
        return;
    }
    let budget = budget();
    let ask = Duration::from_secs(60);
    let tmp = tempfile::tempdir().unwrap();
    // The installed packages go under Cargo's target dir, not the system's
    // temp folder (often memory); the daemon's socket stays short.
    let copies = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (project, fixture) = match std::env::var_os("COQO_CHECKLIST_PROJECT") {
        Some(p) => (std::fs::canonicalize(p).unwrap(), false),
        None => (
            std::fs::canonicalize(storefront(copies.path())).unwrap(),
            true,
        ),
    };
    let file = std::env::var("COQO_CHECKLIST_FILE").unwrap_or_else(|_| "src/App.tsx".into());
    let ext = file.rsplit('.').next().unwrap().to_owned();
    // A file outside every tsconfig: tsserver's inferred project.
    let loose = "coqo-625-loose.ts";
    std::fs::write(
        project.join(loose),
        "export function looseTotal(xs: number[]): number {\n  return xs.reduce((a, b) => a + b, 0);\n}\n\n\
         export const looseSum = looseTotal([1, 2]);\n",
    )
    .unwrap();
    let data = data_dir();
    let (daemon, client) = daemon_on(
        tmp.path(),
        Some(&data),
        "[intellisense]\ntypescript.server = \"automatic\"\n",
        None,
        "checklist-vtsls",
    )
    .await;
    let mut checks = Checks::default();
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let root = ws.roots[0].id;
    let wid = ws.id.clone();
    let server_info = async |id: &str| {
        client
            .request::<lspm::Servers>(lspm::ServersParams {
                workspace: wid.clone(),
            })
            .await
            .unwrap()
            .servers
            .into_iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("{id} is registered"))
    };

    // 1. The bolt installs vtsls and its companions (or finds them), and
    //    startup ends.
    let before = row(&client, &wid, &ext).await;
    client
        .request::<ism::Set>(ism::SetParams {
            workspace: wid.clone(),
            language: before.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    let (ready, took, states) = settle(&client, &wid, &ext, budget).await;
    let vtsls = server_info("vtsls").await;
    checks.add(
        "install",
        ready.server == "vtsls" && ready.state != LanguageState::Missing,
        format!(
            "{} runs; before: {:?}, install {:?}; command {:?} {:?}",
            ready.server,
            before.state,
            before.install.as_ref().map(|i| &i.version),
            vtsls.command.source,
            vtsls.command.path
        ),
    );
    checks.add(
        "startup ends",
        ready.state == LanguageState::Ready && ready.message.is_none(),
        format!(
            "{:?} after {:.1}s through {states:?}, message {:?}",
            ready.state,
            took.as_secs_f64(),
            ready.message
        ),
    );
    assert_eq!(
        ready.state,
        LanguageState::Ready,
        "vtsls never got ready: {ready:?}"
    );

    // The file, open as the UI opens it.
    let opened = client
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            replica: None,
        })
        .await
        .unwrap();
    let mut watching = client
        .subscribe::<bufm::Changes>(
            bufm::ChangesParams {
                buffer: opened.buffer,
            },
            None,
        )
        .await
        .unwrap();
    assert!(!opened.dirty, "{file} opened with unsaved text");
    let text = opened.text.clone();
    let sites = ts_sites(&file, &text);
    let at_in = |path: &str, p: Pos, rev: Option<u64>| AtParams {
        workspace: wid.clone(),
        root,
        path: path.to_owned(),
        at: p,
        rev,
    };
    let at = |p: Pos, rev: Option<u64>| at_in(&file, p, rev);
    let doc = |rev: Option<u64>| lspm::DocParams {
        workspace: wid.clone(),
        root,
        path: file.clone(),
        rev,
    };

    // ESLint runs beside vtsls, from the project's eslint.
    let eslint = server_info("eslint").await;
    let eslint_instance = ask_until(
        ask,
        || async { Ok::<_, ()>(server_info("eslint").await) },
        |r| {
            r.as_ref().is_ok_and(|s| {
                s.instances
                    .iter()
                    .any(|i| i.state == lspm::ServerState::Ready)
            })
        },
    )
    .await
    .unwrap();
    checks.add(
        "eslint runs beside vtsls",
        eslint_instance
            .instances
            .iter()
            .any(|i| i.state == lspm::ServerState::Ready),
        format!(
            "command {:?} {:?}; instances {:?}",
            eslint.command.source,
            eslint.command.path,
            eslint_instance
                .instances
                .iter()
                .map(|i| (i.root.clone(), i.state, i.message.clone(), i.notice.clone()))
                .collect::<Vec<_>>()
        ),
    );

    // 2. Outline and workspace symbols.
    let outline = ask_until(
        ask,
        || client.request::<lspm::DocumentSymbols>(doc(None)),
        |r| r.as_ref().is_ok_and(|r| !r.symbols.is_empty()),
    )
    .await;
    let top = outline.as_ref().ok().and_then(|o| {
        o.symbols
            .iter()
            .find(|s| {
                matches!(s.kind, lspm::SymbolKind::Function | lspm::SymbolKind::Class)
                    && s.name.len() > 2
            })
            .or_else(|| o.symbols.first())
    });
    checks.add(
        "outline",
        top.is_some(),
        format!(
            "{:?} from {:?}",
            outline.as_ref().map(|o| o
                .symbols
                .iter()
                .take(6)
                .map(|s| (s.name.clone(), s.kind, s.children.len()))
                .collect::<Vec<_>>()),
            outline.as_ref().map(|o| o.server.clone())
        ),
    );
    if let Some(name) = top.map(|s| s.name.clone()) {
        let found = ask_until(
            ask,
            || {
                client.request::<lspm::WorkspaceSymbols>(lspm::WorkspaceSymbolsParams {
                    workspace: wid.clone(),
                    query: name.clone(),
                    limit: Some(50),
                })
            },
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.symbols.iter().any(|s| s.name == name))
            },
        )
        .await;
        let hit = found
            .as_ref()
            .ok()
            .and_then(|r| r.symbols.iter().find(|s| s.name == name));
        checks.add(
            "workspace symbols",
            hit.is_some_and(
                |s| matches!(&s.target, lspm::Target::Workspace { path, .. } if *path == file),
            ),
            format!(
                "{name}: {:?}",
                found.as_ref().map(|r| r
                    .symbols
                    .iter()
                    .take(3)
                    .map(|s| (s.name.clone(), s.server.clone(), s.target.clone()))
                    .collect::<Vec<_>>())
            ),
        );
        // The palette's symbol search (`symbols/search`), which lays the
        // Ready server's symbols over the index's: one row for the name in
        // this file, not one from each.
        use coqo_protocol::methods::symbols as sm;
        let search = || {
            client.request::<sm::Search>(sm::SearchParams {
                workspace: wid.clone(),
                query: name.clone(),
                kinds: None,
                path: None,
                limit: Some(50),
            })
        };
        let rows = |r: &sm::SearchResult| {
            r.symbols
                .iter()
                .filter(|s| s.path == file && s.name.trim_end_matches("()") == name)
                .map(|s| format!("{} {:?} line {}", s.name, s.source, s.start_line + 1))
                .collect::<Vec<_>>()
        };
        let palette = ask_until(ask, search, |r| {
            r.as_ref().is_ok_and(|r| {
                !r.indexing && r.symbols.iter().any(|s| s.source == sm::SymbolSource::Lsp)
            })
        })
        .await;
        let shown = palette.as_ref().map(rows);
        checks.add(
            "palette symbols",
            shown.as_ref().is_ok_and(|r| r.len() == 1),
            format!("{name} in {file}: {shown:?}"),
        );
    }

    // 3. Definition: into the project, on a component tag, into
    //    node_modules typings.
    let first_where = async |spots: &[Spot], want: &str| {
        for spot in spots.iter().take(40) {
            let r = ask_until(
                Duration::from_secs(10),
                || client.request::<lspm::Definition>(at(spot.at, None)),
                |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
            )
            .await;
            if let Ok(r) = &r
                && let Some(l) = r.locations.iter().find(|l| place(l) == want)
            {
                return Ok((spot.clone(), l.clone()));
            }
            if spots.len() == 1 {
                return Err(format!("{}: {}", spot.what, listed(&r)));
            }
        }
        Err(format!("none of {} sites", spots.len().min(40)))
    };
    let shown = |r: &Result<(Spot, lspm::Location), String>| match r {
        Ok((spot, l)) => format!(
            "{} at {}:{} → {}",
            spot.what,
            spot.at.line + 1,
            spot.at.col + 1,
            describe(l)
        ),
        Err(e) => e.clone(),
    };
    let in_project = first_where(&sites.project_uses, "project").await;
    checks.add(
        "definition in the project",
        in_project.is_ok(),
        shown(&in_project),
    );
    let on_tag = first_where(&sites.tags, "project").await;
    checks.add(
        "definition on a component tag",
        on_tag.is_ok(),
        shown(&on_tag),
    );
    let into_typings = first_where(&sites.library_uses, "typings").await;
    let typings_file = into_typings
        .as_ref()
        .ok()
        .and_then(|(_, l)| match &l.target {
            lspm::Target::Workspace { path, .. } => Some(project.join(path)),
            lspm::Target::External { path } => Some(PathBuf::from(path)),
            lspm::Target::Virtual { .. } => None,
        });
    checks.add(
        "definition into node_modules typings",
        typings_file.as_ref().is_some_and(|p| p.is_file()),
        format!("{} (a file: {:?})", shown(&into_typings), typings_file),
    );

    // 4. Hover, references and implementation.
    if let Ok((spot, _)) = &in_project {
        let hover = ask_until(
            ask,
            || client.request::<lspm::HoverInfo>(at(spot.at, None)),
            |r| r.as_ref().is_ok_and(|r| !r.hovers.is_empty()),
        )
        .await;
        let first = hover.as_ref().ok().and_then(|h| h.hovers.first()).map(|h| {
            h.contents
                .value
                .chars()
                .take(200)
                .collect::<String>()
                .replace('\n', "⏎")
        });
        checks.add(
            "hover",
            first.as_ref().is_some_and(|h| h.contains("```")),
            format!("{}: {first:?}", spot.what),
        );
        let refs = client
            .request::<lspm::References>(ReferencesParams {
                workspace: wid.clone(),
                root,
                path: file.clone(),
                at: spot.at,
                rev: None,
                include_declaration: true,
            })
            .await;
        // The declaration, in its own file, and this use at least.
        let files: std::collections::BTreeSet<String> = refs
            .as_ref()
            .map(|r| {
                r.locations
                    .iter()
                    .filter_map(|l| match &l.target {
                        lspm::Target::Workspace { path, .. } => Some(path.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        checks.add(
            "references",
            files.len() >= 2 && files.contains(&file),
            format!("{}: {} in {files:?}", spot.what, listed(&refs)),
        );
    }
    // Implementation: of an interface with an implementation elsewhere (the
    // fixture's `Pricer`).
    let mut implementation = None;
    if fixture {
        let pricer = "src/lib/pricer.ts";
        let r = client
            .request::<lspm::Implementation>(at_in(pricer, Pos::new(0, 17), None))
            .await;
        let hit = r.as_ref().ok().and_then(|r| {
            r.locations.iter().find(|l| {
                matches!(&l.target, lspm::Target::Workspace { path, .. } if path == pricer)
                    && l.range.start.line == 4
            })
        });
        implementation = Some((hit.is_some(), format!("interface Pricer → {}", listed(&r))));
    }
    // Elsewhere, of the project symbol used above: tsserver answers with
    // what implements it (a type's values, a function's body).
    if implementation.is_none()
        && let Ok((spot, _)) = &in_project
    {
        let r = client
            .request::<lspm::Implementation>(at(spot.at, None))
            .await;
        let hit = r
            .as_ref()
            .is_ok_and(|r| r.locations.iter().any(|x| place(x) == "project"));
        implementation = Some((hit, format!("{} → {}", spot.what, listed(&r))));
    }
    let (ok, detail) = implementation.unwrap_or((false, "no site".into()));
    checks.add("implementation", ok, detail);

    // 5. Completion and signature help.
    if let Some(spot) = sites.member_calls.first() {
        let c = client
            .request::<lspm::Completion>(lspm::CompletionParams {
                workspace: wid.clone(),
                root,
                path: file.clone(),
                at: spot.at,
                rev: None,
                trigger: Some(".".into()),
            })
            .await;
        checks.add(
            "completion",
            c.as_ref().is_ok_and(|c| !c.items.is_empty()),
            format!(
                "after the dot of {}: {:?}",
                spot.what,
                c.as_ref().map(|c| (
                    c.items.len(),
                    c.items
                        .iter()
                        .take(4)
                        .map(|i| i.label.clone())
                        .collect::<Vec<_>>()
                ))
            ),
        );
    } else {
        checks.add("completion", false, "no member call in the file");
    }
    let mut help = None;
    for spot in sites.arguments.iter().take(10) {
        if let Ok(r) = client
            .request::<lspm::SignatureHelpInfo>(at(spot.at, None))
            .await
            && let Some(h) = r.help
        {
            help = Some(format!(
                "{}: {:?}",
                spot.what,
                h.signatures
                    .iter()
                    .map(|s| s.label.clone())
                    .collect::<Vec<_>>()
            ));
            break;
        }
    }
    checks.add(
        "signature help",
        help.is_some(),
        help.unwrap_or_else(|| "none".into()),
    );

    // 6. Diagnostics of vtsls and ESLint, on unsaved text, and clearing
    //    after the fix.
    let Some((body, indent)) = sites.body.clone() else {
        panic!("{file} has no function body to break");
    };
    let broken = format!("\n{indent}const coqoBroken: number = \"no\";");
    let mut rev = opened.rev;
    let mut seq = 0;
    let mut edit = async |edits: Vec<bufm::TextEdit>, rev: &mut u64| {
        seq += 1;
        client
            .notify::<bufm::Edit>(bufm::EditParams {
                buffer: opened.buffer,
                replica: opened.replica.clone(),
                base_rev: *rev,
                client_seq: seq,
                edits,
            })
            .await
            .unwrap();
        *rev += 1;
        let ack = tokio::time::timeout(Duration::from_secs(10), watching.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(ack.event.rev, *rev);
    };
    let is_ts = |d: &lspm::Diagnostic| d.server == "vtsls" && d.code.as_deref() == Some("2322");
    let is_eslint = |d: &lspm::Diagnostic| d.server == "eslint" && d.message.contains("coqoBroken");
    // The edit's own, and how many others the file has.
    let all = |r: &lspm::DiagnosticsResult| {
        let others = r
            .diagnostics
            .iter()
            .filter(|d| !d.message.contains("coqoBroken") && d.code.as_deref() != Some("2322"))
            .count();
        r.diagnostics
            .iter()
            .filter(|d| d.message.contains("coqoBroken") || d.code.as_deref() == Some("2322"))
            .map(|d| {
                format!(
                    "{} {}:{} {:?}",
                    d.server,
                    d.range.start.line + 1,
                    d.code.as_deref().unwrap_or("-"),
                    d.message.chars().take(60).collect::<String>()
                )
            })
            .chain((others > 0).then(|| format!("and {others} others")))
            .collect::<Vec<_>>()
    };
    let baseline = client.request::<lspm::Diagnostics>(doc(None)).await;
    eprintln!(
        "diagnostics before the edit: {:?}",
        baseline.as_ref().map(all)
    );
    edit(vec![bufm::TextEdit::insert(body, broken.clone())], &mut rev).await;
    let t = Instant::now();
    let shown_ts = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ts)),
    )
    .await;
    checks.add(
        "diagnostics appear",
        shown_ts
            .as_ref()
            .is_ok_and(|r| r.diagnostics.iter().any(is_ts)),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            shown_ts.as_ref().map(all)
        ),
    );
    let t = Instant::now();
    let shown_eslint = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| {
            r.as_ref()
                .is_ok_and(|r| r.diagnostics.iter().any(is_eslint))
        },
    )
    .await;
    checks.add(
        "eslint diagnostics appear",
        shown_eslint
            .as_ref()
            .is_ok_and(|r| r.diagnostics.iter().any(is_eslint)),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            shown_eslint.as_ref().map(all)
        ),
    );
    edit(
        vec![bufm::TextEdit::new(body..body + broken.len(), "")],
        &mut rev,
    )
    .await;
    let t = Instant::now();
    let cleared = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| {
            r.as_ref()
                .is_ok_and(|r| !r.diagnostics.iter().any(|d| is_ts(d) || is_eslint(d)))
        },
    )
    .await;
    checks.add(
        "diagnostics clear",
        cleared
            .as_ref()
            .is_ok_and(|r| !r.diagnostics.iter().any(|d| is_ts(d) || is_eslint(d))),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            cleared.as_ref().map(all)
        ),
    );

    // 7. A file outside every tsconfig: the inferred project answers.
    client
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: wid.clone(),
            root,
            path: loose.into(),
            replica: None,
        })
        .await
        .unwrap();
    let r = ask_until(
        ask,
        || client.request::<lspm::Definition>(at_in(loose, Pos::new(4, 26), None)),
        |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
    )
    .await;
    checks.add(
        "a file outside every tsconfig",
        r.as_ref().is_ok_and(|r| {
            r.locations.iter().any(|l| {
                matches!(&l.target, lspm::Target::Workspace { path, .. } if path == loose)
                    && l.range.start.line == 0
            })
        }),
        format!("looseTotal → {}", listed(&r)),
    );

    // JavaScript: `.js`, `.mjs`, `.cjs` and `.jsx` are the same row, and
    // vtsls answers in them.
    let mut js = Vec::new();
    for ext in ["js", "mjs", "cjs", "jsx"] {
        let name = format!("coqo-625-loose-{ext}.{ext}");
        let (text, at) = if ext == "jsx" {
            (
                "export function LooseTag() {\n  return <div />;\n}\n\nexport const looseEl = <LooseTag />;\n",
                Pos::new(4, 26),
            )
        } else {
            (
                "export function looseTwice(x) {\n  return x * 2;\n}\n\nexport const looseFour = looseTwice(2);\n",
                Pos::new(4, 27),
            )
        };
        std::fs::write(project.join(&name), text).unwrap();
        let same_row = row(&client, &wid, ext).await.id == ready.id;
        client
            .request::<bufm::Open>(bufm::OpenParams {
                workspace: wid.clone(),
                root,
                path: name.clone(),
                replica: None,
            })
            .await
            .unwrap();
        let r = ask_until(
            ask,
            || client.request::<lspm::Definition>(at_in(&name, at, None)),
            |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
        )
        .await;
        let ok = same_row
            && r.as_ref().is_ok_and(|r| {
                r.locations.iter().any(|l| {
                    matches!(&l.target, lspm::Target::Workspace { path, .. } if *path == name)
                        && l.range.start.line == 0
                })
            });
        js.push((ok, format!(".{ext}: same row {same_row}, {}", listed(&r))));
        if !fixture {
            let _ = std::fs::remove_file(project.join(&name));
        }
    }
    checks.add(
        "JavaScript files",
        js.iter().all(|(ok, _)| *ok),
        js.into_iter()
            .map(|(_, d)| d)
            .collect::<Vec<_>>()
            .join("; "),
    );

    // 8. Format: the project's Prettier when it pins one, else vtsls.
    let want = if project_prettier(&project, &file).is_some() {
        "prettier"
    } else {
        "vtsls"
    };
    let extra = "      ";
    let first_stmt = body + 1 + indent.len();
    edit(vec![bufm::TextEdit::insert(first_stmt, extra)], &mut rev).await;
    let formatted = client
        .request::<lspm::Format>(lspm::FormatParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            range: None,
            rev: Some(rev),
            tab_size: 2,
            insert_spaces: true,
            file_indent: true,
            apply: false,
        })
        .await;
    checks.add(
        "format",
        formatted
            .as_ref()
            .is_ok_and(|f| !f.edits.is_empty() && f.server.as_deref() == Some(want)),
        format!(
            "want {want}: {:?}",
            formatted.as_ref().map(|f| (
                f.server.clone(),
                f.edits.len(),
                f.edits
                    .iter()
                    .take(2)
                    .map(|e| (e.range.start, e.text.clone()))
                    .collect::<Vec<_>>(),
                f.problems.clone()
            ))
        ),
    );
    edit(
        vec![bufm::TextEdit::new(
            first_stmt..first_stmt + extra.len(),
            "",
        )],
        &mut rev,
    )
    .await;

    // 9. A crash, with unsaved text: it comes back, and has the text.
    edit(vec![bufm::TextEdit::insert(body, broken.clone())], &mut rev).await;
    let _ = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ts)),
    )
    .await;
    let before = server_info("vtsls").await.instances[0].clone();
    let pid = before.pid.expect("vtsls's pid");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    // It leaves Ready, then settles again.
    let t = Instant::now();
    let mut left = None;
    while t.elapsed() < Duration::from_secs(30) {
        let r = row(&client, &wid, &ext).await;
        if r.state != LanguageState::Ready {
            left = Some((r.state, r.message));
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (back, took, _) = settle(&client, &wid, &ext, budget).await;
    let after = server_info("vtsls").await.instances[0].clone();
    let mut errors_back = None;
    let mut same = None;
    if back.state == LanguageState::Ready {
        errors_back = Some(
            ask_until(
                ask,
                || client.request::<lspm::Diagnostics>(doc(Some(rev))),
                |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ts)),
            )
            .await
            .is_ok_and(|r| r.diagnostics.iter().any(is_ts)),
        );
        // The unsaved line moved the code below it one line down: a
        // definition one line lower answers only if the server has the
        // unsaved text.
        let body_line = text[..body].matches('\n').count() as u32;
        if let Ok((spot, l)) = &in_project {
            let mut p = spot.at;
            if p.line > body_line {
                p.line += 1;
            }
            let r = ask_until(
                ask,
                || client.request::<lspm::Definition>(at(p, Some(rev))),
                |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
            )
            .await;
            same = Some(
                r.as_ref()
                    .is_ok_and(|r| r.locations.iter().any(|x| x.target == l.target)),
            );
        }
    }
    checks.add(
        "crash recovery",
        left.is_some()
            && back.state == LanguageState::Ready
            && after.pid != Some(pid)
            && errors_back == Some(true)
            && same != Some(false),
        format!(
            "left Ready as {left:?}; {:?} again after {:.1}s (message {:?}, pid {pid} → {:?}, \
             restarts {}); the unsaved error shown again: {errors_back:?}; definition below \
             the unsaved line: {same:?}",
            back.state,
            took.as_secs_f64(),
            back.message,
            after.pid,
            after.restarts
        ),
    );
    edit(
        vec![bufm::TextEdit::new(body..body + broken.len(), "")],
        &mut rev,
    )
    .await;

    drop(daemon);
    if !fixture {
        let _ = std::fs::remove_file(project.join(loose));
    }
    checks.finish(&format!(
        "CHECKLIST vtsls {} on {} ({file})",
        vtsls.command.version.as_deref().unwrap_or("?"),
        project.display()
    ));
}

/// Without Node.js, TypeScript's row says what to install: before vtsls is
/// installed (Coqo can't install it), and after (it can't run).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_vtsls_without_node() {
    if !enabled() {
        return;
    }
    let budget = Duration::from_secs(120);
    let mut checks = Checks::default();
    // A PATH with a shell and git, and no Node.js (a system one may be in
    // /usr/bin).
    let bin = tempfile::tempdir().unwrap();
    for tool in ["sh", "bash", "env", "git", "uname"] {
        if let Some(p) = ["/usr/bin", "/bin"]
            .iter()
            .map(|d| Path::new(d).join(tool))
            .find(|p| p.is_file())
        {
            std::os::unix::fs::symlink(p, bin.path().join(tool)).unwrap();
        }
    }
    let no_node = bin.path().display().to_string();
    let no_node = no_node.as_str();
    for (what, data) in [("not installed", None), ("installed", Some(data_dir()))] {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("web-storefront");
        copy_tree(&repo().join("fixtures/web-storefront"), &project);
        let (daemon, client) = daemon_on(
            tmp.path(),
            data.as_deref(),
            "",
            Some(no_node),
            "checklist-vtsls-no-node",
        )
        .await;
        let ws = client
            .request::<wsm::Open>(OpenParams {
                path: Some(project.display().to_string()),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        let lang = row(&client, &ws.id, "tsx").await;
        client
            .request::<ism::Set>(ism::SetParams {
                workspace: ws.id.clone(),
                language: lang.id.clone(),
                on: true,
            })
            .await
            .unwrap();
        let (settled, took, states) = settle(&client, &ws.id, "tsx", budget).await;
        let says_node = settled
            .message
            .as_deref()
            .is_some_and(|m| m.contains("Node"));
        checks.add(
            &format!("without Node.js, {what}: the row says what to install"),
            matches!(
                settled.state,
                LanguageState::Missing | LanguageState::Failed
            ) && says_node,
            format!(
                "{:?} after {:.1}s through {states:?}: {:?}",
                settled.state,
                took.as_secs_f64(),
                settled.message
            ),
        );
        drop(daemon);
    }
    checks.finish("CHECKLIST vtsls without Node.js");
}
