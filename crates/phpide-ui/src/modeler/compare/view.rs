//! View of a schema comparison: the two sides on top; the differences to
//! pick on the left; the selected table's DDL side by side and the
//! migration script (editable) on the right. Draws and returns actions.

use eframe::egui::{self, CornerRadius, Stroke};
use phpide_icons::IconId;
use phpide_schema::compare::Status;
use phpide_schema::Dialect;

use super::state::{CompareTab, Phase, SideSpec};
use super::update::Action;
use crate::design::components::{Button, ButtonKind, Select, TextInput};
use crate::design::tokens::space;

/// What the side pickers offer (read by the service from the explorer).
pub(crate) struct Choices {
    /// Data sources the modeler supports: id, name, dialect.
    pub(crate) sources: Vec<(String, String, Dialect)>,
    /// Schemas of the side's data source, once listed.
    pub(crate) source_schemas: Vec<String>,
    pub(crate) target_schemas: Vec<String>,
}

/// Two rows: the source, then the target and Compare.
const HEADER: f32 = 84.0;
const LIST: f32 = 380.0;

pub(crate) fn show(tab: &CompareTab, choices: &Choices, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let full = ui.available_rect_before_wrap();
    let p = crate::design::current(ui.ctx()).palette;
    let header = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), HEADER));
    ui.painter()
        .rect_filled(header, CornerRadius::ZERO, p.bg_panel);
    ui.painter().line_segment(
        [header.left_bottom(), header.right_bottom()],
        Stroke::new(1.0, p.border_subtle),
    );
    region(ui, header.shrink2(egui::vec2(space::S6, space::S3)), |ui| {
        sides(tab, choices, ui, &mut actions)
    });
    let body = egui::Rect::from_min_max(egui::pos2(full.min.x, header.max.y), full.max);
    let list = egui::Rect::from_min_max(
        body.min,
        egui::pos2(body.min.x + LIST.min(body.width() * 0.45), body.max.y),
    );
    ui.painter().line_segment(
        [list.right_top(), list.right_bottom()],
        Stroke::new(1.0, p.border_subtle),
    );
    region(ui, list.shrink(space::S5), |ui| {
        differences(tab, ui, &mut actions)
    });
    let right = egui::Rect::from_min_max(egui::pos2(list.max.x + 1.0, body.min.y), body.max);
    let script_height = (right.height() * 0.45).clamp(180.0, 360.0);
    let ddl = egui::Rect::from_min_max(
        right.min,
        egui::pos2(right.max.x, right.max.y - script_height),
    );
    let script = egui::Rect::from_min_max(egui::pos2(right.min.x, ddl.max.y), right.max);
    ui.painter().line_segment(
        [script.left_top(), script.right_top()],
        Stroke::new(1.0, p.border_subtle),
    );
    region(ui, ddl.shrink(space::S5), |ui| side_by_side(tab, ui));
    region(ui, script.shrink(space::S5), |ui| {
        script_panel(tab, ui, &mut actions)
    });
    actions
}

/// A pane: what is drawn in it stays in it.
fn region(ui: &mut egui::Ui, rect: egui::Rect, add: impl FnOnce(&mut egui::Ui)) {
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(rect.expand(2.0).intersect(ui.clip_rect()));
            add(ui);
        },
    );
}

/// The source on the first row; the target and Compare on the second.
fn sides(tab: &CompareTab, choices: &Choices, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    let label = |ui: &mut egui::Ui, text: &str| {
        ui.add_sized(
            [56.0, 20.0],
            egui::Label::new(egui::RichText::new(text).color(p.text_secondary)),
        );
    };
    ui.spacing_mut().item_spacing = egui::vec2(space::S3, space::S3);
    ui.horizontal(|ui| {
        label(ui, "Source");
        source_picker(tab, choices, ui, actions);
        side_state(&tab.source, ui);
    });
    ui.horizontal(|ui| {
        label(ui, "Target");
        target_picker(tab, choices, ui, actions);
        side_state(&tab.target, ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if Button::primary("Compare")
                .icon(IconId::Diff)
                .enabled(tab.ready())
                .show(ui)
                .clicked()
            {
                actions.push(Action::Compare);
            }
        });
    });
}

/// Reading, or the side's error.
fn side_state(side: &super::state::Side, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    if let Some(error) = &side.error {
        ui.colored_label(p.error, error);
    } else if side.tables.is_none() {
        ui.label(egui::RichText::new("Reading…").color(p.text_muted));
    }
}

fn source_picker(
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
    names.push("A DDL file");
    let (current, schema) = match &tab.source.spec {
        SideSpec::Database { source, schema } => (
            choices.sources.iter().position(|(id, ..)| id == source),
            Some(schema),
        ),
        SideSpec::File { .. } => (Some(choices.sources.len()), None),
    };
    let mut picked = current.unwrap_or(0);
    ui.horizontal(|ui| {
        Select::new("compare-source", &mut picked, &names)
            .width(170.0)
            .show(ui)
    });
    if Some(picked) != current {
        actions.push(match choices.sources.get(picked) {
            Some((id, name, _)) => {
                let spec = SideSpec::Database {
                    source: id.clone(),
                    schema: String::new(),
                };
                Action::SetSource(spec, name.clone())
            }
            None => Action::SetSource(
                SideSpec::File {
                    path: String::new(),
                },
                "the DDL file".into(),
            ),
        });
        return;
    }
    match (&tab.source.spec, schema) {
        (SideSpec::Database { source, .. }, Some(schema)) => {
            if let Some(chosen) =
                schema_picker(ui, "compare-source-schema", schema, &choices.source_schemas)
            {
                let name = choices
                    .sources
                    .iter()
                    .find(|(id, ..)| id == source)
                    .map(|(_, n, _)| n.clone())
                    .unwrap_or_default();
                let spec = SideSpec::Database {
                    source: source.clone(),
                    schema: chosen.clone(),
                };
                actions.push(Action::SetSource(spec, format!("{chosen} in {name}")));
            }
        }
        (SideSpec::File { path }, _) => {
            let mut text = path.clone();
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
            if text != *path || load {
                let label = std::path::Path::new(&text)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                actions.push(Action::SetSource(SideSpec::File { path: text }, label));
            }
        }
        _ => {}
    }
}

fn target_picker(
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

fn differences(tab: &CompareTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    if !tab.ready() {
        ui.label(egui::RichText::new("Pick both sides to compare them.").color(p.text_secondary));
        return;
    }
    let (create, alter, drop) = tab.counts();
    let summary = if create + alter + drop == 0 {
        "The schemas are the same.".to_string()
    } else {
        format!("{create} to create, {alter} to change, {drop} only in the target")
    };
    ui.label(egui::RichText::new(summary).color(p.text_primary).strong());
    ui.add_space(space::S3);
    egui::ScrollArea::vertical()
        .id_salt("compare-list")
        .auto_shrink([false, false])
        .max_height(ui.available_height() - 32.0)
        .show(ui, |ui| {
            for (table, pick) in tab.tables.iter().zip(&tab.picks) {
                if table.status != Status::Same || tab.show_same {
                    super::rows::table_row(tab, table, pick, ui, actions);
                }
            }
        });
    let same = tab
        .tables
        .iter()
        .filter(|t| t.status == Status::Same)
        .count();
    let mut show = tab.show_same;
    if ui
        .checkbox(&mut show, format!("Show identical tables ({same})"))
        .changed()
    {
        actions.push(Action::ShowSame(show));
    }
}

/// The selected table's `CREATE TABLE` on both sides; long lines scroll.
fn side_by_side(tab: &CompareTab, ui: &mut egui::Ui) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let Some(name) = &tab.selected else {
        ui.label(
            egui::RichText::new("Select a table to see its DDL on both sides.")
                .color(p.text_secondary),
        );
        return;
    };
    let font = theme.editor_font();
    let longest = tab
        .ddl
        .iter()
        .flat_map(|row| [&row.source, &row.target])
        .flatten()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let half =
        ((ui.available_width() - space::S5) / 2.0).max(longest as f32 * font.size * 0.62 + 16.0);
    egui::ScrollArea::both()
        .id_salt("compare-ddl")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(space::S5, 0.0);
            ui.horizontal(|ui| {
                for title in [
                    format!("{name} in the source: {}", tab.source.label),
                    format!("In the target: {}", tab.target.label),
                ] {
                    let text = egui::RichText::new(title).color(p.text_secondary);
                    ui.add_sized([half, 24.0], egui::Label::new(text).truncate());
                }
            });
            let height = font.size + 6.0;
            for row in &tab.ddl {
                let (band, _) = ui.allocate_exact_size(
                    egui::vec2(half * 2.0 + space::S5, height),
                    egui::Sense::hover(),
                );
                for (column, (text, fill)) in [
                    (&row.source, p.diff_added_bg),
                    (&row.target, p.diff_removed_bg),
                ]
                .into_iter()
                .enumerate()
                {
                    let left = band.min.x + column as f32 * (half + space::S5);
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, band.min.y),
                        egui::vec2(half, height),
                    );
                    if row.changed && text.is_some() {
                        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
                    }
                    let line = text.as_deref().unwrap_or("");
                    ui.painter().text(
                        rect.left_center() + egui::vec2(6.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        line,
                        font.clone(),
                        p.text_primary,
                    );
                }
            }
        });
}

fn script_panel(tab: &CompareTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Migration script")
                .strong()
                .color(p.text_primary),
        );
        if tab.edited {
            ui.label(egui::RichText::new("edited").color(p.text_muted));
        }
    });
    ui.horizontal(|ui| {
        let (label, action) = match tab.phase {
            Phase::Confirming => ("Execute Anyway", Action::ConfirmExecute),
            _ => ("Execute on Target", Action::Execute),
        };
        if Button::primary(label)
            .enabled(tab.can_execute())
            .show(ui)
            .clicked()
        {
            actions.push(action);
        }
        if tab.phase == Phase::Confirming && Button::new("Cancel").show(ui).clicked() {
            actions.push(Action::CancelConfirm);
        }
        let has_text = !tab.text.trim().is_empty();
        if Button::new("Open in Console")
            .kind(ButtonKind::Secondary)
            .enabled(has_text)
            .show(ui)
            .clicked()
        {
            actions.push(Action::OpenInConsole);
        }
        if tab.edited
            && Button::new("Reset")
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
        {
            actions.push(Action::ResetScript);
        }
    });
    phase_line(tab, ui);
    let theme = crate::design::current(ui.ctx());
    let font = theme.editor_font();
    let color = p.text_primary;
    // Code does not wrap: long statements scroll sideways.
    let mut layouter = move |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _width: f32| {
        let job = egui::text::LayoutJob::simple(
            buf.as_str().to_string(),
            font.clone(),
            color,
            f32::INFINITY,
        );
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let mut text = tab.text.clone();
    egui::ScrollArea::both()
        .id_salt("compare-script")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let editor = egui::TextEdit::multiline(&mut text)
                .code_editor()
                .desired_width(f32::INFINITY)
                .desired_rows(8)
                .layouter(&mut layouter)
                .hint_text("Pick the differences to see the script.");
            let shown = ui.add(editor);
            ui.ctx().accesskit_node_builder(shown.id, |node| {
                node.set_label("Migration script".to_string())
            });
        });
    if text != tab.text {
        actions.push(Action::EditScript(text));
    }
}

fn phase_line(tab: &CompareTab, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    match &tab.phase {
        Phase::Confirming => {
            ui.colored_label(p.warning, format!(
                "{} commits each DDL statement on its own: if one fails, the ones before it stay. Execute anyway?",
                tab.target_dialect.label()
            ));
        }
        Phase::Running => {
            ui.colored_label(p.text_secondary, "Running on the target…");
        }
        Phase::Done => {
            ui.colored_label(p.success, "Done. The target was read again and compared.");
        }
        Phase::Failed { statement, message } => {
            let at = statement
                .map(|n| format!("Statement {} failed: ", n + 1))
                .unwrap_or_default();
            ui.colored_label(p.error, format!("{at}{message}"));
        }
        Phase::Idle => {}
    }
}
