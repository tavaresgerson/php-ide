//! NTLM over HTTP ([MS-NTHT], [MS-NLMP]): the messages, the handshake the
//! transport does, and the server's side for the tests.
//!
//! NTLM authenticates the connection, not the request: the NEGOTIATE
//! message, the server's CHALLENGE (`401`, `WWW-Authenticate: NTLM …`) and
//! the AUTHENTICATE message must go over one TCP connection, kept alive
//! between them. The transport does it over HTTP/1.1 only: HTTP/2 puts
//! many requests on a connection, and servers that speak NTLM (IIS) answer
//! `HTTP_1_1_REQUIRED` to it on HTTP/2 — so a request with NTLM is sent
//! with HTTP/1.1 whatever the version chosen. The same handshake answers a
//! proxy's `407` (`Proxy-Authenticate: NTLM`), on the `CONNECT` of a tunnel
//! or on the requests of plain HTTP sent to the proxy.
//!
//! The AUTHENTICATE message has NTLMv2 responses, as Windows sends them:
//! the MIC (HMAC-MD5 of the three messages with the session key, announced
//! in `MsvAvFlags`), the channel bindings of the TLS connection (Extended
//! Protection: `MsvAvChannelBindings`, the MD5 of the
//! `gss_channel_bindings_struct` with `tls-server-end-point:` and the hash
//! of the server's certificate, RFC 5929) and the service's name
//! (`MsvAvTargetName`, `HTTP/host`). A server that offers only
//! `Negotiate` gets NTLM inside SPNEGO ([`spnego`], with the
//! `mechListMIC`). NTLMv1 (and LM) only when allowed (an IDE preference,
//! off: it is weak) and the server refused NTLMv2. Kerberos is not done.

use std::collections::HashMap;
use std::sync::Mutex;

use md4::Digest;

use crate::sign::hmac_md5;

const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

pub const NEGOTIATE_UNICODE: u32 = 0x0000_0001;
pub const NEGOTIATE_OEM: u32 = 0x0000_0002;
pub const REQUEST_TARGET: u32 = 0x0000_0004;
pub const NEGOTIATE_SIGN: u32 = 0x0000_0010;
pub const NEGOTIATE_NTLM: u32 = 0x0000_0200;
pub const NEGOTIATE_ALWAYS_SIGN: u32 = 0x0000_8000;
pub const NEGOTIATE_EXTENDED_SESSIONSECURITY: u32 = 0x0008_0000;
pub const NEGOTIATE_TARGET_INFO: u32 = 0x0080_0000;

/// The flags of the NEGOTIATE message (Unicode or OEM, the target's name,
/// NTLM, extended session security), as Chromium sends them.
pub const NEGOTIATE_FLAGS: u32 = NEGOTIATE_UNICODE
    | NEGOTIATE_OEM
    | REQUEST_TARGET
    | NEGOTIATE_NTLM
    | NEGOTIATE_ALWAYS_SIGN
    | NEGOTIATE_EXTENDED_SESSIONSECURITY;

const AV_EOL: u16 = 0;
const AV_FLAGS: u16 = 6;
const AV_TIMESTAMP: u16 = 7;
const AV_TARGET_NAME: u16 = 9;
const AV_CHANNEL_BINDINGS: u16 = 10;
/// `MsvAvFlags`: the message has a MIC.
const AV_FLAG_MIC: u32 = 0x2;

/// Who authenticates: user, password, domain and this machine's name.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Credentials {
    pub user: String,
    pub password: String,
    pub domain: String,
    pub workstation: String,
    /// NTLMv1 when the server refuses NTLMv2 (weak; off by default).
    pub allow_v1: bool,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("domain", &self.domain)
            .field("workstation", &self.workstation)
            .field("allow_v1", &self.allow_v1)
            .finish_non_exhaustive()
    }
}

impl Credentials {
    /// A user written `DOMAIN\user` gives the domain when `domain` is
    /// empty; the workstation is this machine's name.
    pub fn new(user: &str, password: &str, domain: &str) -> Credentials {
        let (domain, user) = match user.split_once('\\') {
            Some((d, u)) if domain.trim().is_empty() => (d.to_string(), u.to_string()),
            _ => (domain.trim().to_string(), user.to_string()),
        };
        Credentials {
            user,
            password: password.to_string(),
            domain,
            workstation: workstation(),
            allow_v1: false,
        }
    }

    /// From a proxy URL's user and password (percent-decoded).
    pub fn from_url(url: &url::Url) -> Option<Credentials> {
        if url.username().is_empty() {
            return None;
        }
        let decode = |s: &str| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .into_owned()
        };
        Some(Credentials::new(
            &decode(url.username()),
            &decode(url.password().unwrap_or("")),
            "",
        ))
    }
}

/// This machine's name, in upper case (as Windows sends it).
fn workstation() -> String {
    let name = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_default();
    let name = name.trim().split('.').next().unwrap_or("").to_uppercase();
    if name.is_empty() {
        "WORKSTATION".into()
    } else {
        name
    }
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn from_utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16_lossy(&units)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The bytes a security buffer (length, maximum length, offset) points to.
fn field(bytes: &[u8], at: usize) -> Option<Vec<u8>> {
    let len = u16_at(bytes, at)? as usize;
    let offset = u32_at(bytes, at + 4)? as usize;
    if len == 0 {
        return Some(Vec::new());
    }
    bytes.get(offset..offset + len).map(<[u8]>::to_vec)
}

/// The AV pairs of target information, without the terminator.
fn av_pairs(info: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let (Some(id), Some(len)) = (u16_at(info, at), u16_at(info, at + 2)) {
        if id == AV_EOL {
            break;
        }
        let Some(value) = info.get(at + 4..at + 4 + len as usize) else {
            break;
        };
        out.push((id, value.to_vec()));
        at += 4 + len as usize;
    }
    out
}

fn av_bytes(pairs: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (id, value) in pairs {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&(value.len() as u16).to_le_bytes());
        out.extend_from_slice(value);
    }
    out.extend_from_slice(&[0; 4]);
    out
}

/// The NEGOTIATE message (type 1): flags, no domain or workstation.
pub fn negotiate() -> Vec<u8> {
    negotiate_with(NEGOTIATE_FLAGS)
}

pub fn negotiate_with(flags: u32) -> Vec<u8> {
    let mut m = Vec::with_capacity(32);
    m.extend_from_slice(SIGNATURE);
    m.extend_from_slice(&1u32.to_le_bytes());
    m.extend_from_slice(&flags.to_le_bytes());
    // Domain and workstation: empty, at the end of the message.
    for _ in 0..2 {
        m.extend_from_slice(&0u16.to_le_bytes());
        m.extend_from_slice(&0u16.to_le_bytes());
        m.extend_from_slice(&32u32.to_le_bytes());
    }
    m
}

/// The server's CHALLENGE message (type 2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Challenge {
    pub flags: u32,
    pub server_challenge: [u8; 8],
    pub target_name: Vec<u8>,
    /// AV pairs; empty when the server sends none.
    pub target_info: Vec<u8>,
    /// The message as received (the MIC covers it).
    pub raw: Vec<u8>,
}

impl Challenge {
    pub fn parse(bytes: &[u8]) -> Option<Challenge> {
        if bytes.get(..8)? != SIGNATURE || u32_at(bytes, 8)? != 2 {
            return None;
        }
        let flags = u32_at(bytes, 20)?;
        let server_challenge: [u8; 8] = bytes.get(24..32)?.try_into().ok()?;
        let target_name = field(bytes, 12).unwrap_or_default();
        let target_info = if bytes.len() >= 48 && flags & NEGOTIATE_TARGET_INFO != 0 {
            field(bytes, 40)?
        } else {
            Vec::new()
        };
        Some(Challenge {
            flags,
            server_challenge,
            target_name,
            target_info,
            raw: bytes.to_vec(),
        })
    }

    /// The `MsvAvTimestamp` of the target information.
    pub fn timestamp(&self) -> Option<u64> {
        av_pairs(&self.target_info)
            .into_iter()
            .find(|(id, v)| *id == AV_TIMESTAMP && v.len() == 8)
            .map(|(_, v)| u64::from_le_bytes(v.try_into().unwrap_or([0; 8])))
    }
}

/// MD4 of the password (NTOWFv1).
pub fn nt_hash(password: &str) -> [u8; 16] {
    md4::Md4::digest(utf16(password)).into()
}

/// NTOWFv2: HMAC-MD5 of the user (upper case) and the domain, keyed with
/// the MD4 of the password.
pub fn nt_owf_v2(user: &str, password: &str, domain: &str) -> [u8; 16] {
    let mut text = utf16(&user.to_uppercase());
    text.extend_from_slice(&utf16(domain));
    hmac_md5(&nt_hash(password), &text)
        .try_into()
        .expect("HMAC-MD5 gives 16 bytes")
}

/// The NTLMv2 response: NTProofStr and the "temp" it proves (client
/// challenge, time, the target information).
pub fn ntlmv2_response(
    key: &[u8; 16],
    server_challenge: &[u8; 8],
    client_challenge: &[u8; 8],
    time: u64,
    target_info: &[u8],
) -> Vec<u8> {
    let mut temp = vec![1u8, 1, 0, 0, 0, 0, 0, 0];
    temp.extend_from_slice(&time.to_le_bytes());
    temp.extend_from_slice(client_challenge);
    temp.extend_from_slice(&[0; 4]);
    temp.extend_from_slice(target_info);
    temp.extend_from_slice(&[0; 4]);
    let mut proof_input = server_challenge.to_vec();
    proof_input.extend_from_slice(&temp);
    let mut out = hmac_md5(key, &proof_input);
    out.extend_from_slice(&temp);
    out
}

/// The LMv2 response: HMAC-MD5 of both challenges, then the client's.
pub fn lmv2_response(
    key: &[u8; 16],
    server_challenge: &[u8; 8],
    client_challenge: &[u8; 8],
) -> Vec<u8> {
    let mut data = server_challenge.to_vec();
    data.extend_from_slice(client_challenge);
    let mut out = hmac_md5(key, &data);
    out.extend_from_slice(client_challenge);
    out
}

/// DES with a 7-byte key spread over 8 (the parity bits unused).
fn des(key7: &[u8], data: &[u8; 8]) -> [u8; 8] {
    use des::cipher::{BlockEncrypt, KeyInit};
    use des08 as des;
    let k = key7;
    let key = [
        k[0],
        (k[0] << 7) | (k[1] >> 1),
        (k[1] << 6) | (k[2] >> 2),
        (k[2] << 5) | (k[3] >> 3),
        (k[3] << 4) | (k[4] >> 4),
        (k[4] << 3) | (k[5] >> 5),
        (k[5] << 2) | (k[6] >> 6),
        k[6] << 1,
    ];
    let cipher = des::Des::new_from_slice(&key).expect("an 8-byte DES key");
    let mut block = des::cipher::generic_array::GenericArray::clone_from_slice(data);
    cipher.encrypt_block(&mut block);
    block.into()
}

/// DESL: the 16-byte key in three DES keys over the same 8 bytes.
pub fn desl(key: &[u8; 16], data: &[u8; 8]) -> [u8; 24] {
    let mut third = [0u8; 7];
    third[..2].copy_from_slice(&key[14..16]);
    let mut out = [0u8; 24];
    out[..8].copy_from_slice(&des(&key[..7], data));
    out[8..16].copy_from_slice(&des(&key[7..14], data));
    out[16..].copy_from_slice(&des(&third, data));
    out
}

/// LMOWFv1: the password in upper case (14 bytes) encrypting `KGS!@#$%`.
pub fn lm_owf_v1(password: &str) -> [u8; 16] {
    let mut p = [0u8; 14];
    for (i, b) in password.to_uppercase().bytes().take(14).enumerate() {
        p[i] = b;
    }
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&des(&p[..7], b"KGS!@#$%"));
    out[8..].copy_from_slice(&des(&p[7..], b"KGS!@#$%"));
    out
}

/// The NTLMv1 LM and NT responses; with extended session security (NTLM2
/// session response) when the challenge has it.
pub fn ntlmv1_responses(
    password: &str,
    challenge: &Challenge,
    client_challenge: &[u8; 8],
) -> (Vec<u8>, Vec<u8>) {
    let key = nt_hash(password);
    if challenge.flags & NEGOTIATE_EXTENDED_SESSIONSECURITY != 0 {
        let mut data = challenge.server_challenge.to_vec();
        data.extend_from_slice(client_challenge);
        let hash = md5::Md5::digest(&data);
        let mut lm = client_challenge.to_vec();
        lm.extend_from_slice(&[0; 16]);
        let session: [u8; 8] = hash[..8].try_into().expect("8 bytes");
        (lm, desl(&key, &session).to_vec())
    } else {
        (
            desl(&lm_owf_v1(password), &challenge.server_challenge).to_vec(),
            desl(&key, &challenge.server_challenge).to_vec(),
        )
    }
}

// ---------------------------------------------------------------------------
// Channel bindings (Extended Protection for Authentication).

/// The MD5 of the `gss_channel_bindings_struct` with `application_data`
/// (no addresses): `MsvAvChannelBindings`.
pub fn channel_bindings_hash(application_data: &[u8]) -> [u8; 16] {
    let mut s = vec![0u8; 16];
    s.extend_from_slice(&(application_data.len() as u32).to_le_bytes());
    s.extend_from_slice(application_data);
    md5::Md5::digest(&s).into()
}

/// A DER element at `at`: its tag and where its content is.
fn der_at(bytes: &[u8], at: usize) -> Option<(u8, usize, usize)> {
    let tag = *bytes.get(at)?;
    let first = *bytes.get(at + 1)?;
    let (len, start) = if first < 0x80 {
        (first as usize, at + 2)
    } else {
        let n = (first & 0x7f) as usize;
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *bytes.get(at + 2 + i)? as usize;
        }
        (len, at + 2 + n)
    };
    (start + len <= bytes.len()).then_some((tag, start, start + len))
}

/// The hash of a certificate for `tls-server-end-point` (RFC 5929 4.1):
/// its signature's hash, SHA-256 for MD5 and SHA-1 (and the rest).
pub fn certificate_hash(der: &[u8]) -> Vec<u8> {
    let oid = (|| {
        let (_, cert, _) = der_at(der, 0)?;
        let (_, _, tbs_end) = der_at(der, cert)?;
        let (_, alg, _) = der_at(der, tbs_end)?;
        let (tag, start, end) = der_at(der, alg)?;
        (tag == 0x06).then(|| der[start..end].to_vec())
    })()
    .unwrap_or_default();
    const SHA384: [&[u8]; 2] = [
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c],
        &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03],
    ];
    const SHA512: [&[u8]; 2] = [
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d],
        &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04],
    ];
    if SHA384.contains(&oid.as_slice()) {
        sha2::Sha384::digest(der).to_vec()
    } else if SHA512.contains(&oid.as_slice()) {
        sha2::Sha512::digest(der).to_vec()
    } else {
        crate::sign::sha256(der)
    }
}

/// The channel bindings of a TLS connection to a server with this
/// certificate (DER).
pub fn tls_server_end_point(certificate: &[u8]) -> [u8; 16] {
    let mut data = b"tls-server-end-point:".to_vec();
    data.extend_from_slice(&certificate_hash(certificate));
    channel_bindings_hash(&data)
}

/// What an AUTHENTICATE message binds to: the service (`HTTP/host`) and the
/// TLS channel (`None`: not TLS, sixteen zero bytes).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Binding {
    pub spn: Option<String>,
    pub channel: Option<[u8; 16]>,
}

// ---------------------------------------------------------------------------
// AUTHENTICATE.

/// An AUTHENTICATE message and the session key (MIC, signatures).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authenticated {
    pub message: Vec<u8>,
    pub session_key: [u8; 16],
}

/// The header (64 bytes, or 88 with the version and the MIC) and the
/// payloads: LM and NT responses, domain, user, workstation; no session
/// key.
fn authenticate_message(
    flags: u32,
    lm: &[u8],
    nt: &[u8],
    credentials: &Credentials,
    with_mic: bool,
) -> Vec<u8> {
    let header = if with_mic { 88u32 } else { 64 };
    let domain = utf16(&credentials.domain);
    let user = utf16(&credentials.user);
    let workstation = utf16(&credentials.workstation);
    let payloads: [&[u8]; 5] = [lm, nt, &domain, &user, &workstation];
    let mut m = Vec::new();
    m.extend_from_slice(SIGNATURE);
    m.extend_from_slice(&3u32.to_le_bytes());
    let mut offset = header;
    for p in payloads {
        m.extend_from_slice(&(p.len() as u16).to_le_bytes());
        m.extend_from_slice(&(p.len() as u16).to_le_bytes());
        m.extend_from_slice(&offset.to_le_bytes());
        offset += p.len() as u32;
    }
    // The session key: empty, at the payloads' start.
    m.extend_from_slice(&[0; 4]);
    m.extend_from_slice(&header.to_le_bytes());
    m.extend_from_slice(&flags.to_le_bytes());
    if with_mic {
        // Version (none) and the MIC, filled afterwards.
        m.extend_from_slice(&[0; 24]);
    }
    for p in payloads {
        m.extend_from_slice(p);
    }
    m
}

/// The flags of an AUTHENTICATE message (Chromium's: the negotiated ones
/// but the request for the target's name).
fn authenticate_flags(extra: u32) -> u32 {
    (NEGOTIATE_FLAGS & !REQUEST_TARGET) | extra
}

/// The NTLMv2 AUTHENTICATE message, with the MIC over `negotiate`, the
/// challenge and itself, the channel bindings and the service's name. The
/// LM response is empty (zeros), as Windows and Chromium send with NTLMv2.
pub fn authenticate_v2(
    credentials: &Credentials,
    negotiate: &[u8],
    challenge: &Challenge,
    client_challenge: [u8; 8],
    time: u64,
    binding: &Binding,
    extra_flags: u32,
) -> Authenticated {
    let key = nt_owf_v2(
        &credentials.user,
        &credentials.password,
        &credentials.domain,
    );
    let time = challenge.timestamp().unwrap_or(time);
    let received = av_pairs(&challenge.target_info);
    let server_flags = received
        .iter()
        .find(|(id, v)| *id == AV_FLAGS && v.len() == 4)
        .map(|(_, v)| u32::from_le_bytes(v.clone().try_into().unwrap_or([0; 4])))
        .unwrap_or(0);
    let mut pairs: Vec<(u16, Vec<u8>)> = received
        .into_iter()
        .filter(|(id, _)| !matches!(*id, AV_FLAGS | AV_CHANNEL_BINDINGS | AV_TARGET_NAME))
        .collect();
    pairs.push((
        AV_FLAGS,
        (server_flags | AV_FLAG_MIC).to_le_bytes().to_vec(),
    ));
    pairs.push((
        AV_CHANNEL_BINDINGS,
        binding.channel.unwrap_or([0; 16]).to_vec(),
    ));
    if let Some(spn) = &binding.spn {
        pairs.push((AV_TARGET_NAME, utf16(spn)));
    }
    let info = av_bytes(&pairs);
    let nt = ntlmv2_response(
        &key,
        &challenge.server_challenge,
        &client_challenge,
        time,
        &info,
    );
    let session_key: [u8; 16] = hmac_md5(&key, &nt[..16]).try_into().expect("16 bytes");
    let mut message = authenticate_message(
        authenticate_flags(extra_flags),
        &[0; 24],
        &nt,
        credentials,
        true,
    );
    let mut all = negotiate.to_vec();
    all.extend_from_slice(&challenge.raw);
    all.extend_from_slice(&message);
    let mic = hmac_md5(&session_key, &all);
    message[72..88].copy_from_slice(&mic);
    Authenticated {
        message,
        session_key,
    }
}

/// Windows time (100 ns since 1601) now.
fn filetime_now() -> u64 {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_secs() + 11_644_473_600) * 10_000_000 + u64::from(d.subsec_nanos() / 100)
}

/// [`authenticate_v2`] now, with a random client challenge.
pub fn authenticate(
    credentials: &Credentials,
    negotiate: &[u8],
    challenge: &Challenge,
    binding: &Binding,
    extra_flags: u32,
) -> Authenticated {
    authenticate_v2(
        credentials,
        negotiate,
        challenge,
        crate::vars::random_bytes::<8>(),
        filetime_now(),
        binding,
        extra_flags,
    )
}

/// The NTLMv1 AUTHENTICATE message (no MIC).
pub fn authenticate_v1(
    credentials: &Credentials,
    challenge: &Challenge,
    client_challenge: [u8; 8],
) -> Vec<u8> {
    let (lm, nt) = ntlmv1_responses(&credentials.password, challenge, &client_challenge);
    authenticate_message(authenticate_flags(0), &lm, &nt, credentials, false)
}

/// An NTLM message signature (extended session security, no key
/// exchange): version 1, the first 8 bytes of HMAC-MD5 with the
/// client-to-server signing key, the sequence number.
pub fn signature(session_key: &[u8; 16], seq: u32, data: &[u8]) -> [u8; 16] {
    let mut magic = session_key.to_vec();
    magic.extend_from_slice(b"session key to client-to-server signing key magic constant\0");
    let signing_key = md5::Md5::digest(&magic);
    let mut input = seq.to_le_bytes().to_vec();
    input.extend_from_slice(data);
    let mac = hmac_md5(&signing_key, &input);
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&1u32.to_le_bytes());
    out[4..12].copy_from_slice(&mac[..8]);
    out[12..].copy_from_slice(&seq.to_le_bytes());
    out
}

// ---------------------------------------------------------------------------
// SPNEGO ([MS-SPNG], RFC 4178), for servers that offer only Negotiate.

pub mod spnego {
    use super::der_at;

    /// 1.3.6.1.5.5.2, SPNEGO.
    const SPNEGO: &[u8] = &[0x06, 0x06, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x02];
    /// 1.3.6.1.4.1.311.2.2.10, NTLMSSP.
    pub const NTLMSSP: &[u8] = &[
        0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x02, 0x0a,
    ];

    /// A DER element.
    pub fn der(tag: u8, content: &[u8]) -> Vec<u8> {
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
            out.extend_from_slice(&bytes);
        }
        out.extend_from_slice(content);
        out
    }

    /// `MechTypeList` with NTLMSSP alone (what `mechListMIC` signs).
    pub fn mech_types() -> Vec<u8> {
        der(0x30, NTLMSSP)
    }

    /// The first token: `NegTokenInit` with NTLMSSP and its NEGOTIATE.
    pub fn init_token(ntlm: &[u8]) -> Vec<u8> {
        let mut init = der(0xa0, &mech_types());
        init.extend_from_slice(&der(0xa2, &der(0x04, ntlm)));
        let mut token = SPNEGO.to_vec();
        token.extend_from_slice(&der(0xa0, &der(0x30, &init)));
        der(0x60, &token)
    }

    /// `NegTokenResp` with a state, the mechanism chosen, a token and a
    /// `mechListMIC` (each optional).
    pub fn response_token(
        state: Option<u8>,
        mech: bool,
        token: Option<&[u8]>,
        mic: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut seq = Vec::new();
        if let Some(s) = state {
            seq.extend_from_slice(&der(0xa0, &der(0x0a, &[s])));
        }
        if mech {
            seq.extend_from_slice(&der(0xa1, NTLMSSP));
        }
        if let Some(t) = token {
            seq.extend_from_slice(&der(0xa2, &der(0x04, t)));
        }
        if let Some(m) = mic {
            seq.extend_from_slice(&der(0xa3, &der(0x04, m)));
        }
        der(0xa1, &der(0x30, &seq))
    }

    /// The fields of a `NegTokenResp`.
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct Response {
        /// 0 accept-completed, 1 accept-incomplete, 2 reject.
        pub state: Option<u8>,
        pub mech: Option<Vec<u8>>,
        pub token: Option<Vec<u8>>,
        pub mic: Option<Vec<u8>>,
    }

    /// The elements between `start` and `end`.
    fn elements(bytes: &[u8], start: usize, end: usize) -> Vec<(u8, usize, usize)> {
        let mut out = Vec::new();
        let mut at = start;
        while at < end {
            let Some((tag, s, e)) = der_at(bytes, at) else {
                break;
            };
            out.push((tag, s, e));
            at = e;
        }
        out
    }

    pub fn parse_response(bytes: &[u8]) -> Option<Response> {
        let (tag, s, _) = der_at(bytes, 0)?;
        if tag != 0xa1 {
            return None;
        }
        let (seq, s, e) = der_at(bytes, s)?;
        if seq != 0x30 {
            return None;
        }
        let mut r = Response::default();
        for (tag, s, e) in elements(bytes, s, e) {
            let inner = der_at(bytes, s).filter(|(_, _, ie)| *ie <= e);
            match (tag, inner) {
                (0xa0, Some((0x0a, is, ie))) if ie > is => r.state = Some(bytes[is]),
                (0xa1, Some((0x06, _, _))) => r.mech = Some(bytes[s..e].to_vec()),
                (0xa2, Some((0x04, is, ie))) => r.token = Some(bytes[is..ie].to_vec()),
                (0xa3, Some((0x04, is, ie))) => r.mic = Some(bytes[is..ie].to_vec()),
                _ => {}
            }
        }
        Some(r)
    }

    /// A server reads `NegTokenInit`: the `MechTypeList` (DER) and the
    /// token.
    pub fn parse_init(bytes: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
        let (tag, s, _) = der_at(bytes, 0)?;
        if tag != 0x60 || bytes.get(s..s + SPNEGO.len())? != SPNEGO {
            return None;
        }
        let (a0, s, _) = der_at(bytes, s + SPNEGO.len())?;
        if a0 != 0xa0 {
            return None;
        }
        let (seq, s, e) = der_at(bytes, s)?;
        if seq != 0x30 {
            return None;
        }
        let (mut types, mut token) = (None, None);
        for (tag, s, e) in elements(bytes, s, e) {
            match (tag, der_at(bytes, s)) {
                (0xa0, Some((0x30, _, ie))) if ie <= e => types = Some(bytes[s..ie].to_vec()),
                (0xa2, Some((0x04, is, ie))) => token = Some(bytes[is..ie].to_vec()),
                _ => {}
            }
        }
        Some((types?, token?))
    }
}

// ---------------------------------------------------------------------------
// Headers.

/// How a server or proxy asks for it: NTLM itself, or SPNEGO (Negotiate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Ntlm,
    Negotiate,
}

impl Scheme {
    fn name(self) -> &'static str {
        match self {
            Scheme::Ntlm => "NTLM",
            Scheme::Negotiate => "Negotiate",
        }
    }
}

/// `NTLM <base64>`.
pub fn header_value(message: &[u8]) -> String {
    format!("NTLM {}", crate::sign::b64(message))
}

/// The items of the headers named `name`: scheme (lower case) and token
/// (base64 decoded; empty for a bare scheme).
fn items(headers: &[(String, String)], name: &str) -> Vec<(String, Vec<u8>)> {
    use base64::Engine;
    let mut out = Vec::new();
    for (_, value) in headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)) {
        for item in value.split(',') {
            let item = item.trim();
            let (scheme, token) = item.split_once(' ').unwrap_or((item, ""));
            let token = token.trim();
            // `realm="x"` of another scheme is no token.
            let bytes = if token.contains('"') {
                Vec::new()
            } else {
                base64::engine::general_purpose::STANDARD
                    .decode(token)
                    .unwrap_or_default()
            };
            out.push((scheme.to_ascii_lowercase(), bytes));
        }
    }
    out
}

/// The scheme the headers offer: NTLM when it is there, else Negotiate.
pub fn offered_scheme(headers: &[(String, String)], name: &str) -> Option<Scheme> {
    let items = items(headers, name);
    if items.iter().any(|(s, _)| s == "ntlm") {
        Some(Scheme::Ntlm)
    } else if items.iter().any(|(s, _)| s == "negotiate") {
        Some(Scheme::Negotiate)
    } else {
        None
    }
}

/// The token of `scheme` in the headers, if one came.
pub fn token_in(headers: &[(String, String)], name: &str, scheme: Scheme) -> Option<Vec<u8>> {
    let wanted = scheme.name().to_ascii_lowercase();
    items(headers, name)
        .into_iter()
        .find(|(s, t)| *s == wanted && !t.is_empty())
        .map(|(_, t)| t)
}

/// The NTLM challenge in the headers named `name`, if any.
pub fn challenge_in(headers: &[(String, String)], name: &str) -> Option<Challenge> {
    Challenge::parse(&token_in(headers, name, Scheme::Ntlm)?)
}

/// Whether the headers named `name` offer NTLM (or Negotiate).
pub fn is_offered(headers: &[(String, String)], name: &str) -> bool {
    offered_scheme(headers, name).is_some()
}

// ---------------------------------------------------------------------------
// The handshake the transport does.

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stage {
    /// NEGOTIATE goes with the next request.
    Start,
    /// NEGOTIATE sent: the answer should be the challenge.
    Negotiated,
    /// AUTHENTICATE goes with the next request.
    Challenged(Challenge),
    /// AUTHENTICATE sent.
    Answered,
    Done,
}

/// An NTLM handshake on a connection: with the server (`401`,
/// `Authorization`) or with a proxy (`407`, `Proxy-Authorization`).
pub(crate) struct Handshake {
    credentials: Credentials,
    header: &'static str,
    challenge_header: &'static str,
    status: u16,
    scheme: Scheme,
    binding: Binding,
    v1: bool,
    negotiate: Vec<u8>,
    pub(crate) stage: Stage,
}

impl Handshake {
    pub(crate) fn server(credentials: &Credentials, binding: Binding) -> Handshake {
        Handshake {
            credentials: credentials.clone(),
            header: "Authorization",
            challenge_header: "www-authenticate",
            status: 401,
            scheme: Scheme::Ntlm,
            binding,
            v1: false,
            negotiate: Vec::new(),
            stage: Stage::Start,
        }
    }

    pub(crate) fn proxy(credentials: Credentials, scheme: Scheme, binding: Binding) -> Handshake {
        Handshake {
            header: "Proxy-Authorization",
            challenge_header: "proxy-authenticate",
            status: 407,
            scheme,
            ..Handshake::server(&credentials, binding)
        }
    }

    fn extra_flags(&self) -> u32 {
        match self.scheme {
            // The mechListMIC is a signature.
            Scheme::Negotiate => NEGOTIATE_SIGN,
            Scheme::Ntlm => 0,
        }
    }

    /// The header value for the next request, if the handshake sends one.
    pub(crate) fn next_value(&mut self) -> Option<String> {
        let spnego = self.scheme == Scheme::Negotiate;
        let token = match &self.stage {
            Stage::Start => {
                self.negotiate = negotiate_with(NEGOTIATE_FLAGS | self.extra_flags());
                self.stage = Stage::Negotiated;
                if spnego {
                    spnego::init_token(&self.negotiate)
                } else {
                    self.negotiate.clone()
                }
            }
            Stage::Challenged(challenge) => {
                let token = if self.v1 {
                    let m = authenticate_v1(
                        &self.credentials,
                        challenge,
                        crate::vars::random_bytes::<8>(),
                    );
                    if spnego {
                        spnego::response_token(None, false, Some(&m), None)
                    } else {
                        m
                    }
                } else {
                    let a = authenticate(
                        &self.credentials,
                        &self.negotiate,
                        challenge,
                        &self.binding,
                        self.extra_flags(),
                    );
                    if spnego {
                        let mic = signature(&a.session_key, 0, &spnego::mech_types());
                        spnego::response_token(None, false, Some(&a.message), Some(&mic))
                    } else {
                        a.message
                    }
                };
                self.stage = Stage::Answered;
                token
            }
            Stage::Negotiated | Stage::Answered | Stage::Done => return None,
        };
        Some(format!(
            "{} {}",
            self.scheme.name(),
            crate::sign::b64(&token)
        ))
    }

    /// Puts the next request's header in `headers`.
    pub(crate) fn next(&mut self, headers: &mut Vec<(String, String)>) {
        if let Some(value) = self.next_value() {
            headers.retain(|(n, _)| !n.eq_ignore_ascii_case(self.header));
            headers.push((self.header.into(), value));
        }
    }

    /// Another request follows on the connection.
    pub(crate) fn awaiting(&self) -> bool {
        match self.stage {
            Stage::Negotiated => true,
            Stage::Answered => self.credentials.allow_v1 && !self.v1,
            _ => false,
        }
    }

    /// The AUTHENTICATE went (the proxy's turn is over).
    pub(crate) fn answered(&self) -> bool {
        matches!(self.stage, Stage::Answered | Stage::Done)
    }

    /// Whether `status`/`headers` continues the handshake: the challenge
    /// (its answer goes next), Negotiate instead of NTLM, or NTLMv2
    /// refused with NTLMv1 allowed.
    pub(crate) fn challenged(&mut self, status: u16, headers: &[(String, String)]) -> bool {
        if status != self.status {
            if self.stage == Stage::Answered {
                self.stage = Stage::Done;
            }
            return false;
        }
        match self.stage {
            Stage::Negotiated => {
                let token = match self.scheme {
                    Scheme::Ntlm => token_in(headers, self.challenge_header, Scheme::Ntlm),
                    Scheme::Negotiate => {
                        token_in(headers, self.challenge_header, Scheme::Negotiate)
                            .and_then(|t| spnego::parse_response(&t))
                            .and_then(|r| r.token)
                    }
                };
                if let Some(c) = token.and_then(|t| Challenge::parse(&t)) {
                    self.stage = Stage::Challenged(c);
                    return true;
                }
                if self.scheme == Scheme::Ntlm
                    && offered_scheme(headers, self.challenge_header) == Some(Scheme::Negotiate)
                {
                    self.scheme = Scheme::Negotiate;
                    self.stage = Stage::Start;
                    return true;
                }
                false
            }
            Stage::Answered => {
                if self.credentials.allow_v1
                    && !self.v1
                    && offered_scheme(headers, self.challenge_header).is_some()
                {
                    self.v1 = true;
                    self.stage = Stage::Start;
                    return true;
                }
                self.stage = Stage::Done;
                false
            }
            _ => false,
        }
    }
}

/// Proxies that asked for NTLM (`host:port`), and how: their next
/// connections start with it instead of Basic.
static NTLM_PROXIES: Mutex<Option<HashMap<String, Scheme>>> = Mutex::new(None);

fn proxy_key(proxy: &url::Url) -> String {
    format!(
        "{}:{}",
        proxy.host_str().unwrap_or_default(),
        proxy.port_or_known_default().unwrap_or(0)
    )
}

pub(crate) fn proxy_scheme(proxy: &url::Url) -> Option<Scheme> {
    NTLM_PROXIES
        .lock()
        .ok()
        .and_then(|s| s.as_ref()?.get(&proxy_key(proxy)).copied())
}

/// Whether the proxy asked for NTLM or Negotiate (a 407 the transport
/// remembers): Copy as cURL says `--proxy-ntlm`.
pub fn proxy_wants_ntlm(proxy: &url::Url) -> bool {
    proxy_scheme(proxy).is_some()
}

pub(crate) fn remember_ntlm_proxy(proxy: &url::Url, scheme: Scheme) {
    if let Ok(mut map) = NTLM_PROXIES.lock() {
        map.get_or_insert_with(HashMap::new)
            .insert(proxy_key(proxy), scheme);
    }
}

/// The proxy answered NTLM with something else: Basic again from now on.
pub(crate) fn forget_ntlm_proxy(proxy: &url::Url) {
    if let Ok(mut map) = NTLM_PROXIES.lock() {
        if let Some(map) = map.as_mut() {
            map.remove(&proxy_key(proxy));
        }
    }
}

// ---------------------------------------------------------------------------
// The server's side (tests and the gate's server).

/// What a server reads from an AUTHENTICATE message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authenticate {
    pub flags: u32,
    pub lm: Vec<u8>,
    pub nt: Vec<u8>,
    pub domain: String,
    pub user: String,
    pub workstation: String,
    /// The 16 bytes at the MIC's place, when the header has room for them.
    pub mic: Option<[u8; 16]>,
}

impl Authenticate {
    pub fn parse(bytes: &[u8]) -> Option<Authenticate> {
        if bytes.get(..8)? != SIGNATURE || u32_at(bytes, 8)? != 3 {
            return None;
        }
        // The payloads start after the header: 88 bytes when it has the
        // version and the MIC.
        let first = [12usize, 20, 28, 36, 44]
            .iter()
            .filter(|at| u16_at(bytes, **at).unwrap_or(0) > 0)
            .filter_map(|at| u32_at(bytes, at + 4))
            .min()
            .unwrap_or(64);
        let mic = (first >= 88)
            .then(|| bytes.get(72..88)?.try_into().ok())
            .flatten();
        Some(Authenticate {
            lm: field(bytes, 12)?,
            nt: field(bytes, 20)?,
            domain: from_utf16(&field(bytes, 28)?),
            user: from_utf16(&field(bytes, 36)?),
            workstation: from_utf16(&field(bytes, 44)?),
            flags: u32_at(bytes, 60)?,
            mic,
        })
    }

    /// The AV pairs of the NTLMv2 response.
    fn info(&self) -> Vec<(u16, Vec<u8>)> {
        self.nt.get(16 + 28..).map(av_pairs).unwrap_or_default()
    }

    /// Whether the NTLMv2 response proves `password` for the challenge.
    pub fn verify(&self, password: &str, server_challenge: &[u8; 8]) -> bool {
        if self.nt.len() < 16 + 28 {
            return false;
        }
        let key = nt_owf_v2(&self.user, password, &self.domain);
        let (proof, temp) = self.nt.split_at(16);
        let mut input = server_challenge.to_vec();
        input.extend_from_slice(temp);
        hmac_md5(&key, &input) == proof
    }
}

/// What a server learned from a valid AUTHENTICATE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub user: String,
    pub domain: String,
    /// 1 or 2.
    pub version: u8,
    /// NTLMv2's (for the MIC and signatures).
    pub session_key: Option<[u8; 16]>,
    pub mic: bool,
    pub channel: Option<[u8; 16]>,
}

/// A server's check of an AUTHENTICATE message: the NTLMv2 proof (or the
/// NTLMv1 responses when `v1` is accepted), the MIC when announced, the
/// channel bindings when `channel` is required.
pub fn verify_authenticate(
    raw: &[u8],
    password: &str,
    negotiate: &[u8],
    challenge: &Challenge,
    channel: Option<[u8; 16]>,
    v1: bool,
) -> Result<Verified, String> {
    let a = Authenticate::parse(raw).ok_or("not an AUTHENTICATE message")?;
    if a.nt.len() == 24 {
        if !v1 {
            return Err("NTLMv1 is not accepted".into());
        }
        let client: [u8; 8] =
            a.lm.get(..8)
                .and_then(|b| b.try_into().ok())
                .ok_or("short LM response")?;
        let (_, nt) = ntlmv1_responses(password, challenge, &client);
        if nt != a.nt {
            return Err("bad NTLMv1 response".into());
        }
        return Ok(Verified {
            user: a.user,
            domain: a.domain,
            version: 1,
            session_key: None,
            mic: false,
            channel: None,
        });
    }
    if !a.verify(password, &challenge.server_challenge) {
        return Err("bad NTLMv2 proof".into());
    }
    let key = nt_owf_v2(&a.user, password, &a.domain);
    let session_key: [u8; 16] = hmac_md5(&key, &a.nt[..16]).try_into().expect("16 bytes");
    let info = a.info();
    let flags = info
        .iter()
        .find(|(id, v)| *id == AV_FLAGS && v.len() == 4)
        .map(|(_, v)| u32::from_le_bytes(v.clone().try_into().unwrap_or([0; 4])))
        .unwrap_or(0);
    let with_mic = flags & AV_FLAG_MIC != 0;
    if with_mic {
        let mic = a
            .mic
            .ok_or("MsvAvFlags announces a MIC the message has no room for")?;
        let mut zeroed = raw.to_vec();
        zeroed[72..88].fill(0);
        let mut all = negotiate.to_vec();
        all.extend_from_slice(&challenge.raw);
        all.extend_from_slice(&zeroed);
        if hmac_md5(&session_key, &all) != mic {
            return Err("bad MIC".into());
        }
    }
    let sent: Option<[u8; 16]> = info
        .iter()
        .find(|(id, v)| *id == AV_CHANNEL_BINDINGS && v.len() == 16)
        .and_then(|(_, v)| v.clone().try_into().ok());
    if let Some(expected) = channel {
        if sent != Some(expected) {
            return Err("the channel bindings are not this TLS connection's".into());
        }
    }
    Ok(Verified {
        user: a.user,
        domain: a.domain,
        version: 2,
        session_key: Some(session_key),
        mic: with_mic,
        channel: sent,
    })
}

/// A CHALLENGE message (a server's): the challenge, the target's name and
/// information (domain and server names, and the time when given).
pub fn challenge_message(
    server_challenge: [u8; 8],
    domain: &str,
    server: &str,
    time: Option<u64>,
) -> Vec<u8> {
    let mut pairs = vec![(2u16, utf16(domain)), (1, utf16(server))];
    if let Some(t) = time {
        pairs.push((AV_TIMESTAMP, t.to_le_bytes().to_vec()));
    }
    let info = av_bytes(&pairs);
    let name = utf16(domain);
    let flags = NEGOTIATE_UNICODE
        | REQUEST_TARGET
        | NEGOTIATE_NTLM
        | NEGOTIATE_ALWAYS_SIGN
        | NEGOTIATE_EXTENDED_SESSIONSECURITY
        | NEGOTIATE_TARGET_INFO
        | 0x0001_0000; // TARGET_TYPE_DOMAIN
    let mut m = Vec::new();
    m.extend_from_slice(SIGNATURE);
    m.extend_from_slice(&2u32.to_le_bytes());
    m.extend_from_slice(&(name.len() as u16).to_le_bytes());
    m.extend_from_slice(&(name.len() as u16).to_le_bytes());
    m.extend_from_slice(&48u32.to_le_bytes());
    m.extend_from_slice(&flags.to_le_bytes());
    m.extend_from_slice(&server_challenge);
    m.extend_from_slice(&[0; 8]);
    m.extend_from_slice(&(info.len() as u16).to_le_bytes());
    m.extend_from_slice(&(info.len() as u16).to_le_bytes());
    m.extend_from_slice(&(48 + name.len() as u32).to_le_bytes());
    m.extend_from_slice(&name);
    m.extend_from_slice(&info);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        let text: String = text.split_whitespace().collect();
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    // [MS-NLMP] 4.2.1: the common values.
    const SERVER_CHALLENGE: [u8; 8] = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
    const CLIENT_CHALLENGE: [u8; 8] = [0xaa; 8];

    /// [MS-NLMP] 4.2.4.3: the CHALLENGE message of the NTLMv2 example.
    fn spec_challenge() -> Vec<u8> {
        unhex(
            "4e544c4d53535000 02000000 0c000c00 38000000 33828ae2 0123456789abcdef
             0000000000000000 24002400 44000000 060070170000000f 53006500 72007600 65007200
             02000c00 44006f006d00610069006e00 01000c00 530065007200760065007200 00000000",
        )
    }

    /// [MS-NLMP] 4.2.3.3: the CHALLENGE of the NTLMv1 examples.
    fn spec_challenge_v1() -> Vec<u8> {
        unhex(
            "4e544c4d53535000 02000000 0c000c00 38000000 33820a82 0123456789abcdef
             0000000000000000 0000000000000000 060070170000000f 530065007200760065007200",
        )
    }

    fn spec_user() -> Credentials {
        Credentials {
            user: "User".into(),
            password: "Password".into(),
            domain: "Domain".into(),
            workstation: "COMPUTER".into(),
            allow_v1: false,
        }
    }

    #[test]
    fn ms_nlmp_ntlmv2_example() {
        // 4.2.4.1.1 NTOWFv2.
        let key = nt_owf_v2("User", "Password", "Domain");
        assert_eq!(key.to_vec(), unhex("0c868a403bfd7a93a3001ef22ef02e3f"));
        // 4.2.4.3: the challenge read.
        let c = Challenge::parse(&spec_challenge()).unwrap();
        assert_eq!(c.flags, 0xe28a8233);
        assert_eq!(c.server_challenge, SERVER_CHALLENGE);
        assert_eq!(c.target_name, utf16("Server"));
        assert_eq!(
            c.target_info,
            unhex("02000c0044006f006d00610069006e0001000c005300650072007600650072000000 0000")
        );
        assert_eq!(c.timestamp(), None);
        // 4.2.4.2.1 LMv2 response.
        assert_eq!(
            lmv2_response(&key, &SERVER_CHALLENGE, &CLIENT_CHALLENGE),
            unhex("86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa")
        );
        // 4.2.4.2.2 NTLMv2 response: NTProofStr and temp (time 0).
        let nt = ntlmv2_response(
            &key,
            &SERVER_CHALLENGE,
            &CLIENT_CHALLENGE,
            0,
            &c.target_info,
        );
        assert_eq!(nt[..16].to_vec(), unhex("68cd0ab851e51c96aabc927bebef6a1c"));
        assert_eq!(
            nt[16..].to_vec(),
            unhex(
                "0101000000000000 0000000000000000 aaaaaaaaaaaaaaaa 00000000
                 02000c0044006f006d00610069006e00 01000c00530065007200760065007200 00000000 00000000"
            )
        );
        // 4.2.4.1.2 Session base key: HMAC_MD5(key, NTProofStr).
        assert_eq!(
            hmac_md5(&key, &nt[..16]),
            unhex("8de40ccadbc14a82f15cb0ad0de95ca3")
        );
    }

    #[test]
    fn ms_nlmp_ntlmv1_examples() {
        // 4.2.2.1: NTOWFv1, LMOWFv1; 4.2.2.2: the responses.
        assert_eq!(
            nt_hash("Password").to_vec(),
            unhex("a4f49c406510bdcab6824ee7c30fd852")
        );
        assert_eq!(
            lm_owf_v1("Password").to_vec(),
            unhex("e52cac67419a9a224a3b108f3fa6cb6d")
        );
        let mut c = Challenge::parse(&spec_challenge_v1()).unwrap();
        c.flags &= !NEGOTIATE_EXTENDED_SESSIONSECURITY;
        let (lm, nt) = ntlmv1_responses("Password", &c, &CLIENT_CHALLENGE);
        assert_eq!(
            nt,
            unhex("67c43011f30298a2ad35ece64f16331c44bdbed927841f94")
        );
        assert_eq!(
            lm,
            unhex("98def7b87f88aa5dafe2df779688a172def11c7d5ccdef13")
        );
        // 4.2.3.2: with extended session security (NTLM2 session response).
        let c = Challenge::parse(&spec_challenge_v1()).unwrap();
        let (lm, nt) = ntlmv1_responses("Password", &c, &CLIENT_CHALLENGE);
        assert_eq!(
            nt,
            unhex("7537f803ae367128ca458204bde7caf81e97ed2683267232")
        );
        assert_eq!(
            lm,
            unhex("aaaaaaaaaaaaaaaa00000000000000000000000000000000")
        );
        // The message as Chromium's tests have it.
        let m = authenticate_v1(&spec_user(), &c, CLIENT_CHALLENGE);
        assert_eq!(
            m,
            unhex(
                "4e544c4d5353500003000000180018004000000018001800580000000c000c0070000000080008007c0000001000100084000000000000004000000003820800aaaaaaaaaaaaaaaa000000000000000000000000000000007537f803ae367128ca458204bde7caf81e97ed268326723244006f006d00610069006e00550073006500720043004f004d0050005500540045005200"
            )
        );
        let v = verify_authenticate(&m, "Password", &negotiate(), &c, None, true).unwrap();
        assert_eq!(v.version, 1);
        assert!(
            verify_authenticate(&m, "Password", &negotiate(), &c, None, false)
                .unwrap_err()
                .contains("NTLMv1")
        );
    }

    /// Chromium's NTLM test data (`net/ntlm/ntlm_test_data.h`): the
    /// channel bindings of a test certificate and the NTLMv2 AUTHENTICATE
    /// with MIC, channel bindings and the SPN `HTTP/Server`, for the
    /// [MS-NLMP] 4.2.4 inputs and a client time.
    #[test]
    fn mic_channel_bindings_and_spn_as_chromium() {
        let mut app = b"tls-server-end-point:".to_vec();
        app.extend_from_slice(&unhex(
            "ea05fefecc6b0bd571dbbc5baa3ed45386d0446835f7b74c85621b9983475f95",
        ));
        let cb = channel_bindings_hash(&app);
        assert_eq!(cb.to_vec(), unhex("6586e99d81c2fc984e47172fd4dd0310"));
        let binding = Binding {
            spn: Some("HTTP/Server".into()),
            channel: Some(cb),
        };
        let c = Challenge::parse(&spec_challenge()).unwrap();
        let time = 131_400_439_870_000_000;
        let a = authenticate_v2(
            &spec_user(),
            &negotiate(),
            &c,
            CLIENT_CHALLENGE,
            time,
            &binding,
            0,
        );
        assert_eq!(
            a.message,
            unhex(
                "4e544c4d535350000300000018001800580000008a008a00700000000c000c00fa0000000800080006010000100010000e0100000000000058000000038208000000000000000000f7361633f0ad9bdf4a7c421bc6b824a30000000000000000000000000000000000000000000000008c0260dbef690662af9c42d50782d2ed0101000000000000800bc8fd00d4d201aaaaaaaaaaaaaaaa0000000002000c0044006f006d00610069006e0001000c0053006500720076006500720006000400020000000a0010006586e99d81c2fc984e47172fd4dd03100900160048005400540050002f00530065007200760065007200000000000000000044006f006d00610069006e00550073006500720043004f004d0050005500540045005200"
            )
        );
        assert_eq!(
            a.session_key.to_vec(),
            unhex("623dbd071be7a530b6a95c2eb4982470")
        );
        // A server checks it all; another channel fails, and so does the
        // MIC over another NEGOTIATE.
        let v =
            verify_authenticate(&a.message, "Password", &negotiate(), &c, Some(cb), false).unwrap();
        assert!(v.mic && v.version == 2 && v.channel == Some(cb));
        assert!(verify_authenticate(
            &a.message,
            "Password",
            &negotiate(),
            &c,
            Some([1; 16]),
            false
        )
        .unwrap_err()
        .contains("channel bindings"));
        assert!(
            verify_authenticate(&a.message, "Password", &negotiate_with(1), &c, None, false)
                .unwrap_err()
                .contains("MIC")
        );
        // An old challenge without target information (Chromium's vector).
        let old = Challenge::parse(&spec_challenge_v1()).unwrap();
        let a = authenticate_v2(
            &spec_user(),
            &negotiate(),
            &old,
            CLIENT_CHALLENGE,
            time,
            &binding,
            0,
        );
        assert_eq!(
            a.message,
            unhex(
                "4e544c4d535350000300000018001800580000006a006a00700000000c000c00da00000008000800e600000010001000ee00000000000000580000000382080000000000000000003137d69e5cc87d7a9f7cf41a5a19dc25000000000000000000000000000000000000000000000000bed9a94220c2252b916e9ce39d973a2d0101000000000000800bc8fd00d4d201aaaaaaaaaaaaaaaa0000000006000400020000000a0010006586e99d81c2fc984e47172fd4dd03100900160048005400540050002f00530065007200760065007200000000000000000044006f006d00610069006e00550073006500720043004f004d0050005500540045005200"
            )
        );
    }

    #[test]
    fn certificate_hashes_for_channel_bindings() {
        // The test server's certificate (ECDSA with SHA-256): SHA-256.
        let certs =
            crate::tls::read_certificates(&crate::testing::net::tls_dir().join("server.pem"))
                .unwrap();
        let der = certs[0].as_ref();
        assert_eq!(certificate_hash(der), crate::sign::sha256(der));
        // A certificate signed with SHA-384 hashes with SHA-384.
        let alg = spnego::der(
            0x30,
            &spnego::der(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03]),
        );
        let mut body = spnego::der(0x30, b"tbs");
        body.extend_from_slice(&alg);
        body.extend_from_slice(&spnego::der(0x03, &[0, 1]));
        let fake = spnego::der(0x30, &body);
        assert_eq!(
            certificate_hash(&fake),
            sha2::Sha384::digest(&fake).to_vec()
        );
    }

    #[test]
    fn spnego_tokens() {
        // A NegTokenInit sent by Windows (NTLMSSP alone, its NEGOTIATE as
        // mechToken): read, and written back byte for byte.
        let windows = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .decode("YEgGBisGAQUFAqA+MDygDjAMBgorBgEEAYI3AgIKoioEKE5UTE1TU1AAAQAAAJeCCOIAAAAAAAAAAAAAAAAAAAAACgC6RwAAAA8=")
                .unwrap()
        };
        let (types, token) = spnego::parse_init(&windows).unwrap();
        assert_eq!(types, spnego::mech_types());
        assert_eq!(&token[..8], SIGNATURE);
        assert_eq!(spnego::init_token(&token), windows);
        let init = spnego::init_token(&negotiate());
        assert_eq!(
            spnego::parse_init(&init),
            Some((spnego::mech_types(), negotiate()))
        );
        // A server's answer: accept-incomplete, NTLMSSP, the challenge.
        let challenge = spec_challenge();
        let resp = spnego::response_token(Some(1), true, Some(&challenge), None);
        let r = spnego::parse_response(&resp).unwrap();
        assert_eq!(
            (r.state, r.token.as_deref()),
            (Some(1), Some(challenge.as_slice()))
        );
        assert_eq!(r.mech.as_deref(), Some(spnego::NTLMSSP));
        // Long forms of the lengths.
        let big = vec![7u8; 300];
        let t = spnego::response_token(None, false, Some(&big), Some(&[1; 16]));
        let r = spnego::parse_response(&t).unwrap();
        assert_eq!((r.token.unwrap().len(), r.mic.unwrap().len()), (300, 16));
        // The NTLM signature: version 1, 8 bytes of MAC, sequence 0.
        let sig = signature(&[0x55; 16], 0, b"data");
        assert_eq!(sig[..4], [1, 0, 0, 0]);
        assert_eq!(sig[12..], [0, 0, 0, 0]);
    }

    #[test]
    fn the_handshake_switches_to_negotiate_and_to_ntlmv1() {
        let creds = Credentials {
            allow_v1: true,
            ..spec_user()
        };
        let mut h = Handshake::server(&creds, Binding::default());
        let first = h.next_value().unwrap();
        assert!(first.starts_with("NTLM TlRMTVNT"));
        // Only Negotiate offered: SPNEGO from the start.
        let negotiate_only = vec![("WWW-Authenticate".to_string(), "Negotiate".to_string())];
        assert!(h.challenged(401, &negotiate_only));
        let init = h.next_value().unwrap();
        assert!(init.starts_with("Negotiate YEAG"), "{init}");
        let token = spnego::response_token(Some(1), true, Some(&spec_challenge()), None);
        let headers = vec![(
            "WWW-Authenticate".to_string(),
            format!("Negotiate {}", crate::sign::b64(&token)),
        )];
        assert!(h.challenged(401, &headers));
        let answer = h.next_value().unwrap();
        let bytes = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .decode(answer.trim_start_matches("Negotiate "))
                .unwrap()
        };
        let r = spnego::parse_response(&bytes).unwrap();
        let a = Authenticate::parse(&r.token.unwrap()).unwrap();
        assert_eq!(a.flags & NEGOTIATE_SIGN, NEGOTIATE_SIGN);
        assert_eq!(r.mic.unwrap().len(), 16);
        // NTLMv2 refused, NTLMv1 allowed: the handshake again, in v1.
        assert!(h.awaiting());
        assert!(h.challenged(401, &negotiate_only));
        assert_eq!(h.stage, Stage::Start);
        // Not allowed: the 401 is the answer.
        let mut h = Handshake::server(&spec_user(), Binding::default());
        h.next_value();
        let ntlm = vec![(
            "WWW-Authenticate".to_string(),
            header_value(&spec_challenge()),
        )];
        assert!(h.challenged(401, &ntlm));
        h.next_value();
        assert!(!h.awaiting());
        assert!(!h.challenged(401, &ntlm));
        assert_eq!(h.stage, Stage::Done);
    }

    #[test]
    fn messages_and_headers() {
        // The NEGOTIATE message as Chromium sends it (flags 0x00088207).
        assert_eq!(
            negotiate(),
            unhex("4e544c4d53535000 01000000 07820800 0000000020000000 0000000020000000")
        );
        // With the server's time: that time.
        let time = 131_400_439_870_000_000u64;
        let m = challenge_message(SERVER_CHALLENGE, "Domain", "Server", Some(time));
        let c = Challenge::parse(&m).unwrap();
        assert_eq!(c.timestamp(), Some(time));
        let creds = Credentials::new("DOMAIN\\ana", "pw", "");
        assert_eq!(
            (creds.user.as_str(), creds.domain.as_str()),
            ("ana", "DOMAIN")
        );
        assert!(!creds.workstation.is_empty());
        let a = authenticate(&creds, &negotiate(), &c, &Binding::default(), 0);
        let parsed = Authenticate::parse(&a.message).unwrap();
        assert_eq!(
            parsed.nt[16 + 8..16 + 16].to_vec(),
            time.to_le_bytes().to_vec()
        );
        assert!(verify_authenticate(&a.message, "pw", &negotiate(), &c, None, false).is_ok());
        assert!(verify_authenticate(&a.message, "nope", &negotiate(), &c, None, false).is_err());
        // The explicit domain wins over DOMAIN\user.
        let creds = Credentials::new("OTHER\\ana", "pw", "Corp");
        assert_eq!(
            (creds.user.as_str(), creds.domain.as_str()),
            ("OTHER\\ana", "Corp")
        );
        // Challenges among other schemes, in one or several headers.
        let headers = vec![
            ("WWW-Authenticate".to_string(), "Negotiate".to_string()),
            (
                "www-authenticate".to_string(),
                format!("Basic realm=\"x\", {}", header_value(&m)),
            ),
        ];
        assert_eq!(challenge_in(&headers, "www-authenticate"), Some(c));
        assert_eq!(
            offered_scheme(&headers, "www-authenticate"),
            Some(Scheme::Ntlm)
        );
        let one = |v: &str| vec![("WWW-Authenticate".to_string(), v.to_string())];
        assert!(is_offered(&one("NTLM"), "www-authenticate"));
        assert_eq!(
            offered_scheme(&one("Negotiate"), "www-authenticate"),
            Some(Scheme::Negotiate)
        );
        assert!(!is_offered(&one("Basic realm=\"a=b\""), "www-authenticate"));
        assert_eq!(challenge_in(&one("NTLM"), "www-authenticate"), None);
    }
}
