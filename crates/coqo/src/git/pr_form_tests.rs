// SPDX-License-Identifier: Apache-2.0

//! The Git pane's "Create pull request" form (#756) against the daemon's
//! git, `prs/target` and `prs/create` routes, a scripted agent and a
//! scripted code host, on a clone whose GitHub `origin` is rewritten by
//! `insteadOf` to a bare repository on disk (so pushes work offline).

use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_agents::{
    AgentUpdate,
    testing::{Call, ScriptedProvider, Step, test_config_options, test_modes},
};
use coqo_git::testing::{Fixture as Repo, bare};
use coqo_githost::{GitHost, NewChange, ProviderKind, RepoRef, registry::HostRegistry};
use coqo_protocol::methods::agents::{ContentBlock, StopReason};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Keystroke, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use coqod::pr_view::testing::{Call as HostCall, MockHost, details};

use super::{
    model::{GitModelEvent, RemoteOp},
    pane::GitPane,
    pr_form::{PrForm, Step as FormStep, Target},
};
use crate::{
    daemon::{self, DaemonConfig},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{AgentDaemon, TIMEOUT},
    workspace,
};

const URL: &str = "https://github.com/acme/checkout-service.git";
const TITLE: &str = "Add a loyalty discount";
const BODY: &str = "Members get **5%** off.\n\n- Tested with the new unit test.";

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    host: Arc<MockHost>,
    me: Repo,
    _daemon: AgentDaemon,
    _tmp: tempfile::TempDir,
}

/// The user's clone on `loyalty`, two commits past `origin/main`, not
/// pushed; `signed_in`: an account for github.com.
fn open(provider: &ScriptedProvider, signed_in: bool) -> Ui {
    let tmp = tempfile::tempdir().unwrap();
    let remote = bare(&tmp.path().join("checkout-service.git"));
    let them = Repo::init(&tmp.path().join("them"));
    them.write("README.md", "# checkout\n");
    them.commit_all("initial");
    them.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    them.git(&["push", "-q", "-u", "origin", "main"]);
    let me = Repo::init(&tmp.path().join("checkout-service"));
    me.git(&["remote", "add", "origin", URL]);
    let rewrite = format!("url.{}.insteadOf", remote.to_str().unwrap());
    me.git(&["config", &rewrite, URL]);
    me.git(&["fetch", "-q", "origin"]);
    me.git(&["checkout", "-q", "-B", "main", "origin/main"]);
    me.git(&["remote", "set-head", "origin", "main"]);
    me.git(&["checkout", "-q", "-b", "loyalty"]);
    me.write("discount.txt", "5%\n");
    me.commit_all("feat: loyalty discount\n\nMembers get 5% off.");
    me.write("discount.txt", "5% for members\n");
    me.commit_all("test: cover the discount");

    let host = MockHost::new("github.com");
    let hosts = Arc::new(HostRegistry::new());
    if signed_in {
        hosts.insert(Arc::clone(&host) as Arc<dyn GitHost>);
    }
    let daemon = AgentDaemon::with_routes(&tmp.path().join("d"), provider, move |router, s| {
        let git = s.git.clone().expect("the git service");
        let prs = coqod::pr_view::PrService::new(Arc::clone(&hosts));
        let router = coqod::pr_view::register(router, prs);
        coqod::pr_create::register(
            router,
            coqod::pr_create::PrCreateService::new(git, Arc::clone(&hosts)),
        )
    });
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let folder = me.path().to_owned();
    let paths = daemon.paths.clone();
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
    Ui {
        cx,
        window,
        shell,
        host,
        me,
        _daemon: daemon,
        _tmp: tmp,
    }
}

/// An agent that answers one turn with `reply`.
fn agent(reply: &str) -> ScriptedProvider {
    ScriptedProvider::new()
        .on_start([
            AgentUpdate::Modes(test_modes()),
            AgentUpdate::ConfigOptions(test_config_options()),
        ])
        .turn([
            Step::Update(AgentUpdate::AgentMessageChunk(ContentBlock::text(reply))),
            Step::Stop(StopReason::EndTurn),
        ])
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

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
    }

    fn shows(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn press(&mut self, keys: &'static str) {
        self.frame(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx);
        });
    }

    /// Type `text` in the open base dropdown's filter.
    fn filter_bases(&mut self, text: &str) {
        let filter = self
            .read(|f, _| f.base_filter())
            .expect("the base dropdown is open");
        self.cx
            .update_window(self.window, |_, window, cx| {
                filter.update(cx, |i, cx| i.set_text(text.to_owned(), window, cx));
            })
            .unwrap();
    }

    fn pane(&mut self) -> Entity<GitPane> {
        self.frame(|_, _| ());
        self.cx
            .read(|cx| self.shell.read(cx).sidebar_pane("git"))
            .and_then(|view| view.downcast::<GitPane>().ok())
            .expect("the git pane is shown")
    }

    fn form(&mut self) -> Entity<PrForm> {
        let pane = self.pane();
        self.cx.read(|cx| pane.read(cx).pr_form().clone())
    }

    /// The Git pane, once it shows the branch.
    fn show_git(&mut self) {
        self.click("sidebar-git");
        self.wait_for("the branch", |ui| {
            let pane = ui.pane();
            ui.cx.read(|cx| {
                let model = pane.read(cx).model().read(cx);
                model
                    .shown_root()
                    .and_then(|r| model.root(r))
                    .and_then(|r| r.status.as_ref())
                    .is_some_and(|s| s.head.branch.as_deref() == Some("loyalty"))
            })
        });
    }

    fn read<R>(&mut self, f: impl FnOnce(&PrForm, &App) -> R) -> R {
        let form = self.form();
        self.cx.read(|cx| f(form.read(cx), cx))
    }

    fn texts(&mut self) -> (String, String) {
        self.read(|f, cx| {
            (
                f.title_input().read(cx).text(cx),
                f.body_input().read(cx).text(cx),
            )
        })
    }

    /// The pull requests the Pull requests place shows (#1231), while the
    /// window shows it; none ever opens in the workspace's dock.
    fn pr_tabs(&mut self) -> usize {
        self.cx.read(|cx| {
            let shell = self.shell.read(cx);
            let count = |dock: &coqo_ui::gpui::Entity<coqo_ui::dock::Dock>| {
                dock.read(cx)
                    .tree()
                    .tabs()
                    .iter()
                    .filter(|t| t.kind == crate::pr_view::KIND)
                    .count()
            };
            assert_eq!(count(shell.dock()), 0, "a PR view in the workspace's dock");
            match shell.place_dock() {
                Some(dock) if shell.shows_pull_requests(cx) => count(dock),
                _ => 0,
            }
        })
    }
}

fn prompt_text(calls: &[Call]) -> String {
    calls
        .iter()
        .find_map(|c| match c {
            Call::Prompt(content) => Some(
                content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .expect("a prompt was sent")
}

fn on_remote(repo: &Repo, branch: &str) -> Option<String> {
    repo.try_git(
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/remotes/origin/{branch}"),
        ],
        None,
    )
    .ok()
    .map(|s| s.trim().to_owned())
}

#[test]
fn the_form_drafts_pushes_creates_and_shows_the_pull_request() {
    let provider = agent(&format!("{TITLE}\n\n{BODY}"));
    let mut ui = open(&provider, true);
    ui.show_git();

    ui.click("git-pr-open");
    // Where it goes, then a draft by itself.
    ui.wait_for("the draft", |ui| ui.texts() == (TITLE.into(), BODY.into()));
    let target = ui.read(|f, _| match f.target() {
        Some(Target::Ready(t)) => (*t).clone(),
        other => panic!("{other:?}"),
    });
    assert_eq!(
        (
            target.branch.as_str(),
            target.base.as_str(),
            target.ahead,
            target.pushed
        ),
        ("loyalty", "main", 2, false)
    );
    let prompt = prompt_text(&provider.calls());
    assert!(prompt.contains("into `main`"), "{prompt}");
    assert!(
        prompt.contains(
            "- feat: loyalty discount\n  Members get 5% off.\n- test: cover the discount"
        ),
        "{prompt}"
    );
    assert!(prompt.contains("- discount.txt (added"), "{prompt}");
    assert!(prompt.contains("+5% for members"), "{prompt}");
    // Nothing was posted.
    assert!(
        !ui.host.calls().iter().any(HostCall::is_visible_write),
        "{:?}",
        ui.host.calls()
    );

    ui.click("git-pr-as-draft");
    ui.click("git-pr-create");
    ui.wait_for("the pull request", |ui| {
        ui.read(|f, _| f.note().map(str::to_owned)).as_deref() == Some("Opened #1 on github.com")
    });
    // Pushed first, then opened with the form's text, as a draft.
    let head = ui.me.git(&["rev-parse", "HEAD"]).trim().to_owned();
    assert_eq!(on_remote(&ui.me, "loyalty"), Some(head));
    let created: Vec<_> = ui
        .host
        .calls()
        .into_iter()
        .filter(|c| matches!(c, HostCall::CreateChange(_)))
        .collect();
    assert_eq!(
        created,
        [HostCall::CreateChange(NewChange {
            base: "main".into(),
            head: "loyalty".into(),
            title: TITLE.into(),
            body: BODY.into(),
            draft: true,
        })]
    );
    assert!(!ui.read(|f, _| f.is_open()));
    ui.wait_for("the PR view", |ui| ui.pr_tabs() == 1);
}

#[test]
fn a_commit_made_while_the_form_is_open_is_looked_at_again() {
    let provider = agent(&format!("{TITLE}\n\n{BODY}"));
    let mut ui = open(&provider, true);
    ui.show_git();
    ui.click("git-pr-open");
    ui.wait_for("the draft", |ui| ui.texts() == (TITLE.into(), BODY.into()));
    let ahead = |ui: &mut Ui| {
        ui.read(|f, _| match f.target() {
            Some(Target::Ready(t)) => Some((t.ahead, t.head_sha.clone())),
            _ => None,
        })
    };
    let before = ahead(&mut ui).unwrap();
    ui.me
        .git(&["commit", "-q", "--allow-empty", "-m", "one more"]);
    let head = ui.me.git(&["rev-parse", "HEAD"]).trim().to_owned();
    ui.wait_for("the form to see the new commit", |ui| {
        ahead(ui) == Some((before.0 + 1, Some(head.clone())))
    });
}

#[test]
fn a_pull_request_already_open_for_the_branch_is_shown_instead() {
    let provider = agent("unused");
    let mut ui = open(&provider, true);
    let repo = RepoRef::new(
        ProviderKind::Github,
        "github.com",
        "acme",
        "checkout-service",
    );
    let mut open_one = details(&repo, 9, "Loyalty discount");
    open_one.head_ref = "loyalty".into();
    ui.host.script().details.push(open_one);
    ui.show_git();

    ui.click("git-pr-open");
    ui.wait_for("the open one", |ui| {
        ui.read(|f, _| f.note().map(str::to_owned)).as_deref()
            == Some("#9 is already open for loyalty")
    });
    assert!(!ui.read(|f, _| f.is_open()));
    ui.wait_for("the PR view", |ui| ui.pr_tabs() == 1);
    // No draft, nothing pushed, nothing created.
    assert!(
        !provider
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Prompt(_)))
    );
    assert_eq!(on_remote(&ui.me, "loyalty"), None);
    assert!(
        !ui.host
            .calls()
            .iter()
            .any(|c| matches!(c, HostCall::CreateChange(_)))
    );
}

#[test]
fn without_an_account_for_the_host_it_says_so_and_creates_nothing() {
    let provider = agent("unused");
    let mut ui = open(&provider, false);
    ui.show_git();

    ui.click("git-pr-open");
    ui.wait_for("the reason", |ui| {
        ui.read(|f, _| matches!(f.target(), Some(Target::Failed(_))))
    });
    let why = ui.read(|f, cx| f.cannot_create(cx)).unwrap();
    assert!(
        why.contains("not signed in to github.com") && why.contains("Code hosts"),
        "{why}"
    );
    ui.click("git-pr-create");
    assert_eq!(ui.read(|f, _| f.step()), Some(FormStep::Editing));
    assert_eq!(on_remote(&ui.me, "loyalty"), None);
    // Cancel closes it.
    ui.click("git-pr-cancel");
    assert!(!ui.read(|f, _| f.is_open()));
}

#[test]
fn a_base_with_nothing_to_merge_turns_create_off() {
    let provider = agent("unused");
    let mut ui = open(&provider, true);
    // `release` is `loyalty` itself, pushed under another name.
    ui.me.git(&["push", "-q", "origin", "loyalty:release"]);
    ui.me.git(&["fetch", "-q", "origin"]);
    ui.show_git();
    ui.click("git-pr-open");
    ui.wait_for("the target", |ui| {
        ui.read(|f, _| matches!(f.target(), Some(Target::Ready(_))))
    });
    ui.frame(|_, _| ());
    // Picking it from the remote's branches: `main`, then `release`.
    ui.click("git-pr-base");
    ui.click(("git-pr-base-option", 1usize));
    ui.wait_for("release", |ui| {
        ui.read(|f, _| matches!(f.target(), Some(Target::Ready(t)) if t.base == "release"))
    });
    let why = ui.read(|f, cx| f.cannot_create(cx)).unwrap();
    assert_eq!(why, "loyalty has no commits that release lacks");
    let draft = ui.read(|f, cx| f.cannot_draft(cx)).unwrap();
    assert_eq!(draft, why);
}

/// #795: the base dropdown has a filter over the remote's branches, like
/// the "New worktree" form's: typing narrows it, Enter takes the first
/// branch left, Escape closes it.
#[test]
fn the_base_dropdown_filters_the_remotes_branches() {
    let provider = agent("unused");
    let mut ui = open(&provider, true);
    ui.me
        .git(&["push", "-q", "origin", "main:docs", "main:release/1.0"]);
    ui.me.git(&["fetch", "-q", "origin"]);
    ui.show_git();
    ui.click("git-pr-open");
    ui.wait_for("the target", |ui| {
        ui.read(|f, _| matches!(f.target(), Some(Target::Ready(_))))
    });
    let title_at = |ui: &mut Ui| ui.frame(|window, _| window.find("git-pr-title").bounds().origin);
    let title = title_at(&mut ui);
    ui.click("git-pr-base");
    ui.wait_for("the remote's three branches", |ui| {
        ui.shows(("git-pr-base-option", 2usize))
    });
    // It hangs over the form: the title field stays where it was (#889).
    assert_eq!(title_at(&mut ui), title);
    assert!(
        ui.read(|f, _| f.base_filter()).is_some(),
        "the filter is open"
    );

    // Case ignored.
    ui.filter_bases("REL");
    ui.wait_for("only release/1.0", |ui| {
        ui.shows(("git-pr-base-option", 0usize)) && !ui.shows(("git-pr-base-option", 1usize))
    });
    ui.filter_bases("nothing-like-it");
    ui.wait_for("no branch", |ui| !ui.shows(("git-pr-base-option", 0usize)));

    // Enter takes the first match and closes the dropdown.
    ui.filter_bases("rel");
    ui.press("enter");
    ui.wait_for("release/1.0", |ui| {
        ui.read(|f, _| matches!(f.target(), Some(Target::Ready(t)) if t.base == "release/1.0"))
    });
    assert!(!ui.shows("git-pr-bases"));

    // Escape closes it without picking.
    ui.click("git-pr-base");
    assert!(ui.shows("git-pr-bases"));
    ui.press("escape");
    assert!(!ui.shows("git-pr-bases"));
    assert!(ui.read(|f, _| f.is_open()), "only the dropdown closes");
    assert!(
        ui.read(|f, _| matches!(f.target(), Some(Target::Ready(t)) if t.base == "release/1.0"))
    );
}

#[test]
fn a_push_that_never_reached_coqod_opens_no_pull_request() {
    let provider = agent(&format!("{TITLE}\n\n{BODY}"));
    let mut ui = open(&provider, true);
    ui.show_git();
    ui.click("git-pr-open");
    ui.wait_for("the draft", |ui| ui.texts() == (TITLE.into(), BODY.into()));
    ui.click("git-pr-create");
    assert_eq!(ui.read(|f, _| f.step()), Some(FormStep::Pushing));
    // The push ends without an answer from coqod (it dropped): no notice
    // says it failed, only the event does.
    let pane = ui.pane();
    let model = ui.cx.read(|cx| pane.read(cx).model().clone());
    let root = ui.read(|f, _| f.root()).unwrap();
    model.update(&mut ui.cx, |_, cx| {
        cx.emit(GitModelEvent::Remote {
            root,
            op: RemoteOp::Push,
            ok: false,
            quiet: false,
        })
    });
    assert_eq!(ui.read(|f, _| f.step()), Some(FormStep::Editing));
    assert_eq!(
        ui.read(|f, _| f.error().map(str::to_owned)).as_deref(),
        Some("Couldn't push: coqod isn't connected")
    );
    // Nothing was created, then or when the real push ends.
    ui.wait_for("the push to end", |ui| {
        ui.cx.read(|cx| model.read(cx).remote_run().is_none())
    });
    assert!(
        !ui.host
            .calls()
            .iter()
            .any(|c| matches!(c, HostCall::CreateChange(_)))
    );
}

#[test]
fn a_new_base_cancels_the_draft_written_for_the_old_one() {
    let release = Arc::new(tokio::sync::Notify::new());
    let reply = format!("{TITLE}\n\n{BODY}");
    let provider = ScriptedProvider::new()
        .on_start([
            AgentUpdate::Modes(test_modes()),
            AgentUpdate::ConfigOptions(test_config_options()),
        ])
        // The first draft (against `main`) waits; the second answers.
        .turn([
            Step::Wait(Arc::clone(&release)),
            Step::Update(AgentUpdate::AgentMessageChunk(ContentBlock::text(
                "Merge into main\n\nThe commits since main.",
            ))),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([
            Step::Update(AgentUpdate::AgentMessageChunk(ContentBlock::text(&reply))),
            Step::Stop(StopReason::EndTurn),
        ]);
    let mut ui = open(&provider, true);
    ui.me.git(&["push", "-q", "origin", "main:release/1.0"]);
    ui.me.git(&["fetch", "-q", "origin"]);
    ui.show_git();
    ui.click("git-pr-open");
    ui.wait_for("the first draft asked for", |ui| {
        ui.read(|f, cx| f.is_drafting(cx))
            && provider
                .calls()
                .iter()
                .any(|c| matches!(c, Call::Prompt(_)))
    });
    let form = ui.form();
    form.update(&mut ui.cx, |f, cx| f.set_base("release/1.0".into(), cx));
    assert!(
        !ui.read(|f, cx| f.is_drafting(cx)),
        "the draft for the old base is cancelled"
    );
    // Its answer, when it comes, is not taken.
    release.notify_one();
    // The new base gets a draft of its own.
    ui.wait_for("the new draft", |ui| {
        ui.texts() == (TITLE.into(), BODY.into())
    });
    let prompts = provider
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Prompt(_)))
        .count();
    assert_eq!(prompts, 2);
}
