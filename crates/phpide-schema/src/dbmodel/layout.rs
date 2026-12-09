//! `<name>.dbml.layout.json` (D38): what DBML does not say — where each
//! table and sticky note is, which tables are collapsed, the view and the
//! detail level. No connection data. Tables without a position get one
//! from the layered layout of Phase 26; positions of tables that left the
//! model are dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Model;
use crate::diagram::layout::{layered, place_new, Spacing};
use crate::diagram::{box_size, Detail, Metrics, Point};

/// A sticky note's box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NoteBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Zoom and scroll of the canvas when the model was saved.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub zoom: f32,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelLayout {
    pub version: u32,
    pub detail: Detail,
    /// Top-left corner of each table, by qualified name.
    pub positions: BTreeMap<String, Point>,
    /// Tables drawn as their header only.
    pub collapsed: BTreeSet<String>,
    /// Sticky notes by name.
    pub notes: BTreeMap<String, NoteBox>,
    pub view: Option<View>,
}

/// Room the canvas draws around an area's tables (its padding and label).
pub(crate) const AREA_MARGIN: f32 = 28.0;
pub(crate) const AREA_LABEL: f32 = 30.0;

/// Each area's tables laid out together (so the areas do not overlap),
/// the tables outside areas as one more cluster, and the clusters in
/// layers by the relations between them.
fn arrange_grouped(model: &Model, sizes: &BTreeMap<String, (f32, f32)>) -> BTreeMap<String, Point> {
    let relations = model.relations();
    let spacing = Spacing::default();
    let Some(clusters) = clusters(model, sizes) else {
        return layered(sizes, &relations, &spacing);
    };
    let mut inner: BTreeMap<String, BTreeMap<String, Point>> = BTreeMap::new();
    let mut cluster_sizes = BTreeMap::new();
    let mut owner: BTreeMap<String, String> = BTreeMap::new();
    for cluster in &clusters {
        let Some((placed, size)) = cluster.arrange(sizes, &relations, &spacing) else {
            continue;
        };
        cluster_sizes.insert(cluster.key.clone(), size);
        for name in placed.keys() {
            owner.insert(name.clone(), cluster.key.clone());
        }
        inner.insert(cluster.key.clone(), placed);
    }
    let links = cluster_links(&relations, &owner);
    let outer_spacing = Spacing {
        column_gap: spacing.column_gap * 1.5,
        row_gap: spacing.row_gap * 1.5,
        ..spacing
    };
    let placed_clusters = layered(&cluster_sizes, &links, &outer_spacing);
    let mut positions = BTreeMap::new();
    for cluster in &clusters {
        let (Some(origin), Some(members)) =
            (placed_clusters.get(&cluster.key), inner.get(&cluster.key))
        else {
            continue;
        };
        let (dx, dy) = cluster.inset();
        for (name, p) in members {
            positions.insert(
                name.clone(),
                Point::new(origin.x + dx + p.x, origin.y + dy + p.y),
            );
        }
    }
    positions
}

/// Each area's tables, then the tables outside areas; `None` without areas.
fn clusters(model: &Model, sizes: &BTreeMap<String, (f32, f32)>) -> Option<Vec<Cluster>> {
    let mut clusters: Vec<Cluster> = model
        .groups
        .iter()
        .map(|g| Cluster {
            key: format!("area:{}", g.name),
            members: g.tables.clone(),
            area: true,
        })
        .collect();
    if clusters.is_empty() {
        return None;
    }
    let grouped: BTreeSet<&String> = clusters.iter().flat_map(|c| c.members.iter()).collect();
    let loose: Vec<String> = sizes
        .keys()
        .filter(|n| !grouped.contains(n))
        .cloned()
        .collect();
    clusters.push(Cluster {
        key: "loose".into(),
        members: loose,
        area: false,
    });
    Some(clusters)
}

/// Tables laid out together: an area's, or the ones outside any area.
struct Cluster {
    key: String,
    members: Vec<String>,
    area: bool,
}

impl Cluster {
    /// Where the tables start inside the cluster's box.
    fn inset(&self) -> (f32, f32) {
        if self.area {
            (AREA_MARGIN, AREA_MARGIN + AREA_LABEL)
        } else {
            (0.0, 0.0)
        }
    }

    /// The members laid out from the origin and the box they need.
    fn arrange(
        &self,
        sizes: &BTreeMap<String, (f32, f32)>,
        relations: &[crate::diagram::Relation],
        spacing: &Spacing,
    ) -> Option<(BTreeMap<String, Point>, (f32, f32))> {
        let member_sizes: BTreeMap<String, (f32, f32)> = self
            .members
            .iter()
            .filter_map(|m| sizes.get(m).map(|s| (m.clone(), *s)))
            .collect();
        if member_sizes.is_empty() {
            return None;
        }
        let placed = layered(&member_sizes, relations, spacing);
        let (w, h) = placed.iter().fold((0.0f32, 0.0f32), |(w, h), (name, p)| {
            let (bw, bh) = member_sizes[name];
            (w.max(p.x + bw), h.max(p.y + bh))
        });
        let (dx, dy) = self.inset();
        Some((placed, (w + 2.0 * dx, h + dx + dy)))
    }
}

/// The relations between tables of different clusters, as relations
/// between the clusters.
fn cluster_links(
    relations: &[crate::diagram::Relation],
    owner: &BTreeMap<String, String>,
) -> Vec<crate::diagram::Relation> {
    relations
        .iter()
        .filter_map(|r| {
            let (child, parent) = (owner.get(&r.child)?, owner.get(&r.parent)?);
            (child != parent).then(|| crate::diagram::Relation {
                child: child.clone(),
                parent: parent.clone(),
                ..r.clone()
            })
        })
        .collect()
}

/// The layout file of a model file: `shop.dbml` → `shop.dbml.layout.json`.
pub fn layout_path(model: &Path) -> PathBuf {
    let mut name = model.file_name().unwrap_or_default().to_os_string();
    name.push(".layout.json");
    model.with_file_name(name)
}

impl ModelLayout {
    pub const VERSION: u32 = 1;

    /// Reads a layout file; a missing or unreadable one is empty.
    pub fn read(path: &Path) -> ModelLayout {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Places and note boxes on whole units, as the file keeps them.
    pub fn round(&mut self) {
        for point in self.positions.values_mut() {
            point.x = point.x.round();
            point.y = point.y.round();
        }
        for note in self.notes.values_mut() {
            note.x = note.x.round();
            note.y = note.y.round();
            note.width = note.width.round();
            note.height = note.height.round();
        }
    }

    /// The file's text: sorted keys, two-space indent, rounded positions —
    /// so moving one table changes one line pair in Git.
    pub fn to_json(&self) -> String {
        let mut copy = self.clone();
        copy.version = Self::VERSION;
        copy.round();
        let mut text = serde_json::to_string_pretty(&copy).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Box sizes of the model's tables at this layout's detail.
    pub fn sizes(&self, model: &Model) -> BTreeMap<String, (f32, f32)> {
        let metrics = Metrics::default();
        model
            .tables
            .iter()
            .map(|t| {
                let (w, h) = box_size(&t.table, self.detail, &metrics);
                let name = t.qualified();
                let h = if self.collapsed.contains(&name) {
                    metrics.header
                } else {
                    h
                };
                (name, (w, h))
            })
            .collect()
    }

    /// Positions for tables that have none and drops the ones of tables
    /// that are gone. An empty layout is laid out in layers. Returns the
    /// tables that got a new place.
    pub fn reconcile(&mut self, model: &Model) -> Vec<String> {
        let sizes = self.sizes(model);
        self.positions.retain(|name, _| sizes.contains_key(name));
        self.collapsed.retain(|name| sizes.contains_key(name));
        let names: BTreeSet<&str> = model.notes.iter().map(|n| n.name.as_str()).collect();
        self.notes.retain(|name, _| names.contains(name.as_str()));
        if self.positions.is_empty() && !sizes.is_empty() {
            self.positions = arrange_grouped(model, &sizes);
            return sizes.keys().cloned().collect();
        }
        place_new(&mut self.positions, &sizes, &Spacing::default())
    }

    /// Lays every table out again: each area's tables together, in layers,
    /// and the areas themselves in layers.
    pub fn arrange(&mut self, model: &Model) {
        let sizes = self.sizes(model);
        self.positions = arrange_grouped(model, &sizes);
    }

    /// Renames a table's entries.
    pub fn rename(&mut self, old: &str, new: &str) {
        if let Some(point) = self.positions.remove(old) {
            self.positions.insert(new.to_string(), point);
        }
        if self.collapsed.remove(old) {
            self.collapsed.insert(new.to_string());
        }
    }
}
