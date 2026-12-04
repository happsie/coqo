// SPDX-License-Identifier: Apache-2.0

//! `themes/*`: what the UI's themes need from the daemon (#813).
//!
//! Theme files live in the UI's config folder and the UI reads and writes
//! them itself (ADR 0053). The daemon only fetches one shared on the web,
//! with its HTTPS client, so the UI needs no network stack of its own.
//!
//! - [`Download`] (`themes/download`): fetch a theme file's text.

use serde::{Deserialize, Serialize};

use crate::method::Method;

/// The largest theme file `themes/download` reads.
pub const DOWNLOAD_LIMIT: usize = 256 * 1024;

/// `themes/download`: `GET` an `https` URL (following redirects to `https`
/// only) and answer its body as text: at most [`DOWNLOAD_LIMIT`] bytes of
/// UTF-8. It doesn't check that the text is a theme; the UI does. Fails
/// with [`THEME_DOWNLOAD_FAILED`](super::codes::THEME_DOWNLOAD_FAILED).
#[derive(Debug)]
pub enum Download {}
impl Method for Download {
    const NAME: &'static str = "themes/download";
    type Params = DownloadParams;
    type Result = DownloadResult;
}

/// Params of `themes/download`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DownloadParams {
    /// The file's URL: `https` only.
    pub url: String,
}

/// Result of `themes/download`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DownloadResult {
    /// The file's text.
    pub text: String,
}
