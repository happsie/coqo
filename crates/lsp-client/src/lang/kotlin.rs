// SPDX-License-Identifier: Apache-2.0

//! Kotlin: JetBrains' [kotlin-lsp](https://github.com/Kotlin/kotlin-lsp)
//! (the standalone `intellij-server`, run unmodified under JetBrains' own
//! terms), issue #82, with the decisions of spike S1 (ADR 0041).
//!
//! - **Command.** The user's `lsp.kotlin-lsp.command`, then `kotlin-lsp`
//!   (Homebrew's), `intellij-server` or `kotlin-lsp.sh` on `PATH`, then
//!   Coqo's managed copy of the standalone archive (#452). It brings its own
//!   JetBrains Runtime: it needs no JDK to run, and imports the project with
//!   the JDK the build names.
//! - **Arguments:** `--stdio`, and a `--system-path` of its own per project
//!   root, `<data>/lsp-cache/kotlin-lsp/<project>-<hash>/` (one server owns
//!   a system path; its config, logs and lock live there). Its indexes go to
//!   `~/.cache/JetBrains/IntelliJServer/`, shared between projects, so a
//!   second project starts warm. Telemetry stays at its default, `none`.
//! - **Memory.** About 1 GB steady and up to 3 GB on the first index (ADR
//!   0041); its own default heap is 2 GB. `lsp.kotlin-lsp.max_heap` sets
//!   another (`IJ_JAVA_OPTIONS=-Xmx…`).
//! - **Ready** once `intellij/workspaceImportState` says `FINISHED` (the
//!   Maven or Gradle import); until then it is `Indexing`.
//! - **Diagnostics** are pulled (`textDocument/diagnostic`).
//! - **Only Kotlin files** (`.kt`, `.kts`) go to it. It answers nothing for
//!   `.java` files in a mixed project; JDT LS owns them (#83 joins the two).
//! - **Navigation** into libraries and the JDK gives `jar:` and `jrt:`
//!   targets, fetched read-only with LSP's `workspace/textDocumentContent`.
//! - It is Alpha: its custom notifications (`intellij/*`) may change. Only
//!   the ready signal depends on one, and without it the instance just
//!   stays `Indexing` while it answers.

use std::path::{Path, PathBuf};

use crate::registry::{
    ArchiveAsset, ArchiveFormat, ConfigContext, DocumentFilter, InstallRecipe, Launch, OptionKind,
    RootMode, ServerDef, ServerOption,
};

/// The server's id.
pub const ID: &str = "kotlin-lsp";

/// `lsp.kotlin-lsp.max_heap`: its `-Xmx`; empty for its own default.
pub const MAX_HEAP: &str = "max_heap";

/// kotlin-lsp's definition.
pub fn server() -> ServerDef {
    ServerDef::new(
        ID,
        "Kotlin (JetBrains kotlin-lsp)",
        "kotlin-lsp",
        vec![DocumentFilter::new("kotlin", &["*.kt", "*.kts"])],
    )
    .also(&["intellij-server", "kotlin-lsp.sh"])
    .args(&["--stdio"])
    .roots(RootMode::Outermost, super::java::ROOT_MARKERS)
    .version_args(&["--version"])
    .virtual_docs(&["jar", "jrt"], None)
    .ready_when("intellij/workspaceImportState", "/phase", "FINISHED")
    .options(vec![ServerOption::new(
        MAX_HEAP,
        "Memory for kotlin-lsp",
        OptionKind::String(String::new()),
        "The most memory kotlin-lsp may use, as Java's -Xmx takes it: 3G, 4096m. Empty: \
             its own default (2 GB).",
    )])
    .launch(launch)
    // The standalone server with its own JetBrains Runtime 25: it needs
    // no JDK to run (ADR 0041). Pinned in ADR 0045.
    .install(
        InstallRecipe::Archive {
            url_template:
                "https://download.jetbrains.com/language-server/kotlin-server/{version}/{asset}"
                    .into(),
            version: "271.3588.0".into(),
            assets: vec![
                ArchiveAsset::pinned(
                    "linux-x64",
                    "kotlin-server-271.3588.0.tar.gz",
                    ArchiveFormat::TarGz,
                    "0232cf959ff59e138c7ce2e8665018ca4622cad1088d63aa727e5b4f6ce73717",
                    375_052_873,
                ),
                // A zip, despite its name.
                ArchiveAsset::pinned(
                    "darwin-arm64",
                    "kotlin-server-271.3588.0-aarch64.sit",
                    ArchiveFormat::Zip,
                    "db72f02b4a70936133d66ffbe7540bbed1da3740ab4822dc6684edd04e51b296",
                    365_630_939,
                ),
            ],
            entry: "kotlin-server-271.3588.0/bin/intellij-server".into(),
        },
        None,
    )
}

/// kotlin-lsp's system path for project `root`.
pub fn system_path(data_dir: Option<&Path>, root: &Path) -> PathBuf {
    let base = match data_dir {
        Some(d) => d.join(super::java::CACHE_FOLDER).join(ID),
        None => std::env::temp_dir().join("coqo-kotlin-lsp"),
    };
    base.join(super::project_folder(root))
}

/// `3G`, `4096m`: a valid `-Xmx` size.
fn heap(option: Option<&str>) -> Option<String> {
    let v = option.map(str::trim).unwrap_or("");
    let ok = v.len() >= 2
        && v[..v.len() - 1].bytes().all(|b| b.is_ascii_digit())
        && matches!(v.as_bytes()[v.len() - 1], b'g' | b'G' | b'm' | b'M');
    ok.then(|| v.to_owned())
}

fn launch(def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
    let system = system_path(cx.data_dir, cx.root);
    std::fs::create_dir_all(&system)
        .map_err(|e| format!("cannot create {}: {e}", system.display()))?;
    let mut args = def.args.clone();
    args.push(format!("--system-path={}", system.display()));
    let mut env = def.env.clone();
    if let Some(h) = heap(cx.str(MAX_HEAP)) {
        env.push(("IJ_JAVA_OPTIONS".into(), format!("-Xmx{h}")));
    }
    Ok(Launch {
        program: program.to_path_buf(),
        args,
        env,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn each_project_has_its_own_system_path() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path().join("data");
        let options: BTreeMap<String, Value> = [(MAX_HEAP.to_owned(), json!("3G"))].into();
        let cx = ConfigContext {
            root: Path::new("/w/checkout-service"),
            data_dir: Some(&data),
            options: &options,
        };
        let def = server();
        let program = Path::new("/opt/kotlin-lsp/bin/intellij-server");
        let l = def.launched(program, &cx).unwrap();
        assert_eq!(l.program, program);
        assert_eq!(l.args[0], "--stdio");
        let system = l.args[1].strip_prefix("--system-path=").unwrap();
        assert!(
            system.starts_with(
                &data
                    .join("lsp-cache/kotlin-lsp/checkout-service-")
                    .display()
                    .to_string()
            ),
            "{system}"
        );
        assert!(Path::new(system).is_dir());
        assert_eq!(l.env, [("IJ_JAVA_OPTIONS".to_owned(), "-Xmx3G".to_owned())]);
        // The same root, the same path; another root, another.
        assert_eq!(def.launched(program, &cx).unwrap(), l);
        let other = def
            .launched(
                program,
                &ConfigContext {
                    root: Path::new("/w/b/checkout-service"),
                    ..cx
                },
            )
            .unwrap();
        assert_ne!(other.args[1], l.args[1]);
        // No heap set, or a bad one: its own default.
        let options: BTreeMap<String, Value> = [(MAX_HEAP.to_owned(), json!("3G -Dx"))].into();
        let l = def
            .launched(
                program,
                &ConfigContext {
                    options: &options,
                    ..cx
                },
            )
            .unwrap();
        assert!(l.env.is_empty());
    }

    #[test]
    fn only_kotlin_files_and_ready_after_the_import() {
        let def = server();
        assert_eq!(def.language_of(Path::new("/w/A.kt")), Some("kotlin"));
        assert_eq!(
            def.language_of(Path::new("/w/build.gradle.kts")),
            Some("kotlin")
        );
        assert_eq!(def.language_of(Path::new("/w/A.java")), None);
        let r = def.ready.unwrap();
        assert!(r.matches(
            "intellij/workspaceImportState",
            &json!({"phase": "FINISHED", "folders": []})
        ));
        assert!(!r.matches(
            "intellij/workspaceImportState",
            &json!({"phase": "IMPORTING"})
        ));
    }
}
