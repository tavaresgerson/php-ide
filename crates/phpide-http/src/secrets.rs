//! Values of secret environment variables (D18): in the project's
//! `.phpide/http.local.json` — this machine only, 0600, added to
//! `.gitignore` — and never in the collection's files, which keep only the
//! variable's name (as Bruno does).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

pub const LOCAL_FILE: &str = ".phpide/http.local.json";

/// collection (path relative to the project) → environment → variable → value.
type Values = BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>;

#[derive(Debug, Clone, Default)]
pub struct Secrets {
    project: PathBuf,
    values: Values,
}

impl Secrets {
    /// The secrets of the project at `project` (none when the file is
    /// missing or unreadable).
    pub fn load(project: &Path) -> Secrets {
        let values = std::fs::read_to_string(project.join(LOCAL_FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.get("secrets").cloned())
            .and_then(|v| serde_json::from_value::<Values>(v).ok())
            .unwrap_or_default();
        Secrets {
            project: project.to_path_buf(),
            values,
        }
    }

    fn key(&self, collection: &Path) -> String {
        collection
            .strip_prefix(&self.project)
            .unwrap_or(collection)
            .to_string_lossy()
            .replace('\\', "/")
    }

    pub fn get(&self, collection: &Path, environment: &str, var: &str) -> Option<&str> {
        self.values
            .get(&self.key(collection))?
            .get(environment)?
            .get(var)
            .map(String::as_str)
    }

    /// Every secret of an environment.
    pub fn environment(&self, collection: &Path, environment: &str) -> BTreeMap<String, String> {
        self.values
            .get(&self.key(collection))
            .and_then(|c| c.get(environment))
            .cloned()
            .unwrap_or_default()
    }

    /// Sets (`Some`) or removes (`None`) a value and writes the file.
    pub fn set(
        &mut self,
        collection: &Path,
        environment: &str,
        var: &str,
        value: Option<&str>,
    ) -> io::Result<()> {
        let key = self.key(collection);
        let envs = self.values.entry(key.clone()).or_default();
        match value {
            Some(v) => {
                envs.entry(environment.to_string())
                    .or_default()
                    .insert(var.to_string(), v.to_string());
            }
            None => {
                if let Some(vars) = envs.get_mut(environment) {
                    vars.remove(var);
                    if vars.is_empty() {
                        envs.remove(environment);
                    }
                }
            }
        }
        if envs.is_empty() {
            self.values.remove(&key);
        }
        self.save()
    }

    /// An environment renamed (`Some`) or deleted (`None`).
    pub fn move_environment(
        &mut self,
        collection: &Path,
        from: &str,
        to: Option<&str>,
    ) -> io::Result<()> {
        let key = self.key(collection);
        let Some(envs) = self.values.get_mut(&key) else {
            return Ok(());
        };
        let Some(vars) = envs.remove(from) else {
            return Ok(());
        };
        if let Some(to) = to {
            envs.insert(to.to_string(), vars);
        }
        if envs.is_empty() {
            self.values.remove(&key);
        }
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let path = self.project.join(LOCAL_FILE);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        ensure_ignored(&self.project)?;
        let text = serde_json::to_string_pretty(&serde_json::json!({
            "version": 1,
            "secrets": self.values,
        }))
        .unwrap_or_default();
        phpide_core::fsutil::write_atomic(&path, format!("{text}\n").as_bytes())?;
        owner_only(&path)
    }
}

#[cfg(unix)]
fn owner_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn owner_only(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Adds the local file to the project's `.gitignore` (Git projects only).
pub fn ensure_ignored(project: &Path) -> io::Result<bool> {
    let path = project.join(".gitignore");
    if !project.join(".git").exists() && !path.exists() {
        return Ok(false);
    }
    let current = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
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
    text.push_str("# PHP IDE: HTTP Client secrets (this machine only)\n");
    text.push_str(&format!("/{LOCAL_FILE}\n"));
    phpide_core::fsutil::write_atomic(&path, text.as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_stay_in_the_ignored_local_file() {
        let dir = std::env::temp_dir().join(format!("phpide-http-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let collection = dir.join("http/shop");
        let mut secrets = Secrets::load(&dir);
        secrets
            .set(&collection, "Local", "apiKey", Some("k-123"))
            .unwrap();
        secrets
            .set(&collection, "Local", "other", Some("x"))
            .unwrap();
        secrets.set(&collection, "Local", "other", None).unwrap();
        let again = Secrets::load(&dir);
        assert_eq!(again.get(&collection, "Local", "apiKey"), Some("k-123"));
        assert_eq!(again.get(&collection, "Local", "other"), None);
        let text = std::fs::read_to_string(dir.join(LOCAL_FILE)).unwrap();
        assert!(text.contains("\"http/shop\""), "{text}");
        assert!(std::fs::read_to_string(dir.join(".gitignore"))
            .unwrap()
            .contains("/.phpide/http.local.json"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(LOCAL_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let mut secrets = again;
        secrets
            .move_environment(&collection, "Local", Some("Dev"))
            .unwrap();
        assert_eq!(
            Secrets::load(&dir).get(&collection, "Dev", "apiKey"),
            Some("k-123")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
