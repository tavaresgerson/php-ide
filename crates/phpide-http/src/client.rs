//! The HTTP transport (19.4): blocking, one thread per request (D9).
//! HTTP/1.1, HTTP/2 (ALPN `h2` over TLS; `h2c` by prior knowledge or by
//! `Upgrade` in clear text) and HTTP/3 (QUIC, when asked or advertised by
//! `Alt-Svc`) — L-22; rustls with the `ring` provider, the system's roots
//! and CA certificates of the IDE's or the collection's, client
//! certificates by domain (L-23); the environment's, the IDE's or the
//! collection's proxy: HTTP, HTTPS and SOCKS4/5 (L-24); cookies;
//! redirects; gzip/deflate; bodies of any size (beyond memory they go to a
//! temporary file, L-26); and the time of each stage (DNS, connection,
//! TLS, wait for the first byte, download).
//!
//! One connection per request (`Connection: close`): the IDE sends one
//! request at a time, and a fresh connection measures every stage. NTLM is
//! the exception (L-25): its handshake keeps the connection alive between
//! its messages, over HTTP/1.1 ([`crate::ntlm`]).

use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::{ClientConnection, StreamOwned};
use url::Url;

use crate::body::{Sink, Stored};
use crate::cookies::CookieJar;
use crate::wire::{arm, io_error, send_all, Input, Io, Prefixed, Tls};

pub use crate::body::TempBody;
pub use crate::h3::clear_alt_svc;
pub use crate::proxy::Proxy;
pub use crate::tls::{ClientCert, ClientCertKind, TlsOptions};

/// What goes on the wire: an absolute URL and the final headers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WireRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl WireRequest {
    pub fn new(method: &str, url: &str) -> WireRequest {
        WireRequest {
            method: method.to_uppercase(),
            url: url.to_string(),
            ..WireRequest::default()
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    /// Sets a header, replacing one of the same name.
    pub fn set_header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.into()));
    }
}

/// The first header called `name` (any case).
pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// The HTTP version a request is sent with (Bruno's `http.version` of the
/// collection, `auto`/`http1`/`http2`, and the IDE's own two).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HttpVersion {
    /// HTTPS: HTTP/2 or HTTP/1.1 by ALPN, HTTP/3 once the server offered
    /// it (`Alt-Svc`); clear text: HTTP/1.1.
    #[default]
    Auto,
    Http1,
    /// HTTPS: HTTP/2 only; clear text: `h2c` by prior knowledge.
    Http2,
    /// HTTPS as Auto; clear text: HTTP/1.1 asking to upgrade to `h2c`.
    Http2Upgrade,
    /// QUIC only (HTTPS).
    Http3,
}

impl HttpVersion {
    pub const ALL: [HttpVersion; 5] = [
        HttpVersion::Auto,
        HttpVersion::Http1,
        HttpVersion::Http2,
        HttpVersion::Http2Upgrade,
        HttpVersion::Http3,
    ];

    /// As written in the files (`bruno.json`'s `http.version`, the
    /// request's `httpVersion` setting).
    pub fn as_str(self) -> &'static str {
        match self {
            HttpVersion::Auto => "auto",
            HttpVersion::Http1 => "http1",
            HttpVersion::Http2 => "http2",
            HttpVersion::Http2Upgrade => "http2-upgrade",
            HttpVersion::Http3 => "http3",
        }
    }

    pub fn parse(text: &str) -> Option<HttpVersion> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "auto" => HttpVersion::Auto,
            "http1" | "http1.1" | "1.1" | "1" => HttpVersion::Http1,
            "http2" | "2" | "h2" | "h2c" => HttpVersion::Http2,
            "http2-upgrade" | "h2c-upgrade" => HttpVersion::Http2Upgrade,
            "http3" | "3" | "h3" => HttpVersion::Http3,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            HttpVersion::Auto => "Auto (HTTP/2 or HTTP/1.1; HTTP/3 when offered)",
            HttpVersion::Http1 => "HTTP/1.1",
            HttpVersion::Http2 => "HTTP/2 (h2c prior knowledge for http://)",
            HttpVersion::Http2Upgrade => "HTTP/2 (h2c Upgrade for http://)",
            HttpVersion::Http3 => "HTTP/3 (QUIC)",
        }
    }
}

/// How a request is sent.
#[derive(Debug, Clone)]
pub struct Options {
    /// For the whole exchange (redirects included); `None` waits forever.
    pub timeout: Option<Duration>,
    pub follow_redirects: bool,
    pub max_redirects: u32,
    /// Check the server's certificate (on by default).
    pub verify_tls: bool,
    /// CA certificates and client certificates.
    pub tls: TlsOptions,
    pub proxy: Proxy,
    pub http_version: HttpVersion,
    /// Sent when the request has no `User-Agent`.
    pub user_agent: String,
    /// The largest body read (bigger ones fail) — on the wire and once
    /// gzip/deflate is undone; `None`: any size.
    pub max_body: Option<u64>,
    /// A gzip/deflate body may decode to at most this many times its size
    /// on the wire (but always to 256 MiB): past it, it is taken for a
    /// compression bomb (`None`: no ratio).
    pub max_expansion: Option<u64>,
    /// Bodies larger than this go to a temporary file
    /// ([`Response::body_file`]); `None` keeps them in memory.
    pub spill_after: Option<usize>,
    /// NTLM credentials: the server's `401` with an NTLM challenge is
    /// answered on the same connection (HTTP/1.1 whatever
    /// [`Options::http_version`] says; redirects to another host go
    /// without them).
    pub ntlm: Option<crate::ntlm::Credentials>,
    /// NTLMv1 when a server or proxy refuses NTLMv2 (weak: off by default;
    /// the IDE's preference).
    pub allow_ntlm_v1: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            timeout: None,
            follow_redirects: true,
            max_redirects: 5,
            verify_tls: true,
            tls: TlsOptions::default(),
            proxy: Proxy::default(),
            http_version: HttpVersion::Auto,
            user_agent: "phpide-http".into(),
            max_body: Some(512 << 20),
            // Real bodies compress 3–20 times, repetitive JSON or logs up
            // to some 100; bombs go past 1000.
            max_expansion: Some(100),
            spill_after: None,
            ntlm: None,
            allow_ntlm_v1: false,
        }
    }
}

/// Time spent in each stage of one exchange.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Timings {
    pub dns: Duration,
    pub connect: Duration,
    pub tls: Duration,
    /// From the request sent to the first byte of the response.
    pub wait: Duration,
    pub download: Duration,
    pub total: Duration,
}

/// A redirect followed on the way.
#[derive(Debug, Clone, PartialEq)]
pub struct Hop {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub location: String,
    pub timings: Timings,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    /// `HTTP/1.1`, `HTTP/2`, `HTTP/3`.
    pub version: String,
    pub headers: Vec<(String, String)>,
    /// Decoded (gzip/deflate undone). All of it, or — when the body went to
    /// [`Response::body_file`] — its first bytes.
    pub body: Vec<u8>,
    /// The whole body, when it was larger than [`Options::spill_after`].
    pub body_file: Option<Arc<TempBody>>,
    /// Bytes of the body as they came over the wire.
    pub wire_size: usize,
    /// Bytes of the status line and headers.
    pub headers_size: usize,
    /// The URL that answered (after redirects).
    pub url: String,
    /// The last exchange.
    pub timings: Timings,
    /// Every exchange, redirects included.
    pub total: Duration,
    pub hops: Vec<Hop>,
    /// The method and headers really sent in the last exchange (Host,
    /// cookies and defaults included; HTTP/2's and HTTP/3's pseudo-headers
    /// first).
    pub sent_method: String,
    pub sent_headers: Vec<(String, String)>,
    pub remote: Option<SocketAddr>,
    /// `TLSv1_3`…, for HTTPS.
    pub tls: Option<String>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    /// Every `Set-Cookie` of the last exchange.
    pub fn set_cookies(&self) -> impl Iterator<Item = &str> {
        self.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.as_str())
    }

    /// The cookies the last exchange sets, read from its `Set-Cookie`s.
    pub fn cookies(&self) -> Vec<crate::cookies::Cookie> {
        let Ok(url) = Url::parse(&self.url) else {
            return Vec::new();
        };
        self.set_cookies()
            .filter_map(|h| crate::cookies::parse_set_cookie(&url, h))
            .collect()
    }

    pub fn content_type(&self) -> &str {
        self.header("content-type").unwrap_or("")
    }

    /// The size of the whole (decoded) body.
    pub fn body_size(&self) -> u64 {
        match &self.body_file {
            Some(file) => file.len(),
            None => self.body.len() as u64,
        }
    }

    /// The whole body is in [`Response::body`].
    pub fn body_complete(&self) -> bool {
        self.body_file.is_none()
    }

    /// Writes the whole body to `path`.
    pub fn save_body(&self, path: &std::path::Path) -> io::Result<()> {
        match &self.body_file {
            Some(file) => file.copy_to(path).map(|_| ()),
            None => phpide_core::fsutil::write_atomic(path, &self.body),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Cancelled,
    /// Which stage was running.
    Timeout(&'static str),
    InvalidUrl(String),
    Dns(String),
    Connect(String),
    Tls(String),
    Proxy(String),
    Protocol(String),
    Io(String),
    TooManyRedirects(u32),
    TooLarge(usize),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Cancelled => write!(f, "Cancelled"),
            Error::Timeout(stage) => write!(f, "Timed out ({stage})"),
            Error::InvalidUrl(e) => write!(f, "Invalid URL: {e}"),
            Error::Dns(e) => write!(f, "Could not resolve the host: {e}"),
            Error::Connect(e) => write!(f, "Could not connect: {e}"),
            Error::Tls(e) => write!(f, "TLS: {e}"),
            Error::Proxy(e) => write!(f, "Proxy: {e}"),
            Error::Protocol(e) => write!(f, "Invalid response: {e}"),
            Error::Io(e) => write!(f, "Connection error: {e}"),
            Error::TooManyRedirects(n) => write!(f, "More than {n} redirects"),
            Error::TooLarge(n) if *n >= 1 << 20 => {
                write!(f, "The response is larger than {} MiB", n >> 20)
            }
            Error::TooLarge(n) => {
                write!(f, "The response is larger than {} KiB", n.div_ceil(1024))
            }
        }
    }
}

impl std::error::Error for Error {}

/// Cancels a request from another thread: the socket is shut down, so a
/// blocked read returns at once (HTTP/3 watches the flag).
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
}

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        if let Some(socket) = self
            .socket
            .lock()
            .ok()
            .and_then(|s| s.as_ref()?.try_clone().ok())
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    fn watch(&self, socket: &TcpStream) {
        if let Ok(mut slot) = self.socket.lock() {
            *slot = socket.try_clone().ok();
        }
        if self.is_cancelled() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

/// Sends `request`, following redirects; cookies come from and go to
/// `jar`.
pub fn send(
    request: &WireRequest,
    options: &Options,
    jar: Option<&Mutex<CookieJar>>,
    cancel: &CancelToken,
) -> Result<Response, Error> {
    let started = Instant::now();
    let deadline = options.timeout.map(|t| started + t);
    let mut current = request.clone();
    let mut hops = Vec::new();
    // Still on the origin the credentials are for.
    let mut trusted = true;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let url = Url::parse(&current.url).map_err(|e| Error::InvalidUrl(e.to_string()))?;
        // NTLM stays with the origin it was meant for, as Authorization does.
        let ntlm = options.ntlm.as_ref().filter(|_| trusted);
        let mut response = exchange(&current, &url, options, ntlm, jar, cancel, deadline)?;
        if let Some(jar) = jar {
            if let Ok(mut jar) = jar.lock() {
                for cookie in response.set_cookies() {
                    jar.store(&url, cookie);
                }
            }
        }
        let location = response.header("location").map(str::to_string);
        let redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
        match location.filter(|_| redirect && options.follow_redirects) {
            Some(location) => {
                if hops.len() as u32 >= options.max_redirects {
                    return Err(Error::TooManyRedirects(options.max_redirects));
                }
                let next = url
                    .join(&location)
                    .map_err(|e| Error::Protocol(format!("Location {location}: {e}")))?;
                hops.push(Hop {
                    method: current.method.clone(),
                    url: current.url.clone(),
                    status: response.status,
                    location: next.to_string(),
                    timings: response.timings,
                });
                // 303, and 301/302 after anything but GET/HEAD, become a
                // GET without a body (as browsers and Bruno's axios do).
                let to_get = response.status == 303
                    || (matches!(response.status, 301 | 302)
                        && !matches!(current.method.as_str(), "GET" | "HEAD"));
                if to_get {
                    if current.method != "HEAD" {
                        current.method = "GET".into();
                    }
                    current.body.clear();
                    current.headers.retain(|(n, _)| {
                        !n.eq_ignore_ascii_case("content-type")
                            && !n.eq_ignore_ascii_case("content-length")
                    });
                }
                // Credentials stay with the origin they were meant for
                // (as curl and follow-redirects): another host or port, or
                // HTTPS to HTTP, drops them.
                if !keeps_credentials(&url, &next) {
                    trusted = false;
                    current.headers.retain(|(n, _)| {
                        !CREDENTIAL_HEADERS.iter().any(|c| n.eq_ignore_ascii_case(c))
                    });
                }
                current.url = next.to_string();
            }
            None => {
                response.total = started.elapsed();
                response.hops = hops;
                return Ok(response);
            }
        }
    }
}

/// Headers that carry credentials, dropped when a redirect leaves the
/// origin: the auths the IDE sets (Basic, Bearer, Digest, NTLM, OAuth,
/// AWS, EdgeGrid in `Authorization`; AWS's session token; WSSE), a proxy's,
/// cookies, and the usual API key headers.
pub const CREDENTIAL_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "x-amz-security-token",
    "x-wsse",
    "x-api-key",
    "api-key",
    "x-auth-token",
];

/// Whether a redirect from `from` to `to` keeps the credentials: the same
/// host, and the same scheme and port — or HTTP upgraded to HTTPS on their
/// default (or the same) port. Never from HTTPS down to HTTP.
pub fn keeps_credentials(from: &Url, to: &Url) -> bool {
    let host = |u: &Url| u.host_str().map(str::to_ascii_lowercase);
    if host(from) != host(to) {
        return false;
    }
    let (fp, tp) = (from.port_or_known_default(), to.port_or_known_default());
    match (from.scheme(), to.scheme()) {
        (a, b) if a == b => fp == tp,
        ("http", "https") => fp == tp || (from.port().is_none() && to.port().is_none()),
        _ => false,
    }
}

/// Resolves in a helper thread, so Cancel and the deadline stay in force.
pub(crate) fn resolve(
    host: &str,
    port: u16,
    deadline: Option<Instant>,
    cancel: &CancelToken,
) -> Result<Vec<SocketAddr>, Error> {
    let (tx, rx) = mpsc::channel();
    let target = (host.to_string(), port);
    std::thread::Builder::new()
        .name("http-dns".into())
        .spawn(move || {
            let _ = tx.send(target.to_socket_addrs().map(|a| a.collect::<Vec<_>>()));
        })
        .map_err(|e| Error::Dns(e.to_string()))?;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(Error::Timeout("DNS"));
        }
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(Ok(addrs)) if !addrs.is_empty() => return Ok(addrs),
            Ok(Ok(_)) => return Err(Error::Dns(format!("{host}: no address"))),
            Ok(Err(e)) => return Err(Error::Dns(format!("{host}: {e}"))),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::Dns(format!("{host}: lookup failed")))
            }
        }
    }
}

fn connect(
    addrs: &[SocketAddr],
    deadline: Option<Instant>,
    cancel: &CancelToken,
) -> Result<TcpStream, Error> {
    let mut last = None;
    for addr in addrs {
        let limit = deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(30))
            .min(Duration::from_secs(30));
        if limit.is_zero() {
            return Err(Error::Timeout("connection"));
        }
        match TcpStream::connect_timeout(addr, limit) {
            Ok(tcp) => {
                let _ = tcp.set_nodelay(true);
                cancel.watch(&tcp);
                return Ok(tcp);
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                last = Some(Error::Timeout("connection"))
            }
            Err(e) => last = Some(Error::Connect(format!("{addr}: {e}"))),
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
    }
    Err(last.unwrap_or_else(|| Error::Connect("no address".into())))
}

fn host_header(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    }
}

/// What a TLS failure means, with what to do about it.
fn tls_failure(e: io::Error, cancel: &CancelToken, verify: bool) -> Error {
    if e.kind() != io::ErrorKind::InvalidData {
        return io_error(e, cancel, "TLS");
    }
    Error::Tls(crate::tls::explain(&e.to_string(), verify))
}

/// TLS on `io` to `host`: the stream, its version, the ALPN chosen and the
/// server's certificate (DER; NTLM binds to it).
type Handshake = (
    Tls<Box<dyn Io>>,
    Option<String>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
);

fn handshake(
    io: Box<dyn Io>,
    host: &str,
    config: Arc<rustls::ClientConfig>,
    cancel: &CancelToken,
    verify: bool,
) -> Result<Handshake, Error> {
    let name = crate::tls::server_name(host)?;
    let client = ClientConnection::new(config, name).map_err(|e| Error::Tls(e.to_string()))?;
    let mut stream = StreamOwned::new(client, io);
    while stream.conn.is_handshaking() {
        stream
            .conn
            .complete_io(&mut stream.sock)
            .map_err(|e| tls_failure(e, cancel, verify))?;
    }
    let version = stream
        .conn
        .protocol_version()
        .map(|v| format!("{v:?}").replace('_', "."));
    let alpn = stream.conn.alpn_protocol().map(<[u8]>::to_vec);
    let certificate = stream
        .conn
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| c.as_ref().to_vec());
    Ok((Tls(stream), version, alpn, certificate))
}

/// A connection to the server, maybe through a proxy, TLS done.
struct Connection {
    io: Box<dyn Io>,
    tcp: TcpStream,
    remote: Option<SocketAddr>,
    tls: Option<String>,
    alpn: Option<Vec<u8>>,
    /// Plain HTTP through an HTTP proxy: the request names the whole URL,
    /// with the proxy's credentials.
    absolute: Option<Url>,
    /// The server's TLS certificate (DER).
    certificate: Option<Vec<u8>>,
    /// An HTTPS proxy's channel binding (NTLM with the proxy binds to it).
    proxy_channel: Option<[u8; 16]>,
}

#[allow(clippy::too_many_arguments)]
fn open(
    url: &Url,
    host: &str,
    port: u16,
    https: bool,
    proxy: Option<&Url>,
    tunnel: bool,
    alpn: &[&[u8]],
    options: &Options,
    cancel: &CancelToken,
    deadline: Option<Instant>,
    timings: &mut Timings,
) -> Result<Connection, Error> {
    let kind = proxy.map(crate::proxy::kind).transpose()?;
    let (connect_host, connect_port) = match proxy {
        Some(p) => crate::proxy::address(p)?,
        None => (host.to_string(), port),
    };
    let t = Instant::now();
    let addrs = resolve(&connect_host, connect_port, deadline, cancel)?;
    timings.dns = t.elapsed();
    let t = Instant::now();
    let tcp = connect(&addrs, deadline, cancel)?;
    let remote = tcp.peer_addr().ok();
    let mut io: Box<dyn Io> = Box::new(tcp.try_clone().map_err(|e| Error::Io(e.to_string()))?);
    let mut absolute = None;
    let mut proxy_channel = None;
    if let (Some(p), Some(kind)) = (proxy, kind) {
        arm(&tcp, deadline, "proxy")?;
        match kind {
            crate::proxy::Kind::Http | crate::proxy::Kind::Https => {
                if kind == crate::proxy::Kind::Https {
                    let config = crate::tls::client_config(
                        options.verify_tls,
                        &options.tls,
                        None,
                        &[b"http/1.1"],
                    )?;
                    let (stream, _, _, proxy_cert) =
                        handshake(io, &connect_host, config, cancel, options.verify_tls).map_err(
                            |e| match e {
                                Error::Tls(e) => Error::Proxy(format!("TLS with the proxy: {e}")),
                                other => other,
                            },
                        )?;
                    io = Box::new(stream);
                    proxy_channel = proxy_cert.as_deref().map(crate::ntlm::tls_server_end_point);
                }
                if https || tunnel {
                    let rest = crate::proxy::connect_tunnel(
                        &mut *io,
                        p,
                        host,
                        port,
                        &options.user_agent,
                        options.allow_ntlm_v1,
                        proxy_channel,
                        cancel,
                    )?;
                    if !rest.is_empty() {
                        io = Box::new(Prefixed::new(rest, io));
                    }
                } else {
                    absolute = Some(p.clone());
                }
            }
            socks => crate::proxy::socks(&mut *io, socks, p, host, port, deadline, cancel)?,
        }
    }
    timings.connect = t.elapsed();
    let (mut tls, mut chosen, mut certificate) = (None, None, None);
    if https {
        let t = Instant::now();
        arm(&tcp, deadline, "TLS")?;
        let config =
            crate::tls::client_config(options.verify_tls, &options.tls, Some(url.as_str()), alpn)?;
        let (stream, version, negotiated, cert) =
            handshake(io, host, config, cancel, options.verify_tls)?;
        io = Box::new(stream);
        tls = version;
        chosen = negotiated;
        certificate = cert;
        timings.tls = t.elapsed();
    }
    Ok(Connection {
        io,
        tcp,
        remote,
        tls,
        alpn: chosen,
        absolute,
        certificate,
        proxy_channel,
    })
}

/// The headers every version sends: `Host`, the request's own, the
/// defaults (`User-Agent`, `Accept`, `Accept-Encoding`) and the cookies.
fn common_headers(
    request: &WireRequest,
    url: &Url,
    options: &Options,
    jar: Option<&Mutex<CookieJar>>,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = Vec::new();
    headers.push(("Host".into(), host_header(url)));
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "content-length" | "connection" | "transfer-encoding"
        ) {
            continue;
        }
        headers.push((name.clone(), value.clone()));
    }
    if header(&headers, "user-agent").is_none() {
        headers.push(("User-Agent".into(), options.user_agent.clone()));
    }
    if header(&headers, "accept").is_none() {
        headers.push(("Accept".into(), "*/*".into()));
    }
    if header(&headers, "accept-encoding").is_none() {
        headers.push(("Accept-Encoding".into(), "gzip, deflate".into()));
    }
    if let Some(jar) = jar {
        if let Some(cookies) = jar.lock().ok().and_then(|j| j.header_for(url)) {
            match headers
                .iter_mut()
                .find(|(n, _)| n.eq_ignore_ascii_case("cookie"))
            {
                Some((_, value)) => *value = format!("{value}; {cookies}"),
                None => headers.push(("Cookie".into(), cookies)),
            }
        }
    }
    headers
}

/// A request's headers for HTTP/2 and HTTP/3: lower-case names, without
/// the connection's own; `Host` becomes `:authority`.
fn multiplexed_headers(
    headers: &[(String, String)],
    with_length: Option<usize>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = headers
        .iter()
        .map(|(n, v)| (n.to_ascii_lowercase(), v.clone()))
        .filter(|(n, v)| crate::h2::allowed(n, v))
        .collect();
    if let Some(length) = with_length {
        out.push(("content-length".into(), length.to_string()));
    }
    out
}

fn wants_length(request: &WireRequest) -> bool {
    !request.body.is_empty() || matches!(request.method.as_str(), "POST" | "PUT" | "PATCH")
}

/// The reason phrase HTTP/2 and HTTP/3 leave out.
fn canonical_reason(status: u16) -> String {
    http::StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("")
        .to_string()
}

/// One request and its response, without following redirects.
fn exchange(
    request: &WireRequest,
    url: &Url,
    options: &Options,
    ntlm: Option<&crate::ntlm::Credentials>,
    jar: Option<&Mutex<CookieJar>>,
    cancel: &CancelToken,
    deadline: Option<Instant>,
) -> Result<Response, Error> {
    let started = Instant::now();
    let https = match url.scheme() {
        "https" => true,
        "http" => false,
        other => return Err(Error::InvalidUrl(format!("unsupported scheme {other}"))),
    };
    let host = url
        .host_str()
        .ok_or_else(|| Error::InvalidUrl("no host".into()))?
        .trim_matches(['[', ']'])
        .to_string();
    let port = url
        .port_or_known_default()
        .unwrap_or(if https { 443 } else { 80 });
    // The proxies to try in order (a PAC file may give several).
    let routes = options.proxy.route(url)?;
    let proxy = routes.first().cloned().flatten();
    // NTLM authenticates a connection: HTTP/1.1 only (see crate::ntlm).
    let version = if ntlm.is_some() {
        HttpVersion::Http1
    } else {
        options.http_version
    };
    let headers = common_headers(request, url, options, jar);
    let head_only = request.method == "HEAD";

    // HTTP/3 when asked for, or (Auto) when the server offered it.
    let h3_port = match version {
        HttpVersion::Http3 => {
            if !https {
                return Err(Error::InvalidUrl("HTTP/3 needs an https:// address".into()));
            }
            if let Some(p) = &proxy {
                return Err(Error::Proxy(format!(
                    "HTTP/3 (QUIC, over UDP) cannot go through the proxy {}: choose another \
                     HTTP version, or bypass the proxy for {host}",
                    p.host_str().unwrap_or_default()
                )));
            }
            Some(port)
        }
        HttpVersion::Auto if https && proxy.is_none() => crate::h3::alt_svc_port(&host, port),
        _ => None,
    };
    if let Some(h3_port) = h3_port {
        let explicit = version == HttpVersion::Http3;
        match exchange_h3(
            request, url, &host, h3_port, &headers, options, head_only, cancel, deadline, explicit,
        ) {
            Ok(mut response) => {
                response.timings.total = started.elapsed();
                return Ok(response);
            }
            Err(crate::h3::Failure::Early(e)) if !explicit && !matches!(e, Error::Cancelled) => {
                // QUIC does not get through (UDP blocked…): TCP, and no
                // more HTTP/3 for this origin until it says so again.
                crate::h3::forget_alt_svc(&host, port);
            }
            Err(failure) => return Err(failure.error()),
        }
    }

    // TCP: HTTP/1.1 or HTTP/2.
    let alpn: &[&[u8]] = match version {
        HttpVersion::Http1 => &[b"http/1.1"],
        HttpVersion::Http2 => &[b"h2"],
        _ => &[b"h2", b"http/1.1"],
    };
    let prior_knowledge = !https && version == HttpVersion::Http2;
    let mut timings = Timings::default();
    let mut conn = None;
    for (i, route) in routes.iter().enumerate() {
        let proxy_ntlm_before = route.as_ref().is_some_and(crate::ntlm::proxy_wants_ntlm);
        let connect = |timings: &mut Timings| {
            open(
                url,
                &host,
                port,
                https,
                route.as_ref(),
                prior_knowledge,
                alpn,
                options,
                cancel,
                deadline,
                timings,
            )
        };
        timings = Timings::default();
        let attempt = match connect(&mut timings) {
            // The proxy asked for NTLM on the CONNECT (and may have closed
            // the connection), or no longer does: once more, the other way.
            Err(Error::Proxy(_))
                if proxy_ntlm_before
                    != route.as_ref().is_some_and(crate::ntlm::proxy_wants_ntlm) =>
            {
                timings = Timings::default();
                connect(&mut timings)
            }
            other => other,
        };
        match attempt {
            Ok(c) => {
                conn = Some((c, route.clone()));
                break;
            }
            // A proxy that does not answer: the next in the PAC's list.
            Err(
                Error::Connect(_) | Error::Dns(_) | Error::Proxy(_) | Error::Timeout("connection"),
            ) if i + 1 < routes.len() && !cancel.is_cancelled() => continue,
            Err(e) => return Err(e),
        }
    }
    let (conn, proxy) = conn.ok_or_else(|| Error::Proxy("no proxy to try".into()))?;
    // A new connection through the proxy that answered (NTLM on a proxy).
    let connect = |timings: &mut Timings| {
        open(
            url,
            &host,
            port,
            https,
            proxy.as_ref(),
            prior_knowledge,
            alpn,
            options,
            cancel,
            deadline,
            timings,
        )
    };
    let use_h2 = if https {
        if version == HttpVersion::Http2 {
            // Asked for: HTTP/2 even without ALPN, but not against a
            // server that chose HTTP/1.1.
            if let Some(other) = conn.alpn.as_deref().filter(|a| *a != b"h2") {
                return Err(Error::Protocol(format!(
                    "the server does not speak HTTP/2 (it chose {}): choose another HTTP \
                     version",
                    String::from_utf8_lossy(other)
                )));
            }
            true
        } else {
            conn.alpn.as_deref() == Some(b"h2")
        }
    } else {
        prior_knowledge
    };
    let mut response = if use_h2 {
        exchange_h2(
            request,
            url,
            conn,
            &headers,
            options,
            head_only,
            cancel,
            deadline,
            &mut timings,
        )?
    } else {
        let upgrade = !https && version == HttpVersion::Http2Upgrade && conn.absolute.is_none();
        let absolute = conn.absolute.clone();
        let response = exchange_h1(
            request,
            url,
            conn,
            headers.clone(),
            options,
            ntlm,
            head_only,
            upgrade,
            cancel,
            deadline,
            &mut timings,
        )?;
        // The proxy wants NTLM for plain HTTP (or no longer does): a new
        // connection, the other way (a 407 after it is the proxy's last
        // word).
        let switch = absolute.as_ref().filter(|p| {
            response.status == 407 && !p.username().is_empty() && {
                let wants = crate::ntlm::proxy_wants_ntlm(p);
                let scheme = crate::ntlm::offered_scheme(&response.headers, "proxy-authenticate");
                let offered = scheme.is_some();
                if let (false, Some(scheme)) = (wants, scheme) {
                    crate::ntlm::remember_ntlm_proxy(p, scheme);
                }
                if wants && !offered {
                    crate::ntlm::forget_ntlm_proxy(p);
                }
                wants != offered
            }
        });
        if switch.is_some() {
            timings = Timings::default();
            let conn = connect(&mut timings)?;
            exchange_h1(
                request,
                url,
                conn,
                headers,
                options,
                ntlm,
                head_only,
                false,
                cancel,
                deadline,
                &mut timings,
            )?
        } else {
            response
        }
    };
    response.timings.total = started.elapsed();
    if https {
        if let Some(alt) = response.header("alt-svc") {
            crate::h3::remember_alt_svc(&host, port, alt);
        }
    }
    Ok(response)
}

/// What every version's response is made of.
struct Parts {
    status: u16,
    reason: String,
    version: String,
    headers: Vec<(String, String)>,
    head_size: usize,
    wire_size: u64,
    sent_headers: Vec<(String, String)>,
    remote: Option<SocketAddr>,
    tls: Option<String>,
}

fn response(
    parts: Parts,
    raw: Sink,
    url: &Url,
    request: &WireRequest,
    options: &Options,
    cancel: &CancelToken,
    timings: Timings,
) -> Result<Response, Error> {
    let raw = raw.finish()?;
    let encoding = header(&parts.headers, "content-encoding").unwrap_or("");
    let Stored { head, file, .. } = crate::body::decode(
        raw,
        encoding,
        options.spill_after,
        crate::body::DecodeLimit {
            max: options.max_body,
            expansion: options.max_expansion,
            floor: crate::body::EXPANSION_FLOOR,
        },
        cancel,
    )?;
    Ok(Response {
        status: parts.status,
        reason: parts.reason,
        version: parts.version,
        headers: parts.headers,
        body: head,
        body_file: file,
        wire_size: parts.wire_size as usize,
        headers_size: parts.head_size,
        url: url.to_string(),
        timings,
        total: Duration::ZERO,
        hops: Vec::new(),
        sent_method: request.method.clone(),
        sent_headers: parts.sent_headers,
        remote: parts.remote,
        tls: parts.tls,
    })
}

/// Whether the server keeps the connection open after this response.
pub(crate) fn persistent(version: &str, headers: &[(String, String)]) -> bool {
    let says = |name: &str, what: &str| {
        header(headers, name)
            .is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(what)))
    };
    if says("connection", "close") || says("proxy-connection", "close") {
        return false;
    }
    version != "HTTP/1.0" || says("connection", "keep-alive")
}

/// Reads and drops a body (a challenge's), leaving the connection at the
/// next response; `false` when the body runs until the connection closes.
pub(crate) fn skip_body<R: std::io::Read>(
    input: &mut Input<R>,
    status: u16,
    headers: &[(String, String)],
    head_only: bool,
    cancel: &CancelToken,
) -> Result<bool, Error> {
    let mut sink = Sink::new(None, Some(16 << 20));
    if head_only || status == 204 || status == 304 || (100..200).contains(&status) {
        return Ok(true);
    }
    if header(headers, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        input.chunked(&mut sink, cancel)?;
        return Ok(true);
    }
    match header(headers, "content-length").and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(length) => {
            input.exact(length, &mut sink, cancel)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

#[allow(clippy::too_many_arguments)]
fn exchange_h1(
    request: &WireRequest,
    url: &Url,
    conn: Connection,
    headers: Vec<(String, String)>,
    options: &Options,
    ntlm: Option<&crate::ntlm::Credentials>,
    head_only: bool,
    upgrade: bool,
    cancel: &CancelToken,
    deadline: Option<Instant>,
    timings: &mut Timings,
) -> Result<Response, Error> {
    let Connection {
        io,
        tcp,
        remote,
        tls,
        absolute,
        certificate,
        proxy_channel,
        ..
    } = conn;
    let target = if absolute.is_some() {
        let mut absolute = url.clone();
        absolute.set_fragment(None);
        absolute.to_string()
    } else {
        let mut target = url.path().to_string();
        if let Some(query) = url.query() {
            target.push('?');
            target.push_str(query);
        }
        target
    };
    let mut base = headers;
    // A proxy that takes plain HTTP: Basic, or NTLM once it asked for it.
    let mut proxy_ntlm = None;
    if let Some(p) = &absolute {
        if !p.username().is_empty() {
            match crate::ntlm::Credentials::from_url(p).zip(crate::ntlm::proxy_scheme(p)) {
                Some((credentials, scheme)) => {
                    proxy_ntlm = Some(crate::ntlm::Handshake::proxy(
                        credentials,
                        scheme,
                        crate::ntlm::Binding {
                            spn: p.host_str().map(|h| format!("HTTP/{h}")),
                            channel: proxy_channel,
                        },
                    ))
                }
                None => base.push((
                    "Proxy-Authorization".into(),
                    crate::proxy::basic(p.username(), p.password().unwrap_or("")),
                )),
            }
        }
    }
    // The server's: bound to its name and to the TLS connection.
    let mut server_ntlm = ntlm.map(|credentials| {
        let credentials = crate::ntlm::Credentials {
            allow_v1: credentials.allow_v1 || options.allow_ntlm_v1,
            ..credentials.clone()
        };
        crate::ntlm::Handshake::server(
            &credentials,
            crate::ntlm::Binding {
                spn: url.host_str().map(|h| format!("HTTP/{h}")),
                channel: certificate
                    .as_deref()
                    .map(crate::ntlm::tls_server_end_point),
            },
        )
    });
    let mut input = Input::new(io);
    let mut headers;
    let (mut status, mut reason, mut version, mut response_headers, mut head_size);
    let mut sent;
    loop {
        headers = base.clone();
        let proxy_ready = match &mut proxy_ntlm {
            Some(h) => {
                h.next(&mut headers);
                h.answered()
            }
            None => true,
        };
        if proxy_ready {
            if let Some(h) = &mut server_ntlm {
                h.next(&mut headers);
            }
        }
        // Another request follows when a NEGOTIATE went with this one (or
        // NTLMv1 may follow a refused NTLMv2).
        let more = [&proxy_ntlm, &server_ntlm]
            .iter()
            .any(|h| h.as_ref().is_some_and(crate::ntlm::Handshake::awaiting));
        if wants_length(request) {
            headers.push(("Content-Length".into(), request.body.len().to_string()));
        }
        if more {
            headers.push(("Connection".into(), "keep-alive".into()));
            if proxy_ntlm.is_some() {
                headers.push(("Proxy-Connection".into(), "keep-alive".into()));
            }
        } else if upgrade && server_ntlm.is_none() {
            use base64::Engine;
            headers.push(("Connection".into(), "Upgrade, HTTP2-Settings".into()));
            headers.push(("Upgrade".into(), "h2c".into()));
            headers.push((
                "HTTP2-Settings".into(),
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(crate::h2::settings_payload()),
            ));
        } else {
            headers.push(("Connection".into(), "close".into()));
        }
        let mut head = format!("{} {target} HTTP/1.1\r\n", request.method);
        for (name, value) in &headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        arm(&tcp, deadline, "sending")?;
        let mut out = Vec::with_capacity(head.len() + request.body.len());
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(&request.body);
        send_all(&mut *input.inner, &out, cancel, "sending")?;
        sent = Instant::now();
        input.first_byte = None;

        // The response.
        arm(&tcp, deadline, "waiting")?;
        loop {
            (status, reason, version, response_headers, head_size) = input.head(cancel)?;
            timings.wait = input.first_byte.unwrap_or_else(Instant::now) - sent;
            // 100 Continue and other informational answers come before it.
            if !(100..200).contains(&status) || status == 101 {
                break;
            }
        }
        if !more {
            break;
        }
        // A challenge: its body read, the answer on the same connection.
        let challenged = proxy_ntlm
            .as_mut()
            .is_some_and(|h| h.challenged(status, &response_headers))
            || server_ntlm
                .as_mut()
                .is_some_and(|h| h.challenged(status, &response_headers));
        if !challenged {
            break;
        }
        arm(&tcp, deadline, "download")?;
        let delimited = skip_body(&mut input, status, &response_headers, head_only, cancel)?;
        if !delimited || !persistent(&version, &response_headers) {
            return Err(Error::Protocol(
                "the server closed the connection in the middle of the NTLM handshake \
                 (NTLM needs the connection kept alive)"
                    .into(),
            ));
        }
    }
    let mut sink = Sink::new(options.spill_after, options.max_body);
    if upgrade
        && status == 101
        && header(&response_headers, "upgrade").is_some_and(|u| u.eq_ignore_ascii_case("h2c"))
    {
        // The server switched: the response comes on HTTP/2's stream 1.
        let (io, rest) = input.into_parts();
        let mut io = Prefixed::new(rest, io);
        let authority = host_header(url);
        let path = &target;
        let h2_headers = multiplexed_headers(&headers, None);
        let h2_request = crate::h2::Request {
            method: &request.method,
            scheme: "http",
            authority: &authority,
            path,
            headers: &h2_headers,
            body: &[],
        };
        let rearm = |stage: &'static str| arm(&tcp, deadline, stage);
        let mut ignored = None;
        let answer = crate::h2::exchange(
            &mut io,
            &h2_request,
            true,
            head_only,
            &mut sink,
            cancel,
            &rearm,
            &mut ignored,
        )?;
        let first = answer.first_byte.unwrap_or_else(Instant::now);
        timings.wait = first.saturating_duration_since(sent);
        timings.download = first.elapsed();
        return response(
            Parts {
                status: answer.status,
                reason: canonical_reason(answer.status),
                version: "HTTP/2".into(),
                headers: answer.headers,
                head_size: answer.head_size,
                wire_size: answer.wire_size,
                sent_headers: headers,
                remote,
                tls,
            },
            sink,
            url,
            request,
            options,
            cancel,
            *timings,
        );
    }
    let t = Instant::now();
    arm(&tcp, deadline, "download")?;
    let no_body = head_only || status == 204 || status == 304 || (100..200).contains(&status);
    let chunked = header(&response_headers, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    if no_body {
    } else if chunked {
        input.chunked(&mut sink, cancel)?;
    } else if let Some(length) =
        header(&response_headers, "content-length").and_then(|v| v.trim().parse::<u64>().ok())
    {
        if let Some(max) = options.max_body {
            if length > max {
                return Err(Error::TooLarge(max as usize));
            }
        }
        input.exact(length, &mut sink, cancel)?;
    } else {
        input.read_all(&mut sink, cancel)?;
    }
    timings.download = t.elapsed();
    let wire_size = sink.len();
    response_headers.retain(|(n, _)| !n.is_empty());
    response(
        Parts {
            status,
            reason: std::mem::take(&mut reason),
            version: std::mem::take(&mut version),
            headers: response_headers,
            head_size,
            wire_size,
            sent_headers: headers,
            remote,
            tls,
        },
        sink,
        url,
        request,
        options,
        cancel,
        *timings,
    )
}

#[allow(clippy::too_many_arguments)]
fn exchange_h2(
    request: &WireRequest,
    url: &Url,
    conn: Connection,
    headers: &[(String, String)],
    options: &Options,
    head_only: bool,
    cancel: &CancelToken,
    deadline: Option<Instant>,
    timings: &mut Timings,
) -> Result<Response, Error> {
    let Connection {
        mut io,
        tcp,
        remote,
        tls,
        ..
    } = conn;
    let authority = host_header(url);
    let mut path = url.path().to_string();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let h2_headers =
        multiplexed_headers(headers, wants_length(request).then_some(request.body.len()));
    let h2_request = crate::h2::Request {
        method: &request.method,
        scheme: url.scheme(),
        authority: &authority,
        path: &path,
        headers: &h2_headers,
        body: &request.body,
    };
    let mut sink = Sink::new(options.spill_after, options.max_body);
    let rearm = |stage: &'static str| arm(&tcp, deadline, stage);
    let mut sent = None;
    let answer = crate::h2::exchange(
        &mut *io,
        &h2_request,
        false,
        head_only,
        &mut sink,
        cancel,
        &rearm,
        &mut sent,
    )?;
    let sent = sent.unwrap_or_else(Instant::now);
    let first = answer.first_byte.unwrap_or(sent).max(sent);
    timings.wait = first - sent;
    timings.download = first.elapsed();
    response(
        Parts {
            status: answer.status,
            reason: canonical_reason(answer.status),
            version: "HTTP/2".into(),
            headers: answer.headers,
            head_size: answer.head_size,
            wire_size: answer.wire_size,
            sent_headers: h2_request.fields(),
            remote,
            tls,
        },
        sink,
        url,
        request,
        options,
        cancel,
        *timings,
    )
}

#[allow(clippy::too_many_arguments)]
fn exchange_h3(
    request: &WireRequest,
    url: &Url,
    host: &str,
    h3_port: u16,
    headers: &[(String, String)],
    options: &Options,
    head_only: bool,
    cancel: &CancelToken,
    deadline: Option<Instant>,
    explicit: bool,
) -> Result<Response, crate::h3::Failure> {
    use crate::h3::Failure;
    let mut timings = Timings::default();
    let t = Instant::now();
    let addrs = resolve(host, h3_port, deadline, cancel).map_err(Failure::Early)?;
    timings.dns = t.elapsed();
    let config = crate::tls::client_config(
        options.verify_tls,
        &options.tls,
        Some(url.as_str()),
        &[b"h3"],
    )
    .map_err(Failure::Early)?;
    let h3_headers =
        multiplexed_headers(headers, wants_length(request).then_some(request.body.len()));
    let h3_request = crate::h3::Request {
        method: &request.method,
        url,
        headers: &h3_headers,
        body: &request.body,
    };
    let mut sink = Sink::new(options.spill_after, options.max_body);
    let connect_limit = if explicit {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(3)
    };
    let answer = crate::h3::exchange(
        host,
        &addrs,
        config,
        &h3_request,
        head_only,
        &mut sink,
        cancel,
        deadline,
        connect_limit,
        &mut timings,
    )?;
    let sent = answer.sent.unwrap_or_else(Instant::now);
    let first = answer.first_byte.unwrap_or(sent).max(sent);
    timings.wait = first - sent;
    timings.download = first.elapsed();
    let authority = host_header(url);
    let mut path = url.path().to_string();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let mut sent_headers = vec![
        (":method".to_string(), request.method.clone()),
        (":scheme".to_string(), "https".to_string()),
        (":authority".to_string(), authority),
        (":path".to_string(), path),
    ];
    sent_headers.extend(h3_headers);
    response(
        Parts {
            status: answer.status,
            reason: canonical_reason(answer.status),
            version: "HTTP/3".into(),
            headers: answer.headers,
            head_size: answer.head_size,
            wire_size: answer.wire_size,
            sent_headers,
            remote: answer.remote,
            tls: Some("TLSv1.3".into()),
        },
        sink,
        url,
        request,
        options,
        cancel,
        timings,
    )
    .map_err(Failure::Late)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Reply, TestServer};
    use std::io::Write;

    fn get(server: &TestServer, path: &str) -> WireRequest {
        WireRequest::new("GET", &server.url(path))
    }

    #[test]
    fn a_get_and_a_post_with_the_stages_timed() {
        let server = TestServer::start(|req| {
            Reply::text(
                200,
                &format!(
                    "{} {} {}",
                    req.method,
                    req.target,
                    String::from_utf8_lossy(&req.body)
                ),
            )
            .header("X-Seen-Agent", req.header("user-agent").unwrap_or(""))
        });
        let response = send(
            &get(&server, "/a?b=1"),
            &Options::default(),
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"GET /a?b=1 ");
        assert_eq!(response.header("x-seen-agent"), Some("phpide-http"));
        assert!(response.timings.total >= response.timings.wait);
        assert!(response.remote.is_some());
        let mut post = WireRequest::new("post", &server.url("/p"));
        post.body = b"{\"a\":1}".to_vec();
        post.set_header("Content-Type", "application/json");
        let response = send(&post, &Options::default(), None, &CancelToken::new()).unwrap();
        assert_eq!(response.body, b"POST /p {\"a\":1}");
        assert_eq!(header(&response.sent_headers, "content-length"), Some("7"));
    }

    #[test]
    fn chunked_gzip_and_head() {
        let server = TestServer::start(|req| {
            match req.target.as_str() {
            "/chunked" => Reply::raw(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;x=y\r\n world\r\n0\r\nX-T: 1\r\n\r\n".to_vec(),
            ),
            "/gzip" => {
                let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                gz.write_all(b"{\"ok\":true}").unwrap();
                Reply::bytes(200, "application/json", gz.finish().unwrap()).header("Content-Encoding", "gzip")
            }
            "/eof" => Reply::raw(b"HTTP/1.0 200 OK\r\n\r\nuntil the end".to_vec()),
            _ => Reply::text(200, "body"),
        }
        });
        let options = Options::default();
        let cancel = CancelToken::new();
        assert_eq!(
            send(&get(&server, "/chunked"), &options, None, &cancel)
                .unwrap()
                .body,
            b"hello world"
        );
        let gz = send(&get(&server, "/gzip"), &options, None, &cancel).unwrap();
        assert_eq!(gz.body, b"{\"ok\":true}");
        assert!(gz.wire_size > 0 && gz.wire_size != gz.body.len());
        assert_eq!(
            send(&get(&server, "/eof"), &options, None, &cancel)
                .unwrap()
                .body,
            b"until the end"
        );
        let head = send(
            &WireRequest::new("HEAD", &server.url("/x")),
            &options,
            None,
            &cancel,
        )
        .unwrap();
        assert!(head.body.is_empty());
    }

    #[test]
    fn redirects_and_cookies() {
        let server = TestServer::start(|req| match req.target.as_str() {
            "/login" => Reply::text(303, "")
                .header("Location", "/home")
                .header("Set-Cookie", "sid=abc; Path=/; HttpOnly"),
            "/home" => Reply::text(
                200,
                &format!(
                    "{} cookie={}",
                    req.method,
                    req.header("cookie").unwrap_or("-")
                ),
            ),
            "/loop" => Reply::text(302, "").header("Location", "/loop"),
            "/keep" => Reply::text(307, "").header("Location", "/echo"),
            "/echo" => Reply::text(
                200,
                &format!("{} {}", req.method, String::from_utf8_lossy(&req.body)),
            ),
            _ => Reply::text(404, ""),
        });
        let jar = Mutex::new(CookieJar::default());
        let mut post = WireRequest::new("POST", &server.url("/login"));
        post.body = b"user=a".to_vec();
        let response = send(&post, &Options::default(), Some(&jar), &CancelToken::new()).unwrap();
        assert_eq!(response.body, b"GET cookie=sid=abc");
        assert_eq!(response.hops.len(), 1);
        assert_eq!(response.hops[0].status, 303);
        assert!(response.url.ends_with("/home"));
        let mut keep = WireRequest::new("PUT", &server.url("/keep"));
        keep.body = b"x".to_vec();
        assert_eq!(
            send(&keep, &Options::default(), None, &CancelToken::new())
                .unwrap()
                .body,
            b"PUT x"
        );
        assert_eq!(
            send(
                &get(&server, "/loop"),
                &Options::default(),
                None,
                &CancelToken::new()
            ),
            Err(Error::TooManyRedirects(5))
        );
        let no_follow = Options {
            follow_redirects: false,
            ..Options::default()
        };
        assert_eq!(
            send(
                &get(&server, "/loop"),
                &no_follow,
                None,
                &CancelToken::new()
            )
            .unwrap()
            .status,
            302
        );
    }

    #[test]
    fn cancel_and_timeout_stop_a_slow_answer() {
        let server = TestServer::start(|_| {
            std::thread::sleep(Duration::from_secs(5));
            Reply::text(200, "late")
        });
        let cancel = CancelToken::new();
        let other = cancel.clone();
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            other.cancel();
        });
        assert_eq!(
            send(&get(&server, "/"), &Options::default(), None, &cancel),
            Err(Error::Cancelled)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        let quick = Options {
            timeout: Some(Duration::from_millis(200)),
            ..Options::default()
        };
        assert_eq!(
            send(&get(&server, "/"), &quick, None, &CancelToken::new()),
            Err(Error::Timeout("waiting"))
        );
    }

    #[test]
    fn errors_say_what_failed() {
        let options = Options::default();
        let cancel = CancelToken::new();
        // A port nobody listens on.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let refused = send(
            &WireRequest::new("GET", &format!("http://127.0.0.1:{port}/")),
            &options,
            None,
            &cancel,
        );
        assert!(matches!(refused, Err(Error::Connect(_))), "{refused:?}");
        assert!(matches!(
            send(
                &WireRequest::new("GET", "ftp://x/"),
                &options,
                None,
                &cancel
            ),
            Err(Error::InvalidUrl(_))
        ));
        assert!(matches!(
            send(
                &WireRequest::new("GET", "http://does-not-exist.invalid/"),
                &options,
                None,
                &cancel
            ),
            Err(Error::Dns(_))
        ));
        // TLS against a plain HTTP server fails in the handshake.
        let plain = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = plain.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = plain.accept() {
                let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let quick = Options {
            timeout: Some(Duration::from_secs(5)),
            ..Options::default()
        };
        let tls = send(
            &WireRequest::new("GET", &format!("https://{addr}/")),
            &quick,
            None,
            &cancel,
        );
        assert!(
            matches!(
                tls,
                Err(Error::Tls(_)) | Err(Error::Io(_)) | Err(Error::Protocol(_))
            ),
            "{tls:?}"
        );
    }

    #[test]
    fn plain_http_through_a_proxy_uses_the_absolute_form() {
        let proxy = TestServer::start(|req| {
            Reply::text(200, &req.target)
                .header("X-Auth", req.header("proxy-authorization").unwrap_or(""))
        });
        let options = Options {
            proxy: Proxy {
                http: Some(format!("http://me:pw@127.0.0.1:{}", proxy.addr.port())),
                ..Proxy::default()
            },
            ..Options::default()
        };
        // The target is never resolved: the proxy gets the absolute URL.
        let r = send(
            &WireRequest::new("GET", "http://example.test/path?q=1"),
            &options,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(r.body, b"http://example.test/path?q=1");
        assert_eq!(r.header("x-auth"), Some("Basic bWU6cHc="));
    }
}
