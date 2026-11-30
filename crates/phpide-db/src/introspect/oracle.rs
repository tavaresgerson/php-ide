//! Oracle: the schemas are the users; the `ALL_*` dictionary views describe
//! what the session can see. The DDL comes from `DBMS_METADATA`, without
//! storage clauses; PL/SQL objects end with a `/` line, as the console
//! splits them.

use super::*;

const KIND: DriverKind = DriverKind::Oracle;

/// Between the names `LISTAGG` joins (a name can have commas).
const SEPARATOR: char = '\u{1f}';

pub(super) fn list(session: &mut dyn DbSession) -> Result<SchemaList, IdeError> {
    let schemas = rows(
        session,
        "SELECT username, CASE WHEN oracle_maintained = 'Y' THEN 1 ELSE 0 END \
         FROM all_users ORDER BY username",
    )?
    .iter()
    .map(|row| SchemaEntry {
        name: string(row, 0),
        system: flag(row, 1),
    })
    .collect();
    let current = rows(
        session,
        "SELECT SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM dual",
    )?
    .first()
    .and_then(|row| optional(row, 0));
    Ok(SchemaList { schemas, current })
}

fn names(row: &[Value], index: usize) -> Vec<String> {
    string(row, index)
        .split(SEPARATOR)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// `VARCHAR2(40 CHAR)`, `NUMBER(10,2)`, `RAW(16)`, `TIMESTAMP(6)`.
const TYPE_TEXT: &str = "CASE \
      WHEN c.data_type IN ('VARCHAR2', 'CHAR') THEN c.data_type || '(' || c.char_length || \
        CASE WHEN c.char_used = 'C' THEN ' CHAR' END || ')' \
      WHEN c.data_type IN ('NVARCHAR2', 'NCHAR') THEN c.data_type || '(' || c.char_length || ')' \
      WHEN c.data_type = 'RAW' THEN 'RAW(' || c.data_length || ')' \
      WHEN c.data_type = 'NUMBER' AND c.data_precision IS NOT NULL THEN 'NUMBER(' || \
        c.data_precision || CASE WHEN c.data_scale <> 0 THEN ',' || c.data_scale END || ')' \
      WHEN c.data_type = 'NUMBER' AND c.data_scale = 0 THEN 'INTEGER' \
      WHEN c.data_type = 'FLOAT' THEN 'FLOAT(' || c.data_precision || ')' \
      ELSE c.data_type END";

/// `"NAME" IS NOT NULL`: the check Oracle makes for a `NOT NULL` column.
fn not_null_check(condition: &str) -> bool {
    condition
        .strip_suffix(" IS NOT NULL")
        .is_some_and(|column| {
            column.len() > 1
                && column.starts_with('"')
                && column.ends_with('"')
                && !column[1..column.len() - 1].contains('"')
        })
}

/// `BEFORE EACH ROW` → `BEFORE`; `INSTEAD OF` stays.
fn trigger_timing(kind: &str) -> String {
    if kind.starts_with("INSTEAD OF") {
        "INSTEAD OF".into()
    } else {
        kind.split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string()
    }
}

pub(super) fn read(
    session: &mut dyn DbSession,
    schema: &str,
    only: Option<&str>,
) -> Result<Schema, IdeError> {
    let s = literal(KIND, schema);
    let filter = |column: &str| {
        only.map(|name| format!(" AND {column} = {}", literal(KIND, name)))
            .unwrap_or_default()
    };

    // A materialized view's container table, the recycle bin and the
    // sequences of identity columns are not listed.
    let objects = rows(
        session,
        &format!(
            "SELECT o.object_name, o.object_type, tc.comments FROM all_objects o \
             LEFT JOIN all_tab_comments tc ON tc.owner = o.owner AND tc.table_name = o.object_name \
             WHERE o.owner = {s} \
               AND o.object_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW', 'SEQUENCE') \
               AND o.generated = 'N' AND o.secondary = 'N' \
               AND o.object_name NOT LIKE 'BIN$%' AND o.object_name NOT LIKE 'ISEQ$$%' \
               AND NOT (o.object_type = 'TABLE' AND EXISTS (SELECT 1 FROM all_mviews m \
                 WHERE m.owner = o.owner AND m.mview_name = o.object_name)){} \
             ORDER BY o.object_name",
            filter("o.object_name")
        ),
    )?;
    let mut sequences = Vec::new();
    let mut list = Vec::new();
    for row in &objects {
        let name = string(row, 0);
        let comment = optional(row, 2);
        match string(row, 1).as_str() {
            "SEQUENCE" => sequences.push(Sequence { name }),
            "VIEW" => list.push(Table::new(name, TableKind::View, comment)),
            "MATERIALIZED VIEW" => {
                list.push(Table::new(name, TableKind::MaterializedView, comment))
            }
            _ => list.push(Table::new(name, TableKind::Table, comment)),
        }
    }
    let mut tables = Tables::new(list);
    let mut errors = Vec::new();

    let columns = partial(
        &mut errors,
        "columns",
        rows(
            session,
            &format!(
                "SELECT c.table_name, c.column_name, {TYPE_TEXT}, c.nullable, c.data_default, \
                        cc.comments, c.identity_column, c.virtual_column, ic.generation_type \
                 FROM all_tab_cols c \
                 LEFT JOIN all_col_comments cc ON cc.owner = c.owner \
                   AND cc.table_name = c.table_name AND cc.column_name = c.column_name \
                 LEFT JOIN all_tab_identity_cols ic ON ic.owner = c.owner \
                   AND ic.table_name = c.table_name AND ic.column_name = c.column_name \
                 WHERE c.owner = {s} AND c.hidden_column = 'NO' AND c.user_generated = 'YES'{} \
                 ORDER BY c.table_name, c.column_id",
                filter("c.table_name")
            ),
        ),
    );
    for row in &columns {
        let Some(table) = tables.get(&string(row, 0)) else {
            continue;
        };
        let expression = optional(row, 4).map(|text| text.trim().to_string());
        let identity = string(row, 6) == "YES";
        let computed = string(row, 7) == "YES";
        let (default, generated) = if identity {
            (
                None,
                Some(format!(
                    "GENERATED {} AS IDENTITY",
                    optional(row, 8).unwrap_or_else(|| "ALWAYS".into())
                )),
            )
        } else if computed {
            (
                None,
                expression.map(|expression| format!("GENERATED ALWAYS AS ({expression}) VIRTUAL")),
            )
        } else {
            (expression.filter(|text| !text.is_empty()), None)
        };
        table.columns.push(Column {
            name: string(row, 1),
            type_name: string(row, 2),
            nullable: flag(row, 3),
            default,
            comment: optional(row, 5),
            auto_increment: identity,
            generated,
        });
    }

    let constraints = partial(
        &mut errors,
        "constraints",
        rows(
            session,
            &format!(
                "SELECT c.table_name, c.constraint_name, c.constraint_type, c.search_condition_vc, \
                        c.delete_rule, r.owner, r.table_name, c.generated, c.index_name, \
                        (SELECT LISTAGG(k.column_name, CHR(31)) WITHIN GROUP (ORDER BY k.position) \
                         FROM all_cons_columns k WHERE k.owner = c.owner \
                           AND k.constraint_name = c.constraint_name AND k.table_name = c.table_name), \
                        (SELECT LISTAGG(k.column_name, CHR(31)) WITHIN GROUP (ORDER BY k.position) \
                         FROM all_cons_columns k WHERE k.owner = c.r_owner \
                           AND k.constraint_name = c.r_constraint_name) \
                 FROM all_constraints c \
                 LEFT JOIN all_constraints r ON r.owner = c.r_owner \
                   AND r.constraint_name = c.r_constraint_name \
                 WHERE c.owner = {s} AND c.constraint_type IN ('P', 'U', 'R', 'C') \
                   AND c.table_name NOT LIKE 'BIN$%'{} \
                 ORDER BY c.table_name, c.constraint_name",
                filter("c.table_name")
            ),
        ),
    );
    // Indexes made for a key: (owner table, index) → primary.
    let mut key_indexes: BTreeMap<(String, String), bool> = BTreeMap::new();
    for row in &constraints {
        let table_name = string(row, 0);
        let Some(table) = tables.get(&table_name) else {
            continue;
        };
        let name = Some(string(row, 1));
        let columns = names(row, 9);
        match string(row, 2).as_str() {
            "P" => {
                if let Some(index) = optional(row, 8) {
                    key_indexes.insert((table_name.clone(), index), true);
                }
                table.primary_key = Some(PrimaryKey { name, columns });
            }
            "U" => {
                if let Some(index) = optional(row, 8) {
                    key_indexes.insert((table_name.clone(), index), false);
                }
            }
            "R" => table.foreign_keys.push(ForeignKey {
                name,
                columns,
                referenced_schema: optional(row, 5).filter(|owner| owner != schema),
                referenced_table: string(row, 6),
                referenced_columns: names(row, 10),
                on_update: None,
                on_delete: rule(optional(row, 4)),
                definition: None,
            }),
            _ => {
                let condition = string(row, 3);
                let generated = string(row, 7) == "GENERATED NAME";
                if condition.is_empty() || (generated && not_null_check(&condition)) {
                    continue;
                }
                table.checks.push(Check {
                    name: if generated { None } else { name },
                    expression: format!("({condition})"),
                });
            }
        }
    }

    let indexes = partial(
        &mut errors,
        "indexes",
        rows(
            session,
            &format!(
                "SELECT i.table_name, i.index_name, i.uniqueness, \
                        (SELECT LISTAGG(ic.column_name, CHR(31)) \
                           WITHIN GROUP (ORDER BY ic.column_position) \
                         FROM all_ind_columns ic \
                         WHERE ic.index_owner = i.owner AND ic.index_name = i.index_name) \
                 FROM all_indexes i \
                 WHERE i.table_owner = {s} AND i.table_type = 'TABLE' \
                   AND i.index_type NOT IN ('LOB', 'CLUSTER'){} \
                 ORDER BY i.table_name, i.index_name",
                filter("i.table_name")
            ),
        ),
    );
    // Function-based (and descending) indexes name hidden columns; their
    // expressions replace them.
    let expressions = partial(
        &mut errors,
        "index expressions",
        rows(
            session,
            &format!(
                "SELECT e.index_name, e.column_position, e.column_expression \
                 FROM all_ind_expressions e WHERE e.table_owner = {s}{}",
                filter("e.table_name")
            ),
        ),
    );
    for row in &indexes {
        let table_name = string(row, 0);
        let Some(table) = tables.get(&table_name) else {
            continue;
        };
        let name = string(row, 1);
        let mut columns = names(row, 3);
        for expression in expressions.iter().filter(|e| string(e, 0) == name) {
            let position = integer(expression, 1);
            if let Some(column) = usize::try_from(position - 1)
                .ok()
                .and_then(|at| columns.get_mut(at))
            {
                *column = string(expression, 2).trim().to_string();
            }
        }
        let key = key_indexes.get(&(table_name, name.clone())).copied();
        table.indexes.push(Index {
            name,
            columns,
            unique: string(row, 2) == "UNIQUE",
            primary: key == Some(true),
            constraint: key.is_some(),
            definition: None,
        });
    }

    let triggers = partial(
        &mut errors,
        "triggers",
        rows(
            session,
            &format!(
                "SELECT t.table_name, t.trigger_name, t.trigger_type, t.triggering_event \
                 FROM all_triggers t \
                 WHERE t.table_owner = {s} AND t.base_object_type IN ('TABLE', 'VIEW'){} \
                 ORDER BY t.table_name, t.trigger_name",
                filter("t.table_name")
            ),
        ),
    );
    for row in &triggers {
        let Some(table) = tables.get(&string(row, 0)) else {
            continue;
        };
        table.triggers.push(Trigger {
            name: string(row, 1),
            timing: trigger_timing(&string(row, 2)),
            events: string(row, 3)
                .split(" OR ")
                .map(|event| event.trim().to_string())
                .filter(|event| !event.is_empty())
                .collect(),
            definition: None,
        });
    }

    let mut routines = Vec::new();
    if only.is_none() {
        let objects = partial(
            &mut errors,
            "routines",
            rows(
                session,
                &format!(
                    "SELECT object_name, object_type FROM all_objects \
                     WHERE owner = {s} AND object_type IN ('FUNCTION', 'PROCEDURE', 'PACKAGE') \
                     ORDER BY object_name"
                ),
            ),
        );
        let arguments = partial(
            &mut errors,
            "arguments",
            rows(
                session,
                &format!(
                    "SELECT object_name, argument_name, in_out, data_type, position \
                     FROM all_arguments \
                     WHERE owner = {s} AND package_name IS NULL AND data_level = 0 \
                     ORDER BY object_name, overload, position"
                ),
            ),
        );
        for row in &objects {
            let name = string(row, 0);
            let kind = match string(row, 1).as_str() {
                "FUNCTION" => RoutineKind::Function,
                "PROCEDURE" => RoutineKind::Procedure,
                _ => RoutineKind::Package,
            };
            let mut list = Vec::new();
            let mut returns = None;
            for argument in arguments.iter().filter(|a| string(a, 0) == name) {
                match optional(argument, 1) {
                    None if integer(argument, 4) == 0 => returns = optional(argument, 3),
                    None => {}
                    Some(argument_name) => {
                        let mode = match string(argument, 2).as_str() {
                            "IN" => String::new(),
                            other => format!("{other} "),
                        };
                        list.push(format!("{argument_name} {mode}{}", string(argument, 3)));
                    }
                }
            }
            routines.push(Routine {
                name,
                kind,
                arguments: list.join(", "),
                returns,
            });
        }
    }

    Ok(Schema {
        name: schema.to_string(),
        tables: tables.list,
        routines,
        sequences,
        errors,
    })
}

/// `DBMS_METADATA.GET_DDL` of one object, trimmed.
fn metadata(
    session: &mut dyn DbSession,
    function: &str,
    kind: &str,
    name: &str,
    schema: &str,
) -> Result<String, IdeError> {
    let sql = format!(
        "SELECT DBMS_METADATA.{function}({}, {}, {}) FROM dual",
        literal(KIND, kind),
        literal(KIND, name),
        literal(KIND, schema)
    );
    rows(session, &sql)?
        .first()
        .and_then(|row| optional(row, 0))
        .map(|text| text.trim().to_string())
        .ok_or_else(|| not_found(name))
}

pub(super) fn ddl(
    session: &mut dyn DbSession,
    schema: &str,
    object: &ObjectRef,
) -> Result<String, IdeError> {
    rows(
        session,
        "BEGIN \
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'PRETTY', TRUE); \
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'SQLTERMINATOR', TRUE); \
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'SEGMENT_ATTRIBUTES', FALSE); \
         END;",
    )?;
    let result = object_ddl(session, schema, object);
    let _ = rows(
        session,
        "BEGIN DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'DEFAULT'); END;",
    );
    result
}

fn object_ddl(
    session: &mut dyn DbSession,
    schema: &str,
    object: &ObjectRef,
) -> Result<String, IdeError> {
    let get = "GET_DDL";
    match object {
        ObjectRef::Table(name) => {
            let table = read(session, schema, Some(name))?
                .tables
                .into_iter()
                .find(|table| table.name == *name)
                .ok_or_else(|| not_found(name))?;
            let mut parts = vec![metadata(session, get, "TABLE", name, schema)?];
            for index in table.indexes.iter().filter(|index| !index.constraint) {
                parts.push(metadata(session, get, "INDEX", &index.name, schema)?);
            }
            // ORA-31608 when the table has no comments.
            if let Ok(comments) = metadata(session, "GET_DEPENDENT_DDL", "COMMENT", name, schema) {
                parts.push(comments);
            }
            for trigger in &table.triggers {
                parts.push(metadata(session, get, "TRIGGER", &trigger.name, schema)?);
            }
            Ok(parts.join("\n\n"))
        }
        ObjectRef::View(name) => metadata(session, get, "VIEW", name, schema),
        ObjectRef::MaterializedView(name) => {
            metadata(session, get, "MATERIALIZED_VIEW", name, schema)
        }
        ObjectRef::Sequence(name) => metadata(session, get, "SEQUENCE", name, schema),
        ObjectRef::Routine { name, kind, .. } => {
            let kind = match kind {
                RoutineKind::Function => "FUNCTION",
                RoutineKind::Procedure => "PROCEDURE",
                RoutineKind::Package => "PACKAGE",
            };
            metadata(session, get, kind, name, schema)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_text() {
        assert!(not_null_check("\"NAME\" IS NOT NULL"));
        assert!(!not_null_check("\"A\" IS NOT NULL OR \"B\" IS NOT NULL"));
        assert!(!not_null_check("amount > 0"));
        assert_eq!(trigger_timing("BEFORE EACH ROW"), "BEFORE");
        assert_eq!(trigger_timing("INSTEAD OF"), "INSTEAD OF");
        assert_eq!(trigger_timing("AFTER STATEMENT"), "AFTER");
    }

    fn run(session: &mut dyn DbSession, sql: &str) {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }

    #[test]
    fn real_oracle_catalog_ddl_and_plans_when_configured() {
        // Apart, as in drivers/oracle.rs: SKIPPED, not BLOCKED.
        let Ok(url) = std::env::var("PHPIDE_TEST_ORACLE_URL") else {
            eprintln!("SKIPPED: PHPIDE_TEST_ORACLE_URL missing; the Oracle catalog not checked");
            return;
        };
        let mut session = crate::drivers::remote::connect(&url).unwrap();
        let s = &mut *session;
        for drop in [
            "DROP MATERIALIZED VIEW px_totals",
            "DROP VIEW px_recent",
            "DROP TABLE px_items PURGE",
            "DROP TABLE px_orders PURGE",
            "DROP SEQUENCE px_seq",
            "DROP FUNCTION px_double",
            "DROP PACKAGE px_tools",
        ] {
            let _ = s.execute(drop, &QueryOptions::default());
        }
        run(
            s,
            "CREATE TABLE px_orders (id NUMBER GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, \
             code VARCHAR2(20 CHAR) NOT NULL CONSTRAINT px_orders_code UNIQUE, \
             total NUMBER(10,2) DEFAULT 0 CHECK (total >= 0), \
             doubled NUMBER GENERATED ALWAYS AS (total * 2) VIRTUAL, \
             created DATE DEFAULT SYSDATE, note CLOB)",
        );
        run(s, "COMMENT ON TABLE px_orders IS 'orders'");
        run(s, "COMMENT ON COLUMN px_orders.total IS 'with taxes'");
        run(
            s,
            "CREATE INDEX px_orders_lower ON px_orders (LOWER(code), created DESC)",
        );
        run(
            s,
            "CREATE TABLE px_items (order_id NUMBER NOT NULL \
               CONSTRAINT px_items_order REFERENCES px_orders (id) ON DELETE CASCADE, \
             line NUMBER(3) NOT NULL, raw_data RAW(16), \
             CONSTRAINT px_items_pk PRIMARY KEY (order_id, line))",
        );
        run(
            s,
            "CREATE OR REPLACE TRIGGER px_orders_touch BEFORE INSERT OR UPDATE ON px_orders \
             FOR EACH ROW BEGIN :NEW.created := SYSDATE; END;\n/",
        );
        run(s, "CREATE VIEW px_recent AS SELECT id, code FROM px_orders");
        run(
            s,
            "CREATE MATERIALIZED VIEW px_totals AS SELECT COUNT(*) AS n FROM px_orders",
        );
        run(s, "CREATE SEQUENCE px_seq START WITH 10");
        run(
            s,
            "CREATE OR REPLACE FUNCTION px_double (n IN NUMBER, label OUT VARCHAR2) RETURN NUMBER IS \
             BEGIN label := 'x'; RETURN n * 2; END;",
        );
        run(
            s,
            "CREATE OR REPLACE PACKAGE px_tools AS FUNCTION one RETURN NUMBER; END px_tools;",
        );

        let list = list_schemas(s).unwrap();
        assert!(list
            .schemas
            .iter()
            .any(|entry| entry.name == "PHPIDE" && !entry.system));
        assert!(list
            .schemas
            .iter()
            .any(|entry| entry.name == "SYS" && entry.system));
        assert_eq!(list.current.as_deref(), Some("PHPIDE"));

        let schema = read_schema(s, "PHPIDE").unwrap();
        assert!(schema.errors.is_empty(), "{:?}", schema.errors);
        let kinds: Vec<(&str, TableKind)> = schema
            .tables
            .iter()
            .filter(|table| table.name.starts_with("PX_"))
            .map(|table| (table.name.as_str(), table.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("PX_ITEMS", TableKind::Table),
                ("PX_ORDERS", TableKind::Table),
                ("PX_RECENT", TableKind::View),
                ("PX_TOTALS", TableKind::MaterializedView),
            ]
        );
        assert!(schema.sequences.iter().any(|seq| seq.name == "PX_SEQ"));
        assert!(
            !schema
                .sequences
                .iter()
                .any(|seq| seq.name.starts_with("ISEQ$$")),
            "identity sequences are the columns'"
        );
        let orders = schema.table("PX_ORDERS").unwrap();
        assert_eq!(orders.comment.as_deref(), Some("orders"));
        let id = orders.column("ID").unwrap();
        assert!(id.auto_increment);
        assert_eq!(
            id.generated.as_deref(),
            Some("GENERATED BY DEFAULT AS IDENTITY")
        );
        assert_eq!(id.default, None);
        let code = orders.column("CODE").unwrap();
        assert_eq!(code.type_name, "VARCHAR2(20 CHAR)");
        assert!(!code.nullable);
        let total = orders.column("TOTAL").unwrap();
        assert_eq!(total.type_name, "NUMBER(10,2)");
        assert_eq!(total.default.as_deref(), Some("0"));
        assert_eq!(total.comment.as_deref(), Some("with taxes"));
        assert_eq!(
            orders.column("DOUBLED").unwrap().generated.as_deref(),
            Some("GENERATED ALWAYS AS (\"TOTAL\"*2) VIRTUAL")
        );
        assert_eq!(orders.column("CREATED").unwrap().type_name, "DATE");
        assert_eq!(orders.column("NOTE").unwrap().type_name, "CLOB");
        assert_eq!(orders.primary_key.as_ref().unwrap().columns, ["ID"]);
        assert_eq!(orders.checks.len(), 1, "{:?}", orders.checks);
        assert_eq!(orders.checks[0].expression, "(total >= 0)");
        let lower = orders
            .indexes
            .iter()
            .find(|index| index.name == "PX_ORDERS_LOWER")
            .unwrap();
        assert_eq!(lower.columns, ["LOWER(\"CODE\")", "\"CREATED\""]);
        assert!(!lower.constraint);
        let unique = orders
            .indexes
            .iter()
            .find(|index| index.name == "PX_ORDERS_CODE")
            .unwrap();
        assert!(unique.unique && unique.constraint && !unique.primary);
        assert!(orders.indexes.iter().any(|index| index.primary));
        assert_eq!(orders.triggers.len(), 1);
        assert_eq!(orders.triggers[0].timing, "BEFORE");
        assert_eq!(orders.triggers[0].events, ["INSERT", "UPDATE"]);
        assert_eq!(orders.row_key().unwrap(), ["ID"]);
        let items = schema.table("PX_ITEMS").unwrap();
        assert_eq!(
            items.primary_key.as_ref().unwrap().columns,
            ["ORDER_ID", "LINE"]
        );
        let key = &items.foreign_keys[0];
        assert_eq!(key.referenced_table, "PX_ORDERS");
        assert_eq!(key.referenced_schema, None);
        assert_eq!(key.referenced_columns, ["ID"]);
        assert_eq!(key.on_delete.as_deref(), Some("CASCADE"));
        let double = schema
            .routines
            .iter()
            .find(|routine| routine.name == "PX_DOUBLE")
            .unwrap();
        assert_eq!(double.kind, RoutineKind::Function);
        assert_eq!(double.arguments, "N NUMBER, LABEL OUT VARCHAR2");
        assert_eq!(double.returns.as_deref(), Some("NUMBER"));
        assert!(schema
            .routines
            .iter()
            .any(|routine| routine.name == "PX_TOOLS" && routine.kind == RoutineKind::Package));
        let one = read_table(s, "PHPIDE", "PX_ORDERS").unwrap().unwrap();
        assert_eq!(&one, orders);

        // DDL from DBMS_METADATA, and back.
        let table_ddl = ddl(s, "PHPIDE", &ObjectRef::Table("PX_ITEMS".into())).unwrap();
        assert!(
            table_ddl.starts_with("CREATE TABLE \"PHPIDE\".\"PX_ITEMS\""),
            "{table_ddl}"
        );
        assert!(!table_ddl.contains("TABLESPACE"), "{table_ddl}");
        let orders_ddl = ddl(s, "PHPIDE", &ObjectRef::Table("PX_ORDERS".into())).unwrap();
        assert!(orders_ddl.contains("CREATE INDEX \"PHPIDE\".\"PX_ORDERS_LOWER\""));
        assert!(orders_ddl.contains("COMMENT ON TABLE"));
        assert!(orders_ddl.contains("TRIGGER \"PHPIDE\".\"PX_ORDERS_TOUCH\""));
        let function = ObjectRef::Routine {
            name: "PX_DOUBLE".into(),
            kind: RoutineKind::Function,
            arguments: String::new(),
        };
        let function_ddl = ddl(s, "PHPIDE", &function).unwrap();
        assert!(function_ddl.trim_end().ends_with('/'), "{function_ddl}");
        let sequence_ddl = ddl(s, "PHPIDE", &ObjectRef::Sequence("PX_SEQ".into())).unwrap();
        assert!(sequence_ddl.contains("CREATE SEQUENCE"));
        run(s, "DROP TABLE px_items PURGE");
        for statement in crate::split_statements(&table_ddl, DriverKind::Oracle) {
            run(s, &statement);
        }
        let again = read_schema(s, "PHPIDE").unwrap();
        assert_eq!(again.table("PX_ITEMS"), schema.table("PX_ITEMS"));

        // Plans: estimated from EXPLAIN PLAN; analyzed with the actual rows
        // (the session may read V$SQL_PLAN_STATISTICS_ALL) and undone.
        run(s, "INSERT INTO px_orders (code, total) VALUES ('a', 1)");
        let query = "SELECT o.code, COUNT(*) FROM px_orders o JOIN px_items i \
                     ON i.order_id = o.id GROUP BY o.code";
        let plan = crate::plan::explain(s, query, false).unwrap();
        assert!(!plan.analyzed);
        assert!(
            plan.root.operation.starts_with("SELECT STATEMENT"),
            "{plan:?}"
        );
        assert!(plan.root.cost.is_some());
        assert!(
            plan.root
                .walk()
                .iter()
                .any(|(_, node)| node.operation.contains("PX_ORDERS")),
            "{plan:?}"
        );
        assert!(plan.raw.contains("Plan hash value"), "{}", plan.raw);
        let analyzed =
            crate::plan::explain(s, "UPDATE px_orders SET total = total + 1", true).unwrap();
        assert!(analyzed.analyzed, "{analyzed:?}");
        assert!(analyzed.execution_ms.is_some());
        // The test user reads the V$ views: actual rows and times per step.
        assert!(analyzed.note.is_none(), "{analyzed:?}");
        assert!(
            analyzed
                .root
                .walk()
                .iter()
                .any(|(_, node)| node.actual_rows.is_some() && node.time_ms.is_some()),
            "{analyzed:?}"
        );
        assert!(analyzed.raw.contains("A-Rows"), "{}", analyzed.raw);
        let ExecResult::Rows { rows: totals, .. } = s
            .execute(
                "SELECT total FROM px_orders WHERE code = 'a'",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("total")
        };
        assert_eq!(
            totals[0][0],
            Value::Decimal("1".into()),
            "the UPDATE was undone"
        );

        for drop in [
            "DROP MATERIALIZED VIEW px_totals",
            "DROP VIEW px_recent",
            "DROP TABLE px_items PURGE",
            "DROP TABLE px_orders PURGE",
            "DROP SEQUENCE px_seq",
            "DROP FUNCTION px_double",
            "DROP PACKAGE px_tools",
        ] {
            run(s, drop);
        }
    }
}
