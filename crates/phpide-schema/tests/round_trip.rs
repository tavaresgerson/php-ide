//! Round trip of the modeler's DDL (PLANO-3X, 24.3): the generated DDL is
//! applied, the schema is read again, and the model must come back the
//! same — for `CREATE TABLE` and for every kind of `ALTER`.
//!
//! SQLite always; PostgreSQL, MySQL and MariaDB when the variables of
//! `scripts/db-test-servers.sh` are set (the `database` CI job sets them):
//!
//!   eval "$(scripts/db-test-servers.sh up)" && cargo test -p phpide-schema

use phpide_schema::{alter_script, generator, Check, Column, Dialect, FkAction, ForeignKey};
use phpide_schema::{Identity, Index, IndexPart, PrimaryKey, Table};

mod common;
use common::{sql, targets};

/// Types as a user of each dialect would type them.
fn types(dialect: Dialect) -> (&'static str, &'static str, &'static str) {
    match dialect {
        Dialect::Sqlite => ("INTEGER", "VARCHAR(120)", "NUMERIC(10,2)"),
        Dialect::PostgreSql => ("integer", "varchar(120)", "numeric(10,2)"),
        Dialect::MySql | Dialect::MariaDb => ("int", "varchar(120)", "decimal(10,2)"),
    }
}

fn customers(dialect: Dialect) -> Table {
    let (int, text, _) = types(dialect);
    let mut id = Column::new("id", int).not_null();
    id.identity = Some(Identity::ByDefault);
    let mut table = Table::named("customers");
    table.columns = vec![
        id,
        Column::new("email", text).not_null(),
        Column::new("name", text).default_value("'anon'"),
    ];
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    table.indexes.push(Index {
        name: (dialect != Dialect::Sqlite).then(|| "customers_email_key".into()),
        parts: vec![IndexPart::Column("email".into())],
        unique: true,
        constraint: !dialect.is_mysql_family(),
        predicate: None,
    });
    if dialect != Dialect::Sqlite {
        table.comment = Some("People who buy".into());
        table.columns[1].comment = Some("Where we write".into());
    }
    table
}

fn orders(dialect: Dialect) -> Table {
    let (int, text, money) = types(dialect);
    let mut id = Column::new("id", int).not_null();
    id.identity = Some(Identity::ByDefault);
    let mut table = Table::named("orders");
    table.columns = vec![
        id,
        Column::new("customer_id", int).not_null(),
        Column::new("total", money).not_null().default_value("0.00"),
        Column::new("status", text)
            .not_null()
            .default_value("'new'"),
    ];
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    table.foreign_keys.push(ForeignKey {
        name: Some("orders_customer_fk".into()),
        columns: vec!["customer_id".into()],
        referenced_table: "customers".into(),
        referenced_columns: vec!["id".into()],
        on_delete: FkAction::Cascade,
        ..ForeignKey::default()
    });
    table
        .indexes
        .push(Index::on("orders_customer_idx", &["customer_id"]));
    table.checks.push(Check {
        name: Some("total_positive".into()),
        expression: "total >= 0".into(),
    });
    table
}

#[test]
fn created_tables_read_back_the_same() {
    for mut target in targets("phpide_model_create") {
        let d = target.dialect;
        for table in [customers(d), orders(d)] {
            let script = generator(d).create_table(target.schema(), &table);
            target.run(&script);
            let read = target.assert_reads_as(&table, "CREATE TABLE");
            // The model read from the server writes the same table again.
            target.run(&generator(d).drop_table(target.schema(), &table.name));
            let again = generator(d).create_table(target.schema(), &read);
            target.run(&again);
            target.assert_reads_as(&read, "CREATE TABLE from the read model");
        }
    }
}

/// One `ALTER` step: the new model, the renames, a name for the report.
type Step = (
    &'static str,
    fn(Dialect, &mut Table) -> Vec<(String, String)>,
);

fn steps() -> Vec<Step> {
    vec![
        ("add a column", |_, t| {
            t.columns.push(Column::new("note", "text"));
            vec![]
        }),
        ("rename a column", |_, t| {
            t.columns[4].name = "remark".into();
            vec![("note".into(), "remark".into())]
        }),
        ("change a type", |_, t| {
            t.columns[4].data_type = "varchar(200)".into();
            vec![]
        }),
        ("set a default", |_, t| {
            t.columns[4].default = Some("'none'".into());
            vec![]
        }),
        ("set NOT NULL", |_, t| {
            t.columns[4].nullable = false;
            vec![]
        }),
        ("drop the default", |_, t| {
            t.columns[4].default = None;
            vec![]
        }),
        ("add an index", |_, t| {
            t.indexes.push(Index::on("orders_remark_idx", &["remark"]));
            vec![]
        }),
        ("add a check", |_, t| {
            t.checks.push(Check {
                name: Some("remark_set".into()),
                expression: "remark <> ''".into(),
            });
            vec![]
        }),
        ("drop the check and the index", |_, t| {
            t.checks.retain(|c| c.name.as_deref() != Some("remark_set"));
            t.indexes
                .retain(|i| i.name.as_deref() != Some("orders_remark_idx"));
            vec![]
        }),
        ("change a foreign key", |_, t| {
            t.foreign_keys[0].on_update = FkAction::Cascade;
            vec![]
        }),
        ("drop a column", |_, t| {
            t.columns.pop();
            vec![]
        }),
        ("rename the table", |_, t| {
            t.name = "purchases".into();
            vec![]
        }),
        ("comment the table", |d, t| {
            if d != Dialect::Sqlite {
                t.comment = Some("Bought".into());
            }
            vec![]
        }),
    ]
}

#[test]
fn every_alter_reads_back_as_the_model() {
    for mut target in targets("phpide_model_alter") {
        let d = target.dialect;
        let mut current = Vec::new();
        for table in [customers(d), orders(d)] {
            target.run(&generator(d).create_table(target.schema(), &table));
            current.push(target.read(&table.name));
        }
        let mut orders = current.pop().unwrap();
        let schema = target.schema.clone();
        let q = |name: &str| format!("{}.{}", d.quote(&schema), d.quote(name));
        sql(
            &mut *target.session,
            &format!("INSERT INTO {} (email) VALUES ('a@b.c')", q("customers")),
        );
        sql(
            &mut *target.session,
            &format!(
                "INSERT INTO {} (customer_id, total) VALUES (1, 10)",
                q("orders")
            ),
        );
        for (step, change) in steps() {
            let mut next = orders.clone();
            let renames = change(d, &mut next);
            if step == "set NOT NULL" {
                sql(
                    &mut *target.session,
                    &format!("UPDATE {} SET remark = 'x'", q(&orders.name)),
                );
            }
            let script = alter_script(d, target.schema(), &orders, &next, &renames);
            assert!(
                !script.is_empty() || next == orders,
                "{}: {step} wrote nothing",
                d.label()
            );
            target.run(&script);
            orders = target.assert_reads_as(&next, step);
        }
        assert!(
            target.count(&orders.name).contains('1'),
            "{}: the row survived",
            d.label()
        );
    }
}

#[test]
fn primary_keys_are_added_and_dropped() {
    for mut target in targets("phpide_model_keys") {
        let d = target.dialect;
        let (_, text, _) = types(d);
        let mut tags = Table::named("tags");
        tags.columns = vec![
            Column::new("code", "varchar(10)").not_null(),
            Column::new("label", text),
        ];
        target.run(&generator(d).create_table(target.schema(), &tags));
        let tags = target.read("tags");
        let mut keyed = tags.clone();
        keyed.primary_key = Some(PrimaryKey {
            name: None,
            columns: vec!["code".into()],
        });
        target.run(&alter_script(d, target.schema(), &tags, &keyed, &[]));
        let keyed = target.assert_reads_as(&keyed, "add a primary key");
        let mut wider = keyed.clone();
        wider.columns[1].nullable = false;
        wider.primary_key = Some(PrimaryKey {
            name: None,
            columns: vec!["code".into(), "label".into()],
        });
        target.run(&alter_script(d, target.schema(), &keyed, &wider, &[]));
        let wider = target.assert_reads_as(&wider, "change the primary key");
        let mut bare = wider.clone();
        bare.primary_key = None;
        target.run(&alter_script(d, target.schema(), &wider, &bare, &[]));
        target.assert_reads_as(&bare, "drop the primary key");
    }
}
