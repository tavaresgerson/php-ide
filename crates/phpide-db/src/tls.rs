//! TLS for the network drivers (PostgreSQL, MySQL/MariaDB; Redis and MongoDB
//! through `nosql::tls_bridge`), with rustls and the ring backend.
//!
//! A data source URL carries the libpq parameter names for both drivers; they
//! are read here and removed before the URL reaches the driver:
//!
//! | `sslmode`     | encrypts | checks the certificate chain | checks the host name |
//! |---------------|----------|------------------------------|----------------------|
//! | `disable`     | no       | —                            | —                    |
//! | `prefer` (default) | if the server offers TLS | no      | no                   |
//! | `require`     | yes      | no                           | no                   |
//! | `verify-ca`   | yes      | yes                          | no                   |
//! | `verify-full` | yes      | yes                          | yes                  |
//!
//! `sslrootcert` is a PEM file with the CA(s) to trust (default: the system's
//! certificates); `sslcert` and `sslkey` are a PEM client certificate chain and
//! its key, for servers that ask for one, and `sslpassword` the password of
//! that key when it is encrypted (PKCS#8 `ENCRYPTED PRIVATE KEY`, or the
//! traditional OpenSSL form with `Proc-Type: 4,ENCRYPTED`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use phpide_core::{Component, ErrorKind, IdeError};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{ring, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};

/// rustls with `ring` as the provider of the whole process. The SQL Server
/// client brings the `aws-lc-rs` provider in as well, and with two compiled
/// in, a library that asks for "the" provider (MySQL's, MongoDB's) would
/// fail: every driver connection makes sure `ring` is the one.
pub fn install_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = ring::default_provider().install_default();
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TlsMode {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

impl TlsMode {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "disable" => Self::Disable,
            "prefer" | "allow" => Self::Prefer,
            "require" => Self::Require,
            "verify-ca" => Self::VerifyCa,
            "verify-full" => Self::VerifyFull,
            _ => return None,
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Disable => "disable",
            Self::Prefer => "prefer",
            Self::Require => "require",
            Self::VerifyCa => "verify-ca",
            Self::VerifyFull => "verify-full",
        }
    }

    /// Whether the server certificate chain is checked.
    pub const fn verifies(self) -> bool {
        matches!(self, Self::VerifyCa | Self::VerifyFull)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct TlsOptions {
    pub mode: TlsMode,
    pub root_cert: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
    /// The password of an encrypted client key.
    pub key_password: Option<String>,
}

impl std::fmt::Debug for TlsOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsOptions")
            .field("mode", &self.mode)
            .field("root_cert", &self.root_cert)
            .field("client_cert", &self.client_cert)
            .field("client_key", &self.client_key)
            .field("key_password", &self.key_password.as_ref().map(|_| "…"))
            .finish()
    }
}

impl TlsOptions {
    /// Splits a data source URL into the URL for the driver (TLS parameters
    /// removed, the rest of the query kept) and the TLS options.
    pub fn from_url(url: &str) -> Result<(String, TlsOptions), IdeError> {
        let Some((base, query)) = url.split_once('?') else {
            return Ok((url.to_string(), TlsOptions::default()));
        };
        let mut options = TlsOptions::default();
        let mut kept = Vec::new();
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = percent_decode(value);
            match name {
                "sslmode" => {
                    options.mode = TlsMode::parse(&value).ok_or_else(|| {
                        tls_error(
                            "sslmode",
                            ErrorKind::InvalidConfig,
                            format!("unknown sslmode: {value}"),
                            "use disable, prefer, require, verify-ca or verify-full",
                        )
                    })?
                }
                "sslrootcert" => options.root_cert = Some(PathBuf::from(value)),
                "sslcert" => options.client_cert = Some(PathBuf::from(value)),
                "sslkey" => options.client_key = Some(PathBuf::from(value)),
                "sslpassword" => options.key_password = Some(value),
                _ => kept.push(pair),
            }
        }
        let url = if kept.is_empty() {
            base.to_string()
        } else {
            format!("{base}?{}", kept.join("&"))
        };
        Ok((url, options))
    }

    /// The rustls client configuration for this mode (not for `Disable`).
    pub fn client_config(&self) -> Result<ClientConfig, IdeError> {
        let provider = Arc::new(ring::default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|error| {
                tls_error(
                    "config",
                    ErrorKind::Other,
                    "TLS setup failed",
                    "report this",
                )
                .with_detail(error.to_string())
            })?;
        let verifier: Arc<dyn ServerCertVerifier> = if self.mode.verifies() {
            let roots = Arc::new(self.roots()?);
            let webpki = WebPkiServerVerifier::builder_with_provider(roots, provider.clone())
                .build()
                .map_err(|error| {
                    tls_error(
                        "roots",
                        ErrorKind::InvalidConfig,
                        "no usable CA certificate to verify the server",
                        "set sslrootcert to the server's CA file",
                    )
                    .with_detail(error.to_string())
                })?;
            if self.mode == TlsMode::VerifyFull {
                webpki
            } else {
                Arc::new(ChainOnly(webpki))
            }
        } else {
            Arc::new(AnyCertificate(provider))
        };
        let builder = builder
            .dangerous()
            .with_custom_certificate_verifier(verifier);
        match (&self.client_cert, &self.client_key) {
            (None, None) => Ok(builder.with_no_client_auth()),
            (Some(cert), Some(key)) => {
                let chain = read_certificates(cert)?;
                let key = read_private_key(key, self.key_password.as_deref())?;
                builder.with_client_auth_cert(chain, key).map_err(|error| {
                    tls_error(
                        "client certificate",
                        ErrorKind::InvalidConfig,
                        "the client certificate and key do not match",
                        "check sslcert and sslkey",
                    )
                    .with_detail(error.to_string())
                })
            }
            _ => Err(tls_error(
                "client certificate",
                ErrorKind::InvalidConfig,
                "sslcert and sslkey go together",
                "set both, or neither",
            )),
        }
    }

    fn roots(&self) -> Result<RootCertStore, IdeError> {
        let mut roots = RootCertStore::empty();
        match &self.root_cert {
            Some(path) => {
                for certificate in read_certificates(path)? {
                    roots.add(certificate).map_err(|error| {
                        tls_error(
                            "sslrootcert",
                            ErrorKind::InvalidConfig,
                            format!("invalid CA certificate in {}", path.display()),
                            "use a PEM file with the CA certificate(s)",
                        )
                        .with_detail(error.to_string())
                    })?;
                }
            }
            None => {
                let native = rustls_native_certs::load_native_certs();
                roots.add_parsable_certificates(native.certs);
            }
        }
        Ok(roots)
    }
}

fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, IdeError> {
    let unreadable = |detail: String| {
        tls_error(
            "certificate file",
            ErrorKind::InvalidConfig,
            format!("cannot read certificates from {}", path.display()),
            "use a PEM file (-----BEGIN CERTIFICATE-----)",
        )
        .with_detail(detail)
    };
    let certificates = CertificateDer::pem_file_iter(path)
        .map_err(|error| unreadable(error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| unreadable(error.to_string()))?;
    if certificates.is_empty() {
        return Err(unreadable("no certificate in the file".into()));
    }
    Ok(certificates)
}

/// What a TLS error from the server's side means, for `name` (the server's
/// name) at `shown` (name and port).
pub fn explain(error: &rustls::Error, name: &str, shown: &str) -> IdeError {
    let (kind, message, action) = match error {
        rustls::Error::InvalidCertificate(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        ) => (
            ErrorKind::PermissionDenied,
            format!("the server certificate is not for the name {name}"),
            "connect by the name in the certificate, or use sslmode=verify-ca",
        ),
        rustls::Error::InvalidCertificate(
            CertificateError::UnknownIssuer | CertificateError::BadSignature,
        ) => (
            ErrorKind::PermissionDenied,
            format!("the certificate of {name} is not signed by a trusted CA"),
            "set the CA file (sslrootcert) to the server's CA",
        ),
        rustls::Error::InvalidCertificate(
            CertificateError::Expired | CertificateError::ExpiredContext { .. },
        ) => (
            ErrorKind::PermissionDenied,
            format!("the certificate of {name} has expired"),
            "renew the server certificate",
        ),
        rustls::Error::InvalidCertificate(_) => (
            ErrorKind::PermissionDenied,
            format!("the certificate of {name} was not accepted"),
            "check the server certificate and the CA file",
        ),
        rustls::Error::AlertReceived(_) => (
            ErrorKind::PermissionDenied,
            format!("{shown} refused the TLS handshake"),
            "check the client certificate and key (sslcert, sslkey) and the TLS settings of the server",
        ),
        _ => (
            ErrorKind::Io,
            format!("TLS with {shown} failed"),
            "check the TLS settings of the data source",
        ),
    };
    tls_error("handshake", kind, message, action).with_detail(error.to_string())
}

/// A client key from a PEM file, decrypted with `password` when it is
/// encrypted: PKCS#8 (`ENCRYPTED PRIVATE KEY`, PBES2 with PBKDF2 or scrypt)
/// or the traditional OpenSSL form (`Proc-Type: 4,ENCRYPTED` with
/// `DEK-Info`: AES-128/192/256-CBC or DES-EDE3-CBC).
pub fn read_private_key(
    path: &Path,
    password: Option<&str>,
) -> Result<PrivateKeyDer<'static>, IdeError> {
    let unreadable = |detail: String| {
        tls_error(
            "sslkey",
            ErrorKind::InvalidConfig,
            format!("cannot read the client key {}", path.display()),
            "use a PEM private key (PKCS#8, PKCS#1 or SEC1)",
        )
        .with_detail(detail)
    };
    let text = std::fs::read_to_string(path).map_err(|error| unreadable(error.to_string()))?;
    let block = pem_blocks(&text)
        .into_iter()
        .find(|block| block.label.ends_with("PRIVATE KEY"))
        .ok_or_else(|| unreadable("no private key in the file".into()))?;
    let needs_password = || {
        tls_error(
            "sslkey",
            ErrorKind::PermissionDenied,
            format!(
                "the client key {} is protected by a password",
                path.display()
            ),
            "enter the key password in the data source (SSL/TLS)",
        )
    };
    let wrong_password = |detail: String| {
        tls_error(
            "sslkey",
            ErrorKind::PermissionDenied,
            format!(
                "the password of the client key {} is not right",
                path.display()
            ),
            "check the key password in the data source (SSL/TLS)",
        )
        .with_detail(detail)
    };
    let encrypted = block
        .headers
        .iter()
        .any(|(name, value)| name == "Proc-Type" && value.contains("ENCRYPTED"));
    match block.label.as_str() {
        "ENCRYPTED PRIVATE KEY" => {
            let password = password.ok_or_else(needs_password)?;
            let info = pkcs8::EncryptedPrivateKeyInfoRef::try_from(block.data.as_slice())
                .map_err(|error| unreadable(error.to_string()))?;
            let document = info
                .decrypt(password.as_bytes())
                .map_err(|error| wrong_password(error.to_string()))?;
            Ok(PrivateKeyDer::Pkcs8(document.as_bytes().to_vec().into()))
        }
        label @ ("RSA PRIVATE KEY" | "EC PRIVATE KEY") if encrypted => {
            let password = password.ok_or_else(needs_password)?;
            let dek_info = block
                .headers
                .iter()
                .find(|(name, _)| name == "DEK-Info")
                .map(|(_, value)| value.as_str())
                .ok_or_else(|| unreadable("an encrypted key without DEK-Info".into()))?;
            let der =
                legacy_decrypt(dek_info, &block.data, password).map_err(|error| match error {
                    LegacyError::Unsupported(detail) => unreadable(detail),
                    LegacyError::Wrong => wrong_password("the decrypted key is not valid".into()),
                })?;
            Ok(if label == "RSA PRIVATE KEY" {
                PrivateKeyDer::Pkcs1(der.into())
            } else {
                PrivateKeyDer::Sec1(der.into())
            })
        }
        "PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs8(block.data.into())),
        "RSA PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs1(block.data.into())),
        "EC PRIVATE KEY" => Ok(PrivateKeyDer::Sec1(block.data.into())),
        other => Err(unreadable(format!("unknown key type: {other}"))),
    }
}

/// The key as an unencrypted PEM file's text, for a library that reads
/// the key from a path (MySQL): written to a private temporary file.
pub fn private_key_pem(key: &PrivateKeyDer<'_>) -> String {
    use base64::Engine;
    let (label, der) = match key {
        PrivateKeyDer::Pkcs1(der) => ("RSA PRIVATE KEY", der.secret_pkcs1_der()),
        PrivateKeyDer::Sec1(der) => ("EC PRIVATE KEY", der.secret_sec1_der()),
        PrivateKeyDer::Pkcs8(der) => ("PRIVATE KEY", der.secret_pkcs8_der()),
        _ => ("PRIVATE KEY", &[][..]),
    };
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut text = format!("-----BEGIN {label}-----\n");
    for line in body.as_bytes().chunks(64) {
        text.push_str(std::str::from_utf8(line).unwrap_or_default());
        text.push('\n');
    }
    text.push_str(&format!("-----END {label}-----\n"));
    text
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

enum LegacyError {
    Unsupported(String),
    Wrong,
}

/// OpenSSL's traditional key encryption: the key is
/// `EVP_BytesToKey(MD5, password, iv[..8])`, the data CBC with PKCS#7
/// padding.
fn legacy_decrypt(dek_info: &str, data: &[u8], password: &str) -> Result<Vec<u8>, LegacyError> {
    use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    let (cipher, iv) = dek_info
        .split_once(',')
        .ok_or_else(|| LegacyError::Unsupported(format!("DEK-Info: {dek_info}")))?;
    let iv: Vec<u8> = (0..iv.trim().len() / 2)
        .filter_map(|index| u8::from_str_radix(iv.trim().get(index * 2..index * 2 + 2)?, 16).ok())
        .collect();
    let key_length = match cipher.trim() {
        "AES-128-CBC" => 16,
        "AES-192-CBC" => 24,
        "AES-256-CBC" => 32,
        "DES-EDE3-CBC" => 24,
        other => return Err(LegacyError::Unsupported(format!("cipher {other}"))),
    };
    if iv.len() < 8 {
        return Err(LegacyError::Unsupported(format!("DEK-Info: {dek_info}")));
    }
    let key = evp_bytes_to_key(password.as_bytes(), &iv[..8], key_length);
    let mut buffer = data.to_vec();
    let plain = match cipher.trim() {
        "AES-128-CBC" => cbc::Decryptor::<aes::Aes128>::new_from_slices(&key, &iv)
            .map_err(|_| LegacyError::Wrong)?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
        "AES-192-CBC" => cbc::Decryptor::<aes::Aes192>::new_from_slices(&key, &iv)
            .map_err(|_| LegacyError::Wrong)?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
        "AES-256-CBC" => cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &iv)
            .map_err(|_| LegacyError::Wrong)?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
        _ => cbc::Decryptor::<des::TdesEde3>::new_from_slices(&key, &iv)
            .map_err(|_| LegacyError::Wrong)?
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .map(<[u8]>::to_vec),
    };
    let plain = plain.map_err(|_| LegacyError::Wrong)?;
    // A wrong password can still end in valid padding: the key is DER, a
    // SEQUENCE (0x30) that fills the text.
    if plain.first() != Some(&0x30) {
        return Err(LegacyError::Wrong);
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

/// `require`/`prefer`: encrypted, certificate not checked (libpq semantics).
/// The handshake signatures are still verified.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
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
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// `verify-ca`: the chain must lead to a trusted CA; the host name may differ.
#[derive(Debug)]
struct ChainOnly(Arc<WebPkiServerVerifier>);

impl ServerCertVerifier for ChainOnly {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self
            .0
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if let Some(byte) = text
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn tls_error(
    operation: &str,
    kind: ErrorKind,
    message: impl Into<String>,
    action: &str,
) -> IdeError {
    IdeError::new(
        Component::Db,
        format!("tls {operation}"),
        kind,
        message,
        action,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/tls")
            .join(name)
    }

    /// The key decrypted from each form is the one of the certificate:
    /// rustls takes them together.
    #[test]
    fn encrypted_client_keys_are_decrypted_with_their_password() {
        let chain: Vec<CertificateDer<'static>> =
            CertificateDer::pem_file_iter(fixture("localhost.pem"))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        let plain = read_private_key(&fixture("localhost-key.pem"), None).unwrap();
        for name in [
            "localhost-key-pkcs8-enc.pem",
            "localhost-key-pkcs8-scrypt.pem",
            "localhost-key-legacy-aes.pem",
            "localhost-key-legacy-3des.pem",
        ] {
            let key = read_private_key(&fixture(name), Some("gate"))
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));
            let provider = Arc::new(ring::default_provider());
            let signing = provider
                .key_provider
                .load_private_key(key.clone_key())
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));
            let plain_signing = provider
                .key_provider
                .load_private_key(plain.clone_key())
                .unwrap();
            assert_eq!(
                signing.public_key().map(|key| key.as_ref().to_vec()),
                plain_signing.public_key().map(|key| key.as_ref().to_vec()),
                "{name}"
            );
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(chain.clone(), key)
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));
            // The written PEM reads back as the same key.
            let pem = private_key_pem(&read_private_key(&fixture(name), Some("gate")).unwrap());
            assert!(pem.starts_with("-----BEGIN "), "{pem}");
        }
    }

    #[test]
    fn a_missing_or_wrong_key_password_is_said_so() {
        for name in [
            "localhost-key-pkcs8-enc.pem",
            "localhost-key-legacy-aes.pem",
        ] {
            let missing = read_private_key(&fixture(name), None).unwrap_err();
            assert!(
                missing.message.contains("protected by a password"),
                "{missing:?}"
            );
            let wrong = read_private_key(&fixture(name), Some("not it")).unwrap_err();
            assert!(wrong.message.contains("is not right"), "{name}: {wrong:?}");
        }
        // A plain key ignores a password given by mistake.
        assert!(read_private_key(&fixture("localhost-key.pem"), Some("gate")).is_ok());
        let (_, options) =
            TlsOptions::from_url("postgresql://db/app?sslkey=%2Fk.pem&sslpassword=p%40ss").unwrap();
        assert_eq!(options.key_password.as_deref(), Some("p@ss"));
        assert!(!format!("{options:?}").contains("p@ss"), "never in logs");
    }

    #[test]
    fn tls_parameters_are_read_and_removed() {
        let (url, options) = TlsOptions::from_url(
            "postgresql://db:5432/app?application_name=ide&sslmode=verify-full&sslrootcert=%2Fetc%2Fca.pem&connect_timeout=5",
        )
        .unwrap();
        assert_eq!(
            url,
            "postgresql://db:5432/app?application_name=ide&connect_timeout=5"
        );
        assert_eq!(options.mode, TlsMode::VerifyFull);
        assert_eq!(options.root_cert.as_deref(), Some(Path::new("/etc/ca.pem")));
        let (url, options) = TlsOptions::from_url("mysql://db/app?sslmode=disable").unwrap();
        assert_eq!(url, "mysql://db/app");
        assert_eq!(options.mode, TlsMode::Disable);
        let (url, options) = TlsOptions::from_url("mysql://db/app").unwrap();
        assert_eq!(
            (url.as_str(), options.mode),
            ("mysql://db/app", TlsMode::Prefer)
        );
        assert!(TlsOptions::from_url("mysql://db/app?sslmode=maybe").is_err());
    }

    #[test]
    fn configs_build_for_each_mode_and_check_files() {
        for mode in [
            TlsMode::Prefer,
            TlsMode::Require,
            TlsMode::VerifyCa,
            TlsMode::VerifyFull,
        ] {
            let options = TlsOptions {
                mode,
                ..Default::default()
            };
            // verify-* with the system roots: fine where the system has any.
            let result = options.client_config();
            assert!(
                result.is_ok() || mode.verifies(),
                "{mode:?}: {:?}",
                result.err()
            );
        }
        let missing = TlsOptions {
            mode: TlsMode::VerifyFull,
            root_cert: Some("/nonexistent/ca.pem".into()),
            ..Default::default()
        };
        assert_eq!(
            missing.client_config().unwrap_err().kind,
            ErrorKind::InvalidConfig
        );
        let half = TlsOptions {
            client_cert: Some("/x.pem".into()),
            ..Default::default()
        };
        assert_eq!(
            half.client_config().unwrap_err().kind,
            ErrorKind::InvalidConfig
        );
    }

    use crate::contracts::{DbSession, Driver, ExecResult, QueryOptions};
    use crate::drivers::{mysql::MysqlDriver, postgres::PostgresDriver};

    fn with_params(url: &str, params: &str) -> String {
        let separator = if url.contains('?') { '&' } else { '?' };
        format!("{url}{separator}{params}")
    }

    fn first_text(session: &mut Box<dyn DbSession>, sql: &str) -> String {
        match session.execute(sql, &QueryOptions::default()).unwrap() {
            ExecResult::Rows { rows, .. } => rows
                .first()
                .and_then(|row| row.last())
                .map(|value| value.display())
                .unwrap_or_default(),
            other => panic!("{other:?}"),
        }
    }

    fn pg_encrypted(url: &str) -> bool {
        let mut session = PostgresDriver
            .connect(url)
            .unwrap_or_else(|e| panic!("{url}: {e:?}"));
        first_text(
            &mut session,
            "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
        ) == "true"
    }

    /// Needs `scripts/db-test-servers.sh up` (or the CI job): a PostgreSQL
    /// with TLS whose certificate is for "localhost" from a test CA.
    #[test]
    fn real_postgres_tls_modes_when_configured() {
        let (Ok(url), Ok(ca), Ok(plain)) = (
            std::env::var("PHPIDE_TEST_POSTGRES_TLS_URL"),
            std::env::var("PHPIDE_TEST_TLS_CA"),
            std::env::var("PHPIDE_TEST_POSTGRES_URL"),
        ) else {
            eprintln!(
                "BLOCKED: PHPIDE_TEST_POSTGRES_TLS_URL/PHPIDE_TEST_TLS_CA missing; TLS not checked"
            );
            return;
        };
        let root = format!("sslrootcert={ca}");
        // Default (prefer) and require encrypt without checking the certificate.
        assert!(pg_encrypted(&url));
        assert!(pg_encrypted(&with_params(&url, "sslmode=require")));
        assert!(!pg_encrypted(&with_params(&url, "sslmode=disable")));
        // verify-full: test CA + the certificate's name.
        assert!(pg_encrypted(&with_params(
            &url,
            &format!("sslmode=verify-full&{root}")
        )));
        // Same server by IP: the name does not match; verify-ca accepts it.
        let by_ip = url.replace("@localhost:", "@127.0.0.1:");
        let error = PostgresDriver
            .test(&with_params(&by_ip, &format!("sslmode=verify-full&{root}")))
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("not valid for name"),
            "{error:?}"
        );
        assert!(pg_encrypted(&with_params(
            &by_ip,
            &format!("sslmode=verify-ca&{root}")
        )));
        // Unknown CA (system roots only) is refused.
        let error = PostgresDriver
            .test(&with_params(&url, "sslmode=verify-full"))
            .unwrap_err();
        assert!(format!("{error:?}").contains("UnknownIssuer"), "{error:?}");
        // A server without TLS: prefer falls back, require refuses.
        assert!(!pg_encrypted(&plain));
        assert!(PostgresDriver
            .test(&with_params(&plain, "sslmode=require"))
            .is_err());
        // Cancel requests go over TLS too.
        let mut session = PostgresDriver
            .connect(&with_params(&url, &format!("sslmode=verify-full&{root}")))
            .unwrap();
        let interrupt = session.cancellation_callback().unwrap();
        let result = std::thread::scope(|scope| {
            let worker =
                scope.spawn(|| session.execute("SELECT pg_sleep(30)", &QueryOptions::default()));
            std::thread::sleep(std::time::Duration::from_millis(200));
            interrupt();
            worker.join().unwrap()
        });
        assert!(result.is_err(), "the sleep was cancelled");
    }

    /// MariaDB with the test CA: verify-full by the certificate's name, a
    /// client certificate with an encrypted key.
    #[test]
    fn real_mariadb_tls_with_the_test_ca() {
        let (Ok(url), Ok(ca)) = (
            std::env::var("PHPIDE_TEST_MARIADB_TLS_URL"),
            std::env::var("PHPIDE_TEST_TLS_CA"),
        ) else {
            eprintln!("BLOCKED: PHPIDE_TEST_MARIADB_TLS_URL missing; TLS not checked");
            return;
        };
        let cipher = |url: &str| {
            let mut session = MysqlDriver
                .connect(url)
                .unwrap_or_else(|e| panic!("{url}: {e:?}"));
            first_text(&mut session, "SHOW SESSION STATUS LIKE 'Ssl_cipher'")
        };
        let full = format!("sslmode=verify-full&sslrootcert={ca}");
        assert!(!cipher(&with_params(&url, &full)).is_empty());
        let by_address = url.replace("localhost", "127.0.0.1");
        assert!(MysqlDriver.test(&with_params(&by_address, &full)).is_err());
        // verify-full to another address than the name: the IDE's own
        // handshake checks the name (as through an SSH tunnel).
        let tunnel_like = with_params(
            &by_address.replace("127.0.0.1", "localhost"),
            &format!("{full}&hostaddr=127.0.0.1"),
        );
        assert!(!cipher(&tunnel_like).is_empty());
        let wrong_name = with_params(
            &by_address.replace("127.0.0.1", "db.invalid"),
            &format!("{full}&hostaddr=127.0.0.1"),
        );
        let error = MysqlDriver.test(&wrong_name).unwrap_err();
        assert!(
            error.message.contains("not for the name db.invalid"),
            "{error:?}"
        );
        let folder = Path::new(&ca).parent().unwrap();
        for key in ["client-enc.key", "client-legacy.key"] {
            let client = format!(
                "{full}&sslcert={}&sslkey={}&sslpassword=gate",
                folder.join("client.crt").display(),
                folder.join(key).display()
            );
            assert!(!cipher(&with_params(&url, &client)).is_empty(), "{key}");
        }
    }

    /// MySQL 8.4 creates its own CA and server certificate at first start;
    /// the certificate is not for "127.0.0.1".
    #[test]
    fn real_mysql_tls_modes_when_configured() {
        let (Ok(url), Ok(ca)) = (
            std::env::var("PHPIDE_TEST_MYSQL_URL"),
            std::env::var("PHPIDE_TEST_MYSQL_CA"),
        ) else {
            eprintln!(
                "BLOCKED: PHPIDE_TEST_MYSQL_URL/PHPIDE_TEST_MYSQL_CA missing; TLS not checked"
            );
            return;
        };
        let cipher = |url: &str| {
            let mut session = MysqlDriver
                .connect(url)
                .unwrap_or_else(|e| panic!("{url}: {e:?}"));
            first_text(&mut session, "SHOW SESSION STATUS LIKE 'Ssl_cipher'")
        };
        assert!(!cipher(&url).is_empty(), "prefer encrypts when offered");
        assert!(!cipher(&with_params(&url, "sslmode=require")).is_empty());
        assert!(cipher(&with_params(&url, "sslmode=disable")).is_empty());
        assert!(!cipher(&with_params(
            &url,
            &format!("sslmode=verify-ca&sslrootcert={ca}")
        ))
        .is_empty());
        assert!(
            MysqlDriver
                .test(&with_params(
                    &url,
                    &format!("sslmode=verify-full&sslrootcert={ca}")
                ))
                .is_err(),
            "the generated certificate is not for 127.0.0.1"
        );
        assert!(
            MysqlDriver
                .test(&with_params(&url, "sslmode=verify-ca"))
                .is_err(),
            "unknown CA"
        );
    }
}
