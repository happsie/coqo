// SPDX-License-Identifier: Apache-2.0

//! Tool call rows (#603): one line each, live while the call runs.
//!
//! - **Running** (a spinner and "running · 12s"), **pending** ("pending ·
//!   3s") and **background** ("in background · 4m 10s") calls tick once a
//!   second. The elapsed time counts from when the daemon first recorded the
//!   call (`ToolCall::at`), on the daemon's clock, never the agent's.
//! - **Command output** the agent shows as a terminal (`ToolCall::output`,
//!   #212) shows its last lines under a running row, and as a terminal
//!   block with ANSI colours and the exit code when the row is expanded.
//! - **Subagents:** calls that ran under another call (`ToolCall::parent`)
//!   are listed in that call's row: "n tool calls", the latest one under the
//!   row while it runs, and every one with the call's report when it is
//!   expanded. An agent that doesn't say which call a call ran under gets a
//!   flat list.
//!
//! Everything is decided from ACP's tool-call model (kind, status, content,
//! output, parent), never from tool names (`docs/design/chat.md`, "Agent
//! neutrality").

use std::ops::Range;

use coqo_protocol::methods::agents::{ContentBlock, ToolCallContent, ToolCallStatus, ToolKind};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, ElementId, FontWeight, HighlightStyle, InteractiveElement as _,
        IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledText,
        div, prelude::FluentBuilder as _, px,
    },
    text::markdown,
    widgets::{Icon, TestSupportExt as _, icon, spinner, tooltip},
};

use super::{ChatTab, kind_icon, one_line, tool_title};
use crate::chat::{
    OpenLocation, OpenTerminal,
    ansi::{self, Color, Styled},
    tool_text,
    transcript::{Live, ToolEntry, block_text},
};

/// Lines of output an expanded tool call shows.
const MAX_OUTPUT_LINES: usize = 40;
/// Lines of output under a running row.
const TAIL_LINES: usize = 3;

/// An elapsed time: "12s", "1m 05s", "1h 02m".
pub(crate) fn elapsed(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    }
}

/// What a tool call's row says while it runs, at `now` (ms since the Unix
/// epoch): "running · 12s", "pending · 3s", "in background · 4m 10s".
/// `None` once it is done.
pub(crate) fn live_label(tool: &ToolEntry, now: i64) -> Option<String> {
    let word = match tool.live() {
        Live::Running => "running",
        Live::Pending => "pending",
        Live::Background => "in background",
        Live::Done => return None,
    };
    Some(match tool.started_at {
        Some(start) => format!("{word} · {}", elapsed(now - start)),
        None => word.to_owned(),
    })
}

/// "1 tool call", "3 tool calls".
/// Web links a tool call's result gives, shown on its row (#1115).
const MAX_LINKS: usize = 3;

/// The `http(s)` links in a tool call's result, to open in the browser
/// (#1115): its resource links, and for a tool of kind `other` (MCP tools,
/// such as an Artifact publish returning its claude.ai page) the URLs in its
/// text. Reads, searches and fetches quote pages and files, so their text is
/// not scanned. At most [`MAX_LINKS`], without repeats.
pub(crate) fn web_links(call: &coqo_protocol::methods::agents::ToolCall) -> Vec<String> {
    let web = |s: &str| s.starts_with("https://") || s.starts_with("http://");
    let mut links: Vec<String> = Vec::new();
    for c in &call.content {
        let ToolCallContent::Content { content } = c else {
            continue;
        };
        let found: Vec<String> = match content {
            ContentBlock::ResourceLink { uri, .. } if web(uri) => vec![uri.clone()],
            ContentBlock::Text { text } if call.kind == ToolKind::Other => text
                .split(|ch: char| ch.is_whitespace() || "<>\"'`()[]{}".contains(ch))
                .map(|w| w.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_']))
                .filter(|w| web(w) && w.len() > "https://".len())
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        for link in found {
            if links.len() < MAX_LINKS && !links.contains(&link) {
                links.push(link);
            }
        }
    }
    links
}

fn calls_label(n: usize) -> String {
    if n == 1 {
        "1 tool call".to_owned()
    } else {
        format!("{n} tool calls")
    }
}

/// The last `n` lines of `styled` (a trailing newline ends the last line).
fn last_lines(styled: &Styled, n: usize) -> Styled {
    let text = styled.text.trim_end_matches('\n');
    let start = text
        .rmatch_indices('\n')
        .nth(n.saturating_sub(1))
        .map_or(0, |(i, _)| i + 1);
    // Blank lines above the tail say nothing.
    let start = start + (text[start..].len() - text[start..].trim_start_matches('\n').len());
    slice(styled, start..text.len())
}

/// `range` of `styled`, its runs shifted to match.
fn slice(styled: &Styled, range: Range<usize>) -> Styled {
    Styled {
        text: styled.text[range.clone()].to_owned(),
        runs: styled
            .runs
            .iter()
            .filter_map(|(r, style)| {
                let (start, end) = (r.start.max(range.start), r.end.min(range.end));
                (start < end).then(|| (start - range.start..end - range.start, *style))
            })
            .collect(),
    }
}

impl ChatTab {
    /// Output text with its colours.
    fn styled_output(&self, styled: Styled, cx: &Context<Self>) -> StyledText {
        let p = &cx.tokens().palette;
        let highlights = styled
            .runs
            .iter()
            .map(|(range, style)| {
                let color = style.fg.map(|c| {
                    match c {
                        Color::Black => p.text_subtle,
                        Color::Red => p.rose,
                        Color::Green => p.green,
                        Color::Yellow => p.sand,
                        Color::Blue => p.blue,
                        Color::Magenta => p.lavender,
                        Color::Cyan => p.sage,
                        Color::White => p.text,
                    }
                    .hsla()
                });
                (
                    range.clone(),
                    HighlightStyle {
                        color,
                        font_weight: style.bold.then_some(FontWeight::BOLD),
                        fade_out: style.dim.then_some(0.4),
                        ..HighlightStyle::default()
                    },
                )
            })
            .collect::<Vec<_>>();
        StyledText::new(styled.text).with_highlights(highlights)
    }

    /// A spinner: the loader glyph, turning.
    fn spinner(id: impl Into<ElementId>, size: f32, cx: &Context<Self>) -> AnyElement {
        spinner(id, px(size), cx.tokens().palette.blue.hsla()).into_any_element()
    }

    /// The right side of a tool call's row: how it is going.
    fn tool_status(&self, ix: usize, tool: &ToolEntry, cx: &Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let call = &tool.call;
        if let Some(label) = live_label(tool, (self.clock)()) {
            let live = tool.live();
            return div()
                .id(("chat-tool-live", ix))
                .test_support()
                .flex()
                .items_center()
                .gap_1()
                .flex_none()
                .text_color(if live == Live::Pending {
                    p.text_subtle.hsla()
                } else {
                    p.blue.hsla()
                })
                .when(live != Live::Pending, |d| {
                    d.child(Self::spinner(("chat-tool-spinner", ix), 12., cx))
                })
                .child(label)
                .into_any_element();
        }
        let (added, removed) = tool.counts();
        match call.status {
            ToolCallStatus::Failed => div()
                .flex()
                .items_center()
                .gap_1()
                .text_color(p.rose.hsla())
                .child(icon(Icon::CircleX, px(12.), p.rose.hsla()))
                .child("failed")
                .into_any_element(),
            _ if !tool.diffs.is_empty() => div()
                .flex()
                .gap_2()
                .child(div().text_color(p.green.hsla()).child(format!("+{added}")))
                .when(removed > 0, |d| {
                    d.child(div().text_color(p.rose.hsla()).child(format!("−{removed}")))
                })
                .into_any_element(),
            // Nothing will report its end any more.
            ToolCallStatus::Pending | ToolCallStatus::InProgress => div()
                .text_color(p.text_subtle.hsla())
                .child("stopped")
                .into_any_element(),
            ToolCallStatus::Completed => {
                icon(Icon::Check, px(12.), p.sage.hsla()).into_any_element()
            }
        }
    }

    pub(super) fn render_tool(
        &self,
        ix: usize,
        tool: &ToolEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let call = &tool.call;
        let open = self.expanded.contains(&ix);
        let live = tool.live();
        let title = tool_title(call);
        // An agent's command in a daemon terminal: open it in a tab, from
        // the row itself, so a running command is one click away.
        let terminals: Vec<u64> = call
            .content
            .iter()
            .filter_map(|c| match c {
                ToolCallContent::Terminal { terminal_id } => terminal_id.parse().ok(),
                _ => None,
            })
            .collect();
        let terminals = terminals.into_iter().enumerate().map(|(n, id)| {
            let focus = self.focus.clone();
            div()
                .id(ElementId::Name(format!("chat-terminal-{ix}-{n}").into()))
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .h(m.control_height_sm)
                .px(px(6.))
                .rounded(px(6.))
                .text_color(p.blue.hsla())
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_selected.hsla()))
                .child(icon(Icon::Terminal, px(12.), p.blue.hsla()))
                .child("Open terminal")
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    window.focus(&focus, cx);
                    window.dispatch_action(Box::new(OpenTerminal { id }), cx);
                })
        });
        // Web links in its result (an Artifact's page, say): open them in
        // the browser (#1115), from the row; the full address is in the
        // tooltip.
        let links = web_links(call)
            .into_iter()
            .enumerate()
            .map(|(n, url)| {
                let label = url
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .to_owned();
                let tip = url.clone();
                div()
                    .id(ElementId::Name(format!("chat-tool-link-{ix}-{n}").into()))
                    .test_support()
                    .flex()
                    .flex_shrink(1.)
                    .items_center()
                    .gap_1()
                    .min_w(px(40.))
                    .max_w(px(220.))
                    .h(m.control_height_sm)
                    .px(px(6.))
                    .rounded(px(6.))
                    .text_color(p.blue.hsla())
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_selected.hsla()))
                    .child(
                        div()
                            .flex_none()
                            .child(icon(Icon::Globe, px(12.), p.blue.hsla())),
                    )
                    .child(div().min_w_0().truncate().child(label))
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    })
            })
            .collect::<Vec<_>>();
        // One line: what, then how it went on the right.
        let header = div()
            .id(("chat-tool", ix))
            .test_support()
            .flex()
            .items_center()
            .gap_3()
            .h(px(26.))
            .px(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|s| s.bg(p.surface.hsla()))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        px(12.),
                        p.text_subtle.hsla(),
                    ))
                    .child(icon(kind_icon(call.kind), px(13.), p.text_muted.hsla()))
                    .child(
                        div()
                            .id(("chat-tool-title", ix))
                            .test_support()
                            .min_w_0()
                            .truncate()
                            .child(one_line(&title))
                            .tooltip(move |_, cx| tooltip(title.clone(), cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_3()
                    .flex_shrink(1.)
                    .min_w_0()
                    .children(terminals)
                    .children(links)
                    .when(!tool.children.is_empty(), |d| {
                        d.child(
                            div()
                                .id(("chat-tool-calls", ix))
                                .test_support()
                                .flex_none()
                                .text_color(p.text_subtle.hsla())
                                .child(calls_label(tool.children.len())),
                        )
                    })
                    .child(div().flex_none().child(self.tool_status(ix, tool, cx))),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)));

        let mut card = div()
            .flex()
            .flex_col()
            .text_color(p.text_muted.hsla())
            .font_family(m.font_mono.clone())
            .text_size(px(12.))
            .child(header);
        let output = call.output.as_ref().filter(|o| !o.text.is_empty());
        if !open && live.runs() {
            // While it runs: the output's last lines, else what its subagent
            // does now.
            if let Some(output) = output {
                let tail = last_lines(&ansi::parse(&output.text), TAIL_LINES);
                card = card.child(
                    div()
                        .id(("chat-tool-tail", ix))
                        .test_support()
                        .ml(px(26.))
                        .mt(px(2.))
                        .mb(px(4.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(p.surface.hsla())
                        .text_color(p.text_muted.hsla())
                        .text_size(px(11.5))
                        .child(self.styled_output(tail, cx)),
                );
            } else if let Some(latest) = tool.children.last() {
                // Its status ends in the parent's status column.
                card = card.child(
                    div()
                        .pl(px(46.))
                        .pr(px(6.))
                        .py(px(2.))
                        .child(self.render_child(ix, tool.children.len() - 1, latest, cx)),
                );
            }
        }
        if open {
            card = card.child(self.render_tool_body(ix, tool, cx));
        }
        card.into_any_element()
    }

    /// An expanded tool call: its locations, diffs, the calls that ran
    /// under it, its content and its output.
    fn render_tool_body(&self, ix: usize, tool: &ToolEntry, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let m = cx.tokens().metrics.clone();
        let call = &tool.call;
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .pl(px(26.))
            .pt(px(4.))
            .pb(px(6.));
        if !call.locations.is_empty() {
            body = body.child(div().flex().flex_wrap().gap_3().children(
                call.locations.iter().enumerate().map(|(n, loc)| {
                    let label = match loc.line {
                        Some(line) => format!("{}:{line}", self.relative(&loc.path)),
                        None => self.relative(&loc.path).to_owned(),
                    };
                    let action = OpenLocation {
                        path: loc.path.clone(),
                        line: loc.line,
                        end: None,
                    };
                    let focus = self.focus.clone();
                    div()
                        .id(ElementId::Name(format!("chat-location-{ix}-{n}").into()))
                        .test_support()
                        .text_color(p.blue.hsla())
                        .cursor_pointer()
                        .child(label)
                        .on_click(move |_, window, cx| {
                            window.focus(&focus, cx);
                            window.dispatch_action(Box::new(action.clone()), cx);
                        })
                }),
            ));
        }
        for diff in &tool.diffs {
            body = body.child(self.render_diff_on(diff, cx.tokens().palette.surface.hsla(), cx));
        }
        if !tool.children.is_empty() {
            body = body.child(
                div()
                    .id(("chat-subagent", ix))
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .pl(px(26.))
                    .children(
                        tool.children
                            .iter()
                            .enumerate()
                            .map(|(n, child)| self.render_child(ix, n, child, cx)),
                    ),
            );
        }
        let text: Vec<String> = call
            .content
            .iter()
            .filter_map(|c| match c {
                ToolCallContent::Content { content } => Some(block_text(content)),
                ToolCallContent::Terminal { .. } | ToolCallContent::Diff { .. } => None,
            })
            .filter(|t| !t.trim().is_empty())
            .collect();
        if !text.is_empty() {
            if tool.children.is_empty()
                && matches!(call.kind, ToolKind::Think | ToolKind::SwitchMode)
            {
                // Reasoning or a plan: prose, written as markdown.
                body = body.child(
                    div()
                        .id(("chat-tool-prose", ix))
                        .test_support()
                        .font_family(m.font_ui.clone())
                        .text_size(m.text_sm)
                        .child(markdown(("chat-tool-md", ix), text.join("\n\n"))),
                );
            } else if tool.children.is_empty() {
                // Each block on its own, so one's fence or numbering doesn't
                // run into the next.
                for (n, text) in text.iter().enumerate() {
                    body = body.child(self.output_block(ix, n, text, cx));
                }
            } else if tool.live() == Live::Done {
                let text = text.join("\n");
                // A subagent's report.
                body = body.child(
                    div()
                        .id(("chat-subagent-report", ix))
                        .test_support()
                        .pt_2()
                        .border_t_1()
                        .border_color(p.border.hsla())
                        .font_family(m.font_ui.clone())
                        .text_size(m.text_sm)
                        .child(markdown(("chat-subagent-md", ix), text)),
                );
            }
        }
        if let Some(output) = &call.output {
            body = body.child(self.render_output(ix, tool, output, cx));
        }
        body.into_any_element()
    }

    /// A command's output as a terminal block: its last lines with their
    /// colours, then how it ended.
    fn render_output(
        &self,
        ix: usize,
        tool: &ToolEntry,
        output: &coqo_protocol::methods::agents::ToolOutput,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let styled = ansi::parse(&output.text);
        let lines = styled.text.trim_end_matches('\n').lines().count();
        let shown = last_lines(&styled, MAX_OUTPUT_LINES);
        let took = match (tool.started_at, tool.ended_at) {
            (Some(start), Some(end)) => Some(elapsed(end - start)),
            _ => None,
        };
        let footer = match output.exit {
            Some(exit) => {
                let mut parts = vec![match exit.code {
                    Some(code) => format!("Exit code {code}"),
                    None => "Ended".to_owned(),
                }];
                parts.extend(took);
                Some((parts.join(" · "), exit.code.is_some_and(|c| c != 0)))
            }
            None => live_label(tool, (self.clock)()).map(|l| (l, false)),
        };
        div()
            .id(("chat-tool-output", ix))
            .test_support()
            .flex()
            .flex_col()
            .gap_1()
            .p(px(10.))
            .rounded(px(8.))
            .bg(p.surface.hsla())
            .text_color(p.text_muted.hsla())
            .when(lines > MAX_OUTPUT_LINES, |d| {
                d.child(
                    div()
                        .text_color(p.text_subtle.hsla())
                        .child(format!("… {} earlier lines", lines - MAX_OUTPUT_LINES)),
                )
            })
            .when(!shown.text.is_empty(), |d| {
                d.child(
                    div()
                        .whitespace_normal()
                        .child(self.styled_output(shown, cx)),
                )
            })
            .when_some(footer, |d, (footer, failed)| {
                d.child(
                    div()
                        .text_color(if failed {
                            p.rose.hsla()
                        } else {
                            p.text_subtle.hsla()
                        })
                        .child(footer),
                )
            })
            .into_any_element()
    }

    /// A tool's text content, laid out as output ([`tool_text::format`]):
    /// its first [`MAX_OUTPUT_LINES`] lines, line numbers dim.
    fn output_block(&self, ix: usize, n: usize, text: &str, cx: &Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let formatted = tool_text::format(text);
        let lines = formatted.text.lines().count();
        let end = formatted
            .text
            .match_indices('\n')
            .nth(MAX_OUTPUT_LINES.saturating_sub(1))
            .map_or(formatted.text.len(), |(i, _)| i);
        let dim = HighlightStyle {
            color: Some(p.text_subtle.hsla()),
            ..HighlightStyle::default()
        };
        let gutter = formatted
            .gutter
            .iter()
            .filter(|r| r.end <= end)
            .map(|r| (r.clone(), dim))
            .collect::<Vec<_>>();
        let shown = StyledText::new(formatted.text[..end].to_owned()).with_highlights(gutter);
        div()
            .id(ElementId::Name(format!("chat-tool-text-{ix}-{n}").into()))
            .test_support()
            .p(px(10.))
            .rounded(px(8.))
            .bg(p.surface.hsla())
            .text_color(p.text_muted.hsla())
            .child(shown)
            .when(lines > MAX_OUTPUT_LINES, |d| {
                d.child(
                    div()
                        .pt_1()
                        .text_color(p.text_subtle.hsla())
                        .child(format!("… {} more lines", lines - MAX_OUTPUT_LINES)),
                )
            })
            .into_any_element()
    }

    /// One call that ran under another: a status glyph, its kind and title,
    /// and its elapsed time while it runs.
    fn render_child(
        &self,
        ix: usize,
        n: usize,
        child: &ToolEntry,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let id = format!("chat-tool-child-{ix}-{n}");
        let glyph = match child.live() {
            Live::Running | Live::Background => {
                Self::spinner(ElementId::Name(format!("{id}-spinner").into()), 11., cx)
            }
            Live::Pending => icon(Icon::Circle, px(11.), p.text_subtle.hsla()).into_any_element(),
            Live::Done => match child.call.status {
                ToolCallStatus::Failed => {
                    icon(Icon::CircleX, px(11.), p.rose.hsla()).into_any_element()
                }
                ToolCallStatus::Completed => {
                    icon(Icon::Check, px(11.), p.sage.hsla()).into_any_element()
                }
                _ => icon(Icon::Circle, px(11.), p.text_subtle.hsla()).into_any_element(),
            },
        };
        let title = tool_title(&child.call);
        let title_id = format!("{id}-title");
        // A running call's time in the colour its parent's status has.
        let label_color = if child.live().runs() {
            p.blue
        } else {
            p.text_subtle
        };
        div()
            .id(ElementId::Name(id.into()))
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .text_color(p.text_muted.hsla())
            .child(glyph)
            .child(icon(
                kind_icon(child.call.kind),
                px(12.),
                p.text_subtle.hsla(),
            ))
            .child(
                div()
                    .id(ElementId::Name(title_id.into()))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(one_line(&title))
                    .tooltip(move |_, cx| tooltip(title.clone(), cx)),
            )
            .when_some(live_label(child, (self.clock)()), |d, label| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(label_color.hsla())
                        .child(label),
                )
            })
            .into_any_element()
    }
}

impl ChatTab {
    /// While a tool call runs, redraws once a second for its elapsed time.
    pub(super) fn tick_while_tools_run(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() || !self.transcript.has_live_tools() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let running = this.update(cx, |this, cx| {
                    let running = this.transcript.has_live_tools();
                    if running {
                        cx.notify();
                    } else {
                        this.ticker = None;
                    }
                    running
                });
                if !matches!(running, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// Fixes the clock the elapsed times read.
    #[cfg(test)]
    pub fn set_clock(&mut self, now: i64) {
        self.clock = std::rc::Rc::new(move || now);
    }

    /// Expands entry `ix`, as a click on it does.
    #[cfg(test)]
    pub fn expand(&mut self, ix: usize) {
        self.expanded.insert(ix);
    }

    /// What tool call entry `ix`'s row says while it runs.
    #[cfg(test)]
    pub fn tool_live_label(&self, ix: usize) -> Option<String> {
        match self.transcript.entries.get(ix)? {
            crate::chat::transcript::Entry::Tool(tool) => live_label(tool, (self.clock)()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_times_read_short() {
        assert_eq!(elapsed(-5), "0s");
        assert_eq!(elapsed(12_400), "12s");
        assert_eq!(elapsed(75_000), "1m 15s");
        assert_eq!(elapsed(3_725_000), "1h 02m");
    }

    #[test]
    fn a_tools_result_links_open_in_the_browser() {
        use coqo_protocol::methods::agents::ToolCall;
        let text = |t: &str| ToolCallContent::Content {
            content: ContentBlock::text(t),
        };
        // An Artifact publish (an MCP tool, kind `other`): its page's link,
        // once, without the punctuation around it.
        let publish = ToolCall {
            title: "claude-artifacts: publish_version".into(),
            content: vec![
                text(
                    "Published (https://claude.ai/artifact/abc-123). \
                     Open <https://claude.ai/artifact/abc-123> or file:///tmp/x.",
                ),
                ToolCallContent::Content {
                    content: ContentBlock::ResourceLink {
                        uri: "https://example.com/page".into(),
                        name: "page".into(),
                        mime_type: None,
                        size: None,
                    },
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            web_links(&publish),
            [
                "https://claude.ai/artifact/abc-123",
                "https://example.com/page"
            ]
        );
        // A fetch quotes a page: its text is not scanned.
        let fetch = ToolCall {
            kind: ToolKind::Fetch,
            content: vec![text("see https://example.com/a")],
            ..Default::default()
        };
        assert!(web_links(&fetch).is_empty());
    }

    #[test]
    fn the_tail_is_the_last_lines_with_their_colours() {
        let styled = ansi::parse("one\ntwo\n\u{1b}[31mthree\u{1b}[0m\nfour\n");
        let tail = last_lines(&styled, 2);
        assert_eq!(tail.text, "three\nfour");
        assert_eq!(tail.runs.len(), 1);
        assert_eq!(tail.runs[0].0, 0..5);
        assert_eq!(last_lines(&styled, 9).text, "one\ntwo\nthree\nfour");
        let blank = ansi::parse("one\n\nVITE ready\nLocal\n");
        assert_eq!(last_lines(&blank, 3).text, "VITE ready\nLocal");
    }
}
