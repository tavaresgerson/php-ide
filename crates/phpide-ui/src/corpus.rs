//! Step 32.4: the IDE on a real project, without a screen.
//!
//! `scripts/corpus.sh` clones Laravel, Symfony, WordPress and Magento at
//! fixed tags and runs [`corpus_project`] on each, in release: the IDE opens
//! the project with PHPantom, waits for the index, completes after the last
//! `$this->` of a fixed file, goes to the definition of the first method
//! called on `$this`, finds the usages of the file's class, asks the server
//! for a rename of it (the preview: nothing is applied), and opens the
//! largest PHP file of the project and pages through it.
//!
//! Measured (`MEASURE corpus …` lines): time until ready, the memory of the
//! IDE and of the server, the time of each step, and the frame times after
//! the index is ready (see [`crate::headless`]). It fails on a panic, an
//! error in the IDE's log, a step that finds nothing, or a budget exceeded.
//!
//! ```text
//! PHPIDE_CORPUS_ROOT=~/.cache/phpide-corpus/laravel-v13.46.0 \
//! PHPIDE_CORPUS_PROBE=src/Illuminate/Foundation/Application.php \
//! PHPIDE_CORPUS_BUDGETS="ready=240 ide=1500 server=3000 frame=16.6" \
//!   cargo test --release -p phpide-ui corpus_project -- --ignored --nocapture
//! ```

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use phpide_core::log::{LogSink, Logger};

use crate::commands::Command;
use crate::headless::{children, ms, rss_mb, Headless};
use crate::PhpIdeApp;

/// The limits a project must stay within (from `PHPIDE_CORPUS_BUDGETS`).
#[derive(Debug, Clone, Copy)]
struct Budgets {
    /// Seconds until the index is ready.
    ready: f64,
    /// Megabytes the IDE holds once ready and after the steps.
    ide: f64,
    /// Megabytes the language server holds.
    server: f64,
    /// Milliseconds of the 95th percentile frame.
    frame: f64,
}

impl Budgets {
    fn from_env() -> Self {
        let mut budgets = Budgets {
            ready: 600.0,
            ide: 2000.0,
            server: 6000.0,
            frame: 16.6,
        };
        let text = std::env::var("PHPIDE_CORPUS_BUDGETS").unwrap_or_default();
        for pair in text.split_whitespace() {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let Ok(value) = value.parse::<f64>() else {
                continue;
            };
            match key {
                "ready" => budgets.ready = value,
                "ide" => budgets.ide = value,
                "server" => budgets.server = value,
                "frame" => budgets.frame = value,
                _ => {}
            }
        }
        budgets
    }
}

/// The errors of the IDE's log (only those: a long session would hold
/// every line of hours in memory).
#[derive(Clone, Default)]
pub(crate) struct Kept(pub Arc<Mutex<Vec<String>>>);

impl LogSink for Kept {
    fn write_line(&self, line: &str) {
        if line.split_whitespace().nth(1) != Some("ERROR") {
            return;
        }
        if let Ok(mut lines) = self.0.lock() {
            lines.push(line.to_string());
        }
    }
}

impl Kept {
    /// The lines logged as errors.
    pub(crate) fn errors(&self) -> Vec<String> {
        self.0.lock().map(|lines| lines.clone()).unwrap_or_default()
    }
}

/// Memory of the language servers this process started.
fn server_mb() -> f64 {
    children(std::process::id())
        .into_iter()
        .filter(|(_, name)| name.contains("phpantom"))
        .map(|(pid, _)| rss_mb(&pid.to_string()))
        .sum()
}

/// Every PHP file of the project, with its size.
fn php_files(root: &Path) -> Vec<(PathBuf, u64)> {
    let mut found = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if entry.file_name() != ".git" {
                    dirs.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "php") {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                found.push((path, size));
            }
        }
    }
    found
}

/// The active file and the caret: what a navigation changes.
fn place(app: &PhpIdeApp) -> (Option<PathBuf>, usize) {
    (
        app.ws.active_buffer().and_then(|b| b.path.clone()),
        app.cursor_char,
    )
}

/// Char offset of byte `byte` of `text`.
fn chars(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

/// Line and UTF-16 column of byte `byte`.
fn line_col(text: &str, byte: usize) -> (usize, usize) {
    let line = text[..byte].matches('\n').count();
    let start = text[..byte].rfind('\n').map_or(0, |n| n + 1);
    (line, text[start..byte].encode_utf16().count())
}

/// Starts PHPantom on the open project and waits until its index is ready
/// (work reported and over, or none reported for 30 s); how long it took.
pub(crate) fn open_with_phpantom(ide: &mut Headless, limit: Duration) -> Duration {
    let started = Instant::now();
    ide.app.settings.lsp_engine = "phpantom".into();
    ide.app.restart_lsp();
    assert_eq!(
        ide.app.lsp_name, "PHPantom",
        "{:?}",
        ide.app.lsp_start_error
    );
    let mut seen_work = false;
    let mut quiet_since: Option<Instant> = None;
    while started.elapsed() < limit {
        ide.step();
        let busy = ide.app.lsp.as_ref().and_then(|lsp| {
            matches!(lsp.status(), phpide_lsp::LspStatus::Running(_))
                .then(|| !lsp.progress().is_empty())
        });
        match busy {
            Some(true) => {
                seen_work = true;
                quiet_since = None;
            }
            Some(false) => {
                let since = *quiet_since.get_or_insert_with(Instant::now);
                let settled = if seen_work { 2 } else { 30 };
                if since.elapsed() > Duration::from_secs(settled) {
                    break;
                }
            }
            None => quiet_since = None,
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    started.elapsed()
}

#[test]
#[ignore = "corpus of real projects; run by scripts/corpus.sh"]
fn corpus_project() {
    let Some(root) = std::env::var_os("PHPIDE_CORPUS_ROOT").map(PathBuf::from) else {
        panic!("PHPIDE_CORPUS_ROOT is not set (see scripts/corpus.sh)");
    };
    let probe = root.join(std::env::var("PHPIDE_CORPUS_PROBE").unwrap_or_default());
    assert!(probe.is_file(), "no probe file {}", probe.display());
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let budgets = Budgets::from_env();
    let files = php_files(&root);
    eprintln!("MEASURE corpus {name}: {} PHP files", files.len());

    // Open, with PHPantom, and wait for the index.
    let mut ide = Headless::new(&root);
    let log = Kept::default();
    ide.app.logger = Logger::new(Box::new(log.clone()));
    let ready = open_with_phpantom(&mut ide, Duration::from_secs_f64(budgets.ready * 2.0));
    let ide_ready = rss_mb("self");
    let server_ready = server_mb();
    eprintln!(
        "MEASURE corpus {name}: ready in {:.1} s; memory IDE {ide_ready:.0} MB, server {server_ready:.0} MB",
        ready.as_secs_f64()
    );
    // The frames of the start (fonts, the first layout) are not counted.
    ide.clear();

    // Completion after the last `$this->` of the probe file.
    ide.app.open_file_tab(&probe, false);
    ide.mark("completion");
    ide.until("the probe file", Duration::from_secs(30), |app| {
        app.ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(probe.as_path())
    });
    let text = ide.app.ws.active_buffer().unwrap().document.text();
    let at = text.rfind("$this->").expect("a `$this->` in the probe") + "$this->".len();
    ide.caret(chars(&text, at));
    ide.command(Command::Complete);
    let completion = ide.until("completion", Duration::from_secs(60), |app| {
        app.completion.open && !app.completion.visible().is_empty()
    });
    let items = ide.app.completion.visible().len();
    eprintln!(
        "MEASURE corpus {name}: completion {} ({items} items)",
        ms(completion)
    );
    ide.key(egui::Key::Escape);
    ide.step();

    // Go to the definition of the first method called on `$this`.
    ide.mark("definition");
    let call = regex::Regex::new(r"\$this->([A-Za-z_][A-Za-z0-9_]*)\(").unwrap();
    let method = call.captures(&text).expect("a method called on $this");
    let name_at = method.get(1).unwrap().start();
    ide.caret(chars(&text, name_at));
    let before = place(&ide.app);
    ide.app.ws.message.clear();
    ide.command(Command::GotoDefinition);
    let definition = ide.until("the definition", Duration::from_secs(60), |app| {
        place(app) != before || app.ws.message.starts_with("no ")
    });
    assert_ne!(place(&ide.app), before, "{}", ide.app.ws.message);
    eprintln!(
        "MEASURE corpus {name}: definition of {} in {}",
        &method[1],
        ms(definition)
    );

    // Usages of the probe's class (or of the method, in a file without one).
    ide.mark("usages");
    ide.app.open_file_tab(&probe, false);
    ide.step();
    let class =
        regex::Regex::new(r"(?m)^(?:abstract |final |readonly )*class ([A-Za-z_][A-Za-z0-9_]*)")
            .unwrap();
    let symbol_at = class
        .captures(&text)
        .map(|c| c.get(1).unwrap().start())
        .unwrap_or(name_at);
    ide.caret(chars(&text, symbol_at));
    ide.app.search.results.clear();
    ide.app.ws.message.clear();
    let before = place(&ide.app);
    ide.command(Command::FindUsages);
    // A list in the Find tool window, or the one usage opened.
    let usages = ide.until("the usages", Duration::from_secs(120), |app| {
        !app.search.results.is_empty() || place(app) != before || app.ws.message.starts_with("no ")
    });
    assert!(
        !ide.app.ws.message.starts_with("no "),
        "{}",
        ide.app.ws.message
    );
    let found = ide.app.search.results.len().max(1);
    eprintln!(
        "MEASURE corpus {name}: usages in {} ({found} found)",
        ms(usages)
    );

    // The rename the server would make (not applied).
    ide.mark("rename");
    let (line, col) = line_col(&text, symbol_at);
    let rename = ide
        .app
        .lsp
        .as_ref()
        .unwrap()
        .rename(&probe, line, col, "RenamedForTheCorpus");
    let asked = Instant::now();
    let edit = loop {
        ide.step();
        if let Ok(edit) = rename.try_recv() {
            break edit;
        }
        assert!(
            asked.elapsed() < Duration::from_secs(120),
            "timed out: the rename"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let edits = edit["changes"]
        .as_object()
        .map(|files| {
            files
                .values()
                .map(|e| e.as_array().map_or(0, Vec::len))
                .sum::<usize>()
        })
        .or_else(|| {
            edit["documentChanges"].as_array().map(|docs| {
                docs.iter()
                    .map(|d| d["edits"].as_array().map_or(0, Vec::len))
                    .sum()
            })
        })
        .unwrap_or(0);
    eprintln!(
        "MEASURE corpus {name}: rename preview in {} ({edits} edits)",
        ms(asked.elapsed())
    );
    assert!(edits > 0, "the rename changes nothing: {edit}");

    // The largest PHP file, paged through.
    ide.mark("largest file");
    let (largest, size) = files
        .iter()
        .max_by_key(|(_, size)| *size)
        .cloned()
        .expect("PHP files");
    ide.app.open_file_tab(&largest, false);
    let opening = ide.until("the largest file", Duration::from_secs(60), |app| {
        app.ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(largest.as_path())
    });
    ide.caret(0);
    let lines = ide.app.ws.active_buffer().unwrap().document.line_count();
    let paged = Instant::now();
    for _ in 0..(lines / 30).clamp(10, 400) {
        ide.key(egui::Key::PageDown);
        ide.step();
    }
    eprintln!(
        "MEASURE corpus {name}: largest file {} ({} KB, {lines} lines) opened in {}, paged in {}",
        largest.strip_prefix(&root).unwrap_or(&largest).display(),
        size / 1024,
        ms(opening),
        ms(paged.elapsed())
    );

    // Budgets.
    let ide_mb = rss_mb("self");
    let server = server_mb();
    let p95 = ide.percentile(0.95);
    eprintln!(
        "MEASURE corpus {name}: slowest frame of each step: {}",
        ide.parts()
    );
    eprintln!(
        "MEASURE corpus {name}: frames p50 {} p95 {} max {} ({} frames); memory IDE {ide_mb:.0} MB, server {server:.0} MB",
        ms(ide.percentile(0.5)),
        ms(p95),
        ms(ide.percentile(1.0)),
        ide.frames.len()
    );
    let errors = log.errors();
    assert!(errors.is_empty(), "errors in the IDE's log: {errors:#?}");
    assert!(
        ready.as_secs_f64() <= budgets.ready,
        "ready in {:.1} s, budget {} s",
        ready.as_secs_f64(),
        budgets.ready
    );
    assert!(
        ide_mb.max(ide_ready) <= budgets.ide,
        "IDE memory {ide_mb:.0} MB, budget {} MB",
        budgets.ide
    );
    assert!(
        server.max(server_ready) <= budgets.server,
        "server memory {server:.0} MB, budget {} MB",
        budgets.server
    );
    assert!(
        p95.as_secs_f64() * 1000.0 <= budgets.frame,
        "p95 frame {}, budget {} ms",
        ms(p95),
        budgets.frame
    );
}
