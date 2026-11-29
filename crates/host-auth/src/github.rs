// SPDX-License-Identifier: Apache-2.0

//! The GitHub provider: github.com and GitHub Enterprise Server.
//!
//! - [`HostUrls::parse`]: what the user typed into "Add host" (`ghe.example.com`,
//!   `https://ghe.example.com/org/repo`) as a host, a web origin and an API
//!   base.
//! - [`check_token`]: `GET /user` with a token: who it belongs to and,
//!   from `X-OAuth-Scopes`, which of [`REQUIRED_SCOPES`] it lacks.
//! - [`request_device_code`] and [`poll_device_token`]: the OAuth device
//!   flow (RFC 8628 as GitHub implements it), against a client id that the
//!   Coqo OAuth app gives ([`GITHUB_COM_CLIENT_ID`]) or the host's record
//!   names.
//! - [`gh`]: the user's own GitHub CLI, `gh auth token`.

use serde::Deserialize;

use crate::Secret;
use crate::http::{Http, HttpError, is_loopback};

pub mod gh;

/// github.com.
pub const GITHUB_COM: &str = "github.com";

/// The client id of the Coqo OAuth app on github.com, for the device flow.
/// Public, not a secret. Empty until the app is registered (issue #425):
/// then the device flow is not offered for github.com, and "Paste a
/// token" is. A build can set it with `COQO_GITHUB_CLIENT_ID`.
pub const GITHUB_COM_CLIENT_ID: &str = match option_env!("COQO_GITHUB_CLIENT_ID") {
    Some(id) => id,
    None => "",
};

/// The scopes Coqo asks for, and needs, for the PR Inbox: `repo` to read
/// pull requests, reviews, checks and comments (private repositories too)
/// and to post reviews; `read:org` for review requests to the user's
/// teams.
pub const REQUIRED_SCOPES: &[&str] = &["repo", "read:org"];

/// The GraphQL endpoint for a GitHub REST API base: `https://api.github.com`
/// gives `https://api.github.com/graphql`; an Enterprise Server's
/// `https://ghe.example.com/api/v3` gives `https://ghe.example.com/api/graphql`.
pub fn graphql_url(api_url: &str) -> String {
    let api = api_url.trim_end_matches('/');
    match api.strip_suffix("/v3") {
        Some(base) => format!("{base}/graphql"),
        None => format!("{api}/graphql"),
    }
}

/// Where a GitHub host is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostUrls {
    /// `github.com`, `ghe.example.com`, `127.0.0.1:8080`.
    pub host: String,
    /// `https://github.com`, `https://ghe.example.com`.
    pub web_url: String,
    /// `https://api.github.com`, `https://ghe.example.com/api/v3`.
    pub api_url: String,
}

impl HostUrls {
    /// github.com.
    pub fn github_com() -> Self {
        Self {
            host: GITHUB_COM.into(),
            web_url: "https://github.com".into(),
            api_url: "https://api.github.com".into(),
        }
    }

    /// What the user typed: a host name (`ghe.example.com`), or a URL on it
    /// (`https://ghe.example.com/org/repo`; only its origin counts). Plain
    /// `http` only to this machine (a test server).
    pub fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        if input.is_empty() {
            return Err("Enter the host's address, like ghe.example.com".into());
        }
        let (scheme, rest) = match input.split_once("://") {
            Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
            None => ("https".to_owned(), input),
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if authority.contains('@') {
            return Err("Leave the user name and password out of the address".into());
        }
        let uri: http::uri::Authority = authority
            .parse()
            .map_err(|_| format!("`{input}` is not a host address"))?;
        let host = uri.host().to_ascii_lowercase();
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-.[]:".contains(c))
        {
            return Err(format!("`{input}` is not a host address"));
        }
        let host_port = match uri.port_u16() {
            Some(port) => format!("{host}:{port}"),
            None => host.clone(),
        };
        match scheme.as_str() {
            "https" => {}
            "http" if is_loopback(&host) => {}
            "http" => return Err("Coqo signs in over https only".into()),
            other => return Err(format!("`{other}` is not a web address scheme")),
        }
        if host_port == GITHUB_COM || host_port == "www.github.com" || host_port == "api.github.com"
        {
            return Ok(Self::github_com());
        }
        let web_url = format!("{scheme}://{host_port}");
        Ok(Self {
            api_url: format!("{web_url}/api/v3"),
            web_url,
            host: host_port,
        })
    }
}

/// Which of [`REQUIRED_SCOPES`] the scopes in `X-OAuth-Scopes` lack.
/// Wider scopes count: `write:org` and `admin:org` include `read:org`.
pub fn missing_scopes(granted: &[String]) -> Vec<String> {
    let has = |s: &str| granted.iter().any(|g| g == s);
    REQUIRED_SCOPES
        .iter()
        .filter(|&&needed| match needed {
            "read:org" => !(has("read:org") || has("write:org") || has("admin:org")),
            other => !has(other),
        })
        .map(|s| (*s).to_owned())
        .collect()
}

/// Who a token belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenCheck {
    /// The user's login.
    pub login: String,
    /// The token's scopes, from `X-OAuth-Scopes`; `None` when the host
    /// doesn't say (a fine-grained token or a GitHub App's).
    pub scopes: Option<Vec<String>>,
    /// Which of [`REQUIRED_SCOPES`] it lacks (empty when `scopes` is
    /// `None`: nothing to tell).
    pub missing: Vec<String>,
}

/// Why a token could not be checked.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    /// The host refused it (`401`): revoked, expired or mistyped.
    #[error("{host} refused the token (it was revoked, has expired or was mistyped)")]
    Rejected {
        /// The host.
        host: String,
    },
    /// The host answered something else.
    #[error("{host} answered {status} to the token check")]
    Status {
        /// The host.
        host: String,
        /// The status code.
        status: u16,
    },
    /// No answer.
    #[error(transparent)]
    Http(#[from] HttpError),
}

#[derive(Deserialize)]
struct User {
    login: String,
}

/// `GET <api>/user` with `token`.
pub async fn check_token(
    http: &Http,
    urls: &HostUrls,
    token: &Secret,
) -> Result<TokenCheck, CheckError> {
    let reply = http
        .get(
            &format!("{}/user", urls.api_url),
            Some(token),
            "application/vnd.github+json",
        )
        .await?;
    match reply.status {
        200 => {}
        401 => {
            return Err(CheckError::Rejected {
                host: urls.host.clone(),
            });
        }
        status => {
            return Err(CheckError::Status {
                host: urls.host.clone(),
                status,
            });
        }
    }
    let user: User = serde_json::from_slice(&reply.body).map_err(|_| CheckError::Status {
        host: urls.host.clone(),
        status: 200,
    })?;
    let scopes = reply.header("x-oauth-scopes").map(|s| {
        s.split(',')
            .map(|scope| scope.trim().to_owned())
            .filter(|scope| !scope.is_empty())
            .collect::<Vec<_>>()
    });
    let missing = scopes.as_deref().map(missing_scopes).unwrap_or_default();
    Ok(TokenCheck {
        login: user.login,
        scopes,
        missing,
    })
}

/// The first answer of the device flow.
#[derive(Clone, Debug)]
pub struct DeviceCode {
    /// Polled with; never shown.
    pub device_code: Secret,
    /// What the user types on the verification page.
    pub user_code: String,
    /// Where: `https://github.com/login/device`.
    pub verification_uri: String,
    /// Seconds until the codes expire.
    pub expires_in: u64,
    /// Seconds to wait between polls.
    pub interval: u64,
}

#[derive(Deserialize)]
struct DeviceCodeReply {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    #[serde(default)]
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct ErrorReply {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
    #[serde(default)]
    interval: Option<u64>,
}

/// Why the device flow failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeviceError {
    /// The codes expired before the user approved.
    #[error("The sign-in code expired; sign in again")]
    Expired,
    /// The user denied access.
    #[error("Access was denied on {0}")]
    Denied(String),
    /// Device flow is not enabled for the app, or the client id is wrong.
    #[error("{host} doesn't allow this sign-in: {message}")]
    NotAllowed {
        /// The host.
        host: String,
        /// What it said.
        message: String,
    },
    /// The host answered something unexpected.
    #[error("{0}")]
    Failed(String),
    /// No answer.
    #[error(transparent)]
    Http(#[from] HttpError),
}

/// `POST <web>/login/device/code`: start the device flow for `client_id`.
pub async fn request_device_code(
    http: &Http,
    urls: &HostUrls,
    client_id: &str,
) -> Result<DeviceCode, DeviceError> {
    let scope = REQUIRED_SCOPES.join(" ");
    let reply = http
        .post_form(
            &format!("{}/login/device/code", urls.web_url),
            &[("client_id", client_id), ("scope", &scope)],
        )
        .await?;
    if let Ok(code) = serde_json::from_slice::<DeviceCodeReply>(&reply.body) {
        return Ok(DeviceCode {
            device_code: Secret::new(code.device_code),
            user_code: code.user_code,
            verification_uri: code.verification_uri,
            expires_in: code.expires_in,
            interval: code.interval.unwrap_or(5),
        });
    }
    match serde_json::from_slice::<ErrorReply>(&reply.body) {
        Ok(e) => Err(DeviceError::NotAllowed {
            host: urls.host.clone(),
            message: e.error_description.unwrap_or(e.error),
        }),
        Err(_) => Err(DeviceError::Failed(format!(
            "{} answered {} to the sign-in request",
            urls.host, reply.status
        ))),
    }
}

/// One poll's answer.
#[derive(Debug)]
pub enum Poll {
    /// Not approved yet.
    Pending,
    /// Polling too fast: wait longer (the new interval, if given).
    SlowDown(Option<u64>),
    /// Approved: the token.
    Token(Secret),
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: String,
}

/// `POST <web>/login/oauth/access_token`: has the user approved yet?
pub async fn poll_device_token(
    http: &Http,
    urls: &HostUrls,
    client_id: &str,
    device_code: &Secret,
) -> Result<Poll, DeviceError> {
    let reply = http
        .post_form(
            &format!("{}/login/oauth/access_token", urls.web_url),
            &[
                ("client_id", client_id),
                ("device_code", device_code.expose()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        )
        .await?;
    if let Ok(token) = serde_json::from_slice::<TokenReply>(&reply.body) {
        return Ok(Poll::Token(Secret::new(token.access_token)));
    }
    let Ok(e) = serde_json::from_slice::<ErrorReply>(&reply.body) else {
        return Err(DeviceError::Failed(format!(
            "{} answered {} while waiting for the sign-in",
            urls.host, reply.status
        )));
    };
    match e.error.as_str() {
        "authorization_pending" => Ok(Poll::Pending),
        "slow_down" => Ok(Poll::SlowDown(e.interval)),
        "expired_token" => Err(DeviceError::Expired),
        "access_denied" => Err(DeviceError::Denied(urls.host.clone())),
        _ => Err(DeviceError::NotAllowed {
            host: urls.host.clone(),
            message: e.error_description.unwrap_or(e.error),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphql_from_the_rest_base() {
        assert_eq!(
            graphql_url("https://api.github.com"),
            "https://api.github.com/graphql"
        );
        assert_eq!(
            graphql_url("https://ghe.example.com/api/v3/"),
            "https://ghe.example.com/api/graphql"
        );
    }

    #[test]
    fn host_addresses() {
        assert_eq!(
            HostUrls::parse("github.com").unwrap(),
            HostUrls::github_com()
        );
        assert_eq!(
            HostUrls::parse("https://github.com/happsie/coqo").unwrap(),
            HostUrls::github_com()
        );
        let ghe = HostUrls::parse("https://GHE.example.com/org/repo?x=1").unwrap();
        assert_eq!(ghe.host, "ghe.example.com");
        assert_eq!(ghe.web_url, "https://ghe.example.com");
        assert_eq!(ghe.api_url, "https://ghe.example.com/api/v3");
        let port = HostUrls::parse("ghe.example.com:8443").unwrap();
        assert_eq!(port.host, "ghe.example.com:8443");
        assert_eq!(port.api_url, "https://ghe.example.com:8443/api/v3");
        let local = HostUrls::parse("http://127.0.0.1:9000").unwrap();
        assert_eq!(local.api_url, "http://127.0.0.1:9000/api/v3");

        for bad in [
            "",
            "http://ghe.example.com",
            "https://me:pw@ghe.example.com",
            "ftp://x",
            "a b",
        ] {
            assert!(HostUrls::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn scopes_needed_for_the_inbox() {
        let s = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(missing_scopes(&s(&["repo", "read:org"])).is_empty());
        assert!(missing_scopes(&s(&["repo", "admin:org", "gist"])).is_empty());
        assert!(missing_scopes(&s(&["repo", "write:org"])).is_empty());
        assert_eq!(missing_scopes(&s(&["public_repo"])), ["repo", "read:org"]);
        assert_eq!(missing_scopes(&s(&["repo"])), ["read:org"]);
        assert_eq!(missing_scopes(&[]), ["repo", "read:org"]);
    }
}
