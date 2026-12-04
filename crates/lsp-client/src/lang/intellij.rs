// SPDX-License-Identifier: Apache-2.0

//! Java and Kotlin: JetBrains' "Java and Kotlin by IntelliJ IDEA" server,
//! `intellij-server` (#460, ADR 0047). It is the opt-in alternative to JDT
//! LS and kotlin-lsp (ADR 0049): it runs only when the user picks it for
//! Java or Kotlin, never under *Automatic*, even when it is the only one
//! found. One process per project root serves `.java`, `.kt` and `.kts`,
//! with IntelliJ's own navigation across the two, and Java and Kotlin share
//! it when both pick it.
//!
//! **Licensing (a hard rule, the same stance as PLAN §7.3 for Claude):** the
//! server is commercial. Coqo only runs the user's **own, unmodified**
//! install, and:
//! - never downloads, bundles or redistributes it: it has no install recipe;
//! - never accepts its EULA, starts a trial, or handles license keys,
//!   license servers or JetBrains sign-in: it never passes `--eula`,
//!   `--license-key`, `--license-key-file`, `--license-server`, `--region`
//!   or `--data-sharing`, never sends `eulaHash`, and never calls the
//!   server's `jetbrains/licensing/*` requests;
//! - when the server is not activated, shows what the server says, with
//!   "Activate it in JetBrains' own flow" ([`notice`]).
//!
//! The server remembers an accepted EULA per user and machine (its
//! `--help`), and finds a JetBrains Account license signed in on the
//! machine by itself, so an install the user set up in VS Code or with the
//! server's own `intellij-server license` command works as it is.
//!
//! - **Finding it:** `lsp.intellij-server.command`, then `intellij-server`
//!   on `PATH`, then [`known_installs`] (the VS Code extension
//!   `JetBrains.intellij-server` in VS Code, Insiders, Cursor, VSCodium or
//!   Windsurf, and JetBrains Toolbox apps). The free kotlin-lsp is also
//!   called `intellij-server`: [`accept`] skips it (its `product-info.json`
//!   names `kotlin-server`).
//! - **Running:** `intellij-server --stdio --system-path=<data>/lsp-cache/
//!   intellij-server/<project>-<hash>`: one system folder (config, lock,
//!   logs) per project root, since one server owns it. The project's JDK
//!   ([`project_jdk`]) goes in as `JAVA_HOME` (Maven and Gradle imports) and
//!   `initializationOptions.defaultSdk` (symbol resolution).
//! - **Ready** when `intellij/workspaceImportState` reports a `phase` that
//!   is over (`FINISHED`, `FAILED`, `CANCELLED`).
//! - **Library classes and the JDK** are `jar:` and `jrt:` virtual
//!   documents, fetched with `workspace/textDocumentContent`.
//! - **An expired build** ([`expired`], #817): JetBrains' preview builds
//!   stop working on a date. One says "This build of kotlin-server has
//!   expired." on stderr and exits (code 7, which is not documented, so
//!   the words are the signal). That copy is never restarted, and Coqo
//!   looks for the next one (for kotlin-lsp, its own install).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::java::{self, Jdk};
use crate::registry::{
    ConfigContext, Configured, DocumentFilter, Launch, OptionKind, RootMode, Said, ServerDef,
    ServerOption,
};

/// The server's id.
pub const ID: &str = "intellij-server";
/// Option `lsp.intellij-server.java_home`: the project JDK.
pub const JAVA_HOME: &str = "java_home";
/// Option `lsp.intellij-server.max_heap`: the server's `-Xmx`.
pub const MAX_HEAP: &str = "max_heap";
/// What the bolt says when it is not found.
pub const NEEDS: &str = "Needs JetBrains' IntelliJ server (your license)";
/// Its docs: installing it and activating a license, in JetBrains' flow.
pub const DOCS: &str = "https://www.jetbrains.com/help/intellij-vscode/get_started_vs_code.html";
/// The note after anything the server says about its license or EULA.
pub const ACTIVATE: &str = "Activate it in JetBrains' own flow.";
/// Arguments Coqo never passes: accepting the EULA, licensing, and the
/// user's consent choices are the user's, in JetBrains' own flow.
pub const NEVER_PASSED: &[&str] = &[
    "--eula",
    "--license-key",
    "--license-key-file",
    "--license-server",
    "--region",
    "--data-sharing",
];
/// The notification that reports the project import.
pub const IMPORT_STATE: &str = "intellij/workspaceImportState";
/// The notification that reports the server's license.
pub const LICENSING_STATE: &str = "jetbrains/licensing/state";

/// The server's definition.
pub fn server() -> ServerDef {
    ServerDef::new(
        ID,
        "Java and Kotlin (JetBrains IntelliJ server)",
        "intellij-server",
        vec![
            DocumentFilter::new("java", &["*.java"]),
            DocumentFilter::new("kotlin", &["*.kt", "*.kts"]),
        ],
    )
    .args(&["--stdio"])
    .roots(RootMode::Outermost, java::ROOT_MARKERS)
    .version_args(&["--version"])
    .virtual_docs(&["jar", "jrt"], None)
    .ready_when_any(IMPORT_STATE, "/phase", &["FINISHED", "FAILED", "CANCELLED"])
    .locate(known_installs)
    .known_places(&[
        "VS Code extension JetBrains.intellij-server: ~/.vscode, ~/.vscode-insiders, ~/.cursor, ~/.vscode-oss and ~/.windsurf, in extensions/",
        "JetBrains Toolbox apps: ~/.local/share/JetBrains/Toolbox/apps and ~/Library/Application Support/JetBrains/Toolbox/apps",
    ])
    .accept(accept)
    .expires(expired)
    .notice(notice)
    .needs(NEEDS, DOCS)
    .per_language()
    .only_when_picked()
    .options(options())
    .configure(configure)
    .launch(launch)
}

fn options() -> Vec<ServerOption> {
    vec![
        ServerOption::new(
            JAVA_HOME,
            "Project JDK",
            OptionKind::String(String::new()),
            "The JDK the IntelliJ server imports and resolves the project with (a JDK home \
             folder). Unset: JAVA_HOME if it is a JDK, else the newest JDK found.",
        )
        .user_only(),
        ServerOption::new(
            MAX_HEAP,
            "Maximum heap",
            OptionKind::String(String::new()),
            "The IntelliJ server's -Xmx, such as 4g. Unset: the server's own default.",
        ),
    ]
}

// ---- finding the user's install ------------------------------------------------

/// The editors that install VS Code extensions, by their home folder.
const EDITORS: &[&str] = &[
    ".vscode",
    ".vscode-insiders",
    ".cursor",
    ".vscode-oss",
    ".windsurf",
];

/// The extension's folder name prefix (`jetbrains.intellij-server-1.0.86-
/// linux-x64`).
const EXTENSION: &str = "jetbrains.intellij-server-";

/// `1.0.86-linux-x64` → `[1, 0, 86]`, for newest first.
fn version_key(name: &str) -> Vec<u64> {
    name.split(['.', '-'])
        .map_while(|p| p.parse().ok())
        .collect()
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// The user's own installs in known places, best first (newest extension
/// first). Only folder names are listed and launchers looked for: nothing
/// in the editors' settings or JetBrains' config is read. Blocking.
pub fn known_installs(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    // The VS Code extension carries the server in `server/` (its `.vsix`
    // holds `extension/server/bin/intellij-server`).
    let mut extensions: Vec<(Vec<u64>, PathBuf)> = Vec::new();
    for editor in EDITORS {
        for dir in entries(&home.join(editor).join("extensions")) {
            let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(version) = name
                .to_ascii_lowercase()
                .strip_prefix(EXTENSION)
                .map(version_key)
            else {
                continue;
            };
            extensions.push((version, dir.join("server/bin/intellij-server")));
        }
    }
    extensions.sort_by(|a, b| b.0.cmp(&a.0));
    out.extend(extensions.into_iter().map(|(_, p)| p));
    // JetBrains Toolbox apps that carry the launcher (the new layout
    // `apps/<app>/`, the old `apps/<app>/ch-0/<build>/`, macOS bundles).
    for apps in [
        home.join(".local/share/JetBrains/Toolbox/apps"),
        home.join("Library/Application Support/JetBrains/Toolbox/apps"),
    ] {
        for app in entries(&apps) {
            let mut homes = vec![app.clone()];
            for channel in entries(&app) {
                if channel
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("ch-"))
                {
                    let mut builds = entries(&channel);
                    builds.sort_by(|a, b| b.cmp(a));
                    homes.extend(builds);
                }
            }
            for h in homes {
                out.push(h.join("bin/intellij-server"));
                out.push(h.join("Contents/bin/intellij-server"));
            }
        }
    }
    out
}

/// The install folder of `program` (`<install>/bin/intellij-server`).
fn install_of(program: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(program).ok()?;
    Some(real.parent()?.parent()?.to_path_buf())
}

/// Whether `program` is the IntelliJ server, not the free kotlin-lsp
/// (whose launcher has the same name). Reads only the install's own
/// `product-info.json`.
///
/// # Errors
///
/// Why it is not the IntelliJ server.
pub fn accept(program: &Path) -> Result<(), String> {
    let Some(install) = install_of(program) else {
        return Ok(());
    };
    let Ok(text) = std::fs::read_to_string(install.join("product-info.json")) else {
        return Ok(());
    };
    let info: Value = serde_json::from_str(&text).unwrap_or_default();
    let name = info.get("name").and_then(Value::as_str).unwrap_or("");
    if name == "kotlin-server" {
        return Err("it is JetBrains' kotlin-lsp (Kotlin only), not the IntelliJ server".into());
    }
    Ok(())
}

// ---- running -------------------------------------------------------------------

/// Where the server keeps its system folders for every project:
/// `<data>/lsp-cache/intellij-server`, or the system's temp folder without
/// a data folder (tools).
pub fn state_folder(data_dir: Option<&Path>) -> PathBuf {
    state_folder_of(ID, data_dir)
}

/// Server `id`'s folder of per-project system folders:
/// `<data>/lsp-cache/<id>`, or `coqo-<id>` in the system's temp folder
/// without a data folder (tools). The IntelliJ family shares the layout.
pub(crate) fn state_folder_of(id: &str, data_dir: Option<&Path>) -> PathBuf {
    match data_dir {
        Some(d) => d.join(java::CACHE_FOLDER).join(id),
        None => std::env::temp_dir().join(format!("coqo-{id}")),
    }
}

/// Project `root`'s `--system-path`.
pub fn system_path(data_dir: Option<&Path>, root: &Path) -> PathBuf {
    state_folder(data_dir).join(super::project_folder(root))
}

/// Whether `home` is a JDK (it has `javac`), not only a runtime.
fn is_jdk(home: &Path) -> bool {
    home.join("bin/javac").is_file()
}

/// The project JDK: the `java_home` option if it is a JDK, else the first
/// JDK of `jdks` (`JAVA_HOME` first, then the newest installed).
pub fn project_jdk(option: Option<&str>, jdks: &[Jdk]) -> Option<Jdk> {
    if let Some(home) = option.map(str::trim).filter(|o| !o.is_empty()) {
        let home = PathBuf::from(home);
        if is_jdk(&home)
            && let Some(major) = java::jdk_major(&home)
        {
            return Some(Jdk { home, major });
        }
    }
    jdks.iter().find(|j| is_jdk(&j.home)).cloned()
}

/// `4g`, `1500m`: a valid `-Xmx` size.
fn heap(option: Option<&str>) -> Option<String> {
    let v = option.map(str::trim).unwrap_or("");
    let ok = v.len() >= 2
        && v[..v.len() - 1].bytes().all(|b| b.is_ascii_digit())
        && matches!(v.as_bytes()[v.len() - 1], b'g' | b'G' | b'm' | b'M');
    ok.then(|| v.to_owned())
}

/// How one instance runs with the project JDK `jdk`. Creates its system
/// folder.
///
/// # Errors
///
/// When the system folder cannot be created.
pub fn launched(
    program: &Path,
    cx: &ConfigContext<'_>,
    jdk: Option<&Jdk>,
) -> Result<Launch, String> {
    launched_in(program, cx, jdk, &system_path(cx.data_dir, cx.root))
}

/// [`launched`] with the system folder `system`: the IntelliJ family
/// (kotlin-lsp too) runs the same launcher, each with its own folders.
///
/// # Errors
///
/// When the system folder cannot be created.
pub(crate) fn launched_in(
    program: &Path,
    cx: &ConfigContext<'_>,
    jdk: Option<&Jdk>,
    system: &Path,
) -> Result<Launch, String> {
    std::fs::create_dir_all(system)
        .map_err(|e| format!("cannot create {}: {e}", system.display()))?;
    let mut env = Vec::new();
    if let Some(j) = jdk {
        env.push(("JAVA_HOME".to_owned(), j.home.display().to_string()));
    }
    if let Some(h) = heap(cx.str(MAX_HEAP)) {
        // After the user's own options: the last -Xmx wins.
        let mine = format!("-Xmx{h}");
        let options = match std::env::var("IJ_JAVA_OPTIONS") {
            Ok(theirs) if !theirs.trim().is_empty() => format!("{theirs} {mine}"),
            _ => mine,
        };
        env.push(("IJ_JAVA_OPTIONS".to_owned(), options));
    }
    Ok(Launch {
        program: program.to_path_buf(),
        args: vec![
            "--stdio".to_owned(),
            format!("--system-path={}", system.display()),
        ],
        env,
    })
}

fn launch(_def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
    let jdks = java::machine_jdks(&[], cx.data_dir);
    launched(program, cx, project_jdk(cx.str(JAVA_HOME), &jdks).as_ref())
}

/// Its configuration with the project JDK `jdk`: `defaultSdk`, and nothing
/// about the EULA or licensing.
pub fn configured(jdk: Option<&Jdk>) -> Configured {
    Configured {
        init_options: jdk.map(|j| json!({ "defaultSdk": j.home.display().to_string() })),
        settings: Value::Null,
    }
}

fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let jdks = java::machine_jdks(&[], cx.data_dir);
    configured(project_jdk(cx.str(JAVA_HOME), &jdks).as_ref())
}

// ---- what it says --------------------------------------------------------------

/// Whether a stderr line says the build has expired: "This build of
/// kotlin-server has expired." (an old kotlin-lsp on `PATH`, #817), and
/// the same words from any server of the IntelliJ family. A license that
/// expired is something else ([`notice`]).
pub fn expired(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    l.contains("this build of") && l.contains("has expired")
}

/// `text` and the activation note, as one sentence after another.
fn with_note(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) {
        format!("{text} {ACTIVATE}")
    } else {
        format!("{text}. {ACTIVATE}")
    }
}

/// Whether a stderr line is about its EULA or license being missing.
fn about_terms(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    let eula = l.contains("eula")
        && ["accept", "requir", "missing", "not "]
            .iter()
            .any(|w| l.contains(w));
    let license = (l.contains("license") || l.contains("licence"))
        && [
            "no active",
            "not found",
            "requir",
            "expired",
            "refused",
            "invalid",
            "without",
        ]
        .iter()
        .any(|w| l.contains(w));
    eula || license
}

/// Its notices: what `jetbrains/licensing/state` says when it declines its
/// features or its license is in a grace period (cleared once a license is
/// valid), and a stderr line about its EULA or license. Coqo only reads
/// these: activating is the user's, in JetBrains' own flow.
pub fn notice(said: &Said<'_>) -> Option<Option<String>> {
    match *said {
        Said::Notification { method, params } if method == LICENSING_STATE => {
            let valid = params
                .pointer("/activeLicense/status")
                .and_then(Value::as_str)
                == Some("Valid");
            if valid {
                return Some(None);
            }
            if params.get("featuresDeclined").and_then(Value::as_bool) == Some(true) {
                let reason = params
                    .get("parkedReason")
                    .and_then(Value::as_str)
                    .unwrap_or("no active license");
                return Some(Some(with_note(&format!(
                    "The IntelliJ server declines its features: {reason}"
                ))));
            }
            if let Some(deadline) = params.get("graceDeadline").and_then(Value::as_str) {
                return Some(Some(with_note(&format!(
                    "The IntelliJ server's license lapsed; it keeps working until {deadline}"
                ))));
            }
            Some(None)
        }
        Said::Stderr(line) if about_terms(line) => Some(Some(with_note(line))),
        Said::Notification { method, params } if method == IMPORT_STATE => {
            import_problem(params).map(Some)
        }
        _ => None,
    }
}

/// What went wrong with the project import, from an
/// `intellij/workspaceImportState` (#522, #82): its phase `FAILED`, or a
/// folder whose `status` is `FAILED` or `BLOCKED`. The IntelliJ family
/// (kotlin-lsp 271) reports a failed Maven or Gradle import as phase
/// `FINISHED` with the folder `FAILED`, and a folder it would not import
/// (no build, or both Gradle and Maven) as `BLOCKED`: the server is ready
/// then, but knows nothing of the project's modules and libraries. `None`:
/// nothing went wrong, or it is not over.
pub(crate) fn import_problem(params: &Value) -> Option<String> {
    let folders = params
        .get("folders")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let status = |f: &Value, want: &str| f.get("status").and_then(Value::as_str) == Some(want);
    if let Some(f) = folders.iter().find(|f| status(f, "BLOCKED")) {
        return Some(import_blocked(
            f.get("message").and_then(Value::as_str).unwrap_or(""),
        ));
    }
    if let Some(f) = folders.iter().find(|f| status(f, "FAILED")) {
        return Some(import_failed(f.get("tool").and_then(Value::as_str)));
    }
    (params.get("phase").and_then(Value::as_str) == Some("FAILED"))
        .then(|| import_failed(params.pointer("/folders/0/tool").and_then(Value::as_str)))
}

/// Why a folder was not imported, from its `BLOCKED` reason.
fn import_blocked(reason: &str) -> String {
    match reason {
        "ambiguousBuildSystem" => "The project has both a Gradle and a Maven build, and the \
             server imports only one when told which: it imported neither, so code in other \
             modules and libraries won't resolve."
            .to_owned(),
        "noBuildSystemFound" => "The server found no Maven or Gradle build in the project \
             root, so it imported nothing: code in other modules and libraries won't resolve. \
             Open the folder that has the pom.xml or build.gradle.kts."
            .to_owned(),
        other => format!(
            "The server skipped the project import ({other}): code in other modules and \
             libraries won't resolve. The server's log says why."
        ),
    }
}

/// "The Gradle import of the project failed…": the server is ready, but
/// knows nothing of the project's modules.
fn import_failed(tool: Option<&str>) -> String {
    let tool = tool
        .map(|t| {
            let mut c = t.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .filter(|t| !t.is_empty());
    match tool {
        Some(t) => format!(
            "The {t} import of the project failed: code in other modules and libraries may not \
             resolve. The server's log says why."
        ),
        None => {
            "The project import failed: code in other modules and libraries may not resolve. The \
                 server's log says why."
                .to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::registry::{Lookup, resolve};
    use coqo_protocol::methods::lsp::CommandSource;

    fn executable(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn jdk(dir: &Path, version: &str, javac: bool) -> Jdk {
        executable(&dir.join("bin/java"));
        if javac {
            executable(&dir.join("bin/javac"));
        }
        std::fs::write(dir.join("release"), format!("JAVA_VERSION=\"{version}\"\n")).unwrap();
        Jdk {
            home: dir.to_path_buf(),
            major: java::jdk_major(dir).unwrap(),
        }
    }

    fn cx<'a>(
        root: &'a Path,
        data: &'a Path,
        options: &'a BTreeMap<String, Value>,
    ) -> ConfigContext<'a> {
        ConfigContext {
            root,
            data_dir: Some(data),
            options,
        }
    }

    #[test]
    fn it_serves_java_and_kotlin_with_one_row_each_and_no_install() {
        let def = server();
        assert_eq!(def.language_of(Path::new("/w/A.java")), Some("java"));
        assert_eq!(def.language_of(Path::new("/w/B.kt")), Some("kotlin"));
        assert_eq!(
            def.language_of(Path::new("/w/build.gradle.kts")),
            Some("kotlin")
        );
        assert!(def.per_language);
        assert!(def.install.is_none(), "Coqo never installs it");
        assert_eq!(def.needs.as_ref().map(|n| n.label.as_str()), Some(NEEDS));
        assert!(
            def.args
                .iter()
                .all(|a| !NEVER_PASSED.iter().any(|n| a.starts_with(n)))
        );
    }

    #[test]
    fn each_project_gets_its_own_system_path_and_no_licensing_flags() {
        let dir = tempfile::tempdir().unwrap();
        let (data, a, b) = (
            dir.path().join("data"),
            dir.path().join("w/a"),
            dir.path().join("w/b"),
        );
        let options = BTreeMap::new();
        let j = jdk(&dir.path().join("jdk25"), "25.0.1", true);
        let program = Path::new("/opt/intellij-server/bin/intellij-server");
        let la = launched(program, &cx(&a, &data, &options), Some(&j)).unwrap();
        let lb = launched(program, &cx(&b, &data, &options), None).unwrap();
        assert_eq!(la.program, program);
        assert_eq!(la.args[0], "--stdio");
        let sys = format!("--system-path={}", system_path(Some(&data), &a).display());
        assert_eq!(la.args[1], sys);
        assert!(system_path(Some(&data), &a).is_dir());
        assert_ne!(la.args[1], lb.args[1]);
        assert!(la.args[1].contains("lsp-cache/intellij-server/a-"));
        for l in [&la, &lb] {
            for a in &l.args {
                assert!(!NEVER_PASSED.iter().any(|n| a.starts_with(n)), "{a}");
            }
            for (k, _) in &l.env {
                assert!(!k.contains("EULA") && !k.contains("LICENSE"), "{k}");
            }
        }
        assert_eq!(
            la.env,
            [("JAVA_HOME".to_owned(), j.home.display().to_string())]
        );
        assert!(lb.env.is_empty());
        // The heap, when set.
        let options = BTreeMap::from([(MAX_HEAP.to_owned(), json!("6g"))]);
        let l = launched(program, &cx(&a, &data, &options), None).unwrap();
        let opts = &l
            .env
            .iter()
            .find(|(k, _)| k == "IJ_JAVA_OPTIONS")
            .unwrap()
            .1;
        assert!(opts.ends_with("-Xmx6g"), "{opts}");
        let options = BTreeMap::from([(MAX_HEAP.to_owned(), json!("lots"))]);
        let l = launched(program, &cx(&a, &data, &options), None).unwrap();
        assert!(l.env.is_empty());
    }

    #[test]
    fn the_project_jdk_is_the_option_else_the_first_real_jdk() {
        let dir = tempfile::tempdir().unwrap();
        let jre = jdk(&dir.path().join("jre25"), "25", false);
        let j21 = jdk(&dir.path().join("jdk21"), "21.0.4", true);
        let j17 = jdk(&dir.path().join("jdk17"), "17.0.9", true);
        let found = [jre.clone(), j21.clone(), j17.clone()];
        assert_eq!(
            project_jdk(None, &found),
            Some(j21.clone()),
            "a JRE is skipped"
        );
        let opt = j17.home.display().to_string();
        assert_eq!(project_jdk(Some(&opt), &found), Some(j17));
        let bad = jre.home.display().to_string();
        assert_eq!(project_jdk(Some(&bad), &found), Some(j21.clone()));
        assert_eq!(project_jdk(None, &[]), None);
        let c = configured(Some(&j21));
        assert_eq!(
            c.init_options,
            Some(json!({ "defaultSdk": j21.home.display().to_string() }))
        );
        assert!(c.init_options.unwrap().get("eulaHash").is_none());
        assert_eq!(configured(None).init_options, None);
    }

    #[test]
    fn it_is_found_in_the_vs_code_extension_newest_first_and_in_toolbox() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let old = home.join(".vscode/extensions/jetbrains.intellij-server-1.0.9-linux-x64/server/bin/intellij-server");
        let new = home.join(".cursor/extensions/jetbrains.intellij-server-1.0.86-linux-x64/server/bin/intellij-server");
        let other = home.join(".vscode/extensions/redhat.java-1.40.0/server/bin/intellij-server");
        let tb =
            home.join(".local/share/JetBrains/Toolbox/apps/intellij-server/bin/intellij-server");
        for p in [&old, &new, &other, &tb] {
            executable(p);
        }
        let found = known_installs(home);
        let pos = |p: &Path| found.iter().position(|f| f == p);
        assert_eq!(pos(&new), Some(0));
        assert_eq!(pos(&old), Some(1));
        assert!(pos(&other).is_none());
        assert!(pos(&tb).is_some());
        // Through the resolver: after PATH, marked as the user's own.
        let def = server();
        let lookup = Lookup {
            path: Some(home.join("empty-path").into_os_string()),
            home: Some(home.to_path_buf()),
            ..Lookup::default()
        };
        let r = resolve(&def, &lookup);
        assert_eq!(r.program.as_deref(), Some(new.as_path()));
        assert_eq!(r.source, Some(CommandSource::Known));
        // No home: known places are not looked in.
        let r = resolve(
            &def,
            &Lookup {
                home: None,
                ..lookup
            },
        );
        assert!(r.is_missing());
    }

    #[test]
    fn the_free_kotlin_lsp_is_not_taken_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let kotlin = dir.path().join("kotlin-server-271/bin/intellij-server");
        executable(&kotlin);
        std::fs::write(
            dir.path().join("kotlin-server-271/product-info.json"),
            r#"{"name": "kotlin-server", "productCode": "ILS"}"#,
        )
        .unwrap();
        let theirs = dir.path().join("server/bin/intellij-server");
        executable(&theirs);
        std::fs::write(
            dir.path().join("server/product-info.json"),
            r#"{"name": "IntelliJ server"}"#,
        )
        .unwrap();
        assert!(accept(&kotlin).unwrap_err().contains("kotlin-lsp"));
        assert_eq!(accept(&theirs), Ok(()));
        let path =
            std::env::join_paths([kotlin.parent().unwrap(), theirs.parent().unwrap()]).unwrap();
        let r = resolve(
            &server(),
            &Lookup {
                path: Some(path),
                ..Lookup::default()
            },
        );
        assert_eq!(r.program.as_deref(), Some(theirs.as_path()));
        assert!(
            r.tried.iter().any(|t| t.contains("skipped")),
            "{:?}",
            r.tried
        );
    }

    #[test]
    fn it_is_ready_when_the_import_is_over() {
        let def = server();
        let ready = def.ready.as_ref().unwrap();
        for phase in ["FINISHED", "FAILED", "CANCELLED"] {
            assert!(
                ready.matches(IMPORT_STATE, &json!({ "phase": phase })),
                "{phase}"
            );
        }
        assert!(!ready.matches(IMPORT_STATE, &json!({ "phase": "IN_PROGRESS" })));
        assert!(!ready.matches("intellij/importLog", &json!({ "phase": "FINISHED" })));
    }

    /// A failed import is a notice (#522); a finished one says nothing, so a
    /// license notice stays.
    #[test]
    fn a_failed_import_is_a_notice() {
        let said = |params: Value| {
            notice(&Said::Notification {
                method: IMPORT_STATE,
                params: &params,
            })
        };
        let failed = said(json!({
            "phase": "FAILED",
            "folders": [{"folderUri": "file:///w/", "tool": "gradle", "status": "FAILED"}],
        }));
        let text = failed.flatten().unwrap();
        assert!(
            text.starts_with("The Gradle import of the project failed"),
            "{text}"
        );
        assert!(
            said(json!({"phase": "FAILED"}))
                .flatten()
                .unwrap()
                .starts_with("The project import failed")
        );
        assert_eq!(said(json!({"phase": "FINISHED"})), None);
        // How kotlin-lsp 271 says a Maven or Gradle import failed: the
        // phase is over, the folder failed (#82).
        let text = said(json!({
            "phase": "FINISHED",
            "folders": [{"folderUri": "file:///w/", "tool": "maven", "status": "FAILED",
                         "message": "Failed to import Maven project"}],
        }))
        .flatten()
        .unwrap();
        assert!(
            text.starts_with("The Maven import of the project failed"),
            "{text}"
        );
        // A folder it would not import.
        let text = said(json!({
            "phase": "FINISHED",
            "folders": [{"folderUri": "file:///w/", "status": "BLOCKED",
                         "message": "ambiguousBuildSystem"}],
        }))
        .flatten()
        .unwrap();
        assert!(text.contains("both a Gradle and a Maven build"), "{text}");
        // A finished import says nothing, so a license notice stays.
        assert_eq!(
            said(json!({
                "phase": "FINISHED",
                "folders": [{"folderUri": "file:///w/", "tool": "maven", "status": "SUCCESS"}],
            })),
            None
        );
    }

    /// An old kotlin-lsp's stderr, word for word (#817): only the line
    /// about the build expiring is the signal, for kotlin-lsp and this
    /// server alike; a license that expired is a notice instead.
    #[test]
    fn an_expired_build_is_known_by_its_words() {
        assert!(expired("This build of kotlin-server has expired."));
        assert!(expired("This build of IntelliJ IDEA has expired"));
        for line in [
            "WARNING: kotlin-lsp.sh is deprecated and will be removed in a future release. Use bin/intellij-server instead.",
            "The IDE will now close.",
            "Please download a new build from https://www.jetbrains.com/",
            "Your license has expired",
        ] {
            assert!(!expired(line), "{line}");
        }
        let line = "This build of kotlin-server has expired.";
        for def in [server(), crate::lang::kotlin::server()] {
            assert!(def.expired.is_some_and(|f| f(line)), "{}", def.id);
        }
    }

    #[test]
    fn its_own_words_about_the_license_become_a_notice_with_the_note() {
        let declined = json!({ "featuresDeclined": true, "parkedReason": "StartedUnlicensed" });
        let n = notice(&Said::Notification {
            method: LICENSING_STATE,
            params: &declined,
        });
        assert_eq!(
            n,
            Some(Some(
                "The IntelliJ server declines its features: StartedUnlicensed. Activate it in \
                 JetBrains' own flow."
                    .into()
            ))
        );
        let valid = json!({ "activeLicense": { "status": "Valid" }, "featuresDeclined": false });
        assert_eq!(
            notice(&Said::Notification {
                method: LICENSING_STATE,
                params: &valid
            }),
            Some(None)
        );
        let grace = json!({ "graceDeadline": "2026-12-01T10:00:00Z" });
        let n = notice(&Said::Notification {
            method: LICENSING_STATE,
            params: &grace,
        })
        .unwrap()
        .unwrap();
        assert!(n.contains("2026-12-01") && n.ends_with(ACTIVATE), "{n}");
        // Other notifications are not about it.
        assert_eq!(
            notice(&Said::Notification {
                method: IMPORT_STATE,
                params: &declined
            }),
            None
        );
        // Its stderr, word for word.
        let line = "The EULA has not been accepted: run the server with --eula once";
        assert_eq!(
            notice(&Said::Stderr(line)),
            Some(Some(format!("{line}. {ACTIVATE}")))
        );
        assert_eq!(
            notice(&Said::Stderr(
                "Request refused: no active JetBrains license."
            )),
            Some(Some(format!(
                "Request refused: no active JetBrains license. {ACTIVATE}"
            )))
        );
        assert_eq!(notice(&Said::Stderr("INFO indexing 3 modules")), None);
        assert_eq!(notice(&Said::Stderr("INFO license state: Valid")), None);
    }
}
