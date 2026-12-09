//! View of a diagram tab: the toolbar, the canvas (drag a box to move it,
//! drag the background or scroll to pan, Ctrl+scroll or pinch to zoom,
//! double click a box for Modify Table…), the minimap and the notices.
//! Draws the state and returns actions; what is being dragged is view
//! state, kept in egui's memory.

use eframe::egui::{self, Align2, CornerRadius, Pos2, Sense, Stroke};
use phpide_icons::IconId;
use phpide_schema::diagram::{Detail, Point};

use super::canvas::{self, Colors, Frame};
use super::state::DiagramTab;
use super::update::{Action, Canvas, ExportKind};
use crate::design::components::{menu_item, Button, ButtonKind, IconButton, TextInput};
use crate::design::tokens::space;

const TOOLBAR: f32 = 40.0;
const MINIMAP: egui::Vec2 = egui::vec2(208.0, 136.0);

pub(crate) fn show(tab: &DiagramTab, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let full = ui.available_rect_before_wrap();
    let bar = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), TOOLBAR));
    let area = egui::Rect::from_min_max(egui::pos2(full.min.x, bar.max.y), full.max);
    let size = Canvas {
        width: area.width(),
        height: area.height(),
    };
    if tab.fit_pending && !tab.tables.is_empty() {
        actions.push(Action::Fit(size));
    }
    // A fixed id: egui pairs the clicks of a double click by it.
    let response = ui.interact(
        area,
        ui.id().with(("diagram-canvas", &tab.source, &tab.schema)),
        Sense::click_and_drag(),
    );
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(format!("Diagram of {}", tab.title))
    });
    let hovered = response.hover_pos().and_then(|pos| {
        let plane = tab.to_plane(pos.x - area.min.x, pos.y - area.min.y);
        tab.table_at(plane).map(str::to_string)
    });
    canvas_input(tab, ui, &response, area, hovered.as_deref(), &mut actions);
    let colors = Colors::of(&crate::design::current(ui.ctx()));
    let focus = hovered.as_deref().or(tab.selected.as_deref());
    let frame = Frame {
        tab,
        origin: area.min,
        clip: area,
        focus,
        colors,
        grid: true,
    };
    canvas::paint(ui.painter(), &frame);
    minimap(tab, ui, area, &colors, &mut actions);
    overlays(tab, ui, area, &mut actions);
    toolbar(tab, ui, bar, size, &mut actions);
    if hovered.is_some() && tab.linking.is_none() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    } else if tab.linking.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    actions
}

fn canvas_input(
    tab: &DiagramTab,
    ui: &egui::Ui,
    response: &egui::Response,
    area: egui::Rect,
    hovered: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let dragging = response.id.with("dragging");
    if response.drag_started() {
        let target = response
            .interact_pointer_pos()
            .and_then(|pos| tab.table_at(tab.to_plane(pos.x - area.min.x, pos.y - area.min.y)))
            .filter(|_| tab.linking.is_none())
            .map(str::to_string);
        ui.data_mut(|data| data.insert_temp::<Option<String>>(dragging, target));
    }
    let target = ui
        .data(|data| data.get_temp::<Option<String>>(dragging))
        .flatten();
    if response.dragged() {
        let delta = response.drag_delta();
        actions.push(match &target {
            Some(table) => Action::Drag {
                table: table.clone(),
                dx: delta.x,
                dy: delta.y,
            },
            None => Action::Pan {
                dx: delta.x,
                dy: delta.y,
            },
        });
    }
    if response.drag_stopped() && target.is_some() {
        actions.push(Action::DragEnd);
        ui.data_mut(|data| data.remove::<Option<String>>(dragging));
    }
    if response.double_clicked() {
        if let Some(name) = hovered {
            actions.push(Action::Open(name.to_string()));
        }
    } else if response.clicked() {
        actions.push(Action::Select(hovered.map(str::to_string)));
    }
    if let Some(pos) = response.hover_pos() {
        let (zoom, scroll) = ui.input(|input| (input.zoom_delta(), input.smooth_scroll_delta));
        let anchor = Point::new(pos.x - area.min.x, pos.y - area.min.y);
        if (zoom - 1.0).abs() > f32::EPSILON {
            actions.push(Action::ZoomBy {
                factor: zoom,
                anchor,
            });
        } else if scroll != egui::Vec2::ZERO {
            actions.push(Action::Pan {
                dx: scroll.x,
                dy: scroll.y,
            });
        }
    }
    if tab.linking.is_some() && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        actions.push(Action::ToggleLink);
    }
    context_menu(response, hovered, actions);
}

fn context_menu(response: &egui::Response, hovered: Option<&str>, actions: &mut Vec<Action>) {
    let Some(name) = hovered.map(str::to_string) else {
        return;
    };
    response.context_menu(|ui| {
        ui.set_min_width(200.0);
        if menu_item(ui, Some(IconId::Edit), "Modify Table…", "Ctrl+F6", true).clicked() {
            actions.push(Action::Open(name.clone()));
            ui.close();
        }
        if menu_item(ui, Some(IconId::Table), "Open Data", "F4", true).clicked() {
            actions.push(Action::OpenData(name.clone()));
            ui.close();
        }
    });
}

/// Below this width the toolbar shows icons only.
const COMPACT_BELOW: f32 = 1060.0;

fn toolbar(
    tab: &DiagramTab,
    ui: &mut egui::Ui,
    bar: egui::Rect,
    size: Canvas,
    actions: &mut Vec<Action>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter()
        .rect_filled(bar, CornerRadius::ZERO, p.bg_panel);
    ui.painter().line_segment(
        [bar.left_bottom(), bar.right_bottom()],
        Stroke::new(1.0, p.border_subtle),
    );
    let compact = bar.width() < COMPACT_BELOW;
    let inner = bar.shrink2(egui::vec2(space::S5, space::S2));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = space::S2;
            if IconButton::new(IconId::Refresh, "Refresh from the database")
                .show(ui)
                .clicked()
            {
                actions.push(Action::Refresh);
            }
            separator(ui);
            if tool(ui, compact, IconId::Plus, "New Table", false) {
                actions.push(Action::NewTable);
            }
            if tool(
                ui,
                compact,
                IconId::Link,
                "Link Tables",
                tab.linking.is_some(),
            ) {
                actions.push(Action::ToggleLink);
            }
            separator(ui);
            if tool(ui, compact, IconId::Hierarchy, "Arrange", false) {
                actions.push(Action::AutoLayout(size));
            }
            for (detail, icon, label) in [
                (Detail::AllColumns, IconId::Column, "All Columns"),
                (Detail::KeysOnly, IconId::Key, "Keys Only"),
            ] {
                if tool(ui, compact, icon, label, tab.file.detail == detail) {
                    actions.push(Action::SetDetail(detail));
                }
            }
            separator(ui);
            let mut search = tab.search.clone();
            let width = if compact { 150.0 } else { 200.0 };
            let field = TextInput::search(&mut search)
                .hint("Find a table")
                .label("Find a table")
                .width(width)
                .show(ui);
            if search != tab.search {
                actions.push(Action::Search {
                    text: search,
                    canvas: size,
                });
            } else if field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                actions.push(Action::Locate(size));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                right_tools(tab, ui, size, actions)
            });
        },
    );
}

/// A toolbar action: icon and label, or the icon alone (with the label as
/// its tooltip and name) when the toolbar is narrow.
fn tool(ui: &mut egui::Ui, compact: bool, icon: IconId, label: &str, on: bool) -> bool {
    if compact {
        IconButton::new(icon, label).selected(on).show(ui).clicked()
    } else {
        let kind = if on {
            ButtonKind::Secondary
        } else {
            ButtonKind::Ghost
        };
        Button::new(label).kind(kind).icon(icon).show(ui).clicked()
    }
}

fn right_tools(tab: &DiagramTab, ui: &mut egui::Ui, size: Canvas, actions: &mut Vec<Action>) {
    ui.menu_button("Export", |ui| {
        ui.set_min_width(180.0);
        if menu_item(ui, Some(IconId::FileImage), "PNG Image", "", true).clicked() {
            actions.push(Action::Export(ExportKind::Png));
            ui.close();
        }
        if menu_item(ui, Some(IconId::FileSvg), "SVG Drawing", "", true).clicked() {
            actions.push(Action::Export(ExportKind::Svg));
            ui.close();
        }
    });
    separator(ui);
    let center = Point::new(size.width / 2.0, size.height / 2.0);
    if IconButton::new(IconId::Locate, "Fit to window")
        .show(ui)
        .clicked()
    {
        actions.push(Action::Fit(size));
    }
    if IconButton::new(IconId::Plus, "Zoom in").show(ui).clicked() {
        actions.push(Action::ZoomBy {
            factor: 1.25,
            anchor: center,
        });
    }
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(egui::RichText::new(format!("{:.0}%", tab.zoom * 100.0)).color(p.text_secondary));
    if IconButton::new(IconId::Minus, "Zoom out")
        .show(ui)
        .clicked()
    {
        actions.push(Action::ZoomBy {
            factor: 0.8,
            anchor: center,
        });
    }
}

fn separator(ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 20.0), Sense::hover());
    ui.painter().line_segment(
        [rect.center_top(), rect.center_bottom()],
        Stroke::new(1.0, p.border_subtle),
    );
}

fn minimap(
    tab: &DiagramTab,
    ui: &mut egui::Ui,
    area: egui::Rect,
    colors: &Colors,
    actions: &mut Vec<Action>,
) {
    if tab.tables.len() < 2 || area.width() < 520.0 {
        return;
    }
    // Only when part of the diagram is out of sight.
    let view_rect = phpide_schema::diagram::geometry::Rect {
        min: tab.to_plane(0.0, 0.0),
        max: tab.to_plane(area.width(), area.height()),
    };
    if tab
        .bounds()
        .is_some_and(|b| view_rect.contains(b.min) && view_rect.contains(b.max))
    {
        return;
    }
    let rect = egui::Rect::from_min_size(
        area.max - MINIMAP - egui::vec2(space::S6, space::S6),
        MINIMAP,
    );
    let Some((origin, scale)) = canvas::minimap(ui.painter(), tab, rect, area, colors) else {
        return;
    };
    let response = ui.interact(
        rect,
        ui.id().with("diagram-minimap"),
        Sense::click_and_drag(),
    );
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label("Minimap".to_string()));
    if let Some(pos) = response
        .interact_pointer_pos()
        .filter(|_| response.clicked() || response.dragged())
    {
        // Centers the view on the point picked on the map.
        let target = Point::new(
            origin.x + (pos.x - rect.min.x) / scale,
            origin.y + (pos.y - rect.min.y) / scale,
        );
        let now = tab.to_plane(area.width() / 2.0, area.height() / 2.0);
        actions.push(Action::Pan {
            dx: (now.x - target.x) * tab.zoom,
            dy: (now.y - target.y) * tab.zoom,
        });
    }
}

/// The notice, the Link Tables hint, and the count of tables.
fn overlays(tab: &DiagramTab, ui: &mut egui::Ui, area: egui::Rect, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    let painter = ui.painter();
    let status = format!("{} tables in {}", tab.tables.len(), tab.schema);
    painter.text(
        area.left_bottom() + egui::vec2(space::S6, -space::S6),
        Align2::LEFT_BOTTOM,
        status,
        egui::FontId::proportional(12.0),
        p.text_muted,
    );
    let hint = match &tab.linking {
        Some(None) => {
            Some("Click the table that will hold the foreign key. Esc cancels.".to_string())
        }
        Some(Some(child)) => Some(format!("Now click the table {child} will reference.")),
        None => None,
    };
    let message = hint.as_ref().or(tab.notice.as_ref());
    let Some(message) = message else {
        if tab.tables.is_empty() && tab.revision.is_some() {
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                "No tables in this schema yet. Use New Table to add one.",
                egui::FontId::proportional(13.0),
                p.text_secondary,
            );
        }
        return;
    };
    let banner = egui::Rect::from_center_size(
        Pos2::new(area.center().x, area.min.y + 28.0),
        egui::vec2((area.width() - 48.0).min(640.0), 32.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(banner), |ui| {
        egui::Frame::new()
            .fill(p.bg_elevated)
            .stroke(Stroke::new(
                1.0,
                if hint.is_some() {
                    p.accent
                } else {
                    p.border_strong
                },
            ))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(message).color(p.text_primary));
                    if hint.is_none()
                        && IconButton::new(IconId::Close, "Dismiss").show(ui).clicked()
                    {
                        actions.push(Action::DismissNotice);
                    }
                });
            });
    });
}
