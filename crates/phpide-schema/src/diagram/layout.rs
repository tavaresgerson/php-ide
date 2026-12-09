//! The automatic layout (26.2): in layers, referenced tables to the left of
//! the tables that reference them, each layer ordered by the position of
//! its neighbors (barycenter) so lines cross less. Tables without any
//! relation fill the shortest layers, so they add no column of their own.
//! Tall layers wrap into several columns so a schema of hundreds of tables
//! stays readable.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::{Point, Relation};

/// Spacing of the layout, in points at 100%.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    pub column_gap: f32,
    pub row_gap: f32,
    /// A layer taller than this wraps into another column.
    pub max_column_height: f32,
}

impl Default for Spacing {
    fn default() -> Self {
        Spacing {
            column_gap: 84.0,
            row_gap: 40.0,
            max_column_height: 1500.0,
        }
    }
}

/// Positions of every table in `sizes` (name → width, height).
pub fn layered(
    sizes: &BTreeMap<String, (f32, f32)>,
    relations: &[Relation],
    spacing: &Spacing,
) -> BTreeMap<String, Point> {
    let parents = parents_of(relations, sizes);
    let related: HashSet<&str> = relations
        .iter()
        .filter(|r| {
            r.child != r.parent && sizes.contains_key(&r.child) && sizes.contains_key(&r.parent)
        })
        .flat_map(|r| [r.child.as_str(), r.parent.as_str()])
        .collect();
    let mut depth = HashMap::new();
    for name in sizes.keys().filter(|name| related.contains(name.as_str())) {
        layer_of(name, &parents, &mut depth, &mut HashSet::new());
    }
    let count = depth
        .values()
        .copied()
        .max()
        .map_or(0, |deepest| deepest + 1);
    let mut layers: Vec<Vec<String>> = vec![Vec::new(); count];
    for (name, layer) in &depth {
        layers[*layer].push(name.clone());
    }
    for layer in &mut layers {
        layer.sort();
    }
    order_by_barycenter(&mut layers, &parents);
    let loose: Vec<String> = sizes
        .keys()
        .filter(|name| !related.contains(name.as_str()))
        .cloned()
        .collect();
    add_loose(&mut layers, loose, sizes);
    place(&layers, sizes, spacing)
}

/// Each table without relations goes to the bottom of the shortest layer.
fn add_loose(
    layers: &mut Vec<Vec<String>>,
    loose: Vec<String>,
    sizes: &BTreeMap<String, (f32, f32)>,
) {
    if layers.is_empty() {
        if !loose.is_empty() {
            layers.push(loose);
        }
        return;
    }
    let height = |layer: &Vec<String>| layer.iter().map(|name| sizes[name].1).sum::<f32>();
    for name in loose {
        let shortest = (0..layers.len())
            .min_by(|a, b| height(&layers[*a]).total_cmp(&height(&layers[*b])))
            .unwrap_or(0);
        layers[shortest].push(name);
    }
}

/// Referenced tables of each table, self references left out.
fn parents_of(
    relations: &[Relation],
    sizes: &BTreeMap<String, (f32, f32)>,
) -> HashMap<String, Vec<String>> {
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    for relation in relations {
        if relation.child != relation.parent && sizes.contains_key(&relation.parent) {
            let list = parents.entry(relation.child.clone()).or_default();
            if !list.contains(&relation.parent) {
                list.push(relation.parent.clone());
            }
        }
    }
    parents
}

/// 0 for a table that references nothing, else one more than its deepest
/// parent. A cycle stops where it closes.
fn layer_of(
    name: &str,
    parents: &HashMap<String, Vec<String>>,
    depth: &mut HashMap<String, usize>,
    visiting: &mut HashSet<String>,
) -> usize {
    if let Some(known) = depth.get(name) {
        return *known;
    }
    if !visiting.insert(name.to_string()) {
        return 0;
    }
    let layer = parents
        .get(name)
        .map(|list| {
            list.iter()
                .map(|parent| layer_of(parent, parents, depth, visiting) + 1)
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    visiting.remove(name);
    depth.insert(name.to_string(), layer);
    layer
}

/// Each layer sorted by the mean position of its parents in the layers
/// before it.
fn order_by_barycenter(layers: &mut [Vec<String>], parents: &HashMap<String, Vec<String>>) {
    for at in 1..layers.len() {
        let index: HashMap<&str, f32> = layers[..at]
            .iter()
            .flat_map(|layer| {
                let size = layer.len().max(1) as f32;
                layer
                    .iter()
                    .enumerate()
                    .map(move |(i, name)| (name.as_str(), i as f32 / size))
            })
            .collect();
        let key = |name: &String| -> f32 {
            let positions: Vec<f32> = parents
                .get(name)
                .map(|list| {
                    list.iter()
                        .filter_map(|p| index.get(p.as_str()).copied())
                        .collect()
                })
                .unwrap_or_default();
            if positions.is_empty() {
                f32::MAX
            } else {
                positions.iter().sum::<f32>() / positions.len() as f32
            }
        };
        let mut keyed: Vec<(f32, String)> = layers[at]
            .iter()
            .map(|name| (key(name), name.clone()))
            .collect();
        keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        layers[at] = keyed.into_iter().map(|(_, name)| name).collect();
    }
}

/// Columns left to right; a layer taller than the limit wraps.
fn place(
    layers: &[Vec<String>],
    sizes: &BTreeMap<String, (f32, f32)>,
    spacing: &Spacing,
) -> BTreeMap<String, Point> {
    let mut positions = BTreeMap::new();
    let mut x = 0.0;
    for layer in layers {
        let mut column: Vec<&String> = Vec::new();
        let mut height = 0.0;
        for name in layer {
            let (_, h) = sizes[name];
            if !column.is_empty() && height + h > spacing.max_column_height {
                x = place_column(&column, sizes, spacing, x, &mut positions);
                column.clear();
                height = 0.0;
            }
            column.push(name);
            height += h + spacing.row_gap;
        }
        if !column.is_empty() {
            x = place_column(&column, sizes, spacing, x, &mut positions);
        }
    }
    positions
}

/// One column at `x`; the `x` of the next.
fn place_column(
    column: &[&String],
    sizes: &BTreeMap<String, (f32, f32)>,
    spacing: &Spacing,
    x: f32,
    positions: &mut BTreeMap<String, Point>,
) -> f32 {
    let mut y = 0.0;
    let mut widest: f32 = 0.0;
    for name in column {
        let (w, h) = sizes[*name];
        positions.insert((*name).clone(), Point::new(x, y));
        y += h + spacing.row_gap;
        widest = widest.max(w);
    }
    x + widest + spacing.column_gap
}

/// Places tables that have no position yet to the right of the others,
/// in one column per tall stack (tables new in the database).
pub fn place_new(
    positions: &mut BTreeMap<String, Point>,
    sizes: &BTreeMap<String, (f32, f32)>,
    spacing: &Spacing,
) -> Vec<String> {
    let new: Vec<String> = sizes
        .keys()
        .filter(|name| !positions.contains_key(*name))
        .cloned()
        .collect();
    if new.is_empty() {
        return new;
    }
    let right = positions
        .iter()
        .filter_map(|(name, point)| sizes.get(name).map(|(w, _)| point.x + w))
        .fold(f32::MIN, f32::max);
    let start = if right == f32::MIN {
        0.0
    } else {
        right + spacing.column_gap
    };
    let placed = place(std::slice::from_ref(&new), sizes, spacing);
    for (name, point) in placed {
        positions.insert(name, Point::new(point.x + start, point.y));
    }
    new
}
