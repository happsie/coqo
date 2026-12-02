// SPDX-License-Identifier: Apache-2.0

//! The PR view's Walkthrough tab against a `coqod` served in-process: the
//! real `prs/get`, `prs/files`, `prs/file`, `prs/walkthrough`,
//! `prs/importWalkthrough`, walkthroughs (with the git mod, for coverage)
//! and agent sessions, over a scripted code host ([`MockHost`]) and a
//! scripted agent. A local bare repository stands in for the host's git:
//! the change request's head is `refs/pull/7/head` there. `prs/checkout` is
//! a small fake that makes the worktree with plain git (the real one is
//! tested in coqod) and records why it was asked. No network, no Claude.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use coqo_agents::{
    AgentUpdate,
    model::{ContentBlock as Block, CreateSessionParams, StopReason},
    testing::{Call, ScriptedProvider, Step as Script},
};
use coqo_client::DaemonPaths;
use coqo_githost::{ChangedFile, FileStatus, ProviderKind, RepoRef as HostRepo};
use coqo_protocol::{
    Access, ErrorObject,
    methods::{
        agents::{self as agm, SessionId},
        codes,
        inbox::{ChangeRef, RepoRef},
        pr_worktree::{self as pw, CheckoutReason, LocalState, PrWorktree},
        questions::AnchorStatus,
        walkthroughs::{self as wtm, CreateParams, WalkthroughId},
        workspace::{OpenParams, WorkspaceId},
    },
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    serde_json::{Value, json},
    test::{TestAppContext, TestWindowExt as _},
};
use coqod::pr_view::testing::{Call as HostCall, MockHost, details};
use tokio::sync::Notify;

use super::{
    view::{PrTab, PrView},
    walkthrough::{PrWalkthroughPanel, ROOT, Stage, coverage_label, prompt, walkthrough_command},
};
use crate::{
    daemon::{self, DaemonConfig},
    files::editor::STEP_MARKER_BASE,
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{AgentDaemon, TIMEOUT, write},
    walkthrough::player::WalkthroughPlayer,
    workspace,
};

const BEFORE: &str = "pub fn price(units: u32) -> u32 {\n    units * 10\n}\n";
const AFTER: &str = "pub fn price(units: u32) -> u32 {\n    units * 10 - discount(units)\n}\n\npub fn discount(units: u32) -> u32 {\n    if units >= 100 {\n        units\n    } else {\n        0\n    }\n}\n";

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

pub(super) fn id() -> ChangeRef {
    ChangeRef {
        repo: RepoRef {
            provider: "github".into(),
            host: "github.com".into(),
            owner: "acme".into(),
            name: "app".into(),
        },
        number: 7,
    }
}

pub(super) fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

// ---- the fake checkout ------------------------------------------------------------

/// `prs/checkout` and `prs/localState` with plain git: the worktree of
/// #7's head, made from the clone at `clone` (not cloned while it is
/// missing), opened as a workspace. The walkthroughs' PR index too.
#[derive(Debug)]
pub(super) struct FakeWorktrees {
    clone: PathBuf,
    dir: PathBuf,
    pub(super) made: Mutex<Option<PrWorktree>>,
    reasons: Mutex<Vec<Option<CheckoutReason>>>,
}

impl FakeWorktrees {
    async fn checkout(
        &self,
        p: pw::CheckoutParams,
        workspaces: &Arc<coqod::workspace::WorkspaceService>,
    ) -> Result<pw::CheckoutResult, ErrorObject> {
        self.reasons.lock().unwrap().push(p.reason);
        if let Some(worktree) = self.made.lock().unwrap().clone() {
            return Ok(pw::CheckoutResult {
                worktree,
                created: false,
            });
        }
        if !self.clone.join(".git").exists() {
            return Err(
                ErrorObject::new(codes::PR_NOT_CLONED, "acme/app is not cloned")
                    .with_data(p.id.repo.clone()),
            );
        }
        let path = self.dir.join("acme-app-7");
        std::fs::create_dir_all(&self.dir).unwrap();
        git(&self.clone, &["fetch", "-q", "origin", "refs/pull/7/head"]);
        git(
            &self.clone,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "pr/7-volume-discount",
                path.to_str().unwrap(),
                "FETCH_HEAD",
            ],
        );
        let path = path.canonicalize().unwrap().to_string_lossy().into_owned();
        let ws = workspaces
            .open_workspace(OpenParams {
                path: Some(path.clone()),
                name: Some("#7 Volume discount".into()),
                ..OpenParams::default()
            })
            .await?;
        let worktree = PrWorktree {
            workspace: ws.id,
            path,
            branch: "pr/7-volume-discount".into(),
        };
        *self.made.lock().unwrap() = Some(worktree.clone());
        Ok(pw::CheckoutResult {
            worktree,
            created: true,
        })
    }
}

impl coqod::walkthroughs::PrIndex for FakeWorktrees {
    fn change_of(&self, workspace: &WorkspaceId, root: &Path) -> Option<ChangeRef> {
        let made = self.made.lock().unwrap();
        let w = made.as_ref()?;
        (&w.workspace == workspace || root.starts_with(&w.path)).then(id)
    }

    fn worktree_of(&self, change: &ChangeRef) -> Option<PrWorktree> {
        (*change == id())
            .then(|| self.made.lock().unwrap().clone())
            .flatten()
    }
}

// ---- the fixture ------------------------------------------------------------------

pub(super) struct Env {
    pub(super) tmp: tempfile::TempDir,
    pub(super) daemon: AgentDaemon,
    pub(super) host: Arc<MockHost>,
    pub(super) worktrees: Arc<FakeWorktrees>,
    /// Where the UI opens: a folder of its own.
    pub(super) home: PathBuf,
    /// The user's clone of acme/app (made by the test, or by the UI).
    clone: PathBuf,
    bare: PathBuf,
    pub(super) merge_base: String,
    pub(super) head: String,
}

impl Env {
    /// The host's repository with #7's head, a scripted host for it, and
    /// the daemon; the user's clone made when `cloned`.
    pub(super) fn new(provider: &ScriptedProvider, cloned: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let bare = root.join("origin.git");
        std::fs::create_dir_all(&bare).unwrap();
        git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "-q", "-b", "main"]);
        write(&seed, "src/price.rs", BEFORE);
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-q", "-m", "price"]);
        let merge_base = git(&seed, &["rev-parse", "HEAD"]);
        git(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&seed, &["push", "-q", "origin", "main"]);
        git(&seed, &["switch", "-q", "-c", "feat"]);
        write(&seed, "src/price.rs", AFTER);
        git(&seed, &["commit", "-q", "-am", "discount"]);
        let head = git(&seed, &["rev-parse", "HEAD"]);
        git(&seed, &["push", "-q", "origin", "feat:refs/pull/7/head"]);
        let code = root.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let clone = code.join("app");
        if cloned {
            git(
                &code,
                &[
                    "clone",
                    "-q",
                    bare.to_str().unwrap(),
                    clone.to_str().unwrap(),
                ],
            );
        }
        let home = root.join("home");
        write(&home, "README.md", "# home\n");

        let host = MockHost::new("github.com");
        {
            let mut s = host.script();
            let repo = HostRepo::new(ProviderKind::Github, "github.com", "acme", "app");
            let mut d = details(&repo, 7, "Volume discount");
            d.summary.head_sha.clone_from(&head);
            d.summary.clone_urls.https = Some(bare.to_string_lossy().into_owned());
            d.base_sha.clone_from(&merge_base);
            s.details.push(d);
            s.merge_base.clone_from(&merge_base);
            s.files.insert(
                7,
                vec![ChangedFile {
                    path: "src/price.rs".into(),
                    previous_path: None,
                    status: FileStatus::Modified,
                    additions: 9,
                    deletions: 1,
                    patch: Some("@@ -1,3 +1,11 @@".into()),
                }],
            );
            s.contents
                .insert(("src/price.rs".into(), merge_base.clone()), BEFORE.into());
            s.contents
                .insert(("src/price.rs".into(), head.clone()), AFTER.into());
        }
        let worktrees = Arc::new(FakeWorktrees {
            clone: clone.clone(),
            dir: root.join("pr-worktrees"),
            made: Mutex::new(None),
            reasons: Mutex::new(Vec::new()),
        });
        let registry = Arc::new(coqo_githost::registry::HostRegistry::new());
        registry.insert(Arc::clone(&host) as Arc<dyn coqo_githost::GitHost>);
        let fake = Arc::clone(&worktrees);
        let daemon = AgentDaemon::with_routes(&root.join("daemon"), provider, move |router, s| {
            let prs = coqod::pr_view::PrService::new(Arc::clone(&registry));
            if let Some(threads) = &s.threads {
                threads.attach_hosts(registry);
            }
            s.walkthroughs
                .link_attach(coqod::pr_attach::PrAttachments::new(Arc::clone(&prs))
                    as Arc<dyn coqod::walkthroughs::PrAttach>);
            s.walkthroughs
                .link_prs(Arc::clone(&fake) as Arc<dyn coqod::walkthroughs::PrIndex>);
            let router = coqod::pr_view::register(router, Arc::clone(&prs));
            let router = coqod::pr_walkthrough::register(
                router,
                coqod::pr_walkthrough::PrWalkthroughs::new(
                    prs,
                    Arc::clone(&s.walkthroughs),
                    Arc::clone(&s.workspaces),
                    Arc::clone(&fake) as Arc<dyn coqod::walkthroughs::PrIndex>,
                ),
            );
            let (checkout, workspaces) = (Arc::clone(&fake), Arc::clone(&s.workspaces));
            router
                .method_with::<pw::Checkout, _, _>(Access::daemon(), move |_, p| {
                    let (fake, workspaces) = (Arc::clone(&checkout), Arc::clone(&workspaces));
                    async move { fake.checkout(p, &workspaces).await }
                })
                .method_with::<pw::LocalStateOf, _, _>(Access::daemon(), move |_, _| {
                    std::future::ready(Ok(LocalState::None))
                })
        });
        Self {
            tmp,
            daemon,
            host,
            worktrees,
            home,
            clone,
            bare,
            merge_base,
            head,
        }
    }

    pub(super) fn reasons(&self) -> Vec<Option<CheckoutReason>> {
        self.worktrees.reasons.lock().unwrap().clone()
    }

    /// #7 checked out, as an earlier "Check out locally" left it.
    fn check_out(&self) -> PrWorktree {
        let params = pw::CheckoutParams {
            id: id(),
            reason: None,
        };
        self.daemon.with_client(async move |client| {
            client
                .request::<pw::Checkout>(params)
                .await
                .unwrap()
                .worktree
        })
    }

    /// A walkthrough of #7 published by the scripted agent in `worktree`.
    fn publish(&self, worktree: &PrWorktree) -> WalkthroughId {
        let (cwd, ws) = (worktree.path.clone(), worktree.workspace.clone());
        let session = self.daemon.with_client(async move |client| {
            client
                .request::<agm::Create>(CreateSessionParams {
                    provider: "fake".into(),
                    cwd,
                    workspace: Some(ws.0),
                    title: Some("Walkthrough of #7".into()),
                    mode: None,
                    from: None,
                })
                .await
                .unwrap()
                .id
        });
        self.publish_as(&session, &worktree.workspace)
    }

    fn publish_as(&self, session: &SessionId, workspace: &WorkspaceId) -> WalkthroughId {
        let params = CreateParams {
            workspace: workspace.clone(),
            session: session.0.clone(),
            walkthrough: draft(&self.merge_base, &self.head),
        };
        self.daemon.with_client(async move |client| {
            client.request::<wtm::Create>(params).await.unwrap().id
        })
    }
}

/// The skill's walkthrough of #7: scope `pr`, the merge base to the head.
fn draft(base: &str, head: &str) -> Value {
    json!({
        "title": "Volume discount",
        "summary": "Orders of 100 units or more are discounted.",
        "scope": { "kind": "pr", "base": base, "head": head },
        "steps": [{
            "id": "price",
            "title": "The price takes the discount off",
            "kind": "entry_point",
            "anchors": [{ "path": "src/price.rs", "start_line": 2, "end_line": 2, "text": "discount(units)" }],
            "what": "The price subtracts the discount.",
            "why": "One place computes the price.",
        }, {
            "id": "rule",
            "title": "The threshold",
            "kind": "logic",
            "anchors": [{ "path": "src/price.rs", "start_line": 5, "end_line": 11, "text": "units >= 100" }],
            "what": "100 units or more.",
            "why": "The rule from the issue.",
        }],
    })
}

// ---- the UI -----------------------------------------------------------------------

pub(super) struct Ui {
    pub(super) cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

pub(super) fn open_ui(folder: &Path, paths: &DaemonPaths) -> Ui {
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let config_paths = paths.clone();
    let folder = folder.to_path_buf();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(config_paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(Some(folder), cx);
        crate::shell::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    let mut ui = Ui { cx, window, shell };
    ui.wait_for("the workspace", |ui| {
        ui.cx.read(|cx| {
            crate::workspace::Workspaces::global(cx).is_some_and(|w| w.read(cx).current().is_some())
        })
    });
    ui
}

impl Ui {
    pub(super) fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    pub(super) fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.cx.run_until_parked();
            self.frame(|_, _| ());
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn exists(&mut self, id: &str) -> bool {
        let id = name(id);
        self.frame(|window, _| window.try_find(id).is_some())
    }

    pub(super) fn click(&mut self, id: &str) {
        let id = name(id);
        self.frame(|window, cx| window.click(id, cx));
    }

    /// #7's PR view, open in the dock.
    pub(super) fn open_pr(&mut self) -> Entity<PrView> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.frame(|window, cx| super::open(&dock, id(), window, cx))
            .expect("the PR view")
    }

    fn panel(&mut self, view: &Entity<PrView>) -> Entity<PrWalkthroughPanel> {
        self.cx.read(|cx| view.read(cx).walkthrough().clone())
    }

    fn stage(&mut self, view: &Entity<PrView>) -> Stage {
        let panel = self.panel(view);
        self.cx.read(|cx| panel.read(cx).stage().clone())
    }

    /// The tab's player, once its walkthrough is loaded.
    fn player(&mut self, view: &Entity<PrView>) -> Option<Entity<WalkthroughPlayer>> {
        let panel = self.panel(view);
        self.cx.read(|cx| {
            let player = panel.read(cx).player()?.clone();
            player.read(cx).walkthrough().is_some().then_some(player)
        })
    }

    fn playing(&mut self, view: &Entity<PrView>) -> Option<WalkthroughId> {
        let player = self.player(view)?;
        self.cx
            .read(|cx| player.read(cx).walkthrough().map(|w| w.id.clone()))
    }

    /// The lines (0-based, end exclusive) of the step markers in the
    /// player's editor of `path`, by step.
    fn marker_lines(
        &mut self,
        player: &Entity<WalkthroughPlayer>,
        path: &str,
    ) -> Vec<(u64, std::ops::Range<usize>)> {
        self.cx.read(|cx| {
            let Some(file) = player.read(cx).editor(path) else {
                return Vec::new();
            };
            let Some(code) = file.read(cx).editor() else {
                return Vec::new();
            };
            let mut lines: Vec<_> = code
                .read(cx)
                .marker_lines(cx)
                .into_iter()
                .filter(|(id, _)| *id >= STEP_MARKER_BASE)
                .map(|(id, lines)| ((id - STEP_MARKER_BASE) / 16, lines))
                .collect();
            lines.sort_by_key(|(step, _)| *step);
            lines
        })
    }
}

pub(super) fn working(release: &Arc<Notify>) -> Vec<Script> {
    vec![
        Script::Update(AgentUpdate::AgentMessageChunk(Block::text(
            "Reading the diff.",
        ))),
        Script::Wait(Arc::clone(release)),
        Script::Stop(StopReason::EndTurn),
    ]
}

// ---- pure -------------------------------------------------------------------------

#[test]
fn the_prompt_names_the_command_or_the_method_the_scope_and_both_commits() {
    let command = prompt(
        &id(),
        "Volume discount",
        "mb1",
        "hd2",
        Some("coqo:walkthrough"),
    );
    assert!(
        command.starts_with("/coqo:walkthrough pull request acme/app#7"),
        "{command}"
    );
    assert!(command.contains("scope `pr` with base mb1 (the merge base) and head hd2"));
    assert!(command.contains("git diff -U0 mb1 hd2"));
    // No command: the method in words, no skill named (#641).
    let words = prompt(&id(), "Volume discount", "mb1", "hd2", None);
    assert!(!words.starts_with('/'));
    assert!(words.contains("scope `pr` with base mb1"), "{words}");
    assert!(words.contains("publish_walkthrough"), "{words}");
    assert!(words.contains(wtm::SCHEMA_URI), "{words}");
    assert!(words.contains("trivial_hunks"), "{words}");
    assert!(words.contains("COVERAGE INCOMPLETE"), "{words}");
    assert!(!words.contains("skill"), "{words}");
    assert!(!words.contains("{schema}"), "{words}");

    // The provider's command, while the session advertises it or has sent
    // no commands yet; never one it doesn't have.
    let named = agm::ProviderRoles {
        walkthrough_command: Some("coqo:walkthrough".into()),
        ..agm::ProviderRoles::default()
    };
    let advertised = |names: &[&str]| -> Vec<agm::AvailableCommand> {
        names
            .iter()
            .map(|n| agm::AvailableCommand {
                name: (*n).into(),
                description: String::new(),
                input_hint: None,
            })
            .collect()
    };
    assert_eq!(walkthrough_command(&named, &[]), Some("coqo:walkthrough"));
    assert_eq!(
        walkthrough_command(&named, &advertised(&["review", "coqo:walkthrough"])),
        Some("coqo:walkthrough")
    );
    assert_eq!(walkthrough_command(&named, &advertised(&["review"])), None);
    let none = agm::ProviderRoles::default();
    assert_eq!(
        walkthrough_command(&none, &advertised(&["coqo:walkthrough"])),
        None
    );

    let c: wtm::WalkthroughCoverage =
        serde_json::from_value(json!({"total": 14, "covered": 11, "trivial": 1})).unwrap();
    assert_eq!(coverage_label(&c), "12 of 14 hunks covered");
}

#[test]
fn the_walkthrough_tab_has_no_key_hints() {
    let source = include_str!("walkthrough.rs");
    for hint in ["Enter", "Esc", "Ctrl", "Cmd", "press", "⌘", "Shift"] {
        let found = source
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .filter(|l| l.contains('"'))
            .find(|l| l.contains(hint));
        assert!(
            found.is_none(),
            "a key hint in the Walkthrough tab: {found:?}"
        );
    }
}

// ---- generating -------------------------------------------------------------------

#[test]
fn generate_checks_out_then_starts_a_session_in_the_worktree_then_plays_on_publish() {
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn(working(&release));
    let env = Env::new(&provider, true);
    let mut ui = open_ui(&env.home, &env.daemon.paths);
    let view = ui.open_pr();
    ui.click("pr-tab-walkthrough");
    ui.wait_for("the offer", |ui| ui.exists("pr-walkthrough-none"));
    assert_eq!(ui.cx.read(|cx| view.read(cx).tab()), PrTab::Walkthrough);
    assert!(env.reasons().is_empty(), "looking checks nothing out");

    ui.click("pr-walkthrough-generate");
    ui.wait_for("the agent writing", |ui| {
        ui.stage(&view) == Stage::Generating && ui.exists("pr-walkthrough-chat")
    });
    // 1. The checkout, for the walkthrough.
    assert_eq!(env.reasons(), [Some(CheckoutReason::Walkthrough)]);
    let worktree = env.worktrees.made.lock().unwrap().clone().unwrap();
    // 2. A session in the worktree, asked to walk through the change.
    let calls = provider.calls();
    let started = calls.iter().find_map(|c| match c {
        Call::Start { cwd, .. } => Some(cwd.clone()),
        _ => None,
    });
    assert_eq!(started.as_deref(), Some(worktree.path.as_str()));
    let asked = calls
        .iter()
        .find_map(|c| match c {
            Call::Prompt(blocks) => blocks.iter().find_map(|b| match b {
                Block::Text { text } => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
        .expect("the prompt");
    assert!(asked.contains("publish_walkthrough"), "{asked}");
    assert!(
        asked.contains(&format!(
            "base {} (the merge base) and head {}",
            env.merge_base, env.head
        )),
        "{asked}"
    );
    let panel = ui.panel(&view);
    let writer = ui
        .cx
        .read(|cx| panel.read(cx).writer().cloned())
        .expect("the session");
    assert_eq!(writer.workspace, worktree.workspace);
    assert_eq!(writer.agent, "Fake agent");
    assert!(ui.exists("pr-walkthrough-progress"));

    // 3. Published: it plays in the tab.
    let published = env.publish_as(&writer.session, &worktree.workspace);
    ui.wait_for("the player", |ui| {
        ui.playing(&view).as_ref() == Some(&published)
    });
    ui.wait_for("the coverage", |ui| ui.exists("pr-walkthrough-coverage"));
    assert!(!ui.exists("pr-walkthrough-outdated"));
    release.notify_one();
    drop(env.tmp);
}

#[test]
fn a_pr_that_is_not_cloned_offers_to_clone_then_carries_on() {
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn(working(&release));
    let env = Env::new(&provider, false);
    let mut ui = open_ui(&env.home, &env.daemon.paths);
    let view = ui.open_pr();
    ui.click("pr-tab-walkthrough");
    ui.wait_for("the offer", |ui| ui.exists("pr-walkthrough-generate"));
    ui.click("pr-walkthrough-generate");
    ui.wait_for("the clone offer", |ui| ui.exists("pr-walkthrough-clone"));
    assert_eq!(ui.stage(&view), Stage::NotCloned);
    assert!(provider.calls().is_empty(), "no session without the code");

    ui.click("pr-walkthrough-clone");
    ui.wait_for("the folder picker", |ui| ui.cx.did_prompt_for_paths());
    let parent = env.clone.parent().unwrap().to_path_buf();
    ui.cx
        .simulate_path_prompt_response(move |_| Some(vec![parent]));
    ui.wait_for("the agent writing", |ui| {
        ui.stage(&view) == Stage::Generating
    });
    // Cloned from the host's URL, then checked out again.
    let origin = git(&env.clone, &["remote", "get-url", "origin"]);
    assert_eq!(Path::new(&origin), env.bare);
    assert_eq!(
        env.reasons(),
        [
            Some(CheckoutReason::Walkthrough),
            Some(CheckoutReason::Walkthrough)
        ]
    );
    assert!(
        provider
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Start { .. }))
    );
    release.notify_one();
}

// ---- playing ----------------------------------------------------------------------

#[test]
fn an_existing_walkthrough_plays_with_its_anchors_on_the_heads_lines() {
    let provider = ScriptedProvider::new();
    let env = Env::new(&provider, true);
    let worktree = env.check_out();
    let published = env.publish(&worktree);
    let mut ui = open_ui(&env.home, &env.daemon.paths);
    let view = ui.open_pr();
    ui.wait_for("the header", |ui| ui.exists("pr-open-walkthrough"));

    // "Open walkthrough" opens the tab and plays it.
    ui.click("pr-open-walkthrough");
    ui.wait_for("the player", |ui| {
        ui.playing(&view).as_ref() == Some(&published)
    });
    assert_eq!(ui.cx.read(|cx| view.read(cx).tab()), PrTab::Walkthrough);
    let player = ui.player(&view).unwrap();
    let (w, workspace) = ui.cx.read(|cx| {
        let p = player.read(cx);
        (p.walkthrough().cloned().unwrap(), p.workspace().clone())
    });
    // In the change request's worktree, at its head.
    assert_eq!(workspace, worktree.workspace);
    assert_eq!(
        w.pr.as_ref().map(|p| p.head_sha.as_str()),
        Some(env.head.as_str())
    );
    for (step, line) in [(0, 1), (1, 4)] {
        let r = w.steps[step].anchors[0].resolution.unwrap();
        assert_eq!(r.status, AnchorStatus::Exact, "step {step}");
        assert_eq!(r.range.unwrap().start.line, line, "step {step}");
    }
    // The markers are on those lines of the head's file.
    ui.wait_for("the step markers", |ui| {
        ui.marker_lines(&player, "src/price.rs") == [(0, 1..2), (1, 4..11)]
    });
    let text = ui.cx.read(|cx| {
        let file = player.read(cx).editor("src/price.rs").unwrap().read(cx);
        file.editor().unwrap().read(cx).text(cx)
    });
    assert_eq!(text, AFTER);
    // The coverage of the change request's diff.
    ui.wait_for("the coverage", |ui| ui.exists("pr-walkthrough-coverage"));
    let coverage = w.coverage.unwrap();
    assert!(coverage.is_complete() && coverage.total > 0, "{coverage:?}");
    assert!(!ui.exists("pr-walkthrough-outdated"));
    // Playing needed no new checkout.
    assert_eq!(env.reasons(), [None]);
}

#[test]
fn a_walkthrough_made_for_an_older_head_says_so_and_still_plays() {
    let provider = ScriptedProvider::new();
    let env = Env::new(&provider, true);
    let worktree = env.check_out();
    let published = env.publish(&worktree);
    // The author pushed again since.
    env.host.script().details[0].summary.head_sha = "f".repeat(40);
    let mut ui = open_ui(&env.home, &env.daemon.paths);
    let view = ui.open_pr();
    ui.click("pr-tab-walkthrough");
    ui.wait_for("the player", |ui| {
        ui.playing(&view).as_ref() == Some(&published)
    });
    ui.wait_for("the notice", |ui| {
        ui.exists("pr-walkthrough-outdated") && ui.exists("pr-walkthrough-regenerate")
    });
    assert!(ui.exists(ROOT));
}

// ---- attached to the PR (#234) ------------------------------------------------------

#[test]
fn the_first_post_to_the_pr_asks_in_the_page_then_says_where_it_went() {
    let provider = ScriptedProvider::new();
    let env = Env::new(&provider, true);
    let worktree = env.check_out();
    // The workspace opted in to attaching walkthroughs to the PR.
    let ws = worktree.workspace.clone();
    env.daemon.with_client(async move |client| {
        client
            .request::<coqo_protocol::methods::workspace::SetState>(
                coqo_protocol::methods::workspace::SetStateParams {
                    id: ws,
                    key: wtm::STORAGE_STATE_KEY.into(),
                    value: json!("pr"),
                },
            )
            .await
            .unwrap();
    });
    let published = env.publish(&worktree);
    let posts = |env: &Env| {
        env.host
            .calls()
            .iter()
            .filter(|c| matches!(c, HostCall::PostComment(_) | HostCall::EditComment(..)))
            .count()
    };
    assert_eq!(posts(&env), 0, "nothing is posted before the user agrees");

    let mut ui = open_ui(&env.home, &env.daemon.paths);
    let view = ui.open_pr();
    ui.click("pr-tab-walkthrough");
    ui.wait_for("the player", |ui| {
        ui.playing(&view).as_ref() == Some(&published)
    });
    // The question is in the page, naming the pull request.
    ui.wait_for("the question", |ui| ui.exists("walkthrough-attach"));
    assert!(!ui.exists("walkthrough-pr-comment"));
    assert_eq!(posts(&env), 0);

    ui.click("walkthrough-attach-post");
    ui.wait_for("where it went", |ui| ui.exists("walkthrough-pr-comment"));
    assert!(!ui.exists("walkthrough-attach"), "asked once");
    assert_eq!(posts(&env), 1);
    let player = ui.player(&view).unwrap();
    let storage = ui.cx.read(|cx| {
        player
            .read(cx)
            .walkthrough()
            .map(|w| (w.storage.mode, w.storage.path.clone()))
    });
    let (mode, path) = storage.unwrap();
    assert_eq!(mode, wtm::StorageMode::Pr);
    assert!(path.unwrap().contains("/pull/7#issuecomment-"));
}

#[test]
fn the_attach_question_has_no_key_hints() {
    let source = include_str!("../walkthrough/player.rs");
    let start = source.find("fn render_attach_ask").unwrap();
    let end = source[start..].find("fn attach(").unwrap() + start;
    for hint in ["Enter", "Esc", "Ctrl", "Cmd", "press", "⌘", "Shift"] {
        let found = source[start..end]
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .filter(|l| l.contains('"'))
            .find(|l| l.contains(hint));
        assert!(found.is_none(), "a key hint in the question: {found:?}");
    }
}
