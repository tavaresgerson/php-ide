//! Gate of step 32.3: opening and saving run off the UI thread. On a disk
//! that takes 5 s for every read and write, the frames go on while a file
//! opens and while it is saved: the status line says "Opening…", the tab
//! says "Saving…", what is typed meanwhile stays (and keeps the file
//! modified), and closing the IDE waits for the save to reach the disk.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use phpide_core::file_io::SlowFs;

use crate::ui_tests::{harness, project};
use crate::PhpIdeApp;

/// The delay of every read and write of the slow disk.
const DELAY: Duration = Duration::from_secs(5);

/// Steps until `done` holds; returns how long each frame took, sorted.
fn frames_until(
    h: &mut Harness<'static, PhpIdeApp>,
    what: &str,
    mut done: impl FnMut(&Harness<'static, PhpIdeApp>) -> bool,
) -> Vec<Duration> {
    let deadline = Instant::now() + DELAY * 4;
    let mut frames = Vec::new();
    loop {
        let started = Instant::now();
        h.step();
        frames.push(started.elapsed());
        if done(h) {
            frames.sort();
            return frames;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn longest(frames: &[Duration]) -> Duration {
    frames.last().copied().unwrap_or_default()
}

/// The frame time at percentile `p` (0 to 1) of sorted `frames`.
fn percentile(frames: &[Duration], p: f64) -> Duration {
    let at = ((frames.len().max(1) - 1) as f64 * p).round() as usize;
    frames.get(at).copied().unwrap_or_default()
}

/// The IDE on a project, on the slow disk, waiting as long as it does
/// outside the tests (a few milliseconds).
fn slow_ide() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    Harness<'static, PhpIdeApp>,
) {
    let (dir, root) = project();
    std::fs::write(root.join("src/Slow.php"), "<?php\n// slow\n").unwrap();
    let mut h = harness(&root, Vec::new());
    h.run_steps(3);
    h.state_mut().use_file_system(
        Arc::new(SlowFs { delay: DELAY }),
        Some(Duration::from_millis(4)),
    );
    (dir, root, h)
}

#[test]
fn gate_a_slow_disk_does_not_hold_the_frames() {
    let (_dir, root, mut h) = slow_ide();
    let slow = root.join("src/Slow.php");

    // Opening: the tab comes when the file has been read.
    let started = Instant::now();
    h.state_mut().open_file_tab(&slow, false);
    h.step();
    assert!(h.state().ws.is_opening(&slow));
    assert_eq!(h.state().ws.message, "Opening Slow.php…");
    let frames = frames_until(&mut h, "the slow file to open", |h| {
        h.state().ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(slow.as_path())
    });
    assert!(started.elapsed() >= DELAY, "the disk was not slow");
    assert!(
        longest(&frames) < DELAY / 4,
        "a frame waited for the disk while opening: {:?}",
        longest(&frames)
    );
    assert!(!h.state().ws.active_buffer().unwrap().preview);

    // Saving: the tab says so, and typing goes on meanwhile.
    h.state_mut()
        .ws
        .active_buffer_mut()
        .unwrap()
        .insert(6, "// saved\n");
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::Save, &ctx);
    h.step();
    assert!(h.state().ws.active_buffer().unwrap().is_saving());
    assert_eq!(h.state().ws.message, "Saving Slow.php…");
    assert!(
        h.query_all_by_label_contains("Slow.php · Saving…")
            .next()
            .is_some(),
        "the tab says Saving…"
    );
    h.state_mut()
        .ws
        .active_buffer_mut()
        .unwrap()
        .insert(0, "// typed while saving\n");
    let frames = frames_until(&mut h, "the save to end", |h| {
        !h.state().ws.active_buffer().unwrap().is_saving()
    });
    assert!(
        longest(&frames) < DELAY / 4,
        "a frame waited for the disk while saving: {:?}",
        longest(&frames)
    );
    assert_eq!(
        std::fs::read_to_string(&slow).unwrap(),
        "<?php\n// saved\n// slow\n"
    );
    assert_eq!(h.state().ws.message, "Saved");
    let buffer = h.state().ws.active_buffer().unwrap();
    assert!(buffer.dirty, "what was typed while saving is not saved yet");
    assert!(buffer
        .document
        .text()
        .starts_with("// typed while saving\n"));
    assert!(h.query_all_by_label_contains("Saving…").next().is_none());

    // Closing the IDE waits for the save still being written.
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::Save, &ctx);
    assert!(h.state().ws.active_buffer().unwrap().is_saving());
    h.state_mut().finish_file_writes();
    assert!(std::fs::read_to_string(&slow)
        .unwrap()
        .starts_with("// typed while saving\n"));
    assert!(!h.state().ws.active_buffer().unwrap().dirty);
}

/// What waits for a save — here a Git command, run after Save All — starts
/// when the slow write has ended, not before.
#[test]
fn gate_what_follows_a_save_waits_for_the_slow_write() {
    let (_dir, root, mut h) = slow_ide();
    let app = root.join("src/App.php");
    h.state_mut().use_file_system(
        Arc::new(SlowFs {
            delay: Duration::ZERO,
        }),
        None,
    );
    h.state_mut().open_file_tab(&app, false);
    h.state_mut().use_file_system(
        Arc::new(SlowFs {
            delay: Duration::from_millis(800),
        }),
        Some(Duration::from_millis(4)),
    );
    h.state_mut()
        .ws
        .active_buffer_mut()
        .unwrap()
        .insert(0, "// before the command\n");
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = ran.clone();
    let on_disk = app.clone();
    h.state_mut().save_all_then(move |_| {
        // The file is on disk when what follows runs.
        assert!(std::fs::read_to_string(&on_disk)
            .unwrap()
            .starts_with("// before the command\n"));
        seen.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    frames_until(&mut h, "what follows the save", |_| {
        ran.load(std::sync::atomic::Ordering::SeqCst)
    });
    assert!(!h.state().ws.active_buffer().unwrap().dirty);
}

/// Frame times on the slow disk, in release (`cargo test --release -p
/// phpide-ui file_io_frame_cost -- --ignored --nocapture`): while a file
/// opens and while it is saved, the frames keep within 16.6 ms (the 95th
/// percentile: a shared CI machine stops a process now and then) and none
/// waits for the disk.
#[test]
#[ignore = "measurement; run in release"]
fn file_io_frame_cost_on_a_slow_disk() {
    let (_dir, root, mut h) = slow_ide();
    let slow = root.join("src/Slow.php");
    // Warm up: the first frames lay out fonts and the tool windows.
    h.run_steps(30);
    h.state_mut().open_file_tab(&slow, false);
    let opening = frames_until(&mut h, "the slow file to open", |h| {
        !h.state().ws.is_opening(&slow)
    });
    h.run_steps(10);
    h.state_mut()
        .ws
        .active_buffer_mut()
        .unwrap()
        .insert(6, "// saved\n");
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::Save, &ctx);
    let saving = frames_until(&mut h, "the save to end", |h| {
        !h.state().ws.active_buffer().unwrap().is_saving()
    });
    for (what, frames) in [("opening", &opening), ("saving", &saving)] {
        let p95 = percentile(frames, 0.95);
        let worst = longest(frames);
        eprintln!(
            "MEASURE slow disk (5 s), {what}: {} frames, p95 {p95:?}, longest {worst:?}",
            frames.len()
        );
        assert!(p95 < Duration::from_micros(16_600), "{what}: p95 {p95:?}");
        assert!(worst < DELAY / 4, "{what}: a frame waited for the disk");
    }
}
