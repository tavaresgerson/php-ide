//! Gate of step 29.3 (decision D28): features that are new and less tested
//! carry a Beta badge — the SQL Server, Oracle and ClickHouse data sources
//! and the frontend language servers — and the others do not.

use eframe::egui;
use egui_kittest::kittest::Queryable;
use phpide_db::DriverKind;

use crate::ui_tests::{harness, project, step_until};

#[test]
fn gate_beta_drivers_carry_a_badge_in_the_data_source_dialog() {
    let (_dir, root) = project();
    let mut h = harness(&root, vec![]);
    h.run_steps(2);
    h.state_mut()
        .tw
        .set_visible(crate::toolwindows::ToolWindow::Database, true);
    h.state_mut().db.dialog = Some(crate::database::dialog_new_for_tests(
        DriverKind::PostgreSql,
    ));
    // The dialog settles its size and place in its first frames.
    h.run_steps(8);
    for driver in [
        DriverKind::PostgreSql,
        DriverKind::MySql,
        DriverKind::SqlServer,
        DriverKind::Oracle,
        DriverKind::ClickHouse,
        DriverKind::Sqlite,
        DriverKind::Redis,
        DriverKind::MongoDb,
    ] {
        let dialog = h.state_mut().db.dialog.as_mut().expect("the dialog");
        dialog.source.driver = driver;
        h.run_steps(3);
        let beta = crate::database::is_beta(driver);
        assert_eq!(
            h.query_by_label("Beta").is_some(),
            beta,
            "{driver:?}: Beta badge shown = {beta}"
        );
    }
}

#[test]
fn gate_frontend_servers_carry_a_badge_in_settings_and_the_status_bar() {
    let (_dir, root) = project();
    let script = root.join("app.ts");
    std::fs::write(&script, "export const answer = 42;\n").unwrap();
    let mut h = harness(&root, vec![script]);
    h.run_steps(2);
    // No server is needed to show the badge: turn them off.
    h.state_mut().settings.frontend_servers = false;
    h.state_mut().restart_frontend_servers();
    h.run_steps(3);

    // The status bar item of the active TypeScript file.
    h.get_by_label("Frontend servers off").click();
    step_until(&mut h, "the frontend servers menu", |h| {
        h.query_by_label("Frontend language servers").is_some()
    });
    assert!(h.query_by_label("Beta").is_some(), "Beta in the menu");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    // Settings › JavaScript and TypeScript.
    h.state_mut()
        .settings_dialog
        .open(crate::settings_dialog::SettingsPage::JavaScript);
    step_until(&mut h, "the settings page", |h| {
        h.query_by_label("Language servers").is_some()
    });
    assert!(h.query_by_label("Beta").is_some(), "Beta on the page");
}

/// Review images (`target/snapshots/beta-*.png`): the data source dialog
/// on SQL Server, the frontend servers menu and Settings › JavaScript and
/// TypeScript, in the three themes:
/// `cargo test -p phpide-ui -- --ignored beta_screenshots`.
#[test]
#[ignore = "writes review images"]
fn beta_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let (_dir, root) = project();
    let script = root.join("app.ts");
    std::fs::write(&script, "export const answer = 42;\n").unwrap();
    let mut h = harness(&root, vec![script]);
    h.run_steps(2);
    h.state_mut().settings.frontend_servers = false;
    h.state_mut().restart_frontend_servers();
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    let shoot = |h: &mut egui_kittest::Harness<'static, crate::PhpIdeApp>, name: &str| {
        for (theme, label) in [
            (ThemeId::Dark, "dark"),
            (ThemeId::Light, "light"),
            (ThemeId::HighContrast, "high-contrast"),
        ] {
            let ctx = h.ctx.clone();
            install(&ctx, Theme::new(theme, Density::Comfortable));
            h.run_steps(3);
            let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 8, |ui| {
                h.state_mut().frame_ui(ui)
            });
            image.write_png(&out.join(format!("beta-{name}-{label}.png")));
        }
    };

    h.state_mut()
        .tw
        .set_visible(crate::toolwindows::ToolWindow::Database, true);
    h.state_mut().db.dialog = Some(crate::database::dialog_new_for_tests(DriverKind::SqlServer));
    h.run_steps(8);
    shoot(&mut h, "data-source");
    h.state_mut().db.dialog = None;
    h.run_steps(3);

    h.get_by_label("Frontend servers off").click();
    step_until(&mut h, "the frontend servers menu", |h| {
        h.query_by_label("Frontend language servers").is_some()
    });
    shoot(&mut h, "status-bar");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    h.state_mut()
        .settings_dialog
        .open(crate::settings_dialog::SettingsPage::JavaScript);
    step_until(&mut h, "the settings page", |h| {
        h.query_by_label("Language servers").is_some()
    });
    shoot(&mut h, "settings");
}
