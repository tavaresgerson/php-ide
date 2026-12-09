//! Small controls of the model tab's panels: a text field that reports its
//! value when left, a multi-line field reported as it is typed, the color
//! swatches and section headings.

use eframe::egui::{self, Sense, Stroke};

use super::super::update::Action;
use crate::design::components::{paint_swatch, TextInput};
use crate::design::tokens::{self, source_colors, space};

/// The colors a table, area, note or line can take, as written in the
/// file: `None` and seven hues that read on dark and light backgrounds.
pub(crate) fn swatches() -> [(Option<String>, &'static str); 8] {
    let hex = |pair: (egui::Color32, egui::Color32)| Some(tokens::hex_color_string(pair.0));
    [
        (None, "No color"),
        (hex(source_colors::BLUE), "Blue"),
        (hex(source_colors::GREEN), "Green"),
        (hex(source_colors::YELLOW), "Yellow"),
        (hex(source_colors::ORANGE), "Orange"),
        (hex(source_colors::RED), "Red"),
        (hex(source_colors::VIOLET), "Violet"),
        (hex(source_colors::GRAY), "Gray"),
    ]
}

/// A row of color swatches; the color picked, if one was.
pub(crate) fn swatch_row(ui: &mut egui::Ui, current: Option<&str>) -> Option<Option<String>> {
    let p = crate::design::current(ui.ctx()).palette;
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S3;
        for (color, label) in swatches() {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), Sense::click());
            let fill = color.as_deref().and_then(tokens::parse_hex_color);
            let chosen = match (current, &color) {
                (None, None) => true,
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => false,
            };
            paint_swatch(ui.painter(), rect.shrink(3.0), fill, p.text_muted);
            if chosen {
                ui.painter()
                    .circle_stroke(rect.center(), 9.5, Stroke::new(1.5, p.accent));
            } else if response.hovered() {
                ui.painter()
                    .circle_stroke(rect.center(), 9.5, Stroke::new(1.0, p.border_strong));
            }
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, chosen, label)
            });
            if response.on_hover_text(label).clicked() {
                picked = Some(color.clone());
            }
        }
    });
    picked
}

/// A single-line field whose new value comes back when it is left (Tab,
/// Enter or a click elsewhere), so a rename is one step.
pub(crate) fn committed(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug + Copy,
    current: &str,
    label: &str,
    width: f32,
) -> Option<String> {
    let key = ui.id().with(("committed", salt));
    let editing = ui.data(|d| d.get_temp::<String>(key));
    let mut text = editing.clone().unwrap_or_else(|| current.to_string());
    let response = TextInput::new(&mut text)
        .id_salt(salt)
        .label(label)
        .width(width)
        .show(ui);
    if response.has_focus() {
        ui.data_mut(|d| d.insert_temp(key, text.clone()));
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ui.data_mut(|d| d.remove::<String>(key));
            response.surrender_focus();
        }
        return None;
    }
    if response.lost_focus() || editing.is_some() {
        ui.data_mut(|d| d.remove::<String>(key));
        if text != current {
            return Some(text);
        }
    }
    None
}

/// A multi-line field; each change comes back as it is typed, and
/// leaving it ends the undo step.
pub(crate) fn multiline(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    current: &str,
    hint: &str,
    actions: &mut Vec<Action>,
) -> Option<String> {
    let mut text = current.to_string();
    let response = ui.add(
        egui::TextEdit::multiline(&mut text)
            .id_salt(salt)
            .hint_text(hint)
            .desired_rows(3)
            .desired_width(f32::INFINITY),
    );
    if response.lost_focus() {
        actions.push(Action::EndTyping);
    }
    (text != current).then_some(text)
}

/// A section heading of a panel.
pub(crate) fn heading(ui: &mut egui::Ui, text: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.add_space(space::S5);
    ui.label(
        egui::RichText::new(text)
            .size(tokens::typography::LABEL)
            .color(p.text_muted)
            .strong(),
    );
    ui.add_space(space::S2);
}

/// A label in front of a field, all of the same width.
pub(crate) fn label(ui: &mut egui::Ui, text: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.add_sized(
        [72.0, 22.0],
        egui::Label::new(egui::RichText::new(text).color(p.text_secondary)),
    );
}
