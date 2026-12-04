// SPDX-License-Identifier: Apache-2.0

//! Request hooks (ADR 0042, "the seam #83 adds"): code that wraps the
//! manager's navigation routes for a set of servers, and follows their
//! instances' lifecycle.
//!
//! A hook sees a route's answer after the fan-out to every server of the
//! file and the merge, in Coqo coordinates ([`Location`](coqo_protocol::methods::lsp::Location),
//! with `Target::Virtual { binary_name, archive }` as the join key), and
//! returns the answer the caller gets. Through the manager it may ask other
//! servers of the same workspace ([`LspManager::nav_raw`],
//! [`LspManager::document_symbols`], [`LspManager::server_symbols`]): those
//! calls never run hooks, so a hook cannot loop.
//!
//! - **Routes:** definition, declaration, type definition, implementation
//!   and references ([`NavRoute`]).
//! - **Lifecycle:** [`RequestHook::ready`] when an instance's ready signal
//!   arrives, and [`RequestHook::saved`] when a mirrored document is saved.
//! - Hooks are an ordered list on [`ManagerConfig::hooks`](crate::ManagerConfig::hooks),
//!   [`builtin`] by default. With none, routes behave as without them.
//!
//! Mixed Java and Kotlin ([`crate::lang::jvm`], #83) is the one built in:
//! it maps JDT LS's class-file results back to Kotlin source, and adds what
//! each server can't see of the other language.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use coqo_protocol::methods::lsp::{NavResult, Pos};

use crate::manager::{DocRef, LspManager};

/// A hook's answer, borrowing the request.
pub type HookFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A navigation route a hook wraps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavRoute {
    /// `lsp/definition`.
    Definition,
    /// `lsp/declaration`.
    Declaration,
    /// `lsp/typeDefinition`.
    TypeDefinition,
    /// `lsp/implementation`.
    Implementation,
    /// `lsp/references`.
    References {
        /// Whether the declaration itself is one of them.
        include_declaration: bool,
    },
}

/// Middleware around the manager's navigation routes, and a follower of its
/// instances (see the module docs).
pub trait RequestHook: Send + Sync + std::fmt::Debug + 'static {
    /// The answer to `route` at `at` in `doc`, given the servers' merged
    /// `result`. The default returns it unchanged.
    fn after<'a>(
        &'a self,
        mgr: &'a Arc<LspManager>,
        route: NavRoute,
        doc: &'a DocRef,
        at: Pos,
        result: NavResult,
    ) -> HookFuture<'a, NavResult> {
        let _ = (mgr, route, doc, at);
        Box::pin(async move { result })
    }

    /// `server`'s instance for project `root` of `workspace` is about to
    /// start its process (a start, not a restart after a crash). Called on a
    /// blocking thread before the process starts, so blocking work is fine:
    /// what the server reads when it starts can be put right here (#819).
    fn starting(&self, workspace: &str, server: &str, root: &Path) {
        let _ = (workspace, server, root);
    }

    /// `server`'s instance for project `root` of `workspace` said it is
    /// ready (its [`ReadySignal`](crate::registry::ReadySignal)). Called on
    /// the manager's event task: start long work on a task of its own.
    fn ready(&self, mgr: &Arc<LspManager>, workspace: &str, server: &str, root: &Path) {
        let _ = (mgr, workspace, server, root);
    }

    /// A mirrored document of `workspace` was saved. Called on the caller's
    /// task: start long work on a task of its own.
    fn saved(&self, mgr: &Arc<LspManager>, workspace: &str, path: &Path) {
        let _ = (mgr, workspace, path);
    }
}

/// The hooks Coqo runs by default: mixed Java and Kotlin (#83).
pub fn builtin() -> Vec<Arc<dyn RequestHook>> {
    vec![Arc::new(crate::lang::jvm::Mixed::default())]
}
