//! Data sources (Phase 15.1, D12).
//!
//! - `.phpide/datasources.json` — shareable (format 2): driver, host, port,
//!   database, driver options, TLS, SSH tunnel, color, read-only, visible
//!   schemas. Never credentials.
//! - `.phpide/datasources.local.json` — this machine only (added to
//!   `.gitignore`): the user name and the password, as plain text (D18: the
//!   same on every system; protecting the machine is the user's job). The
//!   file is 0600 on Unix. [`read_secret`] and [`write_secret`] keep the
//!   passwords there, under [`password_key`].
//!
//! The driver still receives a URL: [`DataSource::connection_url`] renders
//! the fields as one (TLS and SSH as the URL parameters `tls` and `tunnel`
//! read), and [`DataSource::apply_url`] turns a pasted URL back into fields,
//! so the dialog can edit either. Format 1 (a list of URLs with a
//! `user:password` secret) is read and migrated by
//! [`DataSourceStore::migrate_credentials`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use phpide_core::{Component, ErrorKind, IdeError};
use serde::{Deserialize, Serialize};

use crate::contracts::DriverKind;
use crate::secrets::SecretStore;

pub const SHARED_FILE: &str = ".phpide/datasources.json";
pub const LOCAL_FILE: &str = ".phpide/datasources.local.json";
const FORMAT: u32 = 2;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static WRITE_LOCK: Mutex<()> = Mutex::new(());

const PASSWORD_PREFIX: &str = "datasource-password-";

/// Secret entry holding a data source's password.
pub fn password_key(id: &str) -> String {
    format!("{PASSWORD_PREFIX}{id}")
}

/// Color of a data source, shown on its node, console tabs and grids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Violet,
    Gray,
}

impl SourceColor {
    pub const ALL: [SourceColor; 7] = [
        SourceColor::Red,
        SourceColor::Orange,
        SourceColor::Yellow,
        SourceColor::Green,
        SourceColor::Blue,
        SourceColor::Violet,
        SourceColor::Gray,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SourceColor::Red => "Red",
            SourceColor::Orange => "Orange",
            SourceColor::Yellow => "Yellow",
            SourceColor::Green => "Green",
            SourceColor::Blue => "Blue",
            SourceColor::Violet => "Violet",
            SourceColor::Gray => "Gray",
        }
    }
}

/// libpq's `sslmode`, used for both drivers (see `tls`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

impl TlsMode {
    pub const ALL: [TlsMode; 5] = [
        TlsMode::Disable,
        TlsMode::Prefer,
        TlsMode::Require,
        TlsMode::VerifyCa,
        TlsMode::VerifyFull,
    ];

    pub fn param(self) -> &'static str {
        match self {
            TlsMode::Disable => "disable",
            TlsMode::Prefer => "prefer",
            TlsMode::Require => "require",
            TlsMode::VerifyCa => "verify-ca",
            TlsMode::VerifyFull => "verify-full",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TlsMode::Disable => "Disabled",
            TlsMode::Prefer => "Prefer (default)",
            TlsMode::Require => "Require",
            TlsMode::VerifyCa => "Verify CA",
            TlsMode::VerifyFull => "Verify CA and host name",
        }
    }

    pub fn from_param(text: &str) -> Option<Self> {
        TlsMode::ALL.into_iter().find(|mode| mode.param() == text)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsSettings {
    #[serde(default)]
    pub mode: TlsMode,
    /// CA certificate (PEM) to verify the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca: Option<String>,
    /// Client certificate and key (PEM), for servers that require them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The password of an encrypted key: in the local file, next to the
    /// user and the password, never in the shared one.
    #[serde(skip)]
    pub key_password: Option<String>,
}

impl TlsSettings {
    fn is_default(&self) -> bool {
        *self == TlsSettings::default()
    }
}

/// SSH tunnel through the system `ssh` (D11).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshSettings {
    /// Host name or `~/.ssh/config` alias.
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Private key file; the agent and `~/.ssh/config` are used otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    /// Extra `-o` options.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataSource {
    pub id: String,
    pub name: String,
    pub driver: DriverKind,
    pub host: String,
    pub port: Option<u16>,
    /// Database name; for SQLite, the file (relative to the project root,
    /// or absolute).
    pub database: String,
    /// Other URL parameters, passed to the driver.
    pub options: BTreeMap<String, String>,
    pub tls: TlsSettings,
    pub ssh: Option<SshSettings>,
    pub color: Option<SourceColor>,
    /// Refuse writes (the console and the grid ask nothing, they refuse).
    pub read_only: bool,
    /// Schemas shown in the explorer; empty = every non-system schema.
    pub schemas: Vec<String>,
    /// From the local file.
    pub user: String,
    /// Format 1 secret entry (`user:password`) still to migrate.
    legacy_secret: Option<String>,
}

impl DataSource {
    pub fn new(name: &str, driver: DriverKind) -> Self {
        let sequence = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        DataSource {
            id: format!("ds-{}-{nanos}-{sequence}", std::process::id()),
            name: name.to_string(),
            driver,
            host: if driver.is_network() {
                "localhost".into()
            } else {
                String::new()
            },
            port: None,
            database: String::new(),
            options: BTreeMap::new(),
            tls: TlsSettings::default(),
            ssh: None,
            color: None,
            read_only: false,
            schemas: Vec::new(),
            user: String::new(),
            legacy_secret: None,
        }
    }

    pub fn default_port(driver: DriverKind) -> Option<u16> {
        match driver {
            DriverKind::PostgreSql => Some(5432),
            DriverKind::MySql => Some(3306),
            DriverKind::Redis => Some(6379),
            DriverKind::MongoDb => Some(27017),
            DriverKind::SqlServer => Some(1433),
            DriverKind::Oracle => Some(1521),
            DriverKind::ClickHouse => Some(8123),
            DriverKind::Sqlite | DriverKind::Fake => None,
        }
    }

    pub fn effective_port(&self) -> Option<u16> {
        self.port.or_else(|| Self::default_port(self.driver))
    }

    /// A short description for lists: `app@localhost:5432`, `var/data.db`.
    pub fn target(&self) -> String {
        if !self.driver.is_network() {
            return self.database.clone();
        }
        let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
        if self.database.is_empty() {
            format!("{}{port}", self.host)
        } else if self.driver == DriverKind::Redis {
            // Redis databases are numbers: "db3@host".
            format!("db{}@{}{port}", self.database.trim(), self.host)
        } else {
            format!("{}@{}{port}", self.database, self.host)
        }
    }

    /// Same server and database (to avoid offering a duplicate from `.env`).
    pub fn same_target(&self, other: &DataSource) -> bool {
        let host = |name: &str| match name {
            "localhost" | "127.0.0.1" | "::1" => "localhost".to_string(),
            other => other.to_ascii_lowercase(),
        };
        self.driver == other.driver
            && host(&self.host) == host(&other.host)
            && self.effective_port() == other.effective_port()
            && self.database == other.database
    }

    /// What is missing before it can connect, if anything.
    pub fn problem(&self) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some("Enter a name".into());
        }
        if self.driver.is_network() && self.host.trim().is_empty() {
            return Some("Enter the host".into());
        }
        if !self.driver.is_network() && self.database.trim().is_empty() {
            return Some("Choose the database file".into());
        }
        if self
            .ssh
            .as_ref()
            .is_some_and(|ssh| ssh.host.trim().is_empty())
        {
            return Some("Enter the SSH host".into());
        }
        None
    }

    /// The URL without credentials, as the dialog shows it.
    pub fn url(&self, root: &Path) -> String {
        self.render(root, None, false)
    }

    /// The URL the driver receives, with the user and `password`.
    pub fn connection_url(&self, root: &Path, password: Option<&str>) -> String {
        self.render(root, password, true)
    }

    fn render(&self, root: &Path, password: Option<&str>, credentials: bool) -> String {
        match self.driver {
            DriverKind::Sqlite => {
                let path = Path::new(&self.database);
                let path = if path.is_absolute() || self.database == ":memory:" {
                    path.to_path_buf()
                } else {
                    root.join(path)
                };
                format!("sqlite://{}", path.display())
            }
            DriverKind::Fake => format!("fake://{}", self.database),
            DriverKind::PostgreSql
            | DriverKind::MySql
            | DriverKind::Redis
            | DriverKind::MongoDb
            | DriverKind::SqlServer
            | DriverKind::Oracle
            | DriverKind::ClickHouse => {
                let scheme = self.driver.name();
                let userinfo = match (self.user.is_empty(), password) {
                    (true, _) => String::new(),
                    (false, Some(password)) if credentials && !password.is_empty() => format!(
                        "{}:{}@",
                        percent_encode(&self.user),
                        percent_encode(password)
                    ),
                    (false, _) => format!("{}@", percent_encode(&self.user)),
                };
                let host = if self.host.contains(':') {
                    format!("[{}]", self.host)
                } else {
                    self.host.clone()
                };
                let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
                let database = if self.database.is_empty() {
                    String::new()
                } else {
                    format!("/{}", percent_encode(&self.database))
                };
                let mut params: Vec<(String, String)> = self
                    .options
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect();
                if !self.tls.is_default() {
                    params.push(("sslmode".into(), self.tls.mode.param().into()));
                }
                for (name, value) in [
                    ("sslrootcert", &self.tls.ca),
                    ("sslcert", &self.tls.cert),
                    ("sslkey", &self.tls.key),
                ] {
                    if let Some(value) = value {
                        params.push((name.into(), value.clone()));
                    }
                }
                if let Some(key_password) = &self.tls.key_password {
                    if credentials && self.tls.key.is_some() && !key_password.is_empty() {
                        params.push(("sslpassword".into(), key_password.clone()));
                    }
                }
                if let Some(ssh) = &self.ssh {
                    params.push(("sshhost".into(), ssh.host.clone()));
                    if let Some(port) = ssh.port {
                        params.push(("sshport".into(), port.to_string()));
                    }
                    for (name, value) in [
                        ("sshuser", &ssh.user),
                        ("sshkey", &ssh.key),
                        ("sshconfig", &ssh.config),
                    ] {
                        if let Some(value) = value {
                            params.push((name.into(), value.clone()));
                        }
                    }
                    for option in &ssh.options {
                        params.push(("sshoption".into(), option.clone()));
                    }
                }
                let query = if params.is_empty() {
                    String::new()
                } else {
                    let pairs: Vec<String> = params
                        .iter()
                        .map(|(name, value)| format!("{name}={}", percent_encode(value)))
                        .collect();
                    format!("?{}", pairs.join("&"))
                };
                format!("{scheme}://{userinfo}{host}{port}{database}{query}")
            }
        }
    }

    /// Replaces the connection fields with the ones in `url`. Returns the
    /// password when the URL had one (the caller moves it to the keyring).
    pub fn apply_url(&mut self, url: &str, root: &Path) -> Result<Option<String>, IdeError> {
        let url = url.trim();
        let (scheme, rest) = url.split_once("://").ok_or_else(|| {
            invalid_url(
                "the URL has no scheme",
                "start it with postgresql://, mysql://, sqlite://, redis:// or mongodb://",
            )
        })?;
        let driver = DriverKind::from_name(&scheme.to_ascii_lowercase()).ok_or_else(|| {
            invalid_url(
                &format!("unknown driver: {scheme}"),
                "use postgresql, mysql, sqlite, redis or mongodb",
            )
        })?;
        if !driver.is_network() {
            let path = rest.split('?').next().unwrap_or(rest);
            let relative = Path::new(path)
                .strip_prefix(root)
                .ok()
                .filter(|_| !root.as_os_str().is_empty())
                .map(|relative| relative.display().to_string());
            self.driver = driver;
            self.database = relative.unwrap_or_else(|| path.to_string());
            self.host.clear();
            self.port = None;
            self.user.clear();
            return Ok(None);
        }
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (authority, database) = rest.split_once('/').unwrap_or((rest, ""));
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((userinfo, hostport)) => (Some(userinfo), hostport),
            None => (None, authority),
        };
        let (host, port) = if let Some(bracketed) = hostport.strip_prefix('[') {
            let (host, after) = bracketed.split_once(']').ok_or_else(|| {
                invalid_url("unclosed '[' in the host", "write IPv6 hosts as [::1]")
            })?;
            (host.to_string(), after.strip_prefix(':').unwrap_or(""))
        } else {
            match hostport.rsplit_once(':') {
                Some((host, port)) => (host.to_string(), port),
                None => (hostport.to_string(), ""),
            }
        };
        let port = if port.is_empty() {
            None
        } else {
            Some(port.parse::<u16>().map_err(|_| {
                invalid_url(
                    &format!("invalid port: {port}"),
                    "use a number between 1 and 65535",
                )
            })?)
        };
        let (user, password) = match userinfo {
            Some(userinfo) => match userinfo.split_once(':') {
                Some((user, password)) => (percent_decode(user), Some(percent_decode(password))),
                None => (percent_decode(userinfo), None),
            },
            None => (String::new(), None),
        };
        let mut options = BTreeMap::new();
        let mut tls = TlsSettings {
            // Not in a URL that the dialog writes: kept as it was.
            key_password: self.tls.key_password.clone(),
            ..TlsSettings::default()
        };
        let mut ssh: Option<SshSettings> = None;
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = percent_decode(value);
            match name {
                "sslmode" => {
                    tls.mode = TlsMode::from_param(&value).ok_or_else(|| {
                        invalid_url(
                            &format!("invalid sslmode: {value}"),
                            "use disable, prefer, require, verify-ca or verify-full",
                        )
                    })?
                }
                "sslrootcert" => tls.ca = Some(value),
                "sslcert" => tls.cert = Some(value),
                "sslkey" => tls.key = Some(value),
                // A secret: in the local file only (see `TlsSettings`).
                "sslpassword" => tls.key_password = Some(value),
                "sshhost" => ssh.get_or_insert_with(SshSettings::default).host = value,
                "sshport" => {
                    let port = value.parse().map_err(|_| {
                        invalid_url(&format!("invalid sshport: {value}"), "use a number")
                    })?;
                    ssh.get_or_insert_with(SshSettings::default).port = Some(port);
                }
                "sshuser" => ssh.get_or_insert_with(SshSettings::default).user = Some(value),
                "sshkey" => ssh.get_or_insert_with(SshSettings::default).key = Some(value),
                "sshconfig" => ssh.get_or_insert_with(SshSettings::default).config = Some(value),
                "sshoption" => ssh
                    .get_or_insert_with(SshSettings::default)
                    .options
                    .push(value),
                _ => {
                    options.insert(name.to_string(), value);
                }
            }
        }
        self.driver = driver;
        self.host = host;
        self.port = port;
        self.database = percent_decode(database);
        self.user = user;
        self.options = options;
        self.tls = tls;
        self.ssh = ssh;
        Ok(password)
    }
}

impl DriverKind {
    /// Connects to a server (host, port, user) rather than a file.
    pub fn is_network(self) -> bool {
        !matches!(self, DriverKind::Sqlite | DriverKind::Fake)
    }

    pub fn label(self) -> &'static str {
        match self {
            DriverKind::Sqlite => "SQLite",
            DriverKind::PostgreSql => "PostgreSQL",
            DriverKind::MySql => "MySQL / MariaDB",
            DriverKind::Redis => "Redis",
            DriverKind::MongoDb => "MongoDB",
            DriverKind::SqlServer => "SQL Server",
            DriverKind::Oracle => "Oracle",
            DriverKind::ClickHouse => "ClickHouse",
            DriverKind::Fake => "Fake",
        }
    }
}

/// The URL the driver receives, with the saved password.
pub fn connection_url(
    source: &DataSource,
    root: &Path,
    secrets: &dyn SecretStore,
) -> Result<String, IdeError> {
    let password = if source.driver.is_network() && !source.user.is_empty() {
        secrets.get(&password_key(&source.id))?
    } else {
        None
    };
    Ok(source.connection_url(root, password.as_deref()))
}

fn invalid_url(message: &str, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "datasource.url",
        ErrorKind::InvalidInput,
        message.to_string(),
        action.to_string(),
    )
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub(crate) fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |byte: u8| (byte as char).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' && at + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[at + 1]), hex(bytes[at + 2])) {
                out.push((high * 16 + low) as u8);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Files.

#[derive(Serialize, Deserialize)]
struct SharedFile {
    version: u32,
    #[serde(default)]
    sources: Vec<SharedSource>,
}

#[derive(Serialize, Deserialize)]
struct SharedSource {
    id: String,
    name: String,
    driver: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    database: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    options: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "TlsSettings::is_default")]
    tls: TlsSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ssh: Option<SshSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<SourceColor>,
    #[serde(default, skip_serializing_if = "is_false")]
    read_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    schemas: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Default, Serialize, Deserialize)]
struct LocalFile {
    version: u32,
    #[serde(default)]
    sources: BTreeMap<String, LocalSource>,
    /// Other secrets, by key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    secrets: BTreeMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
struct LocalSource {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    /// The password of the TLS client key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_secret: Option<String>,
}

impl LocalSource {
    fn is_empty(&self) -> bool {
        self.user.is_empty()
            && self.password.is_none()
            && self.key_password.is_none()
            && self.legacy_secret.is_none()
    }
}

/// Format 1: a list of URLs with a secret entry holding `user:password`.
#[derive(Deserialize)]
struct LegacySource {
    id: String,
    name: String,
    driver: String,
    url: String,
    #[serde(default)]
    secret_ref: Option<String>,
}

pub struct DataSourceStore {
    root: PathBuf,
    pub list: Vec<DataSource>,
    /// The files could not be read; saving is blocked so nothing is lost.
    pub load_error: Option<String>,
}

impl DataSourceStore {
    pub fn for_project(root: &Path) -> Self {
        match read_files(root) {
            Ok(list) => DataSourceStore {
                root: root.to_path_buf(),
                list,
                load_error: None,
            },
            Err(error) => DataSourceStore {
                root: root.to_path_buf(),
                list: Vec::new(),
                load_error: Some(error.message),
            },
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn find(&self, id: &str) -> Option<&DataSource> {
        self.list.iter().find(|source| source.id == id)
    }

    /// Adds or replaces `source`. The files are read again first, so another
    /// window's changes are kept.
    pub fn save(&mut self, source: DataSource) -> Result<(), IdeError> {
        if let Some(problem) = source.problem() {
            return Err(IdeError::new(
                Component::Db,
                "datasource.save",
                ErrorKind::InvalidInput,
                problem,
                "complete the data source and save again",
            ));
        }
        self.update(
            |list| match list.iter_mut().find(|item| item.id == source.id) {
                Some(existing) => *existing = source,
                None => list.push(source),
            },
        )
    }

    pub fn remove(&mut self, id: &str) -> Result<(), IdeError> {
        self.update(|list| list.retain(|item| item.id != id))
    }

    fn update(&mut self, change: impl FnOnce(&mut Vec<DataSource>)) -> Result<(), IdeError> {
        if let Some(error) = &self.load_error {
            return Err(IdeError::new(
                Component::Db,
                "datasource.save",
                ErrorKind::InvalidConfig,
                "the data source files could not be read; saving is blocked",
                format!("fix {SHARED_FILE} by hand, then reopen the project"),
            )
            .with_detail(error.clone()));
        }
        let _guard = WRITE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut current = read_files(&self.root)?;
        change(&mut current);
        write_files(&self.root, &current)?;
        self.list = current;
        Ok(())
    }

    /// Whether format 1 credentials are waiting to be moved.
    pub fn needs_credential_migration(&self) -> bool {
        self.list
            .iter()
            .any(|source| source.legacy_secret.is_some())
    }

    /// Moves format 1 credentials (`user:password` in one secret entry)
    /// into the user name and the password entry. Old entries are deleted
    /// only after the files are written.
    pub fn migrate_credentials(
        &mut self,
        secrets: &mut dyn SecretStore,
    ) -> Result<usize, IdeError> {
        if !self.needs_credential_migration() {
            return Ok(0);
        }
        let mut moved = Vec::new();
        let mut changed = self.list.clone();
        for source in &mut changed {
            let Some(old) = source.legacy_secret.take() else {
                continue;
            };
            if let Some(credential) = secrets.get(&old)? {
                let (user, password) = credential
                    .split_once(':')
                    .unwrap_or((credential.as_str(), ""));
                if source.user.is_empty() {
                    source.user = user.to_string();
                }
                if !password.is_empty() {
                    secrets.set(&password_key(&source.id), password)?;
                }
            }
            moved.push(old);
        }
        let ids: BTreeMap<String, DataSource> = changed
            .into_iter()
            .map(|source| (source.id.clone(), source))
            .collect();
        self.update(|list| {
            for source in list.iter_mut() {
                if let Some(migrated) = ids.get(&source.id) {
                    source.user.clone_from(&migrated.user);
                    source.legacy_secret = None;
                }
            }
        })?;
        for old in &moved {
            let _ = secrets.delete(old);
        }
        Ok(moved.len())
    }
}

fn io_error(operation: &'static str, path: &Path, error: std::io::Error) -> IdeError {
    IdeError::new(
        Component::Db,
        operation,
        ErrorKind::Io,
        format!("could not access {}", path.display()),
        "check the permissions of the .phpide folder",
    )
    .with_detail(error.to_string())
}

fn parse_error(path: &Path, detail: String) -> IdeError {
    IdeError::new(
        Component::Db,
        "datasource.parse",
        ErrorKind::InvalidConfig,
        format!("{} is not valid", path.display()),
        "fix the file by hand; nothing was overwritten",
    )
    .with_detail(detail)
}

fn read_text(path: &Path) -> Result<Option<String>, IdeError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error("datasource.read", path, error)),
    }
}

fn read_files(root: &Path) -> Result<Vec<DataSource>, IdeError> {
    let shared_path = root.join(SHARED_FILE);
    let mut list = Vec::new();
    if let Some(text) = read_text(&shared_path)? {
        let json: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| parse_error(&shared_path, error.to_string()))?;
        if json.is_array() {
            let legacy: Vec<LegacySource> = serde_json::from_value(json)
                .map_err(|error| parse_error(&shared_path, error.to_string()))?;
            for old in legacy {
                let driver = DriverKind::from_name(&old.driver).ok_or_else(|| {
                    parse_error(&shared_path, format!("unknown driver {}", old.driver))
                })?;
                let mut source = DataSource::new(&old.name, driver);
                source.id = old.id;
                source
                    .apply_url(&old.url, root)
                    .map_err(|error| parse_error(&shared_path, error.message))?;
                source.legacy_secret = old.secret_ref;
                list.push(source);
            }
        } else {
            let file: SharedFile = serde_json::from_value(json)
                .map_err(|error| parse_error(&shared_path, error.to_string()))?;
            if file.version > FORMAT {
                return Err(parse_error(
                    &shared_path,
                    format!("format {} was written by a newer PHP IDE", file.version),
                ));
            }
            for shared in file.sources {
                let driver = DriverKind::from_name(&shared.driver).ok_or_else(|| {
                    parse_error(&shared_path, format!("unknown driver {}", shared.driver))
                })?;
                list.push(DataSource {
                    id: shared.id,
                    name: shared.name,
                    driver,
                    host: shared.host,
                    port: shared.port,
                    database: shared.database,
                    options: shared.options,
                    tls: shared.tls,
                    ssh: shared.ssh,
                    color: shared.color,
                    read_only: shared.read_only,
                    schemas: shared.schemas,
                    user: String::new(),
                    legacy_secret: None,
                });
            }
        }
    }
    let local_path = root.join(LOCAL_FILE);
    if let Some(text) = read_text(&local_path)? {
        let local: LocalFile = serde_json::from_str(&text)
            .map_err(|error| parse_error(&local_path, error.to_string()))?;
        for source in &mut list {
            if let Some(entry) = local.sources.get(&source.id) {
                source.user.clone_from(&entry.user);
                source.tls.key_password.clone_from(&entry.key_password);
                if entry.legacy_secret.is_some() {
                    source.legacy_secret.clone_from(&entry.legacy_secret);
                }
            }
        }
    }
    Ok(list)
}

fn read_local(root: &Path) -> Result<LocalFile, IdeError> {
    let path = root.join(LOCAL_FILE);
    match read_text(&path)? {
        Some(text) => {
            serde_json::from_str(&text).map_err(|error| parse_error(&path, error.to_string()))
        }
        None => Ok(LocalFile::default()),
    }
}

/// Writes the local file: added to `.gitignore` first, 0600 on Unix.
fn write_local(root: &Path, local: &LocalFile) -> Result<(), IdeError> {
    let path = root.join(LOCAL_FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| io_error("datasource.mkdir", dir, error))?;
    }
    ensure_local_file_ignored(root)
        .map_err(|error| io_error("datasource.gitignore", &root.join(".gitignore"), error))?;
    phpide_core::fsutil::write_atomic(&path, pretty(local).as_bytes())
        .map_err(|error| io_error("datasource.write", &path, error))?;
    owner_only(&path).map_err(|error| io_error("datasource.chmod", &path, error))
}

#[cfg(unix)]
fn owner_only(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn owner_only(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// A secret kept in the project's local file: a data source's password
/// (under [`password_key`]) or another value.
pub fn read_secret(root: &Path, key: &str) -> Result<Option<String>, IdeError> {
    let local = read_local(root)?;
    Ok(match key.strip_prefix(PASSWORD_PREFIX) {
        Some(id) => local
            .sources
            .get(id)
            .and_then(|entry| entry.password.clone()),
        None => local.secrets.get(key).cloned(),
    })
}

/// Saves (`Some`) or removes (`None`) a secret in the project's local file.
/// The file is read again first, so other windows' changes are kept.
pub fn write_secret(root: &Path, key: &str, value: Option<&str>) -> Result<(), IdeError> {
    let _guard = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut local = read_local(root)?;
    let changed = match (key.strip_prefix(PASSWORD_PREFIX), value) {
        (Some(id), Some(value)) => {
            let entry = local.sources.entry(id.to_string()).or_default();
            entry.password.replace(value.to_string()).as_deref() != Some(value)
        }
        (Some(id), None) => {
            let removed = local
                .sources
                .get_mut(id)
                .is_some_and(|entry| entry.password.take().is_some());
            if local.sources.get(id).is_some_and(LocalSource::is_empty) {
                local.sources.remove(id);
            }
            removed
        }
        (None, Some(value)) => {
            local
                .secrets
                .insert(key.to_string(), value.to_string())
                .as_deref()
                != Some(value)
        }
        (None, None) => local.secrets.remove(key).is_some(),
    };
    if !changed {
        return Ok(());
    }
    local.version = FORMAT;
    write_local(root, &local)
}

fn write_files(root: &Path, list: &[DataSource]) -> Result<(), IdeError> {
    let shared = SharedFile {
        version: FORMAT,
        sources: list
            .iter()
            .map(|source| SharedSource {
                id: source.id.clone(),
                name: source.name.clone(),
                driver: source.driver.name().to_string(),
                host: source.host.clone(),
                port: source.port,
                database: source.database.clone(),
                options: source.options.clone(),
                tls: source.tls.clone(),
                ssh: source.ssh.clone(),
                color: source.color,
                read_only: source.read_only,
                schemas: source.schemas.clone(),
            })
            .collect(),
    };
    // Passwords and other secrets are kept; a removed source's go with it.
    let previous = read_local(root)?;
    let local = LocalFile {
        version: FORMAT,
        sources: list
            .iter()
            .map(|source| {
                (
                    source.id.clone(),
                    LocalSource {
                        user: source.user.clone(),
                        password: previous
                            .sources
                            .get(&source.id)
                            .and_then(|entry| entry.password.clone()),
                        key_password: source
                            .tls
                            .key_password
                            .clone()
                            .filter(|password| !password.is_empty()),
                        legacy_secret: source.legacy_secret.clone(),
                    },
                )
            })
            .filter(|(_, entry)| !entry.is_empty())
            .collect(),
        secrets: previous.secrets,
    };
    let shared_path = root.join(SHARED_FILE);
    let local_path = root.join(LOCAL_FILE);
    if let Some(dir) = shared_path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| io_error("datasource.mkdir", dir, error))?;
    }
    // The local file first: a crash between the two writes must not leave a
    // shared file without the user it needs.
    if !local.sources.is_empty() || !local.secrets.is_empty() || local_path.exists() {
        write_local(root, &local)?;
    }
    phpide_core::fsutil::write_atomic(&shared_path, pretty(&shared).as_bytes())
        .map_err(|error| io_error("datasource.write", &shared_path, error))
}

fn pretty<T: Serialize>(value: &T) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

/// Adds the local file to the project's `.gitignore` (Git projects only).
/// Returns whether the file changed.
pub fn ensure_local_file_ignored(root: &Path) -> std::io::Result<bool> {
    let path = root.join(".gitignore");
    if !root.join(".git").exists() && !path.exists() {
        return Ok(false);
    }
    let current = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let covered = current.lines().map(str::trim).any(|line| {
        matches!(
            line,
            ".phpide" | ".phpide/" | "/.phpide" | "/.phpide/" | ".phpide/*" | "/.phpide/*"
        ) || line.trim_start_matches('/') == LOCAL_FILE
    });
    if covered {
        return Ok(false);
    }
    let mut text = current;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("# PHP IDE: data source users and passwords (this machine only)\n");
    text.push_str(&format!("/{LOCAL_FILE}\n"));
    phpide_core::fsutil::write_atomic(&path, text.as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::SessionOnly;

    fn root() -> PathBuf {
        PathBuf::from("/work/app")
    }

    #[test]
    fn urls_and_fields_round_trip() {
        let mut source = DataSource::new("prod", DriverKind::PostgreSql);
        let url = "postgresql://app%20user:s3cr%40t@db.example.com:6432/app%2Fmain\
                   ?application_name=phpide&sslmode=verify-full&sslrootcert=%2Fetc%2Fca.pem\
                   &sshhost=bastion&sshport=2222&sshuser=deploy&sshoption=ServerAliveInterval%3D30";
        let password = source.apply_url(url, &root()).unwrap();
        assert_eq!(password.as_deref(), Some("s3cr@t"));
        assert_eq!(
            (
                source.host.as_str(),
                source.port,
                source.database.as_str(),
                source.user.as_str()
            ),
            ("db.example.com", Some(6432), "app/main", "app user")
        );
        assert_eq!(source.options["application_name"], "phpide");
        assert_eq!(source.tls.mode, TlsMode::VerifyFull);
        assert_eq!(source.tls.ca.as_deref(), Some("/etc/ca.pem"));
        let ssh = source.ssh.clone().unwrap();
        assert_eq!(
            (
                ssh.host.as_str(),
                ssh.port,
                ssh.user.as_deref(),
                ssh.options.as_slice()
            ),
            (
                "bastion",
                Some(2222),
                Some("deploy"),
                &["ServerAliveInterval=30".to_string()][..]
            )
        );

        // The display URL has the user but never the password.
        let shown = source.url(&root());
        assert!(
            shown.starts_with("postgresql://app%20user@db.example.com:6432/app%2Fmain?"),
            "{shown}"
        );
        assert!(!shown.contains("s3cr"));
        let connect = source.connection_url(&root(), Some("p@ss:w/rd"));
        assert!(
            connect.starts_with("postgresql://app%20user:p%40ss%3Aw%2Frd@db.example.com:6432/"),
            "{connect}"
        );
        // TLS and tunnel read the same parameters back.
        let (_, tls) = crate::tls::TlsOptions::from_url(&connect).unwrap();
        let (base, tunnel) = crate::tunnel::SshTunnelConfig::from_url(&connect).unwrap();
        assert!(format!("{tls:?}").contains("/etc/ca.pem"), "{tls:?}");
        assert_eq!(tunnel.unwrap().host, "bastion");
        assert!(base.contains("application_name=phpide"), "{base}");

        // Applying the rendered URL gives the same fields.
        let mut again = DataSource::new("again", DriverKind::Sqlite);
        again.apply_url(&connect, &root()).unwrap();
        assert_eq!(
            (
                again.driver,
                again.host,
                again.port,
                again.database,
                again.options,
                again.tls,
                again.ssh
            ),
            (
                source.driver,
                source.host.clone(),
                source.port,
                source.database.clone(),
                source.options.clone(),
                source.tls.clone(),
                source.ssh.clone()
            )
        );

        let mut mysql = DataSource::new("my", DriverKind::MySql);
        assert_eq!(
            mysql
                .apply_url("mysql://root@[::1]:3307/shop", &root())
                .unwrap(),
            None
        );
        assert_eq!((mysql.host.as_str(), mysql.port), ("::1", Some(3307)));
        assert_eq!(mysql.url(&root()), "mysql://root@[::1]:3307/shop");
        assert!(mysql.apply_url("mysql://h:99999/x", &root()).is_err());
        assert!(mysql.apply_url("db2://h/x", &root()).is_err());

        let mut file = DataSource::new("local", DriverKind::Sqlite);
        file.apply_url("sqlite:///work/app/database/database.sqlite", &root())
            .unwrap();
        assert_eq!(file.database, "database/database.sqlite");
        assert_eq!(
            file.url(&root()),
            "sqlite:///work/app/database/database.sqlite"
        );
        file.apply_url("sqlite:///tmp/other.db", &root()).unwrap();
        assert_eq!(file.database, "/tmp/other.db");
    }

    #[test]
    fn problems_and_targets() {
        let mut source = DataSource::new("", DriverKind::PostgreSql);
        assert_eq!(source.problem().as_deref(), Some("Enter a name"));
        source.name = "app".into();
        source.database = "app".into();
        assert_eq!(source.problem(), None);
        assert_eq!(source.target(), "app@localhost");
        let mut other = source.clone();
        other.host = "127.0.0.1".into();
        other.port = Some(5432);
        assert!(source.same_target(&other));
        other.database = "other".into();
        assert!(!source.same_target(&other));
        source.ssh = Some(SshSettings::default());
        assert_eq!(source.problem().as_deref(), Some("Enter the SSH host"));
        let sqlite = DataSource::new("file", DriverKind::Sqlite);
        assert_eq!(
            sqlite.problem().as_deref(),
            Some("Choose the database file")
        );
    }

    #[test]
    fn store_keeps_users_local_and_merges_two_windows() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let mut first = DataSourceStore::for_project(dir.path());
        let mut second = DataSourceStore::for_project(dir.path());
        let mut pg = DataSource::new("pg", DriverKind::PostgreSql);
        pg.database = "app".into();
        pg.user = "alice".into();
        pg.color = Some(SourceColor::Green);
        pg.read_only = true;
        let mut lite = DataSource::new("lite", DriverKind::Sqlite);
        lite.database = "var/data.db".into();
        first.save(pg.clone()).unwrap();
        second.save(lite.clone()).unwrap();

        let shared = std::fs::read_to_string(dir.path().join(SHARED_FILE)).unwrap();
        assert!(shared.contains("\"version\": 2"), "{shared}");
        assert!(!shared.contains("alice"), "{shared}");
        assert!(shared.contains("\"color\": \"green\"") && shared.contains("\"read_only\": true"));
        let local = std::fs::read_to_string(dir.path().join(LOCAL_FILE)).unwrap();
        assert!(local.contains("alice"), "{local}");
        let ignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(
            ignore.contains("/.phpide/datasources.local.json"),
            "{ignore}"
        );
        assert!(
            !ensure_local_file_ignored(dir.path()).unwrap(),
            "added once"
        );

        let reloaded = DataSourceStore::for_project(dir.path());
        assert_eq!(reloaded.list.len(), 2);
        assert_eq!(reloaded.find(&pg.id), Some(&pg));
        assert_eq!(reloaded.find(&lite.id), Some(&lite));

        first.remove(&pg.id).unwrap();
        let reloaded = DataSourceStore::for_project(dir.path());
        assert_eq!(reloaded.list, vec![lite]);

        let mut nameless = DataSource::new(" ", DriverKind::Sqlite);
        nameless.database = "x.db".into();
        assert!(first.save(nameless).is_err());
    }

    #[test]
    fn unreadable_or_newer_files_block_saving() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".phpide")).unwrap();
        let shared = dir.path().join(SHARED_FILE);
        for text in ["{not json", "{\"version\": 3, \"sources\": []}"] {
            std::fs::write(&shared, text).unwrap();
            let mut store = DataSourceStore::for_project(dir.path());
            assert!(store.load_error.is_some(), "{text}");
            let mut source = DataSource::new("x", DriverKind::Sqlite);
            source.database = "x.db".into();
            assert!(store.save(source).is_err());
            assert_eq!(std::fs::read_to_string(&shared).unwrap(), text, "untouched");
        }
    }

    #[test]
    fn format_1_is_read_and_its_credentials_move_to_the_new_keys() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".phpide")).unwrap();
        std::fs::write(
            dir.path().join(SHARED_FILE),
            r#"[
                {"id": "ds-1", "name": "pg", "driver": "postgresql",
                 "url": "postgresql://db:5433/app?sslmode=require", "secret_ref": "datasource-ds-1"},
                {"id": "ds-2", "name": "lite", "driver": "sqlite", "url": "sqlite://:memory:"}
            ]"#,
        )
        .unwrap();
        let mut store = DataSourceStore::for_project(dir.path());
        assert!(store.load_error.is_none(), "{:?}", store.load_error);
        let pg = store.find("ds-1").unwrap().clone();
        assert_eq!(
            (pg.host.as_str(), pg.port, pg.database.as_str()),
            ("db", Some(5433), "app")
        );
        assert_eq!(pg.tls.mode, TlsMode::Require);
        assert!(store.needs_credential_migration());

        let mut secrets = SessionOnly::default();
        secrets.set("datasource-ds-1", "bob:pa:ss").unwrap();
        assert_eq!(store.migrate_credentials(&mut secrets).unwrap(), 1);
        assert!(!store.needs_credential_migration());
        assert_eq!(store.find("ds-1").unwrap().user, "bob");
        assert_eq!(
            secrets.get(&password_key("ds-1")).unwrap().as_deref(),
            Some("pa:ss")
        );
        assert_eq!(secrets.get("datasource-ds-1").unwrap(), None);
        assert_eq!(
            connection_url(store.find("ds-1").unwrap(), dir.path(), &secrets).unwrap(),
            "postgresql://bob:pa%3Ass@db:5433/app?sslmode=require"
        );

        let reloaded = DataSourceStore::for_project(dir.path());
        assert!(!reloaded.needs_credential_migration());
        assert_eq!(reloaded.find("ds-1").unwrap().user, "bob");
        let shared = std::fs::read_to_string(dir.path().join(SHARED_FILE)).unwrap();
        assert!(
            shared.contains("\"version\": 2") && !shared.contains("bob"),
            "{shared}"
        );
    }

    #[test]
    fn a_save_before_the_keyring_opens_keeps_the_pending_migration() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".phpide")).unwrap();
        std::fs::write(
            dir.path().join(SHARED_FILE),
            r#"[{"id": "ds-1", "name": "pg", "driver": "postgresql", "url": "postgresql://db/app", "secret_ref": "old"}]"#,
        )
        .unwrap();
        let mut store = DataSourceStore::for_project(dir.path());
        let mut other = DataSource::new("lite", DriverKind::Sqlite);
        other.database = "x.db".into();
        store.save(other).unwrap();
        let mut reloaded = DataSourceStore::for_project(dir.path());
        assert!(reloaded.needs_credential_migration());
        let mut secrets = SessionOnly::default();
        secrets.set("old", "carol:pw").unwrap();
        reloaded.migrate_credentials(&mut secrets).unwrap();
        assert_eq!(reloaded.find("ds-1").unwrap().user, "carol");
    }

    #[test]
    fn passwords_live_in_the_local_file_next_to_the_user() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let mut store = DataSourceStore::for_project(dir.path());
        let mut pg = DataSource::new("pg", DriverKind::PostgreSql);
        pg.database = "app".into();
        pg.user = "alice".into();
        store.save(pg.clone()).unwrap();
        let mut secrets = crate::secrets::ProjectSecrets::new(dir.path());
        let key = password_key(&pg.id);
        secrets.set(&key, "s3cr@t:pw").unwrap();
        assert_eq!(secrets.get(&key).unwrap().as_deref(), Some("s3cr@t:pw"));
        assert_eq!(
            connection_url(&pg, dir.path(), &secrets).unwrap(),
            "postgresql://alice:s3cr%40t%3Apw@localhost/app"
        );
        let shared = std::fs::read_to_string(dir.path().join(SHARED_FILE)).unwrap();
        assert!(
            !shared.contains("s3cr") && !shared.contains("alice"),
            "{shared}"
        );
        let local_path = dir.path().join(LOCAL_FILE);
        let local = std::fs::read_to_string(&local_path).unwrap();
        assert!(local.contains("\"password\": \"s3cr@t:pw\""), "{local}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&local_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let ignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(
            ignore.contains("/.phpide/datasources.local.json"),
            "{ignore}"
        );

        // The password of an encrypted client key: local file and the
        // connection URL only, never the shared file nor the shown URL.
        pg.tls.key = Some("/keys/client.key".into());
        pg.tls.key_password = Some("k3y pass".into());
        store.save(pg.clone()).unwrap();
        let shared = std::fs::read_to_string(dir.path().join(SHARED_FILE)).unwrap();
        assert!(!shared.contains("k3y"), "{shared}");
        let local = std::fs::read_to_string(dir.path().join(LOCAL_FILE)).unwrap();
        assert!(local.contains("\"key_password\": \"k3y pass\""), "{local}");
        let reloaded = DataSourceStore::for_project(dir.path());
        let again = reloaded.find(&pg.id).unwrap();
        assert_eq!(again.tls.key_password.as_deref(), Some("k3y pass"));
        assert!(!again.url(dir.path()).contains("sslpassword"));
        assert!(connection_url(again, dir.path(), &secrets)
            .unwrap()
            .contains("sslpassword=k3y%20pass"));
        pg.tls = TlsSettings::default();
        store.save(pg.clone()).unwrap();

        // Saving the data source again (another window, too) keeps it.
        pg.color = Some(SourceColor::Red);
        DataSourceStore::for_project(dir.path())
            .save(pg.clone())
            .unwrap();
        assert_eq!(secrets.get(&key).unwrap().as_deref(), Some("s3cr@t:pw"));
        // Other keys, and removal.
        secrets.set("http-token", "abc").unwrap();
        assert_eq!(secrets.get("http-token").unwrap().as_deref(), Some("abc"));
        secrets.delete(&key).unwrap();
        assert_eq!(secrets.get(&key).unwrap(), None);
        assert_eq!(store.find(&pg.id).map(|s| s.user.as_str()), Some("alice"));
        secrets.set(&key, "again").unwrap();
        // Removing the data source takes its password with it.
        store.remove(&pg.id).unwrap();
        assert_eq!(secrets.get(&key).unwrap(), None);
        let local = std::fs::read_to_string(&local_path).unwrap();
        assert!(
            !local.contains("again") && local.contains("http-token"),
            "{local}"
        );
        // A secret that is not there changes nothing.
        let before = std::fs::metadata(&local_path).unwrap().modified().unwrap();
        secrets.delete("missing").unwrap();
        assert_eq!(
            std::fs::metadata(&local_path).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn missing_password_connects_with_the_user_only() {
        let mut source = DataSource::new("my", DriverKind::MySql);
        source.user = "root".into();
        source.database = "shop".into();
        let secrets = SessionOnly::default();
        assert_eq!(
            connection_url(&source, &root(), &secrets).unwrap(),
            "mysql://root@localhost/shop"
        );
    }
}
