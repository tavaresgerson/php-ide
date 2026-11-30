//! SSH tunnels for the network drivers, through the system's OpenSSH client
//! (`ssh -N -L`), as the IDE does for Git: the user's agent, keys,
//! `~/.ssh/config` and known hosts apply, and nothing asks for a password
//! (`BatchMode=yes`).
//!
//! A data source URL asks for a tunnel with these parameters, removed before
//! the URL reaches the driver:
//!
//! - `sshhost` (required), `sshport`, `sshuser`;
//! - `sshkey`: an identity file (otherwise the agent and the default keys);
//! - `sshconfig`: an ssh config file (`-F`);
//! - `sshoption`: a raw `-o` option, repeatable (`sshoption=ProxyJump=bastion`).
//!
//! The database host and port of the URL are as seen from the SSH server.
//! The driver then connects to a free local port. PostgreSQL keeps the host
//! name for TLS (`hostaddr`); the MySQL driver cannot, so `verify-full` over a
//! tunnel is refused for MySQL (use `verify-ca`: the tunnel already
//! authenticates the SSH server).

use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::*;
use crate::tls::{TlsMode, TlsOptions};

/// How long `ssh` gets to authenticate and open the forward.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTunnelConfig {
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub identity: Option<PathBuf>,
    pub config_file: Option<PathBuf>,
    /// Raw `-o` options (`Key=Value`).
    pub options: Vec<String>,
    /// The ssh program and arguments before ours (tests replace it).
    pub program: Vec<String>,
}

impl SshTunnelConfig {
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_string(),
            port: None,
            user: None,
            identity: None,
            config_file: None,
            options: Vec::new(),
            program: vec!["ssh".into()],
        }
    }

    /// Splits a data source URL into the URL without the `ssh*` parameters
    /// and the tunnel, if one is asked for.
    pub fn from_url(url: &str) -> Result<(String, Option<SshTunnelConfig>), IdeError> {
        let Some((base, query)) = url.split_once('?') else {
            return Ok((url.to_string(), None));
        };
        let mut config: Option<SshTunnelConfig> = None;
        let mut fields: Vec<(&str, String)> = Vec::new();
        let mut kept = Vec::new();
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            if matches!(
                name,
                "sshhost" | "sshport" | "sshuser" | "sshkey" | "sshconfig" | "sshoption"
            ) {
                fields.push((name, percent_decode(value)));
            } else {
                kept.push(pair);
            }
        }
        for (name, value) in fields {
            let tunnel = config.get_or_insert_with(|| SshTunnelConfig::new(""));
            match name {
                "sshhost" => tunnel.host = value,
                "sshport" => {
                    tunnel.port = Some(value.parse().map_err(|_| {
                        tunnel_error(
                            "sshport",
                            ErrorKind::InvalidConfig,
                            format!("invalid SSH port: {value}"),
                            "use a port number such as 22",
                        )
                    })?)
                }
                "sshuser" => tunnel.user = Some(value),
                "sshkey" => tunnel.identity = Some(PathBuf::from(value)),
                "sshconfig" => tunnel.config_file = Some(PathBuf::from(value)),
                _ => tunnel.options.push(value),
            }
        }
        if config.as_ref().is_some_and(|tunnel| tunnel.host.is_empty()) {
            return Err(tunnel_error(
                "sshhost",
                ErrorKind::InvalidConfig,
                "SSH tunnel settings without sshhost",
                "set the SSH host, or remove the other ssh* settings",
            ));
        }
        let url = if kept.is_empty() {
            base.to_string()
        } else {
            format!("{base}?{}", kept.join("&"))
        };
        Ok((url, config))
    }
}

/// A running `ssh -N -L 127.0.0.1:<local>:<target>`; closed when dropped.
pub struct SshTunnel {
    child: Child,
    local_port: u16,
    log: Arc<Mutex<String>>,
}

impl SshTunnel {
    pub fn open(
        config: &SshTunnelConfig,
        target_host: &str,
        target_port: u16,
        timeout: Duration,
    ) -> Result<Self, IdeError> {
        let local_port = free_port()?;
        let target = if target_host.contains(':') {
            format!("[{}]", target_host.trim_matches(['[', ']']))
        } else {
            target_host.to_string()
        };
        let (program, prefix) = config
            .program
            .split_first()
            .expect("the ssh program is never empty");
        let mut command = Command::new(program);
        command.args(prefix);
        if let Some(file) = &config.config_file {
            command.arg("-F").arg(file);
        }
        command.args(["-N", "-T"]);
        for option in [
            "BatchMode=yes",
            "ExitOnForwardFailure=yes",
            "ConnectTimeout=10",
            "ServerAliveInterval=30",
            "ServerAliveCountMax=3",
        ]
        .iter()
        .map(|option| option.to_string())
        .chain(config.options.iter().cloned())
        {
            command.arg("-o").arg(option);
        }
        command
            .arg("-L")
            .arg(format!("127.0.0.1:{local_port}:{target}:{target_port}"));
        if let Some(port) = config.port {
            command.arg("-p").arg(port.to_string());
        }
        if let Some(user) = &config.user {
            command.arg("-l").arg(user);
        }
        if let Some(identity) = &config.identity {
            command.arg("-i").arg(identity);
        }
        command.arg("--").arg(&config.host);
        // The user's ssh, keys and ~/.ssh/config: on the host inside Flatpak.
        let mut command = phpide_core::host::on_host(command);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| {
            let (kind, action) = if error.kind() == std::io::ErrorKind::NotFound {
                (ErrorKind::SpawnFailed, "install the OpenSSH client (ssh)")
            } else {
                (ErrorKind::SpawnFailed, "check that ssh can run")
            };
            tunnel_error("spawn", kind, "could not start ssh", action)
                .with_detail(error.to_string())
        })?;
        let log = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let log = log.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut log = log.lock().unwrap();
                    log.push_str(&line);
                    log.push('\n');
                    // Keep the end: the reason is in the last lines.
                    if log.len() > 8192 {
                        let cut = log.len() - 4096;
                        let cut = (cut..log.len())
                            .find(|at| log.is_char_boundary(*at))
                            .unwrap_or(cut);
                        log.drain(..cut);
                    }
                }
            });
        }
        let mut tunnel = Self {
            child,
            local_port,
            log,
        };
        tunnel.wait_ready(timeout)?;
        Ok(tunnel)
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// `Ok` while ssh runs; the reason it stopped otherwise.
    pub fn check(&mut self) -> Result<(), IdeError> {
        match self.child.try_wait() {
            Ok(None) => Ok(()),
            _ => Err(self.failure("the SSH tunnel closed")),
        }
    }

    fn wait_ready(&mut self, timeout: Duration) -> Result<(), IdeError> {
        let address = SocketAddr::from(([127, 0, 0, 1], self.local_port));
        let started = Instant::now();
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                // Give the stderr reader a moment to collect the reason.
                std::thread::sleep(Duration::from_millis(50));
                return Err(self.failure("the SSH tunnel could not be opened"));
            }
            // ssh listens only once authenticated and forwarding.
            if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok() {
                return Ok(());
            }
            if started.elapsed() > timeout {
                let _ = self.child.kill();
                let _ = self.child.wait();
                let mut error = self.failure("the SSH tunnel did not open in time");
                error.kind = ErrorKind::Timeout;
                return Err(error);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// An error for a tunnel that stopped, classified by ssh's own message.
    fn failure(&self, message: &str) -> IdeError {
        let log = self.log.lock().unwrap().trim().to_string();
        let lower = log.to_ascii_lowercase();
        let (kind, action) = if lower.contains("host key verification failed")
            || lower.contains("no matching host key")
            || lower.contains("remote host identification has changed")
        {
            (
                ErrorKind::PermissionDenied,
                "the SSH server's key is unknown or changed: connect once with `ssh` in a terminal to check and accept it",
            )
        } else if lower.contains("permission denied") {
            (
                ErrorKind::PermissionDenied,
                "SSH login failed: load your key in ssh-agent or set the key file (password logins are not supported)",
            )
        } else if lower.contains("could not resolve")
            || lower.contains("connection refused")
            || lower.contains("timed out")
            || lower.contains("no route")
        {
            (ErrorKind::Io, "check the SSH host and port")
        } else if lower.contains("forward") || lower.contains("administratively prohibited") {
            (
                ErrorKind::PermissionDenied,
                "the SSH server does not allow port forwarding (AllowTcpForwarding)",
            )
        } else {
            (
                ErrorKind::Other,
                "check the SSH settings of the data source",
            )
        };
        tunnel_error("open", kind, message, action).with_detail(log)
    }
}

impl std::fmt::Debug for SshTunnel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshTunnel")
            .field("pid", &self.child.id())
            .field("local_port", &self.local_port)
            .finish()
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A session whose connection goes through an SSH tunnel; the tunnel lives
/// as long as the session (fields drop in order: session first).
pub struct TunneledSession {
    inner: Box<dyn DbSession>,
    _tunnel: SshTunnel,
}

impl DbSession for TunneledSession {
    fn kind(&self) -> DriverKind {
        self.inner.kind()
    }
    fn schema(&mut self) -> Result<SchemaMeta, IdeError> {
        self.inner.schema()
    }
    fn execute(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError> {
        self.inner.execute(sql, opts)
    }
    fn cancel(&self) {
        self.inner.cancel()
    }
    fn cancellation_callback(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        self.inner.cancellation_callback()
    }
    fn in_transaction(&self) -> bool {
        self.inner.in_transaction()
    }
    fn begin(&mut self) -> Result<(), IdeError> {
        self.inner.begin()
    }
    fn commit(&mut self) -> Result<(), IdeError> {
        self.inner.commit()
    }
    fn rollback(&mut self) -> Result<(), IdeError> {
        self.inner.rollback()
    }
    fn update_row(&mut self, update: &RowUpdate) -> Result<u64, IdeError> {
        self.inner.update_row(update)
    }
    fn insert_row(&mut self, insert: &RowInsert) -> Result<u64, IdeError> {
        self.inner.insert_row(insert)
    }
    fn stream(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<u64, IdeError> {
        self.inner.stream(sql, batch, sink)
    }

    fn delete_row(&mut self, delete: &RowDelete) -> Result<u64, IdeError> {
        self.inner.delete_row(delete)
    }
}

/// Opens the tunnel a data source URL asks for and returns the URL the
/// driver must use (through the local end), with the tunnel.
pub fn open_for_url(url: &str) -> Result<(String, Option<SshTunnel>), IdeError> {
    let (url, config) = SshTunnelConfig::from_url(url)?;
    let Some(config) = config else {
        return Ok((url, None));
    };
    let (kind, _) = parse_url(&url)?;
    let (host, port) = endpoint(&url, kind)?;
    if kind == DriverKind::MySql && TlsOptions::from_url(&url)?.1.mode == TlsMode::VerifyFull {
        return Err(tunnel_error(
            "tls",
            ErrorKind::InvalidConfig,
            "verify-full cannot check the MySQL server name through an SSH tunnel",
            "use sslmode=verify-ca: the tunnel already authenticates the SSH server",
        ));
    }
    let tunnel = SshTunnel::open(&config, &host, port, OPEN_TIMEOUT)?;
    let url = through(&url, kind, tunnel.local_port())?;
    Ok((url, Some(tunnel)))
}

/// Connects through the tunnel the URL asks for, if any.
pub fn connect(driver: &dyn Driver, url: &str) -> Result<Box<dyn DbSession>, IdeError> {
    let (url, tunnel) = open_for_url(url)?;
    let session = driver.connect(&url)?;
    Ok(match tunnel {
        Some(tunnel) => Box::new(TunneledSession {
            inner: session,
            _tunnel: tunnel,
        }),
        None => session,
    })
}

/// Test Connection through the tunnel the URL asks for, if any.
pub fn test(driver: &dyn Driver, url: &str) -> Result<String, IdeError> {
    let (url, _tunnel) = open_for_url(url)?;
    driver.test(&url)
}

/// Host and port of a network URL (`scheme://[user@]host[:port]/…`).
fn endpoint(url: &str, kind: DriverKind) -> Result<(String, u16), IdeError> {
    let default_port = match kind {
        DriverKind::PostgreSql => 5432,
        DriverKind::MySql => 3306,
        DriverKind::Redis => 6379,
        DriverKind::MongoDb => 27017,
        DriverKind::SqlServer => 1433,
        DriverKind::Oracle => 1521,
        DriverKind::ClickHouse => 8123,
        DriverKind::Sqlite | DriverKind::Fake => {
            return Err(tunnel_error(
                "driver",
                ErrorKind::InvalidConfig,
                "an SSH tunnel needs a network database",
                "remove the ssh* settings from this data source",
            ))
        }
    };
    let (_, authority, _) = split_authority(url);
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = if let Some(rest) = hostport.strip_prefix('[') {
        let (host, after) = rest.split_once(']').unwrap_or((rest, ""));
        (host.to_string(), after.strip_prefix(':').unwrap_or(""))
    } else {
        let (host, port) = hostport.rsplit_once(':').unwrap_or((hostport, ""));
        (host.to_string(), port)
    };
    let port = if port.is_empty() {
        default_port
    } else {
        port.parse().map_err(|_| {
            tunnel_error(
                "port",
                ErrorKind::InvalidConfig,
                format!("invalid database port: {port}"),
                "check the data source URL",
            )
        })?
    };
    if host.is_empty() {
        return Err(tunnel_error(
            "host",
            ErrorKind::InvalidConfig,
            "the data source URL has no host",
            "set the database host as seen from the SSH server",
        ));
    }
    Ok((host, port))
}

/// The URL pointed at the tunnel's local end.
fn through(url: &str, kind: DriverKind, local_port: u16) -> Result<String, IdeError> {
    let (scheme, authority, rest) = split_authority(url);
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((userinfo, hostport)) => (format!("{userinfo}@"), hostport),
        None => (String::new(), authority),
    };
    let host = if hostport.starts_with('[') {
        hostport
            .split_once(']')
            .map_or(hostport, |(host, _)| host)
            .to_string()
            + "]"
    } else {
        hostport
            .rsplit_once(':')
            .map_or(hostport, |(host, _)| host)
            .to_string()
    };
    Ok(match kind {
        // Keep the name for TLS; connect to the local end.
        DriverKind::PostgreSql | DriverKind::SqlServer | DriverKind::ClickHouse => {
            let separator = if rest.contains('?') { '&' } else { '?' };
            format!("{scheme}://{userinfo}{host}:{local_port}{rest}{separator}hostaddr=127.0.0.1")
        }
        _ => format!("{scheme}://{userinfo}127.0.0.1:{local_port}{rest}"),
    })
}

/// `(scheme, authority, path-and-query)`.
fn split_authority(url: &str) -> (&str, &str, &str) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    (scheme, &rest[..end], &rest[end..])
}

fn free_port() -> Result<u16, IdeError> {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|error| {
            tunnel_error(
                "local port",
                ErrorKind::Io,
                "no free local port for the SSH tunnel",
                "check the local network settings",
            )
            .with_detail(error.to_string())
        })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if let Some(byte) = text
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn tunnel_error(
    operation: &str,
    kind: ErrorKind,
    message: impl Into<String>,
    action: &str,
) -> IdeError {
    IdeError::new(
        Component::Db,
        format!("ssh tunnel {operation}"),
        kind,
        message,
        action,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_parameters_are_read_and_removed() {
        let (url, config) = SshTunnelConfig::from_url(
            "postgresql://db.internal:5433/app?sslmode=require&sshhost=bastion&sshport=2200\
             &sshuser=deploy&sshkey=%2Fhome%2Fme%2F.ssh%2Fid&sshoption=ProxyJump%3Djump&sshoption=Compression%3Dyes",
        )
        .unwrap();
        assert_eq!(url, "postgresql://db.internal:5433/app?sslmode=require");
        let config = config.unwrap();
        assert_eq!(config.host, "bastion");
        assert_eq!(config.port, Some(2200));
        assert_eq!(config.user.as_deref(), Some("deploy"));
        assert_eq!(config.identity, Some(PathBuf::from("/home/me/.ssh/id")));
        assert_eq!(config.options, ["ProxyJump=jump", "Compression=yes"]);
        assert_eq!(
            SshTunnelConfig::from_url("mysql://db/app?x=1").unwrap(),
            ("mysql://db/app?x=1".to_string(), None)
        );
        assert!(SshTunnelConfig::from_url("mysql://db/app?sshuser=me").is_err());
        assert!(SshTunnelConfig::from_url("mysql://db/app?sshhost=b&sshport=x").is_err());
    }

    #[test]
    fn urls_go_through_the_local_end() {
        assert_eq!(
            endpoint("postgresql://u:p@db.internal/app", DriverKind::PostgreSql).unwrap(),
            ("db.internal".to_string(), 5432)
        );
        assert_eq!(
            endpoint("mysql://u@[fd00::7]:3307/app", DriverKind::MySql).unwrap(),
            ("fd00::7".to_string(), 3307)
        );
        // PostgreSQL keeps the name (TLS) and connects to 127.0.0.1.
        assert_eq!(
            through(
                "postgresql://u:p@db.internal:5433/app?sslmode=verify-full",
                DriverKind::PostgreSql,
                41000
            )
            .unwrap(),
            "postgresql://u:p@db.internal:41000/app?sslmode=verify-full&hostaddr=127.0.0.1"
        );
        assert_eq!(
            through(
                "postgresql://db.internal/app",
                DriverKind::PostgreSql,
                41000
            )
            .unwrap(),
            "postgresql://db.internal:41000/app?hostaddr=127.0.0.1"
        );
        assert_eq!(
            through(
                "mysql://u@db.internal:3306/app?x=1",
                DriverKind::MySql,
                41000
            )
            .unwrap(),
            "mysql://u@127.0.0.1:41000/app?x=1"
        );
        assert!(endpoint("sqlite:///tmp/x.db", DriverKind::Sqlite).is_err());
    }

    #[test]
    fn mysql_verify_full_through_a_tunnel_is_refused_before_ssh_runs() {
        let error = open_for_url("mysql://db/app?sslmode=verify-full&sshhost=bastion").unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidConfig);
    }

    #[test]
    fn a_missing_ssh_program_is_reported() {
        let mut config = SshTunnelConfig::new("bastion");
        config.program = vec!["/nonexistent/ssh".into()];
        let error = SshTunnel::open(&config, "db", 5432, Duration::from_secs(5)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::SpawnFailed);
    }

    #[test]
    fn ssh_failures_are_explained() {
        // `sh -c <script> ssh <our arguments…>` stands in for ssh.
        let fake = |script: &str| {
            let mut config = SshTunnelConfig::new("bastion");
            config.program = vec!["sh".into(), "-c".into(), script.into(), "ssh".into()];
            SshTunnel::open(&config, "db", 5432, Duration::from_secs(5)).unwrap_err()
        };
        let error = fake("echo 'me@bastion: Permission denied (publickey).' >&2; exit 255");
        assert_eq!(error.kind, ErrorKind::PermissionDenied);
        assert!(error.action.contains("ssh-agent"), "{error:?}");
        assert!(error
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("Permission denied"));
        let error = fake("echo 'Host key verification failed.' >&2; exit 255");
        assert!(error.action.contains("accept"), "{error:?}");
        // Neither listens nor exits: the open times out and ssh is stopped.
        let mut config = SshTunnelConfig::new("bastion");
        config.program = vec!["sh".into(), "-c".into(), "sleep 30".into(), "ssh".into()];
        let started = Instant::now();
        let error = SshTunnel::open(&config, "db", 5432, Duration::from_millis(500)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Timeout);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// An OpenSSH server run as the current user on a free port, with
    /// throwaway host and client keys. Stopped when dropped.
    struct TestSshd {
        dir: tempfile::TempDir,
        port: u16,
        child: Child,
    }

    impl TestSshd {
        fn start() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = |name: &str| dir.path().join(name);
            for key in ["host", "client", "stranger"] {
                let status = Command::new("ssh-keygen")
                    .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                    .arg(path(key))
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            std::fs::copy(path("client.pub"), path("authorized_keys")).unwrap();
            let port = free_port().unwrap();
            std::fs::write(
                path("sshd_config"),
                format!(
                    "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
                     PidFile {}\nUsePAM no\nStrictModes no\nPasswordAuthentication no\n\
                     KbdInteractiveAuthentication no\nAllowTcpForwarding yes\nLogLevel ERROR\n",
                    path("host").display(),
                    path("authorized_keys").display(),
                    path("sshd.pid").display()
                ),
            )
            .unwrap();
            let host_key = std::fs::read_to_string(path("host.pub")).unwrap();
            let host_key: Vec<&str> = host_key.split_whitespace().take(2).collect();
            std::fs::write(
                path("known_hosts"),
                format!("[127.0.0.1]:{port} {}\n", host_key.join(" ")),
            )
            .unwrap();
            let child = Command::new("/usr/sbin/sshd")
                .args(["-D", "-e", "-f"])
                .arg(path("sshd_config"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("/usr/sbin/sshd (openssh-server)");
            let address = SocketAddr::from(([127, 0, 0, 1], port));
            let started = Instant::now();
            while TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err() {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "sshd did not start"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            Self { dir, port, child }
        }

        /// Tunnel parameters for a URL (the user's own config is ignored).
        fn params(&self, key: &str) -> String {
            let path = |name: &str| self.dir.path().join(name).display().to_string();
            format!(
                "sshhost=127.0.0.1&sshport={}&sshkey={}&sshconfig=/dev/null\
                 &sshoption=UserKnownHostsFile%3D{}&sshoption=IdentitiesOnly%3Dyes",
                self.port,
                path(key),
                path("known_hosts")
            )
        }
    }

    impl Drop for TestSshd {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn with(url: &str, params: &str) -> String {
        let separator = if url.contains('?') { '&' } else { '?' };
        format!("{url}{separator}{params}")
    }

    fn first(session: &mut Box<dyn DbSession>, sql: &str) -> String {
        match session.execute(sql, &QueryOptions::default()).unwrap() {
            ExecResult::Rows { rows, .. } => rows[0].last().unwrap().display(),
            other => panic!("{other:?}"),
        }
    }

    /// Opt-in (`PHPIDE_TEST_SSH=1`): runs an sshd of the current user, plus
    /// the servers of `scripts/db-test-servers.sh`.
    #[test]
    fn real_tunnels_when_enabled() {
        if std::env::var_os("PHPIDE_TEST_SSH").is_none() {
            eprintln!("BLOCKED: PHPIDE_TEST_SSH not set; SSH tunnels not checked");
            return;
        }
        let (Ok(pg), Ok(pg_tls), Ok(ca), Ok(my)) = (
            std::env::var("PHPIDE_TEST_POSTGRES_URL"),
            std::env::var("PHPIDE_TEST_POSTGRES_TLS_URL"),
            std::env::var("PHPIDE_TEST_TLS_CA"),
            std::env::var("PHPIDE_TEST_MYSQL_URL"),
        ) else {
            panic!("PHPIDE_TEST_SSH needs the servers of scripts/db-test-servers.sh");
        };
        let sshd = TestSshd::start();
        let ssh = sshd.params("client");
        use crate::drivers::remote;

        // PostgreSQL through the tunnel.
        let mut session = remote::connect(&with(&pg, &ssh)).unwrap();
        assert_eq!(first(&mut session, "SELECT 40 + 2"), "42");
        assert!(remote::test(&with(&pg, &ssh))
            .unwrap()
            .contains("PostgreSQL"));

        // TLS through the tunnel checks the database's own name.
        let url = with(
            &pg_tls,
            &format!("sslmode=verify-full&sslrootcert={ca}&{ssh}"),
        );
        let mut tls = remote::connect(&url).unwrap();
        assert_eq!(
            first(
                &mut tls,
                "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()"
            ),
            "true"
        );
        drop(tls);

        // MySQL through the tunnel, with a cancel that also goes through it.
        let mut mysql = remote::connect(&with(&my, &ssh)).unwrap();
        assert_eq!(first(&mut mysql, "SELECT 40 + 2"), "42");
        let interrupt = mysql.cancellation_callback().unwrap();
        let result = std::thread::scope(|scope| {
            let worker =
                scope.spawn(|| mysql.execute("SELECT SLEEP(30)", &QueryOptions::default()));
            std::thread::sleep(Duration::from_millis(300));
            interrupt();
            worker.join().unwrap()
        });
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);

        // Redis and MongoDB through the tunnel (MongoDB talks to the tunnel's
        // end, not to the members its server names).
        let (Ok(redis_url), Ok(mongo_url)) = (
            std::env::var("PHPIDE_TEST_REDIS_URL"),
            std::env::var("PHPIDE_TEST_MONGO_URL"),
        ) else {
            panic!("PHPIDE_TEST_SSH needs the servers of scripts/db-test-servers.sh");
        };
        let mut redis = crate::nosql::redis::connect(&with(&redis_url, &ssh)).unwrap();
        assert_eq!(redis.command(0, "PING", false).unwrap().0, "PONG");
        let mongo = crate::nosql::mongo::connect(&with(&mongo_url, &ssh)).unwrap();
        assert!(mongo
            .databases()
            .unwrap()
            .iter()
            .any(|db| db.name == "admin"));
        drop((redis, mongo));

        // Their TLS through the tunnel checks the server's own name too
        // (the bridge sends it, not the tunnel's 127.0.0.1).
        let (Ok(redis_tls), Ok(mongo_tls)) = (
            std::env::var("PHPIDE_TEST_REDIS_TLS_URL"),
            std::env::var("PHPIDE_TEST_MONGO_TLS_URL"),
        ) else {
            panic!("PHPIDE_TEST_SSH needs the servers of scripts/db-test-servers.sh");
        };
        let folder = std::path::Path::new(&ca).parent().unwrap();
        let full = format!("sslmode=verify-full&sslrootcert={ca}&{ssh}");
        let mut redis = crate::nosql::redis::connect(&with(&redis_tls, &full)).unwrap();
        assert_eq!(redis.command(0, "PING", false).unwrap().0, "PONG");
        let client = format!(
            "sslcert={}&sslkey={}",
            folder.join("client.crt").display(),
            folder.join("client.key").display()
        );
        let mongo =
            crate::nosql::mongo::connect(&with(&mongo_tls, &format!("{full}&{client}"))).unwrap();
        assert!(mongo.version.starts_with("MongoDB"), "{}", mongo.version);
        drop((redis, mongo));
        // By address the name does not match, through the tunnel as well.
        let by_address = with(&redis_tls.replace("localhost", "127.0.0.1"), &full);
        let error = crate::nosql::redis::connect(&by_address).err().unwrap();
        assert!(error.message.contains("not for the name"), "{error:?}");

        // The tunnel closes with its session.
        let (url, tunnel) = open_for_url(&with(&pg, &ssh)).unwrap();
        let port = tunnel.as_ref().unwrap().local_port();
        assert!(url.contains(&format!(":{port}/")), "{url}");
        drop(tunnel);
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        assert!(TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_err());

        // A key the server does not know.
        let error = remote::test(&with(&pg, &sshd.params("stranger"))).unwrap_err();
        assert_eq!(error.kind, ErrorKind::PermissionDenied, "{error:?}");
        assert!(error.action.contains("ssh-agent"), "{error:?}");

        // A server whose host key is not known.
        let unknown = sshd
            .params("client")
            .replace("known_hosts", "known_hosts.empty");
        std::fs::write(sshd.dir.path().join("known_hosts.empty"), "").unwrap();
        let error = remote::test(&with(&pg, &unknown)).unwrap_err();
        assert!(error.action.contains("accept"), "{error:?}");
        drop(session);
    }
}
