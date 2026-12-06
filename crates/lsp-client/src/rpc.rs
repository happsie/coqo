// SPDX-License-Identifier: Apache-2.0

//! JSON-RPC 2.0 over a language server's stdio, with LSP's
//! `Content-Length` framing.
//!
//! [`Connection::start`] runs a reader and a writer task. Responses go to the
//! request waiting for them; requests and notifications from the server come
//! out of the [`Incoming`] channel. A request future dropped before its
//! response arrives (superseded, or its caller gone) tells the server with
//! `$/cancelRequest`, so it can stop working on it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::log::{Direction, ServerLog};

/// The largest message accepted from a server (a workspace's symbols, a
/// huge file's semantic tokens).
const MAX_MESSAGE: usize = 256 << 20;

/// LSP's `RequestCancelled`.
pub const REQUEST_CANCELLED: i64 = -32800;
/// LSP's `ContentModified`: the result would be stale.
pub const CONTENT_MODIFIED: i64 = -32801;
/// JSON-RPC's `MethodNotFound`.
pub const METHOD_NOT_FOUND: i64 = -32601;

/// A JSON-RPC error object.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{message} ({code})")]
pub struct RpcError {
    /// The code.
    pub code: i64,
    /// The message.
    pub message: String,
    /// Extra data.
    pub data: Option<Value>,
}

impl RpcError {
    /// An error with `code` and `message`.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// Why a request got no result.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CallError {
    /// The server answered with an error.
    #[error("the server failed: {0}")]
    Rpc(RpcError),
    /// The server cancelled it, or said its result would be stale.
    #[error("the server cancelled the request")]
    Cancelled,
    /// The connection closed first (the server exited).
    #[error("the server exited")]
    Closed,
    /// The result did not parse.
    #[error("the server's answer did not parse: {0}")]
    Malformed(String),
}

/// A message from the server that is not a response.
#[derive(Debug)]
pub enum Incoming {
    /// A request: answer it with [`Connection::respond`].
    Request {
        /// Its id.
        id: Value,
        /// The method.
        method: String,
        /// The params (`null` when absent).
        params: Value,
    },
    /// A notification.
    Notification {
        /// The method.
        method: String,
        /// The params (`null` when absent).
        params: Value,
    },
}

/// Requests waiting for their answer; `None` once the stream ended. A
/// request looks whether it closed and registers in one step, under this
/// lock, so it never registers after the reader failed what was waiting
/// (#1083).
type Pending = Arc<Mutex<Option<HashMap<i64, oneshot::Sender<Result<Value, CallError>>>>>>;

/// One side of a JSON-RPC connection.
#[derive(Debug)]
pub struct Connection {
    out: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    next_id: AtomicI64,
    closed: CancellationToken,
    /// Where every message both ways is written (#516).
    log: Option<Arc<ServerLog>>,
    /// Where a request pauses on its way in, for tests that close the
    /// connection right there (#1083).
    #[cfg(test)]
    seam: Mutex<Option<Seam>>,
}

/// A request pausing: it says it got there, then waits to go on.
#[cfg(test)]
#[derive(Debug)]
struct Seam {
    reached: oneshot::Sender<()>,
    go: oneshot::Receiver<()>,
}

fn frame(msg: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(msg).unwrap_or_default();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    out
}

/// Read one framed message; `None` at the end of the stream.
pub async fn read_message<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> std::io::Result<Option<Value>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.unwrap_or_default();
    if length > MAX_MESSAGE {
        return Err(std::io::Error::other(format!(
            "a {length}-byte message is over the limit"
        )));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Write one framed message.
pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, msg: &Value) -> std::io::Result<()> {
    w.write_all(&frame(msg)).await?;
    w.flush().await
}

impl Connection {
    /// Run a connection over `reader` and `writer`: the server's stdout and
    /// stdin.
    pub fn start<R, W>(reader: R, writer: W) -> (Arc<Self>, mpsc::UnboundedReceiver<Incoming>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::start_logged(reader, writer, None)
    }

    /// [`start`](Self::start), writing every message both ways to `log`.
    pub fn start_logged<R, W>(
        reader: R,
        writer: W,
        log: Option<Arc<ServerLog>>,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<Incoming>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let conn = Arc::new(Self {
            out: out_tx,
            pending: Arc::new(Mutex::new(Some(HashMap::new()))),
            next_id: AtomicI64::new(1),
            closed: CancellationToken::new(),
            log: log.clone(),
            #[cfg(test)]
            seam: Mutex::default(),
        });
        let closed = conn.closed.clone();
        tokio::spawn(async move {
            let mut writer = writer;
            loop {
                tokio::select! {
                    msg = out_rx.recv() => {
                        let Some(bytes) = msg else { break };
                        if writer.write_all(&bytes).await.is_err() || writer.flush().await.is_err() {
                            break;
                        }
                    }
                    () = closed.cancelled() => break,
                }
            }
        });
        let pending = Arc::clone(&conn.pending);
        let closed = conn.closed.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            loop {
                match read_message(&mut reader).await {
                    Ok(Some(msg)) => {
                        if let Some(log) = &log {
                            log.message(Direction::Received, &msg);
                        }
                        dispatch(msg, &pending, &in_tx);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        tracing::debug!(error = %e, "language server stream failed");
                        break;
                    }
                }
            }
            let waiting = pending.lock().unwrap_or_else(|e| e.into_inner()).take();
            closed.cancel();
            for (_, tx) in waiting.into_iter().flatten() {
                let _ = tx.send(Err(CallError::Closed));
            }
        });
        (conn, in_rx)
    }

    /// Whether the connection closed.
    pub fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    /// Wait until the connection closes.
    pub async fn closed(&self) {
        self.closed.cancelled().await;
    }

    fn send(&self, msg: &Value) {
        if let Some(log) = &self.log {
            log.message(Direction::Sent, msg);
        }
        let _ = self.out.send(frame(msg));
    }

    /// Send a notification.
    pub fn notify(&self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Answer a server's request.
    pub fn respond(&self, id: Value, result: Result<Value, RpcError>) {
        let msg = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(e) => {
                let mut error = json!({"code": e.code, "message": e.message});
                if let Some(data) = e.data {
                    error["data"] = data;
                }
                json!({"jsonrpc": "2.0", "id": id, "error": error})
            }
        };
        self.send(&msg);
    }

    /// Send a request and wait for its result. Dropping the future first
    /// sends `$/cancelRequest`.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, CallError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        #[cfg(test)]
        self.pause().await;
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pending) = pending.as_mut() else {
                return Err(CallError::Closed);
            };
            pending.insert(id, tx);
        }
        let mut guard = CancelOnDrop {
            conn: self,
            id,
            armed: true,
        };
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let result = rx.await.unwrap_or(Err(CallError::Closed));
        guard.armed = false;
        result
    }

    /// [`request`](Self::request), parsing the result as `T`.
    pub async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, CallError> {
        let v = self.request(method, params).await?;
        serde_json::from_value(v).map_err(|e| CallError::Malformed(format!("{method}: {e}")))
    }

    /// Wait at the seam, if a test set one.
    #[cfg(test)]
    async fn pause(&self) {
        let seam = self.seam.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(Seam { reached, go }) = seam {
            let _ = reached.send(());
            let _ = go.await;
        }
    }

    /// Ids of requests still waiting. For tests.
    pub fn pending(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, HashMap::len)
    }
}

struct CancelOnDrop<'a> {
    conn: &'a Connection,
    id: i64,
    armed: bool,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            if let Some(pending) = self
                .conn
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                pending.remove(&self.id);
            }
            if !self.conn.is_closed() {
                self.conn.notify("$/cancelRequest", json!({"id": self.id}));
            }
        }
    }
}

fn dispatch(msg: Value, pending: &Pending, incoming: &mpsc::UnboundedSender<Incoming>) {
    let Value::Object(mut map) = msg else {
        return;
    };
    let method = map.get("method").and_then(Value::as_str).map(str::to_owned);
    let params = map.remove("params").unwrap_or(Value::Null);
    match (method, map.remove("id")) {
        (Some(method), Some(id)) => {
            let _ = incoming.send(Incoming::Request { id, method, params });
        }
        (Some(method), None) => {
            let _ = incoming.send(Incoming::Notification { method, params });
        }
        (None, Some(id)) => {
            let Some(id) = id.as_i64() else { return };
            let Some(tx) = pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
                .and_then(|p| p.remove(&id))
            else {
                return;
            };
            let result = match map.remove("error") {
                Some(error) => {
                    let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                    if code == REQUEST_CANCELLED || code == CONTENT_MODIFIED {
                        Err(CallError::Cancelled)
                    } else {
                        Err(CallError::Rpc(RpcError {
                            code,
                            message: error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            data: error.get("data").cloned(),
                        }))
                    }
                }
                None => Ok(map.remove("result").unwrap_or(Value::Null)),
            };
            let _ = tx.send(result);
        }
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn requests_responses_and_cancellation() {
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let (cr, cw) = tokio::io::split(client_io);
        let (conn, _incoming) = Connection::start(cr, cw);
        let (sr, mut sw) = tokio::io::split(server_io);
        let mut sr = BufReader::new(sr);

        let c = Arc::clone(&conn);
        let call = tokio::spawn(async move { c.request("a/b", json!({"x": 1})).await });
        let req = read_message(&mut sr).await.unwrap().unwrap();
        assert_eq!(req["method"], "a/b");
        write_message(
            &mut sw,
            &json!({"jsonrpc": "2.0", "id": req["id"], "result": 7}),
        )
        .await
        .unwrap();
        assert_eq!(call.await.unwrap(), Ok(json!(7)));

        // A dropped request is cancelled.
        let c = Arc::clone(&conn);
        let call = tokio::spawn(async move { c.request("slow", Value::Null).await });
        let req = read_message(&mut sr).await.unwrap().unwrap();
        call.abort();
        let cancel = read_message(&mut sr).await.unwrap().unwrap();
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], req["id"]);
        assert_eq!(conn.pending(), 0);

        // The stream closing fails what is pending.
        let c = Arc::clone(&conn);
        let call = tokio::spawn(async move { c.request("never", Value::Null).await });
        let _ = read_message(&mut sr).await.unwrap().unwrap();
        drop(sw);
        drop(sr);
        assert_eq!(call.await.unwrap(), Err(CallError::Closed));
    }

    /// #1083: the stream ends while a request is on its way in, before it
    /// registers for its answer (it used to have looked whether the
    /// connection was open by then). The reader has failed what was pending
    /// already; the request still learns the connection closed, and does
    /// not wait for ever.
    #[tokio::test]
    async fn a_request_racing_the_close_fails_closed() {
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let (cr, cw) = tokio::io::split(client_io);
        let (conn, mut incoming) = Connection::start(cr, cw);
        let (reached_tx, reached) = oneshot::channel();
        let (go, go_rx) = oneshot::channel();
        *conn.seam.lock().unwrap() = Some(Seam {
            reached: reached_tx,
            go: go_rx,
        });
        let c = Arc::clone(&conn);
        let call = tokio::spawn(async move { c.request("late", Value::Null).await });
        reached.await.unwrap();
        // The server goes; the reader closes and fails what is pending.
        // It drops `incoming`'s sender last: then it is done.
        drop(server_io);
        assert!(incoming.recv().await.is_none());
        assert!(conn.is_closed());
        go.send(()).unwrap();
        // A guard, not a wait: the answer is due at once.
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), call)
            .await
            .expect("the request waits for an answer that never comes");
        assert_eq!(got.unwrap(), Err(CallError::Closed));
        assert_eq!(conn.pending(), 0);
    }
}
