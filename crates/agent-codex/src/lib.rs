// SPDX-License-Identifier: Apache-2.0

//! `coqo.codex`: OpenAI's Codex CLI as an agent provider, through the Codex
//! ACP adapter and the user's own login (PLAN §7.3, ADR 0060).
//!
//! - **The user's own Codex.** Coqo finds `codex` on `PATH` (or takes the
//!   setting `codex.command`) and runs the adapter with `CODEX_PATH` set to
//!   it (symlinks resolved). The adapter starts it as `codex app-server`.
//!   Coqo never modifies or wraps `codex`, never reads `~/.codex` (its
//!   `auth.json`, config or sessions), never runs a login, never calls ACP
//!   `authenticate` and never proxies its traffic. When Codex is signed out
//!   the session fails with `AUTH_REQUIRED`, and the provider's `sign_in`
//!   action opens a terminal running `codex login` for the user to sign in
//!   there.
//! - **The adapter** ([`ADAPTER_PACKAGE`] at the pinned [`ADAPTER_VERSION`])
//!   is installed only when the user asks (the provider's install action,
//!   `agents/runAction`), with `npm install --omit=optional` into
//!   `<data dir>/codex-acp`. Coqo bundles neither the adapter nor a `codex`
//!   binary, and `--omit=optional` skips the Codex binaries the adapter's
//!   own `@openai/codex` dependency would download. It needs Node.js
//!   [`MIN_NODE_MAJOR`] or newer.
//! - **One adapter process per workspace**, run by the ACP host
//!   (`coqo-acp-host`) under the kernel supervisor, with the daemon's
//!   environment minus the adapter's own switches
//!   ([`launch::ADAPTER_SWITCHES`]): a `DEFAULT_AUTH_REQUEST` inherited
//!   from a shell would make the adapter sign in by itself, and the others
//!   would change which Codex runs and how. The user's own `CODEX_HOME`,
//!   `OPENAI_API_KEY` and `CODEX_API_KEY` pass through untouched: they
//!   configure the user's Codex, and Coqo neither reads nor sets them.
//! - **Mode roles** ([`roles`]): Codex's `read-only` mode, by its id, for
//!   shared code that must not know it (#640).
//! - **The adapter's own shapes** ([`CodexExtensions`]): which MCP tool a
//!   call is to, and a command's output as it runs, for the ACP host.
//! - **Billing badge, modes, config options and commands** come from the
//!   adapter through the ACP host: auth status reduced to kind, label and
//!   plan (no email or workspace name), session modes, and the available
//!   slash commands and skills.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

pub mod detect;
mod extensions;
pub mod launch;
mod provider;

use std::sync::Arc;

use coqo_agents::register_provider;
use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind, Setting, SettingsSection};
use coqo_kernel::{KernelError, Registries};

pub use extensions::CodexExtensions;
pub use provider::{CodexOptions, CodexProvider, SIGN_IN_HOW, status};

/// Who registers the provider and the `codex` settings.
pub const PROVIDER: &str = "coqo.codex";

/// The provider id.
pub const PROVIDER_ID: &str = "codex-acp";

/// The npm package of the Codex ACP adapter (Apache-2.0; the successor of
/// the deprecated `@zed-industries/codex-acp`).
pub const ADAPTER_PACKAGE: &str = "@agentclientprotocol/codex-acp";

/// The adapter version Coqo installs and runs (ADR 0060 pins it).
pub const ADAPTER_VERSION: &str = "2.13.0";

/// The adapter's executable in `node_modules/.bin`.
pub const ADAPTER_BIN: &str = "codex-acp";

/// The oldest Node.js major the adapter runs on (its `open` dependency
/// needs 20).
pub const MIN_NODE_MAJOR: u32 = 20;

/// The daemon action that installs the adapter.
pub const INSTALL_ACTION: &str = "install-adapter";

/// The setting "Codex command": the user's `codex`, when it is not on the
/// daemon's `PATH`.
pub const COMMAND_SETTING: &str = "codex.command";

/// Which of Codex's modes play a part Coqo needs (#640): `read-only`
/// ("Requires approval to edit files and access the internet") is both the
/// planning mode, for skeleton mode `always`, and the mode that asks before
/// every change, for commit drafts. No cheap model is named: Codex's model
/// ids change with the user's plan, so a draft runs at the lowest effort.
pub fn roles() -> coqo_agents::model::ProviderRoles {
    coqo_agents::model::ProviderRoles {
        plan_mode: Some("read-only".into()),
        asking_mode: Some("read-only".into()),
        cheap_model: None,
    }
}

/// The provider's metadata in `agent_providers`.
pub fn provider_info() -> AgentProviderInfo {
    AgentProviderInfo {
        id: PROVIDER_ID.parse().expect("a valid id"),
        name: "Codex".into(),
        kind: AgentProviderKind::Acp,
        description: Some("Your own Codex CLI and login, through the ACP adapter".into()),
    }
}

/// The `codex` settings section and its fields. The daemon reads them at
/// startup to build [`CodexOptions`].
fn register_settings(cx: &coqo_kernel::Registrar) -> Result<(), KernelError> {
    cx.register_settings(
        SettingsSection::new("codex".parse()?, "Codex")
            .with_description(
                "Coqo starts your own, unmodified Codex CLI and you sign in there \
                 (codex login). Coqo never sees or stores your OpenAI or ChatGPT login.",
            )
            .with_notice(
                "These are read when Coqo's daemon starts, so a change applies once it \
                 restarts.",
            )
            .with_order(31),
        [
            Setting::string(COMMAND_SETTING.parse()?, "Codex command", "")
                .with_description(
                    "The full path of your `codex`, when it isn't on the PATH Coqo's daemon \
                     runs with. Empty: the first `codex` on PATH.",
                )
                .user_only(),
        ],
    )
}

/// Registers the `codex` settings and [`CodexProvider`] as `codex-acp`,
/// with the provider's `options`. Called once, at daemon startup.
pub fn register(registries: &Registries, options: CodexOptions) -> Result<(), KernelError> {
    let cx = registries.registrar(PROVIDER.parse()?);
    register_settings(&cx)?;
    register_provider(&cx, provider_info(), Arc::new(CodexProvider::new(options)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_adds_the_codex_settings() {
        let registries = Registries::new();
        let cx = registries.registrar(PROVIDER.parse().unwrap());
        register_settings(&cx).unwrap();
        let settings = registries
            .contributions
            .contributions_of::<coqo_kernel::points::Settings>()
            .unwrap();
        let keys: Vec<_> = settings.iter().map(|c| c.value.key.as_str()).collect();
        assert_eq!(keys, [COMMAND_SETTING]);
        // The restart sentence is the section's notice, on screen; the
        // sign-in text is its description (#1166).
        let sections = registries
            .contributions
            .contributions_of::<coqo_kernel::points::SettingsSections>()
            .unwrap();
        let section = &sections[0].value;
        assert!(section.notice.as_deref().unwrap().contains("restarts"));
        let description = section.description.as_deref().unwrap();
        assert!(description.contains("sign in there"), "{description}");
        assert!(!description.contains("restart"), "{description}");
        assert!(settings.iter().all(|c| c.provider.as_str() == PROVIDER));
    }

    #[test]
    fn the_roles_name_codexs_read_only_mode_and_no_model() {
        let roles = roles();
        assert_eq!(roles.plan_mode.as_deref(), Some("read-only"));
        assert_eq!(roles.asking_mode.as_deref(), Some("read-only"));
        assert_eq!(roles.cheap_model, None);
    }
}
