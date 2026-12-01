// SPDX-License-Identifier: Apache-2.0

//! Java: [Eclipse JDT LS](https://github.com/eclipse-jdtls/eclipse.jdt.ls)
//! (EPL-2.0, run as a separate program, never linked), issue #81, with the
//! decisions of spike S1 (ADR 0041).
//!
//! - **Command.** The user's `lsp.jdtls.command`, then `jdtls` on `PATH`,
//!   then Coqo's managed copy (#452). When the program is a JDT LS install
//!   (a folder with `plugins/org.eclipse.equinox.launcher_*.jar`, found
//!   through symlinks, as Homebrew's `jdtls` is), Coqo runs it as
//!   `java -jar` itself, so neither Python nor the launcher script is needed.
//!   Another program is run with the launcher script's own flags
//!   (`--java-executable`, `-configuration`, `-data`).
//! - **Its Java runtime** is separate from the project's JDK: JDT LS 1.63
//!   and later need Java 25 (on 21 it never answers `initialize`), older
//!   ones Java 21. Coqo uses `lsp.jdtls.java_home`, then `JAVA_HOME`, then
//!   the newest JDK installed on the machine ([`jdks`]), then `java` on
//!   `PATH`, whichever is new enough first. Without one it fails, saying so.
//! - **The project's JDKs.** Every JDK found is passed as
//!   `java.configuration.runtimes` (`JavaSE-21`, …), `JAVA_HOME`'s as the
//!   default, so a project built for Java 21 compiles against a Java 21
//!   library even though JDT LS runs on 25. `lsp.jdtls.jdks` adds JDKs
//!   kept elsewhere, preferred to the ones found.
//! - **Per-project state** (#465): each project root has its own `-data`
//!   workspace (the Maven import and the index) and a writable
//!   `-configuration` area under `<data>/lsp-cache/jdtls/<project>-<hash>/`,
//!   with the install's own configuration as the read-only shared area.
//!   They are kept when the server stops, so turning Java off and on again
//!   does not import the project again.
//! - **Other compilers' output is left alone.** Coqo always passes JDT core
//!   preferences with `cleanOutputFolder=ignore` through `java.settings.url`
//!   ([`NO_SCRUB`]): otherwise JDT LS's first full build deletes every class
//!   the Kotlin compiler wrote to `target/classes`, and the user's next
//!   incremental `mvn compile` fails (ADR 0041).
//! - **Maven and Gradle import** is on, and a changed build file updates the
//!   project configuration without asking.
//! - **Ready** once JDT LS says `language/status` `ServiceReady`: until
//!   then (the import) the instance is `Indexing`.
//! - **Navigation** into libraries and the JDK gives `jdt://` targets,
//!   fetched read-only with `java/classFileContents` (decompiled when the
//!   jar has no sources).
//! - JDT LS writes `.project`, `.classpath` and `.settings/` into each
//!   module, as Eclipse does; a project should ignore them.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::registry::{
    ArchiveAsset, ArchiveFormat, ConfigContext, Configured, DocumentFilter, InstallRecipe, Launch,
    OptionKind, RootMode, Runtime, Said, ServerDef, ServerOption,
};

/// The server's id.
pub const ID: &str = "jdtls";
/// The bolt language it serves.
pub const LANGUAGE: &str = "java";
/// Java's alternatives (ADR 0049): JDT LS, then the IntelliJ server, which
/// runs only when picked.
pub const ALTERNATIVES: &[&str] = &[ID, super::intellij::ID];

/// `lsp.jdtls.java_home`: the Java runtime JDT LS itself runs on.
pub const JAVA_HOME: &str = "java_home";
/// `lsp.jdtls.max_heap`: JDT LS's `-Xmx`.
pub const MAX_HEAP: &str = "max_heap";
/// `lsp.jdtls.jdks`: more JDK homes for projects, preferred to the ones
/// found.
pub const JDKS: &str = "jdks";

/// What marks a JVM project root (the outermost one is the root).
pub const ROOT_MARKERS: &[&str] = &[
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
];

/// The folder under Coqo's data folder with servers' per-project caches.
pub const CACHE_FOLDER: &str = "lsp-cache";

/// The JDT core preferences Coqo always passes (`java.settings.url`): never
/// delete or rewrite class files JDT LS did not write (ADR 0041).
pub const NO_SCRUB: &str = "org.eclipse.jdt.core.builder.cleanOutputFolder=ignore\n\
org.eclipse.jdt.core.builder.recreateModifiedClassFileInOutputFolder=ignore\n";

/// The preferences file's name, in [`state_folder`].
const PREFS_FILE: &str = "coqo-jdt.prefs";

/// The Java JDT LS 1.63 and later need to run.
const JAVA_FOR_163: u32 = 25;
/// The Java older JDT LS releases need.
const JAVA_BEFORE_163: u32 = 21;

/// JDT LS's definition.
pub fn server() -> ServerDef {
    ServerDef::new(
        ID,
        "Java (Eclipse JDT LS)",
        "jdtls",
        vec![DocumentFilter::new("java", &["*.java"])],
    )
    .roots(RootMode::Outermost, ROOT_MARKERS)
    .virtual_docs(&["jdt"], Some("java/classFileContents"))
    .ready_when("language/status", "/type", "ServiceReady")
    .notice(notice)
    .options(options())
    .configure(configure)
    .launch(launch)
    // ADR 0041: 1.63 or later, run on Java 25 (on 21 it never answers
    // `initialize`). Pinned in ADR 0045.
    .install(
        InstallRecipe::Archive {
            url_template: "https://download.eclipse.org/jdtls/milestones/{version}/{asset}".into(),
            version: "1.63.0".into(),
            assets: vec![ArchiveAsset::pinned(
                "any",
                "jdt-language-server-1.63.0-202610191322.tar.gz",
                ArchiveFormat::TarGz,
                "b1f2abe0b3cccb462cf64fb4a5587c7d09df60cf8be7748b152cbd89d018bdc4",
                51_143_565,
            )],
            entry: "bin/jdtls".into(),
        },
        Some(Runtime::new("java", Some(25))),
    )
}

fn options() -> Vec<ServerOption> {
    vec![
        ServerOption::new(
            JAVA_HOME,
            "Java runtime for JDT LS",
            OptionKind::String(String::new()),
            "The JDK JDT LS itself runs on (JDT LS 1.63 and later need Java 25). Empty: \
             JAVA_HOME, else the newest JDK installed. Your project still builds against \
             the JDK it asks for.",
        )
        .user_only(),
        ServerOption::new(
            JDKS,
            "JDKs",
            OptionKind::StringList,
            "More JDK folders for your projects, besides JAVA_HOME and the ones installed in \
             the usual places. A project uses the one for the Java version it builds for.",
        )
        .user_only(),
        ServerOption::new(
            MAX_HEAP,
            "Memory for JDT LS",
            OptionKind::String("2G".into()),
            "The most memory JDT LS may use, as Java's -Xmx takes it: 2G, 4G, 1500m.",
        ),
    ]
}

/// Where JDT LS keeps state for every project: `<data>/lsp-cache/jdtls`,
/// or a folder in the system's temp folder without a data folder (tools).
pub fn state_folder(data_dir: Option<&Path>) -> PathBuf {
    match data_dir {
        Some(d) => d.join(CACHE_FOLDER).join(ID),
        None => std::env::temp_dir().join("coqo-jdtls"),
    }
}

/// Project `root`'s folder in [`state_folder`]: its `workspace` (`-data`)
/// and `configuration` (`-configuration`).
pub fn project_state(data_dir: Option<&Path>, root: &Path) -> PathBuf {
    state_folder(data_dir).join(super::project_folder(root))
}

/// The preferences file passed as `java.settings.url`.
pub fn prefs_file(data_dir: Option<&Path>) -> PathBuf {
    state_folder(data_dir).join(PREFS_FILE)
}

// ---- JDKs --------------------------------------------------------------------------

/// A JDK on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jdk {
    /// Its home (with `bin/java`).
    pub home: PathBuf,
    /// Its major version.
    pub major: u32,
}

/// The major version of the JDK at `home`, from its `release` file
/// (`JAVA_VERSION="25.0.3"`, `"1.8.0_402"` is 8). Blocking.
pub fn jdk_major(home: &Path) -> Option<u32> {
    if !home.join("bin/java").is_file() {
        return None;
    }
    let release = std::fs::read_to_string(home.join("release")).ok()?;
    let line = release
        .lines()
        .find_map(|l| l.strip_prefix("JAVA_VERSION="))?;
    let v = line.trim().trim_matches('"');
    let mut parts = v.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

/// The folders JDKs are installed in, by platform and by the usual
/// managers (SDKMAN!, asdf, mise, IntelliJ's downloads, Homebrew).
fn jdk_parents(home: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = [
        "/usr/lib/jvm",
        "/usr/java",
        "/opt/java",
        "/Library/Java/JavaVirtualMachines",
        "/opt/homebrew/opt",
        "/usr/local/opt",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(h) = home {
        for rel in [
            "Library/Java/JavaVirtualMachines",
            ".sdkman/candidates/java",
            ".asdf/installs/java",
            ".local/share/mise/installs/java",
            ".jdks",
        ] {
            out.push(h.join(rel));
        }
    }
    out
}

/// The JDK homes in `parent`'s entries: `<entry>`, macOS bundles'
/// `<entry>/Contents/Home`, and Homebrew's `openjdk*` kegs.
fn homes_in(parent: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if parent.ends_with("opt") && !name.starts_with("openjdk") {
            continue;
        }
        for home in [
            p.clone(),
            p.join("Contents/Home"),
            p.join("libexec/openjdk.jdk/Contents/Home"),
        ] {
            if home.join("bin/java").is_file() {
                out.push(home);
                break;
            }
        }
    }
    out.sort();
    out
}

/// Every JDK found: `java_home` (`JAVA_HOME`) first, then the installed
/// ones, newest first; one per real folder. Blocking.
pub fn jdks(java_home: Option<&Path>, user_home: Option<&Path>) -> Vec<Jdk> {
    let mut homes: Vec<PathBuf> = java_home.map(Path::to_path_buf).into_iter().collect();
    for parent in jdk_parents(user_home) {
        homes.extend(homes_in(&parent));
    }
    let mut seen = Vec::new();
    let mut out: Vec<Jdk> = Vec::new();
    for home in homes {
        let Some(major) = jdk_major(&home) else {
            continue;
        };
        let real = std::fs::canonicalize(&home).unwrap_or_else(|_| home.clone());
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        out.push(Jdk { home, major });
    }
    // `JAVA_HOME` stays first; the rest newest first.
    let first = usize::from(java_home.is_some_and(|h| out.first().is_some_and(|j| j.home == h)));
    out[first..].sort_by(|a, b| b.major.cmp(&a.major).then(a.home.cmp(&b.home)));
    out
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The JDKs of option `lsp.jdtls.jdks` (`extra`), then the daemon's.
/// Blocking.
pub fn machine_jdks(extra: &[String]) -> Vec<Jdk> {
    let mut out: Vec<Jdk> = extra
        .iter()
        .map(|h| PathBuf::from(h.trim()))
        .filter_map(|home| {
            Some(Jdk {
                major: jdk_major(&home)?,
                home,
            })
        })
        .collect();
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    for j in jdks(
        env_path("JAVA_HOME").as_deref(),
        env_path("HOME").as_deref(),
    ) {
        if !out.iter().any(|o| real(&o.home) == real(&j.home)) {
            out.push(j);
        }
    }
    out
}

/// `JavaSE-21`, `JavaSE-1.8`: an execution environment's name.
fn execution_environment(major: u32) -> String {
    if major <= 8 {
        format!("JavaSE-1.{major}")
    } else {
        format!("JavaSE-{major}")
    }
}

/// Whether `home` is a JDK (it has `javac`), not only a runtime. A runtime
/// lacks `lib/ct.sym`, and JDT LS can't build a project on it (#537).
fn has_javac(home: &Path) -> bool {
    home.join("bin/javac").is_file()
}

/// `java.configuration.runtimes`: one per major version, `default`'s
/// version the default. A version's runtime is its first JDK in `jdks`,
/// else its first runtime without `javac` (#537).
pub fn runtimes(jdks: &[Jdk], default: Option<&Path>) -> Value {
    let default_major = default.and_then(|d| jdks.iter().find(|j| j.home == d).map(|j| j.major));
    let mut out: Vec<Value> = Vec::new();
    let mut majors = Vec::new();
    for j in jdks {
        if majors.contains(&j.major) {
            continue;
        }
        majors.push(j.major);
        let same: Vec<&Jdk> = jdks.iter().filter(|o| o.major == j.major).collect();
        let chosen = same
            .iter()
            .find(|o| default == Some(o.home.as_path()) && has_javac(&o.home))
            .or_else(|| same.iter().find(|o| has_javac(&o.home)))
            .unwrap_or(&j);
        let mut r = json!({
            "name": execution_environment(chosen.major),
            "path": chosen.home.display().to_string(),
        });
        if default_major == Some(j.major) {
            r["default"] = json!(true);
        }
        out.push(r);
    }
    Value::Array(out)
}

/// What JDT LS says keeps it from building the project (#537): the build
/// failing on a Java runtime that is not a JDK (`Failed to init ct.sym`),
/// or any "The project was not built" error.
pub fn notice(said: &Said<'_>) -> Option<Option<String>> {
    let Said::Notification { method, params } = *said else {
        return None;
    };
    let not_a_jdk = |text: &str| {
        let (_, rest) = text.split_once("Failed to init ct.sym for ")?;
        let jar = rest.split(['"', '\n', ' ']).next()?;
        let home = jar.strip_suffix("/lib/jrt-fs.jar").unwrap_or(jar);
        Some(format!(
            "JDT LS can't build the project: {home} is a Java runtime, not a JDK. Install a \
             JDK (with javac), or name one in lsp.jdtls.jdks, then restart the server."
        ))
    };
    match method {
        "window/logMessage" | "window/showMessage" => {
            let error = params.get("type").and_then(Value::as_u64) == Some(1);
            let text = params.get("message").and_then(Value::as_str)?;
            error.then(|| not_a_jdk(text)).flatten().map(Some)
        }
        "textDocument/publishDiagnostics" => {
            let diagnostics = params.get("diagnostics").and_then(Value::as_array)?;
            diagnostics.iter().find_map(|d| {
                let text = d.get("message").and_then(Value::as_str)?;
                let error = d.get("severity").and_then(Value::as_u64) == Some(1);
                (error && text.starts_with("The project was not built")).then(|| {
                    Some(
                        not_a_jdk(text)
                            .unwrap_or_else(|| format!("JDT LS can't build the project: {text}")),
                    )
                })
            })
        }
        _ => None,
    }
}

/// The Java runtime JDT LS runs on: at least `min`, from the option, then
/// `jdks` in order (`JAVA_HOME` first), then `java` on `PATH`. Blocking.
///
/// # Errors
///
/// Why none is usable, for people.
pub fn server_java(option: Option<&str>, jdks: &[Jdk], min: u32) -> Result<PathBuf, String> {
    if let Some(home) = option.map(str::trim).filter(|o| !o.is_empty()) {
        let home = Path::new(home);
        return match jdk_major(home) {
            Some(m) if m >= min => Ok(home.join("bin/java")),
            Some(m) => Err(format!(
                "JDT LS needs Java {min} or later to run, and {} (lsp.jdtls.java_home) is Java {m}",
                home.display()
            )),
            None => Err(format!(
                "lsp.jdtls.java_home is {}, which is not a JDK",
                home.display()
            )),
        };
    }
    if let Some(j) = jdks.iter().find(|j| j.major >= min) {
        return Ok(j.home.join("bin/java"));
    }
    if let Ok(java) = which::which("java")
        && let Some(home) = std::fs::canonicalize(&java)
            .ok()
            .and_then(|p| p.parent()?.parent().map(Path::to_path_buf))
        && jdk_major(&home).is_some_and(|m| m >= min)
    {
        return Ok(java);
    }
    let found = match jdks.iter().map(|j| j.major).max() {
        Some(m) => format!("the newest JDK found is Java {m}"),
        None => "no JDK was found".to_owned(),
    };
    Err(format!(
        "JDT LS needs Java {min} or later to run, and {found}. Install a JDK {min} (your \
         project keeps its own JDK), or set lsp.jdtls.java_home to one."
    ))
}

// ---- the install -------------------------------------------------------------------

/// The JDT LS install `program` belongs to: the folder above it (through
/// symlinks) with `plugins/org.eclipse.equinox.launcher_*.jar`, and that
/// jar. Blocking.
pub fn install_of(program: &Path) -> Option<(PathBuf, PathBuf)> {
    let real = std::fs::canonicalize(program).ok()?;
    real.ancestors().skip(1).take(4).find_map(|dir| {
        let plugins = dir.join("plugins");
        let mut jars: Vec<PathBuf> = std::fs::read_dir(&plugins)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.starts_with("org.eclipse.equinox.launcher_") && n.ends_with(".jar")
                })
            })
            .collect();
        jars.sort();
        Some((dir.to_path_buf(), jars.pop()?))
    })
}

/// The JDT LS version of an install, from its core plugin's file name
/// (`org.eclipse.jdt.ls.core_1.63.0.2026….jar` is (1, 63)). Blocking.
pub fn install_version(install: &Path) -> Option<(u32, u32)> {
    std::fs::read_dir(install.join("plugins"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let v = name.strip_prefix("org.eclipse.jdt.ls.core_")?;
            let mut parts = v.split('.');
            Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
        })
        .max()
}

/// The install's read-only shared configuration for this platform.
fn shared_configuration(install: &Path) -> PathBuf {
    let os = if cfg!(target_os = "macos") {
        "mac"
    } else if cfg!(target_os = "windows") {
        "win"
    } else {
        "linux"
    };
    let arm = cfg!(target_arch = "aarch64");
    let own = install.join(format!("config_{os}{}", if arm { "_arm" } else { "" }));
    if own.is_dir() {
        own
    } else {
        install.join(format!("config_{os}"))
    }
}

/// `2G`, `1500m`: a valid `-Xmx` size, else the default.
fn heap(option: Option<&str>) -> String {
    let v = option.map(str::trim).unwrap_or("");
    let ok = v.len() >= 2
        && v[..v.len() - 1].bytes().all(|b| b.is_ascii_digit())
        && matches!(v.as_bytes()[v.len() - 1], b'g' | b'G' | b'm' | b'M');
    if ok { v.to_owned() } else { "2G".to_owned() }
}

/// How one instance runs (see the module docs). Creates its state folders
/// and the preferences file. Blocking.
fn launch(_def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
    let install = install_of(program);
    let min = match install.as_ref().and_then(|(dir, _)| install_version(dir)) {
        Some(v) if v < (1, 63) => JAVA_BEFORE_163,
        _ => JAVA_FOR_163,
    };
    let java = server_java(cx.str(JAVA_HOME), &machine_jdks(&cx.strings(JDKS)), min)?;
    let state = project_state(cx.data_dir, cx.root);
    let (data, configuration) = (state.join("workspace"), state.join("configuration"));
    for d in [&data, &configuration] {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    }
    let prefs = prefs_file(cx.data_dir);
    if std::fs::read_to_string(&prefs).ok().as_deref() != Some(NO_SCRUB) {
        std::fs::write(&prefs, NO_SCRUB)
            .map_err(|e| format!("cannot write {}: {e}", prefs.display()))?;
    }
    let heap = heap(cx.str(MAX_HEAP));
    let vm: Vec<String> = [
        "-XX:+UseParallelGC",
        "-XX:GCTimeRatio=4",
        "-XX:AdaptiveSizePolicyWeight=90",
        "-Dsun.zip.disableMemoryMapping=true",
        "-Xms100m",
        "-Xlog:disable",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .chain([format!("-Xmx{heap}")])
    .collect();
    let state_args = [
        "-configuration".to_owned(),
        configuration.display().to_string(),
        "-data".to_owned(),
        data.display().to_string(),
    ];
    let Some((dir, launcher)) = install else {
        // A program that is not an install we know (a wrapper script): the
        // launcher script's own flags.
        let mut args = vec!["--java-executable".to_owned(), java.display().to_string()];
        args.extend(vm.into_iter().map(|a| format!("--jvm-arg={a}")));
        args.extend(state_args);
        return Ok(Launch {
            program: program.to_path_buf(),
            args,
            env: Vec::new(),
        });
    };
    let mut args: Vec<String> = vec![
        "-Declipse.application=org.eclipse.jdt.ls.core.id1".into(),
        "-Dosgi.bundles.defaultStartLevel=4".into(),
        "-Declipse.product=org.eclipse.jdt.ls.core.product".into(),
        "-Dosgi.checkConfiguration=true".into(),
        format!(
            "-Dosgi.sharedConfiguration.area={}",
            shared_configuration(&dir).display()
        ),
        "-Dosgi.sharedConfiguration.area.readOnly=true".into(),
        "-Dosgi.configuration.cascaded=true".into(),
        "-Djdk.xml.maxGeneralEntitySizeLimit=0".into(),
        "-Djdk.xml.totalEntitySizeLimit=0".into(),
    ];
    args.extend(vm);
    args.extend(
        [
            "--add-modules=ALL-SYSTEM",
            "--add-opens",
            "java.base/java.util=ALL-UNNAMED",
            "--add-opens",
            "java.base/java.lang=ALL-UNNAMED",
            "-jar",
        ]
        .iter()
        .map(|s| (*s).to_owned()),
    );
    args.push(launcher.display().to_string());
    args.extend(state_args);
    Ok(Launch {
        program: java,
        args,
        env: Vec::new(),
    })
}

/// JDT LS's settings for one project root: the `java` section, also sent
/// in `initializationOptions.settings` (the Maven import starts before
/// `didChangeConfiguration`).
fn java_settings(cx: &ConfigContext<'_>, jdks: &[Jdk], java_home: Option<&Path>) -> Value {
    json!({
        "settings": { "url": prefs_file(cx.data_dir).display().to_string() },
        "configuration": {
            "runtimes": runtimes(jdks, java_home),
            "updateBuildConfiguration": "automatic",
        },
        "import": {
            "maven": { "enabled": true },
            "gradle": { "enabled": true },
        },
        "autobuild": { "enabled": true },
        "format": { "enabled": true },
        "signatureHelp": { "enabled": true },
        "references": { "includeDecompiledSources": true },
    })
}

fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let java_home = env_path("JAVA_HOME");
    let jdks = machine_jdks(&cx.strings(JDKS));
    let default = java_home.or_else(|| jdks.first().map(|j| j.home.clone()));
    configured(cx, &jdks, default.as_deref())
}

/// [`configure`] with the JDKs given, for tests.
pub fn configured(cx: &ConfigContext<'_>, jdks: &[Jdk], java_home: Option<&Path>) -> Configured {
    let java = java_settings(cx, jdks, java_home);
    Configured {
        init_options: Some(json!({
            "settings": { "java": java },
            "extendedClientCapabilities": {
                // `jdt://` class files and decompiled sources.
                "classFileContentsSupport": true,
                "progressReportProvider": false,
            },
        })),
        settings: json!({ "java": java }),
    }
}

#[cfg(test)]
mod jdk_tests {
    use serde_json::json;

    use super::*;

    fn home(dir: &Path, javac: bool) -> Jdk {
        use std::os::unix::fs::PermissionsExt;
        let bins: &[&str] = if javac { &["java", "javac"] } else { &["java"] };
        for b in bins {
            let p = dir.join("bin").join(b);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Jdk {
            home: dir.to_owned(),
            major: 25,
        }
    }

    /// A version's runtime is a JDK when there is one (#537).
    #[test]
    fn a_jdk_is_the_runtime_over_a_plain_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let jre = home(&tmp.path().join("jre-25"), false);
        let jdk = home(&tmp.path().join("jdk-25"), true);
        let r = runtimes(&[jre.clone(), jdk.clone()], Some(&jre.home));
        assert_eq!(r.as_array().unwrap().len(), 1);
        assert_eq!(r[0]["path"], jdk.home.display().to_string());
        assert_eq!(r[0]["default"], true, "the default's version");
        // Only a runtime: it is used, as before.
        let r = runtimes(std::slice::from_ref(&jre), None);
        assert_eq!(r[0]["path"], jre.home.display().to_string());
    }

    /// A build that fails on a runtime that is not a JDK is a notice that
    /// says what to install (#537).
    #[test]
    fn a_project_it_cannot_build_is_a_notice() {
        let said = |method: &str, params: Value| {
            notice(&Said::Notification {
                method,
                params: &params,
            })
            .flatten()
        };
        let log = said(
            "window/logMessage",
            json!({"type": 1, "message": "JavaBuilder handling CoreException while building: app\norg.eclipse.core.runtime.CoreException: Failed to init ct.sym for /usr/lib/jvm/java-25-openjdk/lib/jrt-fs.jar\n\tat ..."}),
        )
        .unwrap();
        assert!(
            log.starts_with(
                "JDT LS can't build the project: /usr/lib/jvm/java-25-openjdk is a Java runtime, not a JDK."
            ),
            "{log}"
        );
        let diag = |message: &str, severity: u64| {
            json!({"uri": "file:///w/app", "diagnostics": [{"severity": severity, "message": message,
                   "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}}]})
        };
        let ct = "The project was not built due to \"Failed to init ct.sym for /usr/lib/jvm/java-25-openjdk/lib/jrt-fs.jar\". Fix the problem, then try rebuilding the project.";
        assert_eq!(
            said("textDocument/publishDiagnostics", diag(ct, 1)),
            Some(log)
        );
        assert_eq!(
            said(
                "textDocument/publishDiagnostics",
                diag(
                    "The project was not built since its build path is incomplete.",
                    1
                )
            )
            .as_deref(),
            Some(
                "JDT LS can't build the project: The project was not built since its build path is incomplete."
            )
        );
        assert_eq!(
            said("textDocument/publishDiagnostics", diag("unused import", 1)),
            None
        );
        assert_eq!(
            said(
                "window/logMessage",
                json!({"type": 3, "message": "Failed to init ct.sym for /x/lib/jrt-fs.jar"})
            ),
            None
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn jdk(dir: &Path, version: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let java = dir.join("bin/java");
        std::fs::write(&java, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            dir.join("release"),
            format!("IMPLEMENTOR=\"x\"\nJAVA_VERSION=\"{version}\"\n"),
        )
        .unwrap();
        dir.to_path_buf()
    }

    #[test]
    fn jdks_are_found_and_ranked() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let j21 = jdk(&home.join(".sdkman/candidates/java/21.0.5-tem"), "21.0.5");
        let j25 = jdk(&home.join(".jdks/openjdk-25"), "25.0.1");
        let j8 = jdk(&home.join(".jdks/corretto-1.8"), "1.8.0_402");
        // A macOS bundle.
        let mac = jdk(
            &home.join("Library/Java/JavaVirtualMachines/temurin-17.jdk/Contents/Home"),
            "17.0.9",
        );
        std::fs::create_dir_all(home.join(".jdks/not-a-jdk")).unwrap();

        let found = jdks(Some(&j21), Some(&home));
        let found: Vec<(u32, &Path)> = found
            .iter()
            .filter(|j| j.home.starts_with(&home))
            .map(|j| (j.major, j.home.as_path()))
            .collect();
        assert_eq!(
            found,
            [
                (21, j21.as_path()),
                (25, j25.as_path()),
                (17, mac.as_path()),
                (8, j8.as_path())
            ],
            "JAVA_HOME first, then newest first"
        );

        let all = jdks(Some(&j21), Some(&home));
        let mine: Vec<Jdk> = all
            .into_iter()
            .filter(|j| j.home.starts_with(&home))
            .collect();
        let r = runtimes(&mine, Some(&j21));
        assert_eq!(r[0]["name"], "JavaSE-21");
        assert_eq!(r[0]["default"], true);
        assert_eq!(r[1]["name"], "JavaSE-25");
        assert!(r[1].get("default").is_none());
        assert_eq!(r[3]["name"], "JavaSE-1.8");

        // JDT LS 1.63 runs on 25: JAVA_HOME (21) is passed over.
        assert_eq!(server_java(None, &mine, 25).unwrap(), j25.join("bin/java"));
        assert_eq!(server_java(None, &mine, 21).unwrap(), j21.join("bin/java"));
        let j17 = mac.display().to_string();
        let e = server_java(Some(&j17), &mine, 25).unwrap_err();
        assert!(e.contains("is Java 17"), "{e}");
        let old: Vec<Jdk> = mine.iter().filter(|j| j.major < 25).cloned().collect();
        if which::which("java").is_err() {
            let e = server_java(None, &old, 25).unwrap_err();
            assert!(
                e.contains("Java 25 or later") && e.contains("Java 21"),
                "{e}"
            );
        }
    }

    #[test]
    fn an_install_runs_as_java_with_per_project_state() {
        let d = tempfile::tempdir().unwrap();
        let install = d.path().join("jdtls");
        std::fs::create_dir_all(install.join("bin")).unwrap();
        std::fs::create_dir_all(install.join("config_linux")).unwrap();
        std::fs::create_dir_all(install.join("config_mac")).unwrap();
        std::fs::create_dir_all(install.join("plugins")).unwrap();
        for jar in [
            "org.eclipse.equinox.launcher_1.7.0.v2025.jar",
            "org.eclipse.jdt.ls.core_1.63.0.202610191322.jar",
        ] {
            std::fs::write(install.join("plugins").join(jar), "").unwrap();
        }
        std::fs::write(install.join("bin/jdtls"), "#!/usr/bin/env python3\n").unwrap();
        // Through a symlink, as Homebrew's bin/jdtls is.
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(install.join("bin/jdtls"), bin.join("jdtls")).unwrap();
        let (dir, launcher) = install_of(&bin.join("jdtls")).unwrap();
        assert_eq!(dir, std::fs::canonicalize(&install).unwrap());
        assert!(launcher.ends_with("org.eclipse.equinox.launcher_1.7.0.v2025.jar"));
        assert_eq!(install_version(&dir), Some((1, 63)));
        assert!(install_of(&d.path().join("nope")).is_none());

        let j25 = jdk(&d.path().join("jdk25"), "25.0.3");
        let data = d.path().join("data");
        let options: BTreeMap<String, Value> = [
            (JAVA_HOME.to_owned(), json!(j25.display().to_string())),
            (MAX_HEAP.to_owned(), json!("4G")),
        ]
        .into();
        let root = Path::new("/w/checkout-service");
        let cx = ConfigContext {
            root,
            data_dir: Some(&data),
            options: &options,
        };
        let def = server();
        let l = def.launched(&bin.join("jdtls"), &cx).unwrap();
        assert_eq!(l.program, j25.join("bin/java"));
        let arg = |flag: &str| {
            let i = l.args.iter().position(|a| a == flag).unwrap();
            PathBuf::from(&l.args[i + 1])
        };
        let state = data.join("lsp-cache/jdtls");
        let data_arg = arg("-data").display().to_string();
        assert!(
            data_arg.starts_with(&state.join("checkout-service-").display().to_string()),
            "{data_arg}"
        );
        assert!(arg("-data").ends_with("workspace") && arg("-data").is_dir());
        assert!(arg("-configuration").ends_with("configuration"));
        assert_eq!(arg("-jar"), launcher);
        assert!(l.args.contains(&"-Xmx4G".to_owned()));
        assert!(
            l.args
                .iter()
                .any(|a| a.starts_with("-Dosgi.sharedConfiguration.area=")
                    && a.ends_with(if cfg!(target_os = "macos") {
                        "config_mac"
                    } else {
                        "config_linux"
                    }))
        );
        assert_eq!(
            std::fs::read_to_string(prefs_file(Some(&data))).unwrap(),
            NO_SCRUB
        );

        // The same root gets the same folders again (#465: turning Java off
        // and on reuses the import); another root its own.
        let again = def.launched(&bin.join("jdtls"), &cx).unwrap();
        assert_eq!(again.args, l.args);
        let other = def
            .launched(
                &bin.join("jdtls"),
                &ConfigContext {
                    root: Path::new("/w/other/checkout-service"),
                    ..cx
                },
            )
            .unwrap();
        let i = other.args.iter().position(|a| a == "-data").unwrap();
        assert_ne!(other.args[i + 1], arg("-data").display().to_string());

        // Not an install: the launcher script's flags.
        let script = d.path().join("wrapper/jdtls");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        let l = def.launched(&script, &cx).unwrap();
        assert_eq!(l.program, script);
        assert_eq!(
            l.args[..2],
            [
                "--java-executable".to_owned(),
                j25.join("bin/java").display().to_string()
            ]
        );
        assert!(l.args.contains(&"--jvm-arg=-Xmx4G".to_owned()));
        assert!(l.args.contains(&"-data".to_owned()));

        // An older JDT LS runs on 21.
        std::fs::remove_file(
            install.join("plugins/org.eclipse.jdt.ls.core_1.63.0.202610191322.jar"),
        )
        .unwrap();
        std::fs::write(
            install.join("plugins/org.eclipse.jdt.ls.core_1.50.0.2025.jar"),
            "",
        )
        .unwrap();
        let j21 = jdk(&d.path().join("jdk21"), "21.0.5");
        let options: BTreeMap<String, Value> =
            [(JAVA_HOME.to_owned(), json!(j21.display().to_string()))].into();
        let l = def
            .launched(
                &bin.join("jdtls"),
                &ConfigContext {
                    options: &options,
                    ..cx
                },
            )
            .unwrap();
        assert_eq!(l.program, j21.join("bin/java"));
    }

    #[test]
    fn heap_sizes_are_checked() {
        assert_eq!(heap(Some("4G")), "4G");
        assert_eq!(heap(Some("1500m")), "1500m");
        assert_eq!(heap(Some("lots")), "2G");
        assert_eq!(heap(Some("4G -Dx=y")), "2G");
        assert_eq!(heap(None), "2G");
    }

    #[test]
    fn settings_never_scrub_and_name_the_runtimes() {
        let options = BTreeMap::new();
        let data = Path::new("/data");
        let cx = ConfigContext {
            root: Path::new("/w/svc"),
            data_dir: Some(data),
            options: &options,
        };
        let jdks = [Jdk {
            home: "/jdk21".into(),
            major: 21,
        }];
        let c = configured(&cx, &jdks, Some(Path::new("/jdk21")));
        let init = c.init_options.clone().unwrap();
        assert_eq!(
            init["settings"]["java"]["settings"]["url"],
            "/data/lsp-cache/jdtls/coqo-jdt.prefs"
        );
        assert_eq!(
            init["extendedClientCapabilities"]["classFileContentsSupport"],
            true
        );
        assert_eq!(c.section(Some("java")), init["settings"]["java"]);
        assert_eq!(
            c.section(Some("java.configuration.runtimes")),
            json!([{"name": "JavaSE-21", "path": "/jdk21", "default": true}])
        );
        assert_eq!(c.section(Some("java.import.maven.enabled")), true);
    }

    #[test]
    fn the_server_is_ready_on_service_ready() {
        let r = server().ready.unwrap();
        assert!(r.matches(
            "language/status",
            &json!({"type": "ServiceReady", "message": "ServiceReady"})
        ));
        assert!(!r.matches("language/status", &json!({"type": "Started"})));
        assert!(!r.matches("$/progress", &json!({"type": "ServiceReady"})));
    }

    #[test]
    fn roots_are_the_outermost_build() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path();
        std::fs::create_dir_all(top.join("svc/app/src/main/java")).unwrap();
        std::fs::write(top.join("svc/pom.xml"), "").unwrap();
        std::fs::write(top.join("svc/app/pom.xml"), "").unwrap();
        let file = top.join("svc/app/src/main/java/A.java");
        assert_eq!(server().project_root(&file, top), top.join("svc"));
    }
}
