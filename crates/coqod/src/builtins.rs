// SPDX-License-Identifier: Apache-2.0

//! The daemon's built-in features (PLAN §5): each registers its services and
//! contributions with the kernel registries once, at startup, through a plain
//! `register` function. Nothing is activated or deactivated later.
//!
//! **Adding a built-in feature** is one line in [`register`]:
//! `my_feature::register(registries)?` (or `report(...)` for one that must
//! not stop the others), with a function that takes a
//! [`Registrar`](coqo_kernel::Registrar) for its provider id and provides
//! its services, settings and other contributions. A crate that owns a
//! contribution point declares it before contributing to it (see
//! `coqo_agents::register_provider`).
//!
//! Services read what was registered from
//! [`DaemonContext::registries`](crate::DaemonContext).

use std::collections::BTreeMap;

use coqo_acp_host::{FsHandle, TerminalHandle};
use coqo_kernel::{KernelError, Registries};
use coqo_storage::DataDirs;
use serde_json::Value;

/// Turns the setting "Use Claude plan logins through ACP"
/// (`claude.acp.plan-logins`) off with `0`, `false` or `off`, whatever
/// `settings.toml` says.
pub const CLAUDE_PLAN_LOGINS_ENV: &str = "COQO_CLAUDE_PLAN_LOGINS";

/// Turns the setting "Append Coqo's operating guide to Claude's system
/// prompt" (`claude.guide`) off with `0`, `false` or `off`, whatever
/// `settings.toml` says.
pub const CLAUDE_GUIDE_ENV: &str = "COQO_CLAUDE_GUIDE";

/// Turns the setting "Load Coqo's Claude Code plugin" (`claude.plugin`) off
/// with `0`, `false` or `off`, whatever `settings.toml` says.
pub const CLAUDE_PLUGIN_ENV: &str = "COQO_CLAUDE_PLUGIN";

/// Whether an override variable's value turns its setting off.
fn env_off(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim(), "0" | "false" | "off"))
}

/// A switch read at startup: on unless the user's `settings.toml` sets `key`
/// to `false` or the override variable `env` turns it off.
fn startup_switch(settings: &BTreeMap<String, Value>, key: &str, env: &str) -> bool {
    !env_off(env) && settings.get(key).and_then(Value::as_bool).unwrap_or(true)
}

/// The kernel registries with every built-in feature registered. `data`
/// is the daemon's data directory (Claude's and Codex's ACP adapters are
/// installed under it); agents read and write files through `agent_fs` and run commands
/// they hand the client through `agent_terminals`. `settings` are the
/// user's settings as the daemon started
/// ([`startup_values`](crate::settings::startup_values)), for the options
/// features are built with.
pub fn registries(
    data: &DataDirs,
    agent_fs: &FsHandle,
    agent_terminals: &TerminalHandle,
    settings: &BTreeMap<String, Value>,
) -> Registries {
    let registries = Registries::new();
    register(&registries, data, agent_fs, agent_terminals, settings);
    registries
}

/// Registers every built-in feature on `registries`; see [`registries`]. A
/// feature that fails to register is logged; it never stops the daemon or
/// the other features.
pub fn register(
    registries: &Registries,
    data: &DataDirs,
    agent_fs: &FsHandle,
    agent_terminals: &TerminalHandle,
    settings: &BTreeMap<String, Value>,
) {
    let mut claude = coqo_agent_claude::ClaudeOptions::new(data.root());
    claude.fs = agent_fs.clone();
    // The adapter (0.113.0) runs its Bash tool itself and never asks for a
    // client terminal; other ACP agents built on these options would.
    claude.acp.terminals = agent_terminals.clone();
    claude.plan_logins = startup_switch(
        settings,
        coqo_agent_claude::PLAN_LOGINS_SETTING,
        CLAUDE_PLAN_LOGINS_ENV,
    );
    claude.guide = startup_switch(settings, coqo_agent_claude::GUIDE_SETTING, CLAUDE_GUIDE_ENV);
    claude.plugin = startup_switch(
        settings,
        coqo_agent_claude::PLUGIN_SETTING,
        CLAUDE_PLUGIN_ENV,
    );
    let mut codex = coqo_agent_codex::CodexOptions::new(data.root());
    codex.fs = agent_fs.clone();
    codex.acp.terminals = agent_terminals.clone();
    codex.command = settings
        .get(coqo_agent_codex::COMMAND_SETTING)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(std::path::PathBuf::from);
    report(
        crate::settings::workbench::PROVIDER,
        crate::settings::workbench::register(registries),
    );
    report(
        coqo_git::PROVIDER,
        coqo_git::register(registries, coqo_git::GitOptions::default()),
    );
    report(coqo_search::PROVIDER, coqo_search::register(registries));
    report(
        coqo_agent_claude::PROVIDER,
        coqo_agent_claude::register(registries, claude),
    );
    report(
        coqo_agent_codex::PROVIDER,
        coqo_agent_codex::register(registries, codex),
    );
    // The other ACP harnesses (#1360), after Claude and Codex.
    let harnesses = coqo_agent_acp::HarnessOptions {
        fs: agent_fs.clone(),
        terminals: agent_terminals.clone(),
        // The daemon's own unit tests find no harness, whatever the
        // developer's machine has installed: a test chat must never start
        // the developer's real OpenCode or Gemini.
        path: cfg!(test).then(std::ffi::OsString::new),
        ..coqo_agent_acp::HarnessOptions::default()
    };
    report(
        coqo_agent_acp::PROVIDER,
        coqo_agent_acp::register(
            registries,
            harnesses,
            settings
                .get(coqo_agent_acp::LIST_SETTING)
                .and_then(Value::as_bool)
                .unwrap_or(true),
            custom_agent(settings),
        ),
    );
}

/// The user-defined ACP agent from the `acp.custom.*` settings, if its
/// command is set.
fn custom_agent(settings: &BTreeMap<String, Value>) -> Option<coqo_agent_acp::Harness> {
    let text = |key: &str| settings.get(key).and_then(Value::as_str).unwrap_or("");
    let command = text(coqo_agent_acp::CUSTOM_COMMAND_SETTING);
    (!command.trim().is_empty()).then(|| {
        coqo_agent_acp::Harness::custom(
            text(coqo_agent_acp::CUSTOM_NAME_SETTING),
            command,
            text(coqo_agent_acp::CUSTOM_ARGS_SETTING),
        )
    })
}

/// Logs a built-in feature that failed to register.
fn report(feature: &str, result: Result<(), KernelError>) {
    if let Err(error) = result {
        tracing::error!(feature, %error, "a built-in feature did not register");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use coqo_kernel::{Service as _, points};

    use super::*;

    /// The daemon's registries, with data in `dir`.
    pub(crate) fn test_registries(dir: &std::path::Path) -> Registries {
        registries(
            &DataDirs::at(dir),
            &FsHandle::new(),
            &TerminalHandle::new(),
            &BTreeMap::new(),
        )
    }

    #[test]
    fn every_builtin_registers() {
        let dir = tempfile::tempdir().unwrap();
        let registries = test_registries(dir.path());
        // Git and search provide the services `git/*` and `search/*` run on.
        let git = registries
            .services
            .resolve(&<coqo_git::Git>::service_ref())
            .unwrap();
        assert_eq!(git.provider.as_str(), coqo_git::PROVIDER);
        let search = registries
            .services
            .resolve(&<coqo_search::Search>::service_ref())
            .unwrap();
        assert_eq!(search.provider.as_str(), coqo_search::PROVIDER);
        // Claude Code is a built-in provider, whether or not it is set up.
        let providers = registries
            .contributions
            .contributions_of::<points::AgentProviders>()
            .unwrap();
        assert!(
            providers
                .iter()
                .any(|p| p.id.as_str() == coqo_agent_claude::PROVIDER_ID),
            "{providers:?}"
        );
        // So is Codex.
        assert!(
            providers
                .iter()
                .any(|p| p.id.as_str() == coqo_agent_codex::PROVIDER_ID),
            "{providers:?}"
        );
        // And the other ACP harnesses, installed or not.
        for id in ["opencode-acp", "gemini-acp", "copilot-acp"] {
            assert!(providers.iter().any(|p| p.id.as_str() == id), "{id}");
        }
        // The settings sections of the workbench, git, Claude, Codex and
        // the other ACP agents.
        let sections: Vec<_> = registries
            .contributions
            .contributions_of::<points::SettingsSections>()
            .unwrap()
            .iter()
            .map(|c| c.id.to_string())
            .collect();
        for id in [
            "appearance",
            "files",
            "git",
            "claude",
            "codex",
            "acp",
            "updates",
            "mods",
        ] {
            assert!(sections.iter().any(|s| s == id), "{id}: {sections:?}");
        }
    }
}
