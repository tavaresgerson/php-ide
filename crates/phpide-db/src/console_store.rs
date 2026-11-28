//! Where SQL consoles keep their things (Phase 16): the text of each data
//! source's console, the query history of each data source and the data
//! source each `.sql` file is bound to. All in the user's data folder
//! (`$XDG_DATA_HOME/phpide/db`, or `~/.local/share/phpide/db`), never in the
//! project: none of it is shared with the team.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::console::History;

/// The data source (and schema) a `.sql` file runs against.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SqlBinding {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
}

/// Bound files by absolute path.
pub type Bindings = BTreeMap<String, SqlBinding>;

#[derive(serde::Serialize, serde::Deserialize)]
struct BindingsFile {
    format: u32,
    files: Bindings,
}

const FORMAT: u32 = 1;

#[derive(Debug, Clone)]
pub struct ConsoleStore {
    dir: PathBuf,
}

/// A file name from a data source id or name (no separators, no hidden
/// files).
fn safe(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').to_string();
    if cleaned.is_empty() {
        "console".into()
    } else {
        cleaned
    }
}

impl ConsoleStore {
    pub fn new(dir: PathBuf) -> Self {
        ConsoleStore { dir }
    }

    /// `$XDG_DATA_HOME/phpide/db`, or `~/.local/share/phpide/db`.
    pub fn user_default() -> Option<Self> {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".local/share"))
            })?;
        Some(Self::new(base.join("phpide").join("db")))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn consoles(&self) -> PathBuf {
        self.dir.join("consoles")
    }

    /// The console file of a data source, created empty the first time and
    /// named after it (the editor tab reads `main pg.sql`). A renamed data
    /// source keeps its console.
    pub fn console_file(&self, source_id: &str, name: &str) -> std::io::Result<PathBuf> {
        let dir = self.consoles().join(safe(source_id));
        std::fs::create_dir_all(&dir)?;
        let wanted = dir.join(format!("{}.sql", safe(name)));
        if wanted.exists() {
            return Ok(wanted);
        }
        let previous = std::fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "sql"));
        match previous {
            Some(previous) => std::fs::rename(previous, &wanted)?,
            None => std::fs::write(&wanted, "")?,
        }
        Ok(wanted)
    }

    /// The data source whose console `path` is.
    pub fn console_source(&self, path: &Path) -> Option<String> {
        let relative = path.strip_prefix(self.consoles()).ok()?;
        let mut parts = relative.components();
        let id = parts.next()?.as_os_str().to_str()?.to_string();
        parts.next()?;
        parts.next().is_none().then_some(id)
    }

    fn history_path(&self, source_id: &str) -> PathBuf {
        self.dir
            .join("history")
            .join(format!("{}.json", safe(source_id)))
    }

    pub fn load_history(&self, source_id: &str) -> History {
        History::load(&self.history_path(source_id))
    }

    pub fn save_history(&self, source_id: &str, history: &History) -> std::io::Result<()> {
        history.save(&self.history_path(source_id))
    }

    fn bindings_path(&self) -> PathBuf {
        self.dir.join("bindings.json")
    }

    /// Every bound file; an unreadable file is no binding.
    pub fn bindings(&self) -> Bindings {
        std::fs::read(self.bindings_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BindingsFile>(&bytes).ok())
            .filter(|file| file.format == FORMAT)
            .map(|file| file.files)
            .unwrap_or_default()
    }

    pub fn save_bindings(&self, files: &Bindings) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let file = BindingsFile {
            format: FORMAT,
            files: files.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
        phpide_core::fsutil::write_atomic(&self.bindings_path(), &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::HistoryEntry;
    use std::time::Duration;

    #[test]
    fn consoles_history_and_bindings_live_in_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConsoleStore::new(dir.path().join("db"));
        let console = store.console_file("ds-1-2-0", "main pg").unwrap();
        assert_eq!(console.file_name().unwrap(), "main pg.sql");
        std::fs::write(&console, "SELECT 1;\n").unwrap();
        assert_eq!(store.console_source(&console).as_deref(), Some("ds-1-2-0"));
        assert_eq!(store.console_source(Path::new("/work/app/q.sql")), None);
        // Renamed data source: same console, new name.
        let renamed = store.console_file("ds-1-2-0", "prod/main").unwrap();
        assert_eq!(renamed.file_name().unwrap(), "prod_main.sql");
        assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "SELECT 1;\n");
        assert!(!console.exists());

        let mut history = History::default();
        history.push(HistoryEntry::now(
            "SELECT 1",
            Duration::ZERO,
            "1 row".into(),
        ));
        store.save_history("ds-1-2-0", &history).unwrap();
        assert_eq!(store.load_history("ds-1-2-0"), history);
        assert!(store.load_history("other").is_empty());

        assert!(store.bindings().is_empty());
        let mut files = Bindings::new();
        files.insert(
            "/work/app/q.sql".into(),
            SqlBinding {
                source: "ds-1-2-0".into(),
                schema: Some("public".into()),
            },
        );
        store.save_bindings(&files).unwrap();
        assert_eq!(store.bindings(), files);
    }
}
