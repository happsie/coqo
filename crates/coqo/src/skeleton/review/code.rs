// SPDX-License-Identifier: Apache-2.0

//! The stub diff as code (#610): the shown file in a read-only
//! [`CodeEditor`], with the markers and the in-code card of file tabs.
//!
//! - **One file at a time**, as the walkthrough player shows its step's
//!   file: the file bar above the code names it and moves between files;
//!   the outline, **Next unseen** and the cards go to the file they need.
//! - **The text** is the file's [`Doc`]: the unified diff with the steps as
//!   lines of their own. Labels stand in for line numbers (the old and new
//!   numbers and the sign), added and removed lines are tinted as in the
//!   diff, and the code is highlighted per side, as the rows were.
//! - **Markers**: a step's number badge on its line (green when r2 added
//!   it, rose for what it replaced); a decision's ◆ on the line it is
//!   anchored to (sand while open, sage once answered); a comment's bubble;
//!   a pinned question's ◆ over every line of its range. A click opens the
//!   card; the ask button (a bubble on the hovered line, beside its
//!   marker if it has one, also with a card open: #752) comments.
//! - **The open decision** marks its whole range (every line of the
//!   elements it is about) with the walkthrough's outline (#529).
//! - **Seen** counts the lines on screen in the editor.

use coqo_ui::editor::{AskClicked, CodeMarker, MarkerClicked, MenuItem};
use coqo_ui::gpui::StrikethroughStyle;

use super::*;
use crate::files::editor::layer;
use crate::questions::popover::{PopoverEvent, QuestionPopover};

/// Band behind a step's line, and with its card open.
const STEP_BAND: f32 = 0.10;
const STEP_BAND_OPEN: f32 = 0.18;
/// Band behind a decision's line while closed, and its range while open.
const DECISION_BAND: f32 = 0.07;
const DECISION_RANGE: f32 = 0.10;

/// A file's editor and what the review hears from it.
pub(crate) struct FileCode {
    pub(crate) editor: Entity<CodeEditor>,
    _events: Vec<Subscription>,
}

/// What a marker marks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Decision(String),
    Step {
        element: String,
        step: String,
        change: StepChange,
    },
    Comment(u64),
    Question(QuestionId),
}

/// A line to show once the editor is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reveal {
    pub(crate) file: usize,
    pub(crate) line: usize,
    /// Scroll the card's marker near the top, so the card shows below it.
    pub(crate) card: bool,
}

impl SkeletonReview {
    // ---- where things are --------------------------------------------------------

    /// The file row `ix` is in.
    pub(super) fn file_of_row(&self, ix: usize) -> Option<usize> {
        self.rows.rows[..=ix.min(self.rows.rows.len().checked_sub(1)?)]
            .iter()
            .rev()
            .find_map(|r| match r.kind {
                RowKind::Header(fi) | RowKind::Moved(fi) | RowKind::StubEditor(fi) => Some(fi),
                _ => None,
            })
    }

    /// The file and line of the text where a comment at `at` goes.
    pub(super) fn place_of(&self, at: &CommentAt) -> Option<(usize, usize)> {
        match at {
            CommentAt::Line { path, line } => {
                let fi = self.files.iter().position(|f| &f.path == path)?;
                let doc = self.docs.get(fi)?.as_ref()?;
                Some((fi, doc.new_line(&self.files[fi], *line)?))
            }
            CommentAt::Step { step, .. } => self
                .docs
                .iter()
                .enumerate()
                .find_map(|(fi, d)| Some((fi, d.as_ref()?.step_line(step)?))),
        }
    }

    /// The file a card is in.
    fn card_file(&self) -> Option<usize> {
        match self.card.as_ref()? {
            Card::Decision(id) => self.file_of_row(*self.rows.decisions.get(id)?),
            Card::Step {
                element,
                step,
                change,
            } => {
                let s = self.skeleton.as_ref()?;
                let ix = s.elements.iter().position(|e| &e.id == element)?;
                let row = self.rows.rows.iter().position(|r| match &r.kind {
                    RowKind::Ghost(g) => g.element == ix && &g.step == step && g.change == *change,
                    _ => false,
                })?;
                self.file_of_row(row)
            }
            Card::Comment(id) => {
                let c = self.comments.iter().find(|c| c.id == *id)?;
                Some(self.place_of(&c.at)?.0)
            }
            Card::Composer => Some(self.place_of(&self.composer.as_ref()?.at)?.0),
            Card::NewStep => {
                let row = self
                    .rows
                    .rows
                    .iter()
                    .position(|r| matches!(r.kind, RowKind::NewStep { .. }))?;
                self.file_of_row(row)
            }
            Card::Question(id) => {
                let row = *self.rows.questions.get(id)?;
                self.file_of_row(row)
            }
        }
    }

    /// Where the card goes in its file's editor.
    fn card_anchor(&self) -> Option<OverlayAnchor> {
        let key = match self.card.as_ref()? {
            Card::Decision(id) => format!("d:{id}"),
            Card::Step {
                element,
                step,
                change,
            } => format!("s:{element}:{step}:{change:?}"),
            Card::Comment(id) => format!("c:{id}"),
            Card::Question(id) => format!("q:{}", id.0),
            Card::Composer => {
                let (_, line) = self.place_of(&self.composer.as_ref()?.at)?;
                return Some(OverlayAnchor::Lines {
                    start: line,
                    end: line + 1,
                });
            }
            Card::NewStep => {
                let row = self
                    .rows
                    .rows
                    .iter()
                    .position(|r| matches!(r.kind, RowKind::NewStep { .. }))?;
                let fi = self.file_of_row(row)?;
                let line = self.docs.get(fi)?.as_ref()?.line_of_row(row)?;
                return Some(OverlayAnchor::Lines {
                    start: line,
                    end: line + 1,
                });
            }
        };
        self.marker_ids
            .get(&key)
            .copied()
            .map(OverlayAnchor::Marker)
    }

    // ---- navigation ----------------------------------------------------------------

    /// Show file `fi` (its card, if another file's, closes).
    pub(super) fn show_file(&mut self, fi: usize) {
        if fi < self.files.len() {
            self.shown = fi;
        }
    }

    /// Show file `fi`, from the file bar or the outline.
    pub fn open_file(&mut self, fi: usize, window: &mut Window, cx: &mut Context<Self>) {
        if fi != self.shown {
            self.leave_card(window, cx);
        }
        self.show_file(fi);
        cx.notify();
    }

    /// Show line `line` of file `file` (and the card at it, with `card`).
    pub(super) fn show_line(&mut self, file: usize, line: usize, card: bool) {
        self.show_file(file);
        self.reveal = Some(Reveal { file, line, card });
    }

    /// Show the line of row `ix`.
    pub(super) fn show_row(&mut self, ix: usize, card: bool) {
        let Some(fi) = self.file_of_row(ix) else {
            return;
        };
        let line = self
            .docs
            .get(fi)
            .and_then(Option::as_ref)
            .and_then(|d| d.line_of_row(ix))
            .unwrap_or(0);
        self.show_line(fi, line, card);
    }

    /// Go to row `ix`: its file and line. A card in another file closes.
    pub(crate) fn go_to_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(fi) = self.file_of_row(ix)
            && fi != self.shown
        {
            self.leave_card(window, cx);
        }
        self.show_row(ix, false);
        cx.notify();
    }

    // ---- the card ----------------------------------------------------------------

    /// Open `card` (a step, a comment or a question), closing any other.
    pub fn open_card(&mut self, card: Card, window: &mut Window, cx: &mut Context<Self>) {
        if self.card.as_ref() == Some(&card) {
            return;
        }
        self.leave_card(window, cx);
        if let Card::Question(id) = card {
            let Some(store) = self.asked.clone() else {
                return;
            };
            let Some(fi) = self
                .rows
                .questions
                .get(&id)
                .and_then(|&r| self.file_of_row(r))
            else {
                return;
            };
            let (root, path) = (self.files[fi].root, self.files[fi].path.clone());
            let popover = cx.new(|cx| QuestionPopover::new(id, store, root, path, window, cx));
            let closed =
                cx.subscribe_in(&popover, window, |this, _, event, window, cx| match event {
                    PopoverEvent::Close => this.close_card(window, cx),
                });
            self.question = Some((id, popover, closed));
        }
        if let Card::Step { element, .. } = &card {
            self.current = Some(element.clone());
        }
        self.card = Some(card);
        self.rebuild(cx);
        if let Some(fi) = self.card_file() {
            let line = self.card_line(fi).unwrap_or(0);
            self.show_line(fi, line, true);
        }
        cx.notify();
    }

    /// The line of the card's marker in file `fi`.
    fn card_line(&self, fi: usize) -> Option<usize> {
        let doc = self.docs.get(fi)?.as_ref()?;
        match self.card.as_ref()? {
            Card::Step { step, change, .. } => doc.lines.iter().position(
                |l| matches!(&l.kind, DocKind::Step(g) if &g.step == step && g.change == *change),
            ),
            Card::Comment(id) => {
                let c = self.comments.iter().find(|c| c.id == *id)?;
                Some(self.place_of(&c.at)?.1)
            }
            Card::Question(id) => doc.line_of_row(*self.rows.questions.get(id)?),
            Card::Decision(id) => doc.line_of_row(*self.rows.decisions.get(id)?),
            Card::Composer | Card::NewStep => None,
        }
    }

    /// Close the card. A decision's words answer it; a field's text goes.
    pub(super) fn leave_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.card.take() {
            Some(Card::Decision(_)) => self.finish_decision(false, window, cx),
            Some(Card::Composer) => self.composer = None,
            Some(Card::NewStep) | Some(Card::Step { .. }) => self.step_field = None,
            Some(Card::Question(_)) => self.question = None,
            Some(Card::Comment(_)) | None => {}
        }
    }

    /// Close the card (its close button, a second click on its marker).
    pub fn close_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_card(window, cx);
        self.focus_tab_later(cx);
        self.rebuild(cx);
    }

    fn marker_clicked(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.marker_targets.get(&id).cloned() else {
            return;
        };
        let card = match target {
            Target::Decision(d) => {
                if self.open_decision.as_deref() == Some(d.as_str()) {
                    self.close_card(window, cx);
                } else {
                    self.open_decision(&d, window, cx);
                }
                return;
            }
            Target::Step {
                element,
                step,
                change,
            } => Card::Step {
                element,
                step,
                change,
            },
            Target::Comment(c) => Card::Comment(c),
            Target::Question(q) => Card::Question(q),
        };
        if self.card.as_ref() == Some(&card) {
            self.close_card(window, cx);
        } else {
            self.open_card(card, window, cx);
        }
    }

    /// The ask button: comment on the line (a code line of the new side,
    /// or a step).
    fn ask_clicked(&mut self, lines: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.comment_at(self.shown, lines.start) else {
            return;
        };
        if self.skeleton.as_ref().is_some_and(|s| s.state.is_open()) {
            self.open_composer(at, None, window, cx);
        }
    }

    /// Where a comment on line `line` of file `fi`'s text goes.
    fn comment_at(&self, fi: usize, line: usize) -> Option<CommentAt> {
        let s = self.skeleton.as_ref()?;
        let f = self.files.get(fi)?;
        let l = self.docs.get(fi)?.as_ref()?.lines.get(line)?;
        match &l.kind {
            DocKind::Code { line, .. } => Some(CommentAt::Line {
                path: f.path.clone(),
                line: f.lines().get(*line)?.new_line?,
            }),
            DocKind::Step(g) if g.is_current() => Some(CommentAt::Step {
                element: s.elements[g.element].id.clone(),
                step: g.step.clone(),
            }),
            DocKind::Step(_) => None,
        }
    }

    /// "Add a step after this line" (the editor's right-click menu): after
    /// the line with the cursor, when it is a line of a flow's code.
    pub(super) fn add_step_at_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        let line = editor.read(cx).selected_lines(cx).start;
        let place = self
            .docs
            .get(self.shown)
            .and_then(Option::as_ref)
            .and_then(|d| d.lines.get(line))
            .and_then(|l| self.line_step_place(l.row));
        match place {
            Some((element, line)) => self.add_step_after_line(&element, line, window, cx),
            None => {
                self.notice = Some("A step goes on a line of a flow's code.".to_owned());
                cx.notify();
            }
        }
    }

    // ---- the editor's markers, tints and styles -----------------------------------

    /// What marker `id` of the editors marks.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn marker_target(&self, id: u64) -> Option<&Target> {
        self.marker_targets.get(&id)
    }

    fn marker_id(&mut self, key: String, target: Target) -> u64 {
        let next = self.marker_ids.len() as u64 + 1;
        let id = *self.marker_ids.entry(key).or_insert(next);
        self.marker_targets.insert(id, target);
        id
    }

    /// The markers of file `fi`.
    fn markers_of(&mut self, fi: usize, cx: &App) -> Vec<CodeMarker> {
        let (Some(s), Some(doc)) = (
            self.skeleton.clone(),
            self.docs.get(fi).and_then(Option::as_ref),
        ) else {
            return Vec::new();
        };
        let p = cx.tokens().palette.clone();
        let vivid = indicator(&p);
        // A byte range over lines `first..=last` of the text.
        let span = |first: usize, last: usize| {
            let (a, b) = (&doc.lines[first], &doc.lines[last]);
            a.start..b.start + b.len.max(1)
        };
        let mut wanted: Vec<(String, Target, CodeMarker)> = Vec::new();
        // Steps.
        for (li, l) in doc.lines.iter().enumerate() {
            let DocKind::Step(g) = &l.kind else {
                continue;
            };
            let element = s.elements[g.element].id.clone();
            let target = Target::Step {
                element: element.clone(),
                step: g.step.clone(),
                change: g.change,
            };
            let open = self.card.as_ref().is_some_and(|c| {
                matches!(c, Card::Step { element: e, step, change }
                    if *e == element && *step == g.step && *change == g.change)
            });
            let color = match g.change {
                StepChange::Added | StepChange::New => p.green.hsla(),
                StepChange::Removed | StepChange::Old => p.rose.hsla(),
                StepChange::Same => vivid,
            };
            wanted.push((
                format!("s:{element}:{}:{:?}", g.step, g.change),
                target,
                CodeMarker {
                    range: span(li, li),
                    color,
                    label: Some(g.number.to_string().into()),
                    priority: layer::STEP,
                    band: Some(if open { STEP_BAND_OPEN } else { STEP_BAND }),
                    outline: open.then_some(color),
                    ..Default::default()
                },
            ));
        }
        // Decisions.
        for d in &s.decisions {
            let Some(line) = self
                .rows
                .decisions
                .get(&d.id)
                .and_then(|&r| doc.line_of_row(r))
                .filter(|_| {
                    self.rows
                        .decisions
                        .get(&d.id)
                        .and_then(|&r| self.file_of_row(r))
                        == Some(fi)
                })
            else {
                continue;
            };
            if doc.lines.is_empty() {
                continue;
            }
            let line = line.min(doc.lines.len() - 1);
            let answered = d.answer.is_some();
            let open = self.open_decision.as_deref() == Some(d.id.as_str());
            let on_step = matches!(doc.lines[line].kind, DocKind::Step(_));
            let range = if open {
                // Every line it is about (#529), with its own.
                let marked: Vec<usize> = doc
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| self.rows.rows[l.row].range.is_some())
                    .map(|(i, _)| i)
                    .chain([line])
                    .collect();
                let first = marked.iter().copied().min().unwrap_or(line);
                let last = marked.iter().copied().max().unwrap_or(line);
                span(first, last)
            } else {
                span(line, line)
            };
            let color = if answered {
                p.sage.hsla()
            } else {
                p.sand.hsla()
            };
            wanted.push((
                format!("d:{}", d.id),
                Target::Decision(d.id.clone()),
                CodeMarker {
                    range,
                    color,
                    // What waits on the user shows over the step's number.
                    priority: if answered {
                        layer::STEP - 5
                    } else {
                        layer::QUESTION
                    },
                    band: Some(if open {
                        DECISION_RANGE
                    } else if on_step {
                        0.
                    } else {
                        DECISION_BAND
                    }),
                    outline: open.then(|| p.sand.hsla()),
                    ..Default::default()
                },
            ));
        }
        // Pending comments.
        for c in &self.comments {
            let Some((cf, line)) = self.place_of(&c.at) else {
                continue;
            };
            if cf != fi {
                continue;
            }
            wanted.push((
                format!("c:{}", c.id),
                Target::Comment(c.id),
                CodeMarker {
                    range: span(line, line),
                    color: p.sand.hsla(),
                    icon: Some(Icon::MessageCircle),
                    priority: layer::REVIEW_THREAD,
                    band: Some(0.),
                    ..Default::default()
                },
            ));
        }
        // The session's pinned questions: every line of their range.
        let f = &self.files[fi];
        if f.change != Some(skm::ShapeChange::Add) {
            let worktree_path = f.orig_path.as_deref().unwrap_or(&f.path);
            let lines = f.lines();
            for q in self.pinned(cx) {
                if q.root != f.root || q.path != worktree_path {
                    continue;
                }
                let lo = model::to_new(f, q.line).max(1);
                let hi = model::to_new(f, q.end.saturating_sub(1)).max(lo);
                let marked: Vec<usize> = doc
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| match l.kind {
                        DocKind::Code { line, .. } => lines
                            .get(line)
                            .and_then(|d| d.new_line)
                            .is_some_and(|n| n >= lo && n <= hi),
                        DocKind::Step(_) => false,
                    })
                    .map(|(i, _)| i)
                    .collect();
                let (Some(&first), Some(&last)) = (marked.first(), marked.last()) else {
                    continue;
                };
                wanted.push((
                    format!("q:{}", q.id.0),
                    Target::Question(q.id),
                    CodeMarker {
                        range: span(first, last),
                        color: p.sand.hsla(),
                        priority: layer::QUESTION,
                        ..Default::default()
                    },
                ));
            }
        }
        wanted
            .into_iter()
            .map(|(key, target, mut marker)| {
                marker.id = self.marker_id(key, target);
                marker
            })
            .collect()
    }

    /// The tints of file `fi`'s code lines: added and removed, as in the
    /// diff.
    fn tints_of(&self, fi: usize, cx: &App) -> Vec<(Range<usize>, Hsla)> {
        let Some(doc) = self.docs.get(fi).and_then(Option::as_ref) else {
            return Vec::new();
        };
        let p = &cx.tokens().palette;
        let mut out: Vec<(Range<usize>, Hsla)> = Vec::new();
        for (li, l) in doc.lines.iter().enumerate() {
            let color = match l.kind {
                DocKind::Code {
                    kind: LineKind::Added,
                    ..
                } => p.green.alpha(0.11),
                DocKind::Code {
                    kind: LineKind::Removed,
                    ..
                } => p.rose.alpha(0.12),
                _ => continue,
            };
            match out.last_mut() {
                Some((range, c)) if range.end == li && *c == color => range.end = li + 1,
                _ => out.push((li..li + 1, color)),
            }
        }
        out
    }

    /// The highlight styles of file `fi`'s text: each code line's side's
    /// syntax highlights, and a step's words in the UI's weight.
    pub(super) fn doc_styles_of(
        &self,
        fi: usize,
        doc: Option<&Doc>,
        cx: &App,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(doc) = doc else {
            return Vec::new();
        };
        let p = &cx.tokens().palette;
        let file = &self.files[fi];
        let lines = file.lines();
        let styles = self.styles.get(fi);
        let mut out = Vec::new();
        for l in &doc.lines {
            match &l.kind {
                DocKind::Code { line, kind } => {
                    let Some(d) = lines.get(*line) else {
                        continue;
                    };
                    let side = styles.and_then(|st| match kind {
                        LineKind::Removed => st.old.get(d.old_line? as usize - 1),
                        _ => st.new.get(d.new_line? as usize - 1),
                    });
                    for (range, style) in side.into_iter().flatten() {
                        if range.end <= l.len {
                            out.push((l.start + range.start..l.start + range.end, *style));
                        }
                    }
                }
                DocKind::Step(g) => {
                    let struck = doc::struck(g);
                    let color = if struck {
                        p.text_muted.hsla()
                    } else {
                        p.text.hsla()
                    };
                    out.push((
                        l.start + l.indent..l.start + l.len,
                        HighlightStyle {
                            color: Some(color),
                            font_weight: Some(FontWeight::MEDIUM),
                            strikethrough: struck.then(|| StrikethroughStyle {
                                thickness: px(1.),
                                color: Some(color),
                            }),
                            ..Default::default()
                        },
                    ));
                }
            }
        }
        out
    }

    // ---- seen ---------------------------------------------------------------------

    /// The probe keys of what is on screen now: the shown file's lines in
    /// view, and its header's (a file with nothing to read line by line).
    pub fn visible_probes(&self, cx: &App) -> Vec<String> {
        let fi = self.shown;
        let mut out: Vec<String> = self
            .rows
            .rows
            .iter()
            .filter(|r| matches!(r.kind, RowKind::Header(f) | RowKind::Moved(f) if f == fi))
            .filter_map(|r| r.probe.clone())
            .collect();
        if self.stub_edit.as_ref().is_some_and(|e| e.file == fi) {
            return out;
        }
        let (Some(doc), Some(editor)) = (self.docs.get(fi).and_then(Option::as_ref), self.editor())
        else {
            return out;
        };
        let Some(visible) = editor.read(cx).visible_lines(cx) else {
            return out;
        };
        for l in visible.filter_map(|i| doc.lines.get(i)) {
            if let Some(key) = &self.rows.rows[l.row].probe {
                out.push(key.clone());
            }
        }
        out
    }

    // ---- syncing the editor --------------------------------------------------------

    /// Bring the shown file's editor up to date: its text, labels, tints,
    /// styles and markers, the card and a pending reveal. Cheap when nothing
    /// changed (each part is compared first).
    fn sync_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fi = self.shown;
        if self.files.is_empty() || fi >= self.files.len() {
            return;
        }
        // A card whose thing went (a question answered, a comment sent) or
        // is in another file closes.
        if self.card.is_some() && self.card_file() != Some(fi) {
            self.leave_card(window, cx);
        }
        let editing = self.stub_edit.as_ref().is_some_and(|e| e.file == fi);
        let has_doc = self.docs.get(fi).is_some_and(Option::is_some);
        if editing || !has_doc {
            self.drop_overlay(cx);
            return;
        }
        if self.editors.len() < self.files.len() {
            self.editors.resize_with(self.files.len(), || None);
        }
        if self.editors[fi].is_none() {
            let text = self.docs[fi]
                .as_ref()
                .map(|d| d.text.clone())
                .unwrap_or_default();
            let editor = cx.new(|cx| {
                let mut editor = CodeEditor::new(text, window, cx);
                editor.set_read_only(true, cx);
                editor.set_ask_tip(Some("Comment on this line".into()), cx);
                // Every line takes a comment: a step (its badge is a
                // marker) and a decision's line too, with a card open (#752).
                editor.set_ask_beside_markers(true, cx);
                editor
            });
            let events = vec![
                cx.subscribe_in(&editor, window, |this, _, e: &MarkerClicked, window, cx| {
                    this.marker_clicked(e.0, window, cx)
                }),
                cx.subscribe_in(&editor, window, |this, _, e: &AskClicked, window, cx| {
                    this.ask_clicked(e.lines.clone(), window, cx)
                }),
            ];
            self.editors[fi] = Some(FileCode {
                editor,
                _events: events,
            });
        }
        let markers = self.markers_of(fi, cx);
        let tints = self.tints_of(fi, cx);
        let styles = self.doc_styles.get(fi).cloned().unwrap_or_default();
        let (text, labels) = {
            let doc = self.docs[fi].as_ref().expect("has a doc");
            let labels: Vec<SharedString> = doc
                .labels(&self.files[fi])
                .into_iter()
                .map(SharedString::from)
                .collect();
            (doc.text.clone(), labels)
        };
        let open = self.skeleton.as_ref().is_some_and(|s| s.state.is_open());
        let steps_here = self.can_edit() && !self.files[fi].flows.is_empty();
        let editor = self.editors[fi]
            .as_ref()
            .expect("made above")
            .editor
            .clone();
        editor.update(cx, |e, cx| {
            e.replace_text(&text, window, cx);
            e.set_line_labels(Some(labels), window, cx);
            e.set_line_tints(tints, cx);
            e.set_text_styles(styles, cx);
            if e.markers() != markers {
                e.set_markers(markers, cx);
            }
            e.set_ask_enabled(open, cx);
            e.set_menu_items(if steps_here {
                vec![MenuItem::new(
                    "Add a step after this line",
                    super::super::AddStepAfterLine,
                )]
            } else {
                Vec::new()
            });
        });
        // The card.
        let anchor = self.card_anchor();
        let view: Option<coqo_ui::gpui::AnyView> = match (&self.card, anchor) {
            (Some(Card::Question(_)), Some(_)) => {
                self.question.as_ref().map(|(_, p, _)| p.clone().into())
            }
            (Some(_), Some(_)) => {
                let review = cx.entity();
                let card = self
                    .card_view
                    .get_or_insert_with(|| cx.new(|cx| ReviewCard::new(&review, cx)))
                    .clone();
                Some(card.into())
            }
            _ => None,
        };
        match (anchor, view) {
            (Some(anchor), Some(view)) => {
                let at = (fi, anchor, view.entity_id());
                if self.overlay_at != Some(at) {
                    self.drop_overlay(cx);
                    editor.update(cx, |e, cx| e.set_overlay(anchor, view, cx));
                    self.overlay_at = Some(at);
                }
            }
            _ => self.drop_overlay(cx),
        }
        // A pending reveal.
        if let Some(r) = self.reveal.filter(|r| r.file == fi) {
            self.reveal = None;
            editor.update(cx, |e, cx| {
                let at = e.line_start(r.line, cx);
                e.reveal(at..at, window, cx);
                if r.card
                    && let Some(OverlayAnchor::Marker(m)) = anchor
                {
                    e.scroll_marker_to_top(m, cx);
                }
            });
        }
    }

    /// Take the card off the editor that has it.
    fn drop_overlay(&mut self, cx: &mut Context<Self>) {
        if let Some((fi, ..)) = self.overlay_at.take()
            && let Some(Some(code)) = self.editors.get(fi)
        {
            code.editor.update(cx, |e, cx| e.clear_overlay(cx));
        }
    }

    // ---- rendering ------------------------------------------------------------------

    /// The file bar's way between files: "‹ 2 of 5 ›".
    fn render_file_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let n = self.files.len();
        let fi = self.shown;
        let arrow = |id: &'static str,
                     glyph: Icon,
                     to: Option<usize>,
                     tip: &'static str,
                     cx: &mut Context<Self>| {
            div()
                .id(id)
                .test_support()
                .size(px(24.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .when_some(to, |d, to| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(p.surface.hsla()))
                        .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip, cx))
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.open_file(to, window, cx)),
                        )
                })
                .when(to.is_none(), |d| d.opacity(0.35))
                .child(icon(glyph, px(13.), p.text_muted.hsla()))
        };
        div()
            .id("skeleton-file-nav")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .pl(px(8.))
            .child(arrow(
                "skeleton-file-previous",
                Icon::ChevronLeft,
                fi.checked_sub(1),
                "Previous file",
                cx,
            ))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.text_subtle.hsla())
                    .child(format!("{} of {n}", fi + 1)),
            )
            .child(arrow(
                "skeleton-file-next",
                Icon::ChevronRight,
                (fi + 1 < n).then_some(fi + 1),
                "Next file",
                cx,
            ))
            .into_any_element()
    }

    /// The stub diff's pane: the shown file's bar, then its code (or the
    /// stub editor, or a moved file's note).
    pub(super) fn render_pane(
        &mut self,
        s: &Skeleton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_code(window, cx);
        let p = cx.tokens().palette.clone();
        let body_bg = p.ground.alpha(0.55);
        let pane = div()
            .id("skeleton-diff")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(body_bg);
        if self.files.is_empty() {
            return pane
                .child(div().p(px(16.)).text_color(p.text_muted.hsla()).child(
                    if self.error.is_some() {
                        ""
                    } else {
                        "Loading the stubs…"
                    },
                ))
                .into_any_element();
        }
        let fi = self.shown.min(self.files.len() - 1);
        let moved = self
            .rows
            .rows
            .iter()
            .find(|r| matches!(r.kind, RowKind::Moved(f) if f == fi))
            .map(|r| r.decisions.clone());
        let header = match &moved {
            Some(decisions) => self.render_moved(s, fi, decisions.clone(), cx),
            None => self.render_file_header(s, fi, cx),
        };
        let nav = (self.files.len() > 1).then(|| self.render_file_nav(cx));
        let bar = div()
            .flex()
            .items_center()
            .bg(p.panel_raised.hsla())
            .children(nav)
            .child(div().flex_1().min_w_0().child(header));
        let body: AnyElement = if self.stub_edit.as_ref().is_some_and(|e| e.file == fi) {
            self.render_stub_editor(body_bg, cx)
        } else if let Some(Some(code)) = self.editors.get(fi)
            && self.docs.get(fi).is_some_and(Option::is_some)
        {
            div()
                .id("skeleton-code")
                .test_support()
                .flex_1()
                .min_h_0()
                .pt(px(6.))
                .child(code.editor.clone())
                .into_any_element()
        } else {
            // A file that only moves: its bar says all; its decision's card
            // shows under it.
            let card = (matches!(&self.card, Some(Card::Decision(_)))
                && self.card_file() == Some(fi))
            .then(|| {
                let review = cx.entity();
                self.card_view
                    .get_or_insert_with(|| cx.new(|cx| ReviewCard::new(&review, cx)))
                    .clone()
            });
            div()
                .id("skeleton-moved-body")
                .test_support()
                .flex_1()
                .min_h_0()
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .text_size(px(12.5))
                .text_color(p.text_muted.hsla())
                .child("Nothing in the file changes; it only moves.")
                .children(card.map(|c| div().max_w(px(620.)).child(c)))
                .into_any_element()
        };
        pane.child(bar).child(body).into_any_element()
    }
}
