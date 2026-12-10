//! Editor tabs (RF-TAB-01..19, 23).
//!
//! One row that scrolls sideways, with a list of every tab at the end
//! for the ones out of view. Preview tabs are italic and become permanent
//! on edit or double click; double click on a permanent tab maximizes the
//! editor. The context menu closes (this, others, all, unpinned), pins,
//! reopens closed tabs, copies the path, reveals the file and splits.

use std::collections::HashMap;
use std::path::Path;

use eframe::egui;
use phpide_icons::{file_icon, IconId};

use crate::design::components::{menu_item, menu_separator, IconButton, Tab};
use crate::editor_area::SplitAxis;
use crate::PhpIdeApp;

enum TabAction {
    Focus(usize),
    Close(usize),
    CloseOthers(usize),
    CloseAll { keep_pinned: bool },
    TogglePin(usize),
    Promote(usize),
    Maximize,
    Reopen,
    CopyPath(usize, bool),
    CopyUrl(usize),
    Reveal(usize),
    Split(usize, SplitAxis),
    DiffFocus(usize),
    DiffClose(usize),
    DataFocus(usize),
    DataClose(usize),
    HttpFocus(usize),
    HttpClose(usize),
    DiagramFocus(usize),
    DiagramClose(usize),
}

/// Tab labels: the file name, with the parent folder in front when two
/// open files share a name (RF-TAB-08).
pub fn tab_labels(buffers: &[phpide_core::Buffer]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for buffer in buffers {
        *counts.entry(buffer.name()).or_default() += 1;
    }
    buffers
        .iter()
        .map(|buffer| {
            let name = buffer.name();
            let parent = buffer
                .path
                .as_deref()
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .map(|p| p.to_string_lossy().into_owned());
            match parent {
                Some(parent) if counts.get(&name).copied().unwrap_or(0) > 1 => {
                    format!("{parent}/{name}")
                }
                _ => name,
            }
        })
        .collect()
}

pub fn tab_strip(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let palette = crate::design::current(ui.ctx()).palette;
    let mut actions = Vec::new();
    egui::Panel::top("tabs")
        .frame(egui::Frame::new().fill(palette.bg_canvas))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let list_width = crate::design::current(ui.ctx()).metrics.icon_button + 8.0;
                let labels = tab_labels(&app.ws.buffers);
                let order = display_order(app, &labels);
                let active = app.ws.active;
                let active_id = app.ws.active_buffer().map(|b| b.id);
                let memory_key = egui::Id::new("tab-strip-active");
                let last_active: Option<u64> = ui.data(|d| d.get_temp(memory_key));
                let reveal = last_active != active_id;
                ui.data_mut(|d| d.insert_temp(memory_key, active_id));
                if app.settings.tabs_multiple_rows {
                    // Several rows: every tab stays visible (RF-TAB-06).
                    ui.allocate_ui_with_layout(
                        egui::vec2((ui.available_width() - list_width).max(0.0), 0.0),
                        egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
                        |ui| {
                            for &i in &order {
                                tab(app, ui, i, &labels[i], false, &mut actions);
                            }
                            diff_tabs(app, ui, &mut actions);
                            data_tabs(app, ui, &mut actions);
                            http_tabs(app, ui, &mut actions);
                            diagram_tabs(app, ui, &mut actions);
                        },
                    );
                } else {
                    egui::ScrollArea::horizontal()
                        .id_salt("tab-scroll")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .max_width((ui.available_width() - list_width).max(0.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for &i in &order {
                                    tab(
                                        app,
                                        ui,
                                        i,
                                        &labels[i],
                                        i == active && reveal,
                                        &mut actions,
                                    );
                                }
                                diff_tabs(app, ui, &mut actions);
                                data_tabs(app, ui, &mut actions);
                                http_tabs(app, ui, &mut actions);
                                diagram_tabs(app, ui, &mut actions);
                            });
                        });
                }
                tab_list(app, ui, &labels, &mut actions);
            });
        });
    for action in actions {
        run(app, ui.ctx(), action);
    }
}

/// Order the tabs are shown in: as opened, or by name (pinned first when
/// pinned tabs go first) (RF-TAB-11).
pub(crate) fn display_order(app: &PhpIdeApp, labels: &[String]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..labels.len()).collect();
    if app.settings.tabs_alphabetical {
        let pinned_first = app.settings.tabs_pinned_left;
        order.sort_by_key(|&i| {
            (
                !(pinned_first && app.ws.buffers[i].pinned),
                labels[i].to_lowercase(),
            )
        });
    }
    order
}

/// Diff tabs after the file tabs.
fn diff_tabs(app: &PhpIdeApp, ui: &mut egui::Ui, actions: &mut Vec<TabAction>) {
    let palette = crate::design::current(ui.ctx()).palette;
    for (k, diff) in app.diffs.tabs.iter().enumerate() {
        let active = app.diffs.active == Some(k);
        let shown = Tab::new(&diff.title)
            .icon(IconId::Diff, palette.accent)
            .active(active)
            .show(ui);
        if active {
            shown.response.scroll_to_me(None);
        }
        if shown.close_clicked {
            actions.push(TabAction::DiffClose(k));
        } else if shown.response.clicked() {
            actions.push(TabAction::DiffFocus(k));
        }
    }
}

/// Table data tabs (Database tool window) after the diff tabs.
fn data_tabs(app: &PhpIdeApp, ui: &mut egui::Ui, actions: &mut Vec<TabAction>) {
    for action in crate::database::strip_tabs(app, ui) {
        actions.push(match action {
            crate::database::StripAction::Focus(k) => TabAction::DataFocus(k),
            crate::database::StripAction::Close(k) => TabAction::DataClose(k),
        });
    }
}

/// The modeler's diagrams and comparisons after the request tabs.
fn diagram_tabs(app: &PhpIdeApp, ui: &mut egui::Ui, actions: &mut Vec<TabAction>) {
    use crate::modeler::tabs::{strip_tabs, StripAction};
    let shown = crate::modeler::service::tab_shown(app);
    for action in strip_tabs(&app.db.modeler, shown, ui) {
        actions.push(match action {
            StripAction::Focus(k) => TabAction::DiagramFocus(k),
            StripAction::Close(k) => TabAction::DiagramClose(k),
        });
    }
}

/// Request tabs (HTTP Client) after the data tabs.
fn http_tabs(app: &PhpIdeApp, ui: &mut egui::Ui, actions: &mut Vec<TabAction>) {
    for action in crate::http_client::strip_tabs(app, ui) {
        actions.push(match action {
            crate::http_client::StripAction::Focus(k) => TabAction::HttpFocus(k),
            crate::http_client::StripAction::Close(k) => TabAction::HttpClose(k),
        });
    }
}

fn tab(
    app: &PhpIdeApp,
    ui: &mut egui::Ui,
    i: usize,
    label: &str,
    reveal: bool,
    actions: &mut Vec<TabAction>,
) {
    let palette = crate::design::current(ui.ctx()).palette;
    let buffer = &app.ws.buffers[i];
    let (icon, kind) = file_icon(&buffer.name());
    let vcs_color = buffer
        .path
        .as_deref()
        .and_then(|path| app.vcs_color(&palette, path));
    // A save on a slow disk: the tab says so until it is written.
    let saving = buffer.is_saving().then(|| format!("{label} · Saving…"));
    let shown = Tab::new(saving.as_deref().unwrap_or(label))
        .icon(icon, palette.file_color(kind))
        .label_color(vcs_color)
        .close_left(app.settings.tab_close_button == "Left")
        .closable(app.settings.tab_close_button != "None")
        .active(
            i == app.ws.active
                && app.diffs.active.is_none()
                && app.db.tabs.active.is_none()
                && app.http.tabs.active.is_none()
                && app.db.modeler.active.is_none(),
        )
        .modified(buffer.dirty)
        .preview(buffer.preview)
        .pinned(buffer.pinned)
        .show(ui);
    if reveal {
        shown.response.scroll_to_me(None);
    }
    let response = shown.response.on_hover_text(
        buffer
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Not saved yet".to_string()),
    );
    let alt = ui.input(|i| i.modifiers.alt);
    if shown.close_clicked {
        // Alt+click on the close button closes the other tabs (RF-TAB-14).
        actions.push(if alt {
            TabAction::CloseOthers(i)
        } else {
            TabAction::Close(i)
        });
    } else if response.double_clicked() {
        actions.push(if buffer.preview {
            TabAction::Promote(i)
        } else {
            TabAction::Maximize
        });
    } else if response.clicked() {
        actions.push(TabAction::Focus(i));
    }
    let pinned = buffer.pinned;
    let has_path = buffer.path.is_some();
    response.context_menu(|ui| {
        ui.set_min_width(260.0);
        let mut item = |ui: &mut egui::Ui,
                        icon: Option<IconId>,
                        label: &str,
                        shortcut: &str,
                        enabled: bool,
                        action| {
            if menu_item(ui, icon, label, shortcut, enabled).clicked() {
                actions.push(action);
                ui.close();
            }
        };
        item(
            ui,
            Some(IconId::Close),
            "Close",
            "Ctrl+F4",
            true,
            TabAction::Close(i),
        );
        item(
            ui,
            None,
            "Close Other Tabs",
            "",
            true,
            TabAction::CloseOthers(i),
        );
        item(
            ui,
            None,
            "Close All Tabs",
            "",
            true,
            TabAction::CloseAll { keep_pinned: false },
        );
        item(
            ui,
            None,
            "Close Unpinned Tabs",
            "",
            true,
            TabAction::CloseAll { keep_pinned: true },
        );
        menu_separator(ui);
        item(
            ui,
            Some(IconId::Pin),
            if pinned { "Unpin Tab" } else { "Pin Tab" },
            "",
            true,
            TabAction::TogglePin(i),
        );
        item(
            ui,
            Some(IconId::Undo),
            "Reopen Closed Tab",
            "Ctrl+Shift+T",
            !app.ws.closed_tabs.is_empty(),
            TabAction::Reopen,
        );
        menu_separator(ui);
        item(
            ui,
            Some(IconId::Copy),
            "Copy Path",
            "",
            has_path,
            TabAction::CopyPath(i, true),
        );
        item(
            ui,
            None,
            "Copy File Name",
            "",
            has_path,
            TabAction::CopyPath(i, false),
        );
        item(
            ui,
            None,
            "Copy Repository URL",
            "",
            has_path && app.git.remote().is_some(),
            TabAction::CopyUrl(i),
        );
        item(
            ui,
            Some(IconId::Locate),
            "Select in Project View",
            "Alt+F1",
            has_path,
            TabAction::Reveal(i),
        );
        menu_separator(ui);
        item(
            ui,
            Some(IconId::SplitRight),
            "Split Right",
            "",
            true,
            TabAction::Split(i, SplitAxis::Right),
        );
        item(
            ui,
            Some(IconId::SplitDown),
            "Split Down",
            "",
            true,
            TabAction::Split(i, SplitAxis::Down),
        );
    });
}

/// Every open tab, for the ones scrolled out of view (RF-TAB-06).
fn tab_list(app: &PhpIdeApp, ui: &mut egui::Ui, labels: &[String], actions: &mut Vec<TabAction>) {
    if app.ws.buffers.is_empty() {
        return;
    }
    let palette = crate::design::current(ui.ctx()).palette;
    ui.add_space(4.0);
    let button = IconButton::new(IconId::ChevronDown, "Show All Tabs").show(ui);
    egui::Popup::menu(&button).show(|ui| {
        ui.set_min_width(260.0);
        egui::ScrollArea::vertical()
            .max_height(420.0)
            .show(ui, |ui| {
                for (i, label) in labels.iter().enumerate() {
                    let buffer = &app.ws.buffers[i];
                    let (icon, kind) = file_icon(&buffer.name());
                    let text = if buffer.dirty {
                        format!("*{label}")
                    } else {
                        label.clone()
                    };
                    let row = crate::design::components::ListRow::new(text)
                        .icon(icon, palette.file_color(kind))
                        .selected(i == app.ws.active)
                        .show(ui);
                    if row.clicked() {
                        actions.push(TabAction::Focus(i));
                        ui.close();
                    }
                }
            });
    });
}

fn run(app: &mut PhpIdeApp, ctx: &egui::Context, action: TabAction) {
    match action {
        TabAction::Focus(i) => {
            if i < app.ws.buffers.len() {
                app.ws.active = i;
                app.diffs.active = None;
                app.db.tabs.active = None;
                app.http.tabs.active = None;
                app.db.modeler.active = None;
            }
        }
        TabAction::DiffFocus(k) => {
            let active = app.ws.active_buffer().map(|b| b.id);
            app.db.modeler.active = None;
            app.db.tabs.active = None;
            app.http.tabs.active = None;
            app.diffs.focus(k, active);
        }
        TabAction::DiffClose(k) => app.diffs.close(k),
        TabAction::DataFocus(k) => {
            let active = app.ws.active_buffer().map(|b| b.id);
            app.db.modeler.active = None;
            app.diffs.active = None;
            app.http.tabs.active = None;
            app.db.tabs.focus(k, active);
        }
        TabAction::DataClose(k) => app.db.tabs.request_close(k),
        TabAction::HttpFocus(k) => {
            app.db.modeler.active = None;
            crate::http_client::focus_tab(app, k);
        }
        TabAction::DiagramFocus(k) => {
            let active = app.ws.active_buffer().map(|b| b.id);
            app.diffs.active = None;
            app.db.tabs.active = None;
            app.http.tabs.active = None;
            app.db.modeler.focus(k, active);
        }
        TabAction::DiagramClose(k) => crate::modeler::model_editor::service::request_close(app, k),
        TabAction::HttpClose(k) => crate::http_client::close_tab(app, k),
        TabAction::Close(i) => app.request_close_tab(i),
        TabAction::CloseOthers(i) => app.request_close_others(i),
        TabAction::CloseAll { keep_pinned } => app.request_close_all(keep_pinned),
        TabAction::TogglePin(i) => {
            if let Some(buffer) = app.ws.buffers.get_mut(i) {
                buffer.pinned = !buffer.pinned;
                buffer.preview = false;
            }
            if app.settings.tabs_pinned_left {
                app.ws.keep_pinned_first();
            }
        }
        TabAction::Promote(i) => {
            if let Some(buffer) = app.ws.buffers.get_mut(i) {
                buffer.preview = false;
            }
            app.ws.active = i;
        }
        TabAction::Maximize => app.tw.toggle_hide_all(),
        TabAction::Reopen => {
            if !app.ws.reopen_closed_tab() {
                app.ws.message = "No closed tab to reopen".into();
            }
        }
        TabAction::CopyPath(i, full) => {
            if let Some(path) = app.ws.buffers.get(i).and_then(|b| b.path.clone()) {
                let text = if full {
                    path.display().to_string()
                } else {
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                };
                app.ws.message = format!("Copied {text}");
                ctx.copy_text(text);
            }
        }
        TabAction::CopyUrl(i) => {
            let url = app
                .ws
                .buffers
                .get(i)
                .and_then(|b| b.path.clone())
                .and_then(|p| app.git.remote().and_then(|r| r.file_url(&p, None)));
            if let Some(url) = url {
                app.ws.message = format!("Copied {url}");
                ctx.copy_text(url);
            }
        }
        TabAction::Reveal(i) => {
            app.ws.active = i;
            app.tw
                .set_visible(crate::toolwindows::ToolWindow::Project, true);
            crate::project_tree::follow_active_file(app, ctx, true);
        }
        TabAction::Split(i, axis) => {
            app.ws.active = i;
            app.editors.split(&app.ws, axis);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_names_show_their_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("a/index.php"), "").unwrap();
        std::fs::write(root.join("b/index.php"), "").unwrap();
        std::fs::write(root.join("c.php"), "").unwrap();
        let mut ws = phpide_core::Workspace::unscanned(root.to_path_buf());
        ws.open_file_ex(&root.join("a/index.php"), false);
        ws.open_file_ex(&root.join("b/index.php"), false);
        ws.open_file_ex(&root.join("c.php"), false);
        assert_eq!(
            tab_labels(&ws.buffers),
            vec!["a/index.php", "b/index.php", "c.php"]
        );
    }
}
