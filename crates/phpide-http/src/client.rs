//! The HTTP transport (19.4): a blocking HTTP/1.1 client, one thread per
//! request (D9). rustls with the `ring` provider and the system's roots,
//! as the database drivers (14.4); the system proxy (`HTTP_PROXY`,
//! `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`); cookies; redirects;
//! gzip/deflate; and the time of each stage (DNS, connection, TLS, wait
//! for the first byte, download).
//!
//! One connection per request (`Connection: close`): the IDE sends one
//! request at a time, and a fresh connection measures every stage.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, StreamOwned};
use url::Url;

use crate::cookies::CookieJar;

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

/// The proxy to use, as the environment says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Proxy {
    pub http: Option<String>,
    pub https: Option<String>,
    /// `NO_PROXY`: hosts (and domains, with or without a leading dot), or
    /// `*`.
    pub no_proxy: Vec<String>,
}

impl Proxy {
    /// `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` (either case).
    pub fn from_env() -> Proxy {
        let var = |names: &[&str]| {
            names
                .iter()
                .find_map(|n| std::env::var(n).ok())
                .filter(|v| !v.trim().is_empty())
        };
        let all = var(&["ALL_PROXY", "all_proxy"]);
        Proxy {
            http: var(&["http_proxy", "HTTP_PROXY"]).or_else(|| all.clone()),
            https: var(&["https_proxy", "HTTPS_PROXY"]).or(all),
            no_proxy: var(&["NO_PROXY", "no_proxy"])
                .map(|v| {
                    v.split(',')
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// The proxy for `url`, if one applies. Loopback hosts never use one.
    pub fn for_url(&self, url: &Url) -> Option<Url> {
        let host = url.host_str()?.trim_matches(['[', ']']).to_lowercase();
        if host == "localhost"
            || host.ends_with(".localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        {
            return None;
        }
        for rule in &self.no_proxy {
            if rule == "*" {
                return None;
            }
            let rule = rule.trim_start_matches('.');
            let rule = rule.split(':').next().unwrap_or(rule);
            if host == rule || host.ends_with(&format!(".{rule}")) {
                return None;
            }
        }
        let proxy = match url.scheme() {
            "https" => self.https.as_ref(),
            _ => self.http.as_ref(),
        }?;
        let proxy = if proxy.contains("://") {
            proxy.clone()
        } else {
            format!("http://{proxy}")
        };
        Url::parse(&proxy).ok()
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
    pub proxy: Proxy,
    /// Sent when the request has no `User-Agent`.
    pub user_agent: String,
    /// The largest body read (bigger ones fail).
    pub max_body: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            timeout: None,
            follow_redirects: true,
            max_redirects: 5,
            verify_tls: true,
            proxy: Proxy::default(),
            user_agent: "phpide-http".into(),
            max_body: 512 << 20,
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
    /// `HTTP/1.1`.
    pub version: String,
    pub headers: Vec<(String, String)>,
    /// Decoded (gzip/deflate undone).
    pub body: Vec<u8>,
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
    /// cookies and defaults included).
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
            Error::TooLarge(n) => write!(f, "The response is larger than {} MiB", n >> 20),
        }
    }
}

impl std::error::Error for Error {}

/// Cancels a request from another thread: the socket is shut down, so a
/// blocked read returns at once.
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
    let first_host = Url::parse(&request.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string));
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let url = Url::parse(&current.url).map_err(|e| Error::InvalidUrl(e.to_string()))?;
        let mut response = exchange(&current, &url, options, jar, cancel, deadline)?;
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
                // Credentials stay with the host they were meant for.
                if next.host_str().map(str::to_string) != first_host {
                    current.headers.retain(|(n, _)| {
                        !n.eq_ignore_ascii_case("authorization")
                            && !n.eq_ignore_ascii_case("cookie")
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

/// The system's roots, read once.
fn roots() -> Result<Arc<RootCertStore>, Error> {
    static ROOTS: OnceLock<Result<Arc<RootCertStore>, String>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            let native = rustls_native_certs::load_native_certs();
            roots.add_parsable_certificates(native.certs);
            if roots.is_empty() {
                Err("no CA certificates found on the system".into())
            } else {
                Ok(Arc::new(roots))
            }
        })
        .clone()
        .map_err(Error::Tls)
}

fn tls_config(verify: bool) -> Result<Arc<ClientConfig>, Error> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?;
    let mut config = if verify {
        builder
            .with_root_certificates(roots()?)
            .with_no_client_auth()
    } else {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
            .with_no_client_auth()
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Accepts any certificate (Verify TLS turned off); signatures are still
/// checked.
#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

enum Conn {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Conn {
    fn tcp(&self) -> &TcpStream {
        match self {
            Conn::Plain(s) => s,
            Conn::Tls(s) => &s.sock,
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => match s.read(buf) {
                // A server that closes without close_notify (common).
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                other => other,
            },
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

/// Sets the socket's timeouts to what is left before `deadline`.
fn arm(tcp: &TcpStream, deadline: Option<Instant>, stage: &'static str) -> Result<(), Error> {
    let left = match deadline {
        Some(d) => {
            let left = d.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout(stage));
            }
            Some(left)
        }
        None => None,
    };
    tcp.set_read_timeout(left)
        .map_err(|e| Error::Io(e.to_string()))?;
    tcp.set_write_timeout(left)
        .map_err(|e| Error::Io(e.to_string()))
}

fn io_error(e: io::Error, cancel: &CancelToken, stage: &'static str) -> Error {
    if cancel.is_cancelled() {
        Error::Cancelled
    } else if matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ) {
        Error::Timeout(stage)
    } else {
        Error::Io(e.to_string())
    }
}

/// Resolves in a helper thread, so Cancel and the deadline stay in force.
fn resolve(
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

fn basic(user: &str, password: &str) -> String {
    use base64::Engine;
    let user = percent_encoding::percent_decode_str(user).decode_utf8_lossy();
    let password = percent_encoding::percent_decode_str(password).decode_utf8_lossy();
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    )
}

/// One request and its response, without following redirects.
fn exchange(
    request: &WireRequest,
    url: &Url,
    options: &Options,
    jar: Option<&Mutex<CookieJar>>,
    cancel: &CancelToken,
    deadline: Option<Instant>,
) -> Result<Response, Error> {
    let started = Instant::now();
    let mut timings = Timings::default();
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
    let proxy = options.proxy.for_url(url);

    // DNS and the connection (to the proxy, when there is one).
    let (connect_host, connect_port) = match &proxy {
        Some(p) => (
            p.host_str().unwrap_or_default().to_string(),
            p.port_or_known_default().unwrap_or(80),
        ),
        None => (host.clone(), port),
    };
    let t = Instant::now();
    let addrs = resolve(&connect_host, connect_port, deadline, cancel)?;
    timings.dns = t.elapsed();
    let t = Instant::now();
    let tcp = connect(&addrs, deadline, cancel)?;
    timings.connect = t.elapsed();
    let remote = tcp.peer_addr().ok();

    // A tunnel through the proxy for HTTPS.
    if let (Some(p), true) = (&proxy, https) {
        arm(&tcp, deadline, "proxy")?;
        let mut tunnel = &tcp;
        let mut connect = format!(
            "CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: {}\r\n",
            options.user_agent
        );
        if !p.username().is_empty() {
            connect.push_str(&format!(
                "Proxy-Authorization: {}\r\n",
                basic(p.username(), p.password().unwrap_or(""))
            ));
        }
        connect.push_str("\r\n");
        tunnel
            .write_all(connect.as_bytes())
            .map_err(|e| io_error(e, cancel, "proxy"))?;
        let mut input = Input::new(&tcp);
        let (status, reason, _, _, _) = input.head(cancel)?;
        if status != 200 {
            return Err(Error::Proxy(format!("CONNECT answered {status} {reason}")));
        }
    }

    let mut tls_version = None;
    let mut conn = if https {
        let t = Instant::now();
        arm(&tcp, deadline, "TLS")?;
        let name = ServerName::try_from(host.clone()).map_err(|e| Error::Tls(e.to_string()))?;
        let client = ClientConnection::new(tls_config(options.verify_tls)?, name)
            .map_err(|e| Error::Tls(e.to_string()))?;
        let mut stream = StreamOwned::new(client, tcp);
        while stream.conn.is_handshaking() {
            stream
                .conn
                .complete_io(&mut stream.sock)
                .map_err(|e| match e.kind() {
                    io::ErrorKind::InvalidData => Error::Tls(e.to_string()),
                    _ => io_error(e, cancel, "TLS"),
                })?;
        }
        timings.tls = t.elapsed();
        tls_version = stream
            .conn
            .protocol_version()
            .map(|v| format!("{v:?}").replace('_', "."));
        Conn::Tls(Box::new(stream))
    } else {
        Conn::Plain(tcp)
    };

    // The request.
    let target = if proxy.is_some() && !https {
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
    if let (Some(p), false) = (&proxy, https) {
        if !p.username().is_empty() {
            headers.push((
                "Proxy-Authorization".into(),
                basic(p.username(), p.password().unwrap_or("")),
            ));
        }
    }
    if !request.body.is_empty() || matches!(request.method.as_str(), "POST" | "PUT" | "PATCH") {
        headers.push(("Content-Length".into(), request.body.len().to_string()));
    }
    headers.push(("Connection".into(), "close".into()));
    let mut head = format!("{} {target} HTTP/1.1\r\n", request.method);
    for (name, value) in &headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    arm(conn.tcp(), deadline, "sending")?;
    let mut out = Vec::with_capacity(head.len() + request.body.len());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(&request.body);
    conn.write_all(&out)
        .and_then(|_| conn.flush())
        .map_err(|e| io_error(e, cancel, "sending"))?;
    let sent = Instant::now();

    // The response.
    arm(conn.tcp(), deadline, "waiting")?;
    let mut input = Input::new(conn);
    let (mut status, mut reason, mut version, mut response_headers, mut head_size);
    loop {
        (status, reason, version, response_headers, head_size) = input.head(cancel)?;
        if timings.wait.is_zero() {
            timings.wait = input.first_byte.unwrap_or_else(Instant::now) - sent;
        }
        // 100 Continue and other informational answers come before it.
        if !(100..200).contains(&status) || status == 101 {
            break;
        }
    }
    let t = Instant::now();
    arm(input.inner.tcp(), deadline, "download")?;
    let no_body =
        request.method == "HEAD" || status == 204 || status == 304 || (100..200).contains(&status);
    let chunked = header(&response_headers, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let raw = if no_body {
        Vec::new()
    } else if chunked {
        input.chunked(options.max_body, cancel)?
    } else if let Some(length) =
        header(&response_headers, "content-length").and_then(|v| v.trim().parse::<usize>().ok())
    {
        if length > options.max_body {
            return Err(Error::TooLarge(options.max_body));
        }
        input.exact(length, cancel)?
    } else {
        input.read_all(options.max_body, cancel)?
    };
    timings.download = t.elapsed();
    let wire_size = raw.len();
    let body = decode(
        &raw,
        header(&response_headers, "content-encoding").unwrap_or(""),
    );
    timings.total = started.elapsed();
    // Strip what the server sent hop-by-hop; keep the rest as it came.
    response_headers.retain(|(n, _)| !n.is_empty());
    Ok(Response {
        status,
        reason: std::mem::take(&mut reason),
        version: std::mem::take(&mut version),
        headers: response_headers,
        body,
        wire_size,
        headers_size: head_size,
        url: url.to_string(),
        timings,
        total: Duration::ZERO,
        hops: Vec::new(),
        sent_method: request.method.clone(),
        sent_headers: headers,
        remote,
        tls: tls_version,
    })
}

/// gzip and deflate undone; anything else (or a broken stream) as it came.
fn decode(raw: &[u8], encoding: &str) -> Vec<u8> {
    let encoding = encoding.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    let ok = match encoding.as_str() {
        "gzip" | "x-gzip" => flate2::read::MultiGzDecoder::new(raw)
            .read_to_end(&mut out)
            .is_ok(),
        "deflate" => {
            flate2::read::ZlibDecoder::new(raw)
                .read_to_end(&mut out)
                .is_ok()
                || {
                    out.clear();
                    flate2::read::DeflateDecoder::new(raw)
                        .read_to_end(&mut out)
                        .is_ok()
                }
        }
        _ => false,
    };
    if ok {
        out
    } else {
        raw.to_vec()
    }
}

/// A reader with a buffer for the head, chunks and the rest.
struct Input<R: Read> {
    inner: R,
    buf: Vec<u8>,
    pos: usize,
    first_byte: Option<Instant>,
}

type Head = (u16, String, String, Vec<(String, String)>, usize);

impl<R: Read> Input<R> {
    fn new(inner: R) -> Input<R> {
        Input {
            inner,
            buf: Vec::new(),
            pos: 0,
            first_byte: None,
        }
    }

    fn fill(&mut self, cancel: &CancelToken, stage: &'static str) -> Result<usize, Error> {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let mut chunk = [0u8; 16 * 1024];
        let n = self
            .inner
            .read(&mut chunk)
            .map_err(|e| io_error(e, cancel, stage))?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if n > 0 && self.first_byte.is_none() {
            self.first_byte = Some(Instant::now());
        }
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(n)
    }

    fn line(&mut self, cancel: &CancelToken) -> Result<String, Error> {
        loop {
            if let Some(i) = self.buf[self.pos..].iter().position(|&b| b == b'\n') {
                let line = &self.buf[self.pos..self.pos + i];
                let line = String::from_utf8_lossy(line)
                    .trim_end_matches('\r')
                    .to_string();
                self.pos += i + 1;
                return Ok(line);
            }
            if self.buf.len() - self.pos > 256 * 1024 {
                return Err(Error::Protocol("header line too long".into()));
            }
            if self.fill(cancel, "waiting")? == 0 {
                return Err(Error::Protocol(
                    "the connection closed before the response".into(),
                ));
            }
        }
    }

    /// Status line and headers.
    fn head(&mut self, cancel: &CancelToken) -> Result<Head, Error> {
        let status_line = self.line(cancel)?;
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next().unwrap_or_default().to_string();
        if !version.starts_with("HTTP/") {
            return Err(Error::Protocol(format!("not HTTP: {status_line:.80}")));
        }
        let status: u16 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Protocol(format!("bad status line: {status_line:.80}")))?;
        let reason = parts.next().unwrap_or_default().to_string();
        let mut headers = Vec::new();
        let mut size = status_line.len() + 2;
        loop {
            let line = self.line(cancel)?;
            size += line.len() + 2;
            if line.is_empty() {
                break;
            }
            if size > 256 * 1024 {
                return Err(Error::Protocol("headers too large".into()));
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
        Ok((status, reason, version, headers, size))
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        let end = self.pos.saturating_add(n).min(self.buf.len());
        let out = self.buf[self.pos..end].to_vec();
        self.pos = end;
        out
    }

    fn exact(&mut self, n: usize, cancel: &CancelToken) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(n.min(64 << 20));
        while out.len() < n {
            if self.pos == self.buf.len() && self.fill(cancel, "download")? == 0 {
                return Err(Error::Protocol(format!(
                    "the body ended after {} of {n} bytes",
                    out.len()
                )));
            }
            let chunk = self.take(n - out.len());
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    fn read_all(&mut self, max: usize, cancel: &CancelToken) -> Result<Vec<u8>, Error> {
        let mut out = self.take(usize::MAX);
        while self.fill(cancel, "download")? > 0 {
            out.extend_from_slice(&self.take(usize::MAX));
            if out.len() > max {
                return Err(Error::TooLarge(max));
            }
        }
        Ok(out)
    }

    fn chunked(&mut self, max: usize, cancel: &CancelToken) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        loop {
            let line = self.line(cancel)?;
            let size = line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size, 16)
                .map_err(|_| Error::Protocol(format!("bad chunk size {size:?}")))?;
            if size == 0 {
                // Trailers, until the empty line.
                while !self.line(cancel)?.is_empty() {}
                return Ok(out);
            }
            if out.len() + size > max {
                return Err(Error::TooLarge(max));
            }
            let chunk = self.exact(size, cancel)?;
            out.extend_from_slice(&chunk);
            self.line(cancel)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Reply, TestServer};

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
    fn proxy_rules() {
        let proxy = Proxy {
            http: Some("proxy.local:3128".into()),
            https: Some("http://u:p@proxy.local:3129".into()),
            no_proxy: vec![".internal".into(), "api.example.com".into()],
        };
        let p = |u: &str| {
            proxy
                .for_url(&Url::parse(u).unwrap())
                .map(|u| u.to_string())
        };
        assert_eq!(
            p("http://example.com/"),
            Some("http://proxy.local:3128/".into())
        );
        assert_eq!(
            p("https://example.com/"),
            Some("http://u:p@proxy.local:3129/".into())
        );
        assert_eq!(p("https://svc.internal/"), None);
        assert_eq!(p("https://api.example.com/"), None);
        assert_eq!(p("http://localhost:8000/"), None);
        assert_eq!(p("http://127.0.0.1/"), None);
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
