//! GraphQL (20, pendency of 19.3): the schema read by introspection and
//! completion of a query from it — the fields of the type at the cursor
//! (following the selection sets, fragments `... on Type` and the
//! operation's root type), with their types and arguments.

use std::collections::HashMap;

/// The introspection query (the parts completion uses).
pub const INTROSPECTION_QUERY: &str = "query IntrospectionQuery { __schema { queryType { name } mutationType { name } subscriptionType { name } types { kind name description fields(includeDeprecated: true) { name description args { name type { ...TypeRef } } type { ...TypeRef } } inputFields { name type { ...TypeRef } } enumValues(includeDeprecated: true) { name } } } } fragment TypeRef on __Type { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } }";

/// A field of an object or interface type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    /// The type as written (`[User!]!`).
    pub type_text: String,
    /// The named type under the lists and non-nulls (`User`).
    pub type_name: String,
    /// `name: Type` of each argument.
    pub args: Vec<String>,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Type {
    pub kind: String,
    pub fields: Vec<Field>,
}

/// A schema, as introspection returned it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Schema {
    pub query: Option<String>,
    pub mutation: Option<String>,
    pub subscription: Option<String>,
    pub types: HashMap<String, Type>,
}

/// `[User!]!` and `User` from an introspection type reference.
fn type_ref(v: &serde_json::Value) -> (String, String) {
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

impl Schema {
    /// The schema in an introspection response (`{"data": {"__schema": …}}`).
    pub fn from_introspection(body: &[u8]) -> Result<Schema, String> {
        let json: serde_json::Value =
            serde_json::from_slice(body).map_err(|e| format!("The response is not JSON: {e}"))?;
        if let Some(errors) = json["errors"].as_array().filter(|e| !e.is_empty()) {
            let first = errors[0]["message"].as_str().unwrap_or("error");
            return Err(format!("The server answered with errors: {first}"));
        }
        let schema = &json["data"]["__schema"];
        let types = schema["types"]
            .as_array()
            .ok_or("The response has no schema (data.__schema.types)")?;
        let root = |key: &str| schema[key]["name"].as_str().map(str::to_string);
        let mut out = Schema {
            query: root("queryType"),
            mutation: root("mutationType"),
            subscription: root("subscriptionType"),
            types: HashMap::new(),
        };
        for t in types {
            let Some(name) = t["name"].as_str() else {
                continue;
            };
            let fields = t["fields"]
                .as_array()
                .or_else(|| t["inputFields"].as_array())
                .into_iter()
                .flatten()
                .map(|f| {
                    let (type_text, type_name) = type_ref(&f["type"]);
                    Field {
                        name: f["name"].as_str().unwrap_or_default().to_string(),
                        type_text,
                        type_name,
                        args: f["args"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|a| {
                                format!(
                                    "{}: {}",
                                    a["name"].as_str().unwrap_or_default(),
                                    type_ref(&a["type"]).0
                                )
                            })
                            .collect(),
                        description: f["description"].as_str().unwrap_or_default().to_string(),
                    }
                })
                .collect();
            out.types.insert(
                name.to_string(),
                Type {
                    kind: t["kind"].as_str().unwrap_or_default().to_string(),
                    fields,
                },
            );
        }
        Ok(out)
    }

    /// The fields that fit at byte `cursor` of `query`, and the word being
    /// typed there (its start).
    pub fn complete(&self, query: &str, cursor: usize) -> (usize, Vec<&Field>) {
        let cursor = cursor.min(query.len());
        let before = &query[..cursor];
        let start = before
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(0, |i| i + 1);
        let prefix = &before[start..];
        let Some(type_name) = self.type_at(&before[..start]) else {
            return (start, Vec::new());
        };
        let Some(t) = self.types.get(&type_name) else {
            return (start, Vec::new());
        };
        let lower = prefix.to_lowercase();
        let mut fields: Vec<&Field> = t
            .fields
            .iter()
            .filter(|f| f.name.to_lowercase().starts_with(&lower))
            .collect();
        fields.sort_by(|a, b| a.name.cmp(&b.name));
        (start, fields)
    }

    /// The type whose selection set the end of `text` is in.
    pub fn type_at(&self, text: &str) -> Option<String> {
        let tokens = tokens(text);
        // A stack of the selection sets' types (None: unknown).
        let mut stack: Vec<Option<String>> = Vec::new();
        let mut pending: Option<Option<String>> = None;
        let mut operation: Option<String> = None;
        let mut on_type = false;
        let mut i = 0;
        while i < tokens.len() {
            let token = tokens[i].as_str();
            match token {
                "{" => {
                    let next = match pending.take() {
                        Some(t) => t,
                        // An operation (or the shorthand `{`).
                        None if stack.is_empty() => match operation.take().as_deref() {
                            Some("mutation") => self.mutation.clone(),
                            Some("subscription") => self.subscription.clone(),
                            _ => self.query.clone(),
                        },
                        None => None,
                    };
                    stack.push(next);
                }
                "}" => {
                    stack.pop();
                    pending = None;
                }
                "(" => {
                    // Arguments: skip to the matching parenthesis.
                    let mut depth = 0;
                    while i < tokens.len() {
                        match tokens[i].as_str() {
                            "(" => depth += 1,
                            ")" => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                }
                "..." => on_type = false,
                "on" if i > 0 && tokens[i - 1] == "..." => on_type = true,
                "query" | "mutation" | "subscription" if stack.is_empty() => {
                    operation = Some(token.to_string());
                }
                "fragment" if stack.is_empty() => {
                    // fragment Name on Type {
                    if let (Some(on), Some(t)) = (tokens.get(i + 2), tokens.get(i + 3)) {
                        if on == "on" {
                            pending = Some(Some(t.clone()));
                            i += 3;
                        }
                    }
                }
                name if is_name(name) => {
                    if on_type {
                        pending = Some(Some(name.to_string()));
                        on_type = false;
                    } else if let Some(Some(parent)) = stack.last() {
                        // A field (`alias: field` takes the field).
                        let field = if tokens.get(i + 1).map(String::as_str) == Some(":") {
                            tokens.get(i + 2).cloned().unwrap_or_default()
                        } else {
                            name.to_string()
                        };
                        pending = Some(
                            self.types
                                .get(parent)
                                .and_then(|t| t.fields.iter().find(|f| f.name == field))
                                .map(|f| f.type_name.clone()),
                        );
                    } else if !stack.is_empty() {
                        pending = Some(None);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        stack.last().cloned().flatten()
    }
}

fn is_name(token: &str) -> bool {
    token
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
}

/// Names, punctuation and `...`; strings and comments left out.
fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '#' => {
                for (_, c) in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut escaped = false;
                for (_, c) in chars.by_ref() {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        break;
                    }
                }
            }
            '.' if text[i..].starts_with("...") => {
                chars.next();
                chars.next();
                out.push("...".into());
            }
            c if c.is_alphanumeric() || c == '_' => {
                let mut end = i + c.len_utf8();
                while let Some(&(j, n)) = chars.peek() {
                    if n.is_alphanumeric() || n == '_' {
                        end = j + n.len_utf8();
                        chars.next();
                    } else {
                        break;
                    }
                }
                out.push(text[i..end].to_string());
            }
            '{' | '}' | '(' | ')' | ':' => out.push(c.to_string()),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn schema() -> Schema {
        crate::testing::graphql_introspection()
    }

    fn names(s: &Schema, query: &str) -> Vec<String> {
        let at = query.find('|').unwrap();
        let text = query.replace('|', "");
        s.complete(&text, at)
            .1
            .iter()
            .map(|f| f.name.clone())
            .collect()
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
        let users = &s.types["Query"]
            .fields
            .iter()
            .find(|f| f.name == "users")
            .unwrap();
        assert_eq!(
            (users.type_text.as_str(), users.type_name.as_str()),
            ("[User!]!", "User")
        );
    }

    #[test]
    fn completion_follows_the_selection_sets() {
        let s = schema();
        assert_eq!(names(&s, "{ |"), ["user", "users"]);
        assert_eq!(names(&s, "query Q { us|"), ["user", "users"]);
        assert_eq!(
            names(&s, "{ user(id: \"1\") { |"),
            ["email", "id", "name", "posts"]
        );
        assert_eq!(names(&s, "{ users { posts { t| } }"), ["title"]);
        assert_eq!(names(&s, "{ me: user(id: 1) { posts { |"), ["id", "title"]);
        assert_eq!(names(&s, "mutation { |"), ["createUser"]);
        assert_eq!(names(&s, "{ user(id: 1) { ... on User { na|"), ["name"]);
        assert_eq!(names(&s, "fragment F on Post { |"), ["id", "title"]);
        assert_eq!(names(&s, "{ user(id: 1) { id } |"), ["user", "users"]);
        // # comments and strings do not count.
        assert_eq!(
            names(&s, "{ # { \n user(id: \"{\") { |"),
            ["email", "id", "name", "posts"]
        );
        assert!(names(&s, "{ nothing { |").is_empty());
    }
}
