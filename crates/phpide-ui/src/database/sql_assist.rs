//! Help while writing SQL (16.3), from the explorer's cached catalog:
//! completion, unknown names underlined, Go to Declaration (Ctrl+B) to the
//! object in the explorer and Quick Documentation (Ctrl+Q) with columns and
//! types.

use std::path::Path;
use std::sync::Arc;

use phpide_db::introspect::TableKind;
use phpide_lsp::CompletionItem;
use phpide_sql::catalog::{
    Catalog as SqlCatalog, CatalogColumn, CatalogForeignKey, CatalogSchema, CatalogTable,
};
use phpide_sql::complete::{self, Kind, Target};

use super::explorer::{Folder, Group, Node, ObjectKind};
use super::DatabaseState;
use crate::PhpIdeApp;

/// Completion kinds of SQL items (outside the LSP range; the popup has a
/// badge for each).
pub(crate) const KIND_TABLE: u64 = 101;
pub(crate) const KIND_VIEW: u64 = 102;
pub(crate) const KIND_COLUMN: u64 = 103;
pub(crate) const KIND_SCHEMA: u64 = 104;
pub(crate) const KIND_JOIN: u64 = 105;
pub(crate) const KIND_ALIAS: u64 = 106;

/// Files larger than this are not checked for unknown names.
const CHECK_LIMIT: usize = 512 * 1024;

impl DatabaseState {
    /// The catalog `path` completes against (cached until the explorer reads
    /// the data source again). Starts reading it when nothing is known yet.
    pub(crate) fn sql_catalog(&mut self, path: &Path) -> Option<Arc<SqlCatalog>> {
        let binding = self.sql_binding(path)?;
        let id = binding.source.clone();
        let known = self.catalogs.get(&id).is_some_and(|c| c.list.is_some());
        if !known && !self.is_connected(&id) {
            self.connect(&id);
        }
        // The console's schema must be read to complete in it.
        let wanted = binding
            .schema
            .clone()
            .or_else(|| self.catalogs.get(&id)?.list.as_ref()?.current.clone());
        if let Some(schema) = &wanted {
            let catalog = self.catalogs.get(&id);
            let missing = catalog.is_some_and(|c| {
                c.list.is_some()
                    && !c.schemas.contains_key(schema)
                    && !c.loading.contains(schema)
                    && !c.failed.contains_key(schema)
            });
            if missing {
                self.load_schema(&id, schema);
            }
        }
        let catalog = self.catalogs.get(&id)?;
        let mut search_path: Vec<String> = Vec::new();
        for schema in [
            binding.schema.clone(),
            catalog.list.as_ref().and_then(|l| l.current.clone()),
        ]
        .into_iter()
        .flatten()
        {
            if !search_path.contains(&schema) {
                search_path.push(schema);
            }
        }
        if self
            .source(&id)
            .is_some_and(|s| s.driver == phpide_db::DriverKind::PostgreSql)
            && !search_path.iter().any(|s| s == "public")
        {
            search_path.push("public".into());
        }
        let key = (catalog.revision, search_path.clone());
        if let Some((cached_key, cached)) = self.sql.catalogs.get(&id) {
            if *cached_key == key {
                return Some(cached.clone());
            }
        }
        let built = Arc::new(build_catalog(catalog, search_path));
        self.sql.catalogs.insert(id, (key, built.clone()));
        Some(built)
    }
}

/// The completion model of an explorer catalog.
fn build_catalog(catalog: &super::Catalog, search_path: Vec<String>) -> SqlCatalog {
    let mut names: Vec<String> = catalog
        .list
        .as_ref()
        .map(|list| {
            list.schemas
                .iter()
                .filter(|s| !s.system)
                .map(|s| s.name.clone())
                .collect()
        })
        .unwrap_or_default();
    for name in catalog.schemas.keys() {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    let schemas = names
        .into_iter()
        .map(|name| match catalog.schemas.get(&name) {
            Some(schema) => CatalogSchema {
                name: name.clone(),
                loaded: true,
                tables: schema
                    .tables
                    .iter()
                    .map(|table| {
                        let primary: Vec<&String> = table
                            .primary_key
                            .as_ref()
                            .map(|key| key.columns.iter().collect())
                            .unwrap_or_default();
                        CatalogTable {
                            name: table.name.clone(),
                            view: table.kind != TableKind::Table,
                            comment: table.comment.clone(),
                            columns: table
                                .columns
                                .iter()
                                .map(|column| CatalogColumn {
                                    name: column.name.clone(),
                                    type_name: column.type_name.clone(),
                                    nullable: column.nullable,
                                    primary_key: primary.contains(&&column.name),
                                })
                                .collect(),
                            foreign_keys: table
                                .foreign_keys
                                .iter()
                                .map(|key| CatalogForeignKey {
                                    columns: key.columns.clone(),
                                    schema: key.referenced_schema.clone(),
                                    table: key.referenced_table.clone(),
                                    referenced: key.referenced_columns.clone(),
                                })
                                .collect(),
                        }
                    })
                    .collect(),
                routines: schema.routines.iter().map(|r| r.name.clone()).collect(),
            },
            None => CatalogSchema {
                name,
                loaded: false,
                ..Default::default()
            },
        })
        .collect();
    SqlCatalog {
        schemas,
        search_path,
    }
}

fn item_kind(kind: Kind) -> u64 {
    match kind {
        Kind::Keyword => 14,
        Kind::Function => 3,
        Kind::Schema => KIND_SCHEMA,
        Kind::Table => KIND_TABLE,
        Kind::View => KIND_VIEW,
        Kind::Column => KIND_COLUMN,
        Kind::Join => KIND_JOIN,
        Kind::Alias => KIND_ALIAS,
    }
}

impl PhpIdeApp {
    /// The active buffer when it is SQL: its index and path.
    fn active_sql(&self) -> Option<(usize, std::path::PathBuf)> {
        let index = self.ws.active;
        let buffer = self.ws.buffers.get(index)?;
        if !super::is_sql(&self.editors.detect(buffer)) {
            return None;
        }
        Some((index, buffer.path.clone()?))
    }

    /// Completion in a SQL file; whether the active buffer was SQL.
    pub(crate) fn start_sql_completion(&mut self, explicit: bool) -> bool {
        let Some((index, path)) = self.active_sql() else {
            return false;
        };
        let dialect = self.db.sql_dialect(&path);
        let catalog = self.db.sql_catalog(&path).unwrap_or_default();
        let document = &self.ws.buffers[index].document;
        let rope = document.rope();
        let text = rope.to_string();
        let cursor = self.cursor_char.min(rope.len_chars());
        let completion = complete::complete(&text, rope.char_to_byte(cursor), dialect, &catalog);
        if completion.items.is_empty() {
            if explicit {
                self.ws.message = "No suggestions".into();
            }
            self.close_completion();
            return true;
        }
        let items: Vec<CompletionItem> = completion
            .items
            .into_iter()
            .enumerate()
            .map(|(order, item)| CompletionItem {
                filter_text: item.label.clone(),
                sort_text: format!("{}{order:05}", item.rank),
                kind: item_kind(item.kind),
                detail: item.detail,
                documentation: None,
                deprecated: false,
                preselect: false,
                raw: serde_json::json!({ "label": item.label, "insertText": item.insert }),
                label: item.label,
            })
            .collect();
        let word_start = rope.byte_to_char(completion.word_start);
        self.completion
            .begin_local(&path, word_start, completion.word, items);
        true
    }

    /// Typing in a SQL file: `.` and the first letter of a word open the
    /// completion. Whether the active buffer was SQL.
    pub(crate) fn sql_typed(&mut self, last: char) -> bool {
        if self.active_sql().is_none() {
            return false;
        }
        if last == '.' {
            self.start_sql_completion(false);
        } else if !self.completion.open
            && self.settings.completion_auto_popup
            && (last.is_alphabetic() || last == '_')
        {
            let buffer = &self.ws.buffers[self.ws.active];
            let cursor = self.cursor_char.min(buffer.document.len_chars());
            let (word, _) = crate::completion::word_before(&buffer.document, cursor);
            if word.chars().count() == 1 {
                self.start_sql_completion(false);
            }
        }
        true
    }

    /// Unknown tables and columns of the SQL file in buffer `index`, as
    /// warnings (when its text or the catalog changed).
    pub(crate) fn sql_check(&mut self, index: usize, path: &Path) {
        let revision = self.ws.buffers[index].document.revision();
        let Some(catalog) = self.db.sql_catalog(path) else {
            return;
        };
        let stamp = (revision, Arc::as_ptr(&catalog) as usize);
        if self.db.sql.file(path).checked == Some(stamp) {
            return;
        }
        self.db.sql.file(path).checked = Some(stamp);
        let rope = self.ws.buffers[index].document.rope().clone();
        if rope.len_bytes() > CHECK_LIMIT {
            return;
        }
        let text = rope.to_string();
        let dialect = self.db.sql_dialect(path);
        let diagnostics = complete::check(&text, dialect, &catalog)
            .into_iter()
            .map(|problem| {
                let at = rope.byte_to_char(problem.range.start);
                let line = rope.char_to_line(at);
                phpide_core::Diagnostic {
                    path: path.to_path_buf(),
                    line: line + 1,
                    col: at - rope.line_to_char(line) + 1,
                    message: problem.message,
                    severity: phpide_core::Severity::Warning,
                    source: "SQL".into(),
                }
            })
            .collect();
        self.ws.set_diagnostics(path, revision, diagnostics);
    }

    /// The object named at the caret of the active SQL file.
    fn sql_target(&mut self) -> Option<(String, Target)> {
        let (index, path) = self.active_sql()?;
        let source = self.db.sql_binding(&path)?.source;
        let dialect = self.db.sql_dialect(&path);
        let catalog = self.db.sql_catalog(&path)?;
        let rope = self.ws.buffers[index].document.rope();
        let cursor = self.cursor_char.min(rope.len_chars());
        let target = complete::resolve(
            &rope.to_string(),
            rope.char_to_byte(cursor),
            dialect,
            &catalog,
        )?;
        Some((source, target))
    }

    /// Quick Documentation in a SQL file: `None` when the active buffer is
    /// not SQL; `Some(None)` when nothing is known of the name.
    pub(crate) fn sql_documentation(&mut self) -> Option<Option<String>> {
        let (_, path) = self.active_sql()?;
        let catalog = self.db.sql_catalog(&path);
        Some(
            self.sql_target()
                .and_then(|(_, target)| complete::describe(catalog.as_deref()?, &target)),
        )
    }

    /// Go to Declaration in a SQL file: the object in the explorer. Whether
    /// the active buffer was SQL.
    pub(crate) fn sql_goto_declaration(&mut self) -> bool {
        if self.active_sql().is_none() {
            return false;
        }
        let Some((id, target)) = self.sql_target() else {
            self.ws.message = "Not a known table, column or schema".into();
            return true;
        };
        let (schema, table, column) = match &target {
            Target::Schema(schema) => (schema.clone(), None, None),
            Target::Table { schema, table } => (schema.clone(), Some(table.clone()), None),
            Target::Column {
                schema,
                table,
                column,
            } => (schema.clone(), Some(table.clone()), Some(column.clone())),
        };
        let kind = table.as_ref().and_then(|table| {
            let found = self
                .db
                .catalogs
                .get(&id)?
                .schemas
                .get(&schema)?
                .table(table)?;
            Some(match found.kind {
                TableKind::Table => (ObjectKind::Table, Group::Tables),
                TableKind::View => (ObjectKind::View, Group::Views),
                TableKind::MaterializedView => {
                    (ObjectKind::MaterializedView, Group::MaterializedViews)
                }
            })
        });
        let tree = &mut self.db.tree;
        tree.expanded.insert(Node::Source(id.clone()));
        let mut selected = Node::Schema(id.clone(), schema.clone());
        if let (Some(table), Some((object, group))) = (&table, kind) {
            tree.expanded.insert(selected.clone());
            tree.expanded
                .insert(Node::Group(id.clone(), schema.clone(), group));
            selected = Node::Object(id.clone(), schema.clone(), object, table.clone());
            if let Some(column) = &column {
                tree.expanded.insert(selected.clone());
                tree.expanded.insert(Node::Folder(
                    id.clone(),
                    schema.clone(),
                    table.clone(),
                    Folder::Columns,
                ));
                selected = Node::Item(
                    id.clone(),
                    schema.clone(),
                    table.clone(),
                    Folder::Columns,
                    column.clone(),
                );
            }
        }
        tree.selected = Some(selected);
        tree.reveal = true;
        self.tw
            .set_visible(crate::toolwindows::ToolWindow::Database, true);
        true
    }
}
