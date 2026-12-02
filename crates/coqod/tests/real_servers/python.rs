// SPDX-License-Identifier: Apache-2.0

//! Python's real-server checklist (#628), through `coqod` as the UI asks
//! it: the bolt turns Python on (installing basedpyright, and Ruff in a
//! Ruff project, with Coqo's installer when they are missing), then hover,
//! navigation into the project, its virtualenv and the standard library,
//! references, implementation, outline, symbols, completion, signature
//! help, diagnostics (the type checker's and Ruff's), Ruff's formatting and
//! a crash with unsaved text. Prints a `CHECK <item>: PASS|FAIL …` line per
//! item for the PR, and fails naming every item that did not pass.
//!
//! Opt-in like the rest of the suite (`COQO_REAL_SERVERS=1`), and needs uv
//! (the project's `.venv` is made with it):
//!
//! - `python_checklist_fixture`: `fixtures/python-app`, copied.
//! - `python_checklist_project`: a real project at `COQO_PYTHON_PROJECT`
//!   (encode/httpx, checked at the commit in [`PyCase::httpx`]), copied
//!   (the daemon keeps unsaved text per path between runs); its `.venv` is
//!   made with `uv pip install -e .[socks,http2]`.
//! - `COQO_PYTHON_SERVER=pyright` runs the checklist on pyright instead.
//!
//! Its helpers are its own, so the suite's other checklists can change
//! theirs freely.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use coqo_client::{CONFIG_DIR_ENV, DATA_DIR_ENV, DaemonPaths, RUNTIME_DIR_ENV, connect};
use coqo_protocol::methods::buffer as bm;
use coqo_protocol::methods::intellisense::{self as ism, LanguageInfo, LanguageState};
use coqo_protocol::methods::lsp::{
    self as lspm, AtParams, DiagnosticsResult, DocParams, Location, Pos, ReferencesParams,
    Severity, Target,
};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, RootId, WorkspaceId};
use coqo_protocol::{Client, ClientConfig};
use futures_util::StreamExt as _;

use super::{COQOD, Daemon, enabled, repo, row};

/// Where to check one item: the `nth` (0-based) `needle` in a file, `skip`
/// bytes into it.
#[derive(Clone, Copy, Debug)]
struct Spot {
    path: &'static str,
    needle: &'static str,
    nth: usize,
    skip: usize,
}

const fn spot(path: &'static str, needle: &'static str, skip: usize) -> Spot {
    Spot {
        path,
        needle,
        nth: 0,
        skip,
    }
}

/// How the project's `.venv` is made, if it has none.
enum Venv {
    /// `uv pip install` these.
    Packages(&'static [&'static str]),
    /// `uv pip install -e <what>`: the project and its dependencies, with
    /// the extras its imports need.
    Editable(&'static str),
}

/// One project's checklist: what each item asks, and what it must find.
struct PyCase {
    project: PathBuf,
    copy: bool,
    venv: Venv,
    /// Hover here must say this.
    hover: (Spot, &'static str),
    /// Go to definition here lands in this file of the project.
    definition: (Spot, &'static str),
    /// Go to definition here lands in a package installed in the project's
    /// virtualenv: a path with this in it.
    in_venv: (Spot, &'static str),
    /// Go to definition here lands in the standard library (typeshed's
    /// stubs, or the interpreter's sources): a path with this in it.
    stdlib: (Spot, &'static str),
    /// References here: at least this many, in at least two files.
    references: (Spot, usize),
    /// Go to implementation here finds at least one.
    implementation: Spot,
    /// The outline of this file has this symbol.
    outline: (&'static str, &'static str),
    /// Workspace symbols for this query find it.
    workspace_symbol: &'static str,
    /// Completion here offers this label.
    completion: (Spot, &'static str),
    /// Signature help here has a signature with this in its label.
    signature: (Spot, &'static str),
    /// A line of a class body, indented four spaces: edits go before it.
    body_line: Spot,
    /// A file whose imports come from the virtualenv: none may be
    /// unresolved.
    imports: &'static str,
}

impl PyCase {
    /// `fixtures/python-app`.
    fn fixture() -> Self {
        const SERVICE: &str = "src/shop/service.py";
        const GATEWAYS: &str = "src/shop/gateways.py";
        const MODELS: &str = "src/shop/models.py";
        Self {
            project: repo().join("fixtures/python-app"),
            copy: true,
            venv: Venv::Packages(&["attrs==26.1.0"]),
            hover: (spot(SERVICE, "with_tax(order.subtotal", 0), "Decimal"),
            definition: (spot(SERVICE, "self.gateway.charge(", 13), "gateways.py"),
            in_venv: (spot(MODELS, "@attrs.define", 7), "site-packages/attr"),
            stdlib: (spot(SERVICE, "json.dumps", 5), "json"),
            // The abstract method: its call in the service and in LoggingGateway.
            references: (spot(GATEWAYS, "def charge(", 4), 3),
            implementation: spot(GATEWAYS, "class PaymentGateway", 6),
            outline: (SERVICE, "checkout"),
            workspace_symbol: "CheckoutService",
            completion: (spot(SERVICE, "order.subtotal()", 6), "subtotal"),
            signature: (spot(SERVICE, "with_tax(order.subtotal", 9), "amount"),
            body_line: spot(SERVICE, "    def checkout(", 0),
            imports: MODELS,
        }
    }

    /// encode/httpx (BSD-3-Clause, Ruff configured in `pyproject.toml`),
    /// cloned at `COQO_PYTHON_PROJECT` (checked at e347fb5).
    fn httpx(path: PathBuf) -> Self {
        const CLIENT: &str = "httpx/_client.py";
        const TRANSPORT: &str = "httpx/_transports/base.py";
        const MODELS: &str = "httpx/_models.py";
        Self {
            project: path,
            copy: true,
            venv: Venv::Editable(".[socks,http2]"),
            hover: (
                spot(CLIENT, "self._transport_for_url(request.url)", 5),
                "BaseTransport",
            ),
            definition: (
                spot(CLIENT, "self._transport_for_url(request.url)", 5),
                "_client.py",
            ),
            in_venv: (
                spot("httpx/_transports/default.py", "import httpcore", 7),
                "site-packages/httpcore",
            ),
            stdlib: (spot(CLIENT, "import datetime", 7), "datetime"),
            references: (spot(TRANSPORT, "class BaseTransport", 6), 4),
            implementation: spot(TRANSPORT, "class BaseTransport", 6),
            outline: (CLIENT, "send"),
            workspace_symbol: "AsyncClient",
            completion: (spot(CLIENT, "request.url", 8), "url"),
            signature: (
                spot(CLIENT, "self._transport_for_url(request.url)", 24),
                "url",
            ),
            body_line: spot(MODELS, "    def read(self) -> bytes:", 0),
            imports: "httpx/_transports/default.py",
        }
    }
}

/// `spot`'s position in `text`.
fn pos_in(text: &str, s: Spot) -> Pos {
    let off = text
        .match_indices(s.needle)
        .nth(s.nth)
        .unwrap_or_else(|| panic!("{:?} not in {}", s.needle, s.path))
        .0
        + s.skip;
    let line = text[..off].matches('\n').count();
    let col = off - text[..off].rfind('\n').map_or(0, |i| i + 1);
    Pos::new(line as u32, col as u32)
}

/// Ask `ask` until `good` holds, for up to 90 s: a server answers some
/// requests only once it has analysed the file. What it said last, and
/// whether it was good.
async fn until<T: std::fmt::Debug, F, Fut>(ask: F, good: impl Fn(&T) -> bool) -> (T, bool)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let t0 = Instant::now();
    loop {
        let r = ask().await;
        if good(&r) {
            return (r, true);
        }
        if t0.elapsed() > Duration::from_secs(90) {
            return (r, false);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn budget() -> Duration {
    Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    )
}

/// Run `program args` in `dir`; panics, with its output, if it fails.
fn run(dir: &Path, program: &str, args: &[&str]) {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Copy `from` to `to`, without a virtualenv or caches.
fn copy_project(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if matches!(
            name.to_str(),
            Some(".venv" | "venv" | "__pycache__" | ".ruff_cache" | ".mypy_cache")
        ) {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        if entry.file_type().unwrap().is_dir() {
            copy_project(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// A real `coqod` with the project open in it; stopped when dropped.
struct Running {
    client: Client,
    ws: WorkspaceId,
    root: RootId,
    project: PathBuf,
    _daemon: Daemon,
    _tmp: tempfile::TempDir,
}

async fn launch(case: &PyCase, settings: &str) -> Running {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (run_dir, config) = (tmp.path().join("run"), tmp.path().join("config"));
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let project = if case.copy {
        let to = tmp.path().join(case.project.file_name().unwrap());
        copy_project(&case.project, &to);
        to
    } else {
        case.project.clone()
    };
    if !project.join(".venv").exists() {
        run(
            &project,
            "uv",
            &["venv", "--quiet", "--python", "python3", ".venv"],
        );
        match case.venv {
            Venv::Packages(p) => {
                let mut args = vec!["pip", "install", "--quiet", "--python", ".venv/bin/python"];
                args.extend(p);
                run(&project, "uv", &args);
            }
            Venv::Editable(what) => run(
                &project,
                "uv",
                &[
                    "pip",
                    "install",
                    "--quiet",
                    "--python",
                    ".venv/bin/python",
                    "-e",
                    what,
                ],
            ),
        }
    }
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.toml"),
        format!("[intellisense]\n{settings}"),
    )
    .unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let log = std::fs::File::create(data.join("smoke-python.log")).unwrap();
    let daemon = Daemon(
        Command::new(COQOD)
            .args(["--foreground", "--always-on"])
            .env(RUNTIME_DIR_ENV, &run_dir)
            .env(DATA_DIR_ENV, &data)
            .env(CONFIG_DIR_ENV, &config)
            .env("COQO_LOG", "info")
            // The test's own PATH, not the login shell's (issue #505), and
            // no virtualenv of the test's: the project's own is found.
            .env(coqo_kernel::shell_env::SHELL_ENV_VAR, "0")
            .env_remove("VIRTUAL_ENV")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let paths = DaemonPaths::at(&run_dir);
    let started = Instant::now();
    let client = loop {
        match connect(&paths, ClientConfig::new("coqod-smoke", "test")).await {
            Ok((c, _)) => break c,
            Err(e) => {
                assert!(started.elapsed() < Duration::from_secs(20), "coqod: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    Running {
        client,
        root: ws.roots[0].id,
        ws: ws.id,
        project,
        _daemon: daemon,
        _tmp: tmp,
    }
}

/// Turn Python on in the bolt (installing what is missing) and wait until
/// its row is `ready`: that row, and how long it took.
async fn turn_on(r: &Running) -> (LanguageInfo, Duration) {
    let budget = budget();
    let lang = row(&r.client, &r.ws, "py").await;
    r.client
        .request::<ism::Set>(ism::SetParams {
            workspace: r.ws.clone(),
            language: lang.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    let t0 = Instant::now();
    let mut last = None;
    loop {
        let lang = row(&r.client, &r.ws, "py").await;
        let word = (lang.state, lang.message.clone());
        if last.as_ref() != Some(&word) {
            eprintln!(
                "[{:6.1}s] {} {:?} {:?}",
                t0.elapsed().as_secs_f64(),
                lang.server,
                word.0,
                word.1
            );
            last = Some(word);
        }
        match lang.state {
            LanguageState::Ready => return (lang, t0.elapsed()),
            LanguageState::Failed => panic!("{} stopped: {:?}", lang.server, lang.message),
            LanguageState::Missing if lang.install.is_none() || lang.message.is_some() => {
                panic!("{} can't run here: {:?}", lang.server, lang.message)
            }
            _ => {}
        }
        assert!(
            t0.elapsed() < budget,
            "{} not ready after {budget:?}: {lang:?}",
            lang.server
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// An open buffer the test edits, as the UI does: unsaved.
struct Buffer {
    id: bm::BufferId,
    replica: bm::ReplicaId,
    rev: u64,
    seq: u64,
    changes: coqo_protocol::Subscription<bm::Changes>,
}

impl Buffer {
    async fn open(r: &Running, path: &str) -> (Self, String) {
        let o = r
            .client
            .request::<bm::Open>(bm::OpenParams {
                workspace: r.ws.clone(),
                root: r.root,
                path: path.into(),
                replica: None,
            })
            .await
            .unwrap();
        let changes = r
            .client
            .subscribe::<bm::Changes>(bm::ChangesParams { buffer: o.buffer }, None)
            .await
            .unwrap();
        (
            Self {
                id: o.buffer,
                replica: o.replica,
                rev: o.rev,
                seq: 0,
                changes,
            },
            o.text,
        )
    }

    /// Replace `range` (UTF-8 offsets) with `text`, and wait until the
    /// daemon has it.
    async fn edit(&mut self, r: &Running, range: std::ops::Range<usize>, text: &str) {
        self.seq += 1;
        r.client
            .notify::<bm::Edit>(bm::EditParams {
                buffer: self.id,
                replica: self.replica.clone(),
                base_rev: self.rev,
                client_seq: self.seq,
                edits: vec![bm::TextEdit::new(range, text)],
            })
            .await
            .unwrap();
        self.rev += 1;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(20), self.changes.next())
                .await
                .expect("the edit acknowledged")
                .unwrap()
                .unwrap();
            if ev.event.rev >= self.rev {
                return;
            }
        }
    }
}

fn doc(r: &Running, path: &str) -> DocParams {
    DocParams {
        workspace: r.ws.clone(),
        root: r.root,
        path: path.into(),
        rev: None,
    }
}

fn at(r: &Running, path: &str, p: Pos) -> AtParams {
    AtParams {
        workspace: r.ws.clone(),
        root: r.root,
        path: path.into(),
        at: p,
        rev: None,
    }
}

/// The path of a location, wherever it is.
fn path_of(l: &Location) -> String {
    match &l.target {
        Target::Workspace { path, .. } | Target::External { path } => path.clone(),
        _ => l.uri.clone(),
    }
}

fn errors(d: &Result<DiagnosticsResult, impl std::fmt::Debug>) -> Vec<String> {
    d.as_ref()
        .map(|d| {
            d.diagnostics
                .iter()
                .filter(|x| x.severity == Some(Severity::Error))
                .map(|x| format!("{}: {}", x.server, x.message))
                .collect()
        })
        .unwrap_or_default()
}

fn has_symbol(symbols: &[lspm::DocumentSymbol], name: &str) -> bool {
    symbols
        .iter()
        .any(|s| s.name.contains(name) || has_symbol(&s.children, name))
}

async fn pid_of(r: &Running, server: &str) -> Option<u32> {
    r.client
        .request::<lspm::Servers>(lspm::ServersParams {
            workspace: r.ws.clone(),
        })
        .await
        .unwrap()
        .servers
        .into_iter()
        .find(|s| s.id == server)
        .and_then(|s| s.instances.first().and_then(|i| i.pid))
}

/// Every item of #628's checklist that the daemon answers. See the module
/// docs.
async fn python_checklist(case: PyCase) {
    let server = std::env::var("COQO_PYTHON_SERVER").unwrap_or_else(|_| "basedpyright".into());
    // Automatic picks basedpyright; pyright must be picked.
    let settings = if server == "basedpyright" {
        String::new()
    } else {
        format!("python.server = \"{server}\"\n")
    };
    let r = launch(&case, &settings).await;
    let mut out: Vec<(&'static str, bool, String)> = Vec::new();
    let mut note = |item: &'static str, ok: bool, detail: String| {
        println!(
            "CHECK {item}: {} {detail}",
            if ok { "PASS" } else { "FAIL" }
        );
        out.push((item, ok, detail));
    };
    let (ready, took) = turn_on(&r).await;
    note(
        "the bolt installs or finds the server, and startup ends in ready",
        ready.message.is_none() && ready.server == server,
        format!(
            "{} in {:.1}s, {:?}, message {:?}",
            ready.server,
            took.as_secs_f64(),
            ready.server_label,
            ready.message
        ),
    );
    let text = |path: &str| std::fs::read_to_string(r.project.join(path)).unwrap();

    // The project's interpreter: no import of its virtualenv's packages is
    // unresolved, while the server checks the file (15 s). The definition
    // into the virtualenv, below, is the positive side.
    let t0 = Instant::now();
    let (mut answered, mut unresolved) = (false, Vec::new());
    while t0.elapsed() < Duration::from_secs(15) && unresolved.is_empty() {
        if let Ok(d) = r
            .client
            .request::<lspm::Diagnostics>(doc(&r, case.imports))
            .await
        {
            answered = true;
            unresolved = d
                .diagnostics
                .into_iter()
                .filter(|x| x.message.contains("could not be resolved"))
                .map(|x| x.message)
                .collect();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    note(
        "imports of the project's virtualenv resolve",
        answered && unresolved.is_empty(),
        format!("answered {answered}, unresolved {unresolved:?}"),
    );

    // Hover.
    let (s, want) = case.hover;
    let p = pos_in(&text(s.path), s);
    let (h, ok) = until(
        || r.client.request::<lspm::HoverInfo>(at(&r, s.path, p)),
        |h| {
            h.as_ref()
                .is_ok_and(|h| h.hovers.iter().any(|x| x.contents.value.contains(want)))
        },
    )
    .await;
    let shown = h
        .as_ref()
        .ok()
        .and_then(|h| h.hovers.iter().find(|x| x.server == server))
        .map(|x| x.contents.value.chars().take(160).collect::<String>());
    note("hover shows the type and docs", ok, format!("{shown:?}"));

    // Definition in the project, the virtualenv and the standard library.
    let defs: [(&'static str, Spot, &str); 3] = [
        (
            "definition in the project",
            case.definition.0,
            case.definition.1,
        ),
        (
            "definition into the project's virtualenv",
            case.in_venv.0,
            case.in_venv.1,
        ),
        (
            "definition into the standard library",
            case.stdlib.0,
            case.stdlib.1,
        ),
    ];
    for (item, s, want) in defs {
        let p = pos_in(&text(s.path), s);
        let t = Instant::now();
        let (d, ok) = until(
            || r.client.request::<lspm::Definition>(at(&r, s.path, p)),
            |d| {
                d.as_ref()
                    .is_ok_and(|d| d.locations.iter().any(|l| path_of(l).contains(want)))
            },
        )
        .await;
        note(
            item,
            ok,
            format!(
                "{} ms, {:?}",
                t.elapsed().as_millis(),
                d.map(|d| d.locations.iter().map(path_of).collect::<Vec<_>>())
            ),
        );
    }

    // References and implementation.
    let (s, at_least) = case.references;
    let p = pos_in(&text(s.path), s);
    let (refs, ok) = until(
        || {
            r.client.request::<lspm::References>(ReferencesParams {
                workspace: r.ws.clone(),
                root: r.root,
                path: s.path.into(),
                at: p,
                rev: None,
                include_declaration: true,
            })
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                let files: BTreeSet<_> = x.locations.iter().map(|l| l.uri.as_str()).collect();
                x.locations.len() >= at_least && files.len() >= 2
            })
        },
    )
    .await;
    note(
        "find references",
        ok,
        format!("{:?}", refs.map(|x| x.locations.len())),
    );
    let s = case.implementation;
    let p = pos_in(&text(s.path), s);
    // pyright has no implementation provider (it is Pylance's); in the
    // editor the symbol index answers instead (#620). basedpyright has one.
    let unsupported = |x: &Result<lspm::NavResult, coqo_protocol::ProtocolError>| {
        x.as_ref()
            .is_err_and(|e| e.to_string().contains("offers implementationProvider"))
    };
    let (imp, ok) = until(
        || r.client.request::<lspm::Implementation>(at(&r, s.path, p)),
        |x| unsupported(x) || x.as_ref().is_ok_and(|x| !x.locations.is_empty()),
    )
    .await;
    if server == "pyright" && unsupported(&imp) {
        println!("CHECK go to implementation: N/A pyright offers no implementationProvider");
    } else {
        note(
            "go to implementation",
            ok && !unsupported(&imp),
            format!(
                "{:?}",
                imp.map(|x| (
                    x.locations.iter().map(path_of).collect::<Vec<_>>(),
                    x.problems
                ))
            ),
        );
    }

    // Outline and workspace symbols.
    let (path, name) = case.outline;
    let (o, ok) = until(
        || r.client.request::<lspm::DocumentSymbols>(doc(&r, path)),
        |x| x.as_ref().is_ok_and(|x| has_symbol(&x.symbols, name)),
    )
    .await;
    note(
        "outline (document symbols)",
        ok,
        format!("{:?} symbols", o.map(|x| x.symbols.len())),
    );
    let q = case.workspace_symbol;
    let (w, ok) = until(
        || {
            r.client
                .request::<lspm::WorkspaceSymbols>(lspm::WorkspaceSymbolsParams {
                    workspace: r.ws.clone(),
                    query: q.into(),
                    limit: Some(50),
                })
        },
        |x| {
            x.as_ref()
                .is_ok_and(|x| x.symbols.iter().any(|s| s.name == q && s.server == server))
        },
    )
    .await;
    note(
        "workspace symbols",
        ok,
        format!("{:?} found", w.map(|x| x.symbols.len())),
    );

    // Completion and signature help.
    let (s, label) = case.completion;
    let p = pos_in(&text(s.path), s);
    let (c, ok) = until(
        || {
            r.client
                .request::<lspm::Completion>(lspm::CompletionParams {
                    workspace: r.ws.clone(),
                    root: r.root,
                    path: s.path.into(),
                    at: p,
                    rev: None,
                    trigger: Some(".".into()),
                })
        },
        |x| {
            x.as_ref()
                .is_ok_and(|x| x.items.iter().any(|i| i.label.starts_with(label)))
        },
    )
    .await;
    note(
        "completion",
        ok,
        format!("{:?} items", c.map(|x| x.items.len())),
    );
    let (s, want) = case.signature;
    let p = pos_in(&text(s.path), s);
    let (sh, ok) = until(
        || {
            r.client
                .request::<lspm::SignatureHelpInfo>(at(&r, s.path, p))
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                x.help
                    .as_ref()
                    .is_some_and(|h| h.signatures.iter().any(|g| g.label.contains(want)))
            })
        },
    )
    .await;
    note(
        "signature help",
        ok,
        format!(
            "{:?}",
            sh.map(|x| x
                .help
                .and_then(|h| h.signatures.first().map(|g| g.label.clone())))
        ),
    );

    // Diagnostics: a type error in the unsaved buffer shows, then clears.
    let s = case.body_line;
    let (mut buf, original) = Buffer::open(&r, s.path).await;
    let line_at = original.find(s.needle).unwrap();
    // The file's own errors come and go as the server checks it, so only
    // the one this edit makes is followed.
    let bad = "    coqo_broken: int = \"no\"\n";
    let ours = |d: &Result<DiagnosticsResult, _>| -> Vec<String> {
        errors(d)
            .into_iter()
            .filter(|e| e.contains("Literal['no']"))
            .collect()
    };
    buf.edit(&r, line_at..line_at, bad).await;
    let t = Instant::now();
    let (d, shown) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| !ours(d).is_empty(),
    )
    .await;
    let shown_in = t.elapsed();
    let new = ours(&d);
    buf.edit(&r, line_at..line_at + bad.len(), "").await;
    let (d, cleared) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| d.is_ok() && ours(d).is_empty(),
    )
    .await;
    note(
        "diagnostics appear and clear",
        shown && cleared,
        format!(
            "{new:?} in {} ms; after: {:?}",
            shown_in.as_millis(),
            ours(&d)
        ),
    );

    // Ruff's lint: an unused import.
    let unused = "import os\n";
    buf.edit(&r, 0..0, unused).await;
    let (d, ok) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| {
            d.as_ref().is_ok_and(|d| {
                d.diagnostics
                    .iter()
                    .any(|x| x.server == "ruff" && x.code.as_deref() == Some("F401"))
            })
        },
    )
    .await;
    note(
        "Ruff's diagnostics in a Ruff project",
        ok,
        format!(
            "{:?}",
            d.map(|d| d
                .diagnostics
                .iter()
                .filter(|x| x.server == "ruff")
                .map(|x| (x.code.clone(), x.message.clone()))
                .collect::<Vec<_>>())
        ),
    );
    buf.edit(&r, 0..unused.len(), "").await;

    // Format document: Ruff formats a badly spaced line.
    let messy = "    def   coqo_messy( self ) :return 1\n";
    buf.edit(&r, line_at..line_at, messy).await;
    let messy_line = original[..line_at].matches('\n').count() as u32;
    let (f, ok) = until(
        || {
            r.client.request::<lspm::Format>(lspm::FormatParams {
                workspace: r.ws.clone(),
                root: r.root,
                path: s.path.into(),
                range: None,
                rev: None,
                tab_size: 4,
                insert_spaces: true,
                file_indent: true,
                apply: false,
            })
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                x.server.as_deref() == Some("ruff")
                    && x.edits
                        .iter()
                        .any(|e| e.range.start.line <= messy_line && e.range.end.line >= messy_line)
            })
        },
    )
    .await;
    note(
        "format document, with Ruff",
        ok,
        format!("{:?}", f.map(|x| (x.server, x.edits.len(), x.problems))),
    );
    buf.edit(&r, line_at..line_at + messy.len(), "").await;

    // A crash: the server comes back with the unsaved text.
    let probe = "    def coqo_unsaved_probe(self) -> int:\n        return 42\n\n";
    buf.edit(&r, line_at..line_at, probe).await;
    let pid = pid_of(&r, &server).await;
    let mut ok = false;
    let mut detail = format!("pid {pid:?}");
    if let Some(pid) = pid {
        let killed = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success());
        let t = Instant::now();
        let (_, went) = until(|| pid_of(&r, &server), |now| *now != Some(pid)).await;
        let (row_now, back) = until(
            || row(&r.client, &r.ws, "py"),
            |l| l.state == LanguageState::Ready,
        )
        .await;
        let (o, sees) = until(
            || r.client.request::<lspm::DocumentSymbols>(doc(&r, s.path)),
            |x| {
                x.as_ref()
                    .is_ok_and(|x| has_symbol(&x.symbols, "coqo_unsaved_probe"))
            },
        )
        .await;
        ok = killed && went && back && sees;
        detail = format!(
            "killed {killed}, restarted {went}, ready again {back} in {:.1}s ({:?}), \
             sees the unsaved text {sees} ({:?} symbols)",
            t.elapsed().as_secs_f64(),
            row_now.message,
            o.map(|x| x.symbols.len())
        );
    }
    note("crash: back with the unsaved text", ok, detail);
    buf.edit(&r, line_at..line_at + probe.len(), "").await;

    let failed: Vec<String> = out
        .iter()
        .filter(|o| !o.1)
        .map(|o| format!("{}: {}", o.0, o.2))
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}

fn uv() -> bool {
    let ok = Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipped: the Python checklist makes the project's .venv with uv");
    }
    ok
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn python_checklist_fixture() {
    if !enabled() || !uv() {
        return;
    }
    python_checklist(PyCase::fixture()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn python_checklist_project() {
    if !enabled() || !uv() {
        return;
    }
    let Some(path) = std::env::var_os("COQO_PYTHON_PROJECT") else {
        eprintln!("skipped: set COQO_PYTHON_PROJECT to a clone of encode/httpx");
        return;
    };
    python_checklist(PyCase::httpx(PathBuf::from(path))).await;
}
