//! Gate of Phase 17 — the data editor — through the window, on SQLite
//! (always), PostgreSQL, MySQL and MariaDB (`scripts/db-test-servers.sh`).

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::database::{DatabaseState, Node, PasswordChange};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use phpide_db::datasource::{DataSource, SourceColor};
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions, Value};

fn run_sql(url: &str, statements: &[String]) {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

fn query(url: &str, sql: &str) -> Vec<Vec<Value>> {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    match session.execute(sql, &QueryOptions::default()).unwrap() {
        phpide_db::ExecResult::Rows { rows, .. } => rows,
        other => panic!("{other:?}"),
    }
}

fn scalar(url: &str, sql: &str) -> String {
    query(url, sql)
        .first()
        .and_then(|row| row.first())
        .map(Value::display)
        .unwrap_or_default()
}

/// A 2×2 PNG, for the value panel's preview.
fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 30, 30, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

fn setup(url: &str, kind: DriverKind) {
    let (people, pets) = match kind {
        DriverKind::PostgreSql => (
            "CREATE TABLE gate_people (id SERIAL PRIMARY KEY, name VARCHAR(40) NOT NULL, \
             city VARCHAR(40), info JSONB, photo BYTEA)",
            "CREATE TABLE gate_pets (id INTEGER PRIMARY KEY, owner_id INTEGER REFERENCES gate_people(id), \
             name VARCHAR(40))",
        ),
        DriverKind::SqlServer => (
            "CREATE TABLE gate_people (id INT IDENTITY PRIMARY KEY, name NVARCHAR(40) NOT NULL, \
             city NVARCHAR(40), info NVARCHAR(MAX), photo VARBINARY(MAX))",
            "CREATE TABLE gate_pets (id INT PRIMARY KEY, owner_id INT REFERENCES gate_people(id), \
             name NVARCHAR(40))",
        ),
        DriverKind::MySql => (
            "CREATE TABLE gate_people (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(40) NOT NULL, \
             city VARCHAR(40), info JSON, photo BLOB)",
            "CREATE TABLE gate_pets (id INT PRIMARY KEY, owner_id INT, name VARCHAR(40), \
             FOREIGN KEY (owner_id) REFERENCES gate_people(id))",
        ),
        _ => (
            "CREATE TABLE gate_people (id INTEGER PRIMARY KEY, name VARCHAR(40) NOT NULL, \
             city VARCHAR(40), info TEXT, photo BLOB)",
            "CREATE TABLE gate_pets (id INTEGER PRIMARY KEY, owner_id INTEGER REFERENCES gate_people(id), \
             name VARCHAR(40))",
        ),
    };
    let cities = ["Recife", "Natal", "Belém"];
    let values: Vec<String> = (1..=120)
        .map(|n| {
            format!(
                "('P{n:03}', '{}', '{{\"n\": {n}}}')",
                cities[n % cities.len()]
            )
        })
        .collect();
    let photo = phpide_db::grid::sql_literal(kind, &Value::Bytes(png()));
    run_sql(
        url,
        &[
            "DROP TABLE IF EXISTS gate_pets".to_string(),
            "DROP TABLE IF EXISTS gate_people".to_string(),
            people.to_string(),
            pets.to_string(),
            format!(
                "INSERT INTO gate_people (name, city, info) VALUES {}",
                values.join(", ")
            ),
            format!("UPDATE gate_people SET photo = {photo} WHERE id = 2"),
            "INSERT INTO gate_pets VALUES (1, 1, 'Rex'), (2, 1, 'Mia'), (3, 2, 'Bob')".to_string(),
        ],
    );
}

fn data<'a>(h: &'a Harness<'static, PhpIdeApp>) -> &'a crate::database::DataTabView {
    h.state().db.tabs.active_tab().expect("a data tab")
}

fn wait_page(h: &mut Harness<'static, PhpIdeApp>, what: &str) {
    step_until(h, what, |h| {
        h.state()
            .db
            .tabs
            .active_tab()
            .is_some_and(|tab| !tab.loading && !tab.submitting && tab.data.is_some())
    });
    h.run_steps(2);
}

fn column(h: &Harness<'static, PhpIdeApp>, name: &str) -> usize {
    data(h)
        .data
        .as_ref()
        .unwrap()
        .columns
        .iter()
        .position(|column| column == name)
        .unwrap_or_else(|| panic!("no column {name}"))
}

/// The value shown in a page row's cell.
fn shown(h: &Harness<'static, PhpIdeApp>, row: usize, name: &str) -> String {
    let tab = data(h);
    let page = tab.data.as_ref().unwrap();
    let row = tab.edits.row_ref(page.rows.len(), row).unwrap();
    tab.edits
        .value(page, row, column(h, name))
        .map(Value::display)
        .unwrap_or_else(|| "DEFAULT".into())
}

fn click_at(h: &mut Harness<'static, PhpIdeApp>, pos: egui::Pos2, button: egui::PointerButton) {
    h.event(egui::Event::PointerMoved(pos));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// Clicks a cell (grid row, source column), which focuses the grid. The grid
/// scrolls to the row first, as a user would.
fn click_cell(h: &mut Harness<'static, PhpIdeApp>, row: usize, name: &str) {
    let row_in_view = |h: &Harness<'static, PhpIdeApp>| {
        let geometry = data(h).geometry.as_ref().unwrap();
        geometry.cell_rect(row, 0).is_some_and(|rect| {
            rect.top() >= geometry.body.top() && rect.bottom() <= geometry.body.bottom()
        })
    };
    if !row_in_view(h) {
        let tab = h.state_mut().db.tabs.active_tab_mut().unwrap();
        tab.grid.scroll_to_top_row(row as f64);
        h.run_steps(3);
        assert!(row_in_view(h), "row {row} scrolled into view");
    }
    let source = column(h, name);
    let visible = data(h).grid.visible_columns();
    let display = visible.iter().position(|c| *c == source).unwrap();
    let column_in_view = |h: &Harness<'static, PhpIdeApp>, display: usize| {
        let geometry = data(h).geometry.as_ref().unwrap();
        geometry.cell_rect(row, display).filter(|rect| {
            rect.left() >= geometry.body.left() && rect.right() <= geometry.body.right()
        })
    };
    if let Some(rect) = column_in_view(h, display) {
        click_at(h, rect.center(), egui::PointerButton::Primary);
        return;
    }
    // Off to the side: a visible cell of the row, then the arrow keys, which
    // scroll the grid along.
    let start = (0..visible.len())
        .find(|d| column_in_view(h, *d).is_some())
        .expect("a column in view");
    let rect = column_in_view(h, start).unwrap();
    click_at(h, rect.center(), egui::PointerButton::Primary);
    let key = if display > start {
        egui::Key::ArrowRight
    } else {
        egui::Key::ArrowLeft
    };
    for _ in 0..display.abs_diff(start) {
        keys(h, egui::Modifiers::NONE, key);
    }
    let cursor = data(h).grid.selection().unwrap().cursor;
    assert_eq!(
        (cursor.row, cursor.column),
        (row, display),
        "{name} reached"
    );
    assert!(
        column_in_view(h, display).is_some(),
        "{name} scrolled into view"
    );
}

fn header_menu(h: &mut Harness<'static, PhpIdeApp>, name: &str, item: &str) {
    let source = column(h, name);
    let tab = data(h);
    let display = tab
        .grid
        .visible_columns()
        .iter()
        .position(|c| *c == source)
        .unwrap();
    let rect = tab.geometry.as_ref().unwrap().header_rect(display).unwrap();
    click_at(h, rect.center(), egui::PointerButton::Secondary);
    click(h, item);
}

fn cell_menu(h: &mut Harness<'static, PhpIdeApp>, row: usize, name: &str, item: &str) {
    click_cell(h, row, name);
    let source = column(h, name);
    let tab = data(h);
    let display = tab
        .grid
        .visible_columns()
        .iter()
        .position(|c| *c == source)
        .unwrap();
    let rect = tab
        .geometry
        .as_ref()
        .unwrap()
        .cell_rect(row, display)
        .unwrap();
    click_at(h, rect.center(), egui::PointerButton::Secondary);
    click(h, item);
}

fn click(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no {label}"));
    node.click();
    h.run_steps(3);
}

fn click_starting(h: &mut Harness<'static, PhpIdeApp>, prefix: &str) {
    let node = h
        .get_all_by_label_contains(prefix)
        .last()
        .unwrap_or_else(|| panic!("nothing like {prefix}"));
    node.click();
    h.run_steps(3);
}

fn keys(h: &mut Harness<'static, PhpIdeApp>, modifiers: egui::Modifiers, key: egui::Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(2);
}

fn type_text(h: &mut Harness<'static, PhpIdeApp>, typed: &str) {
    for c in typed.chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
    h.run_steps(1);
}

/// Replaces the text of the cell being edited (F2 already pressed).
fn retype(h: &mut Harness<'static, PhpIdeApp>, text: &str) {
    keys(h, egui::Modifiers::COMMAND, egui::Key::A);
    type_text(h, text);
}

/// Types `text` into a cell (F2, select all, type, Enter): one change more.
fn edit_cell(h: &mut Harness<'static, PhpIdeApp>, row: usize, name: &str, text: &str) {
    let before = data(h).edits.count();
    click_cell(h, row, name);
    keys(h, egui::Modifiers::NONE, egui::Key::F2);
    assert!(
        data(h).editing.is_some(),
        "F2 on row {row} {name}; selection {:?}; loading {}",
        data(h).grid.selection(),
        data(h).loading
    );
    retype(h, text);
    keys(h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(shown(h, row, name), text, "row {row} {name}");
    assert_eq!(
        data(h).edits.count(),
        before + 1,
        "row {row} {name} changed"
    );
}

fn submit(h: &mut Harness<'static, PhpIdeApp>) {
    let pending = data(h).edits.count();
    assert!(pending > 0, "nothing to submit");
    click_starting(h, "Submit (");
    assert!(
        data(h).submitting || data(h).edits.is_empty() || data(h).edits.error.is_some(),
        "the submit started; notice: {}",
        notice(h)
    );
    step_until(h, "the submit", |h| {
        let tab = h.state().db.tabs.active_tab().unwrap();
        !tab.submitting && !tab.loading
    });
    h.run_steps(2);
}

fn notice(h: &Harness<'static, PhpIdeApp>) -> String {
    data(h)
        .notice
        .as_ref()
        .map(|(_, text)| text.clone())
        .unwrap_or_default()
}

/// Phase 17 on one database, through the window.
fn data_gate(url: &str) {
    let kind = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    setup(url, kind);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, url);
    let schema = h.state().db.catalogs[&id]
        .list
        .as_ref()
        .and_then(|list| list.current.clone())
        .expect("the default schema");
    h.state_mut()
        .db
        .open_data(&id, &schema, "gate_people", None);
    wait_page(&mut h, "the first page");
    step_until(&mut h, "the table's keys", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.schemas.contains_key(&schema))
    });
    h.run_steps(3);
    assert_eq!(data(&h).page_rows(), 120);

    // 17.1 — WHERE typed with completion, ORDER BY from the header, pages
    // and Count.
    h.get_by_label("WHERE condition").click();
    h.run_steps(2);
    type_text(&mut h, "cit");
    assert!(h.query_by_label("city").is_some(), "the column is offered");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    type_text(&mut h, " = 'Recife'");
    assert_eq!(data(&h).filter, "city = 'Recife'");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    wait_page(&mut h, "the filtered page");
    assert_eq!(data(&h).page_rows(), 40);
    assert!((0..40).all(|row| shown(&h, row, "city") == "Recife"));
    click(&mut h, "Count Rows");
    step_until(&mut h, "the count", |h| {
        h.state().db.tabs.active_tab().unwrap().count.is_some()
            && !h.state().db.tabs.active_tab().unwrap().counting
    });
    assert_eq!(data(&h).count, Some(Ok(40)));
    assert!(h.query_by_label_contains("of 40").is_some());
    header_menu(&mut h, "name", "Sort Descending");
    wait_page(&mut h, "the sorted page");
    assert_eq!(shown(&h, 0, "name"), "P120");
    assert!(data(&h).order.ends_with("DESC"), "{}", data(&h).order);
    // Back to every row, in pages of 100.
    h.state_mut()
        .db
        .tabs
        .active_tab_mut()
        .unwrap()
        .filter
        .clear();
    h.get_by_label("WHERE condition").click();
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    wait_page(&mut h, "all rows");
    click(&mut h, "500 rows");
    click(&mut h, "100 rows");
    wait_page(&mut h, "pages of 100");
    assert_eq!(data(&h).page_rows(), 100);
    click(&mut h, "Next Page");
    wait_page(&mut h, "the second page");
    assert_eq!(data(&h).page_rows(), 20);
    assert!(h.query_by_label_contains("Rows 101–120").is_some());
    click(&mut h, "Previous Page");
    wait_page(&mut h, "the first page again");
    header_menu(&mut h, "id", "Sort Ascending");
    wait_page(&mut h, "by id");
    assert_eq!(shown(&h, 0, "id"), "1");

    // 17.2 — a cell typed in, previewed and submitted.
    click_cell(&mut h, 0, "name");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::F2);
    assert!(data(&h).editing.is_some(), "F2 edits the cell");
    retype(&mut h, "Ana");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(shown(&h, 0, "name"), "Ana");
    assert_eq!(data(&h).edits.count(), 1);
    click(&mut h, "Preview Pending Changes");
    assert!(
        h.query_by_label_contains("Pending changes (1)").is_some(),
        "the preview"
    );
    submit(&mut h);
    assert!(notice(&h).contains("1 change(s) saved"), "{}", notice(&h));
    assert_eq!(
        scalar(url, "SELECT name FROM gate_people WHERE id = 1"),
        "Ana"
    );

    // A new row: typed, Tab to the next column, Enter, Submit.
    click_cell(&mut h, 0, "name");
    keys(&mut h, egui::Modifiers::ALT, egui::Key::Insert);
    assert_eq!(data(&h).edits.new_rows(), 1);
    assert!(data(&h).editing.is_some(), "the new row's first cell");
    type_text(&mut h, "Zoe");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    type_text(&mut h, "Natal");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    submit(&mut h);
    assert!(notice(&h).contains("saved"), "{}", notice(&h));
    assert_eq!(
        scalar(url, "SELECT city FROM gate_people WHERE name = 'Zoe'"),
        "Natal"
    );
    assert_eq!(scalar(url, "SELECT COUNT(*) FROM gate_people"), "121");

    // A deleted row.
    click_cell(&mut h, 99, "name");
    let doomed = shown(&h, 99, "id");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Delete);
    submit(&mut h);
    assert_eq!(
        scalar(
            url,
            &format!("SELECT COUNT(*) FROM gate_people WHERE id = {doomed}")
        ),
        "0"
    );

    // Revert All drops the pending changes.
    edit_cell(&mut h, 1, "city", "Nowhere");
    assert_eq!(data(&h).edits.count(), 1);
    click(&mut h, "Revert All");
    assert!(data(&h).edits.is_empty());
    assert_ne!(
        scalar(url, "SELECT city FROM gate_people WHERE id = 2"),
        "Nowhere"
    );

    // A conflict: another session changed the row meanwhile.
    edit_cell(&mut h, 2, "city", "Mine");
    run_sql(
        url,
        &["UPDATE gate_people SET city = 'Theirs' WHERE id = 3".to_string()],
    );
    submit(&mut h);
    assert!(notice(&h).contains("conflict"), "{}", notice(&h));
    assert!(data(&h).edits.error.is_some(), "the row is pointed at");
    assert_eq!(
        scalar(url, "SELECT city FROM gate_people WHERE id = 3"),
        "Theirs"
    );
    click(&mut h, "Revert All");
    click(&mut h, "Reload Page");
    wait_page(&mut h, "the page again");
    assert_eq!(shown(&h, 2, "city"), "Theirs");

    // 17.3 — JSON edited in the value panel (formatted, then applied) and a
    // PNG previewed.
    click_cell(&mut h, 3, "info");
    keys(&mut h, egui::Modifiers::SHIFT, egui::Key::Enter);
    assert!(data(&h).value_open);
    assert!(h.query_by_label("Valid JSON").is_some());
    h.state_mut().db.tabs.active_tab_mut().unwrap().value_text =
        "{\"n\": 4, \"tags\": [\"a\", \"b\"]}".into();
    h.run_steps(2);
    click(&mut h, "Format JSON");
    assert!(
        data(&h).value_text.contains("\n  \"tags\""),
        "{}",
        data(&h).value_text
    );
    click(&mut h, "Apply");
    assert_eq!(data(&h).edits.count(), 1);
    submit(&mut h);
    assert!(notice(&h).contains("1 change(s) saved"), "{}", notice(&h));
    let stored = scalar(url, "SELECT info FROM gate_people WHERE id = 4");
    let json: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(json["tags"][1], "b", "{stored}");
    click_cell(&mut h, 1, "photo");
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("PNG image,").is_some(),
        "the image is recognized; panel {} shown {:?}",
        data(&h).value_open,
        shown(&h, 1, "photo")
    );
    keys(&mut h, egui::Modifiers::SHIFT, egui::Key::Enter);

    // 17.4 — Copy As and pasted rows.
    click_cell(&mut h, 0, "name");
    cell_menu(&mut h, 0, "name", "Copy As");
    click(&mut h, "CSV");
    assert!(notice(&h).contains("Copied as CSV"), "{}", notice(&h));
    click_cell(&mut h, 0, "name");
    h.event(egui::Event::Paste(
        "name\tcity\nPaste 1\tRecife\nPaste 2\tNatal".into(),
    ));
    h.run_steps(3);
    assert_eq!(data(&h).edits.new_rows(), 2, "{}", notice(&h));
    submit(&mut h);
    assert_eq!(
        scalar(
            url,
            "SELECT COUNT(*) FROM gate_people WHERE name LIKE 'Paste %'"
        ),
        "2"
    );

    // Foreign keys both ways.
    cell_menu(&mut h, 0, "id", "Rows Referencing This");
    click_starting(&mut h, "gate_pets (owner_id)");
    wait_page(&mut h, "the referencing pets");
    assert_eq!(data(&h).table, "gate_pets");
    assert_eq!(data(&h).page_rows(), 2, "pets of person 1");
    step_until(&mut h, "the pets' keys", |h| {
        h.state()
            .db
            .tabs
            .active_tab()
            .is_some_and(|tab| tab.geometry.is_some())
    });
    h.run_steps(3);
    cell_menu(&mut h, 0, "owner_id", "Go to Referenced Row (gate_people)");
    wait_page(&mut h, "the referenced person");
    assert_eq!(data(&h).table, "gate_people");
    assert_eq!(data(&h).page_rows(), 1);
    assert_eq!(shown(&h, 0, "id"), "1");

    // Closing with a pending change asks first.
    edit_cell(&mut h, 0, "city", "Unsaved");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::F4);
    assert!(data(&h).confirm_close, "the question");
    click(&mut h, "Discard and Close");
    assert!(h
        .state()
        .db
        .tabs
        .tabs
        .iter()
        .all(|tab| !(tab.table == "gate_people" && tab.filter.is_empty())));
    assert_ne!(
        scalar(url, "SELECT city FROM gate_people WHERE id = 1"),
        "Unsaved"
    );

    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(unnamed.is_empty(), "controls without a name: {unnamed:#?}");
    run_sql(
        url,
        &[
            "DROP TABLE gate_pets".to_string(),
            "DROP TABLE gate_people".to_string(),
        ],
    );
}

/// A data source for `url` with its explorer connected.
fn connect(h: &mut Harness<'static, PhpIdeApp>, root: &Path, url: &str) -> String {
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    app.tw.set_visible(ToolWindow::Database, true);
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new("data gate", driver);
    let password = source.apply_url(url, root).unwrap();
    source.color = Some(SourceColor::Green);
    let id = source.id.clone();
    app.db
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    app.db.connect(&id);
    app.db.tree.expanded.insert(Node::Source(id.clone()));
    step_until(h, "the explorer", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.list.is_some() && c.loading.is_empty())
    });
    id
}

#[test]
fn gate_data_editor_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("gate.db").display());
    data_gate(&url);
}

#[test]
fn gate_data_editor_postgres() {
    let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; the PostgreSQL data editor gate did not run");
        return;
    };
    data_gate(&url);
}

#[test]
fn gate_data_editor_mysql() {
    let Ok(url) = std::env::var("PHPIDE_TEST_MYSQL_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_MYSQL_URL missing; the MySQL data editor gate did not run");
        return;
    };
    data_gate(&url);
}

#[test]
fn gate_data_editor_sqlserver() {
    let Ok(url) = std::env::var("PHPIDE_TEST_SQLSERVER_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_SQLSERVER_URL missing; the SQL Server data editor gate did not run"
        );
        return;
    };
    data_gate(&url);
}

#[test]
fn gate_data_editor_mariadb() {
    let Ok(url) = std::env::var("PHPIDE_TEST_MARIADB_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_MARIADB_URL missing; the MariaDB data editor gate did not run"
        );
        return;
    };
    data_gate(&url);
}

// ---------------------------------------------------------------------------
// Review images and the million-row measurement.

/// Review images of the data editor (`target/snapshots/data-editor-*.png`),
/// on SQLite: `cargo test -p phpide-ui -- --ignored data_editor_screenshots`.
#[test]
#[ignore = "writes review images"]
fn data_editor_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("shots.db").display());
    setup(&url, DriverKind::Sqlite);
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url);
    h.state_mut().db.open_data(&id, "main", "gate_people", None);
    wait_page(&mut h, "the first page");
    step_until(&mut h, "the table's keys", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.schemas.contains_key("main"))
    });
    h.run_steps(3);
    let themes = [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ];
    let shoot = |h: &mut Harness<'static, PhpIdeApp>, theme: ThemeId, name: &str| {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.state_mut().editors.clear_layouts();
        h.run_steps(3);
        h.state_mut().editors.clear_layouts();
        if let Some(tab) = h.state_mut().db.tabs.active_tab_mut() {
            tab.forget_textures();
        }
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("data-editor-{name}.png")));
    };
    // Pending changes of every kind: a changed cell, a new row, a deleted
    // row.
    edit_cell(&mut h, 116, "city", "Fortaleza");
    click_cell(&mut h, 114, "name");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Delete);
    click_cell(&mut h, 118, "name");
    keys(&mut h, egui::Modifiers::ALT, egui::Key::Insert);
    type_text(&mut h, "Zoe");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Tab);
    type_text(&mut h, "Natal");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("pending-{label}"));
    }
    click(&mut h, "Preview Pending Changes");
    shoot(&mut h, ThemeId::Dark, "preview-dark");
    shoot(&mut h, ThemeId::Light, "preview-light");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Escape);
    click(&mut h, "Revert All");
    // The value panel: JSON, then an image.
    click_cell(&mut h, 3, "info");
    keys(&mut h, egui::Modifiers::SHIFT, egui::Key::Enter);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("json-{label}"));
    }
    click_cell(&mut h, 1, "photo");
    h.run_steps(3);
    shoot(&mut h, ThemeId::Dark, "image-dark");
    // The cell menu.
    keys(&mut h, egui::Modifiers::SHIFT, egui::Key::Enter);
    click_cell(&mut h, 0, "id");
    let rect = {
        let tab = data(&h);
        tab.geometry.as_ref().unwrap().cell_rect(0, 0).unwrap()
    };
    click_at(&mut h, rect.center(), egui::PointerButton::Secondary);
    shoot(&mut h, ThemeId::Dark, "menu-dark");
    h.state_mut().db.shutdown();
}

/// Steps until `done`, timing every frame: (total, slowest frame).
fn timed_until(
    h: &mut Harness<'static, PhpIdeApp>,
    what: &str,
    mut done: impl FnMut(&Harness<'static, PhpIdeApp>) -> bool,
) -> (std::time::Duration, std::time::Duration) {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut worst = Duration::ZERO;
    loop {
        let frame = Instant::now();
        h.step();
        worst = worst.max(frame.elapsed());
        if done(h) {
            return (start.elapsed(), worst);
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn loaded(h: &Harness<'static, PhpIdeApp>) -> bool {
    h.state()
        .db
        .tabs
        .active_tab()
        .is_some_and(|tab| !tab.loading && tab.data.is_some())
}

/// A table of a million rows on one server: opened, sorted, counted, paged
/// to the end and scrolled, with the slowest frame of each step.
fn million_rows(url: &str, name: &str) {
    use std::time::{Duration, Instant};
    let kind = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let (create, label) = match kind {
        DriverKind::PostgreSql => (
            "CREATE TABLE gate_big (id INTEGER PRIMARY KEY, label VARCHAR(40), amount NUMERIC(10,2))",
            "'row ' || n",
        ),
        DriverKind::MySql => (
            "CREATE TABLE gate_big (id INT PRIMARY KEY, label VARCHAR(40), amount DECIMAL(10,2))",
            "CONCAT('row ', n)",
        ),
        _ => (
            "CREATE TABLE gate_big (id INTEGER PRIMARY KEY, label VARCHAR(40), amount NUMERIC)",
            "'row ' || n",
        ),
    };
    let digit = "(SELECT 0 AS x UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 \
                 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 \
                 UNION ALL SELECT 8 UNION ALL SELECT 9)";
    let filled = Instant::now();
    run_sql(
        url,
        &[
            "DROP TABLE IF EXISTS gate_big".to_string(),
            create.to_string(),
            format!(
                "INSERT INTO gate_big (id, label, amount) \
                 SELECT n + 1, {label}, (n % 1000) / 10.0 FROM (\
                 SELECT a.x + 10 * b.x + 100 * c.x + 1000 * d.x + 10000 * e.x + 100000 * f.x AS n \
                 FROM {digit} a CROSS JOIN {digit} b CROSS JOIN {digit} c \
                 CROSS JOIN {digit} d CROSS JOIN {digit} e CROSS JOIN {digit} f) numbers"
            ),
        ],
    );
    let filled = filled.elapsed();
    assert_eq!(scalar(url, "SELECT COUNT(*) FROM gate_big"), "1000000");

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, url);
    let schema = h.state().db.catalogs[&id]
        .list
        .as_ref()
        .and_then(|list| list.current.clone())
        .expect("the default schema");
    let mut report = vec![format!("{name}: table filled in {filled:.1?}")];
    let mut note = |what: &str, (total, worst): (Duration, Duration)| {
        report.push(format!("{what}: {total:.1?}, slowest frame {worst:.1?}"));
        worst
    };
    let mut worst = Duration::ZERO;

    h.state_mut().db.open_data(&id, &schema, "gate_big", None);
    worst = worst.max(note(
        "open (500 rows)",
        timed_until(&mut h, "the first page", loaded),
    ));
    click(&mut h, "500 rows");
    click(&mut h, "5000 rows");
    worst = worst.max(note(
        "pages of 5000",
        timed_until(&mut h, "5000 rows", loaded),
    ));
    assert_eq!(data(&h).page_rows(), 5000);
    click(&mut h, "Count Rows");
    worst = worst.max(note(
        "count",
        timed_until(&mut h, "the count", |h| {
            let tab = h.state().db.tabs.active_tab().unwrap();
            !tab.counting && tab.count.is_some()
        }),
    ));
    assert_eq!(data(&h).count, Some(Ok(1_000_000)));
    // Sorted by a column without an index: the server sorts a million rows.
    h.run_steps(2);
    header_menu(&mut h, "label", "Sort Descending");
    worst = worst.max(note(
        "sort without an index",
        timed_until(&mut h, "the sort", loaded),
    ));
    assert_eq!(shown(&h, 0, "label"), "row 999999");
    // The last page.
    {
        let db = &mut h.state_mut().db;
        let index = db
            .tabs
            .tabs
            .iter()
            .position(|tab| tab.table == "gate_big")
            .unwrap();
        db.tabs.tabs[index].page = 199;
        db.request_page(index);
    }
    worst = worst.max(note(
        "last page",
        timed_until(&mut h, "the last page", loaded),
    ));
    assert_eq!(data(&h).page_rows(), 5000);

    // Scrolling the 5000 rows: the wheel, then a jump to the end.
    h.run_steps(3);
    let body = data(&h).geometry.as_ref().unwrap().body;
    h.event(egui::Event::PointerMoved(body.center()));
    let mut frames = Vec::new();
    for _ in 0..300 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -6.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
        });
        let frame = Instant::now();
        h.step();
        frames.push(frame.elapsed());
    }
    let top = data(&h).grid.top_row();
    assert!(top > 500.0, "the wheel scrolled: {top}");
    h.state_mut()
        .db
        .tabs
        .active_tab_mut()
        .unwrap()
        .grid
        .scroll_to_top_row(1e9);
    for _ in 0..30 {
        let frame = Instant::now();
        h.step();
        frames.push(frame.elapsed());
    }
    frames.sort();
    let median = frames[frames.len() / 2];
    let p95 = frames[frames.len() * 95 / 100];
    let slowest = *frames.last().unwrap();
    report.push(format!(
        "scroll ({} frames): median {median:.2?}, p95 {p95:.2?}, slowest {slowest:.2?}",
        frames.len()
    ));
    worst = worst.max(slowest);
    eprintln!(
        "MEASURE data editor, a million rows\n  {}",
        report.join("\n  ")
    );
    // No frame waits for the server; a debug build is several times slower.
    let limit = if cfg!(debug_assertions) {
        Duration::from_millis(200)
    } else {
        Duration::from_millis(50)
    };
    assert!(worst < limit, "a frame took {worst:?}: {report:#?}");
    h.state_mut().db.shutdown();
    run_sql(url, &["DROP TABLE gate_big".to_string()]);
}

/// Phase 17's measurement, on SQLite and on the servers of
/// `scripts/db-test-servers.sh` that are set:
/// `cargo test -p phpide-ui --release -- --ignored data_editor_million_rows --nocapture`.
#[test]
#[ignore = "measurement: fills a table of a million rows"]
fn data_editor_million_rows() {
    let dir = tempfile::tempdir().unwrap();
    million_rows(
        &format!("sqlite://{}", dir.path().join("big.db").display()),
        "SQLite",
    );
    for (var, name) in [
        ("PHPIDE_TEST_POSTGRES_URL", "PostgreSQL"),
        ("PHPIDE_TEST_MYSQL_URL", "MySQL"),
        ("PHPIDE_TEST_MARIADB_URL", "MariaDB"),
    ] {
        match std::env::var(var) {
            Ok(url) => million_rows(&url, name),
            Err(_) => eprintln!("BLOCKED: {var} missing; not measured there"),
        }
    }
}
