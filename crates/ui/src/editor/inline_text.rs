// SPDX-License-Identifier: Apache-2.0

//! Inline virtual text (#133): inlay hints from a language server and ghost
//! values from a live trace (board 7), laid out in the line between the
//! code (gpui-base's inline texts, a Coqo patch: see
//! `third_party/gpui-base/PATCHES.md`). The code after one moves aside, the
//! caret skips it, and it follows edits until its owner sets new ones.

use gpui_base::input::{InlineText as BaseText, InlineTextSide, InlineTextStyle};
use gpui_kit::{App, Context, SharedString, px};

use super::{CODE_TEXT_SIZE, CodeEditor};
use crate::theme::ActiveTokens as _;

/// How an inline text looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InlineKind {
    /// A language server's inlay hint (`: Int`, `count:`): subtle text on a
    /// faint chip.
    #[default]
    Hint,
    /// A value a live trace captured (`units = 150`): an italic lavender
    /// pill, set off from the code.
    Value,
    /// A captured value that is the problem (`isMember("C-00412") →
    /// false`): the pill in rose.
    Failed,
    /// A note about the line (`not executed in this scenario`): subtle
    /// italic text, no pill.
    Note,
}

/// Virtual text at a byte offset of the editor's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineText {
    /// Where it goes.
    pub offset: usize,
    /// What it says.
    pub text: SharedString,
    /// How it looks.
    pub kind: InlineKind,
    /// It leads the text after `offset` (a parameter name): the caret at
    /// `offset` goes after it, and so does what is typed there. Otherwise it
    /// follows the text before (a type, a value): the caret is before it,
    /// and it moves with what is typed.
    pub leads: bool,
}

impl InlineText {
    /// `text` at `offset`, following the text before it.
    pub fn new(offset: usize, text: impl Into<SharedString>, kind: InlineKind) -> Self {
        Self {
            offset,
            text: text.into(),
            kind,
            leads: false,
        }
    }

    /// Leading the text after its offset.
    pub fn leading(mut self) -> Self {
        self.leads = true;
        self
    }
}

fn style(kind: InlineKind, cx: &App) -> InlineTextStyle {
    let p = &cx.tokens().palette;
    // Board 7's ghost values: 11.5 px beside 13 px code, 18 px from it.
    let small = Some(px(CODE_TEXT_SIZE * 11.5 / 13.));
    match kind {
        InlineKind::Hint => InlineTextStyle {
            color: Some(p.text_subtle.hsla()),
            background: Some(p.surface.hsla()),
            font_size: small,
            margin_left: px(2.),
            padding: px(4.),
            corner_radius: px(4.),
            ..InlineTextStyle::default()
        },
        InlineKind::Value | InlineKind::Failed => {
            let accent = if kind == InlineKind::Failed {
                p.rose
            } else {
                p.lavender
            };
            InlineTextStyle {
                color: Some(p.text.hsla()),
                background: Some(accent.alpha(0.2)),
                italic: true,
                font_size: small,
                margin_left: px(18.),
                padding: px(8.),
                corner_radius: px(8.),
            }
        }
        InlineKind::Note => InlineTextStyle {
            color: Some(p.text_subtle.hsla()),
            italic: true,
            font_size: small,
            margin_left: px(18.),
            ..InlineTextStyle::default()
        },
    }
}

impl CodeEditor {
    /// Replace `group`'s inline texts (one group per owner: a language
    /// server, a trace); an empty list removes them.
    pub fn set_inline_texts(
        &mut self,
        group: &str,
        texts: Vec<InlineText>,
        cx: &mut Context<Self>,
    ) {
        let texts: Vec<BaseText> = texts
            .into_iter()
            .map(|t| {
                BaseText::new(t.offset, t.text)
                    .with_side(if t.leads {
                        InlineTextSide::Before
                    } else {
                        InlineTextSide::After
                    })
                    .with_style(style(t.kind, cx))
            })
            .collect();
        let group = SharedString::from(group.to_owned());
        self.state
            .update(cx, |state, cx| state.set_inline_texts(group, texts, cx));
    }

    /// Every inline text, at its offset now, with its text, in layout order.
    pub fn inline_texts(&self, cx: &App) -> Vec<(usize, SharedString)> {
        self.state
            .read(cx)
            .inline_texts()
            .iter()
            .map(|t| (t.offset(), t.text().clone()))
            .collect()
    }
}
