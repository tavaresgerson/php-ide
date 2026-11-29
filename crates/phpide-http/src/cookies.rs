//! A cookie jar for the HTTP Client (RFC 6265, the parts browsers use):
//! `Set-Cookie` with Domain, Path, Expires, Max-Age, Secure, HttpOnly and
//! SameSite; host-only cookies; expiry.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use url::Url;

#[derive(Debug, Clone, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Lower case, without a leading dot.
    pub domain: String,
    /// Sent only to `domain` itself (no Domain attribute).
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: String,
    /// `None`: a session cookie.
    pub expires: Option<SystemTime>,
}

impl Cookie {
    fn expired(&self, now: SystemTime) -> bool {
        self.expires.is_some_and(|e| e <= now)
    }

    fn matches(&self, url: &Url, now: SystemTime) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = host.to_lowercase();
        let domain_ok = if self.host_only {
            host == self.domain
        } else {
            host == self.domain || host.ends_with(&format!(".{}", self.domain))
        };
        domain_ok
            && path_matches(url.path(), &self.path)
            && (!self.secure || url.scheme() == "https" || is_loopback(&host))
            && !self.expired(now)
    }
}

fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn path_matches(request: &str, cookie: &str) -> bool {
    request == cookie
        || (request.starts_with(cookie)
            && (cookie.ends_with('/') || request[cookie.len()..].starts_with('/')))
}

/// The default path of a cookie set by `url` (its directory).
fn default_path(url: &Url) -> String {
    let path = url.path();
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].to_string(),
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CookieJar {
    cookies: Vec<Cookie>,
}

impl CookieJar {
    /// Keeps the cookie a response to `url` set (or drops it, when it is
    /// already expired).
    pub fn store(&mut self, url: &Url, set_cookie: &str) {
        let Some(cookie) = parse_set_cookie(url, set_cookie) else {
            return;
        };
        self.cookies.retain(|c| {
            !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        });
        if !cookie.expired(SystemTime::now()) {
            self.cookies.push(cookie);
        }
    }

    /// The `Cookie` header for `url`: longer paths first, as browsers send.
    pub fn header_for(&self, url: &Url) -> Option<String> {
        let now = SystemTime::now();
        let mut matching: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| c.matches(url, now))
            .collect();
        if matching.is_empty() {
            return None;
        }
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        Some(
            matching
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// The cookies still valid, by domain and name.
    pub fn cookies(&self) -> Vec<&Cookie> {
        let now = SystemTime::now();
        let mut all: Vec<&Cookie> = self.cookies.iter().filter(|c| !c.expired(now)).collect();
        all.sort_by(|a, b| (&a.domain, &a.name).cmp(&(&b.domain, &b.name)));
        all
    }

    pub fn remove(&mut self, domain: &str, name: &str) {
        self.cookies
            .retain(|c| !(c.domain == domain && c.name == name));
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }
}

/// A `Set-Cookie` header received from `url`; `None` when it is malformed
/// or names another site.
pub fn parse_set_cookie(url: &Url, header: &str) -> Option<Cookie> {
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let host = url.host_str()?.to_lowercase();
    let mut cookie = Cookie {
        name: name.to_string(),
        value: value.trim().trim_matches('"').to_string(),
        domain: host.clone(),
        host_only: true,
        path: default_path(url),
        secure: false,
        http_only: false,
        same_site: String::new(),
        expires: None,
    };
    let mut max_age = None;
    for attribute in parts {
        let (key, value) = attribute.split_once('=').unwrap_or((attribute, ""));
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" => {
                let domain = value.trim_start_matches('.').to_lowercase();
                if domain.is_empty() {
                    continue;
                }
                // A site may only set cookies for itself and its parents.
                if host != domain && !host.ends_with(&format!(".{domain}")) {
                    return None;
                }
                cookie.domain = domain;
                cookie.host_only = false;
            }
            "path" if value.starts_with('/') => cookie.path = value.to_string(),
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            "samesite" => cookie.same_site = value.to_string(),
            "max-age" => max_age = value.parse::<i64>().ok(),
            "expires" if cookie.expires.is_none() => cookie.expires = parse_http_date(value),
            _ => {}
        }
    }
    // Max-Age wins over Expires.
    if let Some(seconds) = max_age {
        cookie.expires = Some(if seconds <= 0 {
            UNIX_EPOCH
        } else {
            SystemTime::now() + Duration::from_secs(seconds as u64)
        });
    }
    Some(cookie)
}

/// `Sun, 06 Nov 1994 08:49:37 GMT` (and the `-` separated and two-digit
/// year forms servers still send).
pub fn parse_http_date(text: &str) -> Option<SystemTime> {
    let cleaned: String = text
        .chars()
        .map(|c| if c == '-' || c == ',' { ' ' } else { c })
        .collect();
    let mut day = None;
    let mut month = None;
    let mut year = None;
    let mut time = None;
    for token in cleaned.split_whitespace() {
        if token.contains(':') {
            let mut hms = token.split(':').map(|p| p.parse::<u64>().ok());
            if let (Some(Some(h)), Some(Some(m)), Some(Some(s))) =
                (hms.next(), hms.next(), hms.next())
            {
                time = Some((h, m, s));
            }
        } else if let Ok(n) = token.parse::<i64>() {
            if day.is_none() && token.len() <= 2 {
                day = Some(n);
            } else {
                year = Some(if n < 70 {
                    n + 2000
                } else if n < 100 {
                    n + 1900
                } else {
                    n
                });
            }
        } else if month.is_none() {
            const MONTHS: [&str; 12] = [
                "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
            ];
            let lower = token.to_ascii_lowercase();
            month = MONTHS
                .iter()
                .position(|m| lower.starts_with(m))
                .map(|i| i as i64 + 1);
        }
    }
    let (day, month, year, (h, m, s)) = (day?, month?, year?, time?);
    if !(1..=31).contains(&day) || h > 23 || m > 59 || s > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + (h * 3600 + m * 60 + s) as i64;
    if seconds < 0 {
        return Some(UNIX_EPOCH);
    }
    Some(UNIX_EPOCH + Duration::from_secs(seconds as u64))
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(u: &str) -> Url {
        Url::parse(u).unwrap()
    }

    #[test]
    fn dates() {
        let t =
            |s: &str| parse_http_date(s).map(|t| t.duration_since(UNIX_EPOCH).unwrap().as_secs());
        assert_eq!(t("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(t("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(t("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(t("nonsense"), None);
    }

    #[test]
    fn domain_path_secure_and_expiry() {
        let mut jar = CookieJar::default();
        let api = url("https://api.example.com/v1/users");
        jar.store(&api, "sid=1; Path=/; Secure; HttpOnly");
        jar.store(&api, "pref=dark; Domain=.example.com; Path=/v1");
        jar.store(&api, "here=1");
        jar.store(&api, "evil=1; Domain=other.com");
        jar.store(&api, "gone=1; Max-Age=0");
        assert_eq!(
            jar.header_for(&url("https://api.example.com/v1/users/2"))
                .as_deref(),
            Some("pref=dark; here=1; sid=1")
        );
        // Parent domain only gets the Domain cookie; http drops the Secure one.
        assert_eq!(
            jar.header_for(&url("http://www.example.com/v1/x"))
                .as_deref(),
            Some("pref=dark")
        );
        assert_eq!(
            jar.header_for(&url("https://api.example.com/other"))
                .as_deref(),
            Some("sid=1")
        );
        assert_eq!(jar.cookies().len(), 3);
        // A newer value replaces; an expired one removes.
        jar.store(&api, "sid=2; Path=/");
        jar.store(
            &api,
            "pref=x; Domain=example.com; Path=/v1; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
        );
        assert_eq!(
            jar.header_for(&url("https://api.example.com/v1"))
                .as_deref(),
            Some("here=1; sid=2")
        );
        jar.remove("api.example.com", "here");
        jar.clear();
        assert!(jar.cookies().is_empty());
    }
}
