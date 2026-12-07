// SPDX-License-Identifier: Apache-2.0

//! The log graph (#439) against a real `coqod`, on the scripted repository
//! of [`super`] (a branch forked from the first commit and merged back)
//! and on long generated histories.

use std::time::{Duration, Instant};

use coqo_protocol::methods::git::{EdgeKind, GraphEdge};
use coqo_ui::{gpui::Entity, test::TestWindowExt as _};

use super::{Repo, Ui, open_ui, scripted_repo};
use crate::{
    git::{
        commit::{self, CommitTab},
        history::ShowLog,
        log_tab::{self, LogTab, PAGE, ROW, Segment, lane_x, segments},
    },
    test_support::TIMEOUT,
};

impl Ui {
    /// The palette's "Git log", and the tab once its first page is in.
    fn show_log(&mut self) -> Entity<LogTab> {
        self.wait_git();
        self.frame(|window, cx| window.dispatch_action(Box::new(ShowLog), cx));
        self.wait_for("the log", |ui| {
            ui.tabs::<LogTab>(log_tab::KIND).first().is_some_and(|t| {
                ui.read(|cx| {
                    let t = t.read(cx);
                    !t.is_loading() && t.pages() > 0
                })
            })
        });
        self.tabs::<LogTab>(log_tab::KIND).remove(0)
    }

    fn wait_loaded(&mut self, log: &Entity<LogTab>) {
        self.wait_for("the log's page", |ui| {
            ui.read(|cx| !log.read(cx).is_loading())
        });
    }
}

fn oids(ui: &Ui, log: &Entity<LogTab>) -> Vec<String> {
    ui.read(|cx| {
        log.read(cx)
            .commits()
            .iter()
            .map(|c| c.oid.clone())
            .collect()
    })
}

/// A linear history of `n` commits to `log.txt`, made fast.
fn long_repo(n: usize) -> (tempfile::TempDir, Repo) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("long-repo"));
    let mut stream = String::new();
    for i in 0..n {
        let data = format!("version {i}\n");
        let message = format!("Change {i}\n");
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{}\ncommitter Ada <a@x> {} +0000\ndata {}\n{message}",
            i + 1,
            1_700_000_000 + i * 60,
            message.len(),
        ));
        if i > 0 {
            stream.push_str(&format!("from :{i}\n"));
        }
        stream.push_str(&format!(
            "M 100644 inline log.txt\ndata {}\n{data}\n",
            data.len()
        ));
    }
    repo.try_git(&["fast-import", "--quiet"], Some(&stream))
        .unwrap();
    repo.git(&["reset", "-q", "--hard", "main"]);
    (tmp, repo)
}

#[test]
fn a_wider_graph_makes_a_wider_row_so_the_log_scrolls_sideways() {
    assert_eq!(
        log_tab::row_min_width(100.) - log_tab::row_min_width(0.),
        100.
    );
}

#[test]
fn the_lanes_of_a_fork_and_a_merge() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let log = ui.show_log();
    let commits = ui.read(|cx| log.read(cx).commits().to_vec());
    let expected: Vec<String> = repo
        .git(&["log", "--format=%H"])
        .lines()
        .map(str::to_owned)
        .collect();
    let mut ours: Vec<String> = commits.iter().map(|c| c.oid.clone()).collect();
    let mut theirs = expected.clone();
    ours.sort();
    theirs.sort();
    assert_eq!(ours, theirs, "the same commits as git log");
    let row = |oid: &str| {
        commits
            .iter()
            .find(|c| c.oid == oid)
            .map(|c| c.graph.clone())
            .unwrap()
    };
    let out = |from, to| GraphEdge {
        from,
        to,
        kind: EdgeKind::Out,
    };
    let into = |from, to| GraphEdge {
        from,
        to,
        kind: EdgeKind::In,
    };

    // The merge, in the main lane, goes down to both parents: its first
    // parent in its own lane, the merged branch in a second lane.
    let merge = row(&script.merge);
    assert_eq!(merge.column, 0);
    assert!(merge.edges.contains(&out(0, 0)), "{merge:?}");
    assert!(merge.edges.contains(&out(0, 1)), "{merge:?}");
    // The branch's commit is in the second lane, the other side in the
    // first.
    assert_eq!(row(&script.feature).column, 1);
    assert_eq!(row(&script.insert).column, 0);
    // The fork: the branch's first commit goes down and left from the
    // second lane into the first, which comes into the root commit, the
    // last row.
    let feature = row(&script.feature);
    assert!(feature.edges.contains(&out(1, 0)), "{feature:?}");
    let root = row(&script.root);
    assert_eq!(commits.last().unwrap().oid, script.root);
    assert_eq!((root.column, root.edges.as_slice()), (0, &[into(0, 0)][..]));

    // Drawn: from the merge's dot down and right to the second lane, and
    // from the branch's dot down and left to the first, both in the
    // branch's colour.
    let (mid, bottom) = (ROW / 2., ROW);
    assert!(segments(&merge).contains(&Segment {
        from: (lane_x(0), mid),
        to: (lane_x(1), bottom),
        lane: 1,
    }));
    assert!(segments(&feature).contains(&Segment {
        from: (lane_x(1), mid),
        to: (lane_x(0), bottom),
        lane: 1,
    }));
    assert!(segments(&root).contains(&Segment {
        from: (lane_x(0), 0.),
        to: (lane_x(0), mid),
        lane: 0,
    }));
    // A row between the fork and the merge carries the other lane by.
    let between = commits
        .iter()
        .position(|c| c.oid == script.feature || c.oid == script.insert)
        .unwrap();
    let other = &commits[between].graph;
    assert!(
        other
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Through && e.from != other.column),
        "{other:?}"
    );

    // The rows are on screen, and a click opens the commit.
    let merge_row = commits.iter().position(|c| c.oid == script.merge).unwrap();
    ui.frame(|window, _| assert!(window.try_find(("log-row", merge_row)).is_some()));
    ui.frame(|window, cx| window.click(("log-row", merge_row), cx));
    ui.wait_for("the merge's diff", |ui| {
        ui.tabs::<CommitTab>(commit::KIND)
            .iter()
            .any(|t| ui.read(|cx| t.read(cx).oid() == script.merge && t.read(cx).view().is_some()))
    });
}

#[test]
fn a_log_read_before_head_moved_says_so_and_refreshes() {
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let log = ui.show_log();
    assert!(!ui.read(|cx| log.read(cx).is_stale()));
    assert!(ui.frame(|window, _| window.try_find("log-moved").is_none()));
    let before = oids(&ui, &log);

    repo.git(&["commit", "-q", "--allow-empty", "-m", "one more"]);
    let head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    ui.wait_for("the log to see HEAD move", |ui| {
        ui.read(|cx| log.read(cx).is_stale())
    });
    assert_eq!(oids(&ui, &log), before, "nothing reloads by itself");
    assert!(ui.frame(|window, _| window.try_find("log-moved").is_some()));

    ui.frame(|window, cx| window.click("log-refresh", cx));
    ui.wait_for("the refreshed log", |ui| {
        ui.read(|cx| {
            let l = log.read(cx);
            !l.is_loading() && l.commits().first().is_some_and(|c| c.oid == head)
        })
    });
    assert!(!ui.read(|cx| log.read(cx).is_stale()));
    assert!(ui.frame(|window, _| window.try_find("log-moved").is_none()));
}

#[test]
fn the_log_pages_in_as_it_scrolls() {
    const COMMITS: usize = 700;
    let (tmp, repo) = long_repo(COMMITS);
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let log = ui.show_log();
    let count = |ui: &Ui| ui.read(|cx| log.read(cx).commits().len());
    assert_eq!(count(&ui), PAGE as usize);
    assert!(ui.read(|cx| log.read(cx).has_more()));
    for expected in [2 * PAGE as usize, COMMITS] {
        let last = count(&ui) - 1;
        ui.read(|cx| log.read(cx).scroll_to(last));
        ui.wait_for("the next page", |ui| {
            ui.read(|cx| {
                let l = log.read(cx);
                !l.is_loading() && l.commits().len() == expected
            })
        });
    }
    assert!(!ui.read(|cx| log.read(cx).has_more()));
    assert_eq!(ui.read(|cx| log.read(cx).pages()), 3);
    let theirs: Vec<String> = repo
        .git(&["log", "--format=%H"])
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(oids(&ui, &log), theirs);
}

#[test]
fn a_commit_made_while_the_log_is_open_does_not_shift_its_pages() {
    const COMMITS: usize = PAGE as usize + 50;
    let (tmp, repo) = long_repo(COMMITS);
    let theirs: Vec<String> = repo
        .git(&["log", "--format=%H"])
        .lines()
        .map(str::to_owned)
        .collect();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let log = ui.show_log();
    // A commit after the first page came: the next page goes on from
    // where the first one started, without repeating or skipping a row.
    repo.git(&["commit", "-q", "--allow-empty", "-m", "Meanwhile"]);
    let last = ui.read(|cx| log.read(cx).commits().len()) - 1;
    ui.read(|cx| log.read(cx).scroll_to(last));
    ui.wait_for("the next page", |ui| {
        ui.read(|cx| {
            let l = log.read(cx);
            !l.is_loading() && l.pages() == 2
        })
    });
    assert_eq!(oids(&ui, &log), theirs);
}

#[test]
fn the_search_finds_commits_by_message_author_and_path() {
    let (tmp, repo, script) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let log = ui.show_log();
    let input = ui.read(|cx| log.read(cx).search_input().clone());

    // Typing searches messages after a pause.
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text("EIGHT", window, cx)));
    ui.settle();
    assert!(!ui.read(|cx| log.read(cx).is_searching()));
    ui.cx.executor().advance_clock(Duration::from_millis(300));
    ui.wait_for("the search", |ui| {
        ui.read(|cx| log.read(cx).is_searching() && !log.read(cx).is_loading())
    });
    assert_eq!(oids(&ui, &log), [script.feature.as_str()]);
    assert!(
        ui.read(|cx| log
            .read(cx)
            .commits()
            .iter()
            .all(|c| c.graph.edges.is_empty())),
        "matches have no graph"
    );
    assert_eq!(
        ui.read(|cx| log.read(cx).summary()),
        "1 found in messages for \u{201c}EIGHT\u{201d}"
    );

    // Authors, by name or email.
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text("cy@", window, cx)));
    ui.frame(|window, cx| window.click("log-field-author", cx));
    ui.wait_loaded(&log);
    assert_eq!(oids(&ui, &log), [script.insert.as_str()]);

    // Paths: every commit that changed a path containing the text.
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text("OLD.rs", window, cx)));
    ui.frame(|window, cx| window.click("log-field-path", cx));
    ui.wait_loaded(&log);
    let theirs: Vec<String> = repo
        .git(&["log", "--format=%H", "--", "src/old.rs"])
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(oids(&ui, &log), theirs);
    assert!(theirs.contains(&script.rename) && theirs.contains(&script.root));

    // Nothing found, then the whole log again.
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text("nothing like it", window, cx)));
    ui.cx.executor().advance_clock(Duration::from_millis(300));
    ui.wait_for("no matches", |ui| {
        ui.read(|cx| !log.read(cx).is_loading() && log.read(cx).commits().is_empty())
    });
    ui.frame(|window, _| assert!(window.try_find("log-message").is_some()));
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text("", window, cx)));
    ui.cx.executor().advance_clock(Duration::from_millis(300));
    ui.wait_for("the whole log", |ui| {
        ui.read(|cx| !log.read(cx).is_searching() && log.read(cx).commits().len() == 6)
    });
}

#[test]
fn the_log_is_in_the_palette_and_the_git_pane_without_key_hints() {
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    ui.read(|cx| {
        let registry = crate::commands::CommandRegistry::try_get(cx).unwrap();
        let command = registry.get("git.log").expect("the command");
        assert_eq!(command.title, "Git log");
        assert!(command.keys.is_empty());
    });
    ui.wait_git();
    ui.frame(|window, cx| window.click("sidebar-git", cx));
    ui.wait_for("the pane's log row", |ui| {
        ui.frame(|window, _| window.try_find("git-history-log").is_some())
    });
    ui.frame(|window, cx| window.click("git-history-log", cx));
    ui.wait_for("the log", |ui| {
        ui.tabs::<LogTab>(log_tab::KIND)
            .first()
            .is_some_and(|t| ui.read(|cx| t.read(cx).pages() > 0 && !t.read(cx).is_loading()))
    });
    let log = ui.tabs::<LogTab>(log_tab::KIND).remove(0);
    let summary = ui.read(|cx| log.read(cx).summary());
    assert_eq!(summary, "6 commits from HEAD");
    for key in ["Ctrl", "Cmd", "⌘", "Esc", "Enter", "Press ", "press "] {
        assert!(!summary.contains(key));
    }
    // Opening it again shows the same tab.
    ui.frame(|window, cx| window.dispatch_action(Box::new(ShowLog), cx));
    ui.settle();
    assert_eq!(ui.tabs::<LogTab>(log_tab::KIND).len(), 1);
}

/// A 100,000-commit history: how long a page takes and what a frame costs
/// while scrolling through it. Slow to set up, so run by hand:
/// `cargo test -p coqo --release -- --ignored a_long_log_scrolls_smoothly --nocapture`.
#[test]
#[ignore = "slow: 100,000 commits; run by hand for the numbers"]
fn a_long_log_scrolls_smoothly() {
    const COMMITS: usize = 100_000;
    let t = Instant::now();
    let (tmp, repo) = long_repo(COMMITS);
    println!("made {COMMITS} commits in {:?}", t.elapsed());
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let t = Instant::now();
    let log = ui.show_log();
    let first = t.elapsed();
    // Scroll a screen at a time through the first pages, then jump far.
    let mut frames = Vec::new();
    let mut page_waits = Vec::new();
    let rows_per_screen = 25;
    let mut at = 0;
    while at < 3 * PAGE as usize {
        at += rows_per_screen;
        ui.read(|cx| log.read(cx).scroll_to(at));
        let t = Instant::now();
        ui.settle();
        frames.push(t.elapsed());
        if ui.read(|cx| log.read(cx).is_loading()) {
            let t = Instant::now();
            ui.wait_loaded(&log);
            page_waits.push(t.elapsed());
        }
    }
    // Deep pages: the walk to a page far down.
    let deep = Instant::now();
    while ui.read(|cx| log.read(cx).commits().len()) < 20 * PAGE as usize {
        let last = ui.read(|cx| log.read(cx).commits().len()) - 1;
        ui.read(|cx| log.read(cx).scroll_to(last));
        ui.wait_loaded(&log);
        assert!(deep.elapsed() < TIMEOUT * 10, "deep pages took too long");
    }
    let deep = deep.elapsed();
    // The last page on its own: `git/log` walks from `HEAD` to lay out the
    // lanes, so a page costs more the further down it is.
    let git = coqo_git::Git::new(coqo_git::GitOptions::default());
    let t = Instant::now();
    let last = git
        .open(repo.path())
        .unwrap()
        .log(&coqo_git::LogOptions {
            skip: COMMITS - PAGE as usize,
            limit: PAGE as usize,
            ..Default::default()
        })
        .unwrap();
    println!("the last page on its own: {:?}", t.elapsed());
    assert_eq!(last.commits.len(), PAGE as usize);
    frames.sort();
    page_waits.sort();
    let p = |v: &[Duration], q: f64| v[((v.len() - 1) as f64 * q) as usize];
    println!(
        "first page {first:?}; {} scroll frames p50 {:?} p95 {:?} max {:?}; \
         page loads p50 {:?} max {:?}; 17 more pages (to {} commits) in {deep:?}",
        frames.len(),
        p(&frames, 0.5),
        p(&frames, 0.95),
        frames.last().unwrap(),
        p(&page_waits, 0.5),
        page_waits.last().unwrap(),
        20 * PAGE,
    );
}

/// Offscreen renders of the log for `docs/design/screenshots/`:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored log_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn log_screenshots() {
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

    // A main line, a feature branch and a fix merged in: `t1` passes lane
    // 1 by, `i1` comes into the commit, `o1` and `o2>0` go out to a parent.
    let edge = |token: &str| {
        let (kind, lanes) = token.split_at(1);
        let (from, to) = match lanes.split_once('>') {
            Some((a, b)) => (a.parse().unwrap(), b.parse().unwrap()),
            None => (lanes.parse().unwrap(), lanes.parse().unwrap()),
        };
        let kind = match kind {
            "t" => EdgeKind::Through,
            "i" => EdgeKind::In,
            _ => EdgeKind::Out,
        };
        GraphEdge { from, to, kind }
    };
    /// Lane, edges, author, summary, hours ago, refs.
    type Entry<'a> = (u32, &'a str, &'a str, &'a str, i64, &'a [&'a str]);
    let entries: [Entry; 14] = [
        (
            0,
            "o0 o0>1",
            "Dee Dev",
            "Merge branch 'log-graph'",
            1,
            &["HEAD", "main"],
        ),
        (
            1,
            "t0 i1 o1",
            "Cy Coder",
            "Draw the lanes on a canvas",
            3,
            &["log-graph"],
        ),
        (0, "i0 t1 o0", "Ada Lovelace", "Bump gix to 0.73", 20, &[]),
        (
            1,
            "t0 i1 o1",
            "Cy Coder",
            "Page the log in as it scrolls",
            26,
            &[],
        ),
        (
            0,
            "i0 t1 o0 o0>2",
            "Dee Dev",
            "Merge branch 'fix-blame-age'",
            30,
            &[],
        ),
        (
            2,
            "t0 t1 i2 o2",
            "Bea Builder",
            "Map edited lines onto HEAD",
            34,
            &["fix-blame-age"],
        ),
        (
            1,
            "t0 i1 o1 t2",
            "Cy Coder",
            "Search messages, authors and paths",
            50,
            &[],
        ),
        (
            2,
            "t0 t1 i2 o2>0",
            "Bea Builder",
            "Fix the blame card's age",
            52,
            &[],
        ),
        (
            0,
            "i0 t1 o0",
            "Ada Lovelace",
            "Add the git-log tab kind",
            70,
            &[],
        ),
        (
            1,
            "t0 i1 o1>0",
            "Cy Coder",
            "Ask git/log for a search",
            75,
            &[],
        ),
        (0, "i0 o0", "Eve Editor", "Release v0.4.0", 120, &["v0.4.0"]),
        (
            0,
            "i0 o0",
            "Ada Lovelace",
            "Keep the daemon up while busy",
            200,
            &[],
        ),
        (
            0,
            "i0 o0",
            "Bea Builder",
            "Serve JSON-RPC on the socket",
            500,
            &[],
        ),
        (0, "i0", "Ada Lovelace", "Add the daemon", 900, &["v0.1.0"]),
    ];
    let t = now();
    let commits: Vec<LogCommit> = entries
        .iter()
        .enumerate()
        .map(
            |(i, (column, edges, author, summary, hours, refs))| LogCommit {
                oid: format!("{i:x}a3f9c{i:x}e1").repeat(5)[..40].to_owned(),
                parents: Vec::new(),
                author: (*author).into(),
                email: String::new(),
                time: t - hours * 3_600,
                summary: (*summary).into(),
                refs: refs.iter().map(|r| (*r).to_owned()).collect(),
                graph: GraphRow {
                    column: *column,
                    edges: edges.split(' ').map(edge).collect(),
                },
                path: None,
            },
        )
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
                    LogTab::with_commits(
                        WorkspaceId("ws".into()),
                        RootId(0),
                        commits.clone(),
                        window,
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
        let path = dir.join(format!("coqo-log-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

#[test]
fn a_change_in_another_workspaces_root_is_not_this_logs_head_moving() {
    use crate::git::model::{GitModel, GitModelEvent};
    use coqo_protocol::methods::{git::GitChangeKind, workspace::WorkspaceId};
    let (tmp, repo, _) = scripted_repo();
    let mut ui = open_ui(repo.path().to_owned(), tmp);
    let log = ui.show_log();
    let model = ui.frame(GitModel::for_window);
    let (workspace, root) = ui.read(|cx| {
        let t = log.read(cx);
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
    ui.frame(|_, cx| log.update(cx, |t, _| t.move_to_workspace(WorkspaceId("other".into()))));
    head_changed(&mut ui);
    assert!(!ui.read(|cx| log.read(cx).is_checking()), "not its root");

    // The same change in its own workspace is checked.
    ui.frame(|_, cx| log.update(cx, |t, _| t.move_to_workspace(workspace)));
    head_changed(&mut ui);
    assert!(ui.read(|cx| log.read(cx).is_checking()));
}
