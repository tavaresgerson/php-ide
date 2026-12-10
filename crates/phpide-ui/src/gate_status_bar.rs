//! Gates of the status bar: a menu stays open while items come and go
//! before it (P-22), a toast leaves the status bar and the tool window bar
//! free to use (P-23), the Inspections item counts the active file's
//! problems (P-24) and the debug item listens for Xdebug (P-17).

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::design::components::{Toast, Tone};
use crate::ui_tests::{harness, project, step_until};
use crate::PhpIdeApp;

/// Waits until the widget `label` is on screen and stays put.
fn settle(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let (mut last, mut steady) = (None, 0);
    step_until(h, &format!("{label} to settle"), |h| {
        let rect = h.query_by_label(label).map(|node| node.rect());
        steady = if rect.is_some() && rect == last {
            steady + 1
        } else {
            0
        };
        last = rect;
        steady >= 3
    });
}

#[test]
fn gate_a_status_bar_menu_stays_open_while_items_come_and_go() {
    use phpide_core::{Diagnostic, Severity};
    let (_dir, root) = project();
    let app_php = root.join("src/App.php");
    let mut h = harness(&root, vec![app_php.clone()]);
    step_until(&mut h, "the index", |h| !h.state().files.indexing());
    settle(&mut h, "LF");

    for (item, entry) in [
        ("LF", "CRLF - Windows (\\r\\n)"),
        ("UTF-8", "Convert to Encoding"),
    ] {
        h.get_by_label(item).click();
        settle(&mut h, entry);
        // An item appears at the start of the status bar and goes away,
        // moving every item after it — as "Indexing…" does on a re-index.
        let revision = h.state().ws.active_buffer().unwrap().document.revision();
        let error = Diagnostic {
            path: app_php.clone(),
            line: 1,
            col: 1,
            message: "a problem".to_string(),
            severity: Severity::Error,
            source: "test".to_string(),
        };
        for diagnostics in [vec![error], Vec::new()] {
            let shown = !diagnostics.is_empty();
            h.state_mut()
                .ws
                .set_diagnostics(&app_php, revision, diagnostics);
            h.run_steps(3);
            assert_eq!(h.query_by_label("✗ 1").is_some(), shown);
            assert!(h.query_by_label(entry).is_some(), "the {item} menu closed");
        }
        h.key_press(eframe::egui::Key::Escape);
        h.run_steps(3);
    }
}

#[test]
fn gate_a_toast_leaves_the_status_bar_free() {
    let (_dir, root) = project();
    let mut h = harness(&root, vec![root.join("src/App.php")]);
    h.run_steps(3);
    let toast = Toast::new(Tone::Error, "Something failed")
        .body("A long explanation of what failed, long enough to wrap over two or three lines.");
    h.state_mut().toasts.push(toast);
    settle(&mut h, "Dismiss");

    // The toast ends above the tool window bar and the status bar.
    let toast_bottom = h
        .get_by_label(
            "A long explanation of what failed, long enough to wrap over two or three lines.",
        )
        .rect()
        .bottom();
    for item in ["Terminal", "UTF-8", "LF"] {
        let top = h.get_by_label(item).rect().top();
        assert!(
            toast_bottom < top,
            "the toast covers {item}: {toast_bottom} ≥ {top}"
        );
    }

    // The item at the right end of the status bar takes the click.
    h.get_by_label("UTF-8").click();
    settle(&mut h, "Convert to Encoding");
    assert!(
        h.query_by_label("Dismiss").is_some(),
        "the toast is still there"
    );
}

/// The Inspections item counts the active file's problems and opens
/// Problems on that file (UI-ED-006-03; P-24: it had no data since the
/// editor moved to `phpide-editor`).
#[test]
fn gate_the_inspections_item_counts_the_active_files_problems() {
    use phpide_core::{Diagnostic, Severity};
    let (_dir, root) = project();
    let app_php = root.join("src/App.php");
    let mut h = harness(&root, vec![app_php.clone()]);
    h.run_steps(3);
    let diagnostic = |path: &std::path::Path, line, severity| Diagnostic {
        path: path.to_path_buf(),
        line,
        col: 1,
        message: "a problem".to_string(),
        severity,
        source: "test".to_string(),
    };
    let ws = &mut h.state_mut().ws;
    let revision = ws.active_buffer().unwrap().document.revision();
    ws.set_diagnostics(
        &app_php,
        revision,
        vec![
            diagnostic(&app_php, 1, Severity::Error),
            diagnostic(&app_php, 2, Severity::Warning),
            diagnostic(&app_php, 2, Severity::Warning),
        ],
    );
    // Another file's problems stay out of the count.
    let lib = root.join("vendor/acme/Lib.php");
    ws.set_diagnostics(&lib, 0, vec![diagnostic(&lib, 1, Severity::Error)]);
    settle(&mut h, "✗ 1  ⚠ 2");

    h.get_by_label("✗ 1  ⚠ 2").click();
    step_until(&mut h, "Problems on this file", |h| {
        h.state()
            .tw
            .is_visible(crate::toolwindows::ToolWindow::Problems)
    });
    assert_eq!(h.state().problems_scope, 1, "scoped to the file");
}

/// The debug item starts and stops listening for Xdebug without a debug
/// run (P-17); before, a click changed nothing.
#[test]
fn gate_the_debug_item_listens_for_xdebug() {
    let (_dir, root) = project();
    let mut h = harness(&root, vec![root.join("src/App.php")]);
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    h.state_mut().rd.port = port;
    h.run_steps(3);

    let start = format!("Start listening for PHP debug connections (port {port})");
    settle(&mut h, &start);
    h.get_by_label(&start).click();
    h.run_steps(3);
    assert!(h.state().rd.listen_mode && h.state().rd.is_listening());
    assert_eq!(
        h.state().ws.message,
        format!("Listening for PHP debug connections on port {port}")
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "nothing on port {port}"
        );
        h.run_steps(1);
    }

    let stop = format!("Listening for PHP debug connections on port {port} — click to stop");
    h.get_by_label(&stop).click();
    h.run_steps(3);
    assert!(!h.state().rd.listen_mode && !h.state().rd.is_listening());
    assert!(h.query_by_label(&start).is_some());
}

/// New status bar menus go through `item_menu` (P-22).
#[test]
fn status_bar_menus_have_fixed_ids() {
    for (file, source) in [
        ("statusbar.rs", include_str!("statusbar.rs")),
        (
            "statusbar/encoding.rs",
            include_str!("statusbar/encoding.rs"),
        ),
    ] {
        let direct = source.matches("Popup::menu(").count();
        let allowed = usize::from(file == "statusbar.rs");
        assert_eq!(
            direct, allowed,
            "{file}: use item_menu for status bar menus"
        );
    }
}

/// Review images (`target/snapshots/status-bar-toast-*.png`): an error
/// toast over the editor with the encoding menu open below it, in the three
/// themes: `cargo test -p phpide-ui -- --ignored status_bar_screenshots`.
#[test]
#[ignore = "writes review images"]
fn status_bar_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let (_dir, root) = project();
    let mut h = harness(&root, vec![root.join("src/App.php")]);
    h.run_steps(3);
    let toast = Toast::new(Tone::Error, "App.php failed").body(
        "windows-1252 cannot store “😀” (line 4): convert the file to UTF-8 in the status bar",
    );
    h.state_mut().toasts.push(toast);
    settle(&mut h, "Dismiss");
    h.get_by_label("UTF-8").click();
    settle(&mut h, "Convert to Encoding");
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    for (theme, label) in [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ] {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, eframe::egui::vec2(1280.0, 800.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("status-bar-toast-{label}.png")));
    }
}
