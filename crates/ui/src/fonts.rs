// SPDX-License-Identifier: Apache-2.0

//! Bundled fonts: Inter for UI, JetBrains Mono for code (both under the SIL
//! Open Font License 1.1) and Symbols Nerd Font Mono (MIT) for the terminal's
//! Powerline and icon glyphs. The licence texts sit next to the files in
//! `assets/fonts/`.

use std::borrow::Cow;

use gpui_kit::App;

pub const UI_FAMILY: &str = "Inter";
pub const MONO_FAMILY: &str = "JetBrains Mono";
/// Private-use icons (Powerline, Font Awesome, Devicons, ...), one cell wide.
pub const SYMBOLS_FAMILY: &str = "Symbols Nerd Font Mono";

const FONTS: [&[u8]; 10] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
    include_bytes!("../assets/fonts/SymbolsNerdFontMono-Regular.ttf"),
];

/// Make the bundled fonts available to GPUI's text system.
pub fn register(cx: &mut App) {
    let fonts = FONTS.iter().map(|bytes| Cow::Borrowed(*bytes)).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        // Not fatal: GPUI falls back to system fonts.
        eprintln!("coqo-ui: failed to load bundled fonts: {err:#}");
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TextSystem, font};

    use super::*;

    /// The platform's real text system (cosmic-text on Linux, Core Text on
    /// macOS), with the bundled fonts added.
    ///
    /// On macOS it is built on its own: `MacPlatform::new` panics unless it
    /// runs on the process's main thread, and libtest runs every test on a
    /// worker thread. Core Text itself is fine on any thread (#792).
    fn text_system() -> TextSystem {
        #[cfg(target_os = "macos")]
        let platform_text = std::sync::Arc::new(gpui_apple::AppleTextSystem::new());
        #[cfg(not(target_os = "macos"))]
        let platform_text = gpui_kit::platform::current_platform(true).text_system();
        let system = TextSystem::new(platform_text);
        let fonts = FONTS.iter().map(|bytes| Cow::Borrowed(*bytes)).collect();
        system.add_fonts(fonts).expect("bundled fonts load");
        system
    }

    /// Each bundled family resolves to itself, not to a fallback. On Linux
    /// GPUI refuses a face without an `m` glyph as a primary font, which is
    /// why the icon-only symbols font carries a blank one
    /// (`scripts/fonts/add-primary-glyphs.py`); without it every Nerd Font
    /// icon in the terminal was a missing glyph.
    #[test]
    fn bundled_families_resolve_to_themselves() {
        let system = text_system();
        for family in [UI_FAMILY, MONO_FAMILY, SYMBOLS_FAMILY] {
            let id = system.resolve_font(&font(family));
            let resolved = system.get_font_for_id(id).expect("resolved font");
            assert_eq!(resolved.family.as_ref(), family);
        }
    }

    /// The symbols font draws the icons starship and friends print: Nerd
    /// Font private-use code points, including the supplementary plane.
    #[test]
    fn symbols_font_has_the_prompt_icons() {
        let system = text_system();
        let id = system.resolve_font(&font(SYMBOLS_FAMILY));
        // Powerline arrow, Rust, git branch, Fedora (Material Design).
        for ch in ['\u{E0B0}', '\u{E7A8}', '\u{F418}', '\u{F08DB}'] {
            let advance = system.advance(id, gpui_kit::px(10.), ch);
            assert!(advance.is_ok(), "no glyph for U+{:04X}", u32::from(ch));
        }
    }
}
