//! Servers for the transport's tests beyond plain HTTP/1.1: HTTP/2 (the
//! IDE's framing on the server's side: prior knowledge, `Upgrade: h2c`,
//! ALPN), TLS with the test certificates (asking for a client certificate
//! or not), HTTP/3 (quinn and h3), and proxies (HTTP with `CONNECT` and
//! the absolute form, HTTPS, SOCKS4/4a/5 with user and password).
//!
//! The certificates are in `tests/fixtures/tls`, made with OpenSSL 3: a
//! CA (`ca.pem`), `localhost` signed by it (`server.pem`, also for
//! 127.0.0.1 and ::1), a client certificate (`client.pem`) and its key —
//! plain, PKCS#8 encrypted, OpenSSL's traditional encryption — and PFX
//! files (AES and 3DES), all with the passphrase [`PASSPHRASE`].

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::PrivateKeyDer;

use super::{Handler, Reply, TestRequest, TestServer};
use crate::h2::{encode_fields, header_frames, PREFACE};

/// The passphrase of the test keys and PFX files.
pub const PASSPHRASE: &str = "secret";

/// `tests/fixtures/tls` of this crate.
pub fn tls_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls")
}

/// How a TLS test server answers.
#[derive(Debug, Clone)]
pub struct TlsSetup {
    /// `h2`, `http/1.1`… (empty: no ALPN).
    pub alpn: Vec<Vec<u8>>,
    /// Asks for a client certificate signed by the test CA, and refuses
    /// the handshake without one.
    pub client_auth: bool,
}

impl Default for TlsSetup {
    fn default() -> Self {
        TlsSetup {
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            client_auth: false,
        }
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The server side of the test certificates.
pub fn server_config(setup: &TlsSetup, tls13_only: bool) -> Arc<rustls::ServerConfig> {
    let dir = tls_dir();
    let certs = crate::tls::read_certificates(&dir.join("server.pem")).expect("server.pem");
    let key = PrivateKeyDer::from_pem_file(dir.join("server-key.pem")).expect("server-key.pem");
    let versions: &[&rustls::SupportedProtocolVersion] = if tls13_only {
        &[&rustls::version::TLS13]
    } else {
        rustls::DEFAULT_VERSIONS
    };
    let builder = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(versions)
        .expect("TLS versions");
    let builder = if setup.client_auth {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(
            crate::tls::read_certificates(&dir.join("ca.pem")).expect("ca.pem"),
        );
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            provider(),
        )
        .build()
        .expect("a client verifier");
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };
    let mut config = builder
        .with_single_cert(certs, key)
        .expect("the server certificate");
    config.alpn_protocols = setup.alpn.clone();
    Arc::new(config)
}

impl TestServer {
    /// An HTTPS server on a free loopback port (`https://localhost:<port>`
    /// with the test CA), HTTP/2 or HTTP/1.1 as ALPN says.
    pub fn tls(
        setup: TlsSetup,
        handler: impl Fn(&TestRequest) -> Reply + Send + Sync + 'static,
    ) -> TestServer {
        let config = server_config(&setup, false);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a test port");
        let addr = listener.local_addr().expect("test port");
        let stop = Arc::new(AtomicBool::new(false));
        let handler: Arc<Handler> = Arc::new(handler);
        let stopping = stop.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopping.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(tcp) = stream else { continue };
                let handler = handler.clone();
                let config = config.clone();
                std::thread::spawn(move || {
                    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
                    let Ok(conn) = rustls::ServerConnection::new(config) else {
                        return;
                    };
                    let mut tls = rustls::StreamOwned::new(conn, tcp);
                    while tls.conn.is_handshaking() {
                        if tls.conn.complete_io(&mut tls.sock).is_err() {
                            return;
                        }
                    }
                    let client_cert = tls.conn.peer_certificates().is_some();
                    super::serve_stream(tls, &*handler, client_cert);
                });
            }
        });
        TestServer {
            addr,
            stop,
            quic: None,
        }
    }

    /// `https://localhost:<port><path>`.
    pub fn https_url(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.addr.port())
    }

    /// An HTTP/3 server on a free loopback UDP port.
    pub fn h3(handler: impl Fn(&TestRequest) -> Reply + Send + Sync + 'static) -> TestServer {
        let setup = TlsSetup {
            alpn: vec![b"h3".to_vec()],
            client_auth: false,
        };
        TestServer::h3_with(setup, handler)
    }

    pub fn h3_with(
        setup: TlsSetup,
        handler: impl Fn(&TestRequest) -> Reply + Send + Sync + 'static,
    ) -> TestServer {
        let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(server_config(&setup, true))
            .expect("a QUIC server configuration");
        let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        let handler: Arc<Handler> = Arc::new(handler);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async move {
                let endpoint = quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap())
                    .expect("a QUIC endpoint");
                let _ = tx.send(endpoint.clone());
                while let Some(incoming) = endpoint.accept().await {
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        let _ = h3_connection(incoming, handler).await;
                    });
                }
            });
        });
        let endpoint: quinn::Endpoint = rx.recv().expect("the QUIC endpoint");
        TestServer {
            addr: endpoint.local_addr().expect("the QUIC port"),
            stop: Arc::new(AtomicBool::new(false)),
            quic: Some(endpoint),
        }
    }
}

async fn h3_connection(
    incoming: quinn::Incoming,
    handler: Arc<Handler>,
) -> Result<(), Box<dyn std::error::Error>> {
    use bytes::Buf;
    let conn = incoming.await?;
    let client_cert = conn.peer_identity().is_some();
    let mut h3conn: h3::server::Connection<h3_quinn::Connection, bytes::Bytes> =
        h3::server::Connection::new(h3_quinn::Connection::new(conn)).await?;
    while let Some(resolver) = h3conn.accept().await? {
        let (request, mut stream) = resolver.resolve_request().await?;
        let mut body = Vec::new();
        while let Some(mut chunk) = stream.recv_data().await? {
            body.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
        }
        let mut target = request.uri().path().to_string();
        if let Some(q) = request.uri().query() {
            target.push('?');
            target.push_str(q);
        }
        let mut headers: Vec<(String, String)> = request
            .headers()
            .iter()
            .map(|(n, v)| {
                (
                    n.as_str().to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        if let Some(authority) = request.uri().authority() {
            headers.insert(0, ("host".into(), authority.to_string()));
        }
        let test = TestRequest {
            method: request.method().to_string(),
            target,
            headers,
            body,
            version: "HTTP/3".into(),
            client_cert,
        };
        // A slow answer must not hold the other connections.
        let answer = handler.clone();
        let method = test.method.clone();
        let reply = tokio::task::spawn_blocking(move || answer(&test)).await?;
        let mut response = http::Response::builder().status(reply.status());
        for (name, value) in reply.headers() {
            if !matches!(
                name.to_ascii_lowercase().as_str(),
                "connection" | "transfer-encoding" | "content-length"
            ) {
                response = response.header(name.to_ascii_lowercase(), value);
            }
        }
        response = response.header("content-length", reply.body().len().to_string());
        stream.send_response(response.body(())?).await?;
        if !reply.body().is_empty() && method != "HEAD" {
            for chunk in reply.body().chunks(64 << 10) {
                stream
                    .send_data(bytes::Bytes::copy_from_slice(chunk))
                    .await?;
            }
        }
        stream.finish().await?;
    }
    Ok(())
}

/// HTTP/2 frames on the server's side, for the tests.
struct H2Server<'a, S: Read + Write> {
    io: crate::wire::Prefixed<S>,
    handler: &'a Handler,
    client_cert: bool,
    decoder: loona_hpack::Decoder<'static>,
    conn_window: i64,
    initial: i64,
    /// Requests being received, by stream.
    receiving: HashMap<u32, TestRequest>,
    /// Header blocks waiting for CONTINUATION.
    block: Option<(u32, Vec<u8>, bool)>,
    /// Responses being sent: stream, window, what is left of the body.
    sending: Vec<(u32, i64, Vec<u8>)>,
}

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&stream.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn initial_window(settings: &[u8]) -> Option<i64> {
    settings
        .as_chunks::<6>()
        .0
        .iter()
        .find(|e| u16::from_be_bytes([e[0], e[1]]) == 0x4)
        .map(|e| i64::from(u32::from_be_bytes([e[2], e[3], e[4], e[5]])))
}

impl<S: Read + Write> H2Server<'_, S> {
    fn read_frame(&mut self) -> io::Result<(u8, u8, u32, Vec<u8>)> {
        let mut head = [0u8; 9];
        self.io.read_exact(&mut head)?;
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
        let mut payload = vec![0u8; len];
        self.io.read_exact(&mut payload)?;
        Ok((head[3], head[4], stream, payload))
    }

    fn respond(&mut self, stream: u32, request: TestRequest) -> io::Result<()> {
        let reply = (self.handler)(&request);
        let mut fields = vec![(":status".to_string(), reply.status().to_string())];
        for (name, value) in reply.headers() {
            let name = name.to_ascii_lowercase();
            if !matches!(
                name.as_str(),
                "connection" | "transfer-encoding" | "content-length"
            ) {
                fields.push((name, value.clone()));
            }
        }
        fields.push(("content-length".into(), reply.body().len().to_string()));
        let body = if request.method == "HEAD" {
            Vec::new()
        } else {
            reply.body().to_vec()
        };
        let block = encode_fields(&fields);
        self.io
            .write_all(&header_frames(stream, &block, body.is_empty(), 16_384))?;
        if !body.is_empty() {
            self.sending.push((stream, self.initial, body));
        }
        Ok(())
    }

    /// Sends what the windows allow of the responses' bodies.
    fn pump(&mut self) -> io::Result<()> {
        let mut i = 0;
        while i < self.sending.len() {
            let conn_window = self.conn_window;
            let (stream, window, body) = &mut self.sending[i];
            let room = (*window).min(conn_window).clamp(0, 16_384) as usize;
            if room == 0 {
                i += 1;
                continue;
            }
            let n = room.min(body.len());
            let last = n == body.len();
            let chunk: Vec<u8> = body.drain(..n).collect();
            *window -= n as i64;
            let stream = *stream;
            self.conn_window -= n as i64;
            self.io
                .write_all(&frame(0x0, if last { 0x1 } else { 0 }, stream, &chunk))?;
            if last {
                self.sending.remove(i);
            }
        }
        self.io.flush()
    }

    fn header_block(&mut self, stream: u32, block: Vec<u8>, end: bool) -> io::Result<()> {
        let fields = self
            .decoder
            .decode(&block)
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        let mut request = TestRequest {
            version: "HTTP/2".into(),
            client_cert: self.client_cert,
            ..TestRequest::default()
        };
        for (name, value) in fields {
            let name = String::from_utf8_lossy(&name).into_owned();
            let value = String::from_utf8_lossy(&value).into_owned();
            match name.as_str() {
                ":method" => request.method = value,
                ":path" => request.target = value,
                ":authority" => request.headers.insert(0, ("host".into(), value)),
                n if n.starts_with(':') => {}
                _ => request.headers.push((name, value)),
            }
        }
        if end {
            self.respond(stream, request)
        } else {
            self.receiving.insert(stream, request);
            Ok(())
        }
    }

    fn run(&mut self, upgraded: Option<TestRequest>) -> io::Result<()> {
        // SETTINGS first (none changed), then the response to the
        // upgraded request.
        self.io.write_all(&frame(0x4, 0, 0, &[]))?;
        if let Some(request) = upgraded {
            self.respond(1, request)?;
        }
        loop {
            self.pump()?;
            let (kind, flags, stream, payload) = match self.read_frame() {
                Ok(f) => f,
                Err(_) => return Ok(()),
            };
            if let Some((on, mut block, end)) = self.block.take() {
                block.extend_from_slice(&payload);
                if flags & 0x4 != 0 {
                    self.header_block(on, block, end)?;
                } else {
                    self.block = Some((on, block, end));
                }
                continue;
            }
            match kind {
                0x0 => {
                    let mut data = &payload[..];
                    if flags & 0x8 != 0 {
                        let pad = data[0] as usize;
                        data = &data[1..data.len() - pad];
                    }
                    if let Some(request) = self.receiving.get_mut(&stream) {
                        request.body.extend_from_slice(data);
                    }
                    if !payload.is_empty() {
                        let inc = (payload.len() as u32).to_be_bytes();
                        self.io.write_all(&frame(0x8, 0, 0, &inc))?;
                        if flags & 0x1 == 0 {
                            self.io.write_all(&frame(0x8, 0, stream, &inc))?;
                        }
                    }
                    if flags & 0x1 != 0 {
                        if let Some(request) = self.receiving.remove(&stream) {
                            self.respond(stream, request)?;
                        }
                    }
                }
                0x1 => {
                    let mut data = &payload[..];
                    if flags & 0x8 != 0 {
                        let pad = data[0] as usize;
                        data = &data[1..data.len() - pad];
                    }
                    if flags & 0x20 != 0 {
                        data = &data[5..];
                    }
                    let end = flags & 0x1 != 0;
                    if flags & 0x4 != 0 {
                        self.header_block(stream, data.to_vec(), end)?;
                    } else {
                        self.block = Some((stream, data.to_vec(), end));
                    }
                }
                0x4 if flags & 0x1 == 0 => {
                    if let Some(window) = initial_window(&payload) {
                        let delta = window - self.initial;
                        self.initial = window;
                        for (_, w, _) in &mut self.sending {
                            *w += delta;
                        }
                    }
                    self.io.write_all(&frame(0x4, 0x1, 0, &[]))?;
                }
                0x6 if flags & 0x1 == 0 => {
                    self.io.write_all(&frame(0x6, 0x1, 0, &payload))?;
                }
                0x8 => {
                    let inc = i64::from(
                        u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                            & 0x7fff_ffff,
                    );
                    if stream == 0 {
                        self.conn_window += inc;
                    } else if let Some((_, w, _)) =
                        self.sending.iter_mut().find(|(s, _, _)| *s == stream)
                    {
                        *w += inc;
                    }
                }
                0x7 if self.sending.is_empty() => return Ok(()),
                _ => {}
            }
        }
    }
}

/// HTTP/2 on a connection: after the preface's first line (prior
/// knowledge, `rest` holds what followed) or after `101 Switching
/// Protocols` (`upgraded`: the request and its `HTTP2-Settings`).
pub(crate) fn serve_h2<S: Read + Write>(
    stream: S,
    handler: &Handler,
    upgraded: Option<(TestRequest, String)>,
    rest: Vec<u8>,
    client_cert: bool,
) {
    use base64::Engine;
    let mut io = crate::wire::Prefixed::new(rest, stream);
    let expected: &[u8] = if upgraded.is_some() {
        PREFACE
    } else {
        b"SM\r\n\r\n"
    };
    let mut preface = vec![0u8; expected.len()];
    if io.read_exact(&mut preface).is_err() || preface != expected {
        return;
    }
    let initial = upgraded
        .as_ref()
        .and_then(|(_, s)| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(s.trim_end_matches('='))
                .ok()
        })
        .and_then(|s| initial_window(&s))
        .unwrap_or(65_535);
    let mut server = H2Server {
        io,
        handler,
        client_cert,
        decoder: loona_hpack::Decoder::new(),
        conn_window: 65_535,
        initial,
        receiving: HashMap::new(),
        block: None,
        sending: Vec::new(),
    };
    let _ = server.run(upgraded.map(|(r, _)| r));
}

/// What a test proxy is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    /// `CONNECT` and the absolute form.
    Http,
    /// The same, over TLS (the test certificate).
    Https,
    Socks4,
    Socks5,
}

/// A proxy on a free loopback port; it notes the targets asked for.
pub struct TestProxy {
    pub addr: SocketAddr,
    /// `CONNECT host:port`, `GET http://…`, `SOCKS5 host:port`…
    pub seen: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl TestProxy {
    /// `credentials`: the user and password it asks for (Basic for HTTP,
    /// RFC 1929 for SOCKS5, the user id for SOCKS4).
    pub fn start(kind: ProxyKind, credentials: Option<(&str, &str)>) -> TestProxy {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a proxy port");
        let addr = listener.local_addr().expect("proxy port");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let credentials = credentials.map(|(u, p)| (u.to_string(), p.to_string()));
        let (seen2, stop2) = (seen.clone(), stop.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(tcp) = stream else { continue };
                let seen = seen2.clone();
                let credentials = credentials.clone();
                std::thread::spawn(move || {
                    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
                    let Ok(raw) = tcp.try_clone() else { return };
                    let _ = match kind {
                        ProxyKind::Http => http_proxy(raw, tcp, &seen, &credentials),
                        ProxyKind::Https => {
                            let config = server_config(
                                &TlsSetup {
                                    alpn: vec![b"http/1.1".to_vec()],
                                    client_auth: false,
                                },
                                false,
                            );
                            let Ok(conn) = rustls::ServerConnection::new(config) else {
                                return;
                            };
                            let mut tls = rustls::StreamOwned::new(conn, tcp);
                            while tls.conn.is_handshaking() {
                                if tls.conn.complete_io(&mut tls.sock).is_err() {
                                    return;
                                }
                            }
                            http_proxy(raw, tls, &seen, &credentials)
                        }
                        ProxyKind::Socks4 => socks4(tcp, &seen, &credentials),
                        ProxyKind::Socks5 => socks5(tcp, &seen, &credentials),
                    };
                });
            }
        });
        TestProxy { addr, seen, stop }
    }

    /// `scheme://[user:password@]127.0.0.1:<port>`.
    pub fn url(&self, scheme: &str, credentials: Option<(&str, &str)>) -> String {
        match credentials {
            Some((u, p)) => format!("{scheme}://{u}:{p}@{}", self.addr),
            None => format!("{scheme}://{}", self.addr),
        }
    }

    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl Drop for TestProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

fn idle(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// Copies both ways between the client (`client`, whose socket is
/// `raw`) and `server` until both close.
fn pump<C: Read + Write>(raw: &TcpStream, client: &mut C, server: TcpStream) {
    let _ = raw.set_read_timeout(Some(Duration::from_millis(5)));
    let _ = server.set_read_timeout(Some(Duration::from_millis(5)));
    let mut server = server;
    let mut buf = vec![0u8; 64 << 10];
    let (mut client_open, mut server_open) = (true, true);
    let mut quiet = 0u32;
    while client_open || server_open {
        let mut moved = false;
        if client_open {
            match client.read(&mut buf) {
                Ok(0) => {
                    client_open = false;
                    let _ = server.shutdown(Shutdown::Write);
                }
                Ok(n) => {
                    moved = true;
                    if server.write_all(&buf[..n]).is_err() {
                        return;
                    }
                }
                Err(e) if idle(&e) => {}
                Err(_) => client_open = false,
            }
        }
        if server_open {
            match server.read(&mut buf) {
                Ok(0) => {
                    server_open = false;
                    let _ = client.flush();
                    let _ = raw.shutdown(Shutdown::Write);
                }
                Ok(n) => {
                    moved = true;
                    if client
                        .write_all(&buf[..n])
                        .and_then(|_| client.flush())
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) if idle(&e) => {}
                Err(_) => server_open = false,
            }
        }
        quiet = if moved { 0 } else { quiet + 1 };
        // Ten seconds without a byte: the test is over.
        if quiet > 2000 {
            return;
        }
    }
}

fn authorized(request: &TestRequest, credentials: &Option<(String, String)>) -> bool {
    use base64::Engine;
    let Some((user, password)) = credentials else {
        return true;
    };
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    );
    request.header("proxy-authorization") == Some(expected.as_str())
}

fn http_proxy<C: Read + Write>(
    raw: TcpStream,
    mut client: C,
    seen: &Mutex<Vec<String>>,
    credentials: &Option<(String, String)>,
) -> io::Result<()> {
    let Some((request, rest)) = super::read_request(&mut client) else {
        return Ok(());
    };
    if !authorized(&request, credentials) {
        client.write_all(
            b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"test\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
        return client.flush();
    }
    if request.method == "CONNECT" {
        seen.lock()
            .unwrap()
            .push(format!("CONNECT {}", request.target));
        let mut server = TcpStream::connect(request.target.as_str())?;
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        client.flush()?;
        server.write_all(&rest)?;
        pump(&raw, &mut client, server);
        return Ok(());
    }
    // The absolute form: to the server in the origin form.
    seen.lock()
        .unwrap()
        .push(format!("{} {}", request.method, request.target));
    let url = url::Url::parse(&request.target).map_err(io::Error::other)?;
    let address = format!(
        "{}:{}",
        url.host_str().unwrap_or_default(),
        url.port_or_known_default().unwrap_or(80)
    );
    let mut server = TcpStream::connect(address)?;
    let mut target = url.path().to_string();
    if let Some(q) = url.query() {
        target.push('?');
        target.push_str(q);
    }
    let mut head = format!("{} {target} HTTP/1.1\r\n", request.method);
    for (name, value) in &request.headers {
        if !name.eq_ignore_ascii_case("proxy-authorization") {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str("\r\n");
    server.write_all(head.as_bytes())?;
    server.write_all(&request.body)?;
    let mut answer = Vec::new();
    server.read_to_end(&mut answer)?;
    client.write_all(&answer)?;
    client.flush()
}

fn read_text(tcp: &mut TcpStream) -> io::Result<String> {
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        tcp.read_exact(&mut byte)?;
        if byte[0] == 0 {
            return Ok(String::from_utf8_lossy(&out).into_owned());
        }
        out.push(byte[0]);
    }
}

fn socks4(
    mut tcp: TcpStream,
    seen: &Mutex<Vec<String>>,
    credentials: &Option<(String, String)>,
) -> io::Result<()> {
    let mut head = [0u8; 8];
    tcp.read_exact(&mut head)?;
    let port = u16::from_be_bytes([head[2], head[3]]);
    let user = read_text(&mut tcp)?;
    let host = if head[4..7] == [0, 0, 0] && head[7] != 0 {
        read_text(&mut tcp)?
    } else {
        std::net::Ipv4Addr::new(head[4], head[5], head[6], head[7]).to_string()
    };
    seen.lock()
        .unwrap()
        .push(format!("SOCKS4 {host}:{port} user={user}"));
    if credentials.as_ref().is_some_and(|(u, _)| *u != user) {
        tcp.write_all(&[0, 0x5D, 0, 0, 0, 0, 0, 0])?;
        return Ok(());
    }
    let Ok(server) = TcpStream::connect((host.as_str(), port)) else {
        tcp.write_all(&[0, 0x5B, 0, 0, 0, 0, 0, 0])?;
        return Ok(());
    };
    tcp.write_all(&[0, 0x5A, 0, 0, 0, 0, 0, 0])?;
    let raw = tcp.try_clone()?;
    pump(&raw, &mut tcp, server);
    Ok(())
}

fn socks5(
    mut tcp: TcpStream,
    seen: &Mutex<Vec<String>>,
    credentials: &Option<(String, String)>,
) -> io::Result<()> {
    let mut hello = [0u8; 2];
    tcp.read_exact(&mut hello)?;
    let mut methods = vec![0u8; hello[1] as usize];
    tcp.read_exact(&mut methods)?;
    match credentials {
        Some((user, password)) => {
            if !methods.contains(&2) {
                tcp.write_all(&[5, 0xFF])?;
                return Ok(());
            }
            tcp.write_all(&[5, 2])?;
            let mut v = [0u8; 2];
            tcp.read_exact(&mut v)?;
            let mut u = vec![0u8; v[1] as usize];
            tcp.read_exact(&mut u)?;
            let mut l = [0u8; 1];
            tcp.read_exact(&mut l)?;
            let mut p = vec![0u8; l[0] as usize];
            tcp.read_exact(&mut p)?;
            let ok = u == user.as_bytes() && p == password.as_bytes();
            tcp.write_all(&[1, if ok { 0 } else { 1 }])?;
            if !ok {
                return Ok(());
            }
        }
        None => tcp.write_all(&[5, 0])?,
    }
    let mut request = [0u8; 4];
    tcp.read_exact(&mut request)?;
    let host = match request[3] {
        1 => {
            let mut a = [0u8; 4];
            tcp.read_exact(&mut a)?;
            std::net::Ipv4Addr::from(a).to_string()
        }
        4 => {
            let mut a = [0u8; 16];
            tcp.read_exact(&mut a)?;
            std::net::Ipv6Addr::from(a).to_string()
        }
        _ => {
            let mut l = [0u8; 1];
            tcp.read_exact(&mut l)?;
            let mut name = vec![0u8; l[0] as usize];
            tcp.read_exact(&mut name)?;
            String::from_utf8_lossy(&name).into_owned()
        }
    };
    let mut port = [0u8; 2];
    tcp.read_exact(&mut port)?;
    let port = u16::from_be_bytes(port);
    seen.lock().unwrap().push(format!("SOCKS5 {host}:{port}"));
    let Ok(server) = TcpStream::connect((host.as_str(), port)) else {
        tcp.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0])?;
        return Ok(());
    };
    tcp.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])?;
    let raw = tcp.try_clone()?;
    pump(&raw, &mut tcp, server);
    Ok(())
}
