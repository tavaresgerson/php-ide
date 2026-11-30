//! Registro dos drivers de rede e seleção pelo esquema da URL.

use phpide_core::IdeError;

use crate::contracts::*;

pub fn builtin_drivers() -> Vec<Box<dyn Driver>> {
    vec![
        crate::drivers::sqlite::SqliteDriver::boxed(),
        crate::drivers::fake::FakeDriver::boxed(),
        crate::drivers::postgres::PostgresDriver::boxed(),
        crate::drivers::mysql::MysqlDriver::boxed(),
        crate::drivers::sqlserver::SqlServerDriver::boxed(),
        crate::drivers::clickhouse::ClickHouseDriver::boxed(),
    ]
}

pub fn driver_for(url: &str) -> Result<Box<dyn Driver>, IdeError> {
    let (kind, _) = parse_url(url)?;
    Ok(match kind {
        DriverKind::Sqlite => crate::drivers::sqlite::SqliteDriver::boxed(),
        DriverKind::Fake => crate::drivers::fake::FakeDriver::boxed(),
        DriverKind::PostgreSql => crate::drivers::postgres::PostgresDriver::boxed(),
        DriverKind::MySql => crate::drivers::mysql::MysqlDriver::boxed(),
        DriverKind::SqlServer => crate::drivers::sqlserver::SqlServerDriver::boxed(),
        DriverKind::ClickHouse => crate::drivers::clickhouse::ClickHouseDriver::boxed(),
        DriverKind::Oracle => {
            return Err(IdeError::new(
                phpide_core::Component::Db,
                "db.driver",
                phpide_core::ErrorKind::InvalidInput,
                format!("the {} driver is not ready yet", kind.label()),
                "use another data source",
            ))
        }
        DriverKind::Redis | DriverKind::MongoDb => {
            return Err(IdeError::new(
                phpide_core::Component::Db,
                "db.driver",
                phpide_core::ErrorKind::InvalidInput,
                format!("{} does not speak SQL", kind.label()),
                "open it from the Database tool window",
            ))
        }
    })
}

/// Opens a session for a data source URL: picks the driver and goes through
/// the SSH tunnel the URL asks for, if any (see [`crate::tunnel`]).
pub fn connect(url: &str) -> Result<Box<dyn DbSession>, IdeError> {
    let driver = driver_for(url)?;
    crate::tunnel::connect(&*driver, url)
}

/// Test Connection for a data source URL, through its SSH tunnel if any.
pub fn test(url: &str) -> Result<String, IdeError> {
    let driver = driver_for(url)?;
    crate::tunnel::test(&*driver, url)
}
