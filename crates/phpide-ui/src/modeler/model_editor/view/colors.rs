//! The canvas's colors, from the theme.

use eframe::egui::Color32;

use crate::design::Theme;

/// Colors of the canvas, from the theme.
#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) background: Color32,
    pub(crate) dot: Color32,
    pub(crate) card: Color32,
    pub(crate) header: Color32,
    pub(crate) border: Color32,
    pub(crate) text: Color32,
    pub(crate) muted: Color32,
    pub(crate) line: Color32,
    pub(crate) accent: Color32,
    pub(crate) primary_key: Color32,
    pub(crate) foreign_key: Color32,
}

impl Colors {
    pub(crate) fn of(theme: &Theme) -> Self {
        let p = theme.palette;
        Colors {
            background: p.bg_editor,
            dot: p.border_subtle,
            card: p.bg_elevated,
            header: p.bg_panel,
            border: p.border_strong,
            text: p.text_primary,
            muted: p.text_muted,
            line: p.text_secondary,
            accent: p.accent,
            primary_key: p.warning,
            foreign_key: p.info,
        }
    }

    /// The same colors as `#rrggbb`, for an SVG.
    pub(crate) fn svg(&self) -> phpide_schema::diagram::svg::SvgStyle {
        let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        phpide_schema::diagram::svg::SvgStyle {
            background: hex(self.background),
            card: hex(self.card),
            header: hex(self.header),
            border: hex(self.border),
            text: hex(self.text),
            muted: hex(self.muted),
            line: hex(self.line),
            primary_key: hex(self.primary_key),
            foreign_key: hex(self.foreign_key),
        }
    }
}
