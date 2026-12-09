//! The model as SQL (37.4, 41.1): every table of the model created in a
//! dialect — the model's own or another one (40.2).
//!
//! Enums become `CREATE TYPE … AS ENUM` in PostgreSQL, `ENUM(…)` columns
//! in MySQL and MariaDB and a `CHECK (… IN …)` in SQLite; many-to-many
//! relations get a junction table; tables come referenced first, and the
//! foreign keys of a cycle are added after every table exists (SQLite
//! accepts them inline). Types and defaults are translated when the
//! dialect is not the model's, with a note for what may not carry over.

use super::types::{translate_default, translate_type};
use super::{Model, ModelTable};
use crate::ddl::{alter_script, generator, Script};
use crate::model::{Check, Column, Dialect, ForeignKey, Identity, PrimaryKey, Table};

/// One table to create: its schema and its definition in the target.
pub struct Planned {
    pub schema: Option<String>,
    pub table: Table,
}

/// Where the tables go: each table's own schema, or one schema for all
/// (the schema chosen when creating the model in a database).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement<'a> {
    OwnSchemas,
    Schema(&'a str),
}

/// The tables of the model as the target dialect creates them.
pub fn plan(model: &Model, target: Dialect, placement: Placement) -> (Vec<Planned>, Vec<String>) {
    let mut notes = Vec::new();
    let mut planned: Vec<Planned> = model
        .tables
        .iter()
        .map(|t| Planned {
            schema: schema_in(target, t, placement),
            table: table_in(model, t, target, placement, &mut notes),
        })
        .collect();
    for relation in &model.many_to_many {
        if let Some(junction) = junction(model, relation, target, placement) {
            notes.push(format!(
                "many-to-many {} <> {} becomes the table {}",
                relation.left, relation.right, junction.table.name
            ));
            planned.push(junction);
        }
    }
    notes.sort();
    notes.dedup();
    (planned, notes)
}

/// SQLite has no schemas in a file; MySQL's schema is the database.
fn schema_in(target: Dialect, table: &ModelTable, placement: Placement) -> Option<String> {
    match (placement, target) {
        (Placement::Schema(schema), _) => Some(schema.to_string()),
        (Placement::OwnSchemas, Dialect::PostgreSql) => {
            table.schema.clone().filter(|s| s != "public")
        }
        _ => None,
    }
}

fn table_in(
    model: &Model,
    source: &ModelTable,
    target: Dialect,
    placement: Placement,
    notes: &mut Vec<String>,
) -> Table {
    let mut table = source.table.clone();
    let from = model.dialect;
    let name = source.qualified();
    let mut checks = Vec::new();
    for column in &mut table.columns {
        if let Some(found) = model.enum_for(&column.data_type) {
            checks.extend(enum_column(column, found, target, placement));
            continue;
        }
        let (data_type, note) = translate_type(from, target, &column.data_type);
        column.data_type = data_type;
        push_note(notes, &name, &column.name, note);
        if let Some(default) = &column.default {
            let (text, note) = translate_default(from, target, default);
            column.default = Some(text);
            push_note(notes, &name, &column.name, note);
        }
        carry_identity(column, target, notes, &name);
    }
    table.checks.extend(checks);
    if target != Dialect::Sqlite {
        // Key columns are never NULL there; MySQL refuses one that says so
        // (SQLite reports `INTEGER PRIMARY KEY` columns as nullable).
        let keys = table.primary_key.as_ref().map(|k| k.columns.clone());
        for column in &mut table.columns {
            if keys.as_ref().is_some_and(|k| k.contains(&column.name)) {
                column.nullable = false;
            }
        }
    }
    if target == Dialect::Sqlite || target.is_mysql_family() {
        for key in &mut table.foreign_keys {
            key.referenced_schema = None;
        }
    }
    if target.is_mysql_family() {
        add_foreign_key_indexes(&mut table);
    }
    if target == Dialect::Sqlite {
        sqlite_table(&mut table, &name, notes);
    }
    table
}

/// An enum column in the target: a type of its own (PostgreSQL), an
/// inline ENUM (MySQL, MariaDB) or TEXT with a check (SQLite).
fn enum_column(
    column: &mut Column,
    found: &super::Enum,
    target: Dialect,
    placement: Placement,
) -> Option<Check> {
    let values: Vec<String> = found.values.iter().map(|v| v.name.clone()).collect();
    match target {
        Dialect::PostgreSql => column.data_type = postgres_enum_type(found, placement),
        Dialect::MySql | Dialect::MariaDb => {
            column.data_type = format!("ENUM({})", literals(&values));
        }
        Dialect::Sqlite => {
            let expression = format!("{} IN ({})", target.quote(&column.name), literals(&values));
            column.data_type = "TEXT".into();
            return Some(Check {
                name: None,
                expression,
            });
        }
    }
    None
}

/// What SQLite does differently: a lone INTEGER primary key is its rowid
/// (it fills itself, and is never NULL though SQLite reports it as
/// nullable, as it is written here), and it keeps no comments.
fn sqlite_table(table: &mut Table, name: &str, notes: &mut Vec<String>) {
    if let Some(key) = table.primary_key.clone().filter(|k| k.columns.len() == 1) {
        if let Some(column) = table.column_mut(&key.columns[0]) {
            if column.data_type.eq_ignore_ascii_case("INTEGER") {
                column.identity.get_or_insert(Identity::ByDefault);
                column.nullable = true;
            }
        }
    }
    let had = table.comment.take().is_some()
        | table
            .columns
            .iter_mut()
            .fold(false, |any, c| c.comment.take().is_some() | any);
    if had {
        notes.push(format!(
            "{name}: SQLite keeps no comments; the notes stay in the model"
        ));
    }
}

/// MySQL and MariaDB index every foreign key whose columns do not lead an
/// index already, named after the key (or its first column); the plan
/// says so, so the table reads back as planned.
fn add_foreign_key_indexes(table: &mut Table) {
    let mut added = Vec::new();
    for key in &table.foreign_keys {
        let leads = |columns: &[String]| {
            columns.len() >= key.columns.len() && columns[..key.columns.len()] == key.columns[..]
        };
        let covered = table
            .primary_key
            .as_ref()
            .is_some_and(|k| leads(&k.columns))
            || table
                .indexes
                .iter()
                .chain(&added)
                .any(|index: &crate::model::Index| {
                    let columns: Vec<String> = index
                        .parts
                        .iter()
                        .map_while(|p| p.column().map(str::to_string))
                        .collect();
                    leads(&columns)
                });
        if !covered {
            added.push(crate::model::Index {
                name: Some(key.name.clone().unwrap_or_else(|| key.columns[0].clone())),
                parts: key
                    .columns
                    .iter()
                    .cloned()
                    .map(crate::model::IndexPart::Column)
                    .collect(),
                ..crate::model::Index::default()
            });
        }
    }
    table.indexes.extend(added);
}

fn carry_identity(column: &mut Column, target: Dialect, notes: &mut Vec<String>, table: &str) {
    if column.identity == Some(Identity::Always) && target != Dialect::PostgreSql {
        column.identity = Some(Identity::ByDefault);
        notes.push(format!(
            "{table}.{}: GENERATED ALWAYS becomes an auto increment",
            column.name
        ));
    }
    if column.generated.is_some() && target != Dialect::PostgreSql {
        notes.push(format!(
            "{table}.{}: check the generated column's expression in {}",
            column.name,
            target.label()
        ));
    }
}

fn push_note(notes: &mut Vec<String>, table: &str, column: &str, note: Option<String>) {
    if let Some(note) = note {
        notes.push(format!("{table}.{column}: {note}"));
    }
}

fn postgres_enum_type(found: &super::Enum, placement: Placement) -> String {
    let simple = |name: &str| {
        name.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    let quote = |name: &str| {
        if simple(name) {
            name.to_string()
        } else {
            Dialect::PostgreSql.quote(name)
        }
    };
    let schema = match placement {
        Placement::Schema(schema) => Some(schema),
        Placement::OwnSchemas => found.schema.as_deref().filter(|s| *s != "public"),
    };
    match schema {
        Some(schema) => format!("{}.{}", quote(schema), quote(&found.name)),
        None => quote(&found.name),
    }
}

fn literals(values: &[String]) -> String {
    values
        .iter()
        .map(|v| format!("'{}'", v.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The junction table of a many-to-many relation: one column per key
/// column of each side, named `<table>_<column>`, both foreign keys and
/// the composite primary key.
fn junction(
    model: &Model,
    relation: &super::ManyToMany,
    target: Dialect,
    placement: Placement,
) -> Option<Planned> {
    let left = model.table(&relation.left)?;
    let right = model.table(&relation.right)?;
    let name = format!("{}_{}", left.table.name, right.table.name);
    let mut table = Table::named(name);
    let mut key_columns = Vec::new();
    for (side, columns) in [
        (left, &relation.left_columns),
        (right, &relation.right_columns),
    ] {
        let mut names = Vec::new();
        for column in columns {
            let data_type = side
                .table
                .column(column)
                .map(|c| translate_type(model.dialect, target, &c.data_type).0)
                .unwrap_or_else(|| "integer".into());
            let name = format!("{}_{}", side.table.name, column);
            table.columns.push(Column::new(&name, data_type).not_null());
            names.push(name);
        }
        key_columns.extend(names.clone());
        table.foreign_keys.push(ForeignKey {
            columns: names,
            referenced_table: side.table.name.clone(),
            referenced_columns: columns.clone(),
            ..ForeignKey::default()
        });
    }
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: key_columns,
    });
    if target.is_mysql_family() {
        add_foreign_key_indexes(&mut table);
    }
    Some(Planned {
        schema: schema_in(target, left, placement),
        table,
    })
}

/// The script that creates the whole model in `target`, each table in its
/// own schema.
pub fn create_script(model: &Model, target: Dialect) -> Script {
    create_script_in(model, target, Placement::OwnSchemas)
}

/// The script that creates the whole model in `target`.
pub fn create_script_in(model: &Model, target: Dialect, placement: Placement) -> Script {
    let (planned, notes) = plan(model, target, placement);
    let mut script = Script {
        transactional: target.transactional_ddl(),
        notes,
        ..Script::default()
    };
    if target == Dialect::PostgreSql {
        script.body.extend(postgres_prelude(model, placement));
    }
    let ordered = dependency_order(&planned);
    let mut created: Vec<&str> = Vec::new();
    let mut later = Vec::new();
    for item in ordered {
        let mut table = item.table.clone();
        if target != Dialect::Sqlite {
            let (ready, deferred): (Vec<_>, Vec<_>) =
                table.foreign_keys.iter().cloned().partition(|key| {
                    key.referenced_table == table.name
                        || created.contains(&key.referenced_table.as_str())
                        || !planned.iter().any(|p| p.table.name == key.referenced_table)
                });
            table.foreign_keys = ready;
            if !deferred.is_empty() {
                later.push((item.schema.clone(), table.clone(), item.table.clone()));
            }
        }
        script.extend(generator(target).create_table(item.schema.as_deref(), &table));
        created.push(&item.table.name);
    }
    for (schema, partial, full) in later {
        script.extend(alter_script(
            target,
            schema.as_deref(),
            &partial,
            &full,
            &[],
        ));
    }
    let mut seen = std::collections::HashSet::new();
    script.notes.retain(|note| seen.insert(note.clone()));
    script
}

/// Schemas and enum types, before the tables (PostgreSQL).
fn postgres_prelude(model: &Model, placement: Placement) -> Vec<String> {
    let mut statements = Vec::new();
    let own = placement == Placement::OwnSchemas;
    let mut schemas: Vec<&str> = model
        .tables
        .iter()
        .filter_map(|t| t.schema.as_deref())
        .chain(model.enums.iter().filter_map(|e| e.schema.as_deref()))
        .filter(|s| own && *s != "public")
        .collect();
    schemas.sort_unstable();
    schemas.dedup();
    for schema in schemas {
        statements.push(format!(
            "CREATE SCHEMA IF NOT EXISTS {}",
            Dialect::PostgreSql.quote(schema)
        ));
    }
    for found in &model.enums {
        let values: Vec<String> = found.values.iter().map(|v| v.name.clone()).collect();
        statements.push(format!(
            "CREATE TYPE {} AS ENUM ({})",
            postgres_enum_type(found, placement),
            literals(&values)
        ));
    }
    statements
}

/// Referenced tables before the tables that reference them; a cycle keeps
/// the model's order.
fn dependency_order(tables: &[Planned]) -> Vec<&Planned> {
    let mut ordered = Vec::new();
    let mut left: Vec<&Planned> = tables.iter().collect();
    while !left.is_empty() {
        let ready = left.iter().position(|item| {
            item.table.foreign_keys.iter().all(|key| {
                key.referenced_table == item.table.name
                    || !left.iter().any(|o| o.table.name == key.referenced_table)
            })
        });
        ordered.push(left.remove(ready.unwrap_or(0)));
    }
    ordered
}
