// SPDX-License-Identifier: Apache-2.0

//! The inbox's alerts (PLAN §7.9): what changed in a row since the last
//! poll that the user wants to hear about.
//!
//! - **Review requested** (`inbox.review_requested`, needs you): a change
//!   request entered the review-requested section. Resolved when it leaves.
//! - **CI failed** (`inbox.ci_failed`, error): the checks of a change
//!   request the user authored turned failing (or a new push failed again).
//!   Resolved when they stop failing.
//! - **Approved / changes requested** (`inbox.verdict`): a new review with
//!   a verdict on the user's change request, or its review decision turned
//!   to one.
//! - **New comment or review** (`inbox.activity`, info): someone else
//!   commented on or reviewed the user's change request.
//!
//! Alerts compare a row with the same row in the previous snapshot, so
//! they never fire on an account's first sync, and a change request in
//! several sections is one row: one alert. Each source has one alert per
//! change request (its key); a new event of the same kind is a new
//! occurrence (resolved, then raised again), so a dismissed alert comes
//! back for the next comment but not for the same one.

use coqo_githost::{AccountKind, ChangeRequest, CheckState, ReviewDecision, ReviewState};
use coqo_protocol::methods::alerts::{AlertKind, AlertTarget};
use coqo_protocol::methods::inbox::SectionKey;

use super::{StoredRow, change_key, protocol_change_ref};
use crate::alerts::NewAlert;

/// `inbox.review_requested`.
pub const REVIEW_REQUESTED: &str = "inbox.review_requested";
/// `inbox.ci_failed`.
pub const CI_FAILED: &str = "inbox.ci_failed";
/// `inbox.verdict`.
pub const VERDICT: &str = "inbox.verdict";
/// `inbox.activity`.
pub const ACTIVITY: &str = "inbox.activity";

/// What to do to the alert engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Raise (or update) the alert.
    Raise(NewAlert),
    /// A new occurrence: resolve the alert under its key, then raise it.
    Again(NewAlert),
    /// Its condition cleared.
    Resolve {
        /// The source.
        source: &'static str,
        /// The change request's key.
        key: String,
    },
}

fn failing(c: &ChangeRequest) -> bool {
    matches!(c.checks, Some(CheckState::Failure | CheckState::Error))
}

fn alert(
    source: &str,
    row: &StoredRow,
    kind: AlertKind,
    title: String,
    body: Option<String>,
) -> NewAlert {
    NewAlert {
        source: source.to_owned(),
        key: change_key(&row.change.id),
        workspace: None,
        session: None,
        kind,
        title,
        body,
        target: Some(AlertTarget::ChangeRequest {
            id: protocol_change_ref(&row.change.id),
        }),
    }
}

/// `login` is someone other than the user (and not a bot).
fn other(login: Option<&coqo_githost::Account>, viewer: Option<&str>) -> Option<String> {
    let account = login?;
    if account.kind == AccountKind::Bot {
        return None;
    }
    if viewer.is_some_and(|v| v.eq_ignore_ascii_case(&account.login)) {
        return None;
    }
    Some(account.login.clone())
}

/// The alerts for `new`, compared with `old` (`None`: it was not in the
/// inbox before). `viewer` is the user's login, when known.
pub(crate) fn changed(
    old: Option<&StoredRow>,
    new: &StoredRow,
    viewer: Option<&str>,
) -> Vec<Action> {
    let mut out = Vec::new();
    let c = &new.change;
    let name = format!("{}#{}", c.id.repo, c.id.number);
    let key = change_key(&c.id);
    let in_rr = |r: &StoredRow| r.sections.contains(&SectionKey::ReviewRequested);

    // Review requested.
    if in_rr(new) && !old.is_some_and(in_rr) {
        let by = c
            .author
            .as_ref()
            .map(|a| format!("@{} asks for your review", a.login));
        out.push(Action::Raise(alert(
            REVIEW_REQUESTED,
            new,
            AlertKind::NeedsYou,
            format!("Review requested: {name} {}", c.title),
            by,
        )));
    } else if !in_rr(new) && old.is_some_and(in_rr) {
        out.push(Action::Resolve {
            source: REVIEW_REQUESTED,
            key: key.clone(),
        });
    }

    let authored = new.sections.contains(&SectionKey::Authored);
    if !authored {
        return out;
    }

    // CI on the user's change request.
    let was_failing = old.is_some_and(|o| failing(&o.change));
    if failing(c) && (!was_failing || old.is_some_and(|o| o.change.head_sha != c.head_sha)) {
        let body = c
            .check_counts
            .filter(|n| n.total > 0)
            .map(|n| format!("{} of {} checks failing", n.failing, n.total));
        out.push(Action::Again(alert(
            CI_FAILED,
            new,
            AlertKind::Error,
            format!("CI failing: {name} {}", c.title),
            body,
        )));
    } else if !failing(c) && was_failing {
        out.push(Action::Resolve {
            source: CI_FAILED,
            key: key.clone(),
        });
    }

    // Reviews and comments: only against what was seen before.
    let Some(old) = old else {
        return out;
    };
    let mut verdict: Option<(ReviewState, Option<String>)> = None;
    let mut activity: Option<String> = None;
    if let (Some(was), Some(now)) = (&old.change.activity, &c.activity) {
        if now.reviews > was.reviews
            && let Some(review) = &now.last_review
            && let Some(by) = other(review.author.as_ref(), viewer)
        {
            match review.state {
                ReviewState::Approved | ReviewState::ChangesRequested => {
                    verdict = Some((review.state, Some(by)));
                }
                ReviewState::Commented => activity = Some(format!("@{by} reviewed")),
                ReviewState::Pending | ReviewState::Dismissed => {}
            }
        }
        if activity.is_none()
            && now.comments > was.comments
            && let Some(by) = other(now.last_commenter.as_ref(), viewer)
        {
            activity = Some(format!("@{by} commented"));
        }
    }
    if verdict.is_none() && c.review_decision != old.change.review_decision {
        match c.review_decision {
            Some(ReviewDecision::Approved) => verdict = Some((ReviewState::Approved, None)),
            Some(ReviewDecision::ChangesRequested) => {
                verdict = Some((ReviewState::ChangesRequested, None));
            }
            _ => {}
        }
    }
    if let Some((state, by)) = verdict {
        let (kind, what) = if state == ReviewState::Approved {
            (AlertKind::Done, "Approved")
        } else {
            (AlertKind::NeedsYou, "Changes requested")
        };
        out.push(Action::Again(alert(
            VERDICT,
            new,
            kind,
            format!("{what}: {name} {}", c.title),
            by.map(|b| format!("by @{b}")),
        )));
    }
    if let Some(body) = activity {
        out.push(Action::Again(alert(
            ACTIVITY,
            new,
            AlertKind::Info,
            format!("New activity: {name} {}", c.title),
            Some(body),
        )));
    }
    out
}

/// `old` left the inbox (merged, closed, or no longer involving the user):
/// what it stood for cleared.
pub(crate) fn gone(old: &StoredRow) -> Vec<Action> {
    let key = change_key(&old.change.id);
    [REVIEW_REQUESTED, CI_FAILED]
        .into_iter()
        .map(|source| Action::Resolve {
            source,
            key: key.clone(),
        })
        .collect()
}
