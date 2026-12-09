//! The diff between two versions of a table.

use super::*;
use crate::model::{Check, Column, FkAction, ForeignKey, Index, PrimaryKey, Table};

fn orders() -> Table {
    let mut table = Table::named("orders");
    table.columns = vec![
        Column::new("id", "integer").not_null(),
        Column::new("customer_id", "integer").not_null(),
        Column::new("total", "numeric(10,2)").default_value("0"),
    ];
    table.primary_key = Some(PrimaryKey {
        name: Some("orders_pkey".into()),
        columns: vec!["id".into()],
    });
    table.foreign_keys.push(ForeignKey {
        name: Some("orders_customer".into()),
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
        expression: "(total >= 0)".into(),
    });
    table
}

#[test]
fn the_same_table_has_no_changes() {
    assert!(diff_tables(&orders(), &orders(), &[]).is_empty());
}

#[test]
fn differences_of_form_are_not_changes() {
    let mut new = orders();
    new.columns[0].data_type = "INT".into();
    new.columns[2].data_type = "DECIMAL(10, 2)".into();
    new.columns[2].default = Some("(0)".into());
    new.checks[0].expression = "\"total\" >= 0".into();
    assert!(
        diff_tables(&orders(), &new, &[]).is_empty(),
        "{:?}",
        diff_tables(&orders(), &new, &[])
    );
}

#[test]
fn a_renamed_column_keeps_its_keys_and_indexes() {
    let mut new = orders();
    new.columns[1].name = "buyer_id".into();
    new.foreign_keys[0].columns = vec!["buyer_id".into()];
    new.indexes[0].parts = vec![crate::model::IndexPart::Column("buyer_id".into())];
    let changes = diff_tables(
        &orders(),
        &new,
        &[("customer_id".into(), "buyer_id".into())],
    );
    assert_eq!(
        changes,
        vec![Change::RenameColumn {
            from: "customer_id".into(),
            to: "buyer_id".into()
        }]
    );
}

#[test]
fn changes_come_in_running_order() {
    let mut new = orders();
    new.name = "purchases".into();
    new.columns.push(Column::new("note", "text"));
    new.columns[2].nullable = false;
    new.foreign_keys[0].on_delete = FkAction::Restrict;
    new.indexes.clear();
    new.comment = Some("Purchases".into());
    let kinds: Vec<&str> = diff_tables(&orders(), &new, &[])
        .iter()
        .map(|change| match change {
            Change::RenameTable { .. } => "rename table",
            Change::DropForeignKey(_) => "drop fk",
            Change::DropIndex(_) => "drop index",
            Change::AddColumn(_) => "add column",
            Change::AlterColumn(change) if change.nullable_changed() => "not null",
            Change::AddForeignKey(_) => "add fk",
            Change::SetTableComment(_) => "comment",
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "rename table",
            "drop fk",
            "drop index",
            "not null",
            "add column",
            "add fk",
            "comment"
        ]
    );
}

#[test]
fn a_new_primary_key_drops_the_old_one_first() {
    let mut new = orders();
    new.primary_key = Some(PrimaryKey {
        name: Some("orders_pkey".into()),
        columns: vec!["id".into(), "customer_id".into()],
    });
    let changes = diff_tables(&orders(), &new, &[]);
    assert!(matches!(changes[0], Change::DropPrimaryKey(_)));
    assert!(matches!(changes[1], Change::AddPrimaryKey(_)));
}

#[test]
fn unnamed_items_match_by_content() {
    let mut old = orders();
    old.checks[0].name = None;
    let mut new = orders();
    new.checks[0].name = Some("named_now".into());
    assert!(diff_tables(&old, &new, &[]).is_empty());
}
