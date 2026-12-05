// SPDX-License-Identifier: Apache-2.0

//! Ctrl/Cmd+click navigation (#451).
//!
//! gpui-base's editor underlines the word under the pointer while the
//! platform's secondary modifier is held, and follows it on a click, when it
//! has a `DefinitionProvider`. Coqo's provider answers at once, from the
//! text alone: every identifier is a link to itself (no language server
//! request while the pointer moves). A click then reaches the
//! `show_document` hook, which Coqo takes over: the editor emits
//! [`NavigateRequested`] with the clicked offset, and the owner asks the
//! language servers then (request on click, PLAN §7.1).

use std::rc::Rc;

use gpui_kit::component::input::{DefinitionProvider, EditorState};
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{App, Context, Entity, Task, WeakEntity, Window};

use super::CodeEditor;

/// The scheme of the links the provider makes; their path is the offset.
const SCHEME: &str = "coqo-nav";

/// Ctrl/Cmd+click (or the editor's own Go to Definition) at `offset`, a
/// UTF-8 byte offset of the text: the owner navigates from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavigateRequested {
    pub offset: usize,
}

/// Whether `c` can be part of a symbol's name.
fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier around `offset` in `text`, as a byte range.
pub fn word_at(text: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    let offset = offset.min(text.len());
    if !text.is_char_boundary(offset) {
        return None;
    }
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident(*c))
        .last()
        .map_or(offset, |(i, _)| i);
    let end = text[offset..]
        .char_indices()
        .find(|(_, c)| !is_ident(*c))
        .map_or(text.len(), |(i, _)| offset + i);
    (start < end && !text[start..end].starts_with(|c: char| c.is_ascii_digit()))
        .then_some(start..end)
}

/// Every identifier links to its own offset.
struct WordLinks;

impl DefinitionProvider for WordLinks {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        // Only the line: the provider runs on every pointer move.
        let offset = offset.min(text.len());
        let row = text.offset_to_point(offset).row;
        let start = text.line_start_offset(row);
        let line_text = text.slice_line(row).to_string();
        // The link's offset is on the word: one just past its last letter
        // (the pointer on that letter's right half, #964) asks about the
        // word, not the `(` after it.
        let links = word_at(&line_text, offset - start)
            .map(|word| offset.clamp(start + word.start, start + word.end - 1))
            .and_then(|at| format!("{SCHEME}:/{at}").parse::<lsp_types::Uri>().ok())
            .map(|uri| lsp_types::LocationLink {
                origin_selection_range: None,
                target_uri: uri,
                target_range: lsp_types::Range::default(),
                target_selection_range: lsp_types::Range::default(),
            })
            .into_iter()
            .collect();
        Task::ready(Ok(links))
    }
}

/// The offset a provider's link carries.
fn offset_of(uri: &lsp_types::Uri) -> Option<usize> {
    let s = uri.as_str();
    s.strip_prefix(SCHEME)?.strip_prefix(":/")?.parse().ok()
}

/// Install (or remove) the provider and the click hook on `state`.
pub(super) fn install(
    state: &Entity<EditorState>,
    editor: WeakEntity<CodeEditor>,
    on: bool,
    cx: &mut Context<CodeEditor>,
) {
    state.update(cx, |state, _| {
        let lsp = state.lsp_mut();
        if !on {
            lsp.definition_provider = None;
            lsp.show_document = None;
            return;
        }
        lsp.definition_provider = Some(Rc::new(WordLinks));
        lsp.show_document = Some(Rc::new(move |params, window, cx| {
            let Some(offset) = offset_of(&params.uri) else {
                return false;
            };
            let editor = editor.clone();
            // The editor's state is being updated: emit after it.
            window.defer(cx, move |_, cx| {
                editor
                    .update(cx, |_, cx| cx.emit(NavigateRequested { offset }))
                    .ok();
            });
            true
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_identifiers_around_the_offset() {
        let text = "val total = cart.sum(it.price)";
        assert_eq!(word_at(text, 5), Some(4..9));
        assert_eq!(word_at(text, 4), Some(4..9));
        assert_eq!(word_at(text, 9), Some(4..9));
        assert_eq!(word_at(text, 17), Some(17..20));
        assert_eq!(word_at(text, 10), None);
        assert_eq!(word_at("a 42 b", 3), None);
        assert_eq!(word_at("$scope", 2), Some(0..6));
        assert_eq!(word_at("größe()", 3), None, "not a char boundary");
        assert_eq!(word_at("größe()", 2), Some(0..7));
    }

    #[test]
    fn links_carry_their_offset() {
        let uri: lsp_types::Uri = "coqo-nav:/1234".parse().unwrap();
        assert_eq!(offset_of(&uri), Some(1234));
        let other: lsp_types::Uri = "file:///a.kt".parse().unwrap();
        assert_eq!(offset_of(&other), None);
    }
}
