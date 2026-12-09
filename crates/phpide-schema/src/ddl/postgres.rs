//! PostgreSQL DDL: identity columns, named constraints, `CREATE INDEX` and
//! `COMMENT ON` apart from the table, `ALTER COLUMN … TYPE … USING`.

use super::common::{
    check_clause, constraint_elements, create_table_statement, foreign_key_clause, index_name,
    index_parts, is_unique_constraint, predicate_clause, primary_key_clause, qualified,
    unique_clause,
};
use super::{DdlDialect, Script};
use crate::diff::{Change, ColumnChange};
use crate::model::{Column, Dialect, Identity, Index, Table};
use crate::sql;

const D: Dialect = Dialect::PostgreSql;

pub(super) struct Postgres;

impl DdlDialect for Postgres {
    fn dialect(&self) -> Dialect {
        D
    }

    fn create_table(&self, schema: Option<&str>, table: &Table) -> Script {
        let mut script = Script::new(D);
        let name = qualified(D, schema, &table.name);
        let mut elements: Vec<String> = table.columns.iter().map(column_definition).collect();
        elements.extend(constraint_elements(D, schema, table));
        script
            .body
            .push(create_table_statement(&name, &elements, ""));
        for index in table
            .indexes
            .iter()
            .filter(|index| !is_unique_constraint(index))
        {
            script.body.push(create_index(schema, &table.name, index));
        }
        script
            .body
            .extend(comment_on_table(&name, table.comment.as_deref()));
        for column in &table.columns {
            script.body.extend(comment_on_column(&name, column));
        }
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
        _old: &Table,
        new: &Table,
        changes: &[Change],
    ) -> Script {
        let mut script = Script::new(D);
        let name = qualified(D, schema, &new.name);
        let alter = |clause: String| format!("ALTER TABLE {name} {clause}");
        for change in changes {
            match change {
                Change::RenameTable { from, to } => script.body.push(format!(
                    "ALTER TABLE {} RENAME TO {}",
                    qualified(D, schema, from),
                    D.quote(to)
                )),
                Change::DropForeignKey(key) => script
                    .body
                    .extend(drop_constraint(&alter, key.name.as_deref())),
                Change::DropCheck(check) => script
                    .body
                    .extend(drop_constraint(&alter, check.name.as_deref())),
                Change::DropIndex(index) => script
                    .body
                    .push(drop_index(schema, &new.name, index, &alter)),
                Change::DropPrimaryKey(key) => {
                    let fallback = format!("{}_pkey", new.name);
                    let key_name = key.name.clone().unwrap_or(fallback);
                    script.body.extend(drop_constraint(&alter, Some(&key_name)));
                }
                Change::RenameColumn { from, to } => script.body.push(alter(format!(
                    "RENAME COLUMN {} TO {}",
                    D.quote(from),
                    D.quote(to)
                ))),
                Change::DropColumn(column) => script
                    .body
                    .push(alter(format!("DROP COLUMN {}", D.quote(&column.name)))),
                Change::AddColumn(column) => {
                    script
                        .body
                        .push(alter(format!("ADD COLUMN {}", column_definition(column))));
                    script.body.extend(comment_on_column(&name, column));
                }
                Change::AlterColumn(change) => script.body.extend(alter_column(&name, change)),
                Change::AddPrimaryKey(key) => script
                    .body
                    .push(alter(format!("ADD {}", primary_key_clause(D, key)))),
                Change::AddIndex(index) if is_unique_constraint(index) => script
                    .body
                    .push(alter(format!("ADD {}", unique_clause(D, index)))),
                Change::AddIndex(index) => script.body.push(create_index(schema, &new.name, index)),
                Change::AddCheck(check) => script
                    .body
                    .push(alter(format!("ADD {}", check_clause(D, check)))),
                Change::AddForeignKey(key) => script
                    .body
                    .push(alter(format!("ADD {}", foreign_key_clause(D, schema, key)))),
                Change::SetTableComment(comment) => script.body.push(format!(
                    "COMMENT ON TABLE {name} IS {}",
                    comment
                        .as_deref()
                        .map(sql::literal)
                        .unwrap_or_else(|| "NULL".into())
                )),
            }
        }
        script
    }
}

/// `"name" type [GENERATED …] [DEFAULT …] [NOT NULL]`.
fn column_definition(column: &Column) -> String {
    let mut definition = format!("{} {}", D.quote(&column.name), column.data_type);
    match (column.identity, &column.generated) {
        (Some(Identity::Always), _) => definition.push_str(" GENERATED ALWAYS AS IDENTITY"),
        (Some(Identity::ByDefault), _) => definition.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
        (None, Some(clause)) => definition.push_str(&format!(" GENERATED {clause}")),
        (None, None) => {}
    }
    if let Some(default) = column
        .default
        .as_deref()
        .filter(|_| column.generated.is_none())
    {
        definition.push_str(&format!(" DEFAULT {default}"));
    }
    if !column.nullable {
        definition.push_str(" NOT NULL");
    }
    definition
}

fn create_index(schema: Option<&str>, table: &str, index: &Index) -> String {
    format!(
        "CREATE {}INDEX {} ON {} {}{}",
        if index.unique { "UNIQUE " } else { "" },
        D.quote(&index_name(table, index)),
        qualified(D, schema, table),
        index_parts(D, index),
        predicate_clause(index)
    )
}

fn drop_index(
    schema: Option<&str>,
    table: &str,
    index: &Index,
    alter: &dyn Fn(String) -> String,
) -> String {
    let name = index_name(table, index);
    if is_unique_constraint(index) {
        alter(format!("DROP CONSTRAINT {}", D.quote(&name)))
    } else {
        format!("DROP INDEX {}", qualified(D, schema, &name))
    }
}

fn drop_constraint(alter: &dyn Fn(String) -> String, name: Option<&str>) -> Option<String> {
    name.map(|name| alter(format!("DROP CONSTRAINT {}", D.quote(name))))
}

fn comment_on_table(table: &str, comment: Option<&str>) -> Option<String> {
    comment.map(|text| format!("COMMENT ON TABLE {table} IS {}", sql::literal(text)))
}

fn comment_on_column(table: &str, column: &Column) -> Option<String> {
    column.comment.as_deref().map(|text| {
        format!(
            "COMMENT ON COLUMN {table}.{} IS {}",
            D.quote(&column.name),
            sql::literal(text)
        )
    })
}

/// The `ALTER COLUMN` statements of one column, plus its comment.
fn alter_column(table: &str, change: &ColumnChange) -> Vec<String> {
    let column = D.quote(&change.new.name);
    let alter = |clause: String| format!("ALTER TABLE {table} ALTER COLUMN {column} {clause}");
    let mut statements = Vec::new();
    if change.generated_changed() {
        // A generation expression cannot be altered everywhere: recompute.
        statements.push(format!("ALTER TABLE {table} DROP COLUMN {column}"));
        statements.push(format!(
            "ALTER TABLE {table} ADD COLUMN {}",
            column_definition(&change.new)
        ));
        statements.extend(comment_on_column(table, &change.new));
        return statements;
    }
    if change.identity_changed() && change.old.identity.is_some() {
        statements.push(match change.new.identity {
            None => alter("DROP IDENTITY IF EXISTS".into()),
            Some(Identity::Always) => alter("SET GENERATED ALWAYS".into()),
            Some(Identity::ByDefault) => alter("SET GENERATED BY DEFAULT".into()),
        });
    }
    if change.type_changed() {
        let data_type = &change.new.data_type;
        statements.push(alter(format!(
            "TYPE {data_type} USING {column}::{data_type}"
        )));
    }
    if change.default_changed() {
        statements.push(match &change.new.default {
            Some(default) => alter(format!("SET DEFAULT {default}")),
            None => alter("DROP DEFAULT".into()),
        });
    }
    if change.nullable_changed() {
        statements.push(alter(
            if change.new.nullable {
                "DROP NOT NULL"
            } else {
                "SET NOT NULL"
            }
            .into(),
        ));
    }
    if change.identity_changed() && change.old.identity.is_none() {
        let kind = if change.new.identity == Some(Identity::Always) {
            "ALWAYS"
        } else {
            "BY DEFAULT"
        };
        statements.push(alter(format!("ADD GENERATED {kind} AS IDENTITY")));
    }
    if change.comment_changed() {
        let comment = change.new.comment.as_deref().map(sql::literal);
        statements.push(format!(
            "COMMENT ON COLUMN {table}.{column} IS {}",
            comment.unwrap_or_else(|| "NULL".into())
        ));
    }
    statements
}
