// SPDX-License-Identifier: Apache-2.0

//! The mod API (#928, ADR 0055 "Trust and permissions"): what a mod may ask
//! Coqo for over its stdio channel.
//!
//! - **The gate.** A request whose name is in
//!   [`ALLOWLIST`](coqo_protocol::modapi::ALLOWLIST) and whose permission
//!   the user granted is answered; anything else is
//!   [`MOD_FORBIDDEN`](codes::MOD_FORBIDDEN) before any handler runs,
//!   naming the method and the permission it needs
//!   ([`ModForbidden`]). The mod's log says so once per method and
//!   process, for its author.
//! - **Protocol methods and topics** go to the daemon's own router through
//!   an in-process connection with the daemon scope, one per mod process,
//!   opened on its first call: the mod is answered as the UI would be,
//!   and sees every workspace. Its `coqo/subscribe` to an allowlisted topic
//!   is passed on as it is: the server's subscription id, then
//!   `coqo/event` and `coqo/subscriptionEnded`. All of it ends when the
//!   process goes.
//! - **Mod-only methods** are served here: the keychain (`mod/secret*`) on
//!   the daemon's [`Secrets`], under the key `mod.<id>:<name>` only. Values
//!   are [`Secret`](coqo_protocol::Secret)s and never logged.
//! - **Limits:** [`MAX_IN_FLIGHT`] requests waiting for an answer (each
//!   until its answer is written to the mod, so a mod that doesn't read
//!   can't pile up answers) and [`MAX_SUBSCRIPTIONS`] subscriptions per
//!   process; over that, [`MOD_BUSY`](codes::MOD_BUSY). A subscription
//!   whose event doesn't fit in what may wait for the mod
//!   ([`EVENTS_QUEUED_BYTES`](super::EVENTS_QUEUED_BYTES)) ends as lagged:
//!   `coqo/subscriptionEnded` with `RESUME_GAP`, and a line in its log.
//!
//! - **Writes** (#938) are [`ModWrites`]'s: a router write's paths and
//!   options are checked after the gate grants it and before it goes on;
//!   the mod-only writes (`mod/writeFile`, questions, alerts) are served
//!   there. A refusal is `MOD_FORBIDDEN` with the reason, logged like the
//!   gate's.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use coqo_mods::Permission;
use coqo_protocol::methods::codes;
use coqo_protocol::modapi::{
    self, Allowed, AllowedKind, ModForbidden, SecretDeleteResult, SecretGetResult,
    SecretNameParams, SecretSetParams, SecretSetResult,
};
use coqo_protocol::modwire::LogLevel;
use coqo_protocol::subscription::{
    EventParams, SubscribeParams, SubscribeResult, SubscriptionEndedParams, SubscriptionId,
    UnsubscribeParams,
};
use coqo_protocol::{
    AnyTopic, Client, ClientConfig, ErrorObject, Method as _, NotificationMethod as _,
    ProtocolError, Server, SessionToken, Subscription, builtin,
};
use coqo_secrets::{SecretKey, Secrets};
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{OnceCell, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::conn::{Queued, human_bytes};
use super::{ModConn, ModHandler, ModLaunch, ModWrites, OwnSecrets};

/// Requests a mod process may have waiting for an answer at once.
pub const MAX_IN_FLIGHT: usize = 64;
/// Subscriptions a mod process may have at once.
pub const MAX_SUBSCRIPTIONS: usize = 32;

/// The daemon's [`Server`], which serves mods' calls: set once the daemon
/// built it, cleared when it stops serving. Cheap to clone.
///
/// A slot, because the server is built from the router the mod host is
/// part of; clearing it breaks that cycle, so a stopped daemon frees its
/// services (#859).
#[derive(Clone, Debug, Default)]
pub struct ApiServer(Arc<Mutex<Option<Server>>>);

impl ApiServer {
    /// Serve mods' calls with `server`.
    pub fn set(&self, server: Server) {
        *self.lock() = Some(server);
    }

    /// Stop serving new mod connections.
    pub fn clear(&self) {
        self.lock().take();
    }

    fn get(&self) -> Option<Server> {
        self.lock().clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Server>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What the gate makes of a request's name.
#[derive(Debug, PartialEq, Eq)]
enum Gate {
    /// An allowlisted method or mod-only method, granted.
    Call(&'static Allowed),
    /// `coqo/subscribe`; the topic is checked once the params are read.
    Subscribe,
    /// `coqo/unsubscribe`, of the mod's own subscriptions.
    Unsubscribe,
}

fn granted(launch: &ModLaunch, permission: &str) -> bool {
    launch.granted.iter().any(|p| p.id() == permission)
}

/// `MOD_FORBIDDEN` for `name`, which needs `permission` (`None`: not in
/// the mod API at all).
fn forbidden(name: &str, permission: Option<&str>) -> ErrorObject {
    let message = match permission {
        Some(p) => format!("`{name}` needs the `{p}` permission, which this mod wasn't granted"),
        None => format!("`{name}` isn't something a mod may call"),
    };
    ErrorObject::new(codes::MOD_FORBIDDEN, message).with_data(ModForbidden {
        method: name.to_owned(),
        permission: permission.map(str::to_owned),
    })
}

/// Check `name` (a request's method, or a topic with `topic`) against the
/// allowlist and the grant in `launch`.
fn check(name: &str, launch: &ModLaunch, topic: bool) -> Result<&'static Allowed, ErrorObject> {
    let Some(allowed) = modapi::allowed(name) else {
        return Err(forbidden(name, None));
    };
    // A topic where a method was asked for, or the other way round, isn't
    // in the mod API either.
    if (allowed.kind == AllowedKind::Topic) != topic {
        return Err(forbidden(name, None));
    }
    if !granted(launch, allowed.permission) {
        return Err(forbidden(name, Some(allowed.permission)));
    }
    Ok(allowed)
}

fn gate(method: &str, launch: &ModLaunch) -> Result<Gate, ErrorObject> {
    if method == builtin::Subscribe::NAME {
        return Ok(Gate::Subscribe);
    }
    if method == builtin::Unsubscribe::NAME {
        return Ok(Gate::Unsubscribe);
    }
    check(method, launch, false).map(Gate::Call)
}

/// The methods and topics `launch`'s grant opens, for `initialize`: the
/// allowlist's in its order, then `coqo/subscribe` and `coqo/unsubscribe`
/// when a topic is among them.
pub fn methods(launch: &ModLaunch) -> Vec<String> {
    let open: Vec<&Allowed> = modapi::ALLOWLIST
        .iter()
        .filter(|a| granted(launch, a.permission))
        .collect();
    let mut names: Vec<String> = open.iter().map(|a| a.name.to_owned()).collect();
    if open.iter().any(|a| a.kind == AllowedKind::Topic) {
        names.push(builtin::Subscribe::NAME.to_owned());
        names.push(builtin::Unsubscribe::NAME.to_owned());
    }
    names
}

/// The keychain key of mod `id`'s name `name`: `mod.<id>:<name>`. The id
/// is the namespace, so no name reaches another mod's keys or Coqo's own.
pub fn secret_key(id: &str, name: &str) -> Result<SecretKey, ErrorObject> {
    if let Some(problem) = modapi::secret_name_problem(name) {
        return Err(
            ErrorObject::new(codes::MOD_FORBIDDEN, problem).with_data(ModForbidden {
                method: name.to_owned(),
                permission: Some(Permission::Keychain.id().to_owned()),
            }),
        );
    }
    SecretKey::from_parts(&format!("mod.{id}"), name).map_err(|e| crate::secrets::error_object(&e))
}

/// Counts a process's requests waiting for an answer.
#[derive(Debug, Default)]
struct InFlight(Arc<AtomicUsize>);

/// One request waiting for its answer; dropping it ends the wait.
#[derive(Debug)]
struct Waiting(Arc<AtomicUsize>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl InFlight {
    /// Room for one more, or `None` at [`MAX_IN_FLIGHT`].
    fn enter(&self) -> Option<Waiting> {
        let before = self.0.fetch_add(1, Ordering::AcqRel);
        let waiting = Waiting(Arc::clone(&self.0));
        (before < MAX_IN_FLIGHT).then_some(waiting)
    }
}

/// A process's subscriptions: each one's topic and the task passing its
/// events on, plus those being set up.
#[derive(Debug, Default)]
struct Subs {
    live: HashMap<SubscriptionId, (String, JoinHandle<()>)>,
    starting: usize,
    /// Set when the process went: no new ones.
    ended: bool,
}

type SharedSubs = Arc<Mutex<Subs>>;

fn subs(table: &SharedSubs) -> std::sync::MutexGuard<'_, Subs> {
    table.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the API keeps for one mod process.
struct Session {
    conn: Arc<ModConn>,
    /// The in-process connection to the daemon's router, opened on the
    /// first call that needs it.
    client: OnceCell<Client>,
    /// The server side of that connection.
    serving: Mutex<Option<JoinHandle<()>>>,
    in_flight: InFlight,
    subs: SharedSubs,
    /// Methods refused once, so the log says it once.
    refused: Mutex<HashSet<String>>,
    /// Cancelled when the process went.
    ended: CancellationToken,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("conn", &self.conn)
            .field("in_flight", &self.in_flight.0.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Log that `method` was refused, the first time.
    fn refused(&self, method: &str, error: &ErrorObject) {
        let first = self
            .refused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(method.to_owned());
        if first {
            self.conn
                .log(LogLevel::Warn, &format!("Refused: {}", error.message));
        }
    }

    /// The connection to the router, opened the first time.
    async fn client(&self, api: &Api) -> Result<&Client, ErrorObject> {
        self.client
            .get_or_try_init(|| async {
                let stopping = || ErrorObject::internal("The daemon is stopping");
                let server = api.server.get().ok_or_else(stopping)?;
                let (ours, theirs) = tokio::io::duplex(1 << 20);
                let serving = tokio::spawn(async move {
                    if let Err(e) = server.serve(theirs).await {
                        tracing::debug!(target: "mod", error = %e, "a mod's connection ended");
                    }
                });
                {
                    let mut slot = self.serving.lock().unwrap_or_else(|e| e.into_inner());
                    if self.ended.is_cancelled() {
                        serving.abort();
                        return Err(stopping());
                    }
                    *slot = Some(serving);
                }
                let mut config =
                    ClientConfig::new(format!("mod {}", self.conn.id()), crate::daemon::BUILD);
                config.token = Some(api.token.clone());
                let (client, _notifications) = Client::connect(ours, config)
                    .await
                    .map_err(|e| ErrorObject::internal(format!("Can't reach the daemon: {e}")))?;
                Ok(client)
            })
            .await
    }

    /// The process went: end its subscriptions and its connection.
    async fn end(&self) {
        self.ended.cancel();
        let (tasks, topics) = {
            let mut table = subs(&self.subs);
            table.ended = true;
            let mut live: Vec<_> = table.live.drain().collect();
            live.sort_by_key(|(id, _)| id.0);
            let topics: Vec<String> = live.iter().map(|(_, (t, _))| t.clone()).collect();
            let tasks: Vec<JoinHandle<()>> = live.into_iter().map(|(_, (_, t))| t).collect();
            (tasks, topics)
        };
        for task in &tasks {
            task.abort();
        }
        // Each task drops its subscription as it ends.
        for task in tasks {
            let _ = task.await;
        }
        let serving = self
            .serving
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(serving) = serving {
            serving.abort();
            let _ = serving.await;
        }
        if !topics.is_empty() {
            let n = topics.len();
            let s = if n == 1 { "" } else { "s" };
            self.conn.log(
                LogLevel::Info,
                &format!("Ended {n} subscription{s}: {}", topics.join(", ")),
            );
        }
    }
}

/// Serves mods' requests: the gate, the router and the keychain. The
/// `api` of the host's [`ModDispatch`](super::ModDispatch).
#[derive(Debug)]
pub struct ModApi(Arc<Api>);

#[derive(Debug)]
struct Api {
    server: ApiServer,
    /// The daemon token, for the in-process connections' daemon scope.
    token: SessionToken,
    secrets: Secrets,
    /// The writes: path checks and the mod-only writes.
    writes: Arc<ModWrites>,
    /// Where the names of mods' own keychain entries are recorded (#1018).
    own: OwnSecrets,
    /// By the address of each process's [`ModConn`], which the session
    /// holds, so it can't be reused while the session lives.
    sessions: Arc<Mutex<HashMap<usize, Arc<Session>>>>,
}

impl ModApi {
    /// An API that answers mods through `server`, with the daemon token
    /// `token`, and keeps their keys in `secrets`.
    pub fn new(server: ApiServer, token: SessionToken, secrets: Secrets) -> Self {
        Self(Arc::new(Api {
            server,
            token,
            secrets,
            writes: Arc::default(),
            own: OwnSecrets::default(),
            sessions: Arc::default(),
        }))
    }

    /// Record the names of mods' own keychain entries through `own`.
    #[must_use]
    pub fn with_own_secrets(mut self, own: OwnSecrets) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("the API isn't shared yet")
            .own = own;
        self
    }

    /// Serve the writes (#938) through `writes`.
    #[must_use]
    pub fn with_writes(mut self, writes: Arc<ModWrites>) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("the API isn't shared yet")
            .writes = writes;
        self
    }
}

impl Api {
    /// The session of `conn`'s process, made on its first request.
    fn session(&self, conn: &Arc<ModConn>) -> Arc<Session> {
        let key = Arc::as_ptr(conn) as usize;
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(session) = sessions.get(&key) {
            return Arc::clone(session);
        }
        let session = Arc::new(Session {
            conn: Arc::clone(conn),
            client: OnceCell::new(),
            serving: Mutex::new(None),
            in_flight: InFlight::default(),
            subs: SharedSubs::default(),
            refused: Mutex::new(HashSet::new()),
            ended: CancellationToken::new(),
        });
        sessions.insert(key, Arc::clone(&session));
        let (all, ending) = (Arc::clone(&self.sessions), Arc::clone(&session));
        tokio::spawn(async move {
            ending.conn.closed().await;
            all.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            ending.end().await;
        });
        session
    }

    /// `coqo/subscribe` to an allowlisted topic, passed on as it is.
    async fn subscribe(
        &self,
        session: &Arc<Session>,
        params: Option<Value>,
        answered: oneshot::Receiver<()>,
    ) -> Result<Value, ErrorObject> {
        let mut p: SubscribeParams = parse(builtin::Subscribe::NAME, params)?;
        if let Err(e) = check(&p.topic, session.conn.launch(), true) {
            session.refused(&p.topic, &e);
            return Err(e);
        }
        // What the harness keeps is never searched (#1025).
        p.params = match self.writes.topic_params(&p.topic, p.params).await {
            Ok(params) => params,
            Err(e) => {
                session.refused(&p.topic, &e);
                return Err(e);
            }
        };
        {
            let mut table = subs(&session.subs);
            if table.ended {
                return Err(ErrorObject::internal("The mod is stopping"));
            }
            if table.live.len() + table.starting >= MAX_SUBSCRIPTIONS {
                return Err(ErrorObject::new(
                    codes::MOD_BUSY,
                    format!("It has {MAX_SUBSCRIPTIONS} subscriptions already"),
                ));
            }
            table.starting += 1;
        }
        let subscribed = match session.client(self).await {
            Ok(client) => client
                .subscribe_raw(&p.topic, p.params, p.since)
                .await
                .map_err(rpc_error),
            Err(e) => Err(e),
        };
        let mut table = subs(&session.subs);
        table.starting -= 1;
        let subscription = subscribed?;
        if table.ended {
            return Err(ErrorObject::internal("The mod is stopping"));
        }
        let id = subscription.id();
        let result = SubscribeResult {
            subscription: id,
            head: subscription.head(),
        };
        let task = tokio::spawn(forward(
            Arc::clone(&session.conn),
            Arc::clone(&session.subs),
            subscription,
            p.topic.clone(),
            answered,
        ));
        table.live.insert(id, (p.topic, task));
        to_value(result)
    }

    /// The mod-only methods.
    async fn own(
        &self,
        session: &Session,
        name: &str,
        params: Option<Value>,
    ) -> Result<Value, ErrorObject> {
        let id = session.conn.id();
        let secret_error = |e: coqo_secrets::SecretError| crate::secrets::error_object(&e);
        match name {
            modapi::SecretGet::NAME => {
                let p: SecretNameParams = parse(name, params)?;
                let key = secret_key(id, &p.name)?;
                // Code an agent started reads no secret (#1019).
                if session.conn.launch().by_agent {
                    return Err(ErrorObject::new(
                        codes::MOD_FORBIDDEN,
                        "An agent started this process (mod_restart), so the mod's secrets are \
                         withheld until the user restarts it in Settings → Mods",
                    )
                    .with_data(ModForbidden {
                        method: name.to_owned(),
                        permission: Some(Permission::Keychain.id().to_owned()),
                    }));
                }
                let value = self.secrets.get(&key).await.map_err(secret_error)?;
                to_value(SecretGetResult { value })
            }
            modapi::SecretSet::NAME => {
                let p: SecretSetParams = parse(name, params)?;
                let key = secret_key(id, &p.name)?;
                // Recorded first, so Remove can find every entry it wrote.
                self.own.record(id, &p.name).await?;
                self.secrets
                    .set(&key, p.value)
                    .await
                    .map_err(secret_error)?;
                to_value(SecretSetResult {})
            }
            modapi::SecretDelete::NAME => {
                let p: SecretNameParams = parse(name, params)?;
                let key = secret_key(id, &p.name)?;
                let deleted = self.secrets.delete(&key).await.map_err(secret_error)?;
                self.own.forget(id, &p.name).await;
                to_value(SecretDeleteResult { deleted })
            }
            other => match self
                .writes
                .call(&session.conn, other, params.as_ref())
                .await
            {
                Some(result) => result,
                None => Err(ErrorObject::internal(format!(
                    "`{other}` is allowlisted but not served"
                ))),
            },
        }
    }
}

/// Pass a subscription's events to the mod, after the answer that gave it
/// its id; then say it ended, unless the mod unsubscribed or went. An
/// event that doesn't fit in what may wait for the mod ends it as lagged.
async fn forward(
    conn: Arc<ModConn>,
    table: SharedSubs,
    mut subscription: Subscription<AnyTopic>,
    topic: String,
    answered: oneshot::Receiver<()>,
) {
    if answered.await.is_err() {
        return;
    }
    let id = subscription.id();
    let error = loop {
        // Where the mod may resume: the last event it was given.
        let resume_from = subscription.resume_from();
        match subscription.next().await {
            Some(Ok(event)) => {
                let params = EventParams {
                    subscription: id,
                    seq: event.seq,
                    event: event.event,
                };
                let params = to_value(params).unwrap_or(Value::Null);
                if conn.notify_event(builtin::Event::NAME, params) == Queued::Behind {
                    let waiting = human_bytes(conn.events_limit());
                    conn.log(
                        LogLevel::Warn,
                        &format!(
                            "Ended the subscription to {topic}: the mod fell behind reading \
                             its stdin (over {waiting} was waiting for it)"
                        ),
                    );
                    break Some(rpc_error(ProtocolError::Lagged { resume_from }));
                }
            }
            Some(Err(e)) => break Some(rpc_error(e)),
            None => break None,
        }
    };
    subs(&table).live.remove(&id);
    let ended = SubscriptionEndedParams {
        subscription: id,
        error,
    };
    conn.notify(
        builtin::SubscriptionEnded::NAME,
        to_value(ended).unwrap_or(Value::Null),
    );
}

fn parse<P: DeserializeOwned>(method: &str, params: Option<Value>) -> Result<P, ErrorObject> {
    serde_json::from_value(params.unwrap_or(Value::Null))
        .map_err(|e| ErrorObject::invalid_params(format!("invalid params for {method}: {e}")))
}

fn to_value(v: impl Serialize) -> Result<Value, ErrorObject> {
    serde_json::to_value(v).map_err(|e| ErrorObject::internal(e.to_string()))
}

/// The router's answer as the mod gets it.
fn rpc_error(e: ProtocolError) -> ErrorObject {
    match e {
        ProtocolError::Rpc(e) => e,
        ProtocolError::Lagged { resume_from } => ErrorObject::new(
            coqo_protocol::codes::RESUME_GAP,
            format!("The mod fell behind; subscribe again with `since: {resume_from}`"),
        ),
        other => ErrorObject::internal(format!("The daemon couldn't answer: {other}")),
    }
}

impl ModHandler for ModApi {
    fn methods(&self, launch: &ModLaunch) -> Vec<String> {
        methods(launch)
    }

    fn connected(&self, conn: &Arc<ModConn>) {
        self.0.writes.connected(conn);
    }

    fn disconnected(&self, conn: &Arc<ModConn>) {
        self.0.writes.disconnected(conn);
    }

    /// Answer `method` from the mod of `conn`. The gate's refusals are
    /// answered at once, before anything runs.
    fn request(
        &self,
        conn: &Arc<ModConn>,
        method: String,
        params: Option<Value>,
    ) -> BoxFuture<'static, Result<Value, ErrorObject>> {
        let session = self.0.session(conn);
        let gate = match gate(&method, conn.launch()) {
            Ok(gate) => gate,
            Err(e) => {
                session.refused(&method, &e);
                return Box::pin(std::future::ready(Err(e)));
            }
        };
        let Some(waiting) = session.in_flight.enter() else {
            let busy = ErrorObject::new(
                codes::MOD_BUSY,
                format!("{MAX_IN_FLIGHT} calls are already waiting for an answer"),
            );
            return Box::pin(std::future::ready(Err(busy)));
        };
        // The slot is the request's until its answer is written: a mod
        // that doesn't read has at most this many answers waiting.
        conn.hold_until_answered(waiting);
        // A subscription's events follow its answer.
        let answered = (gate == Gate::Subscribe).then(|| conn.after_answer());
        let api = Arc::clone(&self.0);
        Box::pin(async move {
            match gate {
                Gate::Call(allowed) => {
                    let answer = match allowed.kind {
                        AllowedKind::Mod => api.own(&session, allowed.name, params).await,
                        _ => {
                            // A write's paths and options, before it goes on;
                            // the `fs/*` writes are served there, through
                            // handles (#1072).
                            match api.writes.check(allowed, params.as_ref()).await {
                                Err(e) => Err(e),
                                Ok(Some(served)) => Ok(served),
                                Ok(None) => {
                                    let client = session.client(&api).await?;
                                    client
                                        .request_raw(allowed.name, params)
                                        .await
                                        .map_err(rpc_error)
                                }
                            }
                        }
                    };
                    if let Err(e) = &answer
                        && e.code == codes::MOD_FORBIDDEN
                    {
                        session.refused(allowed.name, e);
                    }
                    answer
                }
                Gate::Subscribe => {
                    let answered = answered.expect("taken for a subscription");
                    api.subscribe(&session, params, answered).await
                }
                Gate::Unsubscribe => {
                    let p: UnsubscribeParams = parse(builtin::Unsubscribe::NAME, params)?;
                    let found = subs(&session.subs).live.remove(&p.subscription);
                    Ok(Value::Bool(found.is_some_and(|(_, task)| {
                        // Dropping the subscription ends it on the server.
                        task.abort();
                        true
                    })))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests;
