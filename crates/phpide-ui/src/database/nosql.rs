//! Redis and MongoDB in the Database tool window (Phase 22).
//!
//! They speak no SQL, so they have sessions of their own: a worker thread
//! per connection (D9) — one for the explorer, one for each tab — runs jobs
//! on its session and reports back once per frame. The explorer shows Redis
//! databases and their keys, read with SCAN (never KEYS) a page at a time
//! and grouped by `:`, and MongoDB databases, collections (and views) and
//! indexes. Keys and collections open in tabs (see [`super::nosql_tabs`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;
use phpide_db::datasource::DataSource;
use phpide_db::nosql::mongo::{self, bson::Bson, CollectionInfo, CollectionKind, IndexInfo};
use phpide_db::nosql::redis::{self as rds, Edit};
use phpide_db::nosql::{bytes_text, text_bytes};
use phpide_db::DriverKind;
use phpide_icons::IconId;

use super::explorer::{Action, Node, Row, Tint};
use super::nosql_tabs::{TabTag, Target};
use super::{DatabaseState, Link, SharedSecrets};
use crate::design::components::{
    menu_item, menu_separator, Button, ButtonKind, Dialog, Select, TextInput,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

/// Keys read per SCAN page in the explorer.
pub(crate) const KEYS_PAGE: usize = 500;

// ---------------------------------------------------------------------------
// Sessions and workers

pub(crate) enum Session {
    Redis(Box<rds::RedisSession>),
    Mongo(Box<mongo::MongoSession>),
}

impl Session {
    pub fn redis(&mut self) -> Result<&mut rds::RedisSession, String> {
        match self {
            Session::Redis(session) => Ok(session),
            Session::Mongo(_) => Err("not a Redis connection".into()),
        }
    }

    pub fn mongo(&mut self) -> Result<&mongo::MongoSession, String> {
        match self {
            Session::Mongo(session) => Ok(session),
            Session::Redis(_) => Err("not a MongoDB connection".into()),
        }
    }

    fn version(&self) -> String {
        match self {
            Session::Redis(session) => session.version.clone(),
            Session::Mongo(session) => session.version.clone(),
        }
    }
}

/// An error in the words the window shows.
pub(crate) fn error_text(error: &phpide_core::IdeError) -> String {
    error.message.clone()
}

/// Opens the session of a data source URL.
fn open_url(driver: DriverKind, url: &str) -> Result<Session, String> {
    let opened = match driver {
        DriverKind::Redis => rds::connect(url).map(|session| Session::Redis(Box::new(session))),
        DriverKind::MongoDb => mongo::connect(url).map(|session| Session::Mongo(Box::new(session))),
        other => return Err(format!("{} is not Redis or MongoDB", other.label())),
    };
    opened.map_err(|error| {
        if error.action.is_empty() {
            error.message
        } else {
            format!("{} — {}", error.message, error.action)
        }
    })
}

/// The URL of a data source with its saved password.
fn source_url(source: &DataSource, root: &Path, secrets: &SharedSecrets) -> Result<String, String> {
    let password = super::worker::password(secrets, source, None)?;
    Ok(source.connection_url(root, password.as_deref()))
}

/// A session of a job's own (export, import), with the saved password.
pub(crate) fn open_source(
    source: &DataSource,
    root: &Path,
    secrets: &SharedSecrets,
) -> Result<Session, String> {
    open_url(source.driver, &source_url(source, root, secrets)?)
}

/// Test Connection: opens, reads the version, closes.
pub(super) fn test(url: &str, driver: DriverKind) -> Result<String, String> {
    open_url(driver, url).map(|session| session.version())
}

/// What a job answers.
pub(crate) enum Answer {
    Done,
    RedisDbs(Vec<rds::DbInfo>),
    Keys(Vec<Vec<u8>>, u64),
    /// A key's type, TTL and size, and the first page of its value
    /// (`None`: the key is gone).
    Key(Option<(rds::KeyInfo, rds::ValuePage)>),
    Page(rds::ValuePage),
    /// A console's answer, and the Redis database selected after it.
    Reply(String, i64),
    /// The MongoDB shell's answer, and the database in use after it.
    Shell(String, String),
    MongoDbs(Vec<mongo::DbInfo>),
    Collections(Vec<CollectionInfo>),
    Indexes(Vec<IndexInfo>),
    Docs(mongo::Page),
    Count(u64),
    Plan(mongo::Explain),
    Inserted(Bson),
    /// A Redis console command that streams (SUBSCRIBE, MONITOR…), on a
    /// connection of its own.
    Listener(phpide_db::nosql::redis_listen::Listener),
}

pub(crate) type Job = Box<dyn FnOnce(&mut Session) -> Result<Answer, String> + Send>;

pub(crate) enum Event<T> {
    /// The server's name and version.
    Connected(Result<String, String>),
    Done(T, Result<Answer, String>),
}

/// A connection on a thread of its own: jobs run in order, each answer is
/// reported with the tag it was sent with.
pub(crate) struct Worker<T> {
    jobs: Option<mpsc::Sender<(T, Job)>>,
    pub events: mpsc::Receiver<Event<T>>,
    join: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Worker<T> {
    pub fn start(source: DataSource, root: PathBuf, secrets: SharedSecrets) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<(T, Job)>();
        let (event_tx, event_rx) = mpsc::channel::<Event<T>>();
        let join = std::thread::Builder::new()
            .name(format!("nosql-{}", source.name))
            .spawn(move || {
                let opened = source_url(&source, &root, &secrets)
                    .and_then(|url| open_url(source.driver, &url).map(|session| (url, session)));
                let (url, mut session) = match opened {
                    Ok(opened) => opened,
                    Err(error) => {
                        let _ = event_tx.send(Event::Connected(Err(error)));
                        return;
                    }
                };
                let _ = event_tx.send(Event::Connected(Ok(session.version())));
                while let Ok((tag, job)) = job_rx.recv() {
                    // A Redis connection that broke (server restarted, idle
                    // timeout) is opened again; MongoDB's client does that
                    // on its own.
                    if matches!(&session, Session::Redis(redis) if !redis.is_open()) {
                        if let Ok(again) = open_url(source.driver, &url) {
                            session = again;
                        }
                    }
                    // A job that panics answers with an error and the
                    // connection goes on; no crash report (32.2).
                    let result = phpide_core::diag::recover(|| job(&mut session))
                        .unwrap_or_else(|message| Err(format!("internal error: {message}")));
                    if event_tx.send(Event::Done(tag, result)).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn NoSQL worker");
        Worker {
            jobs: Some(job_tx),
            events: event_rx,
            join: Some(join),
        }
    }

    pub fn send(&self, tag: T, job: Job) -> bool {
        self.jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send((tag, job)).is_ok())
    }
}

impl<T> Worker<T> {
    /// Ends the thread once its job finishes (closing the queue); a job in
    /// flight is not waited for.
    pub fn shutdown(&mut self) {
        self.jobs = None;
        if let Some(join) = self.join.take() {
            if join.is_finished() {
                let _ = join.join();
            }
        }
    }
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// The explorer's catalog

/// What an explorer job was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tag {
    Databases,
    /// A SCAN page; `more` adds to the keys shown.
    Keys {
        db: i64,
        more: bool,
    },
    Collections(String),
    Indexes(String, String),
    /// A change made from the explorer: what to say and to read again.
    Changed(String, Refresh),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refresh {
    Databases,
    Keys(i64),
    Collections(String),
}

/// A Redis database's keys read so far.
#[derive(Debug, Default)]
pub(crate) struct KeyList {
    /// The SCAN pattern (`*` when empty).
    pub pattern: String,
    /// Sorted, without repeats.
    pub keys: Vec<Vec<u8>>,
    /// Where SCAN goes on (0: every key was read).
    pub cursor: u64,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct NosqlCatalog {
    pub redis: Option<Vec<rds::DbInfo>>,
    pub mongo: Option<Vec<mongo::DbInfo>>,
    pub error: Option<String>,
    pub keys: BTreeMap<i64, KeyList>,
    pub collections: HashMap<String, Result<Vec<CollectionInfo>, String>>,
    pub indexes: HashMap<(String, String), Result<Vec<IndexInfo>, String>>,
    /// Jobs in flight, by [`loading_key`].
    pub loading: HashSet<String>,
}

pub(crate) struct NosqlConnection {
    worker: Worker<Tag>,
    pub link: Link,
    pub catalog: NosqlCatalog,
}

fn loading_key(tag: &Tag) -> String {
    match tag {
        Tag::Databases => "databases".into(),
        Tag::Keys { db, .. } => format!("keys:{db}"),
        Tag::Collections(db) => format!("collections:{db}"),
        Tag::Indexes(db, collection) => format!("indexes:{db}\u{0}{collection}"),
        Tag::Changed(..) => "change".into(),
    }
}

fn databases_job(driver: DriverKind) -> Job {
    Box::new(move |session| match driver {
        DriverKind::Redis => session
            .redis()?
            .databases()
            .map(Answer::RedisDbs)
            .map_err(|e| error_text(&e)),
        _ => session
            .mongo()?
            .databases()
            .map(Answer::MongoDbs)
            .map_err(|e| error_text(&e)),
    })
}

/// A source's NoSQL connection, if it has one (and it is Redis or MongoDB).
pub(crate) fn is_nosql(db: &DatabaseState, id: &str) -> bool {
    db.source(id).is_some_and(|source| !source.driver.is_sql())
}

impl DatabaseState {
    pub(crate) fn nosql_catalog(&self, id: &str) -> Option<&NosqlCatalog> {
        self.nosql.get(id).map(|connection| &connection.catalog)
    }

    pub(super) fn connect_nosql(&mut self, id: &str) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        let driver = source.driver;
        let worker = Worker::start(source, self.root.clone(), self.secrets.clone());
        self.nosql.insert(
            id.to_string(),
            NosqlConnection {
                worker,
                link: Link::Connecting,
                catalog: NosqlCatalog::default(),
            },
        );
        self.nosql_job(id, Tag::Databases, databases_job(driver));
    }

    /// Sends an explorer job (connecting first when needed).
    pub(crate) fn nosql_job(&mut self, id: &str, tag: Tag, job: Job) {
        // Not connected (or it failed): connect again, the databases first.
        if !self.nosql.contains_key(id) || matches!(self.link(id), Some(Link::Failed(_))) {
            self.nosql.remove(id);
            self.connect_nosql(id);
        }
        let Some(connection) = self.nosql.get_mut(id) else {
            return;
        };
        connection.catalog.loading.insert(loading_key(&tag));
        if let Tag::Keys { db, .. } = &tag {
            connection.catalog.keys.entry(*db).or_default().loading = true;
        }
        if !connection.worker.send(tag, job) {
            connection.link = Link::Failed("The connection was closed; connect again".into());
            connection.catalog.loading.clear();
        }
    }

    /// Reads a Redis database's keys from the start (`more`: the next page).
    pub(crate) fn scan_keys(&mut self, id: &str, db: i64, more: bool) {
        let list = self
            .nosql
            .get(id)
            .and_then(|connection| connection.catalog.keys.get(&db));
        if list.is_some_and(|list| list.loading) {
            return;
        }
        let pattern = list.map(|list| list.pattern.clone()).unwrap_or_default();
        let cursor = if more {
            list.map_or(0, |list| list.cursor)
        } else {
            0
        };
        if more && cursor == 0 {
            return;
        }
        self.nosql_job(
            id,
            Tag::Keys { db, more },
            Box::new(move |session| {
                session
                    .redis()?
                    .scan(db, &pattern, cursor, KEYS_PAGE)
                    .map(|(keys, cursor)| Answer::Keys(keys, cursor))
                    .map_err(|e| error_text(&e))
            }),
        );
    }

    /// Shows the keys matching `pattern` (`*` for all).
    pub(crate) fn set_key_pattern(&mut self, id: &str, db: i64, pattern: &str) {
        let pattern = pattern.trim();
        let pattern = if pattern == "*" { "" } else { pattern };
        if let Some(connection) = self.nosql.get_mut(id) {
            let list = connection.catalog.keys.entry(db).or_default();
            list.pattern = pattern.to_string();
            list.keys.clear();
            list.cursor = 0;
        }
        self.scan_keys(id, db, false);
    }

    pub(crate) fn load_collections(&mut self, id: &str, db: &str) {
        let name = db.to_string();
        self.nosql_job(
            id,
            Tag::Collections(db.to_string()),
            Box::new(move |session| {
                session
                    .mongo()?
                    .collections(&name)
                    .map(Answer::Collections)
                    .map_err(|e| error_text(&e))
            }),
        );
    }

    pub(crate) fn load_indexes(&mut self, id: &str, db: &str, collection: &str) {
        let (name, collection_name) = (db.to_string(), collection.to_string());
        self.nosql_job(
            id,
            Tag::Indexes(db.to_string(), collection.to_string()),
            Box::new(move |session| {
                session
                    .mongo()?
                    .indexes(&name, &collection_name)
                    .map(Answer::Indexes)
                    .map_err(|e| error_text(&e))
            }),
        );
    }

    /// Refresh (F5) of a NoSQL node: what it shows is read again.
    pub(crate) fn refresh_nosql(&mut self, node: &Node) {
        let id = node.source().to_string();
        match self.link(&id) {
            Some(Link::Connected(_)) => {}
            Some(Link::Connecting) => return,
            _ => {
                self.disconnect(&id);
                self.connect(&id);
                return;
            }
        }
        let driver = self.source(&id).map(|source| source.driver);
        match node {
            Node::Source(_) => {
                let Some(driver) = driver else {
                    return;
                };
                self.nosql_job(&id, Tag::Databases, databases_job(driver));
                let shown: Vec<String> = self
                    .tree
                    .expanded
                    .iter()
                    .filter_map(|node| match node {
                        Node::NosqlDb(source, db) if *source == id => Some(db.clone()),
                        _ => None,
                    })
                    .collect();
                for db in shown {
                    self.refresh_db(&id, driver, &db);
                }
            }
            Node::NosqlDb(_, db)
            | Node::KeyFolder(_, db, _)
            | Node::Key(_, db, _)
            | Node::MoreKeys(_, db) => {
                if let Some(driver) = driver {
                    self.refresh_db(&id, driver, db);
                }
            }
            Node::Collection(_, db, collection) | Node::MongoIndex(_, db, collection, _) => {
                self.load_collections(&id, db);
                self.load_indexes(&id, db, collection);
            }
            _ => {}
        }
    }

    fn refresh_db(&mut self, id: &str, driver: DriverKind, db: &str) {
        match driver {
            DriverKind::Redis => {
                if let Ok(index) = db.parse::<i64>() {
                    self.scan_keys(id, index, false);
                }
                self.nosql_job(id, Tag::Databases, databases_job(driver));
            }
            _ => self.load_collections(id, db),
        }
    }

    fn after_change(&mut self, id: &str, refresh: Refresh) {
        let driver = self.source(id).map(|source| source.driver);
        match refresh {
            Refresh::Databases => {
                if let Some(driver) = driver {
                    self.nosql_job(id, Tag::Databases, databases_job(driver));
                }
            }
            Refresh::Keys(db) => {
                self.scan_keys(id, db, false);
                if let Some(driver) = driver {
                    self.nosql_job(id, Tag::Databases, databases_job(driver));
                }
            }
            Refresh::Collections(db) => self.load_collections(id, &db),
        }
    }

    /// After an import or a change made in a tab.
    pub(crate) fn nosql_changed(&mut self, id: &str, refresh: Refresh) {
        if self.nosql.contains_key(id) {
            self.after_change(id, refresh);
        }
    }

    pub(super) fn poll_nosql(&mut self) {
        let mut events = Vec::new();
        for (id, connection) in &self.nosql {
            while let Ok(event) = connection.worker.events.try_recv() {
                events.push((id.clone(), event));
            }
        }
        for (id, event) in events {
            self.handle_nosql(&id, event);
        }
        self.poll_nosql_tabs();
    }

    fn handle_nosql(&mut self, id: &str, event: Event<Tag>) {
        let name = self
            .source(id)
            .map(|source| source.name.clone())
            .unwrap_or_default();
        let Some(connection) = self.nosql.get_mut(id) else {
            return;
        };
        let mut follow = None;
        match event {
            Event::Connected(Ok(version)) => connection.link = Link::Connected(version),
            Event::Connected(Err(error)) => {
                self.status = format!("{name}: {error}");
                connection.link = Link::Failed(error);
                connection.catalog.loading.clear();
                for list in connection.catalog.keys.values_mut() {
                    list.loading = false;
                }
            }
            Event::Done(tag, result) => {
                let catalog = &mut connection.catalog;
                catalog.loading.remove(&loading_key(&tag));
                match (tag, result) {
                    (Tag::Databases, Ok(Answer::RedisDbs(dbs))) => {
                        catalog.redis = Some(dbs);
                        catalog.error = None;
                    }
                    (Tag::Databases, Ok(Answer::MongoDbs(dbs))) => {
                        catalog.mongo = Some(dbs);
                        catalog.error = None;
                    }
                    (Tag::Databases, Err(error)) => catalog.error = Some(error),
                    (Tag::Keys { db, more }, result) => {
                        let list = catalog.keys.entry(db).or_default();
                        list.loading = false;
                        match result {
                            Ok(Answer::Keys(keys, cursor)) => {
                                if !more {
                                    list.keys.clear();
                                }
                                let mut all: BTreeSet<Vec<u8>> =
                                    std::mem::take(&mut list.keys).into_iter().collect();
                                all.extend(keys);
                                list.keys = all.into_iter().collect();
                                list.cursor = cursor;
                                list.error = None;
                            }
                            Ok(_) => {}
                            Err(error) => list.error = Some(error),
                        }
                    }
                    (Tag::Collections(db), Ok(Answer::Collections(list))) => {
                        catalog.collections.insert(db, Ok(list));
                    }
                    (Tag::Collections(db), Err(error)) => {
                        catalog.collections.insert(db, Err(error));
                    }
                    (Tag::Indexes(db, collection), Ok(Answer::Indexes(list))) => {
                        catalog.indexes.insert((db, collection), Ok(list));
                    }
                    (Tag::Indexes(db, collection), Err(error)) => {
                        catalog.indexes.insert((db, collection), Err(error));
                    }
                    (Tag::Changed(message, refresh), Ok(_)) => {
                        self.status = message;
                        follow = Some(refresh);
                    }
                    (Tag::Changed(..), Err(error)) => self.notice = Some(error),
                    _ => {}
                }
            }
        }
        if let Some(refresh) = follow {
            self.after_change(id, refresh);
        }
    }

    /// Whether the explorer waits for a NoSQL answer.
    pub(crate) fn nosql_busy(&self) -> bool {
        self.nosql.values().any(|connection| {
            connection.link == Link::Connecting || !connection.catalog.loading.is_empty()
        })
    }
}

// ---------------------------------------------------------------------------
// Explorer rows

pub(crate) fn size_text(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b if b < 1024 * 1024 * 1024 => format!("{:.1} MB", b as f64 / 1048576.0),
        b => format!("{:.1} GB", b as f64 / 1073741824.0),
    }
}

/// The rows of an expanded Redis or MongoDB data source, after its own.
pub(super) fn rows(out: &mut Vec<Row>, db: &DatabaseState, source: &DataSource, filter: &str) {
    let id = source.id.as_str();
    let link = db.link(id);
    let Some(catalog) = db.nosql_catalog(id) else {
        return;
    };
    if let Some(error) = &catalog.error {
        out.push(Row::message(id, 1, 1, error.clone(), Tint::Error));
    }
    match source.driver {
        DriverKind::Redis => redis_rows(out, db, id, catalog, filter),
        _ => mongo_rows(out, db, id, catalog, filter),
    }
    if catalog.redis.is_none() && catalog.mongo.is_none() && catalog.error.is_none() {
        let text = match link {
            Some(Link::Connecting) => "Connecting…",
            Some(Link::Connected(_)) => "Reading databases…",
            _ => return,
        };
        out.push(Row::message(id, 1, 1, text.into(), Tint::Muted));
    }
}

fn redis_rows(
    out: &mut Vec<Row>,
    db: &DatabaseState,
    id: &str,
    catalog: &NosqlCatalog,
    filter: &str,
) {
    let Some(databases) = &catalog.redis else {
        return;
    };
    let default = db
        .source(id)
        .map(|source| source.database.trim().parse::<i64>().unwrap_or(0));
    for info in databases {
        let name = info.index.to_string();
        let node = Node::NosqlDb(id.to_string(), name.clone());
        let open = db.tree.expanded.contains(&node);
        let list = catalog.keys.get(&info.index);
        let mut detail = format!("{} keys", info.keys);
        if default == Some(info.index) {
            detail.push_str(" · default");
        }
        if list.is_some_and(|list| list.loading) {
            detail = "scanning…".into();
        }
        out.push(Row {
            node,
            depth: 1,
            label: format!("db{}", info.index),
            detail,
            icon: IconId::Database,
            tint: Tint::Folder,
            expanded: Some(open),
        });
        if !open {
            continue;
        }
        let Some(list) = list else {
            out.push(Row::message(id, 2, 2, "Scanning…".into(), Tint::Muted));
            continue;
        };
        if let Some(error) = &list.error {
            out.push(Row::message(id, 2, 2, error.clone(), Tint::Error));
        }
        if !list.pattern.is_empty() {
            out.push(Row::message(
                id,
                2,
                3,
                format!("Keys matching {}", list.pattern),
                Tint::Muted,
            ));
        }
        if list.keys.is_empty() && !list.loading && list.cursor == 0 && list.error.is_none() {
            out.push(Row::message(id, 2, 4, "No keys".into(), Tint::Muted));
        }
        if filter.is_empty() {
            key_tree(out, db, id, &name, &list.keys, &[], 2);
        } else {
            for key in &list.keys {
                let text = bytes_text(key);
                if text.to_lowercase().contains(filter) {
                    out.push(key_row(id, &name, key, text, 2));
                }
            }
        }
        if list.cursor != 0 {
            out.push(Row {
                node: Node::MoreKeys(id.to_string(), name.clone()),
                depth: 2,
                label: if list.loading {
                    "Scanning…".into()
                } else {
                    format!("Load more keys ({} shown)", list.keys.len())
                },
                detail: String::new(),
                icon: IconId::Plus,
                tint: Tint::Muted,
                expanded: None,
            });
        }
    }
}

fn key_row(id: &str, db: &str, key: &[u8], label: String, depth: usize) -> Row {
    Row {
        node: Node::Key(id.to_string(), db.to_string(), key.to_vec()),
        depth,
        label,
        detail: String::new(),
        icon: IconId::Key,
        tint: Tint::Key,
        expanded: None,
    }
}

/// Keys under `prefix`, grouped by `:` into folders (sorted keys in).
fn key_tree(
    out: &mut Vec<Row>,
    db: &DatabaseState,
    id: &str,
    name: &str,
    keys: &[Vec<u8>],
    prefix: &[u8],
    depth: usize,
) {
    // Keys starting with the prefix are one run of the sorted list.
    let start = keys.partition_point(|key| key.as_slice() < prefix);
    // Folders (their keys and the first one), then keys.
    let mut folders: BTreeMap<Vec<u8>, (usize, &Vec<u8>)> = BTreeMap::new();
    let mut leaves: Vec<&Vec<u8>> = Vec::new();
    for key in keys[start..]
        .iter()
        .take_while(|key| key.starts_with(prefix))
    {
        let rest = &key[prefix.len()..];
        match rest.iter().position(|byte| *byte == b':') {
            // A trailing `:` would only nest.
            Some(at) if at + 1 < rest.len() => {
                folders
                    .entry(key[..prefix.len() + at + 1].to_vec())
                    .or_insert((0, key))
                    .0 += 1;
            }
            _ => leaves.push(key),
        }
    }
    // A folder of one key: the key itself, among the others.
    folders.retain(|_, (count, key)| {
        if *count == 1 {
            leaves.push(key);
        }
        *count > 1
    });
    leaves.sort();
    for (folder, (count, _)) in folders {
        let node = Node::KeyFolder(id.to_string(), name.to_string(), folder.clone());
        let open = db.tree.expanded.contains(&node);
        let label = bytes_text(&folder[prefix.len()..folder.len() - 1]);
        out.push(Row {
            node,
            depth,
            label,
            detail: count.to_string(),
            icon: IconId::Folder,
            tint: Tint::Folder,
            expanded: Some(open),
        });
        if open {
            key_tree(out, db, id, name, keys, &folder, depth + 1);
        }
    }
    for key in leaves {
        let label = bytes_text(&key[prefix.len()..]);
        let label = if label.is_empty() {
            bytes_text(key)
        } else {
            label
        };
        out.push(key_row(id, name, key, label, depth));
    }
}

fn mongo_rows(
    out: &mut Vec<Row>,
    db: &DatabaseState,
    id: &str,
    catalog: &NosqlCatalog,
    filter: &str,
) {
    let Some(databases) = &catalog.mongo else {
        return;
    };
    let filtering = !filter.is_empty();
    for info in databases {
        let collections = catalog.collections.get(&info.name);
        let matches = |name: &str| !filtering || name.to_lowercase().contains(filter);
        if filtering
            && !matches(&info.name)
            && !collections
                .and_then(|list| list.as_ref().ok())
                .is_some_and(|list| list.iter().any(|c| matches(&c.name)))
        {
            continue;
        }
        let node = Node::NosqlDb(id.to_string(), info.name.clone());
        let open = db.tree.expanded.contains(&node) || (filtering && collections.is_some());
        let loading = catalog
            .loading
            .contains(&loading_key(&Tag::Collections(info.name.clone())));
        out.push(Row {
            node,
            depth: 1,
            label: info.name.clone(),
            detail: if loading {
                "reading…".into()
            } else {
                size_text(info.size)
            },
            icon: IconId::Database,
            tint: Tint::Folder,
            expanded: Some(open),
        });
        if !open {
            continue;
        }
        match collections {
            None => out.push(Row::message(id, 2, 2, "Loading…".into(), Tint::Muted)),
            Some(Err(error)) => out.push(Row::message(id, 2, 2, error.clone(), Tint::Error)),
            Some(Ok(list)) if list.is_empty() => {
                out.push(Row::message(id, 2, 2, "No collections".into(), Tint::Muted))
            }
            Some(Ok(list)) => {
                for collection in list
                    .iter()
                    .filter(|c| matches(&c.name) || matches(&info.name))
                {
                    let node = Node::Collection(
                        id.to_string(),
                        info.name.clone(),
                        collection.name.clone(),
                    );
                    let open = db.tree.expanded.contains(&node);
                    let (icon, tint, detail) = match collection.kind {
                        CollectionKind::Collection => (IconId::Table, Tint::Table, ""),
                        CollectionKind::View => (IconId::Eye, Tint::View, "view"),
                        CollectionKind::TimeSeries => (IconId::Clock, Tint::Table, "time series"),
                        CollectionKind::System => (IconId::Settings, Tint::Muted, "system"),
                    };
                    out.push(Row {
                        node,
                        depth: 2,
                        label: collection.name.clone(),
                        detail: detail.into(),
                        icon,
                        tint,
                        expanded: (collection.kind != CollectionKind::View).then_some(open),
                    });
                    if open && collection.kind != CollectionKind::View {
                        index_rows(out, id, &info.name, &collection.name, catalog);
                    }
                }
            }
        }
    }
}

fn index_rows(out: &mut Vec<Row>, id: &str, db: &str, collection: &str, catalog: &NosqlCatalog) {
    match catalog
        .indexes
        .get(&(db.to_string(), collection.to_string()))
    {
        None => out.push(Row::message(id, 3, 5, "Loading…".into(), Tint::Muted)),
        Some(Err(error)) => out.push(Row::message(id, 3, 5, error.clone(), Tint::Error)),
        Some(Ok(indexes)) => {
            for index in indexes {
                let mut detail = index.keys.clone();
                if index.unique {
                    detail.push_str(" · unique");
                }
                if index.sparse {
                    detail.push_str(" · sparse");
                }
                if let Some(seconds) = index.expire_after {
                    detail.push_str(&format!(" · expires after {seconds} s"));
                }
                out.push(Row {
                    node: Node::MongoIndex(
                        id.to_string(),
                        db.to_string(),
                        collection.to_string(),
                        index.name.clone(),
                    ),
                    depth: 3,
                    label: index.name.clone(),
                    detail,
                    icon: IconId::Index,
                    tint: Tint::Index,
                    expanded: None,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Explorer actions

/// What a NoSQL node of the explorer can ask for.
#[derive(Debug, Clone)]
pub(crate) enum NosqlAction {
    /// A key or a collection in a tab.
    Open(Node),
    /// The console of a database.
    Console(String, String),
    MoreKeys(String, String),
    /// Asks for the key pattern of a Redis database.
    Pattern(String, String),
    NewKey(String, String),
    Rename(String, String, Vec<u8>),
    NewCollection(String, String),
    /// Asks before deleting a key or dropping a collection or a database.
    AskDelete(Node),
    Export(Node),
    Import(Node),
}

fn push(ui: &mut egui::Ui, actions: &mut Vec<Action>, action: Action) {
    actions.push(action);
    ui.close();
}

/// Whether the data source can be changed.
fn writable(db: &DatabaseState, id: &str) -> bool {
    db.source(id).is_some_and(|source| !source.read_only)
}

/// The context menu of a NoSQL node (not the data source's own).
pub(super) fn context_menu(
    db: &DatabaseState,
    ui: &mut egui::Ui,
    node: &Node,
    actions: &mut Vec<Action>,
) {
    let id = node.source().to_string();
    let write = writable(db, &id);
    let redis = db
        .source(&id)
        .is_some_and(|s| s.driver == DriverKind::Redis);
    let nosql = |action| Action::Nosql(action);
    match node {
        Node::NosqlDb(_, name) => {
            if menu_item(ui, Some(IconId::Refresh), "Refresh", "F5", true).clicked() {
                push(ui, actions, Action::Refresh(node.clone()));
            }
            if menu_item(ui, Some(IconId::Terminal), "Open Console", "", true).clicked() {
                push(
                    ui,
                    actions,
                    nosql(NosqlAction::Console(id.clone(), name.clone())),
                );
            }
            menu_separator(ui);
            if redis {
                if menu_item(ui, Some(IconId::Filter), "Key Pattern…", "", true).clicked() {
                    push(
                        ui,
                        actions,
                        nosql(NosqlAction::Pattern(id.clone(), name.clone())),
                    );
                }
                if menu_item(ui, Some(IconId::Plus), "New Key…", "", write).clicked() {
                    push(
                        ui,
                        actions,
                        nosql(NosqlAction::NewKey(id.clone(), name.clone())),
                    );
                }
            } else if menu_item(ui, Some(IconId::Plus), "New Collection…", "", write).clicked() {
                push(
                    ui,
                    actions,
                    nosql(NosqlAction::NewCollection(id.clone(), name.clone())),
                );
            }
            menu_separator(ui);
            let (export, import) = if redis {
                ("Export Keys (JSON)…", "Import Keys (JSON)…")
            } else {
                ("", "Import JSON…")
            };
            if redis && menu_item(ui, Some(IconId::Export), export, "", true).clicked() {
                push(ui, actions, nosql(NosqlAction::Export(node.clone())));
            }
            if menu_item(ui, Some(IconId::Import), import, "", write).clicked() {
                push(ui, actions, nosql(NosqlAction::Import(node.clone())));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(name.clone()));
            }
            menu_separator(ui);
            let label = if redis {
                "Flush Database…"
            } else {
                "Drop Database…"
            };
            if menu_item(ui, Some(IconId::Trash), label, "", write).clicked() {
                push(ui, actions, nosql(NosqlAction::AskDelete(node.clone())));
            }
        }
        Node::KeyFolder(_, _, prefix) => {
            if menu_item(ui, Some(IconId::Refresh), "Refresh", "F5", true).clicked() {
                push(ui, actions, Action::Refresh(node.clone()));
            }
            if menu_item(ui, Some(IconId::Export), "Export Keys (JSON)…", "", true).clicked() {
                push(ui, actions, nosql(NosqlAction::Export(node.clone())));
            }
            if menu_item(ui, Some(IconId::Copy), "Copy Prefix", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(bytes_text(prefix)));
            }
        }
        Node::Key(_, name, key) => {
            if menu_item(ui, Some(IconId::Table), "Open", "F4", true).clicked() {
                push(ui, actions, nosql(NosqlAction::Open(node.clone())));
            }
            if menu_item(ui, Some(IconId::Edit), "Rename…", "", write).clicked() {
                push(
                    ui,
                    actions,
                    nosql(NosqlAction::Rename(id.clone(), name.clone(), key.clone())),
                );
            }
            if menu_item(ui, Some(IconId::Export), "Export (JSON)…", "", true).clicked() {
                push(ui, actions, nosql(NosqlAction::Export(node.clone())));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(bytes_text(key)));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Trash), "Delete…", "Delete", write).clicked() {
                push(ui, actions, nosql(NosqlAction::AskDelete(node.clone())));
            }
        }
        Node::MoreKeys(_, name) => {
            if menu_item(ui, Some(IconId::Plus), "Load More Keys", "", true).clicked() {
                push(
                    ui,
                    actions,
                    nosql(NosqlAction::MoreKeys(id.clone(), name.clone())),
                );
            }
        }
        Node::Collection(_, _, name) => {
            if menu_item(ui, Some(IconId::Table), "Open Data", "F4", true).clicked() {
                push(ui, actions, nosql(NosqlAction::Open(node.clone())));
            }
            if menu_item(ui, Some(IconId::Refresh), "Refresh", "F5", true).clicked() {
                push(ui, actions, Action::Refresh(node.clone()));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Export), "Export JSON…", "", true).clicked() {
                push(ui, actions, nosql(NosqlAction::Export(node.clone())));
            }
            if menu_item(ui, Some(IconId::Import), "Import JSON…", "", write).clicked() {
                push(ui, actions, nosql(NosqlAction::Import(node.clone())));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() {
                push(ui, actions, Action::Copy(name.clone()));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::Trash), "Drop…", "Delete", write).clicked() {
                push(ui, actions, nosql(NosqlAction::AskDelete(node.clone())));
            }
        }
        Node::MongoIndex(_, _, _, name)
            if menu_item(ui, Some(IconId::Copy), "Copy Name", "Ctrl+C", true).clicked() =>
        {
            push(ui, actions, Action::Copy(name.clone()));
        }
        _ => {}
    }
}

/// Activate (Enter, double-click) of a NoSQL node; `false` when it only
/// opens and closes.
pub(super) fn activate(app: &mut PhpIdeApp, node: &Node) -> bool {
    match node {
        Node::Key(..) | Node::Collection(..) => {
            apply(app, NosqlAction::Open(node.clone()));
            true
        }
        Node::MoreKeys(id, db) => {
            apply(app, NosqlAction::MoreKeys(id.clone(), db.clone()));
            true
        }
        _ => false,
    }
}

/// An explorer node opened: what it shows is read.
pub(super) fn expanded(db: &mut DatabaseState, node: &Node) {
    match node {
        Node::NosqlDb(id, name) => match db.source(id).map(|s| s.driver) {
            Some(DriverKind::Redis) => {
                if let Ok(index) = name.parse::<i64>() {
                    let loaded = db
                        .nosql_catalog(id)
                        .is_some_and(|catalog| catalog.keys.contains_key(&index));
                    if !loaded {
                        db.scan_keys(id, index, false);
                    }
                }
            }
            Some(_) => {
                let loaded = db
                    .nosql_catalog(id)
                    .is_some_and(|catalog| matches!(catalog.collections.get(name), Some(Ok(_))));
                if !loaded {
                    db.load_collections(id, name);
                }
            }
            None => {}
        },
        Node::Collection(id, name, collection) => {
            let loaded = db.nosql_catalog(id).is_some_and(|catalog| {
                matches!(
                    catalog.indexes.get(&(name.clone(), collection.clone())),
                    Some(Ok(_))
                )
            });
            if !loaded {
                db.load_indexes(id, name, collection);
            }
        }
        _ => {}
    }
}

pub(super) fn apply(app: &mut PhpIdeApp, action: NosqlAction) {
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    let db = &mut app.db;
    match action {
        NosqlAction::Open(node) => {
            let target = match &node {
                Node::Key(_, name, key) => name.parse::<i64>().ok().map(|db| Target::Key {
                    db,
                    key: key.clone(),
                }),
                Node::Collection(_, name, collection) => Some(Target::Collection {
                    db: name.clone(),
                    name: collection.clone(),
                }),
                _ => None,
            };
            if let Some(target) = target {
                app.diffs.active = None;
                app.db.open_nosql(node.source(), target, active_buffer);
            }
        }
        NosqlAction::Console(id, name) => {
            app.diffs.active = None;
            db.open_nosql_console(&id, Some(&name), active_buffer);
        }
        NosqlAction::MoreKeys(id, name) => {
            if let Ok(index) = name.parse::<i64>() {
                db.scan_keys(&id, index, true);
            }
        }
        NosqlAction::Pattern(id, name) => {
            let current = name
                .parse::<i64>()
                .ok()
                .and_then(|index| db.nosql_catalog(&id)?.keys.get(&index))
                .map(|list| list.pattern.clone())
                .unwrap_or_default();
            db.nosql_prompt = Some(Prompt::new(PromptKind::Pattern { id, db: name }, current));
        }
        NosqlAction::NewKey(id, name) => {
            db.nosql_prompt = Some(Prompt::new(
                PromptKind::NewKey { id, db: name },
                String::new(),
            ));
        }
        NosqlAction::Rename(id, name, key) => {
            let text = bytes_text(&key);
            db.nosql_prompt = Some(Prompt::new(PromptKind::Rename { id, db: name, key }, text));
        }
        NosqlAction::NewCollection(id, name) => {
            db.nosql_prompt = Some(Prompt::new(
                PromptKind::NewCollection { id, db: name },
                String::new(),
            ));
        }
        NosqlAction::AskDelete(node) => {
            if !writable(db, node.source()) {
                db.status = "The data source is read-only".into();
            } else if matches!(
                node,
                Node::Key(..) | Node::Collection(..) | Node::NosqlDb(..)
            ) {
                db.nosql_prompt = Some(Prompt::new(PromptKind::Delete(node), String::new()));
            }
        }
        NosqlAction::Export(node) => db.open_nosql_export(&node),
        NosqlAction::Import(node) => db.open_nosql_import(&node),
    }
}

// ---------------------------------------------------------------------------
// Prompts: key pattern, new key, rename, new collection, delete

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PromptKind {
    Pattern {
        id: String,
        db: String,
    },
    NewKey {
        id: String,
        db: String,
    },
    Rename {
        id: String,
        db: String,
        key: Vec<u8>,
    },
    NewCollection {
        id: String,
        db: String,
    },
    Delete(Node),
}

/// A small dialog of the explorer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Prompt {
    pub kind: PromptKind,
    pub text: String,
    /// New key: the type, and its first item.
    pub key_type: usize,
    pub field: String,
    pub value: String,
    pub error: Option<String>,
}

impl Prompt {
    pub fn new(kind: PromptKind, text: String) -> Self {
        Prompt {
            kind,
            text,
            key_type: 0,
            field: String::new(),
            value: String::new(),
            error: None,
        }
    }
}

pub(crate) const KEY_TYPES: [&str; 6] = ["string", "hash", "list", "set", "zset", "stream"];

/// The first value of a new key, from the prompt.
fn first_edit(prompt: &Prompt) -> Result<Edit, String> {
    let value = text_bytes(&prompt.value);
    let field = text_bytes(&prompt.field);
    Ok(match prompt.key_type {
        0 => Edit::SetString(value),
        1 => {
            if field.is_empty() {
                return Err("Enter the first field".into());
            }
            Edit::HashSet { field, value }
        }
        2 => Edit::ListPush { value, head: false },
        3 => Edit::SetAdd(value),
        4 => {
            let score = prompt
                .field
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|score| score.is_finite())
                .ok_or("The score must be a number")?;
            Edit::ZAdd {
                member: value,
                score,
            }
        }
        _ => {
            if field.is_empty() {
                return Err("Enter the entry's first field".into());
            }
            Edit::StreamAdd(vec![(field, value)])
        }
    })
}

/// Shows the explorer's NoSQL dialog, if one is open.
pub(crate) fn show_prompt(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut prompt) = app.db.nosql_prompt.take() else {
        return;
    };
    let p = crate::design::current(ctx).palette;
    let (title, action, danger) = match &prompt.kind {
        PromptKind::Pattern { db, .. } => (format!("Keys of db{db}"), "Show Keys", false),
        PromptKind::NewKey { db, .. } => (format!("New key in db{db}"), "Create", false),
        PromptKind::Rename { key, .. } => (format!("Rename {}", bytes_text(key)), "Rename", false),
        PromptKind::NewCollection { db, .. } => {
            (format!("New collection in {db}"), "Create", false)
        }
        PromptKind::Delete(node) => match node {
            Node::Key(_, _, key) => (format!("Delete key {}?", bytes_text(key)), "Delete", true),
            Node::Collection(_, _, name) => (format!("Drop collection {name}?"), "Drop", true),
            Node::NosqlDb(id, name) if is_redis(&app.db, id) => {
                (format!("Flush db{name}?"), "Flush", true)
            }
            Node::NosqlDb(_, name) => (format!("Drop database {name}?"), "Drop", true),
            _ => (String::new(), "", true),
        },
    };
    let mut close = false;
    let mut submit = false;
    let mut entered = false;
    let response = Dialog::new("db-nosql-prompt", title).width(460.0).show(
        ctx,
        |ui| {
            match &prompt.kind {
                PromptKind::Pattern { .. } => {
                    ui.label("SCAN reads the keys matching a glob pattern: * any text, ? one character, [ab] one of.");
                    ui.add_space(space::S3);
                    let response = TextInput::new(&mut prompt.text)
                        .hint("user:* (empty: every key)")
                        .label("Pattern")
                        .id_salt("db-nosql-pattern")
                        .width(ui.available_width())
                        .show(ui);
                    entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
                PromptKind::NewKey { .. } => {
                    TextInput::new(&mut prompt.text)
                        .hint("Key name")
                        .label("Key")
                        .id_salt("db-nosql-key-name")
                        .width(ui.available_width())
                        .show(ui);
                    ui.add_space(space::S2);
                    Select::new("db-nosql-key-type", &mut prompt.key_type, &KEY_TYPES)
                        .width(160.0)
                        .show(ui);
                    ui.add_space(space::S2);
                    let field_hint = match prompt.key_type {
                        1 => Some("Field"),
                        4 => Some("Score"),
                        5 => Some("Entry field"),
                        _ => None,
                    };
                    if let Some(hint) = field_hint {
                        TextInput::new(&mut prompt.field)
                            .hint(hint)
                            .label(hint)
                            .id_salt("db-nosql-key-field")
                            .width(ui.available_width())
                            .show(ui);
                        ui.add_space(space::S2);
                    }
                    let value_hint = match prompt.key_type {
                        3 | 4 => "Member",
                        _ => "Value",
                    };
                    TextInput::new(&mut prompt.value)
                        .hint(value_hint)
                        .label(value_hint)
                        .id_salt("db-nosql-key-value")
                        .width(ui.available_width())
                        .show(ui);
                }
                PromptKind::Rename { .. } => {
                    TextInput::new(&mut prompt.text)
                        .hint("New name")
                        .label("New name")
                        .id_salt("db-nosql-rename")
                        .width(ui.available_width())
                        .show(ui);
                }
                PromptKind::NewCollection { .. } => {
                    TextInput::new(&mut prompt.text)
                        .hint("Collection name")
                        .label("Collection")
                        .id_salt("db-nosql-collection")
                        .width(ui.available_width())
                        .show(ui);
                }
                PromptKind::Delete(node) => {
                    let text = match node {
                        Node::NosqlDb(..) => "Every key or collection in it is deleted. This cannot be undone.",
                        _ => "This cannot be undone.",
                    };
                    crate::design::components::confirm_body(
                        ui,
                        crate::design::components::ConfirmKind::Danger,
                        Some(IconId::Trash),
                        |ui| {
                            ui.add(egui::Label::new(text).wrap());
                        },
                    );
                }
            }
            if let Some(error) = &prompt.error {
                ui.add_space(space::S2);
                ui.label(
                    egui::RichText::new(error)
                        .size(typography::SMALL)
                        .color(p.error),
                );
            }
        },
        |ui| {
            let kind = if danger {
                ButtonKind::Danger
            } else {
                ButtonKind::Primary
            };
            if Button::new(action).kind(kind).show(ui).clicked() {
                submit = true;
            }
            if Button::new("Cancel").show(ui).clicked() {
                close = true;
            }
        },
    );
    if response.dismissed {
        close = true;
    }
    if submit || entered {
        match run_prompt(app, &prompt) {
            Ok(()) => close = true,
            Err(error) => prompt.error = Some(error),
        }
    }
    if !close {
        app.db.nosql_prompt = Some(prompt);
    }
}

fn is_redis(db: &DatabaseState, id: &str) -> bool {
    db.source(id)
        .is_some_and(|source| source.driver == DriverKind::Redis)
}

fn run_prompt(app: &mut PhpIdeApp, prompt: &Prompt) -> Result<(), String> {
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    let db = &mut app.db;
    let source = match &prompt.kind {
        PromptKind::Pattern { .. } => None,
        PromptKind::NewKey { id, .. }
        | PromptKind::Rename { id, .. }
        | PromptKind::NewCollection { id, .. } => Some(id.as_str()),
        PromptKind::Delete(node) => Some(node.source()),
    };
    if source.is_some_and(|id| !writable(db, id)) {
        return Err("The data source is read-only".into());
    }
    let index = |name: &str| {
        name.parse::<i64>()
            .map_err(|_| format!("db{name} is not a number"))
    };
    match &prompt.kind {
        PromptKind::Pattern { id, db: name } => {
            db.set_key_pattern(id, index(name)?, &prompt.text);
            db.tree
                .expanded
                .insert(Node::NosqlDb(id.clone(), name.clone()));
        }
        PromptKind::NewKey { id, db: name } => {
            let key = text_bytes(prompt.text.trim());
            if key.is_empty() {
                return Err("Enter the key's name".into());
            }
            let edit = first_edit(prompt)?;
            let number = index(name)?;
            // The tab creates it on its connection, then reads it.
            db.create_key(id, number, key, edit, active_buffer);
        }
        PromptKind::Rename { id, db: name, key } => {
            let new = text_bytes(prompt.text.trim());
            if new.is_empty() {
                return Err("Enter the new name".into());
            }
            if &new == key {
                return Ok(());
            }
            let number = index(name)?;
            let (old, renamed) = (key.clone(), new.clone());
            let job: Job = Box::new(move |session| {
                session
                    .redis()?
                    .rename(number, &old, &renamed)
                    .map(|()| Answer::Done)
                    .map_err(|e| error_text(&e))
            });
            let target = Target::Key {
                db: number,
                key: key.clone(),
            };
            match db.tabs.nosql_tab_mut(id, &target) {
                // The tab follows the key.
                Some(tab) => tab.send(TabTag::Renamed(new), job),
                None => db.nosql_job(
                    id,
                    Tag::Changed(
                        format!("Renamed to {}", prompt.text.trim()),
                        Refresh::Keys(number),
                    ),
                    job,
                ),
            }
        }
        PromptKind::NewCollection { id, db: name } => {
            let collection = prompt.text.trim().to_string();
            if collection.is_empty() {
                return Err("Enter the collection's name".into());
            }
            let (database, message) = (name.clone(), format!("Created {collection}"));
            let command = serde_json::json!({ "create": collection }).to_string();
            db.nosql_job(
                id,
                Tag::Changed(message, Refresh::Collections(name.clone())),
                Box::new(move |session| run_command(session, &database, &command)),
            );
            db.tree
                .expanded
                .insert(Node::NosqlDb(id.clone(), name.clone()));
        }
        PromptKind::Delete(node) => delete(db, node)?,
    }
    Ok(())
}

/// A MongoDB command whose reply is only checked.
fn run_command(session: &mut Session, db: &str, command: &str) -> Result<Answer, String> {
    let reply = session
        .mongo()?
        .command(db, command, false)
        .map_err(|e| error_text(&e))?;
    match reply.strip_prefix("error: ") {
        Some(error) => Err(error.to_string()),
        None => Ok(Answer::Done),
    }
}

fn delete(db: &mut DatabaseState, node: &Node) -> Result<(), String> {
    let id = node.source().to_string();
    match node {
        Node::Key(_, name, key) => {
            let number = name.parse::<i64>().map_err(|_| "not a Redis database")?;
            let deleted = key.clone();
            let job: Job = Box::new(move |session| {
                session
                    .redis()?
                    .delete(number, &deleted)
                    .map(|_| Answer::Done)
                    .map_err(|e| error_text(&e))
            });
            let target = Target::Key {
                db: number,
                key: key.clone(),
            };
            match db.tabs.nosql_tab_mut(&id, &target) {
                // The tab closes once the key is gone.
                Some(tab) => tab.send(TabTag::Deleted, job),
                None => db.nosql_job(
                    &id,
                    Tag::Changed(
                        format!("Deleted {}", bytes_text(key)),
                        Refresh::Keys(number),
                    ),
                    job,
                ),
            }
        }
        Node::Collection(_, name, collection) => {
            let (database, message) = (name.clone(), format!("Dropped {collection}"));
            let command = serde_json::json!({ "drop": collection }).to_string();
            db.nosql_job(
                &id,
                Tag::Changed(message, Refresh::Collections(name.clone())),
                Box::new(move |session| run_command(session, &database, &command)),
            );
            db.tabs.close_nosql(
                &id,
                &Target::Collection {
                    db: name.clone(),
                    name: collection.clone(),
                },
            );
        }
        Node::NosqlDb(_, name) if is_redis(db, &id) => {
            let number = name.parse::<i64>().map_err(|_| "not a Redis database")?;
            db.nosql_job(
                &id,
                Tag::Changed(format!("Flushed db{name}"), Refresh::Keys(number)),
                Box::new(move |session| {
                    session
                        .redis()?
                        .command(number, "FLUSHDB", false)
                        .map_err(|e| error_text(&e))
                        .and_then(|(reply, _)| match reply.strip_prefix("(error) ") {
                            Some(error) => Err(error.to_string()),
                            None => Ok(Answer::Done),
                        })
                }),
            );
        }
        Node::NosqlDb(_, name) => {
            let database = name.clone();
            db.nosql_job(
                &id,
                Tag::Changed(format!("Dropped {name}"), Refresh::Databases),
                Box::new(move |session| run_command(session, &database, "{\"dropDatabase\": 1}")),
            );
            db.tree.expanded.remove(node);
        }
        _ => {}
    }
    Ok(())
}

/// How long a job may wait before the window looks again.
pub(crate) const POLL: Duration = Duration::from_millis(50);
