// SPDX-License-Identifier: Apache-2.0

//! gopls (#449), against a scratch copy of `fixtures/go-service`.
//!
//! **Skips** (passes, saying so) when gopls or `go` is missing, as on CI.
//! Locally it finds gopls on `PATH`, or at `COQO_TEST_GOPLS`:
//!
//! ```sh
//! GOBIN=/some/tools/bin go install golang.org/x/tools/gopls@v0.23.0  # lang/go.rs BY_GO, per Go
//! COQO_TEST_GOPLS=/some/tools/bin/gopls \
//!   cargo test -p coqo-lsp-client --test go -- --nocapture
//! ```

mod common;

use std::time::Duration;

use coqo_lsp_client::lang::go;
use coqo_protocol::methods::buffer::TextEdit;

use common::{Session, WS, at, copy_dir, fixture, in_file, scratch};

const LOAD: Duration = Duration::from_secs(180);

const STORE: &str = "store/store.go";
const MEMORY: &str = "store/memory/memory.go";
const AUDIT: &str = "store/audit/audit.go";
const BILLING: &str = "billing/billing.go";
const BILLING_TEST: &str = "billing/billing_test.go";
const MAIN: &str = "cmd/server/main.go";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gopls_on_the_go_service() {
    let Some(gopls) = common::find(&go::server(), "COQO_TEST_GOPLS") else {
        eprintln!("skipped: gopls is not installed (set COQO_TEST_GOPLS)");
        return;
    };
    if !std::process::Command::new("go")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("skipped: gopls needs the go command on PATH");
        return;
    }
    let dir = scratch("go-service");
    let root = dir.join("go-service");
    copy_dir(&fixture("go-service"), &root);
    let s = Session::start(
        vec![(go::server(), gopls)],
        root.clone(),
        dir.join("data"),
        LOAD,
    )
    .await;

    let store = s.open(STORE);
    let memory = s.open(MEMORY);
    let billing = s.open(BILLING);
    let main = s.open(MAIN);
    s.open(AUDIT);
    s.open(BILLING_TEST);
    s.enable(go::ID).await;
    let (st, mem, bil, mn) = (s.doc(STORE), s.doc(MEMORY), s.doc(BILLING), s.doc(MAIN));

    // Definition: `s.Orders.Get(` goes to the interface's method; `withTax`
    // to its function.
    let at_get = at(&billing, "Orders.Get(", 0, "Orders.".len());
    s.until(
        "definition (interface method)",
        || s.mgr.definition(None, &bil, at_get),
        |r| {
            r.as_ref()
                .is_ok_and(|r| in_file(&r.locations, STORE) && !in_file(&r.locations, MEMORY))
        },
    )
    .await
    .unwrap();
    let at_tax = at(&billing, "withTax(o.Cents)", 0, 2);
    s.until(
        "definition (function)",
        || s.mgr.definition(None, &bil, at_tax),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, BILLING)),
    )
    .await
    .unwrap();

    // References of `Store`: billing, memory's users, audit and the tests.
    let at_store = at(&store, "type Store interface", 0, "type ".len());
    let refs = s
        .until(
            "references",
            || s.mgr.references(None, &st, at_store, true),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, BILLING) && in_file(&r.locations, AUDIT))
            },
        )
        .await
        .unwrap();
    s.log(&format!("references of Store: {}", refs.locations.len()));
    // A method's references include the test files' calls.
    let at_total = at(&billing, "Total(id string)", 0, 0);
    let refs = s
        .until(
            "references (method, tests)",
            || s.mgr.references(None, &bil, at_total, true),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, BILLING_TEST))
            },
        )
        .await
        .unwrap();
    s.log(&format!("references of Total: {}", refs.locations.len()));

    // Implementations: the interface has two, in other packages.
    let imps = s
        .until(
            "implementation (interface)",
            || s.mgr.implementation(None, &st, at_store),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, MEMORY) && in_file(&r.locations, AUDIT))
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "implementations of Store: {}",
        imps.locations.len()
    ));
    // ...and the interface method's implementations are the methods.
    let at_iface_get = at(&store, "Get(id string)", 0, 0);
    s.until(
        "implementation (method)",
        || s.mgr.implementation(None, &st, at_iface_get),
        |r| {
            r.as_ref()
                .is_ok_and(|r| in_file(&r.locations, MEMORY) && in_file(&r.locations, AUDIT))
        },
    )
    .await
    .unwrap();
    // From a type to the interfaces it implements.
    let at_mem = at(&memory, "type Memory struct", 0, "type ".len());
    s.until(
        "implementation (type to interface)",
        || s.mgr.implementation(None, &mem, at_mem),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, STORE)),
    )
    .await
    .unwrap();

    // Hover: the signature and the doc comment.
    let at_receipt = at(&main, "svc.Receipt(", 0, "svc.".len());
    s.until(
        "hover",
        || s.mgr.hover(None, &mn, at_receipt),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.hovers
                    .iter()
                    .any(|h| h.contents.value.contains("Receipt"))
            })
        },
    )
    .await
    .unwrap();

    // Completion of a struct's members after `m.`.
    let probe = format!("{billing}\nfunc probe(s *Service) {{ s. }}\n");
    s.mgr
        .change_doc(
            WS,
            &root.join(BILLING),
            &[TextEdit::new(0..billing.len(), &probe)],
            1,
        )
        .unwrap();
    let at_dot = at(&probe, "s. }", 0, 2);
    let c = s
        .until(
            "completion",
            || s.mgr.completion(None, &bil, at_dot, Some(".")),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    ["Orders", "Total", "Receipt"]
                        .iter()
                        .all(|w| r.items.iter().any(|i| i.label == *w))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", c.items.len()));

    // Diagnostics: an unused variable in the unsaved buffer.
    let bad = format!("{billing}\nfunc broken() {{ x := 1 }}\n");
    s.mgr
        .change_doc(
            WS,
            &root.join(BILLING),
            &[TextEdit::new(0..probe.len(), &bad)],
            2,
        )
        .unwrap();
    s.until(
        "diagnostics",
        || s.mgr.diagnostics(&bil),
        |r| {
            r.as_ref()
                .is_ok_and(|r| r.diagnostics.iter().any(|d| d.message.contains("not used")))
        },
    )
    .await
    .unwrap();
    s.mgr
        .change_doc(
            WS,
            &root.join(BILLING),
            &[TextEdit::new(0..bad.len(), &billing)],
            3,
        )
        .unwrap();

    // Call hierarchy: Total is called by Receipt (and the test), and
    // Receipt by main.
    let at_total = at(&billing, "Total(id string)", 0, 0);
    let prep = s
        .until(
            "prepare call hierarchy",
            || s.mgr.prepare_call_hierarchy(&bil, at_total),
            |r| r.as_ref().is_ok_and(|r| !r.items.is_empty()),
        )
        .await
        .unwrap();
    let incoming = s
        .mgr
        .incoming_calls(WS, &prep.items[0].handle)
        .await
        .unwrap();
    let names: Vec<&str> = incoming
        .calls
        .iter()
        .map(|c| c.item.name.as_str())
        .collect();
    s.log(&format!("callers of Total: {names:?}"));
    assert!(names.iter().any(|n| n.contains("Receipt")), "{names:?}");
    let outgoing = s
        .mgr
        .outgoing_calls(WS, &prep.items[0].handle)
        .await
        .unwrap();
    let callees: Vec<&str> = outgoing
        .calls
        .iter()
        .map(|c| c.item.name.as_str())
        .collect();
    s.log(&format!("callees of Total: {callees:?}"));
    assert!(callees.iter().any(|n| n.contains("withTax")), "{callees:?}");

    // Type hierarchy, if this gopls has it: the interface's subtypes.
    match s.mgr.prepare_type_hierarchy(&st, at_store).await {
        Ok(p) if !p.items.is_empty() => {
            let subs = s.mgr.subtypes(WS, &p.items[0].handle).await.unwrap();
            s.log(&format!(
                "subtypes of Store: {:?}",
                subs.items.iter().map(|i| &i.name).collect::<Vec<_>>()
            ));
        }
        other => s.log(&format!("type hierarchy: {other:?}")),
    }

    // Workspace symbols across packages.
    let syms = s
        .until(
            "workspace symbols",
            || s.mgr.workspace_symbols(None, WS, "Memory", 50),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.symbols.iter().any(|y| y.name.contains("Memory")))
            },
        )
        .await
        .unwrap();
    s.log(&format!("symbols for Memory: {}", syms.symbols.len()));

    // Formatting is gopls's gofmt.
    let ugly = "package billing\n\nfunc   ugly( a int ,b int ) int {\nreturn a+b }\n";
    std::fs::write(root.join("billing/ugly.go"), ugly).unwrap();
    s.open("billing/ugly.go");
    let fmt = s
        .mgr
        .format(&s.doc("billing/ugly.go"), None, (4, false), true)
        .await
        .unwrap();
    assert_eq!(fmt.server.as_deref(), Some(go::ID), "{fmt:?}");
    let pretty = std::fs::read_to_string(root.join("billing/ugly.go")).unwrap();
    s.log(&format!("gofmt: {ugly:?} -> {pretty:?}"));
    assert_eq!(
        pretty,
        "package billing\n\nfunc ugly(a int, b int) int {\n\treturn a + b\n}\n"
    );

    s.mgr.stop(WS, go::ID).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
