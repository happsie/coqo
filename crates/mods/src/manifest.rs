// SPDX-License-Identifier: Apache-2.0

//! `coqo-mod.toml`, a mod's manifest (ADR 0055, "The manifest").
//!
//! [`parse`] checks a manifest with every rule of the ADR's field table and
//! collects every problem, not just the first. Unknown keys and unknown
//! icons are [warnings](Severity::Warning): the mod still loads, so a mod
//! written for a later `api 1` minor works. Everything else is an
//! [error](Severity::Error), and a manifest with an error has no
//! [`Manifest`]: the mod is `failed`, with every problem listed.

use std::collections::HashMap;
use std::fmt;
use std::io::Read as _;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use toml::{Table, Value};

mod settings;

pub use settings::{
    MAX_SETTINGS, Pattern, Setting, SettingType, TABLE as SETTINGS_TABLE, is_https_url,
    parse_settings_key, settings_key, settings_table,
};

/// The manifest's file name, at the root of the mod's folder.
pub const FILE_NAME: &str = "coqo-mod.toml";
/// The largest manifest Coqo reads.
pub const MAX_BYTES: u64 = 64 * 1024;
/// The `api` versions this Coqo supports.
pub const SUPPORTED_API: RangeInclusive<u32> = 1..=1;
/// A pane's or status item's `order` when it gives none.
pub const DEFAULT_ORDER: u32 = 500;
/// The largest `order`: 900 and up are Coqo's own.
pub const MAX_ORDER: u32 = 899;
/// The longest mod id.
pub const MAX_ID_LEN: usize = 64;
/// The most `[[tabs]]` a manifest declares.
pub const MAX_TABS: usize = 64;
/// The most `[[panes]]` a manifest declares.
pub const MAX_PANES: usize = 64;
/// The most `[[commands]]` a manifest declares.
pub const MAX_COMMANDS: usize = 64;
/// The most `[[status_items]]` a manifest declares: the status bar is one
/// line, and coqod's per-mod limits scale with this (#1046).
pub const MAX_STATUS_ITEMS: usize = 16;
/// The most `[[tools]]` a manifest declares.
pub const MAX_TOOLS: usize = 64;

/// The icon names a manifest may use: coqo-ui's `Icon` variants in
/// kebab-case (`layout-grid` is `Icon::LayoutGrid`). Keep in step with
/// `coqo_ui::widgets::Icon::ALL`. An unknown name is a warning, and draws no
/// icon.
pub const ICONS: &[&str] = &[
    "search",
    "zap",
    "bell",
    "settings",
    "plus",
    "message-circle",
    "columns",
    "git-branch",
    "folder",
    "x",
    "rows",
    "sparkles",
    "circle-alert",
    "chevron-right",
    "chevron-left",
    "chevron-down",
    "file",
    "file-text",
    "file-code",
    "image",
    "folder-open",
    "rotate-cw",
    "check",
    "circle",
    "circle-dot",
    "square",
    "file-pen",
    "terminal",
    "brain",
    "globe",
    "trash",
    "eye",
    "shield-alert",
    "wrench",
    "arrow-right-left",
    "circle-x",
    "log-in",
    "arrow-up",
    "arrow-down",
    "refresh-cw",
    "layout-grid",
    "history",
    "undo",
    "marker-diamond",
    "caret-up",
    "caret-down",
    "lock",
    "pin",
    "list-tree",
    "git-pull-request",
    "box",
    "square-function",
    "braces",
    "variable",
    "type",
    "sliders-horizontal",
    "chevron-up",
    "panel-left-close",
    "panel-left-open",
    "files",
];

static MOD_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z0-9][a-z0-9-]*(\.[a-z0-9][a-z0-9-]*)+$").expect("a valid regex")
});
static ITEM_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]*$").expect("a valid regex"));
static TOOL_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]{0,40}$").expect("a valid regex"));

/// Whether `id` is a valid mod id: two or more segments of lowercase
/// letters, digits and `-`, at most [`MAX_ID_LEN`] characters, not under
/// the reserved `coqo.`.
pub fn is_valid_id(id: &str) -> bool {
    id_problem(id).is_none()
}

fn id_problem(id: &str) -> Option<String> {
    if id.len() > MAX_ID_LEN {
        Some(format!("must be at most {MAX_ID_LEN} characters"))
    } else if !MOD_ID.is_match(id) {
        Some(
            "must be two or more dot-separated parts of lowercase letters, digits and `-`, \
             like `acme.deploys`"
                .into(),
        )
    } else if id.split('.').next() == Some("coqo") {
        Some("`coqo.` is reserved for Coqo".into())
    } else {
        None
    }
}

/// A checked manifest. Only a manifest without errors is one.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// The mod API it speaks.
    pub api: u32,
    /// Its id, `acme.deploys`. Never changes across updates.
    pub id: String,
    /// Its name for people.
    pub name: String,
    /// Its SemVer version. Shown only: the pin says what is installed.
    pub version: semver::Version,
    /// One line about it.
    pub description: Option<String>,
    /// Who made it.
    pub authors: Vec<String>,
    /// Its `https` home page.
    pub homepage: Option<String>,
    /// The argv Coqo runs, in the mod's folder. No shell.
    pub run: Vec<String>,
    /// What it asks Coqo for, and what it says it uses.
    pub permissions: Permissions,
    /// Its tabs.
    pub tabs: Vec<Tab>,
    /// Its side menu panes.
    pub panes: Vec<Pane>,
    /// Its palette commands.
    pub commands: Vec<Command>,
    /// Its status bar items.
    pub status_items: Vec<StatusItem>,
    /// Its tools for agents.
    pub tools: Vec<Tool>,
    /// Its own settings, drawn in its section of Settings → Mods. Not part
    /// of the consent hash.
    pub settings: Vec<Setting>,
}

impl Manifest {
    /// The setting `key`.
    pub fn setting(&self, key: &str) -> Option<&Setting> {
        self.settings.iter().find(|s| s.key == key)
    }
}

/// `[permissions]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    /// What it asks Coqo for: enforced by Coqo. In the order written, each
    /// once.
    pub coqo: Vec<Permission>,
    /// Network hosts it says it talks to: shown, not enforced.
    pub network: Vec<String>,
    /// Programs it says it starts: shown, not enforced.
    pub processes: Vec<String>,
    /// Files it says it reads or writes: shown, not enforced.
    pub files: Vec<String>,
}

/// A permission Coqo enforces (ADR 0055, "Trust and permissions").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Permission {
    /// `workspace.read`: workspace files.
    WorkspaceRead,
    /// `git.read`: git.
    GitRead,
    /// `agents.read`: agent chats.
    AgentsRead,
    /// `editor.read`: open files and the selection.
    EditorRead,
    /// `keychain`: the mod's own keys in the OS keychain.
    Keychain,
    /// `edits.propose`: propose changes the user accepts or rejects.
    EditsPropose,
    /// `workspace.write`: change workspace files.
    WorkspaceWrite,
    /// `git.write`: stage and commit.
    GitWrite,
    /// `questions.write`: questions and notes in the user's code.
    QuestionsWrite,
    /// `alerts.raise`: alerts.
    AlertsRaise,
}

impl Permission {
    /// Every permission, reads first.
    pub const ALL: [Permission; 10] = [
        Permission::WorkspaceRead,
        Permission::GitRead,
        Permission::AgentsRead,
        Permission::EditorRead,
        Permission::Keychain,
        Permission::EditsPropose,
        Permission::WorkspaceWrite,
        Permission::GitWrite,
        Permission::QuestionsWrite,
        Permission::AlertsRaise,
    ];

    /// Its id in the manifest and on the wire.
    pub fn id(self) -> &'static str {
        match self {
            Permission::WorkspaceRead => "workspace.read",
            Permission::GitRead => "git.read",
            Permission::AgentsRead => "agents.read",
            Permission::EditorRead => "editor.read",
            Permission::Keychain => "keychain",
            Permission::EditsPropose => "edits.propose",
            Permission::WorkspaceWrite => "workspace.write",
            Permission::GitWrite => "git.write",
            Permission::QuestionsWrite => "questions.write",
            Permission::AlertsRaise => "alerts.raise",
        }
    }

    /// The permission with this id.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// Whether it lets the mod change something (the consent dialog shows
    /// these first, in the warn tone).
    pub fn is_write(self) -> bool {
        matches!(
            self,
            Permission::EditsPropose
                | Permission::WorkspaceWrite
                | Permission::GitWrite
                | Permission::QuestionsWrite
                | Permission::AlertsRaise
        )
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// `[[tabs]]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    /// Unique among the mod's tabs.
    pub id: String,
    /// 1–40 characters.
    pub title: String,
    /// An icon name; an unknown one is kept (and warned about).
    pub icon: Option<String>,
}

/// `[[panes]]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pane {
    /// Unique among the mod's panes.
    pub id: String,
    /// 1–40 characters.
    pub title: String,
    /// 0–[`MAX_ORDER`], [`DEFAULT_ORDER`] when not given.
    pub order: u32,
    /// An icon name.
    pub icon: Option<String>,
}

/// `[[commands]]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// Unique among the mod's commands.
    pub id: String,
    /// 1–80 characters.
    pub title: String,
    /// A tab of this mod the command opens without asking the mod.
    pub tab: Option<String>,
}

/// `[[status_items]]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    /// Unique among the mod's status items.
    pub id: String,
    /// Which end of the status bar.
    pub side: Side,
    /// 0–[`MAX_ORDER`], [`DEFAULT_ORDER`] when not given.
    pub order: u32,
}

/// Which end of the status bar a status item sits at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// `start`.
    Start,
    /// `end`.
    End,
}

impl Side {
    /// Its name in the manifest.
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Start => "start",
            Side::End => "end",
        }
    }
}

/// `[[tools]]`: a tool for agents.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    /// `^[a-z][a-z0-9_]{0,40}$`, unique among the mod's tools.
    pub name: String,
    /// 1–1,000 characters.
    pub description: String,
    /// A JSON Schema object.
    pub input_schema: serde_json::Value,
}

/// How bad a [`Problem`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// The mod can't load.
    Error,
    /// Listed on the mod's card; the mod still loads.
    Warning,
}

/// One problem with a manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// How bad it is.
    pub severity: Severity,
    /// Where: `id`, `tabs[1].title`, `permissions.coqo[0]`; empty for the
    /// whole file.
    pub field: String,
    /// What is wrong, for people.
    pub message: String,
}

impl Problem {
    /// An error at `field`.
    pub fn error(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            field: field.into(),
            message: message.into(),
        }
    }

    /// A warning at `field`.
    pub fn warning(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            field: field.into(),
            message: message.into(),
        }
    }

    /// Whether it is an error.
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.field.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.field, self.message)
        }
    }
}

/// A manifest as checked: the [`Manifest`] when it has no errors, and every
/// problem (warnings too).
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    /// The manifest, when there is no error.
    pub manifest: Option<Manifest>,
    /// Every problem, in the order of the file's fields.
    pub problems: Vec<Problem>,
}

impl Checked {
    /// A manifest that couldn't be read at all.
    pub fn failed(problem: Problem) -> Self {
        Self {
            manifest: None,
            problems: vec![problem],
        }
    }

    /// Its errors.
    pub fn errors(&self) -> impl Iterator<Item = &Problem> {
        self.problems.iter().filter(|p| p.is_error())
    }

    /// Its warnings.
    pub fn warnings(&self) -> impl Iterator<Item = &Problem> {
        self.problems.iter().filter(|p| !p.is_error())
    }

    /// Whether it has an error.
    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }
}

/// Read and check `dir`'s `coqo-mod.toml`. A missing, unreadable or too
/// large file is one error.
pub fn read(dir: &Path) -> Checked {
    read_opened(dir, std::fs::File::open(dir.join(FILE_NAME)))
}

/// [`read`] from `opened`, `dir`'s `coqo-mod.toml` as the caller opened it
/// (with no symlink followed, say).
pub fn read_opened(dir: &Path, opened: std::io::Result<std::fs::File>) -> Checked {
    let path = dir.join(FILE_NAME);
    let file = match opened {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Checked::failed(Problem::error(
                "",
                format!("There is no {FILE_NAME} in {}", dir.display()),
            ));
        }
        Err(e) => {
            return Checked::failed(Problem::error(
                "",
                format!("Can't read {}: {e}", path.display()),
            ));
        }
    };
    let mut bytes = Vec::new();
    // One byte past the cap tells a file at the cap from a larger one.
    if let Err(e) = file.take(MAX_BYTES + 1).read_to_end(&mut bytes) {
        return Checked::failed(Problem::error(
            "",
            format!("Can't read {}: {e}", path.display()),
        ));
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Checked::failed(too_large());
    }
    match String::from_utf8(bytes) {
        Ok(text) => parse(&text),
        Err(_) => Checked::failed(Problem::error("", format!("{FILE_NAME} is not UTF-8"))),
    }
}

fn too_large() -> Problem {
    Problem::error(
        "",
        format!("{FILE_NAME} is larger than {} KiB", MAX_BYTES / 1024),
    )
}

/// Check a manifest's text.
pub fn parse(text: &str) -> Checked {
    if text.len() as u64 > MAX_BYTES {
        return Checked::failed(too_large());
    }
    let table: Table = match text.parse() {
        Ok(table) => table,
        Err(e) => {
            let e: toml::de::Error = e;
            return Checked::failed(Problem::error(
                "",
                format!("{FILE_NAME} is not valid TOML: {}", e.message()),
            ));
        }
    };
    let mut ck = Ck::default();
    let manifest = check(&mut ck, &table);
    Checked {
        manifest: if ck.has_errors() { None } else { manifest },
        problems: ck.problems,
    }
}

const TOP_KEYS: &[&str] = &[
    "api",
    "id",
    "name",
    "version",
    "description",
    "authors",
    "homepage",
    "run",
    "permissions",
    "tabs",
    "panes",
    "commands",
    "status_items",
    "tools",
    "settings",
];

/// Names a mod may not take (ignoring case, spacing and punctuation), so
/// its alerts and entries can't pass for Coqo's or an agent's.
const RESERVED_NAMES: &[&str] = &[
    "coqo",
    "claude",
    "claude code",
    "codex",
    "codex cli",
    "gemini",
    "gemini cli",
    "copilot",
    "github copilot",
    "opencode",
    "goose",
    "cursor",
    "amp",
    "aider",
];

/// The names of Coqo's core alert sources (coqod's `alerts::CORE_SOURCES`;
/// a coqod test keeps the two in step). A mod's alert source is titled with
/// the mod's name, so a mod can't take one of these (#1023).
pub const CORE_ALERT_SOURCE_NAMES: &[&str] = &[
    "Permission requests",
    "Skeleton reviews",
    "Questions",
    "Blocked agents",
    "Agent errors",
    "Finished turns",
    "Proposed changes",
    "Review requests",
    "CI failures",
    "Approvals and change requests",
    "Comments and reviews",
];

/// The longest title of a tab or pane, in the manifest or rendered.
pub const MAX_VIEW_TITLE: usize = 40;

/// How `s` looks, two ways: the UTS #39 confusable skeleton of `s`
/// lowercased, and of `s`'s skeleton lowercased. The first reads `Сlaude`
/// (a Cyrillic С), `Gemini CLI` and `C0qo` as `claude`, `gemini cli` and
/// `coqo`; the second also catches an upper-case look-alike of a lower-case
/// letter, `CIaude` with a capital I.
fn looks(s: &str) -> [String; 2] {
    let skeleton = |s: &str| -> String { unicode_security::skeleton(s).collect() };
    [
        skeleton(&s.to_lowercase()),
        skeleton(&skeleton(s).to_lowercase()),
    ]
}

/// The letters and digits of how `s` looks ([`looks`]).
fn looks_squeezed(s: &str) -> [String; 2] {
    looks(s).map(|l| l.chars().filter(|c| c.is_alphanumeric()).collect())
}

/// Whether `a` and `b` look alike ([`looks_squeezed`]).
fn look_alike(a: &str, b: &str) -> bool {
    let (a, b) = (looks_squeezed(a), looks_squeezed(b));
    a.iter().any(|a| !a.is_empty() && b.contains(a))
}

/// Whether `c` changes how the text around it shows without showing
/// itself: a bidi control or an invisible character.
pub fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Whether `name` mixes scripts (UTS #39 mixed-script detection): one
/// script is fine (common characters like spaces and digits go with any),
/// and so is Latin with Han, Kana or Hangul, how such names are written.
fn mixes_scripts(name: &str) -> bool {
    use unicode_security::MixedScript as _;
    use unicode_security::mixed_script::AugmentedScriptSet;
    if name.is_single_script() {
        return false;
    }
    let latin = AugmentedScriptSet::for_char('a');
    let rest: String = name
        .chars()
        .filter(|&c| {
            let mut set = AugmentedScriptSet::for_char(c);
            set.intersect_with(latin);
            set.is_empty()
        })
        .collect();
    let set = AugmentedScriptSet::for_str(&rest);
    !(set.hanb || set.jpan || set.kore)
}

/// Why `name` can't be a mod's name, if it can't: it is, or looks like, a
/// name of Coqo, an agent or one of Coqo's alert sources (ignoring case,
/// spacing and punctuation), or it mixes scripts. A mod's name is shown on
/// its alerts, its views and in the mod list, so it mustn't pass for any of
/// those (#995, #1023).
pub fn reserved_name_problem(name: &str) -> Option<String> {
    if let Some(reserved) = RESERVED_NAMES.iter().find(|r| look_alike(name, r)) {
        return Some(format!(
            "must not be `{reserved}` or look like it, a name of Coqo or an agent"
        ));
    }
    if let Some(reserved) = CORE_ALERT_SOURCE_NAMES.iter().find(|r| look_alike(name, r)) {
        return Some(format!(
            "must not be `{reserved}` or look like it, the name of Coqo's own alerts"
        ));
    }
    if mixes_scripts(name) {
        return Some("must be in one script: it mixes scripts, like Latin with Cyrillic".into());
    }
    None
}

/// Why `title` can't be the title of a tab or pane of at most `max`
/// characters, in the manifest or rendered, if it can't: one line without
/// hidden characters, 1 to `max` characters, and not starting with `Coqo:`
/// (or a look-alike of it), which is Coqo's own.
pub fn title_problem(title: &str, max: usize) -> Option<String> {
    if title.chars().any(char::is_control) {
        return Some("must be one line".into());
    }
    if title.chars().any(is_hidden) {
        return Some("must not contain bidi or invisible characters".into());
    }
    let n = title.chars().count();
    if !(1..=max).contains(&n) {
        return Some(format!("must be 1 to {max} characters"));
    }
    let [coqo, _] = looks("coqo:");
    if looks(title).iter().any(|l| {
        l.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .starts_with(&coqo)
    }) {
        return Some("must not start with `Coqo:`, which is Coqo's own".into());
    }
    None
}

/// Checks every field; `None` when a required one is missing or wrong (the
/// caller drops the result whenever an error was recorded).
fn check(ck: &mut Ck, t: &Table) -> Option<Manifest> {
    let api = check_api(ck, t);
    if api.is_some_and(|api| api > *SUPPORTED_API.end()) {
        // Written for a newer Coqo: its other fields may mean something
        // this one doesn't know, so they aren't checked.
        return None;
    }
    ck.unknown_keys(t, "", TOP_KEYS);
    let id = ck.string(t, "id", "id", true).inspect(|id| {
        if let Some(message) = id_problem(id) {
            ck.error("id", message);
        }
    });
    let name = ck.string(t, "name", "name", true).inspect(|name| {
        ck.line(name, "name", 1..=40);
        ck.reserved_name(name);
    });
    let version =
        ck.string(t, "version", "version", true)
            .and_then(|v| match semver::Version::parse(&v) {
                Ok(v) => Some(v),
                Err(e) => {
                    ck.error(
                        "version",
                        format!("must be a SemVer version, like `0.3.0`: {e}"),
                    );
                    None
                }
            });
    let description = ck
        .string(t, "description", "description", false)
        .inspect(|d| ck.line(d, "description", 0..=200));
    let authors = ck.strings(t, "authors", "authors");
    let homepage = ck.string(t, "homepage", "homepage", false).inspect(|url| {
        let rest = url.strip_prefix("https://").unwrap_or_default();
        if rest.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            ck.error("homepage", "must be an `https://` URL");
        }
    });
    let run = check_run(ck, t);
    let permissions = check_permissions(ck, t);
    let tabs = check_tabs(ck, t);
    let panes = check_panes(ck, t);
    let commands = check_commands(ck, t, &tabs);
    let status_items = check_status_items(ck, t);
    let tools = check_tools(ck, t);
    let settings = settings::check_settings(ck, t);
    Some(Manifest {
        api: api?,
        id: id?,
        name: name?,
        version: version?,
        description,
        authors,
        homepage,
        run: run?,
        permissions,
        tabs,
        panes,
        commands,
        status_items,
        tools,
        settings,
    })
}

fn check_api(ck: &mut Ck, t: &Table) -> Option<u32> {
    let supported = format!(
        "this Coqo supports api {}",
        if SUPPORTED_API.start() == SUPPORTED_API.end() {
            SUPPORTED_API.start().to_string()
        } else {
            format!("{} to {}", SUPPORTED_API.start(), SUPPORTED_API.end())
        }
    );
    match t.get("api") {
        None => {
            ck.error("api", "is required");
            None
        }
        Some(Value::Integer(n)) => match u32::try_from(*n) {
            Ok(n) if n > *SUPPORTED_API.end() => {
                ck.error("api", format!("needs a newer Coqo: {supported}"));
                Some(n)
            }
            Ok(n) if SUPPORTED_API.contains(&n) => Some(n),
            _ => {
                ck.error("api", format!("must be a supported version: {supported}"));
                None
            }
        },
        Some(other) => {
            ck.error("api", format!("must be an integer, not {}", kind(other)));
            None
        }
    }
}

fn check_run(ck: &mut Ck, t: &Table) -> Option<Vec<String>> {
    match t.get("run") {
        None => {
            ck.error(
                "run",
                "is required: the program and its arguments, like [\"node\", \"main.js\"]",
            );
            None
        }
        Some(Value::Array(items)) if items.is_empty() => {
            ck.error("run", "must name a program");
            None
        }
        Some(Value::Array(items)) => {
            let mut run = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let field = format!("run[{i}]");
                match item {
                    Value::String(s) if s.contains('\0') => {
                        ck.error(field, "must not contain a NUL character");
                    }
                    Value::String(s) if s.chars().any(|c| c.is_control() || is_hidden(c)) => {
                        ck.error(
                            field,
                            "must not contain control, bidi or invisible characters, which \
                             could hide what runs",
                        );
                    }
                    Value::String(s) if i == 0 && s.trim().is_empty() => {
                        ck.error(field, "must name a program");
                    }
                    Value::String(s) => run.push(s.clone()),
                    other => ck.error(field, format!("must be a string, not {}", kind(other))),
                }
            }
            (run.len() == items.len()).then_some(run)
        }
        Some(other) => {
            ck.error(
                "run",
                format!("must be an array of strings, not {}", kind(other)),
            );
            None
        }
    }
}

fn check_permissions(ck: &mut Ck, t: &Table) -> Permissions {
    let Some(value) = t.get("permissions") else {
        return Permissions::default();
    };
    let Value::Table(p) = value else {
        ck.error(
            "permissions",
            format!("must be a table, not {}", kind(value)),
        );
        return Permissions::default();
    };
    ck.unknown_keys(p, "permissions", &["coqo", "network", "processes", "files"]);
    let mut coqo = Vec::new();
    match p.get("coqo") {
        None => {}
        Some(Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                let field = format!("permissions.coqo[{i}]");
                match item {
                    Value::String(id) => match Permission::from_id(id) {
                        Some(p) if coqo.contains(&p) => {
                            ck.warn(field, format!("`{id}` is listed twice"));
                        }
                        Some(p) => coqo.push(p),
                        None => ck.error(
                            field,
                            format!(
                                "`{id}` is not a permission Coqo knows; it knows {}",
                                Permission::ALL.map(Permission::id).join(", ")
                            ),
                        ),
                    },
                    other => ck.error(field, format!("must be a string, not {}", kind(other))),
                }
            }
        }
        Some(other) => ck.error(
            "permissions.coqo",
            format!("must be an array of strings, not {}", kind(other)),
        ),
    }
    Permissions {
        coqo,
        network: ck.strings(p, "network", "permissions.network"),
        processes: ck.strings(p, "processes", "permissions.processes"),
        files: ck.strings(p, "files", "permissions.files"),
    }
}

fn check_tabs(ck: &mut Ck, t: &Table) -> Vec<Tab> {
    let mut ids = Ids::default();
    let mut tabs = Vec::new();
    for (path, tab) in ck.capped_tables(t, "tabs", "tabs", MAX_TABS) {
        ck.unknown_keys(tab, &path, &["id", "title", "icon"]);
        let id = ck.item_id(tab, &path, &mut ids);
        let title = ck.title(tab, &path, MAX_VIEW_TITLE);
        let icon = ck.icon(tab, &path);
        if let (Some(id), Some(title)) = (id, title) {
            tabs.push(Tab { id, title, icon });
        }
    }
    tabs
}

fn check_panes(ck: &mut Ck, t: &Table) -> Vec<Pane> {
    let mut ids = Ids::default();
    let mut panes = Vec::new();
    for (path, pane) in ck.capped_tables(t, "panes", "panes", MAX_PANES) {
        ck.unknown_keys(pane, &path, &["id", "title", "order", "icon"]);
        let id = ck.item_id(pane, &path, &mut ids);
        let title = ck.title(pane, &path, MAX_VIEW_TITLE);
        let order = ck.order(pane, &path);
        let icon = ck.icon(pane, &path);
        if let (Some(id), Some(title)) = (id, title) {
            panes.push(Pane {
                id,
                title,
                order,
                icon,
            });
        }
    }
    panes
}

fn check_commands(ck: &mut Ck, t: &Table, tabs: &[Tab]) -> Vec<Command> {
    let mut ids = Ids::default();
    let mut commands = Vec::new();
    for (path, command) in ck.capped_tables(t, "commands", "commands", MAX_COMMANDS) {
        ck.unknown_keys(command, &path, &["id", "title", "tab"]);
        let id = ck.item_id(command, &path, &mut ids);
        let title = ck.title(command, &path, 80);
        let field = format!("{path}.tab");
        let tab = ck.string(command, "tab", &field, false).inspect(|tab| {
            if !tabs.iter().any(|t| &t.id == tab) {
                ck.error(&field, format!("`{tab}` is not one of this mod's tabs"));
            }
        });
        if let (Some(id), Some(title)) = (id, title) {
            commands.push(Command { id, title, tab });
        }
    }
    commands
}

fn check_status_items(ck: &mut Ck, t: &Table) -> Vec<StatusItem> {
    let mut ids = Ids::default();
    let mut items = Vec::new();
    for (path, item) in ck.capped_tables(t, "status_items", "status items", MAX_STATUS_ITEMS) {
        ck.unknown_keys(item, &path, &["id", "side", "order"]);
        let id = ck.item_id(item, &path, &mut ids);
        let field = format!("{path}.side");
        let side = ck
            .string(item, "side", &field, true)
            .and_then(|side| match side.as_str() {
                "start" => Some(Side::Start),
                "end" => Some(Side::End),
                _ => {
                    ck.error(&field, format!("must be `start` or `end`, not `{side}`"));
                    None
                }
            });
        let order = ck.order(item, &path);
        if let (Some(id), Some(side)) = (id, side) {
            items.push(StatusItem { id, side, order });
        }
    }
    items
}

fn check_tools(ck: &mut Ck, t: &Table) -> Vec<Tool> {
    let mut names = Ids::default();
    let mut tools = Vec::new();
    for (path, tool) in ck.capped_tables(t, "tools", "tools", MAX_TOOLS) {
        ck.unknown_keys(tool, &path, &["name", "description", "input_schema"]);
        let field = format!("{path}.name");
        let name = ck.string(tool, "name", &field, true).and_then(|name| {
            if !TOOL_NAME.is_match(&name) {
                ck.error(
                    &field,
                    "must be a lowercase letter, then up to 40 lowercase letters, digits and `_`",
                );
                return None;
            }
            names.claim(ck, &field, &name).then_some(name)
        });
        let field = format!("{path}.description");
        let description = ck
            .string(tool, "description", &field, true)
            .inspect(|d| ck.text_len(d, &field, 1..=1000));
        let field = format!("{path}.input_schema");
        let input_schema = match tool.get("input_schema") {
            None => {
                ck.error(
                    &field,
                    "is required: a JSON Schema object, as an inline table",
                );
                None
            }
            Some(value @ Value::Table(_)) => match to_json(value) {
                Ok(json) => Some(json),
                Err(message) => {
                    ck.error(&field, message);
                    None
                }
            },
            Some(other) => {
                ck.error(
                    &field,
                    format!(
                        "must be a JSON Schema object (a table), not {}",
                        kind(other)
                    ),
                );
                None
            }
        };
        if let (Some(name), Some(description), Some(input_schema)) =
            (name, description, input_schema)
        {
            tools.push(Tool {
                name,
                description,
                input_schema,
            });
        }
    }
    tools
}

/// A TOML value as JSON. Datetimes become their RFC 3339 text.
fn to_json(value: &Value) -> Result<serde_json::Value, String> {
    Ok(match value {
        Value::String(s) => serde_json::Value::String(s.clone()),
        Value::Integer(n) => serde_json::Value::from(*n),
        Value::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| format!("has a number JSON can't hold: {f}"))?,
        Value::Boolean(b) => serde_json::Value::Bool(*b),
        Value::Datetime(d) => serde_json::Value::String(d.to_string()),
        Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(to_json).collect::<Result<_, _>>()?)
        }
        Value::Table(t) => serde_json::Value::Object(
            t.iter()
                .map(|(k, v)| Ok((k.clone(), to_json(v)?)))
                .collect::<Result<_, String>>()?,
        ),
    })
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "a string",
        Value::Integer(_) => "an integer",
        Value::Float(_) => "a float",
        Value::Boolean(_) => "a boolean",
        Value::Datetime(_) => "a date",
        Value::Array(_) => "an array",
        Value::Table(_) => "a table",
    }
}

/// Ids seen among one kind of contribution, for duplicates.
#[derive(Default)]
struct Ids(HashMap<String, String>);

impl Ids {
    /// Record `id` at `field`; false (and an error) when it was seen.
    fn claim(&mut self, ck: &mut Ck, field: &str, id: &str) -> bool {
        if let Some(first) = self.0.get(id) {
            ck.error(field, format!("`{id}` is used twice (also at {first})"));
            false
        } else {
            self.0.insert(id.to_owned(), field.to_owned());
            true
        }
    }
}

/// The problems found so far.
#[derive(Default)]
struct Ck {
    problems: Vec<Problem>,
}

impl Ck {
    fn error(&mut self, field: impl Into<String>, message: impl Into<String>) {
        self.problems.push(Problem::error(field, message));
    }

    fn warn(&mut self, field: impl Into<String>, message: impl Into<String>) {
        self.problems.push(Problem::warning(field, message));
    }

    fn has_errors(&self) -> bool {
        self.problems.iter().any(Problem::is_error)
    }

    fn unknown_keys(&mut self, t: &Table, prefix: &str, known: &[&str]) {
        for key in t.keys().filter(|k| !known.contains(&k.as_str())) {
            let field = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            self.warn(
                field,
                format!("`{key}` is not a key Coqo knows; it is ignored"),
            );
        }
    }

    /// `t[key]` as a string; an error at `field` when it is required and
    /// missing, or not a string.
    fn string(&mut self, t: &Table, key: &str, field: &str, required: bool) -> Option<String> {
        match t.get(key) {
            None => {
                if required {
                    self.error(field, "is required");
                }
                None
            }
            Some(Value::String(s)) => Some(s.clone()),
            Some(other) => {
                self.error(field, format!("must be a string, not {}", kind(other)));
                None
            }
        }
    }

    /// `t[key]` as a list of strings; empty when missing.
    fn strings(&mut self, t: &Table, key: &str, field: &str) -> Vec<String> {
        match t.get(key) {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| match item {
                    Value::String(s) => Some(s.clone()),
                    other => {
                        self.error(
                            format!("{field}[{i}]"),
                            format!("must be a string, not {}", kind(other)),
                        );
                        None
                    }
                })
                .collect(),
            Some(other) => {
                self.error(
                    field,
                    format!("must be an array of strings, not {}", kind(other)),
                );
                Vec::new()
            }
        }
    }

    /// [`Self::tables`], with an error at `key` when there are over `max`
    /// (`what` names them in the message). All of them are still checked.
    fn capped_tables<'t>(
        &mut self,
        t: &'t Table,
        key: &str,
        what: &str,
        max: usize,
    ) -> Vec<(String, &'t Table)> {
        let tables = self.tables(t, key);
        if tables.len() > max {
            self.error(
                key,
                format!("a mod may have at most {max} {what}, not {}", tables.len()),
            );
        }
        tables
    }

    /// The tables of `[[key]]`, each with its field path (`tabs[0]`).
    fn tables<'t>(&mut self, t: &'t Table, key: &str) -> Vec<(String, &'t Table)> {
        match t.get(key) {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    let path = format!("{key}[{i}]");
                    match item {
                        Value::Table(table) => Some((path, table)),
                        other => {
                            self.error(path, format!("must be a table, not {}", kind(other)));
                            None
                        }
                    }
                })
                .collect(),
            Some(other) => {
                self.error(
                    key,
                    format!(
                        "must be an array of tables ([[{key}]]), not {}",
                        kind(other)
                    ),
                );
                Vec::new()
            }
        }
    }

    /// A contribution's `id`: required, `^[a-z0-9][a-z0-9-]*$`, unique.
    fn item_id(&mut self, t: &Table, path: &str, ids: &mut Ids) -> Option<String> {
        let field = format!("{path}.id");
        let id = self.string(t, "id", &field, true)?;
        if !ITEM_ID.is_match(&id) {
            self.error(
                &field,
                "must be lowercase letters, digits and `-`, like `dashboard`",
            );
            return None;
        }
        ids.claim(self, &field, &id).then_some(id)
    }

    /// A contribution's `title`: required, one line of 1 to `max`
    /// characters.
    fn title(&mut self, t: &Table, path: &str, max: usize) -> Option<String> {
        let field = format!("{path}.title");
        let title = self.string(t, "title", &field, true)?;
        if let Some(problem) = title_problem(&title, max) {
            self.error(&field, problem);
        }
        Some(title)
    }

    /// `order`: 0–[`MAX_ORDER`], [`DEFAULT_ORDER`] when missing.
    fn order(&mut self, t: &Table, path: &str) -> u32 {
        let field = format!("{path}.order");
        match t.get("order") {
            None => DEFAULT_ORDER,
            Some(Value::Integer(n)) => match u32::try_from(*n) {
                Ok(n) if n <= MAX_ORDER => n,
                _ => {
                    self.error(field, format!("must be 0 to {MAX_ORDER}, not {n}"));
                    DEFAULT_ORDER
                }
            },
            Some(other) => {
                self.error(field, format!("must be an integer, not {}", kind(other)));
                DEFAULT_ORDER
            }
        }
    }

    /// `icon`: kept as written; a warning when coqo-ui has no such icon.
    fn icon(&mut self, t: &Table, path: &str) -> Option<String> {
        let field = format!("{path}.icon");
        let icon = self.string(t, "icon", &field, false)?;
        if !ICONS.contains(&icon.as_str()) {
            self.warn(&field, format!("Coqo has no icon `{icon}`; none is drawn"));
        }
        Some(icon)
    }

    /// A mod's `name` is shown on its alerts, its views and in the mod
    /// list, so it mustn't pass for Coqo, an agent or Coqo's own alerts: an
    /// error for [`reserved_name_problem`], a warning for a name that
    /// starts with one of [`RESERVED_NAMES`] (by how it looks).
    fn reserved_name(&mut self, name: &str) {
        if let Some(problem) = reserved_name_problem(name) {
            self.error("name", problem);
            return;
        }
        let words: Vec<&str> = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let starts = RESERVED_NAMES
            .iter()
            .find(|r| (1..words.len()).any(|n| look_alike(&words[..n].concat(), r)));
        if let Some(reserved) = starts {
            self.warn(
                "name",
                format!("starts with `{reserved}`, which can look like Coqo or an agent"),
            );
        }
    }

    /// One line of `len` characters.
    fn line(&mut self, text: &str, field: &str, len: RangeInclusive<usize>) {
        if text.chars().any(char::is_control) {
            self.error(field, "must be one line");
        }
        self.text_len(text, field, len);
    }

    fn text_len(&mut self, text: &str, field: &str, len: RangeInclusive<usize>) {
        let n = text.chars().count();
        if !len.contains(&n) {
            let message = if *len.start() == 0 {
                format!("must be at most {} characters", len.end())
            } else {
                format!("must be {} to {} characters", len.start(), len.end())
            };
            self.error(field, message);
        }
    }
}

#[cfg(test)]
mod tests;
