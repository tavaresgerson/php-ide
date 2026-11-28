//! Where passwords are kept (D18): in the project's
//! `.phpide/datasources.local.json`, next to the user name, as plain text —
//! the same on Linux, Windows and macOS. Protecting the machine (account,
//! disk, backups) is the user's job; the file stays out of Git and is 0600
//! on Unix.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use phpide_core::IdeError;

pub trait SecretStore: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn set(&mut self, key: &str, value: &str) -> Result<(), IdeError>;
    fn get(&self, key: &str) -> Result<Option<String>, IdeError>;
    fn delete(&mut self, key: &str) -> Result<(), IdeError>;
}

/// The project's local file (see [`crate::datasource::write_secret`]).
pub struct ProjectSecrets {
    root: PathBuf,
}

impl ProjectSecrets {
    pub fn new(root: &Path) -> Self {
        ProjectSecrets {
            root: root.to_path_buf(),
        }
    }
}

impl SecretStore for ProjectSecrets {
    fn backend_name(&self) -> &'static str {
        "project file (.phpide/datasources.local.json)"
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), IdeError> {
        crate::datasource::write_secret(&self.root, key, Some(value))
    }

    fn get(&self, key: &str) -> Result<Option<String>, IdeError> {
        crate::datasource::read_secret(&self.root, key)
    }

    fn delete(&mut self, key: &str) -> Result<(), IdeError> {
        crate::datasource::write_secret(&self.root, key, None)
    }
}

/// Secrets in memory only (tests).
#[derive(Default)]
pub struct SessionOnly {
    map: BTreeMap<String, String>,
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

/// The secrets of the project at `root`.
pub fn open_secret_store(root: &Path) -> Box<dyn SecretStore> {
    Box::new(ProjectSecrets::new(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_only_is_explicit() {
        let mut session = SessionOnly::default();
        assert!(session.backend_name().contains("NOT"));
        session.set("k", "v").unwrap();
        assert_eq!(session.get("k").unwrap().as_deref(), Some("v"));
        session.delete("k").unwrap();
        assert_eq!(session.get("k").unwrap(), None);
    }

    #[test]
    fn a_project_without_the_file_has_no_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_secret_store(dir.path());
        assert_eq!(store.get("anything").unwrap(), None);
        assert!(
            !dir.path().join(".phpide").exists(),
            "reading creates nothing"
        );
    }
}
