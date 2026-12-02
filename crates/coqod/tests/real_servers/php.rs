// SPDX-License-Identifier: Apache-2.0

//! The real-server checklist of #624: PHP on Intelephense.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use coqo_protocol::methods::intellisense::{self as ism, LanguageState};
use coqo_protocol::methods::lsp::{self as lspm, AtParams, Pos, ReferencesParams};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams};

use super::{Checks, ask_until, copy_tree, daemon_on, enabled, listed, repo, row, settle};

// ---------------------------------------------------------------------
// PHP (#624): Intelephense, on `fixtures/php-app`.
// ---------------------------------------------------------------------

/// The `(line, col)` of the first `needle` in `text`, `shift` columns in.
fn php_at(text: &str, needle: &str, shift: usize) -> Pos {
    let i = text
        .find(needle)
        .unwrap_or_else(|| panic!("no `{needle}` in the file"));
    let line = text[..i].matches('\n').count();
    let col = i - text[..i].rfind('\n').map_or(0, |n| n + 1) + shift;
    Pos::new(line as u32, col as u32)
}

/// The #624 checklist for Intelephense, through the daemon, on
/// `fixtures/php-app` plus a package under `vendor/`.
///
/// Coqo never downloads Intelephense, so install it into a scratch folder
/// (`npm i intelephense` there) and point at it:
/// - `COQO_CHECKLIST_INTELEPHENSE`: the `intelephense` binary (required).
/// - `COQO_SMOKE_DATA_DIR`, `COQO_SMOKE_BUDGET`: as for the smoke tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 and COQO_CHECKLIST_INTELEPHENSE (see docs/testing.md)"]
async fn checklist_intelephense() {
    use coqo_protocol::methods::buffer as bufm;
    use futures_util::StreamExt as _;
    if !enabled() {
        return;
    }
    let Some(bin) = std::env::var_os("COQO_CHECKLIST_INTELEPHENSE") else {
        eprintln!("skipped: set COQO_CHECKLIST_INTELEPHENSE=<path to intelephense>");
        return;
    };
    let budget = Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(300),
    );
    let ask = Duration::from_secs(60);
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    copy_tree(&repo().join("fixtures/php-app"), &project);
    // A Composer package under vendor/, and a method of the project using it.
    let pkg = project.join("vendor/acme/greeter/src");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("Greeter.php"),
        "<?php\n\nnamespace Acme\\Greeter;\n\nclass Greeter\n{\n    /** Greet someone by name. */\n    public function hello(string $name): string\n    {\n        return \"Hello, $name\";\n    }\n}\n",
    )
    .unwrap();
    let file = "app/Services/CheckoutService.php".to_owned();
    let path = project.join(&file);
    let src = std::fs::read_to_string(&path)
        .unwrap()
        .replace(
            "use App\\Contracts\\PaymentGateway;",
            "use Acme\\Greeter\\Greeter;\nuse App\\Contracts\\PaymentGateway;",
        )
        .replacen(
            "    public function withTax",
            "    public function greet(string $who): string\n    {\n        return (new Greeter())->hello($who);\n    }\n\n    public function withTax",
            1,
        );
    std::fs::write(&path, &src).unwrap();

    let settings = format!(
        "[intellisense]\nphp.server = \"intelephense\"\n\n[lsp.intelephense]\ncommand = \"{}\"\n",
        Path::new(&bin).display()
    );
    let (daemon, client) = daemon_on(tmp.path(), &data, &settings, "checklist-intelephense").await;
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

    // 1. Switched on, startup ends visibly.
    let before = row(&client, &wid, "php").await;
    client
        .request::<ism::Set>(ism::SetParams {
            workspace: wid.clone(),
            language: before.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    let (ready, took) = settle(&client, &wid, "php", budget).await;
    checks.add(
        "ready",
        ready.server == "intelephense" && ready.state == LanguageState::Ready,
        format!(
            "runs {}, {:?} after {:.1}s, message {:?} (before: {:?})",
            ready.server,
            ready.state,
            took.as_secs_f64(),
            ready.message,
            before.state
        ),
    );
    assert_eq!(ready.state, LanguageState::Ready, "never ready: {ready:?}");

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
    let text = opened.text.clone();
    let at = |p: Pos, rev: Option<u64>| AtParams {
        workspace: wid.clone(),
        root,
        path: file.clone(),
        at: p,
        rev,
    };
    let doc = |rev: Option<u64>| lspm::DocParams {
        workspace: wid.clone(),
        root,
        path: file.clone(),
        rev,
    };

    // 2. Outline.
    let outline = ask_until(
        ask,
        || client.request::<lspm::DocumentSymbols>(doc(None)),
        |r| r.as_ref().is_ok_and(|r| !r.symbols.is_empty()),
    )
    .await;
    let class = outline.as_ref().ok().and_then(|o| {
        o.symbols
            .iter()
            .find(|s| s.name == "CheckoutService")
            .map(|s| s.children.len())
    });
    checks.add(
        "outline",
        class.is_some_and(|n| n >= 3),
        format!("CheckoutService members: {class:?}"),
    );

    // 3. Definition: into the project, and into vendor/.
    let to_gateway = php_at(&text, "PaymentGateway $gateway", 3);
    let project_def = ask_until(
        ask,
        || client.request::<lspm::Definition>(at(to_gateway, None)),
        |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
    )
    .await;
    checks.add(
        "definition in the project",
        project_def.as_ref().is_ok_and(|r| {
            r.locations.iter().any(|l| {
                matches!(&l.target, lspm::Target::Workspace { path, .. }
                    if path.ends_with("Contracts/PaymentGateway.php"))
            })
        }),
        format!("PaymentGateway: {}", listed(&project_def)),
    );
    let to_hello = php_at(&text, "->hello(", 3);
    let vendor_def = ask_until(
        ask,
        || client.request::<lspm::Definition>(at(to_hello, None)),
        |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
    )
    .await;
    checks.add(
        "definition into vendor/",
        vendor_def.as_ref().is_ok_and(|r| {
            r.locations.iter().any(|l| {
                matches!(&l.target, lspm::Target::Workspace { path, .. }
                    if path.starts_with("vendor/acme/greeter/"))
            })
        }),
        format!("hello: {}", listed(&vendor_def)),
    );

    // 4. Hover, and references.
    let to_with_tax = php_at(&text, "$this->withTax(", 8);
    let hover = ask_until(
        ask,
        || client.request::<lspm::HoverInfo>(at(to_with_tax, None)),
        |r| r.as_ref().is_ok_and(|r| !r.hovers.is_empty()),
    )
    .await;
    let shown = hover
        .as_ref()
        .ok()
        .and_then(|h| h.hovers.first())
        .map(|h| h.contents.value.replace('\n', "⏎"));
    checks.add(
        "hover",
        shown.as_deref().is_some_and(|s| s.contains("withTax")),
        format!("withTax: {shown:?}"),
    );
    let references = || {
        client.request::<lspm::References>(ReferencesParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            at: to_with_tax,
            rev: None,
            include_declaration: true,
        })
    };
    let refs = ask_until(ask, references, |r| {
        r.as_ref().is_ok_and(|r| r.locations.len() >= 2)
    })
    .await;
    checks.add(
        "references",
        refs.as_ref().is_ok_and(|r| r.locations.len() >= 2),
        format!("withTax: {}", listed(&refs)),
    );

    // 5. Completion after `$this->`.
    let after_arrow = php_at(&text, "$this->withTax(", 7);
    let c = client
        .request::<lspm::Completion>(lspm::CompletionParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            at: after_arrow,
            rev: None,
            trigger: Some(">".into()),
        })
        .await;
    checks.add(
        "completion",
        c.as_ref()
            .is_ok_and(|c| c.items.iter().any(|i| i.label.contains("withTax"))),
        format!(
            "after `$this->`: {:?}",
            c.as_ref().map(|c| (
                c.items.len(),
                c.items
                    .iter()
                    .take(5)
                    .map(|i| i.label.clone())
                    .collect::<Vec<_>>()
            ))
        ),
    );

    // 6. Diagnostics on unsaved text, and clearing after the fix.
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
    let body = text.find("return $this->gateway").unwrap();
    let broken = "$coqoBroken = ;\n        ";
    let errors = |r: &lspm::DiagnosticsResult| {
        r.diagnostics
            .iter()
            .filter(|d| d.severity == Some(lspm::Severity::Error))
            .map(|d| format!("{}: {}", d.range.start.line + 1, d.message))
            .collect::<Vec<_>>()
    };
    let has_error = |r: &Result<lspm::DiagnosticsResult, _>| {
        r.as_ref().is_ok_and(|r| {
            r.diagnostics
                .iter()
                .any(|d| d.severity == Some(lspm::Severity::Error))
        })
    };
    edit(vec![bufm::TextEdit::insert(body, broken)], &mut rev).await;
    let t = Instant::now();
    let shown = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        has_error,
    )
    .await;
    checks.add(
        "diagnostics appear",
        has_error(&shown),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            shown.as_ref().map(errors)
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
        |r| !has_error(r),
    )
    .await;
    checks.add(
        "diagnostics clear",
        cleared.is_ok() && !has_error(&cleared),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            cleared.as_ref().map(errors)
        ),
    );

    // 7. Format: an over-indented statement comes back.
    let extra = "      ";
    edit(vec![bufm::TextEdit::insert(body, extra)], &mut rev).await;
    let formatted = client
        .request::<lspm::Format>(lspm::FormatParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            range: None,
            rev: Some(rev),
            tab_size: 4,
            insert_spaces: true,
            file_indent: false,
            apply: false,
        })
        .await;
    checks.add(
        "format",
        formatted.as_ref().is_ok_and(|f| !f.edits.is_empty()),
        format!(
            "{:?}",
            formatted.as_ref().map(|f| (
                f.server.clone(),
                f.edits.len(),
                f.edits
                    .iter()
                    .take(3)
                    .map(|e| (e.range.start, e.text.clone()))
                    .collect::<Vec<_>>(),
                f.problems.clone()
            ))
        ),
    );

    println!("CHECKLIST intelephense on fixtures/php-app ({file})");
    for (item, pass, detail) in &checks.0 {
        println!(
            "CHECK {item}: {} — {detail}",
            if *pass { "pass" } else { "FAIL" }
        );
    }
    drop(daemon);
    let failed: Vec<&str> = checks
        .0
        .iter()
        .filter(|l| !l.1)
        .map(|l| l.0.as_str())
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}
