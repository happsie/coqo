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

use std::sync::Arc;

use coqo_protocol::ErrorObject;
use futures_util::future::BoxFuture;
use serde_json::Value;

use super::ModLaunch;
use super::conn::{ModConn, ModHandler};
use super::views::ViewRouter;

/// Sends views' messages to the [`ViewRouter`] and the rest to the API.
#[derive(Debug)]
pub struct ModDispatch {
    views: Arc<ViewRouter>,
    api: Arc<dyn ModHandler>,
}

impl ModDispatch {
    /// `views` gets the views' part; `api` requests, `methods` and the
    /// other notifications.
    pub fn new(views: Arc<ViewRouter>, api: Arc<dyn ModHandler>) -> Self {
        Self { views, api }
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
    }

    fn disconnected(&self, conn: &Arc<ModConn>) {
        self.views.disconnected(conn);
        self.api.disconnected(conn);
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
        } else {
            self.api.notification(conn, method, params);
        }
    }
}
