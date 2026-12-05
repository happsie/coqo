// SPDX-License-Identifier: Apache-2.0

//! Mods from git repositories (#931, ADR 0055, "Installing, pinning,
//! checking and updating"): the glue between `mods/inspect` and
//! `mods/install` and `coqo-mods`' [`Store`], and the repository-identity
//! check on github.com.
//!
//! The store's work is blocking (`git`, the extractor), so it runs on the
//! blocking pool. Nothing from the repository is extracted before install,
//! and nothing runs before the user agreed to it.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use coqo_githost::remote::RemoteKey;
use coqo_mods::store::{GitSpec, Resolved, Store, StoreError};
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::mods::GitSource;
use coqo_updater::http::Http;

/// The largest `GET /repos/{owner}/{repo}` answer read.
const REPOSITORY_LIMIT: usize = 1024 * 1024;

/// Looks up a repository's numeric id on its host, to notice later when
/// `owner/repo` names another repository (a transfer, a rename,
/// repo-jacking). `None` when the host has no such id or didn't answer.
pub trait RepositoryIds: Send + Sync + std::fmt::Debug {
    /// The id of the repository at `url`.
    fn repository_id<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<u64>> + Send + 'a>>;
}

/// github.com's ids: `GET https://api.github.com/repos/{owner}/{repo}`,
/// unauthenticated, through the updater's HTTPS client (its generic
/// User-Agent). Other hosts have none.
#[derive(Debug)]
pub struct GitHubIds {
    http: Result<Http, String>,
}

impl GitHubIds {
    /// With the daemon's HTTPS client.
    pub fn for_daemon() -> Self {
        Self {
            http: Http::new(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string()),
        }
    }

    /// The API URL for `url`, when it is a github.com repository.
    pub fn api_url(url: &str) -> Option<String> {
        let key = RemoteKey::parse(url)?;
        let (owner, repo) = key.path.split_once('/')?;
        let plain = |s: &str| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        (key.host == "github.com" && plain(owner) && plain(repo))
            .then(|| format!("https://api.github.com/repos/{owner}/{repo}"))
    }
}

impl RepositoryIds for GitHubIds {
    fn repository_id<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<u64>> + Send + 'a>> {
        Box::pin(async move {
            let api = Self::api_url(url)?;
            let http = self.http.as_ref().ok()?;
            match http
                .get(&api, None, REPOSITORY_LIMIT, "the repository's details")
                .await
            {
                Ok(fetched) => {
                    let id = serde_json::from_slice::<serde_json::Value>(&fetched.body)
                        .ok()
                        .and_then(|v| v.get("id").and_then(serde_json::Value::as_u64));
                    if id.is_none() {
                        tracing::info!(target: "mod", repository = %api, "github.com gave no repository id; it isn't recorded");
                    }
                    id
                }
                Err(e) => {
                    tracing::info!(target: "mod", repository = %api, error = %e, "github.com didn't answer; the repository id isn't recorded");
                    None
                }
            }
        })
    }
}

/// The store's spec of a protocol git source.
pub(super) fn spec(source: &GitSource) -> GitSpec {
    GitSpec {
        url: source.url.clone(),
        reference: source.reference.clone(),
        subdir: source.subdir.clone(),
    }
}

/// A store error as the protocol's.
pub(super) fn store_error(e: StoreError) -> ErrorObject {
    match e {
        StoreError::Invalid(m) | StoreError::Unsafe(m) => ErrorObject::new(codes::MOD_INVALID, m),
        StoreError::Fetch(m) => ErrorObject::new(codes::MOD_FETCH_FAILED, m),
        StoreError::Io(m) => ErrorObject::new(codes::IO_ERROR, m),
    }
}

fn joined(e: tokio::task::JoinError) -> ErrorObject {
    ErrorObject::new(
        coqo_protocol::codes::INTERNAL_ERROR,
        format!("the git work stopped: {e}"),
    )
}

/// [`Store::resolve`] on the blocking pool.
pub(super) async fn resolve(
    store: &Arc<Store>,
    source: &GitSource,
    pin: Option<String>,
) -> Result<Resolved, ErrorObject> {
    let (store, spec) = (Arc::clone(store), spec(source));
    tokio::task::spawn_blocking(move || store.resolve(&spec, pin.as_deref()))
        .await
        .map_err(joined)?
        .map_err(store_error)
}

/// [`Store::export`] on the blocking pool.
pub(super) async fn export(
    store: &Arc<Store>,
    id: &str,
    resolved: &Resolved,
) -> Result<std::path::PathBuf, ErrorObject> {
    let (store, id, resolved) = (Arc::clone(store), id.to_owned(), resolved.clone());
    tokio::task::spawn_blocking(move || store.export(&id, &resolved))
        .await
        .map_err(joined)?
        .map_err(store_error)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use coqo_git::testing::{Fixture, bare};
    use coqo_mods::lock::{Lock, LockSource};
    use coqo_protocol::methods::mods::{InstallParams, ModSource};

    use super::super::{Mods, StubRuntime};
    use super::*;

    /// Answers every repository with one id, and notes what it was asked.
    #[derive(Debug, Default)]
    struct FakeIds {
        asked: Mutex<Vec<String>>,
    }

    impl RepositoryIds for FakeIds {
        fn repository_id<'a>(
            &'a self,
            url: &'a str,
        ) -> Pin<Box<dyn Future<Output = Option<u64>> + Send + 'a>> {
            self.asked.lock().unwrap().push(url.to_owned());
            Box::pin(std::future::ready(Some(123_456_789)))
        }
    }

    #[tokio::test]
    async fn the_repository_id_is_recorded_on_install() {
        let tmp = tempfile::tempdir().unwrap();
        let work = Fixture::init(&tmp.path().join("work"));
        let remote = bare(&tmp.path().join("remote.git"));
        work.write(
            "coqo-mod.toml",
            "api = 1\nid = \"acme.ids\"\nname = \"Ids\"\nversion = \"0.1.0\"\nrun = [\"node\", \"main.js\"]\n",
        );
        let commit = work.commit_all("first");
        work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
        let url = format!("file://{}", remote.display());

        let ids = Arc::new(FakeIds::default());
        let data = tmp.path().join("data");
        let mods = Mods::open_with(
            &data,
            |_| Arc::new(StubRuntime::default()),
            Arc::clone(&ids) as Arc<dyn RepositoryIds>,
        );
        let source = ModSource::Git(GitSource {
            url: url.clone(),
            reference: None,
            subdir: None,
        });
        mods.inspect(source.clone()).await.unwrap();
        assert!(ids.asked.lock().unwrap().is_empty(), "inspect doesn't ask");
        mods.install(InstallParams {
            source,
            enable: false,
            consent_sha256: None,
            commit: Some(commit.clone()),
        })
        .await
        .unwrap();
        assert_eq!(*ids.asked.lock().unwrap(), std::slice::from_ref(&url));
        let lock = Lock::load(&Lock::path_in(&data)).unwrap();
        let LockSource::Git(pin) = &lock.get("acme.ids").unwrap().source else {
            panic!("a git source");
        };
        assert_eq!(pin.repository_id, Some(123_456_789));
        assert_eq!(
            (pin.url.as_str(), pin.commit.as_str()),
            (url.as_str(), commit.as_str())
        );
    }

    /// #1024: a commit only a fork has, which the repository's URL serves
    /// by its id (as GitHub does), is neither inspected nor installed.
    #[tokio::test]
    async fn a_commit_only_in_a_fork_is_not_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let work = Fixture::init(&tmp.path().join("work"));
        let remote = bare(&tmp.path().join("remote.git"));
        work.write(
            "coqo-mod.toml",
            "api = 1\nid = \"acme.ids\"\nname = \"Ids\"\nversion = \"0.1.0\"\nrun = [\"node\", \"main.js\"]\n",
        );
        work.commit_all("first");
        work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
        let fork = coqo_git::testing::fork_only_commit(
            &work,
            &remote,
            &tmp.path().join("fork.git"),
            "main.js",
            "not the author's\n",
        );
        let url = format!("file://{}", remote.display());
        let data = tmp.path().join("data");
        let mods = Mods::open_with(
            &data,
            |_| Arc::new(StubRuntime::default()),
            Arc::new(FakeIds::default()) as Arc<dyn RepositoryIds>,
        );
        let refused = |e: ErrorObject| {
            assert_eq!(e.code, codes::MOD_INVALID, "{}", e.message);
            assert!(e.message.contains("no branch or tag"), "{}", e.message);
        };
        let at_fork = ModSource::Git(GitSource {
            url: url.clone(),
            reference: Some(fork.clone()),
            subdir: None,
        });
        refused(mods.inspect(at_fork.clone()).await.unwrap_err());
        let main = ModSource::Git(GitSource {
            url,
            reference: None,
            subdir: None,
        });
        for source in [at_fork, main] {
            refused(
                mods.install(InstallParams {
                    source,
                    enable: false,
                    consent_sha256: None,
                    commit: Some(fork.clone()),
                })
                .await
                .unwrap_err(),
            );
        }
        assert!(!Lock::path_in(&data).exists(), "nothing is installed");
        assert!(!data.join("mods/store").exists(), "nothing is stored");
    }

    #[test]
    fn only_github_repositories_have_an_api_url() {
        for url in [
            "https://github.com/acme/coqo-deploys.git",
            "git@github.com:Acme/Coqo-Deploys",
        ] {
            assert_eq!(
                GitHubIds::api_url(url).as_deref(),
                Some("https://api.github.com/repos/acme/coqo-deploys")
            );
        }
        for url in [
            "https://gitlab.com/acme/m.git",
            "https://github.com/acme/sub/m.git",
            "file:///srv/m.git",
            "https://github.com/acme/..",
        ] {
            assert_eq!(GitHubIds::api_url(url), None, "{url}");
        }
    }
}
