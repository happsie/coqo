// SPDX-License-Identifier: Apache-2.0

//! `prs/walkthrough` and `prs/importWalkthrough`: a change request's code
//! walkthrough (PLAN §7.6 and §7.8, issue #109, ADR 0020 "PR
//! walkthroughs").
//!
//! A change request (a GitHub pull request) has a walkthrough when one of
//! these is true:
//!
//! - **Stored:** a walkthrough was published in Coqo for it. A walkthrough
//!   an agent publishes in the change request's local worktree (#108) is
//!   linked to it ([`WalkthroughPr`](super::walkthroughs::WalkthroughPr) on
//!   the walkthrough), with the head commit it was made for.
//! - **Committed:** the change request adds or changes a file under
//!   `.coqo/walkthroughs/` (a teammate's committed walkthrough, ADR 0020).
//!   It is found through the host's file list and read at the head, with no
//!   checkout.
//! - **Attached:** the change request has a Coqo comment with a walkthrough
//!   embedded (the author opted in to `walkthroughs.storage = "pr"`). It is
//!   found through the conversation, and validated like a published one.
//!
//! # For the UI
//!
//! 1. [`FindWalkthrough`] (`prs/walkthrough`): which one, if any, and the
//!    change request's head now. A stored walkthrough made for an older
//!    head is `outdated`: show it with a notice, its anchors re-resolved
//!    against the files as they are (drifted ones are flagged by the
//!    player).
//! 2. A stored one plays in its workspace (`walkthroughs/get`).
//! 3. A committed or attached one needs the code to play: check the change request out
//!    (`prs/checkout`, reason `walkthrough`), then [`ImportWalkthrough`]
//!    stores it in that worktree's workspace, linked to the change request,
//!    and returns its id.
//! 4. Neither: generate one. Check out, start an agent session in the
//!    worktree with the walkthrough skill (scope `pr`: the merge base to the
//!    head), and play it when `walkthroughs/changes` says it was published.
//!
//! **Access:** both routes take the daemon token.

use serde::{Deserialize, Serialize};

use super::inbox::ChangeRef;
use super::prs::PrParams;
use super::walkthroughs::WalkthroughId;
use super::workspace::WorkspaceId;
use crate::method::Method;

/// The folder committed walkthroughs are in, as a path prefix.
pub const COMMITTED_PREFIX: &str = ".coqo/walkthroughs/";
/// The most committed walkthrough files read when looking for one.
pub const MAX_COMMITTED_READS: usize = 5;

/// A change request's walkthrough, if it has one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrWalkthrough {
    /// None: offer to generate one.
    None,
    /// Published in Coqo for this change request.
    #[serde(rename_all = "camelCase")]
    Stored {
        /// The walkthrough (`walkthroughs/get`).
        id: WalkthroughId,
        /// The workspace it plays in: the change request's worktree.
        workspace: WorkspaceId,
        /// The head commit it was made for.
        head_sha: String,
        /// The change request has a newer head than that.
        #[serde(default)]
        outdated: bool,
    },
    /// Committed in the change request, at its head.
    #[serde(rename_all = "camelCase")]
    Committed {
        /// The file, `.coqo/walkthroughs/<id>.json`.
        path: String,
        /// The head commit it was read at.
        head_sha: String,
        /// Its title.
        title: String,
        /// How many steps it has.
        steps: u32,
    },
    /// Attached to the change request as a comment (ADR 0020 "Attached to
    /// the PR"): the `Walkthrough` is embedded in it.
    #[serde(rename_all = "camelCase")]
    Attached {
        /// The comment's web page; pass it as the `path` of
        /// [`ImportWalkthrough`].
        comment_url: String,
        /// The head commit it was made for.
        head_sha: String,
        /// Its title.
        title: String,
        /// How many steps it has.
        steps: u32,
        /// The change request has a newer head than that.
        #[serde(default)]
        outdated: bool,
    },
}

/// Result of [`FindWalkthrough`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FindResult {
    /// The change request's head commit now, from its host.
    pub head_sha: String,
    /// The merge base of its diff, from its host.
    pub merge_base: String,
    /// Its walkthrough.
    pub walkthrough: PrWalkthrough,
}

/// Params of [`ImportWalkthrough`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ImportParams {
    /// The change request.
    pub id: ChangeRef,
    /// The committed file, as [`PrWalkthrough::Committed`] named it, or the
    /// comment's URL, as [`PrWalkthrough::Attached`] named it.
    pub path: String,
}

/// Result of [`ImportWalkthrough`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ImportResult {
    /// The stored walkthrough.
    pub id: WalkthroughId,
    /// The workspace it plays in: the change request's worktree.
    pub workspace: WorkspaceId,
}

/// `prs/walkthrough`: a change request's walkthrough, stored or committed.
/// One details request to the host (for the head), plus, when nothing is
/// stored, its file list and at most [`MAX_COMMITTED_READS`] committed
/// walkthrough files.
#[derive(Debug)]
pub enum FindWalkthrough {}
impl Method for FindWalkthrough {
    const NAME: &'static str = "prs/walkthrough";
    type Params = PrParams;
    type Result = FindResult;
}

/// `prs/importWalkthrough`: store a walkthrough committed in a change
/// request, read at its head, in its local worktree's workspace and linked
/// to it, with its scope the change request's diff (merge base to head) and
/// its coverage checked again for that diff. Fails with
/// [`PR_NO_WORKTREE`](super::codes::PR_NO_WORKTREE) before `prs/checkout`,
/// and with [`INVALID_WALKTHROUGH`](super::codes::INVALID_WALKTHROUGH) when
/// the file is not a walkthrough. Importing again updates the same one.
#[derive(Debug)]
pub enum ImportWalkthrough {}
impl Method for ImportWalkthrough {
    const NAME: &'static str = "prs/importWalkthrough";
    type Params = ImportParams;
    type Result = ImportResult;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_wire_shapes() {
        assert_eq!(
            serde_json::to_value(PrWalkthrough::None).unwrap(),
            json!({"kind": "none"})
        );
        let stored = PrWalkthrough::Stored {
            id: WalkthroughId("w-1".into()),
            workspace: WorkspaceId("ws".into()),
            head_sha: "abc".into(),
            outdated: true,
        };
        assert_eq!(
            serde_json::to_value(&stored).unwrap(),
            json!({"kind": "stored", "id": "w-1", "workspace": "ws", "headSha": "abc", "outdated": true})
        );
        let committed: PrWalkthrough = serde_json::from_value(json!({
            "kind": "committed", "path": ".coqo/walkthroughs/w.json", "headSha": "abc",
            "title": "T", "steps": 3
        }))
        .unwrap();
        assert!(matches!(
            committed,
            PrWalkthrough::Committed { steps: 3, .. }
        ));
    }
}
