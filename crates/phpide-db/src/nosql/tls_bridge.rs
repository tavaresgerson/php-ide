//! TLS for Redis and MongoDB with the same rustls setup as PostgreSQL and
//! MySQL ([`TlsOptions::client_config`]): the client library talks plain to
//! a local socket of the IDE's, and the bridge behind it talks TLS to the
//! server.
//!
//! The libraries' own TLS falls short of the `sslmode` table in
//! [`crate::tls`]: neither checks the certificate chain without the host
//! name (`verify-ca`), neither can check the server's name through an SSH
//! tunnel (they only see the tunnel's `127.0.0.1`), MongoDB's rustls takes
//! no client certificate in two files, and neither protocol has "TLS if the
//! server offers it" (`prefer`): Redis and MongoDB serve TLS on a port of its
//! own, so the bridge asks the server first.
//!
//! The local end is a Unix socket in a folder only the user can open (0700),
//! so no other local user can borrow the connection or its client
//! certificate; elsewhere (Windows) a `127.0.0.1` port, as the SSH tunnels.
//!
//! Before the first connection to a server, one handshake finds out whether
//! it speaks TLS (`prefer`) and reports what is wrong (a certificate for
//! another name, an unknown CA, a refused client certificate) in so many
//! words, where the library would say "connection closed" (or, MongoDB, wait
//! for its server selection timeout). The answer is kept for the IDE's
//! session (`PROBED`): later connections go straight to the server, and a
//! bridged connection that fails asks again next time. Only a server that
//! asked for a client certificate gets the short wait for a late refusal
//! (TLS 1.3 sends it after the handshake).

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use phpide_core::{Component, ErrorKind, IdeError};
use rustls::pki_types::ServerName;
use rustls::{AlertDescription, ClientConfig, ClientConnection};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Runtime;
use tokio::task::{AbortHandle, JoinSet};

use super::Endpoint;
use crate::contracts::DriverKind;
use crate::datasource::TlsMode;
use crate::tls::TlsOptions;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// With TLS 1.3 the server judges the client certificate after the client
/// has finished its handshake: its refusal comes as an alert right after.
const LATE_ALERT: Duration = Duration::from_millis(300);

/// Where the client library connects instead of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Local {
    /// A Unix socket (in a folder of mode 0700).
    #[cfg(unix)]
    Socket(PathBuf),
    /// A port on 127.0.0.1.
    Port(u16),
}

/// The server end: where to connect and what to expect.
struct Target {
    /// Where the TCP connection goes: the server, or the local end of its
    /// SSH tunnel.
    host: String,
    port: u16,
    /// The server's own name (also through a tunnel): sent in the handshake
    /// and checked by `verify-full`.
    name: ServerName<'static>,
    config: Arc<ClientConfig>,
    /// Whether the handshake offers a client certificate.
    client_certificate: bool,
    /// Its entry in `PROBED`, dropped when a connection fails.
    probe_key: String,
    /// The last failure of a bridged connection.
    failure: Mutex<Option<IdeError>>,
}

impl Target {
    fn shown(&self) -> String {
        format!("{}:{}", self.name.to_str(), self.port)
    }

    fn note(&self, error: IdeError) {
        forget(&self.probe_key);
        if let Ok(mut failure) = self.failure.lock() {
            *failure = Some(error);
        }
    }
}

/// A running bridge; it stops (and its socket goes) when dropped.
pub struct TlsBridge {
    local: Local,
    target: Arc<Target>,
    task: AbortHandle,
    folder: Option<PathBuf>,
}

impl std::fmt::Debug for TlsBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsBridge")
            .field("local", &self.local)
            .field("server", &self.target.shown())
            .finish()
    }
}

impl TlsBridge {
    pub fn local(&self) -> &Local {
        &self.local
    }

    /// Why the last bridged connection failed (a refused client
    /// certificate, an unreachable server…), to report instead of what the
    /// client library saw: a closed connection.
    pub fn failure(&self) -> Option<IdeError> {
        self.target.failure.lock().ok().and_then(|f| f.clone())
    }
}

impl Drop for TlsBridge {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(folder) = &self.folder {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// TLS for an endpoint: `None` for a plain connection (`disable`, or
/// `prefer` and a server without TLS), else the bridge the client library
/// must connect to.
pub fn open(endpoint: &Endpoint) -> Result<Option<TlsBridge>, IdeError> {
    match check(endpoint)? {
        Some(target) => start(target).map(Some),
        None => Ok(None),
    }
}

/// Whether the endpoint gets TLS (`prefer`: whether the server speaks it),
/// with one handshake to report problems precisely. For a client that
/// does TLS itself (MongoDB with replica set discovery).
pub fn speaks_tls(endpoint: &Endpoint) -> Result<bool, IdeError> {
    check(endpoint).map(|target| target.is_some())
}

fn check(endpoint: &Endpoint) -> Result<Option<Arc<Target>>, IdeError> {
    if endpoint.tls == TlsMode::Disable {
        return Ok(None);
    }
    let options = TlsOptions {
        mode: crate::tls::TlsMode::parse(endpoint.tls.param()).unwrap_or_default(),
        root_cert: endpoint.ca.as_ref().map(PathBuf::from),
        client_cert: endpoint.cert.as_ref().map(PathBuf::from),
        client_key: endpoint.key.as_ref().map(PathBuf::from),
        key_password: endpoint.key_password.clone(),
    };
    let config = Arc::new(options.client_config()?);
    let name = ServerName::try_from(endpoint.server_name.clone()).map_err(|_| {
        bridge_error(
            "name",
            ErrorKind::InvalidConfig,
            format!("not a valid server name for TLS: {}", endpoint.server_name),
            "check the host of the data source",
        )
    })?;
    let target = Arc::new(Target {
        host: endpoint.host.clone(),
        port: endpoint.port,
        name,
        config,
        client_certificate: endpoint.cert.is_some(),
        probe_key: probe_key(endpoint),
        failure: Mutex::new(None),
    });
    let prefer = endpoint.tls == TlsMode::Prefer;
    let key = probe_key(endpoint);
    match probed(&key) {
        Some(true) => return Ok(Some(target)),
        Some(false) if prefer => return Ok(None),
        _ => {}
    }
    // A TLS hello to a Redis without TLS gets no answer (it waits for the
    // end of the line); a plain PING tells them apart at once.
    if prefer && endpoint.kind == DriverKind::Redis && answers_plain_ping(&target)? {
        remember(&key, Some(false));
        return Ok(None);
    }
    match probe(&target) {
        Ok(_) => {
            remember(&key, Some(true));
            Ok(Some(target))
        }
        Err(Probe::NotTls(_)) if prefer => {
            remember(&key, Some(false));
            Ok(None)
        }
        Err(Probe::NotTls(error) | Probe::Failed(error)) => {
            remember(&key, None);
            Err(error)
        }
    }
}

/// What the probe found for each endpoint (`true`: TLS, `false`: plain),
/// with when; kept for the IDE's session.
static PROBED: OnceLock<Mutex<std::collections::HashMap<String, (bool, std::time::Instant)>>> =
    OnceLock::new();

/// A plain answer is asked again after a while: the server may have turned
/// TLS on (a TLS one that fails is asked again at once, see `forget`).
const PLAIN_FOR: Duration = Duration::from_secs(10 * 60);

/// Everything that changes the probe's answer.
fn probe_key(endpoint: &Endpoint) -> String {
    format!(
        "{:?}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{}",
        endpoint.kind,
        endpoint.host,
        endpoint.port,
        endpoint.server_name,
        endpoint.tls,
        endpoint.ca,
        endpoint.cert,
        endpoint.key,
        endpoint.key_password.is_some()
    )
}

fn probed(key: &str) -> Option<bool> {
    let table = PROBED.get_or_init(Default::default).lock().ok()?;
    let (tls, at) = *table.get(key)?;
    (tls || at.elapsed() < PLAIN_FOR).then_some(tls)
}

fn remember(key: &str, found: Option<bool>) {
    if let Ok(mut table) = PROBED.get_or_init(Default::default).lock() {
        match found {
            Some(tls) => {
                table.insert(key.to_string(), (tls, std::time::Instant::now()));
            }
            None => {
                table.remove(key);
            }
        }
    }
}

/// Probes the endpoint again next time (a bridged connection failed).
fn forget(key: &str) {
    remember(key, None);
}

enum Probe {
    /// The server does not speak TLS (closed, answered something else, or
    /// stayed silent).
    NotTls(IdeError),
    Failed(IdeError),
}

fn tcp_connect(target: &Target) -> Result<TcpStream, IdeError> {
    let unreachable = |detail: String| {
        bridge_error(
            "connect",
            ErrorKind::Io,
            format!("cannot connect to {}", target.shown()),
            "check the host, the port and that the server is running",
        )
        .with_detail(detail)
    };
    let addresses = (target.host.as_str(), target.port)
        .to_socket_addrs()
        .map_err(|error| unreachable(error.to_string()))?;
    let mut last = String::from("no address for the host");
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
                let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
                return Ok(stream);
            }
            Err(error) => last = error.to_string(),
        }
    }
    Err(unreachable(last))
}

/// Redis under `prefer`: a server without TLS answers a plain `PING` in
/// RESP (`+PONG`, `-NOAUTH …`); a TLS port drops it.
fn answers_plain_ping(target: &Target) -> Result<bool, IdeError> {
    let mut tcp = tcp_connect(target)?;
    if tcp.write_all(b"PING\r\n").is_err() {
        return Ok(false);
    }
    let mut first = [0u8; 1];
    Ok(matches!(tcp.read(&mut first), Ok(1) if matches!(first[0], b'+' | b'-')))
}

/// Whether the server asked for a client certificate: the resolver is
/// asked only then.
#[derive(Debug)]
struct Asked {
    inner: Arc<dyn rustls::client::ResolvesClientCert>,
    asked: std::sync::atomic::AtomicBool,
}

impl rustls::client::ResolvesClientCert for Asked {
    fn resolve(
        &self,
        root_hint_subjects: &[&[u8]],
        sigschemes: &[rustls::SignatureScheme],
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        self.asked.store(true, std::sync::atomic::Ordering::Relaxed);
        self.inner.resolve(root_hint_subjects, sigschemes)
    }

    fn has_certs(&self) -> bool {
        self.inner.has_certs()
    }
}

/// One handshake with the server (then closed); whether the server asked
/// for a client certificate.
fn probe(target: &Target) -> Result<bool, Probe> {
    let mut tcp = tcp_connect(target).map_err(Probe::Failed)?;
    let asked = Arc::new(Asked {
        inner: target.config.client_auth_cert_resolver.clone(),
        asked: std::sync::atomic::AtomicBool::new(false),
    });
    let mut config = (*target.config).clone();
    config.client_auth_cert_resolver = asked.clone();
    let mut tls = ClientConnection::new(Arc::new(config), target.name.clone())
        .map_err(|error| Probe::Failed(tls_failure(&error, target)))?;
    while tls.is_handshaking() {
        tls.complete_io(&mut tcp)
            .map_err(|error| classify(&error, target))?;
    }
    // Only a server that asked for a client certificate can refuse it, and
    // with TLS 1.3 the refusal comes after the handshake.
    let may_refuse = asked.asked.load(std::sync::atomic::Ordering::Relaxed);
    if may_refuse && tls.protocol_version() == Some(rustls::ProtocolVersion::TLSv1_3) {
        let _ = tcp.set_read_timeout(Some(LATE_ALERT));
        loop {
            match tls.complete_io(&mut tcp) {
                Ok((0, 0)) => {
                    // Closed right after the handshake, without a word.
                    return Err(Probe::Failed(refused(target, None)));
                }
                Ok(_) => continue,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break
                }
                Err(error) => return Err(classify(&error, target)),
            }
        }
    }
    tls.send_close_notify();
    let _ = tls.complete_io(&mut tcp);
    Ok(may_refuse)
}

fn classify(error: &io::Error, target: &Target) -> Probe {
    if let Some(tls) = rustls_error(error) {
        return match tls {
            rustls::Error::InvalidMessage(_)
            | rustls::Error::InappropriateMessage { .. }
            | rustls::Error::InappropriateHandshakeMessage { .. } => {
                Probe::NotTls(not_tls(target, Some(tls.to_string())))
            }
            other => Probe::Failed(tls_failure(other, target)),
        };
    }
    match error.kind() {
        io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::WouldBlock
        | io::ErrorKind::TimedOut => Probe::NotTls(not_tls(target, Some(error.to_string()))),
        _ => Probe::Failed(
            bridge_error(
                "handshake",
                ErrorKind::Io,
                format!("TLS with {} failed", target.shown()),
                "check the connection",
            )
            .with_detail(error.to_string()),
        ),
    }
}

fn rustls_error(error: &io::Error) -> Option<&rustls::Error> {
    error.get_ref()?.downcast_ref::<rustls::Error>()
}

/// What a TLS error means for the user.
fn tls_failure(error: &rustls::Error, target: &Target) -> IdeError {
    match error {
        rustls::Error::AlertReceived(alert) => refused(target, Some(*alert)),
        other => crate::tls::explain(other, target.name.to_str().as_ref(), &target.shown()),
    }
}

/// The server ended the handshake: about the client certificate, mostly.
fn refused(target: &Target, alert: Option<AlertDescription>) -> IdeError {
    let about_certificate = matches!(
        alert,
        None | Some(
            AlertDescription::CertificateRequired
                | AlertDescription::BadCertificate
                | AlertDescription::UnknownCA
                | AlertDescription::CertificateUnknown
                | AlertDescription::UnsupportedCertificate
                | AlertDescription::CertificateExpired
                | AlertDescription::CertificateRevoked
                | AlertDescription::AccessDenied
        )
    );
    let detail = match alert {
        Some(alert) => format!("TLS alert from the server: {alert:?}"),
        None => "the server closed the connection after the handshake".to_string(),
    };
    // A server that wants a certificate may just close the connection.
    let wants_one = alert == Some(AlertDescription::CertificateRequired)
        || (about_certificate && !target.client_certificate);
    let (message, action) = if wants_one {
        (
            format!("{} wants a client certificate", target.shown()),
            "set the client certificate and key (sslcert, sslkey)",
        )
    } else if about_certificate {
        (
            format!("{} refused the TLS connection", target.shown()),
            "check the client certificate and key (sslcert, sslkey): the server must trust their CA",
        )
    } else {
        (
            format!("{} refused the TLS handshake", target.shown()),
            "check the TLS settings of the server and of the data source",
        )
    };
    bridge_error("handshake", ErrorKind::PermissionDenied, message, action).with_detail(detail)
}

fn not_tls(target: &Target, detail: Option<String>) -> IdeError {
    let error = bridge_error(
        "handshake",
        ErrorKind::InvalidConfig,
        format!("{} does not answer in TLS", target.shown()),
        "check that the port serves TLS, or use sslmode=disable (or prefer)",
    );
    match detail {
        Some(detail) => error.with_detail(detail),
        None => error,
    }
}

fn bridge_error(
    operation: &str,
    kind: ErrorKind,
    message: impl Into<String>,
    action: &str,
) -> IdeError {
    IdeError::new(
        Component::Db,
        format!("tls {operation}"),
        kind,
        message,
        action,
    )
}

/// The bridges' runtime: one thread for all of them.
fn runtime() -> Result<&'static Runtime, IdeError> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("phpide-tls")
                .enable_io()
                .enable_time()
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|detail| {
            bridge_error(
                "runtime",
                ErrorKind::Other,
                "cannot start the TLS bridge",
                "report this",
            )
            .with_detail(detail.clone())
        })
}

/// Where the bridge listens for the client library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalKind {
    /// A Unix socket in a private folder: the default on Unix.
    #[cfg(unix)]
    Socket,
    /// A port on 127.0.0.1: the default elsewhere (Windows). Built and
    /// tested on every system, so the path Windows takes runs in the Linux
    /// suite too.
    #[cfg_attr(unix, allow(dead_code))]
    Port,
}

impl LocalKind {
    /// This system's local end.
    fn default_here() -> LocalKind {
        #[cfg(unix)]
        {
            LocalKind::Socket
        }
        #[cfg(not(unix))]
        {
            LocalKind::Port
        }
    }
}

fn start(target: Arc<Target>) -> Result<TlsBridge, IdeError> {
    start_on(target, LocalKind::default_here())
}

fn start_on(target: Arc<Target>, kind: LocalKind) -> Result<TlsBridge, IdeError> {
    let runtime = runtime()?;
    let _context = runtime.enter();
    let local_error = |detail: String| {
        bridge_error(
            "listen",
            ErrorKind::Io,
            "cannot open the local end of the TLS bridge",
            "check the temporary folder",
        )
        .with_detail(detail)
    };
    match kind {
        #[cfg(unix)]
        LocalKind::Socket => {
            let folder = private_folder().map_err(|error| local_error(error.to_string()))?;
            let path = folder.join("s");
            let listener = match tokio::net::UnixListener::bind(&path) {
                Ok(listener) => listener,
                Err(error) => {
                    let _ = std::fs::remove_dir_all(&folder);
                    return Err(local_error(error.to_string()));
                }
            };
            let server = target.clone();
            let task = runtime.spawn(async move {
                let mut connections = JoinSet::new();
                loop {
                    while connections.try_join_next().is_some() {}
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            connections.spawn(relay(stream, server.clone()));
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                }
            });
            Ok(TlsBridge {
                local: Local::Socket(path),
                target,
                task: task.abort_handle(),
                folder: Some(folder),
            })
        }
        LocalKind::Port => {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
                .and_then(|listener| {
                    listener.set_nonblocking(true)?;
                    Ok(listener)
                })
                .map_err(|error| local_error(error.to_string()))?;
            let port = listener
                .local_addr()
                .map_err(|error| local_error(error.to_string()))?
                .port();
            let listener = tokio::net::TcpListener::from_std(listener)
                .map_err(|error| local_error(error.to_string()))?;
            let server = target.clone();
            let task = runtime.spawn(async move {
                let mut connections = JoinSet::new();
                loop {
                    while connections.try_join_next().is_some() {}
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            let _ = stream.set_nodelay(true);
                            connections.spawn(relay(stream, server.clone()));
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                }
            });
            Ok(TlsBridge {
                local: Local::Port(port),
                target,
                task: task.abort_handle(),
                folder: None,
            })
        }
    }
}

/// A folder only this user can open, for the bridge's socket.
#[cfg(unix)]
fn private_folder() -> io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|folder| folder.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let mut last = io::Error::other("no folder");
    for _ in 0..16 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.subsec_nanos());
        let folder = base.join(format!(
            "phpide-tls-{}-{}-{nanos:08x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = error,
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

/// One client connection: TLS to the server, then bytes both ways.
async fn relay<S>(mut local: S, target: Arc<Target>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut remote = match connect(&target).await {
        Ok(remote) => remote,
        Err(error) => {
            target.note(error);
            return;
        }
    };
    if let Err(error) = tokio::io::copy_bidirectional(&mut local, &mut remote).await {
        if let Some(tls) = rustls_error(&error) {
            target.note(tls_failure(tls, &target));
        }
    }
}

async fn connect(
    target: &Target,
) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, IdeError> {
    let unreachable = |detail: String| {
        bridge_error(
            "connect",
            ErrorKind::Io,
            format!("cannot connect to {}", target.shown()),
            "check the host, the port and that the server is running",
        )
        .with_detail(detail)
    };
    let tcp = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect((target.host.as_str(), target.port)),
    )
    .await
    .map_err(|_| unreachable("timed out".into()))?
    .map_err(|error| unreachable(error.to_string()))?;
    let _ = tcp.set_nodelay(true);
    let connector = tokio_rustls::TlsConnector::from(target.config.clone());
    tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        connector.connect(target.name.clone(), tcp),
    )
    .await
    .map_err(|_| not_tls(target, Some("no answer to the TLS hello".into())))?
    .map_err(|error| match classify(&error, target) {
        Probe::NotTls(error) | Probe::Failed(error) => error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TLS server on 127.0.0.1 that sends back what it reads, with the
    /// test certificate (`tests/fixtures/tls`): one connection, then it ends.
    fn tls_echo_server() -> (u16, std::thread::JoinHandle<()>) {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls");
        let chain = CertificateDer::pem_file_iter(format!("{fixtures}/localhost.pem"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_file(format!("{fixtures}/localhost-key.pem")).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        let config = Arc::new(config);
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let connection = rustls::ServerConnection::new(config).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, tcp);
            let mut buffer = [0u8; 1024];
            loop {
                match tls.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if tls.write_all(&buffer[..read]).is_err() || tls.flush().is_err() {
                            break;
                        }
                    }
                }
            }
        });
        (port, server)
    }

    fn target_at(port: u16) -> Arc<Target> {
        let options = TlsOptions {
            mode: crate::tls::TlsMode::Require,
            ..Default::default()
        };
        Arc::new(Target {
            host: "127.0.0.1".into(),
            port,
            name: ServerName::try_from("localhost").unwrap(),
            config: Arc::new(options.client_config().unwrap()),
            client_certificate: false,
            probe_key: format!("test-{port}"),
            failure: Mutex::new(None),
        })
    }

    trait Stream: Read + Write {}
    impl<T: Read + Write> Stream for T {}

    /// What the client library does: connect to the bridge's local end.
    fn connect_local(local: &Local) -> Box<dyn Stream> {
        let timeout = Some(Duration::from_secs(10));
        match local {
            #[cfg(unix)]
            Local::Socket(path) => {
                let stream = std::os::unix::net::UnixStream::connect(path).unwrap();
                stream.set_read_timeout(timeout).unwrap();
                Box::new(stream)
            }
            Local::Port(port) => {
                let stream = TcpStream::connect(("127.0.0.1", *port)).unwrap();
                stream.set_read_timeout(timeout).unwrap();
                Box::new(stream)
            }
        }
    }

    /// Bytes go through the bridge, in TLS to the server and back; when
    /// the bridge goes, so does its local end.
    fn round_trip(kind: LocalKind) {
        let (port, server) = tls_echo_server();
        let bridge = start_on(target_at(port), kind).unwrap();
        let mut client = connect_local(bridge.local());
        client.write_all(b"PING\r\n").unwrap();
        let mut answer = [0u8; 6];
        client.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"PING\r\n");
        // A second message on the same connection.
        client.write_all(b"*1\r\n$4\r\nQUIT\r\n").unwrap();
        let mut answer = [0u8; 14];
        client.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"*1\r\n$4\r\nQUIT\r\n");
        assert!(bridge.failure().is_none(), "{:?}", bridge.failure());
        drop(client);
        server.join().unwrap();

        let local = bridge.local().clone();
        drop(bridge);
        match local {
            #[cfg(unix)]
            Local::Socket(path) => assert!(!path.exists(), "{}", path.display()),
            Local::Port(port) => {
                // The listener closes on the bridge's runtime, just after.
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "port {port} still open after the bridge went"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    /// The local end Windows uses (L-05), run on every system.
    #[test]
    fn a_port_on_127_0_0_1_carries_the_connection() {
        round_trip(LocalKind::Port);
    }

    #[test]
    #[cfg(unix)]
    fn a_private_socket_carries_the_connection() {
        round_trip(LocalKind::Socket);
    }

    /// This system's own local end, as `open` starts it.
    #[test]
    fn the_default_local_end_carries_the_connection() {
        round_trip(LocalKind::default_here());
    }

    #[test]
    #[cfg(unix)]
    fn the_socket_folder_is_private_and_goes_with_the_bridge() {
        use std::os::unix::fs::PermissionsExt;
        let folder = private_folder().unwrap();
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir(&folder).unwrap();
    }

    /// The server is not there: the client sees the connection close, the
    /// bridge knows why.
    fn reports_what_failed(kind: LocalKind) {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let bridge = start_on(target_at(port), kind).unwrap();
        let mut client = connect_local(bridge.local());
        let mut buffer = [0u8; 1];
        assert_eq!(client.read(&mut buffer).unwrap(), 0);
        let failure = bridge.failure().expect("the bridge noted the failure");
        assert!(failure.message.contains("cannot connect"), "{failure:?}");
    }

    #[test]
    #[cfg(unix)]
    fn the_bridge_reports_what_failed_and_goes_away() {
        reports_what_failed(LocalKind::Socket);
        // The socket and its folder go with the bridge.
        let bridge = start_on(target_at(1), LocalKind::Socket).unwrap();
        let Local::Socket(path) = bridge.local().clone() else {
            panic!("a socket on unix");
        };
        let folder = path.parent().unwrap().to_path_buf();
        drop(bridge);
        assert!(!folder.exists());
        assert!(std::os::unix::net::UnixStream::connect(&path).is_err());
    }

    #[test]
    fn the_bridge_on_a_port_reports_what_failed() {
        reports_what_failed(LocalKind::Port);
    }

    /// A server that does not ask for a client certificate cannot refuse
    /// one: no wait for a late alert (L-04). The answer is kept (L-03): the
    /// server served one connection and went, and the endpoint still
    /// speaks TLS until a connection fails.
    #[test]
    fn the_probe_waits_only_when_asked_and_is_remembered() {
        let (port, server) = tls_echo_server();
        assert!(!probe(&target_at(port)).unwrap_or_else(|_| panic!("handshake")));
        server.join().unwrap();

        let (port, server) = tls_echo_server();
        let endpoint = Endpoint {
            kind: DriverKind::Redis,
            host: "127.0.0.1".into(),
            server_name: "localhost".into(),
            port,
            user: String::new(),
            password: None,
            database: "0".into(),
            tls: TlsMode::Require,
            ca: None,
            cert: None,
            key: None,
            key_password: None,
            options: Default::default(),
        };
        assert!(speaks_tls(&endpoint).unwrap());
        server.join().unwrap();
        assert!(speaks_tls(&endpoint).unwrap(), "remembered");
        let bridge = open(&endpoint).unwrap().expect("TLS");
        let mut client = connect_local(bridge.local());
        let mut buffer = [0u8; 1];
        assert_eq!(client.read(&mut buffer).unwrap(), 0);
        assert!(bridge.failure().is_some());
        // The failed connection made the next one ask again.
        let error = speaks_tls(&endpoint).unwrap_err();
        assert!(error.message.contains("cannot connect"), "{error:?}");
    }

    #[test]
    fn a_closed_port_says_so() {
        // A port nobody listens on (bound, then released).
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let endpoint = Endpoint {
            kind: DriverKind::Redis,
            host: "127.0.0.1".into(),
            server_name: "127.0.0.1".into(),
            port,
            user: String::new(),
            password: None,
            database: "0".into(),
            tls: TlsMode::Require,
            ca: None,
            cert: None,
            key: None,
            key_password: None,
            options: Default::default(),
        };
        let error = open(&endpoint).unwrap_err();
        assert!(error.message.contains("cannot connect"), "{error:?}");
        // Disable needs no bridge and no server.
        let plain = Endpoint {
            tls: TlsMode::Disable,
            ..endpoint
        };
        assert!(open(&plain).unwrap().is_none());
    }
}
