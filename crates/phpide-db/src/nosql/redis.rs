//! Redis (Phase 22): databases and their keys (SCAN, never KEYS), values by
//! type with editing, TTL, a command console and JSON export and import.
//!
//! Keys and values are bytes; the UI shows them with [`bytes_text`]. Every
//! call names its database and the session selects it when needed.

use std::io::Write;
use std::time::Duration;

use phpide_core::{Component, ErrorKind, IdeError};
use redis::Value as Reply;

use super::redis_listen::{Address, Listener, Place};
use super::tls_bridge::{self, Local, TlsBridge};
use super::{bytes_text, nosql_error, open, Endpoint, ExportReport, ImportReport};
use crate::contracts::DriverKind;
use crate::tunnel::SshTunnel;

/// A command's longest wait for the server.
const TIMEOUT: Duration = Duration::from_secs(30);
/// The most of a string value read at first (the rest comes on demand,
/// [`RedisSession::read_string`]).
pub const STRING_LIMIT: usize = 1024 * 1024;

fn redis_error(operation: &str, error: redis::RedisError) -> IdeError {
    let text = reply_error(&error);
    IdeError::new(
        Component::Db,
        operation.to_string(),
        ErrorKind::Io,
        text.clone(),
        "check the connection and the command",
    )
    .with_detail(text)
}

/// A server error as redis-cli shows it (`ERR unknown command…`).
fn reply_error(error: &redis::RedisError) -> String {
    match (error.code(), error.detail()) {
        (Some(code), Some(detail)) => format!("{code} {detail}"),
        (None, Some(detail)) => detail.to_string(),
        _ => error.to_string(),
    }
}

/// A connected Redis.
pub struct RedisSession {
    conn: redis::Connection,
    /// The database selected now.
    db: i64,
    /// The data source's database.
    pub default_db: i64,
    /// `Redis 7.2.5`.
    pub version: String,
    /// A command timed out or the connection failed: an answer may still
    /// come, out of turn, so the connection is not used again.
    broken: bool,
    /// For connections of their own (streams, `HELLO`, `RESET`).
    client: redis::Client,
    address: Address,
    /// `CLIENT REPLY OFF` or `SKIP`, as the console shows it (the server
    /// always answers this connection).
    replies: Replies,
    /// TLS (dropped before the tunnel it goes through).
    _bridge: Option<TlsBridge>,
    _tunnel: Option<SshTunnel>,
}

/// What the console shows of the server's answers (`CLIENT REPLY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Replies {
    On,
    Off,
    Skip,
}

/// SCAN calls of one page at most (a pattern that matches few keys of a
/// big database answers with what it found and where to go on).
const SCAN_ROUNDS: usize = 100;

/// Whether a console command only reads (a read-only data source runs only
/// these).
fn reads(command: &str, args: &[String]) -> bool {
    let sub = args
        .first()
        .map(|arg| arg.to_ascii_uppercase())
        .unwrap_or_default();
    match command {
        "CONFIG" => sub == "GET",
        "CLIENT" => matches!(sub.as_str(), "LIST" | "INFO" | "GETNAME" | "ID"),
        "SLOWLOG" => matches!(sub.as_str(), "GET" | "LEN"),
        "LATENCY" => matches!(sub.as_str(), "LATEST" | "HISTORY" | "DOCTOR"),
        "MEMORY" => matches!(sub.as_str(), "USAGE" | "STATS" | "DOCTOR"),
        other => READ_COMMANDS.contains(&other),
    }
}

/// Where connections go: the server (or the SSH tunnel's end), or the TLS
/// bridge in front of it.
fn address(endpoint: &Endpoint, bridge: Option<&TlsBridge>) -> Address {
    let place = match bridge.map(TlsBridge::local) {
        None => Place::Tcp(endpoint.host.clone(), endpoint.port),
        #[cfg(unix)]
        Some(Local::Socket(path)) => Place::Unix(path.clone()),
        Some(Local::Port(port)) => Place::Tcp("127.0.0.1".into(), *port),
    };
    Address {
        place,
        user: endpoint.user.clone(),
        password: endpoint.password.clone(),
    }
}

/// The client for the server, or for the TLS bridge in front of it.
fn client(endpoint: &Endpoint, bridge: Option<&TlsBridge>) -> Result<redis::Client, IdeError> {
    use redis::IntoConnectionInfo;
    let address = match address(endpoint, bridge).place {
        Place::Tcp(host, port) => redis::ConnectionAddr::Tcp(host, port),
        #[cfg(unix)]
        Place::Unix(path) => redis::ConnectionAddr::Unix(path),
    };
    let db = endpoint.database.trim().parse::<i64>().unwrap_or(0);
    let mut settings = redis::RedisConnectionInfo::default().set_db(db);
    if !endpoint.user.is_empty() {
        settings = settings.set_username(&endpoint.user);
    }
    if let Some(password) = &endpoint.password {
        settings = settings.set_password(password);
    }
    let info = address
        .into_connection_info()
        .map_err(|error| redis_error("redis.url", error))?
        .set_redis_settings(settings);
    redis::Client::open(info).map_err(|error| redis_error("redis.url", error))
}

/// Connects to the Redis of a data source URL.
pub fn connect(url: &str) -> Result<RedisSession, IdeError> {
    crate::tls::install_provider();
    let (endpoint, tunnel) = open(url, DriverKind::Redis)?;
    let bridge = tls_bridge::open(&endpoint)?;
    let client = client(&endpoint, bridge.as_ref())?;
    // What the bridge saw (a refused client certificate…) says more than
    // the closed connection the client got.
    let failed = |operation: &str, error: redis::RedisError| {
        bridge
            .as_ref()
            .and_then(TlsBridge::failure)
            .unwrap_or_else(|| redis_error(operation, error))
    };
    let conn = client
        .get_connection_with_timeout(Duration::from_secs(10))
        .map_err(|error| failed("redis.connect", error))?;
    let _ = conn.set_read_timeout(Some(TIMEOUT));
    let _ = conn.set_write_timeout(Some(TIMEOUT));
    let db = endpoint.database.trim().parse::<i64>().unwrap_or(0);
    let mut session = RedisSession {
        conn,
        db,
        default_db: db,
        version: String::new(),
        broken: false,
        address: address(&endpoint, bridge.as_ref()),
        client,
        replies: Replies::On,
        _bridge: None,
        _tunnel: tunnel,
    };
    let info: String = redis::cmd("INFO")
        .arg("server")
        .query(&mut session.conn)
        .map_err(|error| failed("redis.info", error))?;
    session._bridge = bridge;
    let field = |name: &str| {
        info.lines()
            .find_map(|line| line.strip_prefix(name))
            .map(|value| value.trim().to_string())
    };
    session.version = match field("valkey_version:") {
        Some(version) => format!("Valkey {version}"),
        None => format!("Redis {}", field("redis_version:").unwrap_or_default()),
    };
    Ok(session)
}

/// Test Connection: opens, reads the version, closes.
pub fn test(url: &str) -> Result<String, IdeError> {
    crate::tls::install_provider();
    connect(url).map(|session| session.version)
}

/// A database and its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbInfo {
    pub index: i64,
    pub keys: u64,
}

/// The kind of value a key holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyType {
    String,
    Hash,
    List,
    Set,
    ZSet,
    Stream,
    Other(String),
}

impl KeyType {
    fn from_name(name: &str) -> KeyType {
        match name {
            "string" => KeyType::String,
            "hash" => KeyType::Hash,
            "list" => KeyType::List,
            "set" => KeyType::Set,
            "zset" => KeyType::ZSet,
            "stream" => KeyType::Stream,
            other => KeyType::Other(other.to_string()),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            KeyType::String => "string",
            KeyType::Hash => "hash",
            KeyType::List => "list",
            KeyType::Set => "set",
            KeyType::ZSet => "zset",
            KeyType::Stream => "stream",
            KeyType::Other(name) => name,
        }
    }

    /// The columns of its values.
    pub fn columns(&self) -> &'static [&'static str] {
        match self {
            KeyType::String => &["value"],
            KeyType::Hash => &["field", "value"],
            KeyType::List => &["index", "value"],
            KeyType::Set => &["member"],
            KeyType::ZSet => &["member", "score"],
            KeyType::Stream => &["id", "fields"],
            KeyType::Other(_) => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyInfo {
    pub ty: KeyType,
    /// Milliseconds left; `None`: no expiry.
    pub ttl_ms: Option<i64>,
    /// Bytes of a string, items of the others.
    pub length: u64,
    /// `MEMORY USAGE`, when the server says.
    pub memory: Option<u64>,
}

/// Where the next page of a value starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cursor {
    Start,
    /// HSCAN/SSCAN cursor.
    Scan(u64),
    /// LRANGE/ZRANGE index.
    Index(u64),
    /// Stream entries after this ID.
    After(String),
    Done,
}

/// A page of a value, in the columns of its type (cells are bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct ValuePage {
    pub rows: Vec<Vec<Vec<u8>>>,
    pub next: Cursor,
    /// A string longer than [`STRING_LIMIT`] (only its start is here).
    pub truncated: bool,
}

/// A change to a value.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    SetString(Vec<u8>),
    HashSet { field: Vec<u8>, value: Vec<u8> },
    HashDelete(Vec<u8>),
    ListSet { index: i64, value: Vec<u8> },
    ListPush { value: Vec<u8>, head: bool },
    ListDelete(i64),
    SetAdd(Vec<u8>),
    SetRemove(Vec<u8>),
    ZAdd { member: Vec<u8>, score: f64 },
    ZRemove(Vec<u8>),
    StreamAdd(Vec<(Vec<u8>, Vec<u8>)>),
    StreamDelete(String),
}

/// Commands that only read (a read-only data source's console allows only
/// these).
const READ_COMMANDS: &[&str] = &[
    "BITCOUNT",
    "BITPOS",
    "DBSIZE",
    "DUMP",
    "ECHO",
    "EXISTS",
    "GEODIST",
    "GEOHASH",
    "GEOPOS",
    "GEOSEARCH",
    "GET",
    "GETBIT",
    "GETRANGE",
    "HEXISTS",
    "HGET",
    "HGETALL",
    "HKEYS",
    "HLEN",
    "HMGET",
    "HRANDFIELD",
    "HSCAN",
    "HSTRLEN",
    "HVALS",
    "INFO",
    "LINDEX",
    "LLEN",
    "LOLWUT",
    "LPOS",
    "LRANGE",
    "MEMORY",
    "MGET",
    "OBJECT",
    "PFCOUNT",
    "PING",
    "PTTL",
    "RANDOMKEY",
    "SCAN",
    "SCARD",
    "SDIFF",
    "SELECT",
    "SINTER",
    "SINTERCARD",
    "SISMEMBER",
    "SMEMBERS",
    "SMISMEMBER",
    "SRANDMEMBER",
    "SSCAN",
    "STRLEN",
    "SUBSTR",
    "SUNION",
    "TIME",
    "TTL",
    "TYPE",
    "XINFO",
    "XLEN",
    "XPENDING",
    "XRANGE",
    "XREVRANGE",
    "ZCARD",
    "ZCOUNT",
    "ZDIFF",
    "ZINTER",
    "ZINTERCARD",
    "ZLEXCOUNT",
    "ZMSCORE",
    "ZRANDMEMBER",
    "ZRANGE",
    "ZRANGEBYLEX",
    "ZRANGEBYSCORE",
    "ZRANK",
    "ZREVRANGE",
    "ZREVRANGEBYLEX",
    "ZREVRANGEBYSCORE",
    "ZREVRANK",
    "ZSCAN",
    "ZSCORE",
    "ZUNION",
    "COMMAND",
];

/// The replication protocol: not console commands (a snapshot is
/// `redis-cli --rdb`).
const REPLICATION: &[&str] = &["SYNC", "PSYNC", "REPLCONF"];

/// Command names and their arguments, for the console's completion.
pub const COMMANDS: &[(&str, &str)] = &[
    ("APPEND", "key value"),
    ("BITCOUNT", "key [start end]"),
    ("BLPOP", "key [key ...] timeout"),
    ("BRPOP", "key [key ...] timeout"),
    ("COPY", "source destination [DB db] [REPLACE]"),
    ("DBSIZE", ""),
    ("DECR", "key"),
    ("DECRBY", "key decrement"),
    ("DEL", "key [key ...]"),
    ("DUMP", "key"),
    ("ECHO", "message"),
    ("EXISTS", "key [key ...]"),
    ("EXPIRE", "key seconds [NX|XX|GT|LT]"),
    ("EXPIREAT", "key unix-time-seconds"),
    ("FLUSHDB", "[ASYNC|SYNC]"),
    ("GET", "key"),
    ("GETDEL", "key"),
    ("GETEX", "key [EX seconds|PX ms|PERSIST]"),
    ("GETRANGE", "key start end"),
    ("GETSET", "key value"),
    ("HDEL", "key field [field ...]"),
    ("HEXISTS", "key field"),
    ("HGET", "key field"),
    ("HGETALL", "key"),
    ("HINCRBY", "key field increment"),
    ("HINCRBYFLOAT", "key field increment"),
    ("HKEYS", "key"),
    ("HLEN", "key"),
    ("HMGET", "key field [field ...]"),
    ("HRANDFIELD", "key [count [WITHVALUES]]"),
    ("HSCAN", "key cursor [MATCH pattern] [COUNT count]"),
    ("HSET", "key field value [field value ...]"),
    ("HSETNX", "key field value"),
    ("HSTRLEN", "key field"),
    ("HVALS", "key"),
    ("INCR", "key"),
    ("INCRBY", "key increment"),
    ("INCRBYFLOAT", "key increment"),
    ("INFO", "[section ...]"),
    ("LINDEX", "key index"),
    ("LINSERT", "key BEFORE|AFTER pivot element"),
    ("LLEN", "key"),
    ("LMOVE", "source destination LEFT|RIGHT LEFT|RIGHT"),
    ("LPOP", "key [count]"),
    ("LPOS", "key element [RANK rank] [COUNT n]"),
    ("LPUSH", "key element [element ...]"),
    ("LPUSHX", "key element [element ...]"),
    ("LRANGE", "key start stop"),
    ("LREM", "key count element"),
    ("LSET", "key index element"),
    ("LTRIM", "key start stop"),
    ("MEMORY USAGE", "key"),
    ("MGET", "key [key ...]"),
    ("MSET", "key value [key value ...]"),
    ("MSETNX", "key value [key value ...]"),
    ("OBJECT ENCODING", "key"),
    ("PERSIST", "key"),
    ("PEXPIRE", "key milliseconds"),
    ("PFADD", "key [element ...]"),
    ("PFCOUNT", "key [key ...]"),
    ("PING", "[message]"),
    ("PSETEX", "key milliseconds value"),
    ("PTTL", "key"),
    ("PUBLISH", "channel message"),
    ("RANDOMKEY", ""),
    ("RENAME", "key newkey"),
    ("RENAMENX", "key newkey"),
    ("RPOP", "key [count]"),
    ("RPUSH", "key element [element ...]"),
    ("RPUSHX", "key element [element ...]"),
    ("SADD", "key member [member ...]"),
    ("SCAN", "cursor [MATCH pattern] [COUNT count] [TYPE type]"),
    ("SCARD", "key"),
    ("SDIFF", "key [key ...]"),
    ("SELECT", "index"),
    ("SET", "key value [NX|XX] [EX seconds|PX ms|KEEPTTL] [GET]"),
    ("SETEX", "key seconds value"),
    ("SETNX", "key value"),
    ("SETRANGE", "key offset value"),
    ("SINTER", "key [key ...]"),
    ("SISMEMBER", "key member"),
    ("SMEMBERS", "key"),
    ("SMOVE", "source destination member"),
    ("SPOP", "key [count]"),
    ("SRANDMEMBER", "key [count]"),
    ("SREM", "key member [member ...]"),
    ("SSCAN", "key cursor [MATCH pattern] [COUNT count]"),
    ("STRLEN", "key"),
    ("SUNION", "key [key ...]"),
    ("TIME", ""),
    ("TOUCH", "key [key ...]"),
    ("TTL", "key"),
    ("TYPE", "key"),
    ("UNLINK", "key [key ...]"),
    (
        "XADD",
        "key [NOMKSTREAM] [MAXLEN ~ n] *|id field value [field value ...]",
    ),
    ("XDEL", "key id [id ...]"),
    ("XINFO STREAM", "key"),
    ("XLEN", "key"),
    ("XRANGE", "key start end [COUNT count]"),
    ("XREVRANGE", "key end start [COUNT count]"),
    ("XTRIM", "key MAXLEN|MINID [=|~] threshold"),
    (
        "ZADD",
        "key [NX|XX] [GT|LT] [CH] [INCR] score member [score member ...]",
    ),
    ("ZCARD", "key"),
    ("ZCOUNT", "key min max"),
    ("ZINCRBY", "key increment member"),
    (
        "ZRANGE",
        "key start stop [BYSCORE|BYLEX] [REV] [LIMIT offset count] [WITHSCORES]",
    ),
    ("ZRANK", "key member"),
    ("ZREM", "key member [member ...]"),
    ("ZREVRANGE", "key start stop [WITHSCORES]"),
    ("ZSCAN", "key cursor [MATCH pattern] [COUNT count]"),
    ("ZSCORE", "key member"),
];

impl RedisSession {
    /// False once the connection broke (the caller connects again).
    pub fn is_open(&self) -> bool {
        !self.broken && redis::ConnectionLike::is_open(&self.conn)
    }

    /// Notes a failure of the connection itself.
    fn note(&mut self, error: &redis::RedisError) {
        if error.is_timeout() || error.is_io_error() || error.is_connection_dropped() {
            self.broken = true;
        }
    }

    fn select(&mut self, db: i64) -> Result<(), IdeError> {
        if db != self.db {
            if let Err(error) = redis::cmd("SELECT").arg(db).query::<()>(&mut self.conn) {
                self.note(&error);
                return Err(redis_error("redis.select", error));
            }
            self.db = db;
        }
        Ok(())
    }

    fn query<T: redis::FromRedisValue>(
        &mut self,
        operation: &str,
        cmd: &redis::Cmd,
    ) -> Result<T, IdeError> {
        cmd.query(&mut self.conn).map_err(|error| {
            self.note(&error);
            redis_error(operation, error)
        })
    }

    /// The databases with keys, and the data source's own.
    pub fn databases(&mut self) -> Result<Vec<DbInfo>, IdeError> {
        let count = redis::cmd("CONFIG")
            .arg("GET")
            .arg("databases")
            .query::<Vec<String>>(&mut self.conn)
            .ok()
            .and_then(|reply| reply.get(1)?.parse::<i64>().ok())
            .unwrap_or(16);
        let info: String = self.query("redis.keyspace", redis::cmd("INFO").arg("keyspace"))?;
        let mut list: Vec<DbInfo> = info
            .lines()
            .filter_map(|line| {
                let (name, fields) = line.split_once(':')?;
                let index = name.strip_prefix("db")?.parse().ok()?;
                let keys = fields
                    .split(',')
                    .find_map(|field| field.strip_prefix("keys="))?
                    .parse()
                    .ok()?;
                Some(DbInfo { index, keys })
            })
            .filter(|db| db.index < count)
            .collect();
        if !list.iter().any(|db| db.index == self.default_db) {
            list.push(DbInfo {
                index: self.default_db,
                keys: 0,
            });
        }
        list.sort_by_key(|db| db.index);
        Ok(list)
    }

    /// Keys matching `pattern` from `cursor` on, until about `limit` of them
    /// or the end; the cursor to go on from (0: the end). SCAN may repeat a
    /// key across calls.
    pub fn scan(
        &mut self,
        db: i64,
        pattern: &str,
        cursor: u64,
        limit: usize,
    ) -> Result<(Vec<Vec<u8>>, u64), IdeError> {
        self.select(db)?;
        let pattern = if pattern.trim().is_empty() {
            "*"
        } else {
            pattern
        };
        let mut keys = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut cursor = cursor;
        let mut rounds = 0;
        loop {
            rounds += 1;
            let (next, batch): (u64, Vec<Vec<u8>>) = self.query(
                "redis.scan",
                redis::cmd("SCAN")
                    .arg(cursor)
                    .arg("MATCH")
                    .arg(pattern)
                    .arg("COUNT")
                    .arg(1000),
            )?;
            for key in batch {
                if seen.insert(key.clone()) {
                    keys.push(key);
                }
            }
            cursor = next;
            if cursor == 0 || keys.len() >= limit || rounds >= SCAN_ROUNDS {
                break;
            }
        }
        Ok((keys, cursor))
    }

    /// The key's type, TTL and size; `None` when it does not exist.
    pub fn key_info(&mut self, db: i64, key: &[u8]) -> Result<Option<KeyInfo>, IdeError> {
        self.select(db)?;
        let name: String = self.query("redis.type", redis::cmd("TYPE").arg(key))?;
        if name == "none" {
            return Ok(None);
        }
        let ty = KeyType::from_name(&name);
        let pttl: i64 = self.query("redis.pttl", redis::cmd("PTTL").arg(key))?;
        let length_command = match ty {
            KeyType::String => Some("STRLEN"),
            KeyType::Hash => Some("HLEN"),
            KeyType::List => Some("LLEN"),
            KeyType::Set => Some("SCARD"),
            KeyType::ZSet => Some("ZCARD"),
            KeyType::Stream => Some("XLEN"),
            KeyType::Other(_) => None,
        };
        let length = match length_command {
            Some(command) => self.query("redis.length", redis::cmd(command).arg(key))?,
            None => 0,
        };
        let memory = redis::cmd("MEMORY")
            .arg("USAGE")
            .arg(key)
            .query::<Option<u64>>(&mut self.conn)
            .ok()
            .flatten();
        Ok(Some(KeyInfo {
            ty,
            ttl_ms: (pttl >= 0).then_some(pttl),
            length,
            memory,
        }))
    }

    /// The whole of a string value, at once (no change in between).
    pub fn read_string(&mut self, db: i64, key: &[u8]) -> Result<Option<Vec<u8>>, IdeError> {
        self.select(db)?;
        self.query("redis.get", redis::cmd("GET").arg(key))
    }

    /// A page of the key's value from `from`, about `count` items.
    pub fn read(
        &mut self,
        db: i64,
        key: &[u8],
        ty: &KeyType,
        from: &Cursor,
        count: usize,
    ) -> Result<ValuePage, IdeError> {
        self.select(db)?;
        let count = count.max(1);
        let index = match from {
            Cursor::Index(index) => *index,
            _ => 0,
        };
        let scan_cursor = match from {
            Cursor::Scan(cursor) => *cursor,
            _ => 0,
        };
        let page = |rows, next| ValuePage {
            rows,
            next,
            truncated: false,
        };
        Ok(match ty {
            KeyType::String => {
                let value: Vec<u8> = self.query(
                    "redis.get",
                    redis::cmd("GETRANGE").arg(key).arg(0).arg(STRING_LIMIT - 1),
                )?;
                let length: u64 = self.query("redis.strlen", redis::cmd("STRLEN").arg(key))?;
                ValuePage {
                    rows: vec![vec![value]],
                    next: Cursor::Done,
                    truncated: length as usize > STRING_LIMIT,
                }
            }
            KeyType::Hash | KeyType::Set => {
                let command = if *ty == KeyType::Hash {
                    "HSCAN"
                } else {
                    "SSCAN"
                };
                let mut rows = Vec::new();
                let mut cursor = scan_cursor;
                loop {
                    let (next, items): (u64, Vec<Vec<u8>>) = self.query(
                        "redis.scan",
                        redis::cmd(command)
                            .arg(key)
                            .arg(cursor)
                            .arg("COUNT")
                            .arg(count),
                    )?;
                    if *ty == KeyType::Hash {
                        let mut items = items.into_iter();
                        while let (Some(field), Some(value)) = (items.next(), items.next()) {
                            rows.push(vec![field, value]);
                        }
                    } else {
                        rows.extend(items.into_iter().map(|member| vec![member]));
                    }
                    cursor = next;
                    if cursor == 0 || rows.len() >= count {
                        break;
                    }
                }
                let next = if cursor == 0 {
                    Cursor::Done
                } else {
                    Cursor::Scan(cursor)
                };
                page(rows, next)
            }
            KeyType::List => {
                let items: Vec<Vec<u8>> = self.query(
                    "redis.lrange",
                    redis::cmd("LRANGE")
                        .arg(key)
                        .arg(index)
                        .arg(index + count as u64 - 1),
                )?;
                let full = items.len() == count;
                let rows = items
                    .into_iter()
                    .enumerate()
                    .map(|(at, value)| vec![(index + at as u64).to_string().into_bytes(), value])
                    .collect();
                let next = if full {
                    Cursor::Index(index + count as u64)
                } else {
                    Cursor::Done
                };
                page(rows, next)
            }
            KeyType::ZSet => {
                let items: Vec<Vec<u8>> = self.query(
                    "redis.zrange",
                    redis::cmd("ZRANGE")
                        .arg(key)
                        .arg(index)
                        .arg(index + count as u64 - 1)
                        .arg("WITHSCORES"),
                )?;
                let mut rows = Vec::new();
                let mut items = items.into_iter();
                while let (Some(member), Some(score)) = (items.next(), items.next()) {
                    rows.push(vec![member, score]);
                }
                let next = if rows.len() == count {
                    Cursor::Index(index + count as u64)
                } else {
                    Cursor::Done
                };
                page(rows, next)
            }
            KeyType::Stream => {
                let start = match from {
                    Cursor::After(id) => format!("({id}"),
                    _ => "-".into(),
                };
                let reply: Reply = self.query(
                    "redis.xrange",
                    redis::cmd("XRANGE")
                        .arg(key)
                        .arg(start)
                        .arg("+")
                        .arg("COUNT")
                        .arg(count),
                )?;
                let entries = stream_entries(&reply);
                let next = match entries.last() {
                    Some((id, _)) if entries.len() == count => Cursor::After(id.clone()),
                    _ => Cursor::Done,
                };
                let rows = entries
                    .into_iter()
                    .map(|(id, fields)| vec![id.into_bytes(), fields_json(&fields).into_bytes()])
                    .collect();
                page(rows, next)
            }
            KeyType::Other(name) => {
                return Err(nosql_error(
                    "redis.read",
                    format!("values of type {name} are not shown"),
                    "use the console",
                ))
            }
        })
    }

    /// Changes the key's value (creates the key when it is new).
    pub fn edit(&mut self, db: i64, key: &[u8], edit: &Edit) -> Result<(), IdeError> {
        self.select(db)?;
        let cmd = match edit {
            Edit::SetString(value) => {
                // KEEPTTL: changing the value keeps the expiry.
                let mut cmd = redis::cmd("SET");
                cmd.arg(key).arg(value.as_slice()).arg("KEEPTTL");
                cmd
            }
            Edit::HashSet { field, value } => {
                let mut cmd = redis::cmd("HSET");
                cmd.arg(key).arg(field.as_slice()).arg(value.as_slice());
                cmd
            }
            Edit::HashDelete(field) => {
                let mut cmd = redis::cmd("HDEL");
                cmd.arg(key).arg(field.as_slice());
                cmd
            }
            Edit::ListSet { index, value } => {
                let mut cmd = redis::cmd("LSET");
                cmd.arg(key).arg(*index).arg(value.as_slice());
                cmd
            }
            Edit::ListPush { value, head } => {
                let mut cmd = redis::cmd(if *head { "LPUSH" } else { "RPUSH" });
                cmd.arg(key).arg(value.as_slice());
                cmd
            }
            Edit::ListDelete(index) => {
                // Lists have no delete by index: a unique marker in its place,
                // then removed, in one transaction.
                let marker = format!(
                    "__phpide_deleted_{}__",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos()
                );
                return redis::pipe()
                    .atomic()
                    .cmd("LSET")
                    .arg(key)
                    .arg(*index)
                    .arg(&marker)
                    .ignore()
                    .cmd("LREM")
                    .arg(key)
                    .arg(1)
                    .arg(&marker)
                    .ignore()
                    .query::<()>(&mut self.conn)
                    .map_err(|error| redis_error("redis.list", error));
            }
            Edit::SetAdd(member) => {
                let mut cmd = redis::cmd("SADD");
                cmd.arg(key).arg(member.as_slice());
                cmd
            }
            Edit::SetRemove(member) => {
                let mut cmd = redis::cmd("SREM");
                cmd.arg(key).arg(member.as_slice());
                cmd
            }
            Edit::ZAdd { member, score } => {
                if !score.is_finite() {
                    return Err(nosql_error(
                        "redis.zadd",
                        "the score must be a number",
                        "type a number",
                    ));
                }
                let mut cmd = redis::cmd("ZADD");
                cmd.arg(key).arg(*score).arg(member.as_slice());
                cmd
            }
            Edit::ZRemove(member) => {
                let mut cmd = redis::cmd("ZREM");
                cmd.arg(key).arg(member.as_slice());
                cmd
            }
            Edit::StreamAdd(fields) => {
                if fields.is_empty() {
                    return Err(nosql_error(
                        "redis.xadd",
                        "a stream entry needs a field",
                        "add a field and its value",
                    ));
                }
                let mut cmd = redis::cmd("XADD");
                cmd.arg(key).arg("*");
                for (field, value) in fields {
                    cmd.arg(field.as_slice()).arg(value.as_slice());
                }
                cmd
            }
            Edit::StreamDelete(id) => {
                let mut cmd = redis::cmd("XDEL");
                cmd.arg(key).arg(id);
                cmd
            }
        };
        self.query::<Reply>("redis.edit", &cmd).map(|_| ())
    }

    /// A new key with its first value; refused when the key exists.
    pub fn create(&mut self, db: i64, key: &[u8], first: &Edit) -> Result<(), IdeError> {
        self.select(db)?;
        let exists: bool = self.query("redis.exists", redis::cmd("EXISTS").arg(key))?;
        if exists {
            return Err(nosql_error(
                "redis.create",
                format!("{} already exists", bytes_text(key)),
                "choose another name",
            ));
        }
        self.edit(db, key, first)
    }

    pub fn delete(&mut self, db: i64, key: &[u8]) -> Result<bool, IdeError> {
        self.select(db)?;
        let removed: u64 = self.query("redis.del", redis::cmd("DEL").arg(key))?;
        Ok(removed == 1)
    }

    /// Renames a key; refused when the new name exists.
    pub fn rename(&mut self, db: i64, key: &[u8], new: &[u8]) -> Result<(), IdeError> {
        self.select(db)?;
        let renamed: bool = self.query("redis.rename", redis::cmd("RENAMENX").arg(key).arg(new))?;
        if !renamed {
            return Err(nosql_error(
                "redis.rename",
                format!("{} already exists", bytes_text(new)),
                "choose another name",
            ));
        }
        Ok(())
    }

    /// Expires the key in `seconds`, or never (`None`).
    pub fn set_ttl(&mut self, db: i64, key: &[u8], seconds: Option<u64>) -> Result<(), IdeError> {
        self.select(db)?;
        let done: bool = match seconds {
            Some(seconds) => self.query(
                "redis.expire",
                redis::cmd("EXPIRE").arg(key).arg(seconds.max(1)),
            )?,
            None => {
                self.query::<Reply>("redis.persist", redis::cmd("PERSIST").arg(key))?;
                true
            }
        };
        if !done {
            return Err(nosql_error("redis.expire", "the key is gone", "reload"));
        }
        Ok(())
    }

    /// Starts a console line that streams (`SUBSCRIBE`, `PSUBSCRIBE`,
    /// `SSUBSCRIBE`, `MONITOR`) on a connection of its own (L-13); read
    /// what comes with [`Listener::receive`], stop by dropping it.
    pub fn listen(&mut self, line: &str) -> Result<Listener, IdeError> {
        let words = crate::tools::split_command_line(line)
            .map_err(|error| nosql_error("redis.listen", error, "close the quotes"))?;
        if !super::redis_listen::streams(line) {
            return Err(nosql_error(
                "redis.listen",
                "the command does not stream",
                "run it as any other",
            ));
        }
        Listener::open(&self.address, &words)
    }

    /// Runs a console line in `db` and says what the server answered, as
    /// redis-cli does; the database selected afterwards. A server error is
    /// an answer (`(error) …`); a lost connection is an error.
    pub fn command(
        &mut self,
        db: i64,
        line: &str,
        read_only: bool,
    ) -> Result<(String, i64), IdeError> {
        let words = crate::tools::split_command_line(line)
            .map_err(|error| nosql_error("redis.command", error, "close the quotes"))?;
        let Some((name, args)) = words.split_first() else {
            return Err(nosql_error(
                "redis.command",
                "the line is empty",
                "type a command",
            ));
        };
        let upper = name.to_ascii_uppercase();
        if REPLICATION.contains(&upper.as_str()) {
            return Ok((
                format!(
                    "(error) {upper} is the replication protocol, not a console command \
                     (a snapshot of the data: redis-cli --rdb)"
                ),
                self.db,
            ));
        }
        if super::redis_listen::streams(line) {
            return Ok((
                format!("(error) {upper} streams: run it in the console"),
                self.db,
            ));
        }
        // Commands that change the connection's mode: done as the console
        // means them, the connection kept as the IDE needs it.
        let sub = args.first().map(|arg| arg.to_ascii_uppercase());
        match (upper.as_str(), sub.as_deref()) {
            ("CLIENT", Some("REPLY")) => {
                let mode = args.get(1).map(|arg| arg.to_ascii_uppercase());
                return Ok(match mode.as_deref() {
                    Some("ON") => {
                        self.replies = Replies::On;
                        ("OK".into(), self.db)
                    }
                    Some("OFF") => {
                        self.replies = Replies::Off;
                        (String::new(), self.db)
                    }
                    Some("SKIP") => {
                        self.replies = Replies::Skip;
                        (String::new(), self.db)
                    }
                    _ => (
                        "(error) ERR syntax error: CLIENT REPLY ON|OFF|SKIP".into(),
                        self.db,
                    ),
                });
            }
            // The console stays open (redis-cli would end).
            ("QUIT", _) => return Ok(("OK".into(), self.db)),
            // Answered on a connection of its own: this one stays RESP2.
            ("HELLO", _) => {
                return Listener::once(&self.address, &words).map(|reply| (reply, self.db));
            }
            // A new connection: what RESET leaves (database 0), logged in
            // as the data source's user.
            ("RESET", _) => {
                let conn = self
                    .client
                    .get_connection_with_timeout(Duration::from_secs(10))
                    .map_err(|error| redis_error("redis.reset", error))?;
                let _ = conn.set_read_timeout(Some(TIMEOUT));
                let _ = conn.set_write_timeout(Some(TIMEOUT));
                self.conn = conn;
                self.broken = false;
                self.replies = Replies::On;
                self.select(0)?;
                return Ok(("RESET".into(), self.db));
            }
            _ => {}
        }
        if read_only && !reads(&upper, args) {
            return Ok((
                format!("(error) the data source is read-only: {upper} is not allowed"),
                self.db,
            ));
        }
        self.select(db)?;
        let mut cmd = redis::cmd(&upper);
        for arg in args {
            cmd.arg(arg.as_str());
        }
        match cmd.query::<Reply>(&mut self.conn) {
            Ok(reply) => {
                if upper == "SELECT" {
                    if let Some(index) = args.first().and_then(|arg| arg.parse().ok()) {
                        self.db = index;
                    }
                }
                let shown = match self.replies {
                    Replies::On => format_reply(&reply, 0),
                    Replies::Off => String::new(),
                    Replies::Skip => {
                        self.replies = Replies::On;
                        String::new()
                    }
                };
                Ok((shown, self.db))
            }
            Err(error)
                if error.is_io_error() || error.is_connection_dropped() || error.is_timeout() =>
            {
                self.note(&error);
                Err(redis_error("redis.command", error))
            }
            Err(error) => Ok((format!("(error) {}", reply_error(&error)), self.db)),
        }
    }

    /// Writes the keys matching `pattern` as a JSON array of `{key, type,
    /// ttl, value}`. `progress` gets the keys written and stops the export.
    pub fn export_json(
        &mut self,
        db: i64,
        pattern: &str,
        out: &mut dyn Write,
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<ExportReport, IdeError> {
        let io = |error: std::io::Error| {
            nosql_error("redis.export", error.to_string(), "check the file")
        };
        let mut report = ExportReport::default();
        writeln!(out, "[").map_err(io)?;
        let mut cursor = 0;
        loop {
            let (keys, next) = self.scan(db, pattern, cursor, 1000)?;
            for key in keys {
                let Some(entry) = self.key_json(db, &key)? else {
                    continue;
                };
                if report.items > 0 {
                    writeln!(out, ",").map_err(io)?;
                }
                write!(out, "  {entry}").map_err(io)?;
                report.items += 1;
            }
            cursor = next;
            if !progress(report.items) {
                report.cancelled = true;
                return Ok(report);
            }
            if cursor == 0 {
                break;
            }
        }
        if report.items > 0 {
            writeln!(out).map_err(io)?;
        }
        writeln!(out, "]").map_err(io)?;
        Ok(report)
    }

    /// One key as a JSON object (`None`: gone, or a type not exported).
    fn key_json(&mut self, db: i64, key: &[u8]) -> Result<Option<serde_json::Value>, IdeError> {
        use serde_json::{json, Value as Json};
        let Some(info) = self.key_info(db, key)? else {
            return Ok(None);
        };
        if matches!(info.ty, KeyType::Other(_)) {
            return Ok(None);
        }
        let mut rows = Vec::new();
        let mut cursor = Cursor::Start;
        loop {
            let page = if info.ty == KeyType::String {
                // The whole string, not the first megabyte.
                self.select(db)?;
                let value: Vec<u8> = self.query("redis.get", redis::cmd("GET").arg(key))?;
                ValuePage {
                    rows: vec![vec![value]],
                    next: Cursor::Done,
                    truncated: false,
                }
            } else {
                self.read(db, key, &info.ty, &cursor, 1000)?
            };
            rows.extend(page.rows);
            if page.next == Cursor::Done {
                break;
            }
            cursor = page.next;
        }
        let value = match info.ty {
            KeyType::String => json_bytes(&rows[0][0]),
            KeyType::Hash => pairs_json(rows.iter().map(|row| (&row[0][..], &row[1][..]))),
            KeyType::List => Json::Array(rows.iter().map(|row| json_bytes(&row[1])).collect()),
            KeyType::Set => Json::Array(rows.iter().map(|row| json_bytes(&row[0])).collect()),
            KeyType::ZSet => Json::Array(
                rows.iter()
                    .map(|row| {
                        let score: f64 = String::from_utf8_lossy(&row[1]).parse().unwrap_or(0.0);
                        json!([json_bytes(&row[0]), score])
                    })
                    .collect(),
            ),
            KeyType::Stream => Json::Array(
                rows.iter()
                    .map(|row| {
                        let fields: Json = serde_json::from_slice(&row[1]).unwrap_or(Json::Null);
                        json!({"id": String::from_utf8_lossy(&row[0]), "fields": fields})
                    })
                    .collect(),
            ),
            KeyType::Other(_) => Json::Null,
        };
        Ok(Some(json!({
            "key": json_bytes(key),
            "type": info.ty.name(),
            "ttl": info.ttl_ms.map(|ms| (ms + 999) / 1000),
            "value": value,
        })))
    }

    /// Reads keys back from a JSON export. Keys already there are skipped,
    /// or replaced with `replace`. Each key is written in one transaction.
    pub fn import_json(
        &mut self,
        db: i64,
        text: &str,
        replace: bool,
        progress: &mut dyn FnMut(usize) -> bool,
    ) -> Result<ImportReport, IdeError> {
        let entries: Vec<serde_json::Value> = serde_json::from_str(text).map_err(|error| {
            nosql_error(
                "redis.import",
                format!("not a JSON array of keys: {error}"),
                "use a file exported by PHP IDE",
            )
        })?;
        self.select(db)?;
        let mut report = ImportReport::default();
        for (index, entry) in entries.iter().enumerate() {
            match self.import_entry(entry, replace) {
                Ok(Some(true)) => report.replaced += 1,
                Ok(Some(false)) => report.created += 1,
                Ok(None) => report.skipped += 1,
                Err(message) => report.failed.push((index, message)),
            }
            if (index + 1) % 100 == 0 && !progress(index + 1) {
                report.cancelled = true;
                return Ok(report);
            }
        }
        progress(entries.len());
        Ok(report)
    }

    /// `Some(replaced)`, or `None` when skipped.
    fn import_entry(
        &mut self,
        entry: &serde_json::Value,
        replace: bool,
    ) -> Result<Option<bool>, String> {
        use serde_json::Value as Json;
        let key = entry.get("key").and_then(bytes_json).ok_or("no \"key\"")?;
        let ty = entry
            .get("type")
            .and_then(Json::as_str)
            .ok_or("no \"type\"")?;
        let value = entry.get("value").ok_or("no \"value\"")?;
        let ttl = entry.get("ttl").and_then(Json::as_u64);
        let exists: bool = redis::cmd("EXISTS")
            .arg(&key)
            .query(&mut self.conn)
            .map_err(|error| reply_error(&error))?;
        if exists && !replace {
            return Ok(None);
        }
        let items = |value: &Json| -> Result<Vec<Vec<u8>>, String> {
            value
                .as_array()
                .ok_or("the value must be an array")?
                .iter()
                .map(|item| bytes_json(item).ok_or_else(|| "an item is not a string".to_string()))
                .collect()
        };
        let mut pipe = redis::pipe();
        pipe.atomic();
        pipe.cmd("DEL").arg(&key).ignore();
        match ty {
            "string" => {
                let value = bytes_json(value).ok_or("the value must be a string")?;
                pipe.cmd("SET").arg(&key).arg(value).ignore();
            }
            "hash" => {
                let pairs = pairs_of(value)?;
                if pairs.is_empty() {
                    return Err("an empty hash".into());
                }
                let cmd = pipe.cmd("HSET").arg(&key);
                for (field, value) in pairs {
                    cmd.arg(field).arg(value);
                }
                cmd.ignore();
            }
            "list" | "set" => {
                let items = items(value)?;
                if items.is_empty() {
                    return Err(format!("an empty {ty}"));
                }
                let cmd = pipe
                    .cmd(if ty == "list" { "RPUSH" } else { "SADD" })
                    .arg(&key);
                for item in items {
                    cmd.arg(item);
                }
                cmd.ignore();
            }
            "zset" => {
                let members = value.as_array().ok_or("the value must be an array")?;
                if members.is_empty() {
                    return Err("an empty sorted set".into());
                }
                let cmd = pipe.cmd("ZADD").arg(&key);
                for member in members {
                    let pair = member.as_array().ok_or("each member is [member, score]")?;
                    let name = pair
                        .first()
                        .and_then(bytes_json)
                        .ok_or("a member is not a string")?;
                    let score = pair
                        .get(1)
                        .and_then(Json::as_f64)
                        .ok_or("a score is not a number")?;
                    cmd.arg(score).arg(name);
                }
                cmd.ignore();
            }
            "stream" => {
                let entries = value.as_array().ok_or("the value must be an array")?;
                if entries.is_empty() {
                    return Err("an empty stream".into());
                }
                for item in entries {
                    let id = item
                        .get("id")
                        .and_then(Json::as_str)
                        .ok_or("an entry has no id")?;
                    let fields = pairs_of(item.get("fields").ok_or("an entry has no fields")?)?;
                    let cmd = pipe.cmd("XADD").arg(&key).arg(id);
                    for (field, value) in fields {
                        cmd.arg(field).arg(value);
                    }
                    cmd.ignore();
                }
            }
            other => return Err(format!("type {other} is not imported")),
        }
        if let Some(seconds) = ttl {
            pipe.cmd("EXPIRE").arg(&key).arg(seconds.max(1)).ignore();
        }
        pipe.query::<()>(&mut self.conn)
            .map_err(|error| reply_error(&error))?;
        Ok(Some(exists))
    }
}

/// Bytes as JSON: a string when UTF-8, else `{"$hex": "…"}`.
fn json_bytes(bytes: &[u8]) -> serde_json::Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => serde_json::Value::String(text.to_string()),
        Err(_) => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            serde_json::json!({ "$hex": hex })
        }
    }
}

fn bytes_json(value: &serde_json::Value) -> Option<Vec<u8>> {
    match value {
        serde_json::Value::String(text) => Some(text.clone().into_bytes()),
        serde_json::Value::Object(map) => {
            let hex = map.get("$hex")?.as_str()?;
            (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
                .collect()
        }
        serde_json::Value::Number(number) => Some(number.to_string().into_bytes()),
        _ => None,
    }
}

/// Field-value pairs as a JSON object (UTF-8 names) or `[[field, value]…]`.
fn pairs_json<'a>(pairs: impl Iterator<Item = (&'a [u8], &'a [u8])>) -> serde_json::Value {
    let pairs: Vec<(&[u8], &[u8])> = pairs.collect();
    if pairs
        .iter()
        .all(|(field, _)| std::str::from_utf8(field).is_ok())
    {
        serde_json::Value::Object(
            pairs
                .iter()
                .map(|(field, value)| {
                    (
                        String::from_utf8_lossy(field).into_owned(),
                        json_bytes(value),
                    )
                })
                .collect(),
        )
    } else {
        serde_json::Value::Array(
            pairs
                .iter()
                .map(|(field, value)| serde_json::json!([json_bytes(field), json_bytes(value)]))
                .collect(),
        )
    }
}

/// Field-value pairs (of a hash or a stream entry).
type Pairs = Vec<(Vec<u8>, Vec<u8>)>;

fn pairs_of(value: &serde_json::Value) -> Result<Pairs, String> {
    match value {
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(field, value)| {
                Ok((
                    field.clone().into_bytes(),
                    bytes_json(value).ok_or("a value is not a string")?,
                ))
            })
            .collect(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|pair| {
                let pair = pair.as_array().ok_or("each pair is [field, value]")?;
                Ok((
                    pair.first()
                        .and_then(bytes_json)
                        .ok_or("a field is not a string")?,
                    pair.get(1)
                        .and_then(bytes_json)
                        .ok_or("a value is not a string")?,
                ))
            })
            .collect(),
        _ => Err("fields must be an object or [[field, value]…]".into()),
    }
}

/// A stream entry's fields as JSON text (the grid's cell).
fn fields_json(fields: &[(Vec<u8>, Vec<u8>)]) -> String {
    pairs_json(fields.iter().map(|(field, value)| (&field[..], &value[..]))).to_string()
}

/// The entries of an XRANGE reply: ID and fields.
fn stream_entries(reply: &Reply) -> Vec<(String, Pairs)> {
    let bytes = |value: &Reply| match value {
        Reply::BulkString(bytes) => bytes.clone(),
        Reply::SimpleString(text) => text.clone().into_bytes(),
        other => format!("{other:?}").into_bytes(),
    };
    let Reply::Array(entries) = reply else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let Reply::Array(parts) = entry else {
                return None;
            };
            let id = String::from_utf8_lossy(&bytes(parts.first()?)).into_owned();
            let fields = match parts.get(1)? {
                Reply::Array(items) => items
                    .chunks(2)
                    .filter(|pair| pair.len() == 2)
                    .map(|pair| (bytes(&pair[0]), bytes(&pair[1])))
                    .collect(),
                Reply::Map(items) => items.iter().map(|(f, v)| (bytes(f), bytes(v))).collect(),
                _ => Vec::new(),
            };
            Some((id, fields))
        })
        .collect()
}

/// A reply as redis-cli writes it.
pub fn format_reply(reply: &Reply, indent: usize) -> String {
    let quoted = |bytes: &[u8]| {
        let mut out = String::from("\"");
        for chunk in bytes.utf8_chunks() {
            for c in chunk.valid().chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
                    c => out.push(c),
                }
            }
            for byte in chunk.invalid() {
                out.push_str(&format!("\\x{byte:02x}"));
            }
        }
        out.push('"');
        out
    };
    let list = |items: &mut dyn Iterator<Item = String>| {
        let items: Vec<String> = items.collect();
        if items.is_empty() {
            return "(empty array)".to_string();
        }
        let width = items.len().to_string().len();
        items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let prefix = format!("{:>width$}) ", index + 1);
                let pad = " ".repeat(indent);
                let lead = if index == 0 { String::new() } else { pad };
                format!("{lead}{prefix}{item}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let nested = |value: &Reply, width: usize| format_reply(value, indent + width + 2);
    match reply {
        Reply::Nil => "(nil)".into(),
        Reply::Int(value) => format!("(integer) {value}"),
        Reply::BulkString(bytes) => quoted(bytes),
        Reply::SimpleString(text) => text.clone(),
        Reply::Okay => "OK".into(),
        Reply::Double(value) => format!("(double) {value}"),
        Reply::Boolean(value) => format!("({value})"),
        Reply::VerbatimString { text, .. } => text.clone(),
        Reply::ServerError(error) => format!("(error) {error:?}"),
        Reply::Array(items) | Reply::Set(items) => {
            let width = items.len().to_string().len();
            list(&mut items.iter().map(|item| nested(item, width)))
        }
        Reply::Map(pairs) => {
            let width = (pairs.len() * 2).to_string().len();
            list(
                &mut pairs
                    .iter()
                    .flat_map(|(key, value)| [nested(key, width), nested(value, width)]),
            )
        }
        Reply::Attribute { data, .. } => format_reply(data, indent),
        Reply::Push { data, .. } => {
            let width = data.len().to_string().len();
            list(&mut data.iter().map(|item| nested(item, width)))
        }
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_read_like_redis_cli() {
        assert_eq!(format_reply(&Reply::Nil, 0), "(nil)");
        assert_eq!(format_reply(&Reply::Int(3), 0), "(integer) 3");
        assert_eq!(format_reply(&Reply::Okay, 0), "OK");
        assert_eq!(
            format_reply(&Reply::BulkString(b"a \"b\"\n\xff".to_vec()), 0),
            "\"a \\\"b\\\"\\n\\xff\""
        );
        let nested = Reply::Array(vec![
            Reply::BulkString(b"one".to_vec()),
            Reply::Array(vec![Reply::Int(1), Reply::Int(2)]),
        ]);
        assert_eq!(
            format_reply(&nested, 0),
            "1) \"one\"\n2) 1) (integer) 1\n   2) (integer) 2"
        );
        assert_eq!(format_reply(&Reply::Array(vec![]), 0), "(empty array)");
    }

    #[test]
    fn read_only_consoles_run_only_what_reads() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(reads("GET", &args(&["k"])));
        assert!(!reads("SET", &args(&["k", "v"])));
        assert!(reads("CONFIG", &args(&["get", "maxmemory"])));
        assert!(!reads("CONFIG", &args(&["SET", "maxmemory", "1"])));
        assert!(reads("CLIENT", &args(&["LIST"])));
        assert!(!reads("CLIENT", &args(&["KILL", "ID", "1"])));
        assert!(!reads("FLUSHALL", &args(&[])));
    }

    #[test]
    fn values_in_json_keep_their_bytes() {
        assert_eq!(json_bytes(b"plain"), serde_json::json!("plain"));
        let binary = json_bytes(b"\xff\x00");
        assert_eq!(binary, serde_json::json!({"$hex": "ff00"}));
        assert_eq!(bytes_json(&binary).unwrap(), b"\xff\x00");
        let pairs = pairs_json([(&b"f"[..], &b"v"[..])].into_iter());
        assert_eq!(pairs, serde_json::json!({"f": "v"}));
        assert_eq!(pairs_of(&pairs).unwrap(), [(b"f".to_vec(), b"v".to_vec())]);
        let odd = pairs_json([(&b"\xff"[..], &b"v"[..])].into_iter());
        assert_eq!(pairs_of(&odd).unwrap(), [(b"\xff".to_vec(), b"v".to_vec())]);
    }
}
