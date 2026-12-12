// SPDX-License-Identifier: Apache-2.0

//! The change map tab against a real daemon (spike #798).

use std::{
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_git::testing::Fixture as Repo;
use coqo_protocol::methods::{
    editor::{Position, Range},
    symbols::{
        ChangeMapEdge, ChangeMapNode, ChangeMapResult, ChangeRole, EdgeConfidence, LanguageSource,
        LinkSource, LinksFrom, NeighbourDirection, ServerReadiness,
    },
    syntax::SymbolKind,
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    Appearance, CoqoAssets,
    dock::store::MemoryLayoutStore,
    gpui::{
        App, AppContext as _, Bounds, HeadlessAppContext, Point, WindowBounds, WindowOptions,
        platform, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::change_map_tab::{self, ChangeMapTab, Layer};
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
        // Open one more layer on each side: the first caller's callers and
        // the first callee's callees.
        let firsts = |cx: &App| {
            let t = tab(cx)?;
            let m = t.read(cx).map()?.clone();
            let caller = m
                .nodes
                .iter()
                .position(|n| n.role == ChangeRole::Caller && !n.test);
            let callee = m.nodes.iter().position(|n| {
                n.role == ChangeRole::Callee
                    && matches!(n.kind, SymbolKind::Function | SymbolKind::Method)
            });
            Some((t, caller, callee))
        };
        if let Some((t, caller, callee)) = cx.update(|cx| firsts(cx)) {
            cx.update(|cx| {
                t.update(cx, |t, cx| {
                    if let Some(i) = caller {
                        t.toggle_layer(i, NeighbourDirection::Callers, cx);
                    }
                    if let Some(i) = callee {
                        t.toggle_layer(i, NeighbourDirection::Callees, cx);
                    }
                })
            });
            settle(&mut cx, Duration::from_secs(60), &|cx| {
                let t = t.read(cx);
                [
                    caller.map(|i| t.layer(i, NeighbourDirection::Callers)),
                    callee.map(|i| t.layer(i, NeighbourDirection::Callees)),
                ]
                .iter()
                .all(|l| *l != Some(Layer::Loading))
            });
            let depths: Vec<i32> = cx.update(|cx| {
                let t = t.read(cx);
                (0..t.map().unwrap().nodes.len())
                    .filter_map(|i| t.depth(i))
                    .collect()
            });
            let states = cx.update(|cx| {
                let t = t.read(cx);
                (
                    caller.map(|i| t.layer(i, NeighbourDirection::Callers)),
                    callee.map(|i| t.layer(i, NeighbourDirection::Callees)),
                )
            });
            println!(
                "{name}: layers {states:?}, then {} nodes, columns {:?}..{:?}",
                depths.len(),
                depths.iter().min(),
                depths.iter().max()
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

fn node(name: &str, path: &str, line: u32, role: ChangeRole) -> ChangeMapNode {
    ChangeMapNode {
        root: RootId(0),
        path: path.into(),
        name: name.into(),
        container: Vec::new(),
        kind: SymbolKind::Function,
        language: "rust".into(),
        range: Range::new(Position::new(line, 3), Position::new(line, 3)),
        start_line: line,
        end_line: line + 3,
        role,
        added: 1,
        removed: 0,
        more_callers: 0,
        test: false,
    }
}

fn edge(from: u32, to: u32) -> ChangeMapEdge {
    ChangeMapEdge {
        from,
        to,
        confidence: EdgeConfidence::Certain,
        sites: 1,
        source: LinkSource::Index,
        disputed: false,
    }
}

fn result(nodes: Vec<ChangeMapNode>, edges: Vec<ChangeMapEdge>) -> ChangeMapResult {
    ChangeMapResult {
        base: "HEAD".into(),
        nodes,
        edges,
        files: 1,
        unmapped_hunks: 0,
        more_changed: 0,
        ambiguous_calls: 0,
        truncated: false,
        indexing: false,
        unavailable: None,
        elapsed_ms: 1,
        sources: Vec::new(),
    }
}

/// The header says per language where the links came from, and a certain
/// link the language server didn't list is shown as disputed (#1264).
#[test]
fn the_header_says_where_links_came_from_and_shows_a_dispute() {
    let mut cx = TestAppContext::single();
    let (window, tab) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        coqo_ui::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| ChangeMapTab::new(WorkspaceId("ws".into()), RootId(0), window, cx))
        })
        .unwrap()
    });
    let total = node("total", "src/cart.rs", 10, ChangeRole::Changed);
    let checkout = node("checkout", "src/checkout.rs", 2, ChangeRole::Caller);
    let receipt = node("receipt", "src/checkout.rs", 8, ChangeRole::Caller);
    let source = |language: &str, server, used| LanguageSource {
        language: language.into(),
        server,
        used,
        partial: false,
    };
    let mut map = result(
        vec![total, checkout, receipt],
        vec![
            ChangeMapEdge {
                source: LinkSource::Server,
                ..edge(1, 0)
            },
            ChangeMapEdge {
                disputed: true,
                ..edge(2, 0)
            },
        ],
    );
    map.sources = vec![
        source("rust", ServerReadiness::Ready, LinksFrom::IndexAndServer),
        source("kotlin", ServerReadiness::Loading, LinksFrom::Index),
    ];
    assert_eq!(
        change_map_tab::sources_line(&map.sources).as_deref(),
        Some("Rust: index + language server · Kotlin: index, server not ready")
    );
    let shown = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .unwrap()
    };
    // Before a map: neither.
    assert!(!shown(&mut cx, "change-map-sources"));
    cx.update(|cx| tab.update(cx, |t, _| t.set_map(map.clone())));
    assert!(shown(&mut cx, "change-map-sources"));
    assert!(shown(&mut cx, "change-map-disputed"));
    // No dispute, no daemon sources (a map from before #1264): neither line.
    map.edges[1].disputed = false;
    map.sources.clear();
    cx.update(|cx| tab.update(cx, |t, _| t.set_map(map)));
    assert!(!shown(&mut cx, "change-map-sources"));
    assert!(!shown(&mut cx, "change-map-disputed"));
}

/// A caller's ◀ adds its callers a column further out; a callee's ▶ what
/// it calls; folding a layer takes away what it added and the layers
/// opened from there.
#[test]
fn layers_open_further_out_and_fold_away() {
    let mut cx = TestAppContext::single();
    let (window, tab) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        coqo_ui::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| ChangeMapTab::new(WorkspaceId("ws".into()), RootId(0), window, cx))
        })
        .unwrap()
    });
    let total = node("total", "src/cart.rs", 10, ChangeRole::Changed);
    let checkout = node("checkout", "src/checkout.rs", 2, ChangeRole::Caller);
    let sum = node("sum", "src/cart.rs", 30, ChangeRole::Callee);
    let main = node("main", "src/main.rs", 1, ChangeRole::Changed);
    let cli = node("cli", "src/cli.rs", 1, ChangeRole::Caller);
    let add = node("add", "src/math.rs", 1, ChangeRole::Callee);
    cx.update(|cx| {
        tab.update(cx, |t, cx| {
            t.set_map(result(
                vec![total.clone(), checkout.clone(), sum.clone()],
                vec![edge(1, 0), edge(0, 2)],
            ));
            // `checkout`'s callers: `main`, and `total` again (no copy).
            t.add_layer(
                1,
                NeighbourDirection::Callers,
                result(
                    vec![checkout.clone(), main.clone(), total.clone()],
                    vec![edge(1, 0), edge(2, 0)],
                ),
            );
            assert_eq!(t.map().unwrap().nodes.len(), 4);
            assert_eq!(t.depth(3), Some(-2));
            assert_eq!(t.layer(1, NeighbourDirection::Callers), Layer::Open);
            // And `main`'s own callers, one further out.
            t.add_layer(
                3,
                NeighbourDirection::Callers,
                result(vec![main.clone(), cli.clone()], vec![edge(1, 0)]),
            );
            assert_eq!(t.depth(4), Some(-3));
            // What `sum` calls, right of it.
            t.add_layer(
                2,
                NeighbourDirection::Callees,
                result(vec![sum.clone(), add.clone()], vec![edge(0, 1)]),
            );
            assert_eq!(t.depth(5), Some(2));
            assert_eq!(t.map().unwrap().edges.len(), 6);
            // Folding `checkout`'s callers takes `main` and `cli` with it,
            // and leaves `sum`'s layer.
            t.toggle_layer(1, NeighbourDirection::Callers, cx);
            let names: Vec<&str> = t
                .map()
                .unwrap()
                .nodes
                .iter()
                .map(|n| n.name.as_str())
                .collect();
            assert_eq!(names, ["total", "checkout", "sum", "add"]);
            // The link it found between two symbols still shown stays.
            assert_eq!(t.map().unwrap().edges.len(), 4);
            assert_eq!(t.layer(1, NeighbourDirection::Callers), Layer::Closed);
            assert_eq!(t.depth(3), Some(2));
        })
    });
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
}

type Opened = (
    TestAppContext,
    coqo_ui::gpui::AnyWindowHandle,
    coqo_ui::gpui::Entity<ChangeMapTab>,
);

/// A map with `layers` extra caller layers on the left, so its columns do
/// not fit a narrow tab, in a window `width` wide.
fn wide_map(width: f32, layers: usize) -> Opened {
    let cx = TestAppContext::single();
    let (window, tab) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        coqo_ui::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(width), px(700.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                cx.new(|cx| ChangeMapTab::new(WorkspaceId("ws".into()), RootId(0), window, cx))
            },
        )
        .unwrap()
    });
    cx.update(|cx| {
        tab.update(cx, |t, _| {
            let total = node("total", "src/cart.rs", 10, ChangeRole::Changed);
            let first = node("c0", "src/c0.rs", 1, ChangeRole::Caller);
            t.set_map(result(vec![total, first], vec![edge(1, 0)]));
            let mut last = 1;
            for i in 1..=layers {
                let n = node(
                    &format!("c{i}"),
                    &format!("src/c{i}.rs"),
                    1,
                    ChangeRole::Caller,
                );
                let prev = t.map().unwrap().nodes[last].clone();
                t.add_layer(
                    last,
                    NeighbourDirection::Callers,
                    result(vec![prev, n], vec![edge(1, 0)]),
                );
                last = t.map().unwrap().nodes.len() - 1;
            }
        })
    });
    (cx, window, tab)
}

fn wheel(
    cx: &mut TestAppContext,
    window: coqo_ui::gpui::AnyWindowHandle,
    delta: coqo_ui::gpui::ScrollDelta,
) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.scroll("change-map-scroll", delta, cx)
    })
    .unwrap();
}

/// A map wider than its tab scrolls sideways (#1151).
#[test]
fn a_map_wider_than_the_tab_scrolls_sideways() {
    use coqo_ui::gpui::ScrollDelta;
    let (mut cx, window, tab) = wide_map(900., 3);
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    let max = cx.update(|cx| tab.read(cx).max_scroll());
    assert!(max.x > px(100.), "the content should be wider: {max:?}");
    wheel(
        &mut cx,
        window,
        ScrollDelta::Pixels(Point::new(px(-150.), px(0.))),
    );
    let at = cx.update(|cx| tab.read(cx).scroll_offset());
    assert_eq!(at.x, px(-150.));
    // All the way: the last column is reached, and no further.
    wheel(
        &mut cx,
        window,
        ScrollDelta::Pixels(Point::new(px(-100_000.), px(0.))),
    );
    let at = cx.update(|cx| tab.read(cx).scroll_offset());
    assert_eq!(at.x, -max.x);
}

/// Shift and a vertical wheel scroll sideways too, for a mouse with no
/// horizontal wheel, and a plain vertical wheel does not (#1151).
#[test]
fn shift_and_the_wheel_scroll_a_wide_map_sideways() {
    use coqo_ui::gpui::{InputEvent as _, Modifiers, ScrollDelta, ScrollEvent};
    let (mut cx, window, tab) = wide_map(900., 3);
    let mut wheel_at = |shift: bool, dy: f32| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_event(
                ScrollEvent {
                    position: Point::new(px(450.), px(300.)),
                    delta: ScrollDelta::Pixels(Point::new(px(0.), px(dy))),
                    modifiers: Modifiers {
                        shift,
                        ..Modifiers::default()
                    },
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        cx.update(|cx| tab.read(cx).scroll_offset().x)
    };
    assert_eq!(wheel_at(false, -120.), px(0.));
    assert_eq!(wheel_at(true, -120.), px(-120.));
    assert_eq!(wheel_at(true, 500.), px(0.));
}
