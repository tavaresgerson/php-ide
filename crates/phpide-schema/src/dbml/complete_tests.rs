//! Completion in DBML text.

use super::*;

const MODEL: &str = "Project shop {
  database_type: 'PostgreSQL'
}

Enum order_status {
  open
  paid
}

Table customers {
  id integer [pk]
  email varchar(255)
}

Table orders {
  id integer [pk]
  customer_id integer
}
";

fn labels(text: &str) -> Vec<String> {
    let model = super::super::parse(MODEL).unwrap().model;
    let at = text.find('|').expect("a caret");
    let text = text.replace('|', "");
    complete(&text, at, &model)
        .items
        .into_iter()
        .map(|s| s.label)
        .collect()
}

#[test]
fn block_keywords_at_the_top_level() {
    let found = labels("Table a {\n}\n\nTa|");
    assert_eq!(found[..2], ["Table", "TableGroup"]);
    assert!(
        !found.contains(&"Ref".to_string()),
        "filtered by what was typed"
    );
}

#[test]
fn types_and_enums_after_a_column_name() {
    let found = labels("Table a {\n  status |\n}");
    assert_eq!(found[0], "order_status", "the model's enums first");
    assert!(
        found.contains(&"timestamptz".to_string()),
        "the dialect's types"
    );
    let found = labels("Table a {\n  total num|\n}");
    assert_eq!(found, ["numeric(10,2)"]);
}

#[test]
fn settings_and_actions_inside_brackets() {
    let found = labels("Table a {\n  id integer [|]\n}");
    assert!(found.contains(&"not null".to_string()) && found.contains(&"default:".to_string()));
    let found = labels("Table a {\n  b_id integer [ref: > customers.id, delete: |]\n}");
    assert!(found.contains(&"cascade".to_string()) && found.contains(&"set null".to_string()));
    let found = labels("Table a {\n  b_id integer [ref: > cu|]\n}");
    assert_eq!(found, ["customers"]);
}

#[test]
fn columns_after_a_table_and_a_dot() {
    assert_eq!(labels("Ref: orders.|"), ["id", "customer_id"]);
    assert_eq!(labels("Ref: orders.customer_id > customers.em|"), ["email"]);
}

#[test]
fn tables_in_refs_areas_and_columns_in_indexes() {
    assert_eq!(
        labels("Ref: orders.customer_id > |"),
        ["customers", "orders"]
    );
    assert_eq!(labels("TableGroup sales {\n  ord|\n}"), ["orders"]);
    let found = labels("Table orders {\n  id integer\n  indexes {\n    cus|\n  }\n}");
    assert_eq!(found, ["customer_id"]);
}

#[test]
fn nothing_inside_strings_and_comments() {
    assert!(labels("Table a {\n  id integer [note: 'Ta|']\n}").is_empty());
    assert!(labels("// Ta|").is_empty());
    assert!(labels("/* Table a {\n Ta| */").is_empty());
    assert!(!labels("/* a */\nTa|").is_empty(), "a closed comment ends");
}

#[test]
fn the_word_starts_where_it_starts() {
    let model = super::super::parse(MODEL).unwrap().model;
    let text = "Ref: orders.customer_id > custo";
    let found = complete(text, text.len(), &model);
    assert_eq!(found.start, text.len() - "custo".len());
    assert_eq!(found.items[0].insert, "customers");
    let text = "Table a {\n  id integer [defa";
    let found = complete(text, text.len(), &model);
    assert_eq!(
        found.items[0].insert, "default: ",
        "a setting with a value gets its space"
    );
}
