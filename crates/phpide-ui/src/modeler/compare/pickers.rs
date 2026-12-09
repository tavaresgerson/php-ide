//! The pickers of a comparison's two sides: a data source and its
//! schema, a DDL file, or a model of the project (the source only).

use eframe::egui;

use super::state::{CompareTab, SideSpec};
use super::update::Action;
use super::view::Choices;
use crate::design::components::{Button, ButtonKind, Select, TextInput};

pub(super) fn source_picker(
    tab: &CompareTab,
    choices: &Choices,
    ui: &mut egui::Ui,
    actions: &mut Vec<Action>,
) {
    let mut names: Vec<&str> = choices
        .sources
        .iter()
        .map(|(_, name, _)| name.as_str())
        .collect();
    names.extend(["A DDL file", "A model"]);
    let (current, schema) = match &tab.source.spec {
        SideSpec::Database { source, schema } => (
            choices.sources.iter().position(|(id, ..)| id == source),
            Some(schema),
        ),
        SideSpec::File { .. } => (Some(choices.sources.len()), None),
        SideSpec::Model { .. } => (Some(choices.sources.len() + 1), None),
    };
    let mut picked = current.unwrap_or(0);
    ui.horizontal(|ui| {
        Select::new("compare-source", &mut picked, &names)
            .width(170.0)
            .show(ui)
    });
    if Some(picked) != current {
        actions.push(picked_source(choices, picked));
        return;
    }
    match (&tab.source.spec, schema) {
        (SideSpec::Database { source, .. }, Some(schema)) => {
            source_schema(choices, source, schema, ui, actions)
        }
        (SideSpec::File { path }, _) => file_field(path, ui, actions),
        (SideSpec::Model { path }, _) => model_select(choices, path, ui, actions),
        _ => {}
    }
}

/// The source picked in the first select.
fn picked_source(choices: &Choices, picked: usize) -> Action {
    match choices.sources.get(picked) {
        Some((id, name, _)) => {
            let spec = SideSpec::Database {
                source: id.clone(),
                schema: String::new(),
            };
            Action::SetSource(spec, name.clone())
        }
        None if picked == choices.sources.len() => Action::SetSource(
            SideSpec::File {
                path: String::new(),
            },
            "the DDL file".into(),
        ),
        None => {
            let (path, name) = choices.models.first().cloned().unwrap_or_default();
            Action::SetSource(SideSpec::Model { path }, name)
        }
    }
}

fn source_schema(
    choices: &Choices,
    source: &str,
    schema: &str,
    ui: &mut egui::Ui,
    actions: &mut Vec<Action>,
) {
    let Some(chosen) = schema_picker(ui, "compare-source-schema", schema, &choices.source_schemas)
    else {
        return;
    };
    let name = choices
        .sources
        .iter()
        .find(|(id, ..)| id == source)
        .map(|(_, n, _)| n.clone())
        .unwrap_or_default();
    let spec = SideSpec::Database {
        source: source.to_string(),
        schema: chosen.clone(),
    };
    actions.push(Action::SetSource(spec, format!("{chosen} in {name}")));
}

fn file_field(path: &str, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let mut text = path.to_string();
    let field = TextInput::new(&mut text)
        .hint("Path of a .sql file")
        .label("DDL file")
        .width(240.0)
        .show(ui);
    let load = Button::new("Load")
        .kind(ButtonKind::Secondary)
        .show(ui)
        .clicked()
        || (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
    if text != path || load {
        let label = std::path::Path::new(&text)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        actions.push(Action::SetSource(SideSpec::File { path: text }, label));
    }
}

/// The project's models (41.3), as the target's database would create
/// them.
fn model_select(choices: &Choices, path: &str, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if choices.models.is_empty() {
        let p = crate::design::current(ui.ctx()).palette;
        ui.label(egui::RichText::new("The project has no models yet").color(p.text_muted));
        return;
    }
    let names: Vec<&str> = choices.models.iter().map(|(_, n)| n.as_str()).collect();
    let at = choices.models.iter().position(|(p, _)| p == path);
    let mut picked = at.unwrap_or(0);
    ui.horizontal(|ui| {
        Select::new("compare-source-model", &mut picked, &names)
            .width(240.0)
            .show(ui)
    });
    if Some(picked) != at {
        let (path, name) = choices.models[picked].clone();
        actions.push(Action::SetSource(SideSpec::Model { path }, name));
    }
}

pub(super) fn target_picker(
    tab: &CompareTab,
    choices: &Choices,
    ui: &mut egui::Ui,
    actions: &mut Vec<Action>,
) {
    let names: Vec<&str> = choices
        .sources
        .iter()
        .map(|(_, name, _)| name.as_str())
        .collect();
    let SideSpec::Database { source, schema } = &tab.target.spec else {
        return;
    };
    let current = choices.sources.iter().position(|(id, ..)| id == source);
    let mut picked = current.unwrap_or(0);
    ui.horizontal(|ui| {
        Select::new("compare-target", &mut picked, &names)
            .width(170.0)
            .show(ui)
    });
    if Some(picked) != current {
        if let Some((id, name, dialect)) = choices.sources.get(picked) {
            let spec = SideSpec::Database {
                source: id.clone(),
                schema: String::new(),
            };
            actions.push(Action::SetTarget(spec, name.clone(), *dialect));
        }
        return;
    }
    if let Some(chosen) =
        schema_picker(ui, "compare-target-schema", schema, &choices.target_schemas)
    {
        if let Some((_, name, dialect)) = choices.sources.iter().find(|(id, ..)| id == source) {
            let spec = SideSpec::Database {
                source: source.clone(),
                schema: chosen.clone(),
            };
            actions.push(Action::SetTarget(
                spec,
                format!("{chosen} in {name}"),
                *dialect,
            ));
        }
    }
}

/// A schema select; the schema picked when it changed.
fn schema_picker(ui: &mut egui::Ui, id: &str, current: &str, schemas: &[String]) -> Option<String> {
    let mut names: Vec<&str> = schemas.iter().map(String::as_str).collect();
    if names.is_empty() || !names.contains(&current) {
        names.insert(
            0,
            if current.is_empty() {
                "(schema)"
            } else {
                current
            },
        );
    }
    let at = names.iter().position(|name| *name == current).unwrap_or(0);
    let mut picked = at;
    ui.horizontal(|ui| Select::new(id, &mut picked, &names).width(140.0).show(ui));
    (picked != at)
        .then(|| names[picked].to_string())
        .filter(|name| name != "(schema)")
}
