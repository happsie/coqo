// SPDX-License-Identifier: Apache-2.0

//! Finding the runtimes servers need: Node and npm, Go, a Java runtime,
//! PHP, Python or uv (#452). What Coqo can't install (#687, #688) it says
//! is missing.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where to look: a `PATH` and a `JAVA_HOME` (the daemon's when `None`).
#[derive(Clone, Debug, Default)]
pub struct Env {
    /// `PATH`.
    pub path: Option<OsString>,
    /// `JAVA_HOME`.
    pub java_home: Option<OsString>,
}

impl Env {
    /// The daemon's own.
    pub fn from_process() -> Self {
        Self {
            path: std::env::var_os("PATH"),
            java_home: std::env::var_os("JAVA_HOME"),
        }
    }

    /// `name` on [`Env::path`].
    pub fn which(&self, name: &str) -> Option<PathBuf> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        which::which_in(name, self.path.as_ref(), cwd).ok()
    }
}

/// A runtime found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The program.
    pub program: PathBuf,
    /// Its major version, when it said.
    pub major: Option<u32>,
}

/// How long a version probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Run `program args` and return what it printed (stdout, then stderr).
fn output(program: &Path, args: &[&str], env: &Env) -> Option<String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(path) = &env.path {
        cmd.env("PATH", path);
    }
    // The Go that is there, not one it would fetch for a `go.mod` (#536).
    cmd.env("GOTOOLCHAIN", "local");
    let mut child = cmd.spawn().ok()?;
    let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Some(text)
}

/// The first run of ASCII digits in `text`, parsed (`v20.11.0` → 20).
fn first_number(text: &str) -> Option<u32> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let digits: String = text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Java's major version from `java -version`: `openjdk version "25.0.1"`
/// is 25, `java version "1.8.0_402"` is 8.
pub fn java_major(text: &str) -> Option<u32> {
    let line = text.lines().find(|l| l.contains("version"))?;
    let quoted = line.split('"').nth(1).unwrap_or(line);
    let mut parts = quoted.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.trim().parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

/// Find runtime `name` (`node`, `npm`, `go`, `java`, `php`) and its major
/// version. Blocking.
pub fn find(name: &str, env: &Env) -> Option<Found> {
    let program = match name {
        "java" => env
            .java_home
            .as_ref()
            .map(|h| Path::new(h).join("bin").join("java"))
            .filter(|p| p.is_file())
            .or_else(|| env.which("java"))?,
        // `python` is Python 2 on some systems; `python3` never is.
        "python" => env.which("python3").or_else(|| env.which("python"))?,
        _ => env.which(name)?,
    };
    let major = match name {
        "java" => output(&program, &["-version"], env).and_then(|t| java_major(&t)),
        // `go version go1.24.1 linux/amd64`
        "go" => output(&program, &["version"], env)
            .and_then(|t| coqo_lsp_client::registry::parse_go_version(&t))
            .map(|(major, _, _)| major),
        _ => output(&program, &["--version"], env).and_then(|t| first_number(&t)),
    };
    Some(Found { program, major })
}

/// The Go found, and its version when it said.
pub type GoFound = Option<(PathBuf, Option<(u32, u32, u32)>)>;

/// The Go on [`Env::path`] and its version (`go1.26.5` is `(1, 26, 5)`),
/// the toolchain itself and never one it would fetch. Blocking.
pub fn go_version(env: &Env) -> GoFound {
    let program = env.which("go")?;
    let version = output(&program, &["version"], env)
        .and_then(|t| coqo_lsp_client::registry::parse_go_version(&t));
    Some((program, version))
}

/// What `name` is called in messages.
fn label(name: &str) -> &str {
    match name {
        "node" => "Node.js",
        "npm" => "npm",
        "go" => "Go",
        "java" => "a Java runtime",
        "php" => "PHP",
        other => other,
    }
}

/// `None` when `name` (at least `min_major`) is there; else why not, for
/// people: "Java needs a Java runtime 25 or newer; found 21 at
/// /usr/bin/java. Set JAVA_HOME to one."
pub fn check(what: &str, name: &str, min_major: Option<u32>, env: &Env) -> Option<String> {
    if name == "python" {
        return check_python(what, min_major, env);
    }
    let hint = match name {
        "node" | "npm" => " Install Node.js (it comes with npm), then try again.",
        "go" => " Install Go from go.dev, then try again.",
        "java" => " Install one, or set JAVA_HOME to one, then try again.",
        "php" => " Install PHP, then try again.",
        _ => "",
    };
    let want = match min_major {
        Some(m) if name == "java" => format!("{} {m} or newer", label(name)),
        Some(m) if m > 1 => format!("{} {m} or newer", label(name)),
        _ => label(name).to_owned(),
    };
    match find(name, env) {
        None => Some(format!("{what} needs {want}; none was found.{hint}")),
        Some(found) => match (min_major, found.major) {
            (Some(min), Some(major)) if major < min => Some(format!(
                "{what} needs {want}; found {major} at {}.{hint}",
                found.program.display()
            )),
            _ => None,
        },
    }
}

/// What a Python server's install needs: the user's uv (it finds a Python,
/// or has one of its own), else a Python 3 whose `venv` module can make a
/// virtualenv with pip in it (`ensurepip`, which Debian and Ubuntu ship
/// apart, in `python3-venv`). `None` when it is there; else what to do.
fn check_python(what: &str, min_major: Option<u32>, env: &Env) -> Option<String> {
    if env.which("uv").is_some() {
        return None;
    }
    check_python_venv(what, min_major, env)
}

/// Whether a Python 3 whose `venv` module can make a virtualenv with pip
/// is on `PATH`: `None` when it is; else why not, for people.
pub fn check_python_venv(what: &str, min_major: Option<u32>, env: &Env) -> Option<String> {
    let min = min_major.unwrap_or(3);
    let hint = " Install uv (docs.astral.sh/uv), or Python 3 with its venv module, then try again.";
    let Some(found) = find("python", env) else {
        return Some(format!(
            "{what} needs uv, or Python {min} or newer; neither was found.{hint}"
        ));
    };
    if let Some(major) = found.major.filter(|m| *m < min) {
        return Some(format!(
            "{what} needs uv, or Python {min} or newer; found Python {major} at {}.{hint}",
            found.program.display()
        ));
    }
    let probe = ["-c", "import ensurepip, venv; print('venv-ok')"];
    if !output(&found.program, &probe, env).is_some_and(|t| t.contains("venv-ok")) {
        return Some(format!(
            "{what} needs uv, or Python's venv module with pip; {} has no ensurepip. Install uv \
             (docs.astral.sh/uv), or your system's python3-venv package, then try again.",
            found.program.display()
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_versions_parse() {
        assert_eq!(
            java_major("openjdk version \"25.0.1\" 2025-10-21\nOpenJDK Runtime"),
            Some(25)
        );
        assert_eq!(java_major("java version \"1.8.0_402\""), Some(8));
        assert_eq!(java_major("openjdk version \"21\" 2023-09-19"), Some(21));
        assert_eq!(java_major("nothing"), None);
    }

    #[test]
    fn numbers_parse() {
        assert_eq!(first_number("v20.11.0"), Some(20));
        assert_eq!(first_number("PHP 8.3.6 (cli)"), Some(8));
    }
}
