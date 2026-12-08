//! The HTTP Client (Phase 19): the project's Bruno collections in a tool
//! window — collection › folders › requests, found by a background scan
//! (D9) — and requests opened in tabs in place of the editor, sent in a
//! thread each, with environments, secrets kept on this machine (D18),
//! OAuth 2 tokens, cookies, cURL/Postman import and Copy as cURL/PHP;
//! scripts, assertions and tests with each send, and collection and folder
//! runs in the Run tool window (Phase 20). Each collection's session —
//! cookies, tokens, runtime variables, "Verify TLS", the scripts' limits —
//! and the global environments are kept between runs of the IDE (L-27,
//! L-29; the Session and Global Environments dialogs).

pub(crate) mod body_view;
pub(crate) mod dialogs;
pub(crate) mod graphql_cache;
mod graphql_editor;
pub(crate) mod highlight;
pub(crate) mod kv_grid;
pub(crate) mod mfa;
mod panel;
pub(crate) mod request_view;
mod response_view;
pub(crate) mod run;
pub(crate) mod runner_dialog;
pub(crate) mod session;
pub(crate) mod settings;
pub(crate) mod tabs;
pub(crate) mod transport;

#[cfg(test)]
pub(crate) use panel::open_collection;
pub(crate) use panel::show;
pub(crate) use panel::METHODS;
#[cfg(test)]
pub(crate) use panel::{apply, Action, DialogKind};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32};
use phpide_http::collection::{Collection, Entry, Format};
use phpide_http::convert::{self, FormPart};
use phpide_http::exec::Session;
use phpide_http::model::{AuthMode, BodyMode, OAuth2};
use phpide_http::oauth2::{self, Token};
use phpide_http::secrets::Secrets;
use phpide_icons::IconId;

use crate::design::components::Tab;
use crate::PhpIdeApp;
use request_view::CopyAs;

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

/// "Get Token" running: the collection, the token's cache key and the
/// result to come.
pub(crate) type TokenJob = (PathBuf, String, mpsc::Receiver<Result<Token, String>>);

pub(crate) struct HttpState {
    /// The project searched for collections.
    root: PathBuf,
    /// Projects attached to it, searched too.
    attached: Vec<PathBuf>,
    /// Collections opened from anywhere (Open Collection…, L-28).
    opened: Vec<PathBuf>,
    /// Open Collection…'s folder chooser.
    pub open_pick: Option<mpsc::Receiver<crate::services::desktop::Picked>>,
    /// Sorted by name.
    pub collections: Vec<Collection>,
    scan: Option<mpsc::Receiver<Vec<Collection>>>,
    /// Files changed while a scan ran: scan again when it ends.
    rescan: bool,
    /// The IDE changed a collection while a scan ran: that scan's result
    /// is older than the tree and is dropped.
    scan_stale: bool,
    /// A scan has finished.
    pub scanned: bool,
    pub tree: Tree,
    pub dialog: Option<panel::EditDialog>,
    pub confirm_delete: Option<PathBuf>,
    /// A drop into a collection of the other format, waiting for "Move
    /// and Convert": from, into, before.
    pub confirm_move: Option<(PathBuf, PathBuf, Option<PathBuf>)>,
    /// The last message, under the tree.
    pub status: String,
    /// Request files of every collection and their method (Project tree).
    requests: HashMap<PathBuf, String>,
    /// Open requests (in place of the editor).
    pub tabs: tabs::RequestTabs,
    /// The environment in use, by collection root.
    pub environments: HashMap<PathBuf, String>,
    /// Values of secret variables (`.phpide/http.local.json`).
    pub secrets: Secrets,
    /// What requests and runs share, by collection, kept between runs of
    /// the IDE: the cookie jar, runtime variables, environment values set
    /// by scripts, OAuth 2 tokens, "Verify TLS", the scripts' limits; and
    /// the global environments.
    pub session: Arc<Mutex<Session>>,
    /// "Get Token" running: its collection, cache key and result.
    pub token_job: Option<TokenJob>,
    /// The transport's preferences (`http-client.json` in the IDE's
    /// config folder): HTTP version, proxy, CA, client certificates.
    pub prefs: phpide_http::config::Preferences,
    pub prefs_dialog: Option<transport::PreferencesDialog>,
    /// The MFA codes the requests wait for (AWS roles with `mfa_serial`).
    pub mfa: mfa::Mfa,
    /// Bodies larger than this go to a temporary file (L-26).
    pub spill_after: usize,
    pub env_dialog: Option<dialogs::EnvDialog>,
    /// A collection's session data (cookies, tokens, variables, limits).
    pub session_dialog: Option<session::SessionDialog>,
    pub globals_dialog: Option<session::GlobalsDialog>,
    pub import_dialog: Option<dialogs::ImportDialog>,
    pub save_dialog: Option<dialogs::SaveDialog>,
    /// Export Documentation of a collection or folder.
    pub export_dialog: Option<dialogs::ExportDocsDialog>,
    pub settings_dialog: Option<settings::SettingsDialog>,
    /// The Runner: a run with a data file, iterations and reports (L-30).
    pub runner_dialog: Option<runner_dialog::RunnerDialog>,
    /// Export Report of the Run tool window, choosing its file.
    pub report_export: Option<runner_dialog::ExportReport>,
    /// The last run of each HTTP Collection configuration.
    pub last_runs: run::LastRuns,
}

impl HttpState {
    /// State for the project at `root`; `scan` starts looking for its
    /// collections right away.
    pub(crate) fn new(root: &Path, scan: bool) -> HttpState {
        let mut state = HttpState {
            root: root.to_path_buf(),
            attached: Vec::new(),
            opened: Vec::new(),
            open_pick: None,
            collections: Vec::new(),
            scan: None,
            rescan: false,
            scan_stale: false,
            scanned: false,
            tree: Tree::default(),
            dialog: None,
            confirm_delete: None,
            confirm_move: None,
            status: String::new(),
            requests: HashMap::new(),
            tabs: tabs::RequestTabs::default(),
            environments: HashMap::new(),
            secrets: Secrets::load(root),
            session: Arc::new(Mutex::new(Session::persistent(session_store(root)))),
            token_job: None,
            prefs: transport::load_preferences(),
            prefs_dialog: None,
            mfa: mfa::Mfa::default(),
            spill_after: tabs::SPILL_AFTER,
            env_dialog: None,
            session_dialog: None,
            globals_dialog: None,
            import_dialog: None,
            save_dialog: None,
            export_dialog: None,
            settings_dialog: None,
            runner_dialog: None,
            report_export: None,
            last_runs: Default::default(),
        };
        state.spill_after = state.prefs.spill_after();
        if scan {
            state.start_scan();
        }
        state
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The cookie jar of the collection at `root`.
    pub(crate) fn jar(&self, root: &Path) -> Arc<Mutex<phpide_http::cookies::CookieJar>> {
        match self.session.lock() {
            Ok(mut s) => s.jar(root),
            Err(e) => e.into_inner().jar(root),
        }
    }

    /// "Verify TLS" of the collection at `root`.
    pub(crate) fn verify_tls(&self, root: &Path) -> bool {
        self.session
            .lock()
            .map(|mut s| s.verify_tls(root))
            .unwrap_or(true)
    }

    /// Looks for the project's collections in a thread (D9). A scan asked
    /// for while one runs happens after it.
    pub(crate) fn start_scan(&mut self) {
        if self.scan.is_some() {
            self.rescan = true;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let mut roots = vec![self.root.clone()];
        roots.extend(self.attached.iter().cloned());
        // Opened collections, and the ones inside their folders.
        roots.extend(self.opened.iter().cloned());
        let discovery = self.prefs.collections.clone();
        let spawned = std::thread::Builder::new()
            .name("http-collections".into())
            .spawn(move || {
                let mut dirs: Vec<PathBuf> = Vec::new();
                for root in &roots {
                    for dir in phpide_http::ops::find_collections_with(root, &discovery) {
                        if !dirs.contains(&dir) {
                            dirs.push(dir);
                        }
                    }
                }
                let found = dirs
                    .iter()
                    .filter_map(|dir| Collection::load(dir))
                    .collect();
                let _ = tx.send(found);
            });
        if spawned.is_ok() {
            self.scan = Some(rx);
        }
    }

    /// The projects attached to this one: their collections are shown
    /// too (scanned again when the list changes).
    pub(crate) fn set_attached(&mut self, roots: &[PathBuf]) {
        if roots != self.attached.as_slice() {
            self.attached = roots.to_vec();
            if self.scanned || self.scanning() {
                self.start_scan();
            }
        }
    }

    /// The collections opened from outside the project (Open
    /// Collection…): scanned again when the list changes.
    pub(crate) fn set_opened(&mut self, dirs: &[PathBuf]) {
        if dirs != self.opened.as_slice() {
            self.opened = dirs.to_vec();
            if self.scanned || self.scanning() {
                self.start_scan();
            }
        }
    }

    /// Whether the collection at `root` was opened with Open Collection….
    pub(crate) fn is_opened(&self, root: &Path) -> bool {
        self.opened.iter().any(|d| d == root)
    }

    pub(crate) fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// Takes a finished scan, finished requests and tokens.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        self.poll_scan(ctx);
        if self.tabs.poll() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some((root, key, rx)) = &self.token_job {
            let message = match rx.try_recv() {
                Ok(Ok(token)) => {
                    if let Ok(mut session) = self.session.lock() {
                        session.set_token(root, key.clone(), token);
                    }
                    Some("Got a token".to_string())
                }
                Ok(Err(e)) => Some(format!("OAuth 2: {e}")),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    None
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some("OAuth 2: the request stopped".into())
                }
            };
            if let Some(message) = message {
                self.token_job = None;
                if let Some(tab) = self.tabs.active_tab_mut() {
                    tab.status = message.clone();
                }
                self.status = message;
            }
        }
    }

    fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.scan else {
            return;
        };
        match rx.try_recv() {
            Ok(found) => {
                self.scan = None;
                if !std::mem::take(&mut self.scan_stale) {
                    self.scanned = true;
                    self.set_collections(found);
                }
                if std::mem::take(&mut self.rescan) {
                    self.start_scan();
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.scan = None;
                self.scan_stale = false;
                self.scanned = true;
            }
        }
    }

    /// Waits for the running scan (tests).
    #[cfg(test)]
    pub(crate) fn wait_scan(&mut self) {
        while let Some(rx) = self.scan.take() {
            if let Ok(found) = rx.recv() {
                if !std::mem::take(&mut self.scan_stale) {
                    self.set_collections(found);
                }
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
        // A running scan may have read the disk before this change: its
        // result would undo it, so it is dropped and the scan made again.
        if self.scan.is_some() {
            self.scan_stale = true;
            self.rescan = true;
        }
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
            // Where it is: in the project, or in an attached project.
            let base = std::iter::once(&self.root)
                .chain(&self.attached)
                .find(|r| c.root.starts_with(r));
            let place = match base {
                Some(base) => {
                    let rel = c
                        .root
                        .strip_prefix(base)
                        .unwrap_or(&c.root)
                        .display()
                        .to_string();
                    let project = if base == &self.root {
                        String::new()
                    } else {
                        base.file_name()
                            .map(|n| format!("{} › ", n.to_string_lossy()))
                            .unwrap_or_default()
                    };
                    match (project.is_empty(), rel.is_empty()) {
                        (true, true) => "project root".to_string(),
                        (false, true) => project.trim_end_matches(" › ").to_string(),
                        _ => format!("{project}{rel}"),
                    }
                }
                None => match self.opened.iter().find(|o| c.root.starts_with(o)) {
                    Some(_) => format!("{} · opened", c.root.display()),
                    None => c.root.display().to_string(),
                },
            };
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

/// Where the HTTP Client keeps sessions (L-27): the IDE's state folder, the
/// project's local secrets file for tokens, and the global environments
/// in the IDE's configuration folder.
fn session_store(root: &Path) -> phpide_http::store::Store {
    let state = crate::app_recovery::state_dir().join("http");
    #[cfg(test)]
    let globals = {
        // Each test project has global environments of its own.
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        root.hash(&mut h);
        state.join(format!("global-environments-{:016x}.json", h.finish()))
    };
    #[cfg(not(test))]
    let globals = crate::settings::config_dir().join("http-global-environments.json");
    phpide_http::store::Store::new(&state, root, &globals)
}

impl HttpState {
    /// Before the project closes (or the IDE exits): requests stop and
    /// edits are saved. Returns the save errors.
    pub(crate) fn shutdown(&mut self) -> Vec<String> {
        for tab in &mut self.tabs.tabs {
            tab.cancel();
        }
        self.tabs.save_all()
    }
}

impl PhpIdeApp {
    /// Saves the open requests before the project changes.
    pub(crate) fn save_http_requests(&mut self) {
        for error in self.http.shutdown() {
            self.ws.message = error;
        }
    }
}

/// The request tab in front of the editor (a data or diff tab in front
/// hides it).
pub(crate) fn front(app: &PhpIdeApp) -> Option<usize> {
    if app.db.tabs.active.is_some() || app.diffs.active.is_some() {
        return None;
    }
    app.http.tabs.active
}

/// Opens a request file of a collection in a request tab.
pub(crate) fn open_request(app: &mut PhpIdeApp, path: &Path) -> bool {
    let Some(format) = app.http.collection_of(path).map(|c| c.format) else {
        return false;
    };
    match app.http.tabs.open(path, format) {
        Ok(index) => {
            load_kept_schema(app, index);
            focus_tab(app, index);
            true
        }
        Err(e) => {
            app.http.status = e;
            false
        }
    }
}

pub(crate) fn focus_tab(app: &mut PhpIdeApp, index: usize) {
    let active = app.ws.active_buffer().map(|b| b.id);
    app.db.tabs.active = None;
    app.diffs.active = None;
    app.http.tabs.focus(index, active);
}

/// Closes a request tab, saving its edits.
pub(crate) fn close_tab(app: &mut PhpIdeApp, index: usize) {
    if let Err(e) = app.http.tabs.close(index) {
        app.http.status = e.clone();
        if let Some(tab) = app.http.tabs.tabs.get_mut(index) {
            tab.status = e;
        }
    }
}

fn setup(app: &PhpIdeApp, index: usize) -> Option<tabs::SendSetup> {
    let tab = app.http.tabs.tabs.get(index)?;
    let collection = app.http.collection_of(&tab.path)?.clone();
    Some(tabs::SendSetup {
        environment: app.http.environments.get(&collection.root).cloned(),
        secrets: app.http.secrets.clone(),
        cookies: app.http.jar(&collection.root),
        session: app.http.session.clone(),
        verify_tls: app.http.verify_tls(&collection.root),
        prefs: app.http.prefs.clone(),
        spill_after: app.http.spill_after,
        mfa: app.http.mfa.asks.clone(),
        collection,
    })
}

/// Sends the request of a tab (Send, Ctrl+Enter).
pub(crate) fn send_tab(app: &mut PhpIdeApp, index: usize) {
    let setup = setup(app, index);
    let Some(tab) = app.http.tabs.tabs.get_mut(index) else {
        return;
    };
    match setup {
        Some(setup) => {
            tab.status.clear();
            tabs::send(tab, setup);
        }
        None => {
            tab.outcome = Some(tabs::Outcome::Failed(
                "The request is no longer in a collection".into(),
            ));
        }
    }
}

/// A GraphQL tab without a schema takes the one kept for its collection
/// and endpoint from an earlier session (L-31).
pub(crate) fn load_kept_schema(app: &mut PhpIdeApp, index: usize) {
    let Some(tab) = app.http.tabs.tabs.get(index) else {
        return;
    };
    if tab.schema.is_some() || tab.file.value.body.mode != BodyMode::GraphQl {
        return;
    }
    let Some(root) = app.http.collection_of(&tab.path).map(|c| c.root.clone()) else {
        return;
    };
    let url = tab.file.value.url.clone();
    if let Some((schema, origin)) = graphql_cache::load(&root, &url) {
        let tab = &mut app.http.tabs.tabs[index];
        tab.schema = Some(Ok(Arc::new(schema)));
        tab.schema_origin = origin;
    }
}

/// Load Schema from File…: SDL (`.graphql`) or introspection JSON, as
/// Bruno takes them; kept for the collection and endpoint.
pub(crate) fn load_schema_file(app: &mut PhpIdeApp, index: usize, file: &Path) {
    let root = app
        .http
        .tabs
        .tabs
        .get(index)
        .and_then(|t| app.http.collection_of(&t.path))
        .map(|c| c.root.clone());
    let Some(tab) = app.http.tabs.tabs.get_mut(index) else {
        return;
    };
    let loaded = std::fs::read_to_string(file)
        .map_err(|e| format!("Could not read {}: {e}", file.display()))
        .and_then(|text| {
            phpide_http::graphql::Schema::load(&text)
                .map(|schema| (schema, text))
                .map_err(|e| format!("{}: {e}", file.display()))
        });
    match loaded {
        Ok((schema, text)) => {
            let origin = format!(
                "file {}",
                file.file_name().unwrap_or_default().to_string_lossy()
            );
            if let Some(root) = root {
                if let Err(e) = graphql_cache::save(&root, &tab.file.value.url, &text, &origin) {
                    tab.status = format!("The schema is not kept for next time: {e}");
                }
            }
            tab.schema = Some(Ok(Arc::new(schema)));
            tab.schema_origin = origin;
        }
        Err(e) => tab.schema = Some(Err(e)),
    }
}

/// Reads the GraphQL schema of a tab's endpoint (Fetch Schema).
pub(crate) fn fetch_schema(app: &mut PhpIdeApp, index: usize) {
    let setup = setup(app, index);
    if let (Some(setup), Some(tab)) = (setup, app.http.tabs.tabs.get_mut(index)) {
        tabs::fetch_schema(tab, setup);
    }
}

/// Saves the request of a tab (Ctrl+S).
pub(crate) fn save_tab(app: &mut PhpIdeApp, index: usize) {
    let Some(tab) = app.http.tabs.tabs.get_mut(index) else {
        return;
    };
    let path = tab.path.clone();
    match tab.save() {
        Ok(saved) => {
            tab.status = if saved { "Saved".into() } else { String::new() };
            if saved {
                // The tree shows the method.
                if let Some(root) = app.http.collection_of(&path).map(|c| c.root.clone()) {
                    app.http.reload(&root);
                }
            }
        }
        Err(e) => tab.status = e,
    }
}

/// The name of a new example: the status, numbered when it is taken.
fn example_name(taken: &[phpide_http::model::Example], status: u16, reason: &str) -> String {
    let base = format!("{status} {reason}").trim().to_string();
    let mut name = base.clone();
    let mut n = 2;
    while taken.iter().any(|e| e.name == name) {
        name = format!("{base} ({n})");
        n += 1;
    }
    name
}

/// Bruno's `isBinaryContentType` and its sniffing of the bytes
/// (`getExampleBodyType`): images (SVG aside), audio, video, PDF and
/// `application/octet-stream` are kept as base64.
pub(crate) fn example_is_binary(response: &phpide_http::client::Response) -> bool {
    let ct = response.content_type().to_ascii_lowercase();
    let mime = ct.split(';').next().unwrap_or("").trim();
    if mime.ends_with("+xml") {
        return false;
    }
    mime.starts_with("image/")
        || mime.starts_with("audio/")
        || mime.starts_with("video/")
        || mime == "application/pdf"
        || mime == "application/octet-stream"
        || body_view::sniff_image(&response.body)
        || response.body.starts_with(b"%PDF-")
}

/// Save as Example: the response of the tab, with the request as it is in
/// the tab, written into the request file (the request's other edits stay
/// unsaved). Bruno shows it under the request too.
pub(crate) fn save_example(app: &mut PhpIdeApp, index: usize) {
    use phpide_http::model::{Example, ExampleRequest, ExampleResponse};
    let Some(tab) = app.http.tabs.tabs.get_mut(index) else {
        return;
    };
    let Some(tabs::Outcome::Done(exchange)) = &tab.outcome else {
        tab.status = "Send the request first: there is no response to save".into();
        return;
    };
    let response = &exchange.response;
    if !response.body_complete() {
        tab.status = format!(
            "The body ({}) is too large for an example: Export Response to File… saves it",
            response_view::human_size(response.body_size() as usize)
        );
        return;
    }
    let (body_type, body) = match exchange.kind {
        _ if example_is_binary(response) => {
            // As Bruno keeps a binary body: its bytes in base64.
            use base64::Engine;
            (
                "binary",
                base64::engine::general_purpose::STANDARD.encode(&response.body),
            )
        }
        tabs::BodyKind::Json => ("json", exchange.pretty.text.to_string()),
        tabs::BodyKind::Xml => ("xml", exchange.pretty.text.to_string()),
        tabs::BodyKind::Html => ("html", exchange.raw.text.to_string()),
        tabs::BodyKind::Text | tabs::BodyKind::Image => ("text", exchange.raw.text.to_string()),
        tabs::BodyKind::Empty => ("", String::new()),
        tabs::BodyKind::Binary => {
            use base64::Engine;
            (
                "binary",
                base64::engine::general_purpose::STANDARD.encode(&response.body),
            )
        }
    };
    let request = &tab.file.value;
    let example = Example {
        name: example_name(&request.examples, response.status, &response.reason),
        description: String::new(),
        request: ExampleRequest {
            url: request.url.clone(),
            method: request.method.clone(),
            query: request.query.clone(),
            path: request.path.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
        },
        response: ExampleResponse {
            status: Some(response.status),
            status_text: response.reason.clone(),
            headers: response.headers.clone(),
            body_type: body_type.into(),
            body,
        },
        source: None,
    };
    let name = example.name.clone();
    let mut examples = request.examples.clone();
    examples.push(example);
    let count = examples.len();
    match tab.save_examples(examples) {
        Ok(()) => {
            tab.example = Some(count - 1);
            tab.status = format!("Saved as example \"{name}\" (Examples)");
        }
        Err(e) => tab.status = e,
    }
}

/// Asks before an example is deleted; deletes it from the request file.
pub(crate) fn confirm_delete_example(app: &mut PhpIdeApp, ctx: &egui::Context) {
    use crate::design::components::{ButtonKind, Confirm, ConfirmKind};
    let Some(tab) = app
        .http
        .tabs
        .tabs
        .iter_mut()
        .find(|t| t.confirm_delete_example.is_some())
    else {
        return;
    };
    let at = tab.confirm_delete_example.unwrap_or_default();
    let Some(name) = tab.file.value.examples.get(at).map(|e| e.name.clone()) else {
        tab.confirm_delete_example = None;
        return;
    };
    let shown = Confirm::new(("http-delete-example", tab.id), "Delete Example")
        .kind(ConfirmKind::Danger)
        .icon(IconId::Trash)
        .message(format!("Delete the example \"{name}\"?"))
        .detail("It is removed from the request file.")
        .button("Delete", ButtonKind::Danger)
        .button("Cancel", ButtonKind::Secondary)
        .show(ctx);
    if shown.chosen == Some(0) {
        let mut examples = tab.file.value.examples.clone();
        examples.remove(at);
        match tab.save_examples(examples) {
            Ok(()) => tab.status = format!("Example \"{name}\" deleted"),
            Err(e) => tab.status = e,
        }
        tab.example = tab.example.map(|i| i.saturating_sub(usize::from(i >= at)));
    }
    if shown.chosen.is_some() || shown.dismissed {
        tab.confirm_delete_example = None;
    }
}

/// The request of a tab as cURL or PHP code, as it would be sent.
pub(crate) fn copy_as(app: &mut PhpIdeApp, index: usize, kind: CopyAs) -> Result<String, String> {
    let setup = setup(app, index).ok_or("The request is no longer in a collection")?;
    let tab = app
        .http
        .tabs
        .tabs
        .get_mut(index)
        .ok_or("The request was closed")?;
    let (prepared, vars) = tabs::prepare_tab(tab, &setup)?;
    // curl's own flags for Digest, NTLM, AWS v4 and the proxy.
    let proxy = tabs::transport(&setup, &vars, prepared.http_version)
        .map(|o| o.proxy)
        .unwrap_or_default();
    let curl_auth = convert::CurlAuth::of(&prepared, &proxy);
    let mut wire = prepared.wire;
    if let Some(cfg) = &prepared.oauth2 {
        let key = oauth2::cache_key(&setup.collection.root, cfg);
        let token = setup
            .session
            .lock()
            .ok()
            .and_then(|s| s.tokens.get(&key).cloned());
        if let Some(token) = token {
            oauth2::apply(&token, cfg, &mut wire);
        }
    }
    let body = &tab.file.value.body;
    let form: Option<Vec<FormPart>> = (body.mode == BodyMode::MultipartForm).then(|| {
        let root = &setup.collection.root;
        body.multipart
            .iter()
            .filter(|f| f.enabled)
            .flat_map(|f| {
                let name = vars.interpolate(&f.name);
                if f.is_file {
                    f.files
                        .iter()
                        .map(|file| FormPart {
                            name: name.clone(),
                            value: phpide_http::prepare::resolve_file(
                                root,
                                &vars.interpolate(file),
                            )
                            .display()
                            .to_string(),
                            is_file: true,
                        })
                        .collect::<Vec<_>>()
                } else {
                    vec![FormPart {
                        name,
                        value: vars.interpolate(&f.value),
                        is_file: false,
                    }]
                }
            })
            .collect()
    });
    Ok(match kind {
        CopyAs::Curl => convert::to_curl_with(&wire, form.as_deref(), &curl_auth),
        CopyAs::Guzzle => convert::to_guzzle(&wire, form.as_deref()),
        CopyAs::PhpCurl => convert::to_php_curl(&wire, form.as_deref()),
        CopyAs::Fetch => convert::to_fetch(&wire, form.as_deref()),
        CopyAs::Python => convert::to_python(&wire, form.as_deref()),
    })
}

/// Opens the Environments dialog of the collection at `root`.
pub(crate) fn open_environments(app: &mut PhpIdeApp, root: &Path) {
    let Some(c) = app.http.collections.iter().find(|c| c.root == root) else {
        return;
    };
    let current = app.http.environments.get(root).map(String::as_str);
    app.http.env_dialog = Some(dialogs::EnvDialog::new(c, current, &app.http.secrets));
}

/// Opens the Session dialog of the collection at `root`.
pub(crate) fn open_session(app: &mut PhpIdeApp, root: &Path) {
    if app.http.collections.iter().any(|c| c.root == root) {
        app.http.session_dialog = Some(session::SessionDialog::new(root));
    }
}

/// Opens the Global Environments dialog.
pub(crate) fn open_globals(app: &mut PhpIdeApp) {
    let globals = app
        .http
        .session
        .lock()
        .map(|s| s.globals.clone())
        .unwrap_or_default();
    app.http.globals_dialog = Some(session::GlobalsDialog::new(globals));
}

/// The OAuth 2 settings a tab's request uses (its own auth), with the
/// variables in.
fn oauth_config(
    app: &mut PhpIdeApp,
    index: usize,
) -> Result<(PathBuf, String, OAuth2, phpide_http::client::Options), String> {
    let setup = setup(app, index).ok_or("The request is no longer in a collection")?;
    let tab = app
        .http
        .tabs
        .tabs
        .get_mut(index)
        .ok_or("The request was closed")?;
    let request = tab.file.value.clone();
    let ctx = tab.context(
        &setup.collection,
        setup.environment.as_deref(),
        &setup.secrets,
    );
    let vars = ctx.vars(&request);
    let (auth, _) = ctx.effective_auth(&request);
    match (&auth.mode, &auth.oauth2) {
        (AuthMode::OAuth2, Some(o)) => {
            let cfg = phpide_http::prepare::interpolate_oauth2(o, &vars);
            // The token endpoint goes through the collection's proxy and
            // with its certificates too.
            let version = request
                .settings
                .http_version
                .as_deref()
                .and_then(phpide_http::client::HttpVersion::parse);
            let options = tabs::transport(&setup, &vars, version)?;
            Ok((
                setup.collection.root.clone(),
                oauth2::cache_key(&setup.collection.root, &cfg),
                cfg,
                options,
            ))
        }
        _ => Err("This request does not use OAuth 2".into()),
    }
}

/// "Get Token": fetches an OAuth 2 token now.
pub(crate) fn get_token(app: &mut PhpIdeApp, index: usize) {
    if app.http.token_job.is_some() {
        return;
    }
    match oauth_config(app, index) {
        Ok((root, key, cfg, options)) => {
            let rx = tabs::fetch_token(cfg, options);
            app.http.token_job = Some((root, key, rx));
        }
        Err(e) => {
            if let Some(tab) = app.http.tabs.tabs.get_mut(index) {
                tab.status = e;
            }
        }
    }
}

pub(crate) fn clear_token(app: &mut PhpIdeApp, index: usize) {
    if let Ok((root, key, _, _)) = oauth_config(app, index) {
        if let Ok(mut session) = app.http.session.lock() {
            session.remove_token(&root, &key);
        }
    }
}

/// What a click on a request tab of the editor's tab strip asks for.
pub(crate) enum StripAction {
    Focus(usize),
    Close(usize),
}

/// The request tabs, after the data tabs in the editor's tab strip.
pub(crate) fn strip_tabs(app: &PhpIdeApp, ui: &mut egui::Ui) -> Vec<StripAction> {
    let theme = crate::design::current(ui.ctx());
    let front = front(app);
    let mut actions = Vec::new();
    for (k, tab) in app.http.tabs.tabs.iter().enumerate() {
        let active = front == Some(k);
        let method = tab.file.value.method.to_uppercase();
        let shown = Tab::new(tab.title())
            .icon(IconId::HttpRequest, method_color(&theme, &method))
            .active(active)
            .modified(tab.dirty())
            .show(ui);
        if active {
            shown.response.scroll_to_me(None);
        }
        let response = shown
            .response
            .on_hover_text(format!("{method} · {}", tab.path.display()));
        if shown.close_clicked || response.middle_clicked() {
            actions.push(StripAction::Close(k));
        } else if response.clicked() {
            actions.push(StripAction::Focus(k));
        }
    }
    actions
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
        // Duplicate the request (in the editor: duplicate the line).
        (Modifiers::COMMAND, Key::D),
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
    fn a_scan_older_than_a_change_made_here_does_not_undo_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let c = create_collection(&root.join("http/shop"), "Shop", Format::Yaml).unwrap();
        let mut state = HttpState::new(root, true);
        state.wait_scan();
        // A scan (as the watcher starts one) reads the disk…
        state.start_scan();
        std::thread::sleep(Duration::from_millis(300));
        // …and a request is made here before its result is taken.
        let list =
            phpide_http::ops::create_request(&c, &c.root, Request::new("List", "get", "")).unwrap();
        state.reload(&c.root);
        assert_eq!(state.request_method(&list), Some("GET"));
        state.poll(&egui::Context::default());
        assert_eq!(
            state.request_method(&list),
            Some("GET"),
            "the older scan undid the new request"
        );
        state.wait_scan();
        assert_eq!(state.request_method(&list), Some("GET"));
    }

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

    #[test]
    fn attached_projects_are_searched_too() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let other = dir.path().join("lib");
        create_collection(&main.join("http/a"), "A", Format::Yaml).unwrap();
        create_collection(&other.join("api"), "B", Format::Bru).unwrap();
        let mut state = HttpState::new(&main, true);
        state.wait_scan();
        assert_eq!(state.collections.len(), 1);
        state.set_attached(std::slice::from_ref(&other));
        assert!(state.scanning());
        state.wait_scan();
        let rows: Vec<String> = state.rows().into_iter().map(|r| r.detail).collect();
        assert_eq!(rows, ["http/a · YAML", "lib › api · Bru"]);
        // The same list again does not scan.
        state.set_attached(std::slice::from_ref(&other));
        assert!(!state.scanning());
    }
}
