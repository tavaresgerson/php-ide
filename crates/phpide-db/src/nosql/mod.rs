//! Redis and MongoDB (Phase 22). They speak no SQL, so they are not
//! [`DbSession`](crate::DbSession)s: each has a session of its own with what
//! the IDE shows and edits — keys and their values, documents — plus a
//! console (Redis commands; MongoDB `find` and `aggregate` in JSON) and JSON
//! export and import.
//!
//! The data source URL is the IDE's own (`redis://user:pass@host:port/db`,
//! `mongodb://user:pass@host:port/db?authSource=admin`), with the same TLS
//! (`sslmode`, `sslrootcert`) and SSH tunnel (`ssh*`) parameters as the SQL
//! databases; it is turned into each client's settings here.

pub mod mongo;
pub mod redis;

use std::collections::BTreeMap;

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::DriverKind;
use crate::datasource::{DataSource, TlsMode};
use crate::tunnel::SshTunnel;

pub(crate) fn nosql_error(operation: &str, message: impl Into<String>, hint: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        operation.to_string(),
        ErrorKind::InvalidInput,
        message,
        hint,
    )
}

/// What a JSON export wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportReport {
    /// Keys or documents written.
    pub items: u64,
    pub cancelled: bool,
}

/// What a JSON import did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub created: u64,
    pub replaced: u64,
    /// Already there (not replaced).
    pub skipped: u64,
    /// Entries that failed: their position (from 0) and why.
    pub failed: Vec<(usize, String)>,
    pub cancelled: bool,
}

/// Where and how to connect, from a data source URL (after the SSH tunnel:
/// the host and port are then its local end).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub kind: DriverKind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    /// Redis: the database number; MongoDB: the database (and the default
    /// authentication database).
    pub database: String,
    pub tls: TlsMode,
    /// CA certificate file (verify modes).
    pub ca: Option<String>,
    /// Other URL parameters (MongoDB passes them on: `authSource`,
    /// `replicaSet`…).
    pub options: BTreeMap<String, String>,
}

/// Opens the SSH tunnel the URL asks for, if any, and reads the endpoint.
pub(crate) fn open(url: &str, kind: DriverKind) -> Result<(Endpoint, Option<SshTunnel>), IdeError> {
    let (url, tunnel) = crate::tunnel::open_for_url(url)?;
    let mut source = DataSource::new("", kind);
    let password = source.apply_url(&url, std::path::Path::new(""))?;
    if source.driver != kind {
        return Err(nosql_error(
            "nosql.url",
            format!("not a {} URL", kind.label()),
            "check the data source",
        ));
    }
    let port = source
        .effective_port()
        .ok_or_else(|| nosql_error("nosql.url", "no port", "check the data source"))?;
    Ok((
        Endpoint {
            kind,
            host: source.host.clone(),
            port,
            user: source.user.clone(),
            password: password.filter(|password| !password.is_empty()),
            database: source.database.clone(),
            tls: source.tls.mode,
            ca: source.tls.ca.clone(),
            options: source.options.clone(),
        },
        tunnel,
    ))
}

/// Bytes as text: UTF-8 as it is, anything else escaped (`\xNN`).
pub fn bytes_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            let mut out = String::new();
            for chunk in bytes.utf8_chunks() {
                out.push_str(chunk.valid());
                for byte in chunk.invalid() {
                    out.push_str(&format!("\\x{byte:02x}"));
                }
            }
            out
        }
    }
}

/// The bytes a text from [`bytes_text`] stands for (`\xNN` back to a byte).
pub fn text_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'\\' && bytes.get(at + 1) == Some(&b'x') && at + 3 < bytes.len() {
            if let Some(byte) = std::str::from_utf8(&bytes[at + 2..at + 4])
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                out.push(byte);
                at += 4;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_text_goes_both_ways() {
        let bytes = b"caf\xc3\xa9 \xff\x00x".to_vec();
        let text = bytes_text(&bytes);
        assert_eq!(text, "café \\xff\0x");
        assert_eq!(text_bytes(&text), bytes);
        assert_eq!(text_bytes("plain"), b"plain");
    }
}

/// Against the test servers of `scripts/db-test-servers.sh`.
#[cfg(test)]
mod server_tests {
    use super::mongo::bson::{doc, Bson};
    use super::*;

    fn url(variable: &str, what: &str) -> Option<String> {
        match std::env::var(variable) {
            Ok(url) => Some(url),
            Err(_) => {
                eprintln!("BLOCKED: {variable} missing; {what} not checked");
                None
            }
        }
    }

    #[test]
    fn redis_keys_values_console_and_json() {
        use super::redis::{Cursor, Edit, KeyType};
        let Some(url) = url("PHPIDE_TEST_REDIS_URL", "Redis") else {
            return;
        };
        assert!(super::redis::test(&url).unwrap().starts_with("Redis 7"));
        let mut session = super::redis::connect(&url).unwrap();
        const DB: i64 = 5;
        session.command(DB, "FLUSHDB", false).unwrap();

        let binary = b"bin\xff\x00".to_vec();
        session
            .create(DB, b"p:s", &Edit::SetString(binary.clone()))
            .unwrap();
        assert!(session
            .create(DB, b"p:s", &Edit::SetString(b"x".to_vec()))
            .is_err());
        for (field, value) in [("a", "1"), ("b", "2"), ("c", "3")] {
            session
                .edit(
                    DB,
                    b"p:h",
                    &Edit::HashSet {
                        field: field.into(),
                        value: value.into(),
                    },
                )
                .unwrap();
        }
        session
            .edit(DB, b"p:h", &Edit::HashDelete(b"b".to_vec()))
            .unwrap();
        for value in ["l0", "l1", "l2", "l3", "l4"] {
            session
                .edit(
                    DB,
                    b"p:l",
                    &Edit::ListPush {
                        value: value.into(),
                        head: false,
                    },
                )
                .unwrap();
        }
        session.edit(DB, b"p:l", &Edit::ListDelete(1)).unwrap();
        session
            .edit(
                DB,
                b"p:l",
                &Edit::ListSet {
                    index: 0,
                    value: b"first".to_vec(),
                },
            )
            .unwrap();
        for member in ["x", "y"] {
            session
                .edit(DB, b"p:set", &Edit::SetAdd(member.into()))
                .unwrap();
        }
        session
            .edit(DB, b"p:set", &Edit::SetRemove(b"y".to_vec()))
            .unwrap();
        session
            .edit(
                DB,
                b"p:z",
                &Edit::ZAdd {
                    member: b"m1".to_vec(),
                    score: 2.5,
                },
            )
            .unwrap();
        session
            .edit(
                DB,
                b"p:z",
                &Edit::ZAdd {
                    member: b"m0".to_vec(),
                    score: -1.0,
                },
            )
            .unwrap();
        assert!(session
            .edit(
                DB,
                b"p:z",
                &Edit::ZAdd {
                    member: b"bad".to_vec(),
                    score: f64::NAN,
                },
            )
            .is_err());
        for n in 0..3 {
            session
                .edit(
                    DB,
                    b"p:x",
                    &Edit::StreamAdd(vec![(b"n".to_vec(), n.to_string().into_bytes())]),
                )
                .unwrap();
        }
        session
            .create(DB, b"other\xff", &Edit::SetString(b"o".to_vec()))
            .unwrap();

        let databases = session.databases().unwrap();
        let ours = databases.iter().find(|db| db.index == DB).unwrap();
        assert_eq!(ours.keys, 7);
        assert!(databases.iter().any(|db| db.index == session.default_db));

        // SCAN in small steps finds every key once.
        let mut keys = Vec::new();
        let mut cursor = 0;
        loop {
            let (batch, next) = session.scan(DB, "p:*", cursor, 2).unwrap();
            keys.extend(batch);
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), 6);

        let info = session.key_info(DB, b"p:s").unwrap().unwrap();
        assert_eq!(
            (info.ty.clone(), info.length, info.ttl_ms),
            (KeyType::String, 5, None)
        );
        assert!(session.key_info(DB, b"p:none").unwrap().is_none());
        session.set_ttl(DB, b"p:s", Some(100)).unwrap();
        let ttl = session
            .key_info(DB, b"p:s")
            .unwrap()
            .unwrap()
            .ttl_ms
            .unwrap();
        assert!((90_000..=100_000).contains(&ttl), "{ttl}");
        // Changing the value keeps the expiry.
        session
            .edit(DB, b"p:s", &Edit::SetString(binary.clone()))
            .unwrap();
        assert!(session
            .key_info(DB, b"p:s")
            .unwrap()
            .unwrap()
            .ttl_ms
            .is_some());
        session.set_ttl(DB, b"p:s", None).unwrap();
        assert_eq!(session.key_info(DB, b"p:s").unwrap().unwrap().ttl_ms, None);

        let page = session
            .read(DB, b"p:s", &KeyType::String, &Cursor::Start, 10)
            .unwrap();
        assert_eq!(page.rows, [[binary.clone()]]);
        let hash = session
            .read(DB, b"p:h", &KeyType::Hash, &Cursor::Start, 10)
            .unwrap();
        let mut fields: Vec<_> = hash.rows.iter().map(|row| row[0].clone()).collect();
        fields.sort();
        assert_eq!(fields, [b"a".to_vec(), b"c".to_vec()]);
        let first = session
            .read(DB, b"p:l", &KeyType::List, &Cursor::Start, 2)
            .unwrap();
        assert_eq!(
            first.rows,
            [
                [b"0".to_vec(), b"first".to_vec()],
                [b"1".to_vec(), b"l2".to_vec()]
            ]
        );
        assert_eq!(first.next, Cursor::Index(2));
        let rest = session
            .read(DB, b"p:l", &KeyType::List, &first.next, 2)
            .unwrap();
        assert_eq!(rest.rows.len(), 2);
        let last = session
            .read(DB, b"p:l", &KeyType::List, &rest.next, 2)
            .unwrap();
        assert!(last.rows.is_empty() && last.next == Cursor::Done);
        let zset = session
            .read(DB, b"p:z", &KeyType::ZSet, &Cursor::Start, 10)
            .unwrap();
        assert_eq!(zset.rows[0], [b"m0".to_vec(), b"-1".to_vec()]);
        assert_eq!(zset.rows[1], [b"m1".to_vec(), b"2.5".to_vec()]);
        let stream = session
            .read(DB, b"p:x", &KeyType::Stream, &Cursor::Start, 2)
            .unwrap();
        assert_eq!(stream.rows.len(), 2);
        assert_eq!(stream.rows[0][1], b"{\"n\":\"0\"}");
        let Cursor::After(_) = &stream.next else {
            panic!("{:?}", stream.next);
        };
        let tail = session
            .read(DB, b"p:x", &KeyType::Stream, &stream.next, 2)
            .unwrap();
        assert_eq!(tail.rows.len(), 1);
        let id = String::from_utf8(tail.rows[0][0].clone()).unwrap();
        session.edit(DB, b"p:x", &Edit::StreamDelete(id)).unwrap();
        assert_eq!(session.key_info(DB, b"p:x").unwrap().unwrap().length, 2);

        assert!(session.rename(DB, b"p:set", b"p:h").is_err());
        session.rename(DB, b"p:set", b"p:set2").unwrap();
        session.rename(DB, b"p:set2", b"p:set").unwrap();

        // The console answers as redis-cli.
        let (answer, db) = session.command(DB, "SET p:c 'a b'", false).unwrap();
        assert_eq!((answer.as_str(), db), ("OK", DB));
        assert_eq!(session.command(DB, "get p:c", false).unwrap().0, "\"a b\"");
        assert_eq!(
            session.command(DB, "HGETALL p:h", false).unwrap().0,
            "1) \"a\"\n2) \"1\"\n3) \"c\"\n4) \"3\""
        );
        assert!(session
            .command(DB, "NOPE", false)
            .unwrap()
            .0
            .starts_with("(error) ERR unknown command"));
        assert!(session
            .command(DB, "SET p:c 2", true)
            .unwrap()
            .0
            .contains("read-only"));
        assert_eq!(session.command(DB, "GET p:c", true).unwrap().0, "\"a b\"");
        assert!(session
            .command(DB, "SUBSCRIBE news", false)
            .unwrap()
            .0
            .contains("not available"));
        assert!(session.command(DB, "GET 'open", false).is_err());
        assert_eq!(session.command(DB, "SELECT 6", false).unwrap().1, 6);
        // Calls name their database: the next one is back in DB.
        assert_eq!(
            session.command(DB, "DEL p:c", false).unwrap().0,
            "(integer) 1"
        );

        // JSON export and import keep every type and the bytes.
        let mut out = Vec::new();
        let exported = session
            .export_json(DB, "*", &mut out, &mut |_| true)
            .unwrap();
        assert_eq!(exported.items, 7);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("{\"$hex\":\"6f74686572ff\"}"), "{text}");
        let sorted = |text: &str| {
            let mut entries: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
            entries.sort_by_key(|entry| entry["key"].to_string());
            entries
        };
        session.command(DB, "FLUSHDB", false).unwrap();
        let imported = session
            .import_json(DB, &text, false, &mut |_| true)
            .unwrap();
        assert_eq!((imported.created, imported.failed.len()), (7, 0));
        let mut again = Vec::new();
        session
            .export_json(DB, "*", &mut again, &mut |_| true)
            .unwrap();
        assert_eq!(sorted(&text), sorted(&String::from_utf8(again).unwrap()));
        let skipped = session
            .import_json(DB, &text, false, &mut |_| true)
            .unwrap();
        assert_eq!((skipped.created, skipped.skipped), (0, 7));
        let replaced = session.import_json(DB, &text, true, &mut |_| true).unwrap();
        assert_eq!(replaced.replaced, 7);
        let broken = session
            .import_json(
                DB,
                r#"[{"key": "q", "type": "list", "value": []}, {"key": "r", "type": "string", "value": "v"}]"#,
                false,
                &mut |_| true,
            )
            .unwrap();
        assert_eq!((broken.created, broken.failed.len()), (1, 1));
        assert_eq!(broken.failed[0].0, 0);
        assert!(session.import_json(DB, "{", false, &mut |_| true).is_err());

        assert!(session.delete(DB, b"p:h").unwrap());
        assert!(!session.delete(DB, b"p:h").unwrap());
        session.command(DB, "FLUSHDB", false).unwrap();

        // A connection the server closed says so (the worker opens another).
        let (id, _) = session.command(DB, "CLIENT ID", false).unwrap();
        let id = id.trim_start_matches("(integer) ").to_string();
        let mut other = super::redis::connect(&url).unwrap();
        let (killed, _) = other
            .command(0, &format!("CLIENT KILL ID {id}"), false)
            .unwrap();
        assert_eq!(killed, "(integer) 1");
        assert!(session.is_open());
        assert!(session.command(DB, "PING", false).is_err());
        assert!(!session.is_open());
    }

    #[test]
    fn redis_and_mongo_over_tls() {
        let (Some(redis_url), Some(mongo_url), Some(ca)) = (
            url("PHPIDE_TEST_REDIS_TLS_URL", "Redis over TLS"),
            url("PHPIDE_TEST_MONGO_TLS_URL", "MongoDB over TLS"),
            url("PHPIDE_TEST_TLS_CA", "TLS"),
        ) else {
            return;
        };
        let with = |url: &str, params: &str| {
            let separator = if url.contains('?') { '&' } else { '?' };
            format!("{url}{separator}{params}")
        };
        // The certificate names localhost, not 127.0.0.1.
        let by_address = |url: &str| url.replace("localhost", "127.0.0.1");
        let full = format!("sslmode=verify-full&sslrootcert={ca}");
        // A refused MongoDB connection gives up sooner than the default.
        let quick = "serverSelectionTimeoutMS=2000";

        // verify-full, by the certificate's name.
        let mut session = redis::connect(&with(&redis_url, &full)).unwrap();
        assert_eq!(session.command(0, "PING", false).unwrap().0, "PONG");
        let mongo = mongo::connect(&with(&mongo_url, &full)).unwrap();
        assert!(mongo.version.starts_with("MongoDB 7"), "{}", mongo.version);
        // require: encrypted, the certificate not checked.
        redis::connect(&with(&by_address(&redis_url), "sslmode=require")).unwrap();
        mongo::connect(&with(&by_address(&mongo_url), "sslmode=require")).unwrap();
        // verify-full by address: the name does not match.
        assert!(redis::connect(&with(&by_address(&redis_url), &full)).is_err());
        assert!(
            mongo::connect(&with(&by_address(&mongo_url), &format!("{full}&{quick}"))).is_err()
        );
        // Without TLS, a server that takes only TLS refuses.
        assert!(redis::connect(&with(&redis_url, "sslmode=disable")).is_err());
        assert!(mongo::connect(&with(&mongo_url, &format!("sslmode=disable&{quick}"))).is_err());
        // A CA file that is not there says so.
        let missing = with(
            &redis_url,
            "sslmode=verify-full&sslrootcert=/nonexistent/ca.crt",
        );
        let Err(error) = redis::connect(&missing) else {
            panic!("connected without the CA file");
        };
        assert!(error.message.contains("/nonexistent/ca.crt"), "{error:?}");
    }

    #[test]
    fn mongo_documents_queries_and_json() {
        use mongo::{CollectionKind, ExplainOf, FindQuery};
        let Some(url) = url("PHPIDE_TEST_MONGO_URL", "MongoDB") else {
            return;
        };
        assert!(mongo::test(&url).unwrap().starts_with("MongoDB 7"));
        let session = mongo::connect(&url).unwrap();
        const DB: &str = "phpide_nosql_test";
        session.command(DB, "{dropDatabase: 1}", false).unwrap();

        let mut ids = Vec::new();
        for (name, age) in [("Ana", 31), ("Bia", 17), ("Caio", 45), ("Duda", 22)] {
            let id = session
                .insert(
                    DB,
                    "people",
                    doc! {
                        "name": name,
                        "age": age,
                        "email": format!("{}@x.io", name.to_lowercase()),
                        "visits": 5_i64,
                        "tags": ["a", "b"],
                        "address": { "city": "Recife" },
                    },
                )
                .unwrap();
            ids.push(id);
        }
        assert!(matches!(ids[0], Bson::ObjectId(_)));
        let answer = session
            .command(
                DB,
                "{createIndexes: 'people', indexes: [{key: {email: 1}, name: 'email_1', unique: true}]}",
                false,
            )
            .unwrap();
        assert!(answer.contains("\"ok\""), "{answer}");
        session
            .command(
                DB,
                "{create: 'adults', viewOn: 'people', pipeline: [{$match: {age: {$gte: 18}}}]}",
                false,
            )
            .unwrap();

        assert!(session.databases().unwrap().iter().any(|db| db.name == DB));
        let collections = session.collections(DB).unwrap();
        let kinds: Vec<_> = collections
            .iter()
            .map(|collection| (collection.name.as_str(), collection.kind))
            .collect();
        assert!(
            kinds.contains(&("people", CollectionKind::Collection)),
            "{kinds:?}"
        );
        assert!(
            kinds.contains(&("adults", CollectionKind::View)),
            "{kinds:?}"
        );
        let indexes = session.indexes(DB, "people").unwrap();
        let email = indexes
            .iter()
            .find(|index| index.name == "email_1")
            .unwrap();
        assert!(email.unique);
        assert_eq!(email.keys, "{\"email\":1}");

        let query = FindQuery {
            filter: "{age: {$gte: 18}}".into(),
            sort: "{age: -1}".into(),
            projection: "{name: 1, age: 1}".into(),
            skip: 0,
            limit: 2,
        };
        let page = session.find(DB, "people", &query).unwrap();
        assert!(page.more);
        let names: Vec<_> = page
            .docs
            .iter()
            .map(|document| document.get_str("name").unwrap())
            .collect();
        assert_eq!(names, ["Caio", "Ana"]);
        assert!(page.docs[0].get("email").is_none());
        let next = session
            .find(
                DB,
                "people",
                &FindQuery {
                    skip: 2,
                    ..query.clone()
                },
            )
            .unwrap();
        assert_eq!(next.docs.len(), 1);
        assert!(!next.more);
        assert_eq!(
            session
                .find(DB, "adults", &FindQuery::default())
                .unwrap()
                .docs
                .len(),
            3
        );
        let bad = session.find(
            DB,
            "people",
            &FindQuery {
                filter: "{age: }".into(),
                ..FindQuery::default()
            },
        );
        assert!(bad.unwrap_err().to_string().contains("filter"));
        assert_eq!(session.count(DB, "people", "").unwrap(), 4);
        assert_eq!(session.count(DB, "people", "{age: {$lt: 18}}").unwrap(), 1);

        let pipeline = mongo::parse_pipeline(
            "[{$group: {_id: '$address.city', n: {$sum: 1}}}, {$sort: {_id: 1}}]",
        )
        .unwrap();
        let grouped = session
            .aggregate(DB, "people", &pipeline, 10, false)
            .unwrap();
        assert_eq!(grouped.docs, [doc! { "_id": "Recife", "n": 4 }]);
        let out = mongo::parse_pipeline("[{$out: 'copy'}]").unwrap();
        assert!(session.aggregate(DB, "people", &out, 10, true).is_err());

        let by_email = FindQuery {
            filter: "{email: 'ana@x.io'}".into(),
            ..FindQuery::default()
        };
        let plan = session
            .explain(DB, "people", ExplainOf::Find(&by_email))
            .unwrap();
        assert!(!plan.collection_scan, "{:?}", plan.summary);
        assert!(
            plan.summary
                .iter()
                .any(|line| line.contains("IXSCAN email_1")),
            "{:?}",
            plan.summary
        );
        let scan = session
            .explain(DB, "people", ExplainOf::Find(&query))
            .unwrap();
        assert!(scan.collection_scan, "{:?}", scan.summary);
        assert!(scan.summary.last().unwrap().contains("documents examined"));
        let aggregate_plan = session
            .explain(DB, "people", ExplainOf::Aggregate(&pipeline))
            .unwrap();
        assert!(
            aggregate_plan.collection_scan,
            "{:?}",
            aggregate_plan.summary
        );

        // Edited as JSON: the 64-bit integer stays one.
        let original = session
            .find(DB, "people", &by_email)
            .unwrap()
            .docs
            .remove(0);
        let text = mongo::doc_text(&original).replace("31", "32");
        let edited = mongo::parse_doc(&text).unwrap();
        let edited =
            mongo::restore_types(&Bson::Document(original.clone()), Bson::Document(edited));
        let Bson::Document(edited) = edited else {
            unreachable!()
        };
        let id = original.get("_id").unwrap().clone();
        assert!(session.replace(DB, "people", &id, edited).unwrap());
        let changed = session
            .find(DB, "people", &by_email)
            .unwrap()
            .docs
            .remove(0);
        assert_eq!(changed.get_i32("age").unwrap(), 32);
        assert_eq!(changed.get_i64("visits").unwrap(), 5);
        let mut moved = changed.clone();
        moved.insert("_id", "other");
        assert!(session.replace(DB, "people", &id, moved).is_err());
        let duplicate = session
            .insert(DB, "people", doc! { "email": "ana@x.io" })
            .unwrap_err();
        assert!(
            duplicate.to_string().contains("duplicate key"),
            "{duplicate}"
        );

        // JSON lines (canonical) and arrays (relaxed) both come back.
        let mut lines = Vec::new();
        let report = session
            .export_json(DB, "people", "", true, true, &mut lines, &mut |_| true)
            .unwrap();
        assert_eq!(report.items, 4);
        let lines = String::from_utf8(lines).unwrap();
        assert!(lines.contains("\"$numberLong\":\"5\""), "{lines}");
        let mut array = Vec::new();
        session
            .export_json(
                DB,
                "people",
                "{age: {$gte: 18}}",
                false,
                false,
                &mut array,
                &mut |_| true,
            )
            .unwrap();
        let array = String::from_utf8(array).unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<serde_json::Value>>(&array)
                .unwrap()
                .len(),
            3
        );

        session.command(DB, "{drop: 'people'}", false).unwrap();
        let imported = session
            .import_json(DB, "people", &lines, false, &mut |_| true)
            .unwrap();
        assert_eq!((imported.created, imported.failed.len()), (4, 0));
        let restored = session
            .find(DB, "people", &by_email)
            .unwrap()
            .docs
            .remove(0);
        assert_eq!(restored, changed);
        let skipped = session
            .import_json(DB, "people", &array, false, &mut |_| true)
            .unwrap();
        assert_eq!((skipped.created, skipped.skipped), (0, 3));
        let replaced = session
            .import_json(DB, "people", &array, true, &mut |_| true)
            .unwrap();
        assert_eq!(replaced.replaced, 3);
        session
            .command(
                DB,
                "{createIndexes: 'people', indexes: [{key: {email: 1}, name: 'email_1', unique: true}]}",
                false,
            )
            .unwrap();
        let mixed = session
            .import_json(
                DB,
                "people",
                "{\"name\": \"Eva\"}\n{broken\n{\"name\": \"Fabi\", \"email\": \"ana@x.io\"}\n",
                false,
                &mut |_| true,
            )
            .unwrap();
        assert_eq!(mixed.created, 1);
        assert_eq!(mixed.failed.len(), 2, "{:?}", mixed.failed);
        assert_eq!(
            mixed.failed.iter().map(|(at, _)| *at).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(
            mixed.failed[1].1.contains("duplicate key"),
            "{:?}",
            mixed.failed
        );

        assert!(session.delete(DB, "people", &id).unwrap());
        assert!(!session.delete(DB, "people", &id).unwrap());
        assert!(session
            .command(DB, "{drop: 'people'}", true)
            .unwrap()
            .contains("read-only"));
        assert!(session
            .command(DB, "{dbStats: 1}", true)
            .unwrap()
            .contains("\"db\""));
        assert!(session
            .command(DB, "{nope: 1}", false)
            .unwrap()
            .starts_with("error:"));
        session.command(DB, "{dropDatabase: 1}", false).unwrap();
    }
}
