//! Gate of step 30.1 (decision D30): Help › Report a Problem… and the crash
//! notice's button open a dialog with the issue text, which the user edits;
//! Open Issue on GitHub opens the filled-in form in the browser (recorded
//! here, not opened) and nothing else leaves the machine.

use eframe::egui;
use egui_kittest::kittest::Queryable;

use crate::report::service::OPENED;
use crate::ui_tests::{harness, project, step_until};

fn take_opened() -> Vec<String> {
    OPENED.with(|opened| std::mem::take(&mut *opened.borrow_mut()))
}

#[test]
fn gate_help_report_a_problem_opens_the_bug_form() {
    let (_dir, root) = project();
    let mut h = harness(&root, Vec::new());
    h.run_steps(2);
    take_opened();
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::ReportProblem, &ctx);
    step_until(&mut h, "the dialog", |h| {
        h.query_by_label("Report a Problem").is_some()
    });
    // The dialog settles its size and place in its first frames.
    h.run_steps(8);
    assert!(h.query_by_label("Details sent with it").is_some());
    let details = &h.state().recovery.report.as_ref().unwrap().details;
    assert!(details.contains(crate::VERSION), "{details}");

    h.get_by_label("Title").click();
    h.run_steps(2);
    h.get_by_label("Title").type_text("Completion is slow");
    h.run_steps(2);
    assert!(take_opened().is_empty(), "nothing opened before the click");
    h.get_by_label("Open Issue on GitHub").click();
    h.run_steps(3);

    let opened = take_opened();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(
        opened[0].contains("template=bug_report.yml"),
        "{}",
        opened[0]
    );
    assert!(
        opened[0].contains("title=Completion%20is%20slow"),
        "{}",
        opened[0]
    );
    assert!(h.state().recovery.report.is_none(), "the dialog closed");
}

#[test]
fn gate_the_crash_notice_reports_the_crash() {
    let (_dir, root) = project();
    let crashes = crate::app_recovery::state_dir().join("crashes-report-gate");
    let report = phpide_core::diag::write_crash_report(
        &crashes,
        "PHP IDE 1.0.0 crashed\n\nPanic: attempt to subtract with overflow\n",
    )
    .unwrap();
    let mut h = harness(&root, Vec::new());
    h.state_mut().recovery.crash_report = Some(report.clone());
    h.run_steps(3);
    take_opened();
    h.get_by_label("Report a Problem…").click();
    step_until(&mut h, "the dialog", |h| {
        h.query_by_label("Report a Problem").is_some()
    });
    // The dialog settles its size and place in its first frames.
    h.run_steps(8);
    assert!(!report.exists(), "the report was marked seen");
    let dialog = h.state().recovery.report.as_ref().unwrap();
    assert_eq!(dialog.kind, crate::report::Kind::Crash);
    assert_eq!(dialog.title, "Crash: attempt to subtract with overflow");
    assert!(dialog.details.contains("Panic: attempt to subtract"));

    h.get_by_label("Open Issue on GitHub").click();
    h.run_steps(3);
    let opened = take_opened();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(opened[0].contains("template=crash.yml"), "{}", opened[0]);

    // Escape closes the dialog without opening anything.
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::ReportProblem, &ctx);
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().recovery.report.is_none());
    assert!(take_opened().is_empty());
}

/// Review images (`target/snapshots/report-*.png`): the dialog for a bug
/// and for a crash, in the three themes:
/// `cargo test -p phpide-ui -- --ignored report_screenshots`.
#[test]
#[ignore = "writes review images"]
fn report_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let (_dir, root) = project();
    let mut h = harness(&root, Vec::new());
    h.run_steps(2);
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
            image.write_png(&out.join(format!("report-{name}-{label}.png")));
        }
    };
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::ReportProblem, &ctx);
    h.run_steps(4);
    shoot(&mut h, "bug");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    let crashes = crate::app_recovery::state_dir().join("crashes-report-shots");
    let report = phpide_core::diag::write_crash_report(
        &crashes,
        "PHP IDE 1.0.0 crashed\n\nPanic: attempt to subtract with overflow\n\
         At: crates/phpide-editor/src/view/widget.rs:812:17\n",
    )
    .unwrap();
    h.state_mut()
        .open_report(crate::report::Kind::Crash, Some(&report));
    h.run_steps(4);
    shoot(&mut h, "crash");
}
