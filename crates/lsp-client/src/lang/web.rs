// SPDX-License-Identifier: Apache-2.0

//! The web: TypeScript and JavaScript with
//! [vtsls](https://github.com/yioneko/vtsls) (MIT), formatted with the
//! project's own [Prettier](https://prettier.io) (MIT), issue #49.
//!
//! - **Command.** The user's `lsp.vtsls.command`, then `vtsls` on `PATH`,
//!   then Coqo's managed npm install of `@vtsls/language-server` (#452,
//!   needs Node.js 18 or later).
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
//! - **Inlay hints** wait for the editor's inline virtual text (#133).

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::registry::{
    ConfigContext, Configured, DocumentFilter, ExternalFormatter, InstallRecipe, OptionKind,
    RootMode, Runtime, ServerDef, ServerOption,
};

/// vtsls's id.
pub const VTSLS: &str = "vtsls";
/// The pinned `@vtsls/language-server`.
pub const VTSLS_VERSION: &str = "0.3.0";

/// `lsp.vtsls.workspace_typescript`: use the project's TypeScript.
pub const WORKSPACE_TYPESCRIPT: &str = "workspace_typescript";
/// `lsp.vtsls.prettier`: format with the project's Prettier.
pub const PRETTIER: &str = "prettier";

/// The files Prettier formats for vtsls.
const PRETTIER_FILES: &[&str] = &[
    "*.ts", "*.mts", "*.cts", "*.tsx", "*.js", "*.mjs", "*.cjs", "*.jsx",
];

/// The project's Prettier, formatting `{path}` from stdin.
pub fn prettier() -> ExternalFormatter {
    ExternalFormatter::new(
        "prettier",
        "node_modules/.bin/prettier",
        &["--stdin-filepath", "{path}"],
        PRETTIER_FILES,
    )
    .option(PRETTIER)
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
        ServerOption::new(
            PRETTIER,
            "Format with Prettier",
            OptionKind::Boolean(true),
            "Format with the project's own Prettier (node_modules/.bin/prettier and its \
             config) when it has one. Off, or without one: TypeScript's formatter.",
        ),
    ])
    .configure(configure_vtsls)
    .formatter(prettier())
    .install(
        InstallRecipe::Npm {
            package: "@vtsls/language-server".into(),
            version: VTSLS_VERSION.into(),
            bin: "vtsls".into(),
        },
        Some(Runtime::new("node", Some(18))),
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
    let mut typescript = json!({
        // Room for a large project's program.
        "tsserver": { "maxTsServerMemory": 4096 },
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
