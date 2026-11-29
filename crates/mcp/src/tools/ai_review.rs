// SPDX-License-Identifier: Apache-2.0

//! `propose_review_comments`: an agent reviewing a pull request in Coqo
//! hands its findings to the user as **drafts** (`prs/proposeDrafts`, issue
//! #110).
//!
//! Coqo's PR view starts a session in the pull request's local worktree and
//! asks it to run the user's review skill and report every finding through
//! this tool. The daemon checks each anchor against the pull request's diff
//! and keeps the drafts; the user accepts, edits or discards each one, and
//! nothing reaches the code host until they submit their review. A core
//! tool because the drafts live in the daemon and no harness has them
//! (ADR 0014).

use coqo_protocol::methods::ai_review::{
    self as arm, DraftInput, DraftSeverity, MAX_DRAFTS_PER_CALL, MAX_TITLE, PROPOSE_TOOL,
    ProposeParams,
};
use coqo_protocol::methods::threads::{MAX_COMMENT, ThreadLines, ThreadSide};
use serde_json::{Map, Value, json};

use super::{locate, opt_str, opt_u64, workspace};
use crate::registry::{BoxFuture, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// `propose_review_comments`.
#[derive(Debug)]
pub struct ProposeReviewCommentsTool;

fn finding(i: usize, v: &Value) -> Result<DraftInput, ToolError> {
    let bad = |what: &str| ToolError::InvalidArguments(format!("comments[{i}]: {what}"));
    let o = v.as_object().ok_or_else(|| bad("not an object"))?;
    let path = opt_str(o, "path").ok_or_else(|| bad("`path` is required"))?;
    let side = match opt_str(o, "side") {
        None | Some("new") => ThreadSide::New,
        Some("old") => ThreadSide::Old,
        Some(other) => return Err(bad(&format!("`side` is `new` or `old`, not `{other}`"))),
    };
    let start = opt_u64(o, "start_line");
    let end = opt_u64(o, "end_line");
    let lines = match (start, end) {
        (None, None) => None,
        (Some(s), e) => {
            let s = u32::try_from(s).map_err(|_| bad("`start_line` is too large"))?;
            let e = match e {
                Some(e) => u32::try_from(e).map_err(|_| bad("`end_line` is too large"))?,
                None => s,
            };
            Some(ThreadLines { start: s, end: e })
        }
        (None, Some(_)) => return Err(bad("`end_line` needs `start_line`")),
    };
    let severity = match opt_str(o, "severity") {
        None => DraftSeverity::default(),
        Some(s) => DraftSeverity::parse(s).ok_or_else(|| bad("unknown `severity`"))?,
    };
    Ok(DraftInput {
        path: path.to_owned(),
        side,
        lines,
        title: opt_str(o, "title")
            .ok_or_else(|| bad("`title` is required"))?
            .to_owned(),
        body: opt_str(o, "body")
            .ok_or_else(|| bad("`body` is required"))?
            .to_owned(),
        suggestion: opt_str(o, "suggestion").map(str::to_owned),
        severity,
    })
}

impl Tool for ProposeReviewCommentsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            PROPOSE_TOOL,
            "Use it only when Coqo asks you to review a pull request in its local worktree. \
             Report every finding of your review through this tool, as review comments anchored \
             to the pull request's diff, instead of listing them in chat. They are DRAFTS: the \
             user reads each one in Coqo's PR view and adds it to their review, edits it or \
             discards it, and nothing is posted to the code host unless they submit their \
             review. Do not post anything yourself (no gh, no API calls) and do not edit files. \
             Anchor each comment to lines of one hunk of the diff (`side: new` for the head, \
             the default; `old` for removed lines of the base), or omit the lines for the whole \
             file. Comments that do not fit the diff come back with why: fix and resend only \
             those.",
        )
        .with_title("Propose review comments (drafts)")
        .with_schema(json!({
            "type": "object",
            "properties": {
                "comments": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_DRAFTS_PER_CALL,
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "minLength": 1,
                                "description": "The file, relative to the repository root (or absolute inside it), at the pull request's head; a renamed file's old path with side old.",
                            },
                            "side": {
                                "type": "string",
                                "enum": ["new", "old"],
                                "description": "new (default): lines of the head; old: removed lines of the base.",
                            },
                            "start_line": {
                                "type": "integer",
                                "minimum": 1,
                                "description": "First line, 1-based, on that side. Omit both lines for a comment on the whole file.",
                            },
                            "end_line": {
                                "type": "integer",
                                "minimum": 1,
                                "description": "Last line, inclusive (default: start_line). In the same hunk as start_line.",
                            },
                            "title": {
                                "type": "string",
                                "minLength": 1,
                                "maxLength": MAX_TITLE,
                                "description": "The finding in a few words, as a sentence: \"Blocking call without a timeout.\"",
                            },
                            "body": {
                                "type": "string",
                                "minLength": 1,
                                "maxLength": MAX_COMMENT,
                                "description": "What is wrong, why it matters and what to do, in markdown, written to the pull request's author.",
                            },
                            "suggestion": {
                                "type": "string",
                                "description": "Optional: the exact replacement for the lines (side new only), when there is a concrete fix.",
                            },
                            "severity": {
                                "type": "string",
                                "enum": ["blocking", "important", "suggestion", "nit"],
                                "description": "How much it matters (default suggestion). blocking: must change before merging.",
                            },
                        },
                        "required": ["path", "title", "body"],
                        "additionalProperties": false,
                    },
                },
            },
            "required": ["comments"],
            "additionalProperties": false,
        }))
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let list = args
                .get("comments")
                .and_then(Value::as_array)
                .ok_or_else(|| ToolError::InvalidArguments("`comments` is required".into()))?;
            let mut drafts = list
                .iter()
                .enumerate()
                .map(|(i, v)| finding(i, v))
                .collect::<Result<Vec<_>, _>>()?;
            // Absolute paths inside the worktree become relative to its root.
            if drafts
                .iter()
                .any(|d| std::path::Path::new(&d.path).is_absolute())
            {
                let ws = workspace(cx).await?;
                for d in &mut drafts {
                    if std::path::Path::new(&d.path).is_absolute() {
                        d.path = locate(&ws, &d.path, None)?.1;
                    }
                }
            }
            let r = cx
                .daemon()
                .request::<arm::Propose>(ProposeParams {
                    workspace: cx.workspace().clone(),
                    session: coqo_protocol::methods::agents::SessionId(cx.session().to_owned()),
                    drafts,
                })
                .await?;
            let mut text = match r.added.len() {
                0 => "No comment was kept.".to_owned(),
                1 => "Kept 1 draft comment for the user to review in Coqo's PR view.".to_owned(),
                n => format!("Kept {n} draft comments for the user to review in Coqo's PR view."),
            };
            if !r.added.is_empty() {
                text.push_str(" Nothing is posted: the user accepts, edits or discards each one.");
            }
            if !r.rejected.is_empty() {
                text.push_str(&format!(
                    " Not kept ({}), fix and resend only these:",
                    r.rejected.len()
                ));
                for x in &r.rejected {
                    text.push_str(&format!("\n- comments[{}]: {}", x.index, x.reason));
                }
            }
            let mut output = ToolOutput::json(json!({
                "kept": r.added.iter().map(|d| d.id).collect::<Vec<_>>(),
                "rejected": r.rejected.iter().map(|x| json!({ "index": x.index, "reason": x.reason })).collect::<Vec<_>>(),
                "pull_request": format!("{}/{}#{}", r.change.repo.owner, r.change.repo.name, r.change.number),
                "head": r.head_sha,
                "message": text,
            }));
            output.text = text;
            if r.added.is_empty() {
                return Err(ToolError::Failed(output.text));
            }
            Ok(output)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(o) => o,
            _ => unreachable!(),
        }
    }

    #[test]
    fn the_schema_checks_the_arguments() {
        let schema = ProposeReviewCommentsTool.definition().input_schema;
        let one = json!({ "path": "src/a.rs", "title": "Off by one.", "body": "The loop skips the last item." });
        for bad in [
            json!({}),
            json!({ "comments": [] }),
            json!({ "comments": [{ "path": "src/a.rs", "title": "x" }] }),
            json!({ "comments": [{ "path": "src/a.rs", "title": "x", "body": "y", "start_line": 0 }] }),
            json!({ "comments": [{ "path": "src/a.rs", "title": "x", "body": "y", "side": "left" }] }),
            json!({ "comments": [{ "path": "src/a.rs", "title": "x", "body": "y", "severity": "high" }] }),
            json!({ "comments": [one.clone()], "post": true }),
        ] {
            assert!(
                crate::schema::validate_arguments(&schema, &args(bad.clone())).is_err(),
                "{bad}"
            );
        }
        let ok = args(json!({ "comments": [one, {
            "path": "src/a.rs", "side": "new", "start_line": 3, "end_line": 4,
            "title": "Blocking call.", "body": "Add a timeout.", "suggestion": "x(timeout)",
            "severity": "blocking",
        }] }));
        assert!(crate::schema::validate_arguments(&schema, &ok).is_ok());
    }

    #[test]
    fn a_finding_reads_its_lines_side_and_severity() {
        let d = finding(
            0,
            &json!({ "path": "a.rs", "start_line": 7, "title": "T", "body": "B", "side": "old", "severity": "nit" }),
        )
        .unwrap();
        assert_eq!(d.lines, Some(ThreadLines { start: 7, end: 7 }));
        assert_eq!(d.side, ThreadSide::Old);
        assert_eq!(d.severity, DraftSeverity::Nit);
        let file = finding(0, &json!({ "path": "a.rs", "title": "T", "body": "B" })).unwrap();
        assert_eq!((file.lines, file.side), (None, ThreadSide::New));
        assert_eq!(file.severity, DraftSeverity::Suggestion);
        assert!(
            finding(
                0,
                &json!({ "path": "a.rs", "end_line": 3, "title": "T", "body": "B" })
            )
            .is_err()
        );
    }

    #[test]
    fn the_description_says_they_are_drafts_the_user_reviews() {
        let d = ProposeReviewCommentsTool.definition();
        for words in [
            "DRAFTS",
            "nothing is posted",
            "Do not post anything yourself",
        ] {
            assert!(d.description.contains(words), "{words}: {}", d.description);
        }
    }
}
