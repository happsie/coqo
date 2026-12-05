// SPDX-License-Identifier: Apache-2.0

//! Updating a mod and rolling it back (#933, ADR 0055, "Update").
//!
//! Coqo never updates a mod by itself. **Update…** on a card that is
//! behind upstream, and **Roll back to a1b2c3d** in its `⋯` menu, open the
//! update dialog with `mods/updatePlan`: the new commit (short SHA, date,
//! subject) and the commit count, the warnings, what changes in what the
//! mod runs and may do, what it adds and drops, and **Review changes** (the
//! host's compare page). When what it runs or may do changed, the dialog
//! shows the consent for the new manifest and the button reads **Update and
//! agree**: it sends the hash the dialog showed, and a manifest that
//! changed meanwhile reloads the dialog.

use coqo_protocol::methods::codes::MOD_CONSENT_MISMATCH;
use coqo_protocol::methods::mods::{
    self as mm, ModUpdatePlan, RepositoryCheck, RollbackParams, UpdateParams, UpdatePlanParams,
};

use super::*;

/// The update dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateDialog {
    /// The mod's name as installed.
    pub name: String,
    /// What the update changes.
    pub plan: ModUpdatePlan,
    /// Why the last apply failed, or that the mod changed under the dialog.
    pub error: Option<String>,
    /// An apply is waiting for the daemon.
    pub busy: bool,
}

impl UpdateDialog {
    /// The new manifest has errors: it can't be applied.
    pub fn blocked(&self) -> bool {
        self.plan
            .problems
            .iter()
            .any(|p| p.severity == ProblemSeverity::Error)
    }

    /// The primary button's words.
    pub fn action(&self) -> &'static str {
        match (self.plan.rollback, self.plan.needs_consent) {
            (false, false) => "Update",
            (false, true) => "Update and agree",
            (true, false) => "Roll back",
            (true, true) => "Roll back and agree",
        }
    }
}

/// How a line of the dialog's diff changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    /// In the new commit only.
    Added,
    /// In the current one only.
    Removed,
    /// In both, different.
    Changed,
}

/// One line of the dialog's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    /// A stable id: `perm-added-git.write`, `tool-removed-recent`.
    pub key: String,
    /// How it changes.
    pub sign: Sign,
    /// What it is: `Runs`, `Permission`, `Tool for agents`, `Tab`.
    pub what: String,
    /// The item.
    pub text: String,
    /// A permission to change something (sand).
    pub write: bool,
}

fn line(key: String, sign: Sign, what: &str, text: String) -> DiffLine {
    DiffLine {
        key,
        sign,
        what: what.to_owned(),
        text,
        write: false,
    }
}

/// What changes in what the consent covers: the command, the permissions
/// (Coqo's, then the declared ones) and the tools for agents.
pub fn consent_lines(plan: &ModUpdatePlan) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    if let Some(run) = &plan.run_changed {
        if !run.from.is_empty() {
            lines.push(line(
                "run-from".into(),
                Sign::Removed,
                "Runs",
                run_line(&run.from),
            ));
        }
        lines.push(line(
            "run-to".into(),
            Sign::Added,
            "Runs",
            run_line(&run.to),
        ));
    }
    let d = &plan.permissions_diff;
    for (sign, ids, word) in [
        (Sign::Added, &d.coqo.added, "added"),
        (Sign::Removed, &d.coqo.removed, "removed"),
    ] {
        for id in ids {
            let (label, _, tone) = permission_text(id);
            lines.push(DiffLine {
                write: tone == Tone::Write,
                ..line(format!("perm-{word}-{id}"), sign, "Permission", label)
            });
        }
    }
    for (what, diff) in [
        ("Network", &d.network),
        ("Starts", &d.processes),
        ("Files", &d.files),
    ] {
        for (sign, items, word) in [
            (Sign::Added, &diff.added, "added"),
            (Sign::Removed, &diff.removed, "removed"),
        ] {
            for item in items {
                lines.push(line(
                    format!("{}-{word}-{item}", what.to_lowercase()),
                    sign,
                    what,
                    item.clone(),
                ));
            }
        }
    }
    let t = &plan.tools_diff;
    for (sign, tools, word) in [
        (Sign::Added, &t.added, "added"),
        (Sign::Changed, &t.changed, "changed"),
        (Sign::Removed, &t.removed, "removed"),
    ] {
        for tool in tools {
            lines.push(line(
                format!("tool-{word}-{}", tool.name),
                sign,
                "Tool for agents",
                format!("{}: {}", tool.name, tool.description),
            ));
        }
    }
    lines
}

/// The tabs, panes, commands and status items it adds and drops.
pub fn contribution_lines(plan: &ModUpdatePlan) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    for (sign, c, word) in [
        (Sign::Added, &plan.contributions_diff.added, "added"),
        (Sign::Removed, &plan.contributions_diff.removed, "removed"),
    ] {
        let mut push = |kind: &str, what: &str, id: &str, title: &str| {
            lines.push(line(
                format!("{kind}-{word}-{id}"),
                sign,
                what,
                title.to_owned(),
            ));
        };
        for x in &c.tabs {
            push("tab", "Tab", &x.id, &x.title);
        }
        for x in &c.panes {
            push("pane", "Side menu pane", &x.id, &x.title);
        }
        for x in &c.commands {
            push("command", "Command", &x.id, &x.title);
        }
        for x in &c.status_items {
            push("status", "Status item", &x.id, &x.id);
        }
        for x in &c.settings {
            push("setting", "Setting", &x.key, &x.title);
        }
    }
    lines
}

/// The line under the commit: `from b2c3d4e · 0.1.0 → 0.2.0 · 3 commits on
/// main`.
pub fn update_meta(plan: &ModUpdatePlan) -> String {
    let mut parts = vec![format!("from {}", short_commit(&plan.from.commit))];
    match plan.version_to.as_deref() {
        Some(to) if to != plan.version_from && !plan.version_from.is_empty() => {
            parts.push(format!("{} → {to}", plan.version_from));
        }
        Some(to) => parts.push(to.to_owned()),
        None => {}
    }
    match plan.commits {
        Some(n) => parts.push(format!(
            "{n} commit{} on {}",
            if n == 1 { "" } else { "s" },
            plan.track
        )),
        None => parts.push(plan.track.clone()),
    }
    parts.join(" · ")
}

impl ModsPage {
    /// The update dialog, when it is open.
    #[cfg(test)]
    pub fn update_dialog(&self) -> Option<&UpdateDialog> {
        self.update.as_ref()
    }

    /// **Update…** (no commit: what upstream offers) and **Roll back to…**
    /// (the previous commit): load the plan and open the dialog.
    pub fn open_update(&mut self, id: String, commit: Option<String>, cx: &mut Context<Self>) {
        self.notice = None;
        self.more = None;
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let name = self
            .mods()
            .iter()
            .find(|m| m.id == id)
            .map_or_else(|| id.clone(), |m| m.name.clone());
        let plan = daemon.read(cx).request::<mm::UpdatePlan>(UpdatePlanParams {
            id: id.clone(),
            commit,
        });
        self.planning = Some(id);
        cx.notify();
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = plan.await;
            let _ = this.update(cx, |this, cx| {
                this.planning = None;
                match result {
                    Ok(plan) => {
                        this.update = Some(UpdateDialog {
                            name,
                            plan,
                            error: None,
                            busy: false,
                        });
                    }
                    Err(e) => this.notice = Some(e.to_string()),
                }
                cx.notify();
            });
        }));
    }

    /// **Update** (or **Roll back**, **… and agree**): send the commit and,
    /// when the plan needs it, the consent hash it showed.
    pub fn apply_update(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.update.as_mut().filter(|d| !d.busy && !d.blocked()) else {
            return;
        };
        dialog.busy = true;
        dialog.error = None;
        let plan = dialog.plan.clone();
        let name = dialog.name.clone();
        let sha = plan
            .needs_consent
            .then(|| plan.consent.as_ref().map(|c| c.consent_sha256.clone()))
            .flatten();
        cx.notify();
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let d = daemon.read(cx);
        let request: Pin<Box<dyn Future<Output = Result<ModInfo, DaemonError>>>> = if plan.rollback
        {
            Box::pin(d.request::<mm::Rollback>(RollbackParams {
                id: plan.id.clone(),
                consent_sha256: sha,
            }))
        } else {
            Box::pin(d.request::<mm::Update>(UpdateParams {
                id: plan.id.clone(),
                commit: plan.to.commit.clone(),
                consent_sha256: sha,
            }))
        };
        let reload = d.request::<mm::UpdatePlan>(UpdatePlanParams {
            id: plan.id.clone(),
            commit: Some(plan.to.commit.clone()),
        });
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let reloaded = match &result {
                Err(e) if e.code() == Some(MOD_CONSENT_MISMATCH) => {
                    Some(reload.await.map_err(|e| e.to_string()))
                }
                _ => None,
            };
            let _ = this.update(cx, |this, cx| {
                match (result, reloaded) {
                    (Ok(_), _) => this.update = None,
                    (Err(_), Some(Ok(plan))) => {
                        this.update = Some(UpdateDialog {
                            name,
                            plan,
                            error: Some(
                                "The mod changed while you were reading. Review it again.".into(),
                            ),
                            busy: false,
                        });
                    }
                    (Err(e), reloaded) => {
                        let why = match reloaded {
                            Some(Err(why)) => why,
                            _ => e.to_string(),
                        };
                        if let Some(dialog) = this.update.as_mut() {
                            dialog.busy = false;
                            dialog.error = Some(why);
                        }
                    }
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    fn cancel_update(&mut self, cx: &mut Context<Self>) {
        self.update = None;
        cx.notify();
    }

    /// **Update…** next to Review changes, for a git mod upstream is ahead
    /// of (or moved away from).
    pub(super) fn update_button(&self, m: &ModInfo, cx: &Context<Self>) -> Option<AnyElement> {
        let pin = m.pin.as_ref()?;
        let up = m.upstream.as_ref()?;
        up.head.as_deref().filter(|h| *h != pin.commit)?;
        let t = cx.tokens();
        let p = &t.palette;
        if self.planning.as_deref() == Some(m.id.as_str()) {
            return Some(
                div()
                    .id(SharedString::from(format!("mod-update-loading-{}", m.id)))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(spinner(
                        SharedString::from(format!("mod-update-spinner-{}", m.id)),
                        px(12.),
                        p.sand.hsla(),
                    ))
                    .child("Fetching…")
                    .into_any_element(),
            );
        }
        let id = m.id.clone();
        Some(
            button(
                SharedString::from(format!("mod-update-{}", m.id)),
                "Update…",
                false,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_update(id.clone(), None, cx)))
            .into_any_element(),
        )
    }

    /// **Roll back to a1b2c3d** in the `⋯` menu, when there is a previous
    /// pin.
    pub(super) fn rollback_item(&self, m: &ModInfo, cx: &Context<Self>) -> Option<AnyElement> {
        let previous = m.previous.as_ref()?;
        let t = cx.tokens();
        let p = &t.palette;
        let (id, commit) = (m.id.clone(), previous.commit.clone());
        let tip = match short_date(&previous.committed_at) {
            Some(date) => format!("Pin {} ({date}) again", previous.commit),
            None => format!("Pin {} again", previous.commit),
        };
        Some(
            div()
                .id(SharedString::from(format!("mod-rollback-{}", m.id)))
                .test_support()
                .px(px(10.))
                .py(px(5.))
                .rounded(px(8.))
                .cursor_pointer()
                .text_size(t.metrics.text_sm)
                .text_color(p.text.hsla())
                .hover(|d| d.bg(p.surface.hsla()))
                .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                .child(format!("Roll back to {}", short_commit(&previous.commit)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_update(id.clone(), Some(commit.clone()), cx)
                }))
                .into_any_element(),
        )
    }

    fn diff_line(&self, prefix: &str, l: &DiffLine, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let (sign, color) = match l.sign {
            Sign::Added => ("+", p.sage),
            Sign::Removed => ("−", p.rose),
            Sign::Changed => ("~", p.sand),
        };
        let text_color = match (l.sign, l.write) {
            (Sign::Removed, _) => p.text_muted,
            (_, true) => p.sand,
            _ => p.text,
        };
        let full = l.text.clone();
        div()
            .id(SharedString::from(format!("{prefix}-{}", l.key)))
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(3.))
            .rounded(px(7.))
            .bg(p.surface.mix(color, 0.10).hsla())
            .text_size(t.metrics.text_sm)
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .font_family(t.metrics.font_mono.clone())
                    .text_color(color.hsla())
                    .child(sign),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(110.))
                    .text_color(p.text_muted.hsla())
                    .child(l.what.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_color(text_color.hsla())
                    .when(l.what == "Runs", |d| {
                        d.font_family(t.metrics.font_mono.clone())
                    })
                    .child(l.text.clone()),
            )
            .tooltip(move |_, cx| tooltip(full.clone(), cx))
            .into_any_element()
    }

    pub(super) fn update_view(&self, d: &UpdateDialog, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let plan = &d.plan;
        let heading = |text: &'static str| {
            div()
                .mt(px(6.))
                .text_size(t.metrics.text_label)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_subtle.hsla())
                .child(text.to_uppercase())
        };
        let title = if plan.rollback {
            format!("Roll back {}?", d.name)
        } else {
            format!("Update {}?", d.name)
        };
        let to = &plan.to;
        let commit_row = div()
            .id("mod-update-commit")
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(9.))
            .bg(p.ground.hsla())
            .text_size(t.metrics.text_sm)
            .child(
                div()
                    .flex_none()
                    .text_color(p.text_muted.hsla())
                    .child("To"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .child(commit_line(to)),
            )
            .tooltip({
                let full = format!("{}\n{}", to.commit, to.subject.clone().unwrap_or_default());
                move |_, cx| tooltip(full.clone(), cx)
            });
        let warnings = plan.warnings.iter().enumerate().map(|(i, w)| {
            div()
                .id(SharedString::from(format!("mod-update-warning-{i}")))
                .test_support()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(t.metrics.text_sm)
                .text_color(p.sand.hsla())
                .child(icon(Icon::CircleAlert, px(13.), p.sand.hsla()))
                .child(div().flex_1().min_w(px(0.)).child(w.clone()))
        });
        let same_repository = (plan.repository_check == RepositoryCheck::Same).then(|| {
            div()
                .id("mod-update-repository")
                .test_support()
                .text_size(t.metrics.text_xs)
                .text_color(p.text_subtle.hsla())
                .child("Same repository as when you installed it.")
        });
        let consent_lines = consent_lines(plan);
        let contribution_lines = contribution_lines(plan);
        let unchanged = consent_lines.is_empty() && !plan.needs_consent;
        let errors: Vec<String> = plan
            .problems
            .iter()
            .filter(|pr| pr.severity == ProblemSeverity::Error)
            .map(|pr| {
                if pr.field.is_empty() {
                    pr.message.clone()
                } else {
                    format!("{} {}", pr.field, pr.message)
                }
            })
            .collect();
        let consent = plan.consent.as_ref().filter(|_| plan.needs_consent);
        let consent_section = consent.map(|c| {
            let chips = chips(c);
            let of = |tone: Tone| chips.iter().filter(|x| x.tone == tone).cloned().collect::<Vec<_>>();
            let (writes, reads, declared) = (of(Tone::Write), of(Tone::Read), of(Tone::Declared));
            let row = |id: &'static str, list: &[Chip]| {
                div()
                    .id(id)
                    .test_support()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(list.iter().map(|x| self.chip("mod-update-chip", x, cx)))
            };
            div()
                .id("mod-update-consent")
                .test_support()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(heading("What you agree to"))
                .child(
                    div()
                        .id("mod-update-run")
                        .test_support()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(9.))
                        .bg(p.ground.hsla())
                        .font_family(t.metrics.font_mono.clone())
                        .text_size(t.metrics.text_sm)
                        .child(run_line(&c.run)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(format!("in {}", tilde(&c.folder))),
                )
                .child(
                    div()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child("Runs as you. It can read and change your files and use the network like any program you start. Coqo only limits what it asks Coqo for."),
                )
                .when(!writes.is_empty(), |d| {
                    d.child(heading("It can change"))
                        .child(row("mod-update-write", &writes))
                })
                .when(!reads.is_empty(), |d| {
                    d.child(heading("It can read")).child(row("mod-update-read", &reads))
                })
                .when(!declared.is_empty(), |d| {
                    d.child(heading("It says it uses"))
                        .child(row("mod-update-declared", &declared))
                })
        });
        let review = match (&plan.compare_url, &plan.range) {
            (Some(url), _) => {
                let url = url.clone();
                Some(
                    button("mod-update-review", "Review changes", false, cx)
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .into_any_element(),
                )
            }
            (None, Some(range)) => {
                let (shown, copied) = (range.clone(), range.clone());
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .id("mod-update-range")
                                .test_support()
                                .text_size(t.metrics.text_xs)
                                .text_color(p.text_muted.hsla())
                                .child(shown),
                        )
                        .child(button("mod-update-copy-range", "Copy", false, cx).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                            },
                        ))
                        .into_any_element(),
                )
            }
            (None, None) => None,
        };
        let blocked = d.blocked();
        let card = popup::popup("mod-update-card", cx)
            .test_support()
            .w(px(580.))
            .max_w(relative_full())
            .max_h(relative_full())
            .overflow_y_scroll()
            .gap(px(8.))
            .px(px(20.))
            .py(px(18.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(commit_row)
            .child(
                div()
                    .id("mod-update-meta")
                    .test_support()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(update_meta(plan)),
            )
            .children(same_repository)
            .children(warnings)
            .child(heading("What it runs and may do"))
            .when(unchanged && errors.is_empty(), |card| {
                card.child(
                    div()
                        .id("mod-update-same")
                        .test_support()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child("Unchanged: the same command, permissions and tools you agreed to."),
                )
            })
            .when(!consent_lines.is_empty(), |card| {
                card.child(
                    div()
                        .id("mod-update-diff")
                        .test_support()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .children(
                            consent_lines
                                .iter()
                                .map(|l| self.diff_line("mod-update", l, cx)),
                        ),
                )
            })
            .when(plan.needs_consent && consent_lines.is_empty(), |card| {
                card.child(
                    div()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child("What it runs or asks for changed since you agreed."),
                )
            })
            .when(!contribution_lines.is_empty(), |card| {
                card.child(heading("Tabs, panes, commands and settings"))
                    .child(
                        div()
                            .id("mod-update-adds")
                            .test_support()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .children(
                                contribution_lines
                                    .iter()
                                    .map(|l| self.diff_line("mod-update", l, cx)),
                            ),
                    )
            })
            .children(consent_section)
            .when(!errors.is_empty(), |card| {
                card.child(
                    warn(cx)
                        .id("mod-update-problems")
                        .test_support()
                        .child(format!(
                            "This commit can't be installed: {}",
                            errors.join(" ")
                        )),
                )
            })
            .when_some(d.error.clone(), |card, e| {
                card.child(warn(cx).id("mod-update-error").test_support().child(e))
            })
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(review)
                    .child(div().flex_1())
                    .when(d.busy, |row| {
                        row.child(spinner("mod-update-busy", px(14.), p.sand.hsla()))
                    })
                    .child(
                        button("mod-update-cancel", "Cancel", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_update(cx))),
                    )
                    .when(!blocked, |row| {
                        row.child(
                            button("mod-update-apply", d.action(), true, cx)
                                .on_click(cx.listener(|this, _, _, cx| this.apply_update(cx))),
                        )
                    }),
            );
        div()
            .id("mod-update")
            .test_support()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .bg(hsla(0., 0., 0., 0.45))
            .child(card)
            .into_any_element()
    }
}
