//! Dump and restore with the database's own tools (18.3, D11): `pg_dump`,
//! `pg_restore` and `psql`; `mysqldump`/`mariadb-dump` and `mysql`/
//! `mariadb`. They are looked up on the `PATH` or in a folder the user
//! chooses (several PostgreSQL versions often sit side by side), and run on
//! the host when the IDE is a Flatpak (`phpide_core::host`).
//!
//! The password goes in a file only the user can read — never on the
//! command line or in the environment, which other users can see — and the
//! file is removed when the tool ends ([`SecretFile`]).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::{DbSession, DriverKind, ExecResult, QueryOptions};
use crate::datasource::TlsMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    PgDump,
    PgRestore,
    Psql,
    MysqlDump,
    MysqlClient,
}

impl Tool {
    /// Program names, the preferred first.
    pub fn names(self, mariadb: bool) -> &'static [&'static str] {
        match self {
            Tool::PgDump => &["pg_dump"],
            Tool::PgRestore => &["pg_restore"],
            Tool::Psql => &["psql"],
            Tool::MysqlDump if mariadb => &["mariadb-dump", "mysqldump"],
            Tool::MysqlDump => &["mysqldump", "mariadb-dump"],
            Tool::MysqlClient if mariadb => &["mariadb", "mysql"],
            Tool::MysqlClient => &["mysql", "mariadb"],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tool::PgDump => "pg_dump",
            Tool::PgRestore => "pg_restore",
            Tool::Psql => "psql",
            Tool::MysqlDump => "mysqldump",
            Tool::MysqlClient => "mysql",
        }
    }

    /// The tool that dumps a database of `kind`.
    pub fn dump(kind: DriverKind) -> Option<Tool> {
        match kind {
            DriverKind::PostgreSql => Some(Tool::PgDump),
            DriverKind::MySql => Some(Tool::MysqlDump),
            _ => None,
        }
    }

    /// The tool that restores `file` into a database of `kind`: a
    /// PostgreSQL custom-format archive needs `pg_restore`, a script `psql`.
    pub fn restore(kind: DriverKind, file: &Path) -> Option<Tool> {
        match kind {
            DriverKind::PostgreSql if is_pg_archive(file) => Some(Tool::PgRestore),
            DriverKind::PostgreSql => Some(Tool::Psql),
            DriverKind::MySql => Some(Tool::MysqlClient),
            _ => None,
        }
    }
}

/// A `pg_dump` custom-format archive (it starts with `PGDMP`).
pub fn is_pg_archive(file: &Path) -> bool {
    let mut head = [0u8; 5];
    std::fs::File::open(file)
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok()
        && &head == b"PGDMP"
}

fn tool_error(operation: &str, message: impl Into<String>, hint: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        operation.to_string(),
        ErrorKind::InvalidInput,
        message,
        hint,
    )
}

/// A tool found, with its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub tool: Tool,
    pub path: PathBuf,
    /// (major, minor) of the database it comes with.
    pub version: Option<(u32, u32)>,
    /// It comes with MariaDB.
    pub mariadb: bool,
    /// The first line of `--version`.
    pub version_text: String,
}

/// The tool in `folder` (when given) or on the `PATH`, with its version.
pub fn find(tool: Tool, folder: Option<&Path>, mariadb_server: bool) -> Option<Found> {
    for name in tool.names(mariadb_server) {
        let path = match folder {
            Some(folder) => {
                let path = folder.join(name);
                phpide_core::host::is_executable(&path).then_some(path)
            }
            None => phpide_core::host::which(name),
        };
        let Some(path) = path else {
            continue;
        };
        let text = version_output(&path);
        let first = text.lines().next().unwrap_or("").trim().to_string();
        return Some(Found {
            tool,
            version: parse_version(&text),
            mariadb: text.contains("MariaDB") || name.starts_with("mariadb"),
            version_text: first,
            path,
        });
    }
    None
}

/// `program --version`, given 10 seconds.
fn version_output(program: &Path) -> String {
    let mut command = Command::new(program);
    command.arg("--version");
    let mut command = phpide_core::host::on_host(command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return String::new();
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return String::new();
            }
        }
    }
    let mut text = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut text);
    }
    text
}

fn major_minor(word: &str) -> Option<(u32, u32)> {
    let mut parts = word
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// (major, minor) in a tool's or server's version text: `pg_dump
/// (PostgreSQL) 16.15`, `mysqldump  Ver 8.0.46-0ubuntu…`, `mariadb-dump from
/// 11.4.5-MariaDB, client 10.19`, `mysql Ver 15.1 Distrib 10.11.6-MariaDB`,
/// `17.2 (Debian 17.2-1)`.
pub fn parse_version(text: &str) -> Option<(u32, u32)> {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    if let Some(word) = words.iter().find(|word| word.contains("-MariaDB")) {
        return major_minor(word);
    }
    words
        .iter()
        .find(|word| word.chars().next().is_some_and(|c| c.is_ascii_digit()) && word.contains('.'))
        .and_then(|word| major_minor(word))
}

/// The server's version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerVersion {
    pub major: u32,
    pub minor: u32,
    pub mariadb: bool,
    pub text: String,
}

pub fn server_version(session: &mut dyn DbSession) -> Result<ServerVersion, IdeError> {
    let sql = match session.kind() {
        DriverKind::PostgreSql => "SHOW server_version",
        DriverKind::MySql => "SELECT VERSION()",
        _ => {
            return Err(tool_error(
                "tools.version",
                "this database has no dump tools",
                "use an export instead",
            ))
        }
    };
    let text = match session.execute(sql, &QueryOptions::default())? {
        ExecResult::Rows { rows, .. } => rows
            .first()
            .and_then(|row| row.first())
            .map(|value| value.display())
            .unwrap_or_default(),
        _ => String::new(),
    };
    let (major, minor) = parse_version(&text).ok_or_else(|| {
        tool_error(
            "tools.version",
            format!("unknown server version: {text}"),
            "check the connection",
        )
    })?;
    Ok(ServerVersion {
        major,
        minor,
        mariadb: text.contains("MariaDB"),
        text,
    })
}

/// Why the tool may not work with the server, if it may not.
pub fn version_problem(found: &Found, server: &ServerVersion) -> Option<String> {
    let name = found
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| found.tool.label().into());
    let (major, minor) = found.version?;
    match found.tool {
        Tool::PgDump if major < server.major => Some(format!(
            "{name} {major} cannot dump a PostgreSQL {} server: choose the folder of the client tools {} or newer",
            server.major, server.major
        )),
        Tool::PgRestore | Tool::Psql if major < server.major => Some(format!(
            "{name} {major} is older than the PostgreSQL {} server: it may not restore everything; prefer the client tools {}",
            server.major, server.major
        )),
        Tool::MysqlDump | Tool::MysqlClient if found.mariadb != server.mariadb => Some(format!(
            "{name} comes with {} and the server is {}: it mostly works (column statistics are left out), but the {} tools are better",
            if found.mariadb { "MariaDB" } else { "MySQL" },
            if server.mariadb { "MariaDB" } else { "MySQL" },
            if server.mariadb { "MariaDB" } else { "MySQL" },
        )),
        Tool::MysqlDump | Tool::MysqlClient if (major, minor) < (server.major, server.minor) => Some(format!(
            "{name} {major}.{minor} is older than the server ({}.{}): prefer tools of the server's version",
            server.major, server.minor
        )),
        _ => None,
    }
}

/// Where and how to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: DriverKind,
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    pub password: Option<String>,
    pub database: String,
    pub tls: TlsMode,
    /// CA certificate file (verify modes).
    pub ca: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    All,
    SchemaOnly,
    DataOnly,
}

impl Content {
    pub const ALL: [Content; 3] = [Content::All, Content::SchemaOnly, Content::DataOnly];

    pub fn label(self) -> &'static str {
        match self {
            Content::All => "Structure and data",
            Content::SchemaOnly => "Structure only",
            Content::DataOnly => "Data only",
        }
    }
}

/// PostgreSQL's output formats (MySQL writes SQL only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpFormat {
    /// An SQL script (`psql` restores it).
    Plain,
    /// `pg_dump`'s archive (`pg_restore` restores it, table by table).
    Custom,
}

impl DumpFormat {
    pub fn label(self) -> &'static str {
        match self {
            DumpFormat::Plain => "SQL script",
            DumpFormat::Custom => "Custom archive (pg_restore)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            DumpFormat::Plain => "sql",
            DumpFormat::Custom => "dump",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpOptions {
    pub file: PathBuf,
    pub format: DumpFormat,
    pub content: Content,
    /// PostgreSQL schemas (all when empty).
    pub schemas: Vec<String>,
    /// Tables (all when empty).
    pub tables: Vec<String>,
    /// PostgreSQL: no `ALTER … OWNER` (restores under any user).
    pub no_owner: bool,
    /// `DROP` before each `CREATE`.
    pub clean: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOptions {
    pub file: PathBuf,
    /// PostgreSQL archives: drop the objects first.
    pub clean: bool,
    pub no_owner: bool,
    /// PostgreSQL: all or nothing.
    pub single_transaction: bool,
}

/// A tool's command line, environment and password file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Written (mode 0600) before the run and removed after it.
    pub secret: Option<(PathBuf, String)>,
}

/// The folder of password files: the user's cache (also the host's, inside
/// a Flatpak).
pub fn secret_folder() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    cache.join("phpide").join("run")
}

pub(crate) fn secret_path(stem: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    secret_folder().join(format!("{stem}-{}-{nanos}", std::process::id()))
}

/// `.pgpass` escapes: `\` and `:`.
fn pgpass_field(text: &str) -> String {
    text.replace('\\', "\\\\").replace(':', "\\:")
}

/// A MySQL option file value, quoted.
fn option_value(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn pg_connection(target: &Target, cmd: &mut ToolCommand) {
    cmd.args.extend([
        "--host".to_string(),
        target.host.clone(),
        "--port".into(),
        target.port.unwrap_or(5432).to_string(),
        "--username".into(),
        target.user.clone(),
        "--no-password".into(),
    ]);
    if let Some(password) = &target.password {
        let path = secret_path("pgpass");
        cmd.env
            .push(("PGPASSFILE".into(), path.to_string_lossy().into_owned()));
        cmd.secret = Some((path, format!("*:*:*:*:{}\n", pgpass_field(password))));
    }
    cmd.env
        .push(("PGSSLMODE".into(), target.tls.param().into()));
    if let Some(ca) = &target.ca {
        cmd.env.push(("PGSSLROOTCERT".into(), ca.clone()));
    }
    cmd.env.push(("PGCONNECT_TIMEOUT".into(), "20".into()));
}

fn mysql_connection(target: &Target, found: &Found, cmd: &mut ToolCommand) {
    // The option file must come first.
    if let Some(password) = &target.password {
        let path = secret_path("my.cnf");
        cmd.args
            .push(format!("--defaults-extra-file={}", path.display()));
        cmd.secret = Some((
            path,
            format!("[client]\npassword={}\n", option_value(password)),
        ));
    }
    cmd.args.extend([
        format!("--host={}", target.host),
        format!("--port={}", target.port.unwrap_or(3306)),
        format!("--user={}", target.user),
        "--protocol=TCP".into(),
    ]);
    let ca = target.ca.as_ref().map(|ca| format!("--ssl-ca={ca}"));
    if found.mariadb {
        let verify_default = found.version.is_some_and(|version| version >= (11, 4));
        match target.tls {
            TlsMode::Disable => cmd.args.push("--skip-ssl".into()),
            TlsMode::Prefer | TlsMode::Require if verify_default => {
                cmd.args.push("--skip-ssl-verify-server-cert".into())
            }
            TlsMode::Prefer => {}
            TlsMode::Require => cmd.args.push("--ssl".into()),
            TlsMode::VerifyCa | TlsMode::VerifyFull => {
                cmd.args.push("--ssl".into());
                cmd.args.extend(ca);
                cmd.args.push("--ssl-verify-server-cert".into());
            }
        }
    } else {
        match target.tls {
            TlsMode::Disable => {
                // caching_sha2_password sends the password RSA-encrypted
                // when there is no TLS.
                cmd.args.push("--ssl-mode=DISABLED".into());
                cmd.args.push("--get-server-public-key".into());
            }
            TlsMode::Prefer => {}
            TlsMode::Require => cmd.args.push("--ssl-mode=REQUIRED".into()),
            TlsMode::VerifyCa => {
                cmd.args.push("--ssl-mode=VERIFY_CA".into());
                cmd.args.extend(ca);
            }
            TlsMode::VerifyFull => {
                cmd.args.push("--ssl-mode=VERIFY_IDENTITY".into());
                cmd.args.extend(ca);
            }
        }
    }
}

fn new_command(found: &Found) -> ToolCommand {
    ToolCommand {
        program: found.path.clone(),
        args: Vec::new(),
        env: Vec::new(),
        secret: None,
    }
}

/// The dump of `target` as `options` say, with `found` (`pg_dump` or
/// `mysqldump`/`mariadb-dump`). `server_mariadb`: the server is MariaDB.
pub fn dump_command(
    found: &Found,
    target: &Target,
    options: &DumpOptions,
    server_mariadb: bool,
) -> ToolCommand {
    let mut cmd = new_command(found);
    let file = options.file.to_string_lossy().into_owned();
    if target.kind == DriverKind::PostgreSql {
        pg_connection(target, &mut cmd);
        cmd.args.push(format!("--dbname={}", target.database));
        cmd.args.push(match options.format {
            DumpFormat::Plain => "--format=plain".into(),
            DumpFormat::Custom => "--format=custom".into(),
        });
        match options.content {
            Content::All => {}
            Content::SchemaOnly => cmd.args.push("--schema-only".into()),
            Content::DataOnly => cmd.args.push("--data-only".into()),
        }
        if options.no_owner {
            cmd.args.push("--no-owner".into());
        }
        if options.clean
            && options.format == DumpFormat::Plain
            && options.content != Content::DataOnly
        {
            cmd.args.extend(["--clean".into(), "--if-exists".into()]);
        }
        for schema in &options.schemas {
            cmd.args.push(format!("--schema={schema}"));
        }
        for table in &options.tables {
            cmd.args.push(format!("--table={table}"));
        }
        cmd.args.push("--verbose".into());
        cmd.args.push(format!("--file={file}"));
    } else {
        mysql_connection(target, found, &mut cmd);
        cmd.args.extend([
            "--single-transaction".to_string(),
            "--routines".into(),
            "--triggers".into(),
        ]);
        match options.content {
            Content::All => {}
            Content::SchemaOnly => cmd.args.push("--no-data".into()),
            Content::DataOnly => cmd.args.push("--no-create-info".into()),
        }
        if !options.clean {
            cmd.args.push("--skip-add-drop-table".into());
        }
        if !found.mariadb && server_mariadb {
            // MySQL's mysqldump asks for column statistics MariaDB lacks.
            cmd.args.push("--column-statistics=0".into());
        }
        cmd.args.push("--verbose".into());
        cmd.args.push(format!("--result-file={file}"));
        cmd.args.push(target.database.clone());
        cmd.args.extend(options.tables.iter().cloned());
    }
    cmd
}

/// Restoring `options.file` into `target` with `found` (`pg_restore`,
/// `psql` or `mysql`/`mariadb`; see [`Tool::restore`]).
pub fn restore_command(found: &Found, target: &Target, options: &RestoreOptions) -> ToolCommand {
    let mut cmd = new_command(found);
    let file = options.file.to_string_lossy().into_owned();
    match found.tool {
        Tool::PgRestore => {
            pg_connection(target, &mut cmd);
            cmd.args.push(format!("--dbname={}", target.database));
            if options.clean {
                cmd.args.extend(["--clean".into(), "--if-exists".into()]);
            }
            if options.no_owner {
                cmd.args.push("--no-owner".into());
            }
            if options.single_transaction {
                cmd.args.push("--single-transaction".into());
            }
            cmd.args
                .extend(["--exit-on-error".into(), "--verbose".into(), file]);
        }
        Tool::Psql => {
            pg_connection(target, &mut cmd);
            cmd.args.push(format!("--dbname={}", target.database));
            cmd.args
                .extend(["--no-psqlrc".into(), "--set=ON_ERROR_STOP=1".into()]);
            if options.single_transaction {
                cmd.args.push("--single-transaction".into());
            }
            cmd.args.push(format!("--file={file}"));
        }
        _ => {
            mysql_connection(target, found, &mut cmd);
            cmd.args.push("--verbose".into());
            cmd.args.push(target.database.clone());
            cmd.args.push(format!("--execute=source {file}"));
        }
    }
    cmd
}

/// A word for a shell: quoted when it needs to be.
pub fn shell_quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_=./:,@%+".contains(c))
    {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// The command as one line (shown, and editable, in the dialog).
pub fn command_line(cmd: &ToolCommand) -> String {
    std::iter::once(cmd.program.to_string_lossy().into_owned())
        .chain(cmd.args.iter().cloned())
        .map(|word| shell_quote(&word))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits a command line as a shell does: spaces separate words, '…' is
/// literal, "…" and \ escape.
pub fn split_command_line(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("a ' is not closed".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                            Some('\n') => {}
                            Some(c) => {
                                word.push('\\');
                                word.push(c);
                            }
                            None => return Err("a \" is not closed".into()),
                        },
                        Some(c) => word.push(c),
                        None => return Err("a \" is not closed".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some('\n') => {}
                    Some(c) => word.push(c),
                    None => return Err("a \\ ends the line".into()),
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// Points a command line at `host:port` (the local end of an SSH tunnel):
/// the long `--host`/`--port` options, alone or with `=`.
pub fn retarget(words: &mut [String], host: &str, port: &str) {
    let mut index = 0;
    while index < words.len() {
        let value = match words[index].as_str() {
            "--host" => Some(host),
            "--port" => Some(port),
            _ => None,
        };
        if let Some(value) = value {
            if let Some(next) = words.get_mut(index + 1) {
                *next = value.to_string();
            }
            index += 2;
            continue;
        }
        if words[index].starts_with("--host=") {
            words[index] = format!("--host={host}");
        } else if words[index].starts_with("--port=") {
            words[index] = format!("--port={port}");
        }
        index += 1;
    }
}

/// A password file: written with mode 0600 and removed when dropped.
pub struct SecretFile(PathBuf);

impl SecretFile {
    pub fn write(path: &Path, contents: &str) -> std::io::Result<SecretFile> {
        let folder = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        let guard = SecretFile(path.to_path_buf());
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        Ok(guard)
    }
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Runs `cmd` (the words of a possibly edited command line in `words`,
/// else its own), handing each output line to `line` (`stderr` lines
/// marked by the bool). Stops it when `cancel` is set. The exit code.
pub fn run(
    cmd: &ToolCommand,
    words: Option<Vec<String>>,
    cancel: &AtomicBool,
    line: &mut dyn FnMut(String, bool),
) -> Result<i32, IdeError> {
    let words = words.unwrap_or_else(|| {
        std::iter::once(cmd.program.to_string_lossy().into_owned())
            .chain(cmd.args.iter().cloned())
            .collect()
    });
    let Some((program, args)) = words.split_first() else {
        return Err(tool_error(
            "tools.run",
            "the command line is empty",
            "write a command",
        ));
    };
    let _secret = match &cmd.secret {
        Some((path, contents)) => Some(SecretFile::write(path, contents).map_err(|error| {
            IdeError::new(
                Component::Db,
                "tools.secret",
                ErrorKind::Io,
                format!("could not write the password file: {error}"),
                "check the cache folder",
            )
        })?),
        None => None,
    };
    let mut command = Command::new(program);
    command.args(args);
    for (key, value) in &cmd.env {
        command.env(key, value);
    }
    let mut command = phpide_core::host::on_host(command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        IdeError::new(
            Component::Db,
            "tools.run",
            ErrorKind::Io,
            format!("could not start {program}: {error}"),
            "check the tool's path",
        )
    })?;
    let (tx, rx) = mpsc::channel::<(String, bool)>();
    let mut readers = Vec::new();
    for (stream, error) in [
        (
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            false,
        ),
        (
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            true,
        ),
    ] {
        let Some(stream) = stream else { continue };
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || {
            for text in BufReader::new(stream).lines().map_while(Result::ok) {
                if tx.send((text, error)).is_err() {
                    break;
                }
            }
        }));
    }
    drop(tx);
    let mut killed = false;
    let status = loop {
        while let Ok((text, error)) = rx.try_recv() {
            line(text, error);
        }
        if cancel.load(Ordering::SeqCst) && !killed {
            let _ = child.kill();
            killed = true;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => {
                return Err(IdeError::new(
                    Component::Db,
                    "tools.run",
                    ErrorKind::Io,
                    error.to_string(),
                    "try again",
                ))
            }
        }
    };
    for reader in readers {
        let _ = reader.join();
    }
    while let Ok((text, error)) = rx.try_recv() {
        line(text, error);
    }
    Ok(status.code().unwrap_or(-1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_of_tools_and_servers() {
        assert_eq!(
            parse_version("pg_dump (PostgreSQL) 16.15 (Ubuntu 16.15-0ubuntu0.24.04.1)"),
            Some((16, 15))
        );
        assert_eq!(
            parse_version("mysqldump  Ver 8.0.46-0ubuntu0.24.04.5 for Linux on x86_64 ((Ubuntu))"),
            Some((8, 0))
        );
        assert_eq!(
            parse_version(
                "mariadb-dump from 11.4.5-MariaDB, client 10.19 for debian-linux-gnu (x86_64)"
            ),
            Some((11, 4))
        );
        assert_eq!(
            parse_version("mysql  Ver 15.1 Distrib 10.11.6-MariaDB, for debian-linux-gnu"),
            Some((10, 11))
        );
        assert_eq!(
            parse_version("17.2 (Debian 17.2-1.pgdg120+1)"),
            Some((17, 2))
        );
        assert_eq!(parse_version("11.4.8-MariaDB-ubu2404"), Some((11, 4)));
        assert_eq!(parse_version("8.4.3"), Some((8, 4)));
        assert_eq!(parse_version("nothing here"), None);
        let found = |tool, version, mariadb| Found {
            tool,
            path: PathBuf::from("/usr/bin/x"),
            version: Some(version),
            mariadb,
            version_text: String::new(),
        };
        let server = |major, minor, mariadb| ServerVersion {
            major,
            minor,
            mariadb,
            text: String::new(),
        };
        assert!(
            version_problem(&found(Tool::PgDump, (16, 4), false), &server(17, 2, false))
                .unwrap()
                .contains("cannot dump")
        );
        assert!(
            version_problem(&found(Tool::PgDump, (17, 0), false), &server(17, 2, false)).is_none()
        );
        assert!(
            version_problem(&found(Tool::MysqlDump, (8, 0), false), &server(11, 4, true))
                .unwrap()
                .contains("MariaDB")
        );
        assert!(
            version_problem(&found(Tool::MysqlDump, (8, 0), false), &server(8, 4, false))
                .unwrap()
                .contains("older")
        );
        assert!(
            version_problem(&found(Tool::MysqlDump, (8, 4), false), &server(8, 4, false)).is_none()
        );
    }

    #[test]
    fn commands_keep_the_password_in_a_file() {
        let target = Target {
            kind: DriverKind::PostgreSql,
            host: "db.local".into(),
            port: Some(5433),
            user: "app".into(),
            password: Some("p:a\\ss".into()),
            database: "shop".into(),
            tls: TlsMode::Require,
            ca: None,
        };
        let pg = Found {
            tool: Tool::PgDump,
            path: PathBuf::from("/usr/lib/postgresql/17/bin/pg_dump"),
            version: Some((17, 2)),
            mariadb: false,
            version_text: String::new(),
        };
        let options = DumpOptions {
            file: PathBuf::from("/home/u/dumps/shop dump.sql"),
            format: DumpFormat::Plain,
            content: Content::All,
            schemas: vec!["app".into()],
            tables: Vec::new(),
            no_owner: true,
            clean: true,
        };
        let cmd = dump_command(&pg, &target, &options, false);
        let line = command_line(&cmd);
        assert!(!line.contains("p:a"), "{line}");
        assert!(
            line.contains("--schema=app") && line.contains("--clean"),
            "{line}"
        );
        assert!(
            line.ends_with("'--file=/home/u/dumps/shop dump.sql'"),
            "{line}"
        );
        let (path, contents) = cmd.secret.clone().unwrap();
        assert_eq!(contents, "*:*:*:*:p\\:a\\\\ss\n");
        assert!(cmd
            .env
            .contains(&("PGPASSFILE".into(), path.to_string_lossy().into_owned())));
        assert!(cmd.env.contains(&("PGSSLMODE".into(), "require".into())));
        assert_eq!(split_command_line(&line).unwrap()[1..], cmd.args[..]);

        let mysql = Found {
            tool: Tool::MysqlDump,
            path: PathBuf::from("/usr/bin/mysqldump"),
            version: Some((8, 0)),
            mariadb: false,
            version_text: String::new(),
        };
        let target = Target {
            kind: DriverKind::MySql,
            password: Some("se\"cret".into()),
            ..target
        };
        let cmd = dump_command(
            &mysql,
            &target,
            &DumpOptions {
                clean: false,
                ..options
            },
            true,
        );
        assert!(
            cmd.args[0].starts_with("--defaults-extra-file="),
            "{:?}",
            cmd.args
        );
        assert!(cmd.args.contains(&"--column-statistics=0".into()));
        assert!(cmd.args.contains(&"--skip-add-drop-table".into()));
        assert_eq!(
            cmd.secret.as_ref().unwrap().1,
            "[client]\npassword=\"se\\\"cret\"\n"
        );
        assert_eq!(cmd.args.last().unwrap(), "shop");
        assert!(!command_line(&cmd).contains("cret"));
    }

    #[test]
    fn command_lines_split_like_a_shell() {
        assert_eq!(
            split_command_line(r#"pg_dump --file='a b.sql' "--x=\"q\"" c\ d  'it'\''s'"#).unwrap(),
            ["pg_dump", "--file=a b.sql", "--x=\"q\"", "c d", "it's"]
        );
        assert!(split_command_line("a 'b").is_err());
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        let mut words: Vec<String> = [
            "pg_dump", "--host", "db", "--port", "5432", "--host=x", "--port=1", "--file=a",
        ]
        .map(String::from)
        .to_vec();
        retarget(&mut words, "127.0.0.1", "40000");
        assert_eq!(
            words,
            [
                "pg_dump",
                "--host",
                "127.0.0.1",
                "--port",
                "40000",
                "--host=127.0.0.1",
                "--port=40000",
                "--file=a"
            ]
        );
        assert_eq!(split_command_line(&shell_quote("it's")).unwrap(), ["it's"]);
    }

    #[test]
    fn secret_files_are_private_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run").join("pgpass-x");
        {
            let _file = SecretFile::write(&path, "*:*:*:*:pw\n").unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "*:*:*:*:pw\n");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
            }
        }
        assert!(!path.exists());
    }
}
