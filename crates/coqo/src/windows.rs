// SPDX-License-Identifier: Apache-2.0

//! Workbench windows (PLAN §4.3 "several clients").
//!
//! Every window is a [`Shell`] with its own workspace and dock; they share
//! the app's one daemon connection and layout store. **New Window**
//! (`Ctrl Alt N`, `Cmd Alt N` on macOS) opens an empty one. Closing the last
//! window quits the UI (the app runs with `QuitMode::LastWindowClosed`);
//! `coqod` keeps running under its idle policy.

use std::rc::Rc;

use coqo_ui::{
    dock::store::LayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Global, Point, Size,
        TitlebarOptions, WindowBounds, WindowOptions, px, size,
    },
};

use crate::shell::{DEFAULT_WORKSPACE, Shell};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    window,
    [
        /// Open another workbench window.
        NewWindow,
        /// Quit Coqo: every window closes, and the quit hooks save the
        /// layout (#883). `coqod` keeps running under its idle policy.
        Quit,
    ]
);

/// Quit's key: `Cmd Q` on macOS, where the app menu shows it too. Other
/// platforms quit by closing the last window, and `Ctrl Q` stays the
/// terminal's.
#[cfg(target_os = "macos")]
const QUIT_KEY: Option<&str> = Some("cmd-q");
#[cfg(not(target_os = "macos"))]
const QUIT_KEY: Option<&str> = None;

#[cfg(target_os = "macos")]
const NEW_WINDOW_KEY: &str = "cmd-alt-n";
#[cfg(not(target_os = "macos"))]
const NEW_WINDOW_KEY: &str = "ctrl-alt-n";

/// How far each new window is moved from the last, so they don't stack
/// exactly.
const CASCADE: f32 = 28.;

struct WindowsConfig {
    store: Rc<dyn LayoutStore>,
    /// Open windows at the origin, not centred and cascaded (tests).
    fixed_bounds: bool,
}

impl Global for WindowsConfig {}

/// Bind **New Window** and remember the layout store windows use. Call once,
/// after [`workspace::init`](crate::workspace::init) and
/// [`shell::init`](crate::shell::init).
pub fn init(store: Rc<dyn LayoutStore>, cx: &mut App) {
    cx.set_global(WindowsConfig {
        store,
        fixed_bounds: false,
    });
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new("window.new", "New window", "Window", NewWindow)
                .key(NEW_WINDOW_KEY),
            {
                let quit = crate::commands::Command::new("app.quit", "Quit Coqo", "Window", Quit);
                match QUIT_KEY {
                    Some(key) => quit.key(key),
                    None => quit,
                }
            },
        ],
    );
    cx.on_action(|_: &NewWindow, cx| {
        if let Err(err) = open(cx) {
            eprintln!("coqo: failed to open a window: {err:#}");
        }
    });
    cx.on_action(|_: &Quit, cx| cx.quit());
    // macOS sends Cmd Q through the app menu: without one, it does nothing.
    #[cfg(target_os = "macos")]
    cx.set_menus([gpui::Menu::new("Coqo").items([
        gpui::MenuItem::action("New Window", NewWindow),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action("Quit Coqo", Quit),
    ])]);
}

/// The windows' app id: the bundle identifier on macOS, the Wayland app id
/// and X11 `WM_CLASS` on Linux. `scripts/install.sh` writes it to the desktop
/// entry as `StartupWMClass`.
pub const APP_ID: &str = "dev.coqo.Coqo";

/// The X11 window icon: the 128 px Linux app icon from `assets/brand/`
/// (Wayland compositors take the icon from the desktop entry instead).
#[cfg(target_os = "linux")]
fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    use std::sync::{Arc, OnceLock};
    static ICON: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../../assets/brand/icon/hicolor/128x128/apps/coqo.png");
        image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .map(|icon| Arc::new(icon.into_rgba8()))
            .ok()
    })
    .clone()
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn the_window_icon_is_the_128_px_app_icon() {
    let icon = window_icon().expect("the bundled icon decodes");
    assert_eq!(icon.dimensions(), (128, 128));
    // The centre of the ring is the dark tile, not transparent.
    assert_eq!(icon.get_pixel(64, 64).0[3], 255);
}

/// Like [`init`], for tests: windows open at the origin.
#[cfg(test)]
pub fn init_for_tests(store: Rc<dyn LayoutStore>, cx: &mut App) {
    init(store, cx);
    cx.global_mut::<WindowsConfig>().fixed_bounds = true;
}

/// Open a workbench window. The app's first window opens what
/// [`workspace::init`](crate::workspace::init) was given; later ones start
/// with no workspace.
pub fn open(cx: &mut App) -> gpui::Result<(AnyWindowHandle, Entity<Shell>)> {
    let config = cx.global::<WindowsConfig>();
    let store = config.store.clone();
    let fixed_bounds = config.fixed_bounds;
    let offset = px(CASCADE * cx.windows().len() as f32);
    let window_size = size(px(1440.), px(900.));
    let bounds = if fixed_bounds {
        Bounds {
            origin: Point::default(),
            size: window_size,
        }
    } else {
        let mut bounds = Bounds::centered(None, window_size, cx);
        bounds.origin.x += offset;
        bounds.origin.y += offset;
        bounds
    };
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Coqo".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(Size {
            width: px(900.),
            height: px(560.),
        }),
        // On Linux, taskbars match this to coqo.desktop's StartupWMClass.
        app_id: Some(APP_ID.into()),
        #[cfg(target_os = "linux")]
        icon: window_icon(),
        ..Default::default()
    };
    coqo_ui::open_window(options, cx, |window, cx| {
        cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
    })
}
