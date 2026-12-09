//! Relations, layout, routes and the SVG, without a server.

use std::collections::BTreeMap;

use super::geometry::{marks, route, Mark, Rect, Side};
use super::layout::{layered, place_new, Spacing};
use super::svg::{export, SvgStyle};
use super::*;
use crate::model::{Column, ForeignKey, Index, PrimaryKey, Table};

fn table(name: &str, parents: &[&str]) -> Table {
    let mut table = Table::named(name);
    table.columns.push(Column::new("id", "integer").not_null());
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    for parent in parents {
        let column = format!("{parent}_id");
        table.columns.push(Column::new(&column, "integer"));
        table.foreign_keys.push(ForeignKey {
            name: Some(format!("{name}_{parent}")),
            columns: vec![column],
            referenced_table: parent.to_string(),
            referenced_columns: vec!["id".into()],
            ..ForeignKey::default()
        });
    }
    table.columns.push(Column::new("note", "text"));
    table
}

fn shop() -> Vec<Table> {
    vec![
        table("customers", &[]),
        table("orders", &["customers"]),
        table("items", &["orders", "products"]),
        table("products", &[]),
        table("settings", &[]),
    ]
}

fn sizes(tables: &[Table], detail: Detail) -> BTreeMap<String, (f32, f32)> {
    tables
        .iter()
        .map(|t| (t.name.clone(), box_size(t, detail, &Metrics::default())))
        .collect()
}

#[test]
fn relations_carry_cardinality() {
    let mut tables = shop();
    tables[1].columns[1].nullable = false;
    tables[2]
        .indexes
        .push(Index::on("items_product", &["products_id"]));
    tables[2].indexes[0].unique = true;
    let found = relations(&tables);
    let orders = found.iter().find(|r| r.child == "orders").unwrap();
    assert!(!orders.optional && !orders.one_to_one);
    let product = found.iter().find(|r| r.parent == "products").unwrap();
    assert!(product.optional && product.one_to_one);
    assert_eq!(found.len(), 3);
}

#[test]
fn referenced_tables_go_left_and_loose_ones_fill_in() {
    let tables = shop();
    let positions = layered(
        &sizes(&tables, Detail::AllColumns),
        &relations(&tables),
        &Spacing::default(),
    );
    let x = |name: &str| positions[name].x;
    assert!(x("customers") < x("orders") && x("orders") < x("items"));
    assert!(x("products") < x("items"));
    let columns: std::collections::BTreeSet<i64> = positions.values().map(|p| p.x as i64).collect();
    assert_eq!(
        columns.len(),
        3,
        "a table without relations takes no column of its own"
    );
    assert_eq!(positions.len(), 5);
}

#[test]
fn cycles_and_self_references_still_lay_out() {
    let mut tables = vec![
        table("a", &["b"]),
        table("b", &["a"]),
        table("tree", &["tree"]),
    ];
    tables[2].name = "tree".into();
    let positions = layered(
        &sizes(&tables, Detail::KeysOnly),
        &relations(&tables),
        &Spacing::default(),
    );
    assert_eq!(positions.len(), 3);
}

#[test]
fn tall_layers_wrap_into_columns() {
    let tables: Vec<Table> = (0..60).map(|n| table(&format!("t{n:02}"), &[])).collect();
    let positions = layered(
        &sizes(&tables, Detail::AllColumns),
        &[],
        &Spacing::default(),
    );
    let columns: std::collections::BTreeSet<i64> = positions.values().map(|p| p.x as i64).collect();
    assert!(columns.len() > 3, "{columns:?}");
    assert!(positions.values().all(|p| p.y < 1600.0));
}

#[test]
fn new_tables_go_to_the_right() {
    let tables = shop();
    let all = sizes(&tables, Detail::AllColumns);
    let mut positions: BTreeMap<String, Point> =
        BTreeMap::from([("customers".into(), Point::new(0.0, 0.0))]);
    let added = place_new(&mut positions, &all, &Spacing::default());
    assert_eq!(added.len(), 4);
    assert!(positions
        .iter()
        .filter(|(n, _)| *n != "customers")
        .all(|(_, p)| p.x > 180.0));
}

#[test]
fn keys_only_boxes_are_shorter_and_count_the_rest() {
    let t = table("orders", &["customers"]);
    let (shown, hidden) = visible_columns(&t, Detail::KeysOnly);
    assert_eq!(shown.len(), 2);
    assert_eq!(hidden, 1);
    assert!(
        box_size(&t, Detail::KeysOnly, &Metrics::default()).1
            <= box_size(&t, Detail::AllColumns, &Metrics::default()).1
    );
}

#[test]
fn routes_leave_the_side_facing_the_other_box() {
    let parent = Rect::from_size(Point::new(0.0, 0.0), 200.0, 100.0);
    let child = Rect::from_size(Point::new(400.0, 50.0), 200.0, 100.0);
    let path = route(&child, 80.0, &parent, 40.0);
    assert_eq!(
        (path.child_side, path.parent_side),
        (Side::Left, Side::Right)
    );
    assert_eq!(path.points.first().unwrap().x, 400.0);
    assert_eq!(path.points.last().unwrap().x, 200.0);
    let stacked = Rect::from_size(Point::new(0.0, 300.0), 200.0, 100.0);
    let around = route(&stacked, 320.0, &parent, 40.0);
    assert_eq!(
        (around.child_side, around.parent_side),
        (Side::Right, Side::Right)
    );
    let tables = shop();
    let relation = &relations(&tables)[0];
    let feet = marks(&path, relation)
        .iter()
        .filter(|m| matches!(m, Mark::Line(..)))
        .count();
    assert!(feet >= 4, "a crow's foot and the bars");
}

#[test]
fn svg_has_every_table_and_line() {
    let tables = shop();
    let positions = layered(
        &sizes(&tables, Detail::AllColumns),
        &relations(&tables),
        &Spacing::default(),
    );
    let style = SvgStyle {
        background: "#ffffff".into(),
        card: "#fafafa".into(),
        header: "#eeeeee".into(),
        border: "#cccccc".into(),
        text: "#111111".into(),
        muted: "#777777".into(),
        line: "#555555".into(),
        primary_key: "#c90".into(),
        foreign_key: "#06c".into(),
    };
    let svg = export(
        &tables,
        &positions,
        Detail::AllColumns,
        &Metrics::default(),
        &style,
    );
    assert!(svg.starts_with("<svg"));
    assert_eq!(svg.matches("<polyline").count(), 3);
    for table in &tables {
        assert!(svg.contains(&format!(">{}</text>", table.name)));
    }
}
