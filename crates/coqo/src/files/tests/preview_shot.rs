// SPDX-License-Identifier: Apache-2.0

//! Screenshots of the markdown preview (#596), for the PR and
//! `docs/design/screenshots/`.

use std::{
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_ui::{
    Appearance, CoqoAssets,
    dock::store::MemoryLayoutStore,
    gpui::{
        App, AppContext as _, Bounds, HeadlessAppContext, Point, WindowBounds, WindowOptions,
        platform, px, size,
    },
    test::TestWindowExt as _,
};

use super::FileEditor;
use crate::{
    daemon::{self, DaemonConfig},
    files::{editor::Content, preview::PreviewMode, tree::FileTree},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{Fixture, TIMEOUT, write},
    workspace,
};

const README: &str = "# Demo project\n\nA *rendered* README with a [guide](docs/guide.md) and a [site](https://example.com).\n\n## Usage\n\n- build it\n- run it\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n| Command | Does |\n| --- | --- |\n| build | compiles |\n| run | starts |\n";

/// Renders a markdown tab side by side, offscreen to a PNG. Needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored preview_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn preview_screenshots() {
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let fixture = Fixture::new();
    write(&fixture.project, "README.md", README);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut cx = HeadlessAppContext::with_platform(
            platform::current_platform(true).text_system(),
            Arc::new(CoqoAssets),
            platform::current_headless_renderer,
        );
        cx.allow_parking();
        let paths = fixture.daemon.paths.clone();
        let folder = fixture.project.clone();
        let (handle, shell) = cx
            .update(|cx| {
                coqo_ui::init(appearance, cx);
                let mut config = DaemonConfig::at(paths);
                config.spawn = false;
                daemon::init(config, cx);
                workspace::init(Some(folder), cx);
                crate::shell::init(cx);
                coqo_ui::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Point::default(),
                            size: size(px(1440.), px(900.)),
                        })),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    cx,
                    |window, cx| {
                        let store = Rc::new(MemoryLayoutStore::default());
                        cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
                    },
                )
            })
            .expect("open window");
        let settle = |cx: &mut HeadlessAppContext, done: &dyn Fn(&App) -> bool| {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.run_until_parked();
                if cx.update(|cx| done(cx)) {
                    return;
                }
                assert!(Instant::now() < deadline, "timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let tree = |cx: &App| {
            shell
                .read(cx)
                .sidebar_pane("files")
                .and_then(|v| v.downcast::<FileTree>().ok())
        };
        settle(&mut cx, &|cx| {
            tree(cx).is_some_and(|t| !t.read(cx).rows().is_empty())
        });
        let tree = cx.update(|cx| tree(cx)).unwrap();
        let ix = cx.update(|cx| {
            tree.read(cx)
                .rows()
                .iter()
                .position(|r| r.name.as_ref() == "README.md")
                .expect("README.md row")
        });
        cx.update_window(handle, |_, window, cx| {
            tree.update(cx, |t, cx| t.activate(ix, window, cx))
        })
        .unwrap();
        let dock = cx.update(|cx| shell.read(cx).dock().clone());
        let tab = |cx: &App| {
            let dock = dock.read(cx);
            dock.active_tab()
                .and_then(|id| dock.tab(id)?.downcast::<FileEditor>())
        };
        settle(&mut cx, &|cx| {
            tab(cx).is_some_and(|t| matches!(t.read(cx).content(), Content::Text))
        });
        let tab = cx.update(|cx| tab(cx)).unwrap();
        cx.update(|cx| tab.update(cx, |t, cx| t.set_preview(PreviewMode::Split, cx)));
        for _ in 0..20 {
            settle(&mut cx, &|_| true);
            std::thread::sleep(Duration::from_millis(20));
        }
        let image = cx.capture_screenshot(handle).expect("screenshot");
        let path = dir.join(format!("markdown-preview-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
