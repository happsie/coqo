// SPDX-License-Identifier: Apache-2.0

//! `symbols/*`: the workspace symbol index (PLAN §7.1.1, issue #301,
//! ADR 0043).
//!
//! The daemon keeps an index of the definitions in every code file of each
//! open workspace, from the always-on syntax layer's tree-sitter tags
//! queries. It is built in the background when the workspace opens, kept
//! current from the file watcher, saved in the workspace's data folder so a
//! restart is warm, and open buffers' unsaved text takes the place of their
//! files. No language server is involved, so these work with every ⚡ bolt
//! off.
//!
//! - **`symbols/search`**: find definitions by a fuzzy name, with kind and
//!   path filters. When a language server is on for a language, its
//!   workspace symbols can be merged in (`source: "lsp"`).
//! - **`symbols/definitionAt`**, **`symbols/referencesAt`**: the
//!   definition and references of the identifier at a position, without a
//!   language server: navigation's fallback when no server runs. Java and
//!   Kotlin go through a scoped resolver (locals, the enclosing types,
//!   imports, the package, declared receiver types and supertypes, #574);
//!   the other languages by name, scope and import heuristics. Every
//!   result says how it was found, and whether it was resolved or ranked.
//!
//! Positions are 0-based lines and characters (Unicode scalar values), as
//! in `editor/*`. Paths are root-relative and `/`-separated.

use serde::{Deserialize, Serialize};

use super::editor::{Position, Range};
use super::syntax::SymbolKind;
use super::workspace::{RootId, WorkspaceId};
use crate::method::Method;

/// Default [`SearchParams::limit`].
pub const DEFAULT_SEARCH_LIMIT: u32 = 50;
/// Largest [`SearchParams::limit`].
pub const MAX_SEARCH_LIMIT: u32 = 500;
/// Default [`ReferencesParams::limit`].
pub const DEFAULT_REFERENCES_LIMIT: u32 = 500;
/// Largest [`ReferencesParams::limit`].
pub const MAX_REFERENCES_LIMIT: u32 = 5000;

/// Params of [`Search`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SearchParams {
    /// The workspace. It must be open.
    pub workspace: WorkspaceId,
    /// A fuzzy pattern over the name (`plcOrd`, `CheckoutService`),
    /// ignoring case; a matched character in the same case ranks a little
    /// higher. With a separator (`.`, `::`, `#`, `->`) the part before it
    /// matches the container: `Checkout.place`. Whitespace is ignored.
    pub query: String,
    /// Only these kinds. Default: every kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<SymbolKind>>,
    /// Only files whose root-relative path matches this glob
    /// (`src/**/*.ts`); a pattern without `/` matches anywhere in the path
    /// (`*.kt`, `checkout`). Default: every file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// How many to return, best first. Default [`DEFAULT_SEARCH_LIMIT`], at
    /// most [`MAX_SEARCH_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Where a symbol came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum SymbolSource {
    /// The index of the files on disk.
    Index,
    /// An open buffer's text, unsaved edits included.
    Buffer,
    /// A language server's workspace symbols (⚡ bolt on).
    Lsp,
}

/// One definition found by [`Search`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SymbolMatch {
    /// The name.
    pub name: String,
    /// What it is.
    pub kind: SymbolKind,
    /// The names of the symbols containing it, outermost first
    /// (`["CheckoutService"]` for a method of it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub container: Vec<String>,
    /// The root its file is in.
    pub root: RootId,
    /// Its file, relative to the root.
    pub path: String,
    /// The file's language id.
    pub language: String,
    /// The name's range.
    pub range: Range,
    /// The definition's first and last line (0-based, inclusive).
    pub start_line: u32,
    pub end_line: u32,
    /// How well it matched: higher is better. Only comparable within one
    /// result.
    pub score: i64,
    /// Byte offsets in `name` of the characters the query matched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub positions: Vec<u32>,
    /// Where it came from.
    pub source: SymbolSource,
}

/// Result of [`Search`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    /// The best matches, best first.
    pub symbols: Vec<SymbolMatch>,
    /// How many definitions matched in all.
    pub total: u64,
    /// More matched than were returned (`total` > the limit).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// The index is still being built (or brought up to date after a
    /// restart): ask again for complete results. The daemon waits up to
    /// 2 s for the index before it answers so, and answers as soon as the
    /// index has caught up, so asking again right away is paced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexing: bool,
    /// How many files and definitions the index holds.
    pub files: u64,
    pub indexed: u64,
}

/// A position in a file of a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PositionParams {
    /// The workspace. It must be open.
    pub workspace: WorkspaceId,
    /// The root the path is relative to.
    pub root: RootId,
    /// The file, relative to the root. Its open buffer's text is used when
    /// it has one.
    pub path: String,
    /// On (or right after) the identifier.
    pub position: Position,
}

/// How a definition was found, most certain first. None involves a
/// compiler: the resolver reads names, scopes, imports and the types the
/// source writes down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Confidence {
    /// The position is on the definition's own name.
    Declaration,
    /// A local (parameter, binding, loop variable) visible from the
    /// position.
    Local,
    /// A member of the receiver's declared type, of an enclosing type, or
    /// of their supertypes.
    Member,
    /// A definition of that name in the same file.
    SameFile,
    /// A definition the file imports (an import names its type or file).
    Imported,
    /// A definition in the same package folder.
    SamePackage,
    /// Only the name matches.
    NameMatch,
}

/// The identifier at the asked position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct IdentifierAt {
    /// Its text.
    pub name: String,
    /// Its range.
    pub range: Range,
    /// The identifier before a `.`, `->` or `::` right before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualifier: Option<String>,
}

/// A definition [`DefinitionAt`] found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DefinitionLocation {
    /// The name.
    pub name: String,
    /// What it is; absent for a local.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SymbolKind>,
    /// Its container path, outermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub container: Vec<String>,
    pub root: RootId,
    pub path: String,
    pub language: String,
    /// The name's range.
    pub range: Range,
    /// How it was found.
    pub confidence: Confidence,
}

/// Result of [`DefinitionAt`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DefinitionResult {
    /// The identifier at the position; `null` when there is none.
    pub identifier: Option<IdentifierAt>,
    /// The candidates, best first. Several when the name is defined in
    /// several places and nothing tells them apart.
    pub definitions: Vec<DefinitionLocation>,
    /// Always `true`: found without a language server.
    pub approximate: bool,
    /// The scope, the imports and the declared types narrowed it to the one
    /// definition. Otherwise the candidates are a ranked guess.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved: bool,
    /// The name is defined outside the workspace (a library, the JDK), as
    /// far as the file's imports and declared types tell: nothing to go to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
    /// The index is still being built: candidates in files not read yet
    /// are missing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexing: bool,
}

/// Params of [`ReferencesAt`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReferencesParams {
    /// The identifier.
    #[serde(flatten)]
    pub at: PositionParams,
    /// At most this many. Default [`DEFAULT_REFERENCES_LIMIT`], at most
    /// [`MAX_REFERENCES_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// How a reference was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum ReferenceConfidence {
    /// An identifier in the scope of the local it refers to.
    Scoped,
    /// An identifier that resolves to the same definition (Java, Kotlin).
    Resolved,
    /// An identifier with the same name in a file of the same language
    /// family (Java and Kotlin; TypeScript, TSX and JavaScript). Never in a
    /// comment or a string, but it may be another thing of that name: a
    /// possible reference.
    Name,
}

/// A reference [`ReferencesAt`] found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReferenceLocation {
    pub root: RootId,
    pub path: String,
    /// The identifier's range.
    pub range: Range,
    /// Its line, trimmed (at most 200 characters).
    pub preview: String,
    /// It is a definition's (or a local's declaration's) name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub definition: bool,
    /// How it was found.
    pub confidence: ReferenceConfidence,
}

/// Result of [`ReferencesAt`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReferencesResult {
    /// The identifier at the position; `null` when there is none.
    pub identifier: Option<IdentifierAt>,
    /// The references, by file then position.
    pub references: Vec<ReferenceLocation>,
    /// They are a local's, in its scope only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
    /// How many files' text was searched.
    pub files_searched: u64,
    /// The limit or the time budget cut the search short.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Always `true`: found by heuristics, not a language server.
    pub approximate: bool,
    /// The index is still being built: files not read yet are missing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexing: bool,
}

/// `symbols/search`: definitions across the workspace by fuzzy name.
#[derive(Debug)]
pub enum Search {}
impl Method for Search {
    const NAME: &'static str = "symbols/search";
    type Params = SearchParams;
    type Result = SearchResult;
}

/// `symbols/definitionAt`: the definition of the identifier at a position,
/// without a language server (bolt off).
#[derive(Debug)]
pub enum DefinitionAt {}
impl Method for DefinitionAt {
    const NAME: &'static str = "symbols/definitionAt";
    type Params = PositionParams;
    type Result = DefinitionResult;
}

/// `symbols/referencesAt`: the approximate references of the identifier at
/// a position (bolt off).
#[derive(Debug)]
pub enum ReferencesAt {}
impl Method for ReferencesAt {
    const NAME: &'static str = "symbols/referencesAt";
    type Params = ReferencesParams;
    type Result = ReferencesResult;
}

/// `symbols/changeMap`'s parameters: the work tree of `root` against
/// `base`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeMapParams {
    pub workspace: WorkspaceId,
    pub root: RootId,
    /// The revision the change is from; `HEAD` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// What a node of a change map is to the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRole {
    /// The change touched it.
    Changed,
    /// It calls or uses a changed symbol.
    Caller,
    /// A changed symbol calls or uses it.
    Callee,
}

/// Whether an edge of a change map is a fact or a likely match.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EdgeConfidence {
    /// A fact: followed through declared types and imports (Java, Kotlin),
    /// or a plain call of a definition in the same file.
    Certain,
    /// Likely, not proven: matched by an import, the package, or the only
    /// definition of that name.
    Likely,
}

/// A symbol on a change map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeMapNode {
    pub root: RootId,
    pub path: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub container: Vec<String>,
    pub kind: SymbolKind,
    pub language: String,
    /// Its name.
    pub range: Range,
    /// Its first and last line, 0-based, inclusive.
    pub start_line: u32,
    pub end_line: u32,
    pub role: ChangeRole,
    /// Lines the change added and removed in it.
    #[serde(default)]
    pub added: u32,
    #[serde(default)]
    pub removed: u32,
    /// Callers left off the map.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_callers: u32,
    /// It is a test (a test file or folder, or named like one): its
    /// callees are not followed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A call or use between two nodes, by their index in `nodes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeMapEdge {
    pub from: u32,
    pub to: u32,
    pub confidence: EdgeConfidence,
    /// Call or use sites.
    pub sites: u32,
    /// Where it comes from (#1264).
    #[serde(default)]
    pub source: LinkSource,
    /// The index says it is certain, and a language server that answered
    /// for the symbol didn't list it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disputed: bool,
}

/// Where a link of a change map comes from (#1264).
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkSource {
    /// The symbol index alone.
    #[default]
    Index,
    /// A language server alone: the index missed it.
    Server,
    /// The index, confirmed by a language server.
    Both,
}

/// How far a language's server was when a map was made (#1264).
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerReadiness {
    /// Running and ready: it was asked.
    Ready,
    /// Starting or loading the project: not asked, not waited for.
    Loading,
    /// Off in the bolt, stopped, or not running now. The map never starts
    /// one.
    Off,
    /// Switched on, but not installed.
    NotInstalled,
    /// Coqo has no language server for it.
    None,
}

/// What a map's links of one language came from.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinksFrom {
    /// The symbol index alone.
    Index,
    /// The index, with a language server's answers merged in.
    IndexAndServer,
}

/// Per language at the map's centre: its server, and where its links came
/// from.
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageSource {
    /// The language id (`rust`, `typescript`).
    pub language: String,
    pub server: ServerReadiness,
    pub used: LinksFrom,
    /// A ready server didn't answer every question before the deadline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// `symbols/changeMap`'s result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeMapResult {
    /// The revision compared with, as given.
    pub base: String,
    pub nodes: Vec<ChangeMapNode>,
    pub edges: Vec<ChangeMapEdge>,
    /// Changed files.
    pub files: u32,
    /// Hunks inside no definition (imports, top-level lines).
    #[serde(default)]
    pub unmapped_hunks: u32,
    /// Changed symbols left off the map.
    #[serde(default)]
    pub more_changed: u32,
    /// Calls that only matched several definitions by name: left out.
    #[serde(default)]
    pub ambiguous_calls: u32,
    /// The time budget ran out: callers may be missing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// The index is still being built.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexing: bool,
    /// Why there is no map (not a repository, too many files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// How long it took.
    pub elapsed_ms: u64,
    /// Per language of the symbols at the centre, where the links came from
    /// (#1264).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<LanguageSource>,
}

/// `symbols/changeMap` (spike #798): the symbols the work tree changed
/// against a revision, their callers and their callees, from the index.
#[derive(Debug)]
pub enum ChangeMap {}
impl Method for ChangeMap {
    const NAME: &'static str = "symbols/changeMap";
    type Params = ChangeMapParams;
    type Result = ChangeMapResult;
}

/// Which way `symbols/neighbours` looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NeighbourDirection {
    /// The code that calls or uses the symbol.
    Callers,
    /// What the symbol calls or uses.
    Callees,
}

/// `symbols/neighbours`' parameters: the definition whose name starts at
/// `position`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeighboursParams {
    pub workspace: WorkspaceId,
    pub root: RootId,
    pub path: String,
    pub position: Position,
    pub direction: NeighbourDirection,
}

/// `symbols/neighbours` (spike #798): one more layer of a change map, the
/// callers or the callees of any definition, by the change map's rules.
/// The definition is `nodes[0]` (role `changed`); `base` is empty.
#[derive(Debug)]
pub enum Neighbours {}
impl Method for Neighbours {
    const NAME: &'static str = "symbols/neighbours";
    type Params = NeighboursParams;
    type Result = ChangeMapResult;
}

/// Most symbols one [`NamedMap`] may name. The map itself keeps at most 40
/// at its centre, as a diff's map does; the rest are counted.
pub const MAX_NAMED_SYMBOLS: usize = 100;

/// A symbol named for [`NamedMap`]: the file it is defined in and its
/// name, narrowed when that is not enough by the end of its container
/// path, its kind or a line of its definition. A name is never guessed:
/// one that matches no definition, or several, comes back as such.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolName {
    pub root: RootId,
    /// The file it is defined in, relative to the root. It must be one the
    /// index has (or an open buffer's).
    pub path: String,
    /// Its own name, as the index has it: `total`, not `Cart.total`.
    pub name: String,
    /// The innermost containers, outermost first: `["Cart"]` matches a
    /// method of `shop::Cart`. Empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub container: Vec<String>,
    /// Only these kinds. Empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<SymbolKind>,
    /// A line (0-based) of its definition, from its first to its last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// `symbols/namedMap`'s parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedMapParams {
    pub workspace: WorkspaceId,
    /// The symbols at the map's centre, at most [`MAX_NAMED_SYMBOLS`].
    pub symbols: Vec<SymbolName>,
}

/// What became of a [`SymbolName`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NameStatus {
    /// It is `node` of the map (role `changed`).
    Mapped,
    /// Found, but past the map's limit of symbols: counted in
    /// `moreChanged`.
    LeftOut,
    /// The file is not one the index has.
    NoFile,
    /// No definition in the file matches; `candidates` are those of that
    /// name its container, kinds or line ruled out (often none).
    Unknown,
    /// Several definitions match (`candidates`): name one by its
    /// container, kind or a line.
    Ambiguous,
}

/// A definition a name could mean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameCandidate {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub container: Vec<String>,
    pub kind: SymbolKind,
    pub language: String,
    /// Its name.
    pub range: Range,
    /// Its first and last line, 0-based, inclusive.
    pub start_line: u32,
    pub end_line: u32,
}

/// What became of one name, in the order the names were given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedSymbol {
    pub status: NameStatus,
    /// Its node in `map.nodes`, when mapped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<NameCandidate>,
}

/// `symbols/namedMap`'s result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedMapResult {
    /// The map: the named symbols have role `changed` with nothing added
    /// or removed; `base` is empty and `files` is how many files were named.
    pub map: ChangeMapResult,
    /// One per name given, in order.
    pub names: Vec<NamedSymbol>,
}

/// `symbols/namedMap` (#1258): the change map of symbols that exist,
/// named rather than found in a diff (a plan, before the code changes):
/// their callers and callees by the same rules, confidence and limits as
/// [`ChangeMap`]. For the daemon token, and a session in its own
/// workspace (the agent's `map_symbols` tool).
#[derive(Debug)]
pub enum NamedMap {}
impl Method for NamedMap {
    const NAME: &'static str = "symbols/namedMap";
    type Params = NamedMapParams;
    type Result = NamedMapResult;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_shapes() {
        let p: SearchParams = serde_json::from_value(json!({
            "workspace": "ws", "query": "plc", "kinds": ["method", "enumMember"]
        }))
        .unwrap();
        assert_eq!(
            p.kinds,
            Some(vec![SymbolKind::Method, SymbolKind::EnumMember])
        );
        assert_eq!(p.limit, None);
        let r: ReferencesParams = serde_json::from_value(json!({
            "workspace": "ws", "root": 1, "path": "a.ts",
            "position": {"line": 2, "character": 4}, "limit": 10
        }))
        .unwrap();
        assert_eq!(r.at.position, Position::new(2, 4));
        assert_eq!(
            serde_json::to_value(SymbolSource::Lsp).unwrap(),
            json!("lsp")
        );
        assert_eq!(
            serde_json::to_value(Confidence::SamePackage).unwrap(),
            json!("samePackage")
        );
        // A named symbol: path and name, the rest optional.
        let n: NamedMapParams = serde_json::from_value(json!({
            "workspace": "ws",
            "symbols": [
                { "root": 0, "path": "src/pay.rs", "name": "refund" },
                { "root": 0, "path": "src/pay.rs", "name": "refund",
                  "container": ["Card"], "kinds": ["method"], "line": 4 }
            ]
        }))
        .unwrap();
        assert_eq!(n.symbols[0].container, Vec::<String>::new());
        assert_eq!(n.symbols[1].kinds, [SymbolKind::Method]);
        assert_eq!(n.symbols[1].line, Some(4));
        assert_eq!(
            serde_json::to_value(NameStatus::NoFile).unwrap(),
            json!("noFile")
        );
    }
}
