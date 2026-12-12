// SPDX-License-Identifier: Apache-2.0

//! `coqo.workbench`: the settings of the UI's own features (PLAN §6
//! `workbench`), registered at startup like any built-in feature's.
//!
//! The UI runs these features, but the daemon owns the settings files and
//! checks them against the schema, so their sections are contributed here.
//!
//! **Adding a core feature's settings** is one
//! [`register_settings`](coqo_kernel::Registrar::register_settings) call in
//! [`register`]: a section (id = the TOML table, title, description, order)
//! and its typed fields. A feature in a crate of its own makes the same call
//! in its own `register` function (`coqo_git::register`, say). The UI reads
//! the values with
//! `coqo::settings::get(cx).bool(KEY)` and friends.

use coqo_kernel::contrib::{Setting, SettingsSection};
use coqo_kernel::{KernelError, Registries};

/// Who registers the workbench's settings.
pub const PROVIDER: &str = "coqo.workbench";

/// `appearance.theme`: `system`, `dark`, `light`, or a theme file's id
/// (the UI owns the `themes/` folder, so any string is accepted here).
pub const THEME: &str = "appearance.theme";
/// `appearance.suggest_shortcuts`: after a click on something that has a
/// keyboard shortcut, the status bar shows it.
pub const SUGGEST_SHORTCUTS: &str = "appearance.suggest_shortcuts";
/// `files.auto_reveal`: switching to a file tab reveals it in the tree.
pub const AUTO_REVEAL: &str = "files.auto_reveal";
/// `questions.findings_in_gutter`: an agent's `file:line` findings become
/// gutter notes (ADR 0030).
pub const FINDINGS_IN_GUTTER: &str = "questions.findings_in_gutter";
/// `chat.hide_tool_calls`: the chat's transcript leaves out tool calls
/// (#1114).
pub const HIDE_TOOL_CALLS: &str = "chat.hide_tool_calls";
/// `chat.start_in`: `chat` or `terminal`, where a chat the user starts
/// opens (#1233). The UI reads it.
pub const START_IN: &str = "chat.start_in";
/// `alerts.system_notifications`: a new alert raises an OS notification
/// while no Coqo window has the focus (#554).
pub const ALERTS_SYSTEM_NOTIFICATIONS: &str = "alerts.system_notifications";
/// `alerts.notify_*`: which kinds of alert raise an OS notification (#1116):
/// key, title and description. The UI maps an alert's source to one
/// (`coqo::alerts::notify::kind_setting`).
const NOTIFY_KINDS: [(&str, &str, &str); 6] = [
    (
        "alerts.notify_permission",
        "Permission requests",
        "An agent asks before it runs a command or edits a file.",
    ),
    (
        "alerts.notify_question",
        "Questions",
        "An agent asked you a question.",
    ),
    (
        "alerts.notify_skeleton",
        "Skeleton reviews",
        "An agent proposed a skeleton and waits for your review.",
    ),
    (
        "alerts.notify_blocked",
        "Blocked or failed agents",
        "An agent can't go on without you, or a turn failed.",
    ),
    (
        "alerts.notify_done",
        "Finished turns",
        "An agent finished its turn.",
    ),
    (
        "alerts.notify_other",
        "Other alerts",
        "Alerts from mods and other sources, such as CI checks.",
    ),
];
/// `skeleton.mode`: `always`, `auto` or `never` (PLAN §7.11).
pub const SKELETON_MODE: &str = "skeleton.mode";
/// `walkthrough.mode`: `always`, `auto` or `never` (ADR 0062).
pub const WALKTHROUGH_MODE: &str = "walkthrough.mode";
/// `inbox.poll_interval_s`: seconds between the PR Inbox's polls of each
/// code-host account (#104).
pub const INBOX_POLL_INTERVAL: &str = crate::inbox::POLL_INTERVAL;
/// `inbox.worktree_grace_h`: hours a merged or closed pull request's local
/// worktree is kept before cleanup (#108).
pub const INBOX_WORKTREE_GRACE: &str = crate::pr_worktree::GRACE_SETTING;
/// `editor.format_on_save`: saving a file formats it first with its
/// language server (#50).
pub const FORMAT_ON_SAVE: &str = "editor.format_on_save";
/// `editor.copy_on_select`: selecting text anywhere copies it to the
/// clipboard (#1148).
pub const COPY_ON_SELECT: &str = "editor.copy_on_select";
/// `editor.organize_imports_on_save`: saving organizes the file's imports
/// with its language server first (#487).
pub const ORGANIZE_IMPORTS_ON_SAVE: &str = "editor.organize_imports_on_save";
/// `editor.tab_size`: columns per indent level when formatting a file
/// whose `.editorconfig` and text don't say (#498).
pub const TAB_SIZE: &str = "editor.tab_size";
/// `editor.insert_spaces`: indent with spaces when formatting a file whose
/// `.editorconfig` and text don't say (#498).
pub const INSERT_SPACES: &str = "editor.insert_spaces";
/// `terminal.font_size`: the terminal's font size in pixels (#527).
pub const TERMINAL_FONT_SIZE: &str = "terminal.font_size";
/// `terminal.font_family`: the terminal's font; empty is the editor font
/// (#527).
pub const TERMINAL_FONT_FAMILY: &str = "terminal.font_family";
/// `updates.check`: the daemon checks GitHub Releases (ADR 0031).
pub const UPDATES_CHECK: &str = "updates.check";
/// `updates.channel`: `stable`, or `pre` for pre-releases too.
pub const UPDATES_CHANNEL: &str = "updates.channel";
/// `home.folder`: the folder Home chats run in; empty for `<data
/// dir>/home` (ADR 0057).
pub const HOME_FOLDER: &str = crate::home::FOLDER;
/// `agents.max_children`: how many children one chat may have that are
/// not done or ended (ADR 0057).
pub const AGENTS_MAX_CHILDREN: &str = crate::orchestrator::agents::MAX_CHILDREN;
/// `mods.check_for_updates`: the daemon checks installed git mods' upstream
/// for new commits, at start and daily (ADR 0055). It never updates a mod.
pub const MODS_CHECK_FOR_UPDATES: &str = "mods.check_for_updates";

/// A server definition's option as a setting.
fn server_option(
    server: &str,
    option: &coqo_lsp_client::registry::ServerOption,
) -> Result<Setting, KernelError> {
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
            ty: coqo_kernel::contrib::SettingType::StringList,
            default: Some(serde_json::json!([])),
            values: Vec::new(),
            minimum: None,
            maximum: None,
            scope: coqo_kernel::contrib::SettingScope::default(),
            former_keys: Vec::new(),
        },
    }
    .with_description(option.description.clone());
    Ok(if option.user_only {
        setting.user_only()
    } else {
        setting
    })
}

/// Registers the workbench's settings sections. Called once, at daemon
/// startup.
pub fn register(registries: &Registries) -> Result<(), KernelError> {
    let cx = registries.registrar(PROVIDER.parse()?);
    cx.register_settings(
        SettingsSection::new("appearance".parse()?, "Appearance")
            .with_description("How Coqo looks.")
            .with_order(10),
        [
            Setting::string(THEME.parse()?, "Theme", "system")
                .with_description(
                    "System follows your operating system's light or dark mode. More themes, \
                     and your own, are on the Themes page.",
                )
                .user_only(),
            Setting::boolean(SUGGEST_SHORTCUTS.parse()?, "Suggest shortcuts", true)
                .with_description(
                    "After you click something that has a keyboard shortcut, the status \
                     bar shows the shortcut.",
                )
                .user_only(),
        ],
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
        SettingsSection::new("chat".parse()?, "Chat")
            .with_description("Where new chats open, and how the transcript reads.")
            .with_order(26),
        [
            Setting::enumeration(
                START_IN.parse()?,
                "New chats start in",
                ["chat", "terminal"],
                "chat",
            )
            .with_description(
                "Terminal: a chat you start opens in its agent's own CLI, when the agent's CLI \
                 can start a conversation, and comes back to the chat with what was said there. \
                 Agents a chat starts, and the chats Coqo starts itself, stay in the chat.",
            ),
            Setting::boolean(HIDE_TOOL_CALLS.parse()?, "Hide tool calls", false)
                .with_description("Leave tool calls out of the chat's transcript."),
        ],
    )?;
    let mut alerts = vec![
        Setting::boolean(
            ALERTS_SYSTEM_NOTIFICATIONS.parse()?,
            "System notifications",
            true,
        )
        .with_description(
            "Show a system notification for a new alert while Coqo is in the background. \
             It carries only the alert's title and summary. Do not disturb silences it.",
        )
        .user_only(),
    ];
    for (key, title, description) in NOTIFY_KINDS {
        alerts.push(
            Setting::boolean(key.parse()?, title, true)
                .with_description(description)
                .user_only(),
        );
    }
    cx.register_settings(
        SettingsSection::new("alerts".parse()?, "Alerts")
            .with_description(
                "What needs you across workspaces, and which alerts send a system notification.",
            )
            .with_order(28),
        alerts,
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
    cx.register_settings(
        SettingsSection::new("walkthrough".parse()?, "Walkthrough")
            .with_description("The explanation of a change an agent publishes when it is done.")
            .with_order(31),
        [Setting::enumeration(
            WALKTHROUGH_MODE.parse()?,
            "When agents publish a walkthrough",
            ["always", "auto", "never"],
            "auto",
        )
        .with_description(
            "Always: every change gets a walkthrough; an agent that ends a turn without \
             one is asked for it. Auto: the agent decides. Never: agents are not offered \
             walkthroughs. Each chat can choose its own.",
        )],
    )?;
    // Its fields come with the providers: `coqo_agents::register_provider`
    // adds each one's `agents.<id>.auto_compact_at` (#602). Ordered with
    // the agents' own sections ("Claude Code").
    // `agents.max_children` is read by `start_agent` at every start
    // (ADR 0057).
    cx.register_settings(
        SettingsSection::new("agents".parse()?, "Agents")
            .with_description("Settings every agent has, by agent. The chat reads them live.")
            .with_order(30),
        [Setting::integer(
            AGENTS_MAX_CHILDREN.parse()?,
            "Agents one chat may start",
            crate::orchestrator::agents::DEFAULT_MAX_CHILDREN,
        )
        .with_bounds(Some(1.0), Some(20.0))
        .with_description(
            "How many agents one chat may have started that are still working or waiting. \
             Each one runs its own agent process.",
        )
        .user_only()],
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
    // Read by the file tab before it saves (#50). Per workspace too: a
    // repository can turn it on for its own formatter.
    cx.register_settings(
        SettingsSection::new("editor".parse()?, "Editor").with_order(34),
        [
            Setting::boolean(COPY_ON_SELECT.parse()?, "Copy on select", true)
                .with_description(
                    "Selecting text copies it to the clipboard: in the editor, diffs, the \
                     chat and the terminal (on Linux the primary selection too). Text \
                     fields are left out, so selecting there and pasting still pastes the \
                     earlier clipboard text.",
                )
                .user_only(),
            Setting::boolean(FORMAT_ON_SAVE.parse()?, "Format on save", false).with_description(
                "Saving a file formats it first with its language server, when the \
             language's intellisense is on. A repository's .coqo/settings.toml can \
             set it too.",
            ),
            Setting::boolean(
                ORGANIZE_IMPORTS_ON_SAVE.parse()?,
                "Organize imports on save",
                false,
            )
            .with_description(
                "Saving a file sorts its imports and removes unused ones first, with its \
                 language server (goimports through gopls, TypeScript's), when the \
                 language's intellisense is on and its server can. Before format on save. \
                 A repository's .coqo/settings.toml can set it too.",
            ),
            Setting::integer(TAB_SIZE.parse()?, "Tab size", 4)
                .with_bounds(Some(1.0), Some(16.0))
                .with_description(
                    "Columns per indent level when formatting a file. A file's .editorconfig, \
                     or the indentation its text already uses, comes first.",
                ),
            Setting::boolean(INSERT_SPACES.parse()?, "Indent with spaces", true).with_description(
                "Spaces or tabs when formatting a file. A file's .editorconfig, or the \
                 indentation its text already uses, comes first.",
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
    let all_servers = coqo_lsp_client::Registry::builtin();
    for lang in crate::intellisense::languages(&all_servers) {
        let servers: Vec<&str> = lang.servers.iter().map(|s| s.id.as_str()).collect();
        bolt.push(
            Setting::boolean(
                crate::intellisense::language_setting(&lang.id).parse()?,
                lang.name.clone(),
                false,
            )
            .with_former_key(crate::intellisense::former_language_setting(&lang.id))
            .with_description(format!(
                "Run {}'s language server ({}) in workspaces. A workspace's ⚡ bolt \
                 switch overrides this; a repository's .coqo/settings.toml can too.",
                lang.name,
                servers.join(" or ")
            )),
        );
        // A language with several servers lets the user pick one, or leave
        // it to the first one installed (ADR 0049).
        if lang.servers.len() > 1 {
            let automatic: Vec<&str> = lang
                .servers
                .iter()
                .filter(|s| !s.only_when_picked)
                .map(|s| s.id.as_str())
                .collect();
            let picked_only: Vec<&str> = lang
                .servers
                .iter()
                .filter(|s| s.only_when_picked)
                .map(|s| s.id.as_str())
                .collect();
            let mut description = format!(
                "Which of {}'s servers runs. Automatic runs the first one installed of {}.",
                lang.name,
                automatic.join(", then ")
            );
            if !picked_only.is_empty() {
                description.push_str(&format!(
                    " {} runs only when picked here.",
                    picked_only.join(" and ")
                ));
            }
            description.push_str(
                " A server picked here never falls back: if it is not found, the row says \
                 it is missing and nothing else starts.",
            );
            bolt.push(
                Setting::enumeration(
                    crate::intellisense::server_setting(&lang.id).parse()?,
                    format!("{} server", lang.name),
                    std::iter::once(crate::intellisense::AUTOMATIC.to_owned())
                        .chain(lang.servers.iter().map(|s| s.id.clone())),
                    crate::intellisense::AUTOMATIC,
                )
                .with_description(description)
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
    for def in all_servers.all() {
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
        SettingsSection::new("terminal".parse()?, "Terminal")
            .with_description("The built-in terminal.")
            .with_order(38),
        [
            Setting::integer(TERMINAL_FONT_SIZE.parse()?, "Font size", 14)
                .with_bounds(Some(8.0), Some(40.0))
                .with_description("The terminal's font size in pixels.")
                .user_only(),
            Setting::string(TERMINAL_FONT_FAMILY.parse()?, "Font family", "")
                .with_description(
                    "A monospace font installed on this computer. Empty uses the editor font.",
                )
                .user_only(),
        ],
    )?;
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
    cx.register_settings(
        SettingsSection::new("mods".parse()?, "Mods")
            .with_description("Programs that add tabs, panes, commands and tools to Coqo.")
            .with_order(41),
        [Setting::boolean(
            MODS_CHECK_FOR_UPDATES.parse()?,
            "Check for mod updates",
            true,
        )
        .with_description(
            "Look for new commits of installed mods once a day. Coqo never updates a mod by itself.",
        )
        .user_only()],
    )?;
    // Read by the daemon at start-up and whenever settings change, to keep
    // the Home workspace in it (ADR 0057).
    cx.register_settings(
        SettingsSection::new("home".parse()?, "Home")
            .with_description("Chats that start and follow agents across all your projects.")
            .with_order(42),
        [Setting::string(HOME_FOLDER.parse()?, "Home folder", "")
            .with_description(
                "The folder Home chats run in, such as a repository of your own with a \
                 CLAUDE.md and skills for orchestrating. Empty: a home folder in Coqo's \
                 data folder. Chats already running keep their folder.",
            )
            .user_only()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::schema::Schema;

    /// A language's server choice defaults to automatic, and keeps every
    /// server as a valid pick: a user who picked the IntelliJ server keeps
    /// it. The free JVM servers need no setting (ADR 0049).
    #[test]
    fn a_languages_server_choice_is_automatic_by_default() {
        let registries = Registries::new();
        register(&registries).unwrap();
        let schema = Schema::from_registry(&registries.contributions);
        assert!(schema.field("intellisense.jvm_free_servers").is_none());
        for (language, servers) in [
            ("java", ["automatic", "jdtls", "intellij-server"]),
            ("kotlin", ["automatic", "kotlin-lsp", "intellij-server"]),
            ("php", ["automatic", "phpactor", "intelephense"]),
            ("python", ["automatic", "basedpyright", "pyright"]),
        ] {
            let field = schema
                .field(&crate::intellisense::server_setting(language))
                .unwrap();
            assert_eq!(field.values, servers, "{language}");
            assert_eq!(
                field.default,
                Some(serde_json::json!(crate::intellisense::AUTOMATIC))
            );
        }
        let java = schema.field("intellisense.java.server").unwrap();
        assert!(
            java.description
                .contains("intellij-server runs only when picked here"),
            "{}",
            java.description
        );
    }
}
