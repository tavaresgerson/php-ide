//! Files outside UTF-8 (step 31.5 of the stabilization plan, P-20): they
//! open in the encoding they were written in, save back in it, and change
//! encoding only when asked to.

use std::fs;
use std::path::{Path, PathBuf};

use phpide_core::encoding::Encoding;
use phpide_core::{Buffer, Workspace};

/// A fresh folder per test (the tests run in parallel).
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("phpide-enc-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn choice(label: &str) -> Encoding {
    Encoding::choices()
        .into_iter()
        .find(|e| e.label() == label)
        .unwrap()
}

fn shift_jis(text: &str) -> Vec<u8> {
    encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
}

fn append(buffer: &mut Buffer, text: &str) {
    let end = buffer.document.len_chars();
    buffer.insert(end, text);
}

fn legacy_file(dir: &Path) -> PathBuf {
    let path = dir.join("legacy.php");
    fs::write(&path, b"<?php\r\necho 'Ol\xe1';\r\n").unwrap();
    path
}

#[test]
fn a_latin1_file_opens_and_saves_in_latin1() {
    let dir = folder("latin1");
    let path = legacy_file(&dir);
    let mut buffer = Buffer::open(&path).unwrap();
    assert_eq!(buffer.document.text(), "<?php\r\necho 'Olá';\r\n");
    assert_eq!(buffer.encoding, Encoding::fallback());

    append(&mut buffer, "echo 'ação';\n");
    buffer.save().unwrap();
    assert!(!buffer.dirty);
    assert_eq!(
        fs::read(&path).unwrap(),
        b"<?php\r\necho 'Ol\xe1';\r\necho 'a\xe7\xe3o';\r\n"
    );
}

#[test]
fn a_character_the_encoding_cannot_store_fails_the_save_and_keeps_everything() {
    let dir = folder("unmappable");
    let path = legacy_file(&dir);
    let before = fs::read(&path).unwrap();
    let mut buffer = Buffer::open(&path).unwrap();
    append(&mut buffer, "echo '😀';\n");

    let error = buffer.try_save().unwrap_err();
    assert!(error.to_string().contains("cannot store"), "{error}");
    assert!(buffer.dirty);
    assert!(buffer.document.text().ends_with("echo '😀';\n"));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn converting_changes_the_bytes_only_on_the_next_save() {
    let dir = folder("convert");
    let path = legacy_file(&dir);
    let mut buffer = Buffer::open(&path).unwrap();

    buffer.convert_to(Encoding::utf8()).unwrap();
    assert!(buffer.dirty);
    assert_eq!(fs::read(&path).unwrap(), b"<?php\r\necho 'Ol\xe1';\r\n");
    buffer.save().unwrap();
    assert!(!buffer.dirty);
    assert_eq!(
        fs::read(&path).unwrap(),
        "<?php\r\necho 'Olá';\r\n".as_bytes()
    );

    // Back to windows-1252 is refused while the text has an emoji.
    append(&mut buffer, "'😀'");
    assert!(buffer.convert_to(Encoding::fallback()).is_err());
    assert_eq!(buffer.encoding, Encoding::utf8());
}

#[test]
fn undoing_after_a_conversion_leaves_the_file_modified() {
    let dir = folder("undo");
    let path = legacy_file(&dir);
    let mut buffer = Buffer::open(&path).unwrap();
    append(&mut buffer, "x");
    buffer.convert_to(choice("UTF-8 with BOM")).unwrap();
    buffer.undo().unwrap();
    assert!(buffer.dirty);
    buffer.save().unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        "\u{feff}<?php\r\necho 'Olá';\r\n".as_bytes()
    );
}

#[test]
fn reopening_reads_the_bytes_again_in_the_chosen_encoding() {
    let dir = folder("reopen");
    let path = dir.join("japanese.php");
    fs::write(&path, shift_jis("<?php echo '日本';\n")).unwrap();
    let mut buffer = Buffer::open(&path).unwrap();
    assert_eq!(buffer.encoding, Encoding::fallback());

    buffer.reopen_with(choice("Shift_JIS")).unwrap();
    assert_eq!(buffer.document.text(), "<?php echo '日本';\n");
    assert_eq!(buffer.encoding.label(), "Shift_JIS");
    assert!(!buffer.dirty && !buffer.can_undo());

    // Not valid UTF-8: refused, nothing changes.
    assert!(buffer.reopen_with(Encoding::utf8()).is_err());
    assert_eq!(buffer.encoding.label(), "Shift_JIS");

    // Changed on disk: still read as Shift_JIS.
    fs::write(&path, shift_jis("<?php echo '本';\n")).unwrap();
    assert!(buffer.reload_from_disk().unwrap());
    assert_eq!(buffer.document.text(), "<?php echo '本';\n");

    // With edits, reopening would lose them: refused.
    append(&mut buffer, "x");
    let error = buffer.reopen_with(Encoding::fallback()).unwrap_err();
    assert!(error.to_string().contains("save the file"), "{error}");
}

#[test]
fn a_binary_file_does_not_open_as_text() {
    let dir = folder("binary");
    let image = dir.join("logo.png");
    fs::write(&image, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\xff\xfe").unwrap();
    let mut ws = Workspace::open(dir.clone());
    let tabs = ws.buffers.len();
    ws.open_file(&image);
    assert_eq!(ws.buffers.len(), tabs);
    assert!(ws.message.contains("binary file"), "{}", ws.message);
}
