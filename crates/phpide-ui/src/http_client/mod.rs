//! The HTTP Client tool window (Phase 19, behind `experimental` until the
//! phase's gate, D16): the project's Bruno collections — collection ›
//! folders › requests — found by a background scan (D9), with New
//! Collection, Folder and Request, Rename, Delete and Move Up/Down (the
//! `seq` field). Collection roots and request files also get their own
//! icons in the Project tree.

mod panel;

pub(crate) use panel::show;
#[cfg(all(test, feature = "experimental"))]
pub(crate) use panel::{apply, Action, DialogKind};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use eframe::egui::{self, Color32};
use phpide_http::collection::{Collection, Entry, Format};

/// What a row of the tree is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Collection,
    Folder,
    Request,
    /// A file of the collection that does not read.
    Broken,
}

#[derive(Debug, Default)]
pub(crate) struct Tree {
    pub expanded: HashSet<PathBuf>,
    pub selected: Option<PathBuf>,
    /// The tree takes the keyboard: a row was clicked last.
    pub active: bool,
    /// Scroll the selected row into view.
    pub reveal: bool,
}

/// A visible row of the tree.
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub path: PathBuf,
    pub kind: Kind,
    pub depth: usize,
    pub label: String,
    pub detail: String,
    /// A request's method (upper case), which colors its icon.
    pub method: String,
    /// Why a broken file does not read.
    pub error: Option<String>,
    /// `Some` for rows that open.
    pub expanded: Option<bool>,
}

pub(crate) struct HttpState {
    /// The project searched for collections.
    root: PathBuf,
    /// Sorted by name.
    pub collections: Vec<Collection>,
    scan: Option<mpsc::Receiver<Vec<Collection>>>,
    /// Files changed while a scan ran: scan again when it ends.
    rescan: bool,
    /// A scan has finished.
    pub scanned: bool,
    pub tree: Tree,
    pub dialog: Option<panel::EditDialog>,
    pub confirm_delete: Option<PathBuf>,
    /// The last message, under the tree.
    pub status: String,
    /// Request files of every collection and their method (Project tree).
    requests: HashMap<PathBuf, String>,
}

impl HttpState {
    /// State for the project at `root`; `scan` starts looking for its
    /// collections right away.
    pub(crate) fn new(root: &Path, scan: bool) -> HttpState {
        let mut state = HttpState {
            root: root.to_path_buf(),
            collections: Vec::new(),
            scan: None,
            rescan: false,
            scanned: false,
            tree: Tree::default(),
            dialog: None,
            confirm_delete: None,
            status: String::new(),
            requests: HashMap::new(),
        };
        if scan {
            state.start_scan();
        }
        state
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Looks for the project's collections in a thread (D9). A scan asked
    /// for while one runs happens after it.
    pub(crate) fn start_scan(&mut self) {
        if self.scan.is_some() {
            self.rescan = true;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let root = self.root.clone();
        let spawned = std::thread::Builder::new()
            .name("http-collections".into())
            .spawn(move || {
                let found = phpide_http::ops::find_collections(&root)
                    .iter()
                    .filter_map(|dir| Collection::load(dir))
                    .collect();
                let _ = tx.send(found);
            });
        if spawned.is_ok() {
            self.scan = Some(rx);
        }
    }

    pub(crate) fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// Takes a finished scan.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.scan else {
            return;
        };
        match rx.try_recv() {
            Ok(found) => {
                self.scan = None;
                self.scanned = true;
                self.set_collections(found);
                if std::mem::take(&mut self.rescan) {
                    self.start_scan();
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.scan = None;
                self.scanned = true;
            }
        }
    }

    /// Waits for the running scan (tests).
    #[cfg(test)]
    pub(crate) fn wait_scan(&mut self) {
        while let Some(rx) = self.scan.take() {
            if let Ok(found) = rx.recv() {
                self.set_collections(found);
            }
            self.scanned = true;
            if std::mem::take(&mut self.rescan) {
                self.start_scan();
            }
        }
    }

    fn set_collections(&mut self, mut collections: Vec<Collection>) {
        collections.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.root).cmp(&(b.name.to_lowercase(), &b.root))
        });
        self.collections = collections;
        self.requests.clear();
        for c in &self.collections {
            index(&c.entries, &mut self.requests);
        }
        // A deleted row is no longer selected.
        if let Some(selected) = &self.tree.selected {
            if self.kind_of(selected).is_none() {
                self.tree.selected = None;
            }
        }
    }

    /// Reads the collection at `root` again (after the IDE changed it);
    /// drops it when it is gone.
    pub(crate) fn reload(&mut self, root: &Path) {
        let mut collections = std::mem::take(&mut self.collections);
        collections.retain(|c| c.root != root);
        if let Some(c) = Collection::load(root) {
            collections.push(c);
        }
        self.set_collections(collections);
    }

    /// The collection that holds `path` (or is it).
    pub(crate) fn collection_of(&self, path: &Path) -> Option<&Collection> {
        self.collections
            .iter()
            .filter(|c| path.starts_with(&c.root))
            .max_by_key(|c| c.root.components().count())
    }

    pub(crate) fn is_collection(&self, dir: &Path) -> bool {
        self.collections.iter().any(|c| c.root == dir)
    }

    /// The method of a request file of a collection.
    pub(crate) fn request_method(&self, path: &Path) -> Option<&str> {
        self.requests.get(path).map(String::as_str)
    }

    pub(crate) fn kind_of(&self, path: &Path) -> Option<Kind> {
        let c = self.collection_of(path)?;
        if c.root == path {
            return Some(Kind::Collection);
        }
        Some(match c.entry(path)? {
            Entry::Folder { .. } => Kind::Folder,
            Entry::Request { .. } => Kind::Request,
            Entry::Broken { .. } => Kind::Broken,
        })
    }

    /// The name shown for a collection, folder or request.
    pub(crate) fn label_of(&self, path: &Path) -> Option<String> {
        let c = self.collection_of(path)?;
        if c.root == path {
            return Some(c.name.clone());
        }
        c.entry(path).map(Entry::name)
    }

    /// The folder new folders and requests go to for a selected `path`.
    pub(crate) fn parent_for(&self, path: &Path) -> Option<PathBuf> {
        match self.kind_of(path)? {
            Kind::Collection | Kind::Folder => Some(path.to_path_buf()),
            Kind::Request | Kind::Broken => path.parent().map(Path::to_path_buf),
        }
    }

    /// Opens the folders down to `path` and selects it.
    pub(crate) fn select_revealed(&mut self, path: &Path) {
        if let Some(root) = self.collection_of(path).map(|c| c.root.clone()) {
            let mut dir = path.parent();
            while let Some(d) = dir.filter(|d| d.starts_with(&root)) {
                self.tree.expanded.insert(d.to_path_buf());
                dir = d.parent();
            }
        }
        self.tree.selected = Some(path.to_path_buf());
        self.tree.reveal = true;
    }

    /// The visible rows, top to bottom.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for c in &self.collections {
            let open = self.tree.expanded.contains(&c.root);
            let place = c
                .root
                .strip_prefix(&self.root)
                .ok()
                .map(|p| p.display().to_string())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| "project root".into());
            let format = match c.format {
                Format::Yaml => "YAML",
                Format::Bru => "Bru",
            };
            rows.push(Row {
                path: c.root.clone(),
                kind: Kind::Collection,
                depth: 0,
                label: c.name.clone(),
                detail: format!("{place} · {format}"),
                method: String::new(),
                error: None,
                expanded: Some(open),
            });
            if open {
                self.entry_rows(&c.entries, 1, &mut rows);
            }
        }
        rows
    }

    fn entry_rows(&self, entries: &[Entry], depth: usize, rows: &mut Vec<Row>) {
        for entry in entries {
            match entry {
                Entry::Folder {
                    path,
                    name,
                    children,
                    ..
                } => {
                    let open = self.tree.expanded.contains(path);
                    rows.push(Row {
                        path: path.clone(),
                        kind: Kind::Folder,
                        depth,
                        label: name.clone(),
                        detail: String::new(),
                        method: String::new(),
                        error: None,
                        expanded: Some(open),
                    });
                    if open {
                        self.entry_rows(children, depth + 1, rows);
                    }
                }
                Entry::Request {
                    path,
                    name,
                    method,
                    kind,
                    ..
                } => rows.push(Row {
                    path: path.clone(),
                    kind: Kind::Request,
                    depth,
                    label: name.clone(),
                    detail: if kind == "graphql" {
                        "GraphQL".into()
                    } else {
                        method.clone()
                    },
                    method: method.clone(),
                    error: None,
                    expanded: None,
                }),
                Entry::Broken { path, error } => rows.push(Row {
                    path: path.clone(),
                    kind: Kind::Broken,
                    depth,
                    label: entry.name(),
                    detail: "cannot be read".into(),
                    method: String::new(),
                    error: Some(error.clone()),
                    expanded: None,
                }),
            }
        }
    }
}

fn index(entries: &[Entry], out: &mut HashMap<PathBuf, String>) {
    for entry in entries {
        match entry {
            Entry::Folder { children, .. } => index(children, out),
            Entry::Request { path, method, .. } => {
                out.insert(path.clone(), method.clone());
            }
            Entry::Broken { .. } => {}
        }
    }
}

/// Keys of the collection tree that are also global shortcuts (Move Line
/// Up/Down, Next Problem, Rename): the tree keeps them while it has the
/// keyboard.
pub(crate) fn owns_shortcut(shortcut: &egui::KeyboardShortcut) -> bool {
    use egui::{Key, Modifiers};
    let alt_shift = Modifiers::ALT | Modifiers::SHIFT;
    [
        (alt_shift, Key::ArrowUp),
        (alt_shift, Key::ArrowDown),
        (Modifiers::NONE, Key::F2),
        (Modifiers::SHIFT, Key::F6),
    ]
    .iter()
    .any(|(modifiers, key)| {
        shortcut.logical_key == *key && shortcut.modifiers.matches_exact(*modifiers)
    })
}

/// The color of a request method, as Bruno colors them.
pub(crate) fn method_color(theme: &crate::design::Theme, method: &str) -> Color32 {
    let p = &theme.palette;
    match method {
        "GET" => p.success,
        "POST" => p.warning,
        "PUT" => p.info,
        // ANSI magenta: violet in every theme.
        "PATCH" => p.terminal_ansi[5],
        "DELETE" => p.error,
        _ => p.text_secondary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phpide_http::collection::create_collection;
    use phpide_http::model::Request;

    #[test]
    fn scan_finds_collections_and_indexes_their_requests() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let c = create_collection(&root.join("http/shop"), "Shop", Format::Yaml).unwrap();
        let users = phpide_http::ops::create_folder(&c, &c.root, "Users").unwrap();
        let c = Collection::load(&c.root).unwrap();
        let list =
            phpide_http::ops::create_request(&c, &users, Request::new("List", "get", "")).unwrap();
        create_collection(&root.join("api"), "Admin", Format::Bru).unwrap();
        let mut state = HttpState::new(root, true);
        assert!(state.scanning());
        state.wait_scan();
        let names: Vec<&str> = state.collections.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Admin", "Shop"]);
        assert!(state.is_collection(&root.join("http/shop")));
        assert_eq!(state.request_method(&list), Some("GET"));
        assert_eq!(state.kind_of(&users), Some(Kind::Folder));
        assert_eq!(state.parent_for(&list).as_deref(), Some(users.as_path()));
        // Collapsed collections show one row each; revealing opens the way.
        assert_eq!(state.rows().len(), 2);
        state.select_revealed(&list);
        let rows: Vec<(usize, String, String)> = state
            .rows()
            .into_iter()
            .map(|r| (r.depth, r.label, r.detail))
            .collect();
        assert_eq!(
            rows,
            [
                (0, "Admin".into(), "api · Bru".into()),
                (0, "Shop".into(), "http/shop · YAML".into()),
                (1, "Users".into(), String::new()),
                (2, "List".into(), "GET".into()),
            ]
        );
        // A deleted collection leaves on reload.
        std::fs::remove_dir_all(root.join("api")).unwrap();
        state.reload(&root.join("api"));
        assert_eq!(state.collections.len(), 1);
    }
}
