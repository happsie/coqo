// SPDX-License-Identifier: Apache-2.0

//! The `nav-readonly` tab kind (#451): a document a navigation target names
//! that is not a workspace file, read-only.
//!
//! - **External** (a JDK's sources, a dependency checked out elsewhere):
//!   the file is read from disk.
//! - **Virtual** (a class in a jar, `jdt://` decompiled sources): the text
//!   is the server's, fetched with `lsp/virtualDocument`, and the header
//!   says where it is from ("Decompiled · from guava-33.jar").
//!
//! Not restored with the layout: it is one jump's view.

use coqo_protocol::methods::{
    fs,
    lsp::{self as lspm, Location, Pos, Target, TextRange, VirtualDocumentParams},
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    dock::TabItem,
    editor::{self, CodeEditor},
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        Styled as _, Task, Window, div, px,
    },
    serde_json::Value,
    widgets::{Icon, TestSupportExt as _, icon},
};

use super::history::{Doc, Place};
use crate::daemon::Daemon;

/// The tab kind.
pub const KIND: &str = "nav-readonly";

/// The de-duplication key of a read-only tab: the server's URI.
pub fn key(location: &Location) -> String {
    location.uri.clone()
}

/// What the tab shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Loading,
    Text,
    Message(String),
}

/// A read-only document.
pub struct ReadOnlyDoc {
    workspace: WorkspaceId,
    location: Location,
    body: Body,
    editor: Entity<CodeEditor>,
    /// Where to put the cursor once the text is in.
    pending: Option<TextRange>,
    _loading: Task<()>,
}

impl std::fmt::Debug for ReadOnlyDoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadOnlyDoc")
            .field("uri", &self.location.uri)
            .field("body", &self.body)
            .finish_non_exhaustive()
    }
}

/// The text of `location`'s document.
fn load(
    workspace: &WorkspaceId,
    location: &Location,
    cx: &App,
) -> impl std::future::Future<Output = Result<(String, Option<String>), String>> + 'static {
    let daemon = Daemon::global(cx);
    let (workspace, location) = (workspace.clone(), location.clone());
    let fetch = match (&location.target, &daemon) {
        (
            Target::Virtual {
                fetchable: true, ..
            },
            Some(d),
        ) => Some(
            d.read(cx)
                .request::<lspm::VirtualDocument>(VirtualDocumentParams {
                    workspace,
                    uri: location.uri.clone(),
                    server: location.server.clone(),
                }),
        ),
        _ => None,
    };
    let executor = cx.background_executor().clone();
    async move {
        match &location.target {
            Target::External { path } => {
                let path = path.clone();
                executor
                    .spawn(async move {
                        let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
                        if meta.len() > fs::DEFAULT_READ_LIMIT {
                            return Err(format!("{path} is too large to show"));
                        }
                        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                        Ok((text, None))
                    })
                    .await
            }
            Target::Virtual { .. } => match fetch {
                Some(fetch) => fetch
                    .await
                    .map(|doc| (doc.text, doc.language))
                    .map_err(|e| e.to_string()),
                None => Err("The language server cannot show this document's text.".into()),
            },
            Target::Workspace { .. } => Err("a workspace file opens in its file tab".into()),
        }
    }
}

/// The language to highlight `location`'s text as.
fn language_for(location: &Location, language: Option<&str>, text: &str) -> Option<&'static str> {
    if let Some(l) = language.and_then(|id| coqo_syntax::Language::by_id(id)) {
        return Some(l.id());
    }
    let (name, _) = super::display_parts(location);
    let name = match name.strip_suffix(".class") {
        Some(base) => format!("{base}.java"),
        None => name,
    };
    editor::language_for(&name, text)
}

/// The byte offset of `pos` (line, UTF-8 column) in `text`.
pub fn offset_in(text: &str, pos: Pos) -> usize {
    let mut start = 0;
    for (ix, line) in text.split_inclusive('\n').enumerate() {
        if ix == pos.line as usize {
            let body = line.trim_end_matches(['\n', '\r']);
            let mut col = (pos.col as usize).min(body.len());
            while !body.is_char_boundary(col) {
                col -= 1;
            }
            return start + col;
        }
        start += line.len();
    }
    text.len()
}

/// The line and UTF-8 column of `offset` in `text`.
pub fn pos_in(text: &str, offset: usize) -> Pos {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    Pos::new(line as u32, (offset - start) as u32)
}

impl ReadOnlyDoc {
    pub fn new(
        workspace: WorkspaceId,
        location: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new("", window, cx);
            editor.set_read_only(true, cx);
            editor
        });
        let load = load(&workspace, &location, cx);
        let loading = cx.spawn_in(window, async move |this, cx| {
            let loaded = load.await;
            this.update_in(cx, |this, window, cx| this.loaded(loaded, window, cx))
                .ok();
        });
        Self {
            workspace,
            location,
            body: Body::Loading,
            editor,
            pending: None,
            _loading: loading,
        }
    }

    fn loaded(
        &mut self,
        loaded: Result<(String, Option<String>), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match loaded {
            Ok((text, language)) => {
                let language = language_for(&self.location, language.as_deref(), &text);
                self.editor.update(cx, |editor, cx| {
                    editor.apply_remote_edits(&[(0..0, text)], window, cx);
                    editor.set_language(language, cx);
                });
                self.body = Body::Text;
                let range = self.pending.take().unwrap_or(self.location.range);
                self.reveal(range, window, cx);
            }
            Err(message) => self.body = Body::Message(message),
        }
        cx.notify();
    }

    /// Select `range` once the text is in.
    pub fn reveal(&mut self, range: TextRange, window: &mut Window, cx: &mut Context<Self>) {
        if self.body != Body::Text {
            self.pending = Some(range);
            return;
        }
        let text = self.editor.read(cx).text(cx);
        let (a, b) = (offset_in(&text, range.start), offset_in(&text, range.end));
        self.editor
            .update(cx, |editor, cx| editor.reveal(a..b.max(a), window, cx));
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn body(&self) -> &Body {
        &self.body
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn location(&self) -> &Location {
        &self.location
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn editor(&self) -> &Entity<CodeEditor> {
        &self.editor
    }

    /// Where the cursor is, for the history.
    pub fn place(&self, cx: &App) -> Option<Place> {
        let editor = self.editor.read(cx);
        let offset = editor.selections(cx).first()?.start;
        Some(Place {
            doc: Doc::ReadOnly {
                workspace: self.workspace.clone(),
                location: Box::new(self.location.clone()),
            },
            at: pos_in(&editor.text(cx), offset),
        })
    }

    /// The header's second line.
    pub fn origin_label(&self) -> String {
        match &self.location.target {
            Target::External { path } => format!("Read-only · outside the workspace · {path}"),
            Target::Virtual {
                scheme,
                archive,
                binary_name,
                ..
            } => {
                let what = if scheme == "jdt" {
                    "Decompiled"
                } else {
                    "Read-only"
                };
                let from = archive
                    .as_deref()
                    .map(|a| a.rsplit('/').next().unwrap_or(a).to_owned());
                match (from, binary_name) {
                    (Some(jar), _) => format!("{what} · from {jar}"),
                    (None, Some(name)) => format!("{what} · {name}"),
                    (None, None) => format!("{what} · from the language server"),
                }
            }
            Target::Workspace { path, .. } => path.clone(),
        }
    }

    fn name(&self) -> String {
        super::display_parts(&self.location).0
    }
}

impl TabItem for ReadOnlyDoc {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.name().into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.location).into())
    }

    fn save(&self, _: &App) -> Value {
        Value::Null
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::Lock, px(12.), p.text_muted.hsla()))
                .child(self.name())
                .into_any_element(),
        )
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.editor.read(cx).focus_handle(cx))
    }
}

impl Render for ReadOnlyDoc {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let header = div()
            .id("nav-readonly-header")
            .test_support()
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
            .child(icon(Icon::Lock, px(14.), p.text_muted.hsla()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .truncate()
                            .child(self.name()),
                    )
                    .child(
                        div()
                            .id("nav-readonly-origin")
                            .test_support()
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .truncate()
                            .child(self.origin_label()),
                    ),
            );
        let body = match &self.body {
            Body::Text => div()
                .flex_1()
                .min_h_0()
                .child(self.editor.clone())
                .into_any_element(),
            Body::Loading => div().flex_1().into_any_element(),
            Body::Message(message) => div()
                .id("nav-readonly-message")
                .test_support()
                .flex_1()
                .p(px(24.))
                .text_color(p.text_muted.hsla())
                .child(SharedString::from(message.clone()))
                .into_any_element(),
        };
        div()
            .id("nav-readonly")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn positions_and_offsets_round_trip() {
        let text = "class A {\n  fun größe() = 1\n}\n";
        let at = Pos::new(1, 6);
        let off = offset_in(text, at);
        assert_eq!(&text[off..off + "größe".len()], "größe");
        assert_eq!(pos_in(text, off), at);
        assert_eq!(offset_in(text, Pos::new(9, 0)), text.len());
        // A column past the line's end stays on the line.
        assert_eq!(offset_in(text, Pos::new(0, 99)), 9);
    }
}
