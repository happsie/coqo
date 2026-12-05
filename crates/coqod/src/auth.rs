// SPDX-License-Identifier: Apache-2.0

//! Who may attach to the daemon (PLAN §9, ADR 0007).
//!
//! Three checks, in order:
//!
//! 1. **The runtime directory** is the user's own and private
//!    ([`coqo_client::RuntimeDir`]), checked in [`daemon::acquire`].
//! 2. **Peer credentials:** every accepted connection must come from the
//!    daemon's own uid ([`admit_peer`]). Others are dropped before a byte
//!    is read.
//! 3. **Session tokens:** `coqo/hello` must carry a token [`Auth`] knows.
//!    The daemon token (random, per daemon start, in `coqod.token`) grants
//!    [`Scope::Daemon`]; one-time tokens from [`Auth::issue_ticket`] grant
//!    one agent session in one workspace to one connection at a time, for
//!    `coqod mcp` (ADR 0012, ADR 0048). There are no reusable session
//!    tokens.
//!
//! Closing an agent session ([`Auth::revoke_session`]) also closes the
//! connections attached with its scope ([`Authenticator::revoked`]). A
//! revocation ends what came before it: a token issued for the session
//! after it, when the session was reopened, works (#832).
//!
//! Connections let in by a one-time token are `coqod mcp` bridges; while
//! they last they count as the session's attached editor tools
//! ([`Auth::attachments`], #201).
//!
//! [`daemon::acquire`]: crate::daemon::acquire

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use coqo_client::{RuntimeDir, TOKEN_FILE};
use coqo_protocol::{Admission, Authenticator, Revoked, Scope, SessionToken, Unauthorized};
use nix::fcntl::{OFlag, renameat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Random bytes per token (256 bits).
const TOKEN_BYTES: usize = 32;

/// A fresh random token: 32 bytes from the OS, hex-encoded.
pub fn generate_token() -> io::Result<SessionToken> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes)?;
    let mut hex = String::with_capacity(TOKEN_BYTES * 2);
    for b in bytes {
        let _ = write!(hex, "{b:02x}");
    }
    Ok(SessionToken::new(hex))
}

/// How long a one-time token from [`Auth::issue_ticket`] stays valid by
/// default: an ACP agent starts its MCP servers within a few seconds of
/// `session/new` (ADR 0005 measured 1-2 s; with the Claude adapter, the
/// bridge redeems its token 0.5-0.9 s after it is issued, ADR 0012).
pub const TICKET_TTL: Duration = Duration::from_secs(60);

/// How long a one-time token is valid again once the connection that
/// redeemed it closed, while its session is open (ADR 0048): long enough
/// for an agent to restart its MCP server (Claude Code's `/mcp reconnect`
/// launches the bridge again at once; a bridge redeems its token within a
/// second of its start), short enough that a copy read off a command line
/// is worth little.
pub const REARM_WINDOW: Duration = Duration::from_secs(15);

/// An agent session: (workspace, session).
pub type SessionKey = (String, String);

/// How many `coqod mcp` bridges each agent session has attached.
pub type Attachments = HashMap<SessionKey, usize>;

/// The tokens the daemon accepts. Cheap to clone; clones share the table.
#[derive(Clone)]
pub struct Auth {
    inner: Arc<Mutex<Tokens>>,
    /// The bridges attached now, per session ([`Self::attachments`]).
    attached: Arc<watch::Sender<Attachments>>,
}

struct Tokens {
    daemon: SessionToken,
    tickets: Vec<Ticket>,
    next_ticket: u64,
    /// Per agent session, what the connections admitted with its scope
    /// since its last revocation wait on ([`Tokens::revocation`]). Revoking
    /// the session cancels and removes it; the next admission starts a new
    /// one. Entries no connection waits on any more are pruned.
    ///
    /// Each is tagged with when the ticket its connections were admitted
    /// with was issued (Unix milliseconds), so a revocation that is
    /// processed late ([`Auth::revoke_session_through`]) leaves the
    /// connections of a later reopen alone.
    scopes: HashMap<SessionKey, Vec<(i64, Arc<CancellationToken>)>>,
}

/// A one-time token. It lets in one `coqo/hello` while it is armed; that
/// connection then holds it, and while it does the token lets in nobody.
/// When that connection closes, the token is armed again for
/// [`REARM_WINDOW`], so the agent can restart the bridge (ADR 0048).
/// Revoking the session drops it, armed or held.
struct Ticket {
    id: u64,
    token: SessionToken,
    scope: Scope,
    issued: Instant,
    /// When it was issued, Unix milliseconds: what a late revocation
    /// compares ([`Auth::revoke_session_through`]).
    issued_ms: i64,
    /// Valid until then; `None` while a connection holds it.
    armed_until: Option<Instant>,
}

impl Ticket {
    fn live(&self, now: Instant) -> bool {
        self.armed_until.is_none_or(|until| until > now)
    }

    fn armed(&self, now: Instant) -> bool {
        self.armed_until.is_some_and(|until| until > now)
    }
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tokens = self.lock();
        f.debug_struct("Auth")
            .field("tickets", &tokens.tickets.len())
            .finish_non_exhaustive()
    }
}

/// Now, in Unix milliseconds.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn session_scope(workspace: impl Into<String>, session: impl Into<String>) -> Scope {
    Scope::Session {
        workspace: workspace.into(),
        session: session.into(),
    }
}

fn is_session(scope: &Scope, workspace: &str, session: &str) -> bool {
    matches!(scope, Scope::Session { workspace: w, session: s } if w == workspace && s == session)
}

impl Auth {
    /// A table with a fresh random daemon token and no one-time tokens.
    pub fn generate() -> io::Result<Self> {
        Ok(Self::with_daemon_token(generate_token()?))
    }

    /// A table whose daemon token is `token`.
    pub fn with_daemon_token(token: SessionToken) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Tokens {
                daemon: token,
                tickets: Vec::new(),
                next_ticket: 0,
                scopes: HashMap::new(),
            })),
            attached: Arc::new(watch::channel(HashMap::new()).0),
        }
    }

    /// How many `coqod mcp` bridges each agent session has attached: the
    /// connections let in by its one-time tokens that are still open.
    /// Sessions with none are left out.
    pub fn attachments(&self) -> watch::Receiver<Attachments> {
        self.attached.subscribe()
    }

    fn lock(&self) -> MutexGuard<'_, Tokens> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The daemon token, which grants [`Scope::Daemon`]. Written to
    /// `coqod.token`; never log it.
    pub fn daemon_token(&self) -> SessionToken {
        self.lock().daemon.clone()
    }

    /// Issue a **one-time** token for one agent session in one workspace:
    /// what the agents service hands `coqod mcp` (ADR 0012). It grants
    /// [`Scope::Session`] to the first `coqo/hello` that presents it
    /// ([`Authenticator::admit`]) within `ttl`: the router refuses that
    /// connection every route that does not open to session tokens, and
    /// keeps the rest to that workspace ([`coqo_protocol::Access`]). The connection keeps the scope until it closes or
    /// the session is revoked. Once it closes, the token lets in one more
    /// connection within [`REARM_WINDOW`], unless the session was revoked:
    /// the agent restarted its MCP server (ADR 0048).
    ///
    /// Agent adapters may put an MCP server's environment on a command line
    /// (ADR 0005), where other local users can read it. A token that is held
    /// within seconds, by one connection at a time, and that only same-user
    /// processes could present at all (the socket's directory and peer
    /// checks), is worth little there.
    pub fn issue_ticket(
        &self,
        workspace: impl Into<String>,
        session: impl Into<String>,
        ttl: Duration,
    ) -> io::Result<SessionToken> {
        let token = generate_token()?;
        let issued = Instant::now();
        let mut tokens = self.lock();
        let id = tokens.next_ticket;
        tokens.next_ticket += 1;
        tokens.tickets.retain(|t| t.live(issued));
        tokens.tickets.push(Ticket {
            id,
            token: token.clone(),
            scope: session_scope(workspace, session),
            issued,
            issued_ms: now_ms(),
            armed_until: Some(issued + ttl),
        });
        Ok(token)
    }

    /// End `session` in `workspace` (when the agent session closes): the
    /// one-time tokens issued for it so far stop working for good (held
    /// ones are not armed again), and the connections attached with its
    /// scope so far are closed. Returns how many tokens there were.
    ///
    /// It ends only what came before it: a session can be reopened, and the
    /// one-time tokens issued for it then let its bridge in as usual (#832).
    pub fn revoke_session(&self, workspace: &str, session: &str) -> usize {
        self.revoke_session_through(workspace, session, i64::MAX)
    }

    /// [`Self::revoke_session`] for a close that happened at `through`
    /// (Unix milliseconds), however late it is processed: it ends only the
    /// tokens issued, and the connections admitted with tokens issued, up to
    /// then. What a reopen since issued stays valid, so a close the daemon
    /// follows late cannot drop the new start's token.
    pub fn revoke_session_through(&self, workspace: &str, session: &str, through: i64) -> usize {
        let mut tokens = self.lock();
        let before = tokens.tickets.len();
        tokens
            .tickets
            .retain(|t| !(is_session(&t.scope, workspace, session) && t.issued_ms <= through));
        let removed = before - tokens.tickets.len();
        // Under the same lock as admissions: a connection is either let in
        // before this, and closed by it, or after, with a token issued
        // after it.
        let key = (workspace.to_owned(), session.to_owned());
        if let Some(generations) = tokens.scopes.get_mut(&key) {
            generations.retain(|(issued_ms, connections)| {
                let ended = *issued_ms <= through;
                if ended {
                    connections.cancel();
                }
                !ended
            });
            if generations.is_empty() {
                tokens.scopes.remove(&key);
            }
        }
        removed
    }

    fn authenticate_at(
        &self,
        token: Option<&SessionToken>,
        now: Instant,
    ) -> Result<Scope, Unauthorized> {
        self.lock()
            .redeem(token, now, false)
            .map(|(scope, _)| scope)
    }
}

impl Tokens {
    /// The scope `token` grants at `now`, and the one-time token it is. With
    /// `hold`, the caller holds that token until it calls [`Auth::release`];
    /// without, the token is used up.
    fn redeem(
        &mut self,
        token: Option<&SessionToken>,
        now: Instant,
        hold: bool,
    ) -> Result<(Scope, Option<(u64, i64)>), Unauthorized> {
        let Some(token) = token else {
            return Err(Unauthorized(format!(
                "coqod requires a session token: send the one in `{TOKEN_FILE}` in its runtime \
                 directory (coqo-client does this; this client may be too old)"
            )));
        };
        self.tickets.retain(|t| t.live(now));
        // `==` on tokens is constant-time; check every entry so the time
        // does not depend on which one matches either.
        let scope = (*token == self.daemon).then_some(Scope::Daemon);
        let mut ticket = None;
        for (i, t) in self.tickets.iter().enumerate() {
            if t.token == *token && t.armed(now) && scope.is_none() && ticket.is_none() {
                ticket = Some(i);
            }
        }
        if let Some(i) = ticket {
            let ticket = &mut self.tickets[i];
            // How long agents take to start their MCP servers, to check
            // `TICKET_TTL` against (ADR 0012).
            tracing::debug!(
                age = ?now.saturating_duration_since(ticket.issued),
                "one-time token redeemed"
            );
            let redeemed = (ticket.scope.clone(), Some((ticket.id, ticket.issued_ms)));
            if hold {
                // Held now: nobody else gets in with it.
                ticket.armed_until = None;
            } else {
                // Nothing would release it: used up.
                self.tickets.swap_remove(i);
            }
            return Ok(redeemed);
        }
        scope.map(|s| (s, None)).ok_or_else(|| {
            Unauthorized(
                "invalid session token (if coqod restarted, reconnect to pick up its new token; \
                 the one-time tokens coqod gives `coqod mcp` let in one connection, shortly \
                 after it starts or after its last connection closed)"
                    .to_owned(),
            )
        })
    }

    /// What a connection admitted now with `scope` waits on: it resolves
    /// when the session is next revoked ([`Auth::revoke_session`]), and
    /// never for [`Scope::Daemon`]. Take it under the same lock as the
    /// admission, so no revocation falls between the two.
    fn revocation(&mut self, scope: &Scope, issued_ms: i64) -> Revoked {
        let Scope::Session { workspace, session } = scope else {
            return Box::pin(std::future::pending());
        };
        // Forget the sessions whose connections have all closed.
        self.scopes.retain(|_, generations| {
            generations.retain(|(_, t)| Arc::strong_count(t) > 1);
            !generations.is_empty()
        });
        let key = (workspace.clone(), session.clone());
        let generations = self.scopes.entry(key).or_default();
        let revoked = match generations.iter().find(|(ms, _)| *ms == issued_ms) {
            Some((_, t)) => Arc::clone(t),
            None => {
                let t = Arc::new(CancellationToken::new());
                generations.push((issued_ms, Arc::clone(&t)));
                t
            }
        };
        Box::pin(async move { revoked.cancelled().await })
    }
}

impl Auth {
    /// The connection holding one-time token `id` closed at `now`: arm it
    /// again for [`REARM_WINDOW`]. A token its session's revocation dropped
    /// stays gone.
    fn release(&self, id: u64, now: Instant) {
        let mut tokens = self.lock();
        if let Some(t) = tokens
            .tickets
            .iter_mut()
            .find(|t| t.id == id && t.armed_until.is_none())
        {
            t.armed_until = Some(now + REARM_WINDOW);
            tracing::debug!("one-time token armed again: its connection closed");
        }
    }
}

impl Authenticator for Auth {
    fn authenticate(&self, token: Option<&SessionToken>) -> Result<Scope, Unauthorized> {
        self.authenticate_at(token, Instant::now())
    }

    fn admit(&self, token: Option<&SessionToken>) -> Result<Admission, Unauthorized> {
        let (scope, ticket, revoked) = {
            let mut tokens = self.lock();
            let (scope, ticket) = tokens.redeem(token, Instant::now(), true)?;
            let revoked = tokens.revocation(
                &scope,
                ticket.map_or_else(now_ms, |(_, issued_ms)| issued_ms),
            );
            (scope, ticket, revoked)
        };
        let revoked: Revoked = match (&scope, ticket) {
            (Scope::Session { workspace, session }, Some((ticket, _))) => {
                // A bridge: attached, and holding its token, for as long as
                // the server holds this.
                let key = (workspace.clone(), session.clone());
                let attached = Attached::new(self, key, ticket);
                Box::pin(async move {
                    let _attached = attached;
                    revoked.await;
                })
            }
            _ => revoked,
        };
        Ok(Admission { scope, revoked })
    }

    /// Resolves when `scope`'s session is next revoked: a revocation before
    /// this call does not count.
    fn revoked(&self, scope: &Scope) -> Revoked {
        self.lock().revocation(scope, now_ms())
    }
}

/// One attached bridge, counted in [`Auth::attachments`] and holding its
/// one-time token until dropped.
struct Attached {
    auth: Auth,
    key: SessionKey,
    ticket: u64,
}

impl Attached {
    fn new(auth: &Auth, key: SessionKey, ticket: u64) -> Self {
        auth.attached
            .send_modify(|t| *t.entry(key.clone()).or_default() += 1);
        Self {
            auth: auth.clone(),
            key,
            ticket,
        }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        // Armed again before the count drops, so whoever waits for the
        // detach can use the token.
        self.auth.release(self.ticket, Instant::now());
        self.auth.attached.send_modify(|t| {
            if let Some(n) = t.get_mut(&self.key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    t.remove(&self.key);
                }
            }
        });
    }
}

/// Write the daemon token to `coqod.token` (`0600`): to a temporary file
/// first, then renamed into place, all relative to the verified directory.
/// Only call with the single-instance lock held.
pub fn write_token_file(dir: &RuntimeDir, token: &SessionToken) -> Result<()> {
    let tmp = format!("{TOKEN_FILE}.tmp");
    let path = dir.path().join(TOKEN_FILE);
    // A leftover from a daemon that crashed mid-write; we hold the lock.
    match unlinkat(dir, tmp.as_str(), UnlinkatFlags::NoRemoveDir) {
        Ok(()) | Err(nix::errno::Errno::ENOENT) => {}
        Err(e) => return Err(e).with_context(|| format!("cannot replace {}", path.display())),
    }
    let mut file = dir
        .open_file(
            &tmp,
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL,
            0o600,
        )
        .with_context(|| format!("cannot create {}", path.display()))?;
    // The umask can only remove bits, but be explicit.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .and_then(|()| writeln!(file, "{}", token.expose()))
        .and_then(|()| file.sync_all())
        .with_context(|| format!("cannot write {}", path.display()))?;
    renameat(dir, tmp.as_str(), dir, TOKEN_FILE)
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Remove `coqod.token` on shutdown, so a stale token does not linger.
pub fn remove_token_file(dir: &RuntimeDir) {
    match unlinkat(dir, TOKEN_FILE, UnlinkatFlags::NoRemoveDir) {
        Ok(()) | Err(nix::errno::Errno::ENOENT) => {}
        Err(e) => {
            tracing::warn!(file = %dir.path().join(TOKEN_FILE).display(), error = %e, "cannot remove the token file");
        }
    }
}

/// Why a connection was refused before the handshake.
#[derive(Debug, thiserror::Error)]
pub enum PeerRejected {
    /// The peer runs as another user.
    #[error("connection from uid {uid} (pid {pid:?}) rejected: coqod serves only uid {allowed}")]
    OtherUser {
        /// The peer's uid.
        uid: u32,
        /// The peer's pid, where the OS reports it.
        pid: Option<i32>,
        /// The daemon's uid.
        allowed: u32,
    },
    /// The OS could not say who the peer is.
    #[error("connection rejected: cannot read its peer credentials: {0}")]
    Unknown(io::Error),
}

/// Let in only peers running as `allowed` (`SO_PEERCRED` on Linux,
/// `getpeereid` on macOS).
pub fn admit_peer(stream: &UnixStream, allowed: u32) -> Result<(), PeerRejected> {
    let cred = stream.peer_cred().map_err(PeerRejected::Unknown)?;
    if cred.uid() == allowed {
        Ok(())
    } else {
        Err(PeerRejected::OtherUser {
            uid: cred.uid(),
            pid: cred.pid(),
            allowed,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt as _;

    use coqo_client::current_uid;

    use super::*;

    #[test]
    fn tokens_are_random_hex() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn missing_and_wrong_tokens_are_rejected() {
        let auth = Auth::generate().unwrap();
        let e = auth.authenticate(None).unwrap_err();
        assert!(e.0.contains(TOKEN_FILE), "{e:?}");
        assert!(auth.authenticate(Some(&SessionToken::new("x"))).is_err());
        let daemon = auth.daemon_token();
        assert!(!e.0.contains(daemon.expose()));
        assert_eq!(auth.authenticate(Some(&daemon)), Ok(Scope::Daemon));
    }

    #[test]
    fn session_tokens_are_scoped_and_revocable() {
        let auth = Auth::generate().unwrap();
        let a = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let b = auth.issue_ticket("ws-b", "s-2", TICKET_TTL).unwrap();
        let scope = auth.authenticate(Some(&a)).unwrap();
        assert!(scope.allows_workspace("ws-a"));
        assert!(!scope.allows_workspace("ws-b"));
        assert!(scope.require_daemon("daemon/shutdown").is_err());
        assert_eq!(auth.revoke_session("ws-b", "s-2"), 1);
        assert!(auth.authenticate(Some(&b)).is_err());
        // The daemon token is not revocable this way.
        assert_eq!(auth.revoke_session("ws-a", "s-1"), 0);
        assert!(auth.authenticate(Some(&auth.daemon_token())).is_ok());
    }

    #[test]
    fn tickets_work_once_and_expire() {
        let auth = Auth::generate().unwrap();
        let ticket = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        assert_eq!(ticket.expose().len(), 64);
        let scope = auth.authenticate(Some(&ticket)).unwrap();
        assert_eq!(scope, session_scope("ws-a", "s-1"));
        // Spent.
        assert!(auth.authenticate(Some(&ticket)).is_err());

        let ticket = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let later = Instant::now() + TICKET_TTL + Duration::from_secs(1);
        assert!(auth.authenticate_at(Some(&ticket), later).is_err());
        // An expired ticket is forgotten, not just refused.
        assert!(auth.authenticate(Some(&ticket)).is_err());
        assert!(format!("{auth:?}").contains("tickets: 0"), "{auth:?}");
    }

    /// A bridge's connection, as the server holds it: its admission.
    fn connect(auth: &Auth, token: &SessionToken) -> Result<Admission, Unauthorized> {
        auth.admit(Some(token))
    }

    fn rejected(auth: &Auth, token: &SessionToken, at: Instant) -> bool {
        auth.lock().redeem(Some(token), at, true).is_err()
    }

    #[test]
    fn a_ticket_lets_in_one_connection_at_a_time_and_again_briefly_after_it_closes() {
        let auth = Auth::generate().unwrap();
        let ticket = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let first = connect(&auth, &ticket).unwrap();
        assert_eq!(first.scope, session_scope("ws-a", "s-1"));
        // Never while a connection holds it, however soon.
        assert!(rejected(&auth, &ticket, Instant::now()));
        assert!(connect(&auth, &ticket).is_err());

        // The agent restarted the server: the old bridge's connection
        // closed, and the new one gets in with the same token.
        let closed = Instant::now();
        drop(first);
        let second = connect(&auth, &ticket).unwrap();
        assert_eq!(second.scope, session_scope("ws-a", "s-1"));
        assert!(rejected(&auth, &ticket, Instant::now()));
        drop(second);

        // Past the window it is gone for good, not just refused.
        let late = closed + REARM_WINDOW + REARM_WINDOW;
        assert!(rejected(&auth, &ticket, late));
        assert!(connect(&auth, &ticket).is_err());
        assert!(format!("{auth:?}").contains("tickets: 0"), "{auth:?}");
    }

    #[test]
    fn the_window_opens_only_when_the_connection_closes() {
        let auth = Auth::generate().unwrap();
        let ticket = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let held = connect(&auth, &ticket).unwrap();
        // Held long past the first TTL, it is still the connection's, and
        // still refused to anyone else.
        let much_later = Instant::now() + TICKET_TTL + REARM_WINDOW;
        assert!(rejected(&auth, &ticket, much_later));
        assert!(format!("{auth:?}").contains("tickets: 1"), "{auth:?}");
        drop(held);
        // Armed from the close: its old TTL does not matter.
        assert!(connect(&auth, &ticket).is_ok());
    }

    #[test]
    fn a_closed_sessions_ticket_never_comes_back() {
        let auth = Auth::generate().unwrap();
        // Revoked while a bridge holds it: the close does not re-arm it.
        let held = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let bridge = connect(&auth, &held).unwrap();
        // Armed after a close, then revoked within the window.
        let armed = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        drop(connect(&auth, &armed).unwrap());
        // Another session's ticket is not affected.
        let other = auth.issue_ticket("ws-a", "s-2", TICKET_TTL).unwrap();

        assert_eq!(auth.revoke_session("ws-a", "s-1"), 2);
        drop(bridge);
        for token in [&held, &armed] {
            assert!(connect(&auth, token).is_err());
        }
        assert!(connect(&auth, &other).is_ok());
    }

    #[test]
    fn plain_authentication_uses_a_ticket_up() {
        // Only `admit` holds a ticket (and the server releases it when the
        // connection closes); `authenticate` has nobody to release it.
        let auth = Auth::generate().unwrap();
        let ticket = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        assert!(auth.authenticate(Some(&ticket)).is_ok());
        assert!(connect(&auth, &ticket).is_err());
        assert!(format!("{auth:?}").contains("tickets: 0"), "{auth:?}");
    }

    #[tokio::test]
    async fn a_bridge_counts_as_attached_until_its_connection_closes() {
        let auth = Auth::generate().unwrap();
        let key = ("ws-a".to_owned(), "s-1".to_owned());
        let ticket = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let bridge = connect(&auth, &ticket).unwrap();
        let _not_a_bridge = connect(&auth, &auth.daemon_token()).unwrap();
        assert_eq!(auth.attachments().borrow().get(&key), Some(&1));
        drop(bridge);
        assert!(auth.attachments().borrow().is_empty());
    }

    #[test]
    fn revoking_a_session_drops_its_unused_tickets() {
        let auth = Auth::generate().unwrap();
        let mine = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let other = auth.issue_ticket("ws-a", "s-2", TICKET_TTL).unwrap();
        let also_mine = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        assert_eq!(auth.revoke_session("ws-a", "s-1"), 2);
        assert!(auth.authenticate(Some(&mine)).is_err());
        assert!(auth.authenticate(Some(&also_mine)).is_err());
        assert!(auth.authenticate(Some(&other)).is_ok());
    }

    #[tokio::test]
    async fn revoking_a_session_resolves_its_revoked_future() {
        let auth = Auth::generate().unwrap();
        let a = auth.revoked(&session_scope("ws-a", "s-1"));
        let b = auth.revoked(&session_scope("ws-a", "s-2"));
        let daemon = auth.revoked(&Scope::Daemon);
        auth.revoke_session("ws-a", "s-1");
        tokio::time::timeout(Duration::from_secs(5), a)
            .await
            .expect("s-1 revoked");
        let pending = tokio::time::timeout(Duration::from_millis(50), async {
            tokio::select! {
                () = b => "s-2",
                () = daemon => "daemon",
            }
        })
        .await;
        assert!(pending.is_err(), "{pending:?}");
    }

    /// Whether `revoked` has resolved, without waiting for it.
    fn resolved(revoked: &mut Revoked) -> bool {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        revoked.as_mut().poll(&mut cx).is_ready()
    }

    #[test]
    fn a_reopened_sessions_new_ticket_lets_its_bridge_in() {
        let auth = Auth::generate().unwrap();
        let old = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let mut before = connect(&auth, &old).unwrap();
        let unused = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        assert!(!resolved(&mut before.revoked));

        // Closed: what it had is cut off and refused.
        auth.revoke_session("ws-a", "s-1");
        assert!(resolved(&mut before.revoked));
        drop(before);
        assert!(connect(&auth, &old).is_err());
        assert!(connect(&auth, &unused).is_err());

        // Reopened: the token for its next start lets the bridge in, and
        // the connection stays open.
        let new = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let mut after = connect(&auth, &new).unwrap();
        assert_eq!(after.scope, session_scope("ws-a", "s-1"));
        assert!(!resolved(&mut after.revoked));
        assert_eq!(
            auth.attachments()
                .borrow()
                .get(&("ws-a".into(), "s-1".into())),
            Some(&1)
        );
        // Its restart works too (ADR 0048), and the old token stays dead.
        drop(after);
        let mut restarted = connect(&auth, &new).unwrap();
        assert!(!resolved(&mut restarted.revoked));
        assert!(connect(&auth, &old).is_err());

        // Closed again: cut off like the first time.
        auth.revoke_session("ws-a", "s-1");
        assert!(resolved(&mut restarted.revoked));
        drop(restarted);
        assert!(connect(&auth, &new).is_err());
    }

    #[test]
    fn a_close_processed_after_a_reopen_keeps_the_new_ticket() {
        let auth = Auth::generate().unwrap();
        let old = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        let mut before = connect(&auth, &old).unwrap();
        let unused = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        // The session closed now; the daemon follows the close late.
        let closed_at = now_ms();
        // Meanwhile it was reopened, and its next start got a ticket, issued
        // after the close (set apart explicitly: the clock is in
        // milliseconds).
        let new = auth.issue_ticket("ws-a", "s-1", TICKET_TTL).unwrap();
        for t in &mut auth.lock().tickets {
            t.issued_ms = if t.token == new {
                closed_at + 1
            } else {
                closed_at
            };
        }
        let mut after = connect(&auth, &new).unwrap();

        assert_eq!(auth.revoke_session_through("ws-a", "s-1", closed_at), 2);
        assert!(
            resolved(&mut before.revoked),
            "the old connection is cut off"
        );
        assert!(!resolved(&mut after.revoked), "the new one stays");
        assert!(connect(&auth, &old).is_err());
        assert!(connect(&auth, &unused).is_err());
        drop(after);
        assert!(connect(&auth, &new).is_ok(), "its restart still works");
    }

    #[test]
    fn revocations_leave_nothing_behind() {
        let auth = Auth::generate().unwrap();
        for session in ["s-1", "s-2", "s-3"] {
            let ticket = auth.issue_ticket("ws-a", session, TICKET_TTL).unwrap();
            let connection = connect(&auth, &ticket).unwrap();
            auth.revoke_session("ws-a", session);
            drop(connection);
        }
        // A session whose connections all closed is forgotten at the next
        // admission, revoked or not.
        let ticket = auth.issue_ticket("ws-a", "s-4", TICKET_TTL).unwrap();
        drop(connect(&auth, &ticket).unwrap());
        assert!(auth.lock().scopes.len() <= 1);
        let ticket = auth.issue_ticket("ws-a", "s-5", TICKET_TTL).unwrap();
        let _open = connect(&auth, &ticket).unwrap();
        let tokens = auth.lock();
        assert_eq!(
            tokens.scopes.keys().collect::<Vec<_>>(),
            [&("ws-a".to_owned(), "s-5".to_owned())]
        );
        assert_eq!(tokens.tickets.len(), 2, "s-4's armed again, s-5's held");
    }

    #[test]
    fn debug_does_not_print_tokens() {
        let auth = Auth::generate().unwrap();
        let ticket = auth.issue_ticket("ws", "s", TICKET_TTL).unwrap();
        let debug = format!("{auth:?}");
        assert!(!debug.contains(auth.daemon_token().expose()), "{debug}");
        assert!(!debug.contains(ticket.expose()), "{debug}");
    }

    #[test]
    fn token_file_is_private_and_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = RuntimeDir::create(&tmp.path().join("run")).unwrap();
        let first = generate_token().unwrap();
        write_token_file(&dir, &first).unwrap();
        let meta = std::fs::metadata(dir.path().join(TOKEN_FILE)).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_eq!(meta.uid(), current_uid());
        assert_eq!(dir.read_token().unwrap(), Some(first));

        let second = generate_token().unwrap();
        write_token_file(&dir, &second).unwrap();
        assert_eq!(dir.read_token().unwrap(), Some(second));

        remove_token_file(&dir);
        assert_eq!(dir.read_token().unwrap(), None);
        remove_token_file(&dir);
    }

    #[tokio::test]
    async fn peers_of_another_uid_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let _client = UnixStream::connect(&path).await.unwrap();
        let (stream, _) = listener.accept().await.unwrap();

        admit_peer(&stream, current_uid()).expect("our own uid is let in");
        // Connecting as another uid needs root; pretend the daemon runs as
        // someone else instead, which exercises the same comparison.
        let other = current_uid().wrapping_add(1);
        match admit_peer(&stream, other) {
            Err(PeerRejected::OtherUser { uid, allowed, .. }) => {
                assert_eq!(uid, current_uid());
                assert_eq!(allowed, other);
            }
            res => panic!("expected OtherUser, got {res:?}"),
        }
    }
}
