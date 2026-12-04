// SPDX-License-Identifier: Apache-2.0

//! The change map tab against a real daemon (spike #798).

use std::{
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_git::testing::Fixture as Repo;
use coqo_protocol::methods::symbols::ChangeRole;
use coqo_ui::{
    Appearance, CoqoAssets,
    dock::store::MemoryLayoutStore,
    gpui::{
        App, AppContext as _, Bounds, HeadlessAppContext, Point, WindowBounds, WindowOptions,
        platform, px, size,
    },
    test::TestWindowExt as _,
};

use super::change_map_tab::{self, ChangeMapTab};
use super::history::{OpenChangeMap, open_change_map};
use crate::{
    daemon::{self, DaemonConfig},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::TestDaemon,
    workspace::{self, Workspaces},
};

const CART_BEFORE: &str = "\
pub struct Cart {
    pub items: Vec<u32>,
}

impl Cart {
    pub fn total(&self) -> u32 {
        sum(&self.items)
    }
}

pub fn sum(items: &[u32]) -> u32 {
    items.iter().sum()
}
";

const CART_AFTER: &str = "\
pub struct Cart {
    pub items: Vec<u32>,
    pub coupon: Option<u32>,
}

impl Cart {
    pub fn total(&self) -> u32 {
        let base = sum(&self.items);
        apply_coupon(base, self.coupon)
    }
}

pub fn sum(items: &[u32]) -> u32 {
    items.iter().sum()
}

fn apply_coupon(total: u32, coupon: Option<u32>) -> u32 {
    total.saturating_sub(coupon.unwrap_or(0))
}
";

const CHECKOUT: &str = "\
use crate::cart::Cart;

pub fn checkout(cart: &Cart) -> u32 {
    cart.total()
}

pub fn receipt(cart: &Cart) -> String {
    format!(\"total: {}\", cart.total())
}
";

/// Offscreen screenshots of the change map, as
/// `coqo-change-map-{dark,light}.png` in `$COQO_SHOT_DIR` (default: the
/// system temp dir). `$COQO_MAP_FOLDER` maps that folder's work tree
/// instead of the small shop fixture.
#[test]
#[ignore = "needs a GPU; run manually"]
fn change_map_screenshots() {
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let tmp = tempfile::tempdir().unwrap();
    let folder = match std::env::var_os("COQO_MAP_FOLDER") {
        Some(f) => PathBuf::from(f),
        None => {
            let repo = Repo::init(&tmp.path().join("shop"));
            repo.write("src/cart.rs", CART_BEFORE);
            repo.write("src/checkout.rs", CHECKOUT);
            repo.write("src/lib.rs", "pub mod cart;\npub mod checkout;\n");
            repo.commit_all("Initial commit");
            repo.write("src/cart.rs", CART_AFTER);
            repo.path().to_owned()
        }
    };
    let daemon = TestDaemon::start(tmp.path().join("run"), tmp.path().join("data"));
    let (w, h) = std::env::var("COQO_SHOT_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1440., 900.));
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut cx = HeadlessAppContext::with_platform(
            platform::current_platform(true).text_system(),
            Arc::new(CoqoAssets),
            platform::current_headless_renderer,
        );
        cx.allow_parking();
        let (paths, folder) = (daemon.paths.clone(), folder.clone());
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
                            size: size(px(w), px(h)),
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
        let settle =
            |cx: &mut HeadlessAppContext, timeout: Duration, done: &dyn Fn(&App) -> bool| {
                let deadline = Instant::now() + timeout;
                loop {
                    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                        .unwrap();
                    cx.run_until_parked();
                    if cx.update(|cx| done(cx)) {
                        return;
                    }
                    assert!(Instant::now() < deadline, "timed out");
                    std::thread::sleep(Duration::from_millis(20));
                }
            };
        let current = |cx: &App| {
            let ws = Workspaces::global(cx)?.read(cx).current()?.clone();
            Some((ws.id.clone(), ws.roots.first()?.id))
        };
        settle(&mut cx, Duration::from_secs(20), &|cx| {
            current(cx).is_some()
        });
        let (workspace, root) = cx.update(|cx| current(cx)).unwrap();
        let dock = cx.update(|cx| shell.read(cx).dock().clone());
        let action = OpenChangeMap {
            workspace: workspace.clone(),
            root,
        };
        cx.update_window(handle, |_, window, cx| {
            open_change_map(&dock, &action, window, cx)
        })
        .unwrap();
        let tab = |cx: &App| {
            let dock = dock.read(cx);
            let ix = dock.find_tab(
                change_map_tab::KIND,
                &change_map_tab::key(&workspace, root),
                cx,
            )?;
            dock.tab(ix)?.downcast::<ChangeMapTab>()
        };
        settle(&mut cx, Duration::from_secs(180), &|cx| {
            tab(cx).is_some_and(|t| {
                let t = t.read(cx);
                !t.is_loading() && t.map().is_some()
            })
        });
        let map = cx.update(|cx| tab(cx).unwrap().read(cx).map().cloned().unwrap());
        println!(
            "{name}: {} nodes ({} changed), {} edges, {} ms, unavailable {:?}",
            map.nodes.len(),
            map.nodes
                .iter()
                .filter(|n| n.role == ChangeRole::Changed)
                .count(),
            map.edges.len(),
            map.elapsed_ms,
            map.unavailable
        );
        if std::env::var_os("COQO_MAP_FOLDER").is_none() {
            let names: Vec<(&str, ChangeRole)> = map
                .nodes
                .iter()
                .map(|n| (n.name.as_str(), n.role))
                .collect();
            assert!(names.contains(&("total", ChangeRole::Changed)), "{names:?}");
            assert!(
                names.contains(&("checkout", ChangeRole::Caller)),
                "{names:?}"
            );
        }
        for _ in 0..20 {
            settle(&mut cx, Duration::from_secs(5), &|_| true);
            std::thread::sleep(Duration::from_millis(20));
        }
        let image = cx.capture_screenshot(handle).expect("screenshot");
        let path = dir.join(format!("coqo-change-map-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
