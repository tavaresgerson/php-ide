//! A fake frontend language server for the hermetic gates: real LSP over a
//! pair of pipes, in this process, so the client, the actions on save and
//! format on type run exactly as with TypeScript, Biome or ESLint.
//!
//! Its "formatting" collapses runs of spaces (the whole file, a range, or
//! the line of an on-type request), after an optional delay; its fix-all
//! turns `let ` into `const `.

use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::path::Path;
use std::sync::mpsc;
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

/// Starts the fake server for `root` and connects a client to it.
pub fn start(root: &Path, fake: Fake) -> (LspClient, mpsc::Receiver<Value>) {
    let (server_in, client_out) = std::io::pipe().unwrap();
    let (client_in, server_out) = std::io::pipe().unwrap();
    std::thread::spawn(move || serve(server_in, server_out, fake));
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

fn serve(input: std::io::PipeReader, mut output: std::io::PipeWriter, fake: Fake) {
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
    fn collapsing_keeps_indentation() {
        assert_eq!(
            collapse("let   a  = 1;\n    b  c\n"),
            "let a = 1;\n    b c\n"
        );
        assert_eq!(collapse_range("a  b\n  c  d", 5, 11), "a  b\n  c d");
    }
}
