//! A request's whole run (20.1–20.3), as Bruno does it: the pre-request
//! scripts (collection, folders, request) see and change the request
//! before its variables are replaced; then the auth, the send, and after
//! the response `vars:post-response`, the post-response scripts, the
//! assertions and the tests — in the collection's script flow (sandwich
//! or sequential).
//!
//! What scripts set (`bru.setVar`, `bru.setEnvVar`) and the OAuth 2
//! tokens live in a [`Session`] shared by the IDE's sends and runs while
//! it is open; none of it is written to the collection.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::client::{self, CancelToken, Options, Response, WireRequest};
use crate::collection::{Collection, Format};
use crate::cookies::CookieJar;
use crate::model::*;
use crate::oauth2::{self, Token};
use crate::prepare::{self, Context};
use crate::script::{self, Check, LogLine, ScriptError, Source};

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

/// What the IDE's sends and runs share while it is open.
#[derive(Debug, Default)]
pub struct Session {
    /// Runtime variables, by collection.
    runtime: HashMap<PathBuf, Map<String, Value>>,
    /// Environment values set (`Some`) or deleted (`None`) by scripts, by
    /// collection and environment.
    env: HashMap<(PathBuf, String), BTreeMap<String, Option<Value>>>,
    /// OAuth 2 tokens, by [`oauth2::cache_key`].
    pub tokens: HashMap<String, Token>,
}

impl Session {
    /// The runtime variables of the collection at `root`.
    pub fn runtime(&self, root: &Path) -> Map<String, Value> {
        self.runtime.get(root).cloned().unwrap_or_default()
    }

    pub fn clear_runtime(&mut self, root: &Path) {
        self.runtime.remove(root);
    }

    /// Puts the runtime variables and what scripts changed in the
    /// environment in `ctx` (what the request's variables show and use).
    pub fn apply(&self, ctx: &mut Context, root: &Path, environment: &str) {
        apply_env(ctx, &self.env_changes(root, environment));
        ctx.runtime = self
            .runtime(root)
            .iter()
            .map(|(k, v)| (k.clone(), var_text(v)))
            .collect();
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

/// Runs `request` (the file at `path`): scripts, auth, send, checks.
/// `ctx` is what the request inherits, loaded from the files.
pub fn execute(request: &Request, path: &Path, ctx: &Context, setup: &Setup) -> Execution {
    let mut exec = Execution::default();
    let root = setup.collection.root.clone();
    let env_name = setup.environment.unwrap_or_default().to_string();
    let (mut runtime, mut changes) = {
        let session = lock(setup.session);
        (
            session.runtime(&root),
            session.env_changes(&root, &env_name),
        )
    };
    let auth = ctx.effective_auth(request).0.clone();
    let scripts = scripts(request, ctx, setup.flow, setup.collection, path);
    let mut view = request_view(request, ctx, &auth);

    // Before the request.
    if scripts.pre.iter().any(|s| !s.code.trim().is_empty()) {
        let env = env_values(ctx, &changes);
        let mut input = phase_input(request, ctx, setup, &runtime, &env, &view);
        input["scripts"] = Value::Array(scripts.pre.iter().map(Source::to_json).collect());
        let out = script::run(&input, script::TIMEOUT);
        absorb(&mut exec, &out, setup, &root, &env_name, &env);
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
    let mut ctx = ctx.clone();
    apply_env(&mut ctx, &changes);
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
            let value = crate::digest::authorization(
                &challenge,
                user,
                password,
                &wire.method,
                &uri,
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
        let mut input = phase_input(request, &ctx, setup, &runtime, &env, &view);
        input["res"] = response_view(&response);
        input["varsRes"] = Value::Array(vars_res);
        input["scripts"] = Value::Array(scripts.post.iter().map(Source::to_json).collect());
        input["asserts"] = Value::Array(asserts);
        input["tests"] = Value::Array(scripts.tests.iter().map(Source::to_json).collect());
        let out = script::run(&input, script::TIMEOUT);
        absorb(&mut exec, &out, setup, &root, &env_name, &env);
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
    let iteration = setup.iteration.map(|i| {
        let i = lock(i);
        json!({"index": i.index, "total": i.total, "data": i.data})
    });
    json!({
        "iteration": iteration,
        "mode": if setup.runner { "runner" } else { "standalone" },
        "cwd": setup.collection.root.to_string_lossy(),
        "envName": setup.environment.unwrap_or_default(),
        "collectionName": setup.collection.name,
        "vars": {
            "runtime": runtime,
            "request": enabled(&request.vars_req),
            "folder": folder,
            "env": env,
            "collection": enabled(&ctx.collection.defaults.vars_req),
            "process": process,
        },
        "req": view,
    })
}

/// Keeps what a phase's scripts did.
fn absorb(
    exec: &mut Execution,
    out: &script::Output,
    setup: &Setup,
    root: &Path,
    env_name: &str,
    env_before: &Map<String, Value>,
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
}

/// The environment's values for the scripts: the file's, then what
/// scripts changed.
fn env_values(ctx: &Context, changes: &BTreeMap<String, Option<Value>>) -> Map<String, Value> {
    let mut env: Map<String, Value> = ctx
        .environment
        .iter()
        .flat_map(|e| &e.vars)
        .filter(|v| v.enabled && !v.name.is_empty())
        .map(|v| (v.name.clone(), Value::String(v.value.clone())))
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
}
