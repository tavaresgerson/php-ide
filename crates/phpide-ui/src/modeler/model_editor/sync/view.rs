//! The synchronization dialog: the data source and the schema on top;
//! then the tables that differ on the left, the picked table's way and
//! changes on the right, and the database's script below it (D23). Draws
//! and returns what was asked.

use eframe::egui::{self, CornerRadius, RichText, Sense, Stroke};
use phpide_icons::IconId;
use phpide_schema::compare::Status;
use phpide_schema::dbmodel::sync::{Direction, SyncTable};

use super::service::Choices;
use super::{Act, Phase, SyncDialog};
use crate::design::components::{paint_icon, Button, ButtonKind, Dialog, Select, Spinner};
use crate::design::tokens::space;
use crate::modeler::compare::describe::{describe, destructive};

const LIST_WIDTH: f32 = 300.0;
const LIST_HEIGHT: f32 = 236.0;

pub(super) fn show(dialog: &SyncDialog, choices: &Choices, ctx: &egui::Context) -> Vec<Act> {
    let title = if dialog.creating {
        "Create in Database"
    } else {
        "Synchronize with Database"
    };
    let mut footer_acts = Vec::new();
    let response = Dialog::new("model-sync", title).width(800.0).show(
        ctx,
        |ui| {
            let mut acts = Vec::new();
            body(dialog, choices, ui, &mut acts);
            acts
        },
        |ui| footer(dialog, ui, &mut footer_acts),
    );
    let mut acts = response.inner;
    acts.extend(footer_acts);
    if response.dismissed {
        acts.push(Act::Close);
    }
    acts
}

fn body(dialog: &SyncDialog, choices: &Choices, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    let p = crate::design::current(ui.ctx()).palette;
    let intro = if dialog.creating {
        "Creates the model's tables in a schema. Tables the schema has already are left as they are unless you pick otherwise."
    } else {
        "Compares the model with a schema. For each table, pick the side that changes; the database's changes run as one script, shown before it runs."
    };
    ui.add(egui::Label::new(RichText::new(intro).color(p.text_secondary)).wrap());
    ui.add_space(space::S5);
    pickers(dialog, choices, ui, acts);
    ui.add_space(space::S5);
    match &dialog.phase {
        Phase::Choose => {
            ui.label(RichText::new("Pick the schema, then Compare.").color(p.text_muted));
        }
        Phase::Reading => busy(ui, "Reading the schema…"),
        _ => review(dialog, ui, acts),
    }
}

/// Data source, schema and Compare.
fn pickers(dialog: &SyncDialog, choices: &Choices, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    let p = crate::design::current(ui.ctx()).palette;
    if choices.sources.is_empty() {
        ui.colored_label(
            p.warning,
            "No data source the modeler works with: add a SQLite, PostgreSQL, MySQL or MariaDB one in the Database tool window.",
        );
        return;
    }
    let busy = matches!(dialog.phase, Phase::Reading | Phase::Running);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        ui.label(RichText::new("Data source").color(p.text_secondary));
        let names: Vec<&str> = choices.sources.iter().map(|(_, n)| n.as_str()).collect();
        let mut source = dialog.source.min(names.len() - 1);
        Select::new("model-sync-source", &mut source, &names)
            .width(220.0)
            .enabled(!busy)
            .show(ui);
        if source != dialog.source {
            acts.push(Act::Source(source));
        }
        ui.add_space(space::S3);
        ui.label(RichText::new("Schema").color(p.text_secondary));
        schema_select(choices, busy, ui, acts);
        let again = matches!(dialog.phase, Phase::Review | Phase::Done(_));
        let label = if again { "Compare Again" } else { "Compare" };
        let compare = Button::new(label)
            .kind(if again {
                ButtonKind::Secondary
            } else {
                ButtonKind::Primary
            })
            .icon(IconId::Diff)
            .enabled(!busy && choices.schema.is_some());
        if compare.show(ui).clicked() {
            acts.push(Act::Compare);
        }
    });
    if let Some(error) = &choices.error {
        ui.colored_label(p.error, format!("Could not connect: {error}"));
    }
}

fn schema_select(choices: &Choices, busy: bool, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    if choices.schemas.is_empty() {
        let mut none = 0;
        Select::new("model-sync-schema", &mut none, &["Connecting…"])
            .width(180.0)
            .enabled(false)
            .show(ui);
        return;
    }
    let names: Vec<&str> = choices.schemas.iter().map(String::as_str).collect();
    let at = choices
        .schema
        .as_ref()
        .and_then(|s| choices.schemas.iter().position(|n| n == s))
        .unwrap_or(0);
    let mut picked = at;
    Select::new("model-sync-schema", &mut picked, &names)
        .width(180.0)
        .enabled(!busy)
        .show(ui);
    if picked != at {
        acts.push(Act::Schema(names[picked].to_string()));
    }
}

fn busy(ui: &mut egui::Ui, text: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        Spinner::show(ui, 16.0);
        ui.label(RichText::new(text).color(p.text_secondary));
    });
}

/// The comparison: the tables, the picked one, the notes, the script and
/// how Apply went.
fn review(dialog: &SyncDialog, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(
        RichText::new(dialog.summary())
            .strong()
            .color(p.text_primary),
    );
    ui.add_space(space::S3);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        panel(ui, LIST_WIDTH, |ui| table_list(dialog, ui, acts));
        let width = ui.available_width();
        panel(ui, width, |ui| detail(dialog, ui, acts));
    });
    let same = dialog
        .tables
        .iter()
        .filter(|t| t.status() == Status::Same)
        .count();
    let mut show_same = dialog.show_same;
    if same > 0
        && ui
            .checkbox(&mut show_same, format!("Show identical tables ({same})"))
            .changed()
    {
        acts.push(Act::ShowSame(show_same));
    }
    for note in &dialog.notes {
        ui.add(egui::Label::new(RichText::new(note).color(p.warning).small()).wrap());
    }
    script(dialog, ui);
    outcome(dialog, ui);
}

/// A bordered pane of a fixed size.
fn panel(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    let p = crate::design::current(ui.ctx()).palette;
    egui::Frame::new()
        .fill(p.bg_inset)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            let size = egui::vec2(width - 14.0, LIST_HEIGHT);
            ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(size);
                add(ui);
            });
        });
}

fn table_list(dialog: &SyncDialog, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    egui::ScrollArea::vertical()
        .id_salt("model-sync-tables")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (at, (table, choice)) in dialog.tables.iter().zip(&dialog.choices).enumerate() {
                if table.status() == Status::Same && !dialog.show_same {
                    continue;
                }
                let selected = dialog.selected == Some(at);
                if table_row(ui, table, choice.direction, selected).clicked() {
                    acts.push(Act::Select(at));
                }
            }
        });
}

/// What happens to a table going `direction`, and its color.
fn fate(
    table: &SyncTable,
    direction: Direction,
    p: &crate::design::tokens::Palette,
) -> (&'static str, egui::Color32) {
    match (direction, table.status()) {
        (_, Status::Same) => ("same", p.text_muted),
        (Direction::Ignore, _) => ("left as it is", p.text_muted),
        (Direction::Database, Status::OnlySource) => ("create in the database", p.success),
        (Direction::Database, Status::OnlyTarget) => ("drop from the database", p.error),
        (Direction::Database, Status::Different) => ("change the database", p.warning),
        (Direction::Model, Status::OnlyTarget) => ("add to the model", p.success),
        (Direction::Model, Status::OnlySource) => ("remove from the model", p.error),
        (Direction::Model, Status::Different) => ("change the model", p.warning),
    }
}

fn table_row(
    ui: &mut egui::Ui,
    table: &SyncTable,
    direction: Direction,
    selected: bool,
) -> egui::Response {
    let p = crate::design::current(ui.ctx()).palette;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), Sense::click());
    let fill = if selected {
        p.bg_selected
    } else if response.hovered() {
        p.bg_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    let (words, color) = fate(table, direction, &p);
    let dot = egui::pos2(rect.min.x + 10.0, rect.center().y);
    ui.painter().circle_filled(dot, 3.5, color);
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.painter().text(
        egui::pos2(rect.min.x + 22.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        table.name(),
        font,
        p.text_primary,
    );
    let small = egui::TextStyle::Small.resolve(ui.style());
    ui.painter().text(
        egui::pos2(rect.max.x - 8.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        words,
        small,
        color,
    );
    let label = format!("{}: {words}", table.name());
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(label));
    response
}

/// The picked table: which way it goes, and its changes.
fn detail(dialog: &SyncDialog, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    let p = crate::design::current(ui.ctx()).palette;
    let picked = dialog
        .selected
        .and_then(|at| Some((at, dialog.tables.get(at)?, dialog.choices.get(at)?)));
    let Some((at, table, choice)) = picked else {
        ui.label(RichText::new("Select a table to see what changes.").color(p.text_muted));
        return;
    };
    let semibold = crate::design::fonts::family(crate::design::fonts::UI_SEMIBOLD);
    let name = RichText::new(table.name()).size(15.0).family(semibold);
    ui.label(name.color(p.text_primary));
    let place = match table.status() {
        Status::OnlySource => "Only in the model",
        Status::OnlyTarget => "Only in the database",
        Status::Different => "On both sides, with differences",
        Status::Same => "The same on both sides",
    };
    ui.label(RichText::new(place).color(p.text_secondary).small());
    if table.status() == Status::Same {
        return;
    }
    ui.add_space(space::S3);
    let labels: Vec<&str> = Direction::ALL.iter().map(|d| d.label()).collect();
    let current = Direction::ALL
        .iter()
        .position(|d| *d == choice.direction)
        .unwrap_or(2);
    let mut picked = current;
    Select::new(("model-sync-way", at), &mut picked, &labels)
        .width(220.0)
        .show(ui);
    if picked != current {
        acts.push(Act::Direction(at, Direction::ALL[picked]));
    }
    ui.add_space(space::S3);
    changes(dialog, at, ui, acts);
}

fn changes(dialog: &SyncDialog, at: usize, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    let p = crate::design::current(ui.ctx()).palette;
    let (table, choice) = (&dialog.tables[at], &dialog.choices[at]);
    let (sentence, color) = match (choice.direction, table.status()) {
        (Direction::Ignore, _) => ("Nothing changes on either side.", p.text_muted),
        (Direction::Database, Status::OnlySource) => {
            ("The table is created in the database.", p.text_secondary)
        }
        (Direction::Database, Status::OnlyTarget) => (
            "The table and its rows are dropped from the database.",
            p.error,
        ),
        (Direction::Model, Status::OnlyTarget) => {
            ("The table is added to the model.", p.text_secondary)
        }
        (Direction::Model, Status::OnlySource) => ("The table is removed from the model.", p.error),
        _ => ("", p.text_secondary),
    };
    if !sentence.is_empty() {
        ui.add(egui::Label::new(RichText::new(sentence).color(color)).wrap());
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("model-sync-changes", at))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (n, change) in table.changes(choice.direction).iter().enumerate() {
                let words = describe(change);
                let mut on = choice.include.get(n).copied().unwrap_or(false);
                let color = if destructive(change) {
                    p.error
                } else {
                    p.text_primary
                };
                let text = RichText::new(words).color(color);
                if ui.checkbox(&mut on, text).clicked() {
                    acts.push(Act::Toggle(at, n));
                }
            }
        });
}

/// The database's side, as it will run.
fn script(dialog: &SyncDialog, ui: &mut egui::Ui) {
    let script = dialog.script();
    if script.is_empty() {
        return;
    }
    let p = crate::design::current(ui.ctx()).palette;
    let schema = dialog
        .target
        .as_ref()
        .map(|t| t.schema.as_str())
        .unwrap_or_default();
    let count = script.statements().count();
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Script for {schema}"))
                .strong()
                .color(p.text_primary),
        );
        let n = if count == 1 {
            "statement"
        } else {
            "statements"
        };
        ui.label(RichText::new(format!("{count} {n}")).color(p.text_muted));
    });
    code(ui, &script.text());
    if dialog
        .target
        .as_ref()
        .is_some_and(|t| t.dialect.is_mysql_family())
    {
        ui.label(
            RichText::new("MySQL and MariaDB commit each DDL statement on its own: if one fails, the ones before it stay.")
                .color(p.text_muted)
                .small(),
        );
    }
}

/// Code as it runs: monospace, not wrapped, scrolling both ways.
fn code(ui: &mut egui::Ui, text: &str) {
    let theme = crate::design::current(ui.ctx());
    let (font, color) = (theme.editor_font(), theme.palette.text_primary);
    let mut layouter = move |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _w: f32| {
        let job = egui::text::LayoutJob::simple(
            buf.as_str().to_string(),
            font.clone(),
            color,
            f32::INFINITY,
        );
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    egui::ScrollArea::both()
        .id_salt("model-sync-script")
        .max_height(150.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let shown = ui.add(
                egui::TextEdit::multiline(&mut &*text)
                    .code_editor()
                    .desired_width(f32::INFINITY)
                    .layouter(&mut layouter),
            );
            ui.ctx().accesskit_node_builder(shown.id, |node| {
                node.set_label("Script for the database".to_string())
            });
        });
}

/// Running, done, or why not.
fn outcome(dialog: &SyncDialog, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.add_space(space::S3);
    match &dialog.phase {
        Phase::Running => busy(ui, "Running the script…"),
        Phase::Done(Ok(text)) => {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::hover());
                paint_icon(ui.painter(), rect, IconId::Check, p.success);
                ui.colored_label(p.success, text);
            });
        }
        Phase::Done(Err(error)) => {
            ui.add(egui::Label::new(RichText::new(error).color(p.error)).wrap());
        }
        _ => {}
    }
}

fn footer(dialog: &SyncDialog, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
    let reviewing = dialog.phase == Phase::Review;
    let blocked = dialog.blocked();
    if reviewing {
        let apply = Button::primary("Apply").enabled(blocked.is_none());
        let shown = apply.show(ui);
        let shown = match blocked {
            Some(why) => shown.on_disabled_hover_text(why),
            None => shown,
        };
        if shown.clicked() {
            acts.push(Act::Apply);
        }
    }
    let has_script = reviewing && !dialog.script().is_empty();
    if has_script
        && Button::new("Open in Console")
            .kind(ButtonKind::Secondary)
            .show(ui)
            .clicked()
    {
        acts.push(Act::Console);
    }
    let close = if matches!(dialog.phase, Phase::Done(_)) {
        "Close"
    } else {
        "Cancel"
    };
    if Button::new(close)
        .kind(ButtonKind::Ghost)
        .enabled(dialog.phase != Phase::Running)
        .show(ui)
        .clicked()
    {
        acts.push(Act::Close);
    }
}
