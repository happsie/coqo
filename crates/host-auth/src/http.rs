// SPDX-License-Identifier: Apache-2.0

//! A small HTTPS client for sign-in: `GET` with a bearer token and `POST`
//! of a form, each with a deadline and a body cap.
//!
//! - Only `https`, except plain `http` to a loopback address (a test
//!   server, which the user would have had to add as a host).
//! - Redirects are **not** followed, so a token is never sent anywhere but
//!   the URL it was meant for.
//! - Nothing about a request's token or body is logged.

use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Request, Uri, header};
use http_body_util::{BodyExt as _, Full};
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;

use crate::Secret;

/// The largest body read.
const BODY_LIMIT: usize = 1 << 20;

/// What went wrong with a request. Never carries a token.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    /// The URL may not be fetched (not https, no host).
    #[error(
        "refusing to send a request to {0}: only https URLs (or http to this machine) are used"
    )]
    Refused(String),
    /// No answer, or a broken one.
    #[error("couldn't reach {url}: {message}")]
    Network {
        /// Where.
        url: String,
        /// What happened.
        message: String,
    },
    /// No answer in time.
    #[error("{0} didn't answer in time")]
    Timeout(String),
}

/// A response, read into memory.
#[derive(Clone, Debug)]
pub struct Reply {
    /// The status code.
    pub status: u16,
    /// The headers.
    pub headers: HeaderMap,
    /// The body.
    pub body: Vec<u8>,
}

impl Reply {
    /// A header's value as text.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// The client. Cheap to clone.
#[derive(Clone)]
pub struct Http {
    /// Why there is none: no root certificates on this system.
    client: Result<Client<HttpsConnector<HttpConnector>, Full<Bytes>>, String>,
    user_agent: HeaderValue,
    timeout: Duration,
}

impl std::fmt::Debug for Http {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Http")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// Whether `host` (no port) is this machine.
pub fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Check that `url` may be fetched: `https` with a host, or `http` to a
/// loopback host.
pub fn check_url(url: &str) -> Result<Uri, HttpError> {
    let refused = || HttpError::Refused(url.to_owned());
    let uri: Uri = url.parse().map_err(|_| refused())?;
    let host = uri.host().ok_or_else(refused)?;
    match uri.scheme_str() {
        Some("https") => Ok(uri),
        Some("http") if is_loopback(host) => Ok(uri),
        _ => Err(refused()),
    }
}

impl Http {
    /// A client trusting the OS's root certificates; every request must
    /// finish within `timeout`.
    pub fn new(timeout: Duration) -> Self {
        // No certificates is not fatal: the daemon starts, and requests say
        // why they fail.
        let client = hyper_rustls::HttpsConnectorBuilder::new()
            .with_provider_and_native_roots(rustls::crypto::ring::default_provider())
            .map(|tls| {
                // `check_url` allows plain http only to loopback.
                let tls = tls.https_or_http().enable_http1().build();
                Client::builder(TokioExecutor::new()).build(tls)
            })
            .map_err(|e| format!("the system's root certificates can't be loaded: {e}"));
        let user_agent = HeaderValue::from_str(&format!("coqo/{}", env!("CARGO_PKG_VERSION")))
            .unwrap_or(HeaderValue::from_static("coqo"));
        Self {
            client,
            user_agent,
            timeout,
        }
    }

    async fn send(
        &self,
        url: &str,
        request: http::request::Builder,
        body: Bytes,
    ) -> Result<Reply, HttpError> {
        let net = |e: &dyn std::fmt::Display| HttpError::Network {
            url: url.to_owned(),
            message: e.to_string(),
        };
        let request = request
            .header(header::USER_AGENT, self.user_agent.clone())
            .body(Full::new(body))
            .map_err(|e| net(&e))?;
        let exchange = async {
            let client = self.client.as_ref().map_err(|e| net(e))?;
            let response = client.request(request).await.map_err(|e| net(&e))?;
            let status = response.status().as_u16();
            let headers = response.headers().clone();
            let mut body = Vec::new();
            let mut incoming = response.into_body();
            while let Some(frame) = incoming.frame().await {
                let frame = frame.map_err(|e| net(&e))?;
                if let Ok(data) = frame.into_data() {
                    if body.len() + data.len() > BODY_LIMIT {
                        return Err(net(&"the answer is too large"));
                    }
                    body.extend_from_slice(&data);
                }
            }
            Ok(Reply {
                status,
                headers,
                body,
            })
        };
        tokio::time::timeout(self.timeout, exchange)
            .await
            .map_err(|_| HttpError::Timeout(url.to_owned()))?
    }

    /// `GET url`, with `Authorization: Bearer <token>` when given, asking
    /// for `accept`.
    pub async fn get(
        &self,
        url: &str,
        token: Option<&Secret>,
        accept: &str,
    ) -> Result<Reply, HttpError> {
        let uri = check_url(url)?;
        let mut request = Request::get(uri).header(header::ACCEPT, accept);
        if let Some(token) = token {
            let mut value =
                HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
                    HttpError::Network {
                        url: url.to_owned(),
                        message: "the token has characters a header can't carry".into(),
                    }
                })?;
            value.set_sensitive(true);
            request = request.header(header::AUTHORIZATION, value);
        }
        self.send(url, request, Bytes::new()).await
    }

    /// `POST url` of a form (`application/x-www-form-urlencoded`), asking
    /// for JSON.
    pub async fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<Reply, HttpError> {
        let uri = check_url(url)?;
        let body = form
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let request = Request::post(uri)
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(url, request, Bytes::from(body)).await
    }
}

/// Percent-encode a form value: everything but unreserved characters.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_loopback_http() {
        assert!(check_url("https://api.github.com/user").is_ok());
        assert!(check_url("http://127.0.0.1:8080/api/v3/user").is_ok());
        assert!(check_url("http://localhost:1/x").is_ok());
        assert!(check_url("http://[::1]:1/x").is_ok());
        assert!(check_url("http://ghe.example.com/api/v3/user").is_err());
        assert!(check_url("ftp://ghe.example.com/").is_err());
        assert!(check_url("not a url").is_err());
    }

    #[test]
    fn form_values_are_encoded() {
        assert_eq!(encode("repo read:org"), "repo%20read%3Aorg");
        assert_eq!(encode("urn:ietf:x"), "urn%3Aietf%3Ax");
        assert_eq!(encode("Iv1.abc-_~"), "Iv1.abc-_~");
    }
}
