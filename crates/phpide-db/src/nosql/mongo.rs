//! MongoDB (Phase 22): databases, collections and indexes; `find` and
//! `aggregate` with filters in JSON (the shell's syntax also works:
//! unquoted keys, `ObjectId("…")`, `ISODate("…")`…), explain, document
//! editing by `_id` and JSON export and import; the console runs mongosh's
//! JavaScript ([`super::mongosh`]) or a command as JSON.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

pub use mongodb::bson;
use mongodb::bson::{doc, Bson, Document};
use mongodb::options::{ClientOptions, ServerAddress, Tls, TlsOptions};
use mongodb::sync::{Client, Collection};
use phpide_core::{Component, ErrorKind, IdeError};

use super::tls_bridge::{self, Local, TlsBridge};
use super::{nosql_error, open, Endpoint, ExportReport, ImportReport};
use crate::contracts::DriverKind;
use crate::datasource::{percent_encode, TlsMode};
use crate::tunnel::SshTunnel;

/// The longest a query runs on the server (`maxTimeMS`).
const QUERY_TIME: Duration = Duration::from_secs(120);
/// Documents per page.
pub const PAGE: usize = 50;
/// Documents per `insert_many` of an import.
const IMPORT_BATCH: usize = 1000;
/// MongoDB's code for a duplicate key.
const DUPLICATE_KEY: i32 = 11000;
/// MongoDB's code for "not authorized".
const UNAUTHORIZED: i32 = 13;

fn mongo_error(operation: &str, error: mongodb::error::Error) -> IdeError {
    IdeError::new(
        Component::Db,
        operation.to_string(),
        ErrorKind::Io,
        error_text(&error),
        "check the connection and the query",
    )
    .with_detail(error.to_string())
}

fn input_error(operation: &str, what: &str, message: String) -> IdeError {
    nosql_error(
        operation,
        format!("{what}: {message}"),
        "write JSON, e.g. {\"name\": \"value\"}",
    )
}

/// A driver error in a line or two (the server's own message when there
/// is one).
pub fn error_text(error: &mongodb::error::Error) -> String {
    use mongodb::error::{ErrorKind as Kind, WriteFailure};
    let text = match error.kind.as_ref() {
        Kind::Command(command) => format!("{}: {}", command.code_name, command.message),
        Kind::Write(WriteFailure::WriteError(write)) => write.message.clone(),
        Kind::Write(WriteFailure::WriteConcernError(concern)) => concern.message.clone(),
        Kind::InsertMany(failure) => failure
            .write_errors
            .as_ref()
            .and_then(|errors| errors.first())
            .map(|error| error.message.clone())
            .unwrap_or_else(|| error.to_string()),
        _ => error.to_string(),
    };
    let text = text.trim().to_string();
    if text.chars().count() > 600 {
        let cut: String = text.chars().take(600).collect();
        format!("{cut}…")
    } else {
        text
    }
}

fn error_code(error: &mongodb::error::Error) -> Option<i32> {
    match error.kind.as_ref() {
        mongodb::error::ErrorKind::Command(command) => Some(command.code),
        _ => None,
    }
}

/// A connected MongoDB.
pub struct MongoSession {
    client: Client,
    /// The data source's database.
    pub default_db: String,
    /// `MongoDB 7.0.14`.
    pub version: String,
    /// The console's JavaScript (mongosh), made on its first command.
    shell: std::cell::RefCell<Option<super::mongosh::Shell>>,
    /// The database the shell was last left in.
    shell_db: std::cell::RefCell<String>,
    /// TLS (dropped before the tunnel it goes through).
    _bridge: Option<TlsBridge>,
    _tunnel: Option<SshTunnel>,
}

/// The client's settings, and the TLS bridge it connects to (if any).
fn client_options(endpoint: &Endpoint) -> Result<(ClientOptions, Option<TlsBridge>), IdeError> {
    let userinfo = match (endpoint.user.as_str(), endpoint.password.as_deref()) {
        ("", _) => String::new(),
        (user, Some(password)) => {
            format!("{}:{}@", percent_encode(user), percent_encode(password))
        }
        (user, None) => format!("{}@", percent_encode(user)),
    };
    let host = if endpoint.host.contains(':') {
        format!("[{}]", endpoint.host)
    } else {
        endpoint.host.clone()
    };
    let query: Vec<String> = endpoint
        .options
        .iter()
        .map(|(name, value)| format!("{name}={}", percent_encode(value)))
        .collect();
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{}", query.join("&"))
    };
    let uri = format!(
        "mongodb://{userinfo}{host}:{}/{}{query}",
        endpoint.port,
        percent_encode(&endpoint.database)
    );
    let mut options = ClientOptions::parse(uri.as_str())
        .run()
        .map_err(|error| mongo_error("mongo.url", error))?;
    options.app_name = Some("PHP IDE".into());
    options
        .connect_timeout
        .get_or_insert(Duration::from_secs(10));
    options
        .server_selection_timeout
        .get_or_insert(Duration::from_secs(10));
    let given = |name: &str| {
        endpoint
            .options
            .keys()
            .any(|key| key.eq_ignore_ascii_case(name))
    };
    // One host (maybe through a tunnel): talk to it, not to the replica
    // set members it names.
    if !given("directConnection") && !given("replicaSet") && !given("loadBalanced") {
        options.direct_connection = Some(true);
    }
    // One server (or a load balancer): TLS through the bridge.
    if options.direct_connection == Some(true) || options.load_balanced == Some(true) {
        let bridge = tls_bridge::open(endpoint)?;
        if let Some(bridge) = &bridge {
            options.hosts = vec![match bridge.local() {
                #[cfg(unix)]
                Local::Socket(path) => ServerAddress::Unix { path: path.clone() },
                Local::Port(port) => ServerAddress::Tcp {
                    host: "127.0.0.1".into(),
                    port: Some(*port),
                },
            }];
        }
        options.tls = Some(Tls::Disabled);
        return Ok((options, bridge));
    }
    // Replica set discovery: the driver goes on to the members it learns
    // of, so it does TLS itself (its rustls checks the name even under
    // verify-ca).
    options.tls = Some(if tls_bridge::speaks_tls(endpoint)? {
        let mut tls = TlsOptions::default();
        match endpoint.tls {
            TlsMode::Prefer | TlsMode::Require => tls.allow_invalid_certificates = Some(true),
            _ => tls.ca_file_path = endpoint.ca.as_ref().map(PathBuf::from),
        }
        match (&endpoint.cert, &endpoint.key) {
            (None, None) => {}
            (Some(cert), Some(key)) if cert == key => {
                tls.cert_key_file_path = Some(PathBuf::from(cert));
                tls.tls_certificate_key_file_password = endpoint
                    .key_password
                    .as_ref()
                    .map(|password| password.as_bytes().to_vec());
            }
            _ => {
                return Err(nosql_error(
                    "mongo.tls",
                    "with replica set discovery the client certificate and its key must be one file",
                    "put both in one PEM file and set it as sslcert and sslkey, or use directConnection=true",
                ))
            }
        }
        Tls::Enabled(tls)
    } else {
        Tls::Disabled
    });
    Ok((options, None))
}

/// Connects to the MongoDB of a data source URL.
pub fn connect(url: &str) -> Result<MongoSession, IdeError> {
    crate::tls::install_provider();
    let (endpoint, tunnel) = open(url, DriverKind::MongoDb)?;
    let (options, bridge) = client_options(&endpoint)?;
    let client =
        Client::with_options(options).map_err(|error| mongo_error("mongo.connect", error))?;
    let info = client
        .database("admin")
        .run_command(doc! { "buildInfo": 1 })
        .run()
        .map_err(|error| {
            // What the bridge saw says more than a server selection timeout.
            bridge
                .as_ref()
                .and_then(TlsBridge::failure)
                .unwrap_or_else(|| mongo_error("mongo.connect", error))
        })?;
    let version = format!("MongoDB {}", info.get_str("version").unwrap_or("?"));
    Ok(MongoSession {
        client,
        default_db: endpoint.database.clone(),
        version,
        shell: Default::default(),
        shell_db: Default::default(),
        _bridge: bridge,
        _tunnel: tunnel,
    })
}

/// Test Connection: opens, reads the version, closes.
pub fn test(url: &str) -> Result<String, IdeError> {
    crate::tls::install_provider();
    connect(url).map(|session| session.version)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbInfo {
    pub name: String,
    /// Bytes on disk (0 when unknown).
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionKind {
    Collection,
    View,
    TimeSeries,
    /// The server's own (`system.views`, `system.profile`, `system.js`,
    /// `system.buckets.*`): listed last, apart from the user's (L-15).
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionInfo {
    pub name: String,
    pub kind: CollectionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    /// The key pattern as JSON (`{"email": 1}`).
    pub keys: String,
    pub unique: bool,
    pub sparse: bool,
    /// TTL indexes: seconds after which documents expire.
    pub expire_after: Option<u64>,
}

/// A `find`, as the collection tab's fields have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindQuery {
    pub filter: String,
    pub projection: String,
    pub sort: String,
    pub skip: u64,
    pub limit: usize,
}

impl Default for FindQuery {
    fn default() -> Self {
        FindQuery {
            filter: String::new(),
            projection: String::new(),
            sort: String::new(),
            skip: 0,
            limit: PAGE,
        }
    }
}

/// A page of documents.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub docs: Vec<Document>,
    /// More documents follow.
    pub more: bool,
}

/// What `explain` says.
#[derive(Debug, Clone, PartialEq)]
pub struct Explain {
    /// The whole answer, as JSON.
    pub text: String,
    /// The winning plan, a stage per line (the first runs last), then the
    /// execution figures.
    pub summary: Vec<String>,
    /// The plan reads the whole collection.
    pub collection_scan: bool,
}

/// What to explain.
pub enum ExplainOf<'a> {
    Find(&'a FindQuery),
    Aggregate(&'a [Document]),
}

/// Commands a read-only data source's console allows.
pub(crate) const READ_COMMANDS: &[&str] = &[
    "aggregate",
    "buildInfo",
    "collStats",
    "connectionStatus",
    "count",
    "currentOp",
    "dataSize",
    "dbHash",
    "dbStats",
    "distinct",
    "explain",
    "find",
    "getLog",
    "getMore",
    "getParameter",
    "hello",
    "hostInfo",
    "isMaster",
    "listCollections",
    "listDatabases",
    "listIndexes",
    "ping",
    "replSetGetStatus",
    "serverStatus",
    "top",
    "validate",
];

fn writes(pipeline: &[Document]) -> bool {
    pipeline
        .iter()
        .any(|stage| stage.contains_key("$out") || stage.contains_key("$merge"))
}

impl MongoSession {
    fn collection(&self, db: &str, collection: &str) -> Collection<Document> {
        self.client.database(db).collection(collection)
    }

    /// The databases the user may see (the data source's own at least).
    pub fn databases(&self) -> Result<Vec<DbInfo>, IdeError> {
        let mut list = match self
            .client
            .list_databases()
            .authorized_databases(true)
            .run()
        {
            Ok(list) => list
                .into_iter()
                .map(|database| DbInfo {
                    name: database.name,
                    size: database.size_on_disk,
                })
                .collect(),
            Err(error)
                if error_code(&error) == Some(UNAUTHORIZED) && !self.default_db.is_empty() =>
            {
                Vec::new()
            }
            Err(error) => return Err(mongo_error("mongo.databases", error)),
        };
        if !self.default_db.is_empty() && !list.iter().any(|db| db.name == self.default_db) {
            list.push(DbInfo {
                name: self.default_db.clone(),
                size: 0,
            });
        }
        list.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(list)
    }

    pub fn collections(&self, db: &str) -> Result<Vec<CollectionInfo>, IdeError> {
        use mongodb::results::CollectionType;
        let database = self.client.database(db);
        let mut list: Vec<CollectionInfo> = match database.list_collections().run() {
            Ok(cursor) => cursor
                .map(|spec| {
                    spec.map(|spec| CollectionInfo {
                        kind: match spec.collection_type {
                            CollectionType::View => CollectionKind::View,
                            CollectionType::Timeseries => CollectionKind::TimeSeries,
                            _ => CollectionKind::Collection,
                        },
                        name: spec.name,
                    })
                })
                .collect::<Result<_, _>>()
                .map_err(|error| mongo_error("mongo.collections", error))?,
            // Users who may only read some collections.
            Err(error) if error_code(&error) == Some(UNAUTHORIZED) => database
                .list_collection_names()
                .authorized_collections(true)
                .run()
                .map_err(|error| mongo_error("mongo.collections", error))?
                .into_iter()
                .map(|name| CollectionInfo {
                    name,
                    kind: CollectionKind::Collection,
                })
                .collect(),
            Err(error) => return Err(mongo_error("mongo.collections", error)),
        };
        for collection in &mut list {
            if collection.name.starts_with("system.") {
                collection.kind = CollectionKind::System;
            }
        }
        list.sort_by(|a, b| {
            (a.kind == CollectionKind::System, &a.name)
                .cmp(&(b.kind == CollectionKind::System, &b.name))
        });
        Ok(list)
    }

    pub fn indexes(&self, db: &str, collection: &str) -> Result<Vec<IndexInfo>, IdeError> {
        let cursor = self
            .collection(db, collection)
            .list_indexes()
            .run()
            .map_err(|error| mongo_error("mongo.indexes", error))?;
        let mut list = Vec::new();
        for index in cursor {
            let index = index.map_err(|error| mongo_error("mongo.indexes", error))?;
            let options = index.options.unwrap_or_default();
            list.push(IndexInfo {
                name: options.name.unwrap_or_default(),
                keys: compact(&Bson::Document(index.keys)),
                unique: options.unique.unwrap_or(false),
                sparse: options.sparse.unwrap_or(false),
                expire_after: options.expire_after.map(|after| after.as_secs()),
            });
        }
        Ok(list)
    }

    /// A page of `find`.
    pub fn find(&self, db: &str, collection: &str, query: &FindQuery) -> Result<Page, IdeError> {
        let filter = parse_doc(&query.filter)
            .map_err(|message| input_error("mongo.find", "filter", message))?;
        let projection = parse_doc(&query.projection)
            .map_err(|message| input_error("mongo.find", "projection", message))?;
        let sort =
            parse_doc(&query.sort).map_err(|message| input_error("mongo.find", "sort", message))?;
        let limit = query.limit.max(1);
        let target = self.collection(db, collection);
        let mut find = target
            .find(filter)
            .skip(query.skip)
            .limit(limit as i64 + 1)
            .max_time(QUERY_TIME);
        if !projection.is_empty() {
            find = find.projection(projection);
        }
        if !sort.is_empty() {
            find = find.sort(sort);
        }
        let cursor = find
            .run()
            .map_err(|error| mongo_error("mongo.find", error))?;
        page(cursor, limit, "mongo.find")
    }

    /// How many documents match `filter` (estimated when there is none).
    pub fn count(&self, db: &str, collection: &str, filter: &str) -> Result<u64, IdeError> {
        let filter =
            parse_doc(filter).map_err(|message| input_error("mongo.count", "filter", message))?;
        let collection = self.collection(db, collection);
        let counted = if filter.is_empty() {
            collection
                .estimated_document_count()
                .max_time(QUERY_TIME)
                .run()
        } else {
            collection
                .count_documents(filter)
                .max_time(QUERY_TIME)
                .run()
        };
        counted.map_err(|error| mongo_error("mongo.count", error))
    }

    /// The first `limit` results of a pipeline. `$out` and `$merge` write:
    /// refused on a read-only data source.
    pub fn aggregate(
        &self,
        db: &str,
        collection: &str,
        pipeline: &[Document],
        limit: usize,
        read_only: bool,
    ) -> Result<Page, IdeError> {
        if read_only && writes(pipeline) {
            return Err(nosql_error(
                "mongo.aggregate",
                "the data source is read-only: $out and $merge are not allowed",
                "remove the stage",
            ));
        }
        let cursor = self
            .collection(db, collection)
            .aggregate(pipeline.to_vec())
            .allow_disk_use(true)
            .max_time(QUERY_TIME)
            .run()
            .map_err(|error| mongo_error("mongo.aggregate", error))?;
        page(cursor, limit.max(1), "mongo.aggregate")
    }

    /// The server's plan for a `find` or a pipeline, with what running it
    /// took (a pipeline that writes is planned only, not run).
    pub fn explain(
        &self,
        db: &str,
        collection: &str,
        of: ExplainOf<'_>,
    ) -> Result<Explain, IdeError> {
        let (inner, verbosity) = match of {
            ExplainOf::Find(query) => {
                let mut find = doc! { "find": collection };
                for (field, text) in [
                    ("filter", &query.filter),
                    ("projection", &query.projection),
                    ("sort", &query.sort),
                ] {
                    let value = parse_doc(text)
                        .map_err(|message| input_error("mongo.explain", field, message))?;
                    if !value.is_empty() {
                        find.insert(field, value);
                    }
                }
                if query.skip > 0 {
                    find.insert("skip", query.skip as i64);
                }
                find.insert("limit", query.limit.max(1) as i64);
                (find, "executionStats")
            }
            ExplainOf::Aggregate(pipeline) => {
                let verbosity = if writes(pipeline) {
                    "queryPlanner"
                } else {
                    "executionStats"
                };
                let stages: Vec<Bson> = pipeline.iter().cloned().map(Bson::Document).collect();
                (
                    doc! { "aggregate": collection, "pipeline": stages, "cursor": {} },
                    verbosity,
                )
            }
        };
        let answer = self
            .client
            .database(db)
            .run_command(doc! { "explain": inner, "verbosity": verbosity })
            .run()
            .map_err(|error| mongo_error("mongo.explain", error))?;
        Ok(explain_summary(answer))
    }

    /// Inserts a document; its `_id` (the server makes one when it has
    /// none).
    pub fn insert(&self, db: &str, collection: &str, document: Document) -> Result<Bson, IdeError> {
        self.collection(db, collection)
            .insert_one(document)
            .run()
            .map(|result| result.inserted_id)
            .map_err(|error| mongo_error("mongo.insert", error))
    }

    /// Replaces the document with this `_id`; false when it is gone.
    pub fn replace(
        &self,
        db: &str,
        collection: &str,
        id: &Bson,
        document: Document,
    ) -> Result<bool, IdeError> {
        if let Some(new) = document.get("_id") {
            if new != id {
                return Err(nosql_error(
                    "mongo.replace",
                    "the _id of a document cannot change",
                    "insert a copy with the new _id and delete this one",
                ));
            }
        }
        self.collection(db, collection)
            .replace_one(doc! { "_id": id.clone() }, document)
            .run()
            .map(|result| result.matched_count == 1)
            .map_err(|error| mongo_error("mongo.replace", error))
    }

    /// Deletes the document with this `_id`; false when it was gone.
    pub fn delete(&self, db: &str, collection: &str, id: &Bson) -> Result<bool, IdeError> {
        self.collection(db, collection)
            .delete_one(doc! { "_id": id.clone() })
            .run()
            .map(|result| result.deleted_count == 1)
            .map_err(|error| mongo_error("mongo.delete", error))
    }

    /// Runs a database command (`{"dbStats": 1}`) and answers its reply as
    /// JSON. A server error is an answer; a lost connection is an error.
    /// Runs mongosh JavaScript in `db` (L-14): what it printed, and the
    /// database in use after it (`use other`).
    pub fn shell(
        &self,
        db: &str,
        code: &str,
        read_only: bool,
    ) -> Result<(String, String), IdeError> {
        let mut shell = self.shell.borrow_mut();
        if shell.is_none() {
            let client = self.client.clone();
            // One session for the shell: a cursor's getMore must come in
            // the session that opened it.
            let session = std::cell::RefCell::new(None::<mongodb::sync::ClientSession>);
            let runner: super::mongosh::Runner = Box::new(move |db, command| {
                let failed =
                    |error: mongodb::error::Error| (error_text(&error), error_code(&error));
                let mut session = session.borrow_mut();
                if session.is_none() {
                    *session = Some(client.start_session().run().map_err(failed)?);
                }
                let database = client.database(db);
                let ran = database
                    .run_command(command.clone())
                    .session(session.as_mut().expect("made above"))
                    .run();
                match ran {
                    // The server let the session go (NoSuchSession): a new
                    // one, once.
                    Err(error) if error_code(&error) == Some(206) => {
                        *session = Some(client.start_session().run().map_err(failed)?);
                        database
                            .run_command(command)
                            .session(session.as_mut().expect("made above"))
                            .run()
                            .map_err(failed)
                    }
                    other => other.map_err(failed),
                }
            });
            *shell = Some(super::mongosh::Shell::new(db, runner)?);
            *self.shell_db.borrow_mut() = db.to_string();
        }
        let shell = shell.as_mut().expect("made above");
        // The console's database chosen elsewhere.
        if *self.shell_db.borrow() != db {
            shell.run(&format!("use {db}"), read_only)?;
        }
        let (output, now) = shell.run(code, read_only)?;
        *self.shell_db.borrow_mut() = now.clone();
        Ok((output, now))
    }

    pub fn command(&self, db: &str, text: &str, read_only: bool) -> Result<String, IdeError> {
        let command =
            parse_doc(text).map_err(|message| input_error("mongo.command", "command", message))?;
        let Some(name) = command.keys().next().cloned() else {
            return Err(nosql_error(
                "mongo.command",
                "the command is empty",
                "write one, e.g. {\"dbStats\": 1}",
            ));
        };
        if read_only {
            let pipeline_writes = command
                .get_array("pipeline")
                .map(|stages| {
                    stages.iter().any(|stage| {
                        stage.as_document().is_some_and(|stage| {
                            stage.contains_key("$out") || stage.contains_key("$merge")
                        })
                    })
                })
                .unwrap_or(false);
            if !READ_COMMANDS.contains(&name.as_str()) || pipeline_writes {
                return Ok(format!(
                    "error: the data source is read-only: {name} is not allowed"
                ));
            }
        }
        match self.client.database(db).run_command(command).run() {
            Ok(reply) => Ok(doc_text(&reply)),
            Err(error) if error_code(&error).is_some() => {
                Ok(format!("error: {}", error_text(&error)))
            }
            Err(error) => Err(mongo_error("mongo.command", error)),
        }
    }

    /// Writes the documents matching `filter` as JSON: an array, or one
    /// document per line (`lines`); relaxed extended JSON, or canonical
    /// (every type kept). `progress` gets the documents written and stops
    /// the export.
    #[allow(clippy::too_many_arguments)]
    pub fn export_json(
        &self,
        db: &str,
        collection: &str,
        filter: &str,
        lines: bool,
        canonical: bool,
        out: &mut dyn Write,
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<ExportReport, IdeError> {
        let io = |error: std::io::Error| {
            nosql_error("mongo.export", error.to_string(), "check the file")
        };
        let filter =
            parse_doc(filter).map_err(|message| input_error("mongo.export", "filter", message))?;
        let cursor = self
            .collection(db, collection)
            .find(filter)
            .batch_size(1000)
            .run()
            .map_err(|error| mongo_error("mongo.export", error))?;
        let mut report = ExportReport::default();
        if !lines {
            writeln!(out, "[").map_err(io)?;
        }
        for document in cursor {
            let document = document.map_err(|error| mongo_error("mongo.export", error))?;
            let value = Bson::Document(document);
            let json = if canonical {
                value.into_canonical_extjson()
            } else {
                value.into_relaxed_extjson()
            };
            if lines {
                writeln!(out, "{json}").map_err(io)?;
            } else {
                if report.items > 0 {
                    writeln!(out, ",").map_err(io)?;
                }
                write!(out, "  {json}").map_err(io)?;
            }
            report.items += 1;
            if report.items % 1000 == 0 && !progress(report.items) {
                report.cancelled = true;
                return Ok(report);
            }
        }
        if !lines {
            if report.items > 0 {
                writeln!(out).map_err(io)?;
            }
            writeln!(out, "]").map_err(io)?;
        }
        progress(report.items);
        Ok(report)
    }

    /// Inserts the documents of a JSON array or of JSON lines. A document
    /// whose `_id` is already there is skipped, or replaced with `replace`;
    /// one that fails is reported and the rest go on.
    pub fn import_json(
        &self,
        db: &str,
        collection: &str,
        text: &str,
        replace: bool,
        progress: &mut dyn FnMut(usize) -> bool,
    ) -> Result<ImportReport, IdeError> {
        let entries = parse_documents(text).map_err(|message| {
            nosql_error(
                "mongo.import",
                message,
                "use a JSON array of documents or one document per line",
            )
        })?;
        let collection = self.collection(db, collection);
        let mut report = ImportReport::default();
        let mut batch: Vec<(usize, Document)> = Vec::new();
        let total = entries.len();
        for (done, (position, entry)) in entries.into_iter().enumerate() {
            match entry {
                Ok(document) => batch.push((position, document)),
                Err(message) => report.failed.push((position, message)),
            }
            if batch.len() == IMPORT_BATCH || done + 1 == total {
                self.insert_batch(
                    &collection,
                    std::mem::take(&mut batch),
                    replace,
                    &mut report,
                )?;
                if !progress(done + 1) {
                    report.cancelled = true;
                    return Ok(report);
                }
            }
        }
        progress(total);
        Ok(report)
    }

    fn insert_batch(
        &self,
        collection: &Collection<Document>,
        batch: Vec<(usize, Document)>,
        replace: bool,
        report: &mut ImportReport,
    ) -> Result<(), IdeError> {
        if batch.is_empty() {
            return Ok(());
        }
        let documents: Vec<&Document> = batch.iter().map(|(_, document)| document).collect();
        let errors = match collection.insert_many(documents).ordered(false).run() {
            Ok(_) => Vec::new(),
            Err(error) => match error.kind.as_ref() {
                mongodb::error::ErrorKind::InsertMany(failure)
                    if failure.write_concern_error.is_none() =>
                {
                    failure.write_errors.clone().unwrap_or_default()
                }
                _ => return Err(mongo_error("mongo.import", error)),
            },
        };
        report.created += (batch.len() - errors.len()) as u64;
        for error in errors {
            let Some((position, document)) = batch.get(error.index) else {
                continue;
            };
            // Only an `_id` already there is skipped or replaced; another
            // unique index refusing the document is a failure.
            let same_id = error.code == DUPLICATE_KEY && error.message.contains("index: _id_ ");
            if !same_id {
                report.failed.push((*position, error.message));
            } else if !replace {
                report.skipped += 1;
            } else {
                let id = document.get("_id").cloned().unwrap_or(Bson::Null);
                match collection
                    .replace_one(doc! { "_id": id }, document)
                    .upsert(true)
                    .run()
                {
                    Ok(_) => report.replaced += 1,
                    Err(error) => report.failed.push((*position, error_text(&error))),
                }
            }
        }
        Ok(())
    }
}

/// Up to `limit` documents of a cursor and whether more follow.
fn page(
    cursor: mongodb::sync::Cursor<Document>,
    limit: usize,
    operation: &str,
) -> Result<Page, IdeError> {
    let mut docs = Vec::new();
    for document in cursor {
        docs.push(document.map_err(|error| mongo_error(operation, error))?);
        if docs.len() > limit {
            break;
        }
    }
    let more = docs.len() > limit;
    docs.truncate(limit);
    Ok(Page { docs, more })
}

/// A document of an import, or why it could not be read, at its position.
pub type Entry = (usize, Result<Document, String>);

/// The documents of a JSON array or of JSON lines, each with its position
/// (the index in the array, or the line, from 0) or why it could not be
/// read.
pub fn parse_documents(text: &str) -> Result<Vec<Entry>, String> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('[') {
        let items: Vec<Result<Bson, String>> =
            match serde_json::from_str::<Vec<serde_json::Value>>(trimmed) {
                Ok(items) => items
                    .into_iter()
                    .map(|item| Bson::try_from(item).map_err(|error| error.to_string()))
                    .collect(),
                Err(_) => match parse_value(trimmed)? {
                    Bson::Array(items) => items.into_iter().map(Ok).collect(),
                    _ => return Err("expected an array of documents".into()),
                },
            };
        return Ok(items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let document = item.and_then(|item| match item {
                    Bson::Document(document) => Ok(document),
                    _ => Err("not a document".to_string()),
                });
                (index, document)
            })
            .collect());
    }
    Ok(text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            let line = line.trim_start_matches('\u{feff}');
            (index, parse_doc(line))
        })
        .collect())
}

/// A value from JSON or extended JSON (`{"$oid": "…"}`), or from the
/// shell's syntax.
pub fn parse_value(text: &str) -> Result<Bson, String> {
    let json = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(json) => json,
        Err(strict) => {
            let converted = shell_json(text)?;
            serde_json::from_str(&converted).map_err(|_| strict.to_string())?
        }
    };
    Bson::try_from(json).map_err(|error| error.to_string())
}

/// A document from JSON (empty text: an empty document).
pub fn parse_doc(text: &str) -> Result<Document, String> {
    if text.trim().is_empty() {
        return Ok(Document::new());
    }
    match parse_value(text.trim())? {
        Bson::Document(document) => Ok(document),
        _ => Err("expected a document: {…}".into()),
    }
}

/// A pipeline: an array of stages (one stage alone also works).
pub fn parse_pipeline(text: &str) -> Result<Vec<Document>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match parse_value(text.trim())? {
        Bson::Array(stages) => stages
            .into_iter()
            .enumerate()
            .map(|(index, stage)| match stage {
                Bson::Document(stage) => Ok(stage),
                _ => Err(format!("stage {} is not a document", index + 1)),
            })
            .collect(),
        Bson::Document(stage) => Ok(vec![stage]),
        _ => Err("expected an array of stages: [{…}, …]".into()),
    }
}

/// The document as relaxed extended JSON, indented (to read and edit).
pub fn doc_text(document: &Document) -> String {
    let json = Bson::Document(document.clone()).into_relaxed_extjson();
    serde_json::to_string_pretty(&json).unwrap_or_default()
}

/// A value as one line of JSON.
pub fn compact(value: &Bson) -> String {
    value.clone().into_relaxed_extjson().to_string()
}

/// After editing a document as JSON: numbers that JSON cannot tell apart
/// keep their type (a 64-bit integer stays one, a double stays a double).
pub fn restore_types(original: &Bson, edited: Bson) -> Bson {
    match (original, edited) {
        (Bson::Int64(_), Bson::Int32(value)) => Bson::Int64(value.into()),
        (Bson::Double(_), Bson::Int32(value)) => Bson::Double(value.into()),
        (Bson::Double(_), Bson::Int64(value)) => Bson::Double(value as f64),
        (Bson::Document(old), Bson::Document(new)) => Bson::Document(
            new.into_iter()
                .map(|(key, value)| {
                    let value = match old.get(&key) {
                        Some(before) => restore_types(before, value),
                        None => value,
                    };
                    (key, value)
                })
                .collect(),
        ),
        (Bson::Array(old), Bson::Array(new)) => Bson::Array(
            new.into_iter()
                .enumerate()
                .map(|(index, value)| match old.get(index) {
                    Some(before) => restore_types(before, value),
                    None => value,
                })
                .collect(),
        ),
        (_, edited) => edited,
    }
}

/// The text of a value in a grid cell.
pub fn value_text(value: &Bson) -> String {
    let text = match value {
        Bson::String(text) => text.clone(),
        Bson::Null => "null".into(),
        Bson::Boolean(value) => value.to_string(),
        Bson::Int32(value) => value.to_string(),
        Bson::Int64(value) => value.to_string(),
        Bson::Double(value) => double_text(*value),
        Bson::ObjectId(id) => format!("ObjectId(\"{}\")", id.to_hex()),
        Bson::DateTime(date) => date
            .try_to_rfc3339_string()
            .unwrap_or_else(|_| format!("Date({})", date.timestamp_millis())),
        Bson::Decimal128(_) => match value.clone().into_relaxed_extjson() {
            serde_json::Value::Object(map) => map
                .get("$numberDecimal")
                .and_then(|text| text.as_str())
                .unwrap_or_default()
                .to_string(),
            other => other.to_string(),
        },
        other => compact(other),
    };
    if text.chars().count() > 1000 {
        let cut: String = text.chars().take(1000).collect();
        format!("{cut}…")
    } else {
        text
    }
}

fn double_text(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.1}")
    } else {
        value.to_string()
    }
}

/// The type of a value, as the shell names it.
pub fn type_name(value: &Bson) -> &'static str {
    match value {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Array(_) => "array",
        Bson::Document(_) => "object",
        Bson::Boolean(_) => "bool",
        Bson::Null | Bson::Undefined => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::JavaScriptCode(_) | Bson::JavaScriptCodeWithScope(_) => "javascript",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Timestamp(_) => "timestamp",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::DateTime(_) => "date",
        Bson::Symbol(_) => "symbol",
        Bson::Decimal128(_) => "decimal",
        Bson::MaxKey => "maxKey",
        Bson::MinKey => "minKey",
        Bson::DbPointer(_) => "dbPointer",
    }
}

/// The grid's columns: the top-level fields of the documents, `_id` first,
/// then as they first appear.
pub fn columns(docs: &[Document]) -> Vec<String> {
    let mut columns: Vec<String> = Vec::new();
    if docs.iter().any(|document| document.contains_key("_id")) {
        columns.push("_id".into());
    }
    for document in docs {
        for key in document.keys() {
            if columns.len() >= 500 {
                return columns;
            }
            if !columns.iter().any(|column| column == key) {
                columns.push(key.clone());
            }
        }
    }
    columns
}

fn explain_summary(answer: Document) -> Explain {
    let text = doc_text(&answer);
    let mut summary = Vec::new();
    let mut collection_scan = false;
    if let Some(planner) = find_key(&answer, "queryPlanner") {
        if let Some(Bson::Document(plan)) = planner.get("winningPlan") {
            // Slot-based engine: the classic stages are under `queryPlan`.
            let plan = match plan.get("queryPlan") {
                Some(Bson::Document(inner)) => inner,
                _ => plan,
            };
            plan_lines(plan, 0, &mut summary, &mut collection_scan);
        }
    }
    if let Some(stats) = find_key(&answer, "executionStats") {
        let number = |name: &str| match stats.get(name) {
            Some(Bson::Int32(value)) => Some(i64::from(*value)),
            Some(Bson::Int64(value)) => Some(*value),
            Some(Bson::Double(value)) => Some(*value as i64),
            _ => None,
        };
        let figures: Vec<String> = [
            ("nReturned", "returned"),
            ("executionTimeMillis", "ms"),
            ("totalKeysExamined", "keys examined"),
            ("totalDocsExamined", "documents examined"),
        ]
        .iter()
        .filter_map(|(field, label)| number(field).map(|value| format!("{value} {label}")))
        .collect();
        if !figures.is_empty() {
            summary.push(figures.join(" · "));
        }
    }
    Explain {
        text,
        summary,
        collection_scan,
    }
}

fn plan_lines(stage: &Document, depth: usize, lines: &mut Vec<String>, scan: &mut bool) {
    let name = stage.get_str("stage").unwrap_or("?");
    if name == "COLLSCAN" {
        *scan = true;
    }
    let mut line = format!("{}{name}", "  ".repeat(depth));
    if let Ok(index) = stage.get_str("indexName") {
        line.push_str(&format!(" {index}"));
    }
    if let Ok(pattern) = stage.get_document("keyPattern") {
        line.push_str(&format!(" {}", compact(&Bson::Document(pattern.clone()))));
    }
    if let Ok(filter) = stage.get_document("filter") {
        line.push_str(&format!(
            " filter {}",
            compact(&Bson::Document(filter.clone()))
        ));
    }
    lines.push(line);
    if depth > 30 {
        return;
    }
    if let Ok(input) = stage.get_document("inputStage") {
        plan_lines(input, depth + 1, lines, scan);
    }
    if let Ok(inputs) = stage.get_array("inputStages") {
        for input in inputs {
            if let Bson::Document(input) = input {
                plan_lines(input, depth + 1, lines, scan);
            }
        }
    }
}

/// The first document under `key`, anywhere in `document` (aggregate
/// explains nest it in `stages[0].$cursor`).
fn find_key<'a>(document: &'a Document, key: &str) -> Option<&'a Document> {
    if let Ok(found) = document.get_document(key) {
        return Some(found);
    }
    document.values().find_map(|value| match value {
        Bson::Document(inner) => find_key(inner, key),
        Bson::Array(items) => items.iter().find_map(|item| match item {
            Bson::Document(inner) => find_key(inner, key),
            _ => None,
        }),
        _ => None,
    })
}

/// The shell's syntax as JSON: unquoted keys, 'single quotes', trailing
/// commas, comments, `ObjectId("…")`, `ISODate("…")`, `new Date(…)`,
/// `NumberLong(…)`, `NumberInt(…)`, `NumberDecimal("…")`, `UUID("…")`,
/// `Timestamp(t, i)`, `MinKey`/`MaxKey` and `/regex/flags`.
fn shell_json(text: &str) -> Result<String, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if c == '/' && chars.get(at + 1) == Some(&'/') {
            while at < chars.len() && chars[at] != '\n' {
                at += 1;
            }
            continue;
        }
        if c == '/' && chars.get(at + 1) == Some(&'*') {
            at += 2;
            while at < chars.len() && !(chars[at] == '*' && chars.get(at + 1) == Some(&'/')) {
                at += 1;
            }
            at += 2;
            continue;
        }
        match c {
            '"' | '\'' => {
                let (value, next) = read_string(&chars, at)?;
                out.push_str(&json_string(&value));
                at = next;
            }
            '/' if value_position(&out) => {
                let (pattern, flags, next) = read_regex(&chars, at)?;
                out.push_str(&format!(
                    "{{\"$regularExpression\":{{\"pattern\":{},\"options\":{}}}}}",
                    json_string(&pattern),
                    json_string(&flags)
                ));
                at = next;
            }
            '}' | ']' => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
                at += 1;
            }
            c if c.is_ascii_digit()
                || (matches!(c, '-' | '+' | '.')
                    && chars
                        .get(at + 1)
                        .is_some_and(|next| next.is_ascii_digit() || *next == '.')) =>
            {
                let start = at;
                at += 1;
                while at < chars.len()
                    && (chars[at].is_ascii_digit()
                        || matches!(chars[at], '.' | 'e' | 'E')
                        || (matches!(chars[at], '+' | '-') && matches!(chars[at - 1], 'e' | 'E')))
                {
                    at += 1;
                }
                let number: String = chars[start..at].iter().collect();
                let number = number.strip_prefix('+').unwrap_or(&number);
                if let Some(rest) = number.strip_prefix("-.") {
                    out.push_str(&format!("-0.{rest}"));
                } else if let Some(rest) = number.strip_prefix('.') {
                    out.push_str(&format!("0.{rest}"));
                } else {
                    out.push_str(number);
                }
            }
            c if c.is_alphabetic() || c == '_' || c == '$' => {
                let start = at;
                while at < chars.len()
                    && (chars[at].is_alphanumeric() || matches!(chars[at], '_' | '$' | '.'))
                {
                    at += 1;
                }
                let word: String = chars[start..at].iter().collect();
                let mut look = at;
                while look < chars.len() && chars[look].is_whitespace() {
                    look += 1;
                }
                let next = chars.get(look).copied();
                if word == "new" {
                    continue;
                }
                if next == Some(':') && key_position(&out) {
                    out.push_str(&json_string(&word));
                } else if next == Some('(') {
                    let (args, after) = read_args(&chars, look)?;
                    out.push_str(&constructor(&word, &args)?);
                    at = after;
                } else {
                    out.push_str(match word.as_str() {
                        "true" => "true",
                        "false" => "false",
                        "null" | "undefined" => "null",
                        "Infinity" => "{\"$numberDouble\":\"Infinity\"}",
                        "NaN" => "{\"$numberDouble\":\"NaN\"}",
                        "MinKey" => "{\"$minKey\":1}",
                        "MaxKey" => "{\"$maxKey\":1}",
                        _ => return Err(format!("unexpected {word}")),
                    });
                }
            }
            _ => {
                out.push(c);
                at += 1;
            }
        }
    }
    Ok(out)
}

fn json_string(text: &str) -> String {
    serde_json::Value::String(text.to_string()).to_string()
}

fn last_char(out: &str) -> Option<char> {
    out.trim_end().chars().last()
}

fn key_position(out: &str) -> bool {
    matches!(last_char(out), Some('{') | Some(','))
}

fn value_position(out: &str) -> bool {
    matches!(
        last_char(out),
        None | Some(':') | Some(',') | Some('[') | Some('(')
    )
}

/// A quoted string from `at` (its quote) and where it ends.
fn read_string(chars: &[char], at: usize) -> Result<(String, usize), String> {
    let quote = chars[at];
    let mut value = String::new();
    let mut i = at + 1;
    while i < chars.len() {
        match chars[i] {
            c if c == quote => return Ok((value, i + 1)),
            '\\' => {
                i += 1;
                match chars.get(i) {
                    Some('n') => value.push('\n'),
                    Some('t') => value.push('\t'),
                    Some('r') => value.push('\r'),
                    Some('b') => value.push('\u{8}'),
                    Some('f') => value.push('\u{c}'),
                    Some('0') => value.push('\0'),
                    Some('u') => {
                        let hex: String = chars.iter().skip(i + 1).take(4).collect();
                        let code = u32::from_str_radix(&hex, 16)
                            .map_err(|_| format!("bad escape \\u{hex}"))?;
                        value.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        i += 4;
                    }
                    Some(other) => value.push(*other),
                    None => break,
                }
                i += 1;
            }
            c => {
                value.push(c);
                i += 1;
            }
        }
    }
    Err("a string is not closed".into())
}

/// `/pattern/flags` from `at` and where it ends.
fn read_regex(chars: &[char], at: usize) -> Result<(String, String, usize), String> {
    let mut pattern = String::new();
    let mut i = at + 1;
    let mut class = false;
    loop {
        match chars.get(i) {
            None | Some('\n') => return Err("a /regex/ is not closed".into()),
            Some('\\') => {
                pattern.push('\\');
                if let Some(next) = chars.get(i + 1) {
                    pattern.push(*next);
                }
                i += 2;
            }
            Some('[') => {
                class = true;
                pattern.push('[');
                i += 1;
            }
            Some(']') => {
                class = false;
                pattern.push(']');
                i += 1;
            }
            Some('/') if !class => {
                i += 1;
                break;
            }
            Some(c) => {
                pattern.push(*c);
                i += 1;
            }
        }
    }
    let mut flags = String::new();
    while let Some(c) = chars.get(i).filter(|c| c.is_ascii_alphabetic()) {
        flags.push(*c);
        i += 1;
    }
    // The server wants the flags in order.
    let mut sorted: Vec<char> = flags.chars().collect();
    sorted.sort_unstable();
    Ok((pattern, sorted.into_iter().collect(), i))
}

/// The arguments of `name(…)` from `at` (the parenthesis): strings
/// unquoted, anything else as written. Where they end.
fn read_args(chars: &[char], at: usize) -> Result<(Vec<String>, usize), String> {
    let mut args = Vec::new();
    let mut i = at + 1;
    let mut current = String::new();
    loop {
        match chars.get(i) {
            None => return Err("a parenthesis is not closed".into()),
            Some(')') => {
                if !current.trim().is_empty() || !args.is_empty() {
                    args.push(current.trim().to_string());
                }
                return Ok((args, i + 1));
            }
            Some(',') => {
                args.push(current.trim().to_string());
                current.clear();
                i += 1;
            }
            Some('"') | Some('\'') => {
                let (value, next) = read_string(chars, i)?;
                current.push_str(&value);
                i = next;
            }
            Some(c) => {
                current.push(*c);
                i += 1;
            }
        }
    }
}

fn constructor(name: &str, args: &[String]) -> Result<String, String> {
    let first = args.first().map(String::as_str);
    let wrap = |key: &str, value: &str| format!("{{\"{key}\":{}}}", json_string(value));
    Ok(match name {
        "ObjectId" | "ObjectID" => {
            let id = match first {
                Some(hex) => bson::oid::ObjectId::parse_str(hex)
                    .map_err(|_| format!("ObjectId(\"{hex}\"): not 24 hexadecimal digits"))?,
                None => bson::oid::ObjectId::new(),
            };
            wrap("$oid", &id.to_hex())
        }
        "ISODate" | "Date" => match first {
            None => wrap(
                "$date",
                &bson::DateTime::now()
                    .try_to_rfc3339_string()
                    .unwrap_or_default(),
            ),
            Some(text) if text.parse::<i64>().is_ok() => {
                format!("{{\"$date\":{{\"$numberLong\":{}}}}}", json_string(text))
            }
            Some(text) => {
                let date =
                    iso_date(text).ok_or_else(|| format!("{name}(\"{text}\"): not a date"))?;
                wrap("$date", &date)
            }
        },
        "NumberLong" | "Long" => wrap("$numberLong", first.unwrap_or("0")),
        "NumberInt" | "Int32" => wrap("$numberInt", first.unwrap_or("0")),
        "NumberDecimal" | "Decimal128" => wrap("$numberDecimal", first.unwrap_or("0")),
        "UUID" => wrap("$uuid", first.ok_or("UUID needs its text")?),
        "Timestamp" => {
            let number = |index: usize| -> Result<u32, String> {
                args.get(index)
                    .map(|text| text.parse::<u32>())
                    .unwrap_or(Ok(0))
                    .map_err(|_| "Timestamp(seconds, increment) takes numbers".to_string())
            };
            format!(
                "{{\"$timestamp\":{{\"t\":{},\"i\":{}}}}}",
                number(0)?,
                number(1)?
            )
        }
        "MinKey" => "{\"$minKey\":1}".into(),
        "MaxKey" => "{\"$maxKey\":1}".into(),
        other => return Err(format!("unknown function {other}(…)")),
    })
}

/// A date as the shell's `ISODate` takes it (`2024-05-01`,
/// `2024-05-01T10:00:00`, with or without a zone) in RFC 3339.
fn iso_date(text: &str) -> Option<String> {
    let text = text.trim();
    let full = if text.len() == 10 {
        format!("{text}T00:00:00Z")
    } else {
        let time = text.get(11..).unwrap_or("");
        let zoned = time.ends_with('Z') || time.contains('+') || time.contains('-');
        let text = text.replacen(' ', "T", 1);
        if zoned {
            text
        } else {
            format!("{text}Z")
        }
    };
    bson::DateTime::parse_rfc3339_str(&full)
        .ok()
        .and_then(|date| date.try_to_rfc3339_string().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_syntax_reads_as_json() {
        let document = parse_doc(
            "{name: 'Ana', _id: ObjectId(\"65f0a1b2c3d4e5f6a7b8c9d0\"), age: {$gt: 30,}, \
             at: ISODate(\"2024-05-01\"), big: NumberLong(9), re: /^a[/]b/i, // note\n tags: ['x',],}",
        )
        .unwrap();
        assert_eq!(document.get_str("name").unwrap(), "Ana");
        assert_eq!(
            document.get_object_id("_id").unwrap().to_hex(),
            "65f0a1b2c3d4e5f6a7b8c9d0"
        );
        assert_eq!(
            document
                .get_document("age")
                .unwrap()
                .get_i32("$gt")
                .unwrap(),
            30
        );
        assert_eq!(
            document
                .get_datetime("at")
                .unwrap()
                .try_to_rfc3339_string()
                .unwrap(),
            "2024-05-01T00:00:00Z"
        );
        assert_eq!(document.get_i64("big").unwrap(), 9);
        match document.get("re") {
            Some(Bson::RegularExpression(regex)) => {
                assert_eq!(regex.pattern, "^a[/]b");
                assert_eq!(regex.options, "i");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(document.get_array("tags").unwrap().len(), 1);
        // Extended JSON and plain JSON read the same.
        let strict =
            parse_doc(r#"{"_id": {"$oid": "65f0a1b2c3d4e5f6a7b8c9d0"}, "n": 1.5}"#).unwrap();
        assert!(strict.get_object_id("_id").is_ok());
        assert_eq!(strict.get_f64("n").unwrap(), 1.5);
        assert!(parse_doc("").unwrap().is_empty());
        assert!(parse_doc("{a: ObjectId('xyz')}").is_err());
        assert!(parse_doc("{a: oops}").is_err());
        assert!(parse_doc("[1]").is_err());
        // Keys keep their order (it matters to a sort).
        let sort = parse_doc("{b: 1, a: -1}").unwrap();
        assert_eq!(sort.keys().collect::<Vec<_>>(), ["b", "a"]);
    }

    #[test]
    fn pipelines_and_imports_parse() {
        let pipeline = parse_pipeline("[{$match: {a: 1}}, {$limit: 5}]").unwrap();
        assert_eq!(pipeline.len(), 2);
        assert_eq!(parse_pipeline("{$count: 'n'}").unwrap().len(), 1);
        assert!(parse_pipeline("[1]").is_err());
        let array = parse_documents("[{\"a\": 1}, 2, {\"b\": 2}]").unwrap();
        assert_eq!(array.len(), 3);
        assert!(array[0].1.is_ok() && array[1].1.is_err() && array[2].1.is_ok());
        let lines = parse_documents("{\"a\": 1}\n\n{oops\n{\"c\": 3}\n").unwrap();
        let positions: Vec<usize> = lines.iter().map(|(position, _)| *position).collect();
        assert_eq!(positions, [0, 2, 3]);
        assert!(lines[1].1.is_err());
    }

    #[test]
    fn edited_numbers_keep_their_type() {
        let original = Bson::Document(doc! { "n": 5_i64, "d": 2.0, "list": [1_i64], "s": "x" });
        let edited = parse_doc(&doc_text(original.as_document().unwrap())).unwrap();
        // Relaxed JSON prints the 64-bit 5 as 5: it reads back as 32-bit…
        assert_eq!(edited.get("n"), Some(&Bson::Int32(5)));
        // …and gets its type back.
        let restored = restore_types(&original, Bson::Document(edited));
        assert_eq!(restored, original);
    }

    #[test]
    fn values_read_well_in_a_cell() {
        assert_eq!(value_text(&Bson::Double(2.0)), "2.0");
        assert_eq!(value_text(&Bson::Int64(7)), "7");
        let id = bson::oid::ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap();
        assert_eq!(
            value_text(&Bson::ObjectId(id)),
            "ObjectId(\"65f0a1b2c3d4e5f6a7b8c9d0\")"
        );
        assert_eq!(value_text(&Bson::Document(doc! {"a": 1})), "{\"a\":1}");
        let docs = [doc! {"b": 1, "_id": 1}, doc! {"c": 1, "b": 2}];
        assert_eq!(columns(&docs), ["_id", "b", "c"]);
    }

    #[test]
    fn plans_read_as_stages() {
        let answer = doc! {
            "queryPlanner": { "winningPlan": {
                "stage": "LIMIT",
                "inputStage": { "stage": "FETCH", "inputStage": {
                    "stage": "IXSCAN", "indexName": "a_1", "keyPattern": { "a": 1 }
                }}
            }},
            "executionStats": { "nReturned": 3, "executionTimeMillis": 0,
                "totalKeysExamined": 3, "totalDocsExamined": 3 }
        };
        let explain = explain_summary(answer);
        assert_eq!(
            explain.summary,
            [
                "LIMIT",
                "  FETCH",
                "    IXSCAN a_1 {\"a\":1}",
                "3 returned · 0 ms · 3 keys examined · 3 documents examined"
            ]
        );
        assert!(!explain.collection_scan);
    }
}
