// SPDX-License-Identifier: Apache-2.0

//! The Logs page: the bounded tail, and the page headless.

use coqo_ui::{
    Appearance,
    gpui::{
        AnyWindowHandle, Bounds, ElementId, Entity, Point, WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::*;

#[test]
fn a_small_file_is_read_whole() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.log");
    std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
    assert_eq!(read_tail(&path, TAIL_BYTES).unwrap(), "one\ntwo\nthree");
}

#[test]
fn a_large_file_is_cut_to_whole_lines_at_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.log");
    let body: String = (0..1000).map(|i| format!("line {i:04}\n")).collect();
    std::fs::write(&path, &body).unwrap();
    // 11 bytes a line: 50 bytes starts mid-line, so that line is dropped.
    let tail = read_tail(&path, 50).unwrap();
    let lines: Vec<&str> = tail.lines().collect();
    assert_eq!(lines.last(), Some(&"line 0999"));
    assert!(lines.len() <= 4 && !lines.is_empty());
    assert!(lines.iter().all(|l| l.len() == 9), "{lines:?}");
}

#[test]
fn a_missing_file_is_a_plain_sentence() {
    let dir = tempfile::tempdir().unwrap();
    let err = read_tail(&dir.path().join("none.log"), TAIL_BYTES).unwrap_err();
    assert_eq!(err, "There is no log file yet");
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    page: Entity<LogsPage>,
}

impl Ui {
    fn open(path: &Path) -> Self {
        let cx = TestAppContext::single();
        let (window, page) = cx.update(|cx| {
            coqo_ui::init(Appearance::Light, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(800.), px(400.)),
                })),
                ..Default::default()
            };
            coqo_ui::open_window(options, cx, |window, cx| {
                cx.new(|cx| LogsPage::new(window, cx))
            })
            .unwrap()
        });
        cx.update(|cx| {
            page.update(cx, |p, cx| {
                p.path_override = Some(path.to_owned());
                p.reload(cx);
            })
        });
        Self { cx, window, page }
    }

    fn shows(&mut self, id: &str) -> bool {
        self.cx.run_until_parked();
        let id = ElementId::Name(id.to_owned().into());
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(id).is_some()
            })
            .unwrap()
    }
}

#[test]
fn the_page_shows_the_log_and_reads_it_again_on_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coqo.log");
    std::fs::write(&path, "1 INFO coqo: started\n").unwrap();
    let mut ui = Ui::open(&path);
    assert!(ui.shows("logs-text") && ui.shows("logs-refresh") && ui.shows("logs-copy"));
    assert!(
        ui.shows("logs-folder") && ui.shows("logs-source-app") && ui.shows("logs-source-daemon")
    );
    assert!(!ui.shows("logs-error"));

    std::fs::write(&path, "1 INFO coqo: started\n2 WARN coqo: later\n").unwrap();
    ui.cx.update(|cx| ui.page.update(cx, |p, cx| p.reload(cx)));
    let text = ui.cx.update(|cx| ui.page.read(cx).text().clone());
    assert!(text.unwrap().ends_with("2 WARN coqo: later"));

    std::fs::remove_file(&path).unwrap();
    ui.cx.update(|cx| ui.page.update(cx, |p, cx| p.reload(cx)));
    assert!(ui.shows("logs-error"));
}
