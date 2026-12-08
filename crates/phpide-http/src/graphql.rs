//! GraphQL (20, L-31): the schema — read by introspection, or from a file
//! of SDL or introspection JSON, as Bruno takes it —, a parser of queries
//! and their validation against the schema (graphql-js 16's
//! `specifiedRules`, all 26, with its messages, in the order it reports
//! them and where: tests/graphql_js.rs compares case by case), the
//! variables' JSON against the declared types (its
//! `coerceVariableValues`), and completion at the cursor: fields with
//! their arguments and types, arguments, values (enums, booleans, input
//! objects' fields), variables, directives, fragments and type
//! conditions — and the declared variables in the variables' JSON.

use std::collections::{BTreeSet, HashMap};

use serde_json::Value as Json;

/// The introspection query: everything completion and validation use.
pub const INTROSPECTION_QUERY: &str = "query IntrospectionQuery { __schema { queryType { name } mutationType { name } subscriptionType { name } types { ...FullType } directives { name description locations args { ...InputValue } } } } fragment FullType on __Type { kind name description fields(includeDeprecated: true) { name description args { ...InputValue } type { ...TypeRef } isDeprecated deprecationReason } inputFields { ...InputValue } interfaces { ...TypeRef } enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason } possibleTypes { ...TypeRef } } fragment InputValue on __InputValue { name description type { ...TypeRef } defaultValue } fragment TypeRef on __Type { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } } } } }";

/// An argument or a field of an input object.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputValue {
    pub name: String,
    /// As written: `[ID!]!`.
    pub type_text: String,
    /// The named type under the lists and non-nulls: `ID`.
    pub type_name: String,
    /// The default value, as GraphQL text.
    pub default: Option<String>,
    pub description: String,
}

impl InputValue {
    /// Must be given: non-null, without a default.
    pub fn required(&self) -> bool {
        self.type_text.ends_with('!') && self.default.is_none()
    }
}

/// A field of an object or interface type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Field {
    pub name: String,
    /// The type as written (`[User!]!`).
    pub type_text: String,
    /// The named type under the lists and non-nulls (`User`).
    pub type_name: String,
    /// `name: Type` of each argument.
    pub args: Vec<String>,
    pub arguments: Vec<InputValue>,
    pub description: String,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EnumValue {
    pub name: String,
    pub description: String,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Type {
    /// `OBJECT`, `INTERFACE`, `UNION`, `ENUM`, `INPUT_OBJECT`, `SCALAR`.
    pub kind: String,
    pub description: String,
    pub fields: Vec<Field>,
    pub input_fields: Vec<InputValue>,
    pub enum_values: Vec<EnumValue>,
    /// The object types of a union or an interface.
    pub possible_types: Vec<String>,
    pub interfaces: Vec<String>,
    /// An input object marked `@oneOf`: exactly one field is given.
    pub one_of: bool,
}

impl Type {
    /// Objects, interfaces and unions (types with selections).
    pub fn is_composite(&self) -> bool {
        matches!(self.kind.as_str(), "OBJECT" | "INTERFACE" | "UNION")
    }

    /// Types a variable can have.
    pub fn is_input(&self) -> bool {
        matches!(self.kind.as_str(), "SCALAR" | "ENUM" | "INPUT_OBJECT")
    }
}

/// A directive the schema knows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Directive {
    pub name: String,
    pub description: String,
    /// `QUERY`, `FIELD`, `FRAGMENT_SPREAD`, `INLINE_FRAGMENT`…
    pub locations: Vec<String>,
    pub args: Vec<InputValue>,
    /// Can be used more than once at a location.
    pub repeatable: bool,
}

/// A schema, as introspection or SDL gave it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Schema {
    pub query: Option<String>,
    pub mutation: Option<String>,
    pub subscription: Option<String>,
    pub types: HashMap<String, Type>,
    pub directives: Vec<Directive>,
}

/// `[User!]!` and `User` from an introspection type reference.
fn type_ref(v: &Json) -> (String, String) {
    match v["kind"].as_str() {
        Some("NON_NULL") => {
            let (text, name) = type_ref(&v["ofType"]);
            (format!("{text}!"), name)
        }
        Some("LIST") => {
            let (text, name) = type_ref(&v["ofType"]);
            (format!("[{text}]"), name)
        }
        _ => {
            let name = v["name"].as_str().unwrap_or_default().to_string();
            (name.clone(), name)
        }
    }
}

/// The named type of a type as written (`[User!]!` → `User`).
pub fn named_type(text: &str) -> &str {
    text.trim_matches(|c: char| matches!(c, '[' | ']' | '!') || c.is_whitespace())
}

fn text_of(v: &Json) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn input_value_json(v: &Json) -> InputValue {
    let (type_text, type_name) = type_ref(&v["type"]);
    InputValue {
        name: text_of(&v["name"]),
        type_text,
        type_name,
        default: v["defaultValue"].as_str().map(str::to_string),
        description: text_of(&v["description"]),
    }
}

const BUILTIN_SCALARS: [&str; 5] = ["Int", "Float", "String", "Boolean", "ID"];

impl Schema {
    /// A schema file as Bruno loads one: introspection JSON (with or
    /// without `data`) or SDL.
    pub fn load(text: &str) -> Result<Schema, String> {
        if text.trim_start().starts_with('{') {
            Schema::from_introspection(text.as_bytes())
        } else {
            Schema::from_sdl(text)
        }
    }

    /// The schema in an introspection response (`{"data": {"__schema": …}}`
    /// or `{"__schema": …}`).
    pub fn from_introspection(body: &[u8]) -> Result<Schema, String> {
        let json: Json =
            serde_json::from_slice(body).map_err(|e| format!("The response is not JSON: {e}"))?;
        if let Some(errors) = json["errors"].as_array().filter(|e| !e.is_empty()) {
            let first = errors[0]["message"].as_str().unwrap_or("error");
            return Err(format!("The server answered with errors: {first}"));
        }
        let schema = if json["data"]["__schema"].is_object() {
            &json["data"]["__schema"]
        } else {
            &json["__schema"]
        };
        let types = schema["types"]
            .as_array()
            .ok_or("The response has no schema (data.__schema.types)")?;
        let root = |key: &str| schema[key]["name"].as_str().map(str::to_string);
        let mut out = Schema {
            query: root("queryType"),
            mutation: root("mutationType"),
            subscription: root("subscriptionType"),
            types: HashMap::new(),
            directives: Vec::new(),
        };
        for t in types {
            let Some(name) = t["name"].as_str() else {
                continue;
            };
            let list = |key: &str| t[key].as_array().cloned().unwrap_or_default();
            let fields = list("fields")
                .iter()
                .map(|f| {
                    let (type_text, type_name) = type_ref(&f["type"]);
                    let arguments: Vec<InputValue> =
                        list_of(&f["args"]).iter().map(input_value_json).collect();
                    Field {
                        name: text_of(&f["name"]),
                        type_text,
                        type_name,
                        args: arguments
                            .iter()
                            .map(|a| format!("{}: {}", a.name, a.type_text))
                            .collect(),
                        arguments,
                        description: text_of(&f["description"]),
                        deprecated: f["isDeprecated"].as_bool().unwrap_or(false),
                    }
                })
                .collect();
            let names = |key: &str| -> Vec<String> {
                list(key)
                    .iter()
                    .filter_map(|r| r["name"].as_str().map(str::to_string))
                    .collect()
            };
            out.types.insert(
                name.to_string(),
                Type {
                    kind: text_of(&t["kind"]),
                    description: text_of(&t["description"]),
                    fields,
                    input_fields: list("inputFields").iter().map(input_value_json).collect(),
                    enum_values: list("enumValues")
                        .iter()
                        .map(|e| EnumValue {
                            name: text_of(&e["name"]),
                            description: text_of(&e["description"]),
                            deprecated: e["isDeprecated"].as_bool().unwrap_or(false),
                        })
                        .collect(),
                    possible_types: names("possibleTypes"),
                    interfaces: names("interfaces"),
                    one_of: t["isOneOf"].as_bool().unwrap_or(false),
                },
            );
        }
        out.directives = list_of(&schema["directives"])
            .iter()
            .map(|d| Directive {
                name: text_of(&d["name"]),
                description: text_of(&d["description"]),
                locations: list_of(&d["locations"])
                    .iter()
                    .filter_map(|l| l.as_str().map(str::to_string))
                    .collect(),
                args: list_of(&d["args"]).iter().map(input_value_json).collect(),
                repeatable: d["isRepeatable"].as_bool().unwrap_or(false),
            })
            .collect();
        out.complete_builtins();
        Ok(out)
    }

    /// What every schema has: the built-in scalars and directives, and
    /// the possible types of interfaces and unions.
    fn complete_builtins(&mut self) {
        for name in BUILTIN_SCALARS {
            self.types.entry(name.to_string()).or_insert(Type {
                kind: "SCALAR".into(),
                ..Type::default()
            });
        }
        let boolean = |name: &str| InputValue {
            name: name.into(),
            type_text: "Boolean!".into(),
            type_name: "Boolean".into(),
            ..InputValue::default()
        };
        let builtins = [
            Directive {
                name: "include".into(),
                description: "Directs the executor to include this field or fragment only when the `if` argument is true.".into(),
                locations: vec!["FIELD".into(), "FRAGMENT_SPREAD".into(), "INLINE_FRAGMENT".into()],
                args: vec![InputValue {
                    description: "Included when true.".into(),
                    ..boolean("if")
                }],
                repeatable: false,
            },
            Directive {
                name: "skip".into(),
                description: "Directs the executor to skip this field or fragment when the `if` argument is true.".into(),
                locations: vec!["FIELD".into(), "FRAGMENT_SPREAD".into(), "INLINE_FRAGMENT".into()],
                args: vec![InputValue {
                    description: "Skipped when true.".into(),
                    ..boolean("if")
                }],
                repeatable: false,
            },
            Directive {
                name: "deprecated".into(),
                description: "Marks an element of a GraphQL schema as no longer supported.".into(),
                locations: ["FIELD_DEFINITION", "ARGUMENT_DEFINITION", "INPUT_FIELD_DEFINITION", "ENUM_VALUE"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                args: vec![InputValue {
                    name: "reason".into(),
                    type_text: "String".into(),
                    type_name: "String".into(),
                    default: Some("\"No longer supported\"".into()),
                    ..InputValue::default()
                }],
                repeatable: false,
            },
            Directive {
                name: "specifiedBy".into(),
                description: "Exposes a URL that specifies the behavior of this scalar.".into(),
                locations: vec!["SCALAR".into()],
                args: vec![InputValue {
                    name: "url".into(),
                    type_text: "String!".into(),
                    type_name: "String".into(),
                    ..InputValue::default()
                }],
                repeatable: false,
            },
            Directive {
                name: "oneOf".into(),
                description: "Indicates exactly one field must be supplied and this field must not be `null`.".into(),
                locations: vec!["INPUT_OBJECT".into()],
                args: Vec::new(),
                repeatable: false,
            },
        ];
        for d in builtins {
            if !self.directives.iter().any(|x| x.name == d.name) {
                self.directives.push(d);
            }
        }
        // Interfaces' implementations, when the source did not list them.
        let implementations: Vec<(String, String)> = self
            .types
            .iter()
            .flat_map(|(name, t)| t.interfaces.iter().map(move |i| (i.clone(), name.clone())))
            .collect();
        for (interface, object) in implementations {
            if let Some(t) = self.types.get_mut(&interface) {
                if !t.possible_types.contains(&object) {
                    t.possible_types.push(object);
                }
            }
        }
        for t in self.types.values_mut() {
            t.possible_types.sort();
        }
        if self.query.is_none() && self.types.contains_key("Query") {
            self.query = Some("Query".into());
        }
        if self.mutation.is_none() && self.types.contains_key("Mutation") {
            self.mutation = Some("Mutation".into());
        }
        if self.subscription.is_none() && self.types.contains_key("Subscription") {
            self.subscription = Some("Subscription".into());
        }
    }

    /// The type named `name`.
    pub fn get(&self, name: &str) -> Option<&Type> {
        self.types.get(name)
    }

    /// The field `name` of the type `parent` (`__typename` included).
    pub fn field(&self, parent: &str, name: &str) -> Option<Field> {
        if name == "__typename" {
            return Some(Field {
                name: name.into(),
                type_text: "String!".into(),
                type_name: "String".into(),
                description: "The name of the object's type.".into(),
                ..Field::default()
            });
        }
        if Some(parent) == self.query.as_deref() {
            match name {
                "__schema" => {
                    return Some(Field {
                        name: name.into(),
                        type_text: "__Schema!".into(),
                        type_name: "__Schema".into(),
                        ..Field::default()
                    })
                }
                "__type" => {
                    return Some(Field {
                        name: name.into(),
                        type_text: "__Type".into(),
                        type_name: "__Type".into(),
                        arguments: vec![InputValue {
                            name: "name".into(),
                            type_text: "String!".into(),
                            type_name: "String".into(),
                            ..InputValue::default()
                        }],
                        args: vec!["name: String!".into()],
                        ..Field::default()
                    })
                }
                _ => {}
            }
        }
        self.types
            .get(parent)?
            .fields
            .iter()
            .find(|f| f.name == name)
            .cloned()
    }

    pub fn directive(&self, name: &str) -> Option<&Directive> {
        self.directives.iter().find(|d| d.name == name)
    }

    /// The root type of an operation kind.
    pub fn root(&self, kind: &str) -> Option<&str> {
        match kind {
            "mutation" => self.mutation.as_deref(),
            "subscription" => self.subscription.as_deref(),
            _ => self.query.as_deref(),
        }
    }

    /// Whether the composite types `a` and `b` can be the same object.
    fn overlap(&self, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        let objects = |t: &str| -> BTreeSet<String> {
            match self.types.get(t) {
                Some(ty) if ty.kind == "OBJECT" => [t.to_string()].into(),
                Some(ty) => ty.possible_types.iter().cloned().collect(),
                None => BTreeSet::new(),
            }
        };
        !objects(a).is_disjoint(&objects(b))
    }
}

fn list_of(v: &Json) -> Vec<Json> {
    v.as_array().cloned().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Tokens

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// `! $ & ( ) : = @ [ ] { | }`
    Punct(char),
    Spread,
    Name(String),
    Int(String),
    Float(String),
    /// A string's value (escapes undone), block strings too.
    Str(String),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
struct Token {
    tok: Tok,
    start: usize,
    end: usize,
}

impl Token {
    /// As graphql-js names a token in its messages.
    fn describe(&self) -> String {
        match &self.tok {
            Tok::Punct(c) => format!("\"{c}\""),
            Tok::Spread => "\"...\"".into(),
            Tok::Name(n) => format!("Name \"{n}\""),
            Tok::Int(n) => format!("Int \"{n}\""),
            Tok::Float(n) => format!("Float \"{n}\""),
            Tok::Str(s) => format!("String \"{s}\""),
            Tok::Eof => "<EOF>".into(),
        }
    }
}

/// A problem in a query, at a byte range of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

fn diag(start: usize, end: usize, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        start,
        end: end.max(start),
        message: message.into(),
    }
}

/// The tokens of `text` (comments and commas left out), ending with
/// `Eof`; the first lexical error, if any, stops it.
fn lex(text: &str) -> (Vec<Token>, Option<Diagnostic>) {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b' ' | b'\t' | b'\n' | b'\r' | b',' => i += 1,
            0xEF if text[i..].starts_with('\u{feff}') => i += 3,
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'.' if text[i..].starts_with("...") => {
                out.push(Token {
                    tok: Tok::Spread,
                    start: i,
                    end: i + 3,
                });
                i += 3;
            }
            b'!' | b'$' | b'&' | b'(' | b')' | b':' | b'=' | b'@' | b'[' | b']' | b'{' | b'|'
            | b'}' => {
                out.push(Token {
                    tok: Tok::Punct(c as char),
                    start: i,
                    end: i + 1,
                });
                i += 1;
            }
            b'"' => {
                let start = i;
                if text[i..].starts_with("\"\"\"") {
                    i += 3;
                    let mut value = String::new();
                    let mut closed = false;
                    while i < bytes.len() {
                        if text[i..].starts_with("\\\"\"\"") {
                            value.push_str("\"\"\"");
                            i += 4;
                        } else if text[i..].starts_with("\"\"\"") {
                            i += 3;
                            closed = true;
                            break;
                        } else {
                            let ch = text[i..].chars().next().unwrap_or(' ');
                            value.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                    if !closed {
                        return (
                            out,
                            Some(diag(start, i, "Syntax Error: Unterminated string.")),
                        );
                    }
                    out.push(Token {
                        tok: Tok::Str(block_string(&value)),
                        start,
                        end: i,
                    });
                    continue;
                }
                i += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    match bytes[i] {
                        b'"' => {
                            i += 1;
                            closed = true;
                            break;
                        }
                        b'\n' | b'\r' => break,
                        b'\\' if i + 1 < bytes.len() => {
                            let esc = bytes[i + 1];
                            i += 2;
                            match esc {
                                b'n' => value.push('\n'),
                                b't' => value.push('\t'),
                                b'r' => value.push('\r'),
                                b'b' => value.push('\u{8}'),
                                b'f' => value.push('\u{c}'),
                                b'u' => {
                                    let hex = text.get(i..i + 4).unwrap_or("");
                                    if let Some(ch) =
                                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                                    {
                                        value.push(ch);
                                        i += 4;
                                    }
                                }
                                other => value.push(other as char),
                            }
                        }
                        _ => {
                            let ch = text[i..].chars().next().unwrap_or(' ');
                            value.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                }
                if !closed {
                    return (
                        out,
                        Some(diag(start, i, "Syntax Error: Unterminated string.")),
                    );
                }
                out.push(Token {
                    tok: Tok::Str(value),
                    start,
                    end: i,
                });
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                let mut float = false;
                while i < bytes.len() {
                    match bytes[i] {
                        b'0'..=b'9' => i += 1,
                        b'.' | b'e' | b'E' => {
                            float = true;
                            i += 1;
                        }
                        b'+' | b'-' if float => i += 1,
                        _ => break,
                    }
                }
                let n = text[start..i].to_string();
                out.push(Token {
                    tok: if float { Tok::Float(n) } else { Tok::Int(n) },
                    start,
                    end: i,
                });
            }
            c if c == b'_' || c.is_ascii_alphabetic() => {
                let start = i;
                while i < bytes.len() && (bytes[i] == b'_' || bytes[i].is_ascii_alphanumeric()) {
                    i += 1;
                }
                out.push(Token {
                    tok: Tok::Name(text[start..i].to_string()),
                    start,
                    end: i,
                });
            }
            _ => {
                let ch = text[i..].chars().next().unwrap_or(' ');
                return (
                    out,
                    Some(diag(
                        i,
                        i + ch.len_utf8(),
                        format!("Syntax Error: Unexpected character: \"{ch}\"."),
                    )),
                );
            }
        }
    }
    out.push(Token {
        tok: Tok::Eof,
        start: text.len(),
        end: text.len(),
    });
    (out, None)
}

/// A block string's value: the common indentation and the blank first
/// and last lines removed.
fn block_string(raw: &str) -> String {
    let lines: Vec<&str> = raw.split('\n').collect();
    let indent = lines
        .iter()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let mut out: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if i == 0 {
                l.to_string()
            } else {
                l.get(indent..).unwrap_or("").to_string()
            }
        })
        .collect();
    while out.first().is_some_and(|l| l.trim().is_empty()) {
        out.remove(0);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// Queries: their syntax tree

/// A type as written in a variable definition.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeRef {
    Named(String),
    List(Box<TypeRef>),
    NonNull(Box<TypeRef>),
}

impl TypeRef {
    pub fn parse(text: &str) -> Option<TypeRef> {
        let text = text.trim();
        if let Some(inner) = text.strip_suffix('!') {
            return Some(TypeRef::NonNull(Box::new(TypeRef::parse(inner)?)));
        }
        if let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            return Some(TypeRef::List(Box::new(TypeRef::parse(inner)?)));
        }
        (!text.is_empty()).then(|| TypeRef::Named(text.to_string()))
    }

    pub fn name(&self) -> &str {
        match self {
            TypeRef::Named(n) => n,
            TypeRef::List(t) | TypeRef::NonNull(t) => t.name(),
        }
    }

    fn non_null(&self) -> bool {
        matches!(self, TypeRef::NonNull(_))
    }

    fn nullable(&self) -> &TypeRef {
        match self {
            TypeRef::NonNull(t) => t,
            t => t,
        }
    }
}

impl std::fmt::Display for TypeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeRef::Named(n) => write!(f, "{n}"),
            TypeRef::List(t) => write!(f, "[{t}]"),
            TypeRef::NonNull(t) => write!(f, "{t}!"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ValueKind {
    Variable(String),
    Int(String),
    Float(String),
    /// The value, and whether it was a block string.
    Str(String, bool),
    Bool(bool),
    Null,
    Enum(String),
    List(Vec<Val>),
    Object(Vec<ObjField>),
}

#[derive(Debug, Clone, PartialEq)]
struct ObjField {
    name: String,
    start: usize,
    end: usize,
    value: Val,
}

#[derive(Debug, Clone, PartialEq)]
struct Val {
    kind: ValueKind,
    start: usize,
    end: usize,
}

/// graphql-js's `printString`.
fn print_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// graphql-js's `printBlockString`.
fn print_block_string(value: &str) -> String {
    let escaped = value.replace("\"\"\"", "\\\"\"\"");
    let lines: Vec<&str> = escaped.split(['\n', '\r']).collect();
    let single = lines.len() == 1;
    let force_leading = lines.len() > 1
        && lines[1..]
            .iter()
            .all(|l| l.is_empty() || l.starts_with([' ', '\t']));
    let trailing_triple = escaped.ends_with("\\\"\"\"");
    let trailing_quote = value.ends_with('"') && !trailing_triple;
    let trailing_slash = value.ends_with('\\');
    let force_trailing = trailing_quote || trailing_slash;
    let multiple =
        !single || value.len() > 70 || force_trailing || force_leading || trailing_triple;
    let skip_leading = single && value.starts_with([' ', '\t']);
    let mut out = String::new();
    if (multiple && !skip_leading) || force_leading {
        out.push('\n');
    }
    out.push_str(&escaped);
    if multiple || force_trailing {
        out.push('\n');
    }
    format!("\"\"\"{out}\"\"\"")
}

impl Val {
    /// graphql-js's `print` of the value.
    fn print(&self) -> String {
        match &self.kind {
            ValueKind::Variable(n) => format!("${n}"),
            ValueKind::Int(n) | ValueKind::Float(n) | ValueKind::Enum(n) => n.clone(),
            ValueKind::Str(s, false) => print_string(s),
            ValueKind::Str(s, true) => print_block_string(s),
            ValueKind::Bool(b) => b.to_string(),
            ValueKind::Null => "null".into(),
            ValueKind::List(items) => format!(
                "[{}]",
                items.iter().map(Val::print).collect::<Vec<_>>().join(", ")
            ),
            ValueKind::Object(fields) => format!(
                "{{{}}}",
                fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, f.value.print()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Arg {
    name: String,
    start: usize,
    end: usize,
    value: Val,
}

#[derive(Debug, Clone, PartialEq)]
struct DirectiveUse {
    name: String,
    start: usize,
    end: usize,
    args: Vec<Arg>,
}

#[derive(Debug, Clone, PartialEq)]
struct SelSet {
    /// Its `{`.
    start: usize,
    items: Vec<Selection>,
}

#[derive(Debug, Clone, PartialEq)]
struct FieldSel {
    alias: Option<String>,
    name: String,
    /// The node: its alias, or its name.
    start: usize,
    name_start: usize,
    name_end: usize,
    args: Vec<Arg>,
    directives: Vec<DirectiveUse>,
    selection: Option<SelSet>,
}

impl FieldSel {
    fn response_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Selection {
    Field(FieldSel),
    Spread {
        name: String,
        /// The `...`.
        start: usize,
        name_end: usize,
        directives: Vec<DirectiveUse>,
    },
    Inline {
        start: usize,
        on: Option<(String, usize, usize)>,
        directives: Vec<DirectiveUse>,
        selection: SelSet,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct VarDef {
    name: String,
    /// The `$`.
    start: usize,
    end: usize,
    ty: TypeRef,
    ty_start: usize,
    ty_end: usize,
    /// The named type inside the type.
    named_start: usize,
    named_end: usize,
    default: Option<Val>,
    directives: Vec<DirectiveUse>,
}

#[derive(Debug, Clone, PartialEq)]
struct Operation {
    kind: String,
    name: Option<(String, usize, usize)>,
    /// Its keyword, or the `{` of the shorthand.
    start: usize,
    vars: Vec<VarDef>,
    directives: Vec<DirectiveUse>,
    selection: SelSet,
}

#[derive(Debug, Clone, PartialEq)]
struct Fragment {
    name: String,
    /// The `fragment` keyword.
    start: usize,
    name_start: usize,
    name_end: usize,
    on: (String, usize, usize),
    directives: Vec<DirectiveUse>,
    selection: SelSet,
}

#[derive(Debug, Clone, PartialEq)]
enum Definition {
    Operation(usize),
    Fragment(usize),
    /// A type system definition: its name as graphql-js says it
    /// (`"User"`, `schema`), and where it starts.
    Other(String, usize),
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Document {
    operations: Vec<Operation>,
    fragments: Vec<Fragment>,
    definitions: Vec<Definition>,
}

/// A parser in graphql-js's terms: the first syntax error ends it.
struct Parser {
    toks: Vec<Token>,
    i: usize,
    /// Where the block strings start.
    blocks: Vec<usize>,
}

type Parsed<T> = Result<T, Diagnostic>;

const SDL_KEYWORDS: [&str; 9] = [
    "schema",
    "scalar",
    "type",
    "interface",
    "union",
    "enum",
    "input",
    "directive",
    "extend",
];

impl Parser {
    fn peek(&self) -> &Token {
        &self.toks[self.i.min(self.toks.len() - 1)]
    }

    fn peek_at(&self, k: usize) -> &Token {
        &self.toks[(self.i + k).min(self.toks.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.i < self.toks.len() - 1 {
            self.i += 1;
        }
        t
    }

    fn unexpected(&self) -> Diagnostic {
        let t = self.peek();
        diag(
            t.start,
            t.end,
            format!("Syntax Error: Unexpected {}.", t.describe()),
        )
    }

    fn is(&self, c: char) -> bool {
        self.peek().tok == Tok::Punct(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.is(c) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: char) -> Parsed<Token> {
        if self.is(c) {
            Ok(self.bump())
        } else {
            let t = self.peek();
            Err(diag(
                t.start,
                t.end,
                format!("Syntax Error: Expected \"{c}\", found {}.", t.describe()),
            ))
        }
    }

    fn name(&mut self) -> Parsed<(String, usize, usize)> {
        match self.peek().clone() {
            Token {
                tok: Tok::Name(n),
                start,
                end,
            } => {
                self.bump();
                Ok((n, start, end))
            }
            t => Err(diag(
                t.start,
                t.end,
                format!("Syntax Error: Expected Name, found {}.", t.describe()),
            )),
        }
    }

    fn keyword(&self, word: &str) -> bool {
        matches!(&self.peek().tok, Tok::Name(n) if n == word)
    }

    fn expect_keyword(&mut self, word: &str) -> Parsed<()> {
        if self.keyword(word) {
            self.bump();
            Ok(())
        } else {
            let t = self.peek();
            Err(diag(
                t.start,
                t.end,
                format!("Syntax Error: Expected \"{word}\", found {}.", t.describe()),
            ))
        }
    }

    fn document(&mut self) -> Parsed<Document> {
        let mut doc = Document::default();
        if self.peek().tok == Tok::Eof {
            let t = self.peek();
            return Err(diag(t.start, t.end, "Syntax Error: Unexpected <EOF>."));
        }
        while self.peek().tok != Tok::Eof {
            // A description: only before a type system definition.
            let described = matches!(self.peek().tok, Tok::Str(_));
            let keyword = if described {
                self.peek_at(1)
            } else {
                self.peek()
            };
            let sdl = matches!(&keyword.tok, Tok::Name(n) if SDL_KEYWORDS.contains(&n.as_str()));
            if sdl {
                let start = self.peek().start;
                let mut scratch = Schema::default();
                let name = self.sdl_definition(&mut scratch)?;
                doc.definitions.push(Definition::Other(name, start));
                continue;
            }
            if described {
                let t = self.peek();
                return Err(diag(
                    t.start,
                    t.end,
                    "Syntax Error: Unexpected description, descriptions are supported only on type definitions.",
                ));
            }
            if self.is('{') {
                let start = self.peek().start;
                let selection = self.selection_set()?;
                doc.definitions
                    .push(Definition::Operation(doc.operations.len()));
                doc.operations.push(Operation {
                    kind: "query".into(),
                    name: None,
                    start,
                    vars: Vec::new(),
                    directives: Vec::new(),
                    selection,
                });
            } else if self.keyword("query")
                || self.keyword("mutation")
                || self.keyword("subscription")
            {
                let (kind, start, _) = self.name()?;
                let name = match self.peek().tok {
                    Tok::Name(_) => Some(self.name()?),
                    _ => None,
                };
                let vars = self.var_defs()?;
                let directives = self.directives(false)?;
                let selection = self.selection_set()?;
                doc.definitions
                    .push(Definition::Operation(doc.operations.len()));
                doc.operations.push(Operation {
                    kind,
                    name,
                    start,
                    vars,
                    directives,
                    selection,
                });
            } else if self.keyword("fragment") {
                let start = self.bump().start;
                let (name, name_start, name_end) = self.name()?;
                if name == "on" {
                    return Err(diag(
                        name_start,
                        name_end,
                        "Syntax Error: Unexpected Name \"on\".",
                    ));
                }
                self.expect_keyword("on")?;
                let on = self.name()?;
                let directives = self.directives(false)?;
                let selection = self.selection_set()?;
                doc.definitions
                    .push(Definition::Fragment(doc.fragments.len()));
                doc.fragments.push(Fragment {
                    name,
                    start,
                    name_start,
                    name_end,
                    on,
                    directives,
                    selection,
                });
            } else {
                return Err(self.unexpected());
            }
        }
        Ok(doc)
    }

    fn var_defs(&mut self) -> Parsed<Vec<VarDef>> {
        let mut vars = Vec::new();
        if !self.eat('(') {
            return Ok(vars);
        }
        loop {
            let dollar = self.expect('$')?;
            let (name, _, end) = self.name()?;
            self.expect(':')?;
            let ty_start = self.peek().start;
            let (ty, named_start, named_end) = self.type_ref_at()?;
            let ty_end = self.toks[self.i.saturating_sub(1)].end;
            let default = if self.eat('=') {
                Some(self.value(true)?)
            } else {
                None
            };
            let directives = self.directives(true)?;
            vars.push(VarDef {
                name,
                start: dollar.start,
                end,
                ty,
                ty_start,
                ty_end,
                named_start,
                named_end,
                default,
                directives,
            });
            if self.eat(')') {
                break;
            }
        }
        Ok(vars)
    }

    fn type_ref(&mut self) -> Parsed<TypeRef> {
        Ok(self.type_ref_at()?.0)
    }

    /// A type and where its named type is.
    fn type_ref_at(&mut self) -> Parsed<(TypeRef, usize, usize)> {
        let (ty, s, e) = if self.eat('[') {
            let (inner, s, e) = self.type_ref_at()?;
            self.expect(']')?;
            (TypeRef::List(Box::new(inner)), s, e)
        } else {
            let (name, s, e) = self.name()?;
            (TypeRef::Named(name), s, e)
        };
        Ok(if self.eat('!') {
            (TypeRef::NonNull(Box::new(ty)), s, e)
        } else {
            (ty, s, e)
        })
    }

    fn directives(&mut self, constant: bool) -> Parsed<Vec<DirectiveUse>> {
        let mut out = Vec::new();
        while self.is('@') {
            let at = self.bump();
            let (name, _, end) = self.name()?;
            let args = self.arguments(constant)?;
            out.push(DirectiveUse {
                name,
                start: at.start,
                end,
                args,
            });
        }
        Ok(out)
    }

    fn arguments(&mut self, constant: bool) -> Parsed<Vec<Arg>> {
        let mut args = Vec::new();
        if !self.eat('(') {
            return Ok(args);
        }
        loop {
            let (name, start, end) = self.name()?;
            self.expect(':')?;
            let value = self.value(constant)?;
            args.push(Arg {
                name,
                start,
                end,
                value,
            });
            if self.eat(')') {
                break;
            }
        }
        Ok(args)
    }

    fn value(&mut self, constant: bool) -> Parsed<Val> {
        let t = self.peek().clone();
        let kind = match &t.tok {
            Tok::Punct('$') if !constant => {
                self.bump();
                let (name, _, end) = self.name()?;
                return Ok(Val {
                    kind: ValueKind::Variable(name),
                    start: t.start,
                    end,
                });
            }
            Tok::Punct('[') => {
                self.bump();
                let mut items = Vec::new();
                while !self.is(']') {
                    if self.peek().tok == Tok::Eof {
                        self.expect(']')?;
                    }
                    items.push(self.value(constant)?);
                }
                let close = self.bump();
                return Ok(Val {
                    kind: ValueKind::List(items),
                    start: t.start,
                    end: close.end,
                });
            }
            Tok::Punct('{') => {
                self.bump();
                let mut fields = Vec::new();
                while !self.is('}') {
                    let (name, start, end) = self.name()?;
                    self.expect(':')?;
                    let value = self.value(constant)?;
                    fields.push(ObjField {
                        name,
                        start,
                        end,
                        value,
                    });
                }
                let close = self.bump();
                return Ok(Val {
                    kind: ValueKind::Object(fields),
                    start: t.start,
                    end: close.end,
                });
            }
            Tok::Int(n) => ValueKind::Int(n.clone()),
            Tok::Float(n) => ValueKind::Float(n.clone()),
            Tok::Str(s) => ValueKind::Str(s.clone(), self.is_block_string(&t)),
            Tok::Name(n) if n == "true" || n == "false" => ValueKind::Bool(n == "true"),
            Tok::Name(n) if n == "null" => ValueKind::Null,
            Tok::Name(n) => ValueKind::Enum(n.clone()),
            _ => return Err(self.unexpected()),
        };
        self.bump();
        Ok(Val {
            kind,
            start: t.start,
            end: t.end,
        })
    }

    /// Strings record whether they were block strings by their length:
    /// a block string token spans its `"""`.
    fn is_block_string(&self, t: &Token) -> bool {
        self.blocks.contains(&t.start)
    }

    fn selection_set(&mut self) -> Parsed<SelSet> {
        let open = self.expect('{')?;
        let mut items = Vec::new();
        loop {
            items.push(self.selection()?);
            if self.eat('}') {
                break;
            }
        }
        Ok(SelSet {
            start: open.start,
            items,
        })
    }

    fn selection(&mut self) -> Parsed<Selection> {
        if self.peek().tok == Tok::Spread {
            let start = self.bump().start;
            if self.keyword("on") {
                self.bump();
                let on = self.name()?;
                let directives = self.directives(false)?;
                let selection = self.selection_set()?;
                return Ok(Selection::Inline {
                    start,
                    on: Some(on),
                    directives,
                    selection,
                });
            }
            if let Tok::Name(_) = self.peek().tok {
                let (name, _, name_end) = self.name()?;
                let directives = self.directives(false)?;
                return Ok(Selection::Spread {
                    name,
                    start,
                    name_end,
                    directives,
                });
            }
            let directives = self.directives(false)?;
            let selection = self.selection_set()?;
            return Ok(Selection::Inline {
                start,
                on: None,
                directives,
                selection,
            });
        }
        let (first, start, first_end) = self.name()?;
        let (alias, name, name_start, name_end) = if self.eat(':') {
            let (name, s, e) = self.name()?;
            (Some(first), name, s, e)
        } else {
            (None, first, start, first_end)
        };
        let args = self.arguments(false)?;
        let directives = self.directives(false)?;
        let selection = if self.is('{') {
            Some(self.selection_set()?)
        } else {
            None
        };
        Ok(Selection::Field(FieldSel {
            alias,
            name,
            start,
            name_start,
            name_end,
            args,
            directives,
            selection,
        }))
    }
}

fn parse(query: &str) -> Parsed<Document> {
    let (toks, error) = lex(query);
    if let Some(e) = error {
        return Err(e);
    }
    let blocks = toks
        .iter()
        .filter(|t| matches!(t.tok, Tok::Str(_)) && query[t.start..].starts_with("\"\"\""))
        .map(|t| t.start)
        .collect();
    Parser { toks, i: 0, blocks }.document()
}

// ---------------------------------------------------------------------------
// SDL

impl Parser {
    fn description(&mut self) -> String {
        match self.peek().tok.clone() {
            Tok::Str(s) => {
                self.bump();
                s
            }
            _ => String::new(),
        }
    }

    /// The names of the directives on a definition.
    fn sdl_directives(&mut self) -> Parsed<Vec<String>> {
        Ok(self.directives(true)?.into_iter().map(|d| d.name).collect())
    }

    fn input_values(&mut self, close: char) -> Parsed<Vec<InputValue>> {
        let mut out = Vec::new();
        loop {
            if self.eat(close) {
                break;
            }
            let description = self.description();
            let (name, _, _) = self.name()?;
            self.expect(':')?;
            let ty = self.type_ref()?;
            let default = if self.eat('=') {
                Some(self.value(true)?.print())
            } else {
                None
            };
            self.sdl_directives()?;
            out.push(InputValue {
                name,
                type_name: ty.name().to_string(),
                type_text: ty.to_string(),
                default,
                description,
            });
        }
        Ok(out)
    }

    fn sdl_fields(&mut self) -> Parsed<Vec<Field>> {
        let mut out = Vec::new();
        if !self.eat('{') {
            return Ok(out);
        }
        loop {
            if self.eat('}') {
                break;
            }
            let description = self.description();
            let (name, _, _) = self.name()?;
            let arguments = if self.eat('(') {
                self.input_values(')')?
            } else {
                Vec::new()
            };
            self.expect(':')?;
            let ty = self.type_ref()?;
            let deprecated = self.sdl_directives()?.iter().any(|d| d == "deprecated");
            out.push(Field {
                name,
                type_name: ty.name().to_string(),
                type_text: ty.to_string(),
                args: arguments
                    .iter()
                    .map(|a| format!("{}: {}", a.name, a.type_text))
                    .collect(),
                arguments,
                description,
                deprecated,
            });
        }
        Ok(out)
    }

    fn implements(&mut self) -> Parsed<Vec<String>> {
        let mut out = Vec::new();
        if !self.keyword("implements") {
            return Ok(out);
        }
        self.bump();
        self.eat('&');
        loop {
            out.push(self.name()?.0);
            if !self.eat('&') {
                break;
            }
        }
        Ok(out)
    }

    /// A schema in SDL.
    fn sdl(&mut self) -> Parsed<Schema> {
        let mut schema = Schema::default();
        while self.peek().tok != Tok::Eof {
            self.sdl_definition(&mut schema)?;
        }
        Ok(schema)
    }

    /// One type system definition into `schema`; its name as graphql-js
    /// names it in "is not executable" (`"User"`, `schema`).
    fn sdl_definition(&mut self, schema: &mut Schema) -> Parsed<String> {
        let description = self.description();
        let extend = if self.keyword("extend") {
            self.bump();
            true
        } else {
            false
        };
        let (word, start, end) = self.name()?;
        let named = |name: &str| format!("\"{name}\"");
        Ok(match word.as_str() {
            "schema" => {
                self.sdl_directives()?;
                if self.eat('{') {
                    while !self.eat('}') {
                        let (kind, _, _) = self.name()?;
                        self.expect(':')?;
                        let (ty, _, _) = self.name()?;
                        match kind.as_str() {
                            "query" => schema.query = Some(ty),
                            "mutation" => schema.mutation = Some(ty),
                            "subscription" => schema.subscription = Some(ty),
                            _ => {}
                        }
                    }
                }
                "schema".to_string()
            }
            "scalar" => {
                let (name, _, _) = self.name()?;
                self.sdl_directives()?;
                let t = schema.types.entry(name.clone()).or_default();
                t.kind = "SCALAR".into();
                if !extend {
                    t.description = description;
                }
                named(&name)
            }
            "type" | "interface" => {
                let (name, _, _) = self.name()?;
                let interfaces = self.implements()?;
                self.sdl_directives()?;
                let fields = self.sdl_fields()?;
                let t = schema.types.entry(name.clone()).or_default();
                t.kind = if word == "type" {
                    "OBJECT"
                } else {
                    "INTERFACE"
                }
                .into();
                if !extend {
                    t.description = description;
                }
                t.interfaces.extend(interfaces);
                t.fields.extend(fields);
                named(&name)
            }
            "union" => {
                let (name, _, _) = self.name()?;
                self.sdl_directives()?;
                let mut members = Vec::new();
                if self.eat('=') {
                    self.eat('|');
                    loop {
                        members.push(self.name()?.0);
                        if !self.eat('|') {
                            break;
                        }
                    }
                }
                let t = schema.types.entry(name.clone()).or_default();
                t.kind = "UNION".into();
                if !extend {
                    t.description = description;
                }
                t.possible_types.extend(members);
                named(&name)
            }
            "enum" => {
                let (name, _, _) = self.name()?;
                self.sdl_directives()?;
                let mut values = Vec::new();
                if self.eat('{') {
                    while !self.eat('}') {
                        let description = self.description();
                        let (value, _, _) = self.name()?;
                        let deprecated = self.sdl_directives()?.iter().any(|d| d == "deprecated");
                        values.push(EnumValue {
                            name: value,
                            description,
                            deprecated,
                        });
                    }
                }
                let t = schema.types.entry(name.clone()).or_default();
                t.kind = "ENUM".into();
                if !extend {
                    t.description = description;
                }
                t.enum_values.extend(values);
                named(&name)
            }
            "input" => {
                let (name, _, _) = self.name()?;
                let one_of = self.sdl_directives()?.iter().any(|d| d == "oneOf");
                let fields = if self.eat('{') {
                    self.input_values('}')?
                } else {
                    Vec::new()
                };
                let t = schema.types.entry(name.clone()).or_default();
                t.kind = "INPUT_OBJECT".into();
                t.one_of |= one_of;
                if !extend {
                    t.description = description;
                }
                t.input_fields.extend(fields);
                named(&name)
            }
            "directive" => {
                self.expect('@')?;
                let (name, _, _) = self.name()?;
                let args = if self.eat('(') {
                    self.input_values(')')?
                } else {
                    Vec::new()
                };
                let repeatable = self.keyword("repeatable");
                if repeatable {
                    self.bump();
                }
                self.expect_keyword("on")?;
                self.eat('|');
                let mut locations = Vec::new();
                loop {
                    locations.push(self.name()?.0);
                    if !self.eat('|') {
                        break;
                    }
                }
                schema.directives.retain(|d| d.name != name);
                schema.directives.push(Directive {
                    name: name.clone(),
                    description,
                    locations,
                    args,
                    repeatable,
                });
                named(&name)
            }
            _ => {
                return Err(diag(
                    start,
                    end,
                    format!("Syntax Error: Unexpected Name \"{word}\"."),
                ))
            }
        })
    }
}

impl Schema {
    /// A schema written in SDL (a `.graphql` file).
    pub fn from_sdl(text: &str) -> Result<Schema, String> {
        let (toks, error) = lex(text);
        let at = |d: Diagnostic| {
            let line = text[..d.start.min(text.len())].matches('\n').count() + 1;
            format!("{} (line {line})", d.message)
        };
        if let Some(e) = error {
            return Err(at(e));
        }
        let mut schema = Parser {
            toks,
            i: 0,
            blocks: Vec::new(),
        }
        .sdl()
        .map_err(at)?;
        if schema.types.is_empty() {
            return Err("The file has no GraphQL types".into());
        }
        schema.complete_builtins();
        Ok(schema)
    }
}

// ---------------------------------------------------------------------------
// Validation (graphql-js's rules and messages)

/// graphql-js's `suggestionList`: the options near `input` (Damerau-
/// Levenshtein on lower case, a case change one edit), nearest first.
fn suggestion_list(input: &str, options: &[String]) -> Vec<String> {
    let lower: Vec<char> = input.to_lowercase().chars().collect();
    let threshold = input.chars().count() * 2 / 5 + 1;
    let measure = |option: &str| -> Option<usize> {
        if option == input {
            return Some(0);
        }
        let option_lower = option.to_lowercase();
        if option_lower.chars().eq(lower.iter().copied()) {
            return Some(1);
        }
        let mut a: Vec<char> = option_lower.chars().collect();
        let mut b = lower.clone();
        if a.len() < b.len() {
            std::mem::swap(&mut a, &mut b);
        }
        if a.len() - b.len() > threshold {
            return None;
        }
        let mut rows = vec![vec![0usize; b.len() + 1]; 3];
        for (j, cell) in rows[0].iter_mut().enumerate() {
            *cell = j;
        }
        for i in 1..=a.len() {
            rows[i % 3][0] = i;
            let mut smallest = i;
            for j in 1..=b.len() {
                let cost = usize::from(a[i - 1] != b[j - 1]);
                let mut cell = (rows[(i - 1) % 3][j] + 1)
                    .min(rows[i % 3][j - 1] + 1)
                    .min(rows[(i - 1) % 3][j - 1] + cost);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    cell = cell.min(rows[(i - 2) % 3][j - 2] + 1);
                }
                smallest = smallest.min(cell);
                rows[i % 3][j] = cell;
            }
            if smallest > threshold {
                return None;
            }
        }
        let distance = rows[a.len() % 3][b.len()];
        (distance <= threshold).then_some(distance)
    };
    let mut found: Vec<(usize, String)> = options
        .iter()
        .filter_map(|o| measure(o).map(|d| (d, o.clone())))
        .collect();
    found.sort();
    found.into_iter().map(|(_, o)| o).collect()
}

/// graphql-js's `didYouMean`: ` Did you mean "a", "b", or "c"?`.
fn did_you_mean(what: Option<&str>, suggestions: &[String]) -> String {
    let quoted: Vec<String> = suggestions
        .iter()
        .take(5)
        .map(|s| format!("\"{s}\""))
        .collect();
    let lead = match what {
        Some(what) => format!(" Did you mean {what} "),
        None => " Did you mean ".to_string(),
    };
    match quoted.len() {
        0 => String::new(),
        1 => format!("{lead}{}?", quoted[0]),
        2 => format!("{lead}{} or {}?", quoted[0], quoted[1]),
        n => format!(
            "{lead}{}, or {}?",
            quoted[..n - 1].join(", "),
            quoted[n - 1]
        ),
    }
}

impl Schema {
    /// Every type's name (the suggestions for an unknown one).
    fn type_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.types.keys().cloned().collect();
        names.sort();
        names
    }

    /// For a field asked of an interface or a union: the types that have
    /// it (graphql-js's `getSuggestedTypeNames`).
    fn types_with_field(&self, parent: &str, field: &str) -> Vec<String> {
        let Some(t) = self.get(parent) else {
            return Vec::new();
        };
        if !matches!(t.kind.as_str(), "INTERFACE" | "UNION") {
            return Vec::new();
        }
        let has = |name: &str| {
            self.get(name)
                .is_some_and(|t| t.fields.iter().any(|f| f.name == field))
        };
        let mut usage: HashMap<String, usize> = HashMap::new();
        for object in &t.possible_types {
            if !has(object) {
                continue;
            }
            usage.insert(object.clone(), 1);
            for interface in self
                .get(object)
                .map(|o| o.interfaces.clone())
                .unwrap_or_default()
            {
                if has(&interface) {
                    *usage.entry(interface).or_insert(0) += 1;
                }
            }
        }
        let mut names: Vec<(String, usize)> = usage.into_iter().collect();
        names.sort_by(|(a, ca), (b, cb)| {
            cb.cmp(ca)
                .then_with(|| {
                    let interface = |n: &str| self.get(n).is_some_and(|t| t.kind == "INTERFACE");
                    interface(b).cmp(&interface(a))
                })
                .then_with(|| a.cmp(b))
        });
        names.into_iter().map(|(n, _)| n).collect()
    }
}

/// A variable used where a value of `ty` goes (graphql-js's
/// `getVariableUsages`, with what `TypeInfo` knows there).
struct Usage {
    name: String,
    start: usize,
    end: usize,
    ty: Option<TypeRef>,
    /// The argument or input field there has a default.
    default: bool,
    /// The type of the list or input object the variable is in
    /// (`getParentInputType`: wrapped as it is there).
    parent: Option<TypeRef>,
}

fn type_of(input: &InputValue) -> TypeRef {
    TypeRef::parse(&input.type_text).unwrap_or(TypeRef::Named(input.type_name.clone()))
}

/// `var` can be used where `location` goes (`isTypeSubTypeOf`).
fn subtype(var: &TypeRef, location: &TypeRef) -> bool {
    match (var, location) {
        (TypeRef::NonNull(v), TypeRef::NonNull(l)) => subtype(v, l),
        (_, TypeRef::NonNull(_)) => false,
        (TypeRef::NonNull(v), l) => subtype(v, l),
        (TypeRef::List(v), TypeRef::List(l)) => subtype(v, l),
        (_, TypeRef::List(_)) | (TypeRef::List(_), _) => false,
        (TypeRef::Named(a), TypeRef::Named(b)) => a == b,
    }
}

/// A field as `OverlappingFieldsCanBeMerged` collects it.
#[derive(Clone)]
struct FieldDetail<'a> {
    parent: Option<String>,
    node: &'a FieldSel,
    def: Option<Field>,
}

/// The fields of a selection set by response name, and the fragments it
/// spreads.
struct Collected<'a> {
    key: (Option<String>, usize),
    grouped: Vec<(String, Vec<FieldDetail<'a>>)>,
    fragments: Vec<String>,
}

struct Conflict<'a> {
    response: String,
    reason: String,
    fields1: Vec<&'a FieldSel>,
    fields2: Vec<&'a FieldSel>,
}

/// graphql-js's `validate` with its `specifiedRules`: one walk of the
/// document, the rules in their order at each node (entering, then
/// leaving), so the problems come in the order graphql-js reports them.
struct Validator<'a> {
    schema: &'a Schema,
    doc: &'a Document,
    out: Vec<Diagnostic>,
    operation_names: HashMap<String, (usize, usize)>,
    fragment_names: HashMap<String, (usize, usize)>,
    anonymous: usize,
    cycles_visited: BTreeSet<String>,
    spread_path: Vec<(String, usize, usize)>,
    spread_index: HashMap<String, usize>,
    compared_pairs: HashMap<(String, String), bool>,
    collected: HashMap<(Option<String>, usize), std::rc::Rc<Collected<'a>>>,
    compared_fragments: HashMap<((Option<String>, usize), String), bool>,
}

impl<'a> Validator<'a> {
    fn push(&mut self, start: usize, end: usize, message: String) {
        self.out.push(diag(start, end, message));
    }

    fn fragment(&self, name: &str) -> Option<&'a Fragment> {
        let doc = self.doc;
        doc.fragments.iter().find(|f| f.name == name)
    }

    /// The type of a type condition, when the schema has it.
    fn known(&self, name: &str) -> Option<&'a Type> {
        let schema = self.schema;
        schema.get(name)
    }

    /// The type `TypeInfo` gives a value position: known, and an input
    /// type.
    fn input(&self, ty: Option<TypeRef>) -> Option<TypeRef> {
        ty.filter(|t| self.known(t.name()).is_some_and(Type::is_input))
    }

    fn is_leaf(&self, name: &str) -> bool {
        self.known(name)
            .is_some_and(|t| matches!(t.kind.as_str(), "SCALAR" | "ENUM"))
    }

    fn is_object(&self, name: Option<&str>) -> bool {
        name.and_then(|n| self.known(n))
            .is_some_and(|t| t.kind == "OBJECT")
    }

    fn unknown_type(&mut self, name: &str, start: usize, end: usize) {
        let schema = self.schema;
        if schema.get(name).is_none() {
            self.push(
                start,
                end,
                format!(
                    "Unknown type \"{name}\".{}",
                    did_you_mean(None, &suggestion_list(name, &schema.type_names()))
                ),
            );
        }
    }

    fn run(&mut self) {
        let doc = self.doc;
        // Document, entering: ExecutableDefinitions, LoneAnonymousOperation.
        for def in &doc.definitions {
            if let Definition::Other(name, start) = def {
                self.push(
                    *start,
                    *start + 1,
                    format!("The {name} definition is not executable."),
                );
            }
        }
        self.anonymous = doc.operations.len();
        for def in &doc.definitions {
            match def {
                Definition::Operation(i) => self.operation(&doc.operations[*i]),
                Definition::Fragment(i) => self.fragment_definition(&doc.fragments[*i]),
                Definition::Other(..) => {}
            }
        }
        // Leaving: NoUnusedFragments.
        let mut used = BTreeSet::new();
        for op in &doc.operations {
            for f in self.recursive_fragments(&op.selection) {
                used.insert(f.name.clone());
            }
        }
        for f in &doc.fragments {
            if !used.contains(&f.name) {
                self.push(
                    f.start,
                    f.name_end,
                    format!("Fragment \"{}\" is never used.", f.name),
                );
            }
        }
    }

    fn operation(&mut self, op: &'a Operation) {
        let schema = self.schema;
        let location = match op.kind.as_str() {
            "mutation" => "MUTATION",
            "subscription" => "SUBSCRIPTION",
            _ => "QUERY",
        };
        // Entering.
        if let Some((name, s, e)) = &op.name {
            match self.operation_names.get(name) {
                Some(&(fs, fe)) => self.push(
                    fs,
                    fe,
                    format!("There can be only one operation named \"{name}\"."),
                ),
                None => {
                    self.operation_names.insert(name.clone(), (*s, *e));
                }
            }
        }
        if op.name.is_none() && self.anonymous > 1 {
            self.push(
                op.start,
                op.start + 1,
                "This anonymous operation must be the only defined operation.".into(),
            );
        }
        self.single_field_subscription(op);
        let mut seen: Vec<(&str, Vec<&VarDef>)> = Vec::new();
        for v in &op.vars {
            match seen.iter_mut().find(|(n, _)| *n == v.name) {
                Some((_, defs)) => defs.push(v),
                None => seen.push((&v.name, vec![v])),
            }
        }
        for (name, defs) in seen {
            if defs.len() > 1 {
                self.push(
                    defs[0].start + 1,
                    defs[0].start + 1 + name.len(),
                    format!("There can be only one variable named \"${name}\"."),
                );
            }
        }
        self.unique_directives(&op.directives);
        // Its parts.
        for v in &op.vars {
            self.variable_definition(v);
        }
        for d in &op.directives {
            self.directive(d, location);
        }
        let root = schema
            .root(&op.kind)
            .filter(|r| schema.get(r).is_some())
            .map(str::to_string);
        self.selection_set(&op.selection, root.as_deref(), false);
        // Leaving: NoUndefinedVariables, NoUnusedVariables,
        // VariablesInAllowedPosition.
        let usages = self.operation_usages(op);
        let by = match &op.name {
            Some((name, _, _)) => format!(" by operation \"{name}\""),
            None => String::new(),
        };
        for u in &usages {
            if !op.vars.iter().any(|v| v.name == u.name) {
                self.push(
                    u.start,
                    u.end,
                    format!("Variable \"${}\" is not defined{by}.", u.name),
                );
            }
        }
        let in_operation = match &op.name {
            Some((name, _, _)) => format!(" in operation \"{name}\""),
            None => String::new(),
        };
        for v in &op.vars {
            if !usages.iter().any(|u| u.name == v.name) {
                self.push(
                    v.start,
                    v.end,
                    format!("Variable \"${}\" is never used{in_operation}.", v.name),
                );
            }
        }
        for u in &usages {
            // The last definition of the name, as graphql-js keeps it.
            let Some(v) = op.vars.iter().rev().find(|v| v.name == u.name) else {
                continue;
            };
            let Some(location_type) = &u.ty else {
                continue;
            };
            if self.known(v.ty.name()).is_none() {
                continue;
            }
            let var_type = &v.ty;
            let default = v
                .default
                .as_ref()
                .is_some_and(|d| d.kind != ValueKind::Null);
            let allowed = if location_type.non_null() && !var_type.non_null() {
                (default || u.default) && subtype(var_type, location_type.nullable())
            } else {
                subtype(var_type, location_type)
            };
            if !allowed {
                self.push(
                    v.start,
                    v.end,
                    format!(
                        "Variable \"${}\" of type \"{var_type}\" used in position expecting type \"{location_type}\".",
                        u.name
                    ),
                );
            }
            let parent = match &u.parent {
                Some(TypeRef::Named(p)) => Some(p.as_str()),
                _ => None,
            };
            let one_of = parent
                .and_then(|p| self.known(p))
                .is_some_and(|t| t.kind == "INPUT_OBJECT" && t.one_of);
            if one_of && !var_type.non_null() {
                self.push(
                    v.start,
                    v.end,
                    format!(
                        "Variable \"${}\" is of type \"{var_type}\" but must be non-nullable to be used for OneOf Input Object \"{}\".",
                        u.name,
                        parent.unwrap_or_default()
                    ),
                );
            }
        }
    }

    /// `SingleFieldSubscriptionsRule`, with the execution's
    /// `collectFields` (literal `@skip`/`@include` only).
    fn single_field_subscription(&mut self, op: &'a Operation) {
        let schema = self.schema;
        if op.kind != "subscription" {
            return;
        }
        let Some(root) = schema
            .subscription
            .clone()
            .filter(|r| schema.get(r).is_some())
        else {
            return;
        };
        let mut fields: Vec<(String, Vec<&'a FieldSel>)> = Vec::new();
        let mut visited = BTreeSet::new();
        self.execution_fields(&root, &op.selection, &mut fields, &mut visited);
        let name = op.name.as_ref().map(|(n, _, _)| n.as_str());
        let who = match name {
            Some(n) => format!("Subscription \"{n}\""),
            None => "Anonymous Subscription".to_string(),
        };
        if fields.len() > 1 {
            let extra = fields[1].1[0];
            self.push(
                extra.start,
                extra.name_end,
                format!("{who} must select only one top level field."),
            );
        }
        for (_, nodes) in &fields {
            if nodes[0].name.starts_with("__") {
                self.push(
                    nodes[0].start,
                    nodes[0].name_end,
                    format!("{who} must not select an introspection top level field."),
                );
            }
        }
    }

    fn included(directives: &[DirectiveUse]) -> bool {
        let literal = |d: &DirectiveUse| {
            d.args
                .iter()
                .find(|a| a.name == "if")
                .and_then(|a| match a.value.kind {
                    ValueKind::Bool(b) => Some(b),
                    _ => None,
                })
        };
        !directives.iter().any(|d| {
            (d.name == "skip" && literal(d) == Some(true))
                || (d.name == "include" && literal(d) == Some(false))
        })
    }

    fn execution_fields(
        &self,
        ty: &str,
        set: &'a SelSet,
        out: &mut Vec<(String, Vec<&'a FieldSel>)>,
        visited: &mut BTreeSet<String>,
    ) {
        let schema = self.schema;
        let applies = |on: &str| {
            on == ty
                || schema
                    .get(on)
                    .is_some_and(|t| t.possible_types.iter().any(|p| p == ty))
        };
        for sel in &set.items {
            match sel {
                Selection::Field(f) => {
                    if !Self::included(&f.directives) {
                        continue;
                    }
                    let key = f.response_name().to_string();
                    match out.iter_mut().find(|(k, _)| *k == key) {
                        Some((_, list)) => list.push(f),
                        None => out.push((key, vec![f])),
                    }
                }
                Selection::Inline {
                    on,
                    directives,
                    selection,
                    ..
                } => {
                    if Self::included(directives) && on.as_ref().is_none_or(|(n, _, _)| applies(n))
                    {
                        self.execution_fields(ty, selection, out, visited);
                    }
                }
                Selection::Spread {
                    name, directives, ..
                } => {
                    if visited.contains(name) || !Self::included(directives) {
                        continue;
                    }
                    visited.insert(name.clone());
                    if let Some(f) = self.fragment(name).filter(|f| applies(&f.on.0)) {
                        self.execution_fields(ty, &f.selection, out, visited);
                    }
                }
            }
        }
    }

    fn variable_definition(&mut self, v: &'a VarDef) {
        if let Some(t) = self.known(v.ty.name()) {
            if !t.is_input() {
                self.push(
                    v.ty_start,
                    v.ty_end,
                    format!(
                        "Variable \"${}\" cannot be non-input type \"{}\".",
                        v.name, v.ty
                    ),
                );
            }
        }
        self.unique_directives(&v.directives);
        self.unknown_type(v.ty.name(), v.named_start, v.named_end);
        if let Some(default) = &v.default {
            let ty = self.input(Some(v.ty.clone()));
            self.value(default, ty, true);
        }
        for d in &v.directives {
            self.directive(d, "VARIABLE_DEFINITION");
        }
    }

    fn fragment_definition(&mut self, f: &'a Fragment) {
        let (on, s, e) = &f.on;
        if let Some(t) = self.known(on) {
            if !t.is_composite() {
                self.push(
                    *s,
                    *e,
                    format!(
                        "Fragment \"{}\" cannot condition on non composite type \"{on}\".",
                        f.name
                    ),
                );
            }
        }
        match self.fragment_names.get(&f.name) {
            Some(&(fs, fe)) => self.push(
                fs,
                fe,
                format!("There can be only one fragment named \"{}\".", f.name),
            ),
            None => {
                self.fragment_names
                    .insert(f.name.clone(), (f.name_start, f.name_end));
            }
        }
        self.detect_cycles(f);
        self.unique_directives(&f.directives);
        self.unknown_type(on, *s, *e);
        for d in &f.directives {
            self.directive(d, "FRAGMENT_DEFINITION");
        }
        let parent = self
            .known(on)
            .filter(|t| t.is_composite())
            .map(|_| on.clone());
        self.selection_set(&f.selection, parent.as_deref(), false);
    }

    /// `NoFragmentCyclesRule`'s `detectCycleRecursive`.
    fn detect_cycles(&mut self, f: &'a Fragment) {
        if !self.cycles_visited.insert(f.name.clone()) {
            return;
        }
        let spreads = fragment_spreads(&f.selection);
        if spreads.is_empty() {
            return;
        }
        self.spread_index
            .insert(f.name.clone(), self.spread_path.len());
        for (name, start, end) in spreads {
            let cycle = self.spread_index.get(&name).copied();
            self.spread_path.push((name.clone(), start, end));
            match cycle {
                None => {
                    if let Some(next) = self.fragment(&name) {
                        self.detect_cycles(next);
                    }
                }
                Some(at) => {
                    let path = self.spread_path[at..].to_vec();
                    let via: Vec<String> = path[..path.len() - 1]
                        .iter()
                        .map(|(n, _, _)| format!("\"{n}\""))
                        .collect();
                    let tail = if via.is_empty() {
                        ".".to_string()
                    } else {
                        format!(" via {}.", via.join(", "))
                    };
                    self.push(
                        path[0].1,
                        path[0].2,
                        format!("Cannot spread fragment \"{name}\" within itself{tail}"),
                    );
                }
            }
            self.spread_path.pop();
        }
        self.spread_index.remove(&f.name);
    }

    fn selection_set(&mut self, set: &'a SelSet, parent: Option<&str>, in_inline: bool) {
        let single =
            set.items.len() <= 1 && !matches!(set.items.first(), Some(Selection::Inline { .. }));
        if !in_inline && !single {
            for c in self.conflicts_within(parent.map(str::to_string), set) {
                let first = c.fields1[0];
                self.push(
                    first.start,
                    first.name_end,
                    format!(
                        "Fields \"{}\" conflict because {}. Use different aliases on the fields to fetch both if this was intentional.",
                        c.response, c.reason
                    ),
                );
            }
        }
        for sel in &set.items {
            match sel {
                Selection::Field(f) => self.field(f, parent),
                Selection::Spread {
                    name,
                    start,
                    name_end,
                    directives,
                } => self.spread(name, *start, *name_end, directives, parent),
                Selection::Inline {
                    start,
                    on,
                    directives,
                    selection,
                } => self.inline(*start, on.as_ref(), directives, selection, parent),
            }
        }
    }

    fn field(&mut self, f: &'a FieldSel, parent: Option<&str>) {
        let schema = self.schema;
        let def = parent.and_then(|p| schema.field(p, &f.name));
        // ScalarLeafs.
        if let Some(def) = &def {
            let leaf = self.is_leaf(&def.type_name);
            match &f.selection {
                Some(set) if leaf => self.push(
                    set.start,
                    set.start + 1,
                    format!(
                        "Field \"{}\" must not have a selection since type \"{}\" has no subfields.",
                        f.name, def.type_text
                    ),
                ),
                None if !leaf => self.push(
                    f.start,
                    f.name_end,
                    format!(
                        "Field \"{}\" of type \"{}\" must have a selection of subfields. Did you mean \"{} {{ ... }}\"?",
                        f.name, def.type_text, f.name
                    ),
                ),
                _ => {}
            }
        }
        // FieldsOnCorrectType.
        if let (Some(parent), None) = (parent, &def) {
            let types = schema.types_with_field(parent, &f.name);
            let suggestion = if types.is_empty() {
                let fields: Vec<String> = schema
                    .get(parent)
                    .filter(|t| matches!(t.kind.as_str(), "OBJECT" | "INTERFACE"))
                    .map(|t| t.fields.iter().map(|x| x.name.clone()).collect())
                    .unwrap_or_default();
                did_you_mean(None, &suggestion_list(&f.name, &fields))
            } else {
                did_you_mean(Some("to use an inline fragment on"), &types)
            };
            self.push(
                f.start,
                f.name_end,
                format!(
                    "Cannot query field \"{}\" on type \"{parent}\".{suggestion}",
                    f.name
                ),
            );
        }
        self.unique_directives(&f.directives);
        self.unique_arguments(&f.args);
        for a in &f.args {
            let arg_def = def
                .as_ref()
                .and_then(|d| d.arguments.iter().find(|x| x.name == a.name));
            if arg_def.is_none() {
                if let Some(def) = &def {
                    let known: Vec<String> = def.arguments.iter().map(|x| x.name.clone()).collect();
                    self.push(
                        a.start,
                        a.end,
                        format!(
                            "Unknown argument \"{}\" on field \"{}.{}\".{}",
                            a.name,
                            parent.unwrap_or_default(),
                            f.name,
                            did_you_mean(None, &suggestion_list(&a.name, &known))
                        ),
                    );
                }
            }
            let ty = self.input(arg_def.map(type_of));
            self.value(&a.value, ty, true);
        }
        for d in &f.directives {
            self.directive(d, "FIELD");
        }
        if let Some(set) = &f.selection {
            let inner = def
                .as_ref()
                .filter(|d| self.known(&d.type_name).is_some_and(Type::is_composite))
                .map(|d| d.type_name.clone());
            self.selection_set(set, inner.as_deref(), false);
        }
        // Leaving: ProvidedRequiredArguments.
        if let Some(def) = &def {
            for x in def.arguments.iter().filter(|x| x.required()) {
                if !f.args.iter().any(|a| a.name == x.name) {
                    self.push(
                        f.start,
                        f.name_end,
                        format!(
                            "Field \"{}\" argument \"{}\" of type \"{}\" is required, but it was not provided.",
                            def.name, x.name, x.type_text
                        ),
                    );
                }
            }
        }
    }

    fn spread(
        &mut self,
        name: &str,
        start: usize,
        end: usize,
        directives: &'a [DirectiveUse],
        parent: Option<&str>,
    ) {
        let schema = self.schema;
        let fragment = self.fragment(name);
        if fragment.is_none() {
            self.push(
                end - name.len(),
                end,
                format!("Unknown fragment \"{name}\"."),
            );
        }
        if let (Some(f), Some(parent)) = (fragment, parent) {
            let composite = schema.get(&f.on.0).is_some_and(Type::is_composite);
            if composite && !schema.overlap(parent, &f.on.0) {
                self.push(
                    start,
                    end,
                    format!(
                        "Fragment \"{name}\" cannot be spread here as objects of type \"{parent}\" can never be of type \"{}\".",
                        f.on.0
                    ),
                );
            }
        }
        self.unique_directives(directives);
        for d in directives {
            self.directive(d, "FRAGMENT_SPREAD");
        }
    }

    fn inline(
        &mut self,
        start: usize,
        on: Option<&(String, usize, usize)>,
        directives: &'a [DirectiveUse],
        selection: &'a SelSet,
        parent: Option<&str>,
    ) {
        let schema = self.schema;
        if let Some((name, s, e)) = on {
            if self.known(name).is_some_and(|t| !t.is_composite()) {
                self.push(
                    *s,
                    *e,
                    format!("Fragment cannot condition on non composite type \"{name}\"."),
                );
            }
        }
        let fragment_type = match on {
            Some((name, _, _)) => self
                .known(name)
                .filter(|t| t.is_composite())
                .map(|_| name.clone()),
            None => parent.map(str::to_string),
        };
        if let (Some(f), Some(p)) = (&fragment_type, parent) {
            if !schema.overlap(p, f) {
                self.push(
                    start,
                    start + 3,
                    format!(
                        "Fragment cannot be spread here as objects of type \"{p}\" can never be of type \"{f}\"."
                    ),
                );
            }
        }
        self.unique_directives(directives);
        if let Some((name, s, e)) = on {
            self.unknown_type(name, *s, *e);
        }
        for d in directives {
            self.directive(d, "INLINE_FRAGMENT");
        }
        self.selection_set(selection, fragment_type.as_deref(), true);
    }

    fn directive(&mut self, d: &'a DirectiveUse, location: &str) {
        let schema = self.schema;
        let def = schema.directive(&d.name);
        match def {
            None => self.push(
                d.start,
                d.end,
                format!("Unknown directive \"@{}\".", d.name),
            ),
            Some(def) if !def.locations.iter().any(|l| l == location) => self.push(
                d.start,
                d.end,
                format!("Directive \"@{}\" may not be used on {location}.", d.name),
            ),
            Some(_) => {}
        }
        if let Some(def) = def {
            let known: Vec<String> = def.args.iter().map(|x| x.name.clone()).collect();
            for a in &d.args {
                if !known.contains(&a.name) {
                    self.push(
                        a.start,
                        a.end,
                        format!(
                            "Unknown argument \"{}\" on directive \"@{}\".{}",
                            a.name,
                            d.name,
                            did_you_mean(None, &suggestion_list(&a.name, &known))
                        ),
                    );
                }
            }
        }
        self.unique_arguments(&d.args);
        for a in &d.args {
            let ty = self.input(
                def.and_then(|x| x.args.iter().find(|y| y.name == a.name))
                    .map(type_of),
            );
            self.value(&a.value, ty, true);
        }
        // Leaving: ProvidedRequiredArguments.
        if let Some(def) = def {
            for x in def.args.iter().filter(|x| x.required()) {
                if !d.args.iter().any(|a| a.name == x.name) {
                    self.push(
                        d.start,
                        d.end,
                        format!(
                            "Directive \"@{}\" argument \"{}\" of type \"{}\" is required, but it was not provided.",
                            d.name, x.name, x.type_text
                        ),
                    );
                }
            }
        }
    }

    fn unique_directives(&mut self, list: &[DirectiveUse]) {
        let schema = self.schema;
        let mut seen: HashMap<&str, (usize, usize)> = HashMap::new();
        for d in list {
            let unique = schema.directive(&d.name).is_some_and(|x| !x.repeatable);
            if !unique {
                continue;
            }
            match seen.get(d.name.as_str()) {
                Some(&(s, e)) => self.push(
                    s,
                    e,
                    format!(
                        "The directive \"@{}\" can only be used once at this location.",
                        d.name
                    ),
                ),
                None => {
                    seen.insert(&d.name, (d.start, d.end));
                }
            }
        }
    }

    fn unique_arguments(&mut self, args: &[Arg]) {
        let mut groups: Vec<(&str, Vec<&Arg>)> = Vec::new();
        for a in args {
            match groups.iter_mut().find(|(n, _)| *n == a.name) {
                Some((_, list)) => list.push(a),
                None => groups.push((&a.name, vec![a])),
            }
        }
        for (name, list) in groups {
            if list.len() > 1 {
                self.push(
                    list[0].start,
                    list[0].end,
                    format!("There can be only one argument named \"{name}\"."),
                );
            }
        }
    }

    /// A value where a value of `ty` goes; `check`: `ValuesOfCorrectType`
    /// still looks (it stops below a value of the wrong kind).
    fn value(&mut self, v: &'a Val, ty: Option<TypeRef>, check: bool) {
        match &v.kind {
            ValueKind::Variable(_) => {}
            ValueKind::Null => {
                if let Some(t) = ty.as_ref().filter(|t| check && t.non_null()) {
                    self.push(
                        v.start,
                        v.end,
                        format!("Expected value of type \"{t}\", found null."),
                    );
                }
            }
            ValueKind::List(items) => {
                let item = ty.as_ref().map(|t| match t.nullable() {
                    TypeRef::List(inner) => (**inner).clone(),
                    other => other.clone(),
                });
                let mut check_items = check;
                if check
                    && !ty
                        .as_ref()
                        .is_some_and(|t| matches!(t.nullable(), TypeRef::List(_)))
                {
                    self.valid_value_node(v, item.as_ref());
                    check_items = false;
                }
                for i in items {
                    self.value(i, item.clone(), check_items);
                }
            }
            ValueKind::Object(fields) => {
                let named = ty
                    .as_ref()
                    .and_then(|t| self.known(t.name()))
                    .filter(|t| t.kind == "INPUT_OBJECT");
                let mut check_fields = check;
                if check {
                    match named {
                        None => {
                            self.valid_value_node(v, ty.as_ref());
                            check_fields = false;
                        }
                        Some(t) => {
                            let name = ty
                                .as_ref()
                                .map(|t| t.name().to_string())
                                .unwrap_or_default();
                            for x in t.input_fields.iter().filter(|x| x.required()) {
                                if !fields.iter().any(|f| f.name == x.name) {
                                    self.push(
                                        v.start,
                                        v.end,
                                        format!(
                                            "Field \"{name}.{}\" of required type \"{}\" was not provided.",
                                            x.name, x.type_text
                                        ),
                                    );
                                }
                            }
                            if t.one_of {
                                let mut keys: Vec<&str> = Vec::new();
                                for f in fields {
                                    if !keys.contains(&f.name.as_str()) {
                                        keys.push(&f.name);
                                    }
                                }
                                if keys.len() != 1 {
                                    self.push(
                                        v.start,
                                        v.end,
                                        format!("OneOf Input Object \"{name}\" must specify exactly one key."),
                                    );
                                } else if fields
                                    .iter()
                                    .find(|f| f.name == keys[0])
                                    .is_some_and(|f| f.value.kind == ValueKind::Null)
                                {
                                    self.push(
                                        v.start,
                                        v.end,
                                        format!("Field \"{name}.{}\" must be non-null.", keys[0]),
                                    );
                                }
                            }
                        }
                    }
                }
                let mut seen: HashMap<&str, (usize, usize)> = HashMap::new();
                for f in fields {
                    let def = named.and_then(|t| t.input_fields.iter().find(|x| x.name == f.name));
                    let field_type = self.input(def.map(type_of));
                    if check_fields && field_type.is_none() {
                        if let Some(t) = named {
                            let known: Vec<String> =
                                t.input_fields.iter().map(|x| x.name.clone()).collect();
                            let name = ty
                                .as_ref()
                                .map(|t| t.name().to_string())
                                .unwrap_or_default();
                            self.push(
                                f.start,
                                f.end,
                                format!(
                                    "Field \"{}\" is not defined by type \"{name}\".{}",
                                    f.name,
                                    did_you_mean(None, &suggestion_list(&f.name, &known))
                                ),
                            );
                        }
                    }
                    match seen.get(f.name.as_str()) {
                        Some(&(s, e)) => self.push(
                            s,
                            e,
                            format!("There can be only one input field named \"{}\".", f.name),
                        ),
                        None => {
                            seen.insert(&f.name, (f.start, f.end));
                        }
                    }
                    self.value(&f.value, field_type, check_fields);
                }
            }
            _ => {
                if check {
                    self.valid_value_node(v, ty.as_ref());
                }
            }
        }
    }

    /// `isValidValueNode`: a literal against a leaf type's
    /// `parseLiteral`, or an input object's type.
    fn valid_value_node(&mut self, v: &Val, ty: Option<&TypeRef>) {
        let Some(ty) = ty else {
            return;
        };
        let Some(t) = self.known(ty.name()) else {
            return;
        };
        let printed = v.print();
        if !matches!(t.kind.as_str(), "SCALAR" | "ENUM") {
            self.push(
                v.start,
                v.end,
                format!("Expected value of type \"{ty}\", found {printed}."),
            );
            return;
        }
        let name = ty.name();
        let message = if t.kind == "ENUM" {
            let known: Vec<String> = t.enum_values.iter().map(|e| e.name.clone()).collect();
            match &v.kind {
                ValueKind::Enum(value) if known.contains(value) => None,
                ValueKind::Enum(value) => Some(format!(
                    "Value \"{value}\" does not exist in \"{name}\" enum.{}",
                    did_you_mean(Some("the enum value"), &suggestion_list(value, &known))
                )),
                _ => Some(format!(
                    "Enum \"{name}\" cannot represent non-enum value: {printed}.{}",
                    did_you_mean(Some("the enum value"), &suggestion_list(&printed, &known))
                )),
            }
        } else {
            match (name, &v.kind) {
                ("Int", ValueKind::Int(n)) => n
                    .parse::<i64>()
                    .ok()
                    .filter(|n| i32::try_from(*n).is_ok())
                    .map_or_else(
                        || {
                            Some(format!(
                                "Int cannot represent non 32-bit signed integer value: {n}"
                            ))
                        },
                        |_| None,
                    ),
                ("Int", _) => Some(format!("Int cannot represent non-integer value: {printed}")),
                ("Float", ValueKind::Int(_) | ValueKind::Float(_)) => None,
                ("Float", _) => Some(format!(
                    "Float cannot represent non numeric value: {printed}"
                )),
                ("String", ValueKind::Str(..)) => None,
                ("String", _) => Some(format!(
                    "String cannot represent a non string value: {printed}"
                )),
                ("Boolean", ValueKind::Bool(_)) => None,
                ("Boolean", _) => Some(format!(
                    "Boolean cannot represent a non boolean value: {printed}"
                )),
                ("ID", ValueKind::Str(..) | ValueKind::Int(_)) => None,
                ("ID", _) => Some(format!(
                    "ID cannot represent a non-string and non-integer value: {printed}"
                )),
                // A custom scalar takes any literal.
                _ => None,
            }
        };
        if let Some(message) = message {
            self.push(v.start, v.end, message);
        }
    }

    // -- Variable usages (getVariableUsages with TypeInfo) --

    fn recursive_fragments(&self, set: &'a SelSet) -> Vec<&'a Fragment> {
        let mut out: Vec<&'a Fragment> = Vec::new();
        let mut names = BTreeSet::new();
        let mut stack = vec![set];
        while let Some(s) = stack.pop() {
            for (name, _, _) in fragment_spreads(s) {
                if names.insert(name.clone()) {
                    if let Some(f) = self.fragment(&name) {
                        out.push(f);
                        stack.push(&f.selection);
                    }
                }
            }
        }
        out
    }

    fn operation_usages(&self, op: &'a Operation) -> Vec<Usage> {
        let schema = self.schema;
        let mut out = Vec::new();
        for d in &op.directives {
            self.directive_usages(d, &mut out);
        }
        let root = schema
            .root(&op.kind)
            .filter(|r| schema.get(r).is_some())
            .map(str::to_string);
        self.selection_usages(&op.selection, root.as_deref(), &mut out);
        for f in self.recursive_fragments(&op.selection) {
            for d in &f.directives {
                self.directive_usages(d, &mut out);
            }
            let parent = self
                .known(&f.on.0)
                .filter(|t| t.is_composite())
                .map(|_| f.on.0.clone());
            self.selection_usages(&f.selection, parent.as_deref(), &mut out);
        }
        out
    }

    fn directive_usages(&self, d: &'a DirectiveUse, out: &mut Vec<Usage>) {
        let schema = self.schema;
        let def = schema.directive(&d.name);
        for a in &d.args {
            let arg = def.and_then(|x| x.args.iter().find(|y| y.name == a.name));
            let ty = self.input(arg.map(type_of));
            self.value_usages(
                &a.value,
                ty,
                arg.is_some_and(|x| x.default.is_some()),
                None,
                out,
            );
        }
    }

    fn selection_usages(&self, set: &'a SelSet, parent: Option<&str>, out: &mut Vec<Usage>) {
        let schema = self.schema;
        for sel in &set.items {
            match sel {
                Selection::Field(f) => {
                    let def = parent.and_then(|p| schema.field(p, &f.name));
                    for a in &f.args {
                        let arg = def
                            .as_ref()
                            .and_then(|d| d.arguments.iter().find(|x| x.name == a.name));
                        let ty = self.input(arg.map(type_of));
                        self.value_usages(
                            &a.value,
                            ty,
                            arg.is_some_and(|x| x.default.is_some()),
                            None,
                            out,
                        );
                    }
                    for d in &f.directives {
                        self.directive_usages(d, out);
                    }
                    if let Some(inner) = &f.selection {
                        let next = def
                            .as_ref()
                            .filter(|d| self.known(&d.type_name).is_some_and(Type::is_composite))
                            .map(|d| d.type_name.clone());
                        self.selection_usages(inner, next.as_deref(), out);
                    }
                }
                Selection::Spread { directives, .. } => {
                    for d in directives {
                        self.directive_usages(d, out);
                    }
                }
                Selection::Inline {
                    on,
                    directives,
                    selection,
                    ..
                } => {
                    for d in directives {
                        self.directive_usages(d, out);
                    }
                    let next = match on {
                        Some((n, _, _)) => self
                            .known(n)
                            .filter(|t| t.is_composite())
                            .map(|_| n.clone()),
                        None => parent.map(str::to_string),
                    };
                    self.selection_usages(selection, next.as_deref(), out);
                }
            }
        }
    }

    fn value_usages(
        &self,
        v: &'a Val,
        ty: Option<TypeRef>,
        default: bool,
        parent: Option<TypeRef>,
        out: &mut Vec<Usage>,
    ) {
        match &v.kind {
            ValueKind::Variable(name) => out.push(Usage {
                name: name.clone(),
                start: v.start,
                end: v.end,
                ty,
                default,
                parent,
            }),
            ValueKind::List(items) => {
                let item = self.input(ty.as_ref().map(|t| match t.nullable() {
                    TypeRef::List(inner) => (**inner).clone(),
                    other => other.clone(),
                }));
                for i in items {
                    self.value_usages(i, item.clone(), false, ty.clone(), out);
                }
            }
            ValueKind::Object(fields) => {
                let named = ty
                    .as_ref()
                    .and_then(|t| self.known(t.name()))
                    .filter(|t| t.kind == "INPUT_OBJECT");
                for f in fields {
                    let def = named.and_then(|t| t.input_fields.iter().find(|x| x.name == f.name));
                    let field_type = self.input(def.map(type_of));
                    self.value_usages(
                        &f.value,
                        field_type,
                        def.is_some_and(|d| d.default.is_some()),
                        ty.clone(),
                        out,
                    );
                }
            }
            _ => {}
        }
    }

    // -- OverlappingFieldsCanBeMerged --

    fn collect(&mut self, parent: Option<String>, set: &'a SelSet) -> std::rc::Rc<Collected<'a>> {
        let key = (parent.clone(), set as *const SelSet as usize);
        if let Some(c) = self.collected.get(&key) {
            return c.clone();
        }
        let mut grouped: Vec<(String, Vec<FieldDetail<'a>>)> = Vec::new();
        let mut fragments: Vec<String> = Vec::new();
        self.collect_into(parent, set, &mut grouped, &mut fragments);
        let c = std::rc::Rc::new(Collected {
            key: key.clone(),
            grouped,
            fragments,
        });
        self.collected.insert(key, c.clone());
        c
    }

    fn collect_into(
        &self,
        parent: Option<String>,
        set: &'a SelSet,
        grouped: &mut Vec<(String, Vec<FieldDetail<'a>>)>,
        fragments: &mut Vec<String>,
    ) {
        for sel in &set.items {
            match sel {
                Selection::Field(f) => {
                    let def = parent
                        .as_deref()
                        .and_then(|p| self.known(p))
                        .filter(|t| matches!(t.kind.as_str(), "OBJECT" | "INTERFACE"))
                        .and_then(|t| t.fields.iter().find(|x| x.name == f.name).cloned());
                    let detail = FieldDetail {
                        parent: parent.clone(),
                        node: f,
                        def,
                    };
                    let key = f.response_name().to_string();
                    match grouped.iter_mut().find(|(k, _)| *k == key) {
                        Some((_, list)) => list.push(detail),
                        None => grouped.push((key, vec![detail])),
                    }
                }
                Selection::Spread { name, .. } => {
                    if !fragments.contains(name) {
                        fragments.push(name.clone());
                    }
                }
                Selection::Inline { on, selection, .. } => {
                    let ty = match on {
                        Some((n, _, _)) => self.known(n).map(|_| n.clone()),
                        None => parent.clone(),
                    };
                    self.collect_into(ty, selection, grouped, fragments);
                }
            }
        }
    }

    fn collect_fragment(&mut self, name: &str) -> Option<std::rc::Rc<Collected<'a>>> {
        let f = self.fragment(name)?;
        let ty = self.known(&f.on.0).map(|_| f.on.0.clone());
        Some(self.collect(ty, &f.selection))
    }

    fn conflicts_within(&mut self, parent: Option<String>, set: &'a SelSet) -> Vec<Conflict<'a>> {
        let mut conflicts = Vec::new();
        let c = self.collect(parent, set);
        for (name, fields) in &c.grouped {
            if fields.len() > 1 {
                for i in 0..fields.len() {
                    for j in i + 1..fields.len() {
                        if let Some(x) = self.find_conflict(false, name, &fields[i], &fields[j]) {
                            conflicts.push(x);
                        }
                    }
                }
            }
        }
        if !c.fragments.is_empty() && (!c.grouped.is_empty() || c.fragments.len() > 1) {
            for i in 0..c.fragments.len() {
                self.fields_and_fragment(&mut conflicts, false, &c, &c.fragments[i]);
                for j in i + 1..c.fragments.len() {
                    self.between_fragments(&mut conflicts, false, &c.fragments[i], &c.fragments[j]);
                }
            }
        }
        conflicts
    }

    fn fields_and_fragment(
        &mut self,
        conflicts: &mut Vec<Conflict<'a>>,
        exclusive: bool,
        c: &std::rc::Rc<Collected<'a>>,
        fragment: &str,
    ) {
        if c.grouped.is_empty() {
            return;
        }
        let memo = (c.key.clone(), fragment.to_string());
        match self.compared_fragments.get(&memo) {
            Some(false) => return,
            Some(true) if exclusive => return,
            _ => {}
        }
        self.compared_fragments.insert(memo, exclusive);
        let Some(c2) = self.collect_fragment(fragment) else {
            return;
        };
        if c2.key == c.key {
            return;
        }
        self.conflicts_between(conflicts, exclusive, c, &c2);
        for name in c2.fragments.clone() {
            self.fields_and_fragment(conflicts, exclusive, c, &name);
        }
    }

    fn pair_seen(&self, a: &str, b: &str, exclusive: bool) -> bool {
        let has = |x: &str, y: &str| match self.compared_pairs.get(&(x.to_string(), y.to_string()))
        {
            None => false,
            Some(stored) => exclusive || !*stored,
        };
        has(a, b) || has(b, a)
    }

    fn between_fragments(
        &mut self,
        conflicts: &mut Vec<Conflict<'a>>,
        exclusive: bool,
        f1: &str,
        f2: &str,
    ) {
        if f1 == f2 || self.pair_seen(f1, f2, exclusive) {
            return;
        }
        self.compared_pairs
            .insert((f1.to_string(), f2.to_string()), exclusive);
        let (Some(c1), Some(c2)) = (self.collect_fragment(f1), self.collect_fragment(f2)) else {
            return;
        };
        self.conflicts_between(conflicts, exclusive, &c1, &c2);
        for r2 in c2.fragments.clone() {
            self.between_fragments(conflicts, exclusive, f1, &r2);
        }
        for r1 in c1.fragments.clone() {
            self.between_fragments(conflicts, exclusive, &r1, f2);
        }
    }

    fn conflicts_between(
        &mut self,
        conflicts: &mut Vec<Conflict<'a>>,
        exclusive: bool,
        c1: &std::rc::Rc<Collected<'a>>,
        c2: &std::rc::Rc<Collected<'a>>,
    ) {
        if c1.grouped.is_empty() || c2.grouped.is_empty() {
            return;
        }
        for (name, fields1) in &c1.grouped {
            let Some((_, fields2)) = c2.grouped.iter().find(|(n, _)| n == name) else {
                continue;
            };
            for a in fields1 {
                for b in fields2 {
                    if let Some(x) = self.find_conflict(exclusive, name, a, b) {
                        conflicts.push(x);
                    }
                }
            }
        }
    }

    fn sub_selections(
        &mut self,
        exclusive: bool,
        p1: Option<String>,
        s1: &'a SelSet,
        p2: Option<String>,
        s2: &'a SelSet,
    ) -> Vec<Conflict<'a>> {
        let mut conflicts = Vec::new();
        let c1 = self.collect(p1, s1);
        let c2 = self.collect(p2, s2);
        self.conflicts_between(&mut conflicts, exclusive, &c1, &c2);
        for f2 in c2.fragments.clone() {
            self.fields_and_fragment(&mut conflicts, exclusive, &c1, &f2);
        }
        for f1 in c1.fragments.clone() {
            self.fields_and_fragment(&mut conflicts, exclusive, &c2, &f1);
        }
        for f1 in c1.fragments.clone() {
            for f2 in c2.fragments.clone() {
                self.between_fragments(&mut conflicts, exclusive, &f1, &f2);
            }
        }
        conflicts
    }

    fn types_conflict(&self, a: &TypeRef, b: &TypeRef) -> bool {
        if a == b {
            return false;
        }
        match (a, b) {
            (TypeRef::List(x), TypeRef::List(y)) | (TypeRef::NonNull(x), TypeRef::NonNull(y)) => {
                self.types_conflict(x, y)
            }
            (TypeRef::List(_), _) | (_, TypeRef::List(_)) => true,
            (TypeRef::NonNull(_), _) | (_, TypeRef::NonNull(_)) => true,
            (TypeRef::Named(x), TypeRef::Named(y)) => {
                (self.is_leaf(x) || self.is_leaf(y)) && x != y
            }
        }
    }

    fn find_conflict(
        &mut self,
        parent_exclusive: bool,
        response: &str,
        d1: &FieldDetail<'a>,
        d2: &FieldDetail<'a>,
    ) -> Option<Conflict<'a>> {
        let exclusive = parent_exclusive
            || (d1.parent != d2.parent
                && self.is_object(d1.parent.as_deref())
                && self.is_object(d2.parent.as_deref()));
        let (n1, n2) = (d1.node, d2.node);
        let t1 = d1
            .def
            .as_ref()
            .map(|d| TypeRef::parse(&d.type_text).unwrap_or(TypeRef::Named(d.type_name.clone())));
        let t2 = d2
            .def
            .as_ref()
            .map(|d| TypeRef::parse(&d.type_text).unwrap_or(TypeRef::Named(d.type_name.clone())));
        let conflict = |reason: String| Conflict {
            response: response.to_string(),
            reason,
            fields1: vec![n1],
            fields2: vec![n2],
        };
        if !exclusive {
            if n1.name != n2.name {
                return Some(conflict(format!(
                    "\"{}\" and \"{}\" are different fields",
                    n1.name, n2.name
                )));
            }
            if !same_arguments(&n1.args, &n2.args) {
                return Some(conflict("they have differing arguments".into()));
            }
        }
        if let (Some(a), Some(b)) = (&t1, &t2) {
            if self.types_conflict(a, b) {
                return Some(conflict(format!(
                    "they return conflicting types \"{a}\" and \"{b}\""
                )));
            }
        }
        if let (Some(s1), Some(s2)) = (&n1.selection, &n2.selection) {
            let p1 = t1.as_ref().map(|t| t.name().to_string());
            let p2 = t2.as_ref().map(|t| t.name().to_string());
            let inner = self.sub_selections(exclusive, p1, s1, p2, s2);
            if !inner.is_empty() {
                let mut message = String::new();
                for c in &inner {
                    if !message.is_empty() {
                        message.push_str(" and ");
                    }
                    message.push_str(&format!(
                        "subfields \"{}\" conflict because {}",
                        c.response, c.reason
                    ));
                    if message.len() > 1000 {
                        break;
                    }
                }
                if message.len() > 1000 {
                    message.truncate(1000);
                    message.push_str("...");
                }
                let mut fields1 = vec![n1];
                let mut fields2 = vec![n2];
                for c in &inner {
                    fields1.extend(c.fields1.iter().copied());
                    fields2.extend(c.fields2.iter().copied());
                }
                return Some(Conflict {
                    response: response.to_string(),
                    reason: message,
                    fields1,
                    fields2,
                });
            }
        }
        None
    }
}

/// The fragment spreads of a selection set, its fields' and inline
/// fragments' too, in `getFragmentSpreads`'s order.
fn fragment_spreads(set: &SelSet) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut stack = vec![set];
    while let Some(s) = stack.pop() {
        for sel in &s.items {
            match sel {
                Selection::Spread {
                    name,
                    start,
                    name_end,
                    ..
                } => out.push((name.clone(), *start, *name_end)),
                Selection::Field(FieldSel {
                    selection: Some(inner),
                    ..
                }) => stack.push(inner),
                Selection::Inline { selection, .. } => stack.push(selection),
                Selection::Field(_) => {}
            }
        }
    }
    out
}

/// Arguments that are the same (`sameArguments`): the same names and
/// values, objects compared by their fields' names.
fn same_arguments(a: &[Arg], b: &[Arg]) -> bool {
    fn canon(v: &Val) -> String {
        match &v.kind {
            ValueKind::Variable(n) => format!("$({n})"),
            ValueKind::Object(fields) => {
                let mut fields: Vec<&ObjField> = fields.iter().collect();
                fields.sort_by(|x, y| x.name.cmp(&y.name));
                format!(
                    "{{{}}}",
                    fields
                        .iter()
                        .map(|f| format!("{}:{}", f.name, canon(&f.value)))
                        .collect::<Vec<_>>()
                        .join(",")
                )
            }
            ValueKind::List(items) => format!(
                "[{}]",
                items.iter().map(canon).collect::<Vec<_>>().join(",")
            ),
            ValueKind::Str(s, block) => format!("s({s:?},{block})"),
            ValueKind::Int(n) => format!("i({n})"),
            ValueKind::Float(n) => format!("f({n})"),
            ValueKind::Bool(x) => format!("b({x})"),
            ValueKind::Null => "null".into(),
            ValueKind::Enum(e) => format!("e({e})"),
        }
    }
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|x| {
        b.iter()
            .rev()
            .find(|y| y.name == x.name)
            .is_some_and(|y| canon(&x.value) == canon(&y.value))
    })
}

impl Schema {
    /// The problems of `query` against the schema, as graphql-js's
    /// `validate` reports them (its rules, in its order): or its first
    /// syntax error. A schema without the operation's root type says so
    /// after them (graphql-js 17's `KnownOperationTypes`).
    pub fn validate(&self, query: &str) -> Vec<Diagnostic> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        let doc = match parse(query) {
            Ok(doc) => doc,
            Err(e) => return vec![e],
        };
        let mut v = Validator {
            schema: self,
            doc: &doc,
            out: Vec::new(),
            operation_names: HashMap::new(),
            fragment_names: HashMap::new(),
            anonymous: 0,
            cycles_visited: BTreeSet::new(),
            spread_path: Vec::new(),
            spread_index: HashMap::new(),
            compared_pairs: HashMap::new(),
            collected: HashMap::new(),
            compared_fragments: HashMap::new(),
        };
        v.run();
        let mut out = v.out;
        for op in &doc.operations {
            if self.root(&op.kind).and_then(|r| self.get(r)).is_none() {
                out.push(diag(
                    op.start,
                    op.start + op.kind.len().min(1),
                    format!("Schema is not configured to execute {} operation.", op.kind),
                ));
            }
        }
        out
    }
}

/// The syntax error of `query`, if it has one (no schema needed).
pub fn syntax_error(query: &str) -> Option<Diagnostic> {
    if query.trim().is_empty() {
        return None;
    }
    parse(query).err()
}

// ---------------------------------------------------------------------------
// Variables (graphql-js's `coerceVariableValues`)

/// graphql-js's `inspect` of a JSON value.
fn inspect(v: &Json) -> String {
    fn go(v: &Json, depth: usize) -> String {
        match v {
            Json::Null => "null".into(),
            Json::Bool(b) => b.to_string(),
            // JavaScript's numbers: `1.0` is `1`.
            Json::Number(n) => match n.as_f64() {
                Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 1e21 => format!("{f:.0}"),
                _ => n.to_string(),
            },
            Json::String(s) => serde_json::to_string(s).unwrap_or_default(),
            Json::Array(items) => {
                if items.is_empty() {
                    return "[]".into();
                }
                if depth > 2 {
                    return "[Array]".into();
                }
                let mut parts: Vec<String> =
                    items.iter().take(10).map(|i| go(i, depth + 1)).collect();
                if items.len() > 10 {
                    let more = items.len() - 10;
                    parts.push(if more == 1 {
                        "... 1 more item".into()
                    } else {
                        format!("... {more} more items")
                    });
                }
                format!("[{}]", parts.join(", "))
            }
            Json::Object(map) => {
                if map.is_empty() {
                    return "{}".into();
                }
                if depth > 2 {
                    return "[Object]".into();
                }
                format!(
                    "{{ {} }}",
                    map.iter()
                        .map(|(k, v)| format!("{k}: {}", go(v, depth + 1)))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        }
    }
    go(v, 1)
}

/// Where an invalid value is: `.field`, `[2]`.
#[derive(Debug, Clone)]
enum PathKey {
    Field(String),
    Index(usize),
}

impl Schema {
    /// `coerceInputValue`: `errors` gets the path, the value and why.
    fn coerce(
        &self,
        value: &Json,
        ty: &TypeRef,
        path: &mut Vec<PathKey>,
        errors: &mut Vec<(Vec<PathKey>, Json, String)>,
    ) {
        if let TypeRef::NonNull(inner) = ty {
            if !value.is_null() {
                self.coerce(value, inner, path, errors);
            } else {
                errors.push((
                    path.clone(),
                    value.clone(),
                    format!("Expected non-nullable type \"{ty}\" not to be null."),
                ));
            }
            return;
        }
        if value.is_null() {
            return;
        }
        if let TypeRef::List(item) = ty {
            match value {
                Json::Array(items) => {
                    for (i, x) in items.iter().enumerate() {
                        path.push(PathKey::Index(i));
                        self.coerce(x, item, path, errors);
                        path.pop();
                    }
                }
                other => self.coerce(other, item, path, errors),
            }
            return;
        }
        let name = ty.name();
        let Some(t) = self.get(name) else {
            return;
        };
        match t.kind.as_str() {
            "INPUT_OBJECT" => {
                let Json::Object(map) = value else {
                    errors.push((
                        path.clone(),
                        value.clone(),
                        format!("Expected type \"{name}\" to be an object."),
                    ));
                    return;
                };
                let mut keys: Vec<String> = Vec::new();
                for f in &t.input_fields {
                    match map.get(&f.name) {
                        None => {
                            if f.default.is_some() {
                                keys.push(f.name.clone());
                            } else if f.type_text.ends_with('!') {
                                errors.push((
                                    path.clone(),
                                    value.clone(),
                                    format!(
                                        "Field \"{}\" of required type \"{}\" was not provided.",
                                        f.name, f.type_text
                                    ),
                                ));
                            }
                        }
                        Some(x) => {
                            keys.push(f.name.clone());
                            path.push(PathKey::Field(f.name.clone()));
                            self.coerce(x, &type_of(f), path, errors);
                            path.pop();
                        }
                    }
                }
                let known: Vec<String> = t.input_fields.iter().map(|f| f.name.clone()).collect();
                for k in map.keys() {
                    if !known.contains(k) {
                        errors.push((
                            path.clone(),
                            value.clone(),
                            format!(
                                "Field \"{k}\" is not defined by type \"{name}\".{}",
                                did_you_mean(None, &suggestion_list(k, &known))
                            ),
                        ));
                    }
                }
                if t.one_of {
                    if keys.len() != 1 {
                        errors.push((
                            path.clone(),
                            value.clone(),
                            format!("Exactly one key must be specified for OneOf type \"{name}\"."),
                        ));
                    }
                    if let Some(key) = keys.first() {
                        if map.get(key).is_some_and(Json::is_null) {
                            let mut at = path.clone();
                            at.push(PathKey::Field(key.clone()));
                            errors.push((
                                at,
                                Json::Null,
                                format!("Field \"{key}\" must be non-null."),
                            ));
                        }
                    }
                }
            }
            "ENUM" => {
                let known: Vec<String> = t.enum_values.iter().map(|e| e.name.clone()).collect();
                let message = match value {
                    Json::String(s) if known.contains(s) => None,
                    Json::String(s) => Some(format!(
                        "Value \"{s}\" does not exist in \"{name}\" enum.{}",
                        did_you_mean(Some("the enum value"), &suggestion_list(s, &known))
                    )),
                    other => {
                        let shown = inspect(other);
                        Some(format!(
                            "Enum \"{name}\" cannot represent non-string value: {shown}.{}",
                            did_you_mean(Some("the enum value"), &suggestion_list(&shown, &known))
                        ))
                    }
                };
                if let Some(m) = message {
                    errors.push((path.clone(), value.clone(), m));
                }
            }
            "SCALAR" => {
                let shown = inspect(value);
                let integer = value.as_f64().filter(|f| f.fract() == 0.0 && f.is_finite());
                let message = match name {
                    "Int" => match integer {
                        None => Some(format!("Int cannot represent non-integer value: {shown}")),
                        Some(n) if n > f64::from(i32::MAX) || n < f64::from(i32::MIN) => {
                            Some(format!(
                                "Int cannot represent non 32-bit signed integer value: {shown}"
                            ))
                        }
                        Some(_) => None,
                    },
                    "Float" => (!value.is_number())
                        .then(|| format!("Float cannot represent non numeric value: {shown}")),
                    "String" => (!value.is_string())
                        .then(|| format!("String cannot represent a non string value: {shown}")),
                    "Boolean" => (!value.is_boolean())
                        .then(|| format!("Boolean cannot represent a non boolean value: {shown}")),
                    "ID" => (!(value.is_string() || integer.is_some()))
                        .then(|| format!("ID cannot represent value: {shown}")),
                    _ => None,
                };
                if let Some(m) = message {
                    errors.push((path.clone(), value.clone(), m));
                }
            }
            _ => {}
        }
    }

    /// The variables' JSON against the variables the query's first
    /// operation declares, as graphql-js's `coerceVariableValues` says
    /// it; the problems are placed at the variable's key in `json` (or
    /// on the whole text when it is missing).
    pub fn validate_variables(&self, query: &str, json: &str) -> Vec<Diagnostic> {
        let Ok(doc) = parse(query) else {
            return Vec::new();
        };
        let Some(op) = doc.operations.first() else {
            return Vec::new();
        };
        let text = json.trim();
        let whole = |m: String| diag(0, json.len(), m);
        let value: Json = if text.is_empty() {
            Json::Object(Default::default())
        } else {
            match serde_json::from_str(json) {
                Ok(v) => v,
                // `{{variables}}` are replaced before it is sent.
                Err(_) if json.contains("{{") => return Vec::new(),
                Err(e) => {
                    let at = byte_of(json, e.line(), e.column());
                    return vec![diag(
                        at,
                        (at + 1).min(json.len()),
                        format!("The variables are not JSON: {e}"),
                    )];
                }
            }
        };
        let Json::Object(inputs) = &value else {
            return vec![whole(
                "Variables must be provided as an Object where each property is a variable value."
                    .into(),
            )];
        };
        let keys = top_level_keys(json);
        let at_key = |name: &str| {
            keys.iter()
                .find(|(k, _, _)| k == name)
                .map(|(_, s, e)| (*s, *e))
                .unwrap_or((0, json.len()))
        };
        let mut out = Vec::new();
        for v in &op.vars {
            let known = self.get(v.ty.name()).filter(|t| t.is_input());
            if known.is_none() {
                out.push(whole(format!(
                    "Variable \"${}\" expected value of type \"{}\" which cannot be used as an input type.",
                    v.name, v.ty
                )));
                continue;
            }
            let Some(input) = inputs.get(&v.name) else {
                if v.default.is_none() && v.ty.non_null() {
                    out.push(whole(format!(
                        "Variable \"${}\" of required type \"{}\" was not provided.",
                        v.name, v.ty
                    )));
                }
                continue;
            };
            let (s, e) = at_key(&v.name);
            if input.is_null() && v.ty.non_null() {
                out.push(diag(
                    s,
                    e,
                    format!(
                        "Variable \"${}\" of non-null type \"{}\" must not be null.",
                        v.name, v.ty
                    ),
                ));
                continue;
            }
            let mut errors = Vec::new();
            self.coerce(input, &v.ty, &mut Vec::new(), &mut errors);
            for (path, invalid, message) in errors {
                let mut prefix = format!(
                    "Variable \"${}\" got invalid value {}",
                    v.name,
                    inspect(&invalid)
                );
                if !path.is_empty() {
                    let mut at = v.name.clone();
                    for k in &path {
                        match k {
                            PathKey::Field(f) => at.push_str(&format!(".{f}")),
                            PathKey::Index(i) => at.push_str(&format!("[{i}]")),
                        }
                    }
                    prefix.push_str(&format!(" at \"{at}\""));
                }
                out.push(diag(s, e, format!("{prefix}; {message}")));
            }
        }
        out
    }
}

/// The byte offset of a line and column (from 1).
fn byte_of(text: &str, line: usize, column: usize) -> usize {
    let mut at = 0;
    for (i, l) in text.split_inclusive('\n').enumerate() {
        if i + 1 == line {
            return (at + column.saturating_sub(1)).min(text.len());
        }
        at += l.len();
    }
    text.len()
}

/// The keys of a JSON object's top level, and where each key and its
/// value are.
fn top_level_keys(json: &str) -> Vec<(String, usize, usize)> {
    let bytes = json.as_bytes();
    let mut out: Vec<(String, usize, usize)> = Vec::new();
    let mut depth = 0i32;
    let mut i = 0;
    let mut expecting_key = false;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                let end = (i + 1).min(bytes.len());
                if depth == 1 && expecting_key {
                    let key = serde_json::from_str::<String>(&json[start..end]).unwrap_or_default();
                    out.push((key, start, end));
                    expecting_key = false;
                }
                i = end;
                continue;
            }
            b'{' | b'[' => {
                depth += 1;
                expecting_key = depth == 1 && bytes[i] == b'{';
            }
            b'}' | b']' => {
                depth -= 1;
                if depth == 1 {
                    if let Some(last) = out.last_mut() {
                        last.2 = i + 1;
                    }
                }
            }
            b',' if depth == 1 => expecting_key = true,
            c if depth == 1 && !c.is_ascii_whitespace() && c != b':' => {
                if let Some(last) = out.last_mut() {
                    last.2 = last.2.max(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Completion

/// What a completion item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Field,
    Argument,
    InputField,
    Value,
    Variable,
    Directive,
    Fragment,
    Type,
    Keyword,
}

/// A completion: what the list shows and what it inserts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub insert: String,
    /// A type, `name: Type` arguments…
    pub detail: String,
    pub kind: ItemKind,
    pub description: String,
    pub deprecated: bool,
}

impl Item {
    fn new(kind: ItemKind, label: impl Into<String>, detail: impl Into<String>) -> Item {
        let label = label.into();
        Item {
            insert: label.clone(),
            label,
            detail: detail.into(),
            kind,
            description: String::new(),
            deprecated: false,
        }
    }

    fn insert(mut self, text: impl Into<String>) -> Item {
        self.insert = text.into();
        self
    }

    fn described(mut self, text: &str) -> Item {
        self.description = text.to_string();
        self
    }
}

/// The items that fit at the cursor and where the word they replace
/// starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    pub start: usize,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone)]
enum Owner {
    Field(String, String),
    Directive(String),
    Unknown,
}

#[derive(Debug, Clone)]
enum Frame {
    Selection(Option<String>),
    Args {
        owner: Owner,
        given: Vec<String>,
    },
    VarDefs,
    Object {
        ty: Option<String>,
        given: Vec<String>,
    },
    List {
        item: Option<TypeRef>,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum Expect {
    Nothing,
    Value(Option<TypeRef>),
    Variable,
    Name,
    TypeCondition,
    Spread,
    Directive,
    VarName,
    VarType,
    OperationName,
    FragmentName,
    FragmentOn,
}

/// Where the cursor is, from the tokens before it.
struct Walk<'a> {
    schema: &'a Schema,
    frames: Vec<Frame>,
    expect: Expect,
    /// The field last named in the selection set (its arguments and its
    /// selection set come next).
    last_field: Option<(String, String)>,
    /// The type of the next selection set (an operation's root, a
    /// fragment's condition).
    next_selection: Option<String>,
    operation: Option<String>,
    /// After `@name`: its arguments may come next.
    directive: Option<String>,
    /// Where a directive would be.
    location: &'static str,
    /// The name just read in arguments or an object (its `:` is next).
    pending_name: Option<String>,
}

impl Walk<'_> {
    fn new(schema: &Schema) -> Walk<'_> {
        Walk {
            schema,
            frames: Vec::new(),
            expect: Expect::Nothing,
            last_field: None,
            next_selection: None,
            operation: None,
            directive: None,
            location: "QUERY",
            pending_name: None,
        }
    }

    fn parent(&self) -> Option<String> {
        self.frames.iter().rev().find_map(|f| match f {
            Frame::Selection(t) => Some(t.clone()),
            _ => None,
        })?
    }

    /// The expected type of the value of `name` in the arguments or object
    /// on top.
    fn value_type(&self, name: &str) -> Option<TypeRef> {
        match self.frames.last()? {
            Frame::Args { owner, .. } => {
                let args = match owner {
                    Owner::Field(parent, field) => self.schema.field(parent, field)?.arguments,
                    Owner::Directive(d) => self.schema.directive(d)?.args.clone(),
                    Owner::Unknown => return None,
                };
                args.iter().find(|a| a.name == name).map(type_of)
            }
            Frame::Object { ty, .. } => self
                .schema
                .get(ty.as_deref()?)?
                .input_fields
                .iter()
                .find(|f| f.name == name)
                .map(type_of),
            _ => None,
        }
    }

    /// A value ended: what comes after it.
    fn after_value(&mut self) {
        self.expect = match self.frames.last() {
            Some(Frame::Args { .. } | Frame::Object { .. }) => Expect::Name,
            Some(Frame::List { item }) => Expect::Value(item.clone()),
            _ => Expect::Nothing,
        };
    }

    fn token(&mut self, t: &Tok) {
        match t {
            Tok::Punct('{') => {
                if let Expect::Value(ty) = &self.expect {
                    let ty = ty.as_ref().map(|t| t.name().to_string());
                    self.frames.push(Frame::Object {
                        ty,
                        given: Vec::new(),
                    });
                    self.expect = Expect::Name;
                    return;
                }
                let ty = if let Some(t) = self.next_selection.take() {
                    Some(t)
                } else if self.frames.is_empty() {
                    let kind = self.operation.clone().unwrap_or_else(|| "query".into());
                    self.schema.root(&kind).map(str::to_string)
                } else if let Some((parent, field)) = self.last_field.take() {
                    self.schema.field(&parent, &field).map(|f| f.type_name)
                } else {
                    None
                };
                self.frames.push(Frame::Selection(ty));
                self.expect = Expect::Nothing;
                self.last_field = None;
                self.directive = None;
                self.location = "FIELD";
            }
            Tok::Punct('}') => {
                match self.frames.pop() {
                    Some(Frame::Object { .. }) => self.after_value(),
                    _ => {
                        self.expect = Expect::Nothing;
                        self.last_field = None;
                        if self.frames.is_empty() {
                            self.operation = None;
                            self.location = "QUERY";
                        }
                    }
                }
                self.directive = None;
            }
            Tok::Punct('(') => {
                if let Some(d) = self.directive.take() {
                    self.frames.push(Frame::Args {
                        owner: Owner::Directive(d),
                        given: Vec::new(),
                    });
                } else if self.frames.is_empty() {
                    self.frames.push(Frame::VarDefs);
                    self.expect = Expect::Nothing;
                    self.location = "VARIABLE_DEFINITION";
                    return;
                } else {
                    let owner = match &self.last_field {
                        Some((p, f)) => Owner::Field(p.clone(), f.clone()),
                        None => Owner::Unknown,
                    };
                    self.frames.push(Frame::Args {
                        owner,
                        given: Vec::new(),
                    });
                }
                self.expect = Expect::Name;
            }
            Tok::Punct(')') => {
                while let Some(f) = self.frames.pop() {
                    if matches!(f, Frame::Args { .. } | Frame::VarDefs) {
                        if matches!(f, Frame::VarDefs) {
                            self.location = match self.operation.as_deref() {
                                Some("mutation") => "MUTATION",
                                Some("subscription") => "SUBSCRIPTION",
                                _ => "QUERY",
                            };
                        }
                        break;
                    }
                }
                self.expect = Expect::Nothing;
                self.pending_name = None;
            }
            Tok::Punct('[') => {
                if let Expect::Value(ty) = &self.expect {
                    let item = ty.as_ref().map(|t| match t.nullable() {
                        TypeRef::List(inner) => (**inner).clone(),
                        other => other.clone(),
                    });
                    self.frames.push(Frame::List { item: item.clone() });
                    self.expect = Expect::Value(item);
                }
            }
            Tok::Punct(']') => {
                if matches!(self.frames.last(), Some(Frame::List { .. })) {
                    self.frames.pop();
                    self.after_value();
                }
            }
            Tok::Punct(':') => match self.frames.last_mut() {
                Some(Frame::Args { given, .. } | Frame::Object { given, .. }) => {
                    if let Some(name) = self.pending_name.take() {
                        given.push(name.clone());
                        let ty = self.value_type(&name);
                        self.expect = Expect::Value(ty);
                    }
                }
                Some(Frame::VarDefs) => self.expect = Expect::VarType,
                Some(Frame::Selection(_)) => {
                    // `alias: field`.
                    self.last_field = None;
                    self.expect = Expect::Nothing;
                }
                _ => {}
            },
            Tok::Punct('$') => {
                self.expect = if matches!(self.frames.last(), Some(Frame::VarDefs)) {
                    Expect::VarName
                } else {
                    Expect::Variable
                };
            }
            Tok::Punct('=') => {
                if matches!(self.frames.last(), Some(Frame::VarDefs)) {
                    self.expect = Expect::Value(None);
                }
            }
            Tok::Punct('@') => {
                // `... @include(…) { }`: an inline fragment's.
                if self.expect == Expect::Spread {
                    self.location = "INLINE_FRAGMENT";
                }
                self.expect = Expect::Directive;
            }
            Tok::Spread => {
                self.expect = Expect::Spread;
                self.last_field = None;
            }
            Tok::Name(n) => self.name(n),
            Tok::Int(_) | Tok::Float(_) | Tok::Str(_) => {
                if matches!(self.expect, Expect::Value(_)) {
                    self.after_value();
                }
            }
            _ => {}
        }
    }

    fn name(&mut self, n: &str) {
        match &self.expect {
            Expect::Directive => {
                self.directive = Some(n.to_string());
                self.expect = Expect::Nothing;
            }
            Expect::Spread if n == "on" => self.expect = Expect::TypeCondition,
            Expect::Spread => {
                self.expect = Expect::Nothing;
                self.location = "FRAGMENT_SPREAD";
            }
            Expect::TypeCondition => {
                self.next_selection = Some(n.to_string());
                self.expect = Expect::Nothing;
                self.location = if self.frames.is_empty() {
                    "FRAGMENT_DEFINITION"
                } else {
                    "INLINE_FRAGMENT"
                };
            }
            Expect::FragmentName => self.expect = Expect::FragmentOn,
            Expect::FragmentOn if n == "on" => self.expect = Expect::TypeCondition,
            Expect::VarName | Expect::VarType => self.expect = Expect::Nothing,
            Expect::Value(_) | Expect::Variable => self.after_value(),
            Expect::OperationName => self.expect = Expect::Nothing,
            Expect::Name => self.pending_name = Some(n.to_string()),
            _ if self.frames.is_empty() => match n {
                "query" | "mutation" | "subscription" => {
                    self.operation = Some(n.to_string());
                    self.expect = Expect::OperationName;
                    self.location = match n {
                        "mutation" => "MUTATION",
                        "subscription" => "SUBSCRIPTION",
                        _ => "QUERY",
                    };
                }
                "fragment" => self.expect = Expect::FragmentName,
                _ => {}
            },
            _ => {
                if let Some(Frame::Selection(Some(parent))) = self.frames.last() {
                    self.last_field = Some((parent.clone(), n.to_string()));
                } else {
                    self.last_field = None;
                }
                self.location = "FIELD";
                self.directive = None;
            }
        }
    }
}

/// The variables an operation declares (`$name: Type`), read from the
/// text even while it is incomplete: the first operation's, or the one
/// at `at`.
pub fn declared_variables(query: &str, at: Option<usize>) -> Vec<(String, String)> {
    let (toks, _) = lex(query);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    let mut depth = 0;
    let mut chosen = false;
    while i < toks.len() {
        match &toks[i].tok {
            Tok::Punct('{') => depth += 1,
            Tok::Punct('}') => depth -= 1,
            Tok::Name(n)
                if depth == 0 && matches!(n.as_str(), "query" | "mutation" | "subscription") =>
            {
                // The operation at the cursor (or the first one).
                let next_start = toks[i + 1..]
                    .iter()
                    .find(|t| matches!(t.tok, Tok::Name(ref k) if matches!(k.as_str(), "query" | "mutation" | "subscription" | "fragment")))
                    .map_or(usize::MAX, |t| t.start);
                let here = at.is_none_or(|at| toks[i].start <= at && at < next_start);
                if chosen || !here {
                    i += 1;
                    continue;
                }
                chosen = true;
                let mut j = i + 1;
                if matches!(toks.get(j).map(|t| &t.tok), Some(Tok::Name(_))) {
                    j += 1;
                }
                if toks.get(j).map(|t| &t.tok) == Some(&Tok::Punct('(')) {
                    j += 1;
                    while j < toks.len() && toks[j].tok != Tok::Punct(')') {
                        if toks[j].tok == Tok::Punct('$') {
                            if let (Some(Tok::Name(name)), Some(Tok::Punct(':'))) = (
                                toks.get(j + 1).map(|t| &t.tok),
                                toks.get(j + 2).map(|t| &t.tok),
                            ) {
                                let mut ty = String::new();
                                let mut k = j + 3;
                                while let Some(t) = toks.get(k) {
                                    match &t.tok {
                                        Tok::Punct(c @ ('[' | ']' | '!')) => ty.push(*c),
                                        Tok::Name(n) if ty.is_empty() || ty.ends_with('[') => {
                                            ty.push_str(n)
                                        }
                                        _ => break,
                                    }
                                    k += 1;
                                }
                                out.push((name.clone(), ty));
                                j = k;
                                continue;
                            }
                        }
                        j += 1;
                    }
                }
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// The names of the fragments a document defines, and their types.
fn fragments_of(query: &str) -> Vec<(String, String)> {
    let (toks, _) = lex(query);
    toks.windows(4)
        .filter_map(|w| match (&w[0].tok, &w[1].tok, &w[2].tok, &w[3].tok) {
            (Tok::Name(f), Tok::Name(name), Tok::Name(on), Tok::Name(ty))
                if f == "fragment" && on == "on" =>
            {
                Some((name.clone(), ty.clone()))
            }
            _ => None,
        })
        .collect()
}

fn matches_prefix(label: &str, prefix: &str) -> bool {
    label.to_lowercase().starts_with(&prefix.to_lowercase())
}

impl Schema {
    /// The completions at byte `cursor` of `query`.
    pub fn completions(&self, query: &str, cursor: usize) -> Completion {
        let mut cursor = cursor.min(query.len());
        while !query.is_char_boundary(cursor) {
            cursor -= 1;
        }
        let before = &query[..cursor];
        let start = before
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .map_or(0, |i| i + 1);
        let prefix = &before[start..];
        let (toks, error) = lex(&before[..start]);
        if error.is_some() {
            // In a string or after a character GraphQL does not have.
            return Completion {
                start,
                items: Vec::new(),
            };
        }
        let mut walk = Walk::new(self);
        for t in &toks {
            walk.token(&t.tok);
        }
        let mut items = self.items(&walk, query, cursor, prefix);
        items.retain(|i| matches_prefix(&i.label, prefix));
        Completion { start, items }
    }

    fn items(&self, walk: &Walk, query: &str, cursor: usize, prefix: &str) -> Vec<Item> {
        let variables = || -> Vec<(String, String)> { declared_variables(query, Some(cursor)) };
        let sorted = |mut items: Vec<Item>| {
            items.sort_by(|a, b| (a.deprecated, &a.label).cmp(&(b.deprecated, &b.label)));
            items
        };
        match &walk.expect {
            Expect::Variable => variables()
                .into_iter()
                .map(|(name, ty)| Item::new(ItemKind::Variable, name, ty))
                .collect(),
            Expect::Value(ty) => {
                let mut items = Vec::new();
                let named = ty.as_ref().and_then(|t| self.get(t.name()));
                match named.map(|t| t.kind.as_str()) {
                    Some("ENUM") => {
                        for e in &named.map(|t| t.enum_values.clone()).unwrap_or_default() {
                            let mut item = Item::new(
                                ItemKind::Value,
                                &e.name,
                                ty.as_ref()
                                    .map(|t| t.name().to_string())
                                    .unwrap_or_default(),
                            )
                            .described(&e.description);
                            item.deprecated = e.deprecated;
                            items.push(item);
                        }
                    }
                    Some("SCALAR") if ty.as_ref().is_some_and(|t| t.name() == "Boolean") => {}
                    Some("INPUT_OBJECT") => {
                        items.push(
                            Item::new(
                                ItemKind::Value,
                                "{",
                                ty.as_ref().map(|t| t.to_string()).unwrap_or_default(),
                            )
                            .insert("{ "),
                        );
                    }
                    _ => {}
                }
                items = sorted(items);
                if ty.as_ref().is_some_and(|t| {
                    t.nullable().name() == "Boolean" && !matches!(t.nullable(), TypeRef::List(_))
                }) {
                    for b in ["true", "false"] {
                        items.push(Item::new(ItemKind::Value, b, "Boolean"));
                    }
                }
                if ty.as_ref().is_none_or(|t| !t.non_null()) {
                    items.push(Item::new(ItemKind::Value, "null", ""));
                }
                if !matches!(walk.frames.last(), Some(Frame::VarDefs)) {
                    for (name, vty) in variables() {
                        items.push(
                            Item::new(ItemKind::Variable, format!("${name}"), vty)
                                .insert(format!("${name}")),
                        );
                    }
                }
                items
            }
            Expect::Name => match walk.frames.last() {
                Some(Frame::Args { owner, given }) => {
                    let args = match owner {
                        Owner::Field(parent, field) => self
                            .field(parent, field)
                            .map(|f| f.arguments)
                            .unwrap_or_default(),
                        Owner::Directive(d) => self
                            .directive(d)
                            .map(|d| d.args.clone())
                            .unwrap_or_default(),
                        Owner::Unknown => Vec::new(),
                    };
                    args.iter()
                        .filter(|a| !given.contains(&a.name))
                        .map(|a| {
                            Item::new(ItemKind::Argument, &a.name, &a.type_text)
                                .insert(format!("{}: ", a.name))
                                .described(&a.description)
                        })
                        .collect()
                }
                Some(Frame::Object { ty, given }) => ty
                    .as_deref()
                    .and_then(|t| self.get(t))
                    .map(|t| {
                        t.input_fields
                            .iter()
                            .filter(|f| !given.contains(&f.name))
                            .map(|f| {
                                Item::new(ItemKind::InputField, &f.name, &f.type_text)
                                    .insert(format!("{}: ", f.name))
                                    .described(&f.description)
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            },
            Expect::Directive => sorted(
                self.directives
                    .iter()
                    .filter(|d| d.locations.iter().any(|l| l == walk.location))
                    .map(|d| {
                        let args: Vec<String> = d
                            .args
                            .iter()
                            .map(|a| format!("{}: {}", a.name, a.type_text))
                            .collect();
                        let detail = if args.is_empty() {
                            String::new()
                        } else {
                            format!("({})", args.join(", "))
                        };
                        Item::new(ItemKind::Directive, &d.name, detail).described(&d.description)
                    })
                    .collect(),
            ),
            Expect::Spread => {
                let parent = walk.parent();
                let mut items: Vec<Item> = fragments_of(query)
                    .into_iter()
                    .filter(|(_, on)| {
                        parent
                            .as_deref()
                            .is_none_or(|p| self.overlap(p, on) || self.get(on).is_none())
                    })
                    .map(|(name, on)| Item::new(ItemKind::Fragment, name, format!("on {on}")))
                    .collect();
                items = sorted(items);
                items.push(Item::new(ItemKind::Keyword, "on", "type condition").insert("on "));
                items
            }
            Expect::TypeCondition => {
                let parent = walk.parent().filter(|_| !walk.frames.is_empty());
                let names: Vec<String> =
                    match parent.as_deref().and_then(|p| self.get(p).map(|t| (p, t))) {
                        // Within a selection set: the types it can be.
                        Some((p, t)) => {
                            let mut names = vec![p.to_string()];
                            names.extend(t.possible_types.iter().cloned());
                            names.extend(t.interfaces.iter().cloned());
                            names.extend(
                                self.types
                                    .iter()
                                    .filter(|(n, x)| {
                                        x.kind != "OBJECT" && x.is_composite() && self.overlap(p, n)
                                    })
                                    .map(|(n, _)| n.clone()),
                            );
                            names.sort();
                            names.dedup();
                            names
                        }
                        None => self
                            .types
                            .iter()
                            .filter(|(n, t)| t.is_composite() && !n.starts_with("__"))
                            .map(|(n, _)| n.clone())
                            .collect(),
                    };
                sorted(
                    names
                        .into_iter()
                        .map(|n| {
                            let kind = self
                                .get(&n)
                                .map(|t| t.kind.to_lowercase())
                                .unwrap_or_default();
                            Item::new(ItemKind::Type, n, kind)
                        })
                        .collect(),
                )
            }
            Expect::VarType => sorted(
                self.types
                    .iter()
                    .filter(|(n, t)| t.is_input() && !n.starts_with("__"))
                    .map(|(n, t)| {
                        Item::new(ItemKind::Type, n, t.kind.to_lowercase())
                            .described(&t.description)
                    })
                    .collect(),
            ),
            Expect::Nothing => match walk.frames.last() {
                Some(Frame::Selection(Some(t))) => {
                    let mut items: Vec<Item> = self
                        .get(t)
                        .map(|ty| {
                            ty.fields
                                .iter()
                                .map(|f| {
                                    let args = if f.args.is_empty() {
                                        String::new()
                                    } else {
                                        format!("({})", f.args.join(", "))
                                    };
                                    let mut item = Item::new(
                                        ItemKind::Field,
                                        &f.name,
                                        format!("{args}: {}", f.type_text),
                                    )
                                    .described(&f.description);
                                    item.deprecated = f.deprecated;
                                    item
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    items = sorted(items);
                    // Meta-fields, when asked for.
                    if prefix.starts_with('_') {
                        items.push(Item::new(ItemKind::Field, "__typename", ": String!"));
                    }
                    items
                }
                Some(_) => Vec::new(),
                None => ["query", "mutation", "subscription", "fragment"]
                    .iter()
                    .map(|k| Item::new(ItemKind::Keyword, *k, "").insert(format!("{k} ")))
                    .collect(),
            },
            _ => Vec::new(),
        }
    }

    /// The fields that fit at byte `cursor` of `query` (completion's
    /// fields), and where the word being typed starts.
    pub fn complete(&self, query: &str, cursor: usize) -> (usize, Vec<Item>) {
        let c = self.completions(query, cursor);
        (c.start, c.items)
    }
}

/// Completion in the variables' JSON: the variables the operation at
/// `query_cursor` (or the first) declares and the JSON does not have
/// yet, where a key goes; `insert` writes the key and its colon.
pub fn variables_completion(query: &str, json: &str, cursor: usize) -> Completion {
    let mut cursor = cursor.min(json.len());
    while !json.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let before = &json[..cursor];
    let word = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    let quoted = before[..word].ends_with('"');
    let key_start = if quoted { word - 1 } else { word };
    // Depth and strings up to the key.
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut last = None;
    for c in before[..key_start].chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
                last = Some('"');
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => {
                depth += 1;
                last = Some(c);
            }
            '}' | ']' => {
                depth -= 1;
                last = Some(c);
            }
            c if c.is_whitespace() => {}
            c => last = Some(c),
        }
    }
    let at_key = !in_string && depth == 1 && matches!(last, Some('{' | ','));
    let empty = json.trim().is_empty();
    if !(at_key || empty) {
        return Completion {
            start: word,
            items: Vec::new(),
        };
    }
    let present: BTreeSet<String> = serde_json::from_str::<Json>(json)
        .ok()
        .and_then(|v| v.as_object().map(|o| o.keys().cloned().collect()))
        .unwrap_or_else(|| {
            // Not JSON yet: the keys written so far.
            let mut keys = BTreeSet::new();
            let mut rest = json;
            while let Some(i) = rest.find('"') {
                let after = &rest[i + 1..];
                let Some(j) = after.find('"') else { break };
                if after[j + 1..].trim_start().starts_with(':') {
                    keys.insert(after[..j].to_string());
                }
                rest = &after[j + 1..];
            }
            keys
        });
    let prefix = &before[word..];
    let items = declared_variables(query, None)
        .into_iter()
        .filter(|(name, _)| !present.contains(name) || name == prefix)
        .filter(|(name, _)| matches_prefix(name, prefix))
        .map(|(name, ty)| {
            let insert = if empty {
                format!("{{\n  \"{name}\": ")
            } else if quoted {
                format!("{name}\": ")
            } else {
                format!("\"{name}\": ")
            };
            Item::new(ItemKind::Variable, name, ty).insert(insert)
        })
        .collect();
    Completion { start: word, items }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn schema() -> Schema {
        crate::testing::graphql_introspection()
    }

    /// A schema with enums, inputs, interfaces, unions and a directive.
    pub(crate) const SDL: &str = r#"
"""The root"""
type Query {
  user(id: ID!): User
  "Everyone"
  users(role: Role, filter: UserFilter, first: Int = 10): [User!]!
  search(text: String!): [SearchResult!]!
  node(id: ID!): Node
}
type Mutation { createUser(input: NewUser!): User }
interface Node { id: ID! }
type User implements Node {
  id: ID!
  name: String
  email: String @deprecated(reason: "no")
  role: Role!
  posts: [Post!]!
}
type Post implements Node { id: ID! title: String }
union SearchResult = User | Post
enum Role { ADMIN EDITOR VIEWER @deprecated }
input UserFilter { name: String, role: Role, active: Boolean! = true, tags: [String!] }
input NewUser { name: String! role: Role = VIEWER }
directive @cached(ttl: Int!) on FIELD | QUERY
"#;

    fn sdl() -> Schema {
        Schema::from_sdl(SDL).unwrap()
    }

    fn labels(s: &Schema, query: &str) -> Vec<String> {
        let at = query.find('|').unwrap();
        let text = query.replace('|', "");
        s.completions(&text, at)
            .items
            .iter()
            .map(|i| i.label.clone())
            .collect()
    }

    fn problems(s: &Schema, query: &str) -> Vec<String> {
        s.validate(query).into_iter().map(|d| d.message).collect()
    }

    #[test]
    fn introspection_is_read() {
        let s = schema();
        assert_eq!(s.query.as_deref(), Some("Query"));
        let user = &s.types["Query"]
            .fields
            .iter()
            .find(|f| f.name == "user")
            .unwrap();
        assert_eq!(user.type_text, "User");
        assert_eq!(user.args, ["id: ID!"]);
        assert!(user.arguments[0].required());
        let users = &s.types["Query"]
            .fields
            .iter()
            .find(|f| f.name == "users")
            .unwrap();
        assert_eq!(
            (users.type_text.as_str(), users.type_name.as_str()),
            ("[User!]!", "User")
        );
        // The built-ins are there without the server listing them.
        assert!(s.directive("include").is_some());
        assert!(s.get("Boolean").is_some());
        // As written to a file (`{"__schema": …}`) too.
        let json = crate::testing::graphql_introspection_json();
        let file = serde_json::to_string(&json["data"]).unwrap();
        assert_eq!(Schema::load(&file).unwrap().types.len(), s.types.len());
    }

    #[test]
    fn sdl_is_read() {
        let s = sdl();
        assert_eq!(s.query.as_deref(), Some("Query"));
        assert_eq!(s.mutation.as_deref(), Some("Mutation"));
        assert_eq!(s.types["Query"].description, "The root");
        let users = s.field("Query", "users").unwrap();
        assert_eq!(users.description, "Everyone");
        assert_eq!(
            users.args,
            ["role: Role", "filter: UserFilter", "first: Int"]
        );
        assert_eq!(users.arguments[2].default.as_deref(), Some("10"));
        assert!(s.field("User", "email").unwrap().deprecated);
        assert_eq!(s.types["SearchResult"].possible_types, ["Post", "User"]);
        assert_eq!(s.types["Node"].possible_types, ["Post", "User"]);
        assert_eq!(s.types["Role"].enum_values.len(), 3);
        assert!(s.types["Role"].enum_values[2].deprecated);
        assert_eq!(
            s.types["UserFilter"].input_fields[2].default.as_deref(),
            Some("true")
        );
        assert_eq!(s.directive("cached").unwrap().locations, ["FIELD", "QUERY"]);
        assert!(Schema::load(SDL).is_ok());
        assert!(Schema::from_sdl("type {")
            .unwrap_err()
            .contains("Expected Name"));
    }

    #[test]
    fn completion_follows_the_selection_sets() {
        let s = schema();
        assert_eq!(labels(&s, "{ |"), ["user", "users"]);
        assert_eq!(labels(&s, "query Q { us|"), ["user", "users"]);
        assert_eq!(
            labels(&s, "{ user(id: \"1\") { |"),
            ["email", "id", "name", "posts"]
        );
        assert_eq!(labels(&s, "{ users { posts { t| } }"), ["title"]);
        assert_eq!(labels(&s, "{ me: user(id: 1) { posts { |"), ["id", "title"]);
        assert_eq!(labels(&s, "mutation { |"), ["createUser"]);
        assert_eq!(labels(&s, "{ user(id: 1) { ... on User { na|"), ["name"]);
        assert_eq!(labels(&s, "fragment F on Post { |"), ["id", "title"]);
        assert_eq!(labels(&s, "{ user(id: 1) { id } |"), ["user", "users"]);
        // # comments and strings do not count.
        assert_eq!(
            labels(&s, "{ # { \n user(id: \"{\") { |"),
            ["email", "id", "name", "posts"]
        );
        assert!(labels(&s, "{ nothing { |").is_empty());
        assert_eq!(labels(&s, "{ user(id: 1) { __|"), ["__typename"]);
        assert_eq!(
            labels(&s, "|"),
            ["query", "mutation", "subscription", "fragment"]
        );
        // The item says the type and the arguments.
        let c = s.completions("{ u", 3);
        assert_eq!(c.start, 2);
        assert_eq!(c.items[0].detail, "(id: ID!): User");
    }

    #[test]
    fn completion_of_arguments_values_variables_and_directives() {
        let s = sdl();
        // Arguments, with types; the ones given are not offered again.
        assert_eq!(labels(&s, "{ users(|"), ["role", "filter", "first"]);
        assert_eq!(labels(&s, "{ users(first: 2, |"), ["role", "filter"]);
        let c = s.completions("{ users(", 8);
        assert_eq!(
            (c.items[0].insert.as_str(), c.items[0].detail.as_str()),
            ("role: ", "Role")
        );
        // Enum values, then null and the variables.
        assert_eq!(
            labels(&s, "query Q($r: Role) { users(role: |"),
            ["ADMIN", "EDITOR", "VIEWER", "null", "$r"]
        );
        assert_eq!(labels(&s, "{ users(role: AD|"), ["ADMIN"]);
        // A Boolean; an input object's fields, then their values.
        assert_eq!(
            labels(&s, "{ users(filter: { |"),
            ["name", "role", "active", "tags"]
        );
        assert_eq!(
            labels(&s, "{ users(filter: { name: \"a\", |"),
            ["role", "active", "tags"]
        );
        assert_eq!(labels(&s, "{ users(filter: { active: |"), ["true", "false"]);
        assert_eq!(labels(&s, "{ users(filter: { role: E|"), ["EDITOR"]);
        // A list's items: `[String!]` takes no null.
        assert!(labels(&s, "{ users(filter: { tags: [|").is_empty());
        // Variables after `$`: the operation's.
        assert_eq!(
            labels(&s, "query Q($id: ID!, $f: UserFilter) { user(id: $|"),
            ["id", "f"]
        );
        // Variable types: input types.
        assert_eq!(
            labels(&s, "query Q($r: |"),
            [
                "Boolean",
                "Float",
                "ID",
                "Int",
                "NewUser",
                "Role",
                "String",
                "UserFilter"
            ]
        );
        // Directives where they may go, and their arguments.
        assert_eq!(labels(&s, "{ users @|"), ["cached", "include", "skip"]);
        assert_eq!(labels(&s, "query Q @|"), ["cached"]);
        assert_eq!(labels(&s, "{ users @include(|"), ["if"]);
        assert_eq!(labels(&s, "{ users @include(if: |"), ["true", "false"]);
        assert_eq!(labels(&s, "{ ... @|"), ["include", "skip"]);
        // Fragments and type conditions.
        assert_eq!(
            labels(&s, "{ search(text: \"a\") { ... on |"),
            ["Node", "Post", "SearchResult", "User"]
        );
        assert_eq!(
            labels(&s, "fragment U on User { id } { search(text: \"a\") { ...|"),
            ["U", "on"]
        );
        assert_eq!(labels(&s, "{ node(id: 1) { ... on Post { t|"), ["title"]);
        // Deprecated last.
        assert_eq!(
            labels(&s, "{ user(id: 1) { |"),
            ["id", "name", "posts", "role", "email"]
        );
        // Nothing in a string.
        assert!(labels(&s, "{ users(filter: { name: \"a|").is_empty());
    }

    #[test]
    fn validation_says_what_graphql_says() {
        let s = sdl();
        // The comparison with graphql-js itself, case by case, is
        // tests/graphql_js.rs; here, what the IDE adds.
        assert!(problems(&s, "{ users { id } }").is_empty());
        // A schema without subscriptions says so (graphql-js 17's rule).
        assert_eq!(
            problems(&s, "subscription { x }"),
            ["Schema is not configured to execute subscription operation."]
        );
        // The first syntax error alone, where it is.
        let d = s.validate("{ users { id }");
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].message, "Syntax Error: Expected Name, found <EOF>.");
        assert_eq!(d[0].start, 14);
        let d = s.validate("{ users(first: ) { id } }");
        assert_eq!(d[0].message, "Syntax Error: Unexpected \")\".");
        assert_eq!(&"{ users(first: ) { id } }"[d[0].start..d[0].end], ")");
        // Where: the field's name.
        let q = "{ users { nope } }";
        let d = s.validate(q);
        assert_eq!(&q[d[0].start..d[0].end], "nope");
        assert_eq!(syntax_error("{ a"), s.validate("{ a").pop());
        assert!(s.validate("  ").is_empty());
    }

    #[test]
    fn the_variables_are_checked_against_their_types() {
        let s = sdl();
        let query = "query Q($id: ID!, $f: UserFilter) { user(id: $id) { id } }";
        let at = |json: &str| -> Vec<(String, String)> {
            s.validate_variables(query, json)
                .into_iter()
                .map(|d| (json[d.start..d.end].to_string(), d.message))
                .collect()
        };
        // Each problem under its variable: the key and its value.
        let json = "{\n  \"id\": \"1\",\n  \"f\": { \"active\": 3 }\n}";
        assert_eq!(
            at(json),
            [(
                "\"f\": { \"active\": 3 }".to_string(),
                "Variable \"$f\" got invalid value 3 at \"f.active\"; Boolean cannot represent a non boolean value: 3".to_string()
            )]
        );
        // A missing one: the whole text.
        let missing = s.validate_variables(query, "{}");
        assert_eq!(
            missing[0].message,
            "Variable \"$id\" of required type \"ID!\" was not provided."
        );
        assert_eq!((missing[0].start, missing[0].end), (0, 2));
        // Nothing to say of an empty text when nothing is required, nor
        // of `{{variables}}` replaced before sending.
        assert!(s
            .validate_variables("query Q($f: UserFilter) { users { id } }", " ")
            .is_empty());
        assert!(s.validate_variables(query, "{\"id\": {{id}}}").is_empty());
        // JSON that is not: where it breaks.
        let d = s.validate_variables(query, "{\"id\": 1,}");
        assert_eq!(d.len(), 1);
        assert!(d[0].message.starts_with("The variables are not JSON"));
        assert_eq!(d[0].start, 9);
        assert!(s.validate_variables(query, "[1]")[0]
            .message
            .starts_with("Variables must be provided as an Object"));
    }

    #[test]
    fn the_variables_json_completes_the_declared_ones() {
        let query = "query Q($id: ID!, $filter: UserFilter) { user(id: $id) { id } }";
        assert_eq!(
            declared_variables(query, None),
            [
                ("id".to_string(), "ID!".to_string()),
                ("filter".to_string(), "UserFilter".to_string())
            ]
        );
        let names = |json: &str| -> Vec<(String, String)> {
            let at = json.find('|').unwrap();
            let text = json.replace('|', "");
            variables_completion(query, &text, at)
                .items
                .into_iter()
                .map(|i| (i.label, i.insert))
                .collect()
        };
        assert_eq!(
            names("{\n  |"),
            [
                ("id".to_string(), "\"id\": ".to_string()),
                ("filter".to_string(), "\"filter\": ".to_string())
            ]
        );
        assert_eq!(
            names("{\"|"),
            [
                ("id".to_string(), "id\": ".to_string()),
                ("filter".to_string(), "filter\": ".to_string())
            ]
        );
        assert_eq!(
            names("{\"id\": 1, \"f|"),
            [("filter".to_string(), "filter\": ".to_string())]
        );
        // Not in a value, not in a nested object.
        assert!(names("{\"id\": |").is_empty());
        assert!(names("{\"filter\": {\"|").is_empty());
        assert_eq!(names("|")[0].1, "{\n  \"id\": ");
    }
}
