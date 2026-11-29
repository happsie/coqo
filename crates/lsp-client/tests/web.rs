// SPDX-License-Identifier: Apache-2.0

//! vtsls and the project's Prettier (#49), against a scratch copy of
//! `fixtures/web-storefront` with its packages installed (`npm ci`).
//!
//! **Skips** (passes, saying so) when vtsls or npm is missing, as on CI.
//! Locally it finds vtsls on `PATH`, or at `COQO_TEST_VTSLS`:
//!
//! ```sh
//! npm install --prefix /some/tools @vtsls/language-server@0.3.0
//! COQO_TEST_VTSLS=/some/tools/node_modules/.bin/vtsls \
//!   cargo test -p coqo-lsp-client --test web -- --nocapture
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use coqo_lsp_client::lang::web;
use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::lsp::Target;

use common::{Session, WS, at, copy_dir, fixture, in_file, scratch};

const LOAD: Duration = Duration::from_secs(120);

/// A copy of the storefront with its packages, or why not.
fn storefront(dir: &Path) -> Result<PathBuf, String> {
    let root = dir.join("web-storefront");
    copy_dir(&fixture("web-storefront"), &root);
    // Something to implement, for `implementation`.
    std::fs::write(
        root.join("src/lib/pricer.ts"),
        "export interface Pricer {\n  price(sku: string): number;\n}\n\n\
         export class FlatPricer implements Pricer {\n  price(): number {\n    return 1;\n  }\n}\n",
    )
    .unwrap();
    let out = std::process::Command::new("npm")
        .args([
            "ci",
            "--ignore-scripts",
            "--prefer-offline",
            "--no-audit",
            "--no-fund",
        ])
        .current_dir(&root)
        .output()
        .map_err(|e| format!("no npm: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "npm ci failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(root)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn vtsls_on_the_storefront() {
    let Some(vtsls) = common::find(&web::vtsls(), "COQO_TEST_VTSLS") else {
        eprintln!("skipped: vtsls is not installed (set COQO_TEST_VTSLS)");
        return;
    };
    let dir = scratch("web-storefront");
    let root = match storefront(&dir) {
        Ok(r) => r,
        Err(why) => {
            eprintln!("skipped: {why}");
            return;
        }
    };
    let s = Session::start(
        vec![(web::vtsls(), vtsls)],
        root.clone(),
        dir.join("data"),
        LOAD,
    )
    .await;

    const APP: &str = "src/App.tsx";
    const PRICING: &str = "src/lib/pricing.ts";
    const PRICER: &str = "src/lib/pricer.ts";
    let app = s.open(APP);
    let pricing = s.open(PRICING);
    let pricer = s.open(PRICER);
    s.enable(web::VTSLS).await;
    let (a, p, r) = (s.doc(APP), s.doc(PRICING), s.doc(PRICER));

    // The project's TypeScript, not vtsls's own.
    let server = s.mgr.server_for(WS, web::VTSLS, &root).unwrap();
    let tsdk = server.config().section(Some("typescript.tsdk"));
    assert_eq!(
        tsdk,
        serde_json::json!(
            root.join("node_modules/typescript/lib")
                .display()
                .to_string()
        )
    );

    // Definition: `addToCart` in App.tsx → pricing.ts.
    let at_use = at(&app, "addToCart(", 0, 2);
    s.until(
        "definition",
        || s.mgr.definition(None, &a, at_use),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, PRICING)),
    )
    .await
    .unwrap();

    // References of `formatCents`: the tests and the components use it.
    let at_def = at(&pricing, "function formatCents", 0, 9);
    let refs = s
        .until(
            "references",
            || s.mgr.references(None, &p, at_def, true),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    in_file(&r.locations, "src/components/DiscountLine.tsx")
                        && in_file(&r.locations, "src/lib/pricing.test.ts")
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "references of formatCents: {}",
        refs.locations.len()
    ));

    // Implementations of an interface.
    let at_iface = at(&pricer, "interface Pricer", 0, 10);
    let imps = s
        .until(
            "implementation",
            || s.mgr.implementation(None, &r, at_iface),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(|l| {
                        in_file(std::slice::from_ref(l), PRICER) && l.range.start.line == 4
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "implementations of Pricer: {}",
        imps.locations.len()
    ));

    // Hover, and into React's types in node_modules.
    let at_hook = at(&app, "useState<CartLine", 0, 2);
    s.until(
        "hover",
        || s.mgr.hover(None, &a, at_hook),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.hovers
                    .iter()
                    .any(|h| h.contents.value.contains("useState"))
            })
        },
    )
    .await
    .unwrap();
    let dts = s
        .until(
            "definition into node_modules",
            || s.mgr.definition(None, &a, at_hook),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(|l| match &l.target {
                        Target::Workspace { path, .. } => {
                            path.starts_with("node_modules/@types/react/")
                                && path.ends_with(".d.ts")
                        }
                        Target::External { path } => path.ends_with(".d.ts"),
                        Target::Virtual { .. } => false,
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("useState target: {:?}", dts.locations[0].target));

    // Completion of a line's members.
    let at_dot = at(&pricing, "line.quantity", 0, "line.".len());
    let c = s
        .until(
            "completion",
            || s.mgr.completion(None, &p, at_dot, Some(".")),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    ["product", "quantity"]
                        .iter()
                        .all(|w| r.items.iter().any(|i| i.label == *w))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", c.items.len()));

    // Diagnostics: a type error in the unsaved buffer (TS2322).
    let bad = "export const broken: number = \"no\";\n";
    s.mgr
        .change_doc(WS, &root.join(PRICING), &[TextEdit::new(0..0, bad)], 1)
        .unwrap();
    s.until(
        "diagnostics",
        || s.mgr.diagnostics(&p),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.diagnostics
                    .iter()
                    .any(|d| d.code.as_deref() == Some("2322"))
            })
        },
    )
    .await
    .unwrap();

    // Formatting goes to the project's Prettier (its .prettierrc), not
    // TypeScript's formatter.
    let ugly = "export   const  x = {a:1,\n b:  2}\n";
    std::fs::write(root.join("src/ugly.ts"), ugly).unwrap();
    s.open("src/ugly.ts");
    let fmt = s
        .mgr
        .format(&s.doc("src/ugly.ts"), None, (2, true), true)
        .await
        .unwrap();
    assert_eq!(fmt.server.as_deref(), Some("prettier"), "{fmt:?}");
    let pretty = std::fs::read_to_string(root.join("src/ugly.ts")).unwrap();
    s.log(&format!("prettier: {ugly:?} -> {pretty:?}"));
    assert_eq!(pretty, "export const x = { a: 1, b: 2 };\n");

    // Switched off: TypeScript's own formatter.
    s.host
        .set_option(web::VTSLS, web::PRETTIER, serde_json::json!(false));
    std::fs::write(root.join("src/ugly.ts"), ugly).unwrap();
    s.mgr.reset_doc(WS, &root.join("src/ugly.ts"), ugly, 1);
    let fmt = s
        .mgr
        .format(&s.doc("src/ugly.ts"), None, (2, true), false)
        .await
        .unwrap();
    assert_eq!(fmt.server.as_deref(), Some(web::VTSLS));

    s.mgr.stop(WS, web::VTSLS).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A companion's program: `$COQO_TEST_WEB_BIN/<command>` (a folder such as
/// `node_modules/.bin`), else found like Coqo finds it.
fn companion(def: &coqo_lsp_client::ServerDef) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("COQO_TEST_WEB_BIN") {
        let p = Path::new(&dir).join(&def.commands[0]);
        return p.is_file().then_some(p);
    }
    common::find(def, "COQO_TEST_NONE")
}

/// ESLint, HTML, CSS, JSON and Emmet on the storefront: the companions of
/// TypeScript.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn companions_on_the_storefront() {
    let defs = [
        web::eslint(),
        web::html(),
        web::css(),
        web::json(),
        web::emmet(),
    ];
    let mut servers = Vec::new();
    for def in defs {
        let Some(p) = companion(&def) else {
            eprintln!(
                "skipped: {} is not installed (set COQO_TEST_WEB_BIN)",
                def.id
            );
            return;
        };
        servers.push((def, p));
    }
    let dir = scratch("web-companions");
    let root = match storefront(&dir) {
        Ok(r) => r,
        Err(why) => {
            eprintln!("skipped: {why}");
            return;
        }
    };
    std::fs::write(root.join("src/app.css"), ".cart {\n  color: red;\n}\n").unwrap();
    std::fs::write(root.join("broken.json"), "{ \"a\": }\n").unwrap();
    std::fs::write(
        root.join("emmet.html"),
        "<!doctype html>\n<html>\n  <body>\n    ul>li*2\n  </body>\n</html>\n",
    )
    .unwrap();
    let s = Session::start(servers, root.clone(), dir.join("data"), LOAD).await;
    const PRICING: &str = "src/lib/pricing.ts";
    s.open(PRICING);
    let html = s.open("index.html");
    let css = s.open("src/app.css");
    s.open("broken.json");
    let emmet = s.open("emmet.html");
    for id in [web::ESLINT, web::HTML, web::CSS, web::JSON, web::EMMET] {
        s.enable(id).await;
    }

    // ESLint, with the project's eslint and flat config: an unused variable.
    let p = s.doc(PRICING);
    let bad = "const unusedThing = 1;\n";
    s.mgr
        .change_doc(WS, &root.join(PRICING), &[TextEdit::new(0..0, bad)], 1)
        .unwrap();
    let d = s
        .until(
            "eslint diagnostics",
            || s.mgr.diagnostics(&p),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.diagnostics.iter().any(|d| {
                        d.server == web::ESLINT
                            && d.code.as_deref() == Some("@typescript-eslint/no-unused-vars")
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "eslint: {:?}",
        d.diagnostics
            .iter()
            .filter(|d| d.server == web::ESLINT)
            .map(|d| d.code.clone())
            .collect::<Vec<_>>()
    ));

    // HTML: hover on a tag.
    let h = s.doc("index.html");
    let at_div = at(&html, "<div", 0, 2);
    s.until(
        "html hover",
        || s.mgr.hover(None, &h, at_div),
        |r| r.as_ref().is_ok_and(|r| !r.hovers.is_empty()),
    )
    .await
    .unwrap();

    // CSS: hover on a property.
    let c = s.doc("src/app.css");
    let at_color = at(&css, "color", 0, 1);
    s.until(
        "css hover",
        || s.mgr.hover(None, &c, at_color),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.hovers
                    .iter()
                    .any(|h| h.server == web::CSS && h.contents.value.contains("color"))
            })
        },
    )
    .await
    .unwrap();

    // JSON: a syntax error.
    let j = s.doc("broken.json");
    s.until(
        "json diagnostics",
        || s.mgr.diagnostics(&j),
        |r| {
            r.as_ref()
                .is_ok_and(|r| r.diagnostics.iter().any(|d| d.server == web::JSON))
        },
    )
    .await
    .unwrap();

    // Emmet: an abbreviation expands as a completion.
    let e = s.doc("emmet.html");
    let at_end = at(&emmet, "ul>li*2", 0, "ul>li*2".len());
    let items = s
        .until(
            "emmet completion",
            || s.mgr.completion(None, &e, at_end, None),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.items
                        .iter()
                        .any(|i| i.server == web::EMMET && i.insert.contains("<li>"))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", items.items.len()));

    // The project's Prettier formats CSS too.
    let fmt = s.mgr.format(&c, None, (2, true), false).await.unwrap();
    assert_eq!(fmt.server.as_deref(), Some("prettier"));

    for id in [web::ESLINT, web::HTML, web::CSS, web::JSON, web::EMMET] {
        s.mgr.stop(WS, id).await.unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}
