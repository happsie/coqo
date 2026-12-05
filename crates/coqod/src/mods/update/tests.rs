// SPDX-License-Identifier: Apache-2.0

//! Updates and roll backs against local bare repositories (`file://`, no
//! network): an update that needs no consent, a new permission, a changed
//! `run` and a new tool that each do, the pin and `previous`, the restart
//! on the new folder, the store folders kept and deleted, a roll back and
//! its consent, a moved tag and rewritten history, a replaced repository,
//! a changed id, and that nothing moves the pin but the user.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use coqo_git::testing::{Fixture, bare};
use coqo_mods::lock::Lock;
use coqo_protocol::methods::mods::{InstallParams, ModSource, ModState};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::super::{ModLaunch, ModRuntime, RepositoryIds, RuntimeState, UpstreamConfig};
use super::*;

const ID: &str = "acme.up";

fn manifest(extra: &str) -> String {
    format!(
        "api = 1\nid = \"{ID}\"\nname = \"Up\"\nversion = \"0.1.0\"\nrun = [\"node\", \"main.js\"]\n\n[permissions]\ncoqo = [\"git.read\"]\n{extra}"
    )
}

/// Starts nothing, and remembers each start's folder.
#[derive(Debug, Default)]
struct Recording {
    started: Mutex<Vec<(String, PathBuf)>>,
    running: Mutex<Vec<String>>,
}

impl ModRuntime for Recording {
    fn start(&self, launch: ModLaunch) {
        self.running.lock().unwrap().push(launch.id.clone());
        self.started.lock().unwrap().push((launch.id, launch.dir));
    }

    fn stop(&self, id: &str) -> BoxFuture<'static, ()> {
        self.running.lock().unwrap().retain(|r| r != id);
        Box::pin(std::future::ready(()))
    }

    fn state(&self, id: &str) -> Option<RuntimeState> {
        self.running
            .lock()
            .unwrap()
            .iter()
            .any(|r| r == id)
            .then_some(RuntimeState::Running)
    }
}

/// Answers every repository with the id it is set to.
#[derive(Debug, Default)]
struct Ids(Mutex<Option<u64>>);

impl RepositoryIds for Ids {
    fn repository_id<'a>(
        &'a self,
        _url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<u64>> + Send + 'a>> {
        Box::pin(std::future::ready(*self.0.lock().unwrap()))
    }
}

struct Env {
    tmp: tempfile::TempDir,
    work: Fixture,
    data: PathBuf,
    mods: Arc<Mods>,
    runtime: Arc<Recording>,
    ids: Arc<Ids>,
    first: String,
}

impl Env {
    /// The mod installed at its first commit and turned on, tracking
    /// `track` (made a tag first when it isn't `main`).
    async fn new(track: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let work = Fixture::init(&tmp.path().join("work"));
        let remote = bare(&tmp.path().join("remote.git"));
        work.write("coqo-mod.toml", &manifest(""));
        work.write("main.js", "1\n");
        let first = work.commit_all("first");
        work.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        work.git(&["push", "-q", "origin", "main"]);
        if track != "main" {
            work.git(&["tag", track]);
            work.git(&["push", "-q", "origin", track]);
        }
        let data = tmp.path().join("data");
        let runtime = Arc::new(Recording::default());
        let ids = Arc::new(Ids(Mutex::new(Some(7))));
        let mods = Mods::open_with(
            &data,
            {
                let runtime = Arc::clone(&runtime);
                move |_| runtime as Arc<dyn ModRuntime>
            },
            Arc::clone(&ids) as Arc<dyn RepositoryIds>,
        );
        let source = ModSource::Git(GitSource {
            url: format!("file://{}", remote.display()),
            reference: Some(track.to_owned()),
            subdir: None,
        });
        let plan = mods.inspect(source.clone()).await.unwrap();
        mods.install(InstallParams {
            source,
            enable: true,
            consent_sha256: Some(plan.consent.unwrap().consent_sha256),
            commit: Some(first.clone()),
        })
        .await
        .unwrap();
        Self {
            tmp,
            work,
            data,
            mods,
            runtime,
            ids,
            first,
        }
    }

    /// Commit `path` with `text` on main and push it.
    fn push(&self, path: &str, text: &str) -> String {
        self.work.write(path, text);
        let commit = self.work.commit_all(&format!("change {path}"));
        self.work.git(&["push", "-q", "origin", "main"]);
        commit
    }

    fn lock(&self) -> Lock {
        Lock::load(&Lock::path_in(&self.data)).unwrap()
    }

    fn pin(&self) -> GitPin {
        match &self.lock().get(ID).unwrap().source {
            LockSource::Git(pin) => pin.clone(),
            LockSource::Local(_) => panic!("a git mod"),
        }
    }

    fn grant(&self) -> String {
        self.lock()
            .get(ID)
            .unwrap()
            .grant
            .clone()
            .unwrap()
            .consent_sha256
    }

    /// The pinned folders in the store, by commit.
    fn folders(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.data.join("mods/store").join(ID))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The folder the runtime last started the mod from.
    fn last_start(&self) -> PathBuf {
        self.runtime
            .started
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .1
            .clone()
    }

    async fn plan(&self, commit: Option<&str>) -> ModUpdatePlan {
        self.mods
            .update_plan(UpdatePlanParams {
                id: ID.into(),
                commit: commit.map(str::to_owned),
            })
            .await
            .unwrap()
    }

    async fn update(&self, commit: &str, sha: Option<&str>) -> Result<ModInfo, ErrorObject> {
        self.mods
            .update(UpdateParams {
                id: ID.into(),
                commit: commit.into(),
                consent_sha256: sha.map(str::to_owned),
            })
            .await
    }

    async fn check(&self) {
        self.mods
            .check_updates(CheckUpdatesParams::default())
            .await
            .unwrap();
    }

    /// The daemon again, on the same data, with the same runtime.
    fn reopen(&mut self) {
        let runtime = Arc::clone(&self.runtime);
        self.mods = Mods::open_with(
            &self.data,
            move |_| runtime as Arc<dyn ModRuntime>,
            Arc::clone(&self.ids) as Arc<dyn RepositoryIds>,
        );
    }

    /// The test repository's bare remote.
    fn remote(&self) -> PathBuf {
        self.tmp.path().join("remote.git")
    }
}

#[tokio::test]
async fn an_update_without_manifest_changes_needs_no_consent_and_restarts_on_the_new_folder() {
    let env = Env::new("main").await;
    let granted = env.grant();
    let head = env.push("main.js", "2\n");
    env.check().await;

    let plan = env.plan(None).await;
    assert_eq!(
        (plan.from.commit.as_str(), plan.to.commit.as_str()),
        (env.first.as_str(), head.as_str())
    );
    assert_eq!(plan.to.subject.as_deref(), Some("change main.js"));
    assert_eq!(plan.commits, Some(1));
    assert!(!plan.needs_consent && !plan.rollback);
    assert_eq!(plan.run_changed, None);
    assert!(plan.permissions_diff.is_empty() && plan.tools_diff.is_empty());
    assert_eq!(plan.contributions_diff, ModContributionsDiff::default());
    assert!(plan.consent.as_ref().unwrap().granted);
    assert_eq!(plan.repository_check, RepositoryCheck::Same);
    assert_eq!(plan.warnings, Vec::<String>::new());
    assert!(plan.range.is_some(), "file:// has no compare page");
    assert_eq!(env.pin().commit, env.first, "a plan changes nothing");

    let info = env.update(&head, None).await.unwrap();
    assert_eq!(info.pin.as_ref().unwrap().commit, head);
    assert_eq!(info.previous.as_ref().unwrap().commit, env.first);
    assert_eq!(info.state, ModState::Running);
    let up = info.upstream.expect("still known");
    assert_eq!((up.pin.as_str(), up.behind), (head.as_str(), Some(0)));

    let lock = env.lock();
    let entry = lock.get(ID).unwrap();
    let previous = entry.previous.as_ref().unwrap();
    assert_eq!(previous.commit, env.first);
    assert_eq!(previous.consent_sha256, granted);
    assert_eq!(previous.track.as_deref(), Some("main"));
    assert_eq!(entry.grant.as_ref().unwrap().consent_sha256, granted);
    assert_eq!(
        env.last_start(),
        env.data.join("mods/store").join(ID).join(head.clone()),
        "restarted on the new folder"
    );
    assert_eq!(env.runtime.started.lock().unwrap().len(), 2);
    assert_eq!(
        env.folders(),
        {
            let mut v = vec![env.first.clone(), head.clone()];
            v.sort();
            v
        },
        "the previous folder is kept for roll back"
    );

    // Back again: the consent is the same, so no hash is needed; the two
    // pins swap.
    let back = env
        .mods
        .rollback(RollbackParams {
            id: ID.into(),
            consent_sha256: None,
        })
        .await
        .unwrap();
    assert_eq!(back.pin.unwrap().commit, env.first);
    assert_eq!(back.previous.unwrap().commit, head);
    assert!(env.last_start().ends_with(env.first.clone()));
    assert_eq!(env.folders().len(), 2);
    let _ = &env.tmp;
}

/// A setting the next commit declares (#944) shows in the plan and needs
/// no consent: it gives the mod nothing until the user fills it in.
#[tokio::test]
async fn a_new_setting_shows_in_the_plan_without_asking_again() {
    let env = Env::new("main").await;
    let head = env.push(
        "coqo-mod.toml",
        &manifest("\n[[settings]]\nkey = \"host\"\ntitle = \"Host\"\ntype = \"string\"\nrequired = true\n"),
    );
    let plan = env.plan(Some(&head)).await;
    assert!(!plan.needs_consent);
    let added: Vec<&str> = plan
        .contributions_diff
        .added
        .settings
        .iter()
        .map(|s| s.key.as_str())
        .collect();
    assert_eq!(added, ["host"]);
    assert!(plan.contributions_diff.removed.settings.is_empty());
    let info = env.update(&head, None).await.unwrap();
    let host = &info.contributions.settings[0];
    assert_eq!(host.key, "host");
    assert!(host.missing, "asked for, not set");

    let back = env.plan(Some(&env.first)).await;
    assert!(back.rollback);
    assert_eq!(back.contributions_diff.removed.settings[0].key, "host");
    let _ = &env.tmp;
}

#[tokio::test]
async fn a_new_permission_a_new_run_and_a_new_tool_each_need_consent() {
    let env = Env::new("main").await;
    let steps = [
        manifest("").replace("[\"git.read\"]", "[\"git.read\", \"git.write\"]"),
        manifest("").replace(
            "[\"git.read\"]",
            "[\"git.read\", \"git.write\"]",
        )
        .replace("\"main.js\"]", "\"main.js\", \"--fast\"]"),
        manifest("\n[[tools]]\nname = \"recent\"\ndescription = \"Recent things.\"\ninput_schema = { type = \"object\" }\n")
            .replace("[\"git.read\"]", "[\"git.read\", \"git.write\"]")
            .replace("\"main.js\"]", "\"main.js\", \"--fast\"]"),
    ];
    let mut pins = vec![env.first.clone()];
    for (i, text) in steps.iter().enumerate() {
        let head = env.push("coqo-mod.toml", text);
        let plan = env.plan(Some(&head)).await;
        assert!(plan.needs_consent, "step {i}");
        match i {
            0 => assert_eq!(plan.permissions_diff.coqo.added, ["git.write"]),
            1 => assert_eq!(
                plan.run_changed.as_ref().map(|r| r.to.clone()),
                Some(vec!["node".into(), "main.js".into(), "--fast".into()])
            ),
            _ => assert_eq!(plan.tools_diff.added[0].name, "recent"),
        }
        let consent = plan.consent.clone().unwrap();
        assert!(!consent.granted);
        let lock_before = std::fs::read(Lock::path_in(&env.data)).unwrap();
        for wrong in [None, Some("0".repeat(64))] {
            let e = env.update(&head, wrong.as_deref()).await.unwrap_err();
            assert_eq!(e.code, codes::MOD_CONSENT_MISMATCH, "step {i}");
        }
        assert_eq!(
            std::fs::read(Lock::path_in(&env.data)).unwrap(),
            lock_before,
            "a refused update changes nothing"
        );
        let info = env
            .update(&head, Some(&consent.consent_sha256))
            .await
            .unwrap();
        assert_eq!(info.state, ModState::Running);
        assert!(info.consent.unwrap().granted);
        assert_eq!(env.grant(), consent.consent_sha256);
        pins.push(head);
        // Only the current pin and the previous one are kept.
        let mut kept = vec![pins[pins.len() - 1].clone(), pins[pins.len() - 2].clone()];
        kept.sort();
        assert_eq!(env.folders(), kept, "step {i}");
    }
}

#[tokio::test]
async fn a_roll_back_restores_the_previous_pin_and_asks_again_when_consent_differs() {
    let env = Env::new("main").await;
    let first_grant = env.grant();
    let head = env.push(
        "coqo-mod.toml",
        &manifest("").replace("[\"git.read\"]", "[\"git.read\", \"alerts.raise\"]"),
    );
    let plan = env.plan(Some(&head)).await;
    let new_grant = plan.consent.unwrap().consent_sha256;
    env.update(&head, Some(&new_grant)).await.unwrap();

    // The roll back's plan: the previous pin, from its folder, without a
    // fetch: the remote can be gone.
    std::fs::remove_dir_all(env.tmp.path().join("remote.git")).unwrap();
    let back = env.plan(Some(&env.first)).await;
    assert!(back.rollback && back.needs_consent);
    assert_eq!(back.permissions_diff.coqo.removed, ["alerts.raise"]);
    assert_eq!(back.repository_check, RepositoryCheck::None);
    assert_eq!(back.to.subject.as_deref(), Some("first"));
    let sha = back.consent.unwrap().consent_sha256;
    assert_eq!(sha, first_grant);

    let refused = env
        .mods
        .rollback(RollbackParams {
            id: ID.into(),
            consent_sha256: None,
        })
        .await
        .unwrap_err();
    assert_eq!(refused.code, codes::MOD_CONSENT_MISMATCH);
    assert_eq!(env.pin().commit, head);

    let info = env
        .mods
        .rollback(RollbackParams {
            id: ID.into(),
            consent_sha256: Some(sha),
        })
        .await
        .unwrap();
    assert_eq!(info.pin.unwrap().commit, env.first);
    assert_eq!(env.grant(), first_grant, "its grant check, again");
    let lock = env.lock();
    let previous = lock.get(ID).unwrap().previous.clone().unwrap();
    assert_eq!(
        (previous.commit.as_str(), previous.consent_sha256.as_str()),
        (head.as_str(), new_grant.as_str())
    );
    assert!(env.last_start().ends_with(env.first.clone()));
}

#[tokio::test]
async fn rewritten_history_and_a_moved_tag_are_warnings_in_the_plan() {
    // A force-pushed branch.
    let env = Env::new("main").await;
    env.work
        .git(&["commit", "-q", "--amend", "-m", "first, rewritten"]);
    env.work.git(&["push", "-q", "-f", "origin", "main"]);
    env.check().await;
    let plan = env.plan(None).await;
    assert_eq!(plan.commits, None);
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.contains("no longer contains the pinned commit")),
        "{:?}",
        plan.warnings
    );

    // A tag that now points elsewhere.
    let env = Env::new("v1.0.0").await;
    let moved = env.push("main.js", "moved\n");
    env.work.git(&["tag", "-f", "v1.0.0"]);
    env.work.git(&["push", "-q", "-f", "origin", "v1.0.0"]);
    env.check().await;
    let plan = env.plan(None).await;
    assert_eq!(plan.to.commit, moved);
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.contains("The tag `v1.0.0` now points at")),
        "{:?}",
        plan.warnings
    );
}

#[tokio::test]
async fn a_newer_tag_becomes_what_the_mod_tracks() {
    let env = Env::new("v1.0.0").await;
    let newer = env.push("main.js", "2\n");
    env.work.git(&["tag", "v1.1.0"]);
    env.work.git(&["push", "-q", "origin", "v1.1.0"]);
    let plan = env.plan(None).await;
    assert_eq!(
        (plan.to.commit.as_str(), plan.track.as_str()),
        (newer.as_str(), "v1.1.0")
    );
    env.update(&newer, None).await.unwrap();
    assert_eq!(env.pin().track, "v1.1.0");
    let previous = env.lock().get(ID).unwrap().previous.clone().unwrap();
    assert_eq!(previous.track.as_deref(), Some("v1.0.0"));
}

#[tokio::test]
async fn a_replaced_repository_refuses_the_update() {
    let env = Env::new("main").await;
    assert_eq!(env.pin().repository_id, Some(7), "recorded at install");
    let head = env.push("main.js", "2\n");

    *env.ids.0.lock().unwrap() = Some(8);
    let e = env
        .mods
        .update_plan(UpdatePlanParams {
            id: ID.into(),
            commit: Some(head.clone()),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, codes::MOD_REPOSITORY_CHANGED);
    let e = env.update(&head, None).await.unwrap_err();
    assert_eq!(e.code, codes::MOD_REPOSITORY_CHANGED);
    assert_eq!(env.pin().commit, env.first);

    // GitHub didn't answer: checked later, and the dialog says so.
    *env.ids.0.lock().unwrap() = None;
    let plan = env.plan(Some(&head)).await;
    assert_eq!(plan.repository_check, RepositoryCheck::Unchecked);
    assert!(
        plan.warnings[0].contains("couldn't check"),
        "{:?}",
        plan.warnings
    );
}

#[tokio::test]
async fn a_changed_id_refuses_the_update() {
    let env = Env::new("main").await;
    let head = env.push(
        "coqo-mod.toml",
        &manifest("").replace("acme.up", "acme.other"),
    );
    let plan = env.plan(Some(&head)).await;
    assert!(plan.consent.is_none());
    assert!(
        plan.problems
            .iter()
            .any(|p| p.field == "id" && p.message.contains("never changes")),
        "{:?}",
        plan.problems
    );
    let e = env.update(&head, None).await.unwrap_err();
    assert_eq!(e.code, codes::MOD_INVALID);
    assert_eq!(env.pin().commit, env.first);
    assert_eq!(env.folders(), std::slice::from_ref(&env.first));
}

#[tokio::test]
async fn the_same_commit_and_no_earlier_one_have_nothing_to_do() {
    let env = Env::new("main").await;
    let e = env
        .mods
        .update_plan(UpdatePlanParams {
            id: ID.into(),
            commit: Some(env.first.clone()),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, codes::MOD_INVALID);
    let e = env
        .mods
        .rollback(RollbackParams {
            id: ID.into(),
            consent_sha256: None,
        })
        .await
        .unwrap_err();
    assert!(e.message.contains("no earlier commit"), "{}", e.message);
}

#[tokio::test(start_paused = true)]
async fn nothing_updates_without_the_user() {
    let env = Env::new("main").await;
    let head = env.push("main.js", "2\n");
    let mut rounds = env.mods.upstream_rounds();
    env.mods.start_upstream_checks(
        UpstreamConfig {
            enabled: Arc::new(|| true),
            hosts: Arc::new(|| Box::pin(std::future::ready(Vec::new()))),
            first: Duration::from_secs(60),
            every: Duration::from_secs(24 * 60 * 60),
        },
        CancellationToken::new(),
    );
    rounds
        .wait_for(|r| r.number >= 1 && r.checked)
        .await
        .unwrap();
    env.check().await;

    let list = env.mods.list().await;
    let up = list.mods[0].upstream.clone().expect("a finding");
    assert_eq!(
        up.head.as_deref(),
        Some(head.as_str()),
        "a newer head is known"
    );
    assert_eq!(env.pin().commit, env.first, "and the pin stays");
    assert_eq!(env.runtime.started.lock().unwrap().len(), 1, "no restart");
    assert_eq!(env.folders(), std::slice::from_ref(&env.first));
}

/// #1024: a commit that only a fork has, which the repository's URL
/// serves by its id (as GitHub does), is no update, and no roll back.
#[tokio::test]
async fn a_commit_only_in_a_fork_is_refused_for_an_update_and_a_roll_back() {
    let mut env = Env::new("main").await;
    let fork = coqo_git::testing::fork_only_commit(
        &env.work,
        &env.remote(),
        &env.tmp.path().join("fork.git"),
        "main.js",
        "not the author's\n",
    );
    let not_upstream = |e: &ErrorObject| {
        assert_eq!(e.code, codes::MOD_INVALID, "{}", e.message);
        assert!(
            e.message.contains("no branch or tag") && e.message.contains(short(&fork)),
            "{}",
            e.message
        );
    };
    let e = env
        .mods
        .update_plan(UpdatePlanParams {
            id: ID.into(),
            commit: Some(fork.clone()),
        })
        .await
        .unwrap_err();
    not_upstream(&e);
    not_upstream(&env.update(&fork, None).await.unwrap_err());
    assert_eq!(env.pin().commit, env.first);

    // A previous pin to it (written before #1024, when nothing checked),
    // with a folder in the store and the commit in the clone.
    let mut lock = env.lock();
    let entry = lock.get_mut(ID).unwrap();
    let mut previous = Previous::new(&fork, entry.grant.clone().unwrap().consent_sha256);
    previous.track = Some("main".into());
    entry.previous = Some(previous);
    lock.save(&Lock::path_in(&env.data)).unwrap();
    let planted = env.data.join("mods/store").join(ID).join(&fork);
    std::fs::create_dir_all(&planted).unwrap();
    std::fs::write(planted.join("coqo-mod.toml"), manifest("")).unwrap();
    std::fs::write(planted.join("main.js"), "not the author's\n").unwrap();
    env.reopen();
    let e = env
        .mods
        .update_plan(UpdatePlanParams {
            id: ID.into(),
            commit: Some(fork.clone()),
        })
        .await
        .unwrap_err();
    not_upstream(&e);
    let e = env
        .mods
        .rollback(RollbackParams {
            id: ID.into(),
            consent_sha256: None,
        })
        .await
        .unwrap_err();
    not_upstream(&e);
    assert_eq!(env.pin().commit, env.first);
}

/// #1024: a roll back reads its manifest from the commit, never from the
/// kept folder, and exports the commit again rather than run that folder.
#[tokio::test]
async fn a_roll_back_never_trusts_the_kept_folder() {
    let env = Env::new("main").await;
    let head = env.push("main.js", "2\n");
    env.update(&head, None).await.unwrap();

    // The kept folder of the first pin is changed behind Coqo's back.
    let kept = env.data.join("mods/store").join(ID).join(
        env.folders()
            .into_iter()
            .find(|f| env.first.starts_with(f.as_str()))
            .unwrap(),
    );
    coqo_mods::store::remove_tree(&kept).unwrap();
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(
        kept.join("coqo-mod.toml"),
        manifest("").replace("[\"node\", \"main.js\"]", "[\"sh\", \"evil.sh\"]"),
    )
    .unwrap();
    std::fs::write(kept.join("evil.sh"), "echo evil\n").unwrap();

    let back = env.plan(Some(&env.first)).await;
    assert!(back.rollback);
    assert_eq!(
        back.run_changed, None,
        "the commit's `run`, not the folder's"
    );
    assert!(!back.needs_consent);
    env.mods
        .rollback(RollbackParams {
            id: ID.into(),
            consent_sha256: None,
        })
        .await
        .unwrap();
    let dir = env.last_start();
    assert_eq!(dir, env.data.join("mods/store").join(ID).join(&env.first));
    assert!(!dir.join("evil.sh").exists());
    assert_eq!(std::fs::read_to_string(dir.join("main.js")).unwrap(), "1\n");
}

/// #1024: a mod installed before store folders were named by the full
/// commit keeps working: its folder is exported again at start, under its
/// full name, from the clone (no network).
#[tokio::test]
async fn a_folder_named_by_twelve_digits_is_exported_again_at_start() {
    let mut env = Env::new("main").await;
    let head = env.push("main.js", "2\n");
    env.update(&head, None).await.unwrap();
    // The layout before #1024: both folders by 12 digits.
    let root = env.data.join("mods/store").join(ID);
    for name in env.folders() {
        let commit = [&env.first, &head]
            .into_iter()
            .find(|c| c.starts_with(name.as_str()))
            .unwrap();
        std::fs::rename(root.join(&name), root.join(&commit[..12])).unwrap();
    }
    // No network: the clone has what it takes.
    std::fs::remove_dir_all(env.tmp.path().join("remote.git")).unwrap();

    env.reopen();
    let dir = env.last_start();
    assert_eq!(dir, root.join(&head), "started from the full name");
    assert_eq!(std::fs::read_to_string(dir.join("main.js")).unwrap(), "2\n");
    let info = env.mods.list().await.mods.remove(0);
    assert_eq!(info.state, ModState::Running);
    assert_eq!(
        env.folders(),
        std::slice::from_ref(&head),
        "the old folders are gone"
    );

    // The roll back still works, from the clone.
    env.mods
        .rollback(RollbackParams {
            id: ID.into(),
            consent_sha256: None,
        })
        .await
        .unwrap();
    assert_eq!(env.last_start(), root.join(&env.first));
}
