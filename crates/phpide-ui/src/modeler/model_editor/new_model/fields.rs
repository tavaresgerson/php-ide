//! The fields of the New Model… dialog: name, folder, where the model
//! starts and the source it starts from.

use eframe::egui;
use phpide_schema::Dialect;

use phpide_schema::dbmodel::merge::Conflict;

use super::{NewModel, Start};
use crate::design::components::{Select, TextInput};
use crate::design::tokens::space;

pub(super) fn body(
    dialog: &mut NewModel,
    ui: &mut egui::Ui,
    schemas: &[(String, String, String)],
    preview: &Result<String, String>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.spacing_mut().item_spacing.y = space::S4;
    if dialog.into.is_none() {
        name_rows(dialog, ui);
    }
    ui.add_space(space::S2);
    let caption = if dialog.into.is_some() {
        "Import from"
    } else {
        "Start from"
    };
    ui.label(egui::RichText::new(caption).color(p.text_secondary));
    for start in dialog.starts() {
        start_row(dialog, ui, start);
    }
    ui.add_space(space::S2);
    source_field(dialog, ui, schemas);
    dialect_row(dialog, ui);
    if dialog.into.is_some() {
        conflict_rows(dialog, ui);
    }
    match preview {
        Ok(text) if !text.is_empty() => {
            ui.label(egui::RichText::new(text).color(p.text_secondary));
        }
        Err(text) if !text.is_empty() => {
            ui.label(egui::RichText::new(text).color(p.warning));
        }
        _ => {}
    }
    if let Some(error) = &dialog.error {
        ui.label(egui::RichText::new(error).color(p.error));
    }
}

fn name_rows(dialog: &mut NewModel, ui: &mut egui::Ui) {
    row(ui, "Name", |ui| {
        TextInput::new(&mut dialog.name)
            .id_salt("new-model-name")
            .label("Model name")
            .width(ui.available_width())
            .show(ui);
    });
    row(ui, "Folder", |ui| {
        TextInput::new(&mut dialog.folder)
            .id_salt("new-model-folder")
            .label("Folder")
            .hint("the project root")
            .width(ui.available_width())
            .show(ui);
    });
}

/// What happens to a table the model already has.
fn conflict_rows(dialog: &mut NewModel, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(egui::RichText::new("A table already in the model").color(p.text_secondary));
    ui.horizontal_wrapped(|ui| {
        for (at, conflict) in Conflict::ALL.iter().enumerate() {
            if ui.radio(dialog.conflict == at, conflict.label()).clicked() {
                dialog.conflict = at;
            }
        }
    });
}

/// The field of the chosen start: a file, pasted SQL or a schema.
fn source_field(dialog: &mut NewModel, ui: &mut egui::Ui, schemas: &[(String, String, String)]) {
    match dialog.start {
        Start::SqlFile | Start::DbmlFile => row(ui, "File", |ui| {
            let (label, hint) = if dialog.start == Start::SqlFile {
                ("Path of the SQL file", "/path/to/schema.sql")
            } else {
                ("Path of the DBML file", "/path/to/model.dbml")
            };
            TextInput::new(&mut dialog.sql_path)
                .id_salt("new-model-sql-path")
                .label(label)
                .hint(hint)
                .width(ui.available_width())
                .show(ui);
        }),
        Start::SqlText => {
            ui.add(
                egui::TextEdit::multiline(&mut dialog.sql_text)
                    .id_salt("new-model-sql-text")
                    .hint_text("CREATE TABLE customers (…);")
                    .code_editor()
                    .desired_rows(8)
                    .desired_width(f32::INFINITY),
            );
        }
        Start::Database => database_row(dialog, ui, schemas),
        _ => {}
    }
}

fn row(ui: &mut egui::Ui, caption: &str, field: impl FnOnce(&mut egui::Ui)) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        ui.add_sized(
            [84.0, 24.0],
            egui::Label::new(egui::RichText::new(caption).color(p.text_secondary)),
        );
        field(ui);
    });
}

fn start_row(dialog: &mut NewModel, ui: &mut egui::Ui, start: Start) {
    let p = crate::design::current(ui.ctx()).palette;
    let chosen = dialog.start == start;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::click());
    let fill = if chosen {
        p.bg_selected
    } else if response.hovered() {
        p.bg_hover
    } else {
        p.bg_elevated
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(6),
        fill,
        egui::Stroke::new(1.0, if chosen { p.accent } else { p.border_subtle }),
        egui::StrokeKind::Inside,
    );
    let icon = egui::Rect::from_center_size(
        rect.left_center() + egui::vec2(20.0, 0.0),
        egui::vec2(16.0, 16.0),
    );
    crate::design::components::paint_icon(
        ui.painter(),
        icon,
        start.icon(),
        if chosen { p.accent } else { p.text_secondary },
    );
    ui.painter().text(
        rect.left_center() + egui::vec2(40.0, -7.0),
        egui::Align2::LEFT_CENTER,
        start.label(),
        egui::FontId::proportional(13.0),
        p.text_primary,
    );
    ui.painter().text(
        rect.left_center() + egui::vec2(40.0, 8.0),
        egui::Align2::LEFT_CENTER,
        start.description(),
        egui::FontId::proportional(11.5),
        p.text_muted,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, chosen, start.label())
    });
    if response.clicked() && !chosen {
        dialog.start = start;
        dialog.dialect = 0;
        dialog.error = None;
    }
}

fn dialect_row(dialog: &mut NewModel, ui: &mut egui::Ui) {
    if matches!(dialog.start, Start::Database | Start::DbmlFile) {
        return;
    }
    let sql = matches!(dialog.start, Start::SqlFile | Start::SqlText);
    let mut labels: Vec<&str> = Vec::new();
    if sql {
        labels.push("Detect from the SQL");
    }
    labels.extend(Dialect::ALL.iter().map(|d| d.label()));
    row(ui, "Database", |ui| {
        Select::new("new-model-dialect", &mut dialog.dialect, &labels)
            .width(ui.available_width())
            .show(ui);
    });
}

fn database_row(dialog: &mut NewModel, ui: &mut egui::Ui, schemas: &[(String, String, String)]) {
    if schemas.is_empty() {
        let p = crate::design::current(ui.ctx()).palette;
        ui.label(
            egui::RichText::new(
                "No schema read yet: expand one in the Database tool window first.",
            )
            .color(p.warning),
        );
        return;
    }
    let labels: Vec<String> = schemas
        .iter()
        .map(|(_, name, schema)| format!("{name} › {schema}"))
        .collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    dialog.schema = dialog.schema.min(schemas.len() - 1);
    row(ui, "Schema", |ui| {
        Select::new("new-model-schema", &mut dialog.schema, &refs)
            .width(ui.available_width())
            .show(ui);
    });
    table_checklist(dialog, ui);
}

/// The schema's tables, each chosen or not.
fn table_checklist(dialog: &mut NewModel, ui: &mut egui::Ui) {
    if dialog.tables.is_empty() {
        return;
    }
    row(ui, "Tables", |ui| {
        let all = dialog.tables.iter().all(|(_, on)| *on);
        if ui.checkbox(&mut all.clone(), "All").clicked() {
            for (_, on) in &mut dialog.tables {
                *on = !all;
            }
        }
    });
    egui::ScrollArea::vertical()
        .id_salt("new-model-tables")
        .max_height(150.0)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(92.0);
                for (name, on) in &mut dialog.tables {
                    ui.checkbox(on, name.as_str());
                }
            });
        });
}
