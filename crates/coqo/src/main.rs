// SPDX-License-Identifier: Apache-2.0

//! `coqo`: the Coqo desktop UI and CLI.
//!
//! `coqo` opens the workbench window and restores the last workspace;
//! `coqo <folder>` opens that folder. Either way the window attaches to
//! `coqod`, starting it if needed (PLAN §4.3). More windows share the
//! connection (`windows`). CLI subcommands arrive in later issues (PLAN §12).

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

mod activity;
mod agents;
mod alerts;
mod branches;
mod chat;
mod codenav;
mod commands;
mod daemon;
mod diff;
mod files;
mod git;
mod inbox;
mod intellisense;
mod layout;
mod mods;
mod pr_view;
mod problems;
mod providers;
mod questions;
mod resize;
mod resume;
mod run;
mod search;
mod settings;
mod shell;
mod skeleton;
mod skeleton_status;
mod terminal;
mod themes;
mod threads;
mod ui_log;
mod update;
mod walkthrough;
mod welcome;
mod windows;
mod workspace;
mod worktrees;

#[cfg(test)]
mod attach_tests;
#[cfg(test)]
mod keys_tests;
#[cfg(test)]
mod no_key_hints_tests;
#[cfg(test)]
mod real_jdtls_tests;
#[cfg(test)]
mod real_jvm_click_tests;
#[cfg(test)]
mod skeleton_card_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod workspace_load_tests;

use std::{path::PathBuf, process::ExitCode, rc::Rc};

use coqo_ui::{dock::store::JsonFileLayoutStore, gpui::QuitMode};

const USAGE: &str = "usage: coqo [<folder>] | --version | --test-notification";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version" | "-V"] => {
            println!("coqo {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        // Sends one OS notification step by step and prints what happened
        // (#1299).
        ["--test-notification"] => {
            if alerts::diagnose::test_notification() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        ["--help" | "-h"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        [] => {
            run(None);
            ExitCode::SUCCESS
        }
        [path] if !path.starts_with('-') => match folder(path) {
            Ok(folder) => {
                run(Some(folder));
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("coqo: {err}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("coqo: unexpected arguments `{}`\n{USAGE}", args.join(" "));
            ExitCode::FAILURE
        }
    }
}

/// The folder to open: absolute, since the daemon has its own working
/// directory.
fn folder(path: &str) -> Result<PathBuf, String> {
    let canonical =
        std::fs::canonicalize(path).map_err(|e| format!("cannot open `{path}`: {e}"))?;
    if canonical.is_dir() {
        Ok(canonical)
    } else {
        Err(format!("`{path}` is not a folder"))
    }
}

/// The UI's own files: `$COQO_DATA_DIR/ui` if set, otherwise under the
/// per-user data directory (PLAN §8): `$XDG_DATA_HOME/coqo/ui` on Linux,
/// `~/Library/Application Support/Coqo/ui` on macOS.
fn ui_dir() -> PathBuf {
    let base = std::env::var_os("COQO_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let name = if cfg!(target_os = "macos") {
                "Coqo"
            } else {
                "coqo"
            };
            dirs::data_dir().map(|d| d.join(name))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("coqo"));
    base.join("ui")
}

/// Where layouts are kept while `coqod` is unreachable (and where they lived
/// before the daemon kept them).
fn layout_dir() -> PathBuf {
    ui_dir().join("layouts")
}

fn run(folder: Option<PathBuf>) {
    ui_log::init(&ui_dir().join("coqo.log"));
    let app = coqo_ui::application().with_quit_mode(QuitMode::LastWindowClosed);
    app.run(move |cx| {
        // The theme from the user's file, before the daemon answers.
        settings::load(&settings::path(), cx);
        coqo_ui::init(settings::get(cx).theme(), cx);
        let daemon = match daemon::DaemonConfig::from_env() {
            Ok(config) => Some(daemon::init(config, cx)),
            Err(err) => {
                eprintln!("coqo: {err}");
                None
            }
        };
        // Before the first connection is up: it decides on "welcome back".
        let last_seen = agents::away::FileLastSeen::new(ui_dir().join("presence.json"));
        agents::away::init(Rc::new(last_seen), cx);
        workspace::init(folder, cx);
        shell::init(cx);
        settings::init(cx);
        commands::use_files(
            commands::CommandFiles {
                keybindings: Some(commands::keyfile::path()),
                recent: Some(ui_dir().join("recent-commands.json")),
            },
            cx,
        );
        files::finder::keep_recent_in(ui_dir().join("recent-files.json"), cx);
        worktrees::keep_pinned_in(ui_dir().join("pinned-worktrees.json"), cx);
        worktrees::keep_hidden_in(ui_dir().join("hidden-worktrees.json"), cx);
        if let Some(daemon) = daemon {
            let handle = daemon.read(cx).handle();
            terminal::init(Rc::new(terminal::DaemonBackend::new(handle)), cx);
        }
        let fallback = Rc::new(JsonFileLayoutStore::new(layout_dir()));
        let store = layout::DaemonLayoutStore::install(fallback, shell::DEFAULT_WORKSPACE, cx);
        windows::init(store, cx);
        if let Err(err) = windows::open(cx) {
            eprintln!("coqo: failed to open window: {err:#}");
            cx.quit();
        }
        cx.activate(true);
    });
}
