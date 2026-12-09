//! `update` of the table dialog, without an interface (D33).

use phpide_schema::{Column, Dialect, FkAction, IndexPart, PrimaryKey, Table};

use super::state::{Phase, TableDialog};
use super::update::{
    self, Action, CheckEdit, ColumnEdit, Effect, Event, ForeignKeyEdit, IndexEdit,
};
use crate::modeler::mvu::{Component, Msg};
use crate::modeler::script_runner::ScriptFailure;

fn act(dialog: &mut TableDialog, action: Action) -> Vec<Effect> {
    dialog.update(Msg::Action(action))
}

fn customers() -> Table {
    let mut table = Table::named("customers");
    table.columns = vec![
        Column::new("id", "integer").not_null(),
        Column::new("email", "text"),
    ];
    table.primary_key = Some(PrimaryKey {
        name: Some("customers_pkey".into()),
        columns: vec!["id".into()],
    });
    table
}

#[test]
fn a_new_table_starts_with_a_key_and_a_preview() {
    let dialog = TableDialog::new_table("db", "public", Dialect::PostgreSql, vec![]);
    let text = dialog.preview.text();
    assert!(
        text.contains("CREATE TABLE \"public\".\"new_table\""),
        "{text}"
    );
    assert!(text.contains("PRIMARY KEY (\"id\")"), "{text}");
    assert!(dialog.can_execute());
}

#[test]
fn every_edit_updates_the_preview() {
    let mut dialog =
        TableDialog::new_table("db", "main", Dialect::Sqlite, vec!["customers".into()]);
    act(&mut dialog, Action::SetName("orders".into()));
    act(&mut dialog, Action::AddColumn);
    act(
        &mut dialog,
        Action::Column(1, ColumnEdit::Name("customer_id".into())),
    );
    act(
        &mut dialog,
        Action::Column(1, ColumnEdit::Type("INTEGER".into())),
    );
    act(&mut dialog, Action::Column(1, ColumnEdit::NotNull(true)));
    act(&mut dialog, Action::AddForeignKey);
    act(
        &mut dialog,
        Action::ForeignKey(0, ForeignKeyEdit::Columns("customer_id".into())),
    );
    act(
        &mut dialog,
        Action::ForeignKey(0, ForeignKeyEdit::Table("customers".into())),
    );
    act(
        &mut dialog,
        Action::ForeignKey(0, ForeignKeyEdit::ReferencedColumns("id".into())),
    );
    act(
        &mut dialog,
        Action::ForeignKey(0, ForeignKeyEdit::OnDelete(FkAction::Cascade)),
    );
    act(&mut dialog, Action::AddIndex);
    act(
        &mut dialog,
        Action::Index(0, IndexEdit::Parts("customer_id".into())),
    );
    act(&mut dialog, Action::AddCheck);
    act(
        &mut dialog,
        Action::Check(0, CheckEdit::Expression("customer_id > 0".into())),
    );
    let text = dialog.preview.text();
    assert!(text.contains("\"customer_id\" INTEGER NOT NULL"), "{text}");
    assert!(
        text.contains(
            "FOREIGN KEY (\"customer_id\") REFERENCES \"customers\" (\"id\") ON DELETE CASCADE"
        ),
        "{text}"
    );
    assert!(text.contains("CHECK (customer_id > 0)"), "{text}");
    assert!(
        text.contains("CREATE INDEX \"main\".\"orders_idx1\" ON \"orders\" (\"customer_id\")"),
        "{text}"
    );
    assert!(dialog.problems.is_empty(), "{:?}", dialog.problems);
}

#[test]
fn problems_keep_execute_off() {
    let mut dialog = TableDialog::new_table("db", "main", Dialect::Sqlite, vec![]);
    act(&mut dialog, Action::SetName(" ".into()));
    act(&mut dialog, Action::AddForeignKey);
    assert!(!dialog.can_execute());
    assert!(
        dialog.problems.iter().any(|p| p.contains("name")),
        "{:?}",
        dialog.problems
    );
    assert!(act(&mut dialog, Action::Execute).is_empty());
}

#[test]
fn a_rename_is_a_rename_and_moves_the_key() {
    let mut dialog = TableDialog::modify("db", "public", Dialect::PostgreSql, customers(), vec![]);
    assert!(dialog.preview.is_empty(), "nothing changed yet");
    act(
        &mut dialog,
        Action::Column(0, ColumnEdit::Name("customer_id".into())),
    );
    assert_eq!(
        dialog.renames(),
        vec![("id".to_string(), "customer_id".to_string())]
    );
    assert_eq!(
        dialog.table.primary_key.as_ref().unwrap().columns,
        ["customer_id"]
    );
    assert_eq!(
        dialog.preview.body,
        ["ALTER TABLE \"public\".\"customers\" RENAME COLUMN \"id\" TO \"customer_id\""]
    );
}

#[test]
fn removing_a_key_column_takes_it_out_of_the_key() {
    let mut dialog = TableDialog::modify("db", "public", Dialect::PostgreSql, customers(), vec![]);
    act(&mut dialog, Action::RemoveColumn(0));
    assert!(dialog.table.primary_key.is_none());
    assert_eq!(dialog.origins, [Some("email".to_string())]);
    let text = dialog.preview.text();
    assert!(
        text.contains("DROP CONSTRAINT \"customers_pkey\""),
        "{text}"
    );
    assert!(text.contains("DROP COLUMN \"id\""), "{text}");
}

#[test]
fn postgres_executes_in_one_go_and_closes_on_success() {
    let mut dialog = TableDialog::new_table("db", "public", Dialect::PostgreSql, vec![]);
    let effects = act(&mut dialog, Action::Execute);
    assert!(matches!(&effects[..], [Effect::Run { source, .. }] if source == "db"));
    assert_eq!(dialog.phase, Phase::Running);
    assert!(
        act(&mut dialog, Action::AddColumn).is_empty(),
        "no edits while running"
    );
    assert_eq!(dialog.table.columns.len(), 1);
    let done = dialog.update(Msg::Event(Event::Executed(Ok(()))));
    assert!(matches!(&done[..], [Effect::Refresh { .. }, Effect::Close]));
}

#[test]
fn mysql_asks_before_running() {
    let mut dialog = TableDialog::new_table("db", "shop", Dialect::MySql, vec![]);
    assert!(act(&mut dialog, Action::Execute).is_empty());
    assert_eq!(dialog.phase, Phase::Confirming);
    act(&mut dialog, Action::Cancel);
    assert_eq!(
        dialog.phase,
        Phase::Editing,
        "Cancel leaves the question, not the dialog"
    );
    act(&mut dialog, Action::Execute);
    let effects = act(&mut dialog, Action::ConfirmExecute);
    assert!(matches!(&effects[..], [Effect::Run { .. }]));
    // A failure without a transaction: what ran stays, so the explorer
    // reads the schema again.
    let failure = ScriptFailure {
        statement: 0,
        sql: "CREATE TABLE …".into(),
        message: "denied".into(),
    };
    let after = dialog.update(Msg::Event(Event::Executed(Err(failure))));
    assert!(matches!(&after[..], [Effect::Refresh { .. }]));
    assert_eq!(
        dialog.phase,
        Phase::Failed {
            statement: Some(0),
            message: "denied".into()
        }
    );
}

#[test]
fn read_only_sources_refuse() {
    let mut dialog = TableDialog::new_table("db", "public", Dialect::PostgreSql, vec![]);
    dialog.read_only = true;
    assert!(act(&mut dialog, Action::Execute).is_empty());
    assert!(matches!(dialog.phase, Phase::Failed { .. }));
    let console = act(&mut dialog, Action::OpenInConsole);
    assert!(
        matches!(&console[..], [Effect::OpenConsole { text, .. }] if text.contains("CREATE TABLE"))
    );
}

#[test]
fn index_fields_take_columns_and_expressions() {
    assert_eq!(
        update::split_parts("email, lower(name), coalesce(a, b)"),
        vec![
            IndexPart::Column("email".into()),
            IndexPart::Expression("lower(name)".into()),
            IndexPart::Expression("coalesce(a, b)".into()),
        ]
    );
}

#[test]
fn a_rename_follows_into_checks_and_conditions() {
    assert_eq!(
        update::replace_word(
            "total >= 0 AND \"total\" < subtotal AND x = 'total'",
            "total",
            "amount"
        ),
        "amount >= 0 AND \"amount\" < subtotal AND x = 'total'"
    );
}
