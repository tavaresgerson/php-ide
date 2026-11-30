//! The `.bru` format of Bruno collections, kept block by block.
//!
//! A file is a sequence of blocks: `name { … }`, holding `key: value` pairs
//! (a dictionary) or text (bodies, scripts, docs), and `name [ … ]`, a list.
//! [`BruDoc`] keeps each block's source; the IDE replaces only the blocks it
//! changes, so blocks it does not know and the ones it does not touch are
//! written back as they were (D14). Regenerated blocks follow Bruno's own
//! writer (`jsonToBru` in `bruno-lang`), so a file the IDE edits is the file
//! Bruno would have written.

use std::fmt;

/// A `.bru` file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BruDoc {
    pub blocks: Vec<Block>,
    /// What follows the last block (normally a newline).
    pub tail: String,
    /// What goes between a block the IDE adds and the one before it:
    /// a blank line (empty means that), or `\n` in environments.
    pub separator: String,
}

/// One block, with its source.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// What precedes the name: the blank lines after the previous block.
    pub lead: String,
    pub name: String,
    /// From the name to the closing `}` or `]`, inclusive.
    pub source: String,
}

/// A file that is not valid `.bru`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BruError {
    /// 1-based.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for BruError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for BruError {}

/// The blocks whose content is text, not pairs.
pub fn is_text_block(name: &str) -> bool {
    matches!(
        name,
        "body"
            | "body:json"
            | "body:text"
            | "body:xml"
            | "body:sparql"
            | "body:graphql"
            | "body:graphql:vars"
            | "script:pre-request"
            | "script:post-response"
            | "script:grpc:before-call-start"
            | "script:grpc:before-message-send"
            | "script:grpc:after-message-receive"
            | "script:grpc:after-call-end"
            | "tests"
            | "docs"
            | "example"
    )
}

fn line_of(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())]
        .bytes()
        .filter(|b| *b == b'\n')
        .count()
        + 1
}

impl BruDoc {
    /// Reads a file.
    pub fn parse(text: &str) -> Result<BruDoc, BruError> {
        let bytes = text.as_bytes();
        let mut blocks = Vec::new();
        let mut pos = 0;
        loop {
            let lead_start = pos;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos == bytes.len() {
                return Ok(BruDoc {
                    blocks,
                    tail: text[lead_start..].to_string(),
                    separator: String::new(),
                });
            }
            let name_start = pos;
            while pos < bytes.len()
                && !matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'[')
            {
                pos += 1;
            }
            let name = &text[name_start..pos];
            if let Some(key) = name.strip_suffix(':') {
                // `color: #ffffff`: a statement on one line (environments).
                let end = text[pos..]
                    .find(['\r', '\n'])
                    .map(|i| pos + i)
                    .unwrap_or(text.len());
                blocks.push(Block {
                    lead: text[lead_start..name_start].to_string(),
                    name: key.to_string(),
                    source: text[name_start..end].to_string(),
                });
                pos = end;
                continue;
            }
            while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
                pos += 1;
            }
            let end = match bytes.get(pos) {
                Some(b'{') => {
                    let after = pos + 1;
                    let rest = &text[after..];
                    let same_line = rest.find(|c: char| c != ' ' && c != '\t');
                    if same_line.is_some_and(|i| rest.as_bytes()[i] == b'}') {
                        // `name {}` on one line.
                        after + same_line.unwrap()
                    } else {
                        match rest.find("\n}") {
                            Some(i) => after + i + 1,
                            None => {
                                return Err(BruError {
                                    line: line_of(text, name_start),
                                    message: format!(
                                        "block \"{name}\" is not closed (a line with only \"}}\")"
                                    ),
                                })
                            }
                        }
                    }
                }
                Some(b'[') => match text[pos..].find(']') {
                    Some(i) => pos + i,
                    None => {
                        return Err(BruError {
                            line: line_of(text, name_start),
                            message: format!("list \"{name}\" is not closed (\"]\")"),
                        })
                    }
                },
                _ => {
                    return Err(BruError {
                        line: line_of(text, name_start),
                        message: if name.is_empty() {
                            "expected a block name".to_string()
                        } else {
                            format!("expected \"{{\" or \"[\" after \"{name}\"")
                        },
                    })
                }
            };
            blocks.push(Block {
                lead: text[lead_start..name_start].to_string(),
                name: name.to_string(),
                source: text[name_start..=end].to_string(),
            });
            pos = end + 1;
        }
    }

    /// The file's text.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for block in &self.blocks {
            out.push_str(&block.lead);
            out.push_str(&block.source);
        }
        out.push_str(&self.tail);
        out
    }

    pub fn block(&self, name: &str) -> Option<&Block> {
        self.blocks.iter().find(|b| b.name == name)
    }

    pub fn has(&self, name: &str) -> bool {
        self.block(name).is_some()
    }

    /// Replaces the block named `name` (or, when `also` names other blocks,
    /// the first of those) with `source`, or inserts it at its place in
    /// `order`. `None` removes it.
    pub fn put(&mut self, name: &str, source: Option<String>, order: &[&str]) {
        self.put_replacing(name, &[], source, order)
    }

    /// Like [`BruDoc::put`], also replacing blocks named in `others` (the
    /// request line, whose name is the method).
    pub fn put_replacing(
        &mut self,
        name: &str,
        others: &[&str],
        source: Option<String>,
        order: &[&str],
    ) {
        let existing = self
            .blocks
            .iter()
            .position(|b| b.name == name || others.contains(&b.name.as_str()));
        match (existing, source) {
            (Some(i), Some(source)) => {
                self.blocks[i].name = name.to_string();
                self.blocks[i].source = source;
                // Only one block of each kind.
                let mut j = i + 1;
                while j < self.blocks.len() {
                    if self.blocks[j].name == name || others.contains(&self.blocks[j].name.as_str())
                    {
                        self.remove_at(j);
                    } else {
                        j += 1;
                    }
                }
            }
            (Some(_), None) => {
                while let Some(i) = self
                    .blocks
                    .iter()
                    .position(|b| b.name == name || others.contains(&b.name.as_str()))
                {
                    self.remove_at(i);
                }
            }
            (None, Some(source)) => self.insert(name, source, order),
            (None, None) => {}
        }
    }

    /// Replaces every block named `name` (Bruno writes one `example` block
    /// per example) with `sources`, in order, at their place in `order`.
    pub fn put_all(&mut self, name: &str, sources: Vec<String>, order: &[&str]) {
        self.put(name, None, order);
        for source in sources {
            self.insert(name, source, order);
        }
    }

    fn remove_at(&mut self, i: usize) {
        let removed = self.blocks.remove(i);
        if i == 0 {
            if let Some(next) = self.blocks.first_mut() {
                // The file still starts with its first block.
                next.lead = removed.lead;
            }
        }
        if self.blocks.is_empty() {
            self.tail = String::new();
        }
    }

    fn insert(&mut self, name: &str, source: String, order: &[&str]) {
        let rank = order_rank(order, name);
        // After the last block that comes before it in `order`.
        let after = self.blocks.iter().rposition(|b| {
            rank.is_some_and(|r| order_rank(order, &b.name).is_some_and(|br| br <= r))
        });
        let at = match after {
            // Past the unknown blocks that follow it, up to the next known one.
            Some(i) => {
                let mut at = i + 1;
                while at < self.blocks.len() && order_rank(order, &self.blocks[at].name).is_none() {
                    at += 1;
                }
                at
            }
            None if rank.is_some() => {
                // Before the first known block that comes after it.
                self.blocks
                    .iter()
                    .position(|b| order_rank(order, &b.name).is_some())
                    .unwrap_or(self.blocks.len())
            }
            None => self.blocks.len(),
        };
        let sep = if self.separator.is_empty() {
            "\n\n".to_string()
        } else {
            self.separator.clone()
        };
        let block = Block {
            lead: sep.clone(),
            name: name.to_string(),
            source,
        };
        if self.blocks.is_empty() {
            self.blocks.push(Block {
                lead: String::new(),
                ..block
            });
            self.tail = "\n".to_string();
        } else if at == 0 {
            let first_lead = std::mem::replace(&mut self.blocks[0].lead, sep);
            self.blocks.insert(
                0,
                Block {
                    lead: first_lead,
                    ..block
                },
            );
        } else {
            self.blocks.insert(at, block);
        }
    }
}

/// A block's place in `order`; `*` at the end of an entry matches a prefix.
fn order_rank(order: &[&str], name: &str) -> Option<usize> {
    order.iter().position(|o| match o.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => *o == name,
    })
}

// ---------------------------------------------------------------------------
// Reading a block

/// A `key: value` pair of a dictionary block.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pair {
    /// `@name(args)` lines before the pair, as written (without the block's
    /// indentation).
    pub annotations: Vec<String>,
    /// Written with `~`.
    pub disabled: bool,
    /// Without the `~`, unquoted.
    pub key: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A value on the line, or a `'''` block (with the content type that may
    /// follow it).
    Text {
        text: String,
        content_type: Option<String>,
    },
    /// `key: [` items `]`.
    List(Vec<String>),
}

impl Default for Value {
    fn default() -> Self {
        Value::Text {
            text: String::new(),
            content_type: None,
        }
    }
}

impl Pair {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Pair {
        Pair {
            key: key.into(),
            value: Value::Text {
                text: value.into(),
                content_type: None,
            },
            ..Pair::default()
        }
    }

    /// The value as text (a list reads as its items, one per line).
    pub fn text(&self) -> String {
        match &self.value {
            Value::Text { text, .. } => text.clone(),
            Value::List(items) => items.join("\n"),
        }
    }

    /// The `@description('…')` annotation.
    pub fn description(&self) -> Option<String> {
        self.annotations
            .iter()
            .find_map(|a| annotation_arg(a, "description"))
    }

    /// The annotations other than the description.
    pub fn other_annotations(&self) -> Vec<String> {
        self.annotations
            .iter()
            .filter(|a| annotation_name(a) != "description")
            .cloned()
            .collect()
    }
}

impl Block {
    /// What is between the delimiters.
    fn inner(&self) -> &str {
        let open = self
            .source
            .find(['{', '['])
            .map(|i| i + 1)
            .unwrap_or(self.source.len());
        let close = self.source.len().saturating_sub(1).max(open);
        &self.source[open..close]
    }

    /// The value of a one-line statement (`color: #ffffff`).
    pub fn line_value(&self) -> String {
        self.source
            .split_once(':')
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    }

    /// The content of a text block, without the two spaces of indentation.
    pub fn text(&self) -> String {
        let inner = self.inner();
        let inner = inner.trim_start_matches(['\r', '\n']);
        // The newline before the closing brace is not content.
        let inner = inner.strip_suffix('\n').unwrap_or(inner);
        let inner = inner.strip_suffix('\r').unwrap_or(inner);
        split_lines(inner)
            .map(|line| line.strip_prefix("  ").unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The items of a `[ … ]` block (separated by commas or line breaks).
    pub fn items(&self) -> Vec<String> {
        self.inner()
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('@'))
            .map(str::to_string)
            .collect()
    }

    /// The pairs of a dictionary block.
    pub fn pairs(&self) -> Vec<Pair> {
        parse_pairs(self.inner())
    }

    /// The text value of the first enabled pair with `key`.
    pub fn get(&self, key: &str) -> Option<String> {
        self.pairs()
            .into_iter()
            .find(|p| p.key == key && !p.disabled)
            .map(|p| p.text())
    }
}

/// Lines split on `\r\n`, `\r` or `\n`, as Bruno splits them.
fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let s = rest?;
        match s.find(['\r', '\n']) {
            Some(i) => {
                let skip = if s[i..].starts_with("\r\n") { 2 } else { 1 };
                rest = Some(&s[i + skip..]);
                Some(&s[..i])
            }
            None => {
                rest = None;
                Some(s)
            }
        }
    })
}

fn annotation_name(annotation: &str) -> &str {
    let a = annotation.trim_start().trim_start_matches('@');
    let end = a.find(['(', ' ', '\t', '\n', '\r']).unwrap_or(a.len());
    &a[..end]
}

/// The argument of an annotation named `name`, unquoted.
fn annotation_arg(annotation: &str, name: &str) -> Option<String> {
    if annotation_name(annotation) != name {
        return None;
    }
    let a = annotation.trim();
    let open = a.find('(')?;
    let arg = a[open + 1..].strip_suffix(')')?;
    Some(
        if let Some(block) = arg.strip_prefix("'''").and_then(|s| s.strip_suffix("'''")) {
            multiline_annotation_text(block)
        } else if let Some(s) = arg.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            s.to_string()
        } else if let Some(s) = arg.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            unescape_double_quoted(s)
        } else {
            arg.to_string()
        },
    )
}

/// `parseAnnotationMultilineTextBlock` with `unescapeMultilineDescription`.
fn multiline_annotation_text(content: &str) -> String {
    if !content.contains(['\n', '\r']) {
        return content.to_string();
    }
    let mut lines: Vec<&str> = split_lines(content).collect();
    if lines.first() == Some(&"") {
        lines.remove(0);
    }
    if lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let min = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    let text = lines
        .iter()
        .map(|l| if l.trim().is_empty() { "" } else { &l[min..] })
        .collect::<Vec<_>>()
        .join("\n");
    text.replace("\\'\\'\\'", "'''").replace("\\\\'", "\\'")
}

fn unescape_double_quoted(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('r') => out.push('\r'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether a line is an annotation: `@name` or `@name(args)` with nothing
/// but spaces after it (not `@name: value`, a key that starts with `@`).
fn annotation_end(text: &str, start: usize) -> Option<usize> {
    let s = &text[start..];
    let s_trim = s.trim_start_matches([' ', '\t']);
    let offset = s.len() - s_trim.len();
    if !s_trim.starts_with('@') {
        return None;
    }
    let name_len = s_trim[1..]
        .find(['(', ')', ' ', '\t', '\r', '\n', ':'])
        .unwrap_or(s_trim.len() - 1);
    if name_len == 0 {
        return None;
    }
    let mut i = 1 + name_len;
    if s_trim[i..].starts_with('(') {
        // The argument: a ''' block, a quoted string or text up to ")".
        let arg = &s_trim[i + 1..];
        let close = if let Some(rest) = arg.strip_prefix("'''") {
            rest.find("'''").map(|j| 3 + j + 3)?
        } else if let Some(rest) = arg.strip_prefix('\'') {
            rest.find('\'').map(|j| 1 + j + 1)?
        } else if arg.starts_with('"') {
            let mut j = 1;
            let b = arg.as_bytes();
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            (j < b.len()).then_some(j + 1)?
        } else {
            arg.find(')')?
        };
        if !arg[close..].starts_with(')') {
            return None;
        }
        i += 1 + close + 1;
    }
    // Then only spaces to the end of the line, and not a ":".
    let after = &s_trim[i..];
    let line_end = after.find('\n').unwrap_or(after.len());
    let rest_of_line = after[..line_end].trim_end_matches('\r');
    if !rest_of_line.trim().is_empty() {
        return None;
    }
    Some(start + offset + i + line_end)
}

fn parse_pairs(inner: &str) -> Vec<Pair> {
    let mut pairs = Vec::new();
    let mut annotations = Vec::new();
    let mut pos = 0;
    let len = inner.len();
    while pos < len {
        // Skip blank lines.
        let line_end = inner[pos..].find('\n').map(|i| pos + i).unwrap_or(len);
        let line = &inner[pos..line_end];
        if line.trim().is_empty() {
            pos = line_end + 1;
            continue;
        }
        if let Some(end) = annotation_end(inner, pos) {
            let raw = &inner[pos..end];
            annotations.push(dedent_annotation(raw));
            pos = end + 1;
            continue;
        }
        let (pair, next) = parse_pair(inner, pos, std::mem::take(&mut annotations));
        pairs.push(pair);
        pos = next;
    }
    pairs
}

/// An annotation as written, without the block's two spaces.
fn dedent_annotation(raw: &str) -> String {
    split_lines(raw.trim_start_matches([' ', '\t']).trim_end())
        .enumerate()
        .map(|(i, l)| {
            if i == 0 {
                l
            } else {
                l.strip_prefix("  ").unwrap_or(l)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses the pair that starts on the line at `pos`; returns where the next
/// line starts.
fn parse_pair(inner: &str, pos: usize, annotations: Vec<String>) -> (Pair, usize) {
    let len = inner.len();
    let line_end = inner[pos..].find('\n').map(|i| pos + i).unwrap_or(len);
    let line = inner[pos..line_end].trim_end_matches('\r');
    let s = line.trim_start_matches([' ', '\t']);
    let mut pair = Pair {
        annotations,
        ..Pair::default()
    };
    // The key.
    let quoted = s.strip_prefix('~').unwrap_or(s).starts_with('"');
    let rest = if quoted {
        let (disabled, body) = match s.strip_prefix('~') {
            Some(b) => (true, b),
            None => (false, s),
        };
        let b = body.as_bytes();
        let mut key = String::new();
        let mut j = 1;
        while j < b.len() && b[j] != b'"' {
            if b[j] == b'\\' && b.get(j + 1) == Some(&b'"') {
                key.push('"');
                j += 2;
            } else {
                let c = body[j..].chars().next().unwrap();
                key.push(c);
                j += c.len_utf8();
            }
        }
        pair.disabled = disabled;
        pair.key = key;
        body.get(j + 1..).unwrap_or("")
    } else {
        let key_end = s.find([':', ' ', '\t']).unwrap_or(s.len());
        let key = &s[..key_end];
        match key.strip_prefix('~') {
            Some(k) => {
                pair.disabled = true;
                pair.key = k.to_string();
            }
            None => pair.key = key.to_string(),
        }
        &s[key_end..]
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let value = rest.trim_start_matches([' ', '\t']);
    // A ''' block: it may close on a later line.
    if value.starts_with("'''") {
        // `value` ends the line, so it starts this far into `inner`.
        let abs_start = pos + line.len() - value.len() + 3;
        if let Some(close_rel) = inner[abs_start..].find("'''") {
            let close = abs_start + close_rel;
            let content = &inner[abs_start..close];
            let text = content
                .split('\n')
                .map(|l| l.get(4..).unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n");
            let close_line_end = inner[close..].find('\n').map(|i| close + i).unwrap_or(len);
            let after_close = inner[close + 3..close_line_end].trim();
            let content_type = after_close
                .strip_prefix("@contentType(")
                .and_then(|s| s.strip_suffix(')'))
                .map(str::to_string);
            pair.value = Value::Text {
                text: text.trim().to_string(),
                content_type,
            };
            return (pair, close_line_end + 1);
        }
    }
    // A list: `[` alone, items on the next lines, then `]`.
    if value.trim_end() == "[" {
        let mut items = Vec::new();
        let mut p = line_end + 1;
        while p < len {
            let e = inner[p..].find('\n').map(|i| p + i).unwrap_or(len);
            let item = inner[p..e].trim();
            p = e + 1;
            if item == "]" {
                break;
            }
            if !item.is_empty() {
                items.push(item.to_string());
            }
        }
        pair.value = Value::List(items);
        return (pair, p);
    }
    pair.value = Value::Text {
        text: value.trim().to_string(),
        content_type: None,
    };
    (pair, line_end + 1)
}

// ---------------------------------------------------------------------------
// Writing a block (Bruno's `jsonToBru`)

/// How keys are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keys {
    /// As they are (meta, path params, variables, assertions).
    Raw,
    /// Quoted when they have `:`, `"`, `{`, `}` or a space (headers, query
    /// params, form fields).
    Quoted,
}

/// `getKeyString`
fn key_string(key: &str, keys: Keys) -> String {
    if keys == Keys::Quoted && key.contains([':', '"', '{', '}', ' ']) {
        format!("\"{}\"", key.replace('"', "\\\""))
    } else {
        key.to_string()
    }
}

/// Two spaces before each line (`indentString`).
fn indent(text: &str, levels: usize) -> String {
    let pad = "  ".repeat(levels);
    split_lines(text)
        .map(|l| format!("{pad}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `getValueString`: one line, or a `'''` block.
pub fn value_string(value: &str) -> String {
    if value.contains(['\n', '\r']) {
        format!("'''\n{}\n'''", indent(value, 1))
    } else {
        value.to_string()
    }
}

/// One pair, without the block's indentation.
fn pair_text(pair: &Pair, keys: Keys) -> String {
    let mut out = String::new();
    for a in &pair.annotations {
        out.push_str(a);
        out.push('\n');
    }
    if pair.disabled {
        out.push('~');
    }
    out.push_str(&key_string(&pair.key, keys));
    out.push_str(": ");
    match &pair.value {
        Value::Text { text, content_type } => {
            out.push_str(&value_string(text));
            if let Some(ct) = content_type {
                out.push_str(&format!(" @contentType({ct})"));
            }
        }
        Value::List(items) => {
            out.push_str("[\n");
            for item in items {
                out.push_str("  ");
                out.push_str(item);
                out.push('\n');
            }
            out.push(']');
        }
    }
    out
}

/// A dictionary block.
pub fn dict_block(name: &str, pairs: &[Pair], keys: Keys) -> String {
    let mut out = format!("{name} {{");
    if !pairs.is_empty() {
        out.push('\n');
        out.push_str(&indent(
            &pairs
                .iter()
                .map(|p| pair_text(p, keys))
                .collect::<Vec<_>>()
                .join("\n"),
            1,
        ));
    }
    out.push_str("\n}");
    out
}

/// A dictionary block with the enabled pairs first, as Bruno writes lists of
/// headers, parameters, variables and assertions.
pub fn list_block(name: &str, pairs: &[Pair], keys: Keys) -> String {
    let ordered: Vec<Pair> = pairs
        .iter()
        .filter(|p| !p.disabled)
        .chain(pairs.iter().filter(|p| p.disabled))
        .cloned()
        .collect();
    dict_block(name, &ordered, keys)
}

/// A text block.
pub fn text_block(name: &str, text: &str) -> String {
    format!("{name} {{\n{}\n}}", indent(text, 1))
}

/// A `[ … ]` block, one item per line (`vars:secret [a, b]` is written as
/// Bruno does: comma separated).
pub fn items_block(name: &str, items: &[String]) -> String {
    if items.is_empty() {
        format!("{name} []")
    } else {
        format!(
            "{name} [\n{}\n]",
            items
                .iter()
                .map(|i| format!("  {i}"))
                .collect::<Vec<_>>()
                .join(",\n")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: &str = "meta {\n  name: Get\n  type: http\n  seq: 1\n  tags: [\n    smoke\n  ]\n}\n\nget {\n  url: {{host}}/a\n  body: none\n  auth: none\n}\n\nheaders {\n  @description('the type')\n  content-type: application/json\n  \"key with spaces\": allowed\n  ~\"disabled:colon\": x\n  ~x-off: 1\n}\n\nbody:json {\n  {\n    \"a\": 1\n  }\n}\n\nunknown:block {\n  anything goes\n}\n\ndocs {\n  # Title\n  \n  text\n}\n";

    #[test]
    fn a_file_reads_and_writes_back_unchanged() {
        let doc = BruDoc::parse(REQUEST).unwrap();
        assert_eq!(doc.render(), REQUEST);
        let names: Vec<&str> = doc.blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "meta",
                "get",
                "headers",
                "body:json",
                "unknown:block",
                "docs"
            ]
        );
    }

    #[test]
    fn pairs_text_and_lists() {
        let doc = BruDoc::parse(REQUEST).unwrap();
        let meta = doc.block("meta").unwrap().pairs();
        assert_eq!(meta[0], Pair::new("name", "Get"));
        assert_eq!(meta[3].value, Value::List(vec!["smoke".into()]));
        let headers = doc.block("headers").unwrap().pairs();
        assert_eq!(headers.len(), 4);
        assert_eq!(headers[0].description().as_deref(), Some("the type"));
        assert_eq!(headers[1].key, "key with spaces");
        assert!(headers[2].disabled);
        assert_eq!(headers[2].key, "disabled:colon");
        assert_eq!(headers[3].key, "x-off");
        assert_eq!(doc.block("body:json").unwrap().text(), "{\n  \"a\": 1\n}");
        assert_eq!(doc.block("docs").unwrap().text(), "# Title\n\ntext");
    }

    #[test]
    fn regenerated_blocks_are_written_as_bruno_writes_them() {
        let doc = BruDoc::parse(REQUEST).unwrap();
        let headers = doc.block("headers").unwrap();
        assert_eq!(
            list_block("headers", &headers.pairs(), Keys::Quoted),
            headers.source
        );
        let body = doc.block("body:json").unwrap();
        assert_eq!(text_block("body:json", &body.text()), body.source);
        let docs = doc.block("docs").unwrap();
        assert_eq!(text_block("docs", &docs.text()), docs.source);
    }

    #[test]
    fn multiline_values_and_content_types() {
        let text = "body:multipart-form {\n  json: '''\n    {\n      \"a\": 1\n    }\n  ''' @contentType(application/json)\n  file: @file(a.png|b.png) @contentType(image/png)\n}\n";
        let doc = BruDoc::parse(text).unwrap();
        let pairs = doc.block("body:multipart-form").unwrap().pairs();
        assert_eq!(
            pairs[0].value,
            Value::Text {
                text: "{\n  \"a\": 1\n}".into(),
                content_type: Some("application/json".into())
            }
        );
        assert_eq!(
            pairs[1].text(),
            "@file(a.png|b.png) @contentType(image/png)"
        );
        assert_eq!(
            list_block("body:multipart-form", &pairs, Keys::Quoted),
            doc.blocks[0].source
        );
    }

    #[test]
    fn blocks_are_replaced_inserted_and_removed_in_place() {
        let order = ["meta", "get", "headers", "body:json", "docs"];
        let mut doc = BruDoc::parse(REQUEST).unwrap();
        doc.put(
            "headers",
            Some(list_block(
                "headers",
                &[Pair::new("accept", "*/*")],
                Keys::Quoted,
            )),
            &order,
        );
        doc.put("body:json", None, &order);
        doc.put("docs", None, &order);
        doc.put("docs", Some(text_block("docs", "new")), &order);
        let text = doc.render();
        assert!(
            text.contains("headers {\n  accept: */*\n}\n\nunknown:block"),
            "{text}"
        );
        assert!(!text.contains("body:json"));
        assert!(
            text.ends_with("unknown:block {\n  anything goes\n}\n\ndocs {\n  new\n}\n"),
            "{text}"
        );
    }

    #[test]
    fn a_key_starting_with_at_is_not_an_annotation() {
        let text = "vars:post-response {\n  @orderNumber: $res.body.orderNumber\n  @number\n  count: 2\n}\n";
        let pairs = BruDoc::parse(text).unwrap().blocks[0].pairs();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].key, "@orderNumber");
        assert_eq!(pairs[1].annotations, ["@number"]);
    }

    #[test]
    fn environment_statements() {
        let text = "vars {\n  host: http://localhost\n  ~off: 1\n}\nvars:secret [\n  token,\n  ~old\n]\ncolor: #ff0000\n";
        let doc = BruDoc::parse(text).unwrap();
        assert_eq!(doc.render(), text);
        assert_eq!(doc.block("vars:secret").unwrap().items(), ["token", "~old"]);
        assert_eq!(doc.block("color").unwrap().line_value(), "#ff0000");
    }

    #[test]
    fn errors_name_the_line() {
        let err = BruDoc::parse("meta {\n  name: x\n}\n\nget {\n  url: y\n").unwrap_err();
        assert_eq!(err.line, 5);
    }
}
