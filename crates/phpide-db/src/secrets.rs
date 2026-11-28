use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use phpide_core::{Component, ErrorKind, IdeError};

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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn session_only_is_explicit() {
        let mut session = SessionOnly::default();
        assert!(session.backend_name().contains("NOT"));
        session.set("k", "v").unwrap();
        assert_eq!(session.get("k").unwrap().as_deref(), Some("v"));
        session.delete("k").unwrap();
        assert_eq!(session.get("k").unwrap(), None);
    }
}
