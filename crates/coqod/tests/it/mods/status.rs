// SPDX-License-Identifier: Apache-2.0

//! Mods' status items (#934, ADR 0055 "UI integration"): what a running
//! mod sets with `status/set` is on `mods/statusItems`, updates, hides on
//! `""`, and leaves with the process; an undeclared item, an over-long
//! text and params that don't parse are refused and logged. Daemon token
//! only.

use coqo_protocol::methods::mods::ModStatusContent;
use coqo_protocol::modview::Tone;
use coqo_protocol::modwire::LogLevel;

use super::devtools::{Agent, open};
use super::host::log_until;
use super::tools::{tools_mod, tools_script};
use super::*;

fn set(params: Value) -> Value {
    json!({ "notify": { "method": "status/set", "params": params } })
}

/// `mods/statusItems`, and the set it last sent.
struct Items {
    sub: coqo_protocol::Subscription<mm::StatusItems>,
    now: Vec<ModStatusContent>,
}

impl Items {
    /// Subscribe; the first event, the current set, is read.
    async fn follow(d: &Daemon) -> Self {
        let sub = d
            .client
            .subscribe::<mm::StatusItems>(ListParams {}, None)
            .await
            .unwrap();
        let mut items = Self {
            sub,
            now: Vec::new(),
        };
        items.next().await;
        items
    }

    async fn next(&mut self) {
        let Ok(next) = tokio::time::timeout(TIMEOUT, self.sub.next()).await else {
            panic!("no status items event; last: {:#?}", self.now);
        };
        self.now = next.expect("the subscription is open").unwrap().event.items;
    }

    /// Wait until `done` holds for the latest set.
    async fn until(&mut self, done: impl Fn(&[ModStatusContent]) -> bool) -> &[ModStatusContent] {
        while !done(&self.now) {
            self.next().await;
        }
        &self.now
    }
}

fn texts(items: &[ModStatusContent]) -> Vec<(&str, &str)> {
    items
        .iter()
        .map(|i| (i.item.as_str(), i.text.as_str()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_items_show_what_the_mod_sets_until_it_stops() {
    let env = Env::new();
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let d = env.start().await;
    let agent = Agent::connect(&d, open(&d, &project).await).await;
    // The first event is the current set: nothing.
    let mut items = Items::follow(&d).await;
    assert_eq!(items.now, []);

    let script = tools_script(vec![
        set(json!({ "item": "count", "text": "3 notes", "tone": "warn",
            "icon": "file-text", "tooltip": "3 notes in this workspace",
            "onClick": { "type": "command", "id": "open" } })),
        set(json!({ "item": "nope", "text": "not declared" })),
        set(json!({ "item": "count", "text": "x".repeat(61) })),
        set(json!({ "item": "count", "text": "purple", "tone": "purple" })),
    ]);
    let dir = tools_mod(&env, &script);
    let info = super::host::turn_on(&d, &dir).await;
    assert_eq!(
        items.until(|i| !i.is_empty()).await,
        [ModStatusContent {
            mod_id: "me.tools".into(),
            item: "count".into(),
            text: "3 notes".into(),
            tone: Some(Tone::Warn),
            icon: Some("file-text".into()),
            tooltip: Some("3 notes in this workspace".into()),
            on_click: Some(json!({ "type": "command", "id": "open" })),
            workspace: None,
        }]
    );

    // The bad ones are refused and said in the mod's log, for its author.
    let refused = |lines: &[mm::ModLogLine]| -> Vec<String> {
        lines
            .iter()
            .filter(|l| l.text.starts_with("Refused `status/set`"))
            .map(|l| l.text.clone())
            .collect()
    };
    let lines = log_until(&d, "me.tools", |lines| refused(lines).len() == 3).await;
    let refused = refused(&lines);
    assert_eq!(
        refused[0],
        "Refused `status/set` for `nope`: it isn't one of the manifest's status items"
    );
    assert_eq!(
        refused[1],
        "Refused `status/set` for `count`: its text is 61 characters; at most 60"
    );
    assert!(
        refused[2]
            .starts_with("Refused `status/set`: its params aren't valid (unknown variant `purple`"),
        "{}",
        refused[2]
    );
    assert!(
        lines
            .iter()
            .filter(|l| l.text.starts_with("Refused"))
            .all(|l| l.source == mm::ModLogSource::Coqo && l.level == Some(LogLevel::Warn))
    );

    // Updates replace the item; `""` hides it.
    agent.ok("me_tools__list_notes", json!({})).await;
    let now = items.until(|i| texts(i) == [("count", "2 notes")]).await;
    assert_eq!((now[0].tone, now[0].on_click.as_ref()), (None, None));
    agent.ok("me_tools__hide", json!({})).await;
    items.until(<[ModStatusContent]>::is_empty).await;

    // A mod that stops takes its items along.
    agent.ok("me_tools__list_notes", json!({})).await;
    items.until(|i| texts(i) == [("count", "2 notes")]).await;
    d.disable("me.tools").await.unwrap();
    items.until(<[ModStatusContent]>::is_empty).await;
    assert_eq!(info.contributions.status_items[0].order, 5);

    // Session tokens don't reach it.
    let err = agent
        .client
        .subscribe::<mm::StatusItems>(ListParams {}, None)
        .await
        .unwrap_err();
    assert_eq!(
        err.rpc().map(|e| e.code),
        Some(coqo_protocol::codes::FORBIDDEN),
        "{err}"
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_items_set_for_a_workspace_are_that_workspaces_until_it_closes() {
    use coqo_protocol::methods::workspace::{self as wsm, WorkspaceParams};

    let env = Env::new();
    let mut ids = Vec::new();
    let d = env.start().await;
    for name in ["a", "b", "c"] {
        let dir = env.tmp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        ids.push(open(&d, &dir).await.id);
    }
    let [a, b, c] = [&ids[0], &ids[1], &ids[2]];
    let mut items = Items::follow(&d).await;

    // A global value, one for A and B, and C's set and then hidden.
    let script = tools_script(vec![
        set(json!({ "item": "count", "text": "all" })),
        set(json!({ "item": "count", "text": "a-3", "workspace": a.0 })),
        set(json!({ "item": "count", "text": "b-5", "workspace": b.0 })),
        set(json!({ "item": "count", "text": "c-1", "workspace": c.0 })),
        set(json!({ "item": "count", "text": "", "workspace": c.0 })),
    ]);
    super::host::turn_on(&d, &tools_mod(&env, &script)).await;
    let by_workspace = |items: &[ModStatusContent]| -> Vec<(Option<String>, String)> {
        let mut v: Vec<_> = items
            .iter()
            .map(|i| (i.workspace.clone(), i.text.clone()))
            .collect();
        v.sort();
        v
    };
    let expect = |rows: &[(
        Option<&coqo_protocol::methods::workspace::WorkspaceId>,
        &str,
    )]| {
        let mut v: Vec<_> = rows
            .iter()
            .map(|(w, t)| (w.map(|w| w.0.clone()), (*t).to_owned()))
            .collect();
        v.sort();
        v
    };
    // C's `""` is kept as an entry that hides the item in C.
    let now = items
        .until(|i| i.len() == 4 && i.iter().any(|x| x.text.is_empty()))
        .await;
    assert_eq!(
        by_workspace(now),
        expect(&[
            (None, "all"),
            (Some(a), "a-3"),
            (Some(b), "b-5"),
            (Some(c), "")
        ])
    );

    // B's value goes with B; the rest stays.
    d.client
        .request::<wsm::Close>(WorkspaceParams { id: b.clone() })
        .await
        .unwrap();
    let now = items.until(|i| i.len() == 3).await;
    assert_eq!(
        by_workspace(now),
        expect(&[(None, "all"), (Some(a), "a-3"), (Some(c), "")])
    );
    // So do the values of a removed workspace.
    d.client
        .request::<wsm::Remove>(WorkspaceParams { id: a.clone() })
        .await
        .unwrap();
    let now = items.until(|i| i.len() == 2).await;
    assert_eq!(by_workspace(now), expect(&[(None, "all"), (Some(c), "")]));
    d.stop().await;
}

/// The mod's Coqo lines that start with `prefix`.
fn said<'a>(lines: &'a [mm::ModLogLine], prefix: &str) -> Vec<&'a str> {
    lines
        .iter()
        .filter(|l| l.text.starts_with(prefix))
        .map(|l| l.text.as_str())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_status_flood_is_dropped_past_20_a_second_and_said_once() {
    let env = Env::new();
    let d = env.start().await;
    let mut items = Items::follow(&d).await;
    // 2,000 in a tight loop, then a line that follows them on its stdout.
    let script = tools_script(vec![
        json!({ "notify": {
            "method": "status/set",
            "params": { "item": "count", "text": "flood" },
            "count": 2000,
        } }),
        json!({ "log": { "level": "info", "message": "flooded" } }),
    ]);
    super::host::turn_on(&d, &tools_mod(&env, &script)).await;
    let lines = log_until(&d, "me.tools", |l| l.iter().any(|l| l.text == "flooded")).await;
    assert_eq!(
        said(&lines, "Dropped"),
        ["Dropped `status/set`: it sent more than 20 in a second. \
          Coqo drops the rest and says so only this once."],
    );
    // The first ones landed.
    items.until(|i| texts(i) == [("count", "flood")]).await;
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_values_are_for_open_workspaces_only_and_bounded() {
    use coqo_protocol::methods::workspace::{self as wsm, WorkspaceParams};

    let env = Env::new();
    let mut config = super::test_host();
    config.status_workspaces = 2;
    let d = env.start_with(config).await;
    let mut ids = Vec::new();
    for name in ["a", "b", "c", "closed"] {
        let dir = env.tmp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        ids.push(open(&d, &dir).await.id);
    }
    let [a, b, c, closed] = [&ids[0], &ids[1], &ids[2], &ids[3]];
    d.client
        .request::<wsm::Close>(WorkspaceParams { id: closed.clone() })
        .await
        .unwrap();
    let mut items = Items::follow(&d).await;

    let script = tools_script(vec![
        set(json!({ "item": "count", "text": "nope", "workspace": "ws-never-opened" })),
        set(json!({ "item": "count", "text": "closed", "workspace": closed.0 })),
        set(json!({ "item": "count", "text": "a-1", "workspace": a.0 })),
        set(json!({ "item": "count", "text": "b-1", "workspace": b.0 })),
        // A third workspace is over the limit of 2; A again is not.
        set(json!({ "item": "count", "text": "c-1", "workspace": c.0 })),
        set(json!({ "item": "count", "text": "a-2", "workspace": a.0 })),
        set(json!({ "item": "count", "text": "big",
            "onClick": { "type": "command", "id": "x".repeat(9000) } })),
        set(json!({ "item": "count", "text": "all" })),
    ]);
    super::host::turn_on(&d, &tools_mod(&env, &script)).await;
    let now = items
        .until(|i| {
            let mut t = texts(i);
            t.sort_unstable();
            t == [("count", "a-2"), ("count", "all"), ("count", "b-1")]
        })
        .await;
    assert!(
        now.iter().all(|i| i.workspace.as_ref() != Some(&c.0)),
        "{now:#?}"
    );
    let lines = log_until(&d, "me.tools", |l| said(l, "Refused").len() == 4).await;
    let mut refused = said(&lines, "Refused");
    refused.sort_unstable();
    let mut want = vec![
        "Refused `status/set` for `count`: workspace `ws-never-opened` isn't open".to_owned(),
        format!(
            "Refused `status/set` for `count`: workspace `{}` isn't open",
            closed.0
        ),
        "Refused `status/set` for `count`: it is set for 2 workspaces already; at most 2"
            .to_owned(),
        "Refused `status/set` for `count`: its `onClick` is 9026 bytes of JSON; at most 8192"
            .to_owned(),
    ];
    want.sort_unstable();
    assert_eq!(refused, want);
    d.stop().await;
}
