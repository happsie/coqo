// SPDX-License-Identifier: Apache-2.0

//! The harnesses Coqo knows: agent CLIs that speak ACP themselves, each
//! with the command that starts it in ACP mode. ADR 0067 records the
//! evidence for every entry (the project's own docs or the ACP registry).
//!
//! Nothing here is installed by Coqo, and no entry needs an adapter: Coqo
//! runs the user's own, unmodified CLI with its documented ACP arguments.

/// How to run one harness. Built-in entries come from [`catalogue`]; a
/// user-defined agent ([`Harness::custom`]) is one too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Harness {
    /// The provider id, such as `opencode-acp`.
    pub id: String,
    /// The display name, such as `OpenCode`.
    pub name: String,
    /// The executables to look for on `PATH`, in order; the first found
    /// runs. An absolute path is taken as it is.
    pub programs: Vec<String>,
    /// The arguments that start it as an ACP agent on stdio.
    pub args: Vec<String>,
    /// How to install it, shown when it isn't found. Coqo never runs it.
    pub install: String,
    /// The program (a name looked up beside the found executable, then on
    /// `PATH`) and arguments the user runs to sign in, opened in a terminal
    /// tab when a session needs a login. Empty: the harness itself.
    pub sign_in: Vec<String>,
    /// How to sign in, in a sentence.
    pub sign_in_how: String,
    /// Its read-only planning mode, by ACP id (`ProviderRoles::plan_mode`),
    /// where the harness has one Coqo has checked.
    pub plan_mode: Option<String>,
}

impl Harness {
    #[allow(clippy::too_many_arguments)]
    fn known(
        id: &str,
        name: &str,
        programs: &[&str],
        args: &[&str],
        install: &str,
        sign_in: &[&str],
        sign_in_how: &str,
    ) -> Self {
        let owned = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
        Self {
            id: id.into(),
            name: name.into(),
            programs: owned(programs),
            args: owned(args),
            install: install.into(),
            sign_in: owned(sign_in),
            sign_in_how: sign_in_how.into(),
            plan_mode: None,
        }
    }

    /// A user-defined ACP agent (settings `acp.custom.*`): `name`, run as
    /// `command` with `args` (split on whitespace; no quoting).
    pub fn custom(name: &str, command: &str, args: &str) -> Self {
        let name = match name.trim() {
            "" => "Custom ACP agent",
            name => name,
        };
        Self {
            id: crate::CUSTOM_ID.into(),
            name: name.into(),
            programs: vec![command.trim().to_owned()],
            args: args.split_whitespace().map(str::to_owned).collect(),
            install: format!(
                "Check the \"{}\" setting under Other ACP agents",
                crate::CUSTOM_COMMAND_SETTING
            ),
            sign_in: Vec::new(),
            sign_in_how: format!("Run `{}` in a terminal and sign in there.", command.trim()),
            plan_mode: None,
        }
    }

    /// The program the user signs in with: [`Harness::sign_in`]'s first
    /// word, else the harness's own program.
    pub fn sign_in_program(&self) -> Option<&str> {
        self.sign_in.first().map(String::as_str)
    }

    /// The sign-in arguments after the program.
    pub fn sign_in_args(&self) -> &[String] {
        self.sign_in.get(1..).unwrap_or_default()
    }
}

/// The built-in harnesses, in the order the agent menu lists them.
pub fn catalogue() -> Vec<Harness> {
    let mut opencode = Harness::known(
        "opencode-acp",
        "OpenCode",
        &["opencode"],
        &["acp"],
        "npm i -g opencode-ai, or see opencode.ai",
        &["opencode", "auth", "login"],
        "Run `opencode auth login` in a terminal and sign in there.",
    );
    // Checked against OpenCode 1.18: its `mode` option offers `build` and
    // `plan`, and `plan` doesn't edit.
    opencode.plan_mode = Some("plan".into());
    vec![
        opencode,
        Harness::known(
            "gemini-acp",
            "Gemini CLI",
            &["gemini"],
            &["--acp"],
            "npm i -g @google/gemini-cli",
            &["gemini"],
            "Run `gemini` in a terminal and choose how to sign in.",
        ),
        Harness::known(
            "copilot-acp",
            "GitHub Copilot CLI",
            &["copilot"],
            &["--acp", "--stdio"],
            "npm i -g @github/copilot",
            &["copilot"],
            "Run `copilot` in a terminal and use /login there.",
        ),
        Harness::known(
            "cursor-acp",
            "Cursor CLI",
            &["cursor-agent"],
            &["acp"],
            "curl https://cursor.com/install -fsS | bash",
            &["cursor-agent", "login"],
            "Run `cursor-agent login` in a terminal and sign in there.",
        ),
        Harness::known(
            "qwen-acp",
            "Qwen Code",
            &["qwen"],
            &["--acp"],
            "npm i -g @qwen-code/qwen-code",
            &["qwen"],
            "Run `qwen` in a terminal and choose how to sign in.",
        ),
        Harness::known(
            "goose-acp",
            "Goose",
            &["goose"],
            &["acp"],
            "curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
            &["goose", "configure"],
            "Run `goose configure` in a terminal and set up a provider there.",
        ),
        Harness::known(
            "kiro-acp",
            "Kiro CLI",
            &["kiro-cli"],
            &["acp"],
            "curl -fsSL https://cli.kiro.dev/install | bash",
            &["kiro-cli", "login"],
            "Run `kiro-cli login` in a terminal and sign in there.",
        ),
        Harness::known(
            "auggie-acp",
            "Auggie",
            &["auggie"],
            &["--acp"],
            "npm i -g @augmentcode/auggie",
            &["auggie", "login"],
            "Run `auggie login` in a terminal and sign in there.",
        ),
        Harness::known(
            "vibe-acp",
            "Mistral Vibe",
            &["vibe-acp"],
            &[],
            "uv tool install mistral-vibe",
            &["vibe"],
            "Run `vibe` in a terminal and sign in there.",
        ),
        Harness::known(
            "kimi-acp",
            "Kimi Code",
            &["kimi"],
            &["acp"],
            "npm i -g @moonshot-ai/kimi-code",
            &["kimi"],
            "Run `kimi` in a terminal and use /login there.",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_each_entry_is_complete() {
        let list = catalogue();
        let mut ids: Vec<_> = list.iter().map(|h| h.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), list.len());
        assert_eq!(list[0].id, "opencode-acp", "OpenCode is required");
        for h in &list {
            assert!(h.id.ends_with("-acp"), "{}", h.id);
            assert!(!h.programs.is_empty() && !h.install.is_empty(), "{}", h.id);
            assert!(h.sign_in_program().is_some(), "{}", h.id);
            assert!(h.sign_in_how.contains('`'), "{}", h.id);
            // Short, clear English: no em dashes.
            for text in [&h.name, &h.install, &h.sign_in_how] {
                assert!(!text.contains('\u{2014}'), "{text}");
            }
            // Coqo never asks a harness to log in by itself over ACP.
            assert!(h.args.iter().all(|a| !a.contains("login")), "{}", h.id);
        }
    }

    #[test]
    fn launch_args_per_harness() {
        let args = |id: &str| {
            let h = catalogue().into_iter().find(|h| h.id == id).unwrap();
            (h.programs[0].clone(), h.args.join(" "))
        };
        assert_eq!(args("opencode-acp"), ("opencode".into(), "acp".into()));
        assert_eq!(args("gemini-acp"), ("gemini".into(), "--acp".into()));
        assert_eq!(
            args("copilot-acp"),
            ("copilot".into(), "--acp --stdio".into())
        );
        assert_eq!(args("cursor-acp"), ("cursor-agent".into(), "acp".into()));
        assert_eq!(args("qwen-acp"), ("qwen".into(), "--acp".into()));
        assert_eq!(args("goose-acp"), ("goose".into(), "acp".into()));
        assert_eq!(args("kiro-acp"), ("kiro-cli".into(), "acp".into()));
        assert_eq!(args("auggie-acp"), ("auggie".into(), "--acp".into()));
        assert_eq!(args("vibe-acp"), ("vibe-acp".into(), String::new()));
        assert_eq!(args("kimi-acp"), ("kimi".into(), "acp".into()));
    }

    #[test]
    fn a_custom_agent_splits_its_arguments() {
        let h = Harness::custom(" My agent ", " /opt/a/agent ", " --acp  --quiet ");
        assert_eq!(h.id, crate::CUSTOM_ID);
        assert_eq!(h.name, "My agent");
        assert_eq!(h.programs, ["/opt/a/agent"]);
        assert_eq!(h.args, ["--acp", "--quiet"]);
        assert_eq!(h.sign_in_program(), None);
        assert_eq!(Harness::custom("", "x", "").name, "Custom ACP agent");
    }
}
