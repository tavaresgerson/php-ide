//! Password-based encryption of private keys (L-29), as OpenSSL writes
//! them: the traditional PEM format (`Proc-Type: 4,ENCRYPTED` and
//! `DEK-Info`, key from `EVP_BytesToKey` with MD5) read and written, and
//! PKCS#8 written with the cipher asked (PBES2: PBKDF2-HMAC-SHA256, 2048
//! iterations, a 16-byte salt — Node's choices). Encrypted PKCS#8 is read
//! by the `pkcs8` crate.

use super::{oid_der, seq, tlv, Result};
use base64::Engine;

/// A CBC cipher: its key and block (IV) sizes and its PBES2 OID.
struct Cbc {
    name: &'static str,
    key: usize,
    block: usize,
    oid: &'static str,
}

const CBC: &[Cbc] = &[
    Cbc {
        name: "aes-128-cbc",
        key: 16,
        block: 16,
        oid: "2.16.840.1.101.3.4.1.2",
    },
    Cbc {
        name: "aes-192-cbc",
        key: 24,
        block: 16,
        oid: "2.16.840.1.101.3.4.1.22",
    },
    Cbc {
        name: "aes-256-cbc",
        key: 32,
        block: 16,
        oid: "2.16.840.1.101.3.4.1.42",
    },
    Cbc {
        name: "des-ede3-cbc",
        key: 24,
        block: 8,
        oid: "1.2.840.113549.3.7",
    },
    Cbc {
        name: "des-cbc",
        key: 8,
        block: 8,
        oid: "1.3.14.3.2.7",
    },
];

/// Node's and OpenSSL's names (`aes256`, `AES-256-CBC`, `des3`…).
fn find(name: &str) -> Result<&'static Cbc> {
    let lower = name.to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "aes128" => "aes-128-cbc",
        "aes192" => "aes-192-cbc",
        "aes256" => "aes-256-cbc",
        "des3" | "des-ede3-cbc" => "des-ede3-cbc",
        "des" => "des-cbc",
        other => other,
    };
    CBC.iter()
        .find(|c| c.name == canonical)
        .ok_or_else(|| format!("Unknown cipher {name}"))
}

/// CBC with PKCS#7 padding.
pub(super) fn cbc(alg: &str, key: &[u8], iv: &[u8], data: &[u8], decrypt: bool) -> Result<Vec<u8>> {
    use cipher::block_padding::Pkcs7;
    use cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
    let bad_key = |_| format!("Invalid key or IV length for {alg}");
    let bad = |_| "bad decrypt".to_string();
    macro_rules! run {
        ($c:ty) => {
            if decrypt {
                cbc::Decryptor::<$c>::new_from_slices(key, iv)
                    .map_err(bad_key)?
                    .decrypt_padded_vec::<Pkcs7>(data)
                    .map_err(bad)?
            } else {
                cbc::Encryptor::<$c>::new_from_slices(key, iv)
                    .map_err(bad_key)?
                    .encrypt_padded_vec::<Pkcs7>(data)
            }
        };
    }
    Ok(match find(alg)?.name {
        "aes-128-cbc" => run!(aes::Aes128),
        "aes-192-cbc" => run!(aes::Aes192),
        "aes-256-cbc" => run!(aes::Aes256),
        "des-ede3-cbc" => run!(des::TdesEde3),
        _ => run!(des::Des),
    })
}

/// OpenSSL's `EVP_BytesToKey` with MD5 and one iteration.
fn bytes_to_key(pass: &[u8], salt: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut prev: Vec<u8> = Vec::new();
    while out.len() < len {
        let mut input = prev.clone();
        input.extend_from_slice(pass);
        input.extend_from_slice(salt);
        prev = crate::script_node::hash("md5", &input).unwrap_or_default();
        out.extend_from_slice(&prev);
    }
    out.truncate(len);
    out
}

fn hex(s: &str) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return Err("Invalid DEK-Info IV".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "Invalid DEK-Info IV".to_string())
        })
        .collect()
}

/// Decrypts a traditional PEM body: `dek` is the `DEK-Info` value
/// (`AES-256-CBC,<IV in hex>`).
pub(super) fn decrypt_traditional(dek: &str, body: &[u8], pass: &[u8]) -> Result<Vec<u8>> {
    if pass.is_empty() {
        return Err("Passphrase required for encrypted key".into());
    }
    let (name, iv) = dek.split_once(',').ok_or("Invalid DEK-Info")?;
    let c = find(name.trim())?;
    let iv = hex(iv.trim())?;
    if iv.len() != c.block {
        return Err("Invalid DEK-Info IV".into());
    }
    let key = bytes_to_key(pass, &iv[..8], c.key);
    cbc(c.name, &key, &iv, body, true)
}

/// A traditional encrypted PEM (`openssl rsa -aes256`).
pub(super) fn encrypt_traditional(
    label: &str,
    der: &[u8],
    alg: &str,
    pass: &[u8],
) -> Result<String> {
    let c = find(alg)?;
    let iv = crate::script_node::random(c.block);
    let key = bytes_to_key(pass, &iv[..8], c.key);
    let body = cbc(c.name, &key, &iv, der, false)?;
    let iv_hex: String = iv.iter().map(|b| format!("{b:02X}")).collect();
    let b64 = super::B64.encode(body);
    let mut out = format!(
        "-----BEGIN {label}-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: {},{iv_hex}\n\n",
        c.name.to_ascii_uppercase()
    );
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    Ok(out)
}

/// An `EncryptedPrivateKeyInfo` (PBES2) for PKCS#8 DER.
pub(super) fn encrypt_pkcs8(der: &[u8], alg: &str, pass: &[u8]) -> Result<Vec<u8>> {
    const ITERATIONS: u32 = 2048;
    let c = find(alg)?;
    let salt = crate::script_node::random(16);
    let iv = crate::script_node::random(c.block);
    let key = crate::script_node::pbkdf2("sha256", pass, &salt, ITERATIONS, c.key)?;
    let encrypted = cbc(c.name, &key, &iv, der, false)?;
    let kdf = seq(&[
        oid_der("1.2.840.113549.1.5.12"),
        seq(&[
            tlv(0x04, &salt),
            super::der_uint(&ITERATIONS.to_be_bytes()),
            seq(&[oid_der("1.2.840.113549.2.9"), vec![0x05, 0x00]]),
        ]),
    ]);
    let scheme = seq(&[oid_der(c.oid), tlv(0x04, &iv)]);
    Ok(seq(&[
        seq(&[oid_der("1.2.840.113549.1.5.13"), seq(&[kdf, scheme])]),
        tlv(0x04, &encrypted),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_to_key_matches_openssl() {
        // `openssl enc -aes-256-cbc -k pass -S 0102030405060708 -md md5 -P`.
        let key = bytes_to_key(b"pass", &[1, 2, 3, 4, 5, 6, 7, 8], 48);
        let hex: String = key.iter().map(|b| format!("{b:02X}")).collect();
        assert_eq!(
            hex,
            "86A00079BEB5DCA79870668BB0C56A7EB158E10AC9A1EC44CD2FD6CCF7796367717E513CB7804E1856CD14DACE7097CF"
        );
    }

    #[test]
    fn traditional_and_pkcs8_round_trip() {
        // Any DER: the pkcs8 crate checks the decrypted document is DER.
        let der = seq(&[tlv(0x04, b"0123456789abcdef-some-key-der")]);
        for alg in [
            "aes-128-cbc",
            "aes-192-cbc",
            "aes-256-cbc",
            "des-ede3-cbc",
            "des-cbc",
        ] {
            let pem = encrypt_traditional("RSA PRIVATE KEY", &der, alg, b"pw").unwrap();
            let dek = pem
                .lines()
                .find_map(|l| l.strip_prefix("DEK-Info: "))
                .unwrap();
            let body: String = pem
                .lines()
                .skip(4)
                .take_while(|l| !l.starts_with("-----"))
                .collect();
            let body = super::super::B64.decode(body).unwrap();
            assert_eq!(
                decrypt_traditional(dek, &body, b"pw").unwrap(),
                der,
                "{alg}"
            );
            assert!(decrypt_traditional(dek, &body, b"wrong").map_or(true, |d| d != der));
            let enc = encrypt_pkcs8(&der, alg, b"pw").unwrap();
            let info = pkcs8::EncryptedPrivateKeyInfoRef::try_from(enc.as_slice()).unwrap();
            assert_eq!(
                info.decrypt(b"pw").unwrap().as_bytes(),
                der.as_slice(),
                "{alg}"
            );
        }
        assert!(encrypt_pkcs8(&der, "aes-128-xts", b"pw").is_err());
    }
}
