//! Badge: a short word in a tinted, rounded box next to a title, a field or
//! a menu header. "Beta" marks features that are new and less tested
//! (decision D28 of the stabilization plan).

use eframe::egui::{self, CornerRadius, Response, Sense, Stroke, StrokeKind};

use super::{galley, small_font, theme, tooltip, Tone};
use crate::design::tokens::radius;

/// Horizontal padding around the text, in points.
const PAD_X: f32 = 5.0;
/// Vertical padding around the text, in points.
const PAD_Y: f32 = 1.0;
/// How strongly the tone tints the badge background.
const FILL_ALPHA: f32 = 0.14;

/// What the Beta badge says when hovered.
pub const BETA_TOOLTIP: &str =
    "Beta: new and less tested. Report what goes wrong with Help › Report a Problem…";

/// A non-interactive label such as "Beta", announced to screen readers.
pub struct Badge {
    text: String,
    tone: Tone,
    tooltip: Option<String>,
}

impl Badge {
    pub fn new(text: impl Into<String>) -> Self {
        Badge {
            text: text.into(),
            tone: Tone::Info,
            tooltip: None,
        }
    }

    /// The badge of features that are new and less tested.
    pub fn beta() -> Self {
        Badge::new("Beta").tooltip(BETA_TOOLTIP)
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn show(self, ui: &mut egui::Ui) -> Response {
        let palette = theme(ui).palette;
        let color = self.tone.color(&palette);
        let text = galley(ui, self.text.clone(), small_font(), color);
        let size = text.size() + egui::vec2(2.0 * PAD_X, 2.0 * PAD_Y);
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &self.text));
        if ui.is_rect_visible(rect) {
            let corner = CornerRadius::same(radius::CONTROL);
            let painter = ui.painter();
            painter.rect_filled(rect, corner, color.gamma_multiply(FILL_ALPHA));
            painter.rect_stroke(rect, corner, Stroke::new(1.0, color), StrokeKind::Inside);
            let origin = rect.center() - text.size() / 2.0;
            painter.galley(origin, text, color);
        }
        match self.tooltip {
            Some(tip) => tooltip(response, &tip, None),
            None => response,
        }
    }
}
