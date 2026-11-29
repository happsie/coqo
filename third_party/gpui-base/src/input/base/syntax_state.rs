//! Coqo patch (see `PATCHES.md` at the crate root): what `coqo-syntax` needs
//! from an editor: the text's revision, and fold candidates that come from
//! the owner (`coqo-syntax`'s fold queries) instead of the highlighter.

use gpui::Context;

use super::{kind::InputModeKind, state::InputBaseState};
use crate::input::FoldRange;

impl<M: InputModeKind> InputBaseState<M> {
    /// Bumped by every change to the text, local or remote, so a view of the
    /// syntax tree knows when to catch up without comparing the text.
    pub fn document_revision(&self) -> u64 {
        self.document_revision
    }

    /// Take fold candidates from the owner: the highlighter's own (full and
    /// incremental) are ignored from now on.
    pub fn use_external_folds(&mut self, external: bool, cx: &mut Context<Self>) {
        if self.external_folds != external {
            self.external_folds = external;
            cx.notify();
        }
    }

    /// Replace the fold candidates (line ranges whose first and last line
    /// stay visible). A fold whose start line is no longer a candidate is
    /// dropped, one that stays keeps its state and takes the new end. Does
    /// nothing unless folding is on.
    pub fn set_external_fold_candidates(
        &mut self,
        candidates: Vec<FoldRange>,
        cx: &mut Context<Self>,
    ) {
        if self.mode.is_folding() {
            self.display_map.set_fold_candidates(candidates);
            cx.notify();
        }
    }

    /// The start lines of the folds that are closed, in order.
    pub fn folded_start_lines(&self) -> Vec<usize> {
        self.display_map
            .folded_ranges()
            .iter()
            .map(|fold| fold.start_line)
            .collect()
    }
}
