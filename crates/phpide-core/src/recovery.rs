//! Unsaved buffers kept on disk while the IDE runs, so a crash or a killed
//! process does not lose them. One folder per project under
//! `<state>/recovery/`; a clean exit empties it.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::fsutil::write_atomic;

/// One unsaved buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryEntry {
    /// The file it edits; `None` for a buffer never saved.
    pub path: Option<PathBuf>,
    /// Tab name (for untitled buffers).
    pub name: String,
    pub text: String,
    /// Hash of the file on disk when the buffer was last loaded or saved,
    /// to tell whether the file changed since.
    pub disk_hash: Option<u64>,
}

/// The recovery folder of one project.
pub struct RecoveryStore {
    dir: PathBuf,
}

impl RecoveryStore {
    /// `state` is the state folder; `project` the project root.
    pub fn new(state: &Path, project: &Path) -> Self {
        RecoveryStore {
            dir: state.join("recovery").join(project_key(project)),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Replaces what is stored with `entries` (empty clears it).
    ///
    /// The texts go to files of new names, and only then the index that
    /// names them: a process killed at any point leaves the previous index
    /// with its own files, or the new index with its files. (With fixed
    /// names, a kill between the texts and the index paired a file's path
    /// with another buffer's text; step 31.4.)
    pub fn save(&self, entries: &[RecoveryEntry]) -> std::io::Result<()> {
        if entries.is_empty() {
            return self.clear();
        }
        fs::create_dir_all(&self.dir)?;
        let save = save_name();
        let mut index = Vec::new();
        let mut kept = std::collections::HashSet::new();
        for (i, entry) in entries.iter().enumerate() {
            let file = format!("buffer-{save}-{i}.txt");
            kept.insert(file.clone());
            write_atomic(&self.dir.join(&file), entry.text.as_bytes())?;
            index.push(json!({
                "path": entry.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "name": entry.name,
                "file": file,
                "disk_hash": entry.disk_hash.map(|h| h.to_string()),
            }));
        }
        write_atomic(
            &self.dir.join("index.json"),
            serde_json::to_string_pretty(&json!({ "version": 1, "buffers": index }))
                .unwrap_or_default()
                .as_bytes(),
        )?;
        // The texts of earlier saves, which no index names any more.
        if let Ok(list) = fs::read_dir(&self.dir) {
            for item in list.flatten() {
                let name = item.file_name().to_string_lossy().into_owned();
                if name.starts_with("buffer-") && name.ends_with(".txt") && !kept.contains(&name) {
                    let _ = fs::remove_file(item.path());
                }
            }
        }
        Ok(())
    }

    /// What was stored (empty when nothing, or when it cannot be read).
    pub fn load(&self) -> Vec<RecoveryEntry> {
        let Ok(text) = fs::read_to_string(self.dir.join("index.json")) else {
            return Vec::new();
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return Vec::new();
        };
        value["buffers"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|b| {
                        let text = fs::read_to_string(self.dir.join(b["file"].as_str()?)).ok()?;
                        Some(RecoveryEntry {
                            path: b["path"].as_str().map(PathBuf::from),
                            name: b["name"].as_str().unwrap_or("Untitled").to_string(),
                            text,
                            disk_hash: b["disk_hash"].as_str().and_then(|h| h.parse().ok()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn clear(&self) -> std::io::Result<()> {
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// A name no earlier save of this process or another one used: the time,
/// the process and a counter.
fn save_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{:x}-{count:x}", std::process::id())
}

/// Folder name for a project: readable prefix plus a hash of the path.
pub fn project_key(project: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    project.hash(&mut hasher);
    let name: String = project
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into())
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    format!("{name}-{:016x}", hasher.finish())
}

/// Hash of file contents, to compare with [`RecoveryEntry::disk_hash`].
pub fn content_hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_loads_shrinks_and_clears() {
        let state = std::env::temp_dir().join(format!("phpide-recovery-{}", std::process::id()));
        let _ = fs::remove_dir_all(&state);
        let store = RecoveryStore::new(&state, Path::new("/home/ana/shop"));
        assert!(store.load().is_empty());
        let a = RecoveryEntry {
            path: Some("/home/ana/shop/a.php".into()),
            name: "a.php".into(),
            text: "<?php\necho 'é';\n".into(),
            disk_hash: Some(content_hash(b"old")),
        };
        let b = RecoveryEntry {
            path: None,
            name: "Untitled-1".into(),
            text: "notes".into(),
            disk_hash: None,
        };
        store.save(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(store.load(), [a.clone(), b]);
        store.save(std::slice::from_ref(&a)).unwrap();
        assert_eq!(store.load(), [a]);
        let texts = |store: &RecoveryStore| -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(store.dir())
                .unwrap()
                .flatten()
                .map(|f| f.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("buffer-"))
                .collect();
            names.sort();
            names
        };
        assert_eq!(texts(&store).len(), 1, "the other text is gone");
        // Another project has its own folder.
        assert!(RecoveryStore::new(&state, Path::new("/home/ana/blog"))
            .load()
            .is_empty());
        store.save(&[]).unwrap();
        assert!(!store.dir().exists());
        let _ = fs::remove_dir_all(&state);
    }

    /// A save never writes over a file the stored index names: killed
    /// between the texts and the index, the old index still pairs each
    /// path with its own text.
    #[test]
    fn a_save_leaves_the_files_of_the_stored_index_alone_until_it_replaces_it() {
        let state =
            std::env::temp_dir().join(format!("phpide-recovery-kill-{}", std::process::id()));
        let _ = fs::remove_dir_all(&state);
        let store = RecoveryStore::new(&state, Path::new("/home/ana/shop"));
        let entry = |name: &str, text: &str| RecoveryEntry {
            path: Some(format!("/home/ana/shop/{name}").into()),
            name: name.into(),
            text: text.into(),
            disk_hash: None,
        };
        store
            .save(&[entry("a.php", "A1"), entry("b.php", "B1")])
            .unwrap();
        let named = |store: &RecoveryStore| -> Vec<String> {
            let index: Value =
                serde_json::from_str(&fs::read_to_string(store.dir().join("index.json")).unwrap())
                    .unwrap();
            index["buffers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b["file"].as_str().unwrap().to_string())
                .collect()
        };
        let before = named(&store);
        // a.php saved, only b.php left: before, its text went to the file
        // the old index named for a.php.
        store.save(&[entry("b.php", "B2")]).unwrap();
        let after = named(&store);
        assert!(
            before.iter().all(|file| !after.contains(file)),
            "{before:?} {after:?}"
        );
        assert_eq!(store.load(), [entry("b.php", "B2")]);
        let _ = fs::remove_dir_all(&state);
    }
}
