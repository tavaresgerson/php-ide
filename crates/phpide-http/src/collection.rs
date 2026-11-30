//! Collections on disk: which format a folder holds, its tree of folders
//! and requests, and files that load and save in their own format.
//!
//! A collection is a folder with `opencollection.yml` (YAML, Bruno's
//! default since 3.1) or `bruno.json` (`.bru`); one format per collection,
//! never mixed (D14). New collections are YAML.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::bru::{BruDoc, BruError};
use crate::model::*;
use crate::yaml::{Node, YamlError};
use crate::{bru_map, yaml, yaml_map};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// OpenCollection YAML (`opencollection.yml`, `.yml` files).
    Yaml,
    /// Bru (`bruno.json`, `.bru` files).
    Bru,
}

impl Format {
    /// The format of the collection at `root`, if it is one.
    pub fn detect(root: &Path) -> Option<Format> {
        if root.join("opencollection.yml").is_file() {
            Some(Format::Yaml)
        } else if root.join("bruno.json").is_file() {
            Some(Format::Bru)
        } else {
            None
        }
    }

    /// The extension of its files.
    pub fn ext(self) -> &'static str {
        match self {
            Format::Yaml => "yml",
            Format::Bru => "bru",
        }
    }

    /// The file that makes a folder a folder of the collection.
    pub fn folder_file(self) -> &'static str {
        match self {
            Format::Yaml => "folder.yml",
            Format::Bru => "folder.bru",
        }
    }
}

/// A file that cannot be read.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Bru(BruError),
    Yaml(YamlError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => e.fmt(f),
            Error::Bru(e) => e.fmt(f),
            Error::Yaml(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// The document of a file, in its format.
#[derive(Debug, Clone, PartialEq)]
pub enum Doc {
    Bru(BruDoc),
    Yaml(Node),
}

impl Doc {
    fn parse(format: Format, text: &str) -> Result<Doc, Error> {
        Ok(match format {
            Format::Bru => Doc::Bru(BruDoc::parse(text).map_err(Error::Bru)?),
            Format::Yaml => Doc::Yaml(yaml::parse(text).map_err(Error::Yaml)?),
        })
    }

    fn empty(format: Format) -> Doc {
        match format {
            Format::Bru => Doc::Bru(BruDoc::default()),
            Format::Yaml => Doc::Yaml(Node::map()),
        }
    }

    fn render(&self) -> String {
        match self {
            Doc::Bru(doc) => doc.render(),
            Doc::Yaml(node) => yaml::emit(node),
        }
    }
}

/// What a collection file holds, read from and written to either format.
pub trait Item: Clone + PartialEq + Default {
    /// `name` is the file's name without the extension (environments are
    /// named by it in `.bru`).
    fn read(doc: &Doc, name: &str) -> Self;
    fn write(doc: &mut Doc, old: &Self, new: &Self);
}

impl Item for Request {
    fn read(doc: &Doc, _: &str) -> Self {
        match doc {
            Doc::Bru(d) => bru_map::read_request(d),
            Doc::Yaml(n) => yaml_map::read_request(n),
        }
    }
    fn write(doc: &mut Doc, old: &Self, new: &Self) {
        match doc {
            Doc::Bru(d) => bru_map::write_request(d, old, new),
            Doc::Yaml(n) => yaml_map::write_request(n, old, new),
        }
    }
}

impl Item for Folder {
    fn read(doc: &Doc, _: &str) -> Self {
        match doc {
            Doc::Bru(d) => bru_map::read_folder(d),
            Doc::Yaml(n) => yaml_map::read_folder(n),
        }
    }
    fn write(doc: &mut Doc, old: &Self, new: &Self) {
        match doc {
            Doc::Bru(d) => bru_map::write_folder(d, old, new),
            Doc::Yaml(n) => yaml_map::write_folder(n, old, new),
        }
    }
}

impl Item for Environment {
    fn read(doc: &Doc, name: &str) -> Self {
        match doc {
            Doc::Bru(d) => bru_map::read_environment(d, name),
            Doc::Yaml(n) => yaml_map::read_environment(n, name),
        }
    }
    fn write(doc: &mut Doc, old: &Self, new: &Self) {
        match doc {
            Doc::Bru(d) => bru_map::write_environment(d, old, new),
            Doc::Yaml(n) => yaml_map::write_environment(n, old, new),
        }
    }
}

/// A file being edited: what it held when read, what it holds now, and its
/// document, so saving changes only what changed.
#[derive(Debug, Clone)]
pub struct File<T: Item> {
    pub format: Format,
    doc: Doc,
    original: T,
    pub value: T,
}

impl<T: Item> File<T> {
    /// Reads `text`; `name` is the file's name without the extension.
    pub fn parse(format: Format, text: &str, name: &str) -> Result<File<T>, Error> {
        let doc = Doc::parse(format, text)?;
        let original = T::read(&doc, name);
        Ok(File {
            format,
            doc,
            value: original.clone(),
            original,
        })
    }

    /// A file that does not exist yet.
    pub fn new(format: Format, value: T) -> File<T> {
        File {
            format,
            doc: Doc::empty(format),
            original: T::default(),
            value,
        }
    }

    pub fn open(format: Format, path: &Path) -> Result<File<T>, Error> {
        let text = std::fs::read_to_string(path)?;
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        File::parse(format, &text, name)
    }

    /// Whether `value` differs from the file.
    pub fn is_modified(&self) -> bool {
        self.value != self.original || self.doc == Doc::empty(self.format)
    }

    /// The file's text with the changes.
    pub fn render(&mut self) -> String {
        if self.value != self.original || self.doc == Doc::empty(self.format) {
            T::write(&mut self.doc, &self.original, &self.value);
            self.original = self.value.clone();
        }
        self.doc.render()
    }

    /// Writes `change` alone — applied to what the file holds on disk —
    /// and applies it to `value` too, leaving the other edits unsaved (a
    /// response saved as an example does not save the request's edits).
    pub fn save_part(&mut self, path: &Path, change: impl Fn(&mut T)) -> io::Result<()> {
        let mut saved = self.original.clone();
        change(&mut saved);
        T::write(&mut self.doc, &self.original, &saved);
        self.original = saved;
        change(&mut self.value);
        phpide_core::fsutil::write_atomic(path, self.doc.render().as_bytes())
    }

    /// Writes the file when something changed (atomically).
    pub fn save(&mut self, path: &Path) -> io::Result<bool> {
        if !self.is_modified() {
            return Ok(false);
        }
        let text = self.render();
        phpide_core::fsutil::write_atomic(path, text.as_bytes())?;
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// The tree

/// A request or folder in a collection's tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Folder {
        path: PathBuf,
        name: String,
        seq: Option<i64>,
        children: Vec<Entry>,
    },
    Request {
        path: PathBuf,
        name: String,
        seq: Option<i64>,
        method: String,
        kind: String,
    },
    /// A file of the collection that does not read.
    Broken { path: PathBuf, error: String },
}

impl Entry {
    pub fn path(&self) -> &Path {
        match self {
            Entry::Folder { path, .. }
            | Entry::Request { path, .. }
            | Entry::Broken { path, .. } => path,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Entry::Folder { name, .. } | Entry::Request { name, .. } => name.clone(),
            Entry::Broken { path, .. } => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    pub fn seq(&self) -> Option<i64> {
        match self {
            Entry::Folder { seq, .. } | Entry::Request { seq, .. } => *seq,
            Entry::Broken { .. } => None,
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self, Entry::Folder { .. })
    }
}

/// The entry at `path` among `entries` and their folders.
fn find<'a>(entries: &'a [Entry], path: &Path) -> Option<&'a Entry> {
    for entry in entries {
        if entry.path() == path {
            return Some(entry);
        }
        if let Entry::Folder {
            path: dir,
            children,
            ..
        } = entry
        {
            if path.starts_with(dir) {
                return find(children, path);
            }
        }
    }
    None
}

/// A collection on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct Collection {
    pub root: PathBuf,
    pub format: Format,
    pub name: String,
    pub entries: Vec<Entry>,
    /// `environments/*`, by name.
    pub environments: Vec<(String, PathBuf)>,
}

/// Folders a collection never has requests in.
const SKIPPED: [&str; 3] = ["environments", "node_modules", ".git"];

impl Collection {
    /// Reads the collection at `root` (its tree, not every request).
    pub fn load(root: &Path) -> Option<Collection> {
        let format = Format::detect(root)?;
        let name = match format {
            Format::Yaml => std::fs::read_to_string(root.join("opencollection.yml"))
                .ok()
                .and_then(|t| yaml::parse(&t).ok())
                .map(|n| yaml_map::read_collection(&n).name)
                .unwrap_or_default(),
            Format::Bru => std::fs::read_to_string(root.join("bruno.json"))
                .ok()
                .and_then(|t| json_name(&t))
                .unwrap_or_default(),
        };
        let name = if name.is_empty() {
            root.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            name
        };
        let ignored = match format {
            Format::Bru => std::fs::read_to_string(root.join("bruno.json"))
                .ok()
                .map(|t| json_ignore(&t))
                .unwrap_or_default(),
            Format::Yaml => Vec::new(),
        };
        let mut environments: Vec<(String, PathBuf)> = std::fs::read_dir(root.join("environments"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == format.ext()))
            .map(|p| {
                (
                    p.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    p,
                )
            })
            .collect();
        environments.sort();
        Some(Collection {
            root: root.to_path_buf(),
            format,
            name,
            entries: scan(root, format, &ignored, true),
            environments,
        })
    }

    /// The folder or request at `path`.
    pub fn entry(&self, path: &Path) -> Option<&Entry> {
        find(&self.entries, path)
    }

    /// What the folder `dir` holds (the collection's root included).
    pub fn children_of(&self, dir: &Path) -> Option<&[Entry]> {
        if dir == self.root {
            return Some(&self.entries);
        }
        match self.entry(dir)? {
            Entry::Folder { children, .. } => Some(children),
            _ => None,
        }
    }
}

fn scan(dir: &Path, format: Format, ignored: &[String], top: bool) -> Vec<Entry> {
    let mut entries = Vec::new();
    let Ok(read) = std::fs::read_dir(dir) else {
        return entries;
    };
    for item in read.flatten() {
        let path = item.path();
        let file_name = item.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if (top && SKIPPED.contains(&file_name.as_str())) || ignored.contains(&file_name) {
                continue;
            }
            let folder_file = path.join(format.folder_file());
            let folder = File::<Folder>::open(format, &folder_file)
                .ok()
                .map(|f| f.value);
            let name = folder
                .as_ref()
                .map(|f| f.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| file_name.clone());
            entries.push(Entry::Folder {
                children: scan(&path, format, ignored, false),
                path,
                name,
                seq: folder.and_then(|f| f.seq),
            });
        } else if path.extension().is_some_and(|e| e == format.ext())
            && !matches!(
                file_name.as_str(),
                "folder.bru" | "folder.yml" | "collection.bru" | "opencollection.yml"
            )
        {
            match File::<Request>::open(format, &path) {
                Ok(file) => {
                    let r = file.value;
                    let name = if r.name.is_empty() {
                        path.file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    } else {
                        r.name
                    };
                    entries.push(Entry::Request {
                        path,
                        name,
                        seq: r.seq,
                        method: r.method,
                        kind: r.kind,
                    });
                }
                Err(e) => entries.push(Entry::Broken {
                    path,
                    error: e.to_string(),
                }),
            }
        }
    }
    // As Bruno shows them: folders, then requests, each by `seq` and then
    // by name (each kind numbers its own `seq`).
    entries.sort_by(|a, b| {
        let key = |e: &Entry| {
            (
                !e.is_folder(),
                e.seq().unwrap_or(i64::MAX),
                e.name().to_lowercase(),
            )
        };
        key(a).cmp(&key(b))
    });
    entries
}

/// The `name` of `bruno.json`.
fn json_name(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value.get("name")?.as_str().map(str::to_string)
}

/// The `ignore` list of `bruno.json`.
fn json_ignore(text: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| {
            v.get("ignore").and_then(|i| i.as_array()).map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// A file name for a request or folder name, as Bruno makes it: the
/// characters file systems refuse become `-`.
pub fn file_name_for(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "untitled".into()
    } else {
        trimmed.to_string()
    }
}

/// Creates a collection in `dir` (YAML unless told otherwise).
pub fn create_collection(dir: &Path, name: &str, format: Format) -> io::Result<Collection> {
    std::fs::create_dir_all(dir)?;
    match format {
        Format::Yaml => {
            let mut doc = Node::map();
            yaml_map::write_collection(
                &mut doc,
                &CollectionRoot::default(),
                &CollectionRoot {
                    name: name.into(),
                    ..CollectionRoot::default()
                },
            );
            phpide_core::fsutil::write_atomic(
                &dir.join("opencollection.yml"),
                yaml::emit(&doc).as_bytes(),
            )?;
        }
        Format::Bru => {
            let json = serde_json::json!({ "version": "1", "name": name, "type": "collection", "ignore": ["node_modules", ".git"] });
            let text = serde_json::to_string_pretty(&json).unwrap_or_default();
            phpide_core::fsutil::write_atomic(&dir.join("bruno.json"), text.as_bytes())?;
        }
    }
    Collection::load(dir).ok_or_else(|| io::Error::other("the collection did not read back"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_yaml_collection_with_a_folder_and_requests() {
        let dir =
            std::env::temp_dir().join(format!("phpide-http-collection-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = create_collection(&dir, "Shop API", Format::Yaml).unwrap();
        assert_eq!((c.format, c.name.as_str()), (Format::Yaml, "Shop API"));
        assert_eq!(
            std::fs::read_to_string(dir.join("opencollection.yml")).unwrap(),
            "opencollection: 1.0.0\n\ninfo:\n  name: Shop API\nbundled: false\nextensions: {}\n"
        );
        std::fs::create_dir(dir.join("users")).unwrap();
        File::new(
            Format::Yaml,
            Folder {
                name: "Users".into(),
                seq: Some(1),
                ..Folder::default()
            },
        )
        .save(&dir.join("users/folder.yml"))
        .unwrap();
        let mut b = Request::new("List users", "get", "{{base}}/users");
        b.seq = Some(2);
        File::new(Format::Yaml, b)
            .save(&dir.join("users/List users.yml"))
            .unwrap();
        let mut a = Request::new("Create user", "post", "{{base}}/users");
        a.seq = Some(1);
        File::new(Format::Yaml, a)
            .save(&dir.join("users/Create user.yml"))
            .unwrap();
        let c = Collection::load(&dir).unwrap();
        let Entry::Folder { name, children, .. } = &c.entries[0] else {
            panic!("{:?}", c.entries)
        };
        assert_eq!(name, "Users");
        let names: Vec<String> = children.iter().map(Entry::name).collect();
        assert_eq!(names, ["Create user", "List users"]);
        // Opening and saving without a change writes nothing.
        let mut f = File::<Request>::open(Format::Yaml, &dir.join("users/List users.yml")).unwrap();
        assert!(!f.save(&dir.join("users/List users.yml")).unwrap());
        f.value.url = "{{base}}/users?page=1".into();
        assert!(f.save(&dir.join("users/List users.yml")).unwrap());
        let text = std::fs::read_to_string(dir.join("users/List users.yml")).unwrap();
        assert!(
            text.contains("  url: \"{{base}}/users?page=1\"\n"),
            "{text}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_names() {
        assert_eq!(file_name_for("Get: user/1?"), "Get- user-1-");
        assert_eq!(file_name_for("  ..  "), "untitled");
    }
}
