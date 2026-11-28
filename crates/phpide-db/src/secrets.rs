use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use phpide_core::{Component, ErrorKind, IdeError};
use serde::{Deserialize, Serialize};

use crate::contracts::DriverKind;

pub trait SecretStore: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn set(&mut self, key: &str, value: &str) -> Result<(), IdeError>;
    fn get(&self, key: &str) -> Result<Option<String>, IdeError>;
    fn delete(&mut self, key: &str) -> Result<(), IdeError>;
}

pub struct FileKeyring {
    path: PathBuf,
    map: BTreeMap<String, String>,
}

impl FileKeyring {
    pub fn open_at(path: PathBuf) -> Result<Self, IdeError> {
        let dir = path.parent().ok_or_else(|| {
            io_err(
                "secrets path",
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "path without a directory"),
            )
        })?;
        std::fs::create_dir_all(dir).map_err(|error| io_err("secrets mkdir", error))?;
        let map = if path.exists() {
            let json =
                std::fs::read_to_string(&path).map_err(|error| io_err("secrets read", error))?;
            match serde_json::from_str(&json) {
                Ok(map) => map,
                Err(error) => {
                    let backup = path.with_extension("invalid");
                    let _ = std::fs::copy(&path, backup);
                    return Err(IdeError::new(
                        Component::Db,
                        "secrets parse",
                        ErrorKind::InvalidConfig,
                        "the local secret store has invalid JSON",
                        "check the kept copy and allow the file to be recreated; nothing was overwritten",
                    )
                    .with_detail(error.to_string()));
                }
            }
        } else {
            BTreeMap::new()
        };
        set_0600(&path).map_err(|error| io_err("secrets chmod", error))?;
        Ok(Self { path, map })
    }

    fn persist(&self) -> Result<(), IdeError> {
        let json = serde_json::to_vec(&self.map).map_err(|error| {
            IdeError::new(
                Component::Db,
                "secrets serialize",
                ErrorKind::Other,
                "could not serialize the secrets",
                "try again; the previous store was not changed",
            )
            .with_detail(error.to_string())
        })?;
        phpide_core::fsutil::write_atomic(&self.path, &json)
            .map_err(|error| io_err("secrets persist", error))?;
        set_0600(&self.path).map_err(|error| io_err("secrets chmod", error))
    }
}

impl SecretStore for FileKeyring {
    fn backend_name(&self) -> &'static str {
        "local file (0600, explicit fallback)"
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), IdeError> {
        let previous = self.map.insert(key.to_string(), value.to_string());
        if let Err(error) = self.persist() {
            match previous {
                Some(previous) => self.map.insert(key.to_string(), previous),
                None => self.map.remove(key),
            };
            return Err(error);
        }
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<String>, IdeError> {
        Ok(self.map.get(key).cloned())
    }

    fn delete(&mut self, key: &str) -> Result<(), IdeError> {
        let previous = self.map.remove(key);
        if let Err(error) = self.persist() {
            if let Some(previous) = previous {
                self.map.insert(key.to_string(), previous);
            }
            return Err(error);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct SessionOnly {
    map: BTreeMap<String, String>,
    pub reason: Option<String>,
}

impl SessionOnly {
    pub fn with_reason(reason: String) -> Self {
        Self {
            map: BTreeMap::new(),
            reason: Some(reason),
        }
    }
}

impl SecretStore for SessionOnly {
    fn backend_name(&self) -> &'static str {
        "session only (secrets are NOT saved)"
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), IdeError> {
        self.map.insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<String>, IdeError> {
        Ok(self.map.get(key).cloned())
    }

    fn delete(&mut self, key: &str) -> Result<(), IdeError> {
        self.map.remove(key);
        Ok(())
    }
}

#[cfg(unix)]
fn set_0600(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if path.exists() {
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_0600(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

fn data_dir() -> Result<PathBuf, IdeError> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| {
            io_err(
                "secrets data_dir",
                std::io::Error::new(std::io::ErrorKind::NotFound, "HOME/XDG_DATA_HOME not set"),
            )
        })?;
    Ok(base.join("phpide"))
}

/// The keyring of the desktop session (Secret Service over D-Bus). Without
/// one, credentials live only in memory for this session — never in a file.
/// Secrets left by the old plain-text fallback are moved into the keyring.
pub fn open_secret_store() -> Box<dyn SecretStore> {
    match crate::secret_service::SecretServiceStore::connect() {
        Ok(mut store) => {
            if let Ok(path) = data_dir().map(|dir| dir.join("secrets.json")) {
                let _ = import_legacy_file(&mut store, &path);
            }
            Box::new(store)
        }
        Err(error) => Box::new(SessionOnly::with_reason(error.log_line())),
    }
}

/// Moves every secret of the old plain-text store (`secrets.json`, 0600) into
/// `store`, then deletes the file. Nothing is deleted unless all moved.
pub fn import_legacy_file(store: &mut dyn SecretStore, path: &Path) -> Result<usize, IdeError> {
    if !path.exists() {
        return Ok(0);
    }
    let legacy = FileKeyring::open_at(path.to_path_buf())?;
    for (key, value) in &legacy.map {
        store.set(key, value)?;
    }
    std::fs::remove_file(path).map_err(|error| io_err("secrets import", error))?;
    Ok(legacy.map.len())
}

fn io_err(operation: &str, error: std::io::Error) -> IdeError {
    let kind = match error.kind() {
        std::io::ErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        std::io::ErrorKind::NotFound => ErrorKind::NotFound,
        _ => ErrorKind::Io,
    };
    IdeError::new(
        Component::Db,
        operation.to_string(),
        kind,
        format!("I/O error in {operation}"),
        "check permissions and free space of the secret store",
    )
    .with_detail(error.to_string())
}

static NEXT_DATASOURCE_ID: AtomicU64 = AtomicU64::new(1);
static DATASOURCE_WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct DataSource {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<String>,
}

impl DataSource {
    pub fn new(name: &str, driver: DriverKind, url: &str) -> Result<Self, IdeError> {
        validate_url_without_credentials(driver, url)?;
        let sequence = NEXT_DATASOURCE_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Ok(Self {
            id: format!("ds-{}-{nanos}-{sequence}", std::process::id()),
            name: name.to_string(),
            driver: driver.name().to_string(),
            url: url.to_string(),
            secret_ref: None,
        })
    }
}

impl Serialize for DataSource {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        #[derive(Serialize)]
        struct SafeDataSource<'a> {
            id: &'a str,
            name: &'a str,
            driver: &'a str,
            url: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            secret_ref: &'a Option<String>,
        }
        let kind = DriverKind::from_name(&self.driver)
            .ok_or_else(|| serde::ser::Error::custom(format!("unknown driver: {}", self.driver)))?;
        validate_url_without_credentials(kind, &self.url).map_err(serde::ser::Error::custom)?;
        SafeDataSource {
            id: &self.id,
            name: &self.name,
            driver: &self.driver,
            url: &self.url,
            secret_ref: &self.secret_ref,
        }
        .serialize(serializer)
    }
}

fn validate_url_without_credentials(kind: DriverKind, url: &str) -> Result<(), IdeError> {
    let has_userinfo = matches!(kind, DriverKind::PostgreSql | DriverKind::MySql)
        && url
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or(rest).contains('@'))
            .unwrap_or(false);
    if has_userinfo {
        Err(IdeError::new(
            Component::Db,
            "datasource.credentials",
            ErrorKind::InvalidInput,
            "credentials are not allowed in the URL",
            "remove user/password from the URL and store them as a secret",
        ))
    } else {
        Ok(())
    }
}

pub fn resolve_url(ds: &DataSource, secrets: &dyn SecretStore) -> Result<String, IdeError> {
    let kind = DriverKind::from_name(&ds.driver).ok_or_else(|| {
        IdeError::new(
            Component::Db,
            "datasource.driver",
            ErrorKind::InvalidInput,
            "unknown driver",
            "choose a supported driver",
        )
    })?;
    validate_url_without_credentials(kind, &ds.url)?;
    match ds.secret_ref.as_deref() {
        None => Ok(ds.url.clone()),
        Some(key) => {
            let credential = secrets.get(key)?.ok_or_else(|| {
                IdeError::new(
                    Component::Db,
                    "datasource.resolve",
                    ErrorKind::NotFound,
                    format!("no stored credential for '{}'", ds.name),
                    "enter the credential again in the data source settings",
                )
            })?;
            // The secret holds "user:password" (split at the first ':', so the
            // password may contain ':'). Both parts are percent-encoded: a
            // password with '@', '/', '#' or '%' must not change the URL.
            let (user, password) = credential
                .split_once(':')
                .unwrap_or((credential.as_str(), ""));
            let userinfo = if password.is_empty() {
                percent_encode(user)
            } else {
                format!("{}:{}", percent_encode(user), percent_encode(password))
            };
            if let Some((scheme, rest)) = ds.url.split_once("://") {
                Ok(format!("{scheme}://{userinfo}@{rest}"))
            } else {
                Ok(ds.url.clone())
            }
        }
    }
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
fn percent_encode(text: &str) -> String {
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

pub fn redact(ds: &DataSource) -> String {
    let safe_url = ds
        .url
        .split_once("://")
        .map(|(scheme, rest)| {
            let rest = rest
                .split_once('@')
                .map(|(_, host)| format!("<credenciais-removidas>@{host}"))
                .unwrap_or_else(|| rest.to_string());
            format!("{scheme}://{rest}")
        })
        .unwrap_or_else(|| ds.url.clone());
    format!(
        "DataSource({}, driver={}, url={}, secret={})",
        ds.name,
        ds.driver,
        safe_url,
        if ds.secret_ref.is_some() {
            "<armazenado>"
        } else {
            "nenhum"
        }
    )
}

pub struct DataSourceStore {
    path: PathBuf,
    pub list: Vec<DataSource>,
    pub load_error: Option<String>,
}

impl DataSourceStore {
    pub fn for_project(root: &Path) -> Self {
        let path = root.join(".phpide/datasources.json");
        let mut load_error = None;
        let list = match std::fs::read_to_string(&path) {
            Ok(json) => match serde_json::from_str(&json) {
                Ok(list) => list,
                Err(error) => {
                    load_error = Some(error.to_string());
                    Vec::new()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                load_error = Some(error.to_string());
                Vec::new()
            }
        };
        Self {
            path,
            list,
            load_error,
        }
    }

    fn read_current(&self) -> Result<Vec<DataSource>, IdeError> {
        if let Some(error) = &self.load_error {
            return Err(IdeError::new(
                Component::Db,
                "datasources reload",
                ErrorKind::InvalidConfig,
                "invalid data source settings; saving is blocked",
                "fix the file by hand before saving",
            )
            .with_detail(error.clone()));
        }
        match std::fs::read_to_string(&self.path) {
            Ok(json) => serde_json::from_str(&json).map_err(|error| {
                IdeError::new(
                    Component::Db,
                    "datasources parse",
                    ErrorKind::InvalidConfig,
                    "the data source file has invalid JSON",
                    "fix the file before saving; nothing was replaced",
                )
                .with_detail(error.to_string())
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(io_err("datasources read", error)),
        }
    }

    pub fn save(&mut self, ds: DataSource) -> Result<(), IdeError> {
        let kind = DriverKind::from_name(&ds.driver).ok_or_else(|| {
            IdeError::new(
                Component::Db,
                "datasource.driver",
                ErrorKind::InvalidInput,
                "unknown driver",
                "choose a supported driver",
            )
        })?;
        validate_url_without_credentials(kind, &ds.url)?;
        let _guard = DATASOURCE_WRITE_LOCK.lock().unwrap();
        let mut current = self.read_current()?;
        if let Some(existing) = current.iter_mut().find(|item| item.id == ds.id) {
            *existing = ds;
        } else {
            current.push(ds);
        }
        self.persist_list(&current)?;
        self.list = current;
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<(), IdeError> {
        let _guard = DATASOURCE_WRITE_LOCK.lock().unwrap();
        let mut current = self.read_current()?;
        current.retain(|item| item.id != id);
        self.persist_list(&current)?;
        self.list = current;
        Ok(())
    }

    fn persist_list(&self, list: &[DataSource]) -> Result<(), IdeError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| io_err("datasources mkdir", error))?;
        }
        let json = serde_json::to_vec_pretty(list).map_err(|error| {
            IdeError::new(
                Component::Db,
                "datasources serialize",
                ErrorKind::InvalidInput,
                "unsafe or invalid data source",
                "remove the credentials from the URL and try again",
            )
            .with_detail(error.to_string())
        })?;
        phpide_core::fsutil::write_atomic(&self.path, &json)
            .map_err(|error| io_err("datasources persist", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MemSecrets(BTreeMap<String, String>);

    impl SecretStore for MemSecrets {
        fn backend_name(&self) -> &'static str {
            "mem"
        }
        fn set(&mut self, key: &str, value: &str) -> Result<(), IdeError> {
            self.0.insert(key.into(), value.into());
            Ok(())
        }
        fn get(&self, key: &str) -> Result<Option<String>, IdeError> {
            Ok(self.0.get(key).cloned())
        }
        fn delete(&mut self, key: &str) -> Result<(), IdeError> {
            self.0.remove(key);
            Ok(())
        }
    }

    #[test]
    fn datasource_never_serializes_or_resolves_inline_password() {
        assert!(DataSource::new(
            "pg",
            DriverKind::PostgreSql,
            "postgresql://user:pw@localhost/app"
        )
        .is_err());
        let mut ds = DataSource::new(
            "pg",
            DriverKind::PostgreSql,
            "postgresql://localhost:5432/app",
        )
        .unwrap();
        ds.secret_ref = Some("pg-main".into());
        let json = serde_json::to_string(&ds).unwrap();
        assert!(json.contains("secret_ref"));
        let mut secrets = MemSecrets::default();
        secrets.set("pg-main", "user:pw").unwrap();
        assert_eq!(
            resolve_url(&ds, &secrets).unwrap(),
            "postgresql://user:pw@localhost:5432/app"
        );
        assert!(!redact(&ds).contains("user:pw"));
        let unsafe_ds = DataSource {
            url: "postgresql://user:pw@localhost/app".into(),
            ..DataSource::new(
                "unsafe",
                DriverKind::PostgreSql,
                "postgresql://localhost/app",
            )
            .unwrap()
        };
        assert!(serde_json::to_string(&unsafe_ds).is_err());
        assert!(!redact(&unsafe_ds).contains("user:pw"));
    }

    #[test]
    fn ids_are_unique_within_process() {
        let ids: Vec<String> = (0..100)
            .map(|_| {
                DataSource::new("local", DriverKind::Sqlite, "sqlite:///tmp/x.db")
                    .unwrap()
                    .id
            })
            .collect();
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
    }

    #[test]
    fn file_keyring_roundtrip_invalid_json_and_failed_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.json");
        let mut store = FileKeyring::open_at(path.clone()).unwrap();
        store.set("x", "y").unwrap();
        assert_eq!(store.get("x").unwrap().as_deref(), Some("y"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        store.delete("x").unwrap();

        std::fs::write(&path, "{invalid").unwrap();
        assert!(FileKeyring::open_at(path.clone()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{invalid");
        assert!(path.with_extension("invalid").exists());

        let mut store = FileKeyring::open_at(path.clone()).unwrap_or_else(|_| {
            std::fs::write(&path, "{}").unwrap();
            FileKeyring::open_at(path.clone()).unwrap()
        });
        std::fs::write(&path, "{}").unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(store.set("x", "not-saved").is_err());
        assert_eq!(store.get("x").unwrap(), None);
    }

    #[test]
    fn credentials_are_percent_encoded_in_the_url() {
        let mut ds =
            DataSource::new("pg", DriverKind::PostgreSql, "postgresql://db:5432/app").unwrap();
        ds.secret_ref = Some("k".into());
        let mut secrets = MemSecrets::default();
        secrets.set("k", "us er:p@ss/w#rd%:x").unwrap();
        assert_eq!(
            resolve_url(&ds, &secrets).unwrap(),
            "postgresql://us%20er:p%40ss%2Fw%23rd%25%3Ax@db:5432/app"
        );
        secrets.set("k", "only-user").unwrap();
        assert_eq!(
            resolve_url(&ds, &secrets).unwrap(),
            "postgresql://only-user@db:5432/app"
        );
    }

    #[test]
    fn store_crud_merges_concurrent_instances_and_never_writes_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = DataSourceStore::for_project(dir.path());
        let mut second = DataSourceStore::for_project(dir.path());
        let a = DataSource::new("a", DriverKind::Sqlite, "sqlite:///tmp/a.db").unwrap();
        let b = DataSource::new("b", DriverKind::Sqlite, "sqlite:///tmp/b.db").unwrap();
        first.save(a.clone()).unwrap();
        second.save(b.clone()).unwrap();
        let reloaded = DataSourceStore::for_project(dir.path());
        assert_eq!(reloaded.list.len(), 2);
        first.remove(&a.id).unwrap();
        let reloaded = DataSourceStore::for_project(dir.path());
        assert_eq!(reloaded.list.len(), 1);
        assert_eq!(reloaded.list[0].id, b.id);
    }

    #[test]
    fn resolve_propagates_missing_secret_and_session_only_is_explicit() {
        let ds = DataSource {
            secret_ref: Some("nope".into()),
            ..DataSource::new("x", DriverKind::MySql, "mysql://h/db").unwrap()
        };
        let secrets = MemSecrets::default();
        assert_eq!(
            resolve_url(&ds, &secrets).unwrap_err().kind,
            ErrorKind::NotFound
        );
        let session = SessionOnly::default();
        assert!(session.backend_name().contains("NOT"));
    }
}
