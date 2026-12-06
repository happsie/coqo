// SPDX-License-Identifier: Apache-2.0

//! The mod API's writes (#938, ADR 0055 "Trust and permissions"): what a
//! mod may change, each kind behind its own permission the user granted.
//!
//! - **`workspace.write`**: `fs/create`, `fs/rename`, `fs/copy`,
//!   `fs/delete` (to the trash only: `permanent` is refused), `fs/restore`,
//!   served by the router as the file tree's are, and `mod/writeFile`,
//!   served here through [`BufferService::write_whole_confined`] with the
//!   buffer origin `mod` (id: the mod's id).
//! - **`git.write`**: `git/stage`, `git/unstage` and `git/commit` (not
//!   `amend`), served by the router.
//! - **`questions.write`**: `mod/createQuestion` and `mod/closeQuestion`
//!   through the questions service, the mod as the author. The user's
//!   answer or dismissal goes back to the mod as `question/answered`.
//! - **`alerts.raise`**: `mod/raiseAlert` and `mod/resolveAlert`, as the
//!   alert source `mod.<id>` titled with the mod's name. At most
//!   [`MAX_MOD_ALERTS`] standing and [`MAX_MOD_RAISES_PER_MINUTE`] raised a
//!   minute.
//!
//! **Paths are checked before any handler runs** ([`ModWrites::check`],
//! [`checked_path`]): every path a write names must be relative (or, for
//! `mod/writeFile`, absolute inside a root), have no `..`, no component in
//! [`PROTECTED_NAMES`], and resolve, through symlinks, inside the root it
//! names without leading into a protected folder, git's own folder
//! whatever its name (`.bare`), or an in-tree `core.hooksPath`; the root's
//! own path counts too ([`enclosing`]). Direct writes never name a harness
//! file ([`HARNESS_FILES`](modapi::HARNESS_FILES)); proposals may (#1025).
//! A refusal is `MOD_FORBIDDEN` with the reason. The routes' own root
//! checks stay as a second line.
//!
//! **The write lands where the check approved** (#1031, #1072): the
//! checked path is real and symlink-free, and it is acted on with no
//! symlink followed anywhere on it, through its folder's handle
//! ([`confined`](crate::confined)), so a folder swapped for a symlink after
//! the check refuses the write. That holds for `mod/writeFile`, accepted
//! proposals and the `fs/*` writes, which are served here, in-process, on
//! the checked paths ([`acting`]) with the file tree's confined operations
//! (`Roots::confined`), not passed on to the router. Left: the OS trash
//! takes a path, re-checked against its folder's handle right before; and
//! `git/stage`/`git/unstage` go to the router (they write only the index).
//!
//! - **Reads** that name a path never reach under `.claude` or a
//!   `.claude.json` ([`reads`]), and `search/run` never searches there.
//!
//! - **`edits.propose`**: `mod/proposeEdit` and `mod/withdrawProposal`
//!   ([`proposals`]): nothing is written unless the user accepts the edit
//!   in Coqo's diff view.
//!
//! The services are built after the mod host starts mods, so they are set
//! once the daemon has them ([`ModWrites::set`]); a write before then is an
//! internal error ("The daemon is starting").

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use coqo_kernel::contrib::AlertSource;
use coqo_kernel::{ContributionId, ContributionPoint as _, ProviderId, points};
use coqo_protocol::methods::alerts::{AlertTarget, FileLocation};
use coqo_protocol::methods::buffer::Origin;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::questions::{Question, QuestionStatus};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_protocol::methods::{fs, git as gm};
use coqo_protocol::modapi::{
    self, Allowed, AllowedKind, CloseQuestionParams, CloseQuestionResult, CreateQuestionParams,
    CreateQuestionResult, MAX_ALERT_KEY, MAX_MOD_ALERTS, MAX_MOD_RAISES_PER_MINUTE, ModAlertLink,
    ModForbidden, RaiseAlertParams, RaiseAlertResult, ResolveAlertParams, ResolveAlertResult,
    WRITE_PERMISSIONS, WriteFileParams, WriteFileResult, harness_file, protected_name,
};
use coqo_protocol::modwire::{QuestionAnswered, QuestionAnsweredParams};
use coqo_protocol::{ErrorObject, Method as _};
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{ModConn, ModLaunch, ModLifecycle};
use crate::alerts::{AlertService, NewAlert};
use crate::buffers::{BufferService, WholeWrite};
use crate::git::GitService;
use crate::path_moves::PathMoves;
use crate::questions::{ModQuestions, QuestionService};
use crate::workspace::WorkspaceService;

pub mod proposals;
pub mod reads;

pub use proposals::{ALERT_SOURCE as PROPOSAL_ALERTS, register as register_proposals};

/// How long a raise counts towards [`MAX_MOD_RAISES_PER_MINUTE`].
const RAISE_WINDOW: Duration = Duration::from_secs(60);

/// The services the writes go through.
#[derive(Debug, Clone)]
pub struct WriteServices {
    /// Workspaces and their roots.
    pub workspaces: Arc<WorkspaceService>,
    /// Open buffers, for `mod/writeFile`.
    pub buffers: Arc<BufferService>,
    /// Git, for the repository of a root (`git/stage` paths).
    pub git: Arc<GitService>,
    /// Questions.
    pub questions: Arc<QuestionService>,
    /// Alerts.
    pub alerts: Arc<AlertService>,
    /// What follows a renamed path (open tabs, threads, …), for `fs/rename`.
    pub moves: Arc<PathMoves>,
}

/// The mod API's writes. Shared by the API, the questions service and the
/// mods' lifecycle.
#[derive(Default)]
pub struct ModWrites {
    services: OnceLock<WriteServices>,
    /// Mods' names by id: from the list at start and the manifests of the
    /// processes that connect.
    names: Mutex<HashMap<String, String>>,
    /// Each running mod's process.
    conns: Mutex<HashMap<String, Weak<ModConn>>>,
    /// When each mod raised its latest alerts.
    raises: Mutex<HashMap<String, VecDeque<Instant>>>,
    /// Raises are checked against the limits one at a time.
    raising: tokio::sync::Mutex<()>,
    /// Proposed edits (`edits.propose`).
    proposals: proposals::Proposals,
}

impl fmt::Debug for ModWrites {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModWrites")
            .field("set", &self.services.get().is_some())
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn parse<P: DeserializeOwned>(method: &str, params: Option<&Value>) -> Result<P, ErrorObject> {
    serde_json::from_value(params.cloned().unwrap_or(Value::Null))
        .map_err(|e| ErrorObject::invalid_params(format!("invalid params for {method}: {e}")))
}

fn to_value(v: impl Serialize) -> Result<Value, ErrorObject> {
    serde_json::to_value(v).map_err(|e| ErrorObject::internal(e.to_string()))
}

/// `MOD_FORBIDDEN` for `method` of `permission`, with `reason`.
fn refused(method: &str, permission: &str, reason: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::MOD_FORBIDDEN, reason.into()).with_data(ModForbidden {
        method: method.to_owned(),
        permission: Some(permission.to_owned()),
    })
}

/// The alert source of the mod `id`.
pub fn alert_source(id: &str) -> String {
    format!("mod.{id}")
}

fn shown(path: &str) -> String {
    path.escape_debug().to_string()
}

/// Where `path` really is: through every symlink, as far as it exists; a
/// name that doesn't exist yet keeps its place under its real folder.
/// A symlink that leads nowhere can't be resolved.
fn resolve(path: &Path) -> Result<PathBuf, io::Error> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => std::fs::canonicalize(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => Ok(resolve(parent)?.join(name)),
            _ => Err(e),
        },
        Err(e) => Err(e),
    }
}

/// What a path is checked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    /// A direct write: never a harness file ([`HARNESS_FILES`](modapi::HARNESS_FILES)).
    Write,
    /// A proposal the user reviews: harness files too.
    Propose,
}

/// The real location of `rel`, a `/`-separated path relative to `base` (a
/// folder of `root`, both canonical), if a mod may write there; else why
/// not. With `whole_root`, `rel` may name the root itself (`""`, `.`).
///
/// Refused: an absolute path, `..`, a NUL, a component in
/// [`PROTECTED_NAMES`](modapi::PROTECTED_NAMES), a path whose real
/// location (after symlinks) is outside `root` or in a protected folder of
/// it, and a symlink that leads nowhere.
pub fn checked_path(
    root: &Path,
    base: &Path,
    rel: &str,
    whole_root: bool,
    intent: Intent,
) -> Result<PathBuf, String> {
    let s = shown(rel);
    if rel.contains('\0') {
        return Err(format!("`{s}` has a NUL character"));
    }
    if rel.starts_with('/') || rel.starts_with('\\') || Path::new(rel).has_root() {
        return Err(format!(
            "`{s}` is absolute: give a path relative to the root"
        ));
    }
    let mut lexical = base.to_path_buf();
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if let Some(p) = protected_name(&name) {
                    return Err(format!("`{s}` is in `{p}`, which mods never write"));
                }
                if intent == Intent::Write
                    && let Some(h) = harness_file(&name)
                {
                    return Err(steers(&s, h));
                }
                lexical.push(name.as_ref());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!("`{s}` has `..`: name the path without it"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "`{s}` is absolute: give a path relative to the root"
                ));
            }
        }
    }
    let real = resolve(&lexical).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => format!("`{s}` is a symlink that leads nowhere"),
        _ => format!("`{s}` can't be resolved: {e}"),
    })?;
    let Ok(inside) = real.strip_prefix(root) else {
        return Err(format!("`{s}` leads outside the workspace's root"));
    };
    for component in inside.components() {
        let name = component.as_os_str().to_string_lossy();
        if let Some(p) = protected_name(&name) {
            return Err(format!("`{s}` leads into `{p}`, which mods never write"));
        }
        if intent == Intent::Write
            && let Some(h) = harness_file(&name)
        {
            return Err(steers(&s, h));
        }
    }
    if inside.as_os_str().is_empty() && !whole_root {
        return Err(format!("`{s}` is the root itself"));
    }
    // The root's own path: a root that is a protected folder or git's own,
    // or is inside one.
    if let Some(what) = enclosing(root, protected_name, true) {
        return Err(format!(
            "`{s}` is in the root {}, which is in {what}, which mods never write",
            root.display()
        ));
    }
    // Git's own folders by what they hold, not their name: a bare
    // repository beside its worktrees (`.bare`), one kept anywhere in the
    // tree.
    for dir in real.ancestors().take_while(|d| *d != root) {
        if coqo_git::is_git_dir(dir) {
            return Err(format!(
                "`{s}` is in git's own folder `{}`, which mods never write",
                rel_of(root, dir)
            ));
        }
    }
    // The hooks `core.hooksPath` names, when they are in the tree.
    if let Some(hooks) = hooks_of(&real)
        && real.starts_with(&hooks)
    {
        return Err(format!(
            "`{s}` is in the repository's hooks folder (`core.hooksPath`), which mods never write"
        ));
    }
    Ok(real)
}

/// Where an `fs/*` write acts for `rel` (checked already): its folder's
/// real, symlink-free path relative to `root`, with its own name, which the
/// operation never follows (renaming a link renames the link). With
/// `follow`, the whole path's real one: a folder the operation acts in
/// (`fs/copy`'s `dir`). The confined operations open exactly this, so they
/// act where the check approved (#1072).
pub(crate) fn acting(root: &Path, rel: &str, follow: bool) -> Result<String, String> {
    if follow {
        return checked_path(root, root, rel, true, Intent::Write).map(|real| rel_of(root, &real));
    }
    let comps: Vec<&str> = rel
        .split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .collect();
    let Some((name, parents)) = comps.split_last() else {
        return Ok(String::new());
    };
    let parent = checked_path(root, root, &parents.join("/"), true, Intent::Propose)?;
    let mut out = rel_of(root, &parent);
    if !out.is_empty() {
        out.push('/');
    }
    out.push_str(name);
    Ok(out)
}

/// Why a direct write of `s`, the harness file `h`, is refused.
fn steers(s: &str, h: &str) -> String {
    format!(
        "`{s}` is `{h}`, which steers agents: a mod changes it only through a proposal the user accepts (`mod/proposeEdit`)"
    )
}

/// What `path`, or a folder above it, is that a mod may not touch: a name
/// `name_of` knows, or (with `git_dirs`) git's own folder; looked for from
/// `path` up to the nearest folder that is a work tree's top (it holds a
/// `.git`), above which is another project (a worktree Claude Code made
/// under `.claude/worktrees/` is a work tree of its own).
pub(crate) fn enclosing(
    path: &Path,
    name_of: fn(&str) -> Option<&'static str>,
    git_dirs: bool,
) -> Option<String> {
    for dir in path.ancestors() {
        if let Some(p) = dir.file_name().and_then(|n| name_of(&n.to_string_lossy())) {
            return Some(format!("`{p}`"));
        }
        if git_dirs && coqo_git::is_git_dir(dir) {
            return Some(format!("git's own folder `{}`", dir.display()));
        }
        if std::fs::symlink_metadata(dir.join(".git")).is_ok() {
            break;
        }
    }
    None
}

/// The real hooks folder `core.hooksPath` names for the repository `real`
/// is in, if one is set.
fn hooks_of(real: &Path) -> Option<PathBuf> {
    let dir = real
        .ancestors()
        .find(|d| std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()))?;
    let hooks = coqo_git::hooks_path(dir)?;
    resolve(&hooks).ok()
}

/// Most entries [`protected_within`] looks at in one folder tree.
pub const MAX_CHECKED_ENTRIES: usize = 100_000;

/// Whether the folder tree at `real` (named `rel`) has nothing protected in
/// it, so moving, copying or deleting it touches no `.git`, `.coqo` or
/// `.claude`. A file passes; symlinks are looked at, not followed. A tree
/// of more than [`MAX_CHECKED_ENTRIES`] entries is refused.
pub fn protected_within(real: &Path, rel: &str) -> Result<(), String> {
    let s = shown(rel);
    if let Some(hooks) = hooks_of(real)
        && hooks != real
        && hooks.starts_with(real)
    {
        return Err(format!(
            "`{s}` has the repository's hooks folder (`core.hooksPath`) in it, which mods never write"
        ));
    }
    let mut queue = vec![real.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = queue.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let entries = std::fs::read_dir(&dir).map_err(|e| format!("`{s}` can't be read: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("`{s}` can't be read: {e}"))?;
            seen += 1;
            if seen > MAX_CHECKED_ENTRIES {
                return Err(format!(
                    "`{s}` has more than {MAX_CHECKED_ENTRIES} entries to check"
                ));
            }
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(p) = protected_name(&name) {
                let inside = rel_of(real, &path);
                return Err(format!(
                    "`{s}` has `{inside}` in it, and mods never write `{p}`"
                ));
            }
            if let Some(h) = harness_file(&name) {
                let inside = rel_of(real, &path);
                return Err(format!(
                    "`{s}` has `{inside}` in it: `{h}` steers agents, so a mod changes it only through a proposal the user accepts"
                ));
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if coqo_git::is_git_dir(&path) {
                    let inside = rel_of(real, &path);
                    return Err(format!(
                        "`{s}` has `{inside}` in it, which is git's own folder, and mods never write it"
                    ));
                }
                queue.push(path);
            }
        }
    }
    Ok(())
}

/// `/`-separated `path` relative to `root`.
fn rel_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Whether a mod that raised at `recent` (the latest first out) and has
/// `standing` alerts may raise under `key` at `now`; if so, `now` is
/// recorded. At most [`MAX_MOD_RAISES_PER_MINUTE`] in [`RAISE_WINDOW`],
/// and [`MAX_MOD_ALERTS`] standing (replacing one is fine).
fn admit_raise(
    recent: &mut VecDeque<Instant>,
    now: Instant,
    standing: &[String],
    key: &str,
) -> Result<(), String> {
    while recent
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= RAISE_WINDOW)
    {
        recent.pop_front();
    }
    if recent.len() >= MAX_MOD_RAISES_PER_MINUTE {
        return Err(format!(
            "It raised {MAX_MOD_RAISES_PER_MINUTE} alerts in the last minute"
        ));
    }
    if !standing.iter().any(|k| k == key) && standing.len() >= MAX_MOD_ALERTS {
        return Err(format!("It has {MAX_MOD_ALERTS} open alerts already"));
    }
    recent.push_back(now);
    Ok(())
}

impl ModWrites {
    /// Serve the writes through `services`, once the daemon built them.
    pub fn set(&self, services: WriteServices) {
        if self.services.set(services).is_err() {
            tracing::warn!(target: "mod", "the mods' write services are set already");
            return;
        }
        // Mods that connected before: their alert sources.
        let running: Vec<Arc<ModConn>> = lock(&self.conns)
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        for conn in running {
            self.contribute_source(conn.launch());
        }
    }

    fn services(&self) -> Result<&WriteServices, ErrorObject> {
        self.services
            .get()
            .ok_or_else(|| ErrorObject::internal("The daemon is starting"))
    }

    /// The mod `id` is named `name` (from the list at start).
    pub fn name_known(&self, id: &str, name: &str) {
        lock(&self.names).insert(id.to_owned(), name.to_owned());
    }

    /// A mod process finished its handshake.
    pub fn connected(&self, conn: &Arc<ModConn>) {
        let launch = conn.launch();
        self.name_known(&launch.id, &launch.manifest.name);
        lock(&self.conns).insert(launch.id.clone(), Arc::downgrade(conn));
        if self.services.get().is_some() {
            self.contribute_source(launch);
        }
    }

    /// A mod process went.
    pub fn disconnected(&self, conn: &Arc<ModConn>) {
        let mut conns = lock(&self.conns);
        let ours = conns
            .get(conn.id())
            .is_some_and(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(conn)));
        if ours {
            conns.remove(conn.id());
        }
    }

    /// Contribute the alert source of `launch`'s mod, if it may raise
    /// alerts: `mod.<id>`, titled with its name.
    fn contribute_source(&self, launch: &ModLaunch) {
        if !launch
            .granted
            .iter()
            .any(|p| p.id() == modapi::ALERTS_RAISE)
        {
            return;
        }
        let Some(registry) = self.services.get().and_then(|s| s.alerts.contributions()) else {
            return;
        };
        let source = alert_source(&launch.id);
        let (Ok(id), Ok(provider)) = (
            source.parse::<ContributionId>(),
            source.parse::<ProviderId>(),
        ) else {
            tracing::warn!(target: "mod", id = %launch.id, "a mod id that isn't an alert source id");
            return;
        };
        let value = AlertSource {
            id: id.clone(),
            name: launch.manifest.name.clone(),
            description: launch.manifest.description.clone(),
        };
        if let Err(e) = registry.contribute(&points::AlertSources::id(), provider, id, value) {
            tracing::warn!(target: "mod", id = %launch.id, error = %e, "can't contribute a mod's alert source");
        }
    }

    /// Withdraw the alert source of the mod `id`.
    fn withdraw_source(&self, id: &str) {
        let Some(registry) = self.services.get().and_then(|s| s.alerts.contributions()) else {
            return;
        };
        let source = alert_source(id);
        if let (Ok(cid), Ok(provider)) = (
            source.parse::<ContributionId>(),
            source.parse::<ProviderId>(),
        ) {
            registry.withdraw(&points::AlertSources::id(), &provider, &cid);
        }
    }

    /// Resolve every alert of the mod `id`.
    fn resolve_alerts(&self, id: &str) {
        let Some(services) = self.services.get() else {
            return;
        };
        match services.alerts.resolve_all(&alert_source(id)) {
            Ok(0) => {}
            Ok(n) => tracing::debug!(target: "mod", %id, resolved = n, "resolved a mod's alerts"),
            Err(e) => {
                tracing::warn!(target: "mod", %id, error = %e, "can't resolve a mod's alerts")
            }
        }
    }

    // ---- the gate's path checks --------------------------------------------

    /// The real folder of root `root` of `workspace`.
    async fn root(&self, workspace: &WorkspaceId, root: RootId) -> Result<PathBuf, ErrorObject> {
        let roots = self.services()?.workspaces.roots(workspace.clone()).await?;
        let (_, path) = roots
            .into_iter()
            .find(|(id, _)| *id == root)
            .ok_or_else(|| {
                ErrorObject::new(
                    codes::UNKNOWN_ROOT,
                    format!("workspace {workspace} has no root {root}"),
                )
            })?;
        std::fs::canonicalize(&path).map_err(|e| {
            ErrorObject::new(
                codes::NOT_FOUND,
                format!("root {root} of workspace {workspace} can't be read: {e}"),
            )
        })
    }

    /// The real top folder of the repository of root `root` of
    /// `workspace`, which may be above the root.
    async fn workdir(&self, workspace: &WorkspaceId, root: RootId) -> Result<PathBuf, ErrorObject> {
        let workdir = self
            .services()?
            .git
            .with_repo(workspace, root, |repo| Ok(repo.workdir().to_path_buf()))
            .await?;
        Ok(std::fs::canonicalize(&workdir).unwrap_or(workdir))
    }

    /// Check what the router write `allowed` would change, before the call
    /// goes on: every path it names, and the options a mod may not use.
    /// A router read's paths are checked by [`check_read`](Self::check_read)
    /// (#1025); topics and mod-only methods pass. `Some`: the write was
    /// served here, on the checked paths, through handles (the `fs/*`
    /// writes, #1072); `None`: it goes on to the router.
    pub async fn check(
        &self,
        allowed: &Allowed,
        params: Option<&Value>,
    ) -> Result<Option<Value>, ErrorObject> {
        if allowed.kind != AllowedKind::Method {
            return Ok(None);
        }
        if !WRITE_PERMISSIONS.contains(&allowed.permission) {
            return self.check_read(allowed, params).await.map(|()| None);
        }
        let (name, permission) = (allowed.name, allowed.permission);
        let paths = |root: &Path, base: &Path, list: &[(&str, bool)]| {
            for (rel, whole_root) in list {
                checked_path(root, base, rel, *whole_root, Intent::Write)
                    .map_err(|reason| refused(name, permission, reason))?;
            }
            Ok::<(), ErrorObject>(())
        };
        // What a move, copy or delete takes along: nothing protected.
        let within = |root: PathBuf, rel: String| async move {
            let real = checked_path(&root, &root, &rel, false, Intent::Write)
                .map_err(|reason| refused(name, permission, reason))?;
            tokio::task::spawn_blocking(move || protected_within(&real, &rel))
                .await
                .map_err(|e| ErrorObject::internal(format!("the path check failed: {e}")))?
                .map_err(|reason| refused(name, permission, reason))
        };
        let acting = |root: &Path, rel: &str, follow: bool| {
            acting(root, rel, follow).map_err(|reason| refused(name, permission, reason))
        };
        match name {
            fs::Create::NAME => {
                let mut p: fs::CreateParams = parse(name, params)?;
                let root = self.root(&p.workspace, p.root).await?;
                paths(&root, &root, &[(&p.path, false)])?;
                p.path = acting(&root, &p.path, false)?;
                let done = self.services()?.workspaces.create_entry_as(p, true).await?;
                to_value(done).map(Some)
            }
            fs::Rename::NAME => {
                let mut p: fs::RenameParams = parse(name, params)?;
                let root = self.root(&p.workspace, p.root).await?;
                paths(&root, &root, &[(&p.from, false), (&p.to, false)])?;
                within(root.clone(), p.from.clone()).await?;
                p.from = acting(&root, &p.from, false)?;
                p.to = acting(&root, &p.to, false)?;
                let s = self.services()?;
                let done =
                    crate::file_ops::rename(&s.workspaces, &s.buffers, &s.moves, p, true).await?;
                to_value(done).map(Some)
            }
            fs::CopyEntry::NAME => {
                let mut p: fs::CopyParams = parse(name, params)?;
                let root = self.root(&p.workspace, p.root).await?;
                paths(&root, &root, &[(&p.from, false), (&p.dir, true)])?;
                within(root.clone(), p.from.clone()).await?;
                p.from = acting(&root, &p.from, false)?;
                p.dir = acting(&root, &p.dir, true)?;
                let done = self.services()?.workspaces.copy_entry_as(p, true).await?;
                to_value(done).map(Some)
            }
            fs::Delete::NAME => {
                let p: fs::DeleteParams = parse(name, params)?;
                if p.permanent {
                    return Err(refused(
                        name,
                        permission,
                        "A mod can't delete for good (`permanent`): its deletes go to the trash",
                    ));
                }
                let root = self.root(&p.workspace, p.root).await?;
                paths(&root, &root, &[(&p.path, false)])?;
                within(root.clone(), p.path.clone()).await?;
                let mut p = p;
                p.path = acting(&root, &p.path, false)?;
                let done = self.services()?.workspaces.delete_entry_as(p, true).await?;
                to_value(done).map(Some)
            }
            fs::Restore::NAME => {
                let mut p: fs::RestoreParams = parse(name, params)?;
                let root = self.root(&p.workspace, p.root).await?;
                paths(&root, &root, &[(&p.path, false)])?;
                p.path = acting(&root, &p.path, false)?;
                let done = self
                    .services()?
                    .workspaces
                    .restore_entry_as(p, true)
                    .await?;
                to_value(done).map(Some)
            }
            gm::Stage::NAME | gm::Unstage::NAME => {
                let p: gm::StageParams = parse(name, params)?;
                let root = self.root(&p.workspace, p.root).await?;
                // Repository-relative paths: from the repository's folder,
                // which may be above the root.
                let workdir = self.workdir(&p.workspace, p.root).await?;
                let list: Vec<(&str, bool)> = p.paths.iter().map(|p| (p.as_str(), true)).collect();
                paths(&root, &workdir, &list).map(|()| None)
            }
            gm::Commit::NAME => {
                let p: gm::CommitParams = parse(name, params)?;
                if p.amend {
                    return Err(refused(
                        name,
                        permission,
                        "A mod can't amend a commit (`amend`): it may only commit what is staged",
                    ));
                }
                Ok(None)
            }
            // A write the table gained without a check here is refused, so
            // nothing unchecked reaches a handler.
            other => Err(refused(
                other,
                permission,
                format!("`{other}` has no path check, so no mod may call it"),
            )),
        }
    }

    // ---- the mod-only methods ----------------------------------------------

    /// Serve the mod-only write `name` for the mod of `conn`. `None`: not
    /// one of the writes.
    pub async fn call(
        &self,
        conn: &ModConn,
        name: &str,
        params: Option<&Value>,
    ) -> Option<Result<Value, ErrorObject>> {
        let result = match name {
            modapi::WriteFile::NAME => self.write_file(conn, parse(name, params)).await,
            modapi::CreateQuestion::NAME => self.create_question(conn, parse(name, params)).await,
            modapi::CloseQuestion::NAME => self.close_question(conn, parse(name, params)).await,
            modapi::RaiseAlert::NAME => self.raise_alert(conn, parse(name, params)).await,
            modapi::ResolveAlert::NAME => self.resolve_alert(conn, parse(name, params)),
            modapi::ProposeEdit::NAME => self.propose(conn, parse(name, params)).await,
            modapi::WithdrawProposal::NAME => self.withdraw(conn, parse(name, params)),
            _ => return None,
        };
        Some(result)
    }

    /// `mod/writeFile`.
    async fn write_file(
        &self,
        conn: &ModConn,
        p: Result<WriteFileParams, ErrorObject>,
    ) -> Result<Value, ErrorObject> {
        let p = p?;
        let name = modapi::WriteFile::NAME;
        let permission = modapi::WORKSPACE_WRITE;
        let services = self.services()?;
        let roots = services.workspaces.roots(p.workspace.clone()).await?;
        let mut real_roots = Vec::new();
        for (id, path) in roots {
            if p.root.is_none_or(|r| r == id) {
                real_roots.push(std::fs::canonicalize(&path).unwrap_or(path));
            }
        }
        if real_roots.is_empty() {
            return Err(ErrorObject::new(
                codes::UNKNOWN_ROOT,
                match p.root {
                    Some(root) => format!("workspace {} has no root {root}", p.workspace),
                    None => format!("workspace {} has no roots", p.workspace),
                },
            ));
        }
        let given = Path::new(&p.path);
        let (root, rel) = if given.is_absolute() {
            // Absolute: inside one of the roots, as written; `..` and
            // symlinks are checked on what is left.
            if given.components().any(|c| c == Component::ParentDir) {
                return Err(refused(
                    name,
                    permission,
                    format!("`{}` has `..`: name the path without it", shown(&p.path)),
                ));
            }
            // As written, or with its folder's real path (a root under a
            // symlinked folder, such as macOS's `/var`).
            let real_parent = match (given.parent(), given.file_name()) {
                (Some(parent), Some(file)) => resolve(parent).ok().map(|p| p.join(file)),
                _ => None,
            };
            let found = std::iter::once(given.to_path_buf())
                .chain(real_parent)
                .find_map(|candidate| {
                    real_roots.iter().find_map(|root| {
                        candidate
                            .strip_prefix(root)
                            .ok()
                            .map(|rest| (root.clone(), rest.to_string_lossy().into_owned()))
                    })
                });
            found.ok_or_else(|| {
                refused(
                    name,
                    permission,
                    format!("`{}` is outside the workspace's roots", shown(&p.path)),
                )
            })?
        } else {
            (real_roots.swap_remove(0), p.path.clone())
        };
        let real = checked_path(&root, &root, &rel, false, Intent::Write)
            .map_err(|reason| refused(name, permission, reason))?;
        let write = services
            .buffers
            .write_whole_confined(
                &p.workspace,
                &Origin::of_mod(conn.id()),
                real.clone(),
                p.text,
            )
            .await?;
        tracing::debug!(target: "mod", id = %conn.id(), path = %real.display(), "a mod wrote a file");
        to_value(WriteFileResult {
            path: rel_of(&root, &real),
            buffer: matches!(write, WholeWrite::Buffer { .. }),
        })
    }

    /// `mod/createQuestion`.
    async fn create_question(
        &self,
        conn: &ModConn,
        p: Result<CreateQuestionParams, ErrorObject>,
    ) -> Result<Value, ErrorObject> {
        let p = p?;
        let question = self
            .services()?
            .questions
            .create_for_mod(conn.id(), p)
            .await?;
        to_value(CreateQuestionResult {
            question: question.id,
        })
    }

    /// `mod/closeQuestion`.
    async fn close_question(
        &self,
        conn: &ModConn,
        p: Result<CloseQuestionParams, ErrorObject>,
    ) -> Result<Value, ErrorObject> {
        let p = p?;
        let closed = self
            .services()?
            .questions
            .close_for_mod(conn.id(), p.question)
            .await
            .map_err(|e| {
                if e.code == codes::MOD_FORBIDDEN {
                    refused(
                        modapi::CloseQuestion::NAME,
                        modapi::QUESTIONS_WRITE,
                        e.message,
                    )
                } else {
                    e
                }
            })?;
        to_value(CloseQuestionResult { closed })
    }

    /// `mod/raiseAlert`.
    async fn raise_alert(
        &self,
        conn: &ModConn,
        p: Result<RaiseAlertParams, ErrorObject>,
    ) -> Result<Value, ErrorObject> {
        let p = p?;
        let services = self.services()?;
        let launch = conn.launch();
        let id = conn.id();
        if p.key.is_empty() || p.key.len() > MAX_ALERT_KEY {
            return Err(ErrorObject::invalid_params(format!(
                "an alert key has 1 to {MAX_ALERT_KEY} bytes"
            )));
        }
        if p.title.trim().is_empty() {
            return Err(ErrorObject::invalid_params("the alert has no title"));
        }
        let target = match p.link {
            None => None,
            Some(ModAlertLink::Tab { tab, params }) => {
                if !launch.manifest.tabs.iter().any(|t| t.id == tab) {
                    return Err(ErrorObject::invalid_params(format!(
                        "`{}` isn't one of the mod's tabs",
                        shown(&tab)
                    )));
                }
                Some(AlertTarget::ModTab {
                    mod_id: id.to_owned(),
                    tab,
                    params,
                })
            }
            Some(ModAlertLink::File { root, path, line }) => {
                if p.workspace.is_none() {
                    return Err(ErrorObject::invalid_params(
                        "a file link needs the alert's workspace",
                    ));
                }
                Some(AlertTarget::File {
                    location: FileLocation { root, path, line },
                })
            }
        };
        let source = alert_source(id);
        let _one = self.raising.lock().await;
        let standing = services
            .alerts
            .standing_keys(&source)
            .map_err(|e| ErrorObject::new(codes::STORAGE_ERROR, format!("alerts store: {e}")))?;
        admit_raise(
            lock(&self.raises).entry(id.to_owned()).or_default(),
            Instant::now(),
            &standing,
            &p.key,
        )
        .map_err(|why| ErrorObject::new(codes::MOD_BUSY, why))?;
        self.contribute_source(launch);
        let raised = services
            .alerts
            .raise(NewAlert {
                source,
                key: p.key,
                workspace: p.workspace,
                session: None,
                kind: p.level,
                title: p.title,
                body: p.body,
                target,
            })
            .map_err(|e| ErrorObject::new(codes::STORAGE_ERROR, format!("alerts store: {e}")))?;
        to_value(RaiseAlertResult {
            raised: raised.is_some(),
        })
    }

    /// `mod/resolveAlert`.
    fn resolve_alert(
        &self,
        conn: &ModConn,
        p: Result<ResolveAlertParams, ErrorObject>,
    ) -> Result<Value, ErrorObject> {
        let p = p?;
        let resolved = self
            .services()?
            .alerts
            .resolve(&alert_source(conn.id()), &p.key)
            .map_err(|e| ErrorObject::new(codes::STORAGE_ERROR, format!("alerts store: {e}")))?;
        to_value(ResolveAlertResult {
            resolved: resolved.is_some(),
        })
    }
}

impl ModLifecycle for ModWrites {
    fn turned_off(&self, id: &str) -> BoxFuture<'static, ()> {
        self.resolve_alerts(id);
        self.withdraw_all(id);
        Box::pin(std::future::ready(()))
    }

    fn removed(&self, id: &str) -> BoxFuture<'static, ()> {
        self.resolve_alerts(id);
        self.withdraw_all(id);
        self.withdraw_source(id);
        lock(&self.raises).remove(id);
        let questions = self.services.get().map(|s| Arc::clone(&s.questions));
        let id = id.to_owned();
        Box::pin(async move {
            if let Some(questions) = questions {
                questions.close_all_of_mod(&id).await;
            }
        })
    }
}

impl ModQuestions for ModWrites {
    fn name(&self, id: &str) -> Option<String> {
        lock(&self.names).get(id).cloned()
    }

    /// The mod's running process hears it, found by the mod's id: the
    /// host registers a process before it reads anything the process sent
    /// after its `initialize` answer, so a question asked first is answered
    /// on it too (#1010). A mod that isn't running doesn't hear it.
    fn closed(&self, question: &Question) {
        let conn = lock(&self.conns)
            .get(&question.session.0)
            .and_then(Weak::upgrade);
        let Some(conn) = conn else {
            tracing::debug!(target: "mod", id = %question.session, question = %question.id, "the mod isn't running to hear its answer");
            return;
        };
        let answer = (question.status == QuestionStatus::Answered)
            .then(|| question.answer.clone())
            .flatten();
        conn.notify_typed::<QuestionAnswered>(QuestionAnsweredParams {
            question: question.id,
            answer,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(dir.path().join("outside")).unwrap();
        std::fs::write(root.join("src/a.rs"), "a").unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        (dir, root)
    }

    #[test]
    fn paths_inside_the_root_pass() {
        let (_dir, root) = tree();
        let ok = |rel: &str| checked_path(&root, &root, rel, false, Intent::Write);
        assert_eq!(ok("src/a.rs").unwrap(), root.join("src/a.rs"));
        assert_eq!(ok("./src//a.rs").unwrap(), root.join("src/a.rs"));
        assert_eq!(ok("new/deep/b.rs").unwrap(), root.join("new/deep/b.rs"));
        assert_eq!(ok(".github/ci.yml").unwrap(), root.join(".github/ci.yml"));
        assert_eq!(ok(".gitignore").unwrap(), root.join(".gitignore"));
        assert!(ok("").is_err(), "the root itself");
        assert_eq!(
            checked_path(&root, &root, "", true, Intent::Write).unwrap(),
            root
        );
        assert_eq!(
            checked_path(&root, &root, ".", true, Intent::Write).unwrap(),
            root
        );
    }

    #[test]
    fn lexical_refusals() {
        let (_dir, root) = tree();
        for (rel, why) in [
            ("/etc/passwd", "absolute"),
            ("../outside/x", "`..`"),
            ("src/../../outside/x", "`..`"),
            ("src/../a.rs", "`..`"),
            (".git/config", "`.git`"),
            ("sub/.git", "`.git`"),
            (".GIT/HEAD", "`.git`"),
            (".git./HEAD", "`.git`"),
            (".coqo/settings.toml", "`.coqo`"),
            (".claude/settings.json", "`.claude`"),
            ("a/.Claude/hooks.json", "`.claude`"),
            ("a\0b", "NUL"),
        ] {
            let e = checked_path(&root, &root, rel, false, Intent::Write).unwrap_err();
            assert!(e.contains(why), "{rel}: {e}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_followed() {
        let (dir, root) = tree();
        let link = |name: &str, to: &Path| std::os::unix::fs::symlink(to, root.join(name)).unwrap();
        link("out", &dir.path().join("outside"));
        link("git", &root.join(".git"));
        link("nowhere", &dir.path().join("missing"));
        link("inside", &root.join("src"));
        for (rel, why) in [
            ("out", "outside"),
            ("out/new.txt", "outside"),
            ("git/config", "`.git`"),
            ("git", "`.git`"),
            ("nowhere", "leads nowhere"),
        ] {
            let e = checked_path(&root, &root, rel, false, Intent::Write).unwrap_err();
            assert!(e.contains(why), "{rel}: {e}");
        }
        assert_eq!(
            checked_path(&root, &root, "inside/a.rs", false, Intent::Write).unwrap(),
            root.join("src/a.rs")
        );
    }

    #[test]
    fn a_tree_with_something_protected_in_it_is_refused() {
        let (dir, root) = tree();
        std::fs::create_dir_all(root.join("vendor/lib/.git")).unwrap();
        std::fs::create_dir_all(root.join("proj/deep/.Claude")).unwrap();
        std::fs::create_dir_all(root.join("wt")).unwrap();
        std::fs::write(root.join("wt/.git"), "gitdir: /x\n").unwrap();
        std::fs::create_dir_all(root.join("plain/sub")).unwrap();
        std::fs::write(root.join("plain/sub/f.txt"), "f").unwrap();
        for (rel, inside) in [
            ("vendor", "lib/.git"),
            ("proj", "deep/.Claude"),
            ("wt", ".git"),
        ] {
            let e = protected_within(&root.join(rel), rel).unwrap_err();
            assert!(e.contains(inside), "{rel}: {e}");
        }
        assert!(protected_within(&root.join("plain"), "plain").is_ok());
        assert!(protected_within(&root.join("src/a.rs"), "src/a.rs").is_ok());
        // A symlink to a protected folder is a link, not the folder.
        #[cfg(unix)]
        {
            std::fs::create_dir_all(root.join("links")).unwrap();
            std::os::unix::fs::symlink(root.join(".git"), root.join("links/to-git")).unwrap();
            assert!(protected_within(&root.join("links"), "links").is_ok());
        }
        drop(dir);
    }

    /// `git args` in `dir`, with no config from the machine.
    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn refused(root: &Path, rel: &str, why: &str) {
        let e = checked_path(root, root, rel, false, Intent::Write).unwrap_err();
        assert!(e.contains(why), "{rel}: {e}");
    }

    /// The bare-repository-and-worktrees layout: `.git` is a file that
    /// points at `./.bare`, a folder no name check knows (#1025).
    #[test]
    fn a_bare_repository_beside_its_worktrees_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        git(&proj, &["init", "-q", "--bare", ".bare"]);
        std::fs::write(proj.join(".git"), "gitdir: ./.bare\n").unwrap();
        git(
            &proj,
            &["worktree", "add", "-q", "--orphan", "-b", "main", "main"],
        );
        std::fs::write(proj.join("main/a.rs"), "a").unwrap();
        let proj = std::fs::canonicalize(&proj).unwrap();
        for rel in [
            ".bare/hooks/pre-commit",
            ".bare/config",
            ".bare/worktrees/main/HEAD",
            ".bare",
        ] {
            refused(&proj, rel, "git's own folder");
        }
        assert_eq!(
            checked_path(&proj, &proj, "main/a.rs", false, Intent::Write).unwrap(),
            proj.join("main/a.rs")
        );
        // The worktree as the root: its git dir is outside it anyway.
        let main = proj.join("main");
        assert!(checked_path(&main, &main, "a.rs", false, Intent::Write).is_ok());
        // The bare repository itself as a root.
        let bare = proj.join(".bare");
        refused(&bare, "hooks/pre-commit", "git's own folder");
        refused(&bare, "new.txt", "git's own folder");
        // What a move or delete takes along: a bare repository inside.
        let e = protected_within(&proj, "proj").unwrap_err();
        assert!(e.contains(".bare") || e.contains(".git"), "{e}");
        std::fs::create_dir_all(dir.path().join("store")).unwrap();
        git(
            &dir.path().join("store"),
            &["init", "-q", "--bare", "repo.git"],
        );
        let store = std::fs::canonicalize(dir.path().join("store")).unwrap();
        let e = protected_within(&store, "store").unwrap_err();
        assert!(e.contains("repo.git"), "{e}");
    }

    /// `core.hooksPath` inside the tree (husky's `.husky/_`) runs on every
    /// commit, so it is git's own too (#1025).
    #[test]
    fn an_in_tree_hooks_path_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join(".husky/_")).unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["config", "core.hooksPath", ".husky/_"]);
        std::fs::write(root.join(".husky/_/pre-commit"), "#!/bin/sh\n").unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        refused(&root, ".husky/_/pre-commit", "hooks");
        refused(&root, ".husky/_/post-checkout", "hooks");
        refused(&root, ".husky/_", "hooks");
        let e = protected_within(&root.join(".husky"), ".husky").unwrap_err();
        assert!(e.contains("hooks"), "{e}");
        assert!(checked_path(&root, &root, "src/a.rs", false, Intent::Write).is_ok());
    }

    /// A root that is itself a protected folder, or inside one (#1025).
    #[test]
    fn a_root_in_a_protected_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".claude/projects/x")).unwrap();
        std::fs::write(home.join(".claude/settings.json"), "{}").unwrap();
        let claude = std::fs::canonicalize(home.join(".claude")).unwrap();
        refused(&claude, "settings.json", "`.claude`");
        refused(&claude, "hooks/new.sh", "`.claude`");
        let deep = std::fs::canonicalize(home.join(".claude/projects/x")).unwrap();
        refused(&deep, "a.txt", "`.claude`");
        let coqo = home.join("p/.coqo");
        std::fs::create_dir_all(&coqo).unwrap();
        refused(
            &std::fs::canonicalize(&coqo).unwrap(),
            "run.toml",
            "`.coqo`",
        );
        // A worktree Claude Code made under `.claude/worktrees/` is a work
        // tree of its own: what is above it doesn't count.
        let wt = home.join("repo/.claude/worktrees/feature");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: /elsewhere\n").unwrap();
        let wt = std::fs::canonicalize(&wt).unwrap();
        assert!(checked_path(&wt, &wt, "src/a.rs", false, Intent::Write).is_ok());
        let sub = wt.join("src");
        assert!(checked_path(&sub, &sub, "a.rs", false, Intent::Write).is_ok());
    }

    /// Files that steer agents: never a direct write, a proposal is fine
    /// (#1025).
    #[test]
    fn harness_files_need_a_proposal() {
        let (_dir, root) = tree();
        std::fs::write(root.join("CLAUDE.md"), "be nice").unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/AGENTS.md"), "a").unwrap();
        for rel in [
            "CLAUDE.md",
            "claude.md",
            "CLAUDE.local.md",
            "docs/AGENTS.md",
            "new/AGENTS.md",
            ".mcp.json",
            ".claude.json",
        ] {
            refused(&root, rel, "proposal");
            assert!(
                checked_path(&root, &root, rel, false, Intent::Propose).is_ok(),
                "{rel}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("CLAUDE.md"), root.join("notes.md")).unwrap();
            refused(&root, "notes.md", "proposal");
        }
        // Moving, copying or deleting a folder with one in it.
        let e = protected_within(&root.join("docs"), "docs").unwrap_err();
        assert!(e.contains("AGENTS.md"), "{e}");
    }

    #[test]
    fn raises_are_limited_per_minute_and_by_what_stands() {
        let start = Instant::now();
        let mut recent = VecDeque::new();
        let none: Vec<String> = Vec::new();
        for i in 0..MAX_MOD_RAISES_PER_MINUTE {
            let at = start + Duration::from_secs(i as u64);
            admit_raise(&mut recent, at, &none, "k").unwrap();
        }
        let e = admit_raise(&mut recent, start + Duration::from_secs(30), &none, "k").unwrap_err();
        assert!(e.contains("last minute"), "{e}");
        // The first one is a minute old: room for one.
        admit_raise(&mut recent, start + RAISE_WINDOW, &none, "k").unwrap();
        assert!(admit_raise(&mut recent, start + RAISE_WINDOW, &none, "k").is_err());

        // Twenty standing: a new key waits; one of them may be replaced.
        let standing: Vec<String> = (0..MAX_MOD_ALERTS).map(|i| format!("k{i}")).collect();
        let mut recent = VecDeque::new();
        let e = admit_raise(&mut recent, start, &standing, "new").unwrap_err();
        assert!(e.contains("open alerts"), "{e}");
        assert!(recent.is_empty(), "a refused raise isn't counted");
        admit_raise(&mut recent, start, &standing, "k3").unwrap();
        admit_raise(&mut recent, start, &standing[1..], "new").unwrap();
    }

    /// Where an `fs/*` write acts (#1072): its folder's real path, its own
    /// name not followed.
    #[cfg(unix)]
    #[test]
    fn fs_writes_act_on_the_real_folder_and_the_name_as_given() {
        let (_dir, root) = tree();
        std::os::unix::fs::symlink(root.join("src"), root.join("inside")).unwrap();
        std::os::unix::fs::symlink(root.join("src/a.rs"), root.join("src/link.rs")).unwrap();
        let at = |rel: &str, follow: bool| acting(&root, rel, follow).unwrap();
        assert_eq!(at("inside/a.rs", false), "src/a.rs");
        assert_eq!(at("./inside//new/b.rs", false), "src/new/b.rs");
        assert_eq!(at("src/link.rs", false), "src/link.rs");
        assert_eq!(at("inside/link.rs", false), "src/link.rs");
        assert_eq!(at("a.txt", false), "a.txt");
        assert_eq!(at("inside", true), "src");
        assert_eq!(at("", true), "");
        assert_eq!(at("inside", false), "inside");
    }

    #[test]
    fn a_base_below_the_root_stays_inside_it() {
        let (dir, root) = tree();
        // The repository's folder above a root that is a sub-folder.
        let repo = std::fs::canonicalize(dir.path()).unwrap();
        assert!(checked_path(&root, &repo, "root/src/a.rs", true, Intent::Write).is_ok());
        let e = checked_path(&root, &repo, "outside/x", true, Intent::Write).unwrap_err();
        assert!(e.contains("outside"), "{e}");
        let e = checked_path(&root, &repo, ".", true, Intent::Write).unwrap_err();
        assert!(e.contains("outside"), "{e}");
    }
}
