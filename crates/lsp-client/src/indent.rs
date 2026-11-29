// SPDX-License-Identifier: Apache-2.0

//! A file's indentation, for formatting it the way it is written (#498):
//! its `.editorconfig` first (<https://editorconfig.org>), else what its
//! text uses, else the caller's default.

use std::path::Path;

use globset::GlobBuilder;

/// How a file indents. `None` where nothing said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Indent {
    /// Columns per indent level.
    pub size: Option<u32>,
    /// Spaces (`true`) or tabs (`false`).
    pub spaces: Option<bool>,
}

impl Indent {
    /// Fill what `self` doesn't say from `other`.
    pub fn or(self, other: Indent) -> Indent {
        Indent {
            size: self.size.or(other.size),
            spaces: self.spaces.or(other.spaces),
        }
    }

    /// The tab size and spaces-or-tabs, `default` where nothing said.
    pub fn resolve(self, default: (u32, bool)) -> (u32, bool) {
        (
            self.size.unwrap_or(default.0),
            self.spaces.unwrap_or(default.1),
        )
    }
}

/// The indentation of the file at `path` (absolute) with `text`: its
/// `.editorconfig`, then what the text uses.
pub fn file_indent(path: &Path, text: &str) -> Indent {
    editorconfig(path).or(detect(text))
}

/// What the `.editorconfig` files from `path`'s folder up to the first
/// with `root = true` say about its indentation. Nearer files win, and
/// within a file, later sections.
pub fn editorconfig(path: &Path) -> Indent {
    let mut files = Vec::new();
    let mut dir = path.parent();
    while let Some(d) = dir {
        if let Ok(text) = std::fs::read_to_string(d.join(".editorconfig")) {
            let root = is_root(&text);
            files.push((d.to_path_buf(), text));
            if root {
                break;
            }
        }
        dir = d.parent();
    }
    let mut style: Option<bool> = None;
    let mut size: Option<String> = None;
    let mut tab_width: Option<u32> = None;
    // Farthest first, so nearer files override.
    for (dir, text) in files.iter().rev() {
        let Ok(rel) = path.strip_prefix(dir) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        for (key, value) in properties(text, &rel) {
            match key.as_str() {
                "indent_style" => match value.as_str() {
                    "space" => style = Some(true),
                    "tab" => style = Some(false),
                    _ => style = None,
                },
                "indent_size" => size = Some(value),
                "tab_width" => tab_width = value.parse().ok().filter(|n| *n > 0),
                _ => {}
            }
        }
    }
    let size = match size.as_deref() {
        Some("tab") => tab_width,
        Some(n) => n.parse().ok().filter(|n| *n > 0),
        // With tabs and no indent size, a level is a tab: tab_width wide.
        None if style == Some(false) => tab_width,
        None => None,
    };
    Indent {
        size,
        spaces: style,
    }
}

/// Whether the preamble (before the first section) says `root = true`.
fn is_root(text: &str) -> bool {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            return false;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("root")
        {
            return v.trim().eq_ignore_ascii_case("true");
        }
    }
    false
}

/// The `key = value` pairs (lowercased) of the sections of `text` that
/// match `rel`, the file's `/`-separated path relative to the file's
/// folder, in order.
fn properties(text: &str, rel: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut matching = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            matching = section_matches(section, rel);
            continue;
        }
        if !matching {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.push((k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase()));
        }
    }
    out
}

/// Whether section glob `section` matches `rel`. A glob without a `/`
/// matches the file name in any folder; one with a `/` is relative to the
/// `.editorconfig`'s folder.
fn section_matches(section: &str, rel: &str) -> bool {
    let glob = if section.contains('/') {
        section.trim_start_matches('/').to_owned()
    } else {
        format!("**/{section}")
    };
    GlobBuilder::new(&glob)
        .literal_separator(true)
        .build()
        .map(|g| g.compile_matcher().is_match(rel))
        .unwrap_or(false)
}

/// The indentation `text` uses: tabs or spaces by which more lines start
/// with, and for spaces the most common step between indent levels.
pub fn detect(text: &str) -> Indent {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    // How often each step between consecutive indented lines occurs.
    let mut steps = [0usize; 9];
    let mut previous = 0usize;
    for line in text.lines() {
        let body = line.trim_start_matches([' ', '\t']);
        if body.is_empty() {
            continue;
        }
        let lead = &line[..line.len() - body.len()];
        if lead.starts_with('\t') {
            tabs += 1;
            continue;
        }
        // A space before `*` continues a block comment; not an indent.
        if body.starts_with('*') && lead.len() % 2 == 1 {
            continue;
        }
        let width = lead.len();
        if width > 0 {
            spaces += 1;
        }
        if width > previous && width - previous < steps.len() {
            steps[width - previous] += 1;
        }
        previous = width;
    }
    if tabs == 0 && spaces == 0 {
        return Indent::default();
    }
    if tabs > spaces {
        return Indent {
            size: None,
            spaces: Some(false),
        };
    }
    // The most common step; ties go to the smaller one.
    let size = (2..steps.len())
        .filter(|&s| steps[s] > 0)
        .max_by_key(|&s| (steps[s], std::cmp::Reverse(s)))
        .map(|s| s as u32);
    Indent {
        size,
        spaces: Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_spaces_and_their_step() {
        let two = "fn main() {\n  if x {\n    y();\n  }\n}\n";
        assert_eq!(
            detect(two),
            Indent {
                size: Some(2),
                spaces: Some(true)
            }
        );
        let four =
            "class A {\n    fun b() {\n        c()\n    }\n    /**\n     * doc\n     */\n}\n";
        assert_eq!(detect(four).size, Some(4));
        assert_eq!(detect(four).spaces, Some(true));
    }

    #[test]
    fn detects_tabs() {
        let tabs = "func main() {\n\tif x {\n\t\ty()\n\t}\n}\n";
        assert_eq!(
            detect(tabs),
            Indent {
                size: None,
                spaces: Some(false)
            }
        );
    }

    #[test]
    fn says_nothing_without_indented_lines() {
        assert_eq!(detect("a\nb\n"), Indent::default());
        assert_eq!(detect(""), Indent::default());
    }

    #[test]
    fn editorconfig_sections_and_nesting() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join(".editorconfig"),
            "root = true\n\n[*]\nindent_style = space\nindent_size = 4\n\n[*.{js,ts}]\nindent_size = 2\n\n[Makefile]\nindent_style = tab\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("src/go")).unwrap();
        std::fs::write(
            root.join("src/go/.editorconfig"),
            "[*.go]\nindent_style = tab\ntab_width = 8\n",
        )
        .unwrap();
        let at = |p: &str| editorconfig(&root.join(p));
        assert_eq!(at("a.rs").resolve((9, false)), (4, true));
        assert_eq!(at("src/app.ts").resolve((9, false)), (2, true));
        assert_eq!(at("Makefile").spaces, Some(false));
        // The outer [*] still sets the size; the nearer file the tabs.
        assert_eq!(at("src/go/main.go").resolve((9, true)), (4, false));
        // A file with no matching section says nothing.
        std::fs::write(
            root.join(".editorconfig"),
            "root = true\n[*.md]\nindent_size = 3\n",
        )
        .unwrap();
        assert_eq!(at("a.rs"), Indent::default());
        assert_eq!(at("docs/a.md").size, Some(3));
    }

    #[test]
    fn root_stops_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path();
        std::fs::write(outer.join(".editorconfig"), "[*]\nindent_size = 8\n").unwrap();
        std::fs::create_dir_all(outer.join("p")).unwrap();
        std::fs::write(
            outer.join("p/.editorconfig"),
            "root = true\n[*]\nindent_style = tab\n",
        )
        .unwrap();
        assert_eq!(
            editorconfig(&outer.join("p/a.c")),
            Indent {
                size: None,
                spaces: Some(false)
            }
        );
        // Without root, the outer file adds its size.
        std::fs::write(outer.join("p/.editorconfig"), "[*]\nindent_style = tab\n").unwrap();
        assert_eq!(
            editorconfig(&outer.join("p/a.c")),
            Indent {
                size: Some(8),
                spaces: Some(false)
            }
        );
    }

    #[test]
    fn editorconfig_wins_over_the_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".editorconfig"),
            "root = true\n[*]\nindent_size = 3\n",
        )
        .unwrap();
        let file = dir.path().join("a.txt");
        let got = file_indent(&file, "a\n\tb\n");
        assert_eq!(
            got,
            Indent {
                size: Some(3),
                spaces: Some(false)
            }
        );
    }
}
