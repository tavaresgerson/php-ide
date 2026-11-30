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
//! its key, for servers that ask for one.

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsOptions {
    pub mode: TlsMode,
    pub root_cert: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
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
                let key = PrivateKeyDer::from_pem_file(key).map_err(|error| {
                    tls_error(
                        "sslkey",
                        ErrorKind::InvalidConfig,
                        format!("cannot read the client key {}", key.display()),
                        "use a PEM private key (PKCS#8, PKCS#1 or SEC1)",
                    )
                    .with_detail(error.to_string())
                })?;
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
