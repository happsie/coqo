// SPDX-License-Identifier: Apache-2.0

//! `scratch/*`: scratch files (#673), untitled note tabs kept by the daemon.
//!
//! A scratch file is text the user types into an untitled tab ("Scratch 1")
//! without saving it anywhere. The daemon keeps it in the workspace's own
//! database (`workspaces/<id>/workspace.db`, Coqo's data directory), never
//! in the repository, so it survives restarts of the UI and of `coqod`
//! until the user closes its tab (`scratch/delete`) or saves it as a file
//! (`scratch/saveAs`).
//!
//! The UI owns a scratch file's text: it picks the id, edits the text in its
//! tab and writes the whole text back after a pause in typing
//! (`scratch/put`). One tab edits a scratch file at a time, so there is no
//! merging. Scratch files are not buffers: agents never see them, and they
//! are not in the file tree or git status until saved.
//!
//! Every route takes the **daemon token** only.
//!
//! - [`Get`] (`scratch/get`): a scratch file's title, text and language.
//! - [`Put`] (`scratch/put`): create or replace one.
//! - [`Delete`] (`scratch/delete`): forget one (its tab was closed).
//! - [`SaveAs`] (`scratch/saveAs`): write one into the workspace as a new
//!   file, then forget it.
//!
//! Errors: [`NOT_FOUND`](super::codes::NOT_FOUND) for an unknown scratch
//! file, [`UNKNOWN_WORKSPACE`](super::codes::UNKNOWN_WORKSPACE), invalid
//! params for a bad id or text over [`MAX_TEXT_BYTES`], and `fs/create`'s
//! errors from `scratch/saveAs` (such as
//! [`ALREADY_EXISTS`](super::codes::ALREADY_EXISTS)).

use serde::{Deserialize, Serialize};

use super::workspace::{RootId, WorkspaceId};
use crate::method::Method;

/// The largest scratch text the daemon keeps, in UTF-8 bytes: what the
/// editor opens ([`DEFAULT_READ_LIMIT`](super::fs::DEFAULT_READ_LIMIT)).
pub const MAX_TEXT_BYTES: usize = super::fs::DEFAULT_READ_LIMIT as usize;
/// The longest id, in bytes.
pub const MAX_ID_BYTES: usize = 64;

/// Whether `id` is a valid [`ScratchId`]: 1 to [`MAX_ID_BYTES`] ASCII
/// letters, digits, `-` and `_`.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `scratch/get`: a scratch file of a workspace.
#[derive(Debug)]
pub enum Get {}
impl Method for Get {
    const NAME: &'static str = "scratch/get";
    type Params = ScratchParams;
    type Result = ScratchFile;
}

/// `scratch/put`: create a scratch file, or replace its title, text and
/// language.
#[derive(Debug)]
pub enum Put {}
impl Method for Put {
    const NAME: &'static str = "scratch/put";
    type Params = PutScratchParams;
    type Result = ();
}

/// `scratch/delete`: forget a scratch file.
#[derive(Debug)]
pub enum Delete {}
impl Method for Delete {
    const NAME: &'static str = "scratch/delete";
    type Params = ScratchParams;
    type Result = ScratchDeleted;
}

/// `scratch/saveAs`: write `text` to a new file in the workspace (as
/// `fs/create` makes it: missing folders too, never over an existing
/// entry), then forget the scratch file.
#[derive(Debug)]
pub enum SaveAs {}
impl Method for SaveAs {
    const NAME: &'static str = "scratch/saveAs";
    type Params = SaveScratchParams;
    type Result = SavedScratch;
}

/// A scratch file's id, chosen by the client that makes it: 1 to
/// [`MAX_ID_BYTES`] ASCII letters, digits, `-` and `_` ([`is_valid_id`]).
/// Unique within its workspace.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ScratchId(pub String);

impl std::fmt::Display for ScratchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Params of `scratch/get` and `scratch/delete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ScratchParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The scratch file.
    pub id: ScratchId,
}

/// A scratch file, as `scratch/get` returns it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ScratchFile {
    /// Its id.
    pub id: ScratchId,
    /// The tab's title, such as "Scratch 2".
    pub title: String,
    /// The text.
    pub text: String,
    /// The language it is highlighted as (a `coqo-syntax` language id such
    /// as `rust`); `None` for plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// When it was last written, in milliseconds since the Unix epoch.
    pub updated_at_ms: u64,
}

/// Params of `scratch/put`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PutScratchParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The scratch file: made if the workspace has none with this id.
    pub id: ScratchId,
    /// The tab's title, such as "Scratch 2".
    pub title: String,
    /// The whole text, at most [`MAX_TEXT_BYTES`].
    pub text: String,
    /// The language it is highlighted as; `None` for plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Result of `scratch/delete`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ScratchDeleted {
    /// Whether there was such a scratch file.
    pub deleted: bool,
}

/// Params of `scratch/saveAs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SaveScratchParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The scratch file to forget once the file is written. Need not have
    /// been put.
    pub id: ScratchId,
    /// The root the path is relative to.
    pub root: RootId,
    /// `/`-separated path of the new file, relative to the root.
    pub path: String,
    /// What to write: the tab's current text, at most [`MAX_TEXT_BYTES`].
    pub text: String,
}

/// Result of `scratch/saveAs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SavedScratch {
    /// The new file's path relative to the root, normalised.
    pub path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_short_and_plain() {
        assert!(is_valid_id("s-1a2b_3"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("../x"));
        assert!(!is_valid_id("a b"));
        assert!(!is_valid_id(&"a".repeat(MAX_ID_BYTES + 1)));
    }

    #[test]
    fn a_scratch_file_is_camel_case_and_plain_text_omits_the_language() {
        let file = ScratchFile {
            id: ScratchId("s1".into()),
            title: "Scratch 1".into(),
            text: "notes".into(),
            language: None,
            updated_at_ms: 5,
        };
        let json = serde_json::to_value(&file).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"id": "s1", "title": "Scratch 1", "text": "notes", "updatedAtMs": 5})
        );
    }
}
