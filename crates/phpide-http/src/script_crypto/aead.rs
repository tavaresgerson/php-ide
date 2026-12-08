//! The AEAD ciphers and AES key wrap, built from the block cipher so they
//! behave as OpenSSL's (L-29): AES-GCM with an IV of any length (J0 from
//! GHASH, as SP 800-38D says) and tags cut to 4–16 bytes, ChaCha20-Poly1305
//! (RFC 8439), and AES-KW / AES-KWP (RFC 3394 / RFC 5649) with any IV.
//!
//! The ciphers are stateless here: the shim's `Cipheriv` keeps the
//! ciphertext and asks [`xor`] for the keystream at an offset on every
//! `update` (so data comes out as Node's does) and [`tag`] at `final`.

use super::{b64, bytes_of, cipher_name, Result};
use cipher::{
    BlockCipherDecrypt, BlockCipherEncrypt, KeyInit, KeyIvInit, StreamCipher, StreamCipherSeek,
};
use poly1305::universal_hash::UniversalHash;
use serde_json::{json, Value};

/// AES with the key's size.
enum Aes {
    A128(aes::Aes128),
    A192(aes::Aes192),
    A256(aes::Aes256),
}

impl Aes {
    fn new(key: &[u8], alg: &str) -> Result<Aes> {
        let bad = |_| format!("Invalid key length for {alg}");
        Ok(match key.len() {
            16 => Aes::A128(aes::Aes128::new_from_slice(key).map_err(bad)?),
            24 => Aes::A192(aes::Aes192::new_from_slice(key).map_err(bad)?),
            32 => Aes::A256(aes::Aes256::new_from_slice(key).map_err(bad)?),
            _ => return Err(format!("Invalid key length for {alg}")),
        })
    }

    fn encrypt(&self, block: &mut [u8; 16]) {
        let mut b = aes::Block::from(*block);
        match self {
            Aes::A128(c) => c.encrypt_block(&mut b),
            Aes::A192(c) => c.encrypt_block(&mut b),
            Aes::A256(c) => c.encrypt_block(&mut b),
        }
        block.copy_from_slice(&b);
    }

    fn decrypt(&self, block: &mut [u8; 16]) {
        let mut b = aes::Block::from(*block);
        match self {
            Aes::A128(c) => c.decrypt_block(&mut b),
            Aes::A192(c) => c.decrypt_block(&mut b),
            Aes::A256(c) => c.decrypt_block(&mut b),
        }
        block.copy_from_slice(&b);
    }
}

/// The key size an algorithm name asks (`aes-128-gcm`, `id-aes256-wrap`…).
fn key_size(alg: &str) -> Option<usize> {
    ["128", "192", "256"]
        .into_iter()
        .find(|bits| alg.contains(bits))
        .map(|bits| bits.parse::<usize>().unwrap_or(0) / 8)
}

fn checked_aes(alg: &str, key: &[u8]) -> Result<Aes> {
    if key_size(alg).is_some_and(|n| n != key.len()) {
        return Err("Invalid key length".into());
    }
    Aes::new(key, alg)
}

/// Constant-time comparison.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------------------
// GCM

struct Gcm {
    aes: Aes,
    h: [u8; 16],
    j0: [u8; 16],
}

impl Gcm {
    fn new(alg: &str, key: &[u8], iv: &[u8]) -> Result<Gcm> {
        let aes = checked_aes(alg, key)?;
        if iv.is_empty() {
            return Err("Invalid initialization vector".into());
        }
        let mut h = [0u8; 16];
        aes.encrypt(&mut h);
        let j0 = if iv.len() == 12 {
            let mut j = [0u8; 16];
            j[..12].copy_from_slice(iv);
            j[15] = 1;
            j
        } else {
            // GHASH(IV || 0-padding || 0^64 || [len(IV)]64).
            let mut g = ghash::GHash::new(&ghash::Key::from(h));
            g.update_padded(iv);
            let mut lens = [0u8; 16];
            lens[8..].copy_from_slice(&((iv.len() as u64) * 8).to_be_bytes());
            g.update_padded(&lens);
            g.finalize().into()
        };
        Ok(Gcm { aes, h, j0 })
    }

    /// The counter block `inc32^n(J0)`.
    fn counter(&self, n: u64) -> [u8; 16] {
        let mut block = self.j0;
        let low = u32::from_be_bytes([block[12], block[13], block[14], block[15]]);
        block[12..].copy_from_slice(&low.wrapping_add(n as u32).to_be_bytes());
        block
    }

    /// XORs the keystream from byte `offset` of the text (`inc32(J0)` is
    /// its first counter block).
    fn xor(&self, offset: u64, data: &mut [u8]) {
        let mut pos = offset;
        let mut i = 0;
        while i < data.len() {
            let mut ks = self.counter(1 + pos / 16);
            self.aes.encrypt(&mut ks);
            let skip = (pos % 16) as usize;
            let n = (16 - skip).min(data.len() - i);
            for k in 0..n {
                data[i + k] ^= ks[skip + k];
            }
            i += n;
            pos += n as u64;
        }
    }

    fn tag(&self, aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
        let mut g = ghash::GHash::new(&ghash::Key::from(self.h));
        g.update_padded(aad);
        g.update_padded(ciphertext);
        let mut lens = [0u8; 16];
        lens[..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
        lens[8..].copy_from_slice(&((ciphertext.len() as u64) * 8).to_be_bytes());
        g.update_padded(&lens);
        let s: [u8; 16] = g.finalize().into();
        let mut tag = self.j0;
        self.aes.encrypt(&mut tag);
        for (t, x) in tag.iter_mut().zip(s) {
            *t ^= x;
        }
        tag
    }
}

// ---------------------------------------------------------------------------
// ChaCha20-Poly1305

fn chacha(key: &[u8], iv: &[u8]) -> Result<chacha20::ChaCha20> {
    if key.len() != 32 {
        return Err("Invalid key length".into());
    }
    if iv.len() != 12 {
        return Err("Invalid initialization vector".into());
    }
    chacha20::ChaCha20::new_from_slices(key, iv).map_err(|_| "Invalid key or IV".to_string())
}

fn chacha_xor(key: &[u8], iv: &[u8], offset: u64, data: &mut [u8]) -> Result<()> {
    let mut c = chacha(key, iv)?;
    // Block 0 is Poly1305's key; the text starts at block 1.
    c.seek(64 + offset);
    c.apply_keystream(data);
    Ok(())
}

fn chacha_tag(key: &[u8], iv: &[u8], aad: &[u8], ciphertext: &[u8]) -> Result<[u8; 16]> {
    let mut c = chacha(key, iv)?;
    let mut poly_key = [0u8; 32];
    c.apply_keystream(&mut poly_key);
    let mut mac = poly1305::Poly1305::new(&poly1305::Key::from(poly_key));
    mac.update_padded(aad);
    mac.update_padded(ciphertext);
    let mut lens = [0u8; 16];
    lens[..8].copy_from_slice(&(aad.len() as u64).to_le_bytes());
    lens[8..].copy_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    mac.update_padded(&lens);
    Ok(mac.finalize().into())
}

/// Whether the name is an AEAD cipher.
pub(super) fn is_aead(alg: &str) -> bool {
    alg.ends_with("-gcm") || alg == "chacha20-poly1305"
}

/// The valid tag lengths (Node's: GCM 4, 8 and 12–16; ChaCha20-Poly1305 1–16).
pub(super) fn tag_length_ok(alg: &str, len: usize) -> bool {
    if alg == "chacha20-poly1305" {
        (1..=16).contains(&len)
    } else {
        matches!(len, 4 | 8 | 12..=16)
    }
}

/// The keystream applied from byte `offset`: encrypts or decrypts a piece.
pub(super) fn aead_xor(
    alg: &str,
    key: &[u8],
    iv: &[u8],
    offset: u64,
    data: &mut [u8],
) -> Result<()> {
    if alg == "chacha20-poly1305" {
        chacha_xor(key, iv, offset, data)
    } else {
        Gcm::new(alg, key, iv)?.xor(offset, data);
        Ok(())
    }
}

/// The full (16-byte) tag of the ciphertext.
pub(super) fn aead_tag(
    alg: &str,
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<[u8; 16]> {
    if alg == "chacha20-poly1305" {
        chacha_tag(key, iv, aad, ciphertext)
    } else {
        Ok(Gcm::new(alg, key, iv)?.tag(aad, ciphertext))
    }
}

/// Encrypts (giving the full tag) or decrypts (checking `expected`, of
/// any valid length) in one go, for WebCrypto and `cipher`.
pub(super) fn aead_once(
    alg: &str,
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    data: &[u8],
    expected: Option<&[u8]>,
) -> Result<(Vec<u8>, [u8; 16])> {
    let mut out = data.to_vec();
    let tag = if let Some(expected) = expected {
        let tag = aead_tag(alg, key, iv, aad, data)?;
        if !tag_length_ok(alg, expected.len()) || !same(&tag[..expected.len()], expected) {
            return Err("Unsupported state or unable to authenticate data".into());
        }
        aead_xor(alg, key, iv, 0, &mut out)?;
        tag
    } else {
        aead_xor(alg, key, iv, 0, &mut out)?;
        aead_tag(alg, key, iv, aad, &out)?
    };
    Ok((out, tag))
}

/// `{alg, key, iv, offset, data}` → `{data}`: one `update`.
pub(super) fn xor(arg: &Value) -> Result<Value> {
    let alg = &cipher_name(&arg["alg"]);
    let mut data = bytes_of(&arg["data"])?;
    aead_xor(
        alg,
        &bytes_of(&arg["key"])?,
        &bytes_of(&arg["iv"])?,
        arg["offset"].as_u64().unwrap_or(0),
        &mut data,
    )?;
    Ok(json!({ "data": b64(&data) }))
}

/// `{alg, key, iv, aad, data}` → `{tag}` (16 bytes; `final` cuts it).
pub(super) fn tag(arg: &Value) -> Result<Value> {
    let alg = &cipher_name(&arg["alg"]);
    let tag = aead_tag(
        alg,
        &bytes_of(&arg["key"])?,
        &bytes_of(&arg["iv"])?,
        &bytes_of(&arg["aad"])?,
        &bytes_of(&arg["data"])?,
    )?;
    Ok(json!({ "tag": b64(&tag) }))
}

// ---------------------------------------------------------------------------
// AES key wrap

const KW_IV: [u8; 8] = [0xa6; 8];
const KWP_IV: [u8; 4] = [0xa6, 0x59, 0x59, 0xa6];

fn blocks8(data: &[u8]) -> Vec<[u8; 8]> {
    data.chunks(8)
        .map(|c| c.try_into().unwrap_or([0; 8]))
        .collect()
}

/// RFC 3394 §2.2.1: the 64-bit blocks of `data` after the integrity block.
fn wrap_blocks(aes: &Aes, mut a: [u8; 8], data: &[u8]) -> Vec<u8> {
    let mut r = blocks8(data);
    let n = r.len() as u64;
    for j in 0..6u64 {
        for (i, ri) in r.iter_mut().enumerate() {
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&a);
            b[8..].copy_from_slice(ri);
            aes.encrypt(&mut b);
            let t = n * j + i as u64 + 1;
            for (k, y) in t.to_be_bytes().into_iter().enumerate() {
                a[k] = b[k] ^ y;
            }
            ri.copy_from_slice(&b[8..]);
        }
    }
    let mut out = a.to_vec();
    out.extend(r.concat());
    out
}

/// RFC 3394 §2.2.2: the integrity block and the blocks.
fn unwrap_blocks(aes: &Aes, data: &[u8]) -> ([u8; 8], Vec<u8>) {
    let mut a: [u8; 8] = data[..8].try_into().unwrap_or([0; 8]);
    let mut r = blocks8(&data[8..]);
    let n = r.len() as u64;
    for j in (0..6u64).rev() {
        for i in (0..r.len()).rev() {
            let t = n * j + i as u64 + 1;
            let mut b = [0u8; 16];
            for (k, y) in t.to_be_bytes().into_iter().enumerate() {
                b[k] = a[k] ^ y;
            }
            b[8..].copy_from_slice(&r[i]);
            aes.decrypt(&mut b);
            a.copy_from_slice(&b[..8]);
            r[i].copy_from_slice(&b[8..]);
        }
    }
    (a, r.concat())
}

/// Whether the name is a key-wrap cipher.
pub(super) fn is_wrap(alg: &str) -> bool {
    alg.contains("-wrap")
}

/// `id-aes*-wrap` (8-byte IV) and `id-aes*-wrap-pad` (4-byte IV).
pub(super) fn key_wrap(
    alg: &str,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
    decrypt: bool,
) -> Result<Vec<u8>> {
    let aes = checked_aes(alg, key)?;
    let failed = || "Unsupported state or unable to authenticate data".to_string();
    let bad_iv = |_| "Invalid initialization vector".to_string();
    if alg.ends_with("-pad") {
        let iv: [u8; 4] = if iv.is_empty() {
            KWP_IV
        } else {
            iv.try_into().map_err(bad_iv)?
        };
        if decrypt {
            if data.len() < 16 || !data.len().is_multiple_of(8) {
                return Err(failed());
            }
            let (a, plain) = if data.len() == 16 {
                let mut b: [u8; 16] = data.try_into().map_err(|_| failed())?;
                aes.decrypt(&mut b);
                (b[..8].try_into().unwrap_or([0; 8]), b[8..].to_vec())
            } else {
                unwrap_blocks(&aes, data)
            };
            let mli = u32::from_be_bytes([a[4], a[5], a[6], a[7]]) as usize;
            if !same(&a[..4], &iv)
                || mli > plain.len()
                || plain.len() - mli >= 8
                || plain[mli..].iter().any(|b| *b != 0)
            {
                return Err(failed());
            }
            Ok(plain[..mli].to_vec())
        } else {
            if data.is_empty() {
                return Err("Invalid input length for key wrap".into());
            }
            let mut a = [0u8; 8];
            a[..4].copy_from_slice(&iv);
            a[4..].copy_from_slice(&(data.len() as u32).to_be_bytes());
            let mut plain = data.to_vec();
            plain.resize(data.len().div_ceil(8) * 8, 0);
            if plain.len() == 8 {
                let mut b = [0u8; 16];
                b[..8].copy_from_slice(&a);
                b[8..].copy_from_slice(&plain);
                aes.encrypt(&mut b);
                Ok(b.to_vec())
            } else {
                Ok(wrap_blocks(&aes, a, &plain))
            }
        }
    } else {
        let iv: [u8; 8] = if iv.is_empty() {
            KW_IV
        } else {
            iv.try_into().map_err(bad_iv)?
        };
        if decrypt {
            if data.len() < 24 || !data.len().is_multiple_of(8) {
                return Err(failed());
            }
            let (a, plain) = unwrap_blocks(&aes, data);
            if !same(&a, &iv) {
                return Err(failed());
            }
            Ok(plain)
        } else {
            if data.len() < 16 || !data.len().is_multiple_of(8) {
                return Err(
                    "Invalid input length for key wrap: a multiple of 8 bytes, 16 at least".into(),
                );
            }
            Ok(wrap_blocks(&aes, iv, data))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn gcm_matches_the_spec_vectors() {
        // McGrew & Viega test cases 4 (96-bit IV, AAD), 5 (8-byte IV) and
        // 6 (60-byte IV).
        let key = hex("feffe9928665731c6d6a8f9467308308");
        let plain = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let gcm = "aes-128-gcm";
        let (c4, t4) = aead_once(
            gcm,
            &key,
            &hex("cafebabefacedbaddecaf888"),
            &aad,
            &plain,
            None,
        )
        .unwrap();
        assert_eq!(c4, hex("42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091"));
        assert_eq!(t4.to_vec(), hex("5bc94fbc3221a5db94fae95ae7121a47"));
        let iv6 = hex("9313225df88406e555909c5aff5269aa6a7a9538534f7da1e4c303d2a318a728c3c0c95156809539fcf0e2429a6b525416aedbf5a0de6a57a637b39b");
        let (c6, t6) = aead_once(gcm, &key, &iv6, &aad, &plain, None).unwrap();
        assert_eq!(c6, hex("8ce24998625615b603a033aca13fb894be9112a5c3a211a8ba262a3cca7e2ca701e4a9a4fba43c90ccdcb281d48c7c6fd62875d2aca417034c34aee5"));
        assert_eq!(t6.to_vec(), hex("619cc5aefffe0bfa462af43c1699d050"));
        let iv5 = hex("cafebabefacedbad");
        let c5 = hex("61353b4c2806934a777ff51fa22a4755699b2a714fcdc6f83766e5f97b6c742373806900e49f24b22b097544d4896b424989b5e1ebac0f07c23f4598");
        // A truncated (12-byte) tag.
        let (p5, _) = aead_once(
            gcm,
            &key,
            &iv5,
            &aad,
            &c5,
            Some(&hex("3612d2e79e3b0785561be14a")),
        )
        .unwrap();
        assert_eq!(p5, plain);
        assert!(aead_once(
            gcm,
            &key,
            &iv5,
            &aad,
            &c5,
            Some(&hex("3612d2e79e3b0785561be14b"))
        )
        .is_err());
        assert!(aead_once(gcm, &key, &iv5, &aad, &c5, Some(&hex("3612d2e79e"))).is_err());
        // Pieces at any offset give what one go gives.
        let mut pieces = plain.clone();
        let (a, b) = pieces.split_at_mut(7);
        aead_xor(gcm, &key, &iv6, 0, a).unwrap();
        aead_xor(gcm, &key, &iv6, 7, b).unwrap();
        assert_eq!(pieces, c6);
    }

    #[test]
    fn chacha20_poly1305_matches_rfc_8439() {
        // RFC 8439 §2.8.2.
        let key = hex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
        let iv = hex("070000004041424344454647");
        let aad = hex("50515253c0c1c2c3c4c5c6c7");
        let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let (c, t) = aead_once("chacha20-poly1305", &key, &iv, &aad, plain, None).unwrap();
        assert_eq!(&c[..16], &hex("d31a8d34648e60db7b86afbc53ef7ec2"));
        assert_eq!(t.to_vec(), hex("1ae10b594f09e26a7e902ecbd0600691"));
        let mut piece = plain[50..].to_vec();
        aead_xor("chacha20-poly1305", &key, &iv, 50, &mut piece).unwrap();
        assert_eq!(piece, c[50..]);
    }

    #[test]
    fn key_wrap_matches_rfc_3394_and_5649() {
        // RFC 3394 §4.1 and §4.6.
        let kek = hex("000102030405060708090A0B0C0D0E0F");
        let key = hex("00112233445566778899AABBCCDDEEFF");
        let w = key_wrap("id-aes128-wrap", &kek, &[], &key, false).unwrap();
        assert_eq!(w, hex("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5"));
        assert_eq!(
            key_wrap("id-aes128-wrap", &kek, &[], &w, true).unwrap(),
            key
        );
        let kek256 = hex("000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F");
        let key256 = hex("00112233445566778899AABBCCDDEEFF000102030405060708090A0B0C0D0E0F");
        assert_eq!(
            key_wrap("id-aes256-wrap", &kek256, &[], &key256, false).unwrap(),
            hex("28C9F404C4B810F4CBCCB35CFB87F8263F5786E2D80ED326CBC7F0E71A99F43BFB988B9B7A02DD21")
        );
        let mut bad = w.clone();
        bad[3] ^= 1;
        assert!(key_wrap("id-aes128-wrap", &kek, &[], &bad, true).is_err());
        // RFC 5649 §6.
        let kek = hex("5840df6e29b02af1ab493b705bf16ea1ae8338f4dcc176a8");
        let long = hex("c37b7e6492584340bed12207808941155068f738");
        let w = key_wrap("id-aes192-wrap-pad", &kek, &[], &long, false).unwrap();
        assert_eq!(
            w,
            hex("138bdeaa9b8fa7fc61f97742e72248ee5ae6ae5360d1ae6a5f54f373fa543b6a")
        );
        assert_eq!(
            key_wrap("id-aes192-wrap-pad", &kek, &[], &w, true).unwrap(),
            long
        );
        let short = hex("466f7250617369");
        let w = key_wrap("id-aes192-wrap-pad", &kek, &[], &short, false).unwrap();
        assert_eq!(w, hex("afbeb0f07dfbf5419200f2ccb50bb24f"));
        assert_eq!(
            key_wrap("id-aes192-wrap-pad", &kek, &[], &w, true).unwrap(),
            short
        );
    }
}
