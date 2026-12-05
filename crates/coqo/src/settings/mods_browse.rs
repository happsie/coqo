// SPDX-License-Identifier: Apache-2.0

//! Settings → Mods → **Browse** (#936, ADR 0055, "Browsing mods on
//! GitHub"): the GitHub repositories with the topic `coqo-mods`, searched
//! through the daemon (`mods/search`), which holds the token.
//!
//! Discovery only. The list says Coqo doesn't review the mods; **Open on
//! GitHub** shows the code, and **Install…** fills the git install dialog
//! with `owner/repo` and checks it, which is the same pinned install and
//! consent as typing it.

use std::time::Duration;

use coqo_protocol::methods::mods::{self as mm, ModSearchHit, SearchParams};

use super::*;

/// The wait after the last keystroke before searching.
pub const DEBOUNCE: Duration = Duration::from_millis(400);
/// GitHub lists at most this many results of a search.
const LISTED_AT_MOST: u64 = 1000;
/// The line above the results.
pub const TRUST_LINE: &str = "Mods are made by their authors. Coqo doesn't review them. Look at the code before you install one.";
/// Under a rate limit message when the search was anonymous.
pub const SIGN_IN_HINT: &str = "Signing in to GitHub in Code hosts raises the limit.";
/// When nothing matches.
pub const EMPTY: &str = "No repositories with the coqo-mods topic match.";

/// The Browse list's state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Browse {
    /// The text the results are for.
    pub text: String,
    /// The repositories listed, most stars first.
    pub hits: Vec<ModSearchHit>,
    /// How many repositories match in all.
    pub total: u64,
    /// Pages loaded.
    pub pages: u32,
    /// The last search used a signed-in account.
    pub authenticated: bool,
    /// GitHub's search limit lifts at this time (Unix ms).
    pub rate_limited: Option<i64>,
    /// A search is waiting for the daemon.
    pub loading: bool,
    /// Why the last search failed.
    pub error: Option<String>,
    /// A search was answered at least once.
    pub searched: bool,
    /// Which search is the latest; older answers are dropped.
    seq: u64,
}

impl Browse {
    /// More pages exist.
    pub fn has_more(&self) -> bool {
        (self.hits.len() as u64) < self.total.min(LISTED_AT_MOST) && self.rate_limited.is_none()
    }
}

/// "GitHub's search limit was reached. Try again in 40 s", with the sign-in
/// hint when the search was anonymous (a second line).
pub fn rate_limit_text(reset_at_ms: i64, now_ms: i64, authenticated: bool) -> String {
    let secs = ((reset_at_ms - now_ms).max(0) + 999) / 1000;
    let wait = if secs < 90 {
        format!("{} s", secs.max(1))
    } else {
        format!("{} min", (secs + 59) / 60)
    };
    let mut text = format!("GitHub's search limit was reached. Try again in {wait}.");
    if !authenticated {
        text.push(' ');
        text.push_str(SIGN_IN_HINT);
    }
    text
}

/// Unix milliseconds of an RFC 3339 UTC time (`2026-11-26T09:30:00Z`).
fn rfc3339_ms(s: &str) -> Option<i64> {
    let num = |range: std::ops::Range<usize>| s.get(range)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, min, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    // Days since 1970-01-01 (Howard Hinnant's civil-from-days, inverted).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + min) * 60_000 + sec * 1000)
}

/// "pushed 3 days ago" for an RFC 3339 time.
pub fn pushed_text(pushed_at: &str, now_ms: i64) -> Option<String> {
    let secs = (now_ms - rfc3339_ms(pushed_at)?).max(0) / 1000;
    let plural = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    Some(format!(
        "pushed {}",
        match secs {
            0..3600 => "just now".to_owned(),
            3600..86_400 => format!("{} ago", plural(secs / 3600, "hour")),
            86_400..2_592_000 => format!("{} ago", plural(secs / 86_400, "day")),
            2_592_000..31_536_000 => format!("{} ago", plural(secs / 2_592_000, "month")),
            _ => format!("{} ago", plural(secs / 31_536_000, "year")),
        }
    ))
}

/// `1.2k` for 1,234.
pub fn stars_text(stars: u64) -> String {
    if stars >= 1000 {
        format!("{:.1}k", stars as f64 / 1000.0)
    } else {
        stars.to_string()
    }
}

impl ModsPage {
    /// The Browse list, when it is open.
    #[cfg(test)]
    pub fn browse(&self) -> Option<&Browse> {
        self.browse.as_ref()
    }

    /// Type into the Browse field (tests).
    #[cfg(test)]
    pub fn set_browse_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.browse_input
            .update(cx, |i, cx| i.set_text(text.to_owned(), window, cx));
    }

    /// **Browse**: open the list, or close it.
    pub(super) fn toggle_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = false;
        if self.browse.take().is_some() {
            self._debounce = None;
            cx.notify();
            return;
        }
        self.browse = Some(Browse::default());
        let focus = coqo_ui::gpui::Focusable::focus_handle(self.browse_input.read(cx), cx);
        window.focus(&focus, cx);
        self.search(1, false, cx);
        cx.notify();
    }

    pub(super) fn close_browse(&mut self, cx: &mut Context<Self>) {
        if self.browse.take().is_some() {
            self._debounce = None;
            cx.notify();
        }
    }

    /// The field changed: search 400 ms after the last keystroke.
    pub(super) fn browse_typed(&mut self, cx: &mut Context<Self>) {
        if self.browse.is_none() {
            return;
        }
        self._debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                this.search(1, false, cx);
            });
        }));
    }

    /// Search for what the field says now: `page` onwards when `append`,
    /// else page 1 (replacing the list).
    pub(super) fn search(&mut self, page: u32, append: bool, cx: &mut Context<Self>) {
        let text = self.browse_input.read(cx).text(cx).trim().to_owned();
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let Some(browse) = self.browse.as_mut() else {
            return;
        };
        browse.seq += 1;
        browse.loading = true;
        browse.error = None;
        let seq = browse.seq;
        let request = daemon.read(cx).request::<mm::Search>(SearchParams {
            text: (!text.is_empty()).then(|| text.clone()),
            page: Some(page),
        });
        self._search = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                let Some(browse) = this.browse.as_mut().filter(|b| b.seq == seq) else {
                    return;
                };
                browse.loading = false;
                browse.searched = true;
                match result {
                    Ok(answer) => {
                        browse.authenticated = answer.authenticated;
                        browse.rate_limited = answer.rate_limited.map(|r| r.reset_at);
                        if browse.rate_limited.is_none() {
                            if !append {
                                browse.hits.clear();
                                browse.pages = 0;
                            }
                            browse.hits.extend(answer.results);
                            browse.total = answer.total;
                            browse.pages = page;
                            browse.text = text;
                        } else if !append {
                            browse.hits.clear();
                            browse.total = 0;
                            browse.pages = 0;
                            browse.text = text;
                        }
                    }
                    Err(e) => browse.error = Some(e.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// **More**: the next page.
    fn more_results(&mut self, cx: &mut Context<Self>) {
        let Some(b) = self.browse.as_ref().filter(|b| !b.loading) else {
            return;
        };
        let next = b.pages + 1;
        self.search(next, true, cx);
    }

    /// The installed list changed: the results say which are installed, so
    /// ask again (the daemon answers from its memory) for the pages shown.
    pub(super) fn refresh_browse(&mut self, cx: &mut Context<Self>) {
        let Some(b) = self.browse.as_ref().filter(|b| b.searched && !b.loading) else {
            return;
        };
        // Only page 1 is cheap to repeat; later pages keep their old mark
        // until the list is searched again.
        if b.pages == 1 {
            self.search(1, false, cx);
        }
    }

    /// **Install…** on a result: the git install dialog, filled with
    /// `owner/repo` and checked.
    pub(super) fn install_result(
        &mut self,
        full_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        self.git = Some(GitForm::default());
        self.git_ref
            .update(cx, |i, cx| i.set_text(String::new(), window, cx));
        self.git_folder
            .update(cx, |i, cx| i.set_text(String::new(), window, cx));
        self.git_source
            .update(cx, |i, cx| i.set_text(full_name.to_owned(), window, cx));
        self.check_git(cx);
    }

    fn hit_row(&self, hit: &ModSearchHit, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("browse-{what}-{}", hit.full_name));
        let now = crate::alerts::now_ms();
        let badge = |id: SharedString, text: String, tone| {
            div()
                .id(id)
                .test_support()
                .flex_none()
                .px(px(7.))
                .py(px(1.))
                .rounded(px(7.))
                .text_size(t.metrics.text_label)
                .font_weight(FontWeight::BOLD)
                .bg(p.surface.mix(tone, 0.16).hsla())
                .text_color(tone.hsla())
                .child(text)
        };
        let tip = {
            let mut lines = vec![hit.full_name.clone()];
            lines.extend(hit.description.clone());
            lines.push(format!(
                "{} stars · default branch {}",
                hit.stars, hit.default_branch
            ));
            lines.extend(
                hit.pushed_at
                    .as_deref()
                    .and_then(|d| short_date(d).map(|d| format!("last pushed {d}"))),
            );
            lines.join("\n")
        };
        let (open_url, install_name) = (hit.html_url.clone(), hit.full_name.clone());
        div()
            .id(id("row"))
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(7.))
            .rounded(px(10.))
            .bg(p.surface.hsla())
            .text_size(t.metrics.text_sm)
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .child(
                div()
                    .id(id("name"))
                    .test_support()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(hit.full_name.clone()),
            )
            .when(hit.archived, |d| {
                d.child(badge(id("archived"), "Archived".into(), p.sand))
            })
            .when_some(hit.installed.as_ref(), |d, installed| {
                d.child(badge(
                    id("installed"),
                    format!("Installed · {}", short_commit(&installed.commit)),
                    p.green,
                ))
            })
            .child(
                div()
                    .id(id("description"))
                    .test_support()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_color(p.text_muted.hsla())
                    .child(hit.description.clone().unwrap_or_default()),
            )
            .child(
                div()
                    .id(id("stars"))
                    .test_support()
                    .flex_none()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(format!("★ {}", stars_text(hit.stars))),
            )
            .when_some(
                hit.pushed_at.as_deref().and_then(|d| pushed_text(d, now)),
                |d, text| {
                    d.child(
                        div()
                            .id(id("pushed"))
                            .test_support()
                            .flex_none()
                            .text_size(t.metrics.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(text),
                    )
                },
            )
            .child(
                button(id("open"), "Open on GitHub", false, cx)
                    .on_click(move |_, _, cx| cx.open_url(&open_url)),
            )
            .when(hit.installed.is_none(), |d| {
                d.child(
                    button(id("install"), "Install…", true, cx).on_click(cx.listener(
                        move |this, _, window, cx| this.install_result(&install_name, window, cx),
                    )),
                )
            })
            .into_any_element()
    }

    /// The Browse list: the field, the trust line, one row per repository.
    pub(super) fn browse_view(&self, b: &Browse, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let rows: Vec<AnyElement> = b.hits.iter().map(|h| self.hit_row(h, cx)).collect();
        let empty = b.searched
            && !b.loading
            && b.error.is_none()
            && b.rate_limited.is_none()
            && rows.is_empty();
        div()
            .id("mod-browse")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("mod-browse-field")
                            .test_support()
                            .flex_1()
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(9.))
                            .bg(p.ground.hsla())
                            .border_1()
                            .border_color(p.border.hsla())
                            .text_size(t.metrics.text_sm)
                            .child(self.browse_input.clone()),
                    )
                    .when(b.loading, |d| {
                        d.child(spinner("mod-browse-spinner", px(14.), p.sand.hsla()))
                    })
                    .child(
                        button("mod-browse-close", "Close", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.close_browse(cx))),
                    ),
            )
            .child(
                div()
                    .id("mod-browse-trust")
                    .test_support()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(TRUST_LINE),
            )
            .when_some(b.rate_limited, |d, reset| {
                d.child(
                    page_warn(cx)
                        .id("mod-browse-limit")
                        .test_support()
                        .child(rate_limit_text(
                            reset,
                            crate::alerts::now_ms(),
                            b.authenticated,
                        )),
                )
            })
            .when_some(b.error.clone(), |d, e| {
                d.child(page_warn(cx).id("mod-browse-error").test_support().child(e))
            })
            .when(empty, |d| {
                d.child(
                    div()
                        .id("mod-browse-empty")
                        .test_support()
                        .text_color(p.text_muted.hsla())
                        .child(EMPTY),
                )
            })
            .children(rows)
            .when(b.has_more() && b.error.is_none(), |d| {
                d.child(
                    div().flex().child(
                        button("mod-browse-more", "More", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.more_results(cx))),
                    ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "mods_browse_tests.rs"]
mod tests;
