use std::sync::Arc;
use std::time::Instant;

use super::*;
use crate::file_io::SlowFs;
use crate::test_dir::TestDir;

/// A workspace on a disk `delay` late that waits 5 ms at most. The delays
/// stay far above that: a loaded machine can stall a test between asking
/// and waiting, and the answer would then come within the patience.
fn slow(dir: &TestDir, delay: u64) -> Workspace {
    let mut ws = Workspace::unscanned(dir.path().to_path_buf());
    ws.io.set_file_system(Arc::new(SlowFs {
        delay: Duration::from_millis(delay),
    }));
    ws.io.set_patience(Some(Duration::from_millis(5)));
    ws
}

/// Polls until `done` holds.
fn settle(ws: &mut Workspace, mut done: impl FnMut(&Workspace) -> bool) -> Vec<IoEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut events = Vec::new();
    while !done(ws) {
        assert!(Instant::now() < deadline, "the file operations never ended");
        std::thread::sleep(Duration::from_millis(5));
        events.extend(ws.poll_io());
    }
    events
}

#[test]
fn a_tab_opens_when_its_file_has_been_read_with_the_caret_asked() {
    let dir = TestDir::new("ws-io-open");
    let file = dir.file("a.php", "<?php\n// one\n// two\n");
    // The disk takes 2 s; the call returns long before (1 s leaves room
    // for a loaded machine).
    let mut ws = slow(&dir, 2000);
    let started = Instant::now();
    ws.open_file_at(&file, 2, 3);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(ws.buffers.is_empty() && ws.is_opening(&file));
    assert_eq!(ws.message, "Opening a.php…");
    // Asked again while it is read: still one tab, the latest caret.
    ws.open_file_at(&file, 1, 0);
    let events = settle(&mut ws, |ws| !ws.buffers.is_empty());
    assert!(matches!(&events[..], [IoEvent::Opened(p)] if *p == file));
    assert_eq!(ws.buffers.len(), 1);
    assert!(!ws.is_opening(&file));
    assert_eq!(ws.message, "");
    let buffer = ws.active_buffer_mut().unwrap();
    assert_eq!(buffer.document.text(), "<?php\n// one\n// two\n");
    assert_eq!(buffer.take_pending_cursor(), Some((1, 0)));
}

#[test]
fn a_file_that_cannot_be_read_says_so_and_opens_nothing() {
    let dir = TestDir::new("ws-io-missing");
    let mut ws = slow(&dir, 300);
    let missing = dir.path().join("missing.php");
    ws.open_file(&missing);
    let events = settle(&mut ws, |ws| !ws.is_opening(&missing));
    assert!(matches!(&events[..], [IoEvent::OpenFailed(p)] if *p == missing));
    assert!(ws.buffers.is_empty());
    assert!(ws.message.starts_with("could not open"), "{}", ws.message);
}

#[test]
fn a_save_on_a_slow_disk_ends_later_and_keeps_what_was_typed_meanwhile() {
    let dir = TestDir::new("ws-io-save");
    let file = dir.file("a.php", "<?php\n");
    let mut ws = slow(&dir, 2000);
    ws.io.set_patience(None);
    ws.open_file_ex(&file, false);
    ws.io.set_patience(Some(Duration::from_millis(5)));
    ws.buffers[0].insert(6, "// saved\n");

    let started = Instant::now();
    assert!(matches!(ws.start_save(0), SaveStart::Writing));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(ws.buffers[0].is_saving() && ws.buffers[0].dirty);
    // Typed while the save is written.
    ws.buffers[0].insert(15, "// typed\n");

    let events = settle(&mut ws, |ws| !ws.buffers[0].is_saving());
    match &events[..] {
        [IoEvent::Saved { path, result, .. }] => {
            assert_eq!(*path, file);
            assert!(result.is_ok());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "<?php\n// saved\n");
    assert!(
        ws.buffers[0].dirty,
        "what was typed meanwhile is not on disk"
    );
    // Undone back to the text saved: clean.
    ws.buffers[0].undo();
    assert!(!ws.buffers[0].dirty);
}

#[test]
fn a_failed_save_leaves_the_buffer_modified() {
    let dir = TestDir::new("ws-io-fail");
    let file = dir.file("a.php", "<?php\n");
    let mut ws = slow(&dir, 300);
    ws.io.set_patience(None);
    ws.open_file_ex(&file, false);
    ws.io.set_patience(Some(Duration::from_millis(5)));
    ws.buffers[0].insert(6, "// lost?\n");
    // The folder is gone by the time the write runs.
    std::fs::remove_dir_all(dir.path()).unwrap();
    assert!(matches!(ws.start_save(0), SaveStart::Writing));
    let events = settle(&mut ws, |ws| !ws.buffers[0].is_saving());
    match &events[..] {
        [IoEvent::Saved { result: Err(e), .. }] => {
            assert!(e.to_string().contains("save"), "{e}");
        }
        other => panic!("{other:?}"),
    }
    assert!(ws.buffers[0].dirty);
    assert!(ws.buffers[0].document.text().contains("// lost?"));
}

#[test]
fn a_reload_reaches_clean_buffers_only_and_not_one_edited_meanwhile() {
    let dir = TestDir::new("ws-io-reload");
    let clean = dir.file("clean.php", "<?php\n");
    let edited = dir.file("edited.php", "<?php\n");
    let mut ws = slow(&dir, 400);
    ws.io.set_patience(None);
    ws.open_file_ex(&clean, false);
    ws.open_file_ex(&edited, false);
    ws.io.set_patience(Some(Duration::from_millis(5)));
    std::fs::write(&clean, "<?php // outside\n").unwrap();
    std::fs::write(&edited, "<?php // outside\n").unwrap();

    let reloaded = ws.reload_clean_buffers(&[clean.clone(), edited.clone()]);
    assert!(reloaded.is_empty(), "the slow disk answers later");
    // The second buffer is edited before its reload ends.
    let index = ws
        .buffers
        .iter()
        .position(|b| b.path.as_deref() == Some(edited.as_path()))
        .unwrap();
    ws.buffers[index].insert(6, "// mine\n");
    let events = settle(&mut ws, |ws| !ws.io.busy());
    let paths: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            IoEvent::Reloaded(path) => Some(path.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(paths, std::slice::from_ref(&clean));
    let text = |path: &Path| {
        ws.buffers
            .iter()
            .find(|b| b.path.as_deref() == Some(path))
            .unwrap()
            .document
            .text()
    };
    assert_eq!(text(&clean), "<?php // outside\n");
    assert_eq!(text(&edited), "<?php\n// mine\n");
}

#[test]
fn closing_waits_for_the_saves_asked() {
    let dir = TestDir::new("ws-io-close");
    let file = dir.file("a.php", "<?php\n");
    let mut ws = slow(&dir, 400);
    ws.io.set_patience(None);
    ws.open_file_ex(&file, false);
    ws.io.set_patience(Some(Duration::ZERO));
    ws.buffers[0].insert(6, "// last\n");
    assert!(matches!(ws.start_save(0), SaveStart::Writing));
    let events = ws.wait_for_files(Duration::from_secs(10));
    assert!(matches!(
        &events[..],
        [IoEvent::Saved { result: Ok(()), .. }]
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "<?php\n// last\n");
    assert!(!ws.buffers[0].dirty);
}

#[test]
fn without_patience_opening_and_saving_end_before_the_call_returns() {
    let dir = TestDir::new("ws-io-sync");
    let file = dir.file("a.php", "<?php\n");
    let mut ws = Workspace::unscanned(dir.path().to_path_buf());
    ws.open_file(&file);
    assert_eq!(ws.buffers.len(), 1);
    ws.buffers[0].insert(6, "// x\n");
    assert!(matches!(ws.start_save(0), SaveStart::Done(Ok(()))));
    assert!(!ws.buffers[0].dirty && !ws.buffers[0].is_saving());
    assert!(ws.poll_io().is_empty());
}
