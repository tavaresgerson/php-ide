//! A small HTTP/1.1 server for tests (the transport's, the request
//! preparation's and the HTTP Client gate's), like the test LSP server:
//! one thread per connection, the answer from a closure.
//!
//! [`TestServer::api`] serves the routes the gate uses: echo, an OAuth 2
//! token endpoint, a protected resource, redirects, cookies, gzip, an
//! image and a slow answer.
//!
//! The same server speaks HTTP/2 in clear text (prior knowledge, or the
//! `Upgrade: h2c` of a request); [`net`] adds TLS (ALPN, client
//! certificates), HTTP/3 and proxies (HTTP, HTTPS, SOCKS4/5); [`auth`]
//! checks the auth modes that sign (NTLM, a proxy that wants NTLM, WSSE,
//! OAuth 1, AWS v4, EdgeGrid, Digest with `auth-int`).

pub mod auth;
pub mod net;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A request the server received.
#[derive(Debug, Clone, Default)]
pub struct TestRequest {
    pub method: String,
    /// Path and query, as sent (or the absolute URL, through a proxy).
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// `HTTP/1.1`, `HTTP/2` or `HTTP/3`.
    pub version: String,
    /// The client sent a certificate (TLS servers that ask for one).
    pub client_cert: bool,
}

impl TestRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        crate::client::header(&self.headers, name)
    }

    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }

    pub fn query(&self) -> Vec<(String, String)> {
        let query = self.target.split_once('?').map(|(_, q)| q).unwrap_or("");
        url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect()
    }

    /// The fields of a form body.
    pub fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(&self.body)
            .into_owned()
            .collect()
    }
}

/// An answer: a status, headers and a body, or raw bytes.
#[derive(Debug, Clone)]
pub struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    raw: Option<Vec<u8>>,
}

impl Reply {
    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Reply {
        Reply {
            status,
            headers: vec![("Content-Type".into(), content_type.into())],
            body,
            raw: None,
        }
    }

    pub fn text(status: u16, body: &str) -> Reply {
        Reply::bytes(
            status,
            "text/plain; charset=utf-8",
            body.as_bytes().to_vec(),
        )
    }

    pub fn json(status: u16, value: &serde_json::Value) -> Reply {
        Reply::bytes(status, "application/json", value.to_string().into_bytes())
    }

    /// Exactly these bytes on the wire.
    pub fn raw(bytes: Vec<u8>) -> Reply {
        Reply {
            status: 0,
            headers: Vec::new(),
            body: Vec::new(),
            raw: Some(bytes),
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Reply {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        if let Some(raw) = &self.raw {
            return raw.clone();
        }
        let mut out = format!("HTTP/1.1 {} {}\r\n", self.status, reason(self.status));
        for (name, value) in &self.headers {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        out.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            self.body.len()
        ));
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(&self.body);
        bytes
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        407 => "Proxy Authentication Required",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

pub(crate) type Handler = dyn Fn(&TestRequest) -> Reply + Send + Sync;

/// A server on a free loopback port, stopped when dropped.
pub struct TestServer {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    /// An HTTP/3 server's endpoint (closed when dropped).
    quic: Option<quinn::Endpoint>,
}

impl TestServer {
    pub fn start(handler: impl Fn(&TestRequest) -> Reply + Send + Sync + 'static) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a test port");
        let addr = listener.local_addr().expect("test port");
        let stop = Arc::new(AtomicBool::new(false));
        let handler: Arc<Handler> = Arc::new(handler);
        let stopping = stop.clone();
        std::thread::Builder::new()
            .name("http-test-server".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let handler = handler.clone();
                    std::thread::spawn(move || serve(stream, &*handler));
                }
            })
            .expect("test server thread");
        TestServer {
            addr,
            stop,
            quic: None,
        }
    }

    /// `http://127.0.0.1:<port><path>`.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// The API of the HTTP Client gate.
    pub fn api() -> TestServer {
        TestServer::start(api)
    }

    /// The API's answer to `request` (for servers that add routes).
    pub fn api_reply(request: &TestRequest) -> Reply {
        api(request)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(endpoint) = &self.quic {
            endpoint.close(quinn::VarInt::from_u32(0), b"");
            return;
        }
        // Wake the accept loop.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

fn serve(stream: TcpStream, handler: &Handler) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    serve_stream(stream, handler, false);
}

/// One connection: HTTP/1.1, or HTTP/2 when it starts with the preface or
/// asks to upgrade.
pub(crate) fn serve_stream<S: Read + Write>(mut stream: S, handler: &Handler, client_cert: bool) {
    let Some((mut request, rest)) = read_request(&mut stream) else {
        let _ = stream.write_all(&Reply::text(400, "bad request").to_bytes());
        return;
    };
    request.client_cert = client_cert;
    if request.method == "PRI" && request.target == "*" {
        net::serve_h2(stream, handler, None, rest, client_cert);
        return;
    }
    let upgrade = request
        .header("upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("h2c"));
    if upgrade {
        let settings = request.header("http2-settings").unwrap_or("").to_string();
        let _ = stream.write_all(
            b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: h2c\r\n\r\n",
        );
        request.version = "HTTP/2".into();
        net::serve_h2(
            stream,
            handler,
            Some((request, settings)),
            rest,
            client_cert,
        );
        return;
    }
    let reply = handler(&request);
    let _ = stream.write_all(&reply.to_bytes());
    let _ = stream.flush();
}

/// A request, and what came after it.
fn read_request<S: Read>(stream: &mut S) -> Option<(TestRequest, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 || buf.len() > 1 << 20 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..head_end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    let version = first.next()?.to_string();
    if !version.starts_with("HTTP/") {
        return None;
    }
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        .collect();
    if method == "PRI" {
        // HTTP/2's preface: "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".
        let rest = buf[head_end + 4..].to_vec();
        return Some((
            TestRequest {
                method,
                target,
                version: "HTTP/2".into(),
                ..TestRequest::default()
            },
            rest,
        ));
    }
    let length = crate::client::header(&headers, "content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let rest = body.split_off(length.min(body.len()));
    Some((
        TestRequest {
            method,
            target,
            headers,
            body,
            version: "HTTP/1.1".into(),
            client_cert: false,
        },
        rest,
    ))
}

/// The access token the API's token endpoint hands out.
pub const ACCESS_TOKEN: &str = "test-access-token";
pub const CLIENT_ID: &str = "ide-client";
pub const CLIENT_SECRET: &str = "s3cr3t";
pub const AUTH_CODE: &str = "test-auth-code";

/// A small PNG (4×4, two colors), made here so it is surely valid.
pub fn png() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend_from_slice(&crc.sum().to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..4u8 {
        raw.push(0);
        for x in 0..4u8 {
            let on = (x + y) % 2 == 0;
            raw.extend_from_slice(if on {
                &[0x3B, 0x82, 0xF6, 0xFF]
            } else {
                &[0xF5, 0x9E, 0x0B, 0xFF]
            });
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = z.write_all(&raw);
    let data = z.finish().unwrap_or_default();
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&4u32.to_be_bytes());
    ihdr.extend_from_slice(&4u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn basic_credentials(request: &TestRequest) -> Option<(String, String)> {
    use base64::Engine;
    let value = request.header("authorization")?.strip_prefix("Basic ")?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (user, password) = text.split_once(':')?;
    Some((user.to_string(), password.to_string()))
}

fn api(request: &TestRequest) -> Reply {
    use serde_json::json;
    if let Some(reply) = auth::route(request) {
        return reply;
    }
    let form = request.form();
    let field = |name: &str| {
        form.iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    match (request.method.as_str(), request.path()) {
        (_, "/echo") => {
            let body = String::from_utf8_lossy(&request.body).into_owned();
            let headers: serde_json::Map<String, serde_json::Value> = request
                .headers
                .iter()
                .map(|(n, v)| (n.to_lowercase(), json!(v)))
                .collect();
            let query: serde_json::Map<String, serde_json::Value> = request
                .query()
                .into_iter()
                .map(|(n, v)| (n, json!(v)))
                .collect();
            let parsed: serde_json::Value =
                serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
            Reply::json(
                200,
                &json!({
                    "method": request.method,
                    "path": request.path(),
                    "query": query,
                    "headers": headers,
                    "body": body,
                    "json": parsed,
                }),
            )
            .header("X-Request-Id", "42")
        }
        ("POST", "/token") => {
            let (id, secret) = basic_credentials(request)
                .unwrap_or_else(|| (field("client_id").into(), field("client_secret").into()));
            if id != CLIENT_ID || secret != CLIENT_SECRET {
                return Reply::json(401, &json!({"error": "invalid_client"}));
            }
            let ok = match field("grant_type") {
                "client_credentials" => true,
                "password" => field("username") == "ana" && field("password") == "pw",
                "authorization_code" => {
                    field("code") == AUTH_CODE
                        && (field("code_verifier").is_empty() || field("code_verifier").len() >= 43)
                }
                "refresh_token" => field("refresh_token") == "test-refresh-token",
                _ => false,
            };
            if !ok {
                return Reply::json(400, &json!({"error": "invalid_grant"}));
            }
            Reply::json(
                200,
                &json!({
                    "access_token": ACCESS_TOKEN,
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "refresh_token": "test-refresh-token",
                    "scope": field("scope"),
                }),
            )
        }
        ("GET", "/authorize") => {
            let query = request.query();
            let get = |k: &str| {
                query
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            };
            if get("client_id") != CLIENT_ID || get("response_type") != "code" {
                return Reply::text(400, "bad authorization request");
            }
            let mut back = url::Url::parse(&get("redirect_uri"))
                .unwrap_or_else(|_| url::Url::parse("http://127.0.0.1/").expect("fallback URL"));
            back.query_pairs_mut()
                .append_pair("code", AUTH_CODE)
                .append_pair("state", &get("state"));
            Reply::text(302, "").header("Location", back.as_str())
        }
        (_, "/secure") => {
            if request.header("authorization") == Some(&format!("Bearer {ACCESS_TOKEN}")) {
                Reply::json(200, &json!({"secret": "the data"}))
            } else {
                Reply::json(401, &json!({"error": "unauthorized"}))
                    .header("WWW-Authenticate", "Bearer")
            }
        }
        ("POST", "/graphql") => {
            let query: serde_json::Value =
                serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
            if query["query"]
                .as_str()
                .unwrap_or_default()
                .contains("__schema")
            {
                Reply::json(200, &graphql_introspection_json())
            } else {
                Reply::json(
                    200,
                    &json!({"data": {"users": [{"id": "1", "name": "Ana"}]}}),
                )
            }
        }
        (_, "/digest") => {
            // Digest (MD5, qop=auth) for ana / pw.
            match request.header("authorization") {
                Some(auth) if crate::digest::verify(auth, "pw", &request.method) => {
                    Reply::json(200, &json!({"user": "ana"}))
                }
                _ => Reply::json(401, &json!({"error": "unauthorized"})).header(
                    "WWW-Authenticate",
                    r#"Digest realm="ide", qop="auth", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41", algorithm=MD5"#,
                ),
            }
        }
        (_, "/redirect") => Reply::text(302, "").header("Location", "/echo?from=redirect"),
        (_, "/cookie/set") => {
            Reply::text(200, "set").header("Set-Cookie", "session=abc123; Path=/; HttpOnly")
        }
        (_, "/gzip") => {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            let _ = gz.write_all(br#"{"compressed":true,"items":[1,2,3]}"#);
            Reply::bytes(200, "application/json", gz.finish().unwrap_or_default())
                .header("Content-Encoding", "gzip")
        }
        (_, "/image.png") => Reply::bytes(200, "image/png", png()),
        (_, "/xml") => Reply::bytes(
            200,
            "application/xml",
            b"<?xml version=\"1.0\"?><users><user id=\"1\">Ana</user></users>".to_vec(),
        ),
        (_, "/slow") => {
            std::thread::sleep(Duration::from_secs(10));
            Reply::text(200, "late")
        }
        (_, path) if path.starts_with("/status/") => {
            let code = path["/status/".len()..].parse().unwrap_or(500);
            Reply::text(code, &format!("status {code}"))
        }
        _ => Reply::json(404, &json!({"error": "not found"})),
    }
}

/// The introspection answer of the test API's GraphQL schema:
/// `Query { user(id: ID!): User, users: [User!]! }`,
/// `Mutation { createUser(name: String!): User }`,
/// `User { id, name, email, posts: [Post!]! }`, `Post { id, title }`.
pub fn graphql_introspection_json() -> serde_json::Value {
    use serde_json::json;
    let named = |kind: &str, name: &str| json!({"kind": kind, "name": name, "ofType": null});
    let non_null =
        |inner: serde_json::Value| json!({"kind": "NON_NULL", "name": null, "ofType": inner});
    let list = |inner: serde_json::Value| json!({"kind": "LIST", "name": null, "ofType": inner});
    let field = |name: &str, ty: serde_json::Value, args: Vec<serde_json::Value>| json!({"name": name, "description": null, "args": args, "type": ty});
    let arg = |name: &str, ty: serde_json::Value| json!({"name": name, "type": ty});
    let object = |name: &str, fields: Vec<serde_json::Value>| json!({"kind": "OBJECT", "name": name, "description": null, "fields": fields, "inputFields": null, "enumValues": null});
    let scalar = |name: &str| json!({"kind": "SCALAR", "name": name, "description": null, "fields": null, "inputFields": null, "enumValues": null});
    json!({"data": {"__schema": {
        "queryType": {"name": "Query"},
        "mutationType": {"name": "Mutation"},
        "subscriptionType": null,
        "types": [
            object("Query", vec![
                field("user", named("OBJECT", "User"), vec![arg("id", non_null(named("SCALAR", "ID")))]),
                field("users", non_null(list(non_null(named("OBJECT", "User")))), vec![]),
            ]),
            object("Mutation", vec![
                field("createUser", named("OBJECT", "User"), vec![arg("name", non_null(named("SCALAR", "String")))]),
            ]),
            object("User", vec![
                field("id", non_null(named("SCALAR", "ID")), vec![]),
                field("name", named("SCALAR", "String"), vec![]),
                field("email", named("SCALAR", "String"), vec![]),
                field("posts", non_null(list(non_null(named("OBJECT", "Post")))), vec![]),
            ]),
            object("Post", vec![
                field("id", non_null(named("SCALAR", "ID")), vec![]),
                field("title", named("SCALAR", "String"), vec![]),
            ]),
            scalar("ID"),
            scalar("String"),
        ],
    }}})
}

/// [`graphql_introspection_json`] read as a schema.
pub fn graphql_introspection() -> crate::graphql::Schema {
    crate::graphql::Schema::from_introspection(graphql_introspection_json().to_string().as_bytes())
        .expect("the test schema reads")
}
