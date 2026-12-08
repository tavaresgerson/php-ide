//! Collection and folder runs (20.3) in the Run tool window: an HTTP
//! Collection run configuration runs in a thread of the IDE
//! (`phpide_http::runner`) as a task session, whose TeamCity messages make
//! the test tree (a suite per collection, folder and request, a test per
//! assertion and `test()`), with Rerun, Rerun Failed and Stop.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use phpide_http::client::CancelToken;
use phpide_http::runner::{self, Plan, Shared};
use phpide_run::config::{RunConfig, RunKind};
use phpide_run::session::TaskStarter;

use crate::toolwindows::ToolWindow;
use crate::PhpIdeApp;

/// `path` relative to `base` when it is inside it.
fn relative(path: &Path, base: &Path) -> PathBuf {
    path.strip_prefix(base)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| path.to_path_buf())
}

/// A run configuration for the collection at `root`, or for its folder
/// `dir`, with the collection's environment in use.
pub(crate) fn config_for(app: &PhpIdeApp, root: &Path, dir: Option<&Path>) -> Option<RunConfig> {
    let collection = app.http.collections.iter().find(|c| c.root == root)?;
    let project = app.ws.root.as_path();
    let folder = dir.filter(|d| *d != root);
    let name = match folder.and_then(|d| collection.entry(d)) {
        Some(entry) => format!("{} › {}", collection.name, entry.name()),
        None => collection.name.clone(),
    };
    let id = relative(folder.unwrap_or(root), project);
    Some(RunConfig::new(
        format!("http-{}", id.display()),
        name,
        RunKind::HttpCollection {
            collection: relative(root, project),
            folder: folder.map(|d| relative(d, root)),
            environment: app.http.environments.get(root).cloned(),
            delay_ms: 0,
            bail: false,
            requests: Vec::new(),
        },
    ))
}

/// Runs the collection or folder at `path` (the HTTP Client's Run).
pub(crate) fn run_path(app: &mut PhpIdeApp, path: &Path) {
    let Some(root) = app.http.collection_of(path).map(|c| c.root.clone()) else {
        return;
    };
    let dir = (path != root).then_some(path);
    if let Some(config) = config_for(app, &root, dir) {
        app.add_temporary(config.clone());
        app.run_config(config, false);
    }
}

impl PhpIdeApp {
    /// Starts an HTTP Collection configuration in the Run tool window.
    pub(crate) fn run_http_collection(&mut self, config: RunConfig) {
        let RunKind::HttpCollection {
            collection,
            folder,
            environment,
            delay_ms,
            bail,
            requests,
        } = &config.kind
        else {
            return;
        };
        let issues = config.validate(&self.ws.root);
        if RunConfig::has_errors(&issues) {
            if let Some(issue) = issues.first() {
                self.ws.message = format!("{}: {}", config.name, issue.message);
            }
            return;
        }
        // The run reads the request files: the edits go first.
        for error in self.http.tabs.save_all() {
            self.ws.message = error;
        }
        let root = if collection.is_absolute() {
            collection.clone()
        } else {
            self.ws.root.join(collection)
        };
        let plan = Plan {
            folder: folder.as_ref().map(|f| root.join(f)),
            environment: environment.clone(),
            delay: Duration::from_millis(*delay_ms),
            bail: *bail,
            only: requests.iter().map(|r| root.join(r)).collect(),
            collection: root,
        };
        // The collection's jar and "Verify TLS" (kept by the IDE).
        let jar = self.http.jar(&plan.collection);
        let session = self.http.session.clone();
        let secrets = self.http.secrets.clone();
        let verify_tls = self.http.verify_tls(&plan.collection);
        let prefs = self.http.prefs.clone();
        let spill_after = self.http.spill_after;
        let asks = self.http.mfa.asks.clone();
        let description = format!("HTTP run: {}", config.name);
        let label = description.clone();
        let starter: TaskStarter = Arc::new(move || {
            let (plan, jar, session, secrets, prefs) = (
                plan.clone(),
                jar.clone(),
                session.clone(),
                secrets.clone(),
                prefs.clone(),
            );
            let asks = asks.clone();
            phpide_exec::spawn_task(label.clone(), move |out| {
                let cancel = CancelToken::new();
                let stop = cancel.clone();
                out.on_cancel(move || stop.cancel());
                let open = |url: &str| crate::services::desktop::open_url(url);
                let shared = Shared {
                    options: super::tabs::options(&prefs, verify_tls, spill_after),
                    jar: &jar,
                    session: &session,
                    secrets: &secrets,
                    cancel: &cancel,
                    open_url: &open,
                };
                let mfa = asks.prompt(cancel.clone());
                let report = phpide_http::aws::with_mfa_prompt(mfa, || {
                    runner::run(&plan, &shared, &mut |line| out.line(line))
                });
                match report {
                    Ok(report) => i32::from(report.failed() > 0),
                    Err(e) => {
                        out.err_line(e);
                        2
                    }
                }
            })
        });
        if !config.allow_multiple_instances {
            for id in self.rd.manager.live_for(&config.id) {
                self.rd.manager.stop(id);
            }
        }
        self.tw.set_visible(ToolWindow::Run, true);
        let id = self.rd.manager.start_task(config, &description, starter);
        self.rd.selected = Some(id);
    }
}

/// The configuration that runs again the requests with a failed check in
/// the test tree (Rerun Failed Tests).
pub(crate) fn failed_config(
    config: &RunConfig,
    project: &Path,
    failed: &[PathBuf],
) -> Option<RunConfig> {
    let RunKind::HttpCollection { collection, .. } = &config.kind else {
        return None;
    };
    let root = if collection.is_absolute() {
        collection.clone()
    } else {
        project.join(collection)
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for file in failed {
        let rel = relative(file, &root);
        if !files.contains(&rel) {
            files.push(rel);
        }
    }
    if files.is_empty() {
        return None;
    }
    let mut config = config.clone();
    config.id = format!("{}-failed", config.id);
    if !config.name.starts_with("Failed in ") {
        config.name = format!("Failed in {}", config.name);
    }
    if let RunKind::HttpCollection { requests, .. } = &mut config.kind {
        *requests = files;
    }
    Some(config)
}
