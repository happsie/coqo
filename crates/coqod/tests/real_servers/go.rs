// SPDX-License-Identifier: Apache-2.0

//! Go's real-server checklist (#622): every item the daemon answers, against
//! the real gopls, through `coqod` the way the UI asks it. The bolt turns Go
//! on (installing gopls with the user's Go if it is missing), then hover,
//! navigation into the project, the standard library and the module cache,
//! references, implementations, the outline, workspace symbols, completion,
//! signature help, diagnostics, formatting and a crash with unsaved text.
//! Each item prints a `CHECK <item>: PASS|FAIL ...` line for the PR; the test
//! fails naming every item that did not pass.
//!
//! - `go_checklist_fixture`: `fixtures/go-service`, one module.
//! - `go_checklist_workspace`: a `go.work` of many modules,
//!   getsentry/sentry-go cloned at `COQO_GO_WORK_PROJECT`.
//! - `go_checklist_vendored`: the same project with `go work vendor` run in
//!   a copy of it, so dependencies come from `vendor/`.
//! - `go_load_error_is_said`, `go_excluded_file_is_said`: a module that does
//!   not load, and a file its build tags leave out, end visibly.

use std::collections::BTreeSet;
use std::future::Future;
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

use super::{COQOD, Daemon, copy_tree, enabled, repo, row};

/// A real `coqod` with a Go project open in it; stopped when dropped.
struct Running {
    client: Client,
    ws: WorkspaceId,
    root: RootId,
    /// The project's folder.
    project: PathBuf,
    _daemon: Daemon,
    _tmp: tempfile::TempDir,
}

fn budget() -> Duration {
    Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    )
}

/// Start `coqod` (its log is `<data>/smoke-<name>.log`) with `settings`
/// (TOML) and open `project` in it: a copy of it when `copy`, else the
/// folder itself.
async fn launch(name: &str, project: &Path, copy: bool, settings: &str) -> Running {
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    launch_in(name, project, copy, settings, &data, None).await
}

/// [`launch`] with the daemon's data folder `data` and, when given, its
/// `PATH`.
async fn launch_in(
    name: &str,
    project: &Path,
    copy: bool,
    settings: &str,
    data: &Path,
    path: Option<&Path>,
) -> Running {
    let tmp = tempfile::tempdir().unwrap();
    let (run, config) = (tmp.path().join("run"), tmp.path().join("config"));
    let project = if copy {
        let to = tmp.path().join(project.file_name().unwrap());
        copy_tree(project, &to);
        to
    } else {
        project.to_path_buf()
    };
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.toml"), settings).unwrap();
    std::fs::create_dir_all(data).unwrap();
    let log = std::fs::File::create(data.join(format!("smoke-{name}.log"))).unwrap();
    let mut cmd = Command::new(COQOD);
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    let daemon = Daemon(
        cmd.args(["--foreground", "--always-on"])
            .env(RUNTIME_DIR_ENV, &run)
            .env(DATA_DIR_ENV, data)
            .env(CONFIG_DIR_ENV, &config)
            .env("COQO_LOG", "info")
            // The test's own PATH, not the login shell's (issue #505).
            .env(coqo_kernel::shell_env::SHELL_ENV_VAR, "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let paths = DaemonPaths::at(&run);
    let started = Instant::now();
    let client = loop {
        match connect(&paths, ClientConfig::new("coqod-go-checklist", "test")).await {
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

/// Turn Go on in the bolt and wait until its row settles: `ready`, or a
/// state that says why not. Every state it went through, the row, and how
/// long it took. Panics if it does not settle within the budget: an endless
/// spinner.
async fn turn_on(r: &Running) -> (Vec<String>, LanguageInfo, Duration) {
    let budget = budget();
    let lang = row(&r.client, &r.ws, "go").await;
    r.client
        .request::<ism::Set>(ism::SetParams {
            workspace: r.ws.clone(),
            language: lang.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    let t0 = Instant::now();
    let mut seen: Vec<String> = Vec::new();
    loop {
        let lang = row(&r.client, &r.ws, "go").await;
        let word = format!(
            "{:?} {:?} {:?}",
            lang.state,
            lang.progress.as_ref().map(|p| &p.title),
            lang.message
        );
        if seen.last() != Some(&word) {
            eprintln!(
                "[{:6.1}s] {} {word}",
                t0.elapsed().as_secs_f64(),
                lang.server
            );
            seen.push(word);
        }
        let settled = match lang.state {
            LanguageState::Ready | LanguageState::Failed => true,
            LanguageState::Missing => lang.install.is_none() || lang.message.is_some(),
            _ => false,
        };
        if settled {
            return (seen, lang, t0.elapsed());
        }
        assert!(
            t0.elapsed() < budget,
            "gopls not settled after {budget:?}: {lang:?}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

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

/// Where a definition must land.
#[derive(Clone, Copy, Debug)]
enum Lands {
    /// A file of the workspace whose path ends so.
    Workspace(&'static str),
    /// A file outside it (read-only) whose path has this in it.
    Outside(&'static str),
}

/// One project's checklist.
struct GoCase {
    name: &'static str,
    project: PathBuf,
    copy: bool,
    /// Hover here must say this.
    hover: (Spot, &'static str),
    /// Go to definition: what it is, where from, where it must land.
    definitions: Vec<(&'static str, Spot, Lands)>,
    /// References here: at least this many, in at least two files.
    references: (Spot, usize),
    /// Go to implementation here: at least this many.
    implementation: (Spot, usize),
    /// The outline of this file has this symbol.
    outline: (&'static str, &'static str),
    /// Workspace symbols for this query find it.
    workspace_symbol: &'static str,
    /// Completion here offers this label.
    completion: (Spot, &'static str),
    /// Signature help here has a signature with this in its label.
    signature: (Spot, &'static str),
    /// A top-level line: the item edits insert before it.
    body_line: Spot,
}

impl GoCase {
    /// `fixtures/go-service`: one module, no dependencies.
    fn fixture() -> Self {
        const BILLING: &str = "billing/billing.go";
        const STORE: &str = "store/store.go";
        Self {
            name: "go-service",
            project: repo().join("fixtures/go-service"),
            copy: true,
            hover: (spot(BILLING, "withTax(o.Cents)", 2), "func withTax"),
            definitions: vec![
                (
                    "definition in the project",
                    spot(BILLING, "Orders.Get(", 7),
                    Lands::Workspace(STORE),
                ),
                (
                    "definition into the standard library",
                    spot(BILLING, "fmt.Errorf", 4),
                    Lands::Outside("/src/fmt/"),
                ),
            ],
            references: (spot(STORE, "Get(id string)", 0), 3),
            implementation: (spot(STORE, "type Store interface", 5), 2),
            outline: (BILLING, "Receipt"),
            workspace_symbol: "Receipt",
            completion: (spot(BILLING, "s.Orders.Get(", 2), "Orders"),
            signature: (spot(BILLING, "withTax(o.Cents)", 8), "cents int64"),
            body_line: spot(BILLING, "func withTax(", 0),
        }
    }

    /// getsentry/sentry-go: a `go.work` of 18 modules, the integrations
    /// using the root module through it and their own dependencies.
    fn sentry(name: &'static str, project: PathBuf, copy: bool) -> Self {
        const GIN: &str = "gin/sentrygin.go";
        Self {
            name,
            project,
            copy,
            hover: (
                spot(GIN, "sentry.StartTransaction(", 7),
                "StartTransaction(ctx context.Context",
            ),
            definitions: vec![
                (
                    "definition into another module of the go.work",
                    spot(GIN, "sentry.StartTransaction(", 7),
                    Lands::Workspace("tracing.go"),
                ),
                (
                    "definition into the standard library",
                    spot(GIN, "context.WithValue", 8),
                    Lands::Outside("/src/context/"),
                ),
                (
                    "definition into a dependency",
                    // The first is in a comment.
                    Spot {
                        nth: 1,
                        ..spot(GIN, "gin.HandlerFunc", 4)
                    },
                    Lands::Outside("github.com/gin-gonic/gin@"),
                ),
            ],
            references: (spot("tracing.go", "func SpanFromContext(", 5), 3),
            implementation: (spot("transport.go", "type Transport interface", 5), 2),
            outline: (GIN, "recoverWithSentry"),
            workspace_symbol: "StartTransaction",
            completion: (
                spot(GIN, "sentry.ClientFromContext(ctx).Flush", 7),
                "ClientFromContext",
            ),
            signature: (
                spot(GIN, "sentry.StartTransaction(", 24),
                "ctx context.Context",
            ),
            body_line: spot(GIN, "func isBrokenPipeError(", 0),
        }
    }
}

/// What one item found, for the PR.
struct Outcome {
    item: String,
    ok: bool,
    detail: String,
}

/// Ask `ask` until `good` holds, for up to 90 s: a server answers some
/// requests only once it has loaded the package. What it said last, and
/// whether it was good.
async fn until<T, F, Fut>(ask: F, good: impl Fn(&T) -> bool) -> (T, bool)
where
    F: Fn() -> Fut,
    Fut: Future<Output = T>,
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

fn errors(d: &Result<DiagnosticsResult, impl std::fmt::Debug>) -> Vec<String> {
    d.as_ref()
        .map(|d| {
            d.diagnostics
                .iter()
                .filter(|x| x.severity.is_none_or(|s| s == Severity::Error))
                .map(|x| x.message.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn has_symbol(symbols: &[lspm::DocumentSymbol], name: &str) -> bool {
    symbols
        .iter()
        .any(|s| s.name.contains(name) || has_symbol(&s.children, name))
}

fn lands(l: &Location, want: Lands) -> bool {
    match (&l.target, want) {
        (Target::Workspace { path, .. }, Lands::Workspace(end)) => path.ends_with(end),
        (Target::External { path }, Lands::Outside(has)) => path.contains(has),
        _ => false,
    }
}

async fn gopls_pid(r: &Running) -> Option<u32> {
    r.client
        .request::<lspm::Servers>(lspm::ServersParams {
            workspace: r.ws.clone(),
        })
        .await
        .unwrap()
        .servers
        .into_iter()
        .find(|s| s.id == "gopls")
        .and_then(|s| s.instances.first().and_then(|i| i.pid))
}

async fn checklist(case: GoCase) {
    let r = launch(case.name, &case.project, case.copy, "").await;
    let mut out: Vec<Outcome> = Vec::new();
    let mut note = |item: &str, ok: bool, detail: String| {
        println!(
            "CHECK {} {item}: {} {detail}",
            case.name,
            if ok { "PASS" } else { "FAIL" }
        );
        out.push(Outcome {
            item: item.to_owned(),
            ok,
            detail,
        });
    };
    let (seen, ready, took) = turn_on(&r).await;
    note(
        "startup ends in ready",
        ready.state == LanguageState::Ready && ready.message.is_none(),
        format!(
            "in {:.1}s through {seen:?}; message {:?}",
            took.as_secs_f64(),
            ready.message
        ),
    );
    if ready.state != LanguageState::Ready {
        panic!("gopls did not start: {ready:?}");
    }
    let text = |path: &str| std::fs::read_to_string(r.project.join(path)).unwrap();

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
    let shown = h.map(|h| {
        h.hovers
            .first()
            .map(|x| x.contents.value.chars().take(160).collect::<String>())
    });
    note("hover", ok, format!("{shown:?}"));

    // Definitions: in the project, other modules, the standard library, the
    // module cache. An outside file must be readable (the editor opens it
    // read-only).
    for (item, s, want) in &case.definitions {
        let p = pos_in(&text(s.path), *s);
        let t = Instant::now();
        let (d, mut ok) = until(
            || r.client.request::<lspm::Definition>(at(&r, s.path, p)),
            |d| {
                d.as_ref()
                    .is_ok_and(|d| d.locations.iter().any(|l| lands(l, *want)))
            },
        )
        .await;
        let target = d
            .as_ref()
            .map(|d| d.locations.first().map(|l| l.target.clone()));
        if let Ok(Some(Target::External { path })) = &target {
            ok &= Path::new(path).is_file();
        }
        note(
            item,
            ok,
            format!("{} ms, {target:?}", t.elapsed().as_millis()),
        );
    }

    // References.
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

    // Implementation.
    let (s, at_least) = case.implementation;
    let p = pos_in(&text(s.path), s);
    let (imp, ok) = until(
        || r.client.request::<lspm::Implementation>(at(&r, s.path, p)),
        |x| x.as_ref().is_ok_and(|x| x.locations.len() >= at_least),
    )
    .await;
    note(
        "go to implementation",
        ok,
        format!(
            "{:?}",
            imp.map(|x| x
                .locations
                .iter()
                .map(|l| l.uri.rsplit('/').next().unwrap_or("").to_owned())
                .collect::<Vec<_>>())
        ),
    );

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
        // gopls qualifies names (`Service.Receipt`) and also searches the
        // standard library and dependencies: the project's own comes first.
        |x| {
            x.as_ref().is_ok_and(|x| {
                x.symbols.first().is_some_and(|s| {
                    (s.name == q || s.name.ends_with(&format!(".{q}")))
                        && s.server == "gopls"
                        && matches!(s.target, Target::Workspace { .. })
                })
            })
        },
    )
    .await;
    note(
        "workspace symbols",
        ok,
        format!(
            "{:?}",
            w.map(|x| x
                .symbols
                .iter()
                .take(6)
                .map(|s| format!("{} ({})", s.name, s.server))
                .collect::<Vec<_>>())
        ),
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

    // Diagnostics: an error in the unsaved buffer shows, then clears.
    let s = case.body_line;
    let (mut buf, original) = Buffer::open(&r, s.path).await;
    let line_at = original.find(s.needle).unwrap();
    let bad = "var coqoBroken int = \"no\"\n\n";
    let (d0, _) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| d.is_ok(),
    )
    .await;
    let before = errors(&d0);
    buf.edit(&r, line_at..line_at, bad).await;
    let t = Instant::now();
    let (d, shown) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| errors(d).len() > before.len(),
    )
    .await;
    let shown_in = t.elapsed();
    let new: Vec<String> = errors(&d)
        .into_iter()
        .filter(|e| !before.contains(e))
        .collect();
    buf.edit(&r, line_at..line_at + bad.len(), "").await;
    let (d, cleared) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| errors(d).len() <= before.len(),
    )
    .await;
    note(
        "diagnostics appear and clear",
        shown && cleared,
        format!(
            "{new:?} in {} ms; before {before:?}; after {:?}",
            shown_in.as_millis(),
            errors(&d)
        ),
    );

    // Format document: a badly spaced function comes back gofmt'd.
    let messy = "func   coqoMessy( )  int{ return 1 }\n\n";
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
                insert_spaces: false,
                file_indent: true,
                apply: false,
            })
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                x.edits
                    .iter()
                    .any(|e| e.range.start.line <= messy_line && e.range.end.line >= messy_line)
            })
        },
    )
    .await;
    note(
        "format document",
        ok,
        format!("{:?}", f.map(|x| (x.server, x.edits, x.problems))),
    );
    buf.edit(&r, line_at..line_at + messy.len(), "").await;

    // A crash: gopls comes back with the unsaved text.
    let probe = "func coqoUnsavedProbe() int { return 42 }\n\n";
    buf.edit(&r, line_at..line_at, probe).await;
    let pid = gopls_pid(&r).await;
    let mut ok = false;
    let mut detail = format!("pid {pid:?}");
    if let Some(pid) = pid {
        let killed = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success());
        let t = Instant::now();
        let (_, went) = until(|| gopls_pid(&r), |now| now.is_some_and(|p| p != pid)).await;
        let (row_now, back) = until(
            || row(&r.client, &r.ws, "go"),
            |l| l.state == LanguageState::Ready,
        )
        .await;
        let (o, sees) = until(
            || r.client.request::<lspm::DocumentSymbols>(doc(&r, s.path)),
            |x| {
                x.as_ref()
                    .is_ok_and(|x| has_symbol(&x.symbols, "coqoUnsavedProbe"))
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
        .filter(|o| !o.ok)
        .map(|o| format!("{}: {}", o.item, o.detail))
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}

/// A clone of getsentry/sentry-go (a `go.work` of 18 modules), from
/// `COQO_GO_WORK_PROJECT`.
fn sentry_clone() -> Option<PathBuf> {
    let path = std::env::var_os("COQO_GO_WORK_PROJECT").map(PathBuf::from);
    if path.is_none() {
        eprintln!(
            "skipped: clone getsentry/sentry-go shallowly outside the repository and set \
             COQO_GO_WORK_PROJECT to it"
        );
    }
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn go_checklist_fixture() {
    if !enabled() {
        return;
    }
    checklist(GoCase::fixture()).await;
}

/// On a copy: the daemon keeps a workspace's unsaved text across restarts,
/// and the run ends by killing it, so the clone in place would start the
/// next run with this one's last edits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn go_checklist_workspace() {
    if !enabled() {
        return;
    }
    let Some(path) = sentry_clone() else { return };
    checklist(GoCase::sentry("sentry-go", path, true)).await;
}

/// The same project with its dependencies vendored (`go work vendor` in a
/// copy): a definition into a dependency lands in `vendor/`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn go_checklist_vendored() {
    if !enabled() {
        return;
    }
    let Some(path) = sentry_clone() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("sentry-go-vendored");
    copy_tree(&path, &copy);
    let vendored = Command::new("go")
        .args(["work", "vendor"])
        .current_dir(&copy)
        .env("GOTOOLCHAIN", "local")
        .status()
        .unwrap();
    assert!(vendored.success(), "go work vendor failed");
    let mut case = GoCase::sentry("sentry-go-vendored", copy, false);
    for (item, _, want) in &mut case.definitions {
        if *item == "definition into a dependency" {
            *item = "definition into a vendored dependency";
            *want = Lands::Workspace("vendor/github.com/gin-gonic/gin/gin.go");
        }
    }
    checklist(case).await;
    drop(tmp);
}

/// Write `files` (`path`, text) under a new folder `name` in `tmp`.
fn project(tmp: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = tmp.join(name);
    for (path, text) in files {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root
}

/// A module gopls can't load (its `go.mod` doesn't parse) ends visibly:
/// the row says what is wrong and where, a click says why it found nothing,
/// and fixing the file clears it. Before #622 the row read a plain *Ready*
/// and every click in the module found nothing without a word.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn go_load_error_is_said() {
    if !enabled() {
        return;
    }
    const MAIN: &str = "package main\n\nimport \"fmt\"\n\nfunc main() { fmt.Println(greet()) }\n\nfunc greet() string { return \"hi\" }\n";
    const GOOD: &str = "module example.com/a\n\ngo 1.22\n";
    let tmp = tempfile::tempdir().unwrap();
    // A go.work of a broken module and a good one.
    let root = project(
        tmp.path(),
        "broken-mod",
        &[
            ("go.work", "go 1.22\n\nuse (\n\t./a\n\t./b\n)\n"),
            ("a/go.mod", "module example.com/a\n\ngo 1.22\n\nrequire (\n"),
            ("a/main.go", MAIN),
            ("b/go.mod", "module example.com/b\n\ngo 1.22\n"),
            ("b/b.go", "package b\n\nfunc B() int { return 1 }\n"),
        ],
    );
    let r = launch("go-broken-mod", &root, false, "").await;
    let (seen, settled, took) = turn_on(&r).await;
    let mut failed = Vec::new();
    let (said, ok) = until(
        || row(&r.client, &r.ws, "go"),
        |l| {
            l.message
                .as_deref()
                .is_some_and(|m| m.contains("a/go.mod:6"))
        },
    )
    .await;
    println!(
        "CHECK broken go.mod: settled in {:.1}s through {seen:?} ({:?}); the row says {:?}",
        took.as_secs_f64(),
        settled.state,
        said.message
    );
    if !ok {
        failed.push("the row says what keeps it from loading");
    }
    // The other module's file still has its outline (gopls parses it; Go
    // loads no package of a go.work with a broken module), and its clean
    // go.mod does not clear what the broken one said.
    let b = pos_in(
        "package b\n\nfunc B() int { return 1 }\n",
        spot("b/b.go", "B()", 0),
    );
    let (_, b_ok) = until(
        || r.client.request::<lspm::DocumentSymbols>(doc(&r, "b/b.go")),
        |x| x.as_ref().is_ok_and(|x| has_symbol(&x.symbols, "B")),
    )
    .await;
    let h = r
        .client
        .request::<lspm::HoverInfo>(at(&r, "b/b.go", b))
        .await;
    let still = row(&r.client, &r.ws, "go").await.message;
    println!(
        "CHECK broken go.mod: the good module answers {b_ok} ({h:?}); the row still says {still:?}"
    );
    if !b_ok || still.as_deref() != said.message.as_deref() {
        failed.push("the good module answers and the notice stays");
    }
    let p = pos_in(MAIN, spot("a/main.go", "greet()", 0));
    let d = r
        .client
        .request::<lspm::Definition>(at(&r, "a/main.go", p))
        .await;
    println!("CHECK broken go.mod: a click in it {d:?}");
    // go.mod is gopls's too: its editor shows the error.
    let (_gomod, _) = Buffer::open(&r, "a/go.mod").await;
    let (diags, shown) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, "a/go.mod")),
        |d| errors(d).iter().any(|m| m.contains("syntax error")),
    )
    .await;
    println!("CHECK broken go.mod: in go.mod {:?}", errors(&diags));
    if !shown {
        failed.push("go.mod shows its error");
    }
    // Fixed on disk: the notice clears and the module answers.
    std::fs::write(root.join("a/go.mod"), GOOD).unwrap();
    let (cleared, ok) = until(
        || row(&r.client, &r.ws, "go"),
        |l| l.message.is_none() && l.state == LanguageState::Ready,
    )
    .await;
    let (d, found) = until(
        || r.client.request::<lspm::Definition>(at(&r, "a/main.go", p)),
        |d| d.as_ref().is_ok_and(|d| !d.locations.is_empty()),
    )
    .await;
    println!(
        "CHECK broken go.mod: fixed, the row says {:?}; the click finds {:?}",
        cleared.message,
        d.map(|d| d.locations.len())
    );
    if !ok || !found {
        failed.push("fixing go.mod clears it");
    }
    assert!(failed.is_empty(), "failed: {failed:?}");
}

/// A file the build leaves out (`//go:build integration`) says so: a
/// click in it gives gopls's reason, and the file's warning says to add the
/// tag. With the tag in Go's build flags (`lsp.gopls.build_flags`), it
/// answers like any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn go_excluded_file_is_said() {
    if !enabled() {
        return;
    }
    const TAGGED: &str =
        "//go:build integration\n\npackage main\n\nfunc slow() string { return greet() }\n";
    let tmp = tempfile::tempdir().unwrap();
    let root = project(
        tmp.path(),
        "tagged",
        &[
            ("go.mod", "module example.com/tagged\n\ngo 1.22\n"),
            (
                "main.go",
                "package main\n\nfunc main() { println(greet()) }\n\nfunc greet() string { return \"hi\" }\n",
            ),
            ("integration.go", TAGGED),
        ],
    );
    let p = pos_in(TAGGED, spot("integration.go", "greet()", 0));
    let mut failed = Vec::new();
    for (settings, tagged) in [
        ("", false),
        ("[lsp.gopls]\nbuild_flags = [\"-tags=integration\"]\n", true),
    ] {
        let r = launch("go-tagged", &root, false, settings).await;
        let (_, settled, _) = turn_on(&r).await;
        assert_eq!(settled.state, LanguageState::Ready, "{settled:?}");
        let (_buf, _) = Buffer::open(&r, "integration.go").await;
        let warns = |d: &Result<DiagnosticsResult, _>| {
            d.as_ref().is_ok_and(|d: &DiagnosticsResult| {
                d.diagnostics
                    .iter()
                    .any(|x| x.message.contains("build tags"))
            })
        };
        let definition = || {
            r.client
                .request::<lspm::Definition>(at(&r, "integration.go", p))
        };
        // With the tag, the definition is found once the file is loaded,
        // and its diagnostics are current then. Without, gopls warns about
        // the file; a click after that is its answer.
        let (d, found, diags, warned) = if tagged {
            let (d, found) = until(definition, |d| {
                d.as_ref().is_ok_and(|d| !d.locations.is_empty())
            })
            .await;
            let diags = r
                .client
                .request::<lspm::Diagnostics>(doc(&r, "integration.go"))
                .await;
            let warned = warns(&diags);
            (d, found, diags, warned)
        } else {
            let (diags, warned) = until(
                || {
                    r.client
                        .request::<lspm::Diagnostics>(doc(&r, "integration.go"))
                },
                warns,
            )
            .await;
            let d = definition().await;
            let found = d.as_ref().is_ok_and(|d| !d.locations.is_empty());
            (d, found, diags, warned)
        };
        println!(
            "CHECK build tags (tagged {tagged}): definition {:?}; diagnostics {:?}",
            d.as_ref()
                .map(|d| (d.locations.first().map(|l| &l.target), &d.problems)),
            diags.map(|d| d
                .diagnostics
                .into_iter()
                .map(|x| x.message)
                .collect::<Vec<_>>())
        );
        if tagged {
            if !found || warned {
                failed.push("with the tag, the file answers");
            }
        } else {
            let said = d.as_ref().is_ok_and(|d| {
                d.problems
                    .iter()
                    .any(|x| x.message.contains("no package metadata"))
            });
            if found || !said || !warned {
                failed.push("without the tag, a click and the file say why");
            }
        }
    }
    assert!(failed.is_empty(), "failed: {failed:?}");
}

/// No Go on the machine and no gopls: turning Go on ends with the row
/// naming what to install, not a spinner (the one manual step left, #688).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn go_missing_go_is_said() {
    if !enabled() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (data, bin) = (tmp.path().join("data"), tmp.path().join("bin"));
    std::fs::create_dir_all(&bin).unwrap();
    let root = project(
        tmp.path(),
        "no-go",
        &[
            ("go.mod", "module example.com/nogo\n\ngo 1.22\n"),
            ("main.go", "package main\n\nfunc main() {}\n"),
        ],
    );
    let r = launch_in("go-missing-go", &root, false, "", &data, Some(&bin)).await;
    let (seen, settled, took) = turn_on(&r).await;
    println!(
        "CHECK no Go: settled in {:.1}s through {seen:?}: {:?} {:?}",
        took.as_secs_f64(),
        settled.state,
        settled.message
    );
    assert_eq!(settled.state, LanguageState::Missing, "{settled:?}");
    assert_eq!(
        settled.message.as_deref(),
        Some("Go (gopls) needs Go; none was found. Install Go from go.dev, then try again.")
    );
}
