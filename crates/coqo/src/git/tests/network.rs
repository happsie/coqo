// SPDX-License-Identifier: Apache-2.0

//! Fetch, pull and push from the Git pane, the status bar and the palette
//! (#398), against a real `coqod` and a bare repository in a temporary
//! folder as the remote; and the branch picker as an overlay with its
//! "New branch…" button.

use coqo_git::testing::bare;
use coqo_protocol::methods::git::Head;

use super::*;
use crate::git::model::RemoteNotice;

/// A bare remote, "their" clone that pushes to it, and ours.
struct Remote {
    them: Repo,
    us: Repo,
}

fn remote() -> (tempfile::TempDir, Remote) {
    let tmp = tempfile::tempdir().unwrap();
    let bare = bare(&tmp.path().join("remote.git"));
    let them = Repo::init(&tmp.path().join("them"));
    them.write("README.md", "# Demo\n");
    them.commit_all("Initial commit");
    them.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
    them.git(&["push", "-q", "-u", "origin", "main"]);
    let us = Repo::clone_of(&bare, &tmp.path().join("us"));
    (tmp, Remote { them, us })
}

impl Remote {
    /// `n` commits of theirs, pushed.
    fn they_push(&self, n: usize) {
        self.them
            .git(&["pull", "-q", "--ff-only", "origin", "main"]);
        let start: usize = self
            .them
            .git(&["rev-list", "--count", "HEAD"])
            .trim()
            .parse()
            .unwrap();
        for i in start..start + n {
            self.them.write(&format!("theirs-{i}.txt"), "x\n");
            self.them.commit_all(&format!("theirs {i}"));
        }
        self.them.git(&["push", "-q", "origin", "main"]);
    }
}

impl Ui {
    fn head(&mut self) -> Option<Head> {
        let model = self.model();
        self.cx.read(|cx| {
            model
                .read(cx)
                .roots()
                .first()
                .and_then(|r| r.status.as_ref())
                .map(|s| s.head.clone())
        })
    }

    fn counts(&mut self) -> Option<(u32, u32)> {
        self.head().map(|h| (h.ahead, h.behind))
    }

    fn remote_notice(&mut self) -> Option<RemoteNotice> {
        let model = self.model();
        self.cx.read(|cx| model.read(cx).remote_notice().cloned())
    }

    fn notice_is(&mut self, text: &str) -> bool {
        self.remote_notice().is_some_and(|n| n.text == text)
    }

    fn bounds(&mut self, id: &'static str) -> Bounds<coqo_ui::gpui::Pixels> {
        self.frame(|window, _| window.find(id).bounds())
    }

    fn open_git_pane(&mut self) {
        self.click("sidebar-git");
        self.wait_for("the status", |ui| ui.head().is_some());
    }
}

#[test]
fn fetch_pull_and_push_from_the_git_pane() {
    let (tmp, r) = remote();
    r.they_push(2);
    let mut ui = open_ui(r.us.path().to_owned(), tmp);
    ui.open_git_pane();
    assert_eq!(ui.counts(), Some((0, 0)));

    ui.click("git-fetch");
    ui.wait_for("the fetch", |ui| {
        ui.notice_is("Fetched origin: origin/main has 2 new commits")
    });
    ui.wait_for("the counts", |ui| ui.counts() == Some((0, 2)));
    // ↓2 beside the branch.
    assert!(ui.shows("git-tracking"));

    ui.click("git-pull");
    ui.wait_for("the pull", |ui| ui.notice_is("Pulled 2 commits"));
    // What worked shows as a toast at the window's bottom right, not in
    // the Git pane (#1299).
    ui.wait_for("the toast", |ui| ui.shows("git-toast"));
    assert!(!ui.shows("git-remote-notice"));
    let (toast, window) = ui.frame(|w, _| (w.find("git-toast").bounds(), w.viewport_size()));
    assert!(
        toast.right() > window.width * 0.75 && toast.bottom() > window.height * 0.75,
        "{toast:?} in {window:?}"
    );
    ui.wait_for("the counts", |ui| ui.counts() == Some((0, 0)));
    assert_eq!(r.us.read("theirs-2.txt"), "x\n");

    r.us.write("mine.txt", "mine\n");
    r.us.commit_all("Mine");
    ui.wait_for("ahead by one", |ui| ui.counts() == Some((1, 0)));
    ui.click("git-push");
    ui.wait_for("the push", |ui| ui.notice_is("Pushed main to origin"));
    ui.wait_for("the counts", |ui| ui.counts() == Some((0, 0)));
    assert!(!ui.shows("git-remote-notice"));
}

#[test]
fn a_diverged_pull_offers_rebase_and_merge() {
    let (tmp, r) = remote();
    r.they_push(1);
    r.us.write("mine.txt", "mine\n");
    r.us.commit_all("Mine");
    let mut ui = open_ui(r.us.path().to_owned(), tmp);
    ui.open_git_pane();

    ui.click("git-pull");
    ui.wait_for("the refusal", |ui| {
        ui.remote_notice()
            .is_some_and(|n| n.failed && n.text == "main has diverged from origin/main (↑1 ↓1)")
    });
    // A failure stays in the pane, with its offers.
    assert!(ui.shows("git-remote-notice"));
    assert!(ui.frame(|w, _| w.try_find(("git-remote-offer", 0usize)).is_some()));
    // "Pull with rebase", once.
    ui.click(("git-remote-offer", 0usize));
    ui.wait_for("the rebase", |ui| ui.notice_is("Pulled 1 commit"));
    ui.wait_for("the counts", |ui| ui.counts() == Some((1, 0)));
    assert_eq!(
        r.us.git(&["rev-list", "--merges", "--count", "HEAD"])
            .trim(),
        "0"
    );
}

#[test]
fn the_status_bar_and_the_palette_fetch_pull_and_push() {
    let (tmp, r) = remote();
    r.they_push(1);
    let mut ui = open_ui(r.us.path().to_owned(), tmp);
    ui.open_git_pane();

    // The palette's "Git: Fetch".
    ui.frame(|window, cx| window.dispatch_action(Box::new(crate::git::network::Fetch), cx));
    ui.wait_for("the fetch", |ui| ui.counts() == Some((0, 1)));

    // The status bar's branch opens a menu; it stays open with the result.
    ui.click("status-branch");
    assert!(ui.shows("status-git-menu"));
    ui.click("status-git-pull");
    ui.wait_for("the pull", |ui| ui.notice_is("Pulled 1 commit"));
    assert!(ui.shows("status-git-menu"));
    assert!(ui.shows("status-git-notice"));
    ui.wait_for("the counts", |ui| ui.counts() == Some((0, 0)));
}

#[test]
fn the_branch_picker_overlays_the_pane_and_new_branch_is_a_button() {
    let (tmp, repo) = fixture_repo();
    repo.git(&["branch", "topic"]);
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    ui.open_git_pane();
    let pane = ui.pane();
    ui.wait_for("the branches", |ui| {
        let model = ui.model();
        ui.cx
            .read(|cx| model.read(cx).roots()[0].branches.len() == 2)
    });
    let before = ui.bounds("git-message");

    ui.click("git-branch");
    assert!(ui.shows("git-branch-picker"));
    // Over the pane: what's below the branch stays where it was.
    assert_eq!(ui.bounds("git-message"), before);
    let picker = ui.bounds("git-branch-picker");
    assert!(picker.origin.y < before.origin.y + before.size.height);
    // No name field until asked: a button.
    assert!(ui.shows("git-new-branch"));
    assert!(!ui.shows("git-new-branch-form"));
    assert!(ui.cx.read(|cx| pane.read(cx).new_branch_input()).is_none());

    ui.click("git-new-branch");
    assert!(ui.shows("git-new-branch-form"));
    let input = ui
        .cx
        .read(|cx| pane.read(cx).new_branch_input())
        .expect("the name field");
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            input.update(cx, |i, cx| i.set_text("feature/login", window, cx));
        })
        .unwrap();
    ui.click("git-new-branch-create");
    ui.wait_for("the new branch", |ui| {
        ui.head()
            .and_then(|h| h.branch)
            .is_some_and(|b| b == "feature/login")
    });
    assert!(!ui.shows("git-branch-picker"));
    assert!(!ui.cx.read(|cx| pane.read(cx).is_picker_open()));
    assert_eq!(
        repo.git(&["branch", "--show-current"]).trim(),
        "feature/login"
    );
}

/// The status bar's branch alone, at the bottom of a panel, for the menu
/// screenshot.
struct BarShot(Entity<GitChrome>);

impl coqo_ui::gpui::Render for BarShot {
    fn render(
        &mut self,
        _: &mut Window,
        cx: &mut coqo_ui::gpui::Context<Self>,
    ) -> impl coqo_ui::gpui::IntoElement {
        use coqo_ui::{
            ActiveTokens as _,
            gpui::{ParentElement as _, Styled as _, div},
        };
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.ground.hsla())
            .child(div().flex_1())
            .child(
                div()
                    .h(px(28.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(self.0.clone()),
            )
    }
}

fn shot_workspace() -> WorkspaceInfo {
    WorkspaceInfo {
        id: WorkspaceId("ws".into()),
        name: "coqo".into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            path: "/home/you/code/coqo".into(),
            name: "coqo".into(),
        }],
        created_at: 0,
        last_opened_at: 0,
        open: true,
        project: None,
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    }
}

fn shot_root(ahead: u32, behind: u32) -> RootGit {
    let mut root = RootGit::new(RootId(0));
    root.name = "coqo".into();
    let mut status = sample_status();
    status.head.branch = Some("main".into());
    status.head.upstream = Some("origin/main".into());
    status.head.ahead = ahead;
    status.head.behind = behind;
    root.status = Some(status);
    let branch = |name: &str, current| Branch {
        name: name.into(),
        remote: false,
        current,
        oid: "0".repeat(40),
        upstream: None,
        summary: String::new(),
        time: 0,
    };
    root.branches = vec![
        branch("issue-91-git-mod", false),
        branch("main", true),
        branch("spike/lanes", false),
    ];
    root
}

/// A branch two commits past `main`, not pushed yet.
fn shot_pr_target() -> coqo_protocol::methods::prs::PrTarget {
    use coqo_protocol::methods::{inbox::RepoRef, prs::PrTarget};
    PrTarget {
        repo: RepoRef {
            provider: "github".into(),
            host: "github.com".into(),
            owner: "acme".into(),
            name: "checkout-service".into(),
        },
        remote: "origin".into(),
        branch: "loyalty-discount".into(),
        head: "loyalty-discount".into(),
        base: "main".into(),
        base_rev: Some("origin/main".into()),
        merge_base: Some("0".repeat(40)),
        ahead: 2,
        head_sha: Some("1".repeat(40)),
        remote_sha: None,
        pushed: false,
        drafts: true,
        existing: None,
    }
}

/// Renders fetch, pull and push (#398): the pane after a diverged pull,
/// the branch picker's "New branch" form over the pane, and the status
/// bar's menu while a push runs. Needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored git_network_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn git_network_screenshots() {
    use crate::git::model::{Offer, RemoteOp, RemoteRun};
    use coqo_ui::{dock::Dock, test::render_offscreen};

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for shot in ["remote", "picker", "pr"] {
            let image = render_offscreen(appearance, size(380., 640.), |window, cx| {
                let model = GitModel::for_window(window, cx);
                model.update(cx, |m, cx| {
                    let mut root = if shot == "remote" {
                        shot_root(2, 3)
                    } else {
                        shot_root(0, 0)
                    };
                    if shot == "pr" {
                        let status = root.status.as_mut().unwrap();
                        status.head.branch = Some("loyalty-discount".into());
                        status.head.upstream = None;
                    }
                    m.set_for_tests(shot_workspace(), vec![root], cx);
                    if shot == "remote" {
                        m.set_remote_notice_for_tests(
                            RemoteNotice {
                                root: RootId(0),
                                text: "main has diverged from origin/main (↑2 ↓3)".into(),
                                failed: true,
                                offers: vec![Offer::PullRebase, Offer::PullMerge],
                            },
                            cx,
                        );
                    }
                });
                let dock = cx.new(Dock::new);
                let pane = cx.new(|cx| GitPane::new(dock.downgrade(), window, cx));
                if shot == "picker" {
                    pane.update(cx, |pane, cx| {
                        pane.toggle_picker(cx);
                        pane.start_new_branch(window, cx);
                    });
                }
                if shot == "pr" {
                    let form = pane.read(cx).pr_form().clone();
                    form.update(cx, |f, cx| {
                        f.set_for_tests(
                            RootId(0),
                            WorkspaceId("ws".into()),
                            shot_pr_target(),
                            (
                                "Add the loyalty discount to checkout",
                                "Members get 5% off every order; the discount shows as \
                                 its own line on the receipt.\n\n\
                                 - `price()` applies it after coupons\n\
                                 - Tested with a new unit test per tier",
                            ),
                            window,
                            cx,
                        )
                    });
                }
                std::mem::forget(model);
                std::mem::forget(dock);
                cx.new(|_| PaneShot(pane))
            })
            .expect("offscreen render");
            let path = dir.join(format!("git-{shot}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
        let image = render_offscreen(appearance, size(420., 300.), |window, cx| {
            let model = GitModel::for_window(window, cx);
            model.update(cx, |m, cx| {
                m.set_for_tests(shot_workspace(), vec![shot_root(1, 0)], cx);
                m.set_remote_run_for_tests(
                    Some(RemoteRun {
                        root: RootId(0),
                        op: RemoteOp::Push,
                        quiet: false,
                    }),
                    cx,
                );
            });
            let chrome = GitChrome::for_window(ChromePart::Branch, window, cx);
            chrome.update(cx, |c, cx| c.toggle_menu(cx));
            assert!(chrome.read(cx).is_menu_open());
            std::mem::forget(model);
            cx.new(|_| BarShot(chrome))
        })
        .expect("offscreen render");
        let path = dir.join(format!("git-status-menu-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
