// SPDX-License-Identifier: Apache-2.0

use std::path::Path;

use coqo_protocol::methods::run::{RunSource, SHARED_FILE};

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

fn names(loaded: &config::Loaded) -> Vec<(&str, RunSource, &str)> {
    loaded
        .configs
        .iter()
        .map(|f| (f.config.name.as_str(), f.source, f.config.command.as_str()))
        .collect()
}

fn spec(name: &str, command: &str) -> Config {
    Config {
        name: name.into(),
        command: command.into(),
        ..Config::default()
    }
}

#[test]
fn saved_configurations_follow_the_files_and_hide_a_namesake() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        SHARED_FILE,
        "[[config]]\nname = \"API\"\ncommand = \"shared\"\n[[config]]\nname = \"Web\"\ncommand = \"web\"\n",
    );
    let mut loaded = config::load(root, root);
    loaded.merge(vec![spec("API", "mine"), spec("Mine", "x")]);
    assert_eq!(
        names(&loaded),
        [
            ("API", RunSource::Coqo, "mine"),
            ("Web", RunSource::File, "web"),
            ("Mine", RunSource::Coqo, "x"),
        ]
    );
    // The hidden one is said, in words.
    assert_eq!(loaded.problems.len(), 1);
    assert_eq!(loaded.problems[0].config.as_deref(), Some("API"));
    // The trust request lists the file's commands, not Coqo's.
    let shared = loaded.shared.unwrap();
    assert_eq!(shared.commands[0].command, "shared");
    assert_eq!(
        shared.hash,
        config::hash(&std::fs::read(root.join(SHARED_FILE)).unwrap())
    );
    assert_eq!(loaded.file, Some(root.join(SHARED_FILE)));
    // Each carries its spec, for the edit form.
    let wire = config::Loaded {
        configs: vec![
            config::Found {
                config: spec("A", "a"),
                source: RunSource::File,
            },
            config::Found {
                config: spec("B", "b"),
                source: RunSource::Coqo,
            },
        ],
        ..Default::default()
    }
    .wire();
    assert_eq!(wire[0].spec.as_ref().unwrap().command, "a");
    assert_eq!(wire[1].spec.as_ref().unwrap().command, "b");
}

#[test]
fn a_checkout_without_the_file_uses_the_main_checkouts() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    let linked = dir.path().join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    write(
        &main,
        SHARED_FILE,
        "[[config]]\nname = \"API\"\ncommand = \"main's\"\n",
    );
    let loaded = config::load(&linked, &main);
    assert_eq!(names(&loaded), [("API", RunSource::File, "main's")]);
    assert_eq!(loaded.file, Some(main.join(SHARED_FILE)));
    assert_eq!(
        loaded.shared.unwrap().hash,
        config::hash(&std::fs::read(main.join(SHARED_FILE)).unwrap())
    );
    // Its own checkout's file is its branch's: that one counts.
    write(
        &linked,
        SHARED_FILE,
        "[[config]]\nname = \"Web\"\ncommand = \"branch's\"\n",
    );
    let loaded = config::load(&linked, &main);
    assert_eq!(names(&loaded), [("Web", RunSource::File, "branch's")]);
}

#[test]
fn editing_the_file_keeps_comments_and_other_tables() {
    let text = "# Our services\n\n[[config]]\nname = \"API\" # the backend\ncommand = \"api\"\n\n\
                [[config]]\nname = \"Web\"\ncommand = \"web\"\n";
    let mut add = spec("Worker", "work --port ${PORT}");
    add.cwd = Some("svc".into());
    add.env.insert("A".into(), "b ${WORKTREE}".into());
    let out = config::edit_file(text, Some("Web"), Some(&add)).unwrap();
    assert!(out.starts_with("# Our services\n"), "{out}");
    assert!(out.contains("name = \"API\" # the backend"), "{out}");
    let parsed = parse(&out, SHARED_FILE);
    assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
    let got: Vec<&str> = parsed.configs.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(got, ["API", "Worker"]);
    assert_eq!(parsed.configs[1], add);
    // A new file.
    let out = config::edit_file("", None, Some(&spec("API", "api"))).unwrap();
    assert_eq!(parse(&out, SHARED_FILE).configs, [spec("API", "api")]);
    // Never rewrites what it cannot read.
    assert!(config::edit_file("not toml [", None, Some(&add)).is_err());
}

#[test]
fn the_store_keeps_each_projects_list_in_order() {
    let store = super::store::RunStore::in_memory();
    store.save("p", None, &spec("API", "a")).unwrap();
    store.save("p", None, &spec("Web", "w")).unwrap();
    store.save("q", None, &spec("Other", "o")).unwrap();
    // A rename keeps its place.
    let mut renamed = spec("Backend", "b");
    renamed.env.insert("K".into(), "v".into());
    store.save("p", Some("API"), &renamed).unwrap();
    let got = store.list("p").unwrap();
    assert_eq!(got, [renamed, spec("Web", "w")]);
    assert!(store.remove("p", "Web").unwrap());
    assert!(!store.remove("p", "Web").unwrap());
    assert_eq!(store.list("p").unwrap().len(), 1);
    assert_eq!(store.list("q").unwrap(), [spec("Other", "o")]);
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

#[test]
fn a_ready_pattern_is_read_checked_and_written() {
    let parsed = config::parse(
        "[[config]]\nname = \"Api\"\ncommand = \"api\"\nready = 'listening on \\d+'\n\
         [[config]]\nname = \"Bad\"\ncommand = \"x\"\nready = \"(\"\n",
        ".coqo/run.toml",
    );
    assert_eq!(parsed.configs.len(), 1);
    let api = &parsed.configs[0];
    assert_eq!(api.ready.as_deref(), Some(r"listening on \d+"));
    assert!(
        api.ready_pattern()
            .unwrap()
            .unwrap()
            .is_match("listening on 8080")
    );
    assert_eq!(parsed.problems.len(), 1);
    assert!(
        parsed.problems[0].message.contains("`ready`"),
        "{:?}",
        parsed.problems
    );
    // The spec carries it both ways, an empty one is none.
    assert_eq!(Config::from_spec(api.spec()), *api);
    let mut blank = api.spec();
    blank.ready = Some("  ".into());
    assert_eq!(Config::from_spec(blank).ready, None);
    // Writing it keeps it.
    let out = config::edit_file("", None, Some(api)).unwrap();
    let back = config::parse(&out, ".coqo/run.toml");
    assert_eq!(back.configs, std::slice::from_ref(api));
}
