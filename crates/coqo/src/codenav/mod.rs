// SPDX-License-Identifier: Apache-2.0

//! Code navigation (PLAN §7.1, issue #451): go to definition, declaration,
//! type definition and implementation, find references, and back/forward
//! through where the user has been. The visual language is in
//! `docs/design/navigation.md`.
//!
//! - **Asking:** Ctrl/Cmd+click on an identifier (the editor underlines it
//!   while the modifier is held, without asking anyone), the editor's
//!   right-click menu, the palette or a key. The file tab sends the
//!   cursor's position to the daemon's `lsp/*` routes ([`Navigator::go`])
//!   only then: request on click.
//! - **Answers:** one target opens at once; several open a picker that
//!   lists them across languages (a Kotlin call into Java shows both,
//!   ADR 0041); references open a results tab grouped by file
//!   ([`results`]). Workspace files open in their file tab; a file outside
//!   the workspace (a JDK's sources) and a document only the server can
//!   show (a class in a jar, `jdt://`) open read-only ([`readonly`]).
//! - **On a declaration** (#1036): a definition or a declaration (#1074)
//!   asked on the symbol's own declaration shows its usages instead, as
//!   IntelliJ does: the only one opens at once, several open the picker,
//!   with one row for a line that uses it more than once.
//! - **Speed:** nothing shows for the first 100 ms of a request; a slower
//!   one shows a quiet "Finding…" chip. A newer request supersedes an older
//!   one in the daemon (`LSP_CANCELLED`), and its late answer is dropped.
//! - **Which source answers** ([`source`], ADR 0049, #620): the file's
//!   language server when it is enabled and Ready. A server that is
//!   starting or loading the project is asked first too, and its answer
//!   wins when it finds something within 3 s (ADR 0056); otherwise, and
//!   when it is off, missing or crashed, the symbol index ([`fallback`],
//!   #301, #574). A request the Ready server fails
//!   falls back to the index, keeping the server's error. Every answer
//!   shows a chip saying who answered, with the details in its tooltip.
//!   With nothing found, a notice says why, linking to the ⚡ bolt when
//!   the language is off.
//! - **Peek:** a definition's lines inline, under the line it was asked
//!   from ([`peek`]).
//! - **Hierarchies:** the type hierarchy (subtypes, supertypes) and the
//!   call hierarchy (callers, callees) open a tab that expands lazily
//!   ([`hierarchy`]).
//! - **Outline:** with the file's language on, the language server's
//!   symbols replace the parsed outline and breadcrumbs
//!   (`CodeEditor::set_server_outline`).
//! - **History:** every jump remembers where it came from. Back and forward
//!   walk that history across files and tabs; "Go to last edit location"
//!   returns to the last place the user typed ([`history`]).

pub mod fallback;
pub mod hierarchy;
pub mod history;
pub mod navigator;
pub mod peek;
pub mod readonly;
pub mod results;
pub mod source;

use coqo_protocol::methods::lsp::{Location, Pos, Target, TextRange};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_ui::{
    dock::register_tab_kind,
    gpui::{App, Context, Div, InteractiveElement as _, Stateful, Window},
};

pub use navigator::Navigator;

use crate::commands::Command;
use crate::shell::Shell;

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    navigate,
    [
        /// Go to the definition of the symbol at the cursor.
        GoToDefinition,
        /// Go to the declaration of the symbol at the cursor.
        GoToDeclaration,
        /// Go to the type of the symbol at the cursor.
        GoToTypeDefinition,
        /// Go to the implementations of the symbol at the cursor.
        GoToImplementation,
        /// List every reference to the symbol at the cursor.
        FindReferences,
        /// Show the definition of the symbol at the cursor inline.
        PeekDefinition,
        /// Show the subtypes and supertypes of the type at the cursor.
        ShowTypeHierarchy,
        /// Show the callers and callees of the function at the cursor.
        ShowCallHierarchy,
        /// Go back to where you were before the last jump.
        NavigateBack,
        /// Go forward again.
        NavigateForward,
        /// Go to where you last typed.
        GoToLastEdit,
        /// Close the navigation picker or notice.
        DismissNavigation,
    ]
);

/// What to look for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavKind {
    Definition,
    Declaration,
    TypeDefinition,
    Implementation,
    References,
}

impl NavKind {
    /// "definition", for "No definition found".
    pub fn noun(self) -> &'static str {
        match self {
            NavKind::Definition => "definition",
            NavKind::Declaration => "declaration",
            NavKind::TypeDefinition => "type definition",
            NavKind::Implementation => "implementation",
            NavKind::References => "reference",
        }
    }

    /// The picker's title.
    pub fn title(self) -> &'static str {
        match self {
            NavKind::Definition => "Definitions",
            NavKind::Declaration => "Declarations",
            NavKind::TypeDefinition => "Type definitions",
            NavKind::Implementation => "Implementations",
            NavKind::References => "References",
        }
    }
}

/// Where a request starts: a position in a workspace file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub workspace: WorkspaceId,
    pub root: RootId,
    pub path: String,
    /// Line and UTF-8 column.
    pub at: Pos,
    /// The buffer revision `at` refers to.
    pub rev: Option<u64>,
    /// The identifier at `at`, for titles ("References to total").
    pub word: Option<String>,
    /// The text of `at`'s line, for sources that count characters.
    pub line: String,
    /// Asked from a document outside the workspace, opened read-only by a
    /// jump (#949): the location that opened it. Then `root` and `path`
    /// mean nothing, and the server that showed it answers alone.
    pub outside: Option<Box<Location>>,
}

impl Origin {
    /// Where the request was made, for the history.
    pub fn place(&self) -> history::Place {
        let doc = match &self.outside {
            Some(location) => history::Doc::ReadOnly {
                workspace: self.workspace.clone(),
                location: location.clone(),
            },
            None => history::Doc::File {
                workspace: self.workspace.clone(),
                root: self.root,
                path: self.path.clone(),
            },
        };
        history::Place { doc, at: self.at }
    }
}

/// The keys. VS Code's: F12 and its modifiers; back and forward on
/// Ctrl+- / Ctrl+Shift+- (macOS) and Ctrl+Alt+- / Ctrl+Shift+- (elsewhere).
#[cfg(target_os = "macos")]
mod keys {
    pub const IMPLEMENTATION: &str = "cmd-f12";
    pub const BACK: &str = "ctrl--";
    pub const FORWARD: &str = "ctrl-shift--";
    pub const LAST_EDIT: &str = "cmd-shift-backspace";
}
#[cfg(not(target_os = "macos"))]
mod keys {
    pub const IMPLEMENTATION: &str = "ctrl-f12";
    pub const BACK: &str = "ctrl-alt--";
    pub const FORWARD: &str = "ctrl-shift--";
    pub const LAST_EDIT: &str = "ctrl-shift-backspace";
}

/// Register the commands, their keys and the tab kinds.
pub fn init(cx: &mut App) {
    crate::shell::window_actions::register(cx, "codenav", on_actions);
    let file = crate::files::editor::KEY_CONTEXT;
    crate::commands::register(
        cx,
        [
            Command::new(
                "navigate.definition",
                "Go to definition",
                "Navigate",
                GoToDefinition,
            )
            .key("f12")
            .context(file),
            Command::new(
                "navigate.declaration",
                "Go to declaration",
                "Navigate",
                GoToDeclaration,
            )
            .context(file),
            Command::new(
                "navigate.type_definition",
                "Go to type definition",
                "Navigate",
                GoToTypeDefinition,
            )
            .context(file),
            Command::new(
                "navigate.implementation",
                "Go to implementations",
                "Navigate",
                GoToImplementation,
            )
            .key(keys::IMPLEMENTATION)
            .context(file),
            Command::new(
                "navigate.references",
                "Find references",
                "Navigate",
                FindReferences,
            )
            .key("shift-f12")
            .context(file),
            Command::new(
                "navigate.peek_definition",
                "Peek definition",
                "Navigate",
                PeekDefinition,
            )
            .key("alt-f12")
            .context(file),
            Command::new(
                "navigate.type_hierarchy",
                "Show type hierarchy",
                "Navigate",
                ShowTypeHierarchy,
            )
            .context(file),
            Command::new(
                "navigate.call_hierarchy",
                "Show call hierarchy",
                "Navigate",
                ShowCallHierarchy,
            )
            .context(file),
            Command::new("navigate.back", "Navigate back", "Navigate", NavigateBack)
                .key(keys::BACK),
            Command::new(
                "navigate.forward",
                "Navigate forward",
                "Navigate",
                NavigateForward,
            )
            .key(keys::FORWARD),
            Command::new(
                "navigate.last_edit",
                "Go to last edit location",
                "Navigate",
                GoToLastEdit,
            )
            .key(keys::LAST_EDIT),
        ],
    );
    navigator::init(cx);
    register_tab_kind(cx, readonly::KIND, |_, _, _| None);
    register_tab_kind(cx, results::KIND, |_, _, _| None);
    register_tab_kind(cx, hierarchy::KIND, |_, _, _| None);
}

/// The window-level navigation actions, for the shell's root element.
pub fn on_actions(el: Stateful<Div>, cx: &mut Context<Shell>) -> Stateful<Div> {
    el.on_action(cx.listener(|_, _: &NavigateBack, window, cx| {
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, cx| nav.back(window, cx));
        }
    }))
    .on_action(cx.listener(|_, _: &NavigateForward, window, cx| {
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, cx| nav.forward(window, cx));
        }
    }))
    .on_action(cx.listener(|_, _: &GoToLastEdit, window, cx| {
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, cx| nav.last_edit(window, cx));
        }
    }))
    .on_action(cx.listener(|_, _: &DismissNavigation, window, cx| {
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, cx| nav.dismiss(window, cx));
        }
    }))
}

/// Navigate from `origin` in `window`.
pub fn go(kind: NavKind, origin: Origin, window: &mut Window, cx: &mut App) {
    if let Some(nav) = Navigator::for_window(window, cx) {
        nav.update(cx, |nav, cx| nav.go(kind, origin, window, cx));
    }
}

/// Peek at the definition of the symbol at `origin`, under `anchor` (a
/// point in the window).
pub fn peek(
    origin: Origin,
    anchor: coqo_ui::gpui::Point<coqo_ui::gpui::Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(nav) = Navigator::for_window(window, cx) {
        nav.update(cx, |nav, cx| nav.peek(origin, anchor, window, cx));
    }
}

/// Open `kind`'s hierarchy of the symbol at `origin` in `window`.
pub fn show_hierarchy(
    kind: hierarchy::HierarchyKind,
    origin: Origin,
    window: &mut Window,
    cx: &mut App,
) {
    // After the asking tab's update: opening a tab reads the active one.
    window.defer(cx, move |window, cx| {
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, cx| nav.open_hierarchy(kind, origin, window, cx));
        }
    });
}

/// A location's file name and the folder it is in, for rows: `Cart.kt`
/// and `src/main/kotlin/shop`; a virtual document's name and its archive.
pub fn display_parts(location: &Location) -> (String, String) {
    match &location.target {
        Target::Workspace { path, .. } | Target::External { path } => {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            (name.to_owned(), dir.to_owned())
        }
        Target::Virtual {
            name,
            binary_name,
            archive,
            scheme,
            ..
        } => {
            let from = archive
                .as_deref()
                .map(|a| a.rsplit('/').next().unwrap_or(a).to_owned())
                .unwrap_or_else(|| scheme.clone());
            let what = binary_name.clone().unwrap_or_default();
            let detail = if what.is_empty() {
                from
            } else {
                format!("{what} · {from}")
            };
            (name.clone(), detail)
        }
    }
}

/// The language a location is in, by its file name (`Kotlin`), for mixed
/// result lists.
pub fn language_of(location: &Location) -> Option<&'static str> {
    let (name, _) = display_parts(location);
    let name = name.split('?').next().unwrap_or(&name);
    let name = name.strip_suffix(".class").map_or(name.to_owned(), |base| {
        // A class file shows its source language: Java unless told.
        format!("{base}.java")
    });
    coqo_syntax::Language::for_path(&name).map(coqo_syntax::Language::name)
}

/// Where a location's range starts, 1-based, for rows.
pub fn line_label(range: &TextRange) -> String {
    format!("{}", range.start.line + 1)
}

#[cfg(all(test, unix))]
mod tests;
