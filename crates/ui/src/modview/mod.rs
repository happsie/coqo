// SPDX-License-Identifier: Apache-2.0

//! The native renderer of a mod's view tree (ADR 0055, "The view tree",
//! `docs/design/mods.md`).
//!
//! [`ModView`] takes a tree a mod sent ([`ModView::set_tree`]), reads it
//! leniently ([`coqo_protocol::modview::parse_tree`]: a node it can't read is
//! skipped, never fatal) and draws it with coqo-ui widgets and theme tokens.
//! It performs nothing itself: every click and submit becomes a
//! [`ModViewEvent::Action`] the host acts on.
//!
//! What the window owns, by key, and keeps across renders:
//!
//! - what the user typed in each `input`, by `id`, replaced only when a
//!   render's `value` differs from the previous render's;
//! - each `select`'s choice, the same way;
//! - which rows are expanded, by `key` (the title when a row has none);
//! - which sections are folded, by `title`.
//!
//! State for a key that a render doesn't mention is dropped.

mod draw;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use coqo_protocol::modview::{
    ParsedNode, Skipped, ViewAction, ViewEvent, ViewEventKind, ViewNode, parse_tree,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    Render, ScrollHandle, Subscription, Window,
};
use serde_json::Value;

use crate::input::{PromptInput, PromptInputEvent, SecretInput, SecretInputEvent};

/// What a [`ModView`] asks of its host.
#[derive(Clone, Debug, PartialEq)]
pub enum ModViewEvent {
    /// The user did something that has an action: perform it. The
    /// [`ViewEvent`] is what `view/event` carries (its `values` hold every
    /// input and select of the view, from this window), for the host to
    /// send to the mod when the action is [`ViewAction::Event`].
    Action(ViewAction, ViewEvent),
}

impl EventEmitter<ModViewEvent> for ModView {}

/// One text field of the view.
enum Field {
    Line(Entity<PromptInput>),
    Secret(Entity<SecretInput>),
}

struct InputSlot {
    field: Field,
    /// The shape it was built with: `(multiline, secret)`.
    shape: (bool, bool),
    /// The `value` of the render that last set the text.
    shown: Option<String>,
    _subscription: Subscription,
}

struct SelectSlot {
    value: String,
    shown: Option<String>,
}

/// A mod's view tree, drawn. See the module docs.
pub struct ModView {
    root: Rc<ParsedNode>,
    skipped: Vec<Skipped>,
    inputs: HashMap<String, InputSlot>,
    selects: HashMap<String, SelectSlot>,
    expanded: HashMap<String, bool>,
    folded: HashMap<String, bool>,
    /// The select whose options are showing.
    open_select: Option<String>,
    /// The view's scroll position, for the lists that draw a window of rows.
    scroll: ScrollHandle,
    /// Where each list or table drawn a window of rows at a time starts in
    /// the scrolled content, by its path. One per path, so two of them in
    /// a view don't move each other.
    virtual_tops: Rc<RefCell<HashMap<String, f32>>>,
    /// The paths of the ones the frame being drawn has, to drop the rest.
    virtual_drawn: HashSet<String>,
    focus: FocusHandle,
}

impl std::fmt::Debug for ModView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModView")
            .field("nodes", &self.root.count())
            .field("skipped", &self.skipped.len())
            .finish_non_exhaustive()
    }
}

impl ModView {
    /// An empty view.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            root: Rc::new(ParsedNode::empty_stack()),
            skipped: Vec::new(),
            inputs: HashMap::new(),
            selects: HashMap::new(),
            expanded: HashMap::new(),
            folded: HashMap::new(),
            open_select: None,
            scroll: ScrollHandle::new(),
            virtual_tops: Rc::default(),
            virtual_drawn: HashSet::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Draw `tree`, the JSON a mod rendered. Never fails: what can't be read
    /// is skipped and counted in [`skipped`](Self::skipped).
    pub fn set_tree(&mut self, tree: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let (root, skipped) = parse_tree(tree);
        self.set_parsed(root, skipped, window, cx);
    }

    /// Draw a tree that is already parsed (see [`parse_tree`]).
    pub fn set_parsed(
        &mut self,
        root: ParsedNode,
        skipped: Vec<Skipped>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if skipped != self.skipped {
            for s in &skipped {
                tracing::warn!(path = %s.path, reason = %s.reason, "skipped part of a mod's view");
            }
        }
        self.skipped = skipped;
        let mut seen = Seen::default();
        self.sync(&root, &mut seen, window, cx);
        self.inputs.retain(|id, _| seen.inputs.contains(id));
        self.selects.retain(|id, _| seen.selects.contains(id));
        self.expanded.retain(|k, _| seen.rows.contains(k));
        self.folded.retain(|k, _| seen.sections.contains(k));
        if self
            .open_select
            .as_ref()
            .is_some_and(|id| !seen.selects.contains(id))
        {
            self.open_select = None;
        }
        self.root = Rc::new(root);
        cx.notify();
    }

    /// Why parts of the last tree were not drawn, at most
    /// [`coqo_protocol::modview::MAX_SKIPPED`].
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// The current value of every `input` and `select`, by id: what
    /// [`ViewEvent::values`] carries.
    pub fn values(&self, cx: &App) -> BTreeMap<String, String> {
        let mut values = BTreeMap::new();
        for (id, slot) in &self.inputs {
            values.insert(id.clone(), slot.text(cx));
        }
        for (id, slot) in &self.selects {
            values.insert(id.clone(), slot.value.clone());
        }
        values
    }

    /// What is typed in input `id`.
    pub fn input_text(&self, id: &str, cx: &App) -> Option<String> {
        self.inputs.get(id).map(|slot| slot.text(cx))
    }

    /// Whether the row with this `key` is expanded.
    pub fn is_expanded(&self, key: &str) -> bool {
        self.expanded.get(key).copied().unwrap_or(false)
    }

    /// Whether the section with this title is folded.
    pub fn is_folded(&self, title: &str) -> bool {
        self.folded.get(title).copied().unwrap_or(false)
    }

    /// Walk the tree, creating or updating the state of everything keyed.
    fn sync(
        &mut self,
        node: &ParsedNode,
        seen: &mut Seen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &node.node {
            ViewNode::Input {
                id,
                value,
                placeholder,
                multiline,
                secret,
            } => {
                seen.inputs.insert(id.clone());
                self.sync_input(
                    id,
                    value.as_ref(),
                    placeholder.as_deref().unwrap_or_default(),
                    (*multiline, *secret),
                    window,
                    cx,
                );
            }
            ViewNode::Select { id, options, value } => {
                seen.selects.insert(id.clone());
                let first = options.first().map(|o| o.value.clone());
                match self.selects.get_mut(id) {
                    Some(slot) => {
                        if slot.shown != *value {
                            slot.shown = value.clone();
                            slot.value = value.clone().or(first).unwrap_or_default();
                        }
                    }
                    None => {
                        self.selects.insert(
                            id.clone(),
                            SelectSlot {
                                value: value.clone().or(first).unwrap_or_default(),
                                shown: value.clone(),
                            },
                        );
                    }
                }
            }
            ViewNode::Row {
                key,
                title,
                expanded,
                ..
            } => {
                let key = key.clone().unwrap_or_else(|| title.clone());
                self.expanded.entry(key.clone()).or_insert(*expanded);
                seen.rows.insert(key);
            }
            ViewNode::Section {
                title, collapsed, ..
            } => {
                self.folded.entry(title.clone()).or_insert(*collapsed);
                seen.sections.insert(title.clone());
            }
            _ => {}
        }
        for child in node.children.iter().chain(&node.actions) {
            self.sync(child, seen, window, cx);
        }
    }

    fn sync_input(
        &mut self,
        id: &str,
        value: Option<&String>,
        placeholder: &str,
        shape: (bool, bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self.inputs.get_mut(id)
            && slot.shape == shape
        {
            if slot.shown.as_ref() != value {
                slot.shown = value.cloned();
                slot.set_text(value.map_or("", String::as_str), window, cx);
            }
            return;
        }
        let owner = id.to_owned();
        let (field, subscription) = match shape {
            (_, true) => {
                let secret = cx.new(|cx| SecretInput::new(placeholder.to_owned(), window, cx));
                let sub = cx.subscribe(&secret, move |this, secret, event, cx| {
                    if *event == SecretInputEvent::Submit {
                        let text = secret.read(cx).text(cx);
                        this.fire(
                            ViewAction::Event { id: owner.clone() },
                            owner.clone(),
                            ViewEventKind::Submit,
                            Some(text),
                            cx,
                        );
                    }
                });
                (Field::Secret(secret), sub)
            }
            (multiline, false) => {
                let rows = if multiline { (3, 8) } else { (1, 1) };
                let line = cx.new(|cx| {
                    let mut input =
                        PromptInput::new(placeholder.to_owned(), rows.0, rows.1, window, cx);
                    input.set_submit_on_enter(!multiline, cx);
                    input
                });
                let sub = cx.subscribe(&line, move |this, line, event, cx| {
                    if *event == PromptInputEvent::Submit {
                        let text = line.read(cx).text(cx);
                        this.fire(
                            ViewAction::Event { id: owner.clone() },
                            owner.clone(),
                            ViewEventKind::Submit,
                            Some(text),
                            cx,
                        );
                    }
                });
                (Field::Line(line), sub)
            }
        };
        let mut slot = InputSlot {
            field,
            shape,
            shown: value.cloned(),
            _subscription: subscription,
        };
        slot.set_text(value.map_or("", String::as_str), window, cx);
        self.inputs.insert(id.to_owned(), slot);
    }

    /// Emit an action with the event `view/event` would carry.
    fn fire(
        &mut self,
        action: ViewAction,
        id: String,
        kind: ViewEventKind,
        value: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let values = self.values(cx);
        cx.emit(ModViewEvent::Action(
            action,
            ViewEvent {
                id,
                kind,
                value,
                values,
            },
        ));
    }
}

impl InputSlot {
    fn text(&self, cx: &App) -> String {
        match &self.field {
            Field::Line(e) => e.read(cx).text(cx),
            Field::Secret(e) => e.read(cx).text(cx),
        }
    }

    fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<ModView>) {
        match &self.field {
            Field::Line(e) => e.update(cx, |e, cx| e.set_text(text.to_owned(), window, cx)),
            Field::Secret(e) => e.update(cx, |e, cx| e.set_text(text, window, cx)),
        }
    }
}

#[derive(Default)]
struct Seen {
    inputs: HashSet<String>,
    selects: HashSet<String>,
    rows: HashSet<String>,
    sections: HashSet<String>,
}

impl Focusable for ModView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ModView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draw_view(window, cx)
    }
}
