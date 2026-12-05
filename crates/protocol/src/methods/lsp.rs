// SPDX-License-Identifier: Apache-2.0

//! `lsp/*`: language intelligence from the language servers the daemon runs
//! (PLAN §7.1, §7.1.1; ADR 0042, issue #47).
//!
//! The daemon spawns and supervises language servers per workspace project
//! root and server (`vtsls`, JDT LS, kotlin-lsp, …), keeps them in sync with
//! the replicated buffers, and answers these routes with **provider-neutral
//! Coqo types**, never raw LSP JSON. Several servers can serve one workspace,
//! and even one file: a request is routed to every running server whose
//! document filters match the file, and list results (navigation, symbols,
//! code actions, diagnostics, …) are merged.
//!
//! **Addressing.** A document is `(workspace, root, path)` like
//! [`buffer/open`](super::buffer::Open). The file need not be open in a
//! buffer: the daemon then shows the server its text on disk.
//!
//! **Positions** ([`Pos`]) are a 0-based line and a column in **UTF-8 bytes**
//! within the line, in requests and results alike, whatever encoding the
//! server negotiated. A request may carry the buffer revision `rev` its
//! position refers to; the daemon waits (briefly) for its mirror of the
//! buffer to reach it. Results carry the `rev` they were computed against.
//!
//! **Targets.** Every location names its [`Target`]: a workspace file, a
//! file outside the workspace, or a *virtual* document that only the server
//! can show (a class in a jar, decompiled sources: `jdt://…`, `jar:…`),
//! whose read-only text [`VirtualDocument`] fetches. Each location also keeps
//! the server's own URI and the server's id, so cross-language stitching
//! (mixed Java and Kotlin, #83) can map a binary target back to a source.
//! Navigation goes on from such a document with [`NavigateOutside`], asked
//! of the server that showed it (#949).
//!
//! **Stale requests.** A newer request of the same kind from the same
//! connection supersedes an older one still in flight (the user moved on):
//! the daemon sends the server `$/cancelRequest` and the older request fails
//! with [`LSP_CANCELLED`](super::codes::LSP_CANCELLED). Kinds: completion,
//! hover, signature help, go-to (definition, declaration, type definition,
//! implementation), references, highlights, code actions and workspace
//! symbols per connection; inlay hints and semantic tokens per connection and
//! file. Hierarchy expansions, resolves, rename and formatting are never
//! superseded.
//!
//! **Lifecycle.** Servers run only when started ([`Start`]); the ⚡ bolt
//! (#48) decides when. A request for a file whose server is not running fails
//! with [`LSP_NOT_RUNNING`](super::codes::LSP_NOT_RUNNING), naming the
//! servers that could serve it. [`Events`] streams server state, progress,
//! messages and pushed diagnostics.
//!
//! **Access:** every route takes the daemon token only. Agents navigate with
//! their own harness's tools (ADR 0014).

use serde::{Deserialize, Serialize};

use super::workspace::{RootId, WorkspaceId};
use crate::method::{Method, Topic};

// ---- positions and documents ------------------------------------------------

/// A position: 0-based line, and column in UTF-8 bytes within the line.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Pos {
    /// 0-based line.
    pub line: u32,
    /// UTF-8 byte offset within the line.
    pub col: u32,
}

impl Pos {
    /// Line `line`, column `col`.
    pub fn new(line: u32, col: u32) -> Self {
        Self { line, col }
    }
}

/// A range between two positions (`end` exclusive).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct TextRange {
    /// First position.
    pub start: Pos,
    /// One past the last position.
    pub end: Pos,
}

impl TextRange {
    /// From `start` to `end`.
    pub fn new(start: Pos, end: Pos) -> Self {
        Self { start, end }
    }
}

/// Params of the routes about a whole document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DocParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// The buffer revision the request is about, if the caller has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}

/// Params of the routes about a position in a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct AtParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// The position.
    pub at: Pos,
    /// The buffer revision `at` refers to, if the caller has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}

/// Params of the routes about a range of a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RangeParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// The range.
    pub range: TextRange,
    /// The buffer revision `range` refers to, if the caller has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}

/// Where a location is.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Target {
    /// A file in one of the workspace's roots.
    #[serde(rename_all = "camelCase")]
    Workspace {
        /// The root.
        root: RootId,
        /// `/`-separated path relative to the root.
        path: String,
    },
    /// A file on disk outside the workspace (a JDK's sources, a dependency
    /// checked out elsewhere). Open it read-only.
    #[serde(rename_all = "camelCase")]
    External {
        /// Absolute path.
        path: String,
    },
    /// A document only its server can show: a class inside a jar, decompiled
    /// sources, a generated file. Fetch its read-only text with
    /// [`VirtualDocument`].
    #[serde(rename_all = "camelCase")]
    Virtual {
        /// The URI scheme (`jdt`, `jar`, …).
        scheme: String,
        /// A short display name (`String.class`, `List.kt`).
        name: String,
        /// The fully qualified name of the class it shows, when the URI says
        /// (`java.lang.String`): the key to map it back to a source file in
        /// another language (#83).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binary_name: Option<String>,
        /// The archive it is in, when the URI says (an absolute jar path).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archive: Option<String>,
        /// Whether the daemon can fetch its text (the server, or Coqo, can
        /// read this scheme).
        fetchable: bool,
    },
}

/// A place a server pointed at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Location {
    /// Where.
    pub target: Target,
    /// The server's URI for it, verbatim (for [`VirtualDocument`] and for
    /// stitching results of several servers).
    pub uri: String,
    /// The whole range (a definition's full extent, a reference's word).
    pub range: TextRange,
    /// The part to select and reveal (a definition's name), when the server
    /// gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<TextRange>,
    /// The span at the request's position the result is for (the word under
    /// the cursor), when the server gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<TextRange>,
    /// The id of the server that answered.
    pub server: String,
}

/// A server that could not answer its part of a request. The others' answers
/// are still in the result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServerProblem {
    /// The server's id.
    pub server: String,
    /// What went wrong.
    pub message: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

// ---- navigation -------------------------------------------------------------

/// Result of the go-to routes and [`References`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct NavResult {
    /// The buffer revision the request's position was read at.
    pub rev: u64,
    /// Every location, merged across servers, without duplicates.
    pub locations: Vec<Location>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Params of [`References`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReferencesParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// The position.
    pub at: Pos,
    /// The buffer revision `at` refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    /// Include the declaration itself.
    #[serde(default)]
    pub include_declaration: bool,
}

/// How a highlighted occurrence uses its symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum HighlightKind {
    /// A textual occurrence.
    Text,
    /// A read.
    Read,
    /// A write.
    Write,
}

/// One occurrence of the symbol at a position, in the same document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Highlight {
    /// Where.
    pub range: TextRange,
    /// Read, write or text.
    pub kind: HighlightKind,
}

/// Result of [`Highlights`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct HighlightsResult {
    /// The revision.
    pub rev: u64,
    /// The occurrences.
    pub highlights: Vec<Highlight>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// What a symbol is (LSP's symbol kinds).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs)]
pub enum SymbolKind {
    File,
    Module,
    Namespace,
    Package,
    Class,
    Method,
    Property,
    Field,
    Constructor,
    Enum,
    Interface,
    Function,
    Variable,
    Constant,
    String,
    Number,
    Boolean,
    Array,
    Object,
    Key,
    Null,
    EnumMember,
    Struct,
    Event,
    Operator,
    TypeParameter,
    /// A kind this version of Coqo does not know.
    Other,
}

/// A symbol of a document, with the symbols inside it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DocumentSymbol {
    /// The name.
    pub name: String,
    /// More about it (a signature).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What it is.
    pub kind: SymbolKind,
    /// Marked deprecated.
    #[serde(default, skip_serializing_if = "is_false")]
    pub deprecated: bool,
    /// Its whole extent.
    pub range: TextRange,
    /// Its name.
    pub selection: TextRange,
    /// The symbols inside it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<DocumentSymbol>,
}

/// Result of [`DocumentSymbols`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DocumentSymbolsResult {
    /// The revision.
    pub rev: u64,
    /// The server that answered (the first that can).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The outline.
    pub symbols: Vec<DocumentSymbol>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Params of [`WorkspaceSymbols`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct WorkspaceSymbolsParams {
    /// The workspace: every running server of it is asked.
    pub workspace: WorkspaceId,
    /// What to look for (servers match fuzzily).
    pub query: String,
    /// At most this many symbols (default 200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// A symbol somewhere in the workspace (or its dependencies).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct WorkspaceSymbol {
    /// The name.
    pub name: String,
    /// What it is.
    pub kind: SymbolKind,
    /// The symbol containing it (a class, a package).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// Where it is.
    pub target: Target,
    /// The server's URI for it.
    pub uri: String,
    /// Its range, unless the server left it for later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    /// The server that found it.
    pub server: String,
}

/// Result of [`WorkspaceSymbols`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct WorkspaceSymbolsResult {
    /// The symbols, merged across servers.
    pub symbols: Vec<WorkspaceSymbol>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// An item of a type or call hierarchy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct HierarchyItem {
    /// Pass it to the expanding routes ([`Supertypes`], [`IncomingCalls`],
    /// …). It names the item to the server that made it; it is gone when
    /// that server restarts ([`LSP_STALE_HANDLE`](super::codes::LSP_STALE_HANDLE)).
    pub handle: String,
    /// The name.
    pub name: String,
    /// What it is.
    pub kind: SymbolKind,
    /// More about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Where it is.
    pub target: Target,
    /// The server's URI for it.
    pub uri: String,
    /// Its whole extent.
    pub range: TextRange,
    /// Its name.
    pub selection: TextRange,
    /// The server that made it.
    pub server: String,
}

/// Result of [`PrepareTypeHierarchy`] and [`PrepareCallHierarchy`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrepareHierarchyResult {
    /// The revision.
    pub rev: u64,
    /// The items at the position (usually one per server).
    pub items: Vec<HierarchyItem>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Params of the hierarchy expansions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct HierarchyParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// [`HierarchyItem::handle`].
    pub item: String,
}

/// Result of [`Supertypes`] and [`Subtypes`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct TypeHierarchyResult {
    /// The super- or subtypes.
    pub items: Vec<HierarchyItem>,
}

/// One call edge of a call hierarchy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct HierarchyCall {
    /// The caller ([`IncomingCalls`]) or the callee ([`OutgoingCalls`]).
    pub item: HierarchyItem,
    /// The call sites: in the caller's file for incoming calls, in the
    /// expanded item's file for outgoing calls.
    pub ranges: Vec<TextRange>,
}

/// Result of [`IncomingCalls`] and [`OutgoingCalls`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CallsResult {
    /// The calls.
    pub calls: Vec<HierarchyCall>,
}

// ---- documents read-only ------------------------------------------------------

/// What a navigation request outside the workspace asks for
/// ([`NavigateOutside`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum NavWhat {
    /// Where it is defined.
    Definition,
    /// Where it is declared.
    Declaration,
    /// Its type's definition.
    TypeDefinition,
    /// Its implementations.
    Implementation,
    /// Every reference to it, its declaration included.
    References,
}

/// Params of [`NavigateOutside`]: a position in a document a jump opened
/// read-only, outside the workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct OutsideAtParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The server that showed the document ([`Location::server`]): it is
    /// the one asked.
    pub server: String,
    /// The document ([`Location::uri`]): a `file://` URI outside the
    /// workspace (a JDK's or a toolchain's sources), or a server's own
    /// (`jdt://`).
    pub uri: String,
    /// The position.
    pub at: Pos,
    /// What to look for.
    pub what: NavWhat,
}

/// Params of [`VirtualDocument`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct VirtualDocumentParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// [`Location::uri`] of a [`Target::Virtual`].
    pub uri: String,
    /// The server that produced it ([`Location::server`]).
    pub server: String,
}

/// Result of [`VirtualDocument`]: read-only text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct VirtualDocumentResult {
    /// The URI.
    pub uri: String,
    /// The text. Positions of locations into it are in this text.
    pub text: String,
    /// The language id, when known (`java`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

// ---- markup, hover, signature help -------------------------------------------

/// How [`Markup::value`] is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum MarkupKind {
    /// Plain text.
    Plaintext,
    /// Markdown (code blocks fenced with their language).
    Markdown,
}

/// Documentation text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Markup {
    /// The format.
    pub kind: MarkupKind,
    /// The text.
    pub value: String,
}

/// What a server says about the symbol at a position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Hover {
    /// The text.
    pub contents: Markup,
    /// The span it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    /// The server.
    pub server: String,
}

/// Result of [`HoverInfo`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct HoverResult {
    /// The revision.
    pub rev: u64,
    /// One per server that had something to say.
    pub hovers: Vec<Hover>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// One parameter of a [`Signature`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SignatureParameter {
    /// Its text.
    pub label: String,
    /// Its UTF-8 byte span in the signature's label, when it is found there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<(u32, u32)>,
    /// Its documentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documentation: Option<Markup>,
}

/// One signature of a callable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Signature {
    /// The signature's text.
    pub label: String,
    /// Its documentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documentation: Option<Markup>,
    /// Its parameters.
    pub parameters: Vec<SignatureParameter>,
    /// The parameter being typed, if it differs from the help's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_parameter: Option<u32>,
}

/// Help with the call being typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SignatureHelp {
    /// The overloads.
    pub signatures: Vec<Signature>,
    /// The one to show.
    pub active_signature: u32,
    /// The parameter being typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_parameter: Option<u32>,
    /// The server.
    pub server: String,
}

/// Result of [`SignatureHelpInfo`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SignatureHelpResult {
    /// The revision.
    pub rev: u64,
    /// The help, from the first server that had any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<SignatureHelp>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

// ---- completion -------------------------------------------------------------

/// Params of [`Completion`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CompletionParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// The cursor.
    pub at: Pos,
    /// The buffer revision `at` refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    /// The character typed that asked for completion (`.`), if any;
    /// otherwise completion was invoked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
}

/// What a completion inserts (LSP's completion item kinds).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs)]
pub enum CompletionKind {
    Text,
    Method,
    Function,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Module,
    Property,
    Unit,
    Value,
    Enum,
    Keyword,
    Snippet,
    Color,
    File,
    Reference,
    Folder,
    EnumMember,
    Constant,
    Struct,
    Event,
    Operator,
    TypeParameter,
    /// A kind this version of Coqo does not know.
    Other,
}

/// How [`CompletionItem::insert`] is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum InsertFormat {
    /// Literal text.
    #[default]
    Plain,
    /// An LSP snippet (`$1`, `${2:name}`, `$0`).
    Snippet,
}

/// An edit of a document: replace `range` with `text`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RangeEdit {
    /// What to replace.
    pub range: TextRange,
    /// The replacement.
    pub text: String,
}

/// One completion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CompletionItem {
    /// Pass to [`ResolveCompletion`] for documentation and extra edits the
    /// server computes lazily; `None` when there is nothing to resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// What the list shows.
    pub label: String,
    /// What it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<CompletionKind>,
    /// A signature or type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Documentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documentation: Option<Markup>,
    /// Marked deprecated.
    #[serde(default, skip_serializing_if = "is_false")]
    pub deprecated: bool,
    /// Select it first.
    #[serde(default, skip_serializing_if = "is_false")]
    pub preselect: bool,
    /// Sort by this (else the label).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_text: Option<String>,
    /// Filter by this (else the label).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_text: Option<String>,
    /// What to insert.
    pub insert: String,
    /// The range `insert` replaces; `None`: the word before the cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    /// Plain or snippet.
    #[serde(default)]
    pub format: InsertFormat,
    /// More edits elsewhere in the document (an import).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_edits: Vec<RangeEdit>,
    /// Characters that accept it when typed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commit_characters: Vec<String>,
    /// The server.
    pub server: String,
}

/// Result of [`Completion`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CompletionResult {
    /// The revision.
    pub rev: u64,
    /// The items, merged across servers.
    pub items: Vec<CompletionItem>,
    /// Typing more should ask again rather than filter this list.
    pub incomplete: bool,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Params of [`ResolveCompletion`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ResolveParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// [`CompletionItem::handle`].
    pub handle: String,
}

// ---- edits: rename, code actions, formatting ------------------------------------

/// The edits to one file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FileEdits {
    /// The file.
    pub target: Target,
    /// The server's URI for it.
    pub uri: String,
    /// The edits, in the file's coordinates before any of them.
    pub edits: Vec<RangeEdit>,
}

/// A file an edit could not be applied to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ApplyFailure {
    /// The server's URI for the file.
    pub uri: String,
    /// Why.
    pub message: String,
}

/// What applying an edit did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Applied {
    /// Open buffers edited (the change is unsaved, and undoable there).
    pub buffers: u32,
    /// Files written on disk (none was open).
    pub files: u32,
    /// Files left alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<ApplyFailure>,
}

/// An edit across files: what [`Rename`] and [`ApplyCodeAction`] return.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct EditResult {
    /// The edits, file by file.
    pub files: Vec<FileEdits>,
    /// What applying them did; `None` if they were not applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<Applied>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Result of [`PrepareRename`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrepareRenameResult {
    /// The revision.
    pub rev: u64,
    /// The span that would be renamed; `None` if nothing can be renamed
    /// here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    /// The current name to start from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// The server that would rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Params of [`Rename`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RenameParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// The symbol's position.
    pub at: Pos,
    /// The buffer revision `at` refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    /// The new name.
    pub new_name: String,
    /// Apply the edit through the daemon's write path (open buffers are
    /// edited, other files written); otherwise only return it.
    #[serde(default)]
    pub apply: bool,
}

/// Params of [`CodeActions`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CodeActionsParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// The selection (or the cursor, as an empty range).
    pub range: TextRange,
    /// The buffer revision `range` refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    /// Only actions of these kinds (`quickfix`, `refactor.extract`, …).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
}

/// A fix or refactoring a server offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CodeAction {
    /// Pass to [`ApplyCodeAction`].
    pub handle: String,
    /// What it does.
    pub title: String,
    /// Its kind (`quickfix`, `refactor.extract.method`, `source.organizeImports`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The server's preferred fix.
    #[serde(default, skip_serializing_if = "is_false")]
    pub preferred: bool,
    /// Why it can't be applied now, if it can't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
    /// The server.
    pub server: String,
}

/// Result of [`CodeActions`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CodeActionsResult {
    /// The revision.
    pub rev: u64,
    /// The actions, merged across servers.
    pub actions: Vec<CodeAction>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Params of [`ApplyCodeAction`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ApplyCodeActionParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// [`CodeAction::handle`].
    pub handle: String,
}

/// Params of [`Format`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FormatParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// Only this range; the whole document otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    /// The buffer revision `range` refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    /// Indent width.
    pub tab_size: u32,
    /// Indent with spaces.
    pub insert_spaces: bool,
    /// Use the file's own indentation: its `.editorconfig`, else what its
    /// text uses. `tab_size` and `insert_spaces` fill in what neither says.
    #[serde(default, skip_serializing_if = "is_false")]
    pub file_indent: bool,
    /// Apply the edits to the open buffer (a `format` change) or the file.
    #[serde(default)]
    pub apply: bool,
}

/// Result of [`Format`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FormatResult {
    /// The revision the edits are against.
    pub rev: u64,
    /// The edits.
    pub edits: Vec<RangeEdit>,
    /// What applying them did, if asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<Applied>,
    /// The server that formatted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

// ---- inlay hints, semantic tokens ------------------------------------------------

/// What an inlay hint shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum InlayHintKind {
    /// An inferred type.
    Type,
    /// A parameter name.
    Parameter,
}

/// Text shown inline that is not in the document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InlayHint {
    /// Where.
    pub at: Pos,
    /// The text.
    pub label: String,
    /// What it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<InlayHintKind>,
    /// Pad before.
    #[serde(default, skip_serializing_if = "is_false")]
    pub padding_left: bool,
    /// Pad after.
    #[serde(default, skip_serializing_if = "is_false")]
    pub padding_right: bool,
    /// A tooltip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    /// The server.
    pub server: String,
}

/// Result of [`InlayHints`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct InlayHintsResult {
    /// The revision.
    pub rev: u64,
    /// The hints, merged across servers.
    pub hints: Vec<InlayHint>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Params of [`SemanticTokens`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SemanticTokensParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root `path` is relative to.
    pub root: RootId,
    /// `/`-separated path of the file, relative to the root.
    pub path: String,
    /// Only this range (the visible lines); the whole document otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    /// The buffer revision `range` refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}

/// One classified span of a line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SemanticToken {
    /// Line.
    pub line: u32,
    /// Column (UTF-8 bytes).
    pub col: u32,
    /// Length in UTF-8 bytes.
    pub len: u32,
    /// Token type (`class`, `parameter`, `function`, …, or the server's own).
    pub kind: String,
    /// Modifiers (`declaration`, `static`, `deprecated`, …).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<String>,
}

/// Result of [`SemanticTokens`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SemanticTokensResult {
    /// The revision.
    pub rev: u64,
    /// The server that classified (the first that can).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The tokens, in document order.
    pub tokens: Vec<SemanticToken>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

// ---- diagnostics ---------------------------------------------------------------

/// How bad a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    /// An error.
    Error,
    /// A warning.
    Warning,
    /// Information.
    Information,
    /// A hint.
    Hint,
}

/// A tag on a diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum DiagnosticTag {
    /// Unused code (fade it).
    Unnecessary,
    /// Deprecated (strike it through).
    Deprecated,
}

/// Another place a diagnostic refers to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RelatedInfo {
    /// Where.
    pub target: Target,
    /// The server's URI.
    pub uri: String,
    /// The range.
    pub range: TextRange,
    /// What about it.
    pub message: String,
}

/// A problem a server found in a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Diagnostic {
    /// Where.
    pub range: TextRange,
    /// How bad (`None`: the server didn't say; show it as an error).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    /// The server's code for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Who found it (`javac`, `ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The message.
    pub message: String,
    /// Tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<DiagnosticTag>,
    /// Related places.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<RelatedInfo>,
    /// The server.
    pub server: String,
}

/// Every diagnostic one server has for one file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FileDiagnostics {
    /// The file.
    pub target: Target,
    /// The server's URI for it.
    pub uri: String,
    /// The server.
    pub server: String,
    /// The buffer revision they are for, when the server said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    /// The diagnostics; empty clears the file's.
    pub diagnostics: Vec<Diagnostic>,
}

/// Result of [`Diagnostics`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DiagnosticsResult {
    /// The revision.
    pub rev: u64,
    /// The diagnostics of every server for the file: pulled from servers
    /// that support it, the last pushed set from the others.
    pub diagnostics: Vec<Diagnostic>,
    /// Servers that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ServerProblem>,
}

/// Result of [`Problems`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ProblemsResult {
    /// The `lsp/events` sequence number this snapshot is at or after:
    /// subscribe with `since` set to it. Events after it may already be in
    /// `files`; applying them again is harmless (each set replaces the last).
    pub seq: u64,
    /// The last pushed diagnostics of every file with problems.
    pub files: Vec<FileDiagnostics>,
}

// ---- servers ---------------------------------------------------------------------

/// Where a server's command was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum CommandSource {
    /// The user's `lsp.<server>.command` setting.
    User,
    /// On `PATH`.
    Path,
    /// A Coqo-managed install under the data directory (#452).
    Managed,
    /// The user's own install in a known place: a VS Code extension's
    /// folder, a JetBrains Toolbox app (#460).
    Known,
    /// The project's own copy: `node_modules/.bin/vtsls`,
    /// `vendor/bin/phpactor` (#487).
    Project,
}

/// How the daemon would run a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CommandInfo {
    /// The program, if found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Where it was found; `None`: missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CommandSource>,
    /// Its version, when known (a managed install's, or what the program
    /// printed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What was tried, in order, when it is missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<String>,
    /// Copies found that said their build has expired (#817: an old
    /// kotlin-lsp on `PATH`), in the order found. They are skipped, unless
    /// `path` is one of them (the user's setting names it, or it is Coqo's
    /// own): then it doesn't run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expired: Vec<String>,
}

/// How Coqo can install a missing server (#452).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct InstallInfo {
    /// `npm`, `archive`, `goInstall` or `pip`.
    pub method: String,
    /// The package, archive or module.
    pub package: String,
    /// The pinned version.
    pub version: String,
    /// What it needs to run (`node`, `java >= 21`, `go`), if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
}

/// The state of one running (or wanted) server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum ServerState {
    /// Wanted, but its command is not found: install it, or set
    /// `lsp.<server>.command`.
    Missing,
    /// Spawned, initializing.
    Starting,
    /// Running, with work in progress (importing a project, indexing).
    Indexing,
    /// Running and idle.
    Ready,
    /// It exited; restarting after a backoff.
    Restarting,
    /// It kept crashing; the daemon gave up. Start it again.
    Failed,
    /// Stopped.
    Stopped,
}

/// Work a server reports as in progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Progress {
    /// The server's token for it.
    pub token: String,
    /// What (`Importing Maven projects`).
    pub title: String,
    /// The current step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 0–100, when the server knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percentage: Option<u32>,
}

/// One server process for one project root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InstanceInfo {
    /// The project root it serves (absolute; the workspace root or a folder
    /// in it with the server's root marker).
    pub root: String,
    /// Its state.
    pub state: ServerState,
    /// Its process id, while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Its resident memory (with its children), while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rss_bytes: Option<u64>,
    /// Restarts after crashes so far.
    pub restarts: u32,
    /// The last crash or error, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// What the server itself says is keeping it from working, in its own
    /// words (the IntelliJ server without an active license, #460), with
    /// what the user can do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Work in progress.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub progress: Vec<Progress>,
    /// Starting or loading the project, it has said nothing for a while:
    /// it may be stuck (#516).
    #[serde(default, skip_serializing_if = "is_false")]
    pub stalled: bool,
    /// Its log: what it wrote to stderr and the LSP messages both ways
    /// (absolute path), when it has one (#516).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// A question for the user, answered with one click (#687): trust a
    /// Gradle wrapper that isn't an official Gradle release's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Ask>,
}

/// A question a server's row asks, answered with one click (#687). Only
/// the daemon knows the answer's effect: a client says "answer the row's
/// question" (`intellisense/answer`), never what to write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// What is asked and why, for people.
    pub text: String,
    /// The button: "Trust this Gradle wrapper".
    pub label: String,
    /// Answering adds `value` to the server's list option `option`
    /// (`lsp.<server>.<option>`) in the user's settings, then restarts the
    /// server.
    pub option: String,
    /// What is added (a SHA-256).
    pub value: String,
}

/// A language server Coqo knows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServerInfo {
    /// Its id (`vtsls`, `jdtls`, `kotlin-lsp`).
    pub id: String,
    /// Its name.
    pub name: String,
    /// The language ids it serves.
    pub languages: Vec<String>,
    /// How it would run.
    pub command: CommandInfo,
    /// How Coqo can install it, if it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallInfo>,
    /// Started in this workspace ([`Start`]).
    pub enabled: bool,
    /// Its processes in this workspace.
    pub instances: Vec<InstanceInfo>,
}

/// Params of [`Servers`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServersParams {
    /// The workspace.
    pub workspace: WorkspaceId,
}

/// Result of [`Servers`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServersResult {
    /// Every known server, in registry order.
    pub servers: Vec<ServerInfo>,
}

/// Params of [`Start`] and [`Stop`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServerParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The server's id.
    pub server: String,
}

// ---- events ----------------------------------------------------------------------

/// Params of [`Events`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct EventsParams {
    /// The workspace.
    pub workspace: WorkspaceId,
}

/// How loud a server's message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum MessageLevel {
    /// An error.
    Error,
    /// A warning.
    Warning,
    /// Information.
    Info,
    /// A log line.
    Log,
}

/// One event of [`Events`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LspEvent {
    /// A server instance's state changed.
    #[serde(rename_all = "camelCase")]
    State {
        /// The server.
        server: String,
        /// The project root.
        root: String,
        /// The new state.
        state: ServerState,
        /// Why (the crash, the missing command), if anything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Restarts so far.
        restarts: u32,
    },
    /// Work in progress began, moved on, or ended (`done`).
    #[serde(rename_all = "camelCase")]
    Progress {
        /// The server.
        server: String,
        /// The project root.
        root: String,
        /// The work.
        progress: Progress,
        /// It ended.
        done: bool,
    },
    /// A server's `window/showMessage`.
    #[serde(rename_all = "camelCase")]
    Message {
        /// The server.
        server: String,
        /// The project root.
        root: String,
        /// How loud.
        level: MessageLevel,
        /// The text.
        text: String,
    },
    /// A server pushed a file's diagnostics.
    Diagnostics(FileDiagnostics),
}

// ---- methods ---------------------------------------------------------------------

macro_rules! method {
    ($(#[$doc:meta])* $ty:ident, $name:literal, $params:ty, $result:ty) => {
        $(#[$doc])*
        #[derive(Debug)]
        pub enum $ty {}
        impl Method for $ty {
            const NAME: &'static str = $name;
            type Params = $params;
            type Result = $result;
        }
    };
}

method!(
    /// `lsp/servers`: every server Coqo knows, how it would run, and its
    /// instances in the workspace.
    Servers,
    "lsp/servers",
    ServersParams,
    ServersResult
);
method!(
    /// `lsp/start`: run a server in the workspace (the bolt switched on): one
    /// instance per project root, for open files and as files are opened.
    /// Fails with [`LSP_SERVER_MISSING`](super::codes::LSP_SERVER_MISSING)
    /// if its command is not found.
    Start,
    "lsp/start",
    ServerParams,
    ServerInfo
);
method!(
    /// `lsp/stop`: shut a server down in the workspace (the bolt switched
    /// off), cleanly.
    Stop,
    "lsp/stop",
    ServerParams,
    ServerInfo
);
method!(
    /// `lsp/definition`: where the symbol at a position is defined.
    Definition,
    "lsp/definition",
    AtParams,
    NavResult
);
method!(
    /// `lsp/declaration`: where it is declared (a C header, a Kotlin
    /// `expect`); servers without declarations answer with the definition.
    Declaration,
    "lsp/declaration",
    AtParams,
    NavResult
);
method!(
    /// `lsp/typeDefinition`: where the type of the symbol is defined.
    TypeDefinition,
    "lsp/typeDefinition",
    AtParams,
    NavResult
);
method!(
    /// `lsp/implementation`: implementations of an interface or abstract
    /// member, overrides of a method.
    Implementation,
    "lsp/implementation",
    AtParams,
    NavResult
);
method!(
    /// `lsp/references`: every use of the symbol.
    References,
    "lsp/references",
    ReferencesParams,
    NavResult
);
method!(
    /// `lsp/highlights`: the symbol's occurrences in the document, with read
    /// and write uses where the server says.
    Highlights,
    "lsp/highlights",
    AtParams,
    HighlightsResult
);
method!(
    /// `lsp/documentSymbols`: a document's outline.
    DocumentSymbols,
    "lsp/documentSymbols",
    DocParams,
    DocumentSymbolsResult
);
method!(
    /// `lsp/workspaceSymbols`: symbols matching a query, from every running
    /// server of the workspace.
    WorkspaceSymbols,
    "lsp/workspaceSymbols",
    WorkspaceSymbolsParams,
    WorkspaceSymbolsResult
);
method!(
    /// `lsp/prepareTypeHierarchy`: the type at a position, to expand.
    PrepareTypeHierarchy,
    "lsp/prepareTypeHierarchy",
    AtParams,
    PrepareHierarchyResult
);
method!(
    /// `lsp/supertypes`: the types a hierarchy item extends or implements.
    Supertypes,
    "lsp/supertypes",
    HierarchyParams,
    TypeHierarchyResult
);
method!(
    /// `lsp/subtypes`: the types extending or implementing a hierarchy item.
    Subtypes,
    "lsp/subtypes",
    HierarchyParams,
    TypeHierarchyResult
);
method!(
    /// `lsp/prepareCallHierarchy`: the callable at a position, to expand.
    PrepareCallHierarchy,
    "lsp/prepareCallHierarchy",
    AtParams,
    PrepareHierarchyResult
);
method!(
    /// `lsp/incomingCalls`: who calls a hierarchy item.
    IncomingCalls,
    "lsp/incomingCalls",
    HierarchyParams,
    CallsResult
);
method!(
    /// `lsp/outgoingCalls`: what a hierarchy item calls.
    OutgoingCalls,
    "lsp/outgoingCalls",
    HierarchyParams,
    CallsResult
);
method!(
    /// `lsp/navigateOutside`: navigation from a document outside the
    /// workspace (a library file or a server's virtual document a jump
    /// opened read-only), asked of the server that showed it.
    NavigateOutside,
    "lsp/navigateOutside",
    OutsideAtParams,
    NavResult
);
method!(
    /// `lsp/virtualDocument`: the read-only text of a [`Target::Virtual`]
    /// (a class in a jar, decompiled sources).
    VirtualDocument,
    "lsp/virtualDocument",
    VirtualDocumentParams,
    VirtualDocumentResult
);
method!(
    /// `lsp/hover`: what the servers say about the symbol at a position.
    HoverInfo,
    "lsp/hover",
    AtParams,
    HoverResult
);
method!(
    /// `lsp/signatureHelp`: the signature of the call being typed.
    SignatureHelpInfo,
    "lsp/signatureHelp",
    AtParams,
    SignatureHelpResult
);
method!(
    /// `lsp/completion`: completions at the cursor.
    Completion,
    "lsp/completion",
    CompletionParams,
    CompletionResult
);
method!(
    /// `lsp/resolveCompletion`: a completion's lazily computed details.
    ResolveCompletion,
    "lsp/resolveCompletion",
    ResolveParams,
    CompletionItem
);
method!(
    /// `lsp/prepareRename`: whether, and what, can be renamed at a position.
    PrepareRename,
    "lsp/prepareRename",
    AtParams,
    PrepareRenameResult
);
method!(
    /// `lsp/rename`: rename a symbol everywhere, optionally applying the edit.
    Rename,
    "lsp/rename",
    RenameParams,
    EditResult
);
method!(
    /// `lsp/codeActions`: fixes and refactorings for a range.
    CodeActions,
    "lsp/codeActions",
    CodeActionsParams,
    CodeActionsResult
);
method!(
    /// `lsp/applyCodeAction`: apply one (its edit, then its command, whose
    /// own edits the server sends back are applied too).
    ApplyCodeAction,
    "lsp/applyCodeAction",
    ApplyCodeActionParams,
    EditResult
);
method!(
    /// `lsp/inlayHints`: inline hints for a range (the visible lines).
    InlayHints,
    "lsp/inlayHints",
    RangeParams,
    InlayHintsResult
);
method!(
    /// `lsp/semanticTokens`: semantic classification of a document or range.
    SemanticTokens,
    "lsp/semanticTokens",
    SemanticTokensParams,
    SemanticTokensResult
);
method!(
    /// `lsp/format`: format a document or range, optionally applying it.
    Format,
    "lsp/format",
    FormatParams,
    FormatResult
);
method!(
    /// `lsp/diagnostics`: a document's diagnostics now (pulled where the
    /// server supports it).
    Diagnostics,
    "lsp/diagnostics",
    DocParams,
    DiagnosticsResult
);

method!(
    /// `lsp/problems`: the pushed diagnostics of every file of a workspace,
    /// with the `lsp/events` seq to resume from.
    Problems,
    "lsp/problems",
    ServersParams,
    ProblemsResult
);

/// `lsp/events`: server state, progress, messages and pushed diagnostics of
/// a workspace. Resumable with `since`; a resume gap means: call
/// [`Servers`] and [`Problems`] again.
#[derive(Debug)]
pub enum Events {}
impl Topic for Events {
    const NAME: &'static str = "lsp/events";
    type Params = EventsParams;
    type Event = LspEvent;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn target_wire_shape() {
        let t = Target::Virtual {
            scheme: "jdt".into(),
            name: "String.class".into(),
            binary_name: Some("java.lang.String".into()),
            archive: None,
            fetchable: true,
        };
        assert_eq!(
            serde_json::to_value(&t).unwrap(),
            json!({"kind": "virtual", "scheme": "jdt", "name": "String.class",
                   "binaryName": "java.lang.String", "fetchable": true})
        );
        let w: Target =
            serde_json::from_value(json!({"kind": "workspace", "root": 0, "path": "a.ts"}))
                .unwrap();
        assert_eq!(
            w,
            Target::Workspace {
                root: RootId(0),
                path: "a.ts".into()
            }
        );
    }

    #[test]
    fn event_wire_shape() {
        let e = LspEvent::State {
            server: "jdtls".into(),
            root: "/w".into(),
            state: ServerState::Indexing,
            message: None,
            restarts: 0,
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({"type": "state", "server": "jdtls", "root": "/w", "state": "indexing", "restarts": 0})
        );
    }
}
