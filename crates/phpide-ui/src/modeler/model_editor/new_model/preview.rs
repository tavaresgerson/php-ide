//! What the New Model… and Import… dialog shows before it does anything:
//! what the source holds, and for an import, the tables the model
//! already has.

use std::path::Path;

use phpide_schema::dbmodel::import::{from_sql, ImportReport};
use phpide_schema::dbmodel::merge::{conflicts, Conflict};
use phpide_schema::dbmodel::Model;

use super::{incoming, target, NewModel, Start};
use crate::PhpIdeApp;

pub(super) fn cached_preview(
    dialog: &mut NewModel,
    app: &PhpIdeApp,
    schemas: &[(String, String, String)],
) -> Result<String, String> {
    let key = dialog.inputs();
    if let Some((seen, preview)) = &dialog.preview {
        if *seen == key {
            return preview.clone();
        }
    }
    let preview = preview(dialog, app, schemas);
    dialog.preview = Some((key, preview.clone()));
    preview
}

/// What the model will hold, or what keeps it from being created.
fn preview(
    dialog: &mut NewModel,
    app: &PhpIdeApp,
    schemas: &[(String, String, String)],
) -> Result<String, String> {
    if let Some(path) = dialog.into.clone() {
        let model = incoming(app, dialog, schemas)?;
        return Ok(import_preview(app, &path, &model, dialog.conflict()));
    }
    let name = dialog.name.trim().trim_end_matches(".dbml");
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err("The model needs a name.".into());
    }
    if target(app, dialog).exists() {
        return Err(format!("{name}.dbml already exists in that folder."));
    }
    match dialog.start {
        Start::SqlFile | Start::SqlText => {
            let Some(text) = dialog.text() else {
                return Err(String::new());
            };
            let text = text.map_err(|e| format!("The file does not read: {e}"))?;
            let (_, report) = from_sql(&text, dialog.chosen());
            describe(&report)
        }
        Start::DbmlFile | Start::Database => incoming(app, dialog, schemas).map(|m| counted(&m)),
        Start::Empty | Start::Example => Ok(String::new()),
    }
}

/// "3 tables, 1 enums."
fn counted(model: &Model) -> String {
    let tables = model.tables.len();
    let mut text = format!("{tables} {}", if tables == 1 { "table" } else { "tables" });
    if !model.enums.is_empty() {
        text.push_str(&format!(", {} enums", model.enums.len()));
    }
    text.push('.');
    text
}

/// What an import will do to the open model.
fn import_preview(app: &PhpIdeApp, path: &Path, incoming: &Model, conflict: Conflict) -> String {
    let mut text = counted(incoming);
    let open = app
        .db
        .modeler
        .find_model(path)
        .and_then(|index| app.db.modeler.tabs.get(index))
        .and_then(|tab| tab.model());
    if let Some(tab) = open {
        let taken = conflicts(tab.model(), incoming);
        if !taken.is_empty() {
            let verb = match conflict {
                Conflict::Rename => "come in under another name",
                Conflict::Replace => "replace the model's",
                Conflict::Keep => "are left out",
            };
            text.push_str(&format!(
                " Already in the model: {}; they {verb}.",
                taken.join(", ")
            ));
        }
    }
    text
}

pub(super) fn describe(report: &ImportReport) -> Result<String, String> {
    if report.tables == 0 {
        return Err("No CREATE TABLE found in the SQL.".into());
    }
    let mut text = format!(
        "{}{}: {} {}",
        report.dialect.label(),
        if report.detected { " (detected)" } else { "" },
        report.tables,
        if report.tables == 1 {
            "table"
        } else {
            "tables"
        }
    );
    if report.enums > 0 {
        text.push_str(&format!(", {} enums", report.enums));
    }
    text.push('.');
    if report.skipped > 0 {
        text.push_str(&format!(
            " {} other statements (views, data, settings) are left out.",
            report.skipped
        ));
    }
    Ok(text)
}
