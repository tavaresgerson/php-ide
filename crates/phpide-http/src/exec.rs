//! A request's whole run (20.1–20.3), as Bruno does it: the pre-request
//! scripts (collection, folders, request) see and change the request
//! before its variables are replaced; then the auth, the send, and after
//! the response `vars:post-response`, the post-response scripts, the
//! assertions and the tests — in the collection's script flow (sandwich
//! or sequential).
//!
//! What scripts set (`bru.setVar`, `bru.setEnvVar`), the cookie jar, the
//! OAuth 2 tokens and "Verify TLS" live in a [`Session`] shared by the
//! IDE's sends and runs, a collection each, and kept between runs of the
//! IDE (L-27, [`crate::store`]); none of it is written to the collection,
//! except `bru.setEnvVar(name, value, { persist: true })`, which writes
//! the environment's file as Bruno does. While scripts run, an
//! [`ExecHost`] answers them: `bru.sendRequest`/axios/fetch through the
//! transport, `bru.runRequest`, `bru.cookies` (L-29).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::client::{self, CancelToken, Options, Response, WireRequest};
use crate::collection::{Collection, Format};
use crate::cookies::{Cookie, CookieJar};
use crate::globals::GlobalEnvironments;
use crate::model::*;
use crate::oauth2::{self, Token};
use crate::prepare::{self, Context};
use crate::script::{self, Check, Limits, LogLine, ScriptError, Source};
use crate::store::{Saved, Store};

/// The order of the collection's, folders' and request's scripts after
/// the response (before it, it is always collection → folders → request).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Flow {
    /// Request → folders → collection.
    #[default]
    Sandwich,
    /// Collection → folders → request.
    Sequential,
}

/// The collection's script flow (`scripts.flow` in `bruno.json`,
/// `extensions.bruno.scripts.flow` in `opencollection.yml`).
pub fn script_flow(root: &Path, format: Format) -> Flow {
    let flow = match format {
        Format::Bru => std::fs::read_to_string(root.join("bruno.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.pointer("/scripts/flow")?.as_str().map(str::to_string)),
        Format::Yaml => std::fs::read_to_string(root.join("opencollection.yml"))
            .ok()
            .and_then(|t| crate::yaml::parse(&t).ok())
            .and_then(|n| {
                n.at(&["extensions", "bruno", "scripts", "flow"])?
                    .as_str()
                    .map(str::to_string)
            }),
    };
    if flow.as_deref() == Some("sequential") {
        Flow::Sequential
    } else {
        Flow::Sandwich
    }
}

/// What the IDE's sends and runs share, by collection; with a [`Store`],
/// kept between runs of the IDE (each collection read the first time it
/// is used, written after each change).
#[derive(Debug, Default)]
pub struct Session {
    /// Runtime variables, by collection.
    runtime: HashMap<PathBuf, Map<String, Value>>,
    /// Environment values set (`Some`) or deleted (`None`) by scripts, by
    /// collection and environment.
    env: HashMap<(PathBuf, String), BTreeMap<String, Option<Value>>>,
    /// OAuth 2 tokens, by [`oauth2::cache_key`] (which starts with the
    /// collection's path).
    pub tokens: HashMap<String, Token>,
    /// The cookie jar of each collection.
    jars: HashMap<PathBuf, Arc<Mutex<CookieJar>>>,
    /// "Verify TLS" of each collection (on when unset).
    verify_tls: HashMap<PathBuf, bool>,
    /// The scripts' limits of each collection (Bruno's when unset).
    limits: HashMap<PathBuf, Limits>,
    /// Bruno's global environments (the IDE's, for every collection).
    pub globals: GlobalEnvironments,
    store: Option<Store>,
    loaded: HashSet<PathBuf>,
}

/// The prefix of a collection's tokens' keys.
fn token_prefix(root: &Path) -> String {
    format!("{}|", root.display())
}

impl Session {
    /// A session kept in `store` (the global environments read now, each
    /// collection when first used).
    pub fn persistent(store: Store) -> Session {
        Session {
            globals: GlobalEnvironments::load(store.globals_file()),
            store: Some(store),
            ..Session::default()
        }
    }

    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// Reads the collection's saved session, the first time.
    pub fn ensure(&mut self, root: &Path) {
        if !self.loaded.insert(root.to_path_buf()) {
            return;
        }
        let Some(store) = &self.store else {
            return;
        };
        let saved = store.load(root);
        if !saved.runtime.is_empty() {
            self.runtime.insert(root.to_path_buf(), saved.runtime);
        }
        for (env, vars) in saved.env {
            self.env.insert((root.to_path_buf(), env), vars);
        }
        self.jars
            .insert(root.to_path_buf(), Arc::new(Mutex::new(saved.cookies)));
        if let Some(v) = saved.verify_tls {
            self.verify_tls.insert(root.to_path_buf(), v);
        }
        if let Some(l) = saved.limits {
            self.limits.insert(root.to_path_buf(), l);
        }
        for (key, token) in store.load_tokens(root) {
            self.tokens.entry(key).or_insert(token);
        }
    }

    /// Writes the collection's session (nothing without a store).
    pub fn save(&mut self, root: &Path) -> Result<(), String> {
        self.ensure(root);
        let Some(store) = &self.store else {
            return Ok(());
        };
        let saved = Saved {
            cookies: self
                .jars
                .get(root)
                .map(|j| lock(j).clone())
                .unwrap_or_default(),
            runtime: self.runtime(root),
            env: self
                .env
                .iter()
                .filter(|((r, _), _)| r == root)
                .map(|((_, env), vars)| (env.clone(), vars.clone()))
                .collect(),
            verify_tls: self.verify_tls.get(root).copied(),
            limits: self.limits.get(root).copied(),
        };
        let prefix = token_prefix(root);
        let tokens: HashMap<String, Token> = self
            .tokens
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, t)| (k.clone(), t.clone()))
            .collect();
        store
            .save(root, &saved)
            .and_then(|_| store.save_tokens(root, &tokens))
            .map_err(|e| format!("Could not save the session of {}: {e}", root.display()))
    }

    /// Writes the global environments.
    pub fn save_globals(&self) -> Result<(), String> {
        match &self.store {
            Some(store) => self
                .globals
                .save(store.globals_file())
                .map_err(|e| format!("Could not save the global environments: {e}")),
            None => Ok(()),
        }
    }

    /// The runtime variables of the collection at `root`.
    pub fn runtime(&self, root: &Path) -> Map<String, Value> {
        self.runtime.get(root).cloned().unwrap_or_default()
    }

    pub fn clear_runtime(&mut self, root: &Path) {
        self.ensure(root);
        self.runtime.remove(root);
        let _ = self.save(root);
    }

    /// The collection's cookie jar.
    pub fn jar(&mut self, root: &Path) -> Arc<Mutex<CookieJar>> {
        self.ensure(root);
        self.jars.entry(root.to_path_buf()).or_default().clone()
    }

    pub fn verify_tls(&mut self, root: &Path) -> bool {
        self.ensure(root);
        self.verify_tls.get(root).copied().unwrap_or(true)
    }

    pub fn set_verify_tls(&mut self, root: &Path, on: bool) {
        self.ensure(root);
        self.verify_tls.insert(root.to_path_buf(), on);
        let _ = self.save(root);
    }

    pub fn limits(&mut self, root: &Path) -> Limits {
        self.ensure(root);
        self.limits.get(root).copied().unwrap_or_default()
    }

    pub fn set_limits(&mut self, root: &Path, limits: Limits) {
        self.ensure(root);
        if limits == Limits::default() {
            self.limits.remove(root);
        } else {
            self.limits.insert(root.to_path_buf(), limits);
        }
        let _ = self.save(root);
    }

    /// Keeps a token (and saves it with the project's secrets).
    pub fn set_token(&mut self, root: &Path, key: String, token: Token) {
        self.ensure(root);
        self.tokens.insert(key, token);
        let _ = self.save(root);
    }

    pub fn remove_token(&mut self, root: &Path, key: &str) {
        self.ensure(root);
        self.tokens.remove(key);
        let _ = self.save(root);
    }

    /// The collection's tokens, by key.
    pub fn tokens_of(&mut self, root: &Path) -> Vec<(String, Token)> {
        self.ensure(root);
        let prefix = token_prefix(root);
        let mut list: Vec<(String, Token)> = self
            .tokens
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, t)| (k.clone(), t.clone()))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    pub fn clear_tokens(&mut self, root: &Path) {
        self.ensure(root);
        let prefix = token_prefix(root);
        self.tokens.retain(|k, _| !k.starts_with(&prefix));
        let _ = self.save(root);
    }

    /// What scripts changed in the collection's environments, by
    /// environment.
    pub fn all_env_changes(
        &mut self,
        root: &Path,
    ) -> Vec<(String, BTreeMap<String, Option<Value>>)> {
        self.ensure(root);
        let mut list: Vec<(String, BTreeMap<String, Option<Value>>)> = self
            .env
            .iter()
            .filter(|((r, _), vars)| r == root && !vars.is_empty())
            .map(|((_, env), vars)| (env.clone(), vars.clone()))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    pub fn clear_env_changes(&mut self, root: &Path) {
        self.ensure(root);
        self.env.retain(|(r, _), _| r != root);
        let _ = self.save(root);
    }

    /// Puts the runtime variables, what scripts changed in the
    /// environment and the active global environment in `ctx` (what the
    /// request's variables show and use).
    pub fn apply(&self, ctx: &mut Context, root: &Path, environment: &str) {
        apply_env(ctx, &self.env_changes(root, environment));
        ctx.runtime = self
            .runtime(root)
            .iter()
            .map(|(k, v)| (k.clone(), var_text(v)))
            .collect();
        ctx.global = self.globals.active_environment().cloned();
    }

    /// What scripts changed in an environment.
    pub fn env_changes(&self, root: &Path, environment: &str) -> BTreeMap<String, Option<Value>> {
        self.env
            .get(&(root.to_path_buf(), environment.to_string()))
            .cloned()
            .unwrap_or_default()
    }
}

/// A variable's value as text (how `{{name}}` shows an object: JSON).
pub fn var_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a run needs besides the request.
pub struct Setup<'a> {
    pub collection: &'a Collection,
    pub environment: Option<&'a str>,
    pub flow: Flow,
    /// The proxy, TLS and User-Agent (the request's settings add the rest).
    pub options: Options,
    pub jar: &'a Mutex<CookieJar>,
    pub session: &'a Mutex<Session>,
    pub cancel: &'a CancelToken,
    /// Opens the browser (OAuth 2's authorization code).
    pub open_url: &'a dyn Fn(&str) -> Result<(), String>,
    /// In a collection run (`req.getExecutionMode()`).
    pub runner: bool,
    /// The run's iteration and its row of the data file (L-30).
    pub iteration: Option<&'a Mutex<Iteration>>,
}

/// An iteration of a collection run: which one, of how many, and its row
/// of the data file (`{{name}}` sees it first; `bru.runner.iterationData`
/// changes it for the rest of the iteration).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Iteration {
    pub index: usize,
    pub total: usize,
    pub data: Map<String, Value>,
}

/// How a request's run went.
#[derive(Debug, Default)]
pub struct Execution {
    /// The request as sent (auth and token included).
    pub sent: Option<WireRequest>,
    pub response: Option<Response>,
    /// Why the request was not sent or got no response.
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub logs: Vec<LogLine>,
    pub script_errors: Vec<ScriptError>,
    pub asserts: Vec<Check>,
    pub tests: Vec<Check>,
    /// `bru.runner.setNextRequest`: `Some(None)` ends the run.
    pub next: Option<Option<String>>,
    /// `bru.runner.skipRequest()` (or `stopExecution()`) before sending.
    pub skipped: bool,
    /// `bru.runner.stopExecution()`.
    pub stop: bool,
}

impl Execution {
    /// Sent, answered, and every script, assertion and test passed.
    pub fn passed(&self) -> bool {
        self.error.is_none()
            && self.script_errors.is_empty()
            && self.asserts.iter().all(|c| c.passed)
            && self.tests.iter().all(|c| c.passed)
    }

    /// The assertions and the tests, in that order.
    pub fn checks(&self) -> impl Iterator<Item = &Check> {
        self.asserts.iter().chain(&self.tests)
    }
}

thread_local! {
    /// Runs inside runs (`bru.runRequest`) on this thread.
    static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How deep `bru.runRequest` may nest (a request that runs itself stops
/// here).
const MAX_DEPTH: usize = 8;

/// Runs `request` (the file at `path`): scripts, auth, send, checks; then
/// saves the collection's session. `ctx` is what the request inherits,
/// loaded from the files.
pub fn execute(request: &Request, path: &Path, ctx: &Context, setup: &Setup) -> Execution {
    DEPTH.with(|d| d.set(d.get() + 1));
    let exec = run(request, path, ctx, setup);
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    let _ = lock(setup.session).save(&setup.collection.root);
    exec
}

fn run(request: &Request, path: &Path, ctx: &Context, setup: &Setup) -> Execution {
    let mut exec = Execution::default();
    let root = setup.collection.root.clone();
    let env_name = setup.environment.unwrap_or_default().to_string();
    let (mut runtime, mut changes, limits) = {
        let mut session = lock(setup.session);
        session.ensure(&root);
        (
            session.runtime(&root),
            session.env_changes(&root, &env_name),
            session.limits(&root),
        )
    };
    let auth = ctx.effective_auth(request).0.clone();
    let scripts = scripts(request, ctx, setup.flow, setup.collection, path);
    let mut view = request_view(request, ctx, &auth);
    let host = |limits: &Limits| ExecHost {
        setup,
        ctx,
        deadline: Instant::now() + limits.timeout,
        memory: limits.memory,
    };

    // Before the request.
    if scripts.pre.iter().any(|s| !s.code.trim().is_empty()) {
        let env = env_values(ctx, &changes);
        let global = lock(setup.session).globals.vars();
        let mut input = phase_input(request, ctx, setup, &runtime, &env, &global, &view);
        input["scripts"] = Value::Array(scripts.pre.iter().map(Source::to_json).collect());
        let out = script::run_with(&input, &limits, &host(&limits));
        absorb(&mut exec, &out, setup, &root, &env_name, &env, &global);
        // test() in a pre-request script counts too.
        exec.tests.extend(out.tests.iter().cloned().map(|mut c| {
            c.stage = script::Stage::PreRequest;
            c
        }));
        if out.ran {
            runtime = out.runtime.clone();
            changes = lock(setup.session).env_changes(&root, &env_name);
            if out.request.is_object() {
                view = out.request.clone();
            }
        }
        if let Some(e) = out.errors.first() {
            exec.error = Some(format!("The pre-request script failed: {e}"));
            return exec;
        }
        if out.skip || out.stop {
            exec.skipped = true;
            return exec;
        }
    }

    // The request as the scripts left it, its variables replaced.
    let original = ctx;
    let mut ctx = ctx.clone();
    apply_env(&mut ctx, &changes);
    ctx.global = lock(setup.session).globals.active_environment().cloned();
    ctx.runtime = runtime
        .iter()
        .map(|(k, v)| (k.clone(), var_text(v)))
        .collect();
    let request_sent = apply_view(request, &view, &auth);
    // The headers inherited are in the view already.
    ctx.collection.defaults.headers.clear();
    for folder in &mut ctx.folders {
        folder.defaults.headers.clear();
    }
    let mut vars = ctx.vars(&request_sent);
    if let Some(iteration) = setup.iteration {
        // The data file's row comes first (Bruno's `iterationData`).
        let data = lock(iteration).data.clone();
        vars.push_front(
            crate::vars::Scope::Iteration,
            data.iter().map(|(k, v)| (k.clone(), var_text(v))),
        );
    }
    let prepared = match prepare::prepare(&request_sent, &ctx, &vars) {
        Ok(p) => p,
        Err(e) => {
            exec.error = Some(e);
            return exec;
        }
    };
    exec.warnings = prepared.warnings;
    // The IDE's transport with the request's settings, and the
    // collection's HTTP version, proxy and client certificates (L-22–L-24).
    let mut options = Options {
        timeout: prepared.options.timeout,
        follow_redirects: prepared.options.follow_redirects,
        max_redirects: prepared.options.max_redirects,
        ..setup.options.clone()
    };
    let config = crate::config::read(&root, setup.collection.format);
    if let Err(e) = crate::config::apply(&mut options, &config, &root, &vars, prepared.http_version)
    {
        exec.error = Some(e);
        return exec;
    }
    let mut wire = prepared.wire;
    if let Some(cfg) = &prepared.oauth2 {
        let key = oauth2::cache_key(&root, cfg);
        let cached = lock(setup.session)
            .tokens
            .get(&key)
            .filter(|t| !t.expired())
            .cloned();
        let token = match cached {
            Some(token) => token,
            None => {
                let token_options = Options {
                    timeout: Some(Duration::from_secs(60)),
                    ..options.clone()
                };
                let transport =
                    |w: &WireRequest| client::send(w, &token_options, None, setup.cancel);
                match oauth2::fetch(cfg, setup.open_url, &transport, setup.cancel) {
                    Ok(token) => {
                        lock(setup.session).tokens.insert(key, token.clone());
                        token
                    }
                    Err(e) => {
                        exec.error = Some(format!("OAuth 2: {e}"));
                        return exec;
                    }
                }
            }
        };
        oauth2::apply(&token, cfg, &mut wire);
    }
    // NTLM: the transport answers the challenge on one HTTP/1.1
    // connection (L-25).
    if let Some(credentials) = prepared.ntlm {
        if matches!(
            options.http_version,
            client::HttpVersion::Http2 | client::HttpVersion::Http3
        ) {
            exec.warnings.push(
                "NTLM authenticates a connection, which HTTP/2 and HTTP/3 share among \
                 requests: the request goes with HTTP/1.1"
                    .into(),
            );
        }
        options.ntlm = Some(credentials);
    }
    let mut sent = client::send(&wire, &options, Some(setup.jar), setup.cancel);
    // Digest: answer the server's challenge once.
    if let (Some((user, password)), Ok(response)) = (&prepared.digest, &sent) {
        let challenge = (response.status == 401)
            .then(|| response.header("www-authenticate"))
            .flatten()
            .and_then(crate::digest::parse_challenge);
        if let Some(challenge) = challenge {
            let uri = url::Url::parse(&wire.url)
                .map(|u| match u.query() {
                    Some(q) => format!("{}?{q}", u.path()),
                    None => u.path().to_string(),
                })
                .unwrap_or_else(|_| "/".into());
            let cnonce = crate::vars::random_string(16, true);
            let value = crate::digest::authorization_for(
                &challenge,
                user,
                password,
                &wire.method,
                &uri,
                &wire.body,
                &cnonce,
                1,
            );
            wire.set_header("Authorization", value);
            sent = client::send(&wire, &options, Some(setup.jar), setup.cancel);
        }
    }
    exec.sent = Some(wire);
    let mut response = match sent {
        Ok(response) => response,
        Err(e) => {
            exec.error = Some(e.to_string());
            return exec;
        }
    };
    if !response.body_complete() {
        exec.warnings.push(format!(
            "The response body ({} bytes) is larger than memory allows: scripts and tests \
             see its first {} bytes; Export Response to File… saves all of it",
            response.body_size(),
            response.body.len()
        ));
    }

    // After the response.
    let vars_res = response_vars(request, &ctx);
    let asserts: Vec<Value> = request
        .assertions
        .iter()
        .filter(|a| a.enabled && !a.expression.trim().is_empty())
        .map(|a| {
            let (op, rhs) = a.operator();
            json!({"lhs": a.expression.trim(), "op": op, "rhs": rhs.unwrap_or_default()})
        })
        .collect();
    let has_scripts = |list: &[Source]| list.iter().any(|s| !s.code.trim().is_empty());
    if !vars_res.is_empty()
        || !asserts.is_empty()
        || has_scripts(&scripts.post)
        || has_scripts(&scripts.tests)
    {
        let env = env_values(&ctx, &changes);
        let global = lock(setup.session).globals.vars();
        let mut input = phase_input(request, &ctx, setup, &runtime, &env, &global, &view);
        input["res"] = response_view(&response);
        input["varsRes"] = Value::Array(vars_res);
        input["scripts"] = Value::Array(scripts.post.iter().map(Source::to_json).collect());
        input["asserts"] = Value::Array(asserts);
        input["tests"] = Value::Array(scripts.tests.iter().map(Source::to_json).collect());
        let host = ExecHost {
            setup,
            ctx: original,
            deadline: Instant::now() + limits.timeout,
            memory: limits.memory,
        };
        let out = script::run_with(&input, &limits, &host);
        absorb(&mut exec, &out, setup, &root, &env_name, &env, &global);
        exec.asserts = out.asserts;
        exec.tests.extend(out.tests);
        if let Some(body) = out.response_body {
            // A script's body replaces the one received (and its file).
            response.body_file = None;
            response.body = match body {
                Value::String(s) => s.into_bytes(),
                other => serde_json::to_vec_pretty(&other).unwrap_or_default(),
            };
        }
    }
    exec.response = Some(response);
    exec
}

/// What a phase's scripts get besides their own sources.
fn phase_input(
    request: &Request,
    ctx: &Context,
    setup: &Setup,
    runtime: &Map<String, Value>,
    env: &Map<String, Value>,
    global: &Map<String, Value>,
    view: &Value,
) -> Value {
    let enabled = |vars: &[Variable]| -> Map<String, Value> {
        vars.iter()
            .filter(|v| v.enabled && !v.name.is_empty())
            .map(|v| (v.name.clone(), Value::String(v.value.clone())))
            .collect()
    };
    let mut folder = Map::new();
    for f in &ctx.folders {
        folder.extend(enabled(&f.defaults.vars_req));
    }
    let process: Map<String, Value> = ctx
        .process_env
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    // bru.getSecretVar: the environment's secrets, then the global one's.
    let (global_name, mut secrets) = {
        let session = lock(setup.session);
        (session.globals.active.clone(), session.globals.secrets())
    };
    for var in ctx
        .environment
        .iter()
        .flat_map(|e| &e.vars)
        .filter(|v| v.secret && v.enabled && !v.name.is_empty())
    {
        secrets.insert(var.name.clone(), Value::String(var.value.clone()));
    }
    let roots: Vec<String> = script_roots(&setup.collection.root, setup.collection.format)
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let iteration = setup.iteration.map(|i| {
        let i = lock(i);
        json!({"index": i.index, "total": i.total, "data": i.data})
    });
    json!({
        "iteration": iteration,
        "mode": if setup.runner { "runner" } else { "standalone" },
        "cwd": setup.collection.root.to_string_lossy(),
        "envName": setup.environment.unwrap_or_default(),
        "globalEnvName": global_name,
        "collectionName": setup.collection.name,
        "vars": {
            "runtime": runtime,
            "request": enabled(&request.vars_req),
            "folder": folder,
            "env": env,
            "collection": enabled(&ctx.collection.defaults.vars_req),
            "global": global,
            "process": process,
        },
        "secrets": secrets,
        "node": { "roots": roots },
        "platform": match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        },
        "req": view,
    })
}

/// The folders scripts may load files from and use with `fs`: the
/// collection's, and those its `scripts.additionalContextRoots` names
/// (relative to it), as Bruno.
pub fn script_roots(root: &Path, format: Format) -> Vec<PathBuf> {
    let extra: Vec<String> = match format {
        Format::Bru => std::fs::read_to_string(root.join("bruno.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.pointer("/scripts/additionalContextRoots").cloned())
            .and_then(|v| v.as_array().cloned())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Format::Yaml => std::fs::read_to_string(root.join("opencollection.yml"))
            .ok()
            .and_then(|t| crate::yaml::parse(&t).ok())
            .and_then(|n| {
                let list = n.at(&["extensions", "bruno", "scripts", "additionalContextRoots"])?;
                Some(
                    list.as_seq()
                        .iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_default(),
    };
    let mut roots = vec![root.to_path_buf()];
    for r in extra {
        let p = Path::new(&r);
        roots.push(crate::script_node::normalize(&if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }));
    }
    roots
}

/// Keeps what a phase's scripts did.
fn absorb(
    exec: &mut Execution,
    out: &script::Output,
    setup: &Setup,
    root: &Path,
    env_name: &str,
    env_before: &Map<String, Value>,
    global_before: &Map<String, Value>,
) {
    exec.logs.extend(out.logs.iter().cloned());
    exec.script_errors.extend(out.errors.iter().cloned());
    if let (Some(iteration), Some(data)) = (setup.iteration, &out.iteration_data) {
        lock(iteration).data = data.clone();
    }
    if out.next.is_some() {
        exec.next = out.next.clone();
    }
    exec.stop |= out.stop;
    if !out.ran {
        return;
    }
    let mut session = lock(setup.session);
    session
        .runtime
        .insert(root.to_path_buf(), out.runtime.clone());
    let changes = session
        .env
        .entry((root.to_path_buf(), env_name.to_string()))
        .or_default();
    for (k, v) in &out.env {
        if env_before.get(k) != Some(v) {
            changes.insert(k.clone(), Some(v.clone()));
        }
    }
    for k in env_before.keys() {
        if !out.env.contains_key(k) {
            changes.insert(k.clone(), None);
        }
    }
    if session.globals.set_vars(global_before, &out.global) {
        let _ = session.save_globals();
    }
    // `bru.setEnvVar(…, { persist: true })`: into the environment's file.
    let persist: Vec<(String, Value)> = out
        .persist
        .iter()
        .filter_map(|k| Some((k.clone(), out.env.get(k)?.clone())))
        .collect();
    if !persist.is_empty() && !env_name.is_empty() {
        let project = session.store().map(|s| s.project().to_path_buf());
        drop(session);
        if let Err(e) = persist_env(setup.collection, env_name, &persist, project.as_deref()) {
            exec.warnings.push(e);
        }
    }
}

/// Writes script values into an environment's file the way Bruno does
/// (`bru.setEnvVar(name, value, { persist: true })`): the enabled
/// variable of that name gets the value (as text, typed `@number`,
/// `@boolean` or `@object` when it is not a string), or a new enabled one
/// is added; a secret variable keeps its value out of the file, in the
/// project's secrets (D18).
pub fn persist_env(
    collection: &Collection,
    environment: &str,
    values: &[(String, Value)],
    project: Option<&Path>,
) -> Result<(), String> {
    use crate::collection::File;
    let Some((_, path)) = collection
        .environments
        .iter()
        .find(|(n, _)| n == environment)
    else {
        return Err(format!(
            "bru.setEnvVar with persist: the environment \"{environment}\" has no file"
        ));
    };
    let mut file = File::<Environment>::open(collection.format, path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let mut secrets = project.map(crate::secrets::Secrets::load);
    for (name, value) in values {
        let text = var_text(value);
        let kind = match value {
            Value::Number(_) => Some("@number"),
            Value::Bool(_) => Some("@boolean"),
            Value::Object(_) | Value::Array(_) => Some("@object"),
            _ => None,
        };
        let typed = |var: &mut EnvVar| {
            var.annotations
                .retain(|a| !matches!(a.as_str(), "@number" | "@boolean" | "@object"));
            if let Some(kind) = kind {
                var.annotations.push(kind.to_string());
            }
        };
        match file
            .value
            .vars
            .iter_mut()
            .find(|v| v.enabled && &v.name == name)
        {
            Some(var) if var.secret => {
                var.value.clear();
                if let Some(secrets) = secrets.as_mut() {
                    secrets
                        .set(&collection.root, environment, name, Some(&text))
                        .map_err(|e| format!("Could not save the secret {name}: {e}"))?;
                }
            }
            Some(var) => {
                var.value = text;
                typed(var);
            }
            None => {
                let mut var = EnvVar::new(name.clone(), text);
                typed(&mut var);
                file.value.vars.push(var);
            }
        }
    }
    file.save(path)
        .map(|_| ())
        .map_err(|e| format!("Could not write {}: {e}", path.display()))
}

/// Answers a request's scripts (L-29): `send` (bru.sendRequest, axios,
/// fetch, http), `runRequest` and `cookies`.
pub struct ExecHost<'a> {
    pub setup: &'a Setup<'a>,
    /// What the request inherits, from the files (the environment with
    /// its secret values).
    pub ctx: &'a Context,
    /// The phase's end: requests from scripts wait no longer.
    pub deadline: Instant,
    /// The scripts' memory (bytes): a body read for them keeps well under.
    pub memory: usize,
}

impl script::Host for ExecHost<'_> {
    fn call(&self, op: &str, arg: Value) -> Result<Value, String> {
        match op {
            "send" => self.send(&arg),
            "runRequest" => self.run_request(&arg),
            "cookies" => self.cookies(&arg),
            other => Err(format!("Unknown request from a script: {other}")),
        }
    }
}

impl ExecHost<'_> {
    fn send(&self, arg: &Value) -> Result<Value, String> {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut wire = WireRequest::new(
            arg["method"].as_str().unwrap_or("GET"),
            arg["url"].as_str().unwrap_or_default(),
        );
        wire.headers = arg["headers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|h| {
                let pair = h.as_array()?;
                Some((pair.first()?.as_str()?.to_string(), var_text(pair.get(1)?)))
            })
            .collect();
        if let Some(body) = arg["body"].as_str() {
            wire.body = b64.decode(body).map_err(|e| format!("Invalid body: {e}"))?;
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        let timeout = arg["timeout"]
            .as_u64()
            .filter(|t| *t > 0)
            .map(Duration::from_millis)
            .map_or(left, |t| t.min(left));
        let redirects = arg["maxRedirects"].as_u64().unwrap_or(5);
        let mut options = Options {
            timeout: Some(timeout),
            follow_redirects: redirects > 0,
            max_redirects: redirects as u32,
            ..self.setup.options.clone()
        };
        // The collection's proxy, client certificates and HTTP version, as
        // for the request itself.
        let root = &self.setup.collection.root;
        let config = crate::config::read(root, self.setup.collection.format);
        let vars = self.ctx.vars(&Request::default());
        crate::config::apply(&mut options, &config, root, &vars, None)?;
        let started = Instant::now();
        let r = client::send(&wire, &options, Some(self.setup.jar), self.setup.cancel)
            .map_err(|e| e.to_string())?;
        // A body kept in a file: all of it when the script can hold it
        // (base64 and a JavaScript string take some four times its size),
        // else a clear error rather than its first part.
        let body = match &r.body_file {
            None => r.body.clone(),
            Some(file) if file.len() <= (self.memory / 4) as u64 => {
                std::fs::read(file.path()).map_err(|e| format!("Reading the response: {e}"))?
            }
            Some(file) => {
                return Err(format!(
                    "The response to {} {} is {} bytes, more than a script can hold ({} bytes): \
                     save it with the request instead",
                    wire.method,
                    wire.url,
                    file.len(),
                    self.memory / 4
                ))
            }
        };
        Ok(json!({
            "status": r.status,
            "statusText": r.reason,
            "headers": r.headers,
            "body": b64.encode(&body),
            "url": r.url,
            "duration": started.elapsed().as_millis() as u64,
        }))
    }

    /// `bru.runRequest(path)`: the request at `path` (from the
    /// collection's folder, with or without its extension) runs with its
    /// scripts, after the calling script's variables are kept.
    fn run_request(&self, arg: &Value) -> Result<Value, String> {
        if DEPTH.with(|d| d.get()) >= MAX_DEPTH {
            return Err(format!(
                "bru.runRequest: more than {MAX_DEPTH} runs inside each other (does a request run itself?)"
            ));
        }
        let setup = self.setup;
        let root = &setup.collection.root;
        let name = arg["path"]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches('/');
        let ext = setup.collection.format.ext();
        let file = [root.join(name), root.join(format!("{name}.{ext}"))]
            .into_iter()
            .find(|p| p.is_file() && p.starts_with(root))
            .ok_or_else(|| format!("bru.runRequest: no request \"{name}\" in the collection"))?;
        let request = crate::collection::File::<Request>::open(setup.collection.format, &file)
            .map_err(|e| format!("bru.runRequest: {e}"))?
            .value;
        let env_name = setup.environment.unwrap_or_default().to_string();
        // What the calling script has set so far.
        let vars = &arg["vars"];
        let obj = |k: &str| vars[k].as_object().cloned().unwrap_or_default();
        {
            let mut session = lock(setup.session);
            session.runtime.insert(root.clone(), obj("runtime"));
            let before = env_values(self.ctx, &session.env_changes(root, &env_name));
            let after = obj("env");
            let changes = session
                .env
                .entry((root.clone(), env_name.clone()))
                .or_default();
            for (k, v) in &after {
                if before.get(k) != Some(v) {
                    changes.insert(k.clone(), Some(v.clone()));
                }
            }
            for k in before.keys().filter(|k| !after.contains_key(*k)) {
                changes.insert(k.clone(), None);
            }
            let global_before = session.globals.vars();
            if session.globals.set_vars(&global_before, &obj("global")) {
                let _ = session.save_globals();
            }
        }
        let mut ctx = Context::load(
            setup.collection,
            &file,
            setup.environment,
            &crate::secrets::Secrets::default(),
        );
        ctx.environment = self.ctx.environment.clone();
        ctx.process_env = self.ctx.process_env.clone();
        let e = execute(&request, &file, &ctx, setup);
        let (runtime, env, global) = {
            let session = lock(setup.session);
            (
                session.runtime(root),
                env_values(self.ctx, &session.env_changes(root, &env_name)),
                session.globals.vars(),
            )
        };
        let response = e.response.as_ref().map(|r| {
            let mut headers = Map::new();
            for (k, v) in &r.headers {
                let k = k.to_ascii_lowercase();
                match headers.get_mut(&k) {
                    Some(Value::String(old)) => *old = format!("{old}, {v}"),
                    _ => {
                        headers.insert(k, Value::String(v.clone()));
                    }
                }
            }
            json!({
                "status": r.status,
                "statusText": r.reason,
                "headers": headers,
                "body": String::from_utf8_lossy(&r.body),
                "duration": r.total.as_millis() as u64,
                "size": r.body.len(),
            })
        });
        let error = match (&response, &e.error, e.skipped) {
            (None, _, true) => Some("The request was skipped by its script".to_string()),
            (None, Some(err), _) => Some(err.clone()),
            (None, None, _) => Some("The request was not sent".to_string()),
            _ => None,
        };
        Ok(json!({
            "response": response,
            "error": error,
            "vars": { "runtime": runtime, "env": env, "global": global },
        }))
    }

    /// `bru.cookies`: the collection's jar.
    fn cookies(&self, arg: &Value) -> Result<Value, String> {
        let url = || {
            url::Url::parse(arg["url"].as_str().unwrap_or_default())
                .map_err(|e| format!("Invalid URL for the cookie jar: {e}"))
        };
        let mut jar = lock(self.setup.jar);
        match arg["op"].as_str().unwrap_or_default() {
            "list" => Ok(Value::Array(
                jar.for_url(&url()?).iter().map(|c| c.to_script()).collect(),
            )),
            "set" => {
                let cookie = Cookie::from_script(&url()?, &arg["cookie"])
                    .ok_or("The cookie has no key, or is for another site")?;
                jar.insert(cookie);
                Ok(Value::Null)
            }
            "delete" => {
                jar.delete_for_url(&url()?, arg["name"].as_str().unwrap_or_default());
                Ok(Value::Null)
            }
            "deleteAll" => {
                jar.delete_all_for_url(&url()?);
                Ok(Value::Null)
            }
            "clear" => {
                jar.clear();
                Ok(Value::Null)
            }
            other => Err(format!("Unknown cookie operation: {other}")),
        }
    }
}

/// The environment's values for the scripts: the file's, then what
/// scripts changed.
fn env_values(ctx: &Context, changes: &BTreeMap<String, Option<Value>>) -> Map<String, Value> {
    let mut env: Map<String, Value> = ctx
        .environment
        .iter()
        .flat_map(|e| &e.vars)
        .filter(|v| v.enabled && !v.name.is_empty())
        .map(|v| (v.name.clone(), typed_value(v)))
        .collect();
    for (k, v) in changes {
        match v {
            Some(v) => {
                env.insert(k.clone(), v.clone());
            }
            None => {
                env.remove(k);
            }
        }
    }
    env
}

/// A variable as scripts see it: typed by its `@number`, `@boolean` or
/// `@object` annotation (Bruno's data types), text otherwise.
fn typed_value(var: &EnvVar) -> Value {
    let text = || Value::String(var.value.clone());
    let has = |a: &str| var.annotations.iter().any(|x| x == a);
    if has("@number") {
        var.value
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(|n| {
                if n.fract() == 0.0 && n.abs() < 9e15 {
                    Some(json!(n as i64))
                } else {
                    serde_json::Number::from_f64(n).map(Value::Number)
                }
            })
            .unwrap_or_else(text)
    } else if has("@boolean") {
        match var.value.trim() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => text(),
        }
    } else if has("@object") {
        serde_json::from_str(&var.value).unwrap_or_else(|_| text())
    } else {
        text()
    }
}

/// The session's environment changes on the context's environment.
pub fn apply_env(ctx: &mut Context, changes: &BTreeMap<String, Option<Value>>) {
    if changes.is_empty() {
        return;
    }
    let env = ctx.environment.get_or_insert_with(Environment::default);
    for (name, value) in changes {
        match (value, env.vars.iter_mut().find(|v| &v.name == name)) {
            (Some(value), Some(var)) => {
                var.value = var_text(value);
                var.enabled = true;
            }
            (Some(value), None) => env.vars.push(EnvVar::new(name.clone(), var_text(value))),
            (None, _) => env.vars.retain(|v| &v.name != name),
        }
    }
}

/// The scripts of each phase, in the flow's order.
struct Scripts {
    pre: Vec<Source>,
    post: Vec<Source>,
    tests: Vec<Source>,
}

fn scripts(
    request: &Request,
    ctx: &Context,
    flow: Flow,
    collection: &Collection,
    path: &Path,
) -> Scripts {
    let root = &collection.root;
    let collection_file = root.join(match collection.format {
        Format::Yaml => "opencollection.yml",
        Format::Bru => "collection.bru",
    });
    let dir = path.parent().unwrap_or(root);
    // Collection → folders → request.
    let layers = |kind: &str, pick: fn(&Defaults) -> &str, own: &str| -> Vec<Source> {
        let source = |owner: &str, code: &str, dir: &Path, file: &Path| Source {
            label: format!("{kind} ({owner})"),
            code: code.to_string(),
            dir: dir.to_string_lossy().into_owned(),
            file: file.to_string_lossy().into_owned(),
        };
        let mut list = vec![source(
            "collection",
            pick(&ctx.collection.defaults),
            root,
            &collection_file,
        )];
        for f in &ctx.folders {
            list.push(source(
                &format!("folder {}", f.name),
                pick(&f.defaults),
                root,
                root,
            ));
        }
        list.push(source("request", own, dir, path));
        list.retain(|s| !s.code.trim().is_empty());
        list
    };
    let pre = layers(
        "Pre-request script",
        |d| d.script_req.as_str(),
        &request.script_req,
    );
    let mut post = layers(
        "Post-response script",
        |d| d.script_res.as_str(),
        &request.script_res,
    );
    let mut tests = layers("Tests", |d| d.tests.as_str(), &request.tests);
    if flow == Flow::Sandwich {
        post.reverse();
        tests.reverse();
    }
    Scripts { pre, post, tests }
}

/// `vars:post-response` of the collection, the folders and the request
/// (a later one with the same name wins).
fn response_vars(request: &Request, ctx: &Context) -> Vec<Value> {
    let mut vars: Vec<(String, String)> = Vec::new();
    let layers = std::iter::once(&ctx.collection.defaults.vars_res)
        .chain(ctx.folders.iter().map(|f| &f.defaults.vars_res))
        .chain(std::iter::once(&request.vars_res));
    for layer in layers {
        for v in layer
            .iter()
            .filter(|v| v.enabled && !v.name.is_empty() && !v.value.trim().is_empty())
        {
            vars.retain(|(n, _)| n != &v.name);
            vars.push((v.name.clone(), v.value.clone()));
        }
    }
    vars.into_iter()
        .map(|(name, expr)| json!({"name": name, "expr": expr}))
        .collect()
}

/// The request as the pre-request scripts see it (`req`): its URL, the
/// headers it inherits and its own, the bearer or API key header, the
/// body — before the variables are replaced, as in Bruno.
fn request_view(request: &Request, ctx: &Context, auth: &Auth) -> Value {
    let mut headers: Vec<(String, String)> = Vec::new();
    let layers = std::iter::once(&ctx.collection.defaults.headers)
        .chain(ctx.folders.iter().map(|f| &f.defaults.headers))
        .chain(std::iter::once(&request.headers));
    let set = |headers: &mut Vec<(String, String)>, name: &str, value: &str| {
        headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        headers.push((name.to_string(), value.to_string()));
    };
    for layer in layers {
        for kv in layer
            .iter()
            .filter(|kv| kv.enabled && !kv.name.trim().is_empty())
        {
            set(&mut headers, kv.name.trim(), &kv.value);
        }
    }
    match auth.mode {
        AuthMode::Bearer => set(
            &mut headers,
            "Authorization",
            &format!("Bearer {}", auth.bearer.as_deref().unwrap_or_default()),
        ),
        AuthMode::ApiKey => {
            if let Some(key) = auth
                .apikey
                .as_ref()
                .filter(|k| k.placement != "queryparams" && !k.key.trim().is_empty())
            {
                set(&mut headers, key.key.trim(), &key.value);
            }
        }
        _ => {}
    }
    let b = &request.body;
    let body = match &b.mode {
        BodyMode::Json => {
            serde_json::from_str(&b.json).unwrap_or_else(|_| Value::String(b.json.clone()))
        }
        BodyMode::Text => Value::String(b.text.clone()),
        BodyMode::Xml => Value::String(b.xml.clone()),
        BodyMode::Sparql => Value::String(b.sparql.clone()),
        BodyMode::FormUrlEncoded => Value::Object(
            b.form_urlencoded
                .iter()
                .filter(|kv| kv.enabled)
                .map(|kv| (kv.name.clone(), Value::String(kv.value.clone())))
                .collect(),
        ),
        BodyMode::MultipartForm => Value::Array(
            b.multipart
                .iter()
                .filter(|f| f.enabled)
                .map(|f| {
                    json!({
                        "name": f.name,
                        "value": if f.is_file { json!(f.files) } else { json!(f.value) },
                        "type": if f.is_file { "file" } else { "text" },
                    })
                })
                .collect(),
        ),
        BodyMode::GraphQl => json!({
            "query": b.graphql_query,
            "variables": serde_json::from_str::<Value>(&b.graphql_variables)
                .unwrap_or_else(|_| Value::String(b.graphql_variables.clone())),
        }),
        BodyMode::None | BodyMode::File | BodyMode::Other(_) => Value::Null,
    };
    json!({
        "url": request.url.trim(),
        "method": request.method.trim().to_uppercase(),
        "headers": headers,
        "body": body,
        "timeout": request.settings.timeout.unwrap_or(0),
        "name": request.name,
        "authMode": auth.mode.bru_name(),
        "tags": request.tags,
        "pathParams": request
            .path
            .iter()
            .map(|p| (p.name.clone(), p.value.clone()))
            .collect::<Vec<_>>(),
    })
}

/// `request` with what the pre-request scripts changed: the headers are
/// the view's (the inherited ones and the bearer/API key header are in
/// it), so the auth that made a header goes.
fn apply_view(request: &Request, view: &Value, auth: &Auth) -> Request {
    let mut r = request.clone();
    if let Some(url) = view.get("url").and_then(Value::as_str) {
        r.url = url.to_string();
    }
    if let Some(method) = view.get("method").and_then(Value::as_str) {
        r.method = method.to_uppercase();
    }
    r.headers = view
        .get("headers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|h| {
            let pair = h.as_array()?;
            Some(KeyValue::new(
                pair.first()?.as_str()?,
                var_text(pair.get(1)?),
            ))
        })
        .collect();
    let header_auth = match auth.mode {
        AuthMode::Bearer => true,
        AuthMode::ApiKey => auth
            .apikey
            .as_ref()
            .is_some_and(|k| k.placement != "queryparams"),
        _ => false,
    };
    r.auth = if header_auth {
        Auth::default()
    } else {
        auth.clone()
    };
    if view.get("bodySet").and_then(Value::as_bool) == Some(true) {
        set_body(&mut r.body, view.get("body").unwrap_or(&Value::Null));
    }
    if let Some(ms) = view.get("timeout").and_then(Value::as_f64) {
        if ms > 0.0 {
            r.settings.timeout = Some(ms as i64);
        }
    }
    if let Some(n) = view.get("maxRedirects").and_then(Value::as_f64) {
        r.settings.max_redirects = Some(n.max(0.0) as i64);
        if n <= 0.0 {
            r.settings.follow_redirects = Some(false);
        }
    }
    r
}

/// `req.setBody(value)` on the request's body.
fn set_body(body: &mut Body, value: &Value) {
    match (&body.mode, value) {
        (_, Value::Null) => body.mode = BodyMode::None,
        (BodyMode::Json, Value::String(s)) => body.json = s.clone(),
        (BodyMode::Json, v) => body.json = serde_json::to_string_pretty(v).unwrap_or_default(),
        (BodyMode::Text, Value::String(s)) => body.text = s.clone(),
        (BodyMode::Xml, Value::String(s)) => body.xml = s.clone(),
        (BodyMode::Sparql, Value::String(s)) => body.sparql = s.clone(),
        (BodyMode::FormUrlEncoded, Value::Object(o)) => {
            body.form_urlencoded = o
                .iter()
                .map(|(k, v)| KeyValue::new(k.clone(), var_text(v)))
                .collect();
        }
        (BodyMode::GraphQl, Value::Object(o)) => {
            if let Some(q) = o.get("query").and_then(Value::as_str) {
                body.graphql_query = q.to_string();
            }
            if let Some(v) = o.get("variables") {
                body.graphql_variables = match v {
                    Value::String(s) => s.clone(),
                    other => serde_json::to_string_pretty(other).unwrap_or_default(),
                };
            }
        }
        (_, Value::String(s)) => {
            body.mode = BodyMode::Text;
            body.text = s.clone();
        }
        (_, v) => {
            body.mode = BodyMode::Json;
            body.json = serde_json::to_string_pretty(v).unwrap_or_default();
        }
    }
}

/// The response as scripts see it (`res`): headers by lower-case name
/// (`set-cookie` as a list), the body parsed when it is JSON.
pub fn response_view(r: &Response) -> Value {
    let mut headers = Map::new();
    for (name, value) in &r.headers {
        let name = name.to_ascii_lowercase();
        match (headers.get_mut(&name), name == "set-cookie") {
            (Some(Value::Array(list)), _) => list.push(Value::String(value.clone())),
            (Some(Value::String(old)), _) => *old = format!("{old}, {value}"),
            (None, true) => {
                headers.insert(name, json!([value]));
            }
            _ => {
                headers.insert(name, Value::String(value.clone()));
            }
        }
    }
    let text = String::from_utf8_lossy(&r.body);
    let body = if text.trim().is_empty() {
        Value::String(text.into_owned())
    } else {
        serde_json::from_str::<Value>(text.trim()).unwrap_or(Value::String(text.into_owned()))
    };
    json!({
        "status": r.status,
        "statusText": r.reason,
        "headers": headers,
        "body": body,
        "responseTime": r.total.as_millis() as u64,
        "url": r.url,
        "size": {
            "body": r.body.len(),
            "headers": r.headers_size,
            "total": r.body.len() + r.headers_size,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::create_collection;
    use crate::ops;
    use crate::secrets::Secrets;
    use crate::store::Store;
    use crate::testing::{TestServer, ACCESS_TOKEN};

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("phpide-http-exec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct Bench {
        collection: Collection,
        session: Mutex<Session>,
        jar: Mutex<CookieJar>,
        cancel: CancelToken,
    }

    impl Bench {
        fn new(root: &Path, format: Format) -> Bench {
            Bench {
                collection: create_collection(root, "API", format).unwrap(),
                session: Mutex::default(),
                jar: Mutex::default(),
                cancel: CancelToken::new(),
            }
        }

        fn reload(&mut self) {
            self.collection = Collection::load(&self.collection.root).unwrap();
        }

        fn run(&self, path: &Path, environment: Option<&str>) -> Execution {
            let request = crate::collection::File::<Request>::open(self.collection.format, path)
                .unwrap()
                .value;
            let ctx = Context::load(&self.collection, path, environment, &Secrets::default());
            let open = |_: &str| Err::<(), String>("no browser in tests".into());
            let setup = Setup {
                collection: &self.collection,
                environment,
                flow: script_flow(&self.collection.root, self.collection.format),
                options: Options::default(),
                jar: &self.jar,
                session: &self.session,
                cancel: &self.cancel,
                open_url: &open,
                runner: false,
                iteration: None,
            };
            execute(&request, path, &ctx, &setup)
        }
    }

    #[test]
    fn a_login_script_feeds_the_next_request() {
        let server = TestServer::api();
        for format in [Format::Yaml, Format::Bru] {
            let dir = temp(&format!("login-{format:?}"));
            let root = dir.join("api");
            let mut bench = Bench::new(&root, format);
            // The collection: bearer auth with {{token}} and a header.
            let mut defaults = Defaults::default();
            defaults.headers.push(KeyValue::new("X-Client", "ide"));
            defaults.auth = Auth {
                mode: AuthMode::Bearer,
                bearer: Some("{{token}}".into()),
                ..Auth::default()
            };
            defaults
                .vars_req
                .push(Variable::new("base", server.url("")));
            ops::set_collection_defaults(&bench.collection, &defaults).unwrap();

            // Login: no auth; the token goes to a runtime variable.
            let mut login = Request::new("Login", "POST", "{{base}}/token");
            login.auth.mode = AuthMode::None;
            login.body.mode = BodyMode::FormUrlEncoded;
            login.body.form_urlencoded = vec![
                KeyValue::new("grant_type", "client_credentials"),
                KeyValue::new("client_id", crate::testing::CLIENT_ID),
                KeyValue::new("client_secret", crate::testing::CLIENT_SECRET),
            ];
            login
                .vars_res
                .push(Variable::new("token", "res.body.access_token"));
            login.assertions.push(Assertion {
                expression: "res.status".into(),
                value: "eq 200".into(),
                enabled: true,
                ..Assertion::default()
            });
            login.tests =
                "test('token', () => expect(bru.getVar('token')).to.be.a('string'));".into();
            let login_path = ops::create_request(&bench.collection, &root, login).unwrap();

            // Secure: inherits the bearer; a pre-request script adds a header.
            let mut secure = Request::new("Secure", "GET", "{{base}}/echo");
            secure.auth.mode = AuthMode::Inherit;
            secure.script_req = "req.setHeader('X-Trace', bru.getVar('token').slice(0, 4));".into();
            secure.assertions.push(Assertion {
                expression: "res.body.headers.authorization".into(),
                value: format!("eq Bearer {ACCESS_TOKEN}"),
                enabled: true,
                ..Assertion::default()
            });
            secure.assertions.push(Assertion {
                expression: "res.body.headers['x-client']".into(),
                value: "eq ide".into(),
                enabled: true,
                ..Assertion::default()
            });
            secure.assertions.push(Assertion {
                expression: "res.status".into(),
                value: "eq 201".into(),
                enabled: true,
                ..Assertion::default()
            });
            let secure_path = ops::create_request(&bench.collection, &root, secure).unwrap();
            bench.reload();

            let first = bench.run(&login_path, None);
            assert!(first.passed(), "{format:?} {first:#?}");
            assert_eq!(first.asserts.len(), 1);
            assert_eq!(first.tests.len(), 1);
            assert_eq!(
                bench.session.lock().unwrap().runtime(&root)["token"],
                json!(ACCESS_TOKEN)
            );

            let second = bench.run(&secure_path, None);
            let sent = second.sent.as_ref().unwrap();
            assert_eq!(sent.header("x-trace"), Some(&ACCESS_TOKEN[..4]));
            assert_eq!(
                sent.header("authorization"),
                Some(format!("Bearer {ACCESS_TOKEN}").as_str())
            );
            let results: Vec<bool> = second.asserts.iter().map(|a| a.passed).collect();
            assert_eq!(results, vec![true, true, false], "{format:?} {second:#?}");
            assert!(!second.passed());
            assert_eq!(
                second.asserts[2].error.as_deref(),
                Some("expected 200 to equal 201")
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_failing_pre_request_script_keeps_the_request_from_going() {
        let server = TestServer::api();
        let dir = temp("pre-fail");
        let root = dir.join("api");
        let mut bench = Bench::new(&root, Format::Yaml);
        let mut r = Request::new("Broken", "GET", server.url("/echo"));
        r.script_req =
            "console.log('before');\nbru.setVar('kept', 1);\nthrow new Error('nope');".into();
        let path = ops::create_request(&bench.collection, &root, r).unwrap();
        bench.reload();
        let exec = bench.run(&path, None);
        assert!(exec.sent.is_none());
        assert_eq!(
            exec.error.as_deref(),
            Some("The pre-request script failed: Pre-request script (request) (line 3): nope")
        );
        assert_eq!(exec.logs.len(), 1);
        assert_eq!(
            bench.session.lock().unwrap().runtime(&root)["kept"],
            json!(1)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_run_in_the_collections_flow_and_set_the_environment() {
        let server = TestServer::api();
        for flow in [Flow::Sandwich, Flow::Sequential] {
            let dir = temp(&format!("flow-{flow:?}"));
            let root = dir.join("api");
            let mut bench = Bench::new(&root, Format::Bru);
            if flow == Flow::Sequential {
                let path = root.join("bruno.json");
                let mut config: Value =
                    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                config["scripts"] = json!({"flow": "sequential"});
                std::fs::write(&path, config.to_string()).unwrap();
            }
            let push = |who: &str, phase: &str| {
                format!("bru.setVar('order', (bru.getVar('order') || '') + '{phase}:{who} ');")
            };
            let defaults = |who: &str| Defaults {
                script_req: push(who, "pre"),
                script_res: push(who, "post"),
                tests: push(who, "test"),
                ..Defaults::default()
            };
            ops::set_collection_defaults(&bench.collection, &defaults("c")).unwrap();
            let folder = ops::create_folder(&bench.collection, &root, "Users").unwrap();
            bench.reload();
            ops::set_folder_defaults(&bench.collection, &folder, &defaults("f")).unwrap();
            ops::create_environment(&bench.collection, "Local").unwrap();
            let mut r = Request::new("List", "GET", server.url("/echo"));
            r.script_req = push("r", "pre");
            r.script_res = format!("{} bru.setEnvVar('seen', res.status);", push("r", "post"));
            r.tests = push("r", "test");
            let path = ops::create_request(&bench.collection, &folder, r).unwrap();
            bench.reload();
            let exec = bench.run(&path, Some("Local"));
            assert!(exec.passed(), "{exec:#?}");
            let order = bench.session.lock().unwrap().runtime(&root)["order"].clone();
            let expected = match flow {
                Flow::Sandwich => "pre:c pre:f pre:r post:r post:f post:c test:r test:f test:c ",
                Flow::Sequential => "pre:c pre:f pre:r post:c post:f post:r test:c test:f test:r ",
            };
            assert_eq!(order, json!(expected), "{flow:?}");
            // The environment value set by the script is there next time.
            let changes = bench.session.lock().unwrap().env_changes(&root, "Local");
            assert_eq!(changes.get("seen"), Some(&Some(json!(200))));
            let mut ctx = Context::default();
            apply_env(&mut ctx, &changes);
            assert_eq!(ctx.environment.unwrap().vars[0].value, "200");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn digest_answers_the_challenge() {
        let server = TestServer::api();
        let dir = temp("digest");
        let root = dir.join("api");
        let mut bench = Bench::new(&root, Format::Bru);
        let mut r = Request::new("Digest", "GET", server.url("/digest?x=1"));
        r.auth = Auth {
            mode: AuthMode::Digest,
            digest: Some(Credentials {
                username: "ana".into(),
                password: "{{pw}}".into(),
            }),
            ..Auth::default()
        };
        r.vars_req.push(Variable::new("pw", "pw"));
        r.assertions.push(Assertion {
            expression: "res.body.user".into(),
            value: "eq ana".into(),
            enabled: true,
            ..Assertion::default()
        });
        let path = ops::create_request(&bench.collection, &root, r).unwrap();
        bench.reload();
        let exec = bench.run(&path, None);
        assert_eq!(
            exec.response.as_ref().map(|r| r.status),
            Some(200),
            "{exec:#?}"
        );
        assert!(exec.passed(), "{exec:#?}");
        assert!(exec.warnings.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_body_follows_the_body_mode() {
        let mut body = Body {
            mode: BodyMode::Json,
            ..Body::default()
        };
        set_body(&mut body, &json!({"a": 1}));
        assert_eq!(body.json, "{\n  \"a\": 1\n}");
        body.mode = BodyMode::FormUrlEncoded;
        set_body(&mut body, &json!({"x": "1", "y": 2}));
        assert_eq!(
            body.form_urlencoded,
            vec![KeyValue::new("x", "1"), KeyValue::new("y", "2")]
        );
        set_body(&mut body, &json!("raw"));
        assert_eq!(
            (body.mode.clone(), body.text.as_str()),
            (BodyMode::Text, "raw")
        );
        set_body(&mut body, &Value::Null);
        assert_eq!(body.mode, BodyMode::None);
    }
    // -----------------------------------------------------------------------
    // L-27 and L-29

    #[test]
    fn scripts_send_requests_run_others_and_use_the_cookie_jar() {
        let server = TestServer::api();
        for format in [Format::Yaml, Format::Bru] {
            let dir = temp(&format!("host-{format:?}"));
            let root = dir.join("api");
            let mut bench = Bench::new(&root, format);
            let mut defaults = Defaults::default();
            defaults
                .vars_req
                .push(Variable::new("base", server.url("")));
            ops::set_collection_defaults(&bench.collection, &defaults).unwrap();
            let auth = ops::create_folder(&bench.collection, &root, "auth").unwrap();
            bench.reload();
            let mut login = Request::new("Login", "POST", "{{base}}/token");
            login.body.mode = BodyMode::FormUrlEncoded;
            login.body.form_urlencoded = vec![
                KeyValue::new("grant_type", "client_credentials"),
                KeyValue::new("client_id", crate::testing::CLIENT_ID),
                KeyValue::new("client_secret", crate::testing::CLIENT_SECRET),
            ];
            login.script_res = "bru.setVar('token', res.body.access_token); bru.setVar('ran', (bru.getVar('ran') || 0) + 1);".into();
            ops::create_request(&bench.collection, &auth, login).unwrap();
            let mut main = Request::new("Main", "GET", "{{base}}/echo");
            main.script_req = r#"
                bru.setVar('before', 'kept');
                const login = await bru.runRequest('auth/Login');
                bru.setVar('loginStatus', login.status);
                bru.setVar('loginToken', login.data.access_token);
                const missing = await bru.runRequest('auth/nope');
                bru.setVar('missing', missing.message);
                const set = await bru.sendRequest({ url: bru.interpolate('{{base}}/cookie/set') });
                bru.setVar('setStatus', set.status);
                req.setHeader('X-Token', bru.getVar('token'));
                await bru.cookies.jar().setCookie(bru.interpolate('{{base}}/'), 'lang', 'pt');
            "#
            .into();
            main.tests = r#"
                test('the jar', () => {
                  expect(bru.cookies.get('session')).to.equal('abc123');
                  expect(res.body.headers.cookie).to.include('session=abc123').and.include('lang=pt');
                });
                test('the token from the other run', () => expect(res.body.headers['x-token']).to.equal(bru.getVar('loginToken')));
                const axios = require('axios');
                const r = await axios.get(bru.interpolate('{{base}}/echo'), { params: { a: 1 } });
                test('axios on the transport', () => {
                  expect(r.data.query.a).to.equal('1');
                  expect(r.data.headers.cookie).to.include('session=abc123');
                });
                test('fetch on the transport', async () => {
                  const r = await fetch(bru.interpolate('{{base}}/status/404'));
                  expect(r.status).to.equal(404);
                });
                await bru.cookies.clear();
                test('cleared', () => expect(bru.cookies.count()).to.equal(0));
            "#
            .into();
            let main_path = ops::create_request(&bench.collection, &root, main).unwrap();
            bench.reload();
            let exec = bench.run(&main_path, None);
            assert!(exec.passed(), "{format:?} {exec:#?}");
            assert_eq!(exec.tests.len(), 5);
            let runtime = bench.session.lock().unwrap().runtime(&root);
            assert_eq!(runtime["before"], json!("kept"), "the caller's variables");
            assert_eq!(runtime["ran"], json!(1));
            assert_eq!(runtime["loginStatus"], json!(200));
            assert_eq!(runtime["token"], json!(ACCESS_TOKEN));
            assert_eq!(runtime["setStatus"], json!(200));
            assert!(runtime["missing"].as_str().unwrap().contains("no request"));
            // bru.cookies.clear() cleared the jar the IDE sends from.
            assert!(bench.jar.lock().unwrap().cookies().is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn persisted_environment_values_are_written_as_bruno_writes_them() {
        let server = TestServer::api();
        for format in [Format::Bru, Format::Yaml] {
            let dir = temp(&format!("persist-{format:?}"));
            let project = dir.clone();
            let root = dir.join("api");
            let store = Store::new(&dir.join("state"), &project, &dir.join("globals.json"));
            let mut bench = Bench::new(&root, format);
            bench.session = Mutex::new(Session::persistent(store));
            let env_path = ops::create_environment(&bench.collection, "Local").unwrap();
            bench.reload();
            ops::save_environment(
                &bench.collection,
                &env_path,
                &Environment {
                    name: "Local".into(),
                    vars: vec![
                        EnvVar::new("host", "localhost"),
                        EnvVar {
                            secret: true,
                            ..EnvVar::new("apiKey", "")
                        },
                        EnvVar {
                            enabled: false,
                            ..EnvVar::new("token", "old")
                        },
                    ],
                    ..Environment::default()
                },
            )
            .unwrap();
            let mut r = Request::new("Set", "GET", server.url("/echo"));
            r.script_res = r#"
                bru.setEnvVar('host', 'api.example.com', { persist: true });
                bru.setEnvVar('token', 't-1', { persist: true });
                bru.setEnvVar('count', 3, { persist: true });
                bru.setEnvVar('flags', { a: [1] }, { persist: true });
                bru.setEnvVar('apiKey', 'rotated', { persist: true });
                bru.setEnvVar('temp', 'session only');
            "#
            .into();
            let path = ops::create_request(&bench.collection, &root, r).unwrap();
            bench.reload();
            let exec = bench.run(&path, Some("Local"));
            assert!(exec.passed(), "{format:?} {exec:#?}");
            let env = crate::collection::File::<Environment>::open(format, &env_path)
                .unwrap()
                .value;
            let mut vars: Vec<(&str, &str, bool, bool, Vec<String>)> = env
                .vars
                .iter()
                .map(|v| {
                    (
                        v.name.as_str(),
                        v.value.as_str(),
                        v.enabled,
                        v.secret,
                        v.annotations.clone(),
                    )
                })
                .collect();
            vars.sort_by_key(|v| (v.0, v.2));
            assert_eq!(
                vars,
                [
                    ("apiKey", "", true, true, vec![]),
                    ("count", "3", true, false, vec!["@number".to_string()]),
                    (
                        "flags",
                        "{\"a\":[1]}",
                        true,
                        false,
                        vec!["@object".to_string()]
                    ),
                    ("host", "api.example.com", true, false, vec![]),
                    ("token", "old", false, false, vec![]),
                    ("token", "t-1", true, false, vec![]),
                ],
                "{format:?}"
            );
            let text = std::fs::read_to_string(&env_path).unwrap();
            assert!(
                !text.contains("rotated") && !text.contains("session only"),
                "{text}"
            );
            assert_eq!(
                crate::secrets::Secrets::load(&project).get(&root, "Local", "apiKey"),
                Some("rotated")
            );
            // The typed value reads back typed.
            let ctx = Context {
                environment: Some(env),
                ..Context::default()
            };
            assert_eq!(env_values(&ctx, &BTreeMap::new())["count"], json!(3));
            // Without persist it stays in the session (kept by the IDE).
            assert_eq!(
                bench
                    .session
                    .lock()
                    .unwrap()
                    .env_changes(&root, "Local")
                    .get("temp"),
                Some(&Some(json!("session only")))
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_session_survives_a_restart_of_the_ide() {
        let server = TestServer::api();
        let dir = temp("restart");
        let root = dir.join("api");
        let store = Store::new(&dir.join("state"), &dir, &dir.join("globals.json"));
        let mut bench = Bench::new(&root, Format::Yaml);
        bench.session = Mutex::new(Session::persistent(store.clone()));
        ops::create_environment(&bench.collection, "Local").unwrap();
        let mut r = Request::new("Login", "GET", server.url("/cookie/set"));
        r.auth = Auth {
            mode: AuthMode::OAuth2,
            oauth2: Some(OAuth2 {
                grant_type: "client_credentials".into(),
                access_token_url: server.url("/token"),
                client_id: crate::testing::CLIENT_ID.into(),
                client_secret: crate::testing::CLIENT_SECRET.into(),
                ..OAuth2::default()
            }),
            ..Auth::default()
        };
        r.script_res = "bru.setVar('user', 'ana'); bru.setEnvVar('seen', res.status);".into();
        let path = ops::create_request(&bench.collection, &root, r).unwrap();
        bench.reload();
        // The jar the IDE sends with is the session's.
        let jar = bench.session.lock().unwrap().jar(&root);
        let exec = {
            let request = crate::collection::File::<Request>::open(Format::Yaml, &path)
                .unwrap()
                .value;
            let ctx = Context::load(&bench.collection, &path, Some("Local"), &Secrets::default());
            let open = |_: &str| Err::<(), String>("no browser".into());
            let setup = Setup {
                collection: &bench.collection,
                environment: Some("Local"),
                flow: Flow::Sandwich,
                options: Options::default(),
                jar: &jar,
                session: &bench.session,
                cancel: &bench.cancel,
                open_url: &open,
                runner: false,
                iteration: None,
            };
            execute(&request, &path, &ctx, &setup)
        };
        assert!(exec.passed(), "{exec:#?}");
        {
            let mut s = bench.session.lock().unwrap();
            s.set_verify_tls(&root, false);
            s.set_limits(
                &root,
                Limits {
                    timeout: Duration::from_secs(9),
                    memory: 32 << 20,
                },
            );
        }
        drop(bench);

        // The IDE starts again.
        let mut again = Session::persistent(store.clone());
        assert_eq!(again.runtime(&root), Map::new(), "read when first used");
        again.ensure(&root);
        assert_eq!(again.runtime(&root)["user"], json!("ana"));
        assert_eq!(
            again.env_changes(&root, "Local").get("seen"),
            Some(&Some(json!(200)))
        );
        let url = url::Url::parse(&server.url("/echo")).unwrap();
        assert_eq!(
            again.jar(&root).lock().unwrap().header_for(&url).as_deref(),
            Some("session=abc123")
        );
        assert!(!again.verify_tls(&root));
        assert_eq!(again.limits(&root).timeout, Duration::from_secs(9));
        let tokens = again.tokens_of(&root);
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].1.access_token, ACCESS_TOKEN);
        // The token is with the secrets, not in the session file.
        let state = std::fs::read_to_string(store.file(&root)).unwrap();
        assert!(!state.contains(ACCESS_TOKEN));
        assert!(
            std::fs::read_to_string(dir.join(crate::secrets::LOCAL_FILE))
                .unwrap()
                .contains(ACCESS_TOKEN)
        );
        // Clearing is kept too.
        again.clear_tokens(&root);
        again.clear_runtime(&root);
        again.jar(&root).lock().unwrap().clear();
        again.save(&root).unwrap();
        let mut third = Session::persistent(store);
        assert!(third.tokens_of(&root).is_empty());
        assert!(third.runtime(&root).is_empty());
        assert!(third.jar(&root).lock().unwrap().cookies().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn global_environments_feed_requests_and_scripts_change_them() {
        let server = TestServer::api();
        let dir = temp("globals");
        let root = dir.join("api");
        let globals = dir.join("config/http-global-environments.json");
        let mut bench = Bench::new(&root, Format::Bru);
        let mut session = Session::persistent(Store::new(&dir.join("state"), &dir, &globals));
        session.globals.environments.push(Environment {
            name: "Shared".into(),
            vars: vec![
                EnvVar::new("gbase", server.url("")),
                EnvVar::new("region", "eu"),
                EnvVar {
                    secret: true,
                    ..EnvVar::new("gkey", "g-secret")
                },
            ],
            ..Environment::default()
        });
        session.globals.active = Some("Shared".into());
        bench.session = Mutex::new(session);
        let mut r = Request::new("Global", "GET", "{{gbase}}/echo?region={{regionReq}}");
        r.vars_req
            .push(Variable::new("regionReq", "{{region}}-req"));
        r.tests = r#"
            test('the URL used the global', () => expect(res.body.query.region).to.equal('eu-req'));
            test('read', () => expect(bru.getGlobalEnvVar('region')).to.equal('eu'));
            test('secret', () => expect(bru.getSecretVar('gkey')).to.equal('g-secret'));
            bru.setGlobalEnvVar('region', 'us');
            bru.setGlobalEnvVar('added', 1);
        "#
        .into();
        let path = ops::create_request(&bench.collection, &root, r).unwrap();
        bench.reload();
        let exec = bench.run(&path, None);
        assert!(exec.passed(), "{exec:#?}");
        let saved = crate::globals::GlobalEnvironments::load(&globals);
        let vars: Vec<(String, String)> = saved
            .active_environment()
            .unwrap()
            .vars
            .iter()
            .map(|v| (v.name.clone(), v.value.clone()))
            .collect();
        assert_eq!(
            vars,
            [
                ("gbase".to_string(), server.url("")),
                ("region".into(), "us".into()),
                ("gkey".into(), "g-secret".into()),
                ("added".into(), "1".into()),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Manual check with real npm packages (not run by CI):
    /// `PHPIDE_MANUAL_DIR=/dir/with/node_modules PHPIDE_MANUAL_SCRIPT=/x.js
    /// cargo test -p phpide-http --lib manual_npm -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn manual_npm() {
        let server = TestServer::api();
        let base = PathBuf::from(std::env::var("PHPIDE_MANUAL_DIR").unwrap());
        let code = std::fs::read_to_string(std::env::var("PHPIDE_MANUAL_SCRIPT").unwrap()).unwrap();
        let root = base.join(format!("manual-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut bench = Bench::new(&root, Format::Bru);
        // The packages are in `base/node_modules`, beside the collection:
        // the folder joins the scripts' roots, as a user's bruno.json would.
        let config = root.join("bruno.json");
        let mut json: Value =
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        json["scripts"] = serde_json::json!({ "additionalContextRoots": [".."] });
        std::fs::write(&config, json.to_string()).unwrap();
        let mut r = Request::new("Manual", "GET", server.url("/echo"));
        r.vars_req.push(Variable::new("base", server.url("")));
        r.tests = code;
        let path = ops::create_request(&bench.collection, &root, r).unwrap();
        bench.reload();
        let exec = bench.run(&path, None);
        for l in &exec.logs {
            println!("[{}] {}", l.level, l.text);
        }
        for t in &exec.tests {
            println!(
                "{} {}{}",
                if t.passed { "PASS" } else { "FAIL" },
                t.name,
                t.error
                    .as_deref()
                    .map(|e| format!(" — {e}"))
                    .unwrap_or_default()
            );
        }
        for e in &exec.script_errors {
            println!("ERROR {e}");
        }
        println!("error: {:?}", exec.error);
        let _ = std::fs::remove_dir_all(&root);
    }
}
