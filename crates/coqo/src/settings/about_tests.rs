// SPDX-License-Identifier: Apache-2.0

//! The About page, headless: the versions, the mismatch line, and the
//! copied line.

use coqo_ui::{
    Appearance,
    gpui::{
        AnyWindowHandle, Bounds, ElementId, Entity, Point, WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::*;

#[test]
fn the_mismatch_line_is_plain() {
    assert_eq!(mismatch("0.2.0", Some("0.2.0")), None);
    assert_eq!(mismatch("0.2.0", None), None);
    assert_eq!(
        mismatch("0.2.0", Some("0.1.1")).unwrap(),
        "daemon 0.1.1 is still running; it restarts on next launch"
    );
}

#[test]
fn the_copied_line_is_one_line_with_everything() {
    let line = info_line("0.2.0", Some("0.1.1"), "linux", "x86_64");
    assert_eq!(line, "Coqo 0.2.0, coqod 0.1.1, linux x86_64");
    assert!(!line.contains('\n'));
    assert_eq!(
        info_line("0.2.0", None, "macos", "aarch64"),
        "Coqo 0.2.0, coqod not connected, macos aarch64"
    );
    assert_eq!(app_line(), format!("Coqo {}", crate::update::VERSION));
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    page: Entity<AboutPage>,
}

impl Ui {
    fn open(daemon: Option<&str>) -> Self {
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
                cx.new(|cx| AboutPage::new(window, cx))
            })
            .unwrap()
        });
        let daemon = daemon.map(str::to_owned);
        cx.update(|cx| {
            page.update(cx, |p, cx| {
                p.daemon_for_tests = Some(daemon);
                cx.notify();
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
fn the_page_shows_versions_and_calls_out_a_mismatch() {
    let mut same = Ui::open(Some(BUILD));
    assert!(same.shows("about-app") && same.shows("about-daemon") && same.shows("about-copy"));
    assert!(
        same.shows("about-mark"),
        "the logo mark heads the page (#484)"
    );
    assert!(!same.shows("about-mismatch"));

    let mut old = Ui::open(Some("0.0.1-old"));
    assert!(old.shows("about-mismatch"));
    let line = old.cx.update(|cx| old.page.read(cx).info(cx));
    assert!(line.contains("coqod 0.0.1-old"), "{line}");
}

/// The page offscreen, light (ignored: needs a GPU). Run with
/// `COQO_SHOT_DIR=docs/design/screenshots cargo test -p coqo --bin coqo
/// about_screenshot -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn about_screenshot() {
    use coqo_ui::test::render_offscreen;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (appearance, name) in [
        (Appearance::Light, "about-light.png"),
        (Appearance::Dark, "about-dark.png"),
    ] {
        let image = render_offscreen(appearance, size(700., 220.), |window, cx| {
            cx.new(|cx| {
                let mut page = AboutPage::new(window, cx);
                page.daemon_for_tests = Some(Some("0.1.1".into()));
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(name);
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
