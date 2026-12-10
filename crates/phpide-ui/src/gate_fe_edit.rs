//! Frontend editing gates: imports updated when files move, in the IDE or
//! outside it, without blocking the window (L-44), and the names of a tag
//! and its closing tag edited together (L-45).
//!
//! The hermetic gates use the fake language server ([`crate::fe_fake`]):
//! it computes import updates from the files it knows (after a delay) and
//! links tag names. The real-server gates run typescript-language-server
//! (the TypeScript 5 of `third_party`, and the TypeScript 6 of
//! `PHPIDE_TEST_FRONTEND_TOOLS` when it is set), TypeScript 7's own server
//! and vscode-html-language-server; without them they skip and say so
//! (and fail under `PHPIDE_REQUIRE_FRONTEND`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::kittest::Queryable;

use crate::commands::Command;
use crate::fe_fake::Fake;
use crate::fe_moves::TOAST_KEY;
use crate::fe_servers::{FeKind, FeServers};
use crate::gate_fe::{have, skip, third_party};
use crate::ui_tests::step_until;

type Log = Arc<Mutex<Vec<String>>>;

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    write_files(&root, files);
    (dir, root)
}

/// One frame's worth of polling, the file watcher included.
fn pump(app: &mut crate::PhpIdeApp, ctx: &egui::Context) {
    app.poll_watcher(ctx);
    crate::gate_fe::pump_app(app);
}

fn wait(
    label: &str,
    timeout: Duration,
    app: &mut crate::PhpIdeApp,
    mut ready: impl FnMut(&mut crate::PhpIdeApp) -> bool,
) {
    let ctx = egui::Context::default();
    let started = Instant::now();
    while started.elapsed() < timeout {
        pump(app, &ctx);
        if ready(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "timeout waiting for {label} (message: {}; preparing {}, asking {}, offered {}, \
         pairing {}, known {})",
        app.ws.message,
        app.moves.preparing.len(),
        app.moves.jobs.len(),
        app.moves.pending.is_some(),
        app.moves.busy(),
        app.moves.detector.known_len(),
    );
}

/// Pumps for a while (nothing is expected to happen).
fn idle(app: &mut crate::PhpIdeApp, time: Duration) {
    let ctx = egui::Context::default();
    let started = Instant::now();
    while started.elapsed() < time {
        pump(app, &ctx);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The text of a file: its buffer when open, else the disk.
fn current(app: &crate::PhpIdeApp, path: &Path) -> String {
    app.ws
        .buffers
        .iter()
        .find(|b| b.path.as_deref() == Some(path))
        .map(|b| b.document.text())
        .unwrap_or_else(|| std::fs::read_to_string(path).unwrap_or_default())
}

fn disk(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn logged(log: &Log, prefix: &str, suffix: &str) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with(prefix) && l.ends_with(suffix))
        .count()
}

/// Waits until the fake server has logged `n` such messages.
fn wait_log(log: &Log, prefix: &str, suffix: &str, n: usize) {
    let started = Instant::now();
    while logged(log, prefix, suffix) < n {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{prefix}…{suffix} ×{n}: {:?}",
            log.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn ts_fake(log: &Log, delay: Duration) -> Fake {
    Fake {
        will_rename: Some(delay),
        linked: Some(Some(phpide_editor::linked::JSX_TAG_PATTERN)),
        log: Some(log.clone()),
        ..Default::default()
    }
}

/// The project open with no PHP server and the given fake frontend
/// servers.
fn open_fake(root: &Path, files: Vec<PathBuf>, fakes: Vec<(FeKind, Fake)>) -> crate::PhpIdeApp {
    let mut app = crate::PhpIdeApp::new(root.to_path_buf(), false, files);
    if let Some(lsp) = app.lsp.take() {
        lsp.stop();
    }
    app.lsp_init = None;
    replace_servers(&mut app, root, fakes);
    app
}

fn replace_servers(app: &mut crate::PhpIdeApp, root: &Path, fakes: Vec<(FeKind, Fake)>) {
    app.fe.stop_all();
    app.fe = FeServers::empty();
    for (kind, fake) in fakes {
        let (client, init) = crate::fe_fake::start(root, fake);
        app.fe.add_client(kind, client, init);
    }
    wait("the fake servers", Duration::from_secs(10), app, |app| {
        app.fe.iter().all(|s| s.running())
    });
}

/// What an IDE move does: the file moves, the tabs and servers follow,
/// the imports are asked in the background.
fn move_in_ide(app: &mut crate::PhpIdeApp, from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::rename(from, to).unwrap();
    app.on_path_moved(from, to);
    app.update_imports_after_move(vec![(from.to_path_buf(), to.to_path_buf())]);
}

/// A move outside the IDE (`mv` in a terminal).
fn move_outside(from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::rename(from, to).unwrap();
}

const MAIN: &str = "import { soma } from './math';\nconsole.log(soma);\n";
const OTHER: &str = "import { soma } from '../math';\nexport const x = soma;\n";

fn moving_project() -> (tempfile::TempDir, PathBuf) {
    project(&[
        ("package.json", r#"{"name":"p"}"#),
        ("src/math.ts", "export const soma = 1;\n"),
        ("src/main.ts", MAIN),
        ("src/util/other.ts", OTHER),
    ])
}

// ---------------------------------------------------------------------------
// L-44: moves in the IDE
// ---------------------------------------------------------------------------

/// Rename and Cut/Paste in the Project tool window: the file moves at once,
/// the frame does not wait for the server (it takes 3 s here; the IDE used
/// to wait up to 2 s), the status bar shows the update with Cancel, the
/// imports change when the answer comes, and one undo reverts them all.
#[test]
fn gate_moves_in_the_project_view_update_imports_without_waiting() {
    let (_dir, root) = moving_project();
    let (main, math, other) = (
        root.join("src/main.ts"),
        root.join("src/math.ts"),
        root.join("src/util/other.ts"),
    );
    let log: Log = Default::default();
    let mut h = crate::ui_tests::harness(&root, vec![main.clone()]);
    {
        let app = h.state_mut();
        app.fe.stop_all();
        app.fe = FeServers::empty();
        let (client, init) = crate::fe_fake::start(&root, ts_fake(&log, Duration::from_secs(3)));
        app.fe.add_client(FeKind::TypeScript, client, init);
    }
    step_until(&mut h, "the fake server", |h| {
        h.state().fe.iter().all(|s| s.running())
    });

    // Rename File: math.ts → calc.ts.
    h.state_mut().tree.dialog = Some(crate::project_tree::TreeDialog::Rename {
        path: math.clone(),
        name: "calc.ts".into(),
        error: None,
    });
    h.run_steps(2);
    let calc = root.join("src/calc.ts");
    let started = Instant::now();
    h.get_by_label("Rename").click();
    h.step();
    let frame = started.elapsed();
    assert!(calc.is_file() && !math.exists(), "the file moved at once");
    assert!(
        frame < Duration::from_millis(2000),
        "the frame waited for the server: {frame:?}"
    );
    assert!(h.state().moves.updating(), "asked in the background");
    assert!(current(h.state(), &main).contains("'./math'"), "not yet");
    h.run_steps(2);
    assert!(
        h.query_by_label_contains("Updating imports").is_some(),
        "progress in the status bar"
    );
    step_until(&mut h, "the imports of the rename", |h| {
        current(h.state(), &main).contains("'./calc'")
    });
    assert!(disk(&other).contains("'../calc'"), "{}", disk(&other));
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert!(h
        .state()
        .ws
        .message
        .contains("Updated 2 references in 2 files"));
    // The old file was open for the server at its old path, then closed.
    wait_log(&log, "textDocument/didOpen", "/src/math.ts", 1);
    wait_log(&log, "textDocument/didClose", "/src/math.ts", 1);
    // One undo reverts both files.
    let ctx = h.ctx.clone();
    h.state_mut().dispatch_command(Command::UndoRefactor, &ctx);
    assert!(current(h.state(), &main).contains("'./math'"));
    assert!(disk(&other).contains("'../math'"));

    // Imports back to './math' for the next step: redo the rename's edits
    // by asking again (the file is still calc.ts).
    h.state_mut()
        .update_imports_after_move(vec![(math.clone(), calc.clone())]);
    step_until(&mut h, "the imports again", |h| {
        current(h.state(), &main).contains("'./calc'") && !h.state().moves.updating()
    });

    // Cut calc.ts and paste it into util/.
    step_until(&mut h, "the tree rows", |h| {
        h.query_by_label("calc.ts").is_some() && h.query_by_label("util").is_some()
    });
    h.get_by_label("calc.ts").click();
    h.run_steps(2);
    h.ctx
        .memory_mut(|m| m.request_focus(crate::project_tree::tree_id()));
    h.run_steps(1);
    h.event(egui::Event::Cut);
    h.run_steps(2);
    h.get_by_label("util").click();
    h.run_steps(2);
    h.ctx
        .memory_mut(|m| m.request_focus(crate::project_tree::tree_id()));
    h.run_steps(1);
    let started = Instant::now();
    h.event(egui::Event::Paste(String::new()));
    h.step();
    assert!(started.elapsed() < Duration::from_millis(2000));
    let moved = root.join("src/util/calc.ts");
    assert!(moved.is_file(), "pasted at once");
    step_until(&mut h, "the imports of the paste", |h| {
        current(h.state(), &main).contains("'./util/calc'")
    });
    assert!(disk(&other).contains("'./calc'"), "{}", disk(&other));
}

/// Cancel in the status bar, the timeout, and edits computed for a text
/// typed on meanwhile (asked again, never applied stale).
#[test]
fn gate_import_updates_cancel_time_out_and_follow_typing() {
    let (_dir, root) = moving_project();
    let (main, math) = (root.join("src/main.ts"), root.join("src/math.ts"));
    let log: Log = Default::default();
    let mut app = open_fake(
        &root,
        vec![main.clone()],
        vec![(FeKind::TypeScript, ts_fake(&log, Duration::from_secs(4)))],
    );

    // Cancel: the request is cancelled, the old file closed, nothing edited.
    let lib = root.join("src/lib/math.ts");
    move_in_ide(&mut app, &math, &lib);
    assert!(app.moves.updating());
    wait("the request", Duration::from_secs(10), &mut app, |app| {
        !app.moves.jobs.is_empty()
    });
    app.cancel_import_updates();
    assert!(!app.moves.updating());
    assert!(app.ws.message.contains("cancelled"), "{}", app.ws.message);
    wait_log(&log, "$/cancelRequest", "", 1);
    wait_log(&log, "textDocument/didClose", "/src/math.ts", 1);
    idle(&mut app, Duration::from_millis(300));
    assert_eq!(current(&app, &main), MAIN);

    // The timeout (Settings): the files moved, the imports did not.
    app.settings.js_imports_timeout_secs = 1;
    let m2 = root.join("src/m2.ts");
    let started = Instant::now();
    move_in_ide(&mut app, &lib, &m2);
    wait("the timeout", Duration::from_secs(10), &mut app, |app| {
        app.ws.message.contains("no answer in 1 s")
    });
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(current(&app, &main), MAIN);
    wait_log(&log, "$/cancelRequest", "", 2);

    // Typing in main.ts while the server computes: asked again, and the
    // edits apply to the text as it is.
    app.settings.js_imports_timeout_secs = 15;
    let log: Log = Default::default();
    replace_servers(
        &mut app,
        &root,
        vec![(
            FeKind::TypeScript,
            ts_fake(&log, Duration::from_millis(600)),
        )],
    );
    // Imports pointing to m2 first (the timed-out update did nothing).
    app.update_imports_after_move(vec![(math.clone(), m2.clone())]);
    wait("imports to m2", Duration::from_secs(10), &mut app, |app| {
        current(app, &main).contains("'./m2'") && !app.moves.updating()
    });
    let asked = logged(&log, "workspace/willRenameFiles", "");
    let calc = root.join("src/lib/calc.ts");
    move_in_ide(&mut app, &m2, &calc);
    wait("the request", Duration::from_secs(10), &mut app, |app| {
        !app.moves.jobs.is_empty()
    });
    {
        let buffer = app
            .ws
            .buffers
            .iter_mut()
            .find(|b| b.path.as_deref() == Some(main.as_path()))
            .unwrap();
        let end = buffer.document.len_chars();
        buffer.insert(end, "// typed\n");
    }
    wait(
        "the imports after typing",
        Duration::from_secs(10),
        &mut app,
        |app| current(app, &main).contains("'./lib/calc'"),
    );
    assert!(current(&app, &main).ends_with("// typed\n"));
    assert_eq!(
        logged(&log, "workspace/willRenameFiles", "") - asked,
        2,
        "asked again for the new text"
    );
}

// ---------------------------------------------------------------------------
// L-44: moves outside the IDE
// ---------------------------------------------------------------------------

/// `mv` in a terminal: the watcher sees the move, the server is asked, and
/// the update is offered — nothing changes until the user says so. Ignore
/// leaves the imports; an answer for a text changed since is asked again.
#[test]
fn gate_moves_outside_the_ide_are_offered() {
    let (_dir, root) = moving_project();
    let (main, math, other) = (
        root.join("src/main.ts"),
        root.join("src/math.ts"),
        root.join("src/util/other.ts"),
    );
    let log: Log = Default::default();
    let mut app = open_fake(
        &root,
        vec![main.clone()],
        vec![(
            FeKind::TypeScript,
            ts_fake(&log, Duration::from_millis(200)),
        )],
    );
    assert_eq!(app.settings.js_imports_on_outside_move, "ask");
    wait("the scan", Duration::from_secs(10), &mut app, |app| {
        app.moves.detector.known_len() >= 3
    });

    // Offered, then applied.
    let lib = root.join("src/lib/math.ts");
    move_outside(&math, &lib);
    wait("the offer", Duration::from_secs(15), &mut app, |app| {
        app.moves.pending.is_some()
    });
    let question = app.moves.pending.as_ref().unwrap().question();
    assert_eq!(
        question,
        "1 item moved outside the IDE — update 2 references in 2 files?"
    );
    let toast = app.toasts.get(TOAST_KEY).expect("the notification");
    assert_eq!(toast.actions, ["Update Imports", "Ignore"]);
    assert_eq!(current(&app, &main), MAIN, "nothing edited silently");
    assert_eq!(disk(&other), OTHER);
    app.answer_moved_outside(true);
    assert!(current(&app, &main).contains("'./lib/math'"));
    assert!(disk(&other).contains("'../lib/math'"));
    assert!(app.toasts.get(TOAST_KEY).is_none());

    // Ignored.
    let m2 = root.join("src/m2.ts");
    move_outside(&lib, &m2);
    wait(
        "the second offer",
        Duration::from_secs(15),
        &mut app,
        |app| app.moves.pending.is_some(),
    );
    app.answer_moved_outside(false);
    assert!(app.moves.pending.is_none());
    assert!(
        current(&app, &main).contains("'./lib/math'"),
        "left as it was"
    );
    // Back where the imports point: nothing to update, nothing offered.
    move_outside(&m2, &lib);
    idle(&mut app, Duration::from_millis(1500));
    assert!(app.moves.pending.is_none() && !app.moves.updating());

    // The importer changed before the answer: asked again, then applied
    // to the text as it is.
    let calc = root.join("src/calc.ts");
    move_outside(&lib, &calc);
    wait(
        "the third offer",
        Duration::from_secs(15),
        &mut app,
        |app| app.moves.pending.is_some(),
    );
    {
        let buffer = app
            .ws
            .buffers
            .iter_mut()
            .find(|b| b.path.as_deref() == Some(main.as_path()))
            .unwrap();
        buffer.insert(0, "// typed\n");
    }
    let asked = logged(&log, "workspace/willRenameFiles", "");
    app.answer_moved_outside(true);
    wait("the new answer", Duration::from_secs(10), &mut app, |app| {
        current(app, &main).contains("'./calc'")
    });
    assert_eq!(logged(&log, "workspace/willRenameFiles", ""), asked + 1);
    assert!(current(&app, &main).starts_with("// typed\nimport { soma } from './calc';"));
    assert!(disk(&other).contains("'../calc'"));
}

/// Settings › JavaScript and TypeScript › files moved outside the IDE:
/// "Update imports" applies at once (a file, a folder, a move by copy and
/// delete, `git mv`), "Leave imports" does nothing.
#[test]
fn gate_moves_outside_the_ide_follow_the_setting() {
    let (_dir, root) = project(&[
        ("package.json", r#"{"name":"p"}"#),
        ("src/math.ts", "export const soma = 1;\n"),
        ("src/main.ts", MAIN),
        (
            "src/dir/a.ts",
            "import { soma } from '../math';\nexport const a = soma;\n",
        ),
        (
            "src/dir/b.ts",
            "import { a } from './a';\nexport const b = a;\n",
        ),
        (
            "src/useA.ts",
            "import { a } from './dir/a';\nconsole.log(a);\n",
        ),
    ]);
    let main = root.join("src/main.ts");
    let log: Log = Default::default();
    let mut app = open_fake(
        &root,
        vec![main.clone()],
        vec![(
            FeKind::TypeScript,
            ts_fake(&log, Duration::from_millis(100)),
        )],
    );
    app.settings.js_imports_on_outside_move = "always".to_string();
    wait("the scan", Duration::from_secs(10), &mut app, |app| {
        app.moves.detector.known_len() >= 5
    });

    // A file.
    let lib = root.join("src/lib/math.ts");
    move_outside(&root.join("src/math.ts"), &lib);
    wait("a file", Duration::from_secs(15), &mut app, |app| {
        current(app, &main).contains("'./lib/math'")
            && disk(&app.ws.root.join("src/dir/a.ts")).contains("'../lib/math'")
    });
    assert!(app.moves.pending.is_none(), "applied without asking");

    // A folder, one level deeper: imports into it and out of it.
    let moved = root.join("src/deep/moved");
    move_outside(&root.join("src/dir"), &moved);
    wait("a folder", Duration::from_secs(15), &mut app, |app| {
        disk(&app.ws.root.join("src/useA.ts")).contains("'./deep/moved/a'")
            && disk(&moved.join("a.ts")).contains("'../../lib/math'")
    });
    assert!(
        disk(&moved.join("b.ts")).contains("'./a'"),
        "between the moved files: as is"
    );

    // Copied, then deleted (no rename): paired by content.
    let copy = root.join("src/shared/calc.ts");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(&lib, &copy).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    std::fs::remove_file(&lib).unwrap();
    wait(
        "copy and delete",
        Duration::from_secs(15),
        &mut app,
        |app| current(app, &main).contains("'./shared/calc'"),
    );

    // git mv.
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if git(&["init", "-q"]) && git(&["add", "-A"]) {
        let gitmoved = root.join("src/calc.ts");
        assert!(git(&["mv", "src/shared/calc.ts", "src/calc.ts"]));
        assert!(gitmoved.is_file());
        wait("git mv", Duration::from_secs(15), &mut app, |app| {
            current(app, &main).contains("'./calc'")
        });
    } else {
        eprintln!("GATE SKIP: git missing; git mv not checked");
    }

    // Leave imports.
    app.settings.js_imports_on_outside_move = "never".to_string();
    let asked = logged(&log, "workspace/willRenameFiles", "");
    let now_at = if root.join("src/calc.ts").is_file() {
        root.join("src/calc.ts")
    } else {
        copy.clone()
    };
    move_outside(&now_at, &root.join("src/x.ts"));
    idle(&mut app, Duration::from_millis(1500));
    assert_eq!(logged(&log, "workspace/willRenameFiles", ""), asked);
    assert!(app.moves.pending.is_none());
}

// ---------------------------------------------------------------------------
// L-44: moves made while the IDE was closed, references no server updates
// ---------------------------------------------------------------------------

/// Ends a session as closing the IDE does (what it keeps is written).
fn close(mut app: crate::PhpIdeApp) {
    app.save_move_state();
    app.fe.stop_all();
    drop(app);
}

/// Opens a session and waits until what moved since the last one is known.
fn reopen(root: &Path, files: Vec<PathBuf>, log: &Log) -> crate::PhpIdeApp {
    let mut app = open_fake(
        root,
        files,
        vec![(FeKind::TypeScript, ts_fake(log, Duration::from_millis(100)))],
    );
    wait("the scan", Duration::from_secs(15), &mut app, |app| {
        app.moves.state_loaded && !app.moves.busy()
    });
    app
}

fn web_project() -> (tempfile::TempDir, PathBuf) {
    project(&[
        ("package.json", r#"{"name":"p"}"#),
        ("src/math.ts", "export const soma = 1;\n"),
        ("src/main.ts", "import { soma } from './math';\nimport './style.css';\n"),
        ("src/style.css", "body { background: url(img/bg.png); }\n"),
        ("src/img/bg.png", "png"),
        ("src/_colors.scss", "$c: red;\n"),
        ("src/app.scss", "@use 'colors';\n@import 'style.css';\n"),
        (
            "index.html",
            "<link rel=\"stylesheet\" href=\"src/style.css\">\n<img src=\"/src/img/bg.png\" srcset=\"src/img/bg.png 2x\">\n<script type=\"module\" src=\"./src/main.ts\"></script>\n",
        ),
        (
            "src/App.vue",
            "<script setup lang=\"ts\">\nimport { soma } from './math';\n</script>\n<template><img src=\"./img/bg.png\"></template>\n<style>@import './style.css';</style>\n",
        ),
    ])
}

/// Moves made with the IDE closed are found when the project opens — from
/// the files' signatures kept by the last session — and offered once,
/// with the references no server updates (styles, markup, a Vue
/// component) in the same offer and the same undo step.
#[test]
fn gate_moves_made_while_the_ide_was_closed_are_offered_once() {
    let (_dir, root) = web_project();
    let main = root.join("src/main.ts");
    let log: Log = Default::default();
    let app = reopen(&root, vec![main.clone()], &log);
    assert!(
        app.moves.pending.is_none(),
        "first session: nothing to compare"
    );
    close(app);

    // With the IDE closed: two moves.
    move_outside(&root.join("src/math.ts"), &root.join("src/lib/math.ts"));
    move_outside(&root.join("src/style.css"), &root.join("src/css/style.css"));

    let mut app = reopen(&root, vec![main.clone()], &log);
    wait("the offer", Duration::from_secs(15), &mut app, |app| {
        app.moves.pending.is_some()
    });
    assert_eq!(
        app.moves.pending.as_ref().unwrap().question(),
        "2 items moved outside the IDE — update 7 references in 5 files?"
    );
    assert!(
        current(&app, &main).contains("'./math'"),
        "nothing edited before the answer"
    );
    app.answer_moved_outside(true);
    assert_eq!(
        current(&app, &main),
        "import { soma } from './lib/math';\nimport './css/style.css';\n"
    );
    assert_eq!(
        disk(&root.join("src/css/style.css")),
        "body { background: url(../img/bg.png); }\n",
        "inside the moved file"
    );
    assert_eq!(
        disk(&root.join("src/app.scss")),
        "@use 'colors';\n@import 'css/style.css';\n"
    );
    assert_eq!(
        disk(&root.join("index.html")),
        "<link rel=\"stylesheet\" href=\"src/css/style.css\">\n<img src=\"/src/img/bg.png\" srcset=\"src/img/bg.png 2x\">\n<script type=\"module\" src=\"./src/main.ts\"></script>\n"
    );
    assert_eq!(
        disk(&root.join("src/App.vue")),
        "<script setup lang=\"ts\">\nimport { soma } from './lib/math';\n</script>\n<template><img src=\"./img/bg.png\"></template>\n<style>@import './css/style.css';</style>\n"
    );
    // One undo: the server's edit and the IDE's together.
    let ctx = egui::Context::default();
    app.dispatch_command(Command::UndoRefactor, &ctx);
    assert!(current(&app, &main).contains("'./math'"));
    assert!(disk(&root.join("src/App.vue")).contains("'./math'"));
    assert!(disk(&root.join("index.html")).contains("href=\"src/style.css\""));
    close(app);

    // Next session: dealt with, not offered again.
    let mut app = reopen(&root, vec![main.clone()], &log);
    idle(&mut app, Duration::from_millis(1500));
    assert!(app.moves.pending.is_none() && !app.moves.updating());
    close(app);
}

/// In a Git repository, the moves Git sees (a `git mv`, a plain move
/// beside a deleted file, a move with edits) are found at the start even
/// without the last session's signatures, and when the window gets the
/// focus back; one ignored is not offered again.
#[test]
fn gate_git_finds_moves_the_ide_did_not_see() {
    let (_dir, root) = web_project();
    let main = root.join("src/main.ts");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if !(git(&["init", "-q"])
        && git(&["add", "-A"])
        && git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "x",
        ]))
    {
        eprintln!("GATE SKIP: git missing");
        return;
    }
    std::fs::create_dir_all(root.join("src/lib")).unwrap();
    assert!(git(&["mv", "src/math.ts", "src/lib/math.ts"]));
    let log: Log = Default::default();
    // No signatures kept (first session): Git alone.
    let mut app = reopen(&root, vec![main.clone()], &log);
    wait(
        "the offer from Git",
        Duration::from_secs(15),
        &mut app,
        |app| app.moves.pending.is_some(),
    );
    assert!(app
        .moves
        .pending
        .as_ref()
        .unwrap()
        .question()
        .starts_with("1 item moved"));
    app.answer_moved_outside(false);
    close(app);
    let mut app = reopen(&root, vec![main.clone()], &log);
    idle(&mut app, Duration::from_millis(1500));
    assert!(
        app.moves.pending.is_none(),
        "ignored once: not offered again"
    );

    // The focus back, with nothing watching: Git finds a plain move.
    app.watcher = None;
    move_outside(&root.join("src/style.css"), &root.join("src/css/style.css"));
    app.git_check_now();
    wait(
        "the offer on focus",
        Duration::from_secs(15),
        &mut app,
        |app| app.moves.pending.is_some(),
    );
    app.answer_moved_outside(true);
    assert!(current(&app, &main).contains("'./css/style.css'"));
    assert!(disk(&root.join("index.html")).contains("href=\"src/css/style.css\""));
    close(app);
}

/// Moves in the IDE update the references no server updates — with no
/// language server at all, and with TypeScript in the same undo step.
#[test]
fn gate_references_no_server_updates_follow_moves_in_the_ide() {
    let (_dir, root) = web_project();
    let main = root.join("src/main.ts");
    let mut app = open_fake(&root, vec![main.clone()], Vec::new());
    // A stylesheet and a partial, renamed and moved.
    move_in_ide(
        &mut app,
        &root.join("src/style.css"),
        &root.join("src/css/site.css"),
    );
    wait("the references", Duration::from_secs(10), &mut app, |app| {
        current(app, &main).contains("'./css/site.css'")
    });
    assert_eq!(
        disk(&root.join("src/css/site.css")),
        "body { background: url(../img/bg.png); }\n"
    );
    assert!(disk(&root.join("src/app.scss")).contains("@import 'css/site.css';"));
    assert!(disk(&root.join("src/App.vue")).contains("@import './css/site.css';"));
    move_in_ide(
        &mut app,
        &root.join("src/_colors.scss"),
        &root.join("src/theme/_colors.scss"),
    );
    wait("the partial", Duration::from_secs(10), &mut app, |app| {
        disk(&app.ws.root.join("src/app.scss")).contains("@use 'theme/colors';")
    });
    // An image folder: markup, styles, components.
    move_in_ide(&mut app, &root.join("src/img"), &root.join("assets/images"));
    wait("the images", Duration::from_secs(10), &mut app, |app| {
        disk(&app.ws.root.join("index.html")).contains("srcset=\"assets/images/bg.png 2x\"")
    });
    assert!(disk(&root.join("index.html")).contains("src=\"/assets/images/bg.png\""));
    assert!(disk(&root.join("src/css/site.css")).contains("url(../../assets/images/bg.png)"));
    assert!(disk(&root.join("src/App.vue")).contains("<img src=\"../assets/images/bg.png\">"));

    // With TypeScript: a folder holding code and styles, one undo step.
    let log: Log = Default::default();
    replace_servers(
        &mut app,
        &root,
        vec![(
            FeKind::TypeScript,
            ts_fake(&log, Duration::from_millis(100)),
        )],
    );
    let before_main = current(&app, &main);
    let before_vue = disk(&root.join("src/App.vue"));
    move_in_ide(
        &mut app,
        &root.join("src/math.ts"),
        &root.join("src/lib/math.ts"),
    );
    wait(
        "code and component",
        Duration::from_secs(10),
        &mut app,
        |app| {
            current(app, &main).contains("'./lib/math'")
                && disk(&app.ws.root.join("src/App.vue")).contains("'./lib/math'")
        },
    );
    let ctx = egui::Context::default();
    app.dispatch_command(Command::UndoRefactor, &ctx);
    assert_eq!(current(&app, &main), before_main);
    assert_eq!(disk(&root.join("src/App.vue")), before_vue);
}

// ---------------------------------------------------------------------------
// L-45: linked editing (fake server ranges)
// ---------------------------------------------------------------------------

/// The fake server's ranges reach the editor: typing, several carets, a
/// paste, a fragment, an HTML file with no word pattern; one undo reverts
/// the typing and the copy.
#[test]
fn gate_linked_tag_names_with_server_ranges() {
    let (_dir, root) = project(&[
        ("package.json", r#"{"name":"p"}"#),
        (
            "src/view.tsx",
            "export const V = () => <div className=\"x\">hi</div>;\nexport const F = () => <><b/></>;\n",
        ),
        ("index.html", "<html><body><my-el id=\"a\">x</my-el></body></html>\n"),
    ]);
    let view = root.join("src/view.tsx");
    let html = root.join("index.html");
    let log: Log = Default::default();
    let mut app = open_fake(
        &root,
        vec![view.clone()],
        vec![
            (FeKind::TypeScript, ts_fake(&log, Duration::ZERO)),
            (
                FeKind::Html,
                Fake {
                    linked: Some(None),
                    ..Default::default()
                },
            ),
        ],
    );
    let at = |app: &mut crate::PhpIdeApp, path: &Path, needle: &str, offset: usize| {
        crate::gate_fe::caret_at(app, path, needle, offset);
    };
    let ranges = |app: &mut crate::PhpIdeApp, label: &str| {
        wait(label, Duration::from_secs(10), app, |app| {
            app.linked_ranges() == 2
        });
    };

    // Typing in the opening name, then in the closing one.
    at(&mut app, &view, "<div", 2);
    ranges(&mut app, "the div ranges");
    app.editors.type_text(&mut app.ws, "x");
    app.editors.type_text(&mut app.ws, "y");
    assert!(current(&app, &view).contains("<dxyiv className=\"x\">hi</dxyiv>"));
    app.editors
        .run(phpide_editor::ViewCommand::Undo, &mut app.ws);
    assert!(
        current(&app, &view).contains("<div className=\"x\">hi</div>"),
        "one undo: the typing and the copy"
    );
    at(&mut app, &view, "</div", 5);
    ranges(&mut app, "the closing ranges");
    app.editors.type_text(&mut app.ws, "2");
    assert!(current(&app, &view).contains("<div2 className=\"x\">hi</div2>"));

    // Two carets in the name.
    at(&mut app, &view, "<div2", 2);
    ranges(&mut app, "ranges for two carets");
    app.editors.edit_focused(&mut app.ws, |_, buffer, config| {
        let text = buffer.document.text();
        let byte = text.find("<div2").unwrap();
        let at = text[..byte].chars().count() + 2;
        let selection = phpide_editor::Selection::new(
            vec![
                phpide_editor::Range::new(at, at),
                phpide_editor::Range::new(at + 1, at + 1),
            ],
            1,
        );
        phpide_editor::edit::insert_text(buffer.document.rope(), &selection, "_", config)
    });
    assert!(
        current(&app, &view).contains("<d_i_v2 className=\"x\">hi</d_i_v2>"),
        "{}",
        current(&app, &view)
    );

    // A paste with a space: the name is copied, then linked editing ends.
    at(&mut app, &view, "<d_i_v2", 1);
    ranges(&mut app, "ranges for the paste");
    app.editors.edit_focused(&mut app.ws, |_, buffer, _| {
        let text = buffer.document.text();
        let byte = text.find("<d_i_v2").unwrap();
        let at = text[..byte].chars().count() + 1;
        let selection = phpide_editor::Selection::single(at, at + 6);
        phpide_editor::edit::paste(
            buffer.document.rope(),
            &selection,
            "span title=\"t\"",
            false,
        )
    });
    assert!(
        current(&app, &view).contains("<span title=\"t\" className=\"x\">hi</span>"),
        "{}",
        current(&app, &view)
    );

    // A fragment: its empty names.
    at(&mut app, &view, "<><b/>", 1);
    ranges(&mut app, "the fragment ranges");
    app.editors.type_text(&mut app.ws, "Frag");
    assert!(current(&app, &view).contains("<Frag><b/></Frag>"));

    // An edit that does not come from the keyboard (an accepted
    // completion) goes through the view too.
    at(&mut app, &view, "<Frag>", 3);
    ranges(&mut app, "ranges for a completion");
    let start = {
        let text = current(&app, &view);
        text[..text.find("<Frag>").unwrap()].chars().count() + 1
    };
    let caret = app.editors.apply_to_active(
        &mut app.ws,
        phpide_core::ChangeSet::single(start, start + 4, "Group"),
        start + 5,
    );
    assert_eq!(caret, Some(start + 5));
    assert!(current(&app, &view).contains("<Group><b/></Group>"));

    // HTML, with the HTML word pattern (the server sends none).
    app.open_file_tab(&html, false);
    at(&mut app, &html, "<my-el", 6);
    ranges(&mut app, "the HTML ranges");
    app.editors.type_text(&mut app.ws, "2");
    assert!(current(&app, &html).contains("<my-el2 id=\"a\">x</my-el2>"));
    app.editors.type_text(&mut app.ws, ">");
    assert!(
        current(&app, &html).contains("<my-el2> id=\"a\">x</my-el2>"),
        "`>` ends the name: nothing more is copied"
    );
}

// ---------------------------------------------------------------------------
// The real servers
// ---------------------------------------------------------------------------

fn real_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("package.json", r#"{"name":"moves","type":"module"}"#),
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"target":"es2022","module":"esnext","moduleResolution":"bundler","jsx":"react-jsx","noEmit":true}}"#,
        ),
        ("src/math.ts", "export function soma(a: number, b: number) { return a + b; }\n"),
        (
            "src/main.ts",
            "import { soma } from './math';\nimport './style.css';\nconsole.log(soma(1, 2));\n",
        ),
        ("src/style.css", "body { margin: 0; }\n"),
        ("src/util/other.ts", "import { soma } from '../math';\nexport const x = soma(1, 1);\n"),
        ("src/dir/a.ts", "import { soma } from '../math';\nexport const a = soma(1, 1);\n"),
        ("src/dir/b.ts", "import { a } from './a';\nimport { soma } from '../math';\nexport const b = soma(a, 1);\n"),
        ("src/useA.ts", "import { a } from './dir/a';\nconsole.log(a);\n"),
        (
            "src/view.tsx",
            "export const V = () => <div className=\"x\">hi</div>;\nexport const F = () => <><span/></>;\n",
        ),
        ("index.html", "<link href=\"src/style.css\" rel=\"stylesheet\">\n<html><body><div id=\"a\"><span>x</span></div></body></html>\n"),
    ]
}

/// The moves of L-44 with a real TypeScript server: in the IDE, outside
/// it (a file whose own imports change, a folder one level deeper).
fn real_moves(label: &str, root: &Path, mut app: crate::PhpIdeApp) {
    let main = root.join("src/main.ts");
    let timeout = Duration::from_secs(60);
    app.settings.js_imports_on_outside_move = "ask".to_string();
    // The server's first answer, with the project still loading, took over
    // the 15 s default on a loaded machine (scripts/flaky-round.sh): the
    // timeout has its own gate
    // (`gate_import_updates_cancel_time_out_and_follow_typing`), this one
    // follows the moves.
    app.settings.js_imports_timeout_secs = 60;
    app.ws.open_file(&main);

    // In the IDE.
    let lib = root.join("src/lib/math.ts");
    move_in_ide(&mut app, &root.join("src/math.ts"), &lib);
    wait(&format!("{label}: IDE move"), timeout, &mut app, |app| {
        current(app, &main).contains("'./lib/math'")
            && disk(&app.ws.root.join("src/util/other.ts")).contains("'../lib/math'")
    });

    // Outside: a file that imports another (its own import changes).
    let other = root.join("src/x/y/other.ts");
    move_outside(&root.join("src/util/other.ts"), &other);
    wait(
        &format!("{label}: outside offer"),
        timeout,
        &mut app,
        |app| app.moves.pending.is_some(),
    );
    assert_eq!(
        disk(&other),
        "import { soma } from '../lib/math';\nexport const x = soma(1, 1);\n"
    );
    app.answer_moved_outside(true);
    assert!(
        disk(&other).contains("'../../lib/math'"),
        "{label}: {}",
        disk(&other)
    );

    // Outside: a folder, one level deeper.
    app.settings.js_imports_on_outside_move = "always".to_string();
    let moved = root.join("src/deep/moved");
    move_outside(&root.join("src/dir"), &moved);
    wait(
        &format!("{label}: outside folder"),
        timeout,
        &mut app,
        |app| {
            disk(&app.ws.root.join("src/useA.ts")).contains("'./deep/moved/a'")
                && disk(&moved.join("a.ts")).contains("'../../lib/math'")
                && disk(&moved.join("b.ts")).contains("'../../lib/math'")
        },
    );
    assert!(disk(&moved.join("b.ts")).contains("'./a'"), "{label}");
    // Every edit was one step of Undo Last Refactoring.
    let ctx = egui::Context::default();
    app.dispatch_command(Command::UndoRefactor, &ctx);
    assert!(
        disk(&root.join("src/useA.ts")).contains("'./dir/a'"),
        "{label}"
    );
    // A stylesheet: no server follows it, the IDE does.
    move_in_ide(
        &mut app,
        &root.join("src/style.css"),
        &root.join("src/css/style.css"),
    );
    wait(&format!("{label}: stylesheet"), timeout, &mut app, |app| {
        current(app, &main).contains("import './css/style.css';")
            && disk(&app.ws.root.join("index.html")).contains("href=\"src/css/style.css\"")
    });
}

fn ts_project(typescript: &str) -> (tempfile::TempDir, PathBuf) {
    crate::gate_fe::project(
        &real_files(),
        &[("typescript", typescript), ("@typescript", "@typescript")],
    )
}

#[test]
fn gate_real_moves_update_imports_typescript_5_and_7() {
    if !have("typescript-language-server")
        || !third_party().join("typescript7/package.json").is_file()
    {
        skip("typescript-language-server or TypeScript 7 missing (npm ci --prefix third_party)");
        return;
    }
    let (_dir, root) = ts_project("typescript");
    let app = crate::gate_fe::open(&root, vec![root.join("src/main.ts")]);
    assert!(app
        .fe
        .for_path(&root.join("src/main.ts"))
        .unwrap()
        .launch
        .label
        .starts_with("TypeScript 5"));
    real_moves("typescript-language-server", &root, app);

    let (_dir, root) = ts_project("typescript7");
    let app = crate::gate_fe::open(&root, vec![root.join("src/main.ts")]);
    assert!(app
        .fe
        .for_path(&root.join("src/main.ts"))
        .unwrap()
        .launch
        .label
        .starts_with("TypeScript 7"));
    real_moves("TypeScript 7", &root, app);
}

/// typescript-language-server with the TypeScript 6 of
/// `PHPIDE_TEST_FRONTEND_TOOLS` (BLOCKED without it).
#[test]
fn gate_real_moves_update_imports_typescript_6() {
    let Some(tools) = std::env::var_os("PHPIDE_TEST_FRONTEND_TOOLS")
        .map(PathBuf::from)
        .filter(|d| d.join("node_modules/typescript").is_dir())
    else {
        eprintln!("BLOCKED: PHPIDE_TEST_FRONTEND_TOOLS missing; this real-tools gate did not run");
        return;
    };
    let (_dir, root) = project(&real_files());
    #[cfg(unix)]
    std::os::unix::fs::symlink(tools.join("node_modules"), root.join("node_modules")).unwrap();
    let mut app = crate::PhpIdeApp::new(root.clone(), false, vec![root.join("src/main.ts")]);
    if let Some(lsp) = app.lsp.take() {
        lsp.stop();
    }
    app.lsp_init = None;
    app.fe_env.dev_servers = false;
    app.restart_frontend_servers();
    wait(
        "the real servers",
        Duration::from_secs(60),
        &mut app,
        |app| !app.fe.is_empty() && app.fe.iter().all(|s| s.running()),
    );
    let label = app
        .fe
        .for_path(&root.join("src/main.ts"))
        .unwrap()
        .launch
        .label
        .clone();
    assert!(label.starts_with("TypeScript 6"), "{label}");
    real_moves("TypeScript 6", &root, app);
}

/// Linked editing with TypeScript 5 (typescript-language-server),
/// TypeScript 7 and vscode-html-language-server.
#[test]
fn gate_real_linked_editing_jsx_and_html() {
    if !have("typescript-language-server")
        || !have("vscode-html-language-server")
        || !third_party().join("typescript7/package.json").is_file()
    {
        skip("frontend servers missing (npm ci --prefix third_party)");
        return;
    }
    for typescript in ["typescript", "typescript7"] {
        let (_dir, root) = ts_project(typescript);
        let view = root.join("src/view.tsx");
        let html = root.join("index.html");
        let mut app = crate::gate_fe::open(&root, vec![view.clone()]);
        let label = app.fe.for_path(&view).unwrap().launch.label.clone();
        let ranges = |app: &mut crate::PhpIdeApp, what: &str| {
            wait(
                &format!("{label}: {what}"),
                Duration::from_secs(30),
                app,
                |app| app.linked_ranges() == 2,
            );
        };
        crate::gate_fe::caret_at(&mut app, &view, "<div", 4);
        ranges(&mut app, "div");
        app.editors.type_text(&mut app.ws, "2");
        assert!(
            current(&app, &view).contains("<div2 className=\"x\">hi</div2>"),
            "{label}"
        );
        app.editors
            .run(phpide_editor::ViewCommand::Undo, &mut app.ws);
        assert!(
            current(&app, &view).contains("<div className=\"x\">hi</div>"),
            "{label}"
        );
        // Paste over the closing name, with a space.
        crate::gate_fe::caret_at(&mut app, &view, "</div", 2);
        ranges(&mut app, "closing div");
        app.editors.edit_focused(&mut app.ws, |_, buffer, _| {
            let text = buffer.document.text();
            let byte = text.find("</div").unwrap();
            let at = text[..byte].chars().count() + 2;
            let selection = phpide_editor::Selection::single(at, at + 3);
            phpide_editor::edit::paste(buffer.document.rope(), &selection, "section x", false)
        });
        assert!(
            current(&app, &view).contains("<section className=\"x\">hi</section x>"),
            "{label}: {}",
            current(&app, &view)
        );
        // The fragment.
        crate::gate_fe::caret_at(&mut app, &view, "<><span", 1);
        ranges(&mut app, "fragment");
        app.editors.type_text(&mut app.ws, "Frag");
        assert!(
            current(&app, &view).contains("<Frag><span/></Frag>"),
            "{label}"
        );
        // A self-closing tag has no other half: nothing is linked.
        crate::gate_fe::caret_at(&mut app, &view, "<span/>", 3);
        idle(&mut app, Duration::from_millis(800));
        assert_eq!(app.linked_ranges(), 0, "{label}");
        app.editors.type_text(&mut app.ws, "x");
        assert!(
            current(&app, &view).contains("<Frag><spxan/></Frag>"),
            "{label}"
        );

        // HTML (vscode-html-language-server, no word pattern).
        app.open_file_tab(&html, false);
        crate::gate_fe::caret_at(&mut app, &html, "<span", 5);
        wait("html ranges", Duration::from_secs(30), &mut app, |app| {
            app.linked_ranges() == 2
        });
        app.editors.type_text(&mut app.ws, "x");
        assert!(
            current(&app, &html).contains("<spanx>x</spanx>"),
            "{}",
            current(&app, &html)
        );
    }
}

/// Moves made with the IDE closed, with the real servers (they start
/// while the moves are found; the offer waits for them).
#[test]
fn gate_real_moves_made_while_the_ide_was_closed() {
    if !have("typescript-language-server")
        || !third_party().join("typescript7/package.json").is_file()
    {
        skip("typescript-language-server or TypeScript 7 missing (npm ci --prefix third_party)");
        return;
    }
    for typescript in ["typescript", "typescript7"] {
        let (_dir, root) = ts_project(typescript);
        let main = root.join("src/main.ts");
        let mut app = crate::gate_fe::open(&root, vec![main.clone()]);
        wait("the scan", Duration::from_secs(30), &mut app, |app| {
            app.moves.state_loaded && !app.moves.busy()
        });
        close(app);
        move_outside(&root.join("src/math.ts"), &root.join("src/lib/math.ts"));
        move_outside(&root.join("src/style.css"), &root.join("src/css/style.css"));
        let mut app = crate::PhpIdeApp::new(root.clone(), false, vec![main.clone()]);
        if let Some(lsp) = app.lsp.take() {
            lsp.stop();
        }
        app.lsp_init = None;
        wait(
            &format!("{typescript}: the offer"),
            Duration::from_secs(60),
            &mut app,
            |app| app.moves.pending.is_some(),
        );
        app.answer_moved_outside(true);
        let text = current(&app, &main);
        assert!(
            text.contains("from './lib/math'") && text.contains("import './css/style.css';"),
            "{typescript}: {text}"
        );
        assert!(
            disk(&root.join("src/util/other.ts")).contains("'../lib/math'"),
            "{typescript}"
        );
        assert!(disk(&root.join("index.html")).contains("href=\"src/css/style.css\""));
        close(app);
    }
}
