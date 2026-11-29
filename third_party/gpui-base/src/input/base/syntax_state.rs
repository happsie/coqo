//! Coqo patch (see `PATCHES.md` at the crate root): what `coqo-syntax` needs
//! to know about the text of an editor.

use super::{kind::InputModeKind, state::InputBaseState};

impl<M: InputModeKind> InputBaseState<M> {
    /// Bumped by every change to the text, local or remote, so a view of the
    /// syntax tree knows when to catch up without comparing the text.
    pub fn document_revision(&self) -> u64 {
        self.document_revision
    }
}
