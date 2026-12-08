//! Documentation of a collection, or of one of its folders: every request
//! in the tree's order with its description and docs, parameters, headers,
//! auth, body and the responses saved as examples. As Markdown, or as one
//! HTML page that needs nothing else (styles inline, a table of contents).

use std::path::Path;

use crate::collection::{Collection, Entry, File};
use crate::model::*;

/// One part of the documentation, in order.
enum Part {
    Folder {
        depth: usize,
        name: String,
        docs: String,
    },
    Request {
        depth: usize,
        anchor: String,
        request: Box<Request>,
    },
}

/// What the documentation covers: a title, its own docs and its parts.
struct Book {
    title: String,
    docs: String,
    parts: Vec<Part>,
}

fn slug(text: &str, used: &mut std::collections::HashSet<String>) -> String {
    let base: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base = if base.is_empty() {
        "request".into()
    } else {
        base
    };
    let mut out = base.clone();
    let mut n = 2;
    while !used.insert(out.clone()) {
        out = format!("{base}-{n}");
        n += 1;
    }
    out
}

fn collect(
    collection: &Collection,
    entries: &[Entry],
    depth: usize,
    parts: &mut Vec<Part>,
    used: &mut std::collections::HashSet<String>,
) {
    for entry in entries {
        match entry {
            Entry::Folder {
                path,
                name,
                children,
                ..
            } => {
                let docs = File::<Folder>::open(
                    collection.format,
                    &path.join(collection.format.folder_file()),
                )
                .map(|f| f.value.defaults.docs)
                .unwrap_or_default();
                parts.push(Part::Folder {
                    depth,
                    name: name.clone(),
                    docs,
                });
                collect(collection, children, depth + 1, parts, used);
            }
            Entry::Request { path, name, .. } => {
                if let Ok(file) = File::<Request>::open(collection.format, path) {
                    let mut request = file.value;
                    if request.name.trim().is_empty() {
                        request.name = name.clone();
                    }
                    parts.push(Part::Request {
                        depth,
                        anchor: slug(&request.name, used),
                        request: Box::new(request),
                    });
                }
            }
            Entry::Broken { .. } => {}
        }
    }
}

/// The documentation of the collection (`at` is its root) or of the folder
/// `at`.
fn book(collection: &Collection, at: &Path) -> Result<Book, String> {
    let entries = collection
        .children_of(at)
        .ok_or_else(|| format!("{} is not in the collection", at.display()))?;
    let (title, docs) = if at == collection.root {
        let root = crate::prepare::read_collection_root(&collection.root, collection.format);
        (collection.name.clone(), root.defaults.docs)
    } else {
        let docs =
            File::<Folder>::open(collection.format, &at.join(collection.format.folder_file()))
                .map(|f| f.value.defaults.docs)
                .unwrap_or_default();
        let name = collection.entry(at).map(Entry::name).unwrap_or_default();
        (format!("{} › {name}", collection.name), docs)
    };
    let mut parts = Vec::new();
    let mut used = std::collections::HashSet::new();
    collect(collection, entries, 0, &mut parts, &mut used);
    Ok(Book { title, docs, parts })
}

fn auth_label(auth: &Auth) -> &'static str {
    match auth.mode {
        AuthMode::Inherit => "Inherited from the folder or collection",
        AuthMode::None => "None",
        AuthMode::Basic => "Basic",
        AuthMode::Bearer => "Bearer token",
        AuthMode::Digest => "Digest",
        AuthMode::ApiKey => "API key",
        AuthMode::OAuth2 => "OAuth 2.0",
        AuthMode::OAuth1 => "OAuth 1.0",
        AuthMode::AwsV4 => "AWS Signature v4",
        AuthMode::Ntlm => "NTLM",
        AuthMode::Wsse => "WSSE",
        AuthMode::EdgeGrid => "Akamai EdgeGrid",
        AuthMode::Other(_) => "Other",
    }
}

/// The body of a request: its language (for code fences) and text.
fn body_text(body: &Body) -> Option<(&'static str, String)> {
    let pairs = |items: &[KeyValue]| {
        items
            .iter()
            .filter(|kv| kv.enabled)
            .map(|kv| format!("{}={}", kv.name, kv.value))
            .collect::<Vec<_>>()
            .join("\n")
    };
    match &body.mode {
        BodyMode::Json if !body.json.trim().is_empty() => Some(("json", body.json.clone())),
        BodyMode::Xml if !body.xml.trim().is_empty() => Some(("xml", body.xml.clone())),
        BodyMode::Text if !body.text.trim().is_empty() => Some(("text", body.text.clone())),
        BodyMode::Sparql if !body.sparql.trim().is_empty() => Some(("sparql", body.sparql.clone())),
        BodyMode::GraphQl if !body.graphql_query.trim().is_empty() => {
            let mut text = body.graphql_query.clone();
            if !body.graphql_variables.trim().is_empty() {
                text = format!("{text}\n\n# variables\n{}", body.graphql_variables);
            }
            Some(("graphql", text))
        }
        BodyMode::FormUrlEncoded if !body.form_urlencoded.is_empty() => {
            Some(("text", pairs(&body.form_urlencoded)))
        }
        BodyMode::MultipartForm if !body.multipart.is_empty() => Some((
            "text",
            body.multipart
                .iter()
                .filter(|f| f.enabled)
                .map(|f| {
                    if f.is_file {
                        format!("{}=@{}", f.name, f.files.join("|"))
                    } else {
                        format!("{}={}", f.name, f.value)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )),
        _ => None,
    }
}

fn enabled(items: &[KeyValue]) -> Vec<&KeyValue> {
    items.iter().filter(|kv| kv.enabled).collect()
}

fn fence(language: &str, text: &str) -> String {
    // A fence longer than any run of backticks in the text.
    let mut ticks = "```".to_string();
    while text.contains(&ticks) {
        ticks.push('`');
    }
    format!("{ticks}{language}\n{}\n{ticks}\n", text.trim_end())
}

fn md_table(head: [&str; 3], rows: &[[String; 3]]) -> String {
    let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
    let mut out = format!(
        "| {} | {} | {} |\n|---|---|---|\n",
        head[0], head[1], head[2]
    );
    for row in rows {
        out += &format!(
            "| {} | {} | {} |\n",
            cell(&row[0]),
            cell(&row[1]),
            cell(&row[2])
        );
    }
    out
}

fn kv_rows(items: &[&KeyValue]) -> Vec<[String; 3]> {
    items
        .iter()
        .map(|kv| {
            [
                format!("`{}`", kv.name),
                format!("`{}`", kv.value),
                kv.description.clone(),
            ]
        })
        .collect()
}

fn response_language(body_type: &str) -> &str {
    match body_type {
        "json" | "xml" | "html" => body_type,
        _ => "text",
    }
}

/// The documentation as Markdown.
pub fn markdown(collection: &Collection, at: &Path) -> Result<String, String> {
    let book = book(collection, at)?;
    let mut out = format!("# {}\n\n", book.title);
    if !book.docs.trim().is_empty() {
        out += &format!("{}\n\n", book.docs.trim());
    }
    for part in &book.parts {
        match part {
            Part::Folder { depth, name, docs } => {
                out += &format!("{} {name}\n\n", "#".repeat((depth + 2).min(6)));
                if !docs.trim().is_empty() {
                    out += &format!("{}\n\n", docs.trim());
                }
            }
            Part::Request { depth, request, .. } => {
                let r = request;
                out += &format!(
                    "{} {} {}\n\n",
                    "#".repeat((depth + 2).min(6)),
                    r.method,
                    r.name
                );
                out += &format!("`{} {}`\n\n", r.method, r.url);
                for text in [&r.description, &r.docs] {
                    if !text.trim().is_empty() {
                        out += &format!("{}\n\n", text.trim());
                    }
                }
                let query = enabled(&r.query);
                if !query.is_empty() {
                    out += "**Query parameters**\n\n";
                    out += &md_table(["Name", "Value", "Description"], &kv_rows(&query));
                    out += "\n";
                }
                if !r.path.is_empty() {
                    out += "**Path parameters**\n\n";
                    out += &md_table(
                        ["Name", "Value", "Description"],
                        &kv_rows(&r.path.iter().collect::<Vec<_>>()),
                    );
                    out += "\n";
                }
                let headers = enabled(&r.headers);
                if !headers.is_empty() {
                    out += "**Headers**\n\n";
                    out += &md_table(["Name", "Value", "Description"], &kv_rows(&headers));
                    out += "\n";
                }
                out += &format!("**Auth:** {}\n\n", auth_label(&r.auth));
                if let Some((language, text)) = body_text(&r.body) {
                    out += "**Body**\n\n";
                    out += &fence(language, &text);
                    out += "\n";
                }
                for e in &r.examples {
                    out += &format!("**Example: {}**\n\n", e.name);
                    if !e.description.trim().is_empty() {
                        out += &format!("{}\n\n", e.description.trim());
                    }
                    out += &format!("`{} {}`\n\n", e.request.method, e.request.url);
                    if let Some((language, text)) = body_text(&e.request.body) {
                        out += &fence(language, &text);
                        out += "\n";
                    }
                    let status = e
                        .response
                        .status
                        .map(|s| format!("{s} {}", e.response.status_text))
                        .unwrap_or_default();
                    out += &format!("Response: `{}`\n\n", status.trim());
                    if !e.response.headers.is_empty() {
                        let rows: Vec<[String; 3]> = e
                            .response
                            .headers
                            .iter()
                            .map(|(k, v)| [format!("`{k}`"), format!("`{v}`"), String::new()])
                            .collect();
                        out += &md_table(["Header", "Value", ""], &rows);
                        out += "\n";
                    }
                    if !e.response.body.is_empty() {
                        out += &fence(response_language(&e.response.body_type), &e.response.body);
                        out += "\n";
                    }
                }
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// HTML

fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Inline Markdown: `code`, **bold**, *italic*, [text](url).
fn inline(text: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let (mut bold, mut italic) = (false, false);
    let rest = |i: usize| chars[i..].iter().collect::<String>();
    while i < chars.len() {
        let c = chars[i];
        if c == '`' {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '`') {
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                out += &format!("<code>{}</code>", esc(&code));
                i += end + 2;
                continue;
            }
        }
        if c == '*' && chars.get(i + 1) == Some(&'*') {
            out += if bold { "</strong>" } else { "<strong>" };
            bold = !bold;
            i += 2;
            continue;
        }
        if c == '*' {
            out += if italic { "</em>" } else { "<em>" };
            italic = !italic;
            i += 1;
            continue;
        }
        if c == '[' {
            let tail = rest(i);
            if let Some((label, after)) = tail[1..].split_once("](") {
                if let Some((url, _)) = after.split_once(')') {
                    if !label.contains('[') {
                        out += &format!("<a href=\"{}\">{}</a>", esc(url), esc(label));
                        i += 1 + label.chars().count() + 2 + url.chars().count() + 1;
                        continue;
                    }
                }
            }
        }
        out += &esc(&c.to_string());
        i += 1;
    }
    if bold {
        out += "</strong>";
    }
    if italic {
        out += "</em>";
    }
    out
}

/// A small Markdown to HTML for the docs: headings, lists, code fences,
/// paragraphs and inline marks.
fn md_html(text: &str) -> String {
    let mut out = String::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut list = false;
    let mut code: Option<Vec<String>> = None;
    let flush = |out: &mut String, paragraph: &mut Vec<String>, list: &mut bool| {
        if !paragraph.is_empty() {
            *out += &format!("<p>{}</p>\n", inline(&paragraph.join(" ")));
            paragraph.clear();
        }
        if *list {
            *out += "</ul>\n";
            *list = false;
        }
    };
    for line in text.lines() {
        let t = line.trim();
        if let Some(lines) = code.as_mut() {
            if t.starts_with("```") {
                out += &format!("<pre><code>{}</code></pre>\n", esc(&lines.join("\n")));
                code = None;
            } else {
                lines.push(line.to_string());
            }
            continue;
        }
        if t.starts_with("```") {
            flush(&mut out, &mut paragraph, &mut list);
            code = Some(Vec::new());
        } else if t.is_empty() {
            flush(&mut out, &mut paragraph, &mut list);
        } else if let Some(h) = t.strip_prefix('#') {
            flush(&mut out, &mut paragraph, &mut list);
            let level = 1 + h.chars().take_while(|c| *c == '#').count();
            let level = (level + 2).min(6);
            out += &format!(
                "<h{level}>{}</h{level}>\n",
                inline(h.trim_start_matches('#').trim())
            );
        } else if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            if !paragraph.is_empty() {
                out += &format!("<p>{}</p>\n", inline(&paragraph.join(" ")));
                paragraph.clear();
            }
            if !list {
                out += "<ul>\n";
                list = true;
            }
            out += &format!("<li>{}</li>\n", inline(item));
        } else {
            paragraph.push(t.to_string());
        }
    }
    if let Some(lines) = code {
        out += &format!("<pre><code>{}</code></pre>\n", esc(&lines.join("\n")));
    }
    flush(&mut out, &mut paragraph, &mut list);
    out
}

fn html_table(head: [&str; 3], rows: &[[String; 3]]) -> String {
    let mut out = format!(
        "<table><thead><tr><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>\n",
        head[0], head[1], head[2]
    );
    for row in rows {
        out += &format!(
            "<tr><td><code>{}</code></td><td><code>{}</code></td><td>{}</td></tr>\n",
            esc(&row[0]),
            esc(&row[1]),
            inline(&row[2])
        );
    }
    out + "</tbody></table>\n"
}

fn method_class(method: &str) -> &'static str {
    match method {
        "GET" => "get",
        "POST" => "post",
        "PUT" => "put",
        "PATCH" => "patch",
        "DELETE" => "delete",
        _ => "other",
    }
}

const STYLE: &str = "
:root { --bg:#ffffff; --fg:#1f2328; --muted:#59636e; --line:#d1d9e0; --soft:#f6f8fa; --accent:#2f6fde; }
@media (prefers-color-scheme: dark) { :root { --bg:#16181d; --fg:#e6e8eb; --muted:#9aa3ad; --line:#30353d; --soft:#1e2127; --accent:#6ea0f5; } }
* { box-sizing: border-box; }
body { margin:0; font: 15px/1.55 system-ui, -apple-system, 'Segoe UI', sans-serif; color:var(--fg); background:var(--bg); }
nav { position:fixed; top:0; bottom:0; left:0; width:280px; overflow:auto; padding:24px 16px; border-right:1px solid var(--line); background:var(--soft); }
nav h2 { font-size:14px; margin:0 0 12px; }
nav a { display:flex; gap:8px; align-items:baseline; padding:3px 6px; border-radius:6px; color:var(--fg); text-decoration:none; font-size:13px; }
nav a:hover { background:var(--line); }
nav .folder { margin:12px 0 4px; font-size:12px; font-weight:600; color:var(--muted); text-transform:uppercase; letter-spacing:.04em; }
main { margin-left:280px; padding:32px 48px; max-width:1040px; }
h1 { margin-top:0; }
section.request { border:1px solid var(--line); border-radius:10px; padding:20px 24px; margin:24px 0; }
section.request h3 { margin:0 0 8px; display:flex; gap:10px; align-items:center; }
.method { font: 600 11px/1 ui-monospace, monospace; padding:4px 7px; border-radius:5px; color:#fff; background:#6e7781; }
.method.get { background:#1a7f37; } .method.post { background:#bf8700; } .method.put { background:#0969da; }
.method.patch { background:#8250df; } .method.delete { background:#cf222e; }
.url { font: 13px/1.4 ui-monospace, monospace; color:var(--muted); word-break:break-all; }
h4 { font-size:13px; text-transform:uppercase; letter-spacing:.04em; color:var(--muted); margin:18px 0 6px; }
table { border-collapse:collapse; width:100%; font-size:13px; }
th, td { text-align:left; border-bottom:1px solid var(--line); padding:6px 8px; vertical-align:top; }
code { font: 12.5px ui-monospace, 'JetBrains Mono', monospace; }
pre { background:var(--soft); border:1px solid var(--line); border-radius:8px; padding:12px; overflow:auto; }
.example { border-left:3px solid var(--accent); padding:4px 0 4px 16px; margin:12px 0; }
.status { font: 600 12px ui-monospace, monospace; }
.status.ok { color:#1a7f37; } .status.warn { color:#bf8700; } .status.err { color:#cf222e; }
footer { color:var(--muted); font-size:12px; margin:40px 0 0; }
";

/// The documentation as one HTML page.
pub fn html(collection: &Collection, at: &Path) -> Result<String, String> {
    let book = book(collection, at)?;
    let mut nav = String::new();
    let mut main = format!("<h1>{}</h1>\n{}", esc(&book.title), md_html(&book.docs));
    for part in &book.parts {
        match part {
            Part::Folder { depth, name, docs } => {
                nav += &format!(
                    "<div class=\"folder\" style=\"padding-left:{}px\">{}</div>\n",
                    depth * 12,
                    esc(name)
                );
                let level = (depth + 2).min(6);
                main += &format!("<h{level}>{}</h{level}>\n{}", esc(name), md_html(docs));
            }
            Part::Request {
                depth,
                anchor,
                request,
            } => {
                let r = request;
                let class = method_class(&r.method);
                nav += &format!(
                    "<a href=\"#{anchor}\" style=\"margin-left:{}px\"><span class=\"method {class}\">{}</span>{}</a>\n",
                    depth * 12,
                    esc(&r.method),
                    esc(&r.name)
                );
                main += &format!(
                    "<section class=\"request\" id=\"{anchor}\">\n<h3><span class=\"method {class}\">{}</span>{}</h3>\n<div class=\"url\">{}</div>\n",
                    esc(&r.method),
                    esc(&r.name),
                    esc(&r.url)
                );
                main += &md_html(&r.description);
                main += &md_html(&r.docs);
                let query = enabled(&r.query);
                if !query.is_empty() {
                    main += "<h4>Query parameters</h4>\n";
                    main += &html_table(["Name", "Value", "Description"], &plain_rows(&query));
                }
                if !r.path.is_empty() {
                    main += "<h4>Path parameters</h4>\n";
                    main += &html_table(
                        ["Name", "Value", "Description"],
                        &plain_rows(&r.path.iter().collect::<Vec<_>>()),
                    );
                }
                let headers = enabled(&r.headers);
                if !headers.is_empty() {
                    main += "<h4>Headers</h4>\n";
                    main += &html_table(["Name", "Value", "Description"], &plain_rows(&headers));
                }
                main += &format!("<h4>Auth</h4>\n<p>{}</p>\n", auth_label(&r.auth));
                if let Some((_, text)) = body_text(&r.body) {
                    main += &format!("<h4>Body</h4>\n<pre><code>{}</code></pre>\n", esc(&text));
                }
                if !r.examples.is_empty() {
                    main += "<h4>Examples</h4>\n";
                }
                for e in &r.examples {
                    let status = e.response.status.unwrap_or(0);
                    let tone = match status {
                        200..=299 => "ok",
                        300..=399 => "warn",
                        _ => "err",
                    };
                    main += &format!(
                        "<div class=\"example\">\n<strong>{}</strong> <span class=\"status {tone}\">{} {}</span>\n{}",
                        esc(&e.name),
                        e.response.status.map(|s| s.to_string()).unwrap_or_default(),
                        esc(&e.response.status_text),
                        md_html(&e.description)
                    );
                    main += &format!(
                        "<div class=\"url\">{} {}</div>\n",
                        esc(&e.request.method),
                        esc(&e.request.url)
                    );
                    if let Some((_, text)) = body_text(&e.request.body) {
                        main += &format!("<pre><code>{}</code></pre>\n", esc(&text));
                    }
                    if !e.response.headers.is_empty() {
                        let rows: Vec<[String; 3]> = e
                            .response
                            .headers
                            .iter()
                            .map(|(k, v)| [k.clone(), v.clone(), String::new()])
                            .collect();
                        main += &html_table(["Header", "Value", ""], &rows);
                    }
                    if !e.response.body.is_empty() {
                        main += &format!("<pre><code>{}</code></pre>\n", esc(&e.response.body));
                    }
                    main += "</div>\n";
                }
                main += "</section>\n";
            }
        }
    }
    Ok(format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<nav>\n<h2>{title}</h2>\n{nav}</nav>\n<main>\n{main}<footer>Generated by PHP IDE from the collection's files.</footer>\n</main>\n</body>\n</html>\n",
        title = esc(&book.title)
    ))
}

fn plain_rows(items: &[&KeyValue]) -> Vec<[String; 3]> {
    items
        .iter()
        .map(|kv| [kv.name.clone(), kv.value.clone(), kv.description.clone()])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::{create_collection, Format};

    #[test]
    fn a_collection_and_a_folder_are_documented() {
        let dir = std::env::temp_dir().join(format!("phpide-http-docs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for format in [Format::Yaml, Format::Bru] {
            let root = dir.join(format!("{format:?}"));
            let c = create_collection(&root, "Shop API", format).unwrap();
            let users = crate::ops::create_folder(&c, &root, "Users").unwrap();
            let c = Collection::load(&root).unwrap();
            let mut create = Request::new("Create user", "post", "{{baseUrl}}/users");
            create.docs = "Creates a **user**.\n\n- needs a token".into();
            create.headers.push(KeyValue::new("X-Trace", "1"));
            create.body.mode = BodyMode::Json;
            create.body.json = "{\"name\": \"Ana <admin>\"}".into();
            create.examples.push(Example {
                name: "Created".into(),
                response: ExampleResponse {
                    status: Some(201),
                    status_text: "Created".into(),
                    body_type: "json".into(),
                    body: "{\"id\": 7}".into(),
                    ..ExampleResponse::default()
                },
                ..Example::default()
            });
            crate::ops::create_request(&c, &users, create).unwrap();
            let c = Collection::load(&root).unwrap();
            crate::ops::create_request(&c, &root, Request::new("Health", "get", "/health"))
                .unwrap();
            let c = Collection::load(&root).unwrap();

            let md = markdown(&c, &root).unwrap();
            assert!(md.starts_with("# Shop API\n"), "{md}");
            assert!(md.contains("## Users"), "{md}");
            assert!(md.contains("### POST Create user"), "{md}");
            assert!(md.contains("Creates a **user**."), "{md}");
            assert!(md.contains("| `X-Trace` | `1` |"), "{md}");
            assert!(md.contains("**Example: Created**"), "{md}");
            assert!(md.contains("Response: `201 Created`"), "{md}");
            assert!(md.contains("## GET Health"), "{md}");

            // A folder: only what is in it.
            let md = markdown(&c, &users).unwrap();
            assert!(md.starts_with("# Shop API › Users\n"), "{md}");
            assert!(!md.contains("Health"), "{md}");

            let page = html(&c, &root).unwrap();
            assert!(page.starts_with("<!DOCTYPE html>"));
            assert!(page.contains("<a href=\"#create-user\""), "{page}");
            assert!(page.contains("<strong>user</strong>"), "{page}");
            assert!(page.contains("Ana &lt;admin&gt;"), "escaped: {page}");
            assert!(
                page.contains("<span class=\"status ok\">201 Created</span>"),
                "{page}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
