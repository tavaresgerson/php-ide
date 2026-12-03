//! SQL Server `verify-ca` (L-35). The client library always checks the
//! server's certificate against a name. One TLS handshake inside the TDS
//! PRELOGIN (TLS records travel in PRELOGIN packets until the handshake
//! ends) checks only the chain and reads the names the certificate is for;
//! the connection then checks the certificate, with the CA, against one of
//! those names. The server is checked twice by the same CA: nothing in
//! between can swap it.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use phpide_core::{Component, ErrorKind, IdeError};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::ClientConnection;

use crate::tls::{TlsMode, TlsOptions};

const TIMEOUT: Duration = Duration::from_secs(15);
const HEADER: usize = 8;
const PRELOGIN: u8 = 0x12;
/// What the server answers PRELOGIN with.
const TABULAR_RESULT: u8 = 0x04;
const ENCRYPTION: u8 = 0x01;
const ENCRYPT_NOT_SUPPORTED: u8 = 0x02;

fn error(message: impl Into<String>, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "sqlserver.tls",
        ErrorKind::PermissionDenied,
        message.into(),
        action.to_string(),
    )
}

/// The name the connection checks the certificate against under
/// `verify-ca`: `host` when the certificate is for it, else one the
/// certificate is for. `tcp` is a new connection to the server.
pub fn certificate_name(
    mut tcp: TcpStream,
    host: &str,
    shown: &str,
    options: &TlsOptions,
) -> Result<String, IdeError> {
    let io_error = |error: io::Error| {
        IdeError::new(
            Component::Db,
            "sqlserver.tls",
            ErrorKind::Io,
            format!("SQL Server at {shown} failed in the TLS handshake"),
            "check host, port and that SQL Server accepts TCP connections",
        )
        .with_detail(error.to_string())
    };
    tcp.set_read_timeout(Some(TIMEOUT)).map_err(io_error)?;
    tcp.set_write_timeout(Some(TIMEOUT)).map_err(io_error)?;
    tcp.write_all(&packet(PRELOGIN, &prelogin()))
        .map_err(io_error)?;
    let answer = read_message(&mut tcp).map_err(io_error)?;
    if option(&answer, ENCRYPTION) == Some(&[ENCRYPT_NOT_SUPPORTED][..]) {
        return Err(error(
            format!("SQL Server at {shown} does not support encryption"),
            "use sslmode=disable, or configure a certificate on the server",
        ));
    }

    let options = TlsOptions {
        mode: TlsMode::VerifyCa,
        ..options.clone()
    };
    let config = Arc::new(options.client_config()?);
    let name = ServerName::try_from(host.to_string())
        .unwrap_or_else(|_| ServerName::try_from("localhost").expect("a valid name"));
    let mut tls = ClientConnection::new(config, name)
        .map_err(|failure| crate::tls::explain(&failure, host, shown))?;
    let mut wrapped = Prelogin::new(&mut tcp);
    while tls.is_handshaking() {
        if let Err(failure) = tls.complete_io(&mut wrapped) {
            return Err(match rustls_error(&failure) {
                Some(failure) => crate::tls::explain(failure, host, shown),
                None => io_error(failure),
            });
        }
    }
    let leaf = tls
        .peer_certificates()
        .and_then(|chain| chain.first())
        .ok_or_else(|| {
            error(
                format!("SQL Server at {shown} sent no certificate"),
                "check the certificate configured on the server",
            )
        })?;
    pick_name(leaf, host).ok_or_else(|| {
        error(
            format!("the certificate of SQL Server at {shown} names no host (no subjectAltName)"),
            "use sslmode=require, or a certificate with the server's name",
        )
    })
}

fn rustls_error(error: &io::Error) -> Option<&rustls::Error> {
    error.get_ref()?.downcast_ref::<rustls::Error>()
}

/// `host` when the certificate is for it; else its first DNS name (a
/// wildcard filled in) or address.
fn pick_name(leaf: &CertificateDer<'_>, host: &str) -> Option<String> {
    let names = names(leaf);
    let matches = |name: &str| {
        name.eq_ignore_ascii_case(host)
            || name.strip_prefix("*.").is_some_and(|domain| {
                host.split_once('.').is_some_and(|(label, rest)| {
                    !label.is_empty() && rest.eq_ignore_ascii_case(domain)
                })
            })
    };
    if names.iter().any(|name| matches(name)) {
        return Some(host.to_string());
    }
    names
        .into_iter()
        .next()
        .map(|name| match name.strip_prefix("*.") {
            Some(domain) => format!("phpide.{domain}"),
            None => name,
        })
}

/// The DNS names and addresses in the certificate's subjectAltName, DNS
/// names first.
fn names(leaf: &CertificateDer<'_>) -> Vec<String> {
    use x509_cert::der::Decode;
    use x509_cert::ext::pkix::name::GeneralName;
    use x509_cert::ext::pkix::SubjectAltName;
    let Ok(certificate) = x509_cert::Certificate::from_der(leaf.as_ref()) else {
        return Vec::new();
    };
    let Ok(Some((_, SubjectAltName(names)))) = certificate.tbs_certificate.get::<SubjectAltName>()
    else {
        return Vec::new();
    };
    let mut dns = Vec::new();
    let mut addresses = Vec::new();
    for name in names {
        match name {
            GeneralName::DnsName(name) => dns.push(name.to_string()),
            GeneralName::IpAddress(octets) => {
                let bytes = octets.as_bytes();
                if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
                    addresses.push(std::net::Ipv4Addr::from(v4).to_string());
                } else if let Ok(v6) = <[u8; 16]>::try_from(bytes) {
                    addresses.push(std::net::Ipv6Addr::from(v6).to_string());
                }
            }
            _ => {}
        }
    }
    dns.extend(addresses);
    dns
}

/// PRELOGIN: version, encryption on, no instance, thread id, no MARS.
fn prelogin() -> Vec<u8> {
    let values: [&[u8]; 5] = [&[0, 0, 0, 0, 0, 0], &[1], &[0], &[0, 0, 0, 0], &[0]];
    let mut message = Vec::new();
    let mut data = Vec::new();
    let mut offset = (values.len() * 5 + 1) as u16;
    for (token, value) in values.iter().enumerate() {
        message.push(token as u8);
        message.extend_from_slice(&offset.to_be_bytes());
        message.extend_from_slice(&(value.len() as u16).to_be_bytes());
        data.extend_from_slice(value);
        offset += value.len() as u16;
    }
    message.push(0xFF);
    message.extend(data);
    message
}

/// One TDS packet, the whole message (end of message).
fn packet(kind: u8, payload: &[u8]) -> Vec<u8> {
    let length = (payload.len() + HEADER) as u16;
    let mut packet = vec![kind, 0x01];
    packet.extend_from_slice(&length.to_be_bytes());
    packet.extend_from_slice(&[0, 0, 1, 0]);
    packet.extend_from_slice(payload);
    packet
}

/// A whole message (its packets up to the end of message).
fn read_message(tcp: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut message = Vec::new();
    loop {
        let mut header = [0u8; HEADER];
        tcp.read_exact(&mut header)?;
        if header[0] != TABULAR_RESULT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("not a SQL Server answer (packet type {:#04x})", header[0]),
            ));
        }
        let length = u16::from_be_bytes([header[2], header[3]]) as usize;
        let mut payload = vec![0u8; length.saturating_sub(HEADER)];
        tcp.read_exact(&mut payload)?;
        message.extend(payload);
        if header[1] & 0x01 != 0 {
            return Ok(message);
        }
    }
}

/// The value of a PRELOGIN option.
fn option(message: &[u8], wanted: u8) -> Option<&[u8]> {
    let mut at = 0;
    while let Some(&token) = message.get(at) {
        if token == 0xFF {
            return None;
        }
        let entry = message.get(at + 1..at + 5)?;
        let offset = u16::from_be_bytes([entry[0], entry[1]]) as usize;
        let length = u16::from_be_bytes([entry[2], entry[3]]) as usize;
        if token == wanted {
            return message.get(offset..offset + length);
        }
        at += 5;
    }
    None
}

/// TLS records inside PRELOGIN packets: what is written goes out as one
/// packet on flush; what is read comes without the packet headers.
struct Prelogin<'a> {
    tcp: &'a mut TcpStream,
    out: Vec<u8>,
    remaining: usize,
}

impl<'a> Prelogin<'a> {
    fn new(tcp: &'a mut TcpStream) -> Self {
        Self {
            tcp,
            out: Vec::new(),
            remaining: 0,
        }
    }
}

impl Read for Prelogin<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            let mut header = [0u8; HEADER];
            match self.tcp.read(&mut header[..1])? {
                0 => return Ok(0),
                _ => self.tcp.read_exact(&mut header[1..])?,
            }
            if header[0] != PRELOGIN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "expected a PRELOGIN packet in the TLS handshake (type {:#04x})",
                        header[0]
                    ),
                ));
            }
            self.remaining = (u16::from_be_bytes([header[2], header[3]]) as usize)
                .checked_sub(HEADER)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short packet"))?;
            if self.remaining == 0 {
                return self.read(buffer);
            }
        }
        let wanted = buffer.len().min(self.remaining);
        let read = self.tcp.read(&mut buffer[..wanted])?;
        self.remaining -= read;
        Ok(read)
    }
}

impl Write for Prelogin<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.out.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.out.is_empty() {
            let packet = packet(PRELOGIN, &self.out);
            self.out.clear();
            self.tcp.write_all(&packet)?;
        }
        self.tcp.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prelogin_options_are_where_they_say() {
        let message = prelogin();
        assert_eq!(option(&message, ENCRYPTION), Some(&[1u8][..]));
        assert_eq!(option(&message, 0x00).map(<[u8]>::len), Some(6));
        assert_eq!(option(&message, 0x04), Some(&[0u8][..]));
        assert_eq!(option(&message, 0x09), None);
        let packet = packet(PRELOGIN, &message);
        assert_eq!(packet[0], PRELOGIN);
        assert_eq!(
            u16::from_be_bytes([packet[2], packet[3]]) as usize,
            message.len() + HEADER
        );
    }

    #[test]
    fn the_name_comes_from_the_certificate() {
        use rustls::pki_types::pem::PemObject;
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls");
        let leaf = CertificateDer::pem_file_iter(format!("{fixtures}/localhost.pem"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert!(
            names(&leaf).contains(&"localhost".to_string()),
            "{:?}",
            names(&leaf)
        );
        assert_eq!(pick_name(&leaf, "localhost").as_deref(), Some("localhost"));
        // Its address is in it too; for another name (an SSH tunnel's way):
        // one of its names, DNS first.
        assert_eq!(pick_name(&leaf, "127.0.0.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(
            pick_name(&leaf, "db.internal").as_deref(),
            Some("localhost")
        );
    }
}
