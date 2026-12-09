//! The synchronization dialog's state, without an interface (D33).

use std::path::PathBuf;

use phpide_schema::compare::Status;
use phpide_schema::dbml;
use phpide_schema::dbmodel::sync::Direction;
use phpide_schema::{Column, Dialect, Table};

use super::{Act, Phase, SyncDialog, Target};

const MODEL: &str = "Table customers {
  id integer [pk]
  email varchar(120) [not null]
  phone varchar(30)
}

Table invoices {
  id integer [pk]
  total numeric(10,2)
}
";

/// The schema: `customers` without `phone`, no `invoices`, a `logs` table.
fn database() -> Vec<Table> {
    let sql =
        "CREATE TABLE customers (id integer NOT NULL PRIMARY KEY, email varchar(120) NOT NULL);
CREATE TABLE logs (line text);";
    phpide_schema::ddl_file::parse(sql, Dialect::PostgreSql).tables
}

fn dialog(creating: bool, read_only: bool) -> SyncDialog {
    let model = dbml::parse(MODEL).unwrap().model;
    let mut dialog = SyncDialog::new(PathBuf::from("shop.dbml"), creating);
    dialog.target = Some(Target {
        source: "db".into(),
        schema: "public".into(),
        dialect: Dialect::PostgreSql,
        read_only,
    });
    dialog.compared(&model, &database());
    dialog
}

fn at(dialog: &SyncDialog, name: &str) -> usize {
    dialog.tables.iter().position(|t| t.name() == name).unwrap()
}

#[test]
fn the_model_goes_to_the_database_and_what_only_the_database_has_comes_back() {
    let dialog = dialog(false, false);
    assert_eq!(dialog.phase, Phase::Review);
    let way = |name| dialog.choices[at(&dialog, name)].direction;
    assert_eq!(way("customers"), Direction::Database);
    assert_eq!(way("invoices"), Direction::Database);
    assert_eq!(way("logs"), Direction::Model);
    assert_eq!(dialog.going(Direction::Database), 2);
    assert_eq!(dialog.going(Direction::Model), 1);
    let script = dialog.script().text();
    assert!(script.contains("phone"), "{script}");
    assert!(
        script.contains("CREATE TABLE \"public\".\"invoices\""),
        "{script}"
    );
    assert!(!script.contains("logs"), "{script}");
    assert_eq!(
        dialog.summary(),
        "3 tables differ: 2 to change in the database, 1 in the model."
    );
    assert!(dialog.selected.is_some());
}

#[test]
fn creating_leaves_alone_what_the_schema_has() {
    let dialog = dialog(true, false);
    let way = |name| dialog.choices[at(&dialog, name)].direction;
    assert_eq!(way("invoices"), Direction::Database);
    assert_eq!(way("customers"), Direction::Ignore);
    assert_eq!(way("logs"), Direction::Ignore);
    let script = dialog.script().text();
    assert!(
        script.contains("invoices") && !script.contains("phone"),
        "{script}"
    );
}

#[test]
fn each_table_and_each_change_can_be_picked() {
    let mut dialog = dialog(false, false);
    let customers = at(&dialog, "customers");
    assert_eq!(dialog.tables[customers].status(), Status::Different);
    assert_eq!(dialog.act(Act::Toggle(customers, 0)), None);
    assert!(!dialog.script().text().contains("phone"));
    let logs = at(&dialog, "logs");
    dialog.act(Act::Direction(logs, Direction::Database));
    assert!(dialog.script().text().contains("DROP TABLE"));
    dialog.act(Act::Direction(customers, Direction::Model));
    assert_eq!(dialog.choices[customers].include.len(), 1);
    assert_eq!(dialog.act(Act::Apply), Some(Act::Apply));
    dialog.act(Act::Source(2));
    assert_eq!((dialog.source, dialog.schema.clone()), (2, None));
    dialog.act(Act::Schema("sales".into()));
    assert_eq!(dialog.schema.as_deref(), Some("sales"));
}

#[test]
fn a_read_only_source_only_lets_the_model_change() {
    let mut dialog = dialog(false, true);
    assert!(dialog.blocked().is_some());
    for at in 0..dialog.tables.len() {
        dialog.act(Act::Direction(at, Direction::Ignore));
    }
    assert_eq!(
        dialog.blocked(),
        Some("Nothing to apply: every table is left as it is.")
    );
    let logs = at(&dialog, "logs");
    dialog.act(Act::Direction(logs, Direction::Model));
    assert_eq!(dialog.blocked(), None);
    assert!(dialog.script().is_empty());
}

#[test]
fn the_same_model_and_schema_say_so() {
    let model = dbml::parse("Table logs {\n  line text\n}\n").unwrap().model;
    let mut dialog = SyncDialog::new(PathBuf::from("m.dbml"), false);
    dialog.target = Some(Target {
        source: "db".into(),
        schema: "public".into(),
        dialect: Dialect::PostgreSql,
        read_only: false,
    });
    let mut logs = Table::named("logs");
    logs.columns.push(Column::new("line", "text"));
    dialog.compared(&model, &[logs]);
    assert_eq!(dialog.summary(), "The model and the schema are the same.");
    assert_eq!(dialog.selected, None);
}
