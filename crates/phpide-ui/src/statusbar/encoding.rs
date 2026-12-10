//! The file encoding item of the status bar (step 31.5, P-20).
//!
//! It shows the encoding of the active file. Its menu offers the two things
//! PhpStorm offers: reopen the file in another encoding (the bytes on disk
//! stay, only how they are read changes) or convert it (the next save writes
//! it in the new encoding). Nothing changes encoding any other way.

use eframe::egui;
use phpide_core::encoding::Encoding;

use crate::design::components::{menu_radio_item, menu_submenu, StatusItem};
use crate::PhpIdeApp;

/// What the user picked in the menu.
#[derive(Clone, Copy)]
enum Pick {
    Reopen(Encoding),
    Convert(Encoding),
}

pub(super) fn encoding_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(buffer) = app.ws.active_buffer() else {
        return;
    };
    let (current, on_disk) = (buffer.encoding, buffer.path.is_some());
    let response = StatusItem::new(current.label())
        .tooltip("File Encoding")
        .show(ui);
    let mut pick = None;
    // A fixed id: items to the right come and go (save actions' progress),
    // which shifts this item's automatic id and would close the menu.
    let menu = egui::Popup::menu(&response).id(egui::Id::new("status-bar-encoding"));
    menu.show(|ui| {
        ui.set_min_width(200.0);
        menu_submenu(ui, None, "Reopen with Encoding", on_disk, |ui| {
            choices(ui, current, &mut pick, Pick::Reopen);
        });
        menu_submenu(ui, None, "Convert to Encoding", true, |ui| {
            choices(ui, current, &mut pick, Pick::Convert);
        });
    });
    if let Some(pick) = pick {
        app.ws.message = apply(app, pick);
    }
}

fn choices(
    ui: &mut egui::Ui,
    current: Encoding,
    pick: &mut Option<Pick>,
    make: fn(Encoding) -> Pick,
) {
    for encoding in Encoding::choices() {
        let label = encoding.description();
        if menu_radio_item(ui, &label, encoding.matches(current), true).clicked() {
            *pick = Some(make(encoding));
            ui.close();
        }
    }
}

/// Applies the pick to the active file; returns the status bar message.
fn apply(app: &mut PhpIdeApp, pick: Pick) -> String {
    let Some(buffer) = app.ws.active_buffer_mut() else {
        return String::new();
    };
    match pick {
        Pick::Reopen(encoding) => match buffer.reopen_with(encoding) {
            Ok(()) => format!("Reopened in {}", buffer.encoding.label()),
            Err(error) => format!("could not reopen the file: {error}"),
        },
        Pick::Convert(_) if buffer.readonly => {
            "the file is read-only (unlock it in the status bar)".to_string()
        }
        Pick::Convert(encoding) => match buffer.convert_to(encoding) {
            Ok(()) => format!(
                "Converted to {}: save the file to write it",
                encoding.label()
            ),
            Err(error) => format!("could not convert the file: {error}"),
        },
    }
}
