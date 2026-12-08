//! Proxy auto-config (L-24): a PAC file — by its URL (`http`, `https`,
//! `file`), or found by WPAD — decides the proxy of each address.
//! `FindProxyForURL(url, host)` runs in QuickJS (the engine of the
//! scripts, D15 a) with the standard helpers (`isPlainHostName`,
//! `dnsDomainIs`, `localHostOrDomainIs`, `isResolvable`, `isInNet`,
//! `dnsResolve`, `myIpAddress`, `dnsDomainLevels`, `shExpMatch`,
//! `weekdayRange`, `dateRange`, `timeRange`); its answer (`DIRECT`,
//! `PROXY`, `HTTPS`, `SOCKS`, `SOCKS4`, `SOCKS5`, separated by `;`) is a
//! list tried in order. The file is fetched once and kept a while.
//!
//! The desktop's settings say where the system proxy is when the
//! environment does not (GNOME's `org.gnome.system.proxy`: manual, or
//! automatic by a PAC URL or WPAD).

use std::collections::HashMap;
use std::net::{IpAddr, ToSocketAddrs, UdpSocket};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rquickjs::{CatchResultExt, Context, Function, Runtime};
use url::Url;

use crate::client::{CancelToken, Options, WireRequest};
use crate::proxy::Proxy;

/// The PAC "URL" that means: find it by WPAD.
pub const AUTO: &str = "auto";

/// How long a fetched PAC file (or its failure) is kept.
const KEEP: Duration = Duration::from_secs(300);
const KEEP_FAILURE: Duration = Duration::from_secs(30);
/// The largest PAC file read (decoded).
const PAC_MAX: u64 = 1 << 20;
/// How long `FindProxyForURL` may run.
const RUN_LIMIT: Duration = Duration::from_secs(2);

/// The standard helpers of PAC files (Netscape's, as browsers keep them),
/// over `__dns` and `__myip` from Rust and `__now` (fixed in tests).
const HELPERS: &str = r#"
var __wdays = ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT'];
var __months = ['JAN', 'FEB', 'MAR', 'APR', 'MAY', 'JUN', 'JUL', 'AUG', 'SEP', 'OCT', 'NOV', 'DEC'];
function __now() { return __fixed_now === null ? new Date() : new Date(__fixed_now); }
function dnsResolve(host) { var ip = __dns(String(host)); return ip === '' ? null : ip; }
function myIpAddress() { return __myip(); }
function isResolvable(host) { return dnsResolve(host) !== null; }
function isPlainHostName(host) { return String(host).indexOf('.') === -1; }
function dnsDomainIs(host, domain) {
  host = String(host); domain = String(domain);
  return host.length >= domain.length && host.substring(host.length - domain.length) === domain;
}
function localHostOrDomainIs(host, hostdom) {
  return host === hostdom || String(hostdom).lastIndexOf(host + '.', 0) === 0;
}
function dnsDomainLevels(host) { return String(host).split('.').length - 1; }
function convert_addr(ipchars) {
  var bytes = String(ipchars).split('.');
  return ((bytes[0] & 0xff) << 24) | ((bytes[1] & 0xff) << 16) | ((bytes[2] & 0xff) << 8) | (bytes[3] & 0xff);
}
function isInNet(ipaddr, pattern, maskstr) {
  var test = /^(\d{1,4})\.(\d{1,4})\.(\d{1,4})\.(\d{1,4})$/.exec(ipaddr);
  if (test === null) {
    ipaddr = dnsResolve(ipaddr);
    if (ipaddr === null) return false;
  } else if (test[1] > 255 || test[2] > 255 || test[3] > 255 || test[4] > 255) {
    return false;
  }
  return (convert_addr(ipaddr) & convert_addr(maskstr)) === (convert_addr(pattern) & convert_addr(maskstr));
}
function shExpMatch(url, pattern) {
  pattern = String(pattern).replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*').replace(/\?/g, '.');
  return new RegExp('^' + pattern + '$').test(url);
}
function weekdayRange() {
  var argc = arguments.length, wday;
  if (argc < 1) return false;
  if (arguments[argc - 1] === 'GMT') { argc--; wday = __now().getUTCDay(); } else { wday = __now().getDay(); }
  var wd1 = __wdays.indexOf(arguments[0]);
  var wd2 = argc === 2 ? __wdays.indexOf(arguments[1]) : wd1;
  if (wd1 === -1 || wd2 === -1) return false;
  return wd1 <= wd2 ? (wd1 <= wday && wday <= wd2) : (wd2 >= wday || wday >= wd1);
}
function __local(date, isGMT) {
  if (!isGMT) return date;
  return new Date(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate(),
    date.getUTCHours(), date.getUTCMinutes(), date.getUTCSeconds());
}
function dateRange() {
  var argc = arguments.length;
  if (argc < 1) return false;
  var isGMT = arguments[argc - 1] === 'GMT';
  if (isGMT) argc--;
  var date = __local(__now(), isGMT);
  if (argc === 1) {
    var one = parseInt(arguments[0], 10);
    if (isNaN(one)) return date.getMonth() === __months.indexOf(arguments[0]);
    if (one < 32) return date.getDate() === one;
    return date.getFullYear() === one;
  }
  var year = date.getFullYear();
  var date1 = new Date(year, 0, 1, 0, 0, 0);
  var date2 = new Date(year, 11, 31, 23, 59, 59);
  var adjustMonth = false;
  var i, v;
  for (i = 0; i < (argc >> 1); i++) {
    v = parseInt(arguments[i], 10);
    if (isNaN(v)) date1.setMonth(__months.indexOf(arguments[i]));
    else if (v < 32) { adjustMonth = argc <= 2; date1.setDate(v); }
    else date1.setFullYear(v);
  }
  for (i = argc >> 1; i < argc; i++) {
    v = parseInt(arguments[i], 10);
    if (isNaN(v)) date2.setMonth(__months.indexOf(arguments[i]));
    else if (v < 32) date2.setDate(v);
    else date2.setFullYear(v);
  }
  if (adjustMonth) { date1.setMonth(date.getMonth()); date2.setMonth(date.getMonth()); }
  return date1 <= date2 ? (date1 <= date && date <= date2) : (date2 >= date || date >= date1);
}
function timeRange() {
  var argc = arguments.length;
  if (argc < 1) return false;
  var isGMT = arguments[argc - 1] === 'GMT';
  if (isGMT) argc--;
  var date = __local(__now(), isGMT);
  var a = [];
  for (var i = 0; i < argc; i++) a.push(Number(arguments[i]));
  var hour = date.getHours();
  if (argc === 1) return hour === a[0];
  if (argc === 2) return a[0] <= hour && hour < a[1];
  var date1 = new Date(date.getTime()), date2 = new Date(date.getTime());
  if (argc === 4) {
    date1.setHours(a[0], a[1], 0); date2.setHours(a[2], a[3], 59);
  } else if (argc === 6) {
    date1.setHours(a[0], a[1], a[2]); date2.setHours(a[3], a[4], a[5]);
  } else {
    return false;
  }
  return date1 <= date2 ? (date1 <= date && date <= date2) : (date2 >= date || date >= date1);
}
"#;

/// An address of `host` (IPv4 first, as PAC files expect), or "".
fn dns(host: &str) -> String {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return ip.to_string();
    }
    let (tx, rx) = mpsc::channel();
    let target = format!("{host}:0");
    let _ = std::thread::Builder::new()
        .name("pac-dns".into())
        .spawn(move || {
            let _ = tx.send(target.to_socket_addrs().map(|a| a.collect::<Vec<_>>()));
        });
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(addrs)) => addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or(addrs.first())
            .map(|a| a.ip().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The address this machine reaches others from (no packet is sent).
fn my_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .map(|a| a.ip())
        .ok()
        .filter(|ip| !ip.is_unspecified())
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "127.0.0.1".into())
}

/// Runs `FindProxyForURL(url, host)` of `script`; `now` (ms since the
/// epoch) fixes the clock of the date and time helpers.
pub fn evaluate(script: &str, url: &str, host: &str, now: Option<f64>) -> Result<String, String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(32 << 20);
    let deadline = Instant::now() + RUN_LIMIT;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    context.with(|ctx| {
        let fail = |e: rquickjs::Error| e.to_string();
        let globals = ctx.globals();
        globals
            .set(
                "__dns",
                Function::new(ctx.clone(), |h: String| dns(&h)).map_err(fail)?,
            )
            .map_err(fail)?;
        globals
            .set("__myip", Function::new(ctx.clone(), my_ip).map_err(fail)?)
            .map_err(fail)?;
        match now {
            Some(ms) => globals.set("__fixed_now", ms).map_err(fail)?,
            None => globals.set("__fixed_now", rquickjs::Null).map_err(fail)?,
        }
        ctx.eval::<(), _>(HELPERS)
            .catch(&ctx)
            .map_err(|e| format!("PAC helpers: {e}"))?;
        ctx.eval::<(), _>(script)
            .catch(&ctx)
            .map_err(|e| format!("the PAC file does not run: {e}"))?;
        let find: Function = globals
            .get("FindProxyForURL")
            .map_err(|_| "the PAC file has no FindProxyForURL".to_string())?;
        let answer: rquickjs::Value = find
            .call((url, host))
            .catch(&ctx)
            .map_err(|e| format!("FindProxyForURL failed: {e}"))?;
        Ok(answer
            .as_string()
            .and_then(|s| s.to_string().ok())
            .unwrap_or_default())
    })
}

/// A PAC answer as the proxies to try in order (`None`: direct).
pub fn parse_answer(answer: &str) -> Vec<Option<Url>> {
    let mut out = Vec::new();
    for item in answer.split(';') {
        let mut words = item.split_whitespace();
        let Some(kind) = words.next() else { continue };
        let scheme = match kind.to_ascii_uppercase().as_str() {
            "DIRECT" => {
                out.push(None);
                continue;
            }
            "PROXY" | "HTTP" => "http",
            "HTTPS" => "https",
            "SOCKS" | "SOCKS4" => "socks4",
            // SOCKS5 names go to the proxy (as browsers do).
            "SOCKS5" => "socks5h",
            _ => continue,
        };
        if let Some(Ok(url)) = words.next().map(|a| Url::parse(&format!("{scheme}://{a}"))) {
            out.push(Some(url));
        }
    }
    if out.is_empty() {
        out.push(None);
    }
    out
}

type Scripts = Mutex<HashMap<String, (Instant, Result<Arc<String>, String>)>>;

fn scripts() -> &'static Scripts {
    static SCRIPTS: OnceLock<Scripts> = OnceLock::new();
    SCRIPTS.get_or_init(Default::default)
}

/// Forgets the PAC files fetched (and WPAD's answer).
pub fn clear_cache() {
    if let Ok(mut s) = scripts().lock() {
        s.clear();
    }
}

/// A PAC file's text: `file://`, a path, or `http(s)://` fetched direct.
fn fetch(location: &str) -> Result<String, String> {
    let file = if let Ok(url) = Url::parse(location) {
        match url.scheme() {
            "file" => Some(
                url.to_file_path()
                    .map_err(|_| format!("{location}: not a file path"))?,
            ),
            "http" | "https" => None,
            other => return Err(format!("{location}: unsupported scheme {other}")),
        }
    } else {
        Some(std::path::PathBuf::from(location))
    };
    if let Some(path) = file {
        return std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()));
    }
    let options = Options {
        proxy: Proxy::none(),
        timeout: Some(Duration::from_secs(10)),
        // A PAC file is a small script: 1 MiB, decoded or not.
        max_body: Some(PAC_MAX),
        ..Options::default()
    };
    let r = crate::client::send(
        &WireRequest::new("GET", location),
        &options,
        None,
        &CancelToken::new(),
    )
    .map_err(|e| format!("{location}: {e}"))?;
    if r.status != 200 {
        return Err(format!("{location}: the server answered {}", r.status));
    }
    Ok(String::from_utf8_lossy(&r.body).into_owned())
}

/// The PAC file at `location` (kept a while), or why not.
pub fn script(location: &str) -> Result<Arc<String>, String> {
    let location = if location == AUTO {
        discover()?
    } else {
        location.to_string()
    };
    if let Some((at, kept)) = scripts()
        .lock()
        .ok()
        .and_then(|s| s.get(&location).cloned())
    {
        let keep = if kept.is_ok() { KEEP } else { KEEP_FAILURE };
        if at.elapsed() < keep {
            return kept;
        }
    }
    let fetched = fetch(&location).map(Arc::new);
    if let Ok(mut s) = scripts().lock() {
        s.insert(location, (Instant::now(), fetched.clone()));
    }
    fetched
}

/// What `FindProxyForURL` gets: for HTTPS only the scheme, host and port
/// (as browsers do, the path stays private).
fn pac_url(url: &Url) -> String {
    if url.scheme() == "https" {
        let mut bare = url.clone();
        bare.set_path("/");
        bare.set_query(None);
        bare.set_fragment(None);
        bare.to_string()
    } else {
        let mut plain = url.clone();
        plain.set_fragment(None);
        plain.to_string()
    }
}

/// The proxies the PAC file at `location` gives `url`, in order. A PAC
/// file that cannot be had or run sends the request direct, as browsers
/// do.
pub fn route(location: &str, url: &Url) -> Vec<Option<Url>> {
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .to_string();
    match script(location).and_then(|s| evaluate(&s, &pac_url(url), &host, None)) {
        Ok(answer) => parse_answer(&answer),
        Err(_) => vec![None],
    }
}

/// WPAD by DNS: `http://wpad.<domain>/wpad.dat` for the machine's domain
/// and each parent down to the registrable domain (Public Suffix List):
/// never under a public suffix (`wpad.co.uk`, `wpad.com.br`), where anyone
/// could answer.
pub fn wpad_urls(domains: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for domain in domains {
        let domain = domain.trim_matches('.').to_ascii_lowercase();
        let Some(registrable) = psl::domain_str(&domain) else {
            continue;
        };
        let labels: Vec<&str> = domain.split('.').filter(|l| !l.is_empty()).collect();
        let keep = registrable.split('.').count();
        for i in 0..=labels.len().saturating_sub(keep) {
            if labels.len() - i < keep.max(2) {
                break;
            }
            let url = format!("http://wpad.{}/wpad.dat", labels[i..].join("."));
            if !out.contains(&url) {
                out.push(url);
            }
        }
    }
    out
}

/// The machine's DNS domains (`/etc/resolv.conf`'s `domain` and `search`,
/// the host name's).
fn local_domains() -> Vec<String> {
    let mut domains = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") {
        for line in text.lines() {
            let mut words = line.split_whitespace();
            if matches!(words.next(), Some("domain" | "search")) {
                domains.extend(words.map(str::to_string));
            }
        }
    }
    if let Ok(name) = std::fs::read_to_string("/etc/hostname") {
        if let Some((_, domain)) = name.trim().split_once('.') {
            domains.push(domain.to_string());
        }
    }
    domains
}

/// The first of `candidates` that serves a PAC file.
pub fn first_pac(candidates: &[String]) -> Option<String> {
    candidates
        .iter()
        .find(|url| fetch(url).is_ok_and(|t| t.contains("FindProxyForURL")))
        .cloned()
}

/// The PAC file WPAD finds (kept a while).
fn discover() -> Result<String, String> {
    type Found = Mutex<Option<(Instant, Option<String>)>>;
    static FOUND: OnceLock<Found> = OnceLock::new();
    let found = FOUND.get_or_init(Default::default);
    if let Some((at, url)) = found.lock().ok().and_then(|f| f.clone()) {
        if at.elapsed() < KEEP {
            return url.ok_or_else(|| "WPAD found no PAC file".into());
        }
    }
    let url = first_pac(&wpad_urls(&local_domains()));
    if let Ok(mut f) = found.lock() {
        *f = Some((Instant::now(), url.clone()));
    }
    url.ok_or_else(|| "WPAD found no PAC file".into())
}

/// The proxy GNOME's settings describe (`gsettings list-recursively
/// org.gnome.system.proxy`): `None` when the mode is `none` or unknown.
pub fn parse_gnome(listing: &str) -> Option<Proxy> {
    let mut values: HashMap<String, String> = HashMap::new();
    for line in listing.lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(schema), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let schema = schema.trim_start_matches("org.gnome.system.proxy");
        values.insert(
            format!("{}{key}", schema.trim_start_matches('.').to_owned() + "."),
            value.trim().trim_matches('\'').to_string(),
        );
    }
    let get = |k: &str| values.get(k).cloned().unwrap_or_default();
    let ignore: Vec<String> = get(".ignore-hosts")
        .trim_matches(['[', ']'])
        .split(',')
        .map(|h| h.trim().trim_matches('\'').to_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    match get(".mode").as_str() {
        "auto" => {
            let url = get(".autoconfig-url");
            Some(Proxy {
                pac: Some(if url.is_empty() {
                    AUTO.to_string()
                } else {
                    url
                }),
                no_proxy: ignore,
                ..Proxy::default()
            })
        }
        "manual" => {
            let server = |schema: &str, scheme: &str| {
                let host = get(&format!("{schema}.host"));
                let port = get(&format!("{schema}.port"));
                (!host.is_empty() && port != "0").then(|| {
                    let user = get(&format!("{schema}.authentication-user"));
                    let credentials = if get(&format!("{schema}.use-authentication")) == "true"
                        && !user.is_empty()
                    {
                        let enc = |s: &str| {
                            percent_encoding::utf8_percent_encode(
                                s,
                                percent_encoding::NON_ALPHANUMERIC,
                            )
                            .to_string()
                        };
                        format!(
                            "{}:{}@",
                            enc(&user),
                            enc(&get(&format!("{schema}.authentication-password")))
                        )
                    } else {
                        String::new()
                    };
                    format!("{scheme}://{credentials}{host}:{port}")
                })
            };
            let http = server("http", "http");
            let same = get(".use-same-proxy") == "true";
            let https = server("https", "http").or_else(|| same.then(|| http.clone()).flatten());
            let socks = server("socks", "socks5");
            Some(Proxy {
                http: http.or_else(|| socks.clone()),
                https: https.or(socks),
                no_proxy: ignore,
                ..Proxy::default()
            })
        }
        _ => None,
    }
}

/// The desktop's proxy (GNOME), read again every half minute.
pub fn desktop_proxy() -> Option<Proxy> {
    type Kept = Mutex<Option<(Instant, Option<Proxy>)>>;
    static KEPT: OnceLock<Kept> = OnceLock::new();
    let kept = KEPT.get_or_init(Default::default);
    if let Some((at, proxy)) = kept.lock().ok().and_then(|k| k.clone()) {
        if at.elapsed() < Duration::from_secs(30) {
            return proxy;
        }
    }
    let proxy = if cfg!(target_os = "linux") {
        std::process::Command::new("gsettings")
            .args(["list-recursively", "org.gnome.system.proxy"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| parse_gnome(&String::from_utf8_lossy(&o.stdout)))
    } else {
        None
    };
    if let Ok(mut k) = kept.lock() {
        *k = Some((Instant::now(), proxy.clone()));
    }
    proxy
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAC: &str = r#"
function FindProxyForURL(url, host) {
  if (isPlainHostName(host) || dnsDomainIs(host, ".intranet.test")) return "DIRECT";
  if (localHostOrDomainIs(host, "www.local.test")) return "DIRECT";
  if (shExpMatch(url, "*/api/*")) return "PROXY api-proxy:8080; DIRECT";
  if (isInNet(host, "10.0.0.0", "255.0.0.0")) return "SOCKS5 socks.test:1080";
  if (dnsDomainLevels(host) > 3) return "HTTPS secure-proxy:443";
  if (host === "old.test") return "SOCKS old:1080";
  if (host === "resolve.test") return isResolvable("localhost") ? "PROXY yes:1" : "PROXY no:1";
  if (host === "me.test") return myIpAddress() ? "PROXY me:1" : "DIRECT";
  if (host === "dns.test") return "PROXY " + dnsResolve("127.0.0.1") + ":3128";
  return "PROXY main:3128; PROXY backup:3128; DIRECT";
}"#;

    fn route_of(url: &str, now: Option<f64>) -> String {
        let u = Url::parse(url).unwrap();
        let host = u.host_str().unwrap().to_string();
        evaluate(PAC, &pac_url(&u), &host, now).unwrap()
    }

    #[test]
    fn find_proxy_for_url_and_its_helpers() {
        assert_eq!(route_of("http://intra/", None), "DIRECT");
        assert_eq!(route_of("http://wiki.intranet.test/", None), "DIRECT");
        assert_eq!(route_of("http://www/", None), "DIRECT");
        assert_eq!(
            route_of("http://example.com/api/x", None),
            "PROXY api-proxy:8080; DIRECT"
        );
        // HTTPS: the path stays out of the PAC file's sight.
        assert_eq!(
            route_of("https://example.com/api/x", None),
            "PROXY main:3128; PROXY backup:3128; DIRECT"
        );
        assert_eq!(route_of("http://10.1.2.3/", None), "SOCKS5 socks.test:1080");
        assert_eq!(
            route_of("http://a.b.c.d.test/", None),
            "HTTPS secure-proxy:443"
        );
        assert_eq!(route_of("http://old.test/", None), "SOCKS old:1080");
        assert_eq!(route_of("http://resolve.test/", None), "PROXY yes:1");
        assert_eq!(route_of("http://me.test/", None), "PROXY me:1");
        assert_eq!(route_of("http://dns.test/", None), "PROXY 127.0.0.1:3128");
        let list =
            parse_answer("PROXY main:3128; HTTPS s:443; SOCKS old:1080; SOCKS5 s5:1; DIRECT");
        let shown: Vec<String> = list
            .iter()
            .map(|p| p.as_ref().map(|u| u.to_string()).unwrap_or("DIRECT".into()))
            .collect();
        assert_eq!(
            shown,
            [
                "http://main:3128/",
                "https://s/",
                "socks4://old:1080",
                "socks5h://s5:1",
                "DIRECT"
            ]
        );
        assert_eq!(parse_answer(""), vec![None]);
        assert_eq!(parse_answer("NONSENSE x"), vec![None]);
    }

    #[test]
    fn date_and_time_helpers_follow_the_clock() {
        let pac = r#"function FindProxyForURL(u, h) {
          return [weekdayRange("MON", "FRI", "GMT"), weekdayRange("SAT", "GMT"),
                  dateRange("DEC", "GMT"), dateRange(8, "GMT"), dateRange(2026, "GMT"),
                  dateRange("NOV", "JAN", "GMT"), dateRange(1, "FEB", 3, "MAR", "GMT"),
                  timeRange(14, 16, "GMT"), timeRange(15, "GMT"), timeRange(14, 30, 15, 30, "GMT"),
                  timeRange(22, 2, "GMT"), timeRange(15, 10, 0, 15, 20, 0, "GMT")].join(",");
        }"#;
        // Tuesday, 8 December 2026, 15:12:00 UTC.
        let now = 1_796_742_720_000.0;
        let answer = evaluate(pac, "http://x/", "x", Some(now)).unwrap();
        assert_eq!(
            answer,
            "true,false,true,true,true,true,false,true,true,true,false,true"
        );
    }

    #[test]
    fn a_pac_file_that_loops_or_breaks_is_stopped() {
        assert!(evaluate(
            "function FindProxyForURL(u,h){ while(true){} }",
            "http://x/",
            "x",
            None
        )
        .is_err());
        assert!(evaluate("syntax error (", "http://x/", "x", None).is_err());
        assert!(evaluate("var x = 1;", "http://x/", "x", None).is_err());
    }

    #[test]
    fn wpad_takes_the_first_pac_file_served() {
        let server = crate::testing::TestServer::start(|req| match req.path() {
            "/wpad.dat" => crate::testing::Reply::text(
                200,
                "function FindProxyForURL(u, h) { return 'DIRECT'; }",
            ),
            _ => crate::testing::Reply::text(404, "no"),
        });
        let found = first_pac(&[server.url("/missing/wpad.dat"), server.url("/wpad.dat")]);
        assert_eq!(found, Some(server.url("/wpad.dat")));
        assert_eq!(first_pac(&[server.url("/missing")]), None);
    }

    #[test]
    fn wpad_names_and_gnome_settings() {
        assert_eq!(
            wpad_urls(&["eng.corp.example.com".into()]),
            [
                "http://wpad.eng.corp.example.com/wpad.dat",
                "http://wpad.corp.example.com/wpad.dat",
                "http://wpad.example.com/wpad.dat",
            ]
        );
        assert!(wpad_urls(&["localdomain".into()]).is_empty());
        // Never under a public suffix.
        assert_eq!(
            wpad_urls(&["example.co.uk".into()]),
            ["http://wpad.example.co.uk/wpad.dat"]
        );
        assert_eq!(
            wpad_urls(&["ti.empresa.com.br".into()]),
            [
                "http://wpad.ti.empresa.com.br/wpad.dat",
                "http://wpad.empresa.com.br/wpad.dat"
            ]
        );
        assert_eq!(
            wpad_urls(&["a.b.example.com".into()]),
            [
                "http://wpad.a.b.example.com/wpad.dat",
                "http://wpad.b.example.com/wpad.dat",
                "http://wpad.example.com/wpad.dat"
            ]
        );
        assert!(wpad_urls(&["co.uk".into(), "com.br".into()]).is_empty());
        let manual = "org.gnome.system.proxy autoconfig-url ''\n\
org.gnome.system.proxy ignore-hosts ['localhost', '127.0.0.0/8', '*.corp']\n\
org.gnome.system.proxy mode 'manual'\n\
org.gnome.system.proxy use-same-proxy true\n\
org.gnome.system.proxy.http authentication-password 'p w'\n\
org.gnome.system.proxy.http authentication-user 'ana'\n\
org.gnome.system.proxy.http host 'proxy.corp'\n\
org.gnome.system.proxy.http port 3128\n\
org.gnome.system.proxy.http use-authentication true\n\
org.gnome.system.proxy.https host ''\n\
org.gnome.system.proxy.https port 0\n\
org.gnome.system.proxy.socks host ''\n\
org.gnome.system.proxy.socks port 0\n";
        let p = parse_gnome(manual).unwrap();
        assert_eq!(p.http.as_deref(), Some("http://ana:p%20w@proxy.corp:3128"));
        assert_eq!(p.https, p.http);
        assert_eq!(p.no_proxy, ["localhost", "127.0.0.0/8", "*.corp"]);
        let auto = "org.gnome.system.proxy autoconfig-url 'http://pac.corp/proxy.pac'\norg.gnome.system.proxy mode 'auto'\n";
        assert_eq!(
            parse_gnome(auto).unwrap().pac.as_deref(),
            Some("http://pac.corp/proxy.pac")
        );
        let wpad = "org.gnome.system.proxy autoconfig-url ''\norg.gnome.system.proxy mode 'auto'\n";
        assert_eq!(parse_gnome(wpad).unwrap().pac.as_deref(), Some(AUTO));
        assert!(parse_gnome("org.gnome.system.proxy mode 'none'\n").is_none());
        let socks = "org.gnome.system.proxy mode 'manual'\norg.gnome.system.proxy.socks host 's'\norg.gnome.system.proxy.socks port 1080\n";
        assert_eq!(
            parse_gnome(socks).unwrap().https.as_deref(),
            Some("socks5://s:1080")
        );
    }
}
