//! SQL Server: the `sys` catalog views of the connected database; schemas
//! are its schemas (`dbo`, …). Views, procedures, functions and triggers
//! keep their own text (`OBJECT_DEFINITION`); tables are written from the
//! catalog. Modules end with `GO`: each must be the only statement of its
//! batch.

use super::*;

const KIND: DriverKind = DriverKind::SqlServer;

/// An `N'…'` literal (names can have any character).
fn name_literal(value: &str) -> String {
    format!("N{}", literal(KIND, value))
}

pub(super) fn list(session: &mut dyn DbSession) -> Result<SchemaList, IdeError> {
    // Schemas 16384 to 16393 belong to the fixed database roles.
    let schemas = rows(
        session,
        "SELECT name, CASE WHEN name IN ('sys', 'INFORMATION_SCHEMA', 'guest') \
                OR schema_id BETWEEN 16384 AND 16393 THEN 1 ELSE 0 END \
         FROM sys.schemas ORDER BY name",
    )?
    .iter()
    .map(|row| SchemaEntry {
        name: string(row, 0),
        system: flag(row, 1),
    })
    .collect();
    let current = rows(session, "SELECT SCHEMA_NAME()")?
        .first()
        .and_then(|row| optional(row, 0));
    Ok(SchemaList { schemas, current })
}

/// `varchar(80)`, `nvarchar(max)`, `decimal(10,2)`, `datetime2(3)`.
const TYPE_TEXT: &str = "ty.name + CASE \
      WHEN ty.name IN ('varchar', 'char', 'varbinary', 'binary') THEN '(' + \
        CASE WHEN c.max_length = -1 THEN 'max' ELSE CAST(c.max_length AS varchar(10)) END + ')' \
      WHEN ty.name IN ('nvarchar', 'nchar') THEN '(' + \
        CASE WHEN c.max_length = -1 THEN 'max' ELSE CAST(c.max_length / 2 AS varchar(10)) END + ')' \
      WHEN ty.name IN ('decimal', 'numeric') THEN '(' + CAST(c.precision AS varchar(10)) + ',' + \
        CAST(c.scale AS varchar(10)) + ')' \
      WHEN ty.name IN ('datetime2', 'time', 'datetimeoffset') THEN '(' + \
        CAST(c.scale AS varchar(10)) + ')' \
      ELSE '' END";

pub(super) fn read(
    session: &mut dyn DbSession,
    schema: &str,
    only: Option<&str>,
) -> Result<Schema, IdeError> {
    let s = name_literal(schema);
    let filter = |column: &str| {
        only.map(|name| format!(" AND {column} = {}", name_literal(name)))
            .unwrap_or_default()
    };

    let objects = rows(
        session,
        &format!(
            "SELECT o.name, RTRIM(o.type), CAST(ep.value AS nvarchar(max)) \
             FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
             LEFT JOIN sys.extended_properties ep ON ep.class = 1 AND ep.major_id = o.object_id \
               AND ep.minor_id = 0 AND ep.name = 'MS_Description' \
             WHERE s.name = {s} AND o.type IN ('U', 'V', 'SO'){} ORDER BY o.name",
            filter("o.name")
        ),
    )?;
    let mut sequences = Vec::new();
    let mut list = Vec::new();
    for row in &objects {
        let name = string(row, 0);
        match string(row, 1).as_str() {
            "SO" => sequences.push(Sequence { name }),
            "V" => list.push(Table::new(name, TableKind::View, optional(row, 2))),
            _ => list.push(Table::new(name, TableKind::Table, optional(row, 2))),
        }
    }
    let mut tables = Tables::new(list);
    let mut errors = Vec::new();
    let tables_of = format!(
        "JOIN sys.objects t ON t.object_id = c.object_id \
         JOIN sys.schemas s ON s.schema_id = t.schema_id \
         WHERE s.name = {s} AND t.type IN ('U', 'V'){}",
        filter("t.name")
    );

    let columns = partial(
        &mut errors,
        "columns",
        rows(
            session,
            &format!(
                "SELECT t.name, c.name, {TYPE_TEXT}, c.is_nullable, dc.definition, \
                        CAST(ep.value AS nvarchar(max)), c.is_identity, cc.definition, \
                        cc.is_persisted, CAST(ic.seed_value AS nvarchar(40)), \
                        CAST(ic.increment_value AS nvarchar(40)) \
                 FROM sys.columns c \
                 JOIN sys.types ty ON ty.user_type_id = c.user_type_id \
                 LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
                 LEFT JOIN sys.computed_columns cc \
                   ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
                 LEFT JOIN sys.identity_columns ic \
                   ON ic.object_id = c.object_id AND ic.column_id = c.column_id \
                 LEFT JOIN sys.extended_properties ep ON ep.class = 1 \
                   AND ep.major_id = c.object_id AND ep.minor_id = c.column_id \
                   AND ep.name = 'MS_Description' \
                 {tables_of} ORDER BY t.name, c.column_id"
            ),
        ),
    );
    for row in &columns {
        let Some(table) = tables.get(&string(row, 0)) else {
            continue;
        };
        let identity = flag(row, 6);
        let generated = if let Some(expression) = optional(row, 7) {
            Some(format!(
                "AS {expression}{}",
                if flag(row, 8) { " PERSISTED" } else { "" }
            ))
        } else if identity {
            Some(format!(
                "IDENTITY({},{})",
                optional(row, 9).unwrap_or_else(|| "1".into()),
                optional(row, 10).unwrap_or_else(|| "1".into())
            ))
        } else {
            None
        };
        table.columns.push(Column {
            name: string(row, 1),
            type_name: string(row, 2),
            nullable: flag(row, 3),
            default: optional(row, 4),
            comment: optional(row, 5),
            auto_increment: identity,
            generated,
        });
    }

    let indexes = partial(
        &mut errors,
        "indexes",
        rows(
            session,
            &format!(
                "SELECT t.name, i.name, i.is_unique, i.is_primary_key, i.is_unique_constraint, \
                        col.name, ic.is_descending_key, ic.is_included_column, i.type_desc, \
                        i.filter_definition \
                 FROM sys.indexes i \
                 JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                 JOIN sys.columns col ON col.object_id = ic.object_id AND col.column_id = ic.column_id \
                 JOIN sys.objects t ON t.object_id = i.object_id \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 WHERE s.name = {s} AND t.type IN ('U', 'V') AND i.type > 0 \
                   AND i.is_hypothetical = 0{} \
                 ORDER BY t.name, i.name, ic.is_included_column, ic.key_ordinal, ic.index_column_id",
                filter("t.name")
            ),
        ),
    );
    for row in &indexes {
        let Some(table) = tables.get(&string(row, 0)) else {
            continue;
        };
        let name = string(row, 1);
        let primary = flag(row, 3);
        let included = flag(row, 7);
        let column = string(row, 5);
        if primary && !included {
            table
                .primary_key
                .get_or_insert_with(|| PrimaryKey {
                    name: Some(name.clone()),
                    columns: Vec::new(),
                })
                .columns
                .push(column.clone());
        }
        let position = match table.indexes.iter().position(|index| index.name == name) {
            Some(position) => position,
            None => {
                table.indexes.push(Index {
                    name: name.clone(),
                    columns: Vec::new(),
                    unique: flag(row, 2),
                    primary,
                    constraint: primary || flag(row, 4),
                    definition: None,
                });
                table.indexes.len() - 1
            }
        };
        let index = &mut table.indexes[position];
        if !included {
            index.columns.push(column);
        }
        // The CREATE INDEX of an index that is not a constraint, built as
        // the columns come.
        if !index.constraint {
            let key: Vec<String> = indexes
                .iter()
                .filter(|other| string(other, 0) == string(row, 0) && string(other, 1) == name)
                .filter(|other| !flag(other, 7))
                .map(|other| {
                    format!(
                        "{}{}",
                        quote_ident(KIND, &string(other, 5)),
                        if flag(other, 6) { " DESC" } else { "" }
                    )
                })
                .collect();
            let include: Vec<String> = indexes
                .iter()
                .filter(|other| string(other, 0) == string(row, 0) && string(other, 1) == name)
                .filter(|other| flag(other, 7))
                .map(|other| quote_ident(KIND, &string(other, 5)))
                .collect();
            let clustered = if string(row, 8).starts_with("CLUSTERED") {
                "CLUSTERED "
            } else {
                "NONCLUSTERED "
            };
            let mut definition = format!(
                "CREATE {}{clustered}INDEX {} ON {} ({})",
                if flag(row, 2) { "UNIQUE " } else { "" },
                quote_ident(KIND, &name),
                qualified(KIND, schema, &string(row, 0)),
                key.join(", ")
            );
            if !include.is_empty() {
                definition.push_str(&format!(" INCLUDE ({})", include.join(", ")));
            }
            if let Some(condition) = optional(row, 9) {
                definition.push_str(&format!(" WHERE {condition}"));
            }
            index.definition = Some(definition);
        }
    }

    let foreign = partial(
        &mut errors,
        "foreign keys",
        rows(
            session,
            &format!(
                "SELECT t.name, fk.name, pc.name, rs.name, rt.name, rc.name, \
                        fk.update_referential_action_desc, fk.delete_referential_action_desc \
                 FROM sys.foreign_keys fk \
                 JOIN sys.objects t ON t.object_id = fk.parent_object_id \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
                 JOIN sys.columns pc \
                   ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
                 JOIN sys.objects rt ON rt.object_id = fk.referenced_object_id \
                 JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
                 JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id \
                   AND rc.column_id = fkc.referenced_column_id \
                 WHERE s.name = {s}{} \
                 ORDER BY t.name, fk.name, fkc.constraint_column_id",
                filter("t.name")
            ),
        ),
    );
    let action = |value: Option<String>| rule(value.map(|text| text.replace('_', " ")));
    for row in &foreign {
        let Some(table) = tables.get(&string(row, 0)) else {
            continue;
        };
        let name = string(row, 1);
        let continues = table
            .foreign_keys
            .last()
            .is_some_and(|key| key.name.as_deref() == Some(name.as_str()));
        if !continues {
            table.foreign_keys.push(ForeignKey {
                name: Some(name),
                columns: Vec::new(),
                referenced_schema: optional(row, 3),
                referenced_table: string(row, 4),
                referenced_columns: Vec::new(),
                on_update: action(optional(row, 6)),
                on_delete: action(optional(row, 7)),
                definition: None,
            });
        }
        if let Some(key) = table.foreign_keys.last_mut() {
            key.columns.push(string(row, 2));
            key.referenced_columns.push(string(row, 5));
        }
    }

    let checks = partial(
        &mut errors,
        "checks",
        rows(
            session,
            &format!(
                "SELECT t.name, cc.name, cc.definition FROM sys.check_constraints cc \
                 JOIN sys.objects t ON t.object_id = cc.parent_object_id \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 WHERE s.name = {s}{} ORDER BY t.name, cc.name",
                filter("t.name")
            ),
        ),
    );
    for row in &checks {
        if let Some(table) = tables.get(&string(row, 0)) {
            let expression = string(row, 2);
            table.checks.push(Check {
                name: optional(row, 1),
                expression: if expression.starts_with('(') {
                    expression
                } else {
                    format!("({expression})")
                },
            });
        }
    }

    let triggers = partial(
        &mut errors,
        "triggers",
        rows(
            session,
            &format!(
                "SELECT t.name, tr.name, \
                        CASE WHEN tr.is_instead_of_trigger = 1 THEN 'INSTEAD OF' ELSE 'AFTER' END, \
                        te.type_desc \
                 FROM sys.triggers tr \
                 JOIN sys.objects t ON t.object_id = tr.parent_id \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 JOIN sys.trigger_events te ON te.object_id = tr.object_id \
                 WHERE s.name = {s}{} ORDER BY t.name, tr.name, te.type",
                filter("t.name")
            ),
        ),
    );
    for row in &triggers {
        if let Some(table) = tables.get(&string(row, 0)) {
            let name = string(row, 1);
            let event = string(row, 3);
            match table
                .triggers
                .iter_mut()
                .find(|trigger| trigger.name == name)
            {
                Some(trigger) => trigger.events.push(event),
                None => table.triggers.push(Trigger {
                    name,
                    timing: string(row, 2),
                    events: vec![event],
                    definition: None,
                }),
            }
        }
    }

    let mut routines = Vec::new();
    if only.is_none() {
        let found = partial(
            &mut errors,
            "routines",
            rows(
                session,
                &format!(
                    "SELECT o.name, RTRIM(o.type) FROM sys.objects o \
                     JOIN sys.schemas s ON s.schema_id = o.schema_id \
                     WHERE s.name = {s} AND o.type IN ('P', 'FN', 'IF', 'TF', 'PC', 'FS', 'FT') \
                     ORDER BY o.name"
                ),
            ),
        );
        let parameters = partial(
            &mut errors,
            "routine parameters",
            rows(
                session,
                &format!(
                    "SELECT o.name, p.parameter_id, p.name, \
                            ty.name + CASE \
                              WHEN ty.name IN ('varchar', 'char', 'varbinary', 'binary') THEN '(' + \
                                CASE WHEN p.max_length = -1 THEN 'max' \
                                ELSE CAST(p.max_length AS varchar(10)) END + ')' \
                              WHEN ty.name IN ('nvarchar', 'nchar') THEN '(' + \
                                CASE WHEN p.max_length = -1 THEN 'max' \
                                ELSE CAST(p.max_length / 2 AS varchar(10)) END + ')' \
                              WHEN ty.name IN ('decimal', 'numeric') THEN '(' + \
                                CAST(p.precision AS varchar(10)) + ',' + CAST(p.scale AS varchar(10)) + ')' \
                              ELSE '' END, \
                            p.is_output \
                     FROM sys.parameters p \
                     JOIN sys.objects o ON o.object_id = p.object_id \
                     JOIN sys.schemas s ON s.schema_id = o.schema_id \
                     JOIN sys.types ty ON ty.user_type_id = p.user_type_id \
                     WHERE s.name = {s} ORDER BY o.name, p.parameter_id"
                ),
            ),
        );
        let mut arguments_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut returns_of: BTreeMap<String, String> = BTreeMap::new();
        for row in &parameters {
            let routine = string(row, 0);
            if integer(row, 1) == 0 {
                // A scalar function's return value.
                returns_of.insert(routine, string(row, 3));
                continue;
            }
            let mut argument = format!("{} {}", string(row, 2), string(row, 3));
            if flag(row, 4) {
                argument.push_str(" OUTPUT");
            }
            arguments_of.entry(routine).or_default().push(argument);
        }
        routines = found
            .iter()
            .map(|row| {
                let name = string(row, 0);
                let kind = string(row, 1);
                let procedure = matches!(kind.as_str(), "P" | "PC");
                Routine {
                    arguments: arguments_of
                        .get(&name)
                        .map(|list| list.join(", "))
                        .unwrap_or_default(),
                    returns: if procedure {
                        None
                    } else if matches!(kind.as_str(), "IF" | "TF" | "FT") {
                        Some("TABLE".into())
                    } else {
                        returns_of.get(&name).cloned()
                    },
                    kind: if procedure {
                        RoutineKind::Procedure
                    } else {
                        RoutineKind::Function
                    },
                    name,
                }
            })
            .collect();
    }

    Ok(Schema {
        name: schema.to_string(),
        tables: tables.list,
        routines,
        sequences,
        errors,
    })
}

/// The text a module was created with, ended by `GO`.
fn module(session: &mut dyn DbSession, schema: &str, name: &str) -> Result<String, IdeError> {
    let found = rows(
        session,
        &format!(
            "SELECT OBJECT_DEFINITION(OBJECT_ID({}))",
            name_literal(&qualified(KIND, schema, name))
        ),
    )?;
    found
        .first()
        .and_then(|row| optional(row, 0))
        .map(|text| format!("{}\nGO", text.trim()))
        .ok_or_else(|| not_found(name))
}

fn table_ddl(session: &mut dyn DbSession, schema: &str, name: &str) -> Result<String, IdeError> {
    let table = read(session, schema, Some(name))?
        .tables
        .into_iter()
        .find(|table| table.name == name)
        .ok_or_else(|| not_found(name))?;
    let mut lines = Vec::new();
    for column in &table.columns {
        let mut line = format!("    {}", quote_ident(KIND, &column.name));
        match &column.generated {
            Some(generated) if generated.starts_with("AS ") => {
                line.push(' ');
                line.push_str(generated);
                lines.push(line);
                continue;
            }
            Some(identity) => line.push_str(&format!(" {} {identity}", column.type_name)),
            None => line.push_str(&format!(" {}", column.type_name)),
        }
        line.push_str(if column.nullable {
            " NULL"
        } else {
            " NOT NULL"
        });
        if let Some(default) = &column.default {
            line.push_str(&format!(" DEFAULT {default}"));
        }
        lines.push(line);
    }
    if let Some(key) = &table.primary_key {
        let columns: Vec<String> = key.columns.iter().map(|c| quote_ident(KIND, c)).collect();
        lines.push(format!(
            "    CONSTRAINT {} PRIMARY KEY ({})",
            quote_ident(KIND, key.name.as_deref().unwrap_or("PK")),
            columns.join(", ")
        ));
    }
    for index in table
        .indexes
        .iter()
        .filter(|index| index.constraint && !index.primary)
    {
        let columns: Vec<String> = index.columns.iter().map(|c| quote_ident(KIND, c)).collect();
        lines.push(format!(
            "    CONSTRAINT {} UNIQUE ({})",
            quote_ident(KIND, &index.name),
            columns.join(", ")
        ));
    }
    for key in &table.foreign_keys {
        let columns: Vec<String> = key.columns.iter().map(|c| quote_ident(KIND, c)).collect();
        let referenced: Vec<String> = key
            .referenced_columns
            .iter()
            .map(|c| quote_ident(KIND, c))
            .collect();
        let mut line = format!(
            "    CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({})",
            quote_ident(KIND, key.name.as_deref().unwrap_or("FK")),
            columns.join(", "),
            qualified(
                KIND,
                key.referenced_schema.as_deref().unwrap_or(schema),
                &key.referenced_table
            ),
            referenced.join(", ")
        );
        if let Some(rule) = &key.on_delete {
            line.push_str(&format!(" ON DELETE {rule}"));
        }
        if let Some(rule) = &key.on_update {
            line.push_str(&format!(" ON UPDATE {rule}"));
        }
        lines.push(line);
    }
    for check in &table.checks {
        lines.push(match &check.name {
            Some(name) => format!(
                "    CONSTRAINT {} CHECK {}",
                quote_ident(KIND, name),
                check.expression
            ),
            None => format!("    CHECK {}", check.expression),
        });
    }
    let mut out = format!(
        "CREATE TABLE {} (\n{}\n);",
        qualified(KIND, schema, name),
        lines.join(",\n")
    );
    for index in &table.indexes {
        if let Some(definition) = &index.definition {
            out.push_str(&format!("\n{};", definition));
        }
    }
    if !table.triggers.is_empty() {
        out.push_str("\nGO");
        for trigger in &table.triggers {
            out.push_str("\n\n");
            out.push_str(&module(session, schema, &trigger.name)?);
        }
    }
    Ok(out)
}

fn sequence_ddl(session: &mut dyn DbSession, schema: &str, name: &str) -> Result<String, IdeError> {
    let found = rows(
        session,
        &format!(
            "SELECT TYPE_NAME(q.user_type_id), CAST(q.start_value AS nvarchar(40)), \
                    CAST(q.increment AS nvarchar(40)), CAST(q.minimum_value AS nvarchar(40)), \
                    CAST(q.maximum_value AS nvarchar(40)), q.is_cycling, q.is_cached, q.cache_size \
             FROM sys.sequences q JOIN sys.schemas s ON s.schema_id = q.schema_id \
             WHERE s.name = {} AND q.name = {}",
            name_literal(schema),
            name_literal(name)
        ),
    )?;
    let row = found.first().ok_or_else(|| not_found(name))?;
    let cache = if !flag(row, 6) {
        " NO CACHE".to_string()
    } else {
        optional(row, 7)
            .map(|size| format!(" CACHE {size}"))
            .unwrap_or_default()
    };
    Ok(format!(
        "CREATE SEQUENCE {} AS {} START WITH {} INCREMENT BY {} MINVALUE {} MAXVALUE {}{}{cache};",
        qualified(KIND, schema, name),
        string(row, 0),
        string(row, 1),
        string(row, 2),
        string(row, 3),
        string(row, 4),
        if flag(row, 5) { " CYCLE" } else { " NO CYCLE" }
    ))
}

pub(super) fn ddl(
    session: &mut dyn DbSession,
    schema: &str,
    object: &ObjectRef,
) -> Result<String, IdeError> {
    match object {
        ObjectRef::Table(name) => table_ddl(session, schema, name),
        ObjectRef::View(name) | ObjectRef::MaterializedView(name) => module(session, schema, name),
        ObjectRef::Routine { name, .. } => module(session, schema, name),
        ObjectRef::Sequence(name) => sequence_ddl(session, schema, name),
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::drivers::remote::driver_for;

    fn run(session: &mut dyn DbSession, script: &[&str]) {
        for sql in script {
            session
                .execute(sql, &QueryOptions::default())
                .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
        }
    }

    const CLEANUP: [&str; 14] = [
        "DROP VIEW IF EXISTS phpide_x.recent",
        "DROP PROCEDURE IF EXISTS phpide_x.add_order",
        "DROP FUNCTION IF EXISTS phpide_x.total_of",
        "DROP TABLE IF EXISTS phpide_x.orders",
        "DROP TABLE IF EXISTS phpide_x.customers",
        "DROP SEQUENCE IF EXISTS phpide_x.numbers",
        "DROP SCHEMA IF EXISTS phpide_x",
        "DROP VIEW IF EXISTS phpide_y.recent",
        "DROP PROCEDURE IF EXISTS phpide_y.add_order",
        "DROP FUNCTION IF EXISTS phpide_y.total_of",
        "DROP TABLE IF EXISTS phpide_y.orders",
        "DROP TABLE IF EXISTS phpide_y.customers",
        "DROP SEQUENCE IF EXISTS phpide_y.numbers",
        "DROP SCHEMA IF EXISTS phpide_y",
    ];

    #[test]
    fn real_sqlserver_catalog_ddl_and_plans_when_configured() {
        let Ok(url) = std::env::var("PHPIDE_TEST_SQLSERVER_URL") else {
            eprintln!("BLOCKED: PHPIDE_TEST_SQLSERVER_URL missing; the catalog not checked");
            return;
        };
        let mut session = driver_for(&url).unwrap().connect(&url).unwrap();
        let s = &mut *session;
        run(s, &CLEANUP);
        run(
            s,
            &[
                "CREATE SCHEMA phpide_x",
                "CREATE TABLE phpide_x.customers (id int IDENTITY(1,1) CONSTRAINT pk_customers \
                 PRIMARY KEY, email nvarchar(120) NOT NULL CONSTRAINT uq_customers_email UNIQUE, \
                 name nvarchar(80) NULL DEFAULT N'anon')",
                "CREATE TABLE phpide_x.orders (id int NOT NULL CONSTRAINT pk_orders PRIMARY KEY, \
                 customer_id int NOT NULL, total decimal(10,2) NOT NULL CONSTRAINT ck_total \
                 CHECK (total >= 0), placed_at datetime2(0) NOT NULL DEFAULT SYSDATETIME(), \
                 twice AS (total * 2) PERSISTED, CONSTRAINT fk_orders_customer FOREIGN KEY \
                 (customer_id) REFERENCES phpide_x.customers (id) ON DELETE CASCADE)",
                "CREATE INDEX ix_orders_placed ON phpide_x.orders (placed_at DESC) INCLUDE (total) \
                 WHERE total > 0",
                "CREATE TRIGGER phpide_x.orders_audit ON phpide_x.orders AFTER INSERT, UPDATE AS \
                 BEGIN SET NOCOUNT ON; END",
                "CREATE VIEW phpide_x.recent AS SELECT id, total FROM phpide_x.orders \
                 WHERE placed_at > '2024-01-01'",
                "CREATE PROCEDURE phpide_x.add_order @id int, @customer int, \
                 @total decimal(10,2) OUTPUT AS INSERT INTO phpide_x.orders (id, customer_id, total) \
                 VALUES (@id, @customer, @total)",
                "CREATE FUNCTION phpide_x.total_of (@customer int) RETURNS decimal(10,2) AS \
                 BEGIN RETURN (SELECT SUM(total) FROM phpide_x.orders WHERE customer_id = @customer) END",
                "CREATE SEQUENCE phpide_x.numbers AS bigint START WITH 10 INCREMENT BY 5",
                "INSERT INTO phpide_x.customers (email) VALUES (N'ana@example.com')",
                "INSERT INTO phpide_x.orders (id, customer_id, total) VALUES (1, 1, 20), (2, 1, 5)",
            ],
        );

        let list = list_schemas(s).unwrap();
        assert!(list
            .schemas
            .iter()
            .any(|entry| entry.name == "phpide_x" && !entry.system));
        assert!(list
            .schemas
            .iter()
            .any(|entry| entry.name == "sys" && entry.system));
        assert_eq!(list.current.as_deref(), Some("dbo"));

        let schema = read_schema(s, "phpide_x").unwrap();
        assert!(schema.errors.is_empty(), "{:?}", schema.errors);
        let customers = schema.table("customers").unwrap();
        assert_eq!(customers.primary_key.as_ref().unwrap().columns, ["id"]);
        let id = customers.column("id").unwrap();
        assert!(id.auto_increment);
        assert_eq!(id.generated.as_deref(), Some("IDENTITY(1,1)"));
        assert_eq!(
            customers.column("email").unwrap().type_name,
            "nvarchar(120)"
        );
        assert_eq!(
            customers.column("name").unwrap().default.as_deref(),
            Some("(N'anon')")
        );
        assert!(customers
            .indexes
            .iter()
            .any(|index| index.name == "uq_customers_email" && index.unique && index.constraint));
        let orders = schema.table("orders").unwrap();
        let key = &orders.foreign_keys[0];
        assert_eq!(
            (
                key.name.as_deref(),
                key.referenced_table.as_str(),
                key.on_delete.as_deref()
            ),
            (Some("fk_orders_customer"), "customers", Some("CASCADE"))
        );
        assert_eq!(orders.checks[0].expression, "([total]>=(0))");
        assert_eq!(orders.column("total").unwrap().type_name, "decimal(10,2)");
        assert_eq!(
            orders.column("twice").unwrap().generated.as_deref(),
            Some("AS ([total]*(2)) PERSISTED")
        );
        let index = orders
            .indexes
            .iter()
            .find(|index| index.name == "ix_orders_placed")
            .unwrap();
        assert_eq!(index.columns, ["placed_at"]);
        assert_eq!(
            index.definition.as_deref(),
            Some(
                "CREATE NONCLUSTERED INDEX [ix_orders_placed] ON [phpide_x].[orders] \
                 ([placed_at] DESC) INCLUDE ([total]) WHERE ([total]>(0))"
            )
        );
        assert_eq!(orders.triggers[0].events, ["INSERT", "UPDATE"]);
        assert_eq!(orders.triggers[0].timing, "AFTER");
        assert_eq!(orders.row_key().unwrap(), ["id"]);
        assert_eq!(schema.table("recent").unwrap().kind, TableKind::View);
        assert_eq!(schema.sequences.len(), 1);
        let procedure = schema
            .routines
            .iter()
            .find(|routine| routine.name == "add_order")
            .unwrap();
        assert_eq!(procedure.kind, RoutineKind::Procedure);
        assert_eq!(
            procedure.arguments,
            "@id int, @customer int, @total decimal(10,2) OUTPUT"
        );
        let function = schema
            .routines
            .iter()
            .find(|routine| routine.name == "total_of")
            .unwrap();
        assert_eq!(
            (function.kind, function.returns.as_deref()),
            (RoutineKind::Function, Some("decimal(10,2)"))
        );
        assert!(read_table(s, "phpide_x", "nope").unwrap().is_none());

        // The DDL recreates everything in another schema.
        let mut script = String::from("CREATE SCHEMA phpide_y\nGO\n");
        for object in [
            ObjectRef::Sequence("numbers".into()),
            ObjectRef::Table("customers".into()),
            ObjectRef::Table("orders".into()),
            ObjectRef::View("recent".into()),
            ObjectRef::Routine {
                name: "add_order".into(),
                kind: RoutineKind::Procedure,
                arguments: String::new(),
            },
            ObjectRef::Routine {
                name: "total_of".into(),
                kind: RoutineKind::Function,
                arguments: String::new(),
            },
        ] {
            let text = ddl(s, "phpide_x", &object).unwrap();
            script.push_str(&text);
            script.push('\n');
            if !text.ends_with("GO") {
                script.push_str("GO\n");
            }
        }
        assert!(
            script.contains("CREATE TABLE [phpide_x].[orders]"),
            "{script}"
        );
        assert!(
            script.contains("CREATE TRIGGER phpide_x.orders_audit"),
            "{script}"
        );
        let script = script
            .replace("[phpide_x]", "[phpide_y]")
            .replace("phpide_x.", "phpide_y.");
        for statement in crate::split_statements(&script, DriverKind::SqlServer) {
            s.execute(&statement, &QueryOptions::default())
                .unwrap_or_else(|error| panic!("{statement}: {error:?}"));
        }
        let copy = read_schema(s, "phpide_y").unwrap();
        assert!(copy.errors.is_empty(), "{:?}", copy.errors);
        for name in ["customers", "orders"] {
            let (a, b) = (schema.table(name).unwrap(), copy.table(name).unwrap());
            assert_eq!(a.columns, b.columns, "{name}");
            assert_eq!(a.primary_key, b.primary_key, "{name}");
            assert_eq!(a.checks, b.checks, "{name}");
            assert_eq!(
                a.indexes
                    .iter()
                    .map(|index| (&index.name, &index.columns, index.unique))
                    .collect::<Vec<_>>(),
                b.indexes
                    .iter()
                    .map(|index| (&index.name, &index.columns, index.unique))
                    .collect::<Vec<_>>(),
                "{name}"
            );
            assert_eq!(a.triggers.len(), b.triggers.len(), "{name}");
        }
        assert_eq!(copy.routines.len(), 2);
        assert_eq!(copy.sequences.len(), 1);

        // Plans: estimated (nothing runs) and actual (rolled back).
        let query = "SELECT o.id, c.email FROM phpide_x.orders o \
                     JOIN phpide_x.customers c ON c.id = o.customer_id WHERE o.total > 10";
        let plan = crate::plan::explain(s, query, false).unwrap();
        assert!(!plan.analyzed);
        assert_eq!(plan.root.operation, "SELECT");
        assert!(!plan.root.children.is_empty());
        assert!(plan.root.cost.is_some());
        let analyzed = crate::plan::explain(s, query, true).unwrap();
        assert!(analyzed.analyzed);
        assert_eq!(analyzed.root.actual_rows, Some(1.0));
        let deleting = crate::plan::explain(s, "DELETE FROM phpide_x.orders", true).unwrap();
        assert!(deleting.analyzed);
        assert!(!s.in_transaction());
        let ExecResult::Rows { rows, .. } = s
            .execute(
                "SELECT COUNT(*) FROM phpide_x.orders",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("count")
        };
        assert_eq!(rows[0][0], Value::Int(2), "ANALYZE rolled the delete back");
        // A plan with the session's own transaction open: a savepoint.
        s.begin().unwrap();
        crate::plan::explain(s, "DELETE FROM phpide_x.orders", true).unwrap();
        assert!(s.in_transaction());
        s.rollback().unwrap();
        run(s, &CLEANUP);
    }
}
