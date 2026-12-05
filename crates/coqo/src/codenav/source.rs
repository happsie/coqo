// SPDX-License-Identifier: Apache-2.0

//! Which source answers a navigation request, and saying so (#620,
//! ADR 0049 §3).
//!
//! - **Routing** ([`route`]): when the file's language server is enabled
//!   and *Ready*, it answers. When it is off, missing or crashed, the
//!   symbol index ([`fallback`](super::fallback), #574) answers at once.
//!   When it is starting or loading the project, the navigator asks it
//!   first and uses its answer when it finds something within
//!   `LOADING_WAIT`, else the index's (ADR 0056). A request
//!   the Ready server fails falls back to the index for that request, and
//!   the server's error stays in [`AnsweredBy::Index`]'s `problems`.
//! - **Saying which** ([`chip`]): every answer the user sees carries an
//!   [`AnsweredBy`]. The picker, the peek and the references tab show it as
//!   a small chip, and the status bar shows the last one, with the details
//!   in a tooltip.
//!
//! Go to definition, declaration, type definition and implementation and
//! find references route through [`route`] in the
//! [`Navigator`](super::Navigator); the outline asks its server only once
//! it is [`server_ready`] (`files::editor::nav`), and the daemon merges
//! only Ready servers' workspace symbols into the index's (`symbols/search`).
//! Hover (#590) does not route through here: it asks `lsp/hover` of the
//! file's server directly (`files::editor::problems`), with no index answer
//! and no chip.

use coqo_protocol::methods::{
    intellisense::{LanguageInfo, LanguageState},
    lsp::{Location, ServerProblem},
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, tooltip},
};

use super::NavKind;

/// Why the index answered instead of the language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Intellisense is off for the file (the ⚡ bolt), or no server serves
    /// it: `what` is the language's name, or "this file".
    Off { what: String },
    /// The language is on, but its server is not installed.
    Missing { language: String },
    /// The language's server kept crashing.
    Crashed { language: String },
    /// The server is starting (or asleep, about to wake).
    Starting { language: String },
    /// The server is loading the project.
    Indexing { language: String },
    /// The Ready server failed the request, or knew nothing because it
    /// could not load the project; `server` is its id, when known.
    ServerFailed { server: Option<String> },
    /// The Ready server answered, but found nothing (#83: a Java place
    /// neither Java's nor Kotlin's server can see); `server` is its id,
    /// when known.
    ServerFoundNothing { server: Option<String> },
}

impl Why {
    /// The sentence for a notice and the tooltip: "The Kotlin server is
    /// still loading the project".
    pub fn sentence(&self) -> String {
        match self {
            Why::Off { what } => format!("Intellisense is off for {what}"),
            Why::Missing { language } => format!("The {language} server is not installed"),
            Why::Crashed { language } => format!("The {language} server stopped working"),
            Why::Starting { language } => format!("The {language} server is starting"),
            Why::Indexing { language } => {
                format!("The {language} server is still loading the project")
            }
            Why::ServerFailed { server: Some(s) } => format!("{s} could not answer"),
            Why::ServerFailed { server: None } => "The language server could not answer".into(),
            Why::ServerFoundNothing { server: Some(s) } => format!("{s} found nothing"),
            Why::ServerFoundNothing { server: None } => "The language server found nothing".into(),
        }
    }

    /// Whether the ⚡ bolt is where to fix it (turn the language on,
    /// install or restart its server).
    pub fn offers_bolt(&self) -> bool {
        matches!(
            self,
            Why::Off { .. } | Why::Missing { .. } | Why::Crashed { .. }
        )
    }

    /// Whether the server is on its way (starting or loading): "No
    /// definition found yet".
    pub fn is_loading(&self) -> bool {
        matches!(self, Why::Starting { .. } | Why::Indexing { .. })
    }
}

/// How a request is routed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Ask the language server; the index answers if it fails.
    Server,
    /// The index answers at once.
    Index(Why),
}

/// Whether `lang`'s server is enabled and Ready.
pub fn server_ready(lang: &LanguageInfo) -> bool {
    crate::intellisense::is_running(lang) && lang.state == LanguageState::Ready
}

/// How to route a request for a file of `lang` (the bolt's row for it), or
/// of `path` when the bolt has no row for it: the bolt doesn't know the
/// workspace's languages yet, so the server is asked and says itself
/// whether it runs (`LSP_NOT_RUNNING`).
pub fn route(lang: Option<&LanguageInfo>) -> Route {
    let Some(lang) = lang else {
        return Route::Server;
    };
    if server_ready(lang) {
        return Route::Server;
    }
    let language = lang.name.clone();
    if !(lang.on || lang.woken_by_agent) {
        return Route::Index(Why::Off { what: language });
    }
    Route::Index(match lang.state {
        LanguageState::Missing | LanguageState::Installing => Why::Missing { language },
        LanguageState::Failed => Why::Crashed { language },
        LanguageState::Indexing => Why::Indexing { language },
        LanguageState::Sleeping | LanguageState::Starting | LanguageState::Ready => {
            Why::Starting { language }
        }
    })
}

/// Who answered a request the user sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnsweredBy {
    /// Language servers, by id (`kotlin-lsp`); `problems` are the servers
    /// that failed their part while another answered.
    Server {
        servers: Vec<String>,
        problems: Vec<ServerProblem>,
    },
    /// The symbol index, and why the server didn't answer; `problems` keep
    /// the Ready server's errors when it failed the request.
    Index {
        why: Why,
        problems: Vec<ServerProblem>,
    },
}

impl AnsweredBy {
    /// The servers that gave `locations`.
    pub fn servers(locations: &[Location], problems: Vec<ServerProblem>) -> Self {
        let mut servers: Vec<String> = Vec::new();
        for l in locations {
            if !servers.contains(&l.server) {
                servers.push(l.server.clone());
            }
        }
        AnsweredBy::Server { servers, problems }
    }

    /// The chip's text: the server's id (`kotlin-lsp`), or "index".
    pub fn label(&self) -> String {
        match self {
            AnsweredBy::Server { servers, .. } if !servers.is_empty() => servers.join(" + "),
            AnsweredBy::Server { .. } => "language server".into(),
            AnsweredBy::Index { .. } => "index".into(),
        }
    }

    /// The tooltip: where `kind`'s answer came from, and why.
    pub fn details(&self, kind: NavKind) -> String {
        let what = kind.title();
        let (mut text, problems) = match self {
            AnsweredBy::Server { problems, .. } => (
                format!("{what} from the language server, {}", self.label()),
                problems,
            ),
            AnsweredBy::Index { why, problems } => (
                format!("{what} from the symbol index. {}", why.sentence()),
                problems,
            ),
        };
        for p in problems {
            text.push_str(&format!("\n{}: {}", p.server, p.message));
        }
        text
    }
}

/// A small chip saying who answered (`id` makes it hoverable): a ⚡ and the
/// server's id in `bolt` for a language server, a tree and "index" in
/// `text_muted` for the symbol index, with [`AnsweredBy::details`] in a
/// tooltip.
pub fn chip(id: impl Into<ElementId>, source: &AnsweredBy, kind: NavKind, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let (glyph, color, fill) = match source {
        AnsweredBy::Server { .. } => (Icon::Zap, p.bolt.hsla(), p.bolt.hsla().opacity(0.14)),
        AnsweredBy::Index { .. } => (Icon::ListTree, p.text_muted.hsla(), p.surface_strong.hsla()),
    };
    let details: SharedString = source.details(kind).into();
    div()
        .id(id)
        .test_support()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(6.))
        .py(px(1.))
        .rounded(px(6.))
        .bg(fill)
        .text_size(m.text_label)
        .text_color(color)
        .whitespace_nowrap()
        .child(icon(glyph, px(10.), color))
        .child(SharedString::from(source.label()))
        .tooltip(move |_, cx| tooltip(details.clone(), cx))
        .into_any_element()
}

#[cfg(test)]
mod unit {
    use super::*;
    use coqo_protocol::methods::intellisense::OnSource;

    fn lang(on: bool, state: LanguageState) -> LanguageInfo {
        LanguageInfo {
            id: "kotlin".into(),
            name: "Kotlin".into(),
            extensions: vec!["kt".into()],
            server: "kotlin-lsp".into(),
            server_label: "kotlin-lsp".into(),
            on,
            source: OnSource::Workspace,
            woken_by_agent: false,
            state,
            rss_bytes: None,
            estimate_bytes: None,
            files: 1,
            progress: None,
            message: None,
            install: None,
            needs: None,
            stalled: false,
            log: None,
            ask: None,
            note: None,
            expired: false,
        }
    }

    #[test]
    fn only_a_ready_server_is_asked() {
        use LanguageState as S;
        let kotlin = || "Kotlin".to_owned();
        assert_eq!(route(None), Route::Server);
        assert_eq!(route(Some(&lang(true, S::Ready))), Route::Server);
        assert_eq!(
            route(Some(&lang(false, S::Sleeping))),
            Route::Index(Why::Off { what: kotlin() })
        );
        assert_eq!(
            route(Some(&lang(false, S::Ready))),
            Route::Index(Why::Off { what: kotlin() }),
            "off is off, whatever the last state"
        );
        for (state, why) in [
            (S::Sleeping, Why::Starting { language: kotlin() }),
            (S::Starting, Why::Starting { language: kotlin() }),
            (S::Indexing, Why::Indexing { language: kotlin() }),
            (S::Failed, Why::Crashed { language: kotlin() }),
            (S::Missing, Why::Missing { language: kotlin() }),
            (S::Installing, Why::Missing { language: kotlin() }),
        ] {
            assert_eq!(
                route(Some(&lang(true, state))),
                Route::Index(why),
                "{state:?}"
            );
        }
    }

    #[test]
    fn the_details_say_who_answered_and_why() {
        let server = AnsweredBy::Server {
            servers: vec!["kotlin-lsp".into()],
            problems: Vec::new(),
        };
        assert_eq!(server.label(), "kotlin-lsp");
        assert_eq!(
            server.details(NavKind::Definition),
            "Definitions from the language server, kotlin-lsp"
        );
        let index = AnsweredBy::Index {
            why: Why::ServerFailed {
                server: Some("kotlin-lsp".into()),
            },
            problems: vec![ServerProblem {
                server: "kotlin-lsp".into(),
                message: "internal error".into(),
            }],
        };
        assert_eq!(index.label(), "index");
        assert_eq!(
            index.details(NavKind::References),
            "References from the symbol index. kotlin-lsp could not answer\nkotlin-lsp: internal error"
        );
    }
}
