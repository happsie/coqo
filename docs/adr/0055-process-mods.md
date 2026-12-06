# 55. Process mods

- **Status:** Accepted
- **Date:** 2026-12-05
- **Issue:** #923, epic #922. Partly supersedes [ADR 0046](0046-remove-the-mod-system.md): its "no extension point" decision. Keeps 0046's "features are ordinary crates". Reuses parts of [ADR 0033](0033-mods-from-github.md) (sources, pinning, the extractor rules, the lock, no auto-update), which stays superseded as a whole.

## Context

PLAN v1 said "everything is a mod". That system was never real: the WASM and process hosts were empty, and no third-party mod was ever written. ADR 0046 removed it on 2026-11-29 and said an extension point would come back only with its own ADR, "designed against real use".

On 2026-12-04 the maintainer asked how hard it would be to add mods on top of today's features, treating them as the core. On 2026-12-05 the answer below was accepted ("build that"), with additions the same day: mod settings ("a mod can register a settings view for its mod. So you can build like a Jira mod and modify like host and PAT"), and "Also think of security management. So we don't automatically update plugins. And it's easy to see how many commits behind and open in GitHub to diff." and "add plugin search by listing GitHub repos by tag "coqo-mods" inside coqo".

The core is already mod-shaped inside. Every UI feature plugs in through a registry:

| Seam | Where | What a mod gets from it |
|---|---|---|
| `TabItem` + `register_tab_kind` | `crates/ui/src/dock/tab.rs` | A full tab, saved and restored with the layout |
| `SidebarPanes::register` | `crates/ui/src/slots.rs` | A side menu pane |
| `Slots::register` | `crates/ui/src/slots.rs` | A status bar item |
| `commands::register` | `crates/coqo/src/commands/registry.rs` | Palette commands, bindable in `keybindings.toml` |
| `McpToolService` | `crates/coqod/src/mcp_tools.rs` | Tools for agents through `coqod mcp` |
| `Supervisor` | `crates/kernel/src/supervisor.rs` | Process groups, restart with backoff, captured stderr |

So a mod system needs one generic `ModTab`, one generic `ModPane`, a process host and a renderer. It does not need a new architecture.

## Decision

A **mod** is a program in any language that Coqo runs as a child of `coqod`. It speaks JSON-RPC over stdio. It draws by sending a **view tree**, which Coqo renders natively with coqo-ui widgets and theme tokens. Clicks and inputs go back to it as events. It can call an allowlist of existing protocol methods and a few mod-only ones, reads and writes, each group gated by a permission the user granted. Mods are installed from a git repository pinned to a commit, or loaded from a local folder for development. Coqo never updates a mod by itself. Users find mods by browsing GitHub repositories with the topic `coqo-mods`, which is discovery only, not a review.

Built-in features stay ordinary crates (0046). No core feature becomes a mod. Mods are for third parties and for the user's own tools.

### Why a process, and why a view tree

- **Rust GPUI code can't be loaded at runtime.** There is no stable ABI, and a dylib would be tied to our exact GPUI snapshot. A crash in it would take the window down.
- **A process is what coqod already runs.** Language servers and agents are supervised children speaking JSON-RPC over stdio. A mod is one more.
- **Any language.** Node and Python cover most users. Coqo is getting managed Node and uv (#688).
- **A view tree keeps the UI native.** It uses Coqo's widgets, tokens, focus and keyboard handling, in both themes. A mod can't break the window: the renderer only draws known primitives, and a bad tree is skipped, not drawn.

**Rejected:**

- **Webviews.** They need a browser engine (WebKitGTK on Linux), look foreign, have focus and keyboard problems, and make a second UI toolkit. Kept as a possible later escape hatch only.
- **WASM.** A sandbox would be the stronger boundary, but it needs a WIT world, a host and capability plumbing (S7 never started), and mod authors would need a WASM toolchain. Process mods cover the real uses now. WASM can come later as a second host behind the same protocol.
- **Mods in the UI process.** The UI comes and goes; the daemon stays. A mod's state, subscriptions and tools belong next to the agents.

### The mod model in coqod

- **One process per mod**, for the whole daemon, not per workspace or window. A mod sees every open workspace through the methods it may call. Each view it renders belongs to one workspace.
- **Enabled is global.** A mod is on or off for the user, not per workspace. A repository can't install, recommend or enable a mod (no `.coqo/mods.toml`). Opening a cloned repository never runs mod code.
- **Start:** when the daemon starts, every enabled mod with a valid grant starts. Turning a mod on starts it. Mods don't keep the daemon alive: the idle policy (ADR 0007) ignores them, and they stop with the daemon.
- **Launch:** through the kernel `Supervisor`, `ChildStdio::Protocol`, in its own process group, with the mod's folder as the working directory.
  - `run[0]` is resolved in this order: a path with a `/` inside the mod's folder (never outside it); then the user's login-shell `PATH` (the one language servers use); then Coqo's managed runtime of that name (`node`, `uv`), once #688 provides them. If none is found, the mod shows "Can't start: `node` was not found".
  - **Environment: an allowlist, not the daemon's.** `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TZ`, `TMPDIR`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, the proxy variables (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, lowercase too), `SSL_CERT_FILE`, `SSL_CERT_DIR`, `NODE_EXTRA_CA_CERTS`. Plus `COQO_MOD_ID`, `COQO_MOD_DIR` (its folder), `COQO_MOD_DATA` (`<data>/mod-data/<id>/`, created for it, kept across updates) and `COQO_MOD_API` (`1`). Nothing else: no daemon token, no `COQO_*` internals, no `ANTHROPIC_*`, `CLAUDE_*`, `GITHUB_TOKEN` or other keys that happen to be in the daemon's environment.
- **Handshake:** coqod sends `initialize` and waits 10 s. The mod answers with the `api` it speaks, which must equal its manifest's. A timeout, an error or another `api` is a failed start.
- **Restart policy:** `RestartMode::OnFailure`, backoff 1 s doubling to 30 s, at most 5 consecutive restarts, reset after 60 s of running. After the fifth, the mod is **Crashed** and stays down until the user restarts it. A clean exit (code 0) that coqod didn't ask for is **Stopped**, not restarted.
- **Protocol violations** restart the mod as a crash: a line over 4 MiB, or a response to a request coqod never sent. A line on stdout that isn't JSON is not a violation (a stray `console.log`): it goes to the log as `stdout: …` and is dropped.
- **Logs:** stderr lines, non-JSON stdout lines and the mod's `log` notifications go into a ring of the last 2,000 lines per mod (each cut at 8 KiB), and into the daemon's tracing log with target `mod` and the mod's id. The UI reads them through `mods/log`.
- **Shutdown:** coqod sends `shutdown` and waits 2 s, closes stdin, then the supervisor stops the group (`SIGTERM`, `SIGKILL` after 3 s). On disable, remove, update, restart and daemon exit.
- **States** (shown in Settings and in the mod's views): `off`, `starting`, `running`, `stopped`, `crashed` (with the last stderr lines), `failed` (can't start: bad manifest, missing program, failed handshake, with the reason), `needs_consent` (what it runs or may do changed since the user agreed).

### Where mods live: the store and the lock

```text
<data>/mods/
  installed.toml            the lock: written by coqod only, atomically
  repos/<host>/<path>.git   bare clones Coqo fetches into; never run
  store/<id>/<commit>/      a pinned commit's mod folder (the full 40 hex), read-only: what runs
<data>/mod-data/<id>/       the mod's own data (COQO_MOD_DATA), kept across updates
```

`<data>` is the daemon data directory (PLAN §8). Local-folder mods run in place and have only a lock entry.

**The lock**, `<data>/mods/installed.toml`, is the one record of what is installed, from where, at which commit, and what the user agreed to. It is not a settings file: settings can come from a workspace, the lock can't. A hand edit that breaks it makes coqod list the problem and start no mod until it parses.

```toml
# Written by Coqo. Don't edit by hand.
version = 1

[[mod]]
id = "acme.deploys"
enabled = true

[mod.source]                         # exactly one of `git` or `local`
git = "https://github.com/acme/coqo-deploys.git"
track = "main"                       # the branch or tag it follows; the default branch when none was given
subdir = "mod"                       # optional: the mod's folder in the repository
commit = "<40 hex>"                  # the pin
committed_at = "2026-11-30T10:12:00Z"
repository_id = 123456789            # github.com only, when the API answers

[mod.previous]                       # the pin before the last update, for roll back
commit = "<40 hex>"
consent_sha256 = "<hex>"
committed_at = "2026-11-28T09:00:00Z"
track = "main"

[mod.grant]                          # what the user agreed to
consent_sha256 = "<hex>"             # over api, run, permissions and tools
coqo = ["workspace.read", "git.read"]
granted_at = "2026-12-05T09:00:00Z"

[[mod]]
id = "me.scratchpad"
enabled = false
[mod.source]
local = "/home/me/code/scratchpad-mod"   # local, unpinned

[[kept]]                             # data a mod removed with keepData left (#1018)
id = "acme.jira"
secret_settings = ["token"]
own_secrets = ["session"]
[kept.source]                        # exactly one of `remote` or `local`
remote = "github.com/acme/coqo-jira"
repository_id = 123456789
```

### The manifest: `coqo-mod.toml`

At the root of the mod's folder. At most 64 KiB. Field names are snake_case (TOML); the wire is camelCase (the protocol's convention).

```toml
api = 1                                # required
id = "acme.deploys"                    # required
name = "Deploys"                       # required
version = "0.3.0"                      # required
description = "Recent deploys and their status, with retry."
authors = ["Acme Platform Team"]
homepage = "https://github.com/acme/coqo-deploys"
run = ["node", "main.js"]              # required

[permissions]
coqo = ["workspace.read", "git.read", "keychain"]   # enforced by Coqo
network = ["deploys.acme.example"]                  # declared, shown
processes = ["kubectl"]                             # declared, shown
files = ["~/.kube/config"]                          # declared, shown

[[tabs]]
id = "dashboard"
title = "Deploys"
icon = "layout-grid"

[[panes]]
id = "recent"
title = "Deploys"
order = 50

[[commands]]
id = "open-dashboard"
title = "Deploys: Open dashboard"
tab = "dashboard"                      # optional: opens this tab without asking the mod

[[commands]]
id = "refresh"
title = "Deploys: Refresh"

[[status_items]]
id = "last"
side = "end"
order = 50

[[tools]]
name = "recent_deploys"
description = "List the latest deploys of this workspace's services and their status."
input_schema = { type = "object", properties = { limit = { type = "integer" } } }
```

| Field | Rule |
|---|---|
| `api` | Integer. Coqo 1 supports `1`. Higher: "needs a newer Coqo", not loaded. |
| `id` | `^[a-z0-9][a-z0-9-]*(\.[a-z0-9][a-z0-9-]*)+$`, at most 64 chars, at least two segments. `coqo.*` is reserved. Unique among installed mods. Never changes across updates. |
| `name` | 1–40 chars, one line, in one script. Not the name of Coqo, an agent or one of Coqo's alert sources, nor a look-alike of one (#1023). |
| `version` | SemVer. Shown only; the pin, not the version, says what is installed. |
| `description` | Optional, at most 200 chars, one line. |
| `authors`, `homepage` | Optional. `homepage` must be `https`. |
| `run` | Non-empty array of strings, `run[0]` resolved as above. No shell: the argv runs as it is. No control, bidi or invisible characters (#1023). |
| `permissions.coqo` | Known permission ids only (below). An unknown one is an error, so a mod never believes it has a permission Coqo doesn't know. |
| `permissions.network`, `processes`, `files` | Optional lists of strings, shown to the user. Not enforced. |
| `tabs[]` | `id` (`^[a-z0-9][a-z0-9-]*$`, unique per mod), `title` (1–40), optional `icon`. |
| `panes[]` | `id`, `title`, optional `order` (0–899, default 500), optional `icon`. |
| `commands[]` | `id`, `title` (1–80), optional `tab` (a tab id of this mod). |
| `status_items[]` | `id`, `side` (`start` or `end`), optional `order` (0–899). |
| `tools[]` | `name` (`^[a-z][a-z0-9_]{0,40}$`), `description` (1–1,000), `input_schema` (a JSON Schema object, inline table). |
| `settings[]` | The mod's own settings, see "Mod settings" below. |

- **Each list is capped** (#1046): at most 64 `tabs`, 64 `panes`, 64 `commands`, 16 `status_items`, 64 `tools` and 30 `settings`. Over a cap is an error at the list ("a mod may have at most 16 status items, not 17"), and the mod is `failed`. coqod's per-mod limits that scale with what a manifest declares (#1021) stay bounded by these.

- **Icons** are names of the Lucide icons coqo-ui bundles (`Icon`, in kebab-case: `git-branch`, `layout-grid`, `globe`). An unknown name draws no icon and is listed as a warning.
- **Unknown keys** are warnings, listed on the mod's card. The mod still loads, so a mod written for a later `api 1` minor works.
- **Errors** (a missing required field, a bad id, an unknown permission, a duplicate id) make the mod `failed`, with every problem listed.
- **Contributions are static.** A mod can't add a tab, pane, command, status item, tool or setting at runtime. What the user agreed to is what it has.
- **The consent hash** (`consent_sha256`) is a SHA-256 over a canonical JSON of `api`, `run`, `permissions` and `tools`. It is what consent binds to. Name, version, tabs, panes, commands and status items can change without fresh consent.
- **Dependencies are the mod's.** Coqo never runs `npm install`, `pip install` or a build: that would run unpinned code before anyone agreed. A mod ships what it runs: a dependency-free script, or a bundle committed to its repository (an esbuild output). A `run` that fetches code at start (`npx`, `uv run` with inline dependencies) is the author's choice; the consent dialog shows it verbatim, but those dependencies are not pinned by the commit, and the guide says so.

### Mod settings

A mod declares its own settings in the manifest, and Coqo draws them as the mod's section in Settings → Mods. A Jira mod asks for its host and a personal access token this way.

```toml
# coqo-mod.toml of acme.jira (excerpt)
[[settings]]
key = "host"
title = "Jira host"
description = "Your Jira Cloud or Server address."
type = "string"
https = true
required = true
placeholder = "https://acme.atlassian.net"

[[settings]]
key = "token"
title = "Personal access token"
description = "Create one in Jira under Profile → Personal access tokens."
type = "secret"
required = true

[[settings]]
key = "project"
title = "Default project"
type = "string"
pattern = "^[A-Z][A-Z0-9]{1,9}$"

[[settings]]
key = "max_issues"
title = "Issues to show"
type = "number"
default = 25
min = 1
max = 200

[[settings]]
key = "deployment"
title = "Deployment"
type = "select"
options = ["cloud", "server"]
default = "cloud"
```

| Field | Rule |
|---|---|
| `key` | `^[a-z][a-z0-9_]{0,40}$`, unique per mod. At most 30 settings. |
| `title` | 1–60 chars, one line. `description` optional, at most 200. |
| `type` | `string`, `secret`, `boolean`, `number` or `select`. |
| `default` | Of the type. Not allowed for `secret`. |
| `options` | `select` only: 2–30 strings, shown capitalised like the settings page's other choices. |
| `placeholder` | `string`, `secret`, `number`: shown in the empty field. |
| `required` | Boolean, default false. A required setting with no value shows on the mod's card as "Needs setup". |
| `pattern` | `string` only: a regular expression (Rust `regex` syntax, at most 200 chars) the whole value must match. |
| `https` | `string` only: the value must be an `https` URL. |
| `min`, `max`, `integer` | `number` only. |

**Declarative, not a form the mod draws.** The mod could render a settings form as a view tree. It doesn't, because:

- **Coqo keeps the secrets.** A token typed into a Coqo field goes straight to the keychain. In a mod's form it would travel as a view event and the mod would have to store it.
- **The mod never builds forms.** Validation, the secret field, saving, live reload and the look come from the settings page that already exists.
- **It works when the mod is stopped, crashed, or not consented yet.** A mod that can't start because its host is unset can still be set up.

**Where values live.**

- **Non-secret values:** the user's `settings.toml`, in the table `[mods."acme.jira"]`, written through the daemon's settings service like every other setting. Comments are kept, edits apply live, and a hand edit of the file works. Each mod's declared settings join the daemon's settings schema while it is installed, all user-only (not a section of the settings page: the Mods page draws them, see below). Their keys have one quoted segment for the mod id (`mods."acme.jira".host`).
- **Never from a workspace.** A workspace's `.coqo/settings.toml` can't set a mod's settings, exactly as it can't set the theme (user-only fields are ignored there). Otherwise a cloned repository could point a Jira mod's host at an attacker's server and receive the token.
- **Secret values:** only in the OS keychain, under `mod-setting.<id>:<key>`, apart from the `mod.<id>:<name>` keys the mod's own `keychain` calls use, so neither can reach the other. Never in `settings.toml`, the lock, logs, a view tree or any `mods/*` answer. The field shows "Not set" with **Set…**, or "Set" with **Replace…** and **Remove**. It never shows the value. The UI sends it once, with `mods/setSecretSetting { id, key, value }`; `mods/clearSecretSetting { id, key }` removes it. There is no method that reads it back.
- **Removing a mod** deletes its `[mods."<id>"]` table, its `mod-setting.<id>:*` keychain entries and its own `mod.<id>:*` entries, unless `keepData`. Kept data belongs to the source it came from: only that source, installed again, gets it back (#1018, below).

**How the mod reads them.** `initialize` carries `settings`: every declared key with its value or default, secrets included, and `missing`: the required keys without a value. When the user changes one, coqod sends `settings/changed { settings, missing }` with the full set. A mod can't write its settings in api 1.

- **Secrets go to the mod and nowhere else.** The mod needs the token to call Jira. Coqo sends a secret only on the mod's stdio, never logs `initialize` or `settings/changed` params, and never puts the value anywhere else. What the mod does with it is the mod's business, like everything it does as the user.
- **No `keychain` permission is needed** to receive a declared secret setting. The user typed it into a field labelled with the mod's name, for that mod. `keychain` stays for secrets the mod stores itself.

**Consent.** Settings are not part of the consent hash. A setting gives the mod nothing until the user fills it in, and filling it in is the user's own act. The consent dialog does list them, so the user knows what will be asked: "Asks you for: Jira host, personal access token (kept in your keychain)". The update dialog shows settings added or removed.

**In views.** The view tree gains the action `open_settings`, which opens the mod's own settings section. A mod that is missing a required setting can show an `empty` state with a "Set up" button.

Details settled while building mod settings (#944):

- **Not kernel settings.** A mod's settings aren't `ContributionId`s (the quoted id isn't one), so they aren't registered in the kernel registry and aren't in `settings/get`'s sections. The daemon's settings schema holds them beside the kernel's fields (`Schema::with_mods`, kept in step with the installed mods), so `settings/set` checks a value against the manifest's rules and `settings/get` lists a valid one in the user's `values`. The UI writes them with `settings/set`, key `mods."<id>".<key>`; `null` removes one, so its default applies.
- **What a file may hold.** A workspace's file: nothing under `mods.`, each reported as "can only be set in your user settings" and ignored; `settings/set` with a workspace is `INVALID_SETTING`. The user's file: a value of an installed mod is checked like `settings/set`; a key the mod doesn't declare is a problem; a secret's key is a problem ("is a secret …") and its value is never read or echoed; the table of a mod that isn't installed (its data kept on Remove) is ignored without a problem, so it comes back with the mod. `settings/set` of a secret is `INVALID_SETTING`, pointing at `mods/setSecretSetting`.
- **`mods/list`** carries each mod's declarations in `contributions.settings`, each with `set`, `value` (never for a secret) and `missing`. A setting is missing when it is required, has no value and has no default. `mods/setSecretSetting` and `mods/clearSecretSetting` are `MOD_UNKNOWN` for a mod that isn't installed and `INVALID_PARAMS` for a key that isn't one of its secret settings or an empty value; they answer `{ set }` and bump `mods/changes`.
- **Secret keys the manifest no longer declares.** The lock records, by name only, each secret setting that was ever set (`secret_settings = ["token"]`), and a reinstall over kept data records those found in the keychain. Remove without `keepData` deletes those and the current manifest's secret keys, so a key a newer manifest dropped is still deleted. A key that is no longer declared is otherwise left alone: it isn't sent to the mod, and it is deleted with the mod.
- **Delivery.** The host reads the settings at each handshake for `initialize`, and sends `settings/changed` when they differ from what that process last got: after a settings file change (the mods follow `settings/changes`), after a secret is set or cleared, and once after the handshake when they changed during it. A process never gets the same set twice in a row. Neither message's params are logged by coqod, and `SettingValues`' `Debug` shows keys only.
- **The UI** (`crates/coqo/src/settings/mods_settings.rs`): the card's overflow menu has **Settings** when the mod declares any, and the card has a sand **Needs setup** row (the missing titles in its tooltip) with **Set up** while one is missing. The section, under the card, uses the settings page's switch, segmented choice and text field (saved on Enter or when the typing pauses, empty is the default, the daemon's refusal shown under the field) and the secret field: "Not set" with **Set…**, or "Set" with **Replace…** and **Remove**; the masked field empties itself as it sends. `ModsPage::open_settings(id)` opens it. The view action `open_settings` (#930) scrolls to the mod's card and, when the mod has settings, opens this section too. The consent dialog's "It asks you for" lists the titles, a secret marked "(kept in your keychain)".
- **Updates:** the update dialog lists settings added and removed (`contributionsDiff.added.settings`, `.removed.settings`, by key) under "Tabs, panes, commands and settings". They don't need consent. Moving the pin declares the new manifest's settings at once, so a new required one makes the card say **Needs setup**; values and keychain secrets of settings that are gone stay until the mod is removed.

Details settled while fixing the security review's findings (#1018):

- **A mod's own keychain names are in the lock** (`own_secrets`, names only, never values). `mod/secretSet` records the name before it writes the entry, so every entry a mod wrote can be found; `mod/secretDelete` drops the name. At most 256 names per mod: another `mod/secretSet` is `MOD_BUSY`. Remove without `keepData` deletes them with the secret settings.
- **Kept data records its source.** Remove with `keepData` writes a `[[kept]]` record: the id, the source's identity (a git repository's `RemoteKey`, or its URL when it has none such as `file://`, with the github.com repository id when the lock had one; a local folder's canonical path), and the names of the secret settings and own keychain entries it may have left. At most one record per id; installing the id again takes it away.
- **Installing an id with kept data:** the same source (the same folder; the same repository, whose ids, when both are known, must also match) gets everything back. Any other source, and data no record explains (a removal before #1018: a settings table, a `mod-data` folder, or one of the new manifest's secret settings in the keychain), has it deleted before the lock entry is written: the `[mods."<id>"]` table, both keychain namespaces as far as their names are known, `mod-data/<id>/`, and the mod's log the daemon kept in memory, so the new code never reads what the old one left. The daemon log says it did (`deleted the data another source left under this id`, with the old source, never a value). Repository ids are compared only when both are known, like an update's repository check: `mods/inspect` looks the id up only when it decides the match (the same repository name, and the record has an id).
- **The consent dialog says so.** `mods/inspect`'s plan has `keptData { from?, same }`: "It keeps its settings and data from before." (muted), or, in the warn tone, "Data left by <source> under this id will be deleted: its settings, keychain entries and files." (`from` is absent for data with no record: "an earlier install").

### Installing, pinning, checking and updating

**Sources.** The "Install mod" dialog takes:

- `owner/repo[@ref][#subdir]`, meaning GitHub (ADR 0033's shorthand);
- a github.com URL, including `…/tree/<ref>/<subdir>`;
- any git URL the user's `git` can fetch (`https://`, `ssh://`, scp-like, `file://` for tests), with optional ref and folder fields.

The UI parses the shorthand into `{ url, ref, subdir }`; the daemon gets those three fields. Command transports (`ext::`, `fd::`) are refused, as `coqo-git`'s clone already does.

**Fetching** uses the user's own `git` through `coqo-git` (ADR 0034): never prompting, with the user's credential helpers and SSH agent, so private repositories work and Coqo never sees a credential. Coqo keeps one bare clone per repository under `repos/`. A fetch changes nothing but that clone.

**Install:**

1. `git fetch` the ref (default: the remote's default branch) into the bare clone. Resolve it to a 40-character commit.
2. Read `coqo-mod.toml` at that commit (`git show <commit>:<subdir>/coqo-mod.toml`). Validate it. Nothing is extracted or run yet.
3. Show the consent dialog (below) with the commit, its date and the manifest.
4. On "Install", export the folder with `git archive <commit> -- <subdir>` into `store/<id>/<commit>/` through ADR 0033's extractor rules: no absolute paths, no `..`, no symlinks, hard links or devices, at most 64 MiB and 20,000 files. The executable bit is kept. The folder is made read-only. Submodules and LFS files are not included.
5. Write the lock entry with the source, the pin and the grant, atomically.

**What is reused from ADR 0033:** the `owner/repo[@ref][#subdir]` shorthand, the idea of finding mods on GitHub (as topic search, not marketplaces), pinning to a full commit, the extractor's rules and caps, the read-only store, `mod-data` kept across updates, the lock with source, pin and grant, the repository-id check on github.com, the moved-tag warning, "offered, never applied", one previous version kept for rollback, and "installs are global, a repository never installs". **Not reused:** the tarball download through the GitHub API (git fetch replaces it, so any host works and private repositories use the user's git credentials), content mods, WASM, release assets and minisign (a process mod runs from its pinned source; there is no binary to sign), marketplaces and `.coqo/mods.toml` recommendations.

**Repository identity.** For github.com sources, coqod records the repository's numeric id (`GET /repos/{owner}/{repo}`, unauthenticated, the updater's HTTPS client, generic User-Agent) at install, and checks it before an update. If `owner/repo` now names a different repository (a transfer, a rename, repo-jacking), the update is refused. When the API doesn't answer (a private repository, rate limits), the check is skipped and the update dialog says so.

**Never updated by itself.** No auto-update, no "update on start", no floating branch. The pin moves only when the user applies an update, and always to one specific commit.

**The upstream check** reads, never changes:

- `git fetch` of the tracked ref into the bare clone, at daemon start (after 60 s), then every 24 h, and on "Check now". The setting `mods.check_for_updates` (default on) turns the timed checks off. The mod's own process is not involved.
- **Commits behind:** `git rev-list --count <pin>..<tracked head>`, limited to the mod's folder when it has a `subdir` (`-- <subdir>`). Shown as "12 commits behind main".
- **A tag:** when the mod tracks a tag, Coqo looks for the highest SemVer tag and shows "v1.4.0 available, 12 commits". A tag that now points at a different commit than when it was installed is a loud warning.
- **History rewritten:** when the pin is no longer an ancestor of the tracked head, the card says "main no longer contains the pinned commit" and the count is not shown.
- **Review on the host:** "Review changes" opens the compare view from the pin to the upstream head in the browser:
  - GitHub (github.com and signed-in GitHub Enterprise hosts): `{web}/{owner}/{repo}/compare/{pin}...{head}`;
  - GitLab: `{web}/{path}/-/compare/{pin}...{head}`;
  - Gitea and Forgejo: `{web}/{owner}/{repo}/compare/{pin}...{head}`.
  The host's kind and web URL come from `coqo-githost` (github.com and gitlab.com by name, other hosts from the signed-in code host accounts). The URL builders move into `coqo-githost` next to the `blob_url` that lives in `coqod::pr_attach` today. For an unknown host, the card shows the range (`a1b2c3d..9f8e7d6`) with a copy button.

**Update** is a user action that always shows what changes first:

- the new commit (short SHA, date, subject) and the commit count;
- whether `run`, `permissions` or `tools` changed, shown as a diff. Any change there needs fresh consent, exactly like turning the mod on for the first time;
- whether contributions (tabs, panes, commands, status items) were added or removed;
- the repository-id check result and any warning (moved tag, rewritten history);
- "Review changes" (the compare link) next to "Update".

Applying exports the new commit into the store, moves the pin, keeps the old pin as `previous`, removes older store folders, and restarts the mod. **Roll back** puts `previous` back the same way. Its grant was given before, so it needs consent again only when it differs from the current grant.

### Browsing mods on GitHub

**Settings → Mods → Browse** lists GitHub repositories with the topic `coqo-mods`. Publishing a mod means adding that topic to its repository. There is no index or marketplace of Coqo's own.

- **Where it runs:** in coqod, like every other GitHub call, so the UI never holds a token. `coqo-githost`'s GitHub client gains `search_repositories(query, page)`: `GET /search/repositories?q=topic:coqo-mods <text>&sort=stars&order=desc&per_page=30&page=<n>` on `api.github.com`. github.com only in v1; GitHub Enterprise hosts are not searched.
- **The protocol:** `mods/search { text?, page? }` → `{ results, total, authenticated, rateLimited? }`. Each result: `fullName`, `description`, `stars`, `pushedAt`, `htmlUrl`, `defaultBranch`, `archived`, and `installed` (`{ id, commit }` when a lock entry's git source has the same `RemoteKey`). `rateLimited` is `{ resetAt }`.
- **The query** is `topic:coqo-mods` plus the text the user typed in the Browse field, and nothing else. Coqo never adds anything about the user's workspaces, repositories, files or installed mods to it. Text is cut at 100 characters; GitHub qualifiers the user types (`user:acme`) are allowed, since the user wrote them.
- **Authentication:** when the user has a github.com account in Settings → Code hosts, coqod sends that account's token (from the keychain, through `coqo-githost`'s `TokenSource`), which gives 30 searches a minute. Otherwise the request is anonymous: 10 a minute. A rate-limited answer comes back as `rateLimited`, and the page says "GitHub's search limit was reached. Try again in 40 s", adding "Signing in to GitHub in Code hosts raises the limit." when the search was anonymous. Never an error toast.
- **Load:** the UI waits 400 ms after the last keystroke before searching. coqod keeps each `(text, page)` answer for 60 s and sends at most one search at a time.
- **No trust is implied.** The Browse view says, above the results: "Mods are made by their authors. Coqo doesn't review them. Look at the code before you install one." Each result links to its repository (`htmlUrl`) so the user can read the code first. Archived repositories are shown with a badge.
- **Picking one** fills the install dialog with `owner/repo` and checks it: the same flow as typing it. It resolves to an exact commit, reads `coqo-mod.toml` at that commit before anything runs, shows what runs and the permissions, asks for consent and pins. A repository without a root `coqo-mod.toml` says so, and the user can add `#folder`.

**Local folders** are for development. "Load from folder" records the path; the mod runs in place, is shown as "local, unpinned", has no upstream check, and its files are never copied. "Restart" reads the manifest again. A change to `api`, `run`, `permissions` or `tools` puts it in `needs_consent`, as for any mod.

### Trust and permissions

**A process mod runs as the user and is not sandboxed.** It can read and change any file the user can, use the network, start programs, and read `coqod.token` and talk to the daemon directly. Coqo can't prevent that, and the consent dialog says it in one plain sentence. The permission gate below is a contract that keeps well-behaved mods honest and makes their reach visible. It is not a security boundary against a malicious mod. The boundary is the user's decision to install it, which is why installs are pinned, consent is explicit, and updates are reviewed.

**Enforced by Coqo:** the protocol methods a mod may call through its stdio channel. coqod checks each call against the allowlist for the mod's `api` and its granted `coqo` permissions, and answers anything else with `MOD_FORBIDDEN` before any handler runs.

| Permission | Shown as | Methods (api 1) |
|---|---|---|
| `workspace.read` | workspace files | `workspace/list`, `workspace/get`, `fs/list`, `fs/stat`, `fs/read`, `fs/find`, `fs/changes` (topic), `search/run` (topic), `symbols/search`, `workspace/lifecycle` (topic: workspaces opening, closing, changing, removed; `workspace/events` is not allowlisted, it carries the UI's state entries) |
| `git.read` | git | `git/status`, `git/untracked`, `git/diff`, `git/diffFiles`, `git/log`, `git/branches`, `git/blame`, `git/commitDetails`, `git/worktrees`, `git/changes` (topic) |
| `agents.read` | agent chats | `sessions/list`, `sessions/get`, `sessions/changes` (topic) |
| `editor.read` | open files and selection | `editor/getContext` |
| `keychain` | keychain | `mod/secretGet`, `mod/secretSet`, `mod/secretDelete`: the OS keychain under the key `mod.<id>:<name>` only |
| `edits.propose` | **propose changes** | `mod/proposeEdit`, `mod/withdrawProposal` (below) |
| `workspace.write` | **change workspace files** | `fs/create`, `fs/rename`, `fs/copy`, `fs/delete` (to the trash only), `fs/restore`, and `mod/writeFile` (below) |
| `git.write` | **stage and commit** | `git/stage`, `git/unstage`, `git/commit` (not `amend`) |
| `questions.write` | **questions in your code** | `mod/createQuestion`, `mod/closeQuestion` (below) |
| `alerts.raise` | **alerts** | `mod/raiseAlert`, `mod/resolveAlert` (below) |

The maintainer decided on 2026-12-05 that api 1 has writes, each its own permission. The rules for them:

- **`edits.propose`: nothing is written without the user.** A mod proposes new text for one or more files (`mod/proposeEdit { workspace, title, files: [{ path, text } | { path, delete: true }] }` → `{ proposal }`). coqod keeps the proposal with a hash of each file's current text. It uses the skeleton's review path: the UI shows it in the shared `DiffView` through a `ProposalDiffSource` (modelled on `SkeletonDiffSource`: old side the file as it is now, open buffers included; new side the proposal), with **Accept** and **Reject**. Accept writes each file through `Buffers::write_whole`, as an approved skeleton's stubs are written: an open buffer gets it as a tracked, revertible change, a buffer with unsaved edits or a file changed on disk since the proposal is refused (`SAVE_CONFLICT`) and the proposal is marked stale ("This file changed since the proposal"). The mod hears `edit/resolved { proposal, outcome: "accepted" | "rejected" | "stale" | "withdrawn" }`. A proposal opens as a tab when the mod answers a user's gesture with the action `open_proposal`; otherwise it raises Coqo's own alert, "<Mod name> proposes a change to 2 files", which opens it. At most 10 open proposals per mod; each at most 50 files and 4 MiB.
- **`workspace.write`: inside the roots, never `.git/`.** `mod/writeFile { workspace, path, text }` replaces a file's text (or creates the file) through `Buffers::write_whole`, with the same refusals as above, so an editor showing the file sees the change and can revert it. Changes are recorded with a new buffer origin, `OriginKind::Mod` (id: the mod's id), so provenance and the change list say which mod made them. The other writes use the fs methods as the file tree does. `fs/delete` with `permanent` is refused: a mod's deletes go to the trash and `fs/restore` brings them back.
- **Path checks, in the gate, before any handler:** every path a write names must resolve (after `..` and symlinks) inside one of that workspace's roots, and must not have a `.git` component (the folder, or a worktree's `.git` file), a `.coqo` component (workspace settings and run configs) or a `.claude` component (the harness's project config, see the Claude policy below). Refused calls are `MOD_FORBIDDEN` with the reason. Nor may it land in git's own folders whatever their name (a bare repository beside its worktrees, `.bare`, found by what it holds) or in the hooks folder an in-tree `core.hooksPath` names, and the root's own path counts too (a root that is `~/.claude` is refused). Direct writes never name a file that steers agents (`CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.mcp.json`, `.claude.json`): a mod changes those only through a proposal the user accepts (#1025). The fs routes' own root check stays as a second line.
- **Reads never reach the harness's own files** (#1025): `fs/list`, `fs/stat`, `fs/read`, `git/diff` and `git/blame` refuse a path under a `.claude` folder or a `.claude.json`, in the root or above it, through symlinks too; `search/run` never searches under them. So a mod with `workspace.read` and a root at the home folder can't read `~/.claude/.credentials.json` through Coqo.
- **`git.write`:** stage, unstage and commit what is staged. The user's hooks run as for any commit. `amend` is refused. No push, fetch, pull, clone, discard, stash, reset, switch, branch creation or deletion, worktree changes, or anything that talks to a remote.
- **`questions.write`:** `mod/createQuestion` pins a question or a note to code, as an agent's `ask_question` and `annotate` do, through the questions service (`kind`, `body`, `options`, `severity`, 1 to `MAX_ANCHORS` anchors in one workspace). The question's author is the mod: the questions service gains a mod author next to agent sessions, and its card shows the mod's name. The user's answer, or a dismissal, reaches the mod as `question/answered { question, answer? }`; no agent is prompted. `mod/closeQuestion` closes one of the mod's own. At most 50 open per mod.
- **`alerts.raise`:** each mod that has it gets an alert source, contributed at start as `mod.<id>` with the mod's name as its title, so every alert it raises is marked with the mod's name in the alert center and in OS notifications. `mod/raiseAlert { key, workspace?, level, title, body?, link? }` and `mod/resolveAlert { key }` go through `coqo.alerts@1`; raising under the same key replaces the alert. `link` is a file of a workspace (path, line) or one of the mod's own tabs (`{ tab, params }`, a new `AlertLink` kind). At most 20 open alerts per mod, and at most 10 raised a minute; beyond that `MOD_BUSY`. A mod's alerts are resolved when it is turned off or removed.
- **Not in api 1, and never allowlisted at any api:** `secrets/*`, `codehosts/*`, `settings/set`, `update/*`, `sessions/prompt`, `questions/ask`, `questions/reply` and every other method that drives an agent session, `agents/*`, `terminal/*`, `mcp/*`, and `buffer/*` (the replica protocol; mods write through `mod/writeFile`). A test in coqod pins this.
- **Not in api 1:** the git methods above that aren't allowed, and permanent deletes. They may come later, each with its own review.
- `keychain` is the mod's own namespace. It can't name or read Coqo's keys (code host tokens, API keys). Values never go to logs.
- Allowlisted calls are dispatched to the daemon's own router in-process, as the daemon would serve the UI. So a mod sees every workspace, not one.
- **Limits:** at most 64 calls in flight and 32 subscriptions per mod. Over that: `MOD_BUSY`.

**Declared and shown only:** `network` hosts, `processes`, `files`. Coqo can't check them. They tell the user what the author says the mod does.

**The Claude policy (PLAN §7.3) holds.** No allowlisted method touches agent credentials or drives an agent. Mod questions go to the user, not to an agent. Mod writes can't touch `.claude/` in a workspace, the harness's own config, nor a root that is or is inside a `.claude` folder, so a mod can't add Claude Code hooks or settings through Coqo; files that steer agents (`CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.mcp.json`, `.claude.json`) change only through a proposal the user accepts. Mod reads never reach under `~/.claude` or `.claude/` in any root, nor `~/.claude.json`, whatever the root (#1025). The mod's environment carries no Claude or API keys. Coqo passes nothing from `~/.claude`, never hands a mod the `claude` binary or a session's MCP token, and the sample and the docs say that a mod that reads Claude credentials, wraps `claude` or proxies its traffic breaks Coqo's rules. Coqo can't technically stop a process that runs as the user from doing so, which is part of the consent sentence.

**Consent.** Shown when a mod is installed, turned on for the first time, or its consent hash changed. It lists:

1. the name, id, version, source (repository, short commit and date, or "local, unpinned" and the path);
2. **what runs**, verbatim: `node main.js` in `<folder>`;
3. the sentence: "Runs as you. It can read and change your files and use the network like any program you start. Coqo only limits what it asks Coqo for.";
4. what it asks Coqo for, in two groups: **"It can change"** first, the write permissions (`edits.propose`, `workspace.write`, `git.write`, `questions.write`, `alerts.raise`) as chips in the warn tone (sand) with one line each saying what they allow; then **"It can read"**, the read permissions as neutral chips;
5. what it says it uses (network hosts, programs, files, as chips);
6. what it adds: tabs, panes, commands, status items, and **tools for agents** by name and description;
7. what it will ask you for: its settings by title, secrets marked "kept in your keychain".

"Turn on" records the consent hash the dialog showed. If the manifest changed in between, the daemon refuses with `MOD_CONSENT_MISMATCH` and the dialog reloads. Secrets are never shown or stored in the lock, the manifest or the logs.

Details settled while fixing the security review's findings (#1023: no surface of a mod passes for Coqo's own):

- **Names.** `coqo_mods::manifest::reserved_name_problem` compares names by their UTS #39 confusable skeleton, from the `unicode-security` crate (MIT/Apache-2.0, unicode-rs; it is the table rustc's `confusable_idents` lint uses): skeleton, lowercase, skeleton again, letters and digits only. So `Сlaude Code` (Cyrillic С), `Cоqo`, `C0qo`, `CIaude`, fullwidth letters and a zero-width space inside all read as the name they imitate and are refused like it. The reserved names are Coqo's and the agents' (as before) and the names of Coqo's core alert sources ("Permission requests", "Proposed changes", …, `CORE_ALERT_SOURCE_NAMES`; a coqod test checks it against `alerts::CORE_SOURCES`), since a mod's alert source is titled with its name. A name that mixes scripts is refused whatever it spells ("uses more than one script, like Latin with Cyrillic"), except Latin with Han, Kana or Hangul (UTS #39's highly restrictive level), which is how such names are written.
- **Titles** (`title_problem`): one line, no bidi or invisible characters, 1 to 40 characters, and not starting with `Coqo:` or a look-alike of it. The manifest's tab and pane titles and every `title` a mod renders get it. coqod drops a rendered title that fails (the tree is still drawn) and logs "Refused the title of view instance 3: it must not start with `Coqo:`, which is Coqo's own"; the UI checks again and shows the manifest's title instead.
- **`run`** refuses control characters (a line break, a tab), bidi controls (U+061C, U+200E/F, U+202A–U+202E, U+2066–U+2069) and invisible characters (zero-width spaces and joiners, U+2060–U+2064, U+FEFF, the soft hyphen) in any argument. The consent dialog quotes an argument that is empty or has a space, a quote or such a character, escaping `\` and `"` inside, and shows a hidden character as `\u{202e}`, so no argument reads as two and nothing hides.
- **The mod marker everywhere a mod draws.** A proposal's alert is Coqo's core source `mods.proposal`, but its target names the mod (`AlertTarget::ModProposal`), so the alert center, the toast and the OS notification show the marker and the mod's name as for the mod's own alerts. Mod tabs and panes have a header line above the view, "Mod · <name>" (the alert center's `Mod` chip and the name), in every state, so a view drawing a form can't pass for Coqo's own. A status item's tooltip starts with "Mod · <name>", then the mod's tooltip (or its text), and, for an `open_url` click, "Opens <url>".

### The protocol

Two channels. Both are JSON-RPC 2.0. The types live in `crates/protocol` and the schema test generates `protocol/schema/coqo-mod.schema.json` and `protocol/ts/coqo-mod.ts` for mod authors, next to the existing files.

#### UI ↔ coqod: `mods/*`

All daemon token only (`Access::daemon()`). Session tokens never reach them.

| Method | Kind | What it does |
|---|---|---|
| `mods/list` | request | Every mod: id, name, version, description, source, pin and upstream, state, problems, consent info, contributions |
| `mods/changes` | topic | `{ generation }` when the list or any state changed; the UI lists again |
| `mods/inspect` | request | `{ source }` → the plan: resolved commit and date, manifest, problems, consent info and hash. Fetches for git sources; extracts and runs nothing |
| `mods/install` | request | `{ source, enable, consentSha256? }`: store and lock (git) or record the path (local); turns it on when `enable` and the hash matches |
| `mods/enable`, `mods/disable` | request | `{ id, consentSha256 }` / `{ id }` |
| `mods/remove` | request | `{ id, keepData }`: stop, delete the store folders and the lock entry, and `mod-data`, the mod's settings and its keychain entries unless kept |
| `mods/setSecretSetting`, `mods/clearSecretSetting` | request | `{ id, key, value }` / `{ id, key }`: a `secret` setting into or out of the keychain. Nothing reads it back |
| `mods/restart` | request | `{ id }`: also clears `crashed` and reads a local mod's manifest again |
| `mods/log` | topic | `{ id }` → log lines, the ring's backlog first |
| `mods/checkUpdates` | request | `{ id? }`: fetch now; results arrive in `mods/list` |
| `mods/updatePlan` | request | `{ id, commit? }` → what an update changes (above) |
| `mods/update` | request | `{ id, commit, consentSha256? }` |
| `mods/rollback` | request | `{ id, consentSha256? }` |
| `mods/view` | topic | `{ mod, view, kind, workspace, params }` → view updates (below) |
| `mods/event` | request | `{ instance, id, kind, value?, values }` → `{ action? }` |
| `mods/runCommand` | request | `{ mod, command, workspace? }` → `{ action? }` |
| `mods/statusItems` | topic | The status items' current content, per mod |
| `mods/search` | request | `{ text?, page? }` → GitHub repositories with the topic `coqo-mods` (Browsing mods on GitHub) |
| `mods/proposals` | topic | Open proposed edits per mod: id, mod, workspace, title, files |
| `mods/proposal` | request | `{ proposal }` → each file's current and proposed text, for the `ProposalDiffSource` |
| `mods/resolveProposal` | request | `{ proposal, accept }`: Accept writes (or reports the stale files), Reject drops it |

Error codes 2801–2810: `MOD_UNKNOWN`, `MOD_INVALID`, `MOD_CONSENT_MISMATCH`, `MOD_NOT_RUNNING`, `MOD_TIMEOUT`, `MOD_FETCH_FAILED`, `MOD_EXISTS`, `MOD_REPOSITORY_CHANGED`, `MOD_FORBIDDEN`, `MOD_BUSY`.

Details settled while building the manifest, the lock and these routes (#924):

- **A broken lock** comes back from `mods/list` as `lockProblem` next to an empty `mods`. Every other call answers `MOD_INVALID` and leaves the file alone. Each call reads the lock again, so a hand fix takes effect without restarting the daemon.
- **`MOD_INVALID` for a manifest with errors** carries every problem as `data` (`ModProblems`). `mods/inspect` returns them in the plan instead.
- **When a manifest is read:** at daemon start, on install, on `mods/enable`, and on `mods/restart` once it exists. `mods/list` doesn't read it, so a running mod and the list agree. `mods/enable` checks the hash against the manifest as it is now. If that is refused because the manifest changed, a mod that was running stops and shows `needs_consent`.
- **A manifest whose `id` changed** from the one in the lock is an error, so the mod is `failed`. The id keys the lock, the grant and `mod-data`.
- **Installing from a folder whose manifest has errors** is refused. The lock needs a valid id, and a mod that can't load is no use to install.
- **`mods/disable` keeps the grant.** Turning the mod on again still sends the hash the dialog showed.
- **Manifest rules the field table leaves open:** panes, commands and status items use the tabs' id rule (`^[a-z0-9][a-z0-9-]*$`, unique within their kind). A status item's `order` defaults to 500, like a pane's. A permission listed twice is a warning, and the permission is kept once. A manifest with a newer `api` reports only that, because its other fields may mean something this Coqo doesn't know.
- **The consent hash** is taken over the checked manifest's values, `{"api", "permissions": {"coqo", "files", "network", "processes"}, "run", "tools": [{"description", "input_schema", "name"}]}`, with absent lists as empty ones. Keys are sorted, there is no whitespace, and strings are escaped the way `serde_json` escapes them. Key order, spacing and comments in the TOML don't change it.
- **`upstream`** is `null` until the upstream check (#932) has looked at the mod's current pin.

Details settled while building installs from git (#931):

- **The protocol** gained two optional fields. `ModPin.subject` is the commit's first line, given by `mods/inspect` (the lock doesn't keep it). `mods/install` takes `commit`, the commit `mods/inspect` showed: that commit is installed even when the ref moved since the dialog opened, so what is pinned is what the user saw. Without it, the ref is resolved again.
- **Resolving a ref:** one `git ls-remote --symref <url> HEAD refs/heads/<ref> refs/tags/<ref>` gives the default branch and says whether the ref is a branch (preferred) or a tag. Otherwise 7 to 40 lowercase hex digits are a commit, which tracks the default branch; a commit no fetched branch contains is fetched by its id when it is a full one. Since #1024 such a commit must also be on a branch or tag of the repository (see below). Anything else is `MOD_INVALID` ("has no branch or tag"). Refs, folders and URLs are checked before `git` runs: no leading `-`, no `..`, no `ext::`/`fd::`, no `.git` folder. A URL with a sign-in in it (any userinfo in `http(s)`, a password in any other) is refused, because the URL is written to the lock: credentials belong in a credential helper or SSH key.
- **The bare clone** has no remote of its own: every fetch passes the URL (`git fetch --no-tags --force -- <url> +refs/heads/<b>:refs/heads/<b>`, or `+refs/tags/<t>:refs/tags/<t>`), so two spellings of a repository share one clone. Its `HEAD` is set to the remote's default branch as last seen. Its folder is `repos/<host>/<path>.git` from the `RemoteKey` when every part is a plain name (`[a-z0-9._~-]`, not hidden), else `repos/local/<first 16 hex of sha256(url)>.git` (`file://` and local paths).
- **Exports are the tree, byte for byte.** The clone's `info/attributes` unsets every attribute `git archive` acts on (`export-ignore`, `export-subst`, `filter`, `text`, `eol`, `ident`, `working-tree-encoding`), so a repository's `.gitattributes` can neither hide files from the export, rewrite them, nor start an LFS smudge.
- **Inspect checks the tree too**, from `git ls-tree` at the commit: a symlink and the caps are errors, a submodule a warning (it is not installed). So the consent dialog never shows a mod that would then fail to export. The extractor still checks everything itself.
- **The extractor** also caps folders at 20,000 (separately from files) and refuses an entry written twice. Files are written `0755` or `0644`, then the folder is made read-only (`0555` and `0444`). The export goes to `store/<id>/.staging-<commit12>-…`, then is renamed to `store/<id>/<commit>/` (the full commit since #1024). A folder already there is replaced, never kept (#1024).
- **The repository id** is looked up at install only, not on inspect, for github.com `owner/repo` URLs. When the API doesn't answer, the lock has no `repository_id` and the daemon log (target `mod`) says why.
- **Remove** deletes `store/<id>/` (giving write permission back first) and the bare clone once no other mod in the lock comes from it. A clone made by an inspect that wasn't installed stays for now.
- Installs and removes run one at a time; fetching and exporting don't hold the list, so `mods/list` answers meanwhile. A fetch that fails is `MOD_FETCH_FAILED`, with git's words redacted (ADR 0034).

Details settled while building Browse (#936):

- **Where the code is.** `coqo-githost`: `GitHub::search_repositories(topic, text, page)` (`crates/githost/src/github/search.rs`) returns a `RepoSearchPage { items, total, authenticated }`. coqod: `mods/search.rs` (`ModSearch`, with a `RepoSearcher` seam like `RepositoryIds`). UI: `crates/coqo/src/settings/mods_browse.rs`.
- **The topic is a parameter of the client**, not part of the user's text: the query is `topic:coqo-mods`, then a space and the text trimmed and cut at 100 characters; an empty text sends the topic alone. A page below 1 is page 1.
- **The token is optional in the transport.** A `TokenSource` that has no token for github.com (signed out, host unknown, keychain failure) means an anonymous request, logged at debug without the reason's details. A `401` to a token resends the request once without it, after telling the `TokenSource` the token was rejected, so a stale sign-in never stops discovery. `authenticated` says which one answered.
- **Search has its own rate-limit bucket** in the client (GitHub gives it 30 a minute signed in, 10 anonymous). It is not part of `RateLimitState`, so a limited search doesn't slow the inbox, and the inbox running out doesn't stop searches. Mapping is the client's usual one: `403` with `x-ratelimit-remaining: 0` is a primary limit with the `x-ratelimit-reset` time, `429` or `retry-after` a secondary limit (a minute doubling, or as told). Until the reset nothing is sent.
- **`rateLimited.resetAt` is Unix milliseconds.** `authenticated` is then whether a token would be sent now. The page words the wait as seconds under 90, else minutes.
- **The cache is in coqod**, 60 s per `(trimmed text, page)`, at most 64 entries; `installed` is worked out when the answer is given, from the lock as it is then, so installing from a result shows "Installed" at once. Errors and rate limits are not cached. One search runs at a time: a search that waits for the gate and finds a newer one queued behind it is answered `MOD_BUSY` ("a newer search replaced this one"), which the page ignores. Other failures (network, a `422` for a qualifier GitHub refuses) are `MOD_FETCH_FAILED` with the host's words, shown in the list.
- **`installed` matches by `RemoteKey`** (`github.com/owner/repo`, lowercase, any spelling of the URL) against the git pins of the lock; local mods never match.
- **Tests reach the fake GitHub** through `GitHub::new_loopback_http`, which allows plain `http` to an address of this machine only (127.x, `localhost`, `::1`), and `HostConfig::github_api`, which the test daemons set. Nothing else can point the daemon's search elsewhere.
- **The page** keeps one list: **Browse** opens it in place of the mod cards and **Close** (or Escape in its field) puts them back. Rows are one line: `owner/name`, **Archived** and **Installed · a1b2c3d** badges, the description (cut; the tooltip has it whole with the default branch), stars, "pushed 3 days ago", **Open on GitHub** and **Install…**. **Install…** fills the git install dialog's repository field with `owner/repo`, clears its ref and folder, and presses Check. A repository without a root manifest answers in that dialog, where the user can add a folder. **More** loads the next page while fewer than `min(total, 1000)` are listed.

Details settled while building the upstream check (#932):

- **Where it lives:** `coqo-mods` has `Store::check_upstream(&GitPin) -> Upstream` (it never errors: a failure is `Upstream.problem`) and `Store::prune_clones`; `coqo-git`'s `Mirror` gained `is_ancestor`, `count_commits(from, to, subdir)` and `remote_tags`. coqod's `mods/upstream.rs` keeps the findings in memory (per mod, valid for one pin), runs the timer and `mods/checkUpdates { id? }` (daemon token; answers the list), and builds the links. Nothing is written but the bare clone; a test asserts the lock and the store's folders are byte-for-byte unchanged.
- **What a check does:** one `git ls-remote` for `refs/heads/<track>` and `refs/tags/<track>` decides whether the lock's `track` is a branch (preferred) or a tag, then a forced fetch of that one ref, under the clone's lock. For a branch the head is the fetched branch; for a tag it is the tag, or the highest newer tag. A branch or tag that no longer exists is a `problem`.
- **Tags:** only plain SemVer tags count (`v1.4.0` or `1.4.0`; pre-releases and names like `latest` don't), and only when the tracked tag is one too. The highest above the tracked one is fetched and counted from the pin (`latestTag`, `behind`). A tracked tag that now points at another commit is a `warning`, and the head is that commit.
- **Rewritten history:** when the pin isn't an ancestor of the head, `behind` is none and `warning` says "main no longer contains the pinned commit" (the tag's name for a tag). A pin the clone doesn't have any more is a `problem`.
- **`ModUpstream`** is `{ track, head?, headDate?, behind?, latestTag?, warning?, checkedAt, compareUrl?, range?, problem?, pin }`. `pin` is the commit the finding is about, so #933 can tell a stale finding from a current one; `list` only shows a finding whose `pin` is the current one. `range` (`a1b2c3d..9f8e7d6`) and `compareUrl` are set only when `head` isn't the pin. When a later check fails, the last answer stays, with the new `problem` and `checkedAt`.
- **The links** are `coqo_githost::{compare_url, commit_url, blob_url}` (`blob_url` moved from `pr_attach`); the host's kind is `known_host` (github.com, gitlab.com) or the code host accounts the user added (`ProviderKind::parse(provider)`, with their `web_url`). The path comes from the URL's `RemoteKey`, so it is lowercase, which GitHub and GitLab accept. `file://` and unknown hosts get none, and the card shows the range with **Copy**.
- **The timer** is `Mods::start_upstream_checks(UpstreamConfig, shutdown)`: first round after 60 s, then every 24 h, each reading `mods.check_for_updates` (default on) before it checks; a round with the setting off does nothing and is still counted (`Mods::upstream_rounds()`, which the tests wait on with paused time). `mods/checkUpdates` and **Check now** ignore the setting.
- **Unused clones:** each timed round that checks also deletes bare clones no lock entry uses that were last modified over a day ago (what an inspect that was never installed left). It holds the install lock, so a clone an install just made isn't taken.
- **The card:** the source line ends with "12 commits behind main", "up to date", "v1.4.0 available, 12 commits" or "couldn't check" (the reason is in its tooltip); the warning is a sand line; **Review changes** opens `compareUrl` in the browser; **Check now** is in the `⋯` menu of git mods.

Details settled while building update and roll back (#933):

- **Where it lives.** coqod's `mods/update.rs` serves `mods/updatePlan`, `mods/update` and `mods/rollback` (daemon token). `coqo-mods`' `Store` gained `commits_between`, `describe` (a commit's date and subject from the clone, no fetch) and `prune_mod`; the lock's `previous` gained `committed_at` and `track`, optional so a hand-written one still reads. The UI is `crates/coqo/src/settings/mods_update.rs`. `ModInfo.previous` is the previous pin.
- **The plan** is `{ id, from, to, track, rollback, versionFrom, versionTo, name, commits, runChanged: { from, to }, permissionsDiff: { coqo, network, processes, files }: { added, removed }, toolsDiff: { added, removed, changed }, contributionsDiff: { added, removed }, needsConsent, consent, repositoryCheck, warnings, compareUrl, range, problems }`. `to` carries the date and subject. `consent` is the new manifest's consent content (#929's), and its `consentSha256` is the hash to send; there is no second copy of it. `repositoryCheck` is `same`, `unchecked` or `none`.
- **Which commit.** Without `commit`, the head of the upstream finding about the current pin; when there is none (never checked, or the daemon restarted), the plan runs the check first, like **Check now**, and keeps its finding. When that head is a newer tag's, the tag becomes what the mod tracks. Any other commit is an explicit `commit` (a downgrade too). The commit the mod is pinned to already is `MOD_INVALID`, and so is a local mod.
- **Consent** is needed when the new manifest's hash isn't the grant's. A mod the user never agreed to has no grant: it is off, the update needs no consent and leaves it without one, and turning it on asks as usual. `mods/update` refuses with `MOD_CONSENT_MISMATCH` a missing hash when one is needed, and any hash that isn't the new manifest's even when none is; nothing changes then. A matching hash replaces the grant.
- **The repository check** runs on every plan and update (not a roll back): github.com's id is looked up again. Another id is `MOD_REPOSITORY_CHANGED` for both. No answer is `unchecked`, with a warning in the plan. A mod installed while the API didn't answer has no id to compare (`none`); the update records the one github.com gives now.
- **The id must stay.** A new manifest with another id is an error in the plan's `problems` (the plan has no `consent` then), and `mods/update` answers `MOD_INVALID`.
- **Warnings:** the upstream finding's warning (the tag moved, history rewritten) when the plan goes to that finding's head; else, for an update, a commit that doesn't contain the pin ("isn't a step forward from what you have"); and an `unchecked` repository.
- **A roll back is an update to `previous.commit`.** Its plan reads the manifest, the date and the subject from the clone, so it needs no network and makes no repository check; since #1024 it never reads the kept store folder, and the commit must be on a branch or tag the clone has, else it is fetched and checked like an update. The pins swap, so rolling back twice returns to the update. It needs consent only when the previous commit's hash isn't the current grant's, which after an update that asked for more it isn't. `mods/updatePlan` with the previous commit is the roll back's plan (`rollback: true`).
- **Applying**, under the install lock: exports the commit (an existing folder is replaced, #1024), moves the pin (commit, date, track), writes `previous` with the old pin, its manifest's consent hash, date and track, then restarts the mod on the new folder when it was started, even when its consent didn't change. A mod that is off stays off. Then `store/<id>/` keeps only the current and previous folders.
- **The upstream finding** after an update to the finding's head becomes "up to date" for the new pin; after any other move it is dropped until the next check.
- **The UI.** **Update…** follows **Review changes** on the card when the finding's head isn't the pin ("Fetching…" with a spinner while the plan loads); **Roll back to a1b2c3d** is in the `⋯` menu when there is a previous pin. The dialog: "Update Deploys?" (or "Roll back Deploys?"), the commit row ("To 9f8e7d6 · 4 Dec · subject"), "from a1b2c3d · 0.3.0 → 0.4.0 · 12 commits on main", "Same repository as when you installed it." when checked, the warnings in sand, then "What it runs and may do" as `+`, `−` and `~` lines (write permissions in sand) or "Unchanged: …", "Tabs, panes, commands and settings" added and removed, and, when consent is needed, "What you agree to": the command, its folder, the sentence and the chips. **Review changes** (or the range with **Copy**), **Cancel** and **Update**, **Update and agree**, **Roll back** or **Roll back and agree**. A new manifest with errors shows them and has no apply button. `MOD_CONSENT_MISMATCH` loads the plan again with "The mod changed while you were reading. Review it again."
- **Settings added and removed** (#944) are in `contributionsDiff`, by key; see "Mod settings".

Details settled while fixing the security review's findings (#1024):

- **Only the repository's own commits are pinned.** Hosts serve any commit of a fork network by its id (GitHub does), so `acme/tool@<sha>` could otherwise install a commit that only an attacker's fork has, shown as `github.com/acme/tool · <sha>`. A commit given by its id (a ref of hex digits, `mods/install`'s `commit`, an update's or a roll back's target) must be contained in a branch or tag of the repository: first those the clone has fetched (`git for-each-ref --contains <commit> refs/heads/ refs/tags/`, `Mirror::ref_containing`), else after fetching every branch and tag (`+refs/heads/*:refs/heads/*`, `+refs/tags/*:refs/tags/*`). A commit fetched by its id alone gets no ref, so it never counts. Otherwise `MOD_INVALID`: "github.com/acme/tool has no branch or tag that contains commit a1b2c3d. …". This holds for `mods/inspect`, `mods/install`, `mods/updatePlan`, `mods/update` and `mods/rollback`. A branch's or tag's head is the repository's by construction. A roll back to a commit that upstream has since rewritten away from every branch and tag is refused too; the mod keeps running at its current pin.
- **Store folders are named by the full commit** (`store/<id>/<40 hex>/`), so no two commits share one.
- **A folder in the store is never reused.** Nothing tells a finished export from a folder that something else wrote or changed, so every export (install, update, roll back) writes a new one from the clone and replaces whatever is there: a folder, a file or a link (moved aside, never followed, then deleted). A roll back's plan reads the manifest from the commit in the clone, not from the kept folder. Rejected: recording a tree hash and checking the folder against it, which costs about as much as an export and adds a format to keep.
- **Upgrading.** At start, before any mod runs, a git mod whose `store/<id>/` still has folders named by 12 hex digits gets its pin exported again from the clone under the full name (no network, the old folder isn't reused), then the old folders are deleted; a later roll back exports its commit again. When the clone doesn't have the pin (it was deleted by hand), the old folders stay, the daemon log says so (target `mod`), and the mod fails to load ("There is no coqo-mod.toml in …") until it is installed again.

#### coqod ↔ mod: stdio

Newline-delimited JSON: one JSON-RPC message per line, UTF-8, `\n`. Not LSP's `Content-Length` framing: one line is easier in every language, and ACP and MCP stdio use it too.

coqod → mod:

| Message | Kind | Params → result |
|---|---|---|
| `initialize` | request, 10 s | `{ api, coqo: { version }, mod: { id, dir, dataDir }, granted: [...], methods: [...], primitives: [...], settings: {...}, missing: [...] }` → `{ api }`. `methods` and `primitives` are what this Coqo allows and draws, for feature checks |
| `shutdown` | request, 2 s | → `{}` |
| `view/open` | notification | `{ instance, view, kind: "tab" \| "pane", workspace, params }` |
| `view/close` | notification | `{ instance }` |
| `view/event` | request, 10 s | `{ instance, id, kind, value?, values }` → `{ action? }` |
| `command/run` | request, 30 s | `{ command, workspace? }` → `{ action? }` |
| `tool/call` | request, 120 s | `{ tool, workspace, args }` → `{ text, json?, isError? }` |
| `settings/changed` | notification | `{ settings, missing }`: the full set after the user changed one (Mod settings) |
| `coqo/event`, `coqo/subscriptionEnded` | notification | Events of the mod's subscriptions, as on the daemon socket |
| `edit/resolved` | notification | `{ proposal, outcome }` (`edits.propose`) |
| `question/answered` | notification | `{ question, answer? }`: answered or dismissed (`questions.write`) |

mod → coqod:

| Message | Kind | Params |
|---|---|---|
| `view/render` | notification | `{ instance, tree, title? }`: replaces the instance's tree (and a tab's title) |
| `status/set` | notification | `{ item, text, tone?, icon?, tooltip?, onClick?, workspace? }`; `text: ""` hides it |
| `log` | notification | `{ level: "error" \| "warn" \| "info" \| "debug", message }` |
| an allowlisted method | request | Its protocol params → its protocol result |
| `coqo/subscribe`, `coqo/unsubscribe` | request | An allowlisted topic, as on the daemon socket |
| `mod/secretGet`, `mod/secretSet`, `mod/secretDelete` | request | `{ name }` / `{ name, value }` / `{ name }`, with `keychain` |
| `mod/proposeEdit`, `mod/withdrawProposal` | request | With `edits.propose` (Trust and permissions) |
| `mod/writeFile` | request | `{ workspace, root?, path, text }`, with `workspace.write` |
| `mod/createQuestion`, `mod/closeQuestion` | request | With `questions.write` |
| `mod/raiseAlert`, `mod/resolveAlert` | request | With `alerts.raise` |

- **A view instance** is one `(mod, view, workspace, params)`. coqod opens it when the first UI subscription to `mods/view` for that key arrives, and closes it (`view/close`) when the last one goes. Two windows on the same workspace showing the same pane share one instance: the mod renders once and coqod sends the tree to every subscriber. A window's own state (typed text, scroll, expanded rows) stays in that window.
- **View updates:** `mods/view`'s first event is the current state; then every change. An event is `{ instance, state, tree?, title?, message? }` with `state` one of `loading`, `ready`, `off`, `stopped`, `crashed`, `failed`, `needs_consent`, `missing`. coqod keeps only the latest tree per instance and sends at most one update per 50 ms per instance, so a mod rendering in a loop costs one frame, not a queue. coqod doesn't parse trees: it checks the limits and passes them on as JSON.
- **Limits:** a tree at most 1 MiB of JSON, 5,000 nodes and depth 32 (coqod checks size and counts; a tree over a limit is dropped, logged, and the view shows "This view is too large to show"). Any line from the mod at most 4 MiB. At most 16 MiB waiting for the mod to read on its stdin (over that it stopped reading: a protocol violation), and a subscription's events stop at 4 MiB (the subscription ends as lagged). Event ids at most 256 bytes. Strings in a tree at most 64 KiB each, longer ones cut by the renderer.
- **A mod's crash** sets every instance's state to `crashed` or `stopped`. When it comes back, coqod sends `view/open` again for every instance still subscribed.
- **Actions from results.** `view/event` and `command/run` may answer with one action, which the UI performs in the window the click came from. A mod can't open, focus or change anything on its own, only in answer to the user's gesture.

Details settled while building the host (#926):

- **Where it lives.** `coqod::mods::Host` (`crates/coqod/src/mods/host.rs`) implements `ModRuntime`; `conn.rs` is one process's JSON-RPC channel (`ModConn`), `modlog.rs` the log. The stdio messages are `coqo_protocol::modwire` (`Initialize`, `Shutdown`, `Log`). The timings are `HostConfig`, the values above by default; in-process test daemons shorten them (`daemon::serve_with_mod_host`), so no test sleeps through a backoff.
- **`run[0]` is resolved when the mod starts**, before anything is launched, so `mods/enable` already answers `failed` for a missing program. A path with a `/` is checked twice: lexically first (absolute, or `..` above the folder, is refused without touching the disk), then with symlinks resolved (a link inside pointing out is refused). The reasons: "`../tool` is outside the mod's folder", "`./main.js` was not found in the mod's folder", "`node` was not found". Managed runtimes are `HostConfig::managed`, empty until #688 fills it.
- **The environment starts empty** (the kernel's `ChildSpec::env_clear`), so nothing of the daemon's leaks by default. `PATH` is the daemon's, which is the user's login-shell `PATH` adopted at start (#505), and `run[0]` is looked up on the same one.
- **A failed handshake is for good**, for a restarted process too: the mod is `failed` and its group is stopped; it is not restarted. A process that exits before answering `initialize` is a crash and is restarted.
- **Violations:** a response to an id coqod never used, and a mod that stopped reading its stdin (below). A late answer to a request that timed out is dropped. A line that is JSON but not a JSON-RPC message is treated like any non-JSON line (`stdout`). The process group gets `SIGKILL`, so the restart's cause shows as `signal 9`.
- **`crashed`'s message** is "Crashed 6 times in a row; last: exit code 1", then the last 5 stderr lines (each cut at 200 bytes).
- **`mods/log`** events are `{ timeMs, source, level?, text, cut? }`; `source` is `coqo`, `stderr`, `stdout` or `mod`. Coqo's own lines say what happened: `Starting …`, `Started (pid …)`, `Running`, `Exited (…)`, `Restarting in 2 s (restart 2 of 5)`, `Protocol violation: …`, `Stopping`, `Stopped`. The 2,000 lines are kept in memory for the daemon's life, across restarts and stops, not on disk. Without `since` the topic replays every kept line, then goes live; with `since` it resumes. Lines from stderr and stdout come through different pipes, so their order relative to each other is the order coqod read them.
- **`mods/restart`** reads the manifest again, stops the mod and starts it when it may run. For a mod that is off it only reads the manifest.
- **`shutdown` goes only to a process whose handshake finished.** One still starting just has its stdin closed and its group stopped.
- **A process is registered before what it sends next is read (#1010).** Once the mod answers `initialize`, its channel reads nothing more until the host's loop has registered the process (`Host::connection`) and the handler heard `connected`; then it reads on. So the mod's first requests, sent right after its answer, already find the process by its id: a `question/answered` or `edit/resolved` for them reaches it, and its name is known. A failed or abandoned handshake releases the channel too. What a mod sends before it answers `initialize` is handled as it comes, while the process isn't registered yet.
- **Daemon exit waits for the mods** (at most 6 s), through the daemon's `ExitWork`: work that starts when the daemon stops accepting clients and that it waits for before it exits. It is not busy work, so mods still never keep an idle daemon alive.
- **For #927 and #928:** `ModHandler` (`Host::set_handler`) gets every request and notification a mod sends (except `log`), and hears `connected` after each handshake and `disconnected` when a process goes, so views can be opened again after a restart. It also lists `initialize`'s `methods` and `primitives`. `Host::connection(id)` is the running process's `ModConn`: `call::<M>`/`request` with a timeout, `notify`/`notify_typed`. `CallError::into_error` gives `MOD_NOT_RUNNING` and `MOD_TIMEOUT`.

Details settled while building views, events and commands (#927):

- **Where it lives.** `coqod::mods::ViewRouter` (`crates/coqod/src/mods/views.rs`) serves `mods/view`, `mods/event` and `mods/runCommand`. The host's one handler is `ModDispatch` (`dispatch.rs`): the views get `view/render`, `primitives`, `connected` and `disconnected`; the mod API (#928) gets requests, `methods`, every other notification, and `connected` and `disconnected` too. It is installed before the first mod starts. The wire types are `modwire::{ViewOpen, ViewClose, ViewRender, ViewEventCall, CommandRun}` (`view/event` is `ViewEventCall`, so it doesn't clash with the tree's `ViewEvent` payload) and `methods::mods::{View, Event, RunCommand}`. `mods/event` takes exactly `view/event`'s params, and both answers are `ActionResult { action? }`. Trees and actions are `serde_json::Value`; the schema for mod authors still types them as `ViewNode` and `ViewAction`.
- **Instances.** `instance` is a number unique for the daemon's life. The key is the mod, view, kind, workspace and the params as canonical JSON (keys sorted), so `{a, b}` and `{b, a}` share one. An instance lives while one subscription holds it, through crashes, restarts and the mod being turned off and on; its id doesn't change. `workspace` is passed on as it is, not checked against the open workspaces.
- **Refusals.** `mods/view` for a view the manifest doesn't have, or of the other kind, is `INVALID_PARAMS` ("`notes` of the mod `me.notes` is a tab, not a pane"), checked when the manifest loaded; a mod whose manifest doesn't load shows `failed`. A mod that isn't installed is the state `missing`, not an error, so a restored tab keeps its place. `mods/runCommand` is `MOD_UNKNOWN` for an unknown mod, `INVALID_PARAMS` for a command the manifest doesn't have, `MOD_NOT_RUNNING` when it isn't running. A mod that is still starting isn't refused: the palette and the keys offer its commands from the moment it is on, so the call waits for its handshake, at most `command_timeout`, and is refused only if it stops starting without one or the wait runs out (#1041). `mods/event` is `INVALID_PARAMS` for an instance that is closed or an id over 256 bytes, and `MOD_NOT_RUNNING` when the instance isn't open on a running process (a crash in the middle of the call too).
- **State.** While the instance is open on the mod's running process, it is the view's own: `loading` until the first render, then `ready` with the tree, or `failed` with "This view is too large to show". Otherwise it is the mod's: `starting` (and `running` before the instance is opened) is `loading`, the others by their name, with the mod's message for `crashed`, `failed` and `needs_consent`. The router follows `mods/changes` for it. `tree` is only sent with `ready`; `title` is the latest the mod rendered and is kept across a restart.
- **Updates** go through one `watch` per instance: the first event of a subscription is what was last published, and each publish (at most one per 50 ms) is the instance's whole state, so a slow window skips to the latest as well.
- **Limits** are counted as the renderer reads a tree: a node is the root, an item of `children` or `actions`, or an `empty`'s `action` button; an action object isn't one. The root is level 1. The size is measured by serializing the tree, stopping past 1 MiB. A table counts its columns (at most 32 are drawn) and, per row, the row and a cell per column, blank or not; a row counts its badges (at most 8 drawn) and a select its options (at most 200 drawn) (#1022). `modview::parts` is that count, shared by coqod and the UI. A tree over a limit is dropped and the mod's log gets a Coqo warning, "Dropped the tree of view `recent` (instance 3): it has more than 5000 nodes" (or "it is deeper than 32 levels", "it is over 1 MiB of JSON"); the next tree that fits is drawn.
- **A render for an instance that isn't open on that process** (it raced `view/close`, or names another mod's instance) is dropped without a log line.
- **After a restart** every live instance gets `view/open` again and is `loading` until the mod renders it.
- **`primitives`** is one flat list: the 15 node types and the 8 action types the renderer reads (`modview::NODE_TYPES`, `modview::ACTION_TYPES`). `open_settings` joined it with #930.
- **Timeouts** are `HostConfig::view_event_timeout` (10 s) and `command_timeout` (30 s).
- **Commands with `tab`** open their tab in the UI without asking the mod; the UI doesn't call `mods/runCommand` for them. coqod would still send `command/run` if it did.

Details settled while building the mod API (#928):

- **One table.** The allowlist is `coqo_protocol::modapi::ALLOWLIST`: name, kind (a router method, a router topic, or a mod-only `mod/…` method) and permission. It lives in the protocol crate so the schema test can write it into `coqo-mod.schema.json` as `x-methods`, each with its `permission`, params and result (or event), taken from the protocol schema with only the definitions they use; `coqo-mod.ts` gets `ModRequests` and `ModTopics`. The gate is `coqod::mods::api` (`ModApi`). A pin test in coqod checks every entry against the daemon's real router: a method is a method route, a topic a topic route, a `mod/…` method no route; no entry is never-allowlisted; every permission is the ADR's. Adding a method is one table line.
- **`search/run` is a topic** (its results stream), so a mod subscribes to it, and it counts towards the 32 subscriptions.
- **Never allowlisted** is `modapi::NEVER_ALLOWLISTED` (a name ending in `/` covers everything under it) plus every `sessions/…` method other than `sessions/list`, `sessions/get` and `sessions/changes`: the rest drive a session. A topic asked for as a method, or a method as a topic, is not in the API either.
- **Refusals:** `MOD_FORBIDDEN` with `data: { method, permission? }` (`ModForbidden`); the message names the permission when the method is in the API ("`fs/read` needs the `workspace.read` permission, which this mod wasn't granted") and says "isn't something a mod may call" otherwise. The mod's log gets "Refused: …" once per method and process, for its author. `MOD_BUSY` isn't logged.
- **Dispatch:** one in-process connection to the daemon's server per mod process, opened on its first call, with the daemon token, so the router answers as it answers the UI and sees every workspace. It isn't a client: mods still don't keep the daemon busy. The daemon sets the server once it built it (`DaemonContext::mod_api`) and clears it when it stops serving, so the router → host → API → server cycle doesn't keep a stopped daemon's services alive (#859).
- **Subscriptions** are the server's own: the mod gets the server's subscription id, then `coqo/event` and, when the daemon ends one, `coqo/subscriptionEnded`. Events never come before the answer that gave the id (`ModConn::after_answer`). `coqo/unsubscribe` ends one of the mod's own. When the process goes, its subscriptions and its connection end with it, and its log says "Ended 2 subscriptions: git/changes, fs/changes".
- **Limits are per process:** 64 requests waiting for an answer (every request counts, keychain ones too) and 32 subscriptions, those being set up included.
- **What waits on stdin is bounded (#1021).** `ModConn` counts the bytes queued for the mod's stdin until each line is written. A message that would take it past `MAX_QUEUED_BYTES` (16 MiB) is a protocol violation, "it isn't reading its stdin: over 16 MiB from Coqo is waiting for it": the process is killed and restarted as a crash. A message is always taken when nothing waits, so one large answer (an 8 MiB `fs/read`, escaped) is never one. A request's in-flight slot is held until its answer is written (`ModConn::hold_until_answered`), not just computed, so a mod that doesn't read has at most 64 answers waiting. A subscription's `coqo/event` that would take the queue past `EVENTS_QUEUED_BYTES` (4 MiB) isn't queued: the subscription ends with `coqo/subscriptionEnded` and `RESUME_GAP` ("The mod fell behind; subscribe again with `since: <seq>`", the last event it was given), and its log says "Ended the subscription to search/run: the mod fell behind reading its stdin (over 4 MiB was waiting for it)". `ModConn::after_answer` now resolves once the answer is written, not queued. Tests shorten both limits through `HostConfig::max_queued_bytes` and `events_queued_bytes`.
- **`initialize`'s `methods`** are the allowlisted names the grant opens, in the table's order, then `coqo/subscribe` and `coqo/unsubscribe` when one of them is a topic.
- **The keychain key is `mod.<id>:<name>`**: the keychain's `<namespace>:<name>` form with the namespace `mod.<id>`. Ids have dots, so a name joined with a dot could reach another mod's keys (`acme` + `jira.token` = `acme.jira` + `token`); the `:` keeps them apart. Names are `^[a-z0-9_.-]{1,64}$` without `..`, which also keeps out every key Coqo uses (they have a `:` in the name). Mod settings' secrets (#944) use `mod-setting.<id>:<key>` the same way. Results carry values as `Secret`s; an empty value is the keychain's `INVALID_SECRET_KEY`.
- **In the handler slot:** `ModApi` is the `api` of #927's `ModDispatch`: it gets every request (anything not allowlisted is refused there), `initialize`'s `methods`, and the notifications that aren't `view/render`, which it ignores.
- **For #938:** a write is an `ALLOWLIST` entry with its permission (the `modapi` constants gain the write ones; the pin test already accepts them), and its path check goes in the API's request handling (`api.rs`) after the gate grants the call and before it is dispatched, answering `MOD_FORBIDDEN` with the reason. Its `mod/…` methods are served in `own` in `api.rs`, as the keychain's are.
- The `log` notification's params are `ModLogParams` in the mod schema, because `LogParams` there is `git/log`'s.

Details settled while building the writes (#938):

- **Where it lives.** The table gained the `workspace.write`, `git.write`, `questions.write` and `alerts.raise` entries (`modapi::WRITE_PERMISSIONS`; #939 added `edits.propose`'s two). `coqod::mods::writes` (`ModWrites`) holds the checks and serves the mod-only writes; `ModApi` asks it after the gate granted a call and before the router gets it. Its services are set once the daemon built them (the host starts mods earlier); a write before that is an internal error, "The daemon is starting".
- **Path rules** (`modapi::PROTECTED_NAMES`, `writes::checked_path`), for every path parameter (`fs/rename` and `fs/copy` have two):
  - relative to the root the call names, `/`-separated; an absolute path is refused (except `mod/writeFile`, below), and so is any `..`, even one that would stay inside: it is never needed, and `link/..` means different things lexically and on disk;
  - no component `.git`, `.coqo` or `.claude`, compared ignoring ASCII case and trailing dots and spaces (what case-insensitive and Windows file systems ignore). A worktree's `.git` file is a `.git` component like the folder;
  - the real location, through every symlink as far as the path exists (the last component too, so a link pointing out is refused even for `fs/delete` and `fs/rename`, which act on the link), must be inside that root and must not lead into a protected folder; a symlink that leads nowhere is refused. The root itself is refused, except as `fs/copy`'s `dir`;
  - what `fs/rename`, `fs/copy` and `fs/delete` take along must hold nothing protected either: a folder with a `.git`, `.coqo` or `.claude` anywhere inside (a vendored repository, a nested project) is refused as a whole. Symlinks inside are looked at, not followed; a tree of more than 100,000 entries is refused rather than walked;
  - `git/stage` and `git/unstage` paths are repository-relative: they are resolved from the repository's folder, which may be above the root, and must still land inside the root;
  - `fs/restore` checks `path`: its `restore` token is random and the route binds it to the path it was made for.
  - **Real git layouts (#1025).** Git's own folders are found by what they hold (`coqo_git::is_git_dir`: `HEAD`, `objects`, `refs`), not only by the name `.git`: in the bare-repository-and-worktrees layout `.git` is a file with `gitdir: ./.bare`, and `.bare/hooks/pre-commit` would run on the next commit. Every folder from the path's real location up to the root is checked, and what `fs/rename`, `fs/copy` and `fs/delete` take along may hold none. The hooks folder `core.hooksPath` names (`coqo_git::hooks_path`, from a trusted config file; relative from the work tree's top) is refused when it is in the tree (husky's `.husky/_`). The scripts such a hook calls (husky's `.husky/pre-commit`) are workspace files like a build script, which `workspace.write` covers.
  - **The root's own path (#1025).** From the root up to the nearest folder that is a work tree's top (it holds a `.git`), no folder may have a protected name or be git's own: a root at `~/.claude`, inside it, inside `.coqo`, or that is a bare repository refuses every write. Above a work tree's top is another project, so a worktree Claude Code made under `repo/.claude/worktrees/` is a root like any other.
  - **Harness files (#1025).** Direct writes (`mod/writeFile`, the `fs/` writes, and what a move, copy or delete takes along) refuse a component in `modapi::HARNESS_FILES`: `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.mcp.json` and `.claude.json`, compared as the protected names are, through symlinks too. They steer agents (instructions, MCP servers that agents start), so a mod changes them only through `mod/proposeEdit`, which the user reviews; `writes::checked_path` takes the `Intent` (`Write` or `Propose`).
  - **Check, then act (#1031).** The checks resolve the path, and acting on it later would resolve it again, so a process that swaps a folder on the way for a symlink in between could redirect the write. `mod/writeFile` and accepted proposals (`BufferService::write_whole_confined`, the open-buffer save and the undo included) therefore act on the checked real path, which is symlink-free, with **no symlink followed anywhere on it** (`coqod::confined`): `openat2(RESOLVE_NO_SYMLINKS)` on Linux, and a walk from `/` that opens each folder with `O_NOFOLLOW` on macOS (and on a Linux without `openat2`, before 5.6 or under seccomp). The file's previous text is read with `O_NOFOLLOW`, missing folders are made with `mkdirat` and opened the same way, and the file is written to a temporary beside it and renamed over it, all relative to the folder's handle. A symlink on the way now refuses the write ("it changed since it was checked"), and nothing is written. `nix` (already a dependency) gives the calls; `cap-std` was not used, because it follows symlinks that stay beneath its folder, and a link inside the root can still lead into `.git/hooks`. The daemon is Unix-only, so there is no path-comparing fallback.
  - **The `fs/*` writes, through handles too (#1072).** `fs/create`, `fs/rename`, `fs/copy`, `fs/delete` and `fs/restore` aren't passed on to the router: the gate serves them in-process (`ModWrites::check` answers them) with the file tree's operations in their confined mode (`workspace::fs::Roots::confined`). Each path the gate checked is handed on as its folder's real, symlink-free path plus its own name, which isn't followed (`writes::acting`: renaming or deleting a link acts on the link). The operations open those folders with no symlink followed and act on the handles: `mkdirat` and `O_CREAT|O_EXCL|O_NOFOLLOW` for create, `renameat` between the two folders' handles for rename, a copy that opens each entry with `O_NOFOLLOW`, copies a link as a link and makes everything beneath the target folder's handle (also the undo copy `fs/delete` keeps where the trash can't give entries back), and `renameat` into and out of Coqo's trash and undo folders. Open buffers and anchored paths follow a rename as for the user's (`file_ops::rename`). A proposal's file deletion and its undo go the same way. The file tree's own operations (the user's) are unchanged.
  - **What is left.** The OS trash (`trash::delete`, and restoring from the freedesktop.org trash) takes a path: right before the call, the entry's folder as its path resolves is compared with its handle (`ops::still_there`, device and inode), which leaves only the moment between that and the trash crate's own call. What a move, copy or delete takes along is checked by walking the folder before the act (`protected_within`), so something moved into it afterwards goes along. `git/stage` and `git/unstage` still go to the router: they write only the index (a symlink is staged as a link), and `git/commit` names no path.
  A refusal is `MOD_FORBIDDEN` with `data: { method, permission }` (the mod has the permission; the message says why: "`.claude/settings.json` is in `.claude`, which mods never write") and is logged like the gate's. A router write in the table without its own check is refused rather than passed on, and a test pins that every one has one; another pins that no other `git/` or `fs/` route is open to a mod whatever it was granted.
- **`mod/writeFile`** takes an optional `root`: `path` is relative to it (the workspace's first root when absent), or absolute inside one of the workspace's roots. The result is `{ path, buffer }`: the root-relative path, and whether an open buffer took the change. `BufferService::write_whole` takes the change's `Origin` (the skeleton passes the agent's, the mod `Origin::of_mod(id)`); the editor tints a mod's change like an agent's.
- **Questions.** The author `mod`; `session` is the mod's id, and `modName` its name, served from what the daemon knows (the installed mods' list at start, the manifest of each process that connects), else the id; the name isn't stored. A mod's question never reaches a session (no transcript, no `needs_input`, no agent alert). `questions/answer` takes it; `questions/reply` is for the user's threads only. `question/answered` goes to the mod's running process, found by the mod's id (registered before anything the process sends after its `initialize` answer is read, #1010); a mod that isn't running then doesn't hear it. `mod/closeQuestion` dismisses one of its own (`{ closed: false }` when it was closed already; another's is `MOD_FORBIDDEN`). Creates are one at a time, so the limit of 50 holds; removing the mod dismisses its open ones without telling it.
- **Alerts** are raised through the alert engine itself, not the kernel's `coqo.alerts@1` service: a mod-tab link carries the tab's JSON params, which the kernel's plain, hashable `AlertLink` can't hold. The engine applies the same rules (one per source and key, muted sources raise nothing). `AlertTarget` gained `mod_tab { mod, tab, params }`; the tab must be one of the manifest's, and a `file` link needs the alert's `workspace`. The source `mod.<id>` (provider `mod.<id>`, the mod's name and description) is contributed when the mod's process connects and withdrawn when it is removed, so a mod that was turned off still names its resolved alerts. "Open" is standing: not resolved and not dismissed. Every raise that passes the limits counts towards the 10 a minute, a replacement and a muted one too. Keys are 1 to 256 bytes and a title is needed. Results are `{ raised }` (`false` when nothing changed or the source is muted) and `{ resolved }`. Turning the mod off resolves its alerts; removing it also withdraws the source. The UI side, the source's name in the alert center and notifications and opening a `mod_tab` link, is #969 (with #930's `ModTab`).
- **The fake mod** reports every notification other than `coqo/event` and `coqo/subscriptionEnded` as `notified <method> <params>`.
- **Reads of the harness's own (#1025).** `modapi::UNREADABLE_NAMES` (`.claude`, `.claude.json`, compared as the protected names are) is checked for the reads that name a path, `fs/list`, `fs/stat`, `fs/read`, `git/diff` (`path` and `origPath`) and `git/blame` (`writes::reads::readable`): as written, and where the path really is, from it up to the nearest work tree's top, so the root's own path counts. A refusal is `MOD_FORBIDDEN` with the read permission. `search/run`, which searches hidden files, gets case-insensitive excludes for both names, and roots inside `.claude` are left out (naming one is refused, and so is a search with none left). `fs/find`, `fs/changes` and `symbols/search` give names, not contents, and `editor/getContext` what the user has open; they aren't filtered.
- **`mod_check` (#1025)** requires the manifest file itself, not only its folder, to be inside a root once resolved, so a `coqo-mod.toml` that is a symlink out isn't read. It then reads that resolved file with no symlink followed on the way (#1031, `manifest::read_opened`), so one swapped in after the check isn't read either.

Details settled while building tools and status items (#934):

- **Where they live.** coqod: `mods/tools.rs` (`ModTools`) and `mods/status.rs` (`StatusItems`), two more handlers in `ModDispatch` (`with_tools`, `with_status`): the tools hear `connected` and `disconnected`, the status items `status/set` and `disconnected`. `McpToolService` gained `remove(name)`, `set_provider(provider, tools)` (a provider's whole set replaced at once, so a mod starting or stopping is one `mcp/toolsChanged`) and a public `check_changed`; `ModTools` holds the service weakly, because the `mod_*` tools hold the mods whose host holds `ModTools` (#859). The wire types are `modwire::{ToolCall, ToolCallParams, ToolCallResult, StatusSet, StatusSetParams}` and `methods::mods::{StatusItems, ModStatusItems, ModStatusContent}`. UI: `crates/coqo/src/mods/status.rs`, registered from `Mods::sync`.
- **Tool names.** `<id with dots as _>__<name>` can't clash: ids have no `_` and their parts aren't empty, so the first `__` always splits the two. A name over 64 characters (MCP's limit; an id can be 64 and a tool name 41) isn't offered, and the mod's log says "Its tool `x` isn't offered to agents: the name they would see, `…`, is over 64 characters".
- **When tools are offered:** from the process's handshake (`connected`) until it goes (`disconnected`), so a restart takes them away and brings them back. They are never `readOnly` (Coqo can't know), the description and schema are the manifest's, and `mcp/call` checks the arguments against the schema before the mod hears anything.
- **`tool/call` answers:** `{ text, json?, isError? }`; `json` is an object (MCP's `structuredContent`), anything else makes the answer invalid. `isError` is a tool error with the mod's `text`. A JSON-RPC error is "The mod `<id>` answered with an error: …", no answer in `HostConfig::tool_timeout` (120 s) "The mod `<id>` didn't answer within 120 s", a process that went "The mod `<id>` stopped before it answered; it may be restarting". A timeout and an invalid answer also go to the mod's log. The agent's session id is never sent.
- **`mods/statusItems`** (params `{}`, daemon token only) sends the whole set in each event, `{ items: [{ mod, item, text, tone?, icon?, tooltip?, onClick?, workspace? }] }` by mod, item and workspace: the current set first, then each change, at most one event per 50 ms per subscriber (the latest wins). A global item that was never set or was set to `""` isn't in it.
- **Status items per workspace (#1000).** `status/set` takes an optional `workspace` (the id `mods/view` and `initialize` give). Without it the value is global and every window shows it, as before. With it the value is that workspace's alone: only windows on it show it, and it wins there over the global one. `text: ""` with a `workspace` hides the item in that workspace even when a global value exists (or comes later), so coqod keeps that entry, with its empty `text`, in `mods/statusItems`; the UI treats it as "nothing". The UI picks the entry by its window's workspace (workspace entry, then global) at draw time, so a workspace switch just redraws. A workspace's values go when it closes or is removed (`WorkspaceService::closings`, followed by `StatusItems::follow_closings`), and with the mod's process like the rest. Additive within api 1: the field is optional both ways.
- **`status/set` refusals,** each a Coqo warning in the mod's log ("Refused `status/set` for `nope`: it isn't one of the manifest's status items"): an item the manifest doesn't declare, a text over 60 characters or with a line break, a tooltip over 1,000 characters, an `onClick` that isn't an object with a `type`, an `onClick` that is an `event` (a status item has no view to send it from: use `command`), and params that don't parse (an unknown `tone`). Nothing changes on a refusal.
- **`status/set` bounds (#1021).** An `onClick` over 8 KiB of JSON is refused. A `workspace` must be open: coqod asks the workspace service (a closure from `routes.rs`, holding it weakly), so a process's sets go through a queue in their order while one waits for the answer, and a check that raced a workspace closing is asked again; "Refused `status/set` for `count`: workspace `x` isn't open". One item has values for at most 32 workspaces (`HostConfig::status_workspaces`); a new one past that is refused, updating one it has isn't. At most 20 `status/set`s a second per process, counted before anything else is done with them; the rest are dropped, and the log says so once per process ("Dropped `status/set`: it sent more than 20 in a second. Coqo drops the rest and says so only this once."). A dropped set changes nothing, so a mod that sets in a loop should send its last value again after a pause. The fake mod gained `pauseUntil` (read nothing until the test opens and closes a FIFO; on `call` it first reports `sent <as>`) and `notify`'s `count`.
- **Cleared** when the process goes (stopped, crashed, turned off, removed); a restarted process sets its items again. The UI also clears them while the daemon is unreachable.
- **In the UI** a mod that is on (any state but `off`) has its slots registered; a slot draws nothing until its item is set. A click performs `onClick` in the clicked window, with that window's workspace, through #930's action rules (`actions::perform_value`); a refused one is said in the notice line.
- **The fake mod** gained `{"notify": {"method", "params"}}` (any notification, `status/set` in the tests) and a `tools` step that answers `tool/call` per tool (`answers`, `errors`, `silent`) and can send notifications first (`notifyOn`). The UI tests' fake sends `status` after `initialize` and a batch of `commandStatus[command]` on each run of a command.

Details settled while building proposed edits (#939):

- **Where it lives.** `coqod::mods::writes::proposals`, served from `ModWrites::call` like the other writes. The user's side is three routes that only the UI's connection may use (`Access::daemon()`, never a session token): `mods/proposals` (topic: the open proposals, the whole list on every change), `mods/proposal { proposal }` (one, with each file's text now and as proposed while it is open) and `mods/resolveProposal { proposal, accept }`. The UI is `crates/coqo/src/mods/proposal.rs`.
- **Params.** `mod/proposeEdit` takes an optional `root` (the workspace's first root when absent); every path is relative to it and goes through `writes::checked_path` (no absolute paths, no `..`, nothing in `.git`, `.coqo` or `.claude`, nothing through a symlink out), refused with `MOD_FORBIDDEN`. The title is one line of 1 to 200 characters. Each file has exactly one of `text` and `delete: true`; a path appears once, isn't a folder, and a delete names a file that exists. Everything else is `INVALID_PARAMS`. The 4 MiB is the proposal's text in all; in practice a mod's line on stdout is capped at 4 MiB already, so a larger one never reaches the check. The 11th open proposal of a mod is `MOD_BUSY`.
- **Kept in memory only**, with random ids (`p-` and 16 hex digits). A daemon restart forgets them, so a tab restored after one says the proposal is gone. The last 200 resolved ones are kept so a tab can still say how one ended. Restarting the mod's process keeps its proposals; turning it off or removing it withdraws them.
- **The base** of each file is a hash of its text as the proposal is made (an open buffer's, unsaved edits included), or "absent" for a new file. A file has **changed** when its root is gone, its path now resolves elsewhere, its buffer has unsaved edits, or its hash differs. The review shows this live; Accept checks every file first, and one changed file makes the whole proposal **stale**, which is final: nothing is written and the mod is told which files (`edit/resolved { …, changed: [paths] }`).
- **Accept** writes each file through `write_whole` with `Origin::of_mod` (a new file too), and deletes go to the trash. If one fails partway, the files already written are undone (`undo_whole`) and the deleted ones restored; a `SAVE_CONFLICT` then makes it stale. A proposal being accepted can't be withdrawn meanwhile. Resolving one that is already resolved answers it as it is.
- **"Outside a click"** means: not while the mod answers a `view/event` or a `command/run` (`ModConn` counts those in flight). A proposal made then is the mod's to open with `open_proposal`; any other raises Coqo's own alert, source `mods.proposal` ("Proposed changes", a core source the user can mute like the others), kind needs-you, key the proposal id, titled "<Mod name> proposes a change to N files", the title as its body, and target `AlertTarget::ModProposal { mod, proposal }`. The alert is resolved when the proposal is.
- **The mod hears every outcome**, its own withdrawal included, as `edit/resolved` on its running process (none if it isn't running). A withdrawal it asks for right after `initialize` reaches it too: the host registers the process before it reads what the process sends after its answer (#1010; #939 first told the asking connection instead). `mod/withdrawProposal` answers `{ withdrawn }`: `false` for one already resolved, unknown or being accepted; another mod's is `MOD_FORBIDDEN`.
- **The tab** (`mod-proposal`, state `{ proposal }`, keyed by the id, icon `file-pen`) follows `mods/proposals` and reads the proposal again on each change while it is open, and on reconnect. The diff's sides are labelled "working tree" and "proposal". A file that changed since gets a `sand` "changed" badge and the summary counts them. Once resolved, the tab shows a closed state instead of the diff: the title, an icon and one line ("Accepted. Its change to 2 files is written.", "Rejected. Nothing was written.", "Nothing was written: a file changed since the proposal." with the files listed, "Tickets withdrew it. Nothing was written.", or "This proposal is gone: Coqo restarted since it was made."). A resolved status is final in the tab too: a read sent before the resolve that answers after it is ignored.

### The view tree

A tree is one node. Every node is an object with a `type`. Children are in `children`. Field names are camelCase. Unknown fields are ignored.

| `type` | Fields | Draws as |
|---|---|---|
| `stack` | `children`, `direction` (`vertical` default, `horizontal`), `gap` (`none`, `small`, `normal` default) | A column or a row |
| `section` | `title`, `children`, `collapsed` (initial), `actions` (buttons) | A titled group that folds, like the sidebar's groups |
| `heading` | `text`, `level` (1–3) | A heading |
| `text` | `text`, `tone`, `mono` | A paragraph, selectable |
| `markdown` | `text` | Markdown through `coqo_ui::text`; no remote images; links follow `open_url`'s rules |
| `code` | `text`, `language` | A code block with Coqo's syntax colours |
| `badge` | `text`, `tone` | A small pill |
| `progress` | `value` (0–1; absent is indeterminate), `label` | A bar, or the spinner |
| `list` | `children` (rows), `empty` (text when no rows) | A list of rows |
| `row` | `key`, `title`, `detail`, `description`, `icon`, `status`, `badges`, `onClick`, `actions`, `children` (rows), `expanded` | A one-line row: status dot, icon, title, detail right-aligned, badges, hover actions. Rows with `children` are a tree |
| `table` | `columns` (`id`, `title`, `align`), `rows` (`key`, `cells`: column id → string or badge, `onClick`) | A table |
| `empty` | `icon`, `title`, `text`, `action` (a button) | An empty state, centred |
| `button` | `id`, `label`, `style` (`primary`, `secondary` default, `danger`), `icon`, `disabled`, `action` | A raised button |
| `input` | `id`, `value`, `placeholder`, `multiline`, `secret` | A text field |
| `select` | `id`, `options` (`value`, `label`), `value` | A dropdown |

- `tone` is `default`, `muted`, `ok`, `warn`, `error` or `info`, drawn with the theme's sage, sand, rose and blue. `status` on a row is `ok`, `warn`, `error`, `info` or `running` (a spinner). A mod never sets a colour, a font or a size.
- A tree is a "tree" by nesting rows. There is no separate tree node.
- Strings are drawn as plain text, which GPUI can't select without a selection layer in the window, so a `text` node is not selectable yet (#925); `markdown` is.
- `badges` of a row are `{ text, tone }` objects, and a table cell is a string or a `{ text, tone }` badge. `align` is `start` (default), `center` or `end`.
- `heading`, `section` titles, row titles and table cells are one line, with an ellipsis and the full text in a tooltip (the compact UI rule).

**Actions** are objects with a `type`:

| `type` | Fields | Does |
|---|---|---|
| `event` | `id` | Sends `view/event` to the mod with this id |
| `open_file` | `path`, `line`, `column` | Opens a file of the view's workspace at a 1-based line; `path` relative to its first root, or absolute inside one of its roots. Anything else is refused and logged |
| `open_diff` | `path` or `commit`, `root` | A working-tree diff of a path, or a commit's diff, in the shared diff view |
| `open_url` | `url` | Opens `https` or `http` in the browser. The URL is in the tooltip |
| `open_tab` | `tab`, `params` | Opens one of the mod's own tabs |
| `open_proposal` | `proposal` | Opens one of the mod's own proposed edits for review (`edits.propose`) |
| `open_settings` | | Opens the mod's own settings section (until mod settings land, Settings → Mods scrolled to the mod's card) |
| `command` | `id` | Runs one of the mod's own commands. Never a core command in api 1 |

A button's or a row's `onClick` is an action. A button with only an `id` and no `action` sends `{ "type": "event", "id": <id> }`.

**Events.** `view/event` carries the `id`, a `kind` (`click`, `submit` for Enter in a single-line input, `change` for a select), the input's or select's `value`, and `values`: the current value of every `input` and `select` in that view, by id, from the window that sent it. So a form is inputs plus a button, and the mod reads `values` on the button's event.

**Input state.** The UI keeps what the user typed, by `id`, across renders. A render whose `value` for that id differs from the previous render's replaces the text; the same `value` leaves what the user typed alone. Expanded rows and folded sections are kept by `key` and `title` the same way.

**Robustness: a mod can never crash the UI.**

- The UI parses each node on its own. A node with an unknown `type`, or a known one with a wrong field type, is skipped. Its siblings still draw.
- The view shows a muted footer, "Coqo skipped 2 parts of this view", with the reasons in its tooltip and in the UI's log. An unknown `type` usually means the mod targets a newer Coqo.
- An unknown action `type` makes the button disabled, with the reason in its tooltip.
- Strings are drawn as text only. Nothing is interpreted as markup except `markdown`.
- Limits are checked again in the UI, counted the same way: a table's rows and cells, a row's badges and a select's options are nodes too. Past 32 columns, 8 badges a row and 200 options a select, the rest are skipped with a reason; once the 5,000 are used, a table keeps the rows that fit and everything after is skipped (#1022).
- Lists and tables with more than 120 rows are drawn a window of rows at a time. Parsing and laying out a 1 MiB tree, a 1 MiB table, and a 1000 × 1000 table (16 KB of JSON, cut to what fits) each stay under one frame budget (tests measure them).
- The renderer is tested with arbitrary JSON (proptest) and must never panic.

Example, the pane from the manifest above:

```jsonc
// mod → coqod
{ "jsonrpc": "2.0", "method": "view/render", "params": { "instance": 7, "tree":
  { "type": "list", "empty": "No deploys yet", "children": [
    { "type": "row", "key": "1042", "title": "api  v1.42", "detail": "2m ago", "status": "ok",
      "onClick": { "type": "open_tab", "tab": "dashboard", "params": { "deploy": 1042 } } },
    { "type": "row", "key": "1043", "title": "web  v3.7", "detail": "failing", "status": "error",
      "actions": [ { "type": "button", "id": "retry:1043", "label": "Retry" } ] } ] } } }
// coqod → mod, after a click on Retry
{ "jsonrpc": "2.0", "id": 12, "method": "view/event",
  "params": { "instance": 7, "id": "retry:1043", "kind": "click", "values": {} } }
```

This replaces the plan's `{ "list": [ { "row": … } ] }` shape with a `type` field, so one unknown node can be skipped without rejecting the tree.

### UI integration

- **The mod list** comes from `mods/list` and `mods/changes`. For each mod that is on, the UI registers its panes, commands and status items. When it goes off or is removed, they are unregistered. `SidebarPanes` and the command registry get an `unregister`/`remove` for this.
- **`ModTab`**: one tab kind, `mod`, registered once. Its saved state is `{ mod, tab, params }`, its de-duplication key is the same triple. Restoring always builds a `ModTab`, never `None`, so a tab keeps its place when its mod is off, crashed or missing, and comes back when the mod does:
  - off: "Deploys is turned off" with "Open Mods settings";
  - missing: "The mod acme.deploys isn't installed";
  - crashed or stopped: "Deploys stopped" with the last log lines folded and **Restart**;
  - failed or needs consent: the reason and "Open Mods settings".
  The tab's title is the manifest's, or the latest `title` the mod rendered when it passes the manifest's title checks (#1023). Above the view, tab and pane alike, a header line says "Mod · <name>".
- **`ModPane`**: one view type, registered per pane as `mod:<id>:<pane>` with order `100 + order`, so mod panes come after Coqo's own. It shows the window's workspace and resubscribes when the window switches workspace. It has the same states as the tab.
- **Commands**: id `mod.<id>.<command>`, so `keybindings.toml` can bind them. Category is the mod's name. A command with `tab` opens that tab; any other runs `mods/runCommand` and performs the returned action.
- **Status items**: `Slots::register` in `StatusBarStart` or `StatusBarEnd`, id `mod:<id>:<item>`, order `100 + order`. Text, tone, icon and tooltip from `mods/statusItems`; a click performs `onClick`.
- **MCP tools**: each tool of a running mod is added to `McpToolService` as `<id with dots as _>__<name>` (`acme_deploys__recent_deploys`), with the mod's id as the provider. `tool/call` goes to the mod with the agent's workspace. Tools leave the list when the mod stops, so `mcp/toolsChanged` tells bridges. `McpToolService` gets a remove for this.
- **Settings → Mods** (board 8): a page with a "Mods" heading, a **Browse** button and an **Install mod** primary button (a menu: "From a git repository…", "From a local folder (development)…"). Browse opens the search list in the page (above). One card per mod: name, a **PROCESS** kind badge (the board's CORE and WASM badges don't exist in this design), the on/off switch, the one-line description, and the permission chips: write permissions in the warn tone (sand) first, then read permissions, then the declared ones, marked as declared. Under it, one line for the source: `github.com/acme/coqo-deploys · a1b2c3d · 30 Nov · 12 commits behind main`, with **Review changes**, **Update…** and, in an overflow menu, **Check now**, **Roll back to <commit>**, **Show log**, **Restart** and **Remove**. A local mod's line is `local, unpinned · ~/code/scratchpad-mod`. A crashed or failed mod shows its reason on the card. A mod with settings has a **Settings** action on its card, which opens its section in the Mods page, drawn with the settings page's widgets and the secret field; a required setting without a value shows "Needs setup" on the card.
- The log opens a read-only tab (`mod-log`, state `{ mod }`), following `mods/log`.
Details settled while building the workbench side (#930):

- **Where it lives.** `crates/coqo/src/mods/`: `Mods` (the app's global, following `mods/list` and `mods/changes`, registering and unregistering what each mod contributes), `ModSurface` (`surface.rs`, what a pane and a tab draw, one `mods/view` subscription each), `ModTab` (`tab.rs`), the `mod-log` tab (`log.rs`) and the actions (`actions.rs`). `SidebarPanes::unregister` and `commands::registry::unregister` (which drops the removed commands' bindings from the keymap too) are the unregisters. The shell drops a pane's cached view when its pane is unregistered, which drops the subscription and so releases the instance.
- **"On"** for registering is any state but `off`: a crashed, failed or needs-consent mod keeps its panes and commands, and they show that state with the way out. A command id stays the same across restarts, so a `keybindings.toml` entry for `mod.<id>.<command>` binds it whenever the mod is on.
- **The palette action.** Mod commands dispatch `mods::RunModCommand { mod_id, command }`, handled on every workbench window's root. It is buildable from JSON (`{ mod, command }`) only because GPUI lists an action as available, and so the palette shows it, only when it can build one without arguments; an empty one does nothing.
- **Workspace.** A surface subscribes for its window's current workspace and again when that changes; with none it shows "Open a folder to see this view". It also subscribes again when the daemon reconnects. It does nothing on a restart: the subscription goes `loading` → `ready` itself.
- **Actions run in the window they came from**, deferred out of the view's update. An `event` answer's action is performed the same way; an answer that is itself an `event` or a `command` is refused, so a gesture gets one answer. A `command` answer is refused rather than allowed one level deep: a command with a `tab` is `open_tab`, any other asks the mod, which could have done that work in the answer it is giving, and a chain of commands would keep the mod answering a gesture (30 s each) for as long as it liked (#1022). `open_file` resolves `root` (by path, name or id) or the first root, takes the path lexically (no `..`; an absolute path must be inside a root), and goes to the 1-based line and column. `open_diff` with a `commit` opens the commit in the history view; with a `path`, the working-tree diff at that file. `open_url` takes `http` and `https` only. `open_tab` and `command` take only the same mod's tabs and commands. A refusal is logged (`coqo: mod <id>: …`) and said in the workbench's notice line as "<Name>: <why>".
- **`open_proposal`** opens the proposal's review tab once the daemon says it is the same mod's (#939); another mod's is refused like any other action.
- **`open_settings`** opens Settings → Mods and scrolls to the mod's card (`mods::reveal_in_settings`, then `OpenSettingsAt { section: "mods" }`); #944 will point it at the mod's own section.
- **Errors from `mods/event`** (`MOD_NOT_RUNNING`, `MOD_TIMEOUT`, `INVALID_PARAMS`, an error the mod answered) are one muted line at the foot of the view, never a dialog. They clear on the next subscription.
- **The tab** de-duplicates by `{ mod, tab, params }` with the params' keys sorted. A restored tab for a mod that is not in the list subscribes anyway and shows `missing`.

- **Proposed edits** open in a tab of kind `mod-proposal` (state `{ proposal }`): the shared `DiffView` with a `ProposalDiffSource`, titled "<Mod name>: <title>", with **Accept** and **Reject** in its header. A resolved or vanished proposal restores as a closed state, not as a diff.

### Agents developing mods

An agent in Coqo that builds a mod iterates on it the way it runs tests on code, through four built-in `coqo-editor` tools (#960, #1028). It can never install a mod, turn one on or off, remove one, grant consent, or read or set a mod's settings or secrets: those stay the user's, in Settings → Mods.

- **`mod_check { path, tree? }`** (read-only): reads and checks `coqo-mod.toml` in a folder of the session's workspace with `coqo-mods`. It answers every problem (severity, field, message), the consent hash and its inputs (`api`, `run`, `permissions`, `tools`), and the contributions. With `tree`, it checks a view tree as coqod (its limits) and the UI (`modview::parse_tree`) would, and lists the parts that would be skipped, with where and why.
- **`mod_log { id, lines? }`** (read-only): the last lines of the mod's log (default 200, at most the 2,000 kept), with its state.
- **`mod_restart { id }`**: `mods/restart` (the manifest read again), then waits until the mod is no longer `starting`, at most 15 s, and answers its state, message, problems and the log lines since the restart. **The process it starts gets no secrets** (#1019): the agent can edit the mod's code, so code it started must not read what the user typed for the mod.
- **`mod_view { id, view, kind?, params? }`** (read-only, #1028): opens the mod's pane or tab (`params` for a tab's) for the session's workspace, or shares the instance a window already has open, waits until the mod has rendered it, and answers the tree, its title, the state and the parts the UI would skip, with where and why. Then it lets the instance go. It never sends a `view/event`.
- **The line they never cross:** `mod_log`, `mod_restart` and `mod_view` take only a **local** mod whose folder, symlinks resolved, is inside one of the calling session's workspace roots; `mod_check` only a folder there. Anything else is a tool error that says why. `mod_restart` doesn't start a mod that is off or `needs_consent`, and `mod_view` doesn't open a view of one: they answer, as an error, that the user turns it on in Settings → Mods. A restart that finds `run`, `permissions` or `tools` changed leaves the mod in `needs_consent`, as for any mod, and says so.

Details settled while building them (#960):

- **Where they live.** `coqod::mods::devtools`, registered on `McpToolService` as built-in `DaemonTool`s (provider `coqod`), like the `lsp_*` tools, because `mods/*` takes the daemon token only. A call gets the session's workspace from `mcp/call`, whose session token is scoped to it.
- **Paths.** `mod_check`'s `path` is relative to the workspace's first root or absolute, and may name `coqo-mod.toml` itself. Roots and paths are compared canonical, component by component, so `..` and a link pointing out are refused, and `~/ws2` is not inside `~/ws`.
- **Answers** are text for the model plus a structured twin: `mod_check` → `{ folder, valid, problems, id?, name?, version?, consent?: { consentSha256, api, run, permissions, tools }, contributions?, tree?: { nodes, dropped, skipped: [{ path, reason }] } }`; `mod_log` → `{ id, state, message, total, lines }`; `mod_restart` → `{ id, state, message, problems, lines }`. Log lines are `mods/log`'s `ModLogLine`s; in the text each is `source[/level]: text`.
- **A test pins the line:** the agent's tool list has exactly these four `mod_*` tools, and no tool's name, nor any `mod_*` tool's arguments, mention installing, enabling, disabling, removing, consent, grants, settings or secrets.

Details settled while building `mod_view` (#1028):

- **Which mods.** The same line as `mod_log`; besides off and `needs_consent`, a mod that is `stopped`, `crashed` or `failed` is refused with its state and "Read mod_log, fix it, then mod_restart". `starting` is waited for.
- **Which view.** `view` is a pane's or a tab's id; `kind` (`pane` or `tab`) is needed only when a pane and a tab share it (ids are unique per kind). An unknown id is refused with the mod's panes and tabs. `params` is at most 16 KiB of JSON. Only the contributions' view ids are read: `ModInfo.contributions` also carries the mod's settings, which never go into an answer.
- **The wait.** It subscribes as a window does (`ViewRouter::subscribe`, the session's workspace id), so it shares an instance with the same key and the mod hears `view/open` only when there was none. It answers once the view isn't `loading`, no new render has come for 500 ms (`VIEW_SETTLE`), and the tree has no indeterminate `progress` (one without `value`), so a mod that draws "Loading" and then its data is answered with its data. All of that within `HostConfig::view_wait` (10 s); past it, it answers what is there and says the mod hasn't rendered it, or was still loading. Dropping the subscription lets the instance go: `view/close` if it was the last one, while a window's instance stays open.
- **The answer** is bounded: `{ id, view, kind, instance, state, title, message, nodes?, skipped?: [{ path, reason }], skippedTotal?, bytes?, cut?, tree? }`. The tree is answered whole up to 64 KiB of JSON (`MAX_VIEW_ANSWER`, its text compact JSON); past that the text has the first 64 KiB, marked cut, and the structured answer has no `tree`. At most 50 skipped parts are listed and a title is cut at 200 characters. The tree was within coqod's limits already (1 MiB, 5,000 nodes, 32 levels); one over them is `failed` with "This view is too large to show", and the answer points at `mod_log` for which limit.
- **What it shows.** A tree is the mod's own output: whatever the process draws, as `mod_log` shows whatever it writes. A process the user started has its secrets, so a mod must never put one in a tree (the skill says so).
- **No `event` yet.** An `event { id, kind, value?, values? }` to click through was left for a follow-up: a `view/event` runs the mod's handler, which in a process the user started acts with the user's secrets (a "Close ticket" button closes it), and on a shared instance it changes what a window shows. It needs its own rules first (only an agent-started process, a private instance).

Details settled while building the `coqo-mods` skill (#961):

- **Where it is.** `integrations/claude-code/coqo-plugin/skills/coqo-mods/` in Coqo's own Claude Code plugin: `SKILL.md` (how to work: the loop with these tools, the shape, manifest and view pitfalls, permissions, settings and secrets, publishing, the Claude policy), `references/starter.js` (the JSON-RPC plumbing with early events kept and rejections caught) and `references/ticket-mod.md` (the worked example). It points at the reference Coqo serves (below), and at the same files on GitHub only outside Coqo.
- **A drift test** in `coqo-agent-claude` (`plugin::mods_skill`) checks every fenced block of the skill: `toml` is a whole manifest `coqo-mods` finds no problem in, `toml fragment` one under a minimal manifest's required fields, `json` a view tree `modview::parse_tree` skips nothing of; any other kind of `toml` or `json` block, or a block without a language, fails.

Details settled while shipping the reference with Coqo (#1027):

- **Two MCP resources** of every `coqo-editor` server, beside the walkthrough and skeleton schemas: `coqo://mods/guide.md` (`docs/mods/README.md`) and `coqo://mods/protocol.md` (`protocol/md/coqo-mod.md`). Both are compiled into the binary (`coqo_protocol::modref`), so an agent reads the reference of the Coqo it runs in, without the network; the raw GitHub URLs are `main`'s.
- **The protocol in brief** is generated by the schema test with `coqo-mod.ts` (`COQO_BLESS=1 cargo test -p coqo-protocol schema`), so it can't drift: each stdio message, each allowlisted method and topic with its permission, its doc's first sentence and its params and result as one-line TypeScript, then every type they use on one line, without field docs (`coqo-mod.ts` keeps them). A type only one shape uses is written in place; an optional field's `| null` is left out. A test keeps it whole (every allowlisted name and message, every named type written out) and under 30 KB; it is about 27 KB, where `coqo-mod.ts` is 80 KB and was cut off by WebFetch.

Details settled while fixing the security review's findings (#1019, decided by the maintainer on 2026-12-05: withhold secrets from processes an agent started):

- **What an agent-started process doesn't get.** `ModLaunch.by_agent` marks a process `mod_restart` started. Its `initialize` and every `settings/changed` leave out each secret setting, listing every one in `missing`; non-secret settings are sent as usual. The host strips them per process (`ModLaunch::visible_settings`), so a settings change never reaches it whole. `mod/secretGet` on its own keychain entries is `MOD_FORBIDDEN` ("An agent started this process …"); `mod/secretSet` and `mod/secretDelete` stay, since they read nothing. The supervisor's restarts after a crash keep the mark.
- **Until the user starts it.** The mark stays until the user's **Restart** (`mods/restart`), turning the mod off (and on), removing it, or a daemon restart (it is kept in memory only). A `settings/changed` isn't enough: the user's start is a fresh process. Turning on a mod that an agent-started process still runs leaves that process as it is.
- **Said where it matters.** `ModInfo.secretsWithheld` is true while such a process runs and the mod has secrets (a secret setting or `keychain`); the card shows the quiet line "Started by an agent: secrets withheld. Restart to use them." `mod_restart`'s answer says "Started by an agent: secrets withheld …" and asks the agent to have the user restart it in Settings → Mods, with `secretsWithheld` in its structured result. The mod's log gets a Coqo line "Started by an agent: its secrets are withheld until the user restarts it".
- `mod_restart` stays a non-read-only tool, so the harness asks for permission by its own rules.

### The sample mod

`examples/mods/git-glance/`, id `example.git-glance`, in **JavaScript for Node, one file, no dependencies**.

- **Why Node:** it is the runtime most developers already have, JSON is native, there is nothing to build, and Coqo will install a pinned Node for users who don't have one (#688). One dependency-free `main.js` is also the shape we recommend: nothing to `npm install`, so the pinned commit is exactly what runs. Python with uv was the alternative; it is as good for users, but a JS sample can use the generated `coqo-mod.ts` types through JSDoc.
- **What it shows, with no network:**
  - a pane, "Recent", listing the workspace's last commits (`git/log`), each opening its diff (`open_diff`); how many is its setting "Commits to show" (`number`, default 20, 1–200);
  - a tab, "Glance", with the changed files as a table (`git/status`), each opening the file, and a search field and button (`search/run`) whose results open files at their line;
  - a command, "Git glance: Open", that opens the tab;
  - a status item with the number of changed files;
  - a tool for agents, `recent_commits`;
  - a **Stage** button on each changed file in the tab (`git/stage`), to show a write;
  - it subscribes to `git/changes` and renders again when the repository changes.
- It needs `git.read`, `workspace.read` and `git.write`, and declares no network.
- **It is the end-to-end fixture** (below), and the authoring guide in `docs/mods/` walks through it. Its README and the guide say how to publish a mod: a public repository with `coqo-mod.toml` at its root (or a folder users name with `#folder`), and the `coqo-mods` topic, so it shows in Browse.

Details settled while building the sample and the guide (#935):

- **Where it is.** `examples/mods/git-glance/` (`coqo-mod.toml`, one `main.js` with JSDoc types from `protocol/ts/coqo-mod.ts`, a README); the authoring reference is `docs/mods/README.md`. The pane's title is "Recent" (its id `recent`).
- **The changed files are rows, not a table.** A table cell is text or a badge and a table row has only `onClick`, so a Stage button per file needs `row`s with `actions`. The tab lists the changed files as rows (each opening the file, Stage on those with unstaged changes) and shows the search results as the `table`.
- **Commit rows send an event** (`commit:<oid>`), answered with `open_diff`, so the sample shows the round trip; file rows carry `open_file` themselves. Stage buttons carry a short id (`stage:<n>`) mapped to the path, because an event id is at most 256 bytes.
- **The status item is per workspace** (#1000): set with `workspace` for each workspace the mod follows, `""` where nothing changed or there is no repository. A mod has no topic for workspaces opening (#1005), so it follows the open ones at start and any other the first time a view, command or tool names it.
- **Early events.** A subscription's first `coqo/event` can come in the same read as the `coqo/subscribe` answer, and Node's `readline` delivers every line of a read before an `await` resumes, so a handler registered after the `await` missed it (the search showed "No matches" under load). The sample keeps events for subscriptions it hasn't registered yet and replays them; the guide lists it under pitfalls.
- **The generated TypeScript** had two bugs, fixed here: a doc comment with a glob (`src/**/*.ts`) ended the comment early, so `coqo-mod.ts` and `coqo-protocol.ts` didn't compile, and an internally tagged enum's newtype variant lost its tag (`SearchEvent`'s `{ kind: "done" }`). The schema test now checks every `/** … */` ends with its line.
- **Tests:** `coqod --test it mods::sample` and the UI's `mods::tests::the_sample_mods_pane_lists_the_commits_and_a_click_opens_one` skip without `node` 18 or newer, and fail instead on CI (`CI` set). `mods::tests::sample_screenshots` (GPU, ignored) draws what the real mod sent into the guide's screenshots.

### Testing

Following [docs/testing.md](../testing.md): wait on the state you assert, never sleep, isolate every test, nothing from the network.

- **Manifest, lock, consent hash** (`coqo-mods`): unit tests, including every validation rule and a round trip of the lock.
- **Store and pinning**: tests against a local bare repository made in the test (`file://`), never the network: install, the extractor's refusals (symlinks, `..`, caps), behind counts, rewritten history, moved tags, update and rollback. The GitHub repository-id check is behind a trait with a fake.
- **Renderer** (`coqo-ui`): a GPUI test per primitive and action; skipped nodes and the footer; input state across renders; the 1 MiB budget; proptest over arbitrary JSON, which must never panic.
- **Write gates** (`coqod --test it mods::writes`), each permission on its own, with the fake mod: without the permission every write method is `MOD_FORBIDDEN` and nothing changes on disk, in git, in questions or in alerts; with it, the write lands. Paths outside the roots (absolute, `..`, a symlink pointing out), with a `.git` component (including a worktree's `.git` file), `.coqo` or `.claude` are refused and the file is untouched; `fs/delete` with `permanent` and `git/commit` with `amend` are refused. `mod/writeFile` into an open buffer is a revertible change with the `mod` origin, and into a buffer with unsaved edits is `SAVE_CONFLICT`. Check, then act (#1031, #1072): a folder, or the file, swapped for a symlink out of the root between the check and the write refuses the write and leaves the target untouched, and so does a folder swapped for a symlink into `.git` before a confined `fs/create`, `fs/rename` (either side), `fs/copy` (either side), `fs/delete` or `fs/restore`; the tests swap at a seam (the checked path held, or a hook between `mod_check`'s check and its read), never by racing threads. Proposals: accept writes, reject doesn't, a file changed after the proposal makes it stale, the mod hears each outcome. Questions: the answer reaches the mod, no agent is prompted. Alerts: marked with the mod's source and name, replaced by key, rate-limited, resolved when the mod is turned off.
- **Host** (`coqod --test it mods::`): a fake mod, `coqod-fake-mod`, a Rust test binary in `crates/coqod/src/bin/` driven by a script the test writes (what to answer, when to crash, an oversized tree, a slow answer, stdout noise). Covers the handshake, restart and backoff to `crashed`, protocol violations, the environment allowlist, shutdown, fan-out to two subscribers, coalescing, every limit, the permission gate (allowed, not granted, never allowlisted), and the routes.
- **UI**: `ModTab` restore in every state, `ModPane` registration and workspace switch, palette commands, status items, the Settings page and the consent dialog, all against a test daemon with the fake mod.
- **End to end with the sample mod**: one test in `coqod --test it mods::sample` installs `examples/mods/git-glance` from a local bare repository, turns it on, opens its pane on a fixture repository and waits for the commits; then a click opens a diff. It needs `node` 18 or newer on `PATH`, and skips with the reason when there is none, like the real-server tests. The CI runners have Node, so it runs there.
- **Mod settings:** manifest rules per field; a workspace `.coqo/settings.toml` that sets `[mods."<id>"]` is ignored; a secret goes to the keychain (in-memory store in tests) and appears in no file, log line, lock or `mods/*` answer (asserted by searching them for the value); `initialize` and `settings/changed` carry it to the fake mod; remove deletes settings and keychain entries unless `keepData`.
- **Browse:** `coqo-githost`'s search against its fake GitHub server (127.0.0.1, as the inbox tests do): the query sent (only the topic and the typed text), the token sent when an account exists and not otherwise, rate limits mapped to `rateLimited`, the cache. The UI test uses a test daemon whose search answers come from the same fake.
- **Pins:** a test lists every allowlisted method and fails if one is not a real route, is a topic where a method was expected, or matches the never-allowlisted list.

### Versioning

- **`api`** is the major version of everything a mod sees: the manifest, the stdio messages, the view tree, the action set and the allowlist. Coqo supports a range; today `1..=1`.
- **Within api 1, only additive changes:** new optional fields, new primitives, new actions, new allowlisted methods, new permissions. A mod checks `initialize`'s `primitives` and `methods` before using something new; an older Coqo skips unknown nodes, as above.
- **Allowlisted protocol methods freeze their shapes for mods.** The schema test writes their params and results into `coqo-mod.schema.json`, so a change to one shows up in that file's diff. A change that isn't additive needs a new `api`, or an adapter in the mod host that keeps the api 1 shape.
- A breaking change is api 2. Coqo keeps api 1 working for at least one minor release after api 2 ships, and Settings says which mods need updating.

### Out of scope for v1

- WASM mods, webviews, content-only mods.
- Mods changing the editor surface or core features: the editor, in-code cards, gutter markers, the rail, the chat, the skeleton review, decorations, anything that runs in every frame.
- Core commands as actions. Git writes beyond stage, unstage and commit; permanent deletes; writes to settings, sessions or the raw buffer protocol.
- A marketplace, an index of Coqo's own, ratings, reviews; searching other hosts than github.com; repository recommendations (`.coqo/mods.toml`); per-workspace enabling.
- Automatic updates of any kind.
- Release assets, prebuilt binaries and signatures.
- Running `npm install` or any build step.
- A `coqo mod` CLI.

## Consequences

- PLAN §5 gets a short "Mods" paragraph pointing here; §8 gains `<data>/mods/` and `<data>/mod-data/`; §10 gains `crates/mods` and `examples/mods/`.
- New crate `crates/mods` (`coqo-mods`): the manifest, the lock, the consent hash and the store (fetch, export, upstream checks). No GPUI, no daemon types. coqod's host lives in `crates/coqod/src/mods/`; the UI side in `crates/coqo/src/mods/`; the renderer in `crates/ui/src/modview/`. coqo-ui gains a dependency on `coqo-protocol` for the view-tree types.
- `SidebarPanes`, the command registry and `McpToolService` gain removal. `blob_url` moves from `coqod::pr_attach` into `coqo-githost`, next to new `compare_url` and `commit_url`. `coqo-githost`'s GitHub client gains `search_repositories`. Buffers gain `OriginKind::Mod`; the questions service gains a mod author; alerts gain a mod-tab `AlertLink`; each mod with `alerts.raise` contributes an alert source.
- The schema test generates two more files for mod authors.
- Once a mod depends on an allowlisted method, its shape is a public API. That is a cost on every change to those methods, and the reason the allowlist starts small, and every write is its own permission.
- Users must decide whether to trust a mod's author; Coqo makes that decision visible (pinned source, commit, what runs, what it asks for) and never moves it for them.

## Open questions for the maintainer

Decided on 2026-12-05: process mods and honest consent as written (WASM later), global enabling, no core commands as actions, and writes in api 1, each its own permission.

1. **Folders that writes never touch.** `.git`, plus `.coqo` (workspace settings and run configs) and `.claude` (the harness's config), which this ADR added. Also: deletes go to the trash only, and commits can't amend. Confirmed by the maintainer on 2026-12-05 and built in #938.
2. **Using the user's GitHub token** for the repository-id check of private repositories. v1 doesn't send it.
