// SPDX-License-Identifier: Apache-2.0

//! Screenshots of the skeleton review for the design record: the boards'
//! example and the large one, in the states the boards show. They need a
//! GPU, so they run by hand:
//!
//! ```sh
//! COQO_SHOT_DIR=/tmp/shots cargo test -p coqo --bin coqo skeleton::shots -- --ignored
//! ```

use std::{path::PathBuf, sync::Arc};

use coqo_protocol::methods::skeletons::Skeleton;
use coqo_ui::{
    Appearance, CoqoAssets,
    gpui::{
        AppContext as _, Bounds, Context, HeadlessAppContext, Point, Window, WindowBounds,
        WindowOptions, platform, px, size,
    },
};

use super::{fixture, review::SkeletonReview};
use coqo_ui::test::TestWindowExt as _;

type Setup = Box<dyn Fn(&mut SkeletonReview, &mut Window, &mut Context<SkeletonReview>)>;

fn shoot(name: &str, s: Skeleton, (w, h): (f32, f32), setup: Setup) {
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut cx = HeadlessAppContext::with_platform(
        platform::current_platform(true).text_system(),
        Arc::new(CoqoAssets),
        platform::current_headless_renderer,
    );
    let id = s.id.clone();
    let (handle, review) = cx
        .update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            coqo_ui::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(w), px(h)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| SkeletonReview::new(id, window, cx)),
            )
        })
        .expect("open window");
    cx.update_window(handle, |_, window, cx| {
        review.update(cx, |r, cx| {
            r.set_skeleton(s, cx);
            setup(r, window, cx);
        })
    })
    .unwrap();
    // The map measures its width on the first paint and lays out on the
    // next.
    for _ in 0..3 {
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }
    let image = cx.capture_screenshot(handle).expect("screenshot");
    let path = dir.join(format!("coqo-skeleton-{name}.png"));
    image.save(&path).expect("save png");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "needs a GPU; run manually"]
fn skeleton_map_screenshots() {
    shoot(
        "map",
        fixture::refunds(),
        (1440., 900.),
        Box::new(|_, _, _| {}),
    );
    shoot(
        "map-hover",
        fixture::refunds(),
        (1440., 900.),
        Box::new(|r, _, cx| r.set_hovered(Some(super::review::Hover::Box("partial".into())), cx)),
    );
    shoot(
        "compact",
        fixture::many(),
        (1440., 900.),
        Box::new(|r, _, cx| r.set_side_folded(true, cx)),
    );
    shoot(
        "compact-selected",
        fixture::many(),
        (1440., 900.),
        Box::new(|r, _, cx| {
            r.set_side_folded(true, cx);
            r.select(Some("partial".into()), cx);
        }),
    );
    shoot(
        "box-panel",
        fixture::refunds(),
        (1440., 900.),
        Box::new(|r, window, cx| r.open_decision("d-min", window, cx)),
    );
    shoot(
        "focus",
        fixture::refunds(),
        (1440., 900.),
        Box::new(|r, _, cx| {
            r.select(Some("partial".into()), cx);
            r.set_focus_mode(true, cx);
        }),
    );
    let mut pending = fixture::refunds();
    pending.feedback = fixture::pending_feedback();
    shoot(
        "feedback",
        pending,
        (1440., 900.),
        Box::new(|r, _, cx| r.select(Some("partial".into()), cx)),
    );
    shoot(
        "graph-changed",
        fixture::refunds(),
        (1440., 900.),
        Box::new(|r, _, cx| r.set_graph_changes(Some(fixture::graph_changes()), cx)),
    );
    shoot(
        "graph-gone",
        fixture::refreshed(),
        (1440., 900.),
        Box::new(|r, _, cx| {
            let mut c = fixture::graph_changes();
            c.gone = r
                .skeleton()
                .and_then(|s| s.graph.as_ref())
                .map(|g| g.gone.clone())
                .unwrap_or_default();
            r.set_graph_changes(Some(c), cx);
        }),
    );
    shoot(
        "step-thread",
        fixture::refunds(),
        (1440., 900.),
        Box::new(|r, _, cx| {
            let (q, reply) = fixture::step_thread(false);
            r.set_threads(vec![q], vec![(4, reply)], cx);
            r.select(Some("partial".into()), cx);
        }),
    );
    shoot(
        "drift",
        fixture::approved(),
        (1440., 900.),
        Box::new(|r, _, cx| r.set_drift(Some(fixture::drift_report()), cx)),
    );
    shoot(
        "drift-box",
        fixture::approved(),
        (1440., 900.),
        Box::new(|r, _, cx| {
            r.set_drift(Some(fixture::drift_report()), cx);
            r.select(Some("check".into()), cx);
        }),
    );
    shoot(
        "long-side",
        fixture::long_words(),
        (1440., 900.),
        Box::new(|r, window, cx| r.open_decision("d-own", window, cx)),
    );
    shoot(
        "long-box",
        fixture::long_words(),
        (1440., 900.),
        Box::new(|r, window, cx| {
            r.open_decision("d-min", window, cx);
            r.toggle_fold("#failures", cx);
            r.toggle_fold("#data", cx);
        }),
    );
    shoot(
        "long-focus",
        fixture::long_words(),
        (1440., 900.),
        Box::new(|r, _, cx| {
            r.select(Some("partial".into()), cx);
            r.set_focus_mode(true, cx);
        }),
    );
    shoot(
        "drift-none",
        fixture::approved(),
        (1440., 900.),
        Box::new(|r, _, cx| {
            let mut d = fixture::drift_report();
            d.items.clear();
            d.uncovered.clear();
            r.set_drift(Some(d), cx);
        }),
    );
}
