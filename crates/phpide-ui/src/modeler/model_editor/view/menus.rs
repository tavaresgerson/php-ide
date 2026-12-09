//! The canvas's context menu, for what was under the pointer when it was
//! opened: a table, a line, an area, a note, or the empty canvas.

use eframe::egui;
use phpide_icons::IconId;

use super::super::geometry::Hit;
use super::super::state::{Item, ModelTab, Tool};
use super::super::update::{Action, Align};
use super::fields::swatches;
use super::input::item_of;
use crate::design::components::{menu_item, menu_separator, menu_submenu, menu_swatch_item};

/// What the menu was opened on, kept while it is open.
#[derive(Debug, Clone, PartialEq)]
struct Target {
    hit: Option<Hit>,
    /// Where on the plane, for New Table here.
    at: phpide_schema::diagram::Point,
}

pub(super) fn context(
    tab: &ModelTab,
    response: &egui::Response,
    hit: Option<&Hit>,
    area: egui::Rect,
    actions: &mut Vec<Action>,
) {
    let key = response.id.with("context");
    if response.secondary_clicked() {
        let at = response
            .interact_pointer_pos()
            .map(|pos| tab.to_plane(pos.x - area.min.x, pos.y - area.min.y))
            .unwrap_or_default();
        let target = Target {
            hit: hit.cloned(),
            at,
        };
        if let Some(hit) = &target.hit {
            let item = item_of(hit);
            if !tab.selection.contains(&item) {
                actions.push(Action::Select {
                    item: Some(item),
                    additive: false,
                });
            }
        }
        response.ctx.data_mut(|d| d.insert_temp(key, target));
    }
    response.context_menu(|ui| {
        ui.set_min_width(220.0);
        let target = ui.data(|d| d.get_temp::<Target>(key));
        let Some(target) = target else {
            return;
        };
        match &target.hit {
            Some(Hit::Table { id, .. }) if tab.live.is_some() => {
                super::live::table_menu(tab, ui, *id, actions)
            }
            None if tab.live.is_some() => super::live::canvas_menu(ui, actions),
            _ if tab.live.is_some() => ui.close(),
            Some(Hit::Table { id, .. }) => table_menu(tab, ui, *id, actions),
            Some(Hit::Line(item)) => line_menu(tab, ui, *item, actions),
            Some(Hit::AreaLabel(id)) => area_menu(tab, ui, *id, actions),
            Some(Hit::Note(id)) => note_menu(tab, ui, *id, actions),
            None => canvas_menu(tab, ui, target.at, actions),
        }
    });
}

fn item(
    ui: &mut egui::Ui,
    icon: IconId,
    label: &str,
    shortcut: &str,
    action: Action,
    actions: &mut Vec<Action>,
) {
    if menu_item(ui, Some(icon), label, shortcut, true).clicked() {
        actions.push(action);
        ui.close();
    }
}

fn colors(ui: &mut egui::Ui, current: Option<&str>, actions: &mut Vec<Action>) {
    menu_submenu(ui, Some(IconId::ColorSwatch), "Color", true, |ui| {
        for (color, label) in swatches() {
            let fill = color
                .as_deref()
                .and_then(crate::design::tokens::parse_hex_color);
            let chosen = current.map(str::to_ascii_lowercase)
                == color.as_deref().map(str::to_ascii_lowercase);
            if menu_swatch_item(ui, fill, label, chosen).clicked() {
                actions.push(Action::Color(color.clone()));
                ui.close();
            }
        }
    });
}

fn table_menu(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let several = tab.selected_tables().len() > 1;
    let collapsed = tab
        .name_of(id)
        .is_some_and(|n| tab.layout.collapsed.contains(&n));
    let fold = if collapsed {
        "Show Columns"
    } else {
        "Hide Columns"
    };
    let edit = [
        (
            IconId::Edit,
            "Edit Table…",
            "Enter",
            Action::OpenTable(Some(id)),
        ),
        (
            IconId::Edit,
            "Rename",
            "F2",
            Action::StartRename(Item::Table(id)),
        ),
        (IconId::Plus, "Add Column", "", Action::AddColumn(id)),
        (IconId::CollapseAll, fold, "", Action::ToggleCollapse(id)),
    ];
    items(ui, edit, actions);
    menu_separator(ui);
    colors(ui, tab.table(id).and_then(|t| t.color.as_deref()), actions);
    item(
        ui,
        IconId::Area,
        "Group into Area",
        "Ctrl+G",
        Action::GroupSelection,
        actions,
    );
    if several {
        align_submenu(ui, actions);
    }
    menu_separator(ui);
    let delete = if several {
        "Delete Tables"
    } else {
        "Delete Table"
    };
    let rest = [
        (IconId::Copy, "Copy as DBML", "Ctrl+C", Action::Copy),
        (IconId::Copy, "Duplicate", "Ctrl+D", Action::Duplicate),
        (IconId::Trash, delete, "Delete", Action::Delete),
    ];
    items(ui, rest, actions);
}

/// Align ▸ for several tables.
fn align_submenu(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    menu_submenu(ui, Some(IconId::AlignLeft), "Align", true, |ui| {
        let align = [
            (
                IconId::AlignLeft,
                "Left Edges",
                "",
                Action::Align(Align::Left),
            ),
            (IconId::AlignTop, "Top Edges", "", Action::Align(Align::Top)),
            (
                IconId::DistributeHorizontal,
                "Distribute Horizontally",
                "",
                Action::Align(Align::DistributeHorizontally),
            ),
            (
                IconId::DistributeVertical,
                "Distribute Vertically",
                "",
                Action::Align(Align::DistributeVertically),
            ),
        ];
        items(ui, align, actions);
    });
}

/// Menu items in a row: icon, label, shortcut and what each does.
fn items<const N: usize>(
    ui: &mut egui::Ui,
    list: [(IconId, &str, &str, Action); N],
    actions: &mut Vec<Action>,
) {
    for (icon, label, shortcut, action) in list {
        item(ui, icon, label, shortcut, action, actions);
    }
}

fn line_menu(tab: &ModelTab, ui: &mut egui::Ui, line: Item, actions: &mut Vec<Action>) {
    if let Item::Relation(id) = line {
        let current = tab
            .model()
            .refs
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.color.clone());
        colors(ui, current.as_deref(), actions);
        menu_separator(ui);
    }
    item(
        ui,
        IconId::Trash,
        "Delete Relationship",
        "Delete",
        Action::Delete,
        actions,
    );
}

fn area_menu(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    item(
        ui,
        IconId::Edit,
        "Rename",
        "F2",
        Action::StartRename(Item::Area(id)),
        actions,
    );
    let current = tab
        .model()
        .groups
        .iter()
        .find(|g| g.id == id)
        .and_then(|g| g.color.clone());
    colors(ui, current.as_deref(), actions);
    menu_separator(ui);
    item(
        ui,
        IconId::Trash,
        "Remove Area",
        "Delete",
        Action::Delete,
        actions,
    );
}

fn note_menu(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let current = tab
        .model()
        .notes
        .iter()
        .find(|n| n.id == id)
        .and_then(|n| n.color.clone());
    colors(ui, current.as_deref(), actions);
    menu_separator(ui);
    item(
        ui,
        IconId::Trash,
        "Delete Note",
        "Delete",
        Action::Delete,
        actions,
    );
}

fn canvas_menu(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    at: phpide_schema::diagram::Point,
    actions: &mut Vec<Action>,
) {
    let table_at = phpide_schema::diagram::Point::new(at.x - 90.0, at.y - 17.0);
    item(
        ui,
        IconId::TableAdd,
        "New Table Here",
        "T",
        Action::PlaceTable(table_at),
        actions,
    );
    item(
        ui,
        IconId::StickyNote,
        "New Note Here",
        "N",
        Action::PlaceNote(at),
        actions,
    );
    item(ui, IconId::Enum, "New Enum", "", Action::AddEnum, actions);
    menu_separator(ui);
    item(
        ui,
        IconId::Arrange,
        "Arrange",
        "",
        Action::Arrange(super::super::update::Canvas {
            width: 1200.0,
            height: 800.0,
        }),
        actions,
    );
    item(
        ui,
        IconId::Pointer,
        "Select All",
        "Ctrl+A",
        Action::SelectAll,
        actions,
    );
    if tab.tool != Tool::Select {
        item(
            ui,
            IconId::Pointer,
            "Select Tool",
            "V",
            Action::SetTool(Tool::Select),
            actions,
        );
    }
}
