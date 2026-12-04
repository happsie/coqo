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
//!   `JAVA_HOME`, so Coqo finds the JDK itself (the user's first, then the
//!   ones Coqo installed).
//! - **What the import needs** (#687, [`prepare`]): the JDKs a Gradle
//!   build's toolchains ask for that no JDK found has, and Maven for a
//!   Maven project without `mvnw` when there is no `mvn` on `PATH`, are
//!   installed by Coqo before the server starts ([`super::jdk`]). Gradle
//!   hears of Coqo's JDKs through `org.gradle.java.installations.paths`,
//!   and Coqo's Maven is first on the server's `PATH`.
//! - **Ready** once `intellij/workspaceImportState` reports its import over;
//!   its endless short "Indexing" progress after that is background work
//!   (#520). It always arrives, with phase `FINISHED`, whether the import
//!   worked, failed or was skipped (kotlin-lsp 271, #82).
//! - **A failed import is said** ([`notice`]): the import is over and the
//!   server answers, but without the project's modules and libraries, so
//!   every click would find nothing. Its first cause stays: a JDK the
//!   Gradle build needs, or Maven it can't run, said in its import log,
//!   before the folder's short "Gradle sync failed". A new import clears
//!   it.
//!
//! - **An expired build** ([`intellij::expired`], #817): an old kotlin-lsp
//!   found first (Homebrew's, on `PATH`) that says "This build of
//!   kotlin-server has expired." is not restarted; Coqo's own install runs
//!   instead, installed first if need be, and the row says which copy runs
//!   and why.
//!
//! Its custom notifications (`intellij/importLog`,
//! `intellij/workspaceImportState`) are read here only: kotlin-lsp is
//! pre-1.0, so a protocol change touches this module.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::intellij;
use super::java;
use super::jdk;
use crate::registry::{
    ArchiveAsset, ArchiveFormat, ConfigContext, Configured, DocumentFilter, InstallRecipe, Launch,
    OptionKind, RootMode, Said, ServerDef, ServerOption,
};
use crate::runtimes::Requirement;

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
/// The notification that streams the import's output, line by line.
pub const IMPORT_LOG: &str = "intellij/importLog";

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
    // `271.3588.0-EAP`, for the bolt and the PR checks (#82).
    .version_args(&["--version"])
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
    // An old preview build on `PATH` that has expired is skipped for
    // Coqo's own (#817).
    .expires(intellij::expired)
    // A failed import in its own words (#522, #82).
    .notice(notice)
    .keep_first_notice()
    .prepare(prepare)
    .remedy(remedy)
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
                // Checked against JetBrains' published `.sha256` (#82).
                ArchiveAsset::pinned(
                    "darwin-x64",
                    "kotlin-server-271.3588.0.sit",
                    ArchiveFormat::Zip,
                    "75685e727b7bb0adcc9d17d9a955d108e4bf6e6c19a6ec838d97315da50cb85a",
                    367_589_528,
                ),
                ArchiveAsset::pinned(
                    "linux-arm64",
                    "kotlin-server-271.3588.0-aarch64.tar.gz",
                    ArchiveFormat::TarGz,
                    "a31835754904fb6286a974bb415edbde971a19fb81646fd431601f57cf33ff52",
                    374_031_720,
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
    intellij::project_jdk(cx.str(JAVA_HOME), &java::machine_jdks(&[], cx.data_dir))
}

/// What an instance needs before it starts (#687): the JDKs the Gradle
/// build's toolchains ask for that no JDK found has, and Maven when the
/// project is a Maven build without `mvnw` and there is no `mvn` on
/// `PATH`. Blocking.
fn prepare(_def: &ServerDef, _program: &Path, cx: &ConfigContext<'_>) -> Vec<Requirement> {
    let jdks = java::machine_jdks(&[], cx.data_dir);
    let mut out = jdk::toolchain_requirements(cx.root, &jdks);
    let path = std::env::var_os("PATH");
    if jdk::needs_maven(cx.root, path.as_deref()) {
        out.push(Requirement::runtime(
            jdk::MAVEN,
            jdk::MAVEN_VERSION,
            "for this Maven build",
        ));
    }
    out
}

/// What a failed import lacks that Coqo installs (#687), from its
/// [`ImportCause`]: a toolchain JDK the build files didn't name plainly
/// (a version from a variable), or Maven. Then the server restarts.
pub fn remedy(said: &Said<'_>) -> Option<Requirement> {
    let Said::Notification { method, params } = *said else {
        return None;
    };
    if method != IMPORT_LOG {
        return None;
    }
    match import_cause(params)? {
        ImportCause::MissingToolchainJdk { version } => {
            jdk::jdk_requirement(version.parse().ok()?, "for this Gradle build")
        }
        ImportCause::MavenNotRunnable => Some(Requirement::runtime(
            jdk::MAVEN,
            jdk::MAVEN_VERSION,
            "for this Maven build",
        )),
    }
}

fn launch(_def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
    let mut launch = intellij::launched_in(
        program,
        cx,
        project_jdk(cx).as_ref(),
        &system_path(cx.data_dir, cx.root),
    )?;
    launch.env.extend(jdk::gradle_env(
        cx.data_dir,
        &jdk::in_use(cx.data_dir),
        std::env::var_os(jdk::JABBA_HOME).as_deref(),
    ));
    // Coqo's Maven, when it installed one, before the rest of `PATH`.
    if let Some(maven) = jdk::managed_maven(cx.data_dir) {
        let mut dirs = vec![maven.join("bin")];
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        if let Ok(path) = std::env::join_paths(dirs) {
            launch
                .env
                .push(("PATH".to_owned(), path.to_string_lossy().into_owned()));
        }
    }
    Ok(launch)
}

fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    intellij::configured(project_jdk(cx).as_ref())
}

/// Its notices: what keeps the project import from working, and nothing
/// once an import starts again or finishes well. The definition keeps the
/// first cause ([`ServerDef::keep_first_notice`]), so the folder's short
/// summary at the end does not replace it.
pub fn notice(said: &Said<'_>) -> Option<Option<String>> {
    let Said::Notification { method, params } = *said else {
        return None;
    };
    match method {
        IMPORT_LOG => import_log(params),
        intellij::IMPORT_STATE => match intellij::import_problem(params) {
            Some(problem) => Some(Some(problem)),
            None => {
                (params.get("phase").and_then(Value::as_str) == Some("FINISHED")).then_some(None)
            }
        },
        _ => None,
    }
}

/// A line of the import's output: a new import clears the last one's
/// notice; a cause with a clear fix is the notice.
fn import_log(params: &Value) -> Option<Option<String>> {
    if params.get("started").and_then(Value::as_bool) == Some(true) {
        return Some(None);
    }
    Some(Some(import_cause(params)?.notice()))
}

/// A cause of a failed kotlin-lsp import that has a clear fix, read from
/// one `intellij/importLog` message. The bolt row says it as
/// [`ImportCause::notice`]; code that can fix it itself (install the JDK,
/// fetch Maven) matches on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportCause {
    /// The Gradle build's toolchain asks for a JDK (`17`) that the machine
    /// lacks.
    MissingToolchainJdk { version: String },
    /// A Maven project without `mvnw`, and no `mvn` on the server's `PATH`.
    MavenNotRunnable,
}

impl ImportCause {
    /// What the bolt row says.
    pub fn notice(&self) -> String {
        match self {
            Self::MissingToolchainJdk { version } => format!(
                "The Gradle build needs JDK {version}, which isn't installed. Install JDK \
                 {version}, then restart the Kotlin server."
            ),
            Self::MavenNotRunnable => "The project has no Maven wrapper (mvnw), and Maven (mvn) \
                 isn't on the PATH Coqo sees. Install Maven or add the wrapper, then restart the \
                 Kotlin server."
                .to_owned(),
        }
    }
}

/// The cause with a clear fix in one `intellij/importLog` message's
/// params, if it names one.
pub fn import_cause(params: &Value) -> Option<ImportCause> {
    let message = params.get("message").and_then(Value::as_str)?;
    if let Some(version) = missing_toolchain(message) {
        return Some(ImportCause::MissingToolchainJdk { version });
    }
    let failed = params.get("failed").and_then(Value::as_bool) == Some(true);
    (failed && message.contains("Cannot run program \"mvn\""))
        .then_some(ImportCause::MavenNotRunnable)
}

/// The Java version of a Gradle toolchain the machine lacks: `17` from
/// "Cannot find a Java installation on your machine (…) matching:
/// {languageVersion=17, …}".
pub fn missing_toolchain(message: &str) -> Option<String> {
    if !message.contains("Cannot find a Java installation") {
        return None;
    }
    let rest = message.split("languageVersion=").nth(1)?;
    let version: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!version.is_empty()).then_some(version)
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

    fn said(method: &str, params: Value) -> Option<Option<String>> {
        notice(&Said::Notification {
            method,
            params: &params,
        })
    }

    fn log(message: &str, failed: bool) -> Value {
        json!({"type": if failed { 1 } else { 2 }, "message": message, "tool": "Maven",
               "failed": failed, "succeeded": false, "started": false})
    }

    /// What kotlin-lsp 271.3588.0 said, word for word, on a Gradle build
    /// that asks for a JDK 17 toolchain on a machine without one
    /// (spring-petclinic-kotlin), and on a Maven project without `mvnw`
    /// and without `mvn` on `PATH` (#82).
    /// What Coqo installs itself when an import says it lacks it (#687):
    /// a pinned toolchain JDK, Maven; not a JDK Coqo has no pin for.
    #[test]
    fn a_missing_jdk_or_maven_is_installed() {
        let remedied = |message: &str, failed: bool| {
            remedy(&Said::Notification {
                method: IMPORT_LOG,
                params: &log(message, failed),
            })
        };
        let toolchain = |v: &str| {
            format!(
                "> Cannot find a Java installation on your machine (Linux) matching: \
                 {{languageVersion={v}, vendor=any vendor}}."
            )
        };
        assert_eq!(
            remedied(&toolchain("17"), false),
            Some(Requirement::runtime(
                jdk::JDK,
                "17",
                "for this Gradle build"
            ))
        );
        assert_eq!(remedied(&toolchain("23"), false), None, "not pinned");
        assert_eq!(
            remedied("Cannot run program \"mvn\" (in directory \"/w\")", true),
            Some(Requirement::runtime(
                jdk::MAVEN,
                jdk::MAVEN_VERSION,
                "for this Maven build"
            ))
        );
        assert_eq!(remedied("[ERROR] something else", true), None);
    }

    #[test]
    fn a_cause_with_a_clear_fix_is_the_notice() {
        let toolchain = "      > Cannot find a Java installation on your machine (Linux \
             7.1.4-200.nobara.fc44.x86_64 amd64) matching: {languageVersion=17, vendor=any \
             vendor, implementation=vendor-specific, nativeImageCapable=false}. Toolchain \
             download repositories have not been configured.";
        assert_eq!(
            said(IMPORT_LOG, log(toolchain, false)),
            Some(Some(
                "The Gradle build needs JDK 17, which isn't installed. Install JDK 17, then \
                 restart the Kotlin server."
                    .into()
            ))
        );
        let no_mvn = "Failed to install the Maven import plugin: Cannot execute [mvn, \
             install:install-file, -f, /w/mavenPluginInstall-pom1.xml] in /w: Cannot run program \
             \"mvn\" (in directory \"/w\"): Exec failed, error: 2 (No such file or directory) ";
        let n = said(IMPORT_LOG, log(no_mvn, true)).flatten().unwrap();
        assert!(n.contains("no Maven wrapper (mvnw)"), "{n}");
        // The same causes as data, for code that fixes them itself.
        assert_eq!(
            import_cause(&log(toolchain, false)),
            Some(ImportCause::MissingToolchainJdk {
                version: "17".into()
            })
        );
        assert_eq!(
            import_cause(&log(no_mvn, true)),
            Some(ImportCause::MavenNotRunnable)
        );
        assert_eq!(import_cause(&log(no_mvn, false)), None);
        // Maven's own errors and the generic failure line are in the log,
        // not the notice: the import state says it failed.
        assert_eq!(
            said(
                IMPORT_LOG,
                log("[ERROR] Failed to execute goal on project b", false)
            ),
            None
        );
        assert_eq!(
            said(
                IMPORT_LOG,
                log(
                    "Failed to import Maven project in /w:\n[/w/mvnw] returned 1",
                    true
                )
            ),
            None
        );
        // A new import starts: the last one's notice is over.
        let started = json!({"type": 3, "message": "Importing with Gradle: /w", "tool": "Gradle",
                             "failed": false, "succeeded": false, "started": true});
        assert_eq!(said(IMPORT_LOG, started), Some(None));
    }

    /// kotlin-lsp 271 ends every import with phase `FINISHED`: a folder
    /// that failed or was skipped is a notice, one that worked clears it.
    #[test]
    fn the_import_state_says_how_it_ended() {
        let state = |folder: Value| json!({"phase": "FINISHED", "folders": [folder]});
        let n = said(
            intellij::IMPORT_STATE,
            state(
                json!({"folderUri": "file:///w/", "tool": "maven", "status": "FAILED",
                         "message": "Failed to import Maven project"}),
            ),
        )
        .flatten()
        .unwrap();
        assert!(
            n.starts_with("The Maven import of the project failed"),
            "{n}"
        );
        let n = said(
            intellij::IMPORT_STATE,
            state(json!({"folderUri": "file:///w/", "status": "BLOCKED",
                         "message": "noBuildSystemFound"})),
        )
        .flatten()
        .unwrap();
        assert!(n.contains("no Maven or Gradle build"), "{n}");
        assert_eq!(
            said(
                intellij::IMPORT_STATE,
                state(json!({"folderUri": "file:///w/", "tool": "maven", "status": "SUCCESS"}))
            ),
            Some(None)
        );
        assert_eq!(
            said(intellij::IMPORT_STATE, json!({"phase": "IN_PROGRESS"})),
            None
        );
        // Not its license: kotlin-lsp is free.
        assert_eq!(
            said(intellij::LICENSING_STATE, json!({"featuresDeclined": true})),
            None
        );
        assert_eq!(notice(&Said::Stderr("no active license found")), None);
        assert!(server().notice_keeps_cause);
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
