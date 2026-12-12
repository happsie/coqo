// SPDX-License-Identifier: Apache-2.0

//! The comment's format: rendering, the embedded data round-tripping, links
//! per provider, and a tampered or malformed comment refused with a reason.
//! The posting flow is tested through the daemon in `pr_walkthrough::tests`.

use coqo_githost::ProviderKind;
use coqo_protocol::methods::walkthroughs::Walkthrough;
use serde_json::{Value, json};

use super::*;

fn anchor(path: &str, line: u32) -> Value {
    json!({
        "anchor": {
            "root": 1, "path": path,
            "range": { "start": { "line": line, "col": 0, "offset": 0 }, "end": { "line": line, "col": 10, "offset": 10 } },
            "textHash": "0", "text": "discount(units)"
        },
    })
}

fn doc() -> Value {
    json!({
        "id": "volume-discount-0a1b2c3d",
        "workspace": "ws-1",
        "title": "Volume discount",
        "summary": "Orders of 100 units or more are discounted.",
        "scope": { "kind": "pr", "root": 1, "base": "aaa", "head": "bbb", "baseCommit": "aaa", "headCommit": "bbb" },
        // Walkthroughs posted before acceptance criteria were removed
        // (#1259) carry them; they still parse.
        "acceptanceCriteria": [{ "id": "AC1", "text": "bulk orders are cheaper" }],
        "steps": [
            { "id": "price", "title": "The price", "kind": "entry_point",
              "anchors": [anchor("src/price.rs", 1)],
              "what": "Subtracts the discount.", "why": "One place.", "criteriaRefs": ["AC1"],
              "risks": [{ "severity": "high", "text": "Rounding." }] },
            { "id": "rule", "title": "The rule", "kind": "logic",
              "anchors": [anchor("src/price.rs", 4)],
              "what": "100 or more.", "why": "The issue.", "dependsOn": ["price"] }
        ],
        "createdBy": { "session": "s-1", "agent": "claude-code" },
        "createdAt": 5,
        "stepStates": { "price": "understood" }
    })
}

fn walkthrough() -> Walkthrough {
    serde_json::from_value(doc()).expect("a walkthrough")
}

fn links(kind: ProviderKind) -> Links {
    Links {
        kind,
        web_url: "https://github.com".into(),
        repo: "acme/app".into(),
        head_sha: "bbb".into(),
    }
}

#[test]
fn the_comment_starts_with_the_marker_and_is_collapsible() {
    let body = render(&walkthrough(), &links(ProviderKind::Github)).unwrap();
    assert!(
        body.starts_with("<!-- coqo-walkthrough:v1 id=volume-discount-0a1b2c3d -->\n<details>")
    );
    assert!(body.contains("<summary><b>Coqo walkthrough: Volume discount</b> · 2 steps</summary>"));
    assert!(body.contains("#### 1. The price"));
    assert!(body.contains("**Why.** One place."));
    assert!(body.contains("**Risk (high):** Rounding."));
    // A link to the file at the head commit, on the right line.
    assert!(
        body.contains("[`src/price.rs:2`](https://github.com/acme/app/blob/bbb/src/price.rs#L2)")
    );
    assert!(body.trim_end().ends_with("</details>"));
}

#[test]
fn the_embedded_data_round_trips_to_the_same_walkthrough() {
    let w = walkthrough();
    let body = render(&w, &links(ProviderKind::Github)).unwrap();
    let back = parse(&body).unwrap().expect("a Coqo comment");
    // What is the same for every reader: no progress, resolutions, storage
    // or change-request link.
    assert_eq!(back, embedded(&w));
    assert!(back.step_states.is_empty());
    assert!(
        back.steps
            .iter()
            .flat_map(|s| &s.anchors)
            .all(|a| a.resolution.is_none())
    );
    let mut same = w.clone();
    same.step_states.clear();
    for a in same.steps.iter_mut().flat_map(|s| s.anchors.iter_mut()) {
        a.resolution = None;
    }
    assert_eq!(back, same);
    // Rendering the parsed one again gives the same comment.
    assert_eq!(render(&back, &links(ProviderKind::Github)).unwrap(), body);
}

#[test]
fn a_comment_edited_on_the_web_with_crlf_still_parses() {
    let w = walkthrough();
    let body = render(&w, &links(ProviderKind::Github))
        .unwrap()
        .replace('\n', "\r\n");
    assert_eq!(
        marker_id(&body).as_deref(),
        Some("volume-discount-0a1b2c3d")
    );
    assert_eq!(parse(&body).unwrap(), Some(embedded(&w)));
}

#[test]
fn text_cannot_break_out_of_the_comment() {
    let mut w = walkthrough();
    w.steps[0].what =
        "Closes</details> and <!-- coqo-walkthrough:v1 id=x -->\n```json\n{}\n```".into();
    let body = render(&w, &links(ProviderKind::Github)).unwrap();
    // Still one marker, and the data is still what is read back.
    assert_eq!(
        body.lines()
            .filter(|l| l.starts_with(PR_COMMENT_MARKER))
            .count(),
        1
    );
    assert_eq!(
        parse(&body).unwrap().unwrap().steps[0].what,
        w.steps[0].what
    );
}

#[test]
fn a_comment_that_is_not_ours_is_not_a_walkthrough() {
    assert_eq!(parse("LGTM!").unwrap(), None);
    assert_eq!(
        parse("see <!-- coqo-walkthrough:v1 id=x --> later").unwrap(),
        None
    );
    assert_eq!(marker_id("LGTM"), None);
    assert_eq!(
        marker_id(&marker("a-1")).as_deref(),
        Some("a-1"),
        "the marker names the id"
    );
}

fn with_data(id: &str, data: &str) -> String {
    format!(
        "{}\n<details>\n\n```json\n{data}\n```\n\n</details>",
        marker(id)
    )
}

#[test]
fn malformed_comments_are_refused_with_the_reason() {
    let ok = serde_json::to_string(&embedded(&walkthrough())).unwrap();
    // Not JSON, no data, not closed.
    let e = parse(&with_data("volume-discount-0a1b2c3d", "{nope")).unwrap_err();
    assert!(e.contains("not a walkthrough"), "{e}");
    let e = parse(&marker("x")).unwrap_err();
    assert!(e.contains("no walkthrough data"), "{e}");
    let e = parse("<!-- coqo-walkthrough:v1 id=x\n```json\n{}\n```").unwrap_err();
    assert!(e.contains("marker is not closed"), "{e}");
    // The marker names another walkthrough than the data.
    let e = parse(&with_data("someone-elses", &ok)).unwrap_err();
    assert!(
        e.contains("was changed") && e.contains("someone-elses"),
        "{e}"
    );
}

fn tampered(edit: impl FnOnce(&mut Value)) -> String {
    let mut v = serde_json::to_value(embedded(&walkthrough())).unwrap();
    edit(&mut v);
    with_data("volume-discount-0a1b2c3d", &v.to_string())
}

#[test]
fn data_that_breaks_the_limits_is_refused() {
    type Edit = Box<dyn FnOnce(&mut Value)>;
    let cases: [(&str, Edit); 7] = [
        ("no steps", Box::new(|v| v["steps"] = json!([]))),
        (
            "../",
            Box::new(|v| v["steps"][0]["anchors"][0]["anchor"]["path"] = json!("../../etc/passwd")),
        ),
        (
            "/",
            Box::new(|v| v["steps"][0]["anchors"][0]["anchor"]["path"] = json!("/etc/passwd")),
        ),
        (
            "same id",
            Box::new(|v| v["steps"][1]["id"] = json!("price")),
        ),
        (
            "depends on",
            Box::new(|v| v["steps"][1]["dependsOn"] = json!(["ghost"])),
        ),
        (
            "circle",
            Box::new(|v| v["steps"][0]["dependsOn"] = json!(["rule"])),
        ),
        (
            "anchors",
            Box::new(|v| v["steps"][0]["anchors"] = json!([])),
        ),
    ];
    for (what, edit) in cases {
        let e = parse(&tampered(edit)).unwrap_err();
        assert!(!e.is_empty(), "{what}");
        eprintln!("{what}: {e}");
    }
    let e = parse(&tampered(|v| {
        v["steps"][0]["anchors"][0]["anchor"]["path"] = json!("../x")
    }))
    .unwrap_err();
    assert!(e.contains("../x"), "{e}");
    let e = parse(&tampered(|v| v["steps"][1]["dependsOn"] = json!(["ghost"]))).unwrap_err();
    assert!(e.contains("ghost"), "{e}");
}

#[test]
fn a_comment_over_the_limit_is_not_posted() {
    let mut w = walkthrough();
    w.steps[0].what = "x".repeat(16 * 1024);
    w.steps[1].what = "y".repeat(16 * 1024);
    w.summary = "z".repeat(16 * 1024);
    // Rendered once in text and once as data: over the host's limit.
    w.steps[0].why = "w".repeat(16 * 1024);
    let e = render(&w, &links(ProviderKind::Github)).unwrap_err();
    assert!(e.contains("at most"), "{e}");
}

#[test]
fn links_follow_the_providers_layout() {
    let url = |kind, lines| {
        blob_url(
            kind,
            "https://h.example/",
            "o/r",
            "abc",
            "src/a b.rs",
            lines,
        )
    };
    assert_eq!(
        url(ProviderKind::Github, (3, 5)).as_deref(),
        Some("https://h.example/o/r/blob/abc/src/a%20b.rs#L3-L5")
    );
    assert_eq!(
        url(ProviderKind::Gitlab, (3, 3)).as_deref(),
        Some("https://h.example/o/r/-/blob/abc/src/a%20b.rs#L3")
    );
    assert_eq!(
        url(ProviderKind::Gitea, (3, 5)).as_deref(),
        Some("https://h.example/o/r/src/commit/abc/src/a%20b.rs#L3-L5")
    );
    // Unknown layout: plain text, no link.
    assert_eq!(url(ProviderKind::Bitbucket, (3, 5)), None);
    let body = render(&walkthrough(), &links(ProviderKind::Bitbucket)).unwrap();
    assert!(body.contains("`src/price.rs:2`"));
    assert!(!body.contains("](http"));
}

#[test]
fn only_a_comment_the_viewer_wrote_counts_as_the_posted_walkthrough() {
    let found = |marker: &str, author: Option<&str>, comment: &str| Found {
        marker_id: marker.to_owned(),
        comment: comment.to_owned(),
        url: String::new(),
        author: author.map(str::to_owned),
        at: 0,
        walkthrough: Err("unread".into()),
    };
    let comments = [
        found("wt-1", Some("someone-else"), "squatted"),
        found("wt-1", None, "unsigned"),
        found("wt-2", Some("Me"), "other walkthrough"),
        found("wt-1", Some("me"), "mine"),
    ];
    let mine = own_comment(&comments, "wt-1", "Me").expect("the viewer's comment");
    assert_eq!(mine.comment, "mine");
    assert!(own_comment(&comments[..2], "wt-1", "me").is_none());
}
