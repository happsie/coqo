// Coqo patch (#1148): copy the selected text when a selection settles.
//! The "copy on select" switch and the one place that copies.
//!
//! The host (Coqo) keeps [`CopyOnSelect`] in step with its setting. While it
//! is on, the code editor and the window text selection (chat, diff) call
//! [`copy_selection_to_clipboard`] when a selection settles.

use gpui::{App, ClipboardItem, Global};

/// Whether a settled selection is copied to the clipboard. Off when the
/// host never set it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CopyOnSelect(pub bool);

impl Global for CopyOnSelect {}

/// Whether copy on select is on.
pub fn copy_on_select_enabled(cx: &App) -> bool {
    cx.try_global::<CopyOnSelect>().is_some_and(|flag| flag.0)
}

/// Copy `text` to the clipboard (and the primary selection on Linux) when
/// copy on select is on. An empty text never touches either.
pub fn copy_selection_to_clipboard(text: &str, cx: &mut App) {
    if text.is_empty() || !copy_on_select_enabled(cx) {
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    cx.write_to_primary(ClipboardItem::new_string(text.to_owned()));
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
}
