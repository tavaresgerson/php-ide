//! Step 32.5: a long session, without a screen.
//!
//! [`long_session`] works in the IDE for `PHPIDE_SESSION_MINUTES` (120 by
//! default; the `Long session` workflow runs it every week) in cycles: open
//! a project with PHPantom, edit and save, complete, run a script, switch
//! Git branches under the IDE, take a debug connection, open a terminal
//! and a SQL console, close the project — two projects in turn.
//!
//! After every cycle, back on the Home screen, it samples the IDE's memory
//! (once the allocator has handed back what was freed), open files,
//! threads and child processes. It fails when the memory grows more than
//! 10% from the first cycles once warm (a fifth of the way) to the last
//! ones, when
//! files or threads keep growing, when a process the IDE started outlives
//! the project that started it (an orphan language server, shell or
//! script), or on an error in the IDE's log.
//!
//! ```text
//! PHPIDE_SESSION_MINUTES=10 cargo test --release -p phpide-ui long_session -- --ignored --nocapture
//! ```

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::time::{Duration, Instant};

use phpide_core::log::Logger;
use phpide_db::datasource::DataSource;
use phpide_db::DriverKind;

use crate::commands::Command;
use crate::corpus::{open_with_phpantom, Kept};
use crate::database::{PasswordChange, PendingRun};
use crate::headless::{descendants, heap_mb, ms, rss_mb, status_field, Headless};
use crate::run_debug::DebugStatus;

/// What is sampled after each cycle.
#[derive(Debug, Clone, Copy)]
struct Sample {
    /// Megabytes allocated and not freed (exact).
    heap: f64,
    /// Resident megabytes (with what the allocator keeps for later).
    memory: f64,
    files: usize,
    threads: f64,
    children: usize,
}

fn sample() -> Sample {
    let me = std::process::id();
    // Memory freed is handed back to the system first: what is left is
    // what the IDE still holds, not what the allocator keeps for later.
    // SAFETY: glibc's own call, no arguments to get wrong.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
    Sample {
        heap: heap_mb(),
        memory: rss_mb("self"),
        files: std::fs::read_dir("/proc/self/fd").map_or(0, |d| d.count()),
        threads: status_field("self", "Threads:"),
        children: descendants(me).len(),
    }
}

fn git(root: &Path, args: &[&str]) {
    let status = Process::new("git")
        .args([
            "-c",
            "user.name=PHP IDE",
            "-c",
            "user.email=ide@example.com",
        ])
        .args(args)
        .current_dir(root)
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

/// A small project in a Git repository: a class, a script, a SQLite file.
fn project(root: &Path, name: &str) {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("composer.json"),
        format!(
            r#"{{ "name": "acme/{name}", "autoload": {{ "psr-4": {{ "Acme\\": "src/" }} }} }}"#
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("src/Greeter.php"),
        "<?php\n\nnamespace Acme;\n\nclass Greeter\n{\n    public function greet(string $name): string\n    {\n        return 'Hello ' . $name;\n    }\n\n    public function twice(string $name): string\n    {\n        return $this->greet($name) . $this->greet($name);\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(root.join("run.php"), "<?php\necho 'ran', PHP_EOL;\n").unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "start"]);
}

/// A port nobody listens on.
fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(9003)
}

/// What Xdebug does for a request without breakpoints: connects, answers
/// `run` with "stopped", waits for the IDE to close.
fn xdebug_request(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => break stream,
            Err(e) if Instant::now() > deadline => panic!("connect: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(br#"<init xmlns="urn:debugger_protocol_v1" fileuri="file:///p/run.php" language="PHP" protocol_version="1.0" appid="1" idekey="PHPSTORM"></init>"#).unwrap();
    stream.write_all(&[0]).unwrap();
    let mut command = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).unwrap_or(0) == 1 && byte[0] != 0 {
        command.push(byte[0]);
    }
    let command = String::from_utf8_lossy(&command).into_owned();
    let id = command
        .split("-i ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("1")
        .to_string();
    let stopped = format!(
        r#"<response command="run" transaction_id="{id}" status="stopped" reason="ok"></response>"#
    );
    stream.write_all(stopped.as_bytes()).unwrap();
    stream.write_all(&[0]).unwrap();
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest);
}

/// Whether process `pid` still runs as `name` (not a pid since reused).
fn still_running(pid: u32, name: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .is_ok_and(|comm| comm.trim() == name.trim())
}

fn active_is(ide: &Headless, path: &Path) -> bool {
    ide.app.ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(path)
}

/// Whether step `name` runs (`PHPIDE_SESSION_SKIP` lists those that do not,
/// to find which one a growth comes from).
fn runs(name: &str) -> bool {
    !std::env::var("PHPIDE_SESSION_SKIP")
        .unwrap_or_default()
        .split(',')
        .any(|skip| skip.trim() == name)
}

/// One cycle of work in the project at `root`.
fn cycle(ide: &mut Headless, root: &Path, n: usize) {
    let wait = Duration::from_secs(60);
    open_with_phpantom(ide, Duration::from_secs(120));

    // Edit and save; complete after `$this->`.
    let greeter = root.join("src/Greeter.php");
    ide.app.open_file_tab(&greeter, false);
    ide.until("the class", wait, |app| {
        app.ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(greeter.as_path())
    });
    let end = ide.app.ws.active_buffer().unwrap().document.len_chars();
    ide.app
        .ws
        .active_buffer_mut()
        .unwrap()
        .insert(end, &format!("// cycle {n}\n"));
    ide.command(Command::Save);
    ide.until("the save", wait, |app| {
        app.ws.active_buffer().is_some_and(|b| !b.dirty)
    });
    if runs("complete") {
        let text = ide.app.ws.active_buffer().unwrap().document.text();
        let at = text.rfind("$this->").unwrap() + "$this->".len();
        ide.caret(text[..at].chars().count());
        ide.command(Command::Complete);
        ide.until("completion", wait, |app| {
            app.completion.open && !app.completion.visible().is_empty()
        });
        ide.key(eframe::egui::Key::Escape);
        ide.step();
    }

    if runs("run") {
        // Run a script.
        let script = root.join("run.php");
        ide.app.open_file_tab(&script, false);
        ide.until("the script", wait, |app| {
            app.ws.active_buffer().and_then(|b| b.path.as_deref()) == Some(script.as_path())
        });
        let runs = ide.app.rd.manager.sessions().len();
        ide.app.run_current_php();
        ide.until("the run", wait, |app| {
            app.rd.manager.sessions().len() > runs
                && app
                    .rd
                    .manager
                    .sessions()
                    .last()
                    .is_some_and(|s| !s.state.is_live())
        });
    }

    if runs("git") {
        // Branches switched under the IDE.
        let branch = format!("cycle-{n}");
        git(root, &["checkout", "-q", "-b", &branch]);
        std::fs::write(root.join("src/Other.php"), "<?php\n// other\n").unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "other"]);
        git(root, &["checkout", "-q", "main"]);
        git(root, &["branch", "-q", "-D", &branch]);
        let settle = Instant::now();
        while settle.elapsed() < Duration::from_secs(2) {
            ide.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    if runs("debug") {
        // A debug connection, from a browser's Xdebug.
        ide.app.rd.port = free_port();
        ide.app
            .rd
            .start_listening(root)
            .expect("listening for Xdebug");
        let port = ide.app.rd.port;
        let peer = std::thread::spawn(move || xdebug_request(port));
        while !peer.is_finished() {
            ide.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        peer.join().expect("the Xdebug request");
        ide.until("the debug session to end", wait, |app| {
            app.rd.status == DebugStatus::Listening
        });
        ide.app.rd.stop_listening();
    }

    if runs("terminal") {
        // A terminal.
        let ctx = ide.ctx.clone();
        ide.app.terminal.open(&ctx, root);
        ide.until("the shell", wait, |app| {
            app.terminal
                .sessions
                .first()
                .is_some_and(|s| !s.screen_text().trim().is_empty())
        });
        while !ide.app.terminal.sessions.is_empty() {
            ide.app.terminal.close(0);
        }
        ide.step();
    }

    if runs("sql") {
        // A SQL console on a SQLite file.
        // The same data source every cycle (saved again, not added).
        let mut source = DataSource::new("session", DriverKind::Sqlite);
        source.id = "session".into();
        source.database = "session.db".into();
        let id = source.id.clone();
        ide.app
            .db
            .save_source(source, PasswordChange::Keep)
            .expect("the data source");
        ide.app.db.open_console(&id, None);
        ide.step();
        let console = ide
            .app
            .ws
            .active_buffer()
            .and_then(|b| b.path.clone())
            .expect("the console");
        ide.app.db.run_sql(
            &console,
            PendingRun::new(vec!["SELECT 1 AS one".to_string()]),
        );
        ide.until("the query", wait, |app| {
            app.db
                .sql
                .files
                .get(&console)
                .is_some_and(|f| !f.is_running() && !f.log.is_empty())
        });
        assert!(active_is(ide, &console) || ide.app.ws.buffers.len() > 1);
    }

    // Back to the Home screen.
    ide.app.ws.buffers.iter_mut().for_each(|b| b.dirty = false);
    let ctx = ide.ctx.clone();
    ide.app.close_project(&ctx);
    ide.step();
}

#[test]
#[ignore = "long session; run weekly by .github/workflows/long-session.yml"]
fn long_session() {
    let minutes: f64 = std::env::var("PHPIDE_SESSION_MINUTES")
        .ok()
        .and_then(|m| m.parse().ok())
        .unwrap_or(120.0);
    let scratch = tempfile::tempdir().unwrap();
    let projects: Vec<PathBuf> = ["alpha", "beta"]
        .iter()
        .map(|name| {
            let root = scratch.path().join(name);
            project(&root, name);
            root
        })
        .collect();
    let me = std::process::id();
    let mut ide = Headless::new(&projects[0]);
    let log = Kept::default();
    ide.app.logger = Logger::new(Box::new(log.clone()));

    let started = Instant::now();
    // What the session keeps for itself is in the heap it measures: room
    // for every sample from the start, and only the processes still
    // running (two hours of them would grow like a leak of the IDE's).
    let mut samples: Vec<Sample> = Vec::with_capacity((minutes * 4.0) as usize + 16);
    let mut started_processes: BTreeSet<(u32, String)> = BTreeSet::new();
    let mut started_count = 0;
    let mut n = 0;
    while started.elapsed().as_secs_f64() < minutes * 60.0 || n < 10 {
        n += 1;
        let root = &projects[(n - 1) % 2];
        if n > 1 {
            let ctx = ide.ctx.clone();
            ide.app.load_project(root.clone(), &ctx);
            ide.step();
        }
        // Children of the IDE while the cycle runs: what it started.
        let done = std::sync::atomic::AtomicBool::new(false);
        let watch = std::thread::scope(|scope| {
            let watcher = scope.spawn(|| {
                let mut seen = BTreeSet::new();
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    seen.extend(descendants(me));
                    std::thread::sleep(Duration::from_millis(50));
                }
                seen
            });
            cycle(&mut ide, root, n);
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            watcher.join().unwrap_or_default()
        });
        started_count += watch.len();
        started_processes.extend(watch);
        // What the project started ends with it (a few frames to go).
        let closing = Instant::now();
        while !descendants(me).is_empty() && closing.elapsed() < Duration::from_secs(10) {
            ide.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        let left = descendants(me);
        assert!(
            left.is_empty(),
            "cycle {n}: processes left after closing the project: {left:?}"
        );
        // A second on the Home screen first: what it starts in the
        // background is in the sample every time, not by chance.
        let home = Instant::now();
        while home.elapsed() < Duration::from_secs(1) {
            ide.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        started_processes.retain(|(pid, name)| still_running(*pid, name));
        let now = sample();
        let widgets = ide.ctx.memory(|m| m.data.len());
        eprintln!(
            "MEASURE session cycle {n} at {:.1} min: heap {:.3} MB ({widgets} widget states, {} runs), resident {:.0} MB, {} open files, {} threads, frames p95 {}",
            started.elapsed().as_secs_f64() / 60.0,
            now.heap,
            ide.app.rd.manager.sessions().len(),
            now.memory,
            now.files,
            now.threads,
            ms(ide.percentile(0.95))
        );
        samples.push(now);
        ide.clear();
    }

    // Orphans: nothing the IDE started is still running.
    let alive: Vec<_> = started_processes
        .iter()
        .filter(|(pid, name)| still_running(*pid, name))
        .collect();
    assert!(alive.is_empty(), "orphan processes: {alive:?}");

    // Growth from the first cycles once warm (a fifth of the session in,
    // the third cycle at the earliest) to the last five. What is held
    // between cycles varies by tens of megabytes (what the last cycle
    // left in caches): the floor of each window is compared, which a leak
    // raises cycle after cycle.
    let floor = |values: &mut Vec<f64>| values.iter().copied().fold(f64::INFINITY, f64::min);
    let window = 5.min(samples.len() / 2);
    let warm_from = (samples.len() / 5).max(2).min(samples.len() - window);
    let warm: Vec<Sample> = samples[warm_from..warm_from + window].to_vec();
    let last: Vec<Sample> = samples[samples.len() - window..].to_vec();
    let of = |set: &[Sample], f: fn(&Sample) -> f64| floor(&mut set.iter().map(f).collect());
    let memory = (of(&warm, |s| s.heap), of(&last, |s| s.heap));
    let resident = (of(&warm, |s| s.memory), of(&last, |s| s.memory));
    let files = (of(&warm, |s| s.files as f64), of(&last, |s| s.files as f64));
    let threads = (of(&warm, |s| s.threads), of(&last, |s| s.threads));
    eprintln!(
        "MEASURE session: {n} cycles in {:.1} min; heap {:.1} → {:.1} MB, resident {:.0} → {:.0} MB, open files {} → {}, threads {} → {}, {} processes started and ended",
        started.elapsed().as_secs_f64() / 60.0,
        memory.0,
        memory.1,
        resident.0,
        resident.1,
        files.0,
        files.1,
        threads.0,
        threads.1,
        started_count
    );
    let errors = log.errors();
    assert!(errors.is_empty(), "errors in the IDE's log: {errors:#?}");
    assert!(
        memory.1 <= memory.0 * 1.10,
        "the heap grew from {:.1} to {:.1} MB",
        memory.0,
        memory.1
    );
    assert!(
        files.1 <= files.0 + 8.0,
        "open files grew from {} to {}",
        files.0,
        files.1
    );
    assert!(
        threads.1 <= threads.0 + 4.0,
        "threads grew from {} to {}",
        threads.0,
        threads.1
    );
    assert!(samples.iter().all(|s| s.children == 0));
}
