//! Gate of step 31.5 (P-20): a file outside UTF-8 opens, shows its encoding
//! in the status bar and saves back in it; a character the encoding cannot
//! store fails the save without touching the file; the status bar menu
//! converts the file or reopens it in another encoding.

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::commands::Command;
use crate::ui_tests::{harness, project, step_until};
use crate::PhpIdeApp;

fn run(h: &mut Harness<'static, PhpIdeApp>, command: Command) {
    let ctx = h.ctx.clone();
    h.state_mut().dispatch_command(command, &ctx);
    h.run_steps(2);
}

fn append(h: &mut Harness<'static, PhpIdeApp>, text: &str) {
    let buffer = h.state_mut().ws.active_buffer_mut().expect("a file");
    let end = buffer.document.len_chars();
    buffer.insert(end, text);
    h.run_steps(2);
}

/// Waits until the widget `label` is on screen and stays put (menus and
/// toasts move in their first frames, more so on a busy machine).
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

/// Status bar item `item` › submenu `submenu` › `choice`.
fn pick(h: &mut Harness<'static, PhpIdeApp>, item: &str, submenu: &str, choice: &str) {
    settle(h, item);
    h.get_by_label(item).click();
    settle(h, submenu);
    h.get_by_label(submenu).hover();
    settle(h, choice);
    h.get_by_label(choice).click();
    h.run_steps(3);
}

#[test]
fn gate_a_latin1_file_opens_saves_and_converts_from_the_status_bar() {
    let (_dir, root) = project();
    let legacy = root.join("src/Legacy.php");
    std::fs::write(&legacy, b"<?php\necho 'Ol\xe1';\n").unwrap();
    let mut h = harness(&root, vec![legacy.clone()]);
    step_until(&mut h, "the encoding in the status bar", |h| {
        h.query_by_label("windows-1252").is_some()
    });
    let text = h.state().ws.active_buffer().unwrap().document.text();
    assert_eq!(text, "<?php\necho 'Olá';\n");

    append(&mut h, "echo 'ação';\n");
    run(&mut h, Command::Save);
    assert_eq!(
        std::fs::read(&legacy).unwrap(),
        b"<?php\necho 'Ol\xe1';\necho 'a\xe7\xe3o';\n"
    );

    // windows-1252 has no emoji: the save fails, the file stays as it was.
    append(&mut h, "echo '😀';\n");
    run(&mut h, Command::Save);
    let message = h.state().ws.message.clone();
    assert!(message.contains("cannot store"), "{message}");
    assert!(h.state().ws.active_buffer().unwrap().dirty);
    assert_eq!(
        std::fs::read(&legacy).unwrap(),
        b"<?php\necho 'Ol\xe1';\necho 'a\xe7\xe3o';\n"
    );

    // Converted to UTF-8 from the status bar (once the error toast, which
    // covers it, is dismissed), the next save writes it.
    settle(&mut h, "Dismiss");
    h.get_by_label("Dismiss").click();
    step_until(&mut h, "the toast to go", |h| {
        h.query_by_label("Dismiss").is_none()
    });
    pick(&mut h, "windows-1252", "Convert to Encoding", "UTF-8");
    let message = h.state().ws.message.clone();
    let encoding = h.state().ws.active_buffer().unwrap().encoding;
    assert!(
        h.query_by_label("UTF-8").is_some(),
        "UTF-8 in the status bar: {encoding:?}, {message}"
    );
    run(&mut h, Command::Save);
    assert_eq!(
        std::fs::read_to_string(&legacy).unwrap(),
        "<?php\necho 'Olá';\necho 'ação';\necho '😀';\n"
    );
    assert!(!h.state().ws.active_buffer().unwrap().dirty);
}

#[test]
fn gate_a_file_reopens_in_the_encoding_the_user_picks() {
    let (_dir, root) = project();
    let japanese = root.join("src/Japanese.php");
    let shift_jis = phpide_core::encoding::Encoding::choices()
        .into_iter()
        .find(|encoding| encoding.label() == "Shift_JIS")
        .unwrap();
    let bytes = shift_jis.encode("<?php echo '日本';\n").unwrap();
    std::fs::write(&japanese, &bytes).unwrap();
    let mut h = harness(&root, vec![japanese.clone()]);
    step_until(&mut h, "the encoding in the status bar", |h| {
        h.query_by_label("windows-1252").is_some()
    });

    pick(
        &mut h,
        "windows-1252",
        "Reopen with Encoding",
        "Shift_JIS - Japanese",
    );
    let buffer = h.state().ws.active_buffer().unwrap();
    assert_eq!(buffer.document.text(), "<?php echo '日本';\n");
    assert!(!buffer.dirty);
    assert!(
        h.query_by_label("Shift_JIS").is_some(),
        "Shift_JIS in the status bar"
    );

    // Saved in Shift_JIS: the first line keeps its bytes.
    append(&mut h, "echo '本';\n");
    run(&mut h, Command::Save);
    let saved = shift_jis
        .encode("<?php echo '日本';\necho '本';\n")
        .unwrap();
    assert_eq!(std::fs::read(&japanese).unwrap(), saved);
    assert!(saved.starts_with(&bytes));
}

/// Review images (`target/snapshots/encoding-*.png`): the status bar menu
/// with the reopen submenu, in the three themes:
/// `cargo test -p phpide-ui -- --ignored encoding_screenshots`.
#[test]
#[ignore = "writes review images"]
fn encoding_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let (_dir, root) = project();
    let legacy = root.join("src/Legacy.php");
    std::fs::write(&legacy, b"<?php\necho 'Ol\xe1, a\xe7\xe3o';\n").unwrap();
    let mut h = harness(&root, vec![legacy]);
    step_until(&mut h, "the encoding in the status bar", |h| {
        h.query_by_label("windows-1252").is_some()
    });
    h.get_by_label("windows-1252").click();
    h.run_steps(3);
    h.get_by_label("Reopen with Encoding").hover();
    h.run_steps(3);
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
        image.write_png(&out.join(format!("encoding-menu-{label}.png")));
    }
}
