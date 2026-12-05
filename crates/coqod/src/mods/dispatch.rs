// SPDX-License-Identifier: Apache-2.0

//! The host's one [`ModHandler`]: [`ModDispatch`] hands each part of what a
//! mod sends to whoever owns it.
//!
//! - **Views** ([`ViewRouter`], #927): `view/render`, the view tree
//!   `primitives`, and every process connecting and going (to open views
//!   again after a restart).
//! - **The API** (#928): requests (the allowlisted methods), the `methods`
//!   list, and every other notification. It hears `connected` and
//!   `disconnected` too.
//! - **Tools and status items** (#934): [`ModTools`] offers a process's
//!   tools to agents from `connected` to `disconnected`; [`StatusItems`]
//!   gets `status/set` and clears a mod's items on `disconnected`.

use std::sync::Arc;

use coqo_protocol::ErrorObject;
use futures_util::future::BoxFuture;
use serde_json::Value;

use super::ModLaunch;
use super::conn::{ModConn, ModHandler};
use super::status::StatusItems;
use super::tools::ModTools;
use super::views::ViewRouter;

/// Sends views' messages to the [`ViewRouter`], `status/set` to the
/// [`StatusItems`], and the rest to the API.
#[derive(Debug)]
pub struct ModDispatch {
    views: Arc<ViewRouter>,
    api: Arc<dyn ModHandler>,
    tools: Option<Arc<ModTools>>,
    status: Option<Arc<StatusItems>>,
}

impl ModDispatch {
    /// `views` gets the views' part; `api` requests, `methods` and the
    /// other notifications.
    pub fn new(views: Arc<ViewRouter>, api: Arc<dyn ModHandler>) -> Self {
        Self {
            views,
            api,
            tools: None,
            status: None,
        }
    }

    /// Offer each running process's tools to agents through `tools`.
    #[must_use]
    pub fn with_tools(mut self, tools: Arc<ModTools>) -> Self {
        self.tools = Some(tools);
        self
    }

    /// Keep mods' status items in `status`.
    #[must_use]
    pub fn with_status(mut self, status: Arc<StatusItems>) -> Self {
        self.status = Some(status);
        self
    }
}

impl ModHandler for ModDispatch {
    fn methods(&self, launch: &ModLaunch) -> Vec<String> {
        self.api.methods(launch)
    }

    fn primitives(&self) -> Vec<String> {
        self.views.primitives()
    }

    fn connected(&self, conn: &Arc<ModConn>) {
        self.views.connected(conn);
        self.api.connected(conn);
        if let Some(tools) = &self.tools {
            tools.connected(conn);
        }
    }

    fn disconnected(&self, conn: &Arc<ModConn>) {
        self.views.disconnected(conn);
        self.api.disconnected(conn);
        if let Some(tools) = &self.tools {
            tools.disconnected(conn);
        }
        if let Some(status) = &self.status {
            status.disconnected(conn);
        }
    }

    fn request(
        &self,
        conn: &Arc<ModConn>,
        method: String,
        params: Option<Value>,
    ) -> BoxFuture<'static, Result<Value, ErrorObject>> {
        self.api.request(conn, method, params)
    }

    fn notification(&self, conn: &Arc<ModConn>, method: String, params: Option<Value>) {
        if ViewRouter::handles(&method) {
            self.views.notification(conn, method, params);
        } else if let Some(status) = self
            .status
            .as_ref()
            .filter(|_| StatusItems::handles(&method))
        {
            status.notification(conn, method, params);
        } else {
            self.api.notification(conn, method, params);
        }
    }
}
