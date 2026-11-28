//! Controller tests: connect, catalog, data tabs, DDL and drop against
//! SQLite (always) and PostgreSQL/MySQL (with `PHPIDE_TEST_*_URL`); the
//! keyring in the background, format 1 migration, `.env` and the cache.

use std::time::{Duration, Instant};

use phpide_db::secrets::SessionOnly;
use phpide_db::{DbSession, QueryOptions};

use super::explorer::{self, Node, ObjectKind};
use super::*;

fn wait_for(state: &mut DatabaseState, what: &str, ready: impl Fn(&DatabaseState) -> bool) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        state.poll();
        if ready(state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout waiting for {what}; status: {}", state.status);
}

fn run(session: &mut dyn DbSession, statements: &[&str]) {
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

fn state(root: &Path) -> DatabaseState {
    let mut state = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    wait_for(&mut state, "the keyring", |s| s.secrets_backend.is_some());
    state
}

fn labels(state: &DatabaseState) -> Vec<String> {
    explorer::rows(state)
        .into_iter()
        .map(|row| format!("{}{}", "  ".repeat(row.depth), row.label))
        .collect()
}

/// Connect, read, open data, DDL and drop through the controller.
fn controller_flow(state: &mut DatabaseState, id: &str, schema: &str) {
    state.connect(id);
    state.tree.expanded.insert(Node::Source(id.to_string()));
    wait_for(state, "the schema", |s| {
        s.catalogs.get(id).is_some_and(|c| {
            c.schemas
                .get(schema)
                .is_some_and(|s| s.table("phpide_gate_child").is_some())
        })
    });
    assert!(state.is_connected(id));
    let catalog = &state.catalogs[id].schemas[schema];
    let child = catalog.table("phpide_gate_child").unwrap();
    assert_eq!(child.foreign_keys[0].referenced_table, "phpide_gate_parent");

    // The tree shows the default schema opened and the tables group.
    let tables = Node::Group(id.to_string(), schema.to_string(), explorer::Group::Tables);
    state.tree.expanded.insert(tables);
    let shown = labels(state);
    assert!(shown.iter().any(|l| l.trim() == schema), "{shown:#?}");
    assert!(
        shown.iter().any(|l| l.trim() == "phpide_gate_child"),
        "{shown:#?}"
    );

    // Open Data.
    state.open_data(id, schema, "phpide_gate_child", None);
    wait_for(state, "the data page", |s| {
        s.tabs.active_tab().is_some_and(|tab| tab.data.is_some())
    });
    let page = state.tabs.active_tab().unwrap().data.clone().unwrap();
    assert_eq!(page.rows.len(), 2);
    assert!(page.columns.iter().any(|c| c == "label"));

    // Generate DDL opens a file with the CREATE TABLE.
    let node = Node::Object(
        id.into(),
        schema.into(),
        ObjectKind::Table,
        "phpide_gate_child".into(),
    );
    let (_, _, object) = explorer::object_ref(state, &node).unwrap();
    state.generate_ddl(id, schema, object);
    wait_for(state, "the DDL", |s| !s.open_requests.is_empty());
    let path = state.take_open_requests().remove(0);
    let ddl = std::fs::read_to_string(&path).unwrap();
    assert!(ddl.to_uppercase().contains("CREATE TABLE"), "{ddl}");
    assert!(ddl.contains("phpide_gate_child"), "{ddl}");

    // Drop, then the schema is read again without the table.
    let request = explorer::drop_request(state, &node).unwrap();
    assert!(request.sql.starts_with("DROP TABLE"), "{}", request.sql);
    state.drop_object(request);
    wait_for(state, "the drop", |s| {
        s.catalogs[id].schemas[schema]
            .table("phpide_gate_child")
            .is_none()
            && !s.catalogs[id].loading.contains(schema)
    });
}

#[test]
fn sqlite_connect_browse_data_ddl_and_drop() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("app.db");
    let url = format!("sqlite://{}", file.display());
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    run(
        &mut *setup,
        &[
            "CREATE TABLE phpide_gate_parent (id INTEGER PRIMARY KEY, name TEXT)",
            "CREATE TABLE phpide_gate_child (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES phpide_gate_parent(id), label TEXT)",
            "INSERT INTO phpide_gate_parent VALUES (1, 'a')",
            "INSERT INTO phpide_gate_child VALUES (1, 1, 'x'), (2, 1, NULL)",
        ],
    );
    drop(setup);
    let mut state = state(dir.path());
    let mut source = DataSource::new("app", DriverKind::Sqlite);
    source.database = "app.db".into();
    let id = source.id.clone();
    state.save_source(source, PasswordChange::Keep).unwrap();
    let saved = std::fs::read_to_string(dir.path().join(".phpide/datasources.json")).unwrap();
    assert!(saved.contains("\"database\": \"app.db\""), "{saved}");

    // Test Connection runs in the background.
    let test = state.start_test(state.source(&id).unwrap().clone(), None);
    wait_for(&mut state, "the test", |s| s.test_result(test).is_some());
    let result = state.test_result(test).unwrap().clone().unwrap();
    assert!(result.starts_with("SQLite 3."), "{result}");

    controller_flow(&mut state, &id, "main");

    // A read-only data source refuses drops.
    let mut source = state.source(&id).unwrap().clone();
    source.read_only = true;
    state.save_source(source, PasswordChange::Keep).unwrap();
    let node = Node::Object(
        id.clone(),
        "main".into(),
        ObjectKind::Table,
        "phpide_gate_parent".into(),
    );
    let request = explorer::drop_request(&state, &node).unwrap();
    state.drop_object(request);
    assert!(state.status.contains("read-only"), "{}", state.status);

    // The catalog was cached: a new window shows it before connecting.
    state.shutdown();
    let mut again = DatabaseState::with_secret_store(dir.path(), Box::<SessionOnly>::default());
    wait_for(&mut again, "the cached catalog", |s| {
        s.catalogs.get(&id).is_some_and(|c| {
            c.schemas
                .get("main")
                .is_some_and(|s| s.table("phpide_gate_parent").is_some())
        })
    });
    assert!(!again.is_connected(&id));
}

#[test]
fn a_failed_connection_reports_and_can_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = state(dir.path());
    let mut source = DataSource::new("down", DriverKind::PostgreSql);
    source.host = "127.0.0.1".into();
    source.port = Some(1);
    source.database = "x".into();
    let id = source.id.clone();
    state.save_source(source, PasswordChange::Keep).unwrap();
    state.open_data(&id, "public", "t", None);
    wait_for(&mut state, "the failure", |s| {
        matches!(s.link(&id), Some(Link::Failed(_)))
    });
    assert!(state.tabs.active_tab().unwrap().error.is_some());
    let shown = labels(&state);
    assert!(shown.iter().any(|l| l.contains("down")), "{shown:?}");
    // Connecting again starts over.
    state.connect(&id);
    assert_eq!(state.link(&id), Some(&Link::Connecting));
}

#[test]
fn format_1_credentials_are_migrated_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".phpide")).unwrap();
    std::fs::write(
        dir.path().join(".phpide/datasources.json"),
        r#"[{"id": "ds-1", "name": "pg", "driver": "postgresql", "url": "postgresql://db/app", "secret_ref": "old-key"}]"#,
    )
    .unwrap();
    let mut secrets = SessionOnly::default();
    secrets.set("old-key", "ana:secret").unwrap();
    let mut state = DatabaseState::with_secret_store(dir.path(), Box::new(secrets));
    wait_for(&mut state, "the migration", |s| {
        s.source("ds-1").is_some_and(|source| source.user == "ana")
    });
    let guard = state.secrets.lock().unwrap();
    let store = guard.as_ref().unwrap();
    assert_eq!(
        store.get(&password_key("ds-1")).unwrap().as_deref(),
        Some("secret")
    );
    assert_eq!(store.get("old-key").unwrap(), None);
}

#[test]
fn env_offer_becomes_a_data_source() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".env"),
        "DB_CONNECTION=mysql\nDB_HOST=db.local\nDB_DATABASE=shop\nDB_USERNAME=shop\nDB_PASSWORD=s3cret\n",
    )
    .unwrap();
    let mut state = state(dir.path());
    wait_for(&mut state, "the .env offer", |s| !s.detected.is_empty());
    let detected = state.detected[0].clone();
    assert_eq!(detected.source.database, "shop");
    let dialog = dialog::SourceDialog::from_detected(detected.clone());
    assert_eq!(dialog.password, "s3cret");
    state
        .save_source(
            dialog.source.clone(),
            PasswordChange::Set(dialog.password.clone()),
        )
        .unwrap();
    assert!(state.detected.is_empty(), "the offer goes away once added");
    wait_for(&mut state, "the password", |s| {
        s.secrets.lock().unwrap().as_ref().is_some_and(|store| {
            store
                .get(&password_key(&detected.source.id))
                .unwrap()
                .is_some()
        })
    });
    let shared = std::fs::read_to_string(dir.path().join(".phpide/datasources.json")).unwrap();
    assert!(
        !shared.contains("s3cret") && !shared.contains("\"user\""),
        "{shared}"
    );
    // Not offered again in a new window.
    let mut again = DatabaseState::with_secret_store(dir.path(), Box::<SessionOnly>::default());
    wait_for(&mut again, "the keyring", |s| s.secrets_backend.is_some());
    std::thread::sleep(Duration::from_millis(100));
    again.poll();
    assert!(again.detected.is_empty());
}

fn remote_flow(variable: &str, schema_of: impl Fn(&str) -> String) {
    let Ok(url) = std::env::var(variable) else {
        eprintln!(
            "BLOCKED: {variable} missing; the Database controller was not checked against it"
        );
        return;
    };
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    run(
        &mut *setup,
        &[
            "DROP TABLE IF EXISTS phpide_gate_child",
            "DROP TABLE IF EXISTS phpide_gate_parent",
            "CREATE TABLE phpide_gate_parent (id INTEGER PRIMARY KEY, name VARCHAR(20))",
            // MySQL ignores an inline REFERENCES; the table-level clause works everywhere.
            "CREATE TABLE phpide_gate_child (id INTEGER PRIMARY KEY, parent_id INTEGER, label VARCHAR(20), \
             FOREIGN KEY (parent_id) REFERENCES phpide_gate_parent(id))",
            "INSERT INTO phpide_gate_parent VALUES (1, 'a')",
            "INSERT INTO phpide_gate_child VALUES (1, 1, 'x'), (2, 1, NULL)",
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let mut state = state(dir.path());
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new("remote", driver);
    let password = source.apply_url(&url, dir.path()).unwrap();
    let id = source.id.clone();
    let schema = schema_of(&source.database);
    state
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    let shared = std::fs::read_to_string(dir.path().join(".phpide/datasources.json")).unwrap();
    assert!(!shared.contains('@'), "{shared}");
    controller_flow(&mut state, &id, &schema);
    state.shutdown();
    run(&mut *setup, &["DROP TABLE phpide_gate_parent"]);
}

#[test]
fn postgres_controller_flow_when_configured() {
    remote_flow("PHPIDE_TEST_POSTGRES_URL", |_| "public".to_string());
}

#[test]
fn mysql_controller_flow_when_configured() {
    remote_flow("PHPIDE_TEST_MYSQL_URL", |database| database.to_string());
}

#[test]
fn mariadb_flow_when_configured() {
    remote_flow("PHPIDE_TEST_MARIADB_URL", |database| database.to_string());
}
