//! A table of the differences list: its check box (all of its changes),
//! what will happen to it, and, unfolded, each change and each suggested
//! rename with a check box of its own.

use eframe::egui::{self, CornerRadius, Sense};
use phpide_icons::IconId;
use phpide_schema::compare::{Picked, Status, TableComparison};

use super::describe::{describe, destructive};
use super::state::CompareTab;
use super::update::Action;
use crate::design::components::paint_icon;
use crate::design::tokens::space;

/// A check box without text, named for assistive technology.
fn check(ui: &mut egui::Ui, on: bool, partly: bool, label: String) -> bool {
    let mut value = on;
    let shown = ui.add(egui::Checkbox::without_text(&mut value).indeterminate(partly && !on));
    ui.ctx()
        .accesskit_node_builder(shown.id, |node| node.set_label(label));
    shown.clicked()
}

pub(crate) fn table_row(
    tab: &CompareTab,
    table: &TableComparison,
    pick: &Picked,
    ui: &mut egui::Ui,
    actions: &mut Vec<Action>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    let (verb, color) = match table.status {
        Status::OnlySource => ("create", p.success),
        Status::Different => ("change", p.warning),
        Status::OnlyTarget => ("drop", p.error),
        Status::Same => ("same", p.text_muted),
    };
    let selected = tab.selected.as_deref() == Some(table.name.as_str());
    let all = !pick.include.is_empty() && pick.include.iter().all(|on| *on);
    let some = pick.include.iter().any(|on| *on);
    let frame = egui::Frame::new()
        .fill(if selected {
            p.bg_selected
        } else {
            egui::Color32::TRANSPARENT
        })
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(4, 2));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_width(ui.available_width());
            if table.status != Status::Same
                && check(ui, all, some, format!("Include {}", table.name))
            {
                actions.push(Action::ToggleTable(table.name.clone()));
            }
            let expanded = tab.expanded.contains(&table.name);
            if table.status == Status::Different {
                let (rect, chevron) =
                    ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::click());
                let icon = if expanded {
                    IconId::ChevronDown
                } else {
                    IconId::ChevronRight
                };
                paint_icon(ui.painter(), rect, icon, p.text_secondary);
                ui.ctx().accesskit_node_builder(chevron.id, |node| {
                    node.set_label(format!("Show the changes of {}", table.name))
                });
                if chevron.clicked() {
                    actions.push(Action::ToggleExpanded(table.name.clone()));
                }
            }
            let name = egui::Label::new(egui::RichText::new(&table.name).color(p.text_primary))
                .sense(Sense::click());
            if ui.add(name).clicked() {
                actions.push(Action::Select(table.name.clone()));
            }
            ui.label(egui::RichText::new(verb).color(color).small());
            if table.status == Status::Different {
                let picked = pick.include.iter().filter(|on| **on).count();
                ui.label(
                    egui::RichText::new(format!("{picked} of {}", pick.include.len()))
                        .color(p.text_muted)
                        .small(),
                );
            }
        });
    });
    if table.status == Status::Different && tab.expanded.contains(&table.name) {
        changes(table, pick, ui, actions);
    }
}

/// The renames offered, then each change.
fn changes(table: &TableComparison, pick: &Picked, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.indent(("compare-changes", &table.name), |ui| {
        for (at, (from, to)) in table.suggested_renames.iter().enumerate() {
            ui.horizontal(|ui| {
                let on = pick.renames.contains(&(from.clone(), to.clone()));
                let label = format!("Treat {from} and {to} as one column renamed");
                if check(ui, on, false, label.clone()) {
                    actions.push(Action::ToggleRename(table.name.clone(), at));
                }
                ui.add(
                    egui::Label::new(egui::RichText::new(label).color(p.info).small()).truncate(),
                );
            });
        }
        for (at, change) in table.changes(&pick.renames).iter().enumerate() {
            ui.horizontal(|ui| {
                let words = describe(change);
                let on = pick.include.get(at).copied().unwrap_or(false);
                if check(ui, on, false, words.clone()) {
                    actions.push(Action::ToggleChange(table.name.clone(), at));
                }
                let color = if destructive(change) {
                    p.error
                } else {
                    p.text_secondary
                };
                ui.add(egui::Label::new(egui::RichText::new(words).color(color)).truncate());
            });
        }
        ui.add_space(space::S2);
    });
}
