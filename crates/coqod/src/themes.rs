// SPDX-License-Identifier: Apache-2.0

//! `themes/download` (#813): fetch a theme file someone shared on the web,
//! for the UI, which installs it.
//!
//! The daemon has the HTTPS client (the updater's: `https` only, redirects
//! only to `https`, a deadline, no cookies or tokens), so the UI needs no
//! network stack. It doesn't parse the file: the UI checks it is a theme.

use std::sync::Arc;

use coqo_protocol::methods::codes;
use coqo_protocol::methods::themes::{DOWNLOAD_LIMIT, Download, DownloadParams, DownloadResult};
use coqo_protocol::{Access, ErrorObject, Router};
use coqo_updater::http::Http;

/// Fetches theme files.
#[derive(Clone, Debug)]
pub struct ThemeDownloads {
    http: Arc<Result<Http, String>>,
}

fn failed(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::THEME_DOWNLOAD_FAILED, message.into())
}

impl ThemeDownloads {
    /// With `http`, or the reason there is no client.
    pub fn new(http: Result<Http, String>) -> Self {
        Self {
            http: Arc::new(http),
        }
    }

    /// The daemon's: the updater's HTTPS client.
    pub fn for_daemon() -> Self {
        Self::new(Http::new(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string()))
    }

    /// The text at `url`.
    pub async fn download(&self, url: &str) -> Result<DownloadResult, ErrorObject> {
        let http = self.http.as_ref().as_ref().map_err(|e| failed(e.clone()))?;
        let fetched = http
            .get(url, None, DOWNLOAD_LIMIT, "the theme file")
            .await
            .map_err(|e| failed(e.to_string()))?;
        let text =
            String::from_utf8(fetched.body).map_err(|_| failed("the theme file is not text"))?;
        Ok(DownloadResult { text })
    }
}

/// Register `themes/download`. Daemon token only: agents don't fetch
/// through the UI's themes.
pub fn register(router: Router, service: ThemeDownloads) -> Router {
    router.method_with::<Download, _, _>(Access::daemon(), move |_, params: DownloadParams| {
        let service = service.clone();
        async move { service.download(&params.url).await }
    })
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    /// A local server answering every GET with `status` and `body`. Its
    /// base URL.
    async fn server(status: &'static str, body: Vec<u8>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let mut got = Vec::new();
                    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        got.extend_from_slice(&buf[..n]);
                    }
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                    let _ = sock.flush().await;
                });
            }
        });
        base
    }

    fn service() -> ThemeDownloads {
        ThemeDownloads::new(Ok(Http::loopback_for_tests("test")))
    }

    #[tokio::test]
    async fn a_theme_file_is_fetched_as_text() {
        let base = server("200 OK", b"name = \"Nord\"\n".to_vec()).await;
        let got = service()
            .download(&format!("{base}/nord.toml"))
            .await
            .unwrap();
        assert_eq!(got.text, "name = \"Nord\"\n");
    }

    #[tokio::test]
    async fn errors_say_what_went_wrong() {
        let missing = server("404 Not Found", b"nope".to_vec()).await;
        let e = service()
            .download(&format!("{missing}/x.toml"))
            .await
            .unwrap_err();
        assert_eq!(e.code, codes::THEME_DOWNLOAD_FAILED);
        assert!(e.message.contains("404"), "{}", e.message);

        let big = server("200 OK", vec![b'a'; DOWNLOAD_LIMIT + 1]).await;
        let e = service().download(&format!("{big}/x")).await.unwrap_err();
        assert!(e.message.contains("larger than"), "{}", e.message);

        let binary = server("200 OK", vec![0xff, 0xfe, 0x00]).await;
        let e = service()
            .download(&format!("{binary}/x"))
            .await
            .unwrap_err();
        assert_eq!(e.message, "the theme file is not text");

        // The daemon's own client fetches https only.
        let e = ThemeDownloads::for_daemon()
            .download(&format!("{missing}/x.toml"))
            .await
            .unwrap_err();
        assert!(e.message.contains("only https"), "{}", e.message);
        let e = ThemeDownloads::new(Err("no certificates".into()))
            .download("https://example.com/x")
            .await
            .unwrap_err();
        assert_eq!(e.message, "no certificates");
    }
}
