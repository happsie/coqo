// SPDX-License-Identifier: Apache-2.0

//! The hand-written GraphQL documents, and search strings.
//!
//! Lists ask only for what the inbox row shows (`CHANGE_SUMMARY`); the PR
//! view asks for the rest per change request. Every query also asks for
//! `rateLimit`, so each response updates the quota.

use crate::{ChangeFilter, ChangeQuery, ChangeStateFilter};

/// The fields of a change request's inbox row.
pub(crate) const CHANGE_SUMMARY: &str = r#"
fragment ChangeSummary on PullRequest {
  id number title url state isDraft createdAt updatedAt
  additions deletions changedFiles reviewDecision headRefOid
  repository { name owner { login } url sshUrl }
  author { __typename login }
  commits(last: 1) { nodes { commit { statusCheckRollup { state
    contexts {
      checkRunCount checkRunCountsByState { state count }
      statusContextCount statusContextCountsByState { state count }
    }
  } } } }
  comments(last: 1) { totalCount nodes { author { __typename login } } }
  reviews(last: 1) { totalCount nodes { state author { __typename login } } }
  reviewRequests(first: 10) {
    nodes { requestedReviewer { ...Reviewer } }
  }
}
fragment Reviewer on RequestedReviewer {
  __typename
  ... on User { login }
  ... on Bot { login }
  ... on Mannequin { login }
  ... on Team { slug organization { login } }
}
"#;

/// The fields of a change request's PR view header.
pub(crate) const CHANGE_DETAILS: &str = r#"
fragment ChangeDetails on PullRequest {
  ...ChangeSummary
  body baseRefName headRefName baseRefOid mergeable mergeStateStatus
  closedAt mergedAt isCrossRepository
  headRepository { name owner { login } }
  labels(first: 20) { nodes { name color } }
  assignees(first: 10) { nodes { __typename login } }
}
"#;

const RATE_LIMIT: &str = "rateLimit { cost limit remaining resetAt }";

/// A review thread with its comments.
pub(crate) const THREAD: &str = r#"
fragment Thread on PullRequestReviewThread {
  id path subjectType diffSide startDiffSide line startLine
  originalLine originalStartLine isOutdated isResolved
  resolvedBy { __typename login }
  viewerCanReply viewerCanResolve viewerCanUnresolve
  comments(first: 100) { pageInfo { hasNextPage } nodes { ...ThreadComment } }
}
"#;

/// A review comment.
pub(crate) const THREAD_COMMENT: &str = r#"
fragment ThreadComment on PullRequestReviewComment {
  id author { __typename login } body createdAt lastEditedAt url state diffHunk
  pullRequestReview { id } commit { oid } originalCommit { oid } replyTo { id }
}
"#;

/// A review.
pub(crate) const REVIEW: &str = r#"
fragment Review on PullRequestReview {
  id author { __typename login } state body submittedAt url commit { oid }
}
"#;

/// A conversation comment.
pub(crate) const COMMENT: &str = r#"
fragment Comment on IssueComment {
  id author { __typename login } body createdAt lastEditedAt url
}
"#;

/// The signed-in user.
pub(crate) fn viewer() -> String {
    format!("query Viewer {{ viewer {{ __typename login }} {RATE_LIMIT} }}")
}

/// One aliased `search` per entry (`s0`, `s1`, …), with variables
/// `q<i>`, `f<i>` and `a<i>`.
/// The viewer's own latest review, asked for only by the searches that need
/// it (`ChangeFilter::ReviewedByMe`): on every row of every section it made
/// the inbox's request too heavy for GitHub to answer (502).
const VIEWER_REVIEW: &str = " ... on PullRequest { viewerLatestReview { state commit { oid } } }";

pub(crate) fn search(n: usize, viewer_review: bool) -> String {
    let extra = if viewer_review { VIEWER_REVIEW } else { "" };
    let mut vars = Vec::new();
    let mut fields = String::new();
    for i in 0..n {
        vars.push(format!("$q{i}: String!, $f{i}: Int!, $a{i}: String"));
        fields.push_str(&format!(
            "  s{i}: search(query: $q{i}, type: ISSUE, first: $f{i}, after: $a{i}) {{\n    \
             issueCount pageInfo {{ hasNextPage endCursor }}\n    \
             nodes {{ __typename ...ChangeSummary{extra} }}\n  }}\n"
        ));
    }
    format!(
        "query SearchChanges({}) {{\n{fields}  {RATE_LIMIT}\n}}\n{CHANGE_SUMMARY}",
        vars.join(", ")
    )
}

/// One aliased `repository { pullRequest }` per entry (`c0`, `c1`, …), with
/// variables `o<i>`, `n<i>` and `k<i>`.
pub(crate) fn details(n: usize) -> String {
    let mut vars = Vec::new();
    let mut fields = String::new();
    for i in 0..n {
        vars.push(format!("$o{i}: String!, $n{i}: String!, $k{i}: Int!"));
        fields.push_str(&format!(
            "  c{i}: repository(owner: $o{i}, name: $n{i}) {{ pullRequest(number: $k{i}) {{ ...ChangeDetails }} }}\n"
        ));
    }
    format!(
        "query ChangeDetails({}) {{\n{fields}  {RATE_LIMIT}\n}}\n{CHANGE_DETAILS}{CHANGE_SUMMARY}",
        vars.join(", ")
    )
}

/// A query on one change request: `body` goes inside `pullRequest`.
fn on_change(operation: &str, extra_vars: &str, body: &str, fragments: &[&str]) -> String {
    format!(
        "query {operation}($owner: String!, $name: String!, $number: Int!{extra_vars}) {{\n  \
         repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{\n    {body}\n  }} }}\n  \
         {RATE_LIMIT}\n}}\n{}",
        fragments.concat()
    )
}

/// A change request's node id.
pub(crate) fn change_id() -> String {
    on_change("ChangeId", "", "id", &[])
}

/// A page of review threads.
pub(crate) fn threads() -> String {
    on_change(
        "Threads",
        ", $after: String, $first: Int!",
        "reviewThreads(first: $first, after: $after) { totalCount pageInfo { hasNextPage endCursor } nodes { ...Thread } }",
        &[THREAD, THREAD_COMMENT],
    )
}

/// A page of reviews.
pub(crate) fn reviews() -> String {
    on_change(
        "Reviews",
        ", $after: String, $first: Int!",
        "reviews(first: $first, after: $after) { totalCount pageInfo { hasNextPage endCursor } nodes { ...Review } }",
        &[REVIEW],
    )
}

/// The viewer's pending review (only its author can see a pending review).
pub(crate) fn pending_review() -> String {
    on_change(
        "PendingReview",
        "",
        "reviews(first: 1, states: [PENDING]) { nodes { ...Review } }",
        &[REVIEW],
    )
}

/// A page of the head commit's checks.
pub(crate) fn checks() -> String {
    on_change(
        "Checks",
        ", $after: String, $first: Int!",
        r#"headRefOid
    commits(last: 1) { nodes { commit { oid statusCheckRollup { state
      contexts(first: $first, after: $after) {
        totalCount pageInfo { hasNextPage endCursor }
        nodes {
          __typename
          ... on CheckRun {
            name status conclusion detailsUrl startedAt completedAt
            isRequired(pullRequestNumber: $number)
            checkSuite { app { name } workflowRun { workflow { name } } }
          }
          ... on StatusContext {
            context state description targetUrl createdAt
            isRequired(pullRequestNumber: $number)
          }
        }
      }
    } } } }"#,
        &[],
    )
}

/// A page of the conversation.
pub(crate) fn conversation() -> String {
    on_change(
        "Conversation",
        ", $after: String, $first: Int!",
        r#"timelineItems(first: $first, after: $after, itemTypes: [
      ISSUE_COMMENT, PULL_REQUEST_REVIEW, PULL_REQUEST_COMMIT, HEAD_REF_FORCE_PUSHED_EVENT,
      REVIEW_REQUESTED_EVENT, READY_FOR_REVIEW_EVENT, CONVERT_TO_DRAFT_EVENT,
      MERGED_EVENT, CLOSED_EVENT, REOPENED_EVENT
    ]) {
      totalCount pageInfo { hasNextPage endCursor }
      nodes {
        __typename
        ... on IssueComment { ...Comment }
        ... on PullRequestReview { id author { __typename login } state body submittedAt createdAt }
        ... on PullRequestCommit { id commit { oid messageHeadline committedDate author { user { __typename login } } } }
        ... on HeadRefForcePushedEvent { id actor { __typename login } createdAt beforeCommit { oid } afterCommit { oid } }
        ... on ReviewRequestedEvent { id actor { __typename login } createdAt requestedReviewer { ...Reviewer } }
        ... on ReadyForReviewEvent { id actor { __typename login } createdAt }
        ... on ConvertToDraftEvent { id actor { __typename login } createdAt }
        ... on MergedEvent { id actor { __typename login } createdAt mergeCommit: commit { oid } }
        ... on ClosedEvent { id actor { __typename login } createdAt }
        ... on ReopenedEvent { id actor { __typename login } createdAt }
      }
    }"#,
        &[
            COMMENT,
            r#"
fragment Reviewer on RequestedReviewer {
  __typename
  ... on User { login }
  ... on Bot { login }
  ... on Mannequin { login }
  ... on Team { slug organization { login } }
}
"#,
        ],
    )
}

// ---- mutations ---------------------------------------------------------------

pub(crate) fn start_review() -> String {
    format!(
        "mutation StartReview($change: ID!, $commit: GitObjectID) {{\n  \
         addPullRequestReview(input: {{ pullRequestId: $change, commitOID: $commit }}) {{ pullRequestReview {{ ...Review }} }}\n}}\n{REVIEW}"
    )
}

pub(crate) fn add_thread() -> String {
    format!(
        "mutation AddThread($review: ID!, $path: String!, $body: String!, $line: Int, $side: DiffSide, \
         $startLine: Int, $startSide: DiffSide, $subject: PullRequestReviewThreadSubjectType) {{\n  \
         addPullRequestReviewThread(input: {{ pullRequestReviewId: $review, path: $path, body: $body, \
         line: $line, side: $side, startLine: $startLine, startSide: $startSide, subjectType: $subject }}) \
         {{ thread {{ ...Thread }} }}\n}}\n{THREAD}{THREAD_COMMENT}"
    )
}

pub(crate) fn reply() -> String {
    format!(
        "mutation Reply($thread: ID!, $review: ID, $body: String!) {{\n  \
         addPullRequestReviewThreadReply(input: {{ pullRequestReviewThreadId: $thread, pullRequestReviewId: $review, body: $body }}) \
         {{ comment {{ ...ThreadComment }} }}\n}}\n{THREAD_COMMENT}"
    )
}

pub(crate) fn edit_review_comment() -> String {
    format!(
        "mutation EditReviewComment($comment: ID!, $body: String!) {{\n  \
         updatePullRequestReviewComment(input: {{ pullRequestReviewCommentId: $comment, body: $body }}) \
         {{ pullRequestReviewComment {{ ...ThreadComment }} }}\n}}\n{THREAD_COMMENT}"
    )
}

pub(crate) fn delete_review_comment() -> String {
    "mutation DeleteReviewComment($comment: ID!) {\n  \
     deletePullRequestReviewComment(input: { id: $comment }) { clientMutationId }\n}\n"
        .to_owned()
}

pub(crate) fn resolve_thread(resolved: bool) -> String {
    let (op, field) = if resolved {
        ("ResolveThread", "resolveReviewThread")
    } else {
        ("UnresolveThread", "unresolveReviewThread")
    };
    format!(
        "mutation {op}($thread: ID!) {{\n  {field}(input: {{ threadId: $thread }}) {{ thread {{ id isResolved }} }}\n}}\n"
    )
}

pub(crate) fn submit_review() -> String {
    format!(
        "mutation SubmitReview($review: ID!, $event: PullRequestReviewEvent!, $body: String) {{\n  \
         submitPullRequestReview(input: {{ pullRequestReviewId: $review, event: $event, body: $body }}) \
         {{ pullRequestReview {{ ...Review }} }}\n}}\n{REVIEW}"
    )
}

pub(crate) fn discard_review() -> String {
    "mutation DiscardReview($review: ID!) {\n  \
     deletePullRequestReview(input: { pullRequestReviewId: $review }) { clientMutationId }\n}\n"
        .to_owned()
}

pub(crate) fn post_comment() -> String {
    format!(
        "mutation PostComment($subject: ID!, $body: String!) {{\n  \
         addComment(input: {{ subjectId: $subject, body: $body }}) {{ commentEdge {{ node {{ ...Comment }} }} }}\n}}\n{COMMENT}"
    )
}

pub(crate) fn edit_comment() -> String {
    format!(
        "mutation EditComment($comment: ID!, $body: String!) {{\n  \
         updateIssueComment(input: {{ id: $comment, body: $body }}) {{ issueComment {{ ...Comment }} }}\n}}\n{COMMENT}"
    )
}

/// A repository's node id, for `createPullRequest`.
pub(crate) fn repository_id() -> String {
    format!(
        "query RepositoryId($owner: String!, $name: String!) {{\n  \
         repository(owner: $owner, name: $name) {{ id }}\n  {RATE_LIMIT}\n}}\n"
    )
}

pub(crate) fn create_change() -> String {
    format!(
        "mutation CreateChange($repo: ID!, $base: String!, $head: String!, $title: String!, \
         $body: String, $draft: Boolean) {{\n  \
         createPullRequest(input: {{ repositoryId: $repo, baseRefName: $base, headRefName: $head, \
         title: $title, body: $body, draft: $draft }}) {{ pullRequest {{ ...ChangeSummary }} }}\n}}\n{CHANGE_SUMMARY}"
    )
}

/// Every document, for the schema check in the tests.
#[cfg(test)]
pub(crate) fn all() -> Vec<(&'static str, String)> {
    vec![
        ("Viewer", viewer()),
        ("SearchChanges", search(3, false)),
        ("SearchChanges (reviewed)", search(1, true)),
        ("ChangeDetails", details(2)),
        ("ChangeId", change_id()),
        ("Threads", threads()),
        ("Reviews", reviews()),
        ("PendingReview", pending_review()),
        ("Checks", checks()),
        ("Conversation", conversation()),
        ("StartReview", start_review()),
        ("AddThread", add_thread()),
        ("Reply", reply()),
        ("EditReviewComment", edit_review_comment()),
        ("DeleteReviewComment", delete_review_comment()),
        ("ResolveThread", resolve_thread(true)),
        ("UnresolveThread", resolve_thread(false)),
        ("SubmitReview", submit_review()),
        ("DiscardReview", discard_review()),
        ("PostComment", post_comment()),
        ("EditComment", edit_comment()),
        ("RepositoryId", repository_id()),
        ("CreateChange", create_change()),
    ]
}

// ---- search strings --------------------------------------------------------------

/// GitHub search syntax for `query`, across every repository the account
/// can see unless it names one.
pub(crate) fn search_string(query: &ChangeQuery) -> String {
    let mut terms = vec!["is:pr", "archived:false"];
    match query.state {
        ChangeStateFilter::Open => terms.push("is:open"),
        ChangeStateFilter::Closed => terms.extend(["is:closed", "is:unmerged"]),
        ChangeStateFilter::Merged => terms.push("is:merged"),
        ChangeStateFilter::All => {}
    }
    match query.filter {
        // Includes requests to a team the user is on.
        ChangeFilter::ReviewRequested => terms.push("review-requested:@me"),
        // Not their own changes: a reply in a thread is a review there.
        ChangeFilter::ReviewedByMe => terms.extend(["reviewed-by:@me", "-author:@me"]),
        ChangeFilter::Authored => terms.push("author:@me"),
        ChangeFilter::Assigned => terms.push("assignee:@me"),
        ChangeFilter::Mentioned => terms.push("mentions:@me"),
        ChangeFilter::Involved => terms.push("involves:@me"),
        ChangeFilter::Any => {}
    }
    let mut s = terms.join(" ");
    if let Some(repo) = &query.repo {
        s.push_str(&format!(" repo:{}/{}", repo.owner, repo.name));
    }
    if let Some(extra) = query
        .terms
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        s.push(' ');
        s.push_str(extra);
    }
    s.push_str(" sort:updated-desc");
    s
}
