// SPDX-License-Identifier: Apache-2.0

//! The Code hosts page of the Settings tab (issue #102, ADR 0038).
//!
//! Every code host (github.com, and the GitHub Enterprise Servers the user
//! added) with who is signed in and where the token comes from: Coqo's
//! keychain or the user's gh. Per host: **Sign in** (the OAuth device flow,
//! when an OAuth app is set up for it), **Use gh's login**, **Paste token**
//! (checked with the host before it is kept), **Sign out** (forgets Coqo's
//! token; gh's login is never touched) and **Remove**. **Add host** asks
//! for the provider (GitHub only, for now) and the address.
//!
//! The page never sees a token after it is pasted: the daemon keeps it.

use std::collections::HashMap;

use coqo_protocol::Secret;
use coqo_protocol::methods::codehosts::{
    self as chm, AddParams, CodeHostsList, GhState, HostParams, HostStatus, ListParams,
    SetTokenParams, TokenOrigin,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, ClipboardItem, Context, ElementId, Entity, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement, Styled as _, Subscription, Task, Window, div,
        prelude::FluentBuilder as _, px,
    },
    input::{PromptInput, SecretInput},
    widgets::{TestSupportExt as _, panel, primary, raised},
};

use super::page::{CustomPage, register_page};
use crate::daemon::{Daemon, DaemonError, DaemonEvent};

/// The page's id in the section list.
pub const PAGE: &str = "code-hosts";

/// Register the page: after Skeleton (30), before Updates (40).
pub fn register(cx: &mut App) {
    register_page(
        cx,
        CustomPage::new(PAGE, "Code hosts", 35, |window, cx| {
            cx.new(|cx| CodeHostsPage::new(window, cx)).into()
        }),
    );
}

/// A host's key in the page's maps: `provider/host`.
fn key(provider: &str, host: &str) -> String {
    format!("{provider}/{host}")
}

/// The Code hosts page. See the module docs.
pub struct CodeHostsPage {
    list: Option<CodeHostsList>,
    /// Why the page couldn't do something, page-wide (adding a host).
    error: Option<String>,
    /// Per host: why the last action failed.
    host_errors: HashMap<String, String>,
    /// The host whose action is running.
    busy: std::collections::HashSet<String>,
    /// The host whose token is being pasted.
    pasting: Option<String>,
    token: Entity<SecretInput>,
    adding: bool,
    provider: String,
    address: Entity<PromptInput>,
    client_id: Entity<PromptInput>,
    _fetch: Option<Task<()>>,
    _follow: Option<Task<()>>,
    /// The running actions, by host (`None`: the page's), so one starting
    /// doesn't drop another.
    _actions: std::collections::HashMap<Option<String>, Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl CodeHostsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let token = cx.new(|cx| SecretInput::new("Personal access token", window, cx));
        let address = cx.new(|cx| PromptInput::new("ghe.example.com", 1, 1, window, cx));
        let client_id = cx.new(|cx| {
            PromptInput::new(
                "OAuth app client id, for signing in (optional)",
                1,
                1,
                window,
                cx,
            )
        });
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this: &mut Self, _, event, cx| {
                if *event == DaemonEvent::Connected {
                    this.follow(cx);
                    this.fetch(cx);
                }
            }));
        }
        let mut page = Self {
            list: None,
            error: None,
            host_errors: HashMap::new(),
            busy: Default::default(),
            pasting: None,
            token,
            adding: false,
            provider: coqo_host_auth_provider(),
            address,
            client_id,
            _fetch: None,
            _follow: None,
            _actions: Default::default(),
            _subscriptions: subscriptions,
        };
        page.follow(cx);
        page.fetch(cx);
        page
    }

    /// The hosts, as the page last fetched them.
    pub fn hosts(&self) -> &[HostStatus] {
        self.list.as_ref().map_or(&[], |l| &l.hosts)
    }

    /// List the hosts again.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let list = daemon.read(cx).request::<chm::List>(ListParams {});
        self._fetch = Some(cx.spawn(async move |this, cx| {
            let result = list.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(list) => {
                        this.list = Some(list);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(format!("Couldn't list the code hosts: {e}")),
                }
                cx.notify();
            });
        }));
    }

    /// Follow `codehosts/changes` (a sign-in finishing): each is a fetch.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let subscribe = daemon.read(cx).subscribe::<chm::Changes>(ListParams {});
        self._follow = Some(cx.spawn(async move |this, cx| {
            let Ok(mut events) = subscribe.await else {
                return;
            };
            while let Some(Ok(_)) = events.next().await {
                if this.update(cx, |this, cx| this.fetch(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Run `request` for `host` (or the page, for `None`): the host is busy
    /// until it answers; an error shows under the host; then list again.
    fn run<T: 'static>(
        &mut self,
        host: Option<String>,
        request: impl std::future::Future<Output = Result<T, DaemonError>> + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(h) = &host {
            self.busy.insert(h.clone());
        }
        let action_key = host.clone();
        if let Some(h) = &host {
            self.host_errors.remove(h);
        } else {
            self.error = None;
        }
        cx.notify();
        let action = cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(h) = &host {
                    this.busy.remove(h);
                }
                this._actions.remove(&host);
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(e) => match host {
                        Some(h) => {
                            this.host_errors.insert(h, e.to_string());
                        }
                        None => this.error = Some(e.to_string()),
                    },
                }
                this.fetch(cx);
                cx.notify();
            });
        });
        self._actions.insert(action_key, action);
    }

    fn host_params(host: &HostStatus) -> HostParams {
        HostParams {
            provider: host.provider.clone(),
            host: host.host.clone(),
        }
    }

    fn daemon(&mut self, cx: &mut Context<Self>) -> Option<Entity<Daemon>> {
        let daemon = Daemon::global(cx);
        if daemon.is_none() {
            self.error = Some(DaemonError::NotConnected.to_string());
            cx.notify();
        }
        daemon
    }

    fn sign_in(&mut self, host: &HostStatus, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<chm::SignIn>(Self::host_params(host));
        self.run(
            Some(key(&host.provider, &host.host)),
            request,
            |_, _, _| {},
            cx,
        );
    }

    fn cancel_sign_in(&mut self, host: &HostStatus, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<chm::CancelSignIn>(Self::host_params(host));
        self.run(
            Some(key(&host.provider, &host.host)),
            request,
            |_, _, _| {},
            cx,
        );
    }

    fn use_gh(&mut self, host: &HostStatus, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<chm::UseGh>(Self::host_params(host));
        self.run(
            Some(key(&host.provider, &host.host)),
            request,
            |_, _, _| {},
            cx,
        );
    }

    fn sign_out(&mut self, host: &HostStatus, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<chm::SignOut>(Self::host_params(host));
        self.run(
            Some(key(&host.provider, &host.host)),
            request,
            |_, _, _| {},
            cx,
        );
    }

    fn remove(&mut self, host: &HostStatus, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<chm::Remove>(Self::host_params(host));
        self.run(
            Some(key(&host.provider, &host.host)),
            request,
            |_, _, _| {},
            cx,
        );
    }

    fn start_paste(&mut self, host: &HostStatus, window: &mut Window, cx: &mut Context<Self>) {
        self.pasting = Some(key(&host.provider, &host.host));
        self.token.update(cx, |input, cx| input.clear(window, cx));
        cx.notify();
    }

    fn save_token(&mut self, host: &HostStatus, window: &mut Window, cx: &mut Context<Self>) {
        // The field is emptied at once: the daemon has the token now.
        let token = Secret::new(self.token.update(cx, |input, cx| input.take(window, cx)));
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<chm::SetToken>(SetTokenParams {
            provider: host.provider.clone(),
            host: host.host.clone(),
            token,
        });
        self.run(
            Some(key(&host.provider, &host.host)),
            request,
            |this, _, _| this.pasting = None,
            cx,
        );
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.address.read(cx).text(cx);
        let client_id = self.client_id.read(cx).text(cx);
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<chm::Add>(AddParams {
            provider: self.provider.clone(),
            address,
            oauth_client_id: Some(client_id).filter(|id| !id.trim().is_empty()),
        });
        let (address, client_id) = (self.address.clone(), self.client_id.clone());
        let window_handle = window.window_handle();
        self.run(
            None,
            request,
            move |this, _, cx| {
                this.adding = false;
                let _ = window_handle.update(cx, |_, window, cx| {
                    address.update(cx, |i, cx| i.set_text("", window, cx));
                    client_id.update(cx, |i, cx| i.set_text("", window, cx));
                });
            },
            cx,
        );
    }
}

/// The only provider for now.
fn coqo_host_auth_provider() -> String {
    "github".into()
}

fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    strong: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement {
    let t = cx.tokens();
    let base = div()
        .px(px(12.))
        .py(px(5.))
        .rounded(px(10.))
        .text_size(t.metrics.text_sm)
        .cursor_pointer()
        .child(label.into());
    let base = if strong {
        primary(base, cx).font_weight(FontWeight::SEMIBOLD)
    } else {
        raised(base, cx).text_color(t.palette.text.hsla())
    };
    base.id(id).test_support()
}

/// Where the token comes from, for people.
fn origin_text(host: &HostStatus) -> &'static str {
    match host.origin {
        Some(TokenOrigin::Keychain) => "Token in Coqo's keychain",
        Some(TokenOrigin::Gh) => "Token from the GitHub CLI (gh)",
        None => "No token",
    }
}

fn gh_text(gh: GhState) -> &'static str {
    match gh {
        GhState::LoggedIn => "gh is logged in here",
        GhState::LoggedOut => "gh is not logged in here",
        GhState::Missing => "gh is not installed",
        GhState::Failed => "gh didn't answer",
    }
}

impl CodeHostsPage {
    fn host_card(&self, host: &HostStatus, window: &Window, cx: &Context<Self>) -> AnyElement {
        let _ = window;
        let t = cx.tokens();
        let p = &t.palette;
        let k = key(&host.provider, &host.host);
        let id = |what: &str| SharedString::from(format!("ch-{what}-{}", host.host));
        let busy = self.busy.contains(k.as_str());
        let signed_in = host.origin.is_some() && host.user.is_some();
        let warn_box = |id: SharedString, text: String| {
            div()
                .id(id)
                .test_support()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(p.surface.mix(p.rose, 0.14).hsla())
                .border_1()
                .border_color(p.rose.alpha(0.35))
                .text_size(t.metrics.text_sm)
                .child(text)
        };

        let who = match (&host.user, host.origin) {
            (Some(user), Some(_)) => format!("Signed in as @{user}"),
            (None, Some(_)) => "Token not checked".to_owned(),
            _ => "Not signed in".to_owned(),
        };
        let status_line = format!("{} · {}", origin_text(host), gh_text(host.gh));

        let title = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(host.host.clone()),
                            )
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .text_size(t.metrics.text_label)
                                    .bg(p.surface_strong.hsla())
                                    .text_color(p.text_muted.hsla())
                                    .child(host.provider_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(id("source"))
                            .test_support()
                            .mt(px(2.))
                            .text_size(t.metrics.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(status_line),
                    ),
            )
            .child(
                div()
                    .id(id("user"))
                    .test_support()
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(8.))
                    .text_size(t.metrics.text_sm)
                    .when(signed_in, |d| {
                        d.bg(p.surface.mix(p.sage, 0.25).hsla())
                            .text_color(p.text.hsla())
                    })
                    .when(!signed_in, |d| {
                        d.bg(p.surface_strong.hsla())
                            .text_color(p.text_muted.hsla())
                    })
                    .child(who),
            );

        let pasting = self.pasting.as_deref() == Some(k.as_str());
        let mut actions = div().flex().flex_wrap().items_center().gap(px(8.));
        if busy {
            actions = actions.child(
                div()
                    .id(id("busy"))
                    .test_support()
                    .text_size(t.metrics.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child("Working…"),
            );
        } else if host.sign_in.is_none() && !pasting {
            let h = host.clone();
            if host.device_flow {
                let h = h.clone();
                actions = actions.child(
                    button(id("sign-in"), "Sign in", !signed_in, cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.sign_in(&h, cx))),
                );
            }
            if host.gh == GhState::LoggedIn && host.origin != Some(TokenOrigin::Gh) {
                let h = h.clone();
                actions = actions.child(
                    button(
                        id("use-gh"),
                        "Use gh's login",
                        !signed_in && !host.device_flow,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.use_gh(&h, cx))),
                );
            }
            {
                let h = h.clone();
                actions = actions.child(button(id("paste"), "Paste token", false, cx).on_click(
                    cx.listener(move |this, _, window, cx| this.start_paste(&h, window, cx)),
                ));
            }
            if host.origin.is_some() {
                let h = h.clone();
                actions = actions.child(
                    button(id("sign-out"), "Sign out", false, cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.sign_out(&h, cx))),
                );
            }
            if host.removable {
                let h = h.clone();
                actions = actions.child(
                    button(id("remove"), "Remove", false, cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(&h, cx))),
                );
            }
        }

        let pending = host.sign_in.as_ref().map(|pending| {
            let uri = pending.verification_uri.clone();
            let code = pending.user_code.clone();
            let h = host.clone();
            div()
                .id(id("pending"))
                .test_support()
                .flex()
                .flex_col()
                .gap(px(8.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(10.))
                .bg(p.panel_raised.hsla())
                .border_1()
                .border_color(p.sage.alpha(0.5))
                .child(
                    div()
                        .text_size(t.metrics.text_sm)
                        .child(format!("Enter this code at {uri}, then approve Coqo:")),
                )
                .child(
                    div()
                        .id(id("code"))
                        .test_support()
                        .text_size(px(20.))
                        .font_family(t.metrics.font_mono.clone())
                        .font_weight(FontWeight::BOLD)
                        .child(code.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            button(id("open"), "Open the page", true, cx)
                                .on_click(move |_, _, cx: &mut App| cx.open_url(&uri)),
                        )
                        .child(button(id("copy"), "Copy code", false, cx).on_click(
                            move |_, _, cx: &mut App| {
                                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()))
                            },
                        ))
                        .child(button(id("cancel"), "Cancel", false, cx).on_click(
                            cx.listener(move |this, _, _, cx| this.cancel_sign_in(&h, cx)),
                        ))
                        .child(
                            div()
                                .text_size(t.metrics.text_sm)
                                .text_color(p.text_muted.hsla())
                                .child("Waiting for approval…"),
                        ),
                )
        });

        let paste = pasting.then(|| {
            let save = host.clone();
            div()
                .id(id("paste-form"))
                .test_support()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child(
                            "A classic personal access token with the repo and read:org scopes. Coqo checks it with the host, then keeps it in your OS keychain.",
                        ),
                )
                .child(
                    div()
                        .id(id("token"))
                        .test_support()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .bg(p.ground.hsla())
                        .text_size(t.metrics.text_sm)
                        .child(self.token.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(button(id("save-token"), "Save", true, cx).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.save_token(&save, window, cx)
                            }),
                        ))
                        .child(button(id("cancel-paste"), "Cancel", false, cx).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.pasting = None;
                                cx.notify();
                            }),
                        )),
                )
        });

        let missing = (!host.missing_scopes.is_empty()).then(|| {
            warn_box(
                id("scopes"),
                format!(
                    "This token lacks {}. The PR Inbox needs repo (pull requests, reviews, checks) and read:org (your teams' review requests).",
                    host.missing_scopes.join(" and ")
                ),
            )
        });
        let problem = host
            .problem
            .clone()
            .map(|text| warn_box(id("problem"), text));
        let sign_in_error = host
            .sign_in_error
            .clone()
            .map(|text| warn_box(id("sign-in-error"), text));
        let action_error = self
            .host_errors
            .get(&k)
            .cloned()
            .map(|text| warn_box(id("error"), text));

        div()
            .id(id("host"))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(12.))
            .bg(p.panel_raised.hsla())
            .child(title)
            .children(pending)
            .children(paste)
            .children(missing)
            .children(problem)
            .children(sign_in_error)
            .children(action_error)
            .child(actions)
            .into_any_element()
    }

    fn add_form(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        if !self.adding {
            return div()
                .child(
                    button("ch-add", "Add host", false, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.adding = true;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element();
        }
        let providers = self.list.as_ref().map_or(&[][..], |l| &l.providers[..]);
        let label = providers
            .iter()
            .find(|pr| pr.id == self.provider)
            .map_or("Address".to_owned(), |pr| pr.add_host_label.clone());
        let field = |id: &'static str, input: &Entity<PromptInput>| {
            div()
                .id(id)
                .test_support()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(10.))
                .bg(p.ground.hsla())
                .text_size(t.metrics.text_sm)
                .child(input.clone())
        };
        div()
            .id("ch-add-form")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(12.))
            .bg(p.panel_raised.hsla())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_size(t.metrics.text_sm).child("Provider"))
                    .children(providers.iter().map(|pr| {
                        let chosen = pr.id == self.provider;
                        let pick = pr.id.clone();
                        button(
                            SharedString::from(format!("ch-provider-{}", pr.id)),
                            pr.name.clone(),
                            chosen,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.provider = pick.clone();
                            cx.notify();
                        }))
                    })),
            )
            .child(
                div()
                    .text_size(t.metrics.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child(label),
            )
            .child(field("ch-address", &self.address))
            .child(field("ch-client-id", &self.client_id))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button("ch-add-save", "Add", true, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    )
                    .child(
                        button("ch-add-cancel", "Cancel", false, cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.adding = false;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .into_any_element()
    }
}

impl Render for CodeHostsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = &t.palette;
        let cards: Vec<AnyElement> = self
            .hosts()
            .iter()
            .map(|host| self.host_card(host, window, cx))
            .collect();
        let loading = self.list.is_none();
        panel(p.panel, cx)
            .id("settings-code-hosts")
            .test_support()
            .size_full()
            .px(px(18.))
            .py(px(18.))
            .gap(px(12.))
            .overflow_y_scroll()
            .child(
                div()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Code hosts"),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_color(p.text_muted.hsla())
                            .child("Where your pull requests live. Coqo reads them with your own login: a token in your OS keychain, or the GitHub CLI's."),
                    ),
            )
            .when_some(self.error.clone(), |d, error| {
                d.child(
                    div()
                        .id("ch-page-error")
                        .test_support()
                        .px(px(14.))
                        .py(px(10.))
                        .rounded(px(12.))
                        .bg(p.surface.mix(p.rose, 0.14).hsla())
                        .border_1()
                        .border_color(p.rose.alpha(0.35))
                        .text_size(t.metrics.text_sm)
                        .child(error),
                )
            })
            .when(loading, |d| {
                d.child(
                    div()
                        .text_color(p.text_muted.hsla())
                        .child("Loading…"),
                )
            })
            .children(cards)
            .child(self.add_form(cx))
    }
}

#[cfg(test)]
#[path = "code_hosts_tests.rs"]
mod tests;
