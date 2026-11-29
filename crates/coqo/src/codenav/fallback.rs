// SPDX-License-Identifier: Apache-2.0

//! Navigation without a language server (#451, #205, #301).
//!
//! When the file's server is not running (the ⚡ bolt is off, or the server
//! is missing), [`Navigator`](super::Navigator) asks the window's
//! [`ApproximateNav`] instead. The tree-sitter symbol index (#301) answers
//! definition and references by name inside the workspace; its answers are
//! shown labelled "approximate". Until it is plugged in with
//! [`set_fallback`], [`NoIndex`] answers nothing and only the "intellisense
//! is off" notice shows.

use std::rc::Rc;

use coqo_protocol::methods::lsp::Location;
use coqo_ui::gpui::{App, Global, Task};

use super::{NavKind, Origin};

/// An approximate answer to a navigation request.
pub trait ApproximateNav: 'static {
    /// The locations for `kind` at `origin`; `None` when this source cannot
    /// answer that kind at all (type definitions, implementations).
    fn locate(&self, kind: NavKind, origin: &Origin, cx: &mut App) -> Task<Option<Vec<Location>>>;
}

/// No index: no approximate answers.
#[derive(Debug, Default)]
pub struct NoIndex;

impl ApproximateNav for NoIndex {
    fn locate(&self, _: NavKind, _: &Origin, _: &mut App) -> Task<Option<Vec<Location>>> {
        Task::ready(None)
    }
}

struct Fallback(Rc<dyn ApproximateNav>);

impl Global for Fallback {}

/// Answer requests without a server with `source` from now on.
#[cfg_attr(not(test), allow(dead_code))]
pub fn set_fallback(source: Rc<dyn ApproximateNav>, cx: &mut App) {
    cx.set_global(Fallback(source));
}

/// The source in use.
pub fn fallback(cx: &App) -> Rc<dyn ApproximateNav> {
    cx.try_global::<Fallback>()
        .map(|f| f.0.clone())
        .unwrap_or_else(|| Rc::new(NoIndex))
}
