// SPDX-License-Identifier: Apache-2.0

//! rust-analyzer itself (#453), against `fixtures/rust-workspace` and,
//! ignored by default, Coqo's own repository.
//!
//! The fixture test **skips** (passes, saying so) when rust-analyzer is not
//! installed: CI has no rust-analyzer. Locally it finds it like Coqo does
//! (`PATH` without rustup's proxy, then `rustup which rust-analyzer`), or at
//! `COQO_TEST_RUST_ANALYZER`. Std navigation needs `rust-src` (the rustup
//! component, or `RUST_SRC_PATH`); without it that one check is skipped.
//!
//! ```sh
//! COQO_TEST_RUST_ANALYZER=/path/to/rust-analyzer \
//!   cargo test -p coqo-lsp-client --test rust_analyzer -- --nocapture
//! # Coqo's own repository (indexes the whole workspace, minutes):
//! COQO_TEST_RUST_ANALYZER=… cargo test -p coqo-lsp-client --test rust_analyzer \
//!   -- --ignored coqo_repo --nocapture
//! ```
//!
//! rust-analyzer builds (build scripts, proc macros, flycheck) in its own
//! target dir under Cargo's test scratch folder (`target/tmp`), never in the
//! project's `target/`.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use coqo_lsp_client::lang::rust;
use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::lsp::Target;

use common::{Session, WS, at, copy_dir, fixture, in_file, scratch};

/// How long rust-analyzer may take to load the fixture and answer.
const LOAD: Duration = Duration::from_secs(120);
/// How long it may take on Coqo's whole workspace (it builds every build
/// script and proc macro first).
const LOAD_REPO: Duration = Duration::from_secs(1800);

fn rust_analyzer() -> Option<PathBuf> {
    common::find(&rust::server(), "COQO_TEST_RUST_ANALYZER")
}

async fn session(program: PathBuf, root: PathBuf, data: PathBuf, load: Duration) -> Session {
    Session::start(vec![(rust::server(), program)], root, data, load).await
}

fn has_rust_src() -> bool {
    if std::env::var_os("RUST_SRC_PATH").is_some() {
        return true;
    }
    std::process::Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .is_some_and(|s| s.join("lib/rustlib/src/rust/library/std").is_dir())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fixture_workspace() {
    let Some(program) = rust_analyzer() else {
        eprintln!("skipped: rust-analyzer is not installed (set COQO_TEST_RUST_ANALYZER)");
        return;
    };
    let fixture = fixture("rust-workspace");
    let dir = scratch("ra-fixture");
    let root = dir.join("rust-workspace");
    copy_dir(&fixture, &root);
    let s = session(program, root.clone(), dir.join("data"), LOAD).await;

    const MAIN: &str = "crates/app/src/main.rs";
    const LIB: &str = "crates/shapes/src/lib.rs";
    let main = s.open(MAIN);
    let lib = s.open(LIB);
    s.enable(rust::ID).await;
    // One instance, at the workspace manifest's folder, building in Coqo's
    // own target dir.
    let info = s.info(rust::ID).await;
    assert_eq!(info.instances.len(), 1);
    assert_eq!(Path::new(&info.instances[0].root), root);
    let (m, l) = (s.doc(MAIN), s.doc(LIB));

    // Definition across crates: `Shape` in app's `use` → shapes' lib.rs.
    let p = at(&main, "Shape", 1, 1);
    let def = s
        .until(
            "definition",
            || s.mgr.definition(None, &m, p),
            |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, LIB)),
        )
        .await
        .unwrap();
    // The name (the link's selection), not the doc comment above it.
    let l0 = &def.locations[0];
    assert_eq!(
        l0.selection.unwrap_or(l0.range).start,
        at(&lib, "trait Shape", 0, 6)
    );

    // Implementations of the trait: Circle here, Square in the other crate.
    let p = at(&lib, "trait Shape", 0, 7);
    let imps = s
        .until(
            "implementation",
            || s.mgr.implementation(None, &l, p),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, LIB) && in_file(&r.locations, MAIN))
            },
        )
        .await
        .unwrap();
    assert_eq!(imps.locations.len(), 2, "{:?}", imps.locations);

    // References of the trait method, from both crates.
    let p = at(&lib, "fn area", 0, 4);
    let refs = s
        .until(
            "references",
            || s.mgr.references(None, &l, p, true),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, MAIN) && r.locations.len() >= 4)
            },
        )
        .await
        .unwrap();
    s.log(&format!("references of area: {}", refs.locations.len()));

    // Hover on std's HashMap.
    let p = at(&main, "HashMap::new", 0, 2);
    let hover = s
        .until(
            "hover",
            || s.mgr.hover(None, &m, p),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.hovers
                        .iter()
                        .any(|h| h.contents.value.contains("HashMap"))
                })
            },
        )
        .await
        .unwrap();
    assert!(!hover.hovers.is_empty());

    // Into std: read-only, outside the workspace.
    if has_rust_src() {
        let std_def = s
            .until("definition into std", || s.mgr.definition(None, &m, p), |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(|l| {
                        matches!(&l.target, Target::External { path } if path.contains("library/std"))
                    })
                })
            })
            .await
            .unwrap();
        s.log(&format!("std target: {:?}", std_def.locations[0].target));
    } else {
        s.log("skipped std navigation: no rust-src");
    }

    // Completion after `circle.` (in call position: methods).
    let p = at(&main, "circle.name", 0, "circle.".len());
    let done = s
        .until(
            "completion",
            || s.mgr.completion(None, &m, p, Some(".")),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    ["area", "name", "clone"]
                        .iter()
                        .all(|w| r.items.iter().any(|i| i.label.starts_with(w)))
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", done.items.len()));

    // Diagnostics, rust-analyzer's own: a type error in the unsaved buffer.
    let bad = "    let broken: u32 = \"no\";\n";
    let off = main.match_indices("fn main() {\n").next().unwrap().0 + "fn main() {\n".len();
    s.mgr
        .change_doc(WS, &root.join(MAIN), &[TextEdit::new(off..off, bad)], 1)
        .unwrap();
    s.until(
        "native diagnostics",
        || s.mgr.diagnostics(&m),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.diagnostics
                    .iter()
                    .any(|d| d.code.as_deref() == Some("E0308"))
            })
        },
    )
    .await
    .unwrap();

    // Flycheck: `cargo check` on save. Its diagnostics are pushed, and count
    // too (rustc's dead-code lint is not one of rust-analyzer's own).
    let saved = format!("{main}\nfn never_called() {{}}\n");
    std::fs::write(root.join(MAIN), &saved).unwrap();
    s.mgr.reset_doc(WS, &root.join(MAIN), &saved, 2);
    s.mgr.save_doc(WS, &root.join(MAIN));
    let flycheck = s
        .until(
            "flycheck diagnostics",
            || s.mgr.diagnostics(&m),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.diagnostics.iter().any(|d| {
                        d.code.as_deref() == Some("dead_code") && d.message.contains("never_called")
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "diagnostics after save: {:?}",
        flycheck
            .diagnostics
            .iter()
            .map(|d| (d.source.clone(), d.code.clone()))
            .collect::<Vec<_>>()
    ));
    // Flycheck built in Coqo's target dir, not the project's.
    assert!(
        !root.join("target").exists(),
        "built in the project's target/"
    );
    assert!(
        dir.join("data").join(rust::TARGET_FOLDER).is_dir(),
        "no target dir under the data folder"
    );

    s.mgr.stop(WS, rust::ID).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Coqo's own repository, in place. Ignored: it indexes the whole workspace.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "indexes Coqo's whole workspace; run by hand with rust-analyzer installed"]
async fn coqo_repo() {
    let program = rust_analyzer().expect("rust-analyzer (COQO_TEST_RUST_ANALYZER)");
    let repo = std::fs::canonicalize(std::env::var_os("COQO_TEST_REPO").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        PathBuf::from,
    ))
    .unwrap();
    let data = scratch("ra-coqo-data");
    let s = session(program, repo.clone(), data, LOAD_REPO).await;
    const MGR: &str = "crates/lsp-client/src/manager.rs";
    const DAEMON: &str = "crates/coqod/src/lsp.rs";
    const LIB: &str = "crates/lsp-client/src/lib.rs";
    let mgr_text = s.open(MGR);
    let daemon = s.open(DAEMON);
    s.enable(rust::ID).await;
    assert_eq!(Path::new(&s.info(rust::ID).await.instances[0].root), repo);
    let (m, d) = (s.doc(MGR), s.doc(DAEMON));

    // Definition across crates: coqod's `impl LspHost for Host`.
    let p = at(&daemon, "impl LspHost for Host", 0, 5);
    s.until(
        "definition",
        || s.mgr.definition(None, &d, p),
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, MGR)),
    )
    .await
    .unwrap();

    // Implementations of the trait: DiskHost and the daemon's Host.
    let p = at(&mgr_text, "pub trait LspHost", 0, 10);
    let imps = s
        .until(
            "implementation",
            || s.mgr.implementation(None, &m, p),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| in_file(&r.locations, LIB) && in_file(&r.locations, DAEMON))
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "implementations of LspHost: {}",
        imps.locations.len()
    ));

    // References across crates.
    let refs = s
        .until(
            "references",
            || s.mgr.references(None, &m, p, true),
            |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, DAEMON)),
        )
        .await
        .unwrap();
    s.log(&format!("references of LspHost: {}", refs.locations.len()));

    // Hover, and a dependency's source as an External target.
    let p = at(&mgr_text, "CancellationToken::new", 0, 2);
    s.until(
        "hover",
        || s.mgr.hover(None, &m, p),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.hovers
                    .iter()
                    .any(|h| h.contents.value.contains("CancellationToken"))
            })
        },
    )
    .await
    .unwrap();
    let dep = s
        .until(
            "definition into a dependency",
            || s.mgr.definition(None, &m, p),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(|l| {
                    matches!(&l.target, Target::External { path } if path.contains("tokio-util"))
                })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("dependency target: {:?}", dep.locations[0].target));

    // Completion on `self.` inside the manager.
    let p = at(&mgr_text, "self.state()", 0, "self.".len());
    let c = s
        .until(
            "completion",
            || s.mgr.completion(None, &m, p, Some(".")),
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.items.iter().any(|i| i.label.starts_with("registry")))
            },
        )
        .await
        .unwrap();
    s.log(&format!("completion items: {}", c.items.len()));

    // A type error in the unsaved buffer.
    let anchor = "    pub fn registry(&self) -> &Registry {\n";
    let off = mgr_text.find(anchor).unwrap() + anchor.len();
    s.mgr
        .change_doc(
            WS,
            &repo.join(MGR),
            &[TextEdit::new(
                off..off,
                "        let broken: u32 = \"no\";\n",
            )],
            1,
        )
        .unwrap();
    s.until(
        "native diagnostics",
        || s.mgr.diagnostics(&m),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.diagnostics
                    .iter()
                    .any(|d| d.code.as_deref() == Some("E0308"))
            })
        },
    )
    .await
    .unwrap();
    s.mgr.stop(WS, rust::ID).await.unwrap();
}
