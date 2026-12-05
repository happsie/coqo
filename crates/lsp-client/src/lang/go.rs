// SPDX-License-Identifier: Apache-2.0

//! Go: [gopls](https://pkg.go.dev/golang.org/x/tools/gopls) (BSD-3-Clause),
//! issue #449.
//!
//! - **Command.** The user's `lsp.gopls.command`, then `gopls` on `PATH`
//!   (most Go users have `$GOPATH/bin` there), then Coqo's managed
//!   `go install` (#452, needs the user's own Go).
//! - **Project roots** follow Go: a file's module is the nearest `go.mod`
//!   above it, and a `go.work` at or above it (the outermost one inside the
//!   workspace) is the root when there is one, as it makes its modules one
//!   gopls workspace. With neither, the workspace root.
//! - **Options** (`lsp.gopls.*`): `gofumpt` (stricter `gofmt` formatting),
//!   `staticcheck` (extra analyzers), `build_flags` (`-tags=integration`)
//!   and `build_env` (`KEY=VALUE` lines for the go command, such as
//!   `GOFLAGS=-mod=vendor`, user-only). They are sent as gopls's
//!   `gofumpt`, `staticcheck`, `buildFlags` and `env`.
//! - **Formatting** is gopls's: `gofmt`, or gofumpt. Organising imports is
//!   a code action the editor does not run on save yet.
//! - **Navigation** into the standard library and the module cache gives
//!   `External` targets, opened read-only (#451). Definition, references,
//!   implementations (both directions), call and type hierarchy and
//!   workspace symbols are gopls's own.
//! - **`go.mod` and `go.work`** are gopls's too: their errors show in the
//!   editor, and an edit reaches gopls before it is saved.
//! - **A project that does not load** (a `go.mod` or `go.work` that doesn't
//!   parse, a module that can't be resolved) is the row's notice, from
//!   gopls's errors on those files ([`notice`], #622): gopls itself stays
//!   ready, and every click in the project found nothing without a word.
//!   It clears when gopls reports the file clean again.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::registry::{
    ConfigContext, Configured, DocumentFilter, GoPin, InstallRecipe, OptionKind, RootMode, Runtime,
    Said, ServerDef, ServerOption,
};

/// The server's id.
pub const ID: &str = "gopls";
/// The pinned `go install` version, for the newest Go.
pub const VERSION: &str = "v0.24.0";

/// The gopls to install per Go toolchain, newest first (#536, ADR 0045):
/// `(oldest Go that builds it, gopls version)`, the Go being the `go` line
/// of that gopls's `go.mod` (`proxy.golang.org/golang.org/x/tools/gopls/
/// @v/<version>.mod`). Each gopls needs a recent Go to build, and Go would
/// otherwise fetch a newer toolchain or fail (`GOTOOLCHAIN=local`), so the
/// user's Go gets the newest gopls it builds. Refresh with [`VERSION`].
pub const BY_GO: &[(&str, &str)] = &[
    ("1.27.0", VERSION),
    ("1.26.0", "v0.23.0"),
    ("1.25.0", "v0.21.1"),
    ("1.24.2", "v0.20.0"),
    ("1.23.4", "v0.18.1"),
];

/// `lsp.gopls.gofumpt`: format with gofumpt's stricter rules.
pub const GOFUMPT: &str = "gofumpt";
/// `lsp.gopls.staticcheck`: run staticcheck's analyzers.
pub const STATICCHECK: &str = "staticcheck";
/// `lsp.gopls.build_flags`: flags for the go command (`-tags=integration`).
pub const BUILD_FLAGS: &str = "build_flags";
/// `lsp.gopls.build_env`: `KEY=VALUE` environment for the go command.
pub const BUILD_ENV: &str = "build_env";

/// gopls's definition.
pub fn server() -> ServerDef {
    ServerDef::new(
        ID,
        "Go (gopls)",
        "gopls",
        vec![
            DocumentFilter::new("go", &["*.go"]),
            DocumentFilter::new("go.mod", &["go.mod"]),
            DocumentFilter::new("go.work", &["go.work"]),
        ],
    )
    .roots(RootMode::Outermost, &["go.work", "go.mod"])
    .root_finder(go_root)
    .notice(notice)
    .version_args(&["version"])
    .options(options())
    .configure(configure)
    .install(
        InstallRecipe::GoInstall {
            module: "golang.org/x/tools/gopls".into(),
            version: VERSION.into(),
            bin: "gopls".into(),
            by_go: BY_GO.iter().map(|(go, v)| GoPin::new(go, v)).collect(),
        },
        // Coqo's Go when there is none (#688).
        Some(
            Runtime::new("go", Some(1))
                .provided_on_path(super::tools::GO, super::tools::GO_VERSION),
        ),
    )
}

fn options() -> Vec<ServerOption> {
    vec![
        ServerOption::new(
            GOFUMPT,
            "Format with gofumpt",
            OptionKind::Boolean(false),
            "gopls formats with gofumpt's stricter rules instead of plain gofmt.",
        ),
        ServerOption::new(
            STATICCHECK,
            "Run staticcheck",
            OptionKind::Boolean(false),
            "Enable staticcheck's analyzers: more findings, more work on a large module.",
        ),
        ServerOption::new(
            BUILD_FLAGS,
            "Build flags",
            OptionKind::StringList,
            "Flags gopls passes to the go command, such as -tags=integration.",
        ),
        ServerOption::new(
            BUILD_ENV,
            "Build environment",
            OptionKind::StringList,
            "KEY=VALUE lines added to the environment of the go command, such as \
             GOFLAGS=-mod=vendor.",
        )
        .user_only(),
    ]
}

/// The project root of `file` within `top`: the outermost `go.work` at or
/// above it, else its module's folder. `None` when there is neither.
pub fn go_root(file: &Path, top: &Path) -> Option<PathBuf> {
    let mut module: Option<PathBuf> = None;
    let mut work: Option<PathBuf> = None;
    let mut dir = file.parent();
    while let Some(d) = dir {
        if !d.starts_with(top) {
            break;
        }
        if module.is_none() && d.join("go.mod").is_file() {
            module = Some(d.to_path_buf());
        }
        if d.join("go.work").is_file() {
            work = Some(d.to_path_buf());
        }
        if d == top {
            break;
        }
        dir = d.parent();
    }
    work.or(module)
}

/// What keeps gopls from loading the project (#622): an error it reports
/// on a `go.mod` or `go.work` ("go.mod:6: syntax error"), cleared when it
/// reports that kind of file clean again. gopls says nothing else: it stays
/// ready, and asks of every file in the project fail with "no package
/// metadata".
pub fn notice(said: &Said<'_>) -> Option<Option<String>> {
    let Said::Notification {
        method: "textDocument/publishDiagnostics",
        params,
    } = *said
    else {
        return None;
    };
    let uri = params.get("uri").and_then(Value::as_str)?;
    let path = uri.strip_prefix("file://").unwrap_or(uri);
    let mut parts = path.rsplit('/');
    let name = parts.next()?;
    if name != "go.mod" && name != "go.work" {
        return None;
    }
    let shown = match parts.next().filter(|d| !d.is_empty()) {
        Some(dir) => format!("{dir}/{name}"),
        None => name.to_owned(),
    };
    let error = params
        .get("diagnostics")
        .and_then(Value::as_array)?
        .iter()
        .find(|d| {
            d.get("severity")
                .and_then(Value::as_u64)
                .is_none_or(|s| s == 1)
        });
    let Some(error) = error else {
        return Some(None);
    };
    let line = error
        .pointer("/range/start/line")
        .and_then(Value::as_u64)
        .map_or(String::new(), |l| format!(":{}", l + 1));
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .map_or("an error", str::trim);
    Some(Some(format!(
        "gopls can't load the project: {shown}{line}: {message}. Fix {name}; Go loads the \
         project again by itself."
    )))
}

/// gopls's configuration: `initializationOptions` and the `gopls` section.
fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let mut config = Map::new();
    // Placeholders in completion snippets are noise for a plain editor.
    config.insert("usePlaceholders".into(), json!(false));
    config.insert("gofumpt".into(), json!(cx.bool(GOFUMPT) == Some(true)));
    config.insert(
        "staticcheck".into(),
        json!(cx.bool(STATICCHECK) == Some(true)),
    );
    let flags = cx.strings(BUILD_FLAGS);
    if !flags.is_empty() {
        config.insert("buildFlags".into(), json!(flags));
    }
    let env: Map<String, Value> = cx
        .strings(BUILD_ENV)
        .iter()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| !k.trim().is_empty())
        .map(|(k, v)| (k.trim().to_owned(), json!(v)))
        .collect();
    if !env.is_empty() {
        config.insert("env".into(), Value::Object(env));
    }
    let config = Value::Object(config);
    Configured {
        init_options: Some(config.clone()),
        settings: json!({ "gopls": config }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn roots_follow_modules_and_workspaces() {
        let def = server();
        // A go.work over two modules: every file's root is the go.work folder.
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        write(
            &top.join("go.work"),
            "go 1.22\nuse (\n\t./api\n\t./lib\n)\n",
        );
        write(&top.join("api/go.mod"), "module a\n");
        write(&top.join("api/cmd/main.go"), "");
        write(&top.join("lib/go.mod"), "module l\n");
        write(&top.join("lib/l.go"), "");
        let root = |rel: &str| def.project_root(&top.join(rel), top);
        assert_eq!(root("api/cmd/main.go"), top);
        assert_eq!(root("lib/l.go"), top);

        // Without a go.work: the nearest module.
        let dir2 = tempfile::tempdir().unwrap();
        let top2 = dir2.path();
        write(&top2.join("svc/go.mod"), "module s\n");
        write(&top2.join("svc/internal/x/x.go"), "");
        write(&top2.join("svc/vendored/go.mod"), "module v\n");
        write(&top2.join("svc/vendored/v.go"), "");
        write(&top2.join("README.md"), "");
        let root2 = |rel: &str| def.project_root(&top2.join(rel), top2);
        assert_eq!(root2("svc/internal/x/x.go"), top2.join("svc"));
        assert_eq!(root2("svc/vendored/v.go"), top2.join("svc/vendored"));
        // In no module: the workspace root.
        assert_eq!(root2("README.md"), top2);
    }

    #[test]
    fn options_become_gopls_settings() {
        let def = server();
        let root = Path::new("/w");
        let none = BTreeMap::new();
        let c = def.configured(&ConfigContext {
            root,
            data_dir: None,
            options: &none,
        });
        assert_eq!(c.section(Some("gopls.gofumpt")), json!(false));
        assert_eq!(c.section(Some("gopls.staticcheck")), json!(false));
        assert!(c.settings["gopls"].get("buildFlags").is_none());
        assert_eq!(c.init_options.as_ref(), Some(&c.settings["gopls"]));

        let set: BTreeMap<String, Value> = [
            (GOFUMPT.to_owned(), json!(true)),
            (STATICCHECK.to_owned(), json!(true)),
            (BUILD_FLAGS.to_owned(), json!(["-tags=integration"])),
            (
                BUILD_ENV.to_owned(),
                json!(["GOFLAGS=-mod=vendor", "bad", "=x"]),
            ),
        ]
        .into();
        let c = def.configured(&ConfigContext {
            root,
            data_dir: None,
            options: &set,
        });
        let g = &c.settings["gopls"];
        assert_eq!(g["gofumpt"], json!(true));
        assert_eq!(g["staticcheck"], json!(true));
        assert_eq!(g["buildFlags"], json!(["-tags=integration"]));
        assert_eq!(g["env"], json!({"GOFLAGS": "-mod=vendor"}));
    }

    #[test]
    fn each_go_gets_the_newest_gopls_it_builds() {
        use crate::registry::parse_go_version as go;
        let recipe = server().install.unwrap();
        // The table: newest first, starting with the pin.
        assert_eq!(BY_GO[0].1, VERSION);
        let needs: Vec<_> = BY_GO.iter().map(|(g, _)| go(g).unwrap()).collect();
        assert!(needs.windows(2).all(|w| w[0] > w[1]), "{needs:?}");

        let pick = |v: &str| recipe.version_for_go(go(v));
        assert_eq!(pick("go version go1.27.0 linux/amd64"), Ok(VERSION));
        assert_eq!(pick("go1.28.1"), Ok(VERSION));
        // This machine's Fedora Go (#536).
        assert_eq!(pick("go1.26.5-X:nodwarf5"), Ok("v0.23.0"));
        // A release candidate of 1.27 is not 1.27.0 yet.
        assert_eq!(pick("go1.27rc1"), Ok("v0.23.0"));
        assert_eq!(pick("go1.25.3"), Ok("v0.21.1"));
        assert_eq!(pick("go1.24.1"), Ok("v0.18.1"));
        assert_eq!(pick("go1.24.2"), Ok("v0.20.0"));
        // Older than any: the oldest Go any of them needs.
        assert_eq!(pick("go1.22.9"), Err("1.23.4"));
        // An unknown Go: the pin, and Go says what it needs.
        assert_eq!(recipe.version_for_go(None), Ok(VERSION));
    }

    /// #622: a go.mod that doesn't parse left gopls ready and every click
    /// dead; its error is the row's notice until gopls reports it clean.
    #[test]
    fn a_project_that_does_not_load_is_a_notice() {
        let said = |uri: &str, diagnostics: Value| {
            let params = json!({"uri": uri, "diagnostics": diagnostics});
            notice(&Said::Notification {
                method: "textDocument/publishDiagnostics",
                params: &params,
            })
        };
        let broken = json!([{
            "range": {"start": {"line": 5, "character": 0}, "end": {"line": 5, "character": 0}},
            "severity": 1,
            "source": "syntax",
            "message": "syntax error (unterminated block started at /w/a/go.mod:5:1)"
        }]);
        assert_eq!(
            said("file:///w/a/go.mod", broken),
            Some(Some(
                "gopls can't load the project: a/go.mod:6: syntax error (unterminated block \
                 started at /w/a/go.mod:5:1). Fix go.mod; Go loads the project again by itself."
                    .into()
            ))
        );
        let work = json!([{"range": {"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 3}},
            "message": "directory ./c does not contain a module"}]);
        assert_eq!(
            said("file:///w/go.work", work),
            Some(Some(
                "gopls can't load the project: w/go.work:3: directory ./c does not contain a \
                 module. Fix go.work; Go loads the project again by itself."
                    .into()
            ))
        );
        // Clean again: cleared. A warning (an unused requirement) is no reason.
        assert_eq!(said("file:///w/a/go.mod", json!([])), Some(None));
        let warning = json!([{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}},
            "severity": 2, "message": "x is not used in this module"}]);
        assert_eq!(said("file:///w/a/go.mod", warning), Some(None));
        // Go files' errors are the editor's, not the row's.
        assert_eq!(said("file:///w/a/main.go", json!([])), None);
        let other = json!({"type": 1, "message": "boom"});
        assert_eq!(
            notice(&Said::Notification {
                method: "window/logMessage",
                params: &other
            }),
            None
        );
    }

    #[test]
    fn go_mod_and_go_work_are_goplss_too() {
        let def = server();
        assert_eq!(def.languages(), ["go", "go.mod", "go.work"]);
        let lang = |f: &str| def.language_of(Path::new(f)).map(str::to_owned);
        assert_eq!(lang("/w/a/go.mod").as_deref(), Some("go.mod"));
        assert_eq!(lang("/w/go.work").as_deref(), Some("go.work"));
        assert_eq!(lang("/w/a/x.go").as_deref(), Some("go"));
        assert_eq!(lang("/w/a/go.sum"), None);
    }

    #[test]
    fn go_versions_parse() {
        use crate::registry::parse_go_version as go;
        assert_eq!(
            go("go version go1.26.5-X:nodwarf5 linux/amd64"),
            Some((1, 26, 5))
        );
        assert_eq!(go("go1.25"), Some((1, 25, 0)));
        assert_eq!(go("1.24.2"), Some((1, 24, 2)));
        assert_eq!(go("go1.27beta1"), Some((1, 26, u32::MAX)));
        assert_eq!(go("devel"), None);
    }

    #[test]
    fn build_env_is_user_only() {
        let def = server();
        let env = def.options.iter().find(|o| o.key == BUILD_ENV).unwrap();
        assert!(env.user_only);
        assert!(matches!(def.install, Some(InstallRecipe::GoInstall { .. })));
    }
}
