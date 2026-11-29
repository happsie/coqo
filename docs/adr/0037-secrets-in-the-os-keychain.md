# 37. Secrets in the OS keychain: keyring-rs, pure-Rust Secret Service, write-only routes

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #19 (epic #15; PLAN §9). The foundation for GitHub sign-in (#102) and the PR Inbox (M8, epic #101).

## Context

PLAN §9 says secrets live only in the OS keychain, never in files or logs. The PR Inbox needs a GitHub token per host, and later features will need API keys. Coqo needs one place that stores them, one type that cannot be logged by accident, and a clear error when a Linux desktop has no keychain.

## Decision

**keyring-rs, linked the way it recommends for applications.** keyring v4 split into `keyring-core` (the API) and one crate per platform store. The `keyring` crate itself is now an all-in-one sample, and its docs tell applications to link `keyring-core` and the stores they want directly. `coqo-secrets` does that:
- **macOS:** `apple-native-keyring-store` with `keychain`: a generic password item in the user's login keychain, with service `coqo` and the key as its account.
- **Linux and the BSDs:** `zbus-secret-service-keyring-store` with `crypto-rust`. It is the Secret Service (GNOME Keyring, KWallet, KeePassXC) over D-Bus in pure Rust: zbus, which the workspace already builds, plus RustCrypto for the session encryption. It needs no libdbus or libsecret headers at build time and no C library at run time. Values cross D-Bus encrypted (a Diffie-Hellman session), so even a D-Bus trace never shows one in the clear. Items carry the attributes `service = coqo` and `username = <key>`, and the label `Coqo: <key>` for the keyring app.
- *Rejected:* `dbus-secret-service-keyring-store`, which links libdbus, a C build dependency (the `vendored` feature builds it from source). `linux-keyutils` is the kernel keyring, which is lost at logout. `keyring` v1 mode keeps the store in a process-wide `LazyLock`, so a daemon that started before the keyring could never use it.
- All of them are MIT/Apache-2.0, and `cargo deny check` passes.

**No keychain is an error, never a fallback.** On first use the store connects to the platform. If that fails (no session bus, or nothing owns `org.freedesktop.secrets`), every call fails with `SecretError::Unavailable` and protocol code `SECRETS_UNAVAILABLE` (2401). The message says what to do: "No Secret Service is available (…). Install and start GNOME Keyring, KWallet or KeePassXC with its Secret Service integration, then try again. Coqo keeps secrets only in the OS keychain, never in a file." Nothing is ever written to a file. The store opens lazily, so a daemon start never connects or prompts. It opens again after a platform failure, so starting a keyring later works without restarting the daemon. A locked keychain or a refused prompt is `SECRETS_LOCKED` (2402).

**`Secret`, a value that cannot be logged.** `coqo_protocol::Secret` wraps a `Zeroizing<String>`:
- `Debug` prints `Secret(<redacted>)` and `Display` prints `<redacted>`.
- Equality is constant-time.
- The value is zeroed on drop. This is best effort: copies in buffers it passed through, such as the request frame, are not zeroed.

It still serializes as the plain string, because `secrets/set` has to carry it. It lives in `coqo-protocol` so the wire type and the store share it without the protocol crate pulling in keyring code.

**Errors never carry a value.** keyring-core errors can: `BadEncoding` and `BadDataFormat` hold the stored bytes. `coqo-secrets` maps every error to its own `SecretError` and formats only the platform's wrapped reason, the key and the attribute name. The daemon logs `secrets/*` requests by key.

**Namespaced keys.** A key is `<namespace>:<name>`, at most 200 bytes. The namespace is lowercase letters, digits, `-` and `.`, starting with a letter. The name is printable ASCII without spaces, so it can hold more colons: `githost:github:github.com`. An empty value is refused, since "no secret" is a delete.

**A daemon service, with write-only routes on the daemon token.** The maintainer chose (2026-11-29) to build features in normal crates for now, so this is `coqo-secrets` (the store) plus `coqod::secrets` (the routes), not a `coqo.secrets@1` registry service. It can be exposed as one when mods need it.
- `DaemonContext::secrets` holds the one `Secrets` handle. Its async methods run the blocking keychain calls on Tokio's blocking pool, because a keychain may show a prompt.
- `secrets/status` (keychain name and availability, and whether each given key is set), `secrets/set` and `secrets/delete` take `Access::daemon()`. A session token (an agent's `coqod mcp`) is `FORBIDDEN` before the params are read.
- **No route returns a value.** The UI stores, deletes and checks. Only the daemon's own services read values, such as GitHub sign-in (#102).

**Tests never touch the user's keychain.** `coqod::daemon::serve_with` (in-process daemons: the UI's tests, the canary test) uses `Secrets::memory()`. Only `serve` (the real binary) uses the keychain.
- `MemoryStore` stands in on CI, and `MemoryStore::unavailable` stands in for a desktop without a Secret Service.
- `crates/secrets/tests/real_keychain.rs` is `#[ignore]`d. It runs against the real keychain under a service name unique to the run, and deletes what it wrote even when it fails.
- `crates/coqod/tests/secrets_logs.rs` is the log check from the issue. It runs an in-process daemon with a process-wide subscriber at `trace`, which also catches `log` records and the blocking-pool threads. It stores, checks, replaces and deletes a known canary secret, and sends bad keys and malformed params. It then asserts the canary never appears in the captured log. A deliberate `trace!` of the value makes it fail.

## Consequences

- GitHub sign-in (#102) and later API keys share one store, one error vocabulary and one redacted type.
- A Linux desktop without a Secret Service can't keep a Coqo token. The UI shows the store's message. gh's own login (#102) still works there, since gh keeps its token itself.
- CI never runs a real keychain round trip. Running the ignored test on a desktop covers that. On the machine this was written on (KDE, no `org.freedesktop.secrets`), it confirmed the unavailable path against real D-Bus.
