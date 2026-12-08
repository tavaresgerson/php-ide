//! OAuth 1.0a request signing (RFC 5849), as Bruno's
//! `applyOAuth1ToRequest` does it: HMAC-SHA1/256/512, RSA-SHA1/256/512
//! (PKCS#1 v1.5, a PEM key) and PLAINTEXT; the parameters in the
//! `Authorization` header, the query or a form body; the form body's
//! fields signed; `oauth_body_hash` (draft-eaton-oauth-bodyhash) for
//! other bodies when asked; timestamp and nonce given or made.

use crate::client::WireRequest;
use crate::sign::{b64, encode_rfc3986 as enc};

/// The signing parameters, variables already replaced.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub consumer_key: String,
    pub consumer_secret: String,
    pub access_token: String,
    pub token_secret: String,
    pub callback_url: String,
    pub verifier: String,
    /// Empty: `HMAC-SHA1`.
    pub signature_method: String,
    /// The RSA key (PEM, PKCS#1 or PKCS#8), for the RSA methods.
    pub private_key: Option<String>,
    /// For an encrypted key (PKCS#8, or OpenSSL's traditional form).
    pub private_key_passphrase: Option<String>,
    /// Empty: now.
    pub timestamp: String,
    /// Empty: 32 random letters and digits.
    pub nonce: String,
    /// Empty: `1.0`.
    pub version: String,
    pub realm: String,
    /// `header` (empty), `query` or `body`.
    pub placement: String,
    pub include_body_hash: bool,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("consumer_key", &self.consumer_key)
            .field("signature_method", &self.signature_method)
            .field("placement", &self.placement)
            .finish_non_exhaustive()
    }
}

pub const METHODS: [&str; 7] = [
    "HMAC-SHA1",
    "HMAC-SHA256",
    "HMAC-SHA512",
    "RSA-SHA1",
    "RSA-SHA256",
    "RSA-SHA512",
    "PLAINTEXT",
];

/// The query's pairs, decoded; a `+` stays a `+` (RFC 5849, unlike forms).
fn query_pairs(query: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.replace('+', "%2B").as_bytes())
        .into_owned()
        .collect()
}

/// The base URL (RFC 5849 3.4.1.2): scheme and host in lower case, the
/// port only when it is not the default, the path; no query.
pub fn base_url(url: &url::Url) -> String {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!(
        "{}://{host}{port}{}",
        url.scheme().to_ascii_lowercase(),
        url.path()
    )
}

/// The signature base string (RFC 5849 3.4.1): the method, the base URL
/// and every parameter (OAuth's, the query's, the form body's), encoded
/// and sorted.
pub fn base_string(method: &str, url: &url::Url, params: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = params.iter().map(|(k, v)| (enc(k), enc(v))).collect();
    pairs.extend(
        query_pairs(url.query().unwrap_or(""))
            .iter()
            .map(|(k, v)| (enc(k), enc(v))),
    );
    pairs.sort();
    let normalized = pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    format!(
        "{}&{}&{}",
        method.to_ascii_uppercase(),
        enc(&base_url(url)),
        enc(&normalized)
    )
}

/// The RSA key of PEM text, decrypted with the passphrase when it is
/// encrypted (as the client certificates' keys, [`crate::tls`]).
fn rsa_key(pem: &str, passphrase: Option<&str>) -> Result<rsa::PrivateKey, String> {
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::pkcs8::DecodePrivateKey;
    use rustls::pki_types::PrivateKeyDer;
    let der = crate::tls::decode_private_key(pem.trim(), passphrase)
        .map_err(|e| format!("the private key: {}", e.describe()))?;
    let not_rsa = |e: String| format!("the private key is not an RSA key ({e})");
    match der {
        PrivateKeyDer::Pkcs8(k) => rsa::PrivateKey::from_pkcs8_der(k.secret_pkcs8_der())
            .map_err(|e| not_rsa(e.to_string())),
        PrivateKeyDer::Pkcs1(k) => rsa::PrivateKey::from_pkcs1_der(k.secret_pkcs1_der())
            .map_err(|e| not_rsa(e.to_string())),
        _ => Err("the private key is not an RSA key".into()),
    }
}

/// The signature of `base` with `method`.
pub fn signature(
    method: &str,
    base: &str,
    consumer_secret: &str,
    token_secret: &str,
    private_key: Option<&str>,
    passphrase: Option<&str>,
) -> Result<String, String> {
    use rsa::signature::{SignatureEncoding, Signer};
    let key = format!("{}&{}", enc(consumer_secret), enc(token_secret));
    let data = base.as_bytes();
    Ok(match method {
        "PLAINTEXT" => key,
        "HMAC-SHA1" => b64(&crate::sign::hmac_sha1(key.as_bytes(), data)),
        "HMAC-SHA256" => b64(&crate::sign::hmac_sha256(key.as_bytes(), data)),
        "HMAC-SHA512" => b64(&crate::sign::hmac_sha512(key.as_bytes(), data)),
        "RSA-SHA1" | "RSA-SHA256" | "RSA-SHA512" => {
            let pem = private_key
                .filter(|k| !k.trim().is_empty())
                .ok_or_else(|| format!("{method} needs a private key"))?;
            let key = rsa_key(pem, passphrase)?;
            let bytes = match method {
                "RSA-SHA1" => rsa::pkcs1v15::SigningKey::<sha1::Sha1>::new(key)
                    .try_sign(data)
                    .map(|s| s.to_vec()),
                "RSA-SHA256" => rsa::pkcs1v15::SigningKey::<sha2::Sha256>::new(key)
                    .try_sign(data)
                    .map(|s| s.to_vec()),
                _ => rsa::pkcs1v15::SigningKey::<sha2::Sha512>::new(key)
                    .try_sign(data)
                    .map(|s| s.to_vec()),
            }
            .map_err(|e| format!("{method}: {e}"))?;
            b64(&bytes)
        }
        other => return Err(format!("unknown signature method {other}")),
    })
}

/// `oauth_body_hash`: the body's hash with the method's algorithm.
pub fn body_hash(method: &str, body: &[u8]) -> String {
    b64(&if method.ends_with("SHA512") {
        crate::sign::sha512(body)
    } else if method.ends_with("SHA256") {
        crate::sign::sha256(body)
    } else {
        crate::sign::sha1(body)
    })
}

fn is_form(wire: &WireRequest) -> bool {
    wire.header("content-type").is_some_and(|ct| {
        ct.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/x-www-form-urlencoded")
    })
}

/// The OAuth parameters of `wire`, signature last, in Bruno's order.
pub fn parameters(config: &Config, wire: &WireRequest) -> Result<Vec<(String, String)>, String> {
    let method = match config.signature_method.trim() {
        "" => "HMAC-SHA1".to_string(),
        m => m.to_ascii_uppercase(),
    };
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("unknown signature method {method}"));
    }
    let url = url::Url::parse(&wire.url).map_err(|e| format!("invalid URL: {e}"))?;
    let placement = config.placement.trim();
    let form = is_form(wire);
    let has_body = !matches!(wire.method.as_str(), "GET" | "HEAD");
    let mut oauth: Vec<(String, String)> = vec![
        ("oauth_consumer_key".into(), config.consumer_key.clone()),
        (
            "oauth_nonce".into(),
            if config.nonce.is_empty() {
                crate::vars::random_string(32, false)
            } else {
                config.nonce.clone()
            },
        ),
        ("oauth_signature_method".into(), method.clone()),
        (
            "oauth_timestamp".into(),
            if config.timestamp.is_empty() {
                crate::sign::now().0.to_string()
            } else {
                config.timestamp.clone()
            },
        ),
        (
            "oauth_version".into(),
            if config.version.is_empty() {
                "1.0".into()
            } else {
                config.version.clone()
            },
        ),
    ];
    if !config.access_token.is_empty() {
        oauth.push(("oauth_token".into(), config.access_token.clone()));
    }
    if !config.callback_url.is_empty() {
        oauth.push(("oauth_callback".into(), config.callback_url.clone()));
    }
    if !config.verifier.is_empty() {
        oauth.push(("oauth_verifier".into(), config.verifier.clone()));
    }
    // The form body's fields are signed (RFC 5849 3.4.1.3.1); with the
    // parameters going in the body, even for GET and HEAD.
    let mut body_params = Vec::new();
    if (placement == "body" || has_body) && form && !wire.body.is_empty() {
        for (k, v) in url::form_urlencoded::parse(&wire.body) {
            if k.starts_with("oauth_") {
                oauth.push((k.into_owned(), v.into_owned()));
            } else {
                body_params.push((k.into_owned(), v.into_owned()));
            }
        }
    }
    // Never for a form body (draft-eaton-oauth-bodyhash 3.2).
    if config.include_body_hash && !form {
        oauth.push(("oauth_body_hash".into(), body_hash(&method, &wire.body)));
    }
    let mut all = oauth.clone();
    all.extend(body_params);
    let base = base_string(&wire.method, &url, &all);
    let signature = signature(
        &method,
        &base,
        &config.consumer_secret,
        if config.access_token.is_empty() {
            ""
        } else {
            &config.token_secret
        },
        config.private_key.as_deref(),
        config.private_key_passphrase.as_deref(),
    )?;
    oauth.push(("oauth_signature".into(), signature));
    Ok(oauth)
}

/// `OAuth realm="…", oauth_…="…"` (names sorted, values encoded).
pub fn header(realm: &str, params: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = params
        .iter()
        .filter(|(k, _)| k.starts_with("oauth_"))
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = String::from("OAuth ");
    if !realm.is_empty() {
        out.push_str(&format!(
            "realm=\"{}\", ",
            realm.replace('\\', "\\\\").replace('"', "\\\"")
        ));
    }
    out.push_str(
        &sorted
            .iter()
            .map(|(k, v)| format!("{}=\"{}\"", enc(k), enc(v)))
            .collect::<Vec<_>>()
            .join(", "),
    );
    out
}

/// URLSearchParams' `set`: the first pair with the name takes the value,
/// the others go; a new name goes at the end.
fn set_pair(pairs: &mut Vec<(String, String)>, name: &str, value: &str) {
    match pairs.iter().position(|(k, _)| k == name) {
        Some(i) => {
            pairs[i].1 = value.to_string();
            let mut seen = false;
            pairs.retain(|(k, _)| {
                if k != name {
                    return true;
                }
                let keep = !seen;
                seen = true;
                keep
            });
        }
        None => pairs.push((name.to_string(), value.to_string())),
    }
}

/// Signs `wire` in place, the parameters where `config.placement` says.
pub fn apply(config: &Config, wire: &mut WireRequest) -> Result<(), String> {
    let params = parameters(config, wire)?;
    match config.placement.trim() {
        "" | "header" => wire.set_header("Authorization", header(&config.realm, &params)),
        "query" => {
            let mut url = url::Url::parse(&wire.url).map_err(|e| format!("invalid URL: {e}"))?;
            let mut pairs = query_pairs(url.query().unwrap_or(""));
            for (k, v) in params.iter().filter(|(_, v)| !v.is_empty()) {
                set_pair(&mut pairs, k, v);
            }
            let query = pairs
                .iter()
                .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
                .collect::<Vec<_>>()
                .join("&");
            url.set_query(Some(&query));
            wire.url = url.to_string();
        }
        "body" => {
            let form = is_form(wire);
            let mut pairs: Vec<(String, String)> = if form {
                url::form_urlencoded::parse(&wire.body)
                    .into_owned()
                    .collect()
            } else {
                Vec::new()
            };
            for (k, v) in &params {
                set_pair(&mut pairs, k, v);
            }
            let mut body = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in &pairs {
                body.append_pair(k, v);
            }
            wire.body = body.finish().into_bytes();
            if !form {
                wire.set_header("Content-Type", "application/x-www-form-urlencoded");
            }
        }
        other => return Err(format!("unknown placement {other}")),
    }
    Ok(())
}

/// What a server does: the request's OAuth parameters (header, query or
/// form body) checked against the secrets (HMAC and PLAINTEXT methods).
pub fn verify(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    consumer_secret: &str,
    token_secret: &str,
) -> Result<Vec<(String, String)>, String> {
    let url = url::Url::parse(url).map_err(|e| e.to_string())?;
    let mut oauth: Vec<(String, String)> = Vec::new();
    if let Some(value) = crate::client::header(headers, "authorization")
        .and_then(|v| v.trim().strip_prefix("OAuth "))
    {
        for part in value.split(',') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            let v = v.trim().trim_matches('"');
            let decode = |s: &str| {
                percent_encoding::percent_decode_str(s)
                    .decode_utf8_lossy()
                    .into_owned()
            };
            if k != "realm" {
                oauth.push((decode(k), decode(v)));
            }
        }
    }
    let form = crate::client::header(headers, "content-type")
        .is_some_and(|ct| ct.starts_with("application/x-www-form-urlencoded"));
    let mut params = oauth.clone();
    if form {
        params.extend(url::form_urlencoded::parse(body).into_owned());
    }
    // Query parameters are signed from the URL itself.
    let mut all: Vec<(String, String)> = params
        .iter()
        .filter(|(k, _)| k != "oauth_signature")
        .cloned()
        .collect();
    let mut sent: Vec<(String, String)> = params.clone();
    sent.extend(query_pairs(url.query().unwrap_or("")));
    let signature = sent
        .iter()
        .find(|(k, _)| k == "oauth_signature")
        .map(|(_, v)| v.clone())
        .ok_or("no oauth_signature")?;
    let sig_method = sent
        .iter()
        .find(|(k, _)| k == "oauth_signature_method")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    // The query without the signature.
    let mut unsigned = url.clone();
    let query: Vec<(String, String)> = query_pairs(url.query().unwrap_or(""))
        .into_iter()
        .filter(|(k, _)| k != "oauth_signature")
        .collect();
    if query.is_empty() {
        unsigned.set_query(None);
    } else {
        unsigned.set_query(Some(
            &query
                .iter()
                .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
                .collect::<Vec<_>>()
                .join("&"),
        ));
    }
    all.retain(|(k, _)| k != "oauth_signature");
    let base = base_string(method, &unsigned, &all);
    let expected = self::signature(
        &sig_method,
        &base,
        consumer_secret,
        token_secret,
        None,
        None,
    )?;
    if expected == signature {
        Ok(sent)
    } else {
        Err(format!("bad signature for {base}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_5849_base_string() {
        // RFC 5849 3.4.1.1 (its parameters, without oauth_version).
        let url =
            url::Url::parse("http://example.com/request?b5=%3D%253D&a3=a&c%40=&a2=r%20b").unwrap();
        let mut params: Vec<(String, String)> = [
            ("oauth_consumer_key", "9djdj82h48djs9d2"),
            ("oauth_token", "kkk9d7dh3k39sjv7"),
            ("oauth_signature_method", "HMAC-SHA1"),
            ("oauth_timestamp", "137131201"),
            ("oauth_nonce", "7d8f3e4a"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        params.extend(url::form_urlencoded::parse(b"c2&a3=2+q").into_owned());
        assert_eq!(
            base_string("POST", &url, &params),
            "POST&http%3A%2F%2Fexample.com%2Frequest&a2%3Dr%2520b%26a3%3D2%2520q%26a3%3Da%26b5%3D%253D%25253D%26c%2540%3D%26c2%3D%26oauth_consumer_key%3D9djdj82h48djs9d2%26oauth_nonce%3D7d8f3e4a%26oauth_signature_method%3DHMAC-SHA1%26oauth_timestamp%3D137131201%26oauth_token%3Dkkk9d7dh3k39sjv7"
        );
        // 3.4.1.2: scheme and host in lower case, the default port out.
        assert_eq!(
            base_url(&url::Url::parse("HTTP://EXAMPLE.COM:80/r%20v/X?id=123").unwrap()),
            "http://example.com/r%20v/X"
        );
        assert_eq!(
            base_url(&url::Url::parse("https://www.example.net:8080/?q=1").unwrap()),
            "https://www.example.net:8080/"
        );
    }

    fn twitter() -> (Config, WireRequest) {
        let config = Config {
            consumer_key: "xvz1evFS4wEEPTGEFPHBog".into(),
            consumer_secret: "kAcSOqF21Fu85e7zjz7ZN2U4ZRhfV3WpwPAoE3Z7kBw".into(),
            access_token: "370773112-GmHxMAgYyLbNEtIKZeRNFsMKPR9EyMZeS9weJAEb".into(),
            token_secret: "LswwdoUaIvS8ltyTt5jkRh4J50vUPVVHtR2YPi5kE".into(),
            nonce: "kYjzVBB8Y0ZFabxSWbWovY3uYSQ2pTgmZeNu2VS4cg".into(),
            timestamp: "1318622958".into(),
            ..Config::default()
        };
        let mut wire = WireRequest::new(
            "POST",
            "https://api.twitter.com/1.1/statuses/update.json?include_entities=true",
        );
        wire.set_header("Content-Type", "application/x-www-form-urlencoded");
        wire.body = b"status=Hello%20Ladies%20%2b%20Gentlemen%2c%20a%20signed%20OAuth%20request%21"
            .to_vec();
        (config, wire)
    }

    #[test]
    fn twitters_example() {
        // Twitter's "Creating a signature" (HMAC-SHA1).
        let (config, mut wire) = twitter();
        apply(&config, &mut wire).unwrap();
        let auth = wire.header("authorization").unwrap();
        assert!(
            auth.contains("oauth_signature=\"hCtSmYh%2BiHYCEqBWrE7C7hYmtUk%3D\""),
            "{auth}"
        );
        assert!(
            auth.starts_with("OAuth oauth_consumer_key=\"xvz1evFS4wEEPTGEFPHBog\", oauth_nonce=")
        );
        let checked = verify(
            &wire.method,
            &wire.url,
            &wire.headers,
            &wire.body,
            &config.consumer_secret,
            &config.token_secret,
        );
        assert!(checked.is_ok(), "{checked:?}");
    }

    #[test]
    fn placements_methods_and_body_hash() {
        let (mut config, wire) = twitter();
        for method in ["HMAC-SHA256", "HMAC-SHA512", "PLAINTEXT"] {
            for placement in ["header", "query", "body"] {
                config.signature_method = method.into();
                config.placement = placement.into();
                config.realm = "Photos".into();
                let mut w = wire.clone();
                apply(&config, &mut w).unwrap();
                let checked = verify(
                    &w.method,
                    &w.url,
                    &w.headers,
                    &w.body,
                    &config.consumer_secret,
                    &config.token_secret,
                );
                assert!(checked.is_ok(), "{method} {placement}: {checked:?} {w:?}");
                match placement {
                    "query" => assert!(w.url.contains("oauth_signature=")),
                    "body" => {
                        assert!(String::from_utf8_lossy(&w.body).contains("oauth_signature="))
                    }
                    _ => assert!(w
                        .header("authorization")
                        .unwrap()
                        .starts_with("OAuth realm=\"Photos\", ")),
                }
            }
        }
        // PLAINTEXT: the key itself.
        config.signature_method = "PLAINTEXT".into();
        config.placement = String::new();
        let params = parameters(&config, &wire).unwrap();
        assert_eq!(
            params.last().unwrap().1,
            "kAcSOqF21Fu85e7zjz7ZN2U4ZRhfV3WpwPAoE3Z7kBw&LswwdoUaIvS8ltyTt5jkRh4J50vUPVVHtR2YPi5kE"
        );
        // A JSON body: its hash, never for a form.
        config.signature_method = "HMAC-SHA256".into();
        config.include_body_hash = true;
        let mut json = WireRequest::new("POST", "http://h.test/x");
        json.set_header("Content-Type", "application/json");
        json.body = b"{\"a\":1}".to_vec();
        let params = parameters(&config, &json).unwrap();
        let hash = params.iter().find(|(k, _)| k == "oauth_body_hash").unwrap();
        assert_eq!(hash.1, b64(&crate::sign::sha256(b"{\"a\":1}")));
        assert!(!parameters(&config, &wire)
            .unwrap()
            .iter()
            .any(|(k, _)| k == "oauth_body_hash"));
        // Body placement with a JSON body: the body becomes the form.
        config.placement = "body".into();
        let mut w = json.clone();
        apply(&config, &mut w).unwrap();
        assert_eq!(
            w.header("content-type"),
            Some("application/x-www-form-urlencoded")
        );
        assert!(String::from_utf8_lossy(&w.body).starts_with("oauth_consumer_key="));
        config.signature_method = "RSA-SHA1".into();
        assert!(parameters(&config, &json)
            .unwrap_err()
            .contains("private key"));
    }

    /// The TLS tests' client key (RSA, PKCS#8).
    pub(crate) const TEST_RSA_KEY: &str = include_str!("../tests/fixtures/tls/client-key.pem");

    #[test]
    fn rsa_signatures_verify_with_the_public_key() {
        use rsa::signature::Verifier;
        let key = rsa_key(TEST_RSA_KEY, None).unwrap();
        let public = rsa::PublicKey::from(&key);
        let base = "GET&http%3A%2F%2Fh.test%2F&oauth_consumer_key%3Dk";
        for method in ["RSA-SHA1", "RSA-SHA256", "RSA-SHA512"] {
            let sig = signature(method, base, "", "", Some(TEST_RSA_KEY), None).unwrap();
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&sig)
                .unwrap();
            let sig = rsa::pkcs1v15::Signature::try_from(bytes.as_slice()).unwrap();
            let ok = match method {
                "RSA-SHA1" => rsa::pkcs1v15::VerifyingKey::<sha1::Sha1>::new(public.clone())
                    .verify(base.as_bytes(), &sig),
                "RSA-SHA256" => rsa::pkcs1v15::VerifyingKey::<sha2::Sha256>::new(public.clone())
                    .verify(base.as_bytes(), &sig),
                _ => rsa::pkcs1v15::VerifyingKey::<sha2::Sha512>::new(public.clone())
                    .verify(base.as_bytes(), &sig),
            };
            assert!(ok.is_ok(), "{method}");
        }
        assert!(signature("RSA-SHA1", base, "", "", Some("not a key"), None).is_err());
    }

    /// The same key encrypted (PKCS#8 with PBES2, and OpenSSL's
    /// traditional form): with the passphrase, the same signatures.
    #[test]
    fn rsa_keys_protected_by_a_passphrase() {
        let dir = crate::testing::net::tls_dir();
        let plain = signature("RSA-SHA256", "base", "", "", Some(TEST_RSA_KEY), None).unwrap();
        for file in ["client-key-pkcs8-enc.pem", "client-key-legacy.pem"] {
            let pem = std::fs::read_to_string(dir.join(file)).unwrap();
            let pass = Some(crate::testing::net::PASSPHRASE);
            assert_eq!(
                signature("RSA-SHA256", "base", "", "", Some(&pem), pass).unwrap(),
                plain,
                "{file}"
            );
            let e = signature("RSA-SHA256", "base", "", "", Some(&pem), None).unwrap_err();
            assert!(e.contains("passphrase"), "{e}");
            let e = signature("RSA-SHA256", "base", "", "", Some(&pem), Some("wrong")).unwrap_err();
            assert!(e.contains("not right"), "{e}");
        }
    }
}
