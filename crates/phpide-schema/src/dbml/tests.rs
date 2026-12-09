use super::*;
use crate::model::{Dialect, FkAction, Identity, IndexPart};

const SHOP: &str = r#"// The shop's model.
Project shop {
  database_type: 'PostgreSQL'
  Note: '''
    Orders and the
    people who place them.
  '''
}

enum order_status {
  created [note: 'Waiting']
  paid
  "on hold"
}

Table core.users as U [headercolor: #3498db, owner: "team"] {
  id integer [pk, increment]
  email varchar(255) [not null, unique, note: 'login']
  name "character varying(80)"
  active boolean [default: true]
  credits numeric(10,2) [default: 0]
  joined timestamp [default: `now()`]
  tags text[]

  Note: 'People'
}

/* Orders */
Table orders {
  id bigint [pk]
  user_id integer [not null, ref: > U.id]
  status order_status [default: 'created']
  total numeric(10,2)

  indexes {
    (user_id, status) [unique, name: 'orders_user_status']
    `lower(status::text)`
    (total [desc])
  }

  checks {
    `total >= 0` [name: 'orders_total_positive']
  }
}

Table order_items {
  order_id bigint
  line int
  sku varchar(40) [ref: < products.sku]

  indexes {
    (order_id, line) [pk]
  }
}

Table products {
  sku varchar(40) [pk]
}

Ref items_order: order_items.order_id > orders.id [delete: cascade, color: #ff0000]

Ref {
  core.users.id - profiles.user_id
}

Table profiles {
  user_id integer [pk]
}

Ref: products.sku <> orders.id

TableGroup sales [color: #ffeedd] {
  orders
  order_items
}

Note todo [color: #ffff00] {
  'Add payments'
}

Metadata table orders {
  team: 'billing'
}
"#;

#[test]
fn reads_every_block() {
    let document = parse(SHOP).unwrap();
    let model = &document.model;
    assert!(document.warnings.is_empty(), "{:?}", document.warnings);
    assert_eq!(model.dialect, Dialect::PostgreSql);
    let project = model.project.as_ref().unwrap();
    assert_eq!(project.name, "shop");
    assert_eq!(
        project.note.as_deref(),
        Some("Orders and the\npeople who place them.")
    );
    assert_eq!(model.enums[0].values.len(), 3);
    assert_eq!(model.enums[0].values[2].name, "on hold");

    let users = model.table("core.users").unwrap();
    assert_eq!(users.alias.as_deref(), Some("U"));
    assert_eq!(users.color.as_deref(), Some("#3498db"));
    assert_eq!(
        users.settings,
        vec![("owner".to_string(), "\"team\"".to_string())]
    );
    assert_eq!(users.table.comment.as_deref(), Some("People"));
    let id = users.table.column("id").unwrap();
    assert_eq!(id.identity, Some(Identity::ByDefault));
    assert!(!id.nullable);
    assert_eq!(
        users.table.column("name").unwrap().data_type,
        "character varying(80)"
    );
    assert_eq!(
        users.table.column("active").unwrap().default.as_deref(),
        Some("TRUE")
    );
    assert_eq!(
        users.table.column("joined").unwrap().default.as_deref(),
        Some("now()")
    );
    assert_eq!(users.table.column("tags").unwrap().data_type, "text[]");
    assert_eq!(
        users.table.column("email").unwrap().comment.as_deref(),
        Some("login")
    );

    let orders = model.table("orders").unwrap();
    let key = &orders.table.foreign_keys[0];
    assert_eq!(key.referenced_table, "users");
    assert_eq!(key.referenced_schema.as_deref(), Some("core"));
    assert_eq!(
        orders.table.column("status").unwrap().default.as_deref(),
        Some("'created'")
    );
    assert_eq!(orders.table.indexes.len(), 3);
    assert_eq!(
        orders.table.indexes[2].parts,
        vec![IndexPart::Expression("total DESC".into())]
    );
    assert_eq!(
        orders.table.checks[0].name.as_deref(),
        Some("orders_total_positive")
    );

    let items = model.table("order_items").unwrap();
    assert_eq!(
        items.table.primary_key.as_ref().unwrap().columns,
        ["order_id", "line"]
    );
    let to_order = items
        .table
        .foreign_keys
        .iter()
        .find(|k| k.referenced_table == "orders")
        .unwrap();
    assert_eq!(to_order.on_delete, FkAction::Cascade);
    assert_eq!(to_order.name.as_deref(), Some("items_order"));
    // `ref: < products.sku` on order_items.sku: products.sku references it.
    let products = model.table("products").unwrap();
    assert_eq!(
        products.table.foreign_keys[0].referenced_table,
        "order_items"
    );

    let profiles = model.table("profiles").unwrap();
    assert_eq!(profiles.table.foreign_keys[0].referenced_table, "users");
    assert_eq!(model.many_to_many.len(), 1);
    assert_eq!(model.groups[0].tables, ["orders", "order_items"]);
    assert_eq!(model.notes[0].text, "Add payments");
    assert_eq!(model.raw.len(), 1);
}

#[test]
fn an_unchanged_model_is_written_back_byte_for_byte() {
    let mut document = parse(SHOP).unwrap();
    assert_eq!(write(&mut document), SHOP);
    assert_eq!(write(&mut document), SHOP);
}

#[test]
fn only_the_changed_block_is_written_again() {
    let mut document = parse(SHOP).unwrap();
    let products = document.model.table_mut("products").unwrap();
    products
        .table
        .columns
        .push(crate::model::Column::new("title", "text"));
    let text = write(&mut document);
    assert!(text.contains("Table products {\n  sku varchar(40) [pk]\n  title text\n}"));
    // Everything else, comments included, is as it was.
    let before: Vec<&str> = SHOP.split("Table products").collect();
    let after: Vec<&str> = text.split("Table products").collect();
    assert_eq!(before[0], after[0]);
    assert!(after[1].contains("Ref items_order: order_items.order_id > orders.id"));
    assert!(text.starts_with("// The shop's model."));
    assert!(text.contains("/* Orders */\nTable orders"));
    let again = parse(&text).unwrap();
    assert_eq!(
        again.model.table("products").unwrap().table.columns.len(),
        2
    );
}

#[test]
fn new_blocks_go_at_the_end_and_removed_ones_go_away() {
    let mut document = parse(SHOP).unwrap();
    let id = document.model.table("profiles").unwrap().id;
    document.model.remove_table(id);
    document
        .model
        .add_table(None, crate::model::Table::named("audit"));
    let text = write(&mut document);
    assert!(!text.contains("Table profiles"));
    assert!(!text.contains("profiles.user_id"));
    assert!(text.ends_with("\n\nTable audit {\n}\n"), "{text}");
    assert!(parse(&text).is_ok());
}

#[test]
fn the_canonical_form_reads_back_the_same() {
    let document = parse(SHOP).unwrap();
    let canonical = render_model(&document.model);
    let again = parse(&canonical).unwrap();
    assert!(
        again.warnings.is_empty(),
        "{:?}\n{canonical}",
        again.warnings
    );
    assert_eq!(render_model(&again.model), canonical);
    for table in &document.model.tables {
        let other = again.model.table(&table.qualified()).unwrap();
        assert_eq!(
            other.table.columns,
            table.table.columns,
            "{}",
            table.qualified()
        );
        assert_eq!(
            other.table.indexes,
            table.table.indexes,
            "{}",
            table.qualified()
        );
        assert_eq!(other.table.primary_key, table.table.primary_key);
        let mut keys = other.table.foreign_keys.clone();
        let mut expected = table.table.foreign_keys.clone();
        keys.sort_by(|a, b| a.columns.cmp(&b.columns));
        expected.sort_by(|a, b| a.columns.cmp(&b.columns));
        assert_eq!(keys, expected, "{}", table.qualified());
    }
}

#[test]
fn renaming_a_table_rewrites_the_refs_that_name_it() {
    let mut document = parse(SHOP).unwrap();
    let id = document.model.table("orders").unwrap().id;
    document.model.rename_table(id, None, "purchases");
    let text = write(&mut document);
    assert!(text.contains("Table purchases {"));
    assert!(text.contains("order_items.order_id > purchases.id"));
    assert!(text.contains("  purchases\n"));
    let again = parse(&text).unwrap();
    assert!(again.warnings.is_empty(), "{:?}", again.warnings);
}

#[test]
fn errors_say_where() {
    let error = parse("Table users {\n  id integer [pk\n}\n").unwrap_err();
    assert_eq!(error.line, 3);
    let error = parse("Table users {\n  id\n}").unwrap_err();
    assert!(error.message.contains("type"), "{error}");
    assert!(parse("Note x { 'unterminated }").is_err());
}

#[test]
fn a_ref_to_an_unknown_table_is_kept_as_written() {
    let text = "Table a {\n  b_id int [ref: > b.id]\n}\n\nRef: a.b_id > c.id\n";
    let mut document = parse(text).unwrap();
    assert_eq!(document.warnings.len(), 2);
    assert_eq!(write(&mut document), text);
    document.model.table_mut("a").unwrap().table.comment = Some("x".into());
    let changed = write(&mut document);
    assert!(changed.contains("b_id int [ref: > b.id]"), "{changed}");
    assert!(changed.contains("Ref: a.b_id > c.id"));
}

#[test]
fn partials_inject_their_columns_and_stay_as_written() {
    let text = "TablePartial base [headercolor: #ff0000] {\n  id int [pk]\n  created_at timestamp\n}\n\nTable users {\n  ~base\n  name varchar\n}\n";
    let mut document = parse(text).unwrap();
    let users = document.model.table("users").unwrap();
    let names: Vec<&str> = users
        .table
        .columns
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["id", "created_at", "name"]);
    assert_eq!(users.header_color(), Some("#ff0000"));
    assert_eq!(users.color, None);
    document
        .model
        .table_mut("users")
        .unwrap()
        .table
        .columns
        .push(crate::model::Column::new("email", "varchar"));
    let written = write(&mut document);
    assert!(
        written.contains("Table users {\n  ~base\n  name varchar\n  email varchar\n}"),
        "{written}"
    );
    assert!(written.starts_with("TablePartial base"));
}

#[test]
fn a_new_model_is_written_in_the_canonical_form() {
    let mut model = crate::dbmodel::Model::named("blog", Dialect::MySql);
    let mut posts = crate::model::Table::named("posts");
    posts
        .columns
        .push(crate::model::Column::new("id", "int").not_null());
    posts.primary_key = Some(crate::model::PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    model.add_table(None, posts);
    let mut document = Document::new(model);
    let text = write(&mut document);
    assert_eq!(
        text,
        "Project blog {\n  database_type: 'MySQL'\n}\n\nTable posts {\n  id int [pk]\n}\n"
    );
    assert_eq!(parse(&text).unwrap().model.dialect, Dialect::MySql);
}

#[test]
fn a_new_reading_keeps_the_ids_of_what_kept_its_name() {
    let before = parse(SHOP).unwrap();
    let edited = SHOP.replace("Table core.users as U", "Table core.people as U");
    let after = reparse(&edited, &before.model).unwrap();
    let id_of = |doc: &Document, name: &str| doc.model.table(name).map(|t| t.id);
    for table in &before.model.tables {
        let name = table.qualified();
        if name != "core.users" {
            assert_eq!(id_of(&after, &name), Some(table.id), "{name} keeps its id");
        }
    }
    let renamed = id_of(&after, "core.people").unwrap();
    assert!(
        before.model.tables.iter().all(|t| t.id != renamed),
        "a renamed table is a new one, with an id of its own"
    );
    for e in &after.model.enums {
        let old = before
            .model
            .enums
            .iter()
            .find(|o| o.name == e.name)
            .unwrap();
        assert_eq!(e.id, old.id);
    }
    // The text writes back as typed: the blocks still match their ids.
    let mut after = after;
    assert_eq!(write(&mut after), edited);
}
