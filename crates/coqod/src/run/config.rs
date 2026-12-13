// SPDX-License-Identifier: Apache-2.0

//! Reading run configurations (ADR 0066): `.coqo/run.toml` and
//! `.coqo/run.local.toml`, their problems, env files and `${PORT}`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use coqo_protocol::methods::run::{
    PERSONAL_FILE, RunConfig, RunProblem, RunSource, SHARED_FILE, TrustCommand, TrustRequest,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// The longest name, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// What `${PORT}` is spelled as.
pub const PORT_VAR: &str = "${PORT}";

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

    fn check(&self) -> Result<(), String> {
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
        Ok(())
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
        }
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

/// A worktree's configurations, read from disk.
#[derive(Debug, Default)]
pub struct Loaded {
    pub configs: Vec<Found>,
    pub problems: Vec<RunProblem>,
    /// The shared file's hash and commands, when it has configurations.
    pub shared: Option<TrustRequest>,
    /// The personal file read, if one.
    pub personal_file: Option<PathBuf>,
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
}

/// Read `root`'s configurations. `main` is the main worktree of its
/// repository, when that is another folder: its personal file serves a
/// worktree that has none. `tracked` says whether git tracks a file (a
/// tracked personal file is not personal, and is ignored).
pub fn load(root: &Path, main: Option<&Path>, tracked: impl Fn(&Path, &str) -> bool) -> Loaded {
    let mut out = Loaded::default();
    if let Ok(bytes) = std::fs::read(root.join(SHARED_FILE)) {
        let text = String::from_utf8_lossy(&bytes);
        let parsed = parse(&text, SHARED_FILE);
        out.problems.extend(parsed.problems);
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
                source: RunSource::Shared,
            })
            .collect();
    }
    let candidates = std::iter::once(root).chain(main.filter(|m| *m != root));
    for dir in candidates {
        let path = dir.join(PERSONAL_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let label = if dir == root {
            PERSONAL_FILE.to_owned()
        } else {
            path.to_string_lossy().into_owned()
        };
        if tracked(dir, PERSONAL_FILE) {
            out.problems.push(RunProblem {
                file: label,
                config: None,
                message: "git tracks this file, so it is not personal: it is ignored. \
                          Remove it from git (git rm --cached) to use it."
                    .into(),
            });
            break;
        }
        let parsed = parse(&text, &label);
        out.problems.extend(parsed.problems);
        for config in parsed.configs {
            let found = Found {
                config,
                source: RunSource::Personal,
            };
            match out
                .configs
                .iter_mut()
                .find(|f| f.config.name == found.config.name)
            {
                Some(slot) => *slot = found,
                None => out.configs.push(found),
            }
        }
        out.personal_file = Some(path);
        break;
    }
    out
}
