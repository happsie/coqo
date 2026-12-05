// SPDX-License-Identifier: Apache-2.0

//! An agent-drafted pull request title and description (#756, ADR 0024
//! "Pull requests").
//!
//! The Git pane's "Create pull request" form asks the same short-lived,
//! no-tools session as the commit message's ([`super::draft`]) for a title
//! and a description of the branch: its commits since the merge base with
//! the base (`git/log` with `hide`), with their whole messages, the files
//! it changes and the capped diff `merge base → HEAD`. How they should be
//! written is the user's `git.pr_description_prompt`; the reply's shape
//! (title, blank line, Markdown) is fixed, so it can be split.

use coqo_protocol::methods::git::{self as gm, ChangedFile, DiffSide};
use coqo_ui::gpui::AsyncApp;

use super::draft::{DraftRequest, call, capped, collect_diffs, push_changes};

/// The draft session's title.
pub const SESSION_TITLE: &str = "Pull request description";

/// `git.pr_description_prompt`: how the agent writes a pull request's title
/// and description.
pub const PROMPT_SETTING: &str = "git.pr_description_prompt";

/// The built-in guidance: what a blank `git.pr_description_prompt` means.
pub use coqo_protocol::methods::settings::DEFAULT_PR_DESCRIPTION_PROMPT as DEFAULT_INSTRUCTIONS;

/// How many of the branch's commits are listed at most.
const MAX_COMMITS: u32 = 50;
/// How many of them are given with their whole message.
const MAX_FULL_MESSAGES: usize = 20;
/// How much of one commit message is given at most.
const MAX_MESSAGE_CHARS: usize = 2_000;

/// What a pull request draft is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrSpec {
    /// The branch it merges into (`main`).
    pub base: String,
    /// The merge base of the base and `HEAD`: the diff is against it.
    pub merge_base: String,
    /// The user's instructions (`git.pr_description_prompt`); blank for the
    /// built-in ones.
    pub instructions: String,
}

/// One of the branch's commits, as the prompt gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchCommit {
    /// The first line.
    pub summary: String,
    /// The rest of the message, when it was read; empty otherwise.
    pub body: String,
}

/// The prompt for the branch `request.root` is on.
pub(super) async fn branch_prompt(
    request: &DraftRequest,
    spec: &PrSpec,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    let base = || DiffSide::Rev(spec.merge_base.clone());
    let head = || DiffSide::Rev("HEAD".into());
    let log = call::<gm::Log>(
        gm::LogParams {
            workspace: request.workspace.clone(),
            root: request.root,
            revs: vec!["HEAD".into()],
            hide: vec![spec.merge_base.clone()],
            skip: 0,
            limit: Some(MAX_COMMITS),
            path: None,
            lines: None,
            search: None,
        },
        cx,
    )
    .await
    .map_err(|e| format!("Couldn't read the branch's commits: {e}"))?;
    if log.commits.is_empty() {
        return Err(format!(
            "The branch has no commits that {} lacks",
            spec.base
        ));
    }
    let mut commits = Vec::new();
    for (ix, c) in log.commits.iter().enumerate() {
        let body = if ix < MAX_FULL_MESSAGES {
            call::<gm::CommitDetails>(
                gm::CommitDetailsParams {
                    workspace: request.workspace.clone(),
                    root: request.root,
                    rev: c.oid.clone(),
                },
                cx,
            )
            .await
            .map(|d| message_body(&d.message))
            .unwrap_or_default()
        } else {
            String::new()
        };
        commits.push(BranchCommit {
            summary: c.summary.clone(),
            body,
        });
    }
    // Oldest first: the order the work happened in.
    commits.reverse();
    let files = call::<gm::DiffFiles>(
        gm::DiffFilesParams {
            workspace: request.workspace.clone(),
            root: request.root,
            base: base(),
            head: head(),
        },
        cx,
    )
    .await
    .map_err(|e| format!("Couldn't read the branch's changes: {e}"))?
    .files;
    let diffs = collect_diffs(request, &files, base(), head(), cx).await;
    Ok(prompt(
        &spec.base,
        &spec.instructions,
        &commits,
        &files,
        &diffs,
    ))
}

/// A commit message without its first line, capped.
fn message_body(message: &str) -> String {
    let body = message.split_once('\n').map_or("", |(_, rest)| rest).trim();
    capped(body, MAX_MESSAGE_CHARS).trim_end().to_owned()
}

/// The words sent to the agent.
pub fn prompt(
    base: &str,
    instructions: &str,
    commits: &[BranchCommit],
    files: &[ChangedFile],
    diffs: &[String],
) -> String {
    let instructions = match instructions.trim() {
        "" => DEFAULT_INSTRUCTIONS,
        custom => custom,
    };
    let mut out = format!(
        "Write the title and the description of a pull request that merges the branch below \
         into `{base}`.\n\n\
         Reply with the title on the first line, then a blank line, then the description in \
         Markdown. Nothing else: no preamble, no \"Title:\" label, no code fence around the \
         reply.\n\n\
         {instructions}\n\n\
         Don't use any tools and don't change any files: everything you need is here.\n"
    );
    out.push_str(&format!(
        "\nThe branch's commits, oldest first ({}):\n",
        commits.len()
    ));
    for c in commits {
        out.push_str(&format!("- {}\n", c.summary));
        for line in c.body.lines() {
            if line.trim().is_empty() {
                out.push('\n');
            } else {
                out.push_str(&format!("  {line}\n"));
            }
        }
    }
    let diff_label = format!("The diff against `{base}`");
    push_changes(&mut out, "Changed files", &diff_label, files, diffs);
    out
}

/// The title and the description in an agent's reply (already out of a
/// fence or quotes): the first line, without a heading mark or a "Title:"
/// label, and the rest, without a "Description:" label.
pub fn split_reply(reply: &str) -> (String, String) {
    let reply = reply.trim();
    let (first, rest) = reply.split_once('\n').unwrap_or((reply, ""));
    let mut title = first.trim().trim_start_matches('#').trim();
    for label in ["Title:", "**Title:**", "title:"] {
        if let Some(t) = title.strip_prefix(label) {
            title = t.trim();
        }
    }
    let title = title.trim_matches('`').trim_matches('*').trim();
    let mut body = rest.trim();
    for label in ["Description:", "**Description:**", "description:"] {
        if let Some(b) = body.strip_prefix(label) {
            body = b.trim();
        }
    }
    (title.to_owned(), body.to_owned())
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::git::FileChange;

    use super::*;

    fn commit(summary: &str, body: &str) -> BranchCommit {
        BranchCommit {
            summary: summary.into(),
            body: body.into(),
        }
    }

    #[test]
    fn the_prompt_has_the_base_rules_commits_files_and_diff() {
        let files = vec![ChangedFile {
            orig_path: None,
            path: "src/price.rs".into(),
            change: FileChange::Modified,
            additions: 3,
            deletions: 1,
            binary: false,
        }];
        let text = prompt(
            "main",
            " ",
            &[
                commit("feat: loyalty discount", "Members get 5%.\n\nCloses #3."),
                commit("test: cover it", ""),
            ],
            &files,
            &["+let x = 5;".into()],
        );
        assert!(text.contains("into `main`"), "{text}");
        assert!(text.contains("title on the first line"), "{text}");
        assert!(text.contains(DEFAULT_INSTRUCTIONS), "{text}");
        assert!(text.contains("Don't use any tools"), "{text}");
        assert!(
            text.contains(
                "oldest first (2):\n- feat: loyalty discount\n  Members get 5%.\n\n  Closes #3.\n- test: cover it\n"
            ),
            "{text}"
        );
        assert!(text.contains("- src/price.rs (modified, +3 −1)"), "{text}");
        assert!(text.contains("```diff\n+let x = 5;\n```"), "{text}");
    }

    #[test]
    fn a_long_branch_is_listed_and_cut_like_a_commit() {
        let files: Vec<ChangedFile> = (0..201)
            .map(|i| ChangedFile {
                orig_path: None,
                path: format!("src/f{i:03}.rs"),
                change: FileChange::Added,
                additions: 1,
                deletions: 0,
                binary: false,
            })
            .collect();
        let text = prompt("main", "", &[], &files, &["+a".into()]);
        assert!(
            text.contains("\nChanged files (201, +201 −0):\n- src/f000.rs (added, +1 −0)\n"),
            "{text}"
        );
        assert!(text.contains("- src/f199.rs (added, +1 −0)\n- … and 1 more\n"));
        assert!(!text.contains("src/f200.rs"));
        assert!(text.contains(
            "\nThe diff against `main` (the first 1 files; the rest left out for length):\n\n\
             ```diff\n+a\n```\n"
        ));
    }

    #[test]
    fn custom_instructions_replace_the_default_and_the_reply_shape_stays() {
        let text = prompt("main", "Write it in Swedish.", &[], &[], &[]);
        assert!(text.contains("Write it in Swedish."));
        assert!(!text.contains(DEFAULT_INSTRUCTIONS));
        assert!(text.contains("title on the first line, then a blank line"));
        assert!(text.contains("Don't use any tools"));
    }

    #[test]
    fn a_reply_splits_into_title_and_body() {
        assert_eq!(
            split_reply("Add a loyalty discount\n\nMembers get **5%** off.\n\n- tested"),
            (
                "Add a loyalty discount".into(),
                "Members get **5%** off.\n\n- tested".into()
            )
        );
        assert_eq!(
            split_reply("Title: Add it\nDescription: Why.\n"),
            ("Add it".into(), "Why.".into())
        );
        assert_eq!(
            split_reply("# Add it\n\nWhy."),
            ("Add it".into(), "Why.".into())
        );
        assert_eq!(
            split_reply("Only a title"),
            ("Only a title".into(), "".into())
        );
    }

    #[test]
    fn a_message_body_drops_the_subject() {
        assert_eq!(message_body("feat: a\n\nWhy.\n\nMore."), "Why.\n\nMore.");
        assert_eq!(message_body("feat: a"), "");
    }
}
