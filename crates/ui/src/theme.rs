// SPDX-License-Identifier: Apache-2.0

//! Zen theme tokens (PLAN §14, design board 1). Documented in `docs/design/tokens.md`.
//!
//! Views read colours and metrics from [`Tokens`] through [`ActiveTokens::tokens`],
//! never from hard-coded hex values, so light and dark stay in sync.

use std::collections::BTreeMap;

use gpui_kit::{App, Global, Hsla, Pixels, SharedString, Window, WindowAppearance, px};

/// An opaque sRGB colour, `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u32);

impl Rgb {
    /// The colour as a GPUI colour.
    pub fn hsla(self) -> Hsla {
        gpui_kit::rgb(self.0).into()
    }

    /// Parse `#RRGGBB` (the `#` is optional; `#RGB` is expanded).
    pub fn parse(text: &str) -> Option<Rgb> {
        let hex = text.trim();
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            6 => u32::from_str_radix(hex, 16).ok().map(Rgb),
            3 => {
                let wide: String = hex.chars().flat_map(|c| [c, c]).collect();
                u32::from_str_radix(&wide, 16).ok().map(Rgb)
            }
            _ => None,
        }
    }

    /// `#RRGGBB`, upper case.
    pub fn hex(self) -> String {
        format!("#{:06X}", self.0 & 0xFF_FFFF)
    }

    /// The colour with an alpha channel.
    pub fn alpha(self, alpha: f32) -> Hsla {
        self.hsla().opacity(alpha)
    }

    /// This colour moved `t` (0 to 1) of the way towards `other`.
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let channel = |shift: u32| {
            let a = ((self.0 >> shift) & 0xFF) as f32;
            let b = ((other.0 >> shift) & 0xFF) as f32;
            ((a + (b - a) * t.clamp(0.0, 1.0)).round() as u32).min(255)
        };
        Rgb(channel(16) << 16 | channel(8) << 8 | channel(0))
    }

    /// WCAG 2.x relative luminance.
    pub fn luminance(self) -> f64 {
        let channel = |shift: u32| {
            let c = f64::from((self.0 >> shift) & 0xFF) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    /// WCAG 2.x contrast ratio between two colours (1.0 to 21.0).
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }
}

/// Light or dark. `System` follows the OS and resolves to one of the other two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Dark,
    Light,
}

impl Appearance {
    /// Resolve `System` against the window's current appearance.
    pub fn resolve(self, window: WindowAppearance) -> Appearance {
        match self {
            Appearance::System => match window {
                WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
            },
            other => other,
        }
    }
}

/// Colours of one appearance.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    /// The window background the panels float on.
    pub ground: Rgb,
    /// The main tab area panel.
    pub panel: Rgb,
    /// Side panels and inset fields (sidebar, command search).
    pub panel_raised: Rgb,
    /// Cards and popovers on a panel.
    pub surface: Rgb,
    /// Inline chips such as key caps.
    pub surface_strong: Rgb,
    /// Selected list rows.
    pub surface_selected: Rgb,
    /// Hairlines between regions.
    pub border: Rgb,
    /// Borders of raised controls.
    pub border_strong: Rgb,
    /// Top and bottom of the raised-control gradient.
    pub raised_top: Rgb,
    pub raised_bottom: Rgb,
    /// Primary, secondary and tertiary text.
    pub text: Rgb,
    pub text_muted: Rgb,
    pub text_subtle: Rgb,
    /// Primary / OK.
    pub sage: Rgb,
    /// Needs you.
    pub sand: Rgb,
    /// The ⚡ bolt (language intelligence on).
    pub bolt: Rgb,
    /// Info and links.
    pub blue: Rgb,
    /// Risk and removed lines.
    pub rose: Rgb,
    /// Syntax and file-type accents (Kotlin).
    pub lavender: Rgb,
    /// Syntax and file-type accents (Java).
    pub peach: Rgb,
    /// Added lines and passing tests.
    pub green: Rgb,
}

impl Palette {
    /// The accent a tab cluster of this colour is drawn with. Each is a
    /// token that reads on both appearances' panels.
    pub fn cluster(&self, color: crate::dock::tree::ClusterColor) -> Rgb {
        use crate::dock::tree::ClusterColor as C;
        match color {
            C::Blue => self.blue,
            C::Green => self.green,
            C::Sand => self.sand,
            C::Peach => self.peach,
            C::Rose => self.rose,
            C::Lavender => self.lavender,
        }
    }

    /// The zen dark palette, taken from design board 1.
    pub const DARK: Palette = Palette {
        ground: Rgb(0x16171A),
        panel: Rgb(0x1C1D21),
        panel_raised: Rgb(0x1F2024),
        surface: Rgb(0x26272C),
        surface_strong: Rgb(0x2A2B31),
        surface_selected: Rgb(0x2E2F35),
        border: Rgb(0x2C2D33),
        border_strong: Rgb(0x3A3B42),
        raised_top: Rgb(0x34353C),
        raised_bottom: Rgb(0x2B2C32),
        text: Rgb(0xE8E6E1),
        text_muted: Rgb(0xB4B1AA),
        text_subtle: Rgb(0x9A978F),
        sage: Rgb(0x9DBF9E),
        sand: Rgb(0xE2B97F),
        bolt: Rgb(0xE6C384),
        blue: Rgb(0x8FB3D9),
        rose: Rgb(0xD98E8E),
        lavender: Rgb(0xC4A7E7),
        peach: Rgb(0xE69875),
        green: Rgb(0xA7C080),
    };

    /// The zen light palette: warm paper with darkened accents so every text pair
    /// still meets 4.5:1. Not on a design board yet; derived from the dark one.
    pub const LIGHT: Palette = Palette {
        ground: Rgb(0xECE9E3),
        panel: Rgb(0xF7F5F1),
        panel_raised: Rgb(0xFBFAF7),
        surface: Rgb(0xF0EDE7),
        surface_strong: Rgb(0xE8E5DE),
        surface_selected: Rgb(0xE4E0D8),
        border: Rgb(0xDEDAD2),
        border_strong: Rgb(0xCFCAC0),
        raised_top: Rgb(0xFFFFFF),
        raised_bottom: Rgb(0xF1EEE8),
        text: Rgb(0x23221F),
        text_muted: Rgb(0x55524C),
        text_subtle: Rgb(0x64615A),
        sage: Rgb(0x3D6840),
        sand: Rgb(0x7A5712),
        bolt: Rgb(0x765610),
        blue: Rgb(0x2E5D8C),
        rose: Rgb(0x9A3C3C),
        lavender: Rgb(0x664A96),
        peach: Rgb(0x94461F),
        green: Rgb(0x4A6721),
    };

    /// Pairs of (foreground, background) that appear as text in the UI. Each must
    /// meet WCAG AA (4.5:1). Used by the tests and `docs/design/tokens.md`.
    pub fn text_pairs(&self) -> Vec<(&'static str, Rgb, &'static str, Rgb)> {
        let backgrounds = [
            ("ground", self.ground),
            ("panel", self.panel),
            ("panel_raised", self.panel_raised),
            ("surface", self.surface),
            ("surface_strong", self.surface_strong),
            ("surface_selected", self.surface_selected),
            ("raised_bottom", self.raised_bottom),
        ];
        let foregrounds = [
            ("text", self.text),
            ("text_muted", self.text_muted),
            ("text_subtle", self.text_subtle),
            ("sage", self.sage),
            ("sand", self.sand),
            ("bolt", self.bolt),
            ("blue", self.blue),
            ("rose", self.rose),
            ("lavender", self.lavender),
            ("peach", self.peach),
            ("green", self.green),
        ];
        let mut pairs = Vec::new();
        for (fg_name, fg) in foregrounds {
            for (bg_name, bg) in backgrounds {
                pairs.push((fg_name, fg, bg_name, bg));
            }
        }
        pairs
    }
}

/// `Palette::TOKENS`, `Palette::get` and `Palette::set`: the tokens by
/// name, as theme files spell them.
macro_rules! palette_tokens {
    ($($field:ident),* $(,)?) => {
        impl Palette {
            /// Every token's name, in the order of the struct.
            pub const TOKENS: &'static [&'static str] = &[$(stringify!($field)),*];

            /// The token called `name`.
            pub fn get(&self, name: &str) -> Option<Rgb> {
                match name {
                    $(stringify!($field) => Some(self.$field),)*
                    _ => None,
                }
            }

            /// Set the token called `name`; `false` if there is none.
            pub fn set(&mut self, name: &str, color: Rgb) -> bool {
                match name {
                    $(stringify!($field) => {
                        self.$field = color;
                        true
                    })*
                    _ => false,
                }
            }
        }
    };
}

palette_tokens!(
    ground,
    panel,
    panel_raised,
    surface,
    surface_strong,
    surface_selected,
    border,
    border_strong,
    raised_top,
    raised_bottom,
    text,
    text_muted,
    text_subtle,
    sage,
    sand,
    bolt,
    blue,
    rose,
    lavender,
    peach,
    green,
);

/// The id of the shipped zen dark theme (`appearance.theme = "dark"`).
pub const ZEN_DARK: &str = "dark";
/// The id of the shipped zen light theme.
pub const ZEN_LIGHT: &str = "light";

/// A whole theme: one of the shipped zen themes, or a user's theme file
/// (`coqo::themes`). Views never read it: they read [`Tokens`].
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// [`ZEN_DARK`], [`ZEN_LIGHT`], or a theme file's name without `.toml`.
    pub id: SharedString,
    /// What the user sees.
    pub name: SharedString,
    /// `Dark` or `Light`: gpui-component's mode, and the base palette a
    /// theme file's missing keys come from.
    pub appearance: Appearance,
    pub palette: Palette,
    /// Editor syntax colours by highlight class (`keyword`, `comment.doc`),
    /// over the ones derived from the palette.
    pub syntax: BTreeMap<String, Rgb>,
}

impl Theme {
    /// Zen dark or zen light; `System` is dark.
    pub fn zen(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Light => Self {
                id: ZEN_LIGHT.into(),
                name: "Zen light".into(),
                appearance: Appearance::Light,
                palette: Palette::LIGHT,
                syntax: BTreeMap::new(),
            },
            _ => Self {
                id: ZEN_DARK.into(),
                name: "Zen dark".into(),
                appearance: Appearance::Dark,
                palette: Palette::DARK,
                syntax: BTreeMap::new(),
            },
        }
    }

    /// The editor colour of highlight class `class`: the theme's own, else
    /// the one derived from its palette. `None` for an unknown class, or
    /// one that only sets a font style (`emphasis`).
    pub fn syntax_color(&self, class: &str) -> Option<Rgb> {
        self.syntax
            .get(class)
            .copied()
            .or_else(|| syntax_defaults(&self.palette).find(|s| s.0 == class)?.1)
    }
}

/// A highlight class's font style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontStyle {
    Plain,
    Italic,
    Bold,
    Strong,
}

/// The highlight classes Coqo colours, as on design board 2 (keywords
/// lavender, types bolt, functions blue, strings green, numbers peach,
/// comments subtle italic): each class, its colour from `p`, its style.
fn syntax_defaults(
    p: &Palette,
) -> impl Iterator<Item = (&'static str, Option<Rgb>, FontStyle)> + '_ {
    use FontStyle::{Bold, Italic, Plain, Strong};
    [
        ("attribute", Some(p.sand), Plain),
        ("boolean", Some(p.peach), Plain),
        ("comment", Some(p.text_subtle), Italic),
        ("comment.doc", Some(p.text_subtle), Italic),
        ("constant", Some(p.peach), Plain),
        ("constructor", Some(p.bolt), Plain),
        ("embedded", Some(p.text), Plain),
        ("emphasis", None, Italic),
        ("emphasis.strong", None, Strong),
        ("enum", Some(p.bolt), Plain),
        ("function", Some(p.blue), Plain),
        ("keyword", Some(p.lavender), Plain),
        ("label", Some(p.sand), Plain),
        ("link_text", Some(p.blue), Plain),
        ("link_uri", Some(p.blue), Italic),
        ("number", Some(p.peach), Plain),
        ("operator", Some(p.text_muted), Plain),
        ("preproc", Some(p.lavender), Plain),
        ("property", Some(p.text), Plain),
        ("punctuation", Some(p.text_muted), Plain),
        ("punctuation.bracket", Some(p.text_muted), Plain),
        ("punctuation.delimiter", Some(p.text_muted), Plain),
        ("punctuation.list_marker", Some(p.sand), Plain),
        ("punctuation.special", Some(p.lavender), Plain),
        ("string", Some(p.green), Plain),
        ("string.escape", Some(p.peach), Plain),
        ("string.regex", Some(p.peach), Plain),
        ("string.special", Some(p.peach), Plain),
        ("string.special.symbol", Some(p.peach), Plain),
        ("tag", Some(p.lavender), Plain),
        ("text.literal", Some(p.green), Plain),
        ("text.code.span", Some(p.green), Plain),
        ("title", Some(p.blue), Bold),
        ("type", Some(p.bolt), Plain),
        ("variable", Some(p.text), Plain),
        ("variable.special", Some(p.lavender), Plain),
        ("variant", Some(p.peach), Plain),
    ]
    .into_iter()
}

/// The highlight classes a theme's `[syntax]` table may set.
pub fn syntax_classes() -> Vec<&'static str> {
    syntax_defaults(&Palette::DARK).map(|s| s.0).collect()
}

/// Terminal colours, derived from a [`Palette`]: the ANSI colours are the zen
/// accents, the bright ones lean towards the text colour, and the rest of the
/// 256-colour palette (the 6×6×6 cube and the grey ramp) is computed as xterm
/// does.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalPalette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// Selection highlight, drawn at [`TerminalPalette::SELECTION_ALPHA`].
    pub selection: Rgb,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    pub ansi: [Rgb; 16],
}

impl TerminalPalette {
    pub const SELECTION_ALPHA: f32 = 0.35;

    /// Derive the terminal colours of `appearance` from `palette`.
    pub fn new(palette: &Palette, appearance: Appearance) -> Self {
        let p = palette;
        let light = appearance == Appearance::Light;
        let (black, white, bright_white) = if light {
            (p.text, p.border_strong, p.surface_strong)
        } else {
            (p.border_strong, p.text_muted, p.text)
        };
        let base = [
            black,
            p.rose,
            p.green,
            p.sand,
            p.blue,
            p.lavender,
            p.blue.mix(p.sage, 0.5),
            white,
        ];
        let mut ansi = [Rgb(0); 16];
        for (i, c) in base.iter().enumerate() {
            ansi[i] = *c;
            ansi[i + 8] = c.mix(p.text, 0.3);
        }
        ansi[8] = p.text_subtle;
        ansi[15] = bright_white;
        Self {
            foreground: p.text,
            background: p.panel,
            cursor: p.text,
            selection: p.blue,
            ansi,
        }
    }

    /// A colour of the 256-colour palette.
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                let i = u32::from(index - 16);
                let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
                Rgb(level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6))
            }
            232..=255 => {
                let v = 8 + 10 * u32::from(index - 232);
                Rgb(v << 16 | v << 8 | v)
            }
        }
    }
}

/// Spacing, radii, control sizes and type scale shared by both appearances:
/// the thin scale (docs/design/declutter.md, "The thin scale"). Views take
/// their sizes from here, or from the widgets in [`crate::widgets`] built on
/// it, and never hard-code them.
#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    /// Gap between floating panels, and the window padding around them.
    pub gap: Pixels,
    /// Corner radius of floating panels.
    pub radius_panel: Pixels,
    /// Corner radius of tabs and buttons.
    pub radius_control: Pixels,
    /// Corner radius of fields (command search, text and number fields) and pills.
    pub radius_field: Pixels,
    /// Corner radius of workspace-rail buttons.
    pub radius_rail: Pixels,
    /// Width of the workspace rail.
    pub rail_width: Pixels,
    /// Size of a workspace-rail button.
    pub rail_button: Pixels,
    /// Default width of the sidebar panel.
    pub sidebar_width: Pixels,
    pub font_ui: SharedString,
    pub font_mono: SharedString,
    /// Body text.
    pub text_md: Pixels,
    /// Tabs, controls and list rows.
    pub text_sm: Pixels,
    /// Meta text, chips and the status bar.
    pub text_xs: Pixels,
    /// Section captions and chips.
    pub text_label: Pixels,
    /// Key caps (`Ctrl K`).
    pub text_kbd: Pixels,
    /// Count badges.
    pub text_badge: Pixels,
    /// A view's or a card's title.
    pub text_title: Pixels,
    /// Height of a view's header row.
    pub header_height: Pixels,
    /// Height of a one-line list row.
    pub row_height: Pixels,
    /// Height of a tall one-line list row: inbox rows, in-code options.
    pub row_height_lg: Pixels,
    /// Height of a popup menu's row.
    pub menu_row_height: Pixels,
    /// Sideways padding of a list row.
    pub row_pad_x: Pixels,
    /// Height of a tab in a tab strip.
    pub tab_height: Pixels,
    /// Height of a button.
    pub control_height: Pixels,
    /// Height of a compact control: segments, and the small controls of a
    /// view's header row and of the composer.
    pub control_height_compact: Pixels,
    /// Height of a small button inside a row.
    pub control_height_sm: Pixels,
    /// Size of an icon button.
    pub icon_button: Pixels,
    /// Size of an icon button inside a row.
    pub icon_button_sm: Pixels,
    /// Height of a single-line text or number field.
    pub field_height: Pixels,
    /// Height of the status bar.
    pub status_bar_height: Pixels,
    /// Height of a key cap.
    pub kbd_height: Pixels,
    /// Height of a chip.
    pub chip_height: Pixels,
    /// Height of a count badge.
    pub badge_height: Pixels,
    /// Height of the worktree strip, the row over the sidebar and the dock
    /// that says which worktree the window shows.
    pub strip_height: Pixels,
    /// Height of a worktree strip's items (its pills and icon buttons).
    pub strip_item: Pixels,
    /// The room between the worktree strip and the panels under it.
    pub strip_gap: Pixels,
    /// The widest a worktree strip pill's branch gets; a longer one ends in
    /// an ellipsis. Its other parts ("main worktree", its state) come on
    /// top.
    pub strip_pill_max: Pixels,
}

impl Metrics {
    /// The line box GPUI gives text at `size` when nothing sets a line
    /// height: 1.618 × the size, about 20 px at 12.5 px. A one-line box sized
    /// from a literal shorter than this cuts the text's descenders.
    pub fn line(size: Pixels) -> Pixels {
        let s: f32 = size.into();
        px((s * 1.618).ceil())
    }

    /// A tight line box for small one-line text (key caps, chips, badges,
    /// captions): 1.3 × the size, rounded, so the element fits inside any
    /// control it sits in.
    pub fn tight_line(size: Pixels) -> Pixels {
        let s: f32 = size.into();
        px((s * 1.3).round())
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            gap: px(8.),
            radius_panel: px(14.),
            radius_control: px(9.),
            radius_field: px(8.),
            radius_rail: px(11.),
            rail_width: px(44.),
            rail_button: px(36.),
            sidebar_width: px(250.),
            font_ui: crate::fonts::UI_FAMILY.into(),
            font_mono: crate::fonts::MONO_FAMILY.into(),
            text_md: px(13.),
            text_sm: px(12.5),
            text_xs: px(11.5),
            text_label: px(11.5),
            text_kbd: px(10.5),
            text_badge: px(10.),
            text_title: px(14.),
            header_height: px(38.),
            row_height: px(28.),
            row_height_lg: px(32.),
            menu_row_height: px(26.),
            row_pad_x: px(8.),
            tab_height: px(30.),
            control_height: px(30.),
            control_height_compact: px(24.),
            control_height_sm: px(22.),
            icon_button: px(30.),
            icon_button_sm: px(22.),
            field_height: px(30.),
            status_bar_height: px(20.),
            kbd_height: px(18.),
            chip_height: px(18.),
            badge_height: px(16.),
            strip_height: px(34.),
            strip_item: px(28.),
            strip_gap: px(6.),
            strip_pill_max: px(220.),
        }
    }
}

/// The active theme: the user's appearance choice, its resolved palette and metrics.
#[derive(Clone, Debug, PartialEq)]
pub struct Tokens {
    /// `System` (zen, following the OS), else the chosen theme's appearance.
    pub choice: Appearance,
    pub appearance: Appearance,
    pub palette: Palette,
    pub metrics: Metrics,
    /// The theme in use: its id and name, and its syntax colours.
    pub theme_id: SharedString,
    pub theme_name: SharedString,
    pub syntax: BTreeMap<String, Rgb>,
}

impl Tokens {
    /// The terminal colours for this appearance.
    pub fn terminal(&self) -> TerminalPalette {
        TerminalPalette::new(&self.palette, self.appearance)
    }

    pub fn new(choice: Appearance, resolved: Appearance) -> Self {
        let appearance = match resolved {
            Appearance::Light => Appearance::Light,
            Appearance::Dark | Appearance::System => Appearance::Dark,
        };
        let theme = Theme::zen(appearance);
        Self {
            choice,
            ..Self::for_theme(theme)
        }
    }

    /// The tokens of `theme`, chosen by the user (not following the OS).
    pub fn for_theme(theme: Theme) -> Self {
        let appearance = match theme.appearance {
            Appearance::Light => Appearance::Light,
            _ => Appearance::Dark,
        };
        Self {
            choice: appearance,
            appearance,
            palette: theme.palette,
            metrics: Metrics::default(),
            theme_id: theme.id,
            theme_name: theme.name,
            syntax: theme.syntax,
        }
    }

    /// Whether the user chose `System`: zen, following the OS.
    pub fn follows_system(&self) -> bool {
        self.choice == Appearance::System
    }
}

impl Global for Tokens {}

/// Read the active [`Tokens`] from any context.
pub trait ActiveTokens {
    fn tokens(&self) -> &Tokens;
}

impl ActiveTokens for App {
    fn tokens(&self) -> &Tokens {
        self.global::<Tokens>()
    }
}

/// Install the tokens for `choice` (resolved against `window` when it is `System`)
/// and map them onto gpui-component's theme so its widgets match.
pub fn apply(choice: Appearance, window: Option<&Window>, cx: &mut App) {
    let system = window
        .map(Window::appearance)
        .unwrap_or(WindowAppearance::Dark);
    install(Tokens::new(choice, choice.resolve(system)), cx);
}

/// Install `theme` (a shipped one or a user's) and map it onto
/// gpui-component's theme. Nothing happens if it is already in use.
pub fn apply_theme(theme: Theme, cx: &mut App) {
    install(Tokens::for_theme(theme), cx);
}

fn install(tokens: Tokens, cx: &mut App) {
    if cx.try_global::<Tokens>() == Some(&tokens) {
        return;
    }
    sync_component_theme(&tokens, cx);
    cx.set_global(tokens);
    cx.refresh_windows();
}

/// Re-resolve a `System` choice after the OS appearance changed, or for a
/// new window. A chosen theme stays.
pub fn on_system_appearance_changed(window: &mut Window, cx: &mut App) {
    if cx.tokens().follows_system() {
        apply(Appearance::System, Some(&*window), cx);
    }
}

fn sync_component_theme(tokens: &Tokens, cx: &mut App) {
    use gpui_kit::component::{Theme, ThemeMode};

    let mode = match tokens.appearance {
        Appearance::Light => ThemeMode::Light,
        _ => ThemeMode::Dark,
    };
    Theme::change(mode, None, cx);
    let p = &tokens.palette;
    let theme = Theme::global_mut(cx);
    theme.font_family = tokens.metrics.font_ui.clone();
    theme.mono_font_family = tokens.metrics.font_mono.clone();
    theme.radius = tokens.metrics.radius_control;
    theme.radius_lg = tokens.metrics.radius_panel;
    theme.background = p.panel.hsla();
    theme.foreground = p.text.hsla();
    theme.muted = p.surface.hsla();
    theme.muted_foreground = p.text_muted.hsla();
    theme.border = p.border.hsla();
    theme.primary = p.sage.hsla();
    theme.popover = p.surface.hsla();
    theme.popover_foreground = p.text.hsla();
    theme.secondary = p.surface.hsla();
    theme.secondary_foreground = p.text.hsla();
    theme.ring = p.blue.hsla();
    // Status colours: the diff body tints removed lines `danger` and added
    // ones `success` (board 4: rose and green at 12%).
    theme.danger = p.rose.hsla();
    theme.success = p.green.hsla();
    theme.warning = p.sand.hsla();
    theme.info = p.blue.hsla();
    if let Some(highlight) = highlight_theme(tokens) {
        theme.highlight_theme = std::sync::Arc::new(highlight);
    }
}

/// The code editor's colours: the editor surface and the tree-sitter syntax
/// classes, as on design board 2 (keywords lavender, types bolt, functions
/// blue, strings green, numbers peach, comments subtle italic).
fn highlight_theme(tokens: &Tokens) -> Option<gpui_kit::component::highlighter::HighlightTheme> {
    let p = &tokens.palette;
    let hex = |c: Rgb| format!("#{:06x}", c.0);
    let appearance = match tokens.appearance {
        Appearance::Light => "light",
        _ => "dark",
    };
    let syntax: serde_json::Map<String, serde_json::Value> = syntax_defaults(p)
        .map(|(name, color, style)| {
            let color = tokens.syntax.get(name).copied().or(color);
            let mut value = serde_json::Map::new();
            if let Some(c) = color {
                value.insert("color".into(), hex(c).into());
            }
            match style {
                FontStyle::Plain => {}
                FontStyle::Italic => {
                    value.insert("font_style".into(), "italic".into());
                }
                FontStyle::Bold => {
                    value.insert("font_weight".into(), 600.into());
                }
                FontStyle::Strong => {
                    value.insert("font_weight".into(), 700.into());
                }
            }
            (name.to_owned(), serde_json::Value::Object(value))
        })
        .collect();
    let value = serde_json::json!({
        "name": tokens.theme_name.as_ref(),
        "appearance": appearance,
        "style": {
            "editor.background": hex(p.panel),
            "editor.foreground": hex(p.text),
            "editor.active_line.background": format!("#{:06x}80", p.surface.0),
            "editor.line_number": hex(p.text_subtle),
            "editor.active_line_number": hex(p.text_muted),
            "editor.invisible": format!("#{:06x}66", p.text_subtle.0),
            "syntax": syntax,
        }
    });
    serde_json::from_value(value)
        .inspect_err(|e| eprintln!("coqo-ui: invalid editor highlight theme: {e}"))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AA: f64 = 4.5;

    fn failing(palette: &Palette) -> Vec<String> {
        palette
            .text_pairs()
            .into_iter()
            .filter_map(|(fg_name, fg, bg_name, bg)| {
                let ratio = fg.contrast(bg);
                (ratio < AA).then(|| format!("{fg_name} on {bg_name}: {ratio:.2}:1"))
            })
            .collect()
    }

    #[test]
    fn dark_text_meets_wcag_aa() {
        assert_eq!(failing(&Palette::DARK), Vec::<String>::new());
    }

    #[test]
    fn light_text_meets_wcag_aa() {
        assert_eq!(failing(&Palette::LIGHT), Vec::<String>::new());
    }

    #[test]
    fn contrast_matches_known_values() {
        assert!((Rgb(0x000000).contrast(Rgb(0xFFFFFF)) - 21.0).abs() < 1e-9);
        assert!((Rgb(0x777777).contrast(Rgb(0xFFFFFF)) - 4.48).abs() < 0.01);
        assert_eq!(Rgb(0x123456).contrast(Rgb(0x123456)), 1.0);
    }

    #[test]
    fn highlight_theme_parses_for_both_appearances() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let tokens = Tokens::new(appearance, appearance);
            let theme = highlight_theme(&tokens).expect("a valid highlight theme");
            let keyword = theme.style.syntax.keyword.expect("a keyword style");
            let style: gpui_kit::HighlightStyle = keyword.into();
            assert_eq!(style.color, Some(tokens.palette.lavender.hsla()));
            assert_eq!(
                theme.style.editor_background,
                Some(tokens.palette.panel.hsla())
            );
        }
    }

    /// A fixture file, its language, and `(token, palette colour)` pairs.
    type HighlightFixture = (
        &'static str,
        &'static str,
        &'static [(&'static str, &'static str)],
    );

    /// The highlight fixture of each bundled language (`coqo-syntax`'s golden
    /// fixtures) and tokens in it with the palette colour they must get.
    const HIGHLIGHT_FIXTURES: &[HighlightFixture] = &[
        (
            "sample.rs",
            "rust",
            &[
                ("pub mod", "lavender"),
                ("Circle", "bolt"),
                ("\"coqo\"", "green"),
                ("//! A small", "text_subtle"),
            ],
        ),
        (
            "sample.ts",
            "typescript",
            &[
                ("interface", "lavender"),
                ("Shape", "bolt"),
                ("\"fs\"", "green"),
            ],
        ),
        (
            "sample.tsx",
            "tsx",
            &[("return", "lavender"), ("\"card\"", "green")],
        ),
        (
            "sample.js",
            "javascript",
            &[("class", "lavender"), ("\"path\"", "green")],
        ),
        (
            "Sample.java",
            "java",
            &[("public class", "lavender"), ("\"Hello \"", "green")],
        ),
        (
            "Sample.kt",
            "kotlin",
            &[("interface", "lavender"), ("\"hi\"", "green")],
        ),
        (
            "sample.go",
            "go",
            &[("func", "lavender"), ("\"hello\"", "green")],
        ),
        (
            "sample.py",
            "python",
            &[
                ("class Shape", "lavender"),
                ("\"shape\"", "green"),
                ("\"\"\"A sample", "green"),
            ],
        ),
        (
            "sample.php",
            "php",
            &[("class", "lavender"), ("/**", "text_subtle")],
        ),
        (
            "sample.json",
            "json",
            &[("\"coqo\"", "green"), ("true", "peach")],
        ),
        (
            "sample.toml",
            "toml",
            &[("\"coqo\"", "green"), ("# A Cargo", "text_subtle")],
        ),
        (
            "sample.md",
            "markdown",
            &[
                ("# Coqo", "lavender"),
                ("Coqo", "blue"),
                ("- clone", "sand"),
            ],
        ),
        ("sample.yaml", "yaml", &[("# CI", "text_subtle")]),
        (
            "sample.html",
            "html",
            &[("head", "lavender"), ("en\"", "green"), ("log(", "blue")],
        ),
        (
            "sample.css",
            "css",
            &[("/* Zen", "text_subtle"), ("600", "peach")],
        ),
        (
            "pom.xml",
            "xml",
            &[
                ("<!-- A Maven", "text_subtle"),
                ("<project", "text_muted"),
                ("modelVersion", "lavender"),
            ],
        ),
    ];

    fn palette_name(p: &Palette, color: gpui_kit::Hsla) -> &'static str {
        let named = [
            ("text", p.text),
            ("text_muted", p.text_muted),
            ("text_subtle", p.text_subtle),
            ("lavender", p.lavender),
            ("bolt", p.bolt),
            ("blue", p.blue),
            ("green", p.green),
            ("peach", p.peach),
            ("sand", p.sand),
        ];
        named
            .into_iter()
            .find(|(_, c)| c.hsla() == color)
            .map_or("?", |(n, _)| n)
    }

    #[test]
    fn every_bundled_language_highlights_its_fixture() {
        use gpui_kit::component::Rope;
        use gpui_kit::component::highlighter::SyntaxHighlighter;

        crate::editor::register_languages();
        let tokens = Tokens::new(Appearance::Dark, Appearance::Dark);
        let theme = highlight_theme(&tokens).unwrap();
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../syntax/tests/fixtures");
        for lang in coqo_syntax::languages() {
            assert!(
                HIGHLIGHT_FIXTURES.iter().any(|&(_, id, _)| id == lang.id()),
                "{} has no highlight fixture",
                lang.id()
            );
        }
        for &(file, language, expected) in HIGHLIGHT_FIXTURES {
            let text = std::fs::read_to_string(format!("{fixtures}/{file}")).unwrap();
            assert_eq!(crate::editor::language_for_path(file), Some(language));
            let mut highlighter = SyntaxHighlighter::new(language);
            assert_eq!(highlighter.language().as_ref(), language, "{file}");
            highlighter.update(None, &Rope::from(text.as_str()), None);
            let styles = highlighter.styles(&(0..text.len()), &theme);
            let color_at = |offset: usize| {
                styles
                    .iter()
                    .find(|(r, s)| r.contains(&offset) && s.color.is_some())
                    .and_then(|(_, s)| s.color)
                    .map_or("none", |c| palette_name(&tokens.palette, c))
            };
            let dump = || {
                styles
                    .iter()
                    .filter_map(|(r, s)| {
                        let c = s.color?;
                        Some(format!(
                            "{:?}={}",
                            &text[r.clone()],
                            palette_name(&tokens.palette, c)
                        ))
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            for &(token, color) in expected {
                let at = text
                    .find(token)
                    .unwrap_or_else(|| panic!("{token} not in {file}"));
                assert_eq!(color_at(at), color, "{token:?} in {file}: {}", dump());
            }
        }
    }

    #[test]
    fn every_palette_field_has_a_token_name() {
        let fields = format!("{:?}", Palette::DARK).matches(": Rgb(").count();
        assert_eq!(Palette::TOKENS.len(), fields);
        let mut p = Palette::DARK;
        for (i, name) in Palette::TOKENS.iter().enumerate() {
            assert!(p.set(name, Rgb(i as u32)), "{name}");
        }
        for (i, name) in Palette::TOKENS.iter().enumerate() {
            assert_eq!(p.get(name), Some(Rgb(i as u32)), "{name}");
        }
        assert_eq!(p.get("nope"), None);
        assert!(!p.set("nope", Rgb(0)));
    }

    #[test]
    fn colours_parse_and_print_as_hex() {
        assert_eq!(Rgb::parse("#1c1D21"), Some(Rgb(0x1C1D21)));
        assert_eq!(Rgb::parse("1C1D21"), Some(Rgb(0x1C1D21)));
        assert_eq!(Rgb::parse(" #abc "), Some(Rgb(0xAABBCC)));
        for bad in ["", "#12345", "#1234567", "#GGGGGG", "+12345", "#-12345"] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
        assert_eq!(Rgb(0x0A0B0C).hex(), "#0A0B0C");
    }

    #[test]
    fn a_theme_s_syntax_colours_override_the_palette_s() {
        let mut theme = Theme::zen(Appearance::Dark);
        theme.syntax.insert("keyword".into(), Rgb(0x112233));
        theme.palette.green = Rgb(0x445566);
        assert_eq!(theme.syntax_color("keyword"), Some(Rgb(0x112233)));
        assert_eq!(theme.syntax_color("string"), Some(Rgb(0x445566)));
        assert_eq!(theme.syntax_color("emphasis"), None);
        let tokens = Tokens::for_theme(theme);
        assert_eq!(tokens.choice, Appearance::Dark);
        assert!(!tokens.follows_system());
        let highlight = highlight_theme(&tokens).unwrap();
        let style: gpui_kit::HighlightStyle = highlight.style.syntax.keyword.unwrap().into();
        assert_eq!(style.color, Some(Rgb(0x112233).hsla()));
        let style: gpui_kit::HighlightStyle = highlight.style.syntax.string.unwrap().into();
        assert_eq!(style.color, Some(Rgb(0x445566).hsla()));
        assert!(syntax_classes().contains(&"comment.doc"));
    }

    #[test]
    fn system_resolves_against_the_window() {
        assert_eq!(
            Appearance::System.resolve(WindowAppearance::VibrantLight),
            Appearance::Light
        );
        assert_eq!(
            Appearance::System.resolve(WindowAppearance::Dark),
            Appearance::Dark
        );
        assert_eq!(
            Appearance::Light.resolve(WindowAppearance::Dark),
            Appearance::Light
        );
    }

    #[test]
    fn terminal_colours_come_from_the_palette_and_stay_readable() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let t = Tokens::new(appearance, appearance).terminal();
            assert_eq!(
                t.background,
                Tokens::new(appearance, appearance).palette.panel
            );
            // Red to cyan, plain and bright, are readable on the background.
            for i in (1..=6).chain(9..=14) {
                let ratio = t.ansi[i].contrast(t.background);
                assert!(ratio >= 4.5, "{appearance:?} ansi {i}: {ratio:.2}:1");
            }
            assert!(t.ansi[0].contrast(t.ansi[7]) > 1.5);
        }
        let t = Tokens::new(Appearance::Dark, Appearance::Dark).terminal();
        assert_eq!(t.indexed(16), Rgb(0x000000));
        assert_eq!(t.indexed(196), Rgb(0xFF0000));
        assert_eq!(t.indexed(231), Rgb(0xFFFFFF));
        assert_eq!(t.indexed(232), Rgb(0x080808));
        assert_eq!(t.indexed(255), Rgb(0xEEEEEE));
        assert_eq!(Rgb(0x000000).mix(Rgb(0xFFFFFF), 0.5), Rgb(0x808080));
    }

    #[test]
    fn tokens_pick_the_palette_for_the_resolved_appearance() {
        let t = Tokens::new(Appearance::System, Appearance::Light);
        assert_eq!(t.choice, Appearance::System);
        assert_eq!(t.appearance, Appearance::Light);
        assert_eq!(t.palette, Palette::LIGHT);
        assert_eq!(
            Tokens::new(Appearance::Dark, Appearance::Dark).palette,
            Palette::DARK
        );
    }
}
