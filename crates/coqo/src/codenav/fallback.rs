// SPDX-License-Identifier: Apache-2.0

//! Navigation without a language server (#451, #205, #301).
//!
//! When the file's server is not running (the ⚡ bolt is off, or the server
//! is missing), [`Navigator`](super::Navigator) asks the window's
//! [`ApproximateNav`] instead: by default [`SymbolIndex`], the daemon's
//! tree-sitter symbol index (#301, `symbols/definitionAt` and
//! `symbols/referencesAt`), which answers definitions and references by
//! name, scope and imports inside the workspace. Its answers are shown
//! labelled "approximate". It knows nothing of types: type definitions and
//! implementations get only the "intellisense is off" notice.
//!
//! The index counts columns in characters, the language servers in UTF-8
//! bytes: the origin's line and the targets' lines convert between them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use coqo_protocol::methods::{
    editor::Position,
    lsp::{Location, Pos, Target, TextRange},
    symbols as symm,
    workspace::RootId,
};
use coqo_ui::gpui::{App, AppContext as _, Global, Task};

use super::{NavKind, Origin};
use crate::{daemon::Daemon, workspace::Workspaces};

/// An approximate answer to a navigation request.
pub trait ApproximateNav: 'static {
    /// The locations for `kind` at `origin`; `None` when this source cannot
    /// answer that kind at all (type definitions, implementations).
    fn locate(&self, kind: NavKind, origin: &Origin, cx: &mut App) -> Task<Option<Vec<Location>>>;
}

/// The daemon's symbol index (#301).
#[derive(Debug, Default)]
pub struct SymbolIndex;

impl ApproximateNav for SymbolIndex {
    fn locate(&self, kind: NavKind, origin: &Origin, cx: &mut App) -> Task<Option<Vec<Location>>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Task::ready(None);
        };
        let at = symm::PositionParams {
            workspace: origin.workspace.clone(),
            root: origin.root,
            path: origin.path.clone(),
            position: Position {
                line: origin.at.line,
                character: chars_before(&origin.line, origin.at.col as usize),
            },
        };
        // (root, path, character range) of each answer.
        type Found = Vec<(RootId, String, coqo_protocol::methods::editor::Range)>;
        let request: std::pin::Pin<Box<dyn Future<Output = Option<Found>> + Send>> = match kind {
            NavKind::Definition | NavKind::Declaration => {
                let request = daemon.read(cx).request::<symm::DefinitionAt>(at);
                Box::pin(async move {
                    let result = request.await.ok()?;
                    Some(
                        result
                            .definitions
                            .into_iter()
                            .map(|d| (d.root, d.path, d.range))
                            .collect(),
                    )
                })
            }
            NavKind::References => {
                let request = daemon
                    .read(cx)
                    .request::<symm::ReferencesAt>(symm::ReferencesParams { at, limit: None });
                Box::pin(async move {
                    let result = request.await.ok()?;
                    Some(
                        result
                            .references
                            .into_iter()
                            .map(|r| (r.root, r.path, r.range))
                            .collect(),
                    )
                })
            }
            NavKind::TypeDefinition | NavKind::Implementation => return Task::ready(None),
        };
        let roots: HashMap<RootId, PathBuf> = Workspaces::global(cx)
            .and_then(|w| {
                w.read(cx)
                    .current()
                    .filter(|c| c.id == origin.workspace)
                    .map(|c| {
                        c.roots
                            .iter()
                            .map(|r| (r.id, PathBuf::from(&r.path)))
                            .collect()
                    })
            })
            .unwrap_or_default();
        cx.background_spawn(async move {
            let found = request.await?;
            let mut files: HashMap<(RootId, String), Vec<String>> = HashMap::new();
            let locations = found
                .into_iter()
                .map(|(root, path, range)| {
                    let lines = files.entry((root, path.clone())).or_insert_with(|| {
                        roots
                            .get(&root)
                            .map(|base| path.split('/').fold(base.clone(), |p, c| p.join(c)))
                            .and_then(|f| std::fs::read_to_string(f).ok())
                            .map(|t| t.lines().map(str::to_owned).collect())
                            .unwrap_or_default()
                    });
                    let pos = |p: Position| {
                        let line = lines.get(p.line as usize).map_or("", String::as_str);
                        Pos::new(p.line, bytes_before(line, p.character) as u32)
                    };
                    Location {
                        target: Target::Workspace { root, path },
                        uri: String::new(),
                        range: TextRange::new(pos(range.start), pos(range.end)),
                        selection: None,
                        origin: None,
                        server: "index".into(),
                    }
                })
                .collect();
            Some(locations)
        })
    }
}

/// How many characters come before UTF-8 column `col` of `line`.
pub fn chars_before(line: &str, col: usize) -> u32 {
    let mut col = col.min(line.len());
    while !line.is_char_boundary(col) {
        col -= 1;
    }
    line[..col].chars().count() as u32
}

/// The UTF-8 column of character `character` of `line`.
pub fn bytes_before(line: &str, character: u32) -> usize {
    line.char_indices()
        .nth(character as usize)
        .map_or(line.len(), |(i, _)| i)
}

struct Fallback(Rc<dyn ApproximateNav>);

impl Global for Fallback {}

/// Answer requests without a server with `source` from now on.
#[cfg_attr(not(test), allow(dead_code))]
pub fn set_fallback(source: Rc<dyn ApproximateNav>, cx: &mut App) {
    cx.set_global(Fallback(source));
}

/// The source in use.
pub fn fallback(cx: &App) -> Rc<dyn ApproximateNav> {
    cx.try_global::<Fallback>()
        .map(|f| f.0.clone())
        .unwrap_or_else(|| Rc::new(SymbolIndex))
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn columns_convert_between_characters_and_bytes() {
        let line = "val größe = total";
        let col = line.find("total").unwrap();
        let chars = chars_before(line, col);
        assert_eq!(chars, 12);
        assert_eq!(bytes_before(line, chars), col);
        assert_eq!(bytes_before(line, 99), line.len());
    }
}
