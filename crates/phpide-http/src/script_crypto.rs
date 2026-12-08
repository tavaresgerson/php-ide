//! Node's `crypto` past the hashes, and `zlib`, for the scripts (L-29), in
//! pure Rust (RustCrypto): keys read and written as PEM, DER and JWK
//! (PKCS#1, PKCS#8, SPKI, SEC1 and OpenSSL's DSA keys, encrypted in
//! PKCS#8 or OpenSSL's traditional PEM format; X.509 certificates for
//! their public key), RSA (PKCS#1 v1.5 and PSS signatures, OAEP and PKCS#1
//! encryption, private encryption), ECDSA and ECDH on P-256, P-384 and
//! P-521, Ed25519, Ed448, X25519, X448, DSA, finite-field Diffie-Hellman,
//! key generation, AES (CBC, CTR, ECB, GCM, key wrap), DES-EDE3, ChaCha20
//! and ChaCha20-Poly1305, scrypt and HKDF, `X509Certificate`; gzip,
//! deflate (zlib and raw) and Brotli.
//!
//! `script_node.js` calls [`call`] with an operation and JSON; bytes go
//! as base64. A key is `{kind, type, der, details}`: its PKCS#8 (private)
//! or SPKI (public) DER, as Node's `KeyObject` holds it.

mod aead;
mod ff;
mod modp;
mod pbe;
mod x509;

use base64::Engine;
use rsa::pkcs1::{
    DecodeRsaPrivateKey, DecodeRsaPublicKey, EncodeRsaPrivateKey, EncodeRsaPublicKey,
};
use rsa::traits::PublicKeyParts;
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, String>;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
const B64URL: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn b64(bytes: &[u8]) -> Value {
    Value::String(B64.encode(bytes))
}

fn bytes_of(v: &Value) -> Result<Vec<u8>> {
    match v {
        Value::Null => Ok(Vec::new()),
        Value::String(s) => B64.decode(s).map_err(|e| format!("Invalid data: {e}")),
        _ => Err("Invalid data".into()),
    }
}

fn b64url(v: &Value, field: &str) -> Result<Vec<u8>> {
    let s = v[field]
        .as_str()
        .ok_or_else(|| format!("The JWK has no \"{field}\""))?;
    B64URL
        .decode(s.trim_end_matches('='))
        .map_err(|e| format!("Invalid JWK \"{field}\": {e}"))
}

/// One operation from the shim.
pub fn call(op: &str, arg: &Value) -> Result<Value> {
    match op {
        "import" => import(arg),
        "export" => export(arg),
        "generate" => generate(arg),
        "sign" => sign(arg),
        "verify" => verify(arg),
        "rsa" => rsa_crypt(arg),
        "cipher" => cipher(arg),
        "aeadXor" => aead::xor(arg),
        "aeadTag" => aead::tag(arg),
        "dhGroup" => ff::dh_group(arg),
        "dhGenerate" => ff::dh_generate(arg),
        "dhCheck" => ff::dh_check(arg),
        "dhKeys" => ff::dh_keys(arg),
        "dhSecret" => ff::dh_compute(arg),
        "x509" => x509::parse(arg),
        "ecPoint" => ec_point(arg),
        "checkPrime" => ff::check_prime(arg),
        "generatePrime" => ff::generate_prime(arg),
        "spkac" => x509::spkac(arg),
        "scrypt" => scrypt(arg),
        "hkdf" => hkdf(arg),
        "ecdh" => ecdh(arg),
        "ecdhRaw" => ecdh_raw(arg),
        "zlib" => zlib(arg),
        other => Err(format!("Unknown crypto operation {other}")),
    }
}

// ---------------------------------------------------------------------------
// DER, the little of it keys need

struct Tlv<'a> {
    tag: u8,
    content: &'a [u8],
    /// The whole element, header included.
    raw: &'a [u8],
}

fn read_tlv(input: &[u8]) -> Result<(Tlv<'_>, &[u8])> {
    let bad = || "Invalid DER".to_string();
    let tag = *input.first().ok_or_else(bad)?;
    let first = *input.get(1).ok_or_else(bad)?;
    let (len, header) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || input.len() < 2 + n {
            return Err(bad());
        }
        let len = input[2..2 + n]
            .iter()
            .fold(0usize, |acc, b| (acc << 8) | *b as usize);
        (len, 2 + n)
    };
    let end = header.checked_add(len).ok_or_else(bad)?;
    if input.len() < end {
        return Err(bad());
    }
    Ok((
        Tlv {
            tag,
            content: &input[header..end],
            raw: &input[..end],
        },
        &input[end..],
    ))
}

fn children(content: &[u8]) -> Result<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    let mut rest = content;
    while !rest.is_empty() {
        let (t, r) = read_tlv(rest)?;
        out.push(t);
        rest = r;
    }
    Ok(out)
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

/// An unsigned big-endian integer as a DER INTEGER.
fn der_uint(bytes: &[u8]) -> Vec<u8> {
    let trimmed: Vec<u8> = bytes.iter().copied().skip_while(|b| *b == 0).collect();
    let mut content = trimmed;
    if content.is_empty() || content[0] & 0x80 != 0 {
        content.insert(0, 0);
    }
    tlv(0x02, &content)
}

/// A DER INTEGER's value without its sign byte.
fn uint_of(t: &Tlv) -> Vec<u8> {
    t.content.iter().copied().skip_while(|b| *b == 0).collect()
}

fn oid_der(dotted: &str) -> Vec<u8> {
    let parts: Vec<u64> = dotted.split('.').filter_map(|p| p.parse().ok()).collect();
    let mut content = vec![(parts[0] * 40 + parts[1]) as u8];
    for &p in &parts[2..] {
        let mut stack = vec![(p & 0x7f) as u8];
        let mut v = p >> 7;
        while v > 0 {
            stack.push(0x80 | (v & 0x7f) as u8);
            v >>= 7;
        }
        stack.reverse();
        content.extend(stack);
    }
    tlv(0x06, &content)
}

fn oid_text(content: &[u8]) -> String {
    let mut parts = Vec::new();
    if let Some(first) = content.first() {
        parts.push(u64::from(first / 40));
        parts.push(u64::from(first % 40));
    }
    let mut v = 0u64;
    for b in content.iter().skip(1) {
        v = (v << 7) | u64::from(b & 0x7f);
        if b & 0x80 == 0 {
            parts.push(v);
            v = 0;
        }
    }
    parts
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

const RSA: &str = "1.2.840.113549.1.1.1";
const RSA_PSS: &str = "1.2.840.113549.1.1.10";
const EC: &str = "1.2.840.10045.2.1";
const ED25519: &str = "1.3.101.112";
const X25519: &str = "1.3.101.110";
const X448: &str = "1.3.101.111";
const ED448: &str = "1.3.101.113";
const DSA: &str = "1.2.840.10040.4.1";
const DH: &str = "1.2.840.113549.1.3.1";

// ---------------------------------------------------------------------------
// Keys

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Curve {
    P256,
    P384,
    P521,
}

impl Curve {
    fn oid(self) -> &'static str {
        match self {
            Curve::P256 => "1.2.840.10045.3.1.7",
            Curve::P384 => "1.3.132.0.34",
            Curve::P521 => "1.3.132.0.35",
        }
    }
    fn from_oid(oid: &str) -> Result<Curve> {
        match oid {
            "1.2.840.10045.3.1.7" => Ok(Curve::P256),
            "1.3.132.0.34" => Ok(Curve::P384),
            "1.3.132.0.35" => Ok(Curve::P521),
            other => Err(format!("Unsupported elliptic curve {other}")),
        }
    }
    /// Node's names (and WebCrypto's / JWK's).
    fn from_name(name: &str) -> Result<Curve> {
        match name {
            "prime256v1" | "P-256" | "secp256r1" => Ok(Curve::P256),
            "secp384r1" | "P-384" => Ok(Curve::P384),
            "secp521r1" | "P-521" => Ok(Curve::P521),
            other => Err(format!("Unsupported elliptic curve {other}")),
        }
    }
    fn node_name(self) -> &'static str {
        match self {
            Curve::P256 => "prime256v1",
            Curve::P384 => "secp384r1",
            Curve::P521 => "secp521r1",
        }
    }
    fn jwk_name(self) -> &'static str {
        match self {
            Curve::P256 => "P-256",
            Curve::P384 => "P-384",
            Curve::P521 => "P-521",
        }
    }
    fn size(self) -> usize {
        match self {
            Curve::P256 => 32,
            Curve::P384 => 48,
            Curve::P521 => 66,
        }
    }
}

/// The other RFC 8410 keys: raw bytes for the private and public key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Okp {
    X25519,
    X448,
    Ed448,
}

impl Okp {
    fn oid(self) -> &'static str {
        match self {
            Okp::X25519 => X25519,
            Okp::X448 => X448,
            Okp::Ed448 => ED448,
        }
    }
    fn from_oid(oid: &str) -> Option<Okp> {
        [Okp::X25519, Okp::X448, Okp::Ed448]
            .into_iter()
            .find(|o| o.oid() == oid)
    }
    /// Node's `asymmetricKeyType`.
    fn name(self) -> &'static str {
        match self {
            Okp::X25519 => "x25519",
            Okp::X448 => "x448",
            Okp::Ed448 => "ed448",
        }
    }
    /// The JWK `crv` (and WebCrypto's name).
    fn jwk_name(self) -> &'static str {
        match self {
            Okp::X25519 => "X25519",
            Okp::X448 => "X448",
            Okp::Ed448 => "Ed448",
        }
    }
    fn from_jwk_name(name: &str) -> Option<Okp> {
        [Okp::X25519, Okp::X448, Okp::Ed448]
            .into_iter()
            .find(|o| o.jwk_name() == name)
    }
    fn len(self) -> usize {
        match self {
            Okp::X25519 => 32,
            Okp::X448 => 56,
            Okp::Ed448 => 57,
        }
    }
    fn check(self, bytes: &[u8]) -> Result<Vec<u8>> {
        if bytes.len() == self.len() {
            Ok(bytes.to_vec())
        } else {
            Err(format!("Invalid {} key", self.jwk_name()))
        }
    }
    fn public_of(self, private: &[u8]) -> Result<Vec<u8>> {
        let bad = || format!("Invalid {} private key", self.jwk_name());
        match self {
            Okp::X25519 => {
                let k: [u8; 32] = private.try_into().map_err(|_| bad())?;
                Ok(x25519_dalek::x25519(k, x25519_dalek::X25519_BASEPOINT_BYTES).to_vec())
            }
            Okp::X448 => {
                let k: [u8; 56] = private.try_into().map_err(|_| bad())?;
                x448::x448(k, x448::X448_BASEPOINT_BYTES)
                    .map(|p| p.to_vec())
                    .ok_or_else(bad)
            }
            Okp::Ed448 => {
                let key = ed448_goldilocks::SigningKey::try_from(private).map_err(|_| bad())?;
                Ok(key.verifying_key().to_bytes().to_vec())
            }
        }
    }
    /// X25519 and X448 key agreement.
    fn agree(self, private: &[u8], public: &[u8]) -> Result<Vec<u8>> {
        let failed = || "Failed to derive the shared secret (invalid public key)".to_string();
        let secret = match self {
            Okp::X25519 => {
                let k: [u8; 32] = private.try_into().map_err(|_| failed())?;
                let u: [u8; 32] = public.try_into().map_err(|_| failed())?;
                x25519_dalek::x25519(k, u).to_vec()
            }
            Okp::X448 => {
                let k: [u8; 56] = private.try_into().map_err(|_| failed())?;
                let u: [u8; 56] = public.try_into().map_err(|_| failed())?;
                x448::x448(k, u).ok_or_else(failed)?.to_vec()
            }
            Okp::Ed448 => return Err("Ed448 keys do not agree on secrets".into()),
        };
        if secret.iter().all(|b| *b == 0) {
            return Err(failed());
        }
        Ok(secret)
    }
}

/// A key, parsed.
enum Key {
    RsaPrivate(Box<rsa::PrivateKey>, bool),
    RsaPublic(rsa::PublicKey, bool),
    /// The SEC1 private key's scalar and its public point (uncompressed).
    EcPrivate(Curve, Vec<u8>, Vec<u8>),
    EcPublic(Curve, Vec<u8>),
    EdPrivate([u8; 32]),
    EdPublic([u8; 32]),
    OkpPrivate(Okp, Vec<u8>),
    OkpPublic(Okp, Vec<u8>),
    /// The parameters, `y` and `x`.
    DsaPrivate(ff::Params, Vec<u8>, Vec<u8>),
    DsaPublic(ff::Params, Vec<u8>),
    /// The parameters (no `q`), `y` and `x`.
    DhPrivate(ff::Params, Vec<u8>, Vec<u8>),
    DhPublic(ff::Params, Vec<u8>),
}

/// DSA's `Dss-Parms` (`p`, `q`, `g`) or PKCS#3's `DHParameter` (`p`, `g`).
fn ff_params(alg: &[Tlv], dsa: bool) -> Result<ff::Params> {
    let params = alg.get(1).ok_or("The key has no domain parameters")?;
    let f = children(params.content)?;
    let int = |i: usize| f.get(i).map(uint_of).ok_or("Invalid domain parameters");
    Ok(if dsa {
        ff::Params {
            p: int(0)?,
            q: int(1)?,
            g: int(2)?,
        }
    } else {
        ff::Params {
            p: int(0)?,
            q: Vec::new(),
            g: int(1)?,
        }
    })
}

fn ff_params_der(params: &ff::Params) -> Vec<u8> {
    if params.q.is_empty() {
        seq(&[
            oid_der(DH),
            seq(&[der_uint(&params.p), der_uint(&params.g)]),
        ])
    } else {
        seq(&[
            oid_der(DSA),
            seq(&[
                der_uint(&params.p),
                der_uint(&params.q),
                der_uint(&params.g),
            ]),
        ])
    }
}

fn bits_of(bytes: &[u8]) -> u64 {
    ff::uint(bytes).bits()
}

fn rng() -> getrandom4::SysRng {
    getrandom4::SysRng
}

macro_rules! with_curve {
    ($curve:expr, $c:ident => $body:expr) => {
        match $curve {
            Curve::P256 => {
                use p256 as $c;
                $body
            }
            Curve::P384 => {
                use p384 as $c;
                $body
            }
            Curve::P521 => {
                use p521 as $c;
                $body
            }
        }
    };
}

/// The scalar and public point of a SEC1 `ECPrivateKey`.
fn ec_from_sec1(curve: Curve, der: &[u8]) -> Result<Key> {
    with_curve!(curve, c => {
        let secret = c::SecretKey::from_sec1_der(der).map_err(|e| format!("Invalid EC private key: {e}"))?;
        let public = secret.public_key().to_sec1_bytes().to_vec();
        Ok(Key::EcPrivate(curve, secret.to_bytes().to_vec(), public))
    })
}

fn ec_from_scalar(curve: Curve, d: &[u8]) -> Result<Key> {
    with_curve!(curve, c => {
        let secret = c::SecretKey::from_slice(d).map_err(|e| format!("Invalid EC private key: {e}"))?;
        let public = secret.public_key().to_sec1_bytes().to_vec();
        Ok(Key::EcPrivate(curve, secret.to_bytes().to_vec(), public))
    })
}

fn ec_check_point(curve: Curve, point: &[u8]) -> Result<Vec<u8>> {
    with_curve!(curve, c => {
        let public = c::PublicKey::from_sec1_bytes(point).map_err(|e| format!("Invalid EC public key: {e}"))?;
        // Always uncompressed, as Node exports it.
        Ok(public.to_sec1_bytes().to_vec())
    })
}

/// A SEC1 `ECPrivateKey`: with its curve (`[0]`) on its own, without it
/// inside PKCS#8 (which names the curve) — as OpenSSL writes them.
fn ec_sec1_der(curve: Curve, d: &[u8], public: &[u8], with_curve: bool) -> Vec<u8> {
    let mut scalar = vec![0; curve.size().saturating_sub(d.len())];
    scalar.extend_from_slice(d);
    let mut bits = vec![0];
    bits.extend_from_slice(public);
    let mut parts = vec![vec![0x02, 0x01, 0x01], tlv(0x04, &scalar)];
    if with_curve {
        parts.push(tlv(0xa0, &oid_der(curve.oid())));
    }
    parts.push(tlv(0xa1, &tlv(0x03, &bits)));
    seq(&parts)
}

impl Key {
    /// From PKCS#8 (`PrivateKeyInfo`) DER.
    fn from_pkcs8(der: &[u8]) -> Result<Key> {
        let (top, _) = read_tlv(der)?;
        let parts = children(top.content)?;
        let (alg, private) = match parts.as_slice() {
            [_version, alg, private, ..] => (alg, private),
            _ => return Err("Invalid PKCS#8 private key".into()),
        };
        let alg = children(alg.content)?;
        let oid = alg.first().map(|o| oid_text(o.content)).unwrap_or_default();
        match oid.as_str() {
            RSA | RSA_PSS => {
                let key = rsa::PrivateKey::from_pkcs1_der(private.content)
                    .map_err(|e| format!("Invalid RSA private key: {e}"))?;
                Ok(Key::RsaPrivate(Box::new(key), oid == RSA_PSS))
            }
            EC => {
                let curve = match alg.get(1) {
                    Some(p) if p.tag == 0x06 => Curve::from_oid(&oid_text(p.content))?,
                    _ => ec_curve_in_sec1(private.content)?,
                };
                ec_from_sec1(curve, private.content)
            }
            ED25519 => {
                let (inner, _) = read_tlv(private.content)?;
                let seed: [u8; 32] = inner
                    .content
                    .try_into()
                    .map_err(|_| "Invalid Ed25519 private key".to_string())?;
                Ok(Key::EdPrivate(seed))
            }
            X25519 | X448 | ED448 => {
                let okp = Okp::from_oid(&oid).ok_or("Invalid key")?;
                let (inner, _) = read_tlv(private.content)?;
                Ok(Key::OkpPrivate(okp, okp.check(inner.content)?))
            }
            DSA | DH => {
                let params = ff_params(&alg, oid == DSA)?;
                let (x, _) = read_tlv(private.content)?;
                let x = uint_of(&x);
                let y = ff::public_of(&params.p, &params.g, &x);
                Ok(if oid == DSA {
                    Key::DsaPrivate(params, y, x)
                } else {
                    Key::DhPrivate(params, y, x)
                })
            }
            other => Err(format!("Unsupported key type (OID {other})")),
        }
    }

    /// From SPKI (`SubjectPublicKeyInfo`) DER.
    fn from_spki(der: &[u8]) -> Result<Key> {
        let (top, _) = read_tlv(der)?;
        let parts = children(top.content)?;
        let (alg, bits) = match parts.as_slice() {
            [alg, bits] if bits.tag == 0x03 => (alg, bits),
            _ => return Err("Invalid SPKI public key".into()),
        };
        let raw = bits.content.get(1..).unwrap_or_default();
        let alg = children(alg.content)?;
        let oid = alg.first().map(|o| oid_text(o.content)).unwrap_or_default();
        match oid.as_str() {
            RSA | RSA_PSS => Ok(Key::RsaPublic(
                rsa::PublicKey::from_pkcs1_der(raw)
                    .map_err(|e| format!("Invalid RSA public key: {e}"))?,
                oid == RSA_PSS,
            )),
            EC => {
                let curve = match alg.get(1) {
                    Some(p) if p.tag == 0x06 => Curve::from_oid(&oid_text(p.content))?,
                    _ => return Err("The EC key names no curve".into()),
                };
                Ok(Key::EcPublic(curve, ec_check_point(curve, raw)?))
            }
            ED25519 => Ok(Key::EdPublic(
                raw.try_into()
                    .map_err(|_| "Invalid Ed25519 public key".to_string())?,
            )),
            X25519 | X448 | ED448 => {
                let okp = Okp::from_oid(&oid).ok_or("Invalid key")?;
                Ok(Key::OkpPublic(okp, okp.check(raw)?))
            }
            DSA | DH => {
                let params = ff_params(&alg, oid == DSA)?;
                let (y, _) = read_tlv(raw)?;
                let y = uint_of(&y);
                Ok(if oid == DSA {
                    Key::DsaPublic(params, y)
                } else {
                    Key::DhPublic(params, y)
                })
            }
            other => Err(format!("Unsupported key type (OID {other})")),
        }
    }

    fn is_private(&self) -> bool {
        matches!(
            self,
            Key::RsaPrivate(..)
                | Key::EcPrivate(..)
                | Key::EdPrivate(_)
                | Key::OkpPrivate(..)
                | Key::DsaPrivate(..)
                | Key::DhPrivate(..)
        )
    }

    fn public(&self) -> Result<Key> {
        Ok(match self {
            Key::RsaPrivate(k, pss) => Key::RsaPublic(k.to_public_key(), *pss),
            Key::RsaPublic(k, pss) => Key::RsaPublic(k.clone(), *pss),
            Key::EcPrivate(c, _, p) | Key::EcPublic(c, p) => Key::EcPublic(*c, p.clone()),
            Key::EdPrivate(seed) => Key::EdPublic(
                ed25519_dalek::SigningKey::from_bytes(seed)
                    .verifying_key()
                    .to_bytes(),
            ),
            Key::EdPublic(k) => Key::EdPublic(*k),
            Key::OkpPrivate(o, k) => Key::OkpPublic(*o, o.public_of(k)?),
            Key::OkpPublic(o, k) => Key::OkpPublic(*o, k.clone()),
            Key::DsaPrivate(p, y, _) | Key::DsaPublic(p, y) => Key::DsaPublic(p.clone(), y.clone()),
            Key::DhPrivate(p, y, _) | Key::DhPublic(p, y) => Key::DhPublic(p.clone(), y.clone()),
        })
    }

    fn type_name(&self) -> &'static str {
        match self {
            Key::RsaPrivate(_, true) | Key::RsaPublic(_, true) => "rsa-pss",
            Key::RsaPrivate(..) | Key::RsaPublic(..) => "rsa",
            Key::EcPrivate(..) | Key::EcPublic(..) => "ec",
            Key::EdPrivate(_) | Key::EdPublic(_) => "ed25519",
            Key::OkpPrivate(o, _) | Key::OkpPublic(o, _) => o.name(),
            Key::DsaPrivate(..) | Key::DsaPublic(..) => "dsa",
            Key::DhPrivate(..) | Key::DhPublic(..) => "dh",
        }
    }

    fn rsa_alg(pss: bool) -> Vec<u8> {
        if pss {
            seq(&[oid_der(RSA_PSS)])
        } else {
            seq(&[oid_der(RSA), vec![0x05, 0x00]])
        }
    }

    /// PKCS#8 for a private key, SPKI for a public one.
    fn der(&self) -> Result<Vec<u8>> {
        let e = |e: rsa::pkcs1::Error| e.to_string();
        Ok(match self {
            Key::RsaPrivate(k, pss) => seq(&[
                vec![0x02, 0x01, 0x00],
                Key::rsa_alg(*pss),
                tlv(0x04, k.to_pkcs1_der().map_err(e)?.as_bytes()),
            ]),
            Key::RsaPublic(k, pss) => {
                let mut bits = vec![0];
                bits.extend_from_slice(k.to_pkcs1_der().map_err(e)?.as_bytes());
                seq(&[Key::rsa_alg(*pss), tlv(0x03, &bits)])
            }
            Key::EcPrivate(c, d, p) => seq(&[
                vec![0x02, 0x01, 0x00],
                seq(&[oid_der(EC), oid_der(c.oid())]),
                tlv(0x04, &ec_sec1_der(*c, d, p, false)),
            ]),
            Key::EcPublic(c, p) => {
                let mut bits = vec![0];
                bits.extend_from_slice(p);
                seq(&[seq(&[oid_der(EC), oid_der(c.oid())]), tlv(0x03, &bits)])
            }
            Key::EdPrivate(seed) => seq(&[
                vec![0x02, 0x01, 0x00],
                seq(&[oid_der(ED25519)]),
                tlv(0x04, &tlv(0x04, seed)),
            ]),
            Key::EdPublic(k) => {
                let mut bits = vec![0];
                bits.extend_from_slice(k);
                seq(&[seq(&[oid_der(ED25519)]), tlv(0x03, &bits)])
            }
            Key::OkpPrivate(o, k) => seq(&[
                vec![0x02, 0x01, 0x00],
                seq(&[oid_der(o.oid())]),
                tlv(0x04, &tlv(0x04, k)),
            ]),
            Key::OkpPublic(o, k) => {
                let mut bits = vec![0];
                bits.extend_from_slice(k);
                seq(&[seq(&[oid_der(o.oid())]), tlv(0x03, &bits)])
            }
            Key::DsaPrivate(p, _, x) | Key::DhPrivate(p, _, x) => seq(&[
                vec![0x02, 0x01, 0x00],
                ff_params_der(p),
                tlv(0x04, &der_uint(x)),
            ]),
            Key::DsaPublic(p, y) | Key::DhPublic(p, y) => {
                let mut bits = vec![0];
                bits.extend(der_uint(y));
                seq(&[ff_params_der(p), tlv(0x03, &bits)])
            }
        })
    }

    /// The JSON the shim keeps in a `KeyObject`.
    fn to_json(&self) -> Result<Value> {
        let details = match self {
            Key::RsaPrivate(k, _) => rsa_details(k.as_public_key()),
            Key::RsaPublic(k, _) => rsa_details(k),
            Key::EcPrivate(c, ..) | Key::EcPublic(c, _) => json!({"namedCurve": c.node_name()}),
            Key::DsaPrivate(p, ..) | Key::DsaPublic(p, _) => {
                json!({"modulusLength": bits_of(&p.p), "divisorLength": bits_of(&p.q)})
            }
            _ => json!({}),
        };
        Ok(json!({
            "kind": if self.is_private() { "private" } else { "public" },
            "type": self.type_name(),
            "der": b64(&self.der()?),
            "details": details,
        }))
    }

    fn from_json(v: &Value) -> Result<Key> {
        let der = bytes_of(&v["der"])?;
        match v["kind"].as_str() {
            Some("private") => Key::from_pkcs8(&der),
            Some("public") => Key::from_spki(&der),
            _ => Err("Invalid key object".into()),
        }
    }

    fn jwk(&self) -> Result<Value> {
        let u = |b: &[u8]| Value::String(B64URL.encode(b));
        Ok(match self {
            Key::RsaPrivate(k, _) => {
                let der = k.to_pkcs1_der().map_err(|e| e.to_string())?;
                let (top, _) = read_tlv(der.as_bytes())?;
                let f = children(top.content)?;
                if f.len() < 9 {
                    return Err("Invalid RSA private key".into());
                }
                json!({
                    "kty": "RSA",
                    "n": u(&uint_of(&f[1])), "e": u(&uint_of(&f[2])), "d": u(&uint_of(&f[3])),
                    "p": u(&uint_of(&f[4])), "q": u(&uint_of(&f[5])), "dp": u(&uint_of(&f[6])),
                    "dq": u(&uint_of(&f[7])), "qi": u(&uint_of(&f[8])),
                })
            }
            Key::RsaPublic(k, _) => json!({
                "kty": "RSA",
                "n": u(&k.n_bytes()),
                "e": u(&k.e_bytes()),
            }),
            Key::EcPrivate(c, d, p) => {
                let n = c.size();
                json!({"kty": "EC", "crv": c.jwk_name(), "x": u(&p[1..1 + n]), "y": u(&p[1 + n..]), "d": u(d)})
            }
            Key::EcPublic(c, p) => {
                let n = c.size();
                json!({"kty": "EC", "crv": c.jwk_name(), "x": u(&p[1..1 + n]), "y": u(&p[1 + n..])})
            }
            Key::EdPrivate(seed) => {
                let public = ed25519_dalek::SigningKey::from_bytes(seed)
                    .verifying_key()
                    .to_bytes();
                json!({"kty": "OKP", "crv": "Ed25519", "x": u(&public), "d": u(seed)})
            }
            Key::EdPublic(k) => json!({"kty": "OKP", "crv": "Ed25519", "x": u(k)}),
            Key::OkpPrivate(o, k) => {
                json!({"kty": "OKP", "crv": o.jwk_name(), "x": u(&o.public_of(k)?), "d": u(k)})
            }
            Key::OkpPublic(o, k) => json!({"kty": "OKP", "crv": o.jwk_name(), "x": u(k)}),
            _ => return Err("Unsupported JWK Key Type.".into()),
        })
    }

    fn from_jwk(jwk: &Value, private: bool) -> Result<Key> {
        let has_d = jwk.get("d").is_some();
        match jwk["kty"].as_str() {
            Some("RSA") => {
                let ints = |names: &[&str]| -> Result<Vec<Vec<u8>>> {
                    names.iter().map(|n| b64url(jwk, n)).collect()
                };
                if private && has_d {
                    let f = ints(&["n", "e", "d", "p", "q", "dp", "dq", "qi"])?;
                    let mut parts = vec![vec![0x02, 0x01, 0x00]];
                    parts.extend(f.iter().map(|x| der_uint(x)));
                    let key = rsa::PrivateKey::from_pkcs1_der(&seq(&parts))
                        .map_err(|e| format!("Invalid RSA JWK: {e}"))?;
                    Ok(Key::RsaPrivate(Box::new(key), false))
                } else {
                    let f = ints(&["n", "e"])?;
                    let key =
                        rsa::PublicKey::from_pkcs1_der(&seq(&[der_uint(&f[0]), der_uint(&f[1])]))
                            .map_err(|e| format!("Invalid RSA JWK: {e}"))?;
                    Ok(Key::RsaPublic(key, false))
                }
            }
            Some("EC") => {
                let curve = Curve::from_name(jwk["crv"].as_str().unwrap_or_default())?;
                if private && has_d {
                    ec_from_scalar(curve, &b64url(jwk, "d")?)
                } else {
                    let mut point = vec![4];
                    point.extend(b64url(jwk, "x")?);
                    point.extend(b64url(jwk, "y")?);
                    Ok(Key::EcPublic(curve, ec_check_point(curve, &point)?))
                }
            }
            Some("OKP") if jwk["crv"] == "Ed25519" => {
                if private && has_d {
                    Ok(Key::EdPrivate(
                        b64url(jwk, "d")?
                            .try_into()
                            .map_err(|_| "Invalid Ed25519 JWK".to_string())?,
                    ))
                } else {
                    Ok(Key::EdPublic(
                        b64url(jwk, "x")?
                            .try_into()
                            .map_err(|_| "Invalid Ed25519 JWK".to_string())?,
                    ))
                }
            }
            Some("OKP") => {
                let crv = jwk["crv"].as_str().unwrap_or_default();
                let okp = Okp::from_jwk_name(crv)
                    .ok_or_else(|| format!("Unsupported JWK curve {crv}"))?;
                if private && has_d {
                    Ok(Key::OkpPrivate(okp, okp.check(&b64url(jwk, "d")?)?))
                } else {
                    Ok(Key::OkpPublic(okp, okp.check(&b64url(jwk, "x")?)?))
                }
            }
            other => Err(format!("Unsupported JWK key type {other:?}")),
        }
    }
}

fn rsa_details(k: &rsa::PublicKey) -> Value {
    let e = k
        .e_bytes()
        .iter()
        .fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
    json!({"modulusLength": k.n_bytes().len() * 8, "publicExponent": e})
}

/// The curve of a SEC1 `ECPrivateKey` (its `[0] parameters`).
fn ec_curve_in_sec1(der: &[u8]) -> Result<Curve> {
    let (top, _) = read_tlv(der)?;
    for t in children(top.content)? {
        if t.tag == 0xa0 {
            let (oid, _) = read_tlv(t.content)?;
            return Curve::from_oid(&oid_text(oid.content));
        }
    }
    Err("The EC key names no curve".into())
}

/// The SPKI of an X.509 certificate.
fn spki_of_certificate(der: &[u8]) -> Result<Vec<u8>> {
    let (cert, _) = read_tlv(der)?;
    let tbs = children(cert.content)?;
    let fields = children(tbs.first().ok_or("Invalid certificate")?.content)?;
    // [0] version, serial, signature, issuer, validity, subject, SPKI.
    let skip = usize::from(fields.first().is_some_and(|f| f.tag == 0xa0));
    fields
        .get(skip + 5)
        .map(|t| t.raw.to_vec())
        .ok_or_else(|| "Invalid certificate".into())
}

/// A PEM block: its label, its body and, when it is encrypted in the
/// traditional format, its `DEK-Info`.
struct Pem {
    label: String,
    der: Vec<u8>,
    dek: Option<String>,
}

fn pem_decode(text: &str) -> Result<Pem> {
    let start = text
        .find("-----BEGIN ")
        .ok_or("Invalid PEM: no BEGIN line")?;
    let rest = &text[start + 11..];
    let label_end = rest.find("-----").ok_or("Invalid PEM")?;
    let label = rest[..label_end].to_string();
    let body_start = label_end + 5;
    let end = rest
        .find(&format!("-----END {label}-----"))
        .ok_or("Invalid PEM: no END line")?;
    let mut dek = None;
    let mut clean = String::new();
    for line in rest[body_start..end].lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("DEK-Info:") {
            dek = Some(value.trim().to_string());
        } else if !line.contains(':') {
            // Headers (`Proc-Type: 4,ENCRYPTED`) have a colon, base64 none.
            clean.push_str(line);
        }
    }
    let der = B64
        .decode(clean)
        .map_err(|e| format!("Invalid PEM body: {e}"))?;
    Ok(Pem { label, der, dek })
}

fn pem_encode(label: &str, der: &[u8]) -> String {
    let body = B64.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in body.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

fn decrypt_pkcs8(der: &[u8], passphrase: &Value) -> Result<Vec<u8>> {
    let pass = bytes_of(passphrase)?;
    if pass.is_empty() {
        return Err("Passphrase required for encrypted key".into());
    }
    let info = pkcs8::EncryptedPrivateKeyInfoRef::try_from(der)
        .map_err(|e| format!("Invalid encrypted key: {e}"))?;
    let doc = info
        .decrypt(&pass)
        .map_err(|_| "Bad decrypt: wrong passphrase, or an unsupported cipher".to_string())?;
    Ok(doc.as_bytes().to_vec())
}

/// `{kind: "private"|"public", format: "pem"|"der"|"jwk", type, data,
/// jwk, passphrase}` → a key's JSON. A public key asked from a private
/// one (or a certificate) is derived.
fn import(arg: &Value) -> Result<Value> {
    let want_private = arg["kind"] == "private";
    let format = arg["format"].as_str().unwrap_or("pem");
    let key = match format {
        "jwk" => Key::from_jwk(&arg["jwk"], want_private)?,
        "pem" => {
            let text = arg["data"].as_str().unwrap_or_default();
            let Pem { label, der, dek } = pem_decode(text)?;
            let der = match dek {
                Some(dek) => pbe::decrypt_traditional(&dek, &der, &bytes_of(&arg["passphrase"])?)?,
                None => der,
            };
            match label.as_str() {
                "PRIVATE KEY" => Key::from_pkcs8(&der)?,
                "ENCRYPTED PRIVATE KEY" => {
                    Key::from_pkcs8(&decrypt_pkcs8(&der, &arg["passphrase"])?)?
                }
                "RSA PRIVATE KEY" => Key::RsaPrivate(
                    Box::new(
                        rsa::PrivateKey::from_pkcs1_der(&der)
                            .map_err(|e| format!("Invalid RSA private key: {e}"))?,
                    ),
                    false,
                ),
                "EC PRIVATE KEY" => ec_from_sec1(ec_curve_in_sec1(&der)?, &der)?,
                "DSA PRIVATE KEY" => {
                    // OpenSSL's: version, p, q, g, y, x.
                    let (top, _) = read_tlv(&der)?;
                    let f = children(top.content)?;
                    if f.len() < 6 {
                        return Err("Invalid DSA private key".into());
                    }
                    let params = ff::Params {
                        p: uint_of(&f[1]),
                        q: uint_of(&f[2]),
                        g: uint_of(&f[3]),
                    };
                    Key::DsaPrivate(params, uint_of(&f[4]), uint_of(&f[5]))
                }
                "PUBLIC KEY" => Key::from_spki(&der)?,
                "RSA PUBLIC KEY" => Key::RsaPublic(
                    rsa::PublicKey::from_pkcs1_der(&der)
                        .map_err(|e| format!("Invalid RSA public key: {e}"))?,
                    false,
                ),
                "CERTIFICATE" => Key::from_spki(&spki_of_certificate(&der)?)?,
                other => return Err(format!("Unsupported PEM type \"{other}\"")),
            }
        }
        _ => {
            let der = bytes_of(&arg["data"])?;
            match arg["type"].as_str() {
                Some("pkcs1") if want_private => Key::RsaPrivate(
                    Box::new(rsa::PrivateKey::from_pkcs1_der(&der).map_err(|e| e.to_string())?),
                    false,
                ),
                Some("pkcs1") => Key::RsaPublic(
                    rsa::PublicKey::from_pkcs1_der(&der).map_err(|e| e.to_string())?,
                    false,
                ),
                Some("sec1") => ec_from_sec1(ec_curve_in_sec1(&der)?, &der)?,
                Some("spki") => Key::from_spki(&der)?,
                Some("pkcs8") if arg["passphrase"].is_string() => {
                    Key::from_pkcs8(&decrypt_pkcs8(&der, &arg["passphrase"])?)?
                }
                Some("pkcs8") => Key::from_pkcs8(&der)?,
                _ => Key::from_pkcs8(&der).or_else(|_| Key::from_spki(&der))?,
            }
        }
    };
    let key = if want_private {
        if !key.is_private() {
            return Err("A private key was expected, not a public one".into());
        }
        key
    } else {
        key.public()?
    };
    key.to_json()
}

/// `{key, format: "pem"|"der"|"jwk"|"raw", type}`.
fn export(arg: &Value) -> Result<Value> {
    let key = Key::from_json(&arg["key"])?;
    let format = arg["format"].as_str().unwrap_or("pem");
    if format == "jwk" {
        return Ok(json!({ "jwk": key.jwk()? }));
    }
    if format == "raw" {
        return Ok(json!({ "data": b64(&match &key {
            Key::EcPublic(_, p) | Key::EcPrivate(_, _, p) => p.clone(),
            Key::EdPublic(k) => k.to_vec(),
            Key::EdPrivate(s) => s.to_vec(),
            Key::OkpPublic(_, k) | Key::OkpPrivate(_, k) => k.clone(),
            k => return Err(format!("{} keys have no raw form", k.type_name())),
        }) }));
    }
    let kind = arg["type"]
        .as_str()
        .unwrap_or(if key.is_private() { "pkcs8" } else { "spki" });
    // A passphrase and a cipher: encrypted PKCS#8, or the traditional PEM
    // encryption for PKCS#1 and SEC1 (as OpenSSL writes them).
    let encryption = match (arg["passphrase"].as_str(), arg["cipher"].as_str()) {
        (Some(_), cipher) if key.is_private() => Some((
            bytes_of(&arg["passphrase"])?,
            cipher.unwrap_or("aes-256-cbc").to_string(),
        )),
        _ => None,
    };
    if encryption.is_some() && kind != "pkcs8" && format == "der" {
        return Err(format!(
            "The selected key encoding {kind} does not support encryption."
        ));
    }
    let (label, der) = match (kind, &key) {
        ("pkcs1", Key::RsaPrivate(k, _)) => (
            "RSA PRIVATE KEY",
            k.to_pkcs1_der()
                .map_err(|e| e.to_string())?
                .as_bytes()
                .to_vec(),
        ),
        ("pkcs1", Key::RsaPublic(k, _)) => (
            "RSA PUBLIC KEY",
            k.to_pkcs1_der()
                .map_err(|e| e.to_string())?
                .as_bytes()
                .to_vec(),
        ),
        ("sec1", Key::EcPrivate(c, d, p)) => ("EC PRIVATE KEY", ec_sec1_der(*c, d, p, true)),
        ("pkcs8", k) if k.is_private() && encryption.is_some() => {
            let (pass, cipher) = encryption.clone().unwrap_or_default();
            (
                "ENCRYPTED PRIVATE KEY",
                pbe::encrypt_pkcs8(&k.der()?, &cipher, &pass)?,
            )
        }
        ("pkcs8", k) if k.is_private() => ("PRIVATE KEY", k.der()?),
        ("spki", k) if !k.is_private() => ("PUBLIC KEY", k.der()?),
        (kind, k) => {
            return Err(format!(
                "The {} {} key can not be exported as {kind}",
                k.type_name(),
                if k.is_private() { "private" } else { "public" }
            ))
        }
    };
    Ok(if format == "der" {
        json!({ "data": b64(&der) })
    } else if let (Some((pass, cipher)), false) = (&encryption, kind == "pkcs8") {
        json!({ "pem": pbe::encrypt_traditional(label, &der, cipher, pass)? })
    } else {
        json!({ "pem": pem_encode(label, &der) })
    })
}

fn generate(arg: &Value) -> Result<Value> {
    let kind = arg["type"].as_str().unwrap_or_default();
    let private = match kind {
        "rsa" | "rsa-pss" => {
            let bits = arg["modulusLength"].as_u64().unwrap_or(2048) as usize;
            let e = arg["publicExponent"].as_u64().unwrap_or(65537);
            let key = rsa::PrivateKey::new_with_exp(&mut rng(), bits, rsa::BoxedUint::from(e))
                .map_err(|e| format!("RSA key generation: {e}"))?;
            Key::RsaPrivate(Box::new(key), kind == "rsa-pss")
        }
        "ec" => {
            let curve = Curve::from_name(arg["namedCurve"].as_str().unwrap_or_default())?;
            with_curve!(curve, c => {
                let secret = <c::SecretKey as rsa::Generate>::try_generate_from_rng(&mut rng()).map_err(|e| e.to_string())?;
                ec_from_scalar(curve, &secret.to_bytes())?
            })
        }
        "ed25519" => {
            let key = ed25519_dalek::SigningKey::generate(&mut rand_core_10::UnwrapErr(rng()));
            Key::EdPrivate(key.to_bytes())
        }
        "x25519" | "x448" | "ed448" => {
            let okp = match kind {
                "x25519" => Okp::X25519,
                "x448" => Okp::X448,
                _ => Okp::Ed448,
            };
            Key::OkpPrivate(okp, crate::script_node::random(okp.len()))
        }
        "dsa" => {
            let l = arg["modulusLength"].as_u64().unwrap_or(2048);
            let n = arg["divisorLength"].as_u64().unwrap_or(224);
            let params = ff::dsa_params(l, n)?;
            let x = ff::dsa_private(&params);
            let y = ff::public_of(&params.p, &params.g, &x);
            Key::DsaPrivate(params, y, x)
        }
        "dh" => {
            let group = if let Some(name) = arg["group"].as_str() {
                ff::dh_group(&json!({ "group": name }))?
            } else if arg["prime"].is_string() {
                json!({ "prime": arg["prime"], "generator": arg["generator"] })
            } else {
                ff::dh_generate(
                    &json!({ "bits": arg["primeLength"], "generator": arg["generator"] }),
                )?
            };
            let p = bytes_of(&group["prime"])?;
            let g = match bytes_of(&group["generator"])? {
                g if g.is_empty() => vec![2],
                g => g,
            };
            let (x, y) = ff::dh_pair(&ff::uint(&p), &ff::uint(&g), None);
            let params = ff::Params {
                p: ff::be(&ff::uint(&p), 0),
                q: Vec::new(),
                g: ff::be(&ff::uint(&g), 0),
            };
            Key::DhPrivate(params, ff::be(&y, 0), ff::be(&x, 0))
        }
        other => return Err(format!("Unsupported key type for generation: {other}")),
    };
    Ok(json!({ "private": private.to_json()?, "public": private.public()?.to_json()? }))
}

// ---------------------------------------------------------------------------
// Signatures

macro_rules! with_hash {
    ($name:expr, $h:ident => $body:expr) => {
        match $name {
            "sha1" => {
                type $h = sha1_11::Sha1;
                $body
            }
            "sha224" => {
                type $h = sha2_11::Sha224;
                $body
            }
            "sha256" => {
                type $h = sha2_11::Sha256;
                $body
            }
            "sha384" => {
                type $h = sha2_11::Sha384;
                $body
            }
            "sha512" => {
                type $h = sha2_11::Sha512;
                $body
            }
            other => return Err(format!("Unsupported digest {other}")),
        }
    };
}

/// Node's digest names (`RSA-SHA256`, `SHA-256`, `sha256WithRSAEncryption`,
/// `ecdsa-with-SHA384`…) as `script_node::hash` knows them.
fn hash_name(v: &Value) -> Option<String> {
    let raw = v.as_str()?.to_ascii_lowercase();
    let raw = raw
        .trim_start_matches("ecdsa-with-")
        .replace("withrsaencryption", "");
    Some(crate::script_node::hash_name(&raw))
}

/// PKCS#1 v1.5 signatures with any digest that has an OID: the
/// `DigestInfo` header before the digest.
fn pkcs1v15(name: &str, len: usize) -> Result<rsa::Pkcs1v15Sign> {
    let oid = match name {
        "md5" => "1.2.840.113549.2.5",
        "sha1" => "1.3.14.3.2.26",
        "sha224" => "2.16.840.1.101.3.4.2.4",
        "sha256" => "2.16.840.1.101.3.4.2.1",
        "sha384" => "2.16.840.1.101.3.4.2.2",
        "sha512" => "2.16.840.1.101.3.4.2.3",
        "sha512224" => "2.16.840.1.101.3.4.2.5",
        "sha512256" => "2.16.840.1.101.3.4.2.6",
        "sha3224" => "2.16.840.1.101.3.4.2.7",
        "sha3256" => "2.16.840.1.101.3.4.2.8",
        "sha3384" => "2.16.840.1.101.3.4.2.9",
        "sha3512" => "2.16.840.1.101.3.4.2.10",
        "ripemd160" => "1.3.36.3.2.1",
        "sm3" => "1.2.156.10197.1.401",
        other => return Err(format!("Unsupported digest {other} for RSA signatures")),
    };
    let full = seq(&[
        seq(&[oid_der(oid), vec![0x05, 0x00]]),
        tlv(0x04, &vec![0; len]),
    ]);
    Ok(rsa::Pkcs1v15Sign {
        hash_len: Some(len),
        prefix: full[..full.len() - len].into(),
    })
}

fn digest(name: &str, data: &[u8]) -> Result<Vec<u8>> {
    crate::script_node::hash(name, data)
}

/// Node's PSS salt length: -1 the digest's, -2 the largest (signing) or
/// any (verifying).
fn pss_salt(arg: &Value, key_bits: usize, hash_len: usize, verifying: bool) -> Option<usize> {
    let max = (key_bits - 1).div_ceil(8).saturating_sub(hash_len + 2);
    match arg["saltLength"].as_i64() {
        Some(-1) => Some(hash_len),
        Some(n) if n >= 0 => Some(n as usize),
        _ if verifying => None,
        _ => Some(max),
    }
}

fn sign(arg: &Value) -> Result<Value> {
    let key = Key::from_json(&arg["key"])?;
    let data = bytes_of(&arg["data"])?;
    let hash = hash_name(&arg["hash"]);
    let p1363 = arg["dsaEncoding"] == "ieee-p1363";
    let sig = match &key {
        Key::RsaPrivate(k, pss) => {
            let h = hash.ok_or("RSA signatures need a digest")?;
            let hashed = digest(&h, &data)?;
            if *pss || arg["padding"] == "pss" {
                let salt = pss_salt(arg, k.n_bytes().len() * 8, hashed.len(), false)
                    .unwrap_or(hashed.len());
                with_hash!(h.as_str(), H => k.sign_with_rng(&mut rng(), rsa::Pss::<H>::new_with_salt(salt), &hashed))
            } else {
                k.sign(pkcs1v15(&h, hashed.len())?, &hashed)
            }
            .map_err(|e| format!("RSA signature: {e}"))?
        }
        Key::EcPrivate(curve, d, _) => {
            let h = hash.unwrap_or_else(|| "sha256".into());
            let hashed = digest(&h, &data)?;
            with_curve!(*curve, c => {
                use ecdsa::signature::hazmat::PrehashSigner;
                let key = c::ecdsa::SigningKey::from_slice(d).map_err(|e| e.to_string())?;
                let sig: c::ecdsa::Signature = key.sign_prehash(&hashed).map_err(|e| e.to_string())?;
                if p1363 { sig.to_bytes().to_vec() } else { sig.to_der().as_bytes().to_vec() }
            })
        }
        Key::EdPrivate(seed) => {
            use ed25519_dalek::Signer;
            ed25519_dalek::SigningKey::from_bytes(seed)
                .sign(&data)
                .to_bytes()
                .to_vec()
        }
        Key::OkpPrivate(Okp::Ed448, k) => {
            let key = ed448_goldilocks::SigningKey::try_from(k.as_slice())
                .map_err(|e| format!("Invalid Ed448 key: {e}"))?;
            let context = bytes_of(&arg["context"])?;
            let sig = if context.is_empty() {
                key.sign_raw(&data)
            } else {
                key.sign_ctx(&context, &data)
                    .map_err(|e| format!("Ed448 signature: {e}"))?
            };
            sig.to_bytes().to_vec()
        }
        Key::DsaPrivate(params, _, x) => {
            let h = hash.unwrap_or_else(|| "sha256".into());
            let (r, s) = ff::dsa_sign(params, x, &digest(&h, &data)?);
            if p1363 {
                let n = (bits_of(&params.q) as usize).div_ceil(8);
                [ff::be(&r, n), ff::be(&s, n)].concat()
            } else {
                seq(&[der_uint(&ff::be(&r, 0)), der_uint(&ff::be(&s, 0))])
            }
        }
        Key::OkpPrivate(..) | Key::DhPrivate(..) => {
            return Err("operation not supported for this keytype".into())
        }
        _ => return Err("Signing needs a private key".into()),
    };
    Ok(json!({ "data": b64(&sig) }))
}

fn verify(arg: &Value) -> Result<Value> {
    let key = Key::from_json(&arg["key"])?.public()?;
    let data = bytes_of(&arg["data"])?;
    let sig = bytes_of(&arg["signature"])?;
    let hash = hash_name(&arg["hash"]);
    let p1363 = arg["dsaEncoding"] == "ieee-p1363";
    let ok = match &key {
        Key::RsaPublic(k, pss) => {
            let h = hash.ok_or("RSA signatures need a digest")?;
            let hashed = digest(&h, &data)?;
            if *pss || arg["padding"] == "pss" {
                let salt = pss_salt(arg, k.n_bytes().len() * 8, hashed.len(), true);
                with_hash!(h.as_str(), H => {
                    let mut scheme = rsa::Pss::<H>::new();
                    scheme.salt_len = salt;
                    k.verify(scheme, &hashed, &sig).is_ok()
                })
            } else {
                k.verify(pkcs1v15(&h, hashed.len())?, &hashed, &sig).is_ok()
            }
        }
        Key::EcPublic(curve, point) => {
            let h = hash.unwrap_or_else(|| "sha256".into());
            let hashed = digest(&h, &data)?;
            with_curve!(*curve, c => {
                use ecdsa::signature::hazmat::PrehashVerifier;
                let key = c::ecdsa::VerifyingKey::from_sec1_bytes(point).map_err(|e| e.to_string())?;
                let parsed = if p1363 {
                    c::ecdsa::Signature::from_slice(&sig)
                } else {
                    c::ecdsa::Signature::from_der(&sig)
                };
                match parsed {
                    // OpenSSL's signatures may have a high s.
                    Ok(s) => key.verify_prehash(&hashed, &s).is_ok()
                        || key.verify_prehash(&hashed, &s.normalize_s()).is_ok(),
                    Err(_) => false,
                }
            })
        }
        Key::EdPublic(k) => {
            let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(k) else {
                return Ok(json!({"ok": false}));
            };
            match <[u8; 64]>::try_from(sig.as_slice()) {
                Ok(s) => key
                    .verify_strict(&data, &ed25519_dalek::Signature::from_bytes(&s))
                    .is_ok(),
                Err(_) => false,
            }
        }
        Key::OkpPublic(Okp::Ed448, k) => {
            let point: Option<[u8; 57]> = k.as_slice().try_into().ok();
            let key = point.and_then(|p| ed448_goldilocks::VerifyingKey::from_bytes(&p).ok());
            let sig = ed448_goldilocks::Signature::try_from(sig.as_slice()).ok();
            let context = bytes_of(&arg["context"])?;
            match (key, sig) {
                (Some(key), Some(sig)) if context.is_empty() => key.verify_raw(&sig, &data).is_ok(),
                (Some(key), Some(sig)) => key.verify_ctx(&sig, &context, &data).is_ok(),
                _ => false,
            }
        }
        Key::DsaPublic(params, y) => {
            let h = hash.unwrap_or_else(|| "sha256".into());
            let hashed = digest(&h, &data)?;
            let rs = if p1363 {
                (sig.len() % 2 == 0 && !sig.is_empty()).then(|| {
                    let (r, s) = sig.split_at(sig.len() / 2);
                    (ff::uint(r), ff::uint(s))
                })
            } else {
                read_tlv(&sig)
                    .ok()
                    .filter(|(t, rest)| t.tag == 0x30 && rest.is_empty())
                    .and_then(|(t, _)| children(t.content).ok())
                    .filter(|f| f.len() == 2 && f.iter().all(|i| i.tag == 0x02))
                    .map(|f| (ff::uint(&uint_of(&f[0])), ff::uint(&uint_of(&f[1]))))
            };
            rs.is_some_and(|(r, s)| ff::dsa_verify(params, y, &hashed, &r, &s))
        }
        Key::OkpPublic(..) | Key::DhPublic(..) => {
            return Err("operation not supported for this keytype".into())
        }
        _ => false,
    };
    Ok(json!({ "ok": ok }))
}

// ---------------------------------------------------------------------------
// RSA encryption

/// `publicEncrypt`, `privateDecrypt`, `privateEncrypt`, `publicDecrypt`:
/// `{op, key, padding: "oaep"|"pkcs1"|"none", oaepHash, oaepLabel, data}`.
fn rsa_crypt(arg: &Value) -> Result<Value> {
    let key = Key::from_json(&arg["key"])?;
    let data = bytes_of(&arg["data"])?;
    let padding = arg["padding"].as_str().unwrap_or("oaep");
    let oaep_hash = hash_name(&arg["oaepHash"]).unwrap_or_else(|| "sha1".into());
    let label = bytes_of(&arg["oaepLabel"])?;
    let err = |e: rsa::Error| format!("RSA: {e}");
    let out = match (arg["op"].as_str().unwrap_or_default(), &key, padding) {
        ("publicEncrypt", k, p) => {
            let public = match k.public()? {
                Key::RsaPublic(public, _) => public,
                _ => return Err("RSA encryption needs an RSA key".into()),
            };
            match p {
                "pkcs1" => public
                    .encrypt(&mut rng(), rsa::Pkcs1v15Encrypt, &data)
                    .map_err(err)?,
                "none" => raw_public(&public, &data)?,
                _ => with_hash!(oaep_hash.as_str(), H => {
                    let scheme = if label.is_empty() { rsa::Oaep::<H>::new() } else { rsa::Oaep::<H>::new_with_label(label.clone()) };
                    public.encrypt(&mut rng(), scheme, &data).map_err(err)?
                }),
            }
        }
        ("privateDecrypt", Key::RsaPrivate(k, _), p) => match p {
            "pkcs1" => k.decrypt(rsa::Pkcs1v15Encrypt, &data).map_err(err)?,
            "none" => raw_private(k, &data)?,
            _ => with_hash!(oaep_hash.as_str(), H => {
                let scheme = if label.is_empty() { rsa::Oaep::<H>::new() } else { rsa::Oaep::<H>::new_with_label(label.clone()) };
                k.decrypt(scheme, &data).map_err(err)?
            }),
        },
        ("privateEncrypt", Key::RsaPrivate(k, _), "none") => raw_private(k, &data)?,
        ("privateEncrypt", Key::RsaPrivate(k, _), _) => k
            .sign(rsa::Pkcs1v15Sign::new_unprefixed(), &data)
            .map_err(err)?,
        ("publicDecrypt", k, p) => {
            let public = match k.public()? {
                Key::RsaPublic(public, _) => public,
                _ => return Err("RSA decryption needs an RSA key".into()),
            };
            let em = raw_public(&public, &data)?;
            if p == "none" {
                em
            } else {
                // 00 01 FF… 00 message
                let body = em.strip_prefix(&[0, 1]).ok_or("RSA: invalid padding")?;
                let zero = body
                    .iter()
                    .position(|b| *b != 0xff)
                    .filter(|i| body[*i] == 0 && *i >= 8)
                    .ok_or("RSA: invalid padding")?;
                body[zero + 1..].to_vec()
            }
        }
        (op, _, _) => return Err(format!("{op} needs an RSA private key")),
    };
    Ok(json!({ "data": b64(&out) }))
}

fn raw_public(key: &rsa::PublicKey, data: &[u8]) -> Result<Vec<u8>> {
    let size = key.n_bytes().len();
    let m = rsa::BoxedUint::from_be_slice(data, key.n_bits_precision())
        .ok()
        .ok_or("RSA: data too large for the key")?;
    let c = rsa::hazmat::rsa_encrypt(key, &m).map_err(|e| e.to_string())?;
    Ok(left_pad(&c.to_be_bytes(), size))
}

fn raw_private(key: &rsa::PrivateKey, data: &[u8]) -> Result<Vec<u8>> {
    let size = key.n_bytes().len();
    let c = rsa::BoxedUint::from_be_slice(data, key.n_bits_precision())
        .ok()
        .ok_or("RSA: data too large for the key")?;
    let m =
        rsa::hazmat::rsa_decrypt_and_check(key, Some(&mut rng()), &c).map_err(|e| e.to_string())?;
    Ok(left_pad(&m.to_be_bytes(), size))
}

fn left_pad(bytes: &[u8], size: usize) -> Vec<u8> {
    let trimmed: Vec<u8> = bytes.iter().copied().skip_while(|b| *b == 0).collect();
    let mut out = vec![0; size.saturating_sub(trimmed.len())];
    out.extend(trimmed);
    out
}

// ---------------------------------------------------------------------------
// Ciphers, KDFs, ECDH

/// Node's cipher names Node and the IDE share.
pub const CIPHERS: &[&str] = &[
    "aes-128-cbc",
    "aes-192-cbc",
    "aes-256-cbc",
    "aes-128-ctr",
    "aes-192-ctr",
    "aes-256-ctr",
    "aes-128-ecb",
    "aes-192-ecb",
    "aes-256-ecb",
    "aes-128-gcm",
    "aes-192-gcm",
    "aes-256-gcm",
    "chacha20-poly1305",
    "id-aes128-gcm",
    "id-aes192-gcm",
    "id-aes256-gcm",
    "id-aes128-wrap",
    "id-aes192-wrap",
    "id-aes256-wrap",
    "id-aes128-wrap-pad",
    "id-aes192-wrap-pad",
    "id-aes256-wrap-pad",
    "aes128-wrap",
    "aes192-wrap",
    "aes256-wrap",
    "aes128-wrap-pad",
    "aes192-wrap-pad",
    "aes256-wrap-pad",
    "aes-128-wrap",
    "aes-192-wrap",
    "aes-256-wrap",
    "aes-128-wrap-pad",
    "aes-192-wrap-pad",
    "aes-256-wrap-pad",
    "des-ede3-cbc",
    "des3",
    "des-ede3",
    "des-ede3-ecb",
    "chacha20",
];

/// A cipher's name without its aliases (`id-aes128-gcm` → `aes-128-gcm`).
fn cipher_name(v: &Value) -> String {
    v.as_str()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .trim_start_matches("id-")
        .replace("aes128", "aes-128")
        .replace("aes192", "aes-192")
        .replace("aes256", "aes-256")
}

/// `{alg, key, iv, decrypt, data, aad, tag, padding}` → `{data, tag}`.
fn cipher(arg: &Value) -> Result<Value> {
    use cipher::block_padding::{NoPadding, Pkcs7};
    use cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, StreamCipher};
    let alg = cipher_name(&arg["alg"]);
    let key = bytes_of(&arg["key"])?;
    let iv = bytes_of(&arg["iv"])?;
    let data = bytes_of(&arg["data"])?;
    let decrypt = arg["decrypt"].as_bool().unwrap_or(false);
    let pad = arg["padding"].as_bool().unwrap_or(true);
    let block = if alg.starts_with("des") { 8 } else { 16 };
    let bad_key = |_| format!("Invalid key or IV length for {alg}");
    let bad_pad = |_| "bad decrypt (wrong key, or the data is not padded)".to_string();
    macro_rules! block_mode {
        ($enc:ty, $dec:ty, $($iv:expr)?) => {{
            if decrypt {
                let d = <$dec>::new_from_slices(&key $(, $iv)?).map_err(bad_key)?;
                if pad { d.decrypt_padded_vec::<Pkcs7>(&data).map_err(bad_pad)? } else { d.decrypt_padded_vec::<NoPadding>(&data).map_err(bad_pad)? }
            } else {
                let e = <$enc>::new_from_slices(&key $(, $iv)?).map_err(bad_key)?;
                if pad { e.encrypt_padded_vec::<Pkcs7>(&data) } else {
                    if !data.len().is_multiple_of(block) { return Err("data not multiple of block length".into()); }
                    e.encrypt_padded_vec::<NoPadding>(&data)
                }
            }
        }};
    }
    macro_rules! ecb_mode {
        ($enc:ty, $dec:ty) => {{
            use cipher::KeyInit as _;
            if decrypt {
                let d = <$dec>::new_from_slice(&key).map_err(bad_key)?;
                if pad {
                    d.decrypt_padded_vec::<Pkcs7>(&data).map_err(bad_pad)?
                } else {
                    d.decrypt_padded_vec::<NoPadding>(&data).map_err(bad_pad)?
                }
            } else {
                let e = <$enc>::new_from_slice(&key).map_err(bad_key)?;
                if pad {
                    e.encrypt_padded_vec::<Pkcs7>(&data)
                } else {
                    if !data.len().is_multiple_of(block) {
                        return Err("data not multiple of block length".into());
                    }
                    e.encrypt_padded_vec::<NoPadding>(&data)
                }
            }
        }};
    }
    macro_rules! ctr_mode {
        ($c:ty) => {{
            let mut c = <$c>::new_from_slices(&key, &iv).map_err(bad_key)?;
            let mut buf = data.clone();
            c.apply_keystream(&mut buf);
            buf
        }};
    }
    if aead::is_aead(&alg) {
        let aad = bytes_of(&arg["aad"])?;
        let expected = if decrypt {
            Some(bytes_of(&arg["tag"])?)
        } else {
            None
        };
        let (out, tag) = aead::aead_once(&alg, &key, &iv, &aad, &data, expected.as_deref())?;
        return Ok(json!({ "data": b64(&out), "tag": b64(&tag) }));
    }
    if aead::is_wrap(&alg) {
        return Ok(json!({ "data": b64(&aead::key_wrap(&alg, &key, &iv, &data, decrypt)?) }));
    }
    let out = match alg.as_str() {
        "aes-128-cbc" => block_mode!(
            cbc::Encryptor<aes::Aes128>,
            cbc::Decryptor<aes::Aes128>,
            &iv
        ),
        "aes-192-cbc" => block_mode!(
            cbc::Encryptor<aes::Aes192>,
            cbc::Decryptor<aes::Aes192>,
            &iv
        ),
        "aes-256-cbc" => block_mode!(
            cbc::Encryptor<aes::Aes256>,
            cbc::Decryptor<aes::Aes256>,
            &iv
        ),
        "aes-128-ecb" => ecb_mode!(ecb::Encryptor<aes::Aes128>, ecb::Decryptor<aes::Aes128>),
        "aes-192-ecb" => ecb_mode!(ecb::Encryptor<aes::Aes192>, ecb::Decryptor<aes::Aes192>),
        "aes-256-ecb" => ecb_mode!(ecb::Encryptor<aes::Aes256>, ecb::Decryptor<aes::Aes256>),
        "des-ede3-cbc" | "des3" => block_mode!(
            cbc::Encryptor<des::TdesEde3>,
            cbc::Decryptor<des::TdesEde3>,
            &iv
        ),
        "des-ede3" | "des-ede3-ecb" => {
            ecb_mode!(ecb::Encryptor<des::TdesEde3>, ecb::Decryptor<des::TdesEde3>)
        }
        "chacha20" => {
            // Node's IV: a little-endian 32-bit block counter, then the nonce.
            if key.len() != 32 || iv.len() != 16 {
                return Err(format!("Invalid key or IV length for {alg}"));
            }
            let mut c = chacha20::ChaCha20::new_from_slices(&key, &iv[4..]).map_err(bad_key)?;
            let counter = u32::from_le_bytes([iv[0], iv[1], iv[2], iv[3]]);
            cipher::StreamCipherSeek::seek(&mut c, u64::from(counter) * 64);
            let mut buf = data.clone();
            c.apply_keystream(&mut buf);
            buf
        }
        "aes-128-ctr" => ctr_mode!(ctr::Ctr128BE<aes::Aes128>),
        "aes-192-ctr" => ctr_mode!(ctr::Ctr128BE<aes::Aes192>),
        "aes-256-ctr" => ctr_mode!(ctr::Ctr128BE<aes::Aes256>),
        other => return Err(format!("Unknown cipher {other}")),
    };
    Ok(json!({ "data": b64(&out) }))
}

fn scrypt(arg: &Value) -> Result<Value> {
    let n = arg["N"].as_u64().unwrap_or(16384);
    if !n.is_power_of_two() || n < 2 {
        return Err("Invalid scrypt parameter: N must be a power of two".into());
    }
    let r = arg["r"].as_u64().unwrap_or(8) as u32;
    let p = arg["p"].as_u64().unwrap_or(1) as u32;
    let maxmem = arg["maxmem"].as_u64().unwrap_or(32 << 20);
    if 128 * n * u64::from(r) > maxmem {
        return Err("Invalid scrypt params: memory limit exceeded".into());
    }
    let len = arg["length"].as_u64().unwrap_or(64) as usize;
    let params = scrypt::Params::new(n.trailing_zeros() as u8, r, p)
        .map_err(|e| format!("Invalid scrypt params: {e}"))?;
    let mut out = vec![0; len];
    scrypt::scrypt(
        &bytes_of(&arg["password"])?,
        &bytes_of(&arg["salt"])?,
        &params,
        &mut out,
    )
    .map_err(|e| format!("scrypt: {e}"))?;
    Ok(json!({ "data": b64(&out) }))
}

/// HKDF (RFC 5869) over HMAC with any of the digests.
fn hkdf(arg: &Value) -> Result<Value> {
    use crate::script_node::hmac;
    let h = hash_name(&arg["hash"]).unwrap_or_else(|| "sha256".into());
    let ikm = bytes_of(&arg["ikm"])?;
    let info = bytes_of(&arg["info"])?;
    let len = arg["length"].as_u64().unwrap_or(32) as usize;
    let hash_len = digest(&h, &[])?.len();
    let mut salt = bytes_of(&arg["salt"])?;
    if salt.is_empty() {
        salt = vec![0; hash_len];
    }
    if len > 255 * hash_len {
        return Err("Invalid key length".into());
    }
    let prk = hmac(&h, &salt, &ikm)?;
    let mut out = Vec::with_capacity(len);
    let mut t = Vec::new();
    for i in 1..=len.div_ceil(hash_len) {
        let mut input = t.clone();
        input.extend_from_slice(&info);
        input.push(i as u8);
        t = hmac(&h, &prk, &input)?;
        out.extend_from_slice(&t);
    }
    out.truncate(len);
    Ok(json!({ "data": b64(&out) }))
}

/// `crypto.diffieHellman` and WebCrypto's ECDH: `{private, public}` keys.
fn ecdh(arg: &Value) -> Result<Value> {
    let private = Key::from_json(&arg["private"])?;
    let public = Key::from_json(&arg["public"])?.public()?;
    match (&private, &public) {
        (Key::EcPrivate(c1, d, _), Key::EcPublic(c2, point)) if c1 == c2 => {
            Ok(json!({ "data": b64(&ecdh_secret(*c1, d, point)?) }))
        }
        (Key::EcPrivate(..), Key::EcPublic(..)) => {
            Err("ECDH needs a private and a public key on the same curve".into())
        }
        (Key::OkpPrivate(a, k), Key::OkpPublic(b, u)) if a == b => {
            Ok(json!({ "data": b64(&a.agree(k, u)?) }))
        }
        (Key::DhPrivate(a, _, x), Key::DhPublic(b, y)) if a == b => {
            let secret = ff::dh_secret(&ff::uint(&a.p), &ff::uint(x), &ff::uint(y))?;
            Ok(json!({ "data": b64(&secret) }))
        }
        (a, b) => Err(format!(
            "Incompatible key types for Diffie-Hellman: {} and {}",
            a.type_name(),
            b.type_name()
        )),
    }
}

fn ecdh_secret(curve: Curve, d: &[u8], point: &[u8]) -> Result<Vec<u8>> {
    with_curve!(curve, c => {
        let secret = c::SecretKey::from_slice(d).map_err(|e| e.to_string())?;
        let public = c::PublicKey::from_sec1_bytes(point).map_err(|_| "Public key is not valid for specified curve".to_string())?;
        Ok(secret.diffie_hellman(&public).raw_secret_bytes().to_vec())
    })
}

/// `crypto.createECDH`: `{curve, private?, other?}` → the key pair (raw)
/// and, given another public key, the shared secret.
fn ecdh_raw(arg: &Value) -> Result<Value> {
    let curve = Curve::from_name(arg["curve"].as_str().unwrap_or_default())?;
    let d = match arg.get("private").filter(|v| !v.is_null()) {
        Some(v) => bytes_of(v)?,
        None => {
            with_curve!(curve, c => <c::SecretKey as rsa::Generate>::try_generate_from_rng(&mut rng()).map_err(|e| e.to_string())?.to_bytes().to_vec())
        }
    };
    let Key::EcPrivate(_, d, public) = ec_from_scalar(curve, &d)? else {
        return Err("Invalid EC key".into());
    };
    let compressed = with_curve!(curve, c => {
        let p = c::ecdsa::VerifyingKey::from_sec1_bytes(&public).map_err(|e| e.to_string())?;
        p.to_sec1_point(true).as_bytes().to_vec()
    });
    let secret = match arg.get("other").filter(|v| !v.is_null()) {
        Some(v) => Some(b64(&ecdh_secret(curve, &d, &bytes_of(v)?)?)),
        None => None,
    };
    Ok(json!({
        "private": b64(&d),
        "public": b64(&public),
        "compressed": b64(&compressed),
        "secret": secret,
    }))
}

/// `ECDH.convertKey`: `{curve, point, compressed}` → the point in the
/// other encoding.
fn ec_point(arg: &Value) -> Result<Value> {
    let curve = Curve::from_name(arg["curve"].as_str().unwrap_or_default())?;
    let point = bytes_of(&arg["point"])?;
    let compressed = arg["compressed"].as_bool().unwrap_or(false);
    let out = with_curve!(curve, c => {
        let p = c::ecdsa::VerifyingKey::from_sec1_bytes(&point)
            .map_err(|_| "Public key is not valid for specified curve".to_string())?;
        p.to_sec1_point(compressed).as_bytes().to_vec()
    });
    Ok(json!({ "data": b64(&out) }))
}

// ---------------------------------------------------------------------------
// zlib

/// `{op, data, level, windowBits…}`: gzip, deflate (zlib), deflateRaw,
/// their inverses, unzip (gzip or zlib) and Brotli.
fn zlib(arg: &Value) -> Result<Value> {
    use std::io::{Read, Write};
    let data = bytes_of(&arg["data"])?;
    let level = arg["level"]
        .as_i64()
        .filter(|l| (0..=9).contains(l))
        .map_or(flate2::Compression::default(), |l| {
            flate2::Compression::new(l as u32)
        });
    let io = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::InvalidData => {
            "incorrect header check".to_string()
        }
        std::io::ErrorKind::UnexpectedEof => "unexpected end of file".to_string(),
        _ => e.to_string(),
    };
    let mut out = Vec::new();
    match arg["op"].as_str().unwrap_or_default() {
        "gzip" => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), level);
            e.write_all(&data).map_err(io)?;
            out = e.finish().map_err(io)?;
        }
        "deflate" => {
            let mut e = flate2::write::ZlibEncoder::new(Vec::new(), level);
            e.write_all(&data).map_err(io)?;
            out = e.finish().map_err(io)?;
        }
        "deflateRaw" => {
            let mut e = flate2::write::DeflateEncoder::new(Vec::new(), level);
            e.write_all(&data).map_err(io)?;
            out = e.finish().map_err(io)?;
        }
        "gunzip" => {
            flate2::read::MultiGzDecoder::new(&data[..])
                .read_to_end(&mut out)
                .map_err(io)?;
        }
        "inflate" => {
            flate2::read::ZlibDecoder::new(&data[..])
                .read_to_end(&mut out)
                .map_err(io)?;
        }
        "inflateRaw" => {
            flate2::read::DeflateDecoder::new(&data[..])
                .read_to_end(&mut out)
                .map_err(io)?;
        }
        "unzip" => {
            if data.starts_with(&[0x1f, 0x8b]) {
                flate2::read::MultiGzDecoder::new(&data[..])
                    .read_to_end(&mut out)
                    .map_err(io)?;
            } else {
                flate2::read::ZlibDecoder::new(&data[..])
                    .read_to_end(&mut out)
                    .map_err(io)?;
            }
        }
        "brotliCompress" => {
            let quality = arg["quality"].as_u64().unwrap_or(11).min(11) as u32;
            let window = arg["lgwin"].as_u64().unwrap_or(22).clamp(10, 24) as u32;
            brotli::CompressorReader::new(&data[..], 4096, quality, window)
                .read_to_end(&mut out)
                .map_err(io)?;
        }
        "brotliDecompress" => {
            brotli::Decompressor::new(&data[..], 4096)
                .read_to_end(&mut out)
                .map_err(|_| "Decompression failed".to_string())?;
        }
        other => return Err(format!("Unknown zlib operation {other}")),
    }
    Ok(json!({ "data": b64(&out) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(v: &[u8]) -> Value {
        b64(v)
    }

    fn get(v: &Value) -> Vec<u8> {
        bytes_of(&v["data"]).unwrap()
    }

    #[test]
    fn keys_round_trip_through_pem_der_and_jwk() {
        for spec in [
            json!({"type": "rsa", "modulusLength": 1024}),
            json!({"type": "rsa-pss", "modulusLength": 1024}),
            json!({"type": "ec", "namedCurve": "prime256v1"}),
            json!({"type": "ec", "namedCurve": "secp384r1"}),
            json!({"type": "ec", "namedCurve": "secp521r1"}),
            json!({"type": "ed25519"}),
        ] {
            let pair = generate(&spec).unwrap();
            let private = &pair["private"];
            let public = &pair["public"];
            assert_eq!(private["type"], spec["type"]);
            for (key, kinds) in [
                (private, vec!["pkcs8", "pkcs1", "sec1"]),
                (public, vec!["spki", "pkcs1"]),
            ] {
                for kind in kinds {
                    let Ok(pem) = export(&json!({"key": key, "format": "pem", "type": kind}))
                    else {
                        continue;
                    };
                    let back =
                        import(&json!({"kind": key["kind"], "format": "pem", "data": pem["pem"]}))
                            .unwrap();
                    if spec["type"] != "rsa-pss" || kind != "pkcs1" {
                        assert_eq!(back["der"], key["der"], "{spec} {kind}");
                    }
                }
                let jwk = export(&json!({"key": key, "format": "jwk"})).unwrap();
                let back =
                    import(&json!({"kind": key["kind"], "format": "jwk", "jwk": jwk["jwk"]}))
                        .unwrap();
                if spec["type"] != "rsa-pss" {
                    assert_eq!(back["der"], key["der"], "{spec} jwk");
                }
            }
            // The public key from the private one.
            let derived = import(&json!({"kind": "public", "format": "der", "type": "pkcs8", "data": private["der"]})).unwrap();
            assert_eq!(derived["der"], public["der"]);
            // Sign and verify (the digest is ignored by Ed25519).
            let hash = if spec["type"] == "ed25519" {
                Value::Null
            } else {
                json!("sha256")
            };
            let sig = sign(&json!({"key": private, "hash": hash, "data": data(b"msg")})).unwrap();
            let ok = |d: &[u8]| {
                verify(&json!({"key": public, "hash": hash, "data": data(d), "signature": sig["data"]})).unwrap()["ok"] == true
            };
            assert!(ok(b"msg"), "{spec}");
            assert!(!ok(b"other"), "{spec}");
        }
    }

    #[test]
    fn ecdsa_encodings_and_known_vectors() {
        // RFC 6979 A.2.5's P-256 key.
        let d = hex("C9AFA9D845BA75166B5C215767B1D6934E50C3DB36E89B127B8A622B120F6721");
        let Key::EcPrivate(..) = ec_from_scalar(Curve::P256, &d).unwrap() else {
            panic!()
        };
        let private = ec_from_scalar(Curve::P256, &d).unwrap().to_json().unwrap();
        let jwk = export(&json!({"key": private, "format": "jwk"})).unwrap()["jwk"].clone();
        assert_eq!(
            jwk["x"],
            B64URL.encode(hex(
                "60FED4BA255A9D31C961EB74C6356D68C049B8923B61FA6CE669622E60F29FB6"
            ))
        );
        // RFC 6979: SHA-256, "sample" → deterministic (r, s).
        let sig = sign(&json!({"key": private, "hash": "sha256", "data": data(b"sample"), "dsaEncoding": "ieee-p1363"})).unwrap();
        assert_eq!(
            get(&sig),
            hex("EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8")
        );
        let der =
            sign(&json!({"key": private, "hash": "sha256", "data": data(b"sample")})).unwrap();
        assert_eq!(get(&der)[0], 0x30);
        let public = import(&json!({"kind": "public", "format": "jwk", "jwk": jwk})).unwrap();
        assert_eq!(verify(&json!({"key": public, "hash": "sha256", "data": data(b"sample"), "signature": der["data"]})).unwrap()["ok"], true);
    }

    #[test]
    fn rsa_encryption_both_ways() {
        let pair = generate(&json!({"type": "rsa", "modulusLength": 1024})).unwrap();
        for padding in ["oaep", "pkcs1"] {
            for hash in ["sha1", "sha256"] {
                let c = rsa_crypt(&json!({"op": "publicEncrypt", "key": pair["public"], "padding": padding, "oaepHash": hash, "data": data(b"secret")})).unwrap();
                let p = rsa_crypt(&json!({"op": "privateDecrypt", "key": pair["private"], "padding": padding, "oaepHash": hash, "data": c["data"]})).unwrap();
                assert_eq!(get(&p), b"secret");
            }
        }
        let c = rsa_crypt(&json!({"op": "privateEncrypt", "key": pair["private"], "padding": "pkcs1", "data": data(b"hello")})).unwrap();
        let p = rsa_crypt(&json!({"op": "publicDecrypt", "key": pair["public"], "padding": "pkcs1", "data": c["data"]})).unwrap();
        assert_eq!(get(&p), b"hello");
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn ciphers_match_known_vectors() {
        let run = |alg: &str, key: &str, iv: &str, plain: &[u8], aad: &[u8]| {
            let e = cipher(&json!({"alg": alg, "key": data(&hex(key)), "iv": data(&hex(iv)), "data": data(plain), "aad": data(aad)})).unwrap();
            let d = cipher(&json!({"alg": alg, "key": data(&hex(key)), "iv": data(&hex(iv)), "data": e["data"], "tag": e["tag"], "aad": data(aad), "decrypt": true})).unwrap();
            assert_eq!(get(&d), plain, "{alg}");
            (get(&e), e["tag"].as_str().map(|t| B64.decode(t).unwrap()))
        };
        // NIST SP 800-38A F.2.1 (CBC, first block, no padding) and F.5.1 (CTR).
        let block = hex("6bc1bee22e409f96e93d7e117393172a");
        let e = cipher(&json!({"alg": "aes-128-cbc", "key": data(&hex("2b7e151628aed2a6abf7158809cf4f3c")), "iv": data(&hex("000102030405060708090a0b0c0d0e0f")), "data": data(&block), "padding": false})).unwrap();
        assert_eq!(get(&e), hex("7649abac8119b246cee98e9b12e9197d"));
        let (ctr, _) = run(
            "aes-128-ctr",
            "2b7e151628aed2a6abf7158809cf4f3c",
            "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff",
            &block,
            b"",
        );
        assert_eq!(ctr, hex("874d6191b620e3261bef6864990db6ce"));
        // GCM test case 2 (McGrew & Viega): zero key, zero IV, one zero block.
        let (gcm, tag) = run(
            "aes-128-gcm",
            "00000000000000000000000000000000",
            "000000000000000000000000",
            &[0; 16],
            b"",
        );
        assert_eq!(gcm, hex("0388dace60b6a392f328c2b971b2fe78"));
        assert_eq!(tag.unwrap(), hex("ab6e47d42cec13bdf53a67b21257bddf"));
        run(
            "aes-256-cbc",
            &"11".repeat(32),
            &"22".repeat(16),
            b"padded text",
            b"",
        );
        run("aes-192-ecb", &"33".repeat(24), "", b"ecb", b"");
        run(
            "chacha20-poly1305",
            &"44".repeat(32),
            &"55".repeat(12),
            b"chacha",
            b"aad",
        );
        // A wrong tag fails.
        let e = cipher(&json!({"alg": "aes-256-gcm", "key": data(&[1; 32]), "iv": data(&[2; 12]), "data": data(b"x")})).unwrap();
        assert!(cipher(&json!({"alg": "aes-256-gcm", "key": data(&[1; 32]), "iv": data(&[2; 12]), "data": e["data"], "tag": data(&[0; 16]), "decrypt": true})).is_err());
    }

    #[test]
    fn kdfs_match_known_vectors() {
        // RFC 7914 §12, second vector.
        let s = scrypt(&json!({"password": data(b"password"), "salt": data(b"NaCl"), "N": 1024, "r": 8, "p": 16, "length": 64})).unwrap();
        assert_eq!(&get(&s)[..8], &hex("fdbabe1c9d347200"));
        // RFC 5869 A.1.
        let h = hkdf(&json!({"hash": "sha256", "ikm": data(&[0x0b; 22]), "salt": data(&hex("000102030405060708090a0b0c")), "info": data(&hex("f0f1f2f3f4f5f6f7f8f9")), "length": 42})).unwrap();
        assert_eq!(&get(&h)[..8], &hex("3cb25f25faacd57a"));
    }

    #[test]
    fn ecdh_agrees() {
        let a = generate(&json!({"type": "ec", "namedCurve": "P-384"})).unwrap();
        let b = generate(&json!({"type": "ec", "namedCurve": "P-384"})).unwrap();
        let ab = ecdh(&json!({"private": a["private"], "public": b["public"]})).unwrap();
        let ba = ecdh(&json!({"private": b["private"], "public": a["public"]})).unwrap();
        assert_eq!(ab, ba);
        let x = ecdh_raw(&json!({"curve": "prime256v1"})).unwrap();
        let y = ecdh_raw(&json!({"curve": "prime256v1", "other": x["public"]})).unwrap();
        let x2 = ecdh_raw(
            &json!({"curve": "prime256v1", "private": x["private"], "other": y["public"]}),
        )
        .unwrap();
        assert_eq!(x2["secret"], y["secret"]);
    }

    #[test]
    fn zlib_round_trips() {
        let text = b"hello hello hello hello".repeat(20);
        for (zip, unzip) in [
            ("gzip", "gunzip"),
            ("deflate", "inflate"),
            ("deflateRaw", "inflateRaw"),
            ("gzip", "unzip"),
            ("deflate", "unzip"),
            ("brotliCompress", "brotliDecompress"),
        ] {
            let z = zlib(&json!({"op": zip, "data": data(&text)})).unwrap();
            assert!(get(&z).len() < text.len());
            let u = zlib(&json!({"op": unzip, "data": z["data"]})).unwrap();
            assert_eq!(get(&u), text, "{zip}/{unzip}");
        }
        assert_eq!(
            zlib(&json!({"op": "inflate", "data": data(b"nope")})).unwrap_err(),
            "incorrect header check"
        );
    }
}
