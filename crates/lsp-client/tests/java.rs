// SPDX-License-Identifier: Apache-2.0

//! Eclipse JDT LS itself (#81), against the Java side of
//! `fixtures/checkout-service`: the Maven import, navigation (into the
//! project and the JDK), completion, diagnostics and rename, the
//! per-project `-data` folder kept across a restart (#465), and Kotlin's
//! class files left alone (ADR 0041).
//!
//! It **skips** (passes, saying so) when JDT LS or a Java runtime it runs
//! on is missing: CI has neither. Locally it finds JDT LS like Coqo does
//! (`jdtls` on `PATH`), or at `COQO_TEST_JDTLS` (the `bin/jdtls` of an
//! install). The fixture is built first with its `mvnw` (offline, so the
//! Maven repository must have its dependencies) on `COQO_TEST_JAVA_HOME`,
//! else `JAVA_HOME`: a JDK 21 or later. Without a build, the check that
//! the Kotlin classes survive is skipped.
//!
//! ```sh
//! COQO_TEST_JDTLS=/path/to/jdtls/bin/jdtls COQO_TEST_JAVA_HOME=/path/to/jdk21 \
//!   cargo test -p coqo-lsp-client --test java -- --nocapture
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use coqo_lsp_client::lang::java;
use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::lsp::{Severity, Target};

use common::{Session, WS, at, copy_dir, fixture, in_file, scratch};

/// How long JDT LS may take to import the fixture and answer.
const LOAD: Duration = Duration::from_secs(300);

const SERVICE: &str = "checkout-app/src/main/java/com/acme/checkout/CheckoutService.java";
const REPO: &str = "checkout-app/src/main/java/com/acme/checkout/OrderRepository.java";
const ORDER: &str = "checkout-core/src/main/java/com/acme/checkout/order/Order.java";
const RULE: &str =
    "checkout-core/src/main/java/com/acme/checkout/pricing/AbstractDiscountRule.java";
/// Java that uses no Kotlin: clean without #83's glue.
const MEMBERS: &str = "checkout-app/src/main/java/com/acme/checkout/InMemoryLoyaltyClient.java";
const LOYALTY: &str = "checkout-core/src/main/java/com/acme/checkout/loyalty/LoyaltyClient.java";

fn jdtls() -> Option<PathBuf> {
    common::find(&java::server(), "COQO_TEST_JDTLS")
}

/// Build the fixture with its `mvnw`, offline. Whether it built.
fn build(root: &Path) -> bool {
    let java_home =
        std::env::var_os("COQO_TEST_JAVA_HOME").or_else(|| std::env::var_os("JAVA_HOME"));
    let mut cmd = std::process::Command::new("nice");
    cmd.args(["-n", "19", "./mvnw", "-q", "-o", "-B", "test-compile"])
        .current_dir(root);
    if let Some(h) = java_home {
        cmd.env("JAVA_HOME", h);
    }
    match cmd.output() {
        Ok(o) if o.status.success() => true,
        Ok(o) => {
            let out = String::from_utf8_lossy(&o.stdout);
            let first = out.lines().find(|l| l.contains("ERROR")).unwrap_or("");
            eprintln!("mvnw test-compile failed (set COQO_TEST_JAVA_HOME to a JDK 21): {first}");
            false
        }
        Err(e) => {
            eprintln!("mvnw did not run: {e}");
            false
        }
    }
}

/// The class files of the Kotlin compiler (they carry `kotlin.Metadata`)
/// under `target/classes`.
fn kotlin_classes(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "class")
                && std::fs::read(&p).is_ok_and(|b| b.windows(17).any(|w| w == b"Lkotlin/Metadata;"))
            {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for m in ["checkout-core", "checkout-app"] {
        walk(&root.join(m).join("target/classes"), &mut out);
    }
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checkout_service_java() {
    let Some(program) = jdtls() else {
        eprintln!("skipped: JDT LS is not installed (set COQO_TEST_JDTLS)");
        return;
    };
    let dir = scratch("jdtls-fixture");
    let root = dir.join("checkout-service");
    copy_dir(&fixture("checkout-service"), &root);
    let built = build(&root);
    let kotlin_before = kotlin_classes(&root);
    let data = dir.join("data");
    let s = Session::start(
        vec![(java::server(), program)],
        root.clone(),
        data.clone(),
        LOAD,
    )
    .await;
    // The project's JDK (its `--release 21` needs one with `ct.sym`).
    if let Some(jdk) = std::env::var_os("COQO_TEST_JAVA_HOME") {
        s.host.set_option(
            java::ID,
            java::JDKS,
            serde_json::json!([PathBuf::from(jdk).display().to_string()]),
        );
    }

    let service = s.open(SERVICE);
    let order = s.open(ORDER);
    let members = s.open(MEMBERS);
    let loyalty = s.open(LOYALTY);
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let jdks = java::jdks(var("JAVA_HOME").as_deref(), var("HOME").as_deref());
    if let Err(why) = java::server_java(None, &jdks, 25) {
        eprintln!("skipped: {why}");
        return;
    }
    let t0 = Instant::now();
    s.enable(java::ID).await;
    let ready = t0.elapsed();
    let info = s.info(java::ID).await;
    assert_eq!(info.instances.len(), 1, "{info:?}");
    assert_eq!(Path::new(&info.instances[0].root), root);
    s.log(&format!(
        "ready (ServiceReady) in {:.1} s, rss {:?} MB",
        ready.as_secs_f64(),
        info.instances[0].rss_bytes.map(|b| b / 1_048_576)
    ));
    // Its workspace is under the data folder, per project.
    let state = java::project_state(Some(&data), &root);
    assert!(state.join("workspace").is_dir() && state.join("configuration").is_dir());
    let (svc, ord, mem, loy) = (s.doc(SERVICE), s.doc(ORDER), s.doc(MEMBERS), s.doc(LOYALTY));

    // Definition, Java to Java across modules: `orders.create(req)`.
    let p = at(&service, "orders.create(req)", 0, "orders.".len());
    let t = Instant::now();
    s.until(
        "definition",
        || s.mgr.definition(None, &svc, p),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, REPO)),
    )
    .await
    .unwrap();
    s.log(&format!(
        "first definition after ready: {} ms",
        t.elapsed().as_millis()
    ));
    let p = at(&service, "order.applyDiscount", 0, "order.".len());
    let d = s
        .until(
            "definition in another module",
            || s.mgr.definition(None, &svc, p),
            |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, ORDER)),
        )
        .await
        .unwrap();
    let l = &d.locations[0];
    assert_eq!(
        l.selection.unwrap_or(l.range).start.line,
        at(&order, "public void applyDiscount(", 0, 0).line
    );
    // A warm definition.
    let t = Instant::now();
    for _ in 0..10 {
        s.mgr.definition(None, &svc, p).await.unwrap();
    }
    s.log(&format!(
        "warm definition: {:.1} ms each",
        t.elapsed().as_secs_f64() * 100.0
    ));

    // Into the JDK: a read-only `jdt://` class.
    let p = at(&service, "BigDecimal discount", 0, 1);
    let jdk = s
        .until(
            "definition into the JDK",
            || s.mgr.definition(None, &svc, p),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(|l| {
                        matches!(&l.target, Target::Virtual { binary_name: Some(b), .. } if b == "java.math.BigDecimal")
                    })
                })
            },
        )
        .await
        .unwrap();
    let uri = &jdk.locations[0].uri;
    let text = s.mgr.virtual_document(WS, java::ID, uri).await.unwrap();
    assert!(
        text.text.contains("class BigDecimal"),
        "{}",
        &text.text[..text.text.len().min(300)]
    );

    // References of a Java method, from Java (Kotlin's are #83's).
    let p = at(
        &order,
        "public BigDecimal subtotal()",
        0,
        "public BigDecimal ".len(),
    );
    let refs = s
        .until(
            "references",
            || s.mgr.references(None, &ord, p, false),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, SERVICE) && in_file(&r.locations, RULE))
            },
        )
        .await
        .unwrap();
    s.log(&format!("references of subtotal: {}", refs.locations.len()));

    // Completion on a Java receiver.
    let p = at(&service, "order.applyDiscount", 0, "order.".len());
    let c = s
        .until(
            "completion",
            || s.mgr.completion(None, &svc, p, Some(".")),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    ["subtotal", "applyDiscount", "getId"]
                        .iter()
                        .all(|w| r.items.iter().any(|i| i.label.starts_with(w)))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", c.items.len()));

    // Diagnostics: Java that uses no Kotlin is clean, then a type error
    // in the unsaved buffer shows.
    let errors = |r: &coqo_protocol::methods::lsp::DiagnosticsResult| {
        r.diagnostics
            .iter()
            .filter(|d| d.severity == Some(Severity::Error))
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    };
    let clean = s
        .until(
            "diagnostics (clean)",
            || s.mgr.diagnostics(&mem),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.problems.is_empty() && errors(r).is_empty())
            },
        )
        .await
        .unwrap();
    assert!(errors(&clean).is_empty(), "{:?}", errors(&clean));
    let anchor = "        this.extraMembers = extraMembers;\n";
    let off = members.find(anchor).unwrap();
    let bad = "        int broken = \"no\";\n";
    s.mgr
        .change_doc(WS, &root.join(MEMBERS), &[TextEdit::new(off..off, bad)], 1)
        .unwrap();
    s.until(
        "diagnostics (an error)",
        || s.mgr.diagnostics(&mem),
        |r| {
            r.as_ref().is_ok_and(|r| {
                errors(r)
                    .iter()
                    .any(|m| m.contains("String") && m.contains("int"))
            })
        },
    )
    .await
    .unwrap();
    s.mgr
        .change_doc(
            WS,
            &root.join(MEMBERS),
            &[TextEdit::new(off..off + bad.len(), "")],
            2,
        )
        .unwrap();
    assert_eq!(s.mgr.doc_text(WS, &root.join(MEMBERS)).unwrap(), members);
    s.until(
        "diagnostics (clean again)",
        || s.mgr.diagnostics(&mem),
        |r| r.as_ref().is_ok_and(|r| errors(r).is_empty()),
    )
    .await
    .unwrap();

    // Rename an interface method: the declaration and its implementation.
    let p = at(&loyalty, "boolean isMember(", 0, "boolean ".len());
    let edit = s
        .until(
            "rename",
            || s.mgr.rename(&loy, p, "isLoyal", false),
            |r| r.as_ref().is_ok_and(|r| r.files.len() >= 2),
        )
        .await
        .unwrap();
    let files: Vec<String> = edit
        .files
        .iter()
        .filter_map(|f| match &f.target {
            Target::Workspace { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect();
    assert!(files.iter().any(|f| f == LOYALTY), "{files:?}");
    assert!(files.iter().any(|f| f == MEMBERS), "{files:?}");
    assert!(
        edit.files
            .iter()
            .all(|f| f.edits.iter().all(|e| e.text == "isLoyal"))
    );

    // JDT LS's build left the Kotlin compiler's classes alone.
    if built {
        assert!(!kotlin_before.is_empty());
        assert_eq!(
            kotlin_classes(&root),
            kotlin_before,
            "JDT LS deleted Kotlin classes"
        );
        s.log(&format!("{} Kotlin classes kept", kotlin_before.len()));
    } else {
        s.log("skipped the Kotlin classes check: the fixture did not build");
    }

    // Off and on again: the same workspace folder, imported already.
    s.mgr.stop(WS, java::ID).await.unwrap();
    assert!(state.join("workspace").is_dir(), "kept when stopped");
    let t0 = Instant::now();
    s.enable(java::ID).await;
    s.log(&format!(
        "ready again in {:.1} s",
        t0.elapsed().as_secs_f64()
    ));
    let p = at(&service, "orders.create(req)", 0, "orders.".len());
    s.until(
        "definition after a restart",
        || s.mgr.definition(None, &svc, p),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, REPO)),
    )
    .await
    .unwrap();
    s.mgr.stop(WS, java::ID).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
