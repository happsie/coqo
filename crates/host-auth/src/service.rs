// SPDX-License-Identifier: Apache-2.0

//! [`CodeHosts`]: the daemon's code hosts, their sign-ins, and the
//! [`TokenSource`] the PR Inbox reads tokens from.
//!
//! The host list (names, URLs, whether gh's login is used, an Enterprise
//! host's OAuth client id; never a token) is `code-hosts.json` in Coqo's
//! config directory. Tokens are in the keychain under
//! `githost:<provider>:<host>`, or come from gh.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use coqo_protocol::methods::codehosts::{
    CodeHostsList, GhState, HostStatus, PendingSignIn, ProviderInfo, TokenOrigin as WireOrigin,
};
use coqo_secrets::{SecretError, SecretKey, Secrets};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::github::gh::{Gh, GhToken};
use crate::github::{self, CheckError, DeviceError, HostUrls, Poll, TokenCheck};
use crate::http::{Http, HttpError};
use crate::{AuthError, BoxFuture, GITHUB, HostInfo, Secret, TokenOrigin, TokenSource};

/// The host list's file name, in Coqo's config directory.
pub const HOSTS_FILE: &str = "code-hosts.json";

/// The keychain namespace of code host tokens.
pub const KEY_NAMESPACE: &str = "githost";

/// The keychain key of a host's token: `githost:<provider>:<host>`.
pub fn token_key(provider: &str, host: &str) -> Result<SecretKey, SecretError> {
    SecretKey::from_parts(KEY_NAMESPACE, &format!("{provider}:{host}"))
}

/// How [`CodeHosts`] runs.
#[derive(Clone, Debug)]
pub struct CodeHostsConfig {
    /// Where the host list is kept ([`HOSTS_FILE`] in the config directory).
    pub hosts_file: PathBuf,
    /// How to run the user's gh.
    pub gh: Gh,
    /// The device flow's client id for github.com; empty turns it off
    /// there.
    pub github_com_client_id: String,
    /// How long one request to a host may take.
    pub http_timeout: Duration,
    /// The shortest wait between device-flow polls, whatever the host says.
    pub min_poll_interval: Duration,
    /// How much longer to wait after a `slow_down` that names no interval.
    pub slow_down_step: Duration,
    /// How long a token check (its user and scopes) is trusted.
    pub check_ttl: Duration,
}

impl CodeHostsConfig {
    /// The defaults, with the host list in `config_dir`.
    pub fn new(config_dir: &Path) -> Self {
        Self {
            hosts_file: config_dir.join(HOSTS_FILE),
            gh: Gh::new(),
            github_com_client_id: github::GITHUB_COM_CLIENT_ID.to_owned(),
            http_timeout: Duration::from_secs(15),
            min_poll_interval: Duration::from_secs(5),
            slow_down_step: Duration::from_secs(5),
            check_ttl: Duration::from_secs(10 * 60),
        }
    }
}

/// Why a code host operation failed. Messages never carry a token.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CodeHostError {
    /// No such provider or host.
    #[error("{0}")]
    Unknown(String),
    /// A bad address, a host already added, github.com removed.
    #[error("{0}")]
    Invalid(String),
    /// The host refused the token.
    #[error("{0}")]
    Rejected(String),
    /// The device flow can't sign in here.
    #[error("{0}")]
    DeviceFlowUnavailable(String),
    /// The host didn't answer as expected.
    #[error("{0}")]
    Unreachable(String),
    /// gh is missing, logged out or failed.
    #[error("{0}")]
    Gh(String),
    /// The keychain failed.
    #[error(transparent)]
    Keychain(#[from] SecretError),
    /// Anything else.
    #[error("{0}")]
    Failed(String),
}

impl From<CheckError> for CodeHostError {
    fn from(e: CheckError) -> Self {
        match e {
            CheckError::Rejected { .. } => Self::Rejected(e.to_string()),
            _ => Self::Unreachable(e.to_string()),
        }
    }
}

impl From<DeviceError> for CodeHostError {
    fn from(e: DeviceError) -> Self {
        match e {
            DeviceError::NotAllowed { .. } => Self::DeviceFlowUnavailable(e.to_string()),
            DeviceError::Http(_) => Self::Unreachable(e.to_string()),
            _ => Self::Failed(e.to_string()),
        }
    }
}

/// A host, as `code-hosts.json` keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostRecord {
    provider: String,
    host: String,
    web_url: String,
    api_url: String,
    #[serde(default = "yes")]
    use_gh: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth_client_id: Option<String>,
}

fn yes() -> bool {
    true
}

impl HostRecord {
    fn github(urls: HostUrls, oauth_client_id: Option<String>) -> Self {
        Self {
            provider: GITHUB.into(),
            host: urls.host,
            web_url: urls.web_url,
            api_url: urls.api_url,
            use_gh: true,
            oauth_client_id,
        }
    }

    fn urls(&self) -> HostUrls {
        HostUrls {
            host: self.host.clone(),
            web_url: self.web_url.clone(),
            api_url: self.api_url.clone(),
        }
    }

    fn is_github_com(&self) -> bool {
        self.provider == GITHUB && self.host == github::GITHUB_COM
    }

    fn key(&self) -> HostKey {
        (self.provider.clone(), self.host.clone())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct HostsFile {
    #[serde(default)]
    hosts: Vec<HostRecord>,
}

type HostKey = (String, String);

/// A token check that passed, for one token. Failures are not kept: the
/// next status asks the host again.
struct Check {
    origin: TokenOrigin,
    token: Secret,
    passed: TokenCheck,
    at: Instant,
}

struct Flow {
    pending: PendingSignIn,
    task: AbortHandle,
}

#[derive(Default)]
struct State {
    hosts: Vec<HostRecord>,
    checks: HashMap<HostKey, Check>,
    flows: HashMap<HostKey, Flow>,
    flow_errors: HashMap<HostKey, String>,
}

struct Inner {
    secrets: Secrets,
    http: Http,
    config: CodeHostsConfig,
    state: Mutex<State>,
    changes: watch::Sender<u64>,
}

/// The code hosts. Cheap to clone; clones share everything.
#[derive(Clone)]
pub struct CodeHosts {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for CodeHosts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeHosts")
            .field("hosts", &self.lock().hosts.len())
            .finish_non_exhaustive()
    }
}

/// What resolving a host's token found.
struct Resolved {
    origin: Option<TokenOrigin>,
    token: Option<Secret>,
    gh: GhState,
    problem: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn wire(origin: TokenOrigin) -> WireOrigin {
    match origin {
        TokenOrigin::Keychain => WireOrigin::Keychain,
        TokenOrigin::Gh => WireOrigin::Gh,
    }
}

impl CodeHosts {
    /// Load the host list (github.com is always in it) and use `secrets`
    /// for tokens.
    pub fn open(secrets: Secrets, config: CodeHostsConfig) -> Self {
        let http = Http::new(config.http_timeout);
        let hosts = load_hosts(&config.hosts_file);
        Self {
            inner: Arc::new(Inner {
                secrets,
                http,
                config,
                state: Mutex::new(State {
                    hosts,
                    ..State::default()
                }),
                changes: watch::channel(0).0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Goes up with every change to a host or a sign-in.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.changes.subscribe()
    }

    fn changed(&self) {
        self.inner.changes.send_modify(|g| *g += 1);
    }

    fn record(&self, provider: &str, host: &str) -> Result<HostRecord, CodeHostError> {
        if provider != GITHUB {
            return Err(CodeHostError::Unknown(format!(
                "Coqo doesn't know the code host provider `{provider}`"
            )));
        }
        self.lock()
            .hosts
            .iter()
            .find(|r| r.provider == provider && r.host == host)
            .cloned()
            .ok_or_else(|| {
                CodeHostError::Unknown(format!(
                    "{host} is not one of your code hosts; add it first"
                ))
            })
    }

    fn save(&self) -> Result<(), CodeHostError> {
        let file = HostsFile {
            hosts: self.lock().hosts.clone(),
        };
        save_hosts(&self.inner.config.hosts_file, &file)
            .map_err(|e| CodeHostError::Failed(format!("couldn't save the code hosts: {e}")))
    }

    fn client_id(&self, record: &HostRecord) -> Option<String> {
        record
            .oauth_client_id
            .clone()
            .or_else(|| {
                record
                    .is_github_com()
                    .then(|| self.inner.config.github_com_client_id.clone())
            })
            .filter(|id| !id.trim().is_empty())
    }

    /// The providers a host can be added for.
    pub fn providers() -> Vec<ProviderInfo> {
        vec![ProviderInfo {
            id: GITHUB.into(),
            name: "GitHub".into(),
            add_host_label: "GitHub Enterprise Server address".into(),
        }]
    }

    /// Find `record`'s token: Coqo's keychain, then gh. `ask_gh` also asks
    /// gh when the keychain has one (to show gh's state).
    async fn resolve(&self, record: &HostRecord, ask_gh: bool) -> Resolved {
        let mut problem = None;
        let keychain = match token_key(&record.provider, &record.host) {
            Ok(key) => match self.inner.secrets.get(&key).await {
                Ok(token) => token,
                Err(e) => {
                    problem = Some(e.to_string());
                    None
                }
            },
            Err(e) => {
                problem = Some(e.to_string());
                None
            }
        };
        if keychain.is_some() && !ask_gh {
            return Resolved {
                origin: Some(TokenOrigin::Keychain),
                token: keychain,
                gh: GhState::Failed,
                problem,
            };
        }
        let gh_token = self.inner.config.gh.token(&record.host).await;
        let gh = match &gh_token {
            GhToken::Token(_) => GhState::LoggedIn,
            GhToken::LoggedOut => GhState::LoggedOut,
            GhToken::Missing => GhState::Missing,
            GhToken::Failed(_) => GhState::Failed,
        };
        if let Some(token) = keychain {
            return Resolved {
                origin: Some(TokenOrigin::Keychain),
                token: Some(token),
                gh,
                problem,
            };
        }
        match gh_token {
            GhToken::Token(token) if record.use_gh => Resolved {
                origin: Some(TokenOrigin::Gh),
                token: Some(token),
                gh,
                problem,
            },
            _ => Resolved {
                origin: None,
                token: None,
                gh,
                problem,
            },
        }
    }

    /// The check of `token`: the cached pass if it is for the same token
    /// and fresh, else a new check.
    async fn check(
        &self,
        record: &HostRecord,
        origin: TokenOrigin,
        token: &Secret,
    ) -> Result<TokenCheck, String> {
        let key = record.key();
        {
            let state = self.lock();
            if let Some(check) = state.checks.get(&key)
                && check.origin == origin
                && check.token == *token
                && check.at.elapsed() < self.inner.config.check_ttl
            {
                return Ok(check.passed.clone());
            }
        }
        match github::check_token(&self.inner.http, &record.urls(), token).await {
            Ok(passed) => {
                self.lock().checks.insert(
                    key,
                    Check {
                        origin,
                        token: token.clone(),
                        passed: passed.clone(),
                        at: Instant::now(),
                    },
                );
                Ok(passed)
            }
            Err(e) => {
                let problem = e.to_string();
                tracing::info!(provider = %record.provider, host = %record.host, problem, "token check failed");
                self.lock().checks.remove(&key);
                Err(problem)
            }
        }
    }

    async fn status_of(&self, record: &HostRecord) -> HostStatus {
        let resolved = self.resolve(record, true).await;
        let mut status = HostStatus {
            provider: record.provider.clone(),
            provider_name: "GitHub".into(),
            host: record.host.clone(),
            web_url: record.web_url.clone(),
            api_url: record.api_url.clone(),
            origin: resolved.origin.map(wire),
            user: None,
            scopes: None,
            missing_scopes: Vec::new(),
            problem: resolved.problem,
            use_gh: record.use_gh,
            gh: resolved.gh,
            device_flow: self.client_id(record).is_some(),
            sign_in: None,
            sign_in_error: None,
            removable: !record.is_github_com(),
        };
        if let (Some(origin), Some(token)) = (resolved.origin, &resolved.token) {
            match self.check(record, origin, token).await {
                Ok(check) => {
                    status.user = Some(check.login);
                    status.scopes = check.scopes;
                    status.missing_scopes = check.missing;
                }
                Err(problem) => status.problem = Some(problem),
            }
        }
        let state = self.lock();
        status.sign_in = state.flows.get(&record.key()).map(|f| f.pending.clone());
        status.sign_in_error = state.flow_errors.get(&record.key()).cloned();
        status
    }

    /// One host's status.
    pub async fn status(&self, provider: &str, host: &str) -> Result<HostStatus, CodeHostError> {
        let record = self.record(provider, host)?;
        Ok(self.status_of(&record).await)
    }

    /// Every host's status, github.com first.
    pub async fn list(&self) -> CodeHostsList {
        let records = self.lock().hosts.clone();
        let mut hosts = Vec::with_capacity(records.len());
        for record in &records {
            hosts.push(self.status_of(record).await);
        }
        CodeHostsList {
            providers: Self::providers(),
            hosts,
        }
    }

    /// Add a host by what the user typed.
    pub async fn add(
        &self,
        provider: &str,
        address: &str,
        oauth_client_id: Option<String>,
    ) -> Result<HostStatus, CodeHostError> {
        if provider != GITHUB {
            return Err(CodeHostError::Unknown(format!(
                "Coqo doesn't know the code host provider `{provider}`"
            )));
        }
        let urls = HostUrls::parse(address).map_err(CodeHostError::Invalid)?;
        let client_id = oauth_client_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        if let Some(id) = &client_id
            && !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        {
            return Err(CodeHostError::Invalid(
                "An OAuth client id has only letters, digits, `-`, `_` and `.`".into(),
            ));
        }
        let record = HostRecord::github(urls, client_id);
        {
            let mut state = self.lock();
            if state.hosts.iter().any(|r| r.key() == record.key()) {
                return Err(CodeHostError::Invalid(format!(
                    "{} is already added",
                    record.host
                )));
            }
            state.hosts.push(record.clone());
        }
        self.save()?;
        tracing::info!(provider, host = %record.host, "code host added");
        self.changed();
        self.status(&record.provider, &record.host).await
    }

    /// Remove a host and Coqo's token for it.
    pub async fn remove(&self, provider: &str, host: &str) -> Result<(), CodeHostError> {
        let record = self.record(provider, host)?;
        if record.is_github_com() {
            return Err(CodeHostError::Invalid(
                "github.com can't be removed; sign out instead".into(),
            ));
        }
        self.forget_token(&record).await?;
        {
            let mut state = self.lock();
            state.hosts.retain(|r| r.key() != record.key());
            if let Some(flow) = state.flows.remove(&record.key()) {
                flow.task.abort();
            }
            state.checks.remove(&record.key());
            state.flow_errors.remove(&record.key());
        }
        self.save()?;
        tracing::info!(provider, host, "code host removed");
        self.changed();
        Ok(())
    }

    /// Delete Coqo's token for `record`. No keychain means no token.
    async fn forget_token(&self, record: &HostRecord) -> Result<(), CodeHostError> {
        let key = token_key(&record.provider, &record.host)?;
        match self.inner.secrets.delete(&key).await {
            Ok(_) | Err(SecretError::Unavailable(_)) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    async fn keep_token(
        &self,
        record: &HostRecord,
        token: Secret,
        check: TokenCheck,
    ) -> Result<(), CodeHostError> {
        let key = token_key(&record.provider, &record.host)?;
        self.inner.secrets.set(&key, token.clone()).await?;
        let mut state = self.lock();
        state.flow_errors.remove(&record.key());
        state.checks.insert(
            record.key(),
            Check {
                origin: TokenOrigin::Keychain,
                token,
                passed: check,
                at: Instant::now(),
            },
        );
        Ok(())
    }

    /// Check a pasted token with its host and keep it.
    pub async fn set_token(
        &self,
        provider: &str,
        host: &str,
        token: Secret,
    ) -> Result<HostStatus, CodeHostError> {
        let record = self.record(provider, host)?;
        let token = Secret::new(token.expose().trim());
        if token.is_empty() {
            return Err(CodeHostError::Invalid("Paste a token first".into()));
        }
        let check = github::check_token(&self.inner.http, &record.urls(), &token).await?;
        tracing::info!(provider, host, user = %check.login, "token pasted and checked");
        self.keep_token(&record, token, check).await?;
        self.changed();
        self.status(&record.provider, &record.host).await
    }

    /// Use gh's login for the host: check gh has one, then forget Coqo's.
    pub async fn use_gh(&self, provider: &str, host: &str) -> Result<HostStatus, CodeHostError> {
        let record = self.record(provider, host)?;
        let token = match self.inner.config.gh.token(host).await {
            GhToken::Token(token) => token,
            GhToken::Missing => {
                return Err(CodeHostError::Gh(
                    "The GitHub CLI (gh) is not installed. Install it and log in with `gh auth login`, or sign in here instead.".into(),
                ));
            }
            GhToken::LoggedOut => {
                return Err(CodeHostError::Gh(format!(
                    "gh is not logged in to {host}. Log in with `gh auth login --hostname {host}`, then try again."
                )));
            }
            GhToken::Failed(why) => return Err(CodeHostError::Gh(why)),
        };
        let check = self.check(&record, TokenOrigin::Gh, &token).await;
        if let Err(problem) = check {
            return Err(CodeHostError::Rejected(format!(
                "gh's token for {host}: {problem}"
            )));
        }
        self.forget_token(&record).await?;
        self.set_use_gh(&record, true)?;
        tracing::info!(provider, host, "using gh's login");
        self.changed();
        self.status(&record.provider, &record.host).await
    }

    fn set_use_gh(&self, record: &HostRecord, use_gh: bool) -> Result<(), CodeHostError> {
        {
            let mut state = self.lock();
            if let Some(r) = state.hosts.iter_mut().find(|r| r.key() == record.key()) {
                r.use_gh = use_gh;
            }
        }
        self.save()
    }

    /// Forget Coqo's token and stop using gh's. gh's own login stays.
    pub async fn sign_out(&self, provider: &str, host: &str) -> Result<HostStatus, CodeHostError> {
        let record = self.record(provider, host)?;
        self.forget_token(&record).await?;
        {
            let mut state = self.lock();
            if let Some(flow) = state.flows.remove(&record.key()) {
                flow.task.abort();
            }
            state.checks.remove(&record.key());
            state.flow_errors.remove(&record.key());
        }
        self.set_use_gh(&record, false)?;
        tracing::info!(provider, host, "signed out");
        self.changed();
        self.status(&record.provider, &record.host).await
    }

    /// Start the device flow: the code to enter. The daemon then polls
    /// until the user approves (the token is kept and the host checked),
    /// the code expires, or [`Self::cancel_sign_in`].
    pub async fn sign_in(
        &self,
        provider: &str,
        host: &str,
    ) -> Result<PendingSignIn, CodeHostError> {
        let record = self.record(provider, host)?;
        let Some(client_id) = self.client_id(&record) else {
            return Err(CodeHostError::DeviceFlowUnavailable(format!(
                "Signing in through the browser isn't set up for {host} yet. Paste a personal access token, or use gh's login."
            )));
        };
        let urls = record.urls();
        let code = github::request_device_code(&self.inner.http, &urls, &client_id).await?;
        let pending = PendingSignIn {
            user_code: code.user_code.clone(),
            verification_uri: code.verification_uri.clone(),
            expires_at_ms: now_ms().saturating_add(code.expires_in.saturating_mul(1000)),
        };
        let this = self.clone();
        let key = record.key();
        {
            // Spawned under the lock, so the flow is recorded before its
            // task can end and remove it.
            let mut state = self.lock();
            let task = tokio::spawn({
                let record = record.clone();
                async move {
                    let outcome = this.wait_for_approval(&record, &client_id, code).await;
                    let mut state = this.lock();
                    state.flows.remove(&record.key());
                    if let Err(e) = outcome {
                        tracing::info!(provider = %record.provider, host = %record.host, error = %e, "device sign-in failed");
                        state.flow_errors.insert(record.key(), e.to_string());
                    }
                    drop(state);
                    this.changed();
                }
            });
            let flow = Flow {
                pending: pending.clone(),
                task: task.abort_handle(),
            };
            if let Some(old) = state.flows.insert(key.clone(), flow) {
                old.task.abort();
            }
            state.flow_errors.remove(&key);
        }
        tracing::info!(provider, host, "device sign-in started");
        self.changed();
        Ok(pending)
    }

    async fn wait_for_approval(
        &self,
        record: &HostRecord,
        client_id: &str,
        code: github::DeviceCode,
    ) -> Result<(), CodeHostError> {
        let urls = record.urls();
        let config = &self.inner.config;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(code.expires_in);
        let mut interval = Duration::from_secs(code.interval).max(config.min_poll_interval);
        loop {
            if tokio::time::Instant::now() + interval > deadline {
                return Err(DeviceError::Expired.into());
            }
            tokio::time::sleep(interval).await;
            match github::poll_device_token(&self.inner.http, &urls, client_id, &code.device_code)
                .await
            {
                Ok(Poll::Pending) => {}
                Ok(Poll::SlowDown(next)) => {
                    interval = match next {
                        Some(secs) => Duration::from_secs(secs),
                        None => interval + config.slow_down_step,
                    }
                    .max(config.min_poll_interval);
                }
                Ok(Poll::Token(token)) => {
                    let check = github::check_token(&self.inner.http, &urls, &token).await?;
                    tracing::info!(provider = %record.provider, host = %record.host, user = %check.login, "device sign-in approved");
                    return self.keep_token(record, token, check).await;
                }
                // A dropped connection: try again on the next tick.
                Err(DeviceError::Http(HttpError::Network { .. } | HttpError::Timeout(_))) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Stop a device flow.
    pub async fn cancel_sign_in(
        &self,
        provider: &str,
        host: &str,
    ) -> Result<HostStatus, CodeHostError> {
        let record = self.record(provider, host)?;
        if let Some(flow) = self.lock().flows.remove(&record.key()) {
            flow.task.abort();
        }
        self.changed();
        self.status(&record.provider, &record.host).await
    }

    async fn token_for(&self, provider: &str, host: &str) -> Result<Secret, AuthError> {
        let record = self.record(provider, host).map_err(|_| {
            if provider == GITHUB {
                AuthError::UnknownHost {
                    provider: provider.to_owned(),
                    host: host.to_owned(),
                }
            } else {
                AuthError::UnknownProvider {
                    provider: provider.to_owned(),
                }
            }
        })?;
        let resolved = self.resolve(&record, false).await;
        match (resolved.token, resolved.problem) {
            (Some(token), _) => Ok(token),
            (None, Some(problem)) => Err(AuthError::Failed(problem)),
            (None, None) => Err(AuthError::SignedOut {
                provider: provider.to_owned(),
                host: host.to_owned(),
            }),
        }
    }

    async fn host_infos(&self) -> Vec<HostInfo> {
        let records = self.lock().hosts.clone();
        let mut infos = Vec::with_capacity(records.len());
        for record in &records {
            let resolved = self.resolve(record, false).await;
            // Who the token is for, checked now if not yet (the inbox
            // searches as that user).
            let user = match (resolved.origin, &resolved.token) {
                (Some(origin), Some(token)) => self
                    .check(record, origin, token)
                    .await
                    .ok()
                    .map(|c| c.login),
                _ => None,
            };
            infos.push(HostInfo {
                provider: record.provider.clone(),
                host: record.host.clone(),
                web_url: record.web_url.clone(),
                api_url: record.api_url.clone(),
                origin: resolved.origin,
                user,
            });
        }
        infos
    }
}

impl TokenSource for CodeHosts {
    fn token<'a>(
        &'a self,
        provider: &'a str,
        host: &'a str,
    ) -> BoxFuture<'a, Result<Secret, AuthError>> {
        Box::pin(self.token_for(provider, host))
    }

    fn hosts(&self) -> BoxFuture<'_, Result<Vec<HostInfo>, AuthError>> {
        Box::pin(async move { Ok(self.host_infos().await) })
    }

    fn rejected<'a>(&'a self, provider: &'a str, host: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let removed = self
                .lock()
                .checks
                .remove(&(provider.to_owned(), host.to_owned()))
                .is_some();
            if removed {
                self.changed();
            }
        })
    }
}

fn load_hosts(path: &Path) -> Vec<HostRecord> {
    let mut hosts = match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<HostsFile>(&bytes) {
            Ok(file) => file.hosts,
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "the code hosts file is not valid; starting with github.com only");
                Vec::new()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            tracing::warn!(file = %path.display(), error = %e, "cannot read the code hosts file");
            Vec::new()
        }
    };
    hosts.retain(|r| r.provider == GITHUB);
    let mut seen = std::collections::HashSet::new();
    hosts.retain(|r| seen.insert(r.key()));
    if let Some(i) = hosts.iter().position(HostRecord::is_github_com) {
        let github_com = hosts.remove(i);
        hosts.insert(0, github_com);
    } else {
        hosts.insert(0, HostRecord::github(HostUrls::github_com(), None));
    }
    hosts
}

fn save_hosts(path: &Path, file: &HostsFile) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_vec_pretty(file).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}
