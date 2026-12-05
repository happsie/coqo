// SPDX-License-Identifier: Apache-2.0

//! One mod process's JSON-RPC channel (ADR 0055, "coqod ↔ mod: stdio"):
//! newline-delimited JSON-RPC 2.0 on its stdin and stdout.
//!
//! A [`ModConn`] is made for each new process (each restart gets a new
//! one). coqod sends requests ([`ModConn::call`], [`ModConn::request`]) and
//! notifications ([`ModConn::notify`]); what the mod sends goes to the
//! host's [`ModHandler`], except `log`, which goes to the mod's log.
//!
//! On stdout:
//!
//! - a line over [`MAX_LINE_BYTES`] is a **protocol violation**, and so is a
//!   response to a request coqod never sent: the host kills the process and
//!   restarts it as a crash;
//! - a line that isn't a JSON-RPC message (a stray `console.log`) goes to
//!   the log as `stdout` and is dropped;
//! - a late answer to a request that timed out is dropped.
//!
//! The host's `initialize` holds the channel once answered
//! ([`ModConn::call_holding`]): nothing the mod wrote after its answer is
//! read until the host has registered the process, so what the mod asks
//! first is handled with the process already found by its id (#1010).

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coqo_kernel::ChildIo;
use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::ModLogSource;
use coqo_protocol::modwire::{self, LogLevel, LogParams, MAX_LINE_BYTES};
use coqo_protocol::{
    ErrorObject, Id, Message, Method, Notification, NotificationMethod, Request, Response,
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::ModLaunch;
use super::modlog::ModLog;

/// What a mod asks of coqod, and what coqod learns about its processes:
/// the seam the views, events and commands (#927) and the API allowlist
/// (#928) fill. Every method has a default, so each fills only its part.
///
/// Calls come from the host's tasks: keep them short, and spawn for work
/// that waits.
pub trait ModHandler: Send + Sync + fmt::Debug {
    /// The protocol methods `initialize` lists in `methods`, for `launch`.
    fn methods(&self, _launch: &ModLaunch) -> Vec<String> {
        Vec::new()
    }

    /// The view tree primitives `initialize` lists in `primitives`.
    fn primitives(&self) -> Vec<String> {
        Vec::new()
    }

    /// A process finished its handshake: the mod is running, and `conn`
    /// takes requests and notifications.
    fn connected(&self, _conn: &Arc<ModConn>) {}

    /// The process of `conn` is gone: it exited, crashed, was killed or
    /// stopped. A restart brings a new one through [`Self::connected`].
    fn disconnected(&self, _conn: &Arc<ModConn>) {}

    /// A request from the mod. The answer is written back to it.
    fn request(
        &self,
        _conn: &Arc<ModConn>,
        method: String,
        _params: Option<Value>,
    ) -> BoxFuture<'static, Result<Value, ErrorObject>> {
        Box::pin(std::future::ready(Err(ErrorObject::method_not_found(
            &method,
        ))))
    }

    /// A notification from the mod, other than `log`.
    fn notification(&self, conn: &Arc<ModConn>, method: String, _params: Option<Value>) {
        tracing::debug!(target: "mod", id = %conn.id(), %method, "notification nobody handles");
    }
}

/// Handles nothing: every request is `METHOD_NOT_FOUND`. The API's slot of
/// [`ModDispatch`](super::ModDispatch) until #928 fills it.
#[derive(Debug, Default)]
pub struct NoHandler;

impl ModHandler for NoHandler {}

/// Why a call to a mod didn't give a result.
#[derive(Clone, Debug, PartialEq)]
pub enum CallError {
    /// The process is gone (or its stdin was closed).
    Closed,
    /// No answer in time.
    Timeout(Duration),
    /// The mod answered with an error.
    Error(ErrorObject),
    /// The mod's result doesn't have the method's shape.
    BadResult(String),
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("the mod isn't running"),
            Self::Timeout(after) => write!(f, "no answer within {}", human(*after)),
            Self::Error(e) => write!(f, "it answered with an error: {}", e.message),
            Self::BadResult(e) => write!(f, "its answer isn't valid: {e}"),
        }
    }
}

impl CallError {
    /// As a protocol error, to pass on to a client:
    /// [`MOD_NOT_RUNNING`](mcodes::MOD_NOT_RUNNING),
    /// [`MOD_TIMEOUT`](mcodes::MOD_TIMEOUT), the mod's own error, or
    /// `INTERNAL_ERROR` for a result of the wrong shape.
    pub fn into_error(self) -> ErrorObject {
        match self {
            Self::Closed => ErrorObject::new(mcodes::MOD_NOT_RUNNING, "The mod isn't running"),
            Self::Timeout(after) => ErrorObject::new(
                mcodes::MOD_TIMEOUT,
                format!("The mod didn't answer within {}", human(after)),
            ),
            Self::Error(e) => e,
            Self::BadResult(e) => {
                ErrorObject::internal(format!("The mod's answer isn't valid: {e}"))
            }
        }
    }
}

/// `1 s`, `250 ms`: a duration for people.
pub(crate) fn human(d: Duration) -> String {
    if d >= Duration::from_secs(1) && d.subsec_millis() == 0 {
        format!("{} s", d.as_secs())
    } else {
        format!("{} ms", d.as_millis())
    }
}

/// A request waiting for its answer.
struct Waiting {
    answer: oneshot::Sender<Result<Value, ErrorObject>>,
    /// Once the answer is delivered, nothing more is read from the mod
    /// until this resolves ([`ModConn::call_holding`]).
    hold: Option<oneshot::Receiver<()>>,
}

/// Requests waiting for their answer; `None` once the channel closed.
type Pending = Option<HashMap<i64, Waiting>>;

/// One mod process's JSON-RPC channel. Cheap to share as `Arc`.
pub struct ModConn {
    launch: Arc<ModLaunch>,
    instance: u32,
    /// The mod's log, for what Coqo says about this process.
    log: Arc<ModLog>,
    out: mpsc::UnboundedSender<String>,
    pending: Mutex<Pending>,
    next_id: AtomicI64,
    /// Cancelled when stdout ended: the process is gone or going.
    closed: CancellationToken,
    /// Cancelled to close the mod's stdin.
    close_stdin: CancellationToken,
    /// Set by a handler while it takes a request ([`Self::after_answer`]):
    /// fired once the answer is written.
    answered: Mutex<Option<oneshot::Sender<()>>>,
    /// Requests for a user's gesture (`view/event`, `command/run`) waiting
    /// for the mod's answer ([`Self::answering_gesture`]).
    gestures: AtomicUsize,
}

/// The requests that carry a user's gesture to the mod: what it does
/// while it answers one, it does for the user.
const GESTURES: &[&str] = &["view/event", "command/run"];

/// Counts one gesture request while it waits for its answer.
struct Gesture<'a>(&'a AtomicUsize);

impl<'a> Gesture<'a> {
    fn enter(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::AcqRel);
        Self(count)
    }
}

impl Drop for Gesture<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl fmt::Debug for ModConn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModConn")
            .field("id", &self.launch.id)
            .field("instance", &self.instance)
            .field("closed", &self.closed.is_cancelled())
            .finish_non_exhaustive()
    }
}

/// Where a connection reports to.
pub(crate) struct Wiring {
    pub(crate) log: Arc<ModLog>,
    pub(crate) handler: Arc<dyn ModHandler>,
    /// A protocol violation: the instance and why.
    pub(crate) violations: mpsc::UnboundedSender<(u32, String)>,
}

impl ModConn {
    /// Take over a new process's stdin and stdout.
    pub(crate) fn spawn(launch: Arc<ModLaunch>, io: ChildIo, wiring: Wiring) -> Arc<Self> {
        let (out, rx) = mpsc::unbounded_channel();
        let conn = Arc::new(Self {
            launch,
            instance: io.instance,
            log: Arc::clone(&wiring.log),
            out,
            pending: Mutex::new(Some(HashMap::new())),
            next_id: AtomicI64::new(1),
            closed: CancellationToken::new(),
            close_stdin: CancellationToken::new(),
            answered: Mutex::new(None),
            gestures: AtomicUsize::new(0),
        });
        tokio::spawn(write_lines(io.stdin, rx, conn.close_stdin.clone()));
        tokio::spawn(read_lines(Arc::clone(&conn), io.stdout, wiring));
        conn
    }

    /// The mod's id.
    pub fn id(&self) -> &str {
        &self.launch.id
    }

    /// What it was started with: its folder, manifest and granted
    /// permissions.
    pub fn launch(&self) -> &Arc<ModLaunch> {
        &self.launch
    }

    /// Which process of the mod this is: 0 for the first, then one more
    /// per restart.
    pub fn instance(&self) -> u32 {
        self.instance
    }

    /// Add a line to the mod's log (`mods/log`) as Coqo's own: something
    /// coqod did with what the mod sent, for the mod's author.
    pub fn log(&self, level: LogLevel, text: &str) {
        self.log.coqo(level, text);
    }

    /// For a [`ModHandler::request`] to call before it returns: resolves
    /// once the answer to that request is written to the mod, so what must
    /// follow the answer (a subscription's events) can wait for it.
    pub fn after_answer(&self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        *self.answered.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        rx
    }

    /// Whether the process is gone (its stdout ended).
    pub fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    /// Resolves once the process is gone.
    pub async fn closed(&self) {
        self.closed.cancelled().await;
    }

    /// Whether the mod is answering a user's gesture now: a `view/event`
    /// or `command/run` waits for its answer. What it asks for meanwhile
    /// (a proposed edit) is for the user who clicked.
    pub fn answering_gesture(&self) -> bool {
        self.gestures.load(Ordering::Acquire) > 0
    }

    /// Send a request and wait up to `timeout` for its answer.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        self.request_holding(method, params, timeout, None).await
    }

    /// [`Self::request`]; with `hold`, nothing the mod sends after the
    /// answer is read until `hold` resolves (sent or dropped).
    async fn request_holding(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        hold: Option<oneshot::Receiver<()>>,
    ) -> Result<Value, CallError> {
        let _gesture = GESTURES
            .contains(&method)
            .then(|| Gesture::enter(&self.gestures));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending();
            let Some(pending) = pending.as_mut() else {
                return Err(CallError::Closed);
            };
            pending.insert(id, Waiting { answer: tx, hold });
        }
        let sent = self.send(&Message::Request(Request {
            id: Id::Number(id),
            method: method.to_owned(),
            params: Some(params),
        }));
        if !sent {
            self.forget(id);
            return Err(CallError::Closed);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(e))) => Err(CallError::Error(e)),
            Ok(Err(_)) => Err(CallError::Closed),
            Err(_) => {
                self.forget(id);
                Err(CallError::Timeout(timeout))
            }
        }
    }

    /// [`Self::request`], typed.
    pub async fn call<M: Method>(
        &self,
        params: M::Params,
        timeout: Duration,
    ) -> Result<M::Result, CallError> {
        self.call_with::<M>(params, timeout, None).await
    }

    /// [`Self::call`], and once the answer is in, read nothing more from
    /// the mod until `hold` resolves (sent or dropped): the handshake's
    /// `initialize`, so the host registers the process before anything the
    /// mod sends after its answer is handled. If the call fails, nothing is
    /// held.
    pub(crate) async fn call_holding<M: Method>(
        &self,
        params: M::Params,
        timeout: Duration,
        hold: oneshot::Receiver<()>,
    ) -> Result<M::Result, CallError> {
        self.call_with::<M>(params, timeout, Some(hold)).await
    }

    async fn call_with<M: Method>(
        &self,
        params: M::Params,
        timeout: Duration,
        hold: Option<oneshot::Receiver<()>>,
    ) -> Result<M::Result, CallError> {
        let params =
            serde_json::to_value(params).map_err(|e| CallError::BadResult(e.to_string()))?;
        let result = self.request_holding(M::NAME, params, timeout, hold).await?;
        serde_json::from_value(result).map_err(|e| CallError::BadResult(e.to_string()))
    }

    /// Send a notification. `false` when the channel is closed.
    pub fn notify(&self, method: &str, params: Value) -> bool {
        self.send(&Message::Notification(Notification {
            method: method.to_owned(),
            params: Some(params),
        }))
    }

    /// [`Self::notify`], typed.
    pub fn notify_typed<N: NotificationMethod>(&self, params: N::Params) -> bool {
        match serde_json::to_value(params) {
            Ok(params) => self.notify(N::NAME, params),
            Err(e) => {
                tracing::warn!(target: "mod", id = %self.id(), method = N::NAME, error = %e, "can't serialize a notification");
                false
            }
        }
    }

    /// Close the mod's stdin: no more messages reach it.
    pub(crate) fn close_stdin(&self) {
        self.close_stdin.cancel();
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn forget(&self, id: i64) {
        if let Some(pending) = self.pending().as_mut() {
            pending.remove(&id);
        }
    }

    fn send(&self, message: &Message) -> bool {
        if self.close_stdin.is_cancelled() {
            return false;
        }
        match serde_json::to_string(message) {
            Ok(line) => self.out.send(line).is_ok(),
            Err(e) => {
                tracing::warn!(target: "mod", id = %self.id(), error = %e, "can't serialize a message");
                false
            }
        }
    }

    /// Stdout ended: fail what is waiting, and refuse new requests.
    fn close(&self) {
        // Dropping the senders answers every waiting call with `Closed`.
        self.pending().take();
        self.closed.cancel();
    }

    /// One line from the mod: `Ok(Some(hold))` when nothing more may be
    /// read until `hold` resolves; `Err` is a protocol violation.
    fn receive(
        self: &Arc<Self>,
        line: &[u8],
        wiring: &Wiring,
    ) -> Result<Option<oneshot::Receiver<()>>, String> {
        let message = serde_json::from_slice::<Value>(line)
            .ok()
            .and_then(|v| serde_json::from_value::<Message>(v).ok());
        let Some(message) = message else {
            let text = String::from_utf8_lossy(line);
            wiring.log.push(ModLogSource::Stdout, None, &text);
            return Ok(None);
        };
        match message {
            Message::Response(Response { id, outcome }) => {
                let sent = match id {
                    Some(Id::Number(n)) if n >= 1 && n < self.next_id.load(Ordering::Relaxed) => n,
                    other => {
                        let id = other.map_or_else(|| "null".to_owned(), |id| id.to_string());
                        return Err(format!("it answered a request Coqo never sent (id {id})"));
                    }
                };
                let waiting = self.pending().as_mut().and_then(|p| p.remove(&sent));
                match waiting {
                    Some(Waiting { answer, hold }) => {
                        // A call that gave up meanwhile holds nothing.
                        if answer.send(outcome).is_ok() {
                            return Ok(hold);
                        }
                    }
                    // Answered after its call gave up, or twice: dropped.
                    None => {
                        tracing::debug!(target: "mod", id = %self.id(), request = sent, "late answer dropped");
                    }
                }
            }
            Message::Notification(Notification { method, params })
                if method == modwire::Log::NAME =>
            {
                match params.map(serde_json::from_value::<LogParams>) {
                    Some(Ok(p)) => wiring
                        .log
                        .push(ModLogSource::Mod, Some(p.level), &p.message),
                    _ => wiring.log.coqo(
                        LogLevel::Warn,
                        "It sent a `log` notification without `level` and `message`",
                    ),
                }
            }
            Message::Notification(Notification { method, params }) => {
                wiring.handler.notification(self, method, params);
            }
            Message::Request(Request { id, method, params }) => {
                let answer = wiring.handler.request(self, method, params);
                // Requests are read one at a time, so this is the handler's
                // for this request.
                let answered = self
                    .answered
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                let conn = Arc::clone(self);
                tokio::spawn(async move {
                    let outcome = answer.await;
                    conn.send(&Message::Response(Response {
                        id: Some(id),
                        outcome,
                    }));
                    if let Some(answered) = answered {
                        let _ = answered.send(());
                    }
                });
            }
        }
        Ok(None)
    }
}

/// Write each message as one line until the channel or stdin closes; then
/// drop stdin, which closes it.
async fn write_lines(
    mut stdin: ChildStdin,
    mut rx: mpsc::UnboundedReceiver<String>,
    close: CancellationToken,
) {
    loop {
        let line = tokio::select! {
            biased;
            line = rx.recv() => line,
            () = close.cancelled() => None,
        };
        let Some(mut line) = line else { break };
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
}

/// What [`read_line`] found.
#[derive(Debug, PartialEq, Eq)]
enum Line {
    /// A line, in the buffer.
    Text,
    /// A line longer than the limit.
    TooLong,
    /// The end of the stream.
    End,
}

/// Read one line (without `\n`, or `\r\n`) into `buf`, keeping at most
/// `max` bytes of it.
async fn read_line<R>(reader: &mut R, buf: &mut Vec<u8>, max: usize) -> std::io::Result<Line>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    buf.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                Line::End
            } else {
                Line::Text
            });
        }
        let (take, done) = match available.iter().position(|&b| b == b'\n') {
            Some(at) => (at, true),
            None => (available.len(), false),
        };
        if buf.len() + take > max {
            return Ok(Line::TooLong);
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(take + usize::from(done));
        if done {
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Line::Text);
        }
    }
}

async fn read_lines(conn: Arc<ModConn>, stdout: ChildStdout, wiring: Wiring) {
    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut buf = Vec::new();
    loop {
        let violation = match read_line(&mut reader, &mut buf, MAX_LINE_BYTES).await {
            Ok(Line::End) => break,
            Ok(Line::TooLong) => Some("it wrote a line over 4 MiB on stdout".to_owned()),
            Ok(Line::Text) if buf.iter().all(u8::is_ascii_whitespace) => None,
            Ok(Line::Text) => match conn.receive(&buf, &wiring) {
                Ok(Some(hold)) => {
                    // Released, or dropped by a host that moved on.
                    let _ = hold.await;
                    None
                }
                Ok(None) => None,
                Err(why) => Some(why),
            },
            Err(e) => {
                tracing::debug!(target: "mod", id = %conn.id(), error = %e, "reading stdout failed");
                break;
            }
        };
        if let Some(why) = violation {
            let _ = wiring.violations.send((conn.instance, why));
            break;
        }
    }
    conn.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lines(input: &[u8], max: usize) -> Vec<(Line, Vec<u8>)> {
        let mut reader = BufReader::with_capacity(4, input);
        let mut buf = Vec::new();
        let mut out = Vec::new();
        loop {
            let line = read_line(&mut reader, &mut buf, max).await.unwrap();
            let stop = line != Line::Text;
            out.push((line, buf.clone()));
            if stop {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn lines_are_split_and_bounded() {
        let got = lines(b"one\r\ntwo\nlast", 8).await;
        assert_eq!(
            got,
            [
                (Line::Text, b"one".to_vec()),
                (Line::Text, b"two".to_vec()),
                (Line::Text, b"last".to_vec()),
                (Line::End, Vec::new()),
            ]
        );
        // Exactly the limit is fine; one more byte is not.
        assert_eq!(
            lines(b"12345678\n", 8).await[0],
            (Line::Text, b"12345678".to_vec())
        );
        assert_eq!(lines(b"123456789\n", 8).await[0].0, Line::TooLong);
    }

    #[test]
    fn durations_for_people() {
        assert_eq!(human(Duration::from_secs(10)), "10 s");
        assert_eq!(human(Duration::from_millis(250)), "250 ms");
        assert_eq!(human(Duration::from_millis(1500)), "1500 ms");
    }
}
