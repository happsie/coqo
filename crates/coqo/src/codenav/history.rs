// SPDX-License-Identifier: Apache-2.0

//! Back/forward navigation history (#451), per window.
//!
//! A jump (go to definition, a picker row, a reference) records where it
//! came from. Back returns there and remembers where it left, for forward;
//! a new jump after going back drops the forward entries, as browsers and
//! IntelliJ do. Places are positions (line and UTF-8 column) in a document:
//! a workspace file, or a read-only document reopened from its location.

use coqo_protocol::methods::lsp::{Location, Pos};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};

/// How many places each direction keeps.
pub const LIMIT: usize = 100;

/// The document of a place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Doc {
    /// A file of the workspace, in its file tab.
    File {
        workspace: WorkspaceId,
        root: RootId,
        path: String,
    },
    /// A read-only document (outside the workspace, or the server's), by
    /// the location that opened it.
    ReadOnly {
        workspace: WorkspaceId,
        location: Box<Location>,
    },
}

/// A position in a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub doc: Doc,
    pub at: Pos,
}

impl Place {
    /// Whether `other` is about the same spot (same document and line): a
    /// second entry for it would only make back do nothing visible.
    fn near(&self, other: &Place) -> bool {
        self.doc == other.doc && self.at.line == other.at.line
    }
}

/// The places behind and ahead.
#[derive(Clone, Debug, Default)]
pub struct NavHistory {
    back: Vec<Place>,
    forward: Vec<Place>,
}

fn push(stack: &mut Vec<Place>, place: Place) {
    if stack.last().is_some_and(|top| top.near(&place)) {
        stack.pop();
    }
    stack.push(place);
    if stack.len() > LIMIT {
        stack.remove(0);
    }
}

impl NavHistory {
    /// A jump left `from`.
    pub fn jumped(&mut self, from: Place) {
        push(&mut self.back, from);
        self.forward.clear();
    }

    /// Where back goes, given where the user is now (remembered for
    /// forward).
    pub fn back(&mut self, current: Option<Place>) -> Option<Place> {
        let mut to = self.back.pop()?;
        // Back from the very place it would go to: one further.
        if let Some(cur) = &current
            && to.near(cur)
            && let Some(further) = self.back.pop()
        {
            to = further;
        }
        if let Some(cur) = current {
            push(&mut self.forward, cur);
        }
        Some(to)
    }

    /// Where forward goes, given where the user is now (remembered for
    /// back).
    pub fn forward(&mut self, current: Option<Place>) -> Option<Place> {
        let to = self.forward.pop()?;
        if let Some(cur) = current {
            push(&mut self.back, cur);
        }
        Some(to)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(path: &str, line: u32) -> Place {
        Place {
            doc: Doc::File {
                workspace: WorkspaceId("ws".into()),
                root: RootId(0),
                path: path.into(),
            },
            at: Pos::new(line, 0),
        }
    }

    #[test]
    fn back_and_forward_walk_the_jumps() {
        let mut h = NavHistory::default();
        assert_eq!(h.back(Some(place("a.kt", 1))), None);
        // a:1 → b:5 → c:9
        h.jumped(place("a.kt", 1));
        h.jumped(place("b.kt", 5));
        assert_eq!(h.back(Some(place("c.kt", 9))), Some(place("b.kt", 5)));
        assert_eq!(h.back(Some(place("b.kt", 5))), Some(place("a.kt", 1)));
        assert!(!h.can_back());
        assert_eq!(h.forward(Some(place("a.kt", 1))), Some(place("b.kt", 5)));
        assert_eq!(h.forward(Some(place("b.kt", 5))), Some(place("c.kt", 9)));
        assert_eq!(h.forward(Some(place("c.kt", 9))), None);
    }

    #[test]
    fn a_new_jump_drops_the_forward_places() {
        let mut h = NavHistory::default();
        h.jumped(place("a.kt", 1));
        assert_eq!(h.back(Some(place("b.kt", 2))), Some(place("a.kt", 1)));
        assert!(h.can_forward());
        h.jumped(place("a.kt", 1));
        assert!(!h.can_forward());
    }

    #[test]
    fn the_same_line_is_one_place() {
        let mut h = NavHistory::default();
        h.jumped(place("a.kt", 1));
        h.jumped(place("a.kt", 1));
        assert_eq!(h.back(Some(place("b.kt", 2))), Some(place("a.kt", 1)));
        assert!(!h.can_back());
        // Back from where the last jump came from goes one further.
        let mut h = NavHistory::default();
        h.jumped(place("a.kt", 1));
        h.jumped(place("b.kt", 2));
        assert_eq!(h.back(Some(place("b.kt", 2))), Some(place("a.kt", 1)));
    }

    #[test]
    fn it_keeps_at_most_the_limit() {
        let mut h = NavHistory::default();
        for line in 0..(LIMIT as u32 + 20) {
            h.jumped(place("a.kt", line));
        }
        let mut n = 0;
        while h.back(None).is_some() {
            n += 1;
        }
        assert_eq!(n, LIMIT);
    }
}
