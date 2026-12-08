//! HTTP Digest authentication (RFC 7616, as Bruno does it): the request
//! goes without auth; a `401` with a `Digest` challenge is answered once
//! with the credentials (MD5, SHA-256 or SHA-512-256, `-sess` too;
//! `qop=auth`, or `auth-int` — the body's hash — when the server offers
//! only that; `userhash`).

use md5::Md5;
use sha2::{Digest, Sha256, Sha512_256};

/// What the server asked for in `WWW-Authenticate: Digest …`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    /// `auth` when the server offers it, else `auth-int`.
    pub qop: Option<String>,
    /// `MD5`, `SHA-256`, `SHA-512-256`, each with `-sess` or not.
    pub algorithm: String,
    /// The user goes hashed (`userhash=true`, RFC 7616 3.4.4).
    pub userhash: bool,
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
                let offered: Vec<&str> = value.split(',').map(str::trim).collect();
                c.qop = ["auth", "auth-int"]
                    .into_iter()
                    .find(|q| offered.iter().any(|o| o.eq_ignore_ascii_case(q)))
                    .map(str::to_string)
            }
            "userhash" => c.userhash = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    (!c.nonce.is_empty()).then_some(c)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_bytes(algorithm: &str, data: &[u8]) -> String {
    let upper = algorithm.to_ascii_uppercase();
    if upper.starts_with("SHA-512-256") {
        hex(&Sha512_256::digest(data))
    } else if upper.starts_with("SHA-256") {
        hex(&Sha256::digest(data))
    } else {
        hex(&Md5::digest(data))
    }
}

fn hash(algorithm: &str, text: &str) -> String {
    hash_bytes(algorithm, text.as_bytes())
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
    authorization_for(c, user, password, method, uri, b"", cnonce, nc)
}

/// [`authorization`] for a request with `body` (`qop=auth-int` hashes it).
#[allow(clippy::too_many_arguments)]
pub fn authorization_for(
    c: &Challenge,
    user: &str,
    password: &str,
    method: &str,
    uri: &str,
    body: &[u8],
    cnonce: &str,
    nc: u32,
) -> String {
    let alg = c.algorithm.as_str();
    let mut ha1 = hash(alg, &format!("{user}:{}:{password}", c.realm));
    if alg.to_ascii_lowercase().ends_with("-sess") {
        ha1 = hash(alg, &format!("{ha1}:{}:{cnonce}", c.nonce));
    }
    let ha2 = if c.qop.as_deref() == Some("auth-int") {
        hash(alg, &format!("{method}:{uri}:{}", hash_bytes(alg, body)))
    } else {
        hash(alg, &format!("{method}:{uri}"))
    };
    let nc = format!("{nc:08x}");
    let response = match &c.qop {
        Some(qop) => hash(alg, &format!("{ha1}:{}:{nc}:{cnonce}:{qop}:{ha2}", c.nonce)),
        None => hash(alg, &format!("{ha1}:{}:{ha2}", c.nonce)),
    };
    let quote = |v: &str| v.replace('\\', "\\\\").replace('"', "\\\"");
    let shown_user = if c.userhash {
        hash(alg, &format!("{user}:{}", c.realm))
    } else {
        user.to_string()
    };
    let mut out = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm={alg}, response=\"{response}\"",
        quote(&shown_user),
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
    if c.userhash {
        out.push_str(", userhash=true");
    }
    out
}

/// The `response` of an `Authorization: Digest …` value checked against
/// the password (the test server's side).
pub fn verify(header: &str, password: &str, method: &str) -> bool {
    verify_for(header, "", password, method, b"")
}

/// [`verify`] for `user` (needed with `userhash`) and a request's `body`
/// (`auth-int`).
pub fn verify_for(header: &str, user: &str, password: &str, method: &str, body: &[u8]) -> bool {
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
        userhash: get("userhash") == "true",
    };
    let name = if c.userhash || !user.is_empty() {
        if c.userhash && get("username") != hash(&c.algorithm, &format!("{user}:{}", c.realm)) {
            return false;
        }
        user.to_string()
    } else {
        get("username")
    };
    let nc = u32::from_str_radix(&get("nc"), 16).unwrap_or(0);
    let expected = authorization_for(
        &c,
        &name,
        password,
        method,
        &get("uri"),
        body,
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

    #[test]
    fn auth_int_userhash_and_sha_512_256() {
        // Only auth-int offered: the body's hash is in A2.
        let c = parse_challenge(
            r#"Digest realm="api@example.org", qop="auth-int", algorithm=SHA-256, nonce="5TsQWLVdgBdmrQ0XsxbDODV+57QdFR34I9HAbC/RVvkK""#,
        )
        .unwrap();
        assert_eq!(c.qop.as_deref(), Some("auth-int"));
        let body = b"{\"a\":1}";
        let ha1 = hash("SHA-256", "Mufasa:api@example.org:Circle of Life");
        let ha2 = hash(
            "SHA-256",
            &format!("POST:/doe.json:{}", hex(&Sha256::digest(body))),
        );
        let expected = hash(
            "SHA-256",
            &format!("{ha1}:{}:00000001:abc:auth-int:{ha2}", c.nonce),
        );
        let auth = authorization_for(
            &c,
            "Mufasa",
            "Circle of Life",
            "POST",
            "/doe.json",
            body,
            "abc",
            1,
        );
        assert!(auth.contains(&format!("response=\"{expected}\"")), "{auth}");
        assert!(auth.contains("qop=auth-int"));
        assert!(verify_for(&auth, "", "Circle of Life", "POST", body));
        assert!(!verify_for(&auth, "", "Circle of Life", "POST", b"other"));
        // Both offered: auth.
        let both = parse_challenge(r#"Digest realm="r", qop="auth-int, auth", nonce="n""#).unwrap();
        assert_eq!(both.qop.as_deref(), Some("auth"));
        // RFC 7616 3.9.2: SHA-512-256 with userhash; the user hash given.
        let c = parse_challenge(
            r#"Digest realm="api@example.org", qop="auth", algorithm=SHA-512-256, nonce="5TsQWLVdgBdmrQ0XsxbDODV+57QdFR34I9HAbC/RVvkK", opaque="HRPCssKJSGjCrkzDg8OhwpzCiGPChXYjwrI2QmXDnsOS", charset=UTF-8, userhash=true"#,
        )
        .unwrap();
        assert!(c.userhash);
        assert_eq!(
            hash("SHA-512-256", "J\u{e4}s\u{f8}n Doe:api@example.org"),
            "793263caabb707a56211940d90411ea4a575adeccb7e360aeb624ed06ece9b0b"
        );
        let auth = authorization_for(
            &c,
            "J\u{e4}s\u{f8}n Doe",
            "Secret, or not?",
            "GET",
            "/doe.json",
            b"",
            "NTg6RKcb9boFIAS3KrFK9BGeh+iDa/sm6jUMp2wds69v",
            1,
        );
        assert!(
            auth.contains(
                "username=\"793263caabb707a56211940d90411ea4a575adeccb7e360aeb624ed06ece9b0b\""
            ),
            "{auth}"
        );
        assert!(
            auth.contains(
                "response=\"3798d4131c277846293534c3edc11bd8a5e4cdcbff78b05db9d95eeb1cec68a5\""
            ),
            "{auth}"
        );
        assert!(auth.ends_with("userhash=true"));
        assert!(verify_for(
            &auth,
            "J\u{e4}s\u{f8}n Doe",
            "Secret, or not?",
            "GET",
            b""
        ));
    }
}
