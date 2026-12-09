// SPDX-License-Identifier: Apache-2.0

//! User-made tab clusters: tabs of one pane that the user grouped under a
//! coloured chip, with an optional name (what the UI calls a "group"; the glossary
//! reserves *tab group* for the pane).
//!
//! A cluster lives in one pane and its members are always contiguous in that
//! pane's tab order, so the strip draws it as one run behind its chip.

use std::{collections::HashSet, ops::Range};

use serde::{Deserialize, Serialize};

use super::{NodeId, PaneTree, TabGroup, TabId, TabState};

/// Identifies a cluster. Allocated from the tree's counter, so it never
/// collides with a node or tab id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClusterId(pub u64);

/// The colours a cluster can take: theme tokens that read in both appearances
/// (see `Palette::cluster`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClusterColor {
    Blue,
    Green,
    Sand,
    Peach,
    Rose,
    Lavender,
}

impl ClusterColor {
    /// Every colour, in the order the picker shows them and new clusters take them.
    pub const ALL: [ClusterColor; 6] = [
        ClusterColor::Blue,
        ClusterColor::Green,
        ClusterColor::Sand,
        ClusterColor::Peach,
        ClusterColor::Rose,
        ClusterColor::Lavender,
    ];

    /// Its stable name, as layouts store it: `blue`, `lavender`. A project's
    /// rail button stores it too (#1150).
    pub fn name(self) -> &'static str {
        match self {
            ClusterColor::Blue => "blue",
            ClusterColor::Green => "green",
            ClusterColor::Sand => "sand",
            ClusterColor::Peach => "peach",
            ClusterColor::Rose => "rose",
            ClusterColor::Lavender => "lavender",
        }
    }

    /// The colour named `name` ([`ClusterColor::name`]); `None` for one
    /// Coqo doesn't know.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }

    pub fn label(self) -> &'static str {
        match self {
            ClusterColor::Blue => "Blue",
            ClusterColor::Green => "Green",
            ClusterColor::Sand => "Sand",
            ClusterColor::Peach => "Peach",
            ClusterColor::Rose => "Rose",
            ClusterColor::Lavender => "Lavender",
        }
    }
}

/// A cluster as the layout records it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cluster {
    pub id: ClusterId,
    /// Shown in the chip; may be empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub color: ClusterColor,
    /// Its tabs are hidden and only the chip shows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
}

/// Which cluster a tab joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClusterTarget {
    /// A new cluster, with the next unused colour.
    New,
    /// The end of an existing cluster of the tab's pane.
    Existing(ClusterId),
}

impl TabGroup {
    pub fn cluster(&self, id: ClusterId) -> Option<&Cluster> {
        self.clusters.iter().find(|c| c.id == id)
    }

    /// The cluster holding `tab`.
    pub fn cluster_of(&self, tab: TabId) -> Option<ClusterId> {
        self.tabs.iter().find(|t| t.id == tab)?.cluster
    }

    /// The tab positions a cluster's members occupy.
    pub fn cluster_run(&self, id: ClusterId) -> Option<Range<usize>> {
        let start = self.tabs.iter().position(|t| t.cluster == Some(id))?;
        let len = self.tabs[start..]
            .iter()
            .take_while(|t| t.cluster == Some(id))
            .count();
        Some(start..start + len)
    }

    /// Whether the displayed tab is hidden in a collapsed cluster.
    pub fn active_hidden(&self) -> bool {
        self.tabs
            .get(self.active)
            .and_then(|t| t.cluster)
            .and_then(|c| self.cluster(c))
            .is_some_and(|c| c.collapsed)
    }

    /// The cluster a tab inserted at `ix` falls into: only a position strictly
    /// inside a run joins it, so the ends of a run are the way out.
    pub(super) fn cluster_at(&self, ix: usize) -> Option<ClusterId> {
        let prev = self.tabs.get(ix.checked_sub(1)?)?.cluster?;
        (self.tabs.get(ix)?.cluster == Some(prev)).then_some(prev)
    }

    /// Restore the cluster invariants: unique ids, members known and contiguous
    /// (stragglers join their cluster's first member), no empty cluster.
    pub(super) fn normalize_clusters(&mut self) {
        let mut known = HashSet::new();
        self.clusters.retain(|c| known.insert(c.id));
        for t in &mut self.tabs {
            if t.cluster.is_some_and(|c| !known.contains(&c)) {
                t.cluster = None;
            }
        }
        let active = self.active_tab();
        let old = std::mem::take(&mut self.tabs);
        let mut emitted = HashSet::new();
        for t in &old {
            match t.cluster {
                None => self.tabs.push(t.clone()),
                Some(c) => {
                    if emitted.insert(c) {
                        self.tabs
                            .extend(old.iter().filter(|m| m.cluster == Some(c)).cloned());
                    }
                }
            }
        }
        self.clusters.retain(|c| emitted.contains(&c.id));
        if let Some(a) = active.and_then(|a| self.position(a)) {
            self.active = a;
        }
    }
}

impl PaneTree {
    /// Put a tab in a cluster of its pane. Returns the cluster.
    pub fn group_tab(&mut self, tab: TabId, target: ClusterTarget) -> Option<ClusterId> {
        let pane = self.group_of(tab)?;
        if let ClusterTarget::Existing(c) = target
            && self.group(pane)?.cluster(c).is_none()
        {
            return None;
        }
        let fresh = ClusterId(self.alloc_id());
        let g = self.group_mut(pane).expect("group_of returned it");
        let active = g.active_tab();
        let ix = g.position(tab).expect("group_of found it");
        let id = match target {
            ClusterTarget::New => {
                let color = ClusterColor::ALL
                    .into_iter()
                    .find(|c| g.clusters.iter().all(|k| k.color != *c))
                    .unwrap_or(ClusterColor::ALL[g.clusters.len() % ClusterColor::ALL.len()]);
                g.clusters.push(Cluster {
                    id: fresh,
                    name: String::new(),
                    color,
                    collapsed: false,
                });
                g.tabs[ix].cluster = Some(fresh);
                fresh
            }
            ClusterTarget::Existing(c) => {
                if g.tabs[ix].cluster != Some(c) {
                    let mut state = g.tabs.remove(ix);
                    state.cluster = Some(c);
                    let at = g.cluster_run(c).map_or(g.tabs.len(), |r| r.end);
                    g.tabs.insert(at, state);
                }
                if let Some(cluster) = g.clusters.iter_mut().find(|k| k.id == c) {
                    cluster.collapsed = false;
                }
                c
            }
        };
        if let Some(a) = active.and_then(|a| g.position(a)) {
            g.active = a;
        }
        self.normalize();
        Some(id)
    }

    /// Take a tab out of its cluster. It lands just after the cluster's run.
    pub fn ungroup_tab(&mut self, tab: TabId) -> bool {
        let Some(pane) = self.group_of(tab) else {
            return false;
        };
        let g = self.group_mut(pane).expect("group_of returned it");
        let active = g.active_tab();
        let ix = g.position(tab).expect("group_of found it");
        let Some(c) = g.tabs[ix].cluster else {
            return false;
        };
        let mut state = g.tabs.remove(ix);
        state.cluster = None;
        let at = g.cluster_run(c).map_or(ix, |r| r.end);
        g.tabs.insert(at, state);
        if let Some(a) = active.and_then(|a| g.position(a)) {
            g.active = a;
        }
        self.normalize();
        true
    }

    fn cluster_mut(&mut self, pane: NodeId, id: ClusterId) -> Option<&mut Cluster> {
        self.group_mut(pane)?
            .clusters
            .iter_mut()
            .find(|c| c.id == id)
    }

    pub fn rename_cluster(&mut self, pane: NodeId, id: ClusterId, name: &str) -> bool {
        let Some(c) = self.cluster_mut(pane, id) else {
            return false;
        };
        c.name = name.trim().to_owned();
        true
    }

    pub fn recolor_cluster(&mut self, pane: NodeId, id: ClusterId, color: ClusterColor) -> bool {
        let Some(c) = self.cluster_mut(pane, id) else {
            return false;
        };
        c.color = color;
        true
    }

    /// Collapse or expand a cluster. Collapsing the one that holds the
    /// displayed tab moves the display to the nearest tab outside it, if any.
    pub fn set_cluster_collapsed(&mut self, pane: NodeId, id: ClusterId, collapsed: bool) -> bool {
        let Some(c) = self.cluster_mut(pane, id) else {
            return false;
        };
        c.collapsed = collapsed;
        if collapsed {
            let g = self.group_mut(pane).expect("cluster_mut found it");
            if let Some(run) = g.cluster_run(id)
                && run.contains(&g.active)
            {
                let after = (run.end < g.tabs.len()).then_some(run.end);
                let before = run.start.checked_sub(1);
                if let Some(ix) = after.or(before) {
                    g.active = ix;
                }
            }
        }
        true
    }

    /// Dissolve a cluster; its tabs stay where they are.
    pub fn ungroup_cluster(&mut self, pane: NodeId, id: ClusterId) -> bool {
        let Some(g) = self.group_mut(pane) else {
            return false;
        };
        if g.cluster(id).is_none() {
            return false;
        }
        g.tabs
            .iter_mut()
            .filter(|t| t.cluster == Some(id))
            .for_each(|t| t.cluster = None);
        self.normalize();
        true
    }

    /// Remove a cluster's tabs from the layout and return them.
    pub fn close_cluster(&mut self, pane: NodeId, id: ClusterId) -> Vec<TabState> {
        let Some(g) = self.group_mut(pane) else {
            return Vec::new();
        };
        // The display keeps its tab, or lands where the closed run was.
        let before = g.tabs[..g.active.min(g.tabs.len())]
            .iter()
            .filter(|t| t.cluster != Some(id))
            .count();
        let active = g.active_tab();
        let (closed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut g.tabs)
            .into_iter()
            .partition(|t| t.cluster == Some(id));
        g.tabs = kept;
        g.active = active
            .and_then(|a| g.position(a))
            .unwrap_or_else(|| before.min(g.tabs.len().saturating_sub(1)));
        self.normalize();
        closed
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::dock::tree::{Edge, PaneNode, TabTarget};

    fn open(tree: &mut PaneTree, target: TabTarget) -> TabId {
        let id = TabId(tree.alloc_id());
        tree.insert(
            TabState {
                id,
                kind: "plain".into(),
                state: Value::Null,
                cluster: None,
            },
            target,
        )
        .expect("target");
        id
    }

    /// A pane with tabs `t[0]..t[4]`.
    fn five() -> (PaneTree, NodeId, Vec<TabId>) {
        let mut tree = PaneTree::new();
        let g = tree.root().id();
        let ids = (0..5)
            .map(|_| {
                open(
                    &mut tree,
                    TabTarget::Group {
                        group: g,
                        index: None,
                    },
                )
            })
            .collect();
        (tree, g, ids)
    }

    fn order(tree: &PaneTree, g: NodeId) -> Vec<TabId> {
        tree.group(g).unwrap().tabs.iter().map(|t| t.id).collect()
    }

    fn members(tree: &PaneTree, g: NodeId, c: ClusterId) -> Vec<TabId> {
        let grp = tree.group(g).unwrap();
        grp.tabs
            .iter()
            .filter(|t| t.cluster == Some(c))
            .map(|t| t.id)
            .collect()
    }

    fn at(g: NodeId, index: usize) -> TabTarget {
        TabTarget::Group {
            group: g,
            index: Some(index),
        }
    }

    #[test]
    fn a_new_cluster_takes_the_next_unused_colour() {
        let (mut tree, g, t) = five();
        let a = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        let b = tree.group_tab(t[3], ClusterTarget::New).unwrap();
        let grp = tree.group(g).unwrap();
        assert_eq!(grp.cluster(a).unwrap().color, ClusterColor::Blue);
        assert_eq!(grp.cluster(b).unwrap().color, ClusterColor::Green);
        assert_eq!(order(&tree, g), t, "new clusters don't reorder tabs");
    }

    #[test]
    fn joining_an_existing_cluster_moves_the_tab_to_its_end() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        tree.group_tab(t[1], ClusterTarget::Existing(c));
        tree.group_tab(t[4], ClusterTarget::Existing(c));
        assert_eq!(order(&tree, g), [t[0], t[1], t[4], t[2], t[3]]);
        assert_eq!(tree.group(g).unwrap().cluster_run(c), Some(0..3));
        assert!(
            tree.group_tab(t[2], ClusterTarget::Existing(ClusterId(999)))
                .is_none()
        );
    }

    #[test]
    fn ungrouping_a_tab_moves_it_after_the_run() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        tree.group_tab(t[1], ClusterTarget::Existing(c));
        tree.group_tab(t[2], ClusterTarget::Existing(c));
        assert!(tree.ungroup_tab(t[1]));
        assert_eq!(order(&tree, g), [t[0], t[2], t[1], t[3], t[4]]);
        assert_eq!(members(&tree, g, c), [t[0], t[2]]);
        assert!(!tree.ungroup_tab(t[1]), "already outside");
    }

    #[test]
    fn the_last_member_leaving_removes_the_cluster() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[2], ClusterTarget::New).unwrap();
        tree.ungroup_tab(t[2]);
        assert!(tree.group(g).unwrap().cluster(c).is_none());
        assert_eq!(order(&tree, g), t);
    }

    #[test]
    fn rename_recolour_and_ungroup() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[1], ClusterTarget::New).unwrap();
        tree.group_tab(t[2], ClusterTarget::Existing(c));
        assert!(tree.rename_cluster(g, c, "  Docs "));
        assert!(tree.recolor_cluster(g, c, ClusterColor::Rose));
        let k = tree.group(g).unwrap().cluster(c).unwrap().clone();
        assert_eq!((k.name.as_str(), k.color), ("Docs", ClusterColor::Rose));
        assert!(tree.ungroup_cluster(g, c));
        let grp = tree.group(g).unwrap();
        assert!(grp.clusters.is_empty());
        assert!(grp.tabs.iter().all(|t| t.cluster.is_none()));
        assert_eq!(order(&tree, g), t);
        assert!(!tree.rename_cluster(g, c, "gone"));
    }

    #[test]
    fn collapsing_moves_the_display_out_of_the_cluster() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[1], ClusterTarget::New).unwrap();
        tree.group_tab(t[2], ClusterTarget::Existing(c));
        tree.activate(t[1]);
        tree.set_cluster_collapsed(g, c, true);
        assert_eq!(tree.group(g).unwrap().active_tab(), Some(t[3]));
        assert!(!tree.group(g).unwrap().active_hidden());
        // Activating a hidden tab expands its cluster.
        tree.activate(t[2]);
        assert!(!tree.group(g).unwrap().cluster(c).unwrap().collapsed);
    }

    #[test]
    fn closing_a_cluster_returns_its_tabs_and_keeps_the_display() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[1], ClusterTarget::New).unwrap();
        tree.group_tab(t[2], ClusterTarget::Existing(c));
        tree.activate(t[3]);
        let closed: Vec<_> = tree.close_cluster(g, c).into_iter().map(|s| s.id).collect();
        assert_eq!(closed, [t[1], t[2]]);
        assert_eq!(order(&tree, g), [t[0], t[3], t[4]]);
        assert_eq!(tree.group(g).unwrap().active_tab(), Some(t[3]));
        assert!(tree.group(g).unwrap().clusters.is_empty());
    }

    #[test]
    fn dropping_inside_a_run_joins_and_at_its_ends_leaves() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        tree.group_tab(t[1], ClusterTarget::Existing(c));
        tree.group_tab(t[2], ClusterTarget::Existing(c));
        // Between two members: joins.
        tree.move_tab(t[4], at(g, 1));
        assert_eq!(members(&tree, g, c), [t[0], t[4], t[1], t[2]]);
        // Before a member: joins that member's cluster.
        tree.move_tab(t[3], TabTarget::Before(t[2]));
        assert_eq!(members(&tree, g, c).len(), 5);
        // At the end of the strip: out.
        tree.move_tab(
            t[4],
            TabTarget::Group {
                group: g,
                index: None,
            },
        );
        assert_eq!(tree.group(g).unwrap().cluster_of(t[4]), None);
        assert_eq!(*order(&tree, g).last().unwrap(), t[4]);
        // Just before the first member: out.
        tree.move_tab(t[3], at(g, 0));
        assert_eq!(tree.group(g).unwrap().cluster_of(t[3]), None);
        assert_eq!(tree.group(g).unwrap().cluster_run(c), Some(1..4));
    }

    #[test]
    fn dropping_on_the_chip_joins_at_the_end_of_the_run() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        tree.group_tab(t[1], ClusterTarget::Existing(c));
        tree.set_cluster_collapsed(g, c, true);
        tree.move_tab(
            t[4],
            TabTarget::Cluster {
                group: g,
                cluster: c,
            },
        );
        assert_eq!(members(&tree, g, c), [t[0], t[1], t[4]]);
        assert_eq!(order(&tree, g), [t[0], t[1], t[4], t[2], t[3]]);
    }

    #[test]
    fn moving_to_another_pane_leaves_the_cluster() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        tree.group_tab(t[1], ClusterTarget::Existing(c));
        tree.move_tab(
            t[1],
            TabTarget::Split {
                group: g,
                edge: Edge::Right,
            },
        );
        let to = tree.group_of(t[1]).unwrap();
        assert_eq!(tree.group(to).unwrap().cluster_of(t[1]), None);
        assert!(tree.group(to).unwrap().clusters.is_empty());
        assert_eq!(members(&tree, g, c), [t[0]], "the rest keep the cluster");
    }

    #[test]
    fn normalizing_repairs_scattered_and_dangling_clusters() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        {
            let grp = tree.group_mut(g).unwrap();
            grp.tabs[3].cluster = Some(c);
            grp.tabs[1].cluster = Some(ClusterId(777));
            grp.clusters.push(Cluster {
                id: ClusterId(888),
                name: String::new(),
                color: ClusterColor::Sand,
                collapsed: false,
            });
        }
        tree.activate(t[3]);
        tree.normalize();
        let grp = tree.group(g).unwrap();
        assert_eq!(order(&tree, g), [t[0], t[3], t[1], t[2], t[4]]);
        assert_eq!(grp.clusters.len(), 1, "empty cluster dropped");
        assert_eq!(grp.cluster_of(t[1]), None, "unknown id cleared");
        assert_eq!(grp.active_tab(), Some(t[3]), "display follows its tab");
    }

    /// A colour's name is what layouts store, and what a rail button
    /// stores (#1150): the two must never drift apart.
    #[test]
    fn color_names_are_the_stored_names() {
        for color in ClusterColor::ALL {
            assert_eq!(
                serde_json::to_value(color).unwrap(),
                Value::String(color.name().into())
            );
            assert_eq!(ClusterColor::from_name(color.name()), Some(color));
        }
        assert_eq!(ClusterColor::from_name("Blue"), None);
        assert_eq!(ClusterColor::from_name("teal"), None);
    }

    #[test]
    fn clusters_round_trip_and_old_layouts_load() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        tree.rename_cluster(g, c, "Docs");
        tree.set_cluster_collapsed(g, c, true);
        let json = serde_json::to_string(tree.root()).unwrap();
        let back: PaneNode = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, tree.root());
        let plain = serde_json::to_string(PaneTree::new().root()).unwrap();
        assert!(!plain.contains("clusters"), "{plain}");
        let old = r#"{"type":"group","id":1,"tabs":[{"id":2,"kind":"x"}],"active":0}"#;
        let node: PaneNode = serde_json::from_str(old).unwrap();
        assert!(
            PaneTree::from_root(node)
                .tabs()
                .iter()
                .all(|t| t.cluster.is_none())
        );
    }

    #[test]
    fn restored_clusters_never_reuse_an_id() {
        let (mut tree, g, t) = five();
        let c = tree.group_tab(t[0], ClusterTarget::New).unwrap();
        let mut restored = PaneTree::from_root(tree.root().clone());
        assert!(restored.alloc_id() > c.0);
        assert!(restored.group(g).unwrap().cluster(c).is_some());
    }
}
