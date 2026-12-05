// SPDX-License-Identifier: Apache-2.0

//! The store against local bare repositories made in the test (`file://`,
//! no network): installs at a branch, a tag and a commit, a folder of the
//! repository, the read-only export equal to the commit's tree, manifests
//! missing or invalid at the commit, and the extractor's refusals on
//! synthetic tar streams.

use std::collections::BTreeMap;

use coqo_git::testing::{Fixture, bare};
use tempfile::TempDir;

use super::*;

const MANIFEST: &str = r#"
api = 1
id = "acme.deploys"
name = "Deploys"
version = "0.3.0"
run = ["node", "main.js"]

[permissions]
coqo = ["workspace.read"]
"#;

struct Env {
    tmp: TempDir,
    work: Fixture,
    remote: PathBuf,
    store: Store,
}

impl Env {
    /// A repository with a mod at its root (and one in `mods/second`),
    /// pushed to a bare remote.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let work = Fixture::init(&tmp.path().join("work"));
        let remote = bare(&tmp.path().join("remote.git"));
        work.write("coqo-mod.toml", MANIFEST);
        work.write("main.js", "console.log('v1');\n");
        work.write("lib/util.js", "export const x = 1;\n");
        work.write("bin/run.sh", "#!/bin/sh\necho hi\n");
        work.write(
            "mods/second/coqo-mod.toml",
            &MANIFEST.replace("acme.deploys", "acme.second"),
        );
        work.write("mods/second/main.js", "// second\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let run = work.path().join("bin/run.sh");
            fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
        }
        work.git(&["add", "-A"]);
        work.git(&["update-index", "--chmod=+x", "bin/run.sh"]);
        work.git(&["commit", "-q", "-m", "first version"]);
        work.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        work.git(&["push", "-q", "origin", "main"]);
        let store = Store::new(&tmp.path().join("data"), GitOptions::default());
        Self {
            tmp,
            work,
            remote,
            store,
        }
    }

    fn url(&self) -> String {
        format!("file://{}", self.remote.display())
    }

    fn spec(&self, reference: Option<&str>, subdir: Option<&str>) -> GitSpec {
        GitSpec {
            url: self.url(),
            reference: reference.map(str::to_owned),
            subdir: subdir.map(str::to_owned),
        }
    }

    fn head(&self) -> String {
        self.work.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn push(&self, args: &[&str]) {
        let mut all = vec!["push", "-q", "origin"];
        all.extend_from_slice(args);
        self.work.git(&all);
    }

    fn data(&self) -> PathBuf {
        self.tmp.path().join("data")
    }
}

/// Every file under `dir`: relative path → (bytes, executable).
fn files(dir: &Path) -> BTreeMap<String, (Vec<u8>, bool)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (Vec<u8>, bool)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(rel, (fs::read(&path).unwrap(), executable(&meta)));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// The commit's tree as `git` has it: relative path → (bytes, executable).
fn tree_of(work: &Fixture, commit: &str, subdir: &str) -> BTreeMap<String, (Vec<u8>, bool)> {
    let listing = work.git(&["ls-tree", "-r", &format!("{commit}:{subdir}")]);
    listing
        .lines()
        .map(|line| {
            let (meta, path) = line.split_once('\t').unwrap();
            let mut parts = meta.split_whitespace();
            let mode = parts.next().unwrap();
            let oid = parts.nth(1).unwrap();
            let bytes = work.git(&["cat-file", "blob", oid]).into_bytes();
            (path.to_owned(), (bytes, mode == "100755"))
        })
        .collect()
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}

/// Nothing under `dir` can be written.
#[cfg(unix)]
fn assert_read_only(dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o222, 0, "{} is writable", dir.display());
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_read_only(&path);
        } else {
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o222, 0, "{} is writable", path.display());
        }
    }
}

#[test]
fn the_default_branch_is_installed_and_equals_the_commits_tree() {
    let env = Env::new();
    let resolved = env.store.resolve(&env.spec(None, None), None).unwrap();
    assert_eq!(resolved.track, "main");
    assert_eq!(resolved.commit, env.head());
    assert_eq!(resolved.subject, "first version");
    assert!(
        resolved.committed_at.ends_with('Z'),
        "{}",
        resolved.committed_at
    );
    assert_eq!(resolved.subdir, None);
    let m = resolved
        .checked
        .manifest
        .as_ref()
        .expect("a valid manifest");
    assert_eq!(m.id, "acme.deploys");
    assert!(
        !env.store.mod_root("acme.deploys").exists(),
        "resolving extracts nothing"
    );

    let dir = env.store.export("acme.deploys", &resolved).unwrap();
    assert_eq!(
        dir,
        env.data().join("mods/store/acme.deploys").join(env.head())
    );
    let got = files(&dir);
    assert_eq!(got, tree_of(&env.work, &env.head(), ""));
    assert!(got["bin/run.sh"].1, "the executable bit is kept");
    assert!(!got["main.js"].1);
    #[cfg(unix)]
    assert_read_only(&dir);
    // No staging folder is left behind.
    let left: Vec<_> = fs::read_dir(env.store.mod_root("acme.deploys"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, [std::ffi::OsString::from(env.head())]);
    // The bare clone sits under repos/ and knows the default branch.
    let clone = env.store.repo_dir(&env.url());
    assert!(clone.starts_with(env.data().join("mods/repos/local")));
    assert!(clone.join("HEAD").is_file());

    // Exporting it again replaces the folder with a new export.
    assert_eq!(env.store.export("acme.deploys", &resolved).unwrap(), dir);

    // Removing deletes the read-only folders.
    env.store.remove_mod("acme.deploys").unwrap();
    assert!(!env.store.mod_root("acme.deploys").exists());
    env.store.remove_repo(&env.url()).unwrap();
    assert!(!clone.exists());
}

#[test]
fn a_branch_a_tag_and_a_commit_resolve_to_their_commits() {
    let env = Env::new();
    let first = env.head();
    env.work.git(&["tag", "-a", "v1.0.0", "-m", "v1"]);
    env.work.git(&["switch", "-q", "-c", "next"]);
    env.work.write("main.js", "console.log('next');\n");
    let next = env.work.commit_all("on next");
    env.push(&["next", "v1.0.0"]);
    env.work.git(&["switch", "-q", "main"]);
    env.work.write("main.js", "console.log('v2');\n");
    let main = env.work.commit_all("v2 on main");
    env.push(&["main"]);

    let branch = env
        .store
        .resolve(&env.spec(Some("next"), None), None)
        .unwrap();
    assert_eq!(
        (branch.track.as_str(), branch.commit.as_str()),
        ("next", next.as_str())
    );

    // An annotated tag resolves to the commit it points at.
    let tag = env
        .store
        .resolve(&env.spec(Some("v1.0.0"), None), None)
        .unwrap();
    assert_eq!(
        (tag.track.as_str(), tag.commit.as_str()),
        ("v1.0.0", first.as_str())
    );

    // A commit (short or full) is pinned; it tracks the default branch.
    for given in [&first[..10], first.as_str()] {
        let commit = env
            .store
            .resolve(&env.spec(Some(given), None), None)
            .unwrap();
        assert_eq!(commit.track, "main");
        assert_eq!(commit.commit, first);
    }

    // The default branch moved on.
    let head = env.store.resolve(&env.spec(None, None), None).unwrap();
    assert_eq!(head.commit, main);

    // A pin installs the commit the user saw, even after the ref moved.
    let pinned = env
        .store
        .resolve(&env.spec(None, None), Some(&first))
        .unwrap();
    assert_eq!(
        (pinned.track.as_str(), pinned.commit.as_str()),
        ("main", first.as_str())
    );
    let dir = env.store.export("acme.deploys", &pinned).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("main.js")).unwrap(),
        "console.log('v1');\n"
    );

    // A name that is neither.
    let err = env
        .store
        .resolve(&env.spec(Some("nope"), None), None)
        .unwrap_err();
    assert!(
        matches!(&err, StoreError::Invalid(m) if m.contains("no branch or tag `nope`")),
        "{err:?}"
    );
    let err = env
        .store
        .resolve(
            &env.spec(Some("0123456789abcdef0123456789abcdef01234567"), None),
            None,
        )
        .unwrap_err();
    assert!(
        matches!(&err, StoreError::Invalid(m) if m.contains("no commit")),
        "{err:?}"
    );
}

#[test]
fn a_commit_only_in_a_fork_is_refused() {
    // #1024: the upstream URL serves a fork's commit by its id, as GitHub
    // does, but no branch or tag of the repository contains it.
    let env = Env::new();
    let fork = coqo_git::testing::fork_only_commit(
        &env.work,
        &env.remote,
        &env.tmp.path().join("fork.git"),
        "main.js",
        "console.log('not the author');\n",
    );
    let refused = |r: Result<Resolved, StoreError>| match r {
        Err(StoreError::Invalid(m)) => {
            assert!(
                m.contains("no branch or tag") && m.contains(&fork[..7]),
                "{m}"
            );
        }
        other => panic!("a fork's commit was accepted: {other:?}"),
    };
    // Given as the ref (`acme/tool@<sha>`), full and then short (it is in
    // the clone by now), and as the pin an install or an update sends.
    refused(env.store.resolve(&env.spec(Some(&fork), None), None));
    refused(env.store.resolve(&env.spec(Some(&fork[..10]), None), None));
    refused(env.store.resolve(&env.spec(None, None), Some(&fork)));
    assert!(
        !env.store.mod_root("acme.deploys").exists(),
        "nothing is stored"
    );

    // A commit of the repository on a branch that isn't the one tracked
    // is still installed by its id.
    env.work.git(&["switch", "-q", "-c", "release"]);
    env.work.write("main.js", "console.log('release');\n");
    let release = env.work.commit_all("on release");
    env.push(&["release"]);
    env.work.git(&["switch", "-q", "main"]);
    let pinned = env
        .store
        .resolve(&env.spec(None, None), Some(&release))
        .unwrap();
    assert_eq!(
        (pinned.track.as_str(), pinned.commit.as_str()),
        ("main", release.as_str())
    );
}

#[test]
fn a_tampered_or_left_over_store_folder_is_exported_again() {
    // #1024: a folder already at the commit's place is never trusted.
    let env = Env::new();
    let resolved = env.store.resolve(&env.spec(None, None), None).unwrap();
    let want = tree_of(&env.work, &env.head(), "");
    let dir = env.store.export("acme.deploys", &resolved).unwrap();

    // Changed after the export.
    make_writable(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir.join("main.js"), fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::write(dir.join("main.js"), "console.log('tampered');\n").unwrap();
    fs::write(dir.join("extra.js"), "// added\n").unwrap();
    assert_eq!(env.store.export("acme.deploys", &resolved).unwrap(), dir);
    assert_eq!(files(&dir), want);
    #[cfg(unix)]
    assert_read_only(&dir);

    // Made before any export, by anything that can write the store.
    env.store.remove_mod("acme.deploys").unwrap();
    let planted = env.store.mod_dir("acme.deploys", &resolved.commit);
    fs::create_dir_all(&planted).unwrap();
    fs::write(planted.join("main.js"), "console.log('planted');\n").unwrap();
    fs::write(planted.join("coqo-mod.toml"), MANIFEST).unwrap();
    assert_eq!(
        env.store.export("acme.deploys", &resolved).unwrap(),
        planted
    );
    assert_eq!(files(&planted), want);

    // A link in its place is replaced, not followed.
    #[cfg(unix)]
    {
        env.store.remove_mod("acme.deploys").unwrap();
        let elsewhere = env.tmp.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("main.js"), "console.log('elsewhere');\n").unwrap();
        fs::create_dir_all(env.store.mod_root("acme.deploys")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &planted).unwrap();
        env.store.export("acme.deploys", &resolved).unwrap();
        assert!(!fs::symlink_metadata(&planted).unwrap().is_symlink());
        assert_eq!(files(&planted), want);
        assert_eq!(
            fs::read_to_string(elsewhere.join("main.js")).unwrap(),
            "console.log('elsewhere');\n",
            "the link's target is left alone"
        );
    }
    // Nothing but the folder, named by the full commit, is left behind.
    let left: Vec<_> = fs::read_dir(env.store.mod_root("acme.deploys"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, [std::ffi::OsString::from(env.head())]);
}

#[test]
fn a_folder_of_the_repository_is_its_own_mod() {
    let env = Env::new();
    let resolved = env
        .store
        .resolve(&env.spec(None, Some("/mods/second/")), None)
        .unwrap();
    assert_eq!(resolved.subdir.as_deref(), Some("mods/second"));
    assert_eq!(
        resolved.checked.manifest.as_ref().unwrap().id,
        "acme.second"
    );
    let dir = env.store.export("acme.second", &resolved).unwrap();
    assert_eq!(files(&dir), tree_of(&env.work, &env.head(), "mods/second"));
    assert!(dir.join("coqo-mod.toml").is_file() && !dir.join("lib").exists());

    let missing = env
        .store
        .resolve(&env.spec(None, Some("mods/none")), None)
        .unwrap();
    assert!(missing.checked.manifest.is_none());
    assert!(
        missing.checked.problems[0]
            .message
            .contains("no folder `mods/none`")
    );
}

#[test]
fn a_missing_or_invalid_manifest_is_reported_and_nothing_is_stored() {
    let env = Env::new();
    // No manifest in this folder.
    let none = env
        .store
        .resolve(&env.spec(None, Some("lib")), None)
        .unwrap();
    assert!(none.checked.manifest.is_none());
    assert!(
        none.checked.problems[0]
            .message
            .contains("There is no coqo-mod.toml in `lib`"),
        "{:?}",
        none.checked.problems
    );
    // An invalid one at the commit.
    env.work
        .write("coqo-mod.toml", "api = 1\nid = \"Bad Id\"\n");
    env.work.commit_all("break the manifest");
    env.push(&["main"]);
    let bad = env.store.resolve(&env.spec(None, None), None).unwrap();
    assert!(bad.checked.manifest.is_none());
    assert!(bad.checked.has_errors());
    assert!(
        !env.data().join("mods").join(STORE_DIR).exists(),
        "nothing is stored"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_in_the_mod_is_reported_and_refused() {
    let env = Env::new();
    std::os::unix::fs::symlink("/etc/passwd", env.work.path().join("passwd")).unwrap();
    env.work.commit_all("add a link");
    env.push(&["main"]);
    let resolved = env.store.resolve(&env.spec(None, None), None).unwrap();
    assert!(resolved.checked.manifest.is_none(), "it can't be installed");
    assert!(
        resolved
            .checked
            .problems
            .iter()
            .any(|p| p.is_error() && p.message.contains("`passwd` is a symlink")),
        "{:?}",
        resolved.checked.problems
    );
    // The export itself refuses it too, and leaves nothing.
    let err = env.store.export("acme.deploys", &resolved).unwrap_err();
    assert!(
        matches!(&err, StoreError::Unsafe(m) if m.contains("a symlink")),
        "{err:?}"
    );
    let root = env.store.mod_root("acme.deploys");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "no folder is left");
}

#[test]
fn the_caps_are_checked_before_consent() {
    let env = Env::new();
    let store = Store::new(&env.data(), GitOptions::default()).with_limits(Limits {
        max_bytes: 40,
        max_files: 3,
    });
    let resolved = store.resolve(&env.spec(None, None), None).unwrap();
    assert!(resolved.checked.manifest.is_none());
    let messages: Vec<_> = resolved
        .checked
        .errors()
        .map(|p| p.message.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("files; a mod may have 3")),
        "{messages:?}"
    );
    assert!(messages.iter().any(|m| m.contains("MiB")), "{messages:?}");
}

#[test]
fn bad_sources_are_refused_before_git_runs() {
    let env = Env::new();
    for url in ["ext::sh -c touch% /tmp/pwned", "fd::17", "-uhelp", ""] {
        let spec = GitSpec {
            url: url.into(),
            reference: None,
            subdir: None,
        };
        assert!(
            matches!(env.store.resolve(&spec, None), Err(StoreError::Invalid(_))),
            "{url}"
        );
    }
    for reference in ["-x", "a..b", "a b", "refs/../x", "x.lock", "@{1}"] {
        assert!(
            matches!(
                env.store.resolve(&env.spec(Some(reference), None), None),
                Err(StoreError::Invalid(_))
            ),
            "{reference}"
        );
    }
    for subdir in ["..", "a/../b", "./x", ".git", "a\\b", "-x"] {
        assert!(
            matches!(
                env.store.resolve(&env.spec(None, Some(subdir)), None),
                Err(StoreError::Invalid(_))
            ),
            "{subdir}"
        );
    }
    assert!(!env.data().join("mods").exists(), "no clone was made");
}

#[test]
fn credentials_are_refused_and_never_reach_an_error() {
    let env = Env::new();
    // A sign-in in the URL would be written to the lock: refused, redacted.
    for url in [
        "https://me:s3cret-token@github.com/acme/m.git",
        "https://s3cret-token@github.com/acme/m.git",
        "ssh://me:s3cret-token@example.com/acme/m.git",
    ] {
        let spec = GitSpec {
            url: url.into(),
            reference: None,
            subdir: None,
        };
        let err = env.store.resolve(&spec, None).unwrap_err();
        assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
        assert!(!err.to_string().contains("s3cret"), "{err}");
    }
    assert!(!env.data().join("mods").exists(), "no clone was made");
    // A user name alone is fine for ssh; git's own failure is redacted
    // (nothing listens on port 1 of the loopback, or there is no network).
    let spec = GitSpec {
        url: "ssh://git@127.0.0.1:1/acme/m.git".into(),
        reference: None,
        subdir: None,
    };
    let err = env.store.resolve(&spec, None).unwrap_err();
    assert!(matches!(err, StoreError::Fetch(_)), "{err:?}");
}

#[test]
fn clones_are_named_by_their_remote() {
    let store = Store::new(Path::new("/data"), GitOptions::default());
    let repos = Path::new("/data/mods/repos");
    for url in [
        "https://github.com/Acme/Coqo-Deploys.git",
        "git@github.com:acme/coqo-deploys",
        "ssh://git@github.com/acme/coqo-deploys.git",
    ] {
        assert_eq!(
            store.repo_dir(url),
            repos.join("github.com/acme/coqo-deploys.git")
        );
    }
    assert_eq!(
        store.repo_dir("https://gitlab.com/group/sub/app.git"),
        repos.join("gitlab.com/group/sub/app.git")
    );
    // Local paths and anything that isn't a plain name are hashed.
    for url in [
        "file:///srv/m.git",
        "/srv/m.git",
        "https://evil.example/../../x/y",
    ] {
        let dir = store.repo_dir(url);
        assert_eq!(dir.parent().unwrap(), repos.join("local"), "{url}");
        assert!(!dir.to_string_lossy().contains(".."), "{url}");
    }
    assert_ne!(store.repo_dir("/srv/a.git"), store.repo_dir("/srv/b.git"));
}

#[test]
fn pruning_keeps_the_pins_named_and_counting_follows_the_history() {
    let env = Env::new();
    let first = env.head();
    let export = |commit: &str| {
        let r = env
            .store
            .resolve(&env.spec(None, None), Some(commit))
            .unwrap();
        env.store.export("acme.deploys", &r).unwrap()
    };
    let one = export(&first);
    env.work.write("main.js", "console.log('v2');\n");
    let second = env.work.commit_all("v2");
    env.work.write("README.md", "outside the folder\n");
    let third = env.work.commit_all("docs");
    env.push(&["main"]);
    let two = export(&second);
    let three = export(&third);
    // A staging folder an export left behind goes too.
    let staging = env.store.mod_root("acme.deploys").join(".staging-x");
    fs::create_dir_all(&staging).unwrap();

    assert_eq!(
        env.store
            .prune_mod("acme.deploys", &[&third, &second])
            .unwrap(),
        2
    );
    assert!(!one.exists() && !staging.exists());
    assert!(two.is_dir() && three.is_dir());
    assert_read_only(&three);
    assert_eq!(env.store.prune_mod("acme.other", &[]).unwrap(), 0);

    let url = env.url();
    let count = |from: &str, to: &str, subdir: Option<&str>| {
        env.store.commits_between(&url, from, to, subdir).unwrap()
    };
    assert_eq!(count(&first, &third, None), Some(2));
    assert_eq!(count(&first, &third, Some("mods/second")), Some(0));
    assert_eq!(count(&third, &third, None), Some(0));
    assert_eq!(count(&third, &first, None), None, "a step back");
    let (date, subject) = env.store.describe(&url, &second).unwrap();
    assert!(date.ends_with('Z'), "{date}");
    assert_eq!(subject, "v2");
}

// ---- the extractor on synthetic tar streams ------------------------------------------

/// A tar stream of `entries`: (raw path, kind, data, mode). Paths are
/// written as given, so `..` and absolute ones can be made.
fn tar_of(entries: &[(&str, tar::EntryType, &[u8], u32)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, kind, data, mode) in entries {
        let mut header = tar::Header::new_ustar();
        let name = &mut header.as_old_mut().name;
        name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_entry_type(*kind);
        header.set_mode(*mode);
        header.set_size(data.len() as u64);
        if matches!(kind, tar::EntryType::Symlink | tar::EntryType::Link) {
            header.set_link_name("target").unwrap();
        }
        header.set_cksum();
        builder.append(&header, *data).unwrap();
    }
    builder.into_inner().unwrap()
}

fn unpack(stream: &[u8], limits: Limits) -> (TempDir, Result<Extracted, StoreError>) {
    let dir = tempfile::tempdir().unwrap();
    let result = extract(&mut &stream[..], dir.path(), limits);
    (dir, result)
}

use tar::EntryType as T;

#[test]
fn the_extractor_unpacks_files_and_folders() {
    let stream = tar_of(&[
        (
            "pax_global_header",
            T::XGlobalHeader,
            b"19 comment=0123456\n",
            0o666,
        ),
        ("a/", T::Directory, b"", 0o775),
        ("a/b.txt", T::Regular, b"hello", 0o664),
        ("run", T::Regular, b"#!/bin/sh\n", 0o775),
        ("./c.txt", T::Regular, b"c", 0o600),
    ]);
    let (dir, result) = unpack(&stream, Limits::default());
    assert_eq!(
        result.unwrap(),
        Extracted {
            files: 3,
            bytes: 16
        }
    );
    let got = files(dir.path());
    assert_eq!(got["a/b.txt"], (b"hello".to_vec(), false));
    assert_eq!(got["c.txt"].0, b"c");
    #[cfg(unix)]
    assert!(got["run"].1);
    assert!(!dir.path().join("pax_global_header").exists());
}

#[test]
fn the_extractor_refuses_what_could_escape_or_surprise() {
    let cases: &[(&str, Vec<u8>, &str)] = &[
        (
            "a symlink",
            tar_of(&[("link", T::Symlink, b"", 0o777)]),
            "a symlink",
        ),
        (
            "a hard link",
            tar_of(&[("link", T::Link, b"", 0o644)]),
            "a hard link",
        ),
        (
            "a device",
            tar_of(&[("dev", T::Char, b"", 0o644)]),
            "a device",
        ),
        ("a pipe", tar_of(&[("fifo", T::Fifo, b"", 0o644)]), "a pipe"),
        (
            "`..`",
            tar_of(&[("../evil", T::Regular, b"x", 0o644)]),
            "outside",
        ),
        (
            "nested `..`",
            tar_of(&[("a/../../evil", T::Regular, b"x", 0o644)]),
            "outside",
        ),
        (
            "an absolute path",
            tar_of(&[("/tmp/evil", T::Regular, b"x", 0o644)]),
            "outside",
        ),
        (
            "a file twice",
            tar_of(&[
                ("a", T::Regular, b"1", 0o644),
                ("a", T::Regular, b"2", 0o644),
            ]),
            "twice",
        ),
    ];
    for (what, stream, says) in cases {
        let (dir, result) = unpack(stream, Limits::default());
        let err = result.expect_err(what);
        assert!(
            matches!(&err, StoreError::Unsafe(m) if m.contains(says)),
            "{what}: {err:?}"
        );
        assert!(
            !dir.path().parent().unwrap().join("evil").exists(),
            "{what}"
        );
    }
}

#[test]
fn the_extractor_enforces_the_size_and_file_caps() {
    let limits = Limits {
        max_bytes: 10,
        max_files: 2,
    };
    // Over the size: one file, then two that add up.
    for stream in [
        tar_of(&[("big", T::Regular, &[7u8; 11], 0o644)]),
        tar_of(&[
            ("a", T::Regular, &[1u8; 6], 0o644),
            ("b", T::Regular, &[2u8; 6], 0o644),
        ]),
    ] {
        let (_dir, result) = unpack(&stream, limits);
        assert!(matches!(result, Err(StoreError::Unsafe(m)) if m.contains("MiB")));
    }
    // Exactly at the caps is fine.
    let (_dir, result) = unpack(
        &tar_of(&[
            ("a", T::Regular, &[1u8; 5], 0o644),
            ("b", T::Regular, &[2u8; 5], 0o644),
        ]),
        limits,
    );
    assert_eq!(
        result.unwrap(),
        Extracted {
            files: 2,
            bytes: 10
        }
    );
    // One file too many; one folder too many.
    let (_dir, result) = unpack(
        &tar_of(&[
            ("a", T::Regular, b"", 0o644),
            ("b", T::Regular, b"", 0o644),
            ("c", T::Regular, b"", 0o644),
        ]),
        limits,
    );
    assert!(matches!(result, Err(StoreError::Unsafe(m)) if m.contains("more than 2 files")));
    let (_dir, result) = unpack(
        &tar_of(&[
            ("a/", T::Directory, b"", 0o755),
            ("b/", T::Directory, b"", 0o755),
            ("c/", T::Directory, b"", 0o755),
        ]),
        limits,
    );
    assert!(matches!(result, Err(StoreError::Unsafe(m)) if m.contains("more than 2 folders")));
}

#[test]
fn a_cut_off_archive_is_refused() {
    let mut stream = tar_of(&[("a", T::Regular, &[1u8; 4], 0o644)]);
    stream.truncate(512 + 2);
    let (_dir, result) = unpack(&stream, Limits::default());
    assert!(matches!(result, Err(StoreError::Unsafe(_))), "{result:?}");
}
