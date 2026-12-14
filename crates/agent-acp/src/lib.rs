// SPDX-License-Identifier: Apache-2.0

//! `coqo.acp`: the agent harnesses that speak the Agent Client Protocol
//! themselves (OpenCode, Gemini CLI, GitHub Copilot CLI, Cursor CLI, …) as
//! agent providers, each the user's own CLI and login (PLAN §7.3, ADR 0067).
//!
//! - **A small catalogue** ([`catalogue`]): per harness its id, name, the
//!   executable to find on `PATH`, the arguments that start it in ACP mode,
//!   how to install it and how to sign in. Every entry is backed by the
//!   project's own docs or the ACP registry (ADR 0067).
//! - **The user's own CLI.** Coqo runs the executable it found, unmodified
//!   and unwrapped, in the daemon's environment. It installs no harness and
//!   no adapter, implements no login or OAuth flow, never calls ACP
//!   `authenticate`, never reads a harness's config or credential
//!   directories and never proxies its traffic. When a harness reports
//!   `auth_required`, the chat shows its own sign-in command, and a button
//!   opens it in a terminal tab for the user to sign in there.
//! - **Everything else is the ACP host's** (`coqo-acp-host`): permissions,
//!   `fs/*`, `terminal/*`, the `coqo-editor` MCP server in `session/new`,
//!   plans, tool calls, diffs, modes and config options as far as the
//!   harness offers them. What a harness lacks (session resume, modes,
//!   images, a system prompt) degrades as the host already handles it.
//! - **Listing:** every catalogue harness is listed in `agents/providers`;
//!   one that isn't installed shows as not ready, with what to install.
//!   Its per-agent settings (effort, auto-compact) are added only when it
//!   is installed as the daemon starts.
//! - **A user-defined agent** (settings `acp.custom.*`): any other ACP
//!   agent, by name, command and arguments, listed once its command is set.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

pub mod catalogue;
mod provider;

use std::sync::Arc;

use coqo_agents::register_provider_with;
use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind, Setting, SettingsSection};
use coqo_kernel::{KernelError, Registries};

pub use catalogue::{Harness, catalogue};
pub use provider::{Found, HarnessOptions, HarnessProvider, command, detect, status};

/// Who registers the providers and the `acp` settings.
pub const PROVIDER: &str = "coqo.acp";

/// The provider id of the user-defined agent.
pub const CUSTOM_ID: &str = "custom-acp";

/// The setting "List the other ACP agents": off, the catalogue's harnesses
/// are not listed at all (the custom agent still is).
pub const LIST_SETTING: &str = "acp.harnesses";

/// The setting "Custom agent: name".
pub const CUSTOM_NAME_SETTING: &str = "acp.custom.name";

/// The setting "Custom agent: command": its executable, an absolute path
/// or a name on `PATH`. Empty: no custom agent.
pub const CUSTOM_COMMAND_SETTING: &str = "acp.custom.command";

/// The setting "Custom agent: arguments", split on whitespace.
pub const CUSTOM_ARGS_SETTING: &str = "acp.custom.args";

/// The provider's metadata in `agent_providers`.
pub fn provider_info(harness: &Harness) -> AgentProviderInfo {
    AgentProviderInfo {
        id: harness.id.parse().expect("a valid id"),
        name: harness.name.clone(),
        kind: AgentProviderKind::Acp,
        description: Some(format!("Your own {} and its login, over ACP", harness.name)),
    }
}

/// The `acp` settings section: the user-defined agent.
fn register_settings(cx: &coqo_kernel::Registrar) -> Result<(), KernelError> {
    cx.register_settings(
        SettingsSection::new("acp".parse()?, "Other ACP agents")
            .with_description(
                "Coqo starts your own, unmodified agent CLI and you sign in there. Coqo \
                 never sees or stores your login. Add any agent that speaks ACP on stdio.",
            )
            .with_notice(
                "These are read when Coqo's daemon starts, so a change applies once it \
                 restarts.",
            )
            .with_order(32),
        [
            Setting::boolean(LIST_SETTING.parse()?, "List the other ACP agents", true)
                .with_description(
                    "Shows OpenCode, Gemini CLI and the other agents Coqo knows in the agent \
                     menu, installed or not. Off: only Claude, Codex and the custom agent.",
                )
                .user_only(),
            Setting::string(CUSTOM_NAME_SETTING.parse()?, "Custom agent: name", "")
                .with_description("The name the agent menu shows. Empty: Custom ACP agent.")
                .user_only(),
            Setting::string(CUSTOM_COMMAND_SETTING.parse()?, "Custom agent: command", "")
                .with_description(
                    "The agent's executable: a full path, or a name on PATH. Empty: no \
                     custom agent.",
                )
                .user_only(),
            Setting::string(CUSTOM_ARGS_SETTING.parse()?, "Custom agent: arguments", "")
                .with_description(
                    "The arguments that start it in ACP mode, such as --acp. Split on \
                     spaces, without quoting.",
                )
                .user_only(),
        ],
    )
}

/// Registers the `acp` settings, a provider per catalogue harness if
/// `list` ([`LIST_SETTING`]) and, if `custom` is set, the user-defined
/// agent. Called once, at daemon startup. A failed harness is logged and
/// skipped; the others still register.
pub fn register(
    registries: &Registries,
    options: HarnessOptions,
    list: bool,
    custom: Option<Harness>,
) -> Result<(), KernelError> {
    let cx = registries.registrar(PROVIDER.parse()?);
    register_settings(&cx)?;
    let listed = if list { catalogue() } else { Vec::new() };
    for harness in listed.into_iter().chain(custom) {
        let provider = HarnessProvider::new(harness.clone(), options.clone());
        let installed = provider.detect().is_some();
        let info = provider_info(&harness);
        if let Err(error) = register_provider_with(&cx, info, Arc::new(provider), installed) {
            tracing::error!(agent = %harness.id, %error, "an ACP agent did not register");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use coqo_agents::ProviderRegistry as _;

    use super::*;

    #[test]
    fn registers_every_harness_and_settings_only_for_installed_ones() {
        let dir = tempfile::tempdir().unwrap();
        let registries = Registries::new();
        let options = HarnessOptions {
            path: Some(std::env::join_paths([dir.path()]).unwrap()),
            ..HarnessOptions::default()
        };
        register(&registries, options, true, None).unwrap();
        let listed = registries.contributions.providers();
        for h in catalogue() {
            let p = listed.iter().find(|p| p.id == h.id).expect("{listed:?}");
            assert!(!p.available, "{}", h.id);
            assert_eq!(p.name, h.name);
            assert!(p.status.as_ref().is_some_and(|s| !s.ready));
        }
        assert!(!listed.iter().any(|p| p.id == CUSTOM_ID));
        let settings = registries
            .contributions
            .contributions_of::<coqo_kernel::points::Settings>()
            .unwrap();
        let keys: Vec<_> = settings.iter().map(|c| c.value.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                LIST_SETTING,
                CUSTOM_NAME_SETTING,
                CUSTOM_COMMAND_SETTING,
                CUSTOM_ARGS_SETTING
            ]
        );
    }

    #[test]
    fn a_custom_agent_is_listed_when_its_command_is_set() {
        let registries = Registries::new();
        let custom = Harness::custom("Mine", "/bin/sh", "-c true");
        // With the catalogue turned off, only the custom agent.
        register(&registries, HarnessOptions::default(), false, Some(custom)).unwrap();
        let listed = registries.contributions.providers();
        assert_eq!(listed.len(), 1, "{listed:?}");
        let mine = listed.iter().find(|p| p.id == CUSTOM_ID).unwrap();
        assert_eq!(mine.name, "Mine");
        assert!(mine.available);
        // Installed, so its per-agent settings are there.
        let settings = registries
            .contributions
            .contributions_of::<coqo_kernel::points::Settings>()
            .unwrap();
        assert!(
            settings
                .iter()
                .any(|c| c.value.key.as_str() == coqo_agents::effort_setting(CUSTOM_ID))
        );
    }
}
