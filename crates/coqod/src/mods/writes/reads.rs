// SPDX-License-Identifier: Apache-2.0

//! The mod API's reads never reach the harness's own files (#1025, ADR
//! 0055 "Trust and permissions"): nothing under a `.claude` folder or a
//! `.claude.json` ([`UNREADABLE_NAMES`](modapi::UNREADABLE_NAMES)), in a
//! root or above it, so a mod with `workspace.read` and a root at the home
//! folder can't read `~/.claude/.credentials.json` through Coqo.

use std::path::{Component, Path};

use coqo_protocol::methods::{fs, git as gm, search};
use coqo_protocol::modapi::{self, Allowed, unreadable_name};
use coqo_protocol::{ErrorObject, Method as _, Topic as _};
use serde_json::Value;

use super::{ModWrites, enclosing, parse, refused, resolve, shown, to_value};

/// Globs `search/run` gets for a mod, so it never searches under
/// [`UNREADABLE_NAMES`](modapi::UNREADABLE_NAMES), in any case.
pub const UNREADABLE_GLOBS: &[&str] = &[
    ".[cC][lL][aA][uU][dD][eE]",
    ".[cC][lL][aA][uU][dD][eE].[jJ][sS][oO][nN]",
];

/// Whether a mod may read `rel` (`/`-separated, relative to the canonical
/// `root`; `""` is the root); else why not. Refused: a component in
/// [`UNREADABLE_NAMES`](modapi::UNREADABLE_NAMES), as written or where it
/// really is (through symlinks), the root's own path included up to the
/// nearest work tree's top (as [`enclosing`] looks). What can't be
/// resolved passes: the route answers for it.
pub fn readable(root: &Path, rel: &str) -> Result<(), String> {
    let s = shown(rel);
    for component in Path::new(rel).components() {
        if let Component::Normal(name) = component
            && let Some(p) = unreadable_name(&name.to_string_lossy())
        {
            return Err(never(&s, p));
        }
    }
    let Ok(real) = resolve(&root.join(rel)) else {
        return Ok(());
    };
    match enclosing(&real, unreadable_name, false) {
        Some(what) => Err(format!(
            "`{s}` is in {what}, the harness's own, which mods never read"
        )),
        None => Ok(()),
    }
}

fn never(s: &str, p: &str) -> String {
    format!("`{s}` is in `{p}`, the harness's own, which mods never read")
}

impl ModWrites {
    /// Check the paths the router read `allowed` names ([`readable`]),
    /// before the call goes on. Reads that name no path pass.
    pub(super) async fn check_read(
        &self,
        allowed: &Allowed,
        params: Option<&Value>,
    ) -> Result<(), ErrorObject> {
        let (name, permission) = (allowed.name, allowed.permission);
        let check = |root: &Path, paths: &[&str]| {
            for rel in paths {
                readable(root, rel).map_err(|reason| refused(name, permission, reason))?;
            }
            Ok::<(), ErrorObject>(())
        };
        match name {
            fs::ListDir::NAME | fs::Stat::NAME => {
                let p: fs::PathParams = parse(name, params)?;
                let root = self.root(&p.workspace, p.root).await?;
                check(&root, &[&p.path])
            }
            fs::ReadFile::NAME => {
                let p: fs::ReadParams = parse(name, params)?;
                let root = self.root(&p.workspace, p.root).await?;
                check(&root, &[&p.path])
            }
            // Repository-relative: from the repository's folder.
            gm::Diff::NAME => {
                let p: gm::DiffParams = parse(name, params)?;
                let workdir = self.workdir(&p.workspace, p.root).await?;
                let mut paths = vec![p.path.as_str()];
                paths.extend(p.orig_path.as_deref());
                check(&workdir, &paths)
            }
            gm::Blame::NAME => {
                let p: gm::BlameParams = parse(name, params)?;
                let workdir = self.workdir(&p.workspace, p.root).await?;
                check(&workdir, &[&p.path])
            }
            _ => Ok(()),
        }
    }

    /// The params a mod's subscription to `topic` goes on with:
    /// `search/run` never searches under the harness's own names (the
    /// globs of [`UNREADABLE_GLOBS`] are added to its excludes) nor a root
    /// in one; naming such a root is refused.
    pub async fn topic_params(&self, topic: &str, params: Value) -> Result<Value, ErrorObject> {
        if topic != search::Run::NAME {
            return Ok(params);
        }
        let mut p: search::RunParams = parse(topic, Some(&params))?;
        p.query
            .exclude
            .extend(UNREADABLE_GLOBS.iter().map(|g| (*g).to_owned()));
        let roots = self
            .services()?
            .workspaces
            .roots(p.workspace.clone())
            .await?;
        let (mut open, mut left_out) = (Vec::new(), false);
        for (id, path) in roots {
            if p.roots.as_ref().is_some_and(|wanted| !wanted.contains(&id)) {
                continue;
            }
            let real = std::fs::canonicalize(&path).unwrap_or(path);
            match readable(&real, "") {
                Ok(()) => open.push(id),
                Err(reason) if p.roots.is_some() => {
                    return Err(refused(topic, modapi::WORKSPACE_READ, reason));
                }
                Err(_) => left_out = true,
            }
        }
        if left_out {
            if open.is_empty() {
                return Err(refused(
                    topic,
                    modapi::WORKSPACE_READ,
                    "Every root of the workspace is in `.claude`, the harness's own, which mods never read",
                ));
            }
            p.roots = Some(open);
        }
        to_value(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary folder laid out like a home folder: never the real one.
    fn home() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join("code/src")).unwrap();
        std::fs::write(home.join(".claude/.credentials.json"), "{}").unwrap();
        std::fs::write(home.join(".claude.json"), "{}").unwrap();
        std::fs::write(home.join("code/src/a.rs"), "a").unwrap();
        let home = std::fs::canonicalize(home).unwrap();
        (dir, home)
    }

    #[test]
    fn nothing_under_claude_is_readable_whatever_the_root() {
        let (_dir, home) = home();
        for rel in [
            ".claude/.credentials.json",
            ".claude",
            ".Claude/settings.json",
            ".claude.json",
            "code/.claude/settings.local.json",
        ] {
            let e = readable(&home, rel).unwrap_err();
            assert!(e.contains("`.claude"), "{rel}: {e}");
        }
        assert!(readable(&home, "code/src/a.rs").is_ok());
        assert!(readable(&home, "").is_ok(), "the home folder's listing");
        // The root is the harness's folder itself.
        let claude = home.join(".claude");
        for rel in ["", ".credentials.json", "settings.json"] {
            assert!(readable(&claude, rel).is_err(), "{rel}");
        }
        // A symlink into it.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&claude, home.join("code/cfg")).unwrap();
            let e = readable(&home, "code/cfg/.credentials.json").unwrap_err();
            assert!(e.contains("`.claude`"), "{e}");
        }
        // A Claude Code worktree is a work tree of its own.
        let wt = home.join("code/.claude/worktrees/feature");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: /elsewhere\n").unwrap();
        std::fs::write(wt.join("a.rs"), "a").unwrap();
        assert!(readable(&wt, "a.rs").is_ok());
    }
}
