// SPDX-License-Identifier: Apache-2.0

//! The view tree a mod draws with (ADR 0055, "The view tree"), and the
//! lenient parser the UI reads it with.
//!
//! A tree is one [`ViewNode`]: an object with a `type`, children in
//! `children`, camelCase fields, unknown fields ignored. Mods never set a
//! colour, a font or a size; they pick a [`Tone`] and Coqo draws it.
//!
//! [`ViewNode`] is the strict type: what a mod author builds and what the
//! schema (`protocol/schema/coqo-mod.schema.json`) describes. The UI does not
//! deserialize a tree with it directly, because one bad node would then reject
//! the whole tree. [`parse_tree`] reads a [`serde_json::Value`] node by node
//! into [`ParsedNode`]s: a node with an unknown `type` or a wrong field type
//! is skipped with a [`Skipped`] reason and its siblings stay.
//!
//! The limits are checked again here, because the UI trusts nobody: at most
//! [`MAX_NODES`] nodes, [`MAX_DEPTH`] levels, and strings cut to
//! [`MAX_STRING_BYTES`]. The node count includes the parts a node draws
//! ([`parts`]): a table's columns, rows and cells, a row's badges and a
//! select's options, of which at most [`MAX_COLUMNS`], [`MAX_BADGES`] and
//! [`MAX_OPTIONS`] are kept.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Most nodes a tree may have; the ones past it are skipped.
pub const MAX_NODES: usize = 5_000;
/// Deepest nesting a tree may have (the root is level 1); deeper nodes are skipped.
pub const MAX_DEPTH: usize = 32;
/// Longest string in a tree, in bytes; longer ones are cut at a character boundary.
pub const MAX_STRING_BYTES: usize = 64 * 1024;
/// Largest tree coqod passes on, in bytes of JSON. coqod checks it; the UI
/// only needs it to show "This view is too large to show".
pub const MAX_TREE_BYTES: usize = 1024 * 1024;
/// Most columns a table draws; the ones past it are skipped.
pub const MAX_COLUMNS: usize = 32;
/// Most badges a row draws; the ones past it are skipped.
pub const MAX_BADGES: usize = 8;
/// Most options a select lists; the ones past it are skipped.
pub const MAX_OPTIONS: usize = 200;
/// How many [`Skipped`] reasons [`parse_tree`] lists; a tree with more
/// problems than this is already beyond help.
pub const MAX_SKIPPED: usize = 500;

/// How a node's text or badge is coloured. The theme decides what each means:
/// `ok` is sage, `warn` sand, `error` rose and `info` blue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Default,
    Muted,
    Ok,
    Warn,
    Error,
    Info,
}

/// A row's status, drawn as a dot (`running` is a spinner).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RowStatus {
    Ok,
    Warn,
    Error,
    Info,
    Running,
}

/// Which way a `stack` lays its children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Vertical,
    Horizontal,
}

/// The space between a `stack`'s children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    None,
    Small,
    #[default]
    Normal,
}

/// How a `button` looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    Primary,
    #[default]
    Secondary,
    Danger,
}

/// A table column's alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// A small coloured pill's content: a row's badge or a table cell's badge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct BadgeSpec {
    pub text: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tone: Tone,
}

/// A table cell: plain text, or a badge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Cell {
    Text(String),
    Badge(BadgeSpec),
}

/// One column of a `table`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub align: Align,
}

/// One row of a `table`. `cells` maps a column's `id` to its cell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TableRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default)]
    pub cells: BTreeMap<String, Cell>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_click: Option<ViewAction>,
}

/// One choice of a `select`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SelectOption {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// What a click does. The host performs it, in the window the click came
/// from; a mod can't act on its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ViewAction {
    /// Sends `view/event` to the mod with this id.
    Event { id: String },
    /// Opens a file of the view's workspace at a 1-based line.
    OpenFile {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        column: Option<u32>,
    },
    /// A working-tree diff of `path`, or a commit's diff.
    OpenDiff {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        root: Option<String>,
    },
    /// Opens an `https` or `http` URL in the browser.
    OpenUrl { url: String },
    /// Opens one of the mod's own tabs.
    OpenTab {
        tab: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<Value>,
    },
    /// Opens one of the mod's own proposed edits for review.
    OpenProposal { proposal: String },
    /// Opens the mod's own place in Settings → Mods.
    OpenSettings,
    /// Runs one of the mod's own commands.
    Command { id: String },
}

/// The action types [`ViewAction`] knows, for a clear reason when one isn't,
/// and for `initialize`'s `primitives`.
pub const ACTION_TYPES: [&str; 8] = [
    "event",
    "open_file",
    "open_diff",
    "open_url",
    "open_tab",
    "open_proposal",
    "open_settings",
    "command",
];

/// The node types [`ViewNode`] has, as a mod writes them: with
/// [`ACTION_TYPES`], what `initialize`'s `primitives` lists.
pub const NODE_TYPES: [&str; 15] = [
    "stack", "section", "heading", "text", "markdown", "code", "badge", "progress", "list", "row",
    "table", "empty", "button", "input", "select",
];

/// One node of a view tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ViewNode {
    /// A column or a row of children.
    Stack {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<ViewNode>,
        #[serde(default, skip_serializing_if = "is_default")]
        direction: Direction,
        #[serde(default, skip_serializing_if = "is_default")]
        gap: Gap,
    },
    /// A titled group that folds. `collapsed` is its initial state.
    Section {
        title: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<ViewNode>,
        #[serde(default, skip_serializing_if = "is_default")]
        collapsed: bool,
        /// Buttons in the section's header.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<ViewNode>,
    },
    /// A heading, level 1 to 3.
    Heading {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<u8>,
    },
    /// A paragraph, selectable.
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "is_default")]
        tone: Tone,
        #[serde(default, skip_serializing_if = "is_default")]
        mono: bool,
    },
    /// Markdown, with no remote images.
    Markdown { text: String },
    /// A code block with Coqo's syntax colours.
    Code {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
    },
    /// A small pill.
    Badge {
        text: String,
        #[serde(default, skip_serializing_if = "is_default")]
        tone: Tone,
    },
    /// A bar from 0 to 1; no `value` is indeterminate (a spinner).
    Progress {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// A list of rows; `empty` is shown when there are none.
    List {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<ViewNode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        empty: Option<String>,
    },
    /// A one-line row. Rows with `children` are a tree.
    Row {
        /// Identifies the row across renders, for its expanded state.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        title: String,
        /// Right-aligned.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// Shown in the tooltip.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// A kebab-case Lucide icon name; an unknown name draws nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<RowStatus>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        badges: Vec<BadgeSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_click: Option<ViewAction>,
        /// Buttons shown while the row is hovered.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<ViewNode>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<ViewNode>,
        /// Initial state of a row with `children`.
        #[serde(default, skip_serializing_if = "is_default")]
        expanded: bool,
    },
    /// A table.
    Table {
        #[serde(default)]
        columns: Vec<Column>,
        #[serde(default)]
        rows: Vec<TableRow>,
    },
    /// An empty state, centred. `action` is a button.
    Empty {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Box<ViewNode>>,
    },
    /// A button. With only an `id` and no `action` it sends an `event`.
    Button {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        label: String,
        #[serde(default, skip_serializing_if = "is_default")]
        style: ButtonStyle,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "is_default")]
        disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ViewAction>,
    },
    /// A text field. The UI keeps what the user typed, by `id`, until a
    /// render's `value` differs from the previous render's.
    Input {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "is_default")]
        multiline: bool,
        #[serde(default, skip_serializing_if = "is_default")]
        secret: bool,
    },
    /// A dropdown.
    Select {
        id: String,
        #[serde(default)]
        options: Vec<SelectOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
}

impl ViewNode {
    /// The node's `type` as a mod writes it.
    pub fn kind(&self) -> &'static str {
        match self {
            ViewNode::Stack { .. } => "stack",
            ViewNode::Section { .. } => "section",
            ViewNode::Heading { .. } => "heading",
            ViewNode::Text { .. } => "text",
            ViewNode::Markdown { .. } => "markdown",
            ViewNode::Code { .. } => "code",
            ViewNode::Badge { .. } => "badge",
            ViewNode::Progress { .. } => "progress",
            ViewNode::List { .. } => "list",
            ViewNode::Row { .. } => "row",
            ViewNode::Table { .. } => "table",
            ViewNode::Empty { .. } => "empty",
            ViewNode::Button { .. } => "button",
            ViewNode::Input { .. } => "input",
            ViewNode::Select { .. } => "select",
        }
    }
}

/// What kind of gesture an event reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ViewEventKind {
    Click,
    /// Enter in a single-line input.
    Submit,
    /// A select's value changed.
    Change,
}

/// `view/event`'s payload: what the user did in a view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ViewEvent {
    pub id: String,
    pub kind: ViewEventKind,
    /// The input's or select's value, for `submit` and `change`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The current value of every `input` and `select` in the view, by id,
    /// from the window that sent the event.
    #[serde(default)]
    pub values: BTreeMap<String, String>,
}

/// Why a part of a tree was not drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// Where, as a JSON pointer into the tree (`/children/2/actions/0`; empty
    /// is the root).
    pub path: String,
    pub reason: String,
}

/// A node read leniently. `node`'s own `children`, `actions` and `action`
/// are always empty: the parsed ones are here.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedNode {
    pub node: ViewNode,
    /// The children that parsed, of a `stack`, `section`, `list` or `row`.
    pub children: Vec<ParsedNode>,
    /// The buttons of a `section`'s or a `row`'s `actions`, or an `empty`'s `action`.
    pub actions: Vec<ParsedNode>,
    /// Set when this node's own action had an unknown `type` or the wrong
    /// shape: a button is drawn disabled with this as its tooltip, and a row
    /// or table row just isn't clickable. The action is dropped from `node`.
    pub action_error: Option<String>,
}

impl ParsedNode {
    fn leaf(node: ViewNode) -> Self {
        Self {
            node,
            children: Vec::new(),
            actions: Vec::new(),
            action_error: None,
        }
    }

    /// An empty column: what a tree that is not a node at all parses to.
    pub fn empty_stack() -> Self {
        Self::leaf(ViewNode::Stack {
            children: Vec::new(),
            direction: Direction::Vertical,
            gap: Gap::Normal,
        })
    }

    /// How many nodes this one and everything under it makes, as the
    /// limits count them: with the parts each draws (see [`parts`]).
    pub fn count(&self) -> usize {
        let own = match &self.node {
            ViewNode::Table { columns, rows } => table_parts(columns.len(), rows.len()),
            ViewNode::Row { badges, .. } => badges.len(),
            ViewNode::Select { options, .. } => options.len(),
            _ => 0,
        };
        1 + own
            + self.children.iter().map(Self::count).sum::<usize>()
            + self.actions.iter().map(Self::count).sum::<usize>()
    }
}

/// What a table of `columns` (at most [`MAX_COLUMNS`] of them drawn) and
/// `rows` counts besides itself: a header per column, and per row the row
/// and a cell per column, blank or not.
fn table_parts(columns: usize, rows: usize) -> usize {
    let columns = columns.min(MAX_COLUMNS);
    columns + rows * (1 + columns)
}

fn array_len(node: &Map<String, Value>, field: &str) -> usize {
    node.get(field)
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// How many nodes the parts of `node` (a raw JSON node) count for, besides
/// the node itself and its `children` and `actions`: a table's columns,
/// rows and cells, a row's badges, a select's options, each capped as the
/// renderer caps them. coqod counts a tree with this as the UI does.
pub fn parts(node: &Map<String, Value>) -> usize {
    match node.get("type").and_then(Value::as_str) {
        Some("table") => table_parts(array_len(node, "columns"), array_len(node, "rows")),
        Some("row") => array_len(node, "badges").min(MAX_BADGES),
        Some("select") => array_len(node, "options").min(MAX_OPTIONS),
        _ => 0,
    }
}

/// Read a view tree node by node. A node that can't be read is skipped and
/// listed in the returned [`Skipped`]s (at most [`MAX_SKIPPED`]); the rest of
/// the tree is kept. Never panics, whatever `tree` holds.
pub fn parse_tree(tree: &Value) -> (ParsedNode, Vec<Skipped>) {
    let mut parser = Parser::default();
    let root = parser
        .node(tree, 1, String::new())
        .unwrap_or_else(ParsedNode::empty_stack);
    (root, parser.skipped)
}

#[derive(Default)]
struct Parser {
    nodes: usize,
    /// The node budget ran out: everything after is skipped, under one
    /// reason.
    full: bool,
    skipped: Vec<Skipped>,
}

/// What `kind` a node's own fields can hold that the shell leaves out.
fn takes_children(kind: &str) -> bool {
    matches!(kind, "stack" | "section" | "list" | "row")
}

fn takes_actions(kind: &str) -> bool {
    matches!(kind, "section" | "row")
}

impl Parser {
    fn skip(&mut self, path: &str, reason: impl Into<String>) {
        if self.skipped.len() < MAX_SKIPPED {
            self.skipped.push(Skipped {
                path: path.to_owned(),
                reason: reason.into(),
            });
        }
    }

    /// Take `cost` nodes from the budget. Once it runs out, nothing more
    /// is taken, and the first part refused gives the one reason.
    fn take(&mut self, cost: usize, path: &str) -> bool {
        if !self.full && self.nodes + cost <= MAX_NODES {
            self.nodes += cost;
            return true;
        }
        if !self.full {
            self.full = true;
            self.skip(path, format!("more than {MAX_NODES} nodes"));
        }
        false
    }

    /// Keep at most `max` items of the array `shell[field]`; the rest are
    /// skipped with one reason.
    fn cap(
        &mut self,
        shell: &mut Map<String, Value>,
        field: &str,
        max: usize,
        path: &str,
        what: &str,
    ) {
        if let Some(Value::Array(items)) = shell.get_mut(field)
            && items.len() > max
        {
            items.truncate(max);
            self.skip(
                &format!("{path}/{field}/{max}"),
                format!("more than {max} {what}"),
            );
        }
    }

    fn node(&mut self, value: &Value, depth: usize, path: String) -> Option<ParsedNode> {
        let Some(obj) = value.as_object() else {
            self.skip(&path, "not an object");
            return None;
        };
        let Some(kind) = obj.get("type").and_then(Value::as_str) else {
            self.skip(&path, "no `type`");
            return None;
        };
        if depth > MAX_DEPTH {
            self.skip(&path, format!("deeper than {MAX_DEPTH} levels"));
            return None;
        }
        // The node and what it draws besides its rows: a table's headers,
        // a row's badges, a select's options. A table's rows are taken
        // one by one below, so a long table is cut, not dropped.
        let own = match kind {
            "table" => array_len(obj, "columns").min(MAX_COLUMNS),
            "row" | "select" => parts(obj),
            _ => 0,
        };
        if !self.take(1 + own, &path) {
            return None;
        }

        let mut action_error = None;
        let mut shell = Map::new();
        for (key, v) in obj {
            if matches!(key.as_str(), "children" | "actions") && takes_children(kind) {
                continue;
            }
            if key == "action" && kind == "empty" {
                continue;
            }
            // A table's rows are cut once they are counted, below.
            if key == "rows" && kind == "table" {
                continue;
            }
            shell.insert(key.clone(), cut(v));
        }
        match kind {
            "button" => action_error = self.check_action(&mut shell, "action", &path),
            "row" => {
                action_error = self.check_action(&mut shell, "onClick", &path);
                self.cap(&mut shell, "badges", MAX_BADGES, &path, "badges");
            }
            "select" => self.cap(&mut shell, "options", MAX_OPTIONS, &path, "options"),
            "table" => {
                self.cap(&mut shell, "columns", MAX_COLUMNS, &path, "columns");
                let columns = array_len(&shell, "columns");
                match obj.get("rows") {
                    Some(Value::Array(rows)) => {
                        let mut kept = Vec::new();
                        for (i, row) in rows.iter().enumerate() {
                            let at = format!("{path}/rows/{i}");
                            if !self.take(1 + columns, &at) {
                                break;
                            }
                            let mut row = cut(row);
                            if let Value::Object(row) = &mut row {
                                self.check_action(row, "onClick", &at);
                            }
                            kept.push(row);
                        }
                        shell.insert("rows".into(), Value::Array(kept));
                    }
                    Some(other) => {
                        shell.insert("rows".into(), cut(other));
                    }
                    None => {}
                }
            }
            _ => {}
        }
        let node = match serde_json::from_value::<ViewNode>(Value::Object(shell)) {
            Ok(node) => node,
            Err(e) => {
                self.skip(&path, describe(kind, &e));
                return None;
            }
        };

        let mut parsed = ParsedNode::leaf(node);
        parsed.action_error = action_error;
        if takes_children(kind) {
            match obj.get("children") {
                None | Some(Value::Null) => {}
                Some(Value::Array(items)) => {
                    for (i, item) in items.iter().enumerate() {
                        let at = format!("{path}/children/{i}");
                        if let Some(child) = self.node(item, depth + 1, at) {
                            parsed.children.push(child);
                        }
                    }
                }
                Some(_) => self.skip(&format!("{path}/children"), "`children` is not a list"),
            }
        }
        if takes_actions(kind) {
            match obj.get("actions") {
                None | Some(Value::Null) => {}
                Some(Value::Array(items)) => {
                    for (i, item) in items.iter().enumerate() {
                        let at = format!("{path}/actions/{i}");
                        if let Some(button) = self.button(item, depth + 1, at) {
                            parsed.actions.push(button);
                        }
                    }
                }
                Some(_) => self.skip(&format!("{path}/actions"), "`actions` is not a list"),
            }
        }
        if kind == "empty"
            && let Some(item) = obj.get("action").filter(|v| !v.is_null())
            && let Some(button) = self.button(item, depth + 1, format!("{path}/action"))
        {
            parsed.actions.push(button);
        }
        Some(parsed)
    }

    /// A node that must be a button.
    fn button(&mut self, value: &Value, depth: usize, path: String) -> Option<ParsedNode> {
        if value.get("type").and_then(Value::as_str) != Some("button") {
            self.skip(&path, "only buttons go here");
            return None;
        }
        self.node(value, depth, path)
    }

    /// Check the action in `holder[field]`. A bad one is dropped from the
    /// shell, listed as skipped, and its reason returned.
    fn check_action(
        &mut self,
        holder: &mut Map<String, Value>,
        field: &str,
        path: &str,
    ) -> Option<String> {
        let value = holder.get(field)?;
        if value.is_null() {
            holder.remove(field);
            return None;
        }
        let reason = match value.get("type").and_then(Value::as_str) {
            None => "the action has no `type`".to_owned(),
            Some(t) if !ACTION_TYPES.contains(&t) => format!("unknown action type `{t}`"),
            Some(t) => match serde_json::from_value::<ViewAction>(value.clone()) {
                Ok(_) => return None,
                Err(e) => format!("bad `{t}` action: {e}"),
            },
        };
        holder.remove(field);
        self.skip(&format!("{path}/{field}"), reason.clone());
        Some(reason)
    }
}

/// A short reason a node didn't deserialize: serde's message, which names the
/// field or the variant, under the node's type.
fn describe(kind: &str, e: &serde_json::Error) -> String {
    let message = e.to_string();
    // serde appends " at line 1 column 42" for text input; there is none here.
    let message = message.split(" at line ").next().unwrap_or(&message);
    if message.starts_with("unknown variant") {
        return format!("unknown node type `{kind}`");
    }
    format!("`{kind}`: {message}")
}

/// `value` with every string cut to [`MAX_STRING_BYTES`].
fn cut(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(cut_str(s).to_owned()),
        Value::Array(items) => Value::Array(items.iter().map(cut).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (cut_str(k).to_owned(), cut(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `s` cut to at most [`MAX_STRING_BYTES`], at a character boundary.
pub fn cut_str(s: &str) -> &str {
    if s.len() <= MAX_STRING_BYTES {
        return s;
    }
    let mut end = MAX_STRING_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    /// The `type`s of an internally tagged enum, from its schema.
    fn tags<T: schemars::JsonSchema>() -> Vec<String> {
        let schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
        let mut tags: Vec<String> = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                v["properties"]["type"]["const"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        tags.sort();
        tags
    }

    #[test]
    fn the_type_lists_are_the_enums() {
        let sorted = |list: &[&str]| {
            let mut list: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
            list.sort();
            list
        };
        assert_eq!(sorted(&NODE_TYPES), tags::<ViewNode>());
        assert_eq!(sorted(&ACTION_TYPES), tags::<ViewAction>());
    }

    #[test]
    fn every_primitive_and_action_round_trips() {
        let tree = json!({ "type": "stack", "direction": "horizontal", "gap": "small", "children": [
            { "type": "heading", "text": "H", "level": 2 },
            { "type": "text", "text": "t", "tone": "warn", "mono": true },
            { "type": "markdown", "text": "**m**" },
            { "type": "code", "text": "fn main() {}", "language": "rust" },
            { "type": "badge", "text": "b", "tone": "ok" },
            { "type": "progress", "value": 0.5, "label": "half" },
            { "type": "list", "empty": "none", "children": [
                { "type": "row", "key": "k", "title": "r", "detail": "d", "description": "long",
                  "icon": "git-branch", "status": "running", "badges": [ { "text": "x", "tone": "info" } ],
                  "onClick": { "type": "open_file", "path": "a.rs", "line": 3, "column": 1 },
                  "actions": [ { "type": "button", "id": "go", "label": "Go" } ],
                  "expanded": true, "children": [ { "type": "row", "title": "child" } ] } ] },
            { "type": "table", "columns": [ { "id": "a", "title": "A", "align": "end" } ],
              "rows": [ { "key": "1", "cells": { "a": "x" }, "onClick": { "type": "open_diff", "commit": "abc" } },
                        { "cells": { "a": { "text": "b", "tone": "error" } } } ] },
            { "type": "empty", "icon": "inbox", "title": "T", "text": "x",
              "action": { "type": "button", "label": "Do", "style": "primary",
                          "action": { "type": "open_url", "url": "https://example.com" } } },
            { "type": "button", "id": "b", "label": "B", "style": "danger", "icon": "trash", "disabled": true,
              "action": { "type": "open_tab", "tab": "dash", "params": { "n": 1 } } },
            { "type": "input", "id": "i", "value": "v", "placeholder": "p", "multiline": true, "secret": false },
            { "type": "select", "id": "s", "options": [ { "value": "1", "label": "One" } ], "value": "1" },
            { "type": "section", "title": "S", "collapsed": true, "actions": [
                { "type": "button", "label": "A", "action": { "type": "open_proposal", "proposal": "p1" } },
                { "type": "button", "label": "C", "action": { "type": "command", "id": "c" } },
                { "type": "button", "label": "O", "action": { "type": "open_settings" } },
                { "type": "button", "label": "E", "action": { "type": "event", "id": "e" } } ],
              "children": [] } ] });
        let strict: ViewNode = serde_json::from_value(tree.clone()).unwrap();
        let again: ViewNode =
            serde_json::from_value(serde_json::to_value(&strict).unwrap()).unwrap();
        assert_eq!(again, strict);
        let (parsed, skipped) = parse_tree(&tree);
        assert!(skipped.is_empty(), "{skipped:?}");
        // The parser reads every node the strict type does.
        assert_eq!(parsed.children.len(), 13);
        // 22 nodes, and the parts they draw: the row's badge, the table's
        // column and its 2 rows of 1 cell, the select's option.
        assert_eq!(parsed.count(), 22 + 1 + (1 + 2 * 2) + 1);
        // An action without fields still ignores the ones it doesn't know.
        assert_eq!(
            serde_json::from_value::<ViewAction>(
                json!({ "type": "open_settings", "section": "x" })
            )
            .unwrap(),
            ViewAction::OpenSettings
        );
    }

    #[test]
    fn a_bad_node_is_skipped_and_its_siblings_stay() {
        let tree = json!({ "type": "stack", "children": [
            { "type": "text", "text": "one" },
            { "type": "hologram", "text": "from a newer Coqo" },
            { "type": "text", "text": 5 },
            "not a node",
            { "type": "badge", "text": "two", "tone": "purple" },
            { "type": "text", "text": "three", "unknownField": [1, 2] } ] });
        let (parsed, skipped) = parse_tree(&tree);
        let texts: Vec<_> = parsed
            .children
            .iter()
            .map(|c| match &c.node {
                ViewNode::Text { text, .. } => text.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(texts, ["one", "three"]);
        assert_eq!(skipped.len(), 4, "{skipped:?}");
        assert_eq!(skipped[0].path, "/children/1");
        assert!(skipped[0].reason.contains("hologram"), "{skipped:?}");
        assert!(skipped[1].reason.contains("text"), "{skipped:?}");
    }

    #[test]
    fn an_unknown_action_disables_its_button_and_not_the_tree() {
        let tree = json!({ "type": "stack", "children": [
            { "type": "button", "id": "x", "label": "X", "action": { "type": "launch_missiles" } },
            { "type": "button", "id": "y", "label": "Y", "action": { "type": "open_file" } },
            { "type": "row", "title": "r", "onClick": { "type": "teleport" } } ] });
        let (parsed, skipped) = parse_tree(&tree);
        assert_eq!(parsed.children.len(), 3);
        assert!(
            parsed.children[0]
                .action_error
                .as_deref()
                .unwrap()
                .contains("launch_missiles")
        );
        assert!(parsed.children[1].action_error.is_some());
        assert!(parsed.children[2].action_error.is_some());
        assert_eq!(skipped.len(), 3);
        assert!(matches!(
            parsed.children[0].node,
            ViewNode::Button { action: None, .. }
        ));
    }

    #[test]
    fn limits_are_checked_again() {
        // Depth: a stack nested 40 levels.
        let mut deep = json!({ "type": "text", "text": "bottom" });
        for _ in 0..39 {
            deep = json!({ "type": "stack", "children": [deep] });
        }
        let (parsed, skipped) = parse_tree(&deep);
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].reason.contains("deeper"));
        assert_eq!(parsed.count(), MAX_DEPTH);

        // Width: 6,000 nodes keep the first 5,000 (the stack counts as one).
        let wide = json!({ "type": "stack", "children":
            (0..6_000).map(|i| json!({ "type": "text", "text": i.to_string() })).collect::<Vec<_>>() });
        let (parsed, skipped) = parse_tree(&wide);
        assert_eq!(parsed.count(), MAX_NODES);
        assert_eq!(skipped.len(), 1, "one reason for all the rest: {skipped:?}");

        // Strings are cut at a character boundary.
        let huge = "é".repeat(MAX_STRING_BYTES);
        let (parsed, _) = parse_tree(&json!({ "type": "text", "text": huge }));
        let ViewNode::Text { text, .. } = &parsed.node else {
            panic!()
        };
        assert!(text.len() <= MAX_STRING_BYTES && text.len() > MAX_STRING_BYTES - 2);
    }

    /// A table of `rows` empty rows and `columns` columns: ~16 bytes of JSON
    /// per row and column.
    fn empty_table(rows: usize, columns: usize) -> Value {
        json!({ "type": "table",
            "columns": (0..columns).map(|c| json!({ "id": c.to_string() })).collect::<Vec<_>>(),
            "rows": (0..rows).map(|_| json!({})).collect::<Vec<_>>() })
    }

    #[test]
    fn a_table_counts_its_rows_and_cells_and_keeps_32_columns() {
        // #1022: 1000 × 1000 is ~16 KB of JSON and would be a million cells.
        let tree = empty_table(1_000, 1_000);
        assert!(serde_json::to_vec(&tree).unwrap().len() < 20_000);
        let (parsed, skipped) = parse_tree(&tree);
        let ViewNode::Table { columns, rows } = &parsed.node else {
            panic!("{parsed:?}")
        };
        assert_eq!(columns.len(), 32);
        // The table and its 32 headers, then rows of 1 + 32 cells while
        // they fit in 5,000.
        assert_eq!(rows.len(), (5_000 - 1 - 32) / 33);
        assert!(parsed.count() <= MAX_NODES, "{}", parsed.count());
        assert_eq!(parsed.count(), 1 + 32 + rows.len() * 33);
        let reasons: Vec<_> = skipped
            .iter()
            .map(|s| (s.path.as_str(), &*s.reason))
            .collect();
        assert_eq!(
            reasons,
            [
                ("/columns/32", "more than 32 columns"),
                ("/rows/150", "more than 5000 nodes"),
            ]
        );

        // A table that fits is kept whole, and counts the same way.
        let (parsed, skipped) = parse_tree(&empty_table(10, 3));
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(parsed.count(), 1 + 3 + 10 * 4);

        // Past the budget, the nodes after a cut table are skipped too.
        let tree = json!({ "type": "stack", "children": [
            empty_table(1_000, 4), { "type": "text", "text": "after" } ] });
        let (parsed, skipped) = parse_tree(&tree);
        assert_eq!(parsed.children.len(), 1);
        assert_eq!(skipped.len(), 1, "one reason for all the rest: {skipped:?}");
    }

    #[test]
    fn badges_and_options_are_capped_and_counted() {
        let badges: Vec<Value> = (0..20).map(|i| json!({ "text": i.to_string() })).collect();
        let options: Vec<Value> = (0..1_000)
            .map(|i| json!({ "value": i.to_string() }))
            .collect();
        let tree = json!({ "type": "stack", "children": [
            { "type": "row", "title": "r", "badges": badges },
            { "type": "select", "id": "s", "options": options } ] });
        let (parsed, skipped) = parse_tree(&tree);
        let ViewNode::Row { badges, .. } = &parsed.children[0].node else {
            panic!()
        };
        assert_eq!(badges.len(), 8);
        let ViewNode::Select { options, .. } = &parsed.children[1].node else {
            panic!()
        };
        assert_eq!(options.len(), 200);
        let reasons: Vec<_> = skipped
            .iter()
            .map(|s| (s.path.as_str(), &*s.reason))
            .collect();
        assert_eq!(
            reasons,
            [
                ("/children/0/badges/8", "more than 8 badges"),
                ("/children/1/options/200", "more than 200 options"),
            ]
        );
        // The stack, the row and its 8 badges, the select and its 200 options.
        assert_eq!(parsed.count(), 1 + 1 + 8 + 1 + 200);

        // Badges and options count toward the 5,000: 1,000 rows of 8
        // badges are 9,000.
        let rows: Vec<Value> = (0..1_000)
            .map(|i| {
                json!({ "type": "row", "title": i.to_string(),
                "badges": (0..8).map(|b| json!({ "text": b.to_string() })).collect::<Vec<_>>() })
            })
            .collect();
        let (parsed, skipped) = parse_tree(&json!({ "type": "list", "children": rows }));
        assert!(parsed.count() <= MAX_NODES, "{}", parsed.count());
        assert_eq!(parsed.children.len(), (MAX_NODES - 1) / 9);
        assert_eq!(skipped.len(), 1, "{skipped:?}");
    }

    #[test]
    fn a_tree_that_is_not_a_node_is_an_empty_view() {
        for tree in [json!(null), json!([1]), json!("x"), json!({})] {
            let (parsed, skipped) = parse_tree(&tree);
            assert_eq!(parsed, ParsedNode::empty_stack());
            assert_eq!(skipped.len(), 1);
        }
    }

    fn arbitrary_json() -> impl Strategy<Value = Value> {
        let types = prop::sample::select(vec![
            "stack", "section", "heading", "text", "markdown", "code", "badge", "progress", "list",
            "row", "table", "empty", "button", "input", "select", "nope",
        ]);
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(|n| json!(n)),
            any::<f64>().prop_map(|n| json!(n)),
            ".{0,12}".prop_map(Value::String),
            // Strings past the cut.
            Just(Value::String("x".repeat(MAX_STRING_BYTES + 10))),
        ];
        leaf.prop_recursive(48, 400, 8, move |inner| {
            let keys = prop::sample::select(vec![
                "children", "actions", "action", "onClick", "title", "text", "value", "tone",
                "level", "rows", "cells", "columns", "options", "id", "key", "type", "status",
                "badges", "expanded", "line",
            ]);
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
                prop::collection::vec((keys, inner.clone()), 0..8).prop_map(|fields| {
                    Value::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
                }),
                (types.clone(), prop::collection::vec(inner, 0..6)).prop_map(|(t, children)| {
                    json!({ "type": t, "children": children, "title": "t", "text": "x", "id": "i",
                            "action": { "type": "event", "id": "e" } })
                }),
            ]
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn arbitrary_json_never_panics(tree in arbitrary_json()) {
            let (parsed, skipped) = parse_tree(&tree);
            prop_assert!(parsed.count() <= MAX_NODES);
            prop_assert!(skipped.len() <= MAX_SKIPPED);
        }
    }
}
