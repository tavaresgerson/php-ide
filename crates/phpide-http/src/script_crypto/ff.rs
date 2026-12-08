//! Finite-field cryptography for the scripts (L-29): Diffie-Hellman
//! (`createDiffieHellman`, `getDiffieHellman` and `dh` key objects) and
//! DSA (FIPS 186-4: keys, parameter generation, signatures), on
//! `num-bigint`; primality by `crypto-primes`.
//!
//! These serve a script testing an API, not a server holding secrets:
//! the arithmetic is not constant-time.

use super::modp::MODP;
use super::{b64, bytes_of, Result};
use num_bigint::BigUint;
use serde_json::{json, Value};

pub(super) fn uint(bytes: &[u8]) -> BigUint {
    BigUint::from_bytes_be(bytes)
}

/// Big-endian, left-padded to `len` bytes (or as long as needed).
pub(super) fn be(n: &BigUint, len: usize) -> Vec<u8> {
    let raw = n.to_bytes_be();
    let raw = if raw == [0] { Vec::new() } else { raw };
    let mut out = vec![0; len.saturating_sub(raw.len())];
    out.extend(raw);
    out
}

fn random_bytes(n: usize) -> Vec<u8> {
    crate::script_node::random(n)
}

/// Uniform in `[low, high)` (reduction of 64 extra bits: no visible bias).
fn random_between(low: &BigUint, high: &BigUint) -> BigUint {
    let span = high - low;
    let len = (span.bits() as usize).div_ceil(8) + 8;
    low + uint(&random_bytes(len)) % span
}

/// An `bits`-bit number with its top bit set.
fn random_bits(bits: u64) -> BigUint {
    let len = (bits as usize).div_ceil(8);
    let mut n = uint(&random_bytes(len));
    n >>= len as u64 * 8 - bits;
    n.set_bit(bits - 1, true);
    n
}

const SMALL_PRIMES: [u32; 53] = [
    3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89, 97,
    101, 103, 107, 109, 113, 127, 131, 137, 139, 149, 151, 157, 163, 167, 173, 179, 181, 191, 193,
    197, 199, 211, 223, 227, 229, 233, 239, 241, 251,
];

pub(super) fn is_prime(n: &BigUint) -> bool {
    if n.bits() < 9 {
        let v = n.iter_u32_digits().next().unwrap_or(0);
        return v == 2
            || (v > 2
                && v % 2 == 1
                && SMALL_PRIMES
                    .iter()
                    .all(|p| *p == v || !v.is_multiple_of(*p)));
    }
    if !n.bit(0)
        || SMALL_PRIMES
            .iter()
            .any(|p| (n % *p).iter_u32_digits().next().unwrap_or(0) == 0)
    {
        return false;
    }
    let bytes = n.to_bytes_be();
    let wide = crypto_bigint::BoxedUint::from_be_slice_vartime(&bytes);
    crypto_primes::is_prime(crypto_primes::Flavor::Any, &wide)
}

/// `checkPrime`: `{candidate}` → `{prime}`.
pub(super) fn check_prime(arg: &Value) -> Result<Value> {
    Ok(json!({ "prime": is_prime(&uint(&bytes_of(&arg["candidate"])?)) }))
}

/// `generatePrime`: `{bits, safe, add?, rem?}` → `{prime}`; with `add`,
/// `p % add == rem` (`rem` 1, or 3 for a safe prime, as OpenSSL's).
pub(super) fn generate_prime(arg: &Value) -> Result<Value> {
    let bits = arg["bits"].as_u64().unwrap_or(0);
    let safe = arg["safe"].as_bool().unwrap_or(false);
    if bits < if safe { 3 } else { 2 } {
        return Err("bits too small".into());
    }
    let add = arg.get("add").filter(|v| !v.is_null());
    let p = match add {
        None => {
            let flavor = if safe {
                crypto_primes::Flavor::Safe
            } else {
                crypto_primes::Flavor::Any
            };
            let mut rng = rand_core_10::UnwrapErr(super::rng());
            let p: crypto_bigint::BoxedUint =
                crypto_primes::random_prime(&mut rng, flavor, bits as u32);
            uint(&p.to_be_bytes())
        }
        Some(add) => {
            let add = uint(&bytes_of(add)?);
            let rem = match arg.get("rem").filter(|v| !v.is_null()) {
                Some(r) => uint(&bytes_of(r)?),
                None => BigUint::from(if safe { 3u8 } else { 1u8 }),
            };
            if add.bits() > bits || add == BigUint::ZERO || rem >= add {
                return Err("invalid options.add".into());
            }
            let mut found = None;
            for _ in 0..1_000_000 {
                let x = random_bits(bits);
                let p = &x - (&x % &add) + &rem;
                if p.bits() == bits && is_prime(&p) && (!safe || is_prime(&((&p - 1u8) >> 1))) {
                    found = Some(p);
                    break;
                }
            }
            found.ok_or("No prime satisfies options.add and options.rem")?
        }
    };
    Ok(json!({ "prime": b64(&be(&p, 0)) }))
}

// ---------------------------------------------------------------------------
// Diffie-Hellman

/// A MODP group's prime.
fn modp(name: &str) -> Option<BigUint> {
    MODP.iter()
        .find(|(n, _)| *n == name)
        .and_then(|(_, hex)| BigUint::parse_bytes(hex.as_bytes(), 16))
}

/// The private key size: OpenSSL's short exponents (twice the security
/// strength) for the RFC 3526 groups it knows, else the prime's size.
fn private_bits(p: &BigUint) -> u64 {
    let known = MODP[3..]
        .iter()
        .any(|(_, hex)| BigUint::parse_bytes(hex.as_bytes(), 16).as_ref() == Some(p));
    match (known, p.bits()) {
        (true, 2048) => 224,
        (true, 3072) => 256,
        (true, 4096) => 304,
        (true, 6144) => 352,
        (true, 8192) => 400,
        (_, bits) => bits - 1,
    }
}

/// `{group}` → `{prime, generator}`.
pub(super) fn dh_group(arg: &Value) -> Result<Value> {
    let p = modp(arg["group"].as_str().unwrap_or_default()).ok_or("Unknown DH group")?;
    Ok(json!({ "prime": b64(&be(&p, 0)), "generator": b64(&[2]) }))
}

/// `{bits, generator}` → a new safe prime (`createDiffieHellman(bits)`),
/// with OpenSSL's residues so the generator suits it.
pub(super) fn dh_generate(arg: &Value) -> Result<Value> {
    let bits = arg["bits"].as_u64().unwrap_or(0);
    if !(512..=10000).contains(&bits) {
        return Err("Invalid DH parameters".into());
    }
    let g = uint(&bytes_of(&arg["generator"])?);
    if g <= BigUint::from(1u8) {
        return Err("bad generator".into());
    }
    let (modulus, residue) = match g.iter_u32_digits().next() {
        Some(2) if g.bits() < 3 => (24u32, 23u32),
        Some(5) if g.bits() < 4 => (60, 59),
        _ => (12, 11),
    };
    let mut rng = rand_core_10::UnwrapErr(super::rng());
    loop {
        let p: crypto_bigint::BoxedUint =
            crypto_primes::random_prime(&mut rng, crypto_primes::Flavor::Safe, bits as u32);
        let p = uint(&p.to_be_bytes());
        if &p % modulus == BigUint::from(residue) {
            return Ok(json!({ "prime": b64(&be(&p, 0)), "generator": b64(&be(&g, 0)) }));
        }
    }
}

/// `{prime, generator}` → `{verifyError}` (OpenSSL's `DH_check` flags);
/// an unusable generator is an error, as it is in Node.
pub(super) fn dh_check(arg: &Value) -> Result<Value> {
    let p = uint(&bytes_of(&arg["prime"])?);
    let g = uint(&bytes_of(&arg["generator"])?);
    if g <= BigUint::from(1u8) || g >= p {
        return Err("bad generator".into());
    }
    let mut flags = 0;
    if p.bits() < 512 {
        flags |= 0x80; // DH_MODULUS_TOO_SMALL
    }
    if p.bits() > 10000 {
        flags |= 0x100; // DH_MODULUS_TOO_LARGE
    }
    if !is_prime(&p) {
        flags |= 0x01; // DH_CHECK_P_NOT_PRIME
    } else if !is_prime(&((&p - 1u8) >> 1)) {
        flags |= 0x02; // DH_CHECK_P_NOT_SAFE_PRIME
    }
    Ok(json!({ "verifyError": flags }))
}

/// A private key (new when not given) and its public key.
pub(super) fn dh_pair(p: &BigUint, g: &BigUint, private: Option<BigUint>) -> (BigUint, BigUint) {
    let x = private.unwrap_or_else(|| {
        let bits = private_bits(p);
        random_between(&BigUint::from(2u8), &(BigUint::from(1u8) << bits))
    });
    let y = g.modpow(&x, p);
    (x, y)
}

/// `{prime, generator, private?}` → `{private, public}`.
pub(super) fn dh_keys(arg: &Value) -> Result<Value> {
    let p = uint(&bytes_of(&arg["prime"])?);
    let g = uint(&bytes_of(&arg["generator"])?);
    let private = match arg.get("private").filter(|v| !v.is_null()) {
        Some(v) => Some(uint(&bytes_of(v)?)),
        None => None,
    };
    let (x, y) = dh_pair(&p, &g, private);
    Ok(json!({ "private": b64(&be(&x, 0)), "public": b64(&be(&y, 0)) }))
}

/// The shared secret, padded to the prime's size (as Node gives it).
pub(super) fn dh_secret(p: &BigUint, x: &BigUint, other: &BigUint) -> Result<Vec<u8>> {
    if *other <= BigUint::from(1u8) {
        return Err("Supplied key is too small".into());
    }
    if *other >= p - 1u8 {
        return Err("Supplied key is too large".into());
    }
    Ok(be(&other.modpow(x, p), (p.bits() as usize).div_ceil(8)))
}

/// `{prime, private, other}` → `{secret}`.
pub(super) fn dh_compute(arg: &Value) -> Result<Value> {
    let p = uint(&bytes_of(&arg["prime"])?);
    let x = uint(&bytes_of(&arg["private"])?);
    let other = uint(&bytes_of(&arg["other"])?);
    Ok(json!({ "secret": b64(&dh_secret(&p, &x, &other)?) }))
}

// ---------------------------------------------------------------------------
// DSA

/// The domain parameters (`q` empty for Diffie-Hellman).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Params {
    pub p: Vec<u8>,
    pub q: Vec<u8>,
    pub g: Vec<u8>,
}

/// FIPS 186-4 A.1.1.2-style probable primes: `q` of `n` bits, then
/// `p = k·2q + 1` of `l` bits; `g = h^((p-1)/q)`.
pub(super) fn dsa_params(l: u64, n: u64) -> Result<Params> {
    if l < 1024 || !matches!(n, 160 | 224 | 256) || n >= l {
        return Err("bad ffc parameters".into());
    }
    let q = loop {
        let mut c = random_bits(n);
        c.set_bit(0, true);
        if is_prime(&c) {
            break c;
        }
    };
    let two_q = &q << 1u8;
    let p = loop {
        let x = random_bits(l);
        let c = &x % &two_q;
        let p = x - c + 1u8;
        if p.bits() == l && is_prime(&p) {
            break p;
        }
    };
    let e = (&p - 1u8) / &q;
    let mut h = BigUint::from(2u8);
    let g = loop {
        let g = h.modpow(&e, &p);
        if g > BigUint::from(1u8) {
            break g;
        }
        h += 1u8;
    };
    Ok(Params {
        p: be(&p, 0),
        q: be(&q, 0),
        g: be(&g, 0),
    })
}

/// A private key `x` in `[1, q)`.
pub(super) fn dsa_private(params: &Params) -> Vec<u8> {
    be(&random_between(&BigUint::from(1u8), &uint(&params.q)), 0)
}

/// `g^x mod p`: DSA's and Diffie-Hellman's public key.
pub(super) fn public_of(p: &[u8], g: &[u8], x: &[u8]) -> Vec<u8> {
    be(&uint(g).modpow(&uint(x), &uint(p)), 0)
}

/// The leftmost `min(N, outlen)` bits of the digest, as a number.
fn truncated(hash: &[u8], q: &BigUint) -> BigUint {
    let z = uint(hash);
    let n = q.bits();
    let out = hash.len() as u64 * 8;
    if out > n {
        z >> (out - n)
    } else {
        z
    }
}

/// `(r, s)` over a digest.
pub(super) fn dsa_sign(params: &Params, x: &[u8], hash: &[u8]) -> (BigUint, BigUint) {
    let (p, q, g) = (uint(&params.p), uint(&params.q), uint(&params.g));
    let x = uint(x);
    let z = truncated(hash, &q);
    loop {
        let k = random_between(&BigUint::from(1u8), &q);
        let r = g.modpow(&k, &p) % &q;
        if r == BigUint::ZERO {
            continue;
        }
        let Some(k_inv) = k.modinv(&q) else { continue };
        let s = (k_inv * (&z + &x * &r)) % &q;
        if s != BigUint::ZERO {
            return (r, s);
        }
    }
}

pub(super) fn dsa_verify(params: &Params, y: &[u8], hash: &[u8], r: &BigUint, s: &BigUint) -> bool {
    let (p, q, g) = (uint(&params.p), uint(&params.q), uint(&params.g));
    let zero = BigUint::ZERO;
    if *r == zero || *s == zero || *r >= q || *s >= q {
        return false;
    }
    let Some(w) = s.modinv(&q) else { return false };
    let z = truncated(hash, &q);
    let u1 = (&z * &w) % &q;
    let u2 = (r * &w) % &q;
    let v = (g.modpow(&u1, &p) * uint(y).modpow(&u2, &p)) % &p % &q;
    v == *r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modp_groups_are_safe_primes() {
        for (name, bits) in [("modp1", 768), ("modp2", 1024), ("modp14", 2048)] {
            let p = modp(name).unwrap();
            assert_eq!(p.bits(), bits);
            assert!(is_prime(&p) && is_prime(&((&p - 1u8) >> 1)), "{name}");
        }
        assert_eq!(MODP.len(), 8);
        assert!(MODP
            .iter()
            .all(|(_, h)| BigUint::parse_bytes(h.as_bytes(), 16).is_some()));
        let check = |p: &[u8], g: u8| {
            dh_check(&json!({"prime": b64(p), "generator": b64(&[g])}))
                .map(|v| v["verifyError"].clone())
        };
        // Node's: 0xffffffffffffffc5 is prime, but small and not safe;
        // 23 = 2·11 + 1 is safe, but small.
        assert_eq!(
            check(&be(&BigUint::from(0xffffffffffffffc5u64), 0), 2).unwrap(),
            0x82
        );
        assert_eq!(check(&[23], 5).unwrap(), 0x80);
        assert_eq!(check(&[24], 5).unwrap(), 0x81);
        assert!(check(&[23], 1).is_err());
    }

    #[test]
    fn diffie_hellman_agrees() {
        let p = modp("modp2").unwrap();
        let g = BigUint::from(2u8);
        let (xa, ya) = dh_pair(&p, &g, None);
        let (xb, yb) = dh_pair(&p, &g, None);
        assert_eq!(
            dh_secret(&p, &xa, &yb).unwrap(),
            dh_secret(&p, &xb, &ya).unwrap()
        );
        assert_eq!(dh_secret(&p, &xa, &yb).unwrap().len(), 128);
        assert_eq!(
            dh_secret(&p, &xa, &BigUint::from(1u8)).unwrap_err(),
            "Supplied key is too small"
        );
        assert_eq!(
            dh_secret(&p, &xa, &p).unwrap_err(),
            "Supplied key is too large"
        );
        assert_eq!(private_bits(&modp("modp14").unwrap()), 224);
    }

    #[test]
    fn dsa_signs_and_verifies() {
        let params = dsa_params(1024, 160).unwrap();
        assert_eq!(uint(&params.p).bits(), 1024);
        assert_eq!(uint(&params.q).bits(), 160);
        let x = dsa_private(&params);
        let y = public_of(&params.p, &params.g, &x);
        let hash = crate::script_node::hash("sha256", b"message").unwrap();
        let (r, s) = dsa_sign(&params, &x, &hash);
        assert!(dsa_verify(&params, &y, &hash, &r, &s));
        let other = crate::script_node::hash("sha256", b"other").unwrap();
        assert!(!dsa_verify(&params, &y, &other, &r, &s));
        assert!(dsa_params(512, 160).is_err());
    }
}
