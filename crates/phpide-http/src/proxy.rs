//! Proxies (L-24): which one a request goes through — the environment's
//! (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`), the IDE's or the
//! collection's (Bruno's `proxy` in `bruno.json`) — and the ways through
//! them: an HTTP or HTTPS proxy (the absolute URL for plain HTTP, a
//! `CONNECT` tunnel for the rest) or SOCKS4/4a/5 (with user and password).

use std::net::{IpAddr, SocketAddr};
use std::time::Instant;

use url::Url;

use crate::client::{CancelToken, Error};
use crate::wire::{io_error, send_all, Input, Io};

/// The proxy to use, as the environment or a setting says.
#[derive(Debug, Clone, PartialEq)]
pub struct Proxy {
    /// For `http://` addresses: `http://`, `https://`, `socks4://`,
    /// `socks4a://`, `socks5://` or `socks5h://` (user and password in it).
    pub http: Option<String>,
    /// For `https://` addresses.
    pub https: Option<String>,
    /// Addresses that go direct: hosts, `.domain` or `*.domain`, with an
    /// optional `:port`, IP ranges (`10.0.0.0/8`), or `*` for all.
    pub no_proxy: Vec<String>,
    /// Loopback hosts (`localhost`, `127.0.0.1`, `::1`) go direct.
    pub bypass_local: bool,
    /// A PAC file (`http(s)://`, `file://`, or [`crate::pac::AUTO`] for
    /// WPAD) decides instead of `http`/`https`.
    pub pac: Option<String>,
}

impl Default for Proxy {
    fn default() -> Self {
        Proxy {
            http: None,
            https: None,
            no_proxy: Vec::new(),
            bypass_local: true,
            pac: None,
        }
    }
}

/// `NO_PROXY` and Bruno's `bypassProxy`: separated by commas, semicolons
/// or spaces.
pub fn bypass_list(text: &str) -> Vec<String> {
    text.split([',', ';', ' ', '\t', '\n'])
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

impl Proxy {
    /// No proxy at all.
    pub fn none() -> Proxy {
        Proxy::default()
    }

    /// `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` (either case);
    /// local addresses go direct.
    pub fn from_env() -> Proxy {
        let var = |names: &[&str]| {
            names
                .iter()
                .find_map(|n| std::env::var(n).ok())
                .filter(|v| !v.trim().is_empty())
        };
        let all = var(&["ALL_PROXY", "all_proxy"]);
        Proxy {
            http: var(&["http_proxy", "HTTP_PROXY"]).or_else(|| all.clone()),
            https: var(&["https_proxy", "HTTPS_PROXY"]).or(all),
            no_proxy: var(&["NO_PROXY", "no_proxy"])
                .map(|v| bypass_list(&v))
                .unwrap_or_default(),
            bypass_local: true,
            pac: None,
        }
    }

    /// A PAC file decides (`location`: its URL, a path, or
    /// [`crate::pac::AUTO`]).
    pub fn pac(location: &str, bypass: &str, bypass_local: bool) -> Proxy {
        Proxy {
            no_proxy: bypass_list(bypass),
            bypass_local,
            pac: Some(location.to_string()),
            ..Proxy::default()
        }
    }

    /// The proxies to try for `url`, in order (`None`: direct): a PAC
    /// file's list, or the one proxy set.
    pub fn route(&self, url: &Url) -> Result<Vec<Option<Url>>, Error> {
        match &self.pac {
            Some(pac) if self.applies(url).is_some() => Ok(crate::pac::route(pac, url)),
            Some(_) => Ok(vec![None]),
            None => Ok(vec![self.try_for_url(url)?]),
        }
    }

    /// One proxy for every address but those of `bypass`; local addresses
    /// go through it too unless `bypass_local` (Bruno proxies them).
    pub fn manual(url: &str, bypass: &str, bypass_local: bool) -> Proxy {
        Proxy {
            http: Some(url.to_string()),
            https: Some(url.to_string()),
            no_proxy: bypass_list(bypass),
            bypass_local,
            pac: None,
        }
    }

    /// Whether some address goes through a proxy.
    pub fn is_set(&self) -> bool {
        self.http.is_some() || self.https.is_some() || self.pac.is_some()
    }

    /// The proxy for `url`, if one applies (an address that does not read
    /// as one counts as none; the transport uses [`Proxy::try_for_url`]).
    pub fn for_url(&self, url: &Url) -> Option<Url> {
        self.try_for_url(url).ok().flatten()
    }

    /// The proxy for `url`, if one applies; a proxy address that is not
    /// one is an error, so a request never goes direct by mistake.
    pub fn try_for_url(&self, url: &Url) -> Result<Option<Url>, Error> {
        if self.pac.is_some() {
            return Ok(self.route(url)?.into_iter().next().flatten());
        }
        let Some(proxy) = self.applies(url) else {
            return Ok(None);
        };
        let text = if proxy.contains("://") {
            proxy.to_string()
        } else {
            format!("http://{proxy}")
        };
        let parsed =
            Url::parse(&text).map_err(|e| Error::Proxy(format!("the address {proxy}: {e}")))?;
        kind(&parsed)?;
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err(Error::Proxy(format!(
                "no host in the proxy address {proxy}"
            )));
        }
        Ok(Some(parsed))
    }

    /// The proxy address for `url`, as set, unless `url` goes direct.
    fn applies(&self, url: &Url) -> Option<&str> {
        let host = url.host_str()?.trim_matches(['[', ']']).to_lowercase();
        let ip = host.parse::<IpAddr>().ok();
        if self.bypass_local
            && (host == "localhost"
                || host.ends_with(".localhost")
                || ip.is_some_and(|ip| ip.is_loopback()))
        {
            return None;
        }
        let port = url.port_or_known_default().unwrap_or(0);
        if self
            .no_proxy
            .iter()
            .any(|rule| bypassed(rule, &host, ip, port))
        {
            return None;
        }
        if let Some(pac) = &self.pac {
            return Some(pac);
        }
        let proxy = match url.scheme() {
            "https" => self.https.as_ref(),
            _ => self.http.as_ref(),
        }?;
        Some(proxy.trim())
    }
}

/// Whether a `NO_PROXY`/bypass `rule` sends `host` (`ip`) at `port` direct.
fn bypassed(rule: &str, host: &str, ip: Option<IpAddr>, port: u16) -> bool {
    if rule == "*" {
        return true;
    }
    // An IP range.
    if let (Some((net, bits)), Some(ip)) = (rule.split_once('/'), ip) {
        let (Ok(net), Ok(bits)) = (net.parse::<IpAddr>(), bits.parse::<u32>()) else {
            return false;
        };
        return in_range(ip, net, bits);
    }
    // `host:port` (an IPv6 address has colons of its own: `[::1]:8080`).
    let (name, rule_port) = match rule.rsplit_once(':') {
        Some((name, p)) if !name.contains(':') || name.ends_with(']') => match p.parse::<u16>() {
            Ok(p) => (name, Some(p)),
            Err(_) => (rule, None),
        },
        _ => (rule, None),
    };
    if rule_port.is_some_and(|p| p != port) {
        return false;
    }
    let name = name.trim_matches(['[', ']']);
    let name = name.trim_start_matches('*').trim_start_matches('.');
    !name.is_empty() && (host == name || host.ends_with(&format!(".{name}")))
}

fn in_range(ip: IpAddr, net: IpAddr, bits: u32) -> bool {
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) if bits <= 32 => {
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            u32::from(ip) & mask == u32::from(net) & mask
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) if bits <= 128 => {
            let mask = if bits == 0 {
                0
            } else {
                u128::MAX << (128 - bits)
            };
            u128::from(ip) & mask == u128::from(net) & mask
        }
        _ => false,
    }
}

/// `Basic` credentials from a URL's user and password (percent-decoded).
pub(crate) fn basic(user: &str, password: &str) -> String {
    use base64::Engine;
    let user = percent_encoding::percent_decode_str(user).decode_utf8_lossy();
    let password = percent_encoding::percent_decode_str(password).decode_utf8_lossy();
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    )
}

/// What kind of proxy a URL names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Http,
    Https,
    Socks4 { remote_dns: bool },
    Socks5 { remote_dns: bool },
}

pub(crate) fn kind(proxy: &Url) -> Result<Kind, Error> {
    Ok(match proxy.scheme() {
        "http" => Kind::Http,
        "https" => Kind::Https,
        "socks4" => Kind::Socks4 { remote_dns: false },
        "socks4a" => Kind::Socks4 { remote_dns: true },
        "socks5" | "socks" => Kind::Socks5 { remote_dns: false },
        "socks5h" => Kind::Socks5 { remote_dns: true },
        other => return Err(Error::Proxy(format!("unsupported proxy type {other}"))),
    })
}

pub(crate) fn default_port(kind: Kind) -> u16 {
    match kind {
        Kind::Http => 80,
        Kind::Https => 443,
        Kind::Socks4 { .. } | Kind::Socks5 { .. } => 1080,
    }
}

/// A `CONNECT` tunnel to `host:port`; returns what came after the proxy's
/// answer (the start of the tunnel's bytes). The proxy's credentials go as
/// Basic; a proxy that asks for NTLM (or Negotiate, L-25) is remembered,
/// and the transport connects again to do the handshake on the `CONNECT`
/// (bound to an HTTPS proxy's certificate, `channel`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn connect_tunnel(
    io: &mut dyn Io,
    proxy: &Url,
    host: &str,
    port: u16,
    user_agent: &str,
    allow_ntlm_v1: bool,
    channel: Option<[u8; 16]>,
    cancel: &CancelToken,
) -> Result<Vec<u8>, Error> {
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut ntlm = crate::ntlm::Credentials::from_url(proxy)
        .zip(crate::ntlm::proxy_scheme(proxy))
        .map(|(credentials, scheme)| {
            crate::ntlm::Handshake::proxy(
                crate::ntlm::Credentials {
                    allow_v1: allow_ntlm_v1,
                    ..credentials
                },
                scheme,
                crate::ntlm::Binding {
                    spn: proxy.host_str().map(|h| format!("HTTP/{h}")),
                    channel,
                },
            )
        });
    let mut input = Input::new(io);
    loop {
        let mut headers = vec![
            ("Host".to_string(), authority.clone()),
            ("User-Agent".to_string(), user_agent.to_string()),
        ];
        match &mut ntlm {
            Some(handshake) => {
                handshake.next(&mut headers);
                headers.push(("Proxy-Connection".into(), "Keep-Alive".into()));
            }
            None if !proxy.username().is_empty() => headers.push((
                "Proxy-Authorization".into(),
                basic(proxy.username(), proxy.password().unwrap_or("")),
            )),
            None => {}
        }
        let mut connect = format!("CONNECT {authority} HTTP/1.1\r\n");
        for (name, value) in &headers {
            connect.push_str(&format!("{name}: {value}\r\n"));
        }
        connect.push_str("\r\n");
        send_all(&mut *input.inner, connect.as_bytes(), cancel, "proxy")?;
        let (status, reason, version, headers, _) = input.head(cancel).map_err(|e| match e {
            Error::Protocol(e) => Error::Proxy(format!("bad answer to CONNECT: {e}")),
            other => other,
        })?;
        if status == 407 {
            let offered = crate::ntlm::offered_scheme(&headers, "proxy-authenticate");
            if let Some(handshake) = &mut ntlm {
                if offered.is_none() {
                    // It no longer wants NTLM: Basic from the next connection.
                    crate::ntlm::forget_ntlm_proxy(proxy);
                    return Err(Error::Proxy(
                        "the proxy no longer asks for NTLM (407)".into(),
                    ));
                }
                if handshake.challenged(status, &headers) {
                    let delimited =
                        crate::client::skip_body(&mut input, status, &headers, false, cancel)?;
                    if !delimited || !crate::client::persistent(&version, &headers) {
                        return Err(Error::Proxy(
                            "the proxy closed the connection in the middle of the NTLM \
                             handshake"
                                .into(),
                        ));
                    }
                    continue;
                }
                return Err(Error::Proxy(
                    "the proxy refused the NTLM credentials (407): check the proxy's user \
                     (DOMAIN\\user) and password"
                        .into(),
                ));
            }
            if let (false, Some(scheme)) = (proxy.username().is_empty(), offered) {
                crate::ntlm::remember_ntlm_proxy(proxy, scheme);
                return Err(Error::Proxy("the proxy asks for NTLM (407)".into()));
            }
            return Err(Error::Proxy(
                "the proxy asks for credentials (407): set the proxy's user and password".into(),
            ));
        }
        if status / 100 != 2 {
            return Err(Error::Proxy(format!("CONNECT answered {status} {reason}")));
        }
        return Ok(input.into_parts().1);
    }
}

/// Resolves `host` here, for the SOCKS versions that send an address.
fn local_addresses(
    host: &str,
    port: u16,
    deadline: Option<Instant>,
    cancel: &CancelToken,
) -> Result<Vec<SocketAddr>, Error> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    crate::client::resolve(host, port, deadline, cancel)
}

fn read_exact(io: &mut dyn Io, n: usize, cancel: &CancelToken) -> Result<Vec<u8>, Error> {
    let mut buf = vec![0u8; n];
    io.read_exact(&mut buf)
        .map_err(|e| match io_error(e, cancel, "proxy") {
            Error::Io(e) => Error::Proxy(format!("the SOCKS proxy closed the connection ({e})")),
            other => other,
        })?;
    Ok(buf)
}

/// The SOCKS handshake to `host:port`.
pub(crate) fn socks(
    io: &mut dyn Io,
    kind: Kind,
    proxy: &Url,
    host: &str,
    port: u16,
    deadline: Option<Instant>,
    cancel: &CancelToken,
) -> Result<(), Error> {
    let user = percent_encoding::percent_decode_str(proxy.username())
        .decode_utf8_lossy()
        .into_owned();
    let password = percent_encoding::percent_decode_str(proxy.password().unwrap_or(""))
        .decode_utf8_lossy()
        .into_owned();
    match kind {
        Kind::Socks4 { remote_dns } => {
            let mut message = vec![4, 1];
            message.extend_from_slice(&port.to_be_bytes());
            let v4 = if remote_dns {
                host.parse::<std::net::Ipv4Addr>().ok()
            } else {
                Some(
                    local_addresses(host, port, deadline, cancel)?
                        .into_iter()
                        .find_map(|a| match a.ip() {
                            IpAddr::V4(v4) => Some(v4),
                            IpAddr::V6(_) => None,
                        })
                        .ok_or_else(|| {
                            Error::Proxy(format!("SOCKS4 needs an IPv4 address for {host}"))
                        })?,
                )
            };
            match v4 {
                Some(v4) => message.extend_from_slice(&v4.octets()),
                // SOCKS4a: 0.0.0.x and the name after the user.
                None => message.extend_from_slice(&[0, 0, 0, 1]),
            }
            message.extend_from_slice(user.as_bytes());
            message.push(0);
            if v4.is_none() {
                message.extend_from_slice(host.as_bytes());
                message.push(0);
            }
            send_all(io, &message, cancel, "proxy")?;
            let reply = read_exact(io, 8, cancel)?;
            match reply[1] {
                0x5A => Ok(()),
                0x5B => Err(Error::Proxy(format!(
                    "the SOCKS4 proxy refused the connection to {host}:{port}"
                ))),
                0x5C | 0x5D => Err(Error::Proxy(
                    "the SOCKS4 proxy could not check the user (identd)".into(),
                )),
                other => Err(Error::Proxy(format!("bad SOCKS4 answer {other:#x}"))),
            }
        }
        Kind::Socks5 { remote_dns } => {
            let with_auth = !user.is_empty();
            let methods: &[u8] = if with_auth { &[0, 2] } else { &[0] };
            let mut hello = vec![5, methods.len() as u8];
            hello.extend_from_slice(methods);
            send_all(io, &hello, cancel, "proxy")?;
            let chosen = read_exact(io, 2, cancel)?;
            if chosen[0] != 5 {
                return Err(Error::Proxy("not a SOCKS5 proxy".into()));
            }
            match chosen[1] {
                0 => {}
                2 if with_auth => {
                    if user.len() > 255 || password.len() > 255 {
                        return Err(Error::Proxy("SOCKS5 user or password too long".into()));
                    }
                    let mut auth = vec![1, user.len() as u8];
                    auth.extend_from_slice(user.as_bytes());
                    auth.push(password.len() as u8);
                    auth.extend_from_slice(password.as_bytes());
                    send_all(io, &auth, cancel, "proxy")?;
                    let answer = read_exact(io, 2, cancel)?;
                    if answer[1] != 0 {
                        return Err(Error::Proxy(
                            "the SOCKS5 proxy refused the user and password".into(),
                        ));
                    }
                }
                0xFF => {
                    return Err(Error::Proxy(if with_auth {
                        "the SOCKS5 proxy accepts none of the offered authentications".into()
                    } else {
                        "the SOCKS5 proxy asks for a user and password".into()
                    }))
                }
                other => {
                    return Err(Error::Proxy(format!(
                        "the SOCKS5 proxy chose an unsupported authentication ({other})"
                    )))
                }
            }
            let mut request = vec![5, 1, 0];
            let literal = host.parse::<IpAddr>().ok();
            let address = match literal {
                Some(ip) => Some(ip),
                // Resolved here: one address goes to the proxy, which
                // cannot try the others. IPv4 first, as `localhost` may
                // list `::1` first for a server that listens on 127.0.0.1.
                None if !remote_dns => {
                    let addresses = local_addresses(host, port, deadline, cancel)?;
                    Some(
                        addresses
                            .iter()
                            .find(|a| a.is_ipv4())
                            .or(addresses.first())
                            .map(SocketAddr::ip)
                            .ok_or_else(|| Error::Dns(format!("{host}: no address")))?,
                    )
                }
                None => None,
            };
            match address {
                Some(IpAddr::V4(v4)) => {
                    request.push(1);
                    request.extend_from_slice(&v4.octets());
                }
                Some(IpAddr::V6(v6)) => {
                    request.push(4);
                    request.extend_from_slice(&v6.octets());
                }
                None => {
                    if host.len() > 255 {
                        return Err(Error::Proxy("host name too long for SOCKS5".into()));
                    }
                    request.push(3);
                    request.push(host.len() as u8);
                    request.extend_from_slice(host.as_bytes());
                }
            }
            request.extend_from_slice(&port.to_be_bytes());
            send_all(io, &request, cancel, "proxy")?;
            let reply = read_exact(io, 4, cancel)?;
            if reply[1] != 0 {
                let why = match reply[1] {
                    1 => "general failure",
                    2 => "connection not allowed by the rules",
                    3 => "network unreachable",
                    4 => "host unreachable",
                    5 => "connection refused",
                    6 => "TTL expired",
                    7 => "command not supported",
                    8 => "address type not supported",
                    _ => "unknown error",
                };
                return Err(Error::Proxy(format!(
                    "the SOCKS5 proxy could not reach {host}:{port}: {why}"
                )));
            }
            // The address the proxy bound, which nobody needs.
            let rest = match reply[3] {
                1 => 4 + 2,
                4 => 16 + 2,
                3 => read_exact(io, 1, cancel)?[0] as usize + 2,
                other => return Err(Error::Proxy(format!("bad SOCKS5 address type {other}"))),
            };
            read_exact(io, rest, cancel)?;
            Ok(())
        }
        Kind::Http | Kind::Https => Ok(()),
    }
}

/// The address a proxy URL names.
pub(crate) fn address(proxy: &Url) -> Result<(String, u16), Error> {
    let kind = kind(proxy)?;
    let host = proxy
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| Error::Proxy(format!("no host in the proxy address {proxy}")))?
        .trim_matches(['[', ']'])
        .to_string();
    let port = proxy.port().unwrap_or_else(|| default_port(kind));
    Ok((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_of_the_environment_and_of_bruno() {
        let proxy = Proxy {
            http: Some("proxy.local:3128".into()),
            https: Some("http://u:p@proxy.local:3129".into()),
            no_proxy: bypass_list(
                ".internal, api.example.com;*.corp.test 10.0.0.0/8 web.test:8080",
            ),
            bypass_local: true,
            pac: None,
        };
        let p = |u: &str| {
            proxy
                .for_url(&Url::parse(u).unwrap())
                .map(|u| u.to_string())
        };
        assert_eq!(
            p("http://example.com/"),
            Some("http://proxy.local:3128/".into())
        );
        assert_eq!(
            p("https://example.com/"),
            Some("http://u:p@proxy.local:3129/".into())
        );
        assert_eq!(p("https://svc.internal/"), None);
        assert_eq!(p("https://api.example.com/"), None);
        assert_eq!(p("https://x.corp.test/"), None);
        assert_eq!(p("http://10.1.2.3/"), None);
        assert!(p("http://11.1.2.3/").is_some());
        assert_eq!(p("http://web.test:8080/"), None);
        assert!(p("http://web.test/").is_some());
        assert_eq!(p("http://localhost:8000/"), None);
        assert_eq!(p("http://127.0.0.1/"), None);
        assert_eq!(p("http://[::1]:8080/"), None);
        // Bruno proxies local addresses unless they are in the list.
        let bruno = Proxy::manual("socks5://127.0.0.1:1080", "", false);
        assert_eq!(
            bruno
                .for_url(&Url::parse("http://localhost:8000/").unwrap())
                .map(|u| u.to_string()),
            Some("socks5://127.0.0.1:1080".into())
        );
        let bad = Proxy::manual("ftp://p:1", "", false);
        assert!(bad
            .try_for_url(&Url::parse("http://example.com/").unwrap())
            .is_err());
        let all = Proxy::manual("http://p:1", "*", false);
        assert!(all
            .for_url(&Url::parse("http://example.com/").unwrap())
            .is_none());
    }
}
