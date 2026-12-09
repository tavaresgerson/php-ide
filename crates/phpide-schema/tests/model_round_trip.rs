//! Round trip of a project model (PLANO-3X, 37.5): a DBML model is created
//! in each database, the schema is read back, and every table must come
//! back as the model planned it — enums, keys, indexes, checks, notes and
//! the junction table of a many-to-many relation included.
//!
//!   eval "$(scripts/db-test-servers.sh up)" && cargo test -p phpide-schema

mod common;

use common::targets;
use phpide_schema::dbml;
use phpide_schema::dbmodel::forward::{create_script_in, plan, Placement};
use phpide_schema::dbmodel::import::from_sql;
use phpide_schema::{diff_tables, Dialect, Table};

const MODEL: &str = r#"Project shop {
  database_type: 'PostgreSQL'
}

enum order_status {
  created
  paid
}

Table customers {
  id integer [pk, increment]
  email varchar(120) [not null, unique, note: 'Where we write']
  name varchar(120) [default: 'anon']

  Note: 'People who buy'
}

Table orders {
  id integer [pk, increment]
  customer_id integer [not null]
  status order_status [not null, default: 'created']
  total numeric(10,2) [not null, default: 0]

  indexes {
    customer_id [name: 'orders_customer_idx']
  }

  checks {
    `total >= 0` [name: 'total_positive']
  }
}

Table products {
  id integer [pk]
  title varchar(120) [not null]
}

Ref orders_customer_fk: orders.customer_id > customers.id [delete: cascade]
Ref: orders.id <> products.id
"#;

#[test]
fn a_model_created_in_each_database_reads_back_as_planned() {
    let model = dbml::parse(MODEL).unwrap().model;
    for mut target in targets("phpide_model_dbml") {
        let dialect = target.dialect;
        let schema = target.schema.clone();
        let placement = Placement::Schema(&schema);
        let script = create_script_in(&model, dialect, placement);
        target.run(&script);
        let (planned, _) = plan(&model, dialect, placement);
        assert_eq!(planned.len(), 4);
        for item in planned {
            let actual = target.read(&item.table.name);
            assert_same(dialect, &item.table, &actual, &script.text());
        }
    }
}

/// A dump of the created schema, made by the server's own tool, is read
/// back into a model with the same tables (38.2: a model from SQL).
#[test]
fn a_real_dump_becomes_the_same_model() {
    let model = dbml::parse(MODEL).unwrap().model;
    for mut target in targets("phpide_model_dump") {
        let dialect = target.dialect;
        if dialect == Dialect::Sqlite {
            continue;
        }
        let schema = target.schema.clone();
        let placement = Placement::Schema(&schema);
        target.run(&create_script_in(&model, dialect, placement));
        let Some(text) = dump(dialect, &schema) else {
            continue;
        };
        let (imported, report) = from_sql(&text, None);
        assert!(report.detected, "{}: dialect not detected", dialect.label());
        assert!(
            report.dialect == dialect
                || (dialect.is_mysql_family() && report.dialect.is_mysql_family())
        );
        assert_eq!(report.tables, 4, "{}:\n{text}", dialect.label());
        let (planned, _) = plan(&model, dialect, placement);
        for item in planned {
            let found = imported.table(&item.table.name).unwrap_or_else(|| {
                panic!("{}: no {} in the dump", dialect.label(), item.table.name)
            });
            let mut expected = item.table.clone();
            for column in &mut expected.columns {
                if let Some((_, last)) = column.data_type.rsplit_once('.') {
                    column.data_type = last.to_string();
                }
                if dialect.is_mysql_family() && column.data_type.starts_with("ENUM(") {
                    column.data_type = format!("{}_{}", item.table.name, column.name);
                }
            }
            assert_same(dialect, &expected, &found.table, &text);
        }
    }
}

/// The schema of `schema` as the server's dump tool writes it; `None`
/// (BLOCKED) without the tools of `scripts/db-test-servers.sh`.
fn dump(dialect: Dialect, schema: &str) -> Option<String> {
    let (tools, url) = match dialect {
        Dialect::PostgreSql => ("PHPIDE_TEST_PG_TOOLS", "PHPIDE_TEST_POSTGRES_URL"),
        Dialect::MySql => ("PHPIDE_TEST_MYSQL_TOOLS", "PHPIDE_TEST_MYSQL_URL"),
        Dialect::MariaDb => ("PHPIDE_TEST_MARIADB_TOOLS", "PHPIDE_TEST_MARIADB_URL"),
        Dialect::Sqlite => return None,
    };
    let (Ok(tools), Ok(url)) = (std::env::var(tools), std::env::var(url)) else {
        eprintln!("BLOCKED: {tools} missing; the dump is not checked");
        return None;
    };
    let tools = std::path::Path::new(&tools);
    let output = if dialect == Dialect::PostgreSql {
        std::process::Command::new(tools.join("pg_dump"))
            .args(["--schema-only", &format!("--schema={schema}"), &url])
            .output()
    } else {
        let rest = url.split_once("://")?.1;
        let (credentials, address) = rest.split_once('@')?;
        let (user, password) = credentials.split_once(':')?;
        let host_port = address.split('/').next()?;
        let (host, port) = host_port.split_once(':')?;
        let tool = if dialect == Dialect::MariaDb {
            "mariadb-dump"
        } else {
            "mysqldump"
        };
        std::process::Command::new(tools.join(tool))
            .args([
                "--no-data",
                "--skip-ssl",
                &format!("--host={host}"),
                &format!("--port={port}"),
                &format!("--user={user}"),
                &format!("--password={password}"),
                schema,
            ])
            .output()
    };
    let output = output.ok()?;
    assert!(
        output.status.success(),
        "{}: {}",
        dialect.label(),
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn assert_same(dialect: Dialect, planned: &Table, actual: &Table, context: &str) {
    let mut expected = planned.clone();
    let mut read = actual.clone();
    // The server names what the model leaves unnamed; compare the
    // definitions, not the generated names.
    expected.indexes.iter_mut().for_each(|i| i.name = None);
    read.indexes.iter_mut().for_each(|i| i.name = None);
    for (e, r) in expected.indexes.iter_mut().zip(read.indexes.iter_mut()) {
        e.constraint = r.constraint;
    }
    expected.checks.iter_mut().for_each(|c| c.name = None);
    read.checks.iter_mut().for_each(|c| c.name = None);
    if let (Some(e), Some(r)) = (&mut expected.primary_key, &read.primary_key) {
        e.name = r.name.clone();
    }
    for (e, r) in expected.foreign_keys.iter_mut().zip(&read.foreign_keys) {
        if e.name.is_none() {
            e.name = r.name.clone();
        }
        e.referenced_schema = r.referenced_schema.clone();
    }
    let changes = diff_tables(&expected, &read, &[]);
    assert!(
        changes.is_empty(),
        "{}: {}: {changes:#?}\nplanned {expected:#?}\nread {read:#?}\n\n{context}",
        dialect.label(),
        planned.name,
    );
}
