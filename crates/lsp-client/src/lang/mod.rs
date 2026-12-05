// SPDX-License-Identifier: Apache-2.0

//! Language integrations: one module per language, each building the
//! [`ServerDef`](crate::ServerDef)s of its servers (PLAN §7.1, §7.2).
//!
//! **Adding a language** (#81, #82, #448, #449 follow `rust`):
//!
//! 1. A module `lang::<language>` with `pub fn server() -> ServerDef` (or
//!    one function per server), called from
//!    [`Registry::builtin`](crate::Registry::builtin) in priority order.
//!    A language with **alternatives** (several servers that do the same
//!    job, one of which runs: `lang::php`) lists their ids in order in an
//!    `ALTERNATIVES` constant, returned by [`alternatives`]: under
//!    *Automatic* the first one installed runs, and with none installed the
//!    bolt offers to install the first one with a recipe. A server the user
//!    must pick to run (the IntelliJ server) is marked
//!    [`only_when_picked`](crate::ServerDef::only_when_picked), and goes
//!    after the default.
//! 2. Its **install recipe** ([`InstallRecipe`](crate::registry::InstallRecipe)),
//!    version pinned with its SHA-256, for #452's installer. Prefer the user's
//!    own copy: `commands` on `PATH`, then a `probe` (`rustup which`); list
//!    proxies that are not the server in `launchers`.
//! 3. **Project roots** the way the build tool finds them: root markers, or
//!    a `root_finder` when markers are not enough (a Cargo workspace is the
//!    nearest manifest with `[workspace]`, not the outermost `Cargo.toml`).
//! 4. **Options** (`lsp.<id>.<key>`, [`ServerOption`](crate::registry::ServerOption))
//!    the settings page shows, and a `configure` function that turns them
//!    and the project root into the server's `initializationOptions` and
//!    `workspace/configuration` answers. Options that pick a path or a
//!    program are user-only. A `launch` function
//!    ([`LaunchFn`](crate::registry::LaunchFn)) computes per-instance
//!    arguments (JDT LS's per-project `-data`) and may run the program
//!    differently (`java -jar`); a `ready_when` signal keeps an instance
//!    `Indexing` until the server says its project is loaded. A server the
//!    user brings under their own license (`lang::intellij`) has no recipe,
//!    `needs` instead, known install places (`locate`), a check that a
//!    program found is it (`accept`), and `notice`s in its own words.
//! 5. **Additions** (`companion_of`): servers that run alongside whichever
//!    of a bolt language's alternatives runs, without a switch (ESLint for
//!    TypeScript), and are installed with it. One a project must ask for (a
//!    linter with its own config) takes [`only_with`](crate::ServerDef::only_with)
//!    markers, a file or a TOML table (`ruff.toml`,
//!    `pyproject.toml#tool.ruff`): it runs only in a project root that has
//!    one, or under a folder that has one. `replies` answers their custom
//!    requests.
//! 6. A **formatter** the project brings, if the language has one the
//!    project pins (Prettier: `lang::web`), as an
//!    [`ExternalFormatter`](crate::registry::ExternalFormatter).
//! 7. **Tests:** unit tests of the root rule and `configure` here; a test of
//!    the real server against a fixture under `fixtures/` that skips when the
//!    server is not installed (`crates/lsp-client/tests/<language>.rs`, with
//!    the shared `tests/common`).
//!
//! Nothing here starts a server: the ⚡ bolt (#48) does, per language.

pub mod go;
pub mod intellij;
pub mod java;
pub mod jdk;
pub mod jvm;
pub mod kotlin;
pub mod php;
pub mod python;
pub mod rust;
pub mod tools;
pub mod web;

use std::path::Path;

/// Each language's alternatives, in order (ADR 0049), for
/// [`Registry::builtin`](crate::Registry::builtin). A language with one
/// server needs none.
pub fn alternatives() -> Vec<(&'static str, &'static [&'static str])> {
    vec![
        (java::LANGUAGE, java::ALTERNATIVES),
        (kotlin::LANGUAGE, kotlin::ALTERNATIVES),
        (php::LANGUAGE, php::ALTERNATIVES),
        (python::LANGUAGE, python::ALTERNATIVES),
    ]
}

/// The runtimes Coqo can install for servers and builds
/// ([`crate::runtimes`], ADR 0045): a language adds its own here.
pub fn runtime_recipes() -> Vec<crate::runtimes::RuntimeRecipe> {
    let mut out = Vec::new();
    out.extend(jdk::runtime_recipes());
    out.extend(tools::runtime_recipes());
    out
}

/// A stable 64-bit FNV-1a hash of `path`, for per-project folders under
/// Coqo's data folder.
pub(crate) fn path_hash(path: &Path) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.as_os_str().as_encoded_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// `<name>-<hash>`: a readable, collision-safe folder name for `root`.
pub(crate) fn project_folder(root: &Path) -> String {
    let name: String = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    format!("{name}-{:016x}", path_hash(root))
}
