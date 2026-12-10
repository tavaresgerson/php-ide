//! Opening, reloading and saving files off the UI thread (step 32.3).
//!
//! The IDE reads and writes the files of its tabs through [`FileSystem`], a
//! port (D33): [`RealFs`] is the disk, and a test puts another in its place
//! ([`SlowFs`], a disk that takes its time). [`FileIo`] runs the operations
//! on a worker thread of its own, one after the other in the order they
//! were asked — two saves of a file reach the disk in that order, and a
//! reload asked before a save reads what was there before it — and hands
//! the results back to the UI thread, which collects them every frame
//! ([`FileIo::poll`]).
//!
//! The UI thread may wait a little for an operation
//! ([`FileIo::set_patience`]): a local disk usually answers in that time,
//! and the IDE then behaves as if the call were synchronous (the file opens
//! in the frame it was asked in). A slow disk — a network mount, a drive
//! waking up — leaves the operation in the background, and the frame goes
//! on. Without a patience set, the caller waits until the operation ends.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::encoding::{self, Encoding};

/// Reads and writes whole files.
pub trait FileSystem: Send + Sync {
    /// The bytes of a file.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Replaces the bytes of a file without ever leaving it half written
    /// (see [`crate::fsutil::write_atomic`]).
    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
}

/// The disk.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFs;

impl FileSystem for RealFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        crate::fsutil::write_atomic(path, bytes)
    }
}

/// The disk, `delay` late on every read and write: the slow disk of the
/// tests that show the UI does not wait for it.
#[derive(Debug, Clone, Copy)]
pub struct SlowFs {
    pub delay: Duration,
}

impl FileSystem for SlowFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::thread::sleep(self.delay);
        RealFs.read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        std::thread::sleep(self.delay);
        RealFs.write(path, bytes)
    }
}

/// Which operation a result answers.
pub type Ticket = u64;

/// A finished operation.
#[derive(Debug)]
pub enum Done {
    /// A file read for a new tab: its text and the encoding it was in.
    Opened {
        path: PathBuf,
        result: io::Result<(String, Encoding)>,
    },
    /// The file of buffer `buffer` read again.
    Reloaded {
        buffer: u64,
        path: PathBuf,
        result: io::Result<(String, Encoding)>,
    },
    /// Buffer `buffer` written as it was at history state `state`.
    Saved {
        buffer: u64,
        path: PathBuf,
        state: u64,
        result: io::Result<()>,
    },
}

/// An operation for the worker.
#[derive(Debug)]
pub enum Op {
    /// Read a file and decode it in the encoding it appears to be in.
    Open { path: PathBuf },
    /// Read the file of `buffer` again (`previous`: the encoding it was
    /// read in, kept when the bytes allow it).
    Reload {
        buffer: u64,
        path: PathBuf,
        previous: Encoding,
    },
    /// Write `bytes`, buffer `buffer` at history state `state`.
    Save {
        buffer: u64,
        path: PathBuf,
        state: u64,
        bytes: Vec<u8>,
    },
}

impl Op {
    /// The operation done, with the file system's answer.
    fn perform(self, fs: &dyn FileSystem) -> Done {
        match self {
            Op::Open { path } => {
                let result = fs.read(&path).and_then(|bytes| encoding::detect(&bytes));
                Done::Opened { path, result }
            }
            Op::Reload {
                buffer,
                path,
                previous,
            } => {
                let result = fs
                    .read(&path)
                    .and_then(|bytes| encoding::redetect(&bytes, previous));
                Done::Reloaded {
                    buffer,
                    path,
                    result,
                }
            }
            Op::Save {
                buffer,
                path,
                state,
                bytes,
            } => {
                let result = fs.write(&path, &bytes);
                Done::Saved {
                    buffer,
                    path,
                    state,
                    result,
                }
            }
        }
    }

    /// The answer of an operation that failed with a panic.
    fn failed(key: Key, message: &str) -> Done {
        let error = || io::Error::other(format!("the file operation failed: {message}"));
        match key {
            Key::Open(path) => Done::Opened {
                path,
                result: Err(error()),
            },
            Key::Reload(buffer, path) => Done::Reloaded {
                buffer,
                path,
                result: Err(error()),
            },
            Key::Save(buffer, path, state) => Done::Saved {
                buffer,
                path,
                state,
                result: Err(error()),
            },
        }
    }

    fn key(&self) -> Key {
        match self {
            Op::Open { path } => Key::Open(path.clone()),
            Op::Reload { buffer, path, .. } => Key::Reload(*buffer, path.clone()),
            Op::Save {
                buffer,
                path,
                state,
                ..
            } => Key::Save(*buffer, path.clone(), *state),
        }
    }
}

/// What identifies an operation, kept to answer it if it panics.
enum Key {
    Open(PathBuf),
    Reload(u64, PathBuf),
    Save(u64, PathBuf, u64),
}

/// Called by the worker after each result (the UI asks for a frame).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

struct Job {
    ticket: Ticket,
    fs: Arc<dyn FileSystem>,
    waker: Option<Waker>,
    op: Op,
}

struct Worker {
    jobs: mpsc::Sender<Job>,
    done: mpsc::Receiver<(Ticket, Done)>,
}

/// The file operations of a workspace, on a worker thread.
pub struct FileIo {
    fs: Arc<dyn FileSystem>,
    patience: Option<Duration>,
    waker: Option<Waker>,
    worker: Option<Worker>,
    next: Ticket,
    /// Operations whose result has not been received yet.
    in_flight: usize,
    /// Results received while waiting for another one.
    ready: VecDeque<(Ticket, Done)>,
}

impl Default for FileIo {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FileIo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileIo")
            .field("patience", &self.patience)
            .field("in_flight", &self.in_flight)
            .field("ready", &self.ready.len())
            .finish()
    }
}

impl FileIo {
    /// The disk, waiting for every operation to end.
    pub fn new() -> Self {
        FileIo {
            fs: Arc::new(RealFs),
            patience: None,
            waker: None,
            worker: None,
            next: 0,
            in_flight: 0,
            ready: VecDeque::new(),
        }
    }

    /// The file system of the operations asked from now on.
    pub fn set_file_system(&mut self, fs: Arc<dyn FileSystem>) {
        self.fs = fs;
    }

    pub fn file_system(&self) -> Arc<dyn FileSystem> {
        self.fs.clone()
    }

    /// How long the caller waits for an operation before leaving it in
    /// the background (`None`: until it ends).
    pub fn set_patience(&mut self, patience: Option<Duration>) {
        self.patience = patience;
    }

    pub fn patience(&self) -> Option<Duration> {
        self.patience
    }

    /// Called after each result that comes from the worker.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    pub fn has_waker(&self) -> bool {
        self.waker.is_some()
    }

    /// Operations asked and not collected yet.
    pub fn busy(&self) -> bool {
        self.in_flight > 0 || !self.ready.is_empty()
    }

    /// Hands `op` to the worker.
    pub fn submit(&mut self, op: Op) -> Ticket {
        self.next += 1;
        let ticket = self.next;
        let job = Job {
            ticket,
            fs: self.fs.clone(),
            waker: self.waker.clone(),
            op,
        };
        match self.worker() {
            Some(worker) => match worker.jobs.send(job) {
                Ok(()) => self.in_flight += 1,
                // The worker is gone (it never is while `self` lives): the
                // operation runs here.
                Err(mpsc::SendError(job)) => {
                    let done = run(job.op, &*job.fs);
                    self.ready.push_back((ticket, done));
                }
            },
            None => {
                let done = run(job.op, &*job.fs);
                self.ready.push_back((ticket, done));
            }
        }
        ticket
    }

    fn worker(&mut self) -> Option<&Worker> {
        if self.worker.is_none() {
            let (jobs, job_rx) = mpsc::channel::<Job>();
            let (done_tx, done) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("phpide-file-io".into())
                .spawn(move || {
                    // Ends once the `FileIo` is dropped and the queue is
                    // empty: the saves asked before still reach the disk.
                    while let Ok(job) = job_rx.recv() {
                        let done = run(job.op, &*job.fs);
                        let _ = done_tx.send((job.ticket, done));
                        if let Some(waker) = &job.waker {
                            waker();
                        }
                    }
                });
            if spawned.is_ok() {
                self.worker = Some(Worker { jobs, done });
            }
        }
        self.worker.as_ref()
    }

    /// Takes one result from the worker, waiting up to `deadline` (`None`:
    /// as long as it takes). False when none came.
    fn receive(&mut self, deadline: Option<Instant>) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        if self.in_flight == 0 {
            return false;
        }
        let received = match deadline {
            None => worker.done.recv().ok(),
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                worker.done.recv_timeout(left).ok()
            }
        };
        match received {
            Some(result) => {
                self.in_flight -= 1;
                self.ready.push_back(result);
                true
            }
            None => false,
        }
    }

    /// The results of `tickets` that end within the patience; the others
    /// stay in the background and come later from [`FileIo::poll`].
    pub fn wait(&mut self, tickets: &[Ticket]) -> Vec<Done> {
        let deadline = self.patience.map(|patience| Instant::now() + patience);
        loop {
            let missing = tickets
                .iter()
                .any(|ticket| !self.ready.iter().any(|(t, _)| t == ticket));
            if !missing || !self.receive(deadline) {
                break;
            }
        }
        let mut found = Vec::new();
        let mut rest = VecDeque::new();
        for (ticket, done) in self.ready.drain(..) {
            if tickets.contains(&ticket) {
                found.push(done);
            } else {
                rest.push_back((ticket, done));
            }
        }
        self.ready = rest;
        found
    }

    /// Every result that came, without waiting.
    pub fn poll(&mut self) -> Vec<Done> {
        while self.receive(Some(Instant::now())) {}
        self.ready.drain(..).map(|(_, done)| done).collect()
    }

    /// Waits for every operation, up to `timeout`, and returns all the
    /// results not collected yet (closing the IDE: nothing is left
    /// unwritten).
    pub fn wait_idle(&mut self, timeout: Duration) -> Vec<Done> {
        let deadline = Some(Instant::now() + timeout);
        while self.in_flight > 0 && self.receive(deadline) {}
        self.ready.drain(..).map(|(_, done)| done).collect()
    }
}

/// Runs an operation; a panic in the file system answers with an error.
fn run(op: Op, fs: &dyn FileSystem) -> Done {
    let key = op.key();
    crate::diag::recover(move || op.perform(fs)).unwrap_or_else(|message| Op::failed(key, &message))
}

#[cfg(test)]
mod tests;
