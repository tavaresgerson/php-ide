//! Frontend formatting and tools gates: Prettier (L-41), installing what is
//! missing (L-43), format on type and the actions on save on every way of
//! saving (L-46).
//!
//! The hermetic gates use a fake language server in this process
//! ([`crate::fe_fake`]), a fake Prettier helper ([`crate::prettier::fake`])
//! and fake `npm`/`node` scripts; Node.js downloads come from a local HTTP
//! server. The real-machine gates run the real tools where the environment
//! names them, and say BLOCKED otherwise:
//!
//! - `PHPIDE_TEST_PRETTIER3` / `PHPIDE_TEST_PRETTIER2`: a folder whose
//!   `node_modules` has Prettier 3 / 2 (Node on the PATH);
//! - `PHPIDE_TEST_FRONTEND_TOOLS`: a folder whose `node_modules` has
//!   typescript@6, typescript-language-server, @biomejs/biome, dprint and
//!   oxfmt;
//! - `PHPIDE_TEST_NETWORK_INSTALL=1`: installs with the real npm and
//!   downloads Node.js from nodejs.org, into temporary folders.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fe_fake::Fake;
use crate::fe_install::{FeEnv, IdeSet, Install, InstallJob};
use crate::fe_servers::{FeKind, FeServers, Formatter};

fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    (dir, root)
}

fn pump(app: &mut crate::PhpIdeApp) {
    app.poll_fe();
    app.poll_fe_install();
    app.poll_intel();
    app.poll_save_actions();
}

fn wait(
    label: &str,
    timeout: Duration,
    app: &mut crate::PhpIdeApp,
    mut ready: impl FnMut(&mut crate::PhpIdeApp) -> bool,
) {
    let started = Instant::now();
    while started.elapsed() < timeout {
        pump(app);
        if ready(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let log: Vec<String> = app.event_log.entries().map(|e| e.text.clone()).collect();
    panic!(
        "timeout waiting for {label} (message: {}; log: {log:?}; missing: {:?}; failed: {:?})",
        app.ws.message, app.fe.plan.missing, app.fe.failed
    );
}

fn text_of(app: &crate::PhpIdeApp, path: &Path) -> String {
    app.ws
        .buffers
        .iter()
        .find(|b| b.path.as_deref() == Some(path))
        .map(|b| b.document.text())
        .unwrap_or_default()
}

fn disk(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn logged(app: &crate::PhpIdeApp, needle: &str) -> bool {
    app.event_log.entries().any(|e| e.text.contains(needle))
}

/// The project open, with no PHP server and the given frontend servers
/// (fakes) instead of the project's.
fn open_with(
    root: &Path,
    files: Vec<PathBuf>,
    fakes: &[(FeKind, Fake)],
    formatter: Formatter,
) -> crate::PhpIdeApp {
    let mut app = crate::PhpIdeApp::new(root.to_path_buf(), false, files);
    if let Some(lsp) = app.lsp.take() {
        lsp.stop();
    }
    app.lsp_init = None;
    app.fe.stop_all();
    app.fe = FeServers::empty();
    for (kind, fake) in fakes {
        let (client, init) = crate::fe_fake::start(root, fake.clone());
        app.fe.add_client(*kind, client, init);
    }
    app.fe.plan.formatter = formatter;
    wait(
        "the fake servers",
        Duration::from_secs(10),
        &mut app,
        |app| app.fe.iter().all(|s| s.running()),
    );
    app
}

fn formatter() -> Fake {
    Fake {
        formatting: true,
        range_formatting: true,
        ..Default::default()
    }
}

/// Types `text` at the end of the active buffer (the caret after it); the
/// editor reports `typed` (Enter reports the newline, not the indentation
/// that follows it).
fn type_keys(app: &mut crate::PhpIdeApp, text: &str, typed: &str) {
    let end = {
        let buffer = app.ws.active_buffer_mut().unwrap();
        buffer.insert(buffer.document.len_chars(), text);
        buffer.document.len_chars()
    };
    app.cursor_char = end;
    app.editors.set_caret(&mut app.ws, end);
    app.on_typed(typed);
}

fn type_at_end(app: &mut crate::PhpIdeApp, text: &str) {
    type_keys(app, text, &text.chars().last().unwrap().to_string());
}

// ---------------------------------------------------------------------------
// L-46: actions on save, every way of saving
// ---------------------------------------------------------------------------

#[test]
fn gate_save_actions_run_on_ctrl_s_and_save_all() {
    let (_dir, root) = project(&[("a.ts", "let   a = 1;\n"), ("b.css", "a  {  }\n")]);
    let (a, b) = (root.join("a.ts"), root.join("b.css"));
    let mut app = open_with(
        &root,
        vec![a.clone(), b.clone()],
        &[
            (FeKind::TypeScript, formatter()),
            (FeKind::Css, formatter()),
            (
                FeKind::Eslint,
                Fake {
                    fix_all: Some("source.fixAll.eslint"),
                    ..Default::default()
                },
            ),
        ],
        Formatter::Language,
    );
    app.settings.js_save_reformat = true;
    app.settings.js_save_fix_all = true;

    // Ctrl+S: ESLint's fixes, then the formatter, then the file is written.
    app.ws.open_file(&a);
    app.ws.active_buffer_mut().unwrap().insert(0, "// x\n");
    let started = Instant::now();
    app.save_command();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "Ctrl+S must not block"
    );
    assert!(app.save_actions.busy());
    assert!(app.save_actions.progress().is_some());
    wait("Ctrl+S", Duration::from_secs(10), &mut app, |app| {
        !app.save_actions.busy()
    });
    assert_eq!(disk(&a), "// x\nconst a = 1;\n");

    // Save All: each modified file with its own actions (the CSS file has
    // no linter: only the formatter).
    for path in [&a, &b] {
        app.ws.open_file(path);
        let buffer = app.ws.active_buffer_mut().unwrap();
        let end = buffer.document.len_chars();
        buffer.insert(end, "let   z  = 2;\n");
    }
    app.save_all_command();
    wait("Save All", Duration::from_secs(10), &mut app, |app| {
        !app.save_actions.busy()
    });
    assert_eq!(disk(&a), "// x\nconst a = 1;\nconst z = 2;\n");
    assert_eq!(disk(&b), "a { }\nlet z = 2;\n");
    assert!(
        app.ws.message.contains("2 file(s) saved"),
        "{}",
        app.ws.message
    );
    assert!(app.ws.buffers.iter().all(|b| !b.dirty));
}

#[test]
fn gate_save_actions_run_before_runs_git_and_on_close() {
    let (_dir, root) = project(&[("a.ts", "let   a = 1;\n"), ("b.ts", "x\n")]);
    let (a, b) = (root.join("a.ts"), root.join("b.ts"));
    let mut app = open_with(
        &root,
        vec![a.clone(), b.clone()],
        &[(
            FeKind::TypeScript,
            Fake {
                delay: Duration::from_millis(200),
                ..formatter()
            },
        )],
        Formatter::Language,
    );
    app.settings.js_save_reformat = true;

    // Saving before a run: the run waits for the actions, then starts.
    app.ws.open_file(&a);
    app.ws.active_buffer_mut().unwrap().insert(0, "  ");
    let config = phpide_run::config::RunConfig::new(
        "gate-run",
        "gate run",
        phpide_run::config::RunKind::PhpScript {
            file: PathBuf::from("a.ts"),
            args: Vec::new(),
            interpreter_options: Vec::new(),
            break_at_first_line: false,
        },
    );
    let sessions = app.rd.manager.sessions().len();
    app.ws.message.clear();
    app.run_config(config, false);
    assert_eq!(
        app.rd.manager.sessions().len(),
        sessions,
        "the run waits for the save"
    );
    assert_eq!(disk(&a), "let   a = 1;\n", "not written yet");
    wait(
        "the run after the save",
        Duration::from_secs(10),
        &mut app,
        |app| !app.save_actions.busy(),
    );
    assert_eq!(disk(&a), "  let a = 1;\n");
    // The run started (or said why PHP could not).
    assert!(
        app.rd.manager.sessions().len() > sessions || app.ws.message.to_lowercase().contains("php"),
        "{}",
        app.ws.message
    );
    app.rd.manager.stop_all();

    // Run the current file (Shift+F10): the active file first.
    app.ws.active_buffer_mut().unwrap().insert(0, "/*  */");
    app.run_current_php();
    assert!(app.save_actions.busy());
    wait("Run after save", Duration::from_secs(10), &mut app, |app| {
        !app.save_actions.busy()
    });
    assert_eq!(disk(&a), "/* */ let a = 1;\n");
    app.rd.manager.stop_all();

    // Before a Git command (any continuation): after every file.
    app.ws.active_buffer_mut().unwrap().insert(0, "a  b\n");
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = ran.clone();
    let path = a.clone();
    app.save_all_then(move |_| {
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "a b\n/* */ let a = 1;\n"
        );
        seen.set(true);
    });
    assert!(!ran.get());
    wait(
        "the command after the save",
        Duration::from_secs(10),
        &mut app,
        |_| ran.get(),
    );

    // On close: Save in the dialog, the actions, then the tab closes.
    app.ws.open_file(&b);
    app.ws.active_buffer_mut().unwrap().insert(0, "y   z\n");
    let index = app.ws.active;
    app.request_close_tab(index);
    assert!(app.pending_close.is_some());
    let ctx = eframe::egui::Context::default();
    app.confirm_save_close(&ctx);
    assert!(
        app.pending_close.is_none(),
        "the dialog closes while saving"
    );
    assert!(app
        .ws
        .buffers
        .iter()
        .any(|buf| buf.path.as_deref() == Some(b.as_path())));
    wait("the tab closed", Duration::from_secs(10), &mut app, |app| {
        !app.ws
            .buffers
            .iter()
            .any(|buf| buf.path.as_deref() == Some(b.as_path()))
    });
    assert_eq!(disk(&b), "y z\nx\n");

    // Close All with two modified files.
    app.ws.open_file(&b);
    for path in [&a, &b] {
        app.ws.open_file(path);
        app.ws.active_buffer_mut().unwrap().insert(0, "k   l\n");
    }
    app.pending_close = Some(crate::PendingClose::All { keep_pinned: false });
    app.confirm_save_close(&ctx);
    wait(
        "every tab closed",
        Duration::from_secs(10),
        &mut app,
        |app| app.ws.buffers.iter().all(|buf| buf.path.is_none()),
    );
    assert!(disk(&a).starts_with("k l\n") && disk(&b).starts_with("k l\n"));
}

/// The close waits for slow actions on save; a tab closed meanwhile moves
/// the others: the tab asked for closes, not the one now at its place
/// (Close Tab and Close Others).
#[test]
fn gate_closing_after_slow_save_actions_closes_the_right_tab() {
    let (_dir, root) = project(&[
        ("a.ts", "let a = 1;\n"),
        ("b.ts", "let b = 1;\n"),
        ("c.ts", "let c = 1;\n"),
    ]);
    let (a, b, c) = (root.join("a.ts"), root.join("b.ts"), root.join("c.ts"));
    let mut app = open_with(
        &root,
        vec![a.clone(), b.clone(), c.clone()],
        &[(
            FeKind::TypeScript,
            Fake {
                delay: Duration::from_millis(1500),
                ..formatter()
            },
        )],
        Formatter::Language,
    );
    app.settings.js_save_reformat = true;
    let ctx = eframe::egui::Context::default();
    let open = |app: &crate::PhpIdeApp| -> Vec<PathBuf> {
        app.ws
            .buffers
            .iter()
            .filter_map(|b| b.path.clone())
            .collect()
    };
    let index = |app: &crate::PhpIdeApp, path: &Path| {
        app.ws
            .buffers
            .iter()
            .position(|buf| buf.path.as_deref() == Some(path))
            .unwrap()
    };
    assert_eq!(open(&app), [a.clone(), b.clone(), c.clone()]);

    // Close b (modified): saved with the slow formatter; a closes first.
    let at = index(&app, &b);
    app.ws.buffers[at].insert(0, "let   x  = 2;\n");
    app.request_close_tab(at);
    app.confirm_save_close(&ctx);
    assert!(app.save_actions.busy(), "the save waits for the formatter");
    let at = index(&app, &a);
    app.request_close_tab(at);
    assert_eq!(open(&app), [b.clone(), c.clone()]);
    wait("b closed", Duration::from_secs(10), &mut app, |app| {
        !app.save_actions.busy()
    });
    assert_eq!(
        open(&app),
        std::slice::from_ref(&c),
        "b closed, c (now where b was) stays"
    );
    assert_eq!(disk(&b), "let x = 2;\nlet b = 1;\n");

    // Close Others keeping c, with a modified; b closes meanwhile.
    for path in [&a, &b] {
        app.open_file_tab(path, false);
    }
    assert_eq!(open(&app).len(), 3, "{:?}", open(&app));
    let at = index(&app, &a);
    app.ws.buffers[at].insert(0, "let   y  = 3;\n");
    let keep = index(&app, &c);
    app.request_close_others(keep);
    app.confirm_save_close(&ctx);
    assert!(app.save_actions.busy());
    let at = index(&app, &b);
    app.request_close_tab(at);
    wait(
        "the others closed",
        Duration::from_secs(10),
        &mut app,
        |app| !app.save_actions.busy(),
    );
    assert_eq!(open(&app), std::slice::from_ref(&c), "c kept");
    assert_eq!(disk(&a), "let y = 3;\nlet a = 1;\n");
}

#[test]
fn gate_save_actions_timeout_and_cancel_save_as_is() {
    let (_dir, root) = project(&[("a.ts", "let   a = 1;\n")]);
    let a = root.join("a.ts");
    let mut app = open_with(
        &root,
        vec![a.clone()],
        &[(
            FeKind::TypeScript,
            Fake {
                delay: Duration::from_secs(4),
                ..formatter()
            },
        )],
        Formatter::Language,
    );
    app.settings.js_save_reformat = true;
    app.settings.js_save_timeout_secs = 1;

    // Past the timeout: written as it is, and said so.
    app.ws.active_buffer_mut().unwrap().insert(0, "  ");
    let started = Instant::now();
    app.save_command();
    // The editor stays usable meanwhile.
    pump(&mut app);
    assert!(started.elapsed() < Duration::from_millis(500));
    wait("the timeout", Duration::from_secs(10), &mut app, |app| {
        !app.save_actions.busy()
    });
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(disk(&a), "  let   a = 1;\n");
    assert!(
        logged(&app, "took longer than 1 s"),
        "{:?}",
        app.event_log.entries().collect::<Vec<_>>()
    );

    // Cancel: written as it is at once; what was waiting still runs.
    app.settings.js_save_timeout_secs = 60;
    app.ws.active_buffer_mut().unwrap().insert(0, "x  ");
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = ran.clone();
    app.save_active_then(move |_| seen.set(true));
    pump(&mut app);
    assert!(app.save_actions.busy() && !ran.get());
    app.cancel_save_actions();
    assert!(ran.get());
    assert!(!app.save_actions.busy());
    assert_eq!(disk(&a), "x    let   a = 1;\n");
    assert!(logged(
        &app,
        "Actions on save cancelled: 1 file saved as it was"
    ));
}

// ---------------------------------------------------------------------------
// L-46: format on type with every kind of formatter
// ---------------------------------------------------------------------------

#[test]
fn gate_format_on_type_with_range_and_whole_file_formatters() {
    // A language server without on-type formatting (typescript-language-
    // server): `;` formats its line as a range once typing pauses.
    let (_dir, root) = project(&[("a.ts", "const   keep = 1;\n")]);
    let a = root.join("a.ts");
    let mut app = open_with(
        &root,
        vec![a.clone()],
        &[(FeKind::TypeScript, formatter())],
        Formatter::Language,
    );
    app.settings.js_format_on_type = true;
    type_at_end(&mut app, "let   b  =  2;");
    assert!(app.intel.on_type_due.is_some());
    wait(
        "format on type (;)",
        Duration::from_secs(5),
        &mut app,
        |app| text_of(app, &a).ends_with("let b = 2;"),
    );
    // Only the typed line; the caret stays after the `;`.
    assert!(text_of(&app, &a).starts_with("const   keep = 1;\n"));
    assert_eq!(app.cursor_char, text_of(&app, &a).chars().count());

    // Typing on before the pause: nothing is formatted under the caret.
    type_at_end(&mut app, "\nlet   c  =  3;");
    let more = {
        let buffer = app.ws.active_buffer_mut().unwrap();
        buffer.insert(buffer.document.len_chars(), " //");
        buffer.document.len_chars()
    };
    app.cursor_char = more;
    std::thread::sleep(crate::app_intel::ON_TYPE_DELAY + Duration::from_millis(100));
    pump(&mut app);
    pump(&mut app);
    assert!(text_of(&app, &a).ends_with("let   c  =  3; //"));

    // Enter: the line it ended, not the new line's indentation.
    type_keys(&mut app, "\nif  (x)  {\n    ", "\n");
    let typed_enter = text_of(&app, &a);
    assert!(typed_enter.ends_with("{\n    "));
    wait(
        "format on type (Enter)",
        Duration::from_secs(5),
        &mut app,
        |app| text_of(app, &a).ends_with("if (x) {\n    "),
    );
    assert_eq!(app.cursor_char, text_of(&app, &a).chars().count());

    // `}`: the block it closes.
    type_at_end(&mut app, "y  =  1\n}");
    wait(
        "format on type (})",
        Duration::from_secs(5),
        &mut app,
        |app| text_of(app, &a).ends_with("if (x) {\n    y = 1\n}"),
    );

    // A formatter with only whole-file formatting (Oxfmt): the typed line
    // is taken from its answer, the rest of the file is left alone.
    let (_dir2, root2) = project(&[("b.ts", "const   keep = 1;\n")]);
    let b = root2.join("b.ts");
    let mut app = open_with(
        &root2,
        vec![b.clone()],
        &[
            (FeKind::TypeScript, Fake::default()),
            (
                FeKind::Oxfmt,
                Fake {
                    formatting: true,
                    ..Default::default()
                },
            ),
        ],
        Formatter::Tool(FeKind::Oxfmt),
    );
    app.settings.js_format_on_type = true;
    type_at_end(&mut app, "let   b  =  2;");
    wait(
        "whole-file formatter on type",
        Duration::from_secs(5),
        &mut app,
        |app| text_of(app, &b).ends_with("let b = 2;"),
    );
    assert!(text_of(&app, &b).starts_with("const   keep = 1;\n"));

    // A server with its own on-type formatting (Biome, TypeScript 7) for
    // `}` answers at once.
    let (_dir3, root3) = project(&[("c.ts", "")]);
    let c = root3.join("c.ts");
    let mut app = open_with(
        &root3,
        vec![c.clone()],
        &[
            (FeKind::TypeScript, Fake::default()),
            (
                FeKind::Biome,
                Fake {
                    formatting: true,
                    range_formatting: true,
                    on_type: vec!["}"],
                    ..Default::default()
                },
            ),
        ],
        Formatter::Tool(FeKind::Biome),
    );
    app.settings.js_format_on_type = true;
    type_at_end(&mut app, "a  {}");
    assert!(app.intel.on_type.is_some() && app.intel.on_type_due.is_none());
    wait(
        "on-type formatting",
        Duration::from_secs(5),
        &mut app,
        |app| text_of(app, &c) == "a {}",
    );
    // `;` is not one of its triggers: the line, as a range.
    type_at_end(&mut app, "\nb  =  1;");
    assert!(app.intel.on_type_due.is_some());
    wait("range on type", Duration::from_secs(5), &mut app, |app| {
        text_of(app, &c) == "a {}\nb = 1;"
    });
}

/// The status bar shows the actions on save while they run, with Cancel;
/// Settings and Services offer to install what is missing, after asking.
#[test]
fn gate_progress_cancel_and_install_offers_on_screen() {
    use crate::toolwindows::ToolWindow;
    use egui_kittest::kittest::Queryable;
    let tools = tempfile::tempdir().unwrap();
    let (_dir, root) = project(&[
        ("package.json", r#"{"name":"p","prettier":{}}"#),
        ("a.ts", "let   a = 1;\n"),
    ]);
    let a = root.join("a.ts");
    let mut h = crate::ui_tests::harness(&root, vec![a.clone()]);
    {
        let app = h.state_mut();
        app.fe_env = FeEnv {
            data: Some(tools.path().join("data")),
            path: Some(tools.path().join("bin").into_os_string()),
            dev_servers: false,
            node_dist: String::new(),
        };
        app.restart_frontend_servers();
        let (client, init) = crate::fe_fake::start(
            &root,
            Fake {
                delay: Duration::from_secs(30),
                ..formatter()
            },
        );
        app.fe.add_client(FeKind::TypeScript, client, init);
        app.fe.plan.formatter = Formatter::Language;
        app.settings.js_save_reformat = true;
    }
    crate::ui_tests::step_until(&mut h, "the fake server", |h| {
        h.state().fe.iter().all(|s| s.running())
    });
    // Installs offered in Services.
    h.state_mut().tw.set_visible(ToolWindow::Services, true);
    crate::ui_tests::step_until(&mut h, "the offer in Services", |h| {
        h.query_by_label_contains("Prettier is configured but not installed")
            .is_some()
    });
    h.get_by_label("Add to Project").click();
    crate::ui_tests::step_until(&mut h, "the confirmation", |h| {
        h.query_by_label_contains("Add prettier to the devDependencies")
            .is_some()
    });
    // The modal settles where it is centered.
    h.run_steps(4);
    h.get_by_label("Cancel").click();
    crate::ui_tests::step_until(&mut h, "the confirmation closed", |h| {
        h.state().fe_install_confirm.is_none()
    });
    assert!(
        h.state().fe_install.is_none(),
        "nothing installed without a yes"
    );
    h.state_mut().tw.set_visible(ToolWindow::Services, false);

    // Ctrl+S with a slow formatter: progress in the status bar, Cancel
    // saves as is.
    {
        let app = h.state_mut();
        app.ws.open_file(&a);
        app.ws.active_buffer_mut().unwrap().insert(0, "  ");
        app.save_command();
    }
    crate::ui_tests::step_until(&mut h, "the progress", |h| {
        h.query_by_label_contains("Actions on save: Reformat · a.ts (1 of 1)")
            .is_some()
    });
    h.run_steps(2);
    h.get_by_label_contains("Actions on save:").click();
    crate::ui_tests::step_until(&mut h, "the Cancel item", |h| {
        h.query_by_label_contains("Cancel (save as is)").is_some()
    });
    h.run_steps(2);
    h.get_by_label_contains("Cancel (save as is)").click();
    crate::ui_tests::step_until(&mut h, "the save", |h| !h.state().save_actions.busy());
    assert_eq!(disk(&a), "  let   a = 1;\n");

    // Settings › JavaScript and TypeScript: the same offer, the timeout.
    h.state_mut()
        .settings_dialog
        .open(crate::settings_dialog::SettingsPage::JavaScript);
    crate::ui_tests::step_until(&mut h, "the settings page", |h| {
        h.query_by_label_contains("Wait for each action up to")
            .is_some()
    });
    for text in [
        "Prettier is configured but not installed",
        "typescript-language-server",
        "Node.js",
    ] {
        assert!(
            h.query_all_by_label_contains(text).next().is_some(),
            "{text} in the settings"
        );
    }
}

// ---------------------------------------------------------------------------
// L-41: Prettier
// ---------------------------------------------------------------------------

/// The app with Prettier (the fake helper) formatting the project.
fn open_with_prettier(root: &Path, files: Vec<PathBuf>, delay: Duration) -> crate::PhpIdeApp {
    let mut app = open_with(
        root,
        files,
        &[(FeKind::TypeScript, Fake::default())],
        Formatter::Prettier,
    );
    app.fe.plan.prettier = Some("3.3.3".into());
    app.fe.prettier = Some(crate::prettier::fake("3.3.3", delay));
    wait(
        "the Prettier helper",
        Duration::from_secs(5),
        &mut app,
        |app| app.fe.prettier.as_ref().unwrap().running(),
    );
    app
}

#[test]
fn gate_prettier_formats_every_file_type_on_reformat_save_and_typing() {
    let (_dir, root) = project(&[
        (".prettierrc", "{}"),
        ("a.ts", "const   a = 1;\n"),
        ("README.md", "#  Title\n"),
        ("ignored.ts", "x   y\n"),
        ("broken.ts", "@@\n"),
    ]);
    let (a, md, ignored, broken) = (
        root.join("a.ts"),
        root.join("README.md"),
        root.join("ignored.ts"),
        root.join("broken.ts"),
    );
    let mut app = open_with_prettier(
        &root,
        vec![a.clone(), md.clone(), ignored.clone(), broken.clone()],
        Duration::ZERO,
    );

    // Reformat Code on TypeScript and Markdown.
    for (path, expected) in [(&a, "const a = 1;\n"), (&md, "# Title\n")] {
        app.ws.open_file(path);
        app.reformat_code();
        assert!(app.intel.formatting.is_some(), "{}", app.ws.message);
        wait("Reformat Code", Duration::from_secs(5), &mut app, |app| {
            app.intel.formatting.is_none()
        });
        assert_eq!(text_of(&app, path), expected);
        assert!(
            app.ws.message.starts_with("Reformatted"),
            "{}",
            app.ws.message
        );
    }

    // A selection formats only itself.
    app.ws.open_file(&a);
    {
        let buffer = app.ws.active_buffer_mut().unwrap();
        buffer.insert(0, "let   x = 0;\n");
        let end = buffer.document.len_chars();
        buffer.insert(end, "let   y = 2;\n");
    }
    let text = text_of(&app, &a);
    let start = text.find("const").unwrap();
    app.editors.select(&mut app.ws, start, text.len());
    app.reformat_code();
    wait(
        "Reformat selection",
        Duration::from_secs(5),
        &mut app,
        |app| app.intel.formatting.is_none(),
    );
    assert_eq!(
        text_of(&app, &a),
        "let   x = 0;\nconst a = 1;\nlet y = 2;\n"
    );

    // .prettierignore and syntax errors are said, nothing changes.
    app.ws.open_file(&ignored);
    app.reformat_code();
    wait("ignored", Duration::from_secs(5), &mut app, |app| {
        app.intel.formatting.is_none()
    });
    assert!(
        app.ws.message.contains(".prettierignore"),
        "{}",
        app.ws.message
    );
    assert_eq!(text_of(&app, &ignored), "x   y\n");
    app.ws.open_file(&broken);
    app.reformat_code();
    wait("broken", Duration::from_secs(5), &mut app, |app| {
        app.intel.formatting.is_none()
    });
    assert!(app.ws.message.contains("SyntaxError"), "{}", app.ws.message);

    // Reformat on save, for the Markdown file too.
    app.settings.js_save_reformat = true;
    app.ws.open_file(&md);
    app.ws.active_buffer_mut().unwrap().insert(0, "a  b\n");
    app.save_command();
    wait(
        "reformat on save",
        Duration::from_secs(5),
        &mut app,
        |app| !app.save_actions.busy(),
    );
    assert_eq!(disk(&md), "a b\n# Title\n");
    // A syntax error on save: the file is saved as it is, and said.
    app.ws.open_file(&broken);
    app.ws.active_buffer_mut().unwrap().insert(0, "  ");
    app.save_command();
    wait(
        "save with an error",
        Duration::from_secs(5),
        &mut app,
        |app| !app.save_actions.busy(),
    );
    assert_eq!(disk(&broken), "  @@\n");
    assert!(logged(&app, "Prettier could not format broken.ts"));

    // Format on type.
    app.settings.js_format_on_type = true;
    app.ws.open_file(&a);
    type_at_end(&mut app, "let   b  =  2;");
    wait(
        "Prettier on type",
        Duration::from_secs(5),
        &mut app,
        |app| text_of(app, &a).ends_with("let b = 2;"),
    );
    assert!(text_of(&app, &a).starts_with("let   x = 0;\n"));
}

#[test]
fn gate_prettier_missing_is_said_and_installable() {
    let tools = tempfile::tempdir().unwrap();
    let (_dir, root) = project(&[
        ("package.json", r#"{"prettier":{"semi":false}}"#),
        ("a.ts", "x\n"),
    ]);
    let mut app = crate::PhpIdeApp::new(root.clone(), false, vec![root.join("a.ts")]);
    if let Some(lsp) = app.lsp.take() {
        lsp.stop();
    }
    app.fe_env = FeEnv {
        data: Some(tools.path().join("data")),
        path: Some(tools.path().join("bin").into_os_string()),
        dev_servers: false,
        node_dist: String::new(),
    };
    app.restart_frontend_servers();
    assert_eq!(app.fe.plan.formatter, Formatter::Prettier);
    app.reformat_code();
    assert!(
        app.ws
            .message
            .contains("Prettier is configured but not installed"),
        "{}",
        app.ws.message
    );
    let installs = app.fe.plan.installs();
    assert!(
        installs.contains(&Install::Project("prettier")),
        "{installs:?}"
    );
    // Services offers it too.
    let rows = crate::services_panel::groups(&app);
    assert!(rows[0].1.iter().any(|row| row
        .actions
        .iter()
        .any(|(_, a)| *a
            == crate::services_panel::ServiceAction::Install(Install::Project("prettier")))));
    // Asked first.
    app.request_fe_install(Install::Project("prettier"));
    assert_eq!(app.fe_install_confirm, Some(Install::Project("prettier")));
    assert!(app.fe_install.is_none());
}

// ---------------------------------------------------------------------------
// L-43: installing what is missing (fake npm and node)
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fake npm: records its arguments, and "installs" each package (a
/// `package.json` and a `.bin` script) in the folder of `--prefix`, or the
/// current one.
#[cfg(unix)]
fn fake_npm(bin: &Path, log: &Path) {
    script(
        &bin.join("npm"),
        &format!(
            r#"echo "$@" >> "{log}"
echo "added 1 package"
dir=$(pwd)
prev=""
for a in "$@"; do
  if [ "$prev" = "--prefix" ]; then dir="$a"; fi
  prev="$a"
done
for a in "$@"; do
  case "$a" in
    -*|install|add|exec|"$dir") ;;
    *) name="${{a%@*}}"; [ -z "$name" ] && name="$a"
       mkdir -p "$dir/node_modules/$name" "$dir/node_modules/.bin"
       echo '{{"version":"9.9.9"}}' > "$dir/node_modules/$name/package.json"
       base=$(basename "$name")
       printf '#!/bin/sh\nexit 0\n' > "$dir/node_modules/.bin/$base"
       chmod +x "$dir/node_modules/.bin/$base";;
  esac
done"#,
            log = log.display()
        ),
    );
}

#[cfg(unix)]
#[test]
fn gate_installs_into_the_project_and_the_ides_folder() {
    let tools = tempfile::tempdir().unwrap();
    let bin = tools.path().join("bin");
    let log = tools.path().join("npm.log");
    fake_npm(&bin, &log);
    script(&bin.join("node"), "exit 0");
    let env = FeEnv {
        data: Some(tools.path().join("data")),
        path: Some(bin.clone().into_os_string()),
        dev_servers: false,
        node_dist: String::new(),
    };

    // A project tool, with the project's package manager (npm here).
    let (_dir, root) = project(&[("package.json", "{}"), (".prettierrc", "{}")]);
    let mut job = InstallJob::start(Install::Project("prettier"), &root, &env);
    let done = job.wait(Duration::from_secs(20)).expect("install ends");
    assert_eq!(done, Ok("Added prettier 9.9.9 to the project".to_string()));
    assert!(disk(&log).contains("install --save-dev prettier"));
    assert!(job.log.iter().any(|l| l.contains("added 1 package")));

    // pnpm projects use pnpm; it is not installed: through npm exec.
    let (_dir2, root2) = project(&[("package.json", "{}"), ("pnpm-lock.yaml", "")]);
    let mut job = InstallJob::start(Install::Project("@biomejs/biome"), &root2, &env);
    assert!(job.wait(Duration::from_secs(20)).unwrap().is_ok());
    assert!(
        disk(&log).contains("exec --yes --package=pnpm -- pnpm add --save-dev @biomejs/biome"),
        "{}",
        disk(&log)
    );

    // The IDE's servers, at the pinned versions, into its folder; then
    // used by projects without their own.
    let mut job = InstallJob::start(
        Install::Ide {
            set: IdeSet::TypeScript,
            latest: false,
        },
        &root,
        &env,
    );
    let done = job.wait(Duration::from_secs(20)).unwrap().unwrap();
    assert!(done.contains("typescript-language-server 9.9.9"), "{done}");
    let line = disk(&log);
    assert!(
        line.contains("--save-exact typescript-language-server@6.1.0 typescript@6.0.3"),
        "{line}"
    );
    let plan = crate::fe_servers::detect_with(&root, &env);
    let ts = plan
        .launches
        .iter()
        .find(|l| l.kind == FeKind::TypeScript)
        .expect("TypeScript");
    assert!(ts.command.contains("data/node_modules/.bin"), "{ts:?}");
    // Update: the newest.
    let mut job = InstallJob::start(
        Install::Ide {
            set: IdeSet::Vscode,
            latest: true,
        },
        &root,
        &env,
    );
    assert!(job.wait(Duration::from_secs(20)).unwrap().is_ok());
    assert!(disk(&log).contains("vscode-langservers-extracted@latest"));

    // Cancel stops npm.
    script(&bin.join("npm"), "echo started; sleep 30");
    let mut job = InstallJob::start(Install::Project("dprint"), &root, &env);
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    job.cancel();
    assert_eq!(
        job.wait(Duration::from_secs(10)),
        Some(Err("cancelled".into()))
    );
    assert!(started.elapsed() < Duration::from_secs(5));

    // A failing npm says why.
    script(
        &bin.join("npm"),
        "echo 'npm error 404 Not Found' >&2; exit 1",
    );
    let mut job = InstallJob::start(Install::Project("oxfmt"), &root, &env);
    let error = job.wait(Duration::from_secs(10)).unwrap().unwrap_err();
    assert!(error.contains("404 Not Found"), "{error}");
}

#[cfg(unix)]
#[test]
fn gate_an_install_from_the_ide_restarts_the_servers() {
    let tools = tempfile::tempdir().unwrap();
    let bin = tools.path().join("bin");
    let log = tools.path().join("npm.log");
    fake_npm(&bin, &log);
    script(&bin.join("node"), "exit 0");
    let (_dir, root) = project(&[
        ("package.json", "{}"),
        ("biome.json", "{}"),
        ("a.ts", "x\n"),
    ]);
    let mut app = crate::PhpIdeApp::new(root.clone(), false, vec![root.join("a.ts")]);
    if let Some(lsp) = app.lsp.take() {
        lsp.stop();
    }
    app.fe_env = FeEnv {
        data: Some(tools.path().join("data")),
        path: Some(bin.into_os_string()),
        dev_servers: false,
        node_dist: String::new(),
    };
    app.restart_frontend_servers();
    assert!(app
        .fe
        .plan
        .installs()
        .contains(&Install::Project("@biomejs/biome")));
    app.request_fe_install(Install::Project("@biomejs/biome"));
    let install = app.fe_install_confirm.take().unwrap();
    app.start_fe_install(install);
    assert!(app.fe_install.as_ref().unwrap().running());
    wait("the install", Duration::from_secs(20), &mut app, |app| {
        app.fe_install.as_ref().is_some_and(|j| !j.running())
    });
    assert!(logged(&app, "Added @biomejs/biome 9.9.9 to the project"));
    // The servers were detected again: Biome is no longer missing.
    assert!(
        !app.fe
            .plan
            .installs()
            .contains(&Install::Project("@biomejs/biome")),
        "{:?}",
        app.fe.plan.missing
    );
    assert!(app.fe.plan.launches.iter().any(|l| l.kind == FeKind::Biome));
}

/// A local nodejs.org: `index.json`, `SHASUMS256.txt` and the archive.
#[cfg(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")))]
fn node_dist(corrupt: bool) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let (key, suffix) = crate::fe_install::node_platform().unwrap();
    let version = "v24.99.0";
    let name = format!("node-{version}-{suffix}");
    let top = name.trim_end_matches(".tar.gz").to_string();
    let mut archive = Vec::new();
    {
        let gz = flate2::write::GzEncoder::new(&mut archive, flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (path, body, mode) in [
            (
                format!("{top}/bin/node"),
                "#!/bin/sh\necho v24.99.0\n",
                0o755,
            ),
            (
                format!("{top}/lib/node_modules/npm/bin/npm-cli.js"),
                "// npm\n",
                0o644,
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(mode);
            header.set_cksum();
            tar.append_data(&mut header, path, body.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }
    let sum = if corrupt {
        "0".repeat(64)
    } else {
        crate::fe_install::sha256_hex(&archive)
    };
    let index = serde_json::json!([
        { "version": "v25.0.0", "lts": false, "files": [key] },
        { "version": version, "lts": "Test", "files": [key] },
    ])
    .to_string();
    let shasums = format!("{sum}  {name}\n");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/dist", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let line = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .unwrap_or("")
                .to_string();
            let body: Vec<u8> = if line.contains("index.json") {
                index.clone().into_bytes()
            } else if line.contains("SHASUMS256") {
                shasums.clone().into_bytes()
            } else {
                archive.clone()
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    (base, handle)
}

#[cfg(all(unix, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[test]
fn gate_node_is_downloaded_and_checked_when_missing() {
    let tools = tempfile::tempdir().unwrap();
    let empty = tools.path().join("bin");
    std::fs::create_dir_all(&empty).unwrap();
    let (dist, server) = node_dist(false);
    let env = FeEnv {
        data: Some(tools.path().join("data")),
        path: Some(empty.clone().into_os_string()),
        dev_servers: false,
        node_dist: dist,
    };
    assert!(env.node().is_none());
    let mut job = InstallJob::start(Install::Node, Path::new("/"), &env);
    let done = job.wait(Duration::from_secs(30)).unwrap().unwrap();
    server.join().unwrap();
    assert!(done.starts_with("Node.js installed"), "{done}");
    let node = env.node().expect("the IDE's node");
    assert!(node.starts_with(tools.path().join("data/node")));
    let out = std::process::Command::new(&node).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "v24.99.0");
    assert!(job.log.iter().any(|l| l.contains("SHA-256 checked")));
    // npm comes with it; the servers' PATH has it first.
    assert_eq!(crate::fe_install::npm(&env).unwrap().program, node);
    assert!(!env.tool_env().is_empty());

    // A checksum that does not match: nothing installed.
    let tools = tempfile::tempdir().unwrap();
    let (dist, server) = node_dist(true);
    let env = FeEnv {
        data: Some(tools.path().join("data")),
        path: Some(empty.into_os_string()),
        dev_servers: false,
        node_dist: dist,
    };
    let mut job = InstallJob::start(Install::Node, Path::new("/"), &env);
    let error = job.wait(Duration::from_secs(30)).unwrap().unwrap_err();
    server.join().unwrap();
    assert!(error.contains("does not match its SHA-256"), "{error}");
    assert!(env.ide_node().is_none());
}

// ---------------------------------------------------------------------------
// The real tools (BLOCKED without them)
// ---------------------------------------------------------------------------

fn tools_dir(var: &str) -> Option<PathBuf> {
    match std::env::var_os(var) {
        Some(dir) if Path::new(&dir).join("node_modules").is_dir() => Some(PathBuf::from(dir)),
        _ => {
            eprintln!("BLOCKED: {var} missing; this real-tools gate did not run");
            None
        }
    }
}

/// A project whose `node_modules` is the one of `tools`.
#[cfg(unix)]
fn real_project(tools: &Path, files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let (dir, root) = project(files);
    std::os::unix::fs::symlink(tools.join("node_modules"), root.join("node_modules")).unwrap();
    (dir, root)
}

/// Opens a project with its real frontend tools (no PHP server).
fn open_real(root: &Path, files: Vec<PathBuf>) -> crate::PhpIdeApp {
    let mut app = crate::PhpIdeApp::new(root.to_path_buf(), false, files);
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
        |app| {
            app.fe.iter().all(|s| s.running())
                && app.fe.prettier.as_ref().is_none_or(|p| p.running())
        },
    );
    app
}

#[cfg(unix)]
fn real_prettier(var: &str, major: &str) {
    let Some(tools) = tools_dir(var) else { return };
    let (_dir, root) = real_project(
        &tools,
        &[
            ("package.json", r#"{"name":"p","private":true}"#),
            (".prettierrc", r#"{"semi":false,"singleQuote":true}"#),
            (".prettierignore", "ignored.ts\n"),
            ("a.ts", "const   a = \"x\";\nlet b={c:1}\n"),
            ("styles.scss", "a{color:red;b{margin:0}}\n"),
            ("data.yaml", "a:   1\nb:\n    - x\n"),
            ("README.md", "*  one\n*  two\n"),
            ("ignored.ts", "x   =  1\n"),
        ],
    );
    let a = root.join("a.ts");
    let files: Vec<PathBuf> = [
        "a.ts",
        "styles.scss",
        "data.yaml",
        "README.md",
        "ignored.ts",
    ]
    .iter()
    .map(|f| root.join(f))
    .collect();
    let mut app = open_real(&root, files);
    assert_eq!(app.fe.plan.formatter, Formatter::Prettier);
    let label = app.fe.prettier.as_ref().unwrap().label();
    assert!(label.starts_with(&format!("Prettier {major}.")), "{label}");
    eprintln!("REAL: {label}");

    for (name, expected) in [
        ("a.ts", "const a = 'x'\nlet b = { c: 1 }\n"),
        (
            "styles.scss",
            "a {\n  color: red;\n  b {\n    margin: 0;\n  }\n}\n",
        ),
        ("data.yaml", "a: 1\nb:\n  - x\n"),
        ("README.md", "- one\n- two\n"),
    ] {
        let path = root.join(name);
        app.ws.open_file(&path);
        app.reformat_code();
        wait(name, Duration::from_secs(30), &mut app, |app| {
            app.intel.formatting.is_none()
        });
        assert_eq!(text_of(&app, &path), expected, "{name}: {}", app.ws.message);
    }
    let ignored = root.join("ignored.ts");
    app.ws.open_file(&ignored);
    app.reformat_code();
    wait("ignored", Duration::from_secs(30), &mut app, |app| {
        app.intel.formatting.is_none()
    });
    assert!(
        app.ws.message.contains(".prettierignore"),
        "{}",
        app.ws.message
    );

    // A selection (Prettier's range formatting).
    app.ws.open_file(&a);
    {
        let buffer = app.ws.active_buffer_mut().unwrap();
        let end = buffer.document.len_chars();
        buffer.insert(end, "let   c  =  [1,2]\n");
        buffer.insert(0, "let   z = 0\n");
    }
    let text = text_of(&app, &a);
    let start = text.find("let   c").unwrap();
    app.editors.select(&mut app.ws, start, text.chars().count());
    app.reformat_code();
    wait("range", Duration::from_secs(30), &mut app, |app| {
        app.intel.formatting.is_none()
    });
    assert_eq!(
        text_of(&app, &a),
        "let   z = 0\nconst a = 'x'\nlet b = { c: 1 }\nlet c = [1, 2]\n"
    );

    // On save.
    app.settings.js_save_reformat = true;
    app.save_command();
    wait("save", Duration::from_secs(30), &mut app, |app| {
        !app.save_actions.busy()
    });
    assert_eq!(
        disk(&a),
        "let z = 0\nconst a = 'x'\nlet b = { c: 1 }\nlet c = [1, 2]\n"
    );

    // While typing.
    app.settings.js_format_on_type = true;
    type_at_end(&mut app, "let   d  =  {e:1};");
    wait("on type", Duration::from_secs(30), &mut app, |app| {
        text_of(app, &a).ends_with("let d = { e: 1 }")
            || text_of(app, &a).ends_with("let d = { e: 1 };")
    });
    eprintln!("REAL: {label} formatted TS, SCSS, YAML and Markdown, a range, on save and on type");
}

#[cfg(unix)]
#[test]
fn gate_real_prettier_3() {
    real_prettier("PHPIDE_TEST_PRETTIER3", "3");
}

#[cfg(unix)]
#[test]
fn gate_real_prettier_2() {
    real_prettier("PHPIDE_TEST_PRETTIER2", "2");
}

/// typescript-language-server (no on-type formatting of its own: verified
/// on 6.0.3 and 6.1.0; range formatting instead), Biome (its own for `}`,
/// `]` and `)`; range formatting for `;` and Enter), dprint (range
/// formatting) and Oxfmt (whole-file formatting only).
#[cfg(unix)]
#[test]
fn gate_real_format_on_type_with_every_formatter() {
    let Some(tools) = tools_dir("PHPIDE_TEST_FRONTEND_TOOLS") else {
        return;
    };
    for (config, formatter) in [
        (None, Formatter::Language),
        (Some(("biome.json", "{}")), Formatter::Tool(FeKind::Biome)),
        (
            // Its TypeScript plugin, from npm (cached by dprint after the
            // first download).
            Some((
                "dprint.json",
                r#"{"plugins":["npm:@dprint/typescript@0.104.1"]}"#,
            )),
            Formatter::Tool(FeKind::Dprint),
        ),
        (
            Some((".oxfmtrc.json", "{}")),
            Formatter::Tool(FeKind::Oxfmt),
        ),
    ] {
        let mut files = vec![
            ("package.json", r#"{"name":"t","private":true}"#),
            ("a.ts", "const   keep = 1;\n"),
        ];
        files.extend(config);
        let (_dir, root) = real_project(&tools, &files);
        let a = root.join("a.ts");
        let mut app = open_real(&root, vec![a.clone()]);
        assert_eq!(app.fe.plan.formatter, formatter, "{:?}", app.fe.plan);
        if formatter == Formatter::Language {
            let ts = app.fe.for_path(&a).unwrap();
            assert!(
                ts.client
                    .capabilities()
                    .on_type_formatting_triggers
                    .is_empty(),
                "typescript-language-server now has on-type formatting"
            );
        }
        // Biome opens a file asynchronously (it loads the project first):
        // an edit right after the open would reach it before the file.
        let settle = Instant::now();
        while settle.elapsed() < Duration::from_millis(1500) {
            pump(&mut app);
            std::thread::sleep(Duration::from_millis(20));
        }
        app.settings.js_format_on_type = true;
        app.ws.open_file(&a);
        type_at_end(&mut app, "let   b  =  2;");
        wait(
            &format!("{formatter:?} on type"),
            Duration::from_secs(30),
            &mut app,
            |app| text_of(app, &a).contains("let b = 2;"),
        );
        assert!(
            text_of(&app, &a).starts_with("const   keep = 1;\n"),
            "{formatter:?}: {}",
            text_of(&app, &a)
        );
        eprintln!(
            "REAL: format on type with {formatter:?}: {:?}",
            text_of(&app, &a)
        );
    }
}

/// The real npm and nodejs.org, into temporary folders: Prettier into a
/// project, typescript-language-server into the IDE's folder, Node.js
/// downloaded; then the IDE runs the server with that Node.
#[cfg(unix)]
#[test]
fn gate_real_installs() {
    if std::env::var_os("PHPIDE_TEST_NETWORK_INSTALL").is_none() {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_NETWORK_INSTALL missing; the real install gate did not run"
        );
        return;
    }
    let system = FeEnv::system();
    let data = tempfile::tempdir().unwrap();
    let (_dir, root) = project(&[
        ("package.json", r#"{"name":"real","private":true}"#),
        (".prettierrc", "{}"),
    ]);
    let env = FeEnv {
        data: Some(data.path().join("frontend")),
        dev_servers: false,
        ..system.clone()
    };
    let mut job = InstallJob::start(Install::Project("prettier"), &root, &env);
    let done = job.wait(Duration::from_secs(600)).unwrap();
    eprintln!("REAL: {done:?}");
    assert!(done.unwrap().starts_with("Added prettier 3."));
    let package = disk(&root.join("package.json"));
    assert!(package.contains("\"prettier\""), "{package}");
    assert!(crate::fe_servers::detect_with(&root, &env)
        .prettier
        .is_some());

    // Node.js downloaded (no node on the PATH for this environment).
    let no_node = tempfile::tempdir().unwrap();
    let env = FeEnv {
        path: Some(no_node.path().as_os_str().to_owned()),
        ..env
    };
    assert!(env.node().is_none());
    let mut job = InstallJob::start(
        Install::Ide {
            set: IdeSet::TypeScript,
            latest: false,
        },
        &root,
        &env,
    );
    let done = job.wait(Duration::from_secs(900)).unwrap();
    eprintln!(
        "REAL: {done:?} (log: {:?})",
        job.log.iter().take(6).collect::<Vec<_>>()
    );
    assert!(done.unwrap().contains("typescript-language-server 6.1.0"));
    let node = env.ide_node().expect("Node.js downloaded");
    let version = std::process::Command::new(&node)
        .arg("--version")
        .output()
        .unwrap();
    eprintln!(
        "REAL: the IDE's Node.js {}",
        String::from_utf8_lossy(&version.stdout).trim()
    );

    // The IDE runs the server it installed, with its Node.
    let (_dir2, root2) = project(&[("a.ts", "const a: number = 'x';\n")]);
    let mut app = crate::PhpIdeApp::new(root2.clone(), false, vec![root2.join("a.ts")]);
    if let Some(lsp) = app.lsp.take() {
        lsp.stop();
    }
    app.fe_env = env;
    app.restart_frontend_servers();
    let ts = app
        .fe
        .plan
        .launches
        .iter()
        .find(|l| l.kind == FeKind::TypeScript)
        .expect("TypeScript");
    assert!(
        ts.command.starts_with(&*data.path().to_string_lossy()),
        "{ts:?}"
    );
    let file = root2.join("a.ts");
    wait(
        "the IDE's typescript-language-server",
        Duration::from_secs(120),
        &mut app,
        |app| {
            app.ws
                .diagnostics
                .iter()
                .any(|d| d.path == file && d.message.contains("not assignable"))
        },
    );
    eprintln!("REAL: typescript-language-server from the IDE's folder, on the IDE's Node, reports the type error");
}
