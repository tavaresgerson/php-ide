//! Postman collections (v2.0 and v2.1) imported as a Bruno collection
//! (19.7): folders, requests (method, URL, query and path parameters,
//! headers, bodies, auth), the collection's variables and auth. Scripts
//! (`event`) are not brought (Phase 20).

use std::path::Path;

use serde_json::Value;

use crate::collection::{create_collection, Collection, Format};
use crate::model::*;

/// What a Postman collection holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Imported {
    pub name: String,
    pub items: Vec<Item>,
    pub variables: Vec<Variable>,
    pub auth: Auth,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Folder {
        name: String,
        items: Vec<Item>,
        auth: Option<Box<Auth>>,
    },
    Request(Box<Request>),
}

fn s(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn kv_list(v: Option<&Value>) -> Vec<KeyValue> {
    v.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|i| KeyValue {
                    name: s(i, "key"),
                    value: s(i, "value"),
                    enabled: !i.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                    description: match i.get("description") {
                        Some(Value::String(d)) => d.clone(),
                        Some(d) => s(d, "content"),
                        None => String::new(),
                    },
                    ..KeyValue::default()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Postman keeps auth as `[{key, value}]` lists.
fn auth_field(list: Option<&Value>, key: &str) -> String {
    list.and_then(Value::as_array)
        .and_then(|items| items.iter().find(|i| s(i, "key") == key))
        .map(|i| s(i, "value"))
        .unwrap_or_default()
}

fn auth(v: Option<&Value>) -> Option<Auth> {
    let v = v?;
    let kind = s(v, "type");
    let mut auth = Auth::default();
    match kind.as_str() {
        "noauth" => auth.mode = AuthMode::None,
        "basic" => {
            let list = v.get("basic");
            auth.mode = AuthMode::Basic;
            auth.basic = Some(Credentials {
                username: auth_field(list, "username"),
                password: auth_field(list, "password"),
            });
        }
        "bearer" => {
            auth.mode = AuthMode::Bearer;
            auth.bearer = Some(auth_field(v.get("bearer"), "token"));
        }
        "apikey" => {
            let list = v.get("apikey");
            auth.mode = AuthMode::ApiKey;
            auth.apikey = Some(ApiKey {
                key: auth_field(list, "key"),
                value: auth_field(list, "value"),
                placement: if auth_field(list, "in") == "query" {
                    "queryparams".into()
                } else {
                    "header".into()
                },
            });
        }
        "digest" => {
            let list = v.get("digest");
            auth.mode = AuthMode::Digest;
            auth.digest = Some(Credentials {
                username: auth_field(list, "username"),
                password: auth_field(list, "password"),
            });
        }
        "oauth2" => {
            let list = v.get("oauth2");
            let f = |k: &str| auth_field(list, k);
            let grant = match f("grant_type").as_str() {
                "client_credentials" => "client_credentials",
                "password_credentials" | "password" => "password",
                "implicit" => "implicit",
                _ => "authorization_code",
            };
            auth.mode = AuthMode::OAuth2;
            auth.oauth2 = Some(OAuth2 {
                grant_type: grant.into(),
                callback_url: f("redirect_uri"),
                authorization_url: f("authUrl"),
                access_token_url: f("accessTokenUrl"),
                refresh_token_url: f("refreshTokenUrl"),
                username: f("username"),
                password: f("password"),
                client_id: f("clientId"),
                client_secret: f("clientSecret"),
                scope: f("scope"),
                state: f("state"),
                pkce: f("challengeAlgorithm") == "S256"
                    || grant == "authorization_code"
                        && f("grant_type") == "authorization_code_with_pkce",
                credentials_placement: if f("client_authentication") == "body" {
                    "body".into()
                } else {
                    "basic_auth_header".into()
                },
                token_placement: if f("addTokenTo") == "queryParams" {
                    "url".into()
                } else {
                    "header".into()
                },
                token_header_prefix: {
                    let p = f("headerPrefix");
                    if p.is_empty() {
                        "Bearer".into()
                    } else {
                        p
                    }
                },
                auto_fetch_token: true,
                auto_refresh_token: true,
                ..OAuth2::default()
            });
        }
        "" => return None,
        other => auth.mode = AuthMode::Other(other.to_string()),
    }
    Some(auth)
}

fn url_of(v: Option<&Value>) -> (String, Vec<KeyValue>, Vec<KeyValue>) {
    match v {
        Some(Value::String(raw)) => (
            raw.clone(),
            crate::convert::query_params(raw),
            crate::convert::path_params(raw, &[]),
        ),
        Some(obj @ Value::Object(_)) => {
            let raw = s(obj, "raw");
            let query = obj
                .get("query")
                .map(|q| kv_list(Some(q)))
                .unwrap_or_else(|| crate::convert::query_params(&raw));
            let mut path = crate::convert::path_params(&raw, &[]);
            for var in kv_list(obj.get("variable")) {
                if let Some(p) = path.iter_mut().find(|p| p.name == var.name) {
                    p.value = var.value;
                }
            }
            (raw, query, path)
        }
        _ => (String::new(), Vec::new(), Vec::new()),
    }
}

fn request(item: &Value) -> Request {
    let r = item.get("request").unwrap_or(&Value::Null);
    // A request can be just its URL.
    if let Value::String(url) = r {
        let mut req = Request::new(s(item, "name"), "get", url.clone());
        req.query = crate::convert::query_params(url);
        return req;
    }
    let method = s(r, "method");
    let (url, query, path) = url_of(r.get("url"));
    let mut req = Request::new(
        s(item, "name"),
        if method.is_empty() { "get" } else { &method },
        url,
    );
    req.query = query;
    req.path = path;
    req.headers = kv_list(r.get("header"));
    req.docs = match r.get("description") {
        Some(Value::String(d)) => d.clone(),
        Some(d) => s(d, "content"),
        None => String::new(),
    };
    req.auth = auth(r.get("auth")).unwrap_or(Auth {
        mode: AuthMode::Inherit,
        ..Auth::default()
    });
    if let Some(body) = r.get("body") {
        let b = &mut req.body;
        match s(body, "mode").as_str() {
            "raw" => {
                let raw = s(body, "raw");
                let language = body
                    .get("options")
                    .and_then(|o| o.get("raw"))
                    .map(|r| s(r, "language"))
                    .unwrap_or_default();
                let content_type = req
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case("content-type"))
                    .map(|h| h.value.to_ascii_lowercase())
                    .unwrap_or_default();
                if language == "json" || content_type.contains("json") {
                    b.mode = BodyMode::Json;
                    b.json = raw;
                } else if language == "xml" || content_type.contains("xml") {
                    b.mode = BodyMode::Xml;
                    b.xml = raw;
                } else {
                    b.mode = BodyMode::Text;
                    b.text = raw;
                }
            }
            "urlencoded" => {
                b.mode = BodyMode::FormUrlEncoded;
                b.form_urlencoded = kv_list(body.get("urlencoded"));
            }
            "formdata" => {
                b.mode = BodyMode::MultipartForm;
                b.multipart = body
                    .get("formdata")
                    .and_then(Value::as_array)
                    .map(|fields| {
                        fields
                            .iter()
                            .map(|f| {
                                let is_file = s(f, "type") == "file";
                                let files = match f.get("src") {
                                    Some(Value::String(p)) => vec![p.clone()],
                                    Some(Value::Array(ps)) => ps
                                        .iter()
                                        .filter_map(|p| p.as_str().map(str::to_string))
                                        .collect(),
                                    _ => Vec::new(),
                                };
                                MultipartField {
                                    name: s(f, "key"),
                                    value: if is_file {
                                        String::new()
                                    } else {
                                        s(f, "value")
                                    },
                                    files: if is_file { files } else { Vec::new() },
                                    is_file,
                                    content_type: s(f, "contentType"),
                                    enabled: !f
                                        .get("disabled")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false),
                                    ..MultipartField::default()
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            "graphql" => {
                let g = body.get("graphql").unwrap_or(&Value::Null);
                b.mode = BodyMode::GraphQl;
                b.graphql_query = s(g, "query");
                b.graphql_variables = s(g, "variables");
            }
            "file" => {
                b.mode = BodyMode::File;
                let path = body.get("file").map(|f| s(f, "src")).unwrap_or_default();
                b.files = vec![FileBody {
                    path,
                    selected: true,
                    ..FileBody::default()
                }];
            }
            _ => {}
        }
    }
    req
}

fn items(list: Option<&Value>) -> Vec<Item> {
    list.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|i| {
                    if i.get("item").is_some() {
                        Item::Folder {
                            name: s(i, "name"),
                            items: items_of(i),
                            auth: auth(i.get("auth")).map(Box::new),
                        }
                    } else {
                        Item::Request(Box::new(request(i)))
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn items_of(v: &Value) -> Vec<Item> {
    items(v.get("item"))
}

/// Reads a Postman collection file's text.
pub fn parse(text: &str) -> Result<Imported, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("Not a JSON file: {e}"))?;
    let info = v
        .get("info")
        .ok_or("Not a Postman collection (no \"info\")")?;
    let schema = s(info, "schema");
    if !schema.contains("collection/v2") {
        return Err("Only Postman collections v2.0 and v2.1 can be imported".into());
    }
    Ok(Imported {
        name: s(info, "name"),
        items: items_of(&v),
        variables: kv_list(v.get("variable"))
            .into_iter()
            .map(|kv| Variable {
                name: kv.name,
                value: kv.value,
                enabled: kv.enabled,
                ..Variable::default()
            })
            .collect(),
        auth: auth(v.get("auth")).unwrap_or_default(),
    })
}

/// Writes `imported` as a new collection in `dir` (YAML unless told
/// otherwise).
pub fn write(dir: &Path, imported: &Imported, format: Format) -> Result<Collection, String> {
    let name = if imported.name.trim().is_empty() {
        "Imported collection"
    } else {
        imported.name.trim()
    };
    let c = create_collection(dir, name, format).map_err(|e| e.to_string())?;
    // The collection's variables and auth.
    if !imported.variables.is_empty() || imported.auth.mode != AuthMode::None {
        let defaults = Defaults {
            auth: imported.auth.clone(),
            vars_req: imported.variables.clone(),
            ..Defaults::default()
        };
        crate::ops::set_collection_defaults(&c, &defaults)?;
    }
    write_items(dir, &imported.items, format)?;
    Collection::load(dir).ok_or_else(|| "The imported collection did not read back".to_string())
}

fn write_items(dir: &Path, items: &[Item], format: Format) -> Result<(), String> {
    use crate::collection::{file_name_for, File};
    let (mut folders, mut requests) = (0, 0);
    for item in items {
        match item {
            Item::Folder { name, items, auth } => {
                folders += 1;
                let name = unique(dir, name, None);
                let path = dir.join(file_name_for(&name));
                std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
                let mut folder = Folder {
                    name,
                    seq: Some(folders),
                    ..Folder::default()
                };
                if let Some(auth) = auth {
                    folder.defaults.auth = (**auth).clone();
                }
                File::new(format, folder)
                    .save(&path.join(format.folder_file()))
                    .map_err(|e| e.to_string())?;
                write_items(&path, items, format)?;
            }
            Item::Request(r) => {
                requests += 1;
                let mut r = (**r).clone();
                r.name = unique(dir, &r.name, Some(format.ext()));
                r.seq = Some(requests);
                let path = dir.join(format!("{}.{}", file_name_for(&r.name), format.ext()));
                File::new(format, r)
                    .save(&path)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// A name whose file does not exist yet in `dir` ("Name", "Name (2)"…).
fn unique(dir: &Path, name: &str, ext: Option<&str>) -> String {
    let name = if name.trim().is_empty() {
        "Untitled"
    } else {
        name.trim()
    };
    let exists = |n: &str| {
        let file = crate::collection::file_name_for(n);
        let path = match ext {
            Some(e) => dir.join(format!("{file}.{e}")),
            None => dir.join(file),
        };
        path.exists()
    };
    if !exists(name) {
        return name.to_string();
    }
    (2..)
        .map(|i| format!("{name} ({i})"))
        .find(|n| !exists(n))
        .unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::Entry;

    const SAMPLE: &str = r#"{
      "info": {"name": "Shop", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
      "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "{{token}}", "type": "string"}]},
      "variable": [{"key": "base", "value": "https://api.test"}],
      "item": [
        {"name": "Users", "item": [
          {"name": "Get user", "request": {
            "method": "GET",
            "header": [{"key": "Accept", "value": "application/json"}, {"key": "X-Off", "value": "1", "disabled": true}],
            "url": {"raw": "{{base}}/users/:id?full=1", "host": ["{{base}}"], "path": ["users", ":id"],
                    "query": [{"key": "full", "value": "1"}], "variable": [{"key": "id", "value": "7"}]}
          }},
          {"name": "Create user", "request": {
            "method": "POST",
            "body": {"mode": "raw", "raw": "{\"name\": \"Ana\"}", "options": {"raw": {"language": "json"}}},
            "url": "{{base}}/users",
            "auth": {"type": "basic", "basic": [{"key": "username", "value": "ana"}, {"key": "password", "value": "pw"}]}
          }}
        ]},
        {"name": "Upload", "request": {
          "method": "POST",
          "body": {"mode": "formdata", "formdata": [{"key": "title", "value": "Hi", "type": "text"}, {"key": "doc", "src": "/tmp/a.pdf", "type": "file"}]},
          "url": "{{base}}/upload"
        }},
        {"name": "Login", "request": {
          "method": "POST",
          "body": {"mode": "urlencoded", "urlencoded": [{"key": "user", "value": "ana"}]},
          "url": "{{base}}/login"
        }},
        {"name": "Login", "request": "{{base}}/login"}
      ]
    }"#;

    #[test]
    fn a_postman_collection_becomes_a_bruno_one() {
        let imported = parse(SAMPLE).unwrap();
        assert_eq!(imported.name, "Shop");
        assert_eq!(imported.auth.mode, AuthMode::Bearer);
        assert_eq!(imported.variables[0].name, "base");
        for format in [Format::Yaml, Format::Bru] {
            let dir = std::env::temp_dir().join(format!(
                "phpide-postman-{}-{}",
                format.ext(),
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let c = write(&dir, &imported, format).unwrap();
            assert_eq!(c.name, "Shop");
            let names: Vec<String> = c.entries.iter().map(Entry::name).collect();
            assert_eq!(names, ["Users", "Upload", "Login", "Login (2)"]);
            let Entry::Folder { children, .. } = &c.entries[0] else {
                panic!()
            };
            let get = crate::collection::File::<Request>::open(format, children[0].path())
                .unwrap()
                .value;
            assert_eq!(get.url, "{{base}}/users/:id?full=1");
            assert_eq!(get.path[0].value, "7");
            assert_eq!(get.headers.len(), 2);
            assert!(!get.headers[1].enabled);
            assert_eq!(get.auth.mode, AuthMode::Inherit);
            let create = crate::collection::File::<Request>::open(format, children[1].path())
                .unwrap()
                .value;
            assert_eq!(create.body.mode, BodyMode::Json);
            assert_eq!(create.auth.basic.unwrap().username, "ana");
            let upload = crate::collection::File::<Request>::open(format, c.entries[1].path())
                .unwrap()
                .value;
            assert_eq!(upload.body.multipart[1].files, ["/tmp/a.pdf"]);
            // The collection's variables and auth reach a request.
            let ctx = crate::prepare::Context::load(
                &c,
                children[0].path(),
                None,
                &crate::secrets::Secrets::default(),
            );
            let vars = ctx.vars(&get);
            let p = crate::prepare::prepare(&get, &ctx, &vars);
            assert_eq!(
                p.as_ref().map(|p| p.wire.url.as_str()),
                Ok("https://api.test/users/7?full=1")
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
        assert!(parse("{}").is_err());
        assert!(parse(r#"{"info": {"schema": "v1"}}"#).is_err());
    }
}
