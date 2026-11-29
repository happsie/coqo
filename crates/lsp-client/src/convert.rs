// SPDX-License-Identifier: Apache-2.0

//! Server answers to provider-neutral Coqo types.
//!
//! A [`Converter`] turns one server's positions into [`Pos`] (UTF-8 columns)
//! and its URIs into [`Target`]s. A server speaking UTF-8 needs no text; for
//! the others each line a position is on is read: from the daemon's mirror
//! for documents it has, from a fetched virtual document, else from disk
//! (once per file per answer). A virtual document not fetched yet keeps the
//! server's columns, which are the same for ASCII text.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use coqo_protocol::methods::lsp::{
    CompletionItem, CompletionKind, Diagnostic, DiagnosticTag, DocumentSymbol, HierarchyItem,
    Highlight, HighlightKind, InlayHint, InlayHintKind, InsertFormat, Location, Markup, MarkupKind,
    Pos, RangeEdit, RelatedInfo, SemanticToken, Severity, Signature, SignatureHelp,
    SignatureParameter, SymbolKind, Target, TextRange, WorkspaceSymbol,
};
use coqo_protocol::methods::workspace::RootId;
use lsp_types as lt;
use serde_json::Value;

use crate::text::{Encoding, Text, units_to_col};

/// The largest file read from disk to convert columns.
const MAX_READ: u64 = 16 << 20;

/// A file URI for `path`.
pub fn file_uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(|u| u.to_string())
        .unwrap_or_else(|()| format!("file://{}", path.display()))
}

/// The path of a `file:` URI.
pub fn uri_path(uri: &str) -> Option<PathBuf> {
    let u = url::Url::parse(uri).ok()?;
    (u.scheme() == "file")
        .then(|| u.to_file_path().ok())
        .flatten()
}

/// Where `uri` is, given the workspace's roots and the URI schemes the
/// server can show.
pub fn target(uri: &str, roots: &[(RootId, PathBuf)], fetchable: &[String]) -> Target {
    if let Some(path) = uri_path(uri) {
        for (id, root) in roots {
            if let Ok(rest) = path.strip_prefix(root)
                && let Some(rest) = rest.to_str()
                && !rest.is_empty()
            {
                return Target::Workspace {
                    root: *id,
                    path: rest.replace(std::path::MAIN_SEPARATOR, "/"),
                };
            }
        }
        return Target::External {
            path: path.display().to_string(),
        };
    }
    let scheme = uri.split(':').next().unwrap_or("").to_owned();
    let (binary_name, archive, name) = virtual_parts(&scheme, uri);
    Target::Virtual {
        fetchable: fetchable.contains(&scheme),
        scheme,
        name,
        binary_name,
        archive,
    }
}

fn strip_class_ext(s: &str) -> &str {
    for ext in [".class", ".java", ".kt", ".kts"] {
        if let Some(stem) = s.strip_suffix(ext) {
            return stem;
        }
    }
    s
}

fn decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("x={s}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| s.to_owned())
}

/// The binary name, archive and display name a virtual URI encodes:
/// - `jdt://contents/rt.jar/java.lang/String.class?=…` (JDT LS)
/// - `jar:file:///m2/lib.jar!/com/acme/Foo.class`
/// - `jrt:/java.base/java/lang/String.class`
fn virtual_parts(scheme: &str, uri: &str) -> (Option<String>, Option<String>, String) {
    let no_query = uri.split(['?', '#']).next().unwrap_or(uri);
    let decoded = decode(no_query);
    let name = decoded
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty())
        .unwrap_or(&decoded)
        .to_owned();
    match scheme {
        "jdt" => {
            // contents/<jar>/<package>/<Class>.class
            let parts: Vec<&str> = decoded.trim_start_matches("jdt://").split('/').collect();
            let binary = (parts.len() >= 4).then(|| {
                let class = strip_class_ext(parts[parts.len() - 1]);
                let package = parts[parts.len() - 2];
                if package.is_empty() || package == "(default package)" {
                    class.to_owned()
                } else {
                    format!("{package}.{class}")
                }
            });
            let archive = (parts.len() >= 4).then(|| parts[1].to_owned());
            (binary, archive, name)
        }
        "jar" | "zip" => {
            let rest = decoded.trim_start_matches(&format!("{scheme}:"));
            match rest.split_once('!') {
                Some((archive, inner)) => {
                    let archive = uri_path(archive)
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| archive.to_owned());
                    let binary = strip_class_ext(inner.trim_start_matches('/')).replace('/', ".");
                    (Some(binary), Some(archive), name)
                }
                None => (None, None, name),
            }
        }
        "jrt" => {
            // jrt:/<module>/<path>
            let rest = decoded.trim_start_matches("jrt:").trim_start_matches('/');
            let binary = rest
                .split_once('/')
                .map(|(_, path)| strip_class_ext(path).replace('/', "."));
            (binary, None, name)
        }
        _ => (None, None, name),
    }
}

/// Converts one server's answers.
#[derive(Debug)]
pub struct Converter {
    enc: Encoding,
    server: String,
    roots: Vec<(RootId, PathBuf)>,
    fetchable: Vec<String>,
    texts: HashMap<String, Option<Text>>,
}

impl Converter {
    /// A converter for `server` (speaking `enc`), with the texts it already
    /// knows by URI (mirrors, fetched virtual documents).
    pub fn new(
        server: &str,
        enc: Encoding,
        roots: Vec<(RootId, PathBuf)>,
        fetchable: Vec<String>,
        known: HashMap<String, Text>,
    ) -> Self {
        Self {
            enc,
            server: server.to_owned(),
            roots,
            fetchable,
            texts: known.into_iter().map(|(k, v)| (k, Some(v))).collect(),
        }
    }

    /// The server's id.
    pub fn server(&self) -> &str {
        &self.server
    }

    fn text(&mut self, uri: &str) -> Option<&Text> {
        if !self.texts.contains_key(uri) {
            let loaded = uri_path(uri).and_then(|p| {
                let meta = std::fs::metadata(&p).ok()?;
                if meta.len() > MAX_READ {
                    return None;
                }
                std::fs::read_to_string(&p).ok().map(|s| Text::new(&s))
            });
            self.texts.insert(uri.to_owned(), loaded);
        }
        self.texts.get(uri).and_then(Option::as_ref)
    }

    /// A server position in `uri`.
    pub fn pos(&mut self, uri: &str, p: lt::Position) -> Pos {
        let enc = self.enc;
        // A UTF-8 column is a `Pos` column already. The text on disk may be
        // older than the buffer the server answered about, so it must not
        // clamp the position (#504).
        if enc == Encoding::Utf8 {
            return Pos::new(p.line, p.character);
        }
        match self.text(uri) {
            Some(t) => t.from_lsp(p, enc),
            None => Pos::new(p.line, p.character),
        }
    }

    /// A server range in `uri`.
    pub fn range(&mut self, uri: &str, r: lt::Range) -> TextRange {
        TextRange::new(self.pos(uri, r.start), self.pos(uri, r.end))
    }

    /// Where `uri` is.
    pub fn target(&self, uri: &str) -> Target {
        target(uri, &self.roots, &self.fetchable)
    }

    fn location(&mut self, l: lt::Location) -> Location {
        let uri = l.uri.as_str().to_owned();
        Location {
            target: self.target(&uri),
            range: self.range(&uri, l.range),
            selection: None,
            origin: None,
            server: self.server.clone(),
            uri,
        }
    }

    fn link(&mut self, l: lt::LocationLink, source_uri: &str) -> Location {
        let uri = l.target_uri.as_str().to_owned();
        Location {
            target: self.target(&uri),
            range: self.range(&uri, l.target_range),
            selection: Some(self.range(&uri, l.target_selection_range)),
            origin: l.origin_selection_range.map(|r| self.range(source_uri, r)),
            server: self.server.clone(),
            uri,
        }
    }

    /// A go-to answer (`Location | Location[] | LocationLink[] | null`).
    pub fn locations(&mut self, v: Value, source_uri: &str) -> Result<Vec<Location>, String> {
        if v.is_null() {
            return Ok(Vec::new());
        }
        let r: lt::GotoDefinitionResponse = serde_json::from_value(v).map_err(|e| e.to_string())?;
        Ok(match r {
            lt::GotoDefinitionResponse::Scalar(l) => vec![self.location(l)],
            lt::GotoDefinitionResponse::Array(ls) => {
                ls.into_iter().map(|l| self.location(l)).collect()
            }
            lt::GotoDefinitionResponse::Link(ls) => {
                ls.into_iter().map(|l| self.link(l, source_uri)).collect()
            }
        })
    }

    /// A `textDocument/documentHighlight` answer.
    pub fn highlights(&mut self, v: Value, uri: &str) -> Result<Vec<Highlight>, String> {
        let hs: Option<Vec<lt::DocumentHighlight>> =
            serde_json::from_value(v).map_err(|e| e.to_string())?;
        Ok(hs
            .unwrap_or_default()
            .into_iter()
            .map(|h| Highlight {
                range: self.range(uri, h.range),
                kind: match h.kind {
                    Some(lt::DocumentHighlightKind::READ) => HighlightKind::Read,
                    Some(lt::DocumentHighlightKind::WRITE) => HighlightKind::Write,
                    _ => HighlightKind::Text,
                },
            })
            .collect())
    }

    /// A `textDocument/documentSymbol` answer.
    pub fn document_symbols(&mut self, v: Value, uri: &str) -> Result<Vec<DocumentSymbol>, String> {
        if v.is_null() {
            return Ok(Vec::new());
        }
        let r: lt::DocumentSymbolResponse = serde_json::from_value(v).map_err(|e| e.to_string())?;
        Ok(match r {
            lt::DocumentSymbolResponse::Nested(syms) => syms
                .into_iter()
                .map(|s| self.document_symbol(s, uri))
                .collect(),
            lt::DocumentSymbolResponse::Flat(syms) => syms
                .into_iter()
                .map(|s| {
                    let range = self.range(uri, s.location.range);
                    #[allow(deprecated)]
                    let deprecated = s.deprecated.unwrap_or(false)
                        || s.tags
                            .is_some_and(|t| t.contains(&lt::SymbolTag::DEPRECATED));
                    DocumentSymbol {
                        name: s.name,
                        detail: s.container_name,
                        kind: symbol_kind(s.kind),
                        deprecated,
                        range,
                        selection: range,
                        children: Vec::new(),
                    }
                })
                .collect(),
        })
    }

    fn document_symbol(&mut self, s: lt::DocumentSymbol, uri: &str) -> DocumentSymbol {
        #[allow(deprecated)]
        let deprecated = s.deprecated.unwrap_or(false)
            || s.tags
                .as_ref()
                .is_some_and(|t| t.contains(&lt::SymbolTag::DEPRECATED));
        DocumentSymbol {
            name: s.name,
            detail: s.detail,
            kind: symbol_kind(s.kind),
            deprecated,
            range: self.range(uri, s.range),
            selection: self.range(uri, s.selection_range),
            children: s
                .children
                .unwrap_or_default()
                .into_iter()
                .map(|c| self.document_symbol(c, uri))
                .collect(),
        }
    }

    /// A `workspace/symbol` answer.
    pub fn workspace_symbols(&mut self, v: Value) -> Result<Vec<WorkspaceSymbol>, String> {
        if v.is_null() {
            return Ok(Vec::new());
        }
        let r: lt::WorkspaceSymbolResponse =
            serde_json::from_value(v).map_err(|e| e.to_string())?;
        Ok(match r {
            lt::WorkspaceSymbolResponse::Flat(syms) => syms
                .into_iter()
                .map(|s| {
                    let uri = s.location.uri.as_str().to_owned();
                    WorkspaceSymbol {
                        name: s.name,
                        kind: symbol_kind(s.kind),
                        container: s.container_name,
                        target: self.target(&uri),
                        range: Some(self.range(&uri, s.location.range)),
                        server: self.server.clone(),
                        uri,
                    }
                })
                .collect(),
            lt::WorkspaceSymbolResponse::Nested(syms) => syms
                .into_iter()
                .map(|s| {
                    let (uri, range) = match s.location {
                        lt::OneOf::Left(l) => {
                            let uri = l.uri.as_str().to_owned();
                            let range = self.range(&uri, l.range);
                            (uri, Some(range))
                        }
                        lt::OneOf::Right(w) => (w.uri.as_str().to_owned(), None),
                    };
                    WorkspaceSymbol {
                        name: s.name,
                        kind: symbol_kind(s.kind),
                        container: s.container_name,
                        target: self.target(&uri),
                        range,
                        server: self.server.clone(),
                        uri,
                    }
                })
                .collect(),
        })
    }

    /// A hierarchy item (type or call), with `handle`.
    pub fn hierarchy_item(&mut self, raw: &Value, handle: String) -> Option<HierarchyItem> {
        let uri = raw.get("uri")?.as_str()?.to_owned();
        let range: lt::Range = serde_json::from_value(raw.get("range")?.clone()).ok()?;
        let selection: lt::Range =
            serde_json::from_value(raw.get("selectionRange")?.clone()).ok()?;
        let kind: lt::SymbolKind = serde_json::from_value(raw.get("kind")?.clone()).ok()?;
        Some(HierarchyItem {
            handle,
            name: raw.get("name")?.as_str()?.to_owned(),
            kind: symbol_kind(kind),
            detail: raw.get("detail").and_then(Value::as_str).map(str::to_owned),
            target: self.target(&uri),
            range: self.range(&uri, range),
            selection: self.range(&uri, selection),
            server: self.server.clone(),
            uri,
        })
    }

    /// `fromRanges` of a call hierarchy call, in `uri`.
    pub fn ranges(&mut self, raw: Option<&Value>, uri: &str) -> Vec<TextRange> {
        let rs: Vec<lt::Range> = raw
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        rs.into_iter().map(|r| self.range(uri, r)).collect()
    }

    /// A `textDocument/hover` answer.
    pub fn hover(
        &mut self,
        v: Value,
        uri: &str,
    ) -> Result<Option<(Markup, Option<TextRange>)>, String> {
        let h: Option<lt::Hover> = serde_json::from_value(v).map_err(|e| e.to_string())?;
        let Some(h) = h else { return Ok(None) };
        let markup = match h.contents {
            lt::HoverContents::Markup(m) => markup(m),
            lt::HoverContents::Scalar(s) => marked(s),
            lt::HoverContents::Array(items) => {
                let parts: Vec<String> = items.into_iter().map(|s| marked(s).value).collect();
                Markup {
                    kind: MarkupKind::Markdown,
                    value: parts.join("\n\n---\n\n"),
                }
            }
        };
        if markup.value.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some((markup, h.range.map(|r| self.range(uri, r)))))
    }

    /// A `textDocument/signatureHelp` answer.
    pub fn signature_help(&mut self, v: Value) -> Result<Option<SignatureHelp>, String> {
        let h: Option<lt::SignatureHelp> = serde_json::from_value(v).map_err(|e| e.to_string())?;
        let Some(h) = h else { return Ok(None) };
        if h.signatures.is_empty() {
            return Ok(None);
        }
        let enc = self.enc;
        let signatures = h
            .signatures
            .into_iter()
            .map(|s| {
                let parameters = s
                    .parameters
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| {
                        let (label, span) = match p.label {
                            lt::ParameterLabel::Simple(l) => {
                                let span =
                                    s.label.find(&l).map(|i| (i as u32, (i + l.len()) as u32));
                                (l, span)
                            }
                            lt::ParameterLabel::LabelOffsets([a, b]) => {
                                let a = units_to_col(&s.label, a, enc);
                                let b = units_to_col(&s.label, b, enc);
                                (s.label[a as usize..b as usize].to_owned(), Some((a, b)))
                            }
                        };
                        SignatureParameter {
                            label,
                            span,
                            documentation: p.documentation.map(documentation),
                        }
                    })
                    .collect();
                Signature {
                    label: s.label,
                    documentation: s.documentation.map(documentation),
                    parameters,
                    active_parameter: s.active_parameter,
                }
            })
            .collect();
        Ok(Some(SignatureHelp {
            signatures,
            active_signature: h.active_signature.unwrap_or(0),
            active_parameter: h.active_parameter,
            server: self.server.clone(),
        }))
    }

    /// One completion item (`defaults`: the list's `itemDefaults`).
    pub fn completion(
        &mut self,
        item: &Value,
        defaults: Option<&Value>,
        uri: &str,
        handle: Option<String>,
    ) -> Option<CompletionItem> {
        let i: lt::CompletionItem = serde_json::from_value(item.clone()).ok()?;
        let default_format = defaults
            .and_then(|d| d.get("insertTextFormat"))
            .and_then(Value::as_u64);
        let format = match i
            .insert_text_format
            .map(|f| f == lt::InsertTextFormat::SNIPPET)
        {
            Some(true) => InsertFormat::Snippet,
            Some(false) => InsertFormat::Plain,
            None if default_format == Some(2) => InsertFormat::Snippet,
            None => InsertFormat::Plain,
        };
        let (insert, range) = match i.text_edit {
            Some(lt::CompletionTextEdit::Edit(e)) => (e.new_text, Some(self.range(uri, e.range))),
            Some(lt::CompletionTextEdit::InsertAndReplace(e)) => {
                (e.new_text, Some(self.range(uri, e.insert)))
            }
            None => {
                let text = i.insert_text.clone().unwrap_or_else(|| i.label.clone());
                let default_range = defaults.and_then(|d| d.get("editRange")).and_then(|r| {
                    serde_json::from_value::<lt::Range>(r.clone())
                        .ok()
                        .or_else(|| {
                            serde_json::from_value::<lt::Range>(r.get("insert")?.clone()).ok()
                        })
                });
                (text, default_range.map(|r| self.range(uri, r)))
            }
        };
        let commit = i.commit_characters.clone().or_else(|| {
            defaults
                .and_then(|d| d.get("commitCharacters"))
                .and_then(|c| serde_json::from_value(c.clone()).ok())
        });
        #[allow(deprecated)]
        let deprecated = i.deprecated.unwrap_or(false)
            || i.tags
                .as_ref()
                .is_some_and(|t| t.contains(&lt::CompletionItemTag::DEPRECATED));
        Some(CompletionItem {
            handle,
            kind: i.kind.map(completion_kind),
            // Servers that fill `labelDetails` (we declare support) often
            // leave `detail` for the resolve.
            detail: i.detail.clone().or_else(|| {
                let d = i.label_details.as_ref()?;
                d.description.clone().or_else(|| d.detail.clone())
            }),
            documentation: i.documentation.map(documentation),
            deprecated,
            preselect: i.preselect.unwrap_or(false),
            sort_text: i.sort_text,
            filter_text: i.filter_text,
            insert,
            range,
            format,
            additional_edits: i
                .additional_text_edits
                .unwrap_or_default()
                .into_iter()
                .map(|e| RangeEdit {
                    range: self.range(uri, e.range),
                    text: e.new_text,
                })
                .collect(),
            commit_characters: commit.unwrap_or_default(),
            label: i.label,
            server: self.server.clone(),
        })
    }

    /// Text edits of `uri` as [`RangeEdit`]s.
    pub fn edits(&mut self, edits: &[Value], uri: &str) -> Vec<RangeEdit> {
        edits
            .iter()
            .filter_map(|e| {
                let range: lt::Range = serde_json::from_value(e.get("range")?.clone()).ok()?;
                let text = e.get("newText")?.as_str()?.to_owned();
                Some(RangeEdit {
                    range: self.range(uri, range),
                    text,
                })
            })
            .collect()
    }

    /// An inlay hint.
    pub fn inlay_hint(&mut self, h: lt::InlayHint, uri: &str) -> InlayHint {
        let label = match h.label {
            lt::InlayHintLabel::String(s) => s,
            lt::InlayHintLabel::LabelParts(parts) => parts.into_iter().map(|p| p.value).collect(),
        };
        let tooltip = h.tooltip.map(|t| match t {
            lt::InlayHintTooltip::String(s) => s,
            lt::InlayHintTooltip::MarkupContent(m) => m.value,
        });
        InlayHint {
            at: self.pos(uri, h.position),
            label,
            kind: match h.kind {
                Some(lt::InlayHintKind::TYPE) => Some(InlayHintKind::Type),
                Some(lt::InlayHintKind::PARAMETER) => Some(InlayHintKind::Parameter),
                _ => None,
            },
            padding_left: h.padding_left.unwrap_or(false),
            padding_right: h.padding_right.unwrap_or(false),
            tooltip,
            server: self.server.clone(),
        }
    }

    /// Semantic tokens (`data` relative-encoded, five numbers each).
    pub fn semantic_tokens(
        &mut self,
        data: &[u32],
        uri: &str,
        legend: &(Vec<String>, Vec<String>),
    ) -> Vec<SemanticToken> {
        let mut out = Vec::with_capacity(data.len() / 5);
        let (mut line, mut start) = (0u32, 0u32);
        let enc = self.enc;
        let text = self.text(uri).cloned();
        for t in data.as_chunks::<5>().0 {
            if t[0] > 0 {
                line += t[0];
                start = t[1];
            } else {
                start += t[1];
            }
            let (at, len) = match &text {
                Some(text) => {
                    let a = text.from_lsp(lt::Position::new(line, start), enc);
                    let b = text.from_lsp(lt::Position::new(line, start + t[2]), enc);
                    (a, if b.line == a.line { b.col - a.col } else { 0 })
                }
                None => (Pos::new(line, start), t[2]),
            };
            let kind = legend
                .0
                .get(t[3] as usize)
                .cloned()
                .unwrap_or_else(|| format!("type{}", t[3]));
            let modifiers = (0..32)
                .filter(|b| t[4] & (1 << b) != 0)
                .filter_map(|b| legend.1.get(b as usize).cloned())
                .collect();
            out.push(SemanticToken {
                line: at.line,
                col: at.col,
                len,
                kind,
                modifiers,
            });
        }
        out
    }

    /// One diagnostic of `uri`.
    pub fn diagnostic(&mut self, d: lt::Diagnostic, uri: &str) -> Diagnostic {
        Diagnostic {
            range: self.range(uri, d.range),
            severity: d.severity.map(|s| match s {
                lt::DiagnosticSeverity::ERROR => Severity::Error,
                lt::DiagnosticSeverity::WARNING => Severity::Warning,
                lt::DiagnosticSeverity::INFORMATION => Severity::Information,
                _ => Severity::Hint,
            }),
            code: d.code.map(|c| match c {
                lt::NumberOrString::Number(n) => n.to_string(),
                lt::NumberOrString::String(s) => s,
            }),
            source: d.source,
            message: d.message,
            tags: d
                .tags
                .unwrap_or_default()
                .into_iter()
                .filter_map(|t| match t {
                    lt::DiagnosticTag::UNNECESSARY => Some(DiagnosticTag::Unnecessary),
                    lt::DiagnosticTag::DEPRECATED => Some(DiagnosticTag::Deprecated),
                    _ => None,
                })
                .collect(),
            related: d
                .related_information
                .unwrap_or_default()
                .into_iter()
                .map(|r| {
                    let uri = r.location.uri.as_str().to_owned();
                    RelatedInfo {
                        target: self.target(&uri),
                        range: self.range(&uri, r.location.range),
                        message: r.message,
                        uri,
                    }
                })
                .collect(),
            server: self.server.clone(),
        }
    }
}

fn markup(m: lt::MarkupContent) -> Markup {
    Markup {
        kind: match m.kind {
            lt::MarkupKind::Markdown => MarkupKind::Markdown,
            lt::MarkupKind::PlainText => MarkupKind::Plaintext,
        },
        value: m.value,
    }
}

fn marked(s: lt::MarkedString) -> Markup {
    match s {
        lt::MarkedString::String(s) => Markup {
            kind: MarkupKind::Markdown,
            value: s,
        },
        lt::MarkedString::LanguageString(l) => Markup {
            kind: MarkupKind::Markdown,
            value: format!("```{}\n{}\n```", l.language, l.value),
        },
    }
}

fn documentation(d: lt::Documentation) -> Markup {
    match d {
        lt::Documentation::String(s) => Markup {
            kind: MarkupKind::Plaintext,
            value: s,
        },
        lt::Documentation::MarkupContent(m) => markup(m),
    }
}

/// LSP's symbol kind.
pub fn symbol_kind(k: lt::SymbolKind) -> SymbolKind {
    use SymbolKind as S;
    const KINDS: [SymbolKind; 26] = [
        S::File,
        S::Module,
        S::Namespace,
        S::Package,
        S::Class,
        S::Method,
        S::Property,
        S::Field,
        S::Constructor,
        S::Enum,
        S::Interface,
        S::Function,
        S::Variable,
        S::Constant,
        S::String,
        S::Number,
        S::Boolean,
        S::Array,
        S::Object,
        S::Key,
        S::Null,
        S::EnumMember,
        S::Struct,
        S::Event,
        S::Operator,
        S::TypeParameter,
    ];
    let n: i32 = serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    usize::try_from(n - 1)
        .ok()
        .and_then(|i| KINDS.get(i).copied())
        .unwrap_or(S::Other)
}

fn completion_kind(k: lt::CompletionItemKind) -> CompletionKind {
    use CompletionKind as C;
    const KINDS: [CompletionKind; 25] = [
        C::Text,
        C::Method,
        C::Function,
        C::Constructor,
        C::Field,
        C::Variable,
        C::Class,
        C::Interface,
        C::Module,
        C::Property,
        C::Unit,
        C::Value,
        C::Enum,
        C::Keyword,
        C::Snippet,
        C::Color,
        C::File,
        C::Reference,
        C::Folder,
        C::EnumMember,
        C::Constant,
        C::Struct,
        C::Event,
        C::Operator,
        C::TypeParameter,
    ];
    let n: i64 = serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    usize::try_from(n - 1)
        .ok()
        .and_then(|i| KINDS.get(i).copied())
        .unwrap_or(C::Other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_details_stand_in_for_a_missing_detail() {
        let mut c = Converter::new("s", Encoding::Utf8, Vec::new(), Vec::new(), HashMap::new());
        let item = serde_json::json!({
            "label": "HashSet",
            "labelDetails": {"detail": "(use std::collections::HashSet)", "description": "HashSet<T, S>"},
        });
        let i = c.completion(&item, None, "file:///a.rs", None).unwrap();
        assert_eq!(i.detail.as_deref(), Some("HashSet<T, S>"));
        let item = serde_json::json!({"label": "x", "detail": "i32", "labelDetails": {"description": "other"}});
        let i = c.completion(&item, None, "file:///a.rs", None).unwrap();
        assert_eq!(i.detail.as_deref(), Some("i32"));
    }

    #[test]
    fn utf8_positions_are_not_clamped_to_the_file_on_disk() {
        // The buffer has grown past what is saved: the server's answer is
        // about the buffer, so the saved file must not shorten it.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.rs");
        std::fs::write(&path, "}\n").unwrap();
        let uri = file_uri(&path);
        let at = lt::Position::new(0, 15);
        let mut utf8 = Converter::new("s", Encoding::Utf8, Vec::new(), Vec::new(), HashMap::new());
        assert_eq!(utf8.pos(&uri, at), Pos::new(0, 15));
        // UTF-16 needs the text to convert, and has the buffer's (`known`).
        let known = HashMap::from([(uri.clone(), Text::new("    let seen = HashSe\n"))]);
        let mut utf16 = Converter::new("s", Encoding::Utf16, Vec::new(), Vec::new(), known);
        assert_eq!(utf16.pos(&uri, at), Pos::new(0, 15));
    }

    #[test]
    fn virtual_uris_carry_their_binary_names() {
        let roots = vec![(RootId(0), PathBuf::from("/w"))];
        let schemes = vec!["jdt".to_owned()];
        let t = target(
            "jdt://contents/rt.jar/java.lang/String.class?=demo/%2Fjdk%2Frt.jar%3Cjava.lang(String.class",
            &roots,
            &schemes,
        );
        assert_eq!(
            t,
            Target::Virtual {
                scheme: "jdt".into(),
                name: "String.class".into(),
                binary_name: Some("java.lang.String".into()),
                archive: Some("rt.jar".into()),
                fetchable: true,
            }
        );
        let t = target(
            "jar:file:///m2/lib-1.0.jar!/com/acme/Foo.class",
            &roots,
            &schemes,
        );
        assert_eq!(
            t,
            Target::Virtual {
                scheme: "jar".into(),
                name: "Foo.class".into(),
                binary_name: Some("com.acme.Foo".into()),
                archive: Some("/m2/lib-1.0.jar".into()),
                fetchable: false,
            }
        );
        let t = target("jrt:/java.base/java/util/List.class", &roots, &schemes);
        let Target::Virtual { binary_name, .. } = t else {
            panic!()
        };
        assert_eq!(binary_name.as_deref(), Some("java.util.List"));
        assert_eq!(
            target("file:///w/src/A.java", &roots, &schemes),
            Target::Workspace {
                root: RootId(0),
                path: "src/A.java".into()
            }
        );
        assert_eq!(
            target(
                "file:///home/u/.cargo/registry/src/x/lib.rs",
                &roots,
                &schemes
            ),
            Target::External {
                path: "/home/u/.cargo/registry/src/x/lib.rs".into()
            }
        );
    }

    #[test]
    fn kinds_map() {
        assert_eq!(symbol_kind(lt::SymbolKind::CLASS), SymbolKind::Class);
        assert_eq!(
            symbol_kind(lt::SymbolKind::TYPE_PARAMETER),
            SymbolKind::TypeParameter
        );
        assert_eq!(
            completion_kind(lt::CompletionItemKind::KEYWORD),
            CompletionKind::Keyword
        );
    }
}
