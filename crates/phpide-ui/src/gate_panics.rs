//! Gate of step 32.2: a task the IDE runs in the Run tool window panics on
//! purpose; it ends with its error on screen (exit code 1, the message in
//! its output), and the IDE goes on: the next task runs, the editor takes
//! typing. The same for the thread of a SQL console's connection is in
//! `database/console_tests.rs`, for background jobs and the crash hook in
//! `phpide-core` (`jobs.rs`, `tests/crash_hook.rs`), for the Xdebug engine
//! in `phpide-dbgp` and `run_debug/listen/tests.rs`.

use std::path::PathBuf;
use std::sync::Arc;

use egui_kittest::kittest::Queryable;

use crate::ui_tests::{harness, project, step_until};

fn task_config() -> phpide_run::RunConfig {
    phpide_run::RunConfig::new(
        "broken",
        "Broken task",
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
    )
}

#[test]
fn gate_a_task_that_panics_shows_its_error_and_the_ide_goes_on() {
    let (_dir, root) = project();
    let app_php = root.join("src/App.php");
    let mut h = harness(&root, vec![app_php.clone()]);
    h.run_steps(2);
    let broken: phpide_run::session::TaskStarter = Arc::new(|| {
        phpide_exec::spawn_task("broken task", |out| {
            out.line("working");
            panic!("the task broke on purpose")
        })
    });
    {
        let app = h.state_mut();
        app.tw
            .set_visible(crate::toolwindows::ToolWindow::Run, true);
        let id = app
            .rd
            .manager
            .start_task(task_config(), "broken task", broken);
        app.rd.selected = Some(id);
    }
    step_until(&mut h, "the task to end", |h| {
        h.query_by_label("exit code 1").is_some()
    });
    let output = h
        .state()
        .rd
        .manager
        .sessions()
        .last()
        .map(|s| s.output().to_string())
        .unwrap_or_default();
    assert!(
        output.contains("The task failed: the task broke on purpose"),
        "{output}"
    );

    // The next task runs; the editor takes typing.
    let fine: phpide_run::session::TaskStarter = Arc::new(|| {
        phpide_exec::spawn_task("fine task", |out| {
            out.line("done");
            0
        })
    });
    {
        let app = h.state_mut();
        let mut config = task_config();
        config.id = "fine".into();
        let id = app.rd.manager.start_task(config, "fine task", fine);
        app.rd.selected = Some(id);
    }
    step_until(&mut h, "the next task", |h| {
        h.query_by_label("exit code 0").is_some()
    });
    h.state_mut()
        .ws
        .active_buffer_mut()
        .unwrap()
        .insert(0, "// still here\n");
    h.run_steps(2);
    assert!(h
        .state()
        .ws
        .active_buffer()
        .unwrap()
        .document
        .text()
        .starts_with("// still here\n"));
}
