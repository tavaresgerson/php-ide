//! A fake frontend language server for the hermetic gates: real LSP over a
//! pair of pipes, in this process, so the client, the actions on save and
//! format on type run exactly as with TypeScript, Biome or ESLint.
//!
//! Its "formatting" collapses runs of spaces (the whole file, a range, or
//! the line of an on-type request), after an optional delay; its fix-all
//! turns `let ` into `const `. It can also update relative imports when
//! files move (`workspace/willRenameFiles`, computed like TypeScript: from
//! the files it knows, the open ones and the project's on disk) and link
//! the names of a tag and its closing tag (`linkedEditingRange`).

use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use phpide_lsp::{encode_frame, read_frame, LspClient};
use serde_json::{json, Value};

/// What the fake server can do.
#[derive(Debug, Clone, Default)]
pub struct Fake {
    pub formatting: bool,
    pub range_formatting: bool,
    /// On-type formatting trigger characters (none: no on-type support).
    pub on_type: Vec<&'static str>,
    /// The fix-all kind it answers (`source.fixAll.eslint`).
    pub fix_all: Option<&'static str>,
    /// How long it takes to answer a formatting or fix-all request.
    pub delay: Duration,
    /// Answers `workspace/willRenameFiles`, after this delay.
    pub will_rename: Option<Duration>,
    /// Answers `textDocument/linkedEditingRange`, with this word pattern.
    pub linked: Option<Option<&'static str>>,
    /// Every message received: its method and document (or request id).
    pub log: Option<Arc<Mutex<Vec<String>>>>,
}

fn collapse(text: &str) -> String {
    collapse_range(text, 0, text.chars().count())
}

/// Collapses runs of spaces in the chars `start..end` (indentation kept).
fn collapse_range(text: &str, start: usize, end: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (start, end) = (start.min(chars.len()), end.min(chars.len()));
    let mut out: String = chars[..start].iter().collect();
    let middle: String = chars[start..end].iter().collect();
    let mut collapsed = String::new();
    let mut at_line_start = start == 0 || chars[start - 1] == '\n';
    for c in middle.chars() {
        if c == ' ' && !at_line_start && collapsed.ends_with(' ') {
            continue;
        }
        if c != ' ' {
            at_line_start = c == '\n';
        }
        collapsed.push(c);
    }
    out.push_str(&collapsed);
    out.extend(&chars[end..]);
    out
}

fn char_range(text: &str, range: &Value) -> (usize, usize) {
    let probe = [json!({ "range": range, "newText": "" })];
    crate::fe_format::edits_to_chars(text, &probe)
        .and_then(|c| c.first().map(|(s, e, _)| (*s, *e)))
        .unwrap_or((0, 0))
}

/// The file a relative import names, among the files the server knows.
fn resolve(from: &Path, spec: &str, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let base = normalize(&from.parent()?.join(spec));
    ["", ".ts", ".tsx", ".js", "/index.ts"]
        .iter()
        .map(|ext| PathBuf::from(format!("{}{ext}", base.display())))
        .find(|p| exists(p) && p.extension().is_some())
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The import of `to` from a file in `dir`: `./x`, `../a/x` (no extension).
fn relative(dir: &Path, to: &Path) -> String {
    let to = to.with_extension("");
    let a: Vec<_> = dir.components().collect();
    let b: Vec<_> = to.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut out = String::new();
    for _ in common..a.len() {
        out.push_str("../");
    }
    if out.is_empty() {
        out.push_str("./");
    }
    let rest: Vec<String> = b[common..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    out.push_str(&rest.join("/"));
    out
}

/// The edits that keep relative imports right once `renames` are done:
/// for every file the server knows, its imports of a moved file, and the
/// imports of a moved file itself (keyed by its old path, as TypeScript 7
/// does).
fn rename_edits(
    root: &Path,
    docs: &HashMap<String, String>,
    renames: &[(PathBuf, PathBuf)],
) -> Value {
    let mut files: HashMap<PathBuf, String> = HashMap::new();
    for path in crate::fe_moves::code_files_under(root, 10_000) {
        if let Ok(text) = std::fs::read_to_string(&path) {
            files.insert(path, text);
        }
    }
    for (uri, text) in docs {
        if let Some(path) = phpide_lsp::uri_to_path(uri) {
            files.insert(path, text.clone());
        }
    }
    let exists = |p: &Path| files.contains_key(p);
    let mut changes = serde_json::Map::new();
    for (path, text) in &files {
        let new_path = crate::fe_moves::moved_to(path, renames).unwrap_or_else(|| path.clone());
        let mut edits = Vec::new();
        for (line_no, line) in text.lines().enumerate() {
            let Some(from) = line.find(" from '") else {
                continue;
            };
            let start = from + 7;
            let Some(len) = line[start..].find('\'') else {
                continue;
            };
            let spec = &line[start..start + len];
            if !spec.starts_with('.') {
                continue;
            }
            let Some(target) = resolve(path, spec, &exists) else {
                continue;
            };
            let new_target = crate::fe_moves::moved_to(&target, renames).unwrap_or(target);
            let new_spec = relative(new_path.parent().unwrap_or(root), &new_target);
            if new_spec != spec {
                edits.push(json!({
                    "range": {
                        "start": { "line": line_no, "character": start },
                        "end": { "line": line_no, "character": start + len }
                    },
                    "newText": new_spec
                }));
            }
        }
        if !edits.is_empty() {
            changes.insert(phpide_lsp::path_to_uri(path), Value::Array(edits));
        }
    }
    json!({ "changes": changes })
}

/// The names of the tag at `at` and of its other half (`<div>`/`</div>`,
/// `<>`/`</>`), in chars.
fn tag_names(text: &str, at: usize) -> Option<Vec<(usize, usize)>> {
    let chars: Vec<char> = text.chars().collect();
    let name = |c: char| c.is_alphanumeric() || matches!(c, '-' | '.' | ':' | '_' | '$');
    let mut start = at.min(chars.len());
    while start > 0 && name(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at.min(chars.len());
    while end < chars.len() && name(chars[end]) {
        end += 1;
    }
    let closing = start >= 2 && chars[start - 1] == '/' && chars[start - 2] == '<';
    if !closing && (start == 0 || chars[start - 1] != '<') {
        return None;
    }
    let tag: String = chars[start..end].iter().collect();
    let find = |needle: &str, from: usize| -> Option<usize> {
        let hay: String = chars[from..].iter().collect();
        hay.find(needle)
            .map(|byte| from + hay[..byte].chars().count())
    };
    if closing {
        let open = format!("<{tag}");
        let hay: String = chars[..start].iter().collect();
        let byte = hay.rfind(&open)?;
        let at = hay[..byte].chars().count() + 1;
        Some(vec![(at, at + tag.chars().count()), (start, end)])
    } else {
        let close = format!("</{tag}>");
        let at = find(&close, end)? + 2;
        Some(vec![(start, end), (at, at + tag.chars().count())])
    }
}

fn position(text: &str, at: usize) -> Value {
    let before: String = text.chars().take(at).collect();
    let line = before.matches('\n').count();
    let col = before.rsplit('\n').next().unwrap_or("").chars().count();
    json!({ "line": line, "character": col })
}

/// Starts the fake server for `root` and connects a client to it.
pub fn start(root: &Path, fake: Fake) -> (LspClient, mpsc::Receiver<Value>) {
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    let project = root.to_path_buf();
    std::thread::spawn(move || serve(server_in, server_out, fake, project));
    LspClient::connect_with(
        Box::new(client_out),
        Box::new(client_in),
        None,
        None,
        root,
        &phpide_lsp::InitOptions {
            frontend: true,
            ..Default::default()
        },
    )
}

fn serve(input: std::io::PipeReader, mut output: std::io::PipeWriter, fake: Fake, root: PathBuf) {
    let mut reader = BufReader::new(input);
    let mut docs: HashMap<String, String> = HashMap::new();
    let (reply_tx, reply_rx) = mpsc::channel::<Value>();
    // Answers go out from one thread (delayed ones too).
    let writer = std::thread::spawn(move || {
        for reply in reply_rx {
            if output.write_all(&encode_frame(&reply.to_string())).is_err() {
                return;
            }
            let _ = output.flush();
        }
    });
    while let Ok(Some(body)) = read_frame(&mut reader) {
        let Ok(msg) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let params = &msg["params"];
        let id = msg.get("id").cloned();
        let uri = params["textDocument"]["uri"]
            .as_str()
            .unwrap_or("")
            .to_string();
        if let Some(log) = &fake.log {
            let what = match method.as_str() {
                "$/cancelRequest" => format!("{method} {}", params["id"]),
                _ if id.is_some() => format!("{method} #{}", id.clone().unwrap_or_default()),
                _ => format!("{method} {uri}"),
            };
            log.lock().unwrap().push(what);
        }
        let reply = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        let delayed = |result: Value| {
            let tx = reply_tx.clone();
            let (delay, id) = (fake.delay, id.clone());
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                let _ = tx.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            });
        };
        match method.as_str() {
            "initialize" => {
                let mut caps = json!({
                    "textDocumentSync": 1,
                    "documentFormattingProvider": fake.formatting,
                    "documentRangeFormattingProvider": fake.range_formatting,
                    "codeActionProvider": true,
                });
                if fake.will_rename.is_some() {
                    caps["workspace"] = json!({ "fileOperations": { "willRename": {
                        "filters": [{ "pattern": { "glob": "**/*.{ts,tsx,js}" } }]
                    } } });
                }
                if fake.linked.is_some() {
                    caps["linkedEditingRangeProvider"] = json!(true);
                }
                if let Some((first, more)) = fake.on_type.split_first() {
                    caps["documentOnTypeFormattingProvider"] = json!({
                        "firstTriggerCharacter": first,
                        "moreTriggerCharacter": more,
                    });
                }
                let _ = reply_tx.send(reply(json!({ "capabilities": caps })));
            }
            "textDocument/didOpen" => {
                docs.insert(
                    uri,
                    params["textDocument"]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_string(),
                );
            }
            "textDocument/didChange" => {
                if let Some(text) = params["contentChanges"]
                    .as_array()
                    .and_then(|c| c.last())
                    .and_then(|c| c["text"].as_str())
                {
                    if params["contentChanges"][0].get("range").is_none() {
                        docs.insert(uri, text.to_string());
                    }
                }
            }
            "textDocument/didClose" => {
                docs.remove(&uri);
            }
            "workspace/willRenameFiles" => {
                let renames: Vec<(PathBuf, PathBuf)> = params["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| {
                        Some((
                            phpide_lsp::uri_to_path(f["oldUri"].as_str()?)?,
                            phpide_lsp::uri_to_path(f["newUri"].as_str()?)?,
                        ))
                    })
                    .collect();
                // Computed now, from what the server knows now.
                let result = rename_edits(&root, &docs, &renames);
                let tx = reply_tx.clone();
                let (delay, id) = (fake.will_rename.unwrap_or_default(), id.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(delay);
                    let _ = tx.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                });
            }
            "textDocument/linkedEditingRange" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                let at = char_range(
                    &text,
                    &json!({ "start": params["position"], "end": params["position"] }),
                )
                .0;
                let result = match (tag_names(&text, at), fake.linked) {
                    (Some(ranges), Some(pattern)) => {
                        let ranges: Vec<Value> = ranges
                            .iter()
                            .map(|(s, e)| json!({ "start": position(&text, *s), "end": position(&text, *e) }))
                            .collect();
                        let mut answer = json!({ "ranges": ranges });
                        if let Some(pattern) = pattern {
                            answer["wordPattern"] = json!(pattern);
                        }
                        answer
                    }
                    _ => Value::Null,
                };
                let _ = reply_tx.send(reply(result));
            }
            "textDocument/formatting" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                delayed(json!(crate::fe_format::text_edits(&text, &collapse(&text))));
            }
            "textDocument/rangeFormatting" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                let (start, end) = char_range(&text, &params["range"]);
                let new = collapse_range(&text, start, end);
                delayed(json!(crate::fe_format::text_edits(&text, &new)));
            }
            "textDocument/onTypeFormatting" => {
                let text = docs.get(&uri).cloned().unwrap_or_default();
                let at = char_range(
                    &text,
                    &json!({ "start": params["position"], "end": params["position"] }),
                )
                .0;
                let (start, end) = crate::fe_format::line_bounds(&text, at);
                let new = collapse_range(&text, start, end);
                let _ = reply_tx.send(reply(json!(crate::fe_format::text_edits(&text, &new))));
            }
            "textDocument/codeAction" => {
                let only: Vec<&str> = params["context"]["only"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                match fake.fix_all {
                    Some(kind) if only.contains(&kind) => {
                        let text = docs.get(&uri).cloned().unwrap_or_default();
                        let edits =
                            crate::fe_format::text_edits(&text, &text.replace("let ", "const "));
                        delayed(json!([{
                            "title": "Fix all",
                            "kind": kind,
                            "edit": { "changes": { uri.clone(): edits } },
                        }]));
                    }
                    _ => {
                        let _ = reply_tx.send(reply(json!([])));
                    }
                }
            }
            "shutdown" => {
                let _ = reply_tx.send(reply(Value::Null));
            }
            "exit" => break,
            _ => {
                if id.is_some() && !method.is_empty() {
                    let _ = reply_tx.send(reply(Value::Null));
                }
            }
        }
    }
    drop(reply_tx);
    let _ = writer.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_and_tag_names_are_found() {
        assert_eq!(
            relative(Path::new("/p/src"), Path::new("/p/src/lib/a.ts")),
            "./lib/a"
        );
        assert_eq!(
            relative(Path::new("/p/src/x/y"), Path::new("/p/src/a.ts")),
            "../../a"
        );
        let text = "<div>hi</div> <></>";
        assert_eq!(tag_names(text, 2), Some(vec![(1, 4), (9, 12)]));
        assert_eq!(tag_names(text, 10), Some(vec![(1, 4), (9, 12)]));
        assert_eq!(tag_names(text, 15), Some(vec![(15, 15), (18, 18)]));
        assert_eq!(tag_names(text, 6), None);
    }

    #[test]
    fn collapsing_keeps_indentation() {
        assert_eq!(
            collapse("let   a  = 1;\n    b  c\n"),
            "let a = 1;\n    b c\n"
        );
        assert_eq!(collapse_range("a  b\n  c  d", 5, 11), "a  b\n  c d");
    }
}
