// SPDX-License-Identifier: Apache-2.0

//! JetBrains kotlin-lsp itself (#82), against the Kotlin side of
//! `fixtures/checkout-service`: the Maven import, navigation within Kotlin,
//! into Java sources and into libraries, references from both languages,
//! completion and (pulled) diagnostics, and its system path per project.
//!
//! It **skips** (passes, saying so) when kotlin-lsp is missing: CI has none.
//! Locally it finds it like Coqo does (`kotlin-lsp`, `intellij-server` on
//! `PATH`), or at `COQO_TEST_KOTLIN_LSP` (the `bin/intellij-server` of the
//! standalone archive). The first run indexes the JDK and the Maven
//! dependencies into `~/.cache/JetBrains/IntelliJServer/` (about 30 s);
//! later runs start warm.
//!
//! ```sh
//! COQO_TEST_KOTLIN_LSP=/path/to/kotlin-server/bin/intellij-server \
//!   cargo test -p coqo-lsp-client --test kotlin -- --nocapture
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use coqo_lsp_client::lang::kotlin;
use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::lsp::{Severity, Target};

use common::{Session, WS, at, copy_dir, fixture, in_file, scratch};

/// How long kotlin-lsp may take to import the fixture and answer (a first
/// run indexes the JDK and the dependencies).
const LOAD: Duration = Duration::from_secs(300);

const SERVICE: &str = "checkout-app/src/main/kotlin/com/acme/checkout/DiscountService.kt";
const LINE: &str = "checkout-core/src/main/kotlin/com/acme/checkout/order/OrderLine.kt";
const MONEY: &str = "checkout-core/src/main/kotlin/com/acme/checkout/pricing/Money.kt";
const ORDER: &str = "checkout-core/src/main/java/com/acme/checkout/order/Order.java";
const ORDER_TEST: &str = "checkout-core/src/test/kotlin/com/acme/checkout/order/OrderTest.kt";

fn kotlin_lsp() -> Option<PathBuf> {
    common::find(&kotlin::server(), "COQO_TEST_KOTLIN_LSP")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checkout_service_kotlin() {
    let Some(program) = kotlin_lsp() else {
        eprintln!("skipped: kotlin-lsp is not installed (set COQO_TEST_KOTLIN_LSP)");
        return;
    };
    let dir = scratch("kotlin-lsp-fixture");
    let root = dir.join("checkout-service");
    copy_dir(&fixture("checkout-service"), &root);
    let data = dir.join("data");
    let s = Session::start(
        vec![(kotlin::server(), program)],
        root.clone(),
        data.clone(),
        LOAD,
    )
    .await;

    let service = s.open(SERVICE);
    let line = s.open(LINE);
    let money = s.open(MONEY);
    let t0 = Instant::now();
    s.enable(kotlin::ID).await;
    let info = s.info(kotlin::ID).await;
    assert_eq!(info.instances.len(), 1, "{info:?}");
    assert_eq!(Path::new(&info.instances[0].root), root);
    s.log(&format!(
        "ready (import FINISHED) in {:.1} s, rss {:?} MB, version {:?}",
        t0.elapsed().as_secs_f64(),
        info.instances[0].rss_bytes.map(|b| b / 1_048_576),
        info.command.version
    ));
    // Its system path is under the data folder, per project.
    assert!(
        kotlin::system_path(Some(&data), &root)
            .join("system")
            .is_dir()
    );
    let (svc, ln, mon) = (s.doc(SERVICE), s.doc(LINE), s.doc(MONEY));

    // Kotlin to Kotlin across modules: `roundToCents(` in OrderLine.
    let p = at(&line, "= roundToCents(", 0, 2);
    let t = Instant::now();
    s.until(
        "definition (Kotlin)",
        || s.mgr.definition(None, &ln, p),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, MONEY)),
    )
    .await
    .unwrap();
    s.log(&format!(
        "first definition after ready: {} ms",
        t.elapsed().as_millis()
    ));
    // Kotlin to Java source: `order.subtotal()`.
    let p = at(&service, "order.subtotal()", 0, "order.".len());
    s.until(
        "definition (into Java)",
        || s.mgr.definition(None, &svc, p),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, ORDER)),
    )
    .await
    .unwrap();
    let t = Instant::now();
    for _ in 0..10 {
        s.mgr.definition(None, &svc, p).await.unwrap();
    }
    s.log(&format!(
        "warm definition: {:.1} ms each",
        t.elapsed().as_secs_f64() * 100.0
    ));

    // Into a library: `BigDecimal`, read-only.
    let p = at(&money, "BigDecimal", 1, 1);
    let lib = s
        .until(
            "definition into the JDK",
            || s.mgr.definition(None, &mon, p),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations
                        .iter()
                        .any(|l| !matches!(l.target, Target::Workspace { .. }))
                })
            },
        )
        .await
        .unwrap();
    let l = &lib.locations[0];
    s.log(&format!("library target: {:?}", l.target));
    if let Target::Virtual {
        fetchable: true, ..
    } = &l.target
    {
        let text = s
            .mgr
            .virtual_document(WS, kotlin::ID, &l.uri)
            .await
            .unwrap();
        assert!(
            text.text.contains("BigDecimal"),
            "{}",
            &text.text[..text.text.len().min(300)]
        );
    }

    // References of a top-level function, from Kotlin and from Java.
    let p = at(&money, "fun roundToCents(", 0, "fun ".len());
    let refs = s
        .until(
            "references",
            || s.mgr.references(None, &mon, p, false),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, LINE) && in_file(&r.locations, ORDER))
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "references of roundToCents: {}",
        refs.locations.len()
    ));

    // Completion on a Java receiver, in Kotlin.
    let p = at(&service, "order.subtotal()", 0, "order.".len());
    let c = s
        .until(
            "completion",
            || s.mgr.completion(None, &svc, p, Some(".")),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    ["subtotal", "itemCount"]
                        .iter()
                        .all(|w| r.items.iter().any(|i| i.label.starts_with(w)))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", c.items.len()));

    // Diagnostics (pulled): Kotlin using Java is clean, then a type error in
    // the unsaved buffer shows, then it is clean again.
    let errors = |r: &coqo_protocol::methods::lsp::DiagnosticsResult| {
        r.diagnostics
            .iter()
            .filter(|d| d.severity == Some(Severity::Error))
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    };
    s.until(
        "diagnostics (clean)",
        || s.mgr.diagnostics(&svc),
        |r| {
            r.as_ref()
                .is_ok_and(|r| r.problems.is_empty() && errors(r).is_empty())
        },
    )
    .await
    .unwrap();
    let anchor = "        val subtotal = order.subtotal()\n";
    let off = service.find(anchor).unwrap();
    let bad = "        val broken: Int = \"no\"\n";
    s.mgr
        .change_doc(WS, &root.join(SERVICE), &[TextEdit::new(off..off, bad)], 1)
        .unwrap();
    let e = s
        .until(
            "diagnostics (an error)",
            || s.mgr.diagnostics(&svc),
            |r| r.as_ref().is_ok_and(|r| !errors(r).is_empty()),
        )
        .await
        .unwrap();
    s.log(&format!("errors: {:?}", errors(&e)));
    s.mgr
        .change_doc(
            WS,
            &root.join(SERVICE),
            &[TextEdit::new(off..off + bad.len(), "")],
            2,
        )
        .unwrap();
    s.until(
        "diagnostics (clean again)",
        || s.mgr.diagnostics(&svc),
        |r| r.as_ref().is_ok_and(|r| errors(r).is_empty()),
    )
    .await
    .unwrap();

    // A test source set, from disk (no buffer).
    let test = std::fs::read_to_string(root.join(ORDER_TEST)).unwrap();
    let p = at(&test, "OrderLine(", 0, 1);
    let tst = s.doc(ORDER_TEST);
    s.until(
        "definition from a test",
        || s.mgr.definition(None, &tst, p),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, LINE)),
    )
    .await
    .unwrap();

    s.mgr.stop(WS, kotlin::ID).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
