//! Request tabs (19.3): a request file open in place of the editor, its
//! edits (saved with Ctrl+S and when the tab closes, as the IDE never
//! loses a change), and Send (Ctrl+Enter) in a thread per request (D9),
//! with Cancel.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use phpide_http::client::{self, CancelToken, Options, Response, WireRequest};
use phpide_http::collection::{Collection, File, Format};
use phpide_http::cookies::CookieJar;
use phpide_http::json::{self, Json};
use phpide_http::model::Request;
use phpide_http::oauth2::{self, Token};
use phpide_http::prepare::{self, Context};
use phpide_http::vars::Vars;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Section {
    #[default]
    Params,
    Body,
    Headers,
    Auth,
    Vars,
    Settings,
    Docs,
}

impl Section {
    pub const ALL: [Section; 7] = [
        Section::Params,
        Section::Body,
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Settings,
        Section::Docs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Params => "Params",
            Section::Body => "Body",
            Section::Headers => "Headers",
            Section::Auth => "Auth",
            Section::Vars => "Vars",
            Section::Settings => "Settings",
            Section::Docs => "Docs",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ResponseSection {
    #[default]
    Body,
    Headers,
    Cookies,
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

/// The largest body shown as text (the rest is saved to a file).
pub(crate) const MAX_SHOWN: usize = 2 << 20;

/// A finished exchange, ready to show.
pub(crate) struct Exchange {
    pub response: Response,
    /// The request as sent (auth and token included).
    pub sent: WireRequest,
    pub kind: BodyKind,
    pub raw: String,
    pub pretty: String,
    pub truncated: bool,
    pub json: Option<Json>,
    pub image: Option<eframe::egui::TextureHandle>,
    pub image_failed: bool,
}

impl Exchange {
    pub fn new(response: Response, sent: WireRequest) -> Exchange {
        let body = &response.body;
        let shown = &body[..body.len().min(MAX_SHOWN)];
        let truncated = body.len() > MAX_SHOWN;
        let ct = response.content_type().to_ascii_lowercase();
        let raw = String::from_utf8_lossy(shown).into_owned();
        let json = (!truncated
            && (ct.contains("json") || raw.trim_start().starts_with(['{', '['])))
        .then(|| json::parse(raw.trim()).ok())
        .flatten();
        let kind = if body.is_empty() {
            BodyKind::Empty
        } else if json.is_some() {
            BodyKind::Json
        } else if ct.starts_with("image/") {
            BodyKind::Image
        } else if ct.contains("html") {
            BodyKind::Html
        } else if ct.contains("xml") {
            BodyKind::Xml
        } else if std::str::from_utf8(shown).is_ok() || ct.starts_with("text/") {
            BodyKind::Text
        } else {
            BodyKind::Binary
        };
        let pretty = match (&json, kind) {
            (Some(v), _) => json::pretty(v),
            (None, BodyKind::Xml | BodyKind::Html) if !truncated => {
                json::pretty_xml(&raw).unwrap_or_else(|| raw.clone())
            }
            _ => raw.clone(),
        };
        Exchange {
            response,
            sent,
            kind,
            raw,
            pretty,
            truncated,
            json,
            image: None,
            image_failed: false,
        }
    }
}

pub(crate) enum Outcome {
    Done(Box<Exchange>),
    Failed(String),
}

struct JobResult {
    outcome: Result<Box<Exchange>, String>,
    token: Option<(String, Token)>,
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
    pub warnings: Vec<String>,
    /// Search in the response body.
    pub search: String,
    /// Open nodes of the JSON tree (by path).
    pub expanded: HashSet<String>,
    /// Save errors and other notes.
    pub status: String,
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
            warnings: Vec::new(),
            search: String::new(),
            expanded: HashSet::new(),
            status: String::new(),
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

    /// Finished requests; returns the OAuth 2 tokens they fetched.
    pub fn poll(&mut self) -> (bool, Vec<(String, Token)>) {
        let mut tokens = Vec::new();
        let mut running = false;
        for tab in &mut self.tabs {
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
                    tab.expanded.clear();
                    tokens.extend(result.token);
                    tab.running = None;
                }
                Err(mpsc::TryRecvError::Empty) => running = true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    tab.outcome = Some(Outcome::Failed("The request stopped".into()));
                    tab.running = None;
                }
            }
        }
        (running, tokens)
    }
}

/// What a send needs from the HTTP Client state.
pub(crate) struct SendSetup {
    pub collection: Collection,
    pub environment: Option<String>,
    pub secrets: phpide_http::secrets::Secrets,
    pub cookies: Arc<Mutex<CookieJar>>,
    pub tokens: std::collections::HashMap<String, Token>,
    pub verify_tls: bool,
}

/// The request of a tab prepared for sending (or why it cannot be).
pub(crate) fn prepare_tab(
    tab: &mut RequestTab,
    setup: &SendSetup,
) -> Result<(prepare::Prepared, Vars), String> {
    let request = tab.file.value.clone();
    let ctx = tab
        .context(
            &setup.collection,
            setup.environment.as_deref(),
            &setup.secrets,
        )
        .clone();
    let vars = ctx.vars(&request);
    let prepared = prepare::prepare(&request, &ctx, &vars)?;
    Ok((prepared, vars))
}

/// Starts sending the tab's request in a thread.
pub(crate) fn send(tab: &mut RequestTab, setup: SendSetup) {
    if tab.running.is_some() {
        return;
    }
    let (prepared, _) = match prepare_tab(tab, &setup) {
        Ok(p) => p,
        Err(e) => {
            tab.outcome = Some(Outcome::Failed(e));
            return;
        }
    };
    let mut options = prepared.options.clone();
    options.proxy = client::Proxy::from_env();
    options.verify_tls = setup.verify_tls;
    options.user_agent = format!("PHP-IDE/{}", crate::VERSION);
    let oauth = prepared.oauth2.clone().map(|cfg| {
        let key = oauth2::cache_key(&setup.collection.root, &cfg);
        let cached = setup.tokens.get(&key).filter(|t| !t.expired()).cloned();
        (cfg, key, cached)
    });
    let cancel = CancelToken::new();
    let (tx, rx) = mpsc::channel();
    let job_cancel = cancel.clone();
    let wire = prepared.wire;
    let jar = setup.cookies;
    let spawned = std::thread::Builder::new()
        .name("http-request".into())
        .spawn(move || {
            let _ = tx.send(run(wire, options, oauth, &jar, &job_cancel));
        });
    match spawned {
        Ok(_) => {
            tab.warnings = prepared.warnings;
            tab.running = Some(Running {
                rx,
                cancel,
                started: Instant::now(),
            });
        }
        Err(e) => tab.outcome = Some(Outcome::Failed(format!("Could not start the request: {e}"))),
    }
}

type OAuthJob = (phpide_http::model::OAuth2, String, Option<Token>);

fn run(
    mut wire: WireRequest,
    options: Options,
    oauth: Option<OAuthJob>,
    jar: &Mutex<CookieJar>,
    cancel: &CancelToken,
) -> JobResult {
    let mut fetched = None;
    if let Some((cfg, key, cached)) = oauth {
        let token = match cached {
            Some(token) => token,
            None => {
                let token_options = Options {
                    timeout: Some(Duration::from_secs(60)),
                    ..options.clone()
                };
                let transport = |w: &WireRequest| client::send(w, &token_options, None, cancel);
                let open = |url: &str| crate::services::desktop::open_url(url);
                match oauth2::fetch(&cfg, &open, &transport, cancel) {
                    Ok(token) => {
                        fetched = Some((key, token.clone()));
                        token
                    }
                    Err(e) => {
                        return JobResult {
                            outcome: Err(format!("OAuth 2: {e}")),
                            token: None,
                        }
                    }
                }
            }
        };
        oauth2::apply(&token, &cfg, &mut wire);
    }
    let outcome = client::send(&wire, &options, Some(jar), cancel)
        .map(|response| Box::new(Exchange::new(response, wire)))
        .map_err(|e| e.to_string());
    JobResult {
        outcome,
        token: fetched,
    }
}

/// Fetches an OAuth 2 token now ("Get Token"), in a thread.
pub(crate) fn fetch_token(
    cfg: phpide_http::model::OAuth2,
    verify_tls: bool,
) -> mpsc::Receiver<Result<Token, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let options = Options {
            timeout: Some(Duration::from_secs(60)),
            verify_tls,
            proxy: client::Proxy::from_env(),
            user_agent: format!("PHP-IDE/{}", crate::VERSION),
            ..Options::default()
        };
        let cancel = CancelToken::new();
        let transport = |w: &WireRequest| client::send(w, &options, None, &cancel);
        let open = |url: &str| crate::services::desktop::open_url(url);
        let _ = tx.send(oauth2::fetch(&cfg, &open, &transport, &cancel));
    });
    rx
}
