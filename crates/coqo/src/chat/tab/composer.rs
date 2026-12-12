// SPDX-License-Identifier: Apache-2.0

//! The chat composer (board 1): the prompt field, its completions and the
//! footer row of chips.
//!
//! - **@-mentions:** `@` opens a popover of fuzzy file matches from the
//!   session's workspace (walked with `fs/list`, at most [`MAX_FILES`]).
//!   Picking one inserts an atomic chip. On send each chip becomes an ACP
//!   `resource_link`, or an embedded `resource` with the file's text when the
//!   provider supports `embeddedContext` and the file is at most
//!   [`EMBED_LIMIT`] bytes.
//! - **Slash commands:** `/` at the start opens the session's
//!   `available_commands` (the agent's commands and the user's own skills).
//!   Tab or Enter completes `/name `; it is sent as text, as ACP expects.
//! - **Provider, model, session:** until the first prompt the provider
//!   chip is a dropdown, and picking another provider replaces the chat's
//!   empty session with a new one on that provider, in the same tab. After
//!   the first prompt it is a label: start a new chat to use another
//!   provider. The **model chip** ("Opus · Medium") opens one menu with a
//!   section per select config option the session advertises
//!   (`sessions/setConfigOption`). The **session button** opens the boolean
//!   options as switches (they stay open), the mode as a radio group
//!   (`sessions/setMode`, or the `mode` option) and the skeleton mode. Both
//!   menus are built from what the session advertises, nothing else.
//! - **Keys:** while a popover is open, Up and Down choose, Enter and Tab
//!   accept and Esc closes it. Up in an empty composer takes the last
//!   queued message back to edit ([`super::queue`]), or else recalls the
//!   last prompt; Up and Down then step through the earlier ones.

use coqo_ui::fuzzy::fuzzy;
use coqo_ui::popup::popup;
use std::{
    collections::{HashSet, VecDeque},
    ops::Range,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    agents::{
        AgentState, AvailableCommand, Close, ConfigOptionKind, ConfigValue, ContentBlock, Create,
        CreateSessionParams, Prompt, PromptParams, ProviderAction, ProviderActionRun, ProviderInfo,
        Reopen, Retry, RunAction, RunActionParams, SessionConfigOption, SessionInfo, SessionParams,
        SetConfigOption, SetConfigOptionParams, SetMode, SetModeParams, SetSkeletonMode,
        SetSkeletonModeParams, SetWalkthroughMode, SetWalkthroughModeParams, config_category,
    },
    codes as app_codes,
    fs::{self, EntryKind, PathParams, ReadParams},
    skeletons::SkeletonMode,
    walkthroughs::WalkthroughMode,
    workspace::{RootId, WorkspaceId, WorkspaceInfo},
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        Animation, AnimationExt as _, AnyElement, App, Context, Focusable as _, FontWeight,
        HighlightStyle, Hsla, InteractiveElement as _, IntoElement, MouseButton,
        ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _,
        Styled as _, StyledText, Window, canvas, deferred, div, prelude::FluentBuilder as _,
        pulsating_between, px, relative,
    },
    input::{Mention, MentionSpan, PromptKey},
    widgets::{
        ButtonKind, Icon, TestSupportExt as _, button_frame, icon, menu_item, primary_text,
        section_label, small_button, spinner, tooltip,
    },
};
use futures_util::future::join_all;

use super::{
    ChatTab, Setup, Transcript, billing_label, context_fill, context_tip, cost_label,
    queue::Queued, signed_out, usage_label,
};
use crate::{
    chat::{
        RunInTerminal, SessionSwitched, StartFromChat, diff::file_name, list::ChatList,
        sign_in_help, transcript::Entry,
    },
    daemon::Daemon,
    files::glyph,
    workspace::{KnownWorkspaces, Workspaces},
};

/// At most this many files are indexed for @-mentions.
pub const MAX_FILES: usize = 20_000;
/// Mentioned files up to this size are embedded when the provider can take
/// embedded context.
pub const EMBED_LIMIT: u64 = 64 * 1024;

/// Where a message that wasn't sent goes back to.
#[derive(Clone, Copy)]
pub enum GiveBack {
    /// The composer it was sent from, in this window.
    Composer(coqo_ui::gpui::AnyWindowHandle),
    /// The front of the queue it came from.
    Queue,
}

/// Rows a completion popover shows at once.
const VISIBLE: usize = 8;
/// Matches kept per query.
const MAX_MATCHES: usize = 50;
/// The file index is rebuilt when a popover opens after this long.
const INDEX_TTL: Duration = Duration::from_secs(30);
/// `fs/list` requests in flight while indexing.
const PARALLEL_LISTS: usize = 16;

// ---- state -----------------------------------------------------------------------

/// A file of the workspace, for @-mentions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedFile {
    workspace: WorkspaceId,
    root: RootId,
    root_path: String,
    /// Relative to the root.
    path: String,
    /// What the popover and the chip show: the path, prefixed with the
    /// root's name when the workspace has several roots.
    display: String,
    size: u64,
}

impl IndexedFile {
    fn abs(&self) -> String {
        format!("{}/{}", self.root_path.trim_end_matches('/'), self.path)
    }
}

/// The workspace's files, walked once per [`INDEX_TTL`].
#[derive(Debug, Default)]
pub struct FileIndex {
    workspace: Option<WorkspaceId>,
    files: Vec<IndexedFile>,
    loading: bool,
    built: Option<Instant>,
    truncated: bool,
}

/// A fuzzy file match: the file and the matched byte offsets in its
/// `display`.
#[derive(Clone, Debug)]
pub struct FileMatch {
    file: IndexedFile,
    positions: Vec<usize>,
}

/// What the composer's popover shows.
#[derive(Clone, Debug)]
pub enum Popover {
    /// Files for the `@query` at `range`.
    Mention {
        range: Range<usize>,
        matches: Vec<FileMatch>,
        selected: usize,
    },
    /// Commands for the `/query` at `range` (the first word).
    Command {
        range: Range<usize>,
        matches: Vec<AvailableCommand>,
        selected: usize,
    },
    /// The provider dropdown.
    Provider { selected: usize },
    /// The model menu: a row per select option the session advertises
    /// (model, effort, …), each opening a submenu of its values. `sub` is
    /// the highlighted value while the submenu of row `selected` is open.
    Model { selected: usize, sub: Option<usize> },
    /// The session menu: toggles, and the mode and the skeleton mode as
    /// submenus.
    Session { selected: usize, sub: Option<usize> },
}

impl Popover {
    fn selected(&self) -> usize {
        match self {
            Self::Mention { selected, .. }
            | Self::Command { selected, .. }
            | Self::Provider { selected }
            | Self::Model { selected, .. }
            | Self::Session { selected, .. } => *selected,
        }
    }

    /// Whether this is the model or session menu, the ones with submenus.
    fn has_items(&self) -> bool {
        matches!(self, Self::Model { .. } | Self::Session { .. })
    }

    /// The highlighted value of the open submenu, if one is open.
    fn sub(&self) -> Option<usize> {
        match self {
            Self::Model { sub, .. } | Self::Session { sub, .. } => *sub,
            _ => None,
        }
    }

    fn set_sub(&mut self, ix: Option<usize>) {
        if let Self::Model { sub, .. } | Self::Session { sub, .. } = self {
            *sub = ix;
        }
    }

    fn set_selected(&mut self, ix: usize) {
        match self {
            Self::Mention { selected, .. }
            | Self::Command { selected, .. }
            | Self::Provider { selected }
            | Self::Model { selected, .. }
            | Self::Session { selected, .. } => *selected = ix,
        }
    }

    fn is_menu(&self) -> bool {
        matches!(
            self,
            Self::Provider { .. } | Self::Model { .. } | Self::Session { .. }
        )
    }

    /// Whether `self` and `other` are the same dropdown.
    fn same_menu(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Provider { .. }, Self::Provider { .. })
                | (Self::Model { .. }, Self::Model { .. })
                | (Self::Session { .. }, Self::Session { .. })
        )
    }
}

/// What a row of the model or session menu does when picked.
#[derive(Clone, Debug, PartialEq)]
enum RowKind {
    /// Set the select config option `config` to `value`.
    Value { config: String, value: String },
    /// Flip the boolean config option `config`, currently `on`.
    Toggle { config: String, on: bool },
    /// Switch the session mode (`sessions/setMode`).
    Mode(String),
    /// Choose the chat's skeleton mode.
    Skeleton(SkeletonMode),
    /// Choose the chat's walkthrough mode.
    Walkthrough(WalkthroughMode),
}

/// One row of the model or session menu: a value of an option, or a toggle.
#[derive(Clone, Debug)]
struct MenuRow {
    kind: RowKind,
    /// The option it belongs to (its config id, `mode`, `skeleton`,
    /// `walkthrough`), or the toggle's config id.
    key: String,
    /// The option's name ("Model", "Effort"), or the toggle's name.
    title: String,
    /// The heading above the first value of a group, in the submenu.
    section: String,
    name: String,
    detail: Option<String>,
    /// Checked (a single choice) or switched on (a toggle).
    current: bool,
}

/// A row of the model or session menu itself.
#[derive(Clone, Debug)]
enum MenuItem {
    /// A switch.
    Toggle(MenuRow),
    /// An option, with its values in a submenu beside the row.
    Submenu {
        key: String,
        title: String,
        /// The current value's name.
        value: String,
        rows: Vec<MenuRow>,
    },
}

/// How wide a submenu is.
const SUBMENU_W: f32 = 260.;

/// Which side of the menu a submenu opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Right,
    Left,
}

/// The side a submenu of width `sub_w` opens on, for a menu spanning
/// `left..right` in a window `window_w` wide: right, unless it doesn't fit
/// there and fits better on the left.
fn submenu_side(left: f32, right: f32, window_w: f32, sub_w: f32) -> Side {
    if right + sub_w <= window_w || window_w - right >= left {
        Side::Right
    } else {
        Side::Left
    }
}

/// What an effort option's `default` entry means (#1147), for an agent
/// that doesn't say: no effort is set for the chat, so the agent uses its
/// own setting, else the model's default.
fn effort_default_detail(option: &SessionConfigOption, value: &str) -> Option<String> {
    (option.is(config_category::THOUGHT_LEVEL) && value == "default")
        .then(|| "The agent's own setting, else the model's default".into())
}

/// How many section headings sit above row `ix` (inclusive) in `rows`:
/// the ones the submenu draws, a group's first row where the group has a
/// name of its own (`section` differs from `title`).
fn labels_through(rows: &[MenuRow], ix: usize) -> usize {
    let mut last = None;
    rows.iter()
        .take(ix + 1)
        .filter(|r| {
            let heading = r.section != r.title && last != Some(&r.section);
            last = Some(&r.section);
            heading
        })
        .count()
}

/// The composer's corner radius.
pub(super) const COMPOSER_RADIUS: f32 = 14.;

/// The skeleton modes the chip offers, with what each does.
const SKELETON_MODES: [(SkeletonMode, &str, &str); 3] = [
    (
        SkeletonMode::Always,
        "Always",
        "Every code change starts with a skeleton. Edits wait until you approve it.",
    ),
    (
        SkeletonMode::Auto,
        "Auto",
        "The agent proposes one when the change spans files, adds public symbols or holds \
         several decisions.",
    ),
    (
        SkeletonMode::Never,
        "Never",
        "The skeleton tool isn't offered in this chat.",
    ),
];

/// The walkthrough modes the session menu offers, with what each does.
const WALKTHROUGH_MODES: [(WalkthroughMode, &str, &str); 3] = [
    (
        WalkthroughMode::Always,
        "Always",
        "Every change gets a walkthrough. An agent that ends a turn without one is asked \
         for it.",
    ),
    (
        WalkthroughMode::Auto,
        "Auto",
        "The agent publishes one when it finishes a change.",
    ),
    (
        WalkthroughMode::Never,
        "Never",
        "The walkthrough tool isn't offered in this chat.",
    ),
];

/// Where a mentioned file lives, for embedding its contents.
#[derive(Clone, Debug)]
pub struct Target {
    workspace: WorkspaceId,
    root: RootId,
    path: String,
    size: u64,
}

/// A mention ready to send: embedded `text`, or a link.
#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    pub uri: String,
    pub name: String,
    pub size: Option<u64>,
    pub text: Option<String>,
}

// ---- pure helpers ----------------------------------------------------------------

/// The `@query` the cursor is in: its byte range (from the `@` to the
/// cursor) and the query. The `@` starts a word and isn't part of a chip.
pub fn mention_trigger(
    text: &str,
    cursor: usize,
    mentions: &[MentionSpan],
) -> Option<(Range<usize>, String)> {
    let before = text.get(..cursor)?;
    let at = before.rfind('@')?;
    let query = &before[at + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    if !before[..at].is_empty() && !before[..at].ends_with(|c: char| c.is_whitespace() || c == '(')
    {
        return None;
    }
    if mentions
        .iter()
        .any(|m| m.range.start <= at && at < m.range.end)
    {
        return None;
    }
    Some((at..cursor, query.to_owned()))
}

/// The `/query` the cursor is in, if the text starts with `/` and the cursor
/// is still in the first word: the word's byte range and the query.
pub fn command_trigger(text: &str, cursor: usize) -> Option<(Range<usize>, String)> {
    if !text.starts_with('/') || cursor == 0 {
        return None;
    }
    let before = text.get(..cursor)?;
    if before.chars().any(char::is_whitespace) {
        return None;
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    Some((0..end, before[1..].to_owned()))
}

/// The commands matching `query`: name prefixes first, then fuzzy matches.
pub fn match_commands(commands: &[AvailableCommand], query: &str) -> Vec<AvailableCommand> {
    let lower = query.to_lowercase();
    let mut scored: Vec<(i64, &AvailableCommand)> = commands
        .iter()
        .filter_map(|c| {
            if c.name.to_lowercase().starts_with(&lower) {
                Some((10_000 - c.name.len() as i64, c))
            } else {
                fuzzy(query, &c.name).map(|(s, _)| (s, c))
            }
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored
        .into_iter()
        .take(MAX_MATCHES)
        .map(|(_, c)| c.clone())
        .collect()
}

/// A `file://` URI for an absolute path.
pub fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// The path of a `file://` URI.
pub fn uri_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(b) = rest
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// The prompt's content blocks: its images first (Claude reads a prompt
/// best that way), the text (unless there is none), then one block per
/// attachment.
pub fn prompt_blocks(
    text: &str,
    images: Vec<ContentBlock>,
    attachments: Vec<Attachment>,
) -> Vec<ContentBlock> {
    let mut blocks = images;
    if !text.is_empty() {
        blocks.push(ContentBlock::text(text));
    }
    for a in attachments {
        blocks.push(match a.text {
            Some(text) => ContentBlock::Resource {
                uri: a.uri,
                mime_type: None,
                text,
            },
            None => ContentBlock::ResourceLink {
                uri: a.uri,
                name: a.name,
                mime_type: None,
                size: a.size,
            },
        });
    }
    blocks
}

/// An earlier prompt as composer content: its text, with its file
/// references (`@path` words that a resource block points at) as chips.
pub fn recall_content(content: &[ContentBlock]) -> (String, Vec<MentionSpan>) {
    let mut text = String::new();
    let mut uris = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text: t } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
            ContentBlock::ResourceLink { uri, .. } | ContentBlock::Resource { uri, .. } => {
                if let Some(path) = uri_path(uri) {
                    uris.push((uri.clone(), path));
                }
            }
            ContentBlock::Image { .. } => {}
        }
    }
    let mut spans = Vec::new();
    let mut at = 0;
    while let Some(off) = text[at..].find('@') {
        let start = at + off;
        let end = text[start..]
            .find(char::is_whitespace)
            .map_or(text.len(), |e| start + e);
        at = end.max(start + 1);
        let starts_word = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || c == '(');
        let rest = &text[start + 1..end];
        if !starts_word || rest.is_empty() {
            continue;
        }
        let suffix = format!("/{rest}");
        if let Some((uri, _)) = uris.iter().find(|(_, path)| path.ends_with(&suffix)) {
            spans.push(MentionSpan {
                range: start..end,
                mention: Mention {
                    id: uri.clone().into(),
                    text: text[start..end].to_owned().into(),
                    label: format!("@{}", file_name(rest)).into(),
                },
            });
        }
    }
    (text, spans)
}

impl FileIndex {
    /// Up to [`MAX_MATCHES`] files for `query`, best first. An empty query
    /// lists the shallowest files.
    fn matches(&self, query: &str) -> Vec<FileMatch> {
        if query.is_empty() {
            return self
                .files
                .iter()
                .take(MAX_MATCHES)
                .map(|f| FileMatch {
                    file: f.clone(),
                    positions: Vec::new(),
                })
                .collect();
        }
        let mut scored: Vec<(i64, &IndexedFile, Vec<usize>)> = self
            .files
            .iter()
            .filter_map(|f| fuzzy(query, &f.display).map(|(s, p)| (s, f, p)))
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.display.len().cmp(&b.1.display.len()))
                .then_with(|| a.1.display.cmp(&b.1.display))
        });
        scored
            .into_iter()
            .take(MAX_MATCHES)
            .map(|(_, f, positions)| FileMatch {
                file: f.clone(),
                positions,
            })
            .collect()
    }
}

/// Walk the workspace's roots breadth first with `fs/list`, skipping ignored
/// entries and symlinked folders. Returns the files (shallowest first) and
/// whether the walk stopped at [`MAX_FILES`].
async fn walk(
    daemon: coqo_ui::gpui::Entity<Daemon>,
    workspace: WorkspaceInfo,
    cx: &mut coqo_ui::gpui::AsyncApp,
) -> (Vec<IndexedFile>, bool) {
    let several = workspace.roots.len() > 1;
    let mut queue: VecDeque<(usize, String)> = (0..workspace.roots.len())
        .map(|ix| (ix, String::new()))
        .collect();
    let mut files = Vec::new();
    while !queue.is_empty() {
        let batch: Vec<(usize, String)> = queue.drain(..queue.len().min(PARALLEL_LISTS)).collect();
        let requests: Vec<_> = cx.update(|cx| {
            batch
                .iter()
                .map(|(root, path)| {
                    daemon.read(cx).request::<fs::ListDir>(PathParams {
                        workspace: workspace.id.clone(),
                        root: workspace.roots[*root].id,
                        path: path.clone(),
                    })
                })
                .collect()
        });
        for ((root_ix, dir), result) in batch.into_iter().zip(join_all(requests).await) {
            let Ok(list) = result else { continue };
            let root = &workspace.roots[root_ix];
            for entry in list.entries {
                if entry.ignored {
                    continue;
                }
                let path = if dir.is_empty() {
                    entry.name
                } else {
                    format!("{dir}/{}", entry.name)
                };
                match entry.kind {
                    EntryKind::Dir if !entry.symlink => queue.push_back((root_ix, path)),
                    EntryKind::File => {
                        if files.len() >= MAX_FILES {
                            return (files, true);
                        }
                        files.push(IndexedFile {
                            workspace: workspace.id.clone(),
                            root: root.id,
                            root_path: root.path.clone(),
                            display: if several {
                                format!("{}/{path}", root.name)
                            } else {
                                path.clone()
                            },
                            path,
                            size: entry.size,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
    (files, false)
}

// ---- behaviour -------------------------------------------------------------------

impl ChatTab {
    /// The open workspace the session belongs to (or the current one).
    pub(super) fn workspace(&self, cx: &App) -> Option<WorkspaceInfo> {
        let id = self.info.as_ref().and_then(|i| i.workspace.as_deref());
        let open = id.and_then(|id| {
            let known = KnownWorkspaces::global(cx)?;
            let known = known.read(cx);
            known.open_workspaces().find(|w| w.id.0 == id).cloned()
        });
        open.or_else(|| Workspaces::global(cx).and_then(|w| w.read(cx).current().cloned()))
    }

    /// The session's provider, as `agents/providers` lists it.
    pub(super) fn provider(&self) -> Option<&ProviderInfo> {
        let id = self.info.as_ref()?.provider.as_str();
        self.providers.iter().find(|p| p.id == id)
    }

    pub(super) fn has_prompts(transcript: &Transcript) -> bool {
        transcript
            .entries
            .iter()
            .any(|e| matches!(e, Entry::User { .. }))
    }

    /// Whether the provider chip is a dropdown: no prompt sent yet and
    /// another provider listed, set up or not (the ones that aren't show
    /// why and their setup actions).
    pub(super) fn can_switch_provider(&self) -> bool {
        !Self::has_prompts(&self.transcript)
            && !self.transcript.running
            && !self.is_closed()
            && !self.switching
            && self.info.is_some()
            && self.providers.len() > 1
    }

    /// Open the model menu (screenshots).
    #[cfg(test)]
    pub fn set_preview_model_menu(&mut self, cx: &App) {
        let _ = cx;
        self.popover = Some(Popover::Model {
            selected: 0,
            sub: None,
        });
    }

    /// Open the session menu (screenshots).
    #[cfg(test)]
    pub fn set_preview_session_menu(&mut self) {
        self.popover = Some(Popover::Session {
            selected: 0,
            sub: None,
        });
    }

    /// Use `paths` under `root` as the workspace's files, without a daemon
    /// (screenshots).
    #[cfg(test)]
    pub fn set_preview_files(&mut self, root: &str, paths: &[&str]) {
        self.files = FileIndex {
            workspace: Some(WorkspaceId("preview".into())),
            files: paths
                .iter()
                .map(|p| IndexedFile {
                    workspace: WorkspaceId("preview".into()),
                    root: RootId(0),
                    root_path: root.into(),
                    path: (*p).into(),
                    display: (*p).into(),
                    size: 1,
                })
                .collect(),
            loading: false,
            built: Some(Instant::now()),
            truncated: false,
        };
    }

    /// The workspace's files as findings in a message see them: with where
    /// each is (root and root-relative path), once the index is built.
    pub(super) fn finding_files(&self) -> Option<super::findings::FindingFiles> {
        let id = self.info.as_ref()?.workspace.as_deref()?;
        if self.files.built.is_none()
            || self.files.workspace.as_ref().map(|w| w.0.as_str()) != Some(id)
        {
            return None;
        }
        let mut roots: Vec<String> = Vec::new();
        let mut places = std::collections::HashMap::new();
        for f in &self.files.files {
            if !roots.contains(&f.root_path) {
                roots.push(f.root_path.clone());
            }
            places.insert(f.display.clone(), (f.root, f.path.clone()));
        }
        let mut paths: Vec<String> = places.keys().cloned().collect();
        paths.sort();
        Some(super::findings::FindingFiles {
            workspace: crate::questions::findings::Workspace {
                paths,
                counts: Default::default(),
                roots,
            },
            places,
        })
    }

    /// Start (or refresh) the file index for @-mentions.
    pub(super) fn ensure_index(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace(cx) else {
            return;
        };
        let same = self.files.workspace.as_ref() == Some(&workspace.id);
        let fresh = self.files.built.is_some_and(|t| t.elapsed() < INDEX_TTL);
        if same && (self.files.loading || fresh) {
            return;
        }
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        if !same {
            self.files = FileIndex::default();
        }
        self.files.workspace = Some(workspace.id.clone());
        self.files.loading = true;
        let id = workspace.id.clone();
        self._index = Some(cx.spawn(async move |this, cx| {
            let (mut files, truncated) = walk(daemon, workspace, cx).await;
            files.sort_by(|a, b| {
                let depth = |f: &IndexedFile| f.display.matches('/').count();
                depth(a)
                    .cmp(&depth(b))
                    .then_with(|| a.display.cmp(&b.display))
            });
            this.update(cx, |this, cx| {
                if this.files.workspace.as_ref() != Some(&id) {
                    return;
                }
                this.files.files = files;
                this.files.truncated = truncated;
                this.files.loading = false;
                this.files.built = Some(Instant::now());
                this.refresh_completion(cx);
                this.scan_findings(cx);
            })
            .ok();
        }));
    }

    /// Recompute the popover from the text and the cursor.
    pub(super) fn refresh_completion(&mut self, cx: &mut Context<Self>) {
        let composer = self.composer.read(cx);
        let text = composer.text(cx);
        let cursor = composer.cursor(cx);
        let mentions = composer.mentions(cx);
        let recalled = composer.is_recalled(cx);
        if !recalled {
            self.history = None;
        }
        let previous = self.popover.take();
        let mention = (!recalled)
            .then(|| mention_trigger(&text, cursor, &mentions))
            .flatten();
        let command = (!recalled && mention.is_none())
            .then(|| command_trigger(&text, cursor))
            .flatten();
        let trigger_start = mention.as_ref().or(command.as_ref()).map(|(r, _)| r.start);
        if trigger_start.is_none() {
            self.dismissed = None;
        }
        let dismissed = trigger_start.is_some() && self.dismissed == trigger_start;
        self.popover = if dismissed {
            None
        } else if let Some((range, query)) = mention {
            self.ensure_index(cx);
            let matches = self.files.matches(&query);
            let selected = match previous {
                Some(Popover::Mention {
                    range: r, selected, ..
                }) if r.start == range.start => selected.min(matches.len().saturating_sub(1)),
                _ => 0,
            };
            Some(Popover::Mention {
                range,
                matches,
                selected,
            })
        } else if let Some((range, query)) = command {
            let matches = match_commands(&self.transcript.commands, &query);
            (!self.transcript.commands.is_empty()).then_some(Popover::Command {
                range,
                matches,
                selected: 0,
            })
        } else {
            None
        };
        self.sync_capture(cx);
        cx.notify();
    }

    /// Popover keys go to the tab while the popover has something to pick.
    fn sync_capture(&mut self, cx: &mut Context<Self>) {
        let capture = match &self.popover {
            Some(Popover::Mention { matches, .. }) => !matches.is_empty(),
            Some(Popover::Command { matches, .. }) => !matches.is_empty(),
            Some(_) => true,
            None => false,
        };
        let sideways = self.popover.as_ref().is_some_and(Popover::has_items);
        self.composer.update(cx, |c, _| {
            c.set_capture(capture);
            c.set_capture_sideways(sideways);
        });
    }

    fn popover_len(&self, cx: &App) -> usize {
        match &self.popover {
            Some(Popover::Mention { matches, .. }) => matches.len(),
            Some(Popover::Command { matches, .. }) => matches.len(),
            Some(Popover::Provider { .. }) => self.providers.len(),
            Some(menu @ (Popover::Model { .. } | Popover::Session { .. })) => {
                self.menu_items(menu, cx).len()
            }
            None => 0,
        }
    }

    /// The select config options the model menu offers: everything the
    /// session advertises but the mode (the session menu has that).
    fn model_options(&self) -> impl Iterator<Item = &SessionConfigOption> {
        self.transcript.config_options.iter().filter(|o| {
            !o.is(config_category::MODE)
                && matches!(&o.kind, ConfigOptionKind::Select { options, .. } if !options.is_empty())
        })
    }

    /// The model chip's label: the current value of each option in the
    /// model menu, as "Opus · Medium".
    pub(crate) fn model_chip_label(&self) -> Option<String> {
        let values: Vec<String> = self
            .model_options()
            .map(SessionConfigOption::value_name)
            .collect();
        (!values.is_empty()).then(|| values.join(" · "))
    }

    /// The mode shown next to the session menu's icon.
    fn mode_badge(&self) -> Option<String> {
        let tr = &self.transcript;
        tr.config_options
            .iter()
            .find(|o| o.is(config_category::MODE))
            .map(SessionConfigOption::value_name)
            .or_else(|| tr.mode_name().map(str::to_owned))
    }

    /// The rows of the model or session menu, built from what the session
    /// advertises.
    fn menu_rows(&self, menu: &Popover, cx: &App) -> Vec<MenuRow> {
        let tr = &self.transcript;
        let mut rows = Vec::new();
        match menu {
            Popover::Model { .. } => {
                for option in self.model_options() {
                    let ConfigOptionKind::Select {
                        current_value,
                        options,
                    } = &option.kind
                    else {
                        continue;
                    };
                    for entry in options {
                        rows.push(MenuRow {
                            kind: RowKind::Value {
                                config: option.id.clone(),
                                value: entry.value.clone(),
                            },
                            key: option.id.clone(),
                            title: option.name.clone(),
                            section: entry.group.clone().unwrap_or_else(|| option.name.clone()),
                            name: entry.name.clone(),
                            detail: entry
                                .description
                                .clone()
                                .or_else(|| effort_default_detail(option, &entry.value)),
                            current: &entry.value == current_value,
                        });
                    }
                }
            }
            Popover::Session { .. } => {
                for option in &tr.config_options {
                    if let ConfigOptionKind::Boolean { current_value } = &option.kind {
                        rows.push(MenuRow {
                            kind: RowKind::Toggle {
                                config: option.id.clone(),
                                on: *current_value,
                            },
                            key: option.id.clone(),
                            title: option.name.clone(),
                            section: "Settings".into(),
                            name: option.name.clone(),
                            detail: option.description.clone(),
                            current: *current_value,
                        });
                    }
                }
                let mode_option = tr
                    .config_options
                    .iter()
                    .find(|o| o.is(config_category::MODE));
                if let Some(option) = mode_option {
                    if let ConfigOptionKind::Select {
                        current_value,
                        options,
                    } = &option.kind
                    {
                        for entry in options {
                            rows.push(MenuRow {
                                kind: RowKind::Value {
                                    config: option.id.clone(),
                                    value: entry.value.clone(),
                                },
                                key: "mode".into(),
                                title: "Mode".into(),
                                section: option.name.clone(),
                                name: entry.name.clone(),
                                detail: entry.description.clone(),
                                current: &entry.value == current_value,
                            });
                        }
                    }
                } else if let Some(modes) = &tr.modes {
                    for mode in &modes.available_modes {
                        rows.push(MenuRow {
                            kind: RowKind::Mode(mode.id.clone()),
                            key: "mode".into(),
                            title: "Mode".into(),
                            section: "Mode".into(),
                            name: mode.name.clone(),
                            detail: mode.description.clone(),
                            current: mode.id == modes.current_mode_id,
                        });
                    }
                }
                let (current, _) = self.skeleton_mode(cx);
                for (mode, name, detail) in SKELETON_MODES {
                    rows.push(MenuRow {
                        kind: RowKind::Skeleton(mode),
                        key: "skeleton".into(),
                        title: "Skeleton".into(),
                        section: "Skeleton".into(),
                        name: name.into(),
                        detail: Some(detail.into()),
                        current: mode == current,
                    });
                }
                let (current, _) = self.walkthrough_mode(cx);
                for (mode, name, detail) in WALKTHROUGH_MODES {
                    rows.push(MenuRow {
                        kind: RowKind::Walkthrough(mode),
                        key: "walkthrough".into(),
                        title: "Walkthrough".into(),
                        section: "Walkthrough".into(),
                        name: name.into(),
                        detail: Some(detail.into()),
                        current: mode == current,
                    });
                }
            }
            _ => {}
        }
        rows
    }

    /// The rows of the model or session menu: a switch per toggle, a row
    /// per option with its values behind it.
    fn menu_items(&self, menu: &Popover, cx: &App) -> Vec<MenuItem> {
        let mut items: Vec<MenuItem> = Vec::new();
        for row in self.menu_rows(menu, cx) {
            if matches!(row.kind, RowKind::Toggle { .. }) {
                items.push(MenuItem::Toggle(row));
                continue;
            }
            if let Some(MenuItem::Submenu {
                key, value, rows, ..
            }) = items.last_mut()
                && *key == row.key
            {
                if row.current {
                    value.clone_from(&row.name);
                }
                rows.push(row);
                continue;
            }
            items.push(MenuItem::Submenu {
                key: row.key.clone(),
                title: row.title.clone(),
                value: if row.current {
                    row.name.clone()
                } else {
                    String::new()
                },
                rows: vec![row],
            });
        }
        items
    }

    /// The values of the submenu of menu row `item`, if it is one.
    fn submenu_rows(&self, menu: &Popover, item: usize, cx: &App) -> Vec<MenuRow> {
        match self.menu_items(menu, cx).into_iter().nth(item) {
            Some(MenuItem::Submenu { rows, .. }) => rows,
            _ => Vec::new(),
        }
    }

    /// Open the submenu of menu row `item` (a toggle has none), on its
    /// current value.
    fn open_submenu(&mut self, item: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.popover.clone().filter(Popover::has_items) else {
            return;
        };
        let rows = self.submenu_rows(&menu, item, cx);
        let at = rows.iter().position(|r| r.current).unwrap_or(0);
        if let Some(p) = &mut self.popover {
            p.set_selected(item);
            p.set_sub((!rows.is_empty()).then_some(at));
        }
        self.reveal_sub(cx);
        cx.notify();
    }

    /// A key in the model or session menu: Up and Down move through the
    /// rows, or the values of the open submenu; Right and Enter open one,
    /// Left and Escape close it.
    fn on_menu_key(&mut self, key: PromptKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.popover.clone().filter(Popover::has_items) else {
            return;
        };
        let items = self.menu_items(&menu, cx);
        let selected = menu.selected().min(items.len().saturating_sub(1));
        match (key, menu.sub()) {
            (PromptKey::Up | PromptKey::Down, None) if !items.is_empty() => {
                let step = if key == PromptKey::Up {
                    items.len() - 1
                } else {
                    1
                };
                if let Some(p) = &mut self.popover {
                    p.set_selected((selected + step) % items.len());
                }
                self.reveal_selected(cx);
            }
            (PromptKey::Up | PromptKey::Down, Some(at)) => {
                let len = self.submenu_rows(&menu, selected, cx).len().max(1);
                let step = if key == PromptKey::Up { len - 1 } else { 1 };
                if let Some(p) = &mut self.popover {
                    p.set_sub(Some((at + step) % len));
                }
                self.reveal_sub(cx);
            }
            (PromptKey::Right | PromptKey::Accept | PromptKey::Complete, None) => {
                match items.get(selected) {
                    Some(MenuItem::Submenu { .. }) => self.open_submenu(selected, cx),
                    Some(MenuItem::Toggle(_)) if key != PromptKey::Right => {
                        self.pick(selected, window, cx);
                    }
                    _ => {}
                }
            }
            (PromptKey::Accept | PromptKey::Complete, Some(at)) => {
                self.pick_option(selected, at, window, cx);
            }
            (PromptKey::Left | PromptKey::Dismiss, Some(_)) => {
                if let Some(p) = &mut self.popover {
                    p.set_sub(None);
                }
            }
            (PromptKey::Dismiss, None) => self.close_popover(true, cx),
            _ => {}
        }
        cx.notify();
    }

    /// The pointer is on menu row `ix`: an option opens its submenu, a
    /// toggle closes any.
    fn hover_item(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.popover.clone().filter(Popover::has_items) else {
            return;
        };
        if menu.selected() == ix && menu.sub().is_some() {
            return;
        }
        match self.menu_items(&menu, cx).get(ix) {
            Some(MenuItem::Submenu { .. }) => self.open_submenu(ix, cx),
            Some(MenuItem::Toggle(_)) => {
                if let Some(p) = &mut self.popover {
                    p.set_selected(ix);
                    p.set_sub(None);
                }
                cx.notify();
            }
            None => {}
        }
    }

    /// The pointer is on value `opt` of the open submenu.
    fn hover_option(&mut self, opt: usize, cx: &mut Context<Self>) {
        if let Some(p) = self
            .popover
            .as_mut()
            .filter(|p| p.sub().is_some_and(|s| s != opt))
        {
            p.set_sub(Some(opt));
            cx.notify();
        }
    }

    /// Choose value `opt` of menu row `item`, and close the menu.
    fn pick_option(
        &mut self,
        item: usize,
        opt: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.popover.take().filter(Popover::has_items) else {
            return;
        };
        self.sync_capture(cx);
        if let Some(row) = self.submenu_rows(&menu, item, cx).into_iter().nth(opt) {
            self.apply_row(row.kind, cx);
        }
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Close the popover. `dismiss` keeps a completion closed until the text
    /// leaves its `@` or `/` word.
    pub(super) fn close_popover(&mut self, dismiss: bool, cx: &mut Context<Self>) {
        if let Some(p) = self.popover.take()
            && dismiss
        {
            self.dismissed = match p {
                Popover::Mention { range, .. } | Popover::Command { range, .. } => {
                    Some(range.start)
                }
                _ => self.dismissed,
            };
        }
        self.sync_capture(cx);
        cx.notify();
    }

    /// A key from the composer: popover navigation, or prompt history.
    pub(super) fn on_composer_key(
        &mut self,
        key: PromptKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.popover.is_none() {
            match key {
                PromptKey::Up => self.recall(-1, window, cx),
                PromptKey::Down => self.recall(1, window, cx),
                _ => {}
            }
            return;
        }
        if self.popover.as_ref().is_some_and(Popover::has_items) {
            self.on_menu_key(key, window, cx);
            return;
        }
        let len = self.popover_len(cx);
        match key {
            PromptKey::Up | PromptKey::Down if len > 0 => {
                if let Some(p) = &mut self.popover {
                    let step = if key == PromptKey::Up { len - 1 } else { 1 };
                    p.set_selected((p.selected() + step) % len);
                }
                self.reveal_selected(cx);
                cx.notify();
            }
            PromptKey::Accept | PromptKey::Complete => {
                let ix = self.popover.as_ref().map_or(0, Popover::selected);
                self.pick(ix, window, cx);
            }
            PromptKey::Dismiss => self.close_popover(true, cx),
            _ => {}
        }
    }

    /// Escape from the composer: close the popover, or stop the turn.
    pub(super) fn on_composer_cancel(&mut self, cx: &mut Context<Self>) {
        if self.popover.as_ref().is_some_and(|p| p.sub().is_some()) {
            if let Some(p) = &mut self.popover {
                p.set_sub(None);
            }
            cx.notify();
        } else if self.popover.is_some() {
            self.close_popover(true, cx);
        } else {
            self.cancel(cx);
        }
    }

    /// Pick row `ix` of the popover.
    fn pick(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // In the model and session menus a toggle flips (the menu stays
        // open), and an option opens or closes its submenu.
        if let Some(menu) = self.popover.clone().filter(Popover::has_items) {
            match self.menu_items(&menu, cx).into_iter().nth(ix) {
                Some(MenuItem::Toggle(MenuRow {
                    kind: RowKind::Toggle { config, on },
                    ..
                })) => {
                    if let Some(p) = &mut self.popover {
                        p.set_selected(ix);
                        p.set_sub(None);
                    }
                    self.set_config_option(config, ConfigValue::Boolean(!on), cx);
                    let focus = self.composer.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                    cx.notify();
                }
                Some(MenuItem::Submenu { .. }) => {
                    // Hovering opened it already; a click keeps it open.
                    if menu.selected() != ix || menu.sub().is_none() {
                        self.open_submenu(ix, cx);
                    }
                    let focus = self.composer.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                _ => {}
            }
            return;
        }
        let Some(popover) = self.popover.take() else {
            return;
        };
        // A provider that isn't ready can't be picked: its row stays open
        // for its setup actions.
        if matches!(popover, Popover::Provider { .. })
            && self.providers.get(ix).is_some_and(|p| !p.available)
        {
            self.popover = Some(Popover::Provider { selected: ix });
            return;
        }
        self.sync_capture(cx);
        match popover {
            Popover::Mention { range, matches, .. } => {
                // The cursor may have left the word since (Left/Right).
                let composer = self.composer.read(cx);
                let still = mention_trigger(
                    &composer.text(cx),
                    composer.cursor(cx),
                    &composer.mentions(cx),
                )
                .is_some_and(|(r, _)| r == range);
                if let (true, Some(m)) = (still, matches.get(ix)) {
                    self.insert_file_mention(range, &m.file, window, cx);
                }
            }
            Popover::Command { range, matches, .. } => {
                if let Some(command) = matches.get(ix) {
                    let text = format!("/{} ", command.name);
                    self.composer
                        .update(cx, |c, cx| c.replace_range(range, text, window, cx));
                }
            }
            Popover::Provider { .. } => {
                if let Some(p) = self.providers.get(ix).filter(|p| p.available) {
                    let id = p.id.clone();
                    self.switch_provider(id, window, cx);
                }
            }
            Popover::Model { .. } | Popover::Session { .. } => {}
        }
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn insert_file_mention(
        &mut self,
        range: Range<usize>,
        file: &IndexedFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let uri = file_uri(&file.abs());
        let mention = Mention {
            id: uri.clone().into(),
            text: format!("@{}", file.display).into(),
            label: format!("@{}", file_name(&file.path)).into(),
        };
        self.targets.insert(
            uri,
            Target {
                workspace: file.workspace.clone(),
                root: file.root,
                path: file.path.clone(),
                size: file.size,
            },
        );
        self.composer
            .update(cx, |c, cx| c.insert_mention(range, mention, window, cx));
    }

    /// Mention a file dropped on the tab at the cursor: as a workspace file
    /// if it is one (so it can be embedded), else by its absolute path.
    pub(super) fn mention_path(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let abs = path.to_string_lossy().into_owned();
        let cursor = self.composer.read(cx).cursor(cx);
        if let Some(file) = self.files.files.iter().find(|f| f.abs() == abs).cloned() {
            self.insert_file_mention(cursor..cursor, &file, window, cx);
            return;
        }
        let mention = Mention {
            id: file_uri(&abs).into(),
            text: format!("@{abs}").into(),
            label: format!("@{}", file_name(&abs)).into(),
        };
        self.composer.update(cx, |c, cx| {
            c.insert_mention(cursor..cursor, mention, window, cx)
        });
    }

    /// Mention a row dragged from the file tree at the cursor: a file as the
    /// `@` popover would (embedded when it can be), a folder as a link the
    /// agent can list.
    pub(super) fn mention_entry(
        &mut self,
        entry: &crate::files::tree::DraggedEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace(cx) else {
            return;
        };
        let Some(root) = workspace.roots.iter().find(|r| r.id == entry.root) else {
            return;
        };
        let cursor = self.composer.read(cx).cursor(cx);
        let indexed = self
            .files
            .files
            .iter()
            .find(|f| f.root == entry.root && f.path == entry.path)
            .cloned();
        if let Some(file) = indexed.filter(|_| !entry.is_dir()) {
            self.insert_file_mention(cursor..cursor, &file, window, cx);
        } else {
            let root_path = root.path.trim_end_matches('/');
            let (abs, shown) = if entry.path.is_empty() {
                (root_path.to_owned(), root.name.clone())
            } else if workspace.roots.len() > 1 {
                (
                    format!("{root_path}/{}", entry.path),
                    format!("{}/{}", root.name, entry.path),
                )
            } else {
                (format!("{root_path}/{}", entry.path), entry.path.clone())
            };
            let slash = if entry.is_dir() { "/" } else { "" };
            let mention = Mention {
                id: file_uri(&abs).into(),
                text: format!("@{shown}").into(),
                label: format!("@{}{slash}", entry.name).into(),
            };
            self.composer.update(cx, |c, cx| {
                c.insert_mention(cursor..cursor, mention, window, cx)
            });
        }
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    /// Step through the prompts sent in this chat: `-1` older, `1` newer.
    fn recall(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        // A queued message comes back to edit before the sent ones (#764).
        if step < 0 && self.history.is_none() && self.edit_queued(window, cx) {
            return;
        }
        let prompts: Vec<&Vec<ContentBlock>> = self
            .transcript
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::User { content } => Some(content),
                _ => None,
            })
            .collect();
        let next = match (self.history, step < 0) {
            (_, _) if prompts.is_empty() => return,
            // Images waiting to be sent aren't replaced by a recalled prompt.
            (None, _) if !self.images.pending.is_empty() => return,
            (None, true) => Some(prompts.len() - 1),
            (None, false) => return,
            // The transcript may have been replaced by a shorter one.
            (Some(ix), true) => Some(ix.min(prompts.len()).saturating_sub(1)),
            (Some(ix), false) => (ix + 1 < prompts.len()).then_some(ix + 1),
        };
        match next {
            Some(ix) => {
                let (text, mentions) = recall_content(prompts[ix]);
                let content = prompts[ix].clone();
                self.history = Some(ix);
                self.recall_images(&content);
                self.composer
                    .update(cx, |c, cx| c.recall(text, mentions, window, cx));
            }
            None => {
                self.history = None;
                self.images.pending.clear();
                self.composer.update(cx, |c, cx| c.set_text("", window, cx));
            }
        }
    }

    /// Send the composer's text, with its mentions as resource blocks; while
    /// a turn runs or a prompt is on its way, queue it to send when the
    /// turn ends (#764).
    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let composer = self.composer.read(cx);
        let text = composer.text(cx);
        let mentions = composer.mentions(cx);
        let has_images = !self.images.pending.is_empty();
        if (text.trim().is_empty() && !has_images)
            || self.images.preparing > 0
            || self.is_closed()
            || self.switching
        {
            return;
        }
        let busy = self.transcript.running || self.sending;
        if !busy && Self::daemon(cx).is_none() {
            self.error = Some("coqod isn't connected; the message wasn't sent".into());
            cx.notify();
            return;
        }
        if has_images && !self.takes_images() {
            let name = self.provider_label();
            self.error = Some(format!("{name} doesn't take images; remove them to send"));
            cx.notify();
            return;
        }
        let item = Queued {
            text,
            mentions,
            images: self.take_images(),
        };
        self.popover = None;
        self.history = None;
        self.error = None;
        self.composer.update(cx, |c, cx| {
            c.set_capture(false);
            c.set_text("", window, cx);
        });
        if busy {
            self.queue.push(item);
        } else {
            self.dispatch(item, GiveBack::Composer(window.window_handle()), cx);
        }
        cx.notify();
    }

    /// Send `item` as a prompt: read the files it mentions, then
    /// `sessions/prompt`. A message the daemon refuses because a turn runs
    /// is queued; one that fails otherwise goes back where it came from.
    pub(super) fn dispatch(&mut self, item: Queued, back: GiveBack, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            self.error = Some("coqod isn't connected; the message wasn't sent".into());
            self.give_back(item, back, cx);
            return;
        };
        self.sending = true;
        self.dispatches += 1;
        let dispatch = self.dispatches;
        let embed = self
            .provider()
            .and_then(|p| p.capabilities)
            .is_some_and(|c| c.embedded_context);
        let mut seen = HashSet::new();
        let mut planned = Vec::new();
        for span in &item.mentions {
            let uri = span.mention.id.to_string();
            if !seen.insert(uri.clone()) {
                continue;
            }
            let target = self.targets.get(&uri).cloned();
            let name = uri_path(&uri)
                .map(|p| file_name(&p).to_owned())
                .unwrap_or_else(|| span.mention.label.trim_start_matches('@').to_owned());
            let read = target
                .as_ref()
                .filter(|t| embed && t.size <= EMBED_LIMIT)
                .map(|t| {
                    daemon.read(cx).request::<fs::ReadFile>(ReadParams {
                        workspace: t.workspace.clone(),
                        root: t.root,
                        path: t.path.clone(),
                        max_bytes: Some(EMBED_LIMIT),
                    })
                });
            planned.push((uri, name, target.map(|t| t.size), read));
        }
        let session = self.session.clone();
        let prompt = item.text.trim().to_owned();
        let blocks: Vec<ContentBlock> = item.images.iter().map(|i| i.block.clone()).collect();
        cx.spawn(async move |this, cx| {
            let mut attachments = Vec::new();
            for (uri, name, size, read) in planned {
                let text = match read {
                    Some(read) => read.await.ok().and_then(|r| r.text),
                    None => None,
                };
                attachments.push(Attachment {
                    uri,
                    name,
                    size,
                    text,
                });
            }
            let content = prompt_blocks(&prompt, blocks, attachments);
            let Ok(request) = this.update(cx, |_, cx| {
                daemon
                    .read(cx)
                    .request::<Prompt>(PromptParams { session, content })
            }) else {
                return;
            };
            let result = request.await;
            // One update: the message is back (or queued) by the time
            // `sending` clears, so nothing shows the chat without it, such
            // as the ended chat's "Start a new chat with this context",
            // which takes the composer's text along (#1050).
            this.update(cx, |this, cx| {
                if this.dispatches == dispatch {
                    this.sending = false;
                    // A turn that ended while the reply was on its way
                    // found `sending` set and sent nothing: do it now.
                    if std::mem::take(&mut this.drain_when_sent) && result.is_ok() {
                        this.send_queued(cx);
                    }
                }
                match result {
                    Ok(_) => {}
                    // A turn started meanwhile: the message waits for its end.
                    Err(e) if e.code() == Some(app_codes::SESSION_BUSY) => match back {
                        GiveBack::Queue => this.queue.insert(0, item),
                        GiveBack::Composer(_) => this.queue.push(item),
                    },
                    Err(e) => {
                        if e.code() == Some(app_codes::AUTH_REQUIRED) {
                            this.transcript.sign_in = Some(e.to_string());
                        } else if e.code() == Some(app_codes::SESSION_ENDED) {
                            // The `ended` notice and the composer's "Start a
                            // new chat with this context" say it; the text
                            // goes along.
                        } else {
                            this.error = Some(format!("The message wasn't sent: {e}"));
                        }
                        this.give_back(item, back, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Put a message that wasn't sent back, so nothing is lost: in the
    /// composer, if it is still empty (else first in the queue), or first in
    /// the queue.
    fn give_back(&mut self, item: Queued, back: GiveBack, cx: &mut Context<Self>) {
        let empty = self.composer.read(cx).text(cx).is_empty() && self.images.pending.is_empty();
        match back {
            GiveBack::Composer(window) if empty => {
                let this = cx.entity();
                cx.defer(move |cx| {
                    window
                        .update(cx, |_, window, cx| {
                            this.update(cx, |this, cx| {
                                this.give_back_images(item.images);
                                this.composer.update(cx, |c, cx| {
                                    c.set_content(item.text, item.mentions, window, cx)
                                });
                                cx.notify();
                            })
                        })
                        .ok();
                });
            }
            _ => self.queue.insert(0, item),
        }
        cx.notify();
    }

    /// Send the last prompt again (`sessions/retry`).
    pub(in crate::chat) fn retry(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.transcript.can_retry() || self.is_closed() || self.switching {
            return;
        }
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        self.error = None;
        let call = daemon.read(cx).request::<Retry>(SessionParams {
            session: self.session.clone(),
        });
        self.spawn_request(call, "Couldn't retry", cx);
        cx.notify();
    }

    /// Put `text` in the composer, to edit and send (a fork's prompt).
    pub fn set_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |c, cx| c.set_text(text, window, cx));
        cx.notify();
    }

    /// Reopen the closed chat (`sessions/reopen`).
    fn reopen(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<Reopen>(SessionParams {
            session: self.session.clone(),
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(info) => {
                        if let Some(list) = ChatList::global(cx) {
                            list.update(cx, |l, cx| l.upsert(info.clone(), cx));
                        }
                        this.info = Some(info);
                    }
                    Err(e) => this.error = Some(format!("Couldn't reopen the chat: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// In place of the composer when the chat takes no more prompts: closed
    /// (with "Reopen"), or ended (with "Start a new chat with this
    /// context", which takes the composer's text along).
    fn render_finished(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let ended = self.transcript.ended.is_some();
        let (id, text, label) = if ended {
            (
                "chat-ended",
                "The agent can't resume this chat. Its transcript stays here to read.",
                "Start a new chat with this context",
            )
        } else {
            (
                "chat-closed",
                "This chat is closed. Its transcript stays here to read.",
                "Reopen",
            )
        };
        let session = self.session.0.clone();
        let draft = self.composer.read(cx).text(cx).trim().to_owned();
        let button = button_frame(ButtonKind::Primary, false, cx)
            .id(if ended {
                "chat-continue"
            } else {
                "chat-reopen"
            })
            .test_support()
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                if ended {
                    window.dispatch_action(
                        Box::new(StartFromChat {
                            session: session.clone(),
                            through: None,
                            prompt: (!draft.is_empty()).then(|| draft.clone()),
                        }),
                        cx,
                    );
                } else {
                    this.reopen(cx);
                }
            }));
        div()
            .id(id)
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .text_size(m.text_sm)
            .text_color(p.text_subtle.hsla())
            .child(text)
            // The daemon ends the chat before it answers the prompt that
            // found it lost: until that answer puts the message back in the
            // composer, a new chat would start without it (#1050).
            .children((!ended || !self.sending).then_some(button))
            .into_any_element()
    }

    /// Switch the session's mode.
    /// Do what a menu row says, through the same requests the chips used.
    fn apply_row(&mut self, kind: RowKind, cx: &mut Context<Self>) {
        match kind {
            RowKind::Value { config, value } => {
                self.set_config_option(config, ConfigValue::Value(value), cx);
            }
            RowKind::Toggle { config, on } => {
                self.set_config_option(config, ConfigValue::Boolean(!on), cx);
            }
            RowKind::Mode(mode) => self.set_mode(mode, cx),
            RowKind::Skeleton(mode) => self.set_skeleton_mode(mode, cx),
            RowKind::Walkthrough(mode) => self.set_walkthrough_mode(mode, cx),
        }
    }

    pub(super) fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        if self.transcript.modes.as_ref().map(|m| &m.current_mode_id) == Some(&mode) {
            return;
        }
        if let Some(daemon) = Self::daemon(cx) {
            let call = daemon.read(cx).request::<SetMode>(SetModeParams {
                session: self.session.clone(),
                mode_id: mode,
            });
            self.spawn_request(call, "Couldn't switch the mode", cx);
        }
    }

    /// Choose the session's own skeleton mode. Choosing the mode the
    /// settings already give is storing it all the same: the chat then keeps
    /// it if the setting changes.
    pub(super) fn set_skeleton_mode(&mut self, mode: SkeletonMode, cx: &mut Context<Self>) {
        if let Some(daemon) = Self::daemon(cx) {
            let call = daemon
                .read(cx)
                .request::<SetSkeletonMode>(SetSkeletonModeParams {
                    session: self.session.clone(),
                    mode: Some(mode),
                });
            self.spawn_request(call, "Couldn't change the skeleton mode", cx);
        }
    }

    /// The skeleton mode in effect for this chat and whether the chat chose
    /// it: its own choice, else what the settings give its workspace.
    pub(super) fn skeleton_mode(&self, cx: &App) -> (SkeletonMode, bool) {
        let own = self.latest_info(cx).and_then(|i| i.skeleton_mode);
        let workspace = self
            .info
            .as_ref()
            .and_then(|i| i.workspace.clone())
            .map(WorkspaceId);
        let default = crate::settings::get(cx).skeleton_mode(workspace.as_ref());
        (own.unwrap_or(default), own.is_some())
    }

    /// Choose the session's own walkthrough mode; as for the skeleton mode,
    /// choosing what the settings already give stores it all the same.
    pub(super) fn set_walkthrough_mode(&mut self, mode: WalkthroughMode, cx: &mut Context<Self>) {
        if let Some(daemon) = Self::daemon(cx) {
            let call = daemon
                .read(cx)
                .request::<SetWalkthroughMode>(SetWalkthroughModeParams {
                    session: self.session.clone(),
                    mode: Some(mode),
                });
            self.spawn_request(call, "Couldn't change the walkthrough mode", cx);
        }
    }

    /// The walkthrough mode in effect for this chat and whether the chat
    /// chose it: its own choice, else what the settings give its workspace.
    pub(super) fn walkthrough_mode(&self, cx: &App) -> (WalkthroughMode, bool) {
        let own = self.latest_info(cx).and_then(|i| i.walkthrough_mode);
        let workspace = self
            .info
            .as_ref()
            .and_then(|i| i.workspace.clone())
            .map(WorkspaceId);
        let default = crate::settings::get(cx).walkthrough_mode(workspace.as_ref());
        (own.unwrap_or(default), own.is_some())
    }

    /// What the settings give this chat's workspace for the skeleton and
    /// walkthrough modes, and where each comes from: the tooltips of the
    /// session menu's Skeleton and Walkthrough rows (an explanation, so not
    /// on screen; declutter rule 3).
    fn mode_defaults(&self, cx: &App) -> (String, String) {
        let workspace = self
            .info
            .as_ref()
            .and_then(|i| i.workspace.clone())
            .map(WorkspaceId);
        let settings = crate::settings::get(cx);
        let source = |key: &str| match &workspace {
            Some(w) if settings.workspace_sets(key, w) => "this workspace",
            _ => "Settings",
        };
        let skeleton = settings.skeleton_mode(workspace.as_ref());
        let skeleton = SKELETON_MODES
            .iter()
            .find(|(m, ..)| *m == skeleton)
            .map_or("Auto", |(_, name, _)| name);
        let walkthrough = settings.walkthrough_mode(workspace.as_ref());
        let walkthrough = WALKTHROUGH_MODES
            .iter()
            .find(|(m, ..)| *m == walkthrough)
            .map_or("Auto", |(_, name, _)| name);
        (
            format!(
                "Default: skeleton {skeleton}, from {}",
                source(crate::settings::SKELETON_MODE)
            ),
            format!(
                "Default: walkthrough {walkthrough}, from {}",
                source(crate::settings::WALKTHROUGH_MODE)
            ),
        )
    }

    /// Change one of the session's config options (model, effort, …).
    pub(super) fn set_config_option(
        &mut self,
        config_id: String,
        value: ConfigValue,
        cx: &mut Context<Self>,
    ) {
        let unchanged = self
            .transcript
            .config_options
            .iter()
            .any(|o| o.id == config_id && o.value() == value);
        if unchanged {
            return;
        }
        if let Some(daemon) = Self::daemon(cx) {
            let call = daemon
                .read(cx)
                .request::<SetConfigOption>(SetConfigOptionParams {
                    session: self.session.clone(),
                    config_id,
                    value,
                });
            self.spawn_request(call, "Couldn't change the setting", cx);
        }
    }

    /// Press a setup button on a provider's row in the agent dropdown: open
    /// a terminal, or run the daemon action, then fetch the providers again
    /// so the row is pickable once the provider is ready.
    fn run_setup(
        &mut self,
        provider: String,
        action: ProviderAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (program, args) = match action.run {
            ProviderActionRun::Terminal { program, args } => (program, args),
            ProviderActionRun::Daemon => {
                if matches!(self.setup.get(&provider), Some(Setup::Running(_))) {
                    return;
                }
                let Some(daemon) = Self::daemon(cx) else {
                    self.setup
                        .insert(provider, Setup::Failed("coqod isn't connected".into()));
                    cx.notify();
                    return;
                };
                let run = daemon
                    .read(cx)
                    .request::<RunAction>(RunActionParams::setup(provider.clone(), action.id));
                self.setup
                    .insert(provider.clone(), Setup::Running(action.label));
                cx.spawn(async move |this, cx| {
                    let result = run.await;
                    this.update(cx, |this, cx| {
                        match result {
                            Ok(info) => {
                                this.setup.remove(&provider);
                                match this.providers.iter_mut().find(|p| p.id == info.id) {
                                    Some(p) => *p = info,
                                    None => this.providers.push(info),
                                }
                                this.load_providers(cx);
                            }
                            Err(e) => {
                                this.setup.insert(provider, Setup::Failed(e.to_string()));
                            }
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
                cx.notify();
                return;
            }
            ProviderActionRun::ChatCommand { .. } => return,
        };
        window.dispatch_action(Box::new(RunInTerminal { program, args }), cx);
    }

    /// Replace the chat's empty session with a new one on `provider`.
    fn switch_provider(&mut self, provider: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_switch_provider() {
            return;
        }
        let Some(info) = self.info.clone() else {
            return;
        };
        if info.provider == provider {
            return;
        }
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let target = self.providers.iter().find(|p| p.id == provider);
        let name = target.map_or_else(|| provider.clone(), |p| p.name.clone());
        let help = sign_in_help(target);
        let sign_in = target.and_then(|p| p.status.as_ref()?.sign_in.clone());
        self.switching = true;
        self.error = None;
        let carry = self.latest_info(cx).and_then(|i| i.skeleton_mode);
        let carry_walkthrough = self.latest_info(cx).and_then(|i| i.walkthrough_mode);
        let create = daemon.read(cx).request::<Create>(CreateSessionParams {
            provider,
            cwd: info.cwd,
            workspace: info.workspace,
            title: None,
            mode: None,
            from: None,
            parent: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            this.update_in(cx, |this, window, cx| {
                this.switching = false;
                match result {
                    Ok(info) => {
                        this.replace_session(info, window, cx);
                        // The chat's own skeleton choice goes with it.
                        if let Some(mode) = carry {
                            this.set_skeleton_mode(mode, cx);
                        }
                        if let Some(mode) = carry_walkthrough {
                            this.set_walkthrough_mode(mode, cx);
                        }
                    }
                    Err(e) if e.code() == Some(app_codes::AUTH_REQUIRED) => {
                        let text = format!("{name} needs you to sign in. {help}");
                        this.error_sign_in = sign_in.map(|a| (text.clone(), a));
                        this.error = Some(text);
                    }
                    Err(e) => this.error = Some(format!("Couldn't switch to {name}: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Show `info`'s session in this tab instead, and close the old one.
    fn replace_session(&mut self, info: SessionInfo, window: &mut Window, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.session, info.id.clone());
        if let Some(daemon) = Self::daemon(cx) {
            let close = daemon
                .read(cx)
                .request::<Close>(SessionParams { session: old });
            self.spawn_request(close, "Couldn't close the empty chat", cx);
        }
        self.transcript = Transcript::default();
        self.expanded.clear();
        self.list.reset(0);
        self.popover = None;
        self.provider_name = self
            .providers
            .iter()
            .find(|p| p.id == info.provider)
            .map(|p| p.name.clone());
        self.info = Some(info.clone());
        if let Some(list) = ChatList::global(cx) {
            list.update(cx, |l, cx| l.upsert(info, cx));
        }
        self.sync_capture(cx);
        self.follow(cx);
        // The tab's key changed: save the layout.
        window.dispatch_action(Box::new(SessionSwitched), cx);
    }

    /// Open (or close) a dropdown.
    fn toggle_menu(&mut self, menu: Popover, window: &mut Window, cx: &mut Context<Self>) {
        let same = self.popover.as_ref().is_some_and(|p| p.same_menu(&menu));
        self.popover = (!same).then_some(menu);
        self.reveal_selected(cx);
        self.sync_capture(cx);
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Scroll an open dropdown so its selected row shows.
    fn reveal_selected(&self, _cx: &App) {
        let Some(menu) = self.popover.as_ref().filter(|p| p.is_menu()) else {
            return;
        };
        self.menu_scroll.scroll_to_item(menu.selected());
    }

    /// Scroll the open submenu so its highlighted value shows.
    fn reveal_sub(&self, cx: &App) {
        let Some(menu) = self.popover.as_ref().filter(|p| p.has_items()) else {
            return;
        };
        let Some(at) = menu.sub() else {
            return;
        };
        // The group headings are rows of the list too.
        let rows = self.submenu_rows(menu, menu.selected(), cx);
        self.sub_scroll
            .scroll_to_item(at + labels_through(&rows, at));
    }
}

// ---- rendering -------------------------------------------------------------------

/// `text` with the bytes at `positions` (offsets into `text` plus `offset`)
/// in `color`.
fn highlighted(text: &str, offset: usize, positions: &[usize], color: Hsla) -> StyledText {
    let style = HighlightStyle {
        color: Some(color),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let ranges: Vec<(Range<usize>, HighlightStyle)> = positions
        .iter()
        .filter_map(|&p| {
            let p = p.checked_sub(offset)?;
            let len = text.get(p..)?.chars().next()?.len_utf8();
            Some((p..p + len, style))
        })
        .collect();
    StyledText::new(text.to_owned()).with_highlights(ranges)
}

/// The first row to show so that `selected` is visible.
fn window_start(selected: usize) -> usize {
    (selected + 1).saturating_sub(VISIBLE)
}

/// A toggle row's on/off switch: the shared 30 × 18 switch (22 px high, so
/// it fits the 26 px menu row). The row takes the click.
fn switch(key: &str, on: bool, cx: &App) -> AnyElement {
    coqo_ui::widgets::switch(
        SharedString::from(format!("chat-config-switch-{key}")),
        on,
        cx,
    )
    .into_any_element()
}

/// A menu row's detail beside its name, on the same line: muted, ending in
/// an ellipsis when it has no room, the whole text in the row's tooltip.
fn menu_detail(detail: String, color: Hsla) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_color(color)
        .child(detail)
        .into_any_element()
}

impl ChatTab {
    fn render_row(
        &self,
        id: SharedString,
        ix: usize,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement
    + coqo_ui::gpui::ParentElement
    + coqo_ui::gpui::Styled
    + coqo_ui::gpui::StatefulInteractiveElement
    + use<> {
        let p = cx.tokens().palette.clone();
        // The shared 26 px menu row: one line, never squeezed in a
        // scrolling menu (#1212).
        menu_item(coqo_ui::gpui::ElementId::Name(id), cx)
            .test_support()
            .when(selected, |d| d.bg(p.surface_selected.hsla()))
            .on_click(cx.listener(move |this, _, window, cx| this.pick(ix, window, cx)))
    }

    fn render_hint(&self, text: impl Into<SharedString>, cx: &App) -> AnyElement {
        let t = cx.tokens();
        div()
            .px(px(12.))
            .pt(px(4.))
            .pb(px(8.))
            .text_size(t.metrics.text_label)
            .text_color(t.palette.text_subtle.hsla())
            .child(text.into())
            .into_any_element()
    }

    /// The @-mention or slash-command popover, above the composer.
    fn render_completion(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let card = popup("chat-completion", cx)
            .when_some(coqo_ui::popup::room(110., cx), |d, h| d.max_h(h))
            .test_support()
            .w_full()
            .text_size(m.text_sm);
        let card = match self.popover.as_ref()? {
            Popover::Mention {
                matches, selected, ..
            } => {
                let mut list = div().flex().flex_col().px(px(2.));
                let start = window_start(*selected);
                for (ix, fm) in matches.iter().enumerate().skip(start).take(VISIBLE) {
                    let display = &fm.file.display;
                    let name_at = display.rfind('/').map_or(0, |i| i + 1);
                    let name = &display[name_at..];
                    let dir = display[..name_at].trim_end_matches('/');
                    list = list.child(
                        self.render_row(
                            format!("chat-mention-option-{ix}").into(),
                            ix,
                            ix == *selected,
                            cx,
                        )
                        .child(glyph::render(name, cx))
                        .child(
                            div()
                                .flex_none()
                                .text_color(p.text.hsla())
                                .child(highlighted(name, name_at, &fm.positions, p.sage.hsla())),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p.text_subtle.hsla())
                                .child(highlighted(dir, 0, &fm.positions, p.text_muted.hsla())),
                        ),
                    );
                }
                let status = if matches.is_empty() && self.files.loading {
                    Some("Indexing the workspace…")
                } else if matches.is_empty() {
                    Some("No files match")
                } else {
                    None
                };
                card.child(
                    div()
                        .px(px(12.))
                        .pt(px(8.))
                        .pb(px(2.))
                        .child(section_label("Files", cx)),
                )
                .child(list)
                .children(status.map(|s| {
                    div()
                        .id("chat-completion-empty")
                        .test_support()
                        .px(px(12.))
                        .pb(px(8.))
                        .text_color(p.text_subtle.hsla())
                        .child(s)
                }))
                .when(self.files.truncated, |d| {
                    d.child(self.render_hint("Only the first 20,000 files are searched", cx))
                })
            }
            Popover::Command {
                matches, selected, ..
            } => {
                let mut list = div().flex().flex_col().px(px(2.));
                let start = window_start(*selected);
                for (ix, c) in matches.iter().enumerate().skip(start).take(VISIBLE) {
                    list = list.child(
                        self.render_row(
                            format!("chat-command-option-{ix}").into(),
                            ix,
                            ix == *selected,
                            cx,
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(m.font_mono.clone())
                                .text_color(p.text.hsla())
                                .child(format!("/{}", c.name)),
                        )
                        .children(c.input_hint.clone().map(|h| {
                            div()
                                .flex_none()
                                .font_family(m.font_mono.clone())
                                .text_color(p.text_subtle.hsla())
                                .child(h)
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p.text_muted.hsla())
                                .child(c.description.clone()),
                        ),
                    );
                }
                card.child(
                    div()
                        .px(px(12.))
                        .pt(px(8.))
                        .pb(px(2.))
                        .child(section_label("Commands and skills", cx)),
                )
                .child(list)
                .when(matches.is_empty(), |d| {
                    d.child(
                        div()
                            .id("chat-completion-empty")
                            .test_support()
                            .px(px(12.))
                            .pb(px(8.))
                            .text_color(p.text_subtle.hsla())
                            .child("No command matches"),
                    )
                })
            }
            _ => return None,
        };
        Some(
            deferred(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(relative(1.))
                    .pb(px(8.))
                    .child(card),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// The setup of a provider that isn't ready, in the agent dropdown: its
    /// buttons or its progress, on the provider's row, and why it failed,
    /// under the row (the user must act on it, so it is on screen).
    fn render_setup(
        &self,
        provider: &ProviderInfo,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Option<AnyElement>) {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut inline = Vec::new();
        let setup = self.setup.get(&provider.id);
        if let Some(Setup::Running(label)) = setup {
            inline.push(
                div()
                    .id(format!("chat-provider-setup-running-{}", provider.id))
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(spinner(
                        format!("chat-provider-setup-spinner-{}", provider.id),
                        px(11.),
                        p.text_muted.hsla(),
                    ))
                    .child(format!("{label}…"))
                    .into_any_element(),
            );
        } else {
            let actions = provider
                .status
                .iter()
                .flat_map(|s| s.actions.iter())
                .filter(|a| !matches!(a.run, ProviderActionRun::ChatCommand { .. }));
            for action in actions {
                let (id, pid, a) = (action.id.clone(), provider.id.clone(), action.clone());
                let tip = action.description.clone();
                inline.push(
                    small_button(
                        format!("chat-provider-action-{}-{id}", provider.id),
                        action.label.clone(),
                        ButtonKind::Primary,
                        cx,
                    )
                    .test_support()
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |_, cx| tooltip(tip.clone(), cx))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.run_setup(pid.clone(), a.clone(), window, cx);
                    }))
                    .into_any_element(),
                );
            }
        }
        let failed = match setup {
            Some(Setup::Failed(error)) => Some(
                div()
                    .id(format!("chat-provider-setup-error-{}", provider.id))
                    .test_support()
                    .flex_none()
                    .mx(px(4.))
                    .pl(px(30.))
                    .pr(px(8.))
                    .pb(px(4.))
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .child(error.clone())
                    .into_any_element(),
            ),
            _ => None,
        };
        (inline, failed)
    }

    /// A dropdown above its chip.
    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let popover_state = self.popover.as_ref().filter(|p| p.is_menu())?;
        let selected = popover_state.selected();
        let mut card = popup("chat-menu", cx)
            .when_some(coqo_ui::popup::room(110., cx), |d, h| d.max_h(h))
            .test_support()
            .w(px(300.))
            .py(px(4.))
            .text_size(m.text_sm);
        // The open submenu, beside the card.
        let mut sub_el: Option<AnyElement> = None;
        // At most about seven rows with descriptions, then it scrolls.
        let mut list = div()
            .id("chat-menu-list")
            .flex()
            .flex_col()
            .px(px(2.))
            .max_h(px(360.))
            .overflow_y_scroll()
            .track_scroll(&self.menu_scroll);
        // One 26 px line: the check, the name, its detail muted beside it
        // (the whole detail in the tooltip), then any setup controls.
        let row = |id: String,
                   ix: usize,
                   current: bool,
                   enabled: bool,
                   name: String,
                   detail: Option<String>,
                   extra: Vec<AnyElement>,
                   this: &Self,
                   cx: &mut Context<Self>| {
            let tip = detail
                .clone()
                .map(|d| SharedString::from(format!("{name}\n{d}")));
            this.render_row(id.into(), ix, ix == selected, cx)
                .when(!enabled, |d| d.cursor_default())
                .when_some(tip, |d, tip| {
                    d.tooltip(move |_, cx| tooltip(tip.clone(), cx))
                })
                .child(div().w(px(14.)).flex_none().when(current, |d| {
                    d.child(icon(Icon::Check, px(13.), p.sage.hsla()))
                }))
                .child(
                    div()
                        .flex_none()
                        .text_color(p.text.hsla())
                        .when(!enabled, |d| d.opacity(0.55))
                        .child(name),
                )
                .child(menu_detail(
                    detail.unwrap_or_default(),
                    p.text_subtle.hsla(),
                ))
                .children(extra)
        };
        match popover_state {
            Popover::Provider { .. } => {
                let current = self.info.as_ref().map(|i| i.provider.clone());
                for (ix, provider) in self.providers.iter().enumerate() {
                    let detail = if provider.available {
                        provider.description.clone()
                    } else {
                        let status = provider.status.as_ref();
                        Some(
                            status
                                .and_then(|s| s.message.clone())
                                .unwrap_or_else(|| format!("{} isn't set up yet", provider.name)),
                        )
                    };
                    let (setup, failed) = if provider.available {
                        (Vec::new(), None)
                    } else {
                        self.render_setup(provider, cx)
                    };
                    list = list.child(row(
                        format!("chat-provider-option-{}", provider.id),
                        ix,
                        current.as_deref() == Some(provider.id.as_str()),
                        provider.available,
                        provider.name.clone(),
                        detail,
                        setup,
                        self,
                        cx,
                    ));
                    list = list.children(failed);
                }
                card = card.child(list).child(
                    self.render_hint("Applies to this chat until you send the first message", cx),
                );
            }
            Popover::Model { .. } | Popover::Session { .. } => {
                let items = self.menu_items(popover_state, cx);
                let session = matches!(popover_state, Popover::Session { .. });
                if session {
                    card = card.w(px(340.));
                }
                let defaults = session.then(|| self.mode_defaults(cx));
                let default_tip = |key: &str| -> Option<SharedString> {
                    let (skeleton, walkthrough) = defaults.as_ref()?;
                    match key {
                        "skeleton" => Some(skeleton.clone().into()),
                        "walkthrough" => Some(walkthrough.clone().into()),
                        _ => None,
                    }
                };
                for (ix, item) in items.iter().enumerate() {
                    list = list.child(match item {
                        MenuItem::Toggle(r) => {
                            let tip = r.detail.clone();
                            self.render_row(
                                format!("chat-config-{}", r.key).into(),
                                ix,
                                ix == selected,
                                cx,
                            )
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    this.hover_item(ix, cx);
                                }
                            }))
                            .when_some(tip, |d, tip| {
                                d.tooltip(move |_, cx| tooltip(tip.clone(), cx))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(p.text.hsla())
                                    .child(r.title.clone()),
                            )
                            .child(switch(&r.key, r.current, cx))
                            .into_any_element()
                        }
                        MenuItem::Submenu {
                            key, title, value, ..
                        } => self
                            .render_row(
                                format!("chat-menu-item-{key}").into(),
                                ix,
                                ix == selected,
                                cx,
                            )
                            .when_some(default_tip(key), |d, tip| {
                                d.tooltip(move |_, cx| tooltip(tip.clone(), cx))
                            })
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    this.hover_item(ix, cx);
                                }
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(p.text.hsla())
                                            .child(title.clone()),
                                    )
                                    .child(div().text_color(p.text_subtle.hsla()).child("·"))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(p.text_muted.hsla())
                                            .child(value.clone()),
                                    ),
                            )
                            .child(icon(Icon::ChevronRight, px(12.), p.text_muted.hsla()))
                            .into_any_element(),
                    });
                }
                // The submenu of the highlighted row, when open.
                let open_rows = popover_state
                    .sub()
                    .map(|at| (at, selected, self.submenu_rows(popover_state, selected, cx)));
                if let Some((at, item, rows)) = open_rows.filter(|(_, _, rows)| !rows.is_empty()) {
                    let mut values = div()
                        .id("chat-submenu-list")
                        .flex()
                        .flex_col()
                        .px(px(2.))
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .track_scroll(&self.sub_scroll);
                    let mut heading: Option<String> = None;
                    for (opt, r) in rows.iter().enumerate() {
                        // A group's name sits above its first value.
                        if r.section != r.title && heading.as_ref() != Some(&r.section) {
                            values = values.child(
                                div()
                                    .px(px(10.))
                                    .pt(px(if opt == 0 { 4. } else { 10. }))
                                    .pb(px(4.))
                                    .child(section_label(r.section.clone(), cx)),
                            );
                        }
                        heading = Some(r.section.clone());
                        let id = match &r.kind {
                            RowKind::Value { config, value } => {
                                format!("chat-config-option-{config}-{value}")
                            }
                            RowKind::Toggle { config, .. } => format!("chat-config-{config}"),
                            RowKind::Mode(mode) => format!("chat-mode-option-{mode}"),
                            RowKind::Skeleton(mode) => {
                                format!("chat-skeleton-option-{}", mode.as_str())
                            }
                            RowKind::Walkthrough(mode) => {
                                format!("chat-walkthrough-option-{}", mode.as_str())
                            }
                        };
                        let tip = r
                            .detail
                            .clone()
                            .map(|d| SharedString::from(format!("{}\n{d}", r.name)));
                        values = values.child(
                            menu_item(coqo_ui::gpui::ElementId::Name(id.into()), cx)
                                .test_support()
                                .when(Some(opt) == Some(at), |d| d.bg(p.surface_selected.hsla()))
                                .when_some(tip, |d, tip| {
                                    d.tooltip(move |_, cx| tooltip(tip.clone(), cx))
                                })
                                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    if *hovered {
                                        this.hover_option(opt, cx);
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_option(item, opt, window, cx);
                                }))
                                .child(div().w(px(14.)).flex_none().when(r.current, |d| {
                                    d.child(icon(Icon::Check, px(13.), p.sage.hsla()))
                                }))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(p.text.hsla())
                                        .child(r.name.clone()),
                                )
                                .child(menu_detail(
                                    r.detail.clone().unwrap_or_default(),
                                    p.text_subtle.hsla(),
                                )),
                        );
                    }
                    sub_el = Some(
                        popup("chat-submenu", cx)
                            .when_some(coqo_ui::popup::room(110., cx), |d, h| d.max_h(h))
                            .test_support()
                            .flex_none()
                            .w(px(SUBMENU_W))
                            .py(px(4.))
                            .text_size(m.text_sm)
                            .child(values)
                            .into_any_element(),
                    );
                }
                // Where the card is painted, for the side the submenu opens on.
                let geometry = self.menu_geometry.clone();
                card = card.relative().child(list).child(
                    canvas(
                        move |bounds, window, _| {
                            geometry.set(Some((bounds, f32::from(window.bounds().size.width))));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );
            }
            _ => return None,
        }
        // The submenu opens beside the card, on the side with room. When it
        // is on the left, the row shifts left by its width, so the card
        // stays where it is.
        let side = self
            .menu_geometry
            .get()
            .map_or(Side::Right, |(b, window_w)| {
                submenu_side(
                    f32::from(b.left()),
                    f32::from(b.right()),
                    window_w,
                    SUBMENU_W,
                )
            });
        let left = sub_el.is_some() && side == Side::Left;
        Some(
            deferred(
                div()
                    .absolute()
                    .left(if left { px(-SUBMENU_W) } else { px(0.) })
                    .bottom(relative(1.))
                    .pb(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .on_mouse_down_out(cx.listener(
                                |this, e: &coqo_ui::gpui::MouseDownEvent, _, cx| {
                                    this.closed_by = Some(e.position);
                                    this.close_popover(false, cx);
                                },
                            ))
                            .when(left, |d| d.children(sub_el.take()))
                            .child(card)
                            .when(!left, |d| d.children(sub_el.take())),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    /// A footer chip; `menu` makes it a dropdown trigger. `lead` is an icon
    /// before the label, `tip` the tooltip (the whole label, as the chip
    /// truncates it).
    fn render_chip(
        &self,
        id: impl Into<SharedString>,
        label: String,
        lead: Option<Icon>,
        menu: Option<Popover>,
        tip: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id: SharedString = id.into();
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let open = menu.as_ref().is_some_and(|menu| {
            self.popover
                .as_ref()
                .is_some_and(|open| open.same_menu(menu))
        });
        let chip = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .h(m.control_height_compact)
            .px(px(8.))
            .rounded(px(7.))
            .text_size(m.text_sm)
            .text_color(p.text.hsla())
            .when(open, |d| d.bg(p.surface_selected.hsla()))
            .hover(|s| s.bg(p.surface_selected.hsla()))
            .id(id)
            .test_support()
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .children(lead.map(|i| icon(i, px(13.), p.text_muted.hsla())))
            .when(!label.is_empty(), |d| {
                d.child(div().min_w_0().truncate().child(label))
            });
        let Some(menu) = menu else {
            return div().flex().min_w_0().child(chip).into_any_element();
        };
        div()
            .relative()
            .flex()
            .min_w_0()
            .child(
                chip.cursor_pointer()
                    .child(div().flex_none().child(icon(
                        Icon::ChevronDown,
                        px(12.),
                        p.text_muted.hsla(),
                    )))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &coqo_ui::gpui::MouseDownEvent, window, cx| {
                            // Keep the focus in the composer: the tab would take it.
                            cx.stop_propagation();
                            // The click that just closed this menu doesn't reopen it.
                            let closed: Option<Point<Pixels>> = this.closed_by.take();
                            if closed == Some(e.position) {
                                return;
                            }
                            this.toggle_menu(menu.clone(), window, cx);
                        }),
                    ),
            )
            .when(open, |d| d.children(self.render_menu(cx)))
            .into_any_element()
    }

    /// The agent chip's tooltip: its name, and where usage is billed.
    pub(crate) fn provider_tip(&self, provider: &str) -> String {
        match billing_label(&self.transcript) {
            Some(billing) => format!("{provider} · {billing}"),
            None => provider.to_owned(),
        }
    }

    /// The agent chip's tooltip as it shows now (tests).
    #[cfg(test)]
    pub fn agent_tip(&self) -> String {
        self.provider_tip(&self.provider_label())
    }

    /// Context use (#530): the meter, its numbers and the limit in the
    /// tooltip, a real charge beside it. It sits in the composer's footer row, in the
    /// right-hand group before the tool-calls toggle (#1234).
    pub(super) fn render_meter(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.tokens();
        let p = t.palette.clone();
        // Context use: the meter, its numbers in the tooltip. A real charge
        // stays in view.
        let tr = &self.transcript;
        let meter = self.meter(cx);
        let usage = usage_label(tr, &meter)?;
        {
            let tip = match context_tip(tr, &meter) {
                Some(tip) => format!("{usage}\n{tip}"),
                None => usage,
            };
            let fill = context_fill(tr, &meter).unwrap_or(0.);
            // Sand past 80%, rose past 92% of the limit: agents compact or
            // stop near it.
            let color = if fill > 0.92 {
                p.rose.hsla()
            } else if fill > 0.8 {
                p.sand.hsla()
            } else {
                p.text_subtle.hsla()
            };
            Some(
                div()
                    .id("chat-usage")
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .h(cx.tokens().metrics.control_height_compact)
                    .px(px(4.))
                    .text_color(p.text_subtle.hsla())
                    .child(
                        div()
                            .id("chat-context-bar")
                            .test_support()
                            .flex_none()
                            .w(px(28.))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(p.surface_strong.hsla())
                            .child(div().h_full().w(relative(fill)).rounded(px(2.)).bg(color)),
                    )
                    .children(
                        cost_label(tr).map(|cost| {
                            div().id("chat-cost").test_support().flex_none().child(cost)
                        }),
                    )
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                    .into_any_element(),
            )
        }
    }

    pub(super) fn render_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        if self.is_closed() || self.transcript.ended.is_some() {
            return self.render_finished(cx);
        }
        if let Some(terminal) = self.cli_terminal(cx) {
            return self.render_in_terminal(terminal, cx);
        }
        let provider = if self.switching {
            "Switching…".to_owned()
        } else {
            self.provider_label()
        };
        let provider_menu = self.can_switch_provider().then(|| Popover::Provider {
            selected: self
                .info
                .as_ref()
                .and_then(|i| self.providers.iter().position(|p| p.id == i.provider))
                .unwrap_or(0),
        });
        let tr = &self.transcript;
        // Where usage is billed is in the agent's tooltip; signed out stays
        // in view.
        let billing = billing_label(tr);
        let provider_tip = self.provider_tip(&provider);
        // The agent, then its model and effort: one group, each with its
        // own control.
        let mut group = div()
            .id("chat-agent-group")
            .test_support()
            .flex()
            .items_center()
            .min_w_0()
            // Ghost controls side by side, no frame round them, as the
            // boards (#1223).
            .gap(px(4.))
            .child(self.render_chip(
                "chat-provider",
                provider,
                None,
                provider_menu,
                provider_tip,
                cx,
            ));
        // The model and the settings that go with it, in one menu.
        if let Some(label) = self.model_chip_label() {
            group = group.child(self.render_chip(
                "chat-config",
                label.clone(),
                None,
                Some(Popover::Model {
                    selected: 0,
                    sub: None,
                }),
                label,
                cx,
            ));
        } else if let Some(model) = tr.usage.as_ref().and_then(|u| u.model.clone()) {
            // Without a model option the model is a label, from usage reports.
            group = group.child(
                div()
                    .id("chat-model")
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .px(px(8.))
                    .child(model),
            );
        }
        // One row that never wraps: its chips truncate instead.
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(group);
        // Toggles, the mode, walkthrough mode and the skeleton mode, in
        // another. The mode stays in view as the button's label.
        let badge = self.mode_badge().unwrap_or_default();
        let tip = if badge.is_empty() {
            "Session settings".to_owned()
        } else {
            format!("Session settings · {badge}")
        };
        row = row.child(self.render_chip(
            "chat-session",
            badge,
            Some(Icon::SlidersHorizontal),
            Some(Popover::Session {
                selected: 0,
                sub: None,
            }),
            tip,
            cx,
        ));
        if let Some(billing) = billing.filter(|_| signed_out(tr)) {
            row = row.child(
                div()
                    .id("chat-billing")
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .text_color(p.text_subtle.hsla())
                    .child(billing),
            );
        }
        row = row.child(div().flex_1());
        row = row.children(self.render_meter(cx));
        row = row.child(self.render_tool_toggle(cx));
        row = row.children(self.render_cli_button(cx));
        row = if tr.running {
            row.child(
                button_frame(ButtonKind::Raised, false, cx)
                    .px(px(14.))
                    .id("chat-stop")
                    .test_support()
                    .child(icon(Icon::Square, px(11.), p.text.hsla()))
                    .child("Stop")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
        } else if self.sending {
            row.child(
                button_frame(ButtonKind::Primary, false, cx)
                    .px(px(14.))
                    .id("chat-sending")
                    .test_support()
                    .cursor_default()
                    .opacity(0.8)
                    .child(spinner("chat-send-spinner", px(12.), primary_text(cx)))
                    .child("Sending"),
            )
        } else {
            row.child(
                button_frame(ButtonKind::Primary, false, cx)
                    .px(px(14.))
                    .id("chat-send")
                    .test_support()
                    .child("Send")
                    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
            )
        };
        let completion = self.render_completion(cx);
        let status = self.render_status(cx);
        let card = div()
            .id("chat-composer")
            .test_support()
            .relative()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .rounded_b(px(COMPOSER_RADIUS))
            .bg(p.surface.hsla())
            .text_size(px(13.5))
            .border_1()
            .border_color(if self.dropping_files() {
                p.blue.alpha(0.6)
            } else {
                coqo_ui::gpui::transparent_black()
            })
            .drag_over::<crate::files::tree::DraggedEntry>({
                let color = p.blue.alpha(0.6);
                move |s, _, _, _| s.border_color(color)
            })
            .children(self.render_image_chips(cx))
            .child(self.composer.clone())
            .child(row)
            .children(completion);
        // The status strip and the composer are one card (#1285).
        div()
            .id("chat-composer-card")
            .test_support()
            .relative()
            .flex()
            .flex_col()
            .child(status)
            .child(card)
            // While the agent works, the top border breathes (#1113, #1144):
            // a 2 px border on an overlay with the card's own outline and
            // radius, so it runs along the top edge (the status strip's,
            // #1285) and round both top corners, thinning out down the
            // sides. Only its opacity animates: no layout per frame.
            .when(self.state(cx) == AgentState::Working, |d| {
                d.child(
                    div()
                        .id("chat-working-border")
                        .test_support()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .rounded(px(COMPOSER_RADIUS))
                        .border_t_2()
                        .border_color(p.blue.hsla())
                        .with_animation(
                            "chat-working-border-pulse",
                            Animation::new(std::time::Duration::from_millis(2600))
                                .repeat()
                                .with_easing(pulsating_between(0.1, 0.9)),
                            |d, delta| d.opacity(delta),
                        ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(title: &str, section: &str) -> MenuRow {
        MenuRow {
            kind: RowKind::Mode("m".into()),
            key: "k".into(),
            title: title.into(),
            section: section.into(),
            name: "n".into(),
            detail: None,
            current: false,
        }
    }

    #[test]
    fn scrolling_counts_only_the_headings_the_submenu_draws() {
        // Ungrouped values (section == title) have no heading.
        let plain = [row("Model", "Model"), row("Model", "Model")];
        assert_eq!(labels_through(&plain, 0), 0);
        assert_eq!(labels_through(&plain, 1), 0);
        // A named group's first row has one.
        let grouped = [
            row("Model", "Fast"),
            row("Model", "Fast"),
            row("Model", "Deep"),
        ];
        assert_eq!(labels_through(&grouped, 0), 1);
        assert_eq!(labels_through(&grouped, 1), 1);
        assert_eq!(labels_through(&grouped, 2), 2);
    }

    #[test]
    fn a_submenu_opens_on_the_side_with_room() {
        // Room on the right.
        assert_eq!(submenu_side(300., 600., 1000., 260.), Side::Right);
        // None there, room on the left.
        assert_eq!(submenu_side(300., 600., 700., 260.), Side::Left);
        // Room nowhere: the roomier side.
        assert_eq!(submenu_side(100., 400., 500., 260.), Side::Right);
        assert_eq!(submenu_side(200., 700., 800., 260.), Side::Left);
    }

    #[test]
    fn effort_s_default_row_says_what_it_means() {
        let options = coqo_agents::testing::test_config_options();
        let effort = options.iter().find(|o| o.id == "effort").unwrap();
        assert_eq!(
            effort_default_detail(effort, "default").as_deref(),
            Some("The agent's own setting, else the model's default")
        );
        assert_eq!(effort_default_detail(effort, "high"), None);
        // Only effort's: a `default` mode or model is the agent's to explain.
        let model = options.iter().find(|o| o.id == "model").unwrap();
        assert_eq!(effort_default_detail(model, "default"), None);
    }

    #[test]
    fn the_context_shows_its_fill_and_never_a_made_up_threshold() {
        use super::super::{Meter, context_fill, context_tip, usage_label};
        let mut t = Transcript::default();
        let none = Meter::new(&t, None);
        assert_eq!(usage_label(&t, &none), None);
        t.usage = Some(coqo_protocol::methods::agents::Usage {
            used_tokens: Some(124_000),
            context_size: Some(200_000),
            ..Default::default()
        });
        // Nothing set (or empty): the window the agent reports.
        for setting in [None, Some(""), Some("100%")] {
            let meter = Meter::new(&t, setting);
            assert_eq!(context_fill(&t, &meter), Some(0.62));
            assert_eq!(usage_label(&t, &meter).as_deref(), Some("62% of 200k"));
            let tip = context_tip(&t, &meter).unwrap();
            assert!(tip.starts_with("124k of 200k tokens in context"), "{tip}");
            assert!(
                tip.contains("the context window the agent reports"),
                "{tip}"
            );
            assert!(!tip.contains('%'), "no threshold is reported: {tip}");
            assert!(!tip.contains("Claude"), "any agent's meter (#604): {tip}");
        }
        // Without the size, the tokens only.
        t.usage.as_mut().unwrap().context_size = None;
        let meter = Meter::new(&t, None);
        assert_eq!(context_fill(&t, &meter), None);
        assert_eq!(usage_label(&t, &meter).as_deref(), Some("124k tokens"));
    }

    #[test]
    fn the_context_measures_to_the_auto_compact_setting() {
        use super::super::{Meter, context_fill, context_tip, usage_label};
        let mut t = Transcript::default();
        t.usage = Some(coqo_protocol::methods::agents::Usage {
            used_tokens: Some(124_000),
            context_size: Some(1_000_000),
            ..Default::default()
        });
        // A percent of the window.
        let meter = Meter::new(&t, Some("20%"));
        assert_eq!(context_fill(&t, &meter), Some(0.62));
        assert_eq!(usage_label(&t, &meter).as_deref(), Some("62% of 200k"));
        let tip = context_tip(&t, &meter).unwrap();
        assert_eq!(
            tip,
            "124k of 200k tokens before auto-compaction. Limit: auto-compact at 20% of the \
             1M window, from Settings › Agents."
        );
        // Tokens.
        let meter = Meter::new(&t, Some("248000"));
        assert_eq!(usage_label(&t, &meter).as_deref(), Some("50% of 248k"));
        let tip = context_tip(&t, &meter).unwrap();
        assert!(
            tip.contains("auto-compact at 248k of the 1M window"),
            "{tip}"
        );
        // Past it, full until the agent compacts.
        t.usage.as_mut().unwrap().used_tokens = Some(270_000);
        assert_eq!(context_fill(&t, &meter), Some(1.0));
        assert_eq!(usage_label(&t, &meter).as_deref(), Some("100% of 248k"));
        // Text that is not a limit: the window, and the tooltip says why.
        let meter = Meter::new(&t, Some("lots"));
        assert_eq!(usage_label(&t, &meter).as_deref(), Some("27% of 1M"));
        let tip = context_tip(&t, &meter).unwrap();
        assert!(
            tip.contains("the context window the agent reports"),
            "{tip}"
        );
        assert!(
            tip.ends_with(
                "Auto-compact at: `lots` is not a percent (80%) or a token count (160000, 160k)."
            ),
            "{tip}"
        );
    }

    #[test]
    fn a_compaction_reads_as_context_compacted() {
        use super::super::tool_title;
        use coqo_protocol::methods::agents::{ToolCall, ToolCallId, ToolCallStatus, ToolKind};
        let mut call = ToolCall {
            id: ToolCallId("c".into()),
            title: "Compact conversation".into(),
            name: None,
            kind: ToolKind::Think,
            status: ToolCallStatus::InProgress,
            content: vec![],
            locations: vec![],
            raw_input: None,
            raw_output: None,
            ..Default::default()
        };
        assert_eq!(tool_title(&call), "Compacting the context…");
        call.status = ToolCallStatus::Completed;
        assert_eq!(tool_title(&call), "Context compacted");
        call.title = "Read".into();
        assert_eq!(tool_title(&call), "Read");
    }

    #[test]
    fn triggers_find_the_word_at_the_cursor() {
        assert_eq!(
            mention_trigger("see @ma", 7, &[]),
            Some((4..7, "ma".into()))
        );
        assert_eq!(mention_trigger("@", 1, &[]), Some((0..1, String::new())));
        assert_eq!(
            mention_trigger("a@b", 3, &[]),
            None,
            "an email isn't a mention"
        );
        assert_eq!(mention_trigger("@ma x", 5, &[]), None);
        assert_eq!(command_trigger("/rev", 4), Some((0..4, "rev".into())));
        assert_eq!(command_trigger("/review now", 3), Some((0..7, "re".into())));
        assert_eq!(command_trigger("/review now", 9), None);
        assert_eq!(command_trigger("x /a", 4), None);
    }

    #[test]
    fn commands_match_by_prefix_first() {
        let cmd = |name: &str| AvailableCommand {
            name: name.into(),
            description: String::new(),
            input_hint: None,
        };
        let commands = [
            cmd("compact"),
            cmd("review"),
            cmd("pr-comments"),
            cmd("context"),
        ];
        let names: Vec<_> = match_commands(&commands, "co")
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names[..2], ["compact", "context"]);
        assert_eq!(match_commands(&commands, "").len(), 4);
    }

    #[test]
    fn uris_round_trip() {
        let uri = file_uri("/home/me/my project/a#b.rs");
        assert_eq!(uri, "file:///home/me/my%20project/a%23b.rs");
        assert_eq!(uri_path(&uri).unwrap(), "/home/me/my project/a#b.rs");
    }

    #[test]
    fn a_recalled_prompt_gets_its_chips_back() {
        let content = [
            ContentBlock::text("compare @src/a.rs with @b.rs, mail me@x.org"),
            ContentBlock::ResourceLink {
                uri: "file:///p/src/a.rs".into(),
                name: "a.rs".into(),
                mime_type: None,
                size: None,
            },
            ContentBlock::Resource {
                uri: "file:///p/b.rs".into(),
                mime_type: None,
                text: "fn b() {}".into(),
            },
        ];
        let (text, spans) = recall_content(&content);
        assert_eq!(text, "compare @src/a.rs with @b.rs, mail me@x.org");
        let got: Vec<_> = spans
            .iter()
            .map(|s| (s.range.clone(), s.mention.id.to_string()))
            .collect();
        assert_eq!(got, [(8..17, "file:///p/src/a.rs".to_owned())]);
    }

    #[test]
    fn prompt_blocks_link_or_embed() {
        let blocks = prompt_blocks(
            "look",
            Vec::new(),
            vec![
                Attachment {
                    uri: "file:///p/a.rs".into(),
                    name: "a.rs".into(),
                    size: Some(3),
                    text: None,
                },
                Attachment {
                    uri: "file:///p/b.rs".into(),
                    name: "b.rs".into(),
                    size: Some(3),
                    text: Some("b()".into()),
                },
            ],
        );
        assert_eq!(blocks.len(), 3);
        assert!(matches!(&blocks[1], ContentBlock::ResourceLink { name, .. } if name == "a.rs"));
        assert!(matches!(&blocks[2], ContentBlock::Resource { text, .. } if text == "b()"));
    }

    #[test]
    fn images_go_first_and_an_image_needs_no_text() {
        let image = ContentBlock::image_ref("image/png", "ab");
        let blocks = prompt_blocks("look", vec![image.clone()], Vec::new());
        assert_eq!(blocks, [image.clone(), ContentBlock::text("look")]);
        assert_eq!(prompt_blocks("", vec![image.clone()], Vec::new()), [image]);
    }
}
