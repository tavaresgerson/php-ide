//! Contratos dos drivers — `T-DB-001-01` (DB-001 P0).
//!
//! Interfaces separadas para conexão, metadados, execução, cancelamento,
//! transações e edição. Trocar de driver (fake ↔ SQLite ↔ PostgreSQL ↔
//! MySQL) não altera o modelo de sessões nem o query console — o aceite
//! DB-001.

use std::collections::BTreeMap;

use phpide_core::IdeError;

use crate::value::Value;

/// Identidade de um driver instalado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverKind {
    Fake,
    Sqlite,
    PostgreSql,
    MySql,
    /// Phase 22: key-value, no SQL (see [`crate::nosql`]).
    Redis,
    /// Phase 22: documents, no SQL (see [`crate::nosql`]).
    MongoDb,
    /// Phase 21: Microsoft SQL Server (TDS).
    SqlServer,
    /// Phase 21: Oracle, through the Oracle client libraries.
    Oracle,
    /// Phase 21: ClickHouse, over its HTTP interface.
    ClickHouse,
}

impl DriverKind {
    /// The SQL dialect of the driver (statement splitting, highlighting).
    pub const fn dialect(self) -> phpide_sql::Dialect {
        match self {
            DriverKind::PostgreSql => phpide_sql::Dialect::PostgreSql,
            DriverKind::MySql => phpide_sql::Dialect::MySql,
            DriverKind::SqlServer => phpide_sql::Dialect::SqlServer,
            DriverKind::Oracle => phpide_sql::Dialect::Oracle,
            DriverKind::ClickHouse => phpide_sql::Dialect::ClickHouse,
            _ => phpide_sql::Dialect::Standard,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            DriverKind::Fake => "fake",
            DriverKind::Sqlite => "sqlite",
            DriverKind::PostgreSql => "postgresql",
            DriverKind::MySql => "mysql",
            DriverKind::Redis => "redis",
            DriverKind::MongoDb => "mongodb",
            DriverKind::SqlServer => "sqlserver",
            DriverKind::Oracle => "oracle",
            DriverKind::ClickHouse => "clickhouse",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "fake" => Some(DriverKind::Fake),
            "sqlite" => Some(DriverKind::Sqlite),
            "postgresql" | "postgres" => Some(DriverKind::PostgreSql),
            "mysql" | "mariadb" => Some(DriverKind::MySql),
            "redis" => Some(DriverKind::Redis),
            "mongodb" => Some(DriverKind::MongoDb),
            "sqlserver" | "mssql" | "sqlsrv" => Some(DriverKind::SqlServer),
            "oracle" => Some(DriverKind::Oracle),
            "clickhouse" => Some(DriverKind::ClickHouse),
            _ => None,
        }
    }

    /// Speaks SQL ([`DbSession`]); Redis and MongoDB do not.
    pub const fn is_sql(self) -> bool {
        !matches!(self, DriverKind::Redis | DriverKind::MongoDb)
    }

    /// Has transactions ([`DbSession::begin`]); ClickHouse has none.
    pub const fn has_transactions(self) -> bool {
        !matches!(
            self,
            DriverKind::ClickHouse | DriverKind::Redis | DriverKind::MongoDb
        )
    }

    /// The statements of a savepoint called `name` inside a transaction;
    /// `None` without transactions. SQL Server names them with
    /// `SAVE TRANSACTION`; SQL Server and Oracle release none.
    pub fn savepoint(self, name: &str) -> Option<Savepoint> {
        if !self.has_transactions() {
            return None;
        }
        Some(match self {
            DriverKind::SqlServer => Savepoint {
                set: format!("SAVE TRANSACTION {name}"),
                back: format!("ROLLBACK TRANSACTION {name}"),
                release: None,
            },
            DriverKind::Oracle => Savepoint {
                set: format!("SAVEPOINT {name}"),
                back: format!("ROLLBACK TO SAVEPOINT {name}"),
                release: None,
            },
            _ => Savepoint {
                set: format!("SAVEPOINT {name}"),
                back: format!("ROLLBACK TO SAVEPOINT {name}"),
                release: Some(format!("RELEASE SAVEPOINT {name}")),
            },
        })
    }
}

/// The statements of a savepoint ([`DriverKind::savepoint`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Savepoint {
    pub set: String,
    /// Back to the savepoint (the transaction stays open).
    pub back: String,
    pub release: Option<String>,
}

/// Coluna de uma tabela (introspection).
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnMeta {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    pub primary_key: bool,
}

/// Visão de uma tabela/vista.
#[derive(Debug, Clone, PartialEq)]
pub struct TableMeta {
    pub name: String,
    /// "table" | "view".
    pub kind: String,
    pub columns: Vec<ColumnMeta>,
}

/// Esquema completo (introspection DB-003-01).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SchemaMeta {
    pub tables: Vec<TableMeta>,
    /// Erros parciais por objeto (introspection com falhas não derruba tudo).
    pub partial_errors: Vec<String>,
}

/// Resultado de uma execução no console.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecResult {
    /// SELECT: colunas + linhas (janela paginada pela grade).
    Rows {
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
        total: Option<u64>,
    },
    /// DML/DDL: linhas afetadas + mensagem.
    Affected { count: u64, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterOperator {
    Eq,
    NotEq,
    Less,
    LessEq,
    Greater,
    GreaterEq,
    Like,
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GridFilter {
    pub column: String,
    pub operator: FilterOperator,
    pub value: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueryOptions {
    /// Server-side page (`LIMIT`/`OFFSET`), for table data.
    pub limit: Option<u64>,
    /// Console results: rows fetched at most. A result with more rows comes
    /// back with these and `total: None`; the rest is never read.
    pub max_rows: Option<u64>,
    pub offset: Option<u64>,
    pub order_by: Option<(String, bool)>,
    pub filters: Vec<GridFilter>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnUpdate {
    pub column: String,
    pub old: Value,
    pub new: Value,
}

/// UPDATE of one row found by its key, with optimistic concurrency: the
/// old value of each changed column is part of the condition, so a row
/// changed by someone else meanwhile matches nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct RowUpdate {
    /// `None`: the session's default schema.
    pub schema: Option<String>,
    pub table: String,
    pub key: Vec<(String, Value)>,
    pub changes: Vec<ColumnUpdate>,
}

/// INSERT of one row. Columns left out get their default (`DEFAULT
/// VALUES` when none is given).
#[derive(Debug, Clone, PartialEq)]
pub struct RowInsert {
    pub schema: Option<String>,
    pub table: String,
    pub values: Vec<(String, Value)>,
}

/// DELETE of one row found by its key.
#[derive(Debug, Clone, PartialEq)]
pub struct RowDelete {
    pub schema: Option<String>,
    pub table: String,
    pub key: Vec<(String, Value)>,
}

/// Receives the rows of [`DbSession::stream`] a batch at a time, with the
/// columns; false stops the reading.
pub type RowSink<'a> = dyn FnMut(&[String], Vec<Vec<Value>>) -> bool + 'a;

/// Uma sessão conectada (cancelável, transacional).
pub trait DbSession: Send {
    fn kind(&self) -> DriverKind;
    /// Introspection do catálogo (DB-003-01).
    fn schema(&mut self) -> Result<SchemaMeta, IdeError>;
    /// Executa um statement (DB-004-03). Não executa múltiplos statements.
    fn execute(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError>;
    /// Cancela a execução em curso (DB-004-04).
    fn cancel(&self);
    fn cancellation_callback(&self) -> Option<std::sync::Arc<dyn Fn() + Send + Sync>> {
        None
    }
    /// Estado da transação (DB-006-04).
    fn in_transaction(&self) -> bool;
    fn begin(&mut self) -> Result<(), IdeError>;
    fn commit(&mut self) -> Result<(), IdeError>;
    fn rollback(&mut self) -> Result<(), IdeError>;
    /// Edição de linha: aplica um UPDATE por chave (DB-006-02), com checagem
    /// de concorrência (linhas afetadas ≠ 1 → conflito, DB-006-05).
    fn update_row(&mut self, update: &RowUpdate) -> Result<u64, IdeError>;
    /// Inserts a row; the rows inserted (1).
    fn insert_row(&mut self, insert: &RowInsert) -> Result<u64, IdeError>;
    /// Deletes the row with the key; the rows deleted (≠ 1 is a conflict).
    fn delete_row(&mut self, delete: &RowDelete) -> Result<u64, IdeError>;
    /// The rows of a query handed to `sink` about `batch` at a time, so an
    /// export never holds the whole result (18.1). `sink` gets the columns
    /// with every batch (once with no rows for an empty result) and stops
    /// the reading when it returns false. The rows handed over.
    ///
    /// This default reads the whole result first; the real drivers stream.
    fn stream(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<u64, IdeError> {
        match self.execute(sql, &QueryOptions::default())? {
            ExecResult::Rows { columns, rows, .. } => {
                if rows.is_empty() {
                    sink(&columns, Vec::new());
                    return Ok(0);
                }
                let mut handed = 0;
                let mut rows = rows.into_iter();
                loop {
                    let chunk: Vec<Vec<Value>> = rows.by_ref().take(batch.max(1)).collect();
                    if chunk.is_empty() {
                        break;
                    }
                    handed += chunk.len() as u64;
                    if !sink(&columns, chunk) {
                        break;
                    }
                }
                Ok(handed)
            }
            ExecResult::Affected { .. } => Err(not_a_query()),
        }
    }
}

/// A statement without rows given to [`DbSession::stream`].
pub fn not_a_query() -> IdeError {
    IdeError::new(
        phpide_core::Component::Db,
        "db.stream",
        phpide_core::ErrorKind::InvalidInput,
        "the statement returns no rows",
        "export a SELECT (or another statement that returns rows)",
    )
}

/// Fábrica de sessões ( Driver provider ).
pub trait Driver: Send + Sync {
    fn kind(&self) -> DriverKind;
    /// Test Connection (DB-002-03): abre, pinga, fecha; diagnóstico no erro.
    fn test(&self, url: &str) -> Result<String, IdeError>;
    fn connect(&self, url: &str) -> Result<Box<dyn DbSession>, IdeError>;
}

/// Parser de URL de conexão (sqlite://path, fake://, postgresql://user:pass@host/db).
pub fn parse_url(url: &str) -> Result<(DriverKind, BTreeMap<String, String>), IdeError> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| {
        IdeError::new(
            phpide_core::Component::Db,
            "db.parse_url",
            phpide_core::ErrorKind::InvalidInput,
            format!("URL sem esquema: {url}"),
            "use sqlite://caminho.db, fake:// ou postgresql://…",
        )
    })?;
    let kind = DriverKind::from_name(scheme).ok_or_else(|| {
        IdeError::new(
            phpide_core::Component::Db,
            "db.parse_url",
            phpide_core::ErrorKind::InvalidInput,
            format!("unknown driver: {scheme}"),
            "use sqlite, fake, postgresql or mysql",
        )
    })?;
    let mut params = BTreeMap::new();
    match kind {
        DriverKind::Sqlite | DriverKind::Fake => {
            params.insert("path".into(), rest.to_string());
        }
        DriverKind::PostgreSql
        | DriverKind::MySql
        | DriverKind::Redis
        | DriverKind::MongoDb
        | DriverKind::SqlServer
        | DriverKind::Oracle
        | DriverKind::ClickHouse => {
            // user:pass@host:port/db?sslmode=disable
            let (auth, hostdb) = rest.split_once('@').unwrap_or(("", rest));
            if let Some((u, p)) = auth.split_once(':') {
                params.insert("user".into(), u.to_string());
                params.insert("password".into(), p.to_string());
            }
            let (hostport, db) = hostdb.split_once('/').unwrap_or((hostdb, ""));
            let (host, port) = hostport.split_once(':').unwrap_or((hostport, ""));
            params.insert("host".into(), host.to_string());
            params.insert("port".into(), port.to_string());
            params.insert("db".into(), db.split('?').next().unwrap_or("").to_string());
        }
    }
    Ok((kind, params))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let (k, p) = parse_url("sqlite:///tmp/x.db").unwrap();
        assert_eq!(k, DriverKind::Sqlite);
        assert_eq!(p["path"], "/tmp/x.db");
        let (k, p) = parse_url("postgresql://u:pw@localhost:5432/appdb").unwrap();
        assert_eq!(k, DriverKind::PostgreSql);
        assert_eq!(
            (p["user"].as_str(), p["password"].as_str(), p["db"].as_str()),
            ("u", "pw", "appdb")
        );
        let err = parse_url("sem-esquema").unwrap_err();
        assert_eq!(err.kind, phpide_core::ErrorKind::InvalidInput);
    }
}
