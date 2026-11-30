//! Collection and folder settings (Phase 20): what the requests under a
//! collection or a folder inherit — headers, auth, variables (before and
//! after the response), the pre-request and post-response scripts, the
//! tests — and the docs, edited in a dialog and written to
//! `opencollection.yml`/`collection.bru` or `folder.yml`/`folder.bru`.

use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_http::collection::{File, Format};
use phpide_http::model::{Defaults, Folder};
use phpide_http::ops;
use phpide_http::vars::Vars;

use super::request_view::{
    auth_editor, code_area, kv_table, label, script_help, var_table, AuthPlace, Language,
};
use crate::design::components::{Button, ButtonKind, Confirm, ConfirmKind, Dialog};
use crate::design::tokens::space;
use crate::PhpIdeApp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Headers,
    Auth,
    Vars,
    Script,
    Tests,
    Docs,
}

const SECTIONS: [(Section, &str); 6] = [
    (Section::Headers, "Headers"),
    (Section::Auth, "Auth"),
    (Section::Vars, "Vars"),
    (Section::Script, "Script"),
    (Section::Tests, "Tests"),
    (Section::Docs, "Docs"),
];

pub(crate) struct SettingsDialog {
    /// The collection's root or the folder.
    pub path: PathBuf,
    root: PathBuf,
    folder: bool,
    title: String,
    defaults: Defaults,
    original: Defaults,
    section: Section,
    /// Closed with changes not saved: asking whether to save them.
    confirm_close: bool,
    error: Option<String>,
}

/// The folder file's or the collection's own settings.
fn read(path: &Path, root: &Path, format: Format) -> Defaults {
    if path == root {
        phpide_http::prepare::read_collection_root(root, format).defaults
    } else {
        File::<Folder>::open(format, &path.join(format.folder_file()))
            .map(|f| f.value.defaults)
            .unwrap_or_default()
    }
}

/// Opens the settings of the collection or folder at `path`.
pub(crate) fn open(app: &mut PhpIdeApp, path: &Path) {
    let Some(c) = app.http.collection_of(path) else {
        return;
    };
    let folder = path != c.root;
    let name = if folder {
        c.entry(path).map(|e| e.name()).unwrap_or_default()
    } else {
        c.name.clone()
    };
    let defaults = read(path, &c.root, c.format);
    app.http.settings_dialog = Some(SettingsDialog {
        path: path.to_path_buf(),
        root: c.root.clone(),
        folder,
        title: if folder {
            format!("Folder Settings: {name}")
        } else {
            format!("Collection Settings: {name}")
        },
        original: defaults.clone(),
        defaults,
        section: Section::Headers,
        confirm_close: false,
        error: None,
    });
}

impl SettingsDialog {
    fn dirty(&self) -> bool {
        self.defaults != self.original
    }

    fn save(&mut self, app: &mut PhpIdeApp) -> Result<(), String> {
        let c = app
            .http
            .collection_of(&self.root)
            .cloned()
            .ok_or("The collection is gone")?;
        if self.folder {
            ops::set_folder_defaults(&c, &self.path, &self.defaults)?;
        } else {
            ops::set_collection_defaults(&c, &self.defaults)?;
        }
        self.original = self.defaults.clone();
        app.http.reload(&self.root);
        for tab in &mut app.http.tabs.tabs {
            tab.forget_context();
        }
        Ok(())
    }
}

/// Draws the dialog when it is open.
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.settings_dialog.take() else {
        return;
    };
    let mut close = false;
    let mut save = false;
    let mut actions = Vec::new();
    let tokens = Default::default();
    let vars = Vars::new();
    let id = egui::Id::new(("http-settings", &dialog.path)).value();
    let dirty = dialog.dirty();
    let response = Dialog::new("http-settings", dialog.title.clone())
        .width(860.0)
        .show(
            ctx,
            |ui| {
                ui.horizontal(|ui| {
                    for (section, text) in SECTIONS {
                        if ui
                            .selectable_label(dialog.section == section, text)
                            .clicked()
                        {
                            dialog.section = section;
                        }
                    }
                });
                ui.add_space(space::S3);
                let what = if dialog.folder {
                    "the requests of this folder"
                } else {
                    "every request of the collection"
                };
                egui::ScrollArea::vertical()
                    .id_salt(("http-settings-body", id))
                    .min_scrolled_height(420.0)
                    .max_height(420.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let d = &mut dialog.defaults;
                        match dialog.section {
                            Section::Headers => {
                                label(ui, &format!("Headers sent with {what}"));
                                kv_table(
                                    ui,
                                    (id, "settings-headers"),
                                    &mut d.headers,
                                    "header",
                                    false,
                                );
                            }
                            Section::Auth => {
                                label(ui, &format!("The auth of {what} set to Inherit"));
                                let place = AuthPlace {
                                    id,
                                    vars: &vars,
                                    root: None,
                                    tokens: &tokens,
                                    fetching: false,
                                    token_actions: false,
                                    inherit: dialog.folder,
                                };
                                auth_editor(ui, &mut d.auth, &place, &mut actions);
                            }
                            Section::Vars => {
                                label(ui, "Variables (before the request)");
                                var_table(ui, (id, "settings-vars"), &mut d.vars_req, "variable");
                                ui.add_space(space::S4);
                                label(ui, "Post-response variables (expressions on res)");
                                var_table(
                                    ui,
                                    (id, "settings-vars-res"),
                                    &mut d.vars_res,
                                    "post-response variable",
                                );
                            }
                            Section::Script => {
                                label(ui, &format!("Pre-request — before {what}"));
                                code_area(
                                    ui,
                                    &mut d.script_req,
                                    ("http-settings-req", id),
                                    "Pre-request script",
                                    8,
                                    Language::JavaScript,
                                    None,
                                );
                                ui.add_space(space::S4);
                                label(ui, &format!("Post-response — after {what}"));
                                code_area(
                                    ui,
                                    &mut d.script_res,
                                    ("http-settings-res", id),
                                    "Post-response script",
                                    8,
                                    Language::JavaScript,
                                    None,
                                );
                                script_help(ui);
                            }
                            Section::Tests => {
                                label(ui, &format!("Tests run after {what}"));
                                code_area(
                                    ui,
                                    &mut d.tests,
                                    ("http-settings-tests", id),
                                    "Tests",
                                    16,
                                    Language::JavaScript,
                                    None,
                                );
                                script_help(ui);
                            }
                            Section::Docs => {
                                label(ui, "Documentation (Markdown)");
                                code_area(
                                    ui,
                                    &mut d.docs,
                                    ("http-settings-docs", id),
                                    "Docs",
                                    16,
                                    Language::Markdown,
                                    None,
                                );
                            }
                        }
                    });
                if let Some(error) = &dialog.error {
                    let p = crate::design::current(ui.ctx()).palette;
                    ui.colored_label(p.error, error);
                }
            },
            |ui| {
                if Button::primary("Save").show(ui).clicked() {
                    save = true;
                }
                if Button::new("Cancel").show(ui).clicked() {
                    close = true;
                }
            },
        );
    // Closed by its X, Escape or a click outside with changes: ask.
    if response.dismissed {
        if dialog.dirty() {
            dialog.confirm_close = true;
        } else {
            return;
        }
    }
    if dialog.confirm_close {
        let shown = Confirm::new("http-settings-unsaved", "Unsaved Changes")
            .kind(ConfirmKind::Question)
            .icon(phpide_icons::IconId::Save)
            .message(format!("Save the changes to {}?", dialog.title))
            .button("Save", ButtonKind::Primary)
            .button("Cancel", ButtonKind::Secondary)
            .button_left("Don't Save", ButtonKind::Secondary)
            .show(ctx);
        match shown.chosen {
            Some(0) => save = true,
            Some(2) => return,
            _ => {}
        }
        if shown.chosen.is_some() || shown.dismissed {
            dialog.confirm_close = false;
        }
    }
    // Save saves and closes; Cancel closes without saving.
    if close {
        return;
    }
    if save {
        if dirty || dialog.dirty() {
            match dialog.save(app) {
                Ok(()) => app.http.status = "Settings saved".into(),
                Err(e) => {
                    dialog.error = Some(e);
                    app.http.settings_dialog = Some(dialog);
                    return;
                }
            }
        }
        return;
    }
    app.http.settings_dialog = Some(dialog);
}

#[cfg(test)]
mod tests {
    use super::*;
    use phpide_http::collection::create_collection;

    #[test]
    fn folder_and_collection_settings_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("api");
        let c = create_collection(&root, "API", Format::Bru).unwrap();
        let folder = ops::create_folder(&c, &root, "Users").unwrap();
        let c = phpide_http::collection::Collection::load(&root).unwrap();
        let defaults = Defaults {
            script_req: "bru.setVar('a', 1);".into(),
            ..Defaults::default()
        };
        ops::set_folder_defaults(&c, &folder, &defaults).unwrap();
        ops::set_collection_defaults(
            &c,
            &Defaults {
                tests: "test('x', () => {});".into(),
                ..Defaults::default()
            },
        )
        .unwrap();
        assert_eq!(
            read(&folder, &root, Format::Bru).script_req,
            "bru.setVar('a', 1);"
        );
        assert_eq!(
            read(&root, &root, Format::Bru).tests,
            "test('x', () => {});"
        );
    }
}
