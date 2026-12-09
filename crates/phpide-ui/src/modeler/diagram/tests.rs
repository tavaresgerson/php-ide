//! `update` of a diagram tab, without an interface (D33).

use std::path::PathBuf;

use phpide_schema::diagram::{Detail, DiagramFile, Point};
use phpide_schema::{Column, Dialect, ForeignKey, PrimaryKey, Table};

use super::state::DiagramTab;
use super::update::{Action, Canvas, Effect, Event, ExportKind};
use crate::modeler::mvu::{Component, Msg};

const CANVAS: Canvas = Canvas {
    width: 1200.0,
    height: 800.0,
};

fn table(name: &str, parent: Option<&str>) -> Table {
    let mut table = Table::named(name);
    table.columns.push(Column::new("id", "integer").not_null());
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    if let Some(parent) = parent {
        table
            .columns
            .push(Column::new(format!("{parent}_id"), "integer"));
        table.foreign_keys.push(ForeignKey {
            columns: vec![format!("{parent}_id")],
            referenced_table: parent.into(),
            referenced_columns: vec!["id".into()],
            ..ForeignKey::default()
        });
    }
    table.columns.push(Column::new("name", "text"));
    table
}

fn shop() -> Vec<Table> {
    vec![
        table("customers", None),
        table("orders", Some("customers")),
        table("notes", None),
    ]
}

fn tab() -> DiagramTab {
    let mut tab = DiagramTab::new(
        "db",
        "main",
        Dialect::Sqlite,
        "main diagram".into(),
        DiagramFile::new("db", "main"),
        PathBuf::from("/tmp/d.json"),
    );
    let effects = tab.update(Msg::Event(Event::Tables {
        tables: shop(),
        revision: 1,
    }));
    assert_eq!(effects, vec![Effect::Save], "a first layout is saved");
    tab
}

fn act(tab: &mut DiagramTab, action: Action) -> Vec<Effect> {
    tab.update(Msg::Action(action))
}

#[test]
fn the_first_read_lays_the_tables_out() {
    let tab = tab();
    assert_eq!(tab.file.positions.len(), 3);
    assert_eq!(tab.relations.len(), 1);
    assert!(tab.file.positions["customers"].x < tab.file.positions["orders"].x);
    assert!(tab.notice.is_none());
}

#[test]
fn new_and_removed_tables_are_told() {
    let mut tab = tab();
    let mut tables = shop();
    tables.retain(|t| t.name != "notes");
    tables.push(table("items", Some("orders")));
    let effects = tab.update(Msg::Event(Event::Tables {
        tables,
        revision: 2,
    }));
    assert_eq!(effects, vec![Effect::Save]);
    assert!(tab.file.positions.contains_key("items"));
    assert!(!tab.file.positions.contains_key("notes"));
    assert!(
        tab.notice.as_deref().unwrap().contains("notes"),
        "{:?}",
        tab.notice
    );
}

#[test]
fn zoom_keeps_the_point_under_the_pointer() {
    let mut tab = tab();
    let anchor = Point::new(300.0, 200.0);
    let before = tab.to_plane(anchor.x, anchor.y);
    act(
        &mut tab,
        Action::ZoomBy {
            factor: 2.0,
            anchor,
        },
    );
    let after = tab.to_plane(anchor.x, anchor.y);
    assert!((before.x - after.x).abs() < 0.01 && (before.y - after.y).abs() < 0.01);
    act(
        &mut tab,
        Action::ZoomBy {
            factor: 100.0,
            anchor,
        },
    );
    assert!(tab.zoom <= 2.5);
}

#[test]
fn dragging_moves_a_box_and_saves_at_the_end() {
    let mut tab = tab();
    tab.zoom = 0.5;
    let start = tab.file.positions["orders"];
    assert!(act(
        &mut tab,
        Action::Drag {
            table: "orders".into(),
            dx: 10.0,
            dy: 20.0
        }
    )
    .is_empty());
    let moved = tab.file.positions["orders"];
    assert_eq!(
        (moved.x - start.x, moved.y - start.y),
        (20.0, 40.0),
        "screen distance over the zoom"
    );
    assert_eq!(tab.selected.as_deref(), Some("orders"));
    assert_eq!(act(&mut tab, Action::DragEnd), vec![Effect::Save]);
}

#[test]
fn fit_shows_every_table_at_most_at_full_size() {
    let mut tab = tab();
    act(&mut tab, Action::Fit(CANVAS));
    assert!(tab.zoom <= 1.0);
    let bounds = tab.bounds().unwrap();
    let corner = tab.to_plane(0.0, 0.0);
    let far = tab.to_plane(CANVAS.width, CANVAS.height);
    assert!(
        corner.x <= bounds.min.x
            && corner.y <= bounds.min.y
            && far.x >= bounds.max.x
            && far.y >= bounds.max.y
    );
    assert!(!tab.fit_pending);
}

#[test]
fn link_tables_takes_two_clicks() {
    let mut tab = tab();
    act(&mut tab, Action::ToggleLink);
    assert!(act(&mut tab, Action::Select(Some("orders".into()))).is_empty());
    let effects = act(&mut tab, Action::Select(Some("notes".into())));
    assert_eq!(
        effects,
        vec![Effect::Link {
            child: "orders".into(),
            parent: "notes".into()
        }]
    );
    assert!(tab.linking.is_none());
    act(&mut tab, Action::ToggleLink);
    act(&mut tab, Action::Select(None));
    assert!(tab.linking.is_none(), "a click on the background cancels");
}

#[test]
fn search_selects_and_centers_the_match() {
    let mut tab = tab();
    act(
        &mut tab,
        Action::Search {
            text: "ORD".into(),
            canvas: CANVAS,
        },
    );
    assert_eq!(tab.selected.as_deref(), Some("orders"));
    let center = tab.rect("orders").unwrap().center();
    let middle = tab.to_plane(CANVAS.width / 2.0, CANVAS.height / 2.0);
    assert!((center.x - middle.x).abs() < 0.5 && (center.y - middle.y).abs() < 0.5);
}

#[test]
fn detail_layout_and_exports_are_effects() {
    let mut tab = tab();
    let tall = tab.sizes["orders"].1;
    assert_eq!(
        act(&mut tab, Action::SetDetail(Detail::KeysOnly)),
        vec![Effect::Save]
    );
    assert!(tab.sizes["orders"].1 <= tall && tab.file.detail == Detail::KeysOnly);
    assert!(act(&mut tab, Action::SetDetail(Detail::KeysOnly)).is_empty());
    tab.file
        .positions
        .insert("orders".into(), Point::new(5000.0, 5000.0));
    assert_eq!(
        act(&mut tab, Action::AutoLayout(CANVAS)),
        vec![Effect::Save]
    );
    assert!(tab.file.positions["orders"].x < 5000.0);
    assert_eq!(
        act(&mut tab, Action::Export(ExportKind::Svg)),
        vec![Effect::Export(ExportKind::Svg)]
    );
    assert_eq!(
        act(&mut tab, Action::Open("orders".into())),
        vec![Effect::ModifyTable("orders".into())]
    );
}
