//! The workspace's side of [`crate::file_io`] (step 32.3): tabs that open
//! when their file has been read, clean buffers that take the text on disk,
//! and saves that end when the disk says so.
//!
//! Each of these asks the worker and waits as long as the patience of
//! [`Workspace::io`] allows. What ends in that time is done before the call
//! returns, as when it was synchronous; the rest ends in a later frame,
//! when the UI collects it with [`Workspace::poll_io`] and follows up on
//! the [`IoEvent`]s.
//!
//! While a save is being written its buffer stays modified (closing it
//! asks, as for any modified file) and [`Buffer::is_saving`] is true; when
//! the write ends the buffer is clean again unless it was edited
//! meanwhile.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{Component, IdeError};
use crate::file_io::{Done, Op};
use crate::{Buffer, Document, Workspace};

/// A tab asked for whose file is still being read.
#[derive(Debug)]
pub(crate) struct PendingOpen {
    path: PathBuf,
    preview: bool,
    cursor: Option<(usize, usize)>,
}

/// What ended in the background, for the UI to follow up.
#[derive(Debug)]
pub enum IoEvent {
    /// A tab opened, and is the active one.
    Opened(PathBuf),
    /// A file could not be opened (the status line says why).
    OpenFailed(PathBuf),
    /// A clean buffer took the text on disk.
    Reloaded(PathBuf),
    /// A save ended.
    Saved {
        buffer: u64,
        path: PathBuf,
        result: Result<(), IdeError>,
    },
}

/// How a save went by the time [`Workspace::start_save`] returned.
#[derive(Debug)]
pub enum SaveStart {
    /// Written, or refused (the buffer stays modified).
    Done(Result<(), IdeError>),
    /// Still being written: an [`IoEvent::Saved`] follows.
    Writing,
}

/// The error of a save, with what the user can do.
pub(crate) fn save_error(path: &Path, error: &std::io::Error) -> IdeError {
    IdeError::from_io(Component::Core, "save", &path.display().to_string(), error)
        .with_detail("your edits are kept in memory and the file stays modified")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Workspace {
    /// Opens `path` in a tab (or brings its tab forward), then puts the
    /// caret at `cursor`. A file still being read keeps the latest wishes.
    pub(crate) fn open_with(&mut self, path: &Path, preview: bool, cursor: Option<(usize, usize)>) {
        if let Some(pos) = self
            .buffers
            .iter()
            .position(|b| b.path.as_deref() == Some(path))
        {
            self.active = pos;
            self.touch_recent(path);
            if let Some((line0, col0)) = cursor {
                self.buffers[pos].request_cursor(line0, col0);
            }
            return;
        }
        if let Some(pending) = self.pending_opens.iter_mut().find(|p| p.path == path) {
            pending.preview &= preview;
            if cursor.is_some() {
                pending.cursor = cursor;
            }
            return;
        }
        let ticket = self.io.submit(Op::Open {
            path: path.to_path_buf(),
        });
        self.pending_opens.push(PendingOpen {
            path: path.to_path_buf(),
            preview,
            cursor,
        });
        for done in self.io.wait(&[ticket]) {
            self.finish(done);
        }
        if self.is_opening(path) {
            self.message = format!("Opening {}…", file_name(path));
        }
    }

    /// Whether `path` is being read for a tab.
    pub fn is_opening(&self, path: &Path) -> bool {
        self.pending_opens.iter().any(|p| p.path == path)
    }

    /// Saves buffer `index`: the text is encoded now (a character the
    /// encoding cannot store fails here, changing nothing) and written by
    /// the worker.
    pub fn start_save(&mut self, index: usize) -> SaveStart {
        let Some(buffer) = self.buffers.get_mut(index) else {
            return SaveStart::Done(Err(save_error(
                Path::new("untitled"),
                &std::io::Error::new(std::io::ErrorKind::NotFound, "no such tab"),
            )));
        };
        let (path, bytes, state) = match buffer.prepare_save() {
            Ok(prepared) => prepared,
            Err(e) => {
                let path = buffer
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("untitled"));
                return SaveStart::Done(Err(save_error(&path, &e)));
            }
        };
        buffer.saving += 1;
        let ticket = self.io.submit(Op::Save {
            buffer: buffer.id,
            path,
            state,
            bytes,
        });
        for done in self.io.wait(&[ticket]) {
            if let Some(IoEvent::Saved { result, .. }) = self.finish(done) {
                return SaveStart::Done(result);
            }
        }
        SaveStart::Writing
    }

    /// Rereads the open files among `changed` whose buffers are clean (a
    /// modified buffer keeps its edits). Returns the ones reloaded by now;
    /// the others come as [`IoEvent::Reloaded`].
    pub fn reload_clean_buffers(&mut self, changed: &[PathBuf]) -> Vec<PathBuf> {
        let ops: Vec<Op> = self
            .buffers
            .iter()
            .filter(|b| !b.dirty && !b.is_saving())
            .filter_map(|b| {
                let path = b.path.clone()?;
                changed.contains(&path).then_some(Op::Reload {
                    buffer: b.id,
                    path,
                    previous: b.encoding,
                })
            })
            .collect();
        let tickets: Vec<_> = ops.into_iter().map(|op| self.io.submit(op)).collect();
        if tickets.is_empty() {
            return Vec::new();
        }
        self.io
            .wait(&tickets)
            .into_iter()
            .filter_map(|done| match self.finish(done) {
                Some(IoEvent::Reloaded(path)) => Some(path),
                _ => None,
            })
            .collect()
    }

    /// What ended since the last call (the UI calls it every frame).
    pub fn poll_io(&mut self) -> Vec<IoEvent> {
        let done = self.io.poll();
        done.into_iter().filter_map(|d| self.finish(d)).collect()
    }

    /// Waits up to `timeout` for everything asked (closing the IDE).
    pub fn wait_for_files(&mut self, timeout: Duration) -> Vec<IoEvent> {
        let done = self.io.wait_idle(timeout);
        done.into_iter().filter_map(|d| self.finish(d)).collect()
    }

    /// Applies a result.
    fn finish(&mut self, done: Done) -> Option<IoEvent> {
        match done {
            Done::Opened { path, result } => {
                let at = self.pending_opens.iter().position(|p| p.path == path)?;
                let pending = self.pending_opens.remove(at);
                if self.message == format!("Opening {}…", file_name(&path)) {
                    self.message.clear();
                }
                match result {
                    Ok((text, encoding)) => {
                        let mut buffer =
                            Buffer::with_document(Document::new(&text), Some(path.clone()));
                        buffer.encoding = encoding;
                        self.insert_opened(buffer, pending.preview);
                        if let (Some((line0, col0)), Some(active)) =
                            (pending.cursor, self.active_buffer_mut())
                        {
                            active.request_cursor(line0, col0);
                        }
                        Some(IoEvent::Opened(path))
                    }
                    Err(e) => {
                        self.message = format!("could not open {}: {e}", path.display());
                        Some(IoEvent::OpenFailed(path))
                    }
                }
            }
            Done::Reloaded {
                buffer,
                path,
                result,
            } => {
                let target = self
                    .buffers
                    .iter_mut()
                    .find(|b| b.id == buffer && b.path.as_deref() == Some(path.as_path()))?;
                match result {
                    Ok((text, encoding)) => target
                        .apply_reload(&text, encoding)
                        .then_some(IoEvent::Reloaded(path)),
                    Err(e) => {
                        self.message = format!("could not reload {}: {e}", path.display());
                        None
                    }
                }
            }
            Done::Saved {
                buffer,
                path,
                state,
                result,
            } => {
                let result = result.map_err(|e| save_error(&path, &e));
                if let Some(target) = self.buffers.iter_mut().find(|b| b.id == buffer) {
                    target.finish_save(state, result.is_ok());
                }
                Some(IoEvent::Saved {
                    buffer,
                    path,
                    result,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
