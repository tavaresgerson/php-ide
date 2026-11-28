//! On-disk cache of each data source's catalog (D12: `~/.cache/phpide/db`).
//! The explorer shows the last known catalog at once and refreshes it in the
//! background; nothing here is needed to connect, so a missing, unreadable or
//! outdated file is simply ignored.

use std::collections::BTreeMap;
use std::path::PathBuf;

use phpide_core::{Component, ErrorKind, IdeError};
use serde::{Deserialize, Serialize};

use crate::introspect::{Schema, SchemaList};

/// Bumped when the model changes shape: older files are ignored.
const FORMAT: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CachedCatalog {
    pub list: Option<SchemaList>,
    /// Schemas read so far, by name.
    pub schemas: BTreeMap<String, Schema>,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    format: u32,
    catalog: CachedCatalog,
}

#[derive(Debug, Clone)]
pub struct CatalogCache {
    dir: PathBuf,
}

impl CatalogCache {
    pub fn new(dir: PathBuf) -> Self {
        CatalogCache { dir }
    }

    /// `$XDG_CACHE_HOME/phpide/db`, or `~/.cache/phpide/db`.
    pub fn user_default() -> Option<Self> {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".cache"))
            })?;
        Some(Self::new(base.join("phpide").join("db")))
    }

    fn path(&self, source_id: &str) -> PathBuf {
        let safe: String = source_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{safe}.json"))
    }

    pub fn load(&self, source_id: &str) -> Option<CachedCatalog> {
        let bytes = std::fs::read(self.path(source_id)).ok()?;
        let file: CacheFile = serde_json::from_slice(&bytes).ok()?;
        (file.format == FORMAT).then_some(file.catalog)
    }

    pub fn store(&self, source_id: &str, catalog: &CachedCatalog) -> Result<(), IdeError> {
        let failed = |operation: &str, detail: String| {
            IdeError::new(
                Component::Db,
                operation.to_string(),
                ErrorKind::Io,
                "could not save the catalog cache",
                "check the free space of ~/.cache; the explorer still works without it",
            )
            .with_detail(detail)
        };
        std::fs::create_dir_all(&self.dir)
            .map_err(|error| failed("catalog_cache.mkdir", error.to_string()))?;
        let json = serde_json::to_vec(&CacheFile {
            format: FORMAT,
            catalog: catalog.clone(),
        })
        .map_err(|error| failed("catalog_cache.serialize", error.to_string()))?;
        phpide_core::fsutil::write_atomic(&self.path(source_id), &json)
            .map_err(|error| failed("catalog_cache.write", error.to_string()))
    }

    /// Drops the cache of a removed data source.
    pub fn forget(&self, source_id: &str) {
        let _ = std::fs::remove_file(self.path(source_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::introspect::{Column, SchemaEntry, Table, TableKind};

    #[test]
    fn catalogs_round_trip_and_odd_files_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let cache = CatalogCache::new(dir.path().join("db"));
        assert_eq!(cache.load("ds-1"), None);

        let mut catalog = CachedCatalog {
            list: Some(SchemaList {
                schemas: vec![SchemaEntry {
                    name: "public".into(),
                    system: false,
                }],
                current: Some("public".into()),
            }),
            schemas: BTreeMap::new(),
        };
        catalog.schemas.insert(
            "public".into(),
            Schema {
                name: "public".into(),
                tables: vec![Table {
                    name: "users".into(),
                    kind: TableKind::Table,
                    comment: Some("People".into()),
                    columns: vec![Column {
                        name: "id".into(),
                        type_name: "integer".into(),
                        nullable: false,
                        default: None,
                        comment: None,
                        auto_increment: true,
                        generated: Some("ALWAYS AS IDENTITY".into()),
                    }],
                    primary_key: None,
                    foreign_keys: Vec::new(),
                    indexes: Vec::new(),
                    checks: Vec::new(),
                    triggers: Vec::new(),
                }],
                ..Default::default()
            },
        );
        cache.store("ds-1/../x", &catalog).unwrap();
        assert_eq!(cache.load("ds-1/../x"), Some(catalog));
        // The id never escapes the cache directory.
        assert!(dir.path().join("db/ds-1____x.json").exists());

        std::fs::write(
            dir.path().join("db/ds-2.json"),
            b"{\"format\":999,\"catalog\":{}}",
        )
        .unwrap();
        assert_eq!(cache.load("ds-2"), None);
        std::fs::write(dir.path().join("db/ds-3.json"), b"not json").unwrap();
        assert_eq!(cache.load("ds-3"), None);

        cache.forget("ds-1/../x");
        assert_eq!(cache.load("ds-1/../x"), None);
    }
}
