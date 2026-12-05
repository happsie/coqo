// SPDX-License-Identifier: Apache-2.0

//! The lock: its round trip, atomic writes, unknown keys kept, and a broken
//! lock reported.

use super::*;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const OLD: &str = "89abcdef0123456789abcdef0123456789abcdef";

/// The ADR's example, with a key at every level this version doesn't know.
fn example() -> String {
    format!(
        r#"# Written by Coqo. Don't edit by hand.
version = 1
later = "kept"

[[mod]]
id = "acme.deploys"
enabled = true
pinned_by = "kept"

[mod.source]
git = "https://github.com/acme/coqo-deploys.git"
track = "main"
subdir = "mod"
commit = "{COMMIT}"
committed_at = "2026-11-30T10:12:00Z"
repository_id = 123456789
mirror = "kept"

[mod.previous]
commit = "{OLD}"
consent_sha256 = "aa"
note = "kept"

[mod.grant]
consent_sha256 = "bb"
coqo = ["workspace.read", "git.read"]
granted_at = "2026-12-05T09:00:00Z"
by = {{ who = "kept" }}

[mod.future]
nested = [1, 2]

[[mod]]
id = "me.scratchpad"
enabled = false
[mod.source]
local = "/home/me/code/scratchpad-mod"
"#
    )
}

#[test]
fn the_adr_example_reads() {
    let lock = Lock::parse(&example()).unwrap();
    assert_eq!(lock.mods.len(), 2);
    let deploys = lock.get("acme.deploys").unwrap();
    assert!(deploys.enabled);
    assert_eq!(
        deploys.source,
        LockSource::Git(GitPin {
            url: "https://github.com/acme/coqo-deploys.git".into(),
            track: "main".into(),
            subdir: Some("mod".into()),
            commit: COMMIT.into(),
            committed_at: "2026-11-30T10:12:00Z".into(),
            repository_id: Some(123_456_789),
        })
    );
    let previous = deploys.previous.as_ref().unwrap();
    assert_eq!(
        (previous.commit.as_str(), previous.consent_sha256.as_str()),
        (OLD, "aa")
    );
    let grant = deploys.grant.as_ref().unwrap();
    assert_eq!(grant.consent_sha256, "bb");
    assert_eq!(grant.coqo, ["workspace.read", "git.read"]);
    assert_eq!(grant.granted_at, "2026-12-05T09:00:00Z");
    let local = lock.get("me.scratchpad").unwrap();
    assert!(!local.enabled);
    assert_eq!(
        local.source,
        LockSource::Local("/home/me/code/scratchpad-mod".into())
    );
    assert_eq!(
        (local.previous.as_ref(), local.grant.as_ref()),
        (None, None)
    );
}

#[test]
fn it_round_trips_and_keeps_unknown_keys() {
    let lock = Lock::parse(&example()).unwrap();
    let written = lock.to_toml();
    assert!(
        written.starts_with("# Written by Coqo. Don't edit by hand.\n"),
        "{written}"
    );
    let again = Lock::parse(&written).unwrap_or_else(|e| panic!("{e}\n{written}"));
    assert_eq!(again, lock);
    // Every unknown key, at every level, is still in the file.
    let table: Table = written.parse().unwrap();
    assert_eq!(table["later"].as_str(), Some("kept"));
    let first = &table["mod"].as_array().unwrap()[0];
    assert_eq!(first["pinned_by"].as_str(), Some("kept"));
    assert_eq!(first["source"]["mirror"].as_str(), Some("kept"));
    assert_eq!(first["previous"]["note"].as_str(), Some("kept"));
    assert_eq!(first["grant"]["by"]["who"].as_str(), Some("kept"));
    assert_eq!(first["future"]["nested"].as_array().unwrap().len(), 2);
}

#[test]
fn changes_are_written_and_keep_unknown_keys() {
    let mut lock = Lock::parse(&example()).unwrap();
    let deploys = lock.get_mut("acme.deploys").unwrap();
    deploys.enabled = false;
    deploys.grant = Some(Grant::new(
        "cc",
        vec!["git.read".into()],
        "2026-12-06T00:00:00Z",
    ));
    let mut added = LockedMod::new("me.other", LockSource::Local("/tmp/other".into()));
    added.enabled = true;
    lock.mods.push(added);
    assert!(lock.remove("me.scratchpad").is_some());
    assert!(lock.remove("me.scratchpad").is_none());

    let again = Lock::parse(&lock.to_toml()).unwrap();
    assert_eq!(again, lock);
    let ids: Vec<_> = again.mods.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["acme.deploys", "me.other"]);
    let deploys = again.get("acme.deploys").unwrap();
    assert!(!deploys.enabled);
    assert_eq!(deploys.grant.as_ref().unwrap().consent_sha256, "cc");
    // The source's unknown key stayed; the replaced grant's went with it.
    let table: Table = again.to_toml().parse().unwrap();
    let first = &table["mod"].as_array().unwrap()[0];
    assert_eq!(first["source"]["mirror"].as_str(), Some("kept"));
    assert!(first["grant"].get("by").is_none());
}

#[test]
fn no_file_is_an_empty_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = Lock::path_in(dir.path());
    assert_eq!(path, dir.path().join("mods").join("installed.toml"));
    assert_eq!(Lock::load(&path).unwrap(), Lock::default());
    // An empty lock writes just the version.
    let written = Lock::default().to_toml();
    assert_eq!(
        written,
        "# Written by Coqo. Don't edit by hand.\nversion = 1\n"
    );
    assert_eq!(Lock::parse(&written).unwrap(), Lock::default());
}

#[test]
fn save_writes_atomically_and_creates_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let path = Lock::path_in(dir.path());
    let mut lock = Lock::default();
    lock.mods
        .push(LockedMod::new("a.b", LockSource::Local("/x".into())));
    lock.save(&path).unwrap();
    assert_eq!(Lock::load(&path).unwrap(), lock);
    lock.mods[0].enabled = true;
    lock.save(&path).unwrap();
    assert_eq!(Lock::load(&path).unwrap(), lock);
    // Nothing is left beside it.
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["installed.toml"]);
}

#[test]
fn a_failed_save_leaves_the_old_lock_whole() {
    let dir = tempfile::tempdir().unwrap();
    let path = Lock::path_in(dir.path());
    let mut lock = Lock::default();
    lock.mods
        .push(LockedMod::new("a.b", LockSource::Local("/x".into())));
    lock.save(&path).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    // The temporary file can't be made: the write fails before the rename.
    let tmp = path.parent().unwrap().join(".installed.toml.tmp");
    std::fs::create_dir(&tmp).unwrap();
    lock.mods[0].enabled = true;
    assert!(lock.save(&path).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn a_broken_lock_is_reported() {
    let source = "[mod.source]\nlocal = \"/x\"\n";
    for (text, expect) in [
        ("version = ", "installed.toml"),
        ("[[mod]]\nid = \"a.b\"\n", "version is missing"),
        ("version = 2\n", "newer Coqo"),
        ("version = \"1\"\n", "version must be 1"),
        ("version = 1\nmod = 3\n", "mod must be an array"),
        (
            "version = 1\n[[mod]]\nenabled = true\n",
            "mod[0].id is missing",
        ),
        (
            &*format!("version = 1\n[[mod]]\nid = \"../x\"\n{source}"),
            "not a valid mod id",
        ),
        (
            &*format!("version = 1\n[[mod]]\nid = \"a.b\"\nenabled = \"yes\"\n{source}"),
            "mod[0].enabled",
        ),
        (
            "version = 1\n[[mod]]\nid = \"a.b\"\n",
            "mod[0].source is missing",
        ),
        (
            "version = 1\n[[mod]]\nid = \"a.b\"\n[mod.source]\ngit = \"u\"\nlocal = \"/x\"\n",
            "exactly one of",
        ),
        (
            "version = 1\n[[mod]]\nid = \"a.b\"\n[mod.source]\nlocal = \"rel/x\"\n",
            "absolute",
        ),
        (
            "version = 1\n[[mod]]\nid = \"a.b\"\n[mod.source]\ngit = \"u\"\ntrack = \"main\"\ncommit = \"abc\"\ncommitted_at = \"t\"\n",
            "40 hex",
        ),
        (
            "version = 1\n[[mod]]\nid = \"a.b\"\n[mod.source]\ngit = \"u\"\ncommit = \"0123456789abcdef0123456789abcdef01234567\"\ncommitted_at = \"t\"\n",
            "track is missing",
        ),
        (
            &*format!(
                "version = 1\n[[mod]]\nid = \"a.b\"\n{source}[mod.grant]\ncoqo = []\ngranted_at = \"t\"\n"
            ),
            "grant.consent_sha256 is missing",
        ),
        (
            &*format!(
                "version = 1\n[[mod]]\nid = \"a.b\"\n{source}[[mod]]\nid = \"a.b\"\n{source}"
            ),
            "listed twice",
        ),
    ] {
        let e = Lock::parse(text).expect_err(text);
        assert!(matches!(e, LockError::Invalid(_)), "{e:?}");
        let message = e.to_string();
        assert!(
            message.starts_with("installed.toml is not valid: "),
            "{message}"
        );
        assert!(message.contains(expect), "{text}\n→ {message}");
    }
}

#[test]
fn load_reports_a_broken_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = Lock::path_in(dir.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "version = 1\n[[mod]]\nid = 3\n").unwrap();
    let e = Lock::load(&path).unwrap_err();
    assert!(e.to_string().contains("mod[0].id"), "{e}");
    // A folder where the file should be: can't be read.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(matches!(Lock::load(&path), Err(LockError::Read { .. })));
}

#[test]
fn hand_written_datetimes_are_read_as_text() {
    let lock = Lock::parse(
        "version = 1\n[[mod]]\nid = \"a.b\"\n[mod.source]\nlocal = \"/x\"\n\
         [mod.grant]\nconsent_sha256 = \"h\"\ngranted_at = 2026-12-05T09:00:00Z\n",
    )
    .unwrap();
    assert_eq!(
        lock.mods[0].grant.as_ref().unwrap().granted_at,
        "2026-12-05T09:00:00Z"
    );
}

/// The keys of secret settings that were set (#944) round trip, names
/// only; none is written when there are none.
#[test]
fn secret_setting_keys_round_trip() {
    let mut lock = Lock::parse(&example()).unwrap();
    assert!(lock.get("acme.deploys").unwrap().secret_settings.is_empty());
    assert!(!lock.to_toml().contains("secret_settings"));
    lock.get_mut("acme.deploys").unwrap().secret_settings = vec!["token".into()];
    let written = lock.to_toml();
    assert!(
        written.contains("secret_settings = [\"token\"]"),
        "{written}"
    );
    assert_eq!(Lock::parse(&written).unwrap(), lock);
    let bad = example().replace("pinned_by = \"kept\"", "secret_settings = \"token\"");
    assert!(Lock::parse(&bad).is_err());
}

#[test]
fn a_previous_pin_keeps_its_date_and_track() {
    let mut lock = Lock::parse(&example()).unwrap();
    let deploys = lock.get_mut("acme.deploys").unwrap();
    assert_eq!(
        deploys
            .previous
            .as_ref()
            .map(|p| (p.committed_at.as_deref(), p.track.as_deref())),
        Some((None, None)),
        "the ADR's lock has neither"
    );
    let LockSource::Git(pin) = deploys.source.clone() else {
        panic!("a git source");
    };
    deploys.previous = Some(Previous::of(&pin, "dd"));
    let again = Lock::parse(&lock.to_toml()).unwrap();
    let previous = again.get("acme.deploys").unwrap().previous.clone().unwrap();
    assert_eq!(previous.commit, COMMIT);
    assert_eq!(previous.consent_sha256, "dd");
    assert_eq!(
        previous.committed_at.as_deref(),
        Some("2026-11-30T10:12:00Z")
    );
    assert_eq!(previous.track.as_deref(), Some("main"));
}

/// A mod's own keychain names (#1018) round trip, names only.
#[test]
fn own_secret_names_round_trip() {
    let mut lock = Lock::parse(&example()).unwrap();
    assert!(!lock.to_toml().contains("own_secrets"));
    lock.get_mut("acme.deploys").unwrap().own_secrets = vec!["session".into()];
    let written = lock.to_toml();
    assert!(written.contains("own_secrets = [\"session\"]"), "{written}");
    assert_eq!(Lock::parse(&written).unwrap(), lock);
    let bad = example().replace("pinned_by = \"kept\"", "own_secrets = [1]");
    assert!(Lock::parse(&bad).is_err());
}

/// What removed mods left (#1018) round trips with its source, and keeps
/// keys this version doesn't know.
#[test]
fn kept_data_records_round_trip() {
    let mut lock = Lock::parse(&example()).unwrap();
    assert!(!lock.to_toml().contains("[[kept]]"));
    lock.keep(Kept::new(
        "acme.jira",
        KeptSource::git("https://github.com/Acme/coqo-jira.git", Some(7)),
        vec!["token".into()],
        vec!["session".into()],
    ));
    lock.keep(Kept::new(
        "me.notes",
        KeptSource::Local("/home/me/notes".into()),
        Vec::new(),
        Vec::new(),
    ));
    let written = lock.to_toml();
    assert!(
        written.contains("remote = \"github.com/acme/coqo-jira\"")
            && written.contains("repository_id = 7")
            && written.contains("local = \"/home/me/notes\""),
        "{written}"
    );
    let read = Lock::parse(&written).unwrap();
    assert_eq!(read, lock);
    assert_eq!(read.kept("acme.jira").unwrap().own_secrets, ["session"]);

    // One record per id: a newer one replaces it; unkeep drops it.
    lock.keep(Kept::new(
        "acme.jira",
        KeptSource::Local("/elsewhere".into()),
        Vec::new(),
        Vec::new(),
    ));
    assert_eq!(lock.kept.len(), 2);
    lock.unkeep("acme.jira");
    assert!(lock.kept("acme.jira").is_none());

    let later = written.replace("[kept.source]", "later = 1\n\n[kept.source]");
    assert!(Lock::parse(&later).unwrap().to_toml().contains("later = 1"));
    for bad in [
        written.replace("remote = \"github.com/acme/coqo-jira\"", ""),
        written.replace("id = \"me.notes\"", "id = \"acme.jira\""),
        written.replace("id = \"me.notes\"", "id = \"Not An Id\""),
        "version = 1\nkept = 1\n".to_owned(),
    ] {
        assert!(Lock::parse(&bad).is_err(), "{bad}");
    }
}

/// The same folder, or the same repository however it is spelled, is the
/// same source; repository ids differ only when both are known.
#[test]
fn a_source_is_the_same_only_when_it_is() {
    let jira = KeptSource::git("https://github.com/acme/coqo-jira.git", Some(7));
    assert!(jira.same(&KeptSource::git("git@github.com:Acme/coqo-jira", Some(7))));
    assert!(jira.same(&KeptSource::git("https://github.com/acme/coqo-jira", None)));
    assert!(!jira.same(&KeptSource::git(
        "https://github.com/acme/coqo-jira",
        Some(8)
    )));
    assert!(!jira.same(&KeptSource::git(
        "https://github.com/evil/coqo-jira",
        Some(7)
    )));
    assert!(!jira.same(&KeptSource::Local("/home/me/coqo-jira".into())));
    let file = KeptSource::git("file:///tmp/a.git", None);
    assert!(file.same(&KeptSource::git("file:///tmp/a.git/", None)));
    assert!(!file.same(&KeptSource::git("file:///tmp/b.git", None)));
    let local = KeptSource::Local("/home/me/notes".into());
    assert!(local.same(&KeptSource::Local("/home/me/notes".into())));
    assert!(!local.same(&KeptSource::Local("/home/me/other".into())));
    assert_eq!(jira.describe(), "github.com/acme/coqo-jira");
}
