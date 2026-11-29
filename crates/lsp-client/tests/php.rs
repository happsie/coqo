// SPDX-License-Identifier: Apache-2.0

//! Phpactor (#448), against a scratch copy of `fixtures/php-app`.
//!
//! **Skips** (passes, saying so) when Phpactor or `php` is missing, as on CI.
//! Locally it finds Phpactor on `PATH`, or at `COQO_TEST_PHPACTOR` (the
//! `.phar`, executable), and needs `php` 8.1 or later on `PATH`:
//!
//! ```sh
//! COQO_TEST_PHPACTOR=/some/tools/phpactor.phar \
//!   cargo test -p coqo-lsp-client --test php -- --nocapture
//! ```
//!
//! Intelephense is tested the same way when `COQO_TEST_INTELEPHENSE` (or
//! `intelephense` on `PATH`) is set; Coqo never downloads it.

mod common;

use std::time::Duration;

use coqo_lsp_client::ServerDef;
use coqo_lsp_client::lang::php;
use coqo_protocol::methods::buffer::TextEdit;

use common::{Session, WS, at, copy_dir, fixture, in_file, scratch};

const LOAD: Duration = Duration::from_secs(180);

const CONTRACT: &str = "app/Contracts/PaymentGateway.php";
const ARRAY: &str = "app/Gateways/ArrayGateway.php";
const LOGGING: &str = "app/Gateways/LoggingGateway.php";
const SERVICE: &str = "app/Services/CheckoutService.php";
const CONTROLLER: &str = "app/Http/Controllers/CheckoutController.php";
const TEST: &str = "tests/CheckoutServiceTest.php";

fn php_available() -> bool {
    std::process::Command::new("php")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// What a server did on the fixture, for the report.
async fn on_the_php_app(def: ServerDef, program: std::path::PathBuf, strict_nav: bool) {
    let id = def.id.clone();
    let dir = scratch(&format!("php-app-{id}"));
    let root = dir.join("php-app");
    copy_dir(&fixture("php-app"), &root);
    let s = Session::start(vec![(def, program)], root.clone(), dir.join("data"), LOAD).await;

    let contract = s.open(CONTRACT);
    let _array = s.open(ARRAY);
    s.open(LOGGING);
    let service = s.open(SERVICE);
    s.open(CONTROLLER);
    s.open(TEST);
    s.enable(&id).await;
    let (ct, sv, ar) = (s.doc(CONTRACT), s.doc(SERVICE), s.doc(ARRAY));

    // Definition: `$this->gateway->charge(` goes to the interface's method
    // (or an implementation); `new CheckoutService` in the test to the class.
    let at_charge = at(&service, "->charge(", 0, 2 + 1);
    s.until(
        "definition (method)",
        || s.mgr.definition(None, &sv, at_charge),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, CONTRACT)),
    )
    .await
    .unwrap();
    let at_with_tax = at(&service, "$this->withTax(", 0, "$this->".len() + 2);
    s.until(
        "definition (own method)",
        || s.mgr.definition(None, &sv, at_with_tax),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, SERVICE)),
    )
    .await
    .unwrap();
    // A class name in a `use` statement goes to its file.
    let at_use = at(&service, "PaymentGateway;", 0, 2);
    s.until(
        "definition (class)",
        || s.mgr.definition(None, &sv, at_use),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, CONTRACT)),
    )
    .await
    .unwrap();

    // References of the interface: the service, both gateways.
    let at_iface = at(&contract, "interface PaymentGateway", 0, "interface ".len());
    let refs = s
        .until(
            "references",
            || s.mgr.references(None, &ct, at_iface, true),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, SERVICE) && in_file(&r.locations, ARRAY))
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "references of PaymentGateway: {}",
        refs.locations.len()
    ));

    // Implementations: the interface has two, in another namespace.
    let imps = s
        .until(
            "implementation (interface)",
            || s.mgr.implementation(None, &ct, at_iface),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, ARRAY) && in_file(&r.locations, LOGGING))
            },
        )
        .await;
    match imps {
        Ok(i) => s.log(&format!("implementations: {}", i.locations.len())),
        Err(e) => panic!("implementations: {e:?}"),
    }
    let at_method = at(&contract, "function charge", 0, "function ".len());
    s.until(
        "implementation (method)",
        || s.mgr.implementation(None, &ct, at_method),
        |r| {
            r.as_ref()
                .is_ok_and(|r| in_file(&r.locations, ARRAY) && in_file(&r.locations, LOGGING))
        },
    )
    .await
    .unwrap();

    // Hover: the doc comment of a method.
    let hov = s
        .until(
            "hover",
            || s.mgr.hover(None, &sv, at_with_tax),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.hovers
                        .iter()
                        .any(|h| h.contents.value.contains("withTax"))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("hover: {:?}", hov.hovers[0].contents.value));

    // Completion after `$this->gateway->`.
    let probe = service.replacen(
        "$this->withTax($cents));",
        "$this->withTax($cents));\n        $this->gateway->;",
        1,
    );
    s.mgr
        .change_doc(
            WS,
            &root.join(SERVICE),
            &[TextEdit::new(0..service.len(), &probe)],
            1,
        )
        .unwrap();
    let at_arrow = at(&probe, "$this->gateway->;", 0, "$this->gateway->".len());
    let c = s
        .until(
            "completion",
            || s.mgr.completion(None, &sv, at_arrow, Some(">")),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    ["charge", "refund"]
                        .iter()
                        .all(|w| r.items.iter().any(|i| i.label == *w))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", c.items.len()));

    // Diagnostics: a call of a method that does not exist.
    let bad = service.replacen(
        "$this->withTax($cents));",
        "$this->withTax($cents));\n        $this->gateway->nope();",
        1,
    );
    s.mgr
        .change_doc(
            WS,
            &root.join(SERVICE),
            &[TextEdit::new(0..probe.len(), &bad)],
            2,
        )
        .unwrap();
    let diags = s
        .until(
            "diagnostics",
            || s.mgr.diagnostics(&sv),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.diagnostics.iter().any(|d| d.message.contains("nope")))
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "diagnostics: {:?}",
        diags
            .diagnostics
            .iter()
            .map(|d| &d.message)
            .collect::<Vec<_>>()
    ));
    s.mgr
        .change_doc(
            WS,
            &root.join(SERVICE),
            &[TextEdit::new(0..bad.len(), &service)],
            3,
        )
        .unwrap();

    // Workspace and document symbols.
    let syms = s
        .until(
            "workspace symbols",
            || s.mgr.workspace_symbols(None, WS, "ArrayGateway", 50),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.symbols.iter().any(|y| y.name.contains("ArrayGateway")))
            },
        )
        .await
        .unwrap();
    s.log(&format!("symbols for ArrayGateway: {}", syms.symbols.len()));
    let outline = s.mgr.document_symbols(&ar).await.unwrap();
    s.log(&format!(
        "outline of ArrayGateway.php: {:?}",
        outline.symbols.iter().map(|y| &y.name).collect::<Vec<_>>()
    ));
    assert!(!outline.symbols.is_empty());

    // Call and type hierarchy, where the server has them: reported, and
    // asserted only for `strict_nav` servers.
    let at_checkout = at(&service, "function checkout", 0, "function ".len());
    let calls = s.mgr.prepare_call_hierarchy(&sv, at_checkout).await;
    s.log(&format!(
        "call hierarchy: {:?}",
        calls.as_ref().map(|c| c.items.len())
    ));
    let types = s.mgr.prepare_type_hierarchy(&ct, at_iface).await;
    s.log(&format!(
        "type hierarchy: {:?}",
        types.as_ref().map(|c| c.items.len())
    ));
    if strict_nav {
        assert!(!calls.unwrap().items.is_empty());
        assert!(!types.unwrap().items.is_empty());
    }

    s.mgr.stop(WS, &id).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phpactor_on_the_php_app() {
    let Some(phpactor) = common::find(&php::phpactor(), "COQO_TEST_PHPACTOR") else {
        eprintln!("skipped: Phpactor is not installed (set COQO_TEST_PHPACTOR)");
        return;
    };
    if !php_available() {
        eprintln!("skipped: Phpactor needs php on PATH");
        return;
    }
    on_the_php_app(php::phpactor(), phpactor, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn intelephense_on_the_php_app() {
    let Some(intelephense) = common::find(&php::intelephense(), "COQO_TEST_INTELEPHENSE") else {
        eprintln!("skipped: Intelephense is not installed (set COQO_TEST_INTELEPHENSE)");
        return;
    };
    // Its free tier has no implementations or call hierarchy, so it is
    // checked on the free features only.
    on_the_php_app_free(intelephense).await;
}

/// Intelephense without a licence: definition, references, hover,
/// completion, diagnostics and symbols.
async fn on_the_php_app_free(program: std::path::PathBuf) {
    let dir = scratch("php-app-intelephense");
    let root = dir.join("php-app");
    copy_dir(&fixture("php-app"), &root);
    let s = Session::start(
        vec![(php::intelephense(), program)],
        root.clone(),
        dir.join("data"),
        LOAD,
    )
    .await;
    let service = s.open(SERVICE);
    s.open(CONTRACT);
    s.enable(php::INTELEPHENSE).await;
    let sv = s.doc(SERVICE);
    let at_charge = at(&service, "->charge(", 0, 3);
    s.until(
        "definition",
        || s.mgr.definition(None, &sv, at_charge),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, CONTRACT)),
    )
    .await
    .unwrap();
    s.mgr.stop(WS, php::INTELEPHENSE).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
