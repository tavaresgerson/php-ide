//! A model and a schema side by side.

use super::*;
use crate::dbml::parse;
use crate::model::Column;

const MODEL: &str = "Project shop {
  database_type: 'PostgreSQL'
}

Table customers {
  id integer [pk]
  email varchar(120) [not null]
  phone varchar(30)
}

Table orders {
  id integer [pk]
  customer_id integer [not null, ref: > customers.id]
}
";

/// The schema as the database has it: `customers` without `phone`, no
/// `orders`, and a `logs` table the model lacks.
fn database(model: &Model) -> Vec<Table> {
    let (planned, _) = plan(model, Dialect::PostgreSql, Placement::Schema("public"));
    let mut customers = planned
        .into_iter()
        .map(|p| p.table)
        .find(|t| t.name == "customers")
        .unwrap();
    customers.columns.retain(|c| c.name != "phone");
    let mut logs = Table::named("logs");
    logs.columns.push(Column::new("line", "text"));
    vec![customers, logs]
}

fn compared() -> (Model, Vec<SyncTable>) {
    let model = parse(MODEL).unwrap().model;
    let (tables, _) = compare_model(&model, Dialect::PostgreSql, "public", &database(&model));
    (model, tables)
}

#[test]
fn each_table_is_on_one_side_or_different() {
    let (_, tables) = compared();
    let status: Vec<(&str, Status)> = tables.iter().map(|t| (t.name(), t.status())).collect();
    assert_eq!(
        status,
        [
            ("customers", Status::Different),
            ("logs", Status::OnlyTarget),
            ("orders", Status::OnlySource)
        ]
    );
    let customers = &tables[0];
    assert!(matches!(customers.to_database[..], [Change::AddColumn(ref c)] if c.name == "phone"));
    assert!(matches!(customers.to_model[..], [Change::DropColumn(ref c)] if c.name == "phone"));
}

#[test]
fn by_default_the_model_goes_to_the_database_and_the_rest_comes_in() {
    let (_, tables) = compared();
    let ways: Vec<Direction> = tables
        .iter()
        .map(|t| default_choice(t, false).direction)
        .collect();
    assert_eq!(
        ways,
        [Direction::Database, Direction::Model, Direction::Database]
    );
    let creating: Vec<Direction> = tables
        .iter()
        .map(|t| default_choice(t, true).direction)
        .collect();
    assert_eq!(
        creating,
        [Direction::Ignore, Direction::Ignore, Direction::Database]
    );
}

#[test]
fn the_database_side_is_one_script() {
    let (_, tables) = compared();
    let choices: Vec<Choice> = tables.iter().map(|t| default_choice(t, false)).collect();
    let text = database_script(Dialect::PostgreSql, "public", &tables, &choices).text();
    assert!(
        text.contains("ALTER TABLE \"public\".\"customers\" ADD COLUMN \"phone\""),
        "{text}"
    );
    assert!(
        text.contains("CREATE TABLE \"public\".\"orders\""),
        "{text}"
    );
    assert!(
        !text.contains("logs"),
        "a table going to the model is not touched: {text}"
    );
}

#[test]
fn the_model_side_changes_the_model() {
    let (mut model, tables) = compared();
    let choices: Vec<Choice> = tables
        .iter()
        .map(|t| Choice {
            direction: Direction::Model,
            include: vec![true; t.to_model.len().max(1)],
        })
        .collect();
    assert_eq!(update_model(&mut model, &tables, &choices), 3);
    assert!(model.table("logs").is_some(), "brought in");
    assert!(model.table("orders").is_none(), "not in the database");
    let customers = model.table("customers").unwrap();
    assert!(customers.table.column("phone").is_none());
}
