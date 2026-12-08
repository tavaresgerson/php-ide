//! JSON for the response view (19.6): parsed keeping the order of the keys
//! and the text of the numbers, pretty-printed, and a simple XML indenter.

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// As written (`1.50` stays `1.50`).
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// A short preview: `{3}`, `[10]`, `"text"`, `12`.
    pub fn summary(&self) -> String {
        match self {
            Json::Null => "null".into(),
            Json::Bool(b) => b.to_string(),
            Json::Number(n) => n.clone(),
            Json::String(s) => {
                let short: String = s.chars().take(120).collect();
                let quoted = serde_json::to_string(&short).unwrap_or_default();
                if short.len() < s.len() {
                    format!("{}…\"", &quoted[..quoted.len() - 1])
                } else {
                    quoted
                }
            }
            Json::Array(items) => format!("[{}]", items.len()),
            Json::Object(fields) => format!("{{{}}}", fields.len()),
        }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    depth: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what} at byte {}", self.i))
    }

    fn value(&mut self) -> Result<Json, String> {
        self.ws();
        if self.depth > 512 {
            return self.err("nested too deep");
        }
        match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                self.depth += 1;
                let mut fields = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(Json::Object(fields));
                }
                loop {
                    self.ws();
                    let key = match self.s.get(self.i) {
                        Some(b'"') => self.string()?,
                        _ => return self.err("expected a key"),
                    };
                    self.ws();
                    if self.s.get(self.i) != Some(&b':') {
                        return self.err("expected ':'");
                    }
                    self.i += 1;
                    let v = self.value()?;
                    fields.push((key, v));
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            self.depth -= 1;
                            return Ok(Json::Object(fields));
                        }
                        _ => return self.err("expected ',' or '}'"),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                self.depth += 1;
                let mut items = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(Json::Array(items));
                }
                loop {
                    items.push(self.value()?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            self.depth -= 1;
                            return Ok(Json::Array(items));
                        }
                        _ => return self.err("expected ',' or ']'"),
                    }
                }
            }
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b't') if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Ok(Json::Bool(true))
            }
            Some(b'f') if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Ok(Json::Bool(false))
            }
            Some(b'n') if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Ok(Json::Null)
            }
            Some(b'-' | b'0'..=b'9') => {
                let start = self.i;
                self.i += 1;
                while self.i < self.s.len()
                    && matches!(
                        self.s[self.i],
                        b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
                    )
                {
                    self.i += 1;
                }
                let text = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("0");
                if text.parse::<f64>().is_err() {
                    return self.err("bad number");
                }
                Ok(Json::Number(text.to_string()))
            }
            _ => self.err("unexpected character"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        // self.s[self.i] == '"'
        let start = self.i;
        self.i += 1;
        let mut escaped = false;
        while self.i < self.s.len() {
            let b = self.s[self.i];
            self.i += 1;
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                let raw = std::str::from_utf8(&self.s[start..self.i]).map_err(|e| e.to_string())?;
                return serde_json::from_str::<String>(raw).map_err(|e| format!("bad string: {e}"));
            }
        }
        self.err("unterminated string")
    }
}

pub fn parse(text: &str) -> Result<Json, String> {
    let mut p = Parser {
        s: text.as_bytes(),
        i: 0,
        depth: 0,
    };
    let v = p.value()?;
    p.ws();
    if p.i != p.s.len() {
        return p.err("text after the value");
    }
    Ok(v)
}

fn write(v: &Json, indent: usize, out: &mut String) {
    let pad = |n: usize, out: &mut String| out.extend(std::iter::repeat_n(' ', n * 2));
    match v {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(n) => out.push_str(n),
        Json::String(s) => out.push_str(&serde_json::to_string(s).unwrap_or_default()),
        Json::Array(items) if items.is_empty() => out.push_str("[]"),
        Json::Object(fields) if fields.is_empty() => out.push_str("{}"),
        Json::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                pad(indent + 1, out);
                write(item, indent + 1, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(indent, out);
            out.push(']');
        }
        Json::Object(fields) => {
            out.push_str("{\n");
            for (i, (k, item)) in fields.iter().enumerate() {
                pad(indent + 1, out);
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push_str(": ");
                write(item, indent + 1, out);
                if i + 1 < fields.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(indent, out);
            out.push('}');
        }
    }
}

/// Two-space indented JSON, keys in their order.
pub fn pretty(v: &Json) -> String {
    let mut out = String::new();
    write(v, 0, &mut out);
    out
}

/// `text` pretty-printed when it is JSON.
pub fn pretty_text(text: &str) -> Option<String> {
    parse(text.trim()).ok().map(|v| pretty(&v))
}

/// JSON text indented as [`pretty`] does, without building the tree (for
/// large bodies, L-26): strings and numbers stay as written. `None` when
/// the text is not one JSON value.
pub fn reindent(text: &str) -> Option<String> {
    let s = text.trim().as_bytes();
    if !matches!(s.first(), Some(b'{' | b'[')) {
        return parse(text.trim()).ok().map(|v| pretty(&v));
    }
    let mut out: Vec<u8> = Vec::with_capacity(s.len() + s.len() / 4);
    let mut depth: usize = 0;
    // Brackets still open, to check they close in order.
    let mut open: Vec<u8> = Vec::new();
    let mut i = 0;
    let newline = |out: &mut Vec<u8>, depth: usize| {
        out.push(b'\n');
        out.extend(std::iter::repeat_n(b' ', depth * 2));
    };
    while i < s.len() {
        let b = s[i];
        match b {
            b' ' | b'\t' | b'\n' | b'\r' => {}
            b'"' => {
                let start = i;
                i += 1;
                while i < s.len() && s[i] != b'"' {
                    if s[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i >= s.len() {
                    return None;
                }
                out.extend_from_slice(&s[start..=i]);
            }
            b'{' | b'[' => {
                let close = if b == b'{' { b'}' } else { b']' };
                // An empty object or array stays on its line.
                let mut j = i + 1;
                while j < s.len() && matches!(s[j], b' ' | b'\t' | b'\n' | b'\r') {
                    j += 1;
                }
                if s.get(j) == Some(&close) {
                    out.push(b);
                    out.push(close);
                    i = j + 1;
                    continue;
                }
                out.push(b);
                open.push(close);
                depth += 1;
                newline(&mut out, depth);
            }
            b'}' | b']' => {
                if open.pop() != Some(b) {
                    return None;
                }
                depth -= 1;
                newline(&mut out, depth);
                out.push(b);
            }
            b',' => {
                if open.is_empty() {
                    return None;
                }
                out.push(b',');
                newline(&mut out, depth);
            }
            b':' => out.extend_from_slice(b": "),
            b'-' | b'0'..=b'9' | b'a'..=b'z' => {
                // A number or true, false, null.
                let start = i;
                while i + 1 < s.len()
                    && matches!(s[i + 1], b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'.' | b'+' | b'-')
                {
                    i += 1;
                }
                let token = &s[start..=i];
                let ok = matches!(token, b"true" | b"false" | b"null")
                    || (!token[0].is_ascii_alphabetic()
                        && std::str::from_utf8(token).is_ok_and(|t| t.parse::<f64>().is_ok()));
                if !ok {
                    return None;
                }
                out.extend_from_slice(token);
            }
            _ => return None,
        }
        i += 1;
        if open.is_empty() && depth == 0 && !out.is_empty() {
            // One value: only blanks may follow.
            if s[i..]
                .iter()
                .all(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
            {
                break;
            }
            return None;
        }
    }
    if !open.is_empty() {
        return None;
    }
    String::from_utf8(out).ok()
}

/// XML (or HTML) with one element per line, indented; `None` when it does
/// not look like markup.
pub fn pretty_xml(text: &str) -> Option<String> {
    let text = text.trim();
    if !text.starts_with('<') {
        return None;
    }
    let mut out = String::new();
    let mut depth: usize = 0;
    let mut i = 0;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let end = text[i..].find('>').map(|e| i + e + 1)?;
            let tag = &text[i..end];
            let closing = tag.starts_with("</");
            let self_closing =
                tag.ends_with("/>") || tag.starts_with("<?") || tag.starts_with("<!");
            if closing {
                depth = depth.saturating_sub(1);
            }
            out.extend(std::iter::repeat_n(' ', depth * 2));
            out.push_str(tag);
            // Text right after an opening tag stays on its line with the
            // closing tag (`<a>text</a>`).
            let rest = &text[end..];
            let next_lt = rest.find('<').unwrap_or(rest.len());
            let inner = rest[..next_lt].trim();
            if !closing && !self_closing && !inner.is_empty() && rest[next_lt..].starts_with("</") {
                let close_end = rest[next_lt..].find('>').map(|e| next_lt + e + 1)?;
                out.push_str(inner);
                out.push_str(&rest[next_lt..close_end]);
                out.push('\n');
                i = end + close_end;
                continue;
            }
            out.push('\n');
            if !closing && !self_closing {
                depth += 1;
            }
            i = end;
        } else {
            let next = text[i..].find('<').map(|n| i + n).unwrap_or(text.len());
            let content = text[i..next].trim();
            if !content.is_empty() {
                out.extend(std::iter::repeat_n(' ', depth * 2));
                out.push_str(content);
                out.push('\n');
            }
            i = next;
        }
    }
    Some(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_numbers_survive() {
        let text = r#"{"z":1.50,"a":[true,null,{"k":"v\"q"}],"e":{},"n":-2e3}"#;
        let v = parse(text).unwrap();
        assert_eq!(
            pretty(&v),
            "{\n  \"z\": 1.50,\n  \"a\": [\n    true,\n    null,\n    {\n      \"k\": \"v\\\"q\"\n    }\n  ],\n  \"e\": {},\n  \"n\": -2e3\n}"
        );
        assert_eq!(v.summary(), "{4}");
        assert!(parse("{\"a\":}").is_err());
        assert!(parse("[1,2] x").is_err());
        assert_eq!(pretty_text("  [1, 2]\n"), Some("[\n  1,\n  2\n]".into()));
    }

    #[test]
    fn xml_indent() {
        assert_eq!(
            pretty_xml("<?xml version=\"1.0\"?><users><user id=\"1\">Ana</user><empty/></users>")
                .unwrap(),
            "<?xml version=\"1.0\"?>\n<users>\n  <user id=\"1\">Ana</user>\n  <empty/>\n</users>"
        );
        assert_eq!(pretty_xml("not xml"), None);
    }

    #[test]
    fn reindent_matches_pretty_without_a_tree() {
        for text in [
            r#"{"a":1,"b":[true,false,null,{"c":"x,y:{z}"},[]],"d":{},"e":-1.5e3,"f":"q\"uote"}"#,
            "[1, 2,\n 3]",
            "{}",
            r#"{"nested":{"deeper":{"list":[{"k":"v"}]}}}"#,
        ] {
            assert_eq!(reindent(text), pretty_text(text), "{text}");
        }
        assert_eq!(reindent("{\"a\":1"), None);
        assert_eq!(reindent("[1,2]]"), None);
        assert_eq!(reindent("{\"a\":1} x"), None);
        assert_eq!(reindent("<xml/>"), None);
        assert_eq!(reindent("[trash]"), None);
        assert_eq!(reindent("[1.2.3]"), None);
        let big = format!("[{}]", vec![r#"{"id":1,"name":"Ana"}"#; 50_000].join(","));
        let pretty = reindent(&big).unwrap();
        assert_eq!(pretty.lines().count(), 50_000 * 4 + 2);
    }
}
