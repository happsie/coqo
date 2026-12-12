// SPDX-License-Identifier: Apache-2.0

//! The adapter's command line and environment, and the npm install.

use std::ffi::OsString;
use std::path::Path;

use coqo_acp_host::AgentCommand;
use coqo_acp_host::npm;
use coqo_agents::McpServer;
use serde_json::{Map, Value, json};

use crate::detect::{Claude, Node, adapter_bin};
use crate::{ADAPTER_PACKAGE, ADAPTER_VERSION};

/// `CLAUDE_CODE_*` variables that are the user's own configuration (cloud
/// providers, output limits, client certificates, opt-outs), kept for the
/// adapter. Every other `CLAUDE_CODE_*` variable is a marker of a running
/// Claude Code session and is removed.
const USER_CONFIG_PREFIXES: &[&str] = &[
    "CLAUDE_CODE_USE_",
    "CLAUDE_CODE_SKIP_",
    "CLAUDE_CODE_DISABLE_",
    "CLAUDE_CODE_CLIENT_",
];

const USER_CONFIG: &[&str] = &[
    "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
    "CLAUDE_CODE_API_KEY_HELPER_TTL_MS",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_EFFORT_LEVEL",
];

/// Markers outside the `CLAUDE_CODE_` prefix.
const OTHER_MARKERS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_AGENT_SDK_VERSION",
    "AI_AGENT",
];

/// Whether `key` marks a Claude Code session rather than configuring one.
///
/// coqod may have been started from inside a Claude Code session (a
/// developer's terminal, or Claude Code running Coqo). Its markers would
/// make the user's `claude` think it is a child of that session: for one,
/// `CLAUDE_CODE_CHILD_SESSION` turns transcript saving off, so resume
/// breaks (ADR 0005). `CLAUDE_CODE_EXECUTABLE` is removed too, and set
/// again to the `claude` Coqo found.
pub fn is_session_marker(key: &str) -> bool {
    if OTHER_MARKERS.contains(&key) {
        return true;
    }
    key.starts_with("CLAUDE_CODE_")
        && !USER_CONFIG.contains(&key)
        && !USER_CONFIG_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// The session markers among `vars` (the daemon's environment).
pub fn session_markers(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<OsString> {
    let mut keys: Vec<OsString> = vars
        .into_iter()
        .map(|(k, _)| k)
        .filter(|k| k.to_str().is_some_and(is_session_marker))
        .collect();
    keys.sort();
    keys
}

/// How the adapter runs for one workspace: `<node> <dir>/node_modules/.bin/
/// claude-agent-acp`, with `CLAUDE_CODE_EXECUTABLE` set to the user's own,
/// unmodified `claude` (symlinks resolved) and the daemon's environment
/// minus Claude Code session markers. Without plan logins the adapter gets
/// `--hide-claude-auth`.
///
/// Node runs the adapter explicitly, so a `node` found on `PATH` is used
/// even when the script's `#!/usr/bin/env node` would find another one.
pub fn adapter_command(
    adapter_dir: &Path,
    node: &Node,
    claude: &Claude,
    plan_logins: bool,
    daemon_env: impl IntoIterator<Item = (OsString, OsString)>,
) -> AgentCommand {
    let mut command = AgentCommand::new(&node.path).arg(adapter_bin(adapter_dir));
    if !plan_logins {
        command = command.arg("--hide-claude-auth");
    }
    for key in session_markers(daemon_env) {
        command = command.env_remove(key);
    }
    command.env("CLAUDE_CODE_EXECUTABLE", &claude.real)
}

/// Which conversation the user's `claude` runs in a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliSession<'a> {
    /// `--resume <id>`: the chat's session, which has a turn (#1081).
    Resume(&'a str),
    /// `--session-id <uuid>`: a new conversation under an id Coqo chose,
    /// for a chat with no turn yet (#1233). The adapter loads it by that id
    /// (`session/load`) once the CLI is done.
    New(&'a str),
}

/// The arguments of the user's `claude` running `session` in a terminal
/// (`sessions/openInTerminal`, #1081), with what Coqo gives its ACP
/// sessions: its MCP servers (`--mcp-config`, as JSON; the adapter passes
/// them on the CLI's argv the same way, and the `coqo-editor` ticket in
/// them is single-use), its plugin (`--plugin-dir`) and its guide
/// (`--append-system-prompt`). Only Claude Code's own documented flags: the
/// binary is the user's, unmodified.
pub fn cli_args(
    session: CliSession<'_>,
    mcp_servers: &[McpServer],
    plugin_dir: Option<&Path>,
    guide: Option<&str>,
) -> Vec<String> {
    let (flag, id) = match session {
        CliSession::Resume(id) => ("--resume", id),
        CliSession::New(id) => ("--session-id", id),
    };
    let mut args = vec![flag.to_owned(), id.to_owned()];
    if !mcp_servers.is_empty() {
        let servers: Map<String, Value> = mcp_servers
            .iter()
            .map(|m| {
                let env: Map<String, Value> = m
                    .env
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect();
                (
                    m.name.clone(),
                    json!({
                        "command": m.command.display().to_string(),
                        "args": m.args,
                        "env": env,
                    }),
                )
            })
            .collect();
        args.push("--mcp-config".into());
        args.push(json!({ "mcpServers": servers }).to_string());
    }
    if let Some(dir) = plugin_dir {
        args.push("--plugin-dir".into());
        args.push(dir.display().to_string());
    }
    if let Some(guide) = guide {
        args.push("--append-system-prompt".into());
        args.push(guide.to_owned());
    }
    args
}

/// `npm install` of the pinned adapter into `adapter_dir`, without optional
/// dependencies: those are the Agent SDK's bundled `claude` binaries, and
/// the adapter runs the user's own `claude` instead.
pub fn npm_install_args(adapter_dir: &Path) -> Vec<OsString> {
    npm::install_args(adapter_dir, &format!("{ADAPTER_PACKAGE}@{ADAPTER_VERSION}"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn the_cli_resumes_the_session_with_coqos_servers_plugin_and_guide() {
        let servers = [McpServer {
            name: "coqo-editor".into(),
            command: "/opt/coqo/coqod".into(),
            args: vec!["mcp".into()],
            env: vec![("COQO_MCP_TICKET".into(), "t-1".into())],
        }];
        let args = cli_args(
            CliSession::Resume("s-1"),
            &servers,
            Some(Path::new("/data/claude-plugins/coqo")),
            Some("Be careful."),
        );
        assert_eq!(args[..2], ["--resume", "s-1"]);
        assert_eq!(args[2], "--mcp-config");
        let config: Value = serde_json::from_str(&args[3]).unwrap();
        assert_eq!(
            config,
            json!({"mcpServers": {"coqo-editor": {
                "command": "/opt/coqo/coqod",
                "args": ["mcp"],
                "env": {"COQO_MCP_TICKET": "t-1"},
            }}})
        );
        assert_eq!(
            args[4..],
            [
                "--plugin-dir",
                "/data/claude-plugins/coqo",
                "--append-system-prompt",
                "Be careful."
            ]
        );
        // Nothing else: a bare resume.
        assert_eq!(
            cli_args(CliSession::Resume("s-1"), &[], None, None),
            ["--resume", "s-1"]
        );
        // A new conversation, under the id Coqo chose (#1233), with the
        // same servers, plugin and guide.
        let new = cli_args(
            CliSession::New("0c6f2a52-5d0a-4a8e-9f57-0f1c2d3e4b5a"),
            &servers,
            Some(Path::new("/data/claude-plugins/coqo")),
            Some("Be careful."),
        );
        assert_eq!(
            new[..2],
            ["--session-id", "0c6f2a52-5d0a-4a8e-9f57-0f1c2d3e4b5a"]
        );
        assert_eq!(new[2..], args[2..]);
    }

    fn vars(keys: &[&str]) -> Vec<(OsString, OsString)> {
        keys.iter().map(|k| ((*k).into(), "x".into())).collect()
    }

    #[test]
    fn session_markers_go_and_configuration_stays() {
        let env = vars(&[
            "PATH",
            "HOME",
            "ANTHROPIC_API_KEY",
            "CLAUDECODE",
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_SSE_PORT",
            "CLAUDE_CODE_MESSAGING_TOKEN",
            "CLAUDE_CODE_EXECUTABLE",
            "CLAUDE_CODE_EXECPATH",
            "CLAUDE_PID",
            "CLAUDE_EFFORT",
            "AI_AGENT",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_SKIP_BEDROCK_AUTH",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            "CLAUDE_CODE_CLIENT_CERT",
            "CLAUDE_CONFIG_DIR",
        ]);
        let removed: Vec<String> = session_markers(env)
            .into_iter()
            .map(|k| k.into_string().unwrap())
            .collect();
        assert_eq!(
            removed,
            [
                "AI_AGENT",
                "CLAUDECODE",
                "CLAUDE_CODE_CHILD_SESSION",
                "CLAUDE_CODE_ENTRYPOINT",
                "CLAUDE_CODE_EXECPATH",
                "CLAUDE_CODE_EXECUTABLE",
                "CLAUDE_CODE_MESSAGING_TOKEN",
                "CLAUDE_CODE_SESSION_ID",
                "CLAUDE_CODE_SSE_PORT",
                "CLAUDE_EFFORT",
                "CLAUDE_PID",
            ]
        );
    }

    #[test]
    fn the_adapter_runs_the_users_claude_with_node() {
        let node = Node {
            path: "/opt/node/bin/node".into(),
            version: Some((24, 1, 0)),
        };
        let claude = Claude {
            on_path: "/home/u/.local/bin/claude".into(),
            real: "/home/u/.local/share/claude/versions/2.1.0".into(),
        };
        let dir = Path::new("/data/coqo/claude-acp");
        let env = vars(&["PATH", "CLAUDECODE", "CLAUDE_CODE_EXECUTABLE"]);
        let command = adapter_command(dir, &node, &claude, true, env.clone());
        assert_eq!(command.program, PathBuf::from("/opt/node/bin/node"));
        assert_eq!(
            command.args,
            [OsString::from(
                "/data/coqo/claude-acp/node_modules/.bin/claude-agent-acp"
            )]
        );
        assert_eq!(
            command.env,
            [(
                OsString::from("CLAUDE_CODE_EXECUTABLE"),
                OsString::from("/home/u/.local/share/claude/versions/2.1.0")
            )]
        );
        assert_eq!(
            command.env_remove,
            [
                OsString::from("CLAUDECODE"),
                OsString::from("CLAUDE_CODE_EXECUTABLE")
            ]
        );

        let hidden = adapter_command(dir, &node, &claude, false, env);
        assert_eq!(hidden.args[1], "--hide-claude-auth");
    }

    #[test]
    fn npm_installs_the_pinned_adapter_without_optional_dependencies() {
        let args = npm_install_args(Path::new("/data/claude-acp"));
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(&args[..3], ["install", "--prefix", "/data/claude-acp"]);
        assert!(args.contains(&"--omit=optional"));
        assert_eq!(
            args.last().unwrap(),
            &"@agentclientprotocol/claude-agent-acp@0.113.0"
        );
    }
}
