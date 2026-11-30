//! Data sources found in the project's `.env` (Phase 15.1): Laravel's
//! `DB_CONNECTION`, `DB_HOST`… and Symfony/Doctrine's `DATABASE_URL`. The
//! IDE offers them ready to save; the password goes to the local file, like
//! one typed in the dialog.

use std::collections::BTreeMap;
use std::path::Path;

use crate::contracts::DriverKind;
use crate::datasource::DataSource;

#[derive(Debug, Clone, PartialEq)]
pub struct Detected {
    pub source: DataSource,
    pub password: Option<String>,
    /// Where it came from, for the offer: `.env (Laravel)`.
    pub origin: String,
}

/// Data sources described by `.env` (and `.env.local` for Symfony).
pub fn detect(root: &Path) -> Vec<Detected> {
    let mut vars = BTreeMap::new();
    let mut url_file = ".env";
    for name in [".env", ".env.local"] {
        if let Ok(text) = std::fs::read_to_string(root.join(name)) {
            let mut own = BTreeMap::new();
            parse_dotenv(&text, &mut own);
            if own.contains_key("DATABASE_URL") {
                url_file = name;
            }
            parse_dotenv(&text, &mut vars);
        }
    }
    let mut found = Vec::new();
    if let Some(detected) = laravel(&vars, root) {
        found.push(detected);
    }
    if let Some(url) = vars.get("DATABASE_URL") {
        if let Some(detected) = doctrine(url, root, &format!("{url_file} (Doctrine)")) {
            found.push(detected);
        }
    }
    found
}

fn laravel(vars: &BTreeMap<String, String>, root: &Path) -> Option<Detected> {
    let connection = vars.get("DB_CONNECTION")?;
    let driver = match connection.as_str() {
        "mysql" | "mariadb" => DriverKind::MySql,
        "pgsql" | "postgres" | "postgresql" => DriverKind::PostgreSql,
        "sqlite" => DriverKind::Sqlite,
        "sqlsrv" => DriverKind::SqlServer,
        // yajra/laravel-oci8.
        "oracle" => DriverKind::Oracle,
        _ => return None,
    };
    let get = |name: &str| vars.get(name).filter(|value| !value.is_empty()).cloned();
    let mut source = DataSource::new("", driver);
    if driver == DriverKind::Sqlite {
        // Laravel's default file, relative to the project.
        let database = get("DB_DATABASE").unwrap_or_else(|| "database/database.sqlite".into());
        source.database = Path::new(&database)
            .strip_prefix(root)
            .map(|relative| relative.display().to_string())
            .unwrap_or(database);
        source.name = file_name(&source.database);
        return Some(Detected {
            source,
            password: None,
            origin: ".env (Laravel)".into(),
        });
    }
    source.host = get("DB_HOST").unwrap_or_else(|| "127.0.0.1".into());
    source.port = get("DB_PORT").and_then(|port| port.parse().ok());
    source.database = get("DB_DATABASE").unwrap_or_else(|| "laravel".into());
    source.user = get("DB_USERNAME").unwrap_or_else(|| {
        match driver {
            DriverKind::MySql => "root",
            DriverKind::SqlServer => "sa",
            DriverKind::Oracle => "system",
            _ => "postgres",
        }
        .into()
    });
    source.name = format!("{}@{}", source.database, source.host);
    Some(Detected {
        source,
        password: get("DB_PASSWORD"),
        origin: ".env (Laravel)".into(),
    })
}

fn doctrine(url: &str, root: &Path, origin: &str) -> Option<Detected> {
    let (scheme, _) = url.split_once("://")?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "mysql" | "mysql2" | "pdo-mysql" | "mariadb" => "mysql",
        "postgresql" | "postgres" | "pgsql" | "pdo-pgsql" => "postgresql",
        "sqlite" | "sqlite3" | "pdo-sqlite" => "sqlite",
        "sqlsrv" | "mssql" | "pdo-sqlsrv" => "sqlserver",
        "oci8" | "pdo-oci" | "oracle" => "oracle",
        _ => return None,
    }
    .to_string();
    let rest = &url[url.find("://")? + 3..];
    let project = root.display().to_string();
    let rest = rest.replace("%kernel.project_dir%", &project);
    let mut source = DataSource::new("", DriverKind::from_name(&scheme)?);
    if scheme == "sqlite" {
        // sqlite:///path (absolute) or sqlite:///%kernel.project_dir%/var/app.db
        let path = rest.split('?').next().unwrap_or("");
        let path = path
            .strip_prefix('/')
            .filter(|p| p.starts_with('/'))
            .unwrap_or(path);
        source.apply_url(&format!("sqlite://{path}"), root).ok()?;
        source.name = file_name(&source.database);
        return Some(Detected {
            source,
            password: None,
            origin: origin.into(),
        });
    }
    // Doctrine-only parameters (serverVersion, charset…) are not for the driver.
    let base = rest.split('?').next().unwrap_or(&rest);
    let password = source.apply_url(&format!("{scheme}://{base}"), root).ok()?;
    source.name = format!("{}@{}", source.database, source.host);
    Some(Detected {
        source,
        password,
        origin: origin.into(),
    })
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// Reads `KEY=value` lines into `vars` (later files override earlier ones):
/// `export`, comments, single quotes (literal), double quotes (escapes) and
/// `${VAR}`/`$VAR` from the variables read so far.
pub(crate) fn parse_dotenv(text: &str, vars: &mut BTreeMap<String, String>) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let value = value.trim();
        let parsed = if let Some(inner) = value.strip_prefix('\'') {
            inner.split('\'').next().unwrap_or("").to_string()
        } else if let Some(inner) = value.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => match chars.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some(other) => out.push(other),
                        None => {}
                    },
                    other => out.push(other),
                }
            }
            expand(&out, vars)
        } else {
            let unquoted = match value.find(" #") {
                Some(comment) => &value[..comment],
                None => value,
            };
            expand(unquoted.trim(), vars)
        };
        vars.insert(key.to_string(), parsed);
    }
}

fn expand(value: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('$') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let (name, consumed) = if let Some(braced) = after.strip_prefix('{') {
            match braced.find('}') {
                Some(end) => (&braced[..end], end + 2),
                None => ("", 0),
            }
        } else {
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            (&after[..end], end)
        };
        if name.is_empty() {
            out.push('$');
            rest = after;
            continue;
        }
        // `${VAR:-default}` keeps the default when VAR is unset.
        let (name, default) = name.split_once(":-").unwrap_or((name, ""));
        out.push_str(vars.get(name).map(String::as_str).unwrap_or(default));
        rest = &after[consumed..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        dir
    }

    #[test]
    fn laravel_mysql_and_postgres() {
        let dir = project(&[(
            ".env",
            "APP_NAME=Shop\n# database\nDB_CONNECTION=mysql\nDB_HOST=127.0.0.1\nDB_PORT=3307\n\
             DB_DATABASE=shop\nDB_USERNAME=\"${APP_NAME}_user\"\nDB_PASSWORD='p@ss #1' # comment\n",
        )]);
        let found = detect(dir.path());
        assert_eq!(found.len(), 1);
        let shop = &found[0];
        assert_eq!(shop.origin, ".env (Laravel)");
        assert_eq!(shop.source.driver, DriverKind::MySql);
        assert_eq!(
            (
                shop.source.host.as_str(),
                shop.source.port,
                shop.source.database.as_str(),
                shop.source.user.as_str()
            ),
            ("127.0.0.1", Some(3307), "shop", "Shop_user")
        );
        assert_eq!(shop.password.as_deref(), Some("p@ss #1"));
        assert_eq!(shop.source.name, "shop@127.0.0.1");

        let dir = project(&[(
            ".env",
            "DB_CONNECTION=pgsql\nDB_DATABASE=blog\nDB_PASSWORD=\n",
        )]);
        let blog = &detect(dir.path())[0];
        assert_eq!(blog.source.driver, DriverKind::PostgreSql);

        let dir = project(&[(
            ".env",
            "DB_CONNECTION=sqlsrv\nDB_HOST=db\nDB_PORT=1433\nDB_DATABASE=erp\n",
        )]);
        let erp = &detect(dir.path())[0];
        assert_eq!(
            (erp.source.driver, erp.source.user.as_str()),
            (DriverKind::SqlServer, "sa")
        );
        let dir = project(&[(".env", "DATABASE_URL=\"sqlsrv://app:pw@db:1433/erp\"\n")]);
        assert_eq!(detect(dir.path())[0].source.driver, DriverKind::SqlServer);
        assert_eq!(
            (blog.source.user.as_str(), blog.password.as_deref()),
            ("postgres", None)
        );
    }

    #[test]
    fn laravel_sqlite_defaults_to_the_project_file() {
        let dir = project(&[(".env", "DB_CONNECTION=sqlite\n# DB_DATABASE=laravel\n")]);
        let found = detect(dir.path());
        assert_eq!(found[0].source.database, "database/database.sqlite");
        assert_eq!(found[0].source.name, "database.sqlite");
        let absolute = format!(
            "DB_CONNECTION=sqlite\nDB_DATABASE={}/var/app.db\n",
            dir.path().display()
        );
        std::fs::write(dir.path().join(".env"), absolute).unwrap();
        assert_eq!(detect(dir.path())[0].source.database, "var/app.db");
    }

    #[test]
    fn doctrine_url_with_local_override() {
        let dir = project(&[
            (
                ".env",
                "DATABASE_URL=\"postgresql://app:!ChangeMe!@127.0.0.1:5432/app?serverVersion=16&charset=utf8\"\n",
            ),
            (
                ".env.local",
                "DATABASE_URL=\"mysql://shop:s%40cret@db:3306/shop?serverVersion=8.0.32&charset=utf8mb4\"\n",
            ),
        ]);
        let found = detect(dir.path());
        assert_eq!(found.len(), 1);
        let shop = &found[0];
        assert_eq!(shop.origin, ".env.local (Doctrine)");
        assert_eq!(shop.source.driver, DriverKind::MySql);
        assert_eq!(
            (shop.source.host.as_str(), shop.source.database.as_str()),
            ("db", "shop")
        );
        assert_eq!(shop.password.as_deref(), Some("s@cret"));
        assert!(
            shop.source.options.is_empty(),
            "Doctrine parameters dropped"
        );

        let dir = project(&[(
            ".env",
            "DATABASE_URL=\"sqlite:///%kernel.project_dir%/var/data.db\"\n",
        )]);
        let lite = &detect(dir.path())[0];
        assert_eq!(lite.source.driver, DriverKind::Sqlite);
        assert_eq!(lite.source.database, "var/data.db");
    }

    #[test]
    fn nothing_without_database_settings() {
        let dir = project(&[(".env", "APP_ENV=dev\nDB_CONNECTION=firebird\n")]);
        assert!(detect(dir.path()).is_empty());
        assert!(detect(Path::new("/nonexistent-phpide")).is_empty());
    }

    #[test]
    fn dotenv_syntax() {
        let mut vars = BTreeMap::new();
        parse_dotenv(
            "export A=1\nB = two words \nC=\"line\\nnext $A ${B}\"\nD='$A literal'\nE=${MISSING:-fallback}\n=bad\nF\n",
            &mut vars,
        );
        assert_eq!(vars["A"], "1");
        assert_eq!(vars["B"], "two words");
        assert_eq!(vars["C"], "line\nnext 1 two words");
        assert_eq!(vars["D"], "$A literal");
        assert_eq!(vars["E"], "fallback");
        assert_eq!(vars.len(), 5);
    }
}
