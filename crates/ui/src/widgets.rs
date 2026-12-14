// SPDX-License-Identifier: Apache-2.0

//! Zen building blocks on top of GPUI primitives. Views compose these instead of
//! styling GPUI elements or gpui-component widgets directly.

use gpui_kit::{
    AnyView, App, AppContext as _, BoxShadow, Context, Div, ElementId, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, Svg, Window, div, hsla,
    linear_color_stop, linear_gradient, point, px, svg,
};

use crate::theme::{ActiveTokens as _, Appearance, Metrics, Rgb};

/// Icons from the bundled Lucide set. Add variants as views need them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Search,
    Zap,
    Bell,
    Settings,
    Plus,
    /// A minus: unstage a file.
    Minus,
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
    /// Run (a run configuration).
    Play,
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
    pub const ALL: [Icon; 89] = [
        Icon::Search,
        Icon::Zap,
        Icon::Bell,
        Icon::Settings,
        Icon::Plus,
        Icon::Minus,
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
        Icon::Play,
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
            Icon::Minus => "icons/minus.svg",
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
            Icon::Play => "icons/play.svg",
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
/// hairline, a 12 px radius and a deep drop shadow, as the bolt popover on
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
        .rounded(px(12.))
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
const TIP_PAD_X: f32 = 8.;
const TIP_PAD_Y: f32 = 5.;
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

/// A tab in a tab strip. The selected tab is flat: a `surface_selected` fill
/// with a `border_strong` hairline, as on the boards; the others are plain.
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
        .h(t.metrics.tab_height)
        .px(px(11.))
        .rounded(t.metrics.radius_control)
        .text_size(t.metrics.text_sm)
        .whitespace_nowrap();
    let base = if selected {
        base.border_1()
            .border_color(p.border_strong.hsla())
            .bg(p.surface_selected.hsla())
            .text_color(p.text.hsla())
    } else {
        base.border_1()
            .border_color(gpui_kit::transparent_black())
            .text_color(p.text_muted.hsla())
    };
    base.id(id)
}

/// A key cap such as `Ctrl K`: 18 px high, 10.5 px mono text on a tight
/// line, 5 px sideways, radius 5, so it fits inside any control of at least
/// 22 px.
pub fn kbd(keys: impl Into<SharedString>, cx: &App) -> Div {
    let t = cx.tokens();
    let m = &t.metrics;
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(m.kbd_height)
        .px(px(5.))
        .rounded(px(5.))
        .bg(t.palette.surface.hsla())
        .text_color(t.palette.text_subtle.hsla())
        .font_family(m.font_mono.clone())
        .text_size(m.text_kbd)
        .line_height(Metrics::tight_line(m.text_kbd))
        .whitespace_nowrap()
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

/// A section caption (`Chats`, `Plan`, …): 11.5 px in `text_subtle` on a
/// tight line (21 px with its padding), in the case it is given (sentence
/// case), never upper-cased.
pub fn section_label(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = cx.tokens();
    let text: SharedString = text.into();
    div()
        .px_2()
        .py(px(3.))
        .text_size(t.metrics.text_label)
        .line_height(Metrics::tight_line(t.metrics.text_label))
        .whitespace_nowrap()
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(t.palette.text_subtle.hsla())
        .child(text)
}

// ---- the thin scale's controls ----------------------------------------------
//
// Every surface builds its buttons, fields, switches, segmented choices,
// chips and rows from these, so their sizes come from [`Metrics`] in one
// place (docs/design/declutter.md, "The thin scale").
//
// [`Metrics`]: crate::theme::Metrics

/// How a [`button`] looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The raised ("tactile") button.
    Raised,
    /// The primary ("go") button.
    Primary,
    /// A hairline outline with muted text.
    Quiet,
    /// No frame until hovered.
    Ghost,
}

/// How big a button or an icon button is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonSize {
    /// A standing button: `control_height` (30 px), 12 px sideways, radius
    /// 9, 12.5 px text. An icon button is `icon_button` (30 px).
    Normal,
    /// A compact control in a view's header row or the composer:
    /// `control_height_compact` (24 px), 10 px sideways, radius 8, 12 px
    /// text. An icon button is 24 px.
    Compact,
    /// A small button inside a row: `control_height_sm` (22 px), 8 px
    /// sideways, radius 7, 12 px text. An icon button is `icon_button_sm`
    /// (22 px).
    Small,
}

impl ButtonSize {
    fn small(small: bool) -> Self {
        if small {
            ButtonSize::Small
        } else {
            ButtonSize::Normal
        }
    }
}

/// A button's frame without an id or content, for buttons with their own
/// content (an icon beside the label): 30 px high (22 px when `small`),
/// 12 px (8 px) sideways, radius 9, 12.5 px (12 px) text. See
/// [`button_frame_sized`] for the compact size.
pub fn button_frame(kind: ButtonKind, small: bool, cx: &App) -> Div {
    button_frame_sized(kind, ButtonSize::small(small), cx)
}

/// A button's frame at `size` (see [`ButtonSize`]). It never shrinks or
/// wraps its label; a key cap or a chip fits inside it.
pub fn button_frame_sized(kind: ButtonKind, size: ButtonSize, cx: &App) -> Div {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    let (h, pad, radius, text) = match size {
        ButtonSize::Normal => (m.control_height, px(12.), m.radius_control, m.text_sm),
        ButtonSize::Compact => (m.control_height_compact, px(10.), px(8.), px(12.)),
        ButtonSize::Small => (m.control_height_sm, px(8.), px(7.), px(12.)),
    };
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(h)
        .px(pad)
        .rounded(radius)
        .text_size(text)
        .whitespace_nowrap()
        .cursor_pointer();
    match kind {
        ButtonKind::Raised => raised(base, cx).text_color(p.text.hsla()),
        ButtonKind::Primary => primary(base, cx),
        ButtonKind::Quiet => base
            .border_1()
            .border_color(p.border.hsla())
            .text_color(p.text_muted.hsla()),
        ButtonKind::Ghost => {
            let hover = p.surface_strong.hsla();
            base.border_1()
                .border_color(gpui_kit::transparent_black())
                .text_color(p.text_muted.hsla())
                .hover(move |d| d.bg(hover))
        }
    }
}

/// A [`button_frame`] that can be disabled: dimmed, with the default
/// cursor, while `enabled` is false. The caller still skips its click.
pub fn button_frame_enabled(kind: ButtonKind, small: bool, enabled: bool, cx: &App) -> Div {
    button_frame(kind, small, cx).when(!enabled, |d| d.opacity(0.5).cursor_default())
}

/// A multi-line field's frame (commit message, comments, the composer):
/// the [`field_frame`]'s fill, hairline, radius and padding, its height
/// from its content (at least one field high).
pub fn field_frame_multiline(cx: &App) -> Div {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    div()
        .flex()
        .flex_col()
        .min_h(m.field_height)
        .px(px(8.))
        .py(px(3.))
        .rounded(m.radius_field)
        .border_1()
        .border_color(p.border.hsla())
        .bg(p.ground.hsla())
        .text_size(m.text_sm)
}

/// A button with a word on it (see [`button_frame`]).
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    cx: &App,
) -> Stateful<Div> {
    button_frame(kind, false, cx).id(id).child(label.into())
}

/// A small button inside a row: 22 px high.
pub fn small_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    cx: &App,
) -> Stateful<Div> {
    button_frame(kind, true, cx).id(id).child(label.into())
}

/// A compact button for a view's header row or the composer: 24 px high.
pub fn compact_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    cx: &App,
) -> Stateful<Div> {
    button_frame_sized(kind, ButtonSize::Compact, cx)
        .id(id)
        .child(label.into())
}

/// An icon button: a 30 px square (22 px inside a row when `small`) with a
/// 14 px (13 px) icon in `text_muted`, flat until hovered.
pub fn icon_button(id: impl Into<ElementId>, glyph: Icon, small: bool, cx: &App) -> Stateful<Div> {
    icon_button_sized(id, glyph, ButtonSize::small(small), cx)
}

/// An icon button at `size`: 30, 24 or 22 px square (see [`ButtonSize`]),
/// with a 14 px icon (13 px at the two smaller sizes).
pub fn icon_button_sized(
    id: impl Into<ElementId>,
    glyph: Icon,
    size: ButtonSize,
    cx: &App,
) -> Stateful<Div> {
    glyph_button_sized(id, glyph.into(), size, cx)
}

/// An icon button whose glyph can be a [`spinner`] while something runs
/// (refresh): see [`icon_button_sized`]. The spinner animates under
/// `"{id}-spinner"`.
pub fn glyph_button_sized(
    id: impl Into<ElementId>,
    which: Glyph,
    size: ButtonSize,
    cx: &App,
) -> Stateful<Div> {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    let hover = p.surface_strong.hsla();
    let (side, radius, glyph_size) = match size {
        ButtonSize::Normal => (m.icon_button, px(8.), px(14.)),
        ButtonSize::Compact => (m.control_height_compact, px(7.), px(13.)),
        ButtonSize::Small => (m.icon_button_sm, px(6.), px(13.)),
    };
    let id: ElementId = id.into();
    let spinner_id = ElementId::Name(format!("{id}-spinner").into());
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(side)
        .rounded(radius)
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .child(glyph(spinner_id, which, glyph_size, p.text_muted.hsla()))
}

/// A switch: a 30 × 18 track, the knob right and sage when on. The clickable
/// box is 22 px high so it stays easy to hit.
pub fn switch(id: impl Into<ElementId>, on: bool, cx: &App) -> Stateful<Div> {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .w(px(30.))
        .h(px(22.))
        .cursor_pointer()
        .child(
            div()
                .relative()
                .w(px(30.))
                .h(px(18.))
                .rounded(px(9.))
                .bg(if on {
                    p.sage.hsla()
                } else {
                    p.border_strong.hsla()
                })
                .child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .when(on, |k| k.right(px(2.)))
                        .when(!on, |k| k.left(px(2.)))
                        .size(px(14.))
                        .rounded_full()
                        .bg(if on {
                            p.ground.hsla()
                        } else {
                            p.text_muted.hsla()
                        }),
                ),
        )
}

/// A segmented choice's track on `fill`: 2 px padding round its
/// [`segment`]s (28 px in all), which stay on one line.
pub fn segmented(fill: Rgb, cx: &App) -> Div {
    let _ = cx;
    div()
        .flex()
        .flex_none()
        .items_center()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(fill.hsla())
}

/// One segment of a [`segmented`] choice: 24 px high (the compact control
/// height), 12 px text; the selected one is a flat `surface_selected` fill
/// with a `border_strong` hairline, as the boards draw it.
pub fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = cx.tokens();
    let p = &t.palette;
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .h(t.metrics.control_height_compact)
        .px(px(10.))
        .rounded(px(7.))
        .text_size(px(12.))
        .whitespace_nowrap()
        .cursor_pointer();
    let base = if selected {
        base.bg(p.surface_selected.hsla())
            .border_1()
            .border_color(p.border_strong.hsla())
            .text_color(p.text.hsla())
    } else {
        base.border_1()
            .border_color(gpui_kit::transparent_black())
            .text_color(p.text_muted.hsla())
    };
    base.id(id).child(label.into())
}

/// A chip: 11.5 px text on a tight line in `color` on a tint of it, 18 px
/// high, fully rounded, so it fits inside any control of at least 22 px.
pub fn chip(label: impl Into<SharedString>, color: Rgb, cx: &App) -> Div {
    let t = cx.tokens();
    let m = &t.metrics;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(m.chip_height)
        .px(px(6.))
        .rounded_full()
        .bg(color.alpha(0.14))
        .text_color(color.hsla())
        .text_size(m.text_label)
        .line_height(Metrics::tight_line(m.text_label))
        .whitespace_nowrap()
        .child(label.into())
}

/// A count badge (a rail button's or a pane tab's count): 10 px bold text
/// on `color`, 16 px high and at least as wide, fully rounded.
pub fn badge(label: impl Into<SharedString>, color: Rgb, cx: &App) -> Div {
    let t = cx.tokens();
    let m = &t.metrics;
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(m.badge_height)
        .min_w(m.badge_height)
        .px(px(4.))
        .rounded_full()
        .bg(color.hsla())
        .text_color(t.palette.ground.hsla())
        .font_weight(gpui_kit::FontWeight::BOLD)
        .text_size(m.text_badge)
        .line_height(Metrics::tight_line(m.text_badge))
        .whitespace_nowrap()
        .child(label.into())
}

/// A count badge anchored to the top-right corner of its parent, which must
/// be `relative` and must not clip (`overflow_hidden`) its children. The
/// badge overhangs the corner (5 px above, 6 px beyond the right edge), so
/// it hides at most a few pixels of the corner of an icon centred in a
/// 30 px button, whatever the icon's size up to 18 px. Every count on an
/// icon button uses this, so they sit alike; add a ring with
/// `.border_1().border_color(..)` where the badge meets its own colour.
pub fn corner_badge(label: impl Into<SharedString>, color: Rgb, cx: &App) -> Div {
    badge(label, color, cx)
        .absolute()
        .top(px(CORNER_BADGE_TOP))
        .right(px(CORNER_BADGE_RIGHT))
}

/// How far a [`corner_badge`] sits above its parent's top edge (negative:
/// outside).
pub const CORNER_BADGE_TOP: f32 = -5.;
/// How far a [`corner_badge`] sits past its parent's right edge.
pub const CORNER_BADGE_RIGHT: f32 = -6.;

/// A pill: a compact (24 px) rounded toggle or target picker whose label
/// ends in an ellipsis when it has no room, with the full label in a
/// tooltip. It never gets shorter or wraps; it gets narrower down to its
/// ellipsis, and is at most 240 px wide (narrow it with `.max_w(…)`). It
/// has a `border_strong` hairline; the selected one is a flat
/// `surface_selected` fill, as the boards draw it.
pub fn pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    let label: SharedString = label.into();
    let base = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(m.control_height_compact)
        .min_h(m.control_height_compact)
        .min_w_0()
        .max_w(px(240.))
        .px(px(10.))
        .rounded(m.radius_field)
        .text_size(px(12.))
        .whitespace_nowrap()
        .overflow_hidden()
        .cursor_pointer();
    let base = if selected {
        base.bg(p.surface_selected.hsla()).text_color(p.text.hsla())
    } else {
        base.text_color(p.text_muted.hsla())
    };
    let base = base.border_1().border_color(p.border_strong.hsla());
    base.child(truncated_text(label.clone()))
        .id(id)
        .tooltip(move |_, cx| tooltip(label.clone(), cx))
}

/// One line of text that ends in an ellipsis when it has no room.
fn truncated_text(text: SharedString) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

/// A label that stays on one line and ends in an ellipsis when it has no
/// room, with the full text in its tooltip: a row's or a control's main
/// text. Add `.flex_1()` (or use [`row_label`]) to give it the row's room.
pub fn truncated_label(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    truncated_text(text.clone())
        .id(id)
        .tooltip(move |_, cx| tooltip(text.clone(), cx))
}

/// A row's main text: a [`truncated_label`] that takes the room the row's
/// other children leave.
pub fn row_label(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    truncated_label(id, text).flex_1()
}

/// A single-line field's frame (text or number): 30 px high (the height of
/// the buttons beside it), radius 8,
/// 8 px sideways, 12.5 px text, the quiet `ground` fill with a hairline. Set the width at the
/// call site: about 56 px for a number, 160 to 220 px for text.
pub fn field_frame(cx: &App) -> Div {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(m.field_height)
        .px(px(8.))
        .rounded(m.radius_field)
        .border_1()
        .border_color(p.border.hsla())
        .bg(p.ground.hsla())
        .text_size(m.text_sm)
        .whitespace_nowrap()
        .overflow_hidden()
}

/// A one-line list row: 28 px high, 8 px sideways, 12.5 px text. It never
/// shrinks in a scrolling list and never wraps; give its main text a
/// [`row_label`] so a long one ends in an ellipsis.
pub fn list_row(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let m = &cx.tokens().metrics;
    row_at(id, m.row_height, m.text_sm, m.row_pad_x)
}

/// A tall one-line list row (inbox rows, in-code options): 32 px high,
/// 10 px sideways, 13 px text; otherwise a [`list_row`].
pub fn list_row_lg(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let m = &cx.tokens().metrics;
    row_at(id, m.row_height_lg, m.text_md, px(10.))
}

fn row_at(id: impl Into<ElementId>, h: Pixels, text: Pixels, pad: Pixels) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(h)
        .px(pad)
        .text_size(text)
        .whitespace_nowrap()
        .overflow_hidden()
}

/// A row of a popup menu: 26 px high, inset 4 px from the menu's edge, a
/// highlight on hover. The caller adds the lead icon, label and colour. It
/// never shrinks in a scrolling menu and never wraps.
pub fn menu_item(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    let hover = p.surface_selected.hsla();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(m.menu_row_height)
        .mx(px(4.))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(m.text_sm)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
}

/// A view's header row: 38 px high, 12 px sideways, a hairline under it.
/// It never shrinks or wraps; its controls are compact (24 px) or normal
/// (30 px).
pub fn header_row(cx: &App) -> Div {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(m.header_height)
        .px(px(12.))
        .border_b_1()
        .border_color(p.border.hsla())
        .text_size(m.text_sm)
        .whitespace_nowrap()
}

// ---- the worktree strip -----------------------------------------------------
//
// The row on the window's ground, over the sidebar and the dock, that says
// which worktree the window shows (docs/design/workbench.md, "Worktree
// strip"). Its items read as places, not tabs: pills with no box, the shown
// one lit in the rail's sage.

/// The sage the window's own place is lit in: the rail's lit project tile
/// and the worktree strip's shown item, `ground` mixed 28 % → 20 % towards
/// `sage`, top to bottom. The third value is the tile's 42 % hairline.
pub fn lit_sage(p: &crate::theme::Palette) -> (Rgb, Rgb, Rgb) {
    (
        p.ground.mix(p.sage, 0.28),
        p.ground.mix(p.sage, 0.2),
        p.ground.mix(p.sage, 0.42),
    )
}

/// The worktree strip's row: `strip_height` (34 px) high, 6 px sideways, its
/// items 2 px apart, 13 px text on one line. It never shrinks.
pub fn strip_row(cx: &App) -> Div {
    let m = &cx.tokens().metrics;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .h(m.strip_height)
        .px(px(6.))
        .text_size(m.text_md)
        .whitespace_nowrap()
}

/// A worktree strip pill's sideways padding.
pub const STRIP_PILL_PAD: f32 = 10.;
/// The gap between a worktree strip pill's icon, text and state.
pub const STRIP_PILL_GAP: f32 = 7.;

/// One place on the worktree strip: a `strip_item` (28 px) high pill,
/// [`STRIP_PILL_PAD`] sideways, its icon, text and state [`STRIP_PILL_GAP`]
/// apart, 13 px text. The `shown` one has the [`lit_sage`] fill and `text`
/// in semibold, with no border; the others are plain labels in
/// `text_muted` with a quiet hover fill. It keeps its natural width and
/// never shrinks; its caller caps its name at `strip_pill_max`, and what
/// else the pill holds comes on top.
pub fn strip_pill(id: impl Into<ElementId>, shown: bool, cx: &App) -> Stateful<Div> {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    let base = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(STRIP_PILL_GAP))
        .h(m.strip_item)
        .min_h(m.strip_item)
        .px(px(STRIP_PILL_PAD))
        .rounded_full()
        .text_size(m.text_md)
        .whitespace_nowrap()
        .overflow_hidden()
        .cursor_pointer();
    if shown {
        let (top, bottom, _) = lit_sage(p);
        base.bg(linear_gradient(
            180.,
            linear_color_stop(top.hsla(), 0.),
            linear_color_stop(bottom.hsla(), 1.),
        ))
        .text_color(p.text.hsla())
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
    } else {
        let hover = p.surface.hsla();
        base.text_color(p.text_muted.hsla())
            .hover(move |d| d.bg(hover))
    }
}

/// An icon button on the worktree strip: a `strip_item` (28 px) square,
/// radius 9, a 14 px icon in `text_subtle`, flat until hovered.
pub fn strip_icon_button(id: impl Into<ElementId>, glyph: Icon, cx: &App) -> Stateful<Div> {
    let t = cx.tokens();
    let (m, p) = (&t.metrics, &t.palette);
    let hover = p.surface_strong.hsla();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(m.strip_item)
        .rounded(m.radius_control)
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .child(icon(glyph, px(14.), p.text_subtle.hsla()))
}

/// The worktree strip's thin divider: 1 × 18 px in `border`, 4 px on each
/// side.
pub fn strip_divider(cx: &App) -> Div {
    let p = &cx.tokens().palette;
    div()
        .flex_none()
        .w(px(1.))
        .h(px(18.))
        .mx(px(4.))
        .bg(p.border.hsla())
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
