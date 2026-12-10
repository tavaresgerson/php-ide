//! Toast notifications: short messages in the bottom-right corner that
//! expire on their own (errors stay until dismissed). A toast with actions
//! (buttons) stays until one is chosen or it is dismissed; [`Toasts::show`]
//! reports which.

use eframe::egui::{self, CornerRadius, Stroke};
use phpide_icons::IconId;

use super::{body_font, paint_icon, small_font, theme, IconButton, Tone};
use crate::design::tokens::{radius, space};

const LIFETIME_SECONDS: f64 = 6.0;
const WIDTH: f32 = 340.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub tone: Tone,
    pub title: String,
    pub body: Option<String>,
    /// Buttons under the text.
    pub actions: Vec<String>,
    /// Names the toast for whoever handles its actions.
    pub key: Option<String>,
    /// `ctx` time when it was shown; set by [`Toasts::push`].
    created: f64,
}

/// What the user did with a toast that has a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastEvent {
    /// The action at this index was chosen.
    Action(String, usize),
    /// Closed without choosing.
    Dismissed(String),
}

impl Toast {
    pub fn new(tone: Tone, title: impl Into<String>) -> Self {
        Toast {
            tone,
            title: title.into(),
            body: None,
            actions: Vec::new(),
            key: None,
            created: f64::NAN,
        }
    }

    /// A button under the text (the toast then stays until it is used).
    pub fn action(mut self, label: impl Into<String>) -> Self {
        self.actions.push(label.into());
        self
    }

    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    fn expires(&self) -> bool {
        self.tone != Tone::Error && self.actions.is_empty()
    }
}

/// Space under the toasts while there is no area to keep them in.
const DEFAULT_BOTTOM: f32 = 40.0;

#[derive(Debug, Default)]
pub struct Toasts {
    items: Vec<Toast>,
    /// The area the toasts stay in (see [`Toasts::keep_inside`]).
    area: Option<egui::Rect>,
}

impl Toasts {
    /// Keeps the toasts in the bottom-right corner of `area` — the editor's
    /// — so they never cover the status bar, the tool window bars or an
    /// open tool window: an error toast stays until closed, and it must not
    /// hide the item its message asks to use (P-23).
    pub fn keep_inside(&mut self, area: egui::Rect) {
        self.area = Some(area);
    }

    pub fn push(&mut self, mut toast: Toast) {
        toast.created = f64::NAN;
        self.items.push(toast);
        if self.items.len() > 4 {
            self.items.remove(0);
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Removes the toasts with this key.
    pub fn remove(&mut self, key: &str) {
        self.items.retain(|t| t.key.as_deref() != Some(key));
    }

    /// The toast with this key, if shown.
    pub fn get(&self, key: &str) -> Option<&Toast> {
        self.items.iter().find(|t| t.key.as_deref() == Some(key))
    }

    /// Draws the toasts; returns what was done to one with a key.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<ToastEvent> {
        if self.items.is_empty() {
            return None;
        }
        let now = ctx.input(|i| i.time);
        for toast in &mut self.items {
            if toast.created.is_nan() {
                toast.created = now;
            }
        }
        self.items
            .retain(|t| !t.expires() || now - t.created < LIFETIME_SECONDS);
        if self.items.iter().any(Toast::expires) {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let mut used = None;
        let corner = match self.area {
            Some(area) => area.right_bottom() - egui::vec2(space::S6, space::S4),
            None => ctx.content_rect().right_bottom() - egui::vec2(space::S6, DEFAULT_BOTTOM),
        };
        egui::Area::new(egui::Id::new("phpide-toasts"))
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(corner)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = space::S4;
                for (index, toast) in self.items.iter().enumerate() {
                    if let Some(choice) = toast_card_actions(ui, toast) {
                        used = Some((index, choice));
                    }
                }
            });
        let (index, choice) = used?;
        let toast = self.items.remove(index);
        let key = toast.key?;
        Some(match choice {
            Some(action) => ToastEvent::Action(key, action),
            None => ToastEvent::Dismissed(key),
        })
    }
}

/// Draws one toast; returns true when its close button was clicked.
pub fn toast_card(ui: &mut egui::Ui, toast: &Toast) -> bool {
    toast_card_actions(ui, toast) == Some(None)
}

/// Draws one toast: `Some(None)` when it was closed, `Some(Some(i))` when
/// its action `i` was chosen.
fn toast_card_actions(ui: &mut egui::Ui, toast: &Toast) -> Option<Option<usize>> {
    let theme = theme(ui);
    let p = theme.palette;
    let mut closed = false;
    let mut chosen = None;
    egui::Frame::new()
        .fill(p.bg_elevated)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(radius::CARD))
        .inner_margin(egui::Margin::same(space::S5 as i8))
        .shadow(ui.visuals().popup_shadow)
        .show(ui, |ui| {
            ui.set_width(WIDTH);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::S4;
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(16.0, 18.0), egui::Sense::hover());
                paint_icon(
                    ui.painter(),
                    egui::Rect::from_min_size(
                        rect.min + egui::vec2(0.0, 1.0),
                        egui::vec2(16.0, 16.0),
                    ),
                    toast.tone.icon(),
                    toast.tone.color(&p),
                );
                ui.vertical(|ui| {
                    ui.set_width(WIDTH - 16.0 - 2.0 * space::S4 - theme.metrics.icon_button);
                    ui.spacing_mut().item_spacing.y = space::S1;
                    ui.label(
                        egui::RichText::new(&toast.title)
                            .font(body_font())
                            .color(p.text_primary),
                    );
                    if let Some(body) = &toast.body {
                        ui.label(
                            egui::RichText::new(body)
                                .font(small_font())
                                .color(p.text_secondary),
                        );
                    }
                    if !toast.actions.is_empty() {
                        ui.add_space(space::S2);
                        ui.horizontal(|ui| {
                            for (index, label) in toast.actions.iter().enumerate() {
                                let button = if index == 0 {
                                    super::Button::primary(label)
                                } else {
                                    super::Button::new(label)
                                };
                                if button.show(ui).clicked() {
                                    chosen = Some(index);
                                }
                            }
                        });
                    }
                });
                if IconButton::new(IconId::Close, "Dismiss").show(ui).clicked() {
                    closed = true;
                }
            });
        });
    if let Some(index) = chosen {
        return Some(Some(index));
    }
    closed.then_some(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_expire_except_errors() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.push(Toast::new(Tone::Success, "Saved"));
        toasts.push(Toast::new(Tone::Error, "Build failed"));
        let mut input = egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        toasts.push(Toast::new(Tone::Info, "Moved").key("k").action("Update"));
        ctx.run_ui(input.clone(), |ui| {
            toasts.show(ui.ctx());
        })
        .drop_without_applying_deltas();
        assert_eq!(toasts.len(), 3);
        input.time = Some(LIFETIME_SECONDS + 1.0);
        ctx.run_ui(input, |ui| {
            toasts.show(ui.ctx());
        })
        .drop_without_applying_deltas();
        assert_eq!(toasts.len(), 2, "errors and toasts with actions stay");
        assert_eq!(toasts.items[0].tone, Tone::Error);
        assert!(toasts.get("k").is_some());
        toasts.remove("k");
        assert_eq!(toasts.len(), 1);
    }
}
