// SPDX-License-Identifier: Apache-2.0

//! Mixed Java and Kotlin in one Maven or Gradle project (#83, ADR 0041's
//! option B\*; Gradle: #1003, ADR 0058): JDT LS serves `.java` and
//! kotlin-lsp `.kt` (routed per file by their document filters), and Coqo
//! glues the two together.
//!
//! - **JDT LS sees Kotlin as classes.** JDT LS never reads the Kotlin
//!   compiler's output in `target/classes` (it is its own output folder).
//!   So Coqo copies the classes that carry `kotlin.Metadata` into
//!   `target/coqo-kotlin-classes/` (tests: `target/coqo-kotlin-test-classes/`)
//!   and adds those folders to each Kotlin module's `.classpath` as an
//!   exported library ([`with_kotlin_entries`]). m2e keeps the entries when
//!   it updates the project from the pom (ADR 0041). JDT LS then resolves
//!   every Kotlin type and member: no false "cannot be resolved" errors.
//!   This runs when JDT LS says it is ready ([`Mixed::ready`]), after m2e's
//!   import wrote `.classpath`; a module never compiled is compiled first.
//! - **No `.classpath` names a folder JDT LS can't see** (#819): that is a
//!   "missing required library" build path error on the module, and "not
//!   built" on every module that needs it. So the folders are made and
//!   announced before the compile and before any entry names them; an
//!   entry whose folder can't be made goes; and before JDT LS starts
//!   ([`repair`]), the folders a `.classpath` already names are made again
//!   (`mvn clean` removes them with `target/`, and the entries stay). What
//!   the glue can't do is said once on the Java row ([`NOT_VISIBLE`]).
//! - **Gradle** (ADR 0058). The Kotlin Gradle plugin writes only Kotlin's
//!   classes to `build/classes/kotlin/{main,test}`, so JDT LS reads them
//!   there: no copy. Its Gradle import (Buildship) rebuilds the classpath
//!   from Gradle's Eclipse model on every sync and keeps no `.classpath`
//!   edit, so Coqo hands it an init script ([`GRADLE_INIT_SCRIPT`], through
//!   `java.import.gradle.arguments`) that adds those folders to each Kotlin
//!   JVM project's model. The script lives in Coqo's data folder: nothing
//!   is written into the project or `~/.gradle`. A workspace an older Coqo
//!   imported without it is imported again once
//!   ([`java::fresh_gradle_import`]). The glue compiles with `gradlew`
//!   (`compileKotlin`, every project, offline first) when JDT LS is ready
//!   and a project was never compiled, and on save, then tells JDT LS which
//!   class files changed.
//! - **Compile on save.** Saving a `.kt` file while JDT LS runs compiles
//!   its module and the modules it needs (`mvnw -q -o compile -pl <m> -am`,
//!   `test-compile` for a test source), copies the Kotlin classes again and
//!   tells JDT LS which class files changed. Saves during a compile are
//!   folded into one more compile after it.
//! - **Stitching** ([`Mixed::after`]), for definition, declaration, type
//!   definition, implementation and references:
//!   - *Class file to source.* A JDT LS result in a Kotlin class
//!     (`jdt://…/coqo-kotlin-classes/…/DiscountService.class`) becomes the
//!     Kotlin declaration: the class file's `SourceFile` attribute names the
//!     `.kt` file (file facades and companions included), and the member
//!     under the cursor is found in it by name, with Java's accessor names
//!     mapped back (`getQuantity` → `quantity`).
//!   - *Not compiled yet.* When JDT LS finds nothing for a Java position
//!     (a Kotlin function added since the last compile), kotlin-lsp's
//!     declarations of that name are asked for their references; the one
//!     whose references include the position is the definition.
//!   - *The other language's references.* From Java, the declaration's
//!     Kotlin uses come from kotlin-lsp: at the Kotlin declaration itself,
//!     or, for a Java declaration, at a Kotlin use of it that kotlin-lsp
//!     resolves to that declaration. From Kotlin, a Java declaration's uses
//!     come from JDT LS. JDT LS's own references in Kotlin class files are
//!     left out (#1074): a class file names no place in the Kotlin source,
//!     and kotlin-lsp lists those uses where they are.
//!   - *Kotlin implementations of Java types and methods,* which JDT LS
//!     cannot see before a compile, come from kotlin-lsp in the same way,
//!     and a Java method's Kotlin overrides from those implementations.
//!   - Every addition is checked by the server of its own language, so
//!     nothing is a guess by text; text only finds the candidates.
//! - Coqo never patches either server: settings, two class folders, the
//!   `.classpath` entries, and request routing.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use coqo_protocol::methods::lsp::{Location, NavResult, Pos, Target, TextRange};
use coqo_protocol::methods::workspace::RootId;

use super::{intellij, java, jdk, kotlin};
use crate::convert::{file_uri, target};
use crate::hook::{HookFuture, NavRoute, RequestHook};
use crate::manager::{DocRef, FileChange, LspManager};

/// The Kotlin classes of `target/classes`, as JDT LS's library.
pub const KOTLIN_CLASSES: &str = "target/coqo-kotlin-classes";
/// The Kotlin classes of `target/test-classes`, as JDT LS's test library.
pub const KOTLIN_TEST_CLASSES: &str = "target/coqo-kotlin-test-classes";

/// How long one Maven compile may take.
const COMPILE_TIMEOUT: Duration = Duration::from_secs(300);
/// Kotlin uses of a Java declaration checked with kotlin-lsp, at most.
const SITES_CHECKED: usize = 24;
/// kotlin-lsp declarations asked for their references, at most.
const REVERSE_CANDIDATES: usize = 8;

// ---- class files ------------------------------------------------------------------

/// What Coqo needs to know about a class file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassInfo {
    /// Its `SourceFile` attribute (`DiscountService.kt`).
    pub source_file: Option<String>,
    /// It carries `kotlin.Metadata`: the Kotlin compiler wrote it.
    pub kotlin: bool,
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
    ])))
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    let v = u32::from_be_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
        *b.get(at + 2)?,
        *b.get(at + 3)?,
    ]);
    usize::try_from(v).ok()
}

/// Skip `n` members (fields or methods) or attributes from `at`.
fn skip_attributes(b: &[u8], mut at: usize) -> Option<usize> {
    let n = u16_at(b, at)?;
    at += 2;
    for _ in 0..n {
        at += 6 + u32_at(b, at + 2)?;
    }
    Some(at)
}

/// Read a class file's `SourceFile` and whether it is Kotlin's. `None` for
/// bytes that are not a class file.
pub fn class_info(b: &[u8]) -> Option<ClassInfo> {
    if b.get(..4)? != [0xCA, 0xFE, 0xBA, 0xBE] {
        return None;
    }
    let count = u16_at(b, 8)?;
    let mut utf8: HashMap<usize, &[u8]> = HashMap::new();
    let mut at = 10;
    let mut i = 1;
    while i < count {
        let tag = *b.get(at)?;
        at += 1;
        match tag {
            1 => {
                let len = u16_at(b, at)?;
                utf8.insert(i, b.get(at + 2..at + 2 + len)?);
                at += 2 + len;
            }
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => at += 4,
            5 | 6 => {
                at += 8;
                i += 1;
            }
            7 | 8 | 16 | 19 | 20 => at += 2,
            15 => at += 3,
            _ => return None,
        }
        i += 1;
    }
    let kotlin = utf8.values().any(|s| *s == b"Lkotlin/Metadata;");
    // access, this, super, interfaces
    at += 6;
    at += 2 + 2 * u16_at(b, at)?;
    for _ in 0..2 {
        // fields, then methods
        let n = u16_at(b, at)?;
        at += 2;
        for _ in 0..n {
            at = skip_attributes(b, at + 6)?;
        }
    }
    let n = u16_at(b, at)?;
    at += 2;
    let mut source_file = None;
    for _ in 0..n {
        let name = utf8.get(&u16_at(b, at)?).copied();
        let len = u32_at(b, at + 2)?;
        if name == Some(b"SourceFile".as_slice()) && len == 2 {
            source_file = utf8
                .get(&u16_at(b, at + 6)?)
                .and_then(|s| std::str::from_utf8(s).ok())
                .map(str::to_owned);
        }
        at += 6 + len;
    }
    Some(ClassInfo {
        source_file,
        kotlin,
    })
}

// ---- the classpath glue ---------------------------------------------------------------

/// Folders a walk for modules and sources never enters.
fn skipped(name: &str) -> bool {
    matches!(
        name,
        "target" | "build" | "out" | "bin" | "node_modules" | ".git" | ".gradle" | ".idea"
    ) || name.starts_with('.')
}

/// The Maven modules under `root` (folders with a `pom.xml`, `root`
/// first) that have Kotlin sources. Blocking.
pub fn kotlin_modules(root: &Path) -> Vec<PathBuf> {
    maven_modules(root, &has_kotlin)
}

/// The Maven modules under `root` (folders with a `pom.xml`, `root`
/// first) for which `keep` holds. Blocking.
fn maven_modules(root: &Path, keep: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    modules_with(root, &|d| d.join("pom.xml").is_file(), keep)
}

type Test<'a> = &'a dyn Fn(&Path) -> bool;

/// The folders under `root` (`root` first, six levels down) that are
/// modules (`is_module`) for which `keep` holds. Blocking.
fn modules_with(root: &Path, is_module: Test<'_>, keep: Test<'_>) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, is_module: Test<'_>, keep: Test<'_>, out: &mut Vec<PathBuf>) {
        if is_module(dir) && keep(dir) {
            out.push(dir.to_path_buf());
        }
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| !skipped(n) && n != "src")
            })
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            walk(&d, depth - 1, is_module, keep, out);
        }
    }
    let mut out = Vec::new();
    walk(root, 6, is_module, keep, &mut out);
    out
}

/// Whether module `dir` has a Kotlin source under `src`.
fn has_kotlin(dir: &Path) -> bool {
    let src = dir.join("src");
    ["main/kotlin", "test/kotlin"]
        .iter()
        .any(|k| src.join(k).is_dir())
        || !files_with(&src, "kt", 1).is_empty()
}

/// Up to `limit` files with extension `ext` under `dir`, without build
/// output. Blocking.
fn files_with(dir: &Path, ext: &str, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                if e.file_name().to_str().is_some_and(|n| !skipped(n)) {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|x| x == ext) {
                out.push(p);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

/// The `.classpath` entry of each Kotlin class folder.
fn entry(folder: &str, test: bool) -> String {
    if test {
        format!(
            "<classpathentry kind=\"lib\" path=\"{folder}\">\n\t\t<attributes>\n\t\t\t\
             <attribute name=\"test\" value=\"true\"/>\n\t\t</attributes>\n\t</classpathentry>"
        )
    } else {
        format!("<classpathentry exported=\"true\" kind=\"lib\" path=\"{folder}\"/>")
    }
}

/// What the Kotlin class folders' paths start with.
pub const FOLDER_PREFIX: &str = "target/coqo-kotlin-";

/// Coqo's Kotlin class folders, and whether each is the tests'.
const FOLDERS: [(&str, bool); 2] = [(KOTLIN_CLASSES, false), (KOTLIN_TEST_CLASSES, true)];

/// What the Java row says when the glue can't work (#819), before why.
pub const NOT_VISIBLE: &str = "Kotlin classes not visible to Java";

/// `xml` (a module's `.classpath`) with the Kotlin class folders as
/// libraries, before the output entry; `None` when they are there already.
pub fn with_kotlin_entries(xml: &str) -> Option<String> {
    kotlin_entries(xml, [true, true], true)
}

/// `xml` (a module's `.classpath`) naming only the Kotlin class folders
/// that are there (`present`, in [`FOLDERS`]' order): the entry of one
/// that is not goes, and, when `add`, one that is gets an entry before the
/// output entry. A `.classpath` that names a folder JDT LS can't see is a
/// build path error ("missing required library") on the module and on every
/// module that needs it (#819). `None` when nothing changes.
pub fn kotlin_entries(xml: &str, present: [bool; 2], add: bool) -> Option<String> {
    let mut out = xml.to_owned();
    let mut changed = false;
    for ((folder, test), there) in FOLDERS.into_iter().zip(present) {
        let named = out.contains(&format!("path=\"{folder}\""));
        if named && !there {
            out = without_entry(&out, folder)?;
            changed = true;
        } else if !named && there && add {
            let at = out
                .find("<classpathentry kind=\"output\"")
                .or_else(|| out.rfind("</classpath>"))?;
            out.insert_str(at, &format!("{}\n\t", entry(folder, test)));
            changed = true;
        }
    }
    changed.then_some(out)
}

/// `xml` without the `<classpathentry>` of `path` (and the blank after it);
/// `None` when its end is not found.
fn without_entry(xml: &str, path: &str) -> Option<String> {
    let at = xml.find(&format!("path=\"{path}\""))?;
    let start = xml[..at].rfind("<classpathentry")?;
    let open_end = start + xml[start..].find('>')?;
    let end = if xml[..open_end].ends_with('/') {
        open_end + 1
    } else {
        let close = "</classpathentry>";
        open_end + xml[open_end..].find(close)? + close.len()
    };
    let rest = &xml[end..];
    let blank = rest.len() - rest.trim_start().len();
    Some(format!("{}{}", &xml[..start], &rest[blank..]))
}

/// Whether `module`'s `.classpath` names a Kotlin class folder.
fn names_folders(module: &Path) -> bool {
    std::fs::read_to_string(module.join(".classpath"))
        .is_ok_and(|xml| FOLDERS.iter().any(|(f, _)| xml.contains(f)))
}

/// `module` relative to `root`, for what the row says.
fn rel(module: &Path, root: &Path) -> String {
    match module.strip_prefix(root) {
        Ok(p) if !p.as_os_str().is_empty() => {
            p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")
        }
        _ => module
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
    }
}

/// What making the class folders of a module did.
#[derive(Debug, Default)]
struct Folders {
    /// Which of [`FOLDERS`] are there now.
    present: [bool; 2],
    /// The folders created, to announce to JDT LS.
    created: Vec<(PathBuf, FileChange)>,
    /// The ones that could not be made, and why.
    failed: Vec<String>,
}

/// Create `module`'s Kotlin class folders (`mvn clean` removes them with
/// `target/`). Blocking.
fn ensure_folders(module: &Path) -> Folders {
    let mut out = Folders::default();
    for (i, (f, _)) in FOLDERS.iter().enumerate() {
        let dir = module.join(f);
        if dir.is_dir() {
            out.present[i] = true;
            continue;
        }
        match std::fs::create_dir_all(&dir) {
            Ok(()) => {
                out.present[i] = true;
                out.created.push((dir, FileChange::Created));
            }
            Err(e) => out.failed.push(format!("can't create {f} ({e})")),
        }
    }
    out
}

/// Make `module`'s `.classpath` name the Kotlin class folders that are
/// there (`present`) and no other ([`kotlin_entries`]); the file, when it
/// changed, or why it could not be written. A module without a
/// `.classpath` (JDT LS has not imported it) is left alone. Blocking.
///
/// Only once JDT LS knows the folders: a `.classpath` naming a folder it has
/// never seen is a build path error until the project is imported again.
fn ensure_entries(module: &Path, present: [bool; 2], add: bool) -> Result<Option<PathBuf>, String> {
    let path = module.join(".classpath");
    let Ok(xml) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    let Some(new) = kotlin_entries(&xml, present, add) else {
        return Ok(None);
    };
    std::fs::write(&path, new).map_err(|e| format!("can't write .classpath ({e})"))?;
    Ok(Some(path))
}

/// Before JDT LS starts (#819): each module under `root` whose
/// `.classpath` names the Kotlin class folders gets back the ones that are
/// gone (`mvn clean` removed `target/` while the entries stayed), so JDT
/// LS's import never finds a library missing; a folder that can't be made
/// loses its entry instead. What could not be done, by module. Blocking.
pub fn repair(root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    for module in maven_modules(root, &names_folders) {
        let folders = ensure_folders(&module);
        let name = rel(&module, root);
        problems.extend(folders.failed.iter().map(|f| format!("{name}: {f}")));
        match ensure_entries(&module, folders.present, false) {
            Ok(_) => {}
            Err(e) => problems.push(format!("{name}: {e}")),
        }
        if !folders.created.is_empty() {
            tracing::info!(module = %module.display(), "Kotlin class folders made again before JDT LS starts");
        }
    }
    problems
}

/// The Kotlin classes seen before, by class file: its modification time,
/// length, and whether it is Kotlin's. Saves reading every Java class again
/// on each compile.
type Seen = HashMap<PathBuf, (SystemTime, u64, bool)>;

/// Copy the Kotlin compiler's classes of `module` into the Kotlin class
/// folders, and remove the ones that are gone. The class files that
/// changed. Blocking.
fn sync_classes(module: &Path, seen: &mut Seen) -> Vec<(PathBuf, FileChange)> {
    let mut changes = Vec::new();
    for (from, to) in [
        ("target/classes", KOTLIN_CLASSES),
        ("target/test-classes", KOTLIN_TEST_CLASSES),
    ] {
        let (from, to) = (module.join(from), module.join(to));
        let mut kept = HashSet::new();
        for class in files_with_all(&from, "class") {
            let Ok(meta) = std::fs::metadata(&class) else {
                continue;
            };
            let stamp = (
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                meta.len(),
            );
            let known = seen
                .get(&class)
                .filter(|(m, l, _)| (*m, *l) == stamp)
                .map(|(_, _, k)| *k);
            let (kotlin, bytes) = match known {
                Some(false) => continue,
                Some(true) => (true, None),
                None => {
                    let Ok(bytes) = std::fs::read(&class) else {
                        continue;
                    };
                    let kotlin = class_info(&bytes).is_some_and(|i| i.kotlin);
                    seen.insert(class.clone(), (stamp.0, stamp.1, kotlin));
                    (kotlin, Some(bytes))
                }
            };
            if !kotlin {
                continue;
            }
            let Ok(rel) = class.strip_prefix(&from) else {
                continue;
            };
            let dest = to.join(rel);
            kept.insert(dest.clone());
            let bytes = match bytes {
                Some(b) => b,
                // Known and unchanged: copied before, unless the copy went.
                None if dest.is_file() => continue,
                None => match std::fs::read(&class) {
                    Ok(b) => b,
                    Err(_) => continue,
                },
            };
            let old = std::fs::read(&dest).ok();
            if old.as_deref() == Some(bytes.as_slice()) {
                continue;
            }
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::write(&dest, &bytes).is_ok() {
                let change = if old.is_some() {
                    FileChange::Changed
                } else {
                    FileChange::Created
                };
                changes.push((dest, change));
            }
        }
        for old in files_with_all(&to, "class") {
            if !kept.contains(&old) && std::fs::remove_file(&old).is_ok() {
                changes.push((old, FileChange::Deleted));
            }
        }
    }
    changes
}

/// Every file with extension `ext` under `dir` (a build output folder).
fn files_with_all(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == ext) {
                out.push(p);
            }
        }
    }
    out
}

/// Whether `module` has Kotlin classes in `target/classes` or, for a
/// module with Kotlin only in its tests, `target/test-classes` (it was
/// compiled).
fn compiled(module: &Path) -> bool {
    ["target/classes", "target/test-classes"].iter().any(|out| {
        files_with_all(&module.join(out), "class").iter().any(|c| {
            std::fs::read(c)
                .ok()
                .and_then(|b| class_info(&b))
                .is_some_and(|i| i.kotlin)
        })
    })
}

// ---- compile on save ---------------------------------------------------------------------

/// The Maven module of `file`: the nearest folder above it with a
/// `pom.xml`, within `root`.
pub fn maven_module(file: &Path, root: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root))
        .find(|d| d.join("pom.xml").is_file())
        .map(Path::to_path_buf)
}

/// The Maven module or Gradle project of `file`: the nearest folder above
/// it with a `pom.xml` or a Gradle build script, within `root`.
pub fn build_module(file: &Path, root: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root))
        .find(|d| d.join("pom.xml").is_file() || is_gradle_project(d))
        .map(Path::to_path_buf)
}

/// Whether `file` is a test source (`src/test/…`).
fn is_test(file: &Path, module: &Path) -> bool {
    file.strip_prefix(module)
        .is_ok_and(|rel| rel.starts_with("src/test"))
}

/// The Maven to run in `root`: the project's wrapper, else `mvn` on `PATH`.
fn maven(root: &Path) -> Option<PathBuf> {
    let wrapper = root.join(if cfg!(windows) { "mvnw.cmd" } else { "mvnw" });
    if wrapper.is_file() {
        return Some(wrapper);
    }
    which::which("mvn").ok()
}

/// Maven's arguments to compile `modules` (relative to `root`; none: every
/// module) and what they need, offline unless `online`.
///
/// - Only Kotlin is compiled (`maven.main.skip`): JDT LS compiles the main
///   Java sources into `target/classes` itself, which is what Kotlin in
///   other modules reads. It also needs no JDK: the Kotlin compiler runs on
///   any Java runtime, so a machine with only a JRE still gets Kotlin
///   classes.
/// - `-fn`: a module that fails (a test's `javac` without a JDK, a Kotlin
///   error mid-edit) doesn't stop the modules after it.
/// - The Kotlin compiler is incremental (`target/kotlin-ic`).
pub fn compile_args(modules: &[String], test: bool, online: bool) -> Vec<String> {
    let mut args: Vec<String> = vec!["-q".into(), "-B".into(), "-fn".into()];
    if !online {
        args.push("-o".into());
    }
    args.push("-Dmaven.main.skip=true".into());
    args.push("-Dkotlin.compiler.incremental=true".into());
    args.push(if test { "test-compile" } else { "compile" }.into());
    let modules: Vec<&String> = modules.iter().filter(|m| !m.is_empty()).collect();
    if !modules.is_empty() {
        args.push("-pl".into());
        args.push(
            modules
                .iter()
                .map(|m| m.as_str())
                .collect::<Vec<_>>()
                .join(","),
        );
        args.push("-am".into());
    }
    args
}

/// The JDK Maven and Gradle build with: `JAVA_HOME`, else the project JDK
/// Coqo finds for kotlin-lsp's import, the ones it installed under
/// `data_dir` (#687) included: a JDK, with `javac`, as Gradle compiles the
/// Java that Kotlin needs. Blocking.
fn build_java_home(data_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("JAVA_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(home));
    }
    intellij::project_jdk(None, &java::machine_jdks(&[], data_dir)).map(|j| j.home)
}

/// What a build runs with: `JAVA_HOME` ([`build_java_home`]) and, for
/// Gradle, the JDKs Coqo installed as toolchains, as JDT LS's import has
/// them ([`jdk::gradle_env`]). Blocking.
fn build_env(data_dir: Option<&Path>, gradle: bool) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = build_java_home(data_dir)
        .map(|h| ("JAVA_HOME".to_owned(), h.display().to_string()))
        .into_iter()
        .collect();
    if gradle {
        env.extend(jdk::gradle_env(
            data_dir,
            &jdk::in_use(data_dir),
            std::env::var_os(jdk::JABBA_HOME).as_deref(),
        ));
    }
    env
}

/// Run Maven or Gradle in `root` with `args` and `env`: whether it worked,
/// and its last lines.
async fn run_build(
    program: &Path,
    root: &Path,
    args: &[String],
    env: &[(String, String)],
) -> (bool, String) {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    cmd.envs(env.iter().map(|(k, v)| (k, v)));
    match tokio::time::timeout(COMPILE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let tail: Vec<&str> = text.lines().rev().take(12).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            (out.status.success(), tail.join("\n"))
        }
        Ok(Err(e)) => (false, format!("cannot run {}: {e}", program.display())),
        Err(_) => (false, format!("no result within {COMPILE_TIMEOUT:?}")),
    }
}

/// Compile `modules` of `root` (offline first, online if offline lacks
/// something): whether it worked.
async fn compile(root: &Path, modules: &[String], test: bool, data_dir: Option<PathBuf>) -> bool {
    let Some(mvn) = maven(root) else {
        tracing::debug!(root = %root.display(), "no Maven to compile Kotlin with");
        return false;
    };
    let env = tokio::task::spawn_blocking(move || build_env(data_dir.as_deref(), false))
        .await
        .unwrap_or_default();
    let t0 = Instant::now();
    let (mut ok, mut said) = run_build(&mvn, root, &compile_args(modules, test, false), &env).await;
    if said.contains("offline") {
        (ok, said) = run_build(&mvn, root, &compile_args(modules, test, true), &env).await;
    }
    tracing::info!(
        root = %root.display(),
        ?modules,
        test,
        ok,
        took_ms = t0.elapsed().as_millis() as u64,
        "Kotlin compile for JDT LS"
    );
    if !ok {
        tracing::info!(root = %root.display(), output = %said, "the Kotlin compile failed");
    }
    ok
}

// ---- Gradle (#1003) ------------------------------------------------------------------

/// The Kotlin Gradle plugin's class folders of a project, and whether each
/// is the tests'. It writes only Kotlin's classes there (`javac`'s go to
/// `build/classes/java`), so JDT LS reads them where they are: no copy.
pub const GRADLE_FOLDERS: [(&str, bool); 2] = [
    ("build/classes/kotlin/main", false),
    ("build/classes/kotlin/test", true),
];

/// The file name of [`GRADLE_INIT_SCRIPT`] in JDT LS's state folder.
pub const GRADLE_INIT_SCRIPT_FILE: &str = "coqo-kotlin-classes.gradle";

/// The init script JDT LS's Gradle import runs (`java.import.gradle.arguments`):
/// each Kotlin JVM project's [`GRADLE_FOLDERS`] become libraries of its
/// Eclipse classpath (main exported, so the projects that need it see it
/// too; test with the `test` attribute). Buildship builds the classpath
/// from that model on every import, so the entries survive a re-import,
/// and nothing is written into the project or `~/.gradle`. Only JDT LS's
/// import runs it: a build from the terminal never sees it.
pub const GRADLE_INIT_SCRIPT: &str = r#"// Written by Coqo (#1003): JDT LS's Gradle import sees each Kotlin JVM
// project's classes, so Java that uses Kotlin resolves. Only JDT LS's import
// runs it; it changes no build.
allprojects { p ->
    p.plugins.withId('org.jetbrains.kotlin.jvm') {
        p.apply plugin: 'eclipse'
        p.eclipse.classpath.file.whenMerged { cp ->
            [['build/classes/kotlin/main', false], ['build/classes/kotlin/test', true]].each { path, test ->
                def dir = p.file(path)
                dir.mkdirs()
                def lib = new org.gradle.plugins.ide.eclipse.model.Library(cp.fileReference(dir))
                if (test) {
                    lib.entryAttributes['test'] = 'true'
                } else {
                    lib.exported = true
                }
                cp.entries.add(lib)
            }
        }
    }
}
"#;

/// [`GRADLE_INIT_SCRIPT`] in `folder`, written when it is not there or
/// differs: its path. Blocking.
pub fn gradle_init_script(folder: &Path) -> Result<PathBuf, String> {
    let path = folder.join(GRADLE_INIT_SCRIPT_FILE);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(GRADLE_INIT_SCRIPT) {
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::write(&path, GRADLE_INIT_SCRIPT))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(path)
}

/// Whether `dir` has a Gradle build script.
fn is_gradle_project(dir: &Path) -> bool {
    ["build.gradle.kts", "build.gradle"]
        .iter()
        .any(|f| dir.join(f).is_file())
}

/// The Gradle projects under `root` (folders with a build script, `root`
/// first) that have Kotlin sources. Blocking.
pub fn gradle_kotlin_modules(root: &Path) -> Vec<PathBuf> {
    modules_with(root, &is_gradle_project, &has_kotlin)
}

/// Whether Gradle `module` has Kotlin classes (it was compiled).
fn gradle_compiled(module: &Path) -> bool {
    GRADLE_FOLDERS
        .iter()
        .any(|(f, _)| !files_with_all(&module.join(f), "class").is_empty())
}

/// The class files of `modules`' [`GRADLE_FOLDERS`], with their
/// modification time and length. Blocking.
fn gradle_classes(modules: &[PathBuf]) -> Seen {
    let mut out = Seen::new();
    for m in modules {
        for (f, _) in GRADLE_FOLDERS {
            for class in files_with_all(&m.join(f), "class") {
                if let Ok(meta) = std::fs::metadata(&class) {
                    let at = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    out.insert(class, (at, meta.len(), true));
                }
            }
        }
    }
    out
}

/// What changed from `before` to `now`, as JDT LS hears it.
fn class_changes(before: &Seen, now: &Seen) -> Vec<(PathBuf, FileChange)> {
    let mut out: Vec<(PathBuf, FileChange)> = now
        .iter()
        .filter_map(|(p, stamp)| match before.get(p) {
            None => Some((p.clone(), FileChange::Created)),
            Some(old) if old != stamp => Some((p.clone(), FileChange::Changed)),
            Some(_) => None,
        })
        .collect();
    out.extend(
        before
            .keys()
            .filter(|p| !now.contains_key(*p))
            .map(|p| (p.clone(), FileChange::Deleted)),
    );
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The Gradle to run in `root`: the project's wrapper, else `gradle` on
/// `PATH`.
fn gradle(root: &Path) -> Option<PathBuf> {
    let wrapper = root.join(if cfg!(windows) {
        "gradlew.bat"
    } else {
        "gradlew"
    });
    if wrapper.is_file() {
        return Some(wrapper);
    }
    which::which("gradle").ok()
}

/// Gradle's arguments to compile the Kotlin of every project (tests too
/// when `test`), offline unless `online`.
///
/// - Every project, by task name: Gradle's up-to-date checks skip the
///   ones nothing changed in, and a project's path need not match its
///   folder.
/// - `--continue`: a project that fails (a Kotlin error mid-edit) doesn't
///   stop the others.
pub fn gradle_compile_args(test: bool, online: bool) -> Vec<String> {
    let mut args: Vec<String> = vec!["-q".into(), "--console=plain".into(), "--continue".into()];
    if !online {
        args.push("--offline".into());
    }
    args.push("compileKotlin".into());
    if test {
        args.push("compileTestKotlin".into());
    }
    args
}

/// Compile the Kotlin of Gradle project `root` (offline first, online if
/// offline lacks something): whether it worked.
async fn compile_gradle(root: &Path, test: bool, data_dir: Option<PathBuf>) -> bool {
    let Some(program) = gradle(root) else {
        tracing::debug!(root = %root.display(), "no Gradle to compile Kotlin with");
        return false;
    };
    let env = tokio::task::spawn_blocking(move || build_env(data_dir.as_deref(), true))
        .await
        .unwrap_or_default();
    let t0 = Instant::now();
    let (mut ok, mut said) =
        run_build(&program, root, &gradle_compile_args(test, false), &env).await;
    if said.contains("offline") {
        (ok, said) = run_build(&program, root, &gradle_compile_args(test, true), &env).await;
    }
    tracing::info!(
        root = %root.display(),
        test,
        ok,
        took_ms = t0.elapsed().as_millis() as u64,
        "Kotlin compile (Gradle) for JDT LS"
    );
    if !ok {
        tracing::info!(root = %root.display(), output = %said, "the Kotlin compile failed");
    }
    ok
}

/// One pass of the glue over the Gradle `kotlin` projects of `root`: the
/// class folders are made (`gradle clean` removes them) and announced; on
/// the `first` pass, if a project was never compiled, every project is
/// (tests included); else, after a save (`saved`), again; then JDT LS hears
/// which class files changed since `seen` (on the first pass: since before
/// the compile, what its import read).
#[allow(clippy::too_many_arguments)]
async fn gradle_pass(
    mgr: &Arc<LspManager>,
    workspace: &str,
    root: &Path,
    kotlin: &[PathBuf],
    first: bool,
    saved: bool,
    test: bool,
    seen: Seen,
) -> Pass {
    let (mods, r) = (kotlin.to_vec(), root.to_path_buf());
    let (created, problems, never, before) = tokio::task::spawn_blocking(move || {
        let mut created = Vec::new();
        let mut problems = Vec::new();
        for m in &mods {
            for (f, _) in GRADLE_FOLDERS {
                let dir = m.join(f);
                if dir.is_dir() {
                    continue;
                }
                match std::fs::create_dir_all(&dir) {
                    Ok(()) => created.push((dir, FileChange::Created)),
                    Err(e) => problems.push(format!("{}: can't create {f} ({e})", rel(m, &r))),
                }
            }
        }
        let never = first && mods.iter().any(|m| !gradle_compiled(m));
        let before = if first { gradle_classes(&mods) } else { seen };
        (created, problems, never, before)
    })
    .await
    .unwrap_or_default();
    mgr.notify_changed(workspace, java::ID, root, &created);
    let mut changed = created.len();

    let asked = if never {
        compile_gradle(root, true, mgr.data_dir().map(Path::to_path_buf)).await;
        true
    } else if saved {
        compile_gradle(root, test, mgr.data_dir().map(Path::to_path_buf)).await;
        true
    } else {
        false
    };

    let (mods, r) = (kotlin.to_vec(), root.to_path_buf());
    let (changes, now, shown) = tokio::task::spawn_blocking(move || {
        let now = gradle_classes(&mods);
        let changes = class_changes(&before, &now);
        // (name, has Kotlin classes, has Kotlin sources)
        let shown: Vec<(String, bool, bool)> = mods
            .iter()
            .map(|m| {
                let sources = !files_with(&m.join("src"), "kt", 1).is_empty();
                (rel(m, &r), gradle_compiled(m), sources)
            })
            .collect();
        (changes, now, shown)
    })
    .await
    .unwrap_or_default();
    mgr.notify_changed(workspace, java::ID, root, &changes);
    changed += changes.len();
    for p in &problems {
        tracing::warn!(root = %root.display(), problem = %p, "the Kotlin classes can't reach JDT LS");
    }
    // Every project is compiled, so one with Kotlin sources and still no
    // Kotlin classes after it is one that failed.
    let uncompiled = shown
        .iter()
        .filter(|(_, v, sources)| asked && !v && *sources)
        .map(|(name, _, _)| name.clone())
        .collect();
    let visible = shown
        .into_iter()
        .filter(|(_, v, _)| *v)
        .map(|(name, _, _)| name)
        .collect();
    Pass {
        seen: now,
        changed,
        problems,
        uncompiled,
        visible,
    }
}

// ---- names ------------------------------------------------------------------------------

/// Whether `c` can be in a Java or Kotlin identifier.
fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier at `col` (a UTF-8 offset) of `line`, if any.
pub fn ident_at(line: &str, col: usize) -> Option<&str> {
    let col = col.min(line.len());
    let start = line[..col]
        .char_indices()
        .rev()
        .take_while(|(_, c)| ident_char(*c))
        .last()
        .map_or(col, |(i, _)| i);
    let end = line[col..]
        .char_indices()
        .find(|(_, c)| !ident_char(*c))
        .map_or(line.len(), |(i, _)| col + i);
    (start < end).then(|| &line[start..end])
}

fn decapitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The Kotlin names a Java name may stand for: itself, and for an accessor
/// (`getQuantity`, `setQuantity`, `isApproved`) the property (`quantity`;
/// an `is` property keeps its name). All-caps properties keep their case
/// (`getURL` → `URL`).
pub fn kotlin_names(java: &str) -> Vec<String> {
    let mut out = vec![java.to_owned()];
    for prefix in ["get", "set"] {
        if let Some(rest) = java.strip_prefix(prefix)
            && rest.chars().next().is_some_and(char::is_uppercase)
        {
            out.push(decapitalize(rest));
            out.push(rest.to_owned());
        }
    }
    out.dedup();
    out
}

/// Java's names of a Kotlin property or function (`quantity` →
/// `getQuantity`, `setQuantity`): what to look for in Java text.
fn java_names(name: &str) -> Vec<String> {
    let mut out = vec![name.to_owned()];
    let mut c = name.chars();
    if let Some(f) = c.next()
        && f.is_lowercase()
        && !name.starts_with("is")
    {
        let cap: String = f.to_uppercase().chain(c).collect();
        out.push(format!("get{cap}"));
        out.push(format!("set{cap}"));
    }
    out
}

/// Keywords that declare a name in Kotlin.
const DECLARES: &[&str] = &[
    "fun",
    "val",
    "var",
    "class",
    "interface",
    "object",
    "typealias",
];

/// The declarations in Kotlin `text`: (keyword, name, line, name's UTF-8
/// column), in order. Text only: comments and strings are skipped roughly
/// (a line comment, and a block comment's lines that start with `*`).
pub fn kotlin_declarations(text: &str) -> Vec<(&'static str, String, u32, u32)> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        let trimmed = code.trim_start();
        if trimmed.starts_with('*') || trimmed.starts_with("/*") {
            continue;
        }
        let mut words = Vec::new();
        let mut i = 0;
        while i < code.len() {
            let rest = &code[i..];
            let c = rest.chars().next().unwrap_or(' ');
            if ident_char(c) || c == '`' {
                let len = rest
                    .char_indices()
                    .find(|(j, ch)| *j > 0 && !(ident_char(*ch) || (c == '`' && *ch != '`')))
                    .map_or(rest.len(), |(j, ch)| if ch == '`' { j + 1 } else { j });
                words.push((i, &code[i..i + len]));
                i += len;
            } else {
                i += c.len_utf8();
            }
        }
        for (k, (_, w)) in words.iter().enumerate() {
            let Some(kw) = DECLARES.iter().find(|d| *d == w) else {
                continue;
            };
            // After the keyword: type parameters, a receiver (`Foo.`,
            // `List<T>.`), then the name.
            let after = words[k].0 + w.len();
            let Some((col, name)) = declared_name(code, after) else {
                continue;
            };
            out.push((*kw, name, n as u32, col as u32));
        }
    }
    out
}

/// The name declared after a keyword ending at `from` in `code`, and its
/// column: skips `<…>` type parameters and a receiver type before a `.`.
fn declared_name(code: &str, from: usize) -> Option<(usize, String)> {
    let mut i = from;
    let b = code.as_bytes();
    let skip_ws = |i: &mut usize| {
        while *i < b.len() && (b[*i] == b' ' || b[*i] == b'\t') {
            *i += 1;
        }
    };
    let skip_generics = |i: &mut usize| {
        if *i < b.len() && b[*i] == b'<' {
            let mut depth = 0;
            while *i < b.len() {
                match b[*i] {
                    b'<' => depth += 1,
                    b'>' => {
                        depth -= 1;
                        if depth == 0 {
                            *i += 1;
                            return;
                        }
                    }
                    _ => {}
                }
                *i += 1;
            }
        }
    };
    skip_ws(&mut i);
    skip_generics(&mut i);
    skip_ws(&mut i);
    loop {
        let start = i;
        let name: String = if b.get(i) == Some(&b'`') {
            let end = code[i + 1..].find('`')? + i + 1;
            i = end + 1;
            code[start + 1..end].to_owned()
        } else {
            let len = code[i..]
                .char_indices()
                .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
                .map_or(code.len() - i, |(j, _)| j);
            if len == 0 {
                return None;
            }
            i += len;
            code[start..i].to_owned()
        };
        // A receiver type: `Foo.`, `Foo<T>.`, `Foo?.`.
        let mut j = i;
        skip_generics(&mut j);
        if b.get(j) == Some(&b'?') {
            j += 1;
        }
        if b.get(j) == Some(&b'.') {
            i = j + 1;
            continue;
        }
        let col = if b.get(start) == Some(&b'`') {
            start + 1
        } else {
            start
        };
        return Some((col, name));
    }
}

/// Where in Kotlin `text` `names` is declared: the first declaration of the
/// first name that has one, preferring declarations after a `companion
/// object` when `companion`. A type name matches only a class, interface,
/// object or type alias declaration, a member any.
pub fn find_declaration(
    text: &str,
    names: &[String],
    companion: bool,
) -> Option<(u32, u32, usize)> {
    let decls = kotlin_declarations(text);
    let companion_line = text
        .lines()
        .position(|l| l.contains("companion object"))
        .map(|n| n as u32);
    for name in names {
        let mut hits = decls.iter().filter(|(_, n, ..)| n == name);
        let pick = if companion && let Some(cl) = companion_line {
            hits.clone()
                .find(|(_, _, line, _)| *line >= cl)
                .or_else(|| hits.next())
        } else {
            hits.next()
        };
        if let Some((_, n, line, col)) = pick {
            return Some((*line, *col, n.len()));
        }
    }
    None
}

// ---- stitching ------------------------------------------------------------------------------

/// A file under a workspace root, absolute.
fn abs_path(roots: &[(RootId, PathBuf)], l: &Location) -> Option<PathBuf> {
    match &l.target {
        Target::Workspace { root, path } => roots
            .iter()
            .find(|(id, _)| id == root)
            .map(|(_, r)| r.join(path)),
        Target::External { path } => Some(PathBuf::from(path)),
        Target::Virtual { .. } => None,
    }
}

fn is_ext(p: &Path, ext: &str) -> bool {
    p.extension().is_some_and(|e| e == ext)
}

/// A location for `name` at `line`/`col` in `file`.
fn location_at(
    roots: &[(RootId, PathBuf)],
    file: &Path,
    line: u32,
    col: u32,
    len: usize,
    server: &str,
) -> Location {
    let uri = file_uri(file);
    let range = TextRange::new(Pos::new(line, col), Pos::new(line, col + len as u32));
    Location {
        target: target(&uri, roots, &[]),
        uri,
        range,
        selection: Some(range),
        origin: None,
        server: server.to_owned(),
    }
}

/// The text of `path`: the mirror's (unsaved edits included), else the
/// file's.
fn text_of(mgr: &LspManager, workspace: &str, path: &Path) -> Option<String> {
    mgr.doc_text(workspace, path)
        .or_else(|| std::fs::read_to_string(path).ok())
}

fn doc_ref(workspace: &str, path: &Path) -> DocRef {
    DocRef {
        workspace: workspace.to_owned(),
        path: path.to_path_buf(),
        rev: None,
    }
}

/// Add `more` to `out`, without places it already has (the same file and
/// start: two servers' ranges for one place can differ in length, and
/// their URIs for one file in spelling).
fn merge(out: &mut Vec<Location>, more: impl IntoIterator<Item = Location>) {
    for l in more {
        if !out
            .iter()
            .any(|o| (o.uri == l.uri || o.target == l.target) && o.range.start == l.range.start)
        {
            out.push(l);
        }
    }
}

/// Whether `l` is in `file` and covers `line`.
fn covers(roots: &[(RootId, PathBuf)], l: &Location, file: &Path, line: u32) -> bool {
    abs_path(roots, l).is_some_and(|p| p == file)
        && l.range.start.line <= line
        && line <= l.range.end.line.max(l.range.start.line)
}

/// How long [`modules_of`] keeps a root's modules.
const MODULES_FOR: Duration = Duration::from_secs(30);

/// [`kotlin_modules`] and [`gradle_kotlin_modules`] of `root`, kept for [`MODULES_FOR`]: a request maps
/// several results, and each needs them. Blocking.
fn modules_of(root: &Path) -> Vec<PathBuf> {
    type Kept = HashMap<PathBuf, (Instant, Vec<PathBuf>)>;
    static KEPT: std::sync::OnceLock<Mutex<Kept>> = std::sync::OnceLock::new();
    let kept = KEPT.get_or_init(Mutex::default);
    if let Some((at, m)) = kept.lock().unwrap_or_else(|e| e.into_inner()).get(root)
        && at.elapsed() < MODULES_FOR
    {
        return m.clone();
    }
    let mut m = kotlin_modules(root);
    m.extend(gradle_kotlin_modules(root));
    kept.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(root.to_path_buf(), (Instant::now(), m.clone()));
    m
}

/// The class file of `binary` (`com.acme.Foo`, `com.acme.Foo$Companion`)
/// in a Kotlin class folder of a module under `root`, and that module.
fn class_file(root: &Path, binary: &str) -> Option<(PathBuf, PathBuf)> {
    let rel = format!("{}.class", binary.replace('.', "/"));
    for module in modules_of(root) {
        let gradle = GRADLE_FOLDERS.iter().map(|(f, _)| *f);
        for folder in [KOTLIN_CLASSES, KOTLIN_TEST_CLASSES]
            .into_iter()
            .chain(gradle)
        {
            let p = module.join(folder).join(&rel);
            if p.is_file() {
                return Some((p, module));
            }
        }
    }
    None
}

/// The Kotlin source of class `binary` (its `SourceFile` in package
/// `binary`'s package) in `module`.
fn kotlin_source(module: &Path, binary: &str, source_file: &str) -> Option<PathBuf> {
    let package = binary.rsplit_once('.').map_or("", |(p, _)| p);
    let mut candidates: Vec<PathBuf> = files_with(&module.join("src"), "kt", usize::MAX)
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n == source_file))
        .collect();
    candidates.sort_by_key(|p| {
        let declared = std::fs::read_to_string(p).ok().and_then(|t| {
            t.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("package ")
                    .map(|p| p.trim().to_owned())
            })
        });
        let same = declared.unwrap_or_default() == package;
        let dirs = p.to_string_lossy().contains(&package.replace('.', "/"));
        (!same, !dirs)
    });
    candidates.into_iter().next()
}

/// A JDT LS result in a Kotlin class file, as the Kotlin declaration of
/// `token` (the name the request was about) in its source; `None` when it
/// is not one.
fn class_to_source(
    roots: &[(RootId, PathBuf)],
    root: &Path,
    l: &Location,
    token: &str,
) -> Option<Location> {
    let Target::Virtual {
        scheme,
        binary_name: Some(binary),
        ..
    } = &l.target
    else {
        return None;
    };
    if scheme != "jdt" {
        return None;
    }
    let (class, module) = class_file(root, binary)?;
    let info = class_info(&std::fs::read(&class).ok()?)?;
    if !info.kotlin {
        return None;
    }
    let source = kotlin_source(&module, binary, info.source_file.as_deref()?)?;
    let text = std::fs::read_to_string(&source).ok()?;
    let simple = binary.rsplit('.').next().unwrap_or(binary);
    let mut parts = simple.split('$');
    let outer = parts.next().unwrap_or(simple);
    let inner: Vec<&str> = parts.collect();
    let companion = inner.contains(&"Companion");
    // The class itself, when the request is about it; else the member.
    let class_names: Vec<String> = inner
        .iter()
        .rev()
        .chain(std::iter::once(&outer))
        .filter(|n| **n != "Companion" && !n.chars().all(|c| c.is_ascii_digit()))
        .map(|n| (*n).to_owned())
        .collect();
    let found = if class_names.iter().any(|c| c == token) {
        find_declaration(&text, &[token.to_owned()], false)
    } else {
        find_declaration(&text, &kotlin_names(token), companion)
            .or_else(|| find_declaration(&text, &class_names, false))
    };
    let (line, col, len) = found.unwrap_or((0, 0, 0));
    let mut out = location_at(roots, &source, line, col, len, &l.server);
    out.origin = l.origin;
    Some(out)
}

/// The jobs of one project root's glue.
#[derive(Debug, Default)]
struct RootJobs {
    /// A compile (or the first glue) runs.
    running: bool,
    /// Modules (relative to the root) saved since, and whether a test
    /// source was among them.
    pending: BTreeSet<String>,
    pending_test: bool,
    /// The first glue ran for this root.
    glued: bool,
    seen: Seen,
    /// Kotlin modules (as the row names them) whose compile failed and
    /// that have no Kotlin classes yet.
    uncompiled: BTreeSet<String>,
    /// What the Java row was told the glue can't do, if anything.
    said: Option<String>,
}

/// What one pass of the glue did.
struct Pass {
    seen: Seen,
    /// Files changed, for the log.
    changed: usize,
    /// What could not be done (a folder, a `.classpath`), by module.
    problems: Vec<String>,
    /// Modules whose compile failed and that have no Kotlin classes.
    uncompiled: Vec<String>,
    /// Modules that have Kotlin classes for JDT LS.
    visible: Vec<String>,
}

/// `names`, at most three, then how many more.
fn listed(names: &[String]) -> String {
    let shown = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    match names.len() {
        n if n > 3 => format!("{shown} and {} more", n - 3),
        _ => shown,
    }
}

/// `module` as Maven's `-pl` names it from `root` (empty: the root).
fn selector(module: &Path, root: &Path) -> String {
    module
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
        .unwrap_or_default()
}

/// Whether `module` has Kotlin classes in its Kotlin class folders.
fn visible(module: &Path) -> bool {
    FOLDERS
        .iter()
        .any(|(f, _)| !files_with(&module.join(f), "class", 1).is_empty())
}

/// One pass of the glue over the `kotlin` modules of `root` (#83, #819).
/// In this order, so that no `.classpath` names a folder JDT LS can't see
/// and no compile delays the folders:
///
/// 1. the class folders are made (`mvn clean` removes them) and announced
///    (`didChangeWatchedFiles`, `Created`);
/// 2. on the `first` pass, the modules never compiled are (with what they
///    need, tests included); else the saved `modules`, if any;
/// 3. the Kotlin classes are copied and announced;
/// 4. each `.classpath` names the folders that are there, and no other.
#[allow(clippy::too_many_arguments)]
async fn glue_pass(
    mgr: &Arc<LspManager>,
    workspace: &str,
    root: &Path,
    kotlin: &[PathBuf],
    first: bool,
    modules: &[String],
    test: bool,
    seen: Seen,
) -> Pass {
    let (mods, r) = (kotlin.to_vec(), root.to_path_buf());
    let (folders, never) = tokio::task::spawn_blocking(move || {
        let folders: Vec<Folders> = mods.iter().map(|m| ensure_folders(m)).collect();
        let never: Vec<String> = if first {
            mods.iter()
                .filter(|m| !compiled(m))
                .map(|m| selector(m, &r))
                .collect()
        } else {
            Vec::new()
        };
        (folders, never)
    })
    .await
    .unwrap_or_default();
    let created: Vec<_> = folders
        .iter()
        .flat_map(|f| f.created.iter().cloned())
        .collect();
    mgr.notify_changed(workspace, java::ID, root, &created);
    let mut changed = created.len();

    // Never compiled (a fresh clone, `mvn clean`): those modules, tests
    // included, so Java sees all of Kotlin; the root among them, every one.
    // `asked`: the modules compiled (empty: every one). Maven's status
    // doesn't say which failed (`-fn` ends well), so one that has Kotlin
    // sources and still no Kotlin classes after its compile is one.
    let asked: Option<Vec<String>> = if !never.is_empty() {
        let pl = if never.iter().any(String::is_empty) {
            Vec::new()
        } else {
            never
        };
        compile(root, &pl, true, mgr.data_dir().map(Path::to_path_buf)).await;
        Some(pl)
    } else if !modules.is_empty() {
        compile(root, modules, test, mgr.data_dir().map(Path::to_path_buf)).await;
        Some(modules.to_vec())
    } else {
        None
    };

    let presence: Vec<[bool; 2]> = folders.iter().map(|f| f.present).collect();
    let failed: Vec<Vec<String>> = folders.into_iter().map(|f| f.failed).collect();
    let (mods, r, both) = (kotlin.to_vec(), root.to_path_buf(), presence.clone());
    let (classes, seen, visible_now) = tokio::task::spawn_blocking(move || {
        let mut seen = seen;
        let mut changes = Vec::new();
        for (m, present) in mods.iter().zip(both) {
            if present.iter().all(|p| *p) {
                changes.extend(sync_classes(m, &mut seen));
            }
        }
        // (selector, name, has Kotlin classes, has Kotlin sources)
        let shown: Vec<(String, String, bool, bool)> = mods
            .iter()
            .map(|m| {
                let sources = !files_with(&m.join("src"), "kt", 1).is_empty();
                (selector(m, &r), rel(m, &r), visible(m), sources)
            })
            .collect();
        (changes, seen, shown)
    })
    .await
    .unwrap_or_else(|_| (Vec::new(), Seen::new(), Vec::new()));
    mgr.notify_changed(workspace, java::ID, root, &classes);
    changed += classes.len();

    let (mods, r) = (kotlin.to_vec(), root.to_path_buf());
    let (classpaths, problems) = tokio::task::spawn_blocking(move || {
        let mut classpaths = Vec::new();
        let mut problems = Vec::new();
        for ((m, present), failed) in mods.iter().zip(presence).zip(failed) {
            let name = rel(m, &r);
            problems.extend(failed.into_iter().map(|f| format!("{name}: {f}")));
            match ensure_entries(m, present, true) {
                Ok(Some(p)) => classpaths.push((p, FileChange::Changed)),
                Ok(None) => {}
                Err(e) => problems.push(format!("{name}: {e}")),
            }
        }
        (classpaths, problems)
    })
    .await
    .unwrap_or_default();
    mgr.notify_changed(workspace, java::ID, root, &classpaths);
    changed += classpaths.len();
    for p in &problems {
        tracing::warn!(root = %root.display(), problem = %p, "the Kotlin classes can't reach JDT LS");
    }

    // A failed compile: the modules it was for (all: every one) that have
    // no Kotlin classes.
    let uncompiled = match &asked {
        Some(asked) => visible_now
            .iter()
            .filter(|(sel, _, v, sources)| {
                !v && *sources && (asked.is_empty() || asked.contains(sel))
            })
            .map(|(_, name, _, _)| name.clone())
            .collect(),
        None => Vec::new(),
    };
    let visible = visible_now
        .into_iter()
        .filter(|(_, _, v, _)| *v)
        .map(|(_, name, _, _)| name)
        .collect();
    Pass {
        seen,
        changed,
        problems,
        uncompiled,
        visible,
    }
}

/// The mixed Java and Kotlin hook (see the module docs).
#[derive(Debug, Default)]
pub struct Mixed {
    jobs: Arc<Mutex<HashMap<(String, PathBuf), RootJobs>>>,
}

impl Mixed {
    fn jobs(&self) -> std::sync::MutexGuard<'_, HashMap<(String, PathBuf), RootJobs>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run the glue (and compiles) of `root` until nothing is pending.
    fn drain(&self, mgr: &Arc<LspManager>, workspace: &str, root: &Path) {
        let jobs = Arc::clone(&self.jobs);
        let mgr = Arc::clone(mgr);
        let (workspace, root) = (workspace.to_owned(), root.to_path_buf());
        tokio::spawn(async move {
            let key = (workspace.clone(), root.clone());
            loop {
                let (first, modules, test, mut seen) = {
                    let mut all = jobs.lock().unwrap_or_else(|e| e.into_inner());
                    let j = all.entry(key.clone()).or_default();
                    let first = !j.glued;
                    if !first && j.pending.is_empty() {
                        j.running = false;
                        return;
                    }
                    j.glued = true;
                    let modules: Vec<String> = std::mem::take(&mut j.pending).into_iter().collect();
                    let test = std::mem::take(&mut j.pending_test);
                    (first, modules, test, std::mem::take(&mut j.seen))
                };
                let t0 = Instant::now();
                let r = root.clone();
                // A Maven project's glue, else a Gradle project's (#1003).
                let (kotlin, gradle) = tokio::task::spawn_blocking(move || {
                    let maven = kotlin_modules(&r);
                    let gradle = if maven.is_empty() {
                        gradle_kotlin_modules(&r)
                    } else {
                        Vec::new()
                    };
                    (maven, gradle)
                })
                .await
                .unwrap_or_default();
                let pass = if !kotlin.is_empty() {
                    Some(
                        glue_pass(
                            &mgr,
                            &workspace,
                            &root,
                            &kotlin,
                            first,
                            &modules,
                            test,
                            std::mem::take(&mut seen),
                        )
                        .await,
                    )
                } else if !gradle.is_empty() {
                    let saved = !modules.is_empty();
                    Some(
                        gradle_pass(
                            &mgr,
                            &workspace,
                            &root,
                            &gradle,
                            first,
                            saved,
                            test,
                            std::mem::take(&mut seen),
                        )
                        .await,
                    )
                } else {
                    None
                };
                if let Some(pass) = pass {
                    seen = pass.seen;
                    let (say, unsay) = {
                        let mut all = jobs.lock().unwrap_or_else(|e| e.into_inner());
                        let j = all.entry(key.clone()).or_default();
                        for m in &pass.visible {
                            j.uncompiled.remove(m);
                        }
                        j.uncompiled.extend(pass.uncompiled);
                        let mut problems = pass.problems;
                        if !j.uncompiled.is_empty() {
                            let names: Vec<String> = j.uncompiled.iter().cloned().collect();
                            problems
                                .push(format!("the Kotlin compile failed in {}", listed(&names)));
                        }
                        let now = (!problems.is_empty())
                            .then(|| format!("{NOT_VISIBLE}: {}.", problems.join("; ")));
                        if now == j.said {
                            (None, None)
                        } else {
                            let before = std::mem::replace(&mut j.said, now.clone());
                            (now, before)
                        }
                    };
                    // Said once, and taken back once the glue works.
                    if let Some(now) = say {
                        mgr.say_notice(&workspace, java::ID, &root, now);
                    } else if let Some(before) = unsay {
                        mgr.unsay_notice(&workspace, java::ID, &root, &before);
                    }
                    tracing::info!(
                        root = %root.display(),
                        changed = pass.changed,
                        took_ms = t0.elapsed().as_millis() as u64,
                        "Kotlin classes for JDT LS"
                    );
                }
                let mut all = jobs.lock().unwrap_or_else(|e| e.into_inner());
                all.entry(key.clone()).or_default().seen = seen;
            }
        });
    }

    /// Start the glue of `root` unless it runs; `module` (relative) is
    /// compiled once it is its turn.
    fn schedule(
        &self,
        mgr: &Arc<LspManager>,
        workspace: &str,
        root: &Path,
        module: Option<(String, bool)>,
    ) {
        let start = {
            let mut all = self.jobs();
            let j = all
                .entry((workspace.to_owned(), root.to_path_buf()))
                .or_default();
            if let Some((m, test)) = module {
                j.pending.insert(m);
                j.pending_test |= test;
            }
            let start = !j.running;
            j.running = true;
            start
        };
        if start {
            self.drain(mgr, workspace, root);
        }
    }

    // ---- requests ----

    /// The JDT LS project root of `path`, if JDT LS runs there.
    fn jdt_root(mgr: &LspManager, workspace: &str, path: &Path) -> Option<PathBuf> {
        let root = mgr.project_root_of(workspace, java::ID, path)?;
        mgr.server_for(workspace, java::ID, &root).map(|_| root)
    }

    async fn stitch_java(
        &self,
        mgr: &Arc<LspManager>,
        route: NavRoute,
        doc: &DocRef,
        at: Pos,
        mut result: NavResult,
    ) -> NavResult {
        let ws = doc.workspace.as_str();
        let Some(root) = Self::jdt_root(mgr, ws, &doc.path) else {
            return result;
        };
        let roots = mgr.workspace_roots(ws);
        let Some(text) = text_of(mgr, ws, &doc.path) else {
            return result;
        };
        let line = text.lines().nth(at.line as usize).unwrap_or("");
        let Some(token) = ident_at(line, at.col as usize).map(str::to_owned) else {
            return result;
        };
        // Class files of Kotlin classes, as their Kotlin source: the
        // declaration the request is about. A reference in one is a use (JDT
        // LS reads the Kotlin classes as a library and finds every use of a
        // Java symbol in them), and the class file can't say where in the
        // source it is; mapped to a declaration it would list `class Cart`
        // as a use of `Money` (#1074). Kotlin's uses are kotlin-lsp's to
        // say, below.
        let references = matches!(route, NavRoute::References { .. });
        let (r2, roots2, token2) = (root.clone(), roots.clone(), token.clone());
        let locations = std::mem::take(&mut result.locations);
        let mapped = tokio::task::spawn_blocking(move || {
            locations
                .into_iter()
                .filter_map(|l| match class_to_source(&roots2, &r2, &l, &token2) {
                    Some(_) if references => None,
                    Some(source) => Some(source),
                    None => Some(l),
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        merge(&mut result.locations, mapped);
        match route {
            NavRoute::Definition | NavRoute::Declaration => {
                if result.locations.is_empty() {
                    let found = self.not_compiled_yet(mgr, doc, at, &token).await;
                    merge(&mut result.locations, found);
                }
            }
            NavRoute::References {
                include_declaration,
            } => {
                let more = self
                    .kotlin_uses(mgr, doc, at, &root, &roots, &token, include_declaration)
                    .await;
                merge(&mut result.locations, more);
            }
            NavRoute::Implementation => {
                let more = self
                    .kotlin_implementations(mgr, doc, at, &root, &roots, &token)
                    .await;
                merge(&mut result.locations, more);
            }
            NavRoute::TypeDefinition => {}
        }
        result
    }

    /// The Kotlin declarations named `token` whose kotlin-lsp references
    /// include `at` in `doc`: a Kotlin declaration JDT LS doesn't know yet.
    async fn not_compiled_yet(
        &self,
        mgr: &Arc<LspManager>,
        doc: &DocRef,
        at: Pos,
        token: &str,
    ) -> Vec<Location> {
        let ws = doc.workspace.as_str();
        let roots = mgr.workspace_roots(ws);
        let mut out = Vec::new();
        for name in kotlin_names(token) {
            let Ok(found) = mgr.server_symbols(ws, kotlin::ID, &name, 50).await else {
                return out;
            };
            let candidates: Vec<Location> = found
                .symbols
                .iter()
                .filter(|s| s.name.split(['(', ':', ' ']).next() == Some(name.as_str()))
                .filter_map(|s| {
                    let l = Location {
                        target: s.target.clone(),
                        uri: s.uri.clone(),
                        range: s.range.unwrap_or_default(),
                        selection: None,
                        origin: None,
                        server: s.server.clone(),
                    };
                    let file = abs_path(&roots, &l).filter(|p| is_ext(p, "kt"))?;
                    // A range the server left for later: the declaration
                    // in the file's text.
                    let (line, col, len) = match s.range {
                        Some(r) => (r.start.line, r.start.col, 0),
                        None => find_declaration(
                            &text_of(mgr, ws, &file)?,
                            std::slice::from_ref(&name),
                            false,
                        )?,
                    };
                    let mut l = location_at(&roots, &file, line, col, len, &s.server);
                    if let Some(r) = s.range {
                        l.range = r;
                    }
                    Some(l)
                })
                .take(REVERSE_CANDIDATES)
                .collect();
            for c in candidates {
                let Some(file) = abs_path(&roots, &c) else {
                    continue;
                };
                // Its name: the declaration in its line.
                let at_name = text_of(mgr, ws, &file)
                    .and_then(|t| {
                        kotlin_declarations(&t)
                            .into_iter()
                            .find(|(_, n, l, _)| *n == name && *l >= c.range.start.line)
                    })
                    .map_or(c.range.start, |(_, _, l, col)| Pos::new(l, col));
                let Ok(refs) = mgr
                    .nav_raw(
                        NavRoute::References {
                            include_declaration: false,
                        },
                        &doc_ref(ws, &file),
                        at_name,
                    )
                    .await
                else {
                    continue;
                };
                if refs
                    .locations
                    .iter()
                    .any(|r| covers(&roots, r, &doc.path, at.line))
                {
                    let len = name.len();
                    out.push(location_at(
                        &roots,
                        &file,
                        at_name.line,
                        at_name.col,
                        len,
                        kotlin::ID,
                    ));
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    /// Where the request at `at` in Java `doc` is declared: JDT LS's
    /// definition, mapped to Kotlin source.
    async fn java_declaration(
        &self,
        mgr: &Arc<LspManager>,
        doc: &DocRef,
        at: Pos,
        root: &Path,
        roots: &[(RootId, PathBuf)],
        token: &str,
    ) -> Option<(PathBuf, Pos)> {
        let def = mgr.nav_raw(NavRoute::Definition, doc, at).await.ok()?;
        let l = def.locations.into_iter().next();
        let l = match l {
            Some(l) => {
                let (r, rs, t) = (root.to_path_buf(), roots.to_vec(), token.to_owned());
                tokio::task::spawn_blocking(move || class_to_source(&rs, &r, &l, &t).unwrap_or(l))
                    .await
                    .ok()?
            }
            None => self
                .not_compiled_yet(mgr, doc, at, token)
                .await
                .into_iter()
                .next()?,
        };
        let file = abs_path(roots, &l)?;
        Some((file, l.selection.unwrap_or(l.range).start))
    }

    /// Kotlin uses of what the Java position `at` refers to.
    #[allow(clippy::too_many_arguments)]
    async fn kotlin_uses(
        &self,
        mgr: &Arc<LspManager>,
        doc: &DocRef,
        at: Pos,
        root: &Path,
        roots: &[(RootId, PathBuf)],
        token: &str,
        include_declaration: bool,
    ) -> Vec<Location> {
        let ws = doc.workspace.as_str();
        let Some((decl, pos)) = self
            .java_declaration(mgr, doc, at, root, roots, token)
            .await
        else {
            return Vec::new();
        };
        let refs = NavRoute::References {
            include_declaration,
        };
        if is_ext(&decl, "kt") {
            // kotlin-lsp knows a Kotlin declaration's uses in both languages.
            return mgr
                .nav_raw(refs, &doc_ref(ws, &decl), pos)
                .await
                .map(|r| r.locations)
                .unwrap_or_default();
        }
        if !is_ext(&decl, "java") {
            return Vec::new();
        }
        match self
            .kotlin_site(mgr, ws, root, roots, &decl, pos.line, token)
            .await
        {
            Some((file, site)) => mgr
                .nav_raw(refs, &doc_ref(ws, &file), site)
                .await
                .map(|r| {
                    r.locations
                        .into_iter()
                        .filter(|l| abs_path(roots, l).is_some_and(|p| is_ext(&p, "kt")))
                        .collect()
                })
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// A Kotlin use of the Java declaration at `line` of `decl`, named
    /// `token`, that kotlin-lsp resolves to it.
    #[allow(clippy::too_many_arguments)]
    async fn kotlin_site(
        &self,
        mgr: &Arc<LspManager>,
        ws: &str,
        root: &Path,
        roots: &[(RootId, PathBuf)],
        decl: &Path,
        line: u32,
        token: &str,
    ) -> Option<(PathBuf, Pos)> {
        let names = kotlin_names(token);
        let r = root.to_path_buf();
        let sites = tokio::task::spawn_blocking(move || text_sites(&r, &names, SITES_CHECKED))
            .await
            .ok()?;
        for (file, pos) in sites {
            let Ok(def) = mgr
                .nav_raw(NavRoute::Definition, &doc_ref(ws, &file), pos)
                .await
            else {
                continue;
            };
            if def.locations.iter().any(|l| covers(roots, l, decl, line)) {
                return Some((file, pos));
            }
        }
        None
    }

    /// Kotlin implementations of the Java type or method at `at`: from
    /// kotlin-lsp at a Kotlin use of the type, and a method's overrides in
    /// those.
    async fn kotlin_implementations(
        &self,
        mgr: &Arc<LspManager>,
        doc: &DocRef,
        at: Pos,
        root: &Path,
        roots: &[(RootId, PathBuf)],
        token: &str,
    ) -> Vec<Location> {
        let ws = doc.workspace.as_str();
        let Some((decl, pos)) = self
            .java_declaration(mgr, doc, at, root, roots, token)
            .await
        else {
            return Vec::new();
        };
        if !is_ext(&decl, "java") {
            return Vec::new();
        }
        // The type, and the method if the request is about one.
        let symbols = mgr
            .document_symbols(&doc_ref(ws, &decl))
            .await
            .map(|s| s.symbols)
            .unwrap_or_default();
        let (type_name, type_pos, method) = match enclosing(&symbols, pos) {
            Some(e) => e,
            None => return Vec::new(),
        };
        let mut types = match self
            .kotlin_site(mgr, ws, root, roots, &decl, type_pos.line, &type_name)
            .await
        {
            Some((file, site)) => mgr
                .nav_raw(NavRoute::Implementation, &doc_ref(ws, &file), site)
                .await
                .map(|r| r.locations)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        // JDT LS's implementations of the type in Kotlin class files.
        if method.is_some()
            && let Ok(jdt) = mgr
                .nav_raw(NavRoute::Implementation, &doc_ref(ws, &decl), type_pos)
                .await
        {
            let (r, rs, t) = (root.to_path_buf(), roots.to_vec(), type_name.clone());
            let mapped = tokio::task::spawn_blocking(move || {
                jdt.locations
                    .iter()
                    .filter_map(|l| class_to_source(&rs, &r, l, &t))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            merge(&mut types, mapped);
        }
        let kotlin_types: Vec<Location> = types
            .into_iter()
            .filter(|l| abs_path(roots, l).is_some_and(|p| is_ext(&p, "kt")))
            .collect();
        let Some(method) = method else {
            return kotlin_types;
        };
        // A method: its overrides in those Kotlin types.
        let mut out = Vec::new();
        for t in &kotlin_types {
            let Some(file) = abs_path(roots, t) else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            for (n, l) in text.lines().enumerate() {
                if !l.contains("override") {
                    continue;
                }
                if let Some((_, name, line, col)) = kotlin_declarations(l)
                    .into_iter()
                    .find(|(_, name, ..)| kotlin_names(&method).contains(name))
                {
                    let _ = line;
                    merge(
                        &mut out,
                        [location_at(
                            roots,
                            &file,
                            n as u32,
                            col,
                            name.len(),
                            kotlin::ID,
                        )],
                    );
                }
            }
        }
        out
    }

    async fn stitch_kotlin(
        &self,
        mgr: &Arc<LspManager>,
        route: NavRoute,
        doc: &DocRef,
        at: Pos,
        mut result: NavResult,
    ) -> NavResult {
        let NavRoute::References {
            include_declaration,
        } = route
        else {
            return result;
        };
        let ws = doc.workspace.as_str();
        if Self::jdt_root(mgr, ws, &doc.path).is_none() {
            return result;
        }
        let roots = mgr.workspace_roots(ws);
        // A Java declaration's uses in Java come from JDT LS.
        let Ok(def) = mgr.nav_raw(NavRoute::Definition, doc, at).await else {
            return result;
        };
        let Some((file, pos)) = def.locations.iter().find_map(|l| {
            let p = abs_path(&roots, l).filter(|p| is_ext(p, "java"))?;
            Some((p, l.selection.unwrap_or(l.range).start))
        }) else {
            return result;
        };
        if let Ok(java) = mgr
            .nav_raw(
                NavRoute::References {
                    include_declaration,
                },
                &doc_ref(ws, &file),
                pos,
            )
            .await
        {
            merge(&mut result.locations, java.locations);
        }
        result
    }
}

/// The type around `pos` in Java `symbols` (its name and the name's
/// position), and the method at `pos` if it is one.
fn enclosing(
    symbols: &[coqo_protocol::methods::lsp::DocumentSymbol],
    pos: Pos,
) -> Option<(String, Pos, Option<String>)> {
    use coqo_protocol::methods::lsp::SymbolKind as K;
    let inside = |r: &TextRange| r.start <= pos && pos <= r.end;
    let mut best: Option<(String, Pos, Option<String>)> = None;
    let mut level = symbols;
    loop {
        let Some(s) = level.iter().find(|s| inside(&s.range)) else {
            return best;
        };
        match s.kind {
            K::Class | K::Interface | K::Enum | K::Struct => {
                best = Some((s.name.clone(), s.selection.start, None));
            }
            K::Method | K::Function | K::Constructor | K::Property | K::Field => {
                if let Some(b) = &mut best {
                    b.2 = Some(s.name.split('(').next().unwrap_or(&s.name).to_owned());
                }
                return best;
            }
            _ => {}
        }
        level = &s.children;
    }
}

/// Whole-word uses of `names` (and their Java accessor forms) in the Kotlin
/// files under `root`: up to `limit` places, as candidates to check.
fn text_sites(root: &Path, names: &[String], limit: usize) -> Vec<(PathBuf, Pos)> {
    let mut want: Vec<String> = names.to_vec();
    for n in names {
        for j in java_names(n) {
            if !want.contains(&j) {
                want.push(j);
            }
        }
    }
    let mut out = Vec::new();
    for file in files_with(root, "kt", usize::MAX) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        if !want.iter().any(|w| text.contains(w.as_str())) {
            continue;
        }
        let decls: HashSet<(u32, u32)> = kotlin_declarations(&text)
            .into_iter()
            .map(|(_, _, l, c)| (l, c))
            .collect();
        for (n, line) in text.lines().enumerate() {
            for w in &want {
                let mut from = 0;
                while let Some(i) = line[from..].find(w.as_str()) {
                    let start = from + i;
                    let end = start + w.len();
                    from = end;
                    let before = line[..start].chars().next_back();
                    let after = line[end..].chars().next();
                    if before.is_some_and(ident_char) || after.is_some_and(ident_char) {
                        continue;
                    }
                    // A Kotlin declaration of the same name is not a use.
                    if decls.contains(&(n as u32, start as u32)) {
                        continue;
                    }
                    out.push((file.clone(), Pos::new(n as u32, start as u32)));
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
    }
    out
}

impl RequestHook for Mixed {
    fn after<'a>(
        &'a self,
        mgr: &'a Arc<LspManager>,
        route: NavRoute,
        doc: &'a DocRef,
        at: Pos,
        result: NavResult,
    ) -> HookFuture<'a, NavResult> {
        Box::pin(async move {
            if is_ext(&doc.path, "java") {
                self.stitch_java(mgr, route, doc, at, result).await
            } else if is_ext(&doc.path, "kt") {
                self.stitch_kotlin(mgr, route, doc, at, result).await
            } else {
                result
            }
        })
    }

    fn starting(&self, workspace: &str, server: &str, root: &Path) {
        if server == java::ID {
            // Before JDT LS's import reads `.classpath` (#819).
            for problem in repair(root) {
                tracing::warn!(workspace, root = %root.display(), problem = %problem, "the Kotlin classes can't reach JDT LS");
            }
        }
    }

    fn ready(&self, mgr: &Arc<LspManager>, workspace: &str, server: &str, root: &Path) {
        if server == java::ID {
            // A new JDT LS process (a start, a restart): the glue again, now
            // that its import wrote `.classpath`. Its row starts without
            // notices, so what the glue can't do is said again.
            if let Some(j) = self
                .jobs()
                .get_mut(&(workspace.to_owned(), root.to_path_buf()))
            {
                j.glued = false;
                j.said = None;
            }
            self.schedule(mgr, workspace, root, None);
        }
    }

    fn saved(&self, mgr: &Arc<LspManager>, workspace: &str, path: &Path) {
        if !is_ext(path, "kt") {
            return;
        }
        let Some(root) = Self::jdt_root(mgr, workspace, path) else {
            return;
        };
        let Some(module) = build_module(path, &root) else {
            return;
        };
        let rel = module
            .strip_prefix(&root)
            .map(|p| p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
            .unwrap_or_default();
        let test = is_test(path, &module);
        self.schedule(mgr, workspace, &root, Some((rel, test)));
    }
}

#[doc(hidden)]
/// A class file with `source` as its `SourceFile`, Kotlin's if
/// `kotlin`: only what [`class_info`] reads. For tests.
pub fn minimal_class_file(source: &str, kotlin: bool) -> Vec<u8> {
    let mut pool: Vec<Vec<u8>> = Vec::new();
    let utf8 = |s: &str| {
        let mut v = vec![1];
        v.extend((s.len() as u16).to_be_bytes());
        v.extend(s.as_bytes());
        v
    };
    pool.push(utf8("com/acme/Foo")); // 1
    pool.push(vec![7, 0, 1]); // 2: class
    pool.push(utf8("SourceFile")); // 3
    pool.push(utf8(source)); // 4
    pool.push(vec![5, 0, 0, 0, 0, 0, 0, 0, 1]); // 5 (and 6): a long
    pool.push(utf8(if kotlin {
        "Lkotlin/Metadata;"
    } else {
        "Ljava/lang/Deprecated;"
    })); // 7
    let mut b = vec![0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 65];
    b.extend(8u16.to_be_bytes());
    for p in pool {
        b.extend(p);
    }
    b.extend([0, 0x21, 0, 2, 0, 0]); // access, this, super
    b.extend([0, 0]); // interfaces
    // one field with one attribute
    b.extend([0, 1, 0, 1, 0, 3, 0, 3, 0, 1, 0, 3, 0, 0, 0, 2, 0, 4]);
    b.extend([0, 0]); // methods
    b.extend([0, 1, 0, 3, 0, 0, 0, 2, 0, 4]); // SourceFile
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class_bytes(source: &str, kotlin: bool) -> Vec<u8> {
        minimal_class_file(source, kotlin)
    }

    #[test]
    fn class_files_name_their_source() {
        assert_eq!(
            class_info(&class_bytes("DiscountService.kt", true)),
            Some(ClassInfo {
                source_file: Some("DiscountService.kt".into()),
                kotlin: true
            })
        );
        let java = class_info(&class_bytes("Order.java", false)).unwrap();
        assert!(!java.kotlin);
        assert_eq!(java.source_file.as_deref(), Some("Order.java"));
        assert_eq!(class_info(b"not a class"), None);
        assert_eq!(class_info(&class_bytes("A.kt", true)[..30]), None);
    }

    #[test]
    fn the_classpath_gets_the_kotlin_folders_once() {
        let xml = "<?xml version=\"1.0\"?>\n<classpath>\n\t<classpathentry kind=\"src\" path=\"src/main/java\"/>\n\t<classpathentry kind=\"output\" path=\"target/classes\"/>\n</classpath>\n";
        let new = with_kotlin_entries(xml).unwrap();
        let lib = new.find("path=\"target/coqo-kotlin-classes\"").unwrap();
        let test = new
            .find("path=\"target/coqo-kotlin-test-classes\"")
            .unwrap();
        let output = new.find("kind=\"output\"").unwrap();
        assert!(lib < output && test < output, "{new}");
        assert!(new.contains("exported=\"true\" kind=\"lib\" path=\"target/coqo-kotlin-classes\""));
        assert!(new.contains("<attribute name=\"test\" value=\"true\"/>"));
        assert_eq!(with_kotlin_entries(&new), None, "added once");
        // No output entry: before the end.
        let bare = "<classpath>\n</classpath>\n";
        assert!(
            with_kotlin_entries(bare)
                .unwrap()
                .contains("coqo-kotlin-classes")
        );
        assert_eq!(with_kotlin_entries("not a classpath"), None);
    }

    /// A `.classpath` names only the folders that are there (#819), in
    /// Coqo's format and as Eclipse writes it back.
    #[test]
    fn the_classpath_names_only_folders_that_are_there() {
        let xml = "<?xml version=\"1.0\"?>\n<classpath>\n\t<classpathentry kind=\"src\" path=\"src/main/java\"/>\n\t<classpathentry kind=\"output\" path=\"target/classes\"/>\n</classpath>\n";
        let both = with_kotlin_entries(xml).unwrap();
        assert_eq!(kotlin_entries(&both, [true, true], true), None);
        // The test folder can't be made: its entry goes, the other stays.
        let main_only = kotlin_entries(&both, [true, false], true).unwrap();
        assert!(main_only.contains("path=\"target/coqo-kotlin-classes\""));
        assert!(!main_only.contains("coqo-kotlin-test-classes"));
        assert!(!main_only.contains("<attribute"), "{main_only}");
        // Neither: the file as it was before the glue.
        assert_eq!(kotlin_entries(&both, [false, false], true).unwrap(), xml);
        // Not adding (before JDT LS starts): only removing.
        assert_eq!(kotlin_entries(xml, [true, true], false), None);
        assert_eq!(
            kotlin_entries(&both, [false, true], false).unwrap(),
            kotlin_entries(&both, [false, true], true).unwrap()
        );
        // As Eclipse writes the entries back: attributes reordered, the
        // test entry's attributes on lines of their own.
        let eclipse = "<classpath>\n\t<classpathentry kind=\"lib\" path=\"target/coqo-kotlin-test-classes\">\n\t\t<attributes>\n\t\t\t<attribute name=\"test\" value=\"true\"/>\n\t\t</attributes>\n\t</classpathentry>\n\t<classpathentry exported=\"true\" kind=\"lib\" path=\"target/coqo-kotlin-classes\"/>\n\t<classpathentry kind=\"output\" path=\"target/classes\"/>\n</classpath>\n";
        assert_eq!(
            kotlin_entries(eclipse, [false, false], false).unwrap(),
            "<classpath>\n\t<classpathentry kind=\"output\" path=\"target/classes\"/>\n</classpath>\n"
        );
    }

    /// Before JDT LS starts (#819): the folders a `.classpath` names are
    /// made again after `mvn clean`, at any depth of nested aggregators; a
    /// folder that can't be made loses its entry and is said; a module the
    /// glue never touched is left alone.
    #[test]
    fn repair_makes_the_named_folders_again() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let xml = "<classpath>\n\t<classpathentry kind=\"output\" path=\"target/classes\"/>\n</classpath>\n";
        let glued = with_kotlin_entries(xml).unwrap();
        let module = |rel: &str, classpath: Option<&str>| {
            let d = root.join(rel);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("pom.xml"), "<project/>").unwrap();
            if let Some(c) = classpath {
                std::fs::write(d.join(".classpath"), c).unwrap();
            }
            d
        };
        module("", None);
        let deep = module("apps/web/api", Some(&glued));
        let stuck = module("services/stuck", Some(&glued));
        std::fs::write(stuck.join("target"), "a file, not a folder").unwrap();
        let plain = module("legacy", Some(xml));

        let problems = repair(root);
        for f in [KOTLIN_CLASSES, KOTLIN_TEST_CLASSES] {
            assert!(deep.join(f).is_dir(), "{f}");
            assert!(!plain.join(f).exists(), "{f}");
        }
        assert_eq!(
            std::fs::read_to_string(deep.join(".classpath")).unwrap(),
            glued
        );
        assert_eq!(
            std::fs::read_to_string(stuck.join(".classpath")).unwrap(),
            xml
        );
        assert_eq!(
            std::fs::read_to_string(plain.join(".classpath")).unwrap(),
            xml
        );
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems[0].starts_with("services/stuck: can't create target/coqo-kotlin-classes"),
            "{problems:?}"
        );
        // Nothing to do the second time: `stuck` names no folder now.
        assert_eq!(repair(root), Vec::<String>::new());
    }

    /// A module with Kotlin only in its tests is compiled once its test
    /// classes are there: it is not compiled again on every start (#819).
    #[test]
    fn test_only_kotlin_counts_as_compiled() {
        let tmp = tempfile::tempdir().unwrap();
        let m = tmp.path();
        assert!(!compiled(m));
        let tests = m.join("target/test-classes/com/acme");
        std::fs::create_dir_all(&tests).unwrap();
        std::fs::write(
            tests.join("Fixtures.class"),
            minimal_class_file("Fixtures.kt", true),
        )
        .unwrap();
        assert!(compiled(m));
        assert!(!visible(m));
        let copied = m.join(KOTLIN_TEST_CLASSES).join("com/acme");
        std::fs::create_dir_all(&copied).unwrap();
        std::fs::write(
            copied.join("Fixtures.class"),
            minimal_class_file("Fixtures.kt", true),
        )
        .unwrap();
        assert!(visible(m));
        let names: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).to_vec();
        assert_eq!(listed(&names[..2]), "a, b");
        assert_eq!(listed(&names), "a, b, c and 2 more");
    }

    #[test]
    fn accessors_map_to_kotlin_properties() {
        assert_eq!(
            kotlin_names("getQuantity"),
            ["getQuantity", "quantity", "Quantity"]
        );
        assert_eq!(kotlin_names("setTotal"), ["setTotal", "total", "Total"]);
        assert_eq!(kotlin_names("isApproved"), ["isApproved"]);
        assert_eq!(kotlin_names("get"), ["get"]);
        assert_eq!(kotlin_names("getaway"), ["getaway"]);
        assert_eq!(kotlin_names("getURL"), ["getURL", "uRL", "URL"]);
        assert_eq!(
            java_names("quantity"),
            ["quantity", "getQuantity", "setQuantity"]
        );
        assert_eq!(java_names("isApproved"), ["isApproved"]);
    }

    #[test]
    fn identifiers_under_the_cursor() {
        let line = "        return discounts.volumeDiscount(order);";
        let at = line.find("volume").unwrap();
        assert_eq!(ident_at(line, at), Some("volumeDiscount"));
        assert_eq!(ident_at(line, at + 5), Some("volumeDiscount"));
        assert_eq!(ident_at(line, line.find('(').unwrap() + 1), Some("order"));
        assert_eq!(ident_at(line, 0), None);
        assert_eq!(ident_at("a . b", 2), None);
        assert_eq!(ident_at("Foo$Bar", 4), Some("Foo$Bar"));
    }

    #[test]
    fn kotlin_declarations_are_found_by_name() {
        let text = "package com.acme.checkout.pricing\n\
                    \n\
                    @file:JvmName(\"Money\")\n\
                    // fun commented(): Int = 1\n\
                    fun roundToCents(value: BigDecimal): BigDecimal = value\n\
                    fun BigDecimal.percent(p: Int): BigDecimal = this\n\
                    fun <T> List<T>.second(): T = this[1]\n\
                    data class OrderLine(val sku: String, val quantity: Int)\n\
                    class PricingConfig {\n    \
                        fun defaults() = 1\n    \
                        companion object {\n        \
                            const val MAX_ALLOWED_PERCENT = 50\n        \
                            @JvmStatic fun defaults(): PricingConfig = PricingConfig()\n    \
                        }\n\
                    }\n\
                    interface `Odd Name`\n";
        let find = |n: &str| find_declaration(text, &[n.to_owned()], false);
        assert_eq!(find("roundToCents"), Some((4, 4, 12)));
        assert_eq!(find("percent"), Some((5, 15, 7)));
        assert_eq!(find("second"), Some((6, 16, 6)));
        assert_eq!(find("quantity"), Some((7, 42, 8)));
        assert_eq!(find("OrderLine"), Some((7, 11, 9)));
        assert_eq!(find("MAX_ALLOWED_PERCENT"), Some((11, 18, 19)));
        assert_eq!(find("commented"), None, "comments are not code");
        assert_eq!(find("Odd Name"), Some((15, 11, 8)));
        // The companion's `defaults` when the class file is the companion.
        assert_eq!(find("defaults"), Some((9, 8, 8)));
        assert_eq!(
            find_declaration(text, &["defaults".into()], true),
            Some((12, 23, 8))
        );
        // The first name that is declared wins.
        assert_eq!(
            find_declaration(text, &["getQuantity".into(), "quantity".into()], false),
            Some((7, 42, 8))
        );
    }

    #[test]
    fn maven_modules_and_compile_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("pom.xml"), "<project/>").unwrap();
        let app = root.join("app");
        std::fs::create_dir_all(app.join("src/main/kotlin/com/acme")).unwrap();
        std::fs::create_dir_all(app.join("src/test/kotlin/com/acme")).unwrap();
        std::fs::write(app.join("pom.xml"), "<project/>").unwrap();
        let java_only = root.join("lib");
        std::fs::create_dir_all(java_only.join("src/main/java")).unwrap();
        std::fs::write(java_only.join("pom.xml"), "<project/>").unwrap();
        let file = app.join("src/main/kotlin/com/acme/A.kt");
        std::fs::write(&file, "class A").unwrap();
        let test = app.join("src/test/kotlin/com/acme/ATest.kt");
        std::fs::write(&test, "class ATest").unwrap();

        assert_eq!(kotlin_modules(root), vec![app.clone()]);
        assert_eq!(maven_module(&file, root), Some(app.clone()));
        assert!(!is_test(&file, &app));
        assert!(is_test(&test, &app));
        assert_eq!(
            maven_module(&root.join("pom.xml"), root),
            Some(root.to_path_buf())
        );
        assert_eq!(maven_module(Path::new("/elsewhere/A.kt"), root), None);
        let kotlin_only = [
            "-Dmaven.main.skip=true",
            "-Dkotlin.compiler.incremental=true",
        ];
        let with = |head: &[&str], tail: &[&str]| -> Vec<String> {
            head.iter()
                .chain(kotlin_only.iter())
                .chain(tail.iter())
                .map(|s| (*s).to_owned())
                .collect()
        };
        assert_eq!(
            compile_args(&["app".into()], false, false),
            with(
                &["-q", "-B", "-fn", "-o"],
                &["compile", "-pl", "app", "-am"]
            )
        );
        assert_eq!(
            compile_args(&["app".into(), "core".into()], true, true),
            with(
                &["-q", "-B", "-fn"],
                &["test-compile", "-pl", "app,core", "-am"]
            )
        );
        // The root module itself, or every module: no `-pl`.
        assert_eq!(
            compile_args(&[String::new()], false, false),
            with(&["-q", "-B", "-fn", "-o"], &["compile"])
        );
        assert_eq!(
            compile_args(&[], true, false),
            with(&["-q", "-B", "-fn", "-o"], &["test-compile"])
        );
    }

    #[test]
    fn kotlin_classes_are_copied_and_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let m = tmp.path();
        let out = m.join("target/classes/com/acme");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("K.class"), class_bytes("K.kt", true)).unwrap();
        std::fs::write(out.join("J.class"), class_bytes("J.java", false)).unwrap();
        let mut seen = Seen::new();
        let lib = m.join(KOTLIN_CLASSES).join("com/acme");
        assert_eq!(
            sync_classes(m, &mut seen),
            vec![(lib.join("K.class"), FileChange::Created)]
        );
        assert!(!lib.join("J.class").exists(), "Java's classes stay out");
        assert_eq!(sync_classes(m, &mut seen), vec![], "nothing changed");
        // A Kotlin class that is gone goes from the library too.
        std::fs::remove_file(out.join("K.class")).unwrap();
        assert_eq!(
            sync_classes(m, &mut seen),
            vec![(lib.join("K.class"), FileChange::Deleted)]
        );
        assert!(!compiled(m));
        std::fs::write(out.join("K.class"), class_bytes("K.kt", true)).unwrap();
        assert!(compiled(m));
    }

    #[test]
    fn class_files_map_to_their_kotlin_declarations() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::write(root.join("pom.xml"), "<project/>").unwrap();
        let src = root.join("src/main/kotlin/com/acme/pricing");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("Money.kt"),
            "@file:JvmName(\"Money\")\npackage com.acme.pricing\n\nfun roundToCents(v: Int) = v\n",
        )
        .unwrap();
        std::fs::write(
            src.join("PricingConfig.kt"),
            "package com.acme.pricing\n\nclass PricingConfig {\n    companion object {\n        fun defaults() = PricingConfig()\n    }\n}\n",
        )
        .unwrap();
        let lib = root.join(KOTLIN_CLASSES).join("com/acme/pricing");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("Money.class"), class_bytes("Money.kt", true)).unwrap();
        std::fs::write(
            lib.join("PricingConfig$Companion.class"),
            class_bytes("PricingConfig.kt", true),
        )
        .unwrap();
        std::fs::write(
            lib.join("PricingConfig.class"),
            class_bytes("PricingConfig.kt", true),
        )
        .unwrap();
        let roots = vec![(RootId(1), root.clone())];
        let jdt = |class: &str| Location {
            target: Target::Virtual {
                scheme: "jdt".into(),
                name: format!("{class}.class"),
                binary_name: Some(format!("com.acme.pricing.{class}")),
                archive: Some("coqo-kotlin-classes".into()),
                fetchable: true,
            },
            uri: format!("jdt://contents/coqo-kotlin-classes/com.acme.pricing/{class}.class"),
            range: TextRange::default(),
            selection: None,
            origin: None,
            server: "jdtls".into(),
        };
        let at = |l: Option<Location>| {
            let l = l.expect("mapped");
            match l.target {
                Target::Workspace { path, .. } => (path, l.range.start.line, l.range.start.col),
                t => panic!("{t:?}"),
            }
        };
        let main = "src/main/kotlin/com/acme/pricing";
        assert_eq!(
            at(class_to_source(
                &roots,
                &root,
                &jdt("Money"),
                "roundToCents"
            )),
            (format!("{main}/Money.kt"), 3, 4)
        );
        assert_eq!(
            at(class_to_source(
                &roots,
                &root,
                &jdt("PricingConfig$Companion"),
                "defaults"
            )),
            (format!("{main}/PricingConfig.kt"), 4, 12)
        );
        assert_eq!(
            at(class_to_source(
                &roots,
                &root,
                &jdt("PricingConfig"),
                "PricingConfig"
            )),
            (format!("{main}/PricingConfig.kt"), 2, 6)
        );
        // A member it can't find: the class.
        assert_eq!(
            at(class_to_source(
                &roots,
                &root,
                &jdt("PricingConfig"),
                "gone"
            )),
            (format!("{main}/PricingConfig.kt"), 2, 6)
        );
        // A class that isn't in Coqo's Kotlin folders (a library): unchanged.
        assert_eq!(class_to_source(&roots, &root, &jdt("Other"), "x"), None);
    }

    #[test]
    fn gradle_projects_and_compile_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("settings.gradle.kts"),
            "include(\"app\", \"lib\")",
        )
        .unwrap();
        let app = root.join("app");
        std::fs::create_dir_all(app.join("src/main/kotlin/com/acme")).unwrap();
        std::fs::write(app.join("build.gradle.kts"), "").unwrap();
        let lib = root.join("lib");
        std::fs::create_dir_all(lib.join("src/main/java")).unwrap();
        std::fs::write(lib.join("build.gradle"), "").unwrap();
        let file = app.join("src/main/kotlin/com/acme/A.kt");
        std::fs::write(&file, "class A").unwrap();

        assert_eq!(gradle_kotlin_modules(root), vec![app.clone()]);
        assert!(kotlin_modules(root).is_empty(), "no Maven module");
        assert_eq!(build_module(&file, root), Some(app.clone()));
        assert_eq!(
            build_module(&lib.join("src/main/java/B.java"), root),
            Some(lib.clone())
        );
        assert!(!gradle_compiled(&app));

        assert_eq!(
            gradle_compile_args(false, false),
            [
                "-q",
                "--console=plain",
                "--continue",
                "--offline",
                "compileKotlin"
            ]
        );
        assert_eq!(
            gradle_compile_args(true, true),
            [
                "-q",
                "--console=plain",
                "--continue",
                "compileKotlin",
                "compileTestKotlin"
            ]
        );
    }

    #[test]
    fn jdt_ls_hears_which_gradle_classes_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let m = tmp.path().to_path_buf();
        let main = m.join("build/classes/kotlin/main/com/acme");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::write(main.join("A.class"), class_bytes("A.kt", true)).unwrap();
        std::fs::write(main.join("Gone.class"), class_bytes("Gone.kt", true)).unwrap();
        let before = gradle_classes(std::slice::from_ref(&m));
        assert_eq!(before.len(), 2);
        assert!(gradle_compiled(&m));
        assert!(class_changes(&before, &before).is_empty());

        std::fs::write(main.join("A.class"), class_bytes("A2.kt", true)).unwrap();
        std::fs::remove_file(main.join("Gone.class")).unwrap();
        let test = m.join("build/classes/kotlin/test/com/acme");
        std::fs::create_dir_all(&test).unwrap();
        std::fs::write(test.join("ATest.class"), class_bytes("ATest.kt", true)).unwrap();
        let now = gradle_classes(std::slice::from_ref(&m));
        assert_eq!(
            class_changes(&before, &now),
            vec![
                (main.join("A.class"), FileChange::Changed),
                (main.join("Gone.class"), FileChange::Deleted),
                (test.join("ATest.class"), FileChange::Created),
            ]
        );
    }

    #[test]
    fn a_gradle_kotlin_class_maps_to_its_source() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::write(root.join("settings.gradle.kts"), "include(\"app\")").unwrap();
        let app = root.join("app");
        let src = app.join("src/main/kotlin/com/acme");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(app.join("build.gradle.kts"), "").unwrap();
        std::fs::write(
            src.join("Cart.kt"),
            "package com.acme\n\nclass Cart {\n    fun total() = 0\n}\n",
        )
        .unwrap();
        let lib = app.join("build/classes/kotlin/main/com/acme");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("Cart.class"), class_bytes("Cart.kt", true)).unwrap();
        let roots = vec![(RootId(1), root.clone())];
        // What JDT LS answers for a Kotlin class in the init script's library.
        let jdt = Location {
            target: Target::Virtual {
                scheme: "jdt".into(),
                name: "Cart.class".into(),
                binary_name: Some("com.acme.Cart".into()),
                archive: Some("main".into()),
                fetchable: true,
            },
            uri: "jdt://contents/main/com.acme/Cart.class".into(),
            range: TextRange::default(),
            selection: None,
            origin: None,
            server: "jdtls".into(),
        };
        let l = class_to_source(&roots, &root, &jdt, "total").expect("mapped");
        match l.target {
            Target::Workspace { path, .. } => {
                assert_eq!(path, "app/src/main/kotlin/com/acme/Cart.kt");
            }
            t => panic!("{t:?}"),
        }
        assert_eq!((l.range.start.line, l.range.start.col), (3, 8));
    }

    #[test]
    fn the_gradle_init_script_is_written_and_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("Application Support/jdtls");
        let path = gradle_init_script(&folder).unwrap();
        assert_eq!(path, folder.join(GRADLE_INIT_SCRIPT_FILE));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), GRADLE_INIT_SCRIPT);
        std::fs::write(&path, "stale").unwrap();
        gradle_init_script(&folder).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), GRADLE_INIT_SCRIPT);
        // The script adds the folders the glue compiles into and reads.
        for (f, _) in GRADLE_FOLDERS {
            assert!(GRADLE_INIT_SCRIPT.contains(f), "{f}");
        }
    }

    #[test]
    fn kotlin_uses_are_candidates_by_text() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("src/main/kotlin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("A.kt"),
            "fun subtotal() = 1\nval x = order.subtotal() + orderSubtotal\nval y = order.customerId\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("target/B.kt"), "order.subtotal()").unwrap();
        let file = dir.join("A.kt");
        assert_eq!(
            text_sites(root, &["subtotal".into()], 10),
            vec![(file.clone(), Pos::new(1, 14))],
            "not the Kotlin declaration of the same name, not build output"
        );
        assert_eq!(
            text_sites(root, &kotlin_names("getCustomerId"), 10),
            vec![(file, Pos::new(2, 14))]
        );
    }
}

/// `4g`, `1500m`: `v` when it is a valid `-Xmx` size (digits, then one of
/// `g G m M`), else `None`. Never slices inside a multi-byte character.
pub(crate) fn heap_size(v: &str) -> Option<&str> {
    let digits = v.strip_suffix(['g', 'G', 'm', 'M'])?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(v)
}

#[cfg(test)]
mod heap_size_tests {
    use super::heap_size;

    #[test]
    fn only_digits_and_a_unit_pass() {
        assert_eq!(heap_size("4g"), Some("4g"));
        assert_eq!(heap_size("512m"), Some("512m"));
        for bad in ["4\u{413}", "2\u{e9}", "", "G", "4", "g4", "4 g"] {
            assert_eq!(heap_size(bad), None, "{bad:?}");
        }
    }
}
