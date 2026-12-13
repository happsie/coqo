// SPDX-License-Identifier: Apache-2.0

use std::path::Path;

use coqo_protocol::methods::run::{PERSONAL_FILE, RunSource, SHARED_FILE};

use super::config::{self, Config, parse, parse_env_file};
use super::trust::TrustStore;

const EXAMPLE: &str = r#"
[[config]]
name = "API"
command = "cargo run -p api -- --port ${PORT}"
cwd = "services/api"
before = "cargo build -p api"
env_file = "services/api/.env"
env = { RUST_LOG = "info", PUBLIC_URL = "http://localhost:${PORT}" }

[[config]]
name = "Web"
command = "npm run dev"

[[config]]
name = "Worker"
command = "make worker"
port = true
"#;

#[test]
fn parses_the_adr_example() {
    let parsed = parse(EXAMPLE, SHARED_FILE);
    assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
    let names: Vec<&str> = parsed.configs.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["API", "Web", "Worker"]);
    let api = &parsed.configs[0];
    assert_eq!(api.cwd(), "services/api");
    assert_eq!(api.env["RUST_LOG"], "info");
    assert!(api.wants_port());
    assert_eq!(parsed.configs[1].cwd(), ".");
    assert!(!parsed.configs[1].wants_port());
    assert!(parsed.configs[2].wants_port(), "port = true");
}

#[test]
fn port_is_wanted_wherever_port_is_mentioned() {
    let with = |f: fn(&mut Config)| {
        let mut c = Config {
            name: "x".into(),
            command: "run".into(),
            ..Config::default()
        };
        f(&mut c);
        c.wants_port()
    };
    assert!(!with(|_| {}));
    assert!(with(|c| c.command = "serve --port ${PORT}".into()));
    assert!(with(|c| c.before = Some("echo ${PORT}".into())));
    assert!(with(|c| {
        c.env
            .insert("URL".into(), "http://localhost:${PORT}".into());
    }));
}

#[test]
fn the_pre_run_step_gates_the_command() {
    let mut c = Config {
        name: "x".into(),
        command: "echo run".into(),
        ..Config::default()
    };
    assert_eq!(c.script(), "echo run");
    c.before = Some("make build".into());
    assert_eq!(c.script(), "{ make build\n} || exit $?\necho run");
}

#[test]
fn bad_configurations_are_problems_and_good_ones_stay() {
    let text = r#"
oops = 1

[[config]]
name = "Good"
command = "true"

[[config]]
name = "Typo"
comand = "true"

[[config]]
name = "Escapes"
command = "true"
cwd = "../elsewhere"

[[config]]
name = "Absolute"
command = "true"
env_file = "/etc/passwd"

[[config]]
name = "Good"
command = "again"

[[config]]
name = ""
command = "true"

[[config]]
name = "Env"
command = "true"
env = { "1BAD" = "x" }
"#;
    let parsed = parse(text, SHARED_FILE);
    let names: Vec<&str> = parsed.configs.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Good"]);
    let about: Vec<Option<&str>> = parsed
        .problems
        .iter()
        .map(|p| p.config.as_deref())
        .collect();
    assert_eq!(
        about,
        [
            None,
            Some("Typo"),
            Some("Escapes"),
            Some("Absolute"),
            Some("Good"),
            Some(""),
            Some("Env")
        ]
    );
    assert!(parsed.problems[0].message.contains("oops"));
    assert!(
        parsed.problems[1].message.contains("comand"),
        "{:?}",
        parsed.problems[1]
    );
    assert!(parsed.problems.iter().all(|p| p.file == SHARED_FILE));
}

#[test]
fn a_file_that_is_not_toml_is_one_problem() {
    let parsed = parse("[[config]\nname=", SHARED_FILE);
    assert!(parsed.configs.is_empty());
    assert_eq!(parsed.problems.len(), 1);
    assert_eq!(parsed.problems[0].config, None);
}

#[test]
fn env_files() {
    let text = "# comment\n\nA=1\nexport B = two \nC=\"quoted # not a comment\"\nD='single'\nE=plain # comment\nnot an assignment\n9X=bad\nF=\n";
    assert_eq!(
        parse_env_file(text),
        [
            ("A".into(), "1".into()),
            ("B".into(), "two".into()),
            ("C".into(), "quoted # not a comment".into()),
            ("D".into(), "single".into()),
            ("E".into(), "plain".into()),
            ("F".into(), String::new()),
        ]
        .map(|(k, v): (String, String)| (k, v))
    );
}

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn personal_configurations_add_and_replace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        SHARED_FILE,
        "[[config]]\nname = \"API\"\ncommand = \"shared\"\n[[config]]\nname = \"Web\"\ncommand = \"web\"\n",
    );
    write(
        root,
        PERSONAL_FILE,
        "[[config]]\nname = \"API\"\ncommand = \"mine\"\n[[config]]\nname = \"Mine\"\ncommand = \"x\"\n",
    );
    let loaded = config::load(root, None, |_, _| false);
    let got: Vec<(&str, RunSource, &str)> = loaded
        .configs
        .iter()
        .map(|f| (f.config.name.as_str(), f.source, f.config.command.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("API", RunSource::Personal, "mine"),
            ("Web", RunSource::Shared, "web"),
            ("Mine", RunSource::Personal, "x"),
        ]
    );
    // The trust request lists the shared file's commands, not the overrides.
    let shared = loaded.shared.unwrap();
    assert_eq!(shared.commands[0].command, "shared");
    assert_eq!(
        shared.hash,
        config::hash(&std::fs::read(root.join(SHARED_FILE)).unwrap())
    );
    assert_eq!(loaded.personal_file, Some(root.join(PERSONAL_FILE)));
}

#[test]
fn a_linked_worktree_uses_the_main_worktrees_personal_file() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    let linked = dir.path().join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    write(
        &main,
        PERSONAL_FILE,
        "[[config]]\nname = \"Mine\"\ncommand = \"x\"\n",
    );
    let loaded = config::load(&linked, Some(&main), |_, _| false);
    assert_eq!(loaded.configs.len(), 1);
    assert_eq!(loaded.personal_file, Some(main.join(PERSONAL_FILE)));
    assert!(loaded.shared.is_none());
    // Its own file wins.
    write(
        &linked,
        PERSONAL_FILE,
        "[[config]]\nname = \"Own\"\ncommand = \"y\"\n",
    );
    let loaded = config::load(&linked, Some(&main), |_, _| false);
    assert_eq!(loaded.configs[0].config.name, "Own");
}

#[test]
fn a_tracked_personal_file_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        PERSONAL_FILE,
        "[[config]]\nname = \"Mine\"\ncommand = \"x\"\n",
    );
    let loaded = config::load(dir.path(), None, |_, file| file == PERSONAL_FILE);
    assert!(loaded.configs.is_empty());
    assert_eq!(loaded.problems.len(), 1);
    assert!(loaded.problems[0].message.contains("git tracks"));
}

#[test]
fn git_tracks_only_committed_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    write(root, PERSONAL_FILE, "x");
    assert!(!super::git_tracks(root, PERSONAL_FILE));
    git(&["add", PERSONAL_FILE]);
    assert!(super::git_tracks(root, PERSONAL_FILE));
}

#[test]
fn trust_is_per_project_and_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run").join("trust.json");
    let store = TrustStore::open(path.clone());
    assert!(!store.is_trusted("p", "h1"));
    store.trust("p", "h1").unwrap();
    store.trust("p", "h2").unwrap();
    assert!(store.is_trusted("p", "h1") && store.is_trusted("p", "h2"));
    assert!(!store.is_trusted("q", "h1"));
    let again = TrustStore::open(path);
    assert!(again.is_trusted("p", "h2"));
}
