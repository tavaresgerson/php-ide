//! The IDE's side of opening and saving files off the UI thread (step
//! 32.3, see `phpide_core::file_io`): the workspace waits a few
//! milliseconds at most for a file operation, and what ends later is
//! followed up here, every frame — the status line, the language servers
//! told of the save, what waits for the saves (a run, a Git command,
//! closing tabs).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use phpide_core::file_io::{FileSystem, RealFs};
use phpide_core::log::Correlation;
use phpide_core::{Component, IdeError, IoEvent, SaveStart, Workspace};

use crate::PhpIdeApp;

/// How long the UI thread waits for a file operation. A local disk answers
/// in that time, and the file opens in the frame it was asked in; a slower
/// one is left to the worker, and the frame goes on.
///
/// The tests wait until each operation ends — the same worker, only more
/// patient — so what they check right after opening or saving is there; the
/// gate of the slow disk (`gate_file_io`) sets the IDE's own value.
#[cfg(not(test))]
pub(crate) const PATIENCE: Option<Duration> = Some(Duration::from_millis(4));
#[cfg(test)]
pub(crate) const PATIENCE: Option<Duration> = None;

/// How long closing the IDE waits for the saves still being written.
const EXIT_WAIT: Duration = Duration::from_secs(30);

/// The disk the IDE reads and writes.
pub(crate) fn real_fs() -> Arc<dyn FileSystem> {
    Arc::new(RealFs)
}

/// A workspace for `root` on `fs`, waiting `patience` for each operation.
pub(crate) fn workspace(
    root: PathBuf,
    fs: &Arc<dyn FileSystem>,
    patience: Option<Duration>,
) -> Workspace {
    let mut ws = Workspace::unscanned(root);
    ws.io.set_file_system(fs.clone());
    ws.io.set_patience(patience);
    ws
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl PhpIdeApp {
    /// The workspace of a project (or of the Home screen) for `root`.
    pub(crate) fn new_workspace(&self, root: PathBuf) -> Workspace {
        workspace(root, &self.file_system, self.file_patience)
    }

    /// Reads and writes through `fs` from now on, waiting `patience`.
    #[cfg(test)]
    pub(crate) fn use_file_system(&mut self, fs: Arc<dyn FileSystem>, patience: Option<Duration>) {
        self.file_system = fs.clone();
        self.file_patience = patience;
        self.ws.io.set_file_system(fs);
        self.ws.io.set_patience(patience);
    }

    /// Collects the file operations that ended (every frame).
    pub(crate) fn poll_files(&mut self, ctx: &eframe::egui::Context) {
        if !self.ws.io.has_waker() {
            let ctx = ctx.clone();
            self.ws
                .io
                .set_waker(Arc::new(move || ctx.request_repaint()));
        }
        for event in self.ws.poll_io() {
            self.on_file_event(event);
        }
    }

    /// Closing the IDE: the saves asked reach the disk first.
    pub(crate) fn finish_file_writes(&mut self) {
        for event in self.ws.wait_for_files(EXIT_WAIT) {
            self.on_file_event(event);
        }
    }

    fn on_file_event(&mut self, event: IoEvent) {
        match event {
            IoEvent::Opened(_) | IoEvent::OpenFailed(_) => {}
            IoEvent::Reloaded(path) => {
                self.ws.message = format!("{} reloaded from disk", file_name(&path));
            }
            IoEvent::Saved {
                buffer,
                path,
                result,
            } => {
                let saved = self.after_save(Some(&path), result);
                self.save_written(buffer, path, saved);
            }
        }
    }

    /// Saves buffer `i`: `Some(saved)` when the save ended by now, `None`
    /// while it is written (its end comes in [`PhpIdeApp::poll_files`]).
    /// Atomic (NFR-007-01), with the error's component, operation and
    /// action (NFR-005); the language servers hear of it (`didSave`).
    pub(crate) fn save_buffer_at(&mut self, i: usize) -> Option<bool> {
        let Some(buf) = self.ws.buffers.get(i) else {
            return Some(false);
        };
        if buf.readonly {
            self.ws.message = "the file is read-only (unlock it in the status bar)".to_string();
            return Some(false);
        }
        let path = buf.path.clone();
        match self.ws.start_save(i) {
            SaveStart::Done(result) => Some(self.after_save(path.as_deref(), result)),
            SaveStart::Writing => {
                let name = path.as_deref().map(file_name).unwrap_or_default();
                self.ws.message = format!("Saving {name}…");
                None
            }
        }
    }

    /// What follows a save: the status line, the log, the Git markers and
    /// the language servers. True when the file was written.
    fn after_save(&mut self, path: Option<&Path>, result: Result<(), IdeError>) -> bool {
        let buffer = path.and_then(|path| {
            self.ws
                .buffers
                .iter()
                .find(|b| b.path.as_deref() == Some(path))
        });
        let corr = Correlation::session(self.session).with_document(
            path.map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("<untitled>")),
            buffer.map(|b| b.document.revision()).unwrap_or_default(),
        );
        if let Err(e) = result {
            // The buffer stays modified and as it was: a short message and
            // what to do.
            self.ws.message = e.to_string();
            self.logger.error(
                Component::Core,
                &corr,
                "buffer_save_failed",
                &[("error", &e.log_line())],
            );
            return false;
        }
        self.ws.message = "Saved".to_string();
        self.logger
            .info(Component::Core, &corr, "buffer_saved", &[]);
        self.git_markers = None;
        if let (Some(path), Some(buffer)) = (path, buffer) {
            let text = buffer.document.text();
            if let Some(lsp) = &self.lsp {
                if phpide_php::Php::is_php_file(path) {
                    lsp.did_save(path, &text);
                }
            }
            for server in self.fe.iter().filter(|s| s.opened.contains_key(path)) {
                server.client.did_save(path, &text);
            }
        }
        true
    }
}
