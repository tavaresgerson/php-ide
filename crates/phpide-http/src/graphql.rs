//! GraphQL (20, L-31): the schema — read by introspection, or from a file
//! of SDL or introspection JSON, as Bruno takes it —, a parser of queries
//! and their validation against the schema (graphql-js's rules and
//! messages: unknown fields, arguments, types, fragments and directives,
//! literals of the wrong type, missing required arguments, undeclared
//! and unused variables…), and completion at the cursor: fields with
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
            },
            Directive {
                name: "skip".into(),
                description: "Directs the executor to skip this field or fragment when the `if` argument is true.".into(),
                locations: vec!["FIELD".into(), "FRAGMENT_SPREAD".into(), "INLINE_FRAGMENT".into()],
                args: vec![InputValue {
                    description: "Skipped when true.".into(),
                    ..boolean("if")
                }],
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
    Str(String),
    Bool(bool),
    Null,
    Enum(String),
    List(Vec<Val>),
    Object(Vec<(String, usize, usize, Val)>),
}

#[derive(Debug, Clone, PartialEq)]
struct Val {
    kind: ValueKind,
    start: usize,
    end: usize,
}

impl Val {
    /// graphql-js's `print` of the value.
    fn print(&self) -> String {
        match &self.kind {
            ValueKind::Variable(n) => format!("${n}"),
            ValueKind::Int(n) | ValueKind::Float(n) | ValueKind::Enum(n) => n.clone(),
            ValueKind::Str(s) => serde_json::to_string(s).unwrap_or_default(),
            ValueKind::Bool(b) => b.to_string(),
            ValueKind::Null => "null".into(),
            ValueKind::List(items) => format!(
                "[{}]",
                items.iter().map(Val::print).collect::<Vec<_>>().join(", ")
            ),
            ValueKind::Object(fields) => format!(
                "{{ {} }}",
                fields
                    .iter()
                    .map(|(n, _, _, v)| format!("{n}: {}", v.print()))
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
enum Selection {
    Field {
        alias: Option<String>,
        name: String,
        start: usize,
        end: usize,
        args: Vec<Arg>,
        directives: Vec<DirectiveUse>,
        selection: Option<Vec<Selection>>,
    },
    Spread {
        name: String,
        start: usize,
        end: usize,
        directives: Vec<DirectiveUse>,
    },
    Inline {
        on: Option<(String, usize, usize)>,
        directives: Vec<DirectiveUse>,
        selection: Vec<Selection>,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct VarDef {
    name: String,
    start: usize,
    end: usize,
    ty: TypeRef,
    ty_start: usize,
    ty_end: usize,
    default: Option<Val>,
}

#[derive(Debug, Clone, PartialEq)]
struct Operation {
    kind: String,
    name: Option<String>,
    start: usize,
    end: usize,
    vars: Vec<VarDef>,
    directives: Vec<DirectiveUse>,
    selection: Vec<Selection>,
}

#[derive(Debug, Clone, PartialEq)]
struct Fragment {
    name: String,
    start: usize,
    end: usize,
    on: (String, usize, usize),
    directives: Vec<DirectiveUse>,
    selection: Vec<Selection>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Document {
    operations: Vec<Operation>,
    fragments: Vec<Fragment>,
}

/// A parser in graphql-js's terms: the first syntax error ends it.
struct Parser {
    toks: Vec<Token>,
    i: usize,
}

type Parsed<T> = Result<T, Diagnostic>;

impl Parser {
    fn peek(&self) -> &Token {
        &self.toks[self.i.min(self.toks.len() - 1)]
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

    fn document(&mut self) -> Parsed<Document> {
        let mut doc = Document::default();
        if self.peek().tok == Tok::Eof {
            let t = self.peek();
            return Err(diag(
                t.start,
                t.end,
                "Syntax Error: Unexpected <EOF>.".to_string(),
            ));
        }
        while self.peek().tok != Tok::Eof {
            if self.is('{') {
                let start = self.peek().start;
                let selection = self.selection_set()?;
                doc.operations.push(Operation {
                    kind: "query".into(),
                    name: None,
                    start,
                    end: start + 1,
                    vars: Vec::new(),
                    directives: Vec::new(),
                    selection,
                });
            } else if self.keyword("query")
                || self.keyword("mutation")
                || self.keyword("subscription")
            {
                let (kind, start, end) = self.name()?;
                let name = match self.peek().tok {
                    Tok::Name(_) => Some(self.name()?),
                    _ => None,
                };
                let vars = self.var_defs()?;
                let directives = self.directives(false)?;
                let selection = self.selection_set()?;
                let (start, end) = name.as_ref().map_or((start, end), |n| (n.1, n.2));
                doc.operations.push(Operation {
                    kind,
                    name: name.map(|n| n.0),
                    start,
                    end,
                    vars,
                    directives,
                    selection,
                });
            } else if self.keyword("fragment") {
                self.bump();
                let (name, start, end) = self.name()?;
                if name == "on" {
                    return Err(diag(start, end, "Syntax Error: Unexpected Name \"on\"."));
                }
                if !self.keyword("on") {
                    let t = self.peek();
                    return Err(diag(
                        t.start,
                        t.end,
                        format!("Syntax Error: Expected \"on\", found {}.", t.describe()),
                    ));
                }
                self.bump();
                let on = self.name()?;
                let directives = self.directives(false)?;
                let selection = self.selection_set()?;
                doc.fragments.push(Fragment {
                    name,
                    start,
                    end,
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
            let ty = self.type_ref()?;
            let ty_end = self.toks[self.i.saturating_sub(1)].end;
            let default = if self.eat('=') {
                Some(self.value(true)?)
            } else {
                None
            };
            self.directives(true)?;
            vars.push(VarDef {
                name,
                start: dollar.start,
                end,
                ty,
                ty_start,
                ty_end,
                default,
            });
            if self.eat(')') {
                break;
            }
        }
        Ok(vars)
    }

    fn type_ref(&mut self) -> Parsed<TypeRef> {
        let ty = if self.eat('[') {
            let inner = self.type_ref()?;
            self.expect(']')?;
            TypeRef::List(Box::new(inner))
        } else {
            TypeRef::Named(self.name()?.0)
        };
        Ok(if self.eat('!') {
            TypeRef::NonNull(Box::new(ty))
        } else {
            ty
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
                    fields.push((name, start, end, value));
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
            Tok::Str(s) => ValueKind::Str(s.clone()),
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

    fn selection_set(&mut self) -> Parsed<Vec<Selection>> {
        self.expect('{')?;
        let mut out = Vec::new();
        loop {
            out.push(self.selection()?);
            if self.eat('}') {
                break;
            }
        }
        Ok(out)
    }

    fn selection(&mut self) -> Parsed<Selection> {
        if self.peek().tok == Tok::Spread {
            self.bump();
            if self.keyword("on") {
                self.bump();
                let on = self.name()?;
                let directives = self.directives(false)?;
                let selection = self.selection_set()?;
                return Ok(Selection::Inline {
                    on: Some(on),
                    directives,
                    selection,
                });
            }
            if let Tok::Name(_) = self.peek().tok {
                let (name, start, end) = self.name()?;
                let directives = self.directives(false)?;
                return Ok(Selection::Spread {
                    name,
                    start,
                    end,
                    directives,
                });
            }
            let directives = self.directives(false)?;
            let selection = self.selection_set()?;
            return Ok(Selection::Inline {
                on: None,
                directives,
                selection,
            });
        }
        let (first, start, end) = self.name()?;
        let (alias, name, start, end) = if self.eat(':') {
            let (name, s, e) = self.name()?;
            (Some(first), name, s, e)
        } else {
            (None, first, start, end)
        };
        let args = self.arguments(false)?;
        let directives = self.directives(false)?;
        let selection = if self.is('{') {
            Some(self.selection_set()?)
        } else {
            None
        };
        Ok(Selection::Field {
            alias,
            name,
            start,
            end,
            args,
            directives,
            selection,
        })
    }
}

fn parse(query: &str) -> Parsed<Document> {
    let (toks, error) = lex(query);
    if let Some(e) = error {
        return Err(e);
    }
    Parser { toks, i: 0 }.document()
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

    /// Directives on a definition; whether `@deprecated` is among them.
    fn sdl_directives(&mut self) -> Parsed<bool> {
        Ok(self
            .directives(true)?
            .iter()
            .any(|d| d.name == "deprecated"))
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
            let deprecated = self.sdl_directives()?;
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
            let description = self.description();
            let extend = if self.keyword("extend") {
                self.bump();
                true
            } else {
                false
            };
            let (word, start, end) = self.name()?;
            match word.as_str() {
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
                }
                "scalar" => {
                    let (name, _, _) = self.name()?;
                    self.sdl_directives()?;
                    let t = schema.types.entry(name).or_default();
                    t.kind = "SCALAR".into();
                    if !extend {
                        t.description = description;
                    }
                }
                "type" | "interface" => {
                    let (name, _, _) = self.name()?;
                    let interfaces = self.implements()?;
                    self.sdl_directives()?;
                    let fields = self.sdl_fields()?;
                    let t = schema.types.entry(name).or_default();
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
                    let t = schema.types.entry(name).or_default();
                    t.kind = "UNION".into();
                    if !extend {
                        t.description = description;
                    }
                    t.possible_types.extend(members);
                }
                "enum" => {
                    let (name, _, _) = self.name()?;
                    self.sdl_directives()?;
                    let mut values = Vec::new();
                    if self.eat('{') {
                        while !self.eat('}') {
                            let description = self.description();
                            let (value, _, _) = self.name()?;
                            let deprecated = self.sdl_directives()?;
                            values.push(EnumValue {
                                name: value,
                                description,
                                deprecated,
                            });
                        }
                    }
                    let t = schema.types.entry(name).or_default();
                    t.kind = "ENUM".into();
                    if !extend {
                        t.description = description;
                    }
                    t.enum_values.extend(values);
                }
                "input" => {
                    let (name, _, _) = self.name()?;
                    self.sdl_directives()?;
                    let fields = if self.eat('{') {
                        self.input_values('}')?
                    } else {
                        Vec::new()
                    };
                    let t = schema.types.entry(name).or_default();
                    t.kind = "INPUT_OBJECT".into();
                    if !extend {
                        t.description = description;
                    }
                    t.input_fields.extend(fields);
                }
                "directive" => {
                    self.expect('@')?;
                    let (name, _, _) = self.name()?;
                    let args = if self.eat('(') {
                        self.input_values(')')?
                    } else {
                        Vec::new()
                    };
                    if self.keyword("repeatable") {
                        self.bump();
                    }
                    if !self.keyword("on") {
                        let t = self.peek();
                        return Err(diag(
                            t.start,
                            t.end,
                            format!("Syntax Error: Expected \"on\", found {}.", t.describe()),
                        ));
                    }
                    self.bump();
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
                        name,
                        description,
                        locations,
                        args,
                    });
                }
                _ => {
                    return Err(diag(
                        start,
                        end,
                        format!("Syntax Error: Unexpected Name \"{word}\"."),
                    ))
                }
            }
        }
        Ok(schema)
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
        let mut schema = Parser { toks, i: 0 }.sdl().map_err(at)?;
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

/// A variable used where a value of `expected` goes.
struct Usage {
    name: String,
    start: usize,
    end: usize,
    expected: Option<TypeRef>,
    /// The argument there has a default.
    location_default: bool,
}

struct Validator<'a> {
    schema: &'a Schema,
    doc: &'a Document,
    out: Vec<Diagnostic>,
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

impl Validator<'_> {
    fn push(&mut self, start: usize, end: usize, message: String) {
        self.out.push(diag(start, end, message));
    }

    fn run(&mut self) {
        let schema = self.schema;
        let doc = self.doc;
        // Operations' names, the anonymous one alone.
        let mut seen = BTreeSet::new();
        for op in &doc.operations {
            match &op.name {
                Some(name) if !seen.insert(name.clone()) => self.push(
                    op.start,
                    op.end,
                    format!("There can be only one operation named \"{name}\"."),
                ),
                None if doc.operations.len() > 1 => self.push(
                    op.start,
                    op.end,
                    "This anonymous operation must be the only defined operation.".into(),
                ),
                _ => {}
            }
        }
        // Fragments: their types, and that something spreads them.
        let mut spread: BTreeSet<String> = BTreeSet::new();
        for op in &doc.operations {
            self.spreads(&op.selection, &mut spread);
        }
        let mut seen = BTreeSet::new();
        for f in &doc.fragments {
            if !seen.insert(f.name.clone()) {
                self.push(
                    f.start,
                    f.end,
                    format!("There can be only one fragment named \"{}\".", f.name),
                );
            }
            if !spread.contains(&f.name) {
                self.push(
                    f.start,
                    f.end,
                    format!("Fragment \"{}\" is never used.", f.name),
                );
            }
            let (on, s, e) = &f.on;
            match schema.get(on) {
                None => self.push(
                    *s,
                    *e,
                    format!(
                        "Unknown type \"{on}\".{}",
                        did_you_mean(None, &suggestion_list(on, &schema.type_names()))
                    ),
                ),
                Some(t) if !t.is_composite() => self.push(
                    *s,
                    *e,
                    format!(
                        "Fragment \"{}\" cannot condition on non composite type \"{on}\".",
                        f.name
                    ),
                ),
                Some(_) => {
                    self.directives(&f.directives, "FRAGMENT_DEFINITION", true, &mut Vec::new());
                    let mut usages = Vec::new();
                    self.selection(on, &f.selection, true, &mut usages, &mut BTreeSet::new());
                }
            }
        }
        for op in &doc.operations {
            self.operation(op);
        }
        self.out.sort_by_key(|d| (d.start, d.end));
        self.out.dedup();
    }

    /// The fragments `selection` spreads, and theirs.
    fn spreads(&self, selection: &[Selection], out: &mut BTreeSet<String>) {
        let doc = self.doc;
        for s in selection {
            match s {
                Selection::Field {
                    selection: Some(inner),
                    ..
                } => self.spreads(inner, out),
                Selection::Field { .. } => {}
                Selection::Inline { selection, .. } => self.spreads(selection, out),
                Selection::Spread { name, .. } => {
                    if out.insert(name.clone()) {
                        if let Some(f) = doc.fragments.iter().find(|f| &f.name == name) {
                            self.spreads(&f.selection, out);
                        }
                    }
                }
            }
        }
    }

    fn operation(&mut self, op: &Operation) {
        let schema = self.schema;
        let location = op.kind.to_uppercase();
        let root = schema.root(&op.kind).map(str::to_string);
        let mut usages = Vec::new();
        let mut names = BTreeSet::new();
        for v in &op.vars {
            if !names.insert(v.name.clone()) {
                self.push(
                    v.start,
                    v.end,
                    format!("There can be only one variable named \"${}\".", v.name),
                );
            }
            match schema.get(v.ty.name()) {
                None => self.push(
                    v.ty_start,
                    v.ty_end,
                    format!(
                        "Unknown type \"{}\".{}",
                        v.ty.name(),
                        did_you_mean(None, &suggestion_list(v.ty.name(), &schema.type_names()))
                    ),
                ),
                Some(t) if !t.is_input() => self.push(
                    v.ty_start,
                    v.ty_end,
                    format!(
                        "Variable \"${}\" cannot be non-input type \"{}\".",
                        v.name, v.ty
                    ),
                ),
                Some(_) => {
                    if let Some(default) = &v.default {
                        self.value(default, &v.ty, true, &mut Vec::new());
                    }
                }
            }
        }
        self.directives(&op.directives, &location, true, &mut usages);
        match &root {
            Some(root) => {
                let mut visited = BTreeSet::new();
                self.selection(root, &op.selection, true, &mut usages, &mut visited);
            }
            None => self.push(
                op.start,
                op.end,
                format!("Schema is not configured to execute {} operation.", op.kind),
            ),
        }
        // Variables: defined, used, in places of their type.
        let of_operation = match &op.name {
            Some(name) => format!(" by operation \"{name}\""),
            None => String::new(),
        };
        for u in &usages {
            match op.vars.iter().find(|v| v.name == u.name) {
                None => self.push(
                    u.start,
                    u.end,
                    format!("Variable \"${}\" is not defined{of_operation}.", u.name),
                ),
                Some(v) => {
                    let Some(expected) = &u.expected else {
                        continue;
                    };
                    let default = v
                        .default
                        .as_ref()
                        .is_some_and(|d| d.kind != ValueKind::Null);
                    let ok = if expected.non_null() && !v.ty.non_null() {
                        (default || u.location_default) && subtype(&v.ty, expected.nullable())
                    } else {
                        subtype(&v.ty, expected)
                    };
                    if !ok {
                        self.push(
                            u.start,
                            u.end,
                            format!(
                                "Variable \"${}\" of type \"{}\" used in position expecting type \"{expected}\".",
                                u.name, v.ty
                            ),
                        );
                    }
                }
            }
        }
        let in_operation = match &op.name {
            Some(name) => format!(" in operation \"{name}\""),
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
    }

    /// `report`: report problems (a fragment's are reported once, where it
    /// is defined; its variables count in every operation that spreads it).
    fn selection(
        &mut self,
        parent: &str,
        selection: &[Selection],
        report: bool,
        usages: &mut Vec<Usage>,
        visited: &mut BTreeSet<String>,
    ) {
        let schema = self.schema;
        let doc = self.doc;
        for s in selection {
            match s {
                Selection::Field {
                    name,
                    start,
                    end,
                    args,
                    directives,
                    selection,
                    ..
                } => {
                    self.directives(directives, "FIELD", report, usages);
                    let Some(field) = schema.field(parent, name) else {
                        if report {
                            let types = schema.types_with_field(parent, name);
                            let suggestion = if types.is_empty() {
                                let fields: Vec<String> = schema
                                    .get(parent)
                                    .filter(|t| matches!(t.kind.as_str(), "OBJECT" | "INTERFACE"))
                                    .map(|t| t.fields.iter().map(|f| f.name.clone()).collect())
                                    .unwrap_or_default();
                                did_you_mean(None, &suggestion_list(name, &fields))
                            } else {
                                did_you_mean(Some("to use an inline fragment on"), &types)
                            };
                            self.push(
                                *start,
                                *end,
                                format!(
                                    "Cannot query field \"{name}\" on type \"{parent}\".{suggestion}"
                                ),
                            );
                        }
                        for a in args {
                            self.value_usages(&a.value, usages);
                        }
                        continue;
                    };
                    for a in args {
                        match field.arguments.iter().find(|d| d.name == a.name) {
                            Some(def) => {
                                let before = usages.len();
                                self.value(&a.value, &type_of(def), report, usages);
                                for u in &mut usages[before..] {
                                    if u.start == a.value.start {
                                        u.location_default = def.default.is_some();
                                    }
                                }
                            }
                            None => {
                                if report {
                                    let known: Vec<String> =
                                        field.arguments.iter().map(|d| d.name.clone()).collect();
                                    self.push(
                                        a.start,
                                        a.end,
                                        format!(
                                            "Unknown argument \"{}\" on field \"{parent}.{name}\".{}",
                                            a.name,
                                            did_you_mean(None, &suggestion_list(&a.name, &known))
                                        ),
                                    );
                                }
                                self.value_usages(&a.value, usages);
                            }
                        }
                    }
                    if report {
                        for def in field.arguments.iter().filter(|d| d.required()) {
                            if !args.iter().any(|a| a.name == def.name) {
                                self.push(
                                    *start,
                                    *end,
                                    format!(
                                        "Field \"{name}\" argument \"{}\" of type \"{}\" is required, but it was not provided.",
                                        def.name, def.type_text
                                    ),
                                );
                            }
                        }
                    }
                    let composite = self
                        .schema
                        .get(&field.type_name)
                        .is_some_and(Type::is_composite);
                    match selection {
                        Some(inner) if composite => {
                            self.selection(&field.type_name, inner, report, usages, visited)
                        }
                        Some(_) => {
                            if report {
                                self.push(
                                    *start,
                                    *end,
                                    format!(
                                        "Field \"{name}\" must not have a selection since type \"{}\" has no subfields.",
                                        field.type_text
                                    ),
                                );
                            }
                        }
                        None if composite && report => self.push(
                            *start,
                            *end,
                            format!(
                                "Field \"{name}\" of type \"{}\" must have a selection of subfields. Did you mean \"{name} {{ ... }}\"?",
                                field.type_text
                            ),
                        ),
                        None => {}
                    }
                }
                Selection::Spread {
                    name,
                    start,
                    end,
                    directives,
                } => {
                    self.directives(directives, "FRAGMENT_SPREAD", report, usages);
                    let Some(f) = doc.fragments.iter().find(|f| &f.name == name) else {
                        if report {
                            self.push(*start, *end, format!("Unknown fragment \"{name}\"."));
                        }
                        continue;
                    };
                    let on = f.on.0.clone();
                    if report
                        && schema.get(&on).is_some_and(Type::is_composite)
                        && !schema.overlap(parent, &on)
                    {
                        self.push(
                            *start,
                            *end,
                            format!(
                                "Fragment \"{name}\" cannot be spread here as objects of type \"{parent}\" can never be of type \"{on}\"."
                            ),
                        );
                    }
                    if visited.insert(name.clone()) {
                        let inner = f.selection.clone();
                        if schema.get(&on).is_some_and(Type::is_composite) {
                            // Its problems are reported where it is defined.
                            self.selection(&on, &inner, false, usages, visited);
                        }
                    }
                }
                Selection::Inline {
                    on,
                    directives,
                    selection,
                } => {
                    self.directives(directives, "INLINE_FRAGMENT", report, usages);
                    let ty = match on {
                        Some((on, s, e)) => match schema.get(on) {
                            None => {
                                if report {
                                    let names = schema.type_names();
                                    self.push(
                                        *s,
                                        *e,
                                        format!(
                                            "Unknown type \"{on}\".{}",
                                            did_you_mean(None, &suggestion_list(on, &names))
                                        ),
                                    );
                                }
                                continue;
                            }
                            Some(t) if !t.is_composite() => {
                                if report {
                                    self.push(
                                        *s,
                                        *e,
                                        format!(
                                            "Fragment cannot condition on non composite type \"{on}\"."
                                        ),
                                    );
                                }
                                continue;
                            }
                            Some(_) => {
                                if report && !schema.overlap(parent, on) {
                                    self.push(
                                        *s,
                                        *e,
                                        format!(
                                            "Fragment cannot be spread here as objects of type \"{parent}\" can never be of type \"{on}\"."
                                        ),
                                    );
                                }
                                on.clone()
                            }
                        },
                        None => parent.to_string(),
                    };
                    self.selection(&ty, selection, report, usages, visited);
                }
            }
        }
    }

    fn directives(
        &mut self,
        list: &[DirectiveUse],
        location: &str,
        report: bool,
        usages: &mut Vec<Usage>,
    ) {
        let schema = self.schema;
        for d in list {
            let Some(def) = schema.directive(&d.name).cloned() else {
                if report {
                    self.push(
                        d.start,
                        d.end,
                        format!("Unknown directive \"@{}\".", d.name),
                    );
                }
                for a in &d.args {
                    self.value_usages(&a.value, usages);
                }
                continue;
            };
            if report && !def.locations.iter().any(|l| l == location) {
                self.push(
                    d.start,
                    d.end,
                    format!("Directive \"@{}\" may not be used on {location}.", d.name),
                );
            }
            for a in &d.args {
                match def.args.iter().find(|x| x.name == a.name) {
                    Some(x) => self.value(&a.value, &type_of(x), report, usages),
                    None => {
                        if report {
                            let known: Vec<String> =
                                def.args.iter().map(|x| x.name.clone()).collect();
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
                        self.value_usages(&a.value, usages);
                    }
                }
            }
            if report {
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
    }

    /// The variables in a value of no known type.
    fn value_usages(&mut self, v: &Val, usages: &mut Vec<Usage>) {
        match &v.kind {
            ValueKind::Variable(name) => usages.push(Usage {
                name: name.clone(),
                start: v.start,
                end: v.end,
                expected: None,
                location_default: false,
            }),
            ValueKind::List(items) => {
                for item in items {
                    self.value_usages(item, usages);
                }
            }
            ValueKind::Object(fields) => {
                for (_, _, _, item) in fields {
                    self.value_usages(item, usages);
                }
            }
            _ => {}
        }
    }

    /// A literal where a value of `expected` goes (`ValuesOfCorrectType`).
    fn value(&mut self, v: &Val, expected: &TypeRef, report: bool, usages: &mut Vec<Usage>) {
        let schema = self.schema;
        if let ValueKind::Variable(name) = &v.kind {
            usages.push(Usage {
                name: name.clone(),
                start: v.start,
                end: v.end,
                expected: Some(expected.clone()),
                location_default: false,
            });
            return;
        }
        let fail = |this: &mut Self, message: String| {
            if report {
                this.push(v.start, v.end, message);
            }
        };
        if v.kind == ValueKind::Null {
            if expected.non_null() {
                fail(
                    self,
                    format!("Expected value of type \"{expected}\", found null."),
                );
            }
            return;
        }
        let ty = expected.nullable();
        if let TypeRef::List(item) = ty {
            match &v.kind {
                ValueKind::List(items) => {
                    for i in items {
                        self.value(i, item, report, usages);
                    }
                }
                _ => self.value(v, item, report, usages),
            }
            return;
        }
        let name = ty.name();
        let Some(t) = schema.get(name) else {
            self.value_usages(v, usages);
            return;
        };
        let printed = v.print();
        match t.kind.as_str() {
            "SCALAR" => {
                let ok = match (name, &v.kind) {
                    ("Int", ValueKind::Int(n)) => {
                        if n.parse::<i32>().is_err() {
                            fail(
                                self,
                                format!(
                                    "Int cannot represent non 32-bit signed integer value: {n}"
                                ),
                            );
                        }
                        true
                    }
                    ("Int", _) => false,
                    ("Float", ValueKind::Int(_) | ValueKind::Float(_)) => true,
                    ("Float", _) => false,
                    ("String", ValueKind::Str(_)) => true,
                    ("String", _) => false,
                    ("Boolean", ValueKind::Bool(_)) => true,
                    ("Boolean", _) => false,
                    ("ID", ValueKind::Str(_) | ValueKind::Int(_)) => true,
                    ("ID", _) => false,
                    _ => {
                        // A custom scalar takes anything.
                        self.value_usages(v, usages);
                        true
                    }
                };
                if !ok {
                    let message = match name {
                        "Int" => format!("Int cannot represent non-integer value: {printed}"),
                        "Float" => format!("Float cannot represent non numeric value: {printed}"),
                        "String" => {
                            format!("String cannot represent a non string value: {printed}")
                        }
                        "Boolean" => {
                            format!("Boolean cannot represent a non boolean value: {printed}")
                        }
                        _ => format!(
                            "ID cannot represent a non-string and non-integer value: {printed}"
                        ),
                    };
                    fail(self, message);
                    self.value_usages(v, usages);
                }
            }
            "ENUM" => match &v.kind {
                ValueKind::Enum(value) => {
                    if !t.enum_values.iter().any(|e| &e.name == value) {
                        let known: Vec<String> =
                            t.enum_values.iter().map(|e| e.name.clone()).collect();
                        fail(
                            self,
                            format!(
                                "Value \"{value}\" does not exist in \"{name}\" enum.{}",
                                did_you_mean(
                                    Some("the enum value"),
                                    &suggestion_list(value, &known)
                                )
                            ),
                        );
                    }
                }
                _ => {
                    let known: Vec<String> = t.enum_values.iter().map(|e| e.name.clone()).collect();
                    fail(
                        self,
                        format!(
                            "Enum \"{name}\" cannot represent non-enum value: {printed}.{}",
                            did_you_mean(
                                Some("the enum value"),
                                &suggestion_list(&printed, &known)
                            )
                        ),
                    );
                    self.value_usages(v, usages);
                }
            },
            "INPUT_OBJECT" => match &v.kind {
                ValueKind::Object(fields) => {
                    let defs = t.input_fields.clone();
                    for (field, s, e, value) in fields {
                        match defs.iter().find(|d| &d.name == field) {
                            Some(def) => self.value(value, &type_of(def), report, usages),
                            None => {
                                if report {
                                    let known: Vec<String> =
                                        defs.iter().map(|d| d.name.clone()).collect();
                                    self.push(
                                        *s,
                                        *e,
                                        format!(
                                            "Field \"{field}\" is not defined by type \"{name}\".{}",
                                            did_you_mean(None, &suggestion_list(field, &known))
                                        ),
                                    );
                                }
                                self.value_usages(value, usages);
                            }
                        }
                    }
                    for def in defs.iter().filter(|d| d.required()) {
                        if !fields.iter().any(|(f, _, _, _)| f == &def.name) {
                            fail(
                                self,
                                format!(
                                    "Field \"{name}.{}\" of required type \"{}\" was not provided.",
                                    def.name, def.type_text
                                ),
                            );
                        }
                    }
                }
                _ => {
                    fail(
                        self,
                        format!("Expected value of type \"{name}\", found {printed}."),
                    );
                    self.value_usages(v, usages);
                }
            },
            _ => self.value_usages(v, usages),
        }
    }
}

impl Schema {
    /// The problems of `query` against the schema: its first syntax
    /// error, or what the validation rules find, in the order of the text.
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
        };
        v.run();
        v.out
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
        // What graphql-js 16.15 says of each query against the same
        // schema (`buildSchema` + `validate`; its order is the rules',
        // the IDE's the text's).
        let cases: Vec<(&str, Vec<&str>)> = vec![
            ("{ users { id name } }", vec![]),
            ("query Q($r: Role = ADMIN) { users(role: $r) { id } }", vec![]),
            ("{ users { nope } }", vec!["Cannot query field \"nope\" on type \"User\". Did you mean \"name\" or \"role\"?"]),
            ("{ users(nope: 1) { id } }", vec!["Unknown argument \"nope\" on field \"Query.users\". Did you mean \"role\"?"]),
            ("{ user { id } }", vec!["Field \"user\" argument \"id\" of type \"ID!\" is required, but it was not provided."]),
            ("{ users(first: \"ten\", role: BOSS) { id } }", vec!["Int cannot represent non-integer value: \"ten\"", "Value \"BOSS\" does not exist in \"Role\" enum."]),
            ("{ users(filter: { nope: 1, active: null }) { id } }", vec!["Field \"nope\" is not defined by type \"UserFilter\". Did you mean \"name\" or \"role\"?", "Expected value of type \"Boolean!\", found null."]),
            ("mutation { createUser(input: {}) { id } }", vec!["Field \"NewUser.name\" of required type \"String!\" was not provided."]),
            ("query Q($x: Nope, $y: Int) { users(first: $z) { id } }", vec!["Unknown type \"Nope\". Did you mean \"Node\" or \"Role\"?", "Variable \"$z\" is not defined by operation \"Q\".", "Variable \"$x\" is never used in operation \"Q\".", "Variable \"$y\" is never used in operation \"Q\"."]),
            ("query Q($id: String) { user(id: $id) { id } }", vec!["Variable \"$id\" of type \"String\" used in position expecting type \"ID!\"."]),
            ("{ users @cached { id } }", vec!["Directive \"@cached\" argument \"ttl\" of type \"Int!\" is required, but it was not provided."]),
            ("query @include(if: true) { users @nope { id } }", vec!["Directive \"@include\" may not be used on QUERY.", "Unknown directive \"@nope\"."]),
            ("{ users { id { x } role } user(id: 1) }", vec!["Field \"id\" must not have a selection since type \"ID!\" has no subfields.", "Field \"user\" of type \"User\" must have a selection of subfields. Did you mean \"user { ... }\"?"]),
            ("{ users { ...Missing ...P } } fragment P on Post { id } fragment Q on User { id }", vec!["Unknown fragment \"Missing\".", "Fragment \"P\" cannot be spread here as objects of type \"User\" can never be of type \"Post\".", "Fragment \"Q\" is never used."]),
            ("query Q($id: ID!) { node(id: $id) { ...F } } fragment F on Node { id ... on User { posts { id } } }", vec![]),
            ("{ users { id }", vec!["Syntax Error: Expected Name, found <EOF>."]),
            ("{ users(first: ) { id } }", vec!["Syntax Error: Unexpected \")\"."]),
            ("{ users(first: 99999999999, role: \"ADMIN\") { id } }", vec!["Int cannot represent non 32-bit signed integer value: 99999999999", "Enum \"Role\" cannot represent non-enum value: \"ADMIN\". Did you mean the enum value \"ADMIN\"?"]),
            ("{ users(filter: { active: 1, tags: [1, \"a\"] }) { id } }", vec!["Boolean cannot represent a non boolean value: 1", "String cannot represent a non string value: 1"]),
            ("{ user(id: true) { id } }", vec!["ID cannot represent a non-string and non-integer value: true"]),
            ("query A { users { id } } query A { users { id } }", vec!["There can be only one operation named \"A\"."]),
            ("{ users { id } } query B { users { id } }", vec!["This anonymous operation must be the only defined operation."]),
            ("{ search(text: \"a\") { ... on Post { title } ... on Nope { x } ... on Role { y } } }", vec!["Unknown type \"Nope\". Did you mean \"Node\" or \"Role\"?", "Fragment cannot condition on non composite type \"Role\"."]),
            ("query Q($u: User) { users { id } }", vec!["Variable \"$u\" cannot be non-input type \"User\".", "Variable \"$u\" is never used in operation \"Q\"."]),
            ("query Q($f: Boolean) { users @include(if: $f) { id } }", vec!["Variable \"$f\" of type \"Boolean\" used in position expecting type \"Boolean!\"."]),
            ("query Q($n: Int) { users(filter: { active: true, tags: $n }) { id } }", vec!["Variable \"$n\" of type \"Int\" used in position expecting type \"[String!]\"."]),
        ];
        for (query, expected) in cases {
            let mut ours = problems(&s, query);
            let mut theirs: Vec<String> = expected.iter().map(|m| m.to_string()).collect();
            ours.sort();
            theirs.sort();
            assert_eq!(ours, theirs, "{query}");
        }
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
