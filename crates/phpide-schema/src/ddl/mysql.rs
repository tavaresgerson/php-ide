//! MySQL and MariaDB DDL. Foreign keys are always table clauses: both
//! servers accept `REFERENCES` on a column and then ignore it, silently.
//! Each change is its own `ALTER TABLE`, so a failure stops the script at a
//! known point (D23: no transaction for DDL here).

use super::common::{
    check_clause, column_list, create_table_statement, foreign_key_clause, index_name, index_parts,
    primary_key_clause, qualified,
};
use super::{DdlDialect, Script};
use crate::catalog::{is_function_call, is_time_keyword};
use crate::diff::Change;
use crate::model::{Column, Dialect, Index, Table};
use crate::sql;

pub(super) struct MySql {
    pub(super) mariadb: bool,
}

impl MySql {
    fn d(&self) -> Dialect {
        if self.mariadb {
            Dialect::MariaDb
        } else {
            Dialect::MySql
        }
    }

    /// `` `name` type [NOT NULL] [DEFAULT …] [AUTO_INCREMENT] [COMMENT '…'] ``.
    fn column_definition(&self, column: &Column) -> String {
        let d = self.d();
        let mut definition = format!("{} {}", d.quote(&column.name), column.data_type);
        if let Some(clause) = &column.generated {
            definition.push_str(&format!(" GENERATED {clause}"));
        }
        definition.push_str(if column.nullable {
            " NULL"
        } else {
            " NOT NULL"
        });
        if let Some(default) = column
            .default
            .as_deref()
            .filter(|_| column.generated.is_none())
        {
            definition.push_str(&format!(" DEFAULT {}", default_expression(default)));
        }
        if column.identity.is_some() {
            definition.push_str(" AUTO_INCREMENT");
        }
        if let Some(comment) = &column.comment {
            definition.push_str(&format!(" COMMENT {}", sql::literal(comment)));
        }
        definition
    }

    /// `[UNIQUE] KEY `name` (…)` inside `CREATE TABLE` or after `ADD`.
    fn index_clause(&self, table: &str, index: &Index) -> String {
        format!(
            "{}INDEX {} {}",
            if index.unique { "UNIQUE " } else { "" },
            self.d().quote(&index_name(table, index)),
            index_parts(self.d(), index)
        )
    }
}

/// A function call other than the `CURRENT_TIMESTAMP` family needs its own
/// parentheses to be a default in MySQL 8.
fn default_expression(default: &str) -> String {
    if is_function_call(default) && !is_time_keyword(default) {
        sql::parenthesized(default)
    } else {
        default.to_string()
    }
}

impl DdlDialect for MySql {
    fn dialect(&self) -> Dialect {
        self.d()
    }

    fn create_table(&self, schema: Option<&str>, table: &Table) -> Script {
        let d = self.d();
        let mut script = Script::new(d);
        let mut elements: Vec<String> = table
            .columns
            .iter()
            .map(|column| self.column_definition(column))
            .collect();
        // MySQL has no UNIQUE constraint apart from the unique index.
        elements.extend(
            table
                .primary_key
                .iter()
                .map(|key| primary_key_clause(d, key)),
        );
        elements.extend(table.checks.iter().map(|check| check_clause(d, check)));
        elements.extend(
            table
                .indexes
                .iter()
                .map(|index| self.index_clause(&table.name, index)),
        );
        elements.extend(
            table
                .foreign_keys
                .iter()
                .map(|key| foreign_key_clause(d, schema, key)),
        );
        let tail = table
            .comment
            .as_deref()
            .map(|comment| format!(" COMMENT={}", sql::literal(comment)))
            .unwrap_or_default();
        script.body.push(create_table_statement(
            &qualified(d, schema, &table.name),
            &elements,
            &tail,
        ));
        script
    }

    fn drop_table(&self, schema: Option<&str>, table: &str) -> Script {
        let mut script = Script::new(self.d());
        script
            .body
            .push(format!("DROP TABLE {}", qualified(self.d(), schema, table)));
        script
    }

    fn alter_table(
        &self,
        schema: Option<&str>,
        _old: &Table,
        new: &Table,
        changes: &[Change],
    ) -> Script {
        let d = self.d();
        let mut script = Script::new(d);
        script.notes.push(format!(
            "{} commits each DDL statement on its own: the script stops at the first error, \
             and what ran before it stays.",
            d.label()
        ));
        let name = qualified(d, schema, &new.name);
        for change in changes {
            if let Some(clause) = self.clause(schema, new, change) {
                script.body.push(match change {
                    Change::RenameTable { from, .. } => {
                        format!("ALTER TABLE {} {clause}", qualified(d, schema, from))
                    }
                    _ => format!("ALTER TABLE {name} {clause}"),
                });
            }
        }
        script
    }
}

impl MySql {
    /// The `ALTER TABLE` clause of one change.
    fn clause(&self, schema: Option<&str>, table: &Table, change: &Change) -> Option<String> {
        let d = self.d();
        let quote = |name: &str| d.quote(name);
        Some(match change {
            Change::RenameTable { to, .. } => format!("RENAME TO {}", qualified(d, schema, to)),
            Change::DropForeignKey(key) => {
                format!("DROP FOREIGN KEY {}", quote(key.name.as_deref()?))
            }
            Change::DropCheck(check) => {
                let keyword = if self.mariadb { "CONSTRAINT" } else { "CHECK" };
                format!("DROP {keyword} {}", quote(check.name.as_deref()?))
            }
            Change::DropIndex(index) => {
                format!("DROP INDEX {}", quote(&index_name(&table.name, index)))
            }
            Change::DropPrimaryKey(_) => "DROP PRIMARY KEY".into(),
            Change::RenameColumn { from, to } => {
                format!("RENAME COLUMN {} TO {}", quote(from), quote(to))
            }
            Change::DropColumn(column) => format!("DROP COLUMN {}", quote(&column.name)),
            Change::AddColumn(column) => format!("ADD COLUMN {}", self.column_definition(column)),
            Change::AlterColumn(change) => {
                format!("MODIFY COLUMN {}", self.column_definition(&change.new))
            }
            Change::AddPrimaryKey(key) => {
                format!("ADD PRIMARY KEY {}", column_list(d, &key.columns))
            }
            Change::AddIndex(index) => format!("ADD {}", self.index_clause(&table.name, index)),
            Change::AddCheck(check) => format!("ADD {}", check_clause(d, check)),
            Change::AddForeignKey(key) => format!("ADD {}", foreign_key_clause(d, schema, key)),
            Change::SetTableComment(comment) => {
                format!(
                    "COMMENT = {}",
                    sql::literal(comment.as_deref().unwrap_or_default())
                )
            }
        })
    }
}
