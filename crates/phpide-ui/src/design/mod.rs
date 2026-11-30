//! Design system of PHP IDE: tokens, themes, bundled fonts, components and
//! the component gallery (`phpide --gallery`).
//!
//! UI code takes colors and sizes from here: `design::current(ctx)` returns
//! the active [`Theme`] with its palette, syntax colors and density metrics.

// Part of the API is only used by the gallery until the shell is rebuilt
// with the components (Phase 4).
#[allow(dead_code, unused_imports)]
pub mod components;
pub mod fonts;
pub mod gallery;
pub mod theme;
// The complete token set of docs/DESIGN_TOKENS.md, used or not yet.
#[allow(dead_code)]
pub mod tokens;

#[cfg(test)]
pub(crate) mod snapshot;

pub use theme::{current, install, Theme, ThemeId};
pub use tokens::Density;

/// Ends a frame with the focused widget in the AccessKit tree. egui keeps
/// a focus asked for a widget it has not drawn yet (it may come next frame:
/// a panel that opens, a tree still loading) and reports it as focused, so
/// a screen reader's AccessKit got a tree whose focus is missing — and
/// panicked (in the tests too, now and then). Until the widget is drawn, a
/// bare node holds its place.
pub fn keep_focus_in_accesskit_tree(ctx: &eframe::egui::Context) {
    if let Some(id) = ctx.memory(|memory| memory.focused()) {
        // Adds a node only when the widget made none this frame.
        ctx.accesskit_node_builder(id, |_| ());
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Focus asked for a widget not drawn in the frame: AccessKit still
    /// gets a whole tree (egui_kittest checks it, as a screen reader does).
    #[test]
    fn a_focus_ahead_of_its_widget_keeps_the_accesskit_tree_whole() {
        use eframe::egui;
        let later = egui::Id::new("drawn-next-frame");
        let mut frame = 0;
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            frame += 1;
            ui.label("first");
            if frame == 2 {
                ui.memory_mut(|memory| memory.request_focus(later));
            }
            if frame >= 4 {
                let _ = ui.add(egui::TextEdit::singleline(&mut String::new()).id(later));
            }
            super::keep_focus_in_accesskit_tree(ui.ctx());
        });
        harness.run_steps(6);
    }

    /// Color literals are only allowed in `design/tokens.rs`, so every
    /// color comes from a theme (CI runs this test).
    #[test]
    fn no_color_literals_outside_tokens() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let forbidden = [
            "Color32::from_rgb",
            "Color32::from_rgba",
            "Color32::from_gray",
            "Color32::from_black_alpha",
            "Color32::from_white_alpha",
            "Color32::WHITE",
            "Color32::BLACK",
            "Color32::RED",
            "Color32::GREEN",
            "Color32::BLUE",
            "Color32::YELLOW",
            "Color32::GRAY",
            "Color32::DARK_GRAY",
            "Color32::LIGHT_GRAY",
            "Color32::LIGHT_GREEN",
            "Color32::LIGHT_RED",
            "Color32::LIGHT_BLUE",
            "Color32::LIGHT_YELLOW",
            "Color32::DARK_RED",
            "Color32::DARK_GREEN",
            "Color32::DARK_BLUE",
            "Color32::KHAKI",
            "Color32::GOLD",
            "Color32::BROWN",
            "Color32::ORANGE",
            "Rgba::from_rgb",
        ];
        let mut offenders = Vec::new();
        let mut stack = vec![src.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let relative = path
                    .strip_prefix(&src)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.extension().is_none_or(|e| e != "rs") || relative == "design/tokens.rs" {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                // Test modules may assert on literal colors.
                let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or("");
                for (number, line) in code.lines().enumerate() {
                    if line.trim_start().starts_with("//") {
                        continue;
                    }
                    if forbidden.iter().any(|f| line.contains(f)) {
                        offenders.push(format!("{relative}:{}: {}", number + 1, line.trim()));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "color literals outside design/tokens.rs:\n{}",
            offenders.join("\n")
        );
    }
}
