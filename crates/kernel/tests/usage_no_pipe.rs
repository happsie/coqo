// SPDX-License-Identifier: Apache-2.0

//! #1064: reading a process's memory waits on no other process's pipe.
//!
//! macOS has no `pipe2`, so a child's stdout pipe gets close-on-exec only
//! after `pipe()` returns. A process spawned on another thread in between
//! (a language server starting) inherits the write end and holds it open
//! for as long as it runs. When `tree_usage` asked `ps`, it read `ps`'s
//! stdout to the end, which then never came: `lsp/servers` and every test
//! polling it hung until the server stopped.
//!
//! This forces that ordering: the `ps` on `PATH` leaves a process behind
//! that holds its stdout. The usage must come back anyway.
//!
//! Its own test binary, with one test: it changes `PATH` before anything
//! else runs.

#![cfg(target_os = "macos")]

use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use coqo_kernel::supervisor::{resource_usage, tree_usage};

#[test]
fn usage_waits_on_no_pipe_another_process_holds() {
    let dir = tempfile::tempdir().unwrap();
    let ps = dir.path().join("ps");
    // Prints a row for this process, then leaves `sleep` holding stdout.
    std::fs::write(
        &ps,
        "#!/bin/sh\necho \"$PPID 1 1024\"\nsleep 30 &\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&ps, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![dir.path().to_path_buf()];
    dirs.extend(std::env::split_paths(&path));
    #[allow(unsafe_code)]
    // SAFETY: no other thread runs yet: the runtime starts below, and this
    // binary has no other test.
    unsafe {
        std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let me = std::process::id();
        let tree = tokio::time::timeout(Duration::from_secs(10), tree_usage(me))
            .await
            .expect("tree_usage waited on a pipe another process holds")
            .unwrap()
            .expect("this process");
        assert!(tree.rss_bytes > 0 && tree.processes >= 1, "{tree:?}");
        let usage = tokio::time::timeout(Duration::from_secs(10), resource_usage(me))
            .await
            .expect("resource_usage waited on a pipe another process holds")
            .unwrap()
            .expect("this process");
        assert!(usage.rss_bytes > 0, "{usage:?}");
    });
}
