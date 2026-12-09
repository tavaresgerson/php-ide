//! Ids that survive a new reading of the text (39.1). The text panel reads
//! the whole file again after each pause in typing; the canvas's
//! selection, the undo steps and the minimal rewrite all go by id, so an
//! element keeps the id it had when its name did not change.

use std::collections::{BTreeMap, BTreeSet};

use super::{Document, Key};
use crate::dbmodel::Model;

/// Gives the elements of `doc` the ids their namesakes have in `previous`;
/// the others get ids that neither model uses.
pub(crate) fn keep_ids(doc: &mut Document, previous: &Model) {
    let mut old: BTreeMap<String, u32> = BTreeMap::new();
    for (key, id) in keys(previous) {
        old.entry(key).or_insert(id);
    }
    let mut next = previous.next_id.max(doc.model.next_id);
    let mut taken = BTreeSet::new();
    let mut map = BTreeMap::new();
    for (key, id) in keys(&doc.model) {
        let target = match old.get(&key) {
            Some(&found) if taken.insert(found) => found,
            _ => {
                next += 1;
                next - 1
            }
        };
        map.insert(id, target);
    }
    renumber(&mut doc.model, &map);
    renumber(&mut doc.base, &map);
    for item in &mut doc.items {
        item.key = renumbered(item.key, &map);
    }
    doc.model.next_id = next;
    doc.base.next_id = next;
}

/// Each element by what names it, with its id.
fn keys(model: &Model) -> Vec<(String, u32)> {
    let mut found = Vec::new();
    if let Some(project) = &model.project {
        found.push(("project".to_string(), project.id));
    }
    for t in &model.tables {
        found.push((format!("table:{}", t.qualified()), t.id));
    }
    for r in &model.refs {
        found.push((format!("ref:{}({})", r.table, r.columns.join(",")), r.id));
    }
    for m in &model.many_to_many {
        let key = format!(
            "m2m:{}({})<>{}({})",
            m.left,
            m.left_columns.join(","),
            m.right,
            m.right_columns.join(",")
        );
        found.push((key, m.id));
    }
    for e in &model.enums {
        found.push((format!("enum:{}", e.qualified()), e.id));
    }
    for g in &model.groups {
        found.push((format!("group:{}", g.name), g.id));
    }
    for n in &model.notes {
        found.push((format!("note:{}", n.name), n.id));
    }
    for r in &model.raw {
        found.push((format!("raw:{}", r.text), r.id));
    }
    found
}

fn renumber(model: &mut Model, map: &BTreeMap<u32, u32>) {
    let new = |id: &mut u32| {
        if let Some(target) = map.get(id) {
            *id = *target;
        }
    };
    if let Some(project) = &mut model.project {
        new(&mut project.id);
    }
    model.tables.iter_mut().for_each(|t| new(&mut t.id));
    model.refs.iter_mut().for_each(|r| new(&mut r.id));
    model.many_to_many.iter_mut().for_each(|m| new(&mut m.id));
    model.enums.iter_mut().for_each(|e| new(&mut e.id));
    model.groups.iter_mut().for_each(|g| new(&mut g.id));
    model.notes.iter_mut().for_each(|n| new(&mut n.id));
    model.raw.iter_mut().for_each(|r| new(&mut r.id));
}

fn renumbered(key: Key, map: &BTreeMap<u32, u32>) -> Key {
    let new = |id: u32| map.get(&id).copied().unwrap_or(id);
    match key {
        Key::Project => Key::Project,
        Key::Table(id) => Key::Table(new(id)),
        Key::Ref(id) => Key::Ref(new(id)),
        Key::ManyToMany(id) => Key::ManyToMany(new(id)),
        Key::Enum(id) => Key::Enum(new(id)),
        Key::Group(id) => Key::Group(new(id)),
        Key::Note(id) => Key::Note(new(id)),
        Key::Raw(id) => Key::Raw(new(id)),
    }
}
