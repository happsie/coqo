// SPDX-License-Identifier: Apache-2.0

//! [`MockGitHub`]: a local stand-in for a GitHub host, for tests. Tests
//! never talk to the real GitHub.
//!
//! It serves, over plain HTTP on `127.0.0.1` (add it as the host
//! `http://127.0.0.1:<port>`, an Enterprise-style address):
//!
//! - `GET /api/v3/user`: the user of a known bearer token, with its
//!   `X-OAuth-Scopes`; `401` for any other token.
//! - `POST /login/device/code`: a device code for the known client id.
//! - `POST /login/oauth/access_token`: the next scripted [`DevicePoll`]
//!   answer each time (`authorization_pending` once the script is used up).
//!
//! Every request is recorded ([`MockGitHub::requests`]).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// The device code the mock hands out.
pub const MOCK_DEVICE_CODE: &str = "mock-device-code-3c1f";
/// The user code the mock hands out.
pub const MOCK_USER_CODE: &str = "WDJB-MJHT";

/// One scripted answer to a device-flow poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevicePoll {
    /// `authorization_pending`.
    Pending,
    /// `slow_down`, with a new interval in seconds.
    SlowDown(u64),
    /// `expired_token`.
    Expired,
    /// `access_denied`.
    Denied,
    /// Approved: this token.
    Token(String),
}

/// A request the mock got.
#[derive(Clone, Debug)]
pub struct Recorded {
    /// `GET`, `POST`.
    pub method: String,
    /// The path and query.
    pub path: String,
    /// Header names, lowercase.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: String,
}

impl Recorded {
    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
struct Script {
    users: HashMap<String, (String, Option<String>)>,
    client_id: Option<String>,
    interval: u64,
    expires_in: u64,
    polls: VecDeque<DevicePoll>,
    requests: Vec<Recorded>,
}

/// A mock GitHub host. See the [module docs](self).
#[derive(Clone)]
pub struct MockGitHub {
    address: String,
    script: Arc<Mutex<Script>>,
}

impl std::fmt::Debug for MockGitHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockGitHub")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl MockGitHub {
    /// Listen on a free port of `127.0.0.1`.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the mock");
        let address = format!("http://{}", listener.local_addr().expect("its address"));
        let mock = Self {
            address,
            script: Arc::new(Mutex::new(Script {
                interval: 0,
                expires_in: 900,
                ..Script::default()
            })),
        };
        let server = mock.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move {
                    let Some(request) = read_request(&mut stream).await else {
                        return;
                    };
                    let (status, headers, body) = server.answer(request);
                    let mut head = format!(
                        "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (k, v) in headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        mock
    }

    fn lock(&self) -> MutexGuard<'_, Script> {
        self.script.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The address to add as a host: `http://127.0.0.1:<port>`.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The host name Coqo knows it by: `127.0.0.1:<port>`.
    pub fn host(&self) -> &str {
        self.address.trim_start_matches("http://")
    }

    /// Its REST API base.
    pub fn api_url(&self) -> String {
        format!("{}/api/v3", self.address)
    }

    /// `token` belongs to `login`; `scopes` is its `X-OAuth-Scopes`
    /// (`None`: no header, like a fine-grained token).
    pub fn user(&self, token: &str, login: &str, scopes: Option<&str>) -> &Self {
        self.lock().users.insert(
            token.to_owned(),
            (login.to_owned(), scopes.map(str::to_owned)),
        );
        self
    }

    /// Accept the device flow for `client_id`, polled every `interval`
    /// seconds, with codes valid for `expires_in` seconds.
    pub fn device_flow(&self, client_id: &str, interval: u64, expires_in: u64) -> &Self {
        let mut script = self.lock();
        script.client_id = Some(client_id.to_owned());
        script.interval = interval;
        script.expires_in = expires_in;
        drop(script);
        self
    }

    /// Answer the next polls with `polls`, in order.
    pub fn polls(&self, polls: impl IntoIterator<Item = DevicePoll>) -> &Self {
        self.lock().polls.extend(polls);
        self
    }

    /// Every request so far.
    pub fn requests(&self) -> Vec<Recorded> {
        self.lock().requests.clone()
    }

    /// The requests to `path`.
    pub fn requests_to(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.path == path)
            .collect()
    }

    fn answer(&self, request: Recorded) -> (u16, Vec<(String, String)>, String) {
        let mut script = self.lock();
        script.requests.push(request.clone());
        let form = parse_form(&request.body);
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/api/v3/user") => {
                let token = request
                    .header("authorization")
                    .and_then(|a| a.strip_prefix("Bearer "))
                    .unwrap_or_default();
                match script.users.get(token) {
                    Some((login, scopes)) => {
                        let headers = scopes
                            .iter()
                            .map(|s| ("X-OAuth-Scopes".to_owned(), s.clone()))
                            .collect();
                        (200, headers, format!(r#"{{"login":"{login}","id":1}}"#))
                    }
                    None => (
                        401,
                        Vec::new(),
                        r#"{"message":"Bad credentials"}"#.to_owned(),
                    ),
                }
            }
            ("POST", "/login/device/code") => {
                if script.client_id.is_none() || form.get("client_id") != script.client_id.as_ref()
                {
                    return (
                        200,
                        Vec::new(),
                        r#"{"error":"unauthorized_client","error_description":"Device flow is not enabled for this app"}"#.to_owned(),
                    );
                }
                (
                    200,
                    Vec::new(),
                    format!(
                        r#"{{"device_code":"{MOCK_DEVICE_CODE}","user_code":"{MOCK_USER_CODE}","verification_uri":"{}/login/device","expires_in":{},"interval":{}}}"#,
                        self.address, script.expires_in, script.interval
                    ),
                )
            }
            ("POST", "/login/oauth/access_token") => {
                if form.get("device_code").map(String::as_str) != Some(MOCK_DEVICE_CODE)
                    || form.get("client_id") != script.client_id.as_ref()
                {
                    return (
                        200,
                        Vec::new(),
                        r#"{"error":"incorrect_device_code"}"#.to_owned(),
                    );
                }
                let body = match script.polls.pop_front().unwrap_or(DevicePoll::Pending) {
                    DevicePoll::Pending => r#"{"error":"authorization_pending"}"#.to_owned(),
                    DevicePoll::SlowDown(interval) => {
                        format!(r#"{{"error":"slow_down","interval":{interval}}}"#)
                    }
                    DevicePoll::Expired => r#"{"error":"expired_token"}"#.to_owned(),
                    DevicePoll::Denied => r#"{"error":"access_denied"}"#.to_owned(),
                    DevicePoll::Token(token) => format!(
                        r#"{{"access_token":"{token}","token_type":"bearer","scope":"repo,read:org"}}"#
                    ),
                };
                (200, Vec::new(), body)
            }
            _ => (404, Vec::new(), r#"{"message":"Not Found"}"#.to_owned()),
        }
    }
}

fn parse_form(body: &str) -> HashMap<String, String> {
    body.split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = bytes
            .get(i + 1..i + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match bytes[i] {
            b'%' if escaped.is_some() => {
                out.extend(escaped);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<Recorded> {
    let mut buf = Vec::new();
    let mut chunk = [0; 4096];
    let header_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let path = first.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + length {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let body = String::from_utf8_lossy(&buf[header_end..(header_end + length).min(buf.len())])
        .into_owned();
    Some(Recorded {
        method,
        path,
        headers,
        body,
    })
}
