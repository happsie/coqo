// SPDX-License-Identifier: Apache-2.0

//! Blame data for the blame column (#437, ADR 0040): a file's `git/blame`
//! at a revision, cached per (root, path, revision), mapped onto a buffer
//! that may have changed since, and the commits' details for the hover
//! card.
//!
//! - [`BlameCache`] fetches `git/blame` (with the file's text) once per
//!   revision id and keeps the last [`CACHE_SIZE`]. The daemon parses git's
//!   output on its own threads; indexing the result runs on a background
//!   thread, so a 20,000-line file never stalls the UI.
//! - [`map_lines`] matches the buffer's lines to the blamed revision's
//!   with a line diff (Myers, as git's own blame): equal lines keep their
//!   commit, the rest are "Not committed yet".
//! - [`CommitCache`] holds `git/commitDetails` per commit.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    codes,
    git::{self as gm, BlameHunk, CommitDetailsResult, CommitInfo},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::gpui::{App, AppContext as _, Global, Task};
use futures::{FutureExt as _, future::Shared};

use crate::daemon::{Daemon, DaemonError};

/// Blames kept per window session.
pub const CACHE_SIZE: usize = 48;

/// The longest a buffer's line diff may take before the rest of the file
/// counts as changed (a pathological edit); far beyond any real edit.
const MAP_DEADLINE: Duration = Duration::from_millis(500);

/// A file's blame at one revision, indexed by line.
#[derive(Debug)]
pub struct BlameData {
    /// The file's path in the repository at `rev`.
    pub path: String,
    /// The commit blamed.
    pub rev: String,
    pub hunks: Vec<BlameHunk>,
    pub commits: BTreeMap<String, CommitInfo>,
    /// The file's lines at `rev`.
    pub text: Vec<String>,
    /// `.git-blame-ignore-revs` was applied.
    pub ignored_revs: bool,
    /// The hunk of each line (0-based).
    line_hunk: Vec<u32>,
    /// How recent each commit is among the file's: 1 for the newest, 0 for
    /// the oldest.
    recency: HashMap<String, f32>,
}

impl BlameData {
    pub fn new(path: String, result: gm::BlameResult) -> Self {
        let mut line_hunk = vec![0u32; result.line_count as usize];
        for (i, h) in result.hunks.iter().enumerate() {
            let start = h.start.saturating_sub(1) as usize;
            let end = (start + h.lines as usize).min(line_hunk.len());
            for slot in line_hunk.get_mut(start..end).into_iter().flatten() {
                *slot = i as u32;
            }
        }
        let mut times: Vec<i64> = result.commits.values().map(|c| c.time).collect();
        times.sort_unstable();
        times.dedup();
        let rank = |t: i64| -> f32 {
            if times.len() < 2 {
                return 1.;
            }
            let i = times.partition_point(|x| *x < t);
            i as f32 / (times.len() - 1) as f32
        };
        let recency = result
            .commits
            .values()
            .map(|c| (c.oid.clone(), rank(c.time)))
            .collect();
        let text = result
            .text
            .unwrap_or_else(|| vec![String::new(); result.line_count as usize]);
        Self {
            path,
            rev: result.rev,
            hunks: result.hunks,
            commits: result.commits,
            text,
            ignored_revs: result.ignored_revs,
            line_hunk,
            recency,
        }
    }

    /// Lines in the file at `rev`.
    pub fn line_count(&self) -> usize {
        self.line_hunk.len()
    }

    /// The hunk 0-based `line` (of the file at `rev`) is in.
    pub fn hunk_of(&self, line: usize) -> Option<&BlameHunk> {
        self.hunks.get(*self.line_hunk.get(line)? as usize)
    }

    pub fn commit(&self, oid: &str) -> Option<&CommitInfo> {
        self.commits.get(oid)
    }

    /// 1 for the file's newest commit, 0 for its oldest.
    pub fn recency(&self, oid: &str) -> f32 {
        self.recency.get(oid).copied().unwrap_or(0.)
    }

    /// Each line attributed to itself: the file exactly as at `rev`.
    pub fn identity_lines(&self) -> Vec<Option<u32>> {
        (0..self.line_count() as u32).map(Some).collect()
    }
}

/// The lines of `text` as an editor counts them, without line breaks (a
/// `\r` before the `\n` dropped). The empty line after a final line break
/// is not one.
pub fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if text.is_empty() || text.ends_with('\n') {
        lines.pop();
    }
    lines
}

/// Which line of the blamed file (0-based) each line of `buffer` is, or
/// `None` where the buffer differs from it: what was typed since, or what
/// the blamed revision doesn't have. The empty line after a final line
/// break has no entry.
pub fn map_lines(blamed: &[String], buffer: &str) -> Vec<Option<u32>> {
    let current = split_lines(buffer);
    let blamed: Vec<&str> = blamed.iter().map(String::as_str).collect();
    let mut out = vec![None; current.len()];
    let deadline = Instant::now() + MAP_DEADLINE;
    for op in similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &blamed,
        &current,
        Some(deadline),
    ) {
        if let similar::DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            for i in 0..len {
                out[new_index + i] = Some((old_index + i) as u32);
            }
        }
    }
    out
}

/// How a blame request ended.
#[derive(Clone, Debug)]
pub enum BlameOutcome {
    Ready(Arc<BlameData>),
    /// The file isn't in the revision: new, or untracked.
    NotInRev,
    /// The root is not in a repository (or git is off).
    NoRepository,
    Failed(String),
}

/// What a blame is of.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlameKey {
    pub workspace: WorkspaceId,
    pub root: RootId,
    /// Repository-relative.
    pub path: String,
    /// A commit id (never a branch name: what it names moves).
    pub rev: String,
}

type Pending = Shared<Task<BlameOutcome>>;

/// The window session's blames, by [`BlameKey`], the last [`CACHE_SIZE`].
#[derive(Default)]
pub struct BlameCache {
    entries: HashMap<BlameKey, Pending>,
    order: VecDeque<BlameKey>,
    /// Requests sent, for tests.
    requests: usize,
}

impl Global for BlameCache {}

impl BlameCache {
    /// The blame of `key`, fetched once. A request that failed is
    /// forgotten when it ends, so the next one asks again.
    pub fn get(key: BlameKey, cx: &mut App) -> impl Future<Output = BlameOutcome> + use<> {
        if let Some(found) = cx
            .try_global::<BlameCache>()
            .and_then(|c| c.entries.get(&key))
            .cloned()
        {
            return found;
        }
        let task = Self::fetch(&key, cx).shared();
        // A failed blame must not stay cached whoever asked for it (the
        // line history awaits it without forgetting).
        let watched = task.clone();
        let failed_key = key.clone();
        cx.spawn(async move |cx| {
            if matches!(watched.await, BlameOutcome::Failed(_)) {
                cx.update(|cx| Self::forget(&failed_key, cx));
            }
        })
        .detach();
        let cache = cx.default_global::<BlameCache>();
        cache.requests += 1;
        cache.entries.insert(key.clone(), task.clone());
        cache.order.push_back(key);
        while cache.order.len() > CACHE_SIZE {
            if let Some(old) = cache.order.pop_front() {
                cache.entries.remove(&old);
            }
        }
        task
    }

    /// Know the blame of `key` as `outcome` without asking the daemon.
    #[cfg(test)]
    pub fn seed(key: BlameKey, outcome: BlameOutcome, cx: &mut App) {
        let cache = cx.default_global::<BlameCache>();
        cache
            .entries
            .insert(key.clone(), Task::ready(outcome).shared());
        cache.order.push_back(key);
    }

    /// Forget a blame that didn't come (so it is asked for again).
    pub fn forget(key: &BlameKey, cx: &mut App) {
        if let Some(cache) = cx.try_global::<BlameCache>()
            && cache.entries.contains_key(key)
        {
            let cache = cx.global_mut::<BlameCache>();
            cache.entries.remove(key);
            cache.order.retain(|k| k != key);
        }
    }

    /// `git/blame` requests sent so far (tests).
    #[cfg(test)]
    pub fn requests(cx: &App) -> usize {
        cx.try_global::<BlameCache>().map_or(0, |c| c.requests)
    }

    fn fetch(key: &BlameKey, cx: &mut App) -> Task<BlameOutcome> {
        let Some(daemon) = Daemon::global(cx) else {
            return Task::ready(BlameOutcome::Failed("Not connected to coqod".into()));
        };
        let call = daemon.read(cx).request::<gm::Blame>(gm::BlameParams {
            workspace: key.workspace.clone(),
            root: key.root,
            path: key.path.clone(),
            rev: Some(key.rev.clone()),
            text: true,
        });
        let path = key.path.clone();
        cx.background_spawn(async move {
            match call.await {
                Ok(result) => BlameOutcome::Ready(Arc::new(BlameData::new(path, result))),
                Err(DaemonError::Rpc(e)) if e.code == codes::NOT_FOUND => BlameOutcome::NotInRev,
                Err(DaemonError::Rpc(e)) if e.code == codes::NOT_A_REPOSITORY => {
                    BlameOutcome::NoRepository
                }
                Err(DaemonError::NotConnected) => {
                    BlameOutcome::Failed("Not connected to coqod".into())
                }
                Err(e) => BlameOutcome::Failed(e.to_string()),
            }
        })
    }
}

/// A commit's details, as the hover card and the commit tab show them.
pub type Details = Result<Arc<CommitDetailsResult>, String>;

/// `git/commitDetails` per (root, commit id). A commit doesn't change, so
/// it is kept until the root's refs move (which `refs` in the details
/// follow); see [`CommitCache::invalidate`].
#[derive(Default)]
pub struct CommitCache {
    entries: HashMap<(WorkspaceId, RootId, String), Shared<Task<Details>>>,
}

impl Global for CommitCache {}

impl CommitCache {
    /// The details of commit `rev` (an id) of `root`.
    pub fn get(
        workspace: &WorkspaceId,
        root: RootId,
        rev: &str,
        cx: &mut App,
    ) -> impl Future<Output = Details> + use<> {
        let key = (workspace.clone(), root, rev.to_owned());
        if let Some(found) = cx
            .try_global::<CommitCache>()
            .and_then(|c| c.entries.get(&key))
            .cloned()
        {
            return found;
        }
        let task = match Daemon::global(cx) {
            None => Task::ready(Err("Not connected to coqod".to_owned())),
            Some(daemon) => {
                let call = daemon
                    .read(cx)
                    .request::<gm::CommitDetails>(gm::CommitDetailsParams {
                        workspace: workspace.clone(),
                        root,
                        rev: rev.to_owned(),
                    });
                cx.background_spawn(async move {
                    call.await.map(Arc::new).map_err(|e| match e {
                        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
                        e => e.to_string(),
                    })
                })
            }
        }
        .shared();
        let cache = cx.default_global::<CommitCache>();
        // Only a commit id names the same commit for ever.
        if rev.len() >= 40 {
            cache.entries.insert(key, task.clone());
        }
        task
    }

    /// Know `details` without asking the daemon (screenshots).
    #[cfg(test)]
    pub fn seed(workspace: &WorkspaceId, root: RootId, details: CommitDetailsResult, cx: &mut App) {
        let key = (workspace.clone(), root, details.oid.clone());
        let task = Task::ready(Ok(Arc::new(details))).shared();
        cx.default_global::<CommitCache>().entries.insert(key, task);
    }

    /// Forget what is kept of `root`'s commits: their refs (branches, tags,
    /// `HEAD`) move while the commits stay the same.
    pub fn invalidate(root: RootId, cx: &mut App) {
        if cx.try_global::<CommitCache>().is_some() {
            cx.global_mut::<CommitCache>()
                .entries
                .retain(|(_, r, _), _| *r != root);
        }
    }

    /// Forget a commit whose details didn't come.
    pub fn forget(workspace: &WorkspaceId, root: RootId, rev: &str, cx: &mut App) {
        let key = (workspace.clone(), root, rev.to_owned());
        if cx
            .try_global::<CommitCache>()
            .is_some_and(|c| c.entries.contains_key(&key))
        {
            cx.global_mut::<CommitCache>().entries.remove(&key);
        }
    }
}

/// The empty tree: the old side of a root commit's diff.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// A commit id as people read it: its first 7 characters.
pub fn short(oid: &str) -> &str {
    oid.get(..7).unwrap_or(oid)
}

/// Now, in Unix seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// How long ago `time` was, in a few characters, for the blame column:
/// `now`, `5m`, `3h`, `4d`, `3w`, `5mo`, `2y`.
pub fn age_short(time: i64, now: i64) -> String {
    let s = (now - time).max(0);
    match s {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", s / 60),
        3_600..86_400 => format!("{}h", s / 3_600),
        86_400..1_209_600 => format!("{}d", s / 86_400),
        1_209_600..5_184_000 => format!("{}w", s / 604_800),
        5_184_000..31_536_000 => format!("{}mo", s / 2_592_000),
        _ => format!("{}y", s / 31_536_000),
    }
}

/// How long ago `time` was, in words: `just now`, `5 minutes ago`,
/// `yesterday`, `3 weeks ago`, `2 years ago`.
pub fn age_long(time: i64, now: i64) -> String {
    let s = (now - time).max(0);
    let plural = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    match s {
        0..60 => "just now".into(),
        60..3_600 => plural(s / 60, "minute"),
        3_600..86_400 => plural(s / 3_600, "hour"),
        86_400..172_800 => "yesterday".into(),
        172_800..1_209_600 => plural(s / 86_400, "day"),
        1_209_600..5_184_000 => plural(s / 604_800, "week"),
        5_184_000..31_536_000 => plural(s / 2_592_000, "month"),
        _ => plural(s / 31_536_000, "year"),
    }
}

/// `time` as a date, in UTC: `29 Nov 2026`.
pub fn date(time: i64) -> String {
    // Howard Hinnant's days-to-civil.
    let z = time.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        split_lines(text).into_iter().map(str::to_owned).collect()
    }

    #[test]
    fn a_failed_blame_is_not_kept_whoever_asked() {
        // No daemon: every request fails. A caller that awaits the blame
        // without forgetting it (the line history) must not leave the
        // failure cached for the next one.
        let cx = coqo_ui::test::TestAppContext::single();
        let key = BlameKey {
            workspace: WorkspaceId("w".into()),
            root: RootId(1),
            path: "src/lib.rs".into(),
            rev: "a".repeat(40),
        };
        for asked in 1..=2 {
            let outcome = std::rc::Rc::new(std::cell::RefCell::new(None));
            let slot = outcome.clone();
            cx.update(|cx| {
                let pending = BlameCache::get(key.clone(), cx);
                cx.spawn(async move |_| *slot.borrow_mut() = Some(pending.await))
                    .detach();
            });
            cx.run_until_parked();
            let outcome = outcome.borrow_mut().take();
            assert!(
                matches!(outcome, Some(BlameOutcome::Failed(_))),
                "{outcome:?}"
            );
            assert_eq!(cx.read(BlameCache::requests), asked, "asked again");
        }
    }

    #[test]
    fn buffer_lines_map_to_the_blamed_ones() {
        let blamed = lines("a\nb\nc\nd\n");
        // Unchanged.
        assert_eq!(
            map_lines(&blamed, "a\nb\nc\nd\n"),
            [Some(0), Some(1), Some(2), Some(3)]
        );
        // A line typed in, one changed, one deleted.
        assert_eq!(
            map_lines(&blamed, "a\nnew\nb\nC\n"),
            [Some(0), None, Some(1), None]
        );
        // No final line break, CRLF.
        assert_eq!(
            map_lines(&blamed, "a\r\nb\r\nc\r\nd"),
            [Some(0), Some(1), Some(2), Some(3)]
        );
        assert!(map_lines(&blamed, "").is_empty());
        assert_eq!(map_lines(&[], "x\n"), [None]);
    }

    #[test]
    fn ages_read_well() {
        let now = 1_800_000_000;
        assert_eq!(age_short(now - 5, now), "now");
        assert_eq!(age_short(now - 300, now), "5m");
        assert_eq!(age_short(now - 3 * 3_600, now), "3h");
        assert_eq!(age_short(now - 4 * 86_400, now), "4d");
        assert_eq!(age_short(now - 21 * 86_400, now), "3w");
        assert_eq!(age_short(now - 150 * 86_400, now), "5mo");
        assert_eq!(age_short(now - 800 * 86_400, now), "2y");
        assert_eq!(age_long(now - 60, now), "1 minute ago");
        assert_eq!(age_long(now - 100_000, now), "yesterday");
        assert_eq!(age_long(now - 150 * 86_400, now), "5 months ago");
        assert_eq!(date(0), "1 Jan 1970");
        assert_eq!(date(1_795_910_400), "29 Nov 2026");
        assert_eq!(short("0123456789abcdef"), "0123456");
    }

    #[test]
    fn recency_ranks_the_files_commits() {
        let commit = |oid: &str, time| CommitInfo {
            oid: oid.into(),
            author: "A".into(),
            email: "a@x".into(),
            time,
            summary: oid.into(),
        };
        let hunk = |start, lines, oid: &str| BlameHunk {
            start,
            lines,
            orig_start: start,
            oid: oid.into(),
            orig_path: None,
            previous: None,
            previous_path: None,
        };
        let data = BlameData::new(
            "f".into(),
            gm::BlameResult {
                rev: "r".into(),
                line_count: 4,
                hunks: vec![hunk(1, 2, "old"), hunk(3, 1, "mid"), hunk(4, 1, "new")],
                commits: [commit("old", 10), commit("mid", 20), commit("new", 30)]
                    .into_iter()
                    .map(|c| (c.oid.clone(), c))
                    .collect(),
                text: None,
                ignored_revs: false,
            },
        );
        assert_eq!(data.hunk_of(1).unwrap().oid, "old");
        assert_eq!(data.hunk_of(3).unwrap().oid, "new");
        assert!(data.hunk_of(4).is_none());
        assert_eq!(data.recency("old"), 0.);
        assert_eq!(data.recency("mid"), 0.5);
        assert_eq!(data.recency("new"), 1.);
    }
}
