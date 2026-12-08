//! The background half of the move detection and import updates
//! ([`crate::fe_moves`]): pairing what the watcher saw into moves (folder
//! scans, content signatures, Git's index) and reading the moved files the
//! language servers are given at their old paths. Off the UI thread: a
//! moved folder can hold thousands of files.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use crate::fe_moves::{code_files_under, moves_code, signature, PairingInput, Sig};

/// Files of a moved folder read at most.
const MAX_FILES: usize = 2_000;
/// Files left unpaired that are compared with Git's copy at most.
const MAX_GIT_PAIRED: usize = 20;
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
        let _ = tx.send(pair(input));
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
        mut deleted,
        mut created,
        created_dirs,
        renamed,
    } = input;
    // What is moved into a folder just made can arrive before the system
    // watches the folder (`mkdir lib && mv a.ts lib/`): looked for there.
    for dir in created_dirs {
        for file in code_files_under(&dir, MAX_FILES) {
            if !created.iter().any(|(p, _)| *p == file) {
                created.push((file, None));
            }
        }
    }
    let mut moves = Vec::new();
    for (from, to) in renamed {
        deleted.retain(|(p, _)| !p.starts_with(&from));
        created.retain(|(p, _)| !p.starts_with(&to));
        if moves_code(&to) || to.is_dir() {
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
            if let Some(i) = similar_in_git(&root, old, &created, &used) {
                used[i] = true;
                pairs.push((old.clone(), created[i].0.clone()));
            }
        }
    }
    moves.extend(collapse(pairs));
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
    for (i, (path, _)) in created.iter().enumerate() {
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

/// The moves that can change imports (code files and folders), and the
/// files they moved.
#[derive(Debug, Default)]
pub struct MovedFiles {
    pub renames: Vec<(PathBuf, PathBuf)>,
    pub files: Vec<MovedFile>,
}

/// Reads the moved files in a thread (the old paths that exist again are
/// left out: the server has those). `open` are the files whose text the
/// IDE's buffers have.
pub fn read_moved(
    renames: Vec<(PathBuf, PathBuf)>,
    open: Vec<PathBuf>,
) -> mpsc::Receiver<MovedFiles> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let renames: Vec<(PathBuf, PathBuf)> = renames
            .into_iter()
            .filter(|(_, to)| to.is_dir() || moves_code(to))
            .collect();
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
                let text = if open.contains(&new) {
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
        let _ = tx.send(MovedFiles { renames, files });
    });
    rx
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
        let open = vec![root.join("src/lib/m.ts")];
        let read = read_moved(
            vec![
                (root.join("src/dir"), root.join("src/moved")),
                (root.join("src/m.ts"), root.join("src/lib/m.ts")),
                (root.join("x.md"), root.join("src/x.md")),
            ],
            open,
        )
        .recv()
        .unwrap();
        assert_eq!(read.renames.len(), 2, "not code: left out");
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
}
