// SPDX-License-Identifier: Apache-2.0

//! PHP: [Phpactor](https://phpactor.readthedocs.io) (MIT) by default, and
//! [Intelephense](https://intelephense.com) when the user has it, issue #448.
//!
//! - **Two alternatives, one language** ([`ALTERNATIVES`], ADR 0049). The
//!   ⚡ bolt runs one of them per workspace. With `intellisense.php.server`
//!   on *Automatic*, the first installed of Phpactor, then Intelephense;
//!   with neither, it offers to install Phpactor. A server the user picks
//!   (`phpactor` or `intelephense`) runs alone: if it is not installed, the
//!   row says so and nothing else starts (#515). Phpactor is the one Coqo
//!   installs (a pinned `.phar`, needs the user's own PHP 8). **Coqo never
//!   downloads Intelephense**: it is proprietary freemium software, so it
//!   is used only when the user has it (`intelephense` on `PATH`, or
//!   `lsp.intelephense.command`).
//! - **Project roots** come from Composer: the outermost folder with a
//!   `composer.json` inside the workspace, which also holds `vendor/`, so
//!   the autoload paths and the installed packages are indexed together.
//! - **Intelephense's licence.** Its premium features (rename, implementations,
//!   and others) need the user's licence key, which Intelephense reads from
//!   its own file (`~/intelephense/licence.txt`). Coqo has no setting for the
//!   key: secrets stay out of settings files. Coqo points Intelephense's
//!   index at a folder of its own under Coqo's data folder.
//! - **Formatting** is the project's own `vendor/bin/php-cs-fixer` when it
//!   has one (and option `php_cs_fixer` is on: `lsp.phpactor.php_cs_fixer`,
//!   `lsp.intelephense.php_cs_fixer`), so its `.php-cs-fixer.dist.php`
//!   applies; else the server's.
//! - **Navigation** into `vendor/` gives `Workspace` targets (it is inside
//!   the workspace), and PHP's own stubs are the server's.

use serde_json::json;

use crate::registry::{
    ArchiveAsset, ArchiveFormat, ConfigContext, Configured, DocumentFilter, ExternalFormatter,
    InstallRecipe, OptionKind, RootMode, Runtime, ServerDef, ServerOption,
};

/// Phpactor's id.
pub const PHPACTOR: &str = "phpactor";
/// Intelephense's id.
pub const INTELEPHENSE: &str = "intelephense";
/// The bolt language they serve.
pub const LANGUAGE: &str = "php";
/// PHP's alternatives, in order (ADR 0049): Phpactor by default,
/// Intelephense when it is the one installed or picked.
pub const ALTERNATIVES: &[&str] = &[PHPACTOR, INTELEPHENSE];
/// The pinned Phpactor release.
pub const PHPACTOR_VERSION: &str = "2026.11.22.0";

/// `lsp.<server>.php_cs_fixer`: format with the project's php-cs-fixer.
pub const PHP_CS_FIXER: &str = "php_cs_fixer";

const FILES: &[&str] = &["*.php", "*.phtml"];

/// The project's php-cs-fixer, formatting stdin and printing the result.
pub fn php_cs_fixer() -> ExternalFormatter {
    ExternalFormatter::new(
        "php-cs-fixer",
        "vendor/bin/php-cs-fixer",
        &["fix", "--using-cache=no", "--no-interaction", "-"],
        &["*.php"],
    )
    .option(PHP_CS_FIXER)
}

fn options() -> Vec<ServerOption> {
    vec![ServerOption::new(
        PHP_CS_FIXER,
        "Format with php-cs-fixer",
        OptionKind::Boolean(true),
        "Format with the project's own php-cs-fixer (vendor/bin/php-cs-fixer and its \
         config) when it has one. Off, or without one: the server's formatter.",
    )]
}

/// Phpactor's definition.
pub fn phpactor() -> ServerDef {
    ServerDef::new(
        PHPACTOR,
        "PHP (Phpactor)",
        "phpactor",
        vec![DocumentFilter::new("php", FILES)],
    )
    .args(&["language-server"])
    .project_bins(&["vendor/bin/phpactor"])
    .roots(RootMode::Outermost, &["composer.json"])
    .version_args(&["--version"])
    .options(options())
    .formatter(php_cs_fixer())
    .install(
        InstallRecipe::Archive {
            url_template:
                "https://github.com/phpactor/phpactor/releases/download/{version}/{asset}".into(),
            version: PHPACTOR_VERSION.into(),
            assets: vec![ArchiveAsset::pinned(
                "any",
                "phpactor.phar",
                ArchiveFormat::Plain,
                "1ae84e18348754a94ad28b14d3ec341aded0d2c082be61e155bc33fc42690659",
                4_816_289,
            )],
            entry: "phpactor.phar".into(),
        },
        Some(Runtime::new("php", Some(8))),
    )
}

/// Intelephense's definition. It has no install recipe: Coqo never
/// downloads it.
pub fn intelephense() -> ServerDef {
    ServerDef::new(
        INTELEPHENSE,
        "PHP (Intelephense)",
        "intelephense",
        vec![DocumentFilter::new("php", FILES)],
    )
    .args(&["--stdio"])
    .project_bins(&["node_modules/.bin/intelephense"])
    .roots(RootMode::Outermost, &["composer.json"])
    .version_args(&["--version"])
    .options(options())
    .configure(configure_intelephense)
    .formatter(php_cs_fixer())
}

/// Intelephense keeps its index in `storagePath`: a folder of Coqo's own
/// per project, so it never writes into the repository or the home folder.
fn configure_intelephense(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let mut init = json!({ "clearCache": false });
    if let Some(data) = cx.data_dir {
        init["storagePath"] = json!(
            data.join(INTELEPHENSE)
                .join(super::project_folder(cx.root))
                .display()
                .to_string()
        );
    }
    Configured {
        init_options: Some(init),
        settings: json!({ "intelephense": {} }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn roots_come_from_composer() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        write(&top.join("app/composer.json"), "{}");
        write(&top.join("app/src/A.php"), "");
        // A package inside vendor has its own composer.json: the project's
        // outermost one is still the root.
        write(&top.join("app/vendor/acme/lib/composer.json"), "{}");
        write(&top.join("app/vendor/acme/lib/src/L.php"), "");
        write(&top.join("loose/x.php"), "");
        for def in [phpactor(), intelephense()] {
            let root = |rel: &str| def.project_root(&top.join(rel), top);
            assert_eq!(root("app/src/A.php"), top.join("app"));
            assert_eq!(root("app/vendor/acme/lib/src/L.php"), top.join("app"));
            assert_eq!(root("loose/x.php"), top);
        }
    }

    #[test]
    fn phpactor_is_first_and_the_only_one_coqo_installs() {
        let p = phpactor();
        let i = intelephense();
        assert!(matches!(
            p.install,
            Some(InstallRecipe::Archive { ref version, .. }) if version == PHPACTOR_VERSION
        ));
        assert_eq!(p.runtime.as_ref().map(|r| r.name.as_str()), Some("php"));
        assert!(i.install.is_none(), "Intelephense is never downloaded");
        assert_eq!(p.language_of(Path::new("/w/a.php")), Some("php"));
        assert_eq!(i.language_of(Path::new("/w/a.phtml")), Some("php"));
    }

    #[test]
    fn intelephense_indexes_into_coqos_folder() {
        let def = intelephense();
        let none = BTreeMap::new();
        let without = def.configured(&ConfigContext {
            root: Path::new("/w/app"),
            data_dir: None,
            options: &none,
        });
        assert!(without.init_options.unwrap().get("storagePath").is_none());
        let with = def.configured(&ConfigContext {
            root: Path::new("/w/app"),
            data_dir: Some(Path::new("/data")),
            options: &none,
        });
        let init = with.init_options.unwrap();
        let storage = init["storagePath"].as_str().unwrap();
        assert!(storage.starts_with("/data/intelephense/app-"), "{storage}");
        // No licence key anywhere in the configuration: secrets stay out of
        // settings.
        assert!(init.get("licenceKey").is_none());
        assert!(def.options.iter().all(|o| !o.key.contains("licen")));
    }

    #[test]
    fn php_cs_fixer_comes_from_the_project() {
        use serde_json::Value;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let file = top.join("app/src/A.php");
        write(&file, "");
        let f = phpactor().formatter.unwrap();
        let none = BTreeMap::new();
        assert!(f.handles(&file, &none));
        assert!(!f.handles(&top.join("app/README.md"), &none));
        let off: BTreeMap<String, Value> = [(PHP_CS_FIXER.to_owned(), json!(false))].into();
        assert!(!f.handles(&file, &off));
        assert_eq!(
            f.find(&file, top),
            None,
            "no php-cs-fixer: the server formats"
        );
        let bin = top.join("app/vendor/bin/php-cs-fixer");
        write(&bin, "#!/bin/sh\n");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(f.find(&file, top), Some(bin));
    }
}
