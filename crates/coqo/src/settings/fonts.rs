// SPDX-License-Identifier: Apache-2.0

//! The installed font families a font setting offers (#594): monospaced
//! ones first, the rest behind a "show all" toggle, filtered by what the
//! user types. A value that is not installed stays in the list, marked
//! missing.

use coqo_ui::gpui::{TextSystem, font, px};

/// Whether `key` is a font family setting (the schema's string field).
pub fn is_family_key(key: &str) -> bool {
    key.ends_with(".font_family")
}

/// The installed families, split by whether they are monospaced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Families {
    pub mono: Vec<String>,
    pub other: Vec<String>,
}

impl Families {
    /// Ask the text system which families are installed and which of them
    /// are monospaced (an `i` is as wide as an `m`).
    pub fn installed(text_system: &TextSystem) -> Self {
        let mut names = text_system.all_font_names();
        // Hidden system families start with a dot.
        names.retain(|n| !n.is_empty() && !n.starts_with('.'));
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        let mut families = Self::default();
        for name in names {
            let id = text_system.resolve_font(&font(name.clone()));
            let width = |c| {
                text_system
                    .advance(id, px(16.), c)
                    .map(|s| s.width.as_f32())
            };
            let mono = matches!((width('i'), width('m')), (Ok(i), Ok(m)) if m > 0. && (i - m).abs() < 0.01);
            if mono {
                families.mono.push(name);
            } else {
                families.other.push(name);
            }
        }
        families
    }
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub name: String,
    /// Not installed: the current value, kept so it stays selectable.
    pub missing: bool,
}

/// The rows to show: `current` first when it is not installed, then the
/// monospaced families (and the rest when `show_all`), each only if it
/// contains `query`. Searching also looks through the rest of the families.
pub fn choices(families: &Families, current: &str, query: &str, show_all: bool) -> Vec<Choice> {
    let query = query.trim().to_lowercase();
    let matches = |n: &str| query.is_empty() || n.to_lowercase().contains(&query);
    let current = current.trim();
    let installed = |n: &str| families.mono.iter().chain(&families.other).any(|f| f == n);
    let mut rows = Vec::new();
    if !current.is_empty() && !installed(current) && matches(current) {
        rows.push(Choice {
            name: current.to_owned(),
            missing: true,
        });
    }
    let everything = show_all || !query.is_empty();
    let rest = everything.then_some(&families.other).into_iter().flatten();
    rows.extend(
        families
            .mono
            .iter()
            .chain(rest)
            .filter(|n| matches(n))
            .map(|n| Choice {
                name: n.clone(),
                missing: false,
            }),
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn families() -> Families {
        Families {
            mono: vec!["Fira Code".into(), "JetBrains Mono".into()],
            other: vec!["Inter".into(), "Noto Sans".into()],
        }
    }

    fn names(rows: &[Choice]) -> Vec<&str> {
        rows.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn monospace_first_and_filtered_as_you_type() {
        let f = families();
        assert_eq!(
            names(&choices(&f, "", "", false)),
            ["Fira Code", "JetBrains Mono"]
        );
        assert_eq!(
            names(&choices(&f, "", "", true)),
            ["Fira Code", "JetBrains Mono", "Inter", "Noto Sans"]
        );
        // Typing searches every family.
        assert_eq!(
            names(&choices(&f, "", "no", false)),
            ["JetBrains Mono", "Noto Sans"]
        );
    }

    #[test]
    fn a_missing_current_value_stays_selectable() {
        let f = families();
        let rows = choices(&f, "Comic Mono", "", false);
        assert_eq!(
            rows[0],
            Choice {
                name: "Comic Mono".into(),
                missing: true
            }
        );
        assert_eq!(rows.len(), 3);
        // An installed value is not duplicated or marked.
        assert!(
            choices(&f, "Fira Code", "", false)
                .iter()
                .all(|c| !c.missing)
        );
    }
}
