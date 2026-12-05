// SPDX-License-Identifier: Apache-2.0

//! The upstream check (#932, ADR 0055 "The upstream check"): how far the
//! repository has moved on from a mod's pin.
//!
//! It fetches the tracked ref into the bare clone and counts; it never
//! touches the lock, the store's folders or the installed files, and the
//! one thing it writes is the clone. Failures (offline, sign-in) are
//! [`Upstream::problem`], not errors: a mod doesn't break because its
//! repository can't be reached.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coqo_git::Mirror;
use semver::Version;

use super::{Store, check_ref, check_subdir, display_name, is_full_commit};
use crate::lock::GitPin;

/// What a git mod tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    /// A branch: the mod is behind by the commits it hasn't got.
    Branch,
    /// A tag: newer SemVer tags are offered.
    Tag,
}

/// What the check found about one pinned mod.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    /// The branch or tag the mod tracks.
    pub track: String,
    /// Whether it is a branch or a tag; none when it wasn't reached.
    pub kind: Option<TrackKind>,
    /// The commit an update would move the pin to: the branch's head, or
    /// the highest tag's. None when the repository wasn't reached.
    pub head: Option<String>,
    /// When `head` was committed (RFC 3339).
    pub head_date: Option<String>,
    /// Commits from the pin to `head` (in the mod's folder when it has
    /// one); none when `head` doesn't contain the pin, or on a problem.
    pub behind: Option<u32>,
    /// The highest SemVer tag, when a tag is tracked and a higher one
    /// exists.
    pub latest_tag: Option<String>,
    /// Something to look at: history rewritten, or the installed tag moved.
    pub warning: Option<String>,
    /// Why the check couldn't finish.
    pub problem: Option<String>,
}

impl Upstream {
    fn new(track: &str) -> Self {
        Self {
            track: track.to_owned(),
            kind: None,
            head: None,
            head_date: None,
            behind: None,
            latest_tag: None,
            warning: None,
            problem: None,
        }
    }

    fn problem(track: &str, problem: impl Into<String>) -> Self {
        Self {
            problem: Some(problem.into()),
            ..Self::new(track)
        }
    }
}

/// The version a tag name stands for: `v1.4.0` and `1.4.0`, not `latest`.
fn version_of(tag: &str) -> Option<Version> {
    Version::parse(tag.strip_prefix(['v', 'V']).unwrap_or(tag)).ok()
}

impl Store {
    /// Fetch the ref `pin` tracks into its bare clone and say how far it is
    /// ahead of the pin. Changes nothing but the clone.
    pub fn check_upstream(&self, pin: &GitPin) -> Upstream {
        match self.check(pin) {
            Ok(found) => found,
            Err(problem) => *problem,
        }
    }

    fn check(&self, pin: &GitPin) -> Result<Upstream, Box<Upstream>> {
        let track = pin.track.as_str();
        let problem = |m: String| Box::new(Upstream::problem(track, m));
        let track = check_ref(track).map_err(|e| problem(e.to_string()))?;
        let subdir = pin
            .subdir
            .as_deref()
            .map(check_subdir)
            .transpose()
            .map_err(|e| problem(e.to_string()))?
            .flatten();
        if !is_full_commit(&pin.commit) {
            return Err(problem(format!("`{}` is not a commit", pin.commit)));
        }
        let url = pin.url.trim();
        let name = display_name(url);
        let dir = self.repo_dir(url);
        let lock = self.repo_lock(&dir);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mirror = self.git.mirror(&dir).map_err(|e| problem(e.message))?;
        let git = |e: coqo_git::GitError| problem(e.message);

        let heads = format!("refs/heads/{track}");
        let tags = format!("refs/tags/{track}");
        let remote = mirror
            .ls_remote(url, &[heads.clone(), tags.clone()], &name)
            .map_err(git)?;
        let has = |full: &str| remote.refs.iter().any(|(n, _)| n == full);
        let (kind, refspec, rev) = if has(&heads) {
            (
                TrackKind::Branch,
                format!("+{heads}:{heads}"),
                heads.clone(),
            )
        } else if has(&tags) {
            (TrackKind::Tag, format!("+{tags}:{tags}"), tags.clone())
        } else {
            return Err(problem(format!(
                "{name} no longer has a branch or tag `{track}`"
            )));
        };
        mirror
            .fetch(url, &[refspec], &name)
            .map_err(|e| problem(e.message))?;
        if let Some(d) = &remote.default_branch {
            // Best effort: `HEAD` is only the default branch as last seen.
            let _ = mirror.set_head(d);
        }
        let tip = mirror
            .commit_of(&rev)
            .map_err(|e| problem(e.message))?
            .ok_or_else(|| problem(format!("{name} has no `{track}` after the fetch")))?;

        let mut found = Upstream::new(&track);
        found.kind = Some(kind);
        let mut head = tip.clone();
        if kind == TrackKind::Tag {
            if tip != pin.commit {
                found.warning = Some(format!(
                    "The tag `{track}` now points at {}, not the commit you installed",
                    &tip[..7]
                ));
            }
            if let Some(newer) = newer_tag(&mirror, url, &name, &track).map_err(git)? {
                let full = format!("refs/tags/{newer}");
                mirror
                    .fetch(url, &[format!("+{full}:{full}")], &name)
                    .map_err(|e| problem(e.message))?;
                if let Some(commit) = mirror.commit_of(&full).map_err(|e| problem(e.message))? {
                    head = commit;
                    found.latest_tag = Some(newer);
                }
            }
        }
        let info = mirror.commit_info(&head).map_err(|e| problem(e.message))?;
        found.head_date = Some(crate::rfc3339(
            UNIX_EPOCH + Duration::from_secs(info.committed.max(0).unsigned_abs()),
        ));
        found.head = Some(head.clone());

        if mirror
            .commit_of(&pin.commit)
            .map_err(|e| problem(e.message))?
            .is_none()
        {
            // A pin the clone no longer has (it was deleted by hand).
            let _ = mirror.fetch(url, std::slice::from_ref(&pin.commit), &name);
            if mirror
                .commit_of(&pin.commit)
                .map_err(|e| problem(e.message))?
                .is_none()
            {
                found.problem = Some(format!(
                    "{name} no longer has the pinned commit {}",
                    &pin.commit[..7]
                ));
                return Ok(found);
            }
        }
        let target = found.latest_tag.as_deref().unwrap_or(&track);
        if mirror
            .is_ancestor(&pin.commit, &head)
            .map_err(|e| problem(e.message))?
        {
            found.behind = Some(
                mirror
                    .count_commits(&pin.commit, &head, subdir.as_deref())
                    .map_err(|e| problem(e.message))?,
            );
        } else {
            found.warning = Some(format!("{target} no longer contains the pinned commit"));
        }
        Ok(found)
    }

    /// Delete bare clones no lock entry uses (`used` are their URLs) that
    /// haven't been touched for `older_than`: what `mods/inspect` left
    /// behind and nobody installed. Returns how many it deleted.
    pub fn prune_clones(&self, used: &[String], older_than: Duration) -> usize {
        let keep: Vec<_> = used.iter().map(|u| self.repo_dir(u.trim())).collect();
        let mut deleted = 0;
        let mut stack = vec![self.root.join(super::REPOS_DIR)];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let is_clone =
                    path.extension().is_some_and(|e| e == "git") && path.join("HEAD").is_file();
                if !is_clone {
                    if path.is_dir() {
                        stack.push(path);
                    }
                    continue;
                }
                let idle = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age >= older_than);
                if keep.contains(&path) || !idle {
                    continue;
                }
                let lock = self.repo_lock(&path);
                let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
                if super::remove_tree(&path).is_ok() {
                    deleted += 1;
                }
            }
        }
        deleted
    }
}

/// The highest release tag above `current`, when `current` is itself one.
fn newer_tag(
    mirror: &Mirror,
    url: &str,
    name: &str,
    current: &str,
) -> Result<Option<String>, coqo_git::GitError> {
    let Some(current) = version_of(current) else {
        return Ok(None);
    };
    let best = mirror
        .remote_tags(url, name)?
        .into_iter()
        .filter_map(|(tag, _)| {
            let v = version_of(&tag)?;
            (v.pre.is_empty() && check_ref(&tag).is_ok() && v > current).then_some((v, tag))
        })
        .max_by(|a, b| a.0.cmp(&b.0));
    Ok(best.map(|(_, tag)| tag))
}

#[cfg(test)]
mod tests;
