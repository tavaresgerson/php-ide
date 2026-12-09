//! Column types and defaults from one dialect to another (40.2, 37.4):
//! exporting a PostgreSQL model as MySQL, a MySQL dump as SQLite… Types
//! with an obvious counterpart are translated; the rest stay as written,
//! and the caller lists what may not carry over.

use crate::model::Dialect;

/// The type in `to`, and a note when it is not an exact match.
pub fn translate_type(from: Dialect, to: Dialect, data_type: &str) -> (String, Option<String>) {
    if from == to || (from.is_mysql_family() && to.is_mysql_family()) {
        return (data_type.to_string(), None);
    }
    let (base, args) = split(data_type);
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("[]") && to != Dialect::PostgreSql {
        let target = if to == Dialect::Sqlite {
            "TEXT"
        } else {
            "JSON"
        };
        return (
            target.to_string(),
            Some(format!("array type {data_type} becomes {target}")),
        );
    }
    let mapped = match to {
        Dialect::PostgreSql => to_postgres(&lower, args),
        Dialect::MySql | Dialect::MariaDb => to_mysql(&lower, args),
        Dialect::Sqlite => to_sqlite(&lower, args),
    };
    match mapped {
        Some((text, exact)) => {
            let note = (!exact).then(|| format!("{data_type} becomes {text}"));
            (text, note)
        }
        None => (data_type.to_string(), None),
    }
}

/// `varchar(80)` → (`varchar`, Some("80")).
fn split(data_type: &str) -> (&str, Option<&str>) {
    match data_type.find('(') {
        Some(open) if data_type.ends_with(')') => (
            data_type[..open].trim(),
            Some(&data_type[open + 1..data_type.len() - 1]),
        ),
        _ => (data_type.trim(), None),
    }
}

fn with_args(name: &str, args: Option<&str>) -> String {
    match args {
        Some(args) => format!("{name}({args})"),
        None => name.to_string(),
    }
}

/// `(type, exact)`.
fn to_postgres(base: &str, args: Option<&str>) -> Option<(String, bool)> {
    let unsigned = base.ends_with(" unsigned");
    let base = base.trim_end_matches(" unsigned");
    let text = match base {
        "tinyint" if args == Some("1") => ("boolean", true),
        "tinyint" | "smallint" => (if unsigned { "integer" } else { "smallint" }, true),
        "mediumint" => ("integer", true),
        "int" | "integer" => (if unsigned { "bigint" } else { "integer" }, true),
        "bigint" => {
            return Some((
                if unsigned { "numeric(20)" } else { "bigint" }.into(),
                !unsigned,
            ))
        }
        "double" | "real" => ("double precision", true),
        "float" => ("real", true),
        "datetime" => ("timestamp", true),
        "tinytext" | "mediumtext" | "longtext" => ("text", true),
        "tinyblob" | "blob" | "mediumblob" | "longblob" | "binary" | "varbinary" => ("bytea", true),
        "year" => ("smallint", false),
        "decimal" | "numeric" => return Some((with_args("numeric", args), true)),
        "varchar" | "char" | "character varying" | "character" => {
            return Some((with_args(base, args), true))
        }
        _ => return None,
    };
    Some((text.0.to_string(), text.1))
}

fn to_mysql(base: &str, args: Option<&str>) -> Option<(String, bool)> {
    let text = match base {
        "boolean" | "bool" => ("TINYINT(1)", true),
        "integer" | "int4" | "serial" => ("INT", true),
        "smallint" | "int2" | "smallserial" => ("SMALLINT", true),
        "bigint" | "int8" | "bigserial" => ("BIGINT", true),
        "double precision" | "float8" => ("DOUBLE", true),
        "real" | "float4" => ("FLOAT", true),
        "text" => ("TEXT", true),
        "bytea" | "blob" => ("BLOB", true),
        "jsonb" | "json" => ("JSON", base == "json"),
        "uuid" => ("CHAR(36)", false),
        "timestamptz" | "timestamp with time zone" => ("TIMESTAMP", false),
        "timestamp" | "timestamp without time zone" => ("DATETIME", true),
        "timetz" | "time with time zone" => ("TIME", false),
        "inet" | "cidr" => ("VARCHAR(45)", false),
        "money" => ("DECIMAL(19,4)", false),
        "character varying" | "varchar" => {
            return Some((with_args("VARCHAR", args.or(Some("255"))), args.is_some()))
        }
        "character" | "char" => return Some((with_args("CHAR", args), true)),
        "numeric" | "decimal" => return Some((with_args("DECIMAL", args), true)),
        _ => return None,
    };
    Some((text.0.to_string(), text.1))
}

fn to_sqlite(base: &str, args: Option<&str>) -> Option<(String, bool)> {
    let base = base.trim_end_matches(" unsigned");
    let text = match base {
        "int" | "integer" | "smallint" | "bigint" | "tinyint" | "mediumint" | "serial"
        | "bigserial" | "smallserial" | "int2" | "int4" | "int8" => ("INTEGER", true),
        "boolean" | "bool" => ("INTEGER", false),
        "real" | "double" | "double precision" | "float" | "float4" | "float8" => ("REAL", true),
        "bytea" | "blob" | "tinyblob" | "mediumblob" | "longblob" | "binary" | "varbinary" => {
            ("BLOB", true)
        }
        "json" | "jsonb" | "uuid" | "inet" | "cidr" => ("TEXT", false),
        "text" | "tinytext" | "mediumtext" | "longtext" => ("TEXT", true),
        "varchar" | "character varying" | "char" | "character" => {
            return Some((with_args("VARCHAR", args), true))
        }
        "numeric" | "decimal" | "money" => {
            return Some((with_args("NUMERIC", args), base != "money"))
        }
        _ => return None,
    };
    Some((text.0.to_string(), text.1))
}

/// A default expression in `to`, and a note when it changed meaning or
/// may not run there.
pub fn translate_default(from: Dialect, to: Dialect, expression: &str) -> (String, Option<String>) {
    if from == to {
        return (expression.to_string(), None);
    }
    let lower = expression.trim().to_ascii_lowercase();
    let now = matches!(
        lower.as_str(),
        "now()" | "current_timestamp" | "current_timestamp()" | "localtimestamp"
    );
    if now {
        let text = if to == Dialect::PostgreSql {
            "now()"
        } else {
            "CURRENT_TIMESTAMP"
        };
        return (text.to_string(), None);
    }
    let function = lower.contains('(') && !lower.starts_with('\'');
    let note = function.then(|| format!("default {expression} may not exist in {}", to.label()));
    (expression.to_string(), note)
}
