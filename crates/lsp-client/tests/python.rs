// SPDX-License-Identifier: Apache-2.0

//! basedpyright, pyright and Ruff (#628), against a scratch copy of
//! `fixtures/python-app` with a `.venv` made by uv.
//!
//! **Skips** (passes, saying so) when a server or uv is missing, as on CI.
//! Locally it finds each server like Coqo does (`PATH`), or at
//! `COQO_TEST_BASEDPYRIGHT`, `COQO_TEST_PYRIGHT` and `COQO_TEST_RUFF`, such
//! as Coqo's own installs:
//!
//! ```sh
//! LS=~/.local/share/coqo/language-servers
//! COQO_TEST_BASEDPYRIGHT=$LS/basedpyright/1.40.2/bin/basedpyright-langserver \
//! COQO_TEST_RUFF=$LS/ruff/0.17.6/bin/ruff \
//! COQO_TEST_PYRIGHT=$LS/pyright/1.1.414/node_modules/.bin/pyright-langserver \
//!   cargo test -p coqo-lsp-client --test python -- --nocapture
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use coqo_lsp_client::lang::python;
use coqo_protocol::methods::lsp::{Diagnostic, Severity, Target};

use common::{Session, at, copy_dir, fixture, in_file, scratch};

const LOAD: Duration = Duration::from_secs(180);

const SERVICE: &str = "src/shop/service.py";
const GATEWAYS: &str = "src/shop/gateways.py";
const MODELS: &str = "src/shop/models.py";
const UNTYPED: &str = "src/shop/untyped.py";

/// Untyped code, as most projects have, and one real error.
const UNTYPED_TEXT: &str = "def add(a, b):\n    return a + b\n\n\ndef use(x):\n    \
                            return add(x, 1)\n\n\ncount: int = \"three\"\n";

fn uv(dir: &Path, args: &[&str]) -> bool {
    std::process::Command::new("uv")
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A scratch copy of the fixture with its `.venv` (attrs in it) and the
/// untyped file, plus `extra_pyproject` appended to its `pyproject.toml`.
/// `None` when uv can't make the virtualenv.
fn project(name: &str, extra_pyproject: &str) -> Option<(PathBuf, PathBuf)> {
    let dir = scratch(name);
    let root = dir.join("python-app");
    copy_dir(&fixture("python-app"), &root);
    let made = uv(&root, &["venv", "--quiet", "--python", "python3", ".venv"])
        && uv(
            &root,
            &[
                "pip",
                "install",
                "--quiet",
                "--python",
                ".venv/bin/python",
                "attrs==26.1.0",
            ],
        );
    if !made {
        eprintln!("skipped: uv could not make the project's .venv");
        return None;
    }
    std::fs::write(root.join(UNTYPED), UNTYPED_TEXT).unwrap();
    if !extra_pyproject.is_empty() {
        let mut text = std::fs::read_to_string(root.join("pyproject.toml")).unwrap();
        text.push_str(extra_pyproject);
        std::fs::write(root.join("pyproject.toml"), text).unwrap();
    }
    Some((dir, root))
}

fn from(d: &[Diagnostic], server: &str, worse_than_info: bool) -> Vec<String> {
    d.iter()
        .filter(|x| x.server == server)
        .filter(|x| {
            !worse_than_info || matches!(x.severity, Some(Severity::Error | Severity::Warning))
        })
        .map(|x| format!("{:?} {:?}: {}", x.severity, x.code, x.message))
        .collect()
}

/// The checks both pyrights share: the project's interpreter (imports from
/// its `.venv` resolve and lead there), the standard library, the project,
/// and the default type-checking level on untyped code.
async fn pyright_checks(s: &Session, server: &str) {
    let service = s.open(SERVICE);
    let models = s.open(MODELS);
    s.open(GATEWAYS);
    s.open(UNTYPED);
    let (untyped_doc, service_doc, models_doc) = (s.doc(UNTYPED), s.doc(SERVICE), s.doc(MODELS));
    s.enable(server).await;

    // The real error in the untyped file is found...
    let d = s
        .until(
            "the type error",
            || s.mgr.diagnostics(&untyped_doc),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    from(&r.diagnostics, server, true)
                        .iter()
                        .any(|m| m.contains("three"))
                })
            },
        )
        .await
        .unwrap();
    // ...and nothing else: `standard` doesn't flag what is merely untyped.
    let worse = from(&d.diagnostics, server, true);
    s.log(&format!("untyped.py: {worse:?}"));
    assert_eq!(worse.len(), 1, "{worse:?}");

    // Hover: the type and the docstring.
    let h = s
        .until(
            "hover",
            || {
                s.mgr
                    .hover(None, &service_doc, at(&service, "with_tax(order", 0, 0))
            },
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.hovers.iter().any(|h| {
                        h.contents.value.contains("Decimal")
                            && h.contents.value.contains("to the cent")
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("hover: {:?}", h.hovers[0].contents.value));

    // Definition in the project.
    s.until(
        "definition in the project",
        || {
            s.mgr
                .definition(None, &service_doc, at(&service, "gateway.charge(", 0, 8))
        },
        |r| r.as_ref().is_ok_and(|r| in_file(&r.locations, GATEWAYS)),
    )
    .await
    .unwrap();

    // Into the project's virtualenv: attrs, installed in `.venv` only.
    let d = s
        .until(
            "definition into .venv",
            || {
                s.mgr
                    .definition(None, &models_doc, at(&models, "attrs.define", 0, 6))
            },
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(|l| {
                        matches!(&l.target, Target::Workspace { path, .. }
                            if path.starts_with(".venv/") && path.contains("site-packages/attr"))
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("attrs.define: {:?}", d.locations[0].target));
    let d = s.mgr.diagnostics(&models_doc).await.unwrap();
    let unresolved: Vec<_> = d
        .diagnostics
        .iter()
        .filter(|x| x.message.contains("could not be resolved"))
        .collect();
    assert!(unresolved.is_empty(), "{unresolved:?}");

    // Into the standard library: its typeshed stub, outside the workspace.
    let d = s
        .until(
            "definition into the standard library",
            || {
                s.mgr
                    .definition(None, &service_doc, at(&service, "json.dumps", 0, 5))
            },
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(
                        |l| matches!(&l.target, Target::External { path } if path.contains("json")),
                    )
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!("json.dumps: {:?}", d.locations[0].target));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn basedpyright_and_ruff_on_the_python_app() {
    let Some(program) = common::find(&python::basedpyright(), "COQO_TEST_BASEDPYRIGHT") else {
        eprintln!("skipped: basedpyright is not installed (set COQO_TEST_BASEDPYRIGHT)");
        return;
    };
    let Some((dir, root)) = project("python-app", "") else {
        return;
    };
    let ruff = common::find(&python::ruff(), "COQO_TEST_RUFF");
    let mut servers = vec![(python::basedpyright(), program)];
    if let Some(r) = &ruff {
        servers.push((python::ruff(), r.clone()));
    }
    let s = Session::start(servers, root.clone(), dir.join("data"), LOAD).await;
    pyright_checks(&s, python::BASEDPYRIGHT).await;

    // Ruff, beside it in this Ruff project: its lint, and the formatting.
    if ruff.is_some() {
        let messy = "import os\nfrom shop.models   import Order\ndef   f( o :Order ) :return o\n";
        std::fs::write(root.join("src/shop/messy.py"), messy).unwrap();
        s.open("src/shop/messy.py");
        let messy_doc = s.doc("src/shop/messy.py");
        s.enable(python::RUFF).await;
        s.until(
            "Ruff's diagnostics",
            || s.mgr.diagnostics(&messy_doc),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.diagnostics
                        .iter()
                        .any(|d| d.server == python::RUFF && d.code.as_deref() == Some("F401"))
                })
            },
        )
        .await
        .unwrap();
        let f = s
            .mgr
            .format(&messy_doc, None, (4, true), true)
            .await
            .unwrap();
        assert_eq!(f.server.as_deref(), Some(python::RUFF), "{f:?}");
        let pretty = std::fs::read_to_string(root.join("src/shop/messy.py")).unwrap();
        s.log(&format!("ruff format: {messy:?} -> {pretty:?}"));
        assert_eq!(
            pretty,
            "import os\nfrom shop.models import Order\n\n\ndef f(o: Order):\n    return o\n"
        );
        s.mgr.stop(common::WS, python::RUFF).await.unwrap();
    } else {
        eprintln!("Ruff is not installed (set COQO_TEST_RUFF): its checks skipped");
    }
    s.mgr.stop(common::WS, python::BASEDPYRIGHT).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A project that asks for `strict` in its own `pyproject.toml` gets it,
/// over Coqo's `standard`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_projects_own_type_checking_level_wins() {
    let Some(program) = common::find(&python::basedpyright(), "COQO_TEST_BASEDPYRIGHT") else {
        eprintln!("skipped: basedpyright is not installed (set COQO_TEST_BASEDPYRIGHT)");
        return;
    };
    let Some((dir, root)) = project(
        "python-app-strict",
        "\n[tool.basedpyright]\ntypeCheckingMode = \"strict\"\n",
    ) else {
        return;
    };
    let s = Session::start(
        vec![(python::basedpyright(), program)],
        root,
        dir.join("data"),
        LOAD,
    )
    .await;
    s.open(UNTYPED);
    let untyped_doc = s.doc(UNTYPED);
    s.enable(python::BASEDPYRIGHT).await;
    let d = s
        .until(
            "strict's diagnostics",
            || s.mgr.diagnostics(&untyped_doc),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.diagnostics.iter().any(|d| {
                        d.code.as_deref() == Some("reportMissingParameterType")
                            && d.severity == Some(Severity::Error)
                    })
                })
            },
        )
        .await
        .unwrap();
    s.log(&format!(
        "strict: {:?}",
        from(&d.diagnostics, python::BASEDPYRIGHT, true)
    ));
    s.mgr.stop(common::WS, python::BASEDPYRIGHT).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pyright_on_the_python_app() {
    let Some(program) = common::find(&python::pyright(), "COQO_TEST_PYRIGHT") else {
        eprintln!("skipped: pyright is not installed (set COQO_TEST_PYRIGHT)");
        return;
    };
    let Some((dir, root)) = project("python-app-pyright", "") else {
        return;
    };
    let s = Session::start(
        vec![(python::pyright(), program)],
        root,
        dir.join("data"),
        LOAD,
    )
    .await;
    pyright_checks(&s, python::PYRIGHT).await;
    s.mgr.stop(common::WS, python::PYRIGHT).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
