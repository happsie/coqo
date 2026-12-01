// SPDX-License-Identifier: Apache-2.0

//! Kotlin: JetBrains' free, standalone kotlin-lsp (ADR 0041, ADR 0045),
//! Kotlin's server by default (ADR 0049). The IntelliJ server
//! ([`super::intellij`]) is its alternative, run only when the user picks
//! it.
//!
//! kotlin-lsp is the IntelliJ family's launcher too (`bin/intellij-server`,
//! with its own JetBrains Runtime), so it runs the way the IntelliJ server
//! does (#521):
//!
//! - **System folder:** `--system-path=<data>/lsp-cache/kotlin-lsp/
//!   <project>-<hash>`, one per project root and the same on every start.
//!   Without it the server makes a new folder in the system's temp folder
//!   on every start (its config, system directory and log), rebuilds what
//!   that folder kept, and never removes it.
//! - **Project JDK** ([`intellij::project_jdk`]): `JAVA_HOME` for the
//!   Maven and Gradle import and `initializationOptions.defaultSdk`. A
//!   daemon started from the desktop does not have the shell's
//!   `JAVA_HOME`, so Coqo finds the JDK itself.
//! - **Ready** once `intellij/workspaceImportState` reports its import over;
//!   its endless short "Indexing" progress after that is background work
//!   (#520).

use std::path::{Path, PathBuf};

use super::intellij;
use super::java;
use crate::registry::{
    ArchiveAsset, ArchiveFormat, ConfigContext, Configured, DocumentFilter, InstallRecipe, Launch,
    OptionKind, RootMode, ServerDef, ServerOption,
};

/// The server's id.
pub const ID: &str = "kotlin-lsp";
/// The bolt language it serves.
pub const LANGUAGE: &str = "kotlin";
/// Kotlin's alternatives (ADR 0049): kotlin-lsp, then the IntelliJ server,
/// which runs only when picked.
pub const ALTERNATIVES: &[&str] = &[ID, intellij::ID];
/// Option `lsp.kotlin-lsp.java_home`: the project JDK.
pub const JAVA_HOME: &str = intellij::JAVA_HOME;
/// Option `lsp.kotlin-lsp.max_heap`: the server's `-Xmx`.
pub const MAX_HEAP: &str = intellij::MAX_HEAP;

/// kotlin-lsp's definition.
pub fn server() -> ServerDef {
    ServerDef::new(
        ID,
        "Kotlin (JetBrains kotlin-lsp)",
        "kotlin-lsp",
        vec![DocumentFilter::new("kotlin", &["*.kt", "*.kts"])],
    )
    .also(&["kotlin-lsp.sh"])
    .args(&["--stdio"])
    .roots(RootMode::Outermost, java::ROOT_MARKERS)
    // Library classes and the JDK; fetched with LSP's generic request
    // until #82 knows better.
    .virtual_docs(&["jar", "jrt"], None)
    // Loaded once its import is over, as the IntelliJ server: its
    // work-done progress never stops (#520).
    .ready_when_any(
        intellij::IMPORT_STATE,
        "/phase",
        &["FINISHED", "FAILED", "CANCELLED"],
    )
    // A failed import in its own words (#522).
    .notice(intellij::notice)
    .options(options())
    .configure(configure)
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

fn options() -> Vec<ServerOption> {
    vec![
        ServerOption::new(
            JAVA_HOME,
            "Project JDK",
            OptionKind::String(String::new()),
            "The JDK kotlin-lsp imports and resolves the project with (a JDK home folder). \
             Unset: JAVA_HOME if it is a JDK, else the newest JDK found.",
        )
        .user_only(),
        ServerOption::new(
            MAX_HEAP,
            "Maximum heap",
            OptionKind::String(String::new()),
            "kotlin-lsp's -Xmx, such as 4g. Unset: the server's own default.",
        ),
    ]
}

/// Project `root`'s `--system-path`.
pub fn system_path(data_dir: Option<&Path>, root: &Path) -> PathBuf {
    intellij::state_folder_of(ID, data_dir).join(super::project_folder(root))
}

fn project_jdk(cx: &ConfigContext<'_>) -> Option<java::Jdk> {
    intellij::project_jdk(cx.str(JAVA_HOME), &java::machine_jdks(&[]))
}

fn launch(_def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
    intellij::launched_in(
        program,
        cx,
        project_jdk(cx).as_ref(),
        &system_path(cx.data_dir, cx.root),
    )
}

fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    intellij::configured(project_jdk(cx).as_ref())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    use serde_json::{Value, json};

    use super::*;

    fn executable(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// One system folder per project root under Coqo's data folder, the
    /// same on every start; the project JDK as `JAVA_HOME` and
    /// `defaultSdk`; the heap as `-Xmx` (#521).
    #[test]
    fn it_runs_in_its_own_system_folder_with_the_project_jdk() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let root = tmp.path().join("shop");
        let jdk = tmp.path().join("jdk-21");
        executable(&jdk.join("bin/java"));
        executable(&jdk.join("bin/javac"));
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"21.0.4\"\n").unwrap();
        let options: BTreeMap<String, Value> = [
            (JAVA_HOME.to_owned(), json!(jdk.display().to_string())),
            (MAX_HEAP.to_owned(), json!("3g")),
        ]
        .into();
        let cx = ConfigContext {
            root: &root,
            data_dir: Some(&data),
            options: &options,
        };
        let def = server();
        let program = Path::new("/opt/kotlin-lsp/bin/intellij-server");
        let first = def.launched(program, &cx).unwrap();
        let again = def.launched(program, &cx).unwrap();
        let system = data
            .join("lsp-cache/kotlin-lsp")
            .join(super::super::project_folder(&root));
        assert_eq!(
            first.args,
            [
                "--stdio".to_owned(),
                format!("--system-path={}", system.display())
            ]
        );
        assert_eq!(first.args, again.args, "the same folder on every start");
        assert!(system.is_dir());
        let env: BTreeMap<_, _> = first.env.iter().cloned().collect();
        assert_eq!(env.get("JAVA_HOME"), Some(&jdk.display().to_string()));
        assert!(env["IJ_JAVA_OPTIONS"].ends_with("-Xmx3g"), "{env:?}");
        let configured = def.configured(&cx);
        assert_eq!(
            configured.init_options,
            Some(json!({"defaultSdk": jdk.display().to_string()}))
        );
        // Another project has its own folder.
        let other = tmp.path().join("billing");
        let cx2 = ConfigContext {
            root: &other,
            options: &options,
            ..cx
        };
        assert_ne!(def.launched(program, &cx2).unwrap().args, first.args);
    }
}
