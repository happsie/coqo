// SPDX-License-Identifier: Apache-2.0

//! A theme file: `<config dir>/themes/<id>.toml` (#811,
//! `docs/design/themes.md`).
//!
//! ```toml
//! name = "Nord-ish"
//! appearance = "dark"          # dark or light: the base for colours left out
//! author = "someone"           # optional
//! source = "https://…"         # where it was installed from (#813)
//!
//! [colors]
//! panel = "#2E3440"
//! text = "#ECEFF4"
//!
//! [syntax]
//! keyword = "#81A1C1"
//! "comment.doc" = "#616E88"
//! ```
//!
//! Every key is optional: what a file leaves out comes from zen dark or zen
//! light, by its `appearance`. A key Coqo doesn't know, or a colour that
//! isn't `#RRGGBB`, is a problem shown on the theme's row; the rest of the
//! file still applies. Only a file that isn't TOML is refused.

use std::collections::BTreeMap;
use std::path::Path;

use coqo_ui::theme::{Theme, syntax_classes};
use coqo_ui::{Appearance, Palette, Rgb};

/// The palette tokens by group, in the order the file and the editor list
/// them. Every token is in exactly one group.
pub const GROUPS: &[(&str, &[&str])] = &[
    (
        "Surfaces",
        &[
            "ground",
            "panel",
            "panel_raised",
            "surface",
            "surface_strong",
            "surface_selected",
            "border",
            "border_strong",
            "raised_top",
            "raised_bottom",
        ],
    ),
    ("Text", &["text", "text_muted", "text_subtle"]),
    (
        "Accents",
        &[
            "sage", "sand", "bolt", "blue", "rose", "lavender", "peach", "green",
        ],
    ),
];

/// What a theme file says.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeFile {
    pub name: Option<String>,
    pub author: Option<String>,
    /// `Dark` or `Light`.
    pub appearance: Appearance,
    /// The URL it was installed from.
    pub source: Option<String>,
    /// Palette tokens it sets.
    pub colors: BTreeMap<String, Rgb>,
    /// Highlight classes it sets.
    pub syntax: BTreeMap<String, Rgb>,
}

impl Default for ThemeFile {
    fn default() -> Self {
        Self {
            name: None,
            author: None,
            appearance: Appearance::Dark,
            source: None,
            colors: BTreeMap::new(),
            syntax: BTreeMap::new(),
        }
    }
}

/// A file read, and what was wrong in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub file: ThemeFile,
    /// One line each, for the user: "`colors.panle` is not a colour Coqo
    /// knows".
    pub problems: Vec<String>,
}

/// Read a theme file's text. `Err` only when it isn't TOML.
pub fn parse(text: &str) -> Result<Parsed, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| {
        format!("not a theme file: {}", e.message().trim_end_matches('.'))
    })?;
    let mut file = ThemeFile::default();
    let mut problems = Vec::new();
    let string = |key: &str, value: &toml::Value, problems: &mut Vec<String>| match value {
        toml::Value::String(s) => Some(s.clone()),
        _ => {
            problems.push(format!("`{key}` should be text"));
            None
        }
    };
    for (key, value) in &table {
        match key.as_str() {
            "name" => file.name = string(key, value, &mut problems),
            "author" => file.author = string(key, value, &mut problems),
            "source" => file.source = string(key, value, &mut problems),
            "appearance" => match value.as_str() {
                Some("dark") => file.appearance = Appearance::Dark,
                Some("light") => file.appearance = Appearance::Light,
                _ => problems.push(format!(
                    "`appearance` should be \"dark\" or \"light\", not {value}"
                )),
            },
            "colors" => {
                file.colors = colours(key, value, &mut problems, |name| {
                    Palette::DARK.get(name).is_some()
                })
            }
            "syntax" => {
                let classes = syntax_classes();
                file.syntax = colours(key, value, &mut problems, |name| classes.contains(&name))
            }
            other => problems.push(format!("`{other}` is not a theme setting")),
        }
    }
    Ok(Parsed { file, problems })
}

/// The `#RRGGBB` values of table `key`, keeping those `known` accepts.
fn colours(
    key: &str,
    value: &toml::Value,
    problems: &mut Vec<String>,
    known: impl Fn(&str) -> bool,
) -> BTreeMap<String, Rgb> {
    let mut out = BTreeMap::new();
    let Some(table) = value.as_table() else {
        problems.push(format!("`{key}` should be a table of colours"));
        return out;
    };
    for (name, value) in table {
        if !known(name) {
            problems.push(format!("`{key}.{name}` is not a colour Coqo knows"));
            continue;
        }
        match value.as_str().and_then(Rgb::parse) {
            Some(color) => {
                out.insert(name.clone(), color);
            }
            None => problems.push(format!(
                "`{key}.{name}` should be a colour like \"#1C1D21\", not {value}"
            )),
        }
    }
    out
}

/// Read the theme file at `path`.
pub fn read(path: &Path) -> Result<Parsed, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read it: {e}"))?;
    parse(&text)
}

impl ThemeFile {
    /// The theme `id` this file describes: its base, with its colours over
    /// it.
    pub fn theme(&self, id: &str) -> Theme {
        let mut theme = Theme::zen(self.appearance);
        theme.id = id.to_owned().into();
        theme.name = self.name.clone().unwrap_or_else(|| id.to_owned()).into();
        for (token, color) in &self.colors {
            theme.palette.set(token, *color);
        }
        theme.syntax = self.syntax.clone();
        theme
    }

    /// A file for `theme` named `name`: every palette token spelled out,
    /// and the theme's own syntax colours.
    pub fn from_theme(theme: &Theme, name: &str) -> Self {
        let colors = Palette::TOKENS
            .iter()
            .filter_map(|t| Some(((*t).to_owned(), theme.palette.get(t)?)))
            .collect();
        Self {
            name: Some(name.to_owned()),
            author: None,
            appearance: match theme.appearance {
                Appearance::Light => Appearance::Light,
                _ => Appearance::Dark,
            },
            source: None,
            colors,
            syntax: theme.syntax.clone(),
        }
    }

    /// The file's text: a short header, the keys, the colours by group.
    pub fn to_toml(&self) -> String {
        let quote = |s: &str| toml::Value::String(s.to_owned()).to_string();
        let mut out = String::from(
            "# A Coqo theme. Keep it in Coqo's themes folder, or share it as a file\n\
             # on GitHub: others install it from its URL on the Themes page.\n",
        );
        if let Some(name) = &self.name {
            out += &format!("name = {}\n", quote(name));
        }
        let appearance = match self.appearance {
            Appearance::Light => "light",
            _ => "dark",
        };
        out += &format!(
            "# dark or light: the base for colours left out\nappearance = \"{appearance}\"\n"
        );
        if let Some(author) = &self.author {
            out += &format!("author = {}\n", quote(author));
        }
        if let Some(source) = &self.source {
            out += &format!("source = {}\n", quote(source));
        }
        out += "\n[colors]\n";
        for (group, tokens) in GROUPS {
            let set: Vec<_> = tokens
                .iter()
                .filter_map(|t| Some((*t, self.colors.get(*t)?)))
                .collect();
            if set.is_empty() {
                continue;
            }
            out += &format!("# {group}\n");
            for (token, color) in set {
                out += &format!("{token} = \"{}\"\n", color.hex());
            }
        }
        out += "\n[syntax]\n# Editor colours by highlight class, over the ones derived from the\n\
                # palette: keyword, type, function, string, number, comment, ...\n";
        for (class, color) in &self.syntax {
            let key = if class.contains('.') {
                quote(class)
            } else {
                class.clone()
            };
            out += &format!("{key} = \"{}\"\n", color.hex());
        }
        out
    }
}

/// A file id from a theme's name: lower case, words joined by `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "theme".to_owned()
    } else {
        out
    }
}
