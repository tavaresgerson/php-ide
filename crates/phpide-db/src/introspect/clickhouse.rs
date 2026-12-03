//! ClickHouse: databases are the schemas; `system.tables`, `system.columns`
//! and `system.data_skipping_indices` describe them, and the server writes
//! each object's DDL itself (`SHOW CREATE TABLE`). SQL functions
//! (`CREATE FUNCTION`) belong to the server, not to a database: they are
//! listed under the session's current database. There are no foreign keys,
//! triggers or sequences; the sorting key is shown as an index — it does not
//! make rows unique, so rows are not found again for an edit in place.

use super::*;

const KIND: DriverKind = DriverKind::ClickHouse;

/// A string literal (ClickHouse strings take backslash escapes).
fn name_literal(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

pub(super) fn list(session: &mut dyn DbSession) -> Result<SchemaList, IdeError> {
    let schemas = rows(
        session,
        "SELECT name, lower(name) IN ('system', 'information_schema') \
         FROM system.databases ORDER BY name",
    )?
    .iter()
    .map(|row| SchemaEntry {
        name: string(row, 0),
        system: flag(row, 1),
    })
    .collect();
    let current = rows(session, "SELECT currentDatabase()")?
        .first()
        .and_then(|row| optional(row, 0));
    Ok(SchemaList { schemas, current })
}

/// `Nullable(T)`, also under `LowCardinality`.
fn nullable(type_name: &str) -> bool {
    type_name.starts_with("Nullable(") || type_name.starts_with("LowCardinality(Nullable(")
}

/// The items of a list as the server writes it (`toDate(at), id`), split at
/// the commas outside parentheses and quotes.
pub(super) fn split_list(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                }
                current.push(ch);
            }
            None => match ch {
                '\'' | '"' | '`' => {
                    quote = Some(ch);
                    current.push(ch);
                }
                '(' | '[' => {
                    depth += 1;
                    current.push(ch);
                }
                ')' | ']' => {
                    depth -= 1;
                    current.push(ch);
                }
                ',' if depth == 0 => {
                    items.push(current.trim().to_string());
                    current.clear();
                }
                _ => current.push(ch),
            },
        }
    }
    if !current.trim().is_empty() {
        items.push(current.trim().to_string());
    }
    items
}

/// `x, k, b` of `CREATE FUNCTION linear AS (x, k, b) -> k * x + b`.
pub(super) fn lambda_arguments(create: &str) -> String {
    let Some((_, rest)) = create.split_once(" AS ") else {
        return String::new();
    };
    let Some((head, _)) = rest.split_once("->") else {
        return String::new();
    };
    let head = head.trim();
    head.strip_prefix('(')
        .and_then(|inner| inner.strip_suffix(')'))
        .unwrap_or(head)
        .trim()
        .to_string()
}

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

    // The inner tables of materialized views (`.inner_id.…`) are theirs.
    let objects = rows(
        session,
        &format!(
            "SELECT name, engine, comment, sorting_key FROM system.tables \
             WHERE database = {s} AND NOT startsWith(name, '.inner'){} ORDER BY name",
            filter("name")
        ),
    )?;
    let mut list = Vec::new();
    for row in &objects {
        let kind = match string(row, 1).as_str() {
            "View" | "LiveView" | "WindowView" => TableKind::View,
            "MaterializedView" => TableKind::MaterializedView,
            _ => TableKind::Table,
        };
        let mut table = Table::new(string(row, 0), kind, optional(row, 2));
        let sorting = split_list(&string(row, 3));
        if !sorting.is_empty() {
            table.indexes.push(Index {
                name: "sorting key".into(),
                columns: sorting,
                unique: false,
                primary: false,
                constraint: true,
                definition: None,
            });
        }
        list.push(table);
    }
    let mut tables = Tables::new(list);
    let mut errors = Vec::new();

    let columns = partial(
        &mut errors,
        "columns",
        rows(
            session,
            &format!(
                "SELECT table, name, type, default_kind, default_expression, comment \
                 FROM system.columns WHERE database = {s}{} ORDER BY table, position",
                filter("table")
            ),
        ),
    );
    for row in &columns {
        let Some(table) = tables.get(&string(row, 0)) else {
            continue;
        };
        let type_name = string(row, 2);
        let expression = optional(row, 4);
        let (default, generated) = match string(row, 3).as_str() {
            "DEFAULT" => (expression, None),
            kind @ ("MATERIALIZED" | "ALIAS" | "EPHEMERAL") => (
                None,
                Some(match expression {
                    Some(expression) => format!("{kind} {expression}"),
                    None => kind.to_string(),
                }),
            ),
            _ => (None, None),
        };
        table.columns.push(Column {
            name: string(row, 1),
            nullable: nullable(&type_name),
            type_name,
            default,
            comment: optional(row, 5),
            auto_increment: false,
            generated,
        });
    }

    let skipping = partial(
        &mut errors,
        "indexes",
        rows(
            session,
            &format!(
                "SELECT table, name, expr, type_full, granularity \
                 FROM system.data_skipping_indices WHERE database = {s}{} ORDER BY table, name",
                filter("table")
            ),
        ),
    );
    for row in &skipping {
        let Some(table) = tables.get(&string(row, 0)) else {
            continue;
        };
        let name = string(row, 1);
        let expression = string(row, 2);
        table.indexes.push(Index {
            definition: Some(format!(
                "INDEX {} {expression} TYPE {} GRANULARITY {}",
                quote_ident(KIND, &name),
                string(row, 3),
                integer(row, 4)
            )),
            name,
            columns: vec![expression],
            unique: false,
            primary: false,
            constraint: false,
        });
    }

    let routines = if only.is_some() {
        Vec::new()
    } else {
        partial(
            &mut errors,
            "functions",
            rows(
                session,
                &format!(
                    "SELECT name, create_query FROM system.functions \
                     WHERE origin = 'SQLUserDefined' AND currentDatabase() = {s} ORDER BY name"
                ),
            ),
        )
        .iter()
        .map(|row| Routine {
            name: string(row, 0),
            kind: RoutineKind::Function,
            arguments: lambda_arguments(&string(row, 1)),
            returns: None,
        })
        .collect()
    };

    Ok(Schema {
        name: schema.to_string(),
        tables: tables.list,
        routines,
        sequences: Vec::new(),
        errors,
    })
}

pub(super) fn ddl(
    session: &mut dyn DbSession,
    schema: &str,
    object: &ObjectRef,
) -> Result<String, IdeError> {
    let (name, sql) = match object {
        ObjectRef::Table(name) | ObjectRef::View(name) | ObjectRef::MaterializedView(name) => (
            name,
            format!("SHOW CREATE TABLE {}", qualified(KIND, schema, name)),
        ),
        ObjectRef::Routine { name, .. } => (
            name,
            format!(
                "SELECT create_query FROM system.functions \
                 WHERE origin = 'SQLUserDefined' AND name = {}",
                name_literal(name)
            ),
        ),
        ObjectRef::Sequence(_) => return Err(unsupported("sequences", KIND)),
    };
    let text = rows(session, &sql)?
        .first()
        .and_then(|row| optional(row, 0))
        .ok_or_else(|| not_found(name))?;
    Ok(terminated(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_lambdas_as_the_server_writes_them() {
        assert_eq!(
            split_list("toDate(at), id, tuple(a, 'x,y')"),
            ["toDate(at)", "id", "tuple(a, 'x,y')"]
        );
        assert!(split_list("").is_empty());
        assert_eq!(
            lambda_arguments("CREATE FUNCTION linear AS (x, k, b) -> ((k * x) + b)"),
            "x, k, b"
        );
        assert_eq!(lambda_arguments("CREATE FUNCTION one AS x -> x"), "x");
        assert!(nullable("LowCardinality(Nullable(String))"));
        assert!(!nullable("Array(Nullable(String))"));
    }

    fn run(session: &mut dyn DbSession, sql: &str) {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }

    #[test]
    fn real_clickhouse_catalog_ddl_and_plans_when_configured() {
        let Ok(url) = std::env::var("PHPIDE_TEST_CLICKHOUSE_URL") else {
            eprintln!(
                "BLOCKED: PHPIDE_TEST_CLICKHOUSE_URL missing; the ClickHouse catalog not checked"
            );
            return;
        };
        let mut session = crate::drivers::remote::connect(&url).unwrap();
        let s = &mut *session;
        run(s, "DROP DATABASE IF EXISTS phpide_x");
        run(s, "CREATE DATABASE phpide_x");
        run(
            s,
            "CREATE TABLE phpide_x.events (id UInt64, at DateTime, \
             kind LowCardinality(Nullable(String)), amount Decimal(12, 2) DEFAULT 0, \
             doubled Decimal(12, 2) MATERIALIZED amount * 2 COMMENT 'twice', \
             INDEX kind_idx kind TYPE set(100) GRANULARITY 4) \
             ENGINE = MergeTree ORDER BY (toDate(at), id) COMMENT 'events'",
        );
        run(
            s,
            "CREATE VIEW phpide_x.recent AS SELECT id FROM phpide_x.events WHERE at > now() - 3600",
        );
        run(
            s,
            "CREATE MATERIALIZED VIEW phpide_x.daily ENGINE = SummingMergeTree ORDER BY day \
             AS SELECT toDate(at) AS day, sum(amount) AS total FROM phpide_x.events GROUP BY day",
        );
        run(s, "DROP FUNCTION IF EXISTS phpide_linear");
        run(s, "CREATE FUNCTION phpide_linear AS (x, k, b) -> k * x + b");

        let list = list_schemas(s).unwrap();
        assert!(list
            .schemas
            .iter()
            .any(|entry| entry.name == "phpide_x" && !entry.system));
        assert!(list
            .schemas
            .iter()
            .any(|entry| entry.name == "system" && entry.system));
        assert_eq!(list.current.as_deref(), Some("phpide"));

        let schema = read_schema(s, "phpide_x").unwrap();
        assert!(schema.errors.is_empty(), "{:?}", schema.errors);
        let names: Vec<(&str, TableKind)> = schema
            .tables
            .iter()
            .map(|table| (table.name.as_str(), table.kind))
            .collect();
        assert_eq!(
            names,
            [
                ("daily", TableKind::MaterializedView),
                ("events", TableKind::Table),
                ("recent", TableKind::View),
            ]
        );
        let events = schema.table("events").unwrap();
        assert_eq!(events.comment.as_deref(), Some("events"));
        let kind = events.column("kind").unwrap();
        assert_eq!(kind.type_name, "LowCardinality(Nullable(String))");
        assert!(kind.nullable);
        assert!(!events.column("id").unwrap().nullable);
        assert_eq!(
            events.column("amount").unwrap().default.as_deref(),
            Some("0")
        );
        let doubled = events.column("doubled").unwrap();
        assert_eq!(
            doubled.generated.as_deref(),
            Some("MATERIALIZED amount * 2")
        );
        assert_eq!(doubled.comment.as_deref(), Some("twice"));
        assert_eq!(events.indexes[0].columns, ["toDate(at)", "id"]);
        assert_eq!(events.indexes[1].name, "kind_idx");
        assert!(events.indexes[1]
            .definition
            .as_deref()
            .is_some_and(|text| text.ends_with("TYPE set(100) GRANULARITY 4")));
        assert!(
            events.row_key().is_err(),
            "no unique key: not edited in place"
        );
        assert!(
            schema.routines.is_empty(),
            "functions go under the current database"
        );
        let current = read_schema(s, "phpide").unwrap();
        assert!(current
            .routines
            .iter()
            .any(|routine| routine.name == "phpide_linear" && routine.arguments == "x, k, b"));
        let one = read_table(s, "phpide_x", "events").unwrap().unwrap();
        assert_eq!(&one, events);

        // DDL written by the server, and back.
        let table_ddl = ddl(s, "phpide_x", &ObjectRef::Table("events".into())).unwrap();
        assert!(
            table_ddl.starts_with("CREATE TABLE phpide_x.events"),
            "{table_ddl}"
        );
        let view_ddl = ddl(s, "phpide_x", &ObjectRef::View("recent".into())).unwrap();
        let function = ObjectRef::Routine {
            name: "phpide_linear".into(),
            kind: RoutineKind::Function,
            arguments: "x, k, b".into(),
        };
        let function_ddl = ddl(s, "phpide", &function).unwrap();
        assert!(function_ddl.starts_with("CREATE FUNCTION phpide_linear"));
        assert_eq!(
            ddl(s, "phpide_x", &ObjectRef::Sequence("nope".into()))
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
        run(s, "DROP VIEW phpide_x.daily");
        run(s, "DROP VIEW phpide_x.recent");
        run(s, "DROP TABLE phpide_x.events");
        run(s, "DROP FUNCTION phpide_linear");
        for statement in [&table_ddl, &view_ddl, &function_ddl] {
            run(s, statement.trim_end_matches(';'));
        }
        let again = read_schema(s, "phpide_x").unwrap();
        assert_eq!(again.table("events"), schema.table("events"));

        // Plans: the steps with their indexes; analyze times a query.
        run(
            s,
            "INSERT INTO phpide_x.events (id, at, kind, amount) \
             SELECT number, now(), toString(number % 3), number FROM numbers(1000)",
        );
        let query = "SELECT kind, count() FROM phpide_x.events WHERE id > 10 GROUP BY kind";
        let plan = crate::plan::explain(s, query, false).unwrap();
        assert!(!plan.analyzed);
        let read = plan
            .root
            .walk()
            .into_iter()
            .map(|(_, node)| node)
            .find(|node| node.operation.starts_with("ReadFromMergeTree"))
            .unwrap_or_else(|| panic!("{plan:?}"));
        assert!(read.operation.contains("phpide_x.events"), "{read:?}");
        assert!(
            read.details.iter().any(|(label, _)| label == "PrimaryKey"),
            "{read:?}"
        );
        let analyzed = crate::plan::explain(s, query, true).unwrap();
        assert!(analyzed.analyzed && analyzed.execution_ms.is_some());
        assert_eq!(analyzed.root.actual_rows, Some(3.0));
        // Each step's time and rows (L-36), from the processors' log.
        assert_eq!(analyzed.note, None, "{analyzed:#?}");
        let read = analyzed
            .root
            .walk()
            .into_iter()
            .map(|(_, node)| node)
            .find(|node| node.operation.starts_with("ReadFromMergeTree"))
            .unwrap();
        assert_eq!(read.actual_rows, Some(989.0), "{read:?}");
        assert!(read.time_ms.is_some());
        assert!(analyzed.by_time());
        let change = crate::plan::explain(
            s,
            "INSERT INTO phpide_x.events (id, at) SELECT 1, now()",
            true,
        );
        if let Ok(plan) = change {
            assert!(!plan.analyzed && plan.note.is_some(), "{plan:?}");
        }
        let ExecResult::Rows { rows, .. } = s
            .execute(
                "SELECT count() FROM phpide_x.events",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("count")
        };
        assert_eq!(rows[0][0], Value::Int(1000), "the INSERT did not run");
        run(s, "DROP DATABASE phpide_x");
        run(s, "DROP FUNCTION phpide_linear");
    }
}
