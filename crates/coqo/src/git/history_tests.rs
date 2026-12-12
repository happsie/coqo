// SPDX-License-Identifier: Apache-2.0

//! Blame, the blame card and the commit view (#437) against a real `coqod`
//! served in-process, on a fixture repository with a scripted history:
//! several authors, a branch merged back, and a rename.

use std::{
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_git::testing::Fixture as Repo;
use coqo_protocol::methods::{git::FileChange, workspace::RootId};
use coqo_ui::{
    Appearance,
    dock::{AnyTab, store::MemoryLayoutStore},
    editor::CodeEditor,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Point, Window, WindowBounds,
        WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    blame::{BlameCache, BlameKey, BlameOutcome, CommitCache, Details, split_lines},
    blame_tab::{self, BlameTab},
    blame_view::{BlameGutter, BlameState, LineBlame},
    commit::{self, CommitTab},
    history::{OpenCommit, ToggleBlame},
    model::GitModel,
};
use crate::{
    daemon::{self, DaemonConfig},
    files::editor::{Content, FileEditor},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{TIMEOUT, TestDaemon},
    workspace::{self, Workspaces},
};

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    _daemon: TestDaemon,
    _tmp: tempfile::TempDir,
}

fn open_ui(folder: PathBuf, tmp: tempfile::TempDir) -> Ui {
    let daemon = TestDaemon::start(tmp.path().join("run"), tmp.path().join("data"));
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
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
        _daemon: daemon,
        _tmp: tmp,
    }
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

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.settle();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn read<R>(&self, f: impl FnOnce(&App) -> R) -> R {
        self.cx.read(f)
    }

    fn dock(&mut self) -> Entity<coqo_ui::dock::Dock> {
        self.read(|cx| self.shell.read(cx).dock().clone())
    }

    /// The window's workspace and its first root, once open.
    fn place(&mut self) -> (coqo_protocol::methods::workspace::WorkspaceId, RootId) {
        self.wait_for("the workspace", |ui| {
            ui.read(|cx| Workspaces::global(cx).and_then(|w| w.read(cx).current().cloned()))
                .is_some()
        });
        self.read(|cx| {
            let current = Workspaces::global(cx)
                .unwrap()
                .read(cx)
                .current()
                .unwrap()
                .clone();
            (current.id.clone(), current.roots[0].id)
        })
    }

    /// Open `path` (root-relative) in a file tab and wait for its text.
    fn open_file(&mut self, path: &str) -> Entity<FileEditor> {
        let (workspace, root) = self.place();
        let dock = self.dock();
        let path = path.to_owned();
        let tab = self
            .cx
            .update_window(self.window, |_, window, cx| {
                let tab = cx.new(|cx| FileEditor::new(workspace, root, path, window, cx));
                dock.update(cx, |dock, cx| {
                    dock.open_tab(AnyTab::new(tab.clone()), window, cx)
                });
                tab
            })
            .unwrap();
        self.wait_for("the file's text", |ui| {
            ui.read(|cx| *tab.read(cx).content() == Content::Text)
        });
        tab
    }

    fn editor(&self, tab: &Entity<FileEditor>) -> Entity<CodeEditor> {
        self.read(|cx| tab.read(cx).editor().unwrap().clone())
    }

    /// Run the palette's "Toggle blame" on the file tab, from its editor.
    fn toggle_blame(&mut self, tab: &Entity<FileEditor>) {
        let editor = self.editor(tab);
        self.frame(|window, cx| {
            editor.update(cx, |e, cx| e.focus(window, cx));
        });
        self.frame(|window, cx| window.dispatch_action(Box::new(ToggleBlame), cx));
    }

    fn gutter(&mut self, tab: &Entity<FileEditor>) -> Entity<BlameGutter> {
        self.read(|cx| tab.read(cx).blame().cloned())
            .expect("the blame column is shown")
    }

    /// Wait until the column is ready and mapped onto the editor's text.
    fn wait_blamed(&mut self, gutter: &Entity<BlameGutter>, lines: usize) {
        self.wait_for("the blame", |ui| {
            ui.read(|cx| {
                let g = gutter.read(cx);
                matches!(g.state(), BlameState::Ready(_)) && g.line_blame(lines - 1).is_some()
            })
        });
    }

    fn blamed_oid(&self, gutter: &Entity<BlameGutter>, line: usize) -> Option<String> {
        self.read(|cx| match gutter.read(cx).line_blame(line) {
            Some(LineBlame::Commit { info, .. }) => Some(info.oid),
            _ => None,
        })
    }

    fn tabs<T: coqo_ui::dock::TabItem + 'static>(&mut self, kind: &str) -> Vec<Entity<T>> {
        let dock = self.dock();
        self.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == kind)
                .filter_map(|t| dock.tab(t.id)?.downcast::<T>())
                .collect()
        })
    }
}

/// The scripted history's commits.
struct Script {
    /// Ada adds `src/old.rs` (the root commit).
    root: String,
    /// Bea, on `feature`: line 9 changes.
    feature: String,
    /// Cy, on `main`: a line after line 2.
    insert: String,
    /// `feature` merged into `main`.
    merge: String,
    /// `src/old.rs` → `src/app.rs`.
    rename: String,
    /// Dee changes line 1.
    last: String,
}

fn commit_as(repo: &Repo, author: &str, message: &str) -> String {
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "--author", author, "-m", message]);
    repo.git(&["rev-parse", "HEAD"]).trim().to_owned()
}

const ORIGINAL: &str = "fn main() {\n    one();\n    two();\n    three();\n    four();\n    five();\n    six();\n    seven();\n    nine();\n    ten();\n}\n";

fn scripted_repo() -> (tempfile::TempDir, Repo, Script) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("history-repo"));
    repo.write("src/old.rs", ORIGINAL);
    repo.write("README.md", "# Demo\n");
    let root = commit_as(&repo, "Ada Lovelace <ada@example.com>", "Add main");
    repo.git(&["switch", "-q", "-c", "feature"]);
    repo.write(
        "src/old.rs",
        &ORIGINAL.replace("nine();", "eight_and_nine();"),
    );
    let feature = commit_as(
        &repo,
        "Bea Builder <bea@example.com>",
        "Count eight too\n\nEight was missing from the count.\nNine stays where it was.",
    );
    repo.git(&["switch", "-q", "main"]);
    repo.write(
        "src/old.rs",
        &ORIGINAL.replace("    one();\n", "    one();\n    one_and_a_half();\n"),
    );
    let insert = commit_as(&repo, "Cy Coder <cy@example.com>", "Add one and a half");
    repo.git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "Merge branch 'feature'",
        "feature",
    ]);
    let merge = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    repo.git(&["mv", "src/old.rs", "src/app.rs"]);
    let rename = commit_as(&repo, "Ada Lovelace <ada@example.com>", "Rename to app.rs");
    let text = repo
        .read("src/app.rs")
        .replace("fn main() {", "fn start() {");
    repo.write("src/app.rs", &text);
    let last = commit_as(&repo, "Dee Dev <dee@example.com>", "Call it start");
    (
        tmp,
        repo,
        Script {
            root,
            feature,
            insert,
            merge,
            rename,
            last,
        },
    )
}

/// The commit `git blame --porcelain` gives each line of `path` at `HEAD`.
fn git_blame(repo: &Repo, path: &str) -> Vec<String> {
    let out = repo.git(&["blame", "--porcelain", "HEAD", "--", path]);
    let mut per_line: Vec<(u32, String)> = out
        .lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split(' ').collect();
            (parts.len() >= 3
                && parts[0].len() == 40
                && parts[0].bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| (parts[2].parse().unwrap(), parts[0].to_owned()))
        })
        .collect();
    per_line.sort();
    per_line.into_iter().map(|(_, oid)| oid).collect()
}

/// The byte offset of 0-based `line` in `text`.
fn offset_of(text: &str, line: usize) -> usize {
    text.split_inclusive('\n').take(line).map(str::len).sum()
}

#[test]
fn the_blame_column_shows_each_lines_commit_and_follows_the_buffer() {
    let (tmp, repo, script) = scripted_repo();
    let expected = git_blame(&repo, "src/app.rs");
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    ui.toggle_blame(&tab);
    let gutter = ui.gutter(&tab);
    let lines = expected.len();
    ui.wait_blamed(&gutter, lines);

    // Line for line what `git blame` says, through the rename and the merge.
    let ours: Vec<Option<String>> = (0..lines).map(|l| ui.blamed_oid(&gutter, l)).collect();
    assert_eq!(ours, expected.iter().cloned().map(Some).collect::<Vec<_>>());
    assert_eq!(ours[0].as_deref(), Some(script.last.as_str()));
    assert_eq!(ours[1].as_deref(), Some(script.root.as_str()));
    assert_eq!(ours[2].as_deref(), Some(script.insert.as_str()));
    assert_eq!(ours[9].as_deref(), Some(script.feature.as_str()));
    // The rows say who, when and why on the first line of each run.
    let rows = ui.read(|cx| gutter.read(cx).rows(cx));
    assert!(rows[0].label.starts_with("Dee Dev · "), "{rows:?}");
    assert!(rows[0].label.ends_with(" · Call it start"), "{rows:?}");
    assert!(rows[9].label.starts_with("Bea Builder · "), "{rows:?}");
    // Lines 4 to 9 are all Ada's root commit: one label, then blank rows.
    assert!(rows[3].label.starts_with("Ada Lovelace · "), "{rows:?}");
    assert!(rows[4..9].iter().all(|r| r.label.is_empty()), "{rows:?}");
    // Through a rename, the commit's own path is known.
    let LineBlame::Commit { hunk, .. } = ui.read(|cx| gutter.read(cx).line_blame(9).unwrap())
    else {
        panic!("line 10 is committed");
    };
    assert_eq!(hunk.orig_path.as_deref(), Some("src/old.rs"));
    assert_eq!(ui.read(BlameCache::requests), 1);

    // Typing changes line 2 and adds a line: both are not committed yet;
    // the rest keep their commits, one line further down.
    let editor = ui.editor(&tab);
    let text = ui.read(|cx| editor.read(cx).text(cx));
    let at = offset_of(&text, 1) + 4;
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.set_selections(std::slice::from_ref(&(at..at)), cx);
            e.type_text("first_", window, cx);
            e.type_text("\n    // a note\n   ", window, cx);
        })
    });
    ui.wait_for("the edit mapped", |ui| {
        ui.read(|cx| gutter.read(cx).line_blame(lines + 1).is_some())
    });
    let ours: Vec<Option<String>> = (0..lines + 2).map(|l| ui.blamed_oid(&gutter, l)).collect();
    assert_eq!(ours[0], Some(script.last.clone()));
    assert_eq!(ours[1], None, "the edited line");
    assert_eq!(ours[2], None, "the typed line");
    assert_eq!(ours[3], None, "the rest of the split line");
    assert_eq!(ours[4], Some(script.insert.clone()));
    assert_eq!(ours[11], Some(script.feature.clone()));
    let rows = ui.read(|cx| gutter.read(cx).rows(cx));
    assert_eq!(rows[1].label, "Not committed yet");
    assert!(rows[2].label.is_empty() && rows[3].label.is_empty());
    // Typing doesn't fetch the blame again.
    assert_eq!(ui.read(BlameCache::requests), 1);

    // `HEAD` moves: the column blames the new `HEAD`.
    repo.write("README.md", "# Demo\n\nMore.\n");
    let next = commit_as(&repo, "Eve Editor <eve@example.com>", "Say more");
    ui.wait_for("the blame of the new HEAD", |ui| {
        ui.read(|cx| match gutter.read(cx).state() {
            BlameState::Ready(data) => data.rev == next,
            _ => false,
        })
    });
    assert_eq!(ui.read(BlameCache::requests), 2);

    // Toggled off and on again: the cache answers.
    ui.toggle_blame(&tab);
    ui.settle();
    assert!(ui.read(|cx| tab.read(cx).blame().is_none()));
    ui.toggle_blame(&tab);
    let gutter = ui.gutter(&tab);
    ui.wait_blamed(&gutter, lines + 2);
    assert_eq!(ui.read(BlameCache::requests), 2);
}

#[test]
fn an_untracked_file_is_all_not_committed_yet() {
    let (tmp, repo, _) = scripted_repo();
    repo.write("notes.txt", "one\ntwo\n");
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("notes.txt");
    ui.toggle_blame(&tab);
    let gutter = ui.gutter(&tab);
    ui.wait_for("the column", |ui| {
        ui.read(|cx| gutter.read(cx).line_blame(1).is_some())
    });
    let rows = ui.read(|cx| gutter.read(cx).rows(cx));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].label, "Not committed yet");
    assert!(matches!(
        ui.read(|cx| gutter.read(cx).state().clone()),
        BlameState::NotCommitted
    ));
}

#[test]
fn a_blame_that_failed_is_asked_again_on_the_next_change() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    ui.wait_git();
    let (workspace, root) = ui.place();
    // The blame of the file at HEAD failed (coqod dropped while it was
    // asked for).
    let key = BlameKey {
        workspace,
        root,
        path: "src/app.rs".into(),
        rev: script.last.clone(),
    };
    let failed = BlameOutcome::Failed("Not connected to coqod".into());
    ui.cx.update(|cx| BlameCache::seed(key, failed, cx));
    ui.toggle_blame(&tab);
    let gutter = ui.gutter(&tab);
    ui.wait_for("the failure", |ui| {
        ui.read(|cx| matches!(gutter.read(cx).state(), BlameState::Failed(_)))
    });
    // The Git model's next change (a status read again after a reconnect,
    // at the same HEAD) asks again.
    let model = ui.frame(GitModel::for_window);
    model.update(&mut ui.cx, |_, cx| cx.notify());
    ui.wait_for("the blame", |ui| {
        ui.read(|cx| matches!(gutter.read(cx).state(), BlameState::Ready(_)))
    });
}

/// The details of commit `oid`, as the card and the commit tab get them.
fn commit_details(
    ui: &mut Ui,
    workspace: &coqo_protocol::methods::workspace::WorkspaceId,
    root: RootId,
    oid: &str,
) -> Details {
    let got = Rc::new(std::cell::RefCell::new(None));
    let slot = got.clone();
    ui.cx.update(|cx| {
        let pending = CommitCache::get(workspace, root, oid, cx);
        cx.spawn(async move |_| *slot.borrow_mut() = Some(pending.await))
            .detach();
    });
    ui.wait_for("the commit's details", |_| got.borrow().is_some());
    got.borrow_mut().take().unwrap()
}

#[test]
fn a_commits_branches_are_read_again_when_the_refs_move() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    ui.wait_git();
    let (workspace, root) = ui.place();
    let refs = |ui: &mut Ui| {
        commit_details(ui, &workspace, root, &script.last)
            .unwrap()
            .refs
            .clone()
    };
    assert!(!refs(&mut ui).contains(&"side".to_owned()));
    // A branch made at the commit, outside Coqo.
    repo.git(&["branch", "side", &script.last]);
    let model = ui.frame(GitModel::for_window);
    ui.wait_for("the new branch in the list", |ui| {
        ui.read(|cx| {
            model
                .read(cx)
                .root(root)
                .is_some_and(|r| r.branches.iter().any(|b| b.name == "side"))
        })
    });
    assert!(refs(&mut ui).contains(&"side".to_owned()));
}

/// Branches read again with no `refs` event first (a load that went stale
/// in flight, a reload) still drop the commit details kept before them:
/// the list can show a branch whose event hasn't come yet (#1238).
#[test]
fn a_commits_branches_follow_a_branch_list_read_without_an_event() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    ui.wait_git();
    let (workspace, root) = ui.place();
    let model = ui.frame(GitModel::for_window);
    let before = commit_details(&mut ui, &workspace, root, &script.last).unwrap();
    assert!(!before.refs.contains(&"side".to_owned()));
    repo.git(&["branch", "side", &script.last]);
    ui.wait_for("the new branch in the list", |ui| {
        ui.read(|cx| {
            model
                .read(cx)
                .root(root)
                .is_some_and(|r| r.branches.iter().any(|b| b.name == "side"))
        })
    });
    // Details kept from before the branch, as if read while its event was
    // still on its way; then the branches read again with no event.
    ui.cx
        .update(|cx| CommitCache::seed(&workspace, root, (*before).clone(), cx));
    model.update(&mut ui.cx, |m, cx| m.load_branches_for_tests(root, cx));
    ui.wait_for("the branches read again", |ui| {
        ui.read(|cx| !model.read(cx).is_loading_branches())
    });
    let after = commit_details(&mut ui, &workspace, root, &script.last).unwrap();
    assert!(after.refs.contains(&"side".to_owned()));
}

#[test]
fn the_card_shows_the_commit_steps_back_and_copies_the_hash() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    ui.toggle_blame(&tab);
    let gutter = ui.gutter(&tab);
    ui.wait_blamed(&gutter, 12);

    // A click on Bea's line keeps her commit's card open.
    ui.frame(|window, cx| window.click(("blame-row", 9usize), cx));
    ui.settle();
    let card = ui
        .read(|cx| gutter.read(cx).pinned_card().cloned())
        .expect("the card is open");
    ui.wait_for("the commit's details", |ui| {
        ui.read(|cx| card.read(cx).is_loaded())
    });
    assert_eq!(ui.read(|cx| card.read(cx).oid().to_owned()), script.feature);
    assert_eq!(
        ui.read(|cx| card.read(cx).message()),
        "Count eight too\n\nEight was missing from the count.\nNine stays where it was."
    );
    assert!(ui.read(|cx| card.read(cx).can_step_back()));

    // Copy hash.
    ui.frame(|window, cx| window.click("blame-card-copy", cx));
    let copied = ui.read(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some(script.feature.as_str()));

    // Show commit: the commit's diff, showing the file under its name then.
    ui.frame(|window, cx| window.click("blame-card-show", cx));
    ui.wait_for("the commit tab", |ui| {
        let tabs = ui.tabs::<CommitTab>(commit::KIND);
        tabs.len() == 1
            && ui.read(|cx| {
                tabs[0]
                    .read(cx)
                    .view()
                    .is_some_and(|v| v.read(cx).file_diff("src/old.rs").is_some())
            })
    });
    let commit_tab = ui.tabs::<CommitTab>(commit::KIND).remove(0);
    ui.read(|cx| {
        let tab = commit_tab.read(cx);
        assert_eq!(tab.oid(), script.feature);
        let view = tab.view().unwrap().read(cx);
        assert_eq!(view.selected_file(), Some("src/old.rs"));
        let diff = view.file_diff("src/old.rs").unwrap();
        assert_eq!((diff.additions, diff.deletions), (1, 1));
        assert_eq!(tab.details().unwrap().parents, vec![script.root.clone()]);
    });

    // Blame before this commit: the file as its parent had it.
    let card = ui.read(|cx| {
        let g = gutter.read(cx);
        g.pinned_card().cloned()
    });
    let card = match card {
        Some(card) => card,
        None => {
            ui.frame(|window, cx| {
                gutter.update(cx, |g, cx| g.pin_card(9, window, cx));
            });
            ui.read(|cx| gutter.read(cx).pinned_card().cloned())
                .unwrap()
        }
    };
    ui.frame(|window, cx| card.update(cx, |c, cx| c.blame_before(window, cx)));
    ui.wait_for("the blame at the parent", |ui| {
        let tabs = ui.tabs::<BlameTab>(blame_tab::KIND);
        tabs.len() == 1
            && ui.read(|cx| {
                let g = tabs[0].read(cx).gutter().read(cx);
                matches!(g.state(), BlameState::Ready(_)) && g.line_blame(9).is_some()
            })
    });
    let before = ui.tabs::<BlameTab>(blame_tab::KIND).remove(0);
    ui.read(|cx| {
        let tab = before.read(cx);
        assert_eq!(tab.rev(), script.root);
        assert_eq!(tab.path(), "src/old.rs");
        assert_eq!(tab.editor().read(cx).text(cx), ORIGINAL);
        assert!(tab.editor().read(cx).is_read_only());
        let g = tab.gutter().read(cx);
        for line in 0..split_lines(ORIGINAL).len() {
            match g.line_blame(line) {
                Some(LineBlame::Commit { info, hunk }) => {
                    assert_eq!(info.oid, script.root);
                    // The root commit: nothing before it.
                    assert!(hunk.previous.is_none());
                }
                other => panic!("line {line}: {other:?}"),
            }
        }
    });
}

#[test]
fn the_commit_view_shows_a_merge_against_its_first_parent_and_a_root_commit() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let (workspace, root) = ui.place();
    let open = |ui: &mut Ui, oid: &str| {
        let action = OpenCommit {
            workspace: workspace.clone(),
            root,
            oid: oid.to_owned(),
            path: None,
        };
        ui.frame(|window, cx| window.dispatch_action(Box::new(action), cx));
    };
    let loaded = |ui: &mut Ui, oid: &str| -> Entity<CommitTab> {
        let oid = oid.to_owned();
        ui.wait_for("the commit's files", |ui| {
            ui.tabs::<CommitTab>(commit::KIND).iter().any(|t| {
                ui.read(|cx| {
                    let t = t.read(cx);
                    t.oid() == oid
                        && t.view().is_some_and(|v| {
                            let v = v.read(cx);
                            !v.files().is_empty()
                                && v.files().iter().all(|f| v.file_diff(&f.path).is_some())
                        })
                })
            })
        });
        ui.tabs::<CommitTab>(commit::KIND)
            .into_iter()
            .find(|t| ui.read(|cx| t.read(cx).oid() == oid))
            .unwrap()
    };

    open(&mut ui, &script.merge);
    let merge = loaded(&mut ui, &script.merge);
    ui.read(|cx| {
        let tab = merge.read(cx);
        assert_eq!(
            tab.details().unwrap().parents,
            vec![script.insert.clone(), script.feature.clone()]
        );
        let view = tab.view().unwrap().read(cx);
        // Against the first parent: what the merge brought in.
        let files: Vec<&str> = view.files().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(files, ["src/old.rs"]);
        let diff = view.file_diff("src/old.rs").unwrap();
        assert!(
            diff.hunks
                .iter()
                .flat_map(|h| &h.lines)
                .any(|l| l.text.contains("eight_and_nine"))
        );
        assert_eq!(view.source().title(), "Merge branch 'feature'");
    });

    open(&mut ui, &script.root);
    let first = loaded(&mut ui, &script.root);
    ui.read(|cx| {
        let tab = first.read(cx);
        assert!(tab.details().unwrap().parents.is_empty());
        let view = tab.view().unwrap().read(cx);
        assert_eq!(view.source().base_label(), "the empty tree");
        let files: Vec<(&str, FileChange)> = view
            .files()
            .iter()
            .map(|f| (f.path.as_str(), f.change))
            .collect();
        assert_eq!(
            files,
            [
                ("README.md", FileChange::Added),
                ("src/old.rs", FileChange::Added)
            ]
        );
    });

    // The rename's commit pairs the paths.
    open(&mut ui, &script.rename);
    let rename = loaded(&mut ui, &script.rename);
    ui.read(|cx| {
        let view = rename.read(cx).view().unwrap().read(cx);
        let f = &view.files()[0];
        assert_eq!(f.path, "src/app.rs");
        assert_eq!(f.change, FileChange::Renamed);
        assert_eq!(f.orig_path.as_deref(), Some("src/old.rs"));
    });

    // Opening a commit again shows its tab.
    open(&mut ui, &script.merge);
    ui.settle();
    assert_eq!(ui.tabs::<CommitTab>(commit::KIND).len(), 3);
}

#[test]
fn toggle_blame_is_in_the_palette_and_the_editors_menu_without_key_hints() {
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    let editor = ui.editor(&tab);
    let menu = ui.read(|cx| editor.read(cx).menu(cx));
    assert!(
        menu.iter()
            .flatten()
            .any(|(label, enabled)| label == "Toggle blame" && *enabled),
        "{menu:?}"
    );
    ui.read(|cx| {
        let registry = crate::commands::CommandRegistry::try_get(cx).unwrap();
        let command = registry.get("git.toggle_blame").expect("the command");
        assert_eq!(command.title, "Toggle blame");
        assert!(command.keys.is_empty());
    });

    // The Git pane toggles the active file's blame.
    ui.frame(|window, cx| window.click("sidebar-git", cx));
    ui.wait_for("the history section", |ui| {
        ui.frame(|window, _| window.try_find("git-history-blame").is_some())
    });
    ui.frame(|window, cx| window.click("git-history-blame", cx));
    ui.settle();
    assert!(ui.read(|cx| tab.read(cx).shows_blame()));
    let gutter = ui.gutter(&tab);
    ui.wait_blamed(&gutter, 12);

    // What the column and the card say has no key hints.
    ui.frame(|window, cx| gutter.update(cx, |g, cx| g.pin_card(0, window, cx)));
    let card = ui
        .read(|cx| gutter.read(cx).pinned_card().cloned())
        .unwrap();
    ui.wait_for("the details", |ui| ui.read(|cx| card.read(cx).is_loaded()));
    let mut texts: Vec<String> = ui
        .read(|cx| gutter.read(cx).rows(cx))
        .into_iter()
        .map(|r| r.label)
        .collect();
    texts.push(ui.read(|cx| card.read(cx).message()));
    texts.extend(["Show commit", "Blame before this commit", "Copy hash"].map(str::to_owned));
    for text in &texts {
        for key in ["Ctrl", "Cmd", "⌘", "Esc", "Enter", "Press ", "press "] {
            assert!(!text.contains(key), "{text:?} names a key");
        }
    }
}

/// Blame of a 20,000-line file with a long history must not block the UI
/// thread: the toggle returns at once, frames keep coming while git runs,
/// and typing with the column on stays as fast as without it.
#[test]
fn blame_of_a_twenty_thousand_line_file_does_not_block_the_ui() {
    const LINES: usize = 20_000;
    const COMMITS: usize = 30;
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("big-repo"));
    let mut lines: Vec<String> = (0..LINES)
        .map(|i| format!("line {i} of the big file"))
        .collect();
    let write = |repo: &Repo, lines: &[String]| {
        let mut text = lines.join("\n");
        text.push('\n');
        repo.write("big.txt", &text);
    };
    write(&repo, &lines);
    repo.commit_all("The big file");
    for c in 0..COMMITS {
        // Each commit changes 200 lines spread over the file.
        for k in 0..200 {
            let i = (c * 7919 + k * 97) % LINES;
            lines[i] = format!("line {i} changed by commit {c}");
        }
        write(&repo, &lines);
        repo.git(&["add", "-A"]);
        let author = format!("Author {} <a{}@example.com>", c % 5, c % 5);
        repo.git(&[
            "commit",
            "-q",
            "--author",
            &author,
            "-m",
            &format!("Change {c}"),
        ]);
    }
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("big.txt");
    let editor = ui.editor(&tab);

    // Frames without the column, for comparison.
    let mut baseline = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        ui.settle();
        baseline.push(t.elapsed());
    }

    let started = Instant::now();
    let t = Instant::now();
    ui.toggle_blame(&tab);
    let toggle = t.elapsed();
    let gutter = ui.gutter(&tab);
    let mut loading = Vec::new();
    let deadline = Instant::now() + TIMEOUT * 3;
    loop {
        let t = Instant::now();
        ui.settle();
        loading.push(t.elapsed());
        let done = ui.read(|cx| {
            let g = gutter.read(cx);
            matches!(g.state(), BlameState::Ready(_)) && g.line_blame(LINES - 1).is_some()
        });
        if done {
            break;
        }
        assert!(Instant::now() < deadline, "the blame never came");
        std::thread::sleep(Duration::from_millis(2));
    }
    let ready = started.elapsed();
    let expected_last = repo.git(&["log", "-1", "--format=%H"]).trim().to_owned();
    let blamed: Vec<Option<String>> = (0..LINES).map(|l| ui.blamed_oid(&gutter, l)).collect();
    assert!(blamed.iter().all(Option::is_some));
    assert!(blamed.contains(&Some(expected_last)));

    // Typing with the column on: each keystroke, and the remap it starts.
    let mut typing = Vec::new();
    let remaps_before = ui.read(|cx| gutter.read(cx).remaps());
    for i in 0..20 {
        let text = ui.read(|cx| editor.read(cx).text(cx));
        let at = offset_of(&text, 10_000 + i);
        let t = Instant::now();
        ui.frame(|window, cx| {
            editor.update(cx, |e, cx| {
                e.set_selections(std::slice::from_ref(&(at..at)), cx);
                e.type_text("x", window, cx);
            })
        });
        typing.push(t.elapsed());
        ui.settle();
    }
    let t = Instant::now();
    ui.wait_for("the last edit mapped", |ui| {
        ui.read(|cx| {
            let g = gutter.read(cx);
            g.remaps() > remaps_before
                && (0..20).all(|i| g.line_blame(10_000 + i) == Some(LineBlame::NotCommitted))
        })
    });
    let catch_up = t.elapsed();

    let max = |v: &[Duration]| v.iter().max().copied().unwrap_or_default();
    let median = |v: &[Duration]| {
        let mut v = v.to_vec();
        v.sort();
        v[v.len() / 2]
    };
    println!(
        "blame of {LINES} lines, {COMMITS} commits: toggle {toggle:?}; ready after {ready:?} \
         over {} frames; frames while loading p50 {:?} max {:?} (baseline p50 {:?} max {:?}); \
         keystroke p50 {:?} max {:?}; remap caught up in {catch_up:?}",
        loading.len(),
        median(&loading),
        max(&loading),
        median(&baseline),
        max(&baseline),
        median(&typing),
        max(&typing),
    );
    // Nothing of the blame runs on the UI thread: the toggle and each frame
    // cost what a frame costs. (Generous bounds: debug builds on loaded
    // runners are slow, but blocking on git would take whole seconds.)
    let budget = max(&baseline) * 3 + Duration::from_millis(250);
    assert!(toggle < budget, "toggle took {toggle:?}");
    assert!(max(&loading) < budget, "a frame took {:?}", max(&loading));
    assert!(
        median(&typing) < budget,
        "typing took {:?}",
        median(&typing)
    );
}

/// The blame column with a card open, and a commit's view, offscreen for
/// visual review against boards 1 and 4. Needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored blame_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn blame_screenshots() {
    use std::{collections::BTreeMap, sync::Arc};

    use coqo_protocol::methods::{
        git::{
            BlameHunk, BlameResult, CommitDetailsResult, CommitInfo, DiffLine, FileDiff, FileSide,
            Hunk, LineKind,
        },
        workspace::WorkspaceId,
    };
    use coqo_ui::{
        dock::TabItem,
        editor,
        gpui::{Context, IntoElement, ParentElement as _, Render, SharedString, Styled as _, div},
        test::render_offscreen,
    };
    use futures::future::BoxFuture;

    use super::{
        blame::{BlameData, CommitCache, now},
        blame_view::Target,
    };
    use crate::diff::source::{DiffSource, SourceError, SourceFile, StaticSource};

    /// A file tab's text area: the column beside the editor.
    struct ShotTab {
        gutter: Entity<BlameGutter>,
        editor: Entity<CodeEditor>,
    }
    impl TabItem for ShotTab {
        fn kind(&self) -> SharedString {
            "shot".into()
        }
        fn title(&self, _: &App) -> SharedString {
            "routes.rs".into()
        }
    }
    impl Render for ShotTab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .pt(px(6.))
                .flex()
                .child(self.gutter.clone())
                .child(div().flex_1().min_w_0().h_full().child(self.editor.clone()))
        }
    }

    /// The commit's title over the static source.
    #[derive(Debug)]
    struct Titled(StaticSource, SharedString);
    impl DiffSource for Titled {
        fn identity(&self) -> String {
            self.0.identity()
        }
        fn base_label(&self) -> SharedString {
            self.0.base_label()
        }
        fn head_label(&self) -> SharedString {
            self.0.head_label()
        }
        fn title(&self) -> SharedString {
            self.1.clone()
        }
        fn files(&self, cx: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
            self.0.files(cx)
        }
        fn file(
            &self,
            file: &SourceFile,
            cx: &mut App,
        ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
            self.0.file(file, cx)
        }
    }

    const PATH: &str = "crates/coqod/src/routes.rs";
    let text: Vec<&str> = vec![
        "//! The daemon's routes: one per service.",
        "",
        "use std::sync::Arc;",
        "",
        "use crate::editor::{self, EditorService};",
        "use crate::git::{self, GitService};",
        "use crate::mods::Mods;",
        "use crate::terminal::{self, TerminalService};",
        "",
        "/// Everything a route needs.",
        "pub struct RouteContext {",
        "    pub mods: Arc<Mods>,",
        "    pub idle: IdleTimer,",
        "}",
        "",
        "pub fn register(router: Router, ctx: &RouteContext) -> Router {",
        "    let workspaces = ctx.workspaces();",
        "    let router = editor::register(router, EditorService::new(&workspaces));",
        "    let router = git::register(",
        "        router,",
        "        GitService::new(Arc::clone(&workspaces), ctx.mods.clone()),",
        "    );",
        "    let router = terminal::register(router, TerminalService::default());",
        "    ctx.idle.watch(&router);",
        "    router",
        "}",
    ];
    let t = now();
    let commit = |oid: char, author: &str, email: &str, ago: i64, summary: &str| CommitInfo {
        oid: oid.to_string().repeat(40),
        author: author.into(),
        email: email.into(),
        time: t - ago,
        summary: summary.into(),
    };
    let commits = [
        commit(
            'a',
            "Ada Lovelace",
            "ada@example.com",
            400 * 86_400,
            "Add the daemon's router",
        ),
        commit(
            'b',
            "Bea Builder",
            "bea@example.com",
            95 * 86_400,
            "Register the git routes",
        ),
        commit(
            'c',
            "Cy Coder",
            "cy@example.com",
            4 * 86_400,
            "Keep the daemon up while busy",
        ),
        commit(
            'd',
            "Dee Dev",
            "dee@example.com",
            2 * 3_600,
            "Pass the mods to git",
        ),
    ];
    // (first line, lines, commit)
    let runs = [
        (1, 5, 0),
        (6, 1, 1),
        (7, 5, 0),
        (12, 2, 2),
        (14, 4, 0),
        (18, 3, 1),
        (21, 1, 3),
        (22, 2, 1),
        (24, 1, 2),
        (25, 2, 0),
    ];
    let hunks = runs
        .iter()
        .map(|&(start, lines, c)| BlameHunk {
            start,
            lines,
            orig_start: start,
            oid: commits[c].oid.clone(),
            orig_path: None,
            previous: (c > 0).then(|| commits[0].oid.clone()),
            previous_path: None,
        })
        .collect();
    let result = BlameResult {
        rev: commits[3].oid.clone(),
        line_count: text.len() as u32,
        hunks,
        commits: commits
            .iter()
            .map(|c| (c.oid.clone(), c.clone()))
            .collect::<BTreeMap<_, _>>(),
        text: Some(text.iter().map(|l| (*l).to_owned()).collect()),
        ignored_revs: false,
    };
    let data = Arc::new(BlameData::new(PATH.into(), result));
    // The buffer has one line more, typed after line 24: not committed.
    let mut buffer: Vec<&str> = text.clone();
    buffer.insert(24, "    tracing::info!(\"routes ready\");");
    let mut lines: Vec<Option<u32>> = (0..24).map(Some).collect();
    lines.push(None);
    lines.extend((24..text.len() as u32).map(Some));
    let mut buffer = buffer.join("\n");
    buffer.push('\n');

    let workspace = WorkspaceId("ws".into());
    let details = CommitDetailsResult {
        oid: commits[1].oid.clone(),
        parents: vec![commits[0].oid.clone()],
        author: "Bea Builder".into(),
        email: "bea@example.com".into(),
        time: commits[1].time,
        committer: "Bea Builder".into(),
        committer_email: "bea@example.com".into(),
        commit_time: commits[1].time,
        message: "Register the git routes\n\nThe git service answers status, diff and blame \
                  through the git mod. It shares the workspaces with the editor service."
            .into(),
        refs: vec!["origin/main".into()],
    };
    let line = |kind, old: Option<u32>, new: Option<u32>, text: &str| DiffLine {
        kind,
        old_line: old,
        new_line: new,
        text: text.into(),
        newline: true,
    };
    use LineKind::{Added as A, Context as C, Removed as R};
    let file_diff = FileDiff {
        orig_path: None,
        path: PATH.into(),
        old: Some(FileSide {
            mode: 0o100644,
            oid: None,
        }),
        new: Some(FileSide {
            mode: 0o100644,
            oid: None,
        }),
        binary: false,
        additions: 6,
        deletions: 1,
        hunks: vec![Hunk {
            old_start: 15,
            old_lines: 5,
            new_start: 15,
            new_lines: 10,
            section: Some("pub struct RouteContext {".into()),
            lines: vec![
                line(C, Some(15), Some(15), ""),
                line(
                    C,
                    Some(16),
                    Some(16),
                    "pub fn register(router: Router, ctx: &RouteContext) -> Router {",
                ),
                line(
                    R,
                    Some(17),
                    None,
                    "    let router = editor::register(router, EditorService::default());",
                ),
                line(A, None, Some(17), "    let workspaces = ctx.workspaces();"),
                line(
                    A,
                    None,
                    Some(18),
                    "    let router = editor::register(router, EditorService::new(&workspaces));",
                ),
                line(A, None, Some(19), "    let router = git::register("),
                line(A, None, Some(20), "        router,"),
                line(
                    A,
                    None,
                    Some(21),
                    "        GitService::new(Arc::clone(&workspaces)),",
                ),
                line(A, None, Some(22), "    );"),
                line(
                    C,
                    Some(18),
                    Some(23),
                    "    let router = terminal::register(router, TerminalService::default());",
                ),
                line(C, Some(19), Some(24), "    router"),
            ],
        }],
    };

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
            crate::shell::init(cx);
            CommitCache::seed(&workspace, RootId(0), details.clone(), cx);
            cx.new(|cx| {
                let shell = Shell::new(
                    Rc::new(MemoryLayoutStore::default()),
                    DEFAULT_WORKSPACE,
                    window,
                    cx,
                );
                let editor = cx.new(|cx| {
                    let mut e = CodeEditor::new(buffer.clone(), window, cx);
                    e.set_language(editor::language_for(PATH, &buffer), cx);
                    e
                });
                let gutter = cx.new(|cx| {
                    let mut g = BlameGutter::new(
                        workspace.clone(),
                        RootId(0),
                        Target::Head { path: PATH.into() },
                        editor.clone(),
                        window,
                        cx,
                    );
                    g.show_for_tests(data.clone(), lines.clone(), cx);
                    g.pin_card(18, window, cx);
                    g
                });
                let tab = cx.new(|_| ShotTab { gutter, editor });
                shell.dock().update(cx, |dock, cx| {
                    dock.open_tab(AnyTab::new(tab), window, cx);
                });
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-blame-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());

        let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
            crate::shell::init(cx);
            cx.new(|cx| {
                let shell = Shell::new(
                    Rc::new(MemoryLayoutStore::default()),
                    DEFAULT_WORKSPACE,
                    window,
                    cx,
                );
                let source = StaticSource {
                    identity: "commit".into(),
                    base: "aaaaaaa".into(),
                    head: "bbbbbbb".into(),
                    files: vec![file_diff.clone()],
                    versions: None,
                };
                let (list, diffs) = (source.list(), source.files.clone());
                let title: SharedString = "Register the git routes".into();
                let tab = cx.new(|cx| {
                    CommitTab::with_source(
                        workspace.clone(),
                        RootId(0),
                        details.clone(),
                        Rc::new(Titled(source, title)),
                        window,
                        cx,
                    )
                });
                let view = tab.read(cx).view().unwrap().clone();
                view.update(cx, |v, cx| {
                    v.loaded(list, diffs.into_iter().map(Ok).collect(), cx)
                });
                shell.dock().update(cx, |dock, cx| {
                    dock.open_tab(AnyTab::new(tab), window, cx);
                });
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-commit-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

/// File and line history (#438).
#[path = "history_tab_tests.rs"]
mod tab_tests;

/// The log graph (#439).
#[path = "log_tab_tests.rs"]
mod log_tests;
