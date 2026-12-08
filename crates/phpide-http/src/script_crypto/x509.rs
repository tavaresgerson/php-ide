//! `crypto.X509Certificate` for the scripts (L-29): an X.509 certificate
//! read from DER, its fields in Node's (OpenSSL's) formats — names one
//! RDN per line with RFC 2253 escapes, `subjectAltName` and `infoAccess`
//! as Node prints them, dates as `Mon DD HH:MM:SS YYYY GMT`, colon-hex
//! fingerprints — and what `verify`, `checkHost`, `checkEmail`, `checkIP`
//! and `checkIssued` need. The shim's class does the checks.

use super::{b64, children, oid_text, read_tlv, uint_of, Key, Result, Tlv};
use serde_json::{json, Map, Value};

/// OpenSSL's short names for the attributes of a name.
fn attribute_name(oid: &str) -> Option<&'static str> {
    Some(match oid {
        "2.5.4.3" => "CN",
        "2.5.4.6" => "C",
        "2.5.4.7" => "L",
        "2.5.4.8" => "ST",
        "2.5.4.10" => "O",
        "2.5.4.11" => "OU",
        "2.5.4.5" => "serialNumber",
        "2.5.4.9" => "street",
        "2.5.4.4" => "SN",
        "2.5.4.42" => "GN",
        "2.5.4.12" => "title",
        "2.5.4.13" => "description",
        "2.5.4.15" => "businessCategory",
        "2.5.4.16" => "postalAddress",
        "2.5.4.17" => "postalCode",
        "2.5.4.18" => "postOfficeBox",
        "2.5.4.41" => "name",
        "2.5.4.43" => "initials",
        "2.5.4.44" => "generationQualifier",
        "2.5.4.45" => "x500UniqueIdentifier",
        "2.5.4.46" => "dnQualifier",
        "2.5.4.65" => "pseudonym",
        "2.5.4.97" => "organizationIdentifier",
        "1.2.840.113549.1.9.1" => "emailAddress",
        "1.2.840.113549.1.9.2" => "unstructuredName",
        "0.9.2342.19200300.100.1.1" => "UID",
        "0.9.2342.19200300.100.1.25" => "DC",
        "1.3.6.1.4.1.311.60.2.1.1" => "jurisdictionL",
        "1.3.6.1.4.1.311.60.2.1.2" => "jurisdictionST",
        "1.3.6.1.4.1.311.60.2.1.3" => "jurisdictionC",
        _ => return None,
    })
}

/// OpenSSL's long names of the signature algorithms (Node's
/// `signatureAlgorithm`) and how to check them: digest and padding.
fn signature_algorithm(oid: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match oid {
        "1.2.840.113549.1.1.4" => ("md5WithRSAEncryption", Some("md5")),
        "1.2.840.113549.1.1.5" => ("sha1WithRSAEncryption", Some("sha1")),
        "1.2.840.113549.1.1.14" => ("sha224WithRSAEncryption", Some("sha224")),
        "1.2.840.113549.1.1.11" => ("sha256WithRSAEncryption", Some("sha256")),
        "1.2.840.113549.1.1.12" => ("sha384WithRSAEncryption", Some("sha384")),
        "1.2.840.113549.1.1.13" => ("sha512WithRSAEncryption", Some("sha512")),
        "1.2.840.113549.1.1.10" => ("rsassaPss", None),
        "1.2.840.10045.4.1" => ("ecdsa-with-SHA1", Some("sha1")),
        "1.2.840.10045.4.3.1" => ("ecdsa-with-SHA224", Some("sha224")),
        "1.2.840.10045.4.3.2" => ("ecdsa-with-SHA256", Some("sha256")),
        "1.2.840.10045.4.3.3" => ("ecdsa-with-SHA384", Some("sha384")),
        "1.2.840.10045.4.3.4" => ("ecdsa-with-SHA512", Some("sha512")),
        "1.2.840.10040.4.3" => ("dsaWithSHA1", Some("sha1")),
        "2.16.840.1.101.3.4.3.1" => ("dsa_with_SHA224", Some("sha224")),
        "2.16.840.1.101.3.4.3.2" => ("dsa_with_SHA256", Some("sha256")),
        "1.3.101.112" => ("ED25519", None),
        "1.3.101.113" => ("ED448", None),
        _ => return None,
    })
}

fn digest_name(oid: &str) -> Option<&'static str> {
    Some(match oid {
        "1.3.14.3.2.26" => "sha1",
        "2.16.840.1.101.3.4.2.4" => "sha224",
        "2.16.840.1.101.3.4.2.1" => "sha256",
        "2.16.840.1.101.3.4.2.2" => "sha384",
        "2.16.840.1.101.3.4.2.3" => "sha512",
        _ => return None,
    })
}

/// A directory string as text: UTF-8, Latin-1 (the 8-bit string types),
/// UCS-2 or UCS-4.
fn text_of(t: &Tlv) -> String {
    match t.tag {
        0x0c => String::from_utf8_lossy(t.content).into_owned(),
        0x1e => {
            let units: Vec<u16> = t
                .content
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        0x1c => t
            .content
            .chunks(4)
            .filter_map(|c| {
                let v = c.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b));
                char::from_u32(v)
            })
            .collect(),
        _ => t.content.iter().map(|b| char::from(*b)).collect(),
    }
}

/// RFC 2253 escapes (OpenSSL's `ASN1_STRFLGS_ESC_2253 | ESC_CTRL`).
fn escape_2253(value: &str) -> String {
    let count = value.chars().count();
    let mut out = String::new();
    for (i, c) in value.chars().enumerate() {
        match c {
            ',' | '+' | '"' | '\\' | '<' | '>' | ';' => {
                out.push('\\');
                out.push(c);
            }
            '#' if i == 0 => out.push_str("\\#"),
            ' ' if i == 0 || i + 1 == count => out.push_str("\\ "),
            c if (c as u32) < 0x20 || c == '\x7f' => out.push_str(&format!("\\{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// A name's attributes, RDN by RDN: `(short name or OID, value)`.
fn name_entries(name: &Tlv) -> Result<Vec<Vec<(String, String)>>> {
    let mut rdns = Vec::new();
    for rdn in children(name.content)? {
        let mut avas = Vec::new();
        for ava in children(rdn.content)? {
            let f = children(ava.content)?;
            let (Some(oid), Some(value)) = (f.first(), f.get(1)) else {
                return Err("Invalid certificate name".into());
            };
            let oid = oid_text(oid.content);
            let key = attribute_name(&oid).map_or(oid.clone(), str::to_string);
            avas.push((key, text_of(value)));
        }
        rdns.push(avas);
    }
    Ok(rdns)
}

/// Node's `subject` / `issuer`: one RDN per line.
fn name_multiline(rdns: &[Vec<(String, String)>]) -> String {
    rdns.iter()
        .map(|avas| {
            avas.iter()
                .map(|(k, v)| format!("{k}={}", escape_2253(v)))
                .collect::<Vec<_>>()
                .join(" + ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// RFC 2253's one-line form (last RDN first), for `DirName:`.
fn name_rfc2253(rdns: &[Vec<(String, String)>]) -> String {
    rdns.iter()
        .rev()
        .map(|avas| {
            avas.iter()
                .map(|(k, v)| format!("{k}={}", escape_2253(v)))
                .collect::<Vec<_>>()
                .join("+")
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// `toLegacyObject`'s names: repeated attributes become arrays.
fn name_object(rdns: &[Vec<(String, String)>]) -> Value {
    let mut map = Map::new();
    for (k, v) in rdns.iter().flatten() {
        match map.get_mut(k) {
            Some(Value::Array(list)) => list.push(json!(v)),
            Some(old) => *old = json!([old.clone(), v]),
            None => {
                map.insert(k.clone(), json!(v));
            }
        }
    }
    Value::Object(map)
}

/// Node's `IsSafeAltName` / `PrintAltName`: unusual names JSON-quoted.
fn alt_name(prefix: Option<&str>, value: &[u8], utf8: bool) -> String {
    let safe = value.iter().all(|&c| {
        !matches!(c, b'"' | b'\\' | b',' | b'\'')
            && if utf8 {
                c >= b' ' && c != 0x7f
            } else {
                (b' '..=b'~').contains(&c)
            }
    });
    let head = prefix.map(|p| format!("{p}:")).unwrap_or_default();
    if safe {
        return format!("{head}{}", String::from_utf8_lossy(value));
    }
    // The prefix stays outside the quotes (`DNS:"a\u002cb"`).
    let mut out = format!("{head}\"");
    let mut bytes = Vec::new();
    for &c in value {
        match c {
            b'\\' => bytes.extend_from_slice(b"\\\\"),
            b'"' => bytes.extend_from_slice(b"\\\""),
            c if (c >= b' ' && c != b',' && c <= b'~') || (utf8 && c & 0x80 != 0) => bytes.push(c),
            c => bytes.extend_from_slice(format!("\\u{:04x}", c).as_bytes()),
        }
    }
    out.push_str(&String::from_utf8_lossy(&bytes));
    out.push('"');
    out
}

fn ip_text(b: &[u8]) -> String {
    match b.len() {
        4 => format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]),
        16 => b
            .chunks(2)
            .map(|p| format!("{:X}", u16::from_be_bytes([p[0], p[1]])))
            .collect::<Vec<_>>()
            .join(":"),
        _ => "<invalid>".into(),
    }
}

/// The parts of a `GeneralName` the checks use.
#[derive(Default)]
struct Names {
    dns: Vec<String>,
    emails: Vec<String>,
    ips: Vec<Vec<u8>>,
}

/// One `GeneralName` as Node prints it.
fn general_name(t: &Tlv, names: &mut Names) -> String {
    match t.tag {
        0x82 => {
            names
                .dns
                .push(String::from_utf8_lossy(t.content).into_owned());
            alt_name(Some("DNS"), t.content, false)
        }
        0x81 => {
            names
                .emails
                .push(String::from_utf8_lossy(t.content).into_owned());
            alt_name(Some("email"), t.content, false)
        }
        0x86 => alt_name(Some("URI"), t.content, false),
        0x87 => {
            names.ips.push(t.content.to_vec());
            format!("IP Address:{}", ip_text(t.content))
        }
        0x88 => format!("Registered ID:{}", oid_text(t.content)),
        0xa4 => {
            let dir = read_tlv(t.content)
                .ok()
                .and_then(|(n, _)| name_entries(&n).ok())
                .map(|rdns| name_rfc2253(&rdns))
                .unwrap_or_default();
            format!("DirName:{}", alt_name(None, dir.as_bytes(), true))
        }
        _ => "othername:<unsupported>".into(),
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A `Time` as OpenSSL prints it and as ISO 8601.
fn time(t: &Tlv) -> Result<(String, String)> {
    let s = std::str::from_utf8(t.content).map_err(|_| "Invalid certificate time")?;
    let digits = s.trim_end_matches('Z');
    let (year, rest) = match t.tag {
        0x17 if digits.len() >= 10 => {
            let yy: u32 = digits[..2]
                .parse()
                .map_err(|_| "Invalid certificate time")?;
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &digits[2..])
        }
        0x18 if digits.len() >= 12 => (
            digits[..4]
                .parse()
                .map_err(|_| "Invalid certificate time")?,
            &digits[4..],
        ),
        _ => return Err("Invalid certificate time".into()),
    };
    let num = |i: usize| -> Result<u32> {
        rest.get(i..i + 2)
            .and_then(|d| d.parse().ok())
            .ok_or_else(|| "Invalid certificate time".to_string())
    };
    let (month, day, hour, minute) = (num(0)?, num(2)?, num(4)?, num(6)?);
    let second = num(8).unwrap_or(0);
    let name = MONTHS
        .get(month.wrapping_sub(1) as usize)
        .ok_or("Invalid certificate time")?;
    Ok((
        format!("{name} {day:>2} {hour:02}:{minute:02}:{second:02} {year} GMT"),
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z"),
    ))
}

fn colon_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The digest and padding of an `RSASSA-PSS-params`.
fn pss_params(params: Option<&Tlv>) -> (String, u64) {
    let mut hash = "sha1".to_string();
    let mut salt = 20;
    if let Some(fields) = params.and_then(|p| children(p.content).ok()) {
        for f in fields {
            match f.tag {
                0xa0 => {
                    let oid = read_tlv(f.content)
                        .ok()
                        .and_then(|(alg, _)| children(alg.content).ok())
                        .and_then(|a| a.first().map(|o| oid_text(o.content)));
                    if let Some(name) = oid.as_deref().and_then(digest_name) {
                        hash = name.into();
                    }
                }
                0xa2 => {
                    if let Ok((n, _)) = read_tlv(f.content) {
                        salt = uint_of(&n)
                            .iter()
                            .fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
                    }
                }
                _ => {}
            }
        }
    }
    (hash, salt)
}

/// `toLegacyObject`'s key fields.
fn legacy_key(key: &Key) -> Value {
    match key {
        Key::RsaPublic(k, pss) => {
            use rsa::pkcs1::EncodeRsaPublicKey;
            use rsa::traits::PublicKeyParts;
            // Always rsaEncryption (OpenSSL's `i2d_RSA_PUBKEY`); an RSA-PSS
            // key keeps its absent parameters (no NULL), as OpenSSL writes it.
            let mut bits = vec![0];
            bits.extend_from_slice(
                k.to_pkcs1_der()
                    .map(|d| d.as_bytes().to_vec())
                    .unwrap_or_default()
                    .as_slice(),
            );
            let alg = if *pss {
                super::seq(&[super::oid_der(super::RSA)])
            } else {
                super::seq(&[super::oid_der(super::RSA), vec![0x05, 0x00]])
            };
            let spki = super::seq(&[alg, super::tlv(0x03, &bits)]);
            let n: String = k.n_bytes().iter().map(|b| format!("{b:02X}")).collect();
            let e: String = k.e_bytes().iter().map(|b| format!("{b:02x}")).collect();
            json!({
                "modulus": n,
                "exponent": format!("0x{}", e.trim_start_matches('0')),
                "bits": k.n_bytes().len() * 8,
                "pubkey": b64(&spki),
            })
        }
        Key::EcPublic(c, p) => json!({
            "bits": match c { super::Curve::P256 => 256, super::Curve::P384 => 384, super::Curve::P521 => 521 },
            "pubkey": b64(p),
            "asn1Curve": c.node_name(),
            "nistCurve": c.jwk_name(),
        }),
        _ => json!({}),
    }
}

/// `{data}` (DER, base64) or `{pem}` → the certificate's fields.
pub(super) fn parse(arg: &Value) -> Result<Value> {
    let der = match arg["pem"].as_str() {
        Some(text) => {
            let pem = super::pem_decode(text)?;
            if !pem.label.ends_with("CERTIFICATE") {
                return Err(format!("Expected a certificate, not {}", pem.label));
            }
            pem.der
        }
        None => super::bytes_of(&arg["data"])?,
    };
    let bad = || "Invalid X.509 certificate".to_string();
    let (cert, _) = read_tlv(&der).map_err(|_| bad())?;
    let parts = children(cert.content).map_err(|_| bad())?;
    let [tbs, sig_alg, sig_value] = parts.as_slice() else {
        return Err(bad());
    };
    let fields = children(tbs.content).map_err(|_| bad())?;
    let skip = usize::from(fields.first().is_some_and(|f| f.tag == 0xa0));
    let field = |i: usize| fields.get(skip + i).ok_or_else(bad);
    let serial = field(0)?;
    let issuer = field(2)?;
    let validity = children(field(3)?.content)?;
    let subject = field(4)?;
    let spki = field(5)?;
    let (valid_from, valid_from_iso) = time(validity.first().ok_or_else(bad)?)?;
    let (valid_to, valid_to_iso) = time(validity.get(1).ok_or_else(bad)?)?;
    let subject_rdns = name_entries(subject)?;
    let issuer_rdns = name_entries(issuer)?;

    let mut names = Names::default();
    let mut san = None;
    let mut info_access = None;
    let mut info_object = Map::new();
    let mut ca = false;
    let mut key_usage = None;
    if let Some(ext) = fields.iter().find(|f| f.tag == 0xa3) {
        let (list, _) = read_tlv(ext.content)?;
        for e in children(list.content)? {
            let f = children(e.content)?;
            let (Some(oid), Some(value)) = (f.first(), f.last()) else {
                continue;
            };
            let Ok((inner, _)) = read_tlv(value.content) else {
                continue;
            };
            match oid_text(oid.content).as_str() {
                "2.5.29.17" => {
                    let printed: Vec<String> = children(inner.content)?
                        .iter()
                        .map(|g| general_name(g, &mut names))
                        .collect();
                    san = Some(printed.join(", "));
                }
                "2.5.29.19" => {
                    ca = children(inner.content)?.first().is_some_and(|b| {
                        b.tag == 0x01 && b.content.first().is_some_and(|v| *v != 0)
                    });
                }
                "2.5.29.37" => {
                    key_usage = Some(
                        children(inner.content)?
                            .iter()
                            .map(|o| oid_text(o.content))
                            .collect::<Vec<_>>(),
                    );
                }
                "1.3.6.1.5.5.7.1.1" => {
                    let mut lines = Vec::new();
                    for desc in children(inner.content)? {
                        let d = children(desc.content)?;
                        let (Some(method), Some(location)) = (d.first(), d.get(1)) else {
                            continue;
                        };
                        let method = match oid_text(method.content).as_str() {
                            "1.3.6.1.5.5.7.48.1" => "OCSP".to_string(),
                            "1.3.6.1.5.5.7.48.2" => "CA Issuers".to_string(),
                            other => other.to_string(),
                        };
                        let printed = general_name(location, &mut Names::default());
                        let (kind, value) = printed.split_once(':').unwrap_or(("", &printed));
                        let entry = info_object
                            .entry(format!("{method} - {kind}"))
                            .or_insert_with(|| json!([]));
                        if let Value::Array(list) = entry {
                            list.push(json!(value));
                        }
                        lines.push(format!("{method} - {printed}"));
                    }
                    info_access = Some(lines.join("\n"));
                }
                _ => {}
            }
        }
    }

    let sig_parts = children(sig_alg.content)?;
    let sig_oid = sig_parts
        .first()
        .map(|o| oid_text(o.content))
        .unwrap_or_default();
    let known = signature_algorithm(&sig_oid);
    let (hash, padding, salt) = match (sig_oid.as_str(), known) {
        ("1.2.840.113549.1.1.10", _) => {
            let (hash, salt) = pss_params(sig_parts.get(1));
            (Some(hash), "pss", Some(salt))
        }
        (_, Some((_, hash))) => (hash.map(str::to_string), "pkcs1", None),
        _ => (None, "pkcs1", None),
    };
    let key = Key::from_spki(spki.raw).ok();
    let hex = |name: &str| colon_hex(&crate::script_node::hash(name, &der).unwrap_or_default());
    let serial_hex: String = uint_of(serial).iter().map(|b| format!("{b:02X}")).collect();
    let attr = |rdns: &[Vec<(String, String)>], k: &str| -> Vec<String> {
        rdns.iter()
            .flatten()
            .filter(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .collect()
    };
    Ok(json!({
        "raw": b64(&der),
        "pem": super::pem_encode("CERTIFICATE", &der),
        "subject": name_multiline(&subject_rdns),
        "issuer": name_multiline(&issuer_rdns),
        "subjectObject": name_object(&subject_rdns),
        "issuerObject": name_object(&issuer_rdns),
        "subjectDer": b64(subject.raw),
        "issuerDer": b64(issuer.raw),
        "subjectAltName": san,
        "infoAccess": info_access,
        "infoAccessObject": if info_object.is_empty() { Value::Null } else { Value::Object(info_object) },
        "validFrom": valid_from,
        "validTo": valid_to,
        "validFromDate": valid_from_iso,
        "validToDate": valid_to_iso,
        "fingerprint": hex("sha1"),
        "fingerprint256": hex("sha256"),
        "fingerprint512": hex("sha512"),
        "serialNumber": if serial_hex.is_empty() { "00".to_string() } else { serial_hex },
        "ca": ca,
        "keyUsage": key_usage,
        "signatureAlgorithm": known.map(|(name, _)| name),
        "signatureAlgorithmOid": sig_oid,
        "publicKey": key.as_ref().and_then(|k| k.to_json().ok()),
        "legacyKey": key.as_ref().map(legacy_key),
        "tbs": b64(tbs.raw),
        "signature": b64(sig_value.content.get(1..).unwrap_or_default()),
        "verify": { "hash": hash, "padding": padding, "saltLength": salt },
        "dns": names.dns,
        "emails": names.emails,
        "ips": names.ips.iter().map(|ip| b64(ip)).collect::<Vec<_>>(),
        "subjectCN": attr(&subject_rdns, "CN"),
        "subjectEmail": attr(&subject_rdns, "emailAddress"),
    }))
}

/// `crypto.Certificate` (Netscape SPKAC, base64 as `openssl spkac`
/// writes it): `{data}` → `{publicKey (SPKI PEM), challenge, valid}`.
pub(super) fn spkac(arg: &Value) -> Result<Value> {
    use base64::Engine;
    let text: String = String::from_utf8_lossy(&super::bytes_of(&arg["data"])?)
        .trim()
        .trim_start_matches("SPKAC=")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let invalid = || "Invalid SPKAC".to_string();
    let der = super::B64.decode(text).map_err(|_| invalid())?;
    let (top, _) = read_tlv(&der).map_err(|_| invalid())?;
    let parts = children(top.content).map_err(|_| invalid())?;
    let [pkac, alg, sig] = parts.as_slice() else {
        return Err(invalid());
    };
    let fields = children(pkac.content).map_err(|_| invalid())?;
    let (Some(spki), Some(challenge)) = (fields.first(), fields.get(1)) else {
        return Err(invalid());
    };
    let key = Key::from_spki(spki.raw)?;
    let oid = children(alg.content)?
        .first()
        .map(|o| oid_text(o.content))
        .unwrap_or_default();
    let valid = match signature_algorithm(&oid) {
        Some((_, hash)) => super::verify(&json!({
            "key": key.to_json()?,
            "hash": hash,
            "data": b64(pkac.raw),
            "signature": b64(sig.content.get(1..).unwrap_or_default()),
            "padding": "pkcs1",
            "dsaEncoding": "der",
        }))
        .is_ok_and(|v| v["ok"] == true),
        None => false,
    };
    Ok(json!({
        "publicKey": super::pem_encode("PUBLIC KEY", &key.der()?),
        "challenge": b64(challenge.content),
        "valid": valid,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_follow_openssl() {
        let utc = |s: &str| {
            time(&Tlv {
                tag: 0x17,
                content: s.as_bytes(),
                raw: &[],
            })
            .unwrap()
        };
        assert_eq!(utc("491231235959Z").0, "Dec 31 23:59:59 2049 GMT");
        assert_eq!(
            utc("500105000000Z"),
            (
                "Jan  5 00:00:00 1950 GMT".into(),
                "1950-01-05T00:00:00.000Z".into()
            )
        );
        let generalized = Tlv {
            tag: 0x18,
            content: b"21000229120000Z",
            raw: &[],
        };
        assert_eq!(time(&generalized).unwrap().0, "Feb 29 12:00:00 2100 GMT");
        assert_eq!(escape_2253(" a,b+c#\"d\" "), "\\ a\\,b\\+c#\\\"d\\\"\\ ");
        assert_eq!(escape_2253("#x\u{1}ç"), "\\#x\\01ç");
        assert_eq!(
            ip_text(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 10, 0, 0, 1]),
            "0:0:0:0:0:FFFF:A00:1"
        );
        assert_eq!(alt_name(Some("DNS"), b"a,b", false), "DNS:\"a\\u002cb\"");
        assert_eq!(
            alt_name(Some("URI"), b"http://x/y", false),
            "URI:http://x/y"
        );
    }
}
