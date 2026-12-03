//! Redis and MongoDB (Phase 22). They speak no SQL, so they are not
//! [`DbSession`](crate::DbSession)s: each has a session of its own with what
//! the IDE shows and edits — keys and their values, documents — plus a
//! console (Redis commands; MongoDB `find` and `aggregate` in JSON) and JSON
//! export and import.
//!
//! The data source URL is the IDE's own (`redis://user:pass@host:port/db`,
//! `mongodb://user:pass@host:port/db?authSource=admin`), with the same TLS
//! (`sslmode`, `sslrootcert`, `sslcert`, `sslkey`) and SSH tunnel (`ssh*`)
//! parameters as the SQL databases; it is turned into each client's settings
//! here. TLS goes through `tls_bridge`, with the SQL databases' rustls
//! setup.

pub mod mongo;
pub mod mongosh;
pub mod redis;
pub mod redis_listen;
pub(crate) mod tls_bridge;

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
    /// The server's own name, the host of the URL (also through an SSH
    /// tunnel, where `host` is the tunnel's end): TLS checks it.
    pub server_name: String,
    pub user: String,
    pub password: Option<String>,
    /// Redis: the database number; MongoDB: the database (and the default
    /// authentication database).
    pub database: String,
    pub tls: TlsMode,
    /// CA certificate file (verify modes).
    pub ca: Option<String>,
    /// Client certificate (PEM chain) and its key, for servers that ask.
    pub cert: Option<String>,
    pub key: Option<String>,
    /// The password of an encrypted client key (`sslpassword`).
    pub key_password: Option<String>,
    /// Other URL parameters (MongoDB passes them on: `authSource`,
    /// `replicaSet`…).
    pub options: BTreeMap<String, String>,
}

/// Opens the SSH tunnel the URL asks for, if any, and reads the endpoint.
pub(crate) fn open(url: &str, kind: DriverKind) -> Result<(Endpoint, Option<SshTunnel>), IdeError> {
    let server_name = {
        let mut source = DataSource::new("", kind);
        source.apply_url(url, std::path::Path::new(""))?;
        source.host
    };
    let key_password = crate::tls::TlsOptions::from_url(url)?.1.key_password;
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
    let mut endpoint = Endpoint {
        kind,
        host: source.host.clone(),
        port,
        server_name,
        user: source.user.clone(),
        password: password.filter(|password| !password.is_empty()),
        database: source.database.clone(),
        tls: source.tls.mode,
        ca: source.tls.ca.clone(),
        cert: source.tls.cert.clone(),
        key: source.tls.key.clone(),
        key_password,
        options: source.options.clone(),
    };
    if kind == DriverKind::MongoDb {
        mongo_tls_options(&mut endpoint);
    }
    Ok((endpoint, tunnel))
}

/// MongoDB's own TLS options in a pasted URL (`tls=true`, `tlsCAFile`…)
/// read as the IDE's: the bridge does the TLS, so the client must not.
fn mongo_tls_options(endpoint: &mut Endpoint) {
    let mut take = |name: &str| {
        let key = endpoint
            .options
            .keys()
            .find(|key| key.eq_ignore_ascii_case(name))
            .cloned()?;
        endpoint.options.remove(&key)
    };
    let yes = |value: Option<String>| value.map(|value| value.eq_ignore_ascii_case("true"));
    let enabled = yes(take("tls")).or(yes(take("ssl")));
    let insecure = yes(take("tlsInsecure")) == Some(true)
        || yes(take("tlsAllowInvalidCertificates")) == Some(true);
    let any_name = yes(take("tlsAllowInvalidHostnames")) == Some(true);
    let ca = take("tlsCAFile");
    let pair = take("tlsCertificateKeyFile");
    let pair_password = take("tlsCertificateKeyFilePassword");
    match enabled {
        Some(true) if matches!(endpoint.tls, TlsMode::Disable | TlsMode::Prefer) => {
            endpoint.tls = if insecure {
                TlsMode::Require
            } else if any_name {
                TlsMode::VerifyCa
            } else {
                TlsMode::VerifyFull
            };
        }
        Some(false) if endpoint.tls == TlsMode::Prefer => endpoint.tls = TlsMode::Disable,
        _ => {}
    }
    if endpoint.ca.is_none() {
        endpoint.ca = ca;
    }
    // One PEM file with both: the certificates and the key are read apart.
    if endpoint.cert.is_none() && endpoint.key.is_none() {
        endpoint.key = pair.clone();
        endpoint.cert = pair;
    }
    if endpoint.key_password.is_none() {
        endpoint.key_password = pair_password;
    }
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
    fn mongo_tls_options_become_the_ides() {
        let endpoint = |url: &str| open(url, DriverKind::MongoDb).unwrap().0;
        let plain = endpoint("mongodb://h:27017/db?authSource=admin");
        assert_eq!(plain.tls, TlsMode::Prefer);
        assert_eq!(plain.server_name, "h");
        assert!(plain.options.contains_key("authSource"));

        let full =
            endpoint("mongodb://h/db?tls=true&tlsCAFile=/ca.pem&tlsCertificateKeyFile=/me.pem");
        assert_eq!(full.tls, TlsMode::VerifyFull);
        assert_eq!(full.ca.as_deref(), Some("/ca.pem"));
        assert_eq!(full.cert.as_deref(), Some("/me.pem"));
        assert_eq!(full.key.as_deref(), Some("/me.pem"));
        assert!(full.options.is_empty(), "{:?}", full.options);

        assert_eq!(
            endpoint("mongodb://h/db?ssl=true&tlsInsecure=true").tls,
            TlsMode::Require
        );
        assert_eq!(
            endpoint("mongodb://h/db?TLS=true&tlsAllowInvalidHostnames=true").tls,
            TlsMode::VerifyCa
        );
        assert_eq!(endpoint("mongodb://h/db?tls=false").tls, TlsMode::Disable);
        // The IDE's own settings win.
        let own = endpoint(
            "mongodb://h/db?sslmode=require&sslrootcert=/mine.pem&tls=true&tlsCAFile=/theirs.pem",
        );
        assert_eq!(own.tls, TlsMode::Require);
        assert_eq!(own.ca.as_deref(), Some("/mine.pem"));
        // Redis keeps its URL as it is.
        let redis = open(
            "redis://h:6379/2?sslmode=verify-ca&sslcert=/c.pem&sslkey=/k.pem",
            DriverKind::Redis,
        )
        .unwrap()
        .0;
        assert_eq!(redis.tls, TlsMode::VerifyCa);
        assert_eq!(redis.cert.as_deref(), Some("/c.pem"));
        assert_eq!(redis.key.as_deref(), Some("/k.pem"));
    }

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
        // A long string: its start at first, the whole on demand (L-12).
        let long = vec![b'z'; super::redis::STRING_LIMIT + 10];
        session
            .create(DB, b"p:long", &Edit::SetString(long.clone()))
            .unwrap();
        let first = session
            .read(DB, b"p:long", &KeyType::String, &Cursor::Start, 10)
            .unwrap();
        assert!(first.truncated);
        assert_eq!(first.rows[0][0].len(), super::redis::STRING_LIMIT);
        assert_eq!(session.read_string(DB, b"p:long").unwrap(), Some(long));
        assert_eq!(session.read_string(DB, b"p:none").unwrap(), None);
        session.command(DB, "DEL p:long", false).unwrap();

        // Streams on connections of their own (L-13).
        let next = |listener: &mut super::redis_listen::Listener| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(text) = listener.receive().unwrap() {
                    return text;
                }
                assert!(std::time::Instant::now() < deadline, "nothing came");
            }
        };
        let mut news = session.listen("SUBSCRIBE news").unwrap();
        assert_eq!(
            next(&mut news),
            "1) \"subscribe\"\n2) \"news\"\n3) (integer) 1"
        );
        assert_eq!(news.receive().unwrap(), None, "nothing yet");
        let (reply, _) = session
            .command(DB, "PUBLISH news \"hi there\"", false)
            .unwrap();
        assert_eq!(reply, "(integer) 1");
        assert_eq!(
            next(&mut news),
            "1) \"message\"\n2) \"news\"\n3) \"hi there\""
        );
        drop(news);
        let mut monitor = session.listen("MONITOR").unwrap();
        assert_eq!(next(&mut monitor), "OK");
        session.command(DB, "GET p:s", false).unwrap();
        let seen = next(&mut monitor);
        assert!(seen.contains("\"GET\" \"p:s\""), "{seen}");
        drop(monitor);
        assert!(session.listen("GET p:s").is_err());
        // Commands that change the connection: as the console means them.
        let (hello, _) = session.command(DB, "HELLO 3", false).unwrap();
        assert!(hello.contains("\"server\""), "{hello}");
        let (off, _) = session.command(DB, "CLIENT REPLY OFF", false).unwrap();
        assert_eq!(off, "");
        assert_eq!(session.command(DB, "PING", false).unwrap().0, "");
        assert_eq!(
            session.command(DB, "CLIENT REPLY ON", false).unwrap().0,
            "OK"
        );
        assert_eq!(session.command(DB, "PING", false).unwrap().0, "PONG");
        session.command(DB, "CLIENT REPLY SKIP", false).unwrap();
        assert_eq!(session.command(DB, "PING", false).unwrap().0, "");
        assert_eq!(session.command(DB, "PING", false).unwrap().0, "PONG");
        assert_eq!(session.command(DB, "QUIT", false).unwrap().0, "OK");
        assert_eq!(
            session.command(DB, "RESET", false).unwrap(),
            ("RESET".into(), 0)
        );
        assert!(session
            .command(DB, "SYNC", false)
            .unwrap()
            .0
            .starts_with("(error)"));
        // RESP2 still: a string is a bulk string.
        assert_eq!(session.command(DB, "ECHO x", false).unwrap().0, "\"x\"");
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
            .contains("streams"));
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
        let folder = std::path::Path::new(&ca).parent().unwrap().to_path_buf();
        let file = |name: &str| folder.join(name).display().to_string();
        let with = |url: &str, params: &str| {
            let separator = if url.contains('?') { '&' } else { '?' };
            format!("{url}{separator}{params}")
        };
        let client = |cert: &str, key: &str| format!("sslcert={}&sslkey={}", file(cert), file(key));
        // The certificate names localhost, not 127.0.0.1.
        let by_address = |url: &str| url.replace("localhost", "127.0.0.1");
        let full = format!("sslmode=verify-full&sslrootcert={ca}");
        let chain = format!("sslmode=verify-ca&sslrootcert={ca}");
        // The MongoDB server wants a client certificate of the test CA;
        // Redis takes one if sent.
        let mongo_url = with(&mongo_url, &client("client.crt", "client.key"));
        let redis_ping = |url: &str| {
            let mut session = redis::connect(url).unwrap();
            assert_eq!(session.command(0, "PING", false).unwrap().0, "PONG");
        };
        let mongo_ok = |url: &str| {
            let session = mongo::connect(url).unwrap();
            assert!(
                session.version.starts_with("MongoDB 7"),
                "{}",
                session.version
            );
        };

        // verify-full, by the certificate's name.
        redis_ping(&with(&redis_url, &full));
        mongo_ok(&with(&mongo_url, &full));
        // The client key encrypted, in both PEM forms, with its password.
        let mongo_plain = mongo_url.replace(&client("client.crt", "client.key"), "x=1");
        for key in ["client-enc.key", "client-legacy.key"] {
            let encrypted = with(
                &mongo_plain.replace("x=1", &client("client.crt", key)),
                &format!("{full}&sslpassword=gate"),
            );
            mongo_ok(&encrypted);
            let without = mongo_plain.replace("x=1", &client("client.crt", key));
            let error = mongo::connect(&with(&without, &full)).err().unwrap();
            assert!(
                error.message.contains("protected by a password"),
                "{error:?}"
            );
        }
        // Big values both ways through the bridge, and a connection the
        // server closes.
        let mut session = redis::connect(&with(&redis_url, &full)).unwrap();
        let big = vec![b'x'; 3 << 20];
        session.command(9, "DEL big", false).unwrap();
        session
            .create(9, b"big", &super::redis::Edit::SetString(big.clone()))
            .unwrap();
        assert!(session
            .command(9, "STRLEN big", false)
            .unwrap()
            .0
            .contains("3145728"));
        session.command(9, "DEL big", false).unwrap();
        let _ = session.command(0, "CLIENT KILL SKIPME no", false);
        assert!(session.command(0, "PING", false).is_err());
        assert!(!session.is_open());
        drop(session);
        let session = mongo::connect(&with(&mongo_url, &full)).unwrap();
        let _ = session.command("phpide_tls", "{dropDatabase: 1}", false);
        let text = "y".repeat(4 << 20);
        session
            .insert("phpide_tls", "big", doc! { "text": text.clone() })
            .unwrap();
        assert_eq!(
            session
                .count("phpide_tls", "big", &format!("{{text: '{text}'}}"))
                .unwrap(),
            1
        );
        session
            .command("phpide_tls", "{dropDatabase: 1}", false)
            .unwrap();
        drop(session);
        // verify-ca: the chain, by any name.
        redis_ping(&with(&by_address(&redis_url), &chain));
        mongo_ok(&with(&by_address(&mongo_url), &chain));
        // require: encrypted, the certificate not checked.
        redis_ping(&with(&by_address(&redis_url), "sslmode=require"));
        mongo_ok(&with(&by_address(&mongo_url), "sslmode=require"));
        // prefer (the default): these ports speak only TLS, so TLS. (The
        // servers without TLS of the other tests get plain under prefer.)
        redis_ping(&with(&redis_url, "sslmode=prefer"));
        mongo_ok(&mongo_url);

        // verify-full by address: the name does not match, and that is
        // what both say, at once (MongoDB used to wait for its server
        // selection timeout).
        let started = std::time::Instant::now();
        for error in [
            redis::connect(&with(&by_address(&redis_url), &full))
                .err()
                .unwrap(),
            mongo::connect(&with(&by_address(&mongo_url), &full))
                .err()
                .unwrap(),
        ] {
            assert!(
                error.message.contains("not for the name 127.0.0.1"),
                "{error:?}"
            );
            assert!(error.action.contains("verify-ca"), "{error:?}");
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // Another CA.
        let other_ca = format!("sslmode=verify-ca&sslrootcert={}", file("stranger-ca.crt"));
        let error = redis::connect(&with(&redis_url, &other_ca)).err().unwrap();
        assert!(
            error.message.contains("not signed by a trusted CA"),
            "{error:?}"
        );
        // Without TLS, a server that takes only TLS refuses.
        let quick = "serverSelectionTimeoutMS=2000";
        assert!(redis::connect(&with(&redis_url, "sslmode=disable")).is_err());
        assert!(mongo::connect(&with(&mongo_url, &format!("sslmode=disable&{quick}"))).is_err());

        // Client certificates: one of the server's CA goes in; none, or a
        // stranger's, is refused in so many words.
        redis_ping(&with(
            &redis_url,
            &format!("{full}&{}", client("client.crt", "client.key")),
        ));
        let bare = with(&std::env::var("PHPIDE_TEST_MONGO_TLS_URL").unwrap(), &full);
        let error = mongo::connect(&bare).err().unwrap();
        assert!(error.message.contains("client certificate"), "{error:?}");
        assert!(error.action.contains("sslcert"), "{error:?}");
        let strangers = client("stranger.crt", "stranger.key");
        for error in [
            redis::connect(&with(&redis_url, &format!("{full}&{strangers}")))
                .err()
                .unwrap(),
            mongo::connect(&with(&bare, &strangers)).err().unwrap(),
        ] {
            assert!(error.message.contains("refused"), "{error:?}");
            assert!(error.action.contains("sslcert"), "{error:?}");
        }
        // The certificate and its key in one file.
        mongo_ok(&with(&bare, &client("client.pem", "client.pem")));
        // A key that is not there says so.
        let error = redis::connect(&with(
            &redis_url,
            &format!("{full}&{}", client("client.crt", "nonexistent.key")),
        ))
        .err()
        .unwrap();
        assert!(error.message.contains("nonexistent.key"), "{error:?}");

        // Replica set discovery: the driver does TLS itself, with the
        // certificate and key in one file.
        let discovery = with(&bare, &format!("directConnection=false&{quick}"));
        mongo_ok(&with(&discovery, &client("client.pem", "client.pem")));
        let error = mongo::connect(&with(&discovery, &client("client.crt", "client.key")))
            .err()
            .unwrap();
        assert!(error.message.contains("one file"), "{error:?}");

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
    fn mongosh_javascript_on_the_server() {
        let Some(url) = url("PHPIDE_TEST_MONGO_URL", "MongoDB") else {
            return;
        };
        let session = mongo::connect(&url).unwrap();
        const DB: &str = "phpide_mongosh_test";
        let run = |code: &str| session.shell(DB, code, false).unwrap().0;
        run("db.dropDatabase()");
        // Inserts with the shell's types, a cursor printed 20 at a time,
        // `it` for the rest (getMore in the shell's own session).
        let inserted = run(
            "const docs = []\nfor (let i = 0; i < 25; i++) docs.push({ _id: i, name: 'n' + i, \
             at: ISODate('2024-01-0' + (1 + i % 9) + 'T00:00:00Z'), big: NumberLong(i) })\n\
             db.people.insertMany(docs).acknowledged",
        );
        assert_eq!(inserted, "true");
        let page = run("db.people.find({}, { name: 1 }).sort({ _id: 1 }).batchSize(5)");
        assert!(page.starts_with("[\n  { _id: 0, name: 'n0' },"), "{page}");
        assert!(page.ends_with("Type \"it\" for more"), "{page}");
        let rest = run("it");
        assert!(rest.contains("{ _id: 24, name: 'n24' }"), "{rest}");
        assert!(!rest.contains("Type"), "{rest}");
        assert_eq!(run("db.people.countDocuments({ _id: { $gte: 10 } })"), "15");
        assert_eq!(run("db.people.findOne({ _id: 3 }).big"), "Long('3')");
        assert_eq!(
            run("db.people.updateMany({ _id: { $lt: 5 } }, { $set: { kid: true } }).modifiedCount"),
            "5"
        );
        assert_eq!(
            run("db.people.aggregate([{ $match: { kid: true } }, { $count: 'n' }]).toArray()[0].n"),
            "5"
        );
        assert_eq!(run("db.people.deleteOne({ _id: 0 }).deletedCount"), "1");
        assert_eq!(
            run("db.people.createIndex({ name: 1 }, { unique: true })"),
            "'name_1'"
        );
        assert!(run("db.people.getIndexes().map(i => i.name)").contains("'name_1'"));
        let dupe = run("db.people.insertOne({ _id: 99, name: 'n1' })");
        assert!(
            dupe.starts_with("error: MongoServerError: E11000"),
            "{dupe}"
        );
        assert!(run("show collections").contains("people"));
        assert!(run("show dbs").contains(DB));
        // `use` and the databases' own names.
        let (switched, db) = session
            .shell(DB, "use phpide_mongosh_other", false)
            .unwrap();
        assert_eq!(
            (switched.as_str(), db.as_str()),
            (
                "switched to db phpide_mongosh_other",
                "phpide_mongosh_other"
            )
        );
        assert_eq!(
            session
                .shell("phpide_mongosh_other", "db.getName()", false)
                .unwrap()
                .0,
            "'phpide_mongosh_other'"
        );
        // The console's database chosen again.
        assert_eq!(run("db.getName()"), format!("'{DB}'"));
        // Read-only: reads only.
        let refused = session.shell(DB, "db.people.drop()", true).unwrap().0;
        assert!(refused.contains("read-only: drop"), "{refused}");
        assert_eq!(
            session
                .shell(DB, "db.people.estimatedDocumentCount()", true)
                .unwrap()
                .0,
            "24"
        );
        run("db.dropDatabase()");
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
        // The view made system.views: the server's, listed last (L-15).
        assert_eq!(
            kinds.last(),
            Some(&("system.views", CollectionKind::System)),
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
        // The age only: the generated _id can have "31" in it too.
        let text = mongo::doc_text(&original).replace("\"age\": 31", "\"age\": 32");
        assert!(text.contains("\"age\": 32"), "{text}");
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
