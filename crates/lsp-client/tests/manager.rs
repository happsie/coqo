// SPDX-License-Identifier: Apache-2.0

//! The manager against the scripted mock server (`coqo-mock-lsp`): every
//! capability, crash and restart, incremental sync, routing between
//! servers, cancellation, and the latency it adds.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_kernel::supervisor::{Backoff, RestartMode, RestartPolicy};
use coqo_lsp_client::registry::{DocumentFilter, RootMode};
use coqo_lsp_client::{Caller, DiskHost, DocRef, LspManager, ManagerConfig, Registry, ServerDef};
use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::lsp::{
    CommandSource, HighlightKind, InlayHintKind, InsertFormat, LspEvent, MessageLevel, Pos,
    ServerState, Severity, SymbolKind, Target, TextRange,
};
use coqo_protocol::methods::workspace::RootId;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;

const MOCK: &str = env!("CARGO_BIN_EXE_coqo-mock-lsp");
const WS: &str = "ws-1";

const A: &str = "class Greeter\nfn greet\n// ✓ greet here\nlet héllo = greet\ngreet TODO   \n";
const B: &str = "fn caller\ngreet\n";

fn mock_def(id: &str, ext: &str, extra: &[&str]) -> ServerDef {
    let mut args = vec!["--name", id];
    args.extend_from_slice(extra);
    ServerDef::new(
        id,
        id,
        "coqo-mock-lsp",
        vec![DocumentFilter::new("mock", &[&format!("*.{ext}")])],
    )
    .args(&args)
    .roots(RootMode::Nearest, &["mock.root"])
    .settings(json!({"mock": {"x": 1, "nested": {"y": 2}}}))
    .virtual_docs(&["jdt"], Some("java/classFileContents"))
}

struct Fixture {
    _dir: TempDir,
    root: PathBuf,
    mgr: Arc<LspManager>,
}

fn config(defs: Vec<ServerDef>) -> ManagerConfig {
    let mut registry = Registry::empty();
    for d in defs {
        registry.add(d);
    }
    ManagerConfig {
        registry,
        restart: RestartPolicy {
            mode: RestartMode::Always,
            backoff: Backoff {
                initial: Duration::from_millis(50),
                max: Duration::from_millis(400),
                multiplier: 2,
            },
            max_restarts: Some(5),
            reset_after: Duration::from_secs(30),
        },
        request_timeout: Duration::from_secs(10),
        start_timeout: Duration::from_secs(20),
        sync_wait: Duration::from_millis(500),
        shutdown_timeout: Duration::from_secs(2),
        managed_dir: None,
        data_dir: None,
        path_env: Some(Path::new(MOCK).parent().unwrap().as_os_str().to_owned()),
        probe: false,
        home: None,
        idle_after: None,
        stall_after: None,
        hooks: coqo_lsp_client::hook::builtin(),
    }
}

impl Fixture {
    fn new(defs: Vec<ServerDef>, files: &[(&str, &str)]) -> Self {
        Self::with(config(defs), files)
    }

    fn with(config: ManagerConfig, files: &[(&str, &str)]) -> Self {
        Self::with_host(config, files, DiskHost::new())
    }

    fn with_host(config: ManagerConfig, files: &[(&str, &str)], host: Arc<DiskHost>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for (name, text) in files {
            std::fs::write(root.join(name), text).unwrap();
        }
        let mgr = LspManager::new(config, host);
        mgr.set_workspace(WS, vec![(RootId(0), root.clone())]);
        Self {
            _dir: dir,
            root,
            mgr,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn doc(&self, name: &str) -> DocRef {
        DocRef {
            workspace: WS.into(),
            path: self.path(name),
            rev: None,
        }
    }

    fn open(&self, name: &str, text: &str) {
        self.mgr.open_doc(WS, &self.path(name), text, 0);
    }

    async fn start(&self, server: &str) {
        self.mgr.start(WS, server).await.unwrap();
        self.wait_state(server, ServerState::Ready).await;
    }

    async fn wait_state(&self, server: &str, state: ServerState) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let infos = self.mgr.servers(WS).await;
            let info = infos.iter().find(|s| s.id == server).unwrap();
            if info.instances.iter().any(|i| i.state == state) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{server} never got {state:?}: {info:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn raw(&self, server: &str, method: &str, params: Value) -> Value {
        let s = self
            .mgr
            .server_for(WS, server, &self.root)
            .expect("server up");
        s.request(method, params).await.unwrap()
    }

    async fn mock_text(&self, server: &str, name: &str) -> Value {
        let uri = url::Url::from_file_path(self.path(name))
            .unwrap()
            .to_string();
        self.raw(server, "mock/documentText", json!({"uri": uri}))
            .await
    }

    async fn mock_log(&self, server: &str) -> Vec<Value> {
        let state = self.raw(server, "mock/state", Value::Null).await;
        state["log"].as_array().cloned().unwrap_or_default()
    }

    async fn wait_log(&self, server: &str, method: &str) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let log = self.mock_log(server).await;
            if log.iter().any(|m| m["method"] == method) {
                return log;
            }
            assert!(Instant::now() < deadline, "{server} never got {method}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn ws_target(path: &str) -> Target {
    Target::Workspace {
        root: RootId(0),
        path: path.into(),
    }
}

fn r(l1: u32, c1: u32, l2: u32, c2: u32) -> TextRange {
    TextRange::new(Pos::new(l1, c1), Pos::new(l2, c2))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_capability_through_the_manager() {
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[])],
        &[("a.ma", A), ("b.ma", B), ("mock.root", "")],
    );
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    f.open("a.ma", A);
    f.open("b.ma", B);
    f.start("mock-a").await;
    let a = f.doc("a.ma");
    let caller = Some(Caller(1));
    // `greet` after the ✓ on line 2: the mock speaks UTF-16, so its columns
    // differ from Coqo's UTF-8 ones there.
    let at = Pos::new(2, 7);

    // Navigation.
    let def = f.mgr.definition(caller, &a, at).await.unwrap();
    assert_eq!(def.locations.len(), 1, "{def:?}");
    let l = &def.locations[0];
    assert_eq!(l.target, ws_target("a.ma"));
    assert_eq!(l.range, r(1, 3, 1, 8));
    assert_eq!(l.selection, Some(r(1, 3, 1, 8)));
    assert_eq!(l.origin, Some(r(2, 7, 2, 12)));
    assert_eq!(l.server, "mock-a");

    let decl = f.mgr.declaration(caller, &a, at).await.unwrap();
    assert_eq!(decl.locations[0].range, r(1, 3, 1, 8));
    assert_eq!(decl.locations[0].selection, None);
    // Asked at the declaration itself the server has none (as JDT LS,
    // #1074): its definition answers, the place asked at.
    let own = f.mgr.declaration(caller, &a, Pos::new(1, 4)).await.unwrap();
    assert_eq!(own.locations.len(), 1, "{own:?}");
    assert_eq!(own.locations[0].selection, Some(r(1, 3, 1, 8)));

    let ty = f.mgr.type_definition(caller, &a, at).await.unwrap();
    let Target::Virtual {
        scheme,
        binary_name,
        fetchable,
        ..
    } = &ty.locations[0].target
    else {
        panic!("{ty:?}");
    };
    assert_eq!(scheme, "jdt");
    assert_eq!(binary_name.as_deref(), Some("com.acme.greet"));
    assert!(fetchable);
    let virt = f
        .mgr
        .virtual_document(WS, "mock-a", &ty.locations[0].uri)
        .await
        .unwrap();
    assert!(virt.text.starts_with("// decompiled by mock-a"), "{virt:?}");

    let imp = f.mgr.implementation(caller, &a, at).await.unwrap();
    assert_eq!(imp.locations.len(), 2);
    assert!(matches!(
        &imp.locations[0].target,
        Target::Virtual { scheme, binary_name: Some(b), archive: Some(j), fetchable: false, .. }
            if scheme == "jar" && b == "com.acme.greetImpl" && j == "/deps/lib.jar"
    ));
    assert_eq!(imp.locations[1].range, r(2, 7, 2, 12));

    let refs = f.mgr.references(caller, &a, at, true).await.unwrap();
    // a.ma: lines 1, 2, 3 and 4; b.ma: line 1.
    assert_eq!(refs.locations.len(), 5, "{refs:?}");
    assert!(refs.locations.iter().any(|l| l.target == ws_target("b.ma")));
    let refs = f.mgr.references(caller, &a, at, false).await.unwrap();
    assert_eq!(refs.locations.len(), 4);

    let hl = f.mgr.highlights(caller, &a, at).await.unwrap();
    assert_eq!(hl.highlights.len(), 4);
    assert_eq!(hl.highlights[0].kind, HighlightKind::Write);
    assert_eq!(hl.highlights[1].kind, HighlightKind::Read);

    let syms = f.mgr.document_symbols(&a).await.unwrap();
    assert_eq!(syms.symbols.len(), 1);
    assert_eq!(syms.symbols[0].name, "Greeter");
    assert_eq!(syms.symbols[0].kind, SymbolKind::Class);
    assert_eq!(syms.symbols[0].children[0].name, "greet");

    let ws = f
        .mgr
        .workspace_symbols(caller, WS, "gre", 100)
        .await
        .unwrap();
    let names: Vec<&str> = ws.symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Greeter", "greet"]);

    // Type hierarchy.
    let th = f
        .mgr
        .prepare_type_hierarchy(&a, Pos::new(0, 8))
        .await
        .unwrap();
    assert_eq!(th.items[0].name, "Greeter");
    let item = th.items[0].handle.clone();
    let sup = f.mgr.supertypes(WS, &item).await.unwrap();
    assert_eq!(sup.items[0].name, "Base");
    assert_eq!(sup.items[0].kind, SymbolKind::Interface);
    let sub = f.mgr.subtypes(WS, &item).await.unwrap();
    assert_eq!(sub.items[0].name, "Child");
    // Expanding again works off the new item's handle.
    assert_eq!(
        f.mgr
            .supertypes(WS, &sub.items[0].handle)
            .await
            .unwrap()
            .items[0]
            .name,
        "Base"
    );
    // A type item is not a call item.
    let e = f.mgr.incoming_calls(WS, &item).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_STALE_HANDLE);

    // Call hierarchy.
    let ch = f.mgr.prepare_call_hierarchy(&a, at).await.unwrap();
    assert_eq!(ch.items[0].name, "greet");
    assert_eq!(ch.items[0].selection, r(2, 7, 2, 12));
    let inc = f.mgr.incoming_calls(WS, &ch.items[0].handle).await.unwrap();
    assert_eq!(inc.calls[0].item.name, "caller");
    assert_eq!(inc.calls[0].ranges, vec![r(0, 0, 0, 2)]);
    let out = f.mgr.outgoing_calls(WS, &ch.items[0].handle).await.unwrap();
    assert_eq!(out.calls[0].item.name, "callee");

    // Hover, signature help, completion.
    let hover = f.mgr.hover(caller, &a, at).await.unwrap();
    assert_eq!(hover.hovers[0].contents.value, "**greet** (mock-a)");
    assert_eq!(hover.hovers[0].range, Some(r(2, 7, 2, 12)));
    let sig = f.mgr.signature_help(caller, &a, at).await.unwrap();
    let help = sig.help.unwrap();
    assert_eq!(help.active_parameter, Some(1));
    let p = &help.signatures[0].parameters;
    assert_eq!(p[0].label, "a: i32");
    assert_eq!(p[0].span, Some((7, 13)));
    assert_eq!(p[1].span, Some((15, 21)));

    let comp = f.mgr.completion(caller, &a, at, None).await.unwrap();
    assert_eq!(comp.items.len(), 3);
    let beta = comp.items.iter().find(|i| i.label == "beta").unwrap();
    assert_eq!(beta.format, InsertFormat::Snippet);
    assert_eq!(beta.insert, "beta(${1:x})");
    assert_eq!(beta.range, Some(r(2, 7, 2, 12)));
    assert!(
        comp.items
            .iter()
            .find(|i| i.label == "gamma")
            .unwrap()
            .deprecated
    );
    let alpha = comp.items.iter().find(|i| i.label == "alpha").unwrap();
    let resolved = f
        .mgr
        .resolve_completion(WS, alpha.handle.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(resolved.documentation.unwrap().value, "alpha docs");
    assert_eq!(resolved.detail.as_deref(), Some("resolved"));

    // Inlay hints, semantic tokens, diagnostics.
    let hints = f.mgr.inlay_hints(caller, &a, r(0, 0, 5, 0)).await.unwrap();
    assert_eq!(hints.hints.len(), 1);
    assert_eq!(hints.hints[0].label, ": i32");
    assert_eq!(hints.hints[0].kind, Some(InlayHintKind::Type));
    assert_eq!(hints.hints[0].at, Pos::new(3, 10)); // after `héllo`

    let tokens = f.mgr.semantic_tokens(caller, &a, None).await.unwrap();
    let after_tick = tokens
        .tokens
        .iter()
        .find(|t| t.line == 2 && t.kind == "variable" && t.col == 7)
        .expect("greet after the ✓, in UTF-8 columns");
    assert_eq!(after_tick.len, 5);
    let decl_tok = tokens
        .tokens
        .iter()
        .find(|t| t.line == 1 && t.col == 3)
        .unwrap();
    assert_eq!(decl_tok.kind, "function");
    assert_eq!(decl_tok.modifiers, ["declaration"]);
    let ranged = f
        .mgr
        .semantic_tokens(caller, &a, Some(r(3, 0, 3, 5)))
        .await
        .unwrap();
    assert!(ranged.tokens.iter().all(|t| t.line == 3));

    let diags = f.mgr.diagnostics(&a).await.unwrap();
    assert_eq!(diags.diagnostics.len(), 1);
    assert_eq!(diags.diagnostics[0].severity, Some(Severity::Warning));
    assert_eq!(diags.diagnostics[0].range, r(4, 6, 4, 10));

    // Formatting (not applied).
    let fmt = f.mgr.format(&a, None, (4, true), false).await.unwrap();
    assert_eq!(fmt.edits.len(), 1);
    assert_eq!(fmt.edits[0].range, r(4, 10, 4, 13));
    assert!(fmt.applied.is_none());

    // Code actions: the quick fix gets the pushed diagnostic back.
    let actions = f
        .mgr
        .code_actions(caller, &a, r(4, 6, 4, 10), &[])
        .await
        .unwrap();
    let titles: Vec<&str> = actions.actions.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles, ["Uppercase word", "Run mock command", "Fix TODO"]);
    assert!(actions.actions[2].preferred);
    let fix = f
        .mgr
        .apply_code_action(WS, &actions.actions[2].handle)
        .await
        .unwrap();
    assert_eq!(fix.applied.as_ref().unwrap().files, 1);
    assert!(
        std::fs::read_to_string(f.path("a.ma"))
            .unwrap()
            .contains("greet DONE")
    );
    let upper = f
        .mgr
        .apply_code_action(WS, &actions.actions[0].handle)
        .await
        .unwrap();
    assert_eq!(upper.files[0].edits[0].text, "TODO");
    let cmd = f
        .mgr
        .apply_code_action(WS, &actions.actions[1].handle)
        .await
        .unwrap();
    assert_eq!(cmd.applied.as_ref().unwrap().files, 1, "{cmd:?}");
    assert!(
        std::fs::read_to_string(f.path("a.ma"))
            .unwrap()
            .starts_with("// applied\n")
    );

    // Rename, applied through the host.
    let prep = f.mgr.prepare_rename(&a, at).await.unwrap();
    assert_eq!(prep.placeholder.as_deref(), Some("greet"));
    assert_eq!(prep.range, Some(r(2, 7, 2, 12)));
    let renamed = f.mgr.rename(&a, at, "welcome", true).await.unwrap();
    assert_eq!(renamed.files.len(), 2);
    let applied = renamed.applied.unwrap();
    assert_eq!(applied.files, 2, "{applied:?}");
    assert_eq!(
        std::fs::read_to_string(f.path("b.ma")).unwrap(),
        "fn caller\nwelcome\n"
    );

    // workspace/configuration came from the definition's settings.
    let state = f.raw("mock-a", "mock/state", Value::Null).await;
    assert_eq!(
        state["config"],
        json!([{"x": 1, "nested": {"y": 2}}, {"y": 2}])
    );

    // Watched files: the mock registered `**/*.conf`.
    f.wait_log("mock-a", "initialized").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        f.mgr.files_changed(
            WS,
            &[(f.path("app.conf"), true), (f.path("ignored.txt"), true)],
        );
        let log = f.mock_log("mock-a").await;
        if let Some(m) = log
            .iter()
            .find(|m| m["method"] == "workspace/didChangeWatchedFiles")
        {
            let changes = m["params"]["changes"].as_array().unwrap();
            assert_eq!(changes.len(), 1);
            assert!(changes[0]["uri"].as_str().unwrap().ends_with("app.conf"));
            break;
        }
        assert!(Instant::now() < deadline, "no didChangeWatchedFiles");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Events: state, progress, the message, diagnostics.
    let mut seen = (false, false, false, false);
    let deadline = Instant::now() + Duration::from_secs(10);
    while seen != (true, true, true, true) {
        let ev = tokio::time::timeout_at(deadline.into(), events.next())
            .await
            .expect("events")
            .unwrap()
            .unwrap()
            .event;
        match ev {
            LspEvent::State {
                state: ServerState::Ready,
                ..
            } => seen.0 = true,
            LspEvent::Progress {
                done: true,
                progress,
                ..
            } if progress.title == "Indexing" => {
                seen.1 = true;
            }
            LspEvent::Message {
                level: MessageLevel::Info,
                text,
                ..
            } if text == "mock-a ready" => {
                seen.2 = true;
            }
            LspEvent::Diagnostics(d) if !d.diagnostics.is_empty() => {
                assert_eq!(d.target, ws_target("a.ma"));
                seen.3 = true;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crashed_server_restarts_with_backoff_and_gets_the_buffers_again() {
    let f = Fixture::new(vec![mock_def("mock-a", "ma", &[])], &[("a.ma", "one\n")]);
    f.open("a.ma", "one\n");
    f.start("mock-a").await;
    let first = f.mgr.pid_of(WS, "mock-a", &f.root).unwrap();
    f.mgr
        .change_doc(WS, &f.path("a.ma"), &[TextEdit::insert(4, "two\n")], 1)
        .unwrap();
    assert_eq!(f.mock_text("mock-a", "a.ma").await["text"], "one\ntwo\n");

    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    // Unsaved edits, then the edit that crashes it.
    f.mgr
        .change_doc(WS, &f.path("a.ma"), &[TextEdit::insert(0, "é ")], 2)
        .unwrap();
    f.mgr
        .change_doc(WS, &f.path("a.ma"), &[TextEdit::insert(0, "CRASH_NOW ")], 3)
        .unwrap();
    let crashed_at = Instant::now();
    let mut restarting = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("a restart")
            .unwrap()
            .unwrap()
            .event;
        if let LspEvent::State {
            state,
            restarts,
            message,
            ..
        } = ev
        {
            if state == ServerState::Restarting {
                restarting = true;
                assert!(message.unwrap().contains("exit code 3"));
            }
            if state == ServerState::Ready && restarting {
                assert_eq!(restarts, 1);
                break;
            }
        }
    }
    let waited = crashed_at.elapsed();
    assert!(waited >= Duration::from_millis(50), "backoff: {waited:?}");
    let second = f.mgr.pid_of(WS, "mock-a", &f.root).unwrap();
    assert_ne!(first, second);
    // The new process has the live text, unsaved edits included.
    let text = f.mock_text("mock-a", "a.ma").await;
    assert_eq!(text["text"], "CRASH_NOW é one\ntwo\n");
    assert_eq!(
        f.mgr.doc_text(WS, &f.path("a.ma")).unwrap(),
        "CRASH_NOW é one\ntwo\n"
    );
    // And it keeps syncing.
    f.mgr
        .change_doc(WS, &f.path("a.ma"), &[TextEdit::delete(0..10)], 4)
        .unwrap();
    assert_eq!(f.mock_text("mock-a", "a.ma").await["text"], "é one\ntwo\n");
    let info = f.mgr.servers(WS).await;
    assert_eq!(info[0].instances[0].restarts, 1);
}

/// #625: a server that can't run at all (its `#!/usr/bin/env node` finds
/// no Node.js) crashes until the supervisor gives up. It stays listed as
/// Failed, with what it said, instead of vanishing (which showed its
/// language as sleeping, with nothing said); starting it again starts it
/// afresh.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_keeps_crashing_stays_failed_and_says_why() {
    use coqo_lsp_client::registry::{ConfigContext, Launch, Said};
    fn no_node(_: &ServerDef, _: &Path, _: &ConfigContext<'_>) -> Result<Launch, String> {
        Ok(Launch {
            program: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".into(),
                "echo \"/usr/bin/env: 'node': No such file or directory\" >&2; exit 127".into(),
            ],
            env: Vec::new(),
        })
    }
    fn notice(said: &Said<'_>) -> Option<Option<String>> {
        match said {
            Said::Stderr(line) if line.contains("'node'") => Some(Some("needs Node.js".into())),
            _ => None,
        }
    }
    let def = mock_def("mock-a", "ma", &[]).launch(no_node).notice(notice);
    let f = Fixture::new(vec![def], &[("a.ma", A)]);
    f.open("a.ma", A);
    f.mgr.start(WS, "mock-a").await.unwrap();
    // Failed, with its notice (its stderr is read beside the restarts).
    let deadline = Instant::now() + Duration::from_secs(20);
    let info = loop {
        let info = f.mgr.mgr_info().await;
        if info
            .instances
            .iter()
            .any(|i| i.state == ServerState::Failed && i.notice.is_some())
        {
            break info;
        }
        assert!(
            Instant::now() < deadline,
            "never listed as Failed with its notice: {info:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(info.enabled);
    assert_eq!(info.instances.len(), 1, "{info:?}");
    let failed = &info.instances[0];
    assert!(
        failed
            .message
            .as_deref()
            .is_some_and(|m| m.contains("kept crashing")),
        "{failed:?}"
    );
    assert_eq!(failed.notice.as_deref(), Some("needs Node.js"));

    // Started again: a new instance, which runs (and fails) afresh.
    f.mgr.start(WS, "mock-a").await.unwrap();
    let again = f.mgr.mgr_info().await;
    assert_eq!(again.instances.len(), 1);
    assert_ne!(again.instances[0].state, ServerState::Failed, "{again:?}");
}

/// A server that exits before `initialize` answers says its exit code and
/// last meaningful stderr line, not just that it exited (#818).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_exits_during_initialize_says_why() {
    use coqo_lsp_client::registry::{ConfigContext, Launch};
    fn expired(_: &ServerDef, _: &Path, _: &ConfigContext<'_>) -> Result<Launch, String> {
        Ok(Launch {
            program: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".into(),
                "echo 'This build of the server has expired.' >&2; echo 'IJ_JAVA_OPTIONS=-Xmx1g' >&2; exit 7"
                    .into(),
            ],
            env: Vec::new(),
        })
    }
    let def = mock_def("mock-a", "ma", &[]).launch(expired);
    let f = Fixture::new(vec![def], &[("a.ma", A)]);
    f.open("a.ma", A);
    f.mgr.start(WS, "mock-a").await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let info = f.mgr.mgr_info().await;
        let said = info.instances.iter().find_map(|i| i.message.clone());
        if let Some(m) = said
            && m.contains("This build of the server has expired.")
        {
            assert!(m.contains("exit code 7"), "{m}");
            assert!(!m.contains("IJ_JAVA_OPTIONS"), "{m}");
            break;
        }
        assert!(Instant::now() < deadline, "never said why: {info:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A small deterministic generator.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n.max(1)
    }
}

fn boundary(text: &str, mut i: usize) -> usize {
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Once the manager shuts down, nothing starts again: a start that races the
/// shutdown (the bolt applying a settings change as the daemon exits) can't
/// leave a server running past it (#557).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_starts_once_the_manager_shuts_down() {
    let f = Fixture::new(
        vec![mock_def("a", "ma", &[]), mock_def("b", "mb", &[])],
        &[("mock.root", "")],
    );
    f.start("a").await;
    f.mgr.shutdown().await;
    assert!(!f.mgr.is_enabled(WS, "a"));
    let e = f.mgr.start(WS, "b").await.unwrap_err();
    assert_eq!(e.code, codes::LSP_NOT_RUNNING, "{}", e.message);
    assert!(!f.mgr.is_enabled(WS, "b"));
    assert!(f.mgr.start(WS, "a").await.is_err());
    assert!(!f.mgr.is_enabled(WS, "a"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn incremental_sync_stays_exact_after_many_edits() {
    let start = "fn main() {\n    let x = \"héllo wörld 𝄞\";\n}\n";
    let f = Fixture::new(
        vec![
            mock_def("utf16", "ma", &[]),
            mock_def("utf8", "mb", &["--encoding", "utf-8"]),
            mock_def("full", "mc", &["--sync", "full"]),
        ],
        &[
            ("a.ma", start),
            ("b.mb", start),
            ("c.mc", start),
            ("mock.root", ""),
        ],
    );
    for n in ["a.ma", "b.mb", "c.mc"] {
        f.open(n, start);
    }
    for s in ["utf16", "utf8", "full"] {
        f.start(s).await;
    }
    let pieces = ["a", "é", "𝄞", "\n", "\r\n", "  ", "ünï", "✓x", ""];
    let mut text = start.to_owned();
    let mut rng = Lcg(47);
    for rev in 1..=400u64 {
        // One change of up to three sorted, non-overlapping edits.
        let mut cuts: Vec<usize> = (0..rng.next(3) + 1)
            .map(|_| boundary(&text, rng.next(text.len() + 1)))
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut edits = Vec::new();
        let mut prev = 0;
        for c in cuts {
            if c < prev {
                continue;
            }
            let end = boundary(&text, (c + rng.next(4)).min(text.len()));
            let end = end.max(c);
            edits.push(TextEdit::new(c..end, pieces[rng.next(pieces.len())]));
            prev = end;
        }
        for e in edits.iter().rev() {
            text.replace_range(e.start..e.end, &e.text);
        }
        for n in ["a.ma", "b.mb", "c.mc"] {
            f.mgr.change_doc(WS, &f.path(n), &edits, rev).unwrap();
        }
    }
    for (server, n) in [("utf16", "a.ma"), ("utf8", "b.mb"), ("full", "c.mc")] {
        assert_eq!(f.mgr.doc_text(WS, &f.path(n)).unwrap(), text);
        let got = f.mock_text(server, n).await;
        assert_eq!(got["text"], text, "{server} drifted");
        assert_eq!(got["version"], 401, "{server}");
    }
    // Incremental servers got ranged changes, the full one whole texts.
    let log = f.mock_log("utf16").await;
    let change = log
        .iter()
        .find(|m| m["method"] == "textDocument/didChange")
        .unwrap();
    assert!(change["params"]["contentChanges"][0].get("range").is_some());
    let log = f.mock_log("full").await;
    let change = log
        .iter()
        .find(|m| m["method"] == "textDocument/didChange")
        .unwrap();
    assert!(change["params"]["contentChanges"][0].get("range").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_servers_in_one_workspace_are_routed_by_file_pattern() {
    let f = Fixture::new(
        vec![
            mock_def("java-ish", "ma", &[]),
            mock_def("kotlin-ish", "mb", &["--encoding", "utf-8"]),
            // A second server for `.ma` files too: answers are merged.
            mock_def("lint-ish", "ma", &[]),
        ],
        &[
            ("A.ma", "greet\n"),
            ("B.mb", "greet ✓ greet\n"),
            ("mock.root", ""),
        ],
    );
    f.open("A.ma", "greet\n");
    f.open("B.mb", "greet ✓ greet\n");
    for s in ["java-ish", "kotlin-ish", "lint-ish"] {
        f.start(s).await;
    }
    let caller = Some(Caller(9));
    let ha = f
        .mgr
        .hover(caller, &f.doc("A.ma"), Pos::new(0, 1))
        .await
        .unwrap();
    let mut servers: Vec<&str> = ha.hovers.iter().map(|h| h.server.as_str()).collect();
    servers.sort_unstable();
    assert_eq!(servers, ["java-ish", "lint-ish"]);
    let hb = f
        .mgr
        .hover(caller, &f.doc("B.mb"), Pos::new(0, 11))
        .await
        .unwrap();
    assert_eq!(hb.hovers.len(), 1);
    assert_eq!(hb.hovers[0].server, "kotlin-ish");
    // UTF-8 server: no conversion, and the column is right.
    assert_eq!(hb.hovers[0].range, Some(r(0, 10, 0, 15)));

    // Each server only ever saw its own files.
    let opened = |log: Vec<Value>| -> Vec<String> {
        log.iter()
            .filter(|m| m["method"] == "textDocument/didOpen")
            .map(|m| {
                let uri = m["params"]["textDocument"]["uri"].as_str().unwrap();
                uri.rsplit('/').next().unwrap().to_owned()
            })
            .collect()
    };
    assert_eq!(opened(f.mock_log("java-ish").await), ["A.ma"]);
    assert_eq!(opened(f.mock_log("lint-ish").await), ["A.ma"]);
    assert_eq!(opened(f.mock_log("kotlin-ish").await), ["B.mb"]);

    // Both `.ma` servers answer the same definition: merged to one.
    let def = f
        .mgr
        .definition(caller, &f.doc("A.ma"), Pos::new(0, 1))
        .await
        .unwrap();
    assert_eq!(def.locations.len(), 1, "{def:?}");
    // Workspace symbols ask every server.
    let syms = f.mgr.workspace_symbols(caller, WS, "", 100).await;
    assert!(syms.unwrap().problems.is_empty());

    // A server stopped is no longer asked; the other still is.
    f.mgr.stop(WS, "lint-ish").await.unwrap();
    let ha = f
        .mgr
        .hover(caller, &f.doc("A.ma"), Pos::new(0, 1))
        .await
        .unwrap();
    assert_eq!(ha.hovers.len(), 1);
    f.mgr.stop(WS, "java-ish").await.unwrap();
    let e = f
        .mgr
        .hover(caller, &f.doc("A.ma"), Pos::new(0, 1))
        .await
        .unwrap_err();
    assert_eq!(e.code, codes::LSP_NOT_RUNNING);
    assert_eq!(e.data.unwrap()["servers"], json!(["java-ish", "lint-ish"]));
    // A file no server knows.
    let e = f
        .mgr
        .hover(caller, &f.doc("mock.root"), Pos::new(0, 0))
        .await
        .unwrap_err();
    assert_eq!(e.code, codes::LSP_NO_SERVER);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_newer_request_cancels_the_stale_one() {
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[])],
        &[("a.ma", "slow greet\n"), ("mock.root", "")],
    );
    f.open("a.ma", "slow greet\n");
    f.start("mock-a").await;
    let mgr = Arc::clone(&f.mgr);
    let doc = f.doc("a.ma");
    let stale = tokio::spawn(async move { mgr.hover(Some(Caller(1)), &doc, Pos::new(0, 1)).await });
    // The slow hover is in flight in the server.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f
        .mock_log("mock-a")
        .await
        .iter()
        .any(|m| m["method"] == "textDocument/hover")
    {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Another caller's request does not cancel it; the same caller's does.
    let other = f
        .mgr
        .hover(Some(Caller(2)), &f.doc("a.ma"), Pos::new(0, 7))
        .await
        .unwrap();
    assert_eq!(other.hovers.len(), 1);
    assert!(!stale.is_finished());
    let fresh = f
        .mgr
        .hover(Some(Caller(1)), &f.doc("a.ma"), Pos::new(0, 7))
        .await
        .unwrap();
    assert_eq!(fresh.hovers[0].contents.value, "**greet** (mock-a)");
    let e = stale.await.unwrap().unwrap_err();
    assert_eq!(e.code, codes::LSP_CANCELLED);
    // The server was told.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let state = f.raw("mock-a", "mock/state", Value::Null).await;
        let hover_id = state["log"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["method"] == "textDocument/hover")
            .unwrap()["id"]
            .clone();
        if state["cancelled"].as_array().unwrap().contains(&hover_id) {
            break;
        }
        assert!(Instant::now() < deadline, "no $/cancelRequest: {state}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A definition answered as the whole member, Javadoc first and no name
/// (JDT LS, when it has just downloaded a jar's sources), lands on the
/// name (#966).
#[tokio::test]
async fn a_whole_member_definition_lands_on_its_name() {
    let text = "/**\n * Says hi.\n */\nfn hello\nhello\n";
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &["--whole-member"])],
        &[("a.ma", text), ("mock.root", "")],
    );
    f.open("a.ma", text);
    f.start("mock-a").await;
    let r = f
        .mgr
        .definition(None, &f.doc("a.ma"), Pos::new(4, 2))
        .await
        .unwrap();
    let l = &r.locations[0];
    assert_eq!(
        l.range.start,
        Pos::new(0, 0),
        "the mock's whole member: {l:?}"
    );
    assert_eq!(
        l.selection,
        Some(TextRange::new(Pos::new(3, 3), Pos::new(3, 8))),
        "{l:?}"
    );
}

/// A definition answered as a class in a jar with no place in it (JDT
/// LS, when it attaches the jar's sources while it answers) is asked for
/// again, and lands on the declaration, not on line 1 (#1044). A placed
/// answer is asked for once.
#[tokio::test]
async fn a_class_without_a_place_is_asked_for_again() {
    let text = "fn hello\nhello\n";
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &["--attaching"])],
        &[("a.ma", text), ("mock.root", "")],
    );
    f.open("a.ma", text);
    f.start("mock-a").await;
    let asked = |state: &Value| {
        state["log"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["method"] == "textDocument/definition")
            .count()
    };
    let r = f
        .mgr
        .definition(None, &f.doc("a.ma"), Pos::new(1, 2))
        .await
        .unwrap();
    let l = &r.locations[0];
    assert!(matches!(l.target, Target::Virtual { .. }), "{l:?}");
    assert_eq!(
        l.range,
        TextRange::new(Pos::new(2, 6), Pos::new(2, 11)),
        "the declaration, not the top of the class: {l:?}"
    );
    assert_eq!(asked(&f.raw("mock-a", "mock/state", Value::Null).await), 2);
    // Now that the mock places it: one request.
    let r = f
        .mgr
        .definition(None, &f.doc("a.ma"), Pos::new(1, 2))
        .await
        .unwrap();
    assert_eq!(r.locations[0].range.start, Pos::new(2, 6));
    assert_eq!(asked(&f.raw("mock-a", "mock/state", Value::Null).await), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn definition_adds_under_five_milliseconds_to_the_server() {
    let text = "fn greet\ngreet\n".repeat(200);
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[])],
        &[("a.ma", &text), ("mock.root", "")],
    );
    f.open("a.ma", &text);
    f.start("mock-a").await;
    let doc = f.doc("a.ma");
    let at = Pos::new(301, 2);
    let server = f.mgr.server_for(WS, "mock-a", &f.root).unwrap();
    let uri = url::Url::from_file_path(f.path("a.ma"))
        .unwrap()
        .to_string();
    let params = json!({"textDocument": {"uri": uri}, "position": {"line": 301, "character": 2}});
    for _ in 0..20 {
        f.mgr.definition(Some(Caller(1)), &doc, at).await.unwrap();
        server
            .request("textDocument/definition", params.clone())
            .await
            .unwrap();
    }
    let n = 200;
    let mut raw = Vec::with_capacity(n);
    let mut full = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        server
            .request("textDocument/definition", params.clone())
            .await
            .unwrap();
        raw.push(t.elapsed());
        let t = Instant::now();
        let r = f.mgr.definition(Some(Caller(1)), &doc, at).await.unwrap();
        full.push(t.elapsed());
        assert_eq!(r.locations.len(), 1);
    }
    raw.sort();
    full.sort();
    let (raw_p50, full_p50) = (raw[n / 2], full[n / 2]);
    let (raw_p95, full_p95) = (raw[n * 95 / 100], full[n * 95 / 100]);
    println!(
        "definition: server p50 {raw_p50:?} p95 {raw_p95:?}; through the manager p50 {full_p50:?} p95 {full_p95:?}; overhead p50 {:?}",
        full_p50.saturating_sub(raw_p50)
    );
    assert!(
        full_p50.saturating_sub(raw_p50) < Duration::from_millis(5),
        "overhead p50 {:?}",
        full_p50.saturating_sub(raw_p50)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_command_is_a_state_not_a_crash() {
    let def = ServerDef::new(
        "ghost",
        "Ghost",
        "coqo-no-such-server",
        vec![DocumentFilter::new("mock", &["*.ma"])],
    );
    let f = Fixture::new(vec![def], &[("a.ma", "x\n")]);
    let e = f.mgr.start(WS, "ghost").await.unwrap_err();
    assert_eq!(e.code, codes::LSP_SERVER_MISSING);
    assert_eq!(e.data.as_ref().unwrap()["server"], "ghost");
    let info = f.mgr.servers(WS).await;
    assert_eq!(info[0].command.source, None);
    assert_eq!(info[0].command.tried, ["coqo-no-such-server on PATH"]);

    // Found on PATH, it reports where it came from.
    let f = Fixture::new(vec![mock_def("mock-a", "ma", &[])], &[("a.ma", "x\n")]);
    let info = f.mgr.servers(WS).await;
    assert_eq!(info[0].command.source, Some(CommandSource::Path));
    assert!(!info[0].enabled);
    f.start("mock-a").await;
    let info = f.mgr.mgr_info().await;
    assert!(info.enabled);
}

/// Idle time the tests move by hand: the background timer is set so far
/// out that it never fires, and the tests sweep with their own clock.
const IDLE: Duration = Duration::from_secs(3600);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_server_shuts_down_and_starts_again_for_a_file() {
    let mut cfg = config(vec![mock_def("mock-a", "ma", &[])]);
    cfg.idle_after = Some(IDLE);
    let f = Fixture::with(cfg, &[("a.ma", "x\n"), ("mock.root", "")]);
    f.open("a.ma", "x\n");
    f.start("mock-a").await;
    // Busy while the buffer is open, however long it has been.
    let t0 = Instant::now();
    f.mgr.reap_idle_at(t0 + IDLE * 2).await;
    assert!(f.mgr.pid_of(WS, "mock-a", &f.root).is_some());
    f.mgr.close_doc(WS, &f.path("a.ma"));
    // The first sweep starts the idle clock; the server is not yet old enough.
    f.mgr.reap_idle_at(t0 + IDLE * 3).await;
    assert!(!f.mgr.mgr_info().await.instances.is_empty());
    f.mgr
        .reap_idle_at(t0 + IDLE * 4 + Duration::from_secs(1))
        .await;
    assert!(f.mgr.mgr_info().await.instances.is_empty());
    let info = f.mgr.mgr_info().await;
    assert!(info.enabled, "idle is not off");
    f.open("a.ma", "y\n");
    f.wait_state("mock-a", ServerState::Ready).await;
    assert_eq!(f.mock_text("mock-a", "a.ma").await["text"], "y\n");
}

/// Released while nothing is attached (#1111): every server stops, even
/// with a buffer open, and the next request starts it again with the
/// buffer's text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn released_servers_stop_and_start_again_on_the_next_request() {
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[])],
        &[("a.ma", A), ("mock.root", "")],
    );
    f.open("a.ma", A);
    f.start("mock-a").await;
    assert!(f.mgr.pid_of(WS, "mock-a", &f.root).is_some());

    f.mgr.release().await;
    let info = f.mgr.mgr_info().await;
    assert!(info.instances.is_empty(), "{info:?}");
    assert!(info.enabled, "released, not turned off");
    assert!(f.mgr.pid_of(WS, "mock-a", &f.root).is_none());

    let th = f
        .mgr
        .prepare_type_hierarchy(&f.doc("a.ma"), Pos::new(0, 8))
        .await
        .unwrap();
    assert!(!th.items.is_empty());
    assert!(f.mgr.pid_of(WS, "mock-a", &f.root).is_some());
    assert_eq!(f.mock_text("mock-a", "a.ma").await["text"], A);
}

/// A root added to the workspace later (coqod sets the roots again): a
/// document already open in it, outside every root until then, is served.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_root_added_later_serves_the_documents_open_in_it() {
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[])],
        &[("a.ma", "x\n"), ("mock.root", "")],
    );
    f.open("a.ma", "x\n");
    f.start("mock-a").await;
    let other = tempfile::tempdir().unwrap();
    let other_root = std::fs::canonicalize(other.path()).unwrap();
    std::fs::write(other_root.join("mock.root"), "").unwrap();
    f.mgr.open_doc(WS, &other_root.join("b.ma"), "fn b\n", 0);
    assert!(f.mgr.pid_of(WS, "mock-a", &other_root).is_none());

    f.mgr.set_workspace(
        WS,
        vec![(RootId(0), f.root.clone()), (RootId(1), other_root.clone())],
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while f.mgr.pid_of(WS, "mock-a", &other_root).is_none() {
        assert!(Instant::now() < deadline, "b.ma's root got no server");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Closing a workspace forgets it at once and stops its servers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_workspace_stops_its_servers() {
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[])],
        &[("a.ma", "x\n"), ("mock.root", "")],
    );
    f.open("a.ma", "x\n");
    f.start("mock-a").await;
    let closing = f.mgr.close_workspace(WS);
    // Forgotten before the future runs.
    assert!(!f.mgr.is_enabled(WS, "mock-a"));
    assert_eq!(f.mgr.doc_rev(WS, &f.path("a.ma")), None);
    assert!(f.mgr.pid_of(WS, "mock-a", &f.root).is_none());
    closing.await;
    let info = f.mgr.mgr_info().await;
    assert!(!info.enabled && info.instances.is_empty(), "{info:?}");
}

/// The `workspace/didChangeWorkspaceFolders` notifications `server` got.
async fn folder_changes(f: &Fixture, server: &str) -> Vec<Value> {
    f.mock_log(server)
        .await
        .into_iter()
        .filter(|m| m["method"] == "workspace/didChangeWorkspaceFolders")
        .map(|m| m["params"]["event"].clone())
        .collect()
}

/// #867: a root added to the workspace, then removed, is told to the
/// running servers that take folder changes, and only to them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_servers_hear_of_roots_added_and_removed() {
    let f = Fixture::new(
        vec![
            mock_def("mock-a", "ma", &["--folder-changes"]),
            mock_def("mock-b", "mb", &[]),
        ],
        &[("a.ma", "x\n"), ("a.mb", "x\n"), ("mock.root", "")],
    );
    f.open("a.ma", "x\n");
    f.open("a.mb", "x\n");
    f.start("mock-a").await;
    f.start("mock-b").await;
    let other = tempfile::tempdir().unwrap();
    let other_root = std::fs::canonicalize(other.path()).unwrap();
    let folder = json!({
        "uri": url::Url::from_file_path(&other_root).unwrap().to_string(),
        "name": other_root.file_name().unwrap().to_string_lossy(),
    });
    let both = vec![(RootId(0), f.root.clone()), (RootId(1), other_root.clone())];

    f.mgr.set_workspace(WS, both.clone());
    // The same roots again: nothing changed, nothing is said.
    f.mgr.set_workspace(WS, both);
    f.mgr.set_workspace(WS, vec![(RootId(0), f.root.clone())]);
    let deadline = Instant::now() + Duration::from_secs(10);
    let changes = loop {
        let changes = folder_changes(&f, "mock-a").await;
        if changes.len() >= 2 {
            break changes;
        }
        assert!(Instant::now() < deadline, "mock-a was told {changes:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        changes,
        vec![
            json!({"added": [folder.clone()], "removed": []}),
            json!({"added": [], "removed": [folder]}),
        ]
    );
    // Sent before the request that reads the log, on the same connection.
    assert_eq!(folder_changes(&f, "mock-b").await, Vec::<Value>::new());
}

/// #867: removing a workspace root stops the servers of its projects at
/// once (not at the idle sweep); the other roots' servers keep running.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_a_root_stops_the_servers_of_its_projects() {
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[])],
        &[("a.ma", "x\n"), ("mock.root", "")],
    );
    let other = tempfile::tempdir().unwrap();
    let other_root = std::fs::canonicalize(other.path()).unwrap();
    std::fs::write(other_root.join("mock.root"), "").unwrap();
    f.mgr.set_workspace(
        WS,
        vec![(RootId(0), f.root.clone()), (RootId(1), other_root.clone())],
    );
    f.open("a.ma", "x\n");
    f.mgr.open_doc(WS, &other_root.join("b.ma"), "fn b\n", 0);
    f.start("mock-a").await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while f.mgr.server_for(WS, "mock-a", &other_root).is_none() {
        assert!(Instant::now() < deadline, "b.ma's root got no server");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;

    f.mgr.set_workspace(WS, vec![(RootId(0), f.root.clone())]);
    assert!(f.mgr.pid_of(WS, "mock-a", &other_root).is_none());
    let gone = other_root.display().to_string();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("the removed root's server stops")
            .unwrap()
            .unwrap()
            .event;
        if let LspEvent::State { root, state, .. } = ev
            && root == gone
            && state == ServerState::Stopped
        {
            break;
        }
    }
    let info = f.mgr.mgr_info().await;
    assert!(info.enabled, "{info:?}");
    let roots: Vec<&str> = info.instances.iter().map(|i| i.root.as_str()).collect();
    assert_eq!(roots, vec![f.root.display().to_string()]);
    assert!(f.mgr.pid_of(WS, "mock-a", &f.root).is_some());
}

/// A host whose `command_override` holds the first call until the test
/// lets it go: a start caught halfway.
#[derive(Debug)]
struct HeldHost {
    disk: Arc<DiskHost>,
    held: std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

impl coqo_lsp_client::LspHost for HeldHost {
    fn command_override(&self, server: &str) -> Option<String> {
        let held = self.held.lock().unwrap().take();
        if let Some((asked, go)) = held {
            asked.send(()).unwrap();
            go.recv().unwrap();
        }
        self.disk.command_override(server)
    }

    fn apply_edits(
        &self,
        workspace: &str,
        edits: Vec<coqo_lsp_client::HostEdit>,
    ) -> coqo_lsp_client::BoxFuture<coqo_protocol::methods::lsp::Applied> {
        self.disk.apply_edits(workspace, edits)
    }
}

/// #867: a start still deciding when its workspace closes (a bolt's
/// settings change, an install finishing) enables nothing and starts
/// nothing, even once the workspace has opened again: what runs there is
/// decided afresh.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_caught_by_a_close_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::write(root.join("mock.root"), "").unwrap();
    let (asked_tx, asked) = std::sync::mpsc::channel();
    let (go, go_rx) = std::sync::mpsc::channel();
    let host = Arc::new(HeldHost {
        disk: DiskHost::new(),
        held: std::sync::Mutex::new(Some((asked_tx, go_rx))),
    });
    let mgr = LspManager::new(config(vec![mock_def("mock-a", "ma", &[])]), host);
    let roots = vec![(RootId(0), root.clone())];
    mgr.set_workspace(WS, roots.clone());
    mgr.open_doc(WS, &root.join("a.ma"), "x\n", 0);

    let starting = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.start(WS, "mock-a").await }
    });
    tokio::task::spawn_blocking(move || asked.recv().unwrap())
        .await
        .unwrap();
    mgr.close_workspace(WS).await;
    mgr.set_workspace(WS, roots);
    go.send(()).unwrap();

    let e = starting.await.unwrap().unwrap_err();
    assert_eq!(e.code, codes::UNKNOWN_WORKSPACE, "{e:?}");
    assert!(!mgr.is_enabled(WS, "mock-a"));
    assert!(mgr.pid_of(WS, "mock-a", &root).is_none());
    let info = mgr.mgr_info().await;
    assert!(!info.enabled && info.instances.is_empty(), "{info:?}");
    // The workspace as it is now starts normally.
    mgr.start(WS, "mock-a").await.unwrap();
    assert!(mgr.is_enabled(WS, "mock-a"));
}

/// #477: a handle made by one process is stale after any restart. The
/// instance is dropped on stop and idle shutdown, so its own count of
/// processes would start over and match the old handle again.
async fn assert_stale(f: &Fixture, handle: &str) {
    let e = f.mgr.supertypes(WS, handle).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_STALE_HANDLE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hierarchy_handle_is_stale_after_an_explicit_stop_and_start() {
    let f = Fixture::new(vec![mock_def("mock-a", "ma", &[])], &[("a.ma", A)]);
    f.open("a.ma", A);
    f.start("mock-a").await;
    let th = f
        .mgr
        .prepare_type_hierarchy(&f.doc("a.ma"), Pos::new(0, 8))
        .await
        .unwrap();
    let handle = th.items[0].handle.clone();
    f.mgr.supertypes(WS, &handle).await.unwrap();
    f.mgr.stop(WS, "mock-a").await.unwrap();
    f.start("mock-a").await;
    assert_stale(&f, &handle).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hierarchy_handle_is_stale_after_a_crash_restart() {
    let f = Fixture::new(vec![mock_def("mock-a", "ma", &[])], &[("a.ma", A)]);
    f.open("a.ma", A);
    f.start("mock-a").await;
    let th = f
        .mgr
        .prepare_type_hierarchy(&f.doc("a.ma"), Pos::new(0, 8))
        .await
        .unwrap();
    let handle = th.items[0].handle.clone();
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    f.mgr
        .change_doc(WS, &f.path("a.ma"), &[TextEdit::insert(0, "CRASH_NOW ")], 1)
        .unwrap();
    let mut restarting = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("a restart")
            .unwrap()
            .unwrap()
            .event;
        if let LspEvent::State { state, .. } = ev {
            restarting |= state == ServerState::Restarting;
            if restarting && state == ServerState::Ready {
                break;
            }
        }
    }
    assert_stale(&f, &handle).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hierarchy_handle_is_stale_after_an_idle_shutdown_restart() {
    let mut cfg = config(vec![mock_def("mock-a", "ma", &[])]);
    cfg.idle_after = Some(IDLE);
    let f = Fixture::with(cfg, &[("a.ma", A), ("mock.root", "")]);
    f.open("a.ma", A);
    f.start("mock-a").await;
    let th = f
        .mgr
        .prepare_type_hierarchy(&f.doc("a.ma"), Pos::new(0, 8))
        .await
        .unwrap();
    let handle = th.items[0].handle.clone();
    f.mgr.close_doc(WS, &f.path("a.ma"));
    let t0 = Instant::now();
    f.mgr.reap_idle_at(t0).await;
    f.mgr.reap_idle_at(t0 + IDLE + Duration::from_secs(1)).await;
    assert!(f.mgr.mgr_info().await.instances.is_empty());
    f.open("a.ma", A);
    f.wait_state("mock-a", ServerState::Ready).await;
    assert_stale(&f, &handle).await;
}

trait InfoExt {
    async fn mgr_info(&self) -> coqo_protocol::methods::lsp::ServerInfo;
}

impl InfoExt for Arc<LspManager> {
    async fn mgr_info(&self) -> coqo_protocol::methods::lsp::ServerInfo {
        self.servers(WS).await.remove(0)
    }
}

/// A definition's options and configure function (#453): the options as
/// the host has them, the project root and the data folder reach the
/// server as `initializationOptions` and `workspace/configuration`
/// answers, and a restart picks up a changed option.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_instance_configuration_reaches_the_server() {
    use coqo_lsp_client::registry::{ConfigContext, Configured, OptionKind, ServerOption};
    fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
        let x = cx.str("x").unwrap_or("default").to_owned();
        let state = cx.data_dir.unwrap().join(cx.root.file_name().unwrap());
        let cfg = json!({"x": x, "nested": {"y": state.display().to_string()}});
        Configured {
            init_options: Some(cfg.clone()),
            settings: json!({"mock": cfg}),
        }
    }
    let def = mock_def("mock-a", "ma", &[])
        .options(vec![ServerOption::new(
            "x",
            "X",
            OptionKind::String(String::new()),
            "",
        )])
        .configure(configure);
    let mut cfg = config(vec![def]);
    cfg.data_dir = Some(PathBuf::from("/coqo-data"));
    let host = DiskHost::new();
    host.set_option("mock-a", "x", json!("from settings"));
    let f = Fixture::with_host(cfg, &[("a.ma", A)], Arc::clone(&host));
    f.open("a.ma", A);
    f.start("mock-a").await;
    let y = format!(
        "/coqo-data/{}",
        f.root.file_name().unwrap().to_string_lossy()
    );
    let want = json!({"x": "from settings", "nested": {"y": y}});
    let deadline = Instant::now() + Duration::from_secs(10);
    let state = loop {
        let state = f.raw("mock-a", "mock/state", Value::Null).await;
        if !state["config"].is_null() {
            break state;
        }
        assert!(
            Instant::now() < deadline,
            "no workspace/configuration: {state}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(state["init_options"], want);
    assert_eq!(state["config"], json!([want, {"y": y}]));

    // A changed option applies when the server starts again.
    host.set_option("mock-a", "x", json!("changed"));
    f.mgr.stop(WS, "mock-a").await.unwrap();
    f.start("mock-a").await;
    let state = f.raw("mock-a", "mock/state", Value::Null).await;
    assert_eq!(state["init_options"]["x"], "changed");
}

/// A formatter the project brings (Prettier, #49) wins over the server's
/// own formatting, from the project's `node_modules/.bin`; without it, or
/// switched off, the server formats. A failing formatter fails the route.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_projects_formatter_wins_over_the_servers() {
    use std::os::unix::fs::PermissionsExt;

    use coqo_lsp_client::registry::{ExternalFormatter, OptionKind, ServerOption};
    let def = mock_def("mock-a", "ma", &[])
        .options(vec![ServerOption::new(
            "fmt",
            "Fmt",
            OptionKind::Boolean(true),
            "",
        )])
        .formatter(
            ExternalFormatter::new(
                "fake-prettier",
                "node_modules/.bin/prettier",
                &["--stdin-filepath", "{path}"],
                &["*.ma"],
            )
            .option("fmt"),
        );
    let host = DiskHost::new();
    let f = Fixture::with_host(
        config(vec![def]),
        &[("a.ma", "x  \ny\n")],
        Arc::clone(&host),
    );
    f.open("a.ma", "x  \ny\n");
    f.start("mock-a").await;
    let a = f.doc("a.ma");

    // No Prettier in the project: the server formats.
    let fmt = f.mgr.format(&a, None, (4, true), false).await.unwrap();
    assert_eq!(fmt.server.as_deref(), Some("mock-a"));

    // The project's: it upper-cases, and is told the file's path.
    let bin = f.root.join("node_modules/.bin/prettier");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::write(
        &bin,
        "#!/bin/sh\n[ \"$1\" = --stdin-filepath ] && [ -n \"$2\" ] || exit 9\ntr a-z A-Z\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fmt = f.mgr.format(&a, None, (4, true), true).await.unwrap();
    assert_eq!(fmt.server.as_deref(), Some("fake-prettier"));
    // One edit, of the changed part only.
    assert_eq!(fmt.edits.len(), 1, "{:?}", fmt.edits);
    assert_eq!(
        fmt.edits[0].range,
        TextRange::new(Pos::new(0, 0), Pos::new(1, 1))
    );
    assert_eq!(fmt.applied.unwrap().files, 1);
    assert_eq!(std::fs::read_to_string(f.path("a.ma")).unwrap(), "X  \nY\n");

    // Switched off: the server again.
    host.set_option("mock-a", "fmt", json!(false));
    let fmt = f.mgr.format(&a, None, (4, true), false).await.unwrap();
    assert_eq!(fmt.server.as_deref(), Some("mock-a"));
    host.set_option("mock-a", "fmt", json!(true));

    // A formatter that fails (a syntax error) says why.
    std::fs::write(&bin, "#!/bin/sh\necho 'SyntaxError: nope' >&2\nexit 2\n").unwrap();
    let e = f.mgr.format(&a, None, (4, true), false).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_SERVER_ERROR);
    assert!(e.message.contains("SyntaxError: nope"), "{}", e.message);
}

/// A server with a ready signal (ADR 0042, #83) stays `Indexing` after its
/// work-done progress ends, until the notification arrives; a restart waits
/// for it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ready_signal_holds_indexing_until_it_arrives() {
    let def = mock_def("mock-a", "ma", &[]).ready_when("mock/importState", "/state", "FINISHED");
    let f = Fixture::new(vec![def], &[("a.ma", A), ("mock.root", "")]);
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    f.open("a.ma", A);
    f.mgr.start(WS, "mock-a").await.unwrap();
    // The mock's progress has ended once its "ready" message is in.
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("events")
            .unwrap()
            .unwrap()
            .event;
        if matches!(&ev, LspEvent::Message { text, .. } if text == "mock-a ready") {
            break;
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let state = |info: coqo_protocol::methods::lsp::ServerInfo| info.instances[0].state;
    assert_eq!(state(f.mgr.mgr_info().await), ServerState::Indexing);
    // Another value is not the signal.
    let notify = |state: &str| json!({"method": "mock/importState", "params": {"state": state}});
    f.raw("mock-a", "mock/notify", notify("IMPORTING")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(state(f.mgr.mgr_info().await), ServerState::Indexing);
    f.raw("mock-a", "mock/notify", notify("FINISHED")).await;
    f.wait_state("mock-a", ServerState::Ready).await;
    // A restart waits for it again.
    f.mgr.stop(WS, "mock-a").await.unwrap();
    f.mgr.start(WS, "mock-a").await.unwrap();
    f.wait_state("mock-a", ServerState::Indexing).await;
    f.raw("mock-a", "mock/notify", notify("FINISHED")).await;
    f.wait_state("mock-a", ServerState::Ready).await;
}

/// The symbol search asks only Ready servers for workspace symbols (ADR 0049,
/// #620): one still loading the project isn't asked, so the symbol index's
/// answer never waits for it. An agent's tool still asks every running one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_ready_servers_are_asked_for_the_symbol_search() {
    let def = mock_def("mock-a", "ma", &[]).ready_when("mock/importState", "/state", "FINISHED");
    let f = Fixture::new(vec![def], &[("a.ma", A), ("mock.root", "")]);
    f.open("a.ma", A);
    f.mgr.start(WS, "mock-a").await.unwrap();
    // Without its signal, it stays loading.
    f.wait_state("mock-a", ServerState::Indexing).await;
    let e = f
        .mgr
        .ready_workspace_symbols(WS, "gre", 100)
        .await
        .unwrap_err();
    assert_eq!(e.code, codes::LSP_NOT_RUNNING, "{e:?}");
    let all = f.mgr.workspace_symbols(None, WS, "gre", 100).await.unwrap();
    assert_eq!(all.symbols.len(), 2, "{all:?}");
    let notify = json!({"method": "mock/importState", "params": {"state": "FINISHED"}});
    f.raw("mock-a", "mock/notify", notify).await;
    f.wait_state("mock-a", ServerState::Ready).await;
    let ready = f.mgr.ready_workspace_symbols(WS, "gre", 100).await.unwrap();
    let names: Vec<&str> = ready.symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Greeter", "greet"]);
}

/// After its ready signal, a server's work-done progress is background work
/// (#520: the IntelliJ family reports thousands of short "Indexing" tasks a
/// minute): the instance stays `Ready`, and the work is listed oldest first.
/// A server without a ready signal is `Indexing` while its progress runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_after_the_ready_signal_is_background_work() {
    async fn wait_progress(f: &Fixture, server: &str, n: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let infos = f.mgr.servers(WS).await;
            let info = infos.iter().find(|s| s.id == server).unwrap();
            let titles: Vec<String> = info.instances[0]
                .progress
                .iter()
                .map(|p| p.title.clone())
                .collect();
            if titles.len() == n {
                return titles;
            }
            assert!(Instant::now() < deadline, "progress {titles:?}, wanted {n}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let progress = |token: &str, value: Value| json!({"method": "$/progress", "params": {"token": token, "value": value}});
    let begin = |title: &str| json!({"kind": "begin", "title": title, "percentage": 0});
    let end = json!({"kind": "end"});

    let def = mock_def("mock-a", "ma", &[]).ready_when("mock/importState", "/state", "FINISHED");
    let plain = mock_def("mock-b", "mb", &[]);
    let f = Fixture::new(
        vec![def, plain],
        &[("a.ma", A), ("b.mb", B), ("mock.root", "")],
    );
    f.open("a.ma", A);
    f.open("b.mb", B);
    f.mgr.start(WS, "mock-a").await.unwrap();
    f.mgr.start(WS, "mock-b").await.unwrap();
    f.wait_state("mock-b", ServerState::Ready).await;
    let notify = json!({"method": "mock/importState", "params": {"state": "FINISHED"}});
    f.raw("mock-a", "mock/notify", notify).await;
    f.wait_state("mock-a", ServerState::Ready).await;

    // The long import began first; a short task's token sorts before it.
    f.raw(
        "mock-a",
        "mock/notify",
        progress("zz-import", begin("Importing")),
    )
    .await;
    f.raw(
        "mock-a",
        "mock/notify",
        progress("aa-task", begin("Indexing")),
    )
    .await;
    assert_eq!(
        wait_progress(&f, "mock-a", 2).await,
        ["Importing", "Indexing"]
    );
    let state = |info: &coqo_protocol::methods::lsp::ServerInfo| info.instances[0].state;
    let infos = f.mgr.servers(WS).await;
    assert_eq!(state(&infos[0]), ServerState::Ready, "{infos:?}");
    f.raw("mock-a", "mock/notify", progress("aa-task", end.clone()))
        .await;
    f.raw("mock-a", "mock/notify", progress("zz-import", end.clone()))
        .await;
    wait_progress(&f, "mock-a", 0).await;
    assert_eq!(state(&f.mgr.servers(WS).await[0]), ServerState::Ready);

    // Without a ready signal, progress is loading.
    f.raw(
        "mock-b",
        "mock/notify",
        progress("b-index", begin("Indexing")),
    )
    .await;
    f.wait_state("mock-b", ServerState::Indexing).await;
    f.raw("mock-b", "mock/notify", progress("b-index", end))
        .await;
    f.wait_state("mock-b", ServerState::Ready).await;
}

/// A loading server that says nothing for `stall_after` is stalled, and
/// stops being so once it says anything (#516). Its log has what it wrote
/// to stderr and the messages both ways.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_loading_server_is_stalled_until_it_says_something() {
    async fn stalled(f: &Fixture) -> bool {
        f.mgr.servers(WS).await[0].instances[0].stalled
    }
    async fn wait_stalled(f: &Fixture, want: bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while stalled(f).await != want {
            assert!(Instant::now() < deadline, "never stalled = {want}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let data = tempfile::tempdir().unwrap();
    // Its ready signal never comes: it stays loading.
    let def = mock_def("mock-a", "ma", &[]).ready_when("mock/importState", "/state", "FINISHED");
    let mut config = config(vec![def]);
    config.stall_after = Some(Duration::from_millis(300));
    config.data_dir = Some(data.path().to_owned());
    let f = Fixture::with(config, &[("a.ma", A)]);
    f.open("a.ma", A);
    f.mgr.start(WS, "mock-a").await.unwrap();
    f.wait_state("mock-a", ServerState::Indexing).await;
    wait_stalled(&f, true).await;
    // An answer is the server saying something.
    f.raw("mock-a", "mock/stderr", json!({"line": "still here"}))
        .await;
    wait_stalled(&f, false).await;
    // Ready: never stalled, however quiet.
    f.raw(
        "mock-a",
        "mock/notify",
        json!({"method": "mock/importState", "params": {"state": "FINISHED"}}),
    )
    .await;
    f.wait_state("mock-a", ServerState::Ready).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!stalled(&f).await);

    let info = &f.mgr.servers(WS).await[0].instances[0];
    let log = info.log.clone().expect("a log");
    assert!(log.starts_with(&data.path().join("lsp-logs/mock-a").display().to_string()));
    let text = std::fs::read_to_string(&log).unwrap();
    for want in [
        "start ",
        "--> request initialize 1 ",
        "<-- response 1 ",
        "stderr still here",
        "<-- notification mock/importState ",
    ] {
        assert!(text.contains(want), "{want:?} in\n{text}");
    }
}

/// An error a server shows ("Failed to load workspaces") becomes its
/// instance's notice, so its row never reads plain "indexed" (#522); a
/// warning does not, the first error stays, and a restart clears it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_error_a_server_shows_is_its_notice_until_it_restarts() {
    async fn notice(f: &Fixture) -> Option<String> {
        f.mgr.mgr_info().await.instances[0].notice.clone()
    }
    let show = |kind: u32, text: &str| json!({"method": "window/showMessage", "params": {"type": kind, "message": text}});
    let f = Fixture::new(vec![mock_def("mock-a", "ma", &[])], &[("a.ma", A)]);
    f.open("a.ma", A);
    f.start("mock-a").await;
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    f.raw("mock-a", "mock/notify", show(2, "just a warning"))
        .await;
    f.raw(
        "mock-a",
        "mock/notify",
        show(1, "Failed to load workspaces"),
    )
    .await;
    f.raw("mock-a", "mock/notify", show(1, "a later error"))
        .await;
    // Notifications are handled in order: once the last message is out,
    // the notice is settled.
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("events")
            .unwrap()
            .unwrap()
            .event;
        if matches!(&ev, LspEvent::Message { text, .. } if text == "a later error") {
            break;
        }
    }
    assert_eq!(
        notice(&f).await.as_deref(),
        Some("mock-a: Failed to load workspaces")
    );
    // It crashes and restarts: the new process has said nothing yet.
    f.mgr
        .change_doc(WS, &f.path("a.ma"), &[TextEdit::insert(0, "CRASH_NOW ")], 2)
        .unwrap();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("a restart")
            .unwrap()
            .unwrap()
            .event;
        if matches!(
            ev,
            LspEvent::State {
                state: ServerState::Restarting,
                ..
            }
        ) {
            break;
        }
    }
    f.wait_state("mock-a", ServerState::Ready).await;
    assert_eq!(notice(&f).await, None);
}

/// An error a server logs reaches its definition's notice (#825): vtsls
/// logs `TSServer exited … SIGABRT` when tsserver runs out of memory, and
/// the row says so. Logs below errors stay chatter.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_error_a_server_logs_reaches_its_notice() {
    use coqo_lsp_client::lang::web;
    let log = |kind: u32, text: &str| json!({"method": "window/logMessage", "params": {"type": kind, "message": text}});
    let show = |text: &str| json!({"method": "window/showMessage", "params": {"type": 3, "message": text}});
    let def = mock_def("mock-a", "ma", &[]).notice(web::vtsls_notice);
    let f = Fixture::new(vec![def], &[("a.ma", A)]);
    f.open("a.ma", A);
    f.start("mock-a").await;
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    let crash = "TSServer exited. Code: null. Signal: SIGABRT";
    // An info line saying the same is dropped; the message after it marks
    // that it was handled (notifications are handled in order).
    f.raw("mock-a", "mock/notify", log(3, crash)).await;
    f.raw("mock-a", "mock/notify", show("after the info")).await;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("events")
            .unwrap()
            .unwrap()
            .event;
        if matches!(&ev, LspEvent::Message { text, .. } if text == "after the info") {
            break;
        }
    }
    assert_eq!(f.mgr.mgr_info().await.instances[0].notice, None);
    f.raw("mock-a", "mock/notify", log(1, crash)).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let notice = f.mgr.mgr_info().await.instances[0].notice.clone();
        if notice.as_deref() == Some(web::TSSERVER_CRASHED) {
            break;
        }
        assert!(Instant::now() < deadline, "notice {notice:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// What a server says keeps it from working becomes its instance's notice,
/// in its own words (#460, ADR 0047): the IntelliJ server's licensing state
/// sets it and a valid license clears it; a stderr line about its license
/// sets it too; and a server that exits says its last stderr line.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_notice_comes_from_its_own_words() {
    use coqo_lsp_client::lang::intellij;
    async fn wait(f: &Fixture, want: Option<&str>) -> Option<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let got = f.mgr.mgr_info().await.instances[0].notice.clone();
            let ok = match want {
                Some(w) => got.as_deref().is_some_and(|g| g.contains(w)),
                None => got.is_none(),
            };
            if ok {
                return got;
            }
            assert!(Instant::now() < deadline, "notice {got:?}, wanted {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let def = mock_def("mock-a", "ma", &[]).notice(intellij::notice);
    let f = Fixture::new(vec![def], &[("a.ma", "one\n")]);
    f.open("a.ma", "one\n");
    f.start("mock-a").await;
    assert_eq!(wait(&f, None).await, None);
    let state = |params: Value| json!({"method": intellij::LICENSING_STATE, "params": params});
    f.raw(
        "mock-a",
        "mock/notify",
        state(json!({"featuresDeclined": true, "parkedReason": "StartedUnlicensed"})),
    )
    .await;
    let n = wait(&f, Some("StartedUnlicensed")).await.unwrap();
    assert!(n.ends_with(intellij::ACTIVATE), "{n}");
    f.raw(
        "mock-a",
        "mock/notify",
        state(json!({"activeLicense": {"status": "Valid"}})),
    )
    .await;
    wait(&f, None).await;
    // Its stderr, word for word.
    let line = "Request refused: no active JetBrains license";
    f.raw("mock-a", "mock/stderr", json!({ "line": line }))
        .await;
    wait(&f, Some(line)).await;
    // It exits: the restart says its last words.
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    let last = "giving up: license not found";
    f.raw("mock-a", "mock/stderr", json!({ "line": last }))
        .await;
    // Read: it is the notice now.
    wait(&f, Some(last)).await;
    f.mgr
        .change_doc(WS, &f.path("a.ma"), &[TextEdit::insert(0, "CRASH_NOW ")], 1)
        .unwrap();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(20), events.next())
            .await
            .expect("a restart")
            .unwrap()
            .unwrap()
            .event;
        if let LspEvent::State {
            state: ServerState::Restarting,
            message,
            ..
        } = ev
        {
            let m = message.unwrap();
            assert!(m.ends_with(&format!(": {last}")), "{m}");
            break;
        }
    }
}

/// kotlin-lsp's failed import (#82), the way kotlin-lsp 271 says it: the
/// import log names the cause (a JDK the Gradle build needs), then a short
/// failure line, then the import state, phase `FINISHED` with the folder
/// `FAILED`. The instance is ready (its import is over) and says the first
/// cause, not the summary; a new import that works clears it. Before, the
/// row read plain "ready" and every click found nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_kotlin_import_is_ready_with_its_cause() {
    use coqo_lsp_client::lang::{intellij, kotlin};
    async fn wait(f: &Fixture, want: Option<&str>) -> Option<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let got = f.mgr.mgr_info().await.instances[0].notice.clone();
            let ok = match want {
                Some(w) => got.as_deref().is_some_and(|g| g.contains(w)),
                None => got.is_none(),
            };
            if ok {
                return got;
            }
            assert!(Instant::now() < deadline, "notice {got:?}, wanted {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let def = mock_def("mock-a", "ma", &[])
        .ready_when_any(
            intellij::IMPORT_STATE,
            "/phase",
            &["FINISHED", "FAILED", "CANCELLED"],
        )
        .notice(kotlin::notice)
        .keep_first_notice();
    let f = Fixture::new(vec![def], &[("a.ma", "one\n")]);
    f.open("a.ma", "one\n");
    f.mgr.start(WS, "mock-a").await.unwrap();
    // Loading until its import is over.
    f.wait_state("mock-a", ServerState::Indexing).await;
    let log = |message: &str, failed: bool, started: bool| {
        json!({"method": kotlin::IMPORT_LOG, "params": {
            "type": if failed { 1 } else { 2 }, "message": message, "tool": "Gradle",
            "failed": failed, "succeeded": false, "started": started}})
    };
    let state = |status: &str, message: &str| {
        json!({"method": intellij::IMPORT_STATE, "params": {"phase": "FINISHED", "folders": [
            {"folderUri": "file:///w/", "tool": "gradle", "status": status, "message": message}]}})
    };
    for msg in [
        log("Importing with Gradle: /w", false, true),
        log(
            "      > Cannot find a Java installation on your machine (Linux 7.1.4 amd64) \
             matching: {languageVersion=17, vendor=any vendor, implementation=vendor-specific, \
             nativeImageCapable=false}. Toolchain download repositories have not been configured.",
            false,
            false,
        ),
        log(
            "Unable to import a Gradle project: org.gradle.tooling.BuildActionFailureException: \
             The supplied phased action failed with an exception.",
            true,
            false,
        ),
        state("FAILED", "Gradle sync failed"),
    ] {
        f.raw("mock-a", "mock/notify", msg).await;
    }
    f.wait_state("mock-a", ServerState::Ready).await;
    let n = wait(&f, Some("JDK 17")).await.unwrap();
    assert!(n.contains("Install JDK 17"), "{n}");
    // The project's build changed: a new import begins, and fails with no
    // cause of its own, then one that works clears it.
    f.raw(
        "mock-a",
        "mock/notify",
        log("Importing with Gradle: /w", false, true),
    )
    .await;
    wait(&f, None).await;
    f.raw(
        "mock-a",
        "mock/notify",
        state("FAILED", "Gradle sync failed"),
    )
    .await;
    wait(&f, Some("The Gradle import of the project failed")).await;
    f.raw("mock-a", "mock/notify", state("SUCCESS", "")).await;
    wait(&f, None).await;
}

/// A launch function (#465) gives each project root its own arguments, the
/// same ones every time it starts: JDT LS's `-data` folder survives turning
/// Java off and on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_instance_arguments_come_from_the_project_root() {
    use coqo_lsp_client::registry::{ConfigContext, Launch};
    fn launch(def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
        let data = cx.data_dir.unwrap().join(cx.root.file_name().unwrap());
        let mut args = def.args.clone();
        args.extend(["--data".to_owned(), data.display().to_string()]);
        Ok(Launch {
            program: program.to_path_buf(),
            args,
            env: Vec::new(),
        })
    }
    fn refuse(_: &ServerDef, _: &Path, _: &ConfigContext<'_>) -> Result<Launch, String> {
        Err("needs Java 25".into())
    }
    let def = mock_def("mock-a", "ma", &[]).launch(launch);
    let mut cfg = config(vec![def]);
    cfg.data_dir = Some(PathBuf::from("/coqo-data"));
    let f = Fixture::with(cfg, &[("a.ma", A)]);
    f.open("a.ma", A);
    f.start("mock-a").await;
    let want = format!(
        "/coqo-data/{}",
        f.root.file_name().unwrap().to_string_lossy()
    );
    let first = f.raw("mock-a", "mock/state", Value::Null).await["args"].clone();
    assert_eq!(first, json!(["--name", "mock-a", "--data", want]));
    f.mgr.stop(WS, "mock-a").await.unwrap();
    f.start("mock-a").await;
    let again = f.raw("mock-a", "mock/state", Value::Null).await["args"].clone();
    assert_eq!(again, first);

    // A launch function that refuses: the instance fails, saying why.
    let f = Fixture::new(
        vec![mock_def("mock-a", "ma", &[]).launch(refuse)],
        &[("a.ma", A)],
    );
    f.open("a.ma", A);
    f.mgr.start(WS, "mock-a").await.unwrap();
    f.wait_state("mock-a", ServerState::Failed).await;
    let info = f.mgr.mgr_info().await;
    assert_eq!(info.instances[0].message.as_deref(), Some("needs Java 25"));
}

/// A mixed Java and Kotlin project of mock servers named as the real ones
/// (#83): `jdtls` answers `Greeter`'s definition with a class file in
/// Coqo's Kotlin class folder, as JDT LS does with the glue.
fn mixed(hooks: bool) -> Fixture {
    const CLASS: &str = "jdt://contents/coqo-kotlin-classes/com.acme/Greeter.class?=app";
    let define = format!("Greeter={CLASS}");
    let def = |id: &str, ext: &str, extra: &[&str]| {
        mock_def(id, ext, extra).roots(RootMode::Outermost, &["pom.xml"])
    };
    let mut config = config(vec![
        def("jdtls", "java", &["--define", &define]).virtual_docs(&["jdt"], None),
        def("kotlin-lsp", "kt", &[]),
    ]);
    if !hooks {
        config.hooks.clear();
    }
    let f = Fixture::with(config, &[("pom.xml", "<project/>")]);
    let kt = f.path("src/main/kotlin/com/acme");
    let java = f.path("src/main/java/com/acme");
    let classes = f.path("target/coqo-kotlin-classes/com/acme");
    for d in [&kt, &java, &classes] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(
        kt.join("Greeter.kt"),
        "package com.acme\n\nclass Greeter\nfn greet\n",
    )
    .unwrap();
    std::fs::write(java.join("Main.java"), "class Main\n  Greeter g\n").unwrap();
    std::fs::write(
        classes.join("Greeter.class"),
        coqo_lsp_client::lang::jvm::minimal_class_file("Greeter.kt", true),
    )
    .unwrap();
    f
}

/// Before JDT LS starts, the Kotlin class folders its `.classpath` names
/// are there again (#819): `mvn clean` removed `target/` and the entries
/// stayed, which JDT LS's import calls a missing library, failing the build
/// of the module and of every module that needs it. One that can't be made
/// loses its entry instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jdtls_starts_with_the_kotlin_folders_its_classpath_names() {
    use coqo_lsp_client::lang::jvm::{KOTLIN_CLASSES, KOTLIN_TEST_CLASSES, with_kotlin_entries};
    use coqo_lsp_client::registry::{ConfigContext, Launch};
    // The process starts only if the folders are there by then.
    fn launch(def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
        let there = [KOTLIN_CLASSES, KOTLIN_TEST_CLASSES]
            .iter()
            .all(|f| cx.root.join("lib").join(f).is_dir());
        if !there {
            return Err("the Kotlin class folders are missing".into());
        }
        Ok(Launch {
            program: program.to_path_buf(),
            args: def.args.clone(),
            env: def.env.clone(),
        })
    }
    let jdtls = mock_def("jdtls", "java", &[])
        .roots(RootMode::Outermost, &["pom.xml"])
        .launch(launch);
    let f = Fixture::with(config(vec![jdtls]), &[("pom.xml", "<project/>")]);
    let classpath = "<?xml version=\"1.0\"?>\n<classpath>\n\t<classpathentry kind=\"src\" path=\"src/main/java\"/>\n\t<classpathentry kind=\"output\" path=\"target/classes\"/>\n</classpath>\n";
    let glued = with_kotlin_entries(classpath).unwrap();
    // `lib`: glued before, then `mvn clean`.
    // `stuck`: its `target` is a file, so no folder can be made in it.
    for (module, target_is_file) in [("lib", false), ("stuck", true)] {
        let dir = f.path(module);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pom.xml"), "<project/>").unwrap();
        std::fs::write(dir.join(".classpath"), &glued).unwrap();
        if target_is_file {
            std::fs::write(dir.join("target"), "").unwrap();
        }
    }
    f.start("jdtls").await;
    assert_eq!(
        std::fs::read_to_string(f.path("lib/.classpath")).unwrap(),
        glued,
        "kept as it was"
    );
    assert_eq!(
        std::fs::read_to_string(f.path("stuck/.classpath")).unwrap(),
        classpath,
        "no entry for a folder that can't be there"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kotlin_class_file_from_java_is_its_kotlin_source() {
    const MAIN: &str = "src/main/java/com/acme/Main.java";
    const GREETER: &str = "src/main/kotlin/com/acme/Greeter.kt";
    for hooks in [false, true] {
        let f = mixed(hooks);
        f.start("jdtls").await;
        f.start("kotlin-lsp").await;
        let def = f
            .mgr
            .definition(None, &f.doc(MAIN), Pos::new(1, 3))
            .await
            .unwrap();
        let targets: Vec<&Target> = def.locations.iter().map(|l| &l.target).collect();
        if !hooks {
            // Without the hook: the class file, as the server said.
            assert!(
                matches!(targets[..], [Target::Virtual { binary_name: Some(b), .. }] if b == "com.acme.Greeter"),
                "{targets:?}"
            );
            continue;
        }
        // The hook: `class Greeter` in Greeter.kt, found by the class
        // file's `SourceFile`.
        assert_eq!(targets, [&ws_target(GREETER)], "{def:?}");
        assert_eq!(def.locations[0].range, r(2, 6, 2, 13));
        // References from Java add kotlin-lsp's, at the Kotlin declaration.
        let refs = f
            .mgr
            .references(None, &f.doc(MAIN), Pos::new(1, 3), true)
            .await
            .unwrap();
        assert!(
            refs.locations
                .iter()
                .any(|l| l.target == ws_target(GREETER)),
            "{refs:?}"
        );
        // Asked at the Kotlin declaration (the mock Java server reads
        // every file on disk, so its own answer has Greeter.kt too).
        f.wait_log("kotlin-lsp", "textDocument/references").await;
        assert!(
            refs.locations
                .iter()
                .any(|l| l.server == "jdtls" && l.target == ws_target(MAIN)),
            "JDT LS's own stay: {refs:?}"
        );
    }
}

/// References from Java in a mixed project name places that use the symbol
/// (#1074). JDT LS also answers with the Kotlin class files that use it (it
/// reads them as a library); such a class is not the Kotlin declaration of
/// the symbol asked about, so it is no entry: `class Cart` does not mention
/// `Money`. Its uses in Kotlin source are kotlin-lsp's to say. And every
/// place is listed once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kotlin_class_that_uses_a_java_symbol_is_no_reference_to_it() {
    const CLASS: &str = "jdt://contents/coqo-kotlin-classes/com.acme/Cart.class?=app";
    const MONEY: &str = "src/main/java/com/acme/Money.java";
    const CART: &str = "src/main/kotlin/com/acme/Cart.kt";
    let refer = format!("Money={CLASS}");
    let def = |id: &str, ext: &str, extra: &[&str]| {
        mock_def(id, ext, extra).roots(RootMode::Outermost, &["pom.xml"])
    };
    let config = config(vec![
        // Twice: the class uses it in two places.
        def("jdtls", "java", &["--refer", &refer, "--refer", &refer]).virtual_docs(&["jdt"], None),
        def("kotlin-lsp", "kt", &[]),
    ]);
    let f = Fixture::with(config, &[("pom.xml", "<project/>")]);
    let kt = f.path("src/main/kotlin/com/acme");
    let java = f.path("src/main/java/com/acme");
    let classes = f.path("target/coqo-kotlin-classes/com/acme");
    for d in [&kt, &java, &classes] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(
        kt.join("Cart.kt"),
        "package com.acme\n\nclass Cart\nfn total\n  val sum: Money\n",
    )
    .unwrap();
    std::fs::write(java.join("Money.java"), "class Money\n  Money plus\n").unwrap();
    std::fs::write(
        classes.join("Cart.class"),
        coqo_lsp_client::lang::jvm::minimal_class_file("Cart.kt", true),
    )
    .unwrap();
    f.start("jdtls").await;
    f.start("kotlin-lsp").await;
    for include_declaration in [true, false] {
        let refs = f
            .mgr
            .references(None, &f.doc(MONEY), Pos::new(0, 7), include_declaration)
            .await
            .unwrap();
        let mut places: Vec<(Target, Pos)> = refs
            .locations
            .iter()
            .map(|l| (l.target.clone(), l.range.start))
            .collect();
        places.sort_by_key(|(t, p)| (format!("{t:?}"), *p));
        let mut want = vec![
            (ws_target(MONEY), Pos::new(1, 2)),
            (ws_target(CART), Pos::new(4, 11)),
        ];
        if include_declaration {
            want.insert(0, (ws_target(MONEY), Pos::new(0, 6)));
        }
        want.sort_by_key(|(t, p)| (format!("{t:?}"), *p));
        assert_eq!(places, want, "{refs:?}");
    }
}

/// A host whose [`LspHost::provide`] reports a step, then waits for the
/// test before it ends with `fail` (#687).
#[derive(Debug, Default)]
struct Providing {
    fail: Option<String>,
    release: Arc<tokio::sync::Notify>,
    asked: std::sync::Mutex<Vec<coqo_lsp_client::runtimes::Requirement>>,
}

impl coqo_lsp_client::LspHost for Providing {
    fn command_override(&self, _server: &str) -> Option<String> {
        None
    }

    fn apply_edits(
        &self,
        _workspace: &str,
        _edits: Vec<coqo_lsp_client::HostEdit>,
    ) -> coqo_lsp_client::BoxFuture<coqo_protocol::methods::lsp::Applied> {
        Box::pin(async { coqo_protocol::methods::lsp::Applied::default() })
    }

    fn provide(
        &self,
        _workspace: &str,
        _def: &ServerDef,
        needs: Vec<coqo_lsp_client::runtimes::Requirement>,
        progress: coqo_lsp_client::ProvideProgress,
    ) -> coqo_lsp_client::BoxFuture<Result<(), String>> {
        self.asked.lock().unwrap().extend(needs);
        progress(coqo_protocol::methods::lsp::Progress {
            token: String::new(),
            title: "Installing JDK 17 for this test".into(),
            message: Some("Downloading".into()),
            percentage: Some(40),
        });
        let (release, fail) = (Arc::clone(&self.release), self.fail.clone());
        Box::pin(async move {
            release.notified().await;
            fail.map_or(Ok(()), Err)
        })
    }
}

/// What a server needs is provided before it starts, shown on the
/// instance meanwhile; when it can't be, the instance fails saying why
/// (#687).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_server_needs_is_provided_first_and_a_failure_says_why() {
    use coqo_lsp_client::runtimes::Requirement;
    let def = mock_def("mock-a", "ma", &[])
        .prepare(|_, _, _| vec![Requirement::runtime("jdk", "17", "for this test")]);
    let why = "Couldn't install JDK 17 for this test: the network is down";
    for fail in [None, Some(why.to_owned())] {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("mock.root"), "").unwrap();
        std::fs::write(root.join("a.ma"), "one\n").unwrap();
        let host = Arc::new(Providing {
            fail: fail.clone(),
            ..Providing::default()
        });
        let mgr = LspManager::new(config(vec![def.clone()]), Arc::clone(&host));
        mgr.set_workspace(WS, vec![(RootId(0), root.clone())]);
        let m = Arc::clone(&mgr);
        let started = tokio::spawn(async move { m.start(WS, "mock-a").await });
        let instance = |mgr: Arc<LspManager>| async move {
            let infos = mgr.servers(WS).await;
            infos
                .into_iter()
                .find(|s| s.id == "mock-a")
                .and_then(|s| s.instances.into_iter().next())
        };
        // Meanwhile: starting, saying what it installs.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let i = instance(Arc::clone(&mgr)).await;
            if let Some(i) = &i
                && let Some(p) = i.progress.first()
            {
                assert_eq!(i.state, ServerState::Starting);
                assert_eq!(p.token, coqo_lsp_client::PROVIDE_TOKEN);
                assert_eq!(p.title, "Installing JDK 17 for this test");
                assert_eq!(p.percentage, Some(40));
                break;
            }
            assert!(Instant::now() < deadline, "never provided: {i:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        host.release.notify_one();
        let _ = started.await.unwrap();
        let want = if fail.is_some() {
            ServerState::Failed
        } else {
            ServerState::Ready
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        let i = loop {
            let i = instance(Arc::clone(&mgr)).await;
            if let Some(i) = i.filter(|i| i.state == want) {
                break i;
            }
            assert!(Instant::now() < deadline, "never {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(i.progress.is_empty(), "{i:?}");
        if fail.is_some() {
            assert_eq!(i.message.as_deref(), Some(why));
        }
        assert_eq!(
            *host.asked.lock().unwrap(),
            [Requirement::runtime("jdk", "17", "for this test")]
        );
        mgr.shutdown().await;
    }
}

/// Writes an executable script.
fn script(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A copy of a server whose build has expired, as an old kotlin-lsp on
/// `PATH` behaves (#817): after a moment of start-up, its deprecation
/// warning, the expiry, then exit 7. Each run adds a line to `runs`.
fn expired_server(path: &Path, runs: &Path) {
    script(
        path,
        &format!(
            "#!/bin/sh\necho run >> '{}'\nsleep 0.2\n\
             echo 'WARNING: kotlin-lsp.sh is deprecated and will be removed in a future release. Use bin/intellij-server instead.' >&2\n\
             echo 'This build of kotlin-server has expired.' >&2\n\
             echo 'The IDE will now close.' >&2\n\
             echo 'Please download a new build from https://example.invalid/' >&2\n\
             exit 7\n",
            runs.display()
        ),
    );
}

/// How many times a script of [`expired_server`] ran.
fn runs(path: &Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |t| t.lines().count())
}

/// #817: an expired kotlin-lsp found first, on `PATH`, said so on stderr
/// and exited 7, and was restarted until the supervisor gave up; Kotlin
/// never ran. Now it runs once: the instance is `Missing` (the daemon
/// installs Coqo's own), and once Coqo's is there it runs, the server's
/// info naming the copy skipped. One the user's setting names is not
/// replaced: it runs once and fails, saying it expired.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_expired_copy_is_not_restarted_and_coqos_runs_instead() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let (config, old, old_runs, managed) = expiring(&base);
    let host = DiskHost::new();
    let f = Fixture::with_host(config, &[("a.ma", A)], Arc::clone(&host));
    f.open("a.ma", A);

    // It runs once; then the instance is Missing, saying which copy
    // expired.
    f.mgr.start(WS, "kt").await.unwrap();
    f.wait_state("kt", ServerState::Missing).await;
    let info = f.mgr.mgr_info().await;
    assert_eq!(info.command.source, None, "{info:?}");
    assert_eq!(info.command.expired, [old.display().to_string()]);
    assert_eq!(
        info.instances[0].message.as_deref(),
        Some(format!("Your kt at {} has expired.", old.display()).as_str())
    );
    assert_eq!(f.mgr.expired_programs(), std::slice::from_ref(&old));
    assert_eq!(runs(&old_runs), 1, "not restarted");

    // Coqo's own installed (as the daemon's installer does): it runs.
    install_managed(&managed);
    f.mgr.forget_resolution("kt");
    f.mgr.start(WS, "kt").await.unwrap();
    f.wait_state("kt", ServerState::Ready).await;
    let info = f.mgr.mgr_info().await;
    assert_eq!(info.command.source, Some(CommandSource::Managed));
    assert_eq!(info.command.expired, [old.display().to_string()]);
    assert_eq!(f.mock_text("kt", "a.ma").await["text"], json!(A));

    // The user's own pick that has expired is said, and never replaced.
    let (mine, mine_runs) = (base.join("mine/kotlin-lsp"), base.join("mine.runs"));
    expired_server(&mine, &mine_runs);
    host.set_override("kt", &mine.display().to_string());
    f.mgr.stop(WS, "kt").await.unwrap();
    f.mgr.start(WS, "kt").await.unwrap();
    f.wait_state("kt", ServerState::Failed).await;
    let info = f.mgr.mgr_info().await;
    assert_eq!(info.command.source, Some(CommandSource::User));
    assert_eq!(info.command.path, Some(mine.display().to_string()));
    assert_eq!(
        info.instances[0].message.as_deref(),
        Some(
            format!(
                "Your kt at {} has expired: update it, or clear lsp.kt.command.",
                mine.display()
            )
            .as_str()
        )
    );
    assert_eq!(runs(&mine_runs), 1, "not restarted");
    // Started again, it doesn't run again.
    f.mgr.start(WS, "kt").await.unwrap();
    f.wait_state("kt", ServerState::Failed).await;
    assert_eq!(runs(&mine_runs), 1);
    assert_eq!(runs(&old_runs), 1);
}

/// #817, with Coqo's own already installed: the same instance moves on to
/// it at once, and what the expired copy said on its way out is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_expired_copy_gives_way_to_coqos_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let (config, old, old_runs, managed) = expiring(&base);
    install_managed(&managed);
    let f = Fixture::with(config, &[("a.ma", A)]);
    f.open("a.ma", A);
    // Found first on PATH.
    assert_eq!(
        f.mgr.mgr_info().await.command.path,
        Some(old.display().to_string())
    );
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    f.mgr.start(WS, "kt").await.unwrap();
    f.wait_state("kt", ServerState::Ready).await;
    let info = f.mgr.mgr_info().await;
    assert_eq!(info.command.source, Some(CommandSource::Managed));
    assert_eq!(info.command.expired, [old.display().to_string()]);
    assert_eq!(info.instances.len(), 1);
    assert_eq!(info.instances[0].message, None, "{info:?}");
    assert_eq!(runs(&old_runs), 1, "not restarted");
    // It never went down on the way.
    while let Ok(Some(Ok(e))) = tokio::time::timeout(Duration::from_millis(50), events.next()).await
    {
        if let LspEvent::State { state, .. } = e.event {
            assert!(
                !matches!(
                    state,
                    ServerState::Failed | ServerState::Missing | ServerState::Restarting
                ),
                "{state:?}"
            );
        }
    }
}

/// Coqo's own copy of [`expiring`]'s server: the mock.
fn install_managed(managed: &Path) {
    script(
        &managed.join("kt/1.0/server/bin/intellij-server"),
        &format!("#!/bin/sh\nexec '{MOCK}' \"$@\"\n"),
    );
}

/// A manager under `base` with server `kt`, which Coqo installs, whose
/// copy on `PATH` has expired ([`expired_server`]): the config, that copy,
/// its runs file, and the managed folder.
fn expiring(base: &Path) -> (ManagerConfig, PathBuf, PathBuf, PathBuf) {
    use coqo_lsp_client::lang::intellij;
    use coqo_lsp_client::registry::InstallRecipe;
    let (bin, managed) = (base.join("bin"), base.join("language-servers"));
    let (old, old_runs) = (bin.join("coqo-test-kotlin"), base.join("old.runs"));
    expired_server(&old, &old_runs);
    let def = ServerDef::new(
        "kt",
        "Kotlin (test)",
        "coqo-test-kotlin",
        vec![DocumentFilter::new("mock", &["*.ma"])],
    )
    .args(&["--name", "kt"])
    .roots(RootMode::Nearest, &["mock.root"])
    .install(
        InstallRecipe::Archive {
            url_template: "https://example.invalid/{asset}".into(),
            version: "1.0".into(),
            assets: Vec::new(),
            entry: "server/bin/intellij-server".into(),
        },
        None,
    )
    .expires(intellij::expired);
    let mut config = config(vec![def]);
    config.path_env = Some(bin.clone().into_os_string());
    config.managed_dir = Some(managed.clone());
    // A restart, if one came, would come long after the expiry is read.
    config.restart.backoff.initial = Duration::from_secs(3);
    (config, old, old_runs, managed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn problems_is_a_snapshot_to_resume_the_event_log_from() {
    let f = Fixture::new(vec![mock_def("mock-a", "ma", &[])], &[("a.ma", A)]);
    f.open("a.ma", A);
    let mut events = f.mgr.events(WS).subscribe(None).unwrap().events;
    f.start("mock-a").await;
    // Wait for the server's push; the snapshot then holds it.
    let seq = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let ev = events.next().await.unwrap().unwrap();
            if matches!(&ev.event, LspEvent::Diagnostics(d) if !d.diagnostics.is_empty()) {
                return ev.seq;
            }
        }
    })
    .await
    .expect("a push");

    let snapshot = f.mgr.problems(WS);
    assert!(snapshot.seq >= seq, "the snapshot is at or after the push");
    assert_eq!(snapshot.files.len(), 1);
    assert_eq!(snapshot.files[0].target, ws_target("a.ma"));
    assert!(!snapshot.files[0].diagnostics.is_empty());
    assert!(f.mgr.events(WS).subscribe(Some(snapshot.seq)).is_ok());
    assert!(f.mgr.problems("other").files.is_empty());
}
