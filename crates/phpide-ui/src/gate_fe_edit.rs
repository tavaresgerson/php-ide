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
        .contains("Updated 2 imports in 2 files"));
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
        "1 item moved outside the IDE — update 2 imports in 2 files?"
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
        ("src/main.ts", "import { soma } from './math';\nconsole.log(soma(1, 2));\n"),
        ("src/util/other.ts", "import { soma } from '../math';\nexport const x = soma(1, 1);\n"),
        ("src/dir/a.ts", "import { soma } from '../math';\nexport const a = soma(1, 1);\n"),
        ("src/dir/b.ts", "import { a } from './a';\nimport { soma } from '../math';\nexport const b = soma(a, 1);\n"),
        ("src/useA.ts", "import { a } from './dir/a';\nconsole.log(a);\n"),
        (
            "src/view.tsx",
            "export const V = () => <div className=\"x\">hi</div>;\nexport const F = () => <><span/></>;\n",
        ),
        ("index.html", "<html><body><div id=\"a\"><span>x</span></div></body></html>\n"),
    ]
}

/// The moves of L-44 with a real TypeScript server: in the IDE, outside
/// it (a file whose own imports change, a folder one level deeper).
fn real_moves(label: &str, root: &Path, mut app: crate::PhpIdeApp) {
    let main = root.join("src/main.ts");
    let timeout = Duration::from_secs(60);
    app.settings.js_imports_on_outside_move = "ask".to_string();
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
