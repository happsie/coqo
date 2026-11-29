// SPDX-License-Identifier: Apache-2.0

//! The user's `PATH`, for a daemon started from the desktop (issue #505).
//!
//! A desktop launcher (or macOS's launchd) hands its apps a minimal `PATH`
//! such as `/usr/local/bin:/usr/bin:/bin`, so `claude` in `~/.local/bin`,
//! an nvm `node`, `cargo`, `go` and the rest are not found. [`resolve`] asks
//! the user's login shell for its `PATH`, as other desktop editors do:
//!
//! - it runs `$SHELL -l -i -c '<marker> env -0 <marker>'` (the passwd entry's
//!   shell when `SHELL` is unset, else `/bin/sh`) with stdin null, stderr
//!   discarded, in its own process group, killed after [`TIMEOUT`];
//! - it reads only what is between the markers, so rc-file noise is ignored;
//! - it imports `PATH` and nothing else: no other variable leaves the shell;
//! - the shell's directories come first, then the daemon's own, without
//!   duplicates.
//!
//! When the shell fails or times out, the well-known user bin directories
//! that exist ([`well_known_dirs`]) go in front of the daemon's `PATH`
//! instead. Only directory names and the source are logged, never values
//! of other variables.

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long the login shell may take.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// Set to `0` to skip the login shell (the daemon's tests).
pub const SHELL_ENV_VAR: &str = "COQO_SHELL_ENV";

/// Where the resolved `PATH` came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The user's login shell.
    Shell,
    /// Well-known user bin directories, because the shell failed.
    Fallback,
}

impl Source {
    /// `shell` or `fallback`, for the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Fallback => "fallback",
        }
    }
}

/// A resolved `PATH`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The merged `PATH`.
    pub path: OsString,
    /// Where its first entries came from.
    pub source: Source,
    /// Why the shell was not used, for [`Source::Fallback`].
    pub reason: Option<String>,
}

impl Resolved {
    /// The directories of [`Self::path`].
    pub fn dirs(&self) -> Vec<PathBuf> {
        std::env::split_paths(&self.path).collect()
    }
}

/// What [`resolve`] works from.
#[derive(Clone, Debug)]
pub struct Options {
    /// The login shell; `None` skips it.
    pub shell: Option<PathBuf>,
    /// Arguments before `-l -i -c` (tests run a script with `/bin/sh`, so
    /// no freshly written file is executed).
    pub shell_args: Vec<OsString>,
    /// The user's home folder, for the fallback directories.
    pub home: Option<PathBuf>,
    /// The daemon's own `PATH`.
    pub inherited: OsString,
    /// How long the shell may take.
    pub timeout: Duration,
}

impl Options {
    /// This process's: `$SHELL` (or the passwd entry's, or `/bin/sh`),
    /// `$HOME`, `$PATH` and [`TIMEOUT`]. [`SHELL_ENV_VAR`]`=0` skips the
    /// shell.
    pub fn from_process() -> Self {
        let skip = std::env::var_os(SHELL_ENV_VAR).is_some_and(|v| v == "0");
        Self {
            shell: (!skip).then(login_shell),
            shell_args: Vec::new(),
            home: std::env::home_dir(),
            inherited: std::env::var_os("PATH").unwrap_or_default(),
            timeout: TIMEOUT,
        }
    }
}

/// The user's login shell: `$SHELL`, the passwd entry's, else `/bin/sh`.
pub fn login_shell() -> PathBuf {
    if let Some(shell) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) {
        return shell.into();
    }
    nix::unistd::User::from_uid(nix::unistd::getuid())
        .ok()
        .flatten()
        .map(|u| u.shell)
        .filter(|s| !s.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

/// The user's `PATH`: the login shell's, else the well-known directories,
/// in front of [`Options::inherited`]. Blocking, at most about
/// [`Options::timeout`].
pub fn resolve(options: &Options) -> Resolved {
    let shell = match &options.shell {
        Some(shell) => shell_path(
            shell,
            &options.shell_args,
            options.home.as_deref(),
            options.timeout,
        ),
        None => Err(format!("{SHELL_ENV_VAR}=0")),
    };
    match shell {
        Ok(path) => Resolved {
            path: merge([path.as_os_str(), options.inherited.as_os_str()]),
            source: Source::Shell,
            reason: None,
        },
        Err(reason) => {
            let extra = options
                .home
                .as_deref()
                .map(well_known_dirs)
                .unwrap_or_default()
                .into_iter()
                .filter(|d| d.is_dir());
            let extra = std::env::join_paths(extra).unwrap_or_default();
            Resolved {
                path: merge([extra.as_os_str(), options.inherited.as_os_str()]),
                source: Source::Fallback,
                reason: Some(reason),
            }
        }
    }
}

/// The user bin directories tried when the shell fails, whether or not
/// they exist: `~/.local/bin`, `~/.cargo/bin`, `~/go/bin`, the newest
/// `~/.nvm/versions/node/*/bin`, `~/.volta/bin`, then Homebrew's
/// `/opt/homebrew/bin` (Apple silicon) and `/usr/local/bin`.
pub fn well_known_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        home.join(".local/bin"),
        home.join(".cargo/bin"),
        home.join("go/bin"),
    ];
    dirs.extend(newest_nvm_node(home));
    dirs.extend([
        home.join(".volta/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs
}

/// `~/.nvm/versions/node/<newest>/bin`.
fn newest_nvm_node(home: &Path) -> Option<PathBuf> {
    let versions = home.join(".nvm/versions/node");
    std::fs::read_dir(versions)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let mut parts = name.strip_prefix('v')?.splitn(3, '.');
            let mut next = || parts.next()?.parse::<u32>().ok();
            let version = (next()?, next().unwrap_or(0), next().unwrap_or(0));
            Some((version, e.path().join("bin")))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, bin)| bin)
}

/// `paths` joined in order: absolute directories only, each once.
pub fn merge<'a>(paths: impl IntoIterator<Item = &'a OsStr>) -> OsString {
    let mut seen = Vec::<PathBuf>::new();
    for path in paths {
        for dir in std::env::split_paths(path) {
            if dir.is_absolute() && !seen.contains(&dir) {
                seen.push(dir);
            }
        }
    }
    std::env::join_paths(seen).unwrap_or_default()
}

/// The `PATH` that `shell` prints as a login, interactive shell.
fn shell_path(
    shell: &Path,
    args: &[OsString],
    home: Option<&Path>,
    timeout: Duration,
) -> Result<OsString, String> {
    let nonce = format!(
        "{}{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
    );
    let (start, end) = (
        format!("__COQO_ENV_{nonce}_START__"),
        format!("__COQO_ENV_{nonce}_END__"),
    );
    let env = if Path::new("/usr/bin/env").is_file() {
        "/usr/bin/env"
    } else {
        "env"
    };
    let script = format!("printf '%s' '{start}'; {env} -0; printf '%s' '{end}'");
    let mut cmd = Command::new(shell);
    cmd.args(args)
        .args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    if let Some(home) = home.filter(|h| h.is_dir()) {
        cmd.current_dir(home);
    }
    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", shell.display()))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("coqo-shell-env".into())
        .spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.read_to_end(&mut out);
            let _ = tx.send(out);
        })
        .map_err(|e| format!("cannot read the shell: {e}"))?;
    let kill = |child: &mut std::process::Child| {
        if let Ok(pid) = i32::try_from(child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let out = match rx.recv_timeout(timeout) {
        Ok(out) => out,
        Err(_) => {
            kill(&mut child);
            return Err(format!("{} timed out after {timeout:?}", shell.display()));
        }
    };
    // stdout is closed; the shell is exiting. Reap it, within the time left.
    let deadline = started + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                kill(&mut child);
                break;
            }
        }
    }
    parse_path(&out, start.as_bytes(), end.as_bytes())
        .ok_or_else(|| format!("{} printed no PATH", shell.display()))
}

/// `PATH` from `env -0` output between `start` and `end`; nothing else is
/// read.
pub fn parse_path(out: &[u8], start: &[u8], end: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStrExt as _;
    let from = find(out, start)? + start.len();
    let body = &out[from..];
    let to = rfind(body, end)?;
    body[..to]
        .split(|b| *b == 0)
        .find_map(|entry| entry.strip_prefix(b"PATH="))
        .filter(|p| !p.is_empty())
        .map(|p| OsStr::from_bytes(p).to_owned())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn write_exe(path: &Path, body: &str) {
        // Never executed: only found on a PATH, or read by /bin/sh.
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A temp home with `~/.local/bin/claude` and `node`.
    fn home() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        for tool in ["claude", "node"] {
            write_exe(&home.join(".local/bin").join(tool), "#!/bin/sh\n");
        }
        (dir, home)
    }

    /// Options running `script` as the login shell, through `/bin/sh` so
    /// the freshly written file is never executed (ETXTBSY when another
    /// test forks while it is open).
    fn options(script: Option<PathBuf>, home: &Path) -> Options {
        Options {
            shell: script.is_some().then(|| PathBuf::from("/bin/sh")),
            shell_args: script.into_iter().map(PathBuf::into_os_string).collect(),
            home: Some(home.to_path_buf()),
            inherited: "/usr/local/bin:/usr/bin:/bin".into(),
            timeout: TIMEOUT,
        }
    }

    fn which(resolved: &Resolved, name: &str) -> Option<PathBuf> {
        resolved
            .dirs()
            .into_iter()
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    }

    /// A noisy login shell: rc output around the command, a secret
    /// exported, `$4` (the `-c` script) run by `/bin/sh`.
    fn noisy_shell(home: &Path) -> PathBuf {
        let shell = home.join("fake-shell");
        write_exe(
            &shell,
            &format!(
                "#!/bin/sh\n\
                 echo 'welcome to the noisy rc'\n\
                 printf 'PATH=/not/this\\0'\n\
                 export PATH=\"{}/.local/bin:/usr/bin:/bin\"\n\
                 export SECRET_TOKEN=hunter2\n\
                 /bin/sh -c \"$4\"\n\
                 echo 'bye'\n",
                home.display()
            ),
        );
        shell
    }

    #[test]
    fn the_login_shells_path_finds_claude_and_node_in_local_bin() {
        let (_dir, home) = home();
        let shell = noisy_shell(&home);
        let resolved = resolve(&options(Some(shell), &home));
        assert_eq!(resolved.source, Source::Shell, "{:?}", resolved.reason);
        let bin = home.join(".local/bin");
        assert_eq!(resolved.dirs()[0], bin);
        assert_eq!(which(&resolved, "claude"), Some(bin.join("claude")));
        assert_eq!(which(&resolved, "node"), Some(bin.join("node")));
        // Shell first, then the daemon's, each once.
        assert_eq!(
            resolved.dirs(),
            [
                bin,
                "/usr/bin".into(),
                "/bin".into(),
                "/usr/local/bin".into()
            ]
        );
        // Only PATH was read: the noise and the secret are not in it.
        let path = resolved.path.to_string_lossy();
        assert!(!path.contains("not/this") && !path.contains("hunter2"));
    }

    #[test]
    fn a_hanging_shell_times_out_and_falls_back_to_local_bin() {
        let (_dir, home) = home();
        let shell = home.join("hanging-shell");
        write_exe(&shell, "#!/bin/sh\necho junk\nexec sleep 60\n");
        let mut opts = options(Some(shell), &home);
        opts.timeout = Duration::from_millis(300);
        let started = Instant::now();
        let resolved = resolve(&opts);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(resolved.source, Source::Fallback);
        assert!(resolved.reason.as_deref().unwrap().contains("timed out"));
        assert_eq!(
            which(&resolved, "claude"),
            Some(home.join(".local/bin/claude"))
        );
        assert_eq!(which(&resolved, "node"), Some(home.join(".local/bin/node")));
    }

    #[test]
    fn a_broken_shell_falls_back_to_the_well_known_dirs_that_exist() {
        let (_dir, home) = home();
        for v in ["v20.11.1", "v24.2.0", "v9.0.0"] {
            std::fs::create_dir_all(home.join(".nvm/versions/node").join(v).join("bin")).unwrap();
        }
        let resolved = resolve(&options(Some(home.join("no-such-shell")), &home));
        assert_eq!(resolved.source, Source::Fallback);
        let dirs = resolved.dirs();
        assert_eq!(dirs[0], home.join(".local/bin"));
        assert_eq!(dirs[1], home.join(".nvm/versions/node/v24.2.0/bin"));
        assert!(
            !dirs.contains(&home.join(".cargo/bin")),
            "missing dirs are left out"
        );
        assert!(dirs.ends_with(&["/usr/bin".into(), "/bin".into()]));
    }

    #[test]
    fn only_path_is_read_between_the_markers() {
        let out =
            b"PATH=/before\0noise __S__SECRET_TOKEN=x\0PATH=/a:/b\0HOME=/h\0__E__ PATH=/after\0";
        assert_eq!(
            parse_path(out, b"__S__", b"__E__"),
            Some(OsString::from("/a:/b"))
        );
        assert_eq!(parse_path(b"PATH=/a\0", b"__S__", b"__E__"), None);
        assert_eq!(parse_path(b"__S__HOME=/h\0__E__", b"__S__", b"__E__"), None);
    }

    #[test]
    fn the_macos_and_homebrew_dirs_are_in_the_fallback_list() {
        let dirs = well_known_dirs(Path::new("/Users/u"));
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/Users/u/.local/bin"] {
            assert!(dirs.contains(&PathBuf::from(d)), "{d}");
        }
    }

    #[test]
    fn skipping_the_shell_still_adds_the_fallback() {
        let (_dir, home) = home();
        let resolved = resolve(&options(None, &home));
        assert_eq!(resolved.source, Source::Fallback);
        assert_eq!(resolved.dirs()[0], home.join(".local/bin"));
    }
}
