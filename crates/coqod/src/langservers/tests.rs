// SPDX-License-Identifier: Apache-2.0

//! The installer against a local HTTP server and fake npm, Go and Java on a
//! temporary `PATH`. Nothing here downloads for real.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coqo_lsp_client::registry::{
    ArchiveAsset, ArchiveFormat, DocumentFilter, GoPin, InstallRecipe, PipPackage, Runtime,
};
use coqo_lsp_client::{Registry, ServerDef, managed};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::lsp::CommandSource;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::*;

const TIMEOUT: Duration = Duration::from_secs(10);

/// How the test server answers.
#[derive(Clone)]
enum Serve {
    /// The whole body.
    Body(Vec<u8>),
    /// A `Content-Length` of the whole, then half of it, then the
    /// connection closes: an interrupted download.
    Half(Vec<u8>),
    /// Half, then nothing more, ever: a download to cancel.
    Stall(Vec<u8>),
}

/// A local HTTP server answering every GET with `serve`. Its base URL.
async fn server(serve: Serve) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let serve = serve.clone();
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
                let (body, send) = match &serve {
                    Serve::Body(b) => (b.clone(), b.len()),
                    Serve::Half(b) | Serve::Stall(b) => (b.clone(), b.len() / 2),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body[..send]).await;
                let _ = sock.flush().await;
                if matches!(serve, Serve::Stall(_)) {
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    base
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A `.tar.gz` of `(path, contents, mode)` files and `(path, target)` links.
fn tar_gz(files: &[(&str, &str, u32)], links: &[(&str, &str)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for (path, body, mode) in files {
        let mut h = tar::Header::new_gnu();
        // Written raw: `set_path` would refuse the unsafe ones under test.
        let name = path.as_bytes();
        h.as_old_mut().name[..name.len()].copy_from_slice(name);
        h.set_size(body.len() as u64);
        h.set_mode(*mode);
        h.set_entry_type(tar::EntryType::Regular);
        h.set_cksum();
        b.append(&h, body.as_bytes()).unwrap();
    }
    for (path, target) in links {
        let mut h = tar::Header::new_gnu();
        let name = path.as_bytes();
        h.as_old_mut().name[..name.len()].copy_from_slice(name);
        let t = target.as_bytes();
        h.as_old_mut().linkname[..t.len()].copy_from_slice(t);
        h.set_size(0);
        h.set_mode(0o777);
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_cksum();
        b.append(&h, std::io::empty()).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

/// A stored (uncompressed) zip of `(path, contents, unix mode)`.
fn zip(entries: &[(&str, &str, u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, body, mode) in entries {
        let offset = out.len() as u32;
        let crc = {
            let mut h = flate2::Crc::new();
            h.update(body.as_bytes());
            h.sum()
        };
        let mut local = Vec::new();
        local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        local.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&(body.len() as u32).to_le_bytes());
        local.extend_from_slice(&(body.len() as u32).to_le_bytes());
        local.extend_from_slice(&(name.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&local);
        out.extend_from_slice(body.as_bytes());
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&[20, 3, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(body.len() as u32).to_le_bytes());
        central.extend_from_slice(&(body.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&(mode << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// A shell script `name` in `bin`.
fn script(bin: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(bin).unwrap();
    let p = bin.join(name);
    let mut f = std::fs::File::create(&p).unwrap();
    writeln!(f, "#!/bin/sh\n{body}").unwrap();
    drop(f);
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn doc() -> Vec<DocumentFilter> {
    vec![DocumentFilter::new("fake", &["*.fake"])]
}

/// A server installed from `base`'s archive of `body`, version `version`.
fn archive_def(
    base: &str,
    version: &str,
    format: ArchiveFormat,
    body: &[u8],
    entry: &str,
) -> ServerDef {
    ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::Archive {
            url_template: format!("{base}/{{version}}/{{asset}}"),
            version: version.into(),
            assets: vec![ArchiveAsset::pinned(
                "any",
                "fake.bin",
                format,
                &sha(body),
                body.len() as u64,
            )],
            entry: entry.into(),
        },
        None,
    )
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data/language-servers");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        Self {
            root,
            bin,
            _dir: dir,
        }
    }

    fn service(&self, defs: Vec<ServerDef>) -> LangServers {
        let mut registry = Registry::empty();
        for d in defs {
            registry.add(d);
        }
        LangServers::new(
            LangServersConfig {
                root: self.root.clone(),
                registry,
                env: runtime::Env {
                    path: Some(self.bin.clone().into_os_string()),
                    java_home: None,
                },
                platform: "linux-x64".into(),
                probe: false,
                home: None,
                runtimes: Vec::new(),
            },
            Ok(Http::loopback_for_tests("test")),
            None,
        )
    }

    /// What is under `<root>/<id>`, names only, sorted.
    fn listing(&self, id: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.root.join(id))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

async fn install(svc: &LangServers, def: &ServerDef) -> Result<String, ErrorObject> {
    tokio::time::timeout(TIMEOUT, svc.install_now(Arc::new(def.clone()), None))
        .await
        .expect("the install finished")
}

/// Settings' Language servers lists the free JVM servers with no setting
/// on, beside the IntelliJ server (ADR 0049).
#[tokio::test]
async fn the_free_jvm_servers_are_listed_by_default() {
    let fx = Fixture::new();
    let svc = LangServers::new(
        LangServersConfig {
            root: fx.root.clone(),
            registry: Registry::builtin(),
            env: runtime::Env {
                path: Some(fx.bin.clone().into_os_string()),
                java_home: None,
            },
            platform: "linux-x64".into(),
            probe: false,
            home: None,
            runtimes: coqo_lsp_client::lang::runtime_recipes(),
        },
        Ok(Http::loopback_for_tests("test")),
        None,
    );
    let ids: Vec<String> = svc
        .list(None)
        .await
        .servers
        .into_iter()
        .map(|s| s.id)
        .collect();
    for id in ["jdtls", "kotlin-lsp", "intellij-server"] {
        assert!(ids.iter().any(|i| i == id), "{id}: {ids:?}");
    }
}

async fn row(svc: &LangServers, id: &str) -> ManagedServer {
    svc.list(None)
        .await
        .servers
        .into_iter()
        .find(|s| s.id == id)
        .unwrap()
}

/// #817: a copy on `PATH` that said its build has expired is skipped here
/// as the manager skips it, and the row says so beside the copy in use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_copy_is_skipped_and_said() {
    let fx = Fixture::new();
    let exe = |p: &Path| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let def = ServerDef::new("fakels", "Fake LS", "fakels", doc()).install(
        InstallRecipe::Archive {
            url_template: "https://example.invalid/{asset}".into(),
            version: "1.0.0".into(),
            assets: Vec::new(),
            entry: "srv/bin/fakels".into(),
        },
        None,
    );
    let old = fx.bin.join("fakels");
    exe(&old);
    let svc = fx.service(vec![def]);
    let s = row(&svc, "fakels").await;
    assert_eq!(s.in_use.unwrap().source, CommandSource::Path);
    assert_eq!(s.note, None);

    let manager = LspManager::new(
        coqo_lsp_client::ManagerConfig {
            registry: Registry::empty(),
            ..coqo_lsp_client::ManagerConfig::default()
        },
        coqo_lsp_client::DiskHost::new(),
    );
    svc.attach(&manager);
    manager.mark_expired(&old);
    let s = row(&svc, "fakels").await;
    assert_eq!(s.in_use, None);
    assert_eq!(
        s.note,
        Some(format!("Your fakels at {} has expired.", old.display()))
    );

    exe(&fx.root.join("fakels/1.0.0/srv/bin/fakels"));
    let s = row(&svc, "fakels").await;
    assert_eq!(s.in_use.unwrap().source, CommandSource::Managed);
    assert_eq!(
        s.note,
        Some(format!(
            "Your fakels at {} has expired; using Coqo's.",
            old.display()
        ))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archive_installs_verified_and_is_used() {
    let fx = Fixture::new();
    let body = tar_gz(
        &[
            ("srv/bin/fakels", "#!/bin/sh\n", 0o644),
            ("srv/lib/a.jar", "x", 0o644),
        ],
        &[("srv/bin/alias", "fakels")],
    );
    let base = server(Serve::Body(body.clone())).await;
    let def = archive_def(
        &base,
        "1.0.0",
        ArchiveFormat::TarGz,
        &body,
        "srv/bin/fakels",
    );
    let svc = fx.service(vec![def.clone()]);

    let before = row(&svc, "fakels").await;
    assert!(before.in_use.is_none(), "not installed");
    let offer = before.offer.expect("an offer");
    assert_eq!(offer.bytes, Some(body.len() as u64));
    assert!(offer.from.ends_with("/1.0.0/fake.bin"), "{}", offer.from);
    assert!(!offer.approximate);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    let progress: InstallProgress = Arc::new(move |p| s.lock().unwrap().push(p.percentage));
    let v = tokio::time::timeout(
        TIMEOUT,
        svc.install_now(Arc::new(def.clone()), Some(progress)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(v, "1.0.0");
    assert!(
        seen.lock().unwrap().contains(&Some(90)),
        "download progress"
    );

    let entry = fx.root.join("fakels/1.0.0/srv/bin/fakels");
    let mode = std::fs::metadata(&entry).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755, "the entry is made executable");
    assert_eq!(
        std::fs::read_link(fx.root.join("fakels/1.0.0/srv/bin/alias")).unwrap(),
        Path::new("fakels")
    );
    assert_eq!(
        fx.listing("fakels"),
        ["1.0.0", "current"],
        "no staging left"
    );
    let after = row(&svc, "fakels").await;
    let used = after.in_use.expect("in use");
    assert_eq!(used.source, CommandSource::Managed);
    assert_eq!(used.version.as_deref(), Some("1.0.0"));
    assert!(after.update.is_none() && after.installing.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checksum_mismatch_is_refused_and_leaves_nothing() {
    let fx = Fixture::new();
    let body = tar_gz(&[("bin/fakels", "#!/bin/sh\n", 0o755)], &[]);
    let base = server(Serve::Body(body.clone())).await;
    let mut def = archive_def(&base, "1.0.0", ArchiveFormat::TarGz, &body, "bin/fakels");
    if let Some(InstallRecipe::Archive { assets, .. }) = &mut def.install {
        assets[0].sha256 = Some("00".repeat(32));
    }
    let svc = fx.service(vec![def.clone()]);
    let e = install(&svc, &def).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_INSTALL_FAILED);
    assert_eq!(e.data.as_ref().unwrap()["reason"], "checksum");
    assert!(
        e.message.contains("does not match the checksum"),
        "{}",
        e.message
    );
    assert!(
        fx.listing("fakels").is_empty(),
        "{:?}",
        fx.listing("fakels")
    );
    let r = row(&svc, "fakels").await;
    assert!(r.in_use.is_none());
    assert!(r.error.unwrap().contains("checksum"), "the row says why");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_without_a_pinned_checksum_is_never_fetched() {
    let fx = Fixture::new();
    let mut def = archive_def(
        "https://example.invalid",
        "1",
        ArchiveFormat::Plain,
        b"x",
        "x",
    );
    if let Some(InstallRecipe::Archive { assets, .. }) = &mut def.install {
        assets[0].sha256 = None;
    }
    let svc = fx.service(vec![def.clone()]);
    assert!(!svc.can_install(&def));
    let e = install(&svc, &def).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_INSTALL_BLOCKED);
    assert!(
        row(&svc, "fakels")
            .await
            .blocked
            .unwrap()
            .contains("no checksum")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_traversal_and_escaping_links_are_refused() {
    let cases: Vec<(&str, Vec<u8>, ArchiveFormat)> = vec![
        (
            "dotdot",
            tar_gz(&[("bin/fakels", "x", 0o755), ("../evil", "x", 0o644)], &[]),
            ArchiveFormat::TarGz,
        ),
        (
            "absolute",
            tar_gz(
                &[("bin/fakels", "x", 0o755), ("/tmp/evil", "x", 0o644)],
                &[],
            ),
            ArchiveFormat::TarGz,
        ),
        (
            "link out",
            tar_gz(
                &[("bin/fakels", "x", 0o755)],
                &[("bin/out", "../../../../etc")],
            ),
            ArchiveFormat::TarGz,
        ),
        (
            "absolute link",
            tar_gz(&[("bin/fakels", "x", 0o755)], &[("bin/out", "/etc/passwd")]),
            ArchiveFormat::TarGz,
        ),
        (
            "link through a link",
            tar_gz(
                &[("bin/fakels", "x", 0o755)],
                &[("up", "."), ("up/l", "..")],
            ),
            ArchiveFormat::TarGz,
        ),
        (
            "zip dotdot",
            zip(&[("bin/fakels", "x", 0o100_755), ("../evil", "x", 0o100_644)]),
            ArchiveFormat::Zip,
        ),
        (
            "zip link out",
            zip(&[
                ("bin/fakels", "x", 0o100_755),
                ("bin/out", "../../..", 0o120_777),
            ]),
            ArchiveFormat::Zip,
        ),
    ];
    for (what, body, format) in cases {
        let fx = Fixture::new();
        let base = server(Serve::Body(body.clone())).await;
        let def = archive_def(&base, "1.0.0", format, &body, "bin/fakels");
        let svc = fx.service(vec![def.clone()]);
        let e = install(&svc, &def).await.unwrap_err();
        assert_eq!(
            e.data.as_ref().unwrap()["reason"],
            "unsafe",
            "{what}: {}",
            e.message
        );
        assert!(
            fx.listing("fakels").is_empty(),
            "{what}: {:?}",
            fx.listing("fakels")
        );
        assert!(!fx.root.join("evil").exists() && !fx.root.join("fakels/evil").exists());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zip_with_links_inside_and_a_gz_install() {
    let fx = Fixture::new();
    let body = zip(&[
        ("k/", "", 0o040_755),
        ("k/bin/server", "#!/bin/sh\n", 0o100_755),
        ("k/legal/a/LICENSE", "text", 0o100_644),
        ("k/legal/b/LICENSE", "../a/LICENSE", 0o120_777),
    ]);
    let base = server(Serve::Body(body.clone())).await;
    let def = archive_def(&base, "2", ArchiveFormat::Zip, &body, "k/bin/server");
    let svc = fx.service(vec![def.clone()]);
    install(&svc, &def).await.unwrap();
    let v = fx.root.join("fakels/2");
    assert_eq!(
        std::fs::read_to_string(v.join("k/legal/b/LICENSE")).unwrap(),
        "text"
    );

    let fx = Fixture::new();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(b"#!/bin/sh\necho ra\n").unwrap();
    let body = gz.finish().unwrap();
    let base = server(Serve::Body(body.clone())).await;
    let def = archive_def(
        &base,
        "2026-11-23",
        ArchiveFormat::Gz,
        &body,
        "rust-analyzer",
    );
    let svc = fx.service(vec![def.clone()]);
    install(&svc, &def).await.unwrap();
    assert!(managed::is_usable(
        &fx.root.join("fakels/2026-11-23/rust-analyzer")
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_install_leaves_nothing_half_installed() {
    let fx = Fixture::new();
    let body = tar_gz(&[("bin/fakels", "#!/bin/sh\n", 0o755)], &[]);
    // The connection drops halfway.
    let base = server(Serve::Half(body.clone())).await;
    let def = archive_def(&base, "1.0.0", ArchiveFormat::TarGz, &body, "bin/fakels");
    let svc = fx.service(vec![def.clone()]);
    let e = install(&svc, &def).await.unwrap_err();
    assert_eq!(
        e.data.as_ref().unwrap()["reason"],
        "network",
        "{}",
        e.message
    );
    assert!(
        fx.listing("fakels").is_empty(),
        "{:?}",
        fx.listing("fakels")
    );

    // The daemon killed mid-install: a staging folder with the program in
    // it is never used, and the next install clears it.
    let stale = fx.root.join("fakels/.staging-1.0.0-dead/root/bin");
    std::fs::create_dir_all(&stale).unwrap();
    script(&stale, "fakels", "exit 0");
    let r = row(&svc, "fakels").await;
    assert!(r.in_use.is_none() && r.installed.is_empty(), "{r:?}");
    let base = server(Serve::Body(body.clone())).await;
    let def = archive_def(&base, "1.0.0", ArchiveFormat::TarGz, &body, "bin/fakels");
    install(&svc, &def).await.unwrap();
    assert_eq!(fx.listing("fakels"), ["1.0.0", "current"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_install_stops_and_leaves_nothing() {
    let fx = Fixture::new();
    let body = vec![7u8; 256 * 1024];
    let base = server(Serve::Stall(body.clone())).await;
    let def = archive_def(&base, "1.0.0", ArchiveFormat::Plain, &body, "fakels");
    let svc = fx.service(vec![def.clone()]);
    let started = svc.start_install("fakels").await.unwrap();
    assert!(started.installing.is_some(), "shown as installing at once");
    // Wait for the download to be under way.
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let r = row(&svc, "fakels").await;
        if r.installing
            .as_ref()
            .and_then(|p| p.percentage)
            .is_some_and(|p| p > 0)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the download never started: {r:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    svc.cancel("fakels").await.unwrap();
    let deadline = std::time::Instant::now() + TIMEOUT;
    let r = loop {
        let r = row(&svc, "fakels").await;
        if r.installing.is_none() {
            break r;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "still installing: {r:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(r.error.unwrap().contains("cancelled"));
    assert!(
        fx.listing("fakels").is_empty(),
        "{:?}",
        fx.listing("fakels")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn npm_installs_into_the_managed_folder_without_scripts() {
    let fx = Fixture::new();
    let log = fx.bin.join("npm.log");
    script(&fx.bin, "node", "echo v20.11.0");
    script(
        &fx.bin,
        "npm",
        &format!(
            r#"if [ "$1" = "--version" ]; then echo 10.2.0; exit 0; fi
echo "$@" > {log}
prefix=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--prefix" ]; then prefix="$2"; fi
  shift
done
/bin/mkdir -p "$prefix/node_modules/.bin" "$prefix/node_modules/fakels"
printf '#!/bin/sh\n' > "$prefix/node_modules/fakels/cli.js"
/bin/chmod +x "$prefix/node_modules/fakels/cli.js"
/bin/ln -s ../fakels/cli.js "$prefix/node_modules/.bin/fakels""#,
            log = log.display()
        ),
    );
    let def = ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::Npm {
            package: "fakels".into(),
            version: "1.2.3".into(),
            bin: "fakels".into(),
        },
        Some(Runtime::new("node", Some(18))),
    );
    let svc = fx.service(vec![def.clone()]);
    assert_eq!(row(&svc, "fakels").await.offer.unwrap().method, "npm");
    install(&svc, &def).await.unwrap();
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(args.contains("--ignore-scripts"), "{args}");
    assert!(args.contains("fakels@1.2.3"), "{args}");
    assert!(
        args.contains(".staging-1.2.3-"),
        "npm works in staging: {args}"
    );
    assert!(managed::is_usable(
        &fx.root.join("fakels/1.2.3/node_modules/.bin/fakels")
    ));
    assert_eq!(fx.listing("fakels"), ["1.2.3", "current"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_npm_leaves_nothing_and_says_why() {
    let fx = Fixture::new();
    script(&fx.bin, "node", "echo v20.11.0");
    script(
        &fx.bin,
        "npm",
        "if [ \"$1\" = \"--version\" ]; then echo 10; exit 0; fi\necho 'npm ERR! 404 Not Found' >&2\nexit 1",
    );
    let def = ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::Npm {
            package: "fakels".into(),
            version: "1.2.3".into(),
            bin: "fakels".into(),
        },
        Some(Runtime::new("node", Some(18))),
    );
    let svc = fx.service(vec![def.clone()]);
    let e = install(&svc, &def).await.unwrap_err();
    assert!(e.message.contains("404 Not Found"), "{}", e.message);
    assert!(
        fx.listing("fakels").is_empty(),
        "{:?}",
        fx.listing("fakels")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_installs_into_the_managed_gobin() {
    let fx = Fixture::new();
    script(
        &fx.bin,
        "go",
        r#"if [ "$1" = "version" ]; then echo "go version go1.24.1 linux/amd64"; exit 0; fi
[ "$1" = "install" ] || exit 2
[ "$2" = "example.com/fakels@v0.1.0" ] || exit 3
printf '#!/bin/sh\n' > "$GOBIN/fakels"
/bin/chmod +x "$GOBIN/fakels""#,
    );
    let def = ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::GoInstall {
            module: "example.com/fakels".into(),
            version: "v0.1.0".into(),
            bin: "fakels".into(),
            by_go: Vec::new(),
        },
        Some(Runtime::new("go", Some(1))),
    );
    let svc = fx.service(vec![def.clone()]);
    install(&svc, &def).await.unwrap();
    assert!(managed::is_usable(&fx.root.join("fakels/v0.1.0/fakels")));
}

/// A fake `go` reporting `version`, whose `go install` logs its arguments
/// and `GOTOOLCHAIN` and builds `fakels`, or fails as Go does for
/// `v0.2.0`, which needs Go 1.27.
fn fake_go(fx: &Fixture, version: &str, log: &Path) {
    script(
        &fx.bin,
        "go",
        &format!(
            r#"if [ "$1" = "version" ]; then echo "go version go{version}-X:nodwarf5 linux/amd64"; exit 0; fi
[ "$1" = "install" ] || exit 2
echo "$2 GOTOOLCHAIN=$GOTOOLCHAIN" >> {log}
if [ "$2" = "example.com/fakels@v0.2.0" ]; then
  echo "go: downloading example.com/fakels v0.2.0" >&2
  echo "go: example.com/fakels@v0.2.0 requires go >= 1.27.0 (running go {version}; GOTOOLCHAIN=local)" >&2
  exit 1
fi
printf '#!/bin/sh\n' > "$GOBIN/fakels"
/bin/chmod +x "$GOBIN/fakels""#,
            log = log.display()
        ),
    );
}

/// gopls's shape: v0.2.0 for Go 1.27, v0.1.5 for Go 1.26, v0.1.0 for 1.24.2.
fn by_go_def(by_go: bool) -> ServerDef {
    ServerDef::new("fakels", "Go (fake)", "fakels-not-on-path", doc()).install(
        InstallRecipe::GoInstall {
            module: "example.com/fakels".into(),
            version: "v0.2.0".into(),
            bin: "fakels".into(),
            by_go: if by_go {
                vec![
                    GoPin::new("1.27.0", "v0.2.0"),
                    GoPin::new("1.26.0", "v0.1.5"),
                    GoPin::new("1.24.2", "v0.1.0"),
                ]
            } else {
                Vec::new()
            },
        },
        Some(Runtime::new("go", Some(1))),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_installs_the_newest_version_the_users_go_builds() {
    // #536: Go 1.26.5 can't build the pinned v0.2.0, so v0.1.5 is installed,
    // with the user's own Go and no toolchain download.
    let fx = Fixture::new();
    let log = fx.bin.join("go.log");
    fake_go(&fx, "1.26.5", &log);
    let def = by_go_def(true);
    let svc = fx.service(vec![def.clone()]);
    let before = row(&svc, "fakels").await;
    assert_eq!(before.pinned.as_deref(), Some("v0.1.5"));
    assert_eq!(before.offer.unwrap().version, "v0.1.5");
    assert_eq!(before.blocked, None);

    assert_eq!(install(&svc, &def).await.unwrap(), "v0.1.5");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "example.com/fakels@v0.1.5 GOTOOLCHAIN=local\n"
    );
    assert!(managed::is_usable(&fx.root.join("fakels/v0.1.5/fakels")));
    let after = row(&svc, "fakels").await;
    assert_eq!(after.in_use.unwrap().source, CommandSource::Managed);
    // Not "Update to v0.2.0": this Go can't build it.
    assert_eq!(after.update, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_go_too_old_for_any_version_names_the_go_to_get() {
    let fx = Fixture::new();
    let log = fx.bin.join("go.log");
    fake_go(&fx, "1.22.9", &log);
    let def = by_go_def(true);
    let svc = fx.service(vec![def.clone()]);
    let blocked = row(&svc, "fakels").await.blocked.unwrap();
    let want_start = "fakels needs Go 1.24.2 or newer to build; found Go 1.22.9 at ";
    assert!(blocked.starts_with(want_start), "{blocked}");
    assert!(
        blocked.ends_with(". Update Go from go.dev, then Install again."),
        "{blocked}"
    );
    let e = install(&svc, &def).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_INSTALL_BLOCKED);
    assert_eq!(e.message, blocked);
    assert!(!log.exists(), "go install never ran");
    assert!(fx.listing("fakels").is_empty());
}

/// The bolt asks `can_install` from async code: for a `go install` with
/// per-Go versions it must not run the user's Go (a blocking `go version`
/// on a runtime worker).
#[test]
fn can_install_never_asks_go_which_version() {
    let fx = Fixture::new();
    let asked = fx.bin.join("asked");
    script(
        &fx.bin,
        "go",
        &format!(
            "touch {}\necho 'go version go1.26.5 linux/amd64'",
            asked.display()
        ),
    );
    let def = by_go_def(true);
    let svc = fx.service(vec![def.clone()]);
    assert!(svc.can_install(&def));
    assert!(!asked.exists(), "can_install ran go");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_saying_it_is_too_old_becomes_the_action_to_take() {
    // No per-Go versions: Go's own refusal, reworded as what to do.
    let fx = Fixture::new();
    let log = fx.bin.join("go.log");
    fake_go(&fx, "1.26.5", &log);
    let def = by_go_def(false);
    let svc = fx.service(vec![def.clone()]);
    let e = install(&svc, &def).await.unwrap_err();
    assert_eq!(
        e.message,
        "fakels v0.2.0 needs Go 1.27.0 or newer to build; you have Go 1.26.5. Update Go from \
         go.dev, then Install again; nothing was installed."
    );
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "example.com/fakels@v0.2.0 GOTOOLCHAIN=local\n"
    );
    assert!(fx.listing("fakels").is_empty());
}

/// A server installed from pinned Python wheels, `fakels` and a dependency.
fn pip_def() -> ServerDef {
    ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::Pip {
            packages: vec![
                PipPackage::pinned("fakels", "1.0.0", &[&"a".repeat(64), &"b".repeat(64)]),
                PipPackage::pinned("fakedep", "2.0", &[&"c".repeat(64)]),
            ],
            bin: "fakels".into(),
        },
        Some(Runtime::new("python", Some(3))),
    )
}

/// Runs the installed launcher of `fakels` with `arg`: what it printed.
fn run_launcher(fx: &Fixture, arg: &str) -> String {
    let out = std::process::Command::new(fx.root.join("fakels/1.0.0/bin/fakels"))
        .arg(arg)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pip_installs_pinned_wheels_into_a_private_virtualenv_with_uv() {
    let fx = Fixture::new();
    let log = fx.bin.join("uv.log");
    // A fake uv: `venv` makes a virtualenv whose python echoes its
    // arguments; `pip install` puts a console script in it, whose `#!` line
    // names the staging folder, as a real install's does.
    script(
        &fx.bin,
        "uv",
        &format!(
            r#"echo "$@" >> {log}
if [ "$1" = venv ]; then
  for a; do dir="$a"; done
  /bin/mkdir -p "$dir/bin"
  echo 'home = /usr/bin' > "$dir/pyvenv.cfg"
  printf '#!/bin/sh\necho "python $@"\n' > "$dir/bin/python"
  /bin/chmod +x "$dir/bin/python"
  exit 0
fi
if [ "$1" = pip ]; then
  prev=""
  for a; do
    [ "$prev" = --python ] && py="$a"
    [ "$prev" = -r ] && req="$a"
    prev="$a"
  done
  /bin/cat "$req" >> {log}
  printf '#!%s\nprint(1)\n' "$py" > "${{py%/python}}/fakels"
  /bin/chmod +x "${{py%/python}}/fakels"
  exit 0
fi
exit 2"#,
            log = log.display()
        ),
    );
    let def = pip_def();
    let svc = fx.service(vec![def.clone()]);
    let offer = row(&svc, "fakels").await.offer.unwrap();
    assert_eq!(
        (
            offer.method.as_str(),
            offer.what.as_str(),
            offer.version.as_str()
        ),
        ("pip", "fakels", "1.0.0")
    );
    install(&svc, &def).await.unwrap();
    let said = std::fs::read_to_string(&log).unwrap();
    assert!(
        said.contains("venv --quiet --no-project --managed-python --python 3.13 ")
            && said.contains(".staging-1.0.0-"),
        "a virtualenv in staging; with no Python on PATH, uv fetches one (#688): {said}"
    );
    assert!(
        said.contains("pip install --quiet --no-deps --require-hashes --only-binary :all: "),
        "only the pinned wheels, checked: {said}"
    );
    let (a, b, c) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
    assert!(
        said.contains(&format!(
            "fakels==1.0.0 --hash=sha256:{a} --hash=sha256:{b}\nfakedep==2.0 --hash=sha256:{c}\n"
        )),
        "{said}"
    );
    assert_eq!(fx.listing("fakels"), ["1.0.0", "current"]);
    // The launcher runs the script with the virtualenv's Python, from where
    // the install is now, not the staging folder the script names.
    assert!(managed::is_usable(&fx.root.join("fakels/1.0.0/bin/fakels")));
    let ran = run_launcher(&fx, "--stdio");
    assert!(
        ran.starts_with("python ") && ran.ends_with("/fakels/1.0.0/bin/../venv/bin/fakels --stdio"),
        "{ran}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pip_without_uv_uses_pythons_own_venv_and_pip() {
    let fx = Fixture::new();
    let log = fx.bin.join("python.log");
    // A fake python3 that can make a virtualenv (a copy of itself); in it,
    // `-m pip install` puts a program that is not a script (Ruff's binary).
    script(
        &fx.bin,
        "python3",
        &format!(
            r#"echo "$@" >> {log}
case "$1" in
  --version) echo "Python 3.12.1" ;;
  -c) echo venv-ok ;;
  -m)
    if [ "$2" = venv ]; then
      /bin/mkdir -p "$3/bin"
      echo 'home = /usr/bin' > "$3/pyvenv.cfg"
      /bin/cp "$0" "$3/bin/python"
    elif [ "$2" = pip ]; then
      bin="${{0%/python}}"
      printf 'ELF' > "$bin/fakels"
      /bin/chmod +x "$bin/fakels"
    fi ;;
esac"#,
            log = log.display()
        ),
    );
    let def = pip_def();
    let svc = fx.service(vec![def.clone()]);
    assert_eq!(row(&svc, "fakels").await.blocked, None);
    install(&svc, &def).await.unwrap();
    let said = std::fs::read_to_string(&log).unwrap();
    assert!(said.contains("-m venv "), "{said}");
    assert!(
        said.contains(
            "-m pip install --quiet --no-input --disable-pip-version-check --no-deps \
             --require-hashes --only-binary :all: -r "
        ),
        "{said}"
    );
    // A binary runs as it is.
    let launcher = std::fs::read_to_string(fx.root.join("fakels/1.0.0/bin/fakels")).unwrap();
    assert!(
        launcher.contains("exec \"$venv/bin/fakels\" \"$@\""),
        "{launcher}"
    );
    assert!(!launcher.contains("bin/python"), "{launcher}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_python_server_without_python_or_venv_says_what_to_install() {
    let fx = Fixture::new();
    let def = pip_def();
    let svc = fx.service(vec![def.clone()]);
    let e = install(&svc, &def).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_INSTALL_BLOCKED);
    assert_eq!(
        e.message,
        "Fake LS needs uv, or Python 3 or newer; neither was found. Install uv \
         (docs.astral.sh/uv), or Python 3 with its venv module, then try again."
    );
    // A Python without ensurepip (Debian's, without python3-venv).
    script(
        &fx.bin,
        "python3",
        "case \"$1\" in --version) echo 'Python 3.11.2' ;; *) echo 'No module named ensurepip' >&2; exit 1 ;; esac",
    );
    let svc = fx.service(vec![def.clone()]);
    let blocked = row(&svc, "fakels").await.blocked.unwrap();
    assert!(
        blocked.starts_with("Fake LS needs uv, or Python's venv module with pip; ")
            && blocked.ends_with(
                "has no ensurepip. Install uv (docs.astral.sh/uv), or your system's \
                 python3-venv package, then try again."
            ),
        "{blocked}"
    );
    // uv is enough: it finds a Python of its own.
    script(&fx.bin, "uv", "exit 0");
    let svc = fx.service(vec![def.clone()]);
    assert_eq!(row(&svc, "fakels").await.blocked, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_or_old_runtime_is_explained() {
    let fx = Fixture::new();
    let def = archive_def(
        "https://example.invalid",
        "1.63.0",
        ArchiveFormat::TarGz,
        b"x",
        "bin/jdtls",
    )
    .install(
        InstallRecipe::Archive {
            url_template: "https://example.invalid/{asset}".into(),
            version: "1.63.0".into(),
            assets: vec![ArchiveAsset::pinned(
                "any",
                "a.tar.gz",
                ArchiveFormat::TarGz,
                &"0".repeat(64),
                1,
            )],
            entry: "bin/jdtls".into(),
        },
        Some(Runtime::new("java", Some(25))),
    );
    let svc = fx.service(vec![def.clone()]);
    let e = install(&svc, &def).await.unwrap_err();
    assert_eq!(e.code, codes::LSP_INSTALL_BLOCKED);
    assert_eq!(
        e.message,
        "Fake LS needs a Java runtime 25 or newer; none was found. Install one, or set \
         JAVA_HOME to one, then try again."
    );
    // The bolt may still try: the install itself says why.
    assert!(svc.can_install(&def));

    // A Java 21 on PATH is too old.
    script(
        &fx.bin,
        "java",
        "echo 'openjdk version \"21.0.13\" 2025-10-21' >&2",
    );
    let svc = fx.service(vec![def.clone()]);
    let blocked = row(&svc, "fakels").await.blocked.unwrap();
    assert!(
        blocked.starts_with("Fake LS needs a Java runtime 25 or newer; found 21 at "),
        "{blocked}"
    );

    // No Node for an npm server.
    let npm = ServerDef::new("npmls", "TypeScript", "npmls-not-on-path", doc()).install(
        InstallRecipe::Npm {
            package: "x".into(),
            version: "1".into(),
            bin: "x".into(),
        },
        Some(Runtime::new("node", Some(18))),
    );
    // Another server on the same runtime: its own name, not the first
    // one's (#625).
    let other = ServerDef::new("otherls", "ESLint", "otherls-not-on-path", doc()).install(
        InstallRecipe::Npm {
            package: "y".into(),
            version: "1".into(),
            bin: "y".into(),
        },
        Some(Runtime::new("node", Some(18))),
    );
    let svc = fx.service(vec![npm, other]);
    let e = svc.start_install("npmls").await.unwrap_err();
    assert!(
        e.message
            .starts_with("TypeScript needs Node.js 18 or newer; none was found."),
        "{}",
        e.message
    );
    let e = svc.start_install("otherls").await.unwrap_err();
    assert!(
        e.message
            .starts_with("ESLint needs Node.js 18 or newer; none was found."),
        "{}",
        e.message
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_then_roll_back_then_remove() {
    let fx = Fixture::new();
    let v1 = tar_gz(&[("bin/fakels", "#!/bin/sh\necho 1\n", 0o755)], &[]);
    let v2 = tar_gz(&[("bin/fakels", "#!/bin/sh\necho 2\n", 0o755)], &[]);
    let base1 = server(Serve::Body(v1.clone())).await;
    let base2 = server(Serve::Body(v2.clone())).await;
    let def1 = archive_def(&base1, "1.0.0", ArchiveFormat::TarGz, &v1, "bin/fakels");
    let def2 = archive_def(&base2, "1.1.0", ArchiveFormat::TarGz, &v2, "bin/fakels");

    let old_coqo = fx.service(vec![def1.clone()]);
    install(&old_coqo, &def1).await.unwrap();

    // A newer Coqo pins 1.1.0: offered, never installed by itself.
    let new_coqo = fx.service(vec![def2.clone()]);
    let r = row(&new_coqo, "fakels").await;
    assert_eq!(r.update.as_deref(), Some("1.1.0"));
    assert_eq!(r.in_use.unwrap().version.as_deref(), Some("1.0.0"));

    install(&new_coqo, &def2).await.unwrap();
    let r = row(&new_coqo, "fakels").await;
    assert_eq!(r.in_use.unwrap().version.as_deref(), Some("1.1.0"));
    assert_eq!(r.previous.as_deref(), Some("1.0.0"), "the old one is kept");
    assert!(r.update.is_none());

    let r = new_coqo.rollback("fakels").await.unwrap();
    assert_eq!(r.in_use.unwrap().version.as_deref(), Some("1.0.0"));
    assert_eq!(r.update.as_deref(), Some("1.1.0"), "update offered again");
    assert_eq!(r.installed, ["1.0.0", "1.1.0"]);

    // A third version keeps only the newest two.
    let v3 = tar_gz(&[("bin/fakels", "#!/bin/sh\necho 3\n", 0o755)], &[]);
    let base3 = server(Serve::Body(v3.clone())).await;
    let def3 = archive_def(&base3, "1.2.0", ArchiveFormat::TarGz, &v3, "bin/fakels");
    install(&fx.service(vec![def3.clone()]), &def3)
        .await
        .unwrap();
    assert_eq!(
        managed::installed_versions(&fx.root, "fakels"),
        ["1.1.0", "1.2.0"]
    );

    let r = new_coqo.remove("fakels").await.unwrap();
    assert!(r.in_use.is_none() && r.installed.is_empty());
    assert!(!fx.root.join("fakels").exists());
    let leftovers: Vec<_> = std::fs::read_dir(&fx.root).unwrap().flatten().collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_users_own_server_is_preferred_and_shown() {
    let fx = Fixture::new();
    let body = tar_gz(&[("bin/fakels", "#!/bin/sh\n", 0o755)], &[]);
    let base = server(Serve::Body(body.clone())).await;
    let def = ServerDef::new("fakels", "Fake LS", "fakels", doc()).install(
        InstallRecipe::Archive {
            url_template: format!("{base}/{{asset}}"),
            version: "1.0.0".into(),
            assets: vec![ArchiveAsset::pinned(
                "any",
                "f",
                ArchiveFormat::TarGz,
                &sha(&body),
                body.len() as u64,
            )],
            entry: "bin/fakels".into(),
        },
        None,
    );
    let svc = fx.service(vec![def.clone()]);
    install(&svc, &def).await.unwrap();
    assert_eq!(
        row(&svc, "fakels").await.in_use.unwrap().source,
        CommandSource::Managed
    );
    let mine = script(&fx.bin, "fakels", "exit 0");
    let used = row(&svc, "fakels").await.in_use.unwrap();
    assert_eq!(used.source, CommandSource::Path, "yours wins");
    assert_eq!(used.path, mine.display().to_string());
}

#[test]
fn the_builtin_pins_are_complete() {
    // Every builtin download Coqo offers has a pinned sha256 and size, over
    // https, for the two platforms Coqo ships on.
    for def in Registry::builtin().all() {
        let Some(recipe @ InstallRecipe::Archive { assets, .. }) = &def.install else {
            continue;
        };
        for a in assets {
            let sha = a.sha256.as_deref().unwrap_or_default();
            assert!(
                sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "{} {}",
                def.id,
                a.asset
            );
            assert!(a.size.is_some(), "{} {}", def.id, a.asset);
        }
        for platform in ["linux-x64", "darwin-arm64"] {
            let (_, url) = recipe
                .archive_for(platform)
                .unwrap_or_else(|| panic!("{} on {platform}", def.id));
            assert!(url.starts_with("https://"), "{url}");
        }
    }
}

/// The pinned upstream archives unpack with the safe unpacker. Not run on
/// CI (it needs the real downloads): `COQO_LS_ARCHIVES=<folder with them>
/// cargo test -p coqod --lib real_archives -- --ignored`.
#[test]
#[ignore = "needs the real downloads in COQO_LS_ARCHIVES"]
fn real_archives_unpack() {
    let dir = PathBuf::from(std::env::var_os("COQO_LS_ARCHIVES").expect("COQO_LS_ARCHIVES"));
    for def in Registry::builtin().all() {
        let Some(recipe @ InstallRecipe::Archive { assets, .. }) = &def.install else {
            continue;
        };
        for a in assets {
            let file = dir.join(&a.asset);
            if !file.exists() {
                eprintln!("skipped {}", a.asset);
                continue;
            }
            let (got, size) = coqo_updater::verify::sha256_file(&file).unwrap();
            assert_eq!(Some(got), a.sha256, "{}", a.asset);
            assert_eq!(Some(size), a.size, "{}", a.asset);
            let into = tempfile::tempdir().unwrap();
            unpack::unpack(&file, a.format, into.path(), &recipe.entry()).unwrap();
            assert!(into.path().join(recipe.entry()).exists(), "{}", a.asset);
            eprintln!("ok {}", a.asset);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_projects_own_server_is_preferred_and_shown_as_the_projects() {
    use coqo_protocol::methods::workspace::OpenParams;
    let fx = Fixture::new();
    let data = fx.root.parent().unwrap().to_path_buf();
    let project = data.parent().unwrap().join("shop");
    std::fs::create_dir_all(&project).unwrap();
    let defs: Vec<ServerDef> = ["vtsls", "phpactor"]
        .iter()
        .map(|id| Registry::builtin().get(id).unwrap().as_ref().clone())
        .collect();
    let svc = fx.service(defs);
    let workspaces = Arc::new(
        crate::workspace::WorkspaceService::open(coqo_storage::DataDirs::at(&data)).unwrap(),
    );
    svc.attach_workspaces(Arc::clone(&workspaces));
    let ws = workspaces
        .open_workspace(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap()
        .id;
    for (id, local) in [("vtsls", "node_modules/.bin"), ("phpactor", "vendor/bin")] {
        script(&fx.bin, id, "exit 0");
        let in_use = |list: ListResult| {
            list.servers
                .into_iter()
                .find(|s| s.id == id)
                .and_then(|s| s.in_use)
                .unwrap()
        };
        let used = in_use(svc.list(Some(&ws.0)).await);
        assert_eq!(used.source, CommandSource::Path, "{id}");
        let local = script(&project.join(local), id, "exit 0");
        let used = in_use(svc.list(Some(&ws.0)).await);
        assert_eq!(used.source, CommandSource::Project, "{id}");
        assert_eq!(
            Path::new(&used.path).canonicalize().unwrap(),
            local.canonicalize().unwrap()
        );
        // Without a workspace there is no project.
        assert_eq!(in_use(svc.list(None).await).source, CommandSource::Path);
    }
}

/// Runtimes (#687): a fake JDK 17 served by the local server, pinned to
/// `body`'s checksum (`sha256`, when given, instead).
fn runtime_service(fx: &Fixture, base: &str, body: &[u8], sha256: Option<String>) -> LangServers {
    use coqo_lsp_client::runtimes::{RuntimeAsset, RuntimeRecipe};
    let svc = fx.service(Vec::new());
    let mut config = svc.inner.config.clone();
    config.runtimes = vec![RuntimeRecipe {
        name: "jdk".into(),
        version: "17".into(),
        label: "JDK 17".into(),
        release: "17.0.21.1+2".into(),
        url_template: format!("{base}/{{asset}}"),
        assets: vec![RuntimeAsset::new(
            ArchiveAsset::pinned(
                "linux-x64",
                "jdk17.tar.gz",
                ArchiveFormat::TarGz,
                &sha256.unwrap_or_else(|| sha(body)),
                body.len() as u64,
            ),
            "jdk-17.0.21.1+2",
        )],
        entry: "bin/javac".into(),
    }];
    LangServers::new(config, Ok(Http::loopback_for_tests("test")), None)
}

fn fake_jdk() -> Vec<u8> {
    tar_gz(
        &[
            ("jdk-17.0.21.1+2/bin/java", "#!/bin/sh\n", 0o755),
            ("jdk-17.0.21.1+2/bin/javac", "#!/bin/sh\n", 0o755),
            (
                "jdk-17.0.21.1+2/release",
                "JAVA_VERSION=\"17.0.21.1\"\n",
                0o644,
            ),
        ],
        &[],
    )
}

/// What a provide reported, by title and message.
fn recorder() -> (
    coqo_lsp_client::ProvideProgress,
    Arc<std::sync::Mutex<Vec<String>>>,
) {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    let progress: coqo_lsp_client::ProvideProgress = Arc::new(move |p| {
        s.lock()
            .unwrap()
            .push(format!("{}: {}", p.title, p.message.unwrap_or_default()));
    });
    (progress, seen)
}

/// A runtime a server needs is installed verified under
/// `<data>/runtimes/<name>/<version>`, found there the next time without a
/// download, and removed once no server used it for a month.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_runtime_installs_verified_is_shared_and_is_swept_when_unused() {
    use coqo_lsp_client::runtimes::{self, Requirement};
    let fx = Fixture::new();
    let body = fake_jdk();
    let base = server(Serve::Body(body.clone())).await;
    let svc = runtime_service(&fx, &base, &body, None);
    let data = fx.root.parent().unwrap().to_path_buf();
    let (progress, seen) = recorder();
    let need = Requirement::runtime("jdk", "17", "for this Gradle build");
    tokio::time::timeout(TIMEOUT, svc.provide("jdtls", vec![need], progress))
        .await
        .unwrap()
        .unwrap();
    let home = runtimes::home(&data, "jdk", "17").expect("installed");
    assert_eq!(
        home,
        data.join("runtimes/jdk/17/jdk-17.0.21.1+2"),
        "under <data>/runtimes/<name>/<version>"
    );
    assert!(home.join("bin/javac").is_file());
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .all(|s| s.starts_with("Installing JDK 17 for this Gradle build: ")),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|s| s.contains("Downloading jdk17.tar.gz")),
        "{seen:?}"
    );
    let names: Vec<String> = std::fs::read_dir(data.join("runtimes/jdk"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names.iter().any(|n| n.starts_with(".staging")),
        "{names:?}"
    );

    // Another server finds it without a download: the server is gone.
    let svc2 = runtime_service(&fx, "http://127.0.0.1:9", &body, None);
    let (progress, seen) = recorder();
    let again = svc2
        .ensure_runtime("jdk", "17", "for kotlin-lsp", &progress)
        .await
        .unwrap();
    assert_eq!(again, home);
    assert!(seen.lock().unwrap().is_empty(), "nothing was installed");

    // Used recently: kept. Unused for long: removed.
    svc.sweep_runtimes().await;
    assert!(runtimes::home(&data, "jdk", "17").is_some());
    let used = data.join("runtimes/jdk/.used-17");
    let old = std::time::SystemTime::now() - runtimes::UNUSED_AFTER - Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(&used)
        .unwrap()
        .set_modified(old)
        .unwrap();
    svc.sweep_runtimes().await;
    assert!(runtimes::home(&data, "jdk", "17").is_none());
    assert!(!data.join("runtimes/jdk/17").exists());
}

/// A corrupted runtime download is refused before it is unpacked, the
/// server says why, and nothing of it stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_corrupted_runtime_download_is_refused_and_leaves_nothing() {
    use coqo_lsp_client::runtimes::{self, Requirement};
    let fx = Fixture::new();
    let body = fake_jdk();
    let mut corrupted = body.clone();
    let mid = corrupted.len() / 2;
    corrupted[mid] ^= 0xff;
    let base = server(Serve::Body(corrupted)).await;
    let svc = runtime_service(&fx, &base, &body, None);
    let data = fx.root.parent().unwrap().to_path_buf();
    let (progress, _) = recorder();
    let need = Requirement::runtime("jdk", "17", "for JDT LS");
    let e = tokio::time::timeout(TIMEOUT, svc.provide("jdtls", vec![need], progress))
        .await
        .unwrap()
        .unwrap_err();
    assert!(e.starts_with("Couldn't install JDK 17 for JDT LS: "), "{e}");
    assert!(e.contains("does not match the checksum Coqo pins"), "{e}");
    assert!(e.contains("nothing was installed"), "{e}");
    assert!(runtimes::home(&data, "jdk", "17").is_none());
    let left: Vec<String> = std::fs::read_dir(data.join("runtimes/jdk"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // Coqo has no download of a version it doesn't pin.
    let (progress, _) = recorder();
    let need = Requirement::runtime("jdk", "23", "for this Gradle build");
    let e = svc
        .provide("jdtls", vec![need], progress)
        .await
        .unwrap_err();
    assert!(e.contains("Coqo has no jdk 23"), "{e}");
}

/// A Gradle wrapper whose SHA-256 is the one gradle.org publishes for its
/// version is recorded as official; another is not (#687).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_official_wrapper_is_recorded_and_another_is_not() {
    use coqo_lsp_client::runtimes;
    let fx = Fixture::new();
    let data = fx.root.parent().unwrap().to_path_buf();
    let jar = fx.bin.join("gradle-wrapper.jar");
    std::fs::write(&jar, b"the official wrapper").unwrap();
    let official = sha(b"the official wrapper");
    let base = server(Serve::Body(format!("{official}\n").into_bytes())).await;
    let svc = fx.service(Vec::new());
    let url = format!("{base}/gradle-9.2.1-wrapper.jar.sha256");
    svc.check_official(&jar, &url).await.unwrap();
    assert!(runtimes::official(&data).contains(&official));

    let other = fx.bin.join("other-wrapper.jar");
    std::fs::write(&other, b"someone's own wrapper").unwrap();
    let e = svc.check_official(&other, &url).await.unwrap_err();
    assert!(e.contains("is not the one"), "{e}");
    assert!(!runtimes::official(&data).contains(&sha(b"someone's own wrapper")));
    // Not knowing doesn't stop the server: it decides, and asks.
    let (progress, _) = recorder();
    let need = coqo_lsp_client::runtimes::Requirement::OfficialFile {
        file: other,
        checksum_url: url,
    };
    svc.provide("jdtls", vec![need], progress).await.unwrap();
}

/// #688: a service whose one runtime recipe, `name`/`version`, is
/// `body` served from `base`, its home `home` and program `entry`, and
/// whose servers are `defs`.
fn tool_service(
    fx: &Fixture,
    defs: Vec<ServerDef>,
    recipe: (&str, &str, &str, &str),
    base: &str,
    body: &[u8],
) -> LangServers {
    use coqo_lsp_client::runtimes::{RuntimeAsset, RuntimeRecipe};
    let (name, version, home, entry) = recipe;
    let svc = fx.service(defs);
    let mut config = svc.inner.config.clone();
    config.runtimes = vec![RuntimeRecipe {
        name: name.into(),
        version: version.into(),
        label: format!("{name} {version}"),
        release: version.into(),
        url_template: format!("{base}/{{asset}}"),
        assets: vec![RuntimeAsset::new(
            ArchiveAsset::pinned(
                "linux-x64",
                &format!("{name}.tar.gz"),
                ArchiveFormat::TarGz,
                &sha(body),
                body.len() as u64,
            ),
            home,
        )],
        entry: entry.into(),
    }];
    LangServers::new(config, Ok(Http::loopback_for_tests("test")), None)
}

/// A fake npm script: logs its arguments and `PATH` to `log`, and puts
/// `fakels` in `--prefix`'s `node_modules/.bin`.
fn fake_npm(log: &Path) -> String {
    format!(
        r#"if [ "$1" = "--version" ]; then echo 10.2.0; exit 0; fi
echo "$@" > {log}
echo "PATH=$PATH" >> {log}
prefix=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--prefix" ]; then prefix="$2"; fi
  shift
done
/bin/mkdir -p "$prefix/node_modules/.bin"
printf '#!/bin/sh\n' > "$prefix/node_modules/.bin/fakels"
/bin/chmod +x "$prefix/node_modules/.bin/fakels""#,
        log = log.display()
    )
}

/// With no Node.js on `PATH`, an npm server's install gets Coqo's Node.js
/// first, verified, and runs its npm with Coqo's Node.js first on `PATH`;
/// nothing tells the user to install Node.js (#688). The user's Node.js
/// 18 or newer wins.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_npm_server_without_node_installs_coqos_node_first() {
    let fx = Fixture::new();
    let log = fx.bin.join("npm.log");
    // Node's tarball: `bin/node` (here a shell), and npm's own script.
    let npm = fake_npm(&log);
    let body = tar_gz(
        &[
            (
                "node-v26/bin/node",
                "#!/bin/sh\nexec /bin/sh \"$@\"\n",
                0o755,
            ),
            ("node-v26/lib/node_modules/npm/bin/npm-cli.js", &npm, 0o644),
        ],
        &[],
    );
    let base = server(Serve::Body(body.clone())).await;
    let def = ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::Npm {
            package: "fakels".into(),
            version: "1.2.3".into(),
            bin: "fakels".into(),
        },
        Some(Runtime::new("node", Some(18)).provided_on_path("node", "26")),
    );
    let recipe = ("node", "26", "node-v26", "bin/node");
    let svc = tool_service(&fx, vec![def.clone()], recipe, &base, &body);
    // Not blocked: Coqo provides it.
    assert_eq!(row(&svc, "fakels").await.blocked, None);
    install(&svc, &def).await.unwrap();
    let said = std::fs::read_to_string(&log).unwrap();
    let node_bin = fx
        .root
        .parent()
        .unwrap()
        .join("runtimes/node/26/node-v26/bin");
    assert!(said.contains("install --prefix "), "{said}");
    assert!(said.contains("fakels@1.2.3"), "{said}");
    assert!(
        said.contains(&format!("PATH={}:", node_bin.display())),
        "Coqo's Node.js first on npm's PATH: {said}"
    );
    assert!(managed::is_usable(
        &fx.root.join("fakels/1.2.3/node_modules/.bin/fakels")
    ));

    // The user's Node.js 18 or newer wins: nothing of Coqo's is installed.
    let fx = Fixture::new();
    script(&fx.bin, "node", "echo v20.11.0");
    let theirs = fx.bin.join("theirs.log");
    script(&fx.bin, "npm", &fake_npm(&theirs));
    let svc = tool_service(&fx, vec![def.clone()], recipe, &base, &body);
    install(&svc, &def).await.unwrap();
    assert!(theirs.exists());
    assert!(!fx.root.parent().unwrap().join("runtimes/node").exists());
}

/// By hand (#688): the real pinned Node.js, uv and Go, and the real npm,
/// Python and Go servers installed with them, on a `PATH` with none of
/// them (only `env` and `sh`). `COQO_REAL_RUNTIMES` is the data folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "downloads the real runtimes and servers into COQO_REAL_RUNTIMES"]
async fn real_runtimes_install_servers_with_nothing_on_path() {
    let Some(data) = std::env::var_os("COQO_REAL_RUNTIMES").map(PathBuf::from) else {
        return;
    };
    let bin = data.join("688-bin");
    std::fs::create_dir_all(&bin).unwrap();
    for tool in ["env", "sh"] {
        let _ = std::os::unix::fs::symlink(format!("/usr/bin/{tool}"), bin.join(tool));
    }
    let mut config = LangServersConfig::new(data.join("language-servers"));
    config.env = runtime::Env {
        path: Some(bin.clone().into_os_string()),
        java_home: None,
    };
    config.probe = false;
    let svc = LangServers::new(config, Http::new("0.0.0").map_err(|e| e.to_string()), None);
    let registry = Registry::builtin();
    for id in ["vtsls", "pyright", "basedpyright", "gopls"] {
        let def = registry.get(id).unwrap();
        let started = std::time::Instant::now();
        let v = svc
            .install_now(Arc::clone(def), None)
            .await
            .unwrap_or_else(|e| panic!("{id}: {}", e.message));
        eprintln!("{id} {v} installed in {:?}", started.elapsed());
    }
}

/// With no `go` on `PATH`, gopls's install gets Coqo's Go first (#688).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_go_server_without_go_installs_coqos_go_first() {
    let fx = Fixture::new();
    let go = r#"#!/bin/sh
if [ "$1" = "version" ]; then echo "go version go1.27.4 linux/amd64"; exit 0; fi
[ "$1" = "install" ] || exit 2
[ "$GOTOOLCHAIN" = local ] || exit 4
printf '#!/bin/sh\n' > "$GOBIN/fakels"
/bin/chmod +x "$GOBIN/fakels"
"#;
    let body = tar_gz(&[("go/bin/go", go, 0o755)], &[]);
    let base = server(Serve::Body(body.clone())).await;
    let def = ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::GoInstall {
            module: "example.com/fakels".into(),
            version: "v0.1.0".into(),
            bin: "fakels".into(),
            by_go: Vec::new(),
        },
        Some(Runtime::new("go", Some(1)).provided_on_path("go", "1.27.4")),
    );
    let recipe = ("go", "1.27.4", "go", "bin/go");
    let svc = tool_service(&fx, vec![def.clone()], recipe, &base, &body);
    assert_eq!(row(&svc, "fakels").await.blocked, None);
    install(&svc, &def).await.unwrap();
    assert!(managed::is_usable(&fx.root.join("fakels/v0.1.0/fakels")));
    assert!(managed::is_usable(
        &fx.root
            .parent()
            .unwrap()
            .join("runtimes/go/1.27.4/go/bin/go")
    ));
}

/// With neither uv nor a Python whose `venv` works, a Python server's
/// install gets Coqo's uv, which fetches a Python into Coqo's folder when
/// there is none, and uses the user's Python when there is one (#688).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_python_server_without_uv_or_python_installs_coqos_uv() {
    let fx = Fixture::new();
    let log = fx.bin.join("uv.log");
    let uv = format!(
        r#"#!/bin/sh
echo "$@ UV_PYTHON_DOWNLOADS=$UV_PYTHON_DOWNLOADS UV_PYTHON_INSTALL_DIR=$UV_PYTHON_INSTALL_DIR" >> {log}
if [ "$1" = venv ]; then
  for a; do dir="$a"; done
  /bin/mkdir -p "$dir/bin"
  printf '#!/bin/sh\necho "python $@"\n' > "$dir/bin/python"
  /bin/chmod +x "$dir/bin/python"
  exit 0
fi
if [ "$1" = pip ]; then
  prev=""
  for a; do
    [ "$prev" = --python ] && py="$a"
    prev="$a"
  done
  printf '#!%s\nprint(1)\n' "$py" > "${{py%/python}}/fakels"
  /bin/chmod +x "${{py%/python}}/fakels"
  exit 0
fi
exit 2
"#,
        log = log.display()
    );
    let home = "uv-x86_64-unknown-linux-gnu";
    let body = tar_gz(&[(&format!("{home}/uv"), &uv, 0o755)], &[]);
    let base = server(Serve::Body(body.clone())).await;
    let def = ServerDef::new("fakels", "Fake LS", "fakels-not-on-path", doc()).install(
        InstallRecipe::Pip {
            packages: vec![PipPackage::pinned("fakels", "1.0.0", &[&"a".repeat(64)])],
            bin: "fakels".into(),
        },
        Some(Runtime::new("python", Some(3)).provided_by("uv", "0.13.12")),
    );
    let recipe = ("uv", "0.13.12", home, "uv");
    let svc = tool_service(&fx, vec![def.clone()], recipe, &base, &body);
    assert_eq!(row(&svc, "fakels").await.blocked, None);
    install(&svc, &def).await.unwrap();
    let said = std::fs::read_to_string(&log).unwrap();
    let data = fx.root.parent().unwrap();
    assert!(
        said.contains(&format!(
            "venv --quiet --no-project --managed-python --python {} ",
            coqo_lsp_client::lang::tools::PYTHON
        )) && said.contains(&format!(
            "UV_PYTHON_DOWNLOADS=automatic UV_PYTHON_INSTALL_DIR={}",
            data.join("runtimes/.uv-python").display()
        )),
        "uv fetches a Python into Coqo's folder: {said}"
    );
    assert!(managed::is_usable(&fx.root.join("fakels/1.0.0/bin/fakels")));

    // A Python without ensurepip (Debian's without python3-venv): Coqo's
    // uv makes the virtualenv with it, downloading nothing.
    let fx = Fixture::new();
    let python = script(
        &fx.bin,
        "python3",
        "case \"$1\" in --version) echo 'Python 3.11.2' ;; *) echo 'No module named ensurepip' >&2; exit 1 ;; esac",
    );
    let svc = tool_service(&fx, vec![def.clone()], recipe, &base, &body);
    std::fs::remove_file(&log).unwrap();
    install(&svc, &def).await.unwrap();
    let said = std::fs::read_to_string(&log).unwrap();
    assert!(
        said.contains(&format!(
            "venv --quiet --no-project --no-python-downloads --python {} ",
            python.display()
        )) && said.contains("UV_PYTHON_DOWNLOADS=never"),
        "{said}"
    );
}
