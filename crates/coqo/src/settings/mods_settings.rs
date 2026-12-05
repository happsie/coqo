// SPDX-License-Identifier: Apache-2.0

//! A mod's own settings on Settings → Mods (#944, ADR 0055 "Mod
//! settings"): the section a card's **Settings** entry opens under it, with
//! the page's own widgets (a switch, a segmented choice, a text field) and a
//! secret field that says whether a secret is set, and sets, replaces or
//! removes it, never showing it.
//!
//! Values are written to the user's `settings.toml` with `settings/set`
//! (key `mods."<id>".<key>`); secrets go to the daemon's keychain with
//! `mods/setSecretSetting` and `mods/clearSecretSetting`. The secret field
//! hands its text over and empties itself, as the code hosts' token field
//! does, so a secret lives in the UI only until it is sent.

use std::collections::HashMap;

use coqo_mods::manifest::settings_key;
use coqo_protocol::Secret;
use coqo_protocol::methods::mods::{
    ModSetting, ModSettingType, SecretSettingParams, SettingKeyParams,
};
use coqo_protocol::methods::settings::{self as setm, FieldKind};
use coqo_ui::gpui::{Focusable as _, Subscription};
use coqo_ui::input::{SecretInput, SecretInputEvent};
use serde_json::Value;

use super::super::page::{SAVE_PAUSE, parse_text, segment, segmented, value_text};
use super::*;

/// The open section of one mod.
pub struct OwnSettings {
    /// The mod.
    pub id: String,
    /// The text fields of its string and number settings, by key.
    inputs: HashMap<String, Entity<PromptInput>>,
    /// A save waiting for the typing to pause, by key.
    pending: HashMap<String, Task<()>>,
    /// Why the last write of a setting failed, by key.
    pub errors: HashMap<String, String>,
    /// The secret being set or replaced: its key and field.
    secret: Option<(String, Entity<SecretInput>)>,
    /// A secret is on its way to the daemon.
    pub sending: bool,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for OwnSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnSettings")
            .field("id", &self.id)
            .field("errors", &self.errors)
            .field("secret", &self.secret.as_ref().map(|(k, _)| k))
            .finish_non_exhaustive()
    }
}

impl OwnSettings {
    /// The text in `key`'s field (tests).
    #[cfg(test)]
    pub fn input_text(&self, key: &str, cx: &App) -> Option<String> {
        self.inputs.get(key).map(|i| i.read(cx).text(cx))
    }
}

/// The text a field shows for a setting that has none: its placeholder, or
/// its default.
pub fn hint(s: &ModSetting) -> String {
    if let Some(p) = s.placeholder.as_ref().filter(|p| !p.is_empty()) {
        return p.clone();
    }
    match &s.default {
        Some(v) => format!("Default: {}", value_text(v)),
        None => String::new(),
    }
}

/// A field's text as the value `settings/set` writes: `None` (back to the
/// default) when empty.
pub fn text_value(s: &ModSetting, text: &str) -> Result<Option<Value>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let kind = match s.kind {
        ModSettingType::Number if s.integer => FieldKind::Integer,
        ModSettingType::Number => FieldKind::Number,
        _ => FieldKind::String,
    };
    parse_text(kind, text).map(Some)
}

/// What the consent dialog says a mod asks for: each setting's title, a
/// secret marked as kept in the keychain.
pub fn asks_for(settings: &[ModSetting]) -> String {
    settings
        .iter()
        .map(|s| {
            if s.kind == ModSettingType::Secret {
                format!("{} (kept in your keychain)", s.title)
            } else {
                s.title.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The titles of the settings a mod still needs.
pub fn missing_titles(m: &ModInfo) -> Vec<&str> {
    m.contributions
        .settings
        .iter()
        .filter(|s| s.missing)
        .map(|s| s.title.as_str())
        .collect()
}

impl ModsPage {
    /// Open mod `id`'s own settings under its card (its card's Settings
    /// entry, the Needs setup row, and a mod view's `open_settings`, through
    /// the page's reveal).
    pub fn open_settings(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.more = None;
        if self.own.as_ref().is_some_and(|o| o.id == id) {
            cx.notify();
            return;
        }
        let Some(m) = self.mods().iter().find(|m| m.id == id).cloned() else {
            return;
        };
        let mut own = OwnSettings {
            id: id.to_owned(),
            inputs: HashMap::new(),
            pending: HashMap::new(),
            errors: HashMap::new(),
            secret: None,
            sending: false,
            _subscriptions: Vec::new(),
        };
        for s in &m.contributions.settings {
            if !matches!(s.kind, ModSettingType::String | ModSettingType::Number) {
                continue;
            }
            let text = s.value.as_ref().map(value_text).unwrap_or_default();
            let placeholder = hint(s);
            let input = cx.new(|cx| {
                let mut input = PromptInput::new(placeholder, 1, 1, window, cx);
                input.set_text(text, window, cx);
                input
            });
            let key = s.key.clone();
            own._subscriptions.push(cx.subscribe(
                &input,
                move |this, input, event: &PromptInputEvent, cx| match event {
                    PromptInputEvent::Submit => {
                        let text = input.read(cx).text(cx);
                        this.commit_text(&key, &text, cx);
                    }
                    PromptInputEvent::Changed => {
                        // The daemon's value again (the field following
                        // it, or typed back): nothing to save.
                        let text = input.read(cx).text(cx);
                        let saved = this.own_setting(&key).and_then(|s| s.value);
                        if text.trim() == saved.as_ref().map(value_text).unwrap_or_default() {
                            if let Some(own) = this.own.as_mut() {
                                own.pending.remove(&key);
                            }
                            return;
                        }
                        let saving = key.clone();
                        let weak = input.downgrade();
                        let pause = cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(SAVE_PAUSE).await;
                            let Some(input) = weak.upgrade() else {
                                return;
                            };
                            let text = cx.update(|cx| input.read(cx).text(cx));
                            this.update(cx, |this, cx| this.commit_text(&saving, &text, cx))
                                .ok();
                        });
                        if let Some(own) = this.own.as_mut() {
                            own.pending.insert(key.clone(), pause);
                        }
                    }
                    _ => {}
                },
            ));
            own.inputs.insert(s.key.clone(), input);
        }
        self.own = Some(own);
        cx.notify();
    }

    /// Close the open section.
    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.own = None;
        cx.notify();
    }

    /// The open section (tests).
    #[cfg(test)]
    pub fn own_settings(&self) -> Option<&OwnSettings> {
        self.own.as_ref()
    }

    /// The setting `key` of the open section's mod.
    fn own_setting(&self, key: &str) -> Option<ModSetting> {
        let id = &self.own.as_ref()?.id;
        self.mods()
            .iter()
            .find(|m| &m.id == id)?
            .contributions
            .settings
            .iter()
            .find(|s| s.key == key)
            .cloned()
    }

    /// Save the text of `key`'s field.
    pub fn commit_text(&mut self, key: &str, text: &str, cx: &mut Context<Self>) {
        let Some(s) = self.own_setting(key) else {
            return;
        };
        let Some(own) = self.own.as_mut() else { return };
        own.pending.remove(key);
        match text_value(&s, text) {
            Ok(value) if value == s.value => {
                own.errors.remove(key);
                cx.notify();
            }
            Ok(value) => self.write_setting(key, value, cx),
            Err(e) => {
                own.errors.insert(key.to_owned(), e);
                cx.notify();
            }
        }
    }

    /// Write `key` of the open section's mod to the user's file; `None`
    /// removes it, so its default applies.
    pub fn write_setting(&mut self, key: &str, value: Option<Value>, cx: &mut Context<Self>) {
        let Some(id) = self.own.as_ref().map(|o| o.id.clone()) else {
            return;
        };
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<setm::Set>(setm::SetParams {
            key: settings_key(&id, key),
            value,
            workspace: None,
        });
        let key = key.to_owned();
        self._own_action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(own) = this.own.as_mut().filter(|o| o.id == id) {
                    match result {
                        Ok(_) => own.errors.remove(&key),
                        Err(e) => own.errors.insert(key, e.to_string()),
                    };
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    /// Show the secret field of `key`.
    pub fn edit_secret(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(own) = self.own.as_mut() else { return };
        let input = cx.new(|cx| SecretInput::new("Paste it here", window, cx));
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        own._subscriptions.push(cx.subscribe_in(
            &input,
            window,
            |this, _, event: &SecretInputEvent, window, cx| {
                if *event == SecretInputEvent::Submit {
                    this.save_secret(window, cx);
                }
            },
        ));
        own.errors.remove(key);
        own.secret = Some((key.to_owned(), input));
        cx.notify();
    }

    /// Fill the secret field (tests).
    #[cfg(test)]
    pub fn set_secret_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, input)) = self.own.as_ref().and_then(|o| o.secret.clone()) {
            input.update(cx, |i, cx| i.set_text(text, window, cx));
        }
    }

    /// **Save** of the secret field.
    pub fn save_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, input)) = self.own.as_ref().and_then(|o| o.secret.clone()) else {
            return;
        };
        // The field is emptied at once: the daemon has it now.
        let text = input.update(cx, |i, cx| i.take(window, cx));
        self.send_secret(key, text, cx);
    }

    fn send_secret(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        let Some(own) = self.own.as_mut() else { return };
        if text.is_empty() {
            own.errors.insert(key, "Paste the value first.".into());
            cx.notify();
            return;
        }
        let id = own.id.clone();
        own.sending = true;
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<mm::SetSecretSetting>(SecretSettingParams {
                id: id.clone(),
                key: key.clone(),
                value: Secret::new(text),
            });
        self._own_action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(own) = this.own.as_mut().filter(|o| o.id == id) {
                    own.sending = false;
                    match result {
                        Ok(_) => {
                            own.secret = None;
                            own.errors.remove(&key);
                        }
                        Err(e) => {
                            own.errors.insert(key, e.to_string());
                        }
                    }
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// **Remove** of a secret: out of the keychain.
    pub fn clear_secret(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(id) = self.own.as_ref().map(|o| o.id.clone()) else {
            return;
        };
        let Some(daemon) = self.daemon(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<mm::ClearSecretSetting>(SettingKeyParams {
                id: id.clone(),
                key: key.to_owned(),
            });
        let key = key.to_owned();
        self._own_action = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(own) = this.own.as_mut().filter(|o| o.id == id) {
                    match result {
                        Ok(_) => own.errors.remove(&key),
                        Err(e) => own.errors.insert(key, e.to_string()),
                    };
                }
                this.fetch(cx);
                cx.notify();
            });
        }));
    }

    /// Keep the text fields in step with the daemon's values (a hand edit,
    /// another window) unless one is being typed in or has an error.
    pub(super) fn sync_own_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(own) = self.own.as_ref() else { return };
        let Some(m) = self.mods().iter().find(|m| m.id == own.id) else {
            return;
        };
        let mut updates = Vec::new();
        for s in &m.contributions.settings {
            let Some(input) = own.inputs.get(&s.key) else {
                continue;
            };
            let editing = own.pending.contains_key(&s.key)
                || own.errors.contains_key(&s.key)
                || input.focus_handle(cx).contains_focused(window, cx);
            let text = s.value.as_ref().map(value_text).unwrap_or_default();
            if !editing && input.read(cx).text(cx).trim() != text {
                updates.push((input.clone(), text));
            }
        }
        for (input, text) in updates {
            input.update(cx, |i, cx| i.set_text(text, window, cx));
        }
    }

    /// The card's "Needs setup" row, while a required setting has no value.
    pub(super) fn needs_setup_row(&self, m: &ModInfo, cx: &Context<Self>) -> Option<AnyElement> {
        let missing = missing_titles(m);
        if missing.is_empty() {
            return None;
        }
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let full = format!("Needs setup: {}", missing.join(", "));
        let open = self.own.as_ref().is_some_and(|o| o.id == m.id);
        let mod_id = m.id.clone();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(Icon::CircleAlert, px(14.), p.sand.hsla()))
                .child(
                    div()
                        .id(id("needs-setup"))
                        .test_support()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.sand.hsla())
                        .tooltip(move |_, cx| tooltip(full.clone(), cx))
                        .child("Needs setup"),
                )
                .when(!open, |d| {
                    d.child(
                        button(id("set-up"), "Set up", true, cx).on_click(cx.listener(
                            move |this, _, window, cx| this.open_settings(&mod_id, window, cx),
                        )),
                    )
                })
                .into_any_element(),
        )
    }

    /// The open section under mod `m`'s card.
    pub(super) fn own_settings_view(&self, m: &ModInfo, cx: &Context<Self>) -> Option<AnyElement> {
        let own = self.own.as_ref().filter(|o| o.id == m.id)?;
        let t = cx.tokens();
        let p = &t.palette;
        let id = |what: &str| SharedString::from(format!("mod-{what}-{}", m.id));
        let rows: Vec<AnyElement> = m
            .contributions
            .settings
            .iter()
            .map(|s| self.own_setting_row(m, own, s, cx))
            .collect();
        Some(
            div()
                .id(id("own-settings"))
                .test_support()
                .flex()
                .flex_col()
                .px(px(14.))
                .py(px(6.))
                .rounded(px(10.))
                .bg(p.panel.hsla())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .pt(px(4.))
                        .child(
                            div()
                                .flex_1()
                                .text_size(t.metrics.text_label)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_subtle.hsla())
                                .child("SETTINGS"),
                        )
                        .child(
                            div()
                                .id(id("own-settings-close"))
                                .test_support()
                                .px(px(6.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .text_size(t.metrics.text_sm)
                                .text_color(p.text_muted.hsla())
                                .hover(|d| d.bg(p.surface.hsla()))
                                .child("Done")
                                .on_click(cx.listener(|this, _, _, cx| this.close_settings(cx))),
                        ),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    fn own_setting_row(
        &self,
        m: &ModInfo,
        own: &OwnSettings,
        s: &ModSetting,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let fid = |what: &str| SharedString::from(format!("mod-{what}-{}-{}", m.id, s.key));
        let key = s.key.clone();
        let current = s.value.clone().or_else(|| s.default.clone());
        let control: AnyElement = match s.kind {
            ModSettingType::Boolean => {
                let on = current.as_ref().and_then(Value::as_bool).unwrap_or(false);
                switch(fid("setting"), on, cx)
                    .test_support()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.write_setting(&key, Some(Value::Bool(!on)), cx)
                    }))
                    .into_any_element()
            }
            ModSettingType::Select => {
                let chosen = current
                    .as_ref()
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                segmented(cx)
                    .children(s.options.iter().map(|o| {
                        let (key, value) = (key.clone(), o.clone());
                        segment(
                            SharedString::from(format!("mod-setting-{}-{}-{o}", m.id, s.key)),
                            choice_label(o),
                            *o == chosen,
                            cx,
                        )
                        .test_support()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.write_setting(&key, Some(Value::String(value.clone())), cx)
                        }))
                    }))
                    .into_any_element()
            }
            ModSettingType::Secret => self.secret_control(m, own, s, cx),
            ModSettingType::String | ModSettingType::Number => {
                let field = div()
                    .id(fid("setting"))
                    .test_support()
                    .w(px(260.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(9.))
                    .bg(p.ground.hsla())
                    .text_size(t.metrics.text_sm);
                match own.inputs.get(&s.key) {
                    Some(input) => field.child(input.clone()).into_any_element(),
                    None => field.into_any_element(),
                }
            }
        };
        let reset = (s.set && s.kind != ModSettingType::Secret && s.default.is_some()).then(|| {
            let key = s.key.clone();
            div()
                .id(fid("setting-reset"))
                .test_support()
                .text_size(t.metrics.text_xs)
                .text_color(p.text_subtle.hsla())
                .cursor_pointer()
                .child("Reset")
                .on_click(cx.listener(move |this, _, _, cx| this.write_setting(&key, None, cx)))
        });
        let error = own.errors.get(&s.key).cloned();
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(div().text_color(p.text.hsla()).child(s.title.clone()))
                                    .when(s.missing, |d| {
                                        d.child(
                                            div()
                                                .id(fid("setting-required"))
                                                .test_support()
                                                .text_size(t.metrics.text_xs)
                                                .text_color(p.sand.hsla())
                                                .child("Required"),
                                        )
                                    }),
                            )
                            .when_some(s.description.clone(), |d, text| {
                                d.child(
                                    div()
                                        .text_size(t.metrics.text_sm)
                                        .text_color(p.text_muted.hsla())
                                        .child(text),
                                )
                            }),
                    )
                    .children(reset)
                    .child(control),
            )
            .when_some(error, |d, e| {
                d.child(
                    div()
                        .id(fid("setting-error"))
                        .test_support()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.rose.hsla())
                        .child(e),
                )
            })
            .into_any_element()
    }

    /// A secret's control: whether it is set, and Set… / Replace… and
    /// Remove; the field while one is being typed. Never the value.
    fn secret_control(
        &self,
        m: &ModInfo,
        own: &OwnSettings,
        s: &ModSetting,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let fid = |what: &str| SharedString::from(format!("mod-{what}-{}-{}", m.id, s.key));
        let editing = own
            .secret
            .as_ref()
            .filter(|(k, _)| *k == s.key)
            .map(|(_, input)| input.clone());
        if let Some(input) = editing {
            return div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .id(fid("secret-field"))
                        .test_support()
                        .w(px(220.))
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(9.))
                        .bg(p.ground.hsla())
                        .text_size(t.metrics.text_sm)
                        .child(input),
                )
                .child(
                    button(fid("secret-save"), "Save", true, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.save_secret(window, cx))),
                )
                .child(
                    button(fid("secret-cancel"), "Cancel", false, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Some(own) = this.own.as_mut() {
                                own.secret = None;
                            }
                            cx.notify();
                        },
                    )),
                )
                .into_any_element();
        }
        let key = s.key.clone();
        let status = div()
            .id(fid("secret-status"))
            .test_support()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(t.metrics.text_sm)
            .when(s.set, |d| {
                d.text_color(p.text_muted.hsla())
                    .child(icon(Icon::Check, px(12.), p.sage.hsla()))
                    .child("Set")
                    .tooltip(|_, cx| tooltip("Kept in your keychain", cx))
            })
            .when(!s.set, |d| {
                d.text_color(p.text_subtle.hsla()).child("Not set")
            });
        let set = button(
            fid("secret-set"),
            if s.set { "Replace…" } else { "Set…" },
            !s.set,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| this.edit_secret(&key, window, cx)));
        let key = s.key.clone();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(status)
            .child(set)
            .when(s.set, |d| {
                d.child(
                    button(fid("secret-remove"), "Remove", false, cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.clear_secret(&key, cx))),
                )
            })
            .into_any_element()
    }
}
