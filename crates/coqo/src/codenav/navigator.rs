// SPDX-License-Identifier: Apache-2.0

//! A window's navigator (#451): asks the daemon where to go, opens the
//! answer, keeps the history, and draws the picker, the "Finding…" chip and
//! the notices over the workbench.

use coqo_ui::popup::popup;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use coqo_protocol::methods::{
    codes,
    lsp::{self as lspm, AtParams, Location, NavResult, ReferencesParams, ServerProblem, Target},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, Dock},
    gpui::{
        AnyElement, AnyWindowHandle, App, AppContext as _, AsyncWindowContext, Context, Entity,
        EventEmitter, FocusHandle, Focusable, FontWeight, Global, InteractiveElement as _,
        IntoElement, KeyDownEvent, ParentElement as _, Pixels, Point, Render, ScrollHandle,
        SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity,
        Window, deferred, div, px,
    },
    slots::{Slot, Slots},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, popover},
};

use super::{
    NavKind, Origin, display_parts, fallback,
    history::{Doc, NavHistory, Place},
    language_of,
    peek::{self, Peek, PeekEvent},
    readonly, results,
    source::{self, AnsweredBy, Route, Why},
};
use crate::{
    daemon::{Daemon, DaemonError},
    files::editor::FileEditor,
    shell::Shell,
    workspace::Workspaces,
};

/// The picker's key context.
pub const OVERLAY_CONTEXT: &str = "NavigationPicker";
/// Nothing shows for a request answered within this long.
pub const QUIET_FOR: Duration = Duration::from_millis(100);
/// How long a server that runs but isn't Ready (starting, loading the
/// project) is waited for before the index answers instead (ADR 0056).
pub const LOADING_WAIT: Duration = Duration::from_secs(3);
/// How long a notice stays.
const NOTICE_FOR: Duration = Duration::from_secs(8);
/// How many rows the picker shows before it scrolls.
const PICKER_ROWS: f32 = 10.;
const ROW_HEIGHT: f32 = 44.;
const OVERLAY_WIDTH: f32 = 600.;

pub(super) fn init(cx: &mut App) {
    Slots::register(cx, Slot::StatusBarStart, "nav-source", 30, status_item);
}

/// The status bar's "who answered" chips, by window.
#[derive(Default)]
struct StatusViews(Vec<(AnyWindowHandle, Entity<SourceStatus>)>);

impl Global for StatusViews {}

/// The status bar's chip saying who answered the window's last navigation
/// request that found something (#620): a jump has no list to say it on.
struct SourceStatus {
    nav: WeakEntity<Navigator>,
    _observe: Subscription,
}

/// The status bar's item in `window`.
fn status_item(window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(nav) = Navigator::for_window(window, cx) else {
        return div().into_any_element();
    };
    let handle = window.window_handle();
    let open = cx.windows();
    let views = cx.default_global::<StatusViews>();
    views.0.retain(|(h, _)| *h == handle || open.contains(h));
    if let Some((_, view)) = views.0.iter().find(|(h, _)| *h == handle) {
        return view.clone().into_any_element();
    }
    let view = cx.new(|cx| SourceStatus {
        nav: nav.downgrade(),
        _observe: cx.observe(&nav, |_, _, cx| cx.notify()),
    });
    cx.default_global::<StatusViews>()
        .0
        .push((handle, view.clone()));
    view.into_any_element()
}

impl Render for SourceStatus {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self
            .nav
            .upgrade()
            .and_then(|nav| nav.read(cx).last_source().cloned());
        match last {
            Some((kind, source)) => source::chip("status-nav-source", &source, kind, cx),
            None => div().into_any_element(),
        }
    }
}

/// The navigators, by window.
#[derive(Default)]
struct Navigators(Vec<(AnyWindowHandle, WeakEntity<Navigator>)>);

impl Global for Navigators {}

/// A short message over the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavNotice {
    pub text: SharedString,
    /// Offer to turn intellisense on (the ⚡ bolt).
    pub bolt: bool,
}

/// What the navigator shows over the workbench.
enum Overlay {
    Picker(Entity<Picker>, #[allow(dead_code)] Subscription),
    Notice(NavNotice),
    /// A peek, and where its top left goes.
    Peek(
        Entity<Peek>,
        #[allow(dead_code)] Subscription,
        Point<Pixels>,
    ),
}

/// A window's navigation.
pub struct Navigator {
    /// Its window: tabs open in the window's dock ([`Shell::dock_of`]).
    window: AnyWindowHandle,
    history: NavHistory,
    last_edit: Option<Place>,
    /// Bumped per request; an answer to an older one is dropped.
    generation: u64,
    /// A request slower than [`QUIET_FOR`] is in flight.
    busy: Option<NavKind>,
    /// A definition request is a peek, shown here.
    peek_at: Option<Point<Pixels>>,
    /// The request in flight is for the usages of the declaration that was
    /// asked for its definition (#1036).
    usages: bool,
    overlay: Option<Overlay>,
    _request: Option<Task<()>>,
    _busy_timer: Option<Task<()>>,
    _notice_timer: Option<Task<()>>,
    /// Who answered the last request that found something, for the status
    /// bar (#620).
    last_source: Option<(NavKind, AnsweredBy)>,
}

impl std::fmt::Debug for Navigator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Navigator")
            .field("history", &self.history)
            .field("busy", &self.busy)
            .finish_non_exhaustive()
    }
}

/// A request's outcome, before it is shown.
enum Answer {
    /// The language server's answer (the symbol's own definition left out
    /// of a definition), the servers that failed, and what the language's
    /// server says keeps it from working (its bolt row's message).
    Server {
        locations: Vec<Location>,
        problems: Vec<ServerProblem>,
        said: Option<String>,
    },
    /// The symbol index's answer, if it has one; why the server didn't
    /// answer, and the errors of a Ready server that failed the request.
    Index {
        found: Option<fallback::Approximate>,
        why: Why,
        problems: Vec<ServerProblem>,
    },
    Failed(String),
    Superseded,
}

/// The file name of a `/`-separated path.
fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// The fallback's (#301) answer for `kind` at `origin`.
async fn approximate(
    this: &WeakEntity<Navigator>,
    kind: NavKind,
    origin: &Origin,
    cx: &mut AsyncWindowContext,
) -> Option<fallback::Approximate> {
    // The index knows the workspace, not a library's documents (#949).
    if origin.outside.is_some() {
        return None;
    }
    let task = this
        .update(cx, |_, cx| fallback::fallback(cx).locate(kind, origin, cx))
        .ok()?;
    task.await
}

/// How the index's answer is labelled (#574): `None` for a definition it
/// resolved (no notice; its source chip says the index answered), `""`
/// when it found nothing.
fn index_label(kind: NavKind, found: &fallback::Approximate) -> Option<&'static str> {
    if found.external {
        return Some("it is defined outside the workspace");
    }
    if found.locations.is_empty() {
        return Some("");
    }
    match kind {
        NavKind::References => Some("these results are approximate"),
        _ if found.resolved && found.locations.len() == 1 => None,
        _ => Some("a best guess"),
    }
}

/// Whether the index `found` something to show for `kind` at `origin`.
fn has_answer(kind: NavKind, origin: &Origin, found: Option<&fallback::Approximate>) -> bool {
    found.is_some_and(|a| a.external || a.locations.iter().any(|l| useful_one(kind, origin, l)))
}

fn useful_one(kind: NavKind, origin: &Origin, location: &Location) -> bool {
    kind == NavKind::References || !is_at(location, origin)
}

/// Whether `locations`, the answer to a definition or a declaration asked
/// at `origin`, say that `origin` is that place itself.
fn declares(kind: NavKind, origin: &Origin, locations: &[Location]) -> bool {
    matches!(kind, NavKind::Definition | NavKind::Declaration)
        && locations.iter().any(|l| is_at(l, origin))
}

/// `locations` worth going to: the symbol's own definition is no answer to
/// "go to definition".
fn useful(kind: NavKind, origin: &Origin, locations: Vec<Location>) -> Vec<Location> {
    locations
        .into_iter()
        .filter(|l| useful_one(kind, origin, l))
        .collect()
}

/// Open `tab`, replacing an open tab with the same kind and key: a second
/// request at the same spot has a fresh answer, and the old tab's is stale.
fn open_fresh(dock: &Entity<Dock>, tab: AnyTab, window: &mut Window, cx: &mut App) {
    dock.update(cx, |dock, cx| {
        if let Some(key) = tab.key(cx)
            && let Some(old) = dock.find_tab(&tab.kind(cx), &key, cx)
        {
            dock.close_tab(old, cx);
        }
        dock.open_tab(tab, window, cx);
    });
}

impl Navigator {
    /// Make `window`'s navigator, opening tabs in the window's dock. The
    /// shell holds it.
    pub fn attach(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let nav = cx.new(|_| Self {
            window: window.window_handle(),
            history: NavHistory::default(),
            last_edit: None,
            generation: 0,
            busy: None,
            peek_at: None,
            overlay: None,
            _request: None,
            _busy_timer: None,
            _notice_timer: None,
            last_source: None,
            usages: false,
        });
        // A picker or a peek doesn't outlive the window's focus.
        nav.update(cx, |_, cx| {
            coqo_ui::dismiss::on_window_deactivated(cx, |this: &mut Self, cx| {
                if matches!(this.overlay, Some(Overlay::Picker(..) | Overlay::Peek(..))) {
                    this.overlay = None;
                    cx.notify();
                }
            });
        });
        let all = cx.default_global::<Navigators>();
        all.0.retain(|(_, n)| n.upgrade().is_some());
        all.0.push((window.window_handle(), nav.downgrade()));
        nav
    }

    /// `window`'s navigator.
    pub fn for_window(window: &Window, cx: &App) -> Option<Entity<Self>> {
        let handle = window.window_handle();
        cx.try_global::<Navigators>()?
            .0
            .iter()
            .find(|(w, _)| *w == handle)
            .and_then(|(_, n)| n.upgrade())
    }

    /// The dock this navigator opens tabs in: its window's, which a
    /// restored layout replaces.
    pub fn dock(&self, cx: &App) -> Option<Entity<Dock>> {
        Shell::dock_of(self.window, cx)
    }

    #[cfg(test)]
    pub fn history(&self) -> &NavHistory {
        &self.history
    }

    /// The notice shown, if any.
    pub fn notice(&self) -> Option<&NavNotice> {
        match &self.overlay {
            Some(Overlay::Notice(n)) => Some(n),
            _ => None,
        }
    }

    /// The picker shown, if any.
    #[cfg(test)]
    pub fn picker(&self) -> Option<&Entity<Picker>> {
        match &self.overlay {
            Some(Overlay::Picker(p, _)) => Some(p),
            _ => None,
        }
    }

    /// Who answered the last request that found something, and its kind;
    /// cleared when the next one is asked.
    pub fn last_source(&self) -> Option<&(NavKind, AnsweredBy)> {
        self.last_source.as_ref()
    }

    /// Say `source` answered `kind` in the status bar (screenshots).
    #[cfg(test)]
    pub fn set_last_source(&mut self, kind: NavKind, source: AnsweredBy, cx: &mut Context<Self>) {
        self.last_source = Some((kind, source));
        cx.notify();
    }

    /// Whether the "Finding…" chip shows.
    #[cfg(test)]
    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    /// Whether a request is still in flight, whether or not the chip shows
    /// yet: a test waits for its answer rather than judging the click early.
    #[cfg(test)]
    pub fn is_asking(&self) -> bool {
        self._request.is_some()
    }

    /// Ask where `kind` of the symbol at `origin` is, and go there. A
    /// definition asked on the symbol's own declaration shows its usages
    /// (#1036): the only one is gone to, several are picked from.
    pub fn go(
        &mut self,
        kind: NavKind,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask(kind, origin, false, window, cx);
    }

    /// [`Self::go`]; `usages` when the references are those of the
    /// declaration at `origin`, asked for its definition.
    fn ask(
        &mut self,
        kind: NavKind,
        origin: Origin,
        usages: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.usages = usages;
        self.generation += 1;
        let generation = self.generation;
        self.overlay = None;
        self.peek_at = None;
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        self.last_source = None;
        let (ws, file) = (origin.workspace.clone(), file_name(&origin.path));
        let lang = crate::intellisense::language_for_file(cx, &ws, &file);
        // Outside the workspace (#949): the server that showed the
        // document answers, and the index has nothing to say.
        let route = if origin.outside.is_some() {
            Route::Server
        } else {
            source::route(lang.as_ref())
        };
        // A server that runs but isn't Ready is asked too, so a sleeping one
        // wakes; the index answers without waiting for it.
        let asks_server =
            route == Route::Server || lang.as_ref().is_some_and(crate::intellisense::is_running);
        let request = asks_server.then(|| request(&daemon, kind, &origin, cx));
        // Quiet for the first 100 ms: a warm server answers before anything
        // would flash.
        self._busy_timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(QUIET_FOR).await;
            this.update(cx, |this, cx| {
                if this.generation == generation && this._request.is_some() {
                    this.busy = Some(kind);
                    cx.notify();
                }
            })
            .ok();
        }));
        let server = lang.map(|l| l.server);
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            // A server answered a definition with the place asked at: this
            // is the declaration.
            let mut declared_here = false;
            let answer = match (route, request) {
                // Running but not Ready (starting, or loading the project):
                // the server often knows already. rust-analyzer answers
                // while it builds proc macros, and JDT LS and kotlin-lsp
                // answer about the files they have read. Its answer wins when it finds
                // something within [`LOADING_WAIT`]; the index otherwise.
                (Route::Index(why), Some(request)) => {
                    let timer = cx.background_executor().timer(LOADING_WAIT);
                    let early = match futures::future::select(Box::pin(request), timer).await {
                        futures::future::Either::Left((Ok(result), _)) => Some(result),
                        _ => None,
                    };
                    let early = early.and_then(|result| {
                        declared_here |= declares(kind, &origin, &result.locations);
                        let locations = useful(kind, &origin, result.locations);
                        (!locations.is_empty()).then_some((locations, result.problems))
                    });
                    match early {
                        Some((locations, problems)) => Answer::Server {
                            locations,
                            problems,
                            said: None,
                        },
                        None => Answer::Index {
                            found: approximate(&this, kind, &origin, cx).await,
                            why,
                            problems: Vec::new(),
                        },
                    }
                }
                // Off, missing or crashed: the index, at once.
                (Route::Index(why), None) => Answer::Index {
                    found: approximate(&this, kind, &origin, cx).await,
                    why,
                    problems: Vec::new(),
                },
                (Route::Server, None) => Answer::Superseded,
                (Route::Server, Some(request)) => match request.await {
                    Ok(result) => {
                        declared_here |= declares(kind, &origin, &result.locations);
                        let locations = useful(kind, &origin, result.locations);
                        // Nothing, from a server that failed or could not
                        // load the project (its bolt row says why): the
                        // index beneath.
                        let said = if locations.is_empty() {
                            this.update(cx, |_, cx| {
                                crate::intellisense::language_for_file(cx, &ws, &file)
                            })
                            .ok()
                            .flatten()
                            .and_then(|l| l.message)
                        } else {
                            None
                        };
                        let failed =
                            locations.is_empty() && (!result.problems.is_empty() || said.is_some());
                        // Nothing from a server that answered (#83: a
                        // place neither Java's nor Kotlin's server can
                        // see): the index beneath too, saying so. A Ready
                        // server's empty references stand.
                        let found_nothing =
                            locations.is_empty() && !failed && kind != NavKind::References;
                        let found = if failed || found_nothing {
                            approximate(&this, kind, &origin, cx).await
                        } else {
                            None
                        };
                        if has_answer(kind, &origin, found.as_ref()) {
                            let mut problems = result.problems;
                            if let (Some(said), Some(server)) = (said, server.clone()) {
                                problems.push(ServerProblem {
                                    server,
                                    message: said,
                                });
                            }
                            let why = if found_nothing {
                                Why::ServerFoundNothing { server }
                            } else {
                                let failed = problems.first().map(|p| p.server.clone());
                                Why::ServerFailed {
                                    server: failed.or(server),
                                }
                            };
                            Answer::Index {
                                found,
                                why,
                                problems,
                            }
                        } else {
                            Answer::Server {
                                locations,
                                problems: result.problems,
                                said,
                            }
                        }
                    }
                    Err(e) => match e.code() {
                        Some(codes::LSP_CANCELLED) => Answer::Superseded,
                        Some(
                            codes::LSP_NOT_RUNNING
                            | codes::LSP_NO_SERVER
                            | codes::LSP_SERVER_MISSING,
                        ) => Answer::Index {
                            found: approximate(&this, kind, &origin, cx).await,
                            why: Why::Off {
                                what: coqo_syntax::Language::for_path(&origin.path)
                                    .map_or("this file", coqo_syntax::Language::name)
                                    .to_owned(),
                            },
                            problems: Vec::new(),
                        },
                        // The server failed the request: the index answers
                        // it, and the server's error is kept.
                        _ => {
                            let found = approximate(&this, kind, &origin, cx).await;
                            if has_answer(kind, &origin, found.as_ref()) {
                                Answer::Index {
                                    found,
                                    problems: vec![ServerProblem {
                                        server: server
                                            .clone()
                                            .unwrap_or_else(|| "language server".into()),
                                        message: e.to_string(),
                                    }],
                                    why: Why::ServerFailed { server },
                                }
                            } else {
                                Answer::Failed(e.to_string())
                            }
                        }
                    },
                },
            };
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return; // The user asked again meanwhile.
                }
                this._request = None;
                this.busy = None;
                // Its own declaration, and nowhere else to go: its usages.
                let nowhere = match &answer {
                    Answer::Server { locations, .. } => locations.is_empty(),
                    Answer::Index { found, .. } => {
                        declared_here |= found
                            .as_ref()
                            .is_some_and(|f| declares(kind, &origin, &f.locations));
                        !has_answer(kind, &origin, found.as_ref())
                    }
                    Answer::Failed(_) | Answer::Superseded => false,
                };
                if declared_here && nowhere {
                    this.ask(NavKind::References, origin, true, window, cx);
                    return;
                }
                this.answered(kind, origin, answer, window, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Ask for the definition at `origin` and show it in a peek under
    /// `anchor` (a point in the window).
    pub fn peek(
        &mut self,
        origin: Origin,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go(NavKind::Definition, origin, window, cx);
        self.peek_at = Some(anchor);
    }

    fn answered(
        &mut self,
        kind: NavKind,
        origin: Origin,
        answer: Answer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = origin.place();
        let (locations, approximate, source) = match answer {
            Answer::Superseded => return,
            Answer::Failed(message) => {
                self.peek_at = None;
                let dirs: Vec<_> = roots(&origin.workspace, None, window, cx)
                    .dirs()
                    .cloned()
                    .collect();
                let message = readable_error(&message, &dirs);
                self.show_notice(
                    NavNotice {
                        text: format!("Could not find the {}: {message}", kind.noun()).into(),
                        bolt: false,
                    },
                    window,
                    cx,
                );
                return;
            }
            Answer::Index {
                found,
                why,
                problems,
            } => {
                let mut found = found.unwrap_or_default();
                found.locations = useful(kind, &origin, std::mem::take(&mut found.locations));
                // A definition the index resolved is the answer: no notice,
                // the source chip says where it came from.
                let label = index_label(kind, &found);
                let text = match label {
                    _ if found.locations.is_empty() && !found.external => {
                        Some(if why.is_loading() {
                            format!("No {} found yet. {}", kind.noun(), why.sentence())
                        } else {
                            why.sentence()
                        })
                    }
                    None => None,
                    Some(label) => Some(format!("{}: {label}", why.sentence())),
                };
                if let Some(text) = text {
                    self.show_notice(
                        NavNotice {
                            text: text.into(),
                            bolt: why.offers_bolt(),
                        },
                        window,
                        cx,
                    );
                }
                if found.locations.is_empty() {
                    self.peek_at = None;
                    return;
                }
                (
                    found.locations,
                    label.is_some(),
                    AnsweredBy::Index { why, problems },
                )
            }
            Answer::Server {
                locations,
                problems,
                said,
            } => {
                let quiet = kind == NavKind::References && problems.is_empty() && said.is_none();
                if locations.is_empty() && !quiet {
                    // Never nothing: what failed, or why the server knows
                    // nothing (#516).
                    // The row's reason first (#694): it says what to do; the
                    // server's own error, cleaned, after it.
                    let noun = kind.noun();
                    let dirs: Vec<_> = roots(&origin.workspace, None, window, cx)
                        .dirs()
                        .cloned()
                        .collect();
                    let error = problems
                        .first()
                        .map(|p| format!("{}: {}", p.server, readable_error(&p.message, &dirs)));
                    let text = match (said, error) {
                        (Some(said), Some(error)) => format!("No {noun} found. {said} ({error})"),
                        (Some(said), None) => format!("No {noun} found. {said}"),
                        (None, Some(error)) => format!("Could not find the {noun}: {error}"),
                        (None, None) => format!("No {noun} found"),
                    };
                    self.peek_at = None;
                    self.show_notice(
                        NavNotice {
                            text: text.into(),
                            bolt: false,
                        },
                        window,
                        cx,
                    );
                    return;
                }
                let source = AnsweredBy::servers(&locations, problems);
                (locations, false, source)
            }
        };
        let locations = useful(kind, &origin, locations);
        if !locations.is_empty() {
            // The status bar says who answered, a jump included.
            self.last_source = Some((kind, source.clone()));
        }
        if kind == NavKind::References && self.usages {
            // The declaration's usages: the declaration is not one. A line
            // that uses it twice is one row: the rows would read the same.
            let mut seen = HashSet::new();
            let locations: Vec<_> = locations
                .into_iter()
                .filter(|l| !is_at(l, &origin))
                .filter(|l| seen.insert((l.target.clone(), l.range.start.line)))
                .collect();
            match locations.len() {
                0 => self.show_notice(
                    NavNotice {
                        text: match &origin.word {
                            Some(word) => format!("No usages of {word} found"),
                            None => "No usages found".to_owned(),
                        }
                        .into(),
                        bolt: false,
                    },
                    window,
                    cx,
                ),
                1 => self.jump(&origin.workspace, &locations[0], Some(from), window, cx),
                _ => self.show_picker(kind, origin, locations, approximate, source, window, cx),
            }
            return;
        }
        if kind == NavKind::References {
            let notice = self.notice().cloned();
            self.open_results(&origin, locations, approximate, source, window, cx);
            if let Some(notice) = notice {
                self.show_notice(notice, window, cx);
            }
            return;
        }
        if let Some(anchor) = self.peek_at.take()
            && !locations.is_empty()
        {
            self.show_peek(origin, locations, source, anchor, window, cx);
            return;
        }
        match locations.len() {
            0 => self.show_notice(
                NavNotice {
                    text: format!("No {} found", kind.noun()).into(),
                    bolt: false,
                },
                window,
                cx,
            ),
            // One answer: there (an approximate one too; the notice says so).
            1 => {
                let location = locations.into_iter().next().expect("one");
                self.jump(&origin.workspace, &location, Some(from), window, cx);
            }
            _ => self.show_picker(kind, origin, locations, approximate, source, window, cx),
        }
    }

    /// Show `text` as a notice (#516: what a language server command did).
    pub fn say(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_notice(
            NavNotice {
                text: text.into(),
                bolt: false,
            },
            window,
            cx,
        );
    }

    fn show_notice(&mut self, notice: NavNotice, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay::Notice(notice));
        self._notice_timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(NOTICE_FOR).await;
            this.update(cx, |this, cx| {
                if matches!(this.overlay, Some(Overlay::Notice(_))) {
                    this.overlay = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)] // what the picker shows, and where
    pub(super) fn show_picker(
        &mut self,
        kind: NavKind,
        origin: Origin,
        locations: Vec<Location>,
        approximate: bool,
        source: AnsweredBy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let roots = roots(&origin.workspace, self.dock(cx).as_ref(), window, cx);
        let picker =
            cx.new(|cx| Picker::new(kind, origin, locations, approximate, source, roots, cx));
        let sub = cx.subscribe_in(&picker, window, |this, picker, event, window, cx| {
            let (workspace, from) = {
                let p = picker.read(cx);
                (p.origin.workspace.clone(), p.origin_place())
            };
            match event {
                PickerEvent::Chosen(location) => {
                    this.overlay = None;
                    this.jump(&workspace, location, Some(from), window, cx);
                }
                PickerEvent::Dismissed => this.dismiss(window, cx),
            }
        });
        picker.update(cx, |p, cx| p.focus.focus(window, cx));
        self.overlay = Some(Overlay::Picker(picker, sub));
        cx.notify();
    }

    pub(super) fn show_peek(
        &mut self,
        origin: Origin,
        locations: Vec<Location>,
        source: AnsweredBy,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let roots = roots(&origin.workspace, self.dock(cx).as_ref(), window, cx);
        let card = cx.new(|cx| Peek::new(origin, locations, source, roots, cx));
        let sub = cx.subscribe_in(&card, window, |this, card, event, window, cx| {
            let (workspace, from) = {
                let p = card.read(cx);
                (p.origin.workspace.clone(), p.origin.place())
            };
            match event {
                PeekEvent::Open(location) => {
                    this.overlay = None;
                    this.jump(&workspace, location, Some(from), window, cx);
                }
                PeekEvent::Dismissed => this.dismiss(window, cx),
            }
        });
        card.update(cx, |p, cx| p.focus.focus(window, cx));
        self.overlay = Some(Overlay::Peek(card, sub, anchor));
        cx.notify();
    }

    /// The peek showing, if any.
    #[cfg(test)]
    pub fn peek_card(&self) -> Option<&Entity<Peek>> {
        match &self.overlay {
            Some(Overlay::Peek(card, ..)) => Some(card),
            _ => None,
        }
    }

    pub(super) fn open_results(
        &mut self,
        origin: &Origin,
        locations: Vec<Location>,
        approximate: bool,
        source: AnsweredBy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dock) = self.dock(cx) else {
            return;
        };
        let roots = roots(&origin.workspace, self.dock(cx).as_ref(), window, cx);
        let origin = origin.clone();
        let tab = cx
            .new(|cx| results::ResultsTab::new(origin, locations, approximate, source, roots, cx));
        open_fresh(&dock, AnyTab::new(tab), window, cx);
    }

    /// Open a hierarchy tab for the symbol at `origin`.
    pub fn open_hierarchy(
        &mut self,
        kind: super::hierarchy::HierarchyKind,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = None;
        let Some(dock) = self.dock(cx) else {
            return;
        };
        let tab = cx.new(|cx| super::hierarchy::HierarchyTab::new(kind, origin, cx));
        open_fresh(&dock, AnyTab::new(tab), window, cx);
    }

    /// Open a hierarchy tab already expanded (screenshots).
    #[cfg(test)]
    pub fn open_prepared_hierarchy(
        &mut self,
        origin: Origin,
        rows: Vec<(usize, lspm::HierarchyItem, Vec<lspm::TextRange>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dock) = self.dock(cx) else {
            return;
        };
        let tab = cx.new(|cx| {
            super::hierarchy::HierarchyTab::prepared(
                super::hierarchy::HierarchyKind::Type,
                origin,
                rows,
                cx,
            )
        });
        dock.update(cx, |dock, cx| {
            dock.open_tab(AnyTab::new(tab), window, cx);
        });
    }

    /// Close the picker or the notice, back to where the focus was.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_picker = matches!(self.overlay, Some(Overlay::Picker(..) | Overlay::Peek(..)));
        self.overlay = None;
        if had_picker && let Some(dock) = self.dock(cx) {
            let focus = {
                let dock = dock.read(cx);
                dock.active_tab()
                    .and_then(|id| dock.tab(id))
                    .and_then(|t| t.focus_handle(cx))
            };
            if let Some(focus) = focus {
                focus.focus(window, cx);
            }
        }
        cx.notify();
    }

    /// Open `location`, remembering `from` for back.
    pub fn jump(
        &mut self,
        workspace: &WorkspaceId,
        location: &Location,
        from: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = from.or_else(|| self.current_place(window, cx));
        if let Some(from) = from {
            self.history.jumped(from);
        }
        let place = Place {
            doc: match &location.target {
                Target::Workspace { root, path } => Doc::File {
                    workspace: workspace.clone(),
                    root: *root,
                    path: path.clone(),
                },
                _ => Doc::ReadOnly {
                    workspace: workspace.clone(),
                    location: Box::new(location.clone()),
                },
            },
            at: location.selection.unwrap_or(location.range).start,
        };
        let range = location.selection.unwrap_or(location.range);
        self.show_place(&place, Some(range), window, cx);
        cx.notify();
    }

    /// Show `place`, selecting `range` (else putting the cursor at it).
    fn show_place(
        &mut self,
        place: &Place,
        range: Option<lspm::TextRange>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dock) = self.dock(cx) else {
            return;
        };
        let range = range.unwrap_or(lspm::TextRange::new(place.at, place.at));
        match &place.doc {
            Doc::File {
                workspace,
                root,
                path,
            } => {
                if let Some(file) =
                    crate::questions::navigate::open_file(&dock, workspace, *root, path, window, cx)
                {
                    file.update(cx, |file, cx| file.reveal_text_range(range, window, cx));
                }
            }
            Doc::ReadOnly {
                workspace,
                location,
            } => {
                let key = readonly::key(location);
                let open = dock.read(cx).find_tab(readonly::KIND, &key, cx);
                let tab = match open {
                    Some(id) => {
                        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
                        dock.read(cx)
                            .tab(id)
                            .and_then(AnyTab::downcast::<readonly::ReadOnlyDoc>)
                    }
                    None => {
                        let (workspace, location) = (workspace.clone(), (**location).clone());
                        let tab = cx
                            .new(|cx| readonly::ReadOnlyDoc::new(workspace, location, window, cx));
                        dock.update(cx, |dock, cx| {
                            dock.open_tab(AnyTab::new(tab.clone()), window, cx)
                        });
                        Some(tab)
                    }
                };
                if let Some(tab) = tab {
                    tab.update(cx, |tab, cx| tab.reveal(range, window, cx));
                }
            }
        }
    }

    /// Where the user is now: the active tab's cursor.
    pub fn current_place(&self, _: &Window, cx: &App) -> Option<Place> {
        let dock = self.dock(cx)?;
        let dock = dock.read(cx);
        let tab = dock.tab(dock.active_tab()?)?;
        if let Some(file) = tab.downcast::<FileEditor>() {
            let file = file.read(cx);
            return Some(Place {
                doc: Doc::File {
                    workspace: file.workspace().clone(),
                    root: file.root(),
                    path: file.path().to_owned(),
                },
                at: file.cursor_pos(cx)?,
            });
        }
        let doc = tab.downcast::<readonly::ReadOnlyDoc>()?;
        doc.read(cx).place(cx)
    }

    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current_place(window, cx);
        if let Some(place) = self.history.back(current) {
            self.show_place(&place, None, window, cx);
        }
        cx.notify();
    }

    pub fn forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current_place(window, cx);
        if let Some(place) = self.history.forward(current) {
            self.show_place(&place, None, window, cx);
        }
        cx.notify();
    }

    /// The user typed at `place`.
    pub fn note_edit(&mut self, place: Place) {
        self.last_edit = Some(place);
    }

    pub fn last_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.last_edit.clone() else {
            return;
        };
        if let Some(from) = self.current_place(window, cx) {
            self.history.jumped(from);
        }
        self.show_place(&place, None, window, cx);
        cx.notify();
    }
}

/// Whether `location` is where the request was made (a definition asked at
/// the definition itself).
fn is_at(location: &Location, origin: &Origin) -> bool {
    let r = location.selection.unwrap_or(location.range);
    let same_doc = match (&origin.outside, &location.target) {
        (Some(from), _) => location.uri == from.uri,
        (None, Target::Workspace { root, path }) => *root == origin.root && *path == origin.path,
        (None, _) => false,
    };
    same_doc
        && r.start.line == origin.at.line
        && r.start.col <= origin.at.col
        && origin.at.col <= r.end.col
}

/// The request for `kind` at `origin`.
fn request(
    daemon: &Entity<Daemon>,
    kind: NavKind,
    origin: &Origin,
    cx: &App,
) -> impl std::future::Future<Output = Result<NavResult, DaemonError>> + 'static {
    let at = AtParams {
        workspace: origin.workspace.clone(),
        root: origin.root,
        path: origin.path.clone(),
        at: origin.at,
        rev: origin.rev,
    };
    let d = daemon.read(cx);
    if let Some(from) = &origin.outside {
        let what = match kind {
            NavKind::Definition => lspm::NavWhat::Definition,
            NavKind::Declaration => lspm::NavWhat::Declaration,
            NavKind::TypeDefinition => lspm::NavWhat::TypeDefinition,
            NavKind::Implementation => lspm::NavWhat::Implementation,
            NavKind::References => lspm::NavWhat::References,
        };
        let fut: std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>> =
            Box::pin(d.request::<lspm::NavigateOutside>(lspm::OutsideAtParams {
                workspace: origin.workspace.clone(),
                server: from.server.clone(),
                uri: from.uri.clone(),
                at: origin.at,
                what,
            }));
        return fut;
    }
    let fut: std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>> = match kind {
        NavKind::Definition => Box::pin(d.request::<lspm::Definition>(at)),
        NavKind::Declaration => Box::pin(d.request::<lspm::Declaration>(at)),
        NavKind::TypeDefinition => Box::pin(d.request::<lspm::TypeDefinition>(at)),
        NavKind::Implementation => Box::pin(d.request::<lspm::Implementation>(at)),
        NavKind::References => Box::pin(d.request::<lspm::References>(ReferencesParams {
            workspace: at.workspace,
            root: at.root,
            path: at.path,
            at: at.at,
            rev: at.rev,
            include_declaration: true,
        })),
    };
    fut
}

/// A server's error as a notice says it (#694): without the client's
/// "the server failed: " and the JSON-RPC code at its end ("(0)"), and with
/// `file:` URIs as paths, relative to the workspace root they are in.
pub fn readable_error(message: &str, dirs: &[(RootId, PathBuf)]) -> String {
    static CODE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\s*\(-?\d+\)$").expect("valid"));
    static URI: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"file://[^\s'\x22,;)]+").expect("valid"));
    let mut text = message.trim();
    while let Some(rest) = text.strip_prefix("the server failed: ") {
        text = rest.trim_start();
    }
    let text = CODE.replace(text, "");
    URI.replace_all(&text, |c: &regex::Captures| {
        let uri = &c[0];
        let path = PathBuf::from(percent_decode(&uri["file://".len()..]));
        let relative = dirs
            .iter()
            .find_map(|(_, root)| path.strip_prefix(root).ok())
            .filter(|rest| !rest.as_os_str().is_empty());
        match relative {
            Some(rest) => rest.display().to_string(),
            None => path.display().to_string(),
        }
    })
    .into_owned()
}

/// `%XX` escapes decoded; anything else as it is.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The absolute paths of `workspace`'s roots, for previews from disk.
/// Where a window's workspace lives, and what its open files say.
#[derive(Clone, Debug, Default)]
pub struct Roots {
    dirs: Vec<(RootId, PathBuf)>,
    /// The text of open files with unsaved edits: the language server
    /// answers against these, not against the disk.
    buffers: HashMap<(RootId, String), String>,
}

impl Roots {
    fn path_of(&self, location: &Location) -> Option<PathBuf> {
        match &location.target {
            Target::Workspace { root, path } => self
                .dirs
                .iter()
                .find(|(id, _)| id == root)
                .map(|(_, base)| path.split('/').fold(base.clone(), |p, c| p.join(c))),
            Target::External { path } => Some(PathBuf::from(path)),
            Target::Virtual { .. } => None,
        }
    }

    pub(super) fn dirs(&self) -> impl Iterator<Item = &(RootId, PathBuf)> {
        self.dirs.iter()
    }

    /// The unsaved text of the file `location` is in, if it is open and edited.
    pub(super) fn buffer(&self, location: &Location) -> Option<&str> {
        let Target::Workspace { root, path } = &location.target else {
            return None;
        };
        self.buffers.get(&(*root, path.clone())).map(String::as_str)
    }
}

pub fn roots(
    workspace: &WorkspaceId,
    dock: Option<&Entity<Dock>>,
    window: &Window,
    cx: &App,
) -> Rc<Roots> {
    let dirs = Workspaces::for_window(window, cx)
        .and_then(|w| {
            w.read(cx)
                .current()
                .filter(|c| c.id == *workspace)
                .map(|c| {
                    c.roots
                        .iter()
                        .map(|r| (r.id, PathBuf::from(&r.path)))
                        .collect()
                })
        })
        .unwrap_or_default();
    let buffers = dock.map_or_else(HashMap::new, |dock| open_edits(workspace, dock, cx));
    Rc::new(Roots { dirs, buffers })
}

/// The unsaved text of the files open in `dock`.
fn open_edits(
    workspace: &WorkspaceId,
    dock: &Entity<Dock>,
    cx: &App,
) -> HashMap<(RootId, String), String> {
    let dock = dock.read(cx);
    dock.tree()
        .tabs()
        .into_iter()
        .filter_map(|t| dock.tab(t.id)?.downcast::<FileEditor>())
        .filter_map(|tab| {
            let tab = tab.read(cx);
            if tab.workspace() != workspace || !tab.is_dirty() {
                return None;
            }
            let (_, editor) = tab.text_and_editor()?;
            Some((
                (tab.root(), tab.path().to_owned()),
                editor.read(cx).text(cx),
            ))
        })
        .collect()
}

/// The previews of `locations`, each file read once.
fn preview_lines(locations: &[Location], roots: &Roots) -> Vec<Option<String>> {
    let mut files: HashMap<PathBuf, Option<Vec<String>>> = HashMap::new();
    locations
        .iter()
        .map(|location| {
            let path = roots.path_of(location)?;
            let lines = files.entry(path.clone()).or_insert_with(|| {
                let text = match roots.buffer(location) {
                    Some(text) => text.to_owned(),
                    None => std::fs::read_to_string(&path).ok()?,
                };
                Some(text.lines().map(str::to_owned).collect())
            });
            let line = lines.as_ref()?.get(location.range.start.line as usize)?;
            Some(trim_preview(line))
        })
        .collect()
}

/// A line for a row: no indent, at most 160 characters.
pub fn trim_preview(line: &str) -> String {
    let line = line.trim();
    if line.chars().count() > 160 {
        let cut: String = line.chars().take(159).collect();
        format!("{cut}…")
    } else {
        line.to_owned()
    }
}

/// The previews of `locations`, read off the UI thread.
pub(super) fn load_previews<T: 'static>(
    locations: Vec<Location>,
    roots: Rc<Roots>,
    cx: &mut Context<T>,
    done: impl FnOnce(&mut T, Vec<Option<String>>, &mut Context<T>) + 'static,
) -> Task<()> {
    let roots = Rc::unwrap_or_clone(roots);
    let read = cx.background_spawn(async move { preview_lines(&locations, &roots) });
    cx.spawn(async move |this, cx| {
        let previews = read.await;
        this.update(cx, |this, cx| {
            done(this, previews, cx);
            cx.notify();
        })
        .ok();
    })
}

/// A language's accent, for its chip: Kotlin lavender, Java peach.
pub(super) fn language_color(language: &str, cx: &App) -> coqo_ui::gpui::Hsla {
    let p = &cx.tokens().palette;
    match language {
        "Kotlin" => p.lavender.hsla(),
        "Java" => p.peach.hsla(),
        "TypeScript" | "TSX" | "JavaScript" => p.blue.hsla(),
        "Rust" => p.sand.hsla(),
        _ => p.text_subtle.hsla(),
    }
}

/// A small language chip.
pub(super) fn language_chip(language: &str, cx: &App) -> AnyElement {
    let m = &cx.tokens().metrics;
    let color = language_color(language, cx);
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(6.))
        .bg(color.opacity(0.14))
        .text_size(m.text_label)
        .text_color(color)
        .child(SharedString::from(language.to_owned()))
        .into_any_element()
}

/// Open the ⚡ bolt's popover (#48), where the language is switched on.
pub(super) fn open_bolt(window: &mut Window, cx: &mut App) {
    let Some(bolt) = crate::intellisense::Bolt::global(cx) else {
        return;
    };
    let handle = window.window_handle();
    bolt.update(cx, |bolt, cx| {
        if !bolt.is_open_in(handle) {
            bolt.toggle(handle, cx)
        }
    });
}

impl Render for Navigator {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        if let Some(Overlay::Peek(card, _, anchor)) = &self.overlay {
            // Under the asking line, kept inside the window.
            let width = window.viewport_size().width;
            let left = anchor.x.min(width - px(peek::WIDTH + 16.)).max(px(16.));
            return deferred(
                div()
                    .id("nav-overlay")
                    .absolute()
                    .top(anchor.y + px(4.))
                    .left(left)
                    .child(card.clone()),
            )
            .with_priority(2)
            .into_any_element();
        }
        let content: Option<AnyElement> = match &self.overlay {
            Some(Overlay::Picker(picker, _)) => Some(picker.clone().into_any_element()),
            Some(Overlay::Peek(..)) => None,
            Some(Overlay::Notice(notice)) => Some(
                popover(cx)
                    .id("nav-notice")
                    .test_support()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .child(icon(
                        if notice.bolt { Icon::Zap } else { Icon::Search },
                        px(14.),
                        if notice.bolt { p.bolt } else { p.text_muted }.hsla(),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(m.text_sm)
                            .text_color(p.text.hsla())
                            .child(notice.text.clone()),
                    )
                    .when(notice.bolt, |row| {
                        row.child(
                            div()
                                .id("nav-notice-bolt")
                                .test_support()
                                .flex_none()
                                .text_size(m.text_sm)
                                .text_color(p.bolt.hsla())
                                .cursor_pointer()
                                .hover(|d| d.underline())
                                .child("Turn on intellisense")
                                .on_click(|_, window, cx| open_bolt(window, cx)),
                        )
                    })
                    .child(
                        div()
                            .id("nav-notice-close")
                            .test_support()
                            .flex_none()
                            .cursor_pointer()
                            .child(icon(Icon::X, px(12.), p.text_subtle.hsla()))
                            .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                    )
                    .into_any_element(),
            ),
            None => self.busy.map(|kind| {
                div()
                    .id("nav-busy")
                    .test_support()
                    .px(px(12.))
                    .py(px(5.))
                    .rounded(m.radius_field)
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.border.hsla())
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(SharedString::from(format!("Finding {}…", kind.noun())))
                    .into_any_element()
            }),
        };
        let Some(content) = content else {
            // Out of the workbench's column, as the overlay is: an empty
            // child in it takes a gap, and the status bar would move when
            // a notice shows and goes (#1036).
            return div().id("nav-overlay").absolute().into_any_element();
        };
        deferred(
            div()
                .id("nav-overlay")
                .absolute()
                .top(px(56.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .px(px(16.))
                .child(
                    div()
                        .w(px(OVERLAY_WIDTH))
                        .max_w_full()
                        .flex()
                        .justify_center()
                        .child(content),
                ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

// ---- the picker -------------------------------------------------------------

/// What the picker reports.
#[derive(Clone, Debug)]
pub enum PickerEvent {
    Chosen(Box<Location>),
    Dismissed,
}

/// Several targets to choose from: arrows move, Enter opens, Escape closes.
pub struct Picker {
    kind: NavKind,
    origin: Origin,
    locations: Vec<Location>,
    previews: Vec<Option<String>>,
    approximate: bool,
    source: AnsweredBy,
    selected: usize,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _previews: Task<()>,
}

impl std::fmt::Debug for Picker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picker")
            .field("kind", &self.kind)
            .field("locations", &self.locations.len())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<PickerEvent> for Picker {}

impl Focusable for Picker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Picker {
    fn new(
        kind: NavKind,
        origin: Origin,
        locations: Vec<Location>,
        approximate: bool,
        source: AnsweredBy,
        roots: Rc<Roots>,
        cx: &mut Context<Self>,
    ) -> Self {
        let previews = load_previews(
            locations.clone(),
            roots,
            cx,
            |this: &mut Self, previews, _| {
                this.previews = previews;
            },
        );
        Self {
            kind,
            origin,
            locations,
            previews: Vec::new(),
            approximate,
            source,
            selected: 0,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _previews: previews,
        }
    }

    fn origin_place(&self) -> Place {
        self.origin.place()
    }

    #[cfg(test)]
    pub fn locations(&self) -> &[Location] {
        &self.locations
    }

    #[cfg(test)]
    pub fn previews(&self) -> &[Option<String>] {
        &self.previews
    }

    #[cfg(test)]
    pub fn is_approximate(&self) -> bool {
        self.approximate
    }

    #[cfg(test)]
    pub fn source(&self) -> &AnsweredBy {
        &self.source
    }

    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.locations.len() {
            self.selected = ix;
            self.scroll.scroll_to_item(ix);
            cx.notify();
        }
    }

    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(location) = self.locations.get(self.selected).cloned() {
            cx.emit(PickerEvent::Chosen(Box::new(location)));
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let n = self.locations.len();
        match e.keystroke.key.as_str() {
            "down" if n > 0 => self.select((self.selected + 1) % n, cx),
            "up" if n > 0 => self.select((self.selected + n - 1) % n, cx),
            "enter" => self.confirm(cx),
            "escape" => cx.emit(PickerEvent::Dismissed),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_row(&self, ix: usize, location: &Location, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let (name, folder) = display_parts(location);
        let language = language_of(location);
        let preview = self.previews.get(ix).cloned().flatten();
        let read_only = !matches!(location.target, Target::Workspace { .. });
        let selected = ix == self.selected;
        div()
            .id(("nav-pick", ix))
            .test_support()
            .h(px(ROW_HEIGHT))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.))
            .px(px(10.))
            .rounded(m.radius_control)
            .cursor_pointer()
            .when(selected, |row| row.bg(p.surface_selected.hsla()))
            .when(!selected, |row| {
                row.hover(|row| row.bg(p.surface_strong.hsla()))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select(ix, cx);
                this.confirm(cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(crate::files::glyph::render(&name, cx))
                    .child(
                        div()
                            .flex_none()
                            .text_color(p.text.hsla())
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(folder),
                    )
                    .when(read_only, |row| {
                        row.child(icon(Icon::Lock, px(11.), p.text_subtle.hsla()))
                    })
                    .children(language.map(|l| language_chip(l, cx)))
                    .child(
                        div()
                            .flex_none()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(super::line_label(&location.range)),
                    ),
            )
            .children(preview.map(|line| {
                div()
                    .pl(px(22.))
                    .truncate()
                    .font_family(m.font_mono.clone())
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(line)
            }))
            .into_any_element()
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let title = match &self.origin.word {
            Some(word) => format!("{} of {word}", self.kind.title()),
            None => self.kind.title().to_owned(),
        };
        let rows: Vec<AnyElement> = self
            .locations
            .clone()
            .iter()
            .enumerate()
            .map(|(ix, l)| self.render_row(ix, l, cx))
            .collect();
        popup("nav-picker", cx)
            .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
            .test_support()
            .key_context(OVERLAY_CONTEXT)
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Dismissed)))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .w_full()
            .p(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .pt(px(4.))
                    .pb(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(m.text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(SharedString::from(title)),
                    )
                    .when(self.approximate, |row| {
                        row.child(
                            div()
                                .id("nav-picker-approximate")
                                .test_support()
                                .text_size(m.text_xs)
                                .text_color(p.sand.hsla())
                                .child(if self.kind == NavKind::References {
                                    "approximate"
                                } else {
                                    "best guess"
                                }),
                        )
                    })
                    .child(source::chip(
                        "nav-picker-source",
                        &self.source,
                        self.kind,
                        cx,
                    ))
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(SharedString::from(format!("{}", self.locations.len()))),
                    ),
            )
            .child(
                div()
                    .id("nav-picker-rows")
                    .max_h(px(ROW_HEIGHT * PICKER_ROWS))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod preview_tests {
    use coqo_protocol::methods::lsp::{Pos, TextRange};

    use super::*;

    #[test]
    fn server_errors_read_without_codes_or_uris() {
        let dirs = vec![(RootId(1), PathBuf::from("/home/u/shop"))];
        assert_eq!(
            readable_error(
                "the server failed: no package metadata for file file:///home/u/shop/a/main%20x.go (0)",
                &dirs,
            ),
            "no package metadata for file a/main x.go"
        );
        assert_eq!(
            readable_error(
                "the server failed: boom in file:///opt/lib/x.go (-32603)",
                &dirs
            ),
            "boom in /opt/lib/x.go"
        );
        // Nothing to clean: as it is.
        assert_eq!(
            readable_error("no answer within 30s", &dirs),
            "no answer within 30s"
        );
    }

    fn at(root: RootId, path: &str, line: u32) -> Location {
        Location {
            target: Target::Workspace {
                root,
                path: path.into(),
            },
            uri: String::new(),
            range: TextRange::new(Pos::new(line, 0), Pos::new(line, 1)),
            selection: None,
            origin: None,
            server: "s".into(),
        }
    }

    #[test]
    fn previews_read_the_unsaved_buffer_and_the_disk_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.kt"), "disk 0\ndisk 1\n").unwrap();
        std::fs::write(dir.path().join("b.kt"), "  b 0\n  b 1\n").unwrap();
        let root = RootId(1);
        let roots = Roots {
            dirs: vec![(root, dir.path().to_owned())],
            buffers: HashMap::from([((root, "a.kt".to_owned()), "new\nnew\nbuffer 2\n".into())]),
        };
        let locations = [
            at(root, "a.kt", 2),
            at(root, "a.kt", 0),
            at(root, "b.kt", 1),
            at(root, "missing.kt", 0),
        ];
        assert_eq!(
            preview_lines(&locations, &roots),
            [
                Some("buffer 2".to_owned()),
                Some("new".to_owned()),
                Some("b 1".to_owned()),
                None
            ]
        );
    }
}
