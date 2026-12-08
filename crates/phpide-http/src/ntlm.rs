//! NTLM over HTTP ([MS-NTHT]) with NTLMv2 responses ([MS-NLMP]): the
//! messages, and what the transport needs for the handshake.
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

use std::collections::HashSet;
use std::sync::Mutex;

use md4::Digest;

use crate::sign::hmac_md5;

const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

pub const NEGOTIATE_UNICODE: u32 = 0x0000_0001;
pub const NEGOTIATE_OEM: u32 = 0x0000_0002;
pub const REQUEST_TARGET: u32 = 0x0000_0004;
pub const NEGOTIATE_NTLM: u32 = 0x0000_0200;
pub const NEGOTIATE_ALWAYS_SIGN: u32 = 0x0000_8000;
pub const NEGOTIATE_EXTENDED_SESSIONSECURITY: u32 = 0x0008_0000;
pub const NEGOTIATE_TARGET_INFO: u32 = 0x0080_0000;

/// The flags of the NEGOTIATE message (Unicode or OEM, the target's name,
/// NTLM, extended session security).
pub const NEGOTIATE_FLAGS: u32 = NEGOTIATE_UNICODE
    | NEGOTIATE_OEM
    | REQUEST_TARGET
    | NEGOTIATE_NTLM
    | NEGOTIATE_ALWAYS_SIGN
    | NEGOTIATE_EXTENDED_SESSIONSECURITY;

/// `MsvAvTimestamp` in the target information.
const AV_TIMESTAMP: u16 = 7;
const AV_EOL: u16 = 0;

/// Who authenticates: user, password, domain and this machine's name.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Credentials {
    pub user: String,
    pub password: String,
    pub domain: String,
    pub workstation: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("domain", &self.domain)
            .field("workstation", &self.workstation)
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

/// The NEGOTIATE message (type 1): flags, no domain or workstation.
pub fn negotiate() -> Vec<u8> {
    let mut m = Vec::with_capacity(32);
    m.extend_from_slice(SIGNATURE);
    m.extend_from_slice(&1u32.to_le_bytes());
    m.extend_from_slice(&NEGOTIATE_FLAGS.to_le_bytes());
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
        })
    }

    /// The `MsvAvTimestamp` of the target information.
    pub fn timestamp(&self) -> Option<u64> {
        let info = &self.target_info;
        let mut at = 0;
        while let (Some(id), Some(len)) = (u16_at(info, at), u16_at(info, at + 2)) {
            if id == AV_EOL {
                break;
            }
            let value = info.get(at + 4..at + 4 + len as usize)?;
            if id == AV_TIMESTAMP && value.len() == 8 {
                return Some(u64::from_le_bytes(value.try_into().ok()?));
            }
            at += 4 + len as usize;
        }
        None
    }
}

/// NTOWFv2: HMAC-MD5 of the user (upper case) and the domain, keyed with
/// the MD4 of the password.
pub fn nt_owf_v2(user: &str, password: &str, domain: &str) -> [u8; 16] {
    let nt_hash = md4::Md4::digest(utf16(password));
    let mut text = utf16(&user.to_uppercase());
    text.extend_from_slice(&utf16(domain));
    hmac_md5(&nt_hash, &text)
        .try_into()
        .expect("HMAC-MD5 gives 16 bytes")
}

/// The NTLMv2 response: NTProofStr and the "temp" it proves (client
/// challenge, time, the server's target information).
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

/// Windows time (100 ns since 1601) now.
fn filetime_now() -> u64 {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_secs() + 11_644_473_600) * 10_000_000 + u64::from(d.subsec_nanos() / 100)
}

/// The AUTHENTICATE message (type 3) with NTLMv2 responses. With the
/// server's time in the challenge, that time and no LMv2 response
/// ([MS-NLMP] 3.1.5.1.2).
pub fn authenticate_with(
    credentials: &Credentials,
    challenge: &Challenge,
    client_challenge: [u8; 8],
    time: u64,
) -> Vec<u8> {
    let key = nt_owf_v2(
        &credentials.user,
        &credentials.password,
        &credentials.domain,
    );
    let server_time = challenge.timestamp();
    let nt = ntlmv2_response(
        &key,
        &challenge.server_challenge,
        &client_challenge,
        server_time.unwrap_or(time),
        &challenge.target_info,
    );
    let lm = if server_time.is_some() {
        vec![0u8; 24]
    } else {
        lmv2_response(&key, &challenge.server_challenge, &client_challenge)
    };
    let mut flags = NEGOTIATE_UNICODE
        | REQUEST_TARGET
        | NEGOTIATE_NTLM
        | NEGOTIATE_ALWAYS_SIGN
        | NEGOTIATE_EXTENDED_SESSIONSECURITY;
    flags |= challenge.flags & NEGOTIATE_TARGET_INFO;
    let domain = utf16(&credentials.domain);
    let user = utf16(&credentials.user);
    let workstation = utf16(&credentials.workstation);
    // Header (64 bytes, no version or MIC), then the payloads.
    let payloads: [&[u8]; 5] = [&lm, &nt, &domain, &user, &workstation];
    let mut m = Vec::new();
    m.extend_from_slice(SIGNATURE);
    m.extend_from_slice(&3u32.to_le_bytes());
    let mut offset = 64u32;
    let mut buffer = |m: &mut Vec<u8>, len: usize| {
        m.extend_from_slice(&(len as u16).to_le_bytes());
        m.extend_from_slice(&(len as u16).to_le_bytes());
        m.extend_from_slice(&offset.to_le_bytes());
        offset += len as u32;
    };
    for p in &payloads[..2] {
        buffer(&mut m, p.len());
    }
    // Domain, user, workstation, then the (empty) session key.
    for p in &payloads[2..] {
        buffer(&mut m, p.len());
    }
    buffer(&mut m, 0);
    m.extend_from_slice(&flags.to_le_bytes());
    for p in payloads {
        m.extend_from_slice(p);
    }
    m
}

/// The AUTHENTICATE message for `challenge`, now, a random client
/// challenge.
pub fn authenticate(credentials: &Credentials, challenge: &Challenge) -> Vec<u8> {
    authenticate_with(
        credentials,
        challenge,
        crate::vars::random_bytes::<8>(),
        filetime_now(),
    )
}

/// `NTLM <base64>`.
pub fn header_value(message: &[u8]) -> String {
    format!("NTLM {}", crate::sign::b64(message))
}

/// The NTLM items of `WWW-Authenticate` (`Proxy-Authenticate`) headers:
/// `None` when NTLM is not offered, `Some(None)` for a bare `NTLM`,
/// `Some(Some(bytes))` for a challenge.
pub fn offered<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<Option<Vec<u8>>> {
    use base64::Engine;
    let mut bare = false;
    for value in values {
        for item in value.split(',') {
            let item = item.trim();
            let (scheme, token) = item.split_once(' ').unwrap_or((item, ""));
            if !scheme.eq_ignore_ascii_case("ntlm") {
                continue;
            }
            match base64::engine::general_purpose::STANDARD.decode(token.trim()) {
                Ok(bytes) if !token.trim().is_empty() => return Some(Some(bytes)),
                _ => bare = true,
            }
        }
    }
    bare.then_some(None)
}

/// The challenge in the headers named `name` of a response, if any.
pub fn challenge_in(headers: &[(String, String)], name: &str) -> Option<Challenge> {
    let values = headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str());
    Challenge::parse(&offered(values)??)
}

/// Whether the headers named `name` offer NTLM.
pub fn is_offered(headers: &[(String, String)], name: &str) -> bool {
    offered(
        headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str()),
    )
    .is_some()
}

/// Proxies that asked for NTLM (`host:port`): their next connections start
/// with it instead of Basic.
static NTLM_PROXIES: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn proxy_key(proxy: &url::Url) -> String {
    format!(
        "{}:{}",
        proxy.host_str().unwrap_or_default(),
        proxy.port_or_known_default().unwrap_or(0)
    )
}

pub(crate) fn proxy_wants_ntlm(proxy: &url::Url) -> bool {
    NTLM_PROXIES
        .lock()
        .ok()
        .and_then(|s| s.as_ref().map(|s| s.contains(&proxy_key(proxy))))
        .unwrap_or(false)
}

pub(crate) fn remember_ntlm_proxy(proxy: &url::Url) {
    if let Ok(mut set) = NTLM_PROXIES.lock() {
        set.get_or_insert_with(HashSet::new)
            .insert(proxy_key(proxy));
    }
}

/// The proxy answered NTLM with something else: Basic again from now on.
pub(crate) fn forget_ntlm_proxy(proxy: &url::Url) {
    if let Ok(mut set) = NTLM_PROXIES.lock() {
        if let Some(set) = set.as_mut() {
            set.remove(&proxy_key(proxy));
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
}

impl Authenticate {
    pub fn parse(bytes: &[u8]) -> Option<Authenticate> {
        if bytes.get(..8)? != SIGNATURE || u32_at(bytes, 8)? != 3 {
            return None;
        }
        let text = |b: Vec<u8>| {
            let units: Vec<u16> = b
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        };
        Some(Authenticate {
            lm: field(bytes, 12)?,
            nt: field(bytes, 20)?,
            domain: text(field(bytes, 28)?),
            user: text(field(bytes, 36)?),
            workstation: text(field(bytes, 44)?),
            flags: u32_at(bytes, 60)?,
        })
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

/// A CHALLENGE message (a server's): the challenge, the target's name and
/// information (domain and server names, and the time when given).
pub fn challenge_message(
    server_challenge: [u8; 8],
    domain: &str,
    server: &str,
    time: Option<u64>,
) -> Vec<u8> {
    let mut info = Vec::new();
    let mut pair = |id: u16, value: &[u8]| {
        info.extend_from_slice(&id.to_le_bytes());
        info.extend_from_slice(&(value.len() as u16).to_le_bytes());
        info.extend_from_slice(value);
    };
    pair(2, &utf16(domain));
    pair(1, &utf16(server));
    if let Some(t) = time {
        pair(AV_TIMESTAMP, &t.to_le_bytes());
    }
    pair(AV_EOL, &[]);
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
        // The whole message: the server's side reads and checks it.
        let creds = Credentials {
            user: "User".into(),
            password: "Password".into(),
            domain: "Domain".into(),
            workstation: "COMPUTER".into(),
        };
        let m = authenticate_with(&creds, &c, CLIENT_CHALLENGE, 0);
        let a = Authenticate::parse(&m).unwrap();
        assert_eq!(
            (a.user.as_str(), a.domain.as_str(), a.workstation.as_str()),
            ("User", "Domain", "COMPUTER")
        );
        assert_eq!(a.nt, nt);
        assert_eq!(
            a.lm,
            unhex("86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa")
        );
        assert!(a.verify("Password", &SERVER_CHALLENGE));
        assert!(!a.verify("password", &SERVER_CHALLENGE));
        assert_eq!(a.flags & NEGOTIATE_TARGET_INFO, NEGOTIATE_TARGET_INFO);
    }

    #[test]
    fn messages_and_headers() {
        // The NEGOTIATE message as Chromium sends it (flags 0x00088207).
        assert_eq!(
            negotiate(),
            unhex("4e544c4d53535000 01000000 07820800 0000000020000000 0000000020000000")
        );
        // With the server's time: that time, and no LMv2 response.
        let time = 131_400_439_870_000_000u64;
        let m = challenge_message(SERVER_CHALLENGE, "Domain", "Server", Some(time));
        let c = Challenge::parse(&m).unwrap();
        assert_eq!(c.timestamp(), Some(time));
        assert_eq!(c.target_name, utf16("Domain"));
        let creds = Credentials::new("DOMAIN\\ana", "pw", "");
        assert_eq!(
            (creds.user.as_str(), creds.domain.as_str()),
            ("ana", "DOMAIN")
        );
        assert!(!creds.workstation.is_empty());
        let a = Authenticate::parse(&authenticate(&creds, &c)).unwrap();
        assert_eq!(a.lm, vec![0; 24]);
        assert_eq!(a.nt[16 + 8..16 + 16].to_vec(), time.to_le_bytes().to_vec());
        assert!(a.verify("pw", &SERVER_CHALLENGE));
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
        assert!(is_offered(
            &[("WWW-Authenticate".into(), "NTLM".into())],
            "www-authenticate"
        ));
        assert!(!is_offered(
            &[("WWW-Authenticate".into(), "Basic".into())],
            "www-authenticate"
        ));
        assert_eq!(
            challenge_in(
                &[("WWW-Authenticate".into(), "NTLM".into())],
                "www-authenticate"
            ),
            None
        );
    }
}
