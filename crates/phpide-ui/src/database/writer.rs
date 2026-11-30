//! Writes off the UI thread, in order, finished before the IDE closes.

type WriteJob = Box<dyn FnOnce() + Send>;

/// One thread that writes files in the order they were saved: the
/// console's history and bindings, the catalog cache. A thread per save,
/// as before, could finish an older snapshot after a newer one — and the
/// IDE could close before any of them wrote (a file bound in the toolbar,
/// or the catalog a new window shows before connecting, was lost when the
/// window closed at once).
#[derive(Default)]
pub(crate) struct Writer {
    queue: std::sync::Mutex<Option<std::sync::mpsc::Sender<WriteJob>>>,
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Writer {
    pub(crate) fn run(&self, job: impl FnOnce() + Send + 'static) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.is_none() {
            let (sender, jobs) = std::sync::mpsc::channel::<WriteJob>();
            let thread = std::thread::Builder::new()
                .name("db-files".into())
                .spawn(move || {
                    for job in jobs {
                        job();
                    }
                });
            match thread {
                Ok(thread) => {
                    *queue = Some(sender);
                    *self.thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread);
                }
                // No thread: write here rather than not at all.
                Err(_) => {
                    job();
                    return;
                }
            }
        }
        if let Some(Err(error)) = queue.as_ref().map(|sender| sender.send(Box::new(job))) {
            (error.0)();
        }
    }

    /// Waits for the queued writes; a later save starts a new thread.
    pub(crate) fn finish(&self) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.finish();
    }
}
