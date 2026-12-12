// SPDX-License-Identifier: Apache-2.0

//! [`DaemonLayoutStore`] against a daemon that holds a `workspace/setState`
//! while the test says so.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use coqo_client::{DaemonPaths, RuntimeDir};
use coqo_protocol::{
    Router, Server, ServerConfig,
    methods::workspace::{self as wsm},
};
use coqo_ui::{
    dock::{
        store::{LAYOUT_VERSION, LayoutStore, MemoryLayoutStore, SidebarLayout, WorkbenchLayout},
        tree::PaneTree,
    },
    test::TestAppContext,
};
use tokio::{runtime::Runtime, sync::watch};

use super::{DaemonLayoutStore, LAYOUT_KEY, parse};
use crate::{
    daemon::{self, ConnectionState, Daemon, DaemonConfig},
    test_support::wait_until,
};

/// What the daemon did with a `workspace/setState`, by the saved layout's
/// sidebar width.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Write {
    Received(f32),
    Stored(f32),
}

/// A daemon whose `workspace/setState` logs each call, and holds the one
/// that saves a sidebar of [`HELD`] until [`HeldDaemon::release`].
struct HeldDaemon {
    _runtime: Runtime,
    paths: DaemonPaths,
    log: Arc<Mutex<Vec<Write>>>,
    release: watch::Sender<bool>,
}

const HELD: f32 = 301.;

impl HeldDaemon {
    fn start(dir: &std::path::Path) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let paths = DaemonPaths::at(dir.join("run"));
        let log = Arc::new(Mutex::new(Vec::new()));
        let release = watch::channel(false).0;
        let (l, r) = (Arc::clone(&log), release.subscribe());
        let router = Router::new().method::<wsm::SetState, _, _>(move |_, p| {
            let (log, mut release) = (Arc::clone(&l), r.clone());
            async move {
                assert_eq!(p.key, LAYOUT_KEY);
                let width = parse(&p.value).expect("a layout").sidebar.width;
                log.lock().unwrap().push(Write::Received(width));
                if width == HELD {
                    let _ = release.wait_for(|r| *r).await;
                }
                log.lock().unwrap().push(Write::Stored(width));
                Ok(())
            }
        });
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        let entered = runtime.enter();
        RuntimeDir::create(paths.runtime_dir()).unwrap();
        let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
        runtime.spawn(coqo_protocol::unix::serve_unix(server, listener));
        drop(entered);
        Self {
            _runtime: runtime,
            paths,
            log,
            release,
        }
    }

    fn log(&self) -> Vec<Write> {
        self.log.lock().unwrap().clone()
    }
}

fn layout(width: f32) -> WorkbenchLayout {
    WorkbenchLayout {
        version: LAYOUT_VERSION,
        sidebar: SidebarLayout {
            width,
            pane: None,
            collapsed: None,
            chats_height: None,
        },
        dock: PaneTree::new().root().clone(),
        place_shown: false,
    }
}

/// Two saves of one workspace in a row, the first still unanswered when the
/// second is made (#388): the window's import of its old layout, then a
/// save with the tab just opened. Requests go out and are handled
/// concurrently, so the second must not be sent before the first is
/// answered, or the older layout can land last and overwrite the newer.
#[test]
fn a_save_lands_after_the_one_before_it() {
    let tmp = tempfile::tempdir().unwrap();
    let daemon = HeldDaemon::start(tmp.path());
    let mut cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = daemon.paths.clone();
    let store = cx.update(|cx| {
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        Rc::new(DaemonLayoutStore::new(
            Rc::new(MemoryLayoutStore::default()),
            "default",
            cx,
        ))
    });
    let settle = |cx: &mut TestAppContext| cx.run_until_parked();
    wait_until(&mut cx, settle, |cx| {
        cx.read(|cx| {
            assert!(matches!(
                Daemon::global(cx).unwrap().read(cx).state(),
                ConnectionState::Connected { .. }
            ));
        });
    });

    store.save("ws-1", &layout(HELD)).unwrap();
    store.save("ws-1", &layout(302.)).unwrap();
    wait_until(&mut cx, settle, |_| {
        assert_eq!(daemon.log().first(), Some(&Write::Received(HELD)));
    });
    // The first save is held: the second waits for it.
    cx.run_until_parked();
    daemon.release.send_replace(true);
    wait_until(&mut cx, settle, |_| {
        assert_eq!(
            daemon.log(),
            [
                Write::Received(HELD),
                Write::Stored(HELD),
                Write::Received(302.),
                Write::Stored(302.),
            ]
        );
    });
    assert_eq!(
        store.load("ws-1").unwrap().map(|l| l.sidebar.width),
        Some(302.)
    );
}
