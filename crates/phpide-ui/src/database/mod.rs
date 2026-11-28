//! Database tool window (Phase 15): data sources, the explorer and the table
//! data tabs.
//!
//! - One worker thread per connected data source (D9); the UI sends commands
//!   and reads events once per frame.
//! - The keyring is opened in the background (unlocking can prompt), then
//!   format 1 credentials are migrated; `.env` and the catalog caches are
//!   read there too. Passwords are only read by worker threads.
//! - Each data source's catalog is cached in `~/.cache/phpide/db` (D12): the
//!   explorer shows the cache at once and refreshes it once connected.
//! - SQL consoles and `.sql` files (Phase 16) run on connections of their
//!   own; see [`console`] and [`sql_pane`].

mod console;
mod data_tabs;
mod dialog;
mod explorer;
mod plan_view;
mod sql_assist;
mod sql_pane;
mod worker;

pub(crate) use console::GuardedClose;
#[cfg(test)]
pub(crate) use console::{ResultView, SqlFile as SqlFileView, SqlPrompt};
pub(crate) use data_tabs::{show_data_tab, strip_tabs, DataTabs, StripAction};
pub(crate) use explorer::show;
#[cfg(test)]
pub(crate) use explorer::{Folder, Group, Node, ObjectKind};
pub(crate) use sql_pane::{is_sql, open_paths};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};

use phpide_db::catalog_cache::{CachedCatalog, CatalogCache};
use phpide_db::console_store::ConsoleStore;
use phpide_db::datasource::{password_key, DataSource, DataSourceStore};
use phpide_db::env_detect::{self, Detected};
use phpide_db::introspect::{ObjectRef, Schema, SchemaList};
use phpide_db::secrets::{open_secret_store, SecretStore, SessionOnly};
use phpide_db::DriverKind;

/// The keyring, `None` while it is being opened.
pub(crate) type SharedSecrets = Arc<Mutex<Option<Box<dyn SecretStore>>>>;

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
    Secrets {
        store: Box<dyn SecretStore>,
        migrated: Result<usize, String>,
    },
    Detected(Vec<Detected>),
    Cache(String, CachedCatalog),
    SecretSaved(String, Result<(), String>),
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
    /// The keyring in use, once open.
    pub(crate) secrets_backend: Option<String>,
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
    /// Passwords saved this moment and not yet in the keyring (written in
    /// the background): connections opened meanwhile use them. In memory
    /// only, gone once the keyring has them.
    fresh_passwords: HashMap<String, String>,
    /// Consoles and `.sql` files.
    pub(crate) sql: console::SqlFiles,
}

impl DatabaseState {
    pub fn new(root: &Path) -> Self {
        Self::build(
            root,
            None,
            CatalogCache::user_default(),
            ConsoleStore::user_default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_secret_store(root: &Path, secrets: Box<dyn SecretStore>) -> Self {
        let cache = CatalogCache::new(root.join(".phpide/test-catalog-cache"));
        let consoles = ConsoleStore::new(root.join(".phpide/test-consoles"));
        Self::build(root, Some(secrets), Some(cache), Some(consoles))
    }

    fn build(
        root: &Path,
        secrets: Option<Box<dyn SecretStore>>,
        cache: Option<CatalogCache>,
        consoles: Option<ConsoleStore>,
    ) -> Self {
        let store = DataSourceStore::for_project(root);
        let (background_tx, background_rx) = mpsc::channel();
        let notice = store
            .load_error
            .as_ref()
            .map(|error| format!("The data source files could not be read: {error}"));
        // Keyring (and format 1 migration) off the UI thread.
        {
            let sender = background_tx.clone();
            let root = root.to_path_buf();
            std::thread::spawn(move || {
                let mut store = secrets.unwrap_or_else(open_secret_store);
                let migrated = DataSourceStore::for_project(&root)
                    .migrate_credentials(&mut *store)
                    .map_err(|error| error.to_string());
                let _ = sender.send(Background::Secrets { store, migrated });
            });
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
            secrets: Arc::new(Mutex::new(None)),
            secrets_backend: None,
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
            confirm_remove: None,
            detected: Vec::new(),
            tabs: DataTabs::default(),
            open_requests: Vec::new(),
            status: String::new(),
            tests: HashMap::new(),
            next_test: 0,
            fresh_passwords: HashMap::new(),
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
        self.pending.clear();
        self.sql.shutdown();
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn source(&self, id: &str) -> Option<&DataSource> {
        self.store.find(id)
    }

    pub(crate) fn link(&self, id: &str) -> Option<&Link> {
        self.connections.get(id).map(|connection| &connection.link)
    }

    pub(crate) fn is_connected(&self, id: &str) -> bool {
        matches!(self.link(id), Some(Link::Connected(_)))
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
        let typed = self.fresh_passwords.get(id).cloned();
        let worker = worker::Worker::start(source, self.root.clone(), self.secrets.clone(), typed);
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

    pub(crate) fn request_page(&mut self, index: usize) {
        let Some(tab) = self.tabs.tabs.get_mut(index) else {
            return;
        };
        tab.loading = true;
        tab.error = None;
        let command = worker::Command::Page {
            tab: tab.id,
            schema: Some(tab.schema.clone()),
            table: tab.table.clone(),
            page: tab.page,
            size: tab.page_size,
        };
        let id = tab.source_id.clone();
        self.send(&id, command);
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
        match &password {
            PasswordChange::Set(typed) => {
                self.fresh_passwords
                    .insert(source.id.clone(), typed.clone());
            }
            PasswordChange::Clear => {
                self.fresh_passwords.remove(&source.id);
            }
            PasswordChange::Keep => {}
        }
        if password != PasswordChange::Keep {
            let id = source.id.clone();
            let secrets = self.secrets.clone();
            let sender = self.background_tx.clone();
            let key = password_key(&source.id);
            let change = password;
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                loop {
                    let mut guard = secrets.lock().unwrap();
                    if let Some(store) = guard.as_mut() {
                        let result = match &change {
                            PasswordChange::Set(password) => store.set(&key, password),
                            PasswordChange::Clear => store.delete(&key),
                            PasswordChange::Keep => Ok(()),
                        };
                        let _ = sender.send(Background::SecretSaved(
                            id,
                            result.map_err(|error| error.to_string()),
                        ));
                        return;
                    }
                    drop(guard);
                    if std::time::Instant::now() > deadline {
                        let _ = sender.send(Background::SecretSaved(
                            id,
                            Err("the keyring did not open; the password was not saved".into()),
                        ));
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            });
        }
        // A connection made with other settings is reopened.
        let reconnect = previous.is_some_and(|old| {
            old.connection_url(&self.root, None) != source.connection_url(&self.root, None)
        }) || matches!(self.link(&source.id), Some(Link::Failed(_)));
        if reconnect && self.connections.contains_key(&source.id) {
            self.disconnect(&source.id);
            self.connect(&source.id);
        }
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
        self.fresh_passwords.remove(id);
        let secrets = self.secrets.clone();
        let key = password_key(id);
        std::thread::spawn(move || {
            if let Some(store) = secrets.lock().unwrap().as_mut() {
                let _ = store.delete(&key);
            }
        });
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
        std::thread::spawn(move || {
            let _ = cache.store(&id, &snapshot);
        });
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
        let dir = std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .unwrap_or_else(std::env::temp_dir)
            .join("phpide/db/ddl")
            .join(safe(&source));
        let path = dir.join(format!("{}.{}.sql", safe(schema), safe(&name)));
        let header = format!("-- DDL of {schema}.{name} ({source}), generated by PHP IDE\n\n");
        match std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::write(&path, format!("{header}{ddl}\n")))
        {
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
                Background::Secrets { store, migrated } => {
                    let backend = store.backend_name().to_string();
                    if store.backend_name() == SessionOnly::default().backend_name() {
                        self.notice =
                            Some("No keyring: passwords are kept for this session only.".into());
                    }
                    *self.secrets.lock().unwrap() = Some(store);
                    self.secrets_backend = Some(backend);
                    match migrated {
                        Ok(0) => {}
                        Ok(_) => self.store = DataSourceStore::for_project(&self.root),
                        Err(error) => {
                            self.notice =
                                Some(format!("Saved credentials could not be moved: {error}"))
                        }
                    }
                }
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
                Background::SecretSaved(id, Err(error)) => {
                    self.fresh_passwords.remove(&id);
                    self.notice = Some(format!("The password was not saved: {error}"))
                }
                Background::SecretSaved(id, Ok(())) => {
                    self.fresh_passwords.remove(&id);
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
            Event::Connected(Err(error)) => {
                let name = self.source(id).map(|s| s.name.clone()).unwrap_or_default();
                self.status = format!("{name}: {error}");
                if let Some(connection) = self.connections.get_mut(id) {
                    connection.link = Link::Failed(error.clone());
                }
                self.pending.remove(id);
                if let Some(catalog) = self.catalogs.get_mut(id) {
                    catalog.loading.clear();
                }
                self.tabs.failed(id, &error);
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
            Event::Page(tab, result) => self.tabs.loaded(tab, result),
            // Console events come from console workers only.
            Event::Statement { .. }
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
