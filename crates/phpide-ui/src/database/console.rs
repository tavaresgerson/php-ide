//! SQL consoles and `.sql` files (Phase 16): the data source and schema each
//! one runs against, its connection, the run in progress, the result tabs,
//! the execution log, and the query history of each data source.
//!
//! A console is an ordinary `.sql` file in the user's data folder, one per
//! data source, so it opens in an editor tab and keeps its text between
//! sessions. A console or file that runs statements gets its own connection
//! (a worker), opened on the first run and closed with its tab.
//!
//! Before a run: a read-only data source refuses anything but reads; an
//! UPDATE or DELETE without WHERE is confirmed; parameters (`?`, `:name`,
//! `$1`) are asked for and their values substituted.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use phpide_db::console::{History, HistoryEntry};
use phpide_db::console_store::{Bindings, ConsoleStore, SqlBinding};
use phpide_db::datasource::DataSource;
use phpide_db::{ExecResult, Value};
use phpide_sql::lexer::{tokenize, TokenKind};
use phpide_sql::{analysis, params, Dialect};

use super::worker::{Command, Event, Worker};
use super::{DatabaseState, Link};
use crate::design::components::DataGridState;

/// Rows of a result a console reads at first; Fetch More reads as many
/// again (the rest is never fetched).
pub(crate) const DEFAULT_RESULT_ROWS: u64 = 500;
/// The limits offered above a result.
pub(crate) const RESULT_LIMITS: [u64; 5] = [100, 500, 1000, 5000, 10_000];
/// Lines kept in a console's execution log.
const LOG_LINES: usize = 1000;

/// One result set of a run, shown in a tab below the editor.
pub(crate) struct ResultTab {
    pub id: u64,
    pub title: String,
    pub sql: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// Every row was read (otherwise only the first ones: Fetch More).
    pub complete: bool,
    /// The run whose result stays open on the server: Fetch More reads on
    /// from it (L-17). `None`: Fetch More runs the query again.
    pub cursor: Option<u64>,
    /// Fetch More asked, rows not yet here.
    pub fetching: bool,
    pub elapsed: Duration,
    /// Kept when the next run starts.
    pub pinned: bool,
    pub grid: DataGridState,
    /// An execution plan instead of rows (16.4).
    pub plan: Option<phpide_db::plan::Plan>,
    /// The plan as a diagram (otherwise a tree).
    pub diagram: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogKind {
    Info,
    Statement,
    Error,
}

/// A line of the execution log (Output tab).
#[derive(Debug, Clone)]
pub(crate) struct LogLine {
    pub time: String,
    pub kind: LogKind,
    /// The SQL sent, for statements.
    pub sql: Option<String>,
    pub message: String,
}

/// What the results panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ResultView {
    #[default]
    Output,
    Result(u64),
}

pub(crate) struct RunState {
    pub id: u64,
    pub statements: Vec<String>,
    /// Statements finished.
    pub done: usize,
    pub started: Instant,
    pub source: String,
    results: usize,
    changed_catalog: bool,
    /// A plan is being read (`Some(analyze)`), not statements run.
    pub explain: Option<bool>,
    /// Fetch More: the result tab the rows replace.
    pub refetch: Option<u64>,
}

/// Statements on their way to the server, through the questions before it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PendingRun {
    pub statements: Vec<String>,
    /// UPDATE/DELETE without WHERE confirmed.
    pub confirmed: bool,
    /// Parameter values, once asked.
    pub values: Option<BTreeMap<String, String>>,
    /// Explain the statement instead (`Some(analyze)`).
    pub explain: Option<bool>,
}

impl PendingRun {
    pub fn new(statements: Vec<String>) -> Self {
        PendingRun {
            statements,
            confirmed: false,
            values: None,
            explain: None,
        }
    }

    /// The plan of one statement.
    pub fn explain(statement: String, analyze: bool) -> Self {
        PendingRun {
            explain: Some(analyze),
            ..PendingRun::new(vec![statement])
        }
    }
}

/// A question before a run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SqlPrompt {
    /// The caret is between statements: which one (or the whole file)?
    Choose {
        before: Option<String>,
        after: Option<String>,
        all: Vec<String>,
    },
    /// An UPDATE or DELETE without WHERE.
    Unbounded {
        verb: &'static str,
        statement: String,
        pending: PendingRun,
    },
    Parameters {
        keys: Vec<String>,
        values: Vec<String>,
        pending: PendingRun,
    },
    /// EXPLAIN ANALYZE runs the statement.
    Analyze { pending: PendingRun },
}

/// A console or `.sql` file that runs statements.
#[derive(Default)]
pub(crate) struct SqlFile {
    worker: Option<Worker>,
    /// The data source the worker is connected to.
    worker_source: Option<String>,
    pub link: Option<Link>,
    pub run: Option<RunState>,
    pub results: Vec<ResultTab>,
    pub view: ResultView,
    pub log: Vec<LogLine>,
    pub panel_open: bool,
    /// Manual commit (16.5): statements run in a transaction left open.
    pub manual: bool,
    pub in_transaction: bool,
    pub prompt: Option<SqlPrompt>,
    /// "Committed" or "Rolled back", while the worker does it.
    pending_transaction: Option<&'static str>,
    /// Text revision and catalog last checked for unknown names.
    pub checked: Option<(u64, usize)>,
}

impl SqlFile {
    pub fn log(&mut self, kind: LogKind, sql: Option<String>, message: impl Into<String>) {
        self.log.push(LogLine {
            time: crate::notifications::local_time(),
            kind,
            sql,
            message: message.into(),
        });
        if self.log.len() > LOG_LINES {
            let extra = self.log.len() - LOG_LINES;
            self.log.drain(..extra);
        }
    }

    pub fn is_running(&self) -> bool {
        self.run.is_some()
    }

    pub fn result(&self, id: u64) -> Option<&ResultTab> {
        self.results.iter().find(|tab| tab.id == id)
    }

    pub fn close_result(&mut self, id: u64) {
        self.results.retain(|tab| tab.id != id);
        if self.view == ResultView::Result(id) {
            self.view = self
                .results
                .last()
                .map_or(ResultView::Output, |tab| ResultView::Result(tab.id));
        }
    }

    fn close_worker(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            worker.shutdown();
        }
        self.worker_source = None;
        self.link = None;
        self.run = None;
        self.in_transaction = false;
        self.pending_transaction = None;
    }
}

/// The history window: a data source's past statements, searchable.
pub(crate) struct HistoryView {
    pub source: String,
    /// The file the chosen statement goes into.
    pub path: PathBuf,
    pub query: String,
    pub selected: usize,
}

pub(crate) struct SqlFiles {
    store: Option<ConsoleStore>,
    /// Writes history and bindings off the UI thread.
    writer: super::writer::Writer,
    bindings: Bindings,
    pub files: HashMap<PathBuf, SqlFile>,
    histories: HashMap<String, History>,
    /// The last value typed for each parameter.
    pub param_values: BTreeMap<String, String>,
    pub history: Option<HistoryView>,
    /// Tabs closed with transactions open: Commit, Rollback or keep them.
    pub close_guard: Option<CloseGuard>,
    /// Rows read of a result at first, and how many more Fetch More reads
    /// (Settings: `sql_result_rows`).
    pub max_rows: u64,
    /// Completion models by data source, with the catalog revision and
    /// search path they were built for.
    pub(crate) catalogs: CompletionModels,
    next_id: u64,
}

/// What closed the tabs that have transactions open, done once they end.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GuardedClose {
    Tab(PathBuf),
    /// Close Others: the buffer id of the tab to keep (the transactions
    /// end in the background; the tabs may move meanwhile).
    Others(u64),
    All {
        keep_pinned: bool,
    },
    /// Close Project (back to Home).
    Home,
    /// Open another project in this window.
    Project(PathBuf),
    Exit,
}

/// The question asked before closing tabs whose transactions are open
/// (16.5): every console or file that would lose its changes, and the close
/// that waits for them.
#[derive(Clone, Debug)]
pub(crate) struct CloseGuard {
    pub paths: Vec<PathBuf>,
    pub then: GuardedClose,
    /// Commit (`true`) or Rollback (`false`) sent; waiting for the servers.
    pub ending: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuardProgress {
    Waiting,
    /// Every transaction ended: the close goes on.
    Done,
    /// A Commit or Rollback failed: nothing is closed.
    Failed,
}

pub(crate) type CompletionModels = HashMap<
    String,
    (
        (u64, Vec<String>),
        std::sync::Arc<phpide_sql::catalog::Catalog>,
    ),
>;

impl SqlFiles {
    pub fn new(store: Option<ConsoleStore>) -> Self {
        let bindings = store
            .as_ref()
            .map(ConsoleStore::bindings)
            .unwrap_or_default();
        SqlFiles {
            store,
            writer: super::writer::Writer::default(),
            bindings,
            files: HashMap::new(),
            histories: HashMap::new(),
            param_values: BTreeMap::new(),
            history: None,
            close_guard: None,
            max_rows: DEFAULT_RESULT_ROWS,
            catalogs: HashMap::new(),
            next_id: 0,
        }
    }

    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn file(&mut self, path: &Path) -> &mut SqlFile {
        self.files.entry(path.to_path_buf()).or_default()
    }

    /// The files among `paths` with a transaction open, in order.
    pub fn open_transactions<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
        let mut open: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| {
                self.files
                    .get(*path)
                    .is_some_and(|file| file.in_transaction)
            })
            .map(Path::to_path_buf)
            .collect();
        open.sort();
        open.dedup();
        open
    }

    /// Where the Commit or Rollback sent for a close stands.
    pub fn guard_progress(&self, guard: &CloseGuard) -> GuardProgress {
        let mut progress = GuardProgress::Done;
        for file in guard.paths.iter().filter_map(|path| self.files.get(path)) {
            if file.pending_transaction.is_some() {
                return GuardProgress::Waiting;
            }
            if file.in_transaction {
                progress = GuardProgress::Failed;
            }
        }
        progress
    }

    /// The binding of `path`: chosen in the toolbar, or the console's own
    /// data source.
    pub(super) fn binding(&self, path: &Path) -> Option<SqlBinding> {
        if let Some(binding) = self.bindings.get(path.to_string_lossy().as_ref()) {
            return Some(binding.clone());
        }
        let source = self.store.as_ref()?.console_source(path)?;
        Some(SqlBinding {
            source,
            schema: None,
        })
    }

    pub fn is_console(&self, path: &Path) -> bool {
        self.store
            .as_ref()
            .is_some_and(|store| store.console_source(path).is_some())
    }

    /// The query history of a data source (read the first time).
    pub fn history(&mut self, source: &str) -> &History {
        if !self.histories.contains_key(source) {
            let history = self
                .store
                .as_ref()
                .map(|store| store.load_history(source))
                .unwrap_or_default();
            self.histories.insert(source.to_string(), history);
        }
        &self.histories[source]
    }

    fn push_history(&mut self, source: &str, entry: HistoryEntry) {
        let _ = self.history(source);
        if let Some(history) = self.histories.get_mut(source) {
            history.push(entry);
        }
    }

    fn save_history(&self, source: &str) {
        let (Some(store), Some(history)) =
            (self.store.clone(), self.histories.get(source).cloned())
        else {
            return;
        };
        let source = source.to_string();
        self.writer.run(move || {
            let _ = store.save_history(&source, &history);
        });
    }

    fn save_bindings(&self) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let bindings = self.bindings.clone();
        self.writer.run(move || {
            let _ = store.save_bindings(&bindings);
        });
    }

    pub fn shutdown(&mut self) {
        for file in self.files.values_mut() {
            file.close_worker();
        }
        // What is still queued reaches the disk before the IDE goes.
        self.writer.finish();
    }
}

/// The table a query reads from, for the result tab (`users`), or
/// `Result n`.
pub(crate) fn result_title(sql: &str, dialect: Dialect, number: usize) -> String {
    let tokens: Vec<_> = tokenize(sql, dialect)
        .into_iter()
        .filter(|token| token.kind.is_code())
        .collect();
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        let text = token.text(sql);
        match token.kind {
            TokenKind::Punct if text == "(" => depth += 1,
            TokenKind::Punct if text == ")" => depth = depth.saturating_sub(1),
            TokenKind::Word if depth == 0 && text.eq_ignore_ascii_case("from") => {
                let mut name = None;
                let mut at = index + 1;
                while let Some(part) = tokens.get(at) {
                    match part.kind {
                        TokenKind::Word | TokenKind::QuotedIdent => {
                            let raw = part.text(sql);
                            let quoted = part.kind == TokenKind::QuotedIdent && raw.len() >= 2;
                            name = Some(if quoted { &raw[1..raw.len() - 1] } else { raw });
                        }
                        _ => break,
                    }
                    match tokens.get(at + 1) {
                        Some(dot) if dot.text(sql) == "." => at += 2,
                        _ => break,
                    }
                }
                if let Some(name) = name {
                    return name.to_string();
                }
            }
            _ => {}
        }
    }
    format!("Result {number}")
}

/// Statements after which the explorer reads the catalog again.
fn changes_catalog(sql: &str, dialect: Dialect) -> bool {
    matches!(
        analysis::first_keyword(sql, dialect).as_deref(),
        Some("create" | "alter" | "drop" | "rename" | "comment")
    )
}

fn plural(count: u64, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

pub(crate) fn millis(elapsed: Duration) -> String {
    let ms = elapsed.as_secs_f64() * 1000.0;
    if ms < 10.0 {
        format!("{ms:.1} ms")
    } else if ms < 10_000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

impl DatabaseState {
    /// The data source (and schema) `path` runs against, if it still exists.
    pub(crate) fn sql_binding(&self, path: &Path) -> Option<SqlBinding> {
        self.sql
            .binding(path)
            .filter(|binding| self.source(&binding.source).is_some())
    }

    /// The SQL dialect of `path`'s data source (standard when unbound).
    pub(crate) fn sql_dialect(&self, path: &Path) -> Dialect {
        self.sql_binding(path)
            .and_then(|binding| self.source(&binding.source).map(|s| s.driver.dialect()))
            .unwrap_or_default()
    }

    /// Binds `path` to a data source and schema (or unbinds it). Another
    /// data source closes the file's connection.
    pub(crate) fn bind_sql(&mut self, path: &Path, source: Option<String>, schema: Option<String>) {
        let key = path.to_string_lossy().into_owned();
        match &source {
            Some(id) => {
                self.sql.bindings.insert(
                    key,
                    SqlBinding {
                        source: id.clone(),
                        schema,
                    },
                );
            }
            None => {
                self.sql.bindings.remove(&key);
            }
        }
        self.sql.save_bindings();
        if let Some(file) = self.sql.files.get_mut(path) {
            if file.worker_source.is_some() && file.worker_source != source {
                file.close_worker();
                file.log(LogKind::Info, None, "Disconnected (data source changed)");
            }
        }
    }

    /// Opens the console of data source `id` in the editor, in `schema` when
    /// given.
    pub(crate) fn open_console(&mut self, id: &str, schema: Option<&str>) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        let Some(store) = self.sql.store.clone() else {
            self.status = "Consoles need a data folder (HOME is not set)".into();
            return;
        };
        match store.console_file(&source.id, &source.name) {
            Ok(path) => {
                if let Some(schema) = schema {
                    self.bind_sql(&path, Some(source.id.clone()), Some(schema.to_string()));
                }
                self.open_requests.push(path);
            }
            Err(error) => self.status = format!("Could not open the console: {error}"),
        }
    }

    /// Runs statements of `path` against its data source, asking first when
    /// a statement needs it.
    pub(crate) fn run_sql(&mut self, path: &Path, mut pending: PendingRun) {
        let Some(binding) = self.sql_binding(path) else {
            self.status = "Choose a data source for this file (above the editor)".into();
            return;
        };
        let Some(source) = self.source(&binding.source).cloned() else {
            return;
        };
        let dialect = source.driver.dialect();
        if pending.statements.is_empty() {
            self.status = "Nothing to execute here".into();
            return;
        }
        if self.sql.files.get(path).is_some_and(SqlFile::is_running) {
            self.status = "A run is in progress (Ctrl+F2 cancels it)".into();
            return;
        }
        // A plain EXPLAIN runs nothing.
        if source.read_only && pending.explain != Some(false) {
            if let Some(refused) = pending
                .statements
                .iter()
                .find(|sql| !analysis::is_read_only(sql, dialect))
            {
                let keyword = analysis::first_keyword(refused, dialect)
                    .unwrap_or_default()
                    .to_uppercase();
                let message = format!("{} is read-only: {keyword} was not run", source.name);
                let file = self.sql.file(path);
                file.log(LogKind::Error, Some(refused.clone()), message.clone());
                file.panel_open = true;
                file.view = ResultView::Output;
                self.status = message;
                return;
            }
        }
        if pending.explain == Some(true) && !pending.confirmed {
            self.sql.file(path).prompt = Some(SqlPrompt::Analyze { pending });
            return;
        }
        if !pending.confirmed && pending.explain.is_none() {
            let unbounded = pending.statements.iter().find_map(|sql| {
                analysis::unbounded_write(sql, dialect).map(|verb| (verb, sql.clone()))
            });
            if let Some((verb, statement)) = unbounded {
                self.sql.file(path).prompt = Some(SqlPrompt::Unbounded {
                    verb,
                    statement,
                    pending,
                });
                return;
            }
            pending.confirmed = true;
        }
        // Parameters, with anonymous ones numbered across the statements.
        let mut anonymous = 0;
        let found: Vec<Vec<params::Parameter>> = pending
            .statements
            .iter()
            .map(|sql| {
                let mut found = params::parameters(sql, dialect);
                for parameter in &mut found {
                    if parameter.key.starts_with('?') {
                        anonymous += 1;
                        parameter.key = format!("?{anonymous}");
                    }
                }
                found
            })
            .collect();
        let values = match pending.values.clone() {
            Some(values) => values,
            None => {
                let all: Vec<params::Parameter> = found.iter().flatten().cloned().collect();
                let keys = params::distinct_keys(&all);
                if !keys.is_empty() {
                    let values = keys
                        .iter()
                        .map(|key| self.sql.param_values.get(key).cloned().unwrap_or_default())
                        .collect();
                    self.sql.file(path).prompt = Some(SqlPrompt::Parameters {
                        keys,
                        values,
                        pending,
                    });
                    return;
                }
                BTreeMap::new()
            }
        };
        let statements: Vec<String> = pending
            .statements
            .iter()
            .zip(&found)
            .map(|(sql, found)| params::substitute(sql, found, &values))
            .collect();
        self.sql.param_values.extend(values);
        self.start_run(
            path,
            &source,
            binding.schema,
            statements,
            pending.explain,
            None,
        );
    }

    /// Fetch More: reads on from the result left open on the server (L-17);
    /// a result closed since (another statement ran) runs its query again
    /// and reads as many rows more, into the same tab — only a statement
    /// that reads runs again.
    pub(crate) fn fetch_more(&mut self, path: &Path, id: u64) {
        let limit = self.sql.max_rows;
        if let Some(file) = self.sql.files.get_mut(path) {
            let worker = file.worker.as_ref();
            if let Some(tab) = file
                .results
                .iter_mut()
                .find(|tab| tab.id == id && !tab.complete && tab.cursor.is_some())
            {
                if tab.fetching {
                    return;
                }
                let run = tab.cursor.unwrap_or_default();
                if worker.is_some_and(|worker| worker.send(Command::FetchMore { run, rows: limit }))
                {
                    tab.fetching = true;
                    return;
                }
                tab.cursor = None;
            }
        }
        let Some(binding) = self.sql_binding(path) else {
            return;
        };
        let Some(source) = self.source(&binding.source).cloned() else {
            return;
        };
        let limit = self.sql.max_rows;
        let Some(file) = self.sql.files.get(path) else {
            return;
        };
        if file.is_running() {
            self.status = "A run is in progress (Ctrl+F2 cancels it)".into();
            return;
        }
        let Some(tab) = file
            .result(id)
            .filter(|tab| !tab.complete && tab.plan.is_none())
        else {
            return;
        };
        if !analysis::is_read_only(&tab.sql, source.driver.dialect()) {
            self.status = "Only a query that reads can run again: this one changes data".into();
            return;
        }
        let rows = tab.rows.len() as u64 + limit;
        let sql = tab.sql.clone();
        self.start_run(
            path,
            &source,
            binding.schema,
            vec![sql],
            None,
            Some((id, rows)),
        );
    }

    fn start_run(
        &mut self,
        path: &Path,
        source: &DataSource,
        schema: Option<String>,
        statements: Vec<String>,
        explain: Option<bool>,
        refetch: Option<(u64, u64)>,
    ) {
        let id = self.sql.next();
        let max_rows = refetch.map_or(self.sql.max_rows, |(_, rows)| rows);
        let (root, secrets) = (self.root.clone(), self.secrets.clone());
        let file = self.sql.file(path);
        let failed = matches!(file.link, Some(Link::Failed(_)));
        if file.worker_source.as_deref() != Some(source.id.as_str()) || failed {
            file.close_worker();
        }
        if file.worker.is_none() {
            file.worker = Some(Worker::console(source.clone(), root, secrets));
            file.worker_source = Some(source.id.clone());
            file.link = Some(Link::Connecting);
            file.log(
                LogKind::Info,
                None,
                format!("Connecting to {}…", source.name),
            );
        }
        if refetch.is_none() {
            file.results.retain(|tab| tab.pinned);
            if !matches!(file.view, ResultView::Result(id) if file.result(id).is_some()) {
                file.view = ResultView::Output;
            }
        }
        file.panel_open = true;
        let manual = file.manual;
        file.run = Some(RunState {
            id,
            statements: statements.clone(),
            done: 0,
            started: Instant::now(),
            source: source.id.clone(),
            results: 0,
            changed_catalog: false,
            explain,
            refetch: refetch.map(|(tab, _)| tab),
        });
        let command = match explain {
            Some(analyze) => Command::Explain {
                run: id,
                sql: statements.into_iter().next().unwrap_or_default(),
                schema,
                analyze,
            },
            None => Command::Run {
                run: id,
                statements,
                schema,
                max_rows,
                manual,
            },
        };
        let sent = file
            .worker
            .as_ref()
            .is_some_and(|worker| worker.send(command));
        if !sent {
            file.close_worker();
            file.log(LogKind::Error, None, "The connection was closed; run again");
        }
    }

    /// Cancels the run of `path`; whether one was running.
    pub(crate) fn cancel_sql(&mut self, path: &Path) -> bool {
        let Some(file) = self.sql.files.get_mut(path) else {
            return false;
        };
        let (Some(run), Some(worker)) = (&file.run, &file.worker) else {
            return false;
        };
        worker.cancel_run(run.id);
        file.log(LogKind::Info, None, "Cancelling…");
        true
    }

    /// Commit or Rollback of a manual transaction (16.5).
    pub(crate) fn end_transaction(&mut self, path: &Path, commit: bool) {
        let Some(file) = self.sql.files.get_mut(path) else {
            return;
        };
        let Some(worker) = &file.worker else {
            return;
        };
        let (command, label) = if commit {
            (Command::Commit, "Committed")
        } else {
            (Command::Rollback, "Rolled back")
        };
        if worker.send(command) {
            file.pending_transaction = Some(label);
        }
    }

    /// Closes the connections of SQL files no longer open in the editor.
    pub(crate) fn retain_sql_files(&mut self, open: impl Fn(&Path) -> bool) {
        let closed: Vec<PathBuf> = self
            .sql
            .files
            .keys()
            .filter(|path| !open(path))
            .cloned()
            .collect();
        for path in closed {
            if let Some(mut file) = self.sql.files.remove(&path) {
                file.close_worker();
            }
        }
    }

    /// Forgets what pointed at a removed data source.
    pub(super) fn forget_sql_source(&mut self, id: &str) {
        let before = self.sql.bindings.len();
        self.sql.bindings.retain(|_, binding| binding.source != id);
        if self.sql.bindings.len() != before {
            self.sql.save_bindings();
        }
        for file in self.sql.files.values_mut() {
            if file.worker_source.as_deref() == Some(id) {
                file.close_worker();
            }
        }
    }

    pub(super) fn poll_sql(&mut self) {
        let mut events = Vec::new();
        for (path, file) in &self.sql.files {
            if let Some(worker) = &file.worker {
                while let Ok(event) = worker.events.try_recv() {
                    events.push((path.clone(), event));
                }
            }
        }
        for (path, event) in events {
            self.handle_sql(&path, event);
        }
    }

    fn handle_sql(&mut self, path: &Path, event: Event) {
        let source = self
            .sql
            .files
            .get(path)
            .and_then(|file| file.worker_source.clone())
            .and_then(|id| self.source(&id).cloned());
        let name = source.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let dialect = source
            .as_ref()
            .map(|s| s.driver.dialect())
            .unwrap_or_default();
        match event {
            Event::Connected(Ok(version)) => {
                let file = self.sql.file(path);
                file.link = Some(Link::Connected(version.clone()));
                file.log(
                    LogKind::Info,
                    None,
                    format!("Connected to {name} ({version})"),
                );
            }
            Event::Connected(Err(error)) => {
                self.status = format!("{name}: {error}");
                let file = self.sql.file(path);
                file.log(LogKind::Error, None, format!("Could not connect: {error}"));
                file.close_worker();
                file.link = Some(Link::Failed(error));
                file.view = ResultView::Output;
            }
            Event::Lost(error) => {
                self.status = format!("{name}: {error}");
                let file = self.sql.file(path);
                file.log(LogKind::Error, None, format!("Disconnected: {error}"));
                file.close_worker();
                file.link = Some(Link::Failed(error));
                file.view = ResultView::Output;
            }
            Event::Statement {
                run,
                index,
                outcome,
                elapsed,
                held,
            } => {
                let next = self.sql.next();
                let file = self.sql.file(path);
                let Some(state) = file.run.as_mut().filter(|state| state.id == run) else {
                    return;
                };
                let sql = state.statements.get(index).cloned().unwrap_or_default();
                let source_id = state.source.clone();
                state.done = index + 1;
                let summary = match outcome {
                    Ok(ExecResult::Rows {
                        columns,
                        rows,
                        total,
                    }) if state.refetch.is_some() => {
                        // Fetch More: the same tab, with more rows; not a
                        // new entry of the history.
                        let target = state.refetch;
                        let count = rows.len() as u64;
                        let complete = total.is_some();
                        if let Some(tab) =
                            file.results.iter_mut().find(|tab| Some(tab.id) == target)
                        {
                            tab.columns = columns;
                            tab.rows = rows;
                            tab.complete = complete;
                            tab.cursor = held.then_some(run);
                            tab.elapsed = elapsed;
                        }
                        let fetched = if complete {
                            plural(count, "row", "rows")
                        } else {
                            format!("the first {count} rows")
                        };
                        file.log(
                            LogKind::Statement,
                            Some(sql),
                            format!("Fetched {fetched} in {}", millis(elapsed)),
                        );
                        return;
                    }
                    Ok(ExecResult::Rows {
                        columns,
                        rows,
                        total,
                    }) => {
                        let complete = total.is_some();
                        let count = rows.len() as u64;
                        let summary = if complete {
                            plural(count, "row", "rows")
                        } else {
                            format!("first {count} rows (more not fetched)")
                        };
                        state.results += 1;
                        let first = state.results == 1;
                        let title = result_title(&sql, dialect, file.results.len() + 1);
                        file.results.push(ResultTab {
                            id: next,
                            title,
                            sql: sql.clone(),
                            columns,
                            rows,
                            complete,
                            cursor: held.then_some(run),
                            fetching: false,
                            elapsed,
                            pinned: false,
                            grid: DataGridState::new(),
                            plan: None,
                            diagram: false,
                        });
                        if first {
                            file.view = ResultView::Result(next);
                        }
                        file.log(
                            LogKind::Statement,
                            Some(sql.clone()),
                            format!("{summary} in {}", millis(elapsed)),
                        );
                        summary
                    }
                    Ok(ExecResult::Affected { count, .. }) => {
                        if changes_catalog(&sql, dialect) {
                            state.changed_catalog = true;
                        }
                        let summary = format!("{} affected", plural(count, "row", "rows"));
                        file.log(
                            LogKind::Statement,
                            Some(sql.clone()),
                            format!("{summary} in {}", millis(elapsed)),
                        );
                        summary
                    }
                    Err(error) => {
                        file.log(LogKind::Error, Some(sql.clone()), error.clone());
                        file.view = ResultView::Output;
                        format!("error: {error}")
                    }
                };
                self.sql
                    .push_history(&source_id, HistoryEntry::now(&sql, elapsed, summary));
            }
            Event::More {
                run,
                outcome,
                elapsed,
            } => {
                let file = self.sql.file(path);
                let Some(tab) = file.results.iter_mut().find(|tab| tab.cursor == Some(run)) else {
                    return;
                };
                tab.fetching = false;
                let sql = tab.sql.clone();
                match outcome {
                    Ok((rows, last)) => {
                        let count = rows.len() as u64;
                        tab.rows.extend(rows);
                        if last {
                            tab.complete = true;
                            tab.cursor = None;
                        }
                        let total = tab.rows.len() as u64;
                        let message = format!(
                            "Fetched {} more ({total} in all{}) in {}",
                            plural(count, "row", "rows"),
                            if last { ", every row" } else { "" },
                            millis(elapsed)
                        );
                        file.log(LogKind::Statement, Some(sql), message);
                    }
                    Err(error) => {
                        tab.cursor = None;
                        file.log(LogKind::Error, Some(sql), error);
                    }
                }
            }
            Event::Released { run } => {
                let file = self.sql.file(path);
                for tab in file
                    .results
                    .iter_mut()
                    .filter(|tab| tab.cursor == Some(run))
                {
                    tab.cursor = None;
                    tab.fetching = false;
                }
            }
            Event::RunDone {
                run,
                cancelled,
                in_transaction,
            } => {
                let file = self.sql.file(path);
                let Some(state) = file.run.take_if(|state| state.id == run) else {
                    return;
                };
                file.in_transaction = in_transaction;
                let total = state.statements.len();
                let elapsed = state.started.elapsed();
                if cancelled {
                    file.log(LogKind::Info, None, "Cancelled");
                } else if total > 1 {
                    file.log(
                        LogKind::Info,
                        None,
                        format!(
                            "{} of {total} statements in {}",
                            state.done,
                            millis(elapsed)
                        ),
                    );
                }
                self.sql.save_history(&state.source);
                if state.changed_catalog && self.is_connected(&state.source) {
                    self.refresh_source(&state.source);
                }
            }
            Event::Plan {
                run,
                result,
                elapsed,
            } => {
                let next = self.sql.next();
                let file = self.sql.file(path);
                let Some(state) = file.run.take_if(|state| state.id == run) else {
                    return;
                };
                let sql = state.statements.first().cloned().unwrap_or_default();
                let analyze = state.explain == Some(true);
                match result {
                    Ok(plan) => {
                        let nodes = plan.root.walk().len();
                        let mut message = format!(
                            "{} of {} in {}",
                            if plan.analyzed {
                                "Analyzed plan"
                            } else {
                                "Plan"
                            },
                            plural(nodes as u64, "node", "nodes"),
                            millis(elapsed)
                        );
                        if let Some(note) = &plan.note {
                            message.push_str(&format!(" ({note})"));
                        }
                        file.log(LogKind::Statement, Some(sql.clone()), message);
                        file.results.push(ResultTab {
                            id: next,
                            title: if analyze { "Plan (analyze)" } else { "Plan" }.into(),
                            sql,
                            columns: Vec::new(),
                            rows: Vec::new(),
                            complete: true,
                            cursor: None,
                            fetching: false,
                            elapsed,
                            pinned: false,
                            grid: DataGridState::new(),
                            plan: Some(plan),
                            diagram: false,
                        });
                        file.view = ResultView::Result(next);
                    }
                    Err(error) => {
                        file.log(LogKind::Error, Some(sql), error);
                        file.view = ResultView::Output;
                    }
                }
            }
            Event::Transaction(result) => {
                let file = self.sql.file(path);
                let label = file.pending_transaction.take().unwrap_or("Done");
                match result {
                    Ok(open) => {
                        file.in_transaction = open;
                        file.log(LogKind::Info, None, label);
                    }
                    Err(error) => {
                        file.log(LogKind::Error, None, error);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_titles_name_the_table() {
        let lite = Dialect::Standard;
        assert_eq!(
            result_title("SELECT * FROM users WHERE id = 1", lite, 1),
            "users"
        );
        assert_eq!(
            result_title("select * from app.\"Order Lines\" o", lite, 1),
            "Order Lines"
        );
        assert_eq!(
            result_title("SELECT (SELECT 1 FROM x), a FROM main.t", lite, 1),
            "t",
            "the FROM of the query, not of a subquery"
        );
        assert_eq!(result_title("SELECT 1", lite, 3), "Result 3");
        assert_eq!(
            result_title("SELECT * FROM `orders`", Dialect::MySql, 1),
            "orders"
        );
    }

    #[test]
    fn a_close_waits_for_every_transaction_and_stops_on_a_failure() {
        let mut files = SqlFiles::new(None);
        let (a, b) = (PathBuf::from("/a.sql"), PathBuf::from("/b.sql"));
        files.file(&a).in_transaction = true;
        files.file(&b).in_transaction = true;
        assert_eq!(
            files.open_transactions([b.as_path(), a.as_path(), Path::new("/c.sql")]),
            [a.clone(), b.clone()]
        );
        let guard = CloseGuard {
            paths: vec![a.clone(), b.clone()],
            then: GuardedClose::Home,
            ending: Some(true),
        };
        files.file(&a).pending_transaction = Some("Committed");
        files.file(&b).pending_transaction = Some("Committed");
        assert_eq!(files.guard_progress(&guard), GuardProgress::Waiting);
        // a committed, b failed (still open, nothing pending).
        files.file(&a).pending_transaction = None;
        files.file(&a).in_transaction = false;
        assert_eq!(files.guard_progress(&guard), GuardProgress::Waiting);
        files.file(&b).pending_transaction = None;
        assert_eq!(files.guard_progress(&guard), GuardProgress::Failed);
        files.file(&b).in_transaction = false;
        assert_eq!(files.guard_progress(&guard), GuardProgress::Done);
        // A file closed meanwhile does not hold the close.
        files.files.remove(&b);
        assert_eq!(files.guard_progress(&guard), GuardProgress::Done);
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(millis(Duration::from_micros(2500)), "2.5 ms");
        assert_eq!(millis(Duration::from_millis(340)), "340 ms");
        assert_eq!(millis(Duration::from_millis(12_300)), "12.3 s");
    }
}
