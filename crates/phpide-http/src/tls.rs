//! TLS for the requests (L-23): rustls with the `ring` provider, the
//! system's roots and the CA certificates the IDE or the collection add
//! (or put in their place), and a client certificate chosen by the
//! request's address, as Bruno does (`clientCertificates` in `bruno.json`,
//! `config.clientCertificates` in `opencollection.yml`): a PEM certificate
//! and key, or a PKCS#12/PFX file, with a passphrase.
//!
//! The keys' decoding (PEM, PKCS#8 encrypted, OpenSSL's traditional
//! encryption) is shared with the database drivers (14.4).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore};

use crate::client::Error;

/// The certificates trusted and the client certificates offered.
#[derive(Debug, Clone, PartialEq)]
pub struct TlsOptions {
    /// PEM files with CA certificates to trust.
    pub ca_files: Vec<PathBuf>,
    /// Trust the system's CA certificates too (Bruno's "keep default CA
    /// certificates"); off, only `ca_files` are trusted.
    pub system_roots: bool,
    /// The first one whose domain matches the request's address is sent.
    pub client_certs: Vec<ClientCert>,
}

impl Default for TlsOptions {
    fn default() -> Self {
        TlsOptions {
            ca_files: Vec::new(),
            system_roots: true,
            client_certs: Vec::new(),
        }
    }
}

/// A client certificate for the addresses of `domain`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientCert {
    /// `api.example.com`, `*.example.com`, `localhost:8443`…
    pub domain: String,
    pub kind: ClientCertKind,
    /// Of the key or the PFX file (empty: none).
    pub passphrase: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientCertKind {
    /// A PEM certificate (chain) and its PEM key.
    Pem { cert: PathBuf, key: PathBuf },
    /// A PKCS#12 (PFX) file with the key and the chain.
    Pkcs12 { file: PathBuf },
}

impl ClientCert {
    pub fn matches(&self, url: &str) -> bool {
        domain_matches(&self.domain, url)
    }
}

/// Whether a client certificate's `domain` applies to `url`, as Bruno
/// tells (`cert-utils.js`): the URL, after an optional `https://` (or
/// gRPC/WebSocket scheme), starts with the domain, where `*` is any text.
pub fn domain_matches(domain: &str, url: &str) -> bool {
    let domain = domain.trim();
    if domain.is_empty() {
        return false;
    }
    let rest = ["https://", "grpc://", "grpcs://", "ws://", "wss://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme))
        .unwrap_or(url);
    glob_prefix(domain.as_bytes(), rest.as_bytes())
        || glob_prefix(domain.as_bytes(), url.as_bytes())
}

/// `pattern` (with `*`) matches the start of `text`.
fn glob_prefix(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => true,
        Some((b'*', rest)) => (0..=text.len()).any(|i| glob_prefix(rest, &text[i..])),
        Some((c, rest)) => {
            text.first().is_some_and(|t| t.eq_ignore_ascii_case(c)) && glob_prefix(rest, &text[1..])
        }
    }
}

/// A TLS error with what to do about it.
pub(crate) fn explain(text: &str, verify: bool) -> String {
    let hint = if text.contains("UnknownIssuer") || text.contains("BadSignature") {
        " — the certificate is not signed by a CA the IDE trusts: add the CA in the \
         HTTP Client's preferences (or turn Verify TLS certificates off for a test server)"
    } else if text.contains("NoApplicationProtocol") {
        " — the server does not speak the HTTP version asked for (ALPN): choose another \
         HTTP version"
    } else if text.contains("NotValidForName") {
        " — the certificate is for another name"
    } else if text.contains("Expired") {
        " — the certificate has expired"
    } else if text.contains("CertificateRequired")
        || (text.contains("HandshakeFailure") && verify)
        || text.contains("BadCertificate")
        || text.contains("UnknownCA")
    {
        " — the server wants a client certificate it accepts: add one for this domain in \
         the collection settings (Client Certificates)"
    } else {
        ""
    };
    format!("{text}{hint}")
}

/// The system's roots, read once.
fn system_roots() -> Result<Arc<RootCertStore>, Error> {
    static ROOTS: OnceLock<Result<Arc<RootCertStore>, String>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            let native = rustls_native_certs::load_native_certs();
            roots.add_parsable_certificates(native.certs);
            if roots.is_empty() {
                Err("no CA certificates found on the system".into())
            } else {
                Ok(Arc::new(roots))
            }
        })
        .clone()
        .map_err(Error::Tls)
}

/// The certificates of a PEM file.
pub fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let certs = CertificateDer::pem_file_iter(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if certs.is_empty() {
        return Err(format!("{}: no certificate in the file", path.display()));
    }
    Ok(certs)
}

fn roots(tls: &TlsOptions) -> Result<Arc<RootCertStore>, Error> {
    if tls.ca_files.is_empty() {
        return if tls.system_roots {
            system_roots()
        } else {
            Err(Error::Tls(
                "no CA certificates to trust: add a CA file or keep the system's".into(),
            ))
        };
    }
    let mut roots = if tls.system_roots {
        (*system_roots()?).clone()
    } else {
        RootCertStore::empty()
    };
    for file in &tls.ca_files {
        let certs = read_certificates(file).map_err(|e| Error::Tls(format!("CA file {e}")))?;
        let (added, _) = roots.add_parsable_certificates(certs);
        if added == 0 {
            return Err(Error::Tls(format!(
                "CA file {}: no usable CA certificate",
                file.display()
            )));
        }
    }
    Ok(Arc::new(roots))
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The client configuration for `url`: the roots (or none checked), the
/// client certificate whose domain matches, and the ALPN protocols.
pub(crate) fn client_config(
    verify: bool,
    tls: &TlsOptions,
    url: Option<&str>,
    alpn: &[&[u8]],
) -> Result<Arc<ClientConfig>, Error> {
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?;
    let builder = if verify {
        builder.with_root_certificates(roots(tls)?)
    } else {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
    };
    let cert = url.and_then(|url| tls.client_certs.iter().find(|c| c.matches(url)));
    let mut config = match cert {
        Some(cert) => {
            let (chain, key) = identity(cert)?;
            builder
                .with_client_auth_cert(chain, key)
                .map_err(|e| Error::Tls(format!("client certificate for {}: {e}", cert.domain)))?
        }
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Ok(Arc::new(config))
}

/// A server name for TLS (a host name or an IP address).
pub(crate) fn server_name(host: &str) -> Result<ServerName<'static>, Error> {
    ServerName::try_from(host.to_string()).map_err(|e| Error::Tls(e.to_string()))
}

/// The chain and key of a client certificate.
pub fn identity(
    cert: &ClientCert,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), Error> {
    let password = Some(cert.passphrase.as_str()).filter(|p| !p.is_empty());
    match &cert.kind {
        ClientCertKind::Pem { cert: file, key } => {
            let chain = read_certificates(file)
                .map_err(|e| Error::Tls(format!("client certificate {e}")))?;
            let text = std::fs::read_to_string(key)
                .map_err(|e| Error::Tls(format!("client key {}: {e}", key.display())))?;
            let key = decode_private_key(&text, password).map_err(|e| {
                Error::Tls(format!("client key {}: {}", key.display(), e.describe()))
            })?;
            Ok((chain, key))
        }
        ClientCertKind::Pkcs12 { file } => {
            let shown = file.display();
            let data =
                std::fs::read(file).map_err(|e| Error::Tls(format!("PFX file {shown}: {e}")))?;
            let store = p12_keystore::KeyStore::from_pkcs12(
                &data,
                password.unwrap_or(""),
                p12_keystore::Pkcs12ImportPolicy::Relaxed,
            )
            .map_err(|e| Error::Tls(format!("PFX file {shown}: {e} (is the passphrase right?)")))?;
            let (_, chain) = store
                .private_key_chain()
                .ok_or_else(|| Error::Tls(format!("PFX file {shown}: no private key in it")))?;
            let certs: Vec<CertificateDer<'static>> = chain
                .certs()
                .iter()
                .map(|c| CertificateDer::from(c.as_der().to_vec()))
                .collect();
            if certs.is_empty() {
                return Err(Error::Tls(format!(
                    "PFX file {shown}: no certificate for its key"
                )));
            }
            let key = PrivateKeyDer::Pkcs8(chain.key().as_der().to_vec().into());
            Ok((certs, key))
        }
    }
}

/// Accepts any certificate (Verify TLS turned off); signatures are still
/// checked.
#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Why a private key could not be read.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyError {
    /// Not a key, or a kind not supported (the detail says).
    Unreadable(String),
    /// Encrypted, and no password given.
    NeedsPassword,
    /// Encrypted, and the password does not open it.
    WrongPassword(String),
}

impl KeyError {
    pub fn describe(&self) -> String {
        match self {
            KeyError::Unreadable(detail) => format!("not a usable PEM private key ({detail})"),
            KeyError::NeedsPassword => "the key is protected by a passphrase".into(),
            KeyError::WrongPassword(_) => "the passphrase of the key is not right".into(),
        }
    }
}

/// A private key from PEM text, decrypted with `password` when it is
/// encrypted: PKCS#8 (`ENCRYPTED PRIVATE KEY`, PBES2 with PBKDF2 or scrypt)
/// or the traditional OpenSSL form (`Proc-Type: 4,ENCRYPTED` with
/// `DEK-Info`: AES-128/192/256-CBC or DES-EDE3-CBC).
pub fn decode_private_key(
    text: &str,
    password: Option<&str>,
) -> Result<PrivateKeyDer<'static>, KeyError> {
    let block = pem_blocks(text)
        .into_iter()
        .find(|block| block.label.ends_with("PRIVATE KEY"))
        .ok_or_else(|| KeyError::Unreadable("no private key in the file".into()))?;
    let encrypted = block
        .headers
        .iter()
        .any(|(name, value)| name == "Proc-Type" && value.contains("ENCRYPTED"));
    match block.label.as_str() {
        "ENCRYPTED PRIVATE KEY" => {
            let password = password.ok_or(KeyError::NeedsPassword)?;
            let info = pkcs8::EncryptedPrivateKeyInfoRef::try_from(block.data.as_slice())
                .map_err(|error| KeyError::Unreadable(error.to_string()))?;
            let document = info
                .decrypt(password.as_bytes())
                .map_err(|error| KeyError::WrongPassword(error.to_string()))?;
            Ok(PrivateKeyDer::Pkcs8(document.as_bytes().to_vec().into()))
        }
        label @ ("RSA PRIVATE KEY" | "EC PRIVATE KEY") if encrypted => {
            let password = password.ok_or(KeyError::NeedsPassword)?;
            let dek_info = block
                .headers
                .iter()
                .find(|(name, _)| name == "DEK-Info")
                .map(|(_, value)| value.as_str())
                .ok_or_else(|| KeyError::Unreadable("an encrypted key without DEK-Info".into()))?;
            let der = legacy_decrypt(dek_info, &block.data, password)?;
            Ok(if label == "RSA PRIVATE KEY" {
                PrivateKeyDer::Pkcs1(der.into())
            } else {
                PrivateKeyDer::Sec1(der.into())
            })
        }
        "PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs8(block.data.into())),
        "RSA PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs1(block.data.into())),
        "EC PRIVATE KEY" => Ok(PrivateKeyDer::Sec1(block.data.into())),
        other => Err(KeyError::Unreadable(format!("unknown key type: {other}"))),
    }
}

struct PemBlock {
    label: String,
    headers: Vec<(String, String)>,
    data: Vec<u8>,
}

/// The PEM blocks of a text, with their RFC 1421 headers.
fn pem_blocks(text: &str) -> Vec<PemBlock> {
    use base64::Engine;
    let mut blocks = Vec::new();
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        let Some(label) = line
            .strip_prefix("-----BEGIN ")
            .and_then(|rest| rest.strip_suffix("-----"))
        else {
            continue;
        };
        let end = format!("-----END {label}-----");
        let mut headers = Vec::new();
        let mut body = String::new();
        for line in lines.by_ref() {
            if line == end {
                break;
            }
            match line.split_once(": ") {
                Some((name, value)) if body.is_empty() && !name.contains(' ') => {
                    headers.push((name.to_string(), value.to_string()))
                }
                _ => body.push_str(line),
            }
        }
        if let Ok(data) = base64::engine::general_purpose::STANDARD.decode(body.as_bytes()) {
            blocks.push(PemBlock {
                label: label.to_string(),
                headers,
                data,
            });
        }
    }
    blocks
}

/// OpenSSL's traditional key encryption: the key is
/// `EVP_BytesToKey(MD5, password, iv[..8])`, the data CBC with PKCS#7
/// padding.
fn legacy_decrypt(dek_info: &str, data: &[u8], password: &str) -> Result<Vec<u8>, KeyError> {
    use aes08 as aes;
    use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    use cbc01 as cbc;
    use des08 as des;
    let unsupported = || KeyError::Unreadable(format!("DEK-Info: {dek_info}"));
    let wrong = || KeyError::WrongPassword("the decrypted key is not valid".into());
    let (cipher, iv) = dek_info.split_once(',').ok_or_else(unsupported)?;
    let iv: Vec<u8> = (0..iv.trim().len() / 2)
        .filter_map(|index| u8::from_str_radix(iv.trim().get(index * 2..index * 2 + 2)?, 16).ok())
        .collect();
    let key_length = match cipher.trim() {
        "AES-128-CBC" => 16,
        "AES-192-CBC" => 24,
        "AES-256-CBC" => 32,
        "DES-EDE3-CBC" => 24,
        other => return Err(KeyError::Unreadable(format!("cipher {other}"))),
    };
    if iv.len() < 8 {
        return Err(unsupported());
    }
    let key = evp_bytes_to_key(password.as_bytes(), &iv[..8], key_length);
    let mut buffer = data.to_vec();
    let plain = match cipher.trim() {
        "AES-128-CBC" => cbc::Decryptor::<aes::Aes128>::new_from_slices(&key, &iv)
            .map_err(|_| wrong())?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
        "AES-192-CBC" => cbc::Decryptor::<aes::Aes192>::new_from_slices(&key, &iv)
            .map_err(|_| wrong())?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
        "AES-256-CBC" => cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &iv)
            .map_err(|_| wrong())?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
        _ => cbc::Decryptor::<des::TdesEde3>::new_from_slices(&key, &iv)
            .map_err(|_| wrong())?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
    };
    let plain = plain.map_err(|_| wrong())?;
    // A wrong password can still end in valid padding: the key is DER, a
    // SEQUENCE (0x30) that fills the text.
    if plain.first() != Some(&0x30) {
        return Err(wrong());
    }
    Ok(plain)
}

fn evp_bytes_to_key(password: &[u8], salt: &[u8], length: usize) -> Vec<u8> {
    use md5::{Digest, Md5};
    let mut key = Vec::with_capacity(length + 16);
    let mut previous: Vec<u8> = Vec::new();
    while key.len() < length {
        let mut hash = Md5::new();
        hash.update(&previous);
        hash.update(password);
        hash.update(salt);
        previous = hash.finalize().to_vec();
        key.extend_from_slice(&previous);
    }
    key.truncate(length);
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_match_as_in_bruno() {
        assert!(domain_matches(
            "api.example.com",
            "https://api.example.com/v1"
        ));
        assert!(domain_matches(
            "api.example.com",
            "https://api.example.com:8443/v1"
        ));
        assert!(domain_matches("*.example.com", "https://a.b.example.com/"));
        assert!(domain_matches("localhost:8443", "https://localhost:8443/x"));
        assert!(!domain_matches(
            "localhost:8443",
            "https://localhost:9443/x"
        ));
        assert!(!domain_matches(
            "api.example.com",
            "https://web.example.com/"
        ));
        assert!(domain_matches(
            "API.example.com",
            "https://api.EXAMPLE.com/"
        ));
        assert!(!domain_matches("", "https://api.example.com/"));
    }
}
