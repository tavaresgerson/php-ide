//! Database tool window (Phase 15): data sources, the explorer and the table
//! data tabs.
//!
//! - One worker thread per connected data source (D9); the UI sends commands
//!   and reads events once per frame.
//! - Passwords are kept in the project's `.phpide/datasources.local.json`
//!   (D18); format 1 credentials move there when the project opens. `.env`
//!   and the catalog caches are read in the background.
//! - Each data source's catalog is cached in `~/.cache/phpide/db` (D12): the
//!   explorer shows the cache at once and refreshes it once connected.
//! - SQL consoles and `.sql` files (Phase 16) run on connections of their
//!   own; see [`console`] and [`sql_pane`].

mod console;
mod data_tabs;
mod dialog;
mod explorer;
mod nosql;
mod nosql_tabs;
mod nosql_transfer;
mod plan_view;
mod sql_assist;
mod sql_pane;
mod table_edits;
mod transfer;
pub(crate) mod worker;
mod writer;

pub(crate) use console::GuardedClose;
#[cfg(test)]
pub(crate) use console::PendingRun;

/// Whether `driver` is new and less tested, and so carries a Beta badge
/// (decision D28 of the stabilization plan).
pub(crate) fn is_beta(driver: phpide_db::DriverKind) -> bool {
    use phpide_db::DriverKind;
    matches!(
        driver,
        DriverKind::SqlServer | DriverKind::Oracle | DriverKind::ClickHouse
    )
}

/// The New Data Source dialog for `driver` (tests).
#[cfg(test)]
pub(crate) fn dialog_new_for_tests(driver: phpide_db::DriverKind) -> dialog::SourceDialog {
    dialog::SourceDialog::new_source(driver)
}

/// A data source's color in `theme` (tests).
#[cfg(test)]
pub(crate) fn source_color_for_tests(
    theme: &crate::design::Theme,
    color: phpide_db::datasource::SourceColor,
) -> eframe::egui::Color32 {
    explorer::source_color(theme, color)
}
#[cfg(test)]
pub(crate) use console::{ResultView, SqlFile as SqlFileView, SqlPrompt};
#[cfg(test)]
pub(crate) use data_tabs::DataTab as DataTabView;
pub(crate) use data_tabs::{owns_shortcut, show_data_tab, strip_tabs, DataTabs, StripAction};
pub(crate) use explorer::show;
#[cfg(test)]
pub(crate) use explorer::{apply as apply_explorer, Action as ExplorerAction};
#[cfg(test)]
pub(crate) use explorer::{Folder, Group, Node, ObjectKind};
pub(crate) use nosql::show_prompt as show_nosql_prompt;
#[cfg(test)]
pub(crate) use nosql::NosqlAction;
#[cfg(test)]
pub(crate) use nosql_tabs::{DocEditor as NosqlDocEditor, NosqlTab, View as NosqlView};
pub(crate) use sql_pane::{is_sql, open_paths};
pub(crate) use transfer::show as show_transfer;
#[cfg(test)]
pub(crate) use transfer::{
    DumpDialog, ExportDialog, ImportDialog, Scope as ExportScope, TransferDialog,
};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};

use phpide_db::catalog_cache::{CachedCatalog, CatalogCache};
use phpide_db::console_store::ConsoleStore;
use phpide_db::datasource::{password_key, DataSource, DataSourceStore};
use phpide_db::env_detect::{self, Detected};
use phpide_db::introspect::{ObjectRef, Schema, SchemaList};
use phpide_db::secrets::{open_secret_store, SecretStore};
use phpide_db::DriverKind;

/// Where passwords are kept: the project's local file (tests use memory).
pub(crate) type SharedSecrets = Arc<Mutex<Box<dyn SecretStore>>>;

/// State of a data source's connection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Link {
    Connecting,
    /// Server name and version.
    Connected(String),
    Failed(String),
}

struct Connection {
    worker: worker::Worker,
    link: Link,
}

/// What the explorer knows of a data source's catalog.
#[derive(Debug, Default)]
pub(crate) struct Catalog {
    pub list: Option<SchemaList>,
    pub schemas: BTreeMap<String, Schema>,
    pub loading: HashSet<String>,
    pub failed: BTreeMap<String, String>,
    /// Bumped whenever the list or a schema changes (SQL completion
    /// rebuilds its model then).
    pub revision: u64,
}

enum Background {
    Detected(Vec<Detected>),
    Cache(String, CachedCatalog),
    Test(u64, Result<String, String>),
}

/// A drop waiting for confirmation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DropRequest {
    pub source: String,
    pub schema: String,
    /// `table "orders"`.
    pub label: String,
    pub sql: String,
}

/// A password typed in the dialog, or its removal.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PasswordChange {
    Keep,
    Set(String),
    Clear,
}

pub struct DatabaseState {
    root: PathBuf,
    pub(crate) store: DataSourceStore,
    secrets: SharedSecrets,
    /// Shown above the explorer until dismissed.
    pub(crate) notice: Option<String>,
    background_tx: mpsc::Sender<Background>,
    background_rx: mpsc::Receiver<Background>,
    connections: HashMap<String, Connection>,
    /// Commands for data sources still connecting.
    pending: HashMap<String, Vec<worker::Command>>,
    pub(crate) catalogs: HashMap<String, Catalog>,
    cache: Option<CatalogCache>,
    pub(crate) tree: explorer::TreeState,
    pub(crate) dialog: Option<dialog::SourceDialog>,
    pub(crate) confirm_drop: Option<DropRequest>,
    pub(crate) confirm_remove: Option<String>,
    /// Data sources found in `.env` and not yet added.
    pub(crate) detected: Vec<Detected>,
    pub(crate) tabs: DataTabs,
    open_requests: Vec<PathBuf>,
    pub(crate) status: String,
    tests: HashMap<u64, Option<Result<String, String>>>,
    next_test: u64,
    /// Consoles and `.sql` files.
    pub(crate) sql: console::SqlFiles,
    /// The export, import, dump or restore dialog (Phase 18).
    pub(crate) transfer: Option<transfer::TransferDialog>,
    /// The folder of the dump and restore tools (empty: the `PATH`).
    pub(crate) tools_folder: String,
    /// Where Generate DDL writes its files.
    ddl_dir: PathBuf,
    /// Writes the catalog cache off the UI thread.
    writer: writer::Writer,
    /// Redis and MongoDB connections of the explorer (Phase 22).
    nosql: HashMap<String, nosql::NosqlConnection>,
    /// The explorer's small NoSQL dialog (key pattern, new key…).
    pub(crate) nosql_prompt: Option<nosql::Prompt>,
    /// New Table… or Modify Table… (the modeler, PLANO-3X Phase 25).
    pub(crate) table_dialog: Option<crate::modeler::table_dialog::TableDialog>,
    /// The modeler's tabs: diagrams and comparisons (PLANO-3X).
    pub(crate) modeler: crate::modeler::tabs::ModelerTabs,
}

/// `$XDG_CACHE_HOME/phpide/db/ddl`, or `~/.cache/phpide/db/ddl`.
#[cfg(not(test))]
fn user_ddl_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("phpide/db/ddl")
}

impl DatabaseState {
    pub fn new(root: &Path) -> Self {
        // Interaction tests never use the user's caches and console history:
        // each project gets folders of its own (tests running at the same
        // time read and wrote the same DDL file, and the developer's
        // history filled up with test statements).
        #[cfg(test)]
        {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            root.hash(&mut hasher);
            let base = std::env::temp_dir().join(format!(
                "phpide-test-db-{}-{:016x}",
                std::process::id(),
                hasher.finish()
            ));
            Self::build(
                root,
                None,
                Some(CatalogCache::new(base.join("cache"))),
                Some(ConsoleStore::new(base.join("data"))),
                base.join("ddl"),
            )
        }
        #[cfg(not(test))]
        {
            Self::build(
                root,
                None,
                CatalogCache::user_default(),
                ConsoleStore::user_default(),
                user_ddl_dir(),
            )
        }
    }

    #[cfg(test)]
    pub(crate) fn with_secret_store(root: &Path, secrets: Box<dyn SecretStore>) -> Self {
        let cache = CatalogCache::new(root.join(".phpide/test-catalog-cache"));
        let consoles = ConsoleStore::new(root.join(".phpide/test-consoles"));
        let ddl = root.join(".phpide/test-ddl");
        Self::build(root, Some(secrets), Some(cache), Some(consoles), ddl)
    }

    fn build(
        root: &Path,
        secrets: Option<Box<dyn SecretStore>>,
        cache: Option<CatalogCache>,
        consoles: Option<ConsoleStore>,
        ddl_dir: PathBuf,
    ) -> Self {
        let mut store = DataSourceStore::for_project(root);
        let (background_tx, background_rx) = mpsc::channel();
        let mut notice = store
            .load_error
            .as_ref()
            .map(|error| format!("The data source files could not be read: {error}"));
        let mut secrets = secrets.unwrap_or_else(|| open_secret_store(root));
        // Format 1 credentials move to the new entries.
        if store.needs_credential_migration() {
            if let Err(error) = store.migrate_credentials(&mut *secrets) {
                notice = Some(format!("Saved credentials could not be moved: {error}"));
            }
        }
        // `.env` and the catalog caches.
        {
            let sender = background_tx.clone();
            let root = root.to_path_buf();
            let ids: Vec<String> = store.list.iter().map(|source| source.id.clone()).collect();
            let cache = cache.clone();
            std::thread::spawn(move || {
                let _ = sender.send(Background::Detected(env_detect::detect(&root)));
                if let Some(cache) = cache {
                    for id in ids {
                        if let Some(catalog) = cache.load(&id) {
                            let _ = sender.send(Background::Cache(id, catalog));
                        }
                    }
                }
            });
        }
        DatabaseState {
            root: root.to_path_buf(),
            store,
            secrets: Arc::new(Mutex::new(secrets)),
            notice,
            background_tx,
            background_rx,
            connections: HashMap::new(),
            pending: HashMap::new(),
            catalogs: HashMap::new(),
            cache,
            tree: explorer::TreeState::default(),
            dialog: None,
            confirm_drop: None,
            transfer: None,
            tools_folder: String::new(),
            ddl_dir,
            writer: writer::Writer::default(),
            nosql: HashMap::new(),
            nosql_prompt: None,
            table_dialog: None,
            modeler: Default::default(),
            confirm_remove: None,
            detected: Vec::new(),
            tabs: DataTabs::default(),
            open_requests: Vec::new(),
            status: String::new(),
            tests: HashMap::new(),
            next_test: 0,
            sql: console::SqlFiles::new(consoles),
        }
    }

    pub fn reset_project(&mut self, root: &Path) {
        self.shutdown();
        *self = Self::new(root);
    }

    pub fn shutdown(&mut self) {
        for (_, mut connection) in self.connections.drain() {
            connection.worker.shutdown();
        }
        self.nosql.clear();
        self.pending.clear();
        self.sql.shutdown();
        self.tabs.shutdown();
        // The catalog cache reaches the disk before the IDE goes.
        self.writer.finish();
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn source(&self, id: &str) -> Option<&DataSource> {
        self.store.find(id)
    }

    pub(crate) fn link(&self, id: &str) -> Option<&Link> {
        self.connections
            .get(id)
            .map(|connection| &connection.link)
            .or_else(|| self.nosql.get(id).map(|connection| &connection.link))
    }

    pub(crate) fn is_connected(&self, id: &str) -> bool {
        matches!(self.link(id), Some(Link::Connected(_)))
    }

    /// Connected data sources: id, name and what they point at.
    pub(crate) fn connected_sources(&self) -> Vec<(String, String, String)> {
        self.store
            .list
            .iter()
            .filter(|source| self.is_connected(&source.id))
            .map(|source| (source.id.clone(), source.name.clone(), source.target()))
            .collect()
    }

    /// `PHPIDE_DB_URL`: adds a data source for `url` and connects it.
    pub fn connect_url_for_smoke(&mut self, url: &str) {
        let driver = url
            .split_once("://")
            .and_then(|(scheme, _)| DriverKind::from_name(scheme))
            .unwrap_or(DriverKind::Sqlite);
        let mut source = DataSource::new("PHPIDE_DB_URL", driver);
        match source.apply_url(url, &self.root.clone()) {
            Ok(password) => {
                let id = source.id.clone();
                let change = password.map_or(PasswordChange::Keep, PasswordChange::Set);
                if self.save_source(source, change).is_ok() {
                    self.connect(&id);
                    self.tree.expanded.insert(explorer::Node::Source(id));
                }
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    pub(crate) fn connect(&mut self, id: &str) {
        if matches!(self.link(id), Some(Link::Connecting | Link::Connected(_))) {
            return;
        }
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        if !source.driver.is_sql() {
            self.connect_nosql(id);
            return;
        }
        let worker = worker::Worker::start(source, self.root.clone(), self.secrets.clone());
        self.connections.insert(
            id.to_string(),
            Connection {
                worker,
                link: Link::Connecting,
            },
        );
        self.catalogs.entry(id.to_string()).or_default();
    }

    pub(crate) fn disconnect(&mut self, id: &str) {
        if let Some(mut connection) = self.connections.remove(id) {
            connection.worker.shutdown();
        }
        self.nosql.remove(id);
        self.pending.remove(id);
        if let Some(catalog) = self.catalogs.get_mut(id) {
            catalog.loading.clear();
        }
    }

    /// Sends `command`, connecting first when needed.
    fn send(&mut self, id: &str, command: worker::Command) {
        match self.connections.get(id) {
            Some(Connection {
                link: Link::Connected(_),
                worker,
            }) => {
                if !worker.send(command) {
                    self.status = "The connection was closed; connect again".into();
                }
            }
            Some(Connection {
                link: Link::Connecting,
                ..
            }) => self
                .pending
                .entry(id.to_string())
                .or_default()
                .push(command),
            _ => {
                self.pending
                    .entry(id.to_string())
                    .or_default()
                    .push(command);
                self.connect(id);
            }
        }
    }

    /// Reads `schema` (again).
    pub(crate) fn load_schema(&mut self, id: &str, schema: &str) {
        let catalog = self.catalogs.entry(id.to_string()).or_default();
        if !catalog.loading.insert(schema.to_string()) {
            return;
        }
        catalog.failed.remove(schema);
        self.send(id, worker::Command::Schema(schema.to_string()));
    }

    /// Reads the schema list and every schema already shown again.
    pub(crate) fn refresh_source(&mut self, id: &str) {
        if nosql::is_nosql(self, id) {
            self.refresh_nosql(&explorer::Node::Source(id.to_string()));
            return;
        }
        if !self.is_connected(id) {
            self.connect(id);
            return;
        }
        self.send(id, worker::Command::Schemas);
        let loaded: Vec<String> = self
            .catalogs
            .get(id)
            .map(|catalog| catalog.schemas.keys().cloned().collect())
            .unwrap_or_default();
        for schema in loaded {
            self.load_schema(id, &schema);
        }
    }

    pub(crate) fn generate_ddl(&mut self, id: &str, schema: &str, object: ObjectRef) {
        self.status = "Generating DDL…".into();
        self.send(id, worker::Command::Ddl(schema.to_string(), object));
    }

    pub(crate) fn open_data(
        &mut self,
        id: &str,
        schema: &str,
        table: &str,
        active_buffer: Option<u64>,
    ) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        let (index, new) = self.tabs.open(&source, schema, table, active_buffer);
        if new {
            self.request_page(index);
        }
    }

    pub(crate) fn drop_object(&mut self, request: DropRequest) {
        if self
            .source(&request.source)
            .is_some_and(|source| source.read_only)
        {
            self.status = "The data source is read-only".into();
            return;
        }
        self.status = format!("Dropping {}…", request.label);
        self.send(
            &request.source,
            worker::Command::Execute {
                sql: request.sql,
                schema: request.schema,
            },
        );
    }

    /// Saves `source` (new or edited) and its password.
    pub(crate) fn save_source(
        &mut self,
        source: DataSource,
        password: PasswordChange,
    ) -> Result<(), String> {
        let previous = self.source(&source.id).cloned();
        self.store
            .save(source.clone())
            .map_err(|error| error.to_string())?;
        // The password goes next to the user, in the local file.
        let key = password_key(&source.id);
        let saved = match &password {
            PasswordChange::Set(typed) => self.secrets.lock().unwrap().set(&key, typed),
            PasswordChange::Clear => self.secrets.lock().unwrap().delete(&key),
            PasswordChange::Keep => Ok(()),
        };
        if let Err(error) = saved {
            self.notice = Some(format!("The password was not saved: {error}"));
        }
        // A connection made with other settings is reopened.
        let reconnect = previous.is_some_and(|old| {
            old.connection_url(&self.root, None) != source.connection_url(&self.root, None)
        }) || matches!(self.link(&source.id), Some(Link::Failed(_)));
        if reconnect
            && (self.connections.contains_key(&source.id) || self.nosql.contains_key(&source.id))
        {
            self.disconnect(&source.id);
            self.connect(&source.id);
        }
        // Redis and MongoDB tabs connect again with the new settings.
        self.tabs.reset_nosql(&source);
        self.detected
            .retain(|detected| !detected.source.same_target(&source));
        self.status = format!("Saved {}", source.name);
        Ok(())
    }

    pub(crate) fn remove_source(&mut self, id: &str) {
        self.disconnect(id);
        if let Err(error) = self.store.remove(id) {
            self.status = error.to_string();
            return;
        }
        if let Some(cache) = &self.cache {
            cache.forget(id);
        }
        self.catalogs.remove(id);
        self.tabs.close_source(id);
        self.forget_sql_source(id);
        let _ = self.secrets.lock().unwrap().delete(&password_key(id));
    }

    /// Starts a Test Connection; [`DatabaseState::test_result`] reports it.
    pub(crate) fn start_test(&mut self, source: DataSource, typed: Option<String>) -> u64 {
        self.next_test += 1;
        let id = self.next_test;
        self.tests.insert(id, None);
        let sender = self.background_tx.clone();
        let (root, secrets) = (self.root.clone(), self.secrets.clone());
        std::thread::spawn(move || {
            let result = worker::test(source, root, secrets, typed);
            let _ = sender.send(Background::Test(id, result));
        });
        id
    }

    pub(crate) fn test_result(&self, id: u64) -> Option<&Result<String, String>> {
        self.tests.get(&id).and_then(Option::as_ref)
    }

    /// Schemas the explorer shows for `id`: the chosen ones, or every
    /// non-system schema.
    pub(crate) fn visible_schemas(&self, id: &str) -> Vec<String> {
        let Some(catalog) = self.catalogs.get(id) else {
            return Vec::new();
        };
        let chosen = self
            .source(id)
            .map(|source| source.schemas.clone())
            .unwrap_or_default();
        match &catalog.list {
            Some(list) => list
                .schemas
                .iter()
                .filter(|entry| {
                    if chosen.is_empty() {
                        !entry.system
                    } else {
                        chosen.contains(&entry.name)
                    }
                })
                .map(|entry| entry.name.clone())
                .collect(),
            None => catalog.schemas.keys().cloned().collect(),
        }
    }

    /// Shows or hides `schema` in the explorer (saved in the data source).
    pub(crate) fn toggle_schema(&mut self, id: &str, schema: &str) {
        let mut visible = self.visible_schemas(id);
        if let Some(position) = visible.iter().position(|name| name == schema) {
            visible.remove(position);
        } else {
            visible.push(schema.to_string());
        }
        if let Some(mut source) = self.source(id).cloned() {
            source.schemas = visible;
            if let Err(error) = self.store.save(source) {
                self.status = error.to_string();
            }
        }
    }

    /// Opens the dialog filled with the `index`-th data source from `.env`.
    pub(crate) fn add_detected(&mut self, index: usize) {
        if let Some(detected) = self.detected.get(index).cloned() {
            self.dialog = Some(dialog::SourceDialog::from_detected(detected));
        }
    }

    /// Files to open in the editor (generated DDL).
    pub(crate) fn take_open_requests(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.open_requests)
    }

    fn save_cache(&self, id: &str) {
        let (Some(cache), Some(catalog)) = (self.cache.clone(), self.catalogs.get(id)) else {
            return;
        };
        let snapshot = CachedCatalog {
            list: catalog.list.clone(),
            schemas: catalog.schemas.clone(),
        };
        let id = id.to_string();
        self.writer.run(move || {
            let _ = cache.store(&id, &snapshot);
        });
    }

    /// Runs a modeler script on the data source's explorer session; the
    /// answer goes to the table dialog.
    pub(crate) fn run_script(&mut self, id: &str, schema: &str, script: phpide_schema::Script) {
        self.status = format!("Running the DDL in {schema}…");
        self.send(id, worker::Command::Script(script));
    }

    /// Opens `text` as a `.sql` file bound to `id` and `schema` (the
    /// modeler's Open in Console).
    pub(crate) fn open_sql_text(&mut self, id: &str, schema: &str, name: &str, text: &str) {
        let source = self
            .source(id)
            .map(|source| source.name.clone())
            .unwrap_or_default();
        let safe = |text: &str| -> String {
            text.chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect()
        };
        let dir = self.ddl_dir.join(safe(&source));
        let path = dir.join(format!("{}.{}.sql", safe(schema), safe(name)));
        match std::fs::create_dir_all(&dir)
            .and_then(|_| phpide_core::fsutil::write_atomic(&path, text.as_bytes()))
        {
            Ok(()) => {
                self.bind_sql(&path, Some(id.to_string()), Some(schema.to_string()));
                self.open_requests.push(path);
            }
            Err(error) => self.status = format!("Could not write the DDL: {error}"),
        }
    }

    fn write_ddl(&mut self, id: &str, schema: &str, object: &ObjectRef, ddl: &str) {
        let name = match object {
            ObjectRef::Table(name)
            | ObjectRef::View(name)
            | ObjectRef::MaterializedView(name)
            | ObjectRef::Sequence(name) => name.clone(),
            ObjectRef::Routine { name, .. } => name.clone(),
        };
        let safe = |text: &str| -> String {
            text.chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect()
        };
        let source = self
            .source(id)
            .map(|source| source.name.clone())
            .unwrap_or_default();
        let dir = self.ddl_dir.join(safe(&source));
        let path = dir.join(format!("{}.{}.sql", safe(schema), safe(&name)));
        let header = format!("-- DDL of {schema}.{name} ({source}), generated by PHP IDE\n\n");
        // Written whole or not at all: the editor may be reading the file
        // of an earlier Generate DDL.
        match std::fs::create_dir_all(&dir).and_then(|_| {
            phpide_core::fsutil::write_atomic(&path, format!("{header}{ddl}\n").as_bytes())
        }) {
            Ok(()) => {
                self.status = format!("DDL of {name}");
                self.open_requests.push(path);
            }
            Err(error) => self.status = format!("Could not write the DDL: {error}"),
        }
    }

    pub fn poll(&mut self) {
        while let Ok(event) = self.background_rx.try_recv() {
            match event {
                Background::Detected(found) => {
                    self.detected = found
                        .into_iter()
                        .filter(|detected| {
                            !self
                                .store
                                .list
                                .iter()
                                .any(|source| source.same_target(&detected.source))
                        })
                        .collect();
                }
                Background::Cache(id, cached) => {
                    let catalog = self.catalogs.entry(id).or_default();
                    if catalog.list.is_none() {
                        catalog.list = cached.list;
                    }
                    for (name, schema) in cached.schemas {
                        catalog.schemas.entry(name).or_insert(schema);
                    }
                    catalog.revision += 1;
                }
                Background::Test(id, result) => {
                    if let Some(slot) = self.tests.get_mut(&id) {
                        *slot = Some(result);
                    }
                }
            }
        }

        let mut events = Vec::new();
        for (id, connection) in &self.connections {
            while let Ok(event) = connection.worker.events.try_recv() {
                events.push((id.clone(), event));
            }
        }
        for (id, event) in events {
            self.handle(&id, event);
        }
        self.poll_data_tabs();
        self.poll_nosql();
        self.poll_sql();
    }

    fn handle(&mut self, id: &str, event: worker::Event) {
        use worker::Event;
        match event {
            Event::Connected(Ok(version)) => {
                if let Some(connection) = self.connections.get_mut(id) {
                    connection.link = Link::Connected(version);
                }
                for command in self.pending.remove(id).unwrap_or_default() {
                    self.send(id, command);
                }
            }
            Event::Connected(Err(error)) | Event::Lost(error) => {
                let name = self.source(id).map(|s| s.name.clone()).unwrap_or_default();
                self.status = format!("{name}: {error}");
                if let Some(connection) = self.connections.get_mut(id) {
                    connection.link = Link::Failed(error.clone());
                }
                self.pending.remove(id);
                if let Some(catalog) = self.catalogs.get_mut(id) {
                    catalog.loading.clear();
                }
            }
            Event::Schemas(Ok(list)) => {
                let current = list.current.clone();
                let catalog = self.catalogs.entry(id.to_string()).or_default();
                let known: Vec<String> = catalog.schemas.keys().cloned().collect();
                catalog.list = Some(list);
                catalog.revision += 1;
                // Cached schemas are read again, and so are the ones chosen
                // in "Schemas"; the default one is opened.
                let mut to_load = known;
                let chosen = self
                    .source(id)
                    .map(|source| source.schemas.clone())
                    .unwrap_or_default();
                for schema in self.visible_schemas(id) {
                    if chosen.contains(&schema) && !to_load.contains(&schema) {
                        to_load.push(schema);
                    }
                }
                if let Some(current) = current {
                    if self.visible_schemas(id).contains(&current) {
                        self.tree
                            .expanded
                            .insert(explorer::Node::Schema(id.to_string(), current.clone()));
                        if !to_load.contains(&current) {
                            to_load.push(current);
                        }
                    }
                }
                for schema in to_load {
                    self.load_schema(id, &schema);
                }
                self.save_cache(id);
            }
            Event::Schemas(Err(error)) => self.status = error,
            Event::Schema(name, result) => {
                let catalog = self.catalogs.entry(id.to_string()).or_default();
                catalog.loading.remove(&name);
                match result {
                    Ok(schema) => {
                        if !schema.errors.is_empty() {
                            self.status = format!("{name}: {}", schema.errors.join("; "));
                        }
                        catalog.failed.remove(&name);
                        catalog.schemas.insert(name, schema);
                        catalog.revision += 1;
                        self.save_cache(id);
                    }
                    Err(error) => {
                        catalog.failed.insert(name, error);
                    }
                }
            }
            Event::Ddl(schema, object, Ok(ddl)) => self.write_ddl(id, &schema, &object, &ddl),
            Event::Ddl(_, _, Err(error)) => self.status = error,
            Event::Executed {
                sql,
                schema,
                result,
            } => match result {
                Ok(()) => {
                    self.status = format!("Done: {sql}");
                    let catalog = self.catalogs.entry(id.to_string()).or_default();
                    catalog.loading.remove(&schema);
                    self.load_schema(id, &schema);
                }
                Err(error) => self.notice = Some(error),
            },
            Event::Script(result) => crate::modeler::service::on_executed(self, result),
            // Data tab and console events come from their own workers.
            Event::Page(_)
            | Event::Count(_)
            | Event::Applied(_)
            | Event::Statement { .. }
            | Event::More { .. }
            | Event::Released { .. }
            | Event::RunDone { .. }
            | Event::Transaction(_)
            | Event::Plan { .. } => {}
        }
    }
}

impl Drop for DatabaseState {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod console_tests;
#[cfg(test)]
mod tests;
