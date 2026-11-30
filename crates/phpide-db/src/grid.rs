//! Grade paginada, views e exportação — `T-DB-005-01/02/03/04`.
//!
//! - [`paginate`]: query server-side com LIMIT/OFFSET/ORDER BY/WHERE por
//!   dialeto (ordenação e filtros **no servidor**, DB-005-03);
//! - [`export_csv`] / [`export_sql`]: exportação (DB-005-04);
//! - [`CellView`]: Table/Text/Record (DB-005-02) — Value Editor age sobre
//!   `edit::PendingChanges` (DB-006-02).

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::{DbSession, ExecResult, QueryOptions};
use crate::value::Value;

/// Página da grade (DB-005-01): janela LIMIT/OFFSET server-side.
#[derive(Debug, Clone, PartialEq)]
pub struct GridPage {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub offset: u64,
    /// Total real quando o driver o informa (COUNT paralelo), senão None.
    pub total: Option<u64>,
}

/// Monta SELECT paginado por dialeto (quoting de identificadores).
pub fn paginate(
    session: &mut dyn DbSession,
    table: &str,
    page: u64,
    page_size: u64,
    opts: &QueryOptions,
) -> Result<GridPage, IdeError> {
    paginate_in(session, None, table, page, page_size, opts)
}

/// [`paginate`] for a table of `schema` (the session's default when `None`).
pub fn paginate_in(
    session: &mut dyn DbSession,
    schema: Option<&str>,
    table: &str,
    page: u64,
    page_size: u64,
    opts: &QueryOptions,
) -> Result<GridPage, IdeError> {
    let ident = match schema {
        Some(schema) => format!(
            "{}.{}",
            quote_ident(session.kind(), schema),
            quote_ident(session.kind(), table)
        ),
        None => quote_ident(session.kind(), table),
    };
    let mut sql = format!("SELECT * FROM {ident}");
    if !opts.filters.is_empty() {
        let filters = opts
            .filters
            .iter()
            .map(|filter| filter_sql(session.kind(), filter))
            .collect::<Result<Vec<_>, _>>()?;
        sql.push_str(&format!(" WHERE {}", filters.join(" AND ")));
    }
    if let Some((col, asc)) = &opts.order_by {
        sql.push_str(&format!(
            " ORDER BY {} {}",
            quote_ident(session.kind(), col),
            if *asc { "ASC" } else { "DESC" }
        ));
    }
    let limit = opts.limit.unwrap_or(page_size);
    let offset = opts.offset.unwrap_or(page * page_size);
    sql.push(' ');
    sql.push_str(&limit_sql(
        session.kind(),
        opts.order_by.is_some(),
        limit,
        offset,
    ));
    match session.execute(&sql, &QueryOptions::default())? {
        ExecResult::Rows { columns, rows, .. } => Ok(GridPage {
            columns,
            rows,
            offset,
            total: None,
        }),
        other => Err(IdeError::new(
            Component::Db,
            "grid.paginate",
            ErrorKind::InvalidInput,
            format!("unexpected page result: {other:?}"),
            "check the table name",
        )),
    }
}

/// Quoting de identificador por dialeto.
pub fn quote_ident(kind: crate::contracts::DriverKind, name: &str) -> String {
    kind.dialect().quote_ident(name)
}

/// Rows `offset .. offset + size` of a query, after its `ORDER BY` (if
/// `ordered`): `LIMIT … OFFSET`, or `OFFSET … FETCH` in SQL Server (which
/// needs an `ORDER BY`) and Oracle.
pub fn limit_sql(
    kind: crate::contracts::DriverKind,
    ordered: bool,
    size: u64,
    offset: u64,
) -> String {
    use crate::contracts::DriverKind;
    match kind {
        DriverKind::SqlServer => format!(
            "{}OFFSET {offset} ROWS FETCH NEXT {size} ROWS ONLY",
            if ordered {
                ""
            } else {
                "ORDER BY (SELECT NULL) "
            }
        ),
        DriverKind::Oracle => format!("OFFSET {offset} ROWS FETCH NEXT {size} ROWS ONLY"),
        _ => format!("LIMIT {size} OFFSET {offset}"),
    }
}

/// `schema.table` quoted, or just the table in the session's default schema.
pub fn qualified(kind: crate::contracts::DriverKind, schema: Option<&str>, table: &str) -> String {
    match schema {
        Some(schema) => format!("{}.{}", quote_ident(kind, schema), quote_ident(kind, table)),
        None => quote_ident(kind, table),
    }
}

/// A value written as an SQL literal of the dialect (previews, copied
/// INSERT/UPDATE statements, SQL exports). MySQL strings escape the
/// backslash too; PostgreSQL bytes use its `\x` text form.
pub fn sql_literal(kind: crate::contracts::DriverKind, value: &Value) -> String {
    use crate::contracts::DriverKind;
    let quoted = |text: &str| {
        let text = text.replace('\'', "''");
        match kind {
            DriverKind::MySql | DriverKind::ClickHouse => {
                format!("'{}'", text.replace('\\', "\\\\"))
            }
            // A Unicode string.
            DriverKind::SqlServer => format!("N'{text}'"),
            _ => format!("'{text}'"),
        }
    };
    match value {
        Value::Null => "NULL".into(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) if value.is_finite() => value.to_string(),
        Value::Float(value) => quoted(&value.to_string()),
        Value::Decimal(value) => value.clone(),
        Value::Bool(value) => match kind {
            DriverKind::Sqlite | DriverKind::Fake | DriverKind::SqlServer | DriverKind::Oracle => {
                i32::from(*value).to_string()
            }
            _ => value.to_string().to_uppercase(),
        },
        Value::Bytes(bytes) => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
            match kind {
                DriverKind::PostgreSql => format!("'\\x{hex}'"),
                DriverKind::SqlServer => format!("0x{hex}"),
                DriverKind::Oracle => format!("HEXTORAW('{hex}')"),
                DriverKind::ClickHouse => format!("unhex('{hex}')"),
                _ => format!("X'{hex}'"),
            }
        }
        other => quoted(&other.display()),
    }
}

/// The rows of a table as the data editor reads them: an optional `WHERE`
/// condition and `ORDER BY` list typed by the user (17.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableQuery {
    pub schema: Option<String>,
    pub table: String,
    /// The condition after `WHERE`, as typed.
    pub filter: Option<String>,
    /// The list after `ORDER BY`, as typed.
    pub order: Option<String>,
}

impl TableQuery {
    pub fn new(schema: Option<&str>, table: &str) -> Self {
        TableQuery {
            schema: schema.map(str::to_string),
            table: table.to_string(),
            filter: None,
            order: None,
        }
    }

    /// `FROM … [WHERE …]`. Typed fragments go on their own lines, so a `--`
    /// comment in them ends there and cannot swallow what follows (the
    /// `LIMIT`); a fragment with more than one statement is refused.
    fn source_sql(&self, kind: crate::contracts::DriverKind) -> Result<String, IdeError> {
        let mut sql = format!(
            "FROM {}",
            qualified(kind, self.schema.as_deref(), &self.table)
        );
        if let Some(filter) = fragment(kind, self.filter.as_deref(), "WHERE")? {
            sql.push_str(&format!("\nWHERE (\n{filter}\n)"));
        }
        Ok(sql)
    }

    /// `SELECT * … LIMIT size OFFSET page * size`.
    pub fn page_sql(
        &self,
        kind: crate::contracts::DriverKind,
        page: u64,
        size: u64,
    ) -> Result<String, IdeError> {
        let mut sql = format!("SELECT * {}", self.source_sql(kind)?);
        let order = fragment(kind, self.order.as_deref(), "ORDER BY")?;
        if let Some(order) = order {
            sql.push_str(&format!("\nORDER BY\n{order}\n"));
        }
        sql.push('\n');
        sql.push_str(&limit_sql(
            kind,
            order.is_some(),
            size,
            page.saturating_mul(size),
        ));
        Ok(sql)
    }

    /// `SELECT * …` with the order and no limit: every row (exports).
    pub fn select_sql(&self, kind: crate::contracts::DriverKind) -> Result<String, IdeError> {
        let mut sql = format!("SELECT * {}", self.source_sql(kind)?);
        if let Some(order) = fragment(kind, self.order.as_deref(), "ORDER BY")? {
            sql.push_str(&format!("\nORDER BY\n{order}\n"));
        }
        Ok(sql)
    }

    pub fn count_sql(&self, kind: crate::contracts::DriverKind) -> Result<String, IdeError> {
        Ok(format!("SELECT COUNT(*) {}", self.source_sql(kind)?))
    }
}

/// A typed fragment, trimmed; `None` when blank.
fn fragment<'a>(
    kind: crate::contracts::DriverKind,
    text: Option<&'a str>,
    clause: &str,
) -> Result<Option<&'a str>, IdeError> {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let statements = phpide_sql::split_statements(text, kind.dialect());
    if statements.len() > 1 || text.trim_end().ends_with(';') {
        return Err(IdeError::new(
            Component::Db,
            "grid.filter",
            ErrorKind::InvalidInput,
            format!("the {clause} text must be a single expression, without ;"),
            format!("remove the ; from the {clause} field"),
        ));
    }
    Ok(Some(text))
}

/// One page of a table (17.1): server-side `WHERE`, `ORDER BY` and
/// `LIMIT`/`OFFSET`.
pub fn table_page(
    session: &mut dyn DbSession,
    query: &TableQuery,
    page: u64,
    size: u64,
) -> Result<GridPage, IdeError> {
    let sql = query.page_sql(session.kind(), page, size)?;
    match session.execute(&sql, &QueryOptions::default())? {
        ExecResult::Rows { columns, rows, .. } => Ok(GridPage {
            columns,
            rows,
            offset: page.saturating_mul(size),
            total: None,
        }),
        other => Err(IdeError::new(
            Component::Db,
            "grid.page",
            ErrorKind::InvalidInput,
            format!("unexpected page result: {other:?}"),
            "check the table name",
        )),
    }
}

/// `COUNT(*)` of the rows the query shows (Count rows, 17.1).
pub fn count_rows(session: &mut dyn DbSession, query: &TableQuery) -> Result<u64, IdeError> {
    let sql = query.count_sql(session.kind())?;
    let count = match session.execute(&sql, &QueryOptions::default())? {
        ExecResult::Rows { rows, .. } => rows.first().and_then(|row| row.first()).cloned(),
        _ => None,
    };
    match count {
        Some(Value::Int(count)) => Ok(count.max(0) as u64),
        Some(Value::Decimal(text)) | Some(Value::Text(text)) => {
            text.trim().parse().map_err(|_| count_error(&text))
        }
        other => Err(count_error(&format!("{other:?}"))),
    }
}

fn count_error(got: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "grid.count",
        ErrorKind::Other,
        format!("the server did not return a count: {got}"),
        "reload the table",
    )
}

fn filter_sql(
    kind: crate::contracts::DriverKind,
    filter: &crate::contracts::GridFilter,
) -> Result<String, IdeError> {
    use crate::contracts::FilterOperator;
    let column = quote_ident(kind, &filter.column);
    let operator = match filter.operator {
        FilterOperator::IsNull => return Ok(format!("{column} IS NULL")),
        FilterOperator::IsNotNull => return Ok(format!("{column} IS NOT NULL")),
        FilterOperator::Eq => "=",
        FilterOperator::NotEq => "<>",
        FilterOperator::Less => "<",
        FilterOperator::LessEq => "<=",
        FilterOperator::Greater => ">",
        FilterOperator::GreaterEq => ">=",
        FilterOperator::Like => "LIKE",
    };
    if filter.value.is_null() {
        return Err(IdeError::new(
            Component::Db,
            "grid.filter",
            ErrorKind::InvalidInput,
            "NULL exige operador IS NULL ou IS NOT NULL",
            "escolha um operador de nulo ou informe um valor",
        ));
    }
    let value = match &filter.value {
        Value::Int(value) => value.to_string(),
        Value::Float(value) if value.is_finite() => value.to_string(),
        Value::Float(_) => {
            return Err(IdeError::new(
                Component::Db,
                "grid.filter",
                ErrorKind::InvalidInput,
                "numeric filter is not finite",
                "enter a finite number",
            ))
        }
        Value::Bool(value) => value.to_string(),
        Value::Decimal(value) => value
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|_| value.clone())
            .ok_or_else(|| {
                IdeError::new(
                    Component::Db,
                    "grid.filter",
                    ErrorKind::InvalidInput,
                    "invalid decimal",
                    "enter a valid decimal",
                )
            })?,
        Value::Bytes(value) => format!(
            "X'{}'",
            value
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect::<String>()
        ),
        other => format!("'{}'", other.display().replace('\'', "''")),
    };
    Ok(format!("{column} {operator} {value}"))
}

/// Célula formatada para a view Text (uma coluna por linha, Record por
/// chave=valor) — DB-005-02.
pub enum CellView {
    Table,
    /// Text: linhas "col: valor" de uma linha do resultset.
    Text(Vec<String>),
    /// Record: pares (coluna, valor) da linha.
    Record(Vec<(String, Value)>),
}

pub fn text_view(columns: &[String], row: &[Value]) -> CellView {
    CellView::Text(
        columns
            .iter()
            .zip(row.iter())
            .map(|(c, v)| format!("{c}: {}", v.display()))
            .collect(),
    )
}

pub fn record_view(columns: &[String], row: &[Value]) -> CellView {
    CellView::Record(columns.iter().cloned().zip(row.iter().cloned()).collect())
}

/// Exporta CSV (DB-005-04): cabeçalho + valores display; NULL vazio.
pub fn export_csv(columns: &[String], rows: &[Vec<Value>]) -> String {
    let mut out = String::new();
    let esc = |s: &str| {
        if s.contains([',', '"', '\n']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };
    out.push_str(&columns.iter().map(|c| esc(c)).collect::<Vec<_>>().join(","));
    out.push('\n');
    for row in rows {
        out.push_str(
            &row.iter()
                .map(|v| {
                    if v.is_null() {
                        String::new()
                    } else {
                        esc(&v.display())
                    }
                })
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    out
}

/// Exporta como INSERTs (dump da página) — DB-005-04.
pub fn export_sql(
    kind: crate::contracts::DriverKind,
    table: &str,
    columns: &[String],
    rows: &[Vec<Value>],
) -> String {
    let t = quote_ident(kind, table);
    let cols = columns
        .iter()
        .map(|c| quote_ident(kind, c))
        .collect::<Vec<_>>()
        .join(", ");
    let literal = |v: &Value| sql_literal(kind, v);
    rows.iter()
        .map(|row| {
            let vals = row.iter().map(literal).collect::<Vec<_>>().join(", ");
            format!("INSERT INTO {t} ({cols}) VALUES ({vals});")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_escapes_and_nulls() {
        let csv = export_csv(
            &["id".into(), "nome".into()],
            &[
                vec![Value::Int(1), Value::Text("a,b".into())],
                vec![Value::Null, Value::Text("x\"y".into())],
            ],
        );
        let lines: Vec<_> = csv.lines().collect();
        assert_eq!(lines[0], "id,nome");
        assert_eq!(lines[1], "1,\"a,b\"");
        assert_eq!(lines[2], ",\"x\"\"y\"");
    }

    #[test]
    fn sql_dump_quotes_by_dialect_and_types() {
        let cols = vec!["id".to_string(), "d".to_string(), "b".to_string()];
        let rows = vec![vec![
            Value::Int(5),
            Value::Decimal("1.10".into()),
            Value::Bytes(vec![0xCA, 0xFE]),
        ]];
        let pg = export_sql(crate::contracts::DriverKind::Sqlite, "t", &cols, &rows);
        assert!(pg.contains("INSERT INTO \"t\" (\"id\", \"d\", \"b\") VALUES (5, 1.10, X'CAFE');"));
        let my = export_sql(crate::contracts::DriverKind::MySql, "t", &cols, &rows);
        assert!(my.contains("INSERT INTO `t` (`id`, `d`, `b`) VALUES"));
        let n = export_sql(
            crate::contracts::DriverKind::Sqlite,
            "t",
            &cols,
            &[vec![Value::Null]],
        );
        assert!(n.contains("VALUES (NULL);"));
    }

    #[test]
    fn views_build_text_and_record() {
        let cols = vec!["a".to_string(), "b".to_string()];
        let row = vec![Value::Int(1), Value::Text("x".into())];
        match text_view(&cols, &row) {
            CellView::Text(lines) => assert_eq!(lines, vec!["a: 1", "b: x"]),
            _ => panic!("text view"),
        }
        match record_view(&cols, &row) {
            CellView::Record(pairs) => {
                assert_eq!(pairs[1], ("b".to_string(), Value::Text("x".into())))
            }
            _ => panic!("record view"),
        }
        // Text/Record preservam NULL como "NULL" textual (não sucesso falso).
        match text_view(&cols, &[Value::Null, Value::Null]) {
            CellView::Text(lines) => assert_eq!(lines[0], "a: NULL"),
            _ => panic!(),
        }
    }

    #[test]
    fn identifiers_and_structured_filters_resist_injection() {
        assert_eq!(
            quote_ident(crate::contracts::DriverKind::Sqlite, "a\"b; --"),
            "\"a\"\"b; --\""
        );
        assert_eq!(
            quote_ident(crate::contracts::DriverKind::MySql, "a`b"),
            "`a``b`"
        );
        let filter = crate::contracts::GridFilter {
            column: "nome\"; DROP TABLE users; --".into(),
            operator: crate::contracts::FilterOperator::Eq,
            value: Value::Text("x'; DROP TABLE users; -- 😀".into()),
        };
        let sql = filter_sql(crate::contracts::DriverKind::Sqlite, &filter).unwrap();
        assert!(sql.starts_with("\"nome\"\"; DROP TABLE users; --\" = '"));
        assert!(sql.contains("x''; DROP TABLE users; -- 😀"));
        assert!(sql.ends_with('\''));
        let null = crate::contracts::GridFilter {
            column: "x".into(),
            operator: crate::contracts::FilterOperator::Eq,
            value: Value::Null,
        };
        assert!(filter_sql(crate::contracts::DriverKind::Sqlite, &null).is_err());
    }
}
