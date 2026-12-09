//! Comparison and migration, without a server.

use super::*;
use crate::model::{Column, ForeignKey, Index, PrimaryKey};

fn table(name: &str, columns: &[(&str, &str)]) -> Table {
    let mut table = Table::named(name);
    table.columns = columns.iter().map(|(n, t)| Column::new(*n, *t)).collect();
    table.columns[0].nullable = false;
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec![columns[0].0.into()],
    });
    table
}

fn with_fk(mut child: Table, column: &str, parent: &str) -> Table {
    child.foreign_keys.push(ForeignKey {
        name: Some(format!("{}_{parent}_fk", child.name)),
        columns: vec![column.into()],
        referenced_table: parent.into(),
        referenced_columns: vec!["id".into()],
        ..ForeignKey::default()
    });
    child
}

fn sides() -> (Vec<Table>, Vec<Table>) {
    let source = vec![
        table(
            "customers",
            &[("id", "integer"), ("full_name", "text"), ("email", "text")],
        ),
        with_fk(
            table("orders", &[("id", "integer"), ("customer_id", "integer")]),
            "customer_id",
            "customers",
        ),
        with_fk(
            table("items", &[("id", "integer"), ("order_id", "integer")]),
            "order_id",
            "orders",
        ),
    ];
    let target = vec![
        table("customers", &[("id", "integer"), ("name", "text")]),
        table("legacy", &[("id", "integer")]),
        table("same", &[("id", "integer")]),
    ];
    (source, target)
}

#[test]
fn tables_are_sorted_into_their_kinds() {
    let (mut source, target) = sides();
    source.push(table("same", &[("id", "integer")]));
    let result = compare(&source, &target);
    let status = |name: &str| result.iter().find(|t| t.name == name).unwrap().status;
    assert_eq!(status("customers"), Status::Different);
    assert_eq!(status("orders"), Status::OnlySource);
    assert_eq!(status("legacy"), Status::OnlyTarget);
    assert_eq!(status("same"), Status::Same);
}

#[test]
fn a_column_with_another_name_is_offered_as_a_rename() {
    let (source, target) = sides();
    let result = compare(&source, &target);
    let customers = result.iter().find(|t| t.name == "customers").unwrap();
    assert_eq!(
        customers.suggested_renames,
        vec![("name".to_string(), "full_name".to_string())]
    );
    let with = customers.changes(&customers.suggested_renames);
    assert!(
        matches!(&with[0], Change::RenameColumn { from, to } if from == "name" && to == "full_name")
    );
    assert!(matches!(&with[1], Change::AddColumn(c) if c.name == "email"));
    let without = customers.changes(&[]);
    assert!(without
        .iter()
        .any(|c| matches!(c, Change::DropColumn(c) if c.name == "name")));
}

#[test]
fn the_script_has_only_what_was_picked_in_a_safe_order() {
    let (source, target) = sides();
    let result = compare(&source, &target);
    let customers = result.iter().find(|t| t.name == "customers").unwrap();
    let renames = customers.suggested_renames.clone();
    let picked = vec![
        // The rename, not the new email column.
        Picked {
            name: "customers".into(),
            renames,
            include: vec![true, false],
        },
        Picked {
            name: "items".into(),
            renames: vec![],
            include: vec![true],
        },
        Picked {
            name: "orders".into(),
            renames: vec![],
            include: vec![true],
        },
        Picked {
            name: "legacy".into(),
            renames: vec![],
            include: vec![true],
        },
    ];
    let script = migration(Dialect::PostgreSql, Some("s"), &result, &picked);
    let text = script.text();
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing in\n{text}"))
    };
    assert!(
        at("CREATE TABLE \"s\".\"orders\"") < at("CREATE TABLE \"s\".\"items\""),
        "referenced first"
    );
    assert!(at("RENAME COLUMN \"name\" TO \"full_name\"") > 0);
    assert!(
        !text.contains("\"email\""),
        "the unpicked column stays out:\n{text}"
    );
    assert!(
        at("DROP TABLE \"s\".\"legacy\"") > at("RENAME COLUMN"),
        "drops last"
    );
    assert!(
        at("RENAME COLUMN") < at("CREATE TABLE \"s\".\"orders\""),
        "existing tables change before new ones point at them"
    );
    assert!(script.transactional);
}

#[test]
fn applying_part_of_a_diff_gives_a_table_in_between() {
    let old = table("t", &[("id", "integer"), ("a", "text")]);
    let mut new = old.clone();
    new.columns.push(Column::new("b", "text"));
    new.indexes.push(Index::on("t_a", &["a"]));
    let changes = diff_tables(&old, &new, &[]);
    let partial = apply_changes(&old, &changes[..1]);
    assert_eq!(partial.indexes.len() + partial.columns.len(), 3);
    assert_eq!(apply_changes(&old, &changes), new);
}

#[test]
fn sqlite_rebuilds_share_their_pragmas() {
    let target = vec![
        table("a", &[("id", "INTEGER"), ("x", "TEXT")]),
        table("b", &[("id", "INTEGER"), ("y", "TEXT")]),
    ];
    let mut source = target.clone();
    source[0].columns[1].data_type = "INTEGER".into();
    source[1].columns[1].data_type = "INTEGER".into();
    let result = compare(&source, &target);
    let picked: Vec<Picked> = result
        .iter()
        .map(|t| Picked {
            name: t.name.clone(),
            renames: vec![],
            include: vec![true; 4],
        })
        .collect();
    let script = migration(Dialect::Sqlite, None, &result, &picked);
    assert_eq!(
        script.before,
        [
            "PRAGMA foreign_keys = OFF",
            "PRAGMA legacy_alter_table = ON"
        ]
    );
    assert_eq!(
        script
            .body
            .iter()
            .filter(|s| s.starts_with("CREATE TABLE"))
            .count(),
        2
    );
}
