// SPDX-License-Identifier: Apache-2.0

//! Home (ADR 0057): the one workspace whose chats orchestrate agents across
//! every project.
//!
//! The daemon keeps exactly one Home workspace (`workspaces.kind = 'home'`,
//! [`WorkspaceInfo::home`](coqo_protocol::methods::workspace::WorkspaceInfo::home))
//! in the folder the `home.folder` setting names, or `<data dir>/home`
//! when it is empty. [`keep`] makes sure it exists at start-up, creating
//! the folder, and re-points it when the setting changes. The workspace
//! service keeps it out of every project and refuses to remove it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use coqo_storage::DataDirs;
use futures_util::StreamExt as _;
use tokio_util::sync::CancellationToken;

use crate::settings::SettingsService;
use crate::workspace::WorkspaceService;

/// `home.folder`: the folder Home chats run in; empty for `<data dir>/home`.
pub const FOLDER: &str = "home.folder";

/// The folder Home runs in: `home.folder` if it names one, else
/// `<data dir>/home`. A relative path, or the data folder itself, is not
/// used: Home chats must not run among Coqo's databases.
pub fn folder(settings: &SettingsService, data: &DataDirs) -> PathBuf {
    let set = settings.set_value(None, FOLDER);
    resolve(set.as_ref().and_then(|v| v.as_str()), data)
}

fn resolve(set: Option<&str>, data: &DataDirs) -> PathBuf {
    let default = data.home_dir();
    let Some(set) = set.map(str::trim).filter(|s| !s.is_empty()) else {
        return default;
    };
    let path = match set.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => match std::env::home_dir() {
            Some(home) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(set),
        },
        _ => PathBuf::from(set),
    };
    if !path.is_absolute() {
        tracing::warn!(
            setting = FOLDER,
            folder = set,
            "not an absolute path; Home uses its default folder"
        );
        return default;
    }
    if same_dir(&path, data.root()) {
        tracing::warn!(
            setting = FOLDER,
            folder = set,
            "Coqo's data folder can't be Home; Home uses its default folder"
        );
        return default;
    }
    path
}

/// Whether `a` and `b` name the same folder (as written, or once resolved).
fn same_dir(a: &Path, b: &Path) -> bool {
    let a = a.components().collect::<PathBuf>();
    let b = b.components().collect::<PathBuf>();
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Make sure Home exists now, in [`folder`], and follow `home.folder` until
/// `shutdown`: a new folder re-points Home (sessions running there keep
/// their working directory). A folder that can't be used is logged, and
/// Home falls back to `<data dir>/home`.
pub fn keep(
    workspaces: &Arc<WorkspaceService>,
    settings: &Arc<SettingsService>,
    data: DataDirs,
    shutdown: CancellationToken,
) {
    let mut last = folder(settings, &data);
    if let Err(e) = workspaces.ensure_home(&last) {
        tracing::warn!(folder = %last.display(), error = %e.message, "Home can't use its folder");
        let default = data.home_dir();
        if let Err(e) = workspaces.ensure_home(&default) {
            tracing::error!(folder = %default.display(), error = %e.message, "Home can't be set up");
        }
    }
    let Ok(feed) = settings.follow() else { return };
    // The task holds the services only while it re-points Home.
    let (workspaces, settings) = (Arc::downgrade(workspaces), Arc::downgrade(settings));
    tokio::spawn(async move {
        let mut events = feed.events;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                event = events.next() => {
                    if event.is_none() {
                        break;
                    }
                    let (Some(workspaces), Some(settings)) =
                        (workspaces.upgrade(), settings.upgrade())
                    else {
                        break;
                    };
                    let now = folder(&settings, &data);
                    if now == last {
                        continue;
                    }
                    last = now.clone();
                    if let Err(e) = workspaces.point_home(now.clone()).await {
                        tracing::warn!(folder = %now.display(), error = %e.message, "Home can't move to its new folder");
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_defaults_to_its_own_folder_in_the_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let data = DataDirs::at(tmp.path().join("data"));
        let default = tmp.path().join("data/home");
        assert_eq!(resolve(None, &data), default);
        assert_eq!(resolve(Some("  "), &data), default);
        // Never the data folder itself, nor a relative path.
        let root = data.root().to_str().unwrap().to_owned();
        assert_eq!(resolve(Some(&root), &data), default);
        assert_eq!(resolve(Some(&format!("{root}/")), &data), default);
        assert_eq!(resolve(Some("orchestrate"), &data), default);
        let mine = tmp.path().join("my-home");
        assert_eq!(resolve(Some(mine.to_str().unwrap()), &data), mine);
    }
}
