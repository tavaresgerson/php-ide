//! Imports updated when files move (L-44).
//!
//! Every move of a JavaScript/TypeScript file or folder is followed by the
//! servers' import updates (`workspace/willRenameFiles`, TypeScript):
//! the moves made in the Project tool window (rename, cut and paste) and
//! the ones made outside the IDE (`git mv`, `mv` in a terminal, another
//! program), which the file watcher reports.
//!
//! - **Outside moves** are told apart from unrelated deletions and
//!   creations by [`MoveDetector`]: the system's renames (inotify pairs a
//!   rename's two halves, folders included), else a deleted file and a
//!   created one with the same content (length and hash, known from a scan
//!   of the project and from the watcher) or, when the content of the
//!   deleted file is unknown, the same name. Pairs inside one moved folder
//!   become that folder's move.
//! - **The request never blocks**: the files move at once; the servers are
//!   asked afterwards and their edits are applied when they answer, as one
//!   workspace edit (Edit › Undo Last Refactoring), with progress and
//!   Cancel in the status bar and a timeout (Settings › JavaScript and
//!   TypeScript).
//! - **The server computes against the old file.** A server that already
//!   saw the move on disk (TypeScript 7 drops the old file when the watcher
//!   reports it) finds nothing to update; so the moved files' text is
//!   opened in memory at the old paths for the request ("ghosts", closed
//!   when it is answered), and the edits it makes to the old paths are
//!   moved to the new ones.
//! - **Nothing is edited silently**: outside moves are offered in a
//!   notification ("2 files moved outside the IDE — update 3 imports?"),
//!   or applied at once when Settings say so; edits computed for a text
//!   that changed meanwhile are asked again, never applied.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use phpide_lsp::edits::{DocumentEdits, TextEdit, WorkspaceEdit};
use serde_json::Value;

use crate::fe_servers::FeKind;

/// Files larger than this have no content signature.
const MAX_SIGNED: u64 = 1024 * 1024;
/// Files the project scan signs at most.
const MAX_SCANNED: usize = 20_000;
/// Quiet time after the last change before moves are paired.
pub const SETTLE: Duration = Duration::from_millis(600);
/// How long a move made by the IDE is remembered (its watcher events are
/// not an outside move).
const IDE_MOVE_MEMORY: Duration = Duration::from_secs(10);
/// Edits computed for a text that changed are asked again this many times.
const ATTEMPTS: u8 = 3;

/// Folders never looked at: dependencies, build output, metadata.
const SKIPPED_DIRS: [&str; 10] = [
    ".git",
    ".idea",
    ".vscode",
    "node_modules",
    "vendor",
    "target",
    "build",
    "dist",
    ".next",
    ".turbo",
];

/// Content signature of a file: its length and a hash of its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sig {
    len: u64,
    hash: u64,
}

pub fn signature_of(bytes: &[u8]) -> Sig {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Sig {
        len: bytes.len() as u64,
        hash: hasher.finish(),
    }
}

/// The signature of a code file on disk (`None` for other files, folders
/// and big files).
pub fn signature(path: &Path) -> Option<Sig> {
    if !moves_code(path) || skipped(path) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SIGNED {
        return None;
    }
    std::fs::read(path).ok().map(|bytes| signature_of(&bytes))
}

/// Files whose moves change imports (what TypeScript resolves).
pub fn moves_code(path: &Path) -> bool {
    FeKind::TypeScript.accepts(path)
}

/// In a folder never looked at (`node_modules`, `.git`, `dist`…).
pub fn skipped(path: &Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|name| SKIPPED_DIRS.contains(&name))
    })
}

/// The code files under `dir` (folders never looked at left out), up to
/// `limit`.
pub fn code_files_under(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let name = entry.file_name();
                if !SKIPPED_DIRS.iter().any(|s| name == *s) {
                    stack.push(path);
                }
            } else if kind.is_file() && moves_code(&path) {
                out.push(path);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

/// Signs the project's code files (the watcher starts this in the
/// background), so a file deleted later is recognised where it reappears.
pub fn scan(root: &Path) -> Vec<(PathBuf, Sig)> {
    code_files_under(root, MAX_SCANNED)
        .into_iter()
        .filter_map(|path| signature(&path).map(|sig| (path, sig)))
        .collect()
}

/// A change the watcher saw, for the move detector.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    Created(PathBuf, Option<Sig>),
    /// A folder was created (what is moved into it may not be reported:
    /// see [`MoveDetector`]).
    CreatedDir(PathBuf),
    Changed(PathBuf, Option<Sig>),
    Deleted(PathBuf),
    /// The system reported both halves of a rename (files and folders).
    Renamed(PathBuf, PathBuf),
}

/// What the watcher makes of a rename the system reported whole: a move
/// of a code file or a folder; `None` for a file written whole and renamed
/// over the old one (how the IDE and many editors save: a change, not a
/// move).
pub fn rename_seen(from: &Path, to: &Path, to_is_dir: bool) -> Option<Seen> {
    (to_is_dir || (moves_code(from) && moves_code(to)))
        .then(|| Seen::Renamed(from.to_path_buf(), to.to_path_buf()))
}

/// What the detector gathered once changes settled, for the background
/// pairing ([`crate::services::moves::pair`]).
#[derive(Debug, Default)]
pub struct PairingInput {
    pub root: PathBuf,
    pub deleted: Vec<(PathBuf, Option<Sig>)>,
    pub created: Vec<(PathBuf, Option<Sig>)>,
    pub created_dirs: Vec<PathBuf>,
    pub renamed: Vec<(PathBuf, PathBuf)>,
}

/// Pairs the deletions and creations the watcher reports into moves. It
/// gathers on the UI thread (no I/O); the pairing, which reads files and
/// asks Git, runs in the background ([`crate::services::moves`]).
#[derive(Debug, Default)]
pub struct MoveDetector {
    /// Sorted: the files under a folder follow it.
    known: BTreeMap<PathBuf, Sig>,
    deleted: Vec<(PathBuf, Option<Sig>)>,
    created: Vec<(PathBuf, Option<Sig>)>,
    /// Folders created: what is moved into a folder just made can arrive
    /// before the system watches it (`mkdir lib && mv a.ts lib/`), so it is
    /// looked for there.
    created_dirs: Vec<PathBuf>,
    renamed: Vec<(PathBuf, PathBuf)>,
    last_event: Option<Instant>,
    /// Moves the IDE made itself, and when.
    ide: Vec<(PathBuf, PathBuf, Instant)>,
}

impl MoveDetector {
    /// Signatures from the project scan.
    pub fn learn(&mut self, known: Vec<(PathBuf, Sig)>) {
        for (path, sig) in known {
            self.known.entry(path).or_insert(sig);
        }
    }

    /// A move the IDE made: the watcher's report of it is not an outside
    /// move.
    pub fn ide_moved(&mut self, from: &Path, to: &Path, now: Instant) {
        self.ide.push((from.to_path_buf(), to.to_path_buf(), now));
        self.follow_known(from, to);
    }

    /// The known files at `path` and under it.
    fn known_under(&self, path: &Path) -> Vec<(PathBuf, Sig)> {
        self.known
            .range(path.to_path_buf()..)
            .take_while(|(p, _)| p.starts_with(path))
            .map(|(p, s)| (p.clone(), *s))
            .collect()
    }

    fn follow_known(&mut self, from: &Path, to: &Path) {
        for (path, sig) in self.known_under(from) {
            self.known.remove(&path);
            if let Ok(rest) = path.strip_prefix(from) {
                self.known.insert(to.join(rest), sig);
            }
        }
    }

    pub fn observe(&mut self, seen: Vec<Seen>, now: Instant) {
        let before =
            self.deleted.len() + self.created.len() + self.created_dirs.len() + self.renamed.len();
        for event in seen {
            match event {
                Seen::CreatedDir(path) => {
                    if !skipped(&path) {
                        self.created_dirs.push(path);
                    }
                }
                Seen::Created(path, sig) => {
                    if skipped(&path) {
                        continue;
                    }
                    if let Some(sig) = sig {
                        self.known.insert(path.clone(), sig);
                    }
                    if moves_code(&path) {
                        self.created.push((path, sig));
                    }
                }
                Seen::Changed(path, sig) => {
                    if let Some(sig) = sig {
                        self.known.insert(path, sig);
                    }
                }
                Seen::Deleted(path) => {
                    if skipped(&path) {
                        continue;
                    }
                    let sig = self.known.remove(&path);
                    // A folder: the files known in it went with it.
                    for (file, sig) in self.known_under(&path) {
                        self.known.remove(&file);
                        self.deleted.push((file, Some(sig)));
                    }
                    if moves_code(&path) {
                        self.deleted.push((path, sig));
                    }
                }
                Seen::Renamed(from, to) => {
                    if skipped(&from) || skipped(&to) {
                        continue;
                    }
                    self.follow_known(&from, &to);
                    self.renamed.push((from, to));
                }
            }
        }
        let after =
            self.deleted.len() + self.created.len() + self.created_dirs.len() + self.renamed.len();
        if after != before {
            self.last_event = Some(now);
        }
    }

    /// Tests: how many files' content is known.
    #[cfg(test)]
    pub fn known_len(&self) -> usize {
        self.known.len()
    }

    /// Something waits to be paired.
    pub fn busy(&self) -> bool {
        self.last_event.is_some()
    }

    /// What was seen, once changes have settled ([`SETTLE`]); nothing
    /// before that.
    pub fn take(&mut self, now: Instant, root: &Path) -> Option<PairingInput> {
        match self.last_event {
            Some(last) if now.duration_since(last) >= SETTLE => {}
            _ => return None,
        }
        self.last_event = None;
        // Nothing went: nothing moved (files created or saved).
        if self.deleted.is_empty() && self.renamed.is_empty() {
            self.created.clear();
            self.created_dirs.clear();
            return None;
        }
        Some(PairingInput {
            root: root.to_path_buf(),
            deleted: std::mem::take(&mut self.deleted),
            created: std::mem::take(&mut self.created),
            created_dirs: std::mem::take(&mut self.created_dirs),
            renamed: std::mem::take(&mut self.renamed),
        })
    }

    /// The pairing's result: the content it read is known now, and the
    /// moves the IDE made itself are dropped.
    pub fn paired(
        &mut self,
        moves: Vec<(PathBuf, PathBuf)>,
        learned: Vec<(PathBuf, Sig)>,
        now: Instant,
    ) -> Vec<(PathBuf, PathBuf)> {
        self.known.extend(learned);
        self.ide
            .retain(|(_, _, at)| now.duration_since(*at) < IDE_MOVE_MEMORY);
        moves
            .into_iter()
            .filter(|(from, to)| {
                !self
                    .ide
                    .iter()
                    .any(|(f, t, _)| from.starts_with(f) && to.starts_with(t))
            })
            .collect()
    }
}

/// Where `path` is after the moves (`None` when it did not move).
pub fn moved_to(path: &Path, renames: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    renames.iter().find_map(|(from, to)| {
        let rest = path.strip_prefix(from).ok()?;
        Some(if rest.as_os_str().is_empty() {
            to.clone()
        } else {
            to.join(rest)
        })
    })
}

/// Moves made one after the other as one set: `a → b` then `b → c` is
/// `a → c` (the servers only see where things are now).
pub fn compose(
    earlier: Vec<(PathBuf, PathBuf)>,
    later: Vec<(PathBuf, PathBuf)>,
) -> Vec<(PathBuf, PathBuf)> {
    let mut out = earlier;
    for (from, to) in later {
        let mut absorbed = false;
        for (_, end) in out.iter_mut() {
            if let Ok(rest) = end.strip_prefix(&from) {
                absorbed |= rest.as_os_str().is_empty();
                *end = if rest.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(rest)
                };
            }
        }
        if !absorbed {
            out.push((from, to));
        }
    }
    out.retain(|(from, to)| from != to);
    out
}

fn is_error(value: &Value) -> bool {
    value.get("code").is_some() && value.get("message").is_some()
}

fn start(edit: &TextEdit) -> (u32, u32) {
    (edit.start_line, edit.start_col_utf16)
}

fn end(edit: &TextEdit) -> (u32, u32) {
    (edit.end_line, edit.end_col_utf16)
}

/// The two edits cannot both apply (they overlap, or insert different
/// text at one place).
fn clash(a: &TextEdit, b: &TextEdit) -> bool {
    let overlap = start(a) < end(b) && start(b) < end(a);
    let same_insert = start(a) == end(a) && start(a) == start(b) && start(b) == end(b);
    overlap || same_insert
}

/// The servers' answers as one workspace edit on the files where they are
/// now: edits to an old path go to its new path; the same edit sent twice
/// (for the old and the new path, or by two servers) is kept once, and an
/// edit that clashes with one already kept is dropped.
pub fn merge_answers(answers: &[Value], renames: &[(PathBuf, PathBuf)]) -> WorkspaceEdit {
    let mut docs: Vec<DocumentEdits> = Vec::new();
    let mut moved: Vec<DocumentEdits> = Vec::new();
    for answer in answers {
        if answer.is_null() || is_error(answer) {
            continue;
        }
        let Some(parsed) = phpide_lsp::edits::parse_workspace_edit(answer) else {
            continue;
        };
        for doc in parsed.documents {
            match moved_to(&doc.path, renames) {
                Some(path) => moved.push(DocumentEdits {
                    path,
                    version: None,
                    edits: doc.edits,
                }),
                None => docs.push(doc),
            }
        }
    }
    let mut out: Vec<DocumentEdits> = Vec::new();
    for doc in docs.into_iter().chain(moved) {
        let index = match out.iter().position(|d| d.path == doc.path) {
            Some(index) => index,
            None => {
                out.push(DocumentEdits {
                    path: doc.path.clone(),
                    version: doc.version,
                    edits: Vec::new(),
                });
                out.len() - 1
            }
        };
        let kept = &mut out[index].edits;
        for edit in doc.edits {
            if kept.contains(&edit) || kept.iter().any(|k| clash(k, &edit)) {
                continue;
            }
            kept.push(edit);
        }
    }
    out.retain(|d| !d.edits.is_empty());
    WorkspaceEdit { documents: out }
}

/// "1 file" / "3 files".
pub fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// Moves whose files are being read (in the background) before the
/// servers are asked.
pub struct Preparing {
    outside: bool,
    apply: bool,
    attempt: u8,
    rx: mpsc::Receiver<crate::services::moves::MovedFiles>,
}

/// Imports asked to the servers for some moves.
pub struct ImportJob {
    pub renames: Vec<(PathBuf, PathBuf)>,
    /// The files moved outside the IDE.
    pub outside: bool,
    /// Apply what comes back (the user asked, the moves were made in the
    /// IDE, or Settings say so).
    pub apply: bool,
    pub started: Instant,
    timeout: Duration,
    /// One request per server: its kind, the request id and the answer.
    answers: Vec<(FeKind, i64, mpsc::Receiver<Value>)>,
    got: Vec<Value>,
    /// Files opened in memory at their old paths, by server.
    ghosts: Vec<(FeKind, PathBuf)>,
    /// Revision of each open buffer when asked.
    revisions: HashMap<PathBuf, u64>,
    attempt: u8,
}

/// Imports computed for outside moves, waiting for the user's answer.
pub struct PendingImports {
    pub renames: Vec<(PathBuf, PathBuf)>,
    pub edit: WorkspaceEdit,
    /// The text of each file the edit changes, as it was computed for.
    texts: Vec<(PathBuf, String)>,
}

impl PendingImports {
    /// "2 items moved outside the IDE — update 3 imports in 2 files?"
    pub fn question(&self) -> String {
        format!(
            "{} moved outside the IDE — update {} in {}?",
            count(self.renames.len(), "item"),
            count(self.edit.edit_count(), "import"),
            count(self.edit.documents.len(), "file")
        )
    }
}

/// The key of the notification that offers the update.
pub const TOAST_KEY: &str = "imports-moved-outside";

/// Moves, the import updates in flight and the one offered.
#[derive(Default)]
pub struct Moves {
    pub detector: MoveDetector,
    /// The pairing of what the watcher saw, running.
    pairing: Option<mpsc::Receiver<crate::services::moves::Paired>>,
    pub preparing: Vec<Preparing>,
    pub jobs: Vec<ImportJob>,
    pub pending: Option<PendingImports>,
}

impl Moves {
    /// Imports are being updated (files read, or the servers asked).
    pub fn updating(&self) -> bool {
        !self.preparing.is_empty() || !self.jobs.is_empty()
    }

    pub fn busy(&self) -> bool {
        self.updating() || self.pairing.is_some() || self.detector.busy()
    }

    /// For the status bar: the moves being updated and since when.
    pub fn progress(&self) -> Option<(usize, Duration)> {
        if let Some(job) = self.jobs.first() {
            return Some((job.renames.len(), job.started.elapsed()));
        }
        (!self.preparing.is_empty()).then_some((0, Duration::ZERO))
    }
}

impl crate::PhpIdeApp {
    /// Files moved by the IDE (Project tool window): the imports follow,
    /// in the background.
    pub(crate) fn update_imports_after_move(&mut self, renames: Vec<(PathBuf, PathBuf)>) {
        self.start_import_job(renames, false, true, 0);
    }

    /// Reads the moved files in the background, then asks the servers that
    /// update imports. Returns false when no server can.
    fn start_import_job(
        &mut self,
        renames: Vec<(PathBuf, PathBuf)>,
        outside: bool,
        apply: bool,
        attempt: u8,
    ) -> bool {
        let able = self
            .fe
            .iter()
            .any(|s| s.running() && s.client.capabilities().will_rename_files);
        if renames.is_empty() || !able {
            return false;
        }
        let open = self
            .ws
            .buffers
            .iter()
            .filter_map(|b| b.path.clone())
            .collect();
        let rx = crate::services::moves::read_moved(renames, open);
        self.moves.preparing.push(Preparing {
            outside,
            apply,
            attempt,
            rx,
        });
        true
    }

    /// The moved files are read: the servers get them at their old paths
    /// and are asked for the imports to update.
    fn ask_servers(&mut self, preparing: Preparing, moved: crate::services::moves::MovedFiles) {
        let crate::services::moves::MovedFiles { renames, files } = moved;
        if renames.is_empty() {
            return;
        }
        let servers: Vec<FeKind> = self
            .fe
            .iter()
            .filter(|s| s.running() && s.client.capabilities().will_rename_files)
            .map(|s| s.kind)
            .collect();
        if servers.is_empty() {
            return;
        }
        self.sync_documents();
        let ghosts_text: Vec<(PathBuf, String)> = files
            .into_iter()
            .filter(|f| {
                !self
                    .ws
                    .buffers
                    .iter()
                    .any(|b| b.path.as_deref() == Some(f.old.as_path()))
            })
            .filter_map(|f| {
                let text = match f.text {
                    Some(text) => text,
                    None => self
                        .ws
                        .buffers
                        .iter()
                        .find(|b| b.path.as_deref() == Some(f.new.as_path()))?
                        .document
                        .text(),
                };
                Some((f.old, text))
            })
            .collect();
        let mut ghosts = Vec::new();
        let mut answers = Vec::new();
        for server in self.fe.iter().filter(|s| servers.contains(&s.kind)) {
            for (old, text) in &ghosts_text {
                if server.kind.accepts(old) && !server.opened.contains_key(old) {
                    server.client.did_open(old, text, 1);
                    ghosts.push((server.kind, old.clone()));
                }
            }
            let (id, rx) = server.client.will_rename_files_with_id(&renames);
            answers.push((server.kind, id, rx));
        }
        let revisions = self
            .ws
            .buffers
            .iter()
            .filter_map(|b| Some((b.path.clone()?, b.document.revision())))
            .collect();
        self.moves.jobs.push(ImportJob {
            renames,
            outside: preparing.outside,
            apply: preparing.apply,
            started: Instant::now(),
            timeout: Duration::from_secs(self.settings.js_imports_timeout_secs.max(1)),
            answers,
            got: Vec::new(),
            ghosts,
            revisions,
            attempt: preparing.attempt,
        });
    }

    /// Moves seen by the watcher, files read, import jobs answered or timed
    /// out.
    pub(crate) fn poll_moves(&mut self) {
        let now = Instant::now();
        if self.moves.pairing.is_none() {
            let root = self.ws.root.clone();
            if let Some(input) = self.moves.detector.take(now, &root) {
                self.moves.pairing = Some(crate::services::moves::pair_in_background(input));
            }
        }
        if let Some(rx) = &self.moves.pairing {
            match rx.try_recv() {
                Ok(paired) => {
                    self.moves.pairing = None;
                    let moves = self
                        .moves
                        .detector
                        .paired(paired.moves, paired.learned, now);
                    if !moves.is_empty() {
                        self.moved_outside(moves);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.moves.pairing = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let mut index = 0;
        while index < self.moves.preparing.len() {
            match self.moves.preparing[index].rx.try_recv() {
                Ok(moved) => {
                    let preparing = self.moves.preparing.remove(index);
                    self.ask_servers(preparing, moved);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.moves.preparing.remove(index);
                }
                Err(mpsc::TryRecvError::Empty) => index += 1,
            }
        }
        let mut index = 0;
        while index < self.moves.jobs.len() {
            let job = &mut self.moves.jobs[index];
            job.answers.retain(|(_, _, rx)| match rx.try_recv() {
                Ok(value) => {
                    job.got.push(value);
                    false
                }
                Err(mpsc::TryRecvError::Empty) => true,
                Err(mpsc::TryRecvError::Disconnected) => false,
            });
            let timed_out = job.started.elapsed() >= job.timeout;
            if !job.answers.is_empty() && !timed_out {
                index += 1;
                continue;
            }
            let job = self.moves.jobs.remove(index);
            self.finish_import_job(job, timed_out);
        }
    }

    /// Cancels the import updates in flight (status bar).
    pub(crate) fn cancel_import_updates(&mut self) {
        self.moves.preparing.clear();
        for job in std::mem::take(&mut self.moves.jobs) {
            self.close_ghosts(&job);
            for (kind, id, _) in &job.answers {
                if let Some(server) = self.fe.iter().find(|s| s.kind == *kind) {
                    server.client.cancel(*id);
                }
            }
        }
        self.ws.message =
            "Update imports cancelled: the files moved, their imports did not change".to_string();
    }

    fn close_ghosts(&self, job: &ImportJob) {
        for (kind, path) in &job.ghosts {
            let open = self
                .ws
                .buffers
                .iter()
                .any(|b| b.path.as_deref() == Some(path.as_path()));
            if let Some(server) = self.fe.iter().find(|s| s.kind == *kind) {
                if !open && !server.opened.contains_key(path) {
                    server.client.did_close(path);
                }
            }
        }
    }

    fn finish_import_job(&mut self, job: ImportJob, timed_out: bool) {
        self.close_ghosts(&job);
        for (kind, id, _) in &job.answers {
            if let Some(server) = self.fe.iter().find(|s| s.kind == *kind) {
                server.client.cancel(*id);
            }
        }
        let edit = merge_answers(&job.got, &job.renames);
        if edit.is_empty() {
            if timed_out {
                self.ws.message = format!(
                    "Update imports: no answer in {} s (Settings › JavaScript and TypeScript); \
                     the files moved, their imports did not change",
                    job.timeout.as_secs()
                );
            }
            return;
        }
        // Typed on since it was asked: the edits are for an older text.
        let stale = edit.documents.iter().any(|doc| {
            self.ws
                .buffers
                .iter()
                .find(|b| b.path.as_deref() == Some(doc.path.as_path()))
                .is_some_and(|b| job.revisions.get(&doc.path) != Some(&b.document.revision()))
        });
        if stale {
            if job.attempt + 1 < ATTEMPTS {
                self.start_import_job(job.renames, job.outside, job.apply, job.attempt + 1);
            } else {
                self.ws.message =
                    "Update imports: the files kept changing; move them again to update"
                        .to_string();
            }
            return;
        }
        if !job.apply {
            let texts = edit
                .documents
                .iter()
                .filter_map(|doc| Some((doc.path.clone(), self.current_text(&doc.path)?)))
                .collect();
            let pending = PendingImports {
                renames: job.renames,
                edit,
                texts,
            };
            let question = pending.question();
            self.toasts.remove(TOAST_KEY);
            self.toasts.push(
                crate::design::components::Toast::new(
                    crate::design::components::Tone::Info,
                    "Files moved outside the IDE",
                )
                .body(question.clone())
                .key(TOAST_KEY)
                .action("Update Imports")
                .action("Ignore"),
            );
            self.ws.message = question;
            self.moves.pending = Some(pending);
            return;
        }
        self.apply_import_edit(&edit);
    }

    /// The text of a file: its buffer's, else the disk's (a few files: the
    /// ones an import update changes).
    fn current_text(&self, path: &Path) -> Option<String> {
        match self
            .ws
            .buffers
            .iter()
            .find(|b| b.path.as_deref() == Some(path))
        {
            Some(buffer) => Some(buffer.document.text()),
            None => std::fs::read_to_string(path).ok(),
        }
    }

    fn apply_import_edit(&mut self, edit: &WorkspaceEdit) {
        let mut store = crate::app_editor::WsStore(&mut self.ws);
        match crate::workspace_edit::apply(
            &mut store,
            edit,
            "Update imports",
            &mut self.refactor_undo,
        ) {
            Ok((files, edits, _)) => {
                self.ws.message = format!(
                    "Updated {} in {} (Edit › Undo Last Refactoring reverts them)",
                    count(edits, "import"),
                    count(files, "file")
                );
            }
            Err(error) => self.ws.message = format!("Update imports: {error}"),
        }
    }

    /// The user's answer to the offer: update the imports, or not.
    pub(crate) fn answer_moved_outside(&mut self, update: bool) {
        self.toasts.remove(TOAST_KEY);
        let Some(pending) = self.moves.pending.take() else {
            return;
        };
        if !update {
            self.ws.message = "Imports left as they are".to_string();
            return;
        }
        let unchanged = pending
            .texts
            .iter()
            .all(|(path, text)| self.current_text(path).as_ref() == Some(text));
        if unchanged {
            self.apply_import_edit(&pending.edit);
        } else if !self.start_import_job(pending.renames, true, true, 0) {
            self.ws.message = "Update imports: no running server updates imports".to_string();
        }
    }

    /// Moves made outside the IDE: tabs follow the files, and the servers
    /// are asked which imports change (offered, applied or ignored as
    /// Settings say).
    fn moved_outside(&mut self, moves: Vec<(PathBuf, PathBuf)>) {
        for (from, to) in &moves {
            self.follow_moved_tabs(from, to);
        }
        // An offer not answered yet: asked again with these moves.
        let moves = match self.moves.pending.take() {
            Some(pending) => {
                self.toasts.remove(TOAST_KEY);
                compose(pending.renames, moves)
            }
            None => moves,
        };
        let mode = self.settings.js_imports_on_outside_move.clone();
        if mode == "never" {
            return;
        }
        self.start_import_job(moves, true, mode == "always", 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("// {name}\n")).unwrap();
        }
        dir
    }

    #[test]
    fn answers_are_merged_on_the_new_paths() {
        let renames = vec![(PathBuf::from("/p/src/util"), PathBuf::from("/p/src/x/util"))];
        let edit = |line: u32, text: &str| json!({ "range": { "start": { "line": line, "character": 22 }, "end": { "line": line, "character": 29 } }, "newText": text });
        // typescript-language-server: the moved file under both paths.
        let tls = json!({ "changes": {
            "file:///p/src/x/util/other.ts": [edit(0, "../../math")],
            "file:///p/src/util/other.ts": [edit(0, "../../math")],
            "file:///p/src/main.ts": [edit(1, "./x/util/other")],
        }});
        // TypeScript 7: the old path only, as documentChanges.
        let ts7 = json!({ "documentChanges": [
            { "textDocument": { "uri": "file:///p/src/util/other.ts", "version": null }, "edits": [edit(0, "../../math")] },
        ]});
        // A clashing edit is dropped; an error answer is skipped.
        let clashing =
            json!({ "changes": { "file:///p/src/util/other.ts": [edit(0, "../math")] } });
        let error = json!({ "code": -32603, "message": "boom" });
        let merged = merge_answers(&[tls, ts7, clashing, error], &renames);
        let mut paths: Vec<_> = merged
            .documents
            .iter()
            .map(|d| (d.path.clone(), d.edits.len()))
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                (PathBuf::from("/p/src/main.ts"), 1),
                (PathBuf::from("/p/src/x/util/other.ts"), 1),
            ]
        );
        let other = merged
            .documents
            .iter()
            .find(|d| d.path.ends_with("other.ts"))
            .unwrap();
        assert_eq!(other.edits[0].new_text, "../../math");
        assert_eq!(merged.edit_count(), 2);
    }

    #[test]
    fn moves_one_after_the_other_are_composed() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            compose(
                vec![(p("/a.ts"), p("/b.ts"))],
                vec![(p("/b.ts"), p("/c.ts"))]
            ),
            vec![(p("/a.ts"), p("/c.ts"))]
        );
        // The file moved again inside a moved folder.
        assert_eq!(
            compose(vec![(p("/a.ts"), p("/d/a.ts"))], vec![(p("/d"), p("/e"))]),
            vec![(p("/a.ts"), p("/e/a.ts")), (p("/d"), p("/e"))]
        );
        // Moved back: nothing moved.
        assert_eq!(
            compose(
                vec![(p("/a.ts"), p("/b.ts"))],
                vec![(p("/b.ts"), p("/a.ts"))]
            ),
            vec![]
        );
        assert_eq!(
            compose(
                vec![(p("/a.ts"), p("/b.ts"))],
                vec![(p("/x.ts"), p("/y.ts"))]
            ),
            vec![(p("/a.ts"), p("/b.ts")), (p("/x.ts"), p("/y.ts"))]
        );
    }

    #[test]
    fn a_scan_signs_code_and_skips_dependencies() {
        let dir = tree(&[
            "src/a.ts",
            "src/b.css",
            "node_modules/x/i.js",
            "dist/out.js",
        ]);
        let known = scan(dir.path());
        assert_eq!(known.len(), 1);
        assert!(known[0].0.ends_with("src/a.ts"));
        assert_eq!(
            moved_to(
                Path::new("/p/a/b.ts"),
                &[(PathBuf::from("/p/a"), PathBuf::from("/p/c"))]
            ),
            Some(PathBuf::from("/p/c/b.ts"))
        );
    }
}
