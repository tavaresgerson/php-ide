//! Request tabs (19.3): a request file open in place of the editor, its
//! edits (saved with Ctrl+S and when the tab closes, as the IDE never
//! loses a change), and Send (Ctrl+Enter) in a thread per request (D9),
//! with Cancel; the request's scripts, assertions and tests run with it
//! (Phase 20, `phpide_http::exec`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use phpide_http::client::{self, CancelToken, Options, Response, WireRequest};
use phpide_http::collection::{Collection, File, Format};
use phpide_http::config::Preferences;
use phpide_http::cookies::CookieJar;
use phpide_http::exec::{self, Session};
use phpide_http::json::{self, Json};
use phpide_http::model::{Example, Request};
use phpide_http::oauth2::{self, Token};
use phpide_http::prepare::{self, Context};
use phpide_http::script::{Check, LogLine, ScriptError};
use phpide_http::vars::Vars;

use super::body_view::{self, TextDoc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Section {
    #[default]
    Params,
    Body,
    Headers,
    Auth,
    Vars,
    Script,
    Assert,
    Tests,
    Settings,
    Docs,
    /// Responses saved with the request.
    Examples,
}

impl Section {
    pub const ALL: [Section; 11] = [
        Section::Params,
        Section::Body,
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Script,
        Section::Assert,
        Section::Tests,
        Section::Settings,
        Section::Docs,
        Section::Examples,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Params => "Params",
            Section::Body => "Body",
            Section::Headers => "Headers",
            Section::Auth => "Auth",
            Section::Vars => "Vars",
            Section::Script => "Script",
            Section::Assert => "Assert",
            Section::Tests => "Tests",
            Section::Settings => "Settings",
            Section::Docs => "Docs",
            Section::Examples => "Examples",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ResponseSection {
    #[default]
    Body,
    Headers,
    Cookies,
    Tests,
    Timeline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BodyView {
    #[default]
    Pretty,
    Raw,
    Tree,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyKind {
    Empty,
    Json,
    Xml,
    Html,
    Text,
    Image,
    Binary,
}

/// The largest body read into the JSON tree and pretty-printed from it at
/// once; larger JSON is re-indented as text and read into the tree when
/// the Tree opens (L-26).
pub(crate) const MAX_SHOWN: usize = 2 << 20;
/// Bodies larger than this go to a temporary file (L-26); the views read
/// it a page at a time.
pub(crate) const SPILL_AFTER: usize = 64 << 20;

/// A finished exchange, ready to show; what takes time (formatting, the
/// line index, decoding an image) is done here, in the request's thread.
pub(crate) struct Exchange {
    pub response: Response,
    /// The request as sent (auth and token included).
    pub sent: WireRequest,
    pub kind: BodyKind,
    /// The body as text — all of it, or the page shown of a body kept in a
    /// file — and pretty-printed for its type.
    pub raw: TextDoc,
    pub pretty: TextDoc,
    pub json: Option<Json>,
    /// JSON too large to read into the tree with the response: read when
    /// the Tree opens.
    pub json_later: bool,
    pub json_job: Option<mpsc::Receiver<Result<Json, String>>>,
    pub json_error: Option<String>,
    /// The tree's rows, for the open paths' signature.
    pub tree_rows: Option<(u64, Arc<Vec<body_view::FlatRow>>)>,
    /// Decoded for the preview (the texture is made on the UI thread).
    pub decoded: Vec<(eframe::egui::ColorImage, Duration)>,
    /// The frames made into textures (an animated GIF has several), each
    /// with how long it shows.
    pub frames: Vec<(eframe::egui::TextureHandle, Duration)>,
    /// When the animation started (the UI's clock).
    pub animation_start: Option<f64>,
    /// Why the image has no preview.
    pub image_failed: Option<String>,
    /// The search of a large text.
    pub search: body_view::Search,
    /// A body kept in a file: its pages.
    pub pages: Option<body_view::Pages>,
    /// Its JSON indented into another file (made in a thread when Pretty
    /// first shows), and its pages.
    pub pretty_pages: Option<body_view::Pages>,
    pub pretty_job: Option<mpsc::Receiver<Option<Arc<phpide_http::client::TempBody>>>>,
    /// The body in a file is not JSON to indent.
    pub pretty_failed: bool,
}

impl Exchange {
    pub fn new(response: Response, sent: WireRequest) -> Exchange {
        let complete = response.body_complete();
        let ct = response.content_type().to_ascii_lowercase();
        let pages = response.body_file.clone().map(body_view::Pages::new);
        // The text: all of the body, or the first page of the file.
        let bytes: std::borrow::Cow<[u8]> = match &pages {
            Some(p) => body_view::read_page(&p.file, 0)
                .map(|(_, t)| std::borrow::Cow::Owned(t.into_bytes()))
                .unwrap_or(std::borrow::Cow::Borrowed(&response.body)),
            None => std::borrow::Cow::Borrowed(&response.body),
        };
        let raw = String::from_utf8_lossy(&bytes).into_owned();
        let looks_json = ct.contains("json") || raw.trim_start().starts_with(['{', '[']);
        let small = complete && response.body.len() <= MAX_SHOWN;
        let json = (small && looks_json)
            .then(|| json::parse(raw.trim()).ok())
            .flatten();
        let large_json = (complete && !small && looks_json)
            .then(|| json::reindent(&raw))
            .flatten();
        let svg = body_view::is_svg(&ct, &response.body);
        let image = ct.starts_with("image/") || svg || body_view::sniff_image(&response.body);
        let utf8 = match std::str::from_utf8(&bytes) {
            Ok(_) => true,
            // A page may end inside a character.
            Err(e) => e.error_len().is_none(),
        };
        let kind = if response.body_size() == 0 {
            BodyKind::Empty
        } else if json.is_some() || large_json.is_some() || (!complete && looks_json) {
            // A body in a file that looks like JSON is indented when
            // Pretty shows it.
            BodyKind::Json
        } else if image {
            BodyKind::Image
        } else if ct.contains("html") {
            BodyKind::Html
        } else if ct.contains("xml") {
            BodyKind::Xml
        } else if utf8 || ct.starts_with("text/") {
            BodyKind::Text
        } else {
            BodyKind::Binary
        };
        let pretty = match (&json, large_json, kind) {
            (Some(v), _, _) => json::pretty(v),
            (None, Some(text), _) => text,
            (None, None, BodyKind::Xml | BodyKind::Html) if complete => {
                json::pretty_xml(&raw).unwrap_or_else(|| raw.clone())
            }
            (None, None, BodyKind::Image) if svg && complete => {
                json::pretty_xml(&raw).unwrap_or_else(|| raw.clone())
            }
            _ => raw.clone(),
        };
        let (decoded, image_failed) = if kind == BodyKind::Image {
            if complete {
                match body_view::decode_frames(&ct, &response.body) {
                    Ok(frames) => (frames, None),
                    Err(e) => (Vec::new(), Some(e)),
                }
            } else {
                (
                    Vec::new(),
                    Some("the image is too large to preview here".to_string()),
                )
            }
        } else {
            (Vec::new(), None)
        };
        let json_later = json.is_none() && kind == BodyKind::Json && complete;
        let same = pretty == raw;
        let raw = TextDoc::new(raw);
        let pretty = if same {
            raw.clone()
        } else {
            TextDoc::new(pretty)
        };
        Exchange {
            response,
            sent,
            kind,
            raw,
            pretty,
            json,
            json_later,
            json_job: None,
            json_error: None,
            tree_rows: None,
            decoded,
            frames: Vec::new(),
            animation_start: None,
            image_failed,
            search: body_view::Search::default(),
            pages,
            pretty_pages: None,
            pretty_job: None,
            pretty_failed: false,
        }
    }

    /// A page of the body in a file (or of its pretty form) was read: it is
    /// what the views show.
    pub fn show_page(&mut self, pretty: bool, text: String) {
        let doc = TextDoc::new(text);
        if pretty {
            self.pretty = doc;
        } else {
            if self.pretty_pages.is_none() {
                self.pretty = doc.clone();
            }
            self.raw = doc;
        }
    }

    /// A body in a file that reads as JSON: its pretty form, made in a
    /// thread.
    pub fn start_pretty(&mut self, ctx: &eframe::egui::Context) {
        let Some(file) = self.pages.as_ref().map(|p| p.file.clone()) else {
            return;
        };
        if self.pretty_pages.is_some() || self.pretty_job.is_some() || self.pretty_failed {
            return;
        }
        let looks_json = self.raw.text.trim_start().starts_with(['{', '['])
            || self
                .response
                .content_type()
                .to_ascii_lowercase()
                .contains("json");
        if !looks_json {
            self.pretty_failed = true;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("http-body-pretty".into())
            .spawn(move || {
                let made = phpide_http::body::reindent_file(&file, &|| false)
                    .ok()
                    .flatten();
                let _ = tx.send(made);
                ctx.request_repaint();
            });
        if spawned.is_ok() {
            self.pretty_job = Some(rx);
        }
    }

    /// The pretty form made: its first page is read.
    pub fn poll_pretty(&mut self, ctx: &eframe::egui::Context) {
        let Some(rx) = &self.pretty_job else { return };
        match rx.try_recv() {
            Ok(Some(file)) => {
                let mut pages = body_view::Pages::new(file);
                pages.open(0, ctx);
                self.pretty_pages = Some(pages);
                self.pretty_job = None;
            }
            Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                self.pretty_failed = true;
                self.pretty_job = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }
}

pub(crate) enum Outcome {
    Done(Box<Exchange>),
    Failed(String),
}

/// What the request's scripts, assertions and tests did in the last send.
#[derive(Debug, Clone, Default)]
pub(crate) struct Results {
    pub asserts: Vec<Check>,
    pub tests: Vec<Check>,
    pub logs: Vec<LogLine>,
    pub errors: Vec<ScriptError>,
}

impl Results {
    pub fn is_empty(&self) -> bool {
        self.asserts.is_empty()
            && self.tests.is_empty()
            && self.logs.is_empty()
            && self.errors.is_empty()
    }

    /// Passed and all checks (assertions and tests).
    pub fn score(&self) -> (usize, usize) {
        let all = self.asserts.iter().chain(&self.tests);
        let total = self.asserts.len() + self.tests.len();
        (all.filter(|c| c.passed).count(), total)
    }

    pub fn failed(&self) -> bool {
        let (passed, total) = self.score();
        passed < total || !self.errors.is_empty()
    }
}

struct JobResult {
    outcome: Result<Box<Exchange>, String>,
    results: Results,
    warnings: Vec<String>,
}

pub(crate) struct Running {
    rx: mpsc::Receiver<JobResult>,
    pub cancel: CancelToken,
    pub started: Instant,
}

pub(crate) struct RequestTab {
    pub id: u64,
    pub path: PathBuf,
    pub file: File<Request>,
    mtime: Option<SystemTime>,
    pub section: Section,
    pub response_section: ResponseSection,
    pub body_view: BodyView,
    pub running: Option<Running>,
    pub outcome: Option<Outcome>,
    /// The scripts, assertions and tests of the last send.
    pub results: Results,
    pub warnings: Vec<String>,
    /// Search in the response body.
    pub search: String,
    /// Open nodes of the JSON tree (by path).
    pub expanded: HashSet<String>,
    /// The response's headers in the data grid.
    pub headers_grid: crate::design::components::DataGridState,
    /// The GraphQL schema read by introspection (or why not).
    pub schema: Option<Result<Arc<phpide_http::graphql::Schema>, String>>,
    pub schema_job: Option<mpsc::Receiver<Result<phpide_http::graphql::Schema, String>>>,
    /// Where the schema came from: introspection, a file, kept from an
    /// earlier session (L-31).
    pub schema_origin: String,
    /// Load Schema from File…'s chooser.
    pub schema_file: super::dialogs::Picker,
    /// Save errors and other notes.
    pub status: String,
    /// The example open in the Examples section.
    pub example: Option<usize>,
    /// Asking whether to delete this example.
    pub confirm_delete_example: Option<usize>,
    /// What the request inherits, read again now and then.
    context: Option<(Instant, Option<String>, Context)>,
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl RequestTab {
    pub fn title(&self) -> String {
        if self.file.value.name.trim().is_empty() {
            self.path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            self.file.value.name.clone()
        }
    }

    pub fn dirty(&self) -> bool {
        self.file.is_modified()
    }

    /// Writes the edits (nothing when there are none).
    pub fn save(&mut self) -> Result<bool, String> {
        let saved = self
            .file
            .save(&self.path)
            .map_err(|e| format!("Could not save {}: {e}", self.path.display()))?;
        self.mtime = mtime(&self.path);
        self.context = None;
        Ok(saved)
    }

    /// The context (folders, collection, environment) for `environment`,
    /// read again every few seconds.
    pub fn context(
        &mut self,
        collection: &Collection,
        environment: Option<&str>,
        secrets: &phpide_http::secrets::Secrets,
    ) -> &Context {
        let stale = match &self.context {
            Some((at, env, _)) => {
                at.elapsed() > Duration::from_secs(3) || env.as_deref() != environment
            }
            None => true,
        };
        if stale {
            let ctx = Context::load(collection, &self.path, environment, secrets);
            self.context = Some((Instant::now(), environment.map(str::to_string), ctx));
        }
        &self.context.as_ref().expect("context just set").2
    }

    /// Writes the examples alone (the request's other edits stay unsaved).
    pub fn save_examples(&mut self, examples: Vec<Example>) -> Result<(), String> {
        self.file
            .save_part(&self.path, move |r| r.examples = examples.clone())
            .map_err(|e| format!("Could not save {}: {e}", self.path.display()))?;
        self.mtime = mtime(&self.path);
        Ok(())
    }

    pub fn forget_context(&mut self) {
        self.context = None;
    }

    pub fn cancel(&mut self) {
        if let Some(running) = &self.running {
            running.cancel.cancel();
        }
    }
}

#[derive(Default)]
pub(crate) struct RequestTabs {
    pub tabs: Vec<RequestTab>,
    /// The tab shown instead of the editor.
    pub active: Option<usize>,
    next_id: u64,
    /// File tab active when the request was shown: switching to another
    /// file tab hides the request.
    shown_over: Option<Option<u64>>,
}

impl RequestTabs {
    /// Opens the request at `path` (or the tab it already has).
    pub fn open(&mut self, path: &Path, format: Format) -> Result<usize, String> {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            return Ok(i);
        }
        let file = File::<Request>::open(format, path)
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        self.next_id += 1;
        self.tabs.push(RequestTab {
            id: self.next_id,
            path: path.to_path_buf(),
            file,
            mtime: mtime(path),
            section: Section::default(),
            response_section: ResponseSection::default(),
            body_view: BodyView::default(),
            running: None,
            outcome: None,
            results: Results::default(),
            warnings: Vec::new(),
            search: String::new(),
            expanded: HashSet::new(),
            headers_grid: crate::design::components::DataGridState::new(),
            schema: None,
            schema_job: None,
            schema_origin: String::new(),
            schema_file: Default::default(),
            status: String::new(),
            example: None,
            confirm_delete_example: None,
            context: None,
        });
        Ok(self.tabs.len() - 1)
    }

    pub fn focus(&mut self, index: usize, active_buffer: Option<u64>) {
        if index < self.tabs.len() {
            self.active = Some(index);
            self.shown_over = Some(active_buffer);
        }
    }

    /// Another file tab chosen in the editor hides the request.
    pub fn follow_editor(&mut self, active_buffer: Option<u64>) {
        if self.active.is_some() && self.shown_over.is_some_and(|shown| shown != active_buffer) {
            self.active = None;
        }
    }

    /// Saves and closes; returns a save error (the tab stays then).
    pub fn close(&mut self, index: usize) -> Result<(), String> {
        let Some(tab) = self.tabs.get_mut(index) else {
            return Ok(());
        };
        tab.save()?;
        tab.cancel();
        self.tabs.remove(index);
        self.active = match self.active {
            Some(a) if a == index => {
                if self.tabs.is_empty() {
                    None
                } else {
                    Some(index.min(self.tabs.len() - 1))
                }
            }
            Some(a) if a > index => Some(a - 1),
            other => other,
        };
        Ok(())
    }

    /// Saves every tab with edits; returns the errors.
    pub fn save_all(&mut self) -> Vec<String> {
        self.tabs
            .iter_mut()
            .filter_map(|t| t.save().err())
            .collect()
    }

    #[cfg(test)]
    pub fn active_tab(&self) -> Option<&RequestTab> {
        self.active.and_then(|i| self.tabs.get(i))
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut RequestTab> {
        self.active.and_then(|i| self.tabs.get_mut(i))
    }

    /// Files changed on disk: clean tabs read them again.
    pub fn reload_changed(&mut self) {
        for tab in &mut self.tabs {
            let now = mtime(&tab.path);
            if now != tab.mtime && !tab.dirty() {
                if let Ok(file) = File::<Request>::open(tab.file.format, &tab.path) {
                    tab.file = file;
                    tab.mtime = now;
                    tab.context = None;
                }
            }
        }
    }

    /// A file or folder renamed in the HTTP Client or the Project tree.
    pub fn on_moved(&mut self, from: &Path, to: &Path) {
        for tab in &mut self.tabs {
            if let Ok(rest) = tab.path.strip_prefix(from) {
                tab.path = if rest.as_os_str().is_empty() {
                    to.to_path_buf()
                } else {
                    to.join(rest)
                };
                // The file was written by the rename: read its new name.
                if !tab.dirty() {
                    if let Ok(file) = File::<Request>::open(tab.file.format, &tab.path) {
                        tab.file = file;
                    }
                }
                tab.mtime = mtime(&tab.path);
                tab.context = None;
            }
        }
    }

    /// Tabs of deleted files close (without saving).
    pub fn on_deleted(&mut self, deleted: &Path) {
        while let Some(i) = self.tabs.iter().position(|t| t.path.starts_with(deleted)) {
            self.tabs[i].cancel();
            self.tabs.remove(i);
            self.active = match self.active {
                Some(a) if a == i => None,
                Some(a) if a > i => Some(a - 1),
                other => other,
            };
        }
    }

    /// Takes finished requests; whether some still run.
    pub fn poll(&mut self) -> bool {
        let mut running = false;
        for tab in &mut self.tabs {
            if let Some(rx) = &tab.schema_job {
                match rx.try_recv() {
                    Ok(result) => {
                        if result.is_ok() {
                            tab.schema_origin = "introspection, kept for next time".into();
                        }
                        tab.schema = Some(result.map(Arc::new));
                        tab.schema_job = None;
                    }
                    Err(mpsc::TryRecvError::Empty) => running = true,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        tab.schema = Some(Err("The introspection stopped".into()));
                        tab.schema_job = None;
                    }
                }
            }
            let Some(job) = &tab.running else { continue };
            match job.rx.try_recv() {
                Ok(result) => {
                    tab.outcome = Some(match result.outcome {
                        Ok(exchange) => {
                            // Images open in the preview, the rest pretty.
                            tab.body_view = match exchange.kind {
                                BodyKind::Image => BodyView::Preview,
                                _ if tab.body_view == BodyView::Preview => BodyView::Pretty,
                                _ => tab.body_view,
                            };
                            Outcome::Done(exchange)
                        }
                        Err(e) => Outcome::Failed(e),
                    });
                    // A failed check or script shows itself.
                    if result.results.failed() {
                        tab.response_section = ResponseSection::Tests;
                    } else if tab.response_section == ResponseSection::Tests
                        && result.results.is_empty()
                    {
                        tab.response_section = ResponseSection::Body;
                    }
                    tab.results = result.results;
                    tab.warnings = result.warnings;
                    tab.expanded.clear();
                    tab.running = None;
                }
                Err(mpsc::TryRecvError::Empty) => running = true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    tab.outcome = Some(Outcome::Failed("The request stopped".into()));
                    tab.running = None;
                }
            }
        }
        running
    }
}

/// What a send needs from the HTTP Client state.
pub(crate) struct SendSetup {
    pub collection: Collection,
    pub environment: Option<String>,
    pub secrets: phpide_http::secrets::Secrets,
    pub cookies: Arc<Mutex<CookieJar>>,
    /// Runtime variables, environment values set by scripts, tokens.
    pub session: Arc<Mutex<Session>>,
    pub verify_tls: bool,
    /// The IDE's transport preferences (proxy, CA, certificates, version).
    pub prefs: Preferences,
    /// Bodies larger than this go to a temporary file.
    pub spill_after: usize,
    /// Where an MFA code is asked for.
    pub mfa: super::mfa::Asks,
}

/// The request of a tab prepared for sending (or why it cannot be).
pub(crate) fn prepare_tab(
    tab: &mut RequestTab,
    setup: &SendSetup,
) -> Result<(prepare::Prepared, Vars), String> {
    let request = tab.file.value.clone();
    let mut ctx = tab
        .context(
            &setup.collection,
            setup.environment.as_deref(),
            &setup.secrets,
        )
        .clone();
    if let Ok(session) = setup.session.lock() {
        session.apply(
            &mut ctx,
            &setup.collection.root,
            setup.environment.as_deref().unwrap_or_default(),
        );
    }
    let vars = ctx.vars(&request);
    let prepared = prepare::prepare(&request, &ctx, &vars)?;
    Ok((prepared, vars))
}

/// Starts sending the tab's request in a thread: its scripts, auth,
/// send, assertions and tests.
pub(crate) fn send(tab: &mut RequestTab, setup: SendSetup) {
    if tab.running.is_some() {
        return;
    }
    let request = tab.file.value.clone();
    let path = tab.path.clone();
    let ctx = tab
        .context(
            &setup.collection,
            setup.environment.as_deref(),
            &setup.secrets,
        )
        .clone();
    let cancel = CancelToken::new();
    let (tx, rx) = mpsc::channel();
    let job_cancel = cancel.clone();
    let failed = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("http-request".into())
        .spawn(move || {
            // A failure in a script engine or the transport ends the send
            // with its message (32.2), and leaves no crash report.
            let sent = phpide_core::diag::recover(move || {
                send_now(request, path, ctx, setup, job_cancel, tx)
            });
            if let Err(message) = sent {
                let _ = failed.send(JobResult {
                    outcome: Err(format!("The request failed: {message}")),
                    results: Results::default(),
                    warnings: Vec::new(),
                });
            }
        });
    match spawned {
        Ok(_) => {
            tab.running = Some(Running {
                rx,
                cancel,
                started: Instant::now(),
            });
        }
        Err(e) => tab.outcome = Some(Outcome::Failed(format!("Could not start the request: {e}"))),
    }
}

/// Sends a request on the current thread: scripts, auth, send,
/// assertions and tests; the result goes to `tx`.
fn send_now(
    request: Request,
    path: PathBuf,
    ctx: Context,
    setup: SendSetup,
    job_cancel: CancelToken,
    tx: mpsc::Sender<JobResult>,
) {
    let open = |url: &str| crate::services::desktop::open_url(url);
    let run = exec::Setup {
        collection: &setup.collection,
        environment: setup.environment.as_deref(),
        flow: exec::script_flow(&setup.collection.root, setup.collection.format),
        options: options(&setup.prefs, setup.verify_tls, setup.spill_after),
        jar: &setup.cookies,
        session: &setup.session,
        cancel: &job_cancel,
        open_url: &open,
        runner: false,
        iteration: None,
    };
    // A role with MFA asks for its code in the IDE's dialog.
    let mfa = setup.mfa.prompt(job_cancel.clone());
    let e = phpide_http::aws::with_mfa_prompt(mfa, || exec::execute(&request, &path, &ctx, &run));
    let outcome = match (e.response, e.sent) {
        (Some(response), Some(sent)) => Ok(Box::new(Exchange::new(response, sent))),
        _ if e.skipped => Err("Not sent: a script skipped the request".into()),
        _ => Err(e.error.unwrap_or_else(|| "The request was not sent".into())),
    };
    let _ = tx.send(JobResult {
        outcome,
        results: Results {
            asserts: e.asserts,
            tests: e.tests,
            logs: e.logs,
            errors: e.script_errors,
        },
        warnings: e.warnings,
    });
}

/// Reads the GraphQL schema of the tab's endpoint by introspection: the
/// request as it would be sent (URL, headers, auth), with the
/// introspection query as its body.
pub(crate) fn fetch_schema(tab: &mut RequestTab, setup: SendSetup) {
    if tab.schema_job.is_some() {
        return;
    }
    let (prepared, vars) = match prepare_tab(tab, &setup) {
        Ok(p) => p,
        Err(e) => {
            tab.schema = Some(Err(e));
            return;
        }
    };
    let options = match transport(&setup, &vars, prepared.http_version) {
        Ok(o) => o,
        Err(e) => {
            tab.schema = Some(Err(e));
            return;
        }
    };
    let mut wire = prepared.wire;
    wire.method = "POST".into();
    wire.set_header("Content-Type", "application/json");
    wire.body = serde_json::json!({ "query": phpide_http::graphql::INTROSPECTION_QUERY })
        .to_string()
        .into_bytes();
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
    let options = Options {
        timeout: Some(Duration::from_secs(60)),
        ..options
    };
    let (tx, rx) = mpsc::channel();
    let jar = setup.cookies;
    // Kept for the collection and the endpoint (L-31).
    let root = setup.collection.root.clone();
    let url = tab.file.value.url.clone();
    std::thread::spawn(move || {
        let result = client::send(&wire, &options, Some(jar.as_ref()), &CancelToken::new())
            .map_err(|e| e.to_string())
            .and_then(|r| {
                if r.status >= 400 {
                    Err(format!("The server answered {} {}", r.status, r.reason))
                } else {
                    let schema = phpide_http::graphql::Schema::from_introspection(&r.body)?;
                    let text = String::from_utf8_lossy(&r.body);
                    let _ = super::graphql_cache::save(&root, &url, &text, "introspection");
                    Ok(schema)
                }
            });
        let _ = tx.send(result);
    });
    tab.schema = None;
    tab.schema_job = Some(rx);
}

/// The transport's options for the IDE's requests: the IDE's preferences
/// (proxy, CA and client certificates, HTTP version), TLS as set, the
/// IDE's User-Agent, and bodies of any size — beyond `spill_after`, in a
/// temporary file (L-26).
pub(crate) fn options(prefs: &Preferences, verify_tls: bool, spill_after: usize) -> Options {
    Options {
        user_agent: format!("PHP-IDE/{}", crate::VERSION),
        max_body: None,
        spill_after: Some(spill_after),
        ..prefs.options(verify_tls)
    }
}

/// The options for a request of `setup`'s collection: the IDE's, then the
/// collection's version, proxy and client certificates, then the request's
/// version.
pub(crate) fn transport(
    setup: &SendSetup,
    vars: &Vars,
    version: Option<phpide_http::client::HttpVersion>,
) -> Result<Options, String> {
    let mut options = options(&setup.prefs, setup.verify_tls, setup.spill_after);
    let root = &setup.collection.root;
    let config = phpide_http::config::read(root, setup.collection.format);
    phpide_http::config::apply(&mut options, &config, root, vars, version)?;
    Ok(options)
}

/// Fetches an OAuth 2 token now ("Get Token"), in a thread.
pub(crate) fn fetch_token(
    cfg: phpide_http::model::OAuth2,
    options: Options,
) -> mpsc::Receiver<Result<Token, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let options = Options {
            timeout: Some(Duration::from_secs(60)),
            ..options
        };
        let cancel = CancelToken::new();
        let transport = |w: &WireRequest| client::send(w, &options, None, &cancel);
        let open = |url: &str| crate::services::desktop::open_url(url);
        let _ = tx.send(oauth2::fetch(&cfg, &open, &transport, &cancel));
    });
    rx
}
