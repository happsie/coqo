// SPDX-License-Identifier: Apache-2.0

//! A file tab's blame column (#437, [`crate::git::blame_view`]): toggled
//! per tab ("Toggle blame" in the palette, the editor's right-click menu
//! and the Git pane), beside the editor, following the buffer. And the
//! file's or its selected lines' history (#438).

use coqo_ui::gpui::{AppContext as _, Context, Window};

use super::FileEditor;
use crate::git::{
    blame::{BlameCache, BlameKey, BlameOutcome, map_lines},
    blame_view::{BlameGutter, Target},
    history::{HistoryScope, OpenHistory, selected_lines},
    model::GitModel,
};

impl FileEditor {
    /// Show or hide the blame column.
    pub fn toggle_blame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.session.as_mut().and_then(|s| s.blame.take());
        if shown.is_some() || std::mem::take(&mut self.blame_wanted) {
            cx.notify();
            return;
        }
        self.blame_wanted = true;
        self.show_blame(window, cx);
    }

    /// Whether the blame column is on (or will be once the file is open).
    pub fn shows_blame(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.blame.is_some()) || self.blame_wanted
    }

    /// The blame column, when shown.
    #[cfg(test)]
    pub fn blame(&self) -> Option<&coqo_ui::gpui::Entity<BlameGutter>> {
        self.session.as_ref()?.blame.as_ref()
    }

    /// How many subscriptions follow the open editor.
    #[cfg(test)]
    pub fn session_subscriptions_for_tests(&self) -> usize {
        self.session.as_ref().map_or(0, |s| s._subscriptions.len())
    }

    /// Make the column once the editor is there.
    pub(super) fn show_blame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.blame_wanted {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        if session.blame.is_some() {
            return;
        }
        let editor = session.editor.clone();
        let (workspace, root, path) = (self.workspace.clone(), self.root, self.path.clone());
        let gutter = cx
            .new(|cx| BlameGutter::new(workspace, root, Target::Head { path }, editor, window, cx));
        if let Some(session) = self.session.as_mut() {
            session.blame = Some(gutter);
        }
        self.blame_wanted = false;
        cx.notify();
    }

    /// The file's repository-relative path and `HEAD`'s id, once the Git
    /// model knows the repository.
    fn git_place(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, Option<String>)> {
        let model = GitModel::for_window(window, cx);
        let model = model.read(cx);
        if model.workspace().map(|w| &w.id) != Some(&self.workspace) {
            return None;
        }
        let status = model.root(self.root)?.status.as_ref()?;
        let path = crate::git::paths::repo_path(&status.repo.prefix, &self.path);
        Some((path, status.head.oid.clone()))
    }

    /// Open the file's history (#438).
    pub fn file_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, _)) = self.git_place(window, cx) else {
            return;
        };
        let action = OpenHistory {
            workspace: self.workspace.clone(),
            root: self.root,
            path,
            rev: None,
            scope: HistoryScope::File,
        };
        window.dispatch_action(Box::new(action), cx);
    }

    /// Open the history of the selected lines (the cursor's line without a
    /// selection), as `HEAD` has them: the buffer's lines are mapped onto
    /// `HEAD`'s first, as the blame column maps them.
    pub fn line_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let Some((path, head)) = self.git_place(window, cx) else {
            return;
        };
        let editor = session.editor.read(cx);
        let text = editor.text(cx);
        let Some((start, end)) = selected_lines(&text, &editor.selections(cx)) else {
            return;
        };
        let (workspace, root) = (self.workspace.clone(), self.root);
        let open = move |rev: Option<String>, scope: HistoryScope| OpenHistory {
            workspace: workspace.clone(),
            root,
            path: path.clone(),
            rev,
            scope,
        };
        let Some(head) = head else {
            // No commits yet.
            let action = open(None, HistoryScope::NotCommitted);
            window.dispatch_action(Box::new(action), cx);
            return;
        };
        let key = BlameKey {
            workspace: self.workspace.clone(),
            root: self.root,
            path: open(None, HistoryScope::File).path,
            rev: head.clone(),
        };
        let pending = BlameCache::get(key, cx);
        cx.spawn_in(window, async move |this, cx| {
            let scope = match pending.await {
                BlameOutcome::Ready(data) => {
                    let lines = cx
                        .background_spawn(async move { map_lines(&data.text, &text) })
                        .await;
                    let mapped: Vec<u32> = lines
                        .get(start as usize - 1..(end as usize).min(lines.len()))
                        .into_iter()
                        .flatten()
                        .flatten()
                        .copied()
                        .collect();
                    match (mapped.iter().min(), mapped.iter().max()) {
                        (Some(a), Some(b)) => HistoryScope::Lines {
                            start: a + 1,
                            end: b + 1,
                        },
                        _ => HistoryScope::NotCommitted,
                    }
                }
                BlameOutcome::NotInRev => HistoryScope::NotCommitted,
                // Blame failed: the lines as they are.
                BlameOutcome::NoRepository | BlameOutcome::Failed(_) => {
                    HistoryScope::Lines { start, end }
                }
            };
            let action = open(Some(head), scope);
            this.update_in(cx, |_, window, cx| {
                window.dispatch_action(Box::new(action), cx)
            })
            .ok();
        })
        .detach();
    }

    /// The file moved: blame it there.
    pub(super) fn blame_moved(&mut self, cx: &mut Context<Self>) {
        if let Some(gutter) = self.session.as_ref().and_then(|s| s.blame.as_ref()) {
            let path = self.path.clone();
            gutter.update(cx, |gutter, cx| gutter.set_path(path, cx));
        }
    }
}
