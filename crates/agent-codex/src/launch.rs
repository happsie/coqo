// SPDX-License-Identifier: Apache-2.0

//! The adapter's command line and environment, and the npm install.

use std::ffi::OsString;
use std::path::Path;

use coqo_acp_host::AgentCommand;
use coqo_acp_host::npm::{self, Node};

use crate::detect::{Codex, adapter_bin};
use crate::{ADAPTER_PACKAGE, ADAPTER_VERSION};

/// The adapter's own switches (its README, "Runtime options"), never
/// inherited from the daemon's environment:
///
/// - `DEFAULT_AUTH_REQUEST`: with it the adapter signs in by itself when
///   Codex needs a login. Coqo runs no login: the user signs in to Codex
///   in Codex.
/// - `CODEX_PATH`: set again, to the `codex` Coqo found.
/// - `CODEX_CONFIG`, `MODEL_PROVIDER`, `INITIAL_AGENT_MODE`: they would
///   change the user's Codex configuration, model provider and starting
///   mode for every Coqo session, from a shell that happened to have them.
///   The user's own Codex configuration decides.
/// - `APP_SERVER_LOGS`: the adapter would log the app-server traffic there.
///
/// `CODEX_HOME`, `OPENAI_API_KEY` and `CODEX_API_KEY` are the user's own
/// configuration of Codex and stay.
pub const ADAPTER_SWITCHES: &[&str] = &[
    "DEFAULT_AUTH_REQUEST",
    "CODEX_PATH",
    "CODEX_CONFIG",
    "MODEL_PROVIDER",
    "INITIAL_AGENT_MODE",
    "APP_SERVER_LOGS",
];

/// How the adapter runs for one workspace: `<node> <dir>/node_modules/.bin/
/// codex-acp`, with `CODEX_PATH` set to the user's own, unmodified `codex`
/// (symlinks resolved) and the daemon's environment minus
/// [`ADAPTER_SWITCHES`].
///
/// Node runs the adapter explicitly, so a `node` found on `PATH` is used
/// even when the script's `#!/usr/bin/env node` would find another one.
pub fn adapter_command(adapter_dir: &Path, node: &Node, codex: &Codex) -> AgentCommand {
    let mut command = AgentCommand::new(&node.path).arg(adapter_bin(adapter_dir));
    for key in ADAPTER_SWITCHES {
        command = command.env_remove(key);
    }
    command.env("CODEX_PATH", &codex.real)
}

/// `npm install` of the pinned adapter into `adapter_dir`, without optional
/// dependencies: those are the Codex binaries of the adapter's
/// `@openai/codex` dependency, and the adapter runs the user's own `codex`
/// instead.
pub fn npm_install_args(adapter_dir: &Path) -> Vec<OsString> {
    npm::install_args(adapter_dir, &format!("{ADAPTER_PACKAGE}@{ADAPTER_VERSION}"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn the_adapter_runs_the_users_codex_with_node_and_no_inherited_switches() {
        let node = Node {
            path: "/opt/node/bin/node".into(),
            version: Some((24, 1, 0)),
        };
        let codex = Codex {
            on_path: "/home/u/.local/bin/codex".into(),
            real: "/home/u/.local/lib/codex/0.174.0/codex".into(),
        };
        let command = adapter_command(Path::new("/data/coqo/codex-acp"), &node, &codex);
        assert_eq!(command.program, PathBuf::from("/opt/node/bin/node"));
        assert_eq!(
            command.args,
            [OsString::from(
                "/data/coqo/codex-acp/node_modules/.bin/codex-acp"
            )]
        );
        assert_eq!(
            command.env,
            [(
                OsString::from("CODEX_PATH"),
                OsString::from("/home/u/.local/lib/codex/0.174.0/codex")
            )]
        );
        // No login of the adapter's own, and nothing that reconfigures the
        // user's Codex.
        for key in ["DEFAULT_AUTH_REQUEST", "CODEX_PATH", "CODEX_CONFIG"] {
            assert!(command.env_remove.contains(&OsString::from(key)), "{key}");
        }
        // The user's own Codex configuration is left alone.
        for key in ["CODEX_HOME", "OPENAI_API_KEY", "CODEX_API_KEY"] {
            assert!(!command.env_remove.contains(&OsString::from(key)), "{key}");
            assert!(command.env.iter().all(|(k, _)| k != key), "{key}");
        }
    }

    #[test]
    fn npm_installs_the_pinned_adapter_without_optional_dependencies() {
        let args = npm_install_args(Path::new("/data/codex-acp"));
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(&args[..3], ["install", "--prefix", "/data/codex-acp"]);
        assert!(args.contains(&"--omit=optional"));
        assert_eq!(
            args.last().unwrap(),
            &"@agentclientprotocol/codex-acp@2.13.0"
        );
    }
}
