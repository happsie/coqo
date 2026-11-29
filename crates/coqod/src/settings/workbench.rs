// SPDX-License-Identifier: Apache-2.0

//! `coqo.workbench`: the settings of the UI's own features (PLAN §6
//! `workbench`), registered through the mod API like any mod's.
//!
//! The UI runs these features, but the daemon owns the settings files and
//! checks them against the schema, so their sections are contributed here.
//!
//! **Adding a core feature's settings** is one
//! [`register_settings`](coqo_mod_api::ModContext::register_settings) call in
//! [`WorkbenchSettings::activate`]: a section (id = the TOML table, title,
//! description, order) and its typed fields. A feature that is a mod of its
//! own makes the same call in its own `activate`, or declares
//! `[[contributes.settings_sections]]` and `[[contributes.settings]]` in its
//! `coqo.mod.toml`. The UI reads the values with
//! `coqo::settings::get(cx).bool(KEY)` and friends.

use coqo_mod_api::contrib::{Setting, SettingsSection};
use coqo_mod_api::{BoxFuture, Mod, ModContext, ModError};

/// The mod's manifest.
pub const MANIFEST: &str = r#"
id = "coqo.workbench"
name = "Workbench"
version = "0.1.0"
description = "Settings of the workbench's own features: the theme, the file tree, questions and notes, updates."
engine = "^0.0"
tier = "core"
activation = ["startup"]
"#;

/// `appearance.theme`: `system`, `dark` or `light`.
pub const THEME: &str = "appearance.theme";
/// `files.auto_reveal`: switching to a file tab reveals it in the tree.
pub const AUTO_REVEAL: &str = "files.auto_reveal";
/// `questions.findings_in_gutter`: an agent's `file:line` findings become
/// gutter notes (ADR 0030).
pub const FINDINGS_IN_GUTTER: &str = "questions.findings_in_gutter";
/// `skeleton.mode`: `always`, `auto` or `never` (PLAN §7.11).
pub const SKELETON_MODE: &str = "skeleton.mode";
/// `inbox.poll_interval_s`: seconds between the PR Inbox's polls of each
/// code-host account (#104).
pub const INBOX_POLL_INTERVAL: &str = crate::inbox::POLL_INTERVAL;
/// `inbox.worktree_grace_h`: hours a merged or closed pull request's local
/// worktree is kept before cleanup (#108).
pub const INBOX_WORKTREE_GRACE: &str = crate::pr_worktree::GRACE_SETTING;
/// `review.skill`: the review skill the PR view's AI review runs (#110): a
/// Claude Code skill's name, or the path of a `SKILL.md`; empty offers
/// Coqo's default review.
pub const REVIEW_SKILL: &str = "review.skill";
/// `editor.format_on_save`: saving a file formats it first with its
/// language server (#50).
pub const FORMAT_ON_SAVE: &str = "editor.format_on_save";
/// `updates.check`: the daemon checks GitHub Releases (ADR 0031).
pub const UPDATES_CHECK: &str = "updates.check";
/// `updates.channel`: `stable`, or `pre` for pre-releases too.
pub const UPDATES_CHANNEL: &str = "updates.channel";

/// A server definition's option as a setting.
fn server_option(
    server: &str,
    option: &coqo_lsp_client::registry::ServerOption,
) -> Result<Setting, ModError> {
    use coqo_lsp_client::registry::{OptionKind, option_key};
    let key = option_key(server, &option.key).parse()?;
    let title = option.title.clone();
    let setting = match &option.kind {
        OptionKind::Boolean(default) => Setting::boolean(key, title, *default),
        OptionKind::String(default) => Setting::string(key, title, default.clone()),
        OptionKind::Enum { values, default } => {
            Setting::enumeration(key, title, values.iter().cloned(), default.clone())
        }
        OptionKind::StringList => Setting {
            key,
            title: Some(title),
            description: String::new(),
            ty: coqo_mod_api::contrib::SettingType::StringList,
            default: Some(serde_json::json!([])),
            values: Vec::new(),
            minimum: None,
            maximum: None,
            scope: coqo_mod_api::contrib::SettingScope::default(),
        },
    }
    .with_description(option.description.clone());
    Ok(if option.user_only {
        setting.user_only()
    } else {
        setting
    })
}

/// The workbench's settings sections.
#[derive(Debug, Default)]
pub struct WorkbenchSettings;

impl Mod for WorkbenchSettings {
    fn activate(&self, cx: ModContext) -> BoxFuture<'_, Result<(), ModError>> {
        Box::pin(async move {
            cx.register_settings(
                SettingsSection::new("appearance".parse()?, "Appearance")
                    .with_description("How Coqo looks.")
                    .with_order(10),
                [Setting::enumeration(
                    THEME.parse()?,
                    "Theme",
                    ["system", "dark", "light"],
                    "system",
                )
                .with_description("System follows your operating system's light or dark mode.")
                .user_only()],
            )?;
            cx.register_settings(
                SettingsSection::new("files".parse()?, "Files")
                    .with_description("The file tree.")
                    .with_order(20),
                [Setting::boolean(
                    AUTO_REVEAL.parse()?,
                    "Reveal the active file in the tree",
                    false,
                )
                .with_description(
                    "Switching to a file tab expands its folders in the tree and selects it, \
                     without moving the focus.",
                )],
            )?;
            cx.register_settings(
                SettingsSection::new("questions".parse()?, "Questions and notes")
                    .with_description("What agents pin to your code.")
                    .with_order(25),
                [Setting::boolean(
                    FINDINGS_IN_GUTTER.parse()?,
                    "Show findings in the gutter",
                    true,
                )
                .with_description(
                    "Findings an agent writes in a message (file:line, then the issue) become \
                     notes in the gutter of that line, linked to the message.",
                )],
            )?;
            cx.register_settings(
                SettingsSection::new("skeleton".parse()?, "Skeleton")
                    .with_description("The structure an agent proposes before it writes a change.")
                    .with_order(30),
                [Setting::enumeration(
                    SKELETON_MODE.parse()?,
                    "When agents propose a skeleton",
                    ["always", "auto", "never"],
                    "auto",
                )
                .with_description(
                    "Always: every change starts with a skeleton, and edits wait for its \
                     approval. Auto: the agent decides by the size of the change. Never: \
                     agents are not offered skeletons. Each chat can choose its own.",
                )],
            )?;
            // Read by the inbox's poller before every poll (#104).
            cx.register_settings(
                SettingsSection::new("inbox".parse()?, "PR Inbox")
                    .with_description("Pull requests you are involved in, on your code hosts.")
                    .with_order(35),
                [
                    Setting::integer(INBOX_POLL_INTERVAL.parse()?, "Check every (seconds)", 60)
                        .with_bounds(Some(15.0), Some(3600.0))
                        .with_description(
                            "How often Coqo asks each signed-in code host for your pull requests. \
                     Faster while the inbox is on screen; slower when Coqo is idle.",
                        )
                        .user_only(),
                    Setting::integer(
                        INBOX_WORKTREE_GRACE.parse()?,
                        "Keep merged pull requests' worktrees (hours)",
                        24,
                    )
                    .with_bounds(Some(0.0), Some(8760.0))
                    .with_description(
                        "A pull request you checked out locally keeps its worktree this long \
                             after it is merged or closed. Then it is removed, unless it has \
                             changes of your own.",
                    )
                    .user_only(),
                ],
            )?;
            // Read by the PR view's AI review tab before a run (#110). Per
            // workspace too: a repository's `.coqo/settings.toml` names its
            // team's skill.
            cx.register_settings(
                SettingsSection::new("review".parse()?, "AI review")
                    .with_description(
                        "The review skill an agent runs on a pull request. It only drafts \
                         comments; you accept, edit or discard each one.",
                    )
                    .with_order(36),
                [
                    Setting::string(REVIEW_SKILL.parse()?, "Review skill", "").with_description(
                        "The name of a Claude Code skill you have (from a plugin, or in your \
                         skills folder), or the path of a SKILL.md. Empty: the AI review tab \
                         offers Coqo's default review.",
                    ),
                ],
            )?;
            // Read by the file tab before it saves (#50). Per workspace too: a
            // repository can turn it on for its own formatter.
            cx.register_settings(
                SettingsSection::new("editor".parse()?, "Editor").with_order(34),
                [
                    Setting::boolean(FORMAT_ON_SAVE.parse()?, "Format on save", false)
                        .with_description(
                            "Saving a file formats it first with its language server, when the \
                     language's intellisense is on. A repository's .coqo/settings.toml can \
                     set it too.",
                        ),
                ],
            )?;
            // Read by the ⚡ bolt (#48): which languages' servers run, and
            // whether agents may wake them. The per-language switches may be
            // set per repository; the agent policy is the user's.
            let mut bolt = vec![
                Setting::boolean(
                    crate::intellisense::AGENTS_WAKE.parse()?,
                    "Let agents wake a sleeping server",
                    true,
                )
                .with_description(
                    "An agent's language tool may start a language that is off, for its call. \
                     It sleeps again after the idle time below.",
                )
                .user_only(),
                Setting::integer(
                    crate::intellisense::AGENT_IDLE_MINUTES.parse()?,
                    "Agent-woken servers sleep after (minutes)",
                    i64::from(crate::intellisense::DEFAULT_AGENT_IDLE_MINUTES),
                )
                .with_bounds(Some(1.0), Some(240.0))
                .with_description("Minutes without an agent's language tool call.")
                .user_only(),
            ];
            for lang in crate::intellisense::languages(&coqo_lsp_client::Registry::builtin()) {
                let servers: Vec<&str> = lang.servers.iter().map(|s| s.id.as_str()).collect();
                bolt.push(
                    Setting::boolean(
                        crate::intellisense::language_setting(&lang.id).parse()?,
                        lang.name.clone(),
                        false,
                    )
                    .with_description(format!(
                        "Run {}'s language server ({}) in workspaces. A workspace's ⚡ bolt \
                         switch overrides this; a repository's .coqo/settings.toml can too.",
                        lang.name,
                        servers.join(" or ")
                    )),
                );
                // A language with several servers lets the user pick one.
                if lang.servers.len() > 1 {
                    bolt.push(
                        Setting::enumeration(
                            crate::intellisense::server_setting(&lang.id).parse()?,
                            format!("{} server", lang.name),
                            lang.servers.iter().map(|s| s.id.clone()),
                            lang.servers[0].id.clone(),
                        )
                        .with_description(format!(
                            "Which of {}'s servers runs when both are installed: {}. If the \
                             one picked is not installed, the other runs.",
                            lang.name,
                            servers.join(" or ")
                        ))
                        .user_only(),
                    );
                }
            }
            cx.register_settings(
                SettingsSection::new("intellisense".parse()?, "Intellisense")
                    .with_description(
                        "Full language servers, per language: completion, navigation and \
                         diagnostics. Syntax highlighting is always on.",
                    )
                    .with_order(37),
                bolt,
            )?;
            // Read by the language servers before each start (#47, ADR 0042).
            // User-only: a repository's settings must not choose a program
            // to run.
            let mut servers = Vec::new();
            for def in coqo_lsp_client::Registry::builtin().all() {
                servers.push(
                    Setting::string(
                        coqo_lsp_client::registry::setting_key(&def.id).parse()?,
                        format!("{} command", def.name),
                        "",
                    )
                    .with_description(format!(
                        "The program, and its arguments, that runs {}. Empty: found on your \
                         PATH, or installed by Coqo.",
                        def.name
                    ))
                    .user_only(),
                );
                // The server's own options (`lsp.<id>.<key>`), read by its
                // language integration before each start (#453).
                for option in &def.options {
                    servers.push(server_option(&def.id, option)?);
                }
            }
            cx.register_settings(
                SettingsSection::new("lsp".parse()?, "Language server commands")
                    .with_description(
                        "Your own programs for the servers behind navigation, completion and \
                         diagnostics. Yours win over the ones Coqo installs (Language servers).",
                    )
                    .with_order(39),
                servers,
            )?;
            // Read by the updater itself before every check (ADR 0031);
            // registered here so the page shows and checks them.
            cx.register_settings(
                SettingsSection::new("updates".parse()?, "Updates")
                    .with_description("Coqo checks GitHub Releases for new versions.")
                    .with_order(40),
                [
                    Setting::boolean(UPDATES_CHECK.parse()?, "Check for updates", true)
                        .with_description("Off: Coqo never contacts GitHub for updates.")
                        .user_only(),
                    Setting::enumeration(
                        UPDATES_CHANNEL.parse()?,
                        "Channel",
                        ["stable", "pre"],
                        "stable",
                    )
                    .with_description("Pre also offers pre-releases.")
                    .user_only(),
                ],
            )?;
            Ok(())
        })
    }
}
