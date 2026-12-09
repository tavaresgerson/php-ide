//! `update` of a schema comparison, without an interface (D33).

use phpide_schema::compare::Status;
use phpide_schema::{Column, Dialect, PrimaryKey, Table};

use super::state::{CompareTab, Phase, Side, SideSpec};
use super::update::{script_from_text, Action, Effect, Event};
use crate::modeler::mvu::{Component, Msg};
use crate::modeler::script_runner::ScriptFailure;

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

fn tab(dialect: Dialect) -> CompareTab {
    let db = |schema: &str| {
        Side::new(
            SideSpec::Database {
                source: "db".into(),
                schema: schema.into(),
            },
            schema.into(),
        )
    };
    let mut tab = CompareTab::new(db("dev"), db("prod"), dialect);
    let source = vec![
        table(
            "customers",
            &[("id", "integer"), ("full_name", "text"), ("email", "text")],
        ),
        table("orders", &[("id", "integer")]),
    ];
    let target = vec![
        table("customers", &[("id", "integer"), ("name", "text")]),
        table("legacy", &[("id", "integer")]),
    ];
    assert!(tab
        .update(Msg::Event(Event::SourceTables(Ok(source), Some(1))))
        .is_empty());
    assert!(tab.tables.is_empty(), "one side is not enough");
    tab.update(Msg::Event(Event::TargetTables(Ok(target), Some(1))));
    tab
}

fn act(tab: &mut CompareTab, action: Action) -> Vec<Effect> {
    tab.update(Msg::Action(action))
}

#[test]
fn both_sides_read_compare_by_themselves() {
    let tab = tab(Dialect::PostgreSql);
    assert_eq!(tab.counts(), (1, 1, 1));
    assert_eq!(
        tab.selected.as_deref(),
        Some("customers"),
        "the first difference is shown"
    );
    assert!(tab.ddl.iter().any(|row| row.changed));
    let legacy = tab.table("legacy").unwrap().1;
    assert_eq!(
        legacy.include,
        vec![false],
        "dropping a table is the user's call"
    );
    assert!(
        tab.text.contains("CREATE TABLE \"prod\".\"orders\""),
        "{}",
        tab.text
    );
    assert!(
        tab.text.contains("RENAME COLUMN \"name\" TO \"full_name\""),
        "{}",
        tab.text
    );
    assert!(!tab.text.contains("DROP TABLE"));
}

#[test]
fn refusing_a_rename_drops_and_adds() {
    let mut tab = tab(Dialect::PostgreSql);
    act(&mut tab, Action::ToggleRename("customers".into(), 0));
    assert!(tab.text.contains("DROP COLUMN \"name\""), "{}", tab.text);
    assert!(
        tab.text.contains("ADD COLUMN \"full_name\""),
        "{}",
        tab.text
    );
    act(&mut tab, Action::ToggleRename("customers".into(), 0));
    assert!(tab.text.contains("RENAME COLUMN"));
}

#[test]
fn picks_shape_the_script() {
    let mut tab = tab(Dialect::PostgreSql);
    act(&mut tab, Action::ToggleChange("customers".into(), 1));
    assert!(!tab.text.contains("\"email\""), "{}", tab.text);
    act(&mut tab, Action::ToggleTable("orders".into()));
    assert!(!tab.text.contains("\"orders\""));
    act(&mut tab, Action::ToggleTable("legacy".into()));
    assert!(tab.text.contains("DROP TABLE \"prod\".\"legacy\""));
    assert_eq!(tab.table("customers").unwrap().0.status, Status::Different);
}

#[test]
fn an_edited_script_survives_picks_until_reset() {
    let mut tab = tab(Dialect::PostgreSql);
    act(&mut tab, Action::EditScript("SELECT 1;".into()));
    assert!(tab.edited);
    act(&mut tab, Action::ToggleChange("customers".into(), 1));
    assert_eq!(tab.text, "SELECT 1;");
    act(&mut tab, Action::ResetScript);
    assert!(!tab.edited && tab.text.contains("RENAME COLUMN"));
}

#[test]
fn running_follows_d23() {
    let mut tab = tab(Dialect::MySql);
    assert!(act(&mut tab, Action::Execute).is_empty());
    assert_eq!(tab.phase, Phase::Confirming);
    let effects = act(&mut tab, Action::ConfirmExecute);
    assert!(
        matches!(&effects[..], [Effect::Run { source, schema, .. }] if source == "db" && schema == "prod")
    );
    let failure = ScriptFailure {
        statement: 1,
        sql: String::new(),
        message: "nope".into(),
    };
    let after = tab.update(Msg::Event(Event::Executed(Err(failure))));
    assert_eq!(
        after,
        vec![Effect::RefreshTarget],
        "MySQL keeps what ran: read the target again"
    );
    let mut pg = super::tests::tab(Dialect::PostgreSql);
    act(&mut pg, Action::Execute);
    assert_eq!(
        pg.update(Msg::Event(Event::Executed(Ok(())))),
        vec![Effect::RefreshTarget]
    );
    assert_eq!(pg.phase, Phase::Done);
}

#[test]
fn an_edited_sqlite_script_keeps_its_pragmas_outside() {
    let text = "-- note\nPRAGMA foreign_keys = OFF;\nCREATE TABLE a (id INTEGER);\nDROP TABLE b;\nPRAGMA legacy_alter_table = OFF;\n";
    let script = script_from_text(text, Dialect::Sqlite);
    assert_eq!(script.before.len(), 1);
    assert_eq!(script.body.len(), 2);
    assert_eq!(script.after.len(), 1);
    assert!(script.foreign_keys_off && script.transactional);
}
