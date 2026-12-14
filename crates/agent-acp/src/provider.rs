// SPDX-License-Identifier: Apache-2.0

//! [`HarnessProvider`]: the ACP host running one harness's own CLI, plus
//! its setup status.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use coqo_acp_host::npm::{find_on_path, is_executable};
use coqo_acp_host::{AcpOptions, AcpProvider, AgentCommand, FsHandle, TerminalHandle};
use coqo_agents::model::{
    ProviderAction, ProviderActionRun, ProviderCapabilities, ProviderRoles, ProviderStatus,
};
use coqo_agents::{
    AgentProvider, ProviderError, ProviderSession, ResumeRequest, SessionContext, SessionEvents,
};
use coqo_kernel::BoxFuture;

use crate::catalogue::Harness;

/// Settings shared by every harness provider.
#[derive(Clone, Debug)]
pub struct HarnessOptions {
    /// Where the agents' file traffic goes (the daemon's buffers).
    pub fs: FsHandle,
    /// Where the agents' `terminal/*` commands run (the daemon's PTYs).
    pub terminals: TerminalHandle,
    /// The `PATH` to find the CLIs on; the daemon's when `None`.
    pub path: Option<OsString>,
    /// Settings of the ACP host underneath (timeouts, restarts); its name
    /// is replaced by the harness's id.
    pub acp: AcpOptions,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            fs: FsHandle::new(),
            terminals: TerminalHandle::new(),
            path: None,
            acp: AcpOptions::new("acp-harness"),
        }
    }
}

/// Where the harness was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The executable that runs, as found (on `PATH`, or the absolute path
    /// given). Run as it is: never wrapped.
    pub program: PathBuf,
}

/// Looks for `harness` on `path` (the daemon's `PATH` when `None`).
pub fn detect(harness: &Harness, path: Option<&OsString>) -> Option<Found> {
    let path = path
        .cloned()
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    harness.programs.iter().find_map(|name| {
        let program = Path::new(name);
        let found = if program.is_absolute() {
            Some(program.to_path_buf()).filter(|p| is_executable(p))
        } else if program.components().count() == 1 {
            find_on_path(name, &path)
        } else {
            // A relative path would depend on where the daemon started.
            None
        };
        found.map(|program| Found { program })
    })
}

/// How a found harness runs as an ACP agent: its own executable with its
/// ACP arguments, in the daemon's environment. Nothing else is set.
pub fn command(harness: &Harness, found: &Found) -> AgentCommand {
    harness
        .args
        .iter()
        .fold(AgentCommand::new(&found.program), |c, a| c.arg(a))
}

/// The status of `harness`, `found` or not.
pub fn status(harness: &Harness, found: Option<&Found>, path: Option<&OsString>) -> ProviderStatus {
    let Some(found) = found else {
        let what = harness.programs.join("` or `");
        return ProviderStatus {
            ready: false,
            message: Some(format!(
                "{name} isn't installed: `{what}` wasn't found on PATH. Install it ({install}), \
                 sign in there, then start a new chat.",
                name = harness.name,
                install = harness.install,
            )),
            actions: Vec::new(),
            sign_in: None,
        };
    };
    ProviderStatus {
        sign_in: Some(sign_in(harness, found, path)),
        ..ProviderStatus::ready()
    }
}

/// The harness's own sign-in command in a terminal tab: the user signs in
/// to the harness in the harness. Coqo never runs a login itself and never
/// calls ACP `authenticate`.
fn sign_in(harness: &Harness, found: &Found, path: Option<&OsString>) -> ProviderAction {
    let program = match harness.sign_in_program() {
        // Beside the harness first (`vibe` next to `vibe-acp`), then on PATH.
        Some(name) => found
            .program
            .parent()
            .map(|dir| dir.join(name))
            .filter(|p| is_executable(p))
            .or_else(|| {
                let path = path.cloned().or_else(|| std::env::var_os("PATH"))?;
                find_on_path(name, &path)
            })
            .unwrap_or_else(|| PathBuf::from(name)),
        None => found.program.clone(),
    };
    let shown = harness.sign_in.join(" ");
    let shown = if shown.is_empty() {
        program.display().to_string()
    } else {
        shown
    };
    ProviderAction {
        id: "sign-in".into(),
        label: format!("Open `{shown}` in a terminal"),
        description: Some(harness.sign_in_how.clone()),
        run: ProviderActionRun::Terminal {
            program: program.display().to_string(),
            args: harness.sign_in_args().to_vec(),
        },
    }
}

/// One harness as an agent provider: its own CLI, one process per
/// workspace, through the ACP host.
#[derive(Clone)]
pub struct HarnessProvider {
    inner: Arc<Inner>,
}

struct Inner {
    harness: Harness,
    path: Option<OsString>,
    acp: AcpProvider,
}

impl fmt::Debug for HarnessProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HarnessProvider")
            .field("id", &self.inner.harness.id)
            .finish_non_exhaustive()
    }
}

impl HarnessProvider {
    /// A provider for `harness`.
    pub fn new(harness: Harness, options: HarnessOptions) -> Self {
        let mut acp = options.acp;
        acp.name = harness.id.clone();
        acp.fs = options.fs;
        acp.terminals = options.terminals;
        acp.roles = ProviderRoles {
            plan_mode: harness.plan_mode.clone(),
            ..ProviderRoles::default()
        };
        let (launch, path) = (harness.clone(), options.path.clone());
        let acp = AcpProvider::new(
            move |_: &Path| match detect(&launch, path.as_ref()) {
                Some(found) => Ok(command(&launch, &found)),
                None => Err(ProviderError::Failed(
                    status(&launch, None, None).message.unwrap_or_default(),
                )),
            },
            acp,
        );
        Self {
            inner: Arc::new(Inner {
                harness,
                path: options.path,
                acp,
            }),
        }
    }

    /// The harness it runs.
    pub fn harness(&self) -> &Harness {
        &self.inner.harness
    }

    /// Where the harness is now, if installed.
    pub fn detect(&self) -> Option<Found> {
        detect(&self.inner.harness, self.inner.path.as_ref())
    }
}

impl AgentProvider for HarnessProvider {
    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.acp.capabilities()
    }

    fn roles(&self) -> ProviderRoles {
        self.inner.acp.roles()
    }

    fn status(&self) -> Option<ProviderStatus> {
        let found = self.detect();
        Some(status(
            &self.inner.harness,
            found.as_ref(),
            self.inner.path.as_ref(),
        ))
    }

    fn start_session(
        &self,
        cx: SessionContext,
        events: SessionEvents,
    ) -> BoxFuture<'_, Result<Arc<dyn ProviderSession>, ProviderError>> {
        self.inner.acp.start_session(cx, events)
    }

    fn resume_session(
        &self,
        request: ResumeRequest,
        events: SessionEvents,
    ) -> BoxFuture<'_, Result<Arc<dyn ProviderSession>, ProviderError>> {
        self.inner.acp.resume_session(request, events)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;
    use crate::catalogue::catalogue;

    fn script(path: &Path) {
        use std::io::Write as _;
        let mut sh = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        sh.stdin.take().unwrap().write_all(b"#!/bin/sh\n").unwrap();
        assert!(sh.wait().unwrap().success());
    }

    fn harness(id: &str) -> Harness {
        catalogue().into_iter().find(|h| h.id == id).unwrap()
    }

    #[test]
    fn detects_harnesses_on_a_fake_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin = std::fs::canonicalize(dir.path()).unwrap();
        let path = std::env::join_paths([bin.clone()]).unwrap();
        // Nothing installed: every harness says what to install.
        for h in catalogue() {
            assert_eq!(detect(&h, Some(&path)), None, "{}", h.id);
            let s = status(&h, None, Some(&path));
            assert!(!s.ready && s.actions.is_empty() && s.sign_in.is_none());
            let message = s.message.unwrap();
            assert!(message.contains("isn't installed"), "{message}");
            assert!(message.contains(&h.install), "{message}");
        }
        script(&bin.join("opencode"));
        // Not executable: not found.
        std::fs::write(bin.join("gemini"), "").unwrap();
        let opencode = harness("opencode-acp");
        let found = detect(&opencode, Some(&path)).unwrap();
        assert_eq!(found.program, bin.join("opencode"));
        assert_eq!(detect(&harness("gemini-acp"), Some(&path)), None);

        let c = command(&opencode, &found);
        assert_eq!(c.program, bin.join("opencode"));
        assert_eq!(c.args, [OsString::from("acp")]);
        assert!(c.env.is_empty() && c.env_remove.is_empty());

        // Ready, with OpenCode's own login command for the terminal.
        let s = status(&opencode, Some(&found), Some(&path));
        assert!(s.ready && s.message.is_none());
        let sign_in = s.sign_in.unwrap();
        assert_eq!(
            sign_in.run,
            ProviderActionRun::Terminal {
                program: bin.join("opencode").display().to_string(),
                args: vec!["auth".into(), "login".into()],
            }
        );
        assert!(sign_in.description.unwrap().contains("opencode auth login"));
    }

    #[test]
    fn mistral_vibe_signs_in_with_vibe_beside_vibe_acp() {
        let dir = tempfile::tempdir().unwrap();
        let bin = std::fs::canonicalize(dir.path()).unwrap();
        script(&bin.join("vibe-acp"));
        script(&bin.join("vibe"));
        let path = std::env::join_paths([bin.clone()]).unwrap();
        let vibe = harness("vibe-acp");
        let found = detect(&vibe, Some(&path)).unwrap();
        assert!(command(&vibe, &found).args.is_empty());
        let sign_in = status(&vibe, Some(&found), Some(&path)).sign_in.unwrap();
        assert_eq!(
            sign_in.run,
            ProviderActionRun::Terminal {
                program: bin.join("vibe").display().to_string(),
                args: vec![],
            }
        );
    }

    #[test]
    fn a_custom_agent_takes_an_absolute_path_only() {
        let dir = tempfile::tempdir().unwrap();
        let bin = std::fs::canonicalize(dir.path()).unwrap();
        script(&bin.join("my-agent"));
        let path = std::env::join_paths([bin.clone()]).unwrap();
        let absolute = bin.join("my-agent").display().to_string();
        let h = Harness::custom("Mine", &absolute, "--acp");
        let found = detect(&h, Some(&path)).unwrap();
        assert_eq!(command(&h, &found).args, [OsString::from("--acp")]);
        // The agent itself in the terminal, to sign in.
        let sign_in = status(&h, Some(&found), Some(&path)).sign_in.unwrap();
        assert_eq!(
            sign_in.run,
            ProviderActionRun::Terminal {
                program: absolute,
                args: vec![],
            }
        );
        // On PATH by name, yes; a relative path, no.
        assert!(detect(&Harness::custom("", "my-agent", ""), Some(&path)).is_some());
        assert!(detect(&Harness::custom("", "./my-agent", ""), Some(&path)).is_none());
    }
}
