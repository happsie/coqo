// SPDX-License-Identifier: Apache-2.0

//! `[[settings]]`: a mod's own settings (ADR 0055, "Mod settings").
//!
//! A mod declares them; Coqo draws them as the mod's section of
//! Settings → Mods, keeps non-secret values in the user's `settings.toml`
//! under `[mods."<id>"]` ([`settings_key`]) and secrets in the OS keychain,
//! and hands both to the mod. [`Setting::check_value`] is the one check of
//! a value, for the settings service and the page alike.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use serde_json::Value as Json;
use toml::{Table, Value};

use super::{Ck, Ids, kind, to_json};

/// The most settings a mod may declare.
pub const MAX_SETTINGS: usize = 30;
/// The longest `pattern`, in characters.
pub const MAX_PATTERN_LEN: usize = 200;
/// The most `options` a `select` may have.
pub const MAX_OPTIONS: usize = 30;
/// The table of the user's `settings.toml` that mods' settings live under.
pub const TABLE: &str = "mods";

static SETTING_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]{0,40}$").expect("a valid regex"));

/// The key of mod `id`'s setting `key` in the settings service:
/// `mods."acme.jira".host`. The mod's id is quoted, since it has dots.
pub fn settings_key(id: &str, key: &str) -> String {
    format!("{}.{key}", settings_table(id))
}

/// The table of mod `id`'s settings: `mods."acme.jira"`.
pub fn settings_table(id: &str) -> String {
    format!("{TABLE}.\"{id}\"")
}

/// The mod id and setting key of a settings service key made by
/// [`settings_key`]; `None` for any other key.
pub fn parse_settings_key(full: &str) -> Option<(&str, &str)> {
    let rest = full.strip_prefix(TABLE)?.strip_prefix(".\"")?;
    let (id, key) = rest.split_once("\".")?;
    (super::is_valid_id(id) && SETTING_KEY.is_match(key)).then_some((id, key))
}

/// What kind of value a setting holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingType {
    /// Text: a text field.
    String,
    /// Text kept in the OS keychain: a field that never shows it.
    Secret,
    /// `true` or `false`: a switch.
    Boolean,
    /// A number: a text field.
    Number,
    /// One of `options`: a choice.
    Select,
}

impl SettingType {
    /// Every type, in the manifest's words.
    pub const ALL: [SettingType; 5] = [
        SettingType::String,
        SettingType::Secret,
        SettingType::Boolean,
        SettingType::Number,
        SettingType::Select,
    ];

    /// Its name in the manifest and on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            SettingType::String => "string",
            SettingType::Secret => "secret",
            SettingType::Boolean => "boolean",
            SettingType::Number => "number",
            SettingType::Select => "select",
        }
    }

    /// The type named `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

/// A `pattern`, compiled to match the whole value.
#[derive(Clone, Debug)]
pub struct Pattern {
    source: String,
    regex: Regex,
}

impl Pattern {
    /// `source` as the manifest wrote it, compiled to match a whole value.
    pub fn new(source: &str) -> Result<Self, String> {
        let regex = RegexBuilder::new(&format!("^(?:{source})$"))
            .size_limit(1 << 20)
            .build()
            .map_err(|e| format!("is not a regular expression Coqo can use: {e}"))?;
        Ok(Self {
            source: source.to_owned(),
            regex,
        })
    }

    /// As the manifest wrote it.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Whether all of `text` matches.
    pub fn is_match(&self, text: &str) -> bool {
        self.regex.is_match(text)
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

/// `[[settings]]`: one of the mod's settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    /// `^[a-z][a-z0-9_]{0,40}$`, unique among the mod's settings.
    pub key: String,
    /// 1–60 characters, one line.
    pub title: String,
    /// At most 200 characters, one line.
    pub description: Option<String>,
    /// What it holds.
    pub ty: SettingType,
    /// Its value when the user set none; never for a secret.
    pub default: Option<Json>,
    /// A `select`'s choices.
    pub options: Vec<String>,
    /// Shown in an empty field (`string`, `secret`, `number`).
    pub placeholder: Option<String>,
    /// The mod needs a value: without one, its card says "Needs setup".
    pub required: bool,
    /// A `string`'s whole value must match it.
    pub pattern: Option<Pattern>,
    /// A `string`'s value must be an `https` URL.
    pub https: bool,
    /// A `number`'s lowest value.
    pub min: Option<f64>,
    /// A `number`'s highest value.
    pub max: Option<f64>,
    /// A `number` must be whole.
    pub integer: bool,
}

/// Whether `text` is an `https` URL with a host.
pub fn is_https_url(text: &str) -> bool {
    let Some(rest) = text
        .get(..8)
        .filter(|scheme| scheme.eq_ignore_ascii_case("https://"))
        .map(|_| &text[8..])
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !text.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Setting {
    /// Whether it is kept in the keychain.
    pub fn is_secret(&self) -> bool {
        self.ty == SettingType::Secret
    }

    /// Whether `value` is a value of this setting. The reason never quotes
    /// the value, so a secret's can't reach a message.
    pub fn check_value(&self, value: &Json) -> Result<(), String> {
        match self.ty {
            SettingType::String | SettingType::Secret | SettingType::Select => {
                let Some(text) = value.as_str() else {
                    return Err("expected text in quotes".into());
                };
                self.check_text(text)
            }
            SettingType::Boolean => {
                if value.is_boolean() {
                    Ok(())
                } else {
                    Err("expected true or false".into())
                }
            }
            SettingType::Number => {
                let Some(n) = value.as_f64() else {
                    return Err("expected a number".into());
                };
                if self.integer && n.fract() != 0.0 {
                    return Err("expected a whole number".into());
                }
                if let Some(min) = self.min
                    && n < min
                {
                    return Err(format!("{n} is below the minimum, {min}"));
                }
                if let Some(max) = self.max
                    && n > max
                {
                    return Err(format!("{n} is above the maximum, {max}"));
                }
                Ok(())
            }
        }
    }

    fn check_text(&self, text: &str) -> Result<(), String> {
        match self.ty {
            SettingType::Secret if text.is_empty() => Err("must not be empty".into()),
            SettingType::Select if !self.options.iter().any(|o| o == text) => {
                Err(format!("expected one of {}", self.options.join(", ")))
            }
            SettingType::String if self.https && !is_https_url(text) => {
                Err("must be an https:// address".into())
            }
            SettingType::String if self.pattern.as_ref().is_some_and(|p| !p.is_match(text)) => {
                let p = self
                    .pattern
                    .as_ref()
                    .map(Pattern::as_str)
                    .unwrap_or_default();
                Err(format!("must match the pattern `{p}`"))
            }
            _ => Ok(()),
        }
    }
}

const KEYS: &[&str] = &[
    "key",
    "title",
    "description",
    "type",
    "default",
    "options",
    "placeholder",
    "required",
    "pattern",
    "https",
    "min",
    "max",
    "integer",
];

/// `[[settings]]`, every rule of the ADR's table.
pub(super) fn check_settings(ck: &mut Ck, t: &Table) -> Vec<Setting> {
    let tables = ck.tables(t, "settings");
    if tables.len() > MAX_SETTINGS {
        ck.error(
            "settings",
            format!(
                "a mod may have at most {MAX_SETTINGS} settings, not {}",
                tables.len()
            ),
        );
    }
    let mut keys = Ids::default();
    let mut settings = Vec::new();
    for (path, s) in tables {
        ck.unknown_keys(s, &path, KEYS);
        if let Some(setting) = check_setting(ck, s, &path, &mut keys) {
            settings.push(setting);
        }
    }
    settings
}

fn check_setting(ck: &mut Ck, s: &Table, path: &str, keys: &mut Ids) -> Option<Setting> {
    let field = |name: &str| format!("{path}.{name}");
    let key = ck.string(s, "key", &field("key"), true).and_then(|key| {
        if !SETTING_KEY.is_match(&key) {
            ck.error(
                field("key"),
                "must be a lowercase letter, then up to 40 lowercase letters, digits and `_`",
            );
            return None;
        }
        keys.claim(ck, &field("key"), &key).then_some(key)
    });
    let title = ck.title(s, path, 60);
    let description = ck
        .string(s, "description", &field("description"), false)
        .inspect(|d| ck.line(d, &field("description"), 0..=200));
    let ty =
        ck.string(s, "type", &field("type"), true).and_then(|name| {
            match SettingType::from_name(&name) {
                Some(ty) => Some(ty),
                None => {
                    ck.error(
                        field("type"),
                        format!(
                            "must be one of {}, not `{name}`",
                            SettingType::ALL.map(SettingType::as_str).join(", ")
                        ),
                    );
                    None
                }
            }
        });
    let required = boolean(ck, s, "required", &field("required"));
    let https = boolean(ck, s, "https", &field("https"));
    let integer = boolean(ck, s, "integer", &field("integer"));
    let min = number(ck, s, "min", &field("min"));
    let max = number(ck, s, "max", &field("max"));
    let placeholder = ck
        .string(s, "placeholder", &field("placeholder"), false)
        .inspect(|p| ck.line(p, &field("placeholder"), 0..=100));
    let pattern = ck
        .string(s, "pattern", &field("pattern"), false)
        .and_then(|p| {
            if p.chars().count() > MAX_PATTERN_LEN {
                ck.error(
                    field("pattern"),
                    format!("must be at most {MAX_PATTERN_LEN} characters"),
                );
                return None;
            }
            Pattern::new(&p)
                .inspect_err(|e| ck.error(field("pattern"), e.clone()))
                .ok()
        });
    let options = check_options(ck, s, &field("options"));
    // What only some types take.
    if let Some(ty) = ty {
        let only = |ck: &mut Ck, name: &str, present: bool, types: &[SettingType]| {
            if present && !types.contains(&ty) {
                let names: Vec<_> = types.iter().map(|t| format!("`{}`", t.as_str())).collect();
                ck.error(
                    field(name),
                    format!(
                        "is only for {} settings, not `{}`",
                        names.join(" and "),
                        ty.as_str()
                    ),
                );
            }
        };
        use SettingType as T;
        only(ck, "options", s.contains_key("options"), &[T::Select]);
        only(
            ck,
            "placeholder",
            s.contains_key("placeholder"),
            &[T::String, T::Secret, T::Number],
        );
        only(ck, "pattern", s.contains_key("pattern"), &[T::String]);
        only(ck, "https", s.contains_key("https"), &[T::String]);
        for name in ["min", "max", "integer"] {
            only(ck, name, s.contains_key(name), &[T::Number]);
        }
        if ty == T::Select && !s.contains_key("options") {
            ck.error(field("options"), "is required for a `select` setting");
        }
        if ty == T::Secret && s.contains_key("default") {
            ck.error(
                field("default"),
                "a secret has no default: the user sets it, and it stays in their keychain",
            );
        }
    }
    if let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        ck.error(
            field("max"),
            format!("must not be below `min` ({min}), not {max}"),
        );
    }
    let mut setting = Setting {
        key: key?,
        title: title?,
        description,
        ty: ty?,
        default: None,
        options,
        placeholder,
        required,
        pattern,
        https,
        min,
        max,
        integer,
    };
    if !setting.is_secret()
        && let Some(value) = s.get("default")
    {
        match to_json(value) {
            Ok(json) => match setting.check_value(&json) {
                Ok(()) => setting.default = Some(json),
                Err(e) => ck.error(field("default"), format!("is not a value of it: {e}")),
            },
            Err(e) => ck.error(field("default"), e),
        }
    }
    Some(setting)
}

fn check_options(ck: &mut Ck, s: &Table, field: &str) -> Vec<String> {
    if !s.contains_key("options") {
        return Vec::new();
    }
    let options = ck.strings(s, "options", field);
    if !(2..=MAX_OPTIONS).contains(&options.len()) {
        ck.error(
            field,
            format!(
                "must have 2 to {MAX_OPTIONS} choices, not {}",
                options.len()
            ),
        );
    }
    let mut seen = Ids::default();
    for (i, option) in options.iter().enumerate() {
        let at = format!("{field}[{i}]");
        ck.line(option, &at, 1..=40);
        seen.claim(ck, &at, option);
    }
    options
}

fn boolean(ck: &mut Ck, t: &Table, key: &str, field: &str) -> bool {
    match t.get(key) {
        None => false,
        Some(Value::Boolean(b)) => *b,
        Some(other) => {
            ck.error(field, format!("must be true or false, not {}", kind(other)));
            false
        }
    }
}

fn number(ck: &mut Ck, t: &Table, key: &str, field: &str) -> Option<f64> {
    match t.get(key)? {
        Value::Integer(n) => Some(*n as f64),
        Value::Float(f) if f.is_finite() => Some(*f),
        other => {
            ck.error(field, format!("must be a number, not {}", kind(other)));
            None
        }
    }
}
