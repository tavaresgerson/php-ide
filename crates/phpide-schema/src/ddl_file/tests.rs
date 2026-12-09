//! DDL files read back into tables.

use super::*;
use crate::diff::diff_tables;
use crate::model::{Check, Column, FkAction, ForeignKey, IndexPart, PrimaryKey};
use crate::{generator, Dialect};

fn orders(dialect: Dialect) -> Vec<Table> {
    let (int, text) = match dialect {
        Dialect::Sqlite => ("INTEGER", "TEXT"),
        Dialect::PostgreSql => ("integer", "character varying(80)"),
        _ => ("int", "varchar(80)"),
    };
    let mut customers = Table::named("customers");
    let mut id = Column::new("id", int).not_null();
    id.identity = Some(Identity::ByDefault);
    customers.columns = vec![id.clone(), Column::new("email", text).not_null()];
    customers.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    customers.indexes.push(Index {
        name: (dialect != Dialect::Sqlite).then(|| "customers_email_key".into()),
        parts: vec![IndexPart::Column("email".into())],
        unique: true,
        constraint: !dialect.is_mysql_family(),
        predicate: None,
    });
    let mut orders = Table::named("orders");
    orders.columns = vec![
        id,
        Column::new("customer_id", int).not_null(),
        Column::new("status", text)
            .not_null()
            .default_value("'new'"),
        Column::new("note", text),
    ];
    if dialect != Dialect::Sqlite {
        orders.comment = Some("What was bought".into());
        orders.columns[3].comment = Some("Free text".into());
    }
    orders.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    orders.foreign_keys.push(ForeignKey {
        name: Some("orders_customer_fk".into()),
        columns: vec!["customer_id".into()],
        referenced_table: "customers".into(),
        referenced_columns: vec!["id".into()],
        on_delete: FkAction::Cascade,
        ..ForeignKey::default()
    });
    orders
        .indexes
        .push(Index::on("orders_status_idx", &["status"]));
    orders.checks.push(Check {
        name: Some("status_set".into()),
        expression: "status <> ''".into(),
    });
    vec![customers, orders]
}

#[test]
fn the_modelers_own_ddl_reads_back_the_same() {
    for dialect in [Dialect::Sqlite, Dialect::PostgreSql, Dialect::MySql] {
        let tables = orders(dialect);
        let text: String = tables
            .iter()
            .map(|t| generator(dialect).create_table(Some("shop"), t).text())
            .collect();
        let file = parse(&text, dialect);
        assert_eq!(file.skipped, 0, "{text}");
        for table in &tables {
            let read = file.tables.iter().find(|t| t.name == table.name).unwrap();
            let changes = diff_tables(table, read, &[]);
            assert!(
                changes.is_empty(),
                "{}: {changes:#?}\n{text}",
                dialect.label()
            );
        }
    }
}

#[test]
fn a_pg_dump_schema() {
    let text = "
        -- PostgreSQL database dump
        SET statement_timeout = 0;
        CREATE TABLE public.orders (
            id integer NOT NULL,
            customer_id integer,
            total numeric(10,2) DEFAULT 0.00 NOT NULL,
            CONSTRAINT total_positive CHECK ((total >= (0)::numeric))
        );
        COMMENT ON TABLE public.orders IS 'People''s orders';
        CREATE SEQUENCE public.orders_id_seq AS integer START WITH 1;
        ALTER TABLE ONLY public.orders ALTER COLUMN id SET DEFAULT nextval('public.orders_id_seq'::regclass);
        ALTER TABLE ONLY public.orders ADD CONSTRAINT orders_pkey PRIMARY KEY (id);
        CREATE INDEX orders_customer ON public.orders USING btree (customer_id) WHERE (customer_id IS NOT NULL);
        ALTER TABLE ONLY public.orders
            ADD CONSTRAINT orders_customer_fk FOREIGN KEY (customer_id) REFERENCES public.customers(id) ON DELETE SET NULL;
        CREATE FUNCTION public.f() RETURNS integer LANGUAGE sql AS $$ SELECT 1; $$;
    ";
    let file = parse(text, Dialect::PostgreSql);
    let orders = &file.tables[0];
    assert_eq!(orders.comment.as_deref(), Some("People's orders"));
    assert_eq!(orders.columns[0].identity, Some(Identity::ByDefault));
    assert_eq!(
        orders.primary_key.as_ref().unwrap().name.as_deref(),
        Some("orders_pkey")
    );
    assert_eq!(orders.foreign_keys[0].on_delete, FkAction::SetNull);
    assert_eq!(
        orders.indexes[0].predicate.as_deref(),
        Some("customer_id IS NOT NULL")
    );
    assert!(crate::sql::same_expression(
        &orders.checks[0].expression,
        "total >= 0"
    ));
    assert_eq!(file.skipped, 3, "SET, the sequence and the function");
}

#[test]
fn a_mysqldump_schema() {
    let text = "
        /*!40101 SET NAMES utf8mb4 */;
        DROP TABLE IF EXISTS `orders`;
        CREATE TABLE `orders` (
          `id` int(11) NOT NULL AUTO_INCREMENT,
          `customer_id` int(11) NOT NULL,
          `note` varchar(80) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT NULL COMMENT 'Free text',
          `at` timestamp NOT NULL DEFAULT current_timestamp() ON UPDATE current_timestamp(),
          PRIMARY KEY (`id`),
          UNIQUE KEY `orders_note` (`note`(20)),
          KEY `orders_customer_fk` (`customer_id`),
          CONSTRAINT `orders_customer_fk` FOREIGN KEY (`customer_id`) REFERENCES `customers` (`id`) ON DELETE CASCADE
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COMMENT='What was bought';
    ";
    let file = parse(text, Dialect::MariaDb);
    let orders = &file.tables[0];
    assert_eq!(orders.columns[0].data_type, "int");
    assert_eq!(orders.columns[0].identity, Some(Identity::ByDefault));
    assert_eq!(orders.columns[2].data_type, "varchar(80)");
    assert_eq!(orders.columns[2].comment.as_deref(), Some("Free text"));
    assert_eq!(
        orders.columns[3].default.as_deref(),
        Some("current_timestamp()")
    );
    assert_eq!(orders.comment.as_deref(), Some("What was bought"));
    assert_eq!(orders.indexes.len(), 2);
    assert_eq!(
        orders.indexes[0].parts,
        vec![IndexPart::Column("note".into())]
    );
    assert_eq!(orders.foreign_keys[0].on_delete, FkAction::Cascade);
}
