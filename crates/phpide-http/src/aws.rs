//! AWS Signature Version 4, header-signed, as `aws4` (the library behind
//! Bruno's `aws4-axios`) signs: the `Host`, `X-Amz-Date`,
//! `X-Amz-Security-Token` (with a session token) and, for S3,
//! `X-Amz-Content-Sha256` headers, then every header of the request but
//! the few `aws4` leaves out; the path normalized and encoded twice (once
//! for S3, which is not normalized), the query sorted. With a profile the
//! keys come from `~/.aws/credentials` and `~/.aws/config` (or
//! `AWS_SHARED_CREDENTIALS_FILE`, `AWS_CONFIG_FILE`): static keys or a
//! `credential_process`.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::client::WireRequest;
use crate::sign::{encode_rfc3986, hex, hmac_sha256, sha256};

/// The keys and where the request goes.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    /// Empty: from the host (`s3.amazonaws.com`…), as `aws4` does.
    pub service: String,
    /// Empty: from the host, or `us-east-1`.
    pub region: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("access_key_id", &self.access_key_id)
            .field("service", &self.service)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// The headers `aws4` does not sign.
const IGNORED: [&str; 7] = [
    "authorization",
    "connection",
    "x-amzn-trace-id",
    "user-agent",
    "expect",
    "presigned-expires",
    "range",
];

/// Service and region from an AWS host name (`aws4`'s `matchHost`).
fn from_host(host: &str) -> (String, String) {
    let host = host.to_ascii_lowercase();
    let trimmed = host
        .strip_suffix(".amazonaws.com.cn")
        .or_else(|| host.strip_suffix(".amazonaws.com"));
    let Some(rest) = trimmed else {
        return (String::new(), String::new());
    };
    // The last one or two labels before amazonaws.com.
    let labels: Vec<&str> = rest.rsplit('.').take(2).collect();
    let mut parts: Vec<String> = match labels.as_slice() {
        [last] => vec![last.to_string(), String::new()],
        [last, before] => vec![before.to_string(), last.to_string()],
        _ => vec![String::new(), String::new()],
    };
    if parts[1] == "es" || parts[1] == "aoss" {
        parts.reverse();
    }
    if parts[1] == "s3" {
        parts = vec!["s3".into(), "us-east-1".into()];
    } else if let Some(i) = (0..2).find(|&i| parts[i].starts_with("s3-")) {
        parts[1] = parts[i][3..].to_string();
        parts[0] = "s3".into();
    }
    (parts.remove(0), parts.remove(0))
}

/// `querystring.parse`: `+` is a space; an invalid escape stays as it is.
fn query_pairs(query: &str) -> Vec<(String, String)> {
    let decode = |s: &str| {
        let s = s.replace('+', " ");
        percent_encoding::percent_decode_str(&s)
            .decode_utf8()
            .map(|c| c.into_owned())
            .unwrap_or(s)
    };
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(p), String::new()),
        })
        .collect()
}

/// The canonical query: keys encoded and sorted, the values of a repeated
/// key sorted (only the first one for S3).
fn canonical_query(query: Option<&str>, s3: bool) -> String {
    let mut keys: Vec<String> = Vec::new();
    let mut values: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in query_pairs(query.unwrap_or("")) {
        if k.is_empty() {
            continue;
        }
        let key = encode_rfc3986(&k);
        if !values.contains_key(&key) {
            keys.push(key.clone());
        }
        values.entry(key).or_default().push(v);
    }
    keys.sort();
    let mut out = Vec::new();
    for key in keys {
        let list = &values[&key];
        if list.len() == 1 || s3 {
            out.push(format!("{key}={}", encode_rfc3986(&list[0])));
        } else {
            let mut encoded: Vec<String> = list.iter().map(|v| encode_rfc3986(v)).collect();
            encoded.sort();
            out.extend(encoded.into_iter().map(|v| format!("{key}={v}")));
        }
    }
    out.join("&")
}

/// The canonical path: for every service but S3, repeated slashes and dot
/// segments go and each segment is encoded again; for S3 each segment is
/// decoded and encoded once.
fn canonical_path(path: &str, s3: bool) -> String {
    if path == "/" {
        return "/".into();
    }
    let collapsed;
    let path = if s3 {
        path
    } else {
        let mut out = String::with_capacity(path.len());
        for c in path.chars() {
            if !(c == '/' && out.ends_with('/')) {
                out.push(c);
            }
        }
        collapsed = out;
        &collapsed
    };
    let mut pieces: Vec<String> = Vec::new();
    for piece in path.split('/') {
        if !s3 && piece == ".." {
            pieces.pop();
        } else if s3 || piece != "." {
            let piece = if s3 {
                let spaced = piece.replace('+', " ");
                percent_encoding::percent_decode_str(&spaced)
                    .decode_utf8()
                    .map(|c| c.into_owned())
                    .unwrap_or(spaced)
            } else {
                piece.to_string()
            };
            pieces.push(encode_rfc3986(&piece));
        }
    }
    let mut out = pieces.join("/");
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    if s3 {
        out = out.replace("%2F", "/");
    }
    out
}

/// Signs `wire` in place: the `X-Amz-*` headers and `Authorization`.
/// `datetime` (`20150830T123600Z`) is for tests; without it the request's
/// `X-Amz-Date`, or now.
pub fn sign(config: &Config, wire: &mut WireRequest, datetime: Option<&str>) -> Result<(), String> {
    if config.access_key_id.trim().is_empty() || config.secret_access_key.trim().is_empty() {
        return Err("the access key ID and the secret access key are required".into());
    }
    let url = url::Url::parse(&wire.url).map_err(|e| format!("invalid URL: {e}"))?;
    let host = crate::sign::host_header(&url);
    let (host_service, host_region) = from_host(url.host_str().unwrap_or_default());
    let service = match config.service.trim() {
        "" => host_service,
        s => s.to_string(),
    };
    let region = match config.region.trim() {
        "" if host_region.is_empty() => "us-east-1".to_string(),
        "" => host_region,
        r => r.to_string(),
    };
    let service = if service == "email" {
        "ses".to_string()
    } else {
        service
    };
    let s3 = service == "s3";
    wire.headers
        .retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
    if !config.session_token.is_empty() && wire.header("x-amz-security-token").is_none() {
        wire.headers
            .push(("X-Amz-Security-Token".into(), config.session_token.clone()));
    }
    if s3 && wire.header("x-amz-content-sha256").is_none() {
        let hash = hex(&sha256(&wire.body));
        wire.headers.push(("X-Amz-Content-Sha256".into(), hash));
    }
    let datetime = match (wire.header("x-amz-date"), datetime) {
        (Some(d), _) => d.to_string(),
        (None, Some(d)) => {
            wire.headers.push(("X-Amz-Date".into(), d.to_string()));
            d.to_string()
        }
        (None, None) => {
            let d = crate::sign::compact_utc(crate::sign::now().0);
            wire.headers.push(("X-Amz-Date".into(), d.clone()));
            d
        }
    };

    // The headers signed: Host and the request's own, by lower-case name.
    let mut signed: Vec<(String, String)> = vec![("host".into(), host)];
    for (name, value) in &wire.headers {
        let lower = name.to_ascii_lowercase();
        if IGNORED.contains(&lower.as_str())
            || matches!(
                lower.as_str(),
                "host" | "content-length" | "transfer-encoding"
            )
        {
            continue;
        }
        let value = header_value(value);
        match signed.iter_mut().find(|(n, _)| *n == lower) {
            Some((_, old)) => {
                old.push(',');
                old.push_str(&value);
            }
            None => signed.push((lower, value)),
        }
    }
    let body_hash = match wire.header("x-amz-content-sha256") {
        Some(h) => h.to_string(),
        None => hex(&sha256(&wire.body)),
    };
    let scope = Scope {
        datetime: &datetime,
        region: &region,
        service: &service,
    };
    let value = authorization(config, &wire.method, &url, signed, &body_hash, &scope);
    wire.headers.push(("Authorization".into(), value));
    Ok(())
}

/// When and for what a request is signed.
pub struct Scope<'a> {
    /// `20150830T123600Z`.
    pub datetime: &'a str,
    pub region: &'a str,
    pub service: &'a str,
}

/// The `Authorization` value for a request whose `signed` headers (lower
/// case names, `host` among them) and body hash are given — the
/// canonical request, the string to sign and the derived key.
pub fn authorization(
    config: &Config,
    method: &str,
    url: &url::Url,
    mut signed: Vec<(String, String)>,
    body_hash: &str,
    scope: &Scope,
) -> String {
    let s3 = scope.service == "s3";
    signed.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers: String = signed.iter().map(|(n, v)| format!("{n}:{v}\n")).collect();
    let signed_headers = signed
        .iter()
        .map(|(n, _)| n.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical = [
        method.to_string(),
        canonical_path(url.path(), s3),
        canonical_query(url.query(), s3),
        canonical_headers,
        signed_headers.clone(),
        body_hash.to_string(),
    ]
    .join("\n");
    let date = scope.datetime.get(..8).unwrap_or_default();
    let credential = format!("{date}/{}/{}/aws4_request", scope.region, scope.service);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{credential}\n{}",
        scope.datetime,
        hex(&sha256(canonical.as_bytes()))
    );
    let k_date = hmac_sha256(
        format!("AWS4{}", config.secret_access_key).as_bytes(),
        date.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, scope.region.as_bytes());
    let k_service = hmac_sha256(&k_region, scope.service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex(&hmac_sha256(&k_signing, to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential}, SignedHeaders={signed_headers}, Signature={signature}",
        config.access_key_id
    )
}

/// A header's value as signed: trimmed, inner runs of spaces as one.
pub fn header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Profiles

/// The keys (and region) of a profile.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProfileKeys {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    pub region: String,
}

impl std::fmt::Debug for ProfileKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileKeys")
            .field("access_key_id", &self.access_key_id)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn file(var: &str, default: &str) -> Option<PathBuf> {
    match std::env::var_os(var) {
        Some(p) if !p.is_empty() => Some(PathBuf::from(p)),
        _ => home().map(|h| h.join(".aws").join(default)),
    }
}

/// The sections of an INI file, by name (keys in lower case).
pub(crate) fn ini(text: &str) -> HashMap<String, HashMap<String, String>> {
    let mut out: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
            out.entry(section.clone()).or_default();
        } else if let Some((k, v)) = line.split_once('=') {
            out.entry(section.clone())
                .or_default()
                .insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    out
}

/// The profile's keys from the shared files: `[name]` in the credentials
/// file over `[profile name]` (`[default]`) in the config file.
pub fn profile(name: &str) -> Result<ProfileKeys, String> {
    profile_in(
        name,
        file("AWS_SHARED_CREDENTIALS_FILE", "credentials"),
        file("AWS_CONFIG_FILE", "config"),
    )
}

/// [`profile`] from these two files (missing ones count as empty).
pub fn profile_in(
    name: &str,
    credentials: Option<PathBuf>,
    config: Option<PathBuf>,
) -> Result<ProfileKeys, String> {
    let read = |path: Option<PathBuf>| {
        path.and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| ini(&t))
            .unwrap_or_default()
    };
    profile_from(name, &read(credentials), &read(config))
}

pub(crate) fn profile_from(
    name: &str,
    credentials: &HashMap<String, HashMap<String, String>>,
    config: &HashMap<String, HashMap<String, String>>,
) -> Result<ProfileKeys, String> {
    let mut values: HashMap<String, String> = HashMap::new();
    let config_section = config
        .get(&format!("profile {name}"))
        .or_else(|| (name == "default").then(|| config.get("default")).flatten());
    if let Some(section) = config_section {
        values.extend(section.clone());
    }
    if let Some(section) = credentials.get(name) {
        values.extend(section.clone());
    }
    if config_section.is_none() && !credentials.contains_key(name) {
        return Err(format!(
            "no profile \"{name}\" in ~/.aws/credentials or ~/.aws/config"
        ));
    }
    let get = |k: &str| values.get(k).cloned().unwrap_or_default();
    let mut keys = ProfileKeys {
        access_key_id: get("aws_access_key_id"),
        secret_access_key: get("aws_secret_access_key"),
        session_token: get("aws_session_token"),
        region: get("region"),
    };
    if keys.access_key_id.is_empty() {
        let process = get("credential_process");
        if !process.is_empty() {
            let (id, secret, token) = credential_process(&process)?;
            keys.access_key_id = id;
            keys.secret_access_key = secret;
            keys.session_token = token;
        } else if values.contains_key("role_arn") || values.contains_key("sso_start_url") {
            return Err(format!(
                "the profile \"{name}\" assumes a role or uses SSO, which the IDE does not do: \
                 give it keys or a credential_process"
            ));
        } else {
            return Err(format!("the profile \"{name}\" has no aws_access_key_id"));
        }
    }
    Ok(keys)
}

/// Runs a profile's `credential_process` (its JSON: `AccessKeyId`,
/// `SecretAccessKey`, `SessionToken`).
fn credential_process(command: &str) -> Result<(String, String, String), String> {
    let output = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", command])
            .output()
    } else {
        std::process::Command::new("sh")
            .args(["-c", command])
            .output()
    }
    .map_err(|e| format!("credential_process: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "credential_process failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("credential_process did not print JSON: {e}"))?;
    let get = |k: &str| json[k].as_str().unwrap_or_default().to_string();
    if get("AccessKeyId").is_empty() {
        return Err("credential_process gave no AccessKeyId".into());
    }
    Ok((
        get("AccessKeyId"),
        get("SecretAccessKey"),
        get("SessionToken"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "AKIDEXAMPLE";
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    fn config(token: &str) -> Config {
        Config {
            access_key_id: ID.into(),
            secret_access_key: SECRET.into(),
            session_token: token.into(),
            service: "service".into(),
            region: "us-east-1".into(),
        }
    }

    /// One case of AWS's Signature v4 test suite (botocore's copy,
    /// `tests/unit/auth/aws4_testsuite`): the request, its expected
    /// `Authorization`.
    fn suite(method: &str, url: &str, headers: &[(&str, &str)], body: &str, token: &str) -> String {
        let mut wire = WireRequest::new(method, url);
        wire.headers = headers
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        wire.body = body.as_bytes().to_vec();
        sign(&config(token), &mut wire, Some("20150830T123600Z")).unwrap();
        wire.header("authorization").unwrap().to_string()
    }

    fn authz(signed: &str, signature: &str) -> String {
        format!(
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders={signed}, Signature={signature}"
        )
    }

    const HOST: &str = "http://example.amazonaws.com";

    /// Name, path and query, headers, body, signed headers, signature.
    type Case<'a> = (
        &'a str,
        &'a str,
        &'a [(&'a str, &'a str)],
        &'a str,
        &'a str,
        &'a str,
    );

    #[test]
    fn the_aws_test_suite() {
        let cases: &[Case] = &[
            (
                "get-vanilla",
                "/",
                &[],
                "",
                "host;x-amz-date",
                "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31",
            ),
            (
                "get-vanilla-query-order-key-case",
                "/?Param2=value2&Param1=value1",
                &[],
                "",
                "host;x-amz-date",
                "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500",
            ),
            (
                "get-unreserved",
                "/-._~0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
                &[],
                "",
                "host;x-amz-date",
                "07ef7494c76fa4850883e2b006601f940f8a34d404d0cfa977f52a65bbf5f24f",
            ),
            (
                "get-vanilla-utf8-query",
                "/?ሴ=bar",
                &[],
                "",
                "host;x-amz-date",
                "2cdec8eed098649ff3a119c94853b13c643bcf08f8b0a1d91e12c9027818dd04",
            ),
            (
                "get-vanilla-query-order-encoded",
                "/?Param-3=Value3&Param=Value2&%E1%88%B4=Value1",
                &[],
                "",
                "host;x-amz-date",
                "371d3713e185cc334048618a97f809c9ffe339c62934c032af5a0e595648fcac",
            ),
            (
                "get-vanilla-empty-query-key",
                "/?Param1=value1",
                &[],
                "",
                "host;x-amz-date",
                "a67d582fa61cc504c4bae71f336f98b97f1ea3c7a6bfe1b6e45aec72011b9aeb",
            ),
            (
                "get-header-value-trim",
                "/",
                &[("My-Header1", " value1"), ("My-Header2", " \"a   b   c\"")],
                "",
                "host;my-header1;my-header2;x-amz-date",
                "acc3ed3afb60bb290fc8d2dd0098b9911fcaa05412b367055dee359757a9c736",
            ),
            (
                "post-vanilla-query",
                "/?Param1=value1",
                &[],
                "",
                "host;x-amz-date",
                "28038455d6de14eafc1f9222cf5aa6f1a96197d7deb8263271d420d138af7f11",
            ),
            (
                "post-header-key-sort",
                "/",
                &[("My-Header1", "value1")],
                "",
                "host;my-header1;x-amz-date",
                "c5410059b04c1ee005303aed430f6e6645f61f4dc9e1461ec8f8916fdf18852c",
            ),
            (
                "post-x-www-form-urlencoded",
                "/",
                &[("Content-Type", "application/x-www-form-urlencoded")],
                "Param1=value1",
                "content-type;host;x-amz-date",
                "ff11897932ad3f4e8b18135d722051e5ac45fc38421b1da7b9d196a0fe09473a",
            ),
            // normalize-path: repeated slashes and dot segments.
            (
                "get-slashes",
                "//example//",
                &[],
                "",
                "host;x-amz-date",
                "9a624bd73a37c9a373b5312afbebe7a714a789de108f0bdfe846570885f57e84",
            ),
            (
                "get-relative-relative",
                "/example1/example2/../..",
                &[],
                "",
                "host;x-amz-date",
                "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31",
            ),
            (
                "get-slash-dot-slash",
                "/./",
                &[],
                "",
                "host;x-amz-date",
                "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31",
            ),
        ];
        for (name, path, headers, body, signed, signature) in cases {
            let method = if name.starts_with("post") {
                "POST"
            } else {
                "GET"
            };
            assert_eq!(
                suite(method, &format!("{HOST}{path}"), headers, body, ""),
                authz(signed, signature),
                "{name}"
            );
        }
        // get-vanilla-with-session-token (the token signed).
        assert_eq!(
            suite(
                "GET",
                &format!("{HOST}/"),
                &[],
                "",
                "6e86291e8372ff2a2260956d9b8aae1d763fbf315fa00fa31553b73ebf194267"
            ),
            authz(
                "host;x-amz-date;x-amz-security-token",
                "07ec1639c89043aa0e3e2de82b96708f198cceab042d4a97044c66dd9f74e7f8"
            )
        );
        // post-sts-header-before.
        assert_eq!(
            suite(
                "POST",
                &format!("{HOST}/"),
                &[],
                "",
                "AQoDYXdzEPT//////////wEXAMPLEtc764bNrC9SAPBSM22wDOk4x4HIZ8j4FZTwdQWLWsKWHGBuFqwAeMicRXmxfpSPfIeoIYRqTflfKD8YUuwthAx7mSEI/qkPpKPi/kMcGdQrmGdeehM4IC1NtBmUpp2wUE8phUZampKsburEDy0KPkyQDYwT7WZ0wq5VSXDvp75YU9HFvlRd8Tx6q6fE8YQcHNVXAkiY9q6d+xo0rKwT38xVqr7ZD0u0iPPkUL64lIZbqBAz+scqKmlzm8FDrypNC9Yjc8fPOLn9FX9KSYvKTr4rvx3iSIlTJabIQwj2ICCR/oLxBA=="
            ),
            authz(
                "host;x-amz-date;x-amz-security-token",
                "85d96828115b5dc0cfc3bd16ad9e210dd772bbebba041836c64533a82be05ead"
            )
        );
    }

    #[test]
    fn paths_queries_and_hosts() {
        // Other services encode the (already encoded) path again; S3 once.
        assert_eq!(canonical_path("/a%20b/c", false), "/a%2520b/c");
        assert_eq!(canonical_path("/a%20b/c", true), "/a%20b/c");
        assert_eq!(
            canonical_path("/my-object//example//photo.user", true),
            "/my-object//example//photo.user"
        );
        assert_eq!(
            canonical_query(Some("b=2&a=1&a=0&c"), false),
            "a=0&a=1&b=2&c="
        );
        assert_eq!(canonical_query(Some("a=1&a=0"), true), "a=1");
        assert_eq!(canonical_query(Some("q=a+b&r=%2F"), false), "q=a%20b&r=%2F");
        assert_eq!(from_host("s3.amazonaws.com"), ("s3".into(), String::new()));
        assert_eq!(
            from_host("bucket.s3.amazonaws.com"),
            ("s3".into(), "us-east-1".into())
        );
        assert_eq!(
            from_host("dynamodb.eu-west-1.amazonaws.com"),
            ("dynamodb".into(), "eu-west-1".into())
        );
        assert_eq!(
            from_host("bucket.s3-eu-west-2.amazonaws.com"),
            ("s3".into(), "eu-west-2".into())
        );
        assert_eq!(from_host("example.test"), (String::new(), String::new()));
        // S3: the body's hash goes in a header too, and is signed.
        let mut wire = WireRequest::new("PUT", "http://127.0.0.1:9000/bucket/key%20one.txt");
        wire.body = b"hello".to_vec();
        let s3 = Config {
            service: "s3".into(),
            ..config("")
        };
        sign(&s3, &mut wire, Some("20150830T123600Z")).unwrap();
        assert_eq!(
            wire.header("x-amz-content-sha256"),
            Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
        );
        assert!(wire
            .header("authorization")
            .unwrap()
            .contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date,"));
        assert!(sign(&Config::default(), &mut wire, None).is_err());
    }

    #[test]
    fn profiles_from_the_shared_files() {
        let credentials = ini(
            "[default]\naws_access_key_id = AKIDDEFAULT\naws_secret_access_key = s1\n\n[dev]\naws_access_key_id=AKIDDEV\naws_secret_access_key=s2\naws_session_token=t2\n",
        );
        let config = ini(
            "[default]\nregion = eu-west-1\n[profile dev]\nregion = sa-east-1\n[profile proc]\ncredential_process = echo '{\"Version\": 1, \"AccessKeyId\": \"AKIDPROC\", \"SecretAccessKey\": \"s3\", \"SessionToken\": \"t3\"}'\n[profile role]\nrole_arn = arn:aws:iam::1:role/x\nsource_profile = default\n",
        );
        let dev = profile_from("dev", &credentials, &config).unwrap();
        assert_eq!(
            (
                dev.access_key_id.as_str(),
                dev.session_token.as_str(),
                dev.region.as_str()
            ),
            ("AKIDDEV", "t2", "sa-east-1")
        );
        let default = profile_from("default", &credentials, &config).unwrap();
        assert_eq!(
            (default.access_key_id.as_str(), default.region.as_str()),
            ("AKIDDEFAULT", "eu-west-1")
        );
        if cfg!(unix) {
            let proc = profile_from("proc", &credentials, &config).unwrap();
            assert_eq!(
                (
                    proc.access_key_id.as_str(),
                    proc.secret_access_key.as_str(),
                    proc.session_token.as_str()
                ),
                ("AKIDPROC", "s3", "t3")
            );
        }
        assert!(profile_from("role", &credentials, &config)
            .unwrap_err()
            .contains("assumes a role"));
        assert!(profile_from("nope", &credentials, &config)
            .unwrap_err()
            .contains("no profile"));
    }
}
