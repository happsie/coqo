// SPDX-License-Identifier: Apache-2.0

//! The web, issue #49: TypeScript and JavaScript with
//! [vtsls](https://github.com/yioneko/vtsls) (MIT), formatted with the
//! project's own [Prettier](https://prettier.io) (MIT); and its companions,
//! which run while the ⚡ bolt is on for TypeScript and have no switch of
//! their own:
//!
//! - **ESLint** (`vscode-eslint-language-server`), with the project's own
//!   `eslint` and config (flat or legacy): its problems and quick fixes.
//! - **HTML, CSS (and SCSS, Less), JSON** (`vscode-html-language-server`,
//!   `vscode-css-language-server`, `vscode-json-language-server`), all from
//!   [vscode-langservers-extracted](https://github.com/hrsh7th/vscode-langservers-extracted)
//!   (MIT). JSON schemas are never downloaded.
//! - **Emmet** ([emmet-language-server](https://github.com/olrtg/emmet-language-server),
//!   MIT): abbreviations as completions in HTML, CSS and JSX/TSX.
//!
//! The companions format with the project's Prettier too, where it has one.
//!
//! vtsls:
//!
//! - **Command.** The user's `lsp.vtsls.command`, then `vtsls` on `PATH`,
//!   then Coqo's managed npm install of `@vtsls/language-server` (#452,
//!   needs Node.js 18 or later). With no Node.js 18 or newer on `PATH`,
//!   Coqo installs its own and runs vtsls and every companion on it
//!   (#688, [`super::tools`]); a Node.js that is gone still says so on the
//!   bolt's row ([`node_notice`]).
//! - **Project roots.** The outermost folder with a `tsconfig.json`,
//!   `jsconfig.json` or `package.json`: one tsserver for a whole repository,
//!   which serves every `tsconfig` project in it.
//! - **The project's TypeScript.** The nearest `node_modules/typescript/lib`
//!   at or above the root (with a `tsserver.js`) is used as `typescript.tsdk`,
//!   so diagnostics match the project's `tsc`. Option
//!   `lsp.vtsls.workspace_typescript` (on by default) switches that off, and
//!   vtsls's bundled TypeScript is used.
//! - **Formatting** uses the project's Prettier (`node_modules/.bin/prettier`
//!   at or above the file, so its version and `.prettierrc` apply) when
//!   there is one, else TypeScript's formatter. Option `lsp.vtsls.prettier`
//!   (on by default) switches Prettier off.
//! - **Navigation** into `node_modules` (`.d.ts` files) gives `Workspace`
//!   targets inside the workspace root, `External` ones outside it.
//! - **Memory.** tsserver may use half of this computer's memory, 4 to 16
//!   GB ([`tsserver_memory_mb`]); option `lsp.vtsls.max_memory` sets it. A
//!   large project (VS Code's own `src`) needs more than 4 GB: with less,
//!   tsserver runs out of memory while it loads the project, and vtsls
//!   restarts it again and again (#825). A crash says so on the bolt's row
//!   ([`vtsls_notice`]).
//! - **Inlay hints** wait for the editor's inline virtual text (#133).

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::registry::{
    ConfigContext, Configured, DocumentFilter, ExternalFormatter, InstallRecipe, OptionKind,
    RootMode, Runtime, Said, ServerDef, ServerOption,
};

/// vtsls's id.
pub const VTSLS: &str = "vtsls";
/// The pinned `@vtsls/language-server`.
pub const VTSLS_VERSION: &str = "0.3.0";

/// `lsp.vtsls.workspace_typescript`: use the project's TypeScript.
pub const WORKSPACE_TYPESCRIPT: &str = "workspace_typescript";
/// `lsp.vtsls.prettier`: format with the project's Prettier.
pub const PRETTIER: &str = "prettier";
/// `lsp.vtsls.max_memory`: the most memory tsserver may use (`8G`,
/// `6144m`); empty for [`tsserver_memory_mb`]'s share of the computer's.
pub const MAX_MEMORY: &str = "max_memory";

/// The row's notice when tsserver crashed (#825).
pub const TSSERVER_CRASHED: &str = "tsserver crashed, likely out of memory, and vtsls restarts it. \
     If it keeps crashing, raise Memory for tsserver in Settings, Language servers.";

/// The files Prettier formats for vtsls.
const PRETTIER_FILES: &[&str] = &[
    "*.ts", "*.mts", "*.cts", "*.tsx", "*.js", "*.mjs", "*.cjs", "*.jsx",
];

/// The bolt language the companions run with.
pub const LANGUAGE: &str = "typescript";
/// The pinned `vscode-langservers-extracted` (ESLint, HTML, CSS, JSON).
pub const EXTRACTED_VERSION: &str = "4.10.0";
/// The pinned `@olrtg/emmet-language-server`.
pub const EMMET_VERSION: &str = "2.8.0";

/// ESLint's id.
pub const ESLINT: &str = "eslint";
/// The HTML server's id.
pub const HTML: &str = "vscode-html";
/// The CSS server's id.
pub const CSS: &str = "vscode-css";
/// The JSON server's id.
pub const JSON: &str = "vscode-json";
/// Emmet's id.
pub const EMMET: &str = "emmet";

/// The project's Prettier for files matching `patterns`, formatting
/// `{path}` from stdin; switched off by the server's `prettier` option.
pub fn prettier(patterns: &[&str]) -> ExternalFormatter {
    ExternalFormatter::new(
        "prettier",
        "node_modules/.bin/prettier",
        &["--stdin-filepath", "{path}"],
        patterns,
    )
    .option(PRETTIER)
}

fn prettier_option(otherwise: &str) -> ServerOption {
    ServerOption::new(
        PRETTIER,
        "Format with Prettier",
        OptionKind::Boolean(true),
        &format!(
            "Format with the project's own Prettier (node_modules/.bin/prettier and its \
             config) when it has one. Off, or without one: {otherwise}."
        ),
    )
}

fn extracted(bin: &str) -> InstallRecipe {
    InstallRecipe::Npm {
        package: "vscode-langservers-extracted".into(),
        version: EXTRACTED_VERSION.into(),
        bin: bin.into(),
    }
}

/// Node.js 18 or newer; Coqo's when the user has none (#688).
pub fn node() -> Option<Runtime> {
    Some(
        Runtime::new("node", Some(18))
            .provided_on_path(super::tools::NODE, super::tools::NODE_MAJOR),
    )
}

/// The notice of a server that runs on Node.js when there is none: its
/// `#!/usr/bin/env node` says so on stderr (`/usr/bin/env: 'node': No
/// such file or directory` on Linux, `env: node: No such file or
/// directory` on macOS), and it exits before it answers. Without this, the
/// row said only that it kept crashing (#625).
pub fn node_notice(said: &Said<'_>) -> Option<Option<String>> {
    let Said::Stderr(line) = *said else {
        return None;
    };
    let missing = line.contains("env:")
        && line.contains("No such file or directory")
        && line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == "node");
    missing.then(|| {
        Some(
            "Node.js was not found, and this server runs on it (Node.js 18 or newer). \
             Turn the language off and on: Coqo installs Node.js when there is none."
                .to_owned(),
        )
    })
}

/// vtsls's notice: a missing Node.js ([`node_notice`]), or tsserver
/// crashing. vtsls logs `TSServer exited. Code: null. Signal: SIGABRT` (an
/// error) when tsserver dies, out of memory on a large project, and starts
/// it again; without this the row stayed Ready or Indexing and said nothing
/// (#825). A stop vtsls asked for (`SIGTERM`, code 0) is no crash.
pub fn vtsls_notice(said: &Said<'_>) -> Option<Option<String>> {
    if let Some(notice) = node_notice(said) {
        return Some(notice);
    }
    let Said::Notification {
        method: "window/logMessage",
        params,
    } = *said
    else {
        return None;
    };
    let text = params.get("message")?.as_str()?;
    let exit = text.strip_prefix("TSServer exited.")?;
    let asked = exit.contains("Signal: SIGTERM")
        || (exit.contains("Code: 0.") && exit.contains("Signal: null"));
    (!asked).then(|| Some(TSSERVER_CRASHED.to_owned()))
}

/// The most memory tsserver may use, in MB: `option` (`8G`, `8GB`,
/// `6144m`, `6144`), else half of `physical` bytes, 4 to 16 GB (8 GB when
/// unknown). VS Code's 3 GB and Coqo's earlier 4 GB were too little for a
/// large project (#825); the limit is a ceiling, not memory taken.
pub fn tsserver_memory_mb(option: Option<&str>, physical: Option<u64>) -> u64 {
    const MB: u64 = 1024 * 1024;
    if let Some(mb) = option.and_then(parse_memory_mb) {
        return mb;
    }
    physical.map_or(8192, |bytes| (bytes / MB / 2).clamp(4096, 16384))
}

/// `8G`, `8GB`, `1.5g`, `6144m`, `6144` (MB) as MB; at least 512.
fn parse_memory_mb(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    let t = t.strip_suffix('b').unwrap_or(&t);
    let (number, scale) = match t.strip_suffix('g') {
        Some(n) => (n, 1024.0),
        None => (t.strip_suffix('m').unwrap_or(t), 1.0),
    };
    let mb = number.trim().parse::<f64>().ok()? * scale;
    (mb.is_finite() && mb >= 512.0).then_some(mb as u64)
}

/// This computer's memory in bytes, once: `/proc/meminfo` on Linux,
/// `sysctl hw.memsize` on macOS.
fn physical_memory() -> Option<u64> {
    static MEMORY: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *MEMORY.get_or_init(read_physical_memory)
}

#[cfg(target_os = "linux")]
fn read_physical_memory() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = info
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))?
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(kb * 1024)
}

#[cfg(target_os = "macos")]
fn read_physical_memory() -> Option<u64> {
    let out = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    String::from_utf8(out.stdout).ok()?.trim().parse().ok()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_physical_memory() -> Option<u64> {
    None
}

/// vtsls's definition.
pub fn vtsls() -> ServerDef {
    ServerDef::new(
        VTSLS,
        "TypeScript (vtsls)",
        "vtsls",
        vec![
            DocumentFilter::new("typescript", &["*.ts", "*.mts", "*.cts"]),
            DocumentFilter::new("typescriptreact", &["*.tsx"]),
            DocumentFilter::new("javascript", &["*.js", "*.mjs", "*.cjs"]),
            DocumentFilter::new("javascriptreact", &["*.jsx"]),
        ],
    )
    .args(&["--stdio"])
    .project_bins(&["node_modules/.bin/vtsls"])
    .roots(
        RootMode::Outermost,
        &["tsconfig.json", "jsconfig.json", "package.json"],
    )
    .version_args(&["--version"])
    .options(vec![
        ServerOption::new(
            WORKSPACE_TYPESCRIPT,
            "Use the project's TypeScript",
            OptionKind::Boolean(true),
            "Use the TypeScript in the project's node_modules, so errors match its tsc. Off: \
             the TypeScript bundled with vtsls.",
        ),
        prettier_option("TypeScript's formatter"),
        ServerOption::new(
            MAX_MEMORY,
            "Memory for tsserver",
            OptionKind::String(String::new()),
            "The most memory TypeScript's tsserver may use: 8G, 6144m. Empty: half of this \
             computer's memory, 4G to 16G. With too little, a large project crashes tsserver \
             while it loads, and navigation finds nothing.",
        ),
    ])
    .configure(configure_vtsls)
    .formatter(prettier(PRETTIER_FILES))
    .notice(vtsls_notice)
    .install(
        InstallRecipe::Npm {
            package: "@vtsls/language-server".into(),
            version: VTSLS_VERSION.into(),
            bin: "vtsls".into(),
        },
        node(),
    )
}

/// The nearest `node_modules/typescript/lib` with a `tsserver.js`, from
/// `root` upward. Blocking.
pub fn workspace_tsdk(root: &Path) -> Option<PathBuf> {
    root.ancestors()
        .map(|d| d.join("node_modules/typescript/lib"))
        .find(|lib| lib.join("tsserver.js").is_file())
}

fn configure_vtsls(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    // Room for a large project's program (#825).
    let memory = tsserver_memory_mb(cx.str(MAX_MEMORY), physical_memory());
    let mut typescript = json!({
        "tsserver": { "maxTsServerMemory": memory },
    });
    if cx.bool(WORKSPACE_TYPESCRIPT) != Some(false)
        && let Some(tsdk) = workspace_tsdk(cx.root)
    {
        typescript["tsdk"] = json!(tsdk.display().to_string());
    }
    let settings = json!({
        "typescript": typescript,
        "javascript": {},
        "vtsls": {
            // The tsdk above, chosen here; vtsls would otherwise ask.
            "autoUseWorkspaceTsdk": false,
            "experimental": { "completion": { "enableServerSideFuzzyMatch": true } },
        },
    });
    Configured {
        // vtsls reads its settings from `initializationOptions` too, before
        // the first `workspace/configuration`.
        init_options: Some(settings.clone()),
        settings,
    }
}

/// ESLint, a companion of TypeScript: the project's `eslint` (its own
/// version and config) runs inside the server; without one it reports
/// nothing.
pub fn eslint() -> ServerDef {
    ServerDef::new(
        ESLINT,
        "ESLint",
        "vscode-eslint-language-server",
        vec![
            DocumentFilter::new("typescript", &["*.ts", "*.mts", "*.cts"]),
            DocumentFilter::new("typescriptreact", &["*.tsx"]),
            DocumentFilter::new("javascript", &["*.js", "*.mjs", "*.cjs"]),
            DocumentFilter::new("javascriptreact", &["*.jsx"]),
        ],
    )
    .args(&["--stdio"])
    .project_bins(&["node_modules/.bin/vscode-eslint-language-server"])
    .roots(
        RootMode::Outermost,
        &["tsconfig.json", "jsconfig.json", "package.json"],
    )
    .companion_of(&[LANGUAGE])
    .configure(configure_eslint)
    // What VS Code's extension answers; Coqo has nothing to show for them.
    .reply("eslint/confirmESLintExecution", json!(4))
    .reply("eslint/openDoc", json!({}))
    .reply("eslint/probeFailed", json!({}))
    .reply("eslint/noLibrary", json!({}))
    .reply("eslint/noConfig", json!({}))
    .notice(node_notice)
    .install(extracted("vscode-eslint-language-server"), node())
}

/// The settings the ESLint server asks for (`workspace/configuration`,
/// section ""), as VS Code's extension sends them.
fn configure_eslint(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let uri = url::Url::from_directory_path(cx.root)
        .map(|u| u.to_string())
        .unwrap_or_default();
    let name = cx
        .root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Configured {
        init_options: None,
        settings: json!({
            "validate": "on",
            "run": "onType",
            "packageManager": "npm",
            "useESLintClass": false,
            "useFlatConfig": null,
            "experimental": {},
            "nodePath": null,
            "onIgnoredFiles": "off",
            "options": {},
            "rulesCustomizations": [],
            "quiet": false,
            "format": false,
            "problems": { "shortenToSingleLine": false },
            "codeAction": {
                "disableRuleComment": { "enable": true, "location": "separateLine" },
                "showDocumentation": { "enable": true },
            },
            "codeActionOnSave": { "enable": false, "mode": "all" },
            "workingDirectory": { "mode": "location" },
            "workspaceFolder": { "uri": uri, "name": name },
        }),
    }
}

/// The HTML server, a companion of TypeScript: HTML with its embedded CSS
/// and JavaScript.
pub fn html() -> ServerDef {
    ServerDef::new(
        HTML,
        "HTML (vscode-langservers-extracted)",
        "vscode-html-language-server",
        vec![DocumentFilter::new("html", &["*.html", "*.htm"])],
    )
    .args(&["--stdio"])
    .project_bins(&["node_modules/.bin/vscode-html-language-server"])
    .roots(RootMode::Outermost, &["package.json"])
    .companion_of(&[LANGUAGE])
    .init_options(json!({
        "provideFormatter": true,
        "embeddedLanguages": { "css": true, "javascript": true },
        "configurationSection": ["html", "css", "javascript"],
    }))
    .settings(json!({ "html": {}, "css": {}, "javascript": {} }))
    .options(vec![prettier_option("the HTML server's formatter")])
    .formatter(prettier(&["*.html", "*.htm"]))
    .notice(node_notice)
    .install(extracted("vscode-html-language-server"), node())
}

/// The CSS server, a companion of TypeScript: CSS, SCSS and Less.
pub fn css() -> ServerDef {
    ServerDef::new(
        CSS,
        "CSS (vscode-langservers-extracted)",
        "vscode-css-language-server",
        vec![
            DocumentFilter::new("css", &["*.css"]),
            DocumentFilter::new("scss", &["*.scss"]),
            DocumentFilter::new("less", &["*.less"]),
        ],
    )
    .args(&["--stdio"])
    .project_bins(&["node_modules/.bin/vscode-css-language-server"])
    .roots(RootMode::Outermost, &["package.json"])
    .companion_of(&[LANGUAGE])
    .init_options(json!({ "provideFormatter": true }))
    .settings(json!({
        "css": { "validate": true },
        "scss": { "validate": true },
        "less": { "validate": true },
    }))
    .options(vec![prettier_option("the CSS server's formatter")])
    .formatter(prettier(&["*.css", "*.scss", "*.less"]))
    .notice(node_notice)
    .install(extracted("vscode-css-language-server"), node())
}

/// The JSON server, a companion of TypeScript. Schemas are only read from
/// disk (`file:`): it never downloads one.
pub fn json() -> ServerDef {
    ServerDef::new(
        JSON,
        "JSON (vscode-langservers-extracted)",
        "vscode-json-language-server",
        vec![
            // tsconfig files allow comments: first, so they win over `*.json`.
            DocumentFilter::new("jsonc", &["*.jsonc", "tsconfig*.json", "jsconfig*.json"]),
            DocumentFilter::new("json", &["*.json"]),
        ],
    )
    .args(&["--stdio"])
    .project_bins(&["node_modules/.bin/vscode-json-language-server"])
    .roots(RootMode::Outermost, &["package.json"])
    .companion_of(&[LANGUAGE])
    .init_options(json!({
        "provideFormatter": true,
        "handledSchemaProtocols": ["file"],
    }))
    .settings(json!({
        "json": { "validate": { "enable": true }, "schemaDownload": { "enable": false } },
    }))
    .options(vec![prettier_option("the JSON server's formatter")])
    .formatter(prettier(&["*.json", "*.jsonc"]))
    .notice(node_notice)
    .install(extracted("vscode-json-language-server"), node())
}

/// Emmet, a companion of TypeScript: abbreviations as completions.
pub fn emmet() -> ServerDef {
    ServerDef::new(
        EMMET,
        "Emmet",
        "emmet-language-server",
        vec![
            DocumentFilter::new("html", &["*.html", "*.htm"]),
            DocumentFilter::new("css", &["*.css"]),
            DocumentFilter::new("scss", &["*.scss"]),
            DocumentFilter::new("less", &["*.less"]),
            DocumentFilter::new("javascriptreact", &["*.jsx"]),
            DocumentFilter::new("typescriptreact", &["*.tsx"]),
        ],
    )
    .args(&["--stdio"])
    .project_bins(&["node_modules/.bin/emmet-language-server"])
    .roots(RootMode::Outermost, &["package.json"])
    .companion_of(&[LANGUAGE])
    .notice(node_notice)
    .install(
        InstallRecipe::Npm {
            package: "@olrtg/emmet-language-server".into(),
            version: EMMET_VERSION.into(),
            bin: "emmet-language-server".into(),
        },
        node(),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::Value;

    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn the_projects_typescript_is_preferred() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        write(&top.join("web/package.json"), "{}");
        write(&top.join("web/src/a.ts"), "");
        let def = vtsls();
        let root = def.project_root(&top.join("web/src/a.ts"), top);
        assert_eq!(root, top.join("web"));
        let cx = |options: &BTreeMap<String, Value>| {
            def.configured(&ConfigContext {
                root: &root,
                data_dir: None,
                options,
            })
        };
        let none = BTreeMap::new();
        assert!(cx(&none).settings["typescript"].get("tsdk").is_none());

        // A TypeScript without tsserver.js (a native-only one) is not used.
        write(
            &top.join("web/node_modules/typescript/lib/typescript.js"),
            "",
        );
        assert!(cx(&none).settings["typescript"].get("tsdk").is_none());

        write(&top.join("web/node_modules/typescript/lib/tsserver.js"), "");
        let c = cx(&none);
        let tsdk = c.section(Some("typescript.tsdk"));
        assert_eq!(
            tsdk,
            json!(
                top.join("web/node_modules/typescript/lib")
                    .display()
                    .to_string()
            )
        );
        assert_eq!(c.init_options.as_ref(), Some(&c.settings));

        let off: BTreeMap<String, Value> = [(WORKSPACE_TYPESCRIPT.to_owned(), json!(false))].into();
        assert!(cx(&off).settings["typescript"].get("tsdk").is_none());
    }

    #[test]
    fn prettier_comes_from_the_project() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let file = top.join("web/src/App.tsx");
        write(&file, "");
        let f = vtsls().formatter.unwrap();
        let none = BTreeMap::new();
        assert!(f.handles(&file, &none));
        assert!(!f.handles(&top.join("web/README.md"), &none));
        let off: BTreeMap<String, Value> = [(PRETTIER.to_owned(), json!(false))].into();
        assert!(!f.handles(&file, &off), "switched off");

        assert_eq!(f.find(&file, top), None, "no Prettier: the server formats");
        let bin = top.join("web/node_modules/.bin/prettier");
        write(&bin, "#!/bin/sh\n");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(f.find(&file, top), Some(bin.clone()));
        // Never above the workspace root.
        assert_eq!(f.find(&file, &top.join("web/src")), None);
        assert_eq!(
            f.args_for(&file),
            ["--stdin-filepath", &file.display().to_string()]
        );
    }

    #[test]
    fn a_missing_node_is_said() {
        for line in [
            "/usr/bin/env: 'node': No such file or directory",
            "env: node: No such file or directory",
        ] {
            let n = node_notice(&Said::Stderr(line)).expect("a notice").unwrap();
            assert!(n.contains("Coqo installs Node.js"), "{n}");
        }
        for line in [
            "/usr/bin/env: 'nodejs-extra': No such file or directory",
            "Error: Cannot find module 'node:fs'",
            "Starting vtsls",
        ] {
            assert_eq!(node_notice(&Said::Stderr(line)), None, "{line}");
        }
        for def in [vtsls(), eslint(), html(), css(), json(), emmet()] {
            assert!(def.notice.is_some(), "{}", def.id);
        }
    }

    #[test]
    fn tsservers_memory_comes_from_the_computer_or_the_option() {
        const GB: u64 = 1024 * 1024 * 1024;
        // Half the computer's, 4 to 16 GB; 8 GB when unknown.
        assert_eq!(tsserver_memory_mb(None, Some(32 * GB)), 16384);
        assert_eq!(tsserver_memory_mb(None, Some(16 * GB)), 8192);
        assert_eq!(tsserver_memory_mb(None, Some(8 * GB)), 4096);
        assert_eq!(tsserver_memory_mb(None, Some(64 * GB)), 16384);
        assert_eq!(tsserver_memory_mb(None, None), 8192);
        // The option wins, as JDT LS's -Xmx is written, or in MB.
        for (text, mb) in [
            ("8G", 8192),
            ("8gb", 8192),
            (" 1.5g ", 1536),
            ("6144m", 6144),
            ("6144", 6144),
            ("24G", 24576),
        ] {
            assert_eq!(tsserver_memory_mb(Some(text), Some(8 * GB)), mb, "{text}");
        }
        // Nonsense, or too little to load anything: the computer's share.
        for text in ["", "lots", "100m", "-4G"] {
            assert_eq!(
                tsserver_memory_mb(Some(text), Some(16 * GB)),
                8192,
                "{text}"
            );
        }

        // What vtsls is told: the option, else this computer's share.
        let dir = tempfile::tempdir().unwrap();
        let def = vtsls();
        let configured = |options: &BTreeMap<String, Value>| {
            def.configured(&ConfigContext {
                root: dir.path(),
                data_dir: None,
                options,
            })
            .section(Some("typescript.tsserver.maxTsServerMemory"))
        };
        let set: BTreeMap<String, Value> = [(MAX_MEMORY.to_owned(), json!("12G"))].into();
        assert_eq!(configured(&set), json!(12288));
        let auto = configured(&BTreeMap::new()).as_u64().unwrap();
        assert!((4096..=16384).contains(&auto), "{auto}");
        assert_eq!(auto, tsserver_memory_mb(None, physical_memory()));
        assert!(def.options.iter().any(|o| o.key == MAX_MEMORY));
    }

    /// What vtsls 0.3.0 logged when tsserver ran out of memory on VS
    /// Code's `src` (#825).
    #[test]
    fn a_tsserver_crash_is_said() {
        let log = |kind: u64, message: &str| {
            let params = json!({"type": kind, "message": message});
            vtsls_notice(&Said::Notification {
                method: "window/logMessage",
                params: &params,
            })
        };
        let crashed = Some(Some(TSSERVER_CRASHED.to_owned()));
        assert_eq!(
            log(1, "TSServer exited. Code: null. Signal: SIGABRT"),
            crashed
        );
        assert_eq!(log(1, "TSServer exited. Code: 134. Signal: null"), crashed);
        assert_eq!(
            log(1, "TSServer exited. Code: null. Signal: SIGKILL"),
            crashed
        );
        // A stop vtsls asked for, and other lines, say nothing.
        assert_eq!(log(1, "TSServer exited. Code: null. Signal: SIGTERM"), None);
        assert_eq!(log(1, "TSServer exited. Code: 0. Signal: null"), None);
        assert_eq!(log(3, "Starting TS Server"), None);
        // Node.js missing still says so.
        let n = vtsls_notice(&Said::Stderr("env: node: No such file or directory"));
        assert!(n.flatten().unwrap().contains("Coqo installs Node.js"));
    }

    #[test]
    fn the_install_recipe_is_pinned() {
        let def = vtsls();
        let Some(InstallRecipe::Npm {
            package,
            version,
            bin,
        }) = &def.install
        else {
            panic!("an npm recipe");
        };
        assert_eq!(
            (package.as_str(), version.as_str(), bin.as_str()),
            ("@vtsls/language-server", VTSLS_VERSION, "vtsls")
        );
        assert_eq!(def.runtime.as_ref().map(|r| r.name.as_str()), Some("node"));
    }
}

#[cfg(test)]
mod companion_tests {
    use std::path::Path;

    use super::*;
    use crate::Registry;

    #[test]
    fn files_route_to_the_web_servers() {
        let r = Registry::builtin();
        let ids = |p: &str| -> Vec<String> {
            r.for_file(Path::new(p))
                .into_iter()
                .map(|(d, lang)| format!("{}:{lang}", d.id))
                .collect()
        };
        assert_eq!(
            ids("/w/src/a.ts"),
            ["vtsls:typescript", "eslint:typescript"]
        );
        assert_eq!(
            ids("/w/src/App.tsx"),
            [
                "vtsls:typescriptreact",
                "eslint:typescriptreact",
                "emmet:typescriptreact"
            ]
        );
        assert_eq!(ids("/w/index.html"), ["vscode-html:html", "emmet:html"]);
        assert_eq!(ids("/w/a.scss"), ["vscode-css:scss", "emmet:scss"]);
        assert_eq!(ids("/w/package.json"), ["vscode-json:json"]);
        assert_eq!(ids("/w/tsconfig.app.json"), ["vscode-json:jsonc"]);
    }

    #[test]
    fn companions_run_with_typescript_and_pin_their_packages() {
        for def in [eslint(), html(), css(), json(), emmet()] {
            assert_eq!(def.companion_of, [LANGUAGE], "{}", def.id);
            let Some(InstallRecipe::Npm {
                package, version, ..
            }) = &def.install
            else {
                panic!("{}: an npm recipe", def.id);
            };
            let want = if def.id == EMMET {
                EMMET_VERSION
            } else {
                EXTRACTED_VERSION
            };
            assert_eq!(version, want, "{package}");
        }
        assert!(vtsls().companion_of.is_empty());
    }

    #[test]
    fn eslint_gets_its_workspace_folder() {
        let root = Path::new("/w/shop");
        let options = std::collections::BTreeMap::new();
        let c = eslint().configured(&ConfigContext {
            root,
            data_dir: None,
            options: &options,
        });
        assert_eq!(c.section(Some("")), c.settings);
        assert_eq!(c.settings["workspaceFolder"]["uri"], "file:///w/shop/");
        assert_eq!(c.settings["workspaceFolder"]["name"], "shop");
        assert_eq!(c.settings["validate"], "on");
    }
}
