// SPDX-License-Identifier: Apache-2.0

//! The view of user-made tab clusters (the UI calls them "groups"): the
//! chip at the start of a run, the tab and chip context menus, and naming.

use super::*;
use crate::popup::popup;

impl Dock {
    /// Put a tab in a cluster of its group.
    pub fn group_tab(
        &mut self,
        tab: TabId,
        target: ClusterTarget,
        cx: &mut Context<Self>,
    ) -> Option<ClusterId> {
        let id = self.tree.group_tab(tab, target)?;
        self.menu = None;
        self.changed(cx);
        Some(id)
    }

    /// Take a tab out of its cluster.
    pub fn ungroup_tab(&mut self, tab: TabId, cx: &mut Context<Self>) {
        if self.tree.ungroup_tab(tab) {
            self.menu = None;
            self.changed(cx);
        }
    }

    pub fn rename_cluster(
        &mut self,
        pane: NodeId,
        id: ClusterId,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if self.tree.rename_cluster(pane, id, name) {
            self.changed(cx);
        }
    }

    pub fn recolor_cluster(
        &mut self,
        pane: NodeId,
        id: ClusterId,
        color: ClusterColor,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        if self.tree.recolor_cluster(pane, id, color) {
            self.changed(cx);
        }
    }

    /// Collapse an expanded cluster to its chip, or expand a collapsed one.
    pub fn toggle_cluster(
        &mut self,
        pane: NodeId,
        id: ClusterId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(collapsed) = self
            .tree
            .group(pane)
            .and_then(|g| g.cluster(id))
            .map(|c| c.collapsed)
        else {
            return;
        };
        let before = self.tree.group(pane).and_then(|g| g.active_tab());
        self.tree.set_cluster_collapsed(pane, id, !collapsed);
        let after = self.tree.group(pane).and_then(|g| g.active_tab());
        if before != after
            && self.active_group == pane
            && let Some(tab) = after
        {
            self.focus_tab(tab, window, cx);
        }
        self.changed(cx);
    }

    /// Dissolve a cluster; its tabs stay open where they are.
    pub fn ungroup_cluster(&mut self, pane: NodeId, id: ClusterId, cx: &mut Context<Self>) {
        self.menu = None;
        if self.tree.ungroup_cluster(pane, id) {
            self.changed(cx);
        }
    }

    /// Close a cluster and every tab in it.
    pub fn close_cluster(&mut self, pane: NodeId, id: ClusterId, cx: &mut Context<Self>) {
        self.menu = None;
        let closed = self.tree.close_cluster(pane, id);
        if closed.is_empty() {
            return;
        }
        for tab in closed {
            self.observers.remove(&tab.id);
            if let Some(tab) = self.tabs.remove(&tab.id) {
                tab.on_close(cx);
            }
        }
        self.changed(cx);
    }

    /// Close `tab` or some of its neighbours, each through [`close_tab`](Self::close_tab).
    pub fn close_tabs(&mut self, tab: TabId, which: CloseWhich, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(group) = self.tree.group_of(tab).and_then(|g| self.tree.group(g)) else {
            return;
        };
        for id in group.tabs_to_close(tab, which) {
            self.close_tab(id, cx);
        }
        cx.notify();
    }

    pub(super) fn open_tab_menu(&mut self, tab: TabId, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(pane) = self.tree.group_of(tab) else {
            return;
        };
        self.finish_rename(false, cx);
        self.menu = Some(DockMenu {
            at,
            pane,
            kind: MenuKind::Tab(tab),
            expanded: false,
        });
        cx.notify();
    }

    pub(super) fn open_cluster_menu(
        &mut self,
        pane: NodeId,
        cluster: ClusterId,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.finish_rename(false, cx);
        self.menu = Some(DockMenu {
            at,
            pane,
            kind: MenuKind::Cluster(cluster),
            expanded: false,
        });
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// Ask for a cluster's name, in a field at `at`.
    pub fn start_rename(
        &mut self,
        pane: NodeId,
        cluster: ClusterId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .tree
            .group(pane)
            .and_then(|g| g.cluster(cluster))
            .map(|c| c.name.clone())
        else {
            return;
        };
        self.menu = None;
        let input = cx.new(|cx| {
            let mut input = PromptInput::new("Group name", 1, 1, window, cx);
            input.set_text(name, window, cx);
            input
        });
        let events = cx.subscribe(&input, |this, _, event, cx| match event {
            PromptInputEvent::Submit => this.finish_rename(true, cx),
            PromptInputEvent::Cancel => this.finish_rename(false, cx),
            _ => {}
        });
        let focus = Focusable::focus_handle(input.read(cx), cx);
        window.focus(&focus, cx);
        self.renaming = Some(ClusterRename {
            at,
            pane,
            cluster,
            input,
            _events: events,
        });
        cx.notify();
    }

    /// End the rename, keeping the typed name if `accept`.
    pub(super) fn finish_rename(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        if accept {
            let name = renaming.input.read(cx).text(cx);
            self.rename_cluster(renaming.pane, renaming.cluster, &name, cx);
        }
        cx.notify();
    }

    pub(super) fn render_rename(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let renaming = self.renaming.as_ref()?;
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let card = popup("cluster-rename", cx)
            .test_support()
            .w(px(240.))
            .p(px(12.))
            .gap(px(8.))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.finish_rename(false, cx)))
            .child(
                div()
                    .text_size(m.text_label)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_subtle.hsla())
                    .child("Name the group"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_h(m.field_height)
                    .px(px(8.))
                    .rounded(m.radius_field)
                    .bg(p.ground.hsla())
                    .border_1()
                    .border_color(p.blue.alpha(0.6))
                    .child(renaming.input.clone()),
            );
        Some(anchored_card(renaming.at, card))
    }

    pub(super) fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu?;
        let pane = self.tree.group(menu.pane)?;
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut card = popup("dock-menu", cx)
            .test_support()
            .w(px(220.))
            .py(px(6.))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)));
        let (gid, at) = (menu.pane, menu.at);
        match menu.kind {
            MenuKind::Tab(tab) => {
                let own = pane.cluster_of(tab);
                let rows = [
                    ("dock-menu-close-tab", "Close", CloseWhich::This, Icon::X),
                    (
                        "dock-menu-close-left",
                        "Close all to the left",
                        CloseWhich::Left,
                        Icon::X,
                    ),
                    (
                        "dock-menu-close-right",
                        "Close all to the right",
                        CloseWhich::Right,
                        Icon::X,
                    ),
                    ("dock-menu-close-all", "Close all", CloseWhich::All, Icon::X),
                ];
                for (id, label, which, glyph) in rows {
                    // Nothing on that side: leave the item out.
                    if pane.tabs_to_close(tab, which).is_empty() {
                        continue;
                    }
                    card = card.child(tested(
                        menu_item(
                            id,
                            icon(glyph, px(14.), p.text.hsla()),
                            label.into(),
                            p.text,
                            &p,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.close_tabs(tab, which, cx)),
                        ),
                    ));
                }
                card = card.child(
                    div()
                        .h(px(1.))
                        .mx(px(12.))
                        .my(px(5.))
                        .bg(p.border_strong.hsla()),
                );
                card = card.child(tested(
                    menu_item(
                        "dock-menu-new-group",
                        icon(Icon::Plus, px(14.), p.text.hsla()),
                        "Add to new group".into(),
                        p.text,
                        &p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(id) = this.group_tab(tab, ClusterTarget::New, cx) {
                            this.start_rename(gid, id, at, window, cx);
                        }
                    })),
                ));
                let others: Vec<&Cluster> =
                    pane.clusters.iter().filter(|c| Some(c.id) != own).collect();
                if !others.is_empty() {
                    let chevron = if menu.expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    };
                    card = card.child(tested(
                        menu_item(
                            "dock-menu-add-to-group",
                            icon(chevron, px(14.), p.text.hsla()),
                            "Add to group".into(),
                            p.text,
                            &p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(menu) = this.menu.as_mut() {
                                menu.expanded = !menu.expanded;
                                cx.notify();
                            }
                        })),
                    ));
                    if menu.expanded {
                        for c in others {
                            let id = c.id;
                            card = card.child(tested(
                                menu_item(
                                    ("dock-menu-group", id.0),
                                    swatch(p.cluster(c.color)),
                                    cluster_title(c),
                                    p.text,
                                    &p,
                                )
                                .pl(px(26.))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.group_tab(tab, ClusterTarget::Existing(id), cx);
                                    },
                                )),
                            ));
                        }
                    }
                }
                if own.is_some() {
                    card = card.child(tested(
                        menu_item(
                            "dock-menu-remove",
                            icon(Icon::X, px(14.), p.text.hsla()),
                            "Remove from group".into(),
                            p.text,
                            &p,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.ungroup_tab(tab, cx))),
                    ));
                }
            }
            MenuKind::Cluster(id) => {
                let current = pane.cluster(id).map(|c| c.color);
                card = card
                    .child(tested(
                        menu_item(
                            "dock-menu-rename",
                            icon(Icon::FilePen, px(14.), p.text.hsla()),
                            "Rename…".into(),
                            p.text,
                            &p,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.start_rename(gid, id, at, window, cx);
                            },
                        )),
                    ))
                    .child(
                        div()
                            .id("dock-menu-colors")
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(6.))
                            .children(ClusterColor::ALL.into_iter().enumerate().map(
                                |(ix, color)| {
                                    let accent = p.cluster(color);
                                    let ring = if current == Some(color) {
                                        p.text.hsla()
                                    } else {
                                        gpui_kit::transparent_black()
                                    };
                                    div()
                                        .id(("dock-menu-color", ix))
                                        .test_support()
                                        .size(px(20.))
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .border_2()
                                        .border_color(ring)
                                        .cursor_pointer()
                                        .child(div().size(px(12.)).rounded_full().bg(accent.hsla()))
                                        .tooltip(move |_, cx| {
                                            crate::widgets::tooltip(color.label(), cx)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.recolor_cluster(gid, id, color, cx);
                                        }))
                                },
                            )),
                    )
                    .child(tested(
                        menu_item(
                            "dock-menu-ungroup",
                            icon(Icon::X, px(14.), p.text.hsla()),
                            "Ungroup".into(),
                            p.text,
                            &p,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.ungroup_cluster(gid, id, cx)),
                        ),
                    ))
                    .child(tested(
                        menu_item(
                            "dock-menu-close",
                            icon(Icon::Trash, px(14.), p.rose.hsla()),
                            "Close group".into(),
                            p.rose,
                            &p,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.close_cluster(gid, id, cx)),
                        ),
                    ));
            }
        }
        Some(anchored_card(at, card))
    }
}

/// Mark a menu row for UI tests.
fn tested(row: Stateful<gpui_kit::Div>) -> impl IntoElement {
    row.test_support()
}

fn anchored_card(at: Point<Pixels>, card: impl IntoElement) -> AnyElement {
    deferred(anchored().position(at).snap_to_window().child(card))
        .with_priority(3)
        .into_any_element()
}

fn menu_item(
    id: impl Into<ElementId>,
    lead: impl IntoElement,
    label: SharedString,
    color: Rgb,
    p: &Palette,
) -> Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(26.))
        .mx(px(4.))
        .px(px(8.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(color.hsla())
        .hover(|s| s.bg(p.surface_selected.hsla()))
        .child(lead)
        .child(label)
}

/// A filled dot in a cluster's colour.
fn swatch(color: Rgb) -> gpui_kit::Div {
    div()
        .size(px(10.))
        .flex_none()
        .rounded_full()
        .bg(color.hsla())
}

/// What a cluster is called in a menu: its name, or its colour when unnamed.
pub(super) fn cluster_title(c: &Cluster) -> SharedString {
    if c.name.is_empty() {
        format!("{} group", c.color.label()).into()
    } else {
        c.name.clone().into()
    }
}

/// The chip that starts a cluster's run in a strip: a dot in the colour, the
/// name if it has one, and the tab count while collapsed. Click collapses or
/// expands; right-click opens its menu; a tab dropped on it joins the cluster.
pub(super) fn render_chip(
    pane: NodeId,
    cluster: &Cluster,
    members: usize,
    p: &Palette,
    cx: &mut Context<Dock>,
) -> AnyElement {
    let m = &cx.tokens().metrics;
    let color = p.cluster(cluster.color);
    let (id, collapsed) = (cluster.id, cluster.collapsed);
    let tint = color.alpha(0.2);
    let hover = color.alpha(0.32);
    div()
        .id(("cluster-chip", id.0))
        .test_support()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(9.))
        .rounded_full()
        .bg(tint)
        .border_1()
        .border_color(color.alpha(0.55))
        .text_size(m.text_sm)
        .text_color(p.text.hsla())
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(swatch(color))
        .when(!cluster.name.is_empty(), |d| d.child(cluster.name.clone()))
        .when(collapsed, |d| {
            d.child(
                div()
                    .text_color(p.text_subtle.hsla())
                    .child(members.to_string()),
            )
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.toggle_cluster(pane, id, window, cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                this.open_cluster_menu(pane, id, e.position, cx);
                cx.stop_propagation();
            }),
        )
        .drag_over::<DraggedTab>(move |s, _, _, _| s.bg(hover))
        .on_drop(cx.listener(move |this, drag: &DraggedTab, window, cx| {
            let target = TabTarget::Cluster {
                group: pane,
                cluster: id,
            };
            this.relocate_tab(drag.tab, target, window, cx);
        }))
        .into_any_element()
}
