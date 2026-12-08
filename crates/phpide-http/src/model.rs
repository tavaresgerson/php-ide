//! What requests, folders, collections and environments hold, apart from
//! the file format. The fields follow Bruno's own model (the JSON that
//! `bruno-lang` and `bruno-filestore` convert both formats to), so a value
//! read from one format and written to the other means the same in Bruno.

/// A header, query or path parameter, form field.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeyValue {
    pub name: String,
    pub value: String,
    pub enabled: bool,
    pub description: String,
    /// `.bru` annotations other than the description (`@number`, …), kept
    /// as written.
    pub annotations: Vec<String>,
}

impl KeyValue {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> KeyValue {
        KeyValue {
            name: name.into(),
            value: value.into(),
            enabled: true,
            ..KeyValue::default()
        }
    }
}

/// A request variable: set before the request (`vars:pre-request`,
/// `runtime.variables`) or from the response (`vars:post-response`,
/// `runtime.actions`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub enabled: bool,
    /// Only for this request (`@name` in `.bru`, scope `request` in YAML).
    pub local: bool,
    pub description: String,
    pub annotations: Vec<String>,
}

impl Variable {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Variable {
        Variable {
            name: name.into(),
            value: value.into(),
            enabled: true,
            ..Variable::default()
        }
    }
}

/// The operators of Bruno's declarative assertions.
pub const ASSERT_OPERATORS: [&str; 28] = [
    "eq",
    "neq",
    "gt",
    "gte",
    "lt",
    "lte",
    "in",
    "notIn",
    "contains",
    "notContains",
    "length",
    "matches",
    "notMatches",
    "startsWith",
    "endsWith",
    "between",
    "isEmpty",
    "isNotEmpty",
    "isNull",
    "isUndefined",
    "isDefined",
    "isTruthy",
    "isFalsy",
    "isJson",
    "isNumber",
    "isString",
    "isBoolean",
    "isArray",
];

/// The operators that take no value.
pub const UNARY_ASSERT_OPERATORS: [&str; 12] = [
    "isEmpty",
    "isNotEmpty",
    "isNull",
    "isUndefined",
    "isDefined",
    "isTruthy",
    "isFalsy",
    "isJson",
    "isNumber",
    "isString",
    "isBoolean",
    "isArray",
];

/// A declarative assertion: `res.status: eq 200`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Assertion {
    /// `res.status`, `res.body.items.length`, …
    pub expression: String,
    /// The operator and its value, as Bruno keeps them (`eq 200`,
    /// `isString`, or a bare value, which means `eq`).
    pub value: String,
    pub enabled: bool,
    pub description: String,
    pub annotations: Vec<String>,
}

impl Assertion {
    /// The operator and its value (`parseAssertionOperator`).
    pub fn operator(&self) -> (&str, Option<&str>) {
        let v = self.value.trim();
        let (first, rest) = v.split_once(' ').unwrap_or((v, ""));
        if UNARY_ASSERT_OPERATORS.contains(&first) {
            (first, None)
        } else if ASSERT_OPERATORS.contains(&first) {
            (first, Some(rest))
        } else {
            ("eq", Some(self.value.as_str()))
        }
    }

    /// `operator` and `value` back into Bruno's text.
    pub fn compose(operator: &str, value: Option<&str>) -> String {
        match value {
            Some(v) if !UNARY_ASSERT_OPERATORS.contains(&operator) => format!("{operator} {v}"),
            _ => operator.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BodyMode {
    #[default]
    None,
    Json,
    Text,
    Xml,
    Sparql,
    FormUrlEncoded,
    MultipartForm,
    GraphQl,
    File,
    /// A mode the IDE does not edit, by its `.bru` name.
    Other(String),
}

impl BodyMode {
    /// The name in `.bru` (`body: json`).
    pub fn bru_name(&self) -> &str {
        match self {
            BodyMode::None => "none",
            BodyMode::Json => "json",
            BodyMode::Text => "text",
            BodyMode::Xml => "xml",
            BodyMode::Sparql => "sparql",
            BodyMode::FormUrlEncoded => "formUrlEncoded",
            BodyMode::MultipartForm => "multipartForm",
            BodyMode::GraphQl => "graphql",
            BodyMode::File => "file",
            BodyMode::Other(name) => name,
        }
    }

    pub fn from_bru_name(name: &str) -> BodyMode {
        match name {
            "" | "none" => BodyMode::None,
            "json" => BodyMode::Json,
            "text" => BodyMode::Text,
            "xml" => BodyMode::Xml,
            "sparql" => BodyMode::Sparql,
            "formUrlEncoded" => BodyMode::FormUrlEncoded,
            "multipartForm" => BodyMode::MultipartForm,
            "graphql" => BodyMode::GraphQl,
            "file" => BodyMode::File,
            other => BodyMode::Other(other.to_string()),
        }
    }
}

/// A multipart field: text, or files.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MultipartField {
    pub name: String,
    /// The text of a text field.
    pub value: String,
    /// The paths of a file field (relative to the collection, or absolute).
    pub files: Vec<String>,
    pub is_file: bool,
    pub content_type: String,
    pub enabled: bool,
    pub description: String,
    pub annotations: Vec<String>,
}

/// A file sent as the whole body.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FileBody {
    pub path: String,
    pub content_type: String,
    /// The one that is sent.
    pub selected: bool,
    pub description: String,
    pub annotations: Vec<String>,
}

/// Every kind of body a request keeps; `mode` says which one is sent. A
/// `.bru` file keeps the others too, so switching back finds them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Body {
    pub mode: BodyMode,
    pub json: String,
    pub text: String,
    pub xml: String,
    pub sparql: String,
    pub form_urlencoded: Vec<KeyValue>,
    pub multipart: Vec<MultipartField>,
    pub graphql_query: String,
    pub graphql_variables: String,
    pub files: Vec<FileBody>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AuthMode {
    #[default]
    None,
    /// From the folder or the collection.
    Inherit,
    Basic,
    Bearer,
    ApiKey,
    Digest,
    OAuth2,
    /// NTLM (NTLMv2, over HTTP/1.1).
    Ntlm,
    /// AWS Signature Version 4.
    AwsV4,
    /// OAuth 1.0a.
    OAuth1,
    /// WSSE UsernameToken (`X-WSSE`).
    Wsse,
    /// Akamai EdgeGrid (EG1-HMAC-SHA256).
    EdgeGrid,
    /// A mode the IDE does not know, by its `.bru` name.
    Other(String),
}

impl AuthMode {
    pub fn bru_name(&self) -> &str {
        match self {
            AuthMode::None => "none",
            AuthMode::Inherit => "inherit",
            AuthMode::Basic => "basic",
            AuthMode::Bearer => "bearer",
            AuthMode::ApiKey => "apikey",
            AuthMode::Digest => "digest",
            AuthMode::OAuth2 => "oauth2",
            AuthMode::Ntlm => "ntlm",
            AuthMode::AwsV4 => "awsv4",
            AuthMode::OAuth1 => "oauth1",
            AuthMode::Wsse => "wsse",
            AuthMode::EdgeGrid => "akamai-edgegrid",
            AuthMode::Other(name) => name,
        }
    }

    pub fn from_bru_name(name: &str) -> AuthMode {
        match name {
            "" | "none" => AuthMode::None,
            "inherit" => AuthMode::Inherit,
            "basic" => AuthMode::Basic,
            "bearer" => AuthMode::Bearer,
            "apikey" => AuthMode::ApiKey,
            "digest" => AuthMode::Digest,
            "oauth2" => AuthMode::OAuth2,
            "ntlm" => AuthMode::Ntlm,
            "awsv4" => AuthMode::AwsV4,
            "oauth1" => AuthMode::OAuth1,
            "wsse" => AuthMode::Wsse,
            "akamai-edgegrid" => AuthMode::EdgeGrid,
            other => AuthMode::Other(other.to_string()),
        }
    }
}

/// NTLM, with Bruno's fields (`auth:ntlm`). A user written `DOMAIN\user`
/// gives the domain when the field is empty.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ntlm {
    pub username: String,
    pub password: String,
    pub domain: String,
}

/// AWS Signature Version 4 (`auth:awsv4`). With a profile, the keys come
/// from `~/.aws/credentials` and `~/.aws/config`, as in Bruno.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AwsV4 {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    pub service: String,
    pub region: String,
    pub profile_name: String,
}

/// OAuth 1.0a (`auth:oauth1`), with Bruno's fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OAuth1 {
    pub consumer_key: String,
    pub consumer_secret: String,
    pub access_token: String,
    pub token_secret: String,
    pub callback_url: String,
    pub verifier: String,
    /// `HMAC-SHA1` (empty), `HMAC-SHA256`, `HMAC-SHA512`, `RSA-SHA1`,
    /// `RSA-SHA256`, `RSA-SHA512` or `PLAINTEXT`.
    pub signature_method: String,
    /// The RSA key: PEM text, or a file's path (`private_key_file`).
    pub private_key: String,
    /// `@file(…)` in `.bru`, `privateKey: {type: file}` in YAML.
    pub private_key_file: bool,
    /// The passphrase of an encrypted key (the IDE's: Bruno has none;
    /// written only when set, `private_key_passphrase` /
    /// `privateKeyPassphrase`).
    pub private_key_passphrase: String,
    /// Empty: now, and a random nonce.
    pub timestamp: String,
    pub nonce: String,
    pub version: String,
    pub realm: String,
    /// `header` (empty), `query` or `body`.
    pub placement: String,
    pub include_body_hash: bool,
}

/// Akamai EdgeGrid (`auth:akamai-edgegrid`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EdgeGrid {
    pub access_token: String,
    pub client_token: String,
    pub client_secret: String,
    /// Empty: a random UUID, and now.
    pub nonce: String,
    pub timestamp: String,
    /// The host the request is signed for, when it is not the URL's.
    pub base_url: String,
    /// Header names, separated by commas.
    pub headers_to_sign: String,
    /// Bytes of a POST body that are hashed; empty: 131072.
    pub max_body_size: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApiKey {
    pub key: String,
    pub value: String,
    /// `header` or `queryparams`.
    pub placement: String,
}

/// OAuth 2, with Bruno's field names.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OAuth2 {
    /// `client_credentials`, `password`, `authorization_code` or `implicit`.
    pub grant_type: String,
    pub callback_url: String,
    pub authorization_url: String,
    pub access_token_url: String,
    pub refresh_token_url: String,
    /// Resource owner (the `password` grant).
    pub username: String,
    pub password: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
    pub state: String,
    pub pkce: bool,
    /// `body` or `basic_auth_header`.
    pub credentials_placement: String,
    pub credentials_id: String,
    pub token_source: String,
    /// `header` or `url`.
    pub token_placement: String,
    pub token_header_prefix: String,
    pub token_query_key: String,
    pub auto_fetch_token: bool,
    pub auto_refresh_token: bool,
}

/// The credentials of every mode a file has; `mode` says which is used.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Auth {
    pub mode: AuthMode,
    pub basic: Option<Credentials>,
    pub bearer: Option<String>,
    pub apikey: Option<ApiKey>,
    pub digest: Option<Credentials>,
    pub oauth2: Option<OAuth2>,
    pub ntlm: Option<Ntlm>,
    pub awsv4: Option<AwsV4>,
    pub oauth1: Option<OAuth1>,
    pub wsse: Option<Credentials>,
    pub edgegrid: Option<EdgeGrid>,
}

/// Per-request settings; `None` leaves Bruno's default.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settings {
    pub encode_url: Option<bool>,
    /// Milliseconds; 0 for none.
    pub timeout: Option<i64>,
    pub follow_redirects: Option<bool>,
    pub max_redirects: Option<i64>,
    /// `auto`, `http1`, `http2`, `http2-upgrade`, `http3` (the IDE's;
    /// Bruno keeps the version per collection): over the collection's.
    pub http_version: Option<String>,
}

/// An HTTP request file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Request {
    pub name: String,
    /// `http` or `graphql`.
    pub kind: String,
    /// Its place among its siblings.
    pub seq: Option<i64>,
    pub tags: Vec<String>,
    pub description: String,
    /// Upper case (`GET`).
    pub method: String,
    pub url: String,
    pub query: Vec<KeyValue>,
    pub path: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: Body,
    pub auth: Auth,
    pub vars_req: Vec<Variable>,
    pub vars_res: Vec<Variable>,
    pub assertions: Vec<Assertion>,
    pub script_req: String,
    pub script_res: String,
    pub tests: String,
    pub docs: String,
    pub settings: Settings,
    /// Saved responses ("Save as Example" in Bruno), with the request that
    /// got them.
    pub examples: Vec<Example>,
}

/// A response saved with its request: Bruno's response examples, written
/// in the request file (`example { … }` blocks in `.bru`, `examples:` in
/// YAML).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Example {
    pub name: String,
    pub description: String,
    pub request: ExampleRequest,
    pub response: ExampleResponse,
    /// The example as it was read (its `.bru` block or YAML node), written
    /// back as it was; whoever changes the example clears it.
    pub source: Option<ExampleSource>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExampleSource {
    Bru(String),
    Yaml(crate::yaml::Node),
}

/// The request of an example, as it was sent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExampleRequest {
    pub url: String,
    /// Upper case.
    pub method: String,
    pub query: Vec<KeyValue>,
    pub path: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExampleResponse {
    pub status: Option<u16>,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    /// `json`, `xml`, `html`, `text`…
    pub body_type: String,
    pub body: String,
}

impl Example {
    /// The example without its source (to compare what it says).
    pub fn content(&self) -> Example {
        Example {
            source: None,
            ..self.clone()
        }
    }
}

impl Request {
    /// A new request as Bruno creates one.
    pub fn new(name: impl Into<String>, method: &str, url: impl Into<String>) -> Request {
        Request {
            name: name.into(),
            kind: "http".into(),
            method: method.to_uppercase(),
            url: url.into(),
            ..Request::default()
        }
    }
}

/// What a folder or the collection gives the requests under it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Defaults {
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub vars_req: Vec<Variable>,
    pub vars_res: Vec<Variable>,
    pub script_req: String,
    pub script_res: String,
    pub tests: String,
    pub docs: String,
}

/// `folder.bru` / `folder.yml`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Folder {
    pub name: String,
    pub seq: Option<i64>,
    /// Inherited by its requests (`bru run --tags`).
    pub tags: Vec<String>,
    pub defaults: Defaults,
}

/// `collection.bru` (with the name from `bruno.json`) / `opencollection.yml`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CollectionRoot {
    pub name: String,
    pub defaults: Defaults,
}

/// An environment variable.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EnvVar {
    pub name: String,
    /// Empty for a secret: its value never goes in the file (D18).
    pub value: String,
    pub enabled: bool,
    pub secret: bool,
    pub annotations: Vec<String>,
}

impl EnvVar {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> EnvVar {
        EnvVar {
            name: name.into(),
            value: value.into(),
            enabled: true,
            ..EnvVar::default()
        }
    }
}

/// `environments/<name>.bru` / `environments/<name>.yml`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Environment {
    pub name: String,
    pub color: String,
    pub vars: Vec<EnvVar>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assertion_operators() {
        let a = |v: &str| Assertion {
            value: v.into(),
            ..Assertion::default()
        };
        assert_eq!(a("eq 200").operator(), ("eq", Some("200")));
        assert_eq!(a("isString").operator(), ("isString", None));
        assert_eq!(a("200").operator(), ("eq", Some("200")));
        assert_eq!(
            a("contains hello world").operator(),
            ("contains", Some("hello world"))
        );
        assert_eq!(Assertion::compose("isJson", Some("x")), "isJson");
        assert_eq!(Assertion::compose("gt", Some("3")), "gt 3");
    }
}
