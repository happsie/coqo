// SPDX-License-Identifier: Apache-2.0

//! The review model: patches, hunks, line selections, content hashes and
//! viewed marks. The view against a real repository and `coqod` is tested
//! with the Git tab (`git/tests.rs`).

use coqo_protocol::methods::git::{DiffLine, FileDiff, FileSide, Hunk, LineKind, LineSelection};
use coqo_ui::{
    diff::{LineRange, LineRef, Side},
    serde_json::json,
};

use super::{
    patch::{self, content_hash, hunks, selection, to_patch},
    viewed::{Viewed, viewed_key},
};

/// A file of `n` lines `line {i}`, with `changes` applied as
/// `(old line, replacement lines)`: each removes that line and adds the
/// replacements, in one hunk with `context` lines around changes.
pub fn file_diff(path: &str, n: u32, changes: &[(u32, &[&str])], context: u32) -> FileDiff {
    let mut all: Vec<DiffLine> = Vec::new();
    let (mut old, mut new) = (1u32, 1u32);
    while old <= n {
        match changes.iter().find(|(at, _)| *at == old) {
            Some((_, added)) => {
                all.push(line(
                    LineKind::Removed,
                    Some(old),
                    None,
                    &format!("line {old}"),
                ));
                for a in *added {
                    all.push(line(LineKind::Added, None, Some(new), a));
                    new += 1;
                }
            }
            None => {
                all.push(line(
                    LineKind::Context,
                    Some(old),
                    Some(new),
                    &format!("line {old}"),
                ));
                new += 1;
            }
        }
        old += 1;
    }
    // Keep only `context` lines around changes, in git's hunks.
    let changed: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind != LineKind::Context)
        .map(|(i, _)| i)
        .collect();
    let keep = |i: usize| changed.iter().any(|&c| i.abs_diff(c) <= context as usize);
    let mut hunks_out: Vec<Hunk> = Vec::new();
    let mut current: Option<Vec<DiffLine>> = None;
    for (i, l) in all.iter().enumerate() {
        if keep(i) {
            current.get_or_insert_with(Vec::new).push(l.clone());
        } else if let Some(lines) = current.take() {
            hunks_out.push(hunk(lines));
        }
    }
    if let Some(lines) = current.take() {
        hunks_out.push(hunk(lines));
    }
    let additions = all.iter().filter(|l| l.kind == LineKind::Added).count() as u32;
    let deletions = all.iter().filter(|l| l.kind == LineKind::Removed).count() as u32;
    FileDiff {
        path: path.into(),
        orig_path: None,
        old: Some(FileSide {
            mode: 0o100644,
            oid: None,
        }),
        new: Some(FileSide {
            mode: 0o100644,
            oid: None,
        }),
        binary: false,
        hunks: hunks_out,
        additions,
        deletions,
    }
}

fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
    DiffLine {
        kind,
        old_line: old,
        new_line: new,
        text: text.into(),
        newline: true,
    }
}

fn hunk(lines: Vec<DiffLine>) -> Hunk {
    let first_old = lines.iter().find_map(|l| l.old_line).unwrap_or(0);
    let first_new = lines.iter().find_map(|l| l.new_line).unwrap_or(0);
    let old_lines = lines.iter().filter(|l| l.kind != LineKind::Added).count() as u32;
    let new_lines = lines.iter().filter(|l| l.kind != LineKind::Removed).count() as u32;
    Hunk {
        old_start: first_old,
        old_lines,
        new_start: first_new,
        new_lines,
        section: None,
        lines,
    }
}

fn sel(removed: &[u32], added: &[u32]) -> LineSelection {
    LineSelection {
        removed: removed.to_vec(),
        added: added.to_vec(),
    }
}

#[test]
fn a_file_diff_becomes_a_unified_patch() {
    let mut d = file_diff("src/a b.rs", 6, &[(3, &["three", "and a half"])], 1);
    d.hunks[0].section = Some("fn main()".into());
    d.hunks[0].lines.last_mut().unwrap().newline = false;
    // Header counts come from the lines, not from the provider.
    d.hunks[0].old_lines = 99;
    assert_eq!(
        to_patch(&d),
        "diff --git a/src/a b.rs b/src/a b.rs\n\
         --- a/src/a b.rs\n\
         +++ b/src/a b.rs\n\
         @@ -2,3 +2,4 @@ fn main()\n \
         line 2\n\
         -line 3\n\
         +three\n\
         +and a half\n \
         line 4\n\
         \\ No newline at end of file\n"
    );
}

#[test]
fn added_deleted_and_binary_files_get_their_headers() {
    let mut added = file_diff("new.txt", 1, &[(1, &["x"])], 3);
    added.old = None;
    assert!(to_patch(&added).contains("new file mode 100644\n--- /dev/null\n+++ b/new.txt\n"));
    let mut gone = file_diff("old.txt", 1, &[(1, &[])], 3);
    gone.new = None;
    assert!(to_patch(&gone).contains("deleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n"));
    let mut bin = file_diff("logo.png", 1, &[(1, &["x"])], 3);
    bin.binary = true;
    assert!(to_patch(&bin).ends_with("Binary files a/logo.png and b/logo.png differ\n"));
    // Names git quotes stay quoted.
    let tab = file_diff("a\tb", 1, &[(1, &["x"])], 3);
    assert!(to_patch(&tab).starts_with("diff --git \"a/a\\tb\" \"b/a\\tb\"\n"));
}

#[test]
fn hunks_group_changes_the_way_git_does() {
    // Lines 5 and 12 are six unchanged lines apart: one hunk. Line 30 is
    // far away: a second one.
    let d = file_diff(
        "f",
        40,
        &[(5, &["five"]), (12, &["twelve", "twelve b"]), (30, &[])],
        10_000,
    );
    assert_eq!(d.hunks.len(), 1, "full context: one patch hunk");
    let h = hunks(&d);
    assert_eq!(h.len(), 2);
    assert_eq!(h[0].first, LineRef::new("f", Side::Old, 5));
    assert_eq!(h[0].lines, sel(&[5, 12], &[5, 12, 13]));
    assert_eq!(h[1].first, LineRef::new("f", Side::Old, 30));
    assert_eq!(h[1].lines, sel(&[30], &[]));

    // Seven lines apart: two hunks, as with `git diff -U3`.
    let d = file_diff("f", 40, &[(5, &["five"]), (13, &["thirteen"])], 10_000);
    assert_eq!(hunks(&d).len(), 2);
    // And the same hunks from a patch with git's default context.
    let narrow = file_diff("f", 40, &[(5, &["five"]), (13, &["thirteen"])], 3);
    assert_eq!(narrow.hunks.len(), 2);
    assert_eq!(hunks(&narrow), hunks(&d));
    assert_eq!(patch::HUNK_GAP, 6);
}

#[test]
fn an_added_only_hunk_starts_on_the_new_side() {
    // Line 3 replaced by nothing on the old side is a removal; an insertion
    // shows as removed-then-added here, so build one by hand.
    let mut d = file_diff("f", 4, &[], 10_000);
    d.hunks = vec![hunk(vec![
        line(LineKind::Context, Some(1), Some(1), "a"),
        line(LineKind::Added, None, Some(2), "new"),
        line(LineKind::Context, Some(2), Some(3), "b"),
    ])];
    let h = hunks(&d);
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].first, LineRef::new("f", Side::New, 2));
    assert_eq!(h[0].lines, sel(&[], &[2]));
}

#[test]
fn a_selection_takes_the_changed_lines_it_covers() {
    let d = file_diff(
        "f",
        20,
        &[(5, &["five", "five b"]), (8, &["eight"])],
        10_000,
    );
    // Split mode, new column, lines 5..6: only those additions.
    let r = LineRange::lines("f", Side::New, 5, 6);
    assert_eq!(selection(&d, &r), sel(&[], &[5, 6]));
    // Old column, from line 4 (context) to 8: both removals.
    let r = LineRange::lines("f", Side::Old, 4, 8);
    assert_eq!(selection(&d, &r), sel(&[5, 8], &[]));
    // Unified: from removed line 5 to added line 9 (`eight`).
    let r = LineRange {
        path: "f".into(),
        start: (Side::Old, 5),
        end: (Side::New, 9),
    };
    assert_eq!(selection(&d, &r), sel(&[5, 8], &[5, 6, 9]));
    // Backwards ends, and context only.
    let r = LineRange::lines("f", Side::New, 6, 5);
    assert_eq!(selection(&d, &r), sel(&[], &[5, 6]));
    let r = LineRange::lines("f", Side::New, 1, 3);
    assert_eq!(selection(&d, &r), sel(&[], &[]));
    // Lines the diff does not have.
    let r = LineRange::lines("f", Side::New, 400, 401);
    assert_eq!(selection(&d, &r), LineSelection::default());
}

#[test]
fn the_content_hash_follows_the_change_not_the_context() {
    let narrow = file_diff("f", 40, &[(5, &["five"])], 3);
    let wide = file_diff("f", 40, &[(5, &["five"])], 10_000);
    assert_eq!(content_hash(&narrow), content_hash(&wide));
    let other = file_diff("f", 40, &[(5, &["FIVE"])], 3);
    assert_ne!(content_hash(&narrow), content_hash(&other));
    let more = file_diff("f", 40, &[(5, &["five"]), (30, &["thirty"])], 3);
    assert_ne!(content_hash(&narrow), content_hash(&more));
    let renamed = file_diff("g", 40, &[(5, &["five"])], 3);
    assert_ne!(content_hash(&narrow), content_hash(&renamed));
    // Stable across builds: a fixed value.
    assert_eq!(content_hash(&narrow).len(), 16);
    assert_eq!(content_hash(&narrow), content_hash(&narrow.clone()));
}

#[test]
fn viewed_marks_persist_and_reset_when_the_change_does() {
    let mut v = Viewed::default();
    assert_eq!(v.to_value(), json!(null));
    v.set("a.rs", "h1", true);
    v.set("b.rs", "h2", true);
    let stored = v.to_value();
    assert_eq!(stored, json!({"a.rs": "h1", "b.rs": "h2"}));
    let back = Viewed::from_value(Some(&stored));
    assert_eq!(back, v);
    assert!(back.is_viewed("a.rs", "h1"));
    assert!(
        !back.is_viewed("a.rs", "h-new"),
        "a new change is not viewed"
    );

    // a.rs changed, b.rs is not loaded yet, c.rs left the diff.
    v.set("c.rs", "h3", true);
    assert!(v.retain_current([("a.rs", Some("h-new")), ("b.rs", None)]));
    assert_eq!(v.to_value(), json!({"b.rs": "h2"}));
    assert!(!v.retain_current([("b.rs", Some("h2"))]));
    v.set("b.rs", "h2", false);
    assert_eq!(v.len(), 0);

    // Garbage reads as nothing viewed.
    assert_eq!(Viewed::from_value(Some(&json!([1, 2]))), Viewed::default());
    assert_eq!(
        Viewed::from_value(Some(&json!({"a": 1, "b": "h"}))).to_value(),
        json!({"b": "h"})
    );
}

#[test]
fn the_stored_files_width_is_clamped_and_garbage_reads_as_the_default() {
    use super::viewed::FILES_WIDTH;
    let files_width = |v: Option<&coqo_ui::serde_json::Value>| FILES_WIDTH.read(v);
    assert_eq!(files_width(None), 280.);
    assert_eq!(files_width(Some(&json!(320.5))), 320.5);
    assert_eq!(files_width(Some(&json!(5))), 140.);
    assert_eq!(files_width(Some(&json!(9000))), 640.);
    assert_eq!(files_width(Some(&json!("wide"))), 280.);
}

#[test]
fn viewed_keys_are_short_and_per_identity() {
    let a = viewed_key("git:0:index..worktree");
    let b = viewed_key("git:0:HEAD..index");
    assert_ne!(a, b);
    assert!(a.starts_with("ui.diff.viewed."));
    assert!(viewed_key(&"x".repeat(1000)).len() <= 128);
}

// The view, on GPUI's headless platform with a fixed source.

pub(crate) mod view {
    use std::{cell::RefCell, rc::Rc, time::Instant};

    use coqo_protocol::methods::git::{FileChange, FileDiff, LineSelection};
    use coqo_ui::{
        Appearance,
        diff::{DiffMode, GutterMarker, LineRange, LineRef, LineTint, Side, Slot, SlotTarget},
        gpui::{
            AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Entity,
            InteractiveElement as _, IntoElement as _, ParentElement as _, Point, ScrollDelta,
            SharedString, Styled as _, Window, WindowBounds, WindowOptions, div, point, px, size,
        },
        test::{TestAppContext, TestWindowExt as _},
        widgets::TestSupportExt as _,
    };

    use futures::future::BoxFuture;

    use super::file_diff;
    use crate::diff::{
        DiffOverlay, DiffSource, DiffView, Status,
        large::{BIG_DIFF_FILES, PREFETCH},
        source::{SourceError, SourceFile, StaticSource},
    };

    struct Harness {
        cx: TestAppContext,
        window: AnyWindowHandle,
        view: Entity<DiffView>,
    }

    fn open(files: Vec<FileDiff>, size_px: (f32, f32)) -> Harness {
        let source = StaticSource {
            identity: "test".into(),
            base: "main".into(),
            head: "topic".into(),
            files,
            versions: None,
        };
        open_source(Rc::new(source), size_px)
    }

    fn open_source(source: Rc<dyn DiffSource>, size_px: (f32, f32)) -> Harness {
        let cx = TestAppContext::single();
        let (window, view) = cx.update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            crate::diff::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(size_px.0), px(size_px.1)),
                })),
                ..Default::default()
            };
            coqo_ui::open_window(options, cx, |window, cx| {
                cx.new(|cx| DiffView::new(source, None, window, cx))
            })
            .expect("open window")
        });
        let mut h = Harness { cx, window, view };
        h.settle();
        assert_eq!(
            h.cx.read(|cx| h.view.read(cx).status().clone()),
            Status::Ready
        );
        h
    }

    impl Harness {
        fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    f(window, cx)
                })
                .unwrap()
        }

        /// Let loads and the body's first layouts finish.
        fn settle(&mut self) {
            for _ in 0..4 {
                self.cx.run_until_parked();
                self.frame(|_, _| ());
            }
        }

        fn focus_body(&mut self) {
            let focus = self
                .cx
                .read(|cx| self.view.read(cx).viewer().focus_handle(cx));
            self.frame(|window, cx| window.focus(&focus, cx));
        }

        fn press(&mut self, key: &str) {
            self.frame(|window, cx| window.press(key, cx));
            self.settle();
        }

        fn selected(&mut self) -> Option<String> {
            self.cx
                .read(|cx| self.view.read(cx).selected_file().map(str::to_owned))
        }
    }

    #[test]
    fn dragging_the_handle_resizes_the_files_list_within_limits() {
        let mut h = open(
            vec![file_diff("a.rs", 30, &[(4, &["four"])], 10_000)],
            (1400., 800.),
        );
        let files = |h: &mut Harness| h.frame(|w, _| w.find("diff-files").bounds().size.width);
        assert_eq!(files(&mut h), px(280.));
        let handle = h.frame(|w, _| w.find("diff-files-handle").bounds().center());
        h.frame(|w, cx| w.drag(handle, point(handle.x + px(100.), handle.y), cx));
        h.settle();
        assert!((files(&mut h) - px(380.)).abs() <= px(1.));
        let handle = h.frame(|w, _| w.find("diff-files-handle").bounds().center());
        h.frame(|w, cx| w.drag(handle, point(px(2.), handle.y), cx));
        h.settle();
        assert_eq!(files(&mut h), px(140.));
        let handle = h.frame(|w, _| w.find("diff-files-handle").bounds().center());
        h.frame(|w, cx| w.drag(handle, point(px(1300.), handle.y), cx));
        h.settle();
        assert_eq!(files(&mut h), px(640.));
        assert_eq!(h.cx.read(|cx| h.view.read(cx).files_width()), px(640.));
    }

    #[test]
    fn the_files_list_folds_by_hand_and_in_a_narrow_view() {
        let mut h = open(
            vec![file_diff("a.rs", 30, &[(4, &["four"])], 10_000)],
            (1400., 800.),
        );
        let shows = |h: &mut Harness, id: &'static str| {
            h.frame(|w, _| w.try_find(id).is_some_and(|e| e.visible()))
        };
        let body = |h: &mut Harness| h.frame(|w, _| w.find("diff-body").bounds().size.width);
        let wide = body(&mut h);
        h.frame(|w, cx| w.click("diff-files-fold", cx));
        h.settle();
        assert!(!shows(&mut h, "diff-files"));
        assert!(!shows(&mut h, "diff-files-handle"));
        assert!(shows(&mut h, "diff-files-folded"));
        assert!(body(&mut h) > wide, "the diff takes the room");
        h.frame(|w, cx| w.click("diff-files-unfold", cx));
        h.settle();
        assert!(shows(&mut h, "diff-files"));

        // A narrow view folds it; a wide one brings it back.
        h.cx.simulate_window_resize(h.window, size(px(700.), px(800.)));
        h.settle();
        assert!(shows(&mut h, "diff-files-folded"));
        h.cx.simulate_window_resize(h.window, size(px(1400.), px(800.)));
        h.settle();
        assert!(shows(&mut h, "diff-files"));
    }

    #[test]
    fn keys_move_between_files_and_mark_them_viewed() {
        let mut h = open(
            vec![
                file_diff("a.rs", 30, &[(4, &["four"])], 10_000),
                file_diff("b.rs", 30, &[(9, &["nine"])], 10_000),
            ],
            (1200., 800.),
        );
        assert_eq!(h.selected().as_deref(), Some("a.rs"));
        h.focus_body();
        h.press("shift-j");
        assert_eq!(h.selected().as_deref(), Some("b.rs"));
        h.press("shift-j");
        assert_eq!(
            h.selected().as_deref(),
            Some("b.rs"),
            "no wrap past the end"
        );
        h.press("v");
        assert!(h.cx.read(|cx| h.view.read(cx).is_viewed("b.rs")));
        assert_eq!(h.cx.read(|cx| h.view.read(cx).viewed_count()), (1, 2));
        h.press("shift-k");
        assert_eq!(h.selected().as_deref(), Some("a.rs"));
        h.press("m");
        assert_eq!(h.cx.read(|cx| h.view.read(cx).mode(cx)), DiffMode::Unified);
        // Hunk keys move the body; they need not change the file.
        h.press("j");
        h.press("k");
        assert_eq!(h.selected().as_deref(), Some("a.rs"));
        // The file list: clicking a row shows it, its checkbox marks it.
        h.frame(|window, cx| window.click(("diff-file", 1usize), cx));
        assert_eq!(h.selected().as_deref(), Some("b.rs"));
        h.frame(|window, cx| window.click(("diff-viewed", 0usize), cx));
        assert_eq!(h.cx.read(|cx| h.view.read(cx).viewed_count()), (2, 2));
        assert_eq!(
            h.selected().as_deref(),
            Some("b.rs"),
            "the checkbox only marks"
        );
        // A fixed source cannot stage: no hunk buttons.
        h.settle();
        assert!(h.frame(|window, _| window.try_find(("diff-stage-hunk", 0usize)).is_none()));
    }

    /// An overlay like the ones #94 and #100 add.
    #[derive(Default)]
    struct Notes {
        added: RefCell<Vec<LineRange>>,
    }

    impl DiffOverlay for Notes {
        fn markers(&self, path: &str, _: &FileDiff, _: &App) -> Vec<GutterMarker> {
            vec![GutterMarker {
                id: ("note-marker", 0usize).into(),
                at: LineRef::new(path.to_owned(), Side::New, 20),
                label: "Step 1".into(),
            }]
        }

        fn render_marker(&self, marker: &GutterMarker, _: &mut Window, _: &mut App) -> AnyElement {
            div()
                .id(marker.id.clone())
                .test_support()
                .size_full()
                .child("1")
                .into_any_element()
        }

        fn slots(&self, path: &str, _: &FileDiff, _: &App) -> Vec<Slot> {
            vec![Slot {
                id: ("note", 0usize).into(),
                at: SlotTarget::Line(LineRef::new(path.to_owned(), Side::New, 20)),
            }]
        }

        fn render_slot(&self, slot: &Slot, _: &mut Window, _: &mut App) -> AnyElement {
            div()
                .id(slot.id.clone())
                .test_support()
                .child("A comment thread")
                .into_any_element()
        }

        fn tints(&self, path: &str, _: &FileDiff, _: &App) -> Vec<LineTint> {
            vec![LineTint {
                range: LineRange::lines(path.to_owned(), Side::New, 19, 21),
                color: coqo_ui::gpui::hsla(0.1, 0.5, 0.5, 0.2),
                accent: None,
            }]
        }

        fn wants_add(&self) -> bool {
            true
        }

        fn on_add(&self, range: &LineRange, _: &mut Window, _: &mut App) {
            self.added.borrow_mut().push(range.clone());
        }
    }

    #[test]
    fn overlays_put_markers_and_slots_on_lines() {
        let mut h = open(
            vec![
                file_diff("a.rs", 40, &[(20, &["twenty"])], 10_000),
                file_diff("b.rs", 40, &[(3, &["three"])], 10_000),
            ],
            (1200., 800.),
        );
        let notes = Rc::new(Notes::default());
        h.view
            .update(&mut h.cx, |v, cx| v.add_overlay(notes.clone(), cx));
        h.settle();
        assert!(h.frame(|window, _| window.try_find(("note-marker", 0usize)).is_some()));
        assert!(h.frame(|window, _| window.try_find(("note", 0usize)).is_some()));
        assert!(notes.added.borrow().is_empty());

        // A line address shows its file and line (a walkthrough step).
        let at = LineRef::new("b.rs", Side::New, 3);
        h.view.update(&mut h.cx, |v, cx| v.scroll_to(&at, cx));
        h.settle();
        assert_eq!(h.selected().as_deref(), Some("b.rs"));
        assert!(h.cx.read(|cx| h.view.read(cx).viewer().has_line(&at, cx)));
    }

    /// PLAN S4 / ADR 0002: a 5,000-line file side by side, with a hundred
    /// hunks, scrolls within a frame budget.
    #[test]
    fn a_five_thousand_line_diff_scrolls_side_by_side() {
        let changes: Vec<(u32, Vec<String>)> = (0..100)
            .map(|i| {
                let at = 20 + i * 49;
                (
                    at,
                    vec![format!("changed {at}"), format!("added after {at}")],
                )
            })
            .collect();
        let refs: Vec<(u32, Vec<&str>)> = changes
            .iter()
            .map(|(at, v)| (*at, v.iter().map(String::as_str).collect()))
            .collect();
        let refs: Vec<(u32, &[&str])> = refs.iter().map(|(at, v)| (*at, v.as_slice())).collect();
        let big = file_diff("big.rs", 5_000, &refs, 10_000);
        assert!(big.additions >= 200);
        let mut h = open(vec![big], (1440., 900.));
        assert_eq!(h.cx.read(|cx| h.view.read(cx).mode(cx)), DiffMode::Split);
        assert_eq!(h.cx.read(|cx| h.view.read(cx).hunks().len()), 100);
        // Open every fold: all 5,000 lines are rows.
        let viewer = h.cx.read(|cx| h.view.read(cx).viewer().clone());
        h.cx.update(|cx| viewer.expand_all(cx));
        h.settle();
        let mut frames = Vec::new();
        for _ in 0..120 {
            let start = Instant::now();
            h.frame(|window, cx| {
                window.scroll(
                    "diff-body",
                    ScrollDelta::Pixels(point(px(0.), px(-240.))),
                    cx,
                )
            });
            frames.push(start.elapsed());
        }
        frames.sort();
        let p50 = frames[frames.len() / 2];
        let p99 = frames[frames.len() * 99 / 100];
        println!("5k-line split diff scroll: p50 {p50:?}, p99 {p99:?} per frame");
        // The frame budget holds for optimized builds. Debug builds on
        // shared CI runners are slow and noisy, so they check the median
        // against a bound that only the pathological breaks: laying out
        // all 5,000 rows every frame takes seconds there.
        if cfg!(debug_assertions) {
            assert!(
                p50.as_millis() <= 1_000,
                "p50 {p50:?} over 1000 ms (p99 {p99:?})"
            );
        } else {
            assert!(
                p99.as_millis() <= 16,
                "p99 {p99:?} over 16 ms (p50 {p50:?})"
            );
        }
        let last = LineRef::new("big.rs", Side::New, 5_100);
        assert!(h.cx.read(|cx| viewer.has_line(&last, cx)));
    }

    /// A synthetic huge diff: `n` files of 100 changed lines each, with a
    /// lockfile and a minified bundle among them. Bodies are made when
    /// asked for, and every request is recorded.
    struct Huge {
        files: Vec<SourceFile>,
        asked: Rc<RefCell<Vec<String>>>,
    }

    impl Huge {
        const LOCK: usize = 7;
        const MIN: usize = 9;

        fn new(n: usize) -> (Self, Rc<RefCell<Vec<String>>>) {
            let asked = Rc::new(RefCell::new(Vec::new()));
            let files = (0..n)
                .map(|i| {
                    let path = match i {
                        Self::LOCK => "web/yarn.lock".to_owned(),
                        Self::MIN => "web/dist/app.min.js".to_owned(),
                        _ => format!("src/m{:02}/file_{i:04}.rs", i / 100),
                    };
                    SourceFile {
                        path,
                        change: FileChange::Modified,
                        orig_path: None,
                        additions: 50,
                        deletions: 50,
                        binary: false,
                        hash: None,
                    }
                })
                .collect();
            (
                Self {
                    files,
                    asked: asked.clone(),
                },
                asked,
            )
        }
    }

    impl DiffSource for Huge {
        fn identity(&self) -> String {
            "huge".into()
        }

        fn base_label(&self) -> SharedString {
            "main".into()
        }

        fn head_label(&self) -> SharedString {
            "topic".into()
        }

        fn files(&self, _: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
            let files = self.files.clone();
            Box::pin(async move { Ok(files) })
        }

        fn file(
            &self,
            file: &SourceFile,
            _: &mut App,
        ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
            self.asked.borrow_mut().push(file.path.clone());
            let diff = file_diff(&file.path, 200, &[(50, &["changed"])], 10_000);
            Box::pin(async move { Ok(diff) })
        }
    }

    /// Which of the file list's rows `ids` are built.
    fn built(h: &mut Harness, ids: &[usize]) -> Vec<bool> {
        ids.iter()
            .map(|i| h.frame(|window, _| window.try_find(("diff-file", *i)).is_some()))
            .collect()
    }

    /// #244: 2,000 files and 200,000 changed lines open as a list, with
    /// only the shown file and its neighbours read, and the list builds
    /// only the rows in view.
    #[test]
    fn a_huge_diff_opens_with_only_the_files_in_view_loaded() {
        let (source, asked) = Huge::new(2_000);
        let lines: u32 = source.files.iter().map(|f| f.additions + f.deletions).sum();
        assert!(lines >= 200_000);
        let start = Instant::now();
        let mut h = open_source(Rc::new(source), (1440., 900.));
        let opened = start.elapsed();
        println!("2,000-file diff open to the first file: {opened:?}");
        assert_eq!(h.cx.read(|cx| h.view.read(cx).files().len()), 2_000);
        assert!(h.cx.read(|cx| h.view.read(cx).is_big()));
        assert_eq!(h.selected().as_deref(), Some("src/m00/file_0000.rs"));
        // The first file and PREFETCH after it; nothing else.
        let asked_now = asked.borrow().clone();
        assert_eq!(asked_now.len(), 1 + PREFETCH, "{asked_now:?}");
        assert_eq!(h.cx.read(|cx| h.view.read(cx).loaded_count()), 1 + PREFETCH);
        assert!(h.cx.read(|cx| h.view.read(cx).file_diff("src/m00/file_0000.rs").is_some()));
        assert!(h.frame(|window, _| window.try_find("diff-body").is_some()));
        // Only the rows in view exist, not 2,000.
        assert_eq!(
            built(&mut h, &[0, 5, 1_000, 1_999]),
            vec![true, true, false, false]
        );
        // The count covers every file, loaded or not.
        assert_eq!(h.cx.read(|cx| h.view.read(cx).viewed_count()), (0, 2_000));
        if cfg!(debug_assertions) {
            assert!(opened.as_secs() <= 20, "open took {opened:?}");
        } else {
            assert!(opened.as_millis() <= 1_000, "open took {opened:?}");
        }
        // Scrolling the list stays within the frame budget.
        let mut frames = Vec::new();
        for _ in 0..120 {
            let start = Instant::now();
            h.frame(|window, cx| {
                window.scroll(
                    "diff-file-list",
                    ScrollDelta::Pixels(point(px(0.), px(-400.))),
                    cx,
                )
            });
            frames.push(start.elapsed());
        }
        frames.sort();
        let (p50, p99) = (frames[frames.len() / 2], frames[frames.len() * 99 / 100]);
        println!("2,000-file list scroll: p50 {p50:?}, p99 {p99:?} per frame");
        if cfg!(debug_assertions) {
            assert!(p50.as_millis() <= 1_000, "p50 {p50:?} (p99 {p99:?})");
        } else {
            assert!(p99.as_millis() <= 16, "p99 {p99:?} (p50 {p50:?})");
        }
        // Scrolling the list read no file bodies, and moved the list.
        assert_eq!(asked.borrow().len(), 1 + PREFETCH);
        assert!(!built(&mut h, &[0])[0], "the list moved");
    }

    /// Stepping with the file keys loads the next files as they come near.
    #[test]
    fn stepping_through_a_big_diff_loads_ahead() {
        let (source, asked) = Huge::new(200);
        let mut h = open_source(Rc::new(source), (1440., 900.));
        assert_eq!(asked.borrow().len(), 1 + PREFETCH);
        h.focus_body();
        h.press("shift-j");
        assert_eq!(h.selected().as_deref(), Some("src/m00/file_0001.rs"));
        assert_eq!(asked.borrow().len(), 2 + PREFETCH, "{:?}", asked.borrow());
        for _ in 0..3 {
            h.press("shift-j");
        }
        // The lockfile is next to the shown file, and is not read.
        assert!(!asked.borrow().iter().any(|p| p.ends_with("yarn.lock")));
        assert!(!asked.borrow().iter().any(|p| p.ends_with("app.min.js")));
    }

    #[test]
    fn a_lockfile_waits_for_load_diff() {
        let (source, asked) = Huge::new(100);
        let mut h = open_source(Rc::new(source), (1440., 900.));
        h.view
            .update(&mut h.cx, |v, cx| v.select_file("web/yarn.lock", cx));
        h.settle();
        assert_eq!(h.selected().as_deref(), Some("web/yarn.lock"));
        assert!(!asked.borrow().iter().any(|p| p.ends_with("yarn.lock")));
        assert!(h.frame(|window, _| window.try_find("diff-deferred").is_some()));
        assert!(h.frame(|window, _| window.try_find("diff-body").is_none()));
        h.frame(|window, cx| window.click("diff-load", cx));
        h.settle();
        assert!(asked.borrow().iter().any(|p| p.ends_with("yarn.lock")));
        assert!(h.frame(|window, _| window.try_find("diff-deferred").is_none()));
        assert!(h.frame(|window, _| window.try_find("diff-body").is_some()));
        assert!(h.cx.read(|cx| h.view.read(cx).file_diff("web/yarn.lock").is_some()));
    }

    /// A small diff still loads every file at once, but not a generated one.
    #[test]
    fn a_small_diff_skips_generated_files_only() {
        let (source, asked) = Huge::new(BIG_DIFF_FILES);
        let h = open_source(Rc::new(source), (1440., 900.));
        assert!(!h.cx.read(|cx| h.view.read(cx).is_big()));
        assert_eq!(asked.borrow().len(), BIG_DIFF_FILES - 2);
        assert!(!asked.borrow().iter().any(|p| p.ends_with("yarn.lock")));
        assert_eq!(
            h.cx.read(|cx| h.view.read(cx).viewed_count()),
            (0, BIG_DIFF_FILES)
        );
    }

    /// Viewed marks hold for files not loaded yet, across a refresh.
    #[test]
    fn viewed_marks_of_unloaded_files_survive_a_refresh() {
        let (source, asked) = Huge::new(200);
        let mut h = open_source(Rc::new(source), (1440., 900.));
        h.view.update(&mut h.cx, |v, cx| {
            v.set_viewed("src/m00/file_0000.rs", true, cx)
        });
        // An unloaded file is read, then marked when it arrives (review
        // 2026-12-04: the checkbox did nothing).
        h.view.update(&mut h.cx, |v, cx| {
            v.set_viewed("src/m01/file_0150.rs", true, cx)
        });
        assert_eq!(h.cx.read(|cx| h.view.read(cx).viewed_count()), (1, 200));
        h.settle();
        assert_eq!(h.cx.read(|cx| h.view.read(cx).viewed_count()), (2, 200));
        h.view.update(&mut h.cx, |v, cx| v.refresh(cx));
        h.settle();
        // The refresh made the marked file stale: not counted until read.
        assert_eq!(h.cx.read(|cx| h.view.read(cx).viewed_count()), (1, 200));
        assert!(h.cx.read(|cx| h.view.read(cx).is_viewed("src/m00/file_0000.rs")));
        assert!(!asked.borrow().is_empty());
    }

    /// One file the test edits between refreshes.
    struct Editable {
        file: Rc<RefCell<FileDiff>>,
    }

    impl DiffSource for Editable {
        fn identity(&self) -> String {
            "editable".into()
        }

        fn base_label(&self) -> SharedString {
            "main".into()
        }

        fn head_label(&self) -> SharedString {
            "topic".into()
        }

        fn files(&self, _: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
            let d = self.file.borrow();
            let file = SourceFile {
                path: d.path.clone(),
                change: FileChange::Modified,
                orig_path: None,
                additions: d.additions,
                deletions: d.deletions,
                binary: false,
                hash: None,
            };
            Box::pin(async move { Ok(vec![file]) })
        }

        fn file(
            &self,
            _: &SourceFile,
            _: &mut App,
        ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
            let diff = self.file.borrow().clone();
            Box::pin(async move { Ok(diff) })
        }
    }

    fn text(lines: impl IntoIterator<Item = String>) -> String {
        lines.into_iter().map(|l| format!("{l}\n")).collect()
    }

    /// 400 lines `line N`, with 100 and 300 changed.
    fn base_text() -> String {
        text((1..=400).map(|i| match i {
            100 | 300 => format!("line {i} changed"),
            _ => format!("line {i}"),
        }))
    }

    fn original_text() -> String {
        text((1..=400).map(|i| format!("line {i}")))
    }

    /// #245: a refresh that changes the shown file keeps the reader on the
    /// same text and keeps the folds they opened.
    #[test]
    fn a_refresh_keeps_the_anchor_line_and_the_open_folds() {
        let file = Rc::new(RefCell::new(from_texts(
            "src/lib.rs",
            Some(&original_text()),
            Some(&base_text()),
        )));
        let mut h = open_source(Rc::new(Editable { file: file.clone() }), (1440., 900.));
        let viewer = h.cx.read(|cx| h.view.read(cx).viewer().clone());
        // The reader opens the fold around line 200 and scrolls to it.
        let at = LineRef::new("src/lib.rs", Side::New, 200);
        h.view.update(&mut h.cx, |v, cx| v.scroll_to(&at, cx));
        h.settle();
        let before = h.cx.read(|cx| viewer.place(cx));
        assert_eq!(before.top.as_ref().map(|t| t.line), Some(200), "{before:?}");
        assert_eq!(before.opened.len(), 1, "{before:?}");
        // An edit above: five lines are inserted after line 10, and the
        // change at 300 grows. The shown file's change moves on.
        let edited = text((1..=400).flat_map(|i| {
            let mut out = Vec::new();
            out.push(match i {
                100 | 300 => format!("line {i} changed"),
                _ => format!("line {i}"),
            });
            if i == 10 {
                out.extend((0..5).map(|n| format!("inserted {n}")));
            }
            out
        }));
        *file.borrow_mut() = from_texts("src/lib.rs", Some(&original_text()), Some(&edited));
        h.view.update(&mut h.cx, |v, cx| v.refresh(cx));
        h.settle();
        let after = h.cx.read(|cx| viewer.place(cx));
        // The same text is at the top, five lines lower in the new file.
        assert_eq!(after.top.as_ref().map(|t| t.line), Some(205), "{after:?}");
        assert_eq!(after.opened.len(), 1, "{after:?}");
        let (first, last) = &after.opened[0];
        let (b_first, b_last) = &before.opened[0];
        assert_eq!(first.line, b_first.line + 5);
        assert_eq!(last.line, b_last.line + 5);
        // Another fold stays shut: the file did not open wholesale.
        let far = LineRef::new("src/lib.rs", Side::New, 250);
        assert!(h.cx.read(|cx| viewer.has_line(&far, cx)));
    }

    /// A line that was edited away snaps to the nearest one that survived.
    #[test]
    fn a_vanished_anchor_line_snaps_to_the_nearest_surviving_one() {
        let file = Rc::new(RefCell::new(from_texts(
            "src/lib.rs",
            Some(&original_text()),
            Some(&base_text()),
        )));
        let mut h = open_source(Rc::new(Editable { file: file.clone() }), (1440., 900.));
        let viewer = h.cx.read(|cx| h.view.read(cx).viewer().clone());
        let at = LineRef::new("src/lib.rs", Side::New, 200);
        h.view.update(&mut h.cx, |v, cx| v.scroll_to(&at, cx));
        h.settle();
        // Lines 199 to 201 are rewritten, and a line goes above.
        let edited = text((1..=400).filter(|i| *i != 50).map(|i| match i {
            100 | 300 => format!("line {i} changed"),
            199..=201 => format!("rewritten {i}"),
            _ => format!("line {i}"),
        }));
        *file.borrow_mut() = from_texts("src/lib.rs", Some(&original_text()), Some(&edited));
        h.view.update(&mut h.cx, |v, cx| v.refresh(cx));
        h.settle();
        let top =
            h.cx.read(|cx| viewer.place(cx))
                .top
                .expect("a line at the top");
        // Old 198 is new 197 (line 50 is gone); that is the nearest survivor
        // above the rewritten lines.
        assert_eq!(top.line, 197, "{top:?}");
    }

    /// A refresh that changes nothing installs no patch, so nothing moves.
    #[test]
    fn an_unchanged_refresh_keeps_the_place() {
        let file = Rc::new(RefCell::new(from_texts(
            "src/lib.rs",
            Some(&original_text()),
            Some(&base_text()),
        )));
        let mut h = open_source(Rc::new(Editable { file: file.clone() }), (1440., 900.));
        let viewer = h.cx.read(|cx| h.view.read(cx).viewer().clone());
        let at = LineRef::new("src/lib.rs", Side::New, 200);
        h.view.update(&mut h.cx, |v, cx| v.scroll_to(&at, cx));
        h.settle();
        let before = h.cx.read(|cx| viewer.place(cx));
        // Same change: no new patch, nothing moves.
        h.view.update(&mut h.cx, |v, cx| v.refresh(cx));
        h.settle();
        assert_eq!(h.cx.read(|cx| viewer.place(cx)), before);
    }

    /// A file diff with full context, from two texts.
    fn from_texts(path: &str, old: Option<&str>, new: Option<&str>) -> FileDiff {
        use coqo_protocol::methods::git::{DiffLine, FileSide, Hunk, LineKind};
        let diff = similar::TextDiff::from_lines(old.unwrap_or(""), new.unwrap_or(""));
        let mut lines = Vec::new();
        for change in diff.iter_all_changes() {
            let kind = match change.tag() {
                similar::ChangeTag::Equal => LineKind::Context,
                similar::ChangeTag::Delete => LineKind::Removed,
                similar::ChangeTag::Insert => LineKind::Added,
            };
            lines.push(DiffLine {
                kind,
                old_line: change.old_index().map(|i| i as u32 + 1),
                new_line: change.new_index().map(|i| i as u32 + 1),
                text: change.value().trim_end_matches('\n').to_owned(),
                newline: true,
            });
        }
        let count = |k: LineKind| lines.iter().filter(|l| l.kind == k).count() as u32;
        let (additions, deletions) = (count(LineKind::Added), count(LineKind::Removed));
        let side = |t: Option<&str>| {
            t.map(|_| FileSide {
                mode: 0o100644,
                oid: None,
            })
        };
        FileDiff {
            orig_path: None,
            path: path.into(),
            old: side(old),
            new: side(new),
            binary: false,
            hunks: vec![Hunk {
                old_start: u32::from(old.is_some()),
                old_lines: count(LineKind::Context) + deletions,
                new_start: u32::from(new.is_some()),
                new_lines: count(LineKind::Context) + additions,
                section: None,
                lines,
            }],
            additions,
            deletions,
        }
    }

    const DISCOUNT_OLD: &str = "\
package com.acme.checkout.pricing

import java.math.BigDecimal

class DiscountService(
    private val config: PricingConfig,
    private val loyalty: LoyaltyClient,
    private val clock: Clock,
) {
    fun volumeDiscount(order: Order): BigDecimal {
        return BigDecimal.ZERO  // TODO ACME-1423
    }

    fun seasonalDiscount(order: Order): BigDecimal {
        val month = clock.today().monthValue
        return if (month in config.saleMonths) config.saleRate else BigDecimal.ZERO
    }
}
";

    const DISCOUNT_NEW: &str = "\
package com.acme.checkout.pricing

import java.math.BigDecimal

class DiscountService(
    private val config: PricingConfig,
    private val loyalty: LoyaltyClient,
    private val clock: Clock,
) {
    fun volumeDiscount(order: Order): BigDecimal {
        val units = order.lines.sumOf { it.quantity }
        if (units < config.volumeThreshold) return BigDecimal.ZERO

        var rate = config.volumeRate
        if (loyalty.isMember(order.customerId)) {
            rate += config.loyaltyBonus
        }
        val discount = order.subtotal * rate
        return discount.min(config.maxDiscount)
    }

    fun seasonalDiscount(order: Order): BigDecimal {
        val month = clock.today().monthValue
        return if (month in config.saleMonths) config.saleRate else BigDecimal.ZERO
    }
}
";

    pub(crate) fn board_sample() -> Vec<FileDiff> {
        let config_old = "data class PricingConfig(\n    val saleMonths: Set<Int>,\n    val saleRate: BigDecimal,\n)\n";
        let config_new = "data class PricingConfig(\n    val saleMonths: Set<Int>,\n    val saleRate: BigDecimal,\n    val volumeThreshold: Int = 10,\n    val volumeRate: BigDecimal = BigDecimal(\"0.05\"),\n    val loyaltyBonus: BigDecimal = BigDecimal(\"0.02\"),\n    val maxDiscount: BigDecimal = BigDecimal(\"50.00\"),\n)\n";
        let checkout_old = "public final class CheckoutService {\n    public Receipt checkout(Order order) {\n        BigDecimal discount = BigDecimal.ZERO;\n        return receipts.issue(order, discount);\n    }\n}\n";
        let checkout_new = "public final class CheckoutService {\n    public Receipt checkout(Order order) {\n        BigDecimal discount = discounts.volumeDiscount(order);\n        return receipts.issue(order, discount);\n    }\n}\n";
        let test_new = "class DiscountServiceTest {\n    @Test\n    fun `ten units get the volume rate`() {\n        val service = DiscountService(config(), members(), fixedClock())\n        assertEquals(BigDecimal(\"5.00\"), service.volumeDiscount(order(units = 10)))\n    }\n}\n";
        let pom_old = "<project>\n  <dependencies>\n  </dependencies>\n</project>\n";
        let pom_new = "<project>\n  <dependencies>\n    <dependency>\n      <groupId>org.junit.jupiter</groupId>\n      <artifactId>junit-jupiter</artifactId>\n      <scope>test</scope>\n    </dependency>\n  </dependencies>\n</project>\n";
        let k = "checkout-core/src/main/kotlin/com/acme/checkout/pricing";
        vec![
            from_texts(
                &format!("{k}/DiscountService.kt"),
                Some(DISCOUNT_OLD),
                Some(DISCOUNT_NEW),
            ),
            from_texts(
                &format!("{k}/PricingConfig.kt"),
                Some(config_old),
                Some(config_new),
            ),
            from_texts(
                "checkout-core/src/main/java/com/acme/checkout/CheckoutService.java",
                Some(checkout_old),
                Some(checkout_new),
            ),
            from_texts(
                "checkout-core/src/test/kotlin/com/acme/checkout/pricing/DiscountServiceTest.kt",
                None,
                Some(test_new),
            ),
            from_texts("pom.xml", Some(pom_old), Some(pom_new)),
        ]
    }

    #[test]
    fn the_board_sample_loads() {
        let mut h = open(board_sample(), (1440., 900.));
        let v = h.cx.read(|cx| {
            let v = h.view.read(cx);
            (v.files().len(), v.hunks().len())
        });
        assert_eq!(v, (5, 1));
        h.settle();
    }

    /// #1170: the header is one row, with the stepper; a view whose caller
    /// leaves the file list out (the Git pane's diff) has no list, no fold
    /// strip and no drag edge, and its header and file header carry what the
    /// list did. At 900 × 600 nothing leaves the view.
    #[test]
    fn without_a_file_list_the_header_steps_and_the_file_header_marks() {
        let mut h = open(
            vec![
                file_diff("a.rs", 30, &[(4, &["four"])], 10_000),
                file_diff("b.rs", 30, &[(9, &["nine"])], 10_000),
                file_diff("c.rs", 30, &[(2, &["two"])], 10_000),
            ],
            (1440., 900.),
        );
        let shows = |h: &mut Harness, id: &'static str| {
            h.frame(|w, _| w.try_find(id).is_some_and(|e| e.visible()))
        };
        // With the list (the default): one header row, the stepper in it.
        let header = h.frame(|w, _| w.find("diff-header").bounds());
        assert!(header.size.height <= px(48.), "one row: {header:?}");
        assert!(shows(&mut h, "diff-files"));
        assert!(shows(&mut h, "diff-stepper"));
        h.frame(|w, cx| w.click("diff-step-next", cx));
        assert_eq!(h.selected().as_deref(), Some("b.rs"));
        h.frame(|w, cx| w.click("diff-step-previous", cx));
        assert_eq!(h.selected().as_deref(), Some("a.rs"));

        // Without it.
        let view = h.view.clone();
        h.cx.update(|cx| view.update(cx, |v, cx| v.set_file_list(false, cx)));
        h.settle();
        for id in ["diff-files", "diff-files-folded", "diff-files-handle"] {
            assert!(!shows(&mut h, id), "{id} is gone");
        }
        let body = h.frame(|w, _| w.find("diff-body").bounds());
        let all = h.frame(|w, _| w.find("diff-view").bounds());
        assert!(
            body.size.width > all.size.width - px(60.),
            "the diff has the width: {body:?} in {all:?}"
        );
        // The stepper moves between files and says where it is.
        h.frame(|w, cx| w.click("diff-step-next", cx));
        h.frame(|w, cx| w.click("diff-step-next", cx));
        assert_eq!(h.selected().as_deref(), Some("c.rs"));
        h.frame(|w, cx| w.click("diff-step-next", cx));
        assert_eq!(h.selected().as_deref(), Some("c.rs"), "no wrap");
        // The keys still do.
        h.focus_body();
        h.press("shift-k");
        assert_eq!(h.selected().as_deref(), Some("b.rs"));
        // The shown file's header has its viewed mark.
        h.frame(|w, cx| w.click(("diff-viewed", 1usize), cx));
        assert!(h.cx.read(|cx| view.read(cx).is_viewed("b.rs")));
        assert_eq!(h.cx.read(|cx| view.read(cx).viewed_count()), (1, 3));

        // A small window: everything stays inside the view.
        h.cx.simulate_window_resize(h.window, size(px(900.), px(600.)));
        h.settle();
        let all = h.frame(|w, _| w.find("diff-view").bounds());
        for id in [
            "diff-header",
            "diff-stepper",
            "diff-step-next",
            "diff-mode-unified",
            "diff-path",
            "diff-body",
        ] {
            let b = h.frame(|w, _| w.find(id).bounds());
            assert!(
                b.origin.x >= all.origin.x
                    && b.origin.y >= all.origin.y
                    && b.origin.x + b.size.width <= all.origin.x + all.size.width + px(0.5)
                    && b.origin.y + b.size.height <= all.origin.y + all.size.height + px(0.5),
                "{id} leaves the view: {b:?} in {all:?}"
            );
        }
        // One header row (board Next-Git, #1213): the shown file's path is
        // its title, with no second file row over the code.
        let header = h.frame(|w, _| w.find("diff-header").bounds());
        let path = h.frame(|w, _| w.find("diff-path").bounds());
        let body = h.frame(|w, _| w.find("diff-body").bounds());
        assert!(
            header.contains(&path.origin) && path.bottom() <= header.bottom(),
            "the path {path:?} is in the header row {header:?}"
        );
        assert!(
            body.origin.y - header.bottom() < px(4.),
            "the code starts under the header's hairline: {header:?}, {body:?}"
        );
    }

    /// The review surface offscreen, for visual review against board 4.
    /// Needs a GPU:
    /// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored diff_screenshots`.
    #[test]
    #[ignore = "needs a GPU; run manually"]
    fn diff_screenshots() {
        use coqo_ui::{
            ActiveTokens as _,
            gpui::{Context, IntoElement, Render},
            test::render_offscreen,
        };

        struct Root(Entity<DiffView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .bg(cx.tokens().palette.ground.hsla())
                    .font_family(cx.tokens().metrics.font_ui.clone())
                    .child(self.0.clone())
            }
        }

        let dir = std::env::var_os("COQO_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        for (name, appearance, mode) in [
            ("dark", Appearance::Dark, DiffMode::Split),
            ("light", Appearance::Light, DiffMode::Split),
            ("unified-dark", Appearance::Dark, DiffMode::Unified),
        ] {
            let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
                crate::diff::init(cx);
                let source = StaticSource {
                    identity: "screenshot".into(),
                    base: "main".into(),
                    head: "feature/volume-discount".into(),
                    files: board_sample(),
                    versions: None,
                };
                let (list, diffs) = (source.list(), source.files.clone());
                let view = cx.new(|cx| DiffView::new(Rc::new(source), None, window, cx));
                // Load now (the source would answer on the next tick), then
                // mark two files viewed.
                view.update(cx, |v, cx| {
                    v.loaded(list, diffs.into_iter().map(Ok).collect(), cx);
                    v.set_mode(mode, cx);
                    let paths: Vec<String> = v.files().iter().map(|f| f.path.clone()).collect();
                    v.set_viewed(&paths[1], true, cx);
                    v.set_viewed(&paths[3], true, cx);
                });
                cx.new(|_| Root(view))
            })
            .expect("offscreen render");
            let path = dir.join(format!("coqo-diff-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }

    /// A source that can stage and discard, and records what it was asked.
    struct Recording {
        file: Rc<RefCell<FileDiff>>,
        staged: Rc<RefCell<Vec<Option<LineSelection>>>>,
        discarded: Rc<RefCell<Vec<LineSelection>>>,
    }

    impl DiffSource for Recording {
        fn identity(&self) -> String {
            "recording".into()
        }

        fn base_label(&self) -> SharedString {
            "index".into()
        }

        fn head_label(&self) -> SharedString {
            "work tree".into()
        }

        fn files(&self, cx: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
            Editable {
                file: self.file.clone(),
            }
            .files(cx)
        }

        fn file(
            &self,
            f: &SourceFile,
            cx: &mut App,
        ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
            Editable {
                file: self.file.clone(),
            }
            .file(f, cx)
        }

        fn staging(&self) -> Option<crate::diff::source::Staging> {
            Some(crate::diff::source::Staging::Stage)
        }

        fn stage(
            &self,
            _: &str,
            lines: Option<LineSelection>,
            _: &mut App,
        ) -> BoxFuture<'static, Result<(), SourceError>> {
            self.staged.borrow_mut().push(lines);
            Box::pin(async { Ok(()) })
        }

        fn can_discard(&self) -> bool {
            true
        }

        fn discard(
            &self,
            _: &str,
            lines: LineSelection,
            _: &mut App,
        ) -> BoxFuture<'static, Result<(), SourceError>> {
            self.discarded.borrow_mut().push(lines);
            Box::pin(async { Ok(()) })
        }
    }

    /// Review 2026-12-04: a text file's only hunk is staged as lines (so the
    /// daemon's stale check applies), and a refresh that changes the diff
    /// drops a pending discard instead of sending stale line numbers.
    #[test]
    fn a_lone_hunk_stages_as_lines_and_a_refresh_cancels_a_pending_discard() {
        let before = text((1..=20).map(|i| format!("line {i}")));
        let after = text((1..=20).map(|i| match i {
            10 => "line 10 changed".to_owned(),
            _ => format!("line {i}"),
        }));
        let file = Rc::new(RefCell::new(from_texts(
            "a.rs",
            Some(&before),
            Some(&after),
        )));
        let staged = Rc::new(RefCell::new(Vec::new()));
        let discarded = Rc::new(RefCell::new(Vec::new()));
        let source = Recording {
            file: file.clone(),
            staged: staged.clone(),
            discarded: discarded.clone(),
        };
        let mut h = open_source(Rc::new(source), (1440., 900.));
        h.view.update(&mut h.cx, |v, cx| v.stage_hunk(0, cx));
        h.settle();
        assert_eq!(staged.borrow().len(), 1);
        assert!(
            staged.borrow()[0].is_some(),
            "the only hunk of a text file must go as lines, not the whole file"
        );
        // Ask to discard, then the file changes under the question.
        h.view
            .update(&mut h.cx, |v, cx| v.request_discard_hunk(0, cx));
        assert!(h.cx.read(|cx| h.view.read(cx).pending_discard().is_some()));
        let edited = text((1..=20).flat_map(|i| {
            let mut out = vec![match i {
                10 => "line 10 changed".to_owned(),
                _ => format!("line {i}"),
            }];
            if i == 2 {
                out.push("inserted".into());
            }
            out
        }));
        *file.borrow_mut() = from_texts("a.rs", Some(&before), Some(&edited));
        h.view.update(&mut h.cx, |v, cx| v.refresh(cx));
        h.settle();
        assert!(h.cx.read(|cx| h.view.read(cx).pending_discard().is_none()));
        h.view.update(&mut h.cx, |v, cx| v.confirm_discard(cx));
        h.settle();
        assert!(discarded.borrow().is_empty());
    }

    /// A source whose first read of a file fails.
    struct Flaky {
        failures: Rc<RefCell<u32>>,
    }

    impl DiffSource for Flaky {
        fn identity(&self) -> String {
            "flaky".into()
        }

        fn lazy(&self) -> bool {
            true
        }

        fn base_label(&self) -> SharedString {
            "main".into()
        }

        fn head_label(&self) -> SharedString {
            "topic".into()
        }

        fn files(&self, _: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
            let d = file_diff("a.rs", 10, &[(3, &["x"])], 3);
            let file = SourceFile {
                path: d.path.clone(),
                change: FileChange::Modified,
                orig_path: None,
                additions: 1,
                deletions: 1,
                binary: false,
                hash: Some("h".into()),
            };
            Box::pin(async move { Ok(vec![file]) })
        }

        fn file(
            &self,
            _: &SourceFile,
            _: &mut App,
        ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
            let fail = {
                let mut n = self.failures.borrow_mut();
                let fail = *n > 0;
                *n = n.saturating_sub(1);
                fail
            };
            let diff = file_diff("a.rs", 10, &[(3, &["x"])], 3);
            Box::pin(async move {
                if fail {
                    Err("Rate limited; try again later".to_owned())
                } else {
                    Ok(diff)
                }
            })
        }
    }

    /// Review 2026-12-04: a failed file can be tried again.
    #[test]
    fn a_failed_file_can_be_tried_again() {
        let mut h = open_source(
            Rc::new(Flaky {
                failures: Rc::new(RefCell::new(1)),
            }),
            (1440., 900.),
        );
        h.settle();
        assert!(h.frame(|window, _| window.try_find("diff-failed").is_some()));
        h.frame(|window, cx| window.click("diff-retry", cx));
        h.settle();
        assert!(h.cx.read(|cx| h.view.read(cx).file_diff("a.rs").is_some()));
    }
}

/// Cancel and the confirm of every discard or delete card (the diff, the
/// git pane, the file tree, the git folders) come from one helper, so they
/// are the shared standing button height side by side.
#[test]
fn the_buttons_of_a_confirmation_are_the_same_height() {
    use coqo_ui::{
        ActiveTokens as _, Appearance,
        gpui::{
            AppContext as _, Bounds, Context, ElementId, IntoElement, ParentElement as _, Point,
            Render, Styled as _, Window, WindowBounds, WindowOptions, div, px, size,
        },
        test::{TestAppContext, TestWindowExt as _},
    };

    struct Card;
    impl Render for Card {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let rose = cx.tokens().palette.rose;
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(super::confirm_button("cancel", "Cancel", None, cx))
                .child(super::confirm_button(
                    "ok",
                    "Discard 3 lines",
                    Some(rose),
                    cx,
                ))
        }
    }

    let mut cx = TestAppContext::single();
    let (window, _) = cx.update(|cx| {
        coqo_ui::init(Appearance::Light, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(600.), px(200.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |_, cx| cx.new(|_| Card)).unwrap()
    });
    cx.run_until_parked();
    let normal = cx.update(|cx| cx.tokens().metrics.control_height);
    let heights: Vec<_> = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            ["cancel", "ok"]
                .map(|id| {
                    window
                        .try_find(ElementId::Name(id.into()))
                        .unwrap()
                        .bounds()
                        .size
                        .height
                })
                .to_vec()
        })
        .unwrap();
    assert_eq!(heights, vec![normal, normal]);
}
