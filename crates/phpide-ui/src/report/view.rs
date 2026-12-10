//! View of the Report a Problem dialog: draws the state and returns the
//! actions of the frame; no I/O and no service (D33).

use eframe::egui;

use super::state::{Kind, ReportDialog};
use super::update::Action;
use crate::design::components::{Button, ButtonKind, Dialog, TextInput};
use crate::design::tokens::{space, typography};

/// Draws the dialog as a modal; the actions of this frame.
pub(crate) fn show(dialog: &ReportDialog, ctx: &egui::Context) -> Vec<Action> {
    let mut footer_actions = Vec::new();
    let response = Dialog::new("report-problem", "Report a Problem")
        .width(680.0)
        .show(
            ctx,
            |ui| body(dialog, ui),
            |ui| footer(ui, &mut footer_actions),
        );
    let mut actions = response.inner;
    actions.extend(footer_actions);
    if response.dismissed {
        actions.push(Action::Cancel);
    }
    actions
}

fn body(dialog: &ReportDialog, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        for (kind, label) in [
            (Kind::Bug, "Something does not work"),
            (Kind::Crash, "Crash or frozen window"),
        ] {
            if ui.radio(dialog.kind == kind, label).clicked() && dialog.kind != kind {
                actions.push(Action::SetKind(kind));
            }
        }
    });
    ui.add_space(space::S3);
    let mut title = dialog.title.clone();
    TextInput::new(&mut title)
        .hint("A short title")
        .label("Title")
        .id_salt("report-title")
        .width(ui.available_width())
        .show(ui);
    if title != dialog.title {
        actions.push(Action::SetTitle(title));
    }
    ui.add_space(space::S3);
    let what = text_area(ui, "What happened", &dialog.what, 4, false);
    if let Some(what) = what {
        actions.push(Action::SetWhat(what));
    }
    ui.add_space(space::S3);
    let details = text_area(ui, "Details sent with it", &dialog.details, 10, true);
    if let Some(details) = details {
        actions.push(Action::SetDetails(details));
    }
    ui.add_space(space::S2);
    let small = |text: &str| egui::RichText::new(text).size(typography::SMALL);
    ui.label(
        small(
            "Nothing is sent from PHP IDE. Open Issue on GitHub opens the issue form in your \
         browser with this text, and you submit it there. Take out anything you prefer not \
         to share, such as paths or project names.",
        )
        .color(p.text_secondary),
    );
    if let Some(note) = &dialog.note {
        ui.label(small(note).color(p.success));
    }
    actions
}

/// A labelled multi-line field; the new text when it changed.
fn text_area(
    ui: &mut egui::Ui,
    label: &str,
    text: &str,
    rows: usize,
    monospace: bool,
) -> Option<String> {
    let label = ui.label(egui::RichText::new(label).size(typography::LABEL));
    let mut edited = text.to_string();
    let response = egui::ScrollArea::vertical()
        .id_salt(("report-area", label.id))
        .max_height(rows as f32 * 18.0 + 8.0)
        .show(ui, |ui| {
            let mut edit = egui::TextEdit::multiline(&mut edited)
                .desired_rows(rows)
                .desired_width(f32::INFINITY);
            if monospace {
                edit = edit.code_editor();
            }
            ui.add(edit).labelled_by(label.id)
        })
        .inner;
    (response.changed() && edited != text).then_some(edited)
}

/// The footer is laid out right to left: the confirming button first.
fn footer(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if Button::primary("Open Issue on GitHub").show(ui).clicked() {
        actions.push(Action::OpenIssue);
    }
    if Button::new("Cancel").show(ui).clicked() {
        actions.push(Action::Cancel);
    }
    if Button::new("Copy Text")
        .kind(ButtonKind::Secondary)
        .show(ui)
        .clicked()
    {
        actions.push(Action::CopyText);
    }
}
