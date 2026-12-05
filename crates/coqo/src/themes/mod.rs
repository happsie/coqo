// SPDX-License-Identifier: Apache-2.0

//! Themes (#811, epic #810; `docs/design/themes.md`).
//!
//! Besides the shipped zen dark and zen light (`coqo_ui::theme`), a user's
//! themes are TOML files in `<config dir>/themes/` ([`file`]), one theme
//! each, its id the file name without `.toml`. `appearance.theme` names the
//! theme in use: `system` (zen, following the OS), `dark`, `light`, or a
//! file's id. The UI owns the folder (PLAN §8: themes are the UI's); the
//! daemon only stores the setting.
//!
//! [`Themes`] is the folder as last read. It is read again when Coqo writes
//! to it and, while the app runs, whenever a file in it changes ([`POLL`]),
//! so a theme edited in any editor applies on save. `settings::init`
//! re-applies the chosen theme on every change.
//!
//! The Themes page of the Settings tab is [`page`].

pub mod editor;
pub mod file;
pub mod install;
pub mod page;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use coqo_ui::ActiveTokens as _;
use coqo_ui::gpui::{App, Global, Task};
use coqo_ui::theme::{Theme, ZEN_DARK, ZEN_LIGHT};
use coqo_ui::{Appearance, Rgb};

use self::file::ThemeFile;

/// `appearance.theme`'s value for zen following the OS.
pub const SYSTEM: &str = "system";
/// The folder's name in the config directory.
pub const DIR_NAME: &str = "themes";
/// How often the folder is checked for changes.
pub const POLL: Duration = Duration::from_secs(1);
/// Ids a theme file cannot have: they name the shipped choices.
const RESERVED: [&str; 3] = [SYSTEM, ZEN_DARK, ZEN_LIGHT];

/// Where the user's themes are.
pub fn default_dir() -> PathBuf {
    crate::commands::keyfile::config_dir().join(DIR_NAME)
}

/// One theme of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub theme: Theme,
    /// Its file; `None` for a shipped theme.
    pub path: Option<PathBuf>,
    pub author: Option<String>,
    /// The URL it was installed from.
    pub source: Option<String>,
    /// What is wrong in its file.
    pub problems: Vec<String>,
    /// What its file says; `None` for a shipped theme.
    pub file: Option<ThemeFile>,
}

impl Entry {
    fn shipped(appearance: Appearance) -> Self {
        Self {
            theme: Theme::zen(appearance),
            path: None,
            author: None,
            source: None,
            problems: Vec::new(),
            file: None,
        }
    }

    /// Whether it ships with Coqo.
    pub fn is_shipped(&self) -> bool {
        self.path.is_none()
    }
}

/// A `.toml` file in the folder that isn't a theme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Broken {
    /// Its file name.
    pub file: String,
    pub why: String,
}

/// What a file looked like when the folder was read: name, modified time
/// and size.
type Stamp = Vec<(PathBuf, Option<SystemTime>, u64)>;

/// The themes folder as last read. A GPUI global.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Themes {
    dir: PathBuf,
    /// The user's themes, by name.
    custom: Vec<Entry>,
    broken: Vec<Broken>,
    stamp: Stamp,
}

impl Global for Themes {}

/// The `.toml` files of `dir`, by path, with their stamps.
fn stamp(dir: &Path) -> Stamp {
    let mut files: Stamp = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .map(|path| {
            let meta = std::fs::metadata(&path).ok();
            let modified = meta.as_ref().and_then(|m| m.modified().ok());
            let len = meta.map_or(0, |m| m.len());
            (path, modified, len)
        })
        .collect();
    files.sort();
    files
}

impl Themes {
    /// Read the folder `dir` (missing is empty).
    pub fn scan(dir: &Path) -> Self {
        let stamp = stamp(dir);
        let mut custom = Vec::new();
        let mut broken = Vec::new();
        for (path, _, _) in &stamp {
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if RESERVED.contains(&id) {
                broken.push(Broken {
                    file: name,
                    why: format!("`{id}` is a shipped theme's name; rename the file"),
                });
                continue;
            }
            match file::read(path) {
                Ok(parsed) => custom.push(Entry {
                    theme: parsed.file.theme(id),
                    path: Some(path.clone()),
                    author: parsed.file.author.clone(),
                    source: parsed.file.source.clone(),
                    problems: parsed.problems,
                    file: Some(parsed.file),
                }),
                Err(why) => broken.push(Broken { file: name, why }),
            }
        }
        custom.sort_by(|a, b| {
            (a.theme.name.to_lowercase(), &a.theme.id)
                .cmp(&(b.theme.name.to_lowercase(), &b.theme.id))
        });
        Self {
            dir: dir.to_owned(),
            custom,
            broken,
            stamp,
        }
    }

    /// The folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Zen dark, zen light, then the user's themes by name.
    pub fn all(&self) -> Vec<Entry> {
        let mut all = vec![
            Entry::shipped(Appearance::Dark),
            Entry::shipped(Appearance::Light),
        ];
        all.extend(self.custom.iter().cloned());
        all
    }

    /// The files that aren't themes.
    pub fn broken(&self) -> &[Broken] {
        &self.broken
    }

    /// The theme `id`; `None` for `system` and an unknown id.
    pub fn find(&self, id: &str) -> Option<Entry> {
        match id {
            ZEN_DARK => Some(Entry::shipped(Appearance::Dark)),
            ZEN_LIGHT => Some(Entry::shipped(Appearance::Light)),
            _ => self.custom.iter().find(|e| e.theme.id == id).cloned(),
        }
    }

    /// `base`, or `base-2`, `base-3`, ...: an id no theme file has yet.
    pub fn free_id(&self, base: &str) -> String {
        let taken =
            |id: &str| RESERVED.contains(&id) || self.dir.join(format!("{id}.toml")).exists();
        if !taken(base) {
            return base.to_owned();
        }
        (2..)
            .map(|n| format!("{base}-{n}"))
            .find(|id| !taken(id))
            .expect("an unused id")
    }

    /// The path of theme file `id`.
    pub fn path_of(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.toml"))
    }
}

/// The app's themes (empty before [`init`]).
pub fn get(cx: &App) -> Themes {
    cx.try_global::<Themes>().cloned().unwrap_or_default()
}

/// The theme `id` names, if there is one (not for `system`).
pub fn lookup(id: &str, cx: &App) -> Option<Theme> {
    match cx.try_global::<Themes>() {
        Some(themes) => themes.find(id).map(|e| e.theme),
        None => Themes::default().find(id).map(|e| e.theme),
    }
}

/// The folder's poller.
struct Poll(#[allow(dead_code)] Task<()>);
impl Global for Poll {}

/// Read the user's themes folder and follow it. Idempotent.
pub fn init(cx: &mut App) {
    if !cx.has_global::<Poll>() {
        // Tests never read the user's own folder: theirs is `init_at`'s.
        let dir = if cfg!(test) {
            PathBuf::new()
        } else {
            default_dir()
        };
        init_at(dir, cx);
    }
}

/// Read the themes folder at `dir` and follow it (tests use their own).
pub fn init_at(dir: PathBuf, cx: &mut App) {
    cx.set_global(Themes::scan(&dir));
    let poll = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL).await;
            let Some(seen) = cx.update(|cx| cx.try_global::<Themes>().cloned()) else {
                continue;
            };
            // The folder may be slow (a network home): stat and read it off
            // the UI thread, and only swap the result in here.
            let (dir, old) = (seen.dir.clone(), seen.stamp.clone());
            let fresh = cx
                .background_executor()
                .spawn(async move { (stamp(&dir) != old).then(|| Themes::scan(&dir)) })
                .await;
            let Some(fresh) = fresh else { continue };
            cx.update(|cx| {
                // A `refresh` in the meantime read the folder later than we did.
                let current = cx.try_global::<Themes>();
                if current.is_some_and(|c| c.stamp == seen.stamp && c != &fresh) {
                    cx.set_global(fresh);
                }
            });
        }
    });
    cx.set_global(Poll(poll));
}

/// Read the folder again.
pub fn refresh(cx: &mut App) {
    let dir = get(cx).dir.clone();
    show_scan(Themes::scan(&dir), cx);
}

/// Use `themes`, a fresh read of the folder, if they differ from the app's.
fn show_scan(themes: Themes, cx: &mut App) {
    if cx.try_global::<Themes>() != Some(&themes) {
        cx.set_global(themes);
    }
}

/// Write `text` to `path` whole: through a temporary file, so the poller
/// never reads half a theme.
pub fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let name = path.file_name().ok_or("no file name")?.to_string_lossy();
    let partial = dir.join(format!(".{name}.partial"));
    std::fs::write(&partial, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    std::fs::rename(&partial, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// The theme in use, as a theme of its own (`System` is the zen theme it
/// resolved to).
pub fn active(cx: &App) -> Theme {
    let t = cx.tokens();
    Theme {
        id: t.theme_id.clone(),
        name: t.theme_name.clone(),
        appearance: t.appearance,
        palette: t.palette.clone(),
        syntax: t.syntax.clone(),
    }
}

/// A new theme file, a copy of the theme in use, made the theme in use.
/// Returns its id.
pub fn create_from_active(cx: &mut App) -> Result<String, String> {
    create_copy(&active(cx), cx)
}

/// A new theme file, a copy of theme `id` (shipped, or one installed from a
/// URL, which isn't edited in place), made the theme in use. Returns its
/// id.
pub fn duplicate(id: &str, cx: &mut App) -> Result<String, String> {
    let theme = lookup(id, cx).ok_or_else(|| format!("no theme `{id}`"))?;
    create_copy(&theme, cx)
}

/// A new theme file "<name> copy" with `base`'s colours, made the theme
/// in use.
fn create_copy(base: &Theme, cx: &mut App) -> Result<String, String> {
    let themes = get(cx);
    let stem = format!("{} copy", base.name);
    let (name, id) = (1..)
        .map(|n| match n {
            1 => stem.clone(),
            n => format!("{stem} {n}"),
        })
        .map(|name| {
            let id = file::slug(&name);
            (name, id)
        })
        .find(|(_, id)| themes.free_id(id) == *id)
        .expect("a free name");
    let text = ThemeFile::from_theme(base, &name).to_toml();
    write_file(&themes.path_of(&id), &text)?;
    refresh(cx);
    choose(&id, cx);
    Ok(id)
}

/// Delete theme file `id`. If it was in use, the choice goes back to the
/// default (System).
pub fn delete(id: &str, cx: &mut App) -> Result<(), String> {
    let themes = get(cx);
    let entry = themes
        .custom
        .iter()
        .find(|e| e.theme.id == id)
        .ok_or_else(|| format!("no theme `{id}`"))?;
    let path = entry.path.clone().ok_or("a shipped theme")?;
    std::fs::remove_file(&path).map_err(|e| format!("cannot delete {}: {e}", path.display()))?;
    if crate::settings::get(cx).theme_id() == id {
        crate::settings::set(cx, crate::settings::THEME, None, None);
    }
    refresh(cx);
    Ok(())
}

/// Make `id` (`system`, a shipped id or a file's) the theme in use; saved
/// in the user's settings.
pub fn choose(id: &str, cx: &mut App) {
    crate::settings::set(
        cx,
        crate::settings::THEME,
        Some(serde_json::Value::String(id.to_owned())),
        None,
    );
}

/// The swatches a row previews a theme with.
pub fn swatches(theme: &Theme) -> [Rgb; 4] {
    let p = &theme.palette;
    [p.sage, p.blue, p.lavender, p.sand]
}
