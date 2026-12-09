// SPDX-License-Identifier: Apache-2.0

//! `coqo.claude`: Claude Code as an agent provider, through the Claude Agent
//! ACP adapter and the user's own login (PLAN §7.3, ADR 0005).
//!
//! - **The user's own Claude Code.** Coqo finds `claude` on `PATH` and runs
//!   the adapter with `CLAUDE_CODE_EXECUTABLE` set to it (symlinks
//!   resolved). It never modifies or wraps `claude`, never reads its
//!   credentials, never runs a login and never proxies its traffic. When
//!   Claude Code is signed out the session fails with `AUTH_REQUIRED`, and
//!   the provider's `sign_in` action opens a terminal running `claude` for
//!   the user to `/login` there.
//! - **The adapter** ([`ADAPTER_PACKAGE`] at the pinned [`ADAPTER_VERSION`])
//!   is installed only when the user asks (the provider's install action,
//!   `agents/runAction`), with `npm install --omit=optional` into
//!   `<data dir>/claude-acp`. Coqo bundles neither the adapter, the Agent
//!   SDK nor a `claude` binary, and `--omit=optional` skips the SDK's own
//!   `claude` binaries. It needs Node.js [`MIN_NODE_MAJOR`] or newer.
//! - **One adapter process per workspace**, run by the ACP host
//!   (`coqo-acp-host`) under the kernel supervisor, with the daemon's
//!   environment minus Claude Code session markers
//!   ([`launch::is_session_marker`]): coqod may itself run inside a Claude
//!   Code session, and its markers would break transcript saving and
//!   resume.
//! - **Plan logins:** the setting `claude.acp.plan-logins` ("Use Claude plan
//!   logins through ACP", default on). When off, the adapter runs with
//!   `--hide-claude-auth`.
//! - **Coqo operating guide:** [`guide`] (`guide.md`, versioned) is
//!   appended to Claude Code's own system prompt (ACP `systemPrompt`, mode
//!   `append`, never `override`) on every new and resumed session, if the
//!   adapter advertises `sessionCapabilities.systemPrompt`. It says when to
//!   use each `coqo-editor` tool. Claude Code keeps its preset, the user's
//!   CLAUDE.md and settings. The setting `claude.guide` (default on) turns
//!   it off.
//! - **Coqo's Claude Code plugin:** [`plugin`] (the `coqo-walkthrough`
//!   skill and `/coqo:walkthrough`) is written to
//!   `<data dir>/claude-plugins/coqo` and loaded into every session as a
//!   local plugin through the adapter's Agent SDK options
//!   (`_meta.claudeCode.options.plugins`). Nothing goes into the user's
//!   Claude Code configuration. The setting `claude.plugin` (default on)
//!   turns it off.
//! - **Mode and model roles** ([`roles`]): Claude Code's plan mode, its
//!   mode that asks before every change and its cheap model, by their ids,
//!   for shared code that must not know them (#640).
//! - **Billing badge, modes and commands** come from the adapter through the
//!   ACP host: auth status reduced to kind, label and plan (no email or
//!   organization), session modes, and the available slash commands and
//!   skills.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

pub mod detect;
mod extensions;
pub mod launch;
pub mod plugin;
mod provider;

use std::sync::Arc;

use coqo_agents::register_provider;
use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind, Setting, SettingsSection};
use coqo_kernel::{KernelError, Registries};

pub use extensions::ClaudeExtensions;
pub use provider::{ClaudeOptions, ClaudeProvider, status};

/// Who registers the provider and the `claude` settings.
pub const PROVIDER: &str = "coqo.claude";

/// The provider id.
pub const PROVIDER_ID: &str = coqo_agents::model::CLAUDE_PROVIDER_ID;

/// The npm package of the Claude Agent ACP adapter.
pub const ADAPTER_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";

/// The adapter version Coqo installs and runs (ADR 0005 pins it).
pub const ADAPTER_VERSION: &str = "0.113.0";

/// The adapter's executable in `node_modules/.bin`.
pub const ADAPTER_BIN: &str = "claude-agent-acp";

/// The oldest Node.js major the adapter runs on.
pub const MIN_NODE_MAJOR: u32 = 22;

/// The daemon action that installs the adapter.
pub const INSTALL_ACTION: &str = "install-adapter";

/// The setting "Use Claude plan logins through ACP".
pub const PLAN_LOGINS_SETTING: &str = "claude.acp.plan-logins";

/// The setting "Append Coqo's operating guide to Claude's system prompt".
pub const GUIDE_SETTING: &str = "claude.guide";

/// The setting "Load Coqo's Claude Code plugin" (the walkthrough skill).
pub const PLUGIN_SETTING: &str = "claude.plugin";

/// The Coqo operating guide as kept in the repo (`guide.md`). Its first
/// line names the version; `<!-- -->` lines are notes for maintainers.
pub const GUIDE_SOURCE: &str = include_str!("../guide.md");

/// The guide's version, from its `(vN)` heading.
pub fn guide_version() -> u32 {
    GUIDE_SOURCE
        .lines()
        .next()
        .and_then(|l| l.rsplit_once("(v"))
        .and_then(|(_, v)| v.strip_suffix(')'))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// The guide as sent to Claude: [`GUIDE_SOURCE`] without maintainer notes.
pub fn guide() -> String {
    GUIDE_SOURCE
        .lines()
        .filter(|l| !l.trim_start().starts_with("<!--"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// Which of Claude Code's modes and models play a part Coqo needs (#640):
/// `plan`, its read-only plan mode, for skeleton mode `always`; `default`
/// ("Manual"), which asks before every change, for commit drafts (not
/// `plan`: Claude Code runs plan mode on a model of its own, whatever the
/// session's model says); and a Haiku model as the cheap one.
pub fn roles() -> coqo_agents::model::ProviderRoles {
    coqo_agents::model::ProviderRoles {
        plan_mode: Some("plan".into()),
        asking_mode: Some("default".into()),
        cheap_model: Some("haiku".into()),
    }
}

/// The provider's metadata in `agent_providers`.
pub fn provider_info() -> AgentProviderInfo {
    AgentProviderInfo {
        id: PROVIDER_ID.parse().expect("a valid id"),
        name: "Claude Code".into(),
        kind: AgentProviderKind::Acp,
        description: Some("Your own Claude Code and login, through the ACP adapter".into()),
    }
}

/// The `claude` settings section and its fields. The daemon reads them at
/// startup to build [`ClaudeOptions`].
fn register_settings(cx: &coqo_kernel::Registrar) -> Result<(), KernelError> {
    cx.register_settings(
        SettingsSection::new("claude".parse()?, "Claude Code")
            .with_description(
                "Coqo starts your own, unmodified Claude Code and you sign in there \
                 (claude /login).",
            )
            .with_notice(
                "These are read when Coqo's daemon starts, so a change applies once it \
                 restarts.",
            )
            .with_order(30),
        [
            Setting::boolean(
                PLAN_LOGINS_SETTING.parse()?,
                "Use Claude plan logins through ACP",
                true,
            )
            .with_description(
                "Let the Claude ACP adapter use the Claude.ai subscription login of your own \
                 `claude`. Turn it off to use only API keys and cloud providers (the adapter \
                 then runs with --hide-claude-auth).",
            ),
            Setting::boolean(
                GUIDE_SETTING.parse()?,
                "Append Coqo's operating guide to Claude's system prompt",
                true,
            )
            .with_description(
                "Add a short guide on when to use Coqo's editor tools (editor_context, \
                 ask_question, set_status, ...) to Claude Code's own system prompt. Claude \
                 Code keeps its own prompt, your CLAUDE.md and settings. COQO_CLAUDE_GUIDE=0 \
                 in the daemon's environment also turns it off.",
            ),
            Setting::boolean(
                PLUGIN_SETTING.parse()?,
                "Load Coqo's Claude Code plugin",
                true,
            )
            .with_description(
                "Load Coqo's own Claude Code plugin (the coqo-walkthrough skill and \
                 /coqo:walkthrough) into Coqo's Claude sessions. Coqo keeps it in its data \
                 directory and passes it per session; nothing is installed into your Claude \
                 Code configuration. COQO_CLAUDE_PLUGIN=0 in the daemon's environment also \
                 turns it off.",
            ),
        ],
    )
}

/// Registers the `claude` settings and [`ClaudeProvider`] as `claude-acp`,
/// with the provider's `options`. Called once, at daemon startup.
pub fn register(registries: &Registries, options: ClaudeOptions) -> Result<(), KernelError> {
    let cx = registries.registrar(PROVIDER.parse()?);
    register_settings(&cx)?;
    register_provider(&cx, provider_info(), Arc::new(ClaudeProvider::new(options)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_adds_the_claude_settings() {
        let registries = Registries::new();
        let cx = registries.registrar(PROVIDER.parse().unwrap());
        register_settings(&cx).unwrap();
        let settings = registries
            .contributions
            .contributions_of::<coqo_kernel::points::Settings>()
            .unwrap();
        let keys: Vec<_> = settings.iter().map(|c| c.value.key.as_str()).collect();
        assert_eq!(keys, [PLAN_LOGINS_SETTING, GUIDE_SETTING, PLUGIN_SETTING]);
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
        assert!(
            settings
                .iter()
                .all(|c| c.value.default == Some(true.into()) && c.provider.as_str() == PROVIDER)
        );
    }

    #[test]
    fn the_guide_is_versioned_short_and_names_every_core_tool() {
        assert!(guide_version() >= 1, "{GUIDE_SOURCE}");
        let text = guide();
        assert!(!text.contains("<!--"), "{text}");
        // It costs context on every turn. v6 (#281) grew it by the
        // skeleton rule; anything new must earn its words.
        let words = text.split_whitespace().count();
        assert!(words <= 400, "{words} words");
        for tool in coqo_protocol::methods::mcp::CORE_TOOLS {
            assert!(text.contains(tool), "the guide does not mention {tool}");
        }
    }

    #[test]
    fn the_guide_puts_the_two_trigger_rules_before_the_tool_list() {
        // The #216 evals: set_status and ask_question were skipped while
        // their schemas were deferred, so the guide leads with when to call
        // them (#238).
        assert!(guide_version() >= 3, "{GUIDE_SOURCE}");
        let text = guide();
        let list = text.find("\n- **").expect("a tool list");
        let (rules, _) = text.split_at(list);
        for tool in ["set_acceptance_criteria", "set_status", "ask_question"] {
            assert!(rules.contains(tool), "{tool} is not in the rules: {rules}");
        }
        assert!(rules.contains("several steps"), "{rules}");
        // v5 (#346): a skill's or the user's own way of asking wins.
        assert!(guide_version() >= 5, "{GUIDE_SOURCE}");
        assert!(rules.contains("do not decide it"), "{rules}");
        assert!(rules.contains("AskUserQuestion"), "{rules}");
        assert!(!rules.contains("do not ask in chat"), "{rules}");
        assert!(rules.contains("mcp__coqo-editor__"), "{rules}");
    }

    #[test]
    fn the_guide_points_at_the_orchestrate_skill_without_its_tools() {
        // v11 (#994, ADR 0057): a pointer to the skill; the skill names the
        // orchestrator's tools, the guide doesn't.
        assert!(guide_version() >= 11, "{GUIDE_SOURCE}");
        let text = guide();
        assert!(text.contains(crate::plugin::ORCHESTRATE_SKILL), "{text}");
        for tool in [
            "list_projects",
            "create_worktree",
            "start_agent",
            "send_to_agent",
            "await_agent",
        ] {
            assert!(!text.contains(tool), "the guide names {tool}");
        }
    }

    #[test]
    fn the_guide_has_the_skeleton_rule_of_plan_7_11() {
        // v6 (#281, ADR 0035): the `auto` threshold, its two S8 sentences
        // and the plan-mode sentence, in the rules before the tool list.
        assert!(guide_version() >= 6, "{GUIDE_SOURCE}");
        let text = guide();
        let list = text.find("\n- **").expect("a tool list");
        let (rules, tools) = text.split_at(list);
        assert!(rules.contains("Three rules:"), "{rules}");
        for words in [
            "propose_skeleton",
            "coqo-skeleton",
            "more than one file",
            "adds files or public symbols",
            "changes a signature",
            "more than one decision point",
            // v10: the call returns at once, so the chat is free while
            // the user reviews.
            "end your turn, and write nothing until the user approves it",
            // Plan mode: the tool is the plan approval (S8 P1 against P2).
            "In plan mode it is the plan approval",
            "ExitPlanMode",
            "plan file",
            // The skip list, and what S8 saw the threshold do to fixes.
            "bug fix inside one function",
            "a rename or formatting",
            "its tests (a regression test for a fix) are not a second file",
            "never leave work out to stay under this rule",
            "Speed is never a reason to skip it",
            "A skeleton of one step is an ask_question",
        ] {
            assert!(rules.contains(words), "{words}: {rules}");
        }
        assert!(tools.contains("- **propose_skeleton**"), "{tools}");
    }
}
