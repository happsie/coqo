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
//!   ones Java 21. Coqo uses `lsp.jdtls.java_home`, then the first full JDK
//!   new enough of `JAVA_HOME` and the JDKs installed on the machine
//!   ([`jdks`]), then Coqo's own. **When the user has no full JDK that new,
//!   Coqo installs one** (a pinned Temurin JDK 25, [`super::jdk`], #687)
//!   before JDT LS starts, and the row says so. A Java runtime without
//!   `javac` doesn't count: JDT LS runs on it but can't build (#659).
//! - **The project's JDKs.** Every JDK found is passed as
//!   `java.configuration.runtimes` (`JavaSE-21`, …), `JAVA_HOME`'s as the
//!   default, so a project built for Java 21 compiles against a Java 21
//!   library even though JDT LS runs on 25. `lsp.jdtls.jdks` adds JDKs
//!   kept elsewhere, preferred to the ones found; Coqo's own come last. A
//!   full JDK 25 compiles a Java 8, 11, 17 or 21 project at its level from
//!   its `ct.sym`, so one is enough.
//! - **Gradle toolchains** a build pins (`jvmToolchain(17)`) that no JDK
//!   found has are installed the same way, and every JDK Coqo installed
//!   reaches Gradle as `org.gradle.java.installations.paths`.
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
//!   project configuration without asking. JDT LS imports a Gradle build
//!   only when it knows its wrapper's checksum, and it knows only the
//!   Gradle releases before its own; so Coqo checks the wrapper against
//!   the checksum gradle.org publishes for the version it names, and an
//!   official one is trusted with no prompt. Another stops the import, and
//!   the row asks once, with one click, whether to trust it
//!   ([`untrusted_wrapper`], [`ask`]); the answer is kept in
//!   `lsp.jdtls.gradle_wrappers`.
//! - **Fast defaults** for large projects: no code lenses (Coqo shows none),
//!   no sources jar downloads during the import.
//! - **What stops it is a notice on the bolt's row** (#537, #621), never a
//!   module that quietly doesn't work: a runtime without `javac` (naming the
//!   package that adds it), an error on a build file or a project, a Maven
//!   module JDT LS skipped, an unknown Gradle wrapper.
//! - **Ready** once JDT LS says `language/status` `ServiceReady`: until
//!   then (the import) the instance is `Indexing`.
//! - **Navigation** into libraries and the JDK gives `jdt://` targets,
//!   fetched read-only with `java/classFileContents` (decompiled when the
//!   jar has no sources).
//! - JDT LS writes `.project`, `.classpath` and `.settings/` into each
//!   module, as Eclipse does; a project should ignore them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use coqo_protocol::methods::lsp::Ask;
use serde_json::{Value, json};

use super::jdk;
use crate::registry::{
    ArchiveAsset, ArchiveFormat, ConfigContext, Configured, DocumentFilter, InstallRecipe, Launch,
    OptionKind, RootMode, Runtime, Said, ServerDef, ServerOption,
};
use crate::runtimes::Requirement;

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
/// `lsp.jdtls.gradle_wrappers`: the SHA-256 checksums of Gradle wrappers
/// the user trusts (`java.imports.gradle.wrapper.checksums`, #621).
pub const GRADLE_WRAPPERS: &str = "gradle_wrappers";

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
/// How long after the last `didOpen` or `didChange` JDT LS is sent
/// `java/validateDocument` (#1043): past its own debounce of the document's
/// validation, which is at most 400 ms (`DOCUMENT_LIFECYCLE_MAX_DEBOUNCE`).
///
/// It works around a lost wake-up in Eclipse's job pool
/// (`org.eclipse.core.jobs`, `WorkerPool.startJob`), which JDT LS runs on:
///
/// - `didOpen` and `didChange` schedule the "Validate documents" job with a
///   delay, and `jobQueued()` wakes one sleeping worker for it.
/// - A worker that has been idle for more than `BEST_BEFORE` (60 s) finds
///   the job not due yet and expires, instead of sleeping until it is.
/// - No other worker was woken, so the job starts only when one's own 60 s
///   sleep ends. Until then every request waits for it
///   (`waitForLifecycleJobs`): JDT LS answers nothing for up to a minute.
///
/// `java/validateDocument` (what VS Code sends when an editor gets the
/// focus) schedules the diagnostics job, which wakes another worker: it
/// finds the validation due and runs it. It publishes the document's
/// diagnostics again, and nothing else.
///
/// Its handler needs a thread of the JVM's common pool
/// ([`COMMON_POOL_THREADS`]).
pub const VALIDATE_AFTER: Duration = Duration::from_millis(500);

/// The least threads JDT LS's common pool (`ForkJoinPool.commonPool()`)
/// gets (#1043). JDT LS runs every request and `java/validateDocument` on
/// it, and a request waiting for the "Validate documents" job keeps its
/// thread until the job has run, cancelled or not. The pool's default is
/// one thread fewer than the machine has cores: on two cores the first
/// request after a `didOpen` held the only one, and `java/validateDocument`
/// ([`VALIDATE_AFTER`]) never ran.
pub const COMMON_POOL_THREADS: usize = 16;

/// The JVM argument that sizes JDT LS's common pool on a machine with
/// `cores` cores: [`COMMON_POOL_THREADS`], or the default where that is
/// more.
pub fn common_pool_arg(cores: usize) -> String {
    let threads = COMMON_POOL_THREADS.max(cores.saturating_sub(1));
    format!("-Djava.util.concurrent.ForkJoinPool.common.parallelism={threads}")
}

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
    .after_sync("java/validateDocument", VALIDATE_AFTER)
    .notice(notice)
    .ask(ask)
    .prepare(prepare)
    .remedy(remedy)
    .options(options())
    .configure(configure)
    .launch(launch)
    // ADR 0041: 1.63 or later, run on Java 25 (on 21 it never answers
    // `initialize`). Pinned in ADR 0045; Coqo installs the JDK when the
    // user has none (#687).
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
        Some(Runtime::new("java", Some(JAVA_FOR_163)).provided_by(jdk::JDK, "25")),
    )
}

fn options() -> Vec<ServerOption> {
    vec![
        ServerOption::new(
            JAVA_HOME,
            "Java runtime for JDT LS",
            OptionKind::String(String::new()),
            "The JDK JDT LS itself runs on (JDT LS 1.63 and later need Java 25). Empty: \
             JAVA_HOME, else the newest JDK installed, else one Coqo installs. Your project \
             still builds against the JDK it asks for.",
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
            GRADLE_WRAPPERS,
            "Trusted Gradle wrappers",
            OptionKind::StringList,
            "SHA-256 checksums of Gradle wrappers (gradle/wrapper/gradle-wrapper.jar) you \
             trust that are not an official Gradle release's (official ones are trusted \
             without asking). Trust on the bolt's Java row adds one here.",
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

/// The file in a project's [`project_state`] naming the
/// [`super::jvm::GRADLE_INIT_SCRIPT`] (its SHA-256) that JDT LS's workspace
/// there was imported with.
const GRADLE_IMPORT_MARK: &str = "gradle-init-script.sha256";

/// Before JDT LS starts on Gradle project `root` (#1003): when its
/// workspace in `state` was imported with another init script than this
/// Coqo's (an older Coqo had none) and the project has Kotlin, the
/// workspace goes, so JDT LS imports the project again, as the first time.
/// JDT LS syncs a Gradle project it knows only when a build file changes,
/// so it would never see the Kotlin classes. Whether it went. Blocking.
pub fn fresh_gradle_import(state: &Path, root: &Path) -> bool {
    use sha2::{Digest, Sha256};
    let gradle = [
        "settings.gradle.kts",
        "settings.gradle",
        "build.gradle.kts",
        "build.gradle",
    ]
    .iter()
    .any(|f| root.join(f).is_file());
    if !gradle {
        return false;
    }
    let mark = state.join(GRADLE_IMPORT_MARK);
    let want = format!(
        "{:x}",
        Sha256::digest(super::jvm::GRADLE_INIT_SCRIPT.as_bytes())
    );
    if std::fs::read_to_string(&mark).ok().as_deref() == Some(want.as_str()) {
        return false;
    }
    let workspace = state.join("workspace");
    let wiped = workspace.is_dir()
        && !super::jvm::gradle_kotlin_modules(root).is_empty()
        && std::fs::remove_dir_all(&workspace).is_ok();
    if std::fs::create_dir_all(state).is_ok() {
        let _ = std::fs::write(&mark, want);
    }
    wiped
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

/// The JDKs of option `lsp.jdtls.jdks` (`extra`), then the daemon's, then
/// the ones Coqo installed under `data_dir` (#687): the user's always
/// first. Blocking.
pub fn machine_jdks(extra: &[String], data_dir: Option<&Path>) -> Vec<Jdk> {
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
    out.extend(jdk::managed_jdks(data_dir));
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
/// version the default. A version's runtime is its first JDK in `jdks`
/// (#537). A runtime without `javac` is listed only when there is no JDK
/// at all: JDT LS can't build on one (#659), and a full JDK of a newer
/// version compiles for the older one from its `ct.sym`.
pub fn runtimes(jdks: &[Jdk], default: Option<&Path>) -> Value {
    let any_jdk = jdks.iter().any(|j| has_javac(&j.home));
    let usable: Vec<&Jdk> = jdks
        .iter()
        .filter(|j| !any_jdk || has_javac(&j.home))
        .collect();
    let default_major = default.and_then(|d| jdks.iter().find(|j| j.home == d).map(|j| j.major));
    // A runtime as the default stands for its version's JDK, else the
    // newest JDK.
    let default_major = match (default_major, default) {
        (Some(m), _) if usable.iter().any(|j| j.major == m) => Some(m),
        (_, Some(_)) if any_jdk => usable.iter().map(|j| j.major).max(),
        _ => None,
    };
    let mut out: Vec<Value> = Vec::new();
    let mut majors = Vec::new();
    for j in usable {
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

/// The family of system a JDK is installed on, for [`jdk_install_hint`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    /// macOS, with Homebrew.
    Mac,
    /// Fedora, RHEL and their kin (`dnf`).
    Fedora,
    /// Debian, Ubuntu and their kin (`apt`).
    Debian,
    /// Arch and its kin (`pacman`).
    Arch,
    /// openSUSE and SUSE (`zypper`).
    Suse,
    /// Anything else.
    Other,
}

impl System {
    /// This machine's (on Linux, from `/etc/os-release`). Blocking.
    pub fn this() -> Self {
        if cfg!(target_os = "macos") {
            return Self::Mac;
        }
        std::fs::read_to_string("/etc/os-release")
            .map(|t| Self::from_os_release(&t))
            .unwrap_or(Self::Other)
    }

    /// The family `/etc/os-release` names, by its `ID` and `ID_LIKE`
    /// (Nobara is `ID_LIKE="rhel centos fedora"`).
    pub fn from_os_release(text: &str) -> Self {
        let ids: Vec<String> = text
            .lines()
            .filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE=")))
            .flat_map(|v| {
                v.trim()
                    .trim_matches('"')
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        let has = |names: &[&str]| ids.iter().any(|i| names.contains(&i.as_str()));
        if has(&["fedora", "rhel", "centos"]) {
            Self::Fedora
        } else if has(&["debian", "ubuntu"]) {
            Self::Debian
        } else if has(&["arch"]) {
            Self::Arch
        } else if has(&["suse", "opensuse"]) {
            Self::Suse
        } else {
            Self::Other
        }
    }
}

/// Exactly what to install for a JDK `major` on `system`: its package and
/// the command, or where to download one. Coqo never installs it (no sudo,
/// ADR 0045); the user runs it.
pub fn jdk_install_hint(major: u32, system: System) -> String {
    match system {
        System::Mac => format!("brew install openjdk@{major}"),
        System::Fedora => format!("sudo dnf install java-{major}-openjdk-devel"),
        System::Debian => format!("sudo apt install openjdk-{major}-jdk"),
        System::Arch => format!("sudo pacman -S jdk{major}-openjdk"),
        System::Suse => format!("sudo zypper install java-{major}-openjdk-devel"),
        System::Other => format!("a JDK {major} from https://adoptium.net"),
    }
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
        Some(not_a_jdk_message(
            home,
            jdk_major(Path::new(home)),
            System::this(),
        ))
    };
    match method {
        "window/logMessage" | "window/showMessage" => {
            let error = params.get("type").and_then(Value::as_u64) == Some(1);
            let text = params.get("message").and_then(Value::as_str)?;
            error
                .then(|| not_a_jdk(text).or_else(|| untrusted_wrapper(text)))
                .flatten()
                .map(Some)
        }
        "textDocument/publishDiagnostics" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            let diagnostics = params.get("diagnostics").and_then(Value::as_array)?;
            let errors = || {
                diagnostics.iter().filter_map(|d| {
                    let error = d.get("severity").and_then(Value::as_u64) == Some(1);
                    error.then(|| d.get("message").and_then(Value::as_str))?
                })
            };
            // A Kotlin class folder of Coqo's glue missing (#819): the glue
            // makes it again and says itself what it can't do, so neither
            // it nor the "cannot be built" that follows is a notice.
            if errors().any(|t| {
                t.contains("missing required library") && t.contains(super::jvm::FOLDER_PREFIX)
            }) {
                return None;
            }
            if let Some(text) = errors().find(|t| t.starts_with("The project was not built")) {
                return Some(Some(not_a_jdk(text).unwrap_or_else(|| {
                    format!("JDT LS can't build the project: {text}")
                })));
            }
            // An error on a build file, or on a project itself (its folder):
            // no editor shows it, and the module is not imported, or only in
            // part (#621).
            let text = errors().next()?;
            build_problem(uri, text).map(Some)
        }
        // `ProjectsImported`: the projects JDT LS imported. A module the
        // build names that is not among them was skipped without a word (a
        // `pom.xml` that is not XML, #621).
        "language/eventNotification"
            if params.get("eventType").and_then(Value::as_u64) == Some(PROJECTS_IMPORTED) =>
        {
            let imported: Vec<PathBuf> = params
                .get("data")
                .and_then(Value::as_array)?
                .iter()
                .filter_map(|u| file_path(u.as_str()?))
                .collect();
            let missing = skipped_modules(&imported);
            (!missing.is_empty()).then(|| {
                Some(format!(
                    "JDT LS did not import {}: check {}, then turn Java off and on.",
                    missing.join(", "),
                    missing
                        .iter()
                        .map(|m| format!("{m}/pom.xml"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })
        }
        _ => None,
    }
}

/// JDT LS's `language/eventNotification` type for "projects imported".
const PROJECTS_IMPORTED: u64 = 200;

/// The path of a `file:` URI (`file:///w/a/` and JDT LS's `file:/w/a/`),
/// without a trailing slash.
fn file_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file://")
        .or_else(|| uri.strip_prefix("file:"))?;
    let decoded = percent_decode(rest);
    let trimmed = decoded.trim_end_matches('/');
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

/// `%20` and the like, decoded.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(b) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The notice for an error JDT LS put on `uri` when it is a build file
/// (`checkout-app/pom.xml`) or a project's folder, not a source file.
fn build_problem(uri: &str, text: &str) -> Option<String> {
    let path = file_path(uri)?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let is_build_file =
        name == "pom.xml" || name.ends_with(".gradle") || name.ends_with(".gradle.kts");
    // A folder (a project): JDT LS names files with their extension.
    let is_folder = !Path::new(&name).extension().is_some_and(|e| {
        matches!(
            e.to_str(),
            Some("java" | "class" | "xml" | "properties" | "kt" | "kts" | "gradle" | "jar")
        )
    });
    if !is_build_file && !is_folder {
        return None;
    }
    let shown = if is_build_file {
        let module = path
            .parent()
            .and_then(Path::file_name)
            .map(|m| format!("{}/", m.to_string_lossy()))
            .unwrap_or_default();
        format!("{module}{name}")
    } else {
        name
    };
    if let Some(hint) = gradle_jdk_problem(text, System::this()) {
        return Some(format!("JDT LS can't import {shown}: {hint}"));
    }
    Some(if is_build_file {
        format!("JDT LS can't import {shown}: {}", text.trim())
    } else {
        format!(
            "JDT LS can't fully import {shown}: {}. Check its build file, then turn Java off and on.",
            text.trim().trim_end_matches('.')
        )
    })
}

/// What a failed Gradle import lacks that Coqo installs (#687), in
/// Gradle's words on a build file: the JDK its toolchain asks for (a
/// version the build files don't name plainly), or a JDK of the major of
/// a Java runtime Gradle picked. Then the server restarts.
pub fn remedy(said: &Said<'_>) -> Option<Requirement> {
    let Said::Notification {
        method: "textDocument/publishDiagnostics",
        params,
    } = *said
    else {
        return None;
    };
    let diagnostics = params.get("diagnostics")?.as_array()?;
    diagnostics
        .iter()
        .filter_map(|d| d.get("message")?.as_str())
        .find_map(|text| {
            let major = super::kotlin::missing_toolchain(text)
                .and_then(|v| v.parse().ok())
                .or_else(|| {
                    let (_, rest) = text.split_once("Toolchain installation '")?;
                    let (home, rest) = rest.split_once('\'')?;
                    rest.contains("JAVA_COMPILER")
                        .then(|| jdk_major(Path::new(home)))
                        .flatten()
                })?;
            jdk::jdk_requirement(major, "for this Gradle build")
        })
}

/// What to install when a Gradle import failed for want of a JDK (#621),
/// from Gradle's own words: a toolchain that is a runtime ("Toolchain
/// installation '<home>' does not provide the required capabilities:
/// [JAVA_COMPILER]"), or no Java of the version the build asks for
/// ("Cannot find a Java installation on your machine … matching:
/// {languageVersion=17, …}").
pub fn gradle_jdk_problem(text: &str, system: System) -> Option<String> {
    if let Some((_, rest)) = text.split_once("Toolchain installation '")
        && let Some((home, rest)) = rest.split_once('\'')
        && rest.contains("JAVA_COMPILER")
    {
        let install = match jdk_major(Path::new(home)) {
            Some(m) => format!("install its JDK ({})", jdk_install_hint(m, system)),
            None => "install a JDK (with javac)".to_owned(),
        };
        return Some(format!(
            "Gradle needs a JDK, and {home} is a Java runtime: {install}, then turn Java off and on."
        ));
    }
    if text.contains("Cannot find a Java installation") {
        let major: Option<u32> = text.split_once("languageVersion=").and_then(|(_, rest)| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        });
        return Some(match major {
            Some(m) => format!(
                "the Gradle build asks for a JDK {m}, and there is none: install one ({}), \
                 then turn Java off and on.",
                jdk_install_hint(m, system)
            ),
            None => "the Gradle build asks for a JDK that isn't installed: install it, then \
                     turn Java off and on."
                .to_owned(),
        });
    }
    None
}

/// The `<module>`s a `pom.xml` names, outside comments.
pub fn pom_modules(pom: &str) -> Vec<String> {
    let mut text = String::with_capacity(pom.len());
    let mut rest = pom;
    while let Some(i) = rest.find("<!--") {
        text.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map_or("", |j| &rest[i + j + 3..]);
    }
    text.push_str(rest);
    let mut out = Vec::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find("<module>") {
        rest = &rest[i + "<module>".len()..];
        let Some(j) = rest.find("</module>") else {
            break;
        };
        let m = rest[..j].trim();
        if !m.is_empty() {
            out.push(m.to_owned());
        }
        rest = &rest[j..];
    }
    out
}

/// The Maven modules that the `pom.xml` of an imported project names, that
/// JDT LS did not import, relative to the outermost imported project.
/// Blocking.
pub fn skipped_modules(imported: &[PathBuf]) -> Vec<String> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let have: Vec<PathBuf> = imported.iter().map(|p| real(p)).collect();
    let Some(top) = have.iter().min_by_key(|p| p.components().count()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for project in &have {
        let Ok(pom) = std::fs::read_to_string(project.join("pom.xml")) else {
            continue;
        };
        for m in pom_modules(&pom) {
            let dir = real(&project.join(&m));
            if dir.join("pom.xml").is_file() && !have.contains(&dir) {
                let shown = dir
                    .strip_prefix(top)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| dir.display().to_string());
                if !out.contains(&shown) {
                    out.push(shown);
                }
            }
        }
    }
    out.sort();
    out
}

/// The notice for JDT LS's refusal of a Gradle wrapper it doesn't know
/// (#621): "Security Warning! The gradle wrapper '<jar>' could be
/// malicious. If you trust it, please add `{"sha256": "<sum>", …}` to the
/// `java.imports.gradle.wrapper.checksums` preference." JDT LS then doesn't
/// import the Gradle build, so nothing in it works. JDT LS knows the wrappers
/// of the Gradle releases before its own, so a project on a newer Gradle
/// hits this with a genuine wrapper. The notice says how to trust it in
/// Coqo's words ([`GRADLE_WRAPPERS`]).
pub fn untrusted_wrapper(text: &str) -> Option<String> {
    let (jar, sum) = refused_wrapper(text)?;
    Some(format!(
        "JDT LS did not import the Gradle build: its Gradle wrapper, {jar}, is not an official \
         Gradle release's (SHA-256 {sum}), and the wrapper runs code on this machine. Trust it \
         only if you know where it comes from."
    ))
}

/// The jar and the SHA-256 of a wrapper JDT LS refused, from its
/// "Security Warning!".
fn refused_wrapper(text: &str) -> Option<(&str, &str)> {
    let (_, rest) = text.split_once("The gradle wrapper '")?;
    let (jar, rest) = rest.split_once('\'')?;
    let (_, rest) = rest.split_once("\"sha256\": \"")?;
    let (sum, _) = rest.split_once('"')?;
    crate::runtimes::is_sha256(sum).then_some((jar, sum))
}

/// The row's one-click question when JDT LS refused a Gradle wrapper
/// (#687): trust it, which adds its SHA-256 to [`GRADLE_WRAPPERS`] and
/// restarts JDT LS. Only a wrapper Coqo could not match with an official
/// Gradle release's checksum gets here: official ones are passed to JDT LS
/// as trusted before it starts.
pub fn ask(said: &Said<'_>) -> Option<Option<Ask>> {
    let Said::Notification { method, params } = *said else {
        return None;
    };
    if !matches!(method, "window/showMessage" | "window/logMessage") {
        return None;
    }
    let text = params.get("message").and_then(Value::as_str)?;
    let (_, sum) = refused_wrapper(text)?;
    Some(Some(Ask {
        text: untrusted_wrapper(text)?,
        label: "Trust this Gradle wrapper".to_owned(),
        option: GRADLE_WRAPPERS.to_owned(),
        value: sum.to_ascii_lowercase(),
    }))
}

/// `java.imports.gradle.wrapper.checksums`: the well-formed SHA-256 sums
/// of [`GRADLE_WRAPPERS`] and the official ones Coqo checked, allowed.
fn trusted_wrappers(sums: &[String], official: &[String]) -> Value {
    let mut out: Vec<String> = Vec::new();
    for s in sums.iter().chain(official) {
        let s = s.trim().to_ascii_lowercase();
        if crate::runtimes::is_sha256(&s) && !out.contains(&s) {
            out.push(s);
        }
    }
    Value::Array(
        out.into_iter()
            .map(|s| json!({ "sha256": s, "allowed": true }))
            .collect(),
    )
}

/// The notice for a Java runtime at `home` (Java `major`, when known) that
/// is not a JDK: JDT LS can't build on it (#537). It names the package that
/// completes it (#621): Fedora's `java-25-openjdk` is a runtime, and
/// `java-25-openjdk-devel` adds `javac` and `ct.sym`.
pub fn not_a_jdk_message(home: &str, major: Option<u32>, system: System) -> String {
    let install = match major {
        Some(m) => format!("Install its JDK ({})", jdk_install_hint(m, system)),
        None => "Install a JDK (with javac)".to_owned(),
    };
    format!(
        "JDT LS can't build the project: {home} is a Java runtime, not a JDK. {install}, or \
         name a JDK in lsp.jdtls.jdks, then turn Java off and on."
    )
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
                "JDT LS needs Java {min} or later to run, and {} (lsp.jdtls.java_home) is Java \
                 {m}. Install a JDK {min} ({}), or set lsp.jdtls.java_home to one.",
                home.display(),
                jdk_install_hint(min, System::this())
            )),
            None => Err(format!(
                "lsp.jdtls.java_home is {}, which is not a JDK",
                home.display()
            )),
        };
    }
    // A full JDK first (it can also build), then any runtime.
    if let Some(j) = jdks
        .iter()
        .find(|j| j.major >= min && has_javac(&j.home))
        .or_else(|| jdks.iter().find(|j| j.major >= min))
    {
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
        "JDT LS needs Java {min} or later to run, and {found}. Install a JDK {min} ({}; your \
         project keeps its own JDK), or set lsp.jdtls.java_home to one.",
        jdk_install_hint(min, System::this())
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
    super::jvm::heap_size(v).unwrap_or("2G").to_owned()
}

/// How one instance runs (see the module docs). Creates its state folders
/// and the preferences file. Blocking.
/// Whether Coqo must install a JDK for JDT LS: there is no full JDK of
/// Java `min` or newer among `jdks` (the user's and Coqo's). A runtime
/// without `javac` doesn't count: JDT LS runs on it but can't build
/// (#659).
pub fn needs_server_jdk(jdks: &[Jdk], min: u32) -> bool {
    !jdks.iter().any(|j| j.major >= min && has_javac(&j.home))
}

/// The Java the JDT LS install of `program` needs to run.
fn java_needed(program: &Path) -> u32 {
    match install_of(program).and_then(|(dir, _)| install_version(&dir)) {
        Some(v) if v < (1, 63) => JAVA_BEFORE_163,
        _ => JAVA_FOR_163,
    }
}

/// What an instance needs before it starts (#687): a full JDK new enough
/// to run JDT LS when the user has none, the JDKs the Gradle build's
/// toolchains ask for that no JDK found has, and its wrapper checked
/// against Gradle's published checksum. Blocking.
fn prepare(_def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Vec<Requirement> {
    let jdks = machine_jdks(&cx.strings(JDKS), cx.data_dir);
    let mut out = Vec::new();
    let chosen = cx.str(JAVA_HOME).is_some_and(|h| !h.trim().is_empty());
    let min = java_needed(program);
    if !chosen && needs_server_jdk(&jdks, min) {
        out.extend(jdk::jdk_requirement(min, "for JDT LS"));
    }
    out.extend(jdk::toolchain_requirements(cx.root, &jdks));
    out.extend(jdk::gradle_wrapper(cx.root));
    out
}

fn launch(_def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
    let install = install_of(program);
    let min = java_needed(program);
    let java = server_java(
        cx.str(JAVA_HOME),
        &machine_jdks(&cx.strings(JDKS), cx.data_dir),
        min,
    )?;
    // Gradle hears of the JDKs Coqo installed (its toolchains).
    let env: Vec<(String, String)> = jdk::gradle_env(
        cx.data_dir,
        &jdk::in_use(cx.data_dir),
        std::env::var_os(jdk::JABBA_HOME).as_deref(),
    );
    let state = project_state(cx.data_dir, cx.root);
    if fresh_gradle_import(&state, cx.root) {
        tracing::info!(root = %cx.root.display(), "JDT LS imports the Gradle project again, to see its Kotlin classes");
    }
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
    .chain([
        format!("-Xmx{heap}"),
        common_pool_arg(std::thread::available_parallelism().map_or(1, usize::from)),
    ])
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
            env,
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
        env,
    })
}

/// JDT LS's settings for one project root: the `java` section, also sent
/// in `initializationOptions.settings` (the Maven import starts before
/// `didChangeConfiguration`).
fn java_settings(cx: &ConfigContext<'_>, jdks: &[Jdk], java_home: Option<&Path>) -> Value {
    // The Kotlin classes of a Gradle project, as libraries (#1003). Two
    // list items, so a folder with a space ("Application Support") is one
    // argument.
    let gradle_args: Vec<String> = match super::jvm::gradle_init_script(&state_folder(cx.data_dir))
    {
        Ok(script) => vec!["--init-script".to_owned(), script.display().to_string()],
        Err(e) => {
            tracing::warn!(error = %e, "Java can't see Kotlin classes in Gradle projects");
            Vec::new()
        }
    };
    json!({
        "settings": { "url": prefs_file(cx.data_dir).display().to_string() },
        "configuration": {
            "runtimes": runtimes(jdks, java_home),
            "updateBuildConfiguration": "automatic",
        },
        "import": {
            "maven": { "enabled": true },
            "gradle": { "enabled": true, "arguments": gradle_args },
        },
        "imports": {
            "gradle": { "wrapper": { "checksums": trusted_wrappers(
                &cx.strings(GRADLE_WRAPPERS),
                &cx.data_dir.map(crate::runtimes::official).unwrap_or_default(),
            ) } },
        },
        // Builds on save and on change: the diagnostics of files not open.
        "autobuild": { "enabled": true },
        "format": { "enabled": true },
        "signatureHelp": { "enabled": true },
        "references": { "includeDecompiledSources": true },
        // Fast on a large project (#621). Coqo shows no code lenses, and
        // each reference or implementation count searches the workspace.
        "referencesCodeLens": { "enabled": false },
        "implementationCodeLens": "none",
        "implementationsCodeLens": { "enabled": false },
        // No sources jar per dependency during the import: a library
        // without local sources opens decompiled instead.
        "maven": { "downloadSources": false },
        "eclipse": { "downloadSources": false },
    })
}

fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let java_home = env_path("JAVA_HOME");
    let jdks = machine_jdks(&cx.strings(JDKS), cx.data_dir);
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
    /// #1043: past JDT LS's 400 ms debounce, or the job it wakes a worker
    /// for is not due yet.
    #[test]
    fn jdt_ls_is_asked_to_validate_after_a_document_sync() {
        let after = server().after_sync.expect("an after-sync notification");
        assert_eq!(after.method, "java/validateDocument");
        assert!(
            after.delay > Duration::from_millis(400),
            "{:?}",
            after.delay
        );
    }

    /// #1043: with the default (cores - 1) one waiting request starves
    /// `java/validateDocument` on a small machine.
    #[test]
    fn the_common_pool_has_threads_to_spare() {
        let arg = "-Djava.util.concurrent.ForkJoinPool.common.parallelism=";
        assert_eq!(common_pool_arg(2), format!("{arg}16"));
        assert_eq!(common_pool_arg(12), format!("{arg}16"));
        assert_eq!(common_pool_arg(64), format!("{arg}63"));
    }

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

    /// A runtime that is not a JDK names the exact package that completes
    /// it, in the system's own package manager (#621: Fedora's
    /// `java-25-openjdk` has no `javac`).
    #[test]
    fn a_runtime_names_the_package_that_makes_it_a_jdk() {
        let nobara = "NAME=\"Nobara Linux\"\nID=nobara\nID_LIKE=\"rhel centos fedora\"\n";
        assert_eq!(System::from_os_release(nobara), System::Fedora);
        assert_eq!(
            System::from_os_release("ID=ubuntu\nID_LIKE=debian\n"),
            System::Debian
        );
        assert_eq!(System::from_os_release("ID=debian\n"), System::Debian);
        assert_eq!(
            System::from_os_release("ID=endeavouros\nID_LIKE=arch\n"),
            System::Arch
        );
        assert_eq!(
            System::from_os_release("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n"),
            System::Suse
        );
        assert_eq!(System::from_os_release("ID=nixos\n"), System::Other);
        // `VERSION_ID=` and `PLATFORM_ID=` are not `ID=`.
        assert_eq!(
            System::from_os_release("PLATFORM_ID=\"platform:f44\"\nVERSION_ID=44\n"),
            System::Other
        );

        let m = not_a_jdk_message("/usr/lib/jvm/java-25-openjdk", Some(25), System::Fedora);
        assert_eq!(
            m,
            "JDT LS can't build the project: /usr/lib/jvm/java-25-openjdk is a Java runtime, \
             not a JDK. Install its JDK (sudo dnf install java-25-openjdk-devel), or name a JDK \
             in lsp.jdtls.jdks, then turn Java off and on."
        );
        assert!(
            not_a_jdk_message("/opt/jre", Some(21), System::Debian)
                .contains("sudo apt install openjdk-21-jdk")
        );
        assert!(
            not_a_jdk_message("/opt/jre", None, System::Fedora)
                .contains("Install a JDK (with javac)")
        );
        assert_eq!(jdk_install_hint(25, System::Mac), "brew install openjdk@25");
        assert_eq!(
            jdk_install_hint(25, System::Other),
            "a JDK 25 from https://adoptium.net"
        );
    }

    /// JDT LS refusing a Gradle wrapper is a notice in Coqo's words and a
    /// one-click question, and the wrappers the user trusts reach JDT LS
    /// with the official ones Coqo checked (#621: spring-petclinic on Gradle
    /// 9.9.3, newer than JDT LS 1.63, imported nothing; #687: official
    /// ones pass with no prompt, an unknown one asks once).
    #[test]
    fn the_gradle_import_runs_coqos_init_script() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("Application Support/coqo");
        let options = std::collections::BTreeMap::new();
        let cx = ConfigContext {
            root: Path::new("/w/shop"),
            data_dir: Some(&data),
            options: &options,
        };
        let script = state_folder(Some(&data)).join(super::super::jvm::GRADLE_INIT_SCRIPT_FILE);
        let c = configured(&cx, &[], None);
        // Two items: the space in the folder stays inside one argument.
        assert_eq!(
            c.section(Some("java.import.gradle.arguments")),
            json!(["--init-script", script.display().to_string()])
        );
        assert_eq!(
            c.init_options.unwrap()["settings"]["java"]["import"]["gradle"]["arguments"],
            json!(["--init-script", script.display().to_string()])
        );
        assert_eq!(
            std::fs::read_to_string(&script).unwrap(),
            super::super::jvm::GRADLE_INIT_SCRIPT
        );
    }

    #[test]
    fn a_gradle_workspace_imported_without_the_script_is_imported_again() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("shop");
        std::fs::create_dir_all(root.join("src/main/kotlin")).unwrap();
        std::fs::write(root.join("src/main/kotlin/A.kt"), "class A").unwrap();
        std::fs::write(root.join("build.gradle.kts"), "").unwrap();
        let state = tmp.path().join("state");
        let workspace = state.join("workspace");
        std::fs::create_dir_all(workspace.join(".metadata")).unwrap();

        // An older Coqo's workspace: it goes, once.
        assert!(fresh_gradle_import(&state, &root));
        assert!(!workspace.exists());
        std::fs::create_dir_all(workspace.join(".metadata")).unwrap();
        assert!(!fresh_gradle_import(&state, &root));
        assert!(workspace.exists());

        // Another script: again.
        std::fs::write(state.join(GRADLE_IMPORT_MARK), "older").unwrap();
        assert!(fresh_gradle_import(&state, &root));

        // A Maven project's workspace stays.
        let maven = tmp.path().join("maven");
        std::fs::create_dir_all(maven.join("src/main/kotlin")).unwrap();
        std::fs::write(maven.join("src/main/kotlin/A.kt"), "class A").unwrap();
        std::fs::write(maven.join("pom.xml"), "<project/>").unwrap();
        let kept = tmp.path().join("kept");
        std::fs::create_dir_all(kept.join("workspace")).unwrap();
        assert!(!fresh_gradle_import(&kept, &maven));
        assert!(kept.join("workspace").exists());

        // So does a Gradle project's without Kotlin; the mark is written.
        let java = tmp.path().join("java");
        std::fs::create_dir_all(java.join("src/main/java")).unwrap();
        std::fs::write(java.join("settings.gradle"), "").unwrap();
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(plain.join("workspace")).unwrap();
        assert!(!fresh_gradle_import(&plain, &java));
        assert!(plain.join("workspace").exists());
        assert!(plain.join(GRADLE_IMPORT_MARK).is_file());
    }

    #[test]
    fn an_unknown_gradle_wrapper_asks_and_an_official_one_is_trusted() {
        let sum = "621008afc4f5d59357fcf06ffa644dd5aade5e091bdc363742710445f73cdaf8";
        // JDT LS 1.63's own words.
        let message = format!(
            "Security Warning! The gradle wrapper '/w/petclinic/gradle/wrapper/gradle-wrapper.jar' \
             could be malicious. If you trust it, please add \n`{{\"sha256\": \"{sum}\",\n\"allowed\": \
             true}}`\n to the `java.imports.gradle.wrapper.checksums` preference."
        );
        let said = notice(&Said::Notification {
            method: "window/showMessage",
            params: &json!({"type": 1, "message": message}),
        })
        .flatten()
        .unwrap();
        assert!(
            said.starts_with(
                "JDT LS did not import the Gradle build: its Gradle wrapper, \
                 /w/petclinic/gradle/wrapper/gradle-wrapper.jar, is not an official"
            ),
            "{said}"
        );
        assert!(said.contains(sum), "{said}");
        assert!(!said.contains("java.imports"), "{said}");
        // The row asks once, with one click; the answer is kept in
        // `lsp.jdtls.gradle_wrappers`.
        let asked = ask(&Said::Notification {
            method: "window/showMessage",
            params: &json!({"type": 1, "message": message}),
        })
        .flatten()
        .unwrap();
        assert_eq!(asked.label, "Trust this Gradle wrapper");
        assert_eq!(asked.option, GRADLE_WRAPPERS);
        assert_eq!(asked.value, sum);
        assert_eq!(asked.text, said);
        // Anything else asks nothing.
        assert_eq!(
            ask(&Said::Notification {
                method: "window/showMessage",
                params: &json!({"type": 1, "message": "Failed to load"}),
            }),
            None
        );

        let options: std::collections::BTreeMap<String, Value> = [(
            GRADLE_WRAPPERS.to_owned(),
            json!([format!(" {} ", sum.to_uppercase()), "not-a-sum"]),
        )]
        .into();
        let cx = ConfigContext {
            root: Path::new("/w/petclinic"),
            data_dir: None,
            options: &options,
        };
        let c = configured(&cx, &[], None);
        assert_eq!(
            c.section(Some("java.imports.gradle.wrapper.checksums")),
            json!([{"sha256": sum, "allowed": true}])
        );
        assert_eq!(
            c.init_options.unwrap()["settings"]["java"]["imports"]["gradle"]["wrapper"]["checksums"],
            json!([{"sha256": sum, "allowed": true}])
        );

        // An official wrapper Coqo checked against gradle.org is trusted
        // without the user's word.
        let data = tempfile::tempdir().unwrap();
        let official = "ad16bca46cb71bb5887c546860d93992aeee35c1fdaf4a242b0a612375d937e0";
        crate::runtimes::record_official(data.path(), official, "https://services.gradle.org/x")
            .unwrap();
        let none = std::collections::BTreeMap::new();
        let cx = ConfigContext {
            root: Path::new("/w/petclinic"),
            data_dir: Some(data.path()),
            options: &none,
        };
        assert_eq!(
            configured(&cx, &[], None).section(Some("java.imports.gradle.wrapper.checksums")),
            json!([{"sha256": official, "allowed": true}])
        );
    }

    /// A broken build is a notice, not a module that quietly doesn't work
    /// (#621): an error on a build file or on a project's folder, which no
    /// editor shows, and a module JDT LS skipped (a `pom.xml` that is not
    /// XML: JDT LS says nothing at all, and imports the others).
    #[test]
    fn a_broken_build_is_a_notice() {
        let said = |method: &str, params: Value| {
            notice(&Said::Notification {
                method,
                params: &params,
            })
            .flatten()
        };
        let diag = |uri: &str, severity: u64, message: &str| {
            json!({"uri": uri, "diagnostics": [{"severity": severity, "message": message,
                   "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}}]})
        };
        // JDT LS 1.63's words for a dependency that doesn't exist, on the
        // project's folder.
        let missing = "The container 'Maven Dependencies' references non existing library \
                       '/home/u/.m2/repository/com/acme/nowhere/nothing/0.0.1/nothing-0.0.1.jar'";
        assert_eq!(
            said(
                "textDocument/publishDiagnostics",
                diag("file:///w/svc/checkout-app", 1, missing)
            )
            .as_deref(),
            Some(
                "JDT LS can't fully import checkout-app: The container 'Maven Dependencies' \
                 references non existing library \
                 '/home/u/.m2/repository/com/acme/nowhere/nothing/0.0.1/nothing-0.0.1.jar'. \
                 Check its build file, then turn Java off and on."
            )
        );
        // A Kotlin class folder of Coqo's glue missing (#819) is the glue's
        // to put right and to say: not a notice, nor what follows from it.
        let glue = json!({"uri": "file:///w/svc/checkout-core", "diagnostics": [
            {"severity": 1, "message": "Project 'checkout-core' is missing required library: 'target/coqo-kotlin-classes'"},
            {"severity": 1, "message": "The project cannot be built until build path errors are resolved"},
        ]});
        assert_eq!(said("textDocument/publishDiagnostics", glue), None);
        assert_eq!(
            said(
                "textDocument/publishDiagnostics",
                diag(
                    "file:///w/svc/checkout-app/pom.xml",
                    1,
                    "Missing artifact com.acme:nothing:jar:0.0.1"
                )
            )
            .as_deref(),
            Some(
                "JDT LS can't import checkout-app/pom.xml: Missing artifact com.acme:nothing:jar:0.0.1"
            )
        );
        // Warnings on a build file, and errors in source files, are the
        // editor's.
        for (uri, severity) in [
            ("file:///w/svc/checkout-app/pom.xml", 3),
            ("file:///w/svc/checkout-app/src/main/java/A.java", 1),
        ] {
            assert_eq!(
                said("textDocument/publishDiagnostics", diag(uri, severity, "x")),
                None
            );
        }

        // A Gradle build that needs a JDK says which to install (#621:
        // spring-petclinic, on a machine with only a Java 25 runtime).
        let gradle = "The supplied phased action failed with an exception.\nA problem occurred \
                      configuring root project 'spring-petclinic'.\nFailed to calculate the value \
                      of task ':compileTestJava' property 'javaCompiler'.\n";
        let d = tempfile::tempdir().unwrap();
        let jre = d.path().join("java-25-openjdk");
        std::fs::create_dir_all(jre.join("bin")).unwrap();
        std::fs::write(jre.join("bin/java"), "").unwrap();
        std::fs::write(jre.join("release"), "JAVA_VERSION=\"25.0.3\"\n").unwrap();
        let runtime = format!(
            "{gradle}Toolchain installation '{}' does not provide the required capabilities: \
             [JAVA_COMPILER]",
            jre.display()
        );
        assert_eq!(
            gradle_jdk_problem(&runtime, System::Fedora),
            Some(format!(
                "Gradle needs a JDK, and {} is a Java runtime: install its JDK (sudo dnf install \
                 java-25-openjdk-devel), then turn Java off and on.",
                jre.display()
            ))
        );
        let none = format!(
            "{gradle}Cannot find a Java installation on your machine (Linux 7.1.4 amd64) matching: \
             {{languageVersion=17, vendor=any vendor, implementation=vendor-specific, \
             nativeImageCapable=false}}. Toolchain auto-provisioning is not enabled."
        );
        assert_eq!(
            gradle_jdk_problem(&none, System::Debian).as_deref(),
            Some(
                "the Gradle build asks for a JDK 17, and there is none: install one (sudo apt \
                 install openjdk-17-jdk), then turn Java off and on."
            )
        );
        assert!(
            said(
                "textDocument/publishDiagnostics",
                diag("file:///w/petclinic", 1, &none)
            )
            .is_some_and(|n| n
                .starts_with("JDT LS can't import petclinic: the Gradle build asks for a JDK 17"))
        );
        assert_eq!(gradle_jdk_problem(gradle, System::Fedora), None);
        // Coqo installs what both lack, then restarts JDT LS (#687).
        let remedied = |text: &str| {
            remedy(&Said::Notification {
                method: "textDocument/publishDiagnostics",
                params: &diag("file:///w/petclinic", 1, text),
            })
        };
        let jdk = |v: &str| Some(Requirement::runtime(jdk::JDK, v, "for this Gradle build"));
        assert_eq!(remedied(&none), jdk("17"));
        assert_eq!(remedied(&runtime), jdk("25"));
        assert_eq!(remedied(gradle), None);

        // A module JDT LS skipped.
        assert_eq!(
            pom_modules(
                "<modules>\n  <module>core</module>\n  <!-- <module>old</module> -->\n  <module> app </module>\n</modules>"
            ),
            ["core", "app"]
        );
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("svc");
        for m in ["", "core", "app"] {
            std::fs::create_dir_all(root.join(m)).unwrap();
        }
        std::fs::write(
            root.join("pom.xml"),
            "<project><modules><module>core</module><module>app</module></modules></project>",
        )
        .unwrap();
        std::fs::write(root.join("core/pom.xml"), "<project/>").unwrap();
        std::fs::write(
            root.join("app/pom.xml"),
            "<project><dependencies></dependencie>",
        )
        .unwrap();
        let event = |projects: &[&Path]| {
            json!({"eventType": 200, "data": projects.iter()
                .map(|p| format!("file:{}/", p.display())).collect::<Vec<_>>()})
        };
        assert_eq!(
            said(
                "language/eventNotification",
                event(&[&root.join("core"), &root])
            )
            .as_deref(),
            Some("JDT LS did not import app: check app/pom.xml, then turn Java off and on.")
        );
        assert_eq!(
            said(
                "language/eventNotification",
                event(&[&root.join("core"), &root, &root.join("app")])
            ),
            None
        );
        // Other events are not about it.
        assert_eq!(
            said(
                "language/eventNotification",
                json!({"eventType": 100, "data": [format!("file:{}/", root.display())]})
            ),
            None
        );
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
        // An error in a source file is the editor's.
        let in_source = json!({"uri": "file:///w/app/src/A.java", "diagnostics": [{"severity": 1,
            "message": "unused import",
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}}]});
        assert_eq!(said("textDocument/publishDiagnostics", in_source), None);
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

    /// The user's own full JDK always wins; without one, Coqo's JDK runs
    /// JDT LS and is installed first; a Java runtime without `javac` is not
    /// enough (#687, #659).
    #[test]
    fn the_users_jdk_wins_then_coqos() {
        let d = tempfile::tempdir().unwrap();
        let full = |dir: &Path, version: &str| {
            let home = jdk(dir, version);
            std::fs::write(home.join("bin/javac"), "").unwrap();
            home
        };
        let data = d.path().join("data");
        let mine = full(&d.path().join("my-jdk-25"), "25.0.1");
        let jre = jdk(&d.path().join("jre-25"), "25.0.1");
        // Coqo's own JDK 25, installed as a managed runtime.
        let managed_dir = crate::runtimes::name_dir(&data, jdk::JDK).join("25");
        let coqos = full(&managed_dir.join("jdk-25.0.5.1+2"), "25.0.5.1");
        crate::runtimes::write_marker(
            &managed_dir,
            &crate::runtimes::Marker {
                release: "25.0.5.1+2".into(),
                home: "jdk-25.0.5.1+2".into(),
            },
        )
        .unwrap();
        let ours = |extra: &[&Path], data: Option<&Path>| -> Vec<Jdk> {
            let extra: Vec<String> = extra.iter().map(|p| p.display().to_string()).collect();
            // Only these: the machine's own JDKs are not the test's.
            machine_jdks(&extra, data)
                .into_iter()
                .filter(|j| j.home.starts_with(d.path()))
                .collect()
        };

        // The user's full JDK: nothing to install, and it runs JDT LS.
        let jdks = ours(&[&mine], Some(&data));
        assert_eq!(jdks.last().unwrap().home, coqos, "Coqo's come last");
        assert!(!needs_server_jdk(&jdks, 25));
        assert_eq!(server_java(None, &jdks, 25).unwrap(), mine.join("bin/java"));

        // Only a runtime: it doesn't qualify, Coqo's JDK runs JDT LS.
        let jdks = ours(&[&jre], Some(&data));
        assert_eq!(
            server_java(None, &jdks, 25).unwrap(),
            coqos.join("bin/java")
        );
        let r = runtimes(&jdks, Some(&jre));
        assert_eq!(r.as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r[0]["path"], coqos.display().to_string());
        assert_eq!(r[0]["default"], true);
        // … and without Coqo's yet, it must be installed first.
        let jdks = ours(&[&jre], None);
        assert!(needs_server_jdk(&jdks, 25));
        assert!(!needs_server_jdk(&ours(&[&mine], None), 25));

        // The user's own setting is used as it is, even with Coqo's there.
        let j = mine.display().to_string();
        assert_eq!(
            server_java(Some(&j), &ours(&[], Some(&data)), 25).unwrap(),
            mine.join("bin/java")
        );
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
                .any(|a| a.starts_with("-Djava.util.concurrent.ForkJoinPool.common.parallelism=")),
            "{:?}",
            l.args
        );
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
        assert_eq!(heap(Some("4Г")), "2G");
        assert_eq!(heap(Some("2é")), "2G");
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
