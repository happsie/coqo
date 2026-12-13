// SPDX-License-Identifier: Apache-2.0

//! Run configurations (ADR 0066): the repository's `.coqo/run.toml` (read,
//! and written with the user's comments kept), the ones saved in Coqo
//! merged with it, their problems, env files, `${PORT}` and `${WORKTREE}`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use coqo_protocol::methods::run::{
    RunConfig, RunConfigSpec, RunProblem, RunSource, SHARED_FILE, TrustCommand, TrustRequest,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// The longest name, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// What `${PORT}` is spelled as.
pub const PORT_VAR: &str = "${PORT}";

/// The worktree a run runs in, absolute: in env values, replaced by it; in
/// `command` and `before`, the shell expands it from `WORKTREE`.
pub const WORKTREE_VAR: &str = "${WORKTREE}";

/// One `[[config]]` table as written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub env_file: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub port: bool,
    /// A regular expression the output matches once the service is ready.
    #[serde(default)]
    pub ready: Option<String>,
}

impl Config {
    /// Whether a run gets a port: `${PORT}` in the command, the pre-run
    /// step or an env value, or `port = true`.
    pub fn wants_port(&self) -> bool {
        self.port
            || self.command.contains(PORT_VAR)
            || self.before.as_deref().is_some_and(|b| b.contains(PORT_VAR))
            || self.env.values().any(|v| v.contains(PORT_VAR))
    }

    /// The working directory as written, `.` for the root.
    pub fn cwd(&self) -> &str {
        match self.cwd.as_deref().map(str::trim) {
            None | Some("") => ".",
            Some(cwd) => cwd,
        }
    }

    /// What `/bin/sh -c` runs: the pre-run step first, the command only if
    /// it succeeds.
    pub fn script(&self) -> String {
        match self
            .before
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            Some(before) => format!("{{ {before}\n}} || exit $?\n{}", self.command),
            None => self.command.clone(),
        }
    }

    /// Whether it can run: a name, a command, paths inside the worktree,
    /// valid env names.
    pub fn check(&self) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("`name` is empty".into());
        }
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(format!("`name` is longer than {MAX_NAME_CHARS} characters"));
        }
        if self.command.trim().is_empty() {
            return Err("`command` is empty".into());
        }
        relative("cwd", self.cwd())?;
        if let Some(file) = &self.env_file {
            relative("env_file", file)?;
        }
        for key in self.env.keys() {
            if !valid_env_name(key) {
                return Err(format!("`{key}` is not a valid environment variable name"));
            }
        }
        self.ready_pattern()?;
        Ok(())
    }

    /// The `ready` pattern, compiled; `None` without one.
    pub fn ready_pattern(&self) -> Result<Option<regex::Regex>, String> {
        self.ready
            .as_deref()
            .map(|r| {
                regex::RegexBuilder::new(r)
                    .size_limit(1 << 20)
                    .build()
                    .map_err(|e| format!("`ready` is not a valid regular expression: {e}"))
            })
            .transpose()
    }

    fn to_wire(&self, source: RunSource) -> RunConfig {
        RunConfig {
            name: self.name.clone(),
            source,
            command: self.command.clone(),
            before: self.before.clone(),
            cwd: self.cwd().to_owned(),
            env_file: self.env_file.clone(),
            env: self.env.keys().cloned().collect(),
            port: self.wants_port(),
            ready: self.ready.clone(),
            spec: Some(self.spec()),
        }
    }

    /// As the protocol and the database carry it.
    pub fn spec(&self) -> RunConfigSpec {
        RunConfigSpec {
            name: self.name.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            before: self.before.clone(),
            env_file: self.env_file.clone(),
            env: self.env.clone(),
            port: self.port,
            ready: self.ready.clone(),
        }
    }

    /// From the form or the database: trimmed, empty optional fields none.
    pub fn from_spec(spec: RunConfigSpec) -> Self {
        let opt = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        Self {
            name: spec.name.trim().to_owned(),
            command: spec.command.trim().to_owned(),
            cwd: opt(spec.cwd),
            before: opt(spec.before),
            env_file: opt(spec.env_file),
            env: spec.env,
            port: spec.port,
            ready: opt(spec.ready),
        }
    }

    /// Its `[[config]]` table.
    fn table(&self) -> toml_edit::Table {
        let mut t = toml_edit::Table::new();
        t["name"] = toml_edit::value(&self.name);
        t["command"] = toml_edit::value(&self.command);
        if let Some(cwd) = &self.cwd {
            t["cwd"] = toml_edit::value(cwd);
        }
        if let Some(before) = &self.before {
            t["before"] = toml_edit::value(before);
        }
        if let Some(file) = &self.env_file {
            t["env_file"] = toml_edit::value(file);
        }
        if !self.env.is_empty() {
            let mut env = toml_edit::InlineTable::new();
            for (k, v) in &self.env {
                env.insert(k, v.into());
            }
            t["env"] = toml_edit::value(env);
        }
        if self.port {
            t["port"] = toml_edit::value(true);
        }
        if let Some(ready) = &self.ready {
            t["ready"] = toml_edit::value(ready);
        }
        t
    }
}

/// A relative path that does not climb out with `..`.
fn relative(key: &str, path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if p.is_absolute() {
        return Err(format!("`{key}` must be relative to the worktree root"));
    }
    if p.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!("`{key}` must stay inside the worktree"));
    }
    Ok(())
}

fn valid_env_name(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with(|c: char| c.is_ascii_digit())
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A file's configurations and problems.
#[derive(Debug, Default)]
pub struct Parsed {
    pub configs: Vec<Config>,
    pub problems: Vec<RunProblem>,
}

/// Parse `text`, the file `file` (for problems). A file that is not TOML
/// has no configurations; otherwise every valid configuration is kept and
/// each bad one is a problem.
pub fn parse(text: &str, file: &str) -> Parsed {
    let mut out = Parsed::default();
    let problem = |config: Option<String>, message: String| RunProblem {
        file: file.to_owned(),
        config,
        message,
    };
    let table: toml::Table = match toml::from_str(text) {
        Ok(t) => t,
        Err(e) => {
            out.problems.push(problem(None, e.message().to_owned()));
            return out;
        }
    };
    for key in table.keys().filter(|k| *k != "config") {
        out.problems.push(problem(
            None,
            format!("unknown key `{key}` (expected `[[config]]`)"),
        ));
    }
    let Some(list) = table.get("config") else {
        return out;
    };
    let Some(list) = list.as_array() else {
        out.problems
            .push(problem(None, "`config` must be `[[config]]` tables".into()));
        return out;
    };
    for (ix, value) in list.iter().enumerate() {
        let name = value
            .get("name")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let label = name
            .clone()
            .unwrap_or_else(|| format!("config #{}", ix + 1));
        let config = match value.clone().try_into::<Config>() {
            Ok(c) => c,
            Err(e) => {
                out.problems
                    .push(problem(Some(label), e.message().to_owned()));
                continue;
            }
        };
        if let Err(message) = config.check() {
            out.problems.push(problem(Some(label), message));
            continue;
        }
        if out.configs.iter().any(|c| c.name == config.name) {
            out.problems.push(problem(
                Some(label),
                "another configuration has this name".into(),
            ));
            continue;
        }
        out.configs.push(config);
    }
    out
}

/// Parse a dotenv file: `KEY=VALUE` lines, `#` comments, an optional
/// `export ` prefix, values optionally in single or double quotes. No
/// interpolation. Lines that are not assignments are skipped.
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !valid_env_name(key) {
            continue;
        }
        let value = value.trim();
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => match value[1..].find(q) {
                Some(end) => value[1..=end].to_owned(),
                None => value[1..].to_owned(),
            },
            // An unquoted value ends at a ` #` comment.
            _ => value
                .find(" #")
                .map_or(value, |at| value[..at].trim_end())
                .to_owned(),
        };
        out.push((key.to_owned(), value));
    }
    out
}

/// SHA-256 of `bytes`, lowercase hex.
pub fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A configuration and where it came from.
#[derive(Clone, Debug)]
pub struct Found {
    pub config: Config,
    pub source: RunSource,
}

/// A worktree's configurations: its file's, merged with the project's
/// saved in Coqo.
#[derive(Debug, Default)]
pub struct Loaded {
    pub configs: Vec<Found>,
    pub problems: Vec<RunProblem>,
    /// The file's hash and commands, when it has configurations.
    pub shared: Option<TrustRequest>,
    /// The file read: the worktree's, or the main checkout's.
    pub file: Option<PathBuf>,
}

impl Loaded {
    pub fn get(&self, name: &str) -> Option<&Found> {
        self.configs.iter().find(|f| f.config.name == name)
    }

    pub fn wire(&self) -> Vec<RunConfig> {
        self.configs
            .iter()
            .map(|f| f.config.to_wire(f.source))
            .collect()
    }

    /// Add the project's configurations saved in Coqo, after the file's.
    /// One named like a file's replaces it in place, with a problem: the
    /// file's is hidden until one of them is renamed.
    pub fn merge(&mut self, saved: Vec<Config>) {
        for config in saved {
            let found = Found {
                config,
                source: RunSource::Coqo,
            };
            match self
                .configs
                .iter_mut()
                .find(|f| f.config.name == found.config.name)
            {
                Some(slot) => {
                    self.problems.push(RunProblem {
                        file: SHARED_FILE.to_owned(),
                        config: Some(found.config.name.clone()),
                        message: "hidden by the configuration of this name saved in Coqo".into(),
                    });
                    *slot = found;
                }
                None => self.configs.push(found),
            }
        }
    }
}

/// Read the `.coqo/run.toml` a worktree at `root` uses: its own, or, when
/// its checkout has none (an old branch), `home`'s, the project's main
/// checkout (ADR 0066). Its configurations come first, in file order.
pub fn load(root: &Path, home: &Path) -> Loaded {
    let mut out = Loaded::default();
    let found = std::iter::once(root)
        .chain((home != root).then_some(home))
        .find_map(|dir| Some((dir, std::fs::read(dir.join(SHARED_FILE)).ok()?)));
    let Some((dir, bytes)) = found else {
        return out;
    };
    let label = if dir == root {
        SHARED_FILE.to_owned()
    } else {
        dir.join(SHARED_FILE).to_string_lossy().into_owned()
    };
    let text = String::from_utf8_lossy(&bytes);
    let parsed = parse(&text, &label);
    out.problems.extend(parsed.problems);
    out.file = Some(dir.join(SHARED_FILE));
    if !parsed.configs.is_empty() {
        out.shared = Some(TrustRequest {
            hash: hash(&bytes),
            commands: parsed
                .configs
                .iter()
                .map(|c| TrustCommand {
                    name: c.name.clone(),
                    command: c.command.clone(),
                    before: c.before.clone(),
                })
                .collect(),
        });
    }
    out.configs = parsed
        .configs
        .into_iter()
        .map(|config| Found {
            config,
            source: RunSource::File,
        })
        .collect();
    out
}

/// Edit the `.coqo/run.toml` text `text` (empty for a new file): drop the
/// `[[config]]` named `remove`, then append `add`. Comments and the other
/// tables stay as written. Fails on a file that is not TOML (Coqo never
/// rewrites what it cannot read) or one whose `config` is not tables.
pub fn edit_file(text: &str, remove: Option<&str>, add: Option<&Config>) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| format!("{SHARED_FILE} is not valid TOML: {e}"))?;
    if doc.get("config").is_none() {
        doc["config"] = toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new());
    }
    let list = doc["config"]
        .as_array_of_tables_mut()
        .ok_or_else(|| format!("`config` in {SHARED_FILE} is not `[[config]]` tables"))?;
    if let Some(name) = remove {
        list.retain(|t| t.get("name").and_then(toml_edit::Item::as_str) != Some(name));
    }
    if let Some(config) = add {
        list.push(config.table());
    }
    Ok(doc.to_string())
}
