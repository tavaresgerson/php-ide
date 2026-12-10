//! The background half of the move detection and import updates
//! ([`crate::fe_moves`]): pairing what the watcher saw into moves (folder
//! scans, content signatures, Git's index), finding what moved while the
//! IDE was closed (the signatures kept from the last session, Git's
//! status), reading the moved files the language servers are given at
//! their old paths and the references the IDE updates itself
//! ([`crate::fe_refs`]), and keeping the signatures between sessions. Off
//! the UI thread: a moved folder can hold thousands of files.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use serde_json::{json, Value};

use crate::fe_moves::{
    code_files_under, files_under, moves_code, signature, skipped, tracked, PairingInput, Sig,
};

/// Files of a moved folder read at most.
const MAX_FILES: usize = 2_000;
/// Files left unpaired that are compared with Git's copy at most.
const MAX_GIT_PAIRED: usize = 20;
/// Created files each of them is compared with at most.
const MAX_GIT_CANDIDATES: usize = 200;
/// Files read for the references the IDE updates, at most.
const MAX_REF_FILES: usize = 20_000;
/// Bigger files are not read for references.
const MAX_REF_BYTES: u64 = 1024 * 1024;
/// Moves remembered as dealt with (between sessions).
const MAX_HANDLED: usize = 1_000;
/// How alike two files must be to be one file moved and edited (Git's
/// rename detection: 50 %).
const SIMILARITY: f32 = 0.5;

/// Moves found, and the content read on the way.
#[derive(Debug, Default)]
pub struct Paired {
    pub moves: Vec<(PathBuf, PathBuf)>,
    pub learned: Vec<(PathBuf, Sig)>,
}

/// [`pair`] in a thread.
pub fn pair_in_background(input: PairingInput) -> mpsc::Receiver<Paired> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // A failure is a disconnected channel, which the caller handles;
        // `recover` keeps it out of the crash reports (32.2).
        let _ = phpide_core::diag::recover(|| tx.send(pair(input)).is_ok());
    });
    rx
}

/// Pairs deleted and created files into moves: the system's renames first,
/// then the same content (length and hash), then the same name when only
/// one file of that name went and one came, then — in a Git repository —
/// similar content, as Git pairs renames (the old file from Git's index).
/// Files moved together out of one folder become that folder's move.
pub fn pair(input: PairingInput) -> Paired {
    let PairingInput {
        root,
        deleted,
        created,
        created_dirs,
        renamed,
    } = input;
    pair_entries(&root, deleted, created, created_dirs, renamed)
}

fn pair_entries(
    root: &Path,
    mut deleted: Vec<(PathBuf, Option<Sig>)>,
    mut created: Vec<(PathBuf, Option<Sig>)>,
    created_dirs: Vec<PathBuf>,
    renamed: Vec<(PathBuf, PathBuf)>,
) -> Paired {
    // What is moved into a folder just made can arrive before the system
    // watches the folder (`mkdir lib && mv a.ts lib/`): looked for there.
    for dir in created_dirs {
        for file in files_under(&dir, MAX_FILES, tracked) {
            if !created.iter().any(|(p, _)| *p == file) {
                created.push((file, None));
            }
        }
    }
    let mut moves = Vec::new();
    for (from, to) in renamed {
        deleted.retain(|(p, _)| !p.starts_with(&from));
        created.retain(|(p, _)| !p.starts_with(&to));
        if (tracked(&to) || to.is_dir()) && !moves.contains(&(from.clone(), to.clone())) {
            moves.push((from, to));
        }
    }
    // What was created and deleted again, or deleted and recreated in
    // place (an editor saving by replacing the file), is no move.
    deleted.retain(|(p, _)| !p.exists());
    let mut seen = std::collections::HashSet::new();
    deleted.retain(|(p, _)| seen.insert(p.clone()));
    created.retain(|(p, _)| p.is_file());
    // The content as it is now (a copy is written after it is created).
    let mut learned = Vec::new();
    for (path, sig) in &mut created {
        if let Some(now) = signature(path) {
            *sig = Some(now);
            learned.push((path.clone(), now));
        }
    }
    let mut pairs = Vec::new();
    let mut used = vec![false; created.len()];
    let mut paired = vec![false; deleted.len()];
    for (index, (old, sig)) in deleted.iter().enumerate() {
        let free = |i: &usize| !used[*i];
        let same_name = |i: &usize| created[*i].0.file_name() == old.file_name();
        let by_content: Vec<usize> = match sig {
            Some(sig) => (0..created.len())
                .filter(free)
                .filter(|i| created[*i].1 == Some(*sig))
                .collect(),
            None => Vec::new(),
        };
        let pick = match by_content.as_slice() {
            [one] => Some(*one),
            [] => {
                // Content unknown or changed (edited on the way, or the
                // watcher missed the last save): the same name, when only
                // one file of that name went and only one came.
                let names: Vec<usize> = (0..created.len()).filter(free).filter(same_name).collect();
                let gone = deleted
                    .iter()
                    .filter(|(p, _)| p.file_name() == old.file_name())
                    .count();
                match (names.as_slice(), gone) {
                    ([one], 1) => Some(*one),
                    _ => None,
                }
            }
            many => {
                let named: Vec<usize> = many.iter().copied().filter(same_name).collect();
                match named.as_slice() {
                    [one] => Some(*one),
                    _ => None,
                }
            }
        };
        if let Some(i) = pick {
            used[i] = true;
            paired[index] = true;
            pairs.push((old.clone(), created[i].0.clone()));
        }
    }
    if root.join(".git").exists() {
        let left: Vec<&PathBuf> = deleted
            .iter()
            .zip(&paired)
            .filter(|(_, done)| !**done)
            .map(|((p, _), _)| p)
            .take(MAX_GIT_PAIRED)
            .collect();
        for old in left {
            if let Some(i) = similar_in_git(root, old, &created, &used) {
                used[i] = true;
                pairs.push((old.clone(), created[i].0.clone()));
            }
        }
    }
    for pair in collapse(pairs) {
        if !moves.contains(&pair) {
            moves.push(pair);
        }
    }
    Paired { moves, learned }
}

/// The created file most like the one Git knows at `old` (in its index),
/// when it is alike enough: a file moved and edited.
fn similar_in_git(
    root: &Path,
    old: &Path,
    created: &[(PathBuf, Option<Sig>)],
    used: &[bool],
) -> Option<usize> {
    let rel = old.strip_prefix(root).ok()?;
    let bytes = phpide_vcs::compare::file_at(root, &phpide_vcs::compare::Side::Index, rel)
        .ok()
        .flatten()?;
    let before = String::from_utf8_lossy(&bytes);
    let mut best: Option<(usize, f32)> = None;
    for (i, (path, _)) in created.iter().enumerate().take(MAX_GIT_CANDIDATES) {
        if used[i] {
            continue;
        }
        let Ok(after) = std::fs::read_to_string(path) else {
            continue;
        };
        let mut ratio = similar::TextDiff::from_lines(before.as_ref(), after.as_str()).ratio();
        // The same name wins a tie.
        if path.file_name() == old.file_name() {
            ratio += 0.001;
        }
        if ratio >= SIMILARITY && best.is_none_or(|(_, r)| ratio > r) {
            best = Some((i, ratio));
        }
    }
    best.map(|(i, _)| i)
}

/// File moves inside one moved folder become that folder's move (the
/// servers then see the files move together, and the imports between
/// them stay as they are).
fn collapse(pairs: Vec<(PathBuf, PathBuf)>) -> Vec<(PathBuf, PathBuf)> {
    let mut out: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (old, new) in pairs {
        let (mut o, mut n) = (old.as_path(), new.as_path());
        while let (Some(a), Some(b), Some(po), Some(pn)) =
            (o.file_name(), n.file_name(), o.parent(), n.parent())
        {
            if a != b || po == pn {
                break;
            }
            o = po;
            n = pn;
        }
        let folder = o != old.as_path() && !o.exists() && n.is_dir();
        let pair = if folder {
            (o.to_path_buf(), n.to_path_buf())
        } else {
            (old.clone(), new.clone())
        };
        if !out.contains(&pair) {
            out.push(pair);
        }
    }
    out
}

/// A moved file, at its old and new path, and its text on disk (`None`
/// when it is open: the buffer has the text).
#[derive(Debug, Clone, PartialEq)]
pub struct MovedFile {
    pub old: PathBuf,
    pub new: PathBuf,
    pub text: Option<String>,
}

/// What a set of moves needs before the servers are asked.
#[derive(Debug, Default)]
pub struct MovedFiles {
    /// Every move (dependencies and the like left out).
    pub all: Vec<(PathBuf, PathBuf)>,
    /// The moves TypeScript updates imports for (code files, folders).
    pub renames: Vec<(PathBuf, PathBuf)>,
    /// The code files they moved, for the servers.
    pub files: Vec<MovedFile>,
    /// The references the IDE updates itself (styles, markup,
    /// components, assets), as a `WorkspaceEdit`.
    pub refs: Value,
}

/// Reads the moved files and the project's references in a thread (the
/// old paths that exist again are left out: the server has those). `open`
/// are the open buffers, whose text is the one that counts.
pub fn read_moved(
    root: PathBuf,
    renames: Vec<(PathBuf, PathBuf)>,
    open: Vec<(PathBuf, String)>,
) -> mpsc::Receiver<MovedFiles> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = phpide_core::diag::recover(|| tx.send(moved_files(&root, renames, &open)).is_ok());
    });
    rx
}

fn moved_files(
    root: &Path,
    renames: Vec<(PathBuf, PathBuf)>,
    open: &[(PathBuf, String)],
) -> MovedFiles {
    let all: Vec<(PathBuf, PathBuf)> = renames
        .into_iter()
        .filter(|(from, to)| !skipped(from) && !skipped(to))
        .collect();
    let renames: Vec<(PathBuf, PathBuf)> = all
        .iter()
        .filter(|(_, to)| to.is_dir() || moves_code(to))
        .cloned()
        .collect();
    let open_text = |path: &Path| open.iter().find(|(p, _)| p == path).map(|(_, t)| t.clone());
    let mut files = Vec::new();
    for (from, to) in &renames {
        let pairs: Vec<(PathBuf, PathBuf)> = if to.is_dir() {
            code_files_under(to, MAX_FILES)
                .into_iter()
                .filter_map(|file| Some((from.join(file.strip_prefix(to).ok()?), file)))
                .collect()
        } else {
            vec![(from.clone(), to.clone())]
        };
        for (old, new) in pairs {
            if old.exists() {
                continue;
            }
            let text = if open_text(&new).is_some() {
                None
            } else {
                match std::fs::read_to_string(&new) {
                    Ok(text) => Some(text),
                    Err(_) => continue,
                }
            };
            files.push(MovedFile { old, new, text });
        }
    }
    let readable = |path: &Path| !crate::fe_refs::syntaxes(path).is_empty();
    let texts: Vec<(PathBuf, String)> = files_under(root, MAX_REF_FILES, |p| {
        !crate::fe_refs::syntaxes(p).is_empty()
    })
    .into_iter()
    .filter_map(|path| {
        if let Some(text) = open_text(&path) {
            return Some((path, text));
        }
        let size = std::fs::metadata(&path).ok()?.len();
        (size <= MAX_REF_BYTES)
            .then(|| std::fs::read_to_string(&path).ok())
            .flatten()
            .map(|text| (path, text))
    })
    // Open buffers outside the project (attached folders) count too.
    .chain(
        open.iter()
            .filter(|(p, _)| readable(p) && !p.starts_with(root))
            .cloned(),
    )
    .collect();
    let old = |p: &Path| crate::fe_refs::old_world_on_disk(p, &all);
    let refs = crate::fe_refs::edits(root, &all, &texts, &old);
    MovedFiles {
        all,
        renames,
        files,
        refs,
    }
}

/// Moves made while the IDE was closed.
#[derive(Debug, Default)]
pub struct ClosedMoves {
    pub moves: Vec<(PathBuf, PathBuf)>,
    pub learned: Vec<(PathBuf, Sig)>,
}

/// What moved while the IDE was closed (or while it did not watch): the
/// files of the last session's signatures (`previous`) gone, and new ones
/// (`current`, this session's scan), paired; in a Git repository, Git's
/// status too — renames it has staged, and files deleted beside new
/// untracked ones, paired the same way (similar content against Git's
/// index included). `previous` is `None` when nothing was kept (first
/// session) and `current` empty when only Git is asked.
pub fn closed_moves(
    root: &Path,
    previous: Option<&[(PathBuf, Sig)]>,
    current: &[(PathBuf, Sig)],
) -> ClosedMoves {
    let mut deleted: Vec<(PathBuf, Option<Sig>)> = Vec::new();
    let mut created: Vec<(PathBuf, Option<Sig>)> = Vec::new();
    let mut renamed = Vec::new();
    let before: HashMap<&PathBuf, Sig> = previous
        .unwrap_or_default()
        .iter()
        .map(|(p, s)| (p, *s))
        .collect();
    if let Some(previous) = previous {
        let now: HashSet<&PathBuf> = current.iter().map(|(p, _)| p).collect();
        for (path, sig) in previous {
            if !now.contains(path) && !path.exists() {
                deleted.push((path.clone(), Some(*sig)));
            }
        }
        for (path, sig) in current {
            if !before.contains_key(path) {
                created.push((path.clone(), Some(*sig)));
            }
        }
    }
    if root.join(".git").exists() {
        if let Ok(status) = phpide_vcs::status::status(root) {
            use phpide_vcs::status::ChangeKind;
            for file in status {
                let path = root.join(&file.path);
                if file.staged == Some(ChangeKind::Renamed) {
                    if let Some(orig) = &file.orig_path {
                        let from = root.join(orig);
                        if tracked(&path) && !skipped(&path) {
                            renamed.push((from, path));
                        }
                    }
                } else if file.untracked {
                    if tracked(&path) && !skipped(&path) && !created.iter().any(|(p, _)| *p == path)
                    {
                        created.push((path, None));
                    }
                } else if (file.unstaged == Some(ChangeKind::Deleted)
                    || file.staged == Some(ChangeKind::Deleted))
                    && tracked(&path)
                    && !skipped(&path)
                    && !deleted.iter().any(|(p, _)| *p == path)
                {
                    let sig = before.get(&path).copied();
                    deleted.push((path, sig));
                }
            }
        }
    }
    let paired = pair_entries(root, deleted, created, Vec::new(), renamed);
    ClosedMoves {
        moves: paired.moves,
        learned: paired.learned,
    }
}

/// [`closed_moves`] in a thread.
pub fn closed_moves_in_background(
    root: PathBuf,
    previous: Option<Vec<(PathBuf, Sig)>>,
    current: Vec<(PathBuf, Sig)>,
) -> mpsc::Receiver<ClosedMoves> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = phpide_core::diag::recover(|| {
            tx.send(closed_moves(&root, previous.as_deref(), &current))
                .is_ok()
        });
    });
    rx
}

/// What the IDE keeps of a project between sessions: the signature of
/// each file it follows, and the moves already dealt with (offered,
/// applied or ignored), so none is offered twice.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct MoveState {
    pub known: Vec<(PathBuf, Sig)>,
    pub handled: Vec<(PathBuf, PathBuf)>,
}

fn state_file(root: &Path, what: &str) -> PathBuf {
    crate::app_recovery::state_dir().join("moves").join(format!(
        "{}.{what}.json",
        phpide_core::recovery::project_key(root)
    ))
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn read_json(file: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

fn write_json(file: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    phpide_core::fsutil::write_atomic(file, value.to_string().as_bytes())
}

/// The state kept for the project at `root` (`None` the first time). The
/// moves dealt with whose destination is gone are forgotten.
pub fn load_state(root: &Path) -> Option<MoveState> {
    let value = read_json(&state_file(root, "files"))?;
    let known = value["known"]
        .as_array()?
        .iter()
        .filter_map(|entry| {
            let path = root.join(entry[0].as_str()?);
            let len = entry[1].as_u64()?;
            let hash = entry[2].as_str()?.parse().ok()?;
            Some((path, Sig::from_parts(len, hash)))
        })
        .collect();
    let handled = read_json(&state_file(root, "handled"))
        .and_then(|v| v["handled"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|pair| Some((root.join(pair[0].as_str()?), root.join(pair[1].as_str()?))))
        .filter(|(_, to): &(PathBuf, PathBuf)| to.exists())
        .collect();
    Some(MoveState { known, handled })
}

/// Keeps the state of the project at `root`: the signatures (written when
/// the project closes) and the moves dealt with.
pub fn save_state(root: &Path, state: &MoveState) -> std::io::Result<()> {
    let known: Vec<Value> = state
        .known
        .iter()
        .filter(|(p, _)| p.starts_with(root))
        .map(|(p, sig)| {
            let (len, hash) = sig.parts();
            json!([relative(root, p), len, hash.to_string()])
        })
        .collect();
    write_json(
        &state_file(root, "files"),
        &json!({ "version": 1, "known": known }),
    )?;
    save_handled(root, &state.handled)
}

/// Keeps the moves dealt with.
pub fn save_handled(root: &Path, handled: &[(PathBuf, PathBuf)]) -> std::io::Result<()> {
    let first = handled.len().saturating_sub(MAX_HANDLED);
    let handled: Vec<Value> = handled[first..]
        .iter()
        .map(|(from, to)| json!([relative(root, from), relative(root, to)]))
        .collect();
    write_json(
        &state_file(root, "handled"),
        &json!({ "version": 1, "handled": handled }),
    )
}

/// What [`HandledWriter`] writes: a project and its moves dealt with.
type HandledList = (PathBuf, Vec<(PathBuf, PathBuf)>);

/// Writes the moves dealt with off the UI thread, in the order asked. The
/// file is small, but the write waits for the disk (`fsync`): on a disk
/// busy with other writes, a rename in the Project tool window used to
/// hold its frame for seconds.
#[derive(Default)]
pub struct HandledWriter {
    worker: Option<(mpsc::Sender<HandledList>, std::thread::JoinHandle<()>)>,
}

impl HandledWriter {
    /// Keeps `handled` for the project at `root`, in the background.
    pub fn save(&mut self, root: &Path, handled: &[(PathBuf, PathBuf)]) {
        let mut list = (root.to_path_buf(), handled.to_vec());
        if let Some((tx, _)) = &self.worker {
            match tx.send(list) {
                Ok(()) => return,
                Err(mpsc::SendError(back)) => list = back,
            }
        }
        let (tx, rx) = mpsc::channel::<HandledList>();
        let spawned = std::thread::Builder::new()
            .name("phpide-moves-state".into())
            .spawn(move || {
                while let Ok((root, handled)) = rx.recv() {
                    write_handled(&root, &handled);
                }
            });
        match spawned {
            Ok(thread) => {
                let _ = tx.send(list);
                self.worker = Some((tx, thread));
            }
            // No thread to spare: written here, as before.
            Err(_) => write_handled(&list.0, &list.1),
        }
    }

    /// Waits for the writes asked: the whole state saved next must not be
    /// overwritten by an older list.
    pub fn finish(&mut self) {
        if let Some((tx, thread)) = self.worker.take() {
            drop(tx);
            let _ = thread.join();
        }
    }
}

fn write_handled(root: &Path, handled: &[(PathBuf, PathBuf)]) {
    match phpide_core::diag::recover(|| save_handled(root, handled)) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => eprintln!("[moves] could not keep the moves dealt with: {e}"),
        Err(e) => eprintln!("[moves] keeping the moves dealt with failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::fe_moves::{signature_of, MoveDetector, Seen, SETTLE};

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("// {name}\n")).unwrap();
        }
        dir
    }

    /// The detector's batch, paired as the app does.
    fn settled(detector: &mut MoveDetector, root: &Path) -> Vec<(PathBuf, PathBuf)> {
        let input = detector
            .take(Instant::now() + SETTLE, root)
            .expect("settled");
        let paired = pair(input);
        let mut moves = detector.paired(paired.moves, paired.learned, Instant::now());
        moves.sort();
        moves
    }

    #[test]
    fn a_system_rename_is_a_move_and_its_halves_are_not_seen_twice() {
        let dir = tree(&["src/b.ts"]);
        let root = dir.path();
        let (a, b) = (root.join("src/a.ts"), root.join("src/b.ts"));
        let mut detector = MoveDetector::default();
        detector.observe(
            vec![
                Seen::Deleted(a.clone()),
                Seen::Created(b.clone(), signature(&b)),
                crate::fe_moves::rename_seen(&a, &b, false).unwrap(),
            ],
            Instant::now(),
        );
        assert!(
            detector.take(Instant::now(), root).is_none(),
            "not settled yet"
        );
        assert_eq!(settled(&mut detector, root), vec![(a, b)]);
        assert!(!detector.busy());
    }

    #[test]
    fn a_file_saved_by_renaming_a_temporary_over_it_is_no_move() {
        let dir = tree(&["src/a.ts"]);
        let root = dir.path();
        let tmp = root.join("src/.a.ts.tmp");
        let file = root.join("src/a.ts");
        assert_eq!(crate::fe_moves::rename_seen(&tmp, &file, false), None);
        let mut detector = MoveDetector::default();
        detector.observe(
            vec![
                Seen::Deleted(tmp),
                Seen::Created(file.clone(), signature(&file)),
            ],
            Instant::now(),
        );
        assert!(
            detector.take(Instant::now() + SETTLE, root).is_none(),
            "nothing went: nothing to pair"
        );
        assert!(!detector.busy());
        assert_eq!(detector.known_len(), 1);
    }

    #[test]
    fn deleted_and_created_files_pair_by_content_then_by_name() {
        let dir = tree(&["src/lib/math.ts", "src/x/renamed.ts", "src/x/other.ts"]);
        let root = dir.path();
        let mut detector = MoveDetector::default();
        // The scan knew the old files' content.
        let math_sig = signature(&root.join("src/lib/math.ts"));
        let renamed_sig = signature(&root.join("src/x/renamed.ts"));
        detector.learn(vec![
            (root.join("src/math.ts"), math_sig.unwrap()),
            (root.join("src/old.ts"), renamed_sig.unwrap()),
        ]);
        detector.observe(
            vec![
                Seen::Deleted(root.join("src/math.ts")),
                Seen::Deleted(root.join("src/old.ts")),
                // Unknown content: paired by its name.
                Seen::Deleted(root.join("src/other.ts")),
                Seen::Created(root.join("src/lib/math.ts"), math_sig),
                Seen::Created(root.join("src/x/renamed.ts"), renamed_sig),
                Seen::Created(root.join("src/x/other.ts"), None),
                // Not code: ignored.
                Seen::Deleted(root.join("README.md")),
                // Dependencies: ignored.
                Seen::Deleted(root.join("node_modules/a/index.js")),
            ],
            Instant::now(),
        );
        assert_eq!(
            settled(&mut detector, root),
            vec![
                (root.join("src/math.ts"), root.join("src/lib/math.ts")),
                (root.join("src/old.ts"), root.join("src/x/renamed.ts")),
                (root.join("src/other.ts"), root.join("src/x/other.ts")),
            ]
        );
    }

    #[test]
    fn a_file_whose_last_save_was_missed_pairs_by_its_name() {
        let dir = tree(&["src/x/y/other.ts", "src/util/keep.ts"]);
        let root = dir.path();
        let mut detector = MoveDetector::default();
        // The content known is older than what moved.
        detector.learn(vec![(root.join("src/util/other.ts"), signature_of(b"old"))]);
        detector.observe(
            vec![
                Seen::Deleted(root.join("src/util/other.ts")),
                Seen::CreatedDir(root.join("src/x")),
            ],
            Instant::now(),
        );
        assert_eq!(
            settled(&mut detector, root),
            vec![(
                root.join("src/util/other.ts"),
                root.join("src/x/y/other.ts")
            )]
        );
    }

    #[test]
    fn ambiguous_names_and_recreated_files_are_no_moves() {
        let dir = tree(&["a/index.ts", "b/index.ts", "src/same.ts"]);
        let root = dir.path();
        let mut detector = MoveDetector::default();
        detector.observe(
            vec![
                Seen::Deleted(root.join("old1/index.ts")),
                Seen::Deleted(root.join("old2/index.ts")),
                Seen::Created(root.join("a/index.ts"), None),
                Seen::Created(root.join("b/index.ts"), None),
                // Saved by replacing the file: deleted, then created again.
                Seen::Deleted(root.join("src/same.ts")),
                Seen::Created(root.join("src/same.ts"), None),
            ],
            Instant::now(),
        );
        assert!(settled(&mut detector, root).is_empty());
    }

    #[test]
    fn files_of_a_moved_folder_become_the_folder_move() {
        let dir = tree(&["src/moved/a.ts", "src/moved/sub/b.ts"]);
        let root = dir.path();
        let mut detector = MoveDetector::default();
        detector.observe(
            vec![
                Seen::Deleted(root.join("src/dir/a.ts")),
                Seen::Deleted(root.join("src/dir/sub/b.ts")),
                Seen::Created(root.join("src/moved/a.ts"), None),
                Seen::Created(root.join("src/moved/sub/b.ts"), None),
            ],
            Instant::now(),
        );
        assert_eq!(
            settled(&mut detector, root),
            vec![(root.join("src/dir"), root.join("src/moved"))]
        );
    }

    #[test]
    fn a_move_into_a_folder_just_made_is_found_in_it() {
        // `mkdir -p deep && mv dir deep/moved`: the system saw the folder
        // leave and the new folder appear, not what came into it.
        let dir = tree(&["src/deep/moved/a.ts", "src/deep/moved/b.ts", "src/lib/m.ts"]);
        let root = dir.path();
        let mut detector = MoveDetector::default();
        let sig = |p: &str| signature(&root.join(p)).unwrap();
        detector.learn(vec![
            (root.join("src/dir/a.ts"), sig("src/deep/moved/a.ts")),
            (root.join("src/dir/b.ts"), sig("src/deep/moved/b.ts")),
            (root.join("src/m.ts"), sig("src/lib/m.ts")),
        ]);
        detector.observe(
            vec![
                Seen::CreatedDir(root.join("src/deep")),
                Seen::Deleted(root.join("src/dir")),
                Seen::CreatedDir(root.join("src/lib")),
                Seen::Deleted(root.join("src/m.ts")),
            ],
            Instant::now(),
        );
        assert_eq!(
            settled(&mut detector, root),
            vec![
                (root.join("src/dir"), root.join("src/deep/moved")),
                (root.join("src/m.ts"), root.join("src/lib/m.ts")),
            ]
        );
    }

    #[test]
    fn a_file_moved_and_edited_is_paired_as_git_pairs_renames() {
        let dir = tree(&[]);
        let root = dir.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        let body = "export function soma(a: number, b: number) {\n  return a + b;\n}\n\nexport const um = 1;\nexport const dois = 2;\n";
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/math.ts"), body).unwrap();
        std::fs::write(root.join("src/other.ts"), "export const x = 1;\n").unwrap();
        if !(git(&["init", "-q"]) && git(&["add", "-A"])) {
            eprintln!("GATE SKIP: git missing");
            return;
        }
        // Moved elsewhere, renamed and edited (the content differs).
        std::fs::remove_file(root.join("src/math.ts")).unwrap();
        std::fs::create_dir_all(root.join("src/lib")).unwrap();
        std::fs::write(
            root.join("src/lib/calc.ts"),
            format!("// moved\n{body}export const tres = 3;\n"),
        )
        .unwrap();
        std::fs::write(root.join("src/lib/unrelated.ts"), "let y = 2;\n").unwrap();
        let mut detector = MoveDetector::default();
        detector.observe(
            vec![
                Seen::Deleted(root.join("src/math.ts")),
                Seen::Created(root.join("src/lib/calc.ts"), None),
                Seen::Created(root.join("src/lib/unrelated.ts"), None),
            ],
            Instant::now(),
        );
        assert_eq!(
            settled(&mut detector, root),
            vec![(root.join("src/math.ts"), root.join("src/lib/calc.ts"))]
        );
    }

    #[test]
    fn moves_made_by_the_ide_are_not_reported() {
        let dir = tree(&["src/lib/a.ts"]);
        let root = dir.path();
        let mut detector = MoveDetector::default();
        let now = Instant::now();
        detector.ide_moved(&root.join("src/a.ts"), &root.join("src/lib/a.ts"), now);
        detector.observe(
            vec![Seen::Renamed(
                root.join("src/a.ts"),
                root.join("src/lib/a.ts"),
            )],
            now,
        );
        assert!(settled(&mut detector, root).is_empty());
    }

    #[test]
    fn moved_files_are_read_for_the_server() {
        let dir = tree(&[
            "src/moved/a.ts",
            "src/moved/b.css",
            "src/lib/m.ts",
            "src/x.md",
        ]);
        let root = dir.path();
        let open = vec![(root.join("src/lib/m.ts"), "// open\n".to_string())];
        let read = moved_files(
            root,
            vec![
                (root.join("src/dir"), root.join("src/moved")),
                (root.join("src/m.ts"), root.join("src/lib/m.ts")),
                (root.join("x.md"), root.join("src/x.md")),
                (root.join("node_modules/a"), root.join("node_modules/b")),
            ],
            &open,
        );
        assert_eq!(read.all.len(), 3, "dependencies: left out");
        assert_eq!(read.renames.len(), 2, "TypeScript: code and folders");
        assert_eq!(
            read.files,
            vec![
                MovedFile {
                    old: root.join("src/dir/a.ts"),
                    new: root.join("src/moved/a.ts"),
                    text: Some("// src/moved/a.ts\n".into()),
                },
                MovedFile {
                    old: root.join("src/m.ts"),
                    new: root.join("src/lib/m.ts"),
                    text: None,
                },
            ]
        );
    }

    #[test]
    fn moves_made_while_the_ide_was_closed_come_from_the_kept_signatures() {
        let dir = tree(&["src/lib/a.ts", "src/b.ts", "src/new.ts"]);
        let root = dir.path();
        let sig = |p: &str| signature(&root.join(p)).unwrap();
        // Last session: a.ts in src/, b.ts where it is.
        let previous = vec![
            (root.join("src/a.ts"), sig("src/lib/a.ts")),
            (root.join("src/b.ts"), sig("src/b.ts")),
        ];
        let current = crate::fe_moves::scan(root);
        let found = closed_moves(root, Some(&previous), &current);
        assert_eq!(
            found.moves,
            vec![(root.join("src/a.ts"), root.join("src/lib/a.ts"))]
        );
        // First session: nothing to compare with.
        assert!(closed_moves(root, None, &current).moves.is_empty());
    }

    #[test]
    fn moves_made_while_the_ide_was_closed_come_from_git() {
        let dir = tree(&[]);
        let root = dir.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        std::fs::create_dir_all(root.join("src")).unwrap();
        let body = "export function f(a: number) {\n  return a * 2;\n}\nexport const k = 1;\n";
        std::fs::write(root.join("src/staged.ts"), "export const s = 1;\n").unwrap();
        std::fs::write(root.join("src/plain.css"), "body { color: red; }\n").unwrap();
        std::fs::write(root.join("src/edited.ts"), body).unwrap();
        if !(git(&["init", "-q"])
            && git(&["add", "-A"])
            && git(&[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "x",
            ]))
        {
            eprintln!("GATE SKIP: git missing");
            return;
        }
        std::fs::create_dir_all(root.join("src/lib")).unwrap();
        assert!(git(&["mv", "src/staged.ts", "src/lib/staged.ts"]));
        std::fs::rename(root.join("src/plain.css"), root.join("src/lib/plain.css")).unwrap();
        std::fs::remove_file(root.join("src/edited.ts")).unwrap();
        std::fs::write(
            root.join("src/lib/renamed.ts"),
            format!("{body}// edited\n"),
        )
        .unwrap();
        let mut found = closed_moves(root, None, &[]).moves;
        found.sort();
        assert_eq!(
            found,
            vec![
                (root.join("src/edited.ts"), root.join("src/lib/renamed.ts")),
                (root.join("src/plain.css"), root.join("src/lib/plain.css")),
                (root.join("src/staged.ts"), root.join("src/lib/staged.ts")),
            ]
        );
    }

    #[test]
    fn the_state_is_kept_between_sessions() {
        let dir = tree(&["src/a.ts"]);
        let root = dir.path();
        let state = MoveState {
            known: vec![(
                root.join("src/a.ts"),
                signature(&root.join("src/a.ts")).unwrap(),
            )],
            handled: vec![(root.join("src/x.ts"), root.join("src/a.ts"))],
        };
        save_state(root, &state).unwrap();
        assert_eq!(load_state(root), Some(state.clone()));
        // A move dealt with whose destination is gone is forgotten.
        std::fs::remove_file(root.join("src/a.ts")).unwrap();
        assert!(load_state(root).unwrap().handled.is_empty());
    }

    #[test]
    fn the_moves_dealt_with_are_written_in_the_background_in_order() {
        let dir = tree(&["src/a.ts", "src/b.ts"]);
        let root = dir.path();
        save_state(root, &MoveState::default()).unwrap();
        let first = vec![(root.join("src/x.ts"), root.join("src/a.ts"))];
        let mut both = first.clone();
        both.push((root.join("src/y.ts"), root.join("src/b.ts")));
        let mut writer = HandledWriter::default();
        writer.save(root, &first);
        writer.save(root, &both);
        writer.finish();
        assert_eq!(load_state(root).unwrap().handled, both);
        // After `finish`, a new write starts its own thread.
        writer.save(root, &first);
        writer.finish();
        assert_eq!(load_state(root).unwrap().handled, first);
    }
}
