//! Redis keys and consoles, MongoDB collections and consoles, in editor
//! tabs (Phase 22). Each tab works on a connection of its own (D9).
//!
//! - A Redis key shows its type, size and TTL; a string is edited as text,
//!   the other types in a grid a page at a time (hashes, lists, sets,
//!   sorted sets, streams) with an editor for the selected item and one for
//!   a new item. Bytes that are not UTF-8 show as `\xNN`, and are written
//!   back the same way.
//! - The Redis console answers as redis-cli does, with the commands' syntax
//!   as completion and a history; a read-only data source runs only the
//!   commands that read.
//! - A MongoDB collection runs `find` (filter, projection, sort) or a
//!   pipeline, in pages, as a grid or a tree; explains either; inserts,
//!   edits (as JSON, keeping the number types) and deletes documents.

use std::borrow::Cow;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use phpide_db::datasource::DataSource;
use phpide_db::nosql::mongo::{
    self,
    bson::{Bson, Document},
    ExplainOf, FindQuery,
};
use phpide_db::nosql::redis::{self as rds, Cursor, Edit, KeyType};
use phpide_db::nosql::{bytes_text, text_bytes};
use phpide_db::DriverKind;
use phpide_icons::IconId;

use super::nosql::{error_text, Answer, Job, Prompt, PromptKind, Refresh, Worker, POLL};
use super::DatabaseState;
use super::SharedSecrets;
use crate::design::components::{
    Button, ButtonKind, CellKind, Checkbox, DataGrid, DataGridState, EmptyState, GridCell,
    GridSource, IconButton, Select, Spinner, TextInput,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

/// Items of a Redis value read per page.
const VALUE_PAGE: usize = 200;
const DOC_PAGES: [usize; 4] = [50, 100, 500, 1000];
const DOC_PAGE_LABELS: [&str; 4] = [
    "50 documents",
    "100 documents",
    "500 documents",
    "1000 documents",
];
/// Console answers kept.
const TRANSCRIPT: usize = 500;

/// What a tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Key {
        db: i64,
        key: Vec<u8>,
    },
    Collection {
        db: String,
        name: String,
    },
    /// A Redis database (its number) or a MongoDB database.
    Console {
        db: String,
    },
}

impl Target {
    pub fn database(&self) -> String {
        match self {
            Target::Key { db, .. } => db.to_string(),
            Target::Collection { db, .. } | Target::Console { db } => db.clone(),
        }
    }

    pub fn label(&self, driver: DriverKind) -> String {
        match self {
            Target::Key { key, .. } => bytes_text(key),
            Target::Collection { name, .. } => name.clone(),
            Target::Console { db } if driver == DriverKind::Redis => format!("console db{db}"),
            Target::Console { db } => format!("console {db}"),
        }
    }

    pub fn icon(&self) -> IconId {
        match self {
            Target::Key { .. } => IconId::Key,
            Target::Collection { .. } => IconId::Table,
            Target::Console { .. } => IconId::Terminal,
        }
    }
}

/// What a tab's job was for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TabTag {
    /// A key's type, size, TTL and first page.
    Load,
    /// The next page of a key's value.
    More,
    /// The whole of a string value read only in part.
    Whole,
    /// A change: what to say; the key or the documents are read again.
    Changed(String),
    /// A new key was created.
    Created,
    Renamed(Vec<u8>),
    Deleted,
    Console(String),
    Find(Instant),
    Count,
    Explain,
    Inserted,
}

/// What a tab asks of the window after an answer.
pub(crate) enum Effect {
    Refresh(Refresh),
    Retitle(String),
    Close,
}

pub(crate) struct NosqlTab {
    pub target: Target,
    pub driver: DriverKind,
    pub read_only: bool,
    source: DataSource,
    root: PathBuf,
    secrets: SharedSecrets,
    worker: Option<Worker<TabTag>>,
    /// Jobs in flight.
    pub pending: usize,
    /// A message above the view: (is an error, text).
    pub notice: Option<(bool, String)>,
    pub view: View,
}

pub(crate) enum View {
    Key(Box<KeyView>),
    Console(Box<ConsoleView>),
    Collection(Box<CollectionView>),
}

pub(crate) struct KeyView {
    pub db: i64,
    pub key: Vec<u8>,
    pub info: Option<rds::KeyInfo>,
    /// The key does not exist (anymore).
    pub gone: bool,
    pub rows: Vec<Vec<Vec<u8>>>,
    pub next: Cursor,
    pub truncated: bool,
    pub grid: DataGridState,
    /// A string's value as edited, and as read.
    pub text: String,
    original: String,
    /// The item edited below the grid, and its fields.
    pub selected: Option<usize>,
    pub fields: [String; 2],
    /// A new item: its fields, and (lists) whether it goes at the head.
    pub add: [String; 2],
    pub head: bool,
    /// Seconds, as typed.
    pub ttl: String,
    /// Why the item editors could not save.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConsoleEntry {
    pub prompt: String,
    pub input: String,
    pub output: String,
    pub error: bool,
    /// Its output comes as the server sends it (a Redis stream, L-13).
    pub stream: bool,
}

/// A Redis stream read on a thread of its own: what came, and the switch
/// that ends it (also when the console goes).
pub(crate) struct Live {
    lines: std::sync::mpsc::Receiver<Result<String, String>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Live {
    fn start(mut listener: phpide_db::nosql::redis_listen::Listener) -> Live {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (sender, lines) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let _ = std::thread::Builder::new()
            .name("redis-stream".into())
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    match listener.receive() {
                        Ok(Some(text)) => {
                            if sender.send(Ok(text)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            let _ = sender.send(Err(error_text(&error)));
                            break;
                        }
                    }
                }
            });
        Live { lines, stop }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The most of a stream's output kept on screen (the oldest lines go).
const STREAM_KEPT: usize = 1024 * 1024;

pub(crate) struct ConsoleView {
    /// Redis: the database number selected; MongoDB: the database.
    pub db: String,
    pub input: String,
    pub entries: Vec<ConsoleEntry>,
    history: Vec<String>,
    history_at: Option<usize>,
    focus: bool,
    /// The stream running, if any.
    pub live: Option<Live>,
}

/// A document edited as JSON (`original`: `None` for a new one).
pub(crate) struct DocEditor {
    pub original: Option<Document>,
    pub text: String,
    pub error: Option<String>,
}

impl DocEditor {
    /// The editor of a document of the collection.
    pub fn edit(document: &Document) -> Self {
        DocEditor {
            original: Some(document.clone()),
            text: mongo::doc_text(document),
            error: None,
        }
    }

    /// The editor of a new document.
    fn insert(text: String) -> Self {
        DocEditor {
            original: None,
            text,
            error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Find(FindQuery),
    Aggregate(Vec<Document>),
}

pub(crate) struct CollectionView {
    pub db: String,
    pub name: String,
    pub aggregate: bool,
    pub query: FindQuery,
    pub pipeline: String,
    shown: Option<Shown>,
    pub docs: Vec<Document>,
    pub more: bool,
    pub columns: Vec<String>,
    cells: Vec<Vec<(String, CellKind)>>,
    pub grid: DataGridState,
    pub tree: bool,
    /// The document Edit, Clone and Delete act on.
    pub selected: Option<usize>,
    pub count: Option<Result<u64, String>>,
    pub plan: Option<mongo::Explain>,
    pub elapsed: Option<Duration>,
    pub editor: Option<DocEditor>,
    pub confirm_delete: Option<usize>,
    /// A query that could not be read: why.
    pub problem: Option<String>,
}

impl NosqlTab {
    pub fn new(source: DataSource, root: PathBuf, secrets: SharedSecrets, target: Target) -> Self {
        let view = match &target {
            Target::Key { db, key } => View::Key(Box::new(KeyView {
                db: *db,
                key: key.clone(),
                info: None,
                gone: false,
                rows: Vec::new(),
                next: Cursor::Done,
                truncated: false,
                grid: DataGridState::new(),
                text: String::new(),
                original: String::new(),
                selected: None,
                fields: Default::default(),
                add: Default::default(),
                head: false,
                ttl: String::new(),
                problem: None,
            })),
            Target::Console { db } => View::Console(Box::new(ConsoleView {
                db: db.clone(),
                input: String::new(),
                entries: Vec::new(),
                history: Vec::new(),
                history_at: None,
                focus: true,
                live: None,
            })),
            Target::Collection { db, name } => View::Collection(Box::new(CollectionView {
                db: db.clone(),
                name: name.clone(),
                aggregate: false,
                query: FindQuery::default(),
                pipeline: "[\n  {\"$match\": {}}\n]".into(),
                shown: None,
                docs: Vec::new(),
                more: false,
                columns: Vec::new(),
                cells: Vec::new(),
                grid: DataGridState::new(),
                tree: false,
                selected: None,
                count: None,
                plan: None,
                elapsed: None,
                editor: None,
                confirm_delete: None,
                problem: None,
            })),
        };
        NosqlTab {
            target,
            driver: source.driver,
            read_only: source.read_only,
            source,
            root,
            secrets,
            worker: None,
            pending: 0,
            notice: None,
            view,
        }
    }

    pub fn source_name(&self) -> &str {
        &self.source.name
    }

    /// Sends a job on the tab's connection, opening it first.
    pub fn send(&mut self, tag: TabTag, job: Job) {
        if self.worker.is_none() {
            self.worker = Some(Worker::start(
                self.source.clone(),
                self.root.clone(),
                self.secrets.clone(),
            ));
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.send(tag, job))
        {
            self.pending += 1;
        } else {
            self.worker = None;
            self.notice = Some((
                true,
                "The connection was closed; reload to connect again".into(),
            ));
        }
    }

    /// The first reading of a new tab.
    pub fn start(&mut self) {
        let mut jobs = Vec::new();
        match &mut self.view {
            View::Key(view) => jobs.push((TabTag::Load, key_load(view.db, view.key.clone()))),
            View::Collection(view) => {
                if let Some(job) = run_query(view, self.read_only) {
                    jobs.push(job);
                }
            }
            View::Console(_) => {}
        }
        for (tag, job) in jobs {
            self.send(tag, job);
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            worker.shutdown();
        }
        self.pending = 0;
    }

    /// The data source changed: the next job connects with its settings.
    pub fn reset(&mut self, source: DataSource) {
        self.read_only = source.read_only;
        self.source = source;
        self.shutdown();
    }

    /// Reads the answers of the tab's connection.
    /// Whether a console stream is running (the window keeps polling).
    pub fn live(&self) -> bool {
        matches!(&self.view, View::Console(view) if view.live.is_some())
    }

    pub fn poll(&mut self) -> Vec<Effect> {
        if let View::Console(view) = &mut self.view {
            poll_stream(view);
        }
        let events: Vec<_> = match &self.worker {
            Some(worker) => worker.events.try_iter().collect(),
            None => return Vec::new(),
        };
        let mut effects = Vec::new();
        for event in events {
            match event {
                super::nosql::Event::Connected(Ok(_)) => {}
                super::nosql::Event::Connected(Err(error)) => {
                    self.worker = None;
                    self.pending = 0;
                    self.notice = Some((true, error));
                }
                super::nosql::Event::Done(tag, result) => {
                    self.pending = self.pending.saturating_sub(1);
                    self.answer(tag, result, &mut effects);
                }
            }
        }
        effects
    }

    fn answer(&mut self, tag: TabTag, result: Result<Answer, String>, effects: &mut Vec<Effect>) {
        let read_only = self.read_only;
        let mut jobs: Vec<(TabTag, Job)> = Vec::new();
        match &mut self.view {
            View::Key(view) => match (tag, result) {
                (TabTag::Load, Ok(Answer::Key(Some((info, page))))) => {
                    view.gone = false;
                    view.ttl = info
                        .ttl_ms
                        .map(|ms| ((ms + 999) / 1000).to_string())
                        .unwrap_or_default();
                    view.grid.sync(info.ty.columns().len());
                    if info.ty == KeyType::String {
                        view.text = page
                            .rows
                            .first()
                            .and_then(|row| row.first())
                            .map(|value| bytes_text(value))
                            .unwrap_or_default();
                        view.original = view.text.clone();
                    }
                    view.rows = page.rows;
                    view.next = page.next;
                    view.truncated = page.truncated;
                    view.info = Some(info);
                    if view.selected.is_some_and(|row| row >= view.rows.len()) {
                        view.selected = None;
                    }
                    if let Some(row) = view.selected {
                        fill_fields(view, row);
                    }
                }
                (TabTag::Load, Ok(Answer::Key(None))) => {
                    view.gone = true;
                    view.info = None;
                    view.rows.clear();
                    view.selected = None;
                    self.notice = Some((
                        true,
                        "The key does not exist (it may have expired or been deleted)".into(),
                    ));
                }
                (TabTag::More, Ok(Answer::Page(page))) => {
                    view.rows.extend(page.rows);
                    view.next = page.next;
                }
                (TabTag::Whole, Ok(Answer::Page(page))) => {
                    let edited = view.text != view.original;
                    view.text = page
                        .rows
                        .first()
                        .and_then(|row| row.first())
                        .map(|value| bytes_text(value))
                        .unwrap_or_default();
                    view.original = view.text.clone();
                    if let Some(info) = &mut view.info {
                        info.length = page
                            .rows
                            .first()
                            .and_then(|row| row.first())
                            .map_or(0, |value| value.len() as u64);
                    }
                    view.rows = page.rows;
                    view.truncated = false;
                    if edited {
                        self.notice = Some((false, "The whole value was read".into()));
                    }
                }
                (TabTag::Changed(message), Ok(_)) => {
                    self.notice = Some((false, message));
                    jobs.push((TabTag::Load, key_load(view.db, view.key.clone())));
                }
                (TabTag::Created, Ok(_)) => {
                    effects.push(Effect::Refresh(Refresh::Keys(view.db)));
                    jobs.push((TabTag::Load, key_load(view.db, view.key.clone())));
                }
                (TabTag::Renamed(new), Ok(_)) => {
                    view.key = new.clone();
                    self.target = Target::Key {
                        db: view.db,
                        key: new.clone(),
                    };
                    self.notice = Some((false, format!("Renamed to {}", bytes_text(&new))));
                    effects.push(Effect::Retitle(bytes_text(&new)));
                    effects.push(Effect::Refresh(Refresh::Keys(view.db)));
                    jobs.push((TabTag::Load, key_load(view.db, new)));
                }
                (TabTag::Deleted, Ok(_)) => {
                    effects.push(Effect::Refresh(Refresh::Keys(view.db)));
                    effects.push(Effect::Close);
                }
                (TabTag::Created, Err(error)) => {
                    self.notice = Some((true, error));
                    view.gone = true;
                }
                (_, Err(error)) => self.notice = Some((true, error)),
                _ => {}
            },
            View::Console(view) => {
                if let TabTag::Console(line) = tag {
                    let prompt = prompt_of(self.driver, &view.db);
                    if let Ok(Answer::Listener(listener)) = result {
                        // One stream at a time: the one before ends.
                        stop_stream(view, "(stopped: another stream started)");
                        view.entries.push(ConsoleEntry {
                            prompt,
                            input: line,
                            output: String::new(),
                            error: false,
                            stream: true,
                        });
                        view.live = Some(Live::start(listener));
                        return;
                    }
                    let (output, error) = match result {
                        Ok(Answer::Reply(text, db)) => {
                            if self.driver == DriverKind::Redis {
                                view.db = db.to_string();
                            }
                            let error = text.starts_with("(error)") || text.starts_with("error:");
                            (text, error)
                        }
                        Ok(Answer::Shell(text, db)) => {
                            view.db = db;
                            let error = text
                                .lines()
                                .last()
                                .is_some_and(|line| line.starts_with("error: "));
                            (text, error)
                        }
                        Ok(_) => (String::new(), false),
                        Err(error) => (error, true),
                    };
                    view.entries.push(ConsoleEntry {
                        prompt,
                        input: line,
                        output,
                        error,
                        stream: false,
                    });
                    if view.entries.len() > TRANSCRIPT {
                        view.entries.remove(0);
                    }
                }
            }
            View::Collection(view) => match (tag, result) {
                (TabTag::Find(started), Ok(Answer::Docs(page))) => {
                    view.elapsed = Some(started.elapsed());
                    view.columns = mongo::columns(&page.docs);
                    view.cells = cells(&page.docs, &view.columns);
                    view.grid.sync(view.columns.len());
                    view.docs = page.docs;
                    view.more = page.more;
                    view.selected = None;
                    view.problem = None;
                }
                (TabTag::Find(started), Err(error)) => {
                    view.elapsed = Some(started.elapsed());
                    view.problem = Some(error);
                }
                (TabTag::Count, Ok(Answer::Count(total))) => view.count = Some(Ok(total)),
                (TabTag::Count, Err(error)) => view.count = Some(Err(error)),
                (TabTag::Explain, Ok(Answer::Plan(plan))) => view.plan = Some(plan),
                (TabTag::Changed(message), Ok(_)) => {
                    self.notice = Some((false, message));
                    view.editor = None;
                    if let Some(job) = rerun(view, read_only) {
                        jobs.push(job);
                    }
                }
                (TabTag::Inserted, Ok(Answer::Inserted(id))) => {
                    self.notice = Some((false, format!("Inserted _id {}", mongo::value_text(&id))));
                    view.editor = None;
                    effects.push(Effect::Refresh(Refresh::Collections(view.db.clone())));
                    if let Some(job) = rerun(view, read_only) {
                        jobs.push(job);
                    }
                }
                (TabTag::Changed(_) | TabTag::Inserted, Err(error)) => match &mut view.editor {
                    Some(editor) => editor.error = Some(error),
                    None => self.notice = Some((true, error)),
                },
                (_, Err(error)) => self.notice = Some((true, error)),
                _ => {}
            },
        }
        for (tag, job) in jobs {
            self.send(tag, job);
        }
    }
}

/// What a running stream sent since the last frame, onto its entry.
fn poll_stream(view: &mut ConsoleView) {
    let Some(live) = &view.live else {
        return;
    };
    let mut ended = None;
    let mut came = Vec::new();
    loop {
        match live.lines.try_recv() {
            Ok(Ok(text)) => came.push(text),
            Ok(Err(error)) => {
                ended = Some(error);
                break;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                ended = Some("(the stream ended)".into());
                break;
            }
        }
    }
    if let Some(entry) = view.entries.iter_mut().rev().find(|entry| entry.stream) {
        for text in came {
            if !entry.output.is_empty() {
                entry.output.push('\n');
            }
            entry.output.push_str(&text);
        }
        if entry.output.len() > STREAM_KEPT {
            let mut cut = entry.output.len() - STREAM_KEPT;
            while !entry.output.is_char_boundary(cut) {
                cut += 1;
            }
            let cut = entry.output[cut..]
                .find('\n')
                .map_or(cut, |line| cut + line + 1);
            entry.output.drain(..cut);
        }
    }
    if let Some(error) = ended {
        stop_stream(view, &error);
    }
}

/// Ends the running stream, if any, with a last line on its entry.
fn stop_stream(view: &mut ConsoleView, last: &str) {
    if view.live.take().is_none() {
        return;
    }
    if let Some(entry) = view.entries.iter_mut().rev().find(|entry| entry.stream) {
        entry.stream = false;
        if !entry.output.is_empty() {
            entry.output.push('\n');
        }
        entry.output.push_str(last);
        entry.error = last.starts_with("(error)") || !last.starts_with('(');
    }
}

// ---------------------------------------------------------------------------
// Jobs

fn key_load(db: i64, key: Vec<u8>) -> Job {
    Box::new(move |session| {
        let redis = session.redis()?;
        let Some(info) = redis.key_info(db, &key).map_err(|e| error_text(&e))? else {
            return Ok(Answer::Key(None));
        };
        let page = match info.ty {
            KeyType::Other(_) => rds::ValuePage {
                rows: Vec::new(),
                next: Cursor::Done,
                truncated: false,
            },
            _ => redis
                .read(db, &key, &info.ty, &Cursor::Start, VALUE_PAGE)
                .map_err(|e| error_text(&e))?,
        };
        Ok(Answer::Key(Some((info, page))))
    })
}

/// The whole of a string value (L-12).
fn string_whole(db: i64, key: Vec<u8>) -> Job {
    Box::new(move |session| {
        let value = session
            .redis()?
            .read_string(db, &key)
            .map_err(|e| error_text(&e))?
            .ok_or_else(|| {
                "The key does not exist (it may have expired or been deleted)".to_string()
            })?;
        Ok(Answer::Page(rds::ValuePage {
            rows: vec![vec![value]],
            next: Cursor::Done,
            truncated: false,
        }))
    })
}

/// Applies `edits` in order (a renamed field: the new one, then the old one
/// removed).
fn key_edits(db: i64, key: Vec<u8>, edits: Vec<Edit>) -> Job {
    Box::new(move |session| {
        let redis = session.redis()?;
        for edit in &edits {
            redis.edit(db, &key, edit).map_err(|e| error_text(&e))?;
        }
        Ok(Answer::Done)
    })
}

/// The job of the collection's query as typed (Run).
fn run_query(view: &mut CollectionView, read_only: bool) -> Option<(TabTag, Job)> {
    view.problem = None;
    view.count = None;
    let shown = if view.aggregate {
        match mongo::parse_pipeline(&view.pipeline) {
            Ok(stages) => Shown::Aggregate(stages),
            Err(error) => {
                view.problem = Some(format!("Pipeline: {error}"));
                return None;
            }
        }
    } else {
        for (what, text) in [
            ("Filter", &view.query.filter),
            ("Projection", &view.query.projection),
            ("Sort", &view.query.sort),
        ] {
            if let Err(error) = mongo::parse_doc(text) {
                view.problem = Some(format!("{what}: {error}"));
                return None;
            }
        }
        Shown::Find(view.query.clone())
    };
    view.shown = Some(shown);
    rerun(view, read_only)
}

/// The job of the query the page shows (after a change, or another page).
fn rerun(view: &CollectionView, read_only: bool) -> Option<(TabTag, Job)> {
    let shown = view.shown.clone()?;
    let (db, name) = (view.db.clone(), view.name.clone());
    let limit = view.query.limit;
    let job: Job = Box::new(move |session| {
        let mongo = session.mongo()?;
        match &shown {
            Shown::Find(query) => mongo.find(&db, &name, query),
            Shown::Aggregate(stages) => mongo.aggregate(&db, &name, stages, limit, read_only),
        }
        .map(Answer::Docs)
        .map_err(|e| error_text(&e))
    });
    Some((TabTag::Find(Instant::now()), job))
}

fn cells(docs: &[Document], columns: &[String]) -> Vec<Vec<(String, CellKind)>> {
    docs.iter()
        .map(|document| {
            columns
                .iter()
                .map(|column| match document.get(column) {
                    None => (String::new(), CellKind::Text),
                    Some(Bson::Null) => ("null".into(), CellKind::Null),
                    Some(
                        value @ (Bson::Int32(_)
                        | Bson::Int64(_)
                        | Bson::Double(_)
                        | Bson::Decimal128(_)),
                    ) => (mongo::value_text(value), CellKind::Number),
                    Some(value) => (mongo::value_text(value), CellKind::Text),
                })
                .collect()
        })
        .collect()
}

fn prompt_of(driver: DriverKind, db: &str) -> String {
    if driver == DriverKind::Redis {
        format!("db{db}>")
    } else {
        format!("{db}>")
    }
}

// ---------------------------------------------------------------------------
// Opening tabs

impl DatabaseState {
    /// Opens (or focuses) a key, a collection or a console in a tab.
    pub(crate) fn open_nosql(
        &mut self,
        id: &str,
        target: Target,
        active_buffer: Option<u64>,
    ) -> Option<usize> {
        let source = self.source(id)?.clone();
        let tab = NosqlTab::new(
            source.clone(),
            self.root.clone(),
            self.secrets.clone(),
            target,
        );
        let (index, new) = self.tabs.open_nosql(&source, tab, active_buffer);
        if new {
            if let Some(tab) = self.tabs.tabs[index].nosql.as_deref_mut() {
                tab.start();
            }
        }
        Some(index)
    }

    /// The console of a database (the data source's own when `db` is none).
    pub(crate) fn open_nosql_console(
        &mut self,
        id: &str,
        db: Option<&str>,
        active_buffer: Option<u64>,
    ) {
        let Some(source) = self.source(id) else {
            return;
        };
        let db = match db {
            Some(db) => db.to_string(),
            None if source.driver == DriverKind::Redis => source
                .database
                .trim()
                .parse::<i64>()
                .unwrap_or(0)
                .to_string(),
            None if source.database.trim().is_empty() => "admin".into(),
            None => source.database.trim().to_string(),
        };
        self.open_nosql(id, Target::Console { db }, active_buffer);
    }

    /// A new key: created on its tab's connection, then shown.
    pub(crate) fn create_key(
        &mut self,
        id: &str,
        db: i64,
        key: Vec<u8>,
        first: Edit,
        active_buffer: Option<u64>,
    ) {
        let Some(index) = self.open_nosql(
            id,
            Target::Key {
                db,
                key: key.clone(),
            },
            active_buffer,
        ) else {
            return;
        };
        if let Some(tab) = self.tabs.tabs[index].nosql.as_deref_mut() {
            tab.send(
                TabTag::Created,
                Box::new(move |session| {
                    session
                        .redis()?
                        .create(db, &key, &first)
                        .map(|()| Answer::Done)
                        .map_err(|e| error_text(&e))
                }),
            );
        }
    }

    pub(super) fn poll_nosql_tabs(&mut self) {
        let mut follow: Vec<(String, Refresh)> = Vec::new();
        let mut close: Vec<u64> = Vec::new();
        for tab in &mut self.tabs.tabs {
            let Some(nosql) = tab.nosql.as_deref_mut() else {
                continue;
            };
            for effect in nosql.poll() {
                match effect {
                    Effect::Refresh(refresh) => follow.push((tab.source_id.clone(), refresh)),
                    Effect::Retitle(label) => {
                        tab.title = format!("{label} [{}]", nosql.source_name());
                        tab.table = label;
                    }
                    Effect::Close => close.push(tab.id),
                }
            }
        }
        for id in close {
            if let Some(index) = self.tabs.tabs.iter().position(|tab| tab.id == id) {
                self.tabs.close(index);
            }
        }
        for (id, refresh) in follow {
            self.nosql_changed(&id, refresh);
        }
    }
}

// ---------------------------------------------------------------------------
// Drawing

/// What a tab asks for while drawn.
#[derive(Default)]
struct Ctl {
    jobs: Vec<(TabTag, Job)>,
    requests: Vec<Request>,
}

enum Request {
    Export,
    Import,
    Rename,
    Delete,
}

/// Shows the tab `index` (a NoSQL one) in place of the editor.
pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui, index: usize) {
    let mut ctl = Ctl::default();
    let (source_id, target) = {
        let Some(tab) = app.db.tabs.tabs.get_mut(index) else {
            return;
        };
        let (id, source_id) = (tab.id, tab.source_id.clone());
        let Some(nosql) = tab.nosql.as_deref_mut() else {
            return;
        };
        if nosql.pending > 0 || nosql.live() {
            ui.ctx().request_repaint_after(POLL);
        }
        draw(ui, id, nosql, &mut ctl);
        for (tag, job) in std::mem::take(&mut ctl.jobs) {
            nosql.send(tag, job);
        }
        (source_id, nosql.target.clone())
    };
    for request in ctl.requests {
        let db = target.database();
        match (request, &target) {
            (Request::Export, Target::Key { key, .. }) => {
                let node = super::explorer::Node::Key(source_id.clone(), db, key.clone());
                app.db.open_nosql_export(&node);
            }
            (Request::Export, Target::Collection { name, .. }) => {
                let filter = match app
                    .db
                    .tabs
                    .tabs
                    .get(index)
                    .and_then(|tab| tab.nosql.as_deref())
                {
                    Some(NosqlTab {
                        view: View::Collection(view),
                        ..
                    }) => view.query.filter.clone(),
                    _ => String::new(),
                };
                app.db.export_collection(&source_id, &db, name, filter);
            }
            (Request::Import, Target::Collection { name, .. }) => {
                let node = super::explorer::Node::Collection(source_id.clone(), db, name.clone());
                app.db.open_nosql_import(&node);
            }
            (Request::Rename, Target::Key { key, .. }) => {
                app.db.nosql_prompt = Some(Prompt::new(
                    PromptKind::Rename {
                        id: source_id.clone(),
                        db,
                        key: key.clone(),
                    },
                    bytes_text(key),
                ));
            }
            (Request::Delete, Target::Key { key, .. }) => {
                app.db.nosql_prompt = Some(Prompt::new(
                    PromptKind::Delete(super::explorer::Node::Key(
                        source_id.clone(),
                        db,
                        key.clone(),
                    )),
                    String::new(),
                ));
            }
            _ => {}
        }
    }
}

fn draw(ui: &mut egui::Ui, id: u64, tab: &mut NosqlTab, ctl: &mut Ctl) {
    let p = crate::design::current(ui.ctx()).palette;
    let busy = tab.pending > 0;
    let read_only = tab.read_only;
    let driver = tab.driver;
    let source = tab.source.name.clone();
    if let Some((error, text)) = tab.notice.clone() {
        ui.add_space(space::S2);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(space::S4);
            ui.label(egui::RichText::new(text).color(if error {
                p.error
            } else {
                p.text_secondary
            }));
            if IconButton::new(IconId::Close, "Dismiss").show(ui).clicked() {
                tab.notice = None;
            }
        });
    }
    match &mut tab.view {
        View::Key(view) => draw_key(ui, id, view, ctl, busy, read_only, &source),
        View::Console(view) => draw_console(ui, id, view, ctl, busy, read_only, driver),
        View::Collection(view) => draw_collection(ui, id, view, ctl, busy, read_only, &source),
    }
}

/// A toolbar that wraps (no button falls off a narrow window).
fn toolbar(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(space::S2);
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: space::S3 as i8,
            right: space::S3 as i8,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.horizontal_wrapped(body);
        });
    ui.add_space(space::S2);
}

fn small(ui: &mut egui::Ui, text: impl Into<String>) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(
        egui::RichText::new(text.into())
            .size(typography::SMALL)
            .color(p.text_muted),
    );
}

// --- Redis keys

struct KeySource<'a> {
    columns: &'static [&'static str],
    rows: &'a [Vec<Vec<u8>>],
}

impl GridSource for KeySource<'_> {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn column_count(&self) -> usize {
        self.columns.len()
    }

    fn header(&self, column: usize) -> Cow<'_, str> {
        Cow::Borrowed(self.columns[column])
    }

    fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
        let value = self
            .rows
            .get(row)
            .and_then(|row| row.get(column))
            .map(|bytes| bytes_text(bytes))
            .unwrap_or_default();
        let numeric = matches!(self.columns[column], "index" | "score");
        GridCell {
            text: Cow::Owned(value),
            kind: if numeric {
                CellKind::Number
            } else {
                CellKind::Text
            },
        }
    }
}

fn fill_fields(view: &mut KeyView, row: usize) {
    let Some(values) = view.rows.get(row) else {
        return;
    };
    let text = |index: usize| {
        values
            .get(index)
            .map(|value| bytes_text(value))
            .unwrap_or_default()
    };
    view.fields = match view.info.as_ref().map(|info| &info.ty) {
        Some(KeyType::Hash) | Some(KeyType::ZSet) => [text(0), text(1)],
        Some(KeyType::List) => [text(1), String::new()],
        Some(KeyType::Stream) => [text(0), text(1)],
        _ => [text(0), String::new()],
    };
}

fn ttl_text(info: &rds::KeyInfo) -> String {
    match info.ttl_ms {
        None => "no expiry".into(),
        Some(ms) if ms < 1000 => format!("expires in {ms} ms"),
        Some(ms) => {
            let seconds = ms / 1000;
            match seconds {
                s if s < 120 => format!("expires in {s} s"),
                s if s < 7200 => format!("expires in {} min", s / 60),
                s => format!("expires in {} h", s / 3600),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_key(
    ui: &mut egui::Ui,
    id: u64,
    view: &mut KeyView,
    ctl: &mut Ctl,
    busy: bool,
    read_only: bool,
    source: &str,
) {
    let p = crate::design::current(ui.ctx()).palette;
    let (db, key) = (view.db, view.key.clone());
    let reload = ui.input(|input| input.key_pressed(egui::Key::F5));
    let writable = !read_only && !busy && !view.gone && view.info.is_some();
    toolbar(ui, |ui| {
        if IconButton::new(IconId::Refresh, "Reload")
            .shortcut("F5")
            .enabled(!busy)
            .show(ui)
            .clicked()
            || (reload && !busy)
        {
            ctl.jobs.push((TabTag::Load, key_load(db, key.clone())));
        }
        if let Some(info) = &view.info {
            let size = match info.ty {
                KeyType::String => format!("{} bytes", info.length),
                _ => format!("{} items", info.length),
            };
            let mut text = format!("{} · {size} · {}", info.ty.name(), ttl_text(info));
            if let Some(memory) = info.memory {
                text.push_str(&format!(" · {memory} B in memory"));
            }
            ui.label(
                egui::RichText::new(text)
                    .size(typography::SMALL)
                    .color(p.text_secondary),
            );
        }
        if busy {
            let _ = Spinner::show(ui, 14.0);
        }
        ui.separator();
        TextInput::new(&mut view.ttl)
            .hint("seconds")
            .label("TTL")
            .id_salt(("nosql-ttl", id))
            .width(90.0)
            .enabled(writable)
            .show(ui);
        let seconds = view.ttl.trim().parse::<u64>().ok().filter(|s| *s > 0);
        if Button::new("Set TTL")
            .enabled(writable && seconds.is_some())
            .show(ui)
            .clicked()
        {
            let target = key.clone();
            ctl.jobs.push((
                TabTag::Changed(format!("Expires in {} s", seconds.unwrap_or(0))),
                Box::new(move |session| {
                    session
                        .redis()?
                        .set_ttl(db, &target, seconds)
                        .map(|()| Answer::Done)
                        .map_err(|e| error_text(&e))
                }),
            ));
        }
        let expires = view.info.as_ref().is_some_and(|info| info.ttl_ms.is_some());
        if Button::new("Persist")
            .kind(ButtonKind::Secondary)
            .enabled(writable && expires)
            .show(ui)
            .on_hover_text("Remove the expiry")
            .clicked()
        {
            let target = key.clone();
            ctl.jobs.push((
                TabTag::Changed("The key no longer expires".into()),
                Box::new(move |session| {
                    session
                        .redis()?
                        .set_ttl(db, &target, None)
                        .map(|()| Answer::Done)
                        .map_err(|e| error_text(&e))
                }),
            ));
        }
        ui.separator();
        if IconButton::new(IconId::Edit, "Rename…")
            .enabled(writable)
            .show(ui)
            .clicked()
        {
            ctl.requests.push(Request::Rename);
        }
        if IconButton::new(IconId::Trash, "Delete Key…")
            .enabled(writable)
            .show(ui)
            .clicked()
        {
            ctl.requests.push(Request::Delete);
        }
        if IconButton::new(IconId::Export, "Export (JSON)…")
            .enabled(!view.gone)
            .show(ui)
            .clicked()
        {
            ctl.requests.push(Request::Export);
        }
        if view.next != Cursor::Done
            && Button::new(format!("Load more ({} shown)", view.rows.len()))
                .enabled(!busy)
                .show(ui)
                .clicked()
        {
            let (target, ty, from) = (
                key.clone(),
                view.info.as_ref().map(|info| info.ty.clone()),
                view.next.clone(),
            );
            if let Some(ty) = ty {
                ctl.jobs.push((
                    TabTag::More,
                    Box::new(move |session| {
                        session
                            .redis()?
                            .read(db, &target, &ty, &from, VALUE_PAGE)
                            .map(Answer::Page)
                            .map_err(|e| error_text(&e))
                    }),
                ));
            }
        }
        ui.add_space(space::S4);
        small(ui, format!("{source} · db{db}"));
        if read_only {
            small(ui, "Read-only data source");
        }
    });

    let Some(info) = view.info.clone() else {
        if busy {
            ui.centered_and_justified(|ui| {
                let _ = Spinner::show(ui, 20.0);
            });
        } else {
            EmptyState::new(IconId::Key, "No value")
                .description("The key does not exist. Reload to look again.")
                .show(ui);
        }
        return;
    };
    match &info.ty {
        KeyType::String => draw_string(ui, id, view, ctl, writable),
        KeyType::Other(name) => {
            EmptyState::new(IconId::Key, format!("A {name} value"))
                .description("Values of this type are not shown here: use the console.")
                .show(ui);
        }
        ty => draw_items(ui, id, view, ty.clone(), ctl, writable),
    }
}

fn draw_string(ui: &mut egui::Ui, id: u64, view: &mut KeyView, ctl: &mut Ctl, writable: bool) {
    let p = crate::design::current(ui.ctx()).palette;
    let (db, key) = (view.db, view.key.clone());
    let editable = writable && !view.truncated;
    let changed = view.text != view.original;
    ui.horizontal_wrapped(|ui| {
        ui.add_space(space::S4);
        if Button::primary("Save")
            .enabled(editable && changed)
            .show(ui)
            .on_hover_text("Ctrl+S")
            .clicked()
            || (editable
                && changed
                && ui.input(|input| input.modifiers.command && input.key_pressed(egui::Key::S)))
        {
            let value = text_bytes(&view.text);
            ctl.jobs.push((
                TabTag::Changed("Saved".into()),
                key_edits(db, key.clone(), vec![Edit::SetString(value)]),
            ));
        }
        if Button::new("Revert")
            .kind(ButtonKind::Secondary)
            .enabled(changed)
            .show(ui)
            .clicked()
        {
            view.text = view.original.clone();
        }
        let json = serde_json::from_str::<serde_json::Value>(&view.text).ok();
        if Button::new("Format JSON")
            .kind(ButtonKind::Ghost)
            .enabled(editable && json.as_ref().is_some_and(|v| v.is_object() || v.is_array()))
            .show(ui)
            .clicked()
        {
            if let Some(json) = json {
                view.text = serde_json::to_string_pretty(&json).unwrap_or_default();
            }
        }
        if view.truncated {
            let length = view.info.as_ref().map_or(0, |info| info.length);
            ui.label(
                egui::RichText::new(format!(
                    "The first {} MiB of {} is shown",
                    rds::STRING_LIMIT / (1024 * 1024),
                    crate::database::nosql::size_text(length)
                ))
                .size(typography::SMALL)
                .color(p.warning),
            );
            if Button::new("Load Whole Value")
                .kind(ButtonKind::Secondary)
                .show(ui)
                .on_hover_text("Read the whole value, to see and edit it all")
                .clicked()
            {
                ctl.jobs
                    .push((TabTag::Whole, string_whole(db, key.clone())));
            }
        } else {
            small(ui, "Bytes that are not UTF-8 show as \\xNN");
        }
    });
    ui.add_space(space::S2);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(space::S4 as i8, 0))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("nosql-string", id))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut view.text)
                            .id_salt(("nosql-string-text", id))
                            .code_editor()
                            .interactive(editable)
                            .desired_width(f32::INFINITY)
                            .desired_rows(20),
                    );
                });
        });
}

fn draw_items(
    ui: &mut egui::Ui,
    id: u64,
    view: &mut KeyView,
    ty: KeyType,
    ctl: &mut Ctl,
    writable: bool,
) {
    let p = crate::design::current(ui.ctx()).palette;
    let (db, key) = (view.db, view.key.clone());
    // The editors, under the grid.
    egui::Panel::bottom(egui::Id::new(("nosql-items-edit", id)))
        .resizable(true)
        .default_size(150.0)
        .show(ui, |ui| {
            ui.add_space(space::S2);
            if let Some(problem) = &view.problem {
                ui.horizontal(|ui| {
                    ui.add_space(space::S3);
                    ui.label(egui::RichText::new(problem).color(p.error));
                });
            }
            let selected = view.selected.filter(|row| *row < view.rows.len());
            ui.horizontal_wrapped(|ui| {
                ui.add_space(space::S3);
                let title = match selected {
                    Some(row) => format!("Item {}", row + 1),
                    None => "No item selected".into(),
                };
                ui.label(
                    egui::RichText::new(title)
                        .size(typography::SMALL)
                        .color(p.text_secondary),
                );
                let labels: &[&str] = match ty {
                    KeyType::Hash => &["Field", "Value"],
                    KeyType::ZSet => &["Member", "Score"],
                    KeyType::Stream => &["ID", "Fields"],
                    KeyType::Set => &["Member"],
                    _ => &["Value"],
                };
                let editable_item = writable && selected.is_some() && ty != KeyType::Stream;
                for (index, label) in labels.iter().enumerate() {
                    TextInput::new(&mut view.fields[index])
                        .label(*label)
                        .hint(*label)
                        .id_salt(("nosql-item", id, index))
                        .width(if index == labels.len() - 1 {
                            320.0
                        } else {
                            180.0
                        })
                        .enabled(editable_item)
                        .show(ui);
                }
                if ty != KeyType::Stream
                    && Button::primary("Save Item")
                        .enabled(editable_item)
                        .show(ui)
                        .clicked()
                {
                    if let Some(row) = selected {
                        match item_save(view, &ty, row) {
                            Ok(edits) if edits.is_empty() => {}
                            Ok(edits) => {
                                view.problem = None;
                                ctl.jobs.push((
                                    TabTag::Changed("Saved".into()),
                                    key_edits(db, key.clone(), edits),
                                ));
                            }
                            Err(error) => view.problem = Some(error),
                        }
                    }
                }
                if Button::new("Delete Item")
                    .kind(ButtonKind::Danger)
                    .enabled(writable && selected.is_some())
                    .show(ui)
                    .clicked()
                {
                    if let Some(row) = selected {
                        if let Some(edit) = item_delete(view, &ty, row) {
                            ctl.jobs.push((
                                TabTag::Changed("Deleted the item".into()),
                                key_edits(db, key.clone(), vec![edit]),
                            ));
                            view.selected = None;
                        }
                    }
                }
            });
            ui.add_space(space::S2);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(space::S3);
                ui.label(
                    egui::RichText::new("New item")
                        .size(typography::SMALL)
                        .color(p.text_secondary),
                );
                let labels: &[&str] = match ty {
                    KeyType::Hash => &["Field", "Value"],
                    KeyType::ZSet => &["Member", "Score"],
                    KeyType::Stream => &["Field", "Value"],
                    KeyType::Set => &["Member"],
                    _ => &["Value"],
                };
                for (index, label) in labels.iter().enumerate() {
                    TextInput::new(&mut view.add[index])
                        .label(format!("New {label}"))
                        .hint(*label)
                        .id_salt(("nosql-add", id, index))
                        .width(if index == labels.len() - 1 {
                            320.0
                        } else {
                            180.0
                        })
                        .enabled(writable)
                        .show(ui);
                }
                if ty == KeyType::List {
                    Checkbox::new(&mut view.head, "At the head").show(ui);
                }
                let add = Button::new("Add").enabled(writable).show(ui).clicked();
                if add {
                    match item_add(view, &ty) {
                        Ok(edit) => {
                            view.problem = None;
                            ctl.jobs.push((
                                TabTag::Changed("Added".into()),
                                key_edits(db, key.clone(), vec![edit]),
                            ));
                            view.add = Default::default();
                        }
                        Err(error) => view.problem = Some(error),
                    }
                }
            });
        });

    let columns = ty.columns();
    let source = KeySource {
        columns,
        rows: &view.rows,
    };
    view.grid.sync(columns.len());
    let shown = DataGrid::new(("nosql-items", id), &mut view.grid, &source)
        .label(format!("{} items", ty.name()))
        .show(ui);
    let cursor = view.grid.selection().map(|selection| selection.cursor.row);
    if cursor != view.selected {
        view.selected = cursor.filter(|row| *row < view.rows.len());
        if let Some(row) = view.selected {
            fill_fields(view, row);
        }
    }
    let _ = shown;
}

fn bytes(text: &str) -> Vec<u8> {
    text_bytes(text)
}

fn score(text: &str) -> Result<f64, String> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|score| score.is_finite())
        .ok_or_else(|| "The score must be a number".to_string())
}

/// The changes that save the edited item `row`.
fn item_save(view: &KeyView, ty: &KeyType, row: usize) -> Result<Vec<Edit>, String> {
    let values = view.rows.get(row).ok_or("The item is gone")?;
    let [first, second] = &view.fields;
    Ok(match ty {
        KeyType::Hash => {
            let field = bytes(first);
            if field.is_empty() {
                return Err("The field cannot be empty".into());
            }
            let mut edits = vec![Edit::HashSet {
                field: field.clone(),
                value: bytes(second),
            }];
            if field != values[0] {
                edits.push(Edit::HashDelete(values[0].clone()));
            }
            edits
        }
        KeyType::List => {
            let index = String::from_utf8_lossy(&values[0])
                .parse::<i64>()
                .map_err(|_| "The item has no index")?;
            vec![Edit::ListSet {
                index,
                value: bytes(first),
            }]
        }
        KeyType::Set => {
            let member = bytes(first);
            if member == values[0] {
                return Ok(Vec::new());
            }
            vec![Edit::SetAdd(member), Edit::SetRemove(values[0].clone())]
        }
        KeyType::ZSet => {
            let member = bytes(first);
            let mut edits = vec![Edit::ZAdd {
                member: member.clone(),
                score: score(second)?,
            }];
            if member != values[0] {
                edits.push(Edit::ZRemove(values[0].clone()));
            }
            edits
        }
        _ => Vec::new(),
    })
}

fn item_delete(view: &KeyView, ty: &KeyType, row: usize) -> Option<Edit> {
    let values = view.rows.get(row)?;
    Some(match ty {
        KeyType::Hash => Edit::HashDelete(values[0].clone()),
        KeyType::List => Edit::ListDelete(String::from_utf8_lossy(&values[0]).parse().ok()?),
        KeyType::Set => Edit::SetRemove(values[0].clone()),
        KeyType::ZSet => Edit::ZRemove(values[0].clone()),
        KeyType::Stream => Edit::StreamDelete(String::from_utf8_lossy(&values[0]).into_owned()),
        _ => return None,
    })
}

fn item_add(view: &KeyView, ty: &KeyType) -> Result<Edit, String> {
    let [first, second] = &view.add;
    Ok(match ty {
        KeyType::Hash => {
            if first.is_empty() {
                return Err("Enter the field".into());
            }
            Edit::HashSet {
                field: bytes(first),
                value: bytes(second),
            }
        }
        KeyType::List => Edit::ListPush {
            value: bytes(first),
            head: view.head,
        },
        KeyType::Set => Edit::SetAdd(bytes(first)),
        KeyType::ZSet => Edit::ZAdd {
            member: bytes(first),
            score: score(second)?,
        },
        KeyType::Stream => {
            if first.is_empty() {
                return Err("Enter the field".into());
            }
            Edit::StreamAdd(vec![(bytes(first), bytes(second))])
        }
        _ => return Err("Use the console for this type".into()),
    })
}

// --- Consoles

#[allow(clippy::too_many_arguments)]
fn draw_console(
    ui: &mut egui::Ui,
    id: u64,
    view: &mut ConsoleView,
    ctl: &mut Ctl,
    busy: bool,
    read_only: bool,
    driver: DriverKind,
) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let redis = driver == DriverKind::Redis;
    toolbar(ui, |ui| {
        if IconButton::new(IconId::Clear, "Clear")
            .enabled(!view.entries.is_empty())
            .show(ui)
            .clicked()
        {
            // A running stream keeps its entry (emptied).
            view.entries.retain(|entry| entry.stream);
            for entry in &mut view.entries {
                entry.output.clear();
            }
        }
        if view.live.is_some() {
            if Button::new("Stop")
                .kind(ButtonKind::Secondary)
                .show(ui)
                .on_hover_text("End the SUBSCRIBE or MONITOR running")
                .clicked()
            {
                stop_stream(view, "(stopped)");
            }
            let _ = Spinner::show(ui, 14.0);
            small(ui, "Streaming: other commands still run");
        }
        if busy {
            let _ = Spinner::show(ui, 14.0);
        }
        small(
            ui,
            if redis {
                "Redis commands, as redis-cli takes them · Enter runs · ↑↓ history · Tab completes"
            } else {
                "mongosh JavaScript (db.users.find({ age: { $gt: 18 } }), use, show dbs, it) or a command as JSON · Ctrl+Enter runs"
            },
        );
        if read_only {
            small(ui, "· read-only: only commands that read");
        }
    });
    // The input at the bottom, the transcript above.
    let mut run = None;
    egui::Panel::bottom(egui::Id::new(("nosql-console-input", id)))
        .resizable(!redis)
        .default_size(if redis { 64.0 } else { 120.0 })
        .show(ui, |ui| {
            ui.add_space(space::S2);
            ui.horizontal(|ui| {
                ui.add_space(space::S3);
                ui.label(
                    egui::RichText::new(prompt_of(driver, &view.db))
                        .monospace()
                        .color(p.accent),
                );
                let width = ui.available_width() - space::S3;
                let response = if redis {
                    ui.add(
                        egui::TextEdit::singleline(&mut view.input)
                            .id_salt(("nosql-console-line", id))
                            .code_editor()
                            .hint_text("GET key")
                            .desired_width(width),
                    )
                } else {
                    ui.add(
                        egui::TextEdit::multiline(&mut view.input)
                            .id_salt(("nosql-console-command", id))
                            .code_editor()
                            .hint_text("{\"dbStats\": 1}")
                            .desired_rows(4)
                            .desired_width(width),
                    )
                };
                if std::mem::take(&mut view.focus) {
                    response.request_focus();
                }
                let (enter, up, down, tab, command) = ui.input(|input| {
                    (
                        input.key_pressed(egui::Key::Enter),
                        input.key_pressed(egui::Key::ArrowUp),
                        input.key_pressed(egui::Key::ArrowDown),
                        input.key_pressed(egui::Key::Tab),
                        input.modifiers.command,
                    )
                });
                let focused = response.has_focus() || response.lost_focus();
                if focused && enter && (redis || command) {
                    if redis {
                        view.input = view.input.trim_end_matches(['\n', '\r']).to_string();
                    }
                    run = Some(view.input.trim().to_string());
                    response.request_focus();
                }
                if redis && response.has_focus() {
                    if up || down {
                        history(view, up);
                    }
                    if tab {
                        if let Some(first) = completions(&view.input).first() {
                            view.input = format!("{} ", first.0);
                        }
                        response.request_focus();
                    }
                }
            });
            if redis {
                let found = completions(&view.input);
                if !found.is_empty() && !view.input.contains(' ') {
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(space::S3 + 40.0);
                        for (name, args) in found.iter().take(6) {
                            let text = format!("{name} {args}");
                            ui.add_space(space::S3);
                            if ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(text)
                                            .monospace()
                                            .size(typography::SMALL)
                                            .color(p.text_muted),
                                    )
                                    .sense(egui::Sense::click()),
                                )
                                .clicked()
                            {
                                view.input = format!("{name} ");
                                view.focus = true;
                            }
                        }
                    });
                } else if let Some((name, args)) = syntax(&view.input) {
                    ui.horizontal(|ui| {
                        ui.add_space(space::S3 + 40.0);
                        ui.label(
                            egui::RichText::new(format!("{name} {args}"))
                                .monospace()
                                .size(typography::SMALL)
                                .color(p.text_muted),
                        );
                    });
                }
            }
        });
    if let Some(line) = run.filter(|line| !line.is_empty()) {
        if view.history.last() != Some(&line) {
            view.history.push(line.clone());
        }
        view.history_at = None;
        view.input.clear();
        let (db, text) = (view.db.clone(), line.clone());
        let job: Job = if redis && phpide_db::nosql::redis_listen::streams(&text) {
            Box::new(move |session| {
                session
                    .redis()?
                    .listen(&text)
                    .map(Answer::Listener)
                    .map_err(|e| error_text(&e))
            })
        } else if redis {
            let number = db.parse::<i64>().unwrap_or(0);
            Box::new(move |session| {
                session
                    .redis()?
                    .command(number, &text, read_only)
                    .map(|(reply, db)| Answer::Reply(reply, db))
                    .map_err(|e| error_text(&e))
            })
        } else if text.trim_start().starts_with('{') {
            // A database command as JSON.
            Box::new(move |session| {
                session
                    .mongo()?
                    .command(&db, &text, read_only)
                    .map(|reply| Answer::Reply(reply, 0))
                    .map_err(|e| error_text(&e))
            })
        } else {
            // mongosh's JavaScript (L-14).
            Box::new(move |session| {
                session
                    .mongo()?
                    .shell(&db, &text, read_only)
                    .map(|(reply, db)| Answer::Shell(reply, db))
                    .map_err(|e| error_text(&e))
            })
        };
        ctl.jobs.push((TabTag::Console(line), job));
    }
    egui::ScrollArea::vertical()
        .id_salt(("nosql-console", id))
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            // Every line indented alike.
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: space::S4 as i8,
                    right: space::S4 as i8,
                    top: space::S2 as i8,
                    bottom: space::S2 as i8,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for entry in &view.entries {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("{} {}", entry.prompt, entry.input))
                                    .monospace()
                                    .color(p.accent),
                            )
                            .wrap(),
                        );
                        if !entry.output.is_empty() {
                            let color = if entry.error { p.error } else { p.text_primary };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&entry.output).monospace().color(color),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        }
                        ui.add_space(space::S3);
                    }
                });
        });
}

/// Commands starting with the console's first word.
fn completions(input: &str) -> Vec<(&'static str, &'static str)> {
    let word = input.trim_start().to_ascii_uppercase();
    if word.is_empty() || word.contains(' ') {
        return Vec::new();
    }
    let mut found: Vec<(&str, &str)> = rds::COMMANDS
        .iter()
        .filter(|(name, _)| name.starts_with(&word) && *name != word)
        .copied()
        .collect();
    found.sort_by_key(|(name, _)| name.len());
    found
}

/// The syntax of the command being typed.
fn syntax(input: &str) -> Option<(&'static str, &'static str)> {
    let upper = input.trim_start().to_ascii_uppercase();
    let words: Vec<&str> = upper.split_whitespace().collect();
    let first = *words.first()?;
    let two = words.get(1).map(|second| format!("{first} {second}"));
    rds::COMMANDS
        .iter()
        .find(|(name, _)| Some(*name) == two.as_deref())
        .or_else(|| rds::COMMANDS.iter().find(|(name, _)| *name == first))
        .copied()
}

fn history(view: &mut ConsoleView, up: bool) {
    if view.history.is_empty() {
        return;
    }
    let last = view.history.len() - 1;
    view.history_at = match (view.history_at, up) {
        (None, true) => Some(last),
        (None, false) => None,
        (Some(at), true) => Some(at.saturating_sub(1)),
        (Some(at), false) if at >= last => None,
        (Some(at), false) => Some(at + 1),
    };
    view.input = view
        .history_at
        .map(|at| view.history[at].clone())
        .unwrap_or_default();
}

// --- MongoDB collections

struct DocSource<'a> {
    columns: &'a [String],
    cells: &'a [Vec<(String, CellKind)>],
}

impl GridSource for DocSource<'_> {
    fn row_count(&self) -> usize {
        self.cells.len()
    }

    fn column_count(&self) -> usize {
        self.columns.len()
    }

    fn header(&self, column: usize) -> Cow<'_, str> {
        Cow::Borrowed(&self.columns[column])
    }

    fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
        match self.cells.get(row).and_then(|row| row.get(column)) {
            Some((text, kind)) => GridCell {
                text: Cow::Borrowed(text),
                kind: *kind,
            },
            None => GridCell::text(""),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_collection(
    ui: &mut egui::Ui,
    id: u64,
    view: &mut CollectionView,
    ctl: &mut Ctl,
    busy: bool,
    read_only: bool,
    source: &str,
) {
    let p = crate::design::current(ui.ctx()).palette;
    let mut run = ui.input(|input| {
        input.key_pressed(egui::Key::F5)
            || (input.modifiers.command && input.key_pressed(egui::Key::Enter))
    }) && !busy;
    let mut explain = false;
    let writable = !read_only && !busy;
    toolbar(ui, |ui| {
        let mut mode = usize::from(view.aggregate);
        if Select::new(("nosql-mode", id), &mut mode, &["Find", "Aggregate"])
            .width(110.0)
            .enabled(!busy)
            .show(ui)
            .changed()
        {
            view.aggregate = mode == 1;
        }
        if Button::primary("Run")
            .enabled(!busy)
            .show(ui)
            .on_hover_text("F5 · Ctrl+Enter")
            .clicked()
        {
            run = true;
        }
        if Button::new("Explain").enabled(!busy).show(ui).clicked() {
            explain = true;
        }
        if !view.aggregate {
            if IconButton::new(IconId::ChevronLeft, "Previous Page")
                .enabled(!busy && view.query.skip > 0)
                .show(ui)
                .clicked()
            {
                view.query.skip = view.query.skip.saturating_sub(view.query.limit as u64);
                run = true;
            }
            let first = view.query.skip + 1;
            let label = if view.docs.is_empty() {
                "No documents".to_string()
            } else {
                format!(
                    "Documents {first}–{}{}",
                    view.query.skip + view.docs.len() as u64,
                    if view.more { " (more)" } else { "" }
                )
            };
            ui.label(
                egui::RichText::new(label)
                    .size(typography::SMALL)
                    .color(p.text_secondary),
            );
            if IconButton::new(IconId::ChevronRight, "Next Page")
                .enabled(!busy && view.more)
                .show(ui)
                .clicked()
            {
                view.query.skip += view.query.limit as u64;
                run = true;
            }
        } else {
            let label = format!(
                "{} document(s){}",
                view.docs.len(),
                if view.more { " (first ones)" } else { "" }
            );
            ui.label(
                egui::RichText::new(label)
                    .size(typography::SMALL)
                    .color(p.text_secondary),
            );
        }
        let mut size = DOC_PAGES
            .iter()
            .position(|size| *size == view.query.limit)
            .unwrap_or(0);
        if Select::new(("nosql-page", id), &mut size, &DOC_PAGE_LABELS)
            .width(140.0)
            .enabled(!busy)
            .show(ui)
            .changed()
        {
            view.query.limit = DOC_PAGES[size];
            view.query.skip = 0;
            run = true;
        }
        if !view.aggregate {
            if Button::new("Count")
                .kind(ButtonKind::Secondary)
                .enabled(!busy)
                .show(ui)
                .clicked()
            {
                let (db, name, filter) = (
                    view.db.clone(),
                    view.name.clone(),
                    view.query.filter.clone(),
                );
                ctl.jobs.push((
                    TabTag::Count,
                    Box::new(move |session| {
                        session
                            .mongo()?
                            .count(&db, &name, &filter)
                            .map(Answer::Count)
                            .map_err(|e| error_text(&e))
                    }),
                ));
            }
            match &view.count {
                Some(Ok(total)) => small(ui, format!("{total} match")),
                Some(Err(error)) => small(ui, error.clone()),
                None => {}
            }
        }
        if busy {
            let _ = Spinner::show(ui, 14.0);
        }
        ui.separator();
        if IconButton::new(IconId::Table, "Grid")
            .selected(!view.tree)
            .show(ui)
            .clicked()
        {
            view.tree = false;
        }
        if IconButton::new(IconId::Structure, "Tree")
            .selected(view.tree)
            .show(ui)
            .clicked()
        {
            view.tree = true;
        }
        ui.separator();
        let selected = view.selected.and_then(|row| view.docs.get(row)).cloned();
        if IconButton::new(IconId::Plus, "Insert Document")
            .enabled(writable)
            .show(ui)
            .clicked()
        {
            view.editor = Some(DocEditor::insert("{\n  \n}".into()));
        }
        if IconButton::new(IconId::Edit, "Edit Document")
            .enabled(selected.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(document) = &selected {
                view.editor = Some(DocEditor::edit(document));
            }
        }
        if IconButton::new(IconId::Copy, "Clone Document")
            .enabled(writable && selected.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(mut document) = selected.clone() {
                document.remove("_id");
                view.editor = Some(DocEditor::insert(mongo::doc_text(&document)));
            }
        }
        if IconButton::new(IconId::Trash, "Delete Document…")
            .enabled(writable && selected.is_some())
            .show(ui)
            .clicked()
        {
            view.confirm_delete = view.selected;
        }
        ui.separator();
        if IconButton::new(IconId::Export, "Export JSON…")
            .show(ui)
            .clicked()
        {
            ctl.requests.push(Request::Export);
        }
        if IconButton::new(IconId::Import, "Import JSON…")
            .enabled(!read_only)
            .show(ui)
            .clicked()
        {
            ctl.requests.push(Request::Import);
        }
        ui.add_space(space::S4);
        let mut where_text = format!("{source} · {}.{}", view.db, view.name);
        if let Some(elapsed) = view.elapsed {
            where_text.push_str(&format!(" · {} ms", elapsed.as_millis()));
        }
        small(ui, where_text);
    });

    // The query.
    if view.aggregate {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(space::S4 as i8, 0))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut view.pipeline)
                        .id_salt(("nosql-pipeline", id))
                        .code_editor()
                        .desired_rows(5)
                        .desired_width(f32::INFINITY)
                        .hint_text("[{\"$match\": {}}, {\"$group\": {\"_id\": \"$field\", \"n\": {\"$sum\": 1}}}]"),
                );
            });
    } else {
        ui.horizontal(|ui| {
            ui.add_space(space::S4);
            let room = (ui.available_width() - 260.0).max(300.0);
            for (label, hint, text, share) in [
                (
                    "Filter",
                    "{status: 'paid', total: {$gt: 10}}",
                    &mut view.query.filter,
                    0.5,
                ),
                ("Projection", "{name: 1}", &mut view.query.projection, 0.25),
                ("Sort", "{created: -1}", &mut view.query.sort, 0.25),
            ] {
                if label != "Filter" {
                    ui.add_space(space::S3);
                }
                ui.label(
                    egui::RichText::new(label)
                        .size(typography::SMALL)
                        .color(p.text_secondary),
                );
                let response = TextInput::new(text)
                    .label(label)
                    .hint(hint)
                    .id_salt(("nosql-query", id, label))
                    .width(room * share)
                    .show(ui);
                if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    view.query.skip = 0;
                    run = true;
                }
            }
        });
    }
    ui.add_space(space::S2);
    if let Some(problem) = &view.problem {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(space::S4);
            ui.label(egui::RichText::new(problem).color(p.error));
        });
        ui.add_space(space::S1);
    }
    if run {
        if let Some(job) = run_query(view, read_only) {
            ctl.jobs.push(job);
        }
    }
    if explain {
        let (db, name) = (view.db.clone(), view.name.clone());
        if view.aggregate {
            match mongo::parse_pipeline(&view.pipeline) {
                Ok(stages) => ctl.jobs.push((
                    TabTag::Explain,
                    Box::new(move |session| {
                        session
                            .mongo()?
                            .explain(&db, &name, ExplainOf::Aggregate(&stages))
                            .map(Answer::Plan)
                            .map_err(|e| error_text(&e))
                    }),
                )),
                Err(error) => view.problem = Some(format!("Pipeline: {error}")),
            }
        } else {
            let query = view.query.clone();
            ctl.jobs.push((
                TabTag::Explain,
                Box::new(move |session| {
                    session
                        .mongo()?
                        .explain(&db, &name, ExplainOf::Find(&query))
                        .map(Answer::Plan)
                        .map_err(|e| error_text(&e))
                }),
            ));
        }
    }

    // Delete, asked first.
    if let Some(row) = view.confirm_delete {
        let id_text = view
            .docs
            .get(row)
            .and_then(|document| document.get("_id"))
            .map(mongo::value_text)
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.add_space(space::S4);
            ui.label(
                egui::RichText::new(format!("Delete the document {id_text}?")).color(p.warning),
            );
            if Button::new("Delete")
                .kind(ButtonKind::Danger)
                .show(ui)
                .clicked()
            {
                if let Some(target) = view
                    .docs
                    .get(row)
                    .and_then(|document| document.get("_id"))
                    .cloned()
                {
                    let (db, name) = (view.db.clone(), view.name.clone());
                    ctl.jobs.push((
                        TabTag::Changed("Deleted the document".into()),
                        Box::new(move |session| {
                            match session.mongo()?.delete(&db, &name, &target) {
                                Ok(true) => Ok(Answer::Done),
                                Ok(false) => Err("The document was already gone".into()),
                                Err(error) => Err(error_text(&error)),
                            }
                        }),
                    ));
                }
                view.confirm_delete = None;
            }
            if Button::new("Cancel").show(ui).clicked() {
                view.confirm_delete = None;
            }
        });
    }

    // The plan, under the documents.
    if view.plan.is_some() {
        let mut close = false;
        egui::Panel::bottom(egui::Id::new(("nosql-plan", id)))
            .resizable(true)
            .default_size(180.0)
            .show(ui, |ui| {
                let Some(plan) = &view.plan else {
                    return;
                };
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Plan")
                            .size(typography::SMALL)
                            .color(p.text_secondary),
                    );
                    if plan.collection_scan {
                        ui.label(
                            egui::RichText::new("Reads the whole collection (COLLSCAN): an index on the filter's fields would help")
                                .size(typography::SMALL)
                                .color(p.warning),
                        );
                    }
                    if IconButton::new(IconId::Copy, "Copy the Answer").show(ui).clicked() {
                        ui.ctx().copy_text(plan.text.clone());
                    }
                    if IconButton::new(IconId::Close, "Close").show(ui).clicked() {
                        close = true;
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt(("nosql-plan-scroll", id))
                    .show(ui, |ui| {
                        for line in &plan.summary {
                            ui.label(egui::RichText::new(line).monospace());
                        }
                        egui::CollapsingHeader::new("The whole answer")
                            .id_salt(("nosql-plan-json", id))
                            .show(ui, |ui| {
                                let mut text = plan.text.clone();
                                ui.add(
                                    egui::TextEdit::multiline(&mut text)
                                        .code_editor()
                                        .interactive(false)
                                        .desired_width(f32::INFINITY),
                                );
                            });
                    });
            });
        if close {
            view.plan = None;
        }
    }

    // The document editor, on the right.
    if view.editor.is_some() {
        let mut close = false;
        egui::Panel::right(egui::Id::new(("nosql-doc-editor", id)))
            .resizable(true)
            .default_size(380.0)
            .show(ui, |ui| {
                let Some(editor) = &mut view.editor else {
                    return;
                };
                ui.add_space(space::S2);
                let new = editor.original.is_none();
                ui.horizontal_wrapped(|ui| {
                    let label = if new { "Insert" } else { "Save" };
                    if Button::primary(label)
                        .enabled(writable)
                        .show(ui)
                        .on_hover_text("Ctrl+S")
                        .clicked()
                        || (writable
                            && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)))
                    {
                        match document_change(&view.db, &view.name, editor) {
                            Ok(job) => ctl.jobs.push(job),
                            Err(error) => editor.error = Some(error),
                        }
                    }
                    if Button::new("Close").show(ui).clicked() {
                        close = true;
                    }
                    if read_only {
                        small(ui, "Read-only data source");
                    }
                });
                if let Some(error) = &editor.error {
                    ui.label(egui::RichText::new(error).color(p.error));
                }
                small(
                    ui,
                    "Extended JSON or the shell's syntax: ObjectId(\"…\"), ISODate(\"…\")…",
                );
                ui.add_space(space::S1);
                egui::ScrollArea::vertical()
                    .id_salt(("nosql-doc-scroll", id))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut editor.text)
                                .id_salt(("nosql-doc-text", id))
                                .code_editor()
                                .interactive(!read_only)
                                .desired_rows(24)
                                .desired_width(f32::INFINITY),
                        );
                    });
            });
        if close {
            view.editor = None;
        }
    }

    // The documents.
    if view.docs.is_empty() {
        if busy {
            ui.centered_and_justified(|ui| {
                let _ = Spinner::show(ui, 20.0);
            });
        } else if view.shown.is_some() {
            EmptyState::new(IconId::Table, "No documents")
                .description("Nothing matches the query.")
                .show(ui);
        }
        return;
    }
    if view.tree {
        draw_tree(ui, id, view);
        return;
    }
    let source = DocSource {
        columns: &view.columns,
        cells: &view.cells,
    };
    let shown = DataGrid::new(("nosql-docs", id), &mut view.grid, &source)
        .label(format!("Documents of {}", view.name))
        .show(ui);
    view.selected = view.grid.selection().map(|selection| selection.cursor.row);
    if let Some(position) = shown.activated {
        if let Some(document) = view.docs.get(position.row) {
            view.editor = Some(DocEditor::edit(document));
        }
    }
}

/// The insert or replace of the document in the editor.
fn document_change(db: &str, name: &str, editor: &mut DocEditor) -> Result<(TabTag, Job), String> {
    let document = mongo::parse_doc(&editor.text)?;
    let (db, name) = (db.to_string(), name.to_string());
    editor.error = None;
    match &editor.original {
        None => Ok((
            TabTag::Inserted,
            Box::new(move |session| {
                session
                    .mongo()?
                    .insert(&db, &name, document)
                    .map(Answer::Inserted)
                    .map_err(|e| error_text(&e))
            }),
        )),
        Some(original) => {
            let id = original
                .get("_id")
                .cloned()
                .ok_or("The document has no _id: insert it instead")?;
            let restored = match mongo::restore_types(
                &Bson::Document(original.clone()),
                Bson::Document(document),
            ) {
                Bson::Document(document) => document,
                _ => return Err("Not a document".into()),
            };
            Ok((
                TabTag::Changed("Saved the document".into()),
                Box::new(move |session| {
                    match session.mongo()?.replace(&db, &name, &id, restored) {
                        Ok(true) => Ok(Answer::Done),
                        Ok(false) => Err("The document is gone (deleted meanwhile)".into()),
                        Err(error) => Err(error_text(&error)),
                    }
                }),
            ))
        }
    }
}

fn draw_tree(ui: &mut egui::Ui, id: u64, view: &mut CollectionView) {
    let p = crate::design::current(ui.ctx()).palette;
    let mut select = None;
    let mut edit = None;
    egui::ScrollArea::both()
        .id_salt(("nosql-tree", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (row, document) in view.docs.iter().enumerate() {
                let state_id = ui.make_persistent_id(("nosql-doc", id, row));
                let selected = view.selected == Some(row);
                egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    state_id,
                    view.docs.len() <= 3,
                )
                .show_header(ui, |ui| {
                    let label = document
                        .get("_id")
                        .map(|value| format!("{} · _id: {}", row + 1, mongo::value_text(value)))
                        .unwrap_or_else(|| format!("{}", row + 1));
                    let response =
                        ui.selectable_label(selected, egui::RichText::new(label).monospace());
                    if response.clicked() {
                        select = Some(row);
                    }
                    if response.double_clicked() {
                        edit = Some(row);
                    }
                    small(ui, format!("{} fields", document.len()));
                })
                .body(|ui| {
                    let entries: Vec<(String, &Bson)> =
                        document.iter().map(|(k, v)| (k.clone(), v)).collect();
                    fields(ui, &entries, &p, (id, row), 0)
                });
            }
        });
    if let Some(row) = select {
        view.selected = Some(row);
    }
    if let Some(document) = edit.and_then(|row| view.docs.get(row)) {
        view.editor = Some(DocEditor::edit(document));
    }
}

fn fields(
    ui: &mut egui::Ui,
    entries: &[(String, &Bson)],
    p: &crate::design::tokens::Palette,
    salt: (u64, usize),
    depth: usize,
) {
    for (key, value) in entries {
        let key = key.clone();
        let value: &Bson = value;
        match value {
            Bson::Document(inner) if depth < 20 => {
                egui::CollapsingHeader::new(
                    egui::RichText::new(format!("{key}: {{…}} {} fields", inner.len())).monospace(),
                )
                .id_salt((salt, depth, key.clone(), "doc"))
                .show(ui, |ui| {
                    let entries: Vec<(String, &Bson)> =
                        inner.iter().map(|(k, v)| (k.clone(), v)).collect();
                    fields(ui, &entries, p, salt, depth + 1)
                });
            }
            Bson::Array(items) if depth < 20 => {
                egui::CollapsingHeader::new(
                    egui::RichText::new(format!("{key}: [{}]", items.len())).monospace(),
                )
                .id_salt((salt, depth, key.clone(), "array"))
                .show(ui, |ui| {
                    let entries: Vec<(String, &Bson)> = items
                        .iter()
                        .enumerate()
                        .map(|(index, v)| (index.to_string(), v))
                        .collect();
                    fields(ui, &entries, p, salt, depth + 1)
                });
            }
            value => {
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    ui.label(
                        egui::RichText::new(format!("{key}:"))
                            .monospace()
                            .color(p.text_secondary),
                    );
                    ui.add(
                        egui::Label::new(egui::RichText::new(mongo::value_text(value)).monospace())
                            .selectable(true)
                            .truncate(),
                    );
                    ui.label(
                        egui::RichText::new(mongo::type_name(value))
                            .size(typography::SMALL)
                            .color(p.text_muted),
                    );
                });
            }
        }
    }
}
