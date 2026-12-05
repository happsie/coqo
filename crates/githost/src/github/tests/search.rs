// SPDX-License-Identifier: Apache-2.0

//! `search_repositories` against the fake GitHub API: the exact query,
//! the token, the model and the rate limits.

use super::*;

fn search_fixture() -> Resp {
    Resp::json(
        &serde_json::from_str::<Value>(include_str!(
            "../../../fixtures/github/search_repositories.json"
        ))
        .unwrap(),
    )
}

/// The decoded `q` of a logged request.
fn q_of(req: &Req) -> String {
    let query = req.path.split_once('?').unwrap().1;
    let q = query.split('&').find_map(|p| p.strip_prefix("q=")).unwrap();
    let mut out = Vec::new();
    let b = q.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&q[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// A client for a host the user isn't signed in to.
fn anonymous(server: &Server) -> GitHub {
    GitHub::build(
        GitHubConfig::enterprise("signed-out.example.com", &server.base),
        Arc::new(StaticTokens::new().signed_out(GITHUB, "signed-out.example.com", "x")),
        "coqo/test",
        true,
        Arc::new(|| NOW),
    )
    .unwrap()
}

#[tokio::test]
async fn the_query_is_the_topic_and_the_typed_text_only() {
    let env = Env::new().await;
    env.server.handle(|_| search_fixture());
    let page = env
        .gh
        .search_repositories("coqo-mods", "deploy user:acme", 2)
        .await
        .unwrap();
    let log = env.server.log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].method, "GET");
    assert!(
        log[0].path.starts_with("/search/repositories?q="),
        "{}",
        log[0].path
    );
    assert_eq!(q_of(&log[0]), "topic:coqo-mods deploy user:acme");
    for part in ["sort=stars", "order=desc", "per_page=30", "page=2"] {
        assert!(log[0].path.contains(part), "{} lacks {part}", log[0].path);
    }
    assert_eq!(page.total, 61);

    // No text: the topic alone. Over 100 characters: cut at 100.
    env.gh
        .search_repositories("coqo-mods", "   ", 0)
        .await
        .unwrap();
    env.gh
        .search_repositories("coqo-mods", &"é".repeat(150), 1)
        .await
        .unwrap();
    let log = env.server.log();
    assert_eq!(q_of(&log[1]), "topic:coqo-mods");
    assert!(log[1].path.contains("page=1"), "page 0 is page 1");
    assert_eq!(
        q_of(&log[2]),
        format!("topic:coqo-mods {}", "é".repeat(100))
    );
}

#[tokio::test]
async fn the_token_is_sent_when_there_is_an_account_and_not_otherwise() {
    let env = Env::new().await;
    env.server.handle(|_| search_fixture());
    let page = env
        .gh
        .search_repositories("coqo-mods", "", 1)
        .await
        .unwrap();
    assert!(page.authenticated);
    assert_eq!(
        env.server.log()[0].header("authorization"),
        Some(format!("bearer {TOKEN}").as_str())
    );

    let server = Server::start().await;
    server.handle(|_| search_fixture());
    let page = anonymous(&server)
        .search_repositories("coqo-mods", "", 1)
        .await
        .unwrap();
    assert!(!page.authenticated);
    assert_eq!(server.log()[0].header("authorization"), None);
}

#[tokio::test]
async fn a_refused_token_falls_back_to_anonymous() {
    let env = Env::new().await;
    env.server.handle(|req| {
        if req.header("authorization").is_some() {
            Resp::status(401, &json!({ "message": "Bad credentials" }))
        } else {
            search_fixture()
        }
    });
    let page = env
        .gh
        .search_repositories("coqo-mods", "", 1)
        .await
        .unwrap();
    assert!(!page.authenticated);
    assert_eq!(page.items.len(), 2);
    assert_eq!(env.server.log().len(), 2);
}

#[tokio::test]
async fn the_model_is_parsed() {
    let env = Env::new().await;
    env.server.handle(|_| search_fixture());
    let page = env
        .gh
        .search_repositories("coqo-mods", "", 1)
        .await
        .unwrap();
    assert_eq!(
        page.items,
        [
            RepoHit {
                full_name: "acme-example/coqo-deploys".into(),
                description: Some("Deploy status beside the chat.".into()),
                stars: 128,
                pushed_at: Some("2026-11-26T09:30:00Z".into()),
                html_url: "https://github.com/acme-example/coqo-deploys".into(),
                default_branch: "main".into(),
                archived: false,
            },
            RepoHit {
                full_name: "someone-example/old-notes".into(),
                description: None,
                stars: 3,
                pushed_at: Some("2025-02-01T00:00:00Z".into()),
                html_url: "https://github.com/someone-example/old-notes".into(),
                default_branch: "trunk".into(),
                archived: true,
            },
        ]
    );
}

#[tokio::test]
async fn a_primary_limit_is_rate_limited_with_the_reset_time() {
    let env = Env::new().await;
    let reset_secs = (NOW + 40_000) / 1000;
    env.server.handle(move |_| {
        Resp::status(403, &json!({ "message": "API rate limit exceeded" }))
            .with("x-ratelimit-limit", "30")
            .with("x-ratelimit-remaining", "0")
            .with("x-ratelimit-reset", &reset_secs.to_string())
    });
    let err = env
        .gh
        .search_repositories("coqo-mods", "", 1)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        GitHostError::RateLimited {
            host: "github.com".into(),
            kind: RateLimitKind::Primary,
            reset_at: reset_secs * 1000
        }
    );
    // Until the reset nothing goes out, and the search limit doesn't
    // touch the inbox's buckets.
    let again = env
        .gh
        .search_repositories("coqo-mods", "", 1)
        .await
        .unwrap_err();
    assert!(matches!(again, GitHostError::RateLimited { .. }));
    assert_eq!(env.server.log().len(), 1);
    assert_eq!(env.gh.rate_limit().backoff_until, None);
}

#[tokio::test]
async fn a_secondary_limit_is_rate_limited_with_retry_after() {
    let env = Env::new().await;
    env.server.handle(|_| {
        Resp::status(429, &json!({ "message": "slow down" })).with("retry-after", "17")
    });
    let err = env
        .gh
        .search_repositories("coqo-mods", "", 1)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        GitHostError::RateLimited {
            host: "github.com".into(),
            kind: RateLimitKind::Secondary,
            reset_at: NOW + 17_000
        }
    );
}
