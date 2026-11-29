//! OpenCollection YAML, the format of Bruno 3.x collections, as a document
//! tree that keeps the order of keys.
//!
//! Reading goes through yaml-rust2's event parser and resolves plain scalars
//! with the YAML 1.2 core schema, as the `yaml` npm library Bruno uses does.
//! Writing ports that library's `stringify` with Bruno's options (`indent: 2`,
//! `lineWidth: 0`, `defaultStringType: PLAIN`) and Bruno's blank line before
//! the top-level blocks (`stringifyYml` in `bruno-filestore`), so a file
//! Bruno wrote reads and writes back byte for byte (`tests/yaml_emitter.rs`
//! checks it against the library's own output).

use std::collections::HashMap;
use std::fmt;

use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser, Tag};
use yaml_rust2::scanner::{Marker, TScalarStyle};

/// A YAML value. Map keys are strings, as in the JavaScript objects Bruno
/// reads the files into.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

/// A file that is not valid YAML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YamlError {
    /// 1-based.
    pub line: usize,
    /// 1-based.
    pub column: usize,
    pub message: String,
}

impl fmt::Display for YamlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

impl std::error::Error for YamlError {}

impl Node {
    pub fn str(value: impl Into<String>) -> Node {
        Node::Str(value.into())
    }

    pub fn map() -> Node {
        Node::Map(Vec::new())
    }

    /// The value of `key` in a map.
    pub fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Node> {
        match self {
            Node::Map(entries) => entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value at a path of map keys.
    pub fn at(&self, path: &[&str]) -> Option<&Node> {
        path.iter().try_fold(self, |node, key| node.get(key))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Node::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Node::Bool(b) => Some(*b),
            Node::Str(s) if s == "true" => Some(true),
            Node::Str(s) if s == "false" => Some(false),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Node::Int(i) => Some(*i),
            Node::Float(f) if f.fract() == 0.0 && f.is_finite() => Some(*f as i64),
            Node::Str(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    pub fn as_seq(&self) -> &[Node] {
        match self {
            Node::Seq(items) => items,
            _ => &[],
        }
    }

    pub fn is_map(&self) -> bool {
        matches!(self, Node::Map(_))
    }

    /// A scalar as text, like JavaScript's `String(value)` (`null` reads as
    /// empty); collections read as empty.
    pub fn text(&self) -> String {
        match self {
            Node::Null | Node::Seq(_) | Node::Map(_) => String::new(),
            Node::Bool(b) => b.to_string(),
            Node::Int(i) => i.to_string(),
            Node::Float(f) => js_number(*f),
            Node::Str(s) => s.clone(),
        }
    }

    /// Sets `key` in a map: in place when it exists, otherwise before the
    /// first key that comes after it in `order` (or at the end). A node that
    /// is not a map becomes an empty one first.
    pub fn set(&mut self, key: &str, value: Node, order: &[&str]) {
        if !self.is_map() {
            *self = Node::map();
        }
        let Node::Map(entries) = self else {
            unreachable!()
        };
        if let Some(slot) = entries.iter_mut().find(|(k, _)| k == key) {
            slot.1 = value;
            return;
        }
        let rank = order.iter().position(|k| *k == key);
        let at = rank.and_then(|rank| {
            entries
                .iter()
                .position(|(k, _)| order.iter().position(|o| o == k).is_some_and(|r| r > rank))
        });
        match at {
            Some(i) => entries.insert(i, (key.to_string(), value)),
            None => entries.push((key.to_string(), value)),
        }
    }

    /// Sets `key` to `value`, or removes it when `value` is `None`.
    pub fn set_or_remove(&mut self, key: &str, value: Option<Node>, order: &[&str]) {
        match value {
            Some(value) => self.set(key, value, order),
            None => {
                self.remove(key);
            }
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<Node> {
        match self {
            Node::Map(entries) => {
                let i = entries.iter().position(|(k, _)| k == key)?;
                Some(entries.remove(i).1)
            }
            _ => None,
        }
    }

    /// The map at `key`, created (where `order` says) when missing.
    pub fn map_at(&mut self, key: &str, order: &[&str]) -> &mut Node {
        if !self.get(key).is_some_and(Node::is_map) {
            self.set(key, Node::map(), order);
        }
        self.get_mut(key).expect("just set")
    }

    /// Whether a map has no entries.
    pub fn is_empty_map(&self) -> bool {
        matches!(self, Node::Map(entries) if entries.is_empty())
    }
}

// ---------------------------------------------------------------------------
// Reading

/// Reads the first document of `text`. An empty file reads as an empty map.
pub fn parse(text: &str) -> Result<Node, YamlError> {
    let mut builder = Builder::default();
    let mut parser = Parser::new_from_str(text);
    parser.load(&mut builder, false).map_err(|e| YamlError {
        line: e.marker().line(),
        column: e.marker().col() + 1,
        message: e.info().to_string(),
    })?;
    Ok(builder.root.unwrap_or_else(Node::map))
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    anchors: HashMap<usize, Node>,
    root: Option<Node>,
}

enum Frame {
    Seq(usize, Vec<Node>),
    Map(usize, Vec<(String, Node)>, Option<String>),
}

impl Builder {
    fn value(&mut self, node: Node) {
        match self.stack.last_mut() {
            None => {
                if self.root.is_none() {
                    self.root = Some(node);
                }
            }
            Some(Frame::Seq(_, items)) => items.push(node),
            Some(Frame::Map(_, entries, key)) => match key.take() {
                None => *key = Some(key_text(&node)),
                Some(k) => {
                    // A repeated key keeps its first place and the last value.
                    if let Some(slot) = entries.iter_mut().find(|(e, _)| *e == k) {
                        slot.1 = node;
                    } else {
                        entries.push((k, node));
                    }
                }
            },
        }
    }

    fn anchor(&mut self, id: usize, node: &Node) {
        if id > 0 {
            self.anchors.insert(id, node.clone());
        }
    }
}

impl MarkedEventReceiver for Builder {
    fn on_event(&mut self, ev: Event, _mark: Marker) {
        match ev {
            Event::Scalar(value, style, anchor, tag) => {
                let node = resolve(value, style, tag.as_ref());
                self.anchor(anchor, &node);
                self.value(node);
            }
            Event::Alias(id) => {
                let node = self.anchors.get(&id).cloned().unwrap_or(Node::Null);
                self.value(node);
            }
            Event::SequenceStart(anchor, _) => self.stack.push(Frame::Seq(anchor, Vec::new())),
            Event::MappingStart(anchor, _) => self.stack.push(Frame::Map(anchor, Vec::new(), None)),
            Event::SequenceEnd | Event::MappingEnd => {
                let (anchor, node) = match self.stack.pop() {
                    Some(Frame::Seq(anchor, items)) => (anchor, Node::Seq(items)),
                    Some(Frame::Map(anchor, entries, _)) => (anchor, Node::Map(entries)),
                    None => return,
                };
                self.anchor(anchor, &node);
                self.value(node);
            }
            _ => {}
        }
    }
}

/// A map key as the JavaScript object key it becomes.
fn key_text(node: &Node) -> String {
    match node {
        Node::Null => "null".into(),
        Node::Seq(_) | Node::Map(_) => String::new(),
        other => other.text(),
    }
}

/// A scalar by the YAML 1.2 core schema.
fn resolve(value: String, style: TScalarStyle, tag: Option<&Tag>) -> Node {
    if let Some(tag) = tag {
        match tag.suffix.as_str() {
            "str" => return Node::Str(value),
            "null" => return Node::Null,
            _ => {}
        }
    }
    if style != TScalarStyle::Plain {
        return Node::Str(value);
    }
    let v = value.as_str();
    if is_null(v) {
        return Node::Null;
    }
    if let Some(b) = core_bool(v) {
        return Node::Bool(b);
    }
    if let Some(oct) = v
        .strip_prefix("0o")
        .filter(|d| !d.is_empty() && d.bytes().all(|b| (b'0'..=b'7').contains(&b)))
    {
        if let Ok(i) = i64::from_str_radix(oct, 8) {
            return Node::Int(i);
        }
    }
    if let Some(hex) = v
        .strip_prefix("0x")
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        if let Ok(i) = i64::from_str_radix(hex, 16) {
            return Node::Int(i);
        }
    }
    if is_core_int(v) {
        return match v.parse::<i64>() {
            Ok(i) => Node::Int(i),
            Err(_) => Node::Float(v.parse().unwrap_or(f64::NAN)),
        };
    }
    if let Some(f) = core_special_float(v) {
        return Node::Float(f);
    }
    if is_core_float(v) {
        if let Ok(f) = v.parse::<f64>() {
            return Node::Float(f);
        }
    }
    Node::Str(value)
}

fn is_null(v: &str) -> bool {
    matches!(v, "" | "~" | "null" | "Null" | "NULL")
}

fn core_bool(v: &str) -> Option<bool> {
    match v {
        "true" | "True" | "TRUE" => Some(true),
        "false" | "False" | "FALSE" => Some(false),
        _ => None,
    }
}

/// `^[-+]?[0-9]+$`
fn is_core_int(v: &str) -> bool {
    let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// `^(?:[-+]?\.(?:inf|Inf|INF)|\.nan|\.NaN|\.NAN)$`
fn core_special_float(v: &str) -> Option<f64> {
    match v {
        ".nan" | ".NaN" | ".NAN" => Some(f64::NAN),
        _ => {
            let (sign, rest) = match v.as_bytes().first() {
                Some(b'-') => (-1.0, &v[1..]),
                Some(b'+') => (1.0, &v[1..]),
                _ => (1.0, v),
            };
            matches!(rest, ".inf" | ".Inf" | ".INF").then_some(sign * f64::INFINITY)
        }
    }
}

/// `^[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)[eE][-+]?[0-9]+$` or
/// `^[-+]?(?:\.[0-9]+|[0-9]+\.[0-9]*)$`.
fn is_core_float(v: &str) -> bool {
    let s = v.strip_prefix(['-', '+']).unwrap_or(v);
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (int, frac) = match mantissa.find('.') {
        Some(i) => (&mantissa[..i], Some(&mantissa[i + 1..])),
        None => (mantissa, None),
    };
    let digits = |d: &str| d.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match frac {
        // `.5`, `1.`, `1.5`
        Some(frac) => {
            digits(int)
                && digits(frac)
                && (!int.is_empty() || !frac.is_empty())
                && !(int.is_empty() && frac.is_empty())
        }
        // `15` only with an exponent
        None => exponent.is_some() && !int.is_empty() && digits(int),
    };
    if !mantissa_ok || (int.is_empty() && frac.is_some_and(str::is_empty)) {
        return false;
    }
    match exponent {
        None => frac.is_some(),
        Some(e) => {
            let e = e.strip_prefix(['-', '+']).unwrap_or(e);
            !e.is_empty() && digits(e)
        }
    }
}

/// Whether a plain scalar would read back as something other than a string.
fn reads_as_non_string(v: &str) -> bool {
    is_null(v)
        || core_bool(v).is_some()
        || v.strip_prefix("0o")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| (b'0'..=b'7').contains(&b)))
        || is_core_int(v)
        || v.strip_prefix("0x")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_hexdigit()))
        || core_special_float(v).is_some()
        || is_core_float(v)
}

/// A number as JavaScript writes it (`JSON.stringify`), with YAML's names
/// for the non-finite ones.
pub fn js_number(f: f64) -> String {
    if f.is_nan() {
        return ".nan".into();
    }
    if f.is_infinite() {
        return if f < 0.0 { "-.inf" } else { ".inf" }.into();
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0" } else { "0" }.into();
    }
    // Shortest digits that read back the same, and the decimal exponent.
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').expect("{:e} has an exponent");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exp: i32 = exp.parse().expect("exponent");
    let k = digits.len() as i32;
    let n = exp + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign = if e < 0 { '-' } else { '+' };
        if k == 1 {
            format!("{digits}e{sign}{}", e.abs())
        } else {
            format!("{}.{}e{sign}{}", &digits[..1], &digits[1..], e.abs())
        }
    };
    if f < 0.0 {
        format!("-{body}")
    } else {
        body
    }
}

// ---------------------------------------------------------------------------
// Writing

/// The top-level keys Bruno separates with a blank line.
const BLOCK_KEYS: [&str; 13] = [
    "info",
    "http",
    "graphql",
    "grpc",
    "websocket",
    "mock",
    "routes",
    "runtime",
    "settings",
    "examples",
    "docs",
    "items",
    "request",
];

/// Writes a document as Bruno does.
pub fn emit(node: &Node) -> String {
    let ctx = Ctx {
        indent: String::new(),
        implicit_key: false,
    };
    let text = format!("{}\n", stringify(node, &ctx));
    let mut out: Vec<&str> = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 && !line.starts_with(' ') && !line.starts_with('\t') {
            let key = line.split(':').next().unwrap_or("");
            if BLOCK_KEYS.contains(&key) && out.last().is_some_and(|prev| !prev.trim().is_empty()) {
                out.push("");
            }
        }
        out.push(line);
    }
    out.join("\n")
}

struct Ctx {
    indent: String,
    implicit_key: bool,
}

const INDENT_STEP: &str = "  ";

fn stringify(node: &Node, ctx: &Ctx) -> String {
    match node {
        Node::Null => "null".into(),
        Node::Bool(b) => b.to_string(),
        Node::Int(i) => i.to_string(),
        Node::Float(f) => js_number(*f),
        Node::Str(s) => stringify_string(s, ctx),
        Node::Seq(items) => {
            if items.is_empty() {
                return "[]".into();
            }
            let item_ctx = Ctx {
                indent: format!("{}{INDENT_STEP}", ctx.indent),
                implicit_key: false,
            };
            let lines: Vec<String> = items
                .iter()
                .map(|item| format!("- {}", stringify(item, &item_ctx)))
                .collect();
            join_block(&lines, &ctx.indent)
        }
        Node::Map(entries) => {
            if entries.is_empty() {
                return "{}".into();
            }
            let item_ctx = Ctx {
                indent: ctx.indent.clone(),
                implicit_key: false,
            };
            let lines: Vec<String> = entries
                .iter()
                .map(|(k, v)| stringify_pair(k, v, &item_ctx))
                .collect();
            join_block(&lines, &ctx.indent)
        }
    }
}

fn join_block(lines: &[String], indent: &str) -> String {
    let mut out = lines[0].clone();
    for line in &lines[1..] {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push('\n');
            out.push_str(indent);
            out.push_str(line);
        }
    }
    out
}

fn stringify_pair(key: &str, value: &Node, ctx: &Ctx) -> String {
    let inner = format!("{}{INDENT_STEP}", ctx.indent);
    let key_ctx = Ctx {
        indent: inner.clone(),
        implicit_key: true,
    };
    let mut out = stringify_string(key, &key_ctx);
    out.push(':');
    let value_ctx = Ctx {
        indent: inner,
        implicit_key: false,
    };
    let value_str = stringify(value, &value_ctx);
    let ws = match value {
        Node::Seq(items) if !items.is_empty() => format!("\n{}", value_ctx.indent),
        Node::Map(entries) if !entries.is_empty() => format!("\n{}", value_ctx.indent),
        Node::Seq(_) | Node::Map(_) => " ".to_string(),
        _ if value_str.is_empty() || value_str.starts_with('\n') => String::new(),
        _ => " ".to_string(),
    };
    out.push_str(&ws);
    out.push_str(&value_str);
    out
}

/// `[\x00-\x08\x0b-\x1f\x7f-\x9f]`: written double quoted.
fn has_control(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}'))
}

/// `/^(%|---|\.\.\.)/m`
fn contains_document_marker(s: &str) -> bool {
    s.split('\n')
        .any(|line| line.starts_with('%') || line.starts_with("---") || line.starts_with("..."))
}

fn stringify_string(value: &str, ctx: &Ctx) -> String {
    if has_control(value) {
        return double_quoted(value, ctx);
    }
    plain_string(value, ctx)
}

/// The characters and sequences a plain scalar cannot have.
fn not_plain(v: &str) -> bool {
    let b = v.as_bytes();
    if let Some(first) = b.first() {
        if b"\n\t ,[]{}#&*!|>'\"%@`".contains(first) {
            return true;
        }
    }
    if v == "?" || v == "-" {
        return true;
    }
    if b.len() >= 2 && matches!(b[0], b'?' | b'-') && matches!(b[1], b' ' | b'\t') {
        return true;
    }
    for w in b.windows(2) {
        match (w[0], w[1]) {
            (b'\n' | b':', b' ' | b'\t') => return true,
            (b' ' | b'\t', b'\n') => return true,
            (b'\n' | b'\t' | b' ', b'#') => return true,
            _ => {}
        }
    }
    matches!(b.last(), Some(b'\n' | b'\t' | b' ' | b':'))
}

fn plain_string(value: &str, ctx: &Ctx) -> String {
    if ctx.implicit_key && value.contains('\n') {
        return quoted_string(value, ctx);
    }
    if not_plain(value) {
        return if ctx.implicit_key || !value.contains('\n') {
            quoted_string(value, ctx)
        } else {
            block_string(value, ctx)
        };
    }
    if !ctx.implicit_key && value.contains('\n') {
        return block_string(value, ctx);
    }
    if contains_document_marker(value) {
        if ctx.indent.is_empty() {
            return block_string(value, ctx);
        } else if ctx.implicit_key && ctx.indent == INDENT_STEP {
            return quoted_string(value, ctx);
        }
    }
    if reads_as_non_string(value) {
        return quoted_string(value, ctx);
    }
    value.to_string()
}

fn quoted_string(value: &str, ctx: &Ctx) -> String {
    let has_double = value.contains('"');
    let has_single = value.contains('\'');
    if has_double && !has_single {
        single_quoted(value, ctx)
    } else {
        double_quoted(value, ctx)
    }
}

/// `value.replace(/\n+/g, "$&" + insert)`
fn after_newline_runs(value: &str, insert: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '\n' && chars.peek() != Some(&'\n') {
            out.push_str(insert);
        }
    }
    out
}

fn single_quoted(value: &str, ctx: &Ctx) -> String {
    let around_newline = value.contains(" \n")
        || value.contains("\t\n")
        || value.contains("\n ")
        || value.contains("\n\t");
    if (ctx.implicit_key && value.contains('\n')) || around_newline {
        return double_quoted(value, ctx);
    }
    let indent = if !ctx.indent.is_empty() {
        ctx.indent.clone()
    } else if contains_document_marker(value) {
        INDENT_STEP.into()
    } else {
        String::new()
    };
    let escaped = value.replace('\'', "''");
    format!("'{}'", after_newline_runs(&escaped, &format!("\n{indent}")))
}

/// `JSON.stringify` of a string.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn double_quoted(value: &str, ctx: &Ctx) -> String {
    const MIN_MULTILINE_LENGTH: usize = 40;
    let json_text = json_string(value);
    let json: Vec<char> = json_text.chars().collect();
    let json_len_utf16: usize = json.iter().map(|c| c.len_utf16()).sum();
    let indent = if !ctx.indent.is_empty() {
        ctx.indent.clone()
    } else if contains_document_marker(value) {
        INDENT_STEP.into()
    } else {
        String::new()
    };
    let at = |i: usize| json.get(i).copied();
    let slice = |a: usize, b: usize| json[a..b.min(json.len())].iter().collect::<String>();
    let mut out = String::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < json.len() {
        let mut ch = json[i];
        if ch == ' ' && at(i + 1) == Some('\\') && at(i + 2) == Some('n') {
            // A space before a newline is escaped so folding keeps it.
            out.push_str(&slice(start, i));
            out.push_str("\\ ");
            i += 1;
            start = i;
            ch = '\\';
        }
        if ch == '\\' {
            match at(i + 1) {
                Some('u') => {
                    out.push_str(&slice(start, i));
                    let code = slice(i + 2, i + 6);
                    match code.as_str() {
                        "0000" => out.push_str("\\0"),
                        "0007" => out.push_str("\\a"),
                        "000b" => out.push_str("\\v"),
                        "001b" => out.push_str("\\e"),
                        "0085" => out.push_str("\\N"),
                        "00a0" => out.push_str("\\_"),
                        "2028" => out.push_str("\\L"),
                        "2029" => out.push_str("\\P"),
                        _ if code.starts_with("00") => {
                            out.push_str("\\x");
                            out.push_str(&code[2..]);
                        }
                        _ => out.push_str(&slice(i, i + 6)),
                    }
                    i += 5;
                    start = i + 1;
                }
                Some('n') => {
                    if ctx.implicit_key
                        || at(i + 2) == Some('"')
                        || json_len_utf16 < MIN_MULTILINE_LENGTH
                    {
                        i += 1;
                    } else {
                        // Folding eats the first newline.
                        out.push_str(&slice(start, i));
                        out.push_str("\n\n");
                        while at(i + 2) == Some('\\')
                            && at(i + 3) == Some('n')
                            && at(i + 4) != Some('"')
                        {
                            out.push('\n');
                            i += 2;
                        }
                        out.push_str(&indent);
                        // A space after a newline is escaped so folding keeps it.
                        if at(i + 2) == Some(' ') {
                            out.push('\\');
                        }
                        i += 1;
                        start = i + 1;
                    }
                }
                _ => i += 1,
            }
        }
        i += 1;
    }
    if start > 0 {
        out.push_str(&slice(start, json.len()));
        out
    } else {
        json_text
    }
}

fn block_string(value: &str, ctx: &Ctx) -> String {
    // A block cannot end in whitespace unless its last line has text.
    let trailing_blank = value.rfind('\n').is_some_and(|nl| {
        let rest = &value[nl + 1..];
        !rest.is_empty() && rest.bytes().all(|b| b == b' ' || b == b'\t')
    });
    if trailing_blank {
        return quoted_string(value, ctx);
    }
    let indent = if !ctx.indent.is_empty() {
        ctx.indent.clone()
    } else if contains_document_marker(value) {
        INDENT_STEP.into()
    } else {
        String::new()
    };
    if value.is_empty() {
        return "|\n".into();
    }
    // Chomping, from the whitespace at the end.
    let end_start = value.trim_end_matches(['\n', '\t', ' ']).len();
    let mut end = value[end_start..].to_string();
    let chomp = match end.find('\n') {
        None => "-",
        Some(nl) if value.len() == end.len() || nl != end.len() - 1 => "+",
        Some(_) => "",
    };
    let mut value = value.to_string();
    if !end.is_empty() {
        value.truncate(end_start);
        if end.ends_with('\n') {
            end.pop();
        }
        end = indent_inner_newline_runs(&end, &indent);
    }
    // Indentation indicator, from the whitespace at the start.
    let mut start_with_space = false;
    let mut start_end = 0;
    let mut start_nl: Option<usize> = None;
    for (i, b) in value.bytes().enumerate() {
        match b {
            b' ' => start_with_space = true,
            b'\n' => start_nl = Some(i),
            _ => break,
        }
        start_end = i + 1;
    }
    let start_len = match start_nl {
        Some(nl) if nl < start_end => nl + 1,
        Some(_) => start_end,
        None => 0,
    };
    let mut start = value[..start_len].to_string();
    if !start.is_empty() {
        value = value[start_len..].to_string();
        start = after_newline_runs(&start, &indent);
    }
    let indent_size = if indent.is_empty() { "1" } else { "2" };
    let header = format!("{}{chomp}", if start_with_space { indent_size } else { "" });
    let body = after_newline_runs(&value, &indent);
    format!("|{header}\n{indent}{start}{body}{end}")
}

/// `end.replace(/(^|(?<!\n))\n+(?!\n|$)/g, "$&" + indent)`: the indent after
/// each run of newlines that something other than a newline follows.
fn indent_inner_newline_runs(end: &str, indent: &str) -> String {
    let mut out = String::with_capacity(end.len());
    let mut chars = end.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '\n' && chars.peek().is_some_and(|n| *n != '\n') {
            out.push_str(indent);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        for (f, s) in [
            (1.0, "1"),
            (1.5, "1.5"),
            (-0.25, "-0.25"),
            (1e21, "1e+21"),
            (1.5e21, "1.5e+21"),
            (1e20, "100000000000000000000"),
            (1e-7, "1e-7"),
            (1.25e-7, "1.25e-7"),
            (0.000001, "0.000001"),
            (123456.789, "123456.789"),
        ] {
            assert_eq!(js_number(f), s, "{f}");
        }
    }

    #[test]
    fn plain_scalars_follow_the_core_schema() {
        let doc = parse(
            "a: 1\nb: '1'\nc: 1.5\nd: yes\ne: ~\nf: .inf\ng: 0x1F\nh: true\ni: 1.0.0\nj: 1.\n",
        )
        .unwrap();
        assert_eq!(doc.get("a"), Some(&Node::Int(1)));
        assert_eq!(doc.get("b"), Some(&Node::str("1")));
        assert_eq!(doc.get("c"), Some(&Node::Float(1.5)));
        assert_eq!(doc.get("d"), Some(&Node::str("yes")));
        assert_eq!(doc.get("e"), Some(&Node::Null));
        assert_eq!(doc.get("f"), Some(&Node::Float(f64::INFINITY)));
        assert_eq!(doc.get("g"), Some(&Node::Int(31)));
        assert_eq!(doc.get("h"), Some(&Node::Bool(true)));
        assert_eq!(doc.get("i"), Some(&Node::str("1.0.0")));
        assert_eq!(doc.get("j"), Some(&Node::Float(1.0)));
    }

    #[test]
    fn set_puts_a_new_key_in_its_place() {
        let mut doc = parse("info:\n  name: x\nsettings:\n  timeout: 0\n").unwrap();
        doc.set(
            "http",
            Node::map(),
            &["info", "http", "runtime", "settings", "docs"],
        );
        doc.set(
            "docs",
            Node::str("d"),
            &["info", "http", "runtime", "settings", "docs"],
        );
        let keys: Vec<&str> = match &doc {
            Node::Map(entries) => entries.iter().map(|(k, _)| k.as_str()).collect(),
            _ => unreachable!(),
        };
        assert_eq!(keys, ["info", "http", "settings", "docs"]);
    }

    #[test]
    fn a_broken_file_says_where() {
        let err = parse("a: [1, 2\nb: 3\n").unwrap_err();
        assert!(err.line >= 1, "{err}");
    }
}
