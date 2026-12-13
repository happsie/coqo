// SPDX-License-Identifier: Apache-2.0

//! Run configurations Coqo suggests from a worktree's build files (ADR
//! 0066, v2, #1319): `package.json` scripts, cargo binaries, Spring Boot
//! under Maven or Gradle, `docker compose`, Makefile targets and `Procfile`
//! entries.
//!
//! Detection only reads files: it never runs a command (no `npm`, `cargo
//! metadata` or `gradle` to ask), never writes, and a suggestion is saved
//! only when the user accepts it (`run/save`). It looks at the worktree
//! root and the folders up to [`MAX_DEPTH`] under it, skipping hidden
//! folders and build output, so a monorepo's `web/` and `services/api/`
//! are found without walking the whole tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use coqo_protocol::methods::run::{RunConfigSpec, RunSuggestion};

use super::config::PORT_VAR;

/// How deep under the root build files are looked for.
pub const MAX_DEPTH: usize = 2;

/// The most folders looked at, so a huge tree costs a bounded time.
const MAX_DIRS: usize = 400;

/// The `package.json` scripts that start something to look at.
const NPM_SCRIPTS: [&str; 3] = ["dev", "start", "serve"];

/// The Makefile targets that start something, rather than build or test.
const MAKE_TARGETS: [&str; 7] = ["run", "dev", "serve", "server", "start", "up", "watch"];

/// Folders never looked into.
const SKIP_DIRS: [&str; 9] = [
    "node_modules",
    "target",
    "build",
    "dist",
    "out",
    "vendor",
    "venv",
    "__pycache__",
    "coverage",
];

/// Every suggestion for the worktree at `root`, in a stable order: by
/// folder (the root first), then by kind. Names may repeat; the service
/// makes them unique against the project's.
pub fn detect(root: &Path) -> Vec<RunSuggestion> {
    let mut out = Vec::new();
    let cargo_workspace = read(&root.join("Cargo.toml"))
        .and_then(|t| t.parse::<toml::Table>().ok())
        .is_some_and(|t| t.contains_key("workspace"));
    for dir in folders(root) {
        let rel = rel_of(root, &dir);
        npm(&dir, &rel, &mut out);
        cargo(&dir, &rel, cargo_workspace, &mut out);
        maven(root, &dir, &rel, &mut out);
        gradle(root, &dir, &rel, &mut out);
        if rel.is_empty() {
            compose(&dir, &mut out);
            make(&dir, &mut out);
            procfile(&dir, &mut out);
        }
    }
    out
}

/// The root and the folders under it, up to [`MAX_DEPTH`], sorted, the
/// root first.
fn folders(root: &Path) -> Vec<PathBuf> {
    let mut all = vec![root.to_path_buf()];
    let mut level = vec![root.to_path_buf()];
    for _ in 0..MAX_DEPTH {
        let mut next = Vec::new();
        for dir in &level {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut subdirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_ref())
                })
                .map(|e| e.path())
                .collect();
            subdirs.sort();
            next.extend(subdirs);
        }
        next.truncate(MAX_DIRS.saturating_sub(all.len()));
        all.extend(next.iter().cloned());
        level = next;
    }
    all
}

fn read(path: &Path) -> Option<String> {
    // Build files are small; a huge one is not one.
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// `dir` relative to `root`, `/`-separated; empty for the root.
fn rel_of(root: &Path, dir: &Path) -> String {
    dir.strip_prefix(root)
        .map(|r| {
            r.iter()
                .map(|c| c.to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default()
}

fn file_in(rel: &str, file: &str) -> String {
    if rel.is_empty() {
        file.to_owned()
    } else {
        format!("{rel}/{file}")
    }
}

/// A name: the folder's last part before `what` outside the root.
fn named(rel: &str, what: &str) -> String {
    match rel.rsplit('/').next().filter(|s| !s.is_empty()) {
        Some(folder) => format!("{folder} {what}"),
        None => what.to_owned(),
    }
}

fn suggestion(name: String, command: String, rel: &str, from: String) -> RunSuggestion {
    RunSuggestion {
        spec: RunConfigSpec {
            name,
            command,
            cwd: (!rel.is_empty()).then(|| rel.to_owned()),
            ..RunConfigSpec::default()
        },
        from,
    }
}

/// `dev`, `start` and `serve` scripts, run with the package manager the
/// folder's lock file names. They get a `PORT`, the convention most dev
/// servers follow.
fn npm(dir: &Path, rel: &str, out: &mut Vec<RunSuggestion>) {
    let Some(text) = read(&dir.join("package.json")) else {
        return;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let Some(scripts) = json.get("scripts").and_then(|s| s.as_object()) else {
        return;
    };
    let runner = if dir.join("pnpm-lock.yaml").exists() {
        "pnpm run"
    } else if dir.join("yarn.lock").exists() {
        "yarn run"
    } else if dir.join("bun.lockb").exists() || dir.join("bun.lock").exists() {
        "bun run"
    } else {
        "npm run"
    };
    for script in NPM_SCRIPTS {
        if scripts.get(script).and_then(|s| s.as_str()).is_none() {
            continue;
        }
        let mut s = suggestion(
            named(rel, script),
            format!("{runner} {script}"),
            rel,
            file_in(rel, "package.json"),
        );
        s.spec.port = true;
        out.push(s);
    }
}

/// A package's binaries: `src/main.rs` and its `[[bin]]` tables. In a
/// cargo workspace they run from the root with `-p`.
fn cargo(dir: &Path, rel: &str, in_workspace: bool, out: &mut Vec<RunSuggestion>) {
    let Some(text) = read(&dir.join("Cargo.toml")) else {
        return;
    };
    let Ok(manifest) = text.parse::<toml::Table>() else {
        return;
    };
    let Some(package) = manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
    else {
        return;
    };
    let mut bins: Vec<String> = manifest
        .get("bin")
        .and_then(|b| b.as_array())
        .map(|bins| {
            bins.iter()
                .filter_map(|b| b.get("name").and_then(|n| n.as_str()).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let main = dir.join("src/main.rs").is_file();
    if main && !bins.iter().any(|b| b == package) {
        bins.insert(0, package.to_owned());
    }
    if bins.is_empty() {
        return;
    }
    // A member of the root's workspace runs from the root.
    let (base, cwd) = if in_workspace {
        (format!("cargo run -p {package}"), "")
    } else {
        ("cargo run".to_owned(), rel)
    };
    let several = bins.len() > 1;
    for bin in bins {
        let command = if several {
            format!("{base} --bin {bin}")
        } else {
            base.clone()
        };
        out.push(suggestion(bin, command, cwd, file_in(rel, "Cargo.toml")));
    }
}

/// A command for the wrapper script `name` (`mvnw`, `gradlew`) when the
/// folder or the root has one, else `tool`.
fn wrapper(root: &Path, dir: &Path, name: &str, tool: &str) -> String {
    if dir.join(name).is_file() {
        format!("./{name}")
    } else if root.join(name).is_file() {
        format!("\"$WORKTREE/{name}\"")
    } else {
        tool.to_owned()
    }
}

/// Spring Boot under Maven: `spring-boot:run` in the module, with
/// `SERVER_PORT` from Coqo's port.
fn maven(root: &Path, dir: &Path, rel: &str, out: &mut Vec<RunSuggestion>) {
    let Some(text) = read(&dir.join("pom.xml")) else {
        return;
    };
    if !text.contains("spring-boot-maven-plugin") {
        return;
    }
    let mvn = wrapper(root, dir, "mvnw", "mvn");
    let mut s = suggestion(
        named(rel, "Spring Boot"),
        format!("{mvn} spring-boot:run"),
        rel,
        file_in(rel, "pom.xml"),
    );
    s.spec.env = BTreeMap::from([("SERVER_PORT".to_owned(), PORT_VAR.to_owned())]);
    out.push(s);
}

/// Spring Boot under Gradle: `bootRun` in the project, with
/// `SERVER_PORT` from Coqo's port.
fn gradle(root: &Path, dir: &Path, rel: &str, out: &mut Vec<RunSuggestion>) {
    let (file, text) = match ["build.gradle.kts", "build.gradle"]
        .iter()
        .find_map(|f| Some((*f, read(&dir.join(f))?)))
    {
        Some(found) => found,
        None => return,
    };
    if !text.contains("org.springframework.boot") {
        return;
    }
    let gradle = wrapper(root, dir, "gradlew", "gradle");
    let mut s = suggestion(
        named(rel, "Spring Boot"),
        format!("{gradle} bootRun"),
        rel,
        file_in(rel, file),
    );
    s.spec.env = BTreeMap::from([("SERVER_PORT".to_owned(), PORT_VAR.to_owned())]);
    out.push(s);
}

/// `docker compose up` for a compose file at the root.
fn compose(dir: &Path, out: &mut Vec<RunSuggestion>) {
    let found = [
        "compose.yaml",
        "compose.yml",
        "docker-compose.yaml",
        "docker-compose.yml",
    ]
    .into_iter()
    .find(|f| dir.join(f).is_file());
    if let Some(file) = found {
        out.push(suggestion(
            "docker compose".to_owned(),
            "docker compose up".to_owned(),
            "",
            file.to_owned(),
        ));
    }
}

/// The root Makefile's targets that start something ([`MAKE_TARGETS`]).
fn make(dir: &Path, out: &mut Vec<RunSuggestion>) {
    let Some((file, text)) = ["GNUmakefile", "Makefile", "makefile"]
        .into_iter()
        .find_map(|f| Some((f, read(&dir.join(f))?)))
    else {
        return;
    };
    let mut seen = Vec::new();
    for line in text.lines() {
        if line.starts_with(['\t', ' ', '#', '.']) {
            continue;
        }
        let Some((targets, rest)) = line.split_once(':') else {
            continue;
        };
        // `NAME := value` and `NAME ::= value` are assignments.
        if rest.starts_with('=') || rest.starts_with(":=") {
            continue;
        }
        for target in targets.split_whitespace() {
            if MAKE_TARGETS.contains(&target) && !seen.contains(&target) {
                seen.push(target);
                out.push(suggestion(
                    format!("make {target}"),
                    format!("make {target}"),
                    "",
                    file.to_owned(),
                ));
            }
        }
    }
}

/// Every `name: command` line of the root `Procfile`. One that says
/// `$PORT` gets a port.
fn procfile(dir: &Path, out: &mut Vec<RunSuggestion>) {
    let Some(text) = read(&dir.join("Procfile")) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((name, command)) = line.split_once(':') else {
            continue;
        };
        let (name, command) = (name.trim(), command.trim());
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid || command.is_empty() {
            continue;
        }
        let mut s = suggestion(
            name.to_owned(),
            command.to_owned(),
            "",
            "Procfile".to_owned(),
        );
        s.spec.port = command.contains("$PORT") || command.contains(PORT_VAR);
        out.push(s);
    }
}

/// `suggestions` without the ones the project has already (`existing`:
/// name, command and directory; the same command in the same directory),
/// named uniquely against them and each other (`web dev 2`).
pub fn fresh(
    suggestions: Vec<RunSuggestion>,
    existing: &[(String, String, String)],
) -> Vec<RunSuggestion> {
    let mut names: Vec<String> = existing.iter().map(|(n, _, _)| n.clone()).collect();
    let mut out = Vec::new();
    for mut s in suggestions {
        let cwd = s.spec.cwd.clone().unwrap_or_else(|| ".".into());
        if existing
            .iter()
            .any(|(_, command, c)| *command == s.spec.command && *c == cwd)
        {
            continue;
        }
        let base = s.spec.name.clone();
        let mut n = 1;
        while names.contains(&s.spec.name) {
            n += 1;
            s.spec.name = format!("{base} {n}");
        }
        names.push(s.spec.name.clone());
        out.push(s);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// (name, command, cwd, from)
    fn brief(s: &RunSuggestion) -> (String, String, String, String) {
        (
            s.spec.name.clone(),
            s.spec.command.clone(),
            s.spec.cwd.clone().unwrap_or_else(|| ".".into()),
            s.from.clone(),
        )
    }

    fn b(name: &str, command: &str, cwd: &str, from: &str) -> (String, String, String, String) {
        (name.into(), command.into(), cwd.into(), from.into())
    }

    #[test]
    fn package_json_scripts_with_the_lock_files_runner() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "package.json",
            r#"{"scripts": {"dev": "vite", "build": "vite build", "start": "node ."}}"#,
        );
        write(root, "web/package.json", r#"{"scripts": {"serve": "x"}}"#);
        write(root, "web/pnpm-lock.yaml", "");
        write(
            root,
            "node_modules/pkg/package.json",
            r#"{"scripts": {"dev": "x"}}"#,
        );
        write(root, "broken/package.json", "{ not json");
        let found = detect(root);
        assert_eq!(
            found.iter().map(brief).collect::<Vec<_>>(),
            [
                b("dev", "npm run dev", ".", "package.json"),
                b("start", "npm run start", ".", "package.json"),
                b("web serve", "pnpm run serve", "web", "web/package.json"),
            ]
        );
        assert!(found.iter().all(|s| s.spec.port));
    }

    #[test]
    fn cargo_binaries_alone_and_in_a_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "tool/Cargo.toml", "[package]\nname = \"tool\"\n");
        write(root, "tool/src/main.rs", "fn main() {}");
        write(root, "lib/Cargo.toml", "[package]\nname = \"lib\"\n");
        write(root, "lib/src/lib.rs", "");
        assert_eq!(
            detect(root).iter().map(brief).collect::<Vec<_>>(),
            [b("tool", "cargo run", "tool", "tool/Cargo.toml")]
        );

        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\n",
        );
        write(
            root,
            "crates/api/Cargo.toml",
            "[package]\nname = \"api\"\n[[bin]]\nname = \"api-admin\"\npath = \"src/admin.rs\"\n",
        );
        write(root, "crates/api/src/main.rs", "fn main() {}");
        std::fs::remove_dir_all(root.join("tool")).unwrap();
        assert_eq!(
            detect(root).iter().map(brief).collect::<Vec<_>>(),
            [
                b(
                    "api",
                    "cargo run -p api --bin api",
                    ".",
                    "crates/api/Cargo.toml"
                ),
                b(
                    "api-admin",
                    "cargo run -p api --bin api-admin",
                    ".",
                    "crates/api/Cargo.toml"
                ),
            ]
        );
    }

    #[test]
    fn spring_boot_under_maven_and_gradle_gets_server_port() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "mvnw", "");
        write(root, "pom.xml", "<modules><module>app</module></modules>");
        write(
            root,
            "app/pom.xml",
            "<plugin><artifactId>spring-boot-maven-plugin</artifactId></plugin>",
        );
        write(
            root,
            "svc/build.gradle.kts",
            "plugins { id(\"org.springframework.boot\") version \"3.3.0\" }",
        );
        write(root, "svc/gradlew", "");
        write(root, "plain/build.gradle", "apply plugin: 'java'");
        let found = detect(root);
        assert_eq!(
            found.iter().map(brief).collect::<Vec<_>>(),
            [
                b(
                    "app Spring Boot",
                    "\"$WORKTREE/mvnw\" spring-boot:run",
                    "app",
                    "app/pom.xml"
                ),
                b(
                    "svc Spring Boot",
                    "./gradlew bootRun",
                    "svc",
                    "svc/build.gradle.kts"
                ),
            ]
        );
        for s in &found {
            assert_eq!(
                s.spec.env.get("SERVER_PORT").map(String::as_str),
                Some(PORT_VAR)
            );
        }
    }

    #[test]
    fn compose_make_targets_and_procfile_entries_at_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "compose.yaml", "services: {}\n");
        write(
            root,
            "Makefile",
            ".PHONY: run test\nCC := gcc\nbuild:\n\tcc x\nrun dev: build\n\t./x\n\
             test:\n\tcheck\nserve:\n\tx\n# watch:\n",
        );
        write(
            root,
            "Procfile",
            "web: bundle exec puma -p $PORT\nworker: bin/worker\n# old: x\nbad line\n",
        );
        // Only at the root.
        write(root, "sub/Procfile", "x: y\n");
        let found = detect(root);
        assert_eq!(
            found.iter().map(brief).collect::<Vec<_>>(),
            [
                b("docker compose", "docker compose up", ".", "compose.yaml"),
                b("make run", "make run", ".", "Makefile"),
                b("make dev", "make dev", ".", "Makefile"),
                b("make serve", "make serve", ".", "Makefile"),
                b("web", "bundle exec puma -p $PORT", ".", "Procfile"),
                b("worker", "bin/worker", ".", "Procfile"),
            ]
        );
        let web = found.iter().find(|s| s.spec.name == "web").unwrap();
        assert!(web.spec.port);
        let worker = found.iter().find(|s| s.spec.name == "worker").unwrap();
        assert!(!worker.spec.port);
    }

    #[test]
    fn deep_hidden_and_build_folders_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "a/b/c/package.json", r#"{"scripts": {"dev": "x"}}"#);
        write(root, ".hidden/package.json", r#"{"scripts": {"dev": "x"}}"#);
        write(root, "target/package.json", r#"{"scripts": {"dev": "x"}}"#);
        write(root, "a/b/package.json", r#"{"scripts": {"dev": "x"}}"#);
        assert_eq!(
            detect(root).iter().map(brief).collect::<Vec<_>>(),
            [b("b dev", "npm run dev", "a/b", "a/b/package.json")]
        );
    }

    #[test]
    fn fresh_drops_what_exists_and_makes_names_unique() {
        let s = |name: &str, command: &str| RunSuggestion {
            spec: RunConfigSpec {
                name: name.into(),
                command: command.into(),
                ..RunConfigSpec::default()
            },
            from: "x".into(),
        };
        let existing = vec![("dev".to_owned(), "npm run dev".to_owned(), ".".to_owned())];
        let out = fresh(
            vec![
                s("dev", "npm run dev"),
                s("dev", "pnpm run dev"),
                s("web", "a"),
                s("web", "b"),
            ],
            &existing,
        );
        let names: Vec<_> = out.iter().map(|s| s.spec.name.as_str()).collect();
        assert_eq!(names, ["dev 2", "web", "web 2"]);
    }

    #[test]
    fn nothing_found_in_an_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert!(detect(dir.path()).is_empty());
    }
}
