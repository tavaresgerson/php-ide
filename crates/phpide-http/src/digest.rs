//! HTTP Digest authentication (RFC 7616, as Bruno does it): the request
//! goes without auth; a `401` with a `Digest` challenge is answered once
//! with the credentials (MD5 or SHA-256, `-sess` too, `qop=auth`).

use md5::Md5;
use sha2::{Digest, Sha256};

/// What the server asked for in `WWW-Authenticate: Digest …`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    /// `auth` when the server offers it (`auth-int` is not supported).
    pub qop: Option<String>,
    /// `MD5`, `MD5-sess`, `SHA-256` or `SHA-256-sess`.
    pub algorithm: String,
}

/// The `key=value` pairs of a challenge (values quoted or not).
fn params(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else { break };
        let key = rest[..eq]
            .trim()
            .trim_start_matches(',')
            .trim()
            .to_ascii_lowercase();
        let after = rest[eq + 1..].trim_start();
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let mut value = String::new();
            let mut end = quoted.len();
            let mut chars = quoted.char_indices();
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => {
                        if let Some((_, n)) = chars.next() {
                            value.push(n);
                        }
                    }
                    '"' => {
                        end = i + 1;
                        break;
                    }
                    c => value.push(c),
                }
            }
            (value, &quoted[end.min(quoted.len())..])
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (after[..end].trim().to_string(), &after[end..])
        };
        out.push((key, value));
        rest = next.trim_start().trim_start_matches(',').trim_start();
    }
    out
}

/// The Digest challenge in a `WWW-Authenticate` value, if it is one.
pub fn parse_challenge(header: &str) -> Option<Challenge> {
    let rest = header.trim();
    let (scheme, rest) = rest.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("digest") {
        return None;
    }
    let mut c = Challenge {
        algorithm: "MD5".into(),
        ..Challenge::default()
    };
    for (key, value) in params(rest) {
        match key.as_str() {
            "realm" => c.realm = value,
            "nonce" => c.nonce = value,
            "opaque" => c.opaque = Some(value),
            "algorithm" => c.algorithm = value,
            "qop" => {
                c.qop = value
                    .split(',')
                    .map(str::trim)
                    .find(|q| q.eq_ignore_ascii_case("auth"))
                    .map(str::to_string)
            }
            _ => {}
        }
    }
    (!c.nonce.is_empty()).then_some(c)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(algorithm: &str, text: &str) -> String {
    if algorithm.to_ascii_uppercase().starts_with("SHA-256") {
        hex(&Sha256::digest(text.as_bytes()))
    } else {
        hex(&Md5::digest(text.as_bytes()))
    }
}

/// The `Authorization` value for `method` and `uri` (path and query).
pub fn authorization(
    c: &Challenge,
    user: &str,
    password: &str,
    method: &str,
    uri: &str,
    cnonce: &str,
    nc: u32,
) -> String {
    let alg = c.algorithm.as_str();
    let mut ha1 = hash(alg, &format!("{user}:{}:{password}", c.realm));
    if alg.to_ascii_lowercase().ends_with("-sess") {
        ha1 = hash(alg, &format!("{ha1}:{}:{cnonce}", c.nonce));
    }
    let ha2 = hash(alg, &format!("{method}:{uri}"));
    let nc = format!("{nc:08x}");
    let response = match &c.qop {
        Some(qop) => hash(alg, &format!("{ha1}:{}:{nc}:{cnonce}:{qop}:{ha2}", c.nonce)),
        None => hash(alg, &format!("{ha1}:{}:{ha2}", c.nonce)),
    };
    let quote = |v: &str| v.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm={alg}, response=\"{response}\"",
        quote(user),
        quote(&c.realm),
        quote(&c.nonce),
        quote(uri),
    );
    if let Some(qop) = &c.qop {
        out.push_str(&format!(", qop={qop}, nc={nc}, cnonce=\"{cnonce}\""));
    }
    if let Some(opaque) = &c.opaque {
        out.push_str(&format!(", opaque=\"{}\"", quote(opaque)));
    }
    out
}

/// The `response` of an `Authorization: Digest …` value checked against
/// the password (the test server's side).
pub fn verify(header: &str, password: &str, method: &str) -> bool {
    let Some(rest) = header.trim().strip_prefix("Digest ") else {
        return false;
    };
    let p = params(rest);
    let get = |k: &str| {
        p.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let c = Challenge {
        realm: get("realm"),
        nonce: get("nonce"),
        opaque: None,
        qop: Some(get("qop")).filter(|q| !q.is_empty()),
        algorithm: Some(get("algorithm"))
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| "MD5".into()),
    };
    let nc = u32::from_str_radix(&get("nc"), 16).unwrap_or(0);
    let expected = authorization(
        &c,
        &get("username"),
        password,
        method,
        &get("uri"),
        &get("cnonce"),
        nc,
    );
    params(expected.trim_start_matches("Digest "))
        .into_iter()
        .find(|(k, _)| k == "response")
        .is_some_and(|(_, v)| v == get("response"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_7616_examples() {
        // RFC 7616, section 3.9.1 (MD5 and SHA-256, qop=auth).
        let header = r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=MD5, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#;
        let c = parse_challenge(header).unwrap();
        assert_eq!(c.qop.as_deref(), Some("auth"));
        let auth = authorization(
            &c,
            "Mufasa",
            "Circle of Life",
            "GET",
            "/dir/index.html",
            "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
            1,
        );
        assert!(
            auth.contains(r#"response="8ca523f5e9506fed4657c9700eebdbec""#),
            "{auth}"
        );
        let mut c = c;
        c.algorithm = "SHA-256".into();
        let auth = authorization(
            &c,
            "Mufasa",
            "Circle of Life",
            "GET",
            "/dir/index.html",
            "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
            1,
        );
        assert!(
            auth.contains(
                r#"response="753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1""#
            ),
            "{auth}"
        );
        assert!(verify(&auth, "Circle of Life", "GET"));
        assert!(!verify(&auth, "wrong", "GET"));
        assert!(parse_challenge("Basic realm=\"x\"").is_none());
    }
}
