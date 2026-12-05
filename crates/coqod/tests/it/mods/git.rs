// SPDX-License-Identifier: Apache-2.0

//! Git mods through `mods/*` (#931, ADR 0055): inspected at a commit with
//! nothing stored, installed and turned on with the consent hash at the
//! commit the plan showed, pinned in the lock, run from a read-only store
//! folder, updated and rolled back with consent where it changed (#933),
//! and removed with their clone once no mod uses it. Every
//! repository is a local bare one made here (`file://`); nothing touches
//! the network.

use coqo_git::testing::{Fixture, bare};

use super::*;

/// A repository with this test's mod at its root and a second one in
/// `mods/second`, pushed to a bare remote; its `file://` URL.
fn repository(env: &Env) -> (Fixture, String) {
    let work = Fixture::init(&env.tmp.path().join("work"));
    let remote = bare(&env.tmp.path().join("remote.git"));
    work.write("coqo-mod.toml", MANIFEST);
    work.write("main.js", "console.log('notes');\n");
    work.write(
        "mods/second/coqo-mod.toml",
        &MANIFEST.replace("me.scratchpad", "me.second"),
    );
    work.commit_all("Notes, first version");
    work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
    (work, format!("file://{}", remote.display()))
}

fn git(url: &str, subdir: Option<&str>) -> ModSource {
    ModSource::Git(GitSource {
        url: url.to_owned(),
        reference: None,
        subdir: subdir.map(str::to_owned),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_git_mod_is_inspected_installed_pinned_and_removed() {
    let env = Env::new();
    let (work, url) = repository(&env);
    let first = work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let d = env.start().await;
    let store = env.data().join("mods").join("store").join("me.scratchpad");

    // Inspect resolves the default branch and reads the manifest there.
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: git(&url, None),
        })
        .await
        .unwrap();
    let pin = plan.pin.clone().expect("the commit");
    assert_eq!(pin.commit, first);
    assert_eq!(pin.subject.as_deref(), Some("Notes, first version"));
    assert!(pin.committed_at.ends_with('Z'));
    assert_eq!(plan.id.as_deref(), Some("me.scratchpad"));
    assert_eq!(plan.source, git(&url, None));
    let consent = plan.consent.clone().unwrap();
    assert_eq!(
        consent.folder,
        store.join(&first[..12]).to_str().unwrap(),
        "it would run from its store folder"
    );
    assert!(!store.exists(), "inspect extracts nothing");
    assert!(!env.lock_path().exists());

    // The branch moves on after the dialog was shown: the commit the user
    // saw is what is installed.
    work.write("main.js", "console.log('changed');\n");
    work.commit_all("A later change");
    work.git(&["push", "-q", url.trim_start_matches("file://"), "main"]);
    let info = d
        .client
        .request::<mm::Install>(InstallParams {
            source: plan.source.clone(),
            enable: true,
            consent_sha256: Some(consent.consent_sha256.clone()),
            commit: Some(first.clone()),
        })
        .await
        .unwrap();
    assert_eq!(info.state, ModState::Starting);
    assert!(info.consent.as_ref().unwrap().granted);
    assert_eq!(info.pin.as_ref().unwrap().commit, first);
    assert_eq!(
        info.source,
        ModSource::Git(GitSource {
            url: url.clone(),
            reference: Some("main".into()),
            subdir: None,
        }),
        "the UI's ref is what it tracks"
    );
    let folder = store.join(&first[..12]);
    assert_eq!(
        std::fs::read_to_string(folder.join("main.js")).unwrap(),
        "console.log('notes');\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode();
        assert_eq!(mode(&folder) & 0o222, 0, "the folder is read-only");
        assert_eq!(mode(&folder.join("main.js")) & 0o222, 0);
    }
    let lock = std::fs::read_to_string(env.lock_path()).unwrap();
    for line in [
        format!("git = \"{url}\""),
        "track = \"main\"".to_owned(),
        format!("commit = \"{first}\""),
        format!("committed_at = \"{}\"", pin.committed_at),
    ] {
        assert!(lock.contains(&line), "{line} in {lock}");
    }
    assert!(!lock.contains("repository_id"), "file:// has none: {lock}");

    // The same id again, from git: refused.
    let again = d
        .client
        .request::<mm::Install>(InstallParams {
            source: git(&url, None),
            enable: false,
            consent_sha256: None,
            commit: None,
        })
        .await;
    assert_eq!(code(&again), Some(mcodes::MOD_EXISTS));

    // A second mod from a folder of the same repository shares its clone.
    d.client
        .request::<mm::Install>(InstallParams {
            source: git(&url, Some("mods/second")),
            enable: false,
            consent_sha256: None,
            commit: None,
        })
        .await
        .unwrap();
    let clones = env.data().join("mods").join("repos");
    let clone_count = || std::fs::read_dir(clones.join("local")).unwrap().count();
    assert_eq!(clone_count(), 1);

    d.remove("me.scratchpad", false).await.unwrap();
    assert!(!store.exists(), "the read-only store folders are deleted");
    assert_eq!(clone_count(), 1, "the clone stays while me.second uses it");
    d.remove("me.second", false).await.unwrap();
    assert_eq!(clone_count(), 0, "then it goes");
    assert_eq!(d.list().await.mods, vec![]);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_without_a_valid_manifest_installs_nothing() {
    let env = Env::new();
    let (work, url) = repository(&env);
    work.write(
        "coqo-mod.toml",
        &MANIFEST.replace("me.scratchpad", "Bad Id"),
    );
    work.commit_all("Break the id");
    work.git(&["push", "-q", url.trim_start_matches("file://"), "main"]);
    let d = env.start().await;
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: git(&url, None),
        })
        .await
        .unwrap();
    assert_eq!((plan.id.as_ref(), plan.consent.as_ref()), (None, None));
    assert!(
        plan.problems.iter().any(|p| p.field == "id"),
        "{:?}",
        plan.problems
    );
    // No manifest in that folder.
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: git(&url, Some("mods")),
        })
        .await
        .unwrap();
    assert!(
        plan.problems[0]
            .message
            .contains("There is no coqo-mod.toml")
    );
    let r = d
        .client
        .request::<mm::Install>(InstallParams {
            source: git(&url, None),
            enable: false,
            consent_sha256: None,
            commit: None,
        })
        .await;
    assert_eq!(code(&r), Some(mcodes::MOD_INVALID));
    assert!(!env.lock_path().exists());
    assert!(!env.data().join("mods").join("store").exists());
    d.stop().await;
}

/// An update to a commit that asks for more needs the hash the plan gave;
/// the mod then runs from the new folder, and a roll back brings the first
/// folder back, asking again because what it may do differs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_and_a_roll_back_run_the_mod_from_their_folders() {
    let env = Env::new();
    let (work, url) = repository(&env);
    work.write("script.json", RUNS);
    let first = work.commit_all("Runnable");
    let push =
        |work: &Fixture| work.git(&["push", "-q", url.trim_start_matches("file://"), "main"]);
    push(&work);
    let d = env.start().await;
    let plan = d
        .client
        .request::<mm::Inspect>(InspectParams {
            source: git(&url, None),
        })
        .await
        .unwrap();
    d.client
        .request::<mm::Install>(InstallParams {
            source: plan.source,
            enable: true,
            consent_sha256: Some(plan.consent.unwrap().consent_sha256),
            commit: Some(first.clone()),
        })
        .await
        .unwrap();
    d.wait_state("me.scratchpad", ModState::Running).await;
    let store = env.data().join("mods").join("store").join("me.scratchpad");

    work.write(
        "coqo-mod.toml",
        &MANIFEST.replace("[\"workspace.read\"]", "[\"workspace.read\", \"git.read\"]"),
    );
    let head = work.commit_all("Read git too");
    push(&work);
    let plan = d
        .client
        .request::<mm::UpdatePlan>(mm::UpdatePlanParams {
            id: "me.scratchpad".into(),
            commit: None,
        })
        .await
        .unwrap();
    assert_eq!(
        plan.to.commit, head,
        "the upstream head, checked on the way"
    );
    assert_eq!(plan.to.subject.as_deref(), Some("Read git too"));
    assert_eq!(plan.permissions_diff.coqo.added, ["git.read"]);
    assert!(plan.needs_consent);
    let update = |sha: Option<String>| {
        d.client.request::<mm::Update>(mm::UpdateParams {
            id: "me.scratchpad".into(),
            commit: head.clone(),
            consent_sha256: sha,
        })
    };
    assert_eq!(
        code(&update(None).await),
        Some(mcodes::MOD_CONSENT_MISMATCH)
    );
    let sha = plan.consent.unwrap().consent_sha256;
    let info = update(Some(sha)).await.unwrap();
    assert_eq!(info.pin.unwrap().commit, head);
    let running = d.wait_state("me.scratchpad", ModState::Running).await;
    assert_eq!(
        running.consent.unwrap().folder,
        store.join(&head[..12]).to_str().unwrap()
    );
    assert_eq!(running.previous.unwrap().commit, first);

    let back = d
        .client
        .request::<mm::UpdatePlan>(mm::UpdatePlanParams {
            id: "me.scratchpad".into(),
            commit: Some(first.clone()),
        })
        .await
        .unwrap();
    assert!(back.rollback && back.needs_consent);
    let rollback = |sha: Option<String>| {
        d.client.request::<mm::Rollback>(mm::RollbackParams {
            id: "me.scratchpad".into(),
            consent_sha256: sha,
        })
    };
    assert_eq!(
        code(&rollback(None).await),
        Some(mcodes::MOD_CONSENT_MISMATCH)
    );
    rollback(Some(back.consent.unwrap().consent_sha256))
        .await
        .unwrap();
    let running = d.wait_state("me.scratchpad", ModState::Running).await;
    assert_eq!(running.pin.unwrap().commit, first);
    assert_eq!(
        running.consent.unwrap().folder,
        store.join(&first[..12]).to_str().unwrap()
    );
    d.stop().await;
}
