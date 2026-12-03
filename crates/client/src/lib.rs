// SPDX-License-Identifier: Apache-2.0

//! `coqo-client`: how the UI, the `coqo` CLI and `coqod mcp` reach the
//! daemon (PLAN §4.3).
//!
//! - [`DaemonPaths`]: the per-user runtime directory, socket, lock and
//!   token file.
//! - [`RuntimeDir`]: that directory, verified to be the user's own and
//!   closed to everyone else.
//! - [`connect`]: attach to a running daemon. It checks the directory and
//!   the daemon's uid, and sends the daemon's session token.
//! - [`connect_or_spawn`]: attach, or start `coqod` detached and attach
//!   once its socket is up.
//!
//! This crate depends only on `coqo-protocol`, so clients never pull in the
//! daemon. `coqod` uses it too, so both sides agree on the paths.
//!
//! ```no_run
//! # async fn demo() -> Result<(), coqo_client::ConnectError> {
//! use coqo_client::{ConnectOptions, DaemonPaths, connect_or_spawn};
//! use coqo_protocol::{ClientConfig, daemon};
//!
//! let paths = DaemonPaths::from_env()?;
//! let options = ConnectOptions::new(ClientConfig::new("coqo-ui", "0.1.0"));
//! let conn = connect_or_spawn(&paths, &options).await?;
//! let status = conn.client.request::<daemon::Status>(()).await?;
//! println!("coqod {} (pid {}), spawned: {}", status.version, status.pid, conn.spawned);
//! # Ok(())
//! # }
//! ```

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

mod connect;
mod paths;
mod runtime_dir;

pub use connect::{
    ConnectError, ConnectOptions, Connection, DETACHED_FLAG, EXIT_ALREADY_RUNNING, SpawnOptions,
    connect, connect_or_spawn,
};
pub use paths::{
    CONFIG_DIR_ENV, DAEMON_BIN_ENV, DATA_DIR_ENV, DaemonPaths, LOCK_FILE, LOG_DIR, LOG_FILE,
    NoRuntimeDir, RUNTIME_DIR_ENV, SESSION_TOKEN_ENV, SOCKET_FILE, STDERR_FILE,
    STDERR_PREVIOUS_FILE, TOKEN_FILE, config_dir, data_dir, default_data_dir, stderr_prefix,
};
pub use runtime_dir::{RuntimeDir, RuntimeDirError, current_uid};
