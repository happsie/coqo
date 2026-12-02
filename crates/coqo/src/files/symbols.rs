// SPDX-License-Identifier: Apache-2.0

//! Workspace symbol search (issue #301): the palette's `@` mode, and a
//! section of the mixed list.
//!
//! The daemon does the searching (`symbols/search`, ADR 0043): it keeps an
//! index of the definitions in the workspace's code files, follows the
//! watcher and the open buffers' unsaved text, and answers with the best
//! fuzzy matches. Each row leads with the kind's icon, then the name with
//! the matched characters lit, then its container and file ("in
//! CheckoutService · src/shop/CheckoutService.java"). Choosing one opens the
//! file at the symbol's name. With a language server on (the ⚡ bolt), its
//! `workspace/symbol` results come merged into the same list.

use std::{cell::RefCell, rc::Rc};

use coqo_protocol::methods::{
    symbols::{self as sm, SearchParams, SymbolMatch},
    syntax::SymbolKind,
    workspace::RootId,
};
use coqo_ui::{
    gpui::{App, SharedString, Task, Window},
    widgets::Icon,
};

use super::finder::open_file;
use crate::{
    commands::{PaletteItem, PaletteProvider, PaletteScope, palette},
    daemon::Daemon,
    workspace::Workspaces,
};

/// The palette prefix of the symbol mode.
pub const PALETTE_PREFIX: &str = "@";
/// How many symbols a query lists.
const LIMIT: u32 = 60;
/// While the daemon is still building the index, ask again this many
/// times, as the finder does. No pause between asks: the daemon holds each
/// `symbols/search` for up to two seconds while the index is built, and
/// answers as soon as it is. (A timer here runs on the UI's clock, which a
/// test's executor moves only while it blocks, so in a test the search
/// could wait forever: #651.)
const INDEXING_RETRIES: usize = 40;

/// Register the symbol mode. Called by [`super::init`].
pub fn init(cx: &mut App) {
    palette::register_provider(cx, Rc::new(SymbolsProvider::default()));
}

/// The icon of a symbol kind.
pub fn kind_icon(kind: SymbolKind) -> Icon {
    match kind {
        SymbolKind::Class
        | SymbolKind::Struct
        | SymbolKind::Enum
        | SymbolKind::Impl
        | SymbolKind::Element => Icon::Box,
        SymbolKind::Interface | SymbolKind::Trait | SymbolKind::TypeAlias => Icon::Type,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor | SymbolKind::Macro => {
            Icon::SquareFunction
        }
        SymbolKind::Module | SymbolKind::Table => Icon::Braces,
        SymbolKind::EnumMember
        | SymbolKind::Field
        | SymbolKind::Constant
        | SymbolKind::Variable
        | SymbolKind::Key => Icon::Variable,
        SymbolKind::Heading | SymbolKind::Rule => Icon::FileText,
    }
}

/// The item id of a symbol: root, 1-based line and column, and path.
fn item_id(s: &SymbolMatch) -> SharedString {
    format!(
        "{}\u{1f}{}\u{1f}{}\u{1f}{}",
        s.root.0,
        s.range.start.line + 1,
        s.range.start.character + 1,
        s.path
    )
    .into()
}

/// What [`item_id`] encoded.
fn parse_item_id(id: &str) -> Option<(RootId, u32, u32, String)> {
    let mut parts = id.splitn(4, '\u{1f}');
    let root = RootId(parts.next()?.parse().ok()?);
    let line = parts.next()?.parse().ok().filter(|&l| l > 0)?;
    let column = parts.next()?.parse().ok().filter(|&c| c > 0)?;
    Some((root, line, column, parts.next()?.to_owned()))
}

/// A palette row for `s`; `roots` names the roots of a multi-root
/// workspace.
fn row(s: &SymbolMatch, roots: &[(RootId, SharedString)]) -> PaletteItem {
    let mut item = PaletteItem::new(item_id(s), s.name.clone());
    item.highlights = s.positions.iter().map(|&p| p as usize).collect();
    item.icon = Some(kind_icon(s.kind));
    let file = match roots.iter().find(|(id, _)| *id == s.root) {
        Some((_, root)) => format!("{root} · {}", s.path),
        None => s.path.clone(),
    };
    item.detail = Some(if s.container.is_empty() {
        file.into()
    } else {
        format!("in {} · {file}", s.container.join(".")).into()
    });
    item
}

/// The root names to show before paths, in a multi-root workspace.
fn root_names(scope: &PaletteScope, cx: &App) -> Vec<(RootId, SharedString)> {
    let Some(info) = Workspaces::for_handle(scope.window, cx)
        .and_then(|w| w.read(cx).current().cloned())
        .filter(|info| Some(&info.id) == scope.workspace.as_ref())
    else {
        return Vec::new();
    };
    if info.roots.len() < 2 {
        return Vec::new();
    }
    info.roots
        .into_iter()
        .map(|r| (r.id, r.name.into()))
        .collect()
}

/// The symbol mode. See the module docs.
#[derive(Debug, Default)]
pub struct SymbolsProvider {
    /// What the list says when it's empty, for the last search.
    empty: RefCell<SharedString>,
}

impl PaletteProvider for SymbolsProvider {
    fn prefix(&self) -> &'static str {
        PALETTE_PREFIX
    }

    fn label(&self) -> SharedString {
        "Symbols".into()
    }

    fn order(&self) -> u8 {
        20
    }

    fn placeholder(&self) -> SharedString {
        "Search symbols by name".into()
    }

    fn empty_text(&self) -> SharedString {
        let empty = self.empty.borrow();
        if empty.is_empty() {
            "No symbol matches".into()
        } else {
            empty.clone()
        }
    }

    fn search(&self, query: &str, scope: &PaletteScope, cx: &mut App) -> Task<Vec<PaletteItem>> {
        let (Some(workspace), Some(daemon)) = (scope.workspace.clone(), Daemon::global(cx)) else {
            *self.empty.borrow_mut() = "Open a folder to search its symbols".into();
            return Task::ready(Vec::new());
        };
        if query.is_empty() {
            *self.empty.borrow_mut() = "Type a symbol's name".into();
            return Task::ready(Vec::new());
        }
        *self.empty.borrow_mut() = "No symbol matches".into();
        let roots = root_names(scope, cx);
        let params = SearchParams {
            workspace,
            query: query.to_owned(),
            kinds: None,
            path: None,
            limit: Some(LIMIT),
        };
        cx.spawn(async move |cx| {
            let mut found = Vec::new();
            for attempt in 0..=INDEXING_RETRIES {
                let call = cx.update(|cx| daemon.read(cx).request::<sm::Search>(params.clone()));
                match call.await {
                    Ok(result) => {
                        found = result.symbols;
                        if !result.indexing || attempt == INDEXING_RETRIES {
                            break;
                        }
                    }
                    Err(e) => {
                        eprintln!("coqo: symbols/search failed: {e}");
                        break;
                    }
                }
            }
            found.iter().map(|s| row(s, &roots)).collect()
        })
    }

    fn confirm(&self, item: &PaletteItem, scope: &PaletteScope, window: &mut Window, cx: &mut App) {
        self.open(item, scope, false, window, cx);
    }

    fn confirm_secondary(
        &self,
        item: &PaletteItem,
        scope: &PaletteScope,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.open(item, scope, true, window, cx);
    }
}

impl SymbolsProvider {
    fn open(
        &self,
        item: &PaletteItem,
        scope: &PaletteScope,
        split: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (Some(workspace), Some(dock)) = (scope.workspace.as_ref(), scope.dock.upgrade()) else {
            return;
        };
        let Some((root, line, column, path)) = parse_item_id(&item.id) else {
            return;
        };
        open_file(
            &dock,
            workspace,
            root,
            &path,
            Some(line),
            Some(column),
            split,
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::{
        editor::{Position, Range},
        symbols::SymbolSource,
    };

    use super::*;

    fn symbol(container: &[&str]) -> SymbolMatch {
        SymbolMatch {
            name: "placeOrder".into(),
            kind: SymbolKind::Method,
            container: container.iter().map(|c| (*c).to_owned()).collect(),
            root: RootId(2),
            path: "src/shop/CheckoutService.java".into(),
            language: "java".into(),
            range: Range::new(Position::new(9, 16), Position::new(9, 26)),
            start_line: 9,
            end_line: 12,
            score: 100,
            positions: vec![0, 1, 5],
            source: SymbolSource::Index,
        }
    }

    #[test]
    fn rows_show_kind_name_container_and_file() {
        let r = row(&symbol(&["CheckoutService"]), &[]);
        assert_eq!(r.title, "placeOrder");
        assert_eq!(r.icon, Some(Icon::SquareFunction));
        assert_eq!(r.highlights, [0, 1, 5]);
        assert_eq!(
            r.detail.as_deref(),
            Some("in CheckoutService · src/shop/CheckoutService.java")
        );
        assert_eq!(
            parse_item_id(&r.id),
            Some((RootId(2), 10, 17, "src/shop/CheckoutService.java".into()))
        );
        let roots = [(RootId(1), "api".into()), (RootId(2), "web".into())];
        let r = row(&symbol(&[]), &roots);
        assert_eq!(
            r.detail.as_deref(),
            Some("web · src/shop/CheckoutService.java")
        );
        let r = row(&symbol(&["shop", "Outer", "Inner"]), &[]);
        assert!(r.detail.unwrap().starts_with("in shop.Outer.Inner · "));
    }
}
