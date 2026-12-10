//! The IDE driven frame by frame without a window, for the measurements of
//! the corpus (32.4) and of the long session (32.5).
//!
//! `egui_kittest` builds the accessibility tree on every frame — its tests
//! find widgets through it — and a normal session does not: here each frame
//! is the layout and the tessellation the user waits for, as `eframe` runs
//! it before handing the triangles to the GPU.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::commands::Command;
use crate::PhpIdeApp;

pub(crate) struct Headless {
    pub ctx: egui::Context,
    pub app: PhpIdeApp,
    time: f64,
    events: Vec<egui::Event>,
    /// How long each frame took, since the last [`Headless::clear`].
    pub frames: Vec<Duration>,
    /// Where each part of a run begins in `frames`: (name, index).
    marks: Vec<(String, usize)>,
}

impl Headless {
    /// The IDE on `root`, without a language server (start one with
    /// [`PhpIdeApp::restart_lsp`]).
    pub(crate) fn new(root: &Path) -> Self {
        let ctx = egui::Context::default();
        crate::design::install(&ctx, crate::design::Theme::default());
        let mut app = PhpIdeApp::new(root.to_path_buf(), false, Vec::new());
        if let Some(lsp) = app.lsp.take() {
            lsp.stop();
        }
        app.lsp_init = None;
        // As patient with the disk as outside the tests: a frame does not
        // wait for files read in the background.
        app.use_file_system(crate::file_io::real_fs(), Some(Duration::from_millis(4)));
        Headless {
            ctx,
            app,
            time: 0.0,
            events: Vec::new(),
            frames: Vec::new(),
            marks: Vec::new(),
        }
    }

    /// One frame, 1/60 s after the last.
    pub(crate) fn step(&mut self) -> Duration {
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            time: Some(self.time),
            events: std::mem::take(&mut self.events),
            focused: true,
            ..Default::default()
        };
        let started = Instant::now();
        let app = &mut self.app;
        let full = self.ctx.run_ui(raw, |ui| app.frame_ui(ui));
        let _ = self.ctx.tessellate(full.shapes, full.pixels_per_point);
        let took = started.elapsed();
        self.frames.push(took);
        took
    }

    /// Steps until `done`, up to `timeout`; how long it took.
    pub(crate) fn until(
        &mut self,
        what: &str,
        timeout: Duration,
        done: impl Fn(&PhpIdeApp) -> bool,
    ) -> Duration {
        let started = Instant::now();
        while !done(&self.app) {
            assert!(started.elapsed() < timeout, "timed out: {what}");
            self.step();
            std::thread::sleep(Duration::from_millis(2));
        }
        started.elapsed()
    }

    /// Presses and releases `key` in the next frame.
    pub(crate) fn key(&mut self, key: egui::Key) {
        for pressed in [true, false] {
            self.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }

    pub(crate) fn command(&mut self, command: Command) {
        let ctx = self.ctx.clone();
        self.app.dispatch_command(command, &ctx);
    }

    /// Puts the caret at char offset `pos` of the active file.
    pub(crate) fn caret(&mut self, pos: usize) {
        let app = &mut self.app;
        app.editors.set_caret(&mut app.ws, pos);
        app.cursor_char = pos;
        app.editors.request_focus();
        self.step();
        self.step();
    }

    /// The frame time at percentile `p` (0 to 1).
    pub(crate) fn percentile(&self, p: f64) -> Duration {
        let mut times = self.frames.clone();
        times.sort();
        times
            .get(((times.len().max(1) - 1) as f64 * p).round() as usize)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn clear(&mut self) {
        self.frames.clear();
        self.marks.clear();
    }

    /// The frames from here on belong to the part `name` (see
    /// [`Headless::parts`]).
    pub(crate) fn mark(&mut self, name: &str) {
        self.marks.push((name.to_string(), self.frames.len()));
    }

    /// Each part's frames: its name, count and slowest frame.
    pub(crate) fn parts(&self) -> String {
        let mut parts = Vec::new();
        for (i, (name, start)) in self.marks.iter().enumerate() {
            let end = self.marks.get(i + 1).map_or(self.frames.len(), |m| m.1);
            let slice = &self.frames[*start..end.max(*start)];
            let worst = slice.iter().max().copied().unwrap_or_default();
            parts.push(format!("{name} {} ({} frames)", ms(worst), slice.len()));
        }
        parts.join(", ")
    }
}

/// Resident memory of a process in megabytes (`self`, or a pid).
pub(crate) fn rss_mb(pid: &str) -> f64 {
    status_field(pid, "VmRSS:") / 1024.0
}

/// A number field of `/proc/<pid>/status` (`VmRSS:`, `Threads:`).
pub(crate) fn status_field(pid: &str, field: &str) -> f64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find(|l| l.starts_with(field))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse::<f64>().ok())
        })
        .unwrap_or(0.0)
}

/// The processes whose parent is `parent`: (pid, name).
pub(crate) fn children(parent: u32) -> Vec<(u32, String)> {
    let parent = parent.to_string();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // pid (comm) state ppid …: the name may hold spaces.
            let (head, rest) = stat.rsplit_once(") ")?;
            let ppid = rest.split_whitespace().nth(1)?;
            let name = head.split_once(" (")?.1.to_string();
            (ppid == parent).then_some((pid, name))
        })
        .collect()
}

/// Every process below `root`, children first.
pub(crate) fn descendants(root: u32) -> Vec<(u32, String)> {
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for child in children(parent) {
            parents.push(child.0);
            found.push(child);
        }
    }
    found
}

pub(crate) fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

/// Paging through a file that is one huge node — a PHP file returning an
/// array of 4,000 entries, like Symfony's emoji tables — in release
/// (`cargo test --release -p phpide-ui paging_cost -- --ignored
/// --nocapture`): every page of new lines within 16.6 ms. Each visible line
/// asked the highlighter alone walked the array's 4,000 children: 50 ms a
/// page, found by the corpus of real projects (32.4).
#[test]
#[ignore = "measurement; run in release"]
fn paging_cost_of_a_huge_array() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("table.php");
    let mut text = String::from("<?php\n\nreturn [\n");
    for n in 0..4000 {
        text.push_str(&format!(
            "    'key{n}' => 'value {n} with a few words to lay out on the line',\n"
        ));
    }
    text.push_str("];\n");
    std::fs::write(&file, text).unwrap();
    let mut ide = Headless::new(dir.path());
    ide.app.open_file_tab(&file, false);
    for _ in 0..30 {
        ide.step();
    }
    ide.caret(0);
    ide.clear();
    for _ in 0..100 {
        ide.key(egui::Key::PageDown);
        ide.step();
    }
    let p95 = ide.percentile(0.95);
    eprintln!(
        "MEASURE paging a 4,000-entry array: p50 {} p95 {}",
        ms(ide.percentile(0.5)),
        ms(p95)
    );
    assert!(p95 < Duration::from_micros(16_600), "p95 {}", ms(p95));
}

/// The test binary's allocator: the system's, counting the bytes in use,
/// so the long session (32.5) sees exactly what the IDE holds — the
/// resident memory also counts what the allocator keeps for later.
pub(crate) struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

// SAFETY: every call goes to the system allocator with the same layout;
// the counter is only a number.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            LIVE.fetch_add(
                new_size as isize - layout.size() as isize,
                Ordering::Relaxed,
            );
        }
        new
    }
}

/// Megabytes allocated by Rust code and not freed yet.
pub(crate) fn heap_mb() -> f64 {
    LIVE.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0)
}
