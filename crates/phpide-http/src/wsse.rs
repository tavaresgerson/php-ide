//! WSSE UsernameToken in the `X-WSSE` header, byte for byte as Bruno
//! sends it: a nonce of 16 random bytes in hex, `Created` as an ISO 8601
//! time with milliseconds, and `PasswordDigest = Base64(hex(SHA1(nonce +
//! created + password)))` — the Base64 of SHA-1's hex text, as Bruno (and
//! the WSSE servers written for PHP's `sha1()`) do, where the WS-Security
//! profile takes the Base64 of the raw hash and of the nonce.

/// `PasswordDigest` for a nonce, a time and a password.
pub fn password_digest(nonce: &str, created: &str, password: &str) -> String {
    let hash = crate::sign::sha1(format!("{nonce}{created}{password}").as_bytes());
    crate::sign::b64(crate::sign::hex(&hash).as_bytes())
}

/// The `X-WSSE` value.
pub fn header(username: &str, password: &str, nonce: &str, created: &str) -> String {
    format!(
        "UsernameToken Username=\"{username}\", PasswordDigest=\"{}\", Nonce=\"{nonce}\", Created=\"{created}\"",
        password_digest(nonce, created, password)
    )
}

/// The fields of an `X-WSSE` value (a server's side).
pub fn parse(value: &str) -> Option<Vec<(String, String)>> {
    let rest = value.trim().strip_prefix("UsernameToken")?;
    Some(
        rest.split(',')
            .filter_map(|part| {
                let (k, v) = part.split_once('=')?;
                Some((k.trim().to_string(), v.trim().trim_matches('"').to_string()))
            })
            .collect(),
    )
}

/// Whether an `X-WSSE` value proves `password` (a server's side).
pub fn verify(value: &str, username: &str, password: &str) -> bool {
    let Some(fields) = parse(value) else {
        return false;
    };
    let get = |k: &str| {
        fields
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    get("Username") == username
        && get("PasswordDigest") == password_digest(get("Nonce"), get("Created"), password)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_as_bruno_computes_it() {
        // Node: Buffer.from(crypto.createHash('sha1').update(nonce + ts +
        // password).digest('hex')).toString('base64').
        let nonce = "d36e316282959a9ed4c89851497a717f";
        let created = "2003-12-15T14:43:07.000Z";
        let sha1_hex = crate::sign::hex(&crate::sign::sha1(
            format!("{nonce}{created}taadtaadpstcsm").as_bytes(),
        ));
        assert_eq!(sha1_hex.len(), 40);
        let digest = password_digest(nonce, created, "taadtaadpstcsm");
        assert_eq!(digest, crate::sign::b64(sha1_hex.as_bytes()));
        // SHA1("abc") = a9993e36…, a FIPS 180 vector, through the same path.
        assert_eq!(
            password_digest("a", "b", "c"),
            "YTk5OTNlMzY0NzA2ODE2YWJhM2UyNTcxNzg1MGMyNmM5Y2QwZDg5ZA=="
        );
        let value = header("bob", "taadtaadpstcsm", nonce, created);
        assert!(value.starts_with("UsernameToken Username=\"bob\", PasswordDigest=\""));
        assert!(verify(&value, "bob", "taadtaadpstcsm"));
        assert!(!verify(&value, "bob", "wrong"));
    }
}
