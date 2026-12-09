//! The model's documentation and picture.

use super::*;
use crate::dbml::parse;
use crate::dbmodel::layout::ModelLayout;
use crate::dbmodel::picture;
use crate::diagram::svg::SvgStyle;

const SHOP: &str = "Project shop {
  database_type: 'PostgreSQL'
  Note: 'Who buys what.'
}

Enum status {
  open
  paid
}

Table customers [note: 'People who buy <things>'] {
  id integer [pk, increment]
  email varchar(255) [unique, not null, note: 'Login']
}

Table orders {
  id integer [pk]
  customer_id integer [not null]
  state status [default: 'open']
}

Ref: orders.customer_id > customers.id [delete: cascade]

TableGroup sales [color: #4C8DF0] {
  customers
  orders
}

Note shipping {
  'One address per order'
}
";

fn model() -> Model {
    parse(SHOP).unwrap().model
}

#[test]
fn markdown_has_every_table_column_key_and_reference() {
    let text = markdown(&model(), "shop", Some("shop.svg"));
    assert!(text.starts_with("# shop\n"));
    assert!(text.contains("![The diagram of shop](shop.svg)"));
    assert!(text.contains("- [customers](#customers)"));
    assert!(
        text.contains("| email | varchar(255) | no |  | UQ | Login |"),
        "{text}"
    );
    assert!(
        text.contains("| customer_id | integer | no |  | FK → customers.id |  |"),
        "{text}"
    );
    assert!(text.contains("2 tables, 1 relationship"));
    assert!(text.contains("(customer_id) → customers(id), on delete cascade"));
    assert!(text.contains("Referenced by:\n\n- orders(customer_id)"));
    assert!(text.contains("### status\n\nopen, paid"));
    assert!(text.contains("- **sales**: customers, orders"));
    assert!(text.contains("- One address per order"));
}

#[test]
fn html_is_one_page_with_the_diagram_and_escaped_text() {
    let svg = picture::svg(&model(), &laid_out(), &SvgStyle::light());
    let page = html(&model(), "shop", Some(&svg));
    assert!(page.starts_with("<!DOCTYPE html>"));
    assert!(page.contains("<svg"), "the diagram is in the page");
    assert!(
        !page.contains("<script") && !page.contains("<link"),
        "nothing outside it"
    );
    assert!(page.contains("People who buy &lt;things&gt;"));
    assert!(page.contains("<section class=\"table\" id=\"orders\">"));
}

fn laid_out() -> ModelLayout {
    let mut layout = ModelLayout::default();
    layout.reconcile(&model());
    layout
}

#[test]
fn the_picture_draws_areas_notes_and_tables() {
    let svg = picture::svg(&model(), &laid_out(), &SvgStyle::light());
    for text in [
        ">sales<",
        ">customers<",
        ">orders<",
        ">One address per order<",
        "polyline",
    ] {
        assert!(svg.contains(text), "{text} in {svg}");
    }
}
