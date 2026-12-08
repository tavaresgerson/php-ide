//! Servers that check the auth modes of L-25 the way the real ones do:
//!
//! - [`NtlmServer`]: keeps connections alive and authenticates each one
//!   with the NTLM handshake (as IIS does), so a handshake split over two
//!   connections fails; it verifies the NTLMv2 proof with the password.
//! - [`NtlmProxy`]: an HTTP proxy that answers Basic with `407
//!   Proxy-Authenticate: NTLM` and takes the NTLM handshake on `CONNECT`
//!   and on plain HTTP (its connection to the server kept per client
//!   connection, so NTLM to the server works through it too).
//! - [`route`]: the API's routes that verify a signature from what they
//!   received: `/auth/wsse`, `/auth/oauth1`, `/auth/aws`,
//!   `/auth/edgegrid`, `/auth/digest-int`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::{read_request, Reply, TestRequest};
use crate::ntlm;

/// The NTLM test user (`DOMAIN\ana`).
pub const NTLM_USER: &str = "ana";
pub const NTLM_DOMAIN: &str = "CORP";
pub const NTLM_PASSWORD: &str = "Pa55w0rd!";

/// The key and secrets the verifying routes know.
pub const WSSE_USER: &str = "bob";
pub const WSSE_PASSWORD: &str = "wsse-secret";
pub const OAUTH1_CONSUMER_SECRET: &str = "consumer-secret";
pub const OAUTH1_TOKEN_SECRET: &str = "token-secret";
pub const AWS_ACCESS_KEY: &str = "AKIDTESTIDE";
pub const AWS_SECRET_KEY: &str = "ide/secret+key";
pub const EDGEGRID_CLIENT_SECRET: &str = "ZWRnZWdyaWQtdGVzdC1zZWNyZXQ=";
pub const DIGEST_USER: &str = "ana";
pub const DIGEST_PASSWORD: &str = "pw";

/// A response that keeps the connection open (or closes it).
fn bytes(reply: &Reply, keep_alive: bool) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {} {}\r\n",
        reply.status,
        super::reason(reply.status)
    );
    for (name, value) in &reply.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: {}\r\n\r\n",
        reply.body.len(),
        if keep_alive { "keep-alive" } else { "close" }
    ));
    let mut b = out.into_bytes();
    b.extend_from_slice(&reply.body);
    b
}

/// What an NTLM server saw: the connection, the NTLM message type
/// (0: none) and the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub connection: usize,
    pub message: u32,
    pub target: String,
}

fn message_type(value: Option<&str>) -> (u32, Vec<u8>) {
    use base64::Engine;
    let Some(token) = value.and_then(|v| v.trim().strip_prefix("NTLM ")) else {
        return (0, Vec::new());
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(token.trim())
        .unwrap_or_default();
    let kind = bytes
        .get(8..12)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .unwrap_or(0);
    (kind, bytes)
}

/// A keep-alive HTTP/1.1 server that does NTLM per connection.
pub struct NtlmServer {
    pub addr: SocketAddr,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
}

impl NtlmServer {
    /// `close_after_challenge`: a broken server that closes the connection
    /// after its challenge.
    pub fn start(close_after_challenge: bool) -> NtlmServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a test port");
        let addr = listener.local_addr().expect("test port");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen2, stop2) = (seen.clone(), stop.clone());
        let ids = Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let id = ids.fetch_add(1, Ordering::SeqCst) + 1;
                let seen = seen2.clone();
                std::thread::spawn(move || {
                    ntlm_connection(stream, id, &seen, close_after_challenge)
                });
            }
        });
        NtlmServer { addr, seen, stop }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// The connections the requests came on.
    pub fn connections(&self) -> usize {
        let mut ids: Vec<usize> = self.seen().iter().map(|s| s.connection).collect();
        ids.dedup();
        ids.len()
    }
}

impl Drop for NtlmServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

/// The server's challenge for a connection.
fn server_challenge(id: usize) -> [u8; 8] {
    let mut c = [0x5au8; 8];
    c[..8].copy_from_slice(&(id as u64 ^ 0x0123_4567_89ab_cdef).to_le_bytes());
    c
}

/// One NTLM connection: the answer to each request, until it closes.
pub(crate) fn ntlm_reply(
    request: &TestRequest,
    id: usize,
    challenge: &mut Option<[u8; 8]>,
    header: &str,
    status: u16,
    challenge_header: &str,
) -> (Option<Reply>, u32) {
    let (kind, message) = message_type(request.header(header));
    match kind {
        1 => {
            let c = server_challenge(id);
            *challenge = Some(c);
            let m =
                ntlm::challenge_message(c, NTLM_DOMAIN, "SERVER", Some(132_000_000_000_000_000));
            (
                Some(
                    Reply::text(status, "challenge")
                        .header(challenge_header, &ntlm::header_value(&m)),
                ),
                1,
            )
        }
        3 => {
            let ok = challenge.is_some_and(|c| {
                ntlm::Authenticate::parse(&message).is_some_and(|a| {
                    a.user.eq_ignore_ascii_case(NTLM_USER)
                        && a.domain.eq_ignore_ascii_case(NTLM_DOMAIN)
                        && a.verify(NTLM_PASSWORD, &c)
                })
            });
            if ok {
                (None, 3)
            } else {
                (
                    Some(Reply::text(status, "refused").header(challenge_header, "NTLM")),
                    3,
                )
            }
        }
        _ => (
            Some(
                Reply::text(status, "who are you")
                    .header(challenge_header, "Negotiate")
                    .header(challenge_header, "NTLM"),
            ),
            0,
        ),
    }
}

fn ntlm_connection(
    mut stream: TcpStream,
    id: usize,
    seen: &Mutex<Vec<Seen>>,
    close_after_challenge: bool,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut challenge = None;
    let mut authenticated = false;
    let mut count = 0;
    while let Some((request, _)) = read_request(&mut stream) {
        count += 1;
        let (answer, kind) = if authenticated {
            (None, 0)
        } else {
            ntlm_reply(
                &request,
                id,
                &mut challenge,
                "authorization",
                401,
                "WWW-Authenticate",
            )
        };
        if let Ok(mut s) = seen.lock() {
            s.push(Seen {
                connection: id,
                message: kind,
                target: request.target.clone(),
            });
        }
        let keep = !request
            .header("connection")
            .is_some_and(|c| c.eq_ignore_ascii_case("close"));
        let (reply, keep) = match answer {
            Some(reply) => {
                let close = close_after_challenge && kind == 1;
                (reply, keep && !close)
            }
            None => {
                authenticated = true;
                let reply = if request.path() == "/redirect" {
                    Reply::text(302, "").header("Location", "/after")
                } else {
                    Reply::json(
                        200,
                        &json!({
                            "user": NTLM_USER,
                            "connection": id,
                            "request": count,
                            "method": request.method,
                            "path": request.path(),
                            "body": String::from_utf8_lossy(&request.body),
                        }),
                    )
                };
                (reply, keep)
            }
        };
        if stream.write_all(&bytes(&reply, keep)).is_err() || !keep {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// A proxy that wants NTLM.

/// An HTTP proxy that asks for NTLM: Basic (or nothing) gets `407` with
/// `Proxy-Authenticate: NTLM` and the connection closed; the handshake
/// authenticates the connection, then `CONNECT` opens a tunnel and plain
/// HTTP is forwarded (one connection to the server per client
/// connection).
pub struct NtlmProxy {
    pub addr: SocketAddr,
    /// `CONNECT host:port`, `GET http://…`, `407 Basic`, `NTLM 1`, `NTLM 3`.
    pub seen: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl NtlmProxy {
    pub fn start() -> NtlmProxy {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a proxy port");
        let addr = listener.local_addr().expect("proxy port");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen2, stop2) = (seen.clone(), stop.clone());
        let ids = Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let id = ids.fetch_add(1, Ordering::SeqCst) + 1;
                let seen = seen2.clone();
                std::thread::spawn(move || proxy_connection(stream, id, &seen));
            }
        });
        NtlmProxy { addr, seen, stop }
    }

    /// `http://DOMAIN%5Cuser:password@127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!(
            "http://{NTLM_DOMAIN}%5C{NTLM_USER}:{}@{}",
            crate::sign::encode_rfc3986(NTLM_PASSWORD),
            self.addr
        )
    }

    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl Drop for NtlmProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

/// Copies both ways until one side closes.
fn tunnel(client: TcpStream, server: TcpStream) {
    let (Ok(mut c2), Ok(mut s2)) = (client.try_clone(), server.try_clone()) else {
        return;
    };
    let (mut client, mut server) = (client, server);
    let up = std::thread::spawn(move || {
        let _ = std::io::copy(&mut c2, &mut s2);
        let _ = s2.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut server, &mut client);
    let _ = client.shutdown(std::net::Shutdown::Write);
    let _ = up.join();
}

/// Reads one response (head and a Content-Length or chunked body) from
/// the server, as bytes.
fn read_response(server: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = server.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok());
    match length {
        Some(n) => {
            while buf.len() < head_end + n {
                let read = server.read(&mut chunk).ok()?;
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
            }
        }
        None => {
            let _ = server.read_to_end(&mut buf);
        }
    }
    Some(buf)
}

fn proxy_connection(mut client: TcpStream, id: usize, seen: &Mutex<Vec<String>>) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(10)));
    let note = |s: String| {
        if let Ok(mut seen) = seen.lock() {
            seen.push(s);
        }
    };
    let mut challenge = None;
    let mut authenticated = false;
    let mut upstream: Option<(String, TcpStream)> = None;
    while let Some((request, rest)) = read_request(&mut client) {
        if !authenticated {
            let value = request.header("proxy-authorization").unwrap_or("");
            if !value.starts_with("NTLM ") {
                note(format!("407 {}", value.split(' ').next().unwrap_or("none")));
                let reply = Reply::text(407, "proxy auth").header("Proxy-Authenticate", "NTLM");
                let _ = client.write_all(&bytes(&reply, false));
                return;
            }
            let (answer, kind) = ntlm_reply(
                &request,
                1000 + id,
                &mut challenge,
                "proxy-authorization",
                407,
                "Proxy-Authenticate",
            );
            note(format!("NTLM {kind}"));
            if let Some(reply) = answer {
                let keep = kind == 1;
                if client.write_all(&bytes(&reply, keep)).is_err() || !keep {
                    return;
                }
                continue;
            }
            authenticated = true;
        }
        if request.method == "CONNECT" {
            note(format!("CONNECT {}", request.target));
            let Ok(mut server) = TcpStream::connect(request.target.as_str()) else {
                let _ = client.write_all(&bytes(&Reply::text(502, "no route"), false));
                return;
            };
            let _ = client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
            let _ = server.write_all(&rest);
            tunnel(client, server);
            return;
        }
        note(format!("{} {}", request.method, request.target));
        let Ok(url) = url::Url::parse(&request.target) else {
            return;
        };
        let address = format!(
            "{}:{}",
            url.host_str().unwrap_or_default(),
            url.port_or_known_default().unwrap_or(80)
        );
        // The same server connection for this client connection.
        if upstream.as_ref().is_none_or(|(a, _)| *a != address) {
            match TcpStream::connect(&address) {
                Ok(s) => upstream = Some((address.clone(), s)),
                Err(_) => return,
            }
        }
        let Some((_, server)) = upstream.as_mut() else {
            return;
        };
        let mut target = url.path().to_string();
        if let Some(q) = url.query() {
            target.push('?');
            target.push_str(q);
        }
        let mut head = format!("{} {target} HTTP/1.1\r\n", request.method);
        for (name, value) in &request.headers {
            if !name.to_ascii_lowercase().starts_with("proxy-") {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
        }
        head.push_str("\r\n");
        let _ = server.write_all(head.as_bytes());
        let _ = server.write_all(&request.body);
        let Some(answer) = read_response(server) else {
            return;
        };
        let closing = String::from_utf8_lossy(&answer)
            .to_ascii_lowercase()
            .contains("connection: close");
        if closing {
            upstream = None;
        }
        if client.write_all(&answer).is_err() {
            return;
        }
        if request
            .header("connection")
            .is_some_and(|c| c.eq_ignore_ascii_case("close"))
        {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Routes that verify signatures.

fn denied(why: &str) -> Reply {
    Reply::json(401, &json!({"error": why}))
}

/// The API's auth routes; `None` for other paths.
pub fn route(request: &TestRequest) -> Option<Reply> {
    let host = request.header("host").unwrap_or("localhost").to_string();
    let url = format!("http://{host}{}", request.target);
    Some(match request.path() {
        "/auth/wsse" => match request.header("x-wsse") {
            Some(v) if crate::wsse::verify(v, WSSE_USER, WSSE_PASSWORD) => {
                Reply::json(200, &json!({"user": WSSE_USER}))
            }
            _ => denied("bad X-WSSE"),
        },
        "/auth/oauth1" => match crate::oauth1::verify(
            &request.method,
            &url,
            &request.headers,
            &request.body,
            OAUTH1_CONSUMER_SECRET,
            OAUTH1_TOKEN_SECRET,
        ) {
            Ok(params) => {
                let get = |k: &str| {
                    params
                        .iter()
                        .find(|(n, _)| n == k)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                Reply::json(
                    200,
                    &json!({
                        "consumer": get("oauth_consumer_key"),
                        "token": get("oauth_token"),
                        "method": get("oauth_signature_method"),
                        "bodyHash": get("oauth_body_hash"),
                    }),
                )
            }
            Err(e) => denied(&e),
        },
        p if p.starts_with("/auth/aws") => match aws_check(request, &url) {
            Ok(service) => Reply::json(200, &json!({"service": service})),
            Err(e) => denied(&e),
        },
        "/auth/edgegrid" => match edgegrid_check(request, &url) {
            Ok(()) => Reply::json(200, &json!({"ok": true})),
            Err(e) => denied(&e),
        },
        "/auth/digest-int" => match request.header("authorization") {
            Some(a)
                if crate::digest::verify_for(
                    a,
                    DIGEST_USER,
                    DIGEST_PASSWORD,
                    &request.method,
                    &request.body,
                ) =>
            {
                Reply::json(200, &json!({"user": DIGEST_USER}))
            }
            _ => Reply::json(401, &json!({"error": "unauthorized"})).header(
                "WWW-Authenticate",
                r#"Digest realm="ide-int", qop="auth-int", nonce="0a4f113b", algorithm=SHA-256, userhash=true"#,
            ),
        },
        _ => return None,
    })
}

/// AWS: the signature recomputed from the headers it says it signed.
fn aws_check(request: &TestRequest, url: &str) -> Result<String, String> {
    let auth = request.header("authorization").ok_or("no Authorization")?;
    let rest = auth
        .strip_prefix("AWS4-HMAC-SHA256 ")
        .ok_or("not AWS4-HMAC-SHA256")?;
    let field = |name: &str| {
        rest.split(", ")
            .find_map(|p| p.strip_prefix(&format!("{name}=")))
            .unwrap_or("")
            .to_string()
    };
    let credential = field("Credential");
    let parts: Vec<&str> = credential.split('/').collect();
    if parts.len() != 5 || parts[0] != AWS_ACCESS_KEY {
        return Err(format!("bad credential {credential}"));
    }
    let mut signed = Vec::new();
    for name in field("SignedHeaders").split(';') {
        let values: Vec<String> = request
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| crate::aws::header_value(v))
            .collect();
        if values.is_empty() {
            return Err(format!("signed header {name} missing"));
        }
        signed.push((name.to_string(), values.join(",")));
    }
    let body_hash = match request.header("x-amz-content-sha256") {
        Some(hash) if hash != crate::sign::hex(&crate::sign::sha256(&request.body)) => {
            return Err("x-amz-content-sha256 is not the body's".into());
        }
        Some(hash) => hash.to_string(),
        None => crate::sign::hex(&crate::sign::sha256(&request.body)),
    };
    let datetime = request.header("x-amz-date").ok_or("no X-Amz-Date")?;
    let config = crate::aws::Config {
        access_key_id: AWS_ACCESS_KEY.into(),
        secret_access_key: AWS_SECRET_KEY.into(),
        ..crate::aws::Config::default()
    };
    let url = url::Url::parse(url).map_err(|e| e.to_string())?;
    let scope = crate::aws::Scope {
        datetime,
        region: parts[2],
        service: parts[3],
    };
    let expected =
        crate::aws::authorization(&config, &request.method, &url, signed, &body_hash, &scope);
    if expected == auth {
        Ok(parts[3].to_string())
    } else {
        Err(format!("bad signature (expected {expected})"))
    }
}

/// EdgeGrid: recomputed with the header's nonce and time; the headers
/// signed are named in `X-Test-Headers-To-Sign` (not signed itself).
fn edgegrid_check(request: &TestRequest, url: &str) -> Result<(), String> {
    let auth = request.header("authorization").ok_or("no Authorization")?;
    let rest = auth.strip_prefix("EG1-HMAC-SHA256 ").ok_or("not EG1")?;
    let field = |name: &str| {
        rest.split(';')
            .find_map(|p| p.strip_prefix(&format!("{name}=")))
            .unwrap_or("")
            .to_string()
    };
    let config = crate::edgegrid::Config {
        access_token: field("access_token"),
        client_token: field("client_token"),
        client_secret: EDGEGRID_CLIENT_SECRET.into(),
        nonce: field("nonce"),
        timestamp: field("timestamp"),
        base_url: String::new(),
        headers_to_sign: request
            .header("x-test-headers-to-sign")
            .unwrap_or("")
            .into(),
        max_body_size: String::new(),
    };
    let mut wire = crate::client::WireRequest::new(&request.method, url);
    wire.headers = request.headers.clone();
    wire.body = request.body.clone();
    if crate::edgegrid::authorization(&config, &wire)? == auth {
        Ok(())
    } else {
        Err("bad signature".into())
    }
}
