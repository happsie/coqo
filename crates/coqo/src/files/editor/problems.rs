// SPDX-License-Identifier: Apache-2.0

//! A file tab's part in showing problems where they are (#498), and the
//! hover card.
//!
//! - **Squiggles:** the tab follows [`Problems`] and gives its editor this
//!   file's diagnostics, one group per server. A set pushed for an older
//!   revision than the tab's is skipped (the editor's keep following the
//!   edits until the server sends new ones); one for a newer revision waits
//!   until the tab has that revision (and its own edits are in it).
//! - **Hover:** when the pointer rests on code, the tab asks the servers
//!   (`lsp/hover`, and `lsp/codeActions` for quick fixes when there are
//!   diagnostics there) while the file's language is on. A chosen fix goes
//!   through `lsp/applyCodeAction`; its edit comes back as a buffer change.
//! - **Next / previous problem** (palette): the cursor goes to the next
//!   diagnostic, and its card opens with its quick fixes.
//! - **Organize imports on save** (#487): the server's
//!   `source.organizeImports`, applied before format on save.

use coqo_protocol::methods::lsp::{
    self as lspm, ApplyCodeActionParams, AtParams, CodeActionsParams, MarkupKind, Pos, Target,
    TextRange,
};
use coqo_ui::{
    editor::{self, CodeEditor, HoverRequested, QuickFix, QuickFixChosen, Severity},
    gpui::{App, Context, Entity, SharedString, Subscription, Task, Window},
};

use super::{
    FileEditor,
    nav::{offset_of, pos_of},
};
use crate::{daemon::Daemon, problems::Problems};

/// The code action kind of organizing imports.
const ORGANIZE_IMPORTS: &str = "source.organizeImports";
use coqo_ui::gpui; // The action derives spell their paths `gpui::…`.

coqo_ui::gpui::actions!(
    problems,
    [
        /// Move the cursor to the next problem in the focused file tab.
        NextProblem,
        /// Move the cursor to the previous problem in the focused file tab.
        PreviousProblem,
    ]
);

/// Register Next problem and Previous problem in the palette.
pub fn init(cx: &mut App) {
    use crate::commands::Command;
    let context = super::KEY_CONTEXT;
    crate::commands::register(
        cx,
        [
            Command::new("files.next_problem", "Next problem", "File", NextProblem)
                .context(context),
            Command::new(
                "files.previous_problem",
                "Previous problem",
                "File",
                PreviousProblem,
            )
            .context(context),
        ],
    );
}

fn severity(d: &lspm::Diagnostic) -> Severity {
    match d.severity {
        None | Some(lspm::Severity::Error) => Severity::Error,
        Some(lspm::Severity::Warning) => Severity::Warning,
        Some(lspm::Severity::Information) => Severity::Info,
        Some(lspm::Severity::Hint) => Severity::Hint,
    }
}

impl FileEditor {
    /// Follow the workspace's diagnostics, and the editor's hover card: into
    /// `subscriptions`, which go with the session.
    pub(super) fn follow_problems(
        &mut self,
        editor: &Entity<CodeEditor>,
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(problems) = Problems::global(cx) {
            let ws = self.workspace.clone();
            let id = cx.entity_id();
            problems.update(cx, |p, cx| p.watch(ws.clone(), id, cx));
            // The last view to let go of a workspace stops its feed. Held
            // for the editor's life, across the buffer closing and reopening.
            if self._problems_hold.is_none() {
                let held = problems.clone();
                self._problems_hold = Some(cx.on_release(move |_, cx| {
                    held.update(cx, |p, cx| p.unwatch(&ws, id, cx));
                }));
            }
            subscriptions.push(cx.observe(&problems, |this, _, cx| this.sync_diagnostics(cx)));
        }
        subscriptions.push(cx.subscribe_in(
            editor,
            window,
            |this, _, e: &HoverRequested, _, cx| this.hover_requested(e, cx),
        ));
        subscriptions.push(cx.subscribe_in(
            editor,
            window,
            |this, _, e: &QuickFixChosen, _, cx| this.apply_fix(e.handle.to_string(), cx),
        ));
    }

    /// Give the editor this file's diagnostics, server by server.
    pub(super) fn sync_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some(problems) = Problems::global(cx) else {
            return;
        };
        let Some(session) = self.session.as_mut() else {
            return;
        };
        // Positions are of the daemon's text: wait for this tab's edits to
        // be in it.
        if !session.replica.is_synced() {
            return;
        }
        let target = Target::Workspace {
            root: self.root,
            path: self.path.clone(),
        };
        let rev = session.replica.rev();
        let text = session.replica.text().clone();
        let editor = session.editor.clone();
        let given = &mut session.diagnostic_sets;
        // Each server's set not given to the editor yet, if it is for the
        // text the tab has: an older one is skipped, a newer one waits.
        let mut seen = Vec::new();
        let mut sets: Vec<(String, Vec<editor::Diagnostic>)> = Vec::new();
        for file in problems.read(cx).files_for(&self.workspace, &target) {
            seen.push(file.server.clone());
            let done = given
                .iter()
                .any(|(s, g)| *s == file.server && *g == file.generation);
            if done || file.rev.is_some_and(|r| r > rev) {
                continue;
            }
            given.retain(|(s, _)| *s != file.server);
            given.push((file.server.clone(), file.generation));
            if file.rev.is_some_and(|r| r < rev) {
                continue;
            }
            let set = file
                .diagnostics
                .iter()
                .map(|d| {
                    let a = offset_of(&text, d.range.start);
                    let b = offset_of(&text, d.range.end);
                    editor::Diagnostic {
                        range: a..b.max(a),
                        severity: severity(d),
                        message: d.message.clone().into(),
                        source: d.source.clone().map(Into::into),
                        code: d.code.clone().map(Into::into),
                    }
                })
                .collect();
            sets.push((file.server.clone(), set));
        }
        // A server whose diagnostics were cleared.
        let gone: Vec<String> = given
            .iter()
            .filter(|(s, _)| !seen.contains(s))
            .map(|(s, _)| s.clone())
            .collect();
        given.retain(|(s, _)| seen.contains(s));
        if sets.is_empty() && gone.is_empty() {
            return;
        }
        editor.update(cx, |editor, cx| {
            for server in &gone {
                editor.set_diagnostics(server, Vec::new(), cx);
            }
            for (server, set) in sets {
                editor.set_diagnostics(&server, set, cx);
            }
        });
    }

    /// The pointer rests on code: ask the servers what to add to the card.
    fn hover_requested(&mut self, e: &HoverRequested, cx: &mut Context<Self>) {
        let (Some(daemon), Some(session)) = (Daemon::global(cx), &self.session) else {
            return;
        };
        let editor = session.editor.clone();
        if !self.language_is_on(cx) {
            if e.diagnostics.is_empty() {
                editor.update(cx, |ed, cx| {
                    ed.set_hover_content(e.id, None, Vec::new(), cx)
                });
            }
            return;
        }
        let text = session.replica.text();
        let rev = Some(session.replica.rev());
        let hover = daemon.read(cx).request::<lspm::HoverInfo>(AtParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            at: pos_of(text, e.offset),
            rev,
        });
        let actions = (!e.diagnostics.is_empty()).then(|| {
            daemon
                .read(cx)
                .request::<lspm::CodeActions>(CodeActionsParams {
                    workspace: self.workspace.clone(),
                    root: self.root,
                    path: self.path.clone(),
                    range: TextRange::new(pos_of(text, e.range.start), pos_of(text, e.range.end)),
                    rev,
                    only: vec!["quickfix".into()],
                })
        });
        let id = e.id;
        let request = cx.spawn(async move |_, cx| {
            let docs = hover.await.ok().and_then(|r| {
                let parts: Vec<String> = r
                    .hovers
                    .into_iter()
                    .map(|h| match h.contents.kind {
                        MarkupKind::Markdown => h.contents.value,
                        // Plain text is shown as it is, not as Markdown.
                        MarkupKind::Plaintext => format!("```\n{}\n```", h.contents.value),
                    })
                    .filter(|v| !v.trim().is_empty())
                    .collect();
                (!parts.is_empty()).then(|| SharedString::from(parts.join("\n\n---\n\n")))
            });
            let mut fixes: Vec<QuickFix> = match actions {
                Some(call) => call
                    .await
                    .map(|r| {
                        r.actions
                            .into_iter()
                            .filter(|a| a.disabled.is_none())
                            .map(|a| QuickFix {
                                title: a.title.into(),
                                handle: a.handle.into(),
                                preferred: a.preferred,
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            // The preferred fix first.
            fixes.sort_by_key(|f| !f.preferred);
            editor.update(cx, |ed, cx| ed.set_hover_content(id, docs, fixes, cx));
        });
        if let Some(session) = self.session.as_mut() {
            session.hover_request = request;
        }
    }

    /// Apply a quick fix chosen in the hover card.
    fn apply_fix(&mut self, handle: String, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<lspm::ApplyCodeAction>(ApplyCodeActionParams {
                workspace: self.workspace.clone(),
                handle,
            });
        let path = self.path.clone();
        cx.spawn(async move |_, _| {
            if let Err(e) = call.await {
                eprintln!("coqo: quick fix in {path} failed: {e}");
            }
        })
        .detach();
    }

    /// Ask the file's servers for their organize imports and apply the
    /// first (#487). Done when it is applied, or there is none: a server
    /// without one is skipped.
    pub(super) fn organize_imports(
        &self,
        daemon: &Entity<Daemon>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let Some(session) = &self.session else {
            return Task::ready(());
        };
        let text = session.replica.text();
        let whole = TextRange::new(Pos::new(0, 0), pos_of(text, text.len()));
        let actions = daemon
            .read(cx)
            .request::<lspm::CodeActions>(CodeActionsParams {
                workspace: self.workspace.clone(),
                root: self.root,
                path: self.path.clone(),
                range: whole,
                rev: Some(session.replica.rev()),
                only: vec![ORGANIZE_IMPORTS.into()],
            });
        let (workspace, path) = (self.workspace.clone(), self.path.clone());
        let daemon = daemon.downgrade();
        cx.spawn(async move |_, cx| {
            let organize = match actions.await {
                Ok(r) => r.actions.into_iter().find(|a| {
                    a.disabled.is_none()
                        && a.kind.as_deref().is_some_and(|k| {
                            k == ORGANIZE_IMPORTS
                                || k.strip_prefix(ORGANIZE_IMPORTS)
                                    .is_some_and(|rest| rest.starts_with('.'))
                        })
                }),
                Err(e) => {
                    eprintln!("coqo: organize imports in {path} skipped: {e}");
                    None
                }
            };
            let (Some(organize), Some(daemon)) = (organize, daemon.upgrade()) else {
                return;
            };
            let apply = cx.update(|cx| {
                daemon
                    .read(cx)
                    .request::<lspm::ApplyCodeAction>(ApplyCodeActionParams {
                        workspace,
                        handle: organize.handle,
                    })
            });
            if let Err(e) = apply.await {
                eprintln!("coqo: organize imports in {path} failed: {e}");
            }
        })
    }

    /// Move to the next (or previous) problem after the cursor, wrapping
    /// around, and open its card.
    pub(super) fn go_to_problem(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let all = editor.diagnostics();
            let cursor = editor.selections(cx).first().map_or(0, |r| r.start);
            let mut starts: Vec<usize> = all.iter().map(|d| d.range.start).collect();
            starts.dedup();
            let target = if forward {
                starts
                    .iter()
                    .find(|s| **s > cursor)
                    .or(starts.first())
                    .copied()
            } else {
                starts
                    .iter()
                    .rev()
                    .find(|s| **s < cursor)
                    .or(starts.last())
                    .copied()
            };
            if let Some(at) = target {
                editor.reveal(at..at, window, cx);
                editor.show_hover(at, cx);
            }
        });
    }
}
