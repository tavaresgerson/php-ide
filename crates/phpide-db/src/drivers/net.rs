//! The parts of a network data source URL the Phase 21 drivers read
//! themselves (SQL Server, Oracle, ClickHouse): `scheme://user:password@
//! host:port/database?name=value…`, percent-encoded as the data source
//! writes it (see [`crate::datasource`]). TLS (`ssl*`) and SSH (`ssh*`)
//! parameters are taken out before by [`crate::tls`] and [`crate::tunnel`].

use phpide_core::{Component, ErrorKind, IdeError};

use crate::datasource::percent_decode;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NetUrl {
    pub user: String,
    pub password: String,
    /// Without the brackets of an IPv6 address.
    pub host: String,
    pub port: Option<u16>,
    /// The path without its `/` (database, service name).
    pub database: String,
    pub params: Vec<(String, String)>,
}

impl NetUrl {
    pub fn parse(url: &str) -> Result<NetUrl, IdeError> {
        let (_, rest) = url
            .split_once("://")
            .ok_or_else(|| invalid(format!("not a network URL: {url}")))?;
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((userinfo, hostport)) => (userinfo, hostport),
            None => ("", authority),
        };
        let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
        let (host, port) = if let Some(inner) = hostport.strip_prefix('[') {
            let (host, after) = inner.split_once(']').unwrap_or((inner, ""));
            (host, after.strip_prefix(':').unwrap_or(""))
        } else {
            hostport.rsplit_once(':').unwrap_or((hostport, ""))
        };
        let port = if port.is_empty() {
            None
        } else {
            Some(
                port.parse()
                    .map_err(|_| invalid(format!("invalid port: {port}")))?,
            )
        };
        if host.is_empty() {
            return Err(invalid("the URL has no host".into()));
        }
        let params = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                (name.to_ascii_lowercase(), percent_decode(value))
            })
            .collect();
        Ok(NetUrl {
            user: percent_decode(user),
            password: percent_decode(password),
            host: percent_decode(host),
            port,
            database: percent_decode(path),
            params,
        })
    }

    /// The value of the parameter `name` (lower case), if set.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Where to open the TCP connection: `hostaddr` when the SSH tunnel set
    /// it (the name in `host` stays for TLS), else the host.
    pub fn connect_host(&self) -> &str {
        self.param("hostaddr").unwrap_or(&self.host)
    }
}

fn invalid(message: String) -> IdeError {
    IdeError::new(
        Component::Db,
        "db.url",
        ErrorKind::InvalidConfig,
        message,
        "check the data source URL",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_decoded() {
        let url = NetUrl::parse(
            "sqlserver://sa:p%40ss%3Aw@db.internal:1433/app?instance=SQLEXPRESS&hostaddr=127.0.0.1",
        )
        .unwrap();
        assert_eq!(
            (url.user.as_str(), url.password.as_str(), url.host.as_str()),
            ("sa", "p@ss:w", "db.internal")
        );
        assert_eq!((url.port, url.database.as_str()), (Some(1433), "app"));
        assert_eq!(url.param("instance"), Some("SQLEXPRESS"));
        assert_eq!(url.connect_host(), "127.0.0.1");
        let v6 = NetUrl::parse("oracle://u@[fd00::7]:1521/FREEPDB1").unwrap();
        assert_eq!((v6.host.as_str(), v6.port), ("fd00::7", Some(1521)));
        assert_eq!(v6.connect_host(), "fd00::7");
        assert!(NetUrl::parse("clickhouse:///db").is_err());
        assert!(NetUrl::parse("clickhouse://h:port/db").is_err());
    }
}
