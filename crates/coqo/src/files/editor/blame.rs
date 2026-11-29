// SPDX-License-Identifier: Apache-2.0

//! A file tab's blame column (#437, [`crate::git::blame_view`]): toggled
//! per tab ("Toggle blame" in the palette, the editor's right-click menu
//! and the Git pane), beside the editor, following the buffer.

use coqo_ui::gpui::{AppContext as _, Context, Window};

use super::FileEditor;
use crate::git::blame_view::{BlameGutter, Target};

impl FileEditor {
    /// Show or hide the blame column.
    pub fn toggle_blame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.blame.take().is_some() || std::mem::take(&mut self.blame_wanted) {
            cx.notify();
            return;
        }
        self.blame_wanted = true;
        self.show_blame(window, cx);
    }

    /// Whether the blame column is on (or will be once the file is open).
    pub fn shows_blame(&self) -> bool {
        self.blame.is_some() || self.blame_wanted
    }

    /// The blame column, when shown.
    #[cfg(test)]
    pub fn blame(&self) -> Option<&coqo_ui::gpui::Entity<BlameGutter>> {
        self.blame.as_ref()
    }

    /// Make the column once the editor is there.
    pub(super) fn show_blame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.blame_wanted || self.blame.is_some() {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        let editor = session.editor.clone();
        let (workspace, root, path) = (self.workspace.clone(), self.root, self.path.clone());
        self.blame = Some(cx.new(|cx| {
            BlameGutter::new(workspace, root, Target::Head { path }, editor, window, cx)
        }));
        self.blame_wanted = false;
        cx.notify();
    }

    /// The file moved: blame it there.
    pub(super) fn blame_moved(&mut self, cx: &mut Context<Self>) {
        if let Some(gutter) = &self.blame {
            let path = self.path.clone();
            gutter.update(cx, |gutter, cx| gutter.set_path(path, cx));
        }
    }
}
