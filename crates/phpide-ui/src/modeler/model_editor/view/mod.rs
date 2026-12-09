//! View of a model tab (38.3): the toolbar on top; the Outline, the DBML
//! panel (39.1), the canvas and the Inspector side by side; the tool dock
//! floating over the canvas and the status line under it. Draws the state
//! and returns actions (D33).

pub(crate) mod colors;
mod dock;
pub(crate) mod fields;
pub(crate) mod input;
mod inspector;
mod inspector_parts;
mod live;
mod menus;
mod outline;
pub(crate) mod paint;
pub(crate) mod paint_extra;
mod text_complete;
pub(crate) mod text_panel;
mod toolbar;
mod toolbar_menus;

use eframe::egui::{self, CornerRadius, Sense, Stroke};
use phpide_schema::diagram::Point;

use super::geometry::{Hit, AREA_LABEL};
use super::state::{Item, ModelTab, Tool};
use super::update::{Action, Canvas};
use crate::design::components::{Button, ButtonKind, IconButton};
use crate::design::tokens::space;
use colors::Colors;
use paint::Frame;

const TOOLBAR: f32 = 40.0;
const STATUS: f32 = 26.0;
pub(crate) const OUTLINE_WIDTH: f32 = 236.0;
pub(crate) const INSPECTOR_WIDTH: f32 = 304.0;
const MINIMAP: egui::Vec2 = egui::vec2(196.0, 128.0);

pub(crate) fn show(
    tab: &ModelTab,
    texts: &mut text_panel::TextEditors,
    ui: &mut egui::Ui,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let full = ui.available_rect_before_wrap();
    let bar = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), TOOLBAR));
    let mut body = egui::Rect::from_min_max(egui::pos2(full.min.x, bar.max.y), full.max);
    let status = egui::Rect::from_min_max(egui::pos2(body.min.x, body.max.y - STATUS), body.max);
    body.max.y = status.min.y;
    let mut area = body;
    // On a narrow window the canvas comes first: the side panels start
    // closed (the toolbar opens them).
    let mut outline_open = tab.outline_open;
    let mut inspector_open = tab.inspector_open;
    if tab.fit_pending {
        if outline_open && body.width() < 1080.0 {
            outline_open = false;
            actions.push(Action::ToggleOutline);
        }
        if inspector_open && body.width() < 720.0 {
            inspector_open = false;
            actions.push(Action::ToggleInspector);
        }
    }
    if outline_open {
        let left = egui::Rect::from_min_size(body.min, egui::vec2(OUTLINE_WIDTH, body.height()));
        area.min.x = left.max.x;
        outline::show(tab, ui, left, canvas_of(&area, tab), &mut actions);
    }
    let text = tab.text.open.then(|| {
        let width = text_panel::width(body.width());
        let rect = egui::Rect::from_min_size(area.min, egui::vec2(width, area.height()));
        area.min.x = rect.max.x;
        rect
    });
    if inspector_open {
        let right = egui::Rect::from_min_max(
            egui::pos2(body.max.x - INSPECTOR_WIDTH, body.min.y),
            body.max,
        );
        area.max.x = right.min.x;
        inspector::show(tab, ui, right, canvas_of(&area, tab), &mut actions);
    }
    let canvas = canvas_of(&area, tab);
    if tab.fit_pending {
        actions.push(Action::Fit(canvas));
    }
    if let Some(rect) = text {
        text_panel::show(tab, texts, ui, rect, canvas, &mut actions);
    }
    canvas_area(tab, ui, area, canvas, &mut actions);
    toolbar::show(tab, ui, bar, canvas, &mut actions);
    status_line(tab, ui, status);
    actions
}

fn canvas_of(area: &egui::Rect, _tab: &ModelTab) -> Canvas {
    Canvas {
        width: area.width(),
        height: area.height(),
    }
}

fn canvas_area(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    area: egui::Rect,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    // A fixed id: egui pairs the clicks of a double click by it.
    let response = ui.interact(
        area,
        ui.id().with(("model-canvas", &tab.path)),
        Sense::click_and_drag(),
    );
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(format!("Model {}", tab.title))
    });
    let hit = response
        .hover_pos()
        .or_else(|| response.interact_pointer_pos())
        .and_then(|pos| tab.hit(tab.to_plane(pos.x - area.min.x, pos.y - area.min.y)));
    let pointer = input::Pointer {
        tab,
        response: &response,
        area,
        hit: hit.as_ref(),
    };
    input::pointer(&pointer, ui, actions);
    input::keys(tab, ui, (canvas, response.id), actions);
    menus::context(tab, &response, hit.as_ref(), area, actions);
    let theme = crate::design::current(ui.ctx());
    let frame = Frame {
        tab,
        origin: area.min,
        clip: area,
        hovered: hit.as_ref(),
        colors: Colors::of(&theme),
        dark: theme.id.is_dark(),
        grid: true,
        fill: true,
    };
    paint::paint(ui.painter(), &frame);
    rename_box(tab, ui, &frame, actions);
    minimap(tab, ui, area, &frame.colors, actions);
    notice(tab, ui, area, actions);
    empty_hint(tab, ui, area);
    dock::show(tab, ui, area, canvas, actions);
    cursor(tab, ui, hit.as_ref());
}

fn cursor(tab: &ModelTab, ui: &egui::Ui, hit: Option<&Hit>) {
    let icon = match (tab.tool, hit) {
        (Tool::Hand, _) => egui::CursorIcon::Grab,
        (Tool::Table | Tool::Note | Tool::Area, _) => egui::CursorIcon::Crosshair,
        (
            _,
            Some(Hit::Table {
                part: super::geometry::TablePart::Handle(_),
                ..
            }),
        ) => egui::CursorIcon::Crosshair,
        (Tool::Relation, Some(Hit::Table { .. })) => egui::CursorIcon::Crosshair,
        (Tool::Select, Some(Hit::Table { .. } | Hit::Note(_) | Hit::AreaLabel(_))) => {
            egui::CursorIcon::Move
        }
        (_, Some(Hit::Line(_))) => egui::CursorIcon::PointingHand,
        _ => return,
    };
    ui.ctx().set_cursor_icon(icon);
}

/// The name of a table or area being renamed, edited where it is drawn.
/// The name field of a column's row, on screen.
fn column_rect(tab: &ModelTab, frame: &Frame, id: u32, column: &str) -> Option<egui::Rect> {
    let table = frame.screen_rect(&tab.table_rect(id)?);
    let y = frame
        .screen(phpide_schema::diagram::Point::new(
            0.0,
            tab.row_center(id, column)?,
        ))
        .y;
    let row = tab.metrics.row * tab.zoom;
    let left = table.min.x + (tab.metrics.padding + 16.0) * tab.zoom;
    Some(egui::Rect::from_min_max(
        egui::pos2(left, y - row / 2.0),
        egui::pos2(table.center().x + 20.0 * tab.zoom, y + row / 2.0),
    ))
}

/// Where the name being edited is drawn, on screen.
fn rename_rect(tab: &ModelTab, frame: &Frame, rename: &super::state::Rename) -> Option<egui::Rect> {
    match (rename.item, &rename.column) {
        (Item::Table(id), Some(column)) => column_rect(tab, frame, id, column),
        (Item::Table(id), None) => tab.table_rect(id).map(|r| {
            let header = frame.screen_rect(&r);
            egui::Rect::from_min_size(
                header.min + egui::vec2(28.0 * tab.zoom, 4.0 * tab.zoom),
                egui::vec2(
                    (header.width() - 36.0 * tab.zoom).max(80.0),
                    (tab.metrics.header - 8.0) * tab.zoom,
                ),
            )
        }),
        (Item::Area(id), _) => tab.area_rect(id).map(|r| {
            let s = frame.screen_rect(&r);
            egui::Rect::from_min_size(
                s.min + egui::vec2(8.0, 4.0),
                egui::vec2(220.0, (AREA_LABEL - 6.0) * tab.zoom.max(0.8)),
            )
        }),
        _ => None,
    }
}

fn rename_box(tab: &ModelTab, ui: &mut egui::Ui, frame: &Frame, actions: &mut Vec<Action>) {
    let Some(rename) = &tab.rename else {
        return;
    };
    let rect = rename_rect(tab, frame, rename);
    let Some(rect) = rect.filter(|r| frame.clip.intersects(*r)) else {
        return;
    };
    let mut text = rename.text.clone();
    let id = ui.id().with(("model-rename", rename.item, &rename.column));
    let output = ui
        .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            egui::TextEdit::singleline(&mut text)
                .id(id)
                .font(if rename.column.is_some() {
                    egui::FontId::proportional((12.5 * tab.zoom).clamp(10.0, 17.0))
                } else {
                    egui::FontId::new(
                        (13.5 * tab.zoom).clamp(11.0, 18.0),
                        crate::design::fonts::family(crate::design::fonts::UI_SEMIBOLD),
                    )
                })
                .desired_width(rect.width())
                .margin(egui::vec2(4.0, 2.0))
                .show(ui)
        })
        .inner;
    let response = output.response;
    if !response.has_focus() && !response.lost_focus() {
        response.request_focus();
        let mut state = output.state;
        let all = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(text.chars().count()),
        );
        state.cursor.set_char_range(Some(all));
        state.store(ui.ctx(), id);
    }
    if text != rename.text {
        actions.push(Action::RenameText(text));
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.push(Action::CancelRename);
    } else if response.lost_focus() {
        actions.push(Action::CommitRename);
    }
}

fn minimap(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    area: egui::Rect,
    colors: &Colors,
    actions: &mut Vec<Action>,
) {
    let Some(bounds) = tab.bounds() else {
        return;
    };
    let view_min = tab.to_plane(0.0, 0.0);
    let view_max = tab.to_plane(area.width(), area.height());
    let all_in_view = bounds.min.x >= view_min.x
        && bounds.min.y >= view_min.y
        && bounds.max.x <= view_max.x
        && bounds.max.y <= view_max.y;
    if all_in_view || area.width() < 520.0 {
        return;
    }
    let rect = egui::Rect::from_min_size(
        area.right_bottom() - MINIMAP - egui::vec2(space::S5, space::S5 + 52.0),
        MINIMAP,
    );
    let response = ui.interact(rect, ui.id().with("model-minimap"), Sense::click_and_drag());
    let Some((min, scale)) = paint_extra::minimap(ui.painter(), tab, rect, area, colors) else {
        return;
    };
    if let Some(pos) = response
        .interact_pointer_pos()
        .filter(|_| response.is_pointer_button_down_on())
    {
        let target = Point::new(
            min.x + (pos.x - rect.min.x) / scale,
            min.y + (pos.y - rect.min.y) / scale,
        );
        let center = tab.to_plane(area.width() / 2.0, area.height() / 2.0);
        actions.push(Action::Pan {
            dx: (center.x - target.x) * tab.zoom,
            dy: (center.y - target.y) * tab.zoom,
        });
    }
}

fn notice(tab: &ModelTab, ui: &mut egui::Ui, area: egui::Rect, actions: &mut Vec<Action>) {
    let Some(notice) = &tab.notice else {
        return;
    };
    let p = crate::design::current(ui.ctx()).palette;
    let width = (area.width() - 2.0 * space::S6).min(640.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(area.center().x - width / 2.0, area.min.y + space::S5),
        egui::vec2(width, 36.0),
    );
    let tone = if notice.warning { p.warning } else { p.info };
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        p.bg_elevated,
        Stroke::new(1.0, tone.gamma_multiply(0.7)),
        egui::StrokeKind::Inside,
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(space::S5, space::S2)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            crate::design::components::icon(
                ui,
                if notice.warning {
                    phpide_icons::IconId::Warning
                } else {
                    phpide_icons::IconId::Info
                },
                14.0,
                tone,
            );
            ui.add_space(space::S3);
            ui.label(egui::RichText::new(&notice.text).color(p.text_primary));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                notice_buttons(notice.reload, ui, actions);
            });
        },
    );
}

/// Dismiss, and Reload or Keep Mine when the file changed on disk.
fn notice_buttons(reload: bool, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if IconButton::new(phpide_icons::IconId::Close, "Dismiss")
        .show(ui)
        .clicked()
    {
        actions.push(Action::DismissNotice);
    }
    if reload {
        if Button::new("Keep Mine")
            .kind(ButtonKind::Ghost)
            .show(ui)
            .clicked()
        {
            actions.push(Action::KeepMine);
        }
        if Button::new("Reload")
            .kind(ButtonKind::Secondary)
            .show(ui)
            .clicked()
        {
            actions.push(Action::Reload);
        }
    }
}

/// What to do on an empty model, in the middle of the canvas.
fn empty_hint(tab: &ModelTab, ui: &mut egui::Ui, area: egui::Rect) {
    if !tab.model().tables.is_empty() || !tab.model().notes.is_empty() {
        return;
    }
    let (title, words) = match &tab.live {
        Some(live) if live.revision.is_none() => ("Reading the schema…", ""),
        Some(_) => ("An empty schema", "New Table… creates its first table."),
        None => (
            "An empty model",
            "Press T and click to place a table, or paste CREATE TABLE statements or DBML.",
        ),
    };
    let p = crate::design::current(ui.ctx()).palette;
    let center = area.center() - egui::vec2(0.0, 40.0);
    ui.painter().text(
        center,
        egui::Align2::CENTER_BOTTOM,
        title,
        egui::FontId::new(
            16.0,
            crate::design::fonts::family(crate::design::fonts::UI_SEMIBOLD),
        ),
        p.text_primary,
    );
    ui.painter().text(
        center + egui::vec2(0.0, 10.0),
        egui::Align2::CENTER_TOP,
        words,
        egui::FontId::proportional(13.0),
        p.text_muted,
    );
}

fn status_line(tab: &ModelTab, ui: &mut egui::Ui, rect: egui::Rect) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.bg_panel);
    ui.painter().hline(
        rect.x_range(),
        rect.min.y + 0.5,
        Stroke::new(1.0, p.border_subtle),
    );
    let (tables, relations) = tab.model().summary();
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let left = format!(
        "{}   {}   {}",
        tab.model().dialect.label(),
        plural(tables, "table", "tables"),
        plural(relations, "relationship", "relationships"),
    );
    let font = egui::FontId::proportional(12.0);
    ui.painter().text(
        rect.left_center() + egui::vec2(space::S5, 0.0),
        egui::Align2::LEFT_CENTER,
        left,
        font.clone(),
        p.text_secondary,
    );
    let connected = tab
        .live
        .as_ref()
        .map(|live| format!("{} in {}", live.schema, live.source_name));
    let (state, tone) = match (connected, tab.dirty) {
        (Some(place), _) => (place, p.success),
        (None, true) => ("Unsaved changes".into(), p.warning),
        (None, false) => ("Saved".into(), p.text_muted),
    };
    ui.painter().text(
        rect.right_center() - egui::vec2(space::S5, 0.0),
        egui::Align2::RIGHT_CENTER,
        state,
        font,
        tone,
    );
}
