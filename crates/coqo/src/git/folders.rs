// SPDX-License-Identifier: Apache-2.0

//! Untracked folders in the Git pane (#457). `git/status` collapses an
//! untracked folder into one entry with its file count, as `git status`
//! does; this module draws that row and what hangs off it:
//!
//! - a click expands it, asking `git/untracked` for its files only then;
//! - **Stage** adds the folder, **Ignore** appends it to `.gitignore`, and
//!   the trash button moves it to the trash after a confirm in the pane;
//! - a folder of more than [`BUILD_OUTPUT`] files says it looks like build
//!   output and offers the same Ignore.
//!
//! The pane's header says "1 untracked folder · 6534 files".

use std::collections::HashMap;

use coqo_protocol::methods::{
    fs::{self, DeleteParams},
    git::{self as gm, FileChange, StatusEntry},
    workspace::RootId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, Task, div, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, raised},
};

use super::pane::GitPane;
use crate::daemon::Daemon;

/// A folder with more files than this looks like build output.
pub const BUILD_OUTPUT: u32 = 1000;

/// Whether `entry` is a collapsed untracked folder.
pub fn is_folder(entry: &StatusEntry) -> bool {
    entry.unstaged == Some(FileChange::Untracked) && entry.files.is_some()
}

/// "1 untracked folder · 6534 files", if there are any.
pub fn summary(entries: &[StatusEntry]) -> Option<String> {
    let folders: Vec<u32> = entries
        .iter()
        .filter(|e| is_folder(e))
        .filter_map(|e| e.files)
        .collect();
    if folders.is_empty() {
        return None;
    }
    let files: u32 = folders.iter().sum();
    Some(format!(
        "{} untracked {} · {} {}",
        folders.len(),
        if folders.len() == 1 {
            "folder"
        } else {
            "folders"
        },
        files,
        if files == 1 { "file" } else { "files" }
    ))
}

/// One expanded folder's files, once listed.
#[derive(Default)]
struct Expansion {
    files: Option<gm::UntrackedFiles>,
    _load: Option<Task<()>>,
}

/// The pane's untracked-folder state.
#[derive(Default)]
pub struct Folders {
    expanded: HashMap<(RootId, String), Expansion>,
    /// A trash waiting for the user's yes: the folder and its file count.
    pending_delete: Option<(RootId, String, u32)>,
}

impl Folders {
    pub fn is_expanded(&self, root: RootId, path: &str) -> bool {
        self.expanded.contains_key(&(root, path.to_owned()))
    }

    pub fn listed(&self, root: RootId, path: &str) -> Option<&gm::UntrackedFiles> {
        self.expanded
            .get(&(root, path.to_owned()))
            .and_then(|e| e.files.as_ref())
    }

    pub fn pending_delete(&self) -> Option<&(RootId, String, u32)> {
        self.pending_delete.as_ref()
    }
}

impl GitPane {
    /// Expand or fold the folder `path`, listing its files on the first
    /// expand.
    pub fn toggle_folder(&mut self, root: RootId, path: String, cx: &mut Context<Self>) {
        let key = (root, path.clone());
        if self.folders.expanded.remove(&key).is_some() {
            cx.notify();
            return;
        }
        let expansion = Expansion {
            _load: self.list_folder(key.clone(), cx),
            ..Default::default()
        };
        self.folders.expanded.insert(key, expansion);
        cx.notify();
    }

    /// Ask for the files of the expanded folder `key`. A listing that
    /// fails folds the folder and says so in the pane's error banner (an
    /// empty list would read as "nothing in it").
    fn list_folder(&mut self, key: (RootId, String), cx: &mut Context<Self>) -> Option<Task<()>> {
        let (root, path) = key.clone();
        let (Some(workspace), Some(daemon)) = (
            self.model().read(cx).workspace().map(|w| w.id.clone()),
            Daemon::global(cx),
        ) else {
            return None;
        };
        let call = daemon.read(cx).request::<gm::Untracked>(gm::FolderParams {
            workspace,
            root,
            path,
        });
        Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(list) => {
                        if let Some(e) = this.folders.expanded.get_mut(&key) {
                            e.files = Some(list);
                        }
                    }
                    Err(e) => {
                        this.folders.expanded.remove(&key);
                        this.report(format!("Couldn't list {}: {e}", key.1), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        }))
    }

    /// Say a folder action failed, in the pane's error banner.
    fn report(&self, message: String, cx: &mut Context<Self>) {
        self.model().update(cx, |m, cx| m.set_error(message, cx));
    }

    /// The work tree of `root` changed: list its expanded folders again (a
    /// build may have written into one).
    pub fn refresh_folders(&mut self, root: RootId, cx: &mut Context<Self>) {
        let keys: Vec<_> = self
            .folders
            .expanded
            .keys()
            .filter(|(r, _)| *r == root)
            .cloned()
            .collect();
        for key in keys {
            // The old list stays until the new one comes.
            let load = self.list_folder(key.clone(), cx);
            if let Some(e) = self.folders.expanded.get_mut(&key) {
                e._load = load;
            }
        }
    }

    /// Drop the expansions of folders that are no longer untracked folders
    /// in their root's status (staged, ignored, deleted elsewhere).
    pub fn folders_changed(&mut self, cx: &mut Context<Self>) {
        let model = self.model().read(cx);
        let gone: Vec<_> = self
            .folders
            .expanded
            .keys()
            .filter(|(root, path)| {
                model
                    .root(*root)
                    .and_then(|r| r.status.as_ref())
                    .is_some_and(|s| !s.entries.iter().any(|e| is_folder(e) && e.path == *path))
            })
            .cloned()
            .collect();
        for key in gone {
            self.folders.expanded.remove(&key);
        }
    }

    /// Add the folder to `.gitignore`.
    pub fn ignore_folder(&mut self, root: RootId, path: String, cx: &mut Context<Self>) {
        let (Some(workspace), Some(daemon)) = (
            self.model().read(cx).workspace().map(|w| w.id.clone()),
            Daemon::global(cx),
        ) else {
            return;
        };
        let call = daemon.read(cx).request::<gm::Ignore>(gm::FolderParams {
            workspace,
            root,
            path,
        });
        cx.spawn(async move |this, cx| {
            // The daemon's change event reloads the status.
            if let Err(e) = call.await {
                this.update(cx, |this, cx| {
                    this.report(format!("Couldn't ignore the folder: {e}"), cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Ask before moving the folder to the trash.
    pub fn request_delete_folder(
        &mut self,
        root: RootId,
        path: String,
        files: u32,
        cx: &mut Context<Self>,
    ) {
        self.folders.pending_delete = Some((root, path, files));
        cx.notify();
    }

    pub fn cancel_delete_folder(&mut self, cx: &mut Context<Self>) {
        self.folders.pending_delete = None;
        cx.notify();
    }

    /// Move the asked-about folder to the trash.
    pub fn confirm_delete_folder(&mut self, cx: &mut Context<Self>) {
        let Some((root, path, _)) = self.folders.pending_delete.take() else {
            return;
        };
        cx.notify();
        let model = self.model().read(cx);
        let (Some(workspace), Some(daemon)) =
            (model.workspace().map(|w| w.id.clone()), Daemon::global(cx))
        else {
            return;
        };
        // The folder's path in the root: git's paths start at the work
        // tree's top, which may be above the root.
        let prefix = model
            .root(root)
            .and_then(|r| r.status.as_ref())
            .map(|s| s.repo.prefix.clone())
            .unwrap_or_default();
        let in_root = if prefix.is_empty() {
            path.clone()
        } else {
            path.strip_prefix(&format!("{}/", prefix.trim_end_matches('/')))
                .unwrap_or(&path)
                .to_owned()
        };
        let call = daemon.read(cx).request::<fs::Delete>(DeleteParams {
            workspace,
            root,
            path: in_root.trim_end_matches('/').to_owned(),
            permanent: false,
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.folders.expanded.remove(&(root, path));
                if let Err(e) = result {
                    this.report(format!("Couldn't move the folder to the trash: {e}"), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The rows of one untracked folder: its own, the confirm or hint under
    /// it, and its files if expanded. `ix` makes the ids unique.
    pub fn render_folder(
        &self,
        root: RootId,
        ix: usize,
        entry: &StatusEntry,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let files = entry.files.unwrap_or(0);
        let expanded = self.folders.is_expanded(root, &entry.path);
        let path = entry.path.clone();
        let name = path.trim_end_matches('/').to_owned();
        let small = |id: &'static str, text: &'static str| {
            div()
                .id((id, ix))
                .test_support()
                .px(px(6.))
                .h(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .rounded(px(6.))
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_strong.hsla()).text_color(p.text.hsla()))
                .child(text)
        };
        let (toggle_path, stage_path, ignore_path, delete_path) =
            (path.clone(), path.clone(), path.clone(), path.clone());
        let row = div()
            .id(("git-folder-row", ix))
            .test_support()
            .w_full()
            .h(px(26.))
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(8.))
            .pr(px(4.))
            .rounded(px(9.))
            .text_size(m.text_sm)
            .cursor_pointer()
            .hover(|s| s.bg(p.surface.hsla()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_folder(root, toggle_path.clone(), cx);
            }))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                px(12.),
                p.text_subtle.hsla(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(6.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(
                        div()
                            .flex_none()
                            .text_color(p.text.hsla())
                            .child(SharedString::from(format!("{name}/"))),
                    )
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(SharedString::from(format!(
                                "({files} {})",
                                if files == 1 { "file" } else { "files" }
                            ))),
                    ),
            )
            .child(small("git-folder-ignore", "Ignore").on_click(cx.listener(
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.ignore_folder(root, ignore_path.clone(), cx);
                },
            )))
            .child(
                small("git-folder-trash", "")
                    .child(icon(Icon::Trash, px(13.), p.text_muted.hsla()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.request_delete_folder(root, delete_path.clone(), files, cx);
                    })),
            )
            .child(
                small("git-folder-stage", "+")
                    .font_family(m.font_mono.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let paths = vec![stage_path.clone()];
                        this.model()
                            .clone()
                            .update(cx, |m, cx| m.stage(root, paths, cx));
                    })),
            )
            .into_any_element();
        let mut out = vec![row];

        if let Some((r, pending, count)) = self.folders.pending_delete()
            && *r == root
            && *pending == path
        {
            let button =
                |id: &'static str, label: &'static str, danger: bool, cx: &coqo_ui::gpui::App| {
                    let el = div()
                        .px(px(12.))
                        .py(px(5.))
                        .rounded(m.radius_control)
                        .text_size(m.text_sm)
                        .font_weight(FontWeight::SEMIBOLD);
                    let el = if danger {
                        el.bg(p.rose.alpha(0.18))
                            .border_1()
                            .border_color(p.rose.alpha(0.45))
                            .text_color(p.rose.hsla())
                    } else {
                        raised(el, cx).text_color(p.text.hsla())
                    };
                    el.id(id).test_support().cursor_pointer().child(label)
                };
            out.push(
                div()
                    .id(("git-folder-confirm", ix))
                    .test_support()
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .mx(px(2.))
                    .my(px(4.))
                    .p(px(12.))
                    .rounded(m.radius_field)
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.border_strong.hsla())
                    .text_size(m.text_sm)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(SharedString::from(format!(
                                "Move “{name}/” ({count} {}) to the trash?",
                                if *count == 1 { "file" } else { "files" }
                            ))),
                    )
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child("It isn't tracked, so git can't bring it back."),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(6.))
                            .child(button("git-folder-cancel", "Cancel", false, cx).on_click(
                                cx.listener(|this, _, _, cx| this.cancel_delete_folder(cx)),
                            ))
                            .child(
                                button("git-folder-confirm-ok", "Move to Trash", true, cx)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.confirm_delete_folder(cx)
                                        }),
                                    ),
                            ),
                    )
                    .into_any_element(),
            );
        }

        if files > BUILD_OUTPUT {
            let hint_path = path.clone();
            out.push(
                div()
                    .id(("git-folder-hint", ix))
                    .test_support()
                    .pl(px(28.))
                    .pr(px(8.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(6.))
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child("Looks like build output.")
                    .child(
                        div()
                            .id(("git-folder-hint-ignore", ix))
                            .test_support()
                            .cursor_pointer()
                            .text_color(p.text_muted.hsla())
                            .hover(|s| s.text_color(p.text.hsla()))
                            .child("Add to .gitignore?")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ignore_folder(root, hint_path.clone(), cx);
                            })),
                    )
                    .into_any_element(),
            );
        }

        if expanded {
            let listed = self.folders.listed(root, &path).cloned();
            match listed {
                None => out.push(
                    div()
                        .pl(px(28.))
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child("Loading…")
                        .into_any_element(),
                ),
                Some(list) => {
                    for (j, file) in list.files.iter().enumerate() {
                        let child = StatusEntry {
                            path: file.clone(),
                            staged: None,
                            unstaged: Some(FileChange::Untracked),
                            conflict: None,
                            orig_path: None,
                            files: None,
                        };
                        // Ids of the pane's own rows count from 0; these
                        // are far above them.
                        out.push(self.render_row(
                            super::pane::Group::Unstaged,
                            100_000 + ix * 10_000 + j,
                            child,
                            cx,
                        ));
                    }
                    if list.truncated {
                        out.push(
                            div()
                                .id(("git-folder-more", ix))
                                .test_support()
                                .pl(px(28.))
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child(SharedString::from(format!(
                                    "Showing the first {} files",
                                    gm::UNTRACKED_LIST_CAP
                                )))
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        out
    }
}
