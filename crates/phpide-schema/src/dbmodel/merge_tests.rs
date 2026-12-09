//! Bringing tables into a model.

use super::*;
use crate::dbml::parse;

const MODEL: &str = "Table customers {
  id integer [pk]
  email varchar(255)
}

Table orders {
  id integer [pk]
  customer_id integer [ref: > customers.id]
}
";

const INCOMING: &str = "Enum status {
  open
  closed
}

Table customers {
  id integer [pk]
  name varchar(80)
}

Table tickets {
  id integer [pk]
  customer_id integer [ref: > customers.id]
  state status
}

TableGroup support {
  customers
  tickets
}
";

fn both() -> (Model, Model) {
    (parse(MODEL).unwrap().model, parse(INCOMING).unwrap().model)
}

#[test]
fn a_taken_name_is_renamed_and_its_references_follow() {
    let (mut model, incoming) = both();
    assert_eq!(conflicts(&model, &incoming), ["customers"]);
    let merged = merge(&mut model, incoming, Conflict::Rename);
    assert_eq!(merged.added, ["customers_2", "tickets"]);
    assert_eq!(
        merged.renamed,
        [("customers".to_string(), "customers_2".to_string())]
    );
    let tickets = model.table("tickets").unwrap();
    assert_eq!(
        tickets.table.foreign_keys[0].referenced_table,
        "customers_2"
    );
    assert_eq!(
        model.table("customers").unwrap().table.columns[1].name,
        "email",
        "untouched"
    );
    let area = model.groups.iter().find(|g| g.name == "support").unwrap();
    assert_eq!(
        area.tables,
        ["customers_2", "tickets"],
        "the area follows the rename"
    );
    assert_eq!(merged.enums, 1);
}

#[test]
fn replace_keeps_the_place_of_the_model_s_table() {
    let (mut model, incoming) = both();
    let id = model.table("customers").unwrap().id;
    let merged = merge(&mut model, incoming, Conflict::Replace);
    assert_eq!(merged.replaced, ["customers"]);
    let customers = model.table("customers").unwrap();
    assert_eq!(customers.id, id);
    assert_eq!(customers.table.columns[1].name, "name");
    assert!(model.table("orders").is_some(), "the others stay");
}

#[test]
fn keep_leaves_the_model_s_table_and_says_so() {
    let (mut model, incoming) = both();
    let merged = merge(&mut model, incoming, Conflict::Keep);
    assert_eq!(merged.kept, ["customers"]);
    assert_eq!(
        model.table("customers").unwrap().table.columns[1].name,
        "email"
    );
    assert_eq!(
        model.table("tickets").unwrap().table.foreign_keys[0].referenced_table,
        "customers",
        "the imported key points at the model's table"
    );
    assert!(
        merged.summary().contains("1 kept as they were"),
        "{}",
        merged.summary()
    );
}
