// SPDX-License-Identifier: Apache-2.0

//! Zen building blocks on top of GPUI primitives. Views compose these instead of
//! styling GPUI elements or gpui-component widgets directly.

use gpui_kit::{
    AnyView, App, AppContext as _, BoxShadow, Context, Div, ElementId, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, Svg, Window, div, hsla,
    linear_color_stop, linear_gradient, point, px, svg,
};

use crate::theme::{ActiveTokens as _, Appearance, Rgb};

/// Icons from the bundled Lucide set. Add variants as views need them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Search,
    Zap,
    Bell,
    Settings,
    Plus,
    MessageCircle,
    Columns,
    GitBranch,
    Folder,
    X,
    Rows,
    Sparkles,
    CircleAlert,
    ChevronRight,
    ChevronLeft,
    ChevronDown,
    File,
    FileText,
    FileCode,
    Image,
    FolderOpen,
    RotateCw,
    Check,
    Circle,
    CircleDot,
    Square,
    FilePen,
    Terminal,
    Brain,
    Globe,
    Trash,
    Eye,
    ShieldAlert,
    Wrench,
    ArrowRightLeft,
    CircleX,
    LogIn,
    ArrowUp,
    /// An arrow down: pull.
    ArrowDown,
    /// Two arrows round: fetch.
    RefreshCw,
    /// Four squares: the agents overview.
    LayoutGrid,
    /// A clock with a return arrow: "while you were away".
    History,
    /// An arrow turning back: discard changes.
    Undo,
    /// A filled diamond: a question marker in the gutter.
    MarkerDiamond,
    /// A filled triangle pointing up: a popover's caret.
    CaretUp,
    /// A filled triangle pointing down.
    CaretDown,
    /// A padlock: something locked.
    Lock,
    /// A pushpin: pinned.
    Pin,
    /// An indented list: a skeleton (its review tab, the chat card).
    ListTree,
    /// A list with an arrow joining its end: a queued message.
    ListEnd,
    /// A pull request: the PR inbox (its rail button and tab).
    GitPullRequest,
    /// A box: a class, struct, object or enum (symbol search).
    Box,
    /// A function in a square: a function, method or constructor.
    SquareFunction,
    /// Braces: a module, namespace or package.
    Braces,
    /// A variable: a field, constant or variable.
    Variable,
    /// A `T`: an interface, trait or type alias.
    Type,
    /// Three sliders: a menu of session settings.
    SlidersHorizontal,
    /// A chevron pointing up: collapse a header.
    ChevronUp,
    /// A panel with an arrow in: collapse a side panel.
    PanelLeftClose,
    /// A panel with an arrow out: expand a collapsed side panel.
    PanelLeftOpen,
    /// A panel on the right: show or hide a side panel on the right (the
    /// chat's session panel).
    PanelRight,
    /// Two stacked pages: the sidebar button in the rail.
    Files,
    /// A house: the Home button in the rail and the Home window's sidebar.
    Home,
    // A project's icon on the rail (#1150); see `Icon::PROJECT`.
    Rocket,
    Star,
    Heart,
    Flame,
    Leaf,
    Coffee,
    BookOpen,
    Database,
    Server,
    Cpu,
    Cloud,
    CodeXml,
    Bug,
    FlaskConical,
    Gamepad,
    Music,
    Camera,
    Palette,
    Puzzle,
    ShoppingCart,
    Smartphone,
    GraduationCap,
    Briefcase,
    Anchor,
}

impl Icon {
    /// The icon whose Lucide name (kebab-case, `git-branch`) is `name`. An
    /// unknown name is `None`, so a view a mod sends can name any icon
    /// without breaking when Coqo doesn't bundle it.
    pub fn from_name(name: &str) -> Option<Icon> {
        Icon::ALL.into_iter().find(|i| i.name() == name)
    }

    /// The icon's Lucide name.
    pub fn name(self) -> &'static str {
        let path = self.path();
        path.strip_prefix("icons/")
            .and_then(|p| p.strip_suffix(".svg"))
            .unwrap_or(path)
    }

    /// The icons a project's rail button can take in place of its initials
    /// (#1150), in the picker's order: things a project can be about.
    pub const PROJECT: [Icon; 39] = [
        Icon::Rocket,
        Icon::Zap,
        Icon::Sparkles,
        Icon::Star,
        Icon::Heart,
        Icon::Flame,
        Icon::Leaf,
        Icon::Coffee,
        Icon::Brain,
        Icon::Globe,
        Icon::Cloud,
        Icon::Server,
        Icon::Database,
        Icon::Cpu,
        Icon::Terminal,
        Icon::CodeXml,
        Icon::Braces,
        Icon::FileCode,
        Icon::Box,
        Icon::Puzzle,
        Icon::Bug,
        Icon::FlaskConical,
        Icon::Wrench,
        Icon::GitBranch,
        Icon::BookOpen,
        Icon::GraduationCap,
        Icon::Briefcase,
        Icon::ShoppingCart,
        Icon::Smartphone,
        Icon::Gamepad,
        Icon::Music,
        Icon::Camera,
        Icon::Image,
        Icon::Palette,
        Icon::MessageCircle,
        Icon::Lock,
        Icon::Anchor,
        Icon::Home,
        Icon::LayoutGrid,
    ];

    /// Every variant, for tests that check the bundle.
    pub const ALL: [Icon; 87] = [
        Icon::Search,
        Icon::Zap,
        Icon::Bell,
        Icon::Settings,
        Icon::Plus,
        Icon::MessageCircle,
        Icon::Columns,
        Icon::GitBranch,
        Icon::Folder,
        Icon::X,
        Icon::Rows,
        Icon::Sparkles,
        Icon::CircleAlert,
        Icon::ChevronRight,
        Icon::ChevronLeft,
        Icon::ChevronDown,
        Icon::File,
        Icon::FileText,
        Icon::FileCode,
        Icon::Image,
        Icon::FolderOpen,
        Icon::RotateCw,
        Icon::Check,
        Icon::Circle,
        Icon::CircleDot,
        Icon::Square,
        Icon::FilePen,
        Icon::Terminal,
        Icon::Brain,
        Icon::Globe,
        Icon::Trash,
        Icon::Eye,
        Icon::ShieldAlert,
        Icon::Wrench,
        Icon::ArrowRightLeft,
        Icon::CircleX,
        Icon::LogIn,
        Icon::ArrowUp,
        Icon::ArrowDown,
        Icon::RefreshCw,
        Icon::LayoutGrid,
        Icon::History,
        Icon::Undo,
        Icon::MarkerDiamond,
        Icon::CaretUp,
        Icon::CaretDown,
        Icon::Lock,
        Icon::Pin,
        Icon::ListTree,
        Icon::ListEnd,
        Icon::GitPullRequest,
        Icon::Box,
        Icon::SquareFunction,
        Icon::Braces,
        Icon::Variable,
        Icon::Type,
        Icon::SlidersHorizontal,
        Icon::ChevronUp,
        Icon::PanelLeftClose,
        Icon::PanelLeftOpen,
        Icon::PanelRight,
        Icon::Files,
        Icon::Home,
        Icon::Rocket,
        Icon::Star,
        Icon::Heart,
        Icon::Flame,
        Icon::Leaf,
        Icon::Coffee,
        Icon::BookOpen,
        Icon::Database,
        Icon::Server,
        Icon::Cpu,
        Icon::Cloud,
        Icon::CodeXml,
        Icon::Bug,
        Icon::FlaskConical,
        Icon::Gamepad,
        Icon::Music,
        Icon::Camera,
        Icon::Palette,
        Icon::Puzzle,
        Icon::ShoppingCart,
        Icon::Smartphone,
        Icon::GraduationCap,
        Icon::Briefcase,
        Icon::Anchor,
    ];

    pub(crate) fn path(self) -> &'static str {
        match self {
            Icon::Search => "icons/search.svg",
            Icon::Zap => "icons/zap.svg",
            Icon::Bell => "icons/bell.svg",
            Icon::Settings => "icons/settings.svg",
            Icon::Plus => "icons/plus.svg",
            Icon::MessageCircle => "icons/message-circle.svg",
            Icon::Columns => "icons/columns-2.svg",
            Icon::GitBranch => "icons/git-branch.svg",
            Icon::Folder => "icons/folder.svg",
            Icon::X => "icons/x.svg",
            Icon::Rows => "icons/rows-2.svg",
            Icon::Sparkles => "icons/sparkles.svg",
            Icon::CircleAlert => "icons/circle-alert.svg",
            Icon::ChevronRight => "icons/chevron-right.svg",
            Icon::ChevronLeft => "icons/chevron-left.svg",
            Icon::ChevronDown => "icons/chevron-down.svg",
            Icon::File => "icons/file.svg",
            Icon::FileText => "icons/file-text.svg",
            Icon::FileCode => "icons/file-code.svg",
            Icon::Image => "icons/image.svg",
            Icon::FolderOpen => "icons/folder-open.svg",
            Icon::RotateCw => "icons/rotate-cw.svg",
            Icon::Check => "icons/check.svg",
            Icon::Circle => "icons/circle.svg",
            Icon::CircleDot => "icons/circle-dot.svg",
            Icon::Square => "icons/square.svg",
            Icon::FilePen => "icons/file-pen.svg",
            Icon::Terminal => "icons/terminal.svg",
            Icon::Brain => "icons/brain.svg",
            Icon::Globe => "icons/globe.svg",
            Icon::Trash => "icons/trash.svg",
            Icon::Eye => "icons/eye.svg",
            Icon::ShieldAlert => "icons/shield-alert.svg",
            Icon::Wrench => "icons/wrench.svg",
            Icon::ArrowRightLeft => "icons/arrow-right-left.svg",
            Icon::CircleX => "icons/circle-x.svg",
            Icon::LogIn => "icons/log-in.svg",
            Icon::ArrowUp => "icons/arrow-up.svg",
            Icon::ArrowDown => "icons/arrow-down.svg",
            Icon::RefreshCw => "icons/refresh-cw.svg",
            Icon::LayoutGrid => "icons/layout-grid.svg",
            Icon::History => "icons/history.svg",
            Icon::Undo => "icons/undo-2.svg",
            Icon::MarkerDiamond => "icons/marker-diamond.svg",
            Icon::CaretUp => "icons/caret-up.svg",
            Icon::CaretDown => "icons/caret-down.svg",
            Icon::Lock => "icons/lock.svg",
            Icon::Pin => "icons/pin.svg",
            Icon::ListTree => "icons/list-tree.svg",
            Icon::ListEnd => "icons/list-end.svg",
            Icon::GitPullRequest => "icons/git-pull-request.svg",
            Icon::Box => "icons/box.svg",
            Icon::SquareFunction => "icons/square-function.svg",
            Icon::Braces => "icons/braces.svg",
            Icon::Variable => "icons/variable.svg",
            Icon::Type => "icons/type.svg",
            Icon::SlidersHorizontal => "icons/sliders-horizontal.svg",
            Icon::ChevronUp => "icons/chevron-up.svg",
            Icon::PanelLeftClose => "icons/panel-left-close.svg",
            Icon::PanelLeftOpen => "icons/panel-left-open.svg",
            Icon::PanelRight => "icons/panel-right.svg",
            Icon::Files => "icons/files.svg",
            Icon::Home => "icons/house.svg",
            Icon::Rocket => "icons/rocket.svg",
            Icon::Star => "icons/star.svg",
            Icon::Heart => "icons/heart.svg",
            Icon::Flame => "icons/flame.svg",
            Icon::Leaf => "icons/leaf.svg",
            Icon::Coffee => "icons/coffee.svg",
            Icon::BookOpen => "icons/book-open.svg",
            Icon::Database => "icons/database.svg",
            Icon::Server => "icons/server.svg",
            Icon::Cpu => "icons/cpu.svg",
            Icon::Cloud => "icons/cloud.svg",
            Icon::CodeXml => "icons/code-xml.svg",
            Icon::Bug => "icons/bug.svg",
            Icon::FlaskConical => "icons/flask-conical.svg",
            Icon::Gamepad => "icons/gamepad-2.svg",
            Icon::Music => "icons/music.svg",
            Icon::Camera => "icons/camera.svg",
            Icon::Palette => "icons/palette.svg",
            Icon::Puzzle => "icons/puzzle.svg",
            Icon::ShoppingCart => "icons/shopping-cart.svg",
            Icon::Smartphone => "icons/smartphone.svg",
            Icon::GraduationCap => "icons/graduation-cap.svg",
            Icon::Briefcase => "icons/briefcase.svg",
            Icon::Anchor => "icons/anchor.svg",
        }
    }
}

/// An icon drawn in `color` at `size`.
pub fn icon(icon: Icon, size: Pixels, color: Hsla) -> Svg {
    svg()
        .path(icon.path())
        .size(size)
        .flex_none()
        .text_color(color)
}

/// The loader glyph [`spinner`] turns. It is not an [`Icon`], so a loading
/// state can't be drawn as a still loader by mistake.
pub const LOADER_PATH: &str = "icons/loader-circle.svg";

/// A spinner: the loader glyph, turning once a second. `id` must be unique
/// among the spinners on screen, since it keys the animation.
pub fn spinner(
    id: impl Into<ElementId>,
    size: Pixels,
    color: Hsla,
) -> gpui_kit::AnimationElement<Svg> {
    use gpui_kit::{Animation, AnimationExt as _, Transformation, percentage};
    svg()
        .path(LOADER_PATH)
        .size(size)
        .flex_none()
        .text_color(color)
        .with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(1000)).repeat(),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        )
}

/// What a status slot shows: an icon, or a [`spinner`] while something runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Icon(Icon),
    Spinner,
}

impl From<Icon> for Glyph {
    fn from(icon: Icon) -> Self {
        Glyph::Icon(icon)
    }
}

/// `glyph` drawn in `color` at `size`. `id` keys the spinner's animation,
/// so it must be unique among the spinners on screen.
pub fn glyph(
    id: impl Into<ElementId>,
    glyph: impl Into<Glyph>,
    size: Pixels,
    color: Hsla,
) -> gpui_kit::AnyElement {
    match glyph.into() {
        Glyph::Icon(i) => icon(i, size, color).into_any_element(),
        Glyph::Spinner => spinner(id, size, color).into_any_element(),
    }
}

/// Coqo's logo mark (`assets/brand/`) at `size`: the ring in `text` and the
/// sign-off dot in `sage`, so it follows the appearance. It never animates.
pub fn logo_mark(size: Pixels, cx: &App) -> Div {
    let p = &cx.tokens().palette;
    let layer = |path: &'static str, color: Hsla| {
        svg()
            .path(path)
            .absolute()
            .top_0()
            .left_0()
            .size(size)
            .text_color(color)
    };
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(layer("icons/coqo-mark-ring.svg", p.text.hsla()))
        .child(layer("icons/coqo-mark-dot.svg", p.sage.hsla()))
}

fn shadow(color: Hsla, y: f32, blur: f32) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }
}

fn top_highlight(alpha: f32) -> BoxShadow {
    BoxShadow {
        color: hsla(0., 0., 1., alpha),
        offset: point(px(0.), px(1.)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }
}

fn is_light(cx: &App) -> bool {
    cx.tokens().appearance == Appearance::Light
}

/// A floating panel: rounded, filled, with a soft drop shadow.
pub fn panel(fill: Rgb, cx: &App) -> Div {
    let t = cx.tokens();
    let shadow_alpha = if is_light(cx) { 0.08 } else { 0.25 };
    div()
        .flex()
        .flex_col()
        .bg(fill.hsla())
        .rounded(t.metrics.radius_panel)
        .shadow(vec![shadow(hsla(0., 0., 0., shadow_alpha), 4., 14.)])
        .overflow_hidden()
}

/// A popover card (menus, completions): `surface` fill, a `border_strong`
/// hairline, a 14 px radius and a deep drop shadow, as the bolt popover on
/// board 1.
pub fn popover(cx: &App) -> Div {
    let t = cx.tokens();
    let p = &t.palette;
    let shadow_alpha = if is_light(cx) { 0.16 } else { 0.55 };
    div()
        .flex()
        .flex_col()
        .bg(p.surface.hsla())
        .border_1()
        .border_color(p.border_strong.hsla())
        .rounded(px(14.))
        .shadow(vec![shadow(hsla(0., 0., 0., shadow_alpha), 18., 48.)])
        .overflow_hidden()
}

/// A tooltip with `text`, for an element's `.tooltip(…)`: a small
/// [`popover`] card.
pub fn tooltip(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
    let text = text.into();
    cx.new(|_| Tip(text)).into()
}

/// A tooltip's padding, and the widest it gets before its text wraps.
const TIP_PAD_X: f32 = 10.;
const TIP_PAD_Y: f32 = 6.;
const TIP_MAX_W: f32 = 360.;

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        // GPUI lays a tooltip out in min-content space, where text never
        // wraps: a max width alone sizes the card for the unwrapped lines,
        // then wraps the text at the clamped width and the extra lines fall
        // outside it (#558). A definite width, the widest line's up to the
        // max, makes the text wrap before the card's height is settled.
        let mut style = window.text_style();
        style.font_family = t.metrics.font_ui.clone();
        let run = style.to_run(self.0.len());
        let widest = window
            .text_system()
            .shape_text(self.0.clone(), t.metrics.text_sm, &[run], None, None)
            .map(|lines| lines.iter().map(|l| l.width()).max().unwrap_or_default())
            .unwrap_or(px(TIP_MAX_W));
        // Border-box: the padding and the 1 px border on each side.
        let width = (widest.ceil() + px(2. * TIP_PAD_X + 2.)).min(px(TIP_MAX_W));
        popover(cx)
            .id("tooltip")
            .aria_label(self.0.clone())
            .test_support()
            .w(width)
            .px(px(TIP_PAD_X))
            .py(px(TIP_PAD_Y))
            .text_size(t.metrics.text_sm)
            .text_color(t.palette.text.hsla())
            .font_family(t.metrics.font_ui.clone())
            .child(self.0.clone())
    }
}

/// The raised ("tactile") control surface: a top-lit gradient, a hairline border,
/// an inner top highlight and a small drop shadow.
pub fn raised(div: Div, cx: &App) -> Div {
    let t = cx.tokens();
    let p = &t.palette;
    let (highlight, drop) = if is_light(cx) {
        (0.9, 0.12)
    } else {
        (0.07, 0.35)
    };
    div.bg(linear_gradient(
        180.,
        linear_color_stop(p.raised_top.hsla(), 0.),
        linear_color_stop(p.raised_bottom.hsla(), 1.),
    ))
    .border_1()
    .border_color(p.border_strong.hsla())
    .shadow(vec![
        top_highlight(highlight),
        shadow(hsla(0., 0., 0., drop), 1., 3.),
    ])
}

/// The text colour on a [`primary`] button, for a glyph beside its label.
pub fn primary_text(cx: &App) -> Hsla {
    let p = &cx.tokens().palette;
    if is_light(cx) {
        p.panel_raised.hsla()
    } else {
        p.ground.hsla()
    }
}

/// The primary ("go") control: a sage gradient with dark text in the dark
/// appearance and light text in the light one, as on the Send button.
pub fn primary(div: Div, cx: &App) -> Div {
    let t = cx.tokens();
    let p = &t.palette;
    let sage = p.sage.hsla();
    let top = gpui_kit::Hsla {
        l: (sage.l + 0.06).min(1.),
        ..sage
    };
    let text = primary_text(cx);
    let (highlight, drop) = if is_light(cx) {
        (0.2, 0.12)
    } else {
        (0.35, 0.4)
    };
    div.bg(linear_gradient(
        180.,
        linear_color_stop(top, 0.),
        linear_color_stop(sage, 1.),
    ))
    .border_1()
    .border_color(gpui_kit::Hsla {
        l: (sage.l - 0.08).max(0.),
        ..sage
    })
    .text_color(text)
    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
    .shadow(vec![
        top_highlight(highlight),
        shadow(hsla(0., 0., 0., drop), 2., 6.),
    ])
}

/// A tab in a tab strip. The selected tab is raised; the others are flat.
pub fn tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    tab_frame(id, selected, cx).child(label.into())
}

/// An empty tab, for tabs with their own content (icon, title, close button).
pub fn tab_frame(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
    let t = cx.tokens();
    let p = &t.palette;
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_3()
        .py(px(6.))
        .rounded(t.metrics.radius_control)
        .text_size(t.metrics.text_sm)
        .whitespace_nowrap();
    let base = if selected {
        raised(base, cx)
            .text_color(p.text.hsla())
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
    } else {
        base.border_1()
            .border_color(gpui_kit::transparent_black())
            .text_color(p.text_muted.hsla())
    };
    base.id(id)
}

/// A key cap such as `Ctrl K`.
pub fn kbd(keys: impl Into<SharedString>, cx: &App) -> Div {
    let t = cx.tokens();
    div()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(t.palette.surface_strong.hsla())
        .text_color(t.palette.text_subtle.hsla())
        .font_family(t.metrics.font_mono.clone())
        .text_size(t.metrics.text_label)
        .child(keys.into())
}

/// A small status dot with a soft halo, as on the `coqod` pill.
pub fn status_dot(color: Rgb, halo: bool) -> Div {
    div()
        .size(px(8.))
        .flex_none()
        .rounded_full()
        .bg(color.hsla())
        .when(halo, |d| {
            d.shadow(vec![BoxShadow {
                color: color.alpha(0.18),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(3.),
                inset: false,
            }])
        })
}

/// An upper-case section label (`CHATS`, `PLAN`, …).
pub fn section_label(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = cx.tokens();
    let text: SharedString = text.into();
    div()
        .px_2()
        .py_1()
        .text_size(t.metrics.text_label)
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(t.palette.text_subtle.hsla())
        .child(SharedString::from(text.to_uppercase()))
}

/// Re-export so views can build elements without naming GPUI's prelude.
pub use gpui_kit::prelude::FluentBuilder;

/// Mark an element so UI tests can find it by id; a no-op outside tests.
pub use gpui_kit::base::TestSupportExt;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};

    use super::*;
    use crate::Appearance;

    struct Host(&'static str);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = self.0;
            div().size_full().child(
                div()
                    .id("target")
                    .test_support()
                    .size(px(40.))
                    .tooltip(move |_, cx| tooltip(text, cx)),
            )
        }
    }

    /// Rest the pointer on an element whose tooltip is `text`, the way the
    /// user does. Returns the tooltip's bounds, as GPUI lays it out, and how
    /// many lines `text` takes wrapped at the tooltip's text width.
    fn shown(text: &'static str) -> (Bounds<Pixels>, usize) {
        let mut cx = TestAppContext::single();
        let (window, _) = cx.update(|cx| {
            crate::init(Appearance::Dark, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1200.), px(800.)),
                })),
                ..Default::default()
            };
            crate::open_window(options, cx, |_, cx| cx.new(|_| Host(text))).expect("window")
        });
        cx.update_window(window, |_, window, cx| window.hover("target", cx))
            .unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let tip = window.find("tooltip").bounds();
            let t = cx.tokens();
            let mut style = window.text_style();
            style.font_family = t.metrics.font_ui.clone();
            let run = style.to_run(text.len());
            // Border-box: the text gets the width less padding and border.
            let wrap = tip.size.width - px(2. * TIP_PAD_X + 2.);
            let lines = window
                .text_system()
                .shape_text(text.into(), t.metrics.text_sm, &[run], Some(wrap), None)
                .unwrap()
                .iter()
                .map(|line| line.wrap_boundaries().len() + 1)
                .sum();
            (tip, lines)
        })
        .unwrap()
    }

    #[test]
    fn a_long_tooltip_wraps_and_shows_every_line() {
        let (short, lines) = shown("Settings");
        assert_eq!(lines, 1);
        let line = short.size.height - px(2. * TIP_PAD_Y + 2.);
        assert!(
            short.size.width < px(TIP_MAX_W / 2.),
            "a short tooltip is not stretched: {short:?}"
        );

        // A bolt row's tooltip for a server you bring that isn't found.
        let long = "Kotlin: kotlin-language-server, not installed\n\
            Install fetches kotlin-language-server 1.3.13 (86 MB) from github.com\n\
            Bring IntelliJ IDEA's server. Looked in: /home/someone/.local/share/\
            JetBrains/Toolbox/apps/intellij-idea-ultimate/bin; /opt/idea/bin.";
        let (tip, lines) = shown(long);
        assert!(tip.size.width <= px(TIP_MAX_W), "{tip:?}");
        assert!(lines > 3, "the long lines wrap: {lines} lines");
        assert_eq!(
            tip.size.height,
            line * lines as f32 + px(2. * TIP_PAD_Y + 2.),
            "the tooltip is tall enough for all {lines} lines"
        );
    }

    struct Shows(Glyph);

    impl Render for Shows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(glyph("glyph", self.0, px(14.), hsla(0., 0., 1., 1.)))
        }
    }

    /// How many frame callbacks are waiting at each of four frames while
    /// `shown` is on screen.
    fn frames_asked(shown: Glyph) -> Vec<usize> {
        let mut cx = TestAppContext::single();
        let (window, _) = cx.update(|cx| {
            crate::init(Appearance::Dark, cx);
            crate::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Shows(shown))
            })
            .expect("window")
        });
        cx.run_until_parked();
        (0..4)
            .map(|_| {
                let n = cx
                    .update_window(window, |_, window, cx| window.simulate_next_frame(cx))
                    .unwrap();
                cx.run_until_parked();
                n
            })
            .collect()
    }

    #[test]
    fn a_spinner_keeps_turning_and_an_icon_stays_still() {
        // The first frame may also carry the window's own first-frame work.
        let spinner = frames_asked(Glyph::Spinner);
        assert!(spinner[1..].iter().all(|&n| n == 1), "{spinner:?}");
        let still = frames_asked(Icon::Check.into());
        assert!(still[1..].iter().all(|&n| n == 0), "{still:?}");
    }
}
