// SPDX-License-Identifier: Apache-2.0

//! What Coqo tells servers it can do (`initialize`'s `capabilities`).
//!
//! Navigation is the point (PLAN §7.1), so every navigation request is
//! declared with links (`linkSupport`: a definition's name range as well as
//! its extent), plus both hierarchies and workspace symbols with every
//! symbol kind. Position encodings offered: UTF-8 first (no conversion), then
//! UTF-16. Workspace edits come as `documentChanges` with versions, so an
//! edit against an older version of an open buffer is refused rather than
//! misapplied; resource operations (creating, renaming, deleting files) are
//! not offered yet.

use serde_json::{Value, json};

/// Every LSP symbol kind (1–26).
fn symbol_kinds() -> Value {
    json!({"valueSet": (1..=26).collect::<Vec<u32>>()})
}

/// The `capabilities` of `initialize`.
pub fn client_capabilities() -> Value {
    let link = json!({"dynamicRegistration": false, "linkSupport": true});
    json!({
        "general": {
            "positionEncodings": ["utf-8", "utf-16"],
            "staleRequestSupport": {
                "cancel": true,
                "retryOnContentModified": [
                    "textDocument/semanticTokens/full",
                    "textDocument/semanticTokens/range",
                    "textDocument/inlayHint",
                ],
            },
            "markdown": {"parser": "commonmark"},
        },
        "window": {
            "workDoneProgress": true,
            "showMessage": {"messageActionItem": {"additionalPropertiesSupport": false}},
            "showDocument": {"support": false},
        },
        // rust-analyzer's `experimental/serverStatus`: whether the project
        // has loaded (`quiescent`) and its health, with why (#522).
        "experimental": {"serverStatusNotification": true},
        "workspace": {
            "applyEdit": true,
            "workspaceEdit": {
                "documentChanges": true,
                "resourceOperations": [],
                "failureHandling": "abort",
                "normalizesLineEndings": false,
                "changeAnnotationSupport": {"groupsOnLabel": false},
            },
            "didChangeConfiguration": {"dynamicRegistration": false},
            "didChangeWatchedFiles": {"dynamicRegistration": true, "relativePatternSupport": true},
            "symbol": {
                "dynamicRegistration": false,
                "symbolKind": symbol_kinds(),
                "resolveSupport": {"properties": ["location.range"]},
            },
            "executeCommand": {"dynamicRegistration": false},
            "workspaceFolders": true,
            "configuration": true,
            "semanticTokens": {"refreshSupport": true},
            "inlayHint": {"refreshSupport": true},
            "diagnostics": {"refreshSupport": true},
            "codeLens": {"refreshSupport": false},
        },
        "textDocument": {
            "synchronization": {
                "dynamicRegistration": false,
                "willSave": false,
                "willSaveWaitUntil": false,
                "didSave": true,
            },
            "completion": {
                "dynamicRegistration": false,
                "completionItem": {
                    "snippetSupport": true,
                    "commitCharactersSupport": true,
                    "documentationFormat": ["markdown", "plaintext"],
                    "deprecatedSupport": true,
                    "preselectSupport": true,
                    "tagSupport": {"valueSet": [1]},
                    "insertReplaceSupport": true,
                    "resolveSupport": {"properties": ["documentation", "detail", "additionalTextEdits"]},
                    "labelDetailsSupport": true,
                },
                "completionItemKind": {"valueSet": (1..=25).collect::<Vec<u32>>()},
                "contextSupport": true,
                "completionList": {"itemDefaults": ["commitCharacters", "editRange", "insertTextFormat", "data"]},
            },
            "hover": {"dynamicRegistration": false, "contentFormat": ["markdown", "plaintext"]},
            "signatureHelp": {
                "dynamicRegistration": false,
                "signatureInformation": {
                    "documentationFormat": ["markdown", "plaintext"],
                    "parameterInformation": {"labelOffsetSupport": true},
                    "activeParameterSupport": true,
                },
                "contextSupport": true,
            },
            "declaration": link,
            "definition": link,
            "typeDefinition": link,
            "implementation": link,
            "references": {"dynamicRegistration": false},
            "documentHighlight": {"dynamicRegistration": false},
            "documentSymbol": {
                "dynamicRegistration": false,
                "symbolKind": symbol_kinds(),
                "hierarchicalDocumentSymbolSupport": true,
                "tagSupport": {"valueSet": [1]},
                "labelSupport": true,
            },
            "codeAction": {
                "dynamicRegistration": false,
                "codeActionLiteralSupport": {
                    "codeActionKind": {"valueSet": [
                        "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                        "refactor.rewrite", "source", "source.organizeImports", "source.fixAll",
                    ]},
                },
                "isPreferredSupport": true,
                "disabledSupport": true,
                "dataSupport": true,
                "resolveSupport": {"properties": ["edit", "command"]},
                "honorsChangeAnnotations": false,
            },
            "formatting": {"dynamicRegistration": false},
            "rangeFormatting": {"dynamicRegistration": false},
            "rename": {"dynamicRegistration": false, "prepareSupport": true},
            "publishDiagnostics": {
                "relatedInformation": true,
                "tagSupport": {"valueSet": [1, 2]},
                "versionSupport": true,
                "codeDescriptionSupport": true,
                "dataSupport": true,
            },
            "diagnostic": {"dynamicRegistration": false, "relatedDocumentSupport": false},
            "callHierarchy": {"dynamicRegistration": false},
            "typeHierarchy": {"dynamicRegistration": false},
            "semanticTokens": {
                "dynamicRegistration": false,
                "requests": {"range": true, "full": {"delta": false}},
                "tokenTypes": [
                    "namespace", "type", "class", "enum", "interface", "struct", "typeParameter",
                    "parameter", "variable", "property", "enumMember", "event", "function",
                    "method", "macro", "keyword", "modifier", "comment", "string", "number",
                    "regexp", "operator", "decorator",
                ],
                "tokenModifiers": [
                    "declaration", "definition", "readonly", "static", "deprecated", "abstract",
                    "async", "modification", "documentation", "defaultLibrary",
                ],
                "formats": ["relative"],
                "overlappingTokenSupport": false,
                "multilineTokenSupport": false,
                "serverCancelSupport": true,
                "augmentsSyntaxTokens": true,
            },
            "inlayHint": {"dynamicRegistration": false, "resolveSupport": {"properties": []}},
        },
    })
}
