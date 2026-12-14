//! Interaction tests: the real app driven through `egui_kittest` with
//! clicks found by their accessible labels.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::PhpIdeApp;

pub(crate) fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("vendor/acme")).unwrap();
    std::fs::write(root.join("vendor/acme/Lib.php"), "<?php\n").unwrap();
    std::fs::write(root.join("src/App.php"), "<?php\necho 'app';\n").unwrap();
    std::fs::write(root.join("composer.json"), "{}").unwrap();
    (dir, root)
}

pub(crate) fn harness(root: &Path, files: Vec<PathBuf>) -> Harness<'static, PhpIdeApp> {
    let root = root.to_path_buf();
    Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        // Frames 1/60 s apart, so two clicks in a row are a double click.
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |cc| {
            crate::design::install(&cc.egui_ctx, crate::design::Theme::default());
            let mut app = PhpIdeApp::new(root, false, files);
            // No language server in these tests: they exercise the shell.
            if let Some(lsp) = app.lsp.take() {
                lsp.stop();
            }
            app.lsp_init = None;
            app
        })
}

/// Steps the UI until `done` holds; background jobs finish in real time.
pub(crate) fn step_until(
    harness: &mut Harness<'static, PhpIdeApp>,
    what: &str,
    mut done: impl FnMut(&Harness<'static, PhpIdeApp>) -> bool,
) {
    // Generous: it only bounds a hang. Jobs and file watching run in real
    // time, slow on a machine busy with the rest of the suite.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        harness.step();
        if done(harness) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_run_header_cuts_the_command_line_before_the_exit_code() {
    use std::sync::Arc;
    let (_dir, root) = project();
    let mut harness = harness(&root, vec![]);
    harness.run_steps(2);
    let command = format!(
        "php vendor/bin/phpunit -c phpunit.xml --bootstrap vendor/autoload.php{}",
        " --filter OrderServiceTest".repeat(30)
    );
    let task: phpide_run::session::TaskStarter = {
        let command = command.clone();
        Arc::new(move || {
            phpide_exec::spawn_task(command.clone(), |out| {
                out.err_line("failed");
                1
            })
        })
    };
    let config = phpide_run::RunConfig::new(
        "long",
        "Long command",
        phpide_run::RunKind::HttpCollection {
            collection: PathBuf::from("http/api"),
            folder: None,
            environment: None,
            delay_ms: 0,
            bail: false,
            requests: vec![],
            data_file: None,
            iterations: 0,
            reports: Default::default(),
            parallel: false,
            tags: Vec::new(),
            exclude_tags: Vec::new(),
            tests_only: false,
            report_options: Default::default(),
        },
    );
    {
        let app = harness.state_mut();
        app.tw
            .set_visible(crate::toolwindows::ToolWindow::Run, true);
        let id = app.rd.manager.start_task(config, &command, task);
        app.rd.selected = Some(id);
    }
    step_until(&mut harness, "the exit code", |h| {
        h.query_by_label("exit code 1").is_some()
    });
    harness.run_steps(2);
    let status = harness.get_by_label("exit code 1").rect();
    let line = harness
        .query_all_by_label_contains("--bootstrap vendor/autoload.php")
        .next()
        .expect("the command line")
        .rect();
    assert!(
        line.max.x <= status.min.x,
        "the command line {line:?} runs into the exit code {status:?}"
    );
}

#[test]
fn composer_json_is_announced_only_when_it_changes() {
    let (_dir, root) = project();
    let mut harness = harness(&root, vec![]);
    harness.run_steps(2);
    // Steps until the watcher has seen a change and the IDE handled it.
    let settle = |h: &mut Harness<'static, PhpIdeApp>| {
        step_until(h, "the change", |h| {
            h.state().change_pending_since.is_some()
        });
        step_until(h, "the refresh", |h| {
            h.state().change_pending_since.is_none()
        });
    };

    // Another file changes: the status line keeps what it said.
    harness.state_mut().ws.message = "Reformatted App.php".into();
    std::fs::write(root.join("src/Other.php"), "<?php\n").unwrap();
    settle(&mut harness);
    assert_eq!(harness.state().ws.message, "Reformatted App.php");

    // composer.json itself changes: it is read again and announced.
    std::fs::write(root.join("composer.json"), r#"{"name": "acme/app"}"#).unwrap();
    settle(&mut harness);
    assert!(
        harness
            .state()
            .ws
            .message
            .starts_with("composer.json updated: acme/app"),
        "{}",
        harness.state().ws.message
    );
}

/// A run's output keeps its scroll position while the run is in the Run
/// tool window, and the position goes with the run: each run used to leave
/// it in egui's memory for the rest of the session (found by the long
/// session).
#[test]
fn a_run_that_goes_away_takes_its_scroll_position_along() {
    use std::sync::Arc;
    let (_dir, root) = project();
    let mut harness = harness(&root, vec![]);
    harness.run_steps(2);
    let task: phpide_run::session::TaskStarter = Arc::new(|| {
        phpide_exec::spawn_task("echo", |out| {
            out.line("ran");
            0
        })
    });
    let config = phpide_run::RunConfig::new(
        "collection",
        "A collection",
        phpide_run::RunKind::HttpCollection {
            collection: PathBuf::from("http/api"),
            folder: None,
            environment: None,
            delay_ms: 0,
            bail: false,
            requests: vec![],
            data_file: None,
            iterations: 0,
            reports: Default::default(),
            parallel: false,
            tags: Vec::new(),
            exclude_tags: Vec::new(),
            tests_only: false,
            report_options: Default::default(),
        },
    );
    let id = {
        let app = harness.state_mut();
        app.tw
            .set_visible(crate::toolwindows::ToolWindow::Run, true);
        let id = app.rd.manager.start_task(config, "echo", task);
        app.rd.selected = Some(id);
        id
    };
    step_until(&mut harness, "the run's output", |h| {
        h.query_by_label("exit code 0").is_some()
    });
    let scroll = harness
        .state()
        .rd
        .ui_ids
        .get(&id)
        .cloned()
        .unwrap_or_default();
    assert!(!scroll.is_empty(), "the output's scroll area is remembered");
    let kept = |h: &Harness<'static, PhpIdeApp>| {
        h.ctx.memory_mut(|m| {
            scroll.iter().any(|id| {
                m.data
                    .get_persisted::<egui::scroll_area::State>(*id)
                    .is_some()
            })
        })
    };
    assert!(kept(&harness));
    let ctx = harness.ctx.clone();
    harness.state_mut().close_project(&ctx);
    harness.run_steps(2);
    assert!(
        !kept(&harness),
        "the run is gone, and its scroll position too"
    );
    assert!(harness.state().rd.ui_ids.is_empty());
}

#[test]
fn closing_right_after_a_change_leaves_the_home_folder_alone() {
    let (_dir, root) = project();
    let mut harness = harness(&root, vec![]);
    harness.run_steps(2);
    std::fs::write(root.join("src/Other.php"), "<?php\n").unwrap();
    step_until(&mut harness, "the change", |h| {
        h.state().change_pending_since.is_some()
    });
    // Closed before the change is handled: the change was the project's,
    // and handling it on the Home screen read the whole home folder (the
    // file index and the HTTP collections; found by the long session).
    let ctx = harness.ctx.clone();
    harness.state_mut().close_project(&ctx);
    let until = Instant::now() + Duration::from_millis(800);
    while Instant::now() < until {
        harness.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    let app = harness.state();
    assert!(app.change_pending_since.is_none());
    assert!(!app.files.indexing(), "the home folder is being indexed");
    assert!(
        !app.http.scanning() && !app.http.scanned,
        "the home folder is being searched for HTTP collections"
    );
}

#[test]
fn project_tree_expands_folders_and_opens_files_on_click() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    step_until(&mut harness, "root folder listing", |h| {
        h.query_by_label("vendor").is_some()
    });
    assert!(
        harness.query_by_label("acme").is_none(),
        "vendor starts collapsed"
    );

    harness.get_by_label("vendor").click();
    step_until(&mut harness, "vendor listing", |h| {
        h.query_by_label("acme").is_some()
    });

    harness.get_by_label("src").click();
    step_until(&mut harness, "src listing", |h| {
        h.query_by_label("App.php").is_some()
    });
    harness.get_by_label("App.php").click();
    step_until(&mut harness, "file opened", |h| {
        h.state()
            .ws
            .active_buffer()
            .and_then(|b| b.path.clone())
            .is_some_and(|p| p.ends_with("src/App.php"))
    });
}

#[test]
fn closing_a_modified_tab_from_the_menu_asks_first() {
    let (_dir, root) = project();
    let file = root.join("src/App.php");
    let mut harness = harness(&root, vec![file.clone()]);
    harness.run_steps(2);
    harness
        .state_mut()
        .ws
        .active_buffer_mut()
        .unwrap()
        .insert(0, "// unsaved\n");

    harness.get_by_label("Main menu").click();
    harness.run_steps(2);
    harness.get_by_label("File").click();
    harness.run_steps(2);
    harness.get_by_label_contains("Close Tab").click();
    harness.run_steps(2);

    assert!(
        harness.state().pending_close.is_some(),
        "a confirmation must be pending"
    );
    harness.get_by_label("Cancel").click();
    harness.run_steps(2);
    let app = harness.state();
    assert!(app.pending_close.is_none());
    let buffer = app.ws.active_buffer().expect("tab still open");
    assert!(buffer.dirty);
    assert!(buffer.document.text().starts_with("// unsaved"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "<?php\necho 'app';\n",
        "nothing written to disk"
    );
}

#[test]
fn frozen_and_fake_status_items_are_not_shown() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    harness.run_steps(3);
    // Deploy was removed: the IDE does not deploy.
    for label in ["Processes", "Column", "Deploy"] {
        assert!(
            harness.query_by_label_contains(label).is_none(),
            "{label} must not be in the default build"
        );
    }
    assert!(harness.query_by_label("Ready").is_some());
}

#[test]
fn starting_without_a_project_shows_welcome_and_starts_no_project_work() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .build_eframe(move |cc| {
            crate::design::install(&cc.egui_ctx, crate::design::Theme::default());
            PhpIdeApp::new(root, true, Vec::new())
        });
    harness.run_steps(3);
    assert!(harness.query_by_label("Projects").is_some());
    let app = harness.state();
    assert!(
        app.lsp.is_none(),
        "no language server before a project is chosen"
    );
    assert!(
        app.watcher.is_none(),
        "no file watcher before a project is chosen"
    );
    assert!(
        app.ws.files.is_empty(),
        "no scan before a project is chosen"
    );
}

#[test]
fn shortcuts_with_extra_modifiers_run_their_own_command() {
    let (_dir, root) = project();
    let file = root.join("src/App.php");
    let mut harness = harness(&root, vec![file]);
    harness.run_steps(2);
    {
        let buffer = harness.state_mut().ws.active_buffer_mut().unwrap();
        buffer.insert(0, "// one\n");
    }
    let modifiers = |ctrl, shift| egui::Modifiers {
        ctrl,
        shift,
        ..Default::default()
    };
    harness.key_press_modifiers(modifiers(true, false), egui::Key::Z);
    harness.run_steps(2);
    let text =
        |h: &Harness<'static, PhpIdeApp>| h.state().ws.active_buffer().unwrap().document.text();
    assert!(!text(&harness).starts_with("// one"), "Ctrl+Z undoes");
    harness.key_press_modifiers(modifiers(true, true), egui::Key::Z);
    harness.run_steps(2);
    assert!(
        text(&harness).starts_with("// one"),
        "Ctrl+Shift+Z redoes (it used to run Undo)"
    );

    harness.key_press_modifiers(modifiers(true, true), egui::Key::N);
    harness.run_steps(2);
    let app = harness.state();
    assert!(app.palette.open, "Ctrl+Shift+N opens Go to File");
    assert_eq!(app.ws.buffers.len(), 1, "and does not create a new file");
}

fn active_text(h: &Harness<'static, PhpIdeApp>) -> String {
    h.state().ws.active_buffer().unwrap().document.text()
}

#[test]
fn opening_a_file_focuses_the_editor_and_shortcuts_edit_it() {
    let (_dir, root) = project();
    let file = root.join("src/App.php");
    let mut harness = harness(&root, vec![file]);
    harness.run_steps(3);
    assert_eq!(
        harness.query_all_by_label("Editor").count(),
        1,
        "one editor pane"
    );

    // The caret starts at the top: typing lands there without a click.
    // In one frame: the undo step groups what is typed within 1.5 s of
    // clock time, and a frame of a busy machine can take that long.
    for c in ["/", "/", " ", "x"] {
        harness.event(egui::Event::Text(c.into()));
    }
    harness.run_steps(1);
    assert_eq!(active_text(&harness), "// x<?php\necho 'app';\n");

    let ctrl = egui::Modifiers {
        ctrl: true,
        ..Default::default()
    };
    // Ctrl+D duplicates the line, Ctrl+/ toggles its comment.
    harness.key_press_modifiers(ctrl, egui::Key::D);
    harness.run_steps(2);
    assert_eq!(active_text(&harness), "// x<?php\n// x<?php\necho 'app';\n");
    harness.key_press_modifiers(ctrl, egui::Key::Slash);
    harness.run_steps(2);
    assert_eq!(active_text(&harness), "// x<?php\nx<?php\necho 'app';\n");

    // Ctrl+Z walks back through the three groups.
    for _ in 0..3 {
        harness.key_press_modifiers(ctrl, egui::Key::Z);
        harness.run_steps(2);
    }
    assert_eq!(active_text(&harness), "<?php\necho 'app';\n");
    assert!(!harness.state().ws.active_buffer().unwrap().dirty);
}

#[test]
fn split_shows_two_panes_of_one_buffer() {
    let (_dir, root) = project();
    let file = root.join("src/App.php");
    let mut harness = harness(&root, vec![file]);
    harness.run_steps(3);
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .dispatch_command(crate::commands::Command::SplitRight, &ctx);
    harness.run_steps(3);
    assert_eq!(harness.query_all_by_label("Editor").count(), 2);

    // Typing in one pane edits the shared buffer.
    harness.event(egui::Event::Text("A".into()));
    harness.run_steps(2);
    assert_eq!(active_text(&harness), "A<?php\necho 'app';\n");
    assert_eq!(harness.state().ws.buffers.len(), 1, "no second buffer");

    harness
        .state_mut()
        .dispatch_command(crate::commands::Command::Unsplit, &ctx);
    harness.run_steps(2);
    assert_eq!(harness.query_all_by_label("Editor").count(), 1);
}

fn tree_rows(h: &Harness<'static, PhpIdeApp>) -> Vec<String> {
    let app = h.state();
    let options = crate::project_tree::tree_options(app);
    app.files
        .visible_rows(&options)
        .iter()
        .map(|r| format!("{}{}", "  ".repeat(r.depth), r.entry.name))
        .collect()
}

fn focus_tree(h: &mut Harness<'static, PhpIdeApp>) {
    h.ctx
        .memory_mut(|m| m.request_focus(crate::project_tree::tree_id()));
    h.run_steps(2);
}

#[test]
fn project_tree_follows_the_active_file_and_navigates_by_keyboard() {
    let (_dir, root) = project();
    let file = root.join("src/App.php");
    let mut harness = harness(&root, vec![file.clone()]);
    step_until(&mut harness, "the tree to reveal the open file", |h| {
        tree_rows(h).contains(&"  App.php".to_string())
    });
    assert_eq!(harness.state().tree.selection, vec![file.clone()]);

    // Speed search: typing jumps to the first match; Enter opens it.
    focus_tree(&mut harness);
    for c in ["c", "o", "m", "p"] {
        harness.event(egui::Event::Text(c.into()));
        harness.run_steps(1);
    }
    assert_eq!(harness.state().tree.lead, Some(root.join("composer.json")));
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let app = harness.state();
    assert_eq!(app.ws.buffers.len(), 2);
    assert_eq!(
        app.ws.active_buffer().unwrap().path.as_deref(),
        Some(root.join("composer.json").as_path())
    );
    assert!(
        !app.ws.active_buffer().unwrap().preview,
        "Enter opens a permanent tab"
    );
    assert!(app.tree.speed.is_none());

    // Arrows: up to `vendor`, Right expands it, Left collapses it.
    focus_tree(&mut harness);
    harness.state_mut().tree.select_only(root.join("vendor"));
    harness.key_press(egui::Key::ArrowRight);
    step_until(&mut harness, "vendor to expand", |h| {
        tree_rows(h).contains(&"  acme".to_string())
    });
    harness.key_press(egui::Key::ArrowLeft);
    harness.run_steps(2);
    assert!(!tree_rows(&harness).contains(&"  acme".to_string()));
    harness.key_press(egui::Key::ArrowUp);
    harness.run_steps(1);
    assert_eq!(
        harness.state().tree.lead,
        Some(file),
        "the row above `vendor` is the last child of the open `src`"
    );
}

/// Project › New offers file templates: a typed one asks for a name and
/// adds the extension and the basic structure; a well-known file is
/// created at once.
#[test]
fn project_tree_creates_files_from_templates() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    step_until(&mut harness, "the tree", |h| !tree_rows(h).is_empty());
    focus_tree(&mut harness);
    harness.state_mut().tree.select_only(root.join("src"));
    harness.run_steps(1);
    let alt = egui::Modifiers {
        alt: true,
        ..Default::default()
    };
    harness.key_press_modifiers(alt, egui::Key::Insert);
    harness.run_steps(2);
    for label in [
        "HTML File",
        "JavaScript File",
        "Stylesheet",
        "Markdown File",
        "Docker Compose File",
        "Dockerfile",
    ] {
        assert!(
            harness.query_by_label(label).is_some(),
            "{label} is offered"
        );
    }
    // Typing filters; Enter takes the first match.
    for c in "html".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    for c in "index".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(1);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let page = root.join("src/index.html");
    let text = std::fs::read_to_string(&page).expect("index.html created");
    for part in [
        "<!DOCTYPE html>",
        "<head>",
        "<title>index</title>",
        "<body>",
        "</html>",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert_eq!(
        harness.state().ws.active_buffer().unwrap().path.as_deref(),
        Some(page.as_path())
    );

    // A Dockerfile needs no name.
    focus_tree(&mut harness);
    harness.state_mut().tree.select_only(root.join("src"));
    harness.run_steps(1);
    harness.key_press_modifiers(alt, egui::Key::Insert);
    harness.run_steps(2);
    for c in "dockerfile".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let docker = root.join("src/Dockerfile");
    assert!(std::fs::read_to_string(&docker)
        .unwrap()
        .starts_with("FROM php:"));
    assert!(harness.state().tree.dialog.is_none(), "no name asked");
    assert_eq!(
        harness.state().ws.active_buffer().unwrap().path.as_deref(),
        Some(docker.as_path())
    );
}

#[test]
fn project_tree_creates_renames_and_deletes_files() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    step_until(&mut harness, "the tree", |h| !tree_rows(h).is_empty());
    focus_tree(&mut harness);
    harness.state_mut().tree.select_only(root.join("src"));
    harness.run_steps(1);

    // Alt+Insert → PHP Class → name → Enter.
    harness.key_press_modifiers(
        egui::Modifiers {
            alt: true,
            ..Default::default()
        },
        egui::Key::Insert,
    );
    harness.run_steps(2);
    harness.get_by_label("PHP Class").click();
    harness.run_steps(3);
    for c in "Invoice".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(1);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let created = root.join("src/Invoice.php");
    let source = std::fs::read_to_string(&created).expect("class file created");
    assert!(source.contains("final class Invoice"), "{source}");
    assert_eq!(
        harness.state().ws.active_buffer().unwrap().path.as_deref(),
        Some(created.as_path()),
        "the new file opens"
    );

    // Shift+F6 renames; the open tab follows.
    focus_tree(&mut harness);
    harness.state_mut().tree.select_only(created.clone());
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F6);
    harness.run_steps(3);
    // The name without the extension is preselected.
    for c in "Bill".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(1);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let renamed = root.join("src/Bill.php");

    assert!(renamed.exists() && !created.exists());
    assert_eq!(
        harness.state().ws.active_buffer().unwrap().path.as_deref(),
        Some(renamed.as_path())
    );

    // Delete asks first, then closes the clean tab.
    focus_tree(&mut harness);
    harness.state_mut().tree.select_only(renamed.clone());
    harness.key_press(egui::Key::Delete);
    harness.run_steps(3);
    assert!(renamed.exists(), "nothing deleted before confirming");
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    assert!(!renamed.exists());
    assert!(harness.state().ws.buffers.is_empty());
}

#[test]
fn tabs_open_beside_the_active_one_switch_with_alt_arrows_and_reopen() {
    let (_dir, root) = project();
    std::fs::write(root.join("src/B.php"), "<?php\n").unwrap();
    let mut harness = harness(
        &root,
        vec![root.join("src/App.php"), root.join("composer.json")],
    );
    harness.run_steps(2);
    let names = |h: &Harness<'static, PhpIdeApp>| -> Vec<String> {
        h.state().ws.buffers.iter().map(|b| b.name()).collect()
    };
    assert_eq!(names(&harness), ["App.php", "composer.json"]);

    let alt = egui::Modifiers {
        alt: true,
        ..Default::default()
    };
    harness.key_press_modifiers(alt, egui::Key::ArrowLeft);
    harness.run_steps(1);
    assert_eq!(
        harness.state().ws.active,
        0,
        "Alt+Left selects the previous tab"
    );

    harness
        .state_mut()
        .open_file_tab(&root.join("src/B.php"), false);
    harness.run_steps(1);
    assert_eq!(names(&harness), ["App.php", "B.php", "composer.json"]);

    // Ctrl+F4 closes; Ctrl+Shift+T brings it back.
    harness.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::F4);
    harness.run_steps(1);
    assert_eq!(names(&harness), ["App.php", "composer.json"]);
    harness.key_press_modifiers(
        egui::Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        },
        egui::Key::T,
    );
    harness.run_steps(1);
    assert!(names(&harness).contains(&"B.php".to_string()));

    // A preview tab becomes permanent on double click.
    harness
        .state_mut()
        .open_file_tab(&root.join("vendor/acme/Lib.php"), true);
    harness.run_steps(2);
    assert!(harness.state().ws.active_buffer().unwrap().preview);
    // The tab, not the Run widget, the tree row or the breadcrumb with the
    // same name: the topmost label below the window header.
    let pos = harness
        .get_all_by_label("Lib.php")
        .map(|n| n.rect())
        .filter(|r| r.top() >= 39.0)
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap()
        .center();
    harness.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false, true, false] {
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    }
    assert!(!harness.state().ws.active_buffer().unwrap().preview);
}

pub(crate) fn home_harness(root: &Path, recents: Vec<String>) -> Harness<'static, PhpIdeApp> {
    let root = root.to_path_buf();
    Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .build_eframe(move |cc| {
            crate::design::install(&cc.egui_ctx, crate::design::Theme::default());
            let mut app = PhpIdeApp::new(root, true, Vec::new());
            app.settings.recent_projects = recents;
            app
        })
}

#[test]
fn home_filters_removes_and_opens_recent_projects() {
    let (_dir, root) = project();
    let other = root.join("vendor/acme");
    let recents = vec![root.display().to_string(), other.display().to_string()];
    let mut harness = home_harness(&root, recents);
    harness.run_steps(3);
    let root_name = root.file_name().unwrap().to_string_lossy().into_owned();
    assert!(harness
        .query_by_label(&format!("Open {root_name}"))
        .is_some());
    assert!(harness.query_by_label("Open acme").is_some());

    // The search keeps matching projects only.
    harness
        .get_by_role(egui::accesskit::Role::TextInput)
        .click();
    harness.run_steps(1);
    for c in "acme".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(2);
    assert!(harness
        .query_by_label(&format!("Open {root_name}"))
        .is_none());
    assert!(harness.query_by_label("Open acme").is_some());

    // Remove from the list: the folder stays on disk.
    harness
        .get_by_label("Remove acme from Recent Projects")
        .click();
    harness.run_steps(2);
    assert_eq!(harness.state().settings.recent_projects.len(), 1);
    assert!(other.exists());

    harness.get_by_label("Clear").click();
    harness.run_steps(2);
    harness.get_by_label(&format!("Open {root_name}")).click();
    harness.run_steps(3);
    let app = harness.state();
    assert!(app.project_open && !app.welcome_open);
    assert_eq!(app.ws.root, root);
}

#[test]
fn opening_a_second_project_asks_where() {
    let (_dir, root) = project();
    let other = root.join("vendor/acme");
    let mut harness = harness(&root, Vec::new());
    harness.run_steps(2);
    let ctx = harness.ctx.clone();
    harness.state_mut().open_project_at(other.clone(), &ctx);
    harness.run_steps(2);
    assert!(harness.query_by_label("New Window").is_some());
    harness.get_by_label("This Window").click();
    harness.run_steps(3);
    assert_eq!(harness.state().ws.root, other);
    assert!(harness.state().open_prompt.is_none());

    // Close Project goes back to Home.
    harness
        .state_mut()
        .dispatch_command(crate::commands::Command::CloseProject, &ctx);
    harness.run_steps(2);
    let app = harness.state();
    assert!(app.welcome_open && !app.project_open);
}

#[test]
fn attached_project_joins_the_tree_and_go_to_file() {
    let (_dir, root) = project();
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("Helper.php"), "<?php\n").unwrap();
    let mut harness = harness(&root, Vec::new());
    harness.run_steps(2);
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .open_project_at(other.path().to_path_buf(), &ctx);
    harness.run_steps(2);
    harness.get_by_label("Attach").click();
    let other_name = other
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    step_until(&mut harness, "the attached root in the tree", |h| {
        tree_rows(h).contains(&other_name) && tree_rows(h).contains(&"  Helper.php".to_string())
    });
    assert_eq!(
        harness.state().ws.root,
        root,
        "the window keeps its project"
    );
    step_until(
        &mut harness,
        "the index to include the attached files",
        |h| {
            h.state()
                .ws
                .files
                .iter()
                .any(|f| f.path.ends_with("Helper.php"))
        },
    );
}

#[test]
fn search_everywhere_tabs_recent_files_and_settings() {
    let (_dir, root) = project();
    let file = root.join("src/App.php");
    let mut harness = harness(&root, vec![file]);
    harness.run_steps(2);
    // Double Shift: two lone taps.
    for _ in 0..2 {
        harness.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        harness.run_steps(1);
        harness.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        harness.run_steps(1);
    }
    assert!(harness.state().palette.open);
    assert!(
        harness.query_all_by_label("App.php").count() >= 3,
        "recent files show before typing (tab, tree, palette)"
    );
    harness.key_press(egui::Key::Tab);
    harness.run_steps(1);
    assert_eq!(
        harness.state().palette.mode,
        crate::palette::PaletteMode::Classes
    );
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    harness.run_steps(1);
    assert_eq!(
        harness.state().palette.mode,
        crate::palette::PaletteMode::All
    );
    for c in ">color scheme".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(2);
    let app = harness.state();
    assert!(!app.palette.open);
    assert!(app.settings_dialog.open);
    assert_eq!(
        app.settings_dialog.page,
        crate::settings_dialog::SettingsPage::ColorScheme
    );
}

#[test]
fn select_in_offers_targets_and_reveals_the_file() {
    let (_dir, root) = project();
    let file = root.join("src/App.php");
    let mut harness = harness(&root, vec![file.clone()]);
    harness.run_steps(2);
    harness.state_mut().settings.tree_autoscroll_from_source = false;
    harness.state_mut().tree.selection.clear();
    harness.key_press_modifiers(
        egui::Modifiers {
            alt: true,
            ..Default::default()
        },
        egui::Key::F1,
    );
    harness.run_steps(2);
    assert!(harness.query_by_label("2. Files (file manager)").is_some());
    harness.key_press(egui::Key::Num1);
    harness.run_steps(3);
    assert!(harness.state().select_in.is_none());
    assert_eq!(harness.state().tree.selection, vec![file]);
}

/// Phase 4 gate: open project → edit → save → close, keyboard only.
#[test]
fn keyboard_only_open_edit_save_close() {
    let (_dir, root) = project();
    let mut harness = home_harness(&root, vec![root.display().to_string()]);
    harness.run_steps(3);
    // Home: the search field has the keyboard; Enter opens the first project.
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    assert!(
        harness.state().project_open,
        "Enter opens the selected project"
    );
    step_until(&mut harness, "the file index", |h| {
        !h.state().ws.files.is_empty()
    });

    // Go to File, type, Enter.
    harness.key_press_modifiers(
        egui::Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        },
        egui::Key::N,
    );
    harness.run_steps(2);
    for c in "App".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let file = root.join("src/App.php");
    assert_eq!(
        harness.state().ws.active_buffer().unwrap().path.as_deref(),
        Some(file.as_path())
    );

    // The editor has the keyboard: type and save.
    for c in "// ok\n".chars() {
        if c == '\n' {
            harness.key_press(egui::Key::Enter);
        } else {
            harness.event(egui::Event::Text(c.to_string()));
        }
        harness.run_steps(1);
    }
    harness.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::S);
    harness.run_steps(2);
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.starts_with("// ok\n"), "{saved:?}");

    // Esc from a tool window gives the keyboard back to the editor.
    harness.key_press_modifiers(
        egui::Modifiers {
            alt: true,
            ..Default::default()
        },
        egui::Key::Num6,
    );
    harness.run_steps(2);
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
    assert!(harness.state().editors.editor_focused);

    // Find Action → Close Project.
    harness.key_press_modifiers(
        egui::Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        },
        egui::Key::A,
    );
    harness.run_steps(2);
    for c in "close project".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let app = harness.state();
    assert!(app.welcome_open && !app.project_open);
}

/// RF-UI-05: failures pop up as a toast and stay in the Event Log.
#[test]
fn failures_become_toasts_and_land_in_the_event_log() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    harness.run_steps(2);
    harness.state_mut().ws.message = "Could not rename: permission denied".to_string();
    harness.run_steps(2);
    assert_eq!(harness.state().toasts.len(), 1);
    assert_eq!(harness.state().event_log.unread(), 1);
    assert!(harness.query_by_label("Notifications (1 new)").is_some());

    harness.get_by_label("Notifications (1 new)").click();
    harness.run_steps(2);
    assert!(harness
        .state()
        .tw
        .is_visible(crate::toolwindows::ToolWindow::Notifications));
    assert_eq!(harness.state().event_log.unread(), 0);
    assert!(!harness
        .query_all_by_label("Could not rename: permission denied")
        .collect::<Vec<_>>()
        .is_empty());
    harness.get_by_label("Clear All").click();
    harness.run_steps(2);
    assert!(harness.state().event_log.is_empty());
}

/// Phase 6: Alt+F12 opens a real shell; typing runs a command.
#[test]
fn terminal_runs_the_shell_on_a_pty() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    harness.run_steps(2);
    harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::F12);
    harness.run_steps(3);
    assert!(
        harness.state().terminal.focused,
        "the terminal has the keyboard"
    );
    step_until(&mut harness, "the shell", |h| {
        h.state()
            .terminal
            .sessions
            .first()
            .is_some_and(|s| !s.screen_text().is_empty())
    });
    for c in "echo phpide-$((40 + 2))".chars() {
        harness.event(egui::Event::Text(c.to_string()));
    }
    harness.key_press(egui::Key::Enter);
    step_until(&mut harness, "the command output", |h| {
        h.state().terminal.sessions[0]
            .screen_text()
            .lines()
            .any(|l| l.trim() == "phpide-42")
    });
    // Tab and arrows went to the shell, not to the IDE.
    harness.key_press(egui::Key::Tab);
    harness.run_steps(2);
    assert!(harness.state().terminal.focused);
    // Esc from Alt+F12 again hides it and gives the keyboard back.
    harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::F12);
    harness.run_steps(3);
    assert!(!harness.state().terminal.focused);
}

/// The editor keeps its size wherever the caret goes: the structure under
/// the caret is in the navigation bar, not in a strip above the editor
/// that came and went.
#[test]
fn the_editor_keeps_its_size_as_the_caret_moves() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let file = root.join("Cart.php");
    let text = "<?php\n\nnamespace App;\n\nclass Cart\n{\n    public function total(): int\n    {\n\n        return 0;\n    }\n}\n";
    std::fs::write(&file, text).unwrap();
    let mut harness = harness(&root, vec![file]);
    harness.run_steps(3);
    let editor = |h: &Harness<'static, PhpIdeApp>| h.get_by_label("Editor").rect();
    let before = editor(&harness);
    let caret = |h: &mut Harness<'static, PhpIdeApp>, pos: usize| {
        let app = h.state_mut();
        app.editors.set_caret(&mut app.ws, pos);
        app.cursor_char = pos;
        h.run_steps(4);
    };
    // Inside the method, then column 0 of the empty line in it, then the top.
    let method = text.find("return").unwrap();
    caret(&mut harness, method);
    assert!(
        harness.query_by_label("method total").is_some(),
        "the navigation bar shows the method"
    );
    assert_eq!(editor(&harness), before);
    let empty_line = text.find("{\n\n").unwrap() + 2;
    caret(&mut harness, empty_line);
    assert_eq!(editor(&harness), before);
    caret(&mut harness, 0);
    assert_eq!(editor(&harness), before);
}

/// When every shell exits or every tab is closed, the Terminal tool window
/// hides and is back where it started: opening it again starts a new shell.
#[test]
fn terminal_goes_back_to_the_start_when_every_shell_ends() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    harness.run_steps(2);
    let visible = |h: &Harness<'static, PhpIdeApp>| {
        h.state()
            .tw
            .is_visible(crate::toolwindows::ToolWindow::Terminal)
    };
    harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::F12);
    harness.run_steps(3);
    assert!(visible(&harness));
    assert_eq!(harness.state().terminal.sessions.len(), 1);
    // The tool window opens over a few frames, and the shell's prompt can
    // set the tab's title (OSC 0/2), which widens the tab and moves the
    // button after it: click once the prompt is there and the button stays
    // put (a click while it moved missed it on CI, runs 46 and 51), and
    // again if the click still came while it moved — the session opens in
    // the frame of the click, so a second click is never one too many.
    let mut last = None;
    let mut steady = 0;
    step_until(&mut harness, "the New Session button to settle", |h| {
        let prompt = !h.state().terminal.sessions[0]
            .screen_text()
            .trim()
            .is_empty();
        let rect = h.query_by_label("New Session").map(|node| node.rect());
        steady = if prompt && rect.is_some() && rect == last {
            steady + 1
        } else {
            0
        };
        last = rect;
        steady >= 5
    });
    for attempt in 1.. {
        harness.get_by_label("New Session").click();
        harness.run_steps(2);
        if harness.state().terminal.sessions.len() == 2 {
            break;
        }
        assert!(attempt < 10, "the New Session button never took the click");
        harness.run_steps(5);
    }

    // `exit` in the second shell closes its tab; the window stays.
    let second = harness.state().terminal.sessions[1].id;
    harness.state_mut().terminal.sessions[1].write(b"exit\r");
    step_until(&mut harness, "the second tab to close", |h| {
        h.state().terminal.sessions.len() == 1
    });
    assert!(visible(&harness));
    assert_ne!(harness.state().terminal.sessions[0].id, second);
    assert_eq!(harness.state().terminal.active, 0);

    // The shell's prompt can set the tab title (OSC 0/2), which widens the
    // tab and moves its close button: wait until the prompt is on screen and
    // the title stays put before clicking.
    let mut last = String::new();
    let mut steady = 0;
    step_until(&mut harness, "the shell prompt to settle", |h| {
        let session = &h.state().terminal.sessions[0];
        let title = session.title();
        if !session.screen_text().trim().is_empty() && title == last {
            steady += 1;
        } else {
            steady = 0;
            last = title;
        }
        steady >= 10
    });

    // Closing the last tab hides the window and gives the keyboard back.
    let close = format!("Close {}", harness.state().terminal.sessions[0].title());
    harness
        .get_all_by_label(&close)
        .find(|n| n.rect().top() > 400.0)
        .expect("the tab's close button")
        .click();
    step_until(&mut harness, "the last tab to close", |h| {
        h.state().terminal.sessions.is_empty()
    });
    assert!(!visible(&harness), "the tool window hid");
    assert!(!harness.state().terminal.focused);
    harness.run_steps(5);
    assert!(
        harness.state().terminal.sessions.is_empty(),
        "no shell starts while it is closed"
    );

    // Opening it again starts a fresh shell, named as the first one.
    harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::F12);
    harness.run_steps(3);
    assert!(visible(&harness));
    assert_eq!(harness.state().terminal.sessions.len(), 1);
    assert_eq!(harness.state().terminal.sessions[0].name, "Local");

    // The last shell exiting does the same as closing it.
    harness.state_mut().terminal.sessions[0].write(b"exit\r");
    step_until(&mut harness, "the window to hide", |h| !visible(h));
    assert!(harness.state().terminal.sessions.is_empty());
}

/// The Structure tool window lists the file's declarations from the syntax
/// tree with no language server, and a click on one jumps to its line.
#[test]
fn structure_lists_declarations_without_a_language_server() {
    let (_dir, root) = project();
    let file = root.join("src/Order.php");
    std::fs::write(
        &file,
        "<?php\nclass Order\n{\n    private int $total = 0;\n\n    public function placeOrderNow(): void\n    {\n    }\n}\n",
    )
    .unwrap();
    let mut harness = harness(&root, vec![file]);
    harness
        .state_mut()
        .tw
        .set_visible(crate::toolwindows::ToolWindow::Structure, true);
    step_until(&mut harness, "the structure", |h| {
        h.state().ws.outline.len() == 3
    });
    let listed: Vec<(String, String, usize)> = harness
        .state()
        .ws
        .outline
        .iter()
        .map(|e| (e.kind.clone(), e.name.clone(), e.depth))
        .collect();
    assert_eq!(
        listed,
        [
            ("class".to_string(), "Order".to_string(), 0),
            ("property".to_string(), "$total".to_string(), 1),
            ("method".to_string(), "placeOrderNow".to_string(), 1),
        ]
    );
    harness.run_steps(2);
    harness.get_by_label("placeOrderNow").click();
    harness.run_steps(3);
    let app = harness.state();
    let buffer = app.ws.active_buffer().unwrap();
    assert_eq!(
        buffer.document.rope().char_to_line(app.cursor_char),
        5,
        "the caret is on the method"
    );
}

/// View Breakpoints keeps its size inside the window: it used to grow a bit
/// every frame until its top and bottom ran past the window edges.
#[test]
fn breakpoints_dialog_fits_the_window_and_keeps_its_size() {
    let (_dir, root) = project();
    let mut harness = harness(&root, Vec::new());
    harness.run_steps(2);
    harness.state_mut().rd.breakpoints_dialog = Some(None);
    harness.run_steps(5);
    let dialog = |h: &Harness<'static, PhpIdeApp>| {
        h.ctx
            .memory(|m| m.area_rect(egui::Id::new("view-breakpoints")))
            .expect("the dialog is shown")
    };
    let first = dialog(&harness);
    harness.run_steps(60);
    let later = dialog(&harness);
    assert_eq!(first.size(), later.size(), "the dialog keeps its size");
    let window = harness.ctx.content_rect();
    assert!(window.contains_rect(later), "{later:?} fits in {window:?}");
}

/// Markdown files open with a formatting toolbar and a live preview: the
/// toolbar and Ctrl+B format the text, Enter continues lists, task boxes
/// tick in the source, the headings make the structure and the layout
/// switches between editor, both and preview.
#[test]
fn markdown_files_have_a_toolbar_and_a_preview() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let file = root.join("README.md");
    std::fs::write(&file, "# Title\n\n## Usage\n\n- [ ] one\n- item\n\nword\n").unwrap();
    let mut harness = harness(&root, vec![file]);
    harness.run_steps(4);
    for label in [
        "Markdown Preview",
        "Bold (Ctrl+B)",
        "Heading",
        "Table",
        "Editor",
    ] {
        assert!(harness.query_by_label(label).is_some(), "{label} is shown");
    }
    let text = |h: &Harness<'static, PhpIdeApp>| h.state().ws.buffers[0].document.text();
    let names: Vec<String> = harness
        .state()
        .ws
        .outline
        .iter()
        .map(|e| e.name.clone())
        .collect();
    assert_eq!(names, ["Title", "Usage"]);

    // Enter after a list item starts the next one.
    let source = text(&harness);
    let end_of_item = source.find("- item").unwrap() + "- item".len();
    {
        let app = harness.state_mut();
        app.editors.set_caret(&mut app.ws, end_of_item);
        app.editors.request_focus();
    }
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(1);
    harness.event(egui::Event::Text("two".into()));
    harness.run_steps(1);
    assert!(
        text(&harness).contains("- item\n- two\n"),
        "{}",
        text(&harness)
    );

    // Ctrl+B on the caret's word; the toolbar button does the same.
    let word = text(&harness).find("word").unwrap() + 1;
    {
        let app = harness.state_mut();
        app.editors.set_caret(&mut app.ws, word);
    }
    harness.run_steps(1);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    harness.run_steps(2);
    assert!(text(&harness).contains("**word**"), "{}", text(&harness));
    harness.get_by_label("Bold (Ctrl+B)").click();
    harness.run_steps(2);
    assert!(text(&harness).contains("\nword\n"), "{}", text(&harness));

    // The task box of the preview ticks the task in the text.
    harness.get_by_role(egui::accesskit::Role::CheckBox).click();
    harness.run_steps(2);
    assert!(text(&harness).contains("- [x] one"), "{}", text(&harness));

    // Preview only: no editor; the choice is kept.
    harness.get_by_label("Preview Only").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Editor").is_none());
    assert!(harness.query_by_label("Markdown Preview").is_some());
    assert_eq!(harness.state().settings.markdown_layout, "preview");
    harness.get_by_label("Editor Only").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Editor").is_some());
    assert!(harness.query_by_label("Markdown Preview").is_none());
}

/// The Color of a new data source is picked from swatches of the colors
/// themselves, not names alone.
#[test]
fn data_source_colors_are_picked_from_their_swatches() {
    use phpide_db::datasource::SourceColor;
    let (_dir, root) = project();
    let mut harness = harness(&root, vec![]);
    harness.run_steps(2);
    harness
        .state_mut()
        .tw
        .set_visible(crate::toolwindows::ToolWindow::Database, true);
    harness.state_mut().db.dialog = Some(crate::database::dialog_new_for_tests(
        phpide_db::DriverKind::PostgreSql,
    ));
    // The dialog settles its size and place in its first frames.
    harness.run_steps(8);
    harness.get_by_label("None").click();
    harness.run_steps(3);
    for name in ["Red", "Orange", "Yellow", "Green", "Blue", "Violet", "Gray"] {
        assert!(harness.query_by_label(name).is_some(), "{name} in the list");
    }
    harness.get_by_label("Orange").click();
    harness.run_steps(3);
    let dialog = harness.state().db.dialog.as_ref().expect("the dialog");
    assert_eq!(dialog.source.color, Some(SourceColor::Orange));
    assert!(harness.query_by_label("Orange").is_some(), "shown chosen");
    // Each color is the hue its name says, apart from the others.
    let theme = crate::design::Theme::default();
    let colors: Vec<egui::Color32> = SourceColor::ALL
        .iter()
        .map(|c| crate::database::source_color_for_tests(&theme, *c))
        .collect();
    for (i, a) in colors.iter().enumerate() {
        for b in &colors[i + 1..] {
            assert_ne!(a, b, "two data source colors look the same");
        }
    }
    let rgb = |i: usize| (colors[i].r(), colors[i].g(), colors[i].b());
    let (r, g, b) = rgb(1);
    assert!(r > g && g > b, "Orange is orange: {r} {g} {b}");
    let (r, g, b) = rgb(2);
    assert!(r > b + 60 && g > b + 60, "Yellow is yellow: {r} {g} {b}");
    let (r, g, b) = rgb(4);
    assert!(b > r && b > g, "Blue is blue: {r} {g} {b}");
}

/// The completion list shows twelve rows, and the documentation next to it
/// is wide and tall enough for a PHP signature and its parameters.
#[test]
fn completion_shows_twelve_rows_and_room_for_documentation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let file = root.join("index.php");
    let text = "<?php\n\necho str";
    std::fs::write(&file, text).unwrap();
    let mut harness = harness(&root, vec![file.clone()]);
    harness.run_steps(3);
    let pos = text.chars().count();
    {
        let app = harness.state_mut();
        app.editors.set_caret(&mut app.ws, pos);
        app.cursor_char = pos;
    }
    harness.run_steps(2);
    let items: Vec<serde_json::Value> = (0..30)
        .map(|i| {
            serde_json::json!({
                "label": format!("str_function_{i:02}"),
                "kind": 3,
                "detail": "function str_function(string $string, int $offset = 0): string",
                "documentation": { "kind": "markdown", "value": "Returns part of a string.\n\n- `$string` — The input string." }
            })
        })
        .collect();
    let items = phpide_lsp::parse_completions(&serde_json::json!({ "items": items }));
    // First a short answer, then the full one: the list grows with it.
    harness
        .state_mut()
        .completion
        .begin_local(&file, pos - 3, "str".into(), items[..1].to_vec());
    harness.run_steps(3);
    harness
        .state_mut()
        .completion
        .begin_local(&file, pos - 3, "str".into(), items);
    harness.run_steps(4);
    let first = harness.get_by_label("str_function_00").rect();
    let twelfth = harness.get_by_label("str_function_11").rect();
    let row = first.height();
    assert!(
        (twelfth.top() - first.top() - 11.0 * row).abs() < 1.0,
        "twelve rows one under the other: {first:?} {twelfth:?}"
    );
    let popup = harness
        .ctx
        .memory(|m| m.area_rect(egui::Id::new("completion-popup")))
        .expect("the popup");
    assert!(
        twelfth.bottom() <= popup.bottom(),
        "the twelfth row is inside the popup {popup:?}"
    );
    assert!(
        popup.width() >= 460.0 + 480.0,
        "the list and the documentation side by side: {popup:?}"
    );
}
