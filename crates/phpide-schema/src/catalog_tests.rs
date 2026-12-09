//! The model read from catalog tables, without a server.

use super::*;
use phpide_db::introspect as cat;

fn column(name: &str, type_name: &str) -> cat::Column {
    cat::Column {
        name: name.into(),
        type_name: type_name.into(),
        nullable: true,
        default: None,
        comment: None,
        auto_increment: false,
        generated: None,
    }
}

fn table(columns: Vec<cat::Column>) -> cat::Table {
    cat::Table {
        name: "t".into(),
        kind: cat::TableKind::Table,
        comment: Some(String::new()),
        columns,
        primary_key: None,
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
        checks: Vec::new(),
        triggers: Vec::new(),
    }
}

#[test]
fn mysql_defaults_become_sql_expressions() {
    assert_eq!(mysql_default("anon").as_deref(), Some("'anon'"));
    assert_eq!(mysql_default("it's").as_deref(), Some("'it''s'"));
    assert_eq!(mysql_default("0").as_deref(), Some("0"));
    assert_eq!(mysql_default("-1.5").as_deref(), Some("-1.5"));
    assert_eq!(mysql_default("NULL"), None);
    assert_eq!(
        mysql_default("CURRENT_TIMESTAMP").as_deref(),
        Some("CURRENT_TIMESTAMP")
    );
    assert_eq!(
        mysql_default("current_timestamp()").as_deref(),
        Some("current_timestamp()")
    );
    assert_eq!(mysql_default("uuid()").as_deref(), Some("uuid()"));
    assert_eq!(mysql_default("").as_deref(), Some("''"));
}

#[test]
fn mariadb_display_width_and_json_are_folded() {
    let mut source = table(vec![
        column("id", "int(11)"),
        column("data", "longtext"),
        column("flag", "tinyint(1)"),
    ]);
    source.checks.push(cat::Check {
        name: Some("data".into()),
        expression: "(json_valid(`data`))".into(),
    });
    source.checks.push(cat::Check {
        name: Some("positive".into()),
        expression: "(`id` > 0)".into(),
    });
    let model = table_from_catalog(Dialect::MariaDb, "s", &source);
    assert_eq!(model.columns[0].data_type, "int");
    assert_eq!(model.columns[1].data_type, "json");
    assert_eq!(model.columns[2].data_type, "tinyint(1)");
    assert_eq!(
        model.checks.len(),
        1,
        "the JSON check is the server's, not the user's"
    );
    assert_eq!(model.comment, None, "an empty comment is no comment");
}

#[test]
fn postgres_serial_is_an_identity_without_its_sequence() {
    let mut id = column("id", "integer");
    id.auto_increment = true;
    id.nullable = false;
    id.default = Some("nextval('t_id_seq'::regclass)".into());
    let mut code = column("code", "integer");
    code.auto_increment = true;
    code.generated = Some("ALWAYS AS IDENTITY".into());
    let model = table_from_catalog(Dialect::PostgreSql, "s", &table(vec![id, code]));
    assert_eq!(model.columns[0].identity, Some(Identity::ByDefault));
    assert_eq!(model.columns[0].default, None);
    assert_eq!(model.columns[1].identity, Some(Identity::Always));
    assert_eq!(model.columns[1].generated, None);
}

#[test]
fn sqlite_indexes_keep_expressions_and_conditions() {
    let mut source = table(vec![column("email", "TEXT"), column("active", "INTEGER")]);
    source.indexes.push(cat::Index {
        name: "t_email".into(),
        columns: vec!["(expression)".into()],
        unique: true,
        primary: false,
        constraint: false,
        definition: Some(
            "CREATE UNIQUE INDEX t_email ON t (lower(email), \"active\") WHERE active = 1".into(),
        ),
    });
    source.indexes.push(cat::Index {
        name: "sqlite_autoindex_t_1".into(),
        columns: vec!["email".into()],
        unique: true,
        primary: false,
        constraint: true,
        definition: None,
    });
    let model = table_from_catalog(Dialect::Sqlite, "main", &source);
    let index = &model.indexes[0];
    assert_eq!(
        index.parts,
        vec![
            IndexPart::Expression("lower(email)".into()),
            IndexPart::Column("active".into())
        ]
    );
    assert_eq!(index.predicate.as_deref(), Some("active = 1"));
    assert_eq!(
        model.indexes[1].name, None,
        "autoindexes are unnamed constraints"
    );
    assert!(model.indexes[1].constraint);
}

#[test]
fn foreign_keys_in_the_same_schema_are_unqualified() {
    let mut source = table(vec![column("customer_id", "int")]);
    source.foreign_keys.push(cat::ForeignKey {
        name: Some("fk".into()),
        columns: vec!["customer_id".into()],
        referenced_schema: Some("shop".into()),
        referenced_table: "customers".into(),
        referenced_columns: vec!["id".into()],
        on_update: None,
        on_delete: Some("CASCADE".into()),
        definition: None,
    });
    let model = table_from_catalog(Dialect::MySql, "shop", &source);
    assert_eq!(model.foreign_keys[0].referenced_schema, None);
    assert_eq!(model.foreign_keys[0].on_delete, FkAction::Cascade);
    assert_eq!(model.foreign_keys[0].on_update, FkAction::NoAction);
}

#[test]
fn split_keeps_commas_inside_parentheses() {
    assert_eq!(
        split_top_level("a, coalesce(b, 'x,y'), c"),
        vec!["a", "coalesce(b, 'x,y')", "c"]
    );
}
