// SPDX-License-Identifier: Apache-2.0

//! The settings schema: what mods contribute to the `settings` and
//! `settings_sections` points, grouped into the settings page's sections,
//! and the check of a file's values against it.
//!
//! Installed process mods' own settings (#944, ADR 0055 "Mod settings")
//! are part of it too ([`Schema::with_mods`]): user-only fields under
//! `mods."<id>"`, checked by their manifest's rules. They aren't sections
//! of the settings page (the Mods page draws them), and a `secret` one is
//! never read from a file: it lives in the keychain.

use std::collections::BTreeMap;

use coqo_kernel::ContributionRegistry;
use coqo_kernel::contrib::{Setting, SettingScope, SettingType, SettingsSection};
use coqo_kernel::points;
use coqo_mods::manifest::{Setting as ModSetting, parse_settings_key, settings_table};
use coqo_protocol::methods::settings::{
    FieldInfo, FieldKind, FieldScope, FileSettings, SectionInfo, SettingsProblem,
};
use serde_json::Value;

use super::file::RawValues;

/// The schema in effect.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Schema {
    /// The sections, in display order.
    pub sections: Vec<SectionInfo>,
    /// Every field, by key.
    fields: BTreeMap<String, Setting>,
    /// A former key of a field, with the field's key.
    former: BTreeMap<String, String>,
    /// Each installed mod's own settings, by mod id.
    mods: BTreeMap<String, Vec<ModSetting>>,
}

/// "claude" → "Claude", "lang-web" → "Lang web".
fn title_of(id: &str) -> String {
    let text = id.replace(['-', '_'], " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn field_info(s: &Setting) -> FieldInfo {
    FieldInfo {
        key: s.key.to_string(),
        title: s.title_or_key().to_owned(),
        description: s.description.clone(),
        kind: match s.ty {
            SettingType::Boolean => FieldKind::Boolean,
            SettingType::String => FieldKind::String,
            SettingType::Text => FieldKind::Text,
            SettingType::Integer => FieldKind::Integer,
            SettingType::Number => FieldKind::Number,
            SettingType::Enum => FieldKind::Enum,
            SettingType::StringList => FieldKind::StringList,
        },
        default: s.default_value(),
        values: s.values.clone(),
        minimum: s.minimum,
        maximum: s.maximum,
        scope: match s.scope {
            SettingScope::Workspace => FieldScope::Workspace,
            SettingScope::User => FieldScope::User,
        },
    }
}

impl Schema {
    /// The schema from `sections` and `settings`, each with the mod that
    /// contributes it. A setting goes to the section whose id is the
    /// longest prefix of its key; one without gets a section named after the
    /// key's first part.
    pub fn build(
        sections: Vec<(SettingsSection, String)>,
        settings: Vec<(Setting, String)>,
    ) -> Self {
        struct Building {
            info: SectionInfo,
        }
        let mut by_id: BTreeMap<String, Building> = sections
            .into_iter()
            .map(|(s, provider)| {
                let id = s.id.to_string();
                let building = Building {
                    info: SectionInfo {
                        id: id.clone(),
                        title: s.title,
                        description: s.description,
                        notice: s.notice,
                        order: s.order,
                        provider,
                        fields: Vec::new(),
                    },
                };
                (id, building)
            })
            .collect();
        let mut fields = BTreeMap::new();
        let mut former = BTreeMap::new();
        for (setting, provider) in settings {
            let key = setting.key.as_str();
            let home = by_id
                .keys()
                .filter(|id| {
                    key.strip_prefix(id.as_str())
                        .is_some_and(|r| r.starts_with('.'))
                })
                .max_by_key(|id| id.len())
                .cloned();
            let home = home.unwrap_or_else(|| {
                let first = key.split('.').next().unwrap_or(key).to_owned();
                by_id.entry(first.clone()).or_insert_with(|| Building {
                    info: SectionInfo {
                        id: first.clone(),
                        title: title_of(&first),
                        description: None,
                        notice: None,
                        order: None,
                        provider,
                        fields: Vec::new(),
                    },
                });
                first
            });
            if let Some(section) = by_id.get_mut(&home) {
                section.info.fields.push(field_info(&setting));
            }
            for old in &setting.former_keys {
                former.insert(old.clone(), key.to_owned());
            }
            fields.insert(key.to_owned(), setting);
        }
        let mut list: Vec<Building> = by_id
            .into_values()
            .filter(|b| !b.info.fields.is_empty())
            .collect();
        list.sort_by(|a, b| {
            let rank = |s: &Building| (s.info.order.is_none(), s.info.order.unwrap_or(0));
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.info.title.cmp(&b.info.title))
        });
        let schema = Self {
            sections: list.into_iter().map(|b| b.info).collect(),
            fields,
            former,
            mods: BTreeMap::new(),
        };
        for problem in schema.collisions() {
            tracing::error!("settings schema: {problem}");
        }
        schema
    }

    /// Keys a `settings.toml` could not hold together: a key that is a
    /// dotted prefix of another (`intellisense.kotlin` beside
    /// `intellisense.kotlin.server`: one is a value, the other makes it a
    /// table), and a former key that is still a field's key. Empty for a
    /// good schema. (A former key may be a table of fields, as the switch
    /// `intellisense.kotlin` is of `intellisense.kotlin.enabled`: a write
    /// moves it before anything else, so the file can take them.)
    pub fn collisions(&self) -> Vec<String> {
        let mut out = Vec::new();
        for key in self.fields.keys() {
            let mut prefix = key.as_str();
            while let Some((head, _)) = prefix.rsplit_once('.') {
                if self.fields.contains_key(head) {
                    out.push(format!("`{head}` is a setting and a table of `{key}`"));
                }
                prefix = head;
            }
        }
        for (old, new) in &self.former {
            if self.fields.contains_key(old) {
                out.push(format!("`{old}` is a setting and a former key of `{new}`"));
            }
        }
        out
    }

    /// The field key a file's `key` stands for: `key` itself, or the field
    /// it is a former key of.
    pub fn current_key<'a>(&'a self, key: &'a str) -> &'a str {
        if self.fields.contains_key(key) {
            return key;
        }
        self.former.get(key).map_or(key, String::as_str)
    }

    /// The former keys set in `raw` whose field isn't, with the field's key
    /// and the value: what the next write moves.
    pub fn moves(&self, raw: &RawValues) -> Vec<(String, String, Value)> {
        raw.iter()
            .filter_map(|(key, v)| {
                let new = self.former.get(key)?;
                (!raw.contains_key(new)).then(|| (key.clone(), new.clone(), v.value.clone()))
            })
            .collect()
    }

    /// The schema the mods in `registry` contribute.
    pub fn from_registry(registry: &ContributionRegistry) -> Self {
        let sections = registry
            .contributions_of::<points::SettingsSections>()
            .inspect_err(|e| tracing::warn!(error = %e, "cannot list settings sections"))
            .unwrap_or_default()
            .into_iter()
            .map(|c| ((*c.value).clone(), c.provider.to_string()))
            .collect();
        let settings = registry
            .contributions_of::<points::Settings>()
            .inspect_err(|e| tracing::warn!(error = %e, "cannot list settings"))
            .unwrap_or_default()
            .into_iter()
            .map(|c| ((*c.value).clone(), c.provider.to_string()))
            .collect();
        Self::build(sections, settings)
    }

    /// The field with `key`.
    pub fn field(&self, key: &str) -> Option<&Setting> {
        self.fields.get(key)
    }

    /// This schema with `mods`' own settings (by mod id) in place of the
    /// ones it had.
    #[must_use]
    pub fn with_mods(mut self, mods: BTreeMap<String, Vec<ModSetting>>) -> Self {
        self.mods = mods;
        self
    }

    /// The mods' own settings, by mod id.
    pub fn mods(&self) -> &BTreeMap<String, Vec<ModSetting>> {
        &self.mods
    }

    /// The mod setting a key `mods."<id>".<key>` names, with its mod's id;
    /// `None` for another key, a mod that isn't installed or a key it
    /// doesn't declare.
    pub fn mod_setting(&self, key: &str) -> Option<(&str, &ModSetting)> {
        let (id, key) = parse_settings_key(key)?;
        let (id, settings) = self.mods.get_key_value(id)?;
        Some((id.as_str(), settings.iter().find(|s| s.key == key)?))
    }

    /// Whether `key` is under a mod's table, `mods."<id>"`, of any mod.
    fn under_a_mod(key: &str) -> Option<&str> {
        let rest = key.strip_prefix(coqo_mods::manifest::SETTINGS_TABLE)?;
        let rest = rest.strip_prefix(".\"")?;
        let (id, _) = rest.split_once('"')?;
        Some(id)
    }

    /// A problem with a value under `mods."<id>"`, or `None` when it is
    /// valid. `Some(None)`: quietly ignored (a mod that isn't installed:
    /// its settings were kept when it was removed).
    fn check_mod_value(
        &self,
        key: &str,
        value: &Value,
        workspace_file: bool,
    ) -> Option<Option<String>> {
        let id = Self::under_a_mod(key)?;
        if workspace_file {
            return Some(Some(format!(
                "`{key}` can only be set in your user settings, not a workspace's"
            )));
        }
        if !self.mods.contains_key(id) {
            return Some(None);
        }
        let Some((_, setting)) = self.mod_setting(key) else {
            return Some(Some(format!(
                "`{key}` is not a setting of the mod `{id}` (`{}`)",
                settings_table(id)
            )));
        };
        if setting.is_secret() {
            return Some(Some(format!(
                "`{key}` is a secret: Coqo keeps it in your keychain, never in a file; this one is ignored"
            )));
        }
        Some(
            setting
                .check_value(value)
                .err()
                .map(|e| format!("`{key}`: {e}")),
        )
    }

    /// Check a file's `raw` values: the valid ones, and a problem for each
    /// other one. In a workspace file, user-only settings are problems too.
    pub fn check(
        &self,
        raw: &RawValues,
        workspace_file: bool,
    ) -> (BTreeMap<String, Value>, Vec<SettingsProblem>) {
        let mut values = BTreeMap::new();
        let mut problems = Vec::new();
        for (written, raw_value) in raw {
            // A former key reads as its field, unless the file sets the
            // field too.
            let key = self.current_key(written);
            let problem = |message: String| SettingsProblem {
                key: Some(key.to_owned()),
                line: raw_value.line,
                message,
            };
            if key != written && raw.contains_key(key) {
                problems.push(SettingsProblem {
                    key: Some(written.clone()),
                    ..problem(format!(
                        "`{written}` is now `{key}`, which is set too: this one is ignored"
                    ))
                });
                continue;
            }
            let raw = raw_value;
            if let Some(outcome) = self.check_mod_value(key, &raw.value, workspace_file) {
                match outcome {
                    Some(message) => problems.push(problem(message)),
                    None if !workspace_file && self.mod_setting(key).is_some() => {
                        values.insert(key.to_owned(), raw.value.clone());
                    }
                    None => {}
                }
                continue;
            }
            let Some(field) = self.field(key) else {
                problems.push(problem(format!("`{key}` is not a known setting")));
                continue;
            };
            if workspace_file && field.scope == SettingScope::User {
                problems.push(problem(format!(
                    "`{key}` can only be set in your user settings, not a workspace's"
                )));
                continue;
            }
            match field.check_value(&raw.value) {
                Ok(()) => {
                    values.insert(key.to_owned(), raw.value.clone());
                }
                Err(e) => problems.push(problem(format!("`{key}`: {e}"))),
            }
        }
        (values, problems)
    }

    /// [`check`](Self::check) into a [`FileSettings`] at `path`, with the
    /// file's own `syntax` problem first.
    pub fn file_settings(
        &self,
        path: String,
        exists: bool,
        raw: &RawValues,
        syntax: Option<&SettingsProblem>,
        workspace_file: bool,
    ) -> FileSettings {
        let (values, mut problems) = self.check(raw, workspace_file);
        if let Some(syntax) = syntax {
            problems.insert(0, syntax.clone());
        }
        FileSettings {
            path,
            exists,
            values,
            problems,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::file::parse;
    use super::*;

    fn id(s: &str) -> coqo_kernel::ContributionId {
        s.parse().unwrap()
    }

    fn schema() -> Schema {
        Schema::build(
            vec![
                (
                    SettingsSection::new(id("files"), "Files")
                        .with_order(20)
                        .with_notice("Applies after a restart."),
                    "coqo.workbench".into(),
                ),
                (
                    SettingsSection::new(id("appearance"), "Appearance").with_order(10),
                    "coqo.workbench".into(),
                ),
                (SettingsSection::new(id("empty"), "Empty"), "x".into()),
            ],
            vec![
                (
                    Setting::boolean(id("files.auto_reveal"), "Reveal", false),
                    "coqo.workbench".into(),
                ),
                (
                    Setting::enumeration(
                        id("appearance.theme"),
                        "Theme",
                        ["system", "dark", "light"],
                        "system",
                    )
                    .user_only(),
                    "coqo.workbench".into(),
                ),
                (
                    Setting::boolean(id("claude.acp.plan-logins"), "Plan", true),
                    "coqo.claude".into(),
                ),
            ],
        )
    }

    #[test]
    fn groups_fields_into_ordered_sections() {
        let s = schema();
        let ids: Vec<_> = s.sections.iter().map(|s| s.id.as_str()).collect();
        // Ordered ones first; `claude` has no section of its own; `empty`
        // has no fields.
        assert_eq!(ids, ["appearance", "files", "claude"]);
        assert_eq!(s.sections[2].title, "Claude");
        assert_eq!(s.sections[2].provider, "coqo.claude");
        assert_eq!(s.sections[0].fields[0].scope, FieldScope::User);
        assert_eq!(s.sections[0].fields[0].default, json!("system"));
        // A section's notice reaches the UI; one without has none.
        assert_eq!(
            s.sections[1].notice.as_deref(),
            Some("Applies after a restart.")
        );
        assert_eq!(s.sections[0].notice, None);
        assert_eq!(s.sections[2].notice, None);
    }

    /// A key that is a table of another can't be saved beside it (#556).
    #[test]
    fn a_key_that_is_a_table_of_another_is_a_collision() {
        let s = |keys: &[&str]| {
            Schema::build(
                Vec::new(),
                keys.iter()
                    .map(|k| (Setting::boolean(id(k), "x", false), "p".to_owned()))
                    .collect(),
            )
        };
        assert_eq!(
            s(&["intellisense.kotlin", "intellisense.kotlin.server"]).collisions(),
            ["`intellisense.kotlin` is a setting and a table of `intellisense.kotlin.server`"]
        );
        assert_eq!(
            s(&["a", "a.b.c"]).collisions(),
            ["`a` is a setting and a table of `a.b.c`"]
        );
        // Siblings and shared stems are fine.
        assert!(
            s(&[
                "intellisense.kotlin.enabled",
                "intellisense.kotlin.server",
                "files.auto",
                "files.auto_reveal"
            ])
            .collisions()
            .is_empty()
        );
        let with_former = Schema::build(
            Vec::new(),
            vec![
                (
                    Setting::boolean(id("a.b"), "x", false).with_former_key("a.c"),
                    "p".to_owned(),
                ),
                (Setting::boolean(id("a.c"), "x", false), "p".to_owned()),
            ],
        );
        assert_eq!(
            with_former.collisions(),
            ["`a.c` is a setting and a former key of `a.b`"]
        );
    }

    /// A former key reads as its setting, unless the file sets that too.
    #[test]
    fn a_former_key_reads_as_its_setting() {
        let s = Schema::build(
            Vec::new(),
            vec![
                (
                    Setting::boolean(id("lang.kotlin.enabled"), "Kotlin", false)
                        .with_former_key("lang.kotlin"),
                    "p".to_owned(),
                ),
                (
                    Setting::string(id("lang.kotlin.server"), "Server", ""),
                    "p".to_owned(),
                ),
            ],
        );
        let raw = parse("s", "[lang]\nkotlin = true\n").unwrap();
        let (values, problems) = s.check(&raw, false);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            values,
            [("lang.kotlin.enabled".to_owned(), json!(true))].into()
        );
        assert_eq!(
            s.moves(&raw),
            [(
                "lang.kotlin".to_owned(),
                "lang.kotlin.enabled".to_owned(),
                json!(true)
            )]
        );
        // A bad value is the setting's problem.
        let raw = parse("s", "[lang]\nkotlin = \"yes\"\n").unwrap();
        let (_, problems) = s.check(&raw, false);
        assert_eq!(problems[0].key.as_deref(), Some("lang.kotlin.enabled"));
        assert_eq!(problems[0].line, Some(2));
        // The new form needs nothing moved.
        let raw = parse("s", "[lang.kotlin]\nenabled = true\nserver = \"x\"\n").unwrap();
        assert!(s.moves(&raw).is_empty());
        assert_eq!(s.check(&raw, false).0.len(), 2);
    }

    #[test]
    fn checks_values_with_readable_problems() {
        let s = schema();
        let raw = parse(
            "settings.toml",
            "[appearance]\ntheme = \"blue\"\n[files]\nauto_reveal = true\nauto_reveel = true\n",
        )
        .unwrap();
        let (values, problems) = s.check(&raw, false);
        assert_eq!(
            values,
            [("files.auto_reveal".to_owned(), json!(true))].into()
        );
        let messages: Vec<_> = problems
            .iter()
            .map(|p| (p.line, p.message.as_str()))
            .collect();
        assert_eq!(
            messages,
            [
                (
                    Some(2),
                    "`appearance.theme`: `blue` is not one of system, dark, light"
                ),
                (Some(5), "`files.auto_reveel` is not a known setting"),
            ]
        );
        let raw = parse("s", "[appearance]\ntheme = \"dark\"\n").unwrap();
        let (values, problems) = s.check(&raw, true);
        assert!(values.is_empty());
        assert!(
            problems[0]
                .message
                .contains("only be set in your user settings")
        );
    }

    /// A mod's own settings (#944): checked by its manifest's rules, from
    /// the user's file only; a secret is never read from a file; a removed
    /// mod's kept table is quietly ignored.
    #[test]
    fn mod_settings_are_user_only_and_never_secrets_from_files() {
        let manifest = coqo_mods::manifest::parse(
            "api = 1\nid = \"me.jira\"\nname = \"J\"\nversion = \"0.1.0\"\nrun = [\"x\"]\n\
             [[settings]]\nkey = \"host\"\ntitle = \"Host\"\ntype = \"string\"\nhttps = true\n\
             [[settings]]\nkey = \"token\"\ntitle = \"Token\"\ntype = \"secret\"\n",
        )
        .manifest
        .unwrap();
        let s = schema().with_mods([("me.jira".to_owned(), manifest.settings)].into());
        let text = "[mods]\n[mods.\"me.jira\"]\nhost = \"https://a.example\"\ntoken = \"hunter2-canary\"\nnope = 1\n\
                    [mods.\"me.gone\"]\nhost = \"kept\"\n";
        let raw = parse("s", text).unwrap();
        let (values, problems) = s.check(&raw, false);
        assert_eq!(
            values,
            [(
                "mods.\"me.jira\".host".to_owned(),
                json!("https://a.example")
            )]
            .into()
        );
        let messages: Vec<_> = problems.iter().map(|p| p.message.as_str()).collect();
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(
            messages[0].contains("is not a setting of the mod `me.jira`"),
            "{messages:?}"
        );
        assert!(messages[1].contains("is a secret"), "{messages:?}");
        assert!(messages.iter().all(|m| !m.contains("hunter2")));
        let bad = parse("s", "[mods.\"me.jira\"]\nhost = \"http://a\"\n").unwrap();
        assert!(s.check(&bad, false).1[0].message.contains("https"));
        // A workspace's file: none of it, whatever the mod.
        let (values, problems) = s.check(&raw, true);
        assert!(values.is_empty());
        assert_eq!(problems.len(), 4);
        assert!(
            problems
                .iter()
                .all(|p| p.message.contains("only be set in your user settings"))
        );
    }
}
