// SPDX-License-Identifier: Apache-2.0

//! Coqo's asset source: the icons `coqo-ui` uses (Lucide, ISC licence, see
//! `assets/icons/LICENSE-LUCIDE.txt`), falling back to gpui-kit's default bundle
//! for the icons its own widgets draw.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*
        ];
    };
}

icons!(
    "search",
    "zap",
    "bell",
    "settings",
    "plus",
    "message-circle",
    "columns-2",
    "git-branch",
    "folder",
    "sliders-horizontal",
    "x",
    "rows-2",
    "sparkles",
    "circle-alert",
    "chevron-right",
    "chevron-left",
    "chevron-down",
    "file",
    "file-text",
    "file-code",
    "image",
    "folder-open",
    "rotate-cw",
    "check",
    "circle",
    "circle-dot",
    "loader-circle",
    "square",
    "play",
    "file-pen",
    "terminal",
    "brain",
    "globe",
    "trash",
    "eye",
    "shield-alert",
    "wrench",
    "arrow-right-left",
    "circle-x",
    "log-in",
    "arrow-up",
    "arrow-down",
    "refresh-cw",
    "layout-grid",
    "history",
    "undo-2",
    "lock",
    "pin",
    "list-tree",
    "list-end",
    "git-pull-request",
    "box",
    "square-function",
    "braces",
    "variable",
    "type",
    "files",
    "house",
    // A project's icon on the rail (#1150), with some of the above.
    "rocket",
    "star",
    "heart",
    "flame",
    "leaf",
    "coffee",
    "book-open",
    "database",
    "server",
    "cpu",
    "cloud",
    "code-xml",
    "bug",
    "flask-conical",
    "gamepad-2",
    "music",
    "camera",
    "palette",
    "puzzle",
    "shopping-cart",
    "smartphone",
    "graduation-cap",
    "briefcase",
    "anchor",
    // Coqo's own filled shapes (not Lucide): the question marker in the
    // gutter and the caret of a popover anchored to code.
    "marker-diamond",
    "caret-up",
    "caret-down",
    // Coqo's logo mark (assets/brand/) in two layers that take theme
    // colours: the ring and the sign-off dot. See widgets::logo_mark.
    "coqo-mark-ring",
    "coqo-mark-dot",
);

/// Serves Coqo's bundled icons, then gpui-kit's defaults.
#[derive(Clone, Copy, Debug, Default)]
pub struct CoqoAssets;

impl AssetSource for CoqoAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = ICONS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        for (p, _) in ICONS {
            if p.starts_with(path) && !paths.iter().any(|existing| existing == p) {
                paths.push((*p).into());
            }
        }
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::Icon;

    #[test]
    fn every_icon_is_bundled() {
        for icon in Icon::ALL {
            let bytes = CoqoAssets
                .load(icon.path())
                .unwrap_or_else(|e| panic!("{icon:?}: {e}"))
                .unwrap_or_else(|| panic!("{icon:?}: missing"));
            assert!(bytes.starts_with(b"<svg"), "{icon:?} is not an SVG");
        }
        let loader = CoqoAssets
            .load(crate::widgets::LOADER_PATH)
            .unwrap()
            .unwrap();
        assert!(
            loader.starts_with(b"<svg"),
            "the spinner's loader is not an SVG"
        );
    }

    #[test]
    fn the_logo_layers_match_the_brand_master() {
        // The in-app mark is the master mark split in two; keep them in step.
        let master = include_str!("../../../assets/brand/coqo-mark.svg");
        for (layer, shape) in [
            (
                "icons/coqo-mark-ring.svg",
                r#"d="M80 50A30 30 0 1 1 50 20" fill="none" stroke="currentColor" stroke-width="14""#,
            ),
            (
                "icons/coqo-mark-dot.svg",
                r#"cx="71.21" cy="28.79" r="8.5""#,
            ),
        ] {
            let bytes = CoqoAssets.load(layer).unwrap().unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            assert!(svg.contains(shape), "{layer} lost {shape}");
        }
        assert!(master.contains(r#"d="M80 50A30 30 0 1 1 50 20""#));
        assert!(master.contains(r#"stroke-width="14""#));
        assert!(master.contains(r#"cx="71.21" cy="28.79" r="8.5""#));
    }

    #[test]
    fn falls_back_to_the_component_bundle() {
        // gpui-component's own widgets draw this one.
        assert!(CoqoAssets.load("icons/check.svg").unwrap().is_some());
    }
}
