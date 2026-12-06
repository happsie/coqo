// SPDX-License-Identifier: Apache-2.0

//! [`CodexProvider`]: the ACP host running the Codex adapter, plus setup
//! status and the install action.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use coqo_acp_host::npm::NpmInstall;
use coqo_acp_host::{AcpOptions, AcpProvider, FsHandle};
use coqo_agents::model::{
    ProviderAction, ProviderActionRun, ProviderCapabilities, ProviderRoles, ProviderStatus,
};
use coqo_agents::{
    ActionRequest, AgentProvider, ProviderError, ProviderSession, ResumeRequest, SessionContext,
    SessionEvents,
};
use coqo_kernel::BoxFuture;

use crate::detect::{Detection, Detector, adapter_bin};
use crate::launch::{ADAPTER_SWITCHES, adapter_command, npm_install_args};
use crate::{ADAPTER_PACKAGE, ADAPTER_VERSION, INSTALL_ACTION, MIN_NODE_MAJOR};

/// How long `npm install` may take.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

/// Settings of a [`CodexProvider`].
#[derive(Clone, Debug)]
pub struct CodexOptions {
    /// Coqo's data directory; the adapter is installed in
    /// `<data_dir>/codex-acp`.
    pub data_dir: PathBuf,
    /// "Codex command" (`codex.command`): the user's `codex`, instead of
    /// the first one on `PATH`.
    pub command: Option<PathBuf>,
    /// Where the agent's file traffic goes (the daemon's buffers).
    pub fs: FsHandle,
    /// The `PATH` to find `codex`, `node` and `npm` on; the daemon's when
    /// `None`.
    pub path: Option<OsString>,
    /// Settings of the ACP host underneath (timeouts, restarts).
    pub acp: AcpOptions,
}

impl CodexOptions {
    /// Defaults, with the adapter under `data_dir`.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            command: None,
            fs: FsHandle::new(),
            path: None,
            acp: AcpOptions {
                extensions: Arc::new(crate::CodexExtensions),
                roles: crate::roles(),
                ..AcpOptions::new(crate::ADAPTER_BIN)
            },
        }
    }

    /// The adapter's install directory.
    pub fn adapter_dir(&self) -> PathBuf {
        self.data_dir.join("codex-acp")
    }
}

/// Codex as an agent provider: the user's own `codex`, through the Codex
/// ACP adapter, one adapter process per workspace.
#[derive(Clone)]
pub struct CodexProvider {
    inner: Arc<Inner>,
}

struct Inner {
    detector: Arc<Detector>,
    acp: AcpProvider,
    /// One install at a time.
    install: tokio::sync::Mutex<()>,
    installing: AtomicBool,
}

impl fmt::Debug for CodexProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexProvider")
            .field("adapter_dir", &self.inner.detector.adapter_dir())
            .finish_non_exhaustive()
    }
}

impl CodexProvider {
    /// A provider with `options`.
    pub fn new(options: CodexOptions) -> Self {
        let detector = Arc::new(Detector::new(
            options.path.clone(),
            options.command.clone(),
            options.adapter_dir(),
        ));
        let mut acp = options.acp.clone();
        acp.fs = options.fs.clone();
        let launch = Arc::clone(&detector);
        let acp = AcpProvider::new(
            move |_: &Path| {
                let found = launch.detect();
                match (&found.codex, &found.node) {
                    (Some(codex), Some(node)) if found.ready() => {
                        Ok(adapter_command(&found.adapter_dir, node, codex))
                    }
                    _ => Err(ProviderError::Failed(not_ready_message(&found, false))),
                }
            },
            acp,
        );
        Self {
            inner: Arc::new(Inner {
                detector,
                acp,
                install: tokio::sync::Mutex::new(()),
                installing: AtomicBool::new(false),
            }),
        }
    }

    /// What is installed now.
    pub fn detect(&self) -> Detection {
        self.inner.detector.detect()
    }

    async fn install(&self) -> Result<(), ProviderError> {
        let _one = self.inner.install.lock().await;
        let found = self.detect();
        if found.adapter_ok() {
            return Ok(());
        }
        if !found.node_ok() {
            return Err(ProviderError::Failed(not_ready_message(&found, false)));
        }
        let Some(npm) = found.npm.clone() else {
            return Err(ProviderError::Failed(
                "npm wasn't found on PATH; it comes with Node.js.".into(),
            ));
        };
        self.inner.installing.store(true, Ordering::SeqCst);
        let _done = Reset(&self.inner.installing);
        let dir = found.adapter_dir.clone();
        tracing::info!(dir = %dir.display(), npm = %npm.display(), "installing {ADAPTER_PACKAGE}@{ADAPTER_VERSION}");
        NpmInstall {
            npm,
            args: npm_install_args(&dir),
            dir,
            path: self.inner.detector.path(),
            env_remove: ADAPTER_SWITCHES.iter().map(OsString::from).collect(),
            timeout: INSTALL_TIMEOUT,
        }
        .run()
        .await?;
        let found = self.detect();
        if !found.adapter_ok() {
            return Err(ProviderError::Failed(format!(
                "npm finished, but {} is missing",
                adapter_bin(&found.adapter_dir).display()
            )));
        }
        tracing::info!("installed {ADAPTER_PACKAGE}@{ADAPTER_VERSION}");
        Ok(())
    }
}

struct Reset<'a>(&'a AtomicBool);

impl Drop for Reset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Why sessions can't start, for the user.
fn not_ready_message(found: &Detection, installing: bool) -> String {
    if let Some(command) = &found.bad_command {
        return format!(
            "The \"Codex command\" setting names `{}`, which isn't an executable file. Set it \
             to the full path of your `codex`, or clear it to use the one on PATH.",
            command.display()
        );
    }
    if found.codex.is_none() {
        return "Codex isn't installed: `codex` wasn't found on PATH. Install the Codex CLI, \
                run `codex login` once to sign in, then start a new chat."
            .into();
    }
    match &found.node {
        None => {
            return format!(
                "The Codex ACP adapter needs Node.js {MIN_NODE_MAJOR} or newer, and `node` \
                 wasn't found on PATH."
            );
        }
        Some(node) if !node.at_least(MIN_NODE_MAJOR) => {
            return format!(
                "The Codex ACP adapter needs Node.js {MIN_NODE_MAJOR} or newer; found {}.",
                node.version_label()
            );
        }
        Some(_) => {}
    }
    if installing {
        return "Installing the Codex ACP adapter…".into();
    }
    let what = match &found.adapter_version {
        Some(v) if v != ADAPTER_VERSION => {
            format!("Codex chats need the Codex ACP adapter {ADAPTER_VERSION} (found {v})")
        }
        _ => "Codex chats need the Codex ACP adapter".into(),
    };
    let npm = if found.npm.is_some() {
        ""
    } else {
        " npm wasn't found on PATH; it comes with Node.js."
    };
    format!(
        "{what}: Coqo installs {ADAPTER_PACKAGE} with npm into its data directory when you ask \
         it to. It runs your own `codex` and your own login.{npm}"
    )
}

/// How to sign in to Codex, shown with the sign-in button and in the chat
/// when a session needs a login (Coqo never handles the login).
pub const SIGN_IN_HOW: &str = "Run `codex login` in a terminal and sign in there.";

/// The provider status for `found`.
pub fn status(found: &Detection, installing: bool) -> ProviderStatus {
    // Codex's own login command, in a terminal tab: the user signs in to
    // Codex in Codex.
    let sign_in = found.codex.as_ref().map(|codex| ProviderAction {
        id: "sign-in".into(),
        label: "Open `codex login` in a terminal".into(),
        description: Some(SIGN_IN_HOW.into()),
        run: ProviderActionRun::Terminal {
            program: codex.on_path.display().to_string(),
            args: vec!["login".into()],
        },
    });
    if found.ready() {
        return ProviderStatus {
            sign_in,
            ..ProviderStatus::ready()
        };
    }
    let can_install = !installing
        && found.codex.is_some()
        && found.node_ok()
        && found.npm.is_some()
        && !found.adapter_ok();
    let actions = if can_install {
        vec![ProviderAction {
            id: INSTALL_ACTION.into(),
            label: "Install Codex ACP adapter (npm)".into(),
            description: None,
            run: ProviderActionRun::Daemon,
        }]
    } else {
        Vec::new()
    };
    ProviderStatus {
        ready: false,
        message: Some(not_ready_message(found, installing)),
        actions,
        sign_in,
    }
}

impl AgentProvider for CodexProvider {
    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.acp.capabilities()
    }

    fn roles(&self) -> ProviderRoles {
        self.inner.acp.roles()
    }

    fn status(&self) -> Option<ProviderStatus> {
        let installing = self.inner.installing.load(Ordering::SeqCst);
        Some(status(&self.detect(), installing))
    }

    fn run_action(&self, request: ActionRequest) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            match (request.action.as_str(), &request.target) {
                (INSTALL_ACTION, None) => self.install().await,
                (action, _) => Err(ProviderError::Unsupported(format!("action `{action}`"))),
            }
        })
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

#[cfg(test)]
mod tests {
    use coqo_acp_host::npm::Node;

    use super::*;
    use crate::detect::Codex;

    fn found() -> Detection {
        Detection {
            codex: Some(Codex {
                on_path: "/home/u/.local/bin/codex".into(),
                real: "/home/u/.local/lib/codex/codex".into(),
            }),
            bad_command: None,
            node: Some(Node {
                path: "/usr/bin/node".into(),
                version: Some((24, 1, 0)),
            }),
            npm: Some("/usr/bin/npm".into()),
            adapter_dir: "/nonexistent/codex-acp".into(),
            adapter_version: None,
        }
    }

    #[test]
    fn a_missing_adapter_offers_the_install_and_the_sign_in_terminal() {
        let s = status(&found(), false);
        assert!(!s.ready);
        assert_eq!(s.actions.len(), 1);
        assert_eq!(s.actions[0].id, INSTALL_ACTION);
        assert_eq!(s.actions[0].label, "Install Codex ACP adapter (npm)");
        assert_eq!(s.actions[0].run, ProviderActionRun::Daemon);
        assert!(s.message.unwrap().contains("npm"));
        // Signing in is Codex's own command in a terminal, never a flow of
        // Coqo's.
        let sign_in = s.sign_in.unwrap();
        assert_eq!(sign_in.description.as_deref(), Some(SIGN_IN_HOW));
        assert!(SIGN_IN_HOW.contains("codex login"));
        assert_eq!(
            sign_in.run,
            ProviderActionRun::Terminal {
                program: "/home/u/.local/bin/codex".into(),
                args: vec!["login".into()]
            }
        );

        // While installing, no second install.
        let s = status(&found(), true);
        assert!(s.actions.is_empty());
        assert_eq!(
            s.message.as_deref(),
            Some("Installing the Codex ACP adapter…")
        );
    }

    #[test]
    fn missing_codex_or_old_node_cannot_be_installed_by_coqo() {
        let mut no_codex = found();
        no_codex.codex = None;
        let s = status(&no_codex, false);
        assert!(s.actions.is_empty() && s.sign_in.is_none());
        assert!(s.message.unwrap().contains("`codex` wasn't found"));

        let mut bad = no_codex.clone();
        bad.bad_command = Some("/opt/nope/codex".into());
        let s = status(&bad, false);
        assert!(s.actions.is_empty() && s.sign_in.is_none());
        let message = s.message.unwrap();
        assert!(message.contains("/opt/nope/codex"), "{message}");
        assert!(message.contains("Codex command"), "{message}");

        let mut old = found();
        old.node.as_mut().unwrap().version = Some((18, 0, 0));
        let s = status(&old, false);
        assert!(s.actions.is_empty());
        assert!(s.message.unwrap().contains("found v18.0.0"));

        let mut no_npm = found();
        no_npm.npm = None;
        let s = status(&no_npm, false);
        assert!(s.actions.is_empty());
        assert!(s.message.unwrap().contains("npm wasn't found"));
    }
}
