// SPDX-License-Identifier: Apache-2.0

//! What the JVM servers need that the user may not have (#687, ADR 0045):
//! JDKs and Maven, which Coqo installs as managed runtimes
//! ([`crate::runtimes`]), the JDKs a Gradle build's toolchain asks for, and
//! its wrapper, checked against Gradle's published checksum.
//!
//! - **JDKs** are Eclipse Temurin builds from Adoptium (GPLv2 with the
//!   Classpath Exception; downloaded on the user's action into the data
//!   folder, never bundled or linked). One release per LTS major (8, 11,
//!   17, 21, 25) is pinned per platform with its SHA-256, so a Gradle
//!   toolchain of any of them works without a download Coqo can't check.
//!   A full JDK 25 runs JDT LS 1.63, and its `ct.sym` lets JDT LS compile a
//!   Java 8, 11, 17 or 21 project at its own level.
//! - **Maven** is Apache Maven's binary release, for kotlin-lsp's Maven
//!   import when the project has no `mvnw` and there is no `mvn` on `PATH`
//!   (JDT LS embeds Maven).
//! - **Gradle toolchains** ([`gradle_toolchains`]) are read from the build
//!   files; the JDKs Coqo installed reach Gradle through its own JDK
//!   auto-detection ([`gradle_env`]).
//! - **Gradle wrappers** ([`gradle_wrapper`]): the jar runs code, so JDT LS
//!   imports a Gradle build only when it knows the jar's checksum. It knows
//!   the Gradle releases before its own build, from a list it bundles, and
//!   fetches no newer one; so Coqo checks the jar against the checksum
//!   Gradle publishes for the version the wrapper names, and passes an
//!   official one on as trusted.

use std::path::{Path, PathBuf};

use super::java::Jdk;
use crate::registry::{ArchiveAsset, ArchiveFormat};
use crate::runtimes::{self, Requirement, RuntimeAsset, RuntimeRecipe};

/// The managed runtime name of a JDK.
pub const JDK: &str = "jdk";
/// The managed runtime name of Maven.
pub const MAVEN: &str = "maven";
/// The Maven Coqo installs.
pub const MAVEN_VERSION: &str = "3.10.2";
/// The JDK majors Coqo has pinned.
pub const JDK_MAJORS: &[u32] = &[8, 11, 17, 21, 25];
/// The Gradle property that names more JDKs for toolchains.
pub const GRADLE_INSTALLATIONS: &str = "org.gradle.java.installations.paths";
/// The environment variable that sets [`GRADLE_INSTALLATIONS`] for a
/// Gradle build started from the command line (its launcher reads
/// `ORG_GRADLE_PROJECT_<name>`). A Tooling API import (kotlin-lsp's
/// IntelliJ sync) doesn't read it: checked with Gradle 9.9.3.
pub const GRADLE_INSTALLATIONS_ENV: &str = "ORG_GRADLE_PROJECT_org.gradle.java.installations.paths";
/// Where Gradle's auto-detection looks for JDKs installed by jabba
/// (`$JABBA_HOME/jdk/*`), in every daemon and Tooling API build: Coqo
/// points it at a folder of links to its JDKs ([`gradle_env`]).
pub const JABBA_HOME: &str = "JABBA_HOME";
/// That folder, under `<data>/lsp-cache`.
const GRADLE_JDKS: &str = "gradle-jdks";

fn jdk_asset(platform: &str, asset: &str, sha256: &str, size: u64, home: &str) -> RuntimeAsset {
    RuntimeAsset::new(
        ArchiveAsset::pinned(platform, asset, ArchiveFormat::TarGz, sha256, size),
        home,
    )
}

fn temurin(major: u32, release: &str, tag: &str, assets: Vec<RuntimeAsset>) -> RuntimeRecipe {
    RuntimeRecipe {
        name: JDK.to_owned(),
        version: major.to_string(),
        label: format!("JDK {major}"),
        release: release.to_owned(),
        url_template: format!(
            "https://github.com/adoptium/temurin{major}-binaries/releases/download/{}/{{asset}}",
            tag.replace('+', "%2B")
        ),
        assets,
        entry: "bin/javac".to_owned(),
    }
}

/// The JDKs and the Maven Coqo can install. Pinned in ADR 0045: each
/// SHA-256 is Adoptium's (its API's `checksum`), checked against the
/// release's own `.sha256.txt` and GitHub's asset digest, and the Linux x64
/// and macOS arm64 archives of 25 and 17 were downloaded and hashed.
pub fn runtime_recipes() -> Vec<RuntimeRecipe> {
    vec![
        temurin(
            25,
            "25.0.5.1+2",
            "jdk-25.0.5.1+2",
            vec![
                jdk_asset(
                    "darwin-arm64",
                    "OpenJDK25U-jdk_aarch64_mac_hotspot_25.0.5.1_2.tar.gz",
                    "248353ea41be39d5d2c1c67c7ce0ae4d1668966aacd0c5308464bc1be42f677b",
                    136_452_381,
                    "jdk-25.0.5.1+2/Contents/Home",
                ),
                jdk_asset(
                    "darwin-x64",
                    "OpenJDK25U-jdk_x64_mac_hotspot_25.0.5.1_2.tar.gz",
                    "b4b96fb7b9babd1b4faab1238e1835d0d7dd77b0690d220643c749a9ac00db36",
                    120_339_006,
                    "jdk-25.0.5.1+2/Contents/Home",
                ),
                jdk_asset(
                    "linux-arm64",
                    "OpenJDK25U-jdk_aarch64_linux_hotspot_25.0.5.1_2.tar.gz",
                    "c37879e0d08eeb1baa69fcbb7758cd455b7b1c0ceab1e2a136ccb1713c530984",
                    140_197_557,
                    "jdk-25.0.5.1+2",
                ),
                jdk_asset(
                    "linux-x64",
                    "OpenJDK25U-jdk_x64_linux_hotspot_25.0.5.1_2.tar.gz",
                    "760f91b22c3efc9bd1b64ff950598231be82928cc807e30691a0e7a2995a62c0",
                    141_362_230,
                    "jdk-25.0.5.1+2",
                ),
            ],
        ),
        temurin(
            21,
            "21.0.13.1+2",
            "jdk-21.0.13.1+2",
            vec![
                jdk_asset(
                    "darwin-arm64",
                    "OpenJDK21U-jdk_aarch64_mac_hotspot_21.0.13.1_2.tar.gz",
                    "48067f2b7c958ed104a9d8a5749be7d25220b0a356b4d2d1bcfaab3e16ad0b14",
                    199_772_678,
                    "jdk-21.0.13.1+2/Contents/Home",
                ),
                jdk_asset(
                    "darwin-x64",
                    "OpenJDK21U-jdk_x64_mac_hotspot_21.0.13.1_2.tar.gz",
                    "1b5eff1741bb83d32e2e19aade71452bb42e40f047c01d3e178d438304c9a26d",
                    193_986_883,
                    "jdk-21.0.13.1+2/Contents/Home",
                ),
                jdk_asset(
                    "linux-arm64",
                    "OpenJDK21U-jdk_aarch64_linux_hotspot_21.0.13.1_2.tar.gz",
                    "8c72816a6b308842d5ed1f13e5826b69c567da4784f7238d7e800efa71fe54b1",
                    206_031_041,
                    "jdk-21.0.13.1+2",
                ),
                jdk_asset(
                    "linux-x64",
                    "OpenJDK21U-jdk_x64_linux_hotspot_21.0.13.1_2.tar.gz",
                    "bb8a93f9ae6e7a693b2b721e85dbeff26ae1a77447985a8d7afcdd9c7cf6222e",
                    207_869_899,
                    "jdk-21.0.13.1+2",
                ),
            ],
        ),
        temurin(
            17,
            "17.0.21.1+2",
            "jdk-17.0.21.1+2",
            vec![
                jdk_asset(
                    "darwin-arm64",
                    "OpenJDK17U-jdk_aarch64_mac_hotspot_17.0.21.1_2.tar.gz",
                    "2a88ccb044a8fb00957be93245da6357c11b55717511509d147cbcc5d93b2109",
                    186_220_273,
                    "jdk-17.0.21.1+2/Contents/Home",
                ),
                jdk_asset(
                    "darwin-x64",
                    "OpenJDK17U-jdk_x64_mac_hotspot_17.0.21.1_2.tar.gz",
                    "63a1469b52a8063a9f70e539f815093f3a33ef71e6f901b5f43545dbe4e72858",
                    180_911_434,
                    "jdk-17.0.21.1+2/Contents/Home",
                ),
                jdk_asset(
                    "linux-arm64",
                    "OpenJDK17U-jdk_aarch64_linux_hotspot_17.0.21.1_2.tar.gz",
                    "1d808f4b558e9de63d8ba3ead21ffc8b9de204894eff3c19d52c1480aa17cc58",
                    192_348_076,
                    "jdk-17.0.21.1+2",
                ),
                jdk_asset(
                    "linux-x64",
                    "OpenJDK17U-jdk_x64_linux_hotspot_17.0.21.1_2.tar.gz",
                    "0b0ac5eab6db6abaec68c9913bcddb31321e5da411c45073d520d9c125e6f7b4",
                    193_630_735,
                    "jdk-17.0.21.1+2",
                ),
            ],
        ),
        temurin(
            11,
            "11.0.33.1+1",
            "jdk-11.0.33.1+1",
            vec![
                jdk_asset(
                    "darwin-arm64",
                    "OpenJDK11U-jdk_aarch64_mac_hotspot_11.0.33.1_1.tar.gz",
                    "8e77a0b5f92b261a81d4a91ecb543f683425d6ffd97e254e39f842eb32aff190",
                    184_746_946,
                    "jdk-11.0.33.1+1/Contents/Home",
                ),
                jdk_asset(
                    "darwin-x64",
                    "OpenJDK11U-jdk_x64_mac_hotspot_11.0.33.1_1.tar.gz",
                    "2e1a185a9f09ce85a7d9f6c28c8aa8e913978e92017ca62209e36e51e215091e",
                    187_435_412,
                    "jdk-11.0.33.1+1/Contents/Home",
                ),
                jdk_asset(
                    "linux-arm64",
                    "OpenJDK11U-jdk_aarch64_linux_hotspot_11.0.33.1_1.tar.gz",
                    "275b8e9f4c8892d6cbe1a2009e39124d46f8a22944c9b5722c81edd327947692",
                    192_469_317,
                    "jdk-11.0.33.1+1",
                ),
                jdk_asset(
                    "linux-x64",
                    "OpenJDK11U-jdk_x64_linux_hotspot_11.0.33.1_1.tar.gz",
                    "3119b6dd17543e8e61fd0186f9325414bf2601270bf1edf8a314b9a51c5fb89d",
                    195_756_795,
                    "jdk-11.0.33.1+1",
                ),
            ],
        ),
        // Temurin 8 has no Apple silicon build.
        temurin(
            8,
            "8u514-b01",
            "jdk8u514-b01",
            vec![
                jdk_asset(
                    "darwin-x64",
                    "OpenJDK8U-jdk_x64_mac_hotspot_8u514b01.tar.gz",
                    "c365dded7ceab54c69de6834ba59ff9405c21731770bd929c19b82106e72c7fd",
                    108_075_599,
                    "jdk8u514-b01/Contents/Home",
                ),
                jdk_asset(
                    "linux-arm64",
                    "OpenJDK8U-jdk_aarch64_linux_hotspot_8u514b01.tar.gz",
                    "41e3284f630ba8d3543e7f7395ae433406bedff926c23ce70a97373aa8930f92",
                    102_672_241,
                    "jdk8u514-b01",
                ),
                jdk_asset(
                    "linux-x64",
                    "OpenJDK8U-jdk_x64_linux_hotspot_8u514b01.tar.gz",
                    "27eda854481d20806d918b30cdd417c6bed4fd15882e24f3595dc8ae7fb5d095",
                    103_576_533,
                    "jdk8u514-b01",
                ),
            ],
        ),
        // Apache Maven's binary release from Maven Central; its SHA-512
        // (Apache's `.sha512`, the same on dlcdn.apache.org and
        // archive.apache.org) was checked before its SHA-256 was pinned.
        RuntimeRecipe {
            name: MAVEN.to_owned(),
            version: MAVEN_VERSION.to_owned(),
            label: format!("Maven {MAVEN_VERSION}"),
            release: MAVEN_VERSION.to_owned(),
            url_template: format!(
                "https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven/{MAVEN_VERSION}/{{asset}}"
            ),
            assets: vec![RuntimeAsset::new(
                ArchiveAsset::pinned(
                    "any",
                    "apache-maven-3.10.2-bin.tar.gz",
                    ArchiveFormat::TarGz,
                    "8ba13121794243e604dbca50439f6ae649ce602675a167129556fd502947b249",
                    9_283_057,
                ),
                "apache-maven-3.10.2",
            )],
            entry: "bin/mvn".to_owned(),
        },
    ]
}

/// The JDKs Coqo installed (`<data>/runtimes/jdk/<major>`), newest first.
/// Blocking.
pub fn managed_jdks(data_dir: Option<&Path>) -> Vec<Jdk> {
    let Some(data) = data_dir else {
        return Vec::new();
    };
    let mut out: Vec<Jdk> = runtimes::installed(data, JDK)
        .into_iter()
        .filter_map(|(v, home)| {
            Some(Jdk {
                major: v.parse().ok()?,
                home,
            })
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.major));
    out
}

/// Coqo's JDKs, for a server starting with them (the JDK it runs on, the
/// Gradle build's toolchains), each marked used, and Coqo's Maven with
/// them: what a JVM server starts with is kept ([`runtimes::unused`]).
/// Blocking.
pub fn in_use(data_dir: Option<&Path>) -> Vec<Jdk> {
    let jdks = managed_jdks(data_dir);
    if let Some(data) = data_dir {
        for j in &jdks {
            runtimes::mark_used(data, JDK, &j.major.to_string());
        }
        if managed_maven(data_dir).is_some() {
            runtimes::mark_used(data, MAVEN, MAVEN_VERSION);
        }
    }
    jdks
}

/// The home of Coqo's Maven, when installed. Blocking.
pub fn managed_maven(data_dir: Option<&Path>) -> Option<PathBuf> {
    runtimes::home(data_dir?, MAVEN, MAVEN_VERSION)
}

/// Whether `home` is a full JDK: it has `javac` (and so `ct.sym`).
pub fn is_full_jdk(home: &Path) -> bool {
    home.join("bin/javac").is_file()
}

/// A full JDK of exactly `major` among `jdks`.
pub fn has_full(jdks: &[Jdk], major: u32) -> bool {
    jdks.iter()
        .any(|j| j.major == major && is_full_jdk(&j.home))
}

/// The requirement for a managed JDK `major`, when Coqo has one pinned.
pub fn jdk_requirement(major: u32, purpose: &str) -> Option<Requirement> {
    JDK_MAJORS
        .contains(&major)
        .then(|| Requirement::runtime(JDK, &major.to_string(), purpose))
}

/// The environment that tells every Gradle build the server runs about
/// the JDKs Coqo installed, `managed`: [`GRADLE_INSTALLATIONS_ENV`] for a
/// command-line build, and for a Tooling API import (which reads no such
/// property from the environment) `JABBA_HOME` at
/// `<data>/lsp-cache/gradle-jdks`, a folder of links `jdk/<major>` to
/// them that Gradle's auto-detection reads. Not when the user has their
/// own `jabba_home` (`JABBA_HOME` set): theirs stays. Gradle still finds
/// the user's own JDKs itself. Blocking (it writes the links).
pub fn gradle_env(
    data_dir: Option<&Path>,
    managed: &[Jdk],
    jabba_home: Option<&std::ffi::OsStr>,
) -> Vec<(String, String)> {
    if managed.is_empty() {
        return Vec::new();
    }
    let paths: Vec<String> = managed
        .iter()
        .map(|j| j.home.display().to_string())
        .collect();
    let mut out = vec![(GRADLE_INSTALLATIONS_ENV.to_owned(), paths.join(","))];
    if let Some(data) = data_dir
        && jabba_home.is_none_or(|h| h.is_empty())
    {
        let dir = data.join("lsp-cache").join(GRADLE_JDKS);
        match link_jdks(&dir, managed) {
            Ok(()) => out.push((JABBA_HOME.to_owned(), dir.display().to_string())),
            Err(e) => {
                tracing::warn!(dir = %dir.display(), error = %e, "cannot link Coqo's JDKs for Gradle")
            }
        }
    }
    out
}

/// `<dir>/jdk/<major>` linked to each of `jdks`, and nothing else there.
fn link_jdks(dir: &Path, jdks: &[Jdk]) -> std::io::Result<()> {
    let links = dir.join("jdk");
    std::fs::create_dir_all(&links)?;
    let wanted: Vec<String> = jdks.iter().map(|j| j.major.to_string()).collect();
    for e in std::fs::read_dir(&links)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !wanted.contains(&name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    for j in jdks {
        let link = links.join(j.major.to_string());
        if std::fs::read_link(&link).is_ok_and(|t| t == j.home) {
            continue;
        }
        // Replaced through a rename, so a reader never finds it missing.
        let tmp = links.join(format!(".{}-{}", j.major, std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(&j.home, &tmp)?;
        std::fs::rename(&tmp, &link)?;
    }
    Ok(())
}

/// Folders never looked into for build files.
const SKIP: &[&str] = &[
    "build",
    "out",
    "target",
    "node_modules",
    ".git",
    ".gradle",
    ".idea",
];

/// The build files of the Gradle build at `root`: `*.gradle` and
/// `*.gradle.kts` in it, in `buildSrc`, and in modules down to three
/// levels. Blocking.
fn gradle_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                if depth > 0 && !SKIP.contains(&name.as_str()) && !name.starts_with('.') {
                    walk(&e.path(), depth - 1, out);
                }
            } else if name.ends_with(".gradle") || name.ends_with(".gradle.kts") {
                out.push(e.path());
            }
            if out.len() > 200 {
                return;
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 3, &mut out);
    out.sort();
    out
}

/// The Java majors `text` (a Gradle build file) pins a toolchain to:
/// `jvmToolchain(17)`, `JavaLanguageVersion.of(17)` (also `of("17")`).
/// A version from a variable is not read; Gradle's own error then says it,
/// and the server's notice with it.
pub fn toolchain_majors(text: &str) -> Vec<u32> {
    let mut out = Vec::new();
    // Comments out: a toolchain line someone commented out pins nothing.
    let code: String = text
        .lines()
        .map(|l| match l.find("//") {
            Some(i) if !l[..i].contains("\"http") && !l[..i].contains("'http") => &l[..i],
            _ => l,
        })
        .collect::<Vec<_>>()
        .join("\n");
    for marker in ["jvmToolchain(", "JavaLanguageVersion.of("] {
        let mut rest = code.as_str();
        while let Some(i) = rest.find(marker) {
            rest = &rest[i + marker.len()..];
            let arg = rest.trim_start().trim_start_matches(['"', '\'']);
            let digits: String = arg.chars().take_while(char::is_ascii_digit).collect();
            let after = arg[digits.len()..]
                .trim_start_matches(['"', '\''])
                .trim_start();
            if after.starts_with(')')
                && let Ok(major) = digits.parse::<u32>()
                && (8..=99).contains(&major)
                && !out.contains(&major)
            {
                out.push(major);
            }
        }
    }
    out
}

/// The toolchain majors the Gradle build at `root` pins, sorted. Blocking.
pub fn gradle_toolchains(root: &Path) -> Vec<u32> {
    let mut out = Vec::new();
    for f in gradle_files(root) {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        for m in toolchain_majors(&text) {
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out.sort_unstable();
    out
}

/// The managed JDKs the Gradle build at `root` needs: each toolchain major
/// that no full JDK in `jdks` (the user's and Coqo's) has. Blocking.
pub fn toolchain_requirements(root: &Path, jdks: &[Jdk]) -> Vec<Requirement> {
    gradle_toolchains(root)
        .into_iter()
        .filter(|m| !has_full(jdks, *m))
        .filter_map(|m| jdk_requirement(m, "for this Gradle build"))
        .collect()
}

/// The Gradle version a `gradle-wrapper.properties` names: `9.9.3` from
/// `distributionUrl=https\://services.gradle.org/distributions/gradle-9.9.3-bin.zip`.
pub fn wrapper_version(properties: &str) -> Option<String> {
    let line = properties
        .lines()
        .find_map(|l| l.trim().strip_prefix("distributionUrl"))?;
    let url = line
        .trim_start()
        .strip_prefix('=')?
        .trim()
        .replace("\\:", ":");
    let file = url.rsplit('/').next()?;
    let v = file
        .strip_prefix("gradle-")?
        .strip_suffix(".zip")?
        .trim_end_matches("-bin")
        .trim_end_matches("-all");
    let ok = !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        && v.as_bytes()[0].is_ascii_digit();
    ok.then(|| v.to_owned())
}

/// The Gradle wrapper of the build at `root`, to check against Gradle's
/// published checksum for the version it names: its jar and the URL of
/// that checksum. Blocking.
pub fn gradle_wrapper(root: &Path) -> Option<Requirement> {
    let jar = root.join("gradle/wrapper/gradle-wrapper.jar");
    if !jar.is_file() {
        return None;
    }
    let props =
        std::fs::read_to_string(root.join("gradle/wrapper/gradle-wrapper.properties")).ok()?;
    let version = wrapper_version(&props)?;
    Some(Requirement::OfficialFile {
        file: jar,
        checksum_url: format!(
            "https://services.gradle.org/distributions/gradle-{version}-wrapper.jar.sha256"
        ),
    })
}

/// Whether `root` is a Maven project kotlin-lsp would need `mvn` for: a
/// `pom.xml` without `mvnw`. Blocking.
pub fn needs_maven(root: &Path, path: Option<&std::ffi::OsStr>) -> bool {
    if !root.join("pom.xml").is_file() || root.join("mvnw").is_file() {
        return false;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let on_path = match path {
        Some(p) => which::which_in("mvn", Some(p), cwd).is_ok(),
        None => which::which("mvn").is_ok(),
    };
    !on_path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolchains_are_read_from_build_files() {
        assert_eq!(
            toolchain_majors("kotlin {\n    jvmToolchain(17)\n}\n"),
            [17]
        );
        assert_eq!(
            toolchain_majors(
                "java {\n  toolchain {\n    languageVersion = JavaLanguageVersion.of(21)\n  }\n}"
            ),
            [21]
        );
        assert_eq!(
            toolchain_majors("languageVersion.set(JavaLanguageVersion.of( \"11\" ))"),
            [11]
        );
        // Groovy's form, twice: once.
        assert_eq!(
            toolchain_majors(
                "java { toolchain { languageVersion = JavaLanguageVersion.of(17) } }\n\
                 kotlin { jvmToolchain 17 }\njvmToolchain(17)"
            ),
            [17]
        );
        // A variable, a comment, and nonsense pin nothing.
        assert!(toolchain_majors("jvmToolchain(libs.versions.java.get().toInt())").is_empty());
        assert!(toolchain_majors("// jvmToolchain(17)").is_empty());
        assert!(toolchain_majors("JavaLanguageVersion.of(17 + 1)").is_empty());
        assert!(toolchain_majors("jvmToolchain(1)").is_empty());
    }

    #[test]
    fn a_builds_toolchains_come_from_all_its_build_files() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::create_dir_all(root.join("buildSrc/src")).unwrap();
        std::fs::create_dir_all(root.join("build/tmp")).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "rootProject.name = \"x\"").unwrap();
        std::fs::write(
            root.join("app/build.gradle.kts"),
            "kotlin { jvmToolchain(21) }",
        )
        .unwrap();
        std::fs::write(
            root.join("buildSrc/build.gradle"),
            "java { toolchain { languageVersion = JavaLanguageVersion.of(17) } }",
        )
        .unwrap();
        // Build output is not the build.
        std::fs::write(root.join("build/tmp/x.gradle"), "jvmToolchain(11)").unwrap();
        assert_eq!(gradle_toolchains(root), [17, 21]);

        // A full JDK 21 the user has: only 17 is needed. A runtime without
        // javac doesn't count.
        let jdk21 = d.path().join("jdks/21");
        let jre17 = d.path().join("jdks/17");
        for (home, javac) in [(&jdk21, true), (&jre17, false)] {
            std::fs::create_dir_all(home.join("bin")).unwrap();
            std::fs::write(home.join("bin/java"), "").unwrap();
            if javac {
                std::fs::write(home.join("bin/javac"), "").unwrap();
            }
        }
        let jdks = [
            Jdk {
                home: jdk21,
                major: 21,
            },
            Jdk {
                home: jre17,
                major: 17,
            },
        ];
        assert_eq!(
            toolchain_requirements(root, &jdks),
            [Requirement::runtime(JDK, "17", "for this Gradle build")]
        );
        // A major Coqo has no pin for is left to Gradle's own error.
        std::fs::write(
            root.join("app/build.gradle.kts"),
            "kotlin { jvmToolchain(23) }",
        )
        .unwrap();
        assert_eq!(
            toolchain_requirements(root, &jdks),
            [Requirement::runtime(JDK, "17", "for this Gradle build")]
        );
    }

    #[test]
    fn a_wrapper_names_its_gradle_version() {
        assert_eq!(
            wrapper_version(
                "distributionBase=GRADLE_USER_HOME\ndistributionUrl=https\\://services.gradle.org/distributions/gradle-9.9.3-bin.zip\n"
            )
            .as_deref(),
            Some("9.9.3")
        );
        assert_eq!(
            wrapper_version("distributionUrl = https://mirror.example/gradle-8.14.6-all.zip")
                .as_deref(),
            Some("8.14.6")
        );
        assert_eq!(
            wrapper_version(
                "distributionUrl=https\\://services.gradle.org/distributions/gradle-9.0.0-rc-2-bin.zip"
            )
            .as_deref(),
            Some("9.0.0-rc-2")
        );
        for bad in [
            "distributionUrl=https://x/gradle-../../evil-bin.zip",
            "distributionUrl=https://x/other-9.9-bin.zip",
            "nothing",
        ] {
            assert_eq!(wrapper_version(bad), None, "{bad}");
        }

        let d = tempfile::tempdir().unwrap();
        let w = d.path().join("gradle/wrapper");
        std::fs::create_dir_all(&w).unwrap();
        assert_eq!(gradle_wrapper(d.path()), None, "no jar");
        std::fs::write(w.join("gradle-wrapper.jar"), "jar").unwrap();
        std::fs::write(
            w.join("gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-9.9.3-bin.zip",
        )
        .unwrap();
        assert_eq!(
            gradle_wrapper(d.path()),
            Some(Requirement::OfficialFile {
                file: w.join("gradle-wrapper.jar"),
                checksum_url:
                    "https://services.gradle.org/distributions/gradle-9.9.3-wrapper.jar.sha256"
                        .into()
            })
        );
    }

    #[test]
    fn gradle_hears_of_coqos_jdks() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path();
        assert!(gradle_env(Some(data), &[], None).is_empty());
        let jdks = [
            Jdk {
                home: "/d/runtimes/jdk/25/jdk-25".into(),
                major: 25,
            },
            Jdk {
                home: "/d/runtimes/jdk/17/jdk-17".into(),
                major: 17,
            },
        ];
        let links = data.join("lsp-cache/gradle-jdks");
        // A link left from a JDK since removed goes.
        std::fs::create_dir_all(links.join("jdk")).unwrap();
        std::os::unix::fs::symlink("/gone", links.join("jdk/11")).unwrap();
        assert_eq!(
            gradle_env(Some(data), &jdks, None),
            [
                (
                    GRADLE_INSTALLATIONS_ENV.to_owned(),
                    "/d/runtimes/jdk/25/jdk-25,/d/runtimes/jdk/17/jdk-17".to_owned()
                ),
                (JABBA_HOME.to_owned(), links.display().to_string()),
            ]
        );
        let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(links.join("jdk"))
            .unwrap()
            .flatten()
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read_link(e.path()).unwrap(),
                )
            })
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                ("17".to_owned(), PathBuf::from("/d/runtimes/jdk/17/jdk-17")),
                ("25".to_owned(), PathBuf::from("/d/runtimes/jdk/25/jdk-25")),
            ]
        );
        // The user's own jabba stays theirs.
        let env = gradle_env(
            Some(data),
            &jdks,
            Some(std::ffi::OsStr::new("/home/u/.jabba")),
        );
        assert_eq!(env.len(), 1, "{env:?}");
    }

    #[test]
    fn maven_is_needed_without_a_wrapper_or_mvn() {
        let d = tempfile::tempdir().unwrap();
        let empty = d.path().join("empty-path");
        std::fs::create_dir_all(&empty).unwrap();
        let path = Some(empty.as_os_str());
        assert!(!needs_maven(d.path(), path), "not a Maven project");
        std::fs::write(d.path().join("pom.xml"), "<project/>").unwrap();
        assert!(needs_maven(d.path(), path));
        std::fs::write(d.path().join("mvnw"), "").unwrap();
        assert!(!needs_maven(d.path(), path), "the project's wrapper");
    }
}
