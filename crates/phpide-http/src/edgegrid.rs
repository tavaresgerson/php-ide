//! Akamai EdgeGrid (EG1-HMAC-SHA256), as Akamai's own libraries and
//! Bruno sign: the method, scheme, host (the base URL's, when there is
//! one), path and query, the headers to sign (`name:value`, the value
//! trimmed and its spaces collapsed), the SHA-256 of a POST body (up to
//! the maximum size) and the header itself, joined by tabs; the key is
//! `Base64(HMAC-SHA256(client secret, timestamp))`.

use crate::client::WireRequest;
use crate::sign::{b64, hmac_sha256, sha256};

/// Akamai's default for the bytes of a body that are hashed.
pub const MAX_BODY_SIZE: usize = 131_072;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub access_token: String,
    pub client_token: String,
    pub client_secret: String,
    /// Empty: a random UUID.
    pub nonce: String,
    /// `20140321T19:34:21+0000`; empty: now.
    pub timestamp: String,
    pub base_url: String,
    pub headers_to_sign: String,
    pub max_body_size: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("client_token", &self.client_token)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// EdgeGrid's time: `YYYYMMDDTHH:MM:SS+0000`, in UTC.
pub fn timestamp(seconds: u64) -> String {
    let iso = crate::vars::iso_time(seconds, 0);
    format!(
        "{}{}{}T{}+0000",
        &iso[0..4],
        &iso[5..7],
        &iso[8..10],
        &iso[11..19]
    )
}

fn present(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && s != "undefined"
}

/// `name:value` of each header to sign the request has, in the order of
/// the list, joined by tabs.
fn canonical_headers(list: &str, headers: &[(String, String)]) -> String {
    if !present(list) {
        return String::new();
    }
    list.split(',')
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .filter_map(|name| {
            let value = crate::client::header(headers, &name)?;
            Some(format!(
                "{name}:{}",
                value.split_whitespace().collect::<Vec<_>>().join(" ")
            ))
        })
        .collect::<Vec<_>>()
        .join("\t")
}

/// The `Authorization` value for `wire`.
pub fn authorization(config: &Config, wire: &WireRequest) -> Result<String, String> {
    for (value, name) in [
        (&config.access_token, "access token"),
        (&config.client_token, "client token"),
        (&config.client_secret, "client secret"),
    ] {
        if !present(value) {
            return Err(format!("the {name} is required"));
        }
    }
    let nonce = if present(&config.nonce) {
        config.nonce.clone()
    } else {
        crate::vars::uuid_v4()
    };
    let timestamp = if present(&config.timestamp) {
        config.timestamp.clone()
    } else {
        timestamp(crate::sign::now().0)
    };
    let max_body = config
        .max_body_size
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .unwrap_or(MAX_BODY_SIZE);
    let url = url::Url::parse(&wire.url).map_err(|e| format!("invalid URL: {e}"))?;
    // The base URL's scheme and host, the request's path and query.
    let (scheme, host) = if present(&config.base_url) {
        let base = config.base_url.trim();
        let base = if base.contains("://") {
            base.to_string()
        } else {
            format!("{}://{base}", url.scheme())
        };
        let base = url::Url::parse(&base).map_err(|e| format!("invalid base URL: {e}"))?;
        (base.scheme().to_string(), crate::sign::host_header(&base))
    } else {
        (url.scheme().to_string(), crate::sign::host_header(&url))
    };
    let mut path = url.path().to_string();
    if let Some(q) = url.query().filter(|q| !q.is_empty()) {
        path.push('?');
        path.push_str(q);
    }
    let auth = format!(
        "EG1-HMAC-SHA256 client_token={};access_token={};timestamp={timestamp};nonce={nonce};",
        config.client_token, config.access_token
    );
    // Only a POST body is hashed, up to the maximum size.
    let content_hash = if wire.method.eq_ignore_ascii_case("POST") && !wire.body.is_empty() {
        b64(&sha256(&wire.body[..wire.body.len().min(max_body)]))
    } else {
        String::new()
    };
    let data = [
        wire.method.to_ascii_uppercase(),
        scheme,
        host,
        path,
        canonical_headers(&config.headers_to_sign, &wire.headers),
        content_hash,
        auth.clone(),
    ]
    .join("\t");
    let key = b64(&hmac_sha256(
        config.client_secret.as_bytes(),
        timestamp.as_bytes(),
    ));
    let signature = b64(&hmac_sha256(key.as_bytes(), data.as_bytes()));
    Ok(format!("{auth}signature={signature}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Akamai's test data (AkamaiOPEN-edgegrid-node, `test_data.json`;
    /// the same values in every EdgeGrid library and in Bruno's tests).
    fn creds() -> Config {
        Config {
            client_token: "akab-client-token-xxx-xxxxxxxxxxxxxxxx".into(),
            access_token: "akab-access-token-xxx-xxxxxxxxxxxxxxxx".into(),
            client_secret: "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx=".into(),
            nonce: "nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx".into(),
            timestamp: "20140321T19:34:21+0000".into(),
            ..Config::default()
        }
    }

    const HOST: &str = "https://akaa-baseurl-xxxxxxxxxxx-xxxxxxxxxxxxx.luna.akamaiapis.net";

    fn signature(
        config: &Config,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> String {
        let mut wire = WireRequest::new(method, &format!("{HOST}{path}"));
        wire.headers = headers
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        wire.body = body.as_bytes().to_vec();
        let value = authorization(config, &wire).unwrap();
        value.split("signature=").nth(1).unwrap().to_string()
    }

    #[test]
    fn akamais_test_data() {
        let c = creds();
        assert_eq!(
            signature(&c, "GET", "/", &[], ""),
            "tL+y4hxyHxgWVD30X3pWnGKHcPzmrIF+LThiAOhMxYU="
        );
        assert_eq!(
            signature(&c, "GET", "/testapi/v1/t1?p1=1&p2=2", &[], ""),
            "hKDH1UlnQySSHjvIcZpDMbQHihTQ0XyVAKZaApabdeA="
        );
        assert_eq!(
            signature(
                &c,
                "POST",
                "/testapi/v1/t3",
                &[],
                "datadatadatadatadatadatadatadata"
            ),
            "hXm4iCxtpN22m4cbZb4lVLW5rhX8Ca82vCFqXzSTPe4="
        );
        assert_eq!(
            signature(&c, "POST", "/testapi/v1/t6", &[], ""),
            "1gEDxeQGD5GovIkJJGcBaKnZ+VaPtrc4qBUHixjsPCQ="
        );
        assert_eq!(
            signature(
                &c,
                "PUT",
                "/testapi/v1/t6",
                &[],
                "PPPPPPPPPPPPPPPPPPPPPPPPPPPPPPP"
            ),
            "GNBWEYSEWOLtu+7dD52da2C39aX/Jchpon3K/AmBqBU="
        );
        let h = Config {
            headers_to_sign: "X-Test1,X-Test2,X-Test3".into(),
            max_body_size: "2048".into(),
            ..creds()
        };
        assert_eq!(
            signature(
                &h,
                "GET",
                "/testapi/v1/t4",
                &[("X-Test1", "test-simple-header")],
                ""
            ),
            "8F9AybcRw+PLxnvT+H0JRkjROrrUgsxJTnRXMzqvcwY="
        );
        assert_eq!(
            signature(
                &h,
                "GET",
                "/testapi/v1/t4",
                &[("X-Test1", "\"     test-header-with-spaces     \"")],
                ""
            ),
            "ucq2AbjCNtobHfCTuS38fdkl5UDdWHZhQX46fYR8CqI="
        );
        assert_eq!(
            signature(
                &h,
                "GET",
                "/testapi/v1/t4",
                &[("X-Test1", "     first-thing      second-thing")],
                ""
            ),
            "WtnneL539UadAAOJwnsXvPqT4Kt6z7HMgBEwAFpt3+c="
        );
        assert_eq!(
            signature(
                &h,
                "GET",
                "/testapi/v1/t4",
                &[("X-Test2", "t2"), ("X-Test1", "t1"), ("X-Test3", "t3")],
                ""
            ),
            "Wus73Nx8jOYM+kkBFF2q8D1EATRIMr0WLWwpLBgkBqY="
        );
        assert_eq!(
            signature(
                &h,
                "GET",
                "/testapi/v1/t5",
                &[
                    ("X-Test2", "t2"),
                    ("X-Test1", "t1"),
                    ("X-Test3", "t3"),
                    ("X-Extra", "this won't be included")
                ],
                ""
            ),
            "Knd/jc0A5Ghhizjayr0AUUvl2MZjBpS3FDSzvtq4Ixc="
        );
    }

    #[test]
    fn base_url_body_size_and_defaults() {
        // The base URL's host is signed (httpie-edgegrid's test_localhost).
        let real = "https://realhost-xxxxxxxx.luna.akamaiapis.net";
        let via_base = Config {
            base_url: real.into(),
            ..creds()
        };
        let mut local = WireRequest::new(
            "GET",
            "http://localhost/identity-management/v3/user-profile?q=1",
        );
        let mut direct = WireRequest::new(
            "GET",
            &format!("{real}/identity-management/v3/user-profile?q=1"),
        );
        assert_eq!(
            authorization(&via_base, &local).unwrap(),
            authorization(&creds(), &direct).unwrap()
        );
        // A base URL without a scheme takes the request's.
        let port = Config {
            base_url: "localhost:6000".into(),
            ..creds()
        };
        local.url = "http://localhost:9999/path".into();
        direct.url = "http://localhost:6000/path".into();
        assert_eq!(
            authorization(&port, &local).unwrap(),
            authorization(&creds(), &direct).unwrap()
        );
        // Beyond the maximum size the body does not count.
        let small = Config {
            max_body_size: "16".into(),
            ..creds()
        };
        let mut a = WireRequest::new("POST", &format!("{HOST}/x"));
        a.body = format!("{}AAAAAAAA", "d".repeat(16)).into_bytes();
        let mut b = a.clone();
        b.body = format!("{}BBBBBBBB", "d".repeat(16)).into_bytes();
        assert_eq!(
            authorization(&small, &a).unwrap(),
            authorization(&small, &b).unwrap()
        );
        assert_ne!(
            authorization(&creds(), &a).unwrap(),
            authorization(&creds(), &b).unwrap()
        );
        // Nonce and timestamp made when empty.
        let fresh = Config {
            nonce: String::new(),
            timestamp: String::new(),
            ..creds()
        };
        let value = authorization(&fresh, &a).unwrap();
        let ts = value
            .split("timestamp=")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        assert_eq!(ts.len(), "20140321T19:34:21+0000".len());
        assert!(ts.ends_with("+0000") && ts.as_bytes()[8] == b'T');
        let nonce = value
            .split("nonce=")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        assert_eq!(nonce.len(), 36);
        assert_eq!(timestamp(1_395_430_461), "20140321T19:34:21+0000");
        assert!(authorization(&Config::default(), &a)
            .unwrap_err()
            .contains("access token"));
    }
}
