//! The model read from and written to `.bru` files.
//!
//! Writing takes the model as it was read and as it is now, and replaces
//! only the blocks of the parts that changed (written as `jsonToBru` writes
//! them); the rest of the file stays as it was.

use crate::bru::{dict_block, items_block, list_block, text_block, BruDoc, Keys, Pair, Value};
use crate::model::*;

/// The request blocks in the order Bruno writes them; new blocks go in
/// their place.
pub const REQUEST_ORDER: &[&str] = &[
    "meta",
    "get",
    "post",
    "put",
    "delete",
    "patch",
    "options",
    "head",
    "connect",
    "trace",
    "http",
    "grpc",
    "ws",
    "params:query",
    "params:path",
    "headers",
    "metadata",
    "auth:awsv4",
    "auth:basic",
    "auth:wsse",
    "auth:bearer",
    "auth:digest",
    "auth:ntlm",
    "auth:oauth1",
    "auth:oauth2",
    "auth:oauth2:additional_params:*",
    "auth:apikey",
    "auth:akamai-edgegrid",
    "body:json",
    "body:text",
    "body:xml",
    "body:sparql",
    "body:form-urlencoded",
    "body:multipart-form",
    "body:file",
    "body:graphql",
    "body:graphql:vars",
    "body:grpc",
    "body:ws",
    "vars:pre-request",
    "vars:post-response",
    "assert",
    "script:pre-request",
    "script:post-response",
    "script:grpc:*",
    "tests",
    "app",
    "settings",
    "docs",
    "example",
];

/// `collection.bru` and `folder.bru`.
pub const FOLDER_ORDER: &[&str] = &[
    "meta",
    "query",
    "headers",
    "auth",
    "auth:awsv4",
    "auth:basic",
    "auth:wsse",
    "auth:bearer",
    "auth:digest",
    "auth:ntlm",
    "auth:oauth1",
    "auth:oauth2",
    "auth:oauth2:additional_params:*",
    "auth:apikey",
    "auth:akamai-edgegrid",
    "vars:pre-request",
    "vars:post-response",
    "script:pre-request",
    "script:post-response",
    "tests",
    "docs",
];

const ENV_ORDER: &[&str] = &[
    "extends",
    "vars",
    "vars:secret",
    "vars:externalsecrets:*",
    "color",
];

/// The blocks that hold the method, URL and modes of a request.
const STANDARD_METHODS: [&str; 9] = [
    "get", "post", "put", "delete", "patch", "options", "head", "connect", "trace",
];
const METHOD_BLOCKS: [&str; 10] = [
    "get", "post", "put", "delete", "patch", "options", "head", "connect", "trace", "http",
];

// ---------------------------------------------------------------------------
// Pairs and annotations

/// `@description('…')` as Bruno writes it (`serializeAnnotations`).
fn description_annotation(text: &str) -> String {
    if text.contains('\n') {
        let escaped = text.replace("\\'", "\\\\'").replace("'''", "\\'\\'\\'");
        let body = escaped
            .split('\n')
            .map(|l| format!("  {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("@description('''\n{body}\n''')")
    } else if text.contains('\'') {
        format!(
            "@description(\"{}\")",
            text.replace('\\', "\\\\").replace('"', "\\\"")
        )
    } else {
        format!("@description('{text}')")
    }
}

fn annotations(description: &str, others: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if !description.is_empty() {
        out.push(description_annotation(description));
    }
    out.extend(others.iter().cloned());
    out
}

fn kv_from_pair(p: &Pair) -> KeyValue {
    KeyValue {
        name: p.key.clone(),
        value: p.text(),
        enabled: !p.disabled,
        description: p.description().unwrap_or_default(),
        annotations: p.other_annotations(),
    }
}

fn kv_pair(kv: &KeyValue) -> Pair {
    Pair {
        annotations: annotations(&kv.description, &kv.annotations),
        disabled: !kv.enabled,
        key: kv.name.clone(),
        value: Value::Text {
            text: kv.value.clone(),
            content_type: None,
        },
    }
}

fn kvs(doc: &BruDoc, block: &str) -> Vec<KeyValue> {
    doc.block(block)
        .map(|b| b.pairs().iter().map(kv_from_pair).collect())
        .unwrap_or_default()
}

fn kv_block(name: &str, items: &[KeyValue], keys: Keys) -> Option<String> {
    (!items.is_empty())
        .then(|| list_block(name, &items.iter().map(kv_pair).collect::<Vec<_>>(), keys))
}

fn text_of(doc: &BruDoc, block: &str) -> String {
    doc.block(block).map(|b| b.text()).unwrap_or_default()
}

fn text_or_none(name: &str, text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text_block(name, text))
}

fn vars(doc: &BruDoc, block: &str) -> Vec<Variable> {
    doc.block(block)
        .map(|b| {
            b.pairs()
                .iter()
                .map(|p| {
                    let (local, name) = match p.key.strip_prefix('@') {
                        Some(n) => (true, n.to_string()),
                        None => (false, p.key.clone()),
                    };
                    Variable {
                        name,
                        value: p.text(),
                        enabled: !p.disabled,
                        local,
                        description: p.description().unwrap_or_default(),
                        annotations: p.other_annotations(),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Enabled, enabled local, disabled, disabled local: `jsonToBru`'s order.
fn vars_block(name: &str, items: &[Variable]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let groups = [(true, false), (true, true), (false, false), (false, true)];
    let pairs: Vec<Pair> = groups
        .iter()
        .flat_map(|(enabled, local)| {
            items
                .iter()
                .filter(move |v| v.enabled == *enabled && v.local == *local)
        })
        .map(|v| Pair {
            annotations: annotations(&v.description, &v.annotations),
            disabled: !v.enabled,
            key: if v.local {
                format!("@{}", v.name)
            } else {
                v.name.clone()
            },
            value: Value::Text {
                text: v.value.clone(),
                content_type: None,
            },
        })
        .collect();
    Some(dict_block(name, &pairs, Keys::Raw))
}

fn assertions(doc: &BruDoc) -> Vec<Assertion> {
    doc.block("assert")
        .map(|b| {
            b.pairs()
                .iter()
                .map(|p| Assertion {
                    expression: p.key.clone(),
                    value: p.text(),
                    enabled: !p.disabled,
                    description: p.description().unwrap_or_default(),
                    annotations: p.other_annotations(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Enabled keys as they are, disabled ones quoted when they need it (as
/// `jsonToBru` does).
fn assert_block(items: &[Assertion]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let pair = |a: &Assertion| Pair {
        annotations: annotations(&a.description, &a.annotations),
        disabled: !a.enabled,
        key: if a.enabled || !a.expression.contains([':', '"', '{', '}', ' ']) {
            a.expression.clone()
        } else {
            format!("\"{}\"", a.expression.replace('"', "\\\""))
        },
        value: Value::Text {
            text: a.value.clone(),
            content_type: None,
        },
    };
    let pairs: Vec<Pair> = items
        .iter()
        .filter(|a| a.enabled)
        .chain(items.iter().filter(|a| !a.enabled))
        .map(pair)
        .collect();
    Some(dict_block("assert", &pairs, Keys::Raw))
}

/// `value @contentType(type)` → (`value`, `type`).
fn split_content_type(value: &str) -> (String, String) {
    if let Some(at) = value.rfind("@contentType(") {
        let rest = &value[at + "@contentType(".len()..];
        if let Some(ct) = rest.trim_end().strip_suffix(')') {
            if !ct.contains(')') {
                return (value[..at].trim_end().to_string(), ct.to_string());
            }
        }
    }
    (value.to_string(), String::new())
}

fn multipart(doc: &BruDoc) -> Vec<MultipartField> {
    doc.block("body:multipart-form")
        .map(|b| {
            b.pairs()
                .iter()
                .map(|p| {
                    let (value, content_type) = match &p.value {
                        Value::Text {
                            text,
                            content_type: Some(ct),
                        } => (text.clone(), ct.clone()),
                        _ => split_content_type(&p.text()),
                    };
                    let file = value
                        .strip_prefix("@file(")
                        .and_then(|v| v.strip_suffix(')'));
                    MultipartField {
                        name: p.key.clone(),
                        value: if file.is_some() {
                            String::new()
                        } else {
                            value.clone()
                        },
                        files: file
                            .map(|f| {
                                f.split('|')
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        is_file: file.is_some(),
                        content_type,
                        enabled: !p.disabled,
                        description: p.description().unwrap_or_default(),
                        annotations: p.other_annotations(),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn multipart_block(items: &[MultipartField]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let pair = |f: &MultipartField| Pair {
        annotations: annotations(&f.description, &f.annotations),
        disabled: !f.enabled,
        key: f.name.clone(),
        value: Value::Text {
            text: if f.is_file {
                format!("@file({})", f.files.join("|"))
            } else {
                f.value.clone()
            },
            content_type: (!f.content_type.is_empty()).then(|| f.content_type.clone()),
        },
    };
    let pairs: Vec<Pair> = items
        .iter()
        .filter(|f| f.enabled)
        .chain(items.iter().filter(|f| !f.enabled))
        .map(pair)
        .collect();
    Some(dict_block("body:multipart-form", &pairs, Keys::Quoted))
}

fn files(doc: &BruDoc) -> Vec<FileBody> {
    doc.block("body:file")
        .map(|b| {
            b.pairs()
                .iter()
                .map(|p| {
                    let (value, content_type) = split_content_type(&p.text());
                    let value = value.trim();
                    FileBody {
                        path: value
                            .strip_prefix("@file(")
                            .and_then(|v| v.strip_suffix(')'))
                            .unwrap_or(value)
                            .to_string(),
                        content_type: content_type.trim().to_string(),
                        selected: !p.disabled,
                        description: p.description().unwrap_or_default(),
                        annotations: p.other_annotations(),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn files_block(items: &[FileBody]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let pair = |f: &FileBody| Pair {
        annotations: annotations(&f.description, &f.annotations),
        disabled: !f.selected,
        key: "file".into(),
        value: Value::Text {
            text: format!("@file({})", f.path),
            content_type: (!f.content_type.is_empty()).then(|| f.content_type.clone()),
        },
    };
    let pairs: Vec<Pair> = items
        .iter()
        .filter(|f| f.selected)
        .chain(items.iter().filter(|f| !f.selected))
        .map(pair)
        .collect();
    Some(dict_block("body:file", &pairs, Keys::Raw))
}

// ---------------------------------------------------------------------------
// Authentication

fn get(doc: &BruDoc, block: &str, key: &str) -> String {
    doc.block(block)
        .and_then(|b| b.get(key))
        .unwrap_or_default()
}

fn read_auth(doc: &BruDoc, mode: AuthMode) -> Auth {
    let creds = |block: &str| {
        doc.has(block).then(|| Credentials {
            username: get(doc, block, "username"),
            password: get(doc, block, "password"),
        })
    };
    let flag = |key: &str, default: bool| match get(doc, "auth:oauth2", key).as_str() {
        "true" => true,
        "false" => false,
        _ => default,
    };
    Auth {
        mode,
        basic: creds("auth:basic"),
        bearer: doc
            .has("auth:bearer")
            .then(|| get(doc, "auth:bearer", "token")),
        apikey: doc.has("auth:apikey").then(|| ApiKey {
            key: get(doc, "auth:apikey", "key"),
            value: get(doc, "auth:apikey", "value"),
            placement: get(doc, "auth:apikey", "placement"),
        }),
        digest: creds("auth:digest"),
        oauth2: doc.has("auth:oauth2").then(|| {
            let g = |key: &str| get(doc, "auth:oauth2", key);
            OAuth2 {
                grant_type: g("grant_type"),
                callback_url: g("callback_url"),
                authorization_url: g("authorization_url"),
                access_token_url: g("access_token_url"),
                refresh_token_url: g("refresh_token_url"),
                username: g("username"),
                password: g("password"),
                client_id: g("client_id"),
                client_secret: g("client_secret"),
                scope: g("scope"),
                state: g("state"),
                pkce: flag("pkce", false),
                credentials_placement: g("credentials_placement"),
                credentials_id: g("credentials_id"),
                token_source: g("token_source"),
                token_placement: g("token_placement"),
                token_header_prefix: g("token_header_prefix"),
                token_query_key: g("token_query_key"),
                auto_fetch_token: flag("auto_fetch_token", true),
                auto_refresh_token: flag("auto_refresh_token", false),
            }
        }),
        ntlm: doc.has("auth:ntlm").then(|| Ntlm {
            username: get(doc, "auth:ntlm", "username"),
            password: get(doc, "auth:ntlm", "password"),
            domain: get(doc, "auth:ntlm", "domain"),
        }),
        awsv4: doc.has("auth:awsv4").then(|| {
            let g = |key: &str| get(doc, "auth:awsv4", key);
            AwsV4 {
                access_key_id: g("accessKeyId"),
                secret_access_key: g("secretAccessKey"),
                session_token: g("sessionToken"),
                service: g("service"),
                region: g("region"),
                profile_name: g("profileName"),
            }
        }),
        oauth1: doc.has("auth:oauth1").then(|| {
            let g = |key: &str| get(doc, "auth:oauth1", key);
            let key = g("private_key");
            let file = key
                .strip_prefix("@file(")
                .and_then(|k| k.strip_suffix(')'))
                .map(str::to_string);
            OAuth1 {
                consumer_key: g("consumer_key"),
                consumer_secret: g("consumer_secret"),
                access_token: g("access_token"),
                token_secret: g("token_secret"),
                callback_url: g("callback_url"),
                verifier: g("verifier"),
                signature_method: g("signature_method"),
                private_key_file: file.is_some(),
                private_key: file.unwrap_or(key),
                private_key_passphrase: g("private_key_passphrase"),
                timestamp: g("timestamp"),
                nonce: g("nonce"),
                version: g("version"),
                realm: g("realm"),
                placement: g("placement"),
                include_body_hash: g("include_body_hash") == "true",
            }
        }),
        wsse: creds("auth:wsse"),
        edgegrid: doc.has("auth:akamai-edgegrid").then(|| {
            let g = |key: &str| get(doc, "auth:akamai-edgegrid", key);
            EdgeGrid {
                access_token: g("accessToken"),
                client_token: g("clientToken"),
                client_secret: g("clientSecret"),
                nonce: g("nonce"),
                timestamp: g("timestamp"),
                base_url: g("baseURL"),
                headers_to_sign: g("headersToSign"),
                max_body_size: g("maxBodySize"),
            }
        }),
    }
}

/// `auth:oauth1` as Bruno writes it (`jsonToBru`).
fn oauth1_block(o: &OAuth1) -> String {
    let key = if o.private_key_file {
        format!("@file({})", o.private_key)
    } else {
        o.private_key.clone()
    };
    let body_hash = o.include_body_hash.to_string();
    let mut fields: Vec<(&str, &str)> = vec![
        ("consumer_key", &o.consumer_key),
        ("consumer_secret", &o.consumer_secret),
        ("access_token", &o.access_token),
        ("token_secret", &o.token_secret),
        ("callback_url", &o.callback_url),
        ("verifier", &o.verifier),
        ("signature_method", &o.signature_method),
        ("private_key", &key),
        ("timestamp", &o.timestamp),
        ("nonce", &o.nonce),
        ("version", &o.version),
        ("realm", &o.realm),
        ("placement", &o.placement),
        ("include_body_hash", &body_hash),
    ];
    if !o.private_key_passphrase.is_empty() {
        fields.push(("private_key_passphrase", &o.private_key_passphrase));
    }
    fixed_block("auth:oauth1", &fields)
}

fn fixed_block(name: &str, fields: &[(&str, &str)]) -> String {
    dict_block(
        name,
        &fields
            .iter()
            .map(|(k, v)| Pair::new(*k, *v))
            .collect::<Vec<_>>(),
        Keys::Raw,
    )
}

/// `auth:oauth2` with the fields of its grant type (`jsonToBru`).
fn oauth2_block(o: &OAuth2) -> String {
    let source = if o.token_source.is_empty() {
        "access_token"
    } else {
        &o.token_source
    };
    let token_place: Vec<(&str, &str)> = if o.token_placement == "header" {
        vec![
            ("token_placement", &o.token_placement),
            ("token_header_prefix", &o.token_header_prefix),
        ]
    } else {
        vec![
            ("token_placement", &o.token_placement),
            ("token_query_key", &o.token_query_key),
        ]
    };
    let fetch = o.auto_fetch_token.to_string();
    let refresh = o.auto_refresh_token.to_string();
    let pkce = o.pkce.to_string();
    let mut f: Vec<(&str, &str)> = vec![("grant_type", &o.grant_type)];
    match o.grant_type.as_str() {
        "password" => f.extend([
            ("access_token_url", o.access_token_url.as_str()),
            ("refresh_token_url", &o.refresh_token_url),
            ("username", &o.username),
            ("password", &o.password),
            ("client_id", &o.client_id),
            ("client_secret", &o.client_secret),
            ("scope", &o.scope),
            ("credentials_placement", &o.credentials_placement),
            ("credentials_id", &o.credentials_id),
            ("token_source", source),
        ]),
        "authorization_code" => f.extend([
            ("callback_url", o.callback_url.as_str()),
            ("authorization_url", &o.authorization_url),
            ("access_token_url", &o.access_token_url),
            ("refresh_token_url", &o.refresh_token_url),
            ("client_id", &o.client_id),
            ("client_secret", &o.client_secret),
            ("scope", &o.scope),
            ("state", &o.state),
            ("pkce", &pkce),
            ("credentials_placement", &o.credentials_placement),
            ("credentials_id", &o.credentials_id),
            ("token_source", source),
        ]),
        "implicit" => f.extend([
            ("callback_url", o.callback_url.as_str()),
            ("authorization_url", &o.authorization_url),
            ("client_id", &o.client_id),
            ("scope", &o.scope),
            ("state", &o.state),
            ("credentials_id", &o.credentials_id),
            ("token_source", source),
        ]),
        // client_credentials
        _ => f.extend([
            ("access_token_url", o.access_token_url.as_str()),
            ("refresh_token_url", &o.refresh_token_url),
            ("client_id", &o.client_id),
            ("client_secret", &o.client_secret),
            ("scope", &o.scope),
            ("credentials_placement", &o.credentials_placement),
            ("credentials_id", &o.credentials_id),
            ("token_source", source),
        ]),
    }
    f.extend(token_place);
    f.push(("auto_fetch_token", &fetch));
    if o.grant_type != "implicit" {
        f.push(("auto_refresh_token", &refresh));
    }
    fixed_block("auth:oauth2", &f)
}

/// Replaces the blocks of the credentials that changed.
fn write_auth(doc: &mut BruDoc, old: &Auth, new: &Auth, order: &[&str]) {
    if old.basic != new.basic {
        let block = new.basic.as_ref().map(|c| {
            fixed_block(
                "auth:basic",
                &[("username", &c.username), ("password", &c.password)],
            )
        });
        doc.put("auth:basic", block, order);
    }
    if old.bearer != new.bearer {
        let block = new
            .bearer
            .as_ref()
            .map(|t| fixed_block("auth:bearer", &[("token", t)]));
        doc.put("auth:bearer", block, order);
    }
    if old.apikey != new.apikey {
        let block = new.apikey.as_ref().map(|k| {
            fixed_block(
                "auth:apikey",
                &[
                    ("key", &k.key),
                    ("value", &k.value),
                    ("placement", &k.placement),
                ],
            )
        });
        doc.put("auth:apikey", block, order);
    }
    if old.digest != new.digest {
        let block = new.digest.as_ref().map(|c| {
            fixed_block(
                "auth:digest",
                &[("username", &c.username), ("password", &c.password)],
            )
        });
        doc.put("auth:digest", block, order);
    }
    if old.oauth2 != new.oauth2 {
        doc.put("auth:oauth2", new.oauth2.as_ref().map(oauth2_block), order);
    }
    if old.ntlm != new.ntlm {
        let block = new.ntlm.as_ref().map(|n| {
            fixed_block(
                "auth:ntlm",
                &[
                    ("username", &n.username),
                    ("password", &n.password),
                    ("domain", &n.domain),
                ],
            )
        });
        doc.put("auth:ntlm", block, order);
    }
    if old.awsv4 != new.awsv4 {
        let block = new.awsv4.as_ref().map(|a| {
            fixed_block(
                "auth:awsv4",
                &[
                    ("accessKeyId", &a.access_key_id),
                    ("secretAccessKey", &a.secret_access_key),
                    ("sessionToken", &a.session_token),
                    ("service", &a.service),
                    ("region", &a.region),
                    ("profileName", &a.profile_name),
                ],
            )
        });
        doc.put("auth:awsv4", block, order);
    }
    if old.oauth1 != new.oauth1 {
        doc.put("auth:oauth1", new.oauth1.as_ref().map(oauth1_block), order);
    }
    if old.wsse != new.wsse {
        let block = new.wsse.as_ref().map(|c| {
            fixed_block(
                "auth:wsse",
                &[("username", &c.username), ("password", &c.password)],
            )
        });
        doc.put("auth:wsse", block, order);
    }
    if old.edgegrid != new.edgegrid {
        let block = new.edgegrid.as_ref().map(|e| {
            fixed_block(
                "auth:akamai-edgegrid",
                &[
                    ("accessToken", &e.access_token),
                    ("clientToken", &e.client_token),
                    ("clientSecret", &e.client_secret),
                    ("nonce", &e.nonce),
                    ("timestamp", &e.timestamp),
                    ("baseURL", &e.base_url),
                    ("headersToSign", &e.headers_to_sign),
                    ("maxBodySize", &e.max_body_size),
                ],
            )
        });
        doc.put("auth:akamai-edgegrid", block, order);
    }
}

// ---------------------------------------------------------------------------
// Meta and settings: merged into the block, keeping the keys the IDE does
// not know.

fn merge_pairs(doc: &BruDoc, block: &str, updates: &[(&str, Option<Value>)]) -> Vec<Pair> {
    let mut pairs = doc.block(block).map(|b| b.pairs()).unwrap_or_default();
    for (key, value) in updates {
        match (pairs.iter().position(|p| p.key == *key), value) {
            (Some(i), Some(v)) => pairs[i].value = v.clone(),
            (Some(i), None) => {
                pairs.remove(i);
            }
            (None, Some(v)) => pairs.push(Pair {
                key: key.to_string(),
                value: v.clone(),
                ..Pair::default()
            }),
            (None, None) => {}
        }
    }
    pairs
}

fn text_value(s: impl Into<String>) -> Value {
    Value::Text {
        text: s.into(),
        content_type: None,
    }
}

fn meta_updates(
    old: (&str, &str, Option<i64>, &[String]),
    new: (&str, &str, Option<i64>, &[String]),
) -> Vec<(&'static str, Option<Value>)> {
    let mut updates = Vec::new();
    if old.0 != new.0 {
        updates.push(("name", Some(text_value(new.0))));
    }
    if old.1 != new.1 {
        updates.push(("type", (!new.1.is_empty()).then(|| text_value(new.1))));
    }
    if old.2 != new.2 {
        updates.push(("seq", new.2.map(|s| text_value(s.to_string()))));
    }
    if old.3 != new.3 {
        updates.push((
            "tags",
            (!new.3.is_empty()).then(|| Value::List(new.3.to_vec())),
        ));
    }
    updates
}

fn read_settings(doc: &BruDoc) -> Settings {
    let g = |k: &str| doc.block("settings").and_then(|b| b.get(k));
    Settings {
        encode_url: g("encodeUrl").map(|v| v == "true"),
        timeout: g("timeout").and_then(|v| v.parse().ok()),
        follow_redirects: g("followRedirects").map(|v| v == "true"),
        max_redirects: g("maxRedirects").and_then(|v| v.parse().ok()),
        http_version: g("httpVersion").map(|v| v.to_string()),
    }
}

fn write_settings(doc: &mut BruDoc, old: &Settings, new: &Settings) {
    if old == new {
        return;
    }
    let mut updates: Vec<(&str, Option<Value>)> = Vec::new();
    if old.encode_url != new.encode_url {
        updates.push((
            "encodeUrl",
            new.encode_url.map(|b| text_value(b.to_string())),
        ));
    }
    if old.timeout != new.timeout {
        updates.push(("timeout", new.timeout.map(|t| text_value(t.to_string()))));
    }
    if old.follow_redirects != new.follow_redirects {
        updates.push((
            "followRedirects",
            new.follow_redirects.map(|b| text_value(b.to_string())),
        ));
    }
    if old.max_redirects != new.max_redirects {
        updates.push((
            "maxRedirects",
            new.max_redirects.map(|m| text_value(m.to_string())),
        ));
    }
    if old.http_version != new.http_version {
        updates.push(("httpVersion", new.http_version.clone().map(text_value)));
    }
    let pairs = merge_pairs(doc, "settings", &updates);
    let block = (!pairs.is_empty()).then(|| dict_block("settings", &pairs, Keys::Raw));
    doc.put("settings", block, REQUEST_ORDER);
}

// ---------------------------------------------------------------------------
// Requests

/// Reads a request.
pub fn read_request(doc: &BruDoc) -> Request {
    let meta = |k: &str| {
        doc.block("meta")
            .and_then(|b| b.pairs().into_iter().find(|p| p.key == k))
    };
    let line = doc
        .blocks
        .iter()
        .find(|b| METHOD_BLOCKS.contains(&b.name.as_str()));
    let line_get = |k: &str| line.and_then(|b| b.get(k)).unwrap_or_default();
    let method = match line {
        Some(b) if b.name == "http" => line_get("method").to_uppercase(),
        Some(b) => b.name.to_uppercase(),
        None => "GET".into(),
    };
    let tags = match meta("tags").map(|p| p.value) {
        Some(Value::List(items)) => items,
        _ => Vec::new(),
    };
    Request {
        name: meta("name").map(|p| p.text()).unwrap_or_default(),
        kind: meta("type")
            .map(|p| p.text())
            .unwrap_or_else(|| "http".into()),
        seq: meta("seq").and_then(|p| p.text().parse().ok()),
        tags,
        description: String::new(),
        method,
        url: line_get("url"),
        query: kvs(doc, "params:query"),
        path: kvs(doc, "params:path"),
        headers: kvs(doc, "headers"),
        body: Body {
            mode: BodyMode::from_bru_name(&line_get("body")),
            json: text_of(doc, "body:json"),
            text: text_of(doc, "body:text"),
            xml: text_of(doc, "body:xml"),
            sparql: text_of(doc, "body:sparql"),
            form_urlencoded: kvs(doc, "body:form-urlencoded"),
            multipart: multipart(doc),
            graphql_query: text_of(doc, "body:graphql"),
            graphql_variables: text_of(doc, "body:graphql:vars"),
            files: files(doc),
        },
        auth: read_auth(doc, AuthMode::from_bru_name(&line_get("auth"))),
        vars_req: vars(doc, "vars:pre-request"),
        vars_res: vars(doc, "vars:post-response"),
        assertions: assertions(doc),
        script_req: text_of(doc, "script:pre-request"),
        script_res: text_of(doc, "script:post-response"),
        tests: text_of(doc, "tests"),
        docs: text_of(doc, "docs"),
        settings: read_settings(doc),
        examples: doc
            .blocks
            .iter()
            .filter(|b| b.name == "example")
            .map(|b| Example {
                source: Some(ExampleSource::Bru(b.source.clone())),
                ..crate::bru_example::read_example(&b.text())
            })
            .collect(),
    }
}

/// The method block (`get { url … }`), as `jsonToBru` writes it.
fn request_line(r: &Request) -> (String, String) {
    let method = r.method.to_lowercase();
    let standard = STANDARD_METHODS.contains(&method.as_str());
    let name = if standard {
        method.clone()
    } else {
        "http".to_string()
    };
    let mut out = if standard {
        format!("{method} {{")
    } else {
        format!("http {{\n  method: {method}")
    };
    let url = if r.url.contains(['\n', '\r']) {
        format!(
            "'''\n{}\n'''",
            r.url
                .split('\n')
                .map(|l| format!("    {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    } else {
        r.url.clone()
    };
    out.push_str(&format!("\n  url: {url}"));
    out.push_str(&format!("\n  body: {}", r.body.mode.bru_name()));
    out.push_str(&format!("\n  auth: {}", r.auth.mode.bru_name()));
    out.push_str("\n}");
    (name, out)
}

/// Writes the parts of `new` that differ from `old` (what was read from
/// `doc`) into `doc`.
pub fn write_request(doc: &mut BruDoc, old: &Request, new: &Request) {
    let o = REQUEST_ORDER;
    let updates = meta_updates(
        (&old.name, &old.kind, old.seq, &old.tags),
        (&new.name, &new.kind, new.seq, &new.tags),
    );
    if !updates.is_empty() || !doc.has("meta") {
        let mut updates = updates;
        if !doc.has("meta") {
            // A new file: Bruno's order.
            updates = vec![
                ("name", Some(text_value(&new.name))),
                (
                    "type",
                    Some(text_value(if new.kind.is_empty() {
                        "http"
                    } else {
                        &new.kind
                    })),
                ),
                ("seq", new.seq.map(|s| text_value(s.to_string()))),
                (
                    "tags",
                    (!new.tags.is_empty()).then(|| Value::List(new.tags.clone())),
                ),
            ];
        }
        let pairs = merge_pairs(doc, "meta", &updates);
        doc.put("meta", Some(dict_block("meta", &pairs, Keys::Raw)), o);
    }
    let line_changed = old.method != new.method
        || old.url != new.url
        || old.body.mode != new.body.mode
        || old.auth.mode != new.auth.mode;
    if line_changed
        || !doc
            .blocks
            .iter()
            .any(|b| METHOD_BLOCKS.contains(&b.name.as_str()))
    {
        let (name, source) = request_line(new);
        doc.put_replacing(&name, &METHOD_BLOCKS, Some(source), o);
    }
    if old.query != new.query {
        doc.put(
            "params:query",
            kv_block("params:query", &new.query, Keys::Quoted),
            o,
        );
    }
    if old.path != new.path {
        // Bruno writes every path parameter as enabled, keys as they are.
        let block = (!new.path.is_empty()).then(|| {
            let pairs: Vec<Pair> = new
                .path
                .iter()
                .map(|kv| Pair {
                    disabled: false,
                    ..kv_pair(kv)
                })
                .collect();
            dict_block("params:path", &pairs, Keys::Raw)
        });
        doc.put("params:path", block, o);
    }
    if old.headers != new.headers {
        doc.put(
            "headers",
            kv_block("headers", &new.headers, Keys::Quoted),
            o,
        );
    }
    write_auth(doc, &old.auth, &new.auth, o);
    let (ob, nb) = (&old.body, &new.body);
    for (name, a, b) in [
        ("body:json", &ob.json, &nb.json),
        ("body:text", &ob.text, &nb.text),
        ("body:xml", &ob.xml, &nb.xml),
        ("body:sparql", &ob.sparql, &nb.sparql),
        ("body:graphql", &ob.graphql_query, &nb.graphql_query),
        (
            "body:graphql:vars",
            &ob.graphql_variables,
            &nb.graphql_variables,
        ),
    ] {
        if a != b {
            doc.put(name, text_or_none(name, b), o);
        }
    }
    if ob.form_urlencoded != nb.form_urlencoded {
        doc.put(
            "body:form-urlencoded",
            kv_block("body:form-urlencoded", &nb.form_urlencoded, Keys::Quoted),
            o,
        );
    }
    if ob.multipart != nb.multipart {
        doc.put("body:multipart-form", multipart_block(&nb.multipart), o);
    }
    if ob.files != nb.files {
        doc.put("body:file", files_block(&nb.files), o);
    }
    if old.vars_req != new.vars_req {
        doc.put(
            "vars:pre-request",
            vars_block("vars:pre-request", &new.vars_req),
            o,
        );
    }
    if old.vars_res != new.vars_res {
        doc.put(
            "vars:post-response",
            vars_block("vars:post-response", &new.vars_res),
            o,
        );
    }
    if old.assertions != new.assertions {
        doc.put("assert", assert_block(&new.assertions), o);
    }
    for (name, a, b) in [
        ("script:pre-request", &old.script_req, &new.script_req),
        ("script:post-response", &old.script_res, &new.script_res),
        ("tests", &old.tests, &new.tests),
        ("docs", &old.docs, &new.docs),
    ] {
        if a != b {
            doc.put(name, text_or_none(name, b), o);
        }
    }
    write_settings(doc, &old.settings, &new.settings);
    if old.examples != new.examples {
        let sources = new
            .examples
            .iter()
            .map(|e| match &e.source {
                Some(ExampleSource::Bru(source)) => source.clone(),
                _ => crate::bru_example::example_block(e),
            })
            .collect();
        doc.put_all("example", sources, o);
    }
}

// ---------------------------------------------------------------------------
// Folders and the collection

/// What `collection.bru` or `folder.bru` gives the requests under it.
pub fn read_defaults(doc: &BruDoc) -> Defaults {
    let mode = AuthMode::from_bru_name(&get(doc, "auth", "mode"));
    Defaults {
        headers: kvs(doc, "headers"),
        auth: read_auth(doc, mode),
        vars_req: vars(doc, "vars:pre-request"),
        vars_res: vars(doc, "vars:post-response"),
        script_req: text_of(doc, "script:pre-request"),
        script_res: text_of(doc, "script:post-response"),
        tests: text_of(doc, "tests"),
        docs: text_of(doc, "docs"),
    }
}

pub fn write_defaults(doc: &mut BruDoc, old: &Defaults, new: &Defaults) {
    let o = FOLDER_ORDER;
    if old.headers != new.headers {
        doc.put(
            "headers",
            kv_block("headers", &new.headers, Keys::Quoted),
            o,
        );
    }
    if old.auth.mode != new.auth.mode {
        let block = (new.auth.mode != AuthMode::None || doc.has("auth"))
            .then(|| fixed_block("auth", &[("mode", new.auth.mode.bru_name())]));
        doc.put("auth", block, o);
    }
    write_auth(doc, &old.auth, &new.auth, o);
    if old.vars_req != new.vars_req {
        doc.put(
            "vars:pre-request",
            vars_block("vars:pre-request", &new.vars_req),
            o,
        );
    }
    if old.vars_res != new.vars_res {
        doc.put(
            "vars:post-response",
            vars_block("vars:post-response", &new.vars_res),
            o,
        );
    }
    for (name, a, b) in [
        ("script:pre-request", &old.script_req, &new.script_req),
        ("script:post-response", &old.script_res, &new.script_res),
        ("tests", &old.tests, &new.tests),
        ("docs", &old.docs, &new.docs),
    ] {
        if a != b {
            doc.put(name, text_or_none(name, b), o);
        }
    }
}

pub fn read_folder(doc: &BruDoc) -> Folder {
    let meta = doc.block("meta");
    Folder {
        name: meta.and_then(|b| b.get("name")).unwrap_or_default(),
        seq: meta.and_then(|b| b.get("seq")).and_then(|s| s.parse().ok()),
        tags: meta
            .and_then(|b| b.pairs().into_iter().find(|p| p.key == "tags"))
            .and_then(|p| match p.value {
                Value::List(items) => Some(items),
                _ => None,
            })
            .unwrap_or_default(),
        defaults: read_defaults(doc),
    }
}

pub fn write_folder(doc: &mut BruDoc, old: &Folder, new: &Folder) {
    if old.name != new.name || old.seq != new.seq || old.tags != new.tags {
        let mut updates = vec![("name", Some(text_value(&new.name)))];
        if old.seq != new.seq {
            updates.push(("seq", new.seq.map(|s| text_value(s.to_string()))));
        }
        if old.tags != new.tags {
            updates.push((
                "tags",
                (!new.tags.is_empty()).then(|| Value::List(new.tags.clone())),
            ));
        }
        let pairs = merge_pairs(doc, "meta", &updates);
        doc.put(
            "meta",
            Some(dict_block("meta", &pairs, Keys::Raw)),
            FOLDER_ORDER,
        );
    }
    write_defaults(doc, &old.defaults, &new.defaults);
}

// ---------------------------------------------------------------------------
// Environments

/// Reads `environments/<name>.bru`; the name is the file's.
pub fn read_environment(doc: &BruDoc, name: &str) -> Environment {
    let mut vars: Vec<EnvVar> = doc
        .block("vars")
        .map(|b| {
            b.pairs()
                .iter()
                .map(|p| EnvVar {
                    name: p.key.clone(),
                    value: p.text(),
                    enabled: !p.disabled,
                    secret: false,
                    annotations: p.annotations.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(secret) = doc.block("vars:secret") {
        for item in secret.items() {
            let (enabled, name) = match item.strip_prefix('~') {
                Some(n) => (false, n.to_string()),
                None => (true, item),
            };
            vars.push(EnvVar {
                name,
                value: String::new(),
                enabled,
                secret: true,
                annotations: Vec::new(),
            });
        }
    }
    Environment {
        name: name.to_string(),
        color: doc
            .block("color")
            .map(|b| b.line_value())
            .unwrap_or_default(),
        vars,
    }
}

pub fn write_environment(doc: &mut BruDoc, old: &Environment, new: &Environment) {
    doc.separator = "\n".into();
    let plain = |e: &Environment| {
        e.vars
            .iter()
            .filter(|v| !v.secret)
            .cloned()
            .collect::<Vec<_>>()
    };
    let secret = |e: &Environment| {
        e.vars
            .iter()
            .filter(|v| v.secret)
            .map(|v| (v.name.clone(), v.enabled))
            .collect::<Vec<_>>()
    };
    if plain(old) != plain(new) || !doc.has("vars") {
        let pairs: Vec<Pair> = plain(new)
            .iter()
            .map(|v| Pair {
                annotations: v.annotations.clone(),
                disabled: !v.enabled,
                key: v.name.clone(),
                value: text_value(&v.value),
            })
            .collect();
        doc.put(
            "vars",
            Some(dict_block("vars", &pairs, Keys::Raw)),
            ENV_ORDER,
        );
    }
    if secret(old) != secret(new) {
        let items: Vec<String> = secret(new)
            .into_iter()
            .map(|(n, enabled)| if enabled { n } else { format!("~{n}") })
            .collect();
        doc.put(
            "vars:secret",
            (!items.is_empty()).then(|| items_block("vars:secret", &items)),
            ENV_ORDER,
        );
    }
    if old.color != new.color {
        doc.put(
            "color",
            (!new.color.is_empty()).then(|| format!("color: {}", new.color)),
            ENV_ORDER,
        );
    }
}
