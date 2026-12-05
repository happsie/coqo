// SPDX-License-Identifier: Apache-2.0

//! File and line history (#438) against a real `coqod`, on the scripted
//! repository of [`super`]: a rename, a merge and several authors.

use coqo_ui::{
    gpui::{AppContext as _, Entity},
    test::TestWindowExt as _,
};

use super::{Repo, Ui, offset_of, open_ui, scripted_repo};
use crate::files::editor::FileEditor;
use crate::git::{
    commit::{self, CommitTab},
    history::{FileHistory, HistoryScope, LineHistory, ToggleBlame, selected_lines},
    history_tab::{self, HistoryTab, PAGE},
    model::GitModel,
};

impl Ui {
    /// Wait until the Git model knows the repository (`HEAD`, the prefix).
    pub(super) fn wait_git(&mut self) {
        let model = self.frame(GitModel::for_window);
        self.wait_for("the repository's status", |ui| {
            ui.read(|cx| {
                let m = model.read(cx);
                m.workspace()
                    .and_then(|w| w.roots.first())
                    .and_then(|r| m.root(r.id))
                    .is_some_and(|r| r.status.is_some())
            })
        });
    }

    /// Run `action` from the file tab's editor.
    fn run_in_file(&mut self, tab: &Entity<FileEditor>, action: Box<dyn coqo_ui::gpui::Action>) {
        // Show the file tab first: a history may be in front of it.
        let dock = self.dock();
        let target = tab.entity_id();
        self.frame(|window, cx| {
            let id = {
                let d = dock.read(cx);
                d.tree()
                    .tabs()
                    .into_iter()
                    .find(|t| {
                        d.tab(t.id)
                            .and_then(|t| t.downcast::<FileEditor>())
                            .is_some_and(|e| e.entity_id() == target)
                    })
                    .unwrap()
                    .id
            };
            dock.update(cx, |d, cx| d.activate_tab(id, window, cx));
        });
        let editor = self.editor(tab);
        self.frame(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
        self.frame(move |window, cx| window.dispatch_action(action, cx));
    }

    /// The history tab once its first page is in.
    fn history_tab(&mut self, scope: HistoryScope) -> Entity<HistoryTab> {
        let what = format!("the history of {scope:?}");
        self.wait_for(&what, |ui| {
            ui.tabs::<HistoryTab>(history_tab::KIND).iter().any(|t| {
                ui.read(|cx| {
                    let t = t.read(cx);
                    *t.scope() == scope && !t.is_loading() && t.pages() > 0
                })
            })
        });
        self.tabs::<HistoryTab>(history_tab::KIND)
            .into_iter()
            .find(|t| self.read(|cx| *t.read(cx).scope() == scope))
            .unwrap()
    }
}

fn oids(ui: &Ui, tab: &Entity<HistoryTab>) -> Vec<String> {
    ui.read(|cx| {
        tab.read(cx)
            .commits()
            .iter()
            .map(|c| c.oid.clone())
            .collect()
    })
}

fn git_lines(repo: &Repo, args: &[&str]) -> Vec<String> {
    repo.git(args).lines().map(str::to_owned).collect()
}

#[test]
fn a_history_read_before_head_moved_says_so_and_refreshes() {
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    ui.wait_git();
    ui.run_in_file(&tab, Box::new(FileHistory));
    let history = ui.history_tab(HistoryScope::File);
    let before = oids(&ui, &history);
    assert!(!ui.read(|cx| history.read(cx).is_stale()));

    std::fs::write(repo.path().join("src/app.rs"), "changed\n").unwrap();
    repo.git(&["commit", "-q", "-am", "touch app.rs"]);
    let head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    ui.wait_for("the history to see HEAD move", |ui| {
        ui.read(|cx| history.read(cx).is_stale())
    });
    assert_eq!(oids(&ui, &history), before);
    assert!(ui.frame(|window, _| window.try_find("history-moved").is_some()));

    ui.frame(|window, cx| window.click("history-refresh", cx));
    ui.wait_for("the refreshed history", |ui| {
        ui.read(|cx| {
            let h = history.read(cx);
            !h.is_loading() && h.commits().first().is_some_and(|c| c.oid == head)
        })
    });
    assert!(!ui.read(|cx| history.read(cx).is_stale()));
}

#[test]
fn a_change_in_another_workspaces_root_is_not_this_historys_head_moving() {
    use crate::git::model::{GitModel, GitModelEvent};
    use coqo_protocol::methods::{git::GitChangeKind, workspace::WorkspaceId};
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    ui.wait_git();
    ui.run_in_file(&tab, Box::new(FileHistory));
    let history = ui.history_tab(HistoryScope::File);
    let model = ui.frame(GitModel::for_window);
    let (workspace, root) = ui.read(|cx| {
        let t = history.read(cx);
        (t.workspace().clone(), t.root())
    });
    let head_changed = |ui: &mut Ui| {
        ui.frame(|_, cx| {
            model.update(cx, |_, cx| {
                cx.emit(GitModelEvent::Changed {
                    root,
                    kinds: vec![GitChangeKind::Head],
                })
            })
        })
    };

    // Same root id, but the tab belongs to another workspace.
    ui.frame(|_, cx| history.update(cx, |t, _| t.move_to_workspace(WorkspaceId("other".into()))));
    head_changed(&mut ui);
    assert!(
        !ui.read(|cx| history.read(cx).is_checking()),
        "not its root"
    );

    // The same change in its own workspace is checked.
    ui.frame(|_, cx| history.update(cx, |t, _| t.move_to_workspace(workspace)));
    head_changed(&mut ui);
    assert!(ui.read(|cx| history.read(cx).is_checking()));
}

#[test]
fn selected_lines_count_whole_lines() {
    let text = "a\nb\nc\nd\n";
    // A cursor: its line.
    assert_eq!(
        selected_lines(text, std::slice::from_ref(&(2..2))),
        Some((2, 2))
    );
    // Lines 2 and 3, selected to the start of line 4: not line 4.
    assert_eq!(
        selected_lines(text, std::slice::from_ref(&(2..6))),
        Some((2, 3))
    );
    // Into line 4.
    assert_eq!(
        selected_lines(text, std::slice::from_ref(&(2..7))),
        Some((2, 4))
    );
    // Several selections: from the first to the last.
    assert_eq!(selected_lines(text, &[6..6, 0..1]), Some((1, 4)));
    assert_eq!(selected_lines(text, &[]), None);
}

#[test]
fn file_history_follows_the_rename_and_opens_each_commit_on_the_file() {
    let (tmp, repo, script) = scripted_repo();
    let expected = git_lines(
        &repo,
        &["log", "--follow", "--format=%H", "--", "src/app.rs"],
    );
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    ui.wait_git();
    ui.run_in_file(&tab, Box::new(FileHistory));
    let history = ui.history_tab(HistoryScope::File);

    // Every commit `git log --follow` lists, through the rename.
    assert_eq!(oids(&ui, &history), expected);
    assert!(expected.contains(&script.root));
    assert!(expected.contains(&script.feature));
    let paths: Vec<(String, String)> = ui.read(|cx| {
        history
            .read(cx)
            .commits()
            .iter()
            .map(|c| (c.oid.clone(), c.path.clone().unwrap()))
            .collect()
    });
    let path_of = |oid: &str| {
        paths
            .iter()
            .find(|(o, _)| o == oid)
            .map(|(_, p)| p.as_str())
            .unwrap()
    };
    assert_eq!(path_of(&script.last), "src/app.rs");
    assert_eq!(path_of(&script.rename), "src/app.rs");
    assert_eq!(path_of(&script.insert), "src/old.rs");
    assert_eq!(path_of(&script.root), "src/old.rs");
    // The rows before the rename say the old name.
    let before = paths.iter().position(|(o, _)| *o == script.root).unwrap();
    ui.frame(|window, _| {
        assert!(window.try_find(("history-path", before)).is_some());
    });

    // A click opens the commit with the file shown, under its name then.
    ui.frame(|window, cx| window.click(("history-row", before), cx));
    ui.wait_for("the commit's diff", |ui| {
        ui.tabs::<CommitTab>(commit::KIND).iter().any(|t| {
            ui.read(|cx| {
                t.read(cx).view().is_some_and(|v| {
                    let v = v.read(cx);
                    v.selected_file() == Some("src/old.rs") && v.file_diff("src/old.rs").is_some()
                })
            })
        })
    });
    let opened = ui.tabs::<CommitTab>(commit::KIND).remove(0);
    assert_eq!(ui.read(|cx| opened.read(cx).oid().to_owned()), script.root);

    // The Git pane, with the file tab active, shows the same history tab
    // again.
    ui.frame(|window, cx| window.click("sidebar-git", cx));
    let dock = ui.dock();
    ui.frame(|window, cx| {
        let id = dock
            .read(cx)
            .tree()
            .tabs()
            .into_iter()
            .find(|t| t.kind == crate::files::editor::KIND)
            .unwrap()
            .id;
        dock.update(cx, |d, cx| d.activate_tab(id, window, cx));
    });
    ui.wait_for("the pane's history row", |ui| {
        ui.frame(|window, _| window.try_find("git-history-file").is_some())
    });
    ui.frame(|window, cx| window.click("git-history-file", cx));
    ui.settle();
    assert_eq!(ui.tabs::<HistoryTab>(history_tab::KIND).len(), 1);
    let active = ui.read(|cx| {
        let dock = dock.read(cx);
        dock.tab(dock.active_tab().unwrap())
            .and_then(|t| t.downcast::<HistoryTab>())
    });
    assert!(active.is_some(), "the history tab is shown");
}

#[test]
fn line_history_lists_exactly_the_commits_that_touched_the_lines() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    ui.wait_git();
    let editor = ui.editor(&tab);

    // An uncommitted line above: the buffer's line 11 is HEAD's line 10.
    let text = ui.read(|cx| editor.read(cx).text(cx));
    let at = offset_of(&text, 1);
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.set_selections(std::slice::from_ref(&(at..at)), cx);
            e.type_text("    // a note\n", window, cx);
        })
    });
    let text = ui.read(|cx| editor.read(cx).text(cx));
    assert!(text.lines().nth(10).unwrap().contains("eight_and_nine"));
    let at = offset_of(&text, 10) + 6;
    ui.frame(|_, cx| {
        editor.update(cx, |e, cx| {
            e.set_selections(std::slice::from_ref(&(at..at)), cx)
        })
    });
    ui.run_in_file(&tab, Box::new(LineHistory));
    let lines = ui.history_tab(HistoryScope::Lines { start: 10, end: 10 });
    let expected = git_lines(&repo, &["log", "-M", "--format=%H", "-L10,10:src/app.rs"])
        .into_iter()
        .filter(|l| l.len() == 40 && l.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect::<Vec<_>>();
    assert_eq!(oids(&ui, &lines), expected);
    // Bea changed it, after Ada wrote it.
    assert_eq!(expected, [script.feature.clone(), script.root.clone()]);

    // Lines 1 to 3 of HEAD: Dee's, Ada's and Cy's commits.
    let (start, end) = (offset_of(&text, 0), offset_of(&text, 4) - 1);
    ui.frame(|_, cx| {
        editor.update(cx, |e, cx| {
            e.set_selections(std::slice::from_ref(&(start..end)), cx)
        })
    });
    ui.run_in_file(&tab, Box::new(LineHistory));
    let first = ui.history_tab(HistoryScope::Lines { start: 1, end: 3 });
    let got = oids(&ui, &first);
    let expected = git_lines(&repo, &["log", "-M", "--format=%H", "-L1,3:src/app.rs"])
        .into_iter()
        .filter(|l| l.len() == 40 && l.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect::<Vec<_>>();
    assert_eq!(got, expected);
    for oid in [&script.last, &script.insert, &script.root] {
        assert!(got.contains(oid), "{oid} missing from {got:?}");
    }
    assert!(!got.contains(&script.feature));

    // Only the uncommitted line: nothing to list.
    let at = offset_of(&text, 1) + 2;
    ui.frame(|_, cx| {
        editor.update(cx, |e, cx| {
            e.set_selections(std::slice::from_ref(&(at..at)), cx)
        })
    });
    ui.run_in_file(&tab, Box::new(LineHistory));
    ui.wait_for("the note", |ui| {
        ui.tabs::<HistoryTab>(history_tab::KIND)
            .iter()
            .any(|t| ui.read(|cx| *t.read(cx).scope() == HistoryScope::NotCommitted))
    });
    ui.frame(|window, _| assert!(window.try_find("history-message").is_some()));

    // The blame card: the history of its lines.
    ui.run_in_file(&tab, Box::new(ToggleBlame));
    let gutter = ui.gutter(&tab);
    ui.wait_blamed(&gutter, 13);
    ui.frame(|window, cx| gutter.update(cx, |g, cx| g.pin_card(10, window, cx)));
    ui.frame(|window, cx| window.click("blame-card-history", cx));
    let from_card = ui.history_tab(HistoryScope::Lines { start: 10, end: 10 });
    assert_eq!(
        oids(&ui, &from_card),
        [script.feature.clone(), script.root.clone()]
    );
}

#[test]
fn a_long_history_pages_in_as_the_list_scrolls() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("long-repo"));
    const COMMITS: usize = 450;
    // One commit per change, fast: a fast-import stream.
    let mut stream = String::new();
    for i in 0..COMMITS {
        let data = format!("version {i}\n");
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{m}\ncommitter Ada <a@x> {t} +0000\ndata {len}\nChange {i}\n{from}M 100644 inline log.txt\ndata {dlen}\n{data}\n",
            m = i + 1,
            t = 1_700_000_000 + i * 60,
            len = format!("Change {i}\n").len(),
            from = if i == 0 { String::new() } else { format!("from :{}\n", i) },
            dlen = data.len(),
        ));
    }
    repo.try_git(&["fast-import", "--quiet"], Some(&stream))
        .unwrap();
    repo.git(&["reset", "-q", "--hard", "main"]);
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("log.txt");
    ui.wait_git();
    ui.run_in_file(&tab, Box::new(FileHistory));
    let history = ui.history_tab(HistoryScope::File);
    let count = |ui: &Ui| ui.read(|cx| history.read(cx).commits().len());
    assert_eq!(count(&ui), PAGE as usize);
    assert!(ui.read(|cx| history.read(cx).has_more()));
    assert_eq!(ui.read(|cx| history.read(cx).pages()), 1);

    // Scrolling to the end of what's there asks for the next page, and
    // the next.
    for expected in [2 * PAGE as usize, COMMITS] {
        let last = count(&ui) - 1;
        ui.read(|cx| history.read(cx).scroll_to(last));
        ui.wait_for("the next page", |ui| {
            ui.read(|cx| {
                let h = history.read(cx);
                !h.is_loading() && h.commits().len() == expected
            })
        });
    }
    assert!(!ui.read(|cx| history.read(cx).has_more()));
    let ours = oids(&ui, &history);
    let theirs = git_lines(&repo, &["log", "--follow", "--format=%H", "--", "log.txt"]);
    assert_eq!(ours, theirs);
}

#[test]
fn the_histories_are_in_the_palette_and_the_editors_menu_without_key_hints() {
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("src/app.rs");
    let editor = ui.editor(&tab);
    let menu = ui.read(|cx| editor.read(cx).menu(cx));
    for item in ["File history", "Line history"] {
        assert!(
            menu.iter().flatten().any(|(l, on)| l == item && *on),
            "{item} not in {menu:?}"
        );
    }
    ui.read(|cx| {
        let registry = crate::commands::CommandRegistry::try_get(cx).unwrap();
        for (id, title) in [
            ("git.file_history", "File history"),
            ("git.line_history", "Line history"),
        ] {
            let command = registry.get(id).expect("the command");
            assert_eq!(command.title, title);
            assert!(command.keys.is_empty());
        }
    });
    // What the tab says.
    ui.wait_git();
    ui.run_in_file(&tab, Box::new(FileHistory));
    let history = ui.history_tab(HistoryScope::File);
    let (title, summary) = ui.read(|cx| history.read(cx).header_text());
    assert_eq!(title, "History of src/app.rs");
    assert_eq!(summary, "5 commits · across renames");
    for text in [title, summary] {
        for key in ["Ctrl", "Cmd", "⌘", "Esc", "Enter", "Press ", "press "] {
            assert!(!text.contains(key), "{text:?} names a key");
        }
    }
}

/// A file's history offscreen, for visual review. Needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored history_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn history_screenshots() {
    use std::rc::Rc;

    use coqo_protocol::methods::{
        git::{GraphRow, LogCommit},
        workspace::{RootId, WorkspaceId},
    };
    use coqo_ui::{
        Appearance,
        dock::{AnyTab, store::MemoryLayoutStore},
        gpui::{AppContext as _, size},
        test::render_offscreen,
    };

    use crate::{
        git::blame::now,
        shell::{DEFAULT_WORKSPACE, Shell},
    };

    const NEW: &str = "crates/coqod/src/routes.rs";
    const OLD: &str = "crates/coqod/src/main.rs";
    let t = now();
    let day = 86_400;
    /// Author, summary, age, path, refs, the id's digit.
    type Entry<'a> = (&'a str, &'a str, i64, &'a str, &'a [&'a str], char);
    let entries: [Entry; 9] = [
        (
            "Dee Dev",
            "Pass the mods to git",
            7_200,
            NEW,
            &["HEAD", "main"],
            'd',
        ),
        (
            "Cy Coder",
            "Keep the daemon up while busy",
            4 * day,
            NEW,
            &[],
            'c',
        ),
        (
            "Bea Builder",
            "Register the git routes",
            95 * day,
            NEW,
            &["v0.4.0"],
            'b',
        ),
        (
            "Ada Lovelace",
            "Move the routes out of main.rs",
            130 * day,
            NEW,
            &[],
            '9',
        ),
        (
            "Ada Lovelace",
            "Name the services",
            160 * day,
            OLD,
            &[],
            '8',
        ),
        (
            "Eve Editor",
            "Answer workspace/open",
            190 * day,
            OLD,
            &["v0.3.0"],
            '7',
        ),
        (
            "Bea Builder",
            "Serve JSON-RPC on the socket",
            240 * day,
            OLD,
            &[],
            '6',
        ),
        (
            "Cy Coder",
            "Log to the data folder",
            300 * day,
            OLD,
            &[],
            '5',
        ),
        (
            "Ada Lovelace",
            "Add the daemon",
            400 * day,
            OLD,
            &["v0.1.0"],
            '4',
        ),
    ];
    let commits: Vec<LogCommit> = entries
        .iter()
        .map(|(author, summary, ago, path, refs, c)| LogCommit {
            oid: format!("{c}1f0e2a{c}").repeat(5)[..40].to_owned(),
            parents: Vec::new(),
            author: (*author).into(),
            email: String::new(),
            time: t - ago,
            summary: (*summary).into(),
            refs: refs.iter().map(|r| (*r).to_owned()).collect(),
            graph: GraphRow::default(),
            path: Some((*path).into()),
        })
        .collect();
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
            crate::shell::init(cx);
            cx.new(|cx| {
                let shell = Shell::new(
                    Rc::new(MemoryLayoutStore::default()),
                    DEFAULT_WORKSPACE,
                    window,
                    cx,
                );
                let tab = cx.new(|cx| {
                    HistoryTab::with_commits(
                        WorkspaceId("ws".into()),
                        RootId(0),
                        NEW.into(),
                        HistoryScope::File,
                        commits.clone(),
                        cx,
                    )
                });
                shell.dock().update(cx, |dock, cx| {
                    dock.open_tab(AnyTab::new(tab), window, cx);
                });
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-history-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

#[test]
fn a_commit_made_while_a_file_history_is_open_does_not_shift_its_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("long-repo"));
    const COMMITS: usize = PAGE as usize + 50;
    let mut stream = String::new();
    for i in 0..COMMITS {
        let data = format!("version {i}\n");
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{m}\ncommitter Ada <a@x> {t} +0000\ndata {len}\nChange {i}\n{from}M 100644 inline log.txt\ndata {dlen}\n{data}\n",
            m = i + 1,
            t = 1_700_000_000 + i * 60,
            len = format!("Change {i}\n").len(),
            from = if i == 0 { String::new() } else { format!("from :{}\n", i) },
            dlen = data.len(),
        ));
    }
    repo.try_git(&["fast-import", "--quiet"], Some(&stream))
        .unwrap();
    repo.git(&["reset", "-q", "--hard", "main"]);
    let theirs = git_lines(&repo, &["log", "--follow", "--format=%H", "--", "log.txt"]);
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let tab = ui.open_file("log.txt");
    ui.wait_git();
    ui.run_in_file(&tab, Box::new(FileHistory));
    let history = ui.history_tab(HistoryScope::File);
    // The file changes in a commit after the first page came: the next
    // page goes on from where the first one started.
    repo.write("log.txt", "meanwhile\n");
    repo.commit_all("Meanwhile");
    let last = ui.read(|cx| history.read(cx).commits().len()) - 1;
    ui.read(|cx| history.read(cx).scroll_to(last));
    ui.wait_for("the next page", |ui| {
        ui.read(|cx| {
            let h = history.read(cx);
            !h.is_loading() && h.pages() == 2
        })
    });
    assert_eq!(oids(&ui, &history), theirs);
}

#[test]
fn a_history_of_lines_not_committed_yet_restores_as_one() {
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let (workspace, root) = ui.place();
    let saved = ui.frame(|window, cx| {
        let tab = cx.new(|cx| {
            HistoryTab::new(
                workspace.clone(),
                root,
                "src/app.rs".into(),
                None,
                HistoryScope::NotCommitted,
                window,
                cx,
            )
        });
        coqo_ui::dock::TabItem::save(tab.read(cx), cx)
    });
    let restored = ui
        .frame(|window, cx| history_tab::restore(&saved, window, cx))
        .expect("restored");
    let restored = restored.downcast::<HistoryTab>().expect("a history tab");
    assert_eq!(
        ui.read(|cx| restored.read(cx).scope().clone()),
        HistoryScope::NotCommitted
    );
}
