// SPDX-License-Identifier: Apache-2.0

//! The `coqo-mods` skill (#961): what it must say, and the drift test that
//! keeps its examples on the real API. Every fenced block's language is
//! explicit, and:
//!
//! - ` ```toml ` is a whole `coqo-mod.toml`: `coqo-mods` finds no problem
//!   in it, not even a warning;
//! - ` ```toml fragment ` is part of one: with a minimal manifest's
//!   required fields put before it, `coqo-mods` finds no problem;
//! - ` ```json ` is a view tree: `modview::parse_tree` skips nothing;
//! - ` ```json fragment ` is other JSON (a message), only parsed;
//! - any other language (`js`, `sh`) isn't checked.

use coqo_protocol::modview;
use serde_json::Value;

use super::{MODS_SKILL, PLUGIN_FILES, frontmatter};

/// The required fields a `toml fragment` is checked under.
const FRAGMENT_HEAD: &str = "api = 1\nid = \"me.fragment\"\nname = \"Fragment\"\nversion = \"0.1.0\"\nrun = [\"node\", \"main.js\"]\n\n";

/// The skill's markdown files: path in the plugin, contents.
fn skill_docs() -> Vec<(&'static str, &'static str)> {
    let prefix = format!("skills/{MODS_SKILL}/");
    PLUGIN_FILES
        .iter()
        .filter(|(p, _)| p.starts_with(&prefix) && p.ends_with(".md"))
        .copied()
        .collect()
}

fn skill() -> &'static str {
    PLUGIN_FILES
        .iter()
        .find(|(p, _)| *p == format!("skills/{MODS_SKILL}/SKILL.md"))
        .map(|(_, c)| *c)
        .expect("the skill ships")
}

/// A fenced block: its info string, its body (the fence's indentation
/// removed) and its first line's number.
#[derive(Debug)]
struct Block {
    info: String,
    body: String,
    line: usize,
}

/// Every fenced block of `text`. `None` when a fence isn't closed.
fn blocks(text: &str) -> Option<Vec<Block>> {
    let mut out = Vec::new();
    let mut open: Option<(usize, Block)> = None;
    for (n, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        match &mut open {
            None => {
                if let Some(info) = trimmed.strip_prefix("```") {
                    open = Some((
                        indent,
                        Block {
                            info: info.trim().to_owned(),
                            body: String::new(),
                            line: n + 1,
                        },
                    ));
                }
            }
            Some((fence, block)) => {
                if trimmed == "```" {
                    out.push(open.take().unwrap().1);
                } else {
                    let cut = line.len().min(*fence);
                    let cut = if line[..cut].trim().is_empty() {
                        cut
                    } else {
                        0
                    };
                    block.body.push_str(&line[cut..]);
                    block.body.push('\n');
                }
            }
        }
    }
    open.is_none().then_some(out)
}

/// What the checks found in one markdown file.
#[derive(Debug, Default)]
struct Checked {
    manifests: usize,
    fragments: usize,
    trees: usize,
    failures: Vec<String>,
}

fn check_doc(name: &str, text: &str) -> Checked {
    let mut checked = Checked::default();
    let Some(blocks) = blocks(text) else {
        checked
            .failures
            .push(format!("{name}: a fence isn't closed"));
        return checked;
    };
    for block in blocks {
        let at = format!("{name}:{}", block.line);
        let mut words = block.info.split_whitespace();
        let (lang, kind) = (words.next(), words.next());
        if words.next().is_some() {
            checked
                .failures
                .push(format!("{at}: unexpected info string `{}`", block.info));
            continue;
        }
        match (lang, kind) {
            (None, _) => checked
                .failures
                .push(format!("{at}: a block without a language isn't checked")),
            (Some("toml"), None) => {
                checked.manifests += 1;
                manifest(&at, &block.body, &mut checked.failures);
            }
            (Some("toml"), Some("fragment")) => {
                checked.fragments += 1;
                manifest(
                    &at,
                    &format!("{FRAGMENT_HEAD}{}", block.body),
                    &mut checked.failures,
                );
            }
            (Some("json"), None) => {
                checked.trees += 1;
                tree(&at, &block.body, &mut checked.failures);
            }
            (Some("json"), Some("fragment")) => {
                if let Err(e) = serde_json::from_str::<Value>(&block.body) {
                    checked.failures.push(format!("{at}: not JSON: {e}"));
                }
            }
            (Some("toml" | "json"), Some(other)) => checked
                .failures
                .push(format!("{at}: unknown block kind `{other}`")),
            (Some(_), _) => {}
        }
    }
    checked
}

fn manifest(at: &str, text: &str, failures: &mut Vec<String>) {
    let checked = coqo_mods::manifest::parse(text);
    for problem in &checked.problems {
        failures.push(format!("{at}: {problem}"));
    }
}

fn tree(at: &str, text: &str, failures: &mut Vec<String>) {
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            failures.push(format!("{at}: not JSON: {e}"));
            return;
        }
    };
    if value.get("type").and_then(Value::as_str).is_none() {
        failures.push(format!("{at}: not a view node (no `type`)"));
    }
    let (_, skipped) = modview::parse_tree(&value);
    for s in skipped {
        failures.push(format!(
            "{at}: Coqo would skip `{}`: {}",
            if s.path.is_empty() {
                "(the root)"
            } else {
                &s.path
            },
            s.reason
        ));
    }
}

#[test]
fn every_manifest_and_view_tree_in_the_skill_is_valid() {
    let docs = skill_docs();
    assert!(docs.len() >= 2, "{docs:?}");
    let (mut manifests, mut fragments, mut trees) = (0, 0, 0);
    let mut failures = Vec::new();
    for (name, text) in docs {
        let checked = check_doc(name, text);
        manifests += checked.manifests;
        fragments += checked.fragments;
        trees += checked.trees;
        failures.extend(checked.failures);
    }
    assert!(failures.is_empty(), "{failures:#?}");
    // The skill's and the worked example's manifests, the settings
    // fragment, and a tree in each: none skipped silently.
    assert!(manifests >= 2, "{manifests} manifests checked");
    assert!(fragments >= 1, "{fragments} fragments checked");
    assert!(trees >= 2, "{trees} trees checked");
}

#[test]
fn the_drift_test_fails_on_a_broken_block() {
    let skill = skill();
    let clean = check_doc("SKILL.md", skill);
    assert!(clean.failures.is_empty(), "{:#?}", clean.failures);

    let cases = [
        // A manifest whose id isn't one.
        ("id = \"me.todos\"", "id = \"Todos\""),
        // A manifest naming a permission that doesn't exist.
        ("coqo = [\"workspace.read\"]", "coqo = [\"workspace.all\"]"),
        // A fragment's setting with a default a secret can't have.
        (
            "type = \"secret\"\nrequired = true",
            "type = \"secret\"\ndefault = \"x\"",
        ),
        // A tree with a node Coqo doesn't draw.
        ("\"type\": \"list\"", "\"type\": \"grid\""),
        // A tree whose field has the wrong type.
        ("\"line\": 14", "\"line\": \"14\""),
        // A block whose kind is unknown is a failure, not a skip.
        ("```toml fragment", "```toml partial"),
    ];
    for (from, to) in cases {
        assert!(skill.contains(from), "the skill no longer has {from:?}");
        let broken = skill.replacen(from, to, 1);
        let checked = check_doc("SKILL.md", &broken);
        assert!(
            !checked.failures.is_empty(),
            "replacing {from:?} with {to:?} went unnoticed"
        );
    }
    // An unclosed fence, and a block without a language.
    assert!(!check_doc("x", "```toml\napi = 1\n").failures.is_empty());
    assert!(!check_doc("x", "```\nid = 1\n```\n").failures.is_empty());
}

#[test]
fn fences_inside_a_list_item_lose_their_indent() {
    let text = "1. Run:\n   ```json\n   { \"type\": \"text\", \"text\": \"hi\" }\n   ```\n";
    let blocks = blocks(text).unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].info, "json");
    assert_eq!(blocks[0].body, "{ \"type\": \"text\", \"text\": \"hi\" }\n");
    let checked = check_doc("x", text);
    assert_eq!(checked.trees, 1);
    assert!(checked.failures.is_empty(), "{:#?}", checked.failures);
}

#[test]
fn the_mods_skill_triggers_on_mods_and_teaches_the_loop() {
    let skill = skill();
    let fields = frontmatter(skill).expect("frontmatter");
    let field = |key: &str| {
        fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(field("name"), Some(MODS_SKILL));
    let description = field("description").unwrap();
    assert!(description.len() <= 1024, "{} bytes", description.len());
    for words in [
        "Coqo mod",
        "coqo-mod.toml",
        "mod_check",
        "mod_view",
        "Not for Claude Code plugins",
    ] {
        assert!(description.contains(words), "{words}: {description}");
    }

    // The reference it points at: the resources Coqo serves first (#1027),
    // then the same files in Coqo's source; and the files it names ship.
    for uri in [
        coqo_protocol::modref::GUIDE_URI,
        coqo_protocol::modref::PROTOCOL_URI,
    ] {
        assert!(skill.contains(&format!("**`{uri}`**")), "{uri}");
    }
    assert!(
        skill.find("coqo://mods/guide.md") < skill.find("raw.githubusercontent.com"),
        "the resources come before the URLs"
    );
    for source in ["docs/mods/README.md", "protocol/md/coqo-mod.md"] {
        assert!(skill.contains(source), "{source}");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(source);
        assert!(path.is_file(), "{source} doesn't exist");
    }
    for reference in ["references/starter.js", "references/ticket-mod.md"] {
        assert!(skill.contains(reference), "{reference}");
        let path = format!("skills/{MODS_SKILL}/{reference}");
        assert!(
            PLUGIN_FILES.iter().any(|(p, _)| *p == path),
            "{path} is not shipped"
        );
    }
    // The guide links back to the skill.
    let guide = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/mods/README.md"),
    )
    .unwrap();
    assert!(
        guide.contains("integrations/claude-code/coqo-plugin/skills/coqo-mods"),
        "docs/mods/README.md links to the skill"
    );

    // Every permission, by id.
    for permission in coqo_mods::manifest::Permission::ALL {
        let id = format!("`{}`", permission.id());
        assert!(skill.contains(&id), "the skill does not name {id}");
    }

    for rule in [
        // The loop, and what an agent can't do.
        "`mod_check { path }`",
        "`mod_check { path, tree }`",
        "`mod_restart { id }`",
        "`mod_log { id }`",
        "`mod_view { id, view }`",
        "Don't write a fake host",
        "From a local folder (development)",
        "an agent can never install a mod, turn it on, agree to its permissions, or read or set its settings",
        "exist only in Coqo's own agent sessions",
        // The shape.
        "Node 18 or newer, one dependency-free `main.js`",
        "never runs `npm install`",
        "stdout is the protocol",
        "`initialize` answered `{ api: 1 }`",
        // Views.
        "one-line `row`s",
        "No key-hint text",
        "Tones, not colours",
        // Permissions and secrets.
        "`MOD_FORBIDDEN` (2809)",
        "Never work around it",
        "type = \"secret\"",
        "Never log `initialize`'s or `settings/changed`'s params",
        "Never ask for a token in the chat",
        // A process an agent started has no secrets (#1019).
        "A process you start runs without its secrets",
        "`mod/secretGet` returns `MOD_FORBIDDEN`",
        "**Restart** the mod from its `⋯` menu",
        "don't retry `mod_restart`",
        "`secretsWithheld: true`",
        "a log line, stderr,",
        // The pitfalls the sample's author hit (#935).
        "Keep events for ids not yet registered",
        "Table cells hold only text or badges",
        "Event ids are at most 256 bytes",
        "No topic for workspaces opening",
        "`open_file` paths",
        "Status items vanish on every restart",
        "A rejected promise kills Node",
        "A failed follow must render",
        "Pane titles",
        "Pluralise",
        // Publishing and the policy.
        "**`coqo-mods`** topic",
        "consent again",
        "The Claude policy",
        "never wrap or replace the `claude` binary",
    ] {
        assert!(skill.contains(rule), "the skill does not say: {rule}");
    }
    // Loaded when used: the reference stays in the guide.
    let lines = skill.lines().count();
    assert!(lines <= 170, "{lines} lines");
}
