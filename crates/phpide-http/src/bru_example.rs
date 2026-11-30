//! Response examples in `.bru` files: the `example { … }` blocks Bruno
//! writes after the request (`bruno-lang` v2, `example/jsonToBru.js` and
//! `example/bruToJson.js`). An example the IDE did not change is written
//! back from its source; a new or changed one as Bruno writes it.

use crate::model::{Body, BodyMode, Example, ExampleRequest, ExampleResponse, KeyValue};

/// `quoteKey` of `jsonToExampleBru`.
fn quote_key(key: &str) -> String {
    if key.contains([':', '"', '{', '}', ' ']) {
        format!("\"{}\"", key.replace('"', "\\\""))
    } else {
        key.to_string()
    }
}

/// Every line of `text` indented by `spaces` (empty lines too, as Bruno).
fn indent(text: &str, spaces: usize) -> String {
    let pad = " ".repeat(spaces);
    text.split('\n')
        .map(|line| format!("{pad}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn pairs(items: &[KeyValue]) -> String {
    items
        .iter()
        .map(|kv| {
            format!(
                "{}{}: {}",
                if kv.enabled { "" } else { "~" },
                quote_key(&kv.name),
                kv.value
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The content of an example block (before Bruno indents it).
fn example_content(e: &Example) -> String {
    let mut bru = String::new();
    if !e.name.is_empty() {
        bru += &format!("name: {}\n", e.name);
    }
    if !e.description.is_empty() {
        bru += &format!(
            "description: {}\n",
            crate::bru::value_string(&e.description)
        );
    }
    let r = &e.request;
    bru += "\nrequest: {\n";
    bru += &format!("  url: {}\n", r.url);
    bru += &format!("  method: {}\n", r.method);
    bru += &format!("  mode: {}\n", r.body.mode.bru_name());
    if !r.query.is_empty() {
        bru += &format!(
            "  params:query: {{\n{}\n  }}\n\n",
            indent(&pairs(&r.query), 4)
        );
    }
    if !r.path.is_empty() {
        bru += &format!(
            "  params:path: {{\n{}\n  }}\n\n",
            indent(&pairs(&r.path), 4)
        );
    }
    if !r.headers.is_empty() {
        bru += &format!("  headers: {{\n{}\n  }}\n\n", indent(&pairs(&r.headers), 4));
    }
    let b = &r.body;
    let text_body = |name: &str, text: &str| {
        if text.is_empty() {
            String::new()
        } else {
            format!("  {name}: {{\n{}\n  }}\n\n", indent(text, 4))
        }
    };
    match &b.mode {
        BodyMode::Json => bru += &text_body("body:json", &b.json),
        BodyMode::Text => bru += &text_body("body:text", &b.text),
        BodyMode::Xml => bru += &text_body("body:xml", &b.xml),
        BodyMode::Sparql => bru += &text_body("body:sparql", &b.sparql),
        BodyMode::GraphQl => {
            bru += &text_body("body:graphql", &b.graphql_query);
            bru += &text_body("body:graphql:vars", &b.graphql_variables);
        }
        BodyMode::FormUrlEncoded if !b.form_urlencoded.is_empty() => {
            let enabled: Vec<KeyValue> = b
                .form_urlencoded
                .iter()
                .filter(|kv| kv.enabled)
                .cloned()
                .collect();
            let disabled: Vec<KeyValue> = b
                .form_urlencoded
                .iter()
                .filter(|kv| !kv.enabled)
                .cloned()
                .collect();
            bru += "  body:form-urlencoded: {\n";
            if !enabled.is_empty() {
                bru += &format!("{}\n", indent(&pairs(&enabled), 4));
            }
            if !disabled.is_empty() {
                bru += &format!("{}\n", indent(&pairs(&disabled), 4));
            }
            bru += "  }\n\n";
        }
        _ => {}
    }
    if bru.ends_with("\n\n") {
        bru.pop();
    }
    bru += "}\n\n";
    let s = &e.response;
    bru += "response: {\n";
    if !s.headers.is_empty() {
        let lines = s
            .headers
            .iter()
            .map(|(k, v)| format!("{}: {v}", quote_key(k)))
            .collect::<Vec<_>>()
            .join("\n");
        bru += &format!("  headers: {{\n{}\n  }}\n\n", indent(&lines, 4));
    }
    if s.status.is_some() || !s.status_text.is_empty() {
        bru += "  status: {\n";
        if let Some(code) = s.status {
            bru += &format!("    code: {code}\n");
        }
        if !s.status_text.is_empty() {
            bru += &format!("    text: {}\n", s.status_text);
        }
        bru += "  }\n\n";
    }
    if !s.body_type.is_empty() {
        bru += "  body: {\n";
        bru += &format!("    type: {}\n", s.body_type);
        bru += &format!("    content: '''\n{}\n    '''\n", indent(&s.body, 6));
        bru += "  }\n\n";
    }
    if bru.ends_with('\n') {
        bru.pop();
    }
    bru += "}";
    while bru.ends_with('\n') {
        bru.pop();
    }
    bru
}

/// The whole `example { … }` block, as `jsonToBru` writes it.
pub fn example_block(e: &Example) -> String {
    format!("example {{\n{}\n}}", indent(&example_content(e), 2))
}

// ---------------------------------------------------------------------------
// Reading

/// `key: value` (`~` disables it; the key may be quoted).
fn pair(line: &str) -> Option<(String, String, bool)> {
    let line = line.trim();
    let (disabled, line) = match line.strip_prefix('~') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let (key, value) = if let Some(rest) = line.strip_prefix('"') {
        let mut end = None;
        let mut escaped = false;
        for (i, c) in rest.char_indices() {
            match c {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => {
                    end = Some(i);
                    break;
                }
                _ => escaped = false,
            }
        }
        let end = end?;
        let key = rest[..end].replace("\\\"", "\"");
        let value = rest[end + 1..].trim_start().strip_prefix(':')?;
        (key, value)
    } else {
        let (key, value) = line.split_once(':')?;
        (key.trim().to_string(), value)
    };
    Some((key, value.trim().to_string(), disabled))
}

fn key_values(lines: &[String]) -> Vec<KeyValue> {
    lines
        .iter()
        .filter_map(|line| pair(line))
        .map(|(name, value, disabled)| KeyValue {
            name,
            value,
            enabled: !disabled,
            ..KeyValue::default()
        })
        .collect()
}

/// Lines from `from` up to the line that is exactly `close` (exclusive),
/// each without `strip` spaces of indentation; and the index after `close`.
fn section(lines: &[&str], from: usize, close: &str, strip: usize) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let mut i = from;
    while i < lines.len() && lines[i].trim_end() != close {
        let line = lines[i];
        let spaces = line.len() - line.trim_start_matches(' ').len();
        out.push(line[spaces.min(strip)..].to_string());
        i += 1;
    }
    (out, i + 1)
}

/// A `'''` value: the lines up to the closing `'''`, without `strip`
/// spaces of indentation.
fn triple_quoted(lines: &[String], from: usize, strip: usize) -> (String, usize) {
    let mut out = Vec::new();
    let mut i = from;
    while i < lines.len() && lines[i].trim() != "'''" {
        let line = &lines[i];
        let spaces = line.len() - line.trim_start_matches(' ').len();
        out.push(line[spaces.min(strip)..].to_string());
        i += 1;
    }
    (out.join("\n"), i + 1)
}

/// Reads the content of an `example` block (without the block's own
/// indentation).
pub fn read_example(content: &str) -> Example {
    let lines: Vec<&str> = content
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    let mut example = Example::default();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        let top = !line.starts_with(' ');
        if line.trim().is_empty() || !top {
            i += 1;
            continue;
        }
        if line == "request: {" {
            let (body, next) = section(&lines, i + 1, "}", 2);
            example.request = read_request(&body);
            i = next;
        } else if line == "response: {" {
            let (body, next) = section(&lines, i + 1, "}", 2);
            example.response = read_response(&body);
            i = next;
        } else if let Some((key, value, _)) = pair(line) {
            let value = if value == "'''" {
                let owned: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
                let (text, next) = triple_quoted(&owned, i + 1, 2);
                i = next;
                text
            } else {
                i += 1;
                value
            };
            match key.as_str() {
                "name" => example.name = value,
                "description" => example.description = value,
                _ => {}
            }
        } else {
            i += 1;
        }
    }
    example
}

/// `key: value` lines of a section.
type Values = Vec<(String, String)>;
/// `name: {` … `}` sub-blocks of a section, with their lines.
type Blocks = Vec<(String, Vec<String>)>;

/// The sub-blocks of the request or response section: `name: {` … `}`.
fn sub_blocks(lines: &[String]) -> (Values, Blocks) {
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut values = Vec::new();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < refs.len() {
        let line = refs[i].trim_end();
        if line.trim().is_empty() || line.starts_with(' ') {
            i += 1;
            continue;
        }
        if let Some(name) = line.strip_suffix(": {") {
            let (body, next) = section(&refs, i + 1, "}", 2);
            blocks.push((name.to_string(), body));
            i = next;
        } else {
            if let Some((key, value, _)) = pair(line) {
                values.push((key, value));
            }
            i += 1;
        }
    }
    (values, blocks)
}

fn read_request(lines: &[String]) -> ExampleRequest {
    let (values, blocks) = sub_blocks(lines);
    let value = |k: &str| {
        values
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let text = |k: &str| {
        blocks
            .iter()
            .find(|(name, _)| name == k)
            .map(|(_, body)| body.join("\n"))
            .unwrap_or_default()
    };
    let kvs = |k: &str| {
        blocks
            .iter()
            .find(|(name, _)| name == k)
            .map(|(_, body)| key_values(body))
            .unwrap_or_default()
    };
    let mut body = Body {
        mode: BodyMode::from_bru_name(&value("mode")),
        json: text("body:json"),
        text: text("body:text"),
        xml: text("body:xml"),
        sparql: text("body:sparql"),
        form_urlencoded: kvs("body:form-urlencoded"),
        graphql_query: text("body:graphql"),
        graphql_variables: text("body:graphql:vars"),
        ..Body::default()
    };
    if body.mode == BodyMode::None {
        // Older examples: the mode from the body written.
        body.mode = match () {
            _ if !body.json.is_empty() => BodyMode::Json,
            _ if !body.xml.is_empty() => BodyMode::Xml,
            _ if !body.text.is_empty() => BodyMode::Text,
            _ => BodyMode::None,
        };
    }
    ExampleRequest {
        url: value("url"),
        method: value("method").to_uppercase(),
        query: kvs("params:query"),
        path: kvs("params:path"),
        headers: kvs("headers"),
        body,
    }
}

fn read_response(lines: &[String]) -> ExampleResponse {
    let (_, blocks) = sub_blocks(lines);
    let block = |k: &str| {
        blocks
            .iter()
            .find(|(name, _)| name == k)
            .map(|(_, body)| body.clone())
            .unwrap_or_default()
    };
    let headers = key_values(&block("headers"))
        .into_iter()
        .map(|kv| (kv.name, kv.value))
        .collect();
    let status_lines = block("status");
    let status = key_values(&status_lines);
    let status_value = |k: &str| {
        status
            .iter()
            .find(|kv| kv.name == k)
            .map(|kv| kv.value.clone())
            .unwrap_or_default()
    };
    let body_lines = block("body");
    let mut body_type = String::new();
    let mut body = String::new();
    let mut i = 0;
    while i < body_lines.len() {
        match pair(&body_lines[i]) {
            Some((key, value, _)) if key == "type" => {
                body_type = value;
                i += 1;
            }
            Some((key, value, _)) if key == "content" && value == "'''" => {
                let (text, next) = triple_quoted(&body_lines, i + 1, 2);
                body = text;
                i = next;
            }
            Some((key, value, _)) if key == "content" => {
                body = value;
                i += 1;
            }
            _ => i += 1,
        }
    }
    ExampleResponse {
        status: status_value("code").parse().ok(),
        status_text: status_value("text"),
        headers,
        body_type,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bruno's own fixture (`bruno-lang` 0.42,
    /// `tests/examples/fixtures/bru/bruToJson-response-example.bru`).
    const BRUNO: &str = "meta {\n  name: Test API\n  type: http\n}\n\nget {\n  url: https://api.example.com/test\n}\n\nexample {\n  name: Example with Response\n  description: An example with response data\n  \n  request: {\n    url: https://api.example.com/users/123\n    method: get\n    mode: none\n  }\n\n  response: {\n    headers: {\n      content-type: application/json\n    }\n\n    status: {\n      code: 200\n      text: OK\n    }\n    \n    body: {\n      type: json\n      content: '''\n        {\n          \"id\": 123,\n          \"name\": \"John Doe\"\n        }\n      '''\n    }\n  }\n}\n";

    #[test]
    fn reads_bruno_examples() {
        let doc = crate::bru::BruDoc::parse(BRUNO).unwrap();
        let block = doc.block("example").unwrap();
        let e = read_example(&block.text());
        assert_eq!(e.name, "Example with Response");
        assert_eq!(e.description, "An example with response data");
        assert_eq!(e.request.url, "https://api.example.com/users/123");
        assert_eq!(e.request.method, "GET");
        assert_eq!(e.response.status, Some(200));
        assert_eq!(e.response.status_text, "OK");
        assert_eq!(
            e.response.headers,
            vec![("content-type".to_string(), "application/json".to_string())]
        );
        assert_eq!(e.response.body_type, "json");
        assert_eq!(
            e.response.body,
            "{\n  \"id\": 123,\n  \"name\": \"John Doe\"\n}"
        );
    }

    #[test]
    fn writes_examples_as_bruno_and_reads_them_back() {
        let mut body = Body {
            mode: BodyMode::Json,
            json: "{\n  \"name\": \"Ana\"\n}".into(),
            ..Body::default()
        };
        body.text = "ignored: not the mode".into();
        let e = Example {
            name: "Created".into(),
            description: String::new(),
            request: ExampleRequest {
                url: "{{baseUrl}}/users?x=1".into(),
                method: "POST".into(),
                query: vec![KeyValue::new("x", "1")],
                path: Vec::new(),
                headers: vec![KeyValue::new("Content-Type", "application/json")],
                body,
            },
            response: ExampleResponse {
                status: Some(201),
                status_text: "Created".into(),
                headers: vec![("content-type".into(), "application/json".into())],
                body_type: "json".into(),
                body: "{\n  \"id\": 7\n}".into(),
            },
            source: None,
        };
        let block = example_block(&e);
        assert_eq!(
            block,
            "example {\n  name: Created\n  \n  request: {\n    url: {{baseUrl}}/users?x=1\n    method: POST\n    mode: json\n    params:query: {\n      x: 1\n    }\n  \n    headers: {\n      Content-Type: application/json\n    }\n  \n    body:json: {\n      {\n        \"name\": \"Ana\"\n      }\n    }\n  }\n  \n  response: {\n    headers: {\n      content-type: application/json\n    }\n  \n    status: {\n      code: 201\n      text: Created\n    }\n  \n    body: {\n      type: json\n      content: '''\n        {\n          \"id\": 7\n        }\n      '''\n    }\n  }\n}"
        );
        let doc = crate::bru::BruDoc::parse(&format!("get {{\n  url: x\n}}\n\n{block}\n")).unwrap();
        let back = read_example(&doc.block("example").unwrap().text());
        let mut expected = e.clone();
        expected.request.body.text.clear();
        assert_eq!(back, expected);
    }
}
