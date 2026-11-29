# 38. Code host sign-in: a `TokenSource` per (provider, host); Coqo's keychain, then gh, then the device flow or a pasted token

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #102 (epic #101; PLAN §7.8). Builds on the keychain (#19, [ADR 0037](0037-secrets-in-the-os-keychain.md)). Serves `coqo-githost` (#103, [ADR 0039](0039-githost.md)) and through it the inbox, poller and PR view (#104–#108). The OAuth app registration is #425 (human-needed).

## Context

The PR Inbox reads pull requests with the user's own login, on github.com and on GitHub Enterprise Server hosts. The inbox is account-wide: it searches every signed-in (provider, host), so auth must know the hosts, who is signed in on each, and a token per host. Most developers already have the GitHub CLI logged in. Others need a way in that doesn't require installing it. Later providers (GitLab, Bitbucket, Gitea) must fit without changing the callers.

## Decision

**A new crate, `coqo-host-auth`, owns sign-in. Everything else asks it for a token.** Its seam is provider-neutral and keyed by `(provider, host)`:

```rust
pub trait TokenSource: Send + Sync + fmt::Debug {
    fn token<'a>(&'a self, provider: &'a str, host: &'a str) -> BoxFuture<'a, Result<Secret, AuthError>>;
    fn hosts(&self) -> BoxFuture<'_, Result<Vec<HostInfo>, AuthError>>;
    fn rejected<'a>(&'a self, provider: &'a str, host: &'a str) -> BoxFuture<'a, ()>; // default: no-op
}
pub struct HostInfo { provider, host, web_url, api_url, origin: Option<TokenOrigin>, user: Option<String> }
pub enum TokenOrigin { Keychain, Gh }
```

`hosts()` lists every host with its endpoints, where its token comes from, and the login it belongs to. A host with a token has its login checked (`GET /user`) before it is listed, so the inbox can search "involves:@me" on each one straight after sign-in. `rejected()` is what a caller reports after a 401: auth drops its cached check, tells the UI, and checks again next time. `coqo-githost` re-exports it in `src/auth.rs` (#429), and the daemon keeps `DaemonContext::git_hosts`, a `HostRegistry` synced from `CodeHosts` at start and on every `codehosts/changes`. `StaticTokens` (in `testing`) is the fake for tests.

**Resolution order, per host:**
1. **Coqo's keychain:** the key `githost:<provider>:<host>` in the OS keychain (`coqo-secrets`, ADR 0037).
2. **The GitHub CLI:** if the host allows it (`use_gh`, on by default), `gh auth token --hostname <host>` as a subprocess. It runs with a 5 s timeout, no stdin, `GH_PROMPT_DISABLED=1`, and is killed if it hangs. Coqo never reads gh's files. Its output is never logged, only its exit status. gh missing, logged out, or failing are separate states, and Settings says which.
3. **Nothing:** the host is signed out. Signing in is the user's choice in Settings: the **OAuth device flow**, or a **pasted personal access token**.

**The device flow** (RFC 8628, as GitHub implements it) runs in the daemon: `POST {web}/login/device/code` with the minimum scopes `repo read:org`, then polling `POST {web}/login/oauth/access_token`. The interval is at least the host's and never under 5 s. `slow_down` adds 5 s or takes the host's new interval. The flow ends on `expired_token` or `access_denied`, at the code's own deadline, or when it is cancelled. Network errors retry on the next tick. The token is checked with `GET /user` and then kept in the keychain. The OAuth app's client id is configurable and empty by default. For github.com it comes from `COQO_GITHUB_CLIENT_ID` at build time; registering the app is #425, and agents never create apps or keys. For an Enterprise host, the user can give one when adding it. With no client id there is no device flow: the host offers **Paste token** and **Use gh's login** instead.

**A pasted token is checked before it is kept.** `GET {api}/user` must answer 200. Its `X-OAuth-Scopes` header shows the scopes. A missing `repo` or `read:org` is reported, and `write:org` or `admin:org` count as `read:org`. A fine-grained token has no scope header, so nothing is reported for it. A token the host refuses is never stored, and the error never repeats it.

**Signing out forgets only Coqo's token.** It deletes the keychain entry, turns `use_gh` off for that host and cancels a running flow. It never runs `gh auth logout` or touches gh's login. **Use gh's login** does the reverse: gh must have a token that checks out, then Coqo forgets its own token and turns `use_gh` back on.

**Hosts.** The list is `code-hosts.json` in the config directory. It holds no secrets, only the provider, host, `use_gh` and an optional client id. github.com is always first and can't be removed. An Enterprise host is added by its address: `https://<host>`, REST at `/api/v3`, GraphQL at `/api/graphql`. The address may not carry a user or password. Plain `http` is allowed only to loopback, for test mocks. Requests never follow redirects, so a token is never sent to another host. Bodies are capped at 1 MiB. GitHub-specific parts (gh, the device flow, scopes, URLs) live in `coqo_host_auth::github`. A provider is one `ProviderInfo` in `codehosts/list` plus its sign-in module.

**The daemon owns it.** `DaemonContext::code_hosts` is one `CodeHosts`, which is also the `TokenSource`. The `codehosts/*` routes are `list`, `add`, `remove`, `signIn`, `cancelSignIn`, `setToken`, `useGh` and `signOut`, plus the live topic `codehosts/changes`. All of them take the daemon token only, and none ever returns a token. Error codes are 2501–2506: `UNKNOWN_CODE_HOST`, `INVALID_CODE_HOST`, `TOKEN_REJECTED`, `DEVICE_FLOW_UNAVAILABLE`, `CODE_HOST_UNREACHABLE` and `GH_UNAVAILABLE`. Keychain errors keep their `SECRETS_*` codes. An in-process daemon (tests, `serve_with`) has a memory keychain, no gh (its `PATH` is empty) and no github.com client id, so a test can never use the developer's own login.

**Settings → Code hosts** is a custom page (ADR 0032). It shows one card per host with:
- the provider and the host;
- "Signed in as @login" or "Not signed in";
- where the token comes from ("Token in Coqo's keychain", "Token from the GitHub CLI (gh)", or "No token"), and gh's state;
- missing scopes, and problems.

The actions are **Sign in**, which shows the code and the verification page with *Open the page*, *Copy code* and *Cancel*, and **Use gh's login**, **Paste token**, **Sign out** and **Remove**. A token is typed into a masked one-line field (`coqo_ui::input::SecretInput`), and the field is emptied as soon as the token is sent. **Add host** picks the provider (only GitHub for now) and asks for the address and an optional OAuth client id.

## Consequences

- Someone with gh logged in is signed in to github.com with no setup. Coqo's own token wins when there is one, so signing in inside Coqo is never overridden by gh.
- Without the Coqo OAuth app (#425) the device flow is off on github.com, and pasting a token or using gh still works. Shipping the client id needs no code change.
- The keychain holds at most one entry per host. Removing a host deletes its entry.
- A token from gh is asked for again whenever it is needed and never stored by Coqo, so `gh auth refresh` or a logout in gh takes effect right away.
- Tests never touch the network or the user's gh: a local mock GitHub (`testing::MockGitHub`) and a checked-in fake `gh` script driven by environment variables. Two canary tests run the daemon at `trace` and assert that a token never appears in the logs, for the keychain (`secrets_logs`) and for GitHub sign-in (`code_hosts_logs`).
