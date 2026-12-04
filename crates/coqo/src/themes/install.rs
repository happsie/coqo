// SPDX-License-Identifier: Apache-2.0

//! Installing a theme someone shared on the web (#813,
//! `docs/design/themes.md`).
//!
//! The user pastes a link: a file on GitHub (its page or its raw file), a
//! gist, or any `https` URL. [`raw_url`] turns GitHub pages into the raw
//! file, the daemon fetches it (`themes/download`), [`accept`] checks it is
//! a theme, and [`save`] writes it to the themes folder with `source` set to
//! the link, so **Update** can fetch it again. Installing a link that is
//! already installed updates that theme.

use std::rc::Rc;

use coqo_protocol::methods::themes::{Download, DownloadParams};
use coqo_ui::gpui::{App, Global, Task};

use super::file::{self, ThemeFile};
use super::{Themes, write_file};
use crate::daemon::{Daemon, DaemonError};

/// Fetches a URL's text: the daemon's `themes/download`, or a test's.
pub type Fetch = Rc<dyn Fn(String, &mut App) -> Task<Result<String, String>>>;

struct Fetcher(Fetch);
impl Global for Fetcher {}

/// Fetch through `fetch` instead of the daemon (tests).
#[cfg(test)]
pub fn set_fetch(fetch: Fetch, cx: &mut App) {
    cx.set_global(Fetcher(fetch));
}

/// The file a link points at: GitHub file pages and gists become their raw
/// file; another `https` URL is fetched as is.
pub fn raw_url(link: &str) -> Result<String, String> {
    let link = link.trim();
    let rest = match link.split_once("://") {
        Some(("https", rest)) => rest,
        Some(("http", _)) => return Err("Only https links can be installed.".into()),
        _ => return Err("That isn't a link to a theme file.".into()),
    };
    let rest = rest.split('#').next().unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.is_empty() {
        return Err("That isn't a link to a theme file.".into());
    }
    let path_only = path.split('?').next().unwrap_or_default();
    let segments: Vec<&str> = path_only.split('/').filter(|s| !s.is_empty()).collect();
    match host.to_ascii_lowercase().as_str() {
        "github.com" | "www.github.com" => match segments.as_slice() {
            [owner, repo, "blob" | "raw", r#ref, file @ ..] if !file.is_empty() => Ok(format!(
                "https://raw.githubusercontent.com/{owner}/{repo}/{ref}/{}",
                file.join("/")
            )),
            _ => Err("Link to the theme file itself, not the repository.".into()),
        },
        "gist.github.com" => match segments.as_slice() {
            [] => Err("Link to the gist itself.".into()),
            s if s.contains(&"raw") => Ok(format!("https://{host}/{}", segments.join("/"))),
            _ => Ok(format!("https://{host}/{}/raw", segments.join("/"))),
        },
        _ => Ok(link.split('#').next().unwrap_or(link).to_owned()),
    }
}

/// `text` as a theme, if it is one: TOML that has a name or a colour.
pub fn accept(text: &str) -> Result<ThemeFile, String> {
    let parsed = file::parse(text).map_err(|e| format!("That link isn't a Coqo theme: {e}."))?;
    let f = parsed.file;
    if f.name.is_none() && f.colors.is_empty() && f.syntax.is_empty() {
        return Err("That link isn't a Coqo theme: it has no name and no colours.".into());
    }
    Ok(f)
}

/// Save theme `text` fetched from `link` to the folder: as theme `into`
/// (an update), else as the theme installed from the same link, else as a
/// new file named after the theme. Returns its id.
pub fn save(themes: &Themes, link: &str, text: &str, into: Option<&str>) -> Result<String, String> {
    let theme = accept(text)?;
    let installed = themes
        .all()
        .into_iter()
        .find(|e| e.source.as_deref() == Some(link) && !e.is_shipped())
        .map(|e| e.theme.id.to_string());
    let id = match into.map(str::to_owned).or(installed) {
        Some(id) => id,
        None => {
            let stem = link
                .rsplit('/')
                .find(|s| !s.is_empty() && *s != "raw")
                .map(|s| s.trim_end_matches(".toml"))
                .unwrap_or("theme");
            let base = file::slug(theme.name.as_deref().unwrap_or(stem));
            themes.free_id(&base)
        }
    };
    let path = themes.path_of(&id);
    write_file(&path, text)?;
    file::write_key(&path, None, "source", Some(link))?;
    Ok(id)
}

fn daemon_fetch(url: String, cx: &mut App) -> Task<Result<String, String>> {
    let Some(daemon) = Daemon::global(cx) else {
        return Task::ready(Err("Coqo's daemon isn't running.".into()));
    };
    let request = daemon.read(cx).request::<Download>(DownloadParams { url });
    cx.spawn(async move |_| match request.await {
        Ok(got) => Ok(got.text),
        Err(DaemonError::Rpc(e)) => Err(format!("Couldn't get it: {}.", e.message)),
        Err(other) => Err(format!("Couldn't get it: {other:?}")),
    })
}

/// Fetch `link` and install it as theme `into` (or a new one), then make it
/// the theme in use. Answers its id.
fn fetch_and_save(
    link: String,
    into: Option<String>,
    cx: &mut App,
) -> Task<Result<String, String>> {
    let url = match raw_url(&link) {
        Ok(url) => url,
        Err(e) => return Task::ready(Err(e)),
    };
    let fetch = cx
        .try_global::<Fetcher>()
        .map(|f| f.0.clone())
        .unwrap_or_else(|| Rc::new(daemon_fetch));
    let got = fetch(url, cx);
    cx.spawn(async move |cx| {
        let text = got.await?;
        cx.update(|cx| {
            let id = save(&super::get(cx), &link, &text, into.as_deref())?;
            super::refresh(cx);
            super::choose(&id, cx);
            Ok(id)
        })
    })
}

/// Install the theme at `link`.
pub fn install(link: &str, cx: &mut App) -> Task<Result<String, String>> {
    fetch_and_save(link.trim().to_owned(), None, cx)
}

/// Fetch theme `id` again from the link it was installed from.
pub fn update(id: &str, cx: &mut App) -> Task<Result<String, String>> {
    let Some(source) = super::get(cx).find(id).and_then(|e| e.source) else {
        return Task::ready(Err(format!("`{id}` wasn't installed from a link.")));
    };
    fetch_and_save(source, Some(id.to_owned()), cx)
}

/// Theme `id`'s file, to share.
pub fn share_text(id: &str, cx: &App) -> Result<String, String> {
    let entry = super::get(cx)
        .find(id)
        .ok_or_else(|| format!("no theme `{id}`"))?;
    match entry.path {
        Some(path) => std::fs::read_to_string(&path).map_err(|e| format!("cannot read it: {e}")),
        // A shipped theme, spelled out as a file.
        None => Ok(ThemeFile::from_theme(&entry.theme, &entry.theme.name).to_toml()),
    }
}
