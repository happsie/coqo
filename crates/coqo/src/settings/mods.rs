// SPDX-License-Identifier: Apache-2.0

//! The Mods page of the Settings tab (issue #929, ADR 0055, board 8).
//!
//! A "Mods" heading with **Install mod**, then one line per installed mod:
//! name (its tooltip has the description and the source line), a PROCESS
//! badge, the version, and on the right one permissions chip ("4
//! permissions", in sand when the mod can change something; its tooltip lists
//! every permission grouped), the on/off switch and the overflow menu. A
//! second line shows only for a state or a problem: starting, failed,
//! crashed, needs consent, Needs setup, an available update, manifest
//! errors. **Turn on** first shows the consent dialog: what runs, verbatim,
//! and what the mod asks for, with every permission in full. The page
//! follows `mods/changes`.
//!
//! **From a git repository…** (#931) asks for the repository
//! (`owner/repo[@ref][#folder]`, a github.com URL, or any git URL with
//! optional ref and folder fields); **Check** resolves it to a commit with
//! `mods/inspect`, and the consent dialog shows that commit above what the
//! mod runs and asks for, with **Install** and **Install and turn on**.
//!
//! A mod's own settings (#944) open under its card from the overflow
//! menu's **Settings**; the card says **Needs setup** while a required one
//! has no value, and the consent dialog lists what it asks you for.
//!
//! **Update…** and **Roll back to…** (#933) open the update dialog
//! ([`update`]): what moving the pin changes, with fresh consent when what
//! the mod runs or may do changed.

use std::future::Future;
use std::pin::Pin;

use coqo_mods::Permission;
use coqo_protocol::methods::codes::MOD_CONSENT_MISMATCH;
use coqo_protocol::methods::mods::{
    self as mm, EnableParams, GitSource, IdParams, InspectParams, InstallParams, LocalSource,
    ModConsent, ModContributions, ModInfo, ModKeptData, ModPin, ModPlan, ModSource, ModState,
    ModUpstream, ModsList, ProblemSeverity, RemoveParams,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
        ScrollAnchor, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
        Task, Window, deferred, div, hsla, prelude::FluentBuilder as _, px,
    },
    input::{PromptInput, PromptInputEvent},
    popup,
    widgets::{
        Icon, TestSupportExt as _, field_frame, icon, panel, section_label, spinner, tooltip,
    },
};

use super::daemon_list::{self, DaemonList};
use super::page::{CustomPage, choice_label, register_page, switch};
use super::widgets::{button, page_warn, small_button, warn};
use super::{get, set};
use crate::daemon::{Daemon, DaemonError};
use browse::Browse;

/// The setting the page's switch edits; coqod owns it (#932).
const MODS_CHECK_FOR_UPDATES: &str = "mods.check_for_updates";

/// The page's id in the section list.
pub const PAGE: &str = "mods";

/// Register the page: after Language servers (38).
pub fn register(cx: &mut App) {
    register_page(
        cx,
        CustomPage::new(PAGE, "Mods", 40, |window, cx| {
            cx.new(|cx| ModsPage::new(window, cx)).into()
        }),
    );
}

// ---- what the cards and the dialog say -----------------------------------------

/// How a chip is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// It can change something: sand.
    Write,
    /// It can read something: neutral.
    Read,
    /// The author says so; Coqo can't check it.
    Declared,
}

/// One permission chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    /// A stable id: `workspace.write`, `network:host`.
    pub key: String,
    /// What the chip says.
    pub label: String,
    /// What it allows, in one line.
    pub tip: String,
    /// How it's drawn.
    pub tone: Tone,
}

/// The chip's words and its one line of what it allows for a permission id
/// of the manifest; a permission this Coqo doesn't know is shown by its id.
pub fn permission_text(id: &str) -> (String, String, Tone) {
    let Some(permission) = Permission::from_id(id) else {
        return (
            id.to_owned(),
            "A permission this version of Coqo doesn't know.".to_owned(),
            Tone::Read,
        );
    };
    let (label, tip) = match permission {
        Permission::WorkspaceRead => (
            "workspace files",
            "Read your workspaces' files, search them and find symbols.",
        ),
        Permission::GitRead => (
            "git",
            "Read git status, diffs, history, branches and blame.",
        ),
        Permission::AgentsRead => ("agent chats", "Read your agent chats."),
        Permission::EditorRead => (
            "open files and selection",
            "Read which files are open and what is selected.",
        ),
        Permission::Keychain => (
            "keychain",
            "Keep its own secrets in your keychain, under its own name.",
        ),
        Permission::EditsPropose => (
            "propose changes",
            "Propose changes to your files. You accept or reject each one.",
        ),
        Permission::WorkspaceWrite => (
            "change workspace files",
            "Create, change, rename and move to the trash files in your workspaces.",
        ),
        Permission::GitWrite => (
            "stage and commit",
            "Stage and unstage changes and commit what is staged.",
        ),
        Permission::QuestionsWrite => (
            "questions in your code",
            "Pin questions and notes to your code.",
        ),
        Permission::AlertsRaise => (
            "alerts",
            "Raise alerts in Coqo and in system notifications.",
        ),
    };
    let tone = if permission.is_write() {
        Tone::Write
    } else {
        Tone::Read
    };
    (label.to_owned(), tip.to_owned(), tone)
}

/// The chips of a mod's consent: what it can change first, then what it can
/// read, then what it says it uses.
pub fn chips(consent: &ModConsent) -> Vec<Chip> {
    let mut chips: Vec<Chip> = Vec::new();
    for tone in [Tone::Write, Tone::Read] {
        for id in &consent.coqo {
            let (label, tip, t) = permission_text(id);
            if t == tone {
                chips.push(Chip {
                    key: id.clone(),
                    label,
                    tip,
                    tone,
                });
            }
        }
    }
    let declared = "Declared by the mod; Coqo can't check it.";
    for host in &consent.network {
        chips.push(Chip {
            key: format!("network:{host}"),
            label: format!("network: {host}"),
            tip: format!("Says it uses the network at {host}. {declared}"),
            tone: Tone::Declared,
        });
    }
    if !consent.processes.is_empty() {
        chips.push(Chip {
            key: "processes".into(),
            label: "starts processes".into(),
            tip: format!(
                "Says it starts {}. {declared}",
                consent.processes.join(", ")
            ),
            tone: Tone::Declared,
        });
    }
    for path in &consent.files {
        chips.push(Chip {
            key: format!("files:{path}"),
            label: format!("files: {path}"),
            tip: format!("Says it uses {path}. {declared}"),
            tone: Tone::Declared,
        });
    }
    chips
}

/// The one chip of a mod's row: "4 permissions".
pub fn permissions_label(chips: &[Chip]) -> String {
    match chips.len() {
        1 => "1 permission".to_owned(),
        n => format!("{n} permissions"),
    }
}

/// The tooltip of that chip: every permission with what it allows, grouped
/// as the consent shows them: what it can change, what it can read, what it
/// says it uses.
pub fn permissions_tip(chips: &[Chip]) -> String {
    let mut out = String::new();
    for (tone, heading) in [
        (Tone::Write, "Can change"),
        (Tone::Read, "Can read"),
        (Tone::Declared, "Declared by the mod"),
    ] {
        let group: Vec<&Chip> = chips.iter().filter(|c| c.tone == tone).collect();
        if group.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(heading);
        for c in group {
            out.push_str(&format!("\n{}: {}", c.label, c.tip));
        }
    }
    out
}

/// The tooltip of a mod's name: its description and its source line.
pub fn name_tip(m: &ModInfo) -> String {
    let source = source_line(&m.source, m.pin.as_ref(), m.upstream.as_ref());
    let source = match m.upstream.as_ref().and_then(|u| u.problem.as_deref()) {
        Some(problem) => format!("{source}\nCouldn't check upstream: {problem}"),
        None => source,
    };
    match m.description.as_deref() {
        Some(description) if !description.is_empty() => format!("{description}\n{source}"),
        _ => source,
    }
}

/// `~/code/x` for a path in the user's home folder.
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home)
            if !home.is_empty() && path.strip_prefix(&home).is_some_and(|r| r.starts_with('/')) =>
        {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_owned(),
    }
}

/// The source line of a card: `local, unpinned · ~/code/x`, or for a pinned
/// git mod `github.com/acme/m · a1b2c3d · 30 Nov · 12 commits behind main`
/// (#932: what the upstream check found, once it ran).
pub fn source_line(
    source: &ModSource,
    pin: Option<&ModPin>,
    upstream: Option<&ModUpstream>,
) -> String {
    match source {
        ModSource::Local(l) => format!("local, unpinned · {}", tilde(&l.path)),
        ModSource::Git(g) => {
            let url = g
                .url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches(".git");
            match pin {
                Some(pin) => {
                    let mut line = format!("{url} · {}", short_commit(&pin.commit));
                    if let Some(date) = short_date(&pin.committed_at) {
                        line.push_str(" · ");
                        line.push_str(&date);
                    }
                    if let Some(text) = upstream.and_then(upstream_text) {
                        line.push_str(" · ");
                        line.push_str(&text);
                    }
                    line
                }
                None => url.to_owned(),
            }
        }
    }
}

/// `12 commits behind main`, `up to date`, `v1.4.0 available, 12 commits`;
/// `couldn't check` when the last check failed. Nothing when the pin isn't
/// in the branch any more (the warning says so).
pub fn upstream_text(up: &ModUpstream) -> Option<String> {
    let commits = |n: u32| format!("{n} commit{}", if n == 1 { "" } else { "s" });
    let behind = up.behind.map(|n| match (&up.latest_tag, n) {
        (Some(tag), _) => format!("{tag} available, {}", commits(n)),
        (None, 0) => "up to date".to_owned(),
        (None, n) => format!("{} behind {}", commits(n), up.track),
    });
    let problem = up.problem.is_some().then(|| "couldn't check".to_owned());
    match (behind, problem) {
        (Some(b), Some(p)) => Some(format!("{b} · {p}")),
        (b, p) => b.or(p),
    }
}

/// The first 7 digits of a commit.
pub fn short_commit(commit: &str) -> &str {
    &commit[..commit.len().min(7)]
}

/// `30 Nov` for an RFC 3339 time this year, `30 Nov 2025` for another
/// year; `None` when it isn't one.
pub fn short_date(rfc3339: &str) -> Option<String> {
    let year = rfc3339.get(..4)?;
    let month: usize = rfc3339.get(5..7)?.parse().ok()?;
    let day: u32 = rfc3339.get(8..10)?.parse().ok()?;
    let name = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .get(month.checked_sub(1)?)?;
    let now = coqo_mods::rfc3339(std::time::SystemTime::now());
    Some(if now.starts_with(year) {
        format!("{day} {name}")
    } else {
        format!("{day} {name} {year}")
    })
}

/// The commit line above the consent dialog of a git install:
/// `a1b2c3d · 30 Nov · Add the deploy list`.
pub fn commit_line(pin: &ModPin) -> String {
    let mut parts = vec![short_commit(&pin.commit).to_owned()];
    parts.extend(short_date(&pin.committed_at));
    parts.extend(pin.subject.clone().filter(|s| !s.is_empty()));
    parts.join(" · ")
}

/// What the install dialog's field (and its optional ref and folder
/// fields, which win when filled) say to install:
///
/// - `owner/repo[@ref][#folder]`: a GitHub repository;
/// - `https://github.com/owner/repo[/tree/<ref>[/<folder>]]` (the ref is
///   one path part; a branch with `/` goes in the ref field);
/// - any other git URL (`https://`, `ssh://`, `git@host:path`, `file://`).
pub fn parse_git_source(text: &str, reference: &str, folder: &str) -> Result<GitSource, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter a repository: owner/repo, a github.com URL or a git URL.".into());
    }
    let github = |owner: &str, repo: &str| {
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        let plain = |s: &str| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        (plain(owner) && plain(repo)).then(|| format!("https://github.com/{owner}/{repo}.git"))
    };
    let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    let mut parsed = None;
    let web = ["https://github.com/", "http://github.com/", "github.com/"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix));
    if let Some(rest) = web {
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        if let [owner, repo, more @ ..] = parts.as_slice() {
            let url = github(owner, repo)
                .ok_or_else(|| format!("`{text}` is not a GitHub repository."))?;
            let (r, sub) = match more {
                [] => (None, None),
                ["tree", r, sub @ ..] => (Some(r.to_string()), some(&sub.join("/"))),
                _ => return Err(format!("`{text}` is not a repository or a folder of one.")),
            };
            parsed = Some(GitSource {
                url,
                reference: r,
                subdir: sub,
            });
        } else {
            return Err(format!("`{text}` is not a GitHub repository."));
        }
    } else if !text.contains("://") && !text.contains(':') && !text.starts_with(['/', '.', '~']) {
        // owner/repo[@ref][#folder]
        let (rest, sub) = text
            .split_once('#')
            .map_or((text, None), |(a, b)| (a, some(b)));
        let (repo, r) = rest
            .split_once('@')
            .map_or((rest, None), |(a, b)| (a, some(b)));
        let Some((owner, name)) = repo.split_once('/') else {
            return Err(format!(
                "`{text}` is not owner/repo, a github.com URL or a git URL."
            ));
        };
        let url = github(owner, name)
            .ok_or_else(|| format!("`{text}` is not owner/repo, a github.com URL or a git URL."))?;
        parsed = Some(GitSource {
            url,
            reference: r,
            subdir: sub,
        });
    }
    let mut source = parsed.unwrap_or_else(|| GitSource {
        url: text.to_owned(),
        reference: None,
        subdir: None,
    });
    if let Some(r) = some(reference.trim()) {
        source.reference = Some(r);
    }
    if let Some(f) = some(folder.trim().trim_matches('/')) {
        source.subdir = Some(f);
    }
    Ok(source)
}

/// The command as it is run, verbatim, so that it reads as what runs
/// (#1023): an argument that is empty or has a space, a quote or a hidden
/// character is quoted, with `\` and `"` escaped inside, and a control,
/// bidi or invisible character (the manifest refuses them) shows as
/// `\u{202e}`. No argument reads as two, and nothing hides.
pub fn run_line(run: &[String]) -> String {
    let hidden = |c: char| c.is_control() || coqo_mods::manifest::is_hidden(c);
    run.iter()
        .map(|a| {
            let quote = a.is_empty()
                || a.chars()
                    .any(|c| c.is_whitespace() || matches!(c, '"' | '\'') || hidden(c));
            if !quote {
                return a.clone();
            }
            let mut out = String::from('"');
            for c in a.chars() {
                match c {
                    '"' | '\\' => {
                        out.push('\\');
                        out.push(c);
                    }
                    c if hidden(c) => out.extend(c.escape_unicode()),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the card's switch shows on: the mod is turned on, whatever its
/// state is now. A mod that needs consent isn't.
pub fn is_on(state: ModState) -> bool {
    !matches!(state, ModState::Off | ModState::NeedsConsent)
}

// ---- the page ----------------------------------------------------------------------

/// What the consent dialog is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Install this source and turn it on.
    Install(ModSource),
    /// Turn on an installed mod.
    Enable(String),
}

/// The consent dialog: what a mod runs and asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    /// What "Turn on" does.
    pub target: Target,
    /// The mod's name.
    pub name: String,
    /// Its id.
    pub id: String,
    /// Its version.
    pub version: String,
    /// Where it comes from.
    pub source: ModSource,
    /// Its pin, for a git source.
    pub pin: Option<ModPin>,
    /// What it runs and asks for, and the hash "Turn on" sends.
    pub consent: ModConsent,
    /// What it adds.
    pub contributions: ModContributions,
    /// Why the last "Turn on" failed, or that the mod changed under the
    /// dialog.
    pub error: Option<String>,
    /// A "Turn on" is waiting for the daemon.
    pub busy: bool,
    /// Data a removed mod with this id left, and whether this install
    /// keeps it (#1018); none when there is none.
    pub kept_data: Option<ModKeptData>,
}

impl Dialog {
    /// The dialog for an installed mod; `None` when its manifest has errors.
    pub fn for_mod(info: &ModInfo) -> Option<Self> {
        Some(Self {
            target: Target::Enable(info.id.clone()),
            name: info.name.clone(),
            id: info.id.clone(),
            version: info.version.clone(),
            source: info.source.clone(),
            pin: info.pin.clone(),
            consent: info.consent.clone()?,
            contributions: info.contributions.clone(),
            error: None,
            busy: false,
            kept_data: None,
        })
    }

    /// The dialog for what installing a source would do; `None` when the
    /// manifest has errors.
    pub fn for_plan(plan: &ModPlan) -> Option<Self> {
        let id = plan.id.clone()?;
        Some(Self {
            target: Target::Install(plan.source.clone()),
            name: plan.name.clone().unwrap_or_else(|| id.clone()),
            id,
            version: plan.version.clone().unwrap_or_default(),
            source: plan.source.clone(),
            pin: plan.pin.clone(),
            consent: plan.consent.clone()?,
            contributions: plan.contributions.clone(),
            error: None,
            busy: false,
            kept_data: plan.kept_data.clone(),
        })
    }
}

/// The two-step Remove of one card.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Removing {
    id: String,
    /// "Also delete its data" is ticked.
    delete_data: bool,
}

type Loaded = Pin<Box<dyn Future<Output = Result<Dialog, String>>>>;

/// The Mods page.
pub struct ModsPage {
    list: DaemonList<ModsList>,
    /// The Install mod menu is open.
    menu: bool,
    /// The card whose overflow menu is open.
    more: Option<String>,
    removing: Option<Removing>,
    dialog: Option<Dialog>,
    /// The git install dialog, when it is open.
    git: Option<GitForm>,
    git_source: Entity<PromptInput>,
    git_ref: Entity<PromptInput>,
    git_folder: Entity<PromptInput>,
    /// The Browse list (#936), when it is open.
    browse: Option<Browse>,
    browse_input: Entity<PromptInput>,
    _debounce: Option<Task<()>>,
    _search: Option<Task<()>>,
    /// The update dialog (#933), when it is open.
    update: Option<update::UpdateDialog>,
    /// The mod whose update plan is being fetched.
    planning: Option<String>,
    /// Why an install, a switch or a remove failed.
    notice: Option<String>,
    /// The cards' scroll, and the card it was asked to show (a mod's
    /// `open_settings`, "Open Mods settings" in a mod's tab).
    scroll: ScrollHandle,
    revealed: Option<(String, ScrollAnchor)>,
    /// The mod's own settings open under its card (#944).
    own: Option<own_settings::OwnSettings>,
    _action: Option<Task<()>>,
    /// A write of the open settings.
    _own_action: Option<Task<()>>,
    _subscriptions: Vec<coqo_ui::gpui::Subscription>,
}

/// The git install dialog's state; its fields are the page's inputs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitForm {
    /// A Check is waiting for the daemon.
    pub checking: bool,
    /// Why the last Check failed.
    pub error: Option<String>,
}

impl ModsPage {
    /// Show `list` as if the daemon had sent it (screenshots).
    #[cfg(test)]
    pub fn set_list_for_tests(&mut self, list: ModsList) {
        self.list.value = Some(list);
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions: Vec<coqo_ui::gpui::Subscription> = daemon_list::on_reconnect(
            |this: &mut Self, cx| {
                this.follow(cx);
                this.fetch(cx);
            },
            cx,
        )
        .into_iter()
        .collect();
        let field = |placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| PromptInput::new(placeholder.to_owned(), 1, 1, window, cx))
        };
        let git_source = field("owner/repo, a github.com URL, or any git URL", window, cx);
        let git_ref = field("Branch, tag or commit (optional)", window, cx);
        let git_folder = field("Folder in the repository (optional)", window, cx);
        for input in [&git_source, &git_ref, &git_folder] {
            subscriptions.push(cx.subscribe(input, |this, _, event, cx| match event {
                PromptInputEvent::Submit => this.check_git(cx),
                PromptInputEvent::Cancel => this.close_git(cx),
                _ => {}
            }));
        }
        let browse_input = field("Search mods on GitHub", window, cx);
        subscriptions.push(
            cx.subscribe(&browse_input, |this, _, event, cx| match event {
                PromptInputEvent::Changed => this.browse_typed(cx),
                PromptInputEvent::Submit => this.search(1, false, cx),
                PromptInputEvent::Cancel => this.close_browse(cx),
                _ => {}
            }),
        );
        let mut page = Self {
            list: DaemonList::new("the mods"),
            menu: false,
            more: None,
            removing: None,
            dialog: None,
            git: None,
            git_source,
            git_ref,
            git_folder,
            browse: None,
            browse_input,
            _debounce: None,
            _search: None,
            update: None,
            planning: None,
            notice: None,
            scroll: ScrollHandle::new(),
            revealed: None,
            own: None,
            _action: None,
            _own_action: None,
            _subscriptions: subscriptions,
        };
        page.follow(cx);
        page.fetch(cx);
        page
    }

    /// The mods, as last fetched.
    pub fn mods(&self) -> &[ModInfo] {
        self.list.value.as_ref().map_or(&[], |l| &l.mods)
    }

    /// The consent dialog, when it is open.
    #[cfg(test)]
    pub fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }

    /// The git install dialog, when it is open.
    #[cfg(test)]
    pub fn git_form(&self) -> Option<&GitForm> {
        self.git.as_ref()
    }

    /// Fill the git install dialog's fields (tests).
    #[cfg(test)]
    pub fn set_git_fields(
        &mut self,
        source: &str,
        reference: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (input, text) in [
            (&self.git_source, source),
            (&self.git_ref, reference),
            (&self.git_folder, folder),
        ] {
            input.update(cx, |i, cx| i.set_text(text.to_owned(), window, cx));
        }
    }

    /// Show `list` without a daemon (tests).
    #[cfg(test)]
    pub fn set_for_tests(
        &mut self,
        list: ModsList,
        dialog: Option<Dialog>,
        cx: &mut Context<Self>,
    ) {
        self.list.value = Some(list);
        self.dialog = dialog;
        cx.notify();
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        self.list.fetch(
            |d| d.request::<mm::List>(mm::ListParams {}),
            |page: &mut Self| &mut page.list,
            cx,
        );
    }

    /// Each `mods/changes` event is a fetch.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.list.follow::<Self, mm::Changes>(
            mm::ListParams {},
            |this, cx| {
                this.fetch(cx);
                this.refresh_browse(cx);
            },
            cx,
        );
    }

    fn daemon(&mut self, cx: &mut Context<Self>) -> Option<coqo_ui::gpui::Entity<Daemon>> {
        let daemon = Daemon::global(cx);
        if daemon.is_none() {
            self.notice = Some(DaemonError::NotConnected.to_string());
            cx.notify();
        }
        daemon
    }

    /// Run `request`, list again, and put a failure in the notice.
    fn act<T: 'static>(
        &mut self,
        request: impl Future<Output = Result<T, DaemonError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.notice = Some(e.to_string());
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    // ---- install ----------------------------------------------------------------

    /// The OS folder picker, then [`Self::add_local`].
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        self.menu = false;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the mod's folder".into()),
        });
        self._action = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let path = path.display().to_string();
            let _ = this.update(cx, |this, cx| this.add_local(path, cx));
        }));
    }

    /// Inspect the folder `path` and show what installing it would do in the
    /// consent dialog.
    pub fn add_local(&mut self, path: String, cx: &mut Context<Self>) {
        self.menu = false;
        self.notice = None;
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let inspect = daemon.read(cx).request::<mm::Inspect>(InspectParams {
            source: ModSource::Local(LocalSource { path }),
        });
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = inspect.await;
            let _ = this.update(cx, |this, cx| {
                match result.map_err(|e| e.to_string()).and_then(plan_dialog) {
                    Ok(dialog) => this.dialog = Some(dialog),
                    Err(e) => this.notice = Some(e),
                }
                cx.notify();
            });
        }));
    }

    /// **From a git repository…**: open the git install dialog.
    fn open_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = false;
        self.notice = None;
        self.git = Some(GitForm::default());
        let focus = coqo_ui::gpui::Focusable::focus_handle(self.git_source.read(cx), cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_git(&mut self, cx: &mut Context<Self>) {
        if self.git.take().is_some() {
            cx.notify();
        }
    }

    /// **Check**: resolve what the fields say to a commit with
    /// `mods/inspect`, then show the consent dialog for it.
    pub fn check_git(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.git.as_mut().filter(|f| !f.checking) else {
            return;
        };
        let parsed = parse_git_source(
            &self.git_source.read(cx).text(cx),
            &self.git_ref.read(cx).text(cx),
            &self.git_folder.read(cx).text(cx),
        );
        let source = match parsed {
            Ok(source) => source,
            Err(e) => {
                form.error = Some(e);
                cx.notify();
                return;
            }
        };
        form.checking = true;
        form.error = None;
        cx.notify();
        let Some(daemon) = self.daemon(cx) else {
            if let Some(form) = self.git.as_mut() {
                form.checking = false;
            }
            return;
        };
        let inspect = daemon.read(cx).request::<mm::Inspect>(InspectParams {
            source: ModSource::Git(source),
        });
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = inspect.await;
            let _ = this.update(cx, |this, cx| {
                match result.map_err(|e| e.to_string()).and_then(plan_dialog) {
                    Ok(dialog) => {
                        this.git = None;
                        this.dialog = Some(dialog);
                    }
                    Err(e) => {
                        if let Some(form) = this.git.as_mut() {
                            form.checking = false;
                            form.error = Some(e);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// The dialog for `target` as the daemon has it now.
    fn load(&mut self, target: Target, cx: &mut Context<Self>) -> Option<Loaded> {
        let daemon = self.daemon(cx)?;
        let d = daemon.read(cx);
        Some(match target {
            Target::Install(source) => {
                let inspect = d.request::<mm::Inspect>(InspectParams { source });
                Box::pin(async move { plan_dialog(inspect.await.map_err(|e| e.to_string())?) })
            }
            Target::Enable(id) => {
                let list = d.request::<mm::List>(mm::ListParams {});
                Box::pin(async move {
                    let list = list.await.map_err(|e| e.to_string())?;
                    let info = list
                        .mods
                        .iter()
                        .find(|m| m.id == id)
                        .ok_or_else(|| format!("The mod {id} isn't installed any more."))?;
                    Dialog::for_mod(info).ok_or_else(|| problems_text(info))
                })
            }
        })
    }

    /// Open the consent dialog for an installed mod.
    fn review(&mut self, id: String, cx: &mut Context<Self>) {
        self.notice = None;
        self.more = None;
        let Some(load) = self.load(Target::Enable(id), cx) else {
            return;
        };
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(dialog) => this.dialog = Some(dialog),
                    Err(e) => this.notice = Some(e),
                }
                cx.notify();
            });
        }));
    }

    /// **Turn on** (or **Install and turn on**) in the dialog: send the hash
    /// it showed. When the manifest changed since, the daemon refuses and
    /// the dialog loads again.
    pub fn turn_on(&mut self, cx: &mut Context<Self>) {
        self.submit(true, cx);
    }

    /// **Install** in the dialog of a git source: install it off, at the
    /// commit the dialog showed.
    pub fn install_only(&mut self, cx: &mut Context<Self>) {
        self.submit(false, cx);
    }

    fn submit(&mut self, enable: bool, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.as_mut().filter(|d| !d.busy) else {
            return;
        };
        dialog.busy = true;
        dialog.error = None;
        let target = dialog.target.clone();
        let sha = dialog.consent.consent_sha256.clone();
        let commit = dialog.pin.as_ref().map(|p| p.commit.clone());
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let d = daemon.read(cx);
        let request: Pin<Box<dyn Future<Output = Result<ModInfo, DaemonError>>>> = match &target {
            Target::Install(source) => Box::pin(d.request::<mm::Install>(InstallParams {
                source: source.clone(),
                enable,
                consent_sha256: enable.then_some(sha),
                commit,
            })),
            Target::Enable(id) => Box::pin(d.request::<mm::Enable>(EnableParams {
                id: id.clone(),
                consent_sha256: sha,
            })),
        };
        cx.notify();
        self._action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let reload = match &result {
                Err(e) if e.code() == Some(MOD_CONSENT_MISMATCH) => this
                    .update(cx, |this, cx| this.load(target, cx))
                    .ok()
                    .flatten(),
                _ => None,
            };
            let reloaded = match reload {
                Some(load) => Some(load.await),
                None => None,
            };
            let _ = this.update(cx, |this, cx| {
                match (result, reloaded) {
                    (Ok(_), _) => this.dialog = None,
                    (Err(_), Some(Ok(mut fresh))) => {
                        fresh.error =
                            Some("The mod changed while you were reading. Review it again.".into());
                        this.dialog = Some(fresh);
                    }
                    (Err(e), reloaded) => {
                        let why = match reloaded {
                            Some(Err(why)) => why,
                            _ => e.to_string(),
                        };
                        if let Some(dialog) = this.dialog.as_mut() {
                            dialog.busy = false;
                            dialog.error = Some(why);
                        }
                    }
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    fn cancel_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        cx.notify();
    }

    // ---- the cards ----------------------------------------------------------------

    /// The switch: off turns it off; on turns it on straight away when the
    /// user agreed to this very manifest, and shows the dialog when not.
    pub fn toggle(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(info) = self.mods().iter().find(|m| m.id == id).cloned() else {
            return;
        };
        if is_on(info.state) {
            let Some(daemon) = self.daemon(cx) else {
                return;
            };
            let request = daemon
                .read(cx)
                .request::<mm::Disable>(IdParams { id: info.id });
            self.act(request, cx);
            return;
        }
        match info.consent.as_ref() {
            Some(consent) if consent.granted => {
                let Some(daemon) = self.daemon(cx) else {
                    return;
                };
                let request = daemon.read(cx).request::<mm::Enable>(EnableParams {
                    id: info.id,
                    consent_sha256: consent.consent_sha256.clone(),
                });
                self.act(request, cx);
            }
            Some(_) => self.review(info.id, cx),
            None => self.notice = Some(problems_text(&info)),
        }
        cx.notify();
    }

    /// **Restart** in a card's menu: `mods/restart`, which also clears
    /// `crashed` and reads the manifest again.
    pub fn restart(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<mm::Restart>(IdParams { id });
        self.act(request, cx);
        cx.notify();
    }

    /// **Remove** of the second step.
    pub fn remove(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.removing.take() else {
            return;
        };
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        if self.own.as_ref().is_some_and(|o| o.id == r.id) {
            self.own = None;
        }
        let request = daemon.read(cx).request::<mm::Remove>(RemoveParams {
            id: r.id,
            keep_data: !r.delete_data,
        });
        self.act(request, cx);
        cx.notify();
    }

    fn chip(&self, id: &str, chip: &Chip, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let tip = chip.tip.clone();
        let base = div()
            .id(SharedString::from(format!("{id}-{}", chip.key)))
            .test_support()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(6.))
            .text_size(t.metrics.text_label)
            .child(chip.label.clone());
        let base = match chip.tone {
            Tone::Write => base
                .bg(p.surface.mix(p.sand, 0.18).hsla())
                .text_color(p.sand.hsla()),
            Tone::Read => base
                .bg(p.surface_strong.hsla())
                .text_color(p.text_muted.hsla()),
            Tone::Declared => base
                .bg(p.surface_strong.hsla())
                .text_color(p.text_subtle.hsla()),
        };
        base.tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .into_any_element()
    }

    fn card(&self, m: &ModInfo, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let on = is_on(m.state);
        let name_color = if m.state == ModState::Off {
            p.text_muted.hsla()
        } else {
            p.text.hsla()
        };
        let mod_id = m.id.clone();
        let switch = switch(id("switch"), on, cx)
            .test_support()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(mod_id.clone(), cx)));
        let badge = div()
            .id(id("badge"))
            .test_support()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(6.))
            .text_size(t.metrics.text_label)
            .font_weight(FontWeight::SEMIBOLD)
            .bg(p.surface.mix(p.blue, 0.16).hsla())
            .text_color(p.blue.hsla())
            .child("PROCESS");
        // The card's actions live in this one overflow menu: Settings (a mod
        // with its own settings, #944), Check now (a git mod), Show log,
        // Restart and Remove.
        let more_open = self.more.as_deref() == Some(m.id.as_str());
        let mod_id = m.id.clone();
        let more = div()
            .relative()
            .child(
                div()
                    .id(id("more"))
                    .test_support()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(t.metrics.icon_button_sm)
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(p.text_muted.hsla())
                    .hover(|d| d.bg(p.surface.hsla()))
                    .tooltip(|_, cx| tooltip("More", cx))
                    .child("⋯")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.more = if this.more.as_deref() == Some(mod_id.as_str()) {
                            None
                        } else {
                            Some(mod_id.clone())
                        };
                        cx.notify();
                    })),
            )
            .when(more_open, |d| {
                let mod_id = m.id.clone();
                let item = |what: &str, label: &'static str| {
                    div()
                        .id(id(what))
                        .test_support()
                        .flex()
                        .items_center()
                        .h(px(26.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.text.hsla())
                        .hover(|d| d.bg(p.surface.hsla()))
                        .child(label)
                };
                let (log_id, restart_id) = (m.id.clone(), m.id.clone());
                let settings_id = m.id.clone();
                let has_settings = !m.contributions.settings.is_empty();
                // Right-aligned under the button (which is narrow), at least
                // as wide as the app's other menus.
                let card = popup::dropdown(id("more-menu"), cx)
                    .test_support()
                    .min_w(px(160.))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.more = None;
                        cx.notify();
                    }))
                    .when(has_settings, |menu| {
                        menu.child(item("settings", "Settings").on_click(cx.listener(
                            move |this, _, window, cx| this.open_settings(&settings_id, window, cx),
                        )))
                    })
                    .when(matches!(m.source, ModSource::Git(_)), |menu| {
                        let mod_id = m.id.clone();
                        menu.child(
                            div()
                                .id(id("check"))
                                .test_support()
                                .flex()
                                .items_center()
                                .h(px(26.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_size(t.metrics.text_sm)
                                .text_color(p.text.hsla())
                                .hover(|d| d.bg(p.surface.hsla()))
                                .child("Check now")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.more = None;
                                    this.check_now(mod_id.clone(), cx);
                                })),
                        )
                    })
                    .children(self.rollback_item(m, cx))
                    .child(item("show-log", "Show log").on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.more = None;
                            cx.notify();
                            let id = log_id.clone();
                            window.defer(cx, move |window, cx| {
                                crate::mods::actions::open_log(&id, window, cx)
                            });
                        },
                    )))
                    .child(item("restart", "Restart").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.more = None;
                            this.restart(restart_id.clone(), cx);
                        },
                    )))
                    .child(
                        div()
                            .id(id("remove"))
                            .test_support()
                            .flex()
                            .items_center()
                            .h(px(26.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_size(t.metrics.text_sm)
                            .text_color(p.rose.hsla())
                            .hover(|d| d.bg(p.surface.hsla()))
                            .child("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.more = None;
                                this.removing = Some(Removing {
                                    id: mod_id.clone(),
                                    delete_data: false,
                                });
                                cx.notify();
                            })),
                    );
                d.child(
                    deferred(div().absolute().top_full().right_0().mt(px(4.)).child(card))
                        .with_priority(4),
                )
            });
        let chips = m.consent.as_ref().map(chips).unwrap_or_default();
        // One chip with the count; sand when the mod can change something, so
        // the risky ones still stand out. Every permission is in its tooltip.
        let chip = (!chips.is_empty()).then(|| {
            let risky = chips.iter().any(|c| c.tone == Tone::Write);
            let tip = permissions_tip(&chips);
            let base = div()
                .id(id("chips"))
                .test_support()
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(6.))
                .whitespace_nowrap()
                .text_size(t.metrics.text_label)
                .child(permissions_label(&chips));
            let base = if risky {
                base.bg(p.surface.mix(p.sand, 0.18).hsla())
                    .text_color(p.sand.hsla())
            } else {
                base.bg(p.surface_strong.hsla())
                    .text_color(p.text_muted.hsla())
            };
            base.tooltip(move |_, cx| tooltip(tip.clone(), cx))
        });
        // The description and the source line are the name's tooltip.
        let name_tip = name_tip(m);
        let title = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(t.metrics.row_height)
            .child(
                div()
                    .id(id("name"))
                    .test_support()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(name_color)
                    .tooltip(move |_, cx| tooltip(name_tip.clone(), cx))
                    .child(m.name.clone()),
            )
            .child(badge)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .id(id("version"))
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(m.version.clone()),
            )
            .children(chip)
            .child(switch)
            .child(more);
        let upstream_row = self.upstream_row(m, cx);
        let state_row = self.state_row(m, cx);
        let needs_setup = self.needs_setup_row(m, cx);
        let own = self.own_settings_view(m, cx);
        let problems: Vec<AnyElement> = m
            .problems
            .iter()
            .map(|pr| {
                let text = if pr.field.is_empty() {
                    pr.message.clone()
                } else {
                    format!("{}: {}", pr.field, pr.message)
                };
                match pr.severity {
                    ProblemSeverity::Error => warn(cx).child(text).into_any_element(),
                    ProblemSeverity::Warning => div()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.sand.hsla())
                        .child(text)
                        .into_any_element(),
                }
            })
            .collect();
        let confirm = self
            .removing
            .as_ref()
            .filter(|r| r.id == m.id)
            .map(|r| self.remove_confirm(m, r, cx));
        let anchor = self
            .revealed
            .as_ref()
            .filter(|(revealed, _)| *revealed == m.id)
            .map(|(_, anchor)| anchor.clone());
        div()
            .id(id("card"))
            .test_support()
            .anchor_scroll(anchor)
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(t.metrics.row_pad_x)
            .py(px(4.))
            .border_b_1()
            .border_color(p.border.hsla())
            .child(title)
            .children(upstream_row)
            .children(state_row)
            .when(!problems.is_empty(), |d| {
                d.child(
                    div()
                        .id(id("problems"))
                        .test_support()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(problems),
                )
            })
            .when(m.secrets_withheld, |d| {
                // An agent started it (#1019): quiet, with the way out.
                d.child(
                    div()
                        .id(id("withheld"))
                        .test_support()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.text_muted.hsla())
                        .child(WITHHELD),
                )
            })
            .children(needs_setup)
            .children(own)
            .children(confirm)
            .into_any_element()
    }

    /// The warning, and the way to see what changed upstream: **Review
    /// changes** opens the host's compare page; for a host Coqo can't link
    /// to, the range and a copy button.
    fn upstream_row(&self, m: &ModInfo, cx: &Context<Self>) -> Option<AnyElement> {
        let up = m.upstream.as_ref()?;
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let warning = up.warning.clone().map(|text| {
            div()
                .id(id("upstream-warning"))
                .test_support()
                .text_size(t.metrics.text_xs)
                .text_color(p.sand.hsla())
                .child(text)
        });
        let review = match (&up.compare_url, &up.range) {
            (Some(url), _) => {
                let url = url.clone();
                Some(
                    button(id("changes"), "Review changes", false, cx)
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .into_any_element(),
                )
            }
            (None, Some(range)) => {
                let (shown, copied) = (range.clone(), range.clone());
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .id(id("range"))
                                .test_support()
                                .text_size(t.metrics.text_xs)
                                .text_color(p.text_muted.hsla())
                                .child(shown),
                        )
                        .child(button(id("copy-range"), "Copy", false, cx).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                            },
                        ))
                        .into_any_element(),
                )
            }
            (None, None) => None,
        };
        let update = self.update_button(m, cx);
        if warning.is_none() && review.is_none() && update.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .children(warning)
                .children(review)
                .children(update)
                .into_any_element(),
        )
    }

    /// **Check now**: look at upstream for one mod; the list shows the
    /// finding.
    pub fn check_now(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<mm::CheckUpdates>(mm::CheckUpdatesParams { id: Some(id) });
        self.act(request, cx);
        cx.notify();
    }

    /// The state of a mod that is neither running nor off.
    fn state_row(&self, m: &ModInfo, cx: &Context<Self>) -> Option<AnyElement> {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let reason = |fallback: &str| m.message.clone().unwrap_or_else(|| fallback.to_owned());
        let line = |text: String, color| {
            let full = text.clone();
            div()
                .id(id("state"))
                .test_support()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(t.metrics.text_sm)
                .text_color(color)
                .tooltip(move |_, cx| tooltip(full.clone(), cx))
                .child(text)
        };
        let row = div().flex().items_center().gap(px(8.));
        Some(match m.state {
            ModState::Off | ModState::Running => return None,
            ModState::Starting => row
                .child(spinner(id("spinner"), px(14.), p.sand.hsla()))
                .child(line("Starting…".into(), p.text_muted.hsla()))
                .into_any_element(),
            ModState::Stopped => row
                .child(line("Stopped".into(), p.text_muted.hsla()))
                .into_any_element(),
            ModState::Crashed => row
                .child(icon(Icon::CircleAlert, px(14.), p.rose.hsla()))
                .child(line(
                    format!("Crashed: {}", reason("no reason given")),
                    p.rose.hsla(),
                ))
                .into_any_element(),
            ModState::Failed => row
                .child(icon(Icon::CircleAlert, px(14.), p.rose.hsla()))
                .child(line(
                    format!("Can't start: {}", reason("see the problems")),
                    p.rose.hsla(),
                ))
                .into_any_element(),
            ModState::NeedsConsent => {
                let mod_id = m.id.clone();
                let has_consent = m.consent.is_some();
                row.child(line(
                    reason("What it runs or may do changed since you agreed."),
                    p.sand.hsla(),
                ))
                .when(has_consent, |d| {
                    d.child(button(id("review"), "Review", true, cx).on_click(
                        cx.listener(move |this, _, _, cx| this.review(mod_id.clone(), cx)),
                    ))
                })
                .into_any_element()
            }
        })
    }

    fn remove_confirm(&self, m: &ModInfo, r: &Removing, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let delete = r.delete_data;
        div()
            .id(id("remove-confirm"))
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(9.))
            .bg(p.surface.hsla())
            .text_size(t.metrics.text_sm)
            .child(div().flex_1().child(format!("Remove {}?", m.name)))
            .child(
                div()
                    .id(id("remove-data"))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_color(p.text_muted.hsla())
                    .child(
                        div()
                            .size(px(14.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(p.border_strong.hsla())
                            .when(delete, |d| d.bg(p.sage.hsla()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(delete, |d| {
                                d.child(icon(Icon::Check, px(10.), p.ground.hsla()))
                            }),
                    )
                    .child("Also delete its data")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(r) = this.removing.as_mut() {
                            r.delete_data = !r.delete_data;
                        }
                        cx.notify();
                    })),
            )
            .child(
                button(id("remove-go"), "Remove", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
            )
            .child(
                button(id("remove-cancel"), "Cancel", false, cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.removing = None;
                        cx.notify();
                    },
                )),
            )
            .into_any_element()
    }

    fn header(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let menu = self.menu;
        let check_updates = get(cx)
            .value(MODS_CHECK_FOR_UPDATES, None)
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("mods-title")
                            .flex_1()
                            .min_w(px(80.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .tooltip(|_, cx| {
                                tooltip(
                                    "Mods add tabs, panes and tools to Coqo. They run as programs on your machine, so each one asks before it starts.",
                                    cx,
                                )
                            })
                            .child("Mods"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.))
                            .mr(px(8.))
                    .child(
                        div()
                            .id("mod-check-updates-label")
                            .text_size(t.metrics.text_sm)
                            .child("Check for mod updates")
                            .tooltip(|_, cx| {
                                tooltip(
                                    "Look for new commits of installed mods once a day. \
                                     Coqo never updates a mod by itself.",
                                    cx,
                                )
                            }),
                    )
                    .child(
                        switch("mod-check-updates".into(), check_updates, cx)
                            .test_support()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                set(
                                    cx,
                                    MODS_CHECK_FOR_UPDATES,
                                    Some(serde_json::Value::Bool(!check_updates)),
                                    None,
                                )
                            })),
                    ),
            )
                    .child(
                        div().mr(px(8.)).child(
                            button("mod-browse-open", "Browse", false, cx).on_click(
                                cx.listener(|this, _, window, cx| this.toggle_browse(window, cx)),
                            ),
                        ),
                    )
                    .child(
                        div()
                            .relative()
                            .child(
                                button("mod-install", "Install mod", true, cx).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.menu = !this.menu;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .when(menu, |d| {
                                d.child(popup::below(
                                    popup::dropdown("mod-install-menu", cx)
                                        .test_support()
                                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                            this.menu = false;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .id("mod-install-git")
                                                .test_support()
                                                .flex()
                                                .items_center()
                                                .h(px(26.))
                                                .px(px(8.))
                                                .rounded(px(6.))
                                                .cursor_pointer()
                                                .text_size(t.metrics.text_sm)
                                                .hover(|d| d.bg(p.surface.hsla()))
                                                .child("From a git repository…")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.open_git(window, cx)
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id("mod-install-local")
                                                .test_support()
                                                .flex()
                                                .items_center()
                                                .h(px(26.))
                                                .px(px(8.))
                                                .rounded(px(6.))
                                                .cursor_pointer()
                                                .text_size(t.metrics.text_sm)
                                                .hover(|d| d.bg(p.surface.hsla()))
                                                .child("From a local folder (development)…")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.choose_folder(cx)
                                                })),
                                        ),
                                ))
                            }),
                    ),
            )
            .into_any_element()
    }

    // ---- the consent dialog -------------------------------------------------------

    fn dialog_view(&self, d: &Dialog, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let chips = chips(&d.consent);
        let git_install = matches!(&d.target, Target::Install(ModSource::Git(_)));
        let of = |tone: Tone| {
            chips
                .iter()
                .filter(move |c| c.tone == tone)
                .cloned()
                .collect::<Vec<_>>()
        };
        let (writes, reads, declared) = (of(Tone::Write), of(Tone::Read), of(Tone::Declared));
        let heading = |text: &'static str| section_label(text, cx).px_0().mt(px(4.));
        let chip_row = |id: &'static str, list: &[Chip]| {
            div()
                .id(id)
                .test_support()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(list.iter().map(|c| self.chip("mod-consent-chip", c, cx)))
        };
        let meta = format!(
            "{} · {}{}",
            d.id,
            if d.version.is_empty() {
                "no version"
            } else {
                &d.version
            },
            ""
        );
        let c = &d.contributions;
        let mut adds: Vec<(String, String)> = Vec::new();
        let titles = |items: Vec<&str>| items.join(", ");
        if !c.tabs.is_empty() {
            adds.push((
                "Tabs".into(),
                titles(c.tabs.iter().map(|x| x.title.as_str()).collect()),
            ));
        }
        if !c.panes.is_empty() {
            adds.push((
                "Side menu panes".into(),
                titles(c.panes.iter().map(|x| x.title.as_str()).collect()),
            ));
        }
        if !c.commands.is_empty() {
            adds.push((
                "Commands".into(),
                titles(c.commands.iter().map(|x| x.title.as_str()).collect()),
            ));
        }
        if !c.status_items.is_empty() {
            adds.push(("Status items".into(), format!("{}", c.status_items.len())));
        }
        let line = |id: SharedString, label: String, text: String| {
            let full = text.clone();
            div()
                .id(id)
                .test_support()
                .flex()
                .gap(px(8.))
                .text_size(t.metrics.text_sm)
                .child(
                    div()
                        .flex_none()
                        .w(px(110.))
                        .text_color(p.text_muted.hsla())
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .id("mod-consent-text")
                        .truncate()
                        .tooltip(move |_, cx| tooltip(full.clone(), cx))
                        .child(text),
                )
        };
        let card = popup::popup("mod-consent-card", cx)
            .test_support()
            .w(px(560.))
            .max_w(relative_full())
            .gap(px(6.))
            .px(px(16.))
            .py(px(14.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if git_install {
                        format!("Install {}?", d.name)
                    } else {
                        format!("Turn on {}?", d.name)
                    }),
            )
            .when_some(d.pin.as_ref().filter(|_| git_install), |card, pin| {
                card.child(
                    div()
                        .id("mod-consent-commit")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_h(t.metrics.field_height)
                        .px(px(8.))
                        .rounded(t.metrics.radius_field)
                        .bg(p.ground.hsla())
                        .text_size(t.metrics.text_sm)
                        .child(
                            div()
                                .flex_none()
                                .text_color(p.text_muted.hsla())
                                .child("Commit"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .child(commit_line(pin)),
                        )
                        .tooltip({
                            let full = format!(
                                "{}\n{}",
                                pin.commit,
                                pin.subject.clone().unwrap_or_default()
                            );
                            move |_, cx| tooltip(full.clone(), cx)
                        }),
                )
            })
            .child(
                div()
                    .id("mod-consent-meta")
                    .test_support()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(meta),
            )
            .child(
                div()
                    .id("mod-consent-source")
                    .test_support()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(source_line(&d.source, d.pin.as_ref(), None)),
            )
            .when_some(d.kept_data.as_ref().map(kept_line), |card, (same, text)| {
                let line = if same {
                    div()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.text_muted.hsla())
                } else {
                    warn(cx)
                };
                card.child(line.id("mod-consent-kept").test_support().child(text))
            })
            .child(heading("It runs"))
            .child(
                div()
                    .id("mod-consent-run")
                    .test_support()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(t.metrics.radius_field)
                    .bg(p.ground.hsla())
                    .font_family(t.metrics.font_mono.clone())
                    .text_size(t.metrics.text_sm)
                    .child(run_line(&d.consent.run)),
            )
            .child(
                div()
                    .id("mod-consent-folder")
                    .test_support()
                    .truncate()
                    .text_size(t.metrics.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(format!("in {}", tilde(&d.consent.folder))),
            )
            .child(
                div()
                    .id("mod-consent-warning")
                    .test_support()
                    .text_size(t.metrics.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child("Runs as you. It can read and change your files and use the network like any program you start. Coqo only limits what it asks Coqo for."),
            )
            .when(!writes.is_empty(), |card| {
                card.child(heading("It can change"))
                    .child(chip_row("mod-consent-write", &writes))
                    .children(writes.iter().map(|c| {
                        div()
                            .text_size(t.metrics.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(format!("{}: {}", c.label, c.tip))
                    }))
            })
            .child(heading("It can read"))
            .child(if reads.is_empty() {
                div()
                    .id("mod-consent-read")
                    .test_support()
                    .text_size(t.metrics.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child("Nothing from Coqo.")
            } else {
                chip_row("mod-consent-read", &reads)
            })
            .when(!declared.is_empty(), |card| {
                card.child(heading("It says it uses"))
                    .child(chip_row("mod-consent-declared", &declared))
            })
            .when(!c.settings.is_empty(), |card| {
                card.child(heading("It asks you for")).child(
                    div()
                        .id("mod-consent-settings")
                        .test_support()
                        .text_size(t.metrics.text_sm)
                        .child(own_settings::asks_for(&c.settings)),
                )
            })
            .when(!adds.is_empty() || !d.consent.tools.is_empty(), |card| {
                card.child(heading("It adds"))
            })
            .children(adds.into_iter().map(|(label, text)| {
                line(
                    SharedString::from(format!("mod-consent-adds-{label}")),
                    label,
                    text,
                )
            }))
            .children(d.consent.tools.iter().map(|tool| {
                line(
                    SharedString::from(format!("mod-consent-tool-{}", tool.name)),
                    "Tool for agents".into(),
                    format!("{}: {}", tool.name, tool.description),
                )
            }))
            .when_some(d.error.clone(), |card, e| {
                card.child(warn(cx).id("mod-consent-error").test_support().child(e))
            })
            .child(
                div()
                    .mt(px(6.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("mod-consent-cancel", "Cancel", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_dialog(cx))),
                    )
                    .when(git_install, |row| {
                        row.child(
                            button("mod-consent-install", "Install", false, cx)
                                .on_click(cx.listener(|this, _, _, cx| this.install_only(cx))),
                        )
                    })
                    .child(
                        button(
                            "mod-consent-turn-on",
                            if git_install {
                                "Install and turn on"
                            } else {
                                "Turn on"
                            },
                            true,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.turn_on(cx))),
                    ),
            );
        div()
            .id("mod-consent")
            .test_support()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .bg(hsla(0., 0., 0., 0.45))
            .child(card)
            .into_any_element()
    }
}

impl ModsPage {
    /// The git install dialog: the repository, an optional ref and folder,
    /// and **Check**.
    fn git_view(&self, form: &GitForm, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let field = |id: &'static str, label: &'static str, input: &Entity<PromptInput>| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flex_1()
                .min_w(px(0.))
                .child(
                    div()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.text_muted.hsla())
                        .child(label),
                )
                .child(
                    field_frame(cx)
                        .id(id)
                        .test_support()
                        .w_full()
                        .child(input.clone()),
                )
        };
        let card = popup::popup("mod-git-card", cx)
            .test_support()
            .w(px(560.))
            .max_w(relative_full())
            .gap(px(8.))
            .px(px(16.))
            .py(px(14.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Install from a git repository"),
            )
            .child(
                div()
                    .text_size(t.metrics.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child("Coqo fetches it with your git and pins one commit. You see what it runs before anything is installed."),
            )
            .child(field("mod-git-source", "Repository", &self.git_source))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(field("mod-git-ref", "Branch, tag or commit", &self.git_ref))
                    .child(field("mod-git-folder", "Folder", &self.git_folder)),
            )
            .when_some(form.error.clone(), |card, e| {
                card.child(warn(cx).id("mod-git-error").test_support().child(e))
            })
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .when(form.checking, |row| {
                        row.child(
                            div()
                                .id("mod-git-checking")
                                .test_support()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(t.metrics.text_sm)
                                .text_color(p.text_muted.hsla())
                                .child(spinner("mod-git-spinner", px(14.), p.sand.hsla()))
                                .child("Fetching…"),
                        )
                    })
                    .child(
                        button("mod-git-cancel", "Cancel", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.close_git(cx))),
                    )
                    .child(
                        button("mod-git-check", "Check", true, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.check_git(cx))),
                    ),
            );
        div()
            .id("mod-git")
            .test_support()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .bg(hsla(0., 0., 0., 0.45))
            .child(card)
            .into_any_element()
    }
}

fn relative_full() -> coqo_ui::gpui::Length {
    coqo_ui::gpui::relative(1.).into()
}

/// The card's line while an agent-started process runs without the
/// mod's secrets (#1019).
pub const WITHHELD: &str = "Started by an agent: secrets withheld. Restart to use them.";

/// What the consent dialog says of the data a removed mod with the same id
/// left (#1018): whether it is kept, and the line.
pub fn kept_line(kept: &ModKeptData) -> (bool, String) {
    if kept.same {
        (true, "It keeps its settings and data from before.".into())
    } else {
        let from = kept
            .from
            .as_deref()
            .map_or_else(|| "an earlier install".to_owned(), tilde);
        (
            false,
            format!(
                "Data left by {from} under this id will be deleted: its settings, keychain entries and files."
            ),
        )
    }
}

/// The dialog for a plan, or why it can't be installed.
fn plan_dialog(plan: ModPlan) -> Result<Dialog, String> {
    if plan.installed {
        return Err(format!(
            "{} is installed already.",
            plan.name.clone().or(plan.id.clone()).unwrap_or_default()
        ));
    }
    let errors: Vec<String> = plan
        .problems
        .iter()
        .filter(|p| p.severity == ProblemSeverity::Error)
        .map(|p| {
            if p.field.is_empty() {
                p.message.clone()
            } else {
                format!("{}: {}", p.field, p.message)
            }
        })
        .collect();
    let what = match (&plan.source, &plan.pin) {
        (ModSource::Git(_), Some(pin)) => format!("The commit {}", short_commit(&pin.commit)),
        (ModSource::Git(_), None) => "This repository".to_owned(),
        (ModSource::Local(_), _) => "This folder".to_owned(),
    };
    Dialog::for_plan(&plan)
        .ok_or_else(|| format!("{what} isn't a mod Coqo can load. {}", errors.join(" ")))
}

/// The manifest's errors of a mod, as one line.
fn problems_text(info: &ModInfo) -> String {
    let errors: Vec<_> = info
        .problems
        .iter()
        .filter(|p| p.severity == ProblemSeverity::Error)
        .map(|p| p.message.as_str())
        .collect();
    if errors.is_empty() {
        format!("{} can't be turned on.", info.name)
    } else {
        format!("{} can't be turned on: {}", info.name, errors.join(" "))
    }
}

impl ModsPage {
    #[cfg(test)]
    /// The mod whose card was asked for last, if its card was shown.
    pub fn revealed(&self) -> Option<&str> {
        self.revealed.as_ref().map(|(id, _)| id.as_str())
    }

    /// Scroll to the card a mod asked for, once it is listed.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let listed: Vec<String> = self.mods().iter().map(|m| m.id.clone()).collect();
        let Some(id) = crate::mods::take_reveal(|id| listed.iter().any(|m| m == id), cx) else {
            return;
        };
        let anchor = ScrollAnchor::for_handle(self.scroll.clone());
        anchor.scroll_to(window, cx);
        // A mod with settings of its own opens them (#944).
        let has_settings = self
            .mods()
            .iter()
            .any(|m| m.id == id && !m.contributions.settings.is_empty());
        if has_settings {
            self.open_settings(&id, window, cx);
        }
        self.revealed = Some((id, anchor));
    }
}

impl Render for ModsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal(window, cx);
        self.sync_own_inputs(window, cx);
        let t = cx.tokens();
        let p = &t.palette;
        let cards: Vec<AnyElement> = self.mods().iter().map(|m| self.card(m, cx)).collect();
        let empty = !self.list.loading()
            && cards.is_empty()
            && self
                .list
                .value
                .as_ref()
                .is_some_and(|l| l.lock_problem.is_none());
        let lock = self
            .list
            .value
            .as_ref()
            .and_then(|l| l.lock_problem.clone());
        let browsing = self.browse.is_some();
        let browse_view = self.browse.as_ref().map(|b| self.browse_view(b, cx));
        let dialog = self.dialog.as_ref().map(|d| self.dialog_view(d, cx));
        let git = self.git.as_ref().map(|f| self.git_view(f, cx));
        let update = self.update.as_ref().map(|d| self.update_view(d, cx));
        div()
            .id("settings-mods")
            .test_support()
            .relative()
            .size_full()
            .child(
                panel(p.panel, cx)
                    .id("settings-mods-scroll")
                    .track_scroll(&self.scroll)
                    .size_full()
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(8.))
                    .overflow_y_scroll()
                    .child(self.header(cx))
                    .when_some(self.list.error.clone(), |d, error| {
                        d.child(
                            page_warn(cx)
                                .id("mod-page-error")
                                .test_support()
                                .child(error),
                        )
                    })
                    .when_some(lock, |d, problem| {
                        d.child(
                            page_warn(cx)
                                .id("mod-lock-problem")
                                .test_support()
                                .child(format!("The list of mods can't be read: {problem}")),
                        )
                    })
                    .when_some(self.notice.clone(), |d, notice| {
                        d.child(page_warn(cx).id("mod-notice").test_support().child(notice))
                    })
                    .children(browse_view)
                    .when(self.list.loading() && !browsing, |d| {
                        d.child(div().text_color(p.text_muted.hsla()).child("Loading…"))
                    })
                    .when(empty && !browsing, |d| {
                        d.child(
                            div()
                                .id("mod-empty")
                                .test_support()
                                .text_color(p.text_muted.hsla())
                                .child("No mods installed."),
                        )
                    })
                    .when(!browsing, |d| {
                        d.child(div().flex().flex_col().children(cards))
                    }),
            )
            .children(git)
            .children(dialog)
            .children(update)
    }
}

#[path = "mods_browse.rs"]
mod browse;

#[path = "mods_settings.rs"]
pub mod own_settings;
#[path = "mods_update.rs"]
pub mod update;

#[cfg(test)]
#[path = "mods_tests.rs"]
mod tests;
