// SPDX-License-Identifier: Apache-2.0

//! A file tab's language server side of completion and signature help
//! (#504): [`coqo_ui::editor::LanguageAssist`] over the daemon's
//! `lsp/completion`, `lsp/resolveCompletion` and `lsp/signatureHelp`.
//!
//! The editor asks with a byte offset of its text. The request is made once
//! the daemon has acknowledged the typing that prompted it, with the
//! replica's revision, so the daemon waits for its mirror of the buffer to
//! catch up. The answer's lines and UTF-8 columns become offsets of the
//! replica's text again. A request that fails (no server running for the
//! file, `LSP_NOT_RUNNING`; superseded, `LSP_CANCELLED`) answers nothing:
//! the menu keeps its words, and nothing tells the user, because typing is
//! not a request for intellisense. The tab sets the assist only while the
//! file's language is on (the ⚡ bolt), and nothing here starts a server.

use std::time::Duration;

use coqo_protocol::methods::lsp::{self as lspm, AtParams, CompletionParams, ResolveParams};
use coqo_ui::{
    editor::{
        CompletionItem, CompletionKind, Completions, Documentation, LanguageAssist, SignatureInfo,
        TextEdit,
    },
    gpui::{App, AsyncApp, Task, WeakEntity},
};

use super::{
    FileEditor,
    nav::{offset_of, pos_of},
};
use crate::daemon::Daemon;
use coqo_buffers::Rope;

/// How long a request waits for the typing before it to reach the daemon.
const SYNC_WAIT: Duration = Duration::from_secs(2);

/// The assist of one file tab.
pub(super) struct FileAssist {
    pub(super) tab: WeakEntity<FileEditor>,
}

/// Where a request is about: the document, the position and the revision.
struct Asked {
    daemon: coqo_ui::gpui::Entity<Daemon>,
    workspace: coqo_protocol::methods::workspace::WorkspaceId,
    root: coqo_protocol::methods::workspace::RootId,
    path: String,
    at: lspm::Pos,
    rev: u64,
}

async fn asked(tab: &WeakEntity<FileEditor>, offset: usize, cx: &mut AsyncApp) -> Option<Asked> {
    // The replica's revision is the last one the daemon acknowledged, and
    // its text has the typing since: wait for the typing to be acknowledged,
    // so the daemon (and the server) see the text the offset is about.
    if let Some(synced) = tab.update(cx, |tab, _| tab.when_synced()).ok()? {
        let deadline = cx.background_executor().timer(SYNC_WAIT);
        futures::future::select(synced, deadline).await;
    }
    tab.update(cx, |tab, cx| {
        let session = tab.session.as_ref()?;
        let text = session.replica.text();
        Some(Asked {
            daemon: Daemon::global(cx)?,
            workspace: tab.workspace.clone(),
            root: tab.root,
            path: tab.path.clone(),
            at: pos_of(text, offset),
            rev: session.replica.rev(),
        })
    })
    .ok()
    .flatten()
}

/// The tab's text now, to place an answer.
fn text_of(tab: &WeakEntity<FileEditor>, cx: &mut AsyncApp) -> Option<Rope> {
    tab.update(cx, |tab, _| {
        tab.session.as_ref().map(|s| s.replica.text().clone())
    })
    .ok()
    .flatten()
}

impl LanguageAssist for FileAssist {
    fn completions(
        &self,
        offset: usize,
        trigger: Option<char>,
        cx: &mut App,
    ) -> Task<Option<Completions>> {
        let tab = self.tab.clone();
        cx.spawn(async move |cx| {
            let a = asked(&tab, offset, cx).await?;
            let params = CompletionParams {
                workspace: a.workspace,
                root: a.root,
                path: a.path,
                at: a.at,
                rev: Some(a.rev),
                trigger: trigger.map(String::from),
            };
            let answer = cx.update(|cx| a.daemon.read(cx).request::<lspm::Completion>(params));
            let result = answer.await.ok()?;
            let text = text_of(&tab, cx)?;
            Some(Completions {
                items: result.items.iter().map(|i| item(&text, i)).collect(),
                incomplete: result.incomplete,
            })
        })
    }

    fn resolve(&self, item_: &CompletionItem, cx: &mut App) -> Task<Option<CompletionItem>> {
        let tab = self.tab.clone();
        let Some(handle) = item_.handle.clone() else {
            return Task::ready(None);
        };
        cx.spawn(async move |cx| {
            let (daemon, workspace) = tab
                .update(cx, |tab, cx| {
                    Some((Daemon::global(cx)?, tab.workspace.clone()))
                })
                .ok()
                .flatten()?;
            let answer = cx.update(|cx| {
                daemon
                    .read(cx)
                    .request::<lspm::ResolveCompletion>(ResolveParams { workspace, handle })
            });
            let resolved = answer.await.ok()?;
            let text = text_of(&tab, cx)?;
            Some(item(&text, &resolved))
        })
    }

    fn signature_help(&self, offset: usize, cx: &mut App) -> Task<Option<SignatureInfo>> {
        let tab = self.tab.clone();
        cx.spawn(async move |cx| {
            let a = asked(&tab, offset, cx).await?;
            let params = AtParams {
                workspace: a.workspace,
                root: a.root,
                path: a.path,
                at: a.at,
                rev: Some(a.rev),
            };
            let answer =
                cx.update(|cx| a.daemon.read(cx).request::<lspm::SignatureHelpInfo>(params));
            signature(answer.await.ok()?.help?)
        })
    }
}

/// A server's completion in `text`'s offsets.
pub fn item(text: &Rope, i: &lspm::CompletionItem) -> CompletionItem {
    let range = |r: &lspm::TextRange| {
        let start = offset_of(text, r.start);
        start..offset_of(text, r.end).max(start)
    };
    CompletionItem {
        label: i.label.clone(),
        kind: i.kind.map(kind),
        detail: i.detail.clone(),
        documentation: i.documentation.as_ref().map(doc),
        insert: i.insert.clone(),
        snippet: i.format == lspm::InsertFormat::Snippet,
        range: i.range.as_ref().map(range),
        additional_edits: i
            .additional_edits
            .iter()
            .map(|e| -> TextEdit { (range(&e.range), e.text.clone()) })
            .collect(),
        filter_text: i.filter_text.clone(),
        sort_text: i.sort_text.clone(),
        preselect: i.preselect,
        deprecated: i.deprecated,
        handle: i.handle.clone(),
    }
}

fn doc(m: &lspm::Markup) -> Documentation {
    Documentation {
        text: m.value.clone(),
        markdown: m.kind == lspm::MarkupKind::Markdown,
    }
}

/// The signature the server shows, with its active parameter's span.
pub fn signature(help: lspm::SignatureHelp) -> Option<SignatureInfo> {
    let count = help.signatures.len();
    let index = (help.active_signature as usize).min(count.checked_sub(1)?);
    let sig = &help.signatures[index];
    let active = sig.active_parameter.or(help.active_parameter);
    let param = active.and_then(|a| sig.parameters.get(a as usize));
    let span = param.and_then(|p| {
        p.span.map(|(a, b)| a as usize..b as usize).or_else(|| {
            sig.label
                .find(&p.label)
                .map(|start| start..start + p.label.len())
        })
    });
    Some(SignatureInfo {
        label: sig.label.clone(),
        active: span,
        documentation: sig.documentation.as_ref().map(doc),
        parameter_doc: param.and_then(|p| p.documentation.as_ref()).map(doc),
        index,
        count,
    })
}

fn kind(k: lspm::CompletionKind) -> CompletionKind {
    use CompletionKind as C;
    use lspm::CompletionKind as L;
    match k {
        L::Function => C::Function,
        L::Method => C::Method,
        L::Constructor => C::Constructor,
        L::Field | L::Property => C::Field,
        L::Variable | L::Reference => C::Variable,
        L::Constant | L::Value | L::Unit | L::Color => C::Constant,
        L::Class => C::Class,
        L::Struct => C::Struct,
        L::Interface => C::Interface,
        L::Enum => C::Enum,
        L::EnumMember => C::EnumMember,
        L::Module => C::Module,
        L::TypeParameter => C::TypeParameter,
        L::Keyword | L::Operator => C::Keyword,
        L::Snippet => C::Snippet,
        L::Text => C::Text,
        L::File | L::Folder => C::File,
        L::Event | L::Other => C::Other,
    }
}

impl FileEditor {
    /// Give the editor the language server's completions while the file's
    /// language is on (the ⚡ bolt), and take them away when it goes off.
    /// Word completion stays on either way.
    pub(super) fn sync_assist(&self, cx: &mut coqo_ui::gpui::Context<Self>) {
        let on = self.language_is_on(cx);
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        let tab = cx.entity().downgrade();
        editor.update(cx, |editor, cx| {
            if editor.has_assist() != on {
                let assist = on.then(|| {
                    std::rc::Rc::new(FileAssist { tab }) as std::rc::Rc<dyn LanguageAssist>
                });
                editor.set_assist(assist, cx);
            }
        });
    }
}

#[cfg(test)]
mod unit {
    use super::*;
    use lspm::{Signature, SignatureHelp, SignatureParameter};

    #[test]
    fn the_active_parameter_is_found_by_span_or_label() {
        let help = SignatureHelp {
            signatures: vec![Signature {
                label: "fn add(a: i32, b: i32)".into(),
                documentation: None,
                parameters: vec![
                    SignatureParameter {
                        label: "a: i32".into(),
                        span: Some((7, 13)),
                        documentation: None,
                    },
                    SignatureParameter {
                        label: "b: i32".into(),
                        span: None,
                        documentation: None,
                    },
                ],
                active_parameter: None,
            }],
            active_signature: 0,
            active_parameter: Some(1),
            server: "mock".into(),
        };
        let info = signature(help).unwrap();
        assert_eq!(&info.label[info.active.unwrap()], "b: i32");
        assert_eq!((info.index, info.count), (0, 1));
    }
}
