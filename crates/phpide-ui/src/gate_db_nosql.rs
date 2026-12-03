//! Gate of Phase 22 — Redis and MongoDB — through the window, against the
//! servers of `scripts/db-test-servers.sh`:
//!
//! - Redis: databases and keys in the explorer (grouped by `:`, with Load
//!   more), a list edited in its tab, a string saved (its TTL kept), a TTL
//!   set, the console, rename, delete and a new key from the explorer, and
//!   the keys exported as JSON and imported back.
//! - MongoDB: databases, collections, views and indexes in the explorer; a
//!   collection's find with a filter, its count and its plan (the index
//!   used), a document edited (its number types kept), inserted and
//!   deleted; a pipeline; the console; the collection exported and imported
//!   back; a collection created and dropped.

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::database::{
    DatabaseState, ExplorerAction, Node, NosqlAction, NosqlView, PasswordChange,
};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use phpide_db::datasource::DataSource;
use phpide_db::nosql::mongo::{self, bson::doc};
use phpide_db::nosql::redis::{self as rds, KeyType};
use phpide_db::secrets::SessionOnly;
use phpide_db::DriverKind;

/// The database the Redis gate owns.
const REDIS_DB: i64 = 7;
const MONGO_DB: &str = "phpide_gate_nosql";

/// The gates and the screenshots share those databases: one at a time.
fn exclusive() -> std::sync::MutexGuard<'static, ()> {
    static SERVERS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERVERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn connect(h: &mut Harness<'static, PhpIdeApp>, root: &Path, url: &str, name: &str) -> String {
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    app.tw.set_visible(ToolWindow::Database, true);
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new(name, driver);
    let password = source.apply_url(url, root).unwrap();
    let id = source.id.clone();
    app.db
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    app.db.connect(&id);
    app.db.tree.expanded.insert(Node::Source(id.clone()));
    step_until(h, "the databases", |h| {
        h.state().db.nosql_catalog(&id).is_some_and(|catalog| {
            (catalog.redis.is_some() || catalog.mongo.is_some()) && catalog.loading.is_empty()
        })
    });
    id
}

/// A row of the tree with this label is shown (other text may match too).
fn shown(h: &Harness<'static, PhpIdeApp>, label: &str) -> bool {
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, label)
        .next()
        .is_some()
}

fn act(h: &mut Harness<'static, PhpIdeApp>, action: ExplorerAction) {
    let ctx = h.ctx.clone();
    crate::database::apply_explorer(h.state_mut(), &ctx, action);
    h.run_steps(3);
}

fn nosql(h: &mut Harness<'static, PhpIdeApp>, action: NosqlAction) {
    act(h, ExplorerAction::Nosql(action));
}

fn click(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no {label}"))
        .click();
    h.run_steps(3);
}

/// Replaces the text of the field labelled `label`.
fn type_into(h: &mut Harness<'static, PhpIdeApp>, label: &str, text: &str) {
    click(h, label);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.event(egui::Event::Text(text.to_string()));
    h.run_steps(3);
}

/// The active tab's Redis or MongoDB view.
fn view<'a>(h: &'a Harness<'static, PhpIdeApp>) -> &'a NosqlView {
    &h.state()
        .db
        .tabs
        .active_tab()
        .and_then(|tab| tab.nosql.as_deref())
        .expect("a NoSQL tab")
        .view
}

fn idle(h: &Harness<'static, PhpIdeApp>) -> bool {
    h.state()
        .db
        .tabs
        .active_tab()
        .and_then(|tab| tab.nosql.as_deref())
        .is_some_and(|tab| tab.pending == 0)
}

fn notice(h: &Harness<'static, PhpIdeApp>) -> Option<(bool, String)> {
    h.state()
        .db
        .tabs
        .active_tab()
        .and_then(|tab| tab.nosql.as_deref())
        .and_then(|tab| tab.notice.clone())
}

fn keys(h: &Harness<'static, PhpIdeApp>, id: &str) -> Vec<Vec<u8>> {
    h.state()
        .db
        .nosql_catalog(id)
        .and_then(|catalog| catalog.keys.get(&REDIS_DB))
        .map(|list| list.keys.clone())
        .unwrap_or_default()
}

fn keys_idle(h: &Harness<'static, PhpIdeApp>, id: &str) -> bool {
    h.state().db.nosql_catalog(id).is_some_and(|catalog| {
        catalog.loading.is_empty()
            && catalog
                .keys
                .get(&REDIS_DB)
                .is_some_and(|list| !list.loading)
    })
}

fn redis_url(base: &str) -> String {
    let (head, _) = base.rsplit_once('/').unwrap();
    format!("{head}/{REDIS_DB}")
}

fn seed_redis(url: &str) -> rds::RedisSession {
    let mut session = rds::connect(url).unwrap();
    for line in [
        "FLUSHDB",
        "HSET user:1 name Ana city Recife",
        "HSET user:2 name Bia city Natal",
        "SET session:abc hello EX 600",
        "RPUSH queue a b c",
        "SADD tags x y",
        "ZADD rank 1 low 9 high",
        "XADD events * kind login",
        "SET plain value",
    ] {
        let (reply, _) = session.command(REDIS_DB, line, false).unwrap();
        assert!(!reply.starts_with("(error)"), "{line}: {reply}");
    }
    session
}

fn redis_gate(base: &str) {
    let _servers = exclusive();
    let url = redis_url(base);
    let mut direct = seed_redis(&url);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url, "redis gate");
    let db = REDIS_DB.to_string();

    // The explorer: the database, its keys grouped by ':'.
    assert!(shown(&h, &format!("db{REDIS_DB}")));
    act(
        &mut h,
        ExplorerAction::Toggle(Node::NosqlDb(id.clone(), db.clone())),
    );
    step_until(&mut h, "the keys", |h| {
        keys_idle(h, &id) && keys(h, &id).len() == 8
    });
    act(
        &mut h,
        ExplorerAction::Toggle(Node::KeyFolder(id.clone(), db.clone(), b"user:".to_vec())),
    );
    assert!(shown(&h, "user"), "the user: folder");
    assert!(shown(&h, "1"), "user:1 under it");
    assert!(shown(&h, "queue"));

    // A list: a new item added in its tab.
    nosql(
        &mut h,
        NosqlAction::Open(Node::Key(id.clone(), db.clone(), b"queue".to_vec())),
    );
    step_until(&mut h, "the list", |h| {
        idle(h) && matches!(view(h), NosqlView::Key(view) if view.rows.len() == 3)
    });
    type_into(&mut h, "New Value", "d");
    click(&mut h, "Add");
    step_until(&mut h, "the new item", |h| {
        idle(h) && matches!(view(h), NosqlView::Key(view) if view.rows.len() == 4)
    });
    assert_eq!(
        direct
            .command(REDIS_DB, "LRANGE queue 0 -1", false)
            .unwrap()
            .0,
        "1) \"a\"\n2) \"b\"\n3) \"c\"\n4) \"d\""
    );

    // A long string: its start, then the whole on demand (L-12).
    direct
        .create(
            REDIS_DB,
            b"blob",
            &rds::Edit::SetString(vec![b'q'; rds::STRING_LIMIT + 5]),
        )
        .unwrap();
    nosql(
        &mut h,
        NosqlAction::Open(Node::Key(id.clone(), db.clone(), b"blob".to_vec())),
    );
    step_until(&mut h, "the start of the string", |h| {
        idle(h) && matches!(view(h), NosqlView::Key(view) if view.truncated)
    });
    click(&mut h, "Load Whole Value");
    step_until(&mut h, "the whole string", |h| {
        idle(h)
            && matches!(view(h), NosqlView::Key(view)
                if !view.truncated && view.text.len() == rds::STRING_LIMIT + 5)
    });
    direct.command(REDIS_DB, "DEL blob", false).unwrap();
    h.state_mut().db.tabs.active = None;

    // A string saved: its expiry stays.
    nosql(
        &mut h,
        NosqlAction::Open(Node::Key(id.clone(), db.clone(), b"session:abc".to_vec())),
    );
    step_until(&mut h, "the string", |h| {
        idle(h) && matches!(view(h), NosqlView::Key(view) if view.text == "hello")
    });
    if let Some(NosqlView::Key(view)) = h
        .state_mut()
        .db
        .tabs
        .active_tab_mut()
        .and_then(|tab| tab.nosql.as_deref_mut())
        .map(|tab| &mut tab.view)
    {
        view.text = "bye \\xff".into();
    }
    h.run_steps(2);
    click(&mut h, "Save");
    step_until(&mut h, "the save", |h| {
        idle(h) && notice(h) == Some((false, "Saved".into()))
    });
    assert_eq!(
        direct
            .command(REDIS_DB, "GET session:abc", false)
            .unwrap()
            .0,
        "\"bye \\xff\""
    );
    let info = direct.key_info(REDIS_DB, b"session:abc").unwrap().unwrap();
    assert!(info.ttl_ms.is_some(), "the expiry is kept");
    type_into(&mut h, "TTL", "90");
    click(&mut h, "Set TTL");
    step_until(&mut h, "the TTL", |h| {
        idle(h)
            && matches!(view(h), NosqlView::Key(view) if view.info.as_ref().and_then(|i| i.ttl_ms).is_some_and(|ms| ms <= 90_000))
    });

    // The console.
    nosql(&mut h, NosqlAction::Console(id.clone(), db.clone()));
    h.run_steps(3);
    h.event(egui::Event::Text("HGET user:1 city".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    step_until(&mut h, "the answer", |h| {
        idle(h) && matches!(view(h), NosqlView::Console(view) if !view.entries.is_empty())
    });
    match view(&h) {
        NosqlView::Console(view) => {
            assert_eq!(view.entries[0].input, "HGET user:1 city");
            assert_eq!(view.entries[0].output, "\"Recife\"");
        }
        _ => unreachable!(),
    }
    // A stream (L-13): SUBSCRIBE shows what is published, other commands
    // still run, Stop ends it.
    h.event(egui::Event::Text("SUBSCRIBE gate-news".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    let streaming = |h: &Harness<'static, PhpIdeApp>, part: &str| {
        matches!(view(h), NosqlView::Console(view)
            if view.live.is_some()
                && view.entries.iter().any(|entry| entry.stream && entry.output.contains(part)))
    };
    step_until(&mut h, "the subscription", |h| streaming(h, "(integer) 1"));
    direct
        .command(REDIS_DB, "PUBLISH gate-news hello", false)
        .unwrap();
    step_until(&mut h, "the message", |h| streaming(h, "\"hello\""));
    h.event(egui::Event::Text("PING".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    step_until(&mut h, "an answer while streaming", |h| {
        idle(h)
            && matches!(view(h), NosqlView::Console(view)
                if view.entries.last().is_some_and(|entry| entry.output == "PONG"))
    });
    click(&mut h, "Stop");
    step_until(&mut h, "the stop", |h| {
        matches!(view(h), NosqlView::Console(view)
            if view.live.is_none() && view.entries.iter().any(|entry| entry.output.ends_with("(stopped)")))
    });
    h.state_mut().db.tabs.active = None;

    // Rename, delete and a new key, from the explorer.
    nosql(
        &mut h,
        NosqlAction::Rename(id.clone(), db.clone(), b"tags".to_vec()),
    );
    type_into(&mut h, "New name", "labels");
    click(&mut h, "Rename");
    step_until(&mut h, "the rename", |h| {
        keys_idle(h, &id) && keys(h, &id).contains(&b"labels".to_vec())
    });
    assert!(!keys(&h, &id).contains(&b"tags".to_vec()));
    nosql(
        &mut h,
        NosqlAction::AskDelete(Node::Key(id.clone(), db.clone(), b"labels".to_vec())),
    );
    click(&mut h, "Delete");
    step_until(&mut h, "the delete", |h| {
        keys_idle(h, &id) && !keys(h, &id).contains(&b"labels".to_vec())
    });
    nosql(&mut h, NosqlAction::NewKey(id.clone(), db.clone()));
    type_into(&mut h, "Key", "fresh");
    type_into(&mut h, "Value", "new value");
    click(&mut h, "Create");
    step_until(&mut h, "the new key", |h| {
        idle(h)
            && matches!(view(h), NosqlView::Key(view) if view.text == "new value")
            && keys(h, &id).contains(&b"fresh".to_vec())
    });
    assert_eq!(
        h.state().db.tabs.active_tab().map(|tab| tab.title.clone()),
        Some("fresh [redis gate]".into())
    );
    h.state_mut().db.tabs.active = None;

    // Every key as JSON, and back.
    let count = keys(&h, &id).len();
    nosql(
        &mut h,
        NosqlAction::Export(Node::NosqlDb(id.clone(), db.clone())),
    );
    type_into(&mut h, "File", "keys.json");
    click(&mut h, "Export");
    step_until(&mut h, "the export", |h| {
        match h.state().db.transfer.as_ref() {
            Some(crate::database::TransferDialog::NosqlExport(dialog)) => dialog.outcome.is_some(),
            _ => false,
        }
    });
    let exported: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(root.join("keys.json")).unwrap()).unwrap();
    assert_eq!(exported.len(), count);
    click(&mut h, "Close");
    direct.command(REDIS_DB, "FLUSHDB", false).unwrap();
    nosql(
        &mut h,
        NosqlAction::Import(Node::NosqlDb(id.clone(), db.clone())),
    );
    type_into(&mut h, "File", "keys.json");
    click(&mut h, "Import");
    step_until(&mut h, "the import", |h| {
        match h.state().db.transfer.as_ref() {
            Some(crate::database::TransferDialog::NosqlImport(dialog)) => dialog.outcome.is_some(),
            _ => false,
        }
    });
    match h.state().db.transfer.as_ref() {
        Some(crate::database::TransferDialog::NosqlImport(dialog)) => {
            let report = dialog.report.as_ref().expect("a report");
            assert_eq!((report.created as usize, report.failed.len()), (count, 0));
        }
        _ => unreachable!(),
    }
    click(&mut h, "Close");
    step_until(&mut h, "the keys again", |h| {
        keys_idle(h, &id) && keys(h, &id).len() == count
    });
    let info = direct.key_info(REDIS_DB, b"user:1").unwrap().unwrap();
    assert_eq!((info.ty, info.length), (KeyType::Hash, 2));
    h.state_mut().db.shutdown();
    direct.command(REDIS_DB, "FLUSHDB", false).unwrap();
}

fn mongo_url(base: &str) -> String {
    let (head, query) = base.split_once('?').unwrap_or((base, ""));
    let (head, _) = head.rsplit_once('/').unwrap();
    format!("{head}/{MONGO_DB}?{query}")
}

fn seed_mongo(url: &str) -> mongo::MongoSession {
    let session = mongo::connect(url).unwrap();
    session
        .command(MONGO_DB, "{dropDatabase: 1}", false)
        .unwrap();
    for n in 0..10_i64 {
        let status = if n % 3 == 0 { "paid" } else { "open" };
        session
            .insert(
                MONGO_DB,
                "orders",
                doc! { "_id": n, "status": status, "total": n * 10, "visits": 5_i64, "items": ["a", "b"] },
            )
            .unwrap();
    }
    let answer = session
        .command(
            MONGO_DB,
            "{createIndexes: 'orders', indexes: [{key: {status: 1}, name: 'status_1'}]}",
            false,
        )
        .unwrap();
    assert!(!answer.starts_with("error"), "{answer}");
    session
        .command(
            MONGO_DB,
            "{create: 'paid_orders', viewOn: 'orders', pipeline: [{$match: {status: 'paid'}}]}",
            false,
        )
        .unwrap();
    session
}

fn collection_view<'a>(
    h: &'a mut Harness<'static, PhpIdeApp>,
) -> &'a mut crate::database::NosqlTab {
    h.state_mut()
        .db
        .tabs
        .active_tab_mut()
        .and_then(|tab| tab.nosql.as_deref_mut())
        .expect("the collection tab")
}

fn mongo_gate(base: &str) {
    let _servers = exclusive();
    let url = mongo_url(base);
    let direct = seed_mongo(&url);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url, "mongo gate");
    let db = MONGO_DB.to_string();

    // The explorer: the database, its collections (a view) and indexes.
    act(
        &mut h,
        ExplorerAction::Toggle(Node::NosqlDb(id.clone(), db.clone())),
    );
    step_until(&mut h, "the collections", |h| {
        h.state().db.nosql_catalog(&id).is_some_and(
            // With the view comes system.views.
            |c| {
                matches!(c.collections.get(MONGO_DB), Some(Ok(list))
                    if list.iter().any(|x| x.name == "orders")
                        && list.iter().any(|x| x.name == "paid_orders"))
            },
        )
    });
    act(
        &mut h,
        ExplorerAction::Toggle(Node::Collection(id.clone(), db.clone(), "orders".into())),
    );
    step_until(&mut h, "the indexes", |h| shown(h, "status_1"));
    assert!(shown(&h, "paid_orders"));

    // Find with a filter, the count and the plan.
    nosql(
        &mut h,
        NosqlAction::Open(Node::Collection(id.clone(), db.clone(), "orders".into())),
    );
    step_until(&mut h, "the documents", |h| {
        idle(h) && matches!(view(h), NosqlView::Collection(view) if view.docs.len() == 10)
    });
    type_into(&mut h, "Filter", "{status: 'paid'}");
    click(&mut h, "Run");
    step_until(&mut h, "the paid orders", |h| {
        idle(h) && matches!(view(h), NosqlView::Collection(view) if view.docs.len() == 4)
    });
    click(&mut h, "Count");
    step_until(&mut h, "the count", |h| {
        idle(h) && matches!(view(h), NosqlView::Collection(view) if view.count == Some(Ok(4)))
    });
    click(&mut h, "Explain");
    step_until(&mut h, "the plan", |h| {
        idle(h) && matches!(view(h), NosqlView::Collection(view) if view.plan.is_some())
    });
    match view(&h) {
        NosqlView::Collection(view) => {
            let plan = view.plan.as_ref().unwrap();
            assert!(!plan.collection_scan, "{:?}", plan.summary);
            assert!(
                plan.summary
                    .iter()
                    .any(|line| line.contains("IXSCAN status_1")),
                "{:?}",
                plan.summary
            );
        }
        _ => unreachable!(),
    }

    // A document edited as JSON: its 64-bit numbers stay so.
    if let NosqlView::Collection(view) = &mut collection_view(&mut h).view {
        view.selected = Some(0);
        view.grid.select(Some(crate::design::components::Selection {
            anchor: crate::design::components::GridPos { row: 0, column: 0 },
            cursor: crate::design::components::GridPos { row: 0, column: 0 },
            kind: crate::design::components::SelectionKind::Cells,
        }));
    }
    h.run_steps(2);
    click(&mut h, "Edit Document");
    let edited_id = match &mut collection_view(&mut h).view {
        NosqlView::Collection(view) => {
            let editor = view.editor.as_mut().expect("the editor");
            editor.text = editor.text.replace("\"paid\"", "\"refunded\"");
            editor.original.as_ref().unwrap().get_i64("_id").unwrap()
        }
        _ => unreachable!(),
    };
    h.run_steps(2);
    click(&mut h, "Save");
    step_until(&mut h, "the saved document", |h| {
        idle(h) && notice(h) == Some((false, "Saved the document".into()))
    });
    let saved = direct
        .find(
            MONGO_DB,
            "orders",
            &mongo::FindQuery {
                filter: format!("{{_id: NumberLong({edited_id})}}"),
                ..Default::default()
            },
        )
        .unwrap()
        .docs
        .remove(0);
    assert_eq!(saved.get_str("status").unwrap(), "refunded");
    assert_eq!(saved.get_i64("visits").unwrap(), 5, "{saved:?}");
    assert_eq!(saved.get_i64("total").unwrap(), edited_id * 10);

    // Insert, and delete.
    click(&mut h, "Insert Document");
    if let NosqlView::Collection(view) = &mut collection_view(&mut h).view {
        view.editor.as_mut().unwrap().text =
            "{_id: 'new', status: 'paid', total: NumberLong(1)}".into();
    }
    h.run_steps(2);
    click(&mut h, "Insert");
    step_until(&mut h, "the insert", |h| {
        idle(h) && notice(h).is_some_and(|(error, text)| !error && text.starts_with("Inserted"))
    });
    assert_eq!(direct.count(MONGO_DB, "orders", "").unwrap(), 11);
    match view(&h) {
        NosqlView::Collection(view) => assert_eq!(view.docs.len(), 4, "3 paid + the new one"),
        _ => unreachable!(),
    }
    let row = match view(&h) {
        NosqlView::Collection(view) => view
            .docs
            .iter()
            .position(|document| document.get_str("_id") == Ok("new"))
            .unwrap(),
        _ => unreachable!(),
    };
    if let NosqlView::Collection(view) = &mut collection_view(&mut h).view {
        view.grid.select(Some(crate::design::components::Selection {
            anchor: crate::design::components::GridPos { row, column: 0 },
            cursor: crate::design::components::GridPos { row, column: 0 },
            kind: crate::design::components::SelectionKind::Cells,
        }));
    }
    h.run_steps(2);
    click(&mut h, "Delete Document…");
    click(&mut h, "Delete");
    step_until(&mut h, "the delete", |h| {
        idle(h) && notice(h) == Some((false, "Deleted the document".into()))
    });
    assert_eq!(direct.count(MONGO_DB, "orders", "").unwrap(), 10);

    // A pipeline.
    click(&mut h, "Find");
    click(&mut h, "Aggregate");
    if let NosqlView::Collection(view) = &mut collection_view(&mut h).view {
        assert!(view.aggregate);
        view.pipeline = "[{$group: {_id: '$status', n: {$sum: 1}}}, {$sort: {_id: 1}}]".into();
    }
    h.run_steps(2);
    click(&mut h, "Run");
    step_until(&mut h, "the groups", |h| {
        idle(h)
            && matches!(view(h), NosqlView::Collection(view) if view.docs.len() == 3 && view.columns == ["_id", "n"])
    });

    // Every document as JSON, and back.
    click(&mut h, "Export JSON…");
    if let Some(crate::database::TransferDialog::NosqlExport(dialog)) =
        h.state_mut().db.transfer.as_mut()
    {
        assert_eq!(dialog.filter, "{status: 'paid'}", "the tab's filter");
        dialog.filter.clear();
        dialog.canonical = true;
    }
    type_into(&mut h, "File", "orders.json");
    click(&mut h, "Export");
    step_until(&mut h, "the export", |h| {
        match h.state().db.transfer.as_ref() {
            Some(crate::database::TransferDialog::NosqlExport(dialog)) => dialog.outcome.is_some(),
            _ => false,
        }
    });
    click(&mut h, "Close");
    h.state_mut().db.tabs.active = None;
    direct.command(MONGO_DB, "{drop: 'orders'}", false).unwrap();
    nosql(
        &mut h,
        NosqlAction::Import(Node::NosqlDb(id.clone(), db.clone())),
    );
    type_into(&mut h, "File", "orders.json");
    type_into(&mut h, "Collection", "orders");
    click(&mut h, "Import");
    step_until(&mut h, "the import", |h| {
        match h.state().db.transfer.as_ref() {
            Some(crate::database::TransferDialog::NosqlImport(dialog)) => dialog.outcome.is_some(),
            _ => false,
        }
    });
    match h.state().db.transfer.as_ref() {
        Some(crate::database::TransferDialog::NosqlImport(dialog)) => {
            let report = dialog
                .report
                .as_ref()
                .unwrap_or_else(|| panic!("{:?}", dialog.outcome));
            assert_eq!((report.created, report.failed.len()), (10, 0));
        }
        _ => unreachable!(),
    }
    click(&mut h, "Close");
    let back = direct
        .find(
            MONGO_DB,
            "orders",
            &mongo::FindQuery {
                filter: "{_id: NumberLong(4)}".into(),
                ..Default::default()
            },
        )
        .unwrap()
        .docs
        .remove(0);
    assert_eq!(
        back.get_i64("visits").unwrap(),
        5,
        "canonical JSON keeps the types"
    );

    // The console.
    nosql(&mut h, NosqlAction::Console(id.clone(), db.clone()));
    h.run_steps(3);
    h.event(egui::Event::Text("{count: 'orders'}".into()));
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    step_until(&mut h, "the answer", |h| {
        idle(h) && matches!(view(h), NosqlView::Console(view) if !view.entries.is_empty())
    });
    match view(&h) {
        NosqlView::Console(view) => {
            assert!(
                view.entries[0].output.contains("\"n\": 10"),
                "{:?}",
                view.entries[0]
            );
        }
        _ => unreachable!(),
    }
    // mongosh's JavaScript (L-14), and `use` moves the console.
    h.event(egui::Event::Text(
        "const n = db.orders.countDocuments({})\nuse admin\nprint(n)".into(),
    ));
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    step_until(&mut h, "the shell's answer", |h| {
        idle(h) && matches!(view(h), NosqlView::Console(view) if view.entries.len() == 2)
    });
    match view(&h) {
        NosqlView::Console(view) => {
            let entry = &view.entries[1];
            assert_eq!(entry.output, "switched to db admin\n10", "{entry:?}");
            assert!(!entry.error);
            assert_eq!(view.db, "admin");
        }
        _ => unreachable!(),
    }
    h.state_mut().db.tabs.active = None;

    // A collection created and dropped from the explorer.
    nosql(&mut h, NosqlAction::NewCollection(id.clone(), db.clone()));
    type_into(&mut h, "Collection", "fresh");
    click(&mut h, "Create");
    let has = |h: &Harness<'static, PhpIdeApp>, name: &str| {
        h.state().db.nosql_catalog(&id).is_some_and(|c| {
            c.loading.is_empty()
                && matches!(c.collections.get(MONGO_DB), Some(Ok(list)) if list.iter().any(|x| x.name == name))
        })
    };
    step_until(&mut h, "the new collection", |h| has(h, "fresh"));
    nosql(
        &mut h,
        NosqlAction::AskDelete(Node::Collection(id.clone(), db.clone(), "fresh".into())),
    );
    click(&mut h, "Drop");
    step_until(&mut h, "the drop", |h| !has(h, "fresh") && has(h, "orders"));
    h.state_mut().db.shutdown();
    direct
        .command(MONGO_DB, "{dropDatabase: 1}", false)
        .unwrap();
}

#[test]
fn gate_db_nosql_redis() {
    let Ok(url) = std::env::var("PHPIDE_TEST_REDIS_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_REDIS_URL missing; the Redis gate did not run");
        return;
    };
    redis_gate(&url);
}

#[test]
fn gate_db_nosql_mongo() {
    let Ok(url) = std::env::var("PHPIDE_TEST_MONGO_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_MONGO_URL missing; the MongoDB gate did not run");
        return;
    };
    mongo_gate(&url);
}

/// Review images of the Redis and MongoDB tabs
/// (`target/snapshots/db-nosql-*.png`) in the three themes:
/// `cargo test -p phpide-ui -- --ignored db_nosql_screenshots`.
#[test]
#[ignore = "writes review images"]
fn db_nosql_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let (Ok(redis), Ok(mongo_base)) = (
        std::env::var("PHPIDE_TEST_REDIS_URL"),
        std::env::var("PHPIDE_TEST_MONGO_URL"),
    ) else {
        eprintln!("BLOCKED: no Redis or MongoDB; no screenshots");
        return;
    };
    let _servers = exclusive();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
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
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 900.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("db-nosql-{name}.png")));
    };

    let url = redis_url(&redis);
    let mut direct = seed_redis(&url);
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url, "cache");
    let db = REDIS_DB.to_string();
    act(
        &mut h,
        ExplorerAction::Toggle(Node::NosqlDb(id.clone(), db.clone())),
    );
    step_until(&mut h, "the keys", |h| {
        keys_idle(h, &id) && keys(h, &id).len() == 8
    });
    act(
        &mut h,
        ExplorerAction::Toggle(Node::KeyFolder(id.clone(), db.clone(), b"user:".to_vec())),
    );
    nosql(
        &mut h,
        NosqlAction::Open(Node::Key(id.clone(), db.clone(), b"user:1".to_vec())),
    );
    step_until(&mut h, "the hash", |h| {
        idle(h) && matches!(view(h), NosqlView::Key(view) if view.rows.len() == 2)
    });
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("redis-hash-{label}"));
    }
    nosql(&mut h, NosqlAction::Console(id.clone(), db.clone()));
    for line in ["HGETALL user:1", "ZRANGE rank 0 -1 WITHSCORES", "NOPE"] {
        h.event(egui::Event::Text(line.into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        step_until(&mut h, "the answer", idle);
    }
    h.event(egui::Event::Text("HG".into()));
    h.run_steps(2);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("redis-console-{label}"));
    }
    h.state_mut().db.shutdown();
    direct.command(REDIS_DB, "FLUSHDB", false).unwrap();

    let url = mongo_url(&mongo_base);
    let direct = seed_mongo(&url);
    let id = connect(&mut h, &root, &url, "documents");
    let db = MONGO_DB.to_string();
    act(
        &mut h,
        ExplorerAction::Toggle(Node::NosqlDb(id.clone(), db.clone())),
    );
    act(
        &mut h,
        ExplorerAction::Toggle(Node::Collection(id.clone(), db.clone(), "orders".into())),
    );
    nosql(
        &mut h,
        NosqlAction::Open(Node::Collection(id.clone(), db.clone(), "orders".into())),
    );
    step_until(&mut h, "the documents", |h| {
        idle(h) && matches!(view(h), NosqlView::Collection(view) if view.docs.len() == 10)
    });
    type_into(&mut h, "Filter", "{status: 'paid'}");
    click(&mut h, "Run");
    step_until(&mut h, "the paid", |h| {
        idle(h) && matches!(view(h), NosqlView::Collection(view) if view.docs.len() == 4)
    });
    click(&mut h, "Explain");
    step_until(&mut h, "the plan", |h| {
        idle(h) && matches!(view(h), NosqlView::Collection(view) if view.plan.is_some())
    });
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("mongo-grid-{label}"));
    }
    if let NosqlView::Collection(view) = &mut collection_view(&mut h).view {
        view.plan = None;
        view.tree = true;
        view.selected = Some(1);
        let document = view.docs[1].clone();
        view.editor = Some(crate::database::NosqlDocEditor::edit(&document));
    }
    h.run_steps(3);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("mongo-tree-{label}"));
    }
    h.state_mut().db.shutdown();
    direct
        .command(MONGO_DB, "{dropDatabase: 1}", false)
        .unwrap();
}
