// SPDX-License-Identifier: Apache-2.0

//! The drag edge every resizable panel shares: a strip with the resize cursor
//! that starts a drag whose payload names the edge. The view that owns the
//! panel listens with `on_drag_move::<Payload>` on a container, turns the
//! pointer into a size, clamps it and remembers it (`crates/coqo/src/resize.rs`
//! does that for panel widths kept in the workspace state).

use gpui_kit::{
    AppContext as _, Context, Div, ElementId, InteractiveElement as _, IntoElement, Pixels, Render,
    Stateful, StatefulInteractiveElement as _, Styled as _, Window, div,
};

/// Which size an edge changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// A vertical strip that changes a width.
    Width,
    /// A horizontal strip that changes a height.
    Height,
}

/// What a drag shows under the pointer: nothing.
#[derive(Debug)]
pub struct EmptyDrag;

impl Render for EmptyDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The strip to drag: full length along the panel, `thickness` across, the
/// resize cursor, and a drag that carries `payload`. Style it further (a
/// position, a hover line) and mark it `.test_support()` as the place needs.
pub fn edge<T: Clone + 'static>(
    id: impl Into<ElementId>,
    axis: Axis,
    thickness: Pixels,
    payload: T,
) -> Stateful<Div> {
    let strip = div()
        .id(id)
        .flex_none()
        .on_drag(payload, |_, _, _, cx| cx.new(|_| EmptyDrag));
    match axis {
        Axis::Width => strip.w(thickness).h_full().cursor_col_resize(),
        Axis::Height => strip.h(thickness).w_full().cursor_row_resize(),
    }
}
