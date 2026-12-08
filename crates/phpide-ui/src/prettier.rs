//! Prettier, run from the project's own installation (L-41).
//!
//! Prettier has no language server: the IDE runs a small Node helper (its
//! script is embedded here and written to the IDE's data folder) that loads
//! the Prettier of the project's `node_modules` — 2 (CommonJS) or 3 (ES
//! modules) — and formats with the project's configuration (`.prettierrc*`,
//! `prettier.config.*`, the `prettier` key of `package.json`,
//! `.editorconfig`), its plugins and its ignore files (`.prettierignore`,
//! and `.gitignore` with Prettier 3, as the CLI does). The helper lives as
//! long as the frontend servers and speaks JSON lines over stdio (see the
//! script's header).
//!
//! Its answer (the formatted text) becomes the small edits that turn the
//! buffer into it ([`crate::fe_format::text_edits`]), so the caret, the
//! undo history and the unchanged lines stay as they are.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use serde_json::{json, Value};

use crate::fe_install::FeEnv;

/// The helper's script.
pub const HELPER: &str = include_str!("prettier_helper.mjs");

/// The files Prettier formats (its own languages; plugins add more, and
/// the helper says when a file has no parser).
pub const PRETTIER_EXTS: &[&str] = &[
    "js",
    "jsx",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "mts",
    "cts",
    "json",
    "jsonc",
    "json5",
    "css",
    "scss",
    "less",
    "html",
    "htm",
    "vue",
    "md",
    "markdown",
    "mdx",
    "yaml",
    "yml",
    "graphql",
    "gql",
    "handlebars",
    "hbs",
];

/// Whether Prettier formats the file.
pub fn accepts(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| PRETTIER_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// The version of the Prettier in the project's `node_modules`.
pub fn project_version(root: &Path) -> Option<String> {
    crate::fe_install::package_version(&root.join("node_modules/prettier"))
}

/// Writes the helper's script into the IDE's data folder (again when this
/// IDE's script differs); its path.
pub fn helper_script(env: &FeEnv) -> Result<PathBuf, String> {
    let dir = env
        .data
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("phpide-frontend"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join("prettier-helper.mjs");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(HELPER) {
        // Written beside, then moved: a helper starting meanwhile never
        // reads half a script.
        let partial = dir.join(format!("prettier-helper.{}.partial", std::process::id()));
        std::fs::write(&partial, HELPER).map_err(|e| format!("{}: {e}", partial.display()))?;
        std::fs::rename(&partial, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(path)
}

/// How the helper is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum HelperState {
    Starting,
    /// Prettier loaded: its version.
    Ready(String),
    Failed(String),
}

/// The running helper.
pub struct PrettierHelper {
    writer: Mutex<Box<dyn Write + Send>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>>,
    next_id: AtomicU64,
    state: Arc<Mutex<HelperState>>,
    log: Arc<Mutex<Vec<String>>>,
    child: Mutex<Option<Child>>,
    stopping: Arc<AtomicBool>,
}

impl PrettierHelper {
    /// Starts the helper with `node` for the project at `root`.
    pub fn spawn(
        node: &Path,
        script: &Path,
        root: &Path,
        env: Vec<(OsString, OsString)>,
    ) -> Result<PrettierHelper, String> {
        let mut command = Command::new(node);
        command.arg(script).arg(root).current_dir(root).envs(env);
        let mut child = phpide_core::host::on_host(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", node.display()))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        Ok(PrettierHelper::connect(
            Box::new(stdin),
            Box::new(stdout),
            Some(Box::new(stderr)),
            Some(child),
        ))
    }

    /// Talks to a helper over any pair of streams (a process, or a fake
    /// one in tests).
    pub fn connect(
        input: Box<dyn Write + Send>,
        output: Box<dyn Read + Send>,
        stderr: Option<Box<dyn Read + Send>>,
        child: Option<Child>,
    ) -> PrettierHelper {
        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Value>>>> = Arc::default();
        let state = Arc::new(Mutex::new(HelperState::Starting));
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let stopping = Arc::new(AtomicBool::new(false));
        {
            let (pending, state, log, stopping) = (
                pending.clone(),
                state.clone(),
                log.clone(),
                stopping.clone(),
            );
            std::thread::Builder::new()
                .name("prettier-helper".into())
                .spawn(move || {
                    for line in BufReader::new(output).lines().map_while(Result::ok) {
                        let Ok(message) = serde_json::from_str::<Value>(&line) else {
                            push_log(&log, line);
                            continue;
                        };
                        if let Some(ready) = message["ready"].as_bool() {
                            *state.lock().unwrap() = if ready {
                                HelperState::Ready(
                                    message["version"].as_str().unwrap_or("").to_string(),
                                )
                            } else {
                                HelperState::Failed(
                                    message["error"]
                                        .as_str()
                                        .unwrap_or("no Prettier")
                                        .to_string(),
                                )
                            };
                            continue;
                        }
                        let sender = message["id"]
                            .as_u64()
                            .and_then(|id| pending.lock().unwrap().remove(&id));
                        match sender {
                            Some(sender) => {
                                let _ = sender.send(message);
                            }
                            None => push_log(&log, line),
                        }
                    }
                    // The helper ended: whoever waits is told (the
                    // receivers see the end of their channel).
                    pending.lock().unwrap().clear();
                    let mut state = state.lock().unwrap();
                    if !matches!(*state, HelperState::Failed(_)) {
                        *state = HelperState::Failed(if stopping.load(Ordering::SeqCst) {
                            "stopped".into()
                        } else {
                            "the Prettier helper stopped".into()
                        });
                    }
                })
                .expect("prettier helper thread");
        }
        if let Some(stderr) = stderr {
            let log = log.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    push_log(&log, line);
                }
            });
        }
        PrettierHelper {
            writer: Mutex::new(input),
            pending,
            next_id: AtomicU64::new(1),
            state,
            log,
            child: Mutex::new(child),
            stopping,
        }
    }

    pub fn state(&self) -> HelperState {
        self.state.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub fn running(&self) -> bool {
        matches!(self.state(), HelperState::Ready(_))
    }

    /// "Prettier 3.3.3".
    pub fn label(&self) -> String {
        match self.state() {
            HelperState::Ready(version) if !version.is_empty() => format!("Prettier {version}"),
            _ => "Prettier".to_string(),
        }
    }

    /// What the helper wrote besides its answers (Node's errors).
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn request(&self, mut message: Value) -> mpsc::Receiver<Value> {
        let (tx, rx) = mpsc::channel();
        if self.stopping.load(Ordering::SeqCst) || matches!(self.state(), HelperState::Failed(_)) {
            // Nobody will answer: the receiver sees the end of its channel.
            return rx;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        message["id"] = json!(id);
        self.pending.lock().unwrap().insert(id, tx);
        let line = format!("{message}\n");
        let mut writer = self.writer.lock().unwrap();
        if writer
            .write_all(line.as_bytes())
            .and_then(|_| writer.flush())
            .is_err()
        {
            // Gone: the receiver sees the end of its channel.
            self.pending.lock().unwrap().remove(&id);
        }
        rx
    }

    /// Formats `text` (the file at `path`), or only the range of UTF-16
    /// offsets `range`; the helper's answer.
    pub fn format(
        &self,
        path: &Path,
        text: &str,
        range: Option<(usize, usize)>,
    ) -> mpsc::Receiver<Value> {
        let mut message = json!({
            "method": "format",
            "file": path.to_string_lossy(),
            "text": text,
        });
        if let Some((start, end)) = range {
            message["rangeStart"] = json!(start);
            message["rangeEnd"] = json!(end);
        }
        self.request(message)
    }

    /// [`format`](Self::format), answered as LSP text edits on `text` (or
    /// `{"formatMessage"}` / `{"formatError"}` when there is nothing to
    /// apply).
    pub fn format_edits(
        &self,
        path: &Path,
        text: &str,
        range: Option<(usize, usize)>,
    ) -> mpsc::Receiver<Value> {
        let answer = self.format(path, text, range);
        let (tx, rx) = mpsc::channel();
        let (text, name) = (
            text.to_string(),
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        std::thread::spawn(move || {
            if let Ok(answer) = answer.recv() {
                let _ = tx.send(edits_of_answer(&text, &answer, &name));
            }
        });
        rx
    }

    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        // Closing its input ends the helper; then it is waited for.
        *self.writer.lock().unwrap() = Box::new(std::io::sink());
        if let Some(mut child) = self.child.lock().unwrap().take() {
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while std::time::Instant::now() < deadline {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

impl Drop for PrettierHelper {
    fn drop(&mut self) {
        self.stop();
    }
}

fn push_log(log: &Mutex<Vec<String>>, line: String) {
    let mut log = log.lock().unwrap();
    if log.len() >= 200 {
        log.remove(0);
    }
    log.push(line);
}

/// The helper's answer as edits on `text`, or a message.
pub fn edits_of_answer(text: &str, answer: &Value, name: &str) -> Value {
    if let Some(formatted) = answer["formatted"].as_str() {
        return Value::Array(crate::fe_format::text_edits(text, formatted));
    }
    if answer["ignored"].as_bool() == Some(true) {
        return json!({ "formatMessage": format!("{name} is ignored by the project's .prettierignore") });
    }
    if answer["unsupported"].as_bool() == Some(true) {
        return json!({ "formatMessage": format!("Prettier has no parser for {name}") });
    }
    let error = answer["error"].as_str().unwrap_or("no answer");
    json!({ "formatError": format!("Prettier could not format {name}: {error}") })
}

/// A fake helper for tests: "formats" by collapsing runs of spaces, says
/// files named `ignored.*` are ignored and that `@@` is a syntax error.
#[cfg(test)]
pub fn fake(version: &str, delay: std::time::Duration) -> PrettierHelper {
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    let version = version.to_string();
    std::thread::spawn(move || {
        let mut out = server_out;
        let _ = writeln!(out, "{}", json!({ "ready": true, "version": version }));
        for line in BufReader::new(server_in).lines().map_while(Result::ok) {
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            std::thread::sleep(delay);
            let id = request["id"].clone();
            let file = request["file"].as_str().unwrap_or("");
            let text = request["text"].as_str().unwrap_or("");
            let answer = if file.contains("ignored.") {
                json!({ "id": id, "ignored": true })
            } else if text.contains("@@") {
                json!({ "id": id, "error": "SyntaxError: Unexpected token (1:1)" })
            } else {
                let units: Vec<u16> = text.encode_utf16().collect();
                let (start, end) =
                    match (request["rangeStart"].as_u64(), request["rangeEnd"].as_u64()) {
                        (Some(s), Some(e)) => (s as usize, (e as usize).min(units.len())),
                        _ => (0, units.len()),
                    };
                let head = String::from_utf16_lossy(&units[..start]);
                let mid = String::from_utf16_lossy(&units[start..end]);
                let tail = String::from_utf16_lossy(&units[end..]);
                let mut collapsed = String::new();
                for c in mid.chars() {
                    if !(c == ' ' && collapsed.ends_with(' ')) {
                        collapsed.push(c);
                    }
                }
                json!({ "id": id, "formatted": format!("{head}{collapsed}{tail}") })
            };
            if writeln!(out, "{answer}").is_err() {
                break;
            }
        }
    });
    PrettierHelper::connect(Box::new(client_out), Box::new(client_in), None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_helper_answers_with_edits_and_messages() {
        let helper = fake("3.3.3", Duration::ZERO);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !helper.running() {
            assert!(std::time::Instant::now() < deadline, "{:?}", helper.state());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(helper.label(), "Prettier 3.3.3");
        let text = "const   a = 1;\nlet b  = 2;\n";
        let edits = helper
            .format_edits(Path::new("/p/a.ts"), text, None)
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let applied = crate::fe_format::apply_text_edits(text, edits.as_array().unwrap()).unwrap();
        assert_eq!(applied, "const a = 1;\nlet b = 2;\n");

        // A range: only the second line.
        let edits = helper
            .format_edits(Path::new("/p/a.ts"), text, Some((15, 26)))
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let applied = crate::fe_format::apply_text_edits(text, edits.as_array().unwrap()).unwrap();
        assert_eq!(applied, "const   a = 1;\nlet b = 2;\n");

        let ignored = helper
            .format_edits(Path::new("/p/ignored.ts"), text, None)
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(ignored["formatMessage"]
            .as_str()
            .unwrap()
            .contains(".prettierignore"));
        let error = helper
            .format_edits(Path::new("/p/a.ts"), "@@", None)
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(error["formatError"]
            .as_str()
            .unwrap()
            .contains("SyntaxError"));

        helper.stop();
        let gone = helper.format(Path::new("/p/a.ts"), text, None);
        assert!(gone.recv_timeout(Duration::from_secs(5)).is_err());
    }

    #[test]
    fn the_script_is_written_once_in_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let env = FeEnv {
            data: Some(dir.path().join("data")),
            path: None,
            dev_servers: false,
            node_dist: String::new(),
        };
        let path = helper_script(&env).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), HELPER);
        std::fs::write(&path, "old").unwrap();
        assert_eq!(helper_script(&env).unwrap(), path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), HELPER);
        assert!(accepts(Path::new("a.vue")) && accepts(Path::new("b.YML")));
        assert!(!accepts(Path::new("a.php")));
    }
}
