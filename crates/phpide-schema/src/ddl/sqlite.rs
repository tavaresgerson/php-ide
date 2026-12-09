//! SQLite DDL. `ALTER TABLE` here only renames, adds a plain column and
//! drops an unreferenced one; anything else (a type, a key, a check, a
//! `NOT NULL`) rebuilds the table the way SQLite's documentation describes:
//! create the new table, copy the rows, drop the old one, rename, and
//! create the indexes and triggers again — all shown in the script.

use super::common::{
    constraint_elements, create_table_statement, index_name, index_parts, is_unique_constraint,
    predicate_clause, qualified,
};
use super::{DdlDialect, Script};
use crate::diff::Change;
use crate::model::{Column, Dialect, Index, Table};
use crate::sql;

const D: Dialect = Dialect::Sqlite;

/// Prefix of the table a rebuild copies into.
const REBUILD_PREFIX: &str = "_phpide_new_";

pub(super) struct Sqlite;

impl DdlDialect for Sqlite {
    fn dialect(&self) -> Dialect {
        D
    }

    fn create_table(&self, schema: Option<&str>, table: &Table) -> Script {
        let mut script = Script::new(D);
        script
            .body
            .push(create_statement(schema, &table.name, table));
        script
            .body
            .extend(index_statements(schema, &table.name, table));
        script
    }

    fn drop_table(&self, schema: Option<&str>, table: &str) -> Script {
        let mut script = Script::new(D);
        script
            .body
            .push(format!("DROP TABLE {}", qualified(D, schema, table)));
        script
    }

    fn alter_table(
        &self,
        schema: Option<&str>,
        old: &Table,
        new: &Table,
        changes: &[Change],
    ) -> Script {
        let changes: Vec<&Change> = changes.iter().filter(|change| !is_noop(change)).collect();
        if changes.iter().all(|change| in_place(old, change)) {
            let mut script = Script::new(D);
            let name = qualified(D, schema, &new.name);
            for change in changes {
                script
                    .body
                    .extend(in_place_statement(schema, &name, new, change));
            }
            return script;
        }
        rebuild(schema, old, new, &renames_of(&changes))
    }
}

/// `CREATE TABLE` under `name`, with the definition of `table`.
fn create_statement(schema: Option<&str>, name: &str, table: &Table) -> String {
    let mut elements: Vec<String> = table.columns.iter().map(column_definition).collect();
    elements.extend(constraint_elements(D, schema, table));
    create_table_statement(&qualified(D, schema, name), &elements, "")
}

/// `CREATE INDEX` for the indexes that are not table constraints.
fn index_statements(schema: Option<&str>, table_name: &str, table: &Table) -> Vec<String> {
    table
        .indexes
        .iter()
        .filter(|index| !is_unique_constraint(index))
        .map(|index| create_index(schema, table_name, index))
        .collect()
}

/// `"name" type [NOT NULL] [DEFAULT …] [GENERATED …]`. The rowid alias
/// needs no clause: an `INTEGER` primary key is one.
fn column_definition(column: &Column) -> String {
    let mut definition = D.quote(&column.name);
    if !column.data_type.is_empty() {
        definition.push(' ');
        definition.push_str(&column.data_type);
    }
    if !column.nullable {
        definition.push_str(" NOT NULL");
    }
    if let Some(default) = &column.default {
        definition.push_str(&format!(" DEFAULT {}", default_expression(default)));
    }
    if let Some(clause) = &column.generated {
        definition.push_str(&format!(" GENERATED {clause}"));
    }
    definition
}

/// Literals as they are; any other expression in parentheses.
fn default_expression(default: &str) -> String {
    let text = default.trim();
    let upper = text.to_ascii_uppercase();
    let literal = text.parse::<f64>().is_ok()
        || text.starts_with('\'')
        || upper.starts_with("X'")
        || matches!(
            upper.as_str(),
            "NULL" | "TRUE" | "FALSE" | "CURRENT_TIME" | "CURRENT_DATE" | "CURRENT_TIMESTAMP"
        );
    if literal {
        text.to_string()
    } else {
        sql::parenthesized(text)
    }
}

fn create_index(schema: Option<&str>, table: &str, index: &Index) -> String {
    format!(
        "CREATE {}INDEX {} ON {} {}{}",
        if index.unique { "UNIQUE " } else { "" },
        qualified(D, schema, &index_name(table, index)),
        D.quote(table),
        index_parts(D, index),
        predicate_clause(index)
    )
}

/// Changes SQLite has nothing to write for (it keeps no comments).
fn is_noop(change: &Change) -> bool {
    match change {
        Change::SetTableComment(_) => true,
        Change::AlterColumn(column) => !column.changes_definition(),
        _ => false,
    }
}

/// Whether `ALTER TABLE` (or `CREATE`/`DROP INDEX`) does it.
fn in_place(old: &Table, change: &Change) -> bool {
    match change {
        Change::RenameTable { .. } | Change::RenameColumn { .. } => true,
        Change::AddIndex(index) | Change::DropIndex(index) => !is_unique_constraint(index),
        Change::AddColumn(column) => can_add(column),
        Change::DropColumn(column) => {
            let in_check = old.checks.iter().any(|check| {
                sql::canonical_expression(&check.expression)
                    .contains(&column.name.to_ascii_lowercase())
            });
            let constrained = old.in_primary_key(&column.name)
                || old
                    .foreign_keys
                    .iter()
                    .any(|key| key.columns.contains(&column.name))
                || old
                    .indexes
                    .iter()
                    .filter(|index| is_unique_constraint(index))
                    .any(|index| {
                        index
                            .parts
                            .iter()
                            .any(|part| part.column() == Some(&column.name))
                    });
            !in_check && !constrained
        }
        _ => false,
    }
}

/// `ADD COLUMN` takes no key, no stored generation, no expression default,
/// and `NOT NULL` only with a non-NULL default.
fn can_add(column: &Column) -> bool {
    let default = column.default.as_deref().map(default_expression);
    let constant = default
        .as_deref()
        .is_none_or(|d| !d.starts_with('(') && !d.starts_with("CURRENT_"));
    let not_null_ok = column.nullable
        || default
            .as_deref()
            .is_some_and(|d| !d.eq_ignore_ascii_case("NULL"));
    let generated_ok = column
        .generated
        .as_deref()
        .is_none_or(|clause| !clause.to_ascii_uppercase().ends_with("STORED"));
    constant && not_null_ok && generated_ok && column.identity.is_none()
}

fn in_place_statement(
    schema: Option<&str>,
    name: &str,
    table: &Table,
    change: &Change,
) -> Option<String> {
    Some(match change {
        Change::RenameTable { from, to } => {
            format!(
                "ALTER TABLE {} RENAME TO {}",
                qualified(D, schema, from),
                D.quote(to)
            )
        }
        Change::RenameColumn { from, to } => {
            format!(
                "ALTER TABLE {name} RENAME COLUMN {} TO {}",
                D.quote(from),
                D.quote(to)
            )
        }
        Change::AddColumn(column) => format!(
            "ALTER TABLE {name} ADD COLUMN {}",
            column_definition(column)
        ),
        Change::DropColumn(column) => {
            format!("ALTER TABLE {name} DROP COLUMN {}", D.quote(&column.name))
        }
        Change::AddIndex(index) => create_index(schema, &table.name, index),
        Change::DropIndex(index) => {
            format!(
                "DROP INDEX {}",
                qualified(D, schema, &index_name(&table.name, index))
            )
        }
        _ => return None,
    })
}

fn renames_of(changes: &[&Change]) -> Vec<(String, String)> {
    changes
        .iter()
        .filter_map(|change| match change {
            Change::RenameColumn { from, to } => Some((from.clone(), to.clone())),
            _ => None,
        })
        .collect()
}

/// The 12 steps of SQLite's "Making Other Kinds Of Table Schema Changes".
fn rebuild(schema: Option<&str>, old: &Table, new: &Table, renames: &[(String, String)]) -> Script {
    let mut script = Script::new(D);
    script.notes.push(format!(
        "SQLite cannot make this change with ALTER TABLE: \"{}\" is rebuilt (new table, copy, swap).",
        new.name
    ));
    script.foreign_keys_off = true;
    script.before.push("PRAGMA foreign_keys = OFF".into());
    script.before.push("PRAGMA legacy_alter_table = ON".into());
    let temporary = format!("{REBUILD_PREFIX}{}", new.name);
    script.body.push(create_statement(schema, &temporary, new));
    script
        .body
        .extend(copy_rows(schema, &temporary, old, new, renames));
    script
        .body
        .push(format!("DROP TABLE {}", qualified(D, schema, &old.name)));
    script.body.push(format!(
        "ALTER TABLE {} RENAME TO {}",
        qualified(D, schema, &temporary),
        D.quote(&new.name)
    ));
    script.body.extend(index_statements(schema, &new.name, new));
    if old.name != new.name && !old.triggers.is_empty() {
        script
            .notes
            .push("The table's triggers still name it by its old name; review them.".into());
    }
    script.body.extend(
        old.triggers
            .iter()
            .map(|sql| sql.trim().trim_end_matches(';').to_string()),
    );
    script.after.push("PRAGMA legacy_alter_table = OFF".into());
    script
}

/// `INSERT INTO new (…) SELECT … FROM old` for the columns on both sides.
fn copy_rows(
    schema: Option<&str>,
    temporary: &str,
    old: &Table,
    new: &Table,
    renames: &[(String, String)],
) -> Option<String> {
    let old_name = |name: &str| -> String {
        renames
            .iter()
            .find(|(_, to)| to == name)
            .map(|(from, _)| from.clone())
            .unwrap_or_else(|| name.to_string())
    };
    let pairs: Vec<(String, String)> = new
        .columns
        .iter()
        .filter(|column| column.generated.is_none())
        .map(|column| (column.name.clone(), old_name(&column.name)))
        .filter(|(_, source)| old.column(source).is_some_and(|c| c.generated.is_none()))
        .collect();
    if pairs.is_empty() {
        return None;
    }
    let targets: Vec<String> = pairs.iter().map(|(to, _)| D.quote(to)).collect();
    let sources: Vec<String> = pairs.iter().map(|(_, from)| D.quote(from)).collect();
    Some(format!(
        "INSERT INTO {} ({}) SELECT {} FROM {}",
        qualified(D, schema, temporary),
        targets.join(", "),
        sources.join(", "),
        qualified(D, schema, &old.name)
    ))
}
