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

/// How an NTLM test server (or proxy) behaves.
#[derive(Debug, Clone, Copy, Default)]
pub struct NtlmSetup {
    /// A broken server that closes the connection after its challenge.
    pub close_after_challenge: bool,
    /// Offers only `Negotiate` (NTLM inside SPNEGO).
    pub negotiate_only: bool,
    /// Refuses NTLMv2, takes NTLMv1 (an old server).
    pub v1_only: bool,
}

/// A keep-alive HTTP/1.1 server that does NTLM per connection, checking the
/// NTLMv2 proof, the MIC and (over TLS) the channel bindings.
pub struct NtlmServer {
    pub addr: SocketAddr,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    tls: bool,
}

impl NtlmServer {
    /// `close_after_challenge`: a broken server that closes the connection
    /// after its challenge.
    pub fn start(close_after_challenge: bool) -> NtlmServer {
        NtlmServer::start_with(NtlmSetup {
            close_after_challenge,
            ..NtlmSetup::default()
        })
    }

    pub fn start_with(setup: NtlmSetup) -> NtlmServer {
        NtlmServer::listen(setup, None)
    }

    /// Over TLS with the test certificates (`https://localhost:<port>`),
    /// requiring the channel bindings of its certificate (Extended
    /// Protection).
    pub fn start_tls(setup: NtlmSetup) -> NtlmServer {
        let config = super::net::server_config(
            &super::net::TlsSetup {
                alpn: vec![b"http/1.1".to_vec()],
                client_auth: false,
            },
            false,
        );
        NtlmServer::listen(setup, Some(config))
    }

    fn listen(setup: NtlmSetup, tls: Option<Arc<rustls::ServerConfig>>) -> NtlmServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a test port");
        let addr = listener.local_addr().expect("test port");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen2, stop2) = (seen.clone(), stop.clone());
        let ids = Arc::new(AtomicUsize::new(0));
        let is_tls = tls.is_some();
        let channel = tls.as_ref().map(|_| {
            let certs = crate::tls::read_certificates(&super::net::tls_dir().join("server.pem"))
                .expect("server.pem");
            ntlm::tls_server_end_point(certs[0].as_ref())
        });
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let id = ids.fetch_add(1, Ordering::SeqCst) + 1;
                let seen = seen2.clone();
                let tls = tls.clone();
                std::thread::spawn(move || match tls {
                    Some(config) => {
                        let Ok(conn) = rustls::ServerConnection::new(config) else {
                            return;
                        };
                        let mut stream = rustls::StreamOwned::new(conn, stream);
                        while stream.conn.is_handshaking() {
                            if stream.conn.complete_io(&mut stream.sock).is_err() {
                                return;
                            }
                        }
                        ntlm_connection(stream, id, &seen, setup, channel)
                    }
                    None => ntlm_connection(stream, id, &seen, setup, None),
                });
            }
        });
        NtlmServer {
            addr,
            seen,
            stop,
            tls: is_tls,
        }
    }

    pub fn url(&self, path: &str) -> String {
        if self.tls {
            format!("https://localhost:{}{path}", self.addr.port())
        } else {
            format!("http://{}{path}", self.addr)
        }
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
    (id as u64 ^ 0x0123_4567_89ab_cdef).to_le_bytes()
}

/// A connection's handshake, on the server's side.
#[derive(Default)]
pub(crate) struct ServerHandshake {
    negotiate: Vec<u8>,
    challenge: Option<ntlm::Challenge>,
    mech_types: Option<Vec<u8>>,
}

/// What the client proved, for the answer.
pub(crate) struct Proved {
    pub version: u8,
    pub mic: bool,
    pub spnego: bool,
}

/// The answer to a request of an NTLM handshake: a challenge or a refusal
/// (`Err`), or `Ok` when the AUTHENTICATE is good. Also the NTLM message
/// type seen.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ntlm_reply(
    request: &TestRequest,
    id: usize,
    state: &mut ServerHandshake,
    header: &str,
    status: u16,
    challenge_header: &str,
    setup: NtlmSetup,
    channel: Option<[u8; 16]>,
) -> (Result<Proved, Reply>, u32) {
    use base64::Engine;
    let offer = |reply: Reply| {
        if setup.negotiate_only {
            reply.header(challenge_header, "Negotiate")
        } else {
            reply
                .header(challenge_header, "Negotiate")
                .header(challenge_header, "NTLM")
        }
    };
    let value = request.header(header).unwrap_or("").trim();
    let (scheme, token) = value.split_once(' ').unwrap_or((value, ""));
    let spnego = scheme.eq_ignore_ascii_case("negotiate");
    let token = base64::engine::general_purpose::STANDARD
        .decode(token.trim())
        .unwrap_or_default();
    if setup.negotiate_only && !spnego {
        return (Err(offer(Reply::text(status, "Negotiate only"))), 0);
    }
    // The NTLM message, out of SPNEGO's tokens.
    let (message, mic) = if spnego {
        match spnego_parts(&token, state) {
            Some(parts) => parts,
            None => return (Err(offer(Reply::text(status, "bad SPNEGO"))), 0),
        }
    } else {
        (token, None)
    };
    let kind = message
        .get(8..12)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .unwrap_or(0);
    match kind {
        1 => {
            state.negotiate = message;
            let m = ntlm::challenge_message(
                server_challenge(id),
                NTLM_DOMAIN,
                "SERVER",
                Some(132_000_000_000_000_000),
            );
            state.challenge = ntlm::Challenge::parse(&m);
            let value = if spnego {
                let t = ntlm::spnego::response_token(Some(1), true, Some(&m), None);
                format!("Negotiate {}", crate::sign::b64(&t))
            } else {
                ntlm::header_value(&m)
            };
            (
                Err(Reply::text(status, "challenge").header(challenge_header, &value)),
                1,
            )
        }
        3 => {
            let checked = state
                .challenge
                .as_ref()
                .ok_or_else(|| "no challenge on this connection".to_string())
                .and_then(|c| {
                    ntlm::verify_authenticate(
                        &message,
                        NTLM_PASSWORD,
                        &state.negotiate,
                        c,
                        channel,
                        setup.v1_only,
                    )
                })
                .and_then(|v| {
                    let a = ntlm::Authenticate::parse(&message).ok_or("unreadable")?;
                    if !a.user.eq_ignore_ascii_case(NTLM_USER)
                        || !a.domain.eq_ignore_ascii_case(NTLM_DOMAIN)
                    {
                        return Err(format!("unknown user {}\\{}", a.domain, a.user));
                    }
                    if setup.v1_only && v.version != 1 {
                        return Err("NTLMv2 is not accepted here".into());
                    }
                    // SPNEGO's mechListMIC, signed with the session key.
                    if let (true, Some(key)) = (spnego, v.session_key) {
                        let types = state.mech_types.clone().unwrap_or_default();
                        if mic.as_deref() != Some(ntlm::signature(&key, 0, &types).as_slice()) {
                            return Err("bad mechListMIC".into());
                        }
                    }
                    Ok(Proved {
                        version: v.version,
                        mic: v.mic,
                        spnego,
                    })
                });
            match checked {
                Ok(p) => (Ok(p), 3),
                Err(e) => (Err(offer(Reply::text(status, &format!("refused: {e}")))), 3),
            }
        }
        _ => (Err(offer(Reply::text(status, "who are you"))), 0),
    }
}

/// The NTLM message and the `mechListMIC` of a SPNEGO token.
fn spnego_parts(token: &[u8], state: &mut ServerHandshake) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    if let Some((types, message)) = ntlm::spnego::parse_init(token) {
        state.mech_types = Some(types);
        return Some((message, None));
    }
    let r = ntlm::spnego::parse_response(token)?;
    Some((r.token?, r.mic))
}

fn ntlm_connection<S: Read + Write>(
    mut stream: S,
    id: usize,
    seen: &Mutex<Vec<Seen>>,
    setup: NtlmSetup,
    channel: Option<[u8; 16]>,
) {
    let mut state = ServerHandshake::default();
    let mut proved: Option<Proved> = None;
    let mut count = 0;
    while let Some((request, _)) = read_request(&mut stream) {
        count += 1;
        let (answer, kind) = if proved.is_some() {
            (
                Ok(Proved {
                    version: 0,
                    mic: false,
                    spnego: false,
                }),
                0,
            )
        } else {
            ntlm_reply(
                &request,
                id,
                &mut state,
                "authorization",
                401,
                "WWW-Authenticate",
                setup,
                channel,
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
            Err(reply) => {
                let close = setup.close_after_challenge && kind == 1;
                (reply, keep && !close)
            }
            Ok(p) => {
                if proved.is_none() {
                    proved = Some(p);
                }
                let p = proved.as_ref().expect("proved");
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
                            "version": p.version,
                            "mic": p.mic,
                            "spnego": p.spnego,
                            "channelBinding": channel.is_some(),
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
    /// An HTTPS proxy (`server.pem`), which wants NTLM bound to its
    /// certificate.
    tls: bool,
}

impl NtlmProxy {
    pub fn start() -> NtlmProxy {
        NtlmProxy::start_with(NtlmSetup::default())
    }

    /// An HTTPS proxy: TLS with `server.pem` (for `localhost`), NTLM with
    /// the channel bindings of that certificate required.
    pub fn start_tls(setup: NtlmSetup) -> NtlmProxy {
        let config = super::net::server_config(
            &super::net::TlsSetup {
                alpn: vec![b"http/1.1".to_vec()],
                client_auth: false,
            },
            false,
        );
        let certs = crate::tls::read_certificates(&super::net::tls_dir().join("server.pem"))
            .expect("server.pem");
        let channel = ntlm::tls_server_end_point(certs[0].as_ref());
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
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let id = ids.fetch_add(1, Ordering::SeqCst) + 1;
                let seen = seen2.clone();
                let config = config.clone();
                std::thread::spawn(move || {
                    let Ok(conn) = rustls::ServerConnection::new(config) else {
                        return;
                    };
                    let mut stream = rustls::StreamOwned::new(conn, stream);
                    while stream.conn.is_handshaking() {
                        if stream.conn.complete_io(&mut stream.sock).is_err() {
                            return;
                        }
                    }
                    proxy_connection(stream, id, &seen, setup, Some(channel))
                });
            }
        });
        NtlmProxy {
            addr,
            seen,
            stop,
            tls: true,
        }
    }

    pub fn start_with(setup: NtlmSetup) -> NtlmProxy {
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
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                std::thread::spawn(move || proxy_connection(stream, id, &seen, setup, None));
            }
        });
        NtlmProxy {
            addr,
            seen,
            stop,
            tls: false,
        }
    }

    /// `http://DOMAIN%5Cuser:password@127.0.0.1:<port>`
    /// (`https://…@localhost:<port>` for the HTTPS proxy).
    pub fn url(&self) -> String {
        let password = crate::sign::encode_rfc3986(NTLM_PASSWORD);
        if self.tls {
            format!(
                "https://{NTLM_DOMAIN}%5C{NTLM_USER}:{password}@localhost:{}",
                self.addr.port()
            )
        } else {
            format!(
                "http://{NTLM_DOMAIN}%5C{NTLM_USER}:{password}@{}",
                self.addr
            )
        }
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

/// The proxy's client connection: plain or TLS.
trait ProxyClient: Read + Write + Sized {
    /// Joins it to `server` until one side closes.
    fn splice(self, server: TcpStream);
}

impl ProxyClient for TcpStream {
    fn splice(self, server: TcpStream) {
        tunnel(self, server)
    }
}

impl ProxyClient for rustls::StreamOwned<rustls::ServerConnection, TcpStream> {
    /// One thread, both ways, with short read timeouts (the TLS stream is
    /// not shared between threads).
    fn splice(mut self, mut server: TcpStream) {
        let tick = Some(Duration::from_millis(20));
        let _ = self.sock.set_read_timeout(tick);
        let _ = server.set_read_timeout(tick);
        let waiting = |e: &std::io::Error| {
            matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        };
        let mut buf = [0u8; 16384];
        let mut last = std::time::Instant::now();
        loop {
            let mut moved = false;
            match self.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if server.write_all(&buf[..n]).is_err() {
                        break;
                    }
                    moved = true;
                }
                Err(e) if waiting(&e) => {}
                Err(_) => break,
            }
            match server.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if self
                        .write_all(&buf[..n])
                        .and_then(|_| self.flush())
                        .is_err()
                    {
                        break;
                    }
                    moved = true;
                }
                Err(e) if waiting(&e) => {}
                Err(_) => break,
            }
            if moved {
                last = std::time::Instant::now();
            } else if last.elapsed() > Duration::from_secs(10) {
                break;
            }
        }
        self.conn.send_close_notify();
        let _ = self.flush();
    }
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

fn proxy_connection<C: ProxyClient>(
    mut client: C,
    id: usize,
    seen: &Mutex<Vec<String>>,
    setup: NtlmSetup,
    channel: Option<[u8; 16]>,
) {
    let note = |s: String| {
        if let Ok(mut seen) = seen.lock() {
            seen.push(s);
        }
    };
    let mut state = ServerHandshake::default();
    let mut authenticated = false;
    let mut upstream: Option<(String, TcpStream)> = None;
    let scheme = if setup.negotiate_only {
        "Negotiate"
    } else {
        "NTLM"
    };
    while let Some((request, rest)) = read_request(&mut client) {
        if !authenticated {
            let value = request.header("proxy-authorization").unwrap_or("");
            if !value.starts_with("NTLM ") && !value.starts_with("Negotiate ") {
                note(format!("407 {}", value.split(' ').next().unwrap_or("none")));
                let reply = Reply::text(407, "proxy auth").header("Proxy-Authenticate", scheme);
                let _ = client.write_all(&bytes(&reply, false));
                return;
            }
            let (answer, kind) = ntlm_reply(
                &request,
                1000 + id,
                &mut state,
                "proxy-authorization",
                407,
                "Proxy-Authenticate",
                setup,
                channel,
            );
            note(format!("{} {kind}", value.split(' ').next().unwrap_or("")));
            if let Err(reply) = answer {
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
            client.splice(server);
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
    let (service, _, key) = aws_verify(request, url, |id| {
        (id == AWS_ACCESS_KEY).then(|| AWS_SECRET_KEY.to_string())
    })?;
    if key != AWS_ACCESS_KEY {
        return Err(format!("unknown key {key}"));
    }
    Ok(service)
}

/// A request signed with AWS Signature v4, checked as AWS does: the
/// signature recomputed from the headers it says it signed, with the
/// secret of its access key. Gives the service, the region and the key.
pub fn aws_verify(
    request: &TestRequest,
    url: &str,
    secret_of: impl Fn(&str) -> Option<String>,
) -> Result<(String, String, String), String> {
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
    if parts.len() != 5 {
        return Err(format!("bad credential {credential}"));
    }
    let secret = secret_of(parts[0]).ok_or(format!("unknown key {}", parts[0]))?;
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
        access_key_id: parts[0].into(),
        secret_access_key: secret,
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
        Ok((
            parts[3].to_string(),
            parts[2].to_string(),
            parts[0].to_string(),
        ))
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
