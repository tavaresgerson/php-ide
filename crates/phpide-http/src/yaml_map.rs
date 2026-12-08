//! The model read from and written to OpenCollection YAML.
//!
//! The mapping is `bruno-filestore`'s (`formats/yml`). Writing takes the
//! model as it was read and as it is now, and replaces only the parts that
//! changed; keys the IDE does not know stay in the tree, in their place.

use crate::model::*;
use crate::yaml::Node;

const REQUEST_KEYS: &[&str] = &[
    "info", "http", "graphql", "runtime", "settings", "examples", "docs",
];
const INFO_KEYS: &[&str] = &["name", "type", "seq", "tags", "description"];
const HTTP_KEYS: &[&str] = &["method", "url", "headers", "params", "body", "auth"];
const RUNTIME_KEYS: &[&str] = &["variables", "scripts", "assertions", "actions"];
const SETTINGS_KEYS: &[&str] = &[
    "encodeUrl",
    "timeout",
    "followRedirects",
    "maxRedirects",
    "forwardAuthorizationHeader",
    "omitHeaders",
    "httpVersion",
];
const FOLDER_KEYS: &[&str] = &["info", "request", "docs"];
const COLLECTION_KEYS: &[&str] = &[
    "opencollection",
    "info",
    "config",
    "request",
    "docs",
    "bundled",
    "extensions",
];
const DEFAULTS_KEYS: &[&str] = &["headers", "auth", "variables", "actions", "scripts"];
const ENV_KEYS: &[&str] = &["name", "extends", "color", "variables", "externalSecrets"];

/// The data types Bruno writes as `{ type, data }`.
const TYPED: [&str; 3] = ["number", "boolean", "object"];

fn text(node: Option<&Node>) -> String {
    node.map(Node::text).unwrap_or_default()
}

fn flag(node: Option<&Node>) -> bool {
    node.and_then(Node::as_bool).unwrap_or(false)
}

/// A description: a string, or `{ content }`.
fn description(item: &Node) -> String {
    match item.get("description") {
        Some(Node::Map(_)) => text(item.at(&["description", "content"])),
        other => text(other),
    }
}

fn map(entries: Vec<(&str, Node)>) -> Node {
    Node::Map(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn s(value: &str) -> Node {
    Node::str(value)
}

// ---------------------------------------------------------------------------
// Lists

fn key_values(node: Option<&Node>) -> Vec<KeyValue> {
    node.map(Node::as_seq)
        .unwrap_or_default()
        .iter()
        .map(|item| KeyValue {
            name: text(item.get("name")),
            value: text(item.get("value")),
            enabled: !flag(item.get("disabled")),
            description: description(item),
            annotations: Vec::new(),
        })
        .collect()
}

fn key_value_node(kv: &KeyValue, extra: Option<(&str, Node)>) -> Node {
    let mut entries = vec![("name", s(&kv.name)), ("value", s(&kv.value))];
    if let Some(extra) = extra {
        entries.push(extra);
    }
    if !kv.description.trim().is_empty() {
        entries.push(("description", s(&kv.description)));
    }
    if !kv.enabled {
        entries.push(("disabled", Node::Bool(true)));
    }
    map(entries)
}

fn seq_or_none(items: Vec<Node>) -> Option<Node> {
    (!items.is_empty()).then_some(Node::Seq(items))
}

/// `@number` and friends from `{ type, data }`.
fn typed_value(value: Option<&Node>) -> (String, Vec<String>) {
    match value {
        Some(v @ Node::Map(_)) if v.get("type").is_some() => {
            let kind = text(v.get("type"));
            let annotations = if TYPED.contains(&kind.as_str()) {
                vec![format!("@{kind}")]
            } else {
                Vec::new()
            };
            (text(v.get("data")), annotations)
        }
        other => (text(other), Vec::new()),
    }
}

fn typed_node(value: &str, annotations: &[String]) -> Node {
    match annotations
        .iter()
        .find_map(|a| a.strip_prefix('@').filter(|k| TYPED.contains(k)))
    {
        Some(kind) => map(vec![("type", s(kind)), ("data", s(value))]),
        None => s(value),
    }
}

fn variables(node: Option<&Node>) -> Vec<Variable> {
    node.map(Node::as_seq)
        .unwrap_or_default()
        .iter()
        .map(|item| {
            let (value, annotations) = typed_value(item.get("value"));
            Variable {
                name: text(item.get("name")),
                value,
                enabled: !flag(item.get("disabled")),
                local: false,
                description: description(item),
                annotations,
            }
        })
        .collect()
}

fn variables_node(vars: &[Variable]) -> Option<Node> {
    seq_or_none(
        vars.iter()
            .map(|v| {
                let mut entries = vec![
                    ("name", s(&v.name)),
                    ("value", typed_node(&v.value, &v.annotations)),
                ];
                if !v.description.trim().is_empty() {
                    entries.push(("description", s(&v.description)));
                }
                if !v.enabled {
                    entries.push(("disabled", Node::Bool(true)));
                }
                map(entries)
            })
            .collect(),
    )
}

/// Post-response variables: `set-variable` actions after the response.
fn actions(node: Option<&Node>) -> Vec<Variable> {
    node.map(Node::as_seq)
        .unwrap_or_default()
        .iter()
        .filter(|a| {
            text(a.get("type")) == "set-variable" && text(a.get("phase")) == "after-response"
        })
        .map(|a| Variable {
            name: text(a.at(&["variable", "name"])),
            value: text(a.at(&["selector", "expression"])),
            enabled: !flag(a.get("disabled")),
            local: text(a.at(&["variable", "scope"])) == "request",
            description: description(a),
            annotations: Vec::new(),
        })
        .collect()
}

fn actions_node(vars: &[Variable]) -> Option<Node> {
    seq_or_none(
        vars.iter()
            .map(|v| {
                let mut entries = vec![
                    ("type", s("set-variable")),
                    ("phase", s("after-response")),
                    (
                        "selector",
                        map(vec![("expression", s(&v.value)), ("method", s("jsonq"))]),
                    ),
                    (
                        "variable",
                        map(vec![
                            ("name", s(&v.name)),
                            ("scope", s(if v.local { "request" } else { "runtime" })),
                        ]),
                    ),
                ];
                if !v.description.trim().is_empty() {
                    entries.push(("description", s(&v.description)));
                }
                if !v.enabled {
                    entries.push(("disabled", Node::Bool(true)));
                }
                map(entries)
            })
            .collect(),
    )
}

fn assertions(node: Option<&Node>) -> Vec<Assertion> {
    node.map(Node::as_seq)
        .unwrap_or_default()
        .iter()
        .map(|a| {
            let operator = text(a.get("operator"));
            let value = a.get("value").map(Node::text);
            Assertion {
                expression: text(a.get("expression")),
                value: Assertion::compose(
                    if operator.is_empty() { "eq" } else { &operator },
                    value.as_deref(),
                ),
                enabled: !flag(a.get("disabled")),
                description: description(a),
                annotations: Vec::new(),
            }
        })
        .collect()
}

fn assertions_node(items: &[Assertion]) -> Option<Node> {
    seq_or_none(
        items
            .iter()
            .map(|a| {
                let (operator, value) = a.operator();
                let mut entries = vec![("expression", s(&a.expression)), ("operator", s(operator))];
                if let Some(v) = value {
                    entries.push(("value", s(v)));
                }
                if !a.description.trim().is_empty() {
                    entries.push(("description", s(&a.description)));
                }
                if !a.enabled {
                    entries.push(("disabled", Node::Bool(true)));
                }
                map(entries)
            })
            .collect(),
    )
}

/// `(before request, after response, tests)`.
fn scripts(node: Option<&Node>) -> (String, String, String) {
    let mut out = (String::new(), String::new(), String::new());
    for script in node.map(Node::as_seq).unwrap_or_default() {
        let code = text(script.get("code"));
        match text(script.get("type")).as_str() {
            "before-request" => out.0 = code,
            "after-response" => out.1 = code,
            "tests" => out.2 = code,
            _ => {}
        }
    }
    out
}

/// The scripts, keeping the ones of other kinds (gRPC) that were there.
fn scripts_node(old: Option<&Node>, req: &str, res: &str, tests: &str) -> Option<Node> {
    let mut items = Vec::new();
    for (kind, code) in [("before-request", req), ("after-response", res)] {
        if !code.trim().is_empty() {
            items.push(map(vec![("type", s(kind)), ("code", s(code))]));
        }
    }
    for other in old.map(Node::as_seq).unwrap_or_default() {
        if !matches!(
            text(other.get("type")).as_str(),
            "before-request" | "after-response" | "tests"
        ) {
            items.push(other.clone());
        }
    }
    if !tests.trim().is_empty() {
        items.push(map(vec![("type", s("tests")), ("code", s(tests))]));
    }
    seq_or_none(items)
}

// ---------------------------------------------------------------------------
// Body

fn read_body(node: Option<&Node>, graphql: bool) -> Body {
    let mut body = Body::default();
    // A GraphQL request's body is its query, even before it has one.
    if graphql {
        body.mode = BodyMode::GraphQl;
    }
    let Some(node) = node else { return body };
    if graphql {
        body.graphql_query = text(node.get("query"));
        body.graphql_variables = text(node.get("variables"));
        return body;
    }
    let data = node.get("data");
    match text(node.get("type")).as_str() {
        "json" => (body.mode, body.json) = (BodyMode::Json, text(data)),
        "text" => (body.mode, body.text) = (BodyMode::Text, text(data)),
        "xml" => (body.mode, body.xml) = (BodyMode::Xml, text(data)),
        "sparql" => (body.mode, body.sparql) = (BodyMode::Sparql, text(data)),
        "form-urlencoded" => {
            (body.mode, body.form_urlencoded) = (BodyMode::FormUrlEncoded, key_values(data))
        }
        "multipart-form" => {
            body.mode = BodyMode::MultipartForm;
            body.multipart = data
                .map(Node::as_seq)
                .unwrap_or_default()
                .iter()
                .map(|f| {
                    let is_file = text(f.get("type")) == "file";
                    MultipartField {
                        name: text(f.get("name")),
                        value: if is_file {
                            String::new()
                        } else {
                            text(f.get("value"))
                        },
                        files: if is_file {
                            f.get("value")
                                .map(Node::as_seq)
                                .unwrap_or_default()
                                .iter()
                                .map(Node::text)
                                .collect()
                        } else {
                            Vec::new()
                        },
                        is_file,
                        content_type: text(f.get("contentType")),
                        enabled: !flag(f.get("disabled")),
                        description: description(f),
                        annotations: Vec::new(),
                    }
                })
                .collect();
        }
        "file" => {
            body.mode = BodyMode::File;
            body.files = data
                .map(Node::as_seq)
                .unwrap_or_default()
                .iter()
                .map(|f| FileBody {
                    path: text(f.get("filePath")),
                    content_type: text(f.get("contentType")),
                    selected: flag(f.get("selected")),
                    description: description(f),
                    annotations: Vec::new(),
                })
                .collect();
        }
        other => body.mode = BodyMode::Other(other.to_string()),
    }
    body
}

/// The body that is sent (`toOpenCollectionBody`); `None` for none.
fn body_node(body: &Body) -> Option<Node> {
    let raw = |kind: &str, data: &str| Some(map(vec![("type", s(kind)), ("data", s(data))]));
    let with_items = |kind: &str, items: Vec<Node>| {
        let mut entries = vec![("type", s(kind))];
        if !items.is_empty() {
            entries.push(("data", Node::Seq(items)));
        }
        Some(map(entries))
    };
    match &body.mode {
        BodyMode::None | BodyMode::Other(_) => None,
        BodyMode::Json => raw("json", &body.json),
        BodyMode::Text => raw("text", &body.text),
        BodyMode::Xml => raw("xml", &body.xml),
        BodyMode::Sparql => raw("sparql", &body.sparql),
        BodyMode::FormUrlEncoded => with_items(
            "form-urlencoded",
            body.form_urlencoded
                .iter()
                .map(|kv| key_value_node(kv, None))
                .collect(),
        ),
        BodyMode::MultipartForm => with_items(
            "multipart-form",
            body.multipart
                .iter()
                .map(|f| {
                    let value = if f.is_file {
                        Node::Seq(f.files.iter().map(|p| s(p)).collect())
                    } else {
                        s(&f.value)
                    };
                    let mut entries = vec![
                        ("name", s(&f.name)),
                        ("type", s(if f.is_file { "file" } else { "text" })),
                        ("value", value),
                    ];
                    if !f.content_type.trim().is_empty() {
                        entries.push(("contentType", s(&f.content_type)));
                    }
                    if !f.description.trim().is_empty() {
                        entries.push(("description", s(&f.description)));
                    }
                    if !f.enabled {
                        entries.push(("disabled", Node::Bool(true)));
                    }
                    map(entries)
                })
                .collect(),
        ),
        BodyMode::File => with_items(
            "file",
            body.files
                .iter()
                .map(|f| {
                    let mut entries = vec![
                        ("filePath", s(&f.path)),
                        ("contentType", s(&f.content_type)),
                        ("selected", Node::Bool(f.selected)),
                    ];
                    if !f.description.trim().is_empty() {
                        entries.push(("description", s(&f.description)));
                    }
                    map(entries)
                })
                .collect(),
        ),
        BodyMode::GraphQl => {
            let mut entries = Vec::new();
            if !body.graphql_query.is_empty() {
                entries.push(("query", s(&body.graphql_query)));
            }
            if !body.graphql_variables.is_empty() {
                entries.push(("variables", s(&body.graphql_variables)));
            }
            (!entries.is_empty()).then(|| map(entries))
        }
    }
}

// ---------------------------------------------------------------------------
// Authentication

fn read_auth(node: Option<&Node>) -> Auth {
    let mut auth = Auth::default();
    let Some(node) = node else { return auth };
    if node.as_str() == Some("inherit") {
        auth.mode = AuthMode::Inherit;
        return auth;
    }
    let g = |k: &str| text(node.get(k));
    match g("type").as_str() {
        "" | "none" => {}
        "inherit" => auth.mode = AuthMode::Inherit,
        "basic" => {
            auth.mode = AuthMode::Basic;
            auth.basic = Some(Credentials {
                username: g("username"),
                password: g("password"),
            });
        }
        "digest" => {
            auth.mode = AuthMode::Digest;
            auth.digest = Some(Credentials {
                username: g("username"),
                password: g("password"),
            });
        }
        "bearer" => {
            auth.mode = AuthMode::Bearer;
            auth.bearer = Some(g("token"));
        }
        "apikey" => {
            auth.mode = AuthMode::ApiKey;
            let placement = match g("placement").as_str() {
                "query" => "queryparams".to_string(),
                other => other.to_string(),
            };
            auth.apikey = Some(ApiKey {
                key: g("key"),
                value: g("value"),
                placement,
            });
        }
        "oauth2" => {
            auth.mode = AuthMode::OAuth2;
            let t = |path: &[&str]| text(node.at(path));
            let (token_placement, prefix, query_key) = match node.at(&["tokenConfig", "placement"])
            {
                Some(p) if p.get("query").is_some() => {
                    ("url".to_string(), String::new(), text(p.get("query")))
                }
                Some(p) => ("header".to_string(), text(p.get("header")), String::new()),
                None => ("header".to_string(), String::new(), String::new()),
            };
            let pkce = match node.get("pkce") {
                Some(p) => !flag(p.get("disabled")),
                None => false,
            };
            let grant_type = match g("flow").as_str() {
                "resource_owner_password_credentials" => "password".to_string(),
                other => other.to_string(),
            };
            let source = t(&["tokenConfig", "source"]);
            auth.oauth2 = Some(OAuth2 {
                grant_type,
                callback_url: g("callbackUrl"),
                authorization_url: g("authorizationUrl"),
                access_token_url: g("accessTokenUrl"),
                refresh_token_url: g("refreshTokenUrl"),
                username: t(&["resourceOwner", "username"]),
                password: t(&["resourceOwner", "password"]),
                client_id: t(&["credentials", "clientId"]),
                client_secret: t(&["credentials", "clientSecret"]),
                scope: g("scope"),
                state: g("state"),
                pkce,
                credentials_placement: t(&["credentials", "placement"]),
                credentials_id: t(&["tokenConfig", "id"]),
                token_source: if source.is_empty() {
                    "access_token".into()
                } else {
                    source
                },
                token_placement,
                token_header_prefix: prefix,
                token_query_key: query_key,
                auto_fetch_token: node
                    .at(&["settings", "autoFetchToken"])
                    .and_then(Node::as_bool)
                    .unwrap_or(true),
                auto_refresh_token: flag(node.at(&["settings", "autoRefreshToken"])),
            });
        }
        "ntlm" => {
            auth.mode = AuthMode::Ntlm;
            auth.ntlm = Some(Ntlm {
                username: g("username"),
                password: g("password"),
                domain: g("domain"),
            });
        }
        "awsv4" => {
            auth.mode = AuthMode::AwsV4;
            auth.awsv4 = Some(AwsV4 {
                access_key_id: g("accessKeyId"),
                secret_access_key: g("secretAccessKey"),
                session_token: g("sessionToken"),
                service: g("service"),
                region: g("region"),
                profile_name: g("profileName"),
            });
        }
        "oauth1" => {
            auth.mode = AuthMode::OAuth1;
            // `privateKey`: `{type: file|text, value}`, or the text itself.
            let (private_key, private_key_file) = match node.get("privateKey") {
                Some(k) if k.get("value").is_some() || k.get("type").is_some() => {
                    (text(k.get("value")), text(k.get("type")) == "file")
                }
                other => (text(other), false),
            };
            auth.oauth1 = Some(OAuth1 {
                consumer_key: g("consumerKey"),
                consumer_secret: g("consumerSecret"),
                access_token: g("accessToken"),
                token_secret: g("accessTokenSecret"),
                callback_url: g("callbackUrl"),
                verifier: g("verifier"),
                signature_method: g("signatureMethod"),
                private_key,
                private_key_file,
                private_key_passphrase: g("privateKeyPassphrase"),
                timestamp: g("timestamp"),
                nonce: g("nonce"),
                version: g("version"),
                realm: g("realm"),
                placement: g("placement"),
                include_body_hash: flag(node.get("includeBodyHash")),
            });
        }
        "wsse" => {
            auth.mode = AuthMode::Wsse;
            auth.wsse = Some(Credentials {
                username: g("username"),
                password: g("password"),
            });
        }
        "akamai-edgegrid" => {
            auth.mode = AuthMode::EdgeGrid;
            auth.edgegrid = Some(EdgeGrid {
                access_token: g("accessToken"),
                client_token: g("clientToken"),
                client_secret: g("clientSecret"),
                nonce: g("nonce"),
                timestamp: g("timestamp"),
                base_url: g("baseURL"),
                headers_to_sign: g("headersToSign"),
                max_body_size: g("maxBodySize"),
            });
        }
        other => auth.mode = AuthMode::Other(other.to_string()),
    }
    auth
}

/// `type` and the fields of `entries` that have a value (Bruno writes the
/// strings it has; what it read as missing stays out).
fn fields_node(kind: &str, entries: &[(&'static str, &str)]) -> Node {
    let mut e = vec![("type", s(kind))];
    for (k, v) in entries {
        non_empty(&mut e, k, v);
    }
    map(e)
}

/// OAuth 1 (`buildOAuth1Auth`): the key as `{type, value}`.
fn oauth1_node(o: &OAuth1) -> Node {
    let mut node = fields_node(
        "oauth1",
        &[
            ("consumerKey", &o.consumer_key),
            ("consumerSecret", &o.consumer_secret),
            ("accessToken", &o.access_token),
            ("accessTokenSecret", &o.token_secret),
            ("callbackUrl", &o.callback_url),
            ("verifier", &o.verifier),
            ("signatureMethod", &o.signature_method),
        ],
    );
    let Node::Map(e) = &mut node else {
        return node;
    };
    if !o.private_key.is_empty() || o.private_key_file {
        e.push((
            "privateKey".into(),
            map(vec![
                ("type", s(if o.private_key_file { "file" } else { "text" })),
                ("value", s(&o.private_key)),
            ]),
        ));
    }
    if !o.private_key_passphrase.is_empty() {
        e.push(("privateKeyPassphrase".into(), s(&o.private_key_passphrase)));
    }
    for (k, v) in [
        ("timestamp", &o.timestamp),
        ("nonce", &o.nonce),
        ("version", &o.version),
        ("realm", &o.realm),
        ("placement", &o.placement),
    ] {
        if !v.is_empty() {
            e.push((k.into(), s(v)));
        }
    }
    e.push(("includeBodyHash".into(), Node::Bool(o.include_body_hash)));
    node
}

/// EdgeGrid (`buildEdgeGridAuth`): `maxBodySize` only as a number.
fn edgegrid_node(g: &EdgeGrid) -> Node {
    let mut node = fields_node(
        "akamai-edgegrid",
        &[
            ("accessToken", &g.access_token),
            ("clientToken", &g.client_token),
            ("clientSecret", &g.client_secret),
            ("nonce", &g.nonce),
            ("timestamp", &g.timestamp),
            ("baseURL", &g.base_url),
            ("headersToSign", &g.headers_to_sign),
        ],
    );
    if let (Ok(n), Node::Map(entries)) = (g.max_body_size.trim().parse::<i64>(), &mut node) {
        entries.push(("maxBodySize".into(), Node::Int(n)));
    }
    node
}

fn non_empty(entries: &mut Vec<(&str, Node)>, key: &'static str, value: &str) {
    if !value.is_empty() {
        entries.push((key, s(value)));
    }
}

fn oauth2_node(o: &OAuth2) -> Node {
    let flow = if o.grant_type == "password" {
        "resource_owner_password_credentials"
    } else {
        o.grant_type.as_str()
    };
    let mut e: Vec<(&str, Node)> = vec![("type", s("oauth2")), ("flow", s(flow))];
    let credentials = || {
        let mut c = Vec::new();
        non_empty(&mut c, "clientId", &o.client_id);
        non_empty(&mut c, "clientSecret", &o.client_secret);
        non_empty(&mut c, "placement", &o.credentials_placement);
        (!c.is_empty()).then(|| map(c))
    };
    match o.grant_type.as_str() {
        "authorization_code" => {
            non_empty(&mut e, "authorizationUrl", &o.authorization_url);
            non_empty(&mut e, "accessTokenUrl", &o.access_token_url);
            non_empty(&mut e, "refreshTokenUrl", &o.refresh_token_url);
            non_empty(&mut e, "callbackUrl", &o.callback_url);
            if let Some(c) = credentials() {
                e.push(("credentials", c));
            }
            non_empty(&mut e, "scope", &o.scope);
            non_empty(&mut e, "state", &o.state);
            e.push((
                "pkce",
                if o.pkce {
                    Node::map()
                } else {
                    map(vec![("disabled", Node::Bool(true))])
                },
            ));
        }
        "implicit" => {
            non_empty(&mut e, "authorizationUrl", &o.authorization_url);
            non_empty(&mut e, "callbackUrl", &o.callback_url);
            if !o.client_id.is_empty() {
                e.push(("credentials", map(vec![("clientId", s(&o.client_id))])));
            }
            non_empty(&mut e, "scope", &o.scope);
            non_empty(&mut e, "state", &o.state);
        }
        _ => {
            non_empty(&mut e, "accessTokenUrl", &o.access_token_url);
            non_empty(&mut e, "refreshTokenUrl", &o.refresh_token_url);
            if let Some(c) = credentials() {
                e.push(("credentials", c));
            }
            if o.grant_type == "password" {
                let mut r = Vec::new();
                non_empty(&mut r, "username", &o.username);
                non_empty(&mut r, "password", &o.password);
                if !r.is_empty() {
                    e.push(("resourceOwner", map(r)));
                }
            }
            non_empty(&mut e, "scope", &o.scope);
        }
    }
    let mut token = Vec::new();
    non_empty(&mut token, "id", &o.credentials_id);
    let placement = if o.token_placement == "url" {
        map(vec![("query", s(&o.token_query_key))])
    } else {
        map(vec![("header", s(&o.token_header_prefix))])
    };
    token.push(("placement", placement));
    token.push((
        "source",
        s(if o.token_source.is_empty() {
            "access_token"
        } else {
            &o.token_source
        }),
    ));
    e.push(("tokenConfig", map(token)));
    let mut settings = vec![("autoFetchToken", Node::Bool(o.auto_fetch_token))];
    if o.grant_type != "implicit" {
        settings.push(("autoRefreshToken", Node::Bool(o.auto_refresh_token)));
    }
    e.push(("settings", map(settings)));
    map(e)
}

/// The auth that is used (`toOpenCollectionAuth`); `None` for none. Keys of
/// the old node the IDE does not write (OAuth 2 additional parameters) stay.
fn auth_node(auth: &Auth, old: Option<&Node>) -> Option<Node> {
    let creds = |kind: &str, c: &Option<Credentials>| {
        let c = c.clone().unwrap_or_default();
        map(vec![
            ("type", s(kind)),
            ("username", s(&c.username)),
            ("password", s(&c.password)),
        ])
    };
    let mut node = match &auth.mode {
        AuthMode::None => return None,
        AuthMode::Inherit => return Some(s("inherit")),
        AuthMode::Other(_) => return old.cloned(),
        AuthMode::Basic => creds("basic", &auth.basic),
        AuthMode::Digest => creds("digest", &auth.digest),
        AuthMode::Bearer => map(vec![
            ("type", s("bearer")),
            ("token", s(auth.bearer.as_deref().unwrap_or(""))),
        ]),
        AuthMode::ApiKey => {
            let k = auth.apikey.clone().unwrap_or_default();
            let mut e = vec![
                ("type", s("apikey")),
                ("key", s(&k.key)),
                ("value", s(&k.value)),
            ];
            match k.placement.as_str() {
                "header" => e.push(("placement", s("header"))),
                "queryparams" => e.push(("placement", s("query"))),
                _ => {}
            }
            map(e)
        }
        AuthMode::OAuth2 => oauth2_node(&auth.oauth2.clone().unwrap_or_default()),
        AuthMode::Ntlm => {
            let n = auth.ntlm.clone().unwrap_or_default();
            fields_node(
                "ntlm",
                &[
                    ("username", &n.username),
                    ("password", &n.password),
                    ("domain", &n.domain),
                ],
            )
        }
        AuthMode::AwsV4 => {
            let a = auth.awsv4.clone().unwrap_or_default();
            fields_node(
                "awsv4",
                &[
                    ("accessKeyId", &a.access_key_id),
                    ("secretAccessKey", &a.secret_access_key),
                    ("sessionToken", &a.session_token),
                    ("service", &a.service),
                    ("region", &a.region),
                    ("profileName", &a.profile_name),
                ],
            )
        }
        AuthMode::OAuth1 => oauth1_node(&auth.oauth1.clone().unwrap_or_default()),
        AuthMode::Wsse => creds("wsse", &auth.wsse),
        AuthMode::EdgeGrid => edgegrid_node(&auth.edgegrid.clone().unwrap_or_default()),
    };
    if let (Some(Node::Map(old_entries)), Node::Map(entries)) = (old, &mut node) {
        let same_type = old_entries
            .iter()
            .any(|(k, v)| k == "type" && entries.iter().any(|(k2, v2)| k2 == "type" && v2 == v));
        if same_type {
            for (i, (k, v)) in old_entries.iter().enumerate() {
                if k == "additionalParameters" && !entries.iter().any(|(e, _)| e == k) {
                    // In its place: before the next old key that is in the new node.
                    let at = old_entries[i + 1..]
                        .iter()
                        .find_map(|(next, _)| entries.iter().position(|(e, _)| e == next))
                        .unwrap_or(entries.len());
                    entries.insert(at, (k.clone(), v.clone()));
                }
            }
        }
    }
    Some(node)
}

// ---------------------------------------------------------------------------
// Requests

/// Reads a request file.
pub fn read_request(doc: &Node) -> Request {
    let graphql = doc.get("graphql").is_some() || text(doc.at(&["info", "type"])) == "graphql";
    let block = if graphql { "graphql" } else { "http" };
    let http = |k: &str| doc.at(&[block, k]);
    let params = http("params").map(Node::as_seq).unwrap_or_default();
    let by_kind = |kind: &str| {
        params
            .iter()
            .filter(|p| text(p.get("type")) == kind || (kind == "query" && p.get("type").is_none()))
            .map(|item| KeyValue {
                name: text(item.get("name")),
                value: text(item.get("value")),
                enabled: !flag(item.get("disabled")),
                description: description(item),
                annotations: Vec::new(),
            })
            .collect::<Vec<_>>()
    };
    let (script_req, script_res, tests) = scripts(doc.at(&["runtime", "scripts"]));
    let settings = doc.get("settings");
    let docs = match doc.get("docs") {
        Some(Node::Map(_)) => text(doc.at(&["docs", "content"])),
        other => text(other),
    };
    let method = text(http("method"));
    Request {
        name: text(doc.at(&["info", "name"])),
        kind: if graphql {
            "graphql".into()
        } else {
            "http".into()
        },
        seq: doc.at(&["info", "seq"]).and_then(Node::as_i64),
        tags: doc
            .at(&["info", "tags"])
            .map(Node::as_seq)
            .unwrap_or_default()
            .iter()
            .map(Node::text)
            .collect(),
        description: description(doc.get("info").unwrap_or(&Node::Null)),
        method: if method.is_empty() {
            if graphql { "POST" } else { "GET" }.into()
        } else {
            method.to_uppercase()
        },
        url: text(http("url")),
        query: by_kind("query"),
        path: by_kind("path"),
        headers: key_values(http("headers")),
        body: read_body(http("body"), graphql),
        auth: read_auth(http("auth")),
        vars_req: variables(doc.at(&["runtime", "variables"])),
        vars_res: actions(doc.at(&["runtime", "actions"])),
        assertions: assertions(doc.at(&["runtime", "assertions"])),
        script_req,
        script_res,
        tests,
        docs,
        settings: Settings {
            encode_url: settings
                .and_then(|s| s.get("encodeUrl"))
                .and_then(Node::as_bool),
            timeout: settings
                .and_then(|s| s.get("timeout"))
                .and_then(Node::as_i64),
            follow_redirects: settings
                .and_then(|s| s.get("followRedirects"))
                .and_then(Node::as_bool),
            max_redirects: settings
                .and_then(|s| s.get("maxRedirects"))
                .and_then(Node::as_i64),
            http_version: settings
                .and_then(|s| s.get("httpVersion"))
                .and_then(Node::as_str)
                .map(str::to_string),
        },
        examples: doc
            .get("examples")
            .map(Node::as_seq)
            .unwrap_or_default()
            .iter()
            .map(read_example)
            .collect(),
    }
}

fn params_node(query: &[KeyValue], path: &[KeyValue]) -> Option<Node> {
    seq_or_none(
        query
            .iter()
            .map(|kv| key_value_node(kv, Some(("type", s("query")))))
            .chain(
                path.iter()
                    .map(|kv| key_value_node(kv, Some(("type", s("path"))))),
            )
            .collect(),
    )
}

/// Writes the parts of `new` that differ from `old` (what was read from
/// `doc`) into `doc`. An empty `doc` gets the whole request, with Bruno's
/// default settings.
pub fn write_request(doc: &mut Node, old: &Request, new: &Request) {
    let fresh = !doc.is_map() || doc.is_empty_map();
    if fresh {
        *doc = Node::map();
    }
    if fresh
        || (&old.name, &old.kind, old.seq, &old.tags, &old.description)
            != (&new.name, &new.kind, new.seq, &new.tags, &new.description)
    {
        let info = doc.map_at("info", REQUEST_KEYS);
        info.set(
            "name",
            s(if new.name.is_empty() {
                "Untitled Request"
            } else {
                &new.name
            }),
            INFO_KEYS,
        );
        info.set(
            "type",
            s(if new.kind == "graphql" {
                "graphql"
            } else {
                "http"
            }),
            INFO_KEYS,
        );
        info.set_or_remove("seq", new.seq.filter(|s| *s != 0).map(Node::Int), INFO_KEYS);
        info.set_or_remove(
            "tags",
            seq_or_none(new.tags.iter().map(|t| s(t)).collect()),
            INFO_KEYS,
        );
        info.set_or_remove(
            "description",
            (!new.description.trim().is_empty()).then(|| s(&new.description)),
            INFO_KEYS,
        );
    }
    let block = if new.kind == "graphql" {
        "graphql"
    } else {
        "http"
    };
    if !fresh && old.kind != new.kind {
        // The other block's content moves over.
        let other = if block == "http" { "graphql" } else { "http" };
        if let Some(content) = doc.remove(other) {
            doc.set(block, content, REQUEST_KEYS);
        }
    }
    {
        let http = doc.map_at(block, REQUEST_KEYS);
        if fresh || old.method != new.method {
            http.set("method", s(&new.method.to_uppercase()), HTTP_KEYS);
        }
        if fresh || old.url != new.url {
            http.set("url", s(&new.url), HTTP_KEYS);
        }
        if fresh || old.headers != new.headers {
            http.set_or_remove(
                "headers",
                seq_or_none(
                    new.headers
                        .iter()
                        .map(|kv| key_value_node(kv, None))
                        .collect(),
                ),
                HTTP_KEYS,
            );
        }
        if fresh || old.query != new.query || old.path != new.path {
            http.set_or_remove("params", params_node(&new.query, &new.path), HTTP_KEYS);
        }
        if fresh || body_node(&old.body) != body_node(&new.body) {
            http.set_or_remove("body", body_node(&new.body), HTTP_KEYS);
        }
        if fresh || old.auth != new.auth {
            let old_auth = http.get("auth").cloned();
            http.set_or_remove("auth", auth_node(&new.auth, old_auth.as_ref()), HTTP_KEYS);
        }
    }
    let runtime_changed = old.vars_req != new.vars_req
        || old.vars_res != new.vars_res
        || old.assertions != new.assertions
        || (&old.script_req, &old.script_res, &old.tests)
            != (&new.script_req, &new.script_res, &new.tests);
    if fresh || runtime_changed {
        let runtime = doc.map_at("runtime", REQUEST_KEYS);
        if fresh || old.vars_req != new.vars_req {
            runtime.set_or_remove("variables", variables_node(&new.vars_req), RUNTIME_KEYS);
        }
        if fresh
            || (&old.script_req, &old.script_res, &old.tests)
                != (&new.script_req, &new.script_res, &new.tests)
        {
            let old_scripts = runtime.get("scripts").cloned();
            runtime.set_or_remove(
                "scripts",
                scripts_node(
                    old_scripts.as_ref(),
                    &new.script_req,
                    &new.script_res,
                    &new.tests,
                ),
                RUNTIME_KEYS,
            );
        }
        if fresh || old.assertions != new.assertions {
            runtime.set_or_remove("assertions", assertions_node(&new.assertions), RUNTIME_KEYS);
        }
        if fresh || old.vars_res != new.vars_res {
            runtime.set_or_remove("actions", actions_node(&new.vars_res), RUNTIME_KEYS);
        }
        if runtime.is_empty_map() {
            doc.remove("runtime");
        }
    }
    if fresh || old.settings != new.settings {
        let st = &new.settings;
        let settings = doc.map_at("settings", REQUEST_KEYS);
        let bool_or = |v: Option<bool>, d: bool| Node::Bool(v.unwrap_or(d));
        if fresh || old.settings.encode_url != st.encode_url {
            settings.set("encodeUrl", bool_or(st.encode_url, true), SETTINGS_KEYS);
        }
        if fresh || old.settings.timeout != st.timeout {
            settings.set("timeout", Node::Int(st.timeout.unwrap_or(0)), SETTINGS_KEYS);
        }
        if fresh || old.settings.follow_redirects != st.follow_redirects {
            settings.set(
                "followRedirects",
                bool_or(st.follow_redirects, true),
                SETTINGS_KEYS,
            );
        }
        if fresh || old.settings.max_redirects != st.max_redirects {
            settings.set(
                "maxRedirects",
                Node::Int(st.max_redirects.unwrap_or(5)),
                SETTINGS_KEYS,
            );
        }
        if old.settings.http_version != st.http_version {
            settings.set_or_remove(
                "httpVersion",
                st.http_version.as_deref().map(Node::str),
                SETTINGS_KEYS,
            );
        }
        if fresh {
            settings.set(
                "forwardAuthorizationHeader",
                Node::Bool(true),
                SETTINGS_KEYS,
            );
        }
    }
    if fresh || old.docs != new.docs {
        doc.set_or_remove(
            "docs",
            (!new.docs.trim().is_empty()).then(|| s(&new.docs)),
            REQUEST_KEYS,
        );
    }
    if fresh || old.examples != new.examples {
        doc.set_or_remove(
            "examples",
            seq_or_none(new.examples.iter().map(example_node).collect()),
            REQUEST_KEYS,
        );
    }
}

// ---------------------------------------------------------------------------
// Examples (`examples:` of a request, as `bruno-filestore` writes them)

fn read_example(node: &Node) -> Example {
    let request = node.get("request");
    let at = |k: &str| request.and_then(|r| r.get(k));
    let params = at("params").map(Node::as_seq).unwrap_or_default();
    let by_kind = |kind: &str| {
        params
            .iter()
            .filter(|p| text(p.get("type")) == kind || (kind == "query" && p.get("type").is_none()))
            .map(|item| KeyValue {
                name: text(item.get("name")),
                value: text(item.get("value")),
                enabled: !flag(item.get("disabled")),
                description: description(item),
                annotations: Vec::new(),
            })
            .collect::<Vec<_>>()
    };
    let response = node.get("response");
    let field = |k: &str| response.and_then(|r| r.get(k));
    Example {
        name: text(node.get("name")),
        description: description(node),
        request: ExampleRequest {
            url: text(at("url")),
            method: text(at("method")).to_uppercase(),
            query: by_kind("query"),
            path: by_kind("path"),
            headers: key_values(at("headers")),
            body: read_body(at("body"), false),
        },
        response: ExampleResponse {
            status: field("status")
                .and_then(|n| n.as_i64().or_else(|| n.text().trim().parse().ok()))
                .and_then(|n| u16::try_from(n).ok()),
            status_text: text(field("statusText")),
            headers: field("headers")
                .map(Node::as_seq)
                .unwrap_or_default()
                .iter()
                .map(|h| (text(h.get("name")), text(h.get("value"))))
                .collect(),
            body_type: text(field("body").and_then(|b| b.get("type"))),
            body: text(field("body").and_then(|b| b.get("data"))),
        },
        source: Some(ExampleSource::Yaml(node.clone())),
    }
}

fn example_node(e: &Example) -> Node {
    if let Some(ExampleSource::Yaml(node)) = &e.source {
        return node.clone();
    }
    let mut entries = vec![(
        "name",
        s(if e.name.is_empty() {
            "Untitled Example"
        } else {
            &e.name
        }),
    )];
    if !e.description.trim().is_empty() {
        entries.push(("description", s(&e.description)));
    }
    let r = &e.request;
    let mut request = vec![("url", s(&r.url)), ("method", s(&r.method))];
    let headers: Vec<Node> = r
        .headers
        .iter()
        .map(|kv| key_value_node(kv, None))
        .collect();
    if let Some(headers) = seq_or_none(headers) {
        request.push(("headers", headers));
    }
    if let Some(params) = params_node(&r.query, &r.path) {
        request.push(("params", params));
    }
    if r.body.mode != BodyMode::GraphQl {
        if let Some(body) = body_node(&r.body) {
            request.push(("body", body));
        }
    }
    entries.push(("request", map(request)));
    let p = &e.response;
    let mut response = Vec::new();
    if let Some(status) = p.status {
        response.push(("status", Node::Int(i64::from(status))));
    }
    if !p.status_text.is_empty() {
        response.push(("statusText", s(&p.status_text)));
    }
    let headers: Vec<Node> = p
        .headers
        .iter()
        .map(|(name, value)| map(vec![("name", s(name)), ("value", s(value))]))
        .collect();
    if let Some(headers) = seq_or_none(headers) {
        response.push(("headers", headers));
    }
    if !p.body_type.is_empty() {
        response.push((
            "body",
            map(vec![("type", s(&p.body_type)), ("data", s(&p.body))]),
        ));
    }
    entries.push(("response", map(response)));
    map(entries)
}

// ---------------------------------------------------------------------------
// Folders, the collection and environments

fn read_defaults(doc: &Node) -> Defaults {
    let request = doc.get("request");
    let get = |k: &str| request.and_then(|r| r.get(k));
    let (script_req, script_res, tests) = scripts(get("scripts"));
    Defaults {
        headers: key_values(get("headers")),
        auth: read_auth(get("auth")),
        vars_req: variables(get("variables")),
        vars_res: actions(get("actions")),
        script_req,
        script_res,
        tests,
        docs: match doc.get("docs") {
            Some(Node::Map(_)) => text(doc.at(&["docs", "content"])),
            other => text(other),
        },
    }
}

fn write_defaults(doc: &mut Node, old: &Defaults, new: &Defaults, order: &[&str]) {
    let request_changed = old.headers != new.headers
        || old.auth != new.auth
        || old.vars_req != new.vars_req
        || old.vars_res != new.vars_res
        || (&old.script_req, &old.script_res, &old.tests)
            != (&new.script_req, &new.script_res, &new.tests);
    if request_changed {
        let request = doc.map_at("request", order);
        if old.headers != new.headers {
            request.set_or_remove(
                "headers",
                seq_or_none(
                    new.headers
                        .iter()
                        .map(|kv| key_value_node(kv, None))
                        .collect(),
                ),
                DEFAULTS_KEYS,
            );
        }
        if old.auth != new.auth {
            let old_auth = request.get("auth").cloned();
            request.set_or_remove(
                "auth",
                auth_node(&new.auth, old_auth.as_ref()),
                DEFAULTS_KEYS,
            );
        }
        if old.vars_req != new.vars_req {
            request.set_or_remove("variables", variables_node(&new.vars_req), DEFAULTS_KEYS);
        }
        if old.vars_res != new.vars_res {
            request.set_or_remove("actions", actions_node(&new.vars_res), DEFAULTS_KEYS);
        }
        if (&old.script_req, &old.script_res, &old.tests)
            != (&new.script_req, &new.script_res, &new.tests)
        {
            let old_scripts = request.get("scripts").cloned();
            request.set_or_remove(
                "scripts",
                scripts_node(
                    old_scripts.as_ref(),
                    &new.script_req,
                    &new.script_res,
                    &new.tests,
                ),
                DEFAULTS_KEYS,
            );
        }
        if request.is_empty_map() {
            doc.remove("request");
        }
    }
    if old.docs != new.docs {
        let docs = (!new.docs.trim().is_empty()).then(|| {
            map(vec![
                ("content", s(&new.docs)),
                ("type", s("text/markdown")),
            ])
        });
        doc.set_or_remove("docs", docs, order);
    }
}

pub fn read_folder(doc: &Node) -> Folder {
    Folder {
        name: text(doc.at(&["info", "name"])),
        seq: doc.at(&["info", "seq"]).and_then(Node::as_i64),
        tags: doc
            .at(&["info", "tags"])
            .map(Node::as_seq)
            .unwrap_or_default()
            .iter()
            .map(Node::text)
            .collect(),
        defaults: read_defaults(doc),
    }
}

pub fn write_folder(doc: &mut Node, old: &Folder, new: &Folder) {
    let fresh = !doc.is_map() || doc.is_empty_map();
    if fresh {
        *doc = Node::map();
    }
    if fresh || old.name != new.name || old.seq != new.seq || old.tags != new.tags {
        let info = doc.map_at("info", FOLDER_KEYS);
        info.set(
            "name",
            s(if new.name.is_empty() {
                "Untitled Folder"
            } else {
                &new.name
            }),
            INFO_KEYS,
        );
        info.set("type", s("folder"), INFO_KEYS);
        info.set_or_remove("seq", new.seq.map(Node::Int), INFO_KEYS);
        info.set_or_remove(
            "tags",
            seq_or_none(new.tags.iter().map(|t| s(t)).collect()),
            INFO_KEYS,
        );
    }
    write_defaults(doc, &old.defaults, &new.defaults, FOLDER_KEYS);
}

pub fn read_collection(doc: &Node) -> CollectionRoot {
    CollectionRoot {
        name: text(doc.at(&["info", "name"])),
        defaults: read_defaults(doc),
    }
}

pub fn write_collection(doc: &mut Node, old: &CollectionRoot, new: &CollectionRoot) {
    let fresh = !doc.is_map() || doc.is_empty_map();
    if fresh {
        *doc = Node::map();
        doc.set("opencollection", s("1.0.0"), COLLECTION_KEYS);
    }
    if fresh || old.name != new.name {
        doc.map_at("info", COLLECTION_KEYS)
            .set("name", s(&new.name), INFO_KEYS);
    }
    write_defaults(doc, &old.defaults, &new.defaults, COLLECTION_KEYS);
    if fresh {
        doc.set("bundled", Node::Bool(false), COLLECTION_KEYS);
        doc.set("extensions", Node::map(), COLLECTION_KEYS);
    }
}

/// Reads `environments/<name>.yml` (the name in the file, else the file's).
pub fn read_environment(doc: &Node, file_name: &str) -> Environment {
    let name = text(doc.get("name"));
    Environment {
        name: if name.is_empty() {
            file_name.to_string()
        } else {
            name
        },
        color: text(doc.get("color")),
        vars: doc
            .get("variables")
            .map(Node::as_seq)
            .unwrap_or_default()
            .iter()
            .map(|v| {
                let secret = flag(v.get("secret"));
                let (value, annotations) = typed_value(v.get("value"));
                EnvVar {
                    name: text(v.get("name")),
                    value: if secret { String::new() } else { value },
                    enabled: !flag(v.get("disabled")),
                    secret,
                    annotations,
                }
            })
            .collect(),
    }
}

pub fn write_environment(doc: &mut Node, old: &Environment, new: &Environment) {
    let fresh = !doc.is_map() || doc.is_empty_map();
    if fresh {
        *doc = Node::map();
    }
    if fresh || old.name != new.name {
        doc.set("name", s(&new.name), ENV_KEYS);
    }
    if fresh || old.color != new.color {
        doc.set_or_remove(
            "color",
            (!new.color.is_empty()).then(|| s(&new.color)),
            ENV_KEYS,
        );
    }
    if fresh || old.vars != new.vars {
        let vars = new
            .vars
            .iter()
            .map(|v| {
                let mut e: Vec<(&str, Node)> = if v.secret {
                    vec![("secret", Node::Bool(true)), ("name", s(&v.name))]
                } else {
                    vec![
                        ("name", s(&v.name)),
                        ("value", typed_node(&v.value, &v.annotations)),
                    ]
                };
                if !v.enabled {
                    e.push(("disabled", Node::Bool(true)));
                }
                map(e)
            })
            .collect();
        doc.set_or_remove("variables", seq_or_none(vars), ENV_KEYS);
    }
}
