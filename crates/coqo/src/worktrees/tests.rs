// SPDX-License-Identifier: Apache-2.0

//! The worktree switcher and the project rail (#92) against the daemon's
//! workspace, git and session services, with scripted agents, on a
//! fixture repository: two agents work in two worktrees of one repository
//! without touching each other's files, a worktree made outside Coqo shows
//! up, and removal never forces and never takes the main worktree. And
//! (#359) worktrees an agent makes appear live, with its work in them.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_agents::{
    AgentUpdate,
    model::{ContentBlock, Create, CreateSessionParams, Prompt, PromptParams},
    testing::{ScriptedProvider, Step},
};
use coqo_git::testing::Fixture as Repo;
use coqo_protocol::methods::{
    agents::{
        AgentState, StopReason, ToolCall, ToolCallContent, ToolCallId, ToolCallLocation,
        ToolCallStatus, ToolKind,
    },
    workspace::{WorkspaceId, WorkspaceInfo},
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Keystroke, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use tokio::sync::Notify;

use super::WorktreeSwitcher;
use crate::{
    activity::AgentActivity,
    daemon::{self, DaemonConfig},
    shell::{
        DEFAULT_WORKSPACE, Shell,
        rail::{Badge, Dot},
    },
    test_support::{AgentDaemon, TIMEOUT},
    workspace::{self, KnownWorkspaces},
};

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    daemon: AgentDaemon,
    repo: Repo,
    tmp: tempfile::TempDir,
}

/// A repository with one commit, a daemon whose "fake" agent is
/// `provider`, and a UI showing the repository.
fn open(provider: &ScriptedProvider) -> Ui {
    open_with(provider, |_| {})
}

/// [`open`], with `setup` run on the repository before the daemon starts,
/// so the UI's first look at it already sees what `setup` did.
fn open_with(provider: &ScriptedProvider, setup: impl FnOnce(&Repo)) -> Ui {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("shop"));
    repo.write("README.md", "# Shop\n");
    repo.write("src/lib.rs", "pub fn price() -> u32 { 100 }\n");
    repo.commit_all("feat: start the shop");
    setup(&repo);
    let daemon = AgentDaemon::with_review(&tmp.path().join("d"), provider);
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let (paths, folder) = (daemon.paths.clone(), repo.path().to_owned());
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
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
    let mut ui = Ui {
        cx,
        window,
        shell,
        daemon,
        repo,
        tmp,
    };
    ui.wait_for("the repository's workspace", |ui| {
        ui.current().is_some_and(|w| w.project.is_some()) && ui.shows("worktree-switcher")
    });
    ui
}

impl Ui {
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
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

    fn shows(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
    }

    fn press(&mut self, keys: &'static str) {
        self.frame(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx);
        });
    }

    fn switcher(&self) -> Entity<WorktreeSwitcher> {
        self.cx.read(|cx| self.shell.read(cx).switcher().clone())
    }

    /// The branch checked out, as the switcher's git model has it.
    fn head_branch(&self) -> Option<String> {
        let git = self.cx.read(|cx| self.switcher().read(cx).git.clone());
        self.cx.read(|cx| {
            let root = git.read(cx).roots().first()?;
            root.status.as_ref()?.head.branch.clone()
        })
    }

    fn current(&self) -> Option<WorkspaceInfo> {
        let workspaces = self.cx.read(|cx| self.shell.read(cx).workspaces().clone());
        self.cx.read(|cx| workspaces.read(cx).current().cloned())
    }

    fn current_folder(&self) -> Option<PathBuf> {
        self.current()
            .and_then(|w| w.roots.first().map(|r| PathBuf::from(&r.path)))
    }

    /// The rail's buttons, top to bottom, by name.
    fn rail_names(&self) -> Vec<String> {
        let rail = self.cx.read(|cx| self.shell.read(cx).rail().clone());
        self.cx
            .read(|cx| rail.read(cx).list(cx).into_iter().map(|p| p.name).collect())
    }

    /// The listed worktrees as `(folder name, branch, changes)`.
    fn listed(&self) -> Vec<(String, Option<String>, Option<u32>)> {
        let switcher = self.switcher();
        self.cx.read(|cx| {
            switcher
                .read(cx)
                .ordered_worktrees(cx)
                .iter()
                .map(|w| {
                    let name = Path::new(&w.path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    (name, w.branch.clone(), w.changes)
                })
                .collect()
        })
    }

    /// The strip's items, once each is on screen: branch, and whether it is
    /// the lit one.
    fn strip(&mut self) -> Vec<(String, bool)> {
        let switcher = self.switcher();
        let items = self.cx.read(|cx| switcher.read(cx).strip_items(cx));
        for ix in 0..items.len() {
            if !self.shows(("worktree-item", ix)) {
                return Vec::new();
            }
        }
        items.into_iter().map(|i| (i.branch, i.shown)).collect()
    }

    /// Close the list (and its form).
    fn close_list(&mut self) {
        let switcher = self.switcher();
        self.cx
            .update(|cx| switcher.update(cx, |s, cx| s.close(cx)));
    }

    /// Open the list and wait until it shows `count` worktrees.
    fn open_list(&mut self, count: usize) {
        if !self.cx.read(|cx| self.switcher().read(cx).is_open()) {
            self.click("worktree-switcher");
        }
        self.wait_for("the worktree list", |ui| {
            ui.shows("worktree-popover")
                && ui.cx.read(|cx| !ui.switcher().read(cx).is_busy())
                && ui.listed().len() == count
        });
    }

    /// Ask the daemon for the list again (files changed by hand aren't
    /// announced) and wait for it.
    fn refresh_list(&mut self) {
        let switcher = self.switcher();
        self.cx
            .update_window(self.window, |_, _, cx| {
                switcher.update(cx, |s, cx| s.refresh(cx));
            })
            .unwrap();
        self.wait_for("the list again", |ui| {
            ui.cx.read(|cx| !ui.switcher().read(cx).is_busy()) && ui.shows("worktree-popover")
        });
    }

    /// The row of the worktree in folder `name`.
    fn row_of(&self, name: &str) -> usize {
        self.listed()
            .iter()
            .position(|(n, _, _)| n == name)
            .unwrap_or_else(|| panic!("{name} is not listed: {:?}", self.listed()))
    }

    /// Add a worktree for `branch` through the form.
    fn add_worktree(&mut self, branch: &str, count_before: usize) {
        self.open_list(count_before);
        self.click("worktree-new");
        assert!(self.shows("worktree-new-form"));
        let input = self
            .cx
            .read(|cx| self.switcher().read(cx).form_branch())
            .unwrap();
        // The base starts as the current branch.
        assert_eq!(self.form_base().as_deref(), Some("main"));
        self.cx
            .update_window(self.window, |_, window, cx| {
                input.update(cx, |i, cx| i.set_text(branch.to_owned(), window, cx));
            })
            .unwrap();
        self.press("enter");
        let folder = branch.replace('/', "-");
        self.wait_for("the new worktree's workspace", |ui| {
            ui.current_folder()
                .is_some_and(|f| f.file_name().unwrap().to_string_lossy() == folder)
        });
        assert!(!self.shows("worktree-popover"));
    }

    /// The "New worktree" form's base.
    fn form_base(&self) -> Option<String> {
        self.cx
            .read(|cx| self.switcher().read(cx).form_base().map(str::to_owned))
    }

    /// Type `text` in the base dropdown's filter.
    fn filter_bases(&mut self, text: &str) {
        let filter = self
            .cx
            .read(|cx| self.switcher().read(cx).base_filter())
            .expect("the base dropdown is open");
        self.cx
            .update_window(self.window, |_, window, cx| {
                filter.update(cx, |i, cx| i.set_text(text.to_owned(), window, cx));
            })
            .unwrap();
    }

    /// Start a session in `workspace` (folder `cwd`) and prompt it.
    fn start_turn(&self, workspace: &WorkspaceId, cwd: &Path) {
        self.start_chat(workspace, cwd, None);
    }

    /// [`Self::start_turn`], titled `title`.
    fn start_chat(&self, workspace: &WorkspaceId, cwd: &Path, title: Option<&str>) {
        let (workspace, cwd) = (workspace.0.clone(), cwd.to_string_lossy().into_owned());
        let title = title.map(str::to_owned);
        self.daemon.with_client(async move |client| {
            let info = client
                .request::<Create>(CreateSessionParams {
                    provider: "fake".into(),
                    cwd,
                    workspace: Some(workspace),
                    title,
                    mode: None,
                    from: None,
                    parent: None,
                })
                .await
                .unwrap();
            client
                .request::<Prompt>(PromptParams {
                    session: info.id,
                    content: vec![ContentBlock::text("Change the price")],
                })
                .await
                .unwrap();
        });
    }

    /// The states of the open sessions of `workspace`.
    fn states(&self, workspace: &WorkspaceId) -> Vec<AgentState> {
        self.cx.read(|cx| {
            AgentActivity::global(cx)
                .unwrap()
                .read(cx)
                .sessions()
                .filter(|s| s.workspace.as_deref() == Some(workspace.0.as_str()))
                .map(|s| s.state)
                .collect()
        })
    }

    /// What the rail's one project button shows.
    fn project_badge(&self) -> (Option<Badge>, Option<Dot>) {
        let rail = self.cx.read(|cx| self.shell.read(cx).rail().clone());
        self.cx.read(|cx| {
            let project = rail.read(cx).list(cx).remove(0);
            let activity = AgentActivity::global(cx).unwrap().read(cx);
            let sum = project
                .workspaces
                .iter()
                .map(|w| activity.of(&w.id.0))
                .fold(Default::default(), crate::activity::WorkspaceActivity::sum);
            (Badge::of(sum), Dot::of(sum))
        })
    }
}

#[test]
fn two_agents_work_in_two_worktrees_without_interference() {
    let (a_done, b_done) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let provider = ScriptedProvider::new()
        .turn([Step::Wait(a_done.clone()), Step::Stop(StopReason::EndTurn)])
        .turn([Step::Wait(b_done.clone()), Step::Stop(StopReason::EndTurn)]);
    let mut ui = open(&provider);
    let main = ui.current().unwrap();
    assert_eq!(ui.rail_names(), ["shop"]);
    // The header names the project and the worktree's branch.
    ui.frame(|window, _| assert!(window.find("worktree-strip").visible()));
    ui.open_list(1);
    assert_eq!(
        ui.listed(),
        [("shop".to_owned(), Some("main".to_owned()), Some(0))]
    );
    assert!(
        !ui.shows(("worktree-remove", 0usize)),
        "the main worktree has no remove"
    );

    // A worktree from the switcher: its own workspace, the same project.
    ui.add_worktree("feature/discount", 1);
    let a = ui.current().unwrap();
    let a_dir = ui.current_folder().unwrap();
    assert_eq!(a.project, main.project);
    assert_eq!(
        a_dir,
        ui.tmp
            .path()
            .canonicalize()
            .unwrap()
            .join("shop-worktrees/feature-discount")
    );

    // One made outside Coqo shows up in the list; a click opens it.
    let b_dir = ui.tmp.path().join("shop-hotfix");
    let b_str = b_dir.to_str().unwrap().to_owned();
    ui.repo
        .git(&["worktree", "add", "-q", "-b", "hotfix", &b_str]);
    ui.open_list(3);
    let row = ui.row_of("shop-hotfix");
    ui.click(("worktree-row", row));
    ui.wait_for("the hand-made worktree", |ui| {
        ui.current_folder()
            .is_some_and(|f| f.ends_with("shop-hotfix"))
    });
    let b = ui.current().unwrap();
    let b_dir = b_dir.canonicalize().unwrap();
    assert_eq!(b.project, main.project);
    // Another worktree of the same repository: the list is kept, so the
    // next open shows it at once.
    assert_eq!(ui.listed().len(), 3);
    // Three workspaces, one project on the rail.
    ui.wait_for("the rail to group them", |ui| {
        ui.cx.read(|cx| {
            KnownWorkspaces::global(cx)
                .unwrap()
                .read(cx)
                .all()
                .iter()
                .filter(|w| !w.home)
                .count()
                == 3
        })
    });
    assert_eq!(ui.rail_names(), ["shop"]);

    // An agent in each; each edits its own copy while both work.
    ui.start_turn(&a.id, &a_dir);
    ui.start_turn(&b.id, &b_dir);
    ui.wait_for("both agents working", |ui| {
        ui.states(&a.id) == [AgentState::Working] && ui.states(&b.id) == [AgentState::Working]
    });
    std::fs::write(a_dir.join("src/lib.rs"), "pub fn price() -> u32 { 90 }\n").unwrap();
    std::fs::write(b_dir.join("src/lib.rs"), "pub fn price() -> u32 { 101 }\n").unwrap();
    std::fs::write(b_dir.join("CHANGELOG.md"), "Fixed rounding\n").unwrap();
    // The project's button sums both worktrees.
    ui.wait_for("the working dot", |ui| {
        ui.shows(("workspace-dot-working", 0usize))
    });
    assert_eq!(ui.project_badge(), (None, Some(Dot::Working)));

    // Switching back and forth keeps both running, and their files apart.
    for (name, dir, mine) in [
        ("feature-discount", &a_dir, "90"),
        ("shop-hotfix", &b_dir, "101"),
        ("feature-discount", &a_dir, "90"),
    ] {
        ui.open_list(3);
        let row = ui.row_of(name);
        ui.click(("worktree-row", row));
        ui.wait_for("the switch", |ui| ui.current_folder().as_ref() == Some(dir));
        assert_eq!(ui.states(&a.id), [AgentState::Working]);
        assert_eq!(ui.states(&b.id), [AgentState::Working]);
        let text = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        assert!(text.contains(mine), "{name} has its own copy: {text}");
    }
    ui.open_list(3);
    ui.wait_for("the change counts", |ui| {
        let listed = ui.listed();
        let changes = |n: &str| listed.iter().find(|(name, ..)| name == n).unwrap().2;
        changes("shop") == Some(0)
            && changes("feature-discount") == Some(1)
            && changes("shop-hotfix") == Some(2)
    });
    // Each row says what its agent does.
    let row = ui.row_of("shop-hotfix");
    assert!(ui.shows(("worktree-agent", row)));
    assert!(!ui.shows(("worktree-agent", ui.row_of("shop"))));
    assert_eq!(
        ui.repo.read("src/lib.rs"),
        "pub fn price() -> u32 { 100 }\n"
    );

    // Both finish on their own.
    a_done.notify_one();
    b_done.notify_one();
    ui.wait_for("both done", |ui| {
        ui.states(&a.id) == [AgentState::Done] && ui.states(&b.id) == [AgentState::Done]
    });
    assert_eq!(ui.project_badge(), (None, Some(Dot::Done)));
}

/// #743: the base is picked from a dropdown of the branches; a filter
/// narrows it, and a ref no branch has can still be typed.
#[test]
fn the_base_is_picked_from_a_dropdown_of_branches() {
    // The branches are made before the daemon starts: made while it runs,
    // the git model would follow `switch` a watch event later, and the form
    // could open on `release`, the branch checked out a moment before
    // (#791).
    let mut ui = open_with(&ScriptedProvider::new(), |repo| {
        repo.git(&["switch", "-c", "release"]);
        repo.write("CHANGELOG.md", "# 1.0\n");
        repo.commit_all("chore: release 1.0");
        repo.git(&["switch", "main"]);
        repo.git(&["branch", "docs"]);
    });

    ui.open_list(1);
    // The form's base is the branch the git model has checked out.
    ui.wait_for("the git status on main", |ui| {
        ui.head_branch().as_deref() == Some("main")
    });
    ui.click("worktree-new");
    assert_eq!(ui.form_base().as_deref(), Some("main"));
    assert!(!ui.shows("worktree-base-picker"));
    let create_at =
        |ui: &mut Ui| ui.frame(|window, _| window.find("worktree-create").bounds().origin);
    let create = create_at(&mut ui);
    ui.click("worktree-base");
    // Every local branch, `release` among them once the model has it.
    ui.wait_for("the branches", |ui| {
        ui.shows(("worktree-base-item", 2usize))
    });
    // It hangs over the form: Create stays where it was (#889).
    assert_eq!(create_at(&mut ui), create);

    // A filter leaves only what matches (case ignored); text that is no
    // branch's name can be used as it is (a tag, a commit).
    ui.filter_bases("REL");
    ui.wait_for("the filtered list", |ui| {
        ui.shows(("worktree-base-item", 0usize)) && !ui.shows(("worktree-base-item", 1usize))
    });
    assert!(ui.shows("worktree-base-typed"));
    ui.filter_bases("v0.9");
    ui.wait_for("only the typed ref", |ui| {
        ui.shows("worktree-base-typed") && !ui.shows(("worktree-base-item", 0usize))
    });
    ui.filter_bases("release");
    ui.wait_for("the one branch", |ui| {
        ui.shows(("worktree-base-item", 0usize)) && !ui.shows("worktree-base-typed")
    });
    ui.click(("worktree-base-item", 0usize));
    assert_eq!(ui.form_base().as_deref(), Some("release"));
    assert!(!ui.shows("worktree-base-picker"), "a pick closes it");
    assert!(ui.shows("worktree-new-form"), "and only it");

    // The base button opens the dropdown and closes it again (the click
    // that closes it doesn't reopen it).
    ui.click("worktree-base");
    ui.wait_for("the dropdown", |ui| ui.shows("worktree-base-picker"));
    ui.click("worktree-base");
    assert!(!ui.shows("worktree-base-picker"), "the button closes it");
    assert!(ui.shows("worktree-new-form"));
    // Another branch, then one low in the list, under the card's edge: each
    // is picked and the list stays (#1297: a click there closed the list).
    ui.click("worktree-base");
    ui.wait_for("the branches", |ui| {
        ui.shows(("worktree-base-item", 2usize))
    });
    ui.click(("worktree-base-item", 0usize));
    assert_eq!(ui.form_base().as_deref(), Some("docs"));
    assert!(ui.shows("worktree-new-form"), "the list stays");
    ui.click("worktree-base");
    ui.wait_for("the branches", |ui| {
        ui.shows(("worktree-base-item", 2usize))
    });
    let (item, card) = ui.frame(|window, _| {
        (
            window.find(("worktree-base-item", 2usize)).bounds(),
            window.find("worktree-popover").bounds(),
        )
    });
    assert!(item.bottom() > card.bottom(), "it hangs out of the card");
    ui.click(("worktree-base-item", 2usize));
    assert_eq!(ui.form_base().as_deref(), Some("release"));
    assert!(ui.shows("worktree-new-form"), "the list stays");
    assert!(!ui.shows("worktree-base-picker"));

    // Enter in the branch field (focused again) creates it on that base.
    let input = ui
        .cx
        .read(|cx| ui.switcher().read(cx).form_branch())
        .unwrap();
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            input.update(cx, |i, cx| i.set_text("hotfix", window, cx));
        })
        .unwrap();
    ui.press("enter");
    ui.wait_for("the new worktree's workspace", |ui| {
        ui.current_folder()
            .is_some_and(|f| f.file_name().unwrap().to_string_lossy() == "hotfix")
    });
    let folder = ui.current_folder().unwrap();
    assert!(folder.join("CHANGELOG.md").exists(), "based on release");
}

#[test]
fn base_choices_list_local_branches_then_remote_ones() {
    let branch = |name: &str, remote| coqo_protocol::methods::git::Branch {
        name: name.into(),
        remote,
        current: false,
        oid: "0".repeat(40),
        upstream: None,
        summary: String::new(),
        time: 0,
    };
    let branches = [
        branch("origin/HEAD", true),
        branch("origin/main", true),
        branch("main", false),
        branch("origin/Release-2", true),
        branch("release", false),
    ];
    assert_eq!(
        super::base_choices(&branches, ""),
        ["main", "release", "origin/main", "origin/Release-2"]
    );
    assert_eq!(
        super::base_choices(&branches, " RELEASE "),
        ["release", "origin/Release-2"]
    );
    assert!(super::base_choices(&branches, "v0.9").is_empty());
}

#[test]
fn removal_warns_never_forces_and_keeps_the_main_worktree() {
    let mut ui = open(&ScriptedProvider::new());
    // git's refusal shows in the list: `main` is checked out already.
    ui.open_list(1);
    ui.click("worktree-new");
    let input = ui
        .cx
        .read(|cx| ui.switcher().read(cx).form_branch())
        .unwrap();
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            input.update(cx, |i, cx| i.set_text("main", window, cx));
        })
        .unwrap();
    ui.click("worktree-create");
    ui.wait_for("git's refusal", |ui| ui.shows("worktree-error"));
    let error = ui
        .cx
        .read(|cx| ui.switcher().read(cx).error().map(str::to_owned))
        .unwrap();
    assert!(error.contains("main"), "{error}");
    assert!(ui.shows("worktree-new-form"), "the form stays to fix it");
    ui.press("escape");
    ui.wait_for("the form to close", |ui| !ui.shows("worktree-new-form"));

    ui.add_worktree("spike", 1);
    let spike = ui.current().unwrap();
    let spike_dir = ui.current_folder().unwrap();

    // Uncommitted work: refused, with no way to force it.
    std::fs::write(spike_dir.join("notes.txt"), "half done\n").unwrap();
    ui.open_list(2);
    let row = ui.row_of("spike");
    ui.click(("worktree-remove", row));
    ui.wait_for("the warning", |ui| ui.shows("worktree-removal"));
    let pending = ui
        .cx
        .read(|cx| ui.switcher().read(cx).pending_removal().cloned())
        .unwrap();
    assert_eq!((pending.changes, pending.unpushed), (1, 0));
    assert!(!ui.shows("worktree-remove-anyway"));
    ui.click("worktree-remove-cancel");
    assert!(!ui.shows("worktree-removal"));
    assert!(spike_dir.join("notes.txt").exists());

    // A commit no other branch has: removal waits for a confirmation.
    for args in [
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@b",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "notes",
        ],
    ] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&spike_dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    ui.open_list(2);
    let row = ui.row_of("spike");
    ui.click(("worktree-remove", row));
    ui.wait_for("the warning", |ui| ui.shows("worktree-remove-anyway"));
    let pending = ui
        .cx
        .read(|cx| ui.switcher().read(cx).pending_removal().cloned())
        .unwrap();
    assert_eq!((pending.changes, pending.unpushed), (0, 1));
    assert!(spike_dir.exists());

    // Confirmed: it goes, with its workspace, and the window shows the
    // main worktree.
    ui.click("worktree-remove-anyway");
    ui.wait_for("the main worktree", |ui| {
        ui.current_folder().as_deref() == Some(ui.repo.path())
    });
    assert!(!spike_dir.exists());
    ui.wait_for("the workspace to be forgotten", |ui| {
        ui.cx.read(|cx| {
            KnownWorkspaces::global(cx)
                .unwrap()
                .read(cx)
                .get(&spike.id)
                .is_none()
        })
    });
    assert!(
        ui.repo
            .git(&["branch", "--list", "spike"])
            .contains("spike")
    );
    ui.open_list(1);
    assert!(!ui.shows(("worktree-remove", 0usize)));
}

/// #399: Claude Code locks its agents' worktrees, and they still can be
/// removed: the row shows the lock (the reason in its tooltip), the trash
/// opens a confirmation that says an agent may be using it, and
/// "Remove anyway" unlocks and removes it, never forcing.
#[test]
fn a_locked_worktree_can_be_removed_after_confirming() {
    let mut ui = open(&ScriptedProvider::new());
    let agent_dir = ui.tmp.path().join("agent-wt");
    let dir = agent_dir.to_str().unwrap().to_owned();
    ui.repo.git(&["worktree", "add", "-q", "-b", "agent", &dir]);
    // A process that is gone, so the wording is "may".
    let reason = "claude agent agent-a5c4 (pid 999999999 start 26842)";
    ui.repo.git(&["worktree", "lock", "--reason", reason, &dir]);
    ui.open_list(2);
    let row = ui.row_of("agent-wt");
    let main_row = ui.row_of("shop");

    // The lock shows on its row only, and the main worktree has no trash.
    assert!(ui.shows(("worktree-lock", row)));
    assert!(!ui.shows(("worktree-lock", main_row)));
    assert!(!ui.shows(("worktree-remove", main_row)));
    assert!(ui.shows(("worktree-remove", row)));
    let locked = ui
        .cx
        .read(|cx| ui.switcher().read(cx).worktrees()[row].clone());
    assert!(locked.locked && locked.lock_reason.as_deref() == Some(reason));

    // The trash asks first, in words for a lock; nothing is removed yet.
    ui.click(("worktree-remove", row));
    assert!(ui.shows("worktree-removal"));
    let pending = ui
        .cx
        .read(|cx| ui.switcher().read(cx).pending_removal().cloned())
        .unwrap();
    let lock = pending.locked.clone().unwrap();
    assert_eq!(lock.reason.as_deref(), Some(reason));
    assert!(!lock.active);
    assert_eq!(
        lock.warning(),
        format!("This worktree is locked: {reason}. An agent may still be using it.")
    );
    assert!(ui.shows("worktree-remove-anyway"));
    assert!(agent_dir.exists());
    ui.click("worktree-remove-cancel");
    assert!(!ui.shows("worktree-removal"));
    assert!(agent_dir.exists());

    // Work in it still stops removal: no way to force it.
    std::fs::write(agent_dir.join("notes.txt"), "half done\n").unwrap();
    ui.refresh_list();
    let row = ui.row_of("agent-wt");
    ui.wait_for("the change count", |ui| ui.listed()[row].2 == Some(1));
    ui.click(("worktree-remove", row));
    assert!(ui.shows("worktree-removal"));
    assert!(!ui.shows("worktree-remove-anyway"));
    ui.click("worktree-remove-cancel");
    std::fs::remove_file(agent_dir.join("notes.txt")).unwrap();

    // Confirmed: unlocked and removed.
    ui.refresh_list();
    let row = ui.row_of("agent-wt");
    ui.wait_for("the change count", |ui| ui.listed()[row].2 == Some(0));
    ui.click(("worktree-remove", row));
    assert!(ui.shows("worktree-remove-anyway"));
    ui.click("worktree-remove-anyway");
    ui.wait_for("the worktree to go", |_| !agent_dir.exists());
    ui.wait_for("the list to follow", |ui| {
        ui.cx.read(|cx| !ui.switcher().read(cx).is_busy()) && ui.listed().len() == 1
    });
    assert!(!ui.shows("worktree-removal"));
    assert!(
        ui.repo
            .git(&["branch", "--list", "agent"])
            .contains("agent")
    );
}

#[test]
fn lock_wording_says_when_an_agent_is_using_the_worktree_right_now() {
    use super::LockNote;
    let note = |reason: Option<&str>, active| LockNote {
        reason: reason.map(str::to_owned),
        active,
    };
    assert_eq!(
        note(Some("claude agent x (pid 1)"), true).warning(),
        "This worktree is locked: claude agent x (pid 1). An agent is using it right now."
    );
    assert_eq!(
        note(None, false).warning(),
        "This worktree is locked. An agent may still be using it."
    );
    assert_eq!(
        note(Some("claude agent x (pid 1)"), true).tooltip(),
        "Locked: claude agent x (pid 1)"
    );
    assert_eq!(note(None, false).tooltip(), "Locked");
}

/// What the row of the worktree in folder `name` says a chat elsewhere
/// does there, if anything.
fn agent_label(ui: &mut Ui, name: &str) -> Option<String> {
    let row = ui.row_of(name);
    if !ui.shows(("worktree-visitor", row)) {
        return None;
    }
    let path = ui
        .cx
        .read(|cx| ui.switcher().read(cx).worktrees()[row].path.clone());
    ui.cx.read(|cx| {
        let activity = AgentActivity::global(cx).unwrap().read(cx);
        super::visitor(activity.sessions(), &path).map(|v| v.label)
    })
}

/// An edit of `path` by the agent (a subagent of it), completed.
fn edit(id: &str, path: &Path) -> AgentUpdate {
    let path = path.to_string_lossy().into_owned();
    AgentUpdate::ToolCall(ToolCall {
        id: ToolCallId(id.into()),
        title: format!("Edit {path}"),
        name: Some("Edit".into()),
        kind: ToolKind::Edit,
        status: ToolCallStatus::Completed,
        content: vec![ToolCallContent::Diff {
            path: path.clone(),
            old_text: Some("pub fn price() -> u32 { 100 }\n".into()),
            new_text: "pub fn price() -> u32 { 95 }\n".into(),
        }],
        locations: vec![ToolCallLocation { path, line: None }],
        raw_input: None,
        raw_output: None,
        ..Default::default()
    })
}

/// #359: the agent adds a worktree with git (as Claude Code does for an
/// `isolation: worktree` subagent): the open list shows it without a
/// reload, and nothing opens or moves. Its tool calls there mark the row
/// "working · from <chat>" until its turn ends. Removing it with git takes
/// the row away again.
#[test]
fn worktrees_an_agent_makes_appear_live_with_its_work() {
    let (made, finish) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let provider = ScriptedProvider::new();
    let mut ui = open(&provider);
    let main = ui.current().unwrap();
    let repo = ui.repo.path().canonicalize().unwrap();
    let agent = repo.join(".claude/worktrees/agent-a1b2");
    let agent_str = agent.to_str().unwrap().to_owned();
    provider.push_turn([
        // The agent makes the worktree (its shell; here, the test).
        Step::Wait(made.clone()),
        // Its subagent edits a file there.
        Step::Update(edit("t1", &agent.join("src/lib.rs"))),
        Step::Wait(finish.clone()),
        Step::Stop(StopReason::EndTurn),
    ]);
    ui.start_chat(&main.id, &repo, Some("Split the pricing"));
    ui.wait_for("the chat working", |ui| {
        ui.states(&main.id) == [AgentState::Working]
    });
    ui.open_list(1);

    // Made outside Coqo: the open list grows by itself.
    ui.repo
        .git(&["worktree", "add", "-q", "--detach", &agent_str]);
    made.notify_one();
    ui.wait_for("the agent's worktree in the list", |ui| {
        ui.listed().len() == 2
    });
    assert!(ui.shows("worktree-popover"), "the list stayed open");
    ui.row_of("agent-a1b2");
    // No workspace opened on it, and the window stayed where it was.
    assert_eq!(ui.current().unwrap().id, main.id);
    assert_eq!(
        ui.cx.read(|cx| KnownWorkspaces::global(cx)
            .unwrap()
            .read(cx)
            .all()
            .iter()
            .filter(|w| !w.home)
            .count()),
        1
    );

    // Its edit there marks the row with the chat that works in it.
    ui.wait_for("the row's agent", |ui| {
        agent_label(ui, "agent-a1b2").as_deref() == Some("Fake working · from Split the pricing")
    });
    // The work is the chat's: the project's button counts it.
    assert_eq!(ui.project_badge(), (None, Some(Dot::Working)));

    // The turn ends: the row goes quiet.
    finish.notify_one();
    ui.wait_for("the chat done", |ui| {
        ui.states(&main.id) == [AgentState::Done]
    });
    ui.wait_for("the row to go quiet", |ui| {
        agent_label(ui, "agent-a1b2").is_none()
    });

    // Removed with git: the row goes, still without a reload.
    ui.repo.git(&["worktree", "remove", &agent_str]);
    ui.wait_for("the row to go", |ui| ui.listed().len() == 1);
    assert!(ui.shows("worktree-popover"));
}

fn wt(path: &str, main: bool) -> coqo_protocol::methods::git::Worktree {
    coqo_protocol::methods::git::Worktree {
        path: path.into(),
        branch: Some(path.rsplit('/').next().unwrap().into()),
        head: None,
        main,
        locked: false,
        lock_reason: None,
        lock_pid_alive: false,
        prunable: false,
        changes: None,
    }
}

fn names(list: &[coqo_protocol::methods::git::Worktree]) -> Vec<&str> {
    list.iter()
        .map(|w| w.path.rsplit('/').next().unwrap())
        .collect()
}

#[test]
fn a_list_without_counts_keeps_the_counts_shown_until_new_ones_land() {
    use coqo_protocol::methods::git::WorktreesResult;
    let counted = |list: Vec<(&str, Option<u32>)>| WorktreesResult {
        worktrees: list
            .into_iter()
            .map(|(path, changes)| coqo_protocol::methods::git::Worktree {
                changes,
                ..wt(path, path == "/r/main")
            })
            .collect(),
        worktrees_dir: "/r-worktrees".into(),
    };
    let shown = counted(vec![
        ("/r/main", Some(2)),
        ("/r/a", Some(0)),
        ("/r/gone", Some(1)),
    ]);
    // The fast list: no counts, a new worktree, one removed.
    let fresh = counted(vec![("/r/main", None), ("/r/a", None), ("/r/new", None)]);
    let merged = super::with_counts_of(fresh.clone(), Some(&shown));
    let counts: Vec<_> = merged.worktrees.iter().map(|w| w.changes).collect();
    assert_eq!(counts, [Some(2), Some(0), None]);
    // Nothing shown before: nothing to keep.
    assert_eq!(super::with_counts_of(fresh.clone(), None), fresh);
    // The counted list wins over what was shown.
    let recount = counted(vec![
        ("/r/main", Some(5)),
        ("/r/a", Some(1)),
        ("/r/new", Some(0)),
    ]);
    assert_eq!(
        super::with_counts_of(recount.clone(), Some(&shown)),
        recount
    );
}

#[test]
fn pinned_worktrees_come_first_then_the_rest_by_last_use() {
    let list = [
        wt("/r/main", true),
        wt("/r/a", false),
        wt("/r/b", false),
        wt("/r/c", false),
        wt("/r/never", false),
    ];
    let used = |p: &str| match p {
        "/r/a" => 10,
        "/r/b" => 30,
        "/r/c" => 20,
        "/r/main" => 5,
        _ => 0,
    };
    // Nothing pinned: newest first, never-opened last (git's order kept).
    let none = super::ordered(&list, |_| false, used);
    assert_eq!(names(&none), ["b", "c", "a", "main", "never"]);
    // Pins lead, in last-use order among themselves, whatever their age.
    let pinned = super::ordered(&list, |p| p == "/r/never" || p == "/r/a", used);
    assert_eq!(names(&pinned), ["a", "never", "b", "c", "main"]);
}

#[test]
fn pins_persist_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ui/pinned-worktrees.json");
    let cx = TestAppContext::single();
    cx.update(|cx| {
        super::keep_pinned_in(file.clone(), cx);
        assert!(!super::PinnedWorktrees::is_pinned("/r/a", cx));
        super::PinnedWorktrees::toggle("/r/a", cx);
        super::PinnedWorktrees::toggle("/r/b", cx);
        super::PinnedWorktrees::toggle("/r/b", cx);
    });
    // A new process: a fresh app loads the same file.
    let again = TestAppContext::single();
    again.update(|cx| {
        super::keep_pinned_in(file.clone(), cx);
        assert!(super::PinnedWorktrees::is_pinned("/r/a", cx));
        assert!(!super::PinnedWorktrees::is_pinned("/r/b", cx));
    });
}

#[test]
fn a_long_list_scrolls_inside_a_small_window_and_the_pin_moves_a_row_up() {
    let provider = ScriptedProvider::new();
    let mut ui = open(&provider);
    let main = ui.current_folder().unwrap();
    let list = coqo_protocol::methods::git::WorktreesResult {
        worktrees: std::iter::once(wt(main.to_str().unwrap(), true))
            .chain((0..40).map(|i| wt(&format!("/elsewhere/feature-{i:02}"), false)))
            .collect(),
        worktrees_dir: "/elsewhere".into(),
    };
    let switcher = ui.switcher();
    for (w, h) in [(900., 600.), (700., 500.)] {
        ui.frame(|window, _| window.resize(size(px(w), px(h))));
        ui.cx
            .update_window(ui.window, |_, _, cx| {
                switcher.update(cx, |s, cx| s.set_for_tests(list.clone(), true, cx));
            })
            .unwrap();
        ui.wait_for("the long list", |ui| ui.shows("worktree-rows"));
        ui.frame(|window, _| {
            let view = window.viewport_size();
            let card = window.find("worktree-popover").bounds();
            let rows = window.find("worktree-rows").bounds();
            assert!(card.bottom() <= view.height, "{w}x{h}: card {card:?}");
            assert!(card.right() <= view.width, "{w}x{h}: card {card:?}");
            assert!(rows.size.height <= px(360.), "{w}x{h}: rows {rows:?}");
            // The footer ("New worktree…") is below the rows, not over them.
            let footer = window.find("worktree-new").bounds();
            assert!(
                footer.top() >= rows.bottom(),
                "{w}x{h}: {footer:?} {rows:?}"
            );
        });
    }
    // Pinning the last worktree puts it right under the main one (last
    // used ties keep git's order, main first).
    ui.frame(|window, cx| window.click(("worktree-pin", 3usize), cx));
    ui.wait_for("the pin", |ui| {
        ui.cx.read(|cx| {
            ui.switcher().read(cx).ordered_worktrees(cx)[0]
                .path
                .ends_with("feature-02")
        })
    });
}

/// A strip listing still on its way doesn't replace a list set for tests
/// (#1241): it landed after `set_for_tests` and left only the main
/// worktree, so a row the test clicked wasn't there.
#[test]
fn a_strip_listing_on_its_way_leaves_a_list_set_for_tests() {
    let mut ui = open(&ScriptedProvider::new());
    let main = ui.current_folder().unwrap();
    let list = coqo_protocol::methods::git::WorktreesResult {
        worktrees: std::iter::once(wt(main.to_str().unwrap(), true))
            .chain((0..3).map(|i| wt(&format!("/elsewhere/feature-{i:02}"), false)))
            .collect(),
        worktrees_dir: "/elsewhere".into(),
    };
    let switcher = ui.switcher();
    let repo = ui.cx.update(|cx| {
        switcher.update(cx, |s, cx| {
            s.fetch_for_strip(cx);
            s.set_for_tests(list, true, cx);
            s.repo(cx).unwrap()
        })
    });
    // A listing asked after the strip's: by its answer the strip's is in.
    let answered = {
        let call = ui.cx.update(|cx| {
            crate::daemon::Daemon::global(cx)
                .unwrap()
                .read(cx)
                .request::<coqo_protocol::methods::git::Worktrees>(
                coqo_protocol::methods::git::WorktreesParams {
                    changes: false,
                    ..repo.into()
                },
            )
        });
        let done = Rc::new(std::cell::Cell::new(false));
        let flag = done.clone();
        ui.cx
            .update(|cx| {
                cx.spawn(async move |_| {
                    call.await.unwrap();
                    flag.set(true);
                })
            })
            .detach();
        done
    };
    ui.wait_for("the later listing", |_| answered.get());
    ui.cx.run_until_parked();
    assert_eq!(ui.cx.read(|cx| switcher.read(cx).worktrees().len()), 4);
}

/// Review 2026-12-04: Enter takes the exact branch, else the typed ref, not
/// a branch that merely contains the text.
#[test]
fn enter_in_the_base_filter_never_swaps_a_typed_ref_for_a_substring_match() {
    let branch = |name: &str| coqo_protocol::methods::git::Branch {
        name: name.into(),
        remote: false,
        current: false,
        oid: "0".repeat(40),
        upstream: None,
        summary: String::new(),
        time: 0,
    };
    let branches = [branch("feature/v2-api"), branch("main")];
    assert_eq!(super::submitted_base(&branches, "v2"), "v2");
    assert_eq!(super::submitted_base(&branches, " main "), "main");
    assert_eq!(super::submitted_base(&branches, ""), "feature/v2-api");
}

/// Review 2026-12-04: a refresh while a worktree is being added must not
/// drop the add's continuation (the switch, and `busy` going back down).
#[test]
fn a_refresh_during_an_add_still_switches_to_the_new_worktree() {
    let mut ui = open(&ScriptedProvider::new());
    ui.open_list(1);
    ui.click("worktree-new");
    let input = ui
        .cx
        .read(|cx| ui.switcher().read(cx).form_branch())
        .unwrap();
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            input.update(cx, |i, cx| i.set_text("midflight", window, cx));
        })
        .unwrap();
    ui.press("enter");
    let switcher = ui.switcher();
    ui.cx
        .update(|cx| switcher.update(cx, |s, cx| s.refresh(cx)));
    // The switch, and the switcher idle again. Both are waited for: the add
    // ends before the switch, but a refresh's counts (every worktree's
    // status) may still be on their way when the folder has switched.
    ui.wait_for("the new worktree's workspace, the switcher idle", |ui| {
        ui.current_folder()
            .is_some_and(|f| f.file_name().unwrap().to_string_lossy() == "midflight")
            && !ui.cx.read(|cx| ui.switcher().read(cx).is_busy())
    });
}

/// #1230: the strip's lit item follows the window's worktree however it
/// switches: from the strip, the list, the palette's "Switch worktree" and
/// the rail. An item comes when a worktree gets a workspace and goes when
/// the worktree is removed.
#[test]
fn the_strip_follows_every_way_of_switching() {
    let mut ui = open(&ScriptedProvider::new());
    // One worktree: the project's name, its one item and the chevron (no
    // plus: the list ends with New worktree…, #1297).
    ui.wait_for("the main worktree's item", |ui| {
        ui.strip() == [("main".to_owned(), true)]
    });
    ui.frame(|window, _| {
        assert_eq!(window.find("workspace-name").label(), Some("shop"));
        assert!(window.find("worktree-switcher").visible());
        assert!(window.try_find("worktree-add").is_none());
    });
    // The list's last row opens the form.
    ui.open_list(1);
    ui.click("worktree-new");
    ui.wait_for("the form", |ui| ui.shows("worktree-new-form"));
    ui.close_list();
    // A new worktree gets an item, lit.
    ui.add_worktree("feature/strip", 1);
    let (main, feature) = (
        |shown: bool| ("main".to_owned(), shown),
        |shown: bool| ("feature/strip".to_owned(), shown),
    );
    ui.wait_for("its item, lit", |ui| {
        ui.strip() == [main(false), feature(true)]
    });

    // From the strip.
    ui.click(("worktree-item", 0usize));
    ui.wait_for("main, from the strip", |ui| {
        ui.strip() == [main(true), feature(false)]
    });
    // From the list. Its rows are as tall as their lines and never
    // overlap (#1297).
    ui.open_list(2);
    ui.frame(|window, _| {
        let (a, b) = (
            window.find(("worktree-row", 0usize)).bounds(),
            window.find(("worktree-row", 1usize)).bounds(),
        );
        assert!(a.bottom() <= b.top() + px(0.5), "{a:?} {b:?}");
        for r in [a, b] {
            assert!(r.size.height >= px(40.), "two lines: {r:?}");
        }
    });
    let row = ui.row_of("feature-strip");
    ui.click(("worktree-row", row));
    ui.wait_for("the feature, from the list", |ui| {
        ui.strip() == [main(false), feature(true)]
    });
    // From the palette's "Switch worktree".
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::SwitchWorktree), cx));
    ui.wait_for("the list, from the palette", |ui| {
        ui.shows("worktree-popover") && ui.listed().len() == 2
    });
    let row = ui.row_of("shop");
    ui.click(("worktree-row", row));
    ui.wait_for("main, from the palette", |ui| {
        ui.strip() == [main(true), feature(false)]
    });
    // From the rail: away to a folder, and back to the project's latest.
    ui.click(("worktree-item", 1usize));
    ui.wait_for("the feature", |ui| {
        ui.strip() == [main(false), feature(true)]
    });
    let other = ui.tmp.path().join("notes");
    std::fs::create_dir_all(&other).unwrap();
    let workspaces = ui.cx.read(|cx| ui.shell.read(cx).workspaces().clone());
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.open_path(other.clone(), cx)));
    ui.wait_for("the folder, in the strip's place", |ui| {
        ui.shows("folder-header") && !ui.shows("worktree-switcher")
    });
    ui.click(("workspace", 0usize));
    ui.wait_for("the feature again, from the rail", |ui| {
        ui.strip() == [main(false), feature(true)]
    });

    // Hidden with its ×, its item goes, and the window still has it in the
    // list; showing it again brings the item back (#1297). The shown and
    // the main worktree have no ×.
    ui.click(("worktree-item", 0usize));
    ui.wait_for("main", |ui| ui.strip() == [main(true), feature(false)]);
    assert!(!ui.shows(("worktree-item-hide", 0usize)));
    // The × shows while the pointer is on the pill.
    ui.frame(|window, cx| window.hover(("worktree-item", 1usize), cx));
    ui.frame(|_, _| {});
    ui.click(("worktree-item-hide", 1usize));
    ui.wait_for("the feature hidden", |ui| ui.strip() == [main(true)]);
    ui.open_list(2);
    let row = ui.row_of("feature-strip");
    ui.click(("worktree-row", row));
    ui.wait_for("the feature back, lit", |ui| {
        ui.strip() == [main(false), feature(true)]
    });
    ui.click(("worktree-item", 0usize));
    ui.wait_for("it stays", |ui| ui.strip() == [main(true), feature(false)]);

    // Removed, its item goes (the window shows the main worktree).
    ui.open_list(2);
    let row = ui.row_of("feature-strip");
    ui.click(("worktree-remove", row));
    ui.wait_for("the item to go", |ui| ui.strip() == [main(true)]);
}

/// "Pull <base> first" (#1305) starts as the setting says, flips for one
/// worktree, and its flag reaches the daemon: ticked, the new worktree
/// starts from the remote's newer commit, not the stale local base.
#[test]
fn pull_the_base_first_follows_the_setting_and_reaches_the_daemon() {
    let mut ui = open_with(&ScriptedProvider::new(), |repo| {
        let root = repo.path().parent().unwrap();
        let bare = coqo_git::testing::bare(&root.join("origin.git"));
        repo.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        repo.git(&["push", "-q", "-u", "origin", "main"]);
        // Someone else pushes a commit the local main lacks.
        let them = Repo::clone_of(&bare, &root.join("them"));
        them.write("THEIRS.md", "theirs\n");
        them.commit_all("feat: theirs");
        them.git(&["push", "-q", "origin", "main"]);
    });
    let update = |ui: &Ui| ui.cx.read(|cx| ui.switcher().read(cx).form_update_base());

    // The setting off: unticked.
    ui.cx.update(|cx| {
        crate::settings::set_local(cx, crate::settings::UPDATE_BASE_ON_NEW_WORKTREE, false)
    });
    ui.open_list(1);
    ui.wait_for("the git status on main", |ui| {
        ui.head_branch().as_deref() == Some("main")
    });
    ui.click("worktree-new");
    assert!(ui.shows("worktree-update-base"));
    assert_eq!(update(&ui), Some(false));
    ui.close_list();

    // On (the default): ticked; a click unticks it and ticks it again.
    ui.cx.update(|cx| {
        crate::settings::set_local(cx, crate::settings::UPDATE_BASE_ON_NEW_WORKTREE, true)
    });
    ui.open_list(1);
    ui.click("worktree-new");
    assert_eq!(update(&ui), Some(true));
    ui.click("worktree-update-base");
    assert_eq!(update(&ui), Some(false));
    ui.click("worktree-update-base");
    assert_eq!(update(&ui), Some(true));

    let input = ui
        .cx
        .read(|cx| ui.switcher().read(cx).form_branch())
        .unwrap();
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            input.update(cx, |i, cx| i.set_text("fresh", window, cx));
        })
        .unwrap();
    ui.press("enter");
    ui.wait_for("the new worktree's workspace", |ui| {
        ui.current_folder()
            .is_some_and(|f| f.file_name().unwrap().to_string_lossy() == "fresh")
    });
    let folder = ui.current_folder().unwrap();
    assert!(folder.join("THEIRS.md").exists(), "from the remote's main");
    assert!(
        !ui.repo.path().join("THEIRS.md").exists(),
        "the checked-out main is left alone"
    );
}
