// SPDX-License-Identifier: Apache-2.0

//! JetBrains kotlin-lsp itself (#82), against the Kotlin side of
//! `fixtures/checkout-service`: the Maven import ends ready with no notice,
//! navigation within Kotlin, into Java sources and into libraries,
//! references from both languages, hover, completion and (pulled)
//! diagnostics, its system folder per project; and a Maven import that
//! fails ends ready with a notice that says so.
//!
//! It **skips** (passes, saying so) when kotlin-lsp is missing: CI has none.
//! Locally it finds it at `COQO_TEST_KOTLIN_LSP` (the `bin/intellij-server`
//! of the standalone archive), else like Coqo does (`kotlin-lsp` on
//! `PATH`, then Coqo's own install under its data folder, which the ⚡ bolt
//! makes). The first run indexes the JDK and the Maven dependencies; later
//! runs start warm.
//!
//! ```sh
//! COQO_TEST_KOTLIN_LSP=/path/to/kotlin-server/bin/intellij-server \
//!   cargo test -p coqo-lsp-client --test kotlin -- --nocapture --test-threads=1
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use coqo_lsp_client::lang::kotlin;
use coqo_lsp_client::registry::{Lookup, resolve};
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

/// Coqo's data folder, where the bolt installs servers.
fn coqo_data() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        return Some(home.join("Library/Application Support/Coqo"));
    }
    Some(
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("coqo"),
    )
}

fn kotlin_lsp() -> Option<PathBuf> {
    common::find(&kotlin::server(), "COQO_TEST_KOTLIN_LSP").or_else(|| {
        let lookup = Lookup {
            managed: coqo_data().map(|d| d.join("language-servers")),
            ..Lookup::default()
        };
        resolve(&kotlin::server(), &lookup).program
    })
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
    let inst = &info.instances[0];
    assert_eq!(Path::new(&inst.root), root);
    // The import worked: ready, and nothing to say (#82).
    assert_eq!(inst.notice, None, "{inst:?}");
    s.log(&format!(
        "ready (import FINISHED) in {:.1} s, rss {:?} MB, version {:?}",
        t0.elapsed().as_secs_f64(),
        inst.rss_bytes.map(|b| b / 1_048_576),
        info.command.version
    ));
    // Its system folder is under the data folder, per project (#521).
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

    // Hover: the signature and its KDoc.
    let p = at(&service, "roundToCents(discount", 0, 1);
    let h = s
        .until(
            "hover",
            || s.mgr.hover(None, &svc, p),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.hovers.iter().any(|h| {
                        h.contents.value.contains("BigDecimal")
                            && h.contents.value.contains("Rounds an amount")
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("hover: {:?}", h.hovers[0].contents.value));

    // Into a library (the JDK's `BigDecimal`), its text read-only.
    let p = at(&money, "BigDecimal", 1, 1);
    let lib = s
        .until(
            "definition into a library",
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

/// A Maven import that fails (a pom.xml that is not XML) ends ready, with
/// a notice that says the import failed (#82). kotlin-lsp 271 reports it as
/// phase `FINISHED` with the folder `FAILED`; before, the instance was
/// ready with nothing to say, and every click found nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_maven_import_is_ready_with_a_notice() {
    let Some(program) = kotlin_lsp() else {
        eprintln!("skipped: kotlin-lsp is not installed (set COQO_TEST_KOTLIN_LSP)");
        return;
    };
    let dir = scratch("kotlin-lsp-broken");
    let root = dir.join("broken-pom");
    let checkout = fixture("checkout-service");
    std::fs::create_dir_all(root.join(".mvn/wrapper")).unwrap();
    std::fs::create_dir_all(root.join("src/main/kotlin")).unwrap();
    std::fs::copy(checkout.join("mvnw"), root.join("mvnw")).unwrap();
    std::fs::copy(
        checkout.join(".mvn/wrapper/maven-wrapper.properties"),
        root.join(".mvn/wrapper/maven-wrapper.properties"),
    )
    .unwrap();
    std::fs::write(
        root.join("pom.xml"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>a</groupId>\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/main/kotlin/Main.kt"),
        "fun main() = println(\"hi\")\n",
    )
    .unwrap();
    let s = Session::start(
        vec![(kotlin::server(), program)],
        root.clone(),
        dir.join("data"),
        LOAD,
    )
    .await;
    s.open("src/main/kotlin/Main.kt");
    let t0 = Instant::now();
    s.enable(kotlin::ID).await;
    let info = s.info(kotlin::ID).await;
    let notice = info.instances[0].notice.clone().unwrap_or_default();
    s.log(&format!(
        "ready in {:.1} s: {notice}",
        t0.elapsed().as_secs_f64()
    ));
    assert!(
        notice.starts_with("The Maven import of the project failed"),
        "{notice:?}"
    );
    s.mgr.stop(WS, kotlin::ID).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
