//! `update` of a model tab, without egui (D33).

use std::path::PathBuf;

use phpide_schema::dbml::{self, Document};
use phpide_schema::dbmodel::layout::ModelLayout;
use phpide_schema::dbmodel::Model;
use phpide_schema::diagram::Point;
use phpide_schema::Dialect;

use super::inspect::Field;
use super::state::{Cardinality, Item, ModelTab, Tool};
use super::update::{Action, Canvas, Effect, Event};
use crate::modeler::mvu::{Component, Msg};

fn empty() -> ModelTab {
    let doc = Document::new(Model::named("shop", Dialect::PostgreSql));
    ModelTab::new(PathBuf::from("/tmp/shop.dbml"), doc, ModelLayout::default())
}

fn example() -> ModelTab {
    let doc = dbml::parse(super::new_model::EXAMPLE).unwrap();
    let mut layout = ModelLayout::default();
    layout.reconcile(&doc.model);
    ModelTab::new(PathBuf::from("/tmp/example.dbml"), doc, layout)
}

fn act(tab: &mut ModelTab, action: Action) -> Vec<Effect> {
    tab.update(Msg::Action(action))
}

fn id_of(tab: &ModelTab, name: &str) -> u32 {
    tab.model().table(name).unwrap().id
}

const CANVAS: Canvas = Canvas {
    width: 1200.0,
    height: 800.0,
};

#[test]
fn a_placed_table_is_named_and_undone_in_one_step() {
    let mut tab = empty();
    act(&mut tab, Action::SetTool(Tool::Table));
    act(&mut tab, Action::PlaceTable(Point::new(100.0, 80.0)));
    assert_eq!(tab.model().tables.len(), 1);
    assert_eq!(tab.tool, Tool::Select);
    assert!(tab.rename.is_some(), "the name is being edited");
    act(&mut tab, Action::RenameText("customers".into()));
    act(&mut tab, Action::CommitRename);
    assert!(tab.model().table("customers").is_some());
    // On the grid of 12.
    assert_eq!(tab.layout.positions["customers"], Point::new(96.0, 84.0));
    assert!(tab.dirty);
    act(&mut tab, Action::Undo);
    assert!(tab.model().table("table").is_some());
    act(&mut tab, Action::Undo);
    assert!(tab.model().tables.is_empty());
    act(&mut tab, Action::Redo);
    act(&mut tab, Action::Redo);
    assert!(tab.model().table("customers").is_some());
}

#[test]
fn dragging_to_a_header_creates_the_referencing_column() {
    let mut tab = example();
    let (orders, categories) = (id_of(&tab, "orders"), id_of(&tab, "categories"));
    act(
        &mut tab,
        Action::LinkStart {
            table: orders,
            column: None,
            at: Point::default(),
        },
    );
    act(
        &mut tab,
        Action::LinkEnd {
            target: Some((categories, None)),
        },
    );
    let table = tab.model().table("orders").unwrap();
    let column = table.table.column("category_id").expect("a new column");
    assert_eq!(column.data_type, "integer");
    assert!(column.identity.is_none());
    assert!(table
        .table
        .foreign_keys
        .iter()
        .any(|k| k.referenced_table == "categories"));
    assert!(matches!(tab.single(), Some(Item::Relation(_))));
    act(&mut tab, Action::Undo);
    assert!(tab
        .model()
        .table("orders")
        .unwrap()
        .table
        .column("category_id")
        .is_none());
}

#[test]
fn dragging_from_a_key_to_a_column_points_the_column_at_the_key() {
    let mut tab = example();
    let (customers, products) = (id_of(&tab, "customers"), id_of(&tab, "products"));
    act(
        &mut tab,
        Action::LinkStart {
            table: customers,
            column: Some("id".into()),
            at: Point::default(),
        },
    );
    act(
        &mut tab,
        Action::LinkEnd {
            target: Some((products, Some("price".into()))),
        },
    );
    let found = tab.model().table("products").unwrap();
    assert!(found
        .table
        .foreign_keys
        .iter()
        .any(|k| k.referenced_table == "customers" && k.columns == ["price"]));
    assert!(tab
        .notice
        .as_ref()
        .is_some_and(|n| n.text.contains("different types")));
    // A column that already refers to a table is left alone.
    act(
        &mut tab,
        Action::LinkStart {
            table: customers,
            column: Some("id".into()),
            at: Point::default(),
        },
    );
    act(
        &mut tab,
        Action::LinkEnd {
            target: Some((products, Some("category_id".into()))),
        },
    );
    assert!(tab
        .notice
        .as_ref()
        .is_some_and(|n| n.text.contains("already refers")));
}

#[test]
fn many_to_many_creates_the_junction_table() {
    let mut tab = example();
    let (customers, products) = (id_of(&tab, "customers"), id_of(&tab, "products"));
    act(&mut tab, Action::SetCardinality(Cardinality::ManyToMany));
    act(
        &mut tab,
        Action::LinkStart {
            table: customers,
            column: None,
            at: Point::default(),
        },
    );
    act(
        &mut tab,
        Action::LinkEnd {
            target: Some((products, None)),
        },
    );
    let junction = tab
        .model()
        .table("customers_products")
        .expect("the junction table");
    assert_eq!(
        junction.table.primary_key.as_ref().unwrap().columns,
        ["customer_id", "product_id"]
    );
    assert_eq!(junction.table.foreign_keys.len(), 2);
}

#[test]
fn one_to_one_makes_the_key_unique() {
    let mut tab = example();
    let (orders, customers) = (id_of(&tab, "orders"), id_of(&tab, "customers"));
    act(&mut tab, Action::SetCardinality(Cardinality::OneToOne));
    act(
        &mut tab,
        Action::LinkStart {
            table: customers,
            column: None,
            at: Point::default(),
        },
    );
    act(
        &mut tab,
        Action::LinkEnd {
            target: Some((orders, None)),
        },
    );
    let line = tab
        .relations
        .iter()
        .find(|l| l.relation.child == "customers")
        .unwrap();
    assert!(line.relation.one_to_one);
}

#[test]
fn deleting_a_table_takes_its_relationships_and_area_place() {
    let mut tab = example();
    let orders = id_of(&tab, "orders");
    act(
        &mut tab,
        Action::Select {
            item: Some(Item::Table(orders)),
            additive: false,
        },
    );
    act(&mut tab, Action::Delete);
    assert!(tab.model().table("orders").is_none());
    assert!(tab
        .relations
        .iter()
        .all(|l| l.relation.child != "orders" && l.relation.parent != "orders"));
    assert_eq!(tab.model().groups[0].tables, ["order_items"]);
    assert!(tab.selection.is_empty());
}

#[test]
fn renaming_a_column_follows_it_everywhere() {
    let mut tab = example();
    let customers = id_of(&tab, "customers");
    act(
        &mut tab,
        Action::Edit(Field::ColumnName {
            id: customers,
            at: 0,
            name: "customer_id".into(),
        }),
    );
    let customers = tab.model().table("customers").unwrap();
    assert_eq!(
        customers.table.primary_key.as_ref().unwrap().columns,
        ["customer_id"]
    );
    let orders = tab.model().table("orders").unwrap();
    assert_eq!(
        orders.table.foreign_keys[0].referenced_columns,
        ["customer_id"]
    );
}

#[test]
fn a_column_renamed_in_its_row_is_one_step_and_follows_its_key() {
    let mut tab = example();
    let customers = id_of(&tab, "customers");
    act(
        &mut tab,
        Action::StartColumnRename {
            id: customers,
            column: "id".into(),
        },
    );
    assert_eq!(tab.rename.as_ref().unwrap().text, "id");
    for text in ["c", "cu", "customer_id"] {
        act(&mut tab, Action::RenameText(text.into()));
    }
    act(&mut tab, Action::CommitRename);
    assert!(tab.rename.is_none());
    let orders = tab.model().table("orders").unwrap();
    assert_eq!(
        orders.table.foreign_keys[0].referenced_columns,
        ["customer_id"]
    );
    act(&mut tab, Action::Undo);
    let customers = tab.model().table("customers").unwrap();
    assert!(customers.table.column("id").is_some(), "one undo step");
}

#[test]
fn a_drag_ends_on_the_grid_and_the_arrows_do_not() {
    let mut tab = example();
    let customers = id_of(&tab, "customers");
    act(
        &mut tab,
        Action::Select {
            item: Some(Item::Table(customers)),
            additive: false,
        },
    );
    let start = tab.layout.positions["customers"];
    act(&mut tab, Action::MoveStart);
    act(&mut tab, Action::Move { dx: 7.0, dy: 17.0 });
    act(&mut tab, Action::Snap);
    act(&mut tab, Action::MoveEnd);
    let moved = tab.layout.positions["customers"];
    assert_eq!((moved.x % 12.0, moved.y % 12.0), (0.0, 0.0));
    assert!((moved.x - start.x - 7.0).abs() <= 6.0 && (moved.y - start.y - 17.0).abs() <= 6.0);
    act(&mut tab, Action::Nudge { dx: 4.0, dy: 0.0 });
    assert_eq!(tab.layout.positions["customers"].x, moved.x + 4.0);
    act(&mut tab, Action::Undo);
    act(&mut tab, Action::Undo);
    assert_eq!(
        tab.layout.positions["customers"], start,
        "the drag is one step"
    );
}

#[test]
fn typing_a_note_is_one_undo_step() {
    let mut tab = example();
    let customers = id_of(&tab, "customers");
    for text in ["P", "Pe", "Peo", "People"] {
        act(
            &mut tab,
            Action::Edit(Field::TableNote {
                id: customers,
                text: text.into(),
            }),
        );
    }
    act(&mut tab, Action::EndTyping);
    act(&mut tab, Action::Undo);
    assert_eq!(
        tab.model()
            .table("customers")
            .unwrap()
            .table
            .comment
            .as_deref(),
        Some("People who buy")
    );
}

#[test]
fn pasted_sql_becomes_tables_next_to_the_others() {
    let mut tab = example();
    act(
        &mut tab,
        Action::Paste("CREATE TABLE coupons (code varchar(20) PRIMARY KEY, percent int);".into()),
    );
    let coupons = tab.model().table("coupons").expect("pasted");
    assert!(tab.layout.positions.contains_key("coupons"));
    assert!(tab.selection.contains(&Item::Table(coupons.id)));
    act(&mut tab, Action::Paste("not sql at all".into()));
    assert_eq!(tab.model().tables.len(), 6);
}

#[test]
fn copy_gives_dbml_that_pastes_back() {
    let mut tab = example();
    let (orders, customers) = (id_of(&tab, "orders"), id_of(&tab, "customers"));
    act(
        &mut tab,
        Action::Select {
            item: Some(Item::Table(orders)),
            additive: false,
        },
    );
    act(
        &mut tab,
        Action::Select {
            item: Some(Item::Table(customers)),
            additive: true,
        },
    );
    let effects = act(&mut tab, Action::Copy);
    let Some(Effect::Clipboard(text)) = effects.first() else {
        panic!("{effects:?}");
    };
    assert!(text.contains("Table orders"), "{text}");
    assert!(text.contains("orders.customer_id > customers.id"), "{text}");
    assert!(text.contains("enum order_status"), "{text}");
    let mut other = empty();
    act(&mut other, Action::Paste(text.clone()));
    assert_eq!(other.model().tables.len(), 2);
    assert_eq!(other.relations.len(), 1);
}

#[test]
fn save_writes_dbml_and_layout_and_clears_dirty() {
    let mut tab = example();
    act(&mut tab, Action::Arrange(CANVAS));
    assert!(tab.dirty);
    let effects = act(&mut tab, Action::Save);
    let Some(Effect::Write { dbml, layout, .. }) = effects.first() else {
        panic!("{effects:?}");
    };
    assert_eq!(dbml, super::new_model::EXAMPLE, "only the layout moved");
    assert!(layout.contains("\"positions\""));
    tab.update(Msg::Event(Event::Saved(Ok(std::time::SystemTime::now()))));
    assert!(!tab.dirty);
}

#[test]
fn marquee_selects_and_area_tool_groups() {
    let mut tab = example();
    let bounds = tab.bounds().unwrap();
    act(&mut tab, Action::SetTool(Tool::Area));
    act(
        &mut tab,
        Action::Marquee {
            from: bounds.min,
            to: bounds.max,
        },
    );
    act(&mut tab, Action::MarqueeEnd { additive: false });
    assert_eq!(tab.model().groups.len(), 3);
    let area = tab.model().groups.last().unwrap();
    assert_eq!(area.tables.len(), 5, "every table moved into the new area");
    assert!(tab.rename.is_some());
}

#[test]
fn a_change_on_disk_reloads_a_clean_tab_and_warns_a_dirty_one() {
    let mut tab = example();
    let later = std::time::SystemTime::now();
    let text = "Table only {\n  id int\n}\n".to_string();
    tab.update(Msg::Event(Event::Changed {
        text: text.clone(),
        modified: later,
    }));
    assert_eq!(tab.model().tables.len(), 1);
    let only = id_of(&tab, "only");
    act(&mut tab, Action::AddColumn(only));
    let even_later = later + std::time::Duration::from_secs(1);
    tab.update(Msg::Event(Event::Changed {
        text,
        modified: even_later,
    }));
    assert!(tab.notice.as_ref().is_some_and(|n| n.reload));
}

#[test]
fn text_typed_in_the_panel_is_one_step_and_keeps_the_ids() {
    let mut tab = example();
    act(&mut tab, Action::ToggleText);
    assert_eq!(
        tab.text.dbml,
        super::new_model::EXAMPLE,
        "the file as it is"
    );
    let customers = id_of(&tab, "customers");
    act(
        &mut tab,
        Action::Select {
            item: Some(Item::Table(customers)),
            additive: false,
        },
    );
    let typed = format!(
        "{}\nTable invoices {{\n  id integer [pk]\n}}\n",
        tab.text.dbml
    );
    let version = tab.text.version;
    act(&mut tab, Action::TextEdited(typed.clone()));
    assert!(tab.model().table("invoices").is_some());
    assert_eq!(id_of(&tab, "customers"), customers, "the same id");
    assert!(
        tab.selection.contains(&Item::Table(customers)),
        "still selected"
    );
    assert_eq!(tab.text.version, version, "the panel already shows it");
    assert!(
        tab.layout.positions.contains_key("invoices"),
        "placed on the canvas"
    );
    act(&mut tab, Action::Undo);
    assert!(tab.model().table("invoices").is_none());
    assert_ne!(
        tab.text.version, version,
        "undoing on the canvas writes the text again"
    );
    assert_eq!(tab.text.dbml, super::new_model::EXAMPLE);
    act(&mut tab, Action::Redo);
    assert_eq!(tab.text.dbml, typed, "redo gives back the text as typed");
}

#[test]
fn a_text_that_does_not_read_keeps_the_model() {
    let mut tab = example();
    act(&mut tab, Action::ToggleText);
    let before = tab.model().clone();
    act(
        &mut tab,
        Action::TextEdited("Table broken {\n  id integer\n".into()),
    );
    assert!(tab.text.error.is_some(), "the reason is kept");
    assert_eq!(tab.model(), &before);
    assert!(!tab.history.can_undo(), "no step");
    let good = tab.text.dbml.clone();
    act(&mut tab, Action::TextEdited(good));
    assert!(tab.text.error.is_none());
}

#[test]
fn a_change_on_the_canvas_writes_the_text_with_the_smallest_change() {
    let mut tab = example();
    act(&mut tab, Action::ToggleText);
    let typed = tab
        .text
        .dbml
        .replace("Table customers [", "// Who buys.\nTable customers [");
    act(&mut tab, Action::TextEdited(typed));
    let orders = id_of(&tab, "orders");
    act(
        &mut tab,
        Action::Edit(Field::TableNote {
            id: orders,
            text: "One per checkout".into(),
        }),
    );
    let text = &tab.text.dbml;
    assert!(
        text.contains("// Who buys.\nTable customers ["),
        "untouched blocks stay"
    );
    assert!(text.contains("One per checkout"));
    let line = text.lines().position(|l| l.starts_with("Table orders"));
    assert_eq!(tab.block_line(Item::Table(orders)), line);
}

#[test]
fn imported_tables_come_in_as_one_step_and_a_taken_name_is_kept() {
    use phpide_schema::dbmodel::merge::Conflict;
    let mut tab = example();
    let before = tab.model().tables.len();
    let right = tab.bounds().unwrap().max.x;
    let sql = "CREATE TABLE customers (id integer PRIMARY KEY, note text);
CREATE TABLE invoices (id integer PRIMARY KEY, total numeric(10,2));";
    let (incoming, _) = phpide_schema::dbmodel::import::from_sql(sql, Some(Dialect::PostgreSql));
    act(&mut tab, Action::Import(Box::new(incoming), Conflict::Keep));
    assert_eq!(tab.model().tables.len(), before + 1);
    let customers = &tab.model().table("customers").unwrap().table;
    assert!(
        customers.column("note").is_none(),
        "the model's table is kept"
    );
    assert!(tab.layout.positions["invoices"].x > right);
    assert_eq!(tab.selection, [Item::Table(id_of(&tab, "invoices"))].into());
    assert!(tab
        .notice
        .as_ref()
        .unwrap()
        .text
        .contains("1 table imported"));
    act(&mut tab, Action::Undo);
    assert_eq!(tab.model().tables.len(), before);
}

#[test]
fn synchronize_brings_the_database_into_the_model_as_one_step() {
    use phpide_schema::dbmodel::sync::{compare_model, default_choice};
    let mut tab = example();
    let opened = act(&mut tab, Action::OpenSync { creating: false });
    assert_eq!(opened, vec![Effect::OpenSync { creating: false }]);
    let mut database: Vec<phpide_schema::Table> = Vec::new();
    let mut logs = phpide_schema::Table::named("logs");
    logs.columns
        .push(phpide_schema::Column::new("line", "text"));
    database.push(logs);
    let (tables, _) = compare_model(tab.model(), Dialect::PostgreSql, "public", &database);
    let mut choices: Vec<_> = tables.iter().map(|t| default_choice(t, false)).collect();
    // Only `logs` comes in; the model's tables stay as they are.
    for (table, choice) in tables.iter().zip(choices.iter_mut()) {
        if table.name() != "logs" {
            choice.direction = phpide_schema::dbmodel::sync::Direction::Ignore;
        }
    }
    let before = tab.model().tables.len();
    let right = tab.bounds().unwrap().max.x;
    let sync = super::clipboard::FromDatabase {
        schema: "public".into(),
        tables,
        choices,
    };
    act(&mut tab, Action::FromDatabase(Box::new(sync)));
    assert_eq!(tab.model().tables.len(), before + 1);
    assert!(tab.layout.positions["logs"].x > right);
    assert_eq!(
        tab.notice.as_ref().unwrap().text,
        "1 table updated from public"
    );
    assert!(tab.dirty);
    act(&mut tab, Action::Undo);
    assert!(tab.model().table("logs").is_none());
}
