// SPDX-License-Identifier: Apache-2.0

//! Python: [basedpyright](https://docs.basedpyright.com) (MIT) by default,
//! [pyright](https://github.com/microsoft/pyright) (MIT) as its
//! alternative, and [Ruff](https://docs.astral.sh/ruff/) (MIT) beside them
//! in projects that use Ruff, issue #628.
//!
//! - **Two alternatives, one language** ([`ALTERNATIVES`], ADR 0049). With
//!   `intellisense.python.server` on *Automatic*, the first installed of
//!   basedpyright, then pyright; with neither, the bolt offers basedpyright.
//!   basedpyright is pyright with more checks and the language server
//!   features pyright keeps for Pylance; both take the same settings under
//!   their own section.
//! - **Ruff is an addition** ([`ruff`]): `ruff server` runs beside either,
//!   only in a project with `ruff.toml`, `.ruff.toml` or a `[tool.ruff]`
//!   table in `pyproject.toml`. It brings Ruff's lint diagnostics, its fixes
//!   and **formatting**: neither pyright formats, so Format document is
//!   Ruff's in a Ruff project, and says no server formats elsewhere.
//! - **Installs** (ADR 0045). basedpyright and Ruff are Python wheels:
//!   Coqo installs them into a private virtualenv under
//!   `<data>/language-servers/<id>/<version>/`, with the user's uv, else
//!   with Python's own `venv` and pip, each wheel checked against the
//!   SHA-256 pinned here ([`InstallRecipe::Pip`]). basedpyright's wheel
//!   needs Node.js, which comes as the pinned `nodejs-wheel-binaries`
//!   wheel, so a Python user needs no Node. pyright's PyPI package is a
//!   wrapper that downloads pyright from npm when it first runs, unchecked,
//!   so Coqo installs pyright from npm instead (it needs the user's Node).
//!   The user's own copies win: `lsp.<id>.command`, the project's
//!   virtualenv (`.venv/bin`, `venv/bin`), then `PATH`.
//! - **Project roots.** The outermost folder that sets up type checking
//!   for what is below it (`pyrightconfig.json`, `[tool.pyright]` or
//!   `[tool.basedpyright]` in `pyproject.toml`, a uv workspace's
//!   `[tool.uv.workspace]`); else the nearest `pyproject.toml`, `setup.py`
//!   or `setup.cfg`; else the workspace root ([`python_root`]).
//! - **The interpreter** is the project's own, so imports of the packages
//!   installed in it resolve ([`interpreter`]): the `python` option
//!   (user-only), else a virtualenv in the project root or a folder above
//!   it in the repository (`.venv`, as uv and Poetry's in-project setting
//!   make it, or `venv`), else the daemon's `VIRTUAL_ENV`, else Poetry's
//!   own virtualenv for the project. It is sent as `python.pythonPath`.
//!   With none, the server asks the `python` on the daemon's `PATH`.
//! - **Type checking** ([`TYPE_CHECKING`]) is `standard` by default, for
//!   both servers. It reports what is wrong (a call with the wrong
//!   arguments, an attribute a type doesn't have, an import that doesn't
//!   resolve) and stays quiet about what is merely untyped. basedpyright's
//!   own default, `recommended`, also reports every `Any`, missing
//!   annotation and unused call result: hundreds of warnings on a typical
//!   untyped project, which bury the real ones. **A project's own
//!   configuration wins:** pyright and basedpyright ignore these settings
//!   for a project whose `pyrightconfig.json` or `pyproject.toml` sets
//!   them.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::registry::{
    ConfigContext, Configured, DocumentFilter, InstallRecipe, Marker, OptionKind, PipPackage,
    RootMode, Runtime, ServerDef, ServerOption,
};

/// basedpyright's id.
pub const BASEDPYRIGHT: &str = "basedpyright";
/// pyright's id.
pub const PYRIGHT: &str = "pyright";
/// Ruff's id.
pub const RUFF: &str = "ruff";
/// The bolt language they serve.
pub const LANGUAGE: &str = "python";
/// Python's alternatives, in order (ADR 0049): basedpyright by default,
/// pyright when it is the one installed or picked.
pub const ALTERNATIVES: &[&str] = &[BASEDPYRIGHT, PYRIGHT];

/// The pinned basedpyright release (PyPI).
pub const BASEDPYRIGHT_VERSION: &str = "1.40.2";
/// The Node.js wheel basedpyright runs on (PyPI `nodejs-wheel-binaries`).
pub const NODE_WHEEL_VERSION: &str = "24.19.0";
/// The pinned pyright release (npm).
pub const PYRIGHT_VERSION: &str = "1.1.414";
/// The pinned Ruff release (PyPI).
pub const RUFF_VERSION: &str = "0.17.6";

/// `lsp.<server>.type_checking`: pyright's `typeCheckingMode`.
pub const TYPE_CHECKING: &str = "type_checking";
/// `lsp.<server>.python`: the interpreter, instead of the project's own.
pub const PYTHON: &str = "python";

/// Coqo's default type-checking level (see the module docs).
pub const DEFAULT_TYPE_CHECKING: &str = "standard";

/// The files they serve.
const FILES: &[&str] = &["*.py", "*.pyi"];

/// Ruff's markers: a project uses Ruff when it has one (ADR 0049).
pub const RUFF_MARKERS: &[&str] = &["ruff.toml", ".ruff.toml", "pyproject.toml#tool.ruff"];

/// A folder that sets up type checking for everything under it: the
/// outermost one is the root.
const OUTER_MARKERS: &[&str] = &[
    "pyrightconfig.json",
    "pyproject.toml#tool.pyright",
    "pyproject.toml#tool.basedpyright",
    "pyproject.toml#tool.uv.workspace",
];

/// A Python project's folder: the nearest one is the root.
const PROJECT_MARKERS: &[&str] = &["pyproject.toml", "setup.py", "setup.cfg"];

// basedpyright's wheel (any platform) and the Node.js wheels it runs on,
// per platform (manylinux and musllinux x64 and arm64, macOS x64 and
// arm64), with PyPI's published SHA-256s.
const BASEDPYRIGHT_WHEEL: &str = "3a53aeb93a86675ded0e12bc27bd8476c1742356de07ad8cab67bff18110c690";
const NODE_WHEELS: &[&str] = &[
    "4196a947bcc883f2003ab101762d729f3e99b5e86b75bd09151563403e2eceb8",
    "4e029dadfae1295876063c96b236f673487e8c27379fe146c1e2250283520227",
    "28d078b2ced9e2069516e652dc4b1380e7a1a7f2d3934eccd1611586d283ba4c",
    "352e048ab4dd35e7de5f338d1cc4fcbf77a0e93da30bf7336a8217ee246b31d7",
    "1c890adf4b7e6556ccc1ca66c866bb81884b6c9a581dee4e530dc7f78fb9d514",
    "e12cbfd69089504e42fb14194ce734a9dcf3eb38c820ca63dd511d36fb964e9c",
];
// Ruff's wheels, the same platforms.
const RUFF_WHEELS: &[&str] = &[
    "aa3b08254a732acba246891089a152c47c5733dc36b8ecb76ce8602f8326e5e4",
    "435241c61af5909a022f76219d3d1bf24730dc1bf0acabb5ddf4b569ab3cbb30",
    "3db61f5015600543a581b07fa7f6f64afa0eeedefe16034cadd88c4074087582",
    "fb589e032806bb942e4fb526f30b80a1a64112147ed9f1d38cc3de2e255b6f45",
    "9d44ef2140402043fd6f689ef541858b80883a8b0a02e38539ef0614ebe57d0c",
    "9fbddc08577592e283c265d865e0182de6e33db185494db7b06290d989d888e5",
];

fn type_checking(values: &[&str]) -> ServerOption {
    ServerOption::new(
        TYPE_CHECKING,
        "Type checking",
        OptionKind::Enum {
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            default: DEFAULT_TYPE_CHECKING.to_owned(),
        },
        "How strictly the server checks types. standard reports real errors without flagging \
         every untyped line. A project's own pyrightconfig.json or pyproject.toml setting wins.",
    )
}

fn python_option() -> ServerOption {
    ServerOption::new(
        PYTHON,
        "Python interpreter",
        OptionKind::String(String::new()),
        "The Python whose installed packages imports resolve against. Empty: the project's \
         own virtualenv (.venv, venv, VIRTUAL_ENV or Poetry's), else python on PATH.",
    )
    .user_only()
}

/// Python 3, through the user's uv or Python; Coqo's uv when there is
/// neither, and uv fetches a Python when there is none (#688).
fn python() -> Option<Runtime> {
    Some(Runtime::new("python", Some(3)).provided_by(super::tools::UV, super::tools::UV_VERSION))
}

/// basedpyright's definition.
pub fn basedpyright() -> ServerDef {
    ServerDef::new(
        BASEDPYRIGHT,
        "Python (basedpyright)",
        "basedpyright-langserver",
        vec![DocumentFilter::new(LANGUAGE, FILES)],
    )
    .args(&["--stdio"])
    .project_bins(&[
        ".venv/bin/basedpyright-langserver",
        "venv/bin/basedpyright-langserver",
    ])
    .roots(RootMode::Nearest, PROJECT_MARKERS)
    .root_finder(python_root)
    .options(vec![
        type_checking(&["off", "basic", "standard", "strict", "recommended", "all"]),
        python_option(),
    ])
    .configure(configure_pyright)
    .install(
        InstallRecipe::Pip {
            packages: vec![
                PipPackage::pinned(BASEDPYRIGHT, BASEDPYRIGHT_VERSION, &[BASEDPYRIGHT_WHEEL]),
                PipPackage::pinned("nodejs-wheel-binaries", NODE_WHEEL_VERSION, NODE_WHEELS),
            ],
            bin: "basedpyright-langserver".into(),
        },
        python(),
    )
}

/// pyright's definition: installed from npm (see the module docs).
pub fn pyright() -> ServerDef {
    ServerDef::new(
        PYRIGHT,
        "Python (pyright)",
        "pyright-langserver",
        vec![DocumentFilter::new(LANGUAGE, FILES)],
    )
    .args(&["--stdio"])
    .project_bins(&[
        ".venv/bin/pyright-langserver",
        "venv/bin/pyright-langserver",
        "node_modules/.bin/pyright-langserver",
    ])
    .roots(RootMode::Nearest, PROJECT_MARKERS)
    .root_finder(python_root)
    .options(vec![
        type_checking(&["off", "basic", "standard", "strict"]),
        python_option(),
    ])
    .configure(configure_pyright)
    .install(
        InstallRecipe::Npm {
            package: "pyright".into(),
            version: PYRIGHT_VERSION.into(),
            bin: "pyright-langserver".into(),
        },
        super::web::node(),
    )
}

/// Ruff's definition: an addition in projects that use Ruff.
pub fn ruff() -> ServerDef {
    ServerDef::new(
        RUFF,
        "Python (Ruff)",
        "ruff",
        vec![DocumentFilter::new(LANGUAGE, FILES)],
    )
    .args(&["server"])
    .project_bins(&[".venv/bin/ruff", "venv/bin/ruff"])
    .roots(RootMode::Nearest, PROJECT_MARKERS)
    .root_finder(python_root)
    .version_args(&["--version"])
    .companion_of(&[LANGUAGE])
    .only_with(RUFF_MARKERS)
    .install(
        InstallRecipe::Pip {
            packages: vec![PipPackage::pinned(RUFF, RUFF_VERSION, RUFF_WHEELS)],
            bin: "ruff".into(),
        },
        python(),
    )
}

/// The project root of `file` within `top`: the outermost folder with one
/// of [`OUTER_MARKERS`], else `None` (the nearest [`PROJECT_MARKERS`]
/// folder). Blocking (it reads `pyproject.toml`s).
pub fn python_root(file: &Path, top: &Path) -> Option<PathBuf> {
    let outer: Vec<Marker> = OUTER_MARKERS.iter().map(|m| Marker::parse(m)).collect();
    let mut found = None;
    let mut dir = file.parent();
    while let Some(d) = dir {
        if !d.starts_with(top) {
            break;
        }
        if outer.iter().any(|m| m.found_in(d)) {
            found = Some(d.to_path_buf());
        }
        if d == top {
            break;
        }
        dir = d.parent();
    }
    found
}

/// Where the interpreter is looked for besides the project: the daemon's
/// `VIRTUAL_ENV`, and the folder Poetry keeps its virtualenvs in.
#[derive(Clone, Debug, Default)]
pub struct PythonEnv {
    /// `VIRTUAL_ENV`.
    pub virtual_env: Option<PathBuf>,
    /// Poetry's virtualenvs folder (`~/.cache/pypoetry/virtualenvs`).
    pub poetry_venvs: Option<PathBuf>,
}

impl PythonEnv {
    /// The daemon's own.
    pub fn from_process() -> Self {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = var("HOME");
        let cache = if cfg!(target_os = "macos") {
            home.as_ref().map(|h| h.join("Library/Caches"))
        } else {
            var("XDG_CACHE_HOME").or_else(|| home.as_ref().map(|h| h.join(".cache")))
        };
        let poetry_venvs = var("POETRY_VIRTUALENVS_PATH")
            .or_else(|| var("POETRY_CACHE_DIR").map(|c| c.join("virtualenvs")))
            .or_else(|| cache.map(|c| c.join("pypoetry/virtualenvs")));
        Self {
            virtual_env: var("VIRTUAL_ENV"),
            poetry_venvs,
        }
    }
}

/// How far above a project root a virtualenv is looked for, at most: up to
/// the repository's top (the folder with `.git`).
const VENV_LEVELS: usize = 4;

/// The `bin/python` of virtualenv `dir`, if it is one.
fn venv_python(dir: &Path) -> Option<PathBuf> {
    let python = dir.join("bin/python");
    (dir.join("pyvenv.cfg").is_file() && python.exists()).then_some(python)
}

/// The project's own interpreter for project root `root` (see the module
/// docs), or `None`. Blocking (it looks at files).
pub fn interpreter(root: &Path, env: &PythonEnv) -> Option<PathBuf> {
    let mut dir = Some(root);
    for _ in 0..VENV_LEVELS {
        let Some(d) = dir else { break };
        for name in [".venv", "venv"] {
            if let Some(p) = venv_python(&d.join(name)) {
                return Some(p);
            }
        }
        if d.join(".git").exists() {
            break;
        }
        dir = d.parent();
    }
    if let Some(p) = env.virtual_env.as_deref().and_then(venv_python) {
        return Some(p);
    }
    env.poetry_venvs
        .as_deref()
        .and_then(|venvs| poetry_venv(root, venvs))
}

/// Poetry's virtualenv for the project at `root`, in `venvs`: Poetry names
/// it `<name>-<hash>-py<major.minor>`, where `<hash>` is the first eight
/// characters of the URL-safe base64 of the SHA-256 of the project's real
/// path, and records the one in use in `envs.toml`. Blocking.
pub fn poetry_venv(root: &Path, venvs: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(root.join("pyproject.toml")).ok()?;
    let doc: toml::Table = text.parse().ok()?;
    let name = doc
        .get("tool")
        .and_then(|t| t.get("poetry"))
        .and_then(|p| p.get("name"))
        .or_else(|| doc.get("project").and_then(|p| p.get("name")))
        .and_then(toml::Value::as_str)?;
    // Poetry uses its own lock file, or a `[tool.poetry]` table.
    if !root.join("poetry.lock").is_file()
        && doc.get("tool").and_then(|t| t.get("poetry")).is_none()
    {
        return None;
    }
    let real = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let prefix = poetry_env_prefix(name, &real);
    // The one `poetry env use` chose, else the newest Python's.
    let chosen = std::fs::read_to_string(venvs.join("envs.toml"))
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .and_then(|t| {
            t.get(&prefix)
                .and_then(|e| e.get("minor"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
        });
    if let Some(minor) = chosen
        && let Some(p) = venv_python(&venvs.join(format!("{prefix}-py{minor}")))
    {
        return Some(p);
    }
    let mut found: Vec<((u32, u32), PathBuf)> = std::fs::read_dir(venvs)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let file = e.file_name();
            let rest = file.to_str()?.strip_prefix(&prefix)?.strip_prefix("-py")?;
            let (major, minor) = rest.split_once('.')?;
            let version = (major.parse().ok()?, minor.parse().ok()?);
            Some((version, venv_python(&e.path())?))
        })
        .collect();
    found.sort();
    found.pop().map(|(_, p)| p)
}

/// Poetry's `<name>-<hash>` for a project named `name` at real path `path`.
fn poetry_env_prefix(name: &str, path: &Path) -> String {
    use sha2::{Digest as _, Sha256};
    // Poetry's canonical package name, then its sanitising.
    let mut canonical = String::new();
    let mut sep = false;
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if matches!(c, '-' | '_' | '.') {
            sep = true;
            continue;
        }
        if sep && !canonical.is_empty() {
            canonical.push('-');
        }
        sep = false;
        canonical.push(c);
    }
    let sanitized: String = canonical
        .chars()
        .map(|c| {
            if matches!(
                c,
                ' ' | '$' | '`' | '!' | '*' | '@' | '"' | '\\' | '\r' | '\n' | '\t'
            ) {
                '_'
            } else {
                c
            }
        })
        .take(42)
        .collect();
    let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
    format!("{sanitized}-{}", base64_url8(&digest[..6]))
}

/// The URL-safe base64 of six bytes: eight characters.
fn base64_url8(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

/// pyright's and basedpyright's configuration: the interpreter under
/// `python`, and the analysis settings under the server's own section
/// (`basedpyright.analysis`, or pyright's `python.analysis`).
fn configure_pyright(def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let level = cx
        .str(TYPE_CHECKING)
        .filter(|l| is_level(def, l))
        .unwrap_or(DEFAULT_TYPE_CHECKING);
    let python = cx
        .str(PYTHON)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| interpreter(cx.root, &PythonEnv::from_process()));
    configured(def, level, python.as_deref())
}

/// The configuration for `def` with type-checking `level` and interpreter
/// `python`.
pub fn configured(def: &ServerDef, level: &str, python: Option<&Path>) -> Configured {
    let analysis = json!({
        "typeCheckingMode": level,
        // Only open files are checked: a large project's whole tree would
        // flood the problems panel and keep the server busy.
        "diagnosticMode": "openFilesOnly",
        "autoSearchPaths": true,
        "useLibraryCodeForTypes": true,
    });
    let mut py = json!({});
    if let Some(p) = python {
        py["pythonPath"] = json!(p.display().to_string());
    }
    let settings = if def.id == BASEDPYRIGHT {
        json!({ "python": py, "basedpyright": { "analysis": analysis } })
    } else {
        py["analysis"] = analysis;
        json!({ "python": py, "pyright": {} })
    };
    Configured {
        init_options: None,
        settings,
    }
}

/// Whether `level` is one of `def`'s type-checking levels (pyright has no
/// `recommended` or `all`).
pub fn is_level(def: &ServerDef, level: &str) -> bool {
    def.options.iter().any(|o| {
        o.key == TYPE_CHECKING
            && matches!(&o.kind, OptionKind::Enum { values, .. } if values.iter().any(|v| v == level))
    })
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

    /// A virtualenv at `dir`: `pyvenv.cfg` and `bin/python`.
    fn venv(dir: &Path) -> PathBuf {
        write(&dir.join("pyvenv.cfg"), "home = /usr/bin\n");
        write(&dir.join("bin/python"), "");
        dir.join("bin/python")
    }

    #[test]
    fn basedpyright_first_pyright_second_ruff_beside() {
        assert_eq!(ALTERNATIVES, &[BASEDPYRIGHT, PYRIGHT]);
        let (b, p, r) = (basedpyright(), pyright(), ruff());
        for def in [&b, &p, &r] {
            assert_eq!(def.language_of(Path::new("/w/a.py")), Some(LANGUAGE));
            assert_eq!(def.language_of(Path::new("/w/a.pyi")), Some(LANGUAGE));
            assert_eq!(def.language_of(Path::new("/w/a.pyc")), None);
        }
        assert!(b.companion_of.is_empty() && p.companion_of.is_empty());
        assert_eq!(r.companion_of, [LANGUAGE]);
        assert_eq!(
            r.only_with,
            RUFF_MARKERS
                .iter()
                .map(|m| Marker::parse(m))
                .collect::<Vec<_>>()
        );
        // basedpyright and Ruff come from PyPI wheels, pinned; pyright from npm.
        let Some(InstallRecipe::Pip { packages, bin }) = &b.install else {
            panic!("{:?}", b.install)
        };
        assert_eq!(bin, "basedpyright-langserver");
        assert_eq!(packages[0].name, "basedpyright");
        assert_eq!(packages[1].name, "nodejs-wheel-binaries");
        assert!(
            packages
                .iter()
                .all(|p| !p.sha256.is_empty() && p.sha256.iter().all(|h| h.len() == 64))
        );
        assert_eq!(b.install.as_ref().unwrap().version(), BASEDPYRIGHT_VERSION);
        assert!(
            matches!(&p.install, Some(InstallRecipe::Npm { version, .. }) if version == PYRIGHT_VERSION)
        );
        assert!(matches!(&r.install, Some(InstallRecipe::Pip { bin, .. }) if bin == "ruff"));
        // The project's own copies, in its virtualenv.
        assert!(
            b.project_bins
                .contains(&".venv/bin/basedpyright-langserver".to_owned())
        );
        assert!(r.project_bins.contains(&".venv/bin/ruff".to_owned()));
    }

    #[test]
    fn ruff_runs_only_where_the_project_uses_it() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        write(
            &top.join("plain/pyproject.toml"),
            "[project]\nname = \"p\"\n",
        );
        write(
            &top.join("linted/pyproject.toml"),
            "[project]\nname = \"l\"\n[tool.ruff.lint]\nselect = [\"E\"]\n",
        );
        write(&top.join("dotted/.ruff.toml"), "");
        let r = ruff();
        assert!(!r.runs_at(&top.join("plain"), top));
        assert!(r.runs_at(&top.join("linted"), top), "a nested table counts");
        assert!(r.runs_at(&top.join("dotted"), top));
    }

    #[test]
    fn roots_are_projects_and_outer_configs_win() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        // Two projects side by side: each its own root.
        write(
            &top.join("api/pyproject.toml"),
            "[project]\nname = \"api\"\n",
        );
        write(&top.join("api/src/api/app.py"), "");
        write(&top.join("legacy/setup.py"), "");
        write(&top.join("legacy/pkg/m.py"), "");
        write(&top.join("scripts/run.py"), "");
        // A uv workspace: its members share the root's environment.
        write(
            &top.join("mono/pyproject.toml"),
            "[tool.uv.workspace]\nmembers = [\"packages/*\"]\n",
        );
        write(
            &top.join("mono/packages/core/pyproject.toml"),
            "[project]\nname = \"core\"\n",
        );
        write(&top.join("mono/packages/core/core/x.py"), "");
        // A pyrightconfig.json above projects.
        write(&top.join("typed/pyrightconfig.json"), "{}");
        write(&top.join("typed/lib/setup.cfg"), "");
        write(&top.join("typed/lib/lib/y.py"), "");
        for def in [basedpyright(), pyright(), ruff()] {
            let root = |rel: &str| def.project_root(&top.join(rel), top);
            assert_eq!(root("api/src/api/app.py"), top.join("api"));
            assert_eq!(root("legacy/pkg/m.py"), top.join("legacy"));
            assert_eq!(root("scripts/run.py"), top);
            assert_eq!(root("mono/packages/core/core/x.py"), top.join("mono"));
            assert_eq!(root("typed/lib/lib/y.py"), top.join("typed"));
        }
    }

    #[test]
    fn the_projects_own_virtualenv_is_the_interpreter() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let none = PythonEnv::default();
        // Nothing: the server asks python on PATH.
        write(
            &top.join("app/pyproject.toml"),
            "[project]\nname = \"app\"\n",
        );
        assert_eq!(interpreter(&top.join("app"), &none), None);
        // VIRTUAL_ENV, when it is a virtualenv.
        let active = venv(&top.join("elsewhere/env"));
        let env = PythonEnv {
            virtual_env: Some(top.join("elsewhere/env")),
            poetry_venvs: None,
        };
        assert_eq!(interpreter(&top.join("app"), &env), Some(active));
        // The project's `venv`, then its `.venv`, win over it.
        let plain = venv(&top.join("app/venv"));
        assert_eq!(interpreter(&top.join("app"), &env), Some(plain));
        let dot = venv(&top.join("app/.venv"));
        assert_eq!(interpreter(&top.join("app"), &env), Some(dot.clone()));
        // A member of a repository finds the one at its top, but not past
        // the repository.
        write(&top.join("app/.git/HEAD"), "");
        write(&top.join("app/services/api/pyproject.toml"), "");
        assert_eq!(interpreter(&top.join("app/services/api"), &none), Some(dot));
        venv(&top.join(".venv"));
        std::fs::remove_dir_all(top.join("app/.venv")).unwrap();
        std::fs::remove_dir_all(top.join("app/venv")).unwrap();
        assert_eq!(interpreter(&top.join("app/services/api"), &none), None);
        // A folder named .venv that is not a virtualenv is not one.
        write(&top.join("app/.venv/README"), "");
        assert_eq!(interpreter(&top.join("app"), &none), None);
    }

    #[test]
    fn poetrys_own_virtualenv_is_found_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let project = top.join("My_Project");
        write(
            &project.join("pyproject.toml"),
            "[tool.poetry]\nname = \"My_Project.Name\"\nversion = \"0.1.0\"\n",
        );
        let venvs = top.join("virtualenvs");
        let prefix = poetry_env_prefix("My_Project.Name", &project);
        assert!(prefix.starts_with("my-project-name-"), "{prefix}");
        assert_eq!(prefix.len(), "my-project-name-".len() + 8);
        assert_eq!(poetry_venv(&project, &venvs), None);
        let older = venv(&venvs.join(format!("{prefix}-py3.9")));
        let newer = venv(&venvs.join(format!("{prefix}-py3.12")));
        venv(&venvs.join("other-AAAAAAAA-py3.13"));
        // The newest Python's, unless `poetry env use` chose another.
        assert_eq!(poetry_venv(&project, &venvs), Some(newer));
        write(
            &venvs.join("envs.toml"),
            &format!("[{prefix}]\nminor = \"3.9\"\npatch = \"3.9.18\"\n"),
        );
        assert_eq!(poetry_venv(&project, &venvs), Some(older));
        // Not a Poetry project: not looked for.
        write(
            &project.join("pyproject.toml"),
            "[project]\nname = \"My_Project.Name\"\n",
        );
        assert_eq!(poetry_venv(&project, &venvs), None);
    }

    #[test]
    fn poetrys_hash_is_poetrys() {
        // `base64.urlsafe_b64encode(hashlib.sha256(b"/home/u/proj").digest())[:8]`
        assert_eq!(
            poetry_env_prefix("proj", Path::new("/home/u/proj")),
            "proj-nAn4BVom"
        );
        assert_eq!(base64_url8(&[0xfb, 0xff, 0xbf, 0, 0, 0]), "-_-_AAAA");
    }

    #[test]
    fn standard_type_checking_and_the_interpreter_are_sent() {
        let b = basedpyright();
        let c = configured(
            &b,
            DEFAULT_TYPE_CHECKING,
            Some(Path::new("/w/.venv/bin/python")),
        );
        assert_eq!(
            c.section(Some("python.pythonPath")),
            json!("/w/.venv/bin/python")
        );
        assert_eq!(
            c.section(Some("basedpyright.analysis.typeCheckingMode")),
            json!("standard")
        );
        assert_eq!(c.section(Some("python.analysis")), Value::Null);
        assert_eq!(c.init_options, None);

        let p = pyright();
        let c = configured(&p, "strict", None);
        assert_eq!(c.section(Some("python.pythonPath")), Value::Null);
        assert_eq!(
            c.section(Some("python.analysis.typeCheckingMode")),
            json!("strict")
        );

        // Through the options: an unknown level is the default, and the
        // user's interpreter wins.
        let set: BTreeMap<String, Value> = [
            (TYPE_CHECKING.to_owned(), json!("recommended")),
            (PYTHON.to_owned(), json!("/opt/py/bin/python3")),
        ]
        .into();
        let cx = ConfigContext {
            root: Path::new("/nowhere"),
            data_dir: None,
            options: &set,
        };
        let c = b.configured(&cx);
        assert_eq!(
            c.section(Some("basedpyright.analysis.typeCheckingMode")),
            json!("recommended")
        );
        assert_eq!(
            c.section(Some("python.pythonPath")),
            json!("/opt/py/bin/python3")
        );
        let c = p.configured(&cx);
        assert_eq!(
            c.section(Some("python.analysis.typeCheckingMode")),
            json!(DEFAULT_TYPE_CHECKING),
            "pyright has no recommended level"
        );
        assert!(is_level(&b, "all") && !is_level(&p, "all"));
        let python = b.options.iter().find(|o| o.key == PYTHON).unwrap();
        assert!(python.user_only, "it picks a program");
    }
}
