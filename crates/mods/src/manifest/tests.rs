// SPDX-License-Identifier: Apache-2.0

//! Every rule of ADR 0055's manifest field table: a valid example and an
//! invalid one per field, warnings against errors, and every problem
//! collected.

use super::*;

/// The ADR's example manifest.
const FULL: &str = r#"
api = 1
id = "acme.deploys"
name = "Deploys"
version = "0.3.0"
description = "Recent deploys and their status, with retry."
authors = ["Acme Platform Team"]
homepage = "https://github.com/acme/coqo-deploys"
run = ["node", "main.js"]

[permissions]
coqo = ["workspace.read", "git.read", "keychain"]
network = ["deploys.acme.example"]
processes = ["kubectl"]
files = ["~/.kube/config"]

[[tabs]]
id = "dashboard"
title = "Deploys"
icon = "layout-grid"

[[panes]]
id = "recent"
title = "Deploys"
order = 50

[[commands]]
id = "open-dashboard"
title = "Deploys: Open dashboard"
tab = "dashboard"

[[commands]]
id = "refresh"
title = "Deploys: Refresh"

[[status_items]]
id = "last"
side = "end"
order = 50

[[tools]]
name = "recent_deploys"
description = "List the latest deploys of this workspace's services and their status."
input_schema = { type = "object", properties = { limit = { type = "integer" } } }
"#;

/// The required fields, each overridable.
const REQUIRED: &[(&str, &str)] = &[
    ("api", "1"),
    ("id", "\"acme.deploys\""),
    ("name", "\"Deploys\""),
    ("version", "\"0.3.0\""),
    ("run", "[\"node\", \"main.js\"]"),
];

/// A manifest of the required fields, with `set` replacing (or, with
/// `None`, removing) some, plus top-level `extra` lines and then `tables`.
fn doc(set: &[(&str, Option<&str>)], tables: &str) -> String {
    let mut out = String::new();
    for (key, value) in REQUIRED {
        match set.iter().find(|(k, _)| k == key) {
            Some((_, Some(v))) => out.push_str(&format!("{key} = {v}\n")),
            Some((_, None)) => {}
            None => out.push_str(&format!("{key} = {value}\n")),
        }
    }
    for (key, value) in set {
        if let (false, Some(v)) = (REQUIRED.iter().any(|(k, _)| k == key), value) {
            out.push_str(&format!("{key} = {v}\n"));
        }
    }
    out.push_str(tables);
    out
}

fn with(key: &str, value: &str) -> String {
    doc(&[(key, Some(value))], "")
}

fn without(key: &str) -> String {
    doc(&[(key, None)], "")
}

fn tables(tables: &str) -> String {
    doc(&[], tables)
}

#[track_caller]
fn valid(text: &str) -> Manifest {
    let checked = parse(text);
    assert!(
        !checked.has_errors(),
        "unexpected errors: {:?}\n{text}",
        checked.problems
    );
    checked.manifest.expect("a manifest")
}

/// Asserts the text has an error at `field` (and so no manifest).
#[track_caller]
fn invalid(text: &str, field: &str) -> Problem {
    let checked = parse(text);
    assert!(
        checked.manifest.is_none(),
        "no manifest with errors:\n{text}"
    );
    checked
        .errors()
        .find(|p| p.field == field)
        .unwrap_or_else(|| panic!("no error at `{field}`: {:?}\n{text}", checked.problems))
        .clone()
}

#[test]
fn the_adr_example_is_valid_with_no_problems() {
    let checked = parse(FULL);
    assert_eq!(checked.problems, vec![]);
    let m = checked.manifest.unwrap();
    assert_eq!(m.api, 1);
    assert_eq!(m.id, "acme.deploys");
    assert_eq!(m.name, "Deploys");
    assert_eq!(m.version, semver::Version::new(0, 3, 0));
    assert_eq!(
        m.description.as_deref(),
        Some("Recent deploys and their status, with retry.")
    );
    assert_eq!(m.authors, ["Acme Platform Team"]);
    assert_eq!(
        m.homepage.as_deref(),
        Some("https://github.com/acme/coqo-deploys")
    );
    assert_eq!(m.run, ["node", "main.js"]);
    assert_eq!(
        m.permissions,
        Permissions {
            coqo: vec![
                Permission::WorkspaceRead,
                Permission::GitRead,
                Permission::Keychain
            ],
            network: vec!["deploys.acme.example".into()],
            processes: vec!["kubectl".into()],
            files: vec!["~/.kube/config".into()],
        }
    );
    assert_eq!(
        m.tabs,
        [Tab {
            id: "dashboard".into(),
            title: "Deploys".into(),
            icon: Some("layout-grid".into()),
        }]
    );
    assert_eq!(
        m.panes,
        [Pane {
            id: "recent".into(),
            title: "Deploys".into(),
            order: 50,
            icon: None,
        }]
    );
    assert_eq!(m.commands.len(), 2);
    assert_eq!(m.commands[0].tab.as_deref(), Some("dashboard"));
    assert_eq!(m.commands[1].tab, None);
    assert_eq!(
        m.status_items,
        [StatusItem {
            id: "last".into(),
            side: Side::End,
            order: 50,
        }]
    );
    assert_eq!(m.tools[0].name, "recent_deploys");
    assert_eq!(
        m.tools[0].input_schema,
        serde_json::json!({ "type": "object", "properties": { "limit": { "type": "integer" } } })
    );
}

#[test]
fn only_the_required_fields_are_required() {
    let m = valid(&doc(&[], ""));
    assert_eq!(m.description, None);
    assert_eq!(m.homepage, None);
    assert!(m.authors.is_empty());
    assert_eq!(m.permissions, Permissions::default());
    assert!(m.tabs.is_empty() && m.panes.is_empty() && m.commands.is_empty());
    assert!(m.status_items.is_empty() && m.tools.is_empty());
    for key in ["api", "id", "name", "version", "run"] {
        let p = invalid(&without(key), key);
        assert!(p.message.contains("required"), "{key}: {p}");
    }
}

#[test]
fn api() {
    assert_eq!(valid(&with("api", "1")).api, 1);
    invalid(&with("api", "\"1\""), "api");
    invalid(&with("api", "0"), "api");
    invalid(&with("api", "-1"), "api");
    // A newer api: "needs a newer Coqo", and nothing else is checked, since
    // its other fields may mean something this Coqo doesn't know.
    let text = doc(
        &[("api", Some("2")), ("id", Some("\"bad\""))],
        "[[later]]\nx = 1\n",
    );
    let checked = parse(&text);
    assert!(checked.manifest.is_none());
    assert_eq!(checked.problems.len(), 1, "{:?}", checked.problems);
    assert_eq!(checked.problems[0].field, "api");
    assert!(checked.problems[0].message.contains("needs a newer Coqo"));
}

#[test]
fn id() {
    for id in ["acme.deploys", "a.b", "a1.b-2.c3", "me.scratchpad-mod"] {
        assert_eq!(valid(&with("id", &format!("\"{id}\""))).id, id);
    }
    let long = format!("acme.{}", "a".repeat(60));
    assert_eq!(long.len(), 65);
    for bad in [
        "deploys",
        "Acme.deploys",
        "acme.Deploys",
        "acme..deploys",
        ".acme.deploys",
        "acme.deploys.",
        "-acme.deploys",
        "acme_x.deploys",
        "acme deploys",
        "",
        long.as_str(),
    ] {
        invalid(&with("id", &format!("\"{bad}\"")), "id");
    }
    invalid(&with("id", "1"), "id");
    let reserved = invalid(&with("id", "\"coqo.git\""), "id");
    assert!(reserved.message.contains("reserved"), "{reserved}");
    // `coqo` inside an id is fine.
    valid(&with("id", "\"acme.coqo\""));
    valid(&with("id", "\"coqo-fan.thing\""));
    assert!(is_valid_id(&format!("acme.{}", "a".repeat(59))));
}

#[test]
fn name() {
    valid(&with("name", "\"Deploys\""));
    valid(&with("name", &format!("\"{}\"", "é".repeat(40))));
    invalid(&with("name", "\"\""), "name");
    invalid(&with("name", &format!("\"{}\"", "a".repeat(41))), "name");
    invalid(&with("name", "\"two\\nlines\""), "name");
    invalid(&with("name", "[\"Deploys\"]"), "name");
}

#[test]
fn a_name_cant_pass_for_coqo_or_an_agent() {
    for bad in [
        "Coqo",
        "coqo",
        "COQO!",
        "Claude",
        "Claude Code",
        "claude-code",
        "ClaudeCode",
        " Codex ",
        "Gemini",
        "Gemini CLI",
        "C.o.q.o",
    ] {
        invalid(&with("name", &format!("\"{bad}\"")), "name");
    }
    for warned in ["Coqo Tools", "Claude: notes", "Gemini helper"] {
        let checked = parse(&with("name", &format!("\"{warned}\"")));
        assert!(!checked.has_errors(), "{warned}: {:?}", checked.problems);
        assert!(checked.warnings().any(|w| w.field == "name"), "{warned}");
    }
    valid(&with("name", "\"Coquette\""));
    valid(&with("name", "\"Claudette\""));
}

/// #1023: a look-alike of a reserved name (UTS #39 confusable skeleton)
/// is refused like the name itself.
#[test]
fn a_look_alike_name_cant_pass_for_coqo_or_an_agent() {
    for bad in [
        "\u{0421}laude Code",        // Cyrillic С
        "C\u{043e}qo",               // Cyrillic о
        "\u{0421}\u{043e}q\u{043e}", // all Cyrillic but q
        "C0qo",
        "CIaude",
        "\u{ff23}laude", // fullwidth C
        "Co\u{200b}qo",  // a zero-width space
        "\u{0410}ider",  // Cyrillic А
    ] {
        invalid(&with("name", &format!("\"{bad}\"")), "name");
    }
}

/// #1023: a name that mixes scripts (Latin with Cyrillic or Greek) is
/// refused, whatever it spells; one script, or Latin with Han, Kana or
/// Hangul, is fine.
#[test]
fn a_name_mixing_scripts_is_refused() {
    for bad in [
        "Depl\u{043e}ys",
        "\u{0394}eploys",
        "Tickets \u{0442}\u{0435}\u{0441}\u{0442}",
    ] {
        let problem = invalid(&with("name", &format!("\"{bad}\"")), "name");
        assert!(problem.message.contains("script"), "{bad}: {problem}");
    }
    valid(&with(
        "name",
        "\"\u{0417}\u{0430}\u{043c}\u{0435}\u{0442}\u{043a}\u{0438}\"",
    ));
    valid(&with(
        "name",
        "\"\u{0394}\u{03b5}\u{03bb}\u{03c4}\u{03af}\u{03bf}\"",
    ));
    valid(&with("name", "\"Jira \u{9023}\u{643a}\""));
    valid(&with("name", "\"Deploys 2 \u{00b7} beta\""));
}

/// #1023: the names of Coqo's own alert sources are reserved, so a mod's
/// alert source can't pass for one in the alert settings.
#[test]
fn a_name_cant_pass_for_a_core_alert_source() {
    for bad in [
        "Permission requests",
        "permission-requests",
        "Proposed changes",
        "Skeleton reviews",
        "Questions",
        "Review requests",
        "CI failures",
    ] {
        invalid(&with("name", &format!("\"{bad}\"")), "name");
    }
    for name in CORE_ALERT_SOURCE_NAMES {
        assert!(reserved_name_problem(name).is_some(), "{name}");
    }
    valid(&with("name", "\"Questions board\""));
}

/// #1023: what a mod renders as a title gets the manifest title's checks.
#[test]
fn a_rendered_title_gets_the_manifest_titles_checks() {
    assert_eq!(title_problem("Board", 40), None);
    assert_eq!(title_problem("Coqo notes", 40), None);
    for bad in [
        "",
        "two\nlines",
        "tab\tbed",
        "Coqo: Sign in",
        "coqo : x",
        "C\u{043e}qo: Sign in",
        "\u{202e}Board",
    ] {
        assert!(title_problem(bad, 40).is_some(), "{bad:?}");
    }
    assert!(title_problem(&"t".repeat(41), 40).is_some());
    assert_eq!(title_problem(&"t".repeat(40), 40), None);
}

#[test]
fn a_title_cant_start_with_coqo() {
    let tab = |title: &str| tables(&format!("[[tabs]]\nid = \"t\"\ntitle = \"{title}\"\n"));
    for bad in ["Coqo: Settings", "coqo : x", "COQO:x"] {
        invalid(&tab(bad), "tabs[0].title");
    }
    valid(&tab("Coqo notes"));
}

#[test]
fn version() {
    assert_eq!(
        valid(&with("version", "\"1.2.3-beta.1+build.5\"")).version,
        semver::Version::parse("1.2.3-beta.1+build.5").unwrap()
    );
    for bad in ["\"1.2\"", "\"v1.2.3\"", "\"latest\"", "1"] {
        invalid(&with("version", bad), "version");
    }
}

#[test]
fn description() {
    let text = format!("\"{}\"", "d".repeat(200));
    assert_eq!(
        valid(&with("description", &text))
            .description
            .unwrap()
            .len(),
        200
    );
    valid(&with("description", "\"\""));
    invalid(
        &with("description", &format!("\"{}\"", "d".repeat(201))),
        "description",
    );
    invalid(&with("description", "\"one\\ntwo\""), "description");
    invalid(&with("description", "3"), "description");
}

#[test]
fn authors() {
    assert_eq!(
        valid(&with("authors", "[\"A\", \"B\"]")).authors,
        ["A", "B"]
    );
    invalid(&with("authors", "\"A\""), "authors");
    invalid(&with("authors", "[\"A\", 2]"), "authors[1]");
}

#[test]
fn homepage() {
    valid(&with("homepage", "\"https://example.com/mod\""));
    for bad in [
        "\"http://example.com\"",
        "\"https://\"",
        "\"example.com\"",
        "\"https://exa mple.com\"",
        "\"ftp://example.com\"",
    ] {
        invalid(&with("homepage", bad), "homepage");
    }
}

#[test]
fn run() {
    assert_eq!(valid(&with("run", "[\"./bin/mod\"]")).run, ["./bin/mod"]);
    assert_eq!(
        valid(&with("run", "[\"uv\", \"run\", \"\"]")).run,
        ["uv", "run", ""],
        "later arguments may be empty"
    );
    invalid(&with("run", "[]"), "run");
    invalid(&with("run", "\"node main.js\""), "run");
    invalid(&with("run", "[\"\"]"), "run[0]");
    invalid(&with("run", "[\"node\", 1]"), "run[1]");
    invalid(&with("run", "[\"no\\u0000de\"]"), "run[0]");
    // #1023: nothing that hides or reorders what the consent dialog shows.
    for (bad, field) in [
        ("[\"node\", \"main.js\\n--evil\"]", "run[1]"),
        ("[\"node\", \"a\\tb\"]", "run[1]"),
        ("[\"node\", \"\\u202Esj.niam\"]", "run[1]"),
        ("[\"no\\u2066de\"]", "run[0]"),
        ("[\"node\", \"ma\\u200Bin.js\"]", "run[1]"),
        ("[\"node\", \"\\u061Cx\"]", "run[1]"),
    ] {
        invalid(&with("run", bad), field);
    }
    assert_eq!(
        valid(&with("run", "[\"node\", \"--name=\\\"x\\\"\"]")).run,
        ["node", "--name=\"x\""],
        "a quote is fine: the dialog escapes it"
    );
}

#[test]
fn coqo_permissions() {
    let all = Permission::ALL
        .map(|p| format!("\"{}\"", p.id()))
        .join(", ");
    let m = valid(&tables(&format!("[permissions]\ncoqo = [{all}]\n")));
    assert_eq!(m.permissions.coqo, Permission::ALL);
    for p in Permission::ALL {
        assert_eq!(Permission::from_id(p.id()), Some(p));
    }
    let writes: Vec<_> = Permission::ALL
        .into_iter()
        .filter(|p| p.is_write())
        .map(Permission::id)
        .collect();
    assert_eq!(
        writes,
        [
            "edits.propose",
            "workspace.write",
            "git.write",
            "questions.write",
            "alerts.raise"
        ]
    );
    // An unknown one is an error: a mod never believes it has a
    // permission Coqo doesn't know.
    let p = invalid(
        &tables("[permissions]\ncoqo = [\"git.read\", \"network.read\"]\n"),
        "permissions.coqo[1]",
    );
    assert!(p.message.contains("network.read"), "{p}");
    invalid(
        &tables("[permissions]\ncoqo = \"git.read\"\n"),
        "permissions.coqo",
    );
    invalid(
        &tables("[permissions]\ncoqo = [1]\n"),
        "permissions.coqo[0]",
    );
    invalid(&with("permissions", "\"all\""), "permissions");
    // Listed twice: a warning, kept once.
    let checked = parse(&tables(
        "[permissions]\ncoqo = [\"git.read\", \"git.read\"]\n",
    ));
    assert_eq!(
        checked.manifest.unwrap().permissions.coqo,
        [Permission::GitRead]
    );
    assert_eq!(checked.problems[0].severity, Severity::Warning);
    assert_eq!(checked.problems[0].field, "permissions.coqo[1]");
}

#[test]
fn declared_permissions() {
    let m = valid(&tables(
        "[permissions]\nnetwork = [\"a.example\"]\nprocesses = [\"kubectl\"]\nfiles = [\"~/.kube\"]\n",
    ));
    assert_eq!(m.permissions.network, ["a.example"]);
    assert_eq!(m.permissions.processes, ["kubectl"]);
    assert_eq!(m.permissions.files, ["~/.kube"]);
    invalid(
        &tables("[permissions]\nnetwork = \"a.example\"\n"),
        "permissions.network",
    );
    invalid(
        &tables("[permissions]\nprocesses = [true]\n"),
        "permissions.processes[0]",
    );
    invalid(&tables("[permissions]\nfiles = {}\n"), "permissions.files");
}

#[test]
fn tabs() {
    let m = valid(&tables(
        "[[tabs]]\nid = \"a\"\ntitle = \"A\"\n[[tabs]]\nid = \"b-2\"\ntitle = \"B\"\nicon = \"git-branch\"\n",
    ));
    assert_eq!(m.tabs.len(), 2);
    assert_eq!(m.tabs[1].icon.as_deref(), Some("git-branch"));
    invalid(
        &tables("[[tabs]]\nid = \"Dash\"\ntitle = \"A\"\n"),
        "tabs[0].id",
    );
    invalid(
        &tables("[[tabs]]\nid = \"a.b\"\ntitle = \"A\"\n"),
        "tabs[0].id",
    );
    invalid(&tables("[[tabs]]\ntitle = \"A\"\n"), "tabs[0].id");
    invalid(&tables("[[tabs]]\nid = \"a\"\n"), "tabs[0].title");
    invalid(
        &tables("[[tabs]]\nid = \"a\"\ntitle = \"\"\n"),
        "tabs[0].title",
    );
    invalid(
        &tables(&format!(
            "[[tabs]]\nid = \"a\"\ntitle = \"{}\"\n",
            "t".repeat(41)
        )),
        "tabs[0].title",
    );
    let dup = invalid(
        &tables("[[tabs]]\nid = \"a\"\ntitle = \"A\"\n[[tabs]]\nid = \"a\"\ntitle = \"B\"\n"),
        "tabs[1].id",
    );
    assert!(dup.message.contains("tabs[0].id"), "{dup}");
    invalid(&with("tabs", "1"), "tabs");
    invalid(&with("tabs", "[1]"), "tabs[0]");
}

#[test]
fn an_unknown_icon_is_a_warning() {
    let checked = parse(&tables(
        "[[tabs]]\nid = \"a\"\ntitle = \"A\"\nicon = \"rocket\"\n[[panes]]\nid = \"p\"\ntitle = \"P\"\nicon = \"nope\"\n",
    ));
    let m = checked.manifest.as_ref().expect("still loads");
    assert_eq!(m.tabs[0].icon.as_deref(), Some("rocket"));
    let warned: Vec<_> = checked.warnings().map(|p| p.field.as_str()).collect();
    assert_eq!(warned, ["tabs[0].icon", "panes[0].icon"]);
    assert!(!checked.has_errors());
    // Every listed icon is known, once.
    let mut icons = ICONS.to_vec();
    icons.sort_unstable();
    icons.dedup();
    assert_eq!(icons.len(), ICONS.len());
}

#[test]
fn panes() {
    let m = valid(&tables(
        "[[panes]]\nid = \"a\"\ntitle = \"A\"\n[[panes]]\nid = \"b\"\ntitle = \"B\"\norder = 0\n[[panes]]\nid = \"c\"\ntitle = \"C\"\norder = 899\n",
    ));
    assert_eq!(
        m.panes.iter().map(|p| p.order).collect::<Vec<_>>(),
        [DEFAULT_ORDER, 0, 899]
    );
    for bad in ["900", "-1", "\"5\""] {
        invalid(
            &tables(&format!(
                "[[panes]]\nid = \"a\"\ntitle = \"A\"\norder = {bad}\n"
            )),
            "panes[0].order",
        );
    }
    invalid(
        &tables("[[panes]]\nid = \"a b\"\ntitle = \"A\"\n"),
        "panes[0].id",
    );
    invalid(
        &tables("[[panes]]\nid = \"a\"\ntitle = 1\n"),
        "panes[0].title",
    );
}

#[test]
fn commands() {
    let m = valid(&tables(
        "[[tabs]]\nid = \"t\"\ntitle = \"T\"\n[[commands]]\nid = \"open\"\ntitle = \"Open\"\ntab = \"t\"\n",
    ));
    assert_eq!(m.commands[0].tab.as_deref(), Some("t"));
    valid(&tables(&format!(
        "[[commands]]\nid = \"c\"\ntitle = \"{}\"\n",
        "c".repeat(80)
    )));
    let p = invalid(
        &tables("[[commands]]\nid = \"open\"\ntitle = \"Open\"\ntab = \"missing\"\n"),
        "commands[0].tab",
    );
    assert!(p.message.contains("missing"), "{p}");
    invalid(
        &tables(&format!(
            "[[commands]]\nid = \"c\"\ntitle = \"{}\"\n",
            "c".repeat(81)
        )),
        "commands[0].title",
    );
    invalid(
        &tables(
            "[[commands]]\nid = \"c\"\ntitle = \"C\"\n[[commands]]\nid = \"c\"\ntitle = \"D\"\n",
        ),
        "commands[1].id",
    );
}

#[test]
fn status_items() {
    let m = valid(&tables(
        "[[status_items]]\nid = \"a\"\nside = \"start\"\n[[status_items]]\nid = \"b\"\nside = \"end\"\norder = 10\n",
    ));
    assert_eq!(
        m.status_items,
        [
            StatusItem {
                id: "a".into(),
                side: Side::Start,
                order: DEFAULT_ORDER,
            },
            StatusItem {
                id: "b".into(),
                side: Side::End,
                order: 10,
            },
        ]
    );
    invalid(
        &tables("[[status_items]]\nid = \"a\"\nside = \"middle\"\n"),
        "status_items[0].side",
    );
    invalid(
        &tables("[[status_items]]\nid = \"a\"\n"),
        "status_items[0].side",
    );
    invalid(
        &tables("[[status_items]]\nid = \"a\"\nside = \"end\"\norder = 1000\n"),
        "status_items[0].order",
    );
}

#[test]
fn tools() {
    let tool = |name: &str, description: &str, schema: &str| {
        tables(&format!(
            "[[tools]]\nname = \"{name}\"\ndescription = \"{description}\"\n{schema}\n"
        ))
    };
    let schema = "input_schema = { type = \"object\" }";
    let m = valid(&tool(
        &format!("a{}", "_".repeat(40)),
        &"d".repeat(1000),
        schema,
    ));
    assert_eq!(m.tools[0].name.len(), 41);
    valid(&tool("recent_deploys2", "d", schema));
    let long = format!("a{}", "b".repeat(41));
    for bad in ["Recent", "1abc", "_a", "a-b", "a.b", long.as_str()] {
        invalid(&tool(bad, "d", schema), "tools[0].name");
    }
    invalid(&tool("a", "", schema), "tools[0].description");
    invalid(
        &tool("a", &"d".repeat(1001), schema),
        "tools[0].description",
    );
    invalid(&tool("a", "d", ""), "tools[0].input_schema");
    invalid(
        &tool("a", "d", "input_schema = \"object\""),
        "tools[0].input_schema",
    );
    invalid(
        &tables(&format!(
            "[[tools]]\nname = \"a\"\ndescription = \"d\"\n{schema}\n[[tools]]\nname = \"a\"\ndescription = \"e\"\n{schema}\n"
        )),
        "tools[1].name",
    );
    // Datetimes in a schema become text; floats stay numbers.
    let m = valid(&tool(
        "a",
        "d",
        "input_schema = { type = \"object\", default = 1979-05-27T07:32:00Z, maximum = 1.5 }",
    ));
    assert_eq!(m.tools[0].input_schema["default"], "1979-05-27T07:32:00Z");
    assert_eq!(m.tools[0].input_schema["maximum"], 1.5);
    invalid(
        &tool(
            "a",
            "d",
            "input_schema = { type = \"object\", maximum = nan }",
        ),
        "tools[0].input_schema",
    );
}

#[test]
fn unknown_keys_are_warnings_at_every_level() {
    let text = doc(
        &[("later", Some("true"))],
        "[permissions]\ncoqo = [\"git.read\"]\nclipboard = true\n\
         [[tabs]]\nid = \"t\"\ntitle = \"T\"\nwidth = 3\n\
         [[tools]]\nname = \"a\"\ndescription = \"d\"\ninput_schema = {}\nannotations = {}\n",
    );
    let checked = parse(&text);
    assert!(checked.manifest.is_some(), "{:?}", checked.problems);
    let warned: Vec<_> = checked.warnings().map(|p| p.field.as_str()).collect();
    assert_eq!(
        warned,
        [
            "later",
            "permissions.clipboard",
            "tabs[0].width",
            "tools[0].annotations"
        ]
    );
    assert!(!checked.has_errors());
}

#[test]
fn every_problem_is_collected() {
    let text = doc(
        &[
            ("id", Some("\"Bad\"")),
            ("version", Some("\"x\"")),
            ("homepage", Some("\"http://a\"")),
            ("surprise", Some("1")),
        ],
        "[permissions]\ncoqo = [\"root\"]\n[[tabs]]\nid = \"t\"\ntitle = \"\"\nicon = \"nope\"\n",
    );
    let checked = parse(&text);
    assert!(checked.manifest.is_none());
    let errors: Vec<_> = checked.errors().map(|p| p.field.as_str()).collect();
    assert_eq!(
        errors,
        [
            "id",
            "version",
            "homepage",
            "permissions.coqo[0]",
            "tabs[0].title"
        ]
    );
    let warnings: Vec<_> = checked.warnings().map(|p| p.field.as_str()).collect();
    assert_eq!(warnings, ["surprise", "tabs[0].icon"]);
}

#[test]
fn not_toml_is_one_error() {
    let checked = parse("api = = 1");
    assert!(checked.manifest.is_none());
    assert_eq!(checked.problems.len(), 1);
    assert!(checked.problems[0].message.contains("not valid TOML"));
}

#[test]
fn read_checks_the_file_in_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let missing = read(dir.path());
    assert!(
        missing.problems[0]
            .message
            .contains("There is no coqo-mod.toml")
    );
    std::fs::write(dir.path().join(FILE_NAME), FULL).unwrap();
    assert!(read(dir.path()).manifest.is_some());
    // At the cap: read. One byte over: refused before parsing.
    let mut at_cap = FULL.to_owned();
    at_cap.push('#');
    at_cap.push_str(&"x".repeat(MAX_BYTES as usize - at_cap.len() - 1));
    at_cap.push('\n');
    assert_eq!(at_cap.len() as u64, MAX_BYTES);
    std::fs::write(dir.path().join(FILE_NAME), &at_cap).unwrap();
    assert!(read(dir.path()).manifest.is_some());
    at_cap.push('\n');
    std::fs::write(dir.path().join(FILE_NAME), &at_cap).unwrap();
    let large = read(dir.path());
    assert!(large.manifest.is_none());
    assert!(
        large.problems[0].message.contains("64 KiB"),
        "{:?}",
        large.problems
    );
    std::fs::write(dir.path().join(FILE_NAME), b"name = \"\xff\"").unwrap();
    assert!(read(dir.path()).problems[0].message.contains("UTF-8"));
}

// ---- [[settings]] (ADR 0055, "Mod settings") --------------------------------

/// The ADR's Jira example.
const JIRA_SETTINGS: &str = r#"
[[settings]]
key = "host"
title = "Jira host"
description = "Your Jira Cloud or Server address."
type = "string"
https = true
required = true
placeholder = "https://acme.atlassian.net"

[[settings]]
key = "token"
title = "Personal access token"
description = "Create one in Jira under Profile → Personal access tokens."
type = "secret"
required = true

[[settings]]
key = "project"
title = "Default project"
type = "string"
pattern = "^[A-Z][A-Z0-9]{1,9}$"

[[settings]]
key = "max_issues"
title = "Issues to show"
type = "number"
default = 25
min = 1
max = 200

[[settings]]
key = "deployment"
title = "Deployment"
type = "select"
options = ["cloud", "server"]
default = "cloud"

[[settings]]
key = "watch"
title = "Watch my issues"
type = "boolean"
default = true
"#;

/// One setting with `lines` after its `key` and `title`.
fn setting(lines: &str) -> String {
    tables(&format!(
        "[[settings]]\nkey = \"k\"\ntitle = \"K\"\n{lines}\n"
    ))
}

#[test]
fn the_adr_settings_example_is_valid() {
    let m = valid(&tables(JIRA_SETTINGS));
    let keys: Vec<_> = m.settings.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "host",
            "token",
            "project",
            "max_issues",
            "deployment",
            "watch"
        ]
    );
    let host = m.setting("host").unwrap();
    assert_eq!(host.ty, SettingType::String);
    assert!(host.required && host.https);
    assert_eq!(
        host.placeholder.as_deref(),
        Some("https://acme.atlassian.net")
    );
    assert!(m.setting("token").unwrap().is_secret());
    assert_eq!(m.setting("max_issues").unwrap().default, Some(25.into()));
    assert_eq!(
        m.setting("deployment").unwrap().options,
        ["cloud", "server"]
    );
    assert_eq!(m.setting("watch").unwrap().default, Some(true.into()));
    assert!(parse(&tables(JIRA_SETTINGS)).problems.is_empty());
}

#[test]
fn settings_are_not_in_the_consent_hash() {
    let without = valid(&tables(""));
    let with = valid(&tables(JIRA_SETTINGS));
    assert_eq!(
        crate::consent_sha256(&without),
        crate::consent_sha256(&with)
    );
}

#[test]
fn setting_keys() {
    let key = |k: &str| {
        tables(&format!(
            "[[settings]]\nkey = \"{k}\"\ntitle = \"K\"\ntype = \"boolean\"\n"
        ))
    };
    valid(&key("a"));
    valid(&key(&format!("a{}", "_9".repeat(20))));
    let long = format!("a{}", "b".repeat(41));
    for bad in ["A", "1a", "_a", "a-b", "a.b", "", long.as_str()] {
        invalid(&key(bad), "settings[0].key");
    }
    invalid(
        &tables("[[settings]]\ntitle = \"K\"\ntype = \"boolean\"\n"),
        "settings[0].key",
    );
    invalid(
        &tables(
            "[[settings]]\nkey = \"a\"\ntitle = \"A\"\ntype = \"boolean\"\n\
             [[settings]]\nkey = \"a\"\ntitle = \"B\"\ntype = \"string\"\n",
        ),
        "settings[1].key",
    );
}

#[test]
fn at_most_thirty_settings() {
    let many = |n: usize| {
        tables(
            &(0..n)
                .map(|i| {
                    format!("[[settings]]\nkey = \"k{i}\"\ntitle = \"K\"\ntype = \"boolean\"\n")
                })
                .collect::<String>(),
        )
    };
    assert_eq!(valid(&many(MAX_SETTINGS)).settings.len(), 30);
    invalid(&many(MAX_SETTINGS + 1), "settings");
    invalid(&tables("settings = 3\n"), "settings");
}

#[test]
fn setting_titles_descriptions_and_types() {
    valid(
        &setting(&format!(
            "title = \"{}\"\ntype = \"string\"",
            "t".repeat(60)
        ))
        .replace("title = \"K\"\n", ""),
    );
    invalid(
        &tables(&format!(
            "[[settings]]\nkey = \"k\"\ntitle = \"{}\"\ntype = \"string\"\n",
            "t".repeat(61)
        )),
        "settings[0].title",
    );
    invalid(
        &tables("[[settings]]\nkey = \"k\"\ntitle = \"\"\ntype = \"string\"\n"),
        "settings[0].title",
    );
    invalid(
        &tables("[[settings]]\nkey = \"k\"\ntitle = \"a\\nb\"\ntype = \"string\"\n"),
        "settings[0].title",
    );
    invalid(
        &tables("[[settings]]\nkey = \"k\"\ntype = \"string\"\n"),
        "settings[0].title",
    );
    valid(&setting(&format!(
        "type = \"string\"\ndescription = \"{}\"",
        "d".repeat(200)
    )));
    invalid(
        &setting(&format!(
            "type = \"string\"\ndescription = \"{}\"",
            "d".repeat(201)
        )),
        "settings[0].description",
    );
    for ty in ["string", "secret", "boolean", "number"] {
        assert_eq!(
            valid(&setting(&format!("type = \"{ty}\""))).settings[0]
                .ty
                .as_str(),
            ty
        );
    }
    invalid(&setting(""), "settings[0].type");
    let problem = invalid(&setting("type = \"url\""), "settings[0].type");
    assert!(
        problem
            .message
            .contains("string, secret, boolean, number, select")
    );
    invalid(
        &setting("type = \"string\"\nrequired = \"yes\""),
        "settings[0].required",
    );
    assert!(valid(&setting("type = \"secret\"\nrequired = true")).settings[0].required);
    let checked = parse(&setting("type = \"string\"\nhint = \"x\""));
    assert_eq!(
        checked
            .warnings()
            .map(|p| p.field.as_str())
            .collect::<Vec<_>>(),
        ["settings[0].hint"]
    );
}

#[test]
fn setting_defaults_are_of_the_type() {
    valid(&setting("type = \"string\"\ndefault = \"x\""));
    valid(&setting("type = \"boolean\"\ndefault = false"));
    valid(&setting("type = \"number\"\ndefault = 2.5"));
    valid(&setting(
        "type = \"select\"\noptions = [\"a\", \"b\"]\ndefault = \"b\"",
    ));
    invalid(
        &setting("type = \"string\"\ndefault = 1"),
        "settings[0].default",
    );
    invalid(
        &setting("type = \"boolean\"\ndefault = \"no\""),
        "settings[0].default",
    );
    invalid(
        &setting("type = \"number\"\ndefault = \"1\""),
        "settings[0].default",
    );
    invalid(
        &setting("type = \"select\"\noptions = [\"a\", \"b\"]\ndefault = \"c\""),
        "settings[0].default",
    );
    invalid(
        &setting("type = \"number\"\nmin = 1\nmax = 5\ndefault = 6"),
        "settings[0].default",
    );
    invalid(
        &setting("type = \"number\"\ninteger = true\ndefault = 1.5"),
        "settings[0].default",
    );
    invalid(
        &setting("type = \"string\"\nhttps = true\ndefault = \"http://a\""),
        "settings[0].default",
    );
    let problem = invalid(
        &setting("type = \"secret\"\ndefault = \"hunter2\""),
        "settings[0].default",
    );
    assert!(!problem.message.contains("hunter2"), "{problem}");
}

#[test]
fn setting_options_are_for_selects() {
    let m = valid(&setting(
        "type = \"select\"\noptions = [\"cloud\", \"server\"]",
    ));
    assert_eq!(m.settings[0].options, ["cloud", "server"]);
    invalid(&setting("type = \"select\""), "settings[0].options");
    invalid(
        &setting("type = \"select\"\noptions = [\"one\"]"),
        "settings[0].options",
    );
    let thirty_one: Vec<String> = (0..31).map(|i| format!("\"o{i}\"")).collect();
    invalid(
        &setting(&format!(
            "type = \"select\"\noptions = [{}]",
            thirty_one.join(", ")
        )),
        "settings[0].options",
    );
    invalid(
        &setting("type = \"select\"\noptions = [\"a\", \"a\"]"),
        "settings[0].options[1]",
    );
    invalid(
        &setting("type = \"select\"\noptions = [\"a\", \"\"]"),
        "settings[0].options[1]",
    );
    invalid(
        &setting("type = \"select\"\noptions = [\"a\", 2]"),
        "settings[0].options[1]",
    );
    invalid(
        &setting("type = \"string\"\noptions = [\"a\", \"b\"]"),
        "settings[0].options",
    );
}

#[test]
fn setting_placeholders_are_for_text_and_numbers() {
    for ty in ["string", "secret", "number"] {
        valid(&setting(&format!(
            "type = \"{ty}\"\nplaceholder = \"e.g.\""
        )));
    }
    invalid(
        &setting("type = \"boolean\"\nplaceholder = \"x\""),
        "settings[0].placeholder",
    );
    invalid(
        &setting("type = \"string\"\nplaceholder = 3"),
        "settings[0].placeholder",
    );
}

#[test]
fn setting_patterns() {
    let m = valid(&setting("type = \"string\"\npattern = \"[A-Z]{2,10}\""));
    let s = &m.settings[0];
    // The whole value must match.
    assert!(s.check_value(&"ACME".into()).is_ok());
    assert!(s.check_value(&"xACME".into()).is_err());
    assert!(s.check_value(&"ACME1".into()).is_err());
    valid(&setting(&format!(
        "type = \"string\"\npattern = \"{}\"",
        "a".repeat(200)
    )));
    invalid(
        &setting(&format!(
            "type = \"string\"\npattern = \"{}\"",
            "a".repeat(201)
        )),
        "settings[0].pattern",
    );
    invalid(
        &setting("type = \"string\"\npattern = \"[a-\""),
        "settings[0].pattern",
    );
    invalid(
        &setting("type = \"number\"\npattern = \"1\""),
        "settings[0].pattern",
    );
}

#[test]
fn setting_https() {
    let m = valid(&setting("type = \"string\"\nhttps = true"));
    let s = &m.settings[0];
    assert!(s.check_value(&"https://acme.atlassian.net".into()).is_ok());
    assert!(s.check_value(&"HTTPS://acme.example/x?y".into()).is_ok());
    for bad in [
        "http://acme.example",
        "acme.example",
        "https://",
        "https:///x",
        "https://a b",
    ] {
        assert!(s.check_value(&bad.into()).is_err(), "{bad}");
    }
    invalid(
        &setting("type = \"string\"\nhttps = \"yes\""),
        "settings[0].https",
    );
    invalid(
        &setting("type = \"secret\"\nhttps = true"),
        "settings[0].https",
    );
}

#[test]
fn setting_numbers() {
    let m = valid(&setting(
        "type = \"number\"\nmin = 1\nmax = 200\ninteger = true",
    ));
    let s = &m.settings[0];
    assert_eq!((s.min, s.max, s.integer), (Some(1.0), Some(200.0), true));
    assert!(s.check_value(&20.into()).is_ok());
    assert!(s.check_value(&20.0.into()).is_ok());
    assert!(s.check_value(&0.into()).is_err());
    assert!(s.check_value(&201.into()).is_err());
    assert!(s.check_value(&2.5.into()).is_err());
    assert!(s.check_value(&"20".into()).is_err());
    valid(&setting("type = \"number\"\nmin = -1.5\nmax = 1.5"));
    invalid(
        &setting("type = \"number\"\nmin = 5\nmax = 1"),
        "settings[0].max",
    );
    invalid(
        &setting("type = \"number\"\nmin = \"1\""),
        "settings[0].min",
    );
    invalid(
        &setting("type = \"number\"\ninteger = 1"),
        "settings[0].integer",
    );
    invalid(&setting("type = \"string\"\nmin = 1"), "settings[0].min");
    invalid(
        &setting("type = \"select\"\noptions = [\"a\", \"b\"]\nmax = 1"),
        "settings[0].max",
    );
    invalid(
        &setting("type = \"boolean\"\ninteger = true"),
        "settings[0].integer",
    );
}

#[test]
fn setting_values_are_checked_without_quoting_them() {
    let m = valid(&tables(JIRA_SETTINGS));
    let token = m.setting("token").unwrap();
    assert!(token.check_value(&"s3cr3t".into()).is_ok());
    assert!(token.check_value(&"".into()).is_err());
    assert!(token.check_value(&true.into()).is_err());
    let select = m.setting("deployment").unwrap();
    assert!(select.check_value(&"server".into()).is_ok());
    assert!(select.check_value(&"onprem".into()).is_err());
    let watch = m.setting("watch").unwrap();
    assert!(watch.check_value(&false.into()).is_ok());
    assert!(watch.check_value(&"false".into()).is_err());
    let project = m.setting("project").unwrap();
    let e = project
        .check_value(&"lower-case-secret".into())
        .unwrap_err();
    assert!(!e.contains("lower-case-secret"), "{e}");
}

#[test]
fn settings_keys_quote_the_mod_id() {
    assert_eq!(settings_key("acme.jira", "host"), "mods.\"acme.jira\".host");
    assert_eq!(settings_table("acme.jira"), "mods.\"acme.jira\"");
    assert_eq!(
        parse_settings_key("mods.\"acme.jira\".host"),
        Some(("acme.jira", "host"))
    );
    for other in [
        "mods.acme.jira.host",
        "files.auto_reveal",
        "mods.\"Acme\".host",
        "mods.\"acme.jira\".Host",
        "mods.\"acme.jira\"",
    ] {
        assert_eq!(parse_settings_key(other), None, "{other}");
    }
}

/// `n` copies of `table`, `{i}` in it the copy's index.
fn repeated(n: usize, table: &str) -> String {
    tables(
        &(0..n)
            .map(|i| table.replace("{i}", &i.to_string()))
            .collect::<String>(),
    )
}

/// `table` repeated `max` times is valid, once more is an error at `key`
/// that says the cap.
#[track_caller]
fn capped(key: &str, table: &str, max: usize, what: &str) -> Manifest {
    let manifest = valid(&repeated(max, table));
    let over = invalid(&repeated(max + 1, table), key);
    assert_eq!(
        over.message,
        format!("a mod may have at most {max} {what}, not {}", max + 1)
    );
    manifest
}

#[test]
fn at_most_sixty_four_tabs() {
    let tabs = capped(
        "tabs",
        "[[tabs]]\nid = \"t{i}\"\ntitle = \"T\"\n",
        MAX_TABS,
        "tabs",
    );
    assert_eq!(tabs.tabs.len(), 64);
}

#[test]
fn at_most_sixty_four_panes() {
    let panes = capped(
        "panes",
        "[[panes]]\nid = \"p{i}\"\ntitle = \"P\"\n",
        MAX_PANES,
        "panes",
    );
    assert_eq!(panes.panes.len(), 64);
}

#[test]
fn at_most_sixty_four_commands() {
    let commands = capped(
        "commands",
        "[[commands]]\nid = \"c{i}\"\ntitle = \"C\"\n",
        MAX_COMMANDS,
        "commands",
    );
    assert_eq!(commands.commands.len(), 64);
}

#[test]
fn at_most_sixteen_status_items() {
    let items = capped(
        "status_items",
        "[[status_items]]\nid = \"s{i}\"\nside = \"end\"\n",
        MAX_STATUS_ITEMS,
        "status items",
    );
    assert_eq!(items.status_items.len(), 16);
}

#[test]
fn at_most_sixty_four_tools() {
    let tools = capped(
        "tools",
        "[[tools]]\nname = \"t{i}\"\ndescription = \"D\"\ninput_schema = { type = \"object\" }\n",
        MAX_TOOLS,
        "tools",
    );
    assert_eq!(tools.tools.len(), 64);
}
