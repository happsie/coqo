// SPDX-License-Identifier: Apache-2.0

//! The `git-blame` tab kind (#437): a file as one commit has it, read-only,
//! with its blame column. "Blame before this commit" opens it at the
//! commit's parent, so the user can keep stepping back through a line's
//! history; its own cards step back again.

use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    editor::{self, CodeEditor},
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
    },
    serde_json::{Value, json},
    widgets::{Icon, TestSupportExt as _, icon, raised},
};

use super::{
    blame::short,
    blame_view::{BlameGutter, BlameState, Target},
    history::OpenCommit,
};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "git-blame";

/// The de-duplication key of a blame tab.
pub fn key(workspace: &WorkspaceId, root: RootId, rev: &str, path: &str) -> String {
    format!("{workspace}/{root}/{rev}/{path}")
}

/// Recreate a saved blame tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let root = RootId(u32::try_from(state.get("root")?.as_u64()?).ok()?);
    let rev = state.get("rev")?.as_str()?.to_owned();
    let path = state.get("path")?.as_str()?.to_owned();
    Some(AnyTab::new(cx.new(|cx| {
        BlameTab::new(workspace, root, rev, path, None, window, cx)
    })))
}

/// A file at a revision, with its blame.
pub struct BlameTab {
    workspace: WorkspaceId,
    root: RootId,
    rev: String,
    /// Repository-relative.
    path: String,
    /// The 1-based line to show once the text is in.
    reveal: Option<u32>,
    editor: Entity<CodeEditor>,
    gutter: Entity<BlameGutter>,
    _subscription: Subscription,
}

impl std::fmt::Debug for BlameTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlameTab")
            .field("rev", &self.rev)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl BlameTab {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        rev: String,
        path: String,
        reveal: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new("", window, cx);
            editor.set_read_only(true, cx);
            editor
        });
        let target = Target::Rev {
            rev: rev.clone(),
            path: path.clone(),
        };
        let gutter = cx.new(|cx| {
            BlameGutter::new(workspace.clone(), root, target, editor.clone(), window, cx)
        });
        let subscription = cx.observe_in(&gutter, window, |this: &mut Self, _, window, cx| {
            this.show_text(window, cx)
        });
        let mut this = Self {
            workspace,
            root,
            rev,
            path,
            reveal,
            editor,
            gutter,
            _subscription: subscription,
        };
        this.show_text(window, cx);
        this
    }

    #[cfg(test)]
    pub fn gutter(&self) -> &Entity<BlameGutter> {
        &self.gutter
    }

    #[cfg(test)]
    pub fn editor(&self) -> &Entity<CodeEditor> {
        &self.editor
    }

    #[cfg(test)]
    pub fn rev(&self) -> &str {
        &self.rev
    }

    #[cfg(test)]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Put the blamed file's text in the editor, once.
    fn show_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let BlameState::Ready(data) = self.gutter.read(cx).state().clone() else {
            return;
        };
        if !self.editor.read(cx).text(cx).is_empty() || data.text.is_empty() {
            return;
        }
        let mut text = data.text.join("\n");
        text.push('\n');
        let path = self.path.clone();
        let reveal = self.reveal.take();
        self.editor.update(cx, |editor, cx| {
            editor.apply_remote_edits(&[(0..0, text.clone())], window, cx);
            editor.set_language(editor::language_for(&path, &text), cx);
            let line = reveal.map_or(0, |l| l.saturating_sub(1) as usize);
            let offset = text
                .split_inclusive('\n')
                .take(line)
                .map(str::len)
                .sum::<usize>();
            editor.reveal(offset..offset, window, cx);
        });
        cx.notify();
    }

    fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let summary = match self.gutter.read(cx).state() {
            BlameState::Ready(data) => data
                .commit(&self.rev)
                .map(|c| c.summary.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let action = OpenCommit {
            workspace: self.workspace.clone(),
            root: self.root,
            oid: self.rev.clone(),
            path: Some(self.path.clone()),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .mx(px(12.))
            .mt(px(10.))
            .mb(px(6.))
            .px_4()
            .py(px(10.))
            .rounded(m.radius_panel)
            .bg(p.panel_raised.hsla())
            .child(icon(Icon::History, px(14.), p.text_muted.hsla()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(coqo_ui::gpui::FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .truncate()
                            .child(format!("{} at {}", self.path, short(&self.rev))),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .truncate()
                            .child(if summary.is_empty() {
                                "Read-only: the file as this commit left it".to_owned()
                            } else {
                                format!("Read-only · {summary}")
                            }),
                    ),
            )
            .child(
                raised(div(), cx)
                    .id("blame-tab-show-commit")
                    .test_support()
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(9.))
                    .text_size(px(12.))
                    .text_color(p.text.hsla())
                    .cursor_pointer()
                    .child("Show commit")
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(action.clone()), cx)
                    }),
            )
            .into_any_element()
    }
}

impl TabItem for BlameTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        format!("{} @ {}", self.file_name(), short(&self.rev)).into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.workspace, self.root, &self.rev, &self.path).into())
    }

    fn save(&self, _: &App) -> Value {
        json!({
            "workspace": self.workspace.0,
            "root": self.root.0,
            "rev": self.rev,
            "path": self.path,
        })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::History, px(12.), p.text_muted.hsla()))
                .child(format!("{} @ {}", self.file_name(), short(&self.rev)))
                .into_any_element(),
        )
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.editor.read(cx).focus_handle(cx))
    }
}

impl Render for BlameTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(cx);
        div()
            .id("blame-tab")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.gutter.clone())
                    .child(div().flex_1().min_w_0().h_full().child(self.editor.clone())),
            )
    }
}
