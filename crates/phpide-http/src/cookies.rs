//! A cookie jar for the HTTP Client (RFC 6265, the parts browsers use):
//! `Set-Cookie` with Domain, Path, Expires, Max-Age, Secure, HttpOnly and
//! SameSite; host-only cookies; expiry. Scripts reach it through
//! `bru.cookies` (L-29) and it is saved with the collection's session
//! (L-27, [`crate::store`]): session cookies too, as Bruno keeps them.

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

    /// Keeps `cookie` (replacing one with its name, domain and path).
    pub fn insert(&mut self, cookie: Cookie) {
        self.cookies.retain(|c| {
            !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path)
        });
        if !cookie.expired(SystemTime::now()) {
            self.cookies.push(cookie);
        }
    }

    /// The cookies `url` gets, longer paths first.
    pub fn for_url(&self, url: &Url) -> Vec<&Cookie> {
        let now = SystemTime::now();
        let mut matching: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| c.matches(url, now))
            .collect();
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        matching
    }

    /// Deletes the cookie called `name` that `url` gets: the one whose path
    /// is the URL's, or else the one with the longest path (Bruno's).
    pub fn delete_for_url(&mut self, url: &Url, name: &str) {
        let target = {
            let matching: Vec<&Cookie> = self
                .for_url(url)
                .into_iter()
                .filter(|c| c.name == name)
                .collect();
            matching
                .iter()
                .find(|c| c.path == url.path())
                .or(matching.first())
                .map(|c| (c.domain.clone(), c.path.clone()))
        };
        if let Some((domain, path)) = target {
            self.cookies
                .retain(|c| !(c.name == name && c.domain == domain && c.path == path));
        }
    }

    /// Deletes every cookie `url` gets.
    pub fn delete_all_for_url(&mut self, url: &Url) {
        let now = SystemTime::now();
        self.cookies.retain(|c| !c.matches(url, now));
    }
}

impl Cookie {
    /// A cookie from a script (`{key, value, domain, path, expires, maxAge,
    /// secure, httpOnly, sameSite}`) for `url`; `None` when it names another
    /// site or has no key.
    pub fn from_script(url: &Url, v: &serde_json::Value) -> Option<Cookie> {
        let name = v.get("key").or_else(|| v.get("name"))?.as_str()?.trim();
        if name.is_empty() {
            return None;
        }
        let text = |k: &str| {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
        };
        let value = match v.get("value") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(serde_json::Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let host = url.host_str()?.to_lowercase();
        let domain = text("domain").trim_start_matches('.').to_lowercase();
        let host_only = domain.is_empty() || name.starts_with("__Host-");
        if !host_only && host != domain && !host.ends_with(&format!(".{domain}")) {
            return None;
        }
        let path = Some(text("path"))
            .filter(|p| p.starts_with('/'))
            .map(str::to_string)
            .unwrap_or_else(|| default_path(url));
        let expires = match (
            v.get("maxAge").and_then(serde_json::Value::as_f64),
            v.get("expires"),
        ) {
            (Some(seconds), _) => Some(if seconds <= 0.0 {
                UNIX_EPOCH
            } else {
                SystemTime::now() + Duration::from_secs_f64(seconds)
            }),
            (None, Some(serde_json::Value::Number(n))) => n
                .as_f64()
                .map(|ms| UNIX_EPOCH + Duration::from_secs_f64(ms.max(0.0) / 1000.0)),
            (None, Some(serde_json::Value::String(s))) => {
                parse_http_date(s).or_else(|| parse_iso_date(s))
            }
            _ => None,
        };
        Some(Cookie {
            name: name.to_string(),
            value,
            domain: if host_only { host } else { domain },
            host_only,
            path,
            secure: v
                .get("secure")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            http_only: v
                .get("httpOnly")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            same_site: text("sameSite").to_string(),
            expires,
        })
    }

    /// The cookie as scripts see it (`bru.cookies`): Bruno's shape, the
    /// expiry as an ISO date or `"Infinity"` for a session cookie.
    pub fn to_script(&self) -> serde_json::Value {
        serde_json::json!({
            "key": self.name,
            "value": self.value,
            "domain": self.domain,
            "path": self.path,
            "secure": self.secure,
            "httpOnly": self.http_only,
            "sameSite": self.same_site,
            "hostOnly": self.host_only,
            "expires": self.expires.map(iso_date).unwrap_or_else(|| "Infinity".into()),
        })
    }

    /// As the session file keeps it.
    pub fn to_saved(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "value": self.value,
            "domain": self.domain,
            "hostOnly": self.host_only,
            "path": self.path,
            "secure": self.secure,
            "httpOnly": self.http_only,
            "sameSite": self.same_site,
            "expires": self.expires.and_then(|e| e.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
        })
    }

    pub fn from_saved(v: &serde_json::Value) -> Option<Cookie> {
        let text = |k: &str| {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        Some(Cookie {
            name: text("name")?,
            value: text("value").unwrap_or_default(),
            domain: text("domain")?,
            host_only: v
                .get("hostOnly")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            path: text("path").unwrap_or_else(|| "/".into()),
            secure: v
                .get("secure")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            http_only: v
                .get("httpOnly")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            same_site: text("sameSite").unwrap_or_default(),
            expires: v
                .get("expires")
                .and_then(serde_json::Value::as_u64)
                .map(|s| UNIX_EPOCH + Duration::from_secs(s)),
        })
    }
}

/// `2026-01-02T03:04:05.000Z`.
pub fn iso_date(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// `2026-01-02T03:04:05Z` (and with milliseconds or an offset).
fn parse_iso_date(text: &str) -> Option<SystemTime> {
    let t = text.trim();
    let (date, time) = t.split_once(['T', ' '])?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (clock, offset) = match time.find(['Z', 'z', '+', '-']) {
        Some(i) => (&time[..i], &time[i..]),
        None => (time, "Z"),
    };
    let mut c = clock.split(':');
    let h: i64 = c.next()?.parse().ok()?;
    let mi: i64 = c.next()?.parse().ok()?;
    let s: f64 = c.next().unwrap_or("0").parse().ok()?;
    let off = match offset.chars().next() {
        Some('+') | Some('-') => {
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            let digits: String = offset[1..].chars().filter(char::is_ascii_digit).collect();
            let oh: i64 = digits.get(..2)?.parse().ok()?;
            let om: i64 = digits.get(2..4).unwrap_or("0").parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
        _ => 0,
    };
    let secs = days_from_civil(y, m, day) * 86_400 + h * 3600 + mi * 60 + s as i64 - off;
    (secs >= 0).then(|| UNIX_EPOCH + Duration::from_secs(secs as u64))
}

impl CookieJar {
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

    #[test]
    fn scripts_set_and_delete_cookies_and_they_save() {
        let mut jar = CookieJar::default();
        let api = url("https://api.example.com/v1/users");
        let set = |jar: &mut CookieJar, v: serde_json::Value| {
            jar.insert(Cookie::from_script(&api, &v).unwrap());
        };
        set(
            &mut jar,
            serde_json::json!({"key": "sid", "value": "1", "path": "/"}),
        );
        set(
            &mut jar,
            serde_json::json!({"key": "sid", "value": "2", "path": "/v1"}),
        );
        set(
            &mut jar,
            serde_json::json!({"key": "lang", "value": "en", "domain": "example.com", "maxAge": 3600}),
        );
        assert!(Cookie::from_script(
            &api,
            &serde_json::json!({"key": "x", "domain": "other.com"})
        )
        .is_none());
        let names: Vec<(&str, &str)> = jar
            .for_url(&api)
            .iter()
            .map(|c| (c.name.as_str(), c.value.as_str()))
            .collect();
        assert_eq!(names, [("sid", "2"), ("lang", "en"), ("sid", "1")]);
        assert_eq!(jar.for_url(&api)[0].to_script()["expires"], "Infinity");
        // The one with the longest path goes first.
        jar.delete_for_url(&api, "sid");
        assert_eq!(jar.header_for(&api).as_deref(), Some("lang=en; sid=1"));
        // Saved and read back, expiry included.
        let saved: Vec<serde_json::Value> = jar.cookies().iter().map(|c| c.to_saved()).collect();
        let mut back = CookieJar::default();
        for v in &saved {
            back.insert(Cookie::from_saved(v).unwrap());
        }
        assert_eq!(back.header_for(&api), jar.header_for(&api));
        assert!(back.cookies().iter().any(|c| c.expires.is_some()));
        back.delete_all_for_url(&api);
        assert!(back.cookies().is_empty());
    }

    #[test]
    fn iso_dates() {
        let t = UNIX_EPOCH + Duration::from_secs(1_445_412_480);
        assert_eq!(iso_date(t), "2015-10-21T07:28:00.000Z");
        assert_eq!(parse_iso_date("2015-10-21T07:28:00.000Z"), Some(t));
        assert_eq!(parse_iso_date("2015-10-21T09:28:00+02:00"), Some(t));
    }
}
