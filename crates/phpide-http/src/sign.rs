//! The auth modes that sign the request or answer a challenge, besides
//! Digest and OAuth 2 (L-25): what [`crate::prepare`] does for them once
//! the request is ready to go (URL, headers and body final), and the
//! hashes and encodings they share.
//!
//! - WSSE, OAuth 1.0a, AWS Signature v4 and Akamai EdgeGrid sign here.
//! - NTLM is a handshake on one connection: the transport does it with the
//!   credentials prepared here ([`crate::client::Options::ntlm`]).

use std::path::Path;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Digest;

use crate::client::WireRequest;
use crate::model::{Auth, AuthMode};
use crate::vars::Vars;

/// HMAC with any of the hashes the modes use.
macro_rules! hmac_fn {
    ($name:ident, $hash:ty) => {
        pub(crate) fn $name(key: &[u8], data: &[u8]) -> Vec<u8> {
            let mut mac = <Hmac<$hash> as KeyInit>::new_from_slice(key)
                .expect("HMAC takes a key of any length");
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
    };
}

hmac_fn!(hmac_md5, md5::Md5);
hmac_fn!(hmac_sha1, sha1::Sha1);
hmac_fn!(hmac_sha256, sha2::Sha256);
hmac_fn!(hmac_sha512, sha2::Sha512);

pub(crate) fn sha1(data: &[u8]) -> Vec<u8> {
    sha1::Sha1::digest(data).to_vec()
}

pub(crate) fn sha256(data: &[u8]) -> Vec<u8> {
    sha2::Sha256::digest(data).to_vec()
}

pub(crate) fn sha512(data: &[u8]) -> Vec<u8> {
    sha2::Sha512::digest(data).to_vec()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// RFC 3986 percent-encoding: everything but `A-Z a-z 0-9 - . _ ~`
/// (JavaScript's `encodeURIComponent` plus `!'()*`).
pub(crate) fn encode_rfc3986(text: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(text, SET).to_string()
}

/// Seconds and milliseconds since 1970.
pub(crate) fn now() -> (u64, u32) {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_secs(), d.subsec_millis())
}

/// `20150830T123600Z` (AWS) for a time in seconds.
pub(crate) fn compact_utc(seconds: u64) -> String {
    let iso = crate::vars::iso_time(seconds, 0);
    // 2015-08-30T12:36:00.000Z
    format!(
        "{}{}{}T{}{}{}Z",
        &iso[0..4],
        &iso[5..7],
        &iso[8..10],
        &iso[11..13],
        &iso[14..16],
        &iso[17..19]
    )
}

/// The `Host` header the transport sends for `url`.
pub(crate) fn host_header(url: &url::Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// What the signing modes need besides the request.
pub struct Signing<'a> {
    pub vars: &'a Vars,
    /// The collection's folder (OAuth 1's key file is relative to it).
    pub root: &'a Path,
}

/// What [`apply`] leaves for the transport (and Copy as cURL).
#[derive(Debug, Default)]
pub struct Signed {
    /// NTLM: the credentials the transport answers the challenge with.
    pub ntlm: Option<crate::ntlm::Credentials>,
    /// AWS v4: the keys (resolved) and the scope it was signed with.
    pub aws: Option<crate::aws::Config>,
}

/// Signs `wire` with `auth` (its mode one of WSSE, OAuth 1, AWS v4,
/// EdgeGrid); for NTLM, the credentials the transport answers the
/// server's challenge with. Every field's variables are replaced first.
/// AWS without keys nor profile takes the SDKs' default chain (the
/// environment, `AWS_PROFILE`, the container, the instance); without any,
/// the request goes unsigned, with a warning (as Bruno); what cannot be
/// signed otherwise is an error.
pub fn apply(
    auth: &Auth,
    signing: &Signing,
    wire: &mut WireRequest,
    warnings: &mut Vec<String>,
) -> Result<Signed, String> {
    let i = |s: &str| signing.vars.interpolate(s);
    match auth.mode {
        AuthMode::Wsse => {
            let c = auth.wsse.clone().unwrap_or_default();
            let (secs, millis) = now();
            let created = crate::vars::iso_time(secs, millis);
            let nonce = hex(&crate::vars::random_bytes::<16>());
            let value = crate::wsse::header(&i(&c.username), &i(&c.password), &nonce, &created);
            wire.set_header("X-WSSE", value);
        }
        AuthMode::OAuth1 => {
            let o = auth.oauth1.clone().unwrap_or_default();
            let config = crate::oauth1::Config {
                consumer_key: i(&o.consumer_key),
                consumer_secret: i(&o.consumer_secret),
                access_token: i(&o.access_token),
                token_secret: i(&o.token_secret),
                callback_url: i(&o.callback_url),
                verifier: i(&o.verifier),
                signature_method: i(&o.signature_method),
                private_key: if o.private_key.is_empty() {
                    None
                } else if o.private_key_file {
                    let path = crate::prepare::resolve_file(signing.root, &i(&o.private_key));
                    Some(std::fs::read_to_string(&path).map_err(|e| {
                        format!("OAuth 1: could not read the key {}: {e}", path.display())
                    })?)
                } else {
                    Some(i(&o.private_key).replace("\\n", "\n"))
                },
                private_key_passphrase: Some(i(&o.private_key_passphrase))
                    .filter(|p| !p.is_empty()),
                timestamp: i(&o.timestamp),
                nonce: i(&o.nonce),
                version: i(&o.version),
                realm: i(&o.realm),
                placement: i(&o.placement),
                include_body_hash: o.include_body_hash,
            };
            crate::oauth1::apply(&config, wire).map_err(|e| format!("OAuth 1: {e}"))?;
        }
        AuthMode::AwsV4 => {
            let a = auth.awsv4.clone().unwrap_or_default();
            let mut config = crate::aws::Config {
                access_key_id: i(&a.access_key_id),
                secret_access_key: i(&a.secret_access_key),
                session_token: i(&a.session_token),
                service: i(&a.service),
                region: i(&a.region),
            };
            let profile = i(&a.profile_name);
            let no_keys = config.access_key_id.trim().is_empty()
                && config.secret_access_key.trim().is_empty();
            let found = if !profile.trim().is_empty() {
                Some(crate::aws::profile(profile.trim()).map_err(|e| format!("AWS: {e}"))?)
            } else if no_keys {
                crate::aws::default_chain().map_err(|e| format!("AWS: {e}"))?
            } else {
                None
            };
            if let Some(found) = found {
                config.access_key_id = found.access_key_id;
                config.secret_access_key = found.secret_access_key;
                config.session_token = found.session_token;
                if config.region.trim().is_empty() {
                    config.region = found.region;
                }
            }
            if config.access_key_id.trim().is_empty() || config.secret_access_key.trim().is_empty()
            {
                warnings.push(
                    "AWS Signature v4: no access key ID or secret access key, the request goes \
                     unsigned"
                        .into(),
                );
            } else {
                crate::aws::sign(&config, wire, None)
                    .map_err(|e| format!("AWS Signature v4: {e}"))?;
                return Ok(Signed {
                    aws: Some(config),
                    ..Signed::default()
                });
            }
        }
        AuthMode::EdgeGrid => {
            let g = auth.edgegrid.clone().unwrap_or_default();
            let config = crate::edgegrid::Config {
                access_token: i(&g.access_token),
                client_token: i(&g.client_token),
                client_secret: i(&g.client_secret),
                nonce: i(&g.nonce),
                timestamp: i(&g.timestamp),
                base_url: i(&g.base_url),
                headers_to_sign: i(&g.headers_to_sign),
                max_body_size: i(&g.max_body_size),
            };
            let value = crate::edgegrid::authorization(&config, wire)
                .map_err(|e| format!("EdgeGrid: {e}"))?;
            wire.set_header("Authorization", value);
        }
        AuthMode::Ntlm => {
            let n = auth.ntlm.clone().unwrap_or_default();
            return Ok(Signed {
                ntlm: Some(crate::ntlm::Credentials::new(
                    &i(&n.username),
                    &i(&n.password),
                    &i(&n.domain),
                )),
                ..Signed::default()
            });
        }
        _ => {}
    }
    Ok(Signed::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(compact_utc(1_440_938_160), "20150830T123600Z");
        assert_eq!(
            encode_rfc3986("a b!*'()~/ሴ"),
            "a%20b%21%2A%27%28%29~%2F%E1%88%B4"
        );
        // RFC 4231, test case 2.
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // RFC 2202, test case 2.
        assert_eq!(
            hex(&hmac_md5(b"Jefe", b"what do ya want for nothing?")),
            "750c783e6ab0b503eaa86e310a5db738"
        );
        assert_eq!(
            hex(&hmac_sha1(b"Jefe", b"what do ya want for nothing?")),
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"
        );
    }
}
