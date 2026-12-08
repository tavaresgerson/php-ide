//! HTTP/3 (L-22): QUIC (`quinn`, rustls with ring) and `h3`, on a tokio
//! runtime made for the request inside the blocking transport, so the
//! rest of the IDE keeps its blocking call (D9). Cancel and the deadline
//! stay in force: the request races them.
//!
//! It is used when the request asks for HTTP/3, or (Auto) when the server
//! said in `Alt-Svc` that it speaks it — and then, when QUIC does not get
//! through (UDP blocked), the request goes over TCP as before.

use std::cell::Cell;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bytes::Buf;
use url::Url;

use crate::body::Sink;
use crate::client::{CancelToken, Error, Timings};

/// A request in HTTP/3's terms.
pub(crate) struct Request<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    /// Lower-case names, without the connection's own headers.
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

#[derive(Debug, Default)]
pub(crate) struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub head_size: usize,
    pub wire_size: u64,
    pub first_byte: Option<Instant>,
    pub sent: Option<Instant>,
    pub remote: Option<SocketAddr>,
}

/// How an HTTP/3 attempt failed.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Nothing of the request went out: TCP can still be tried.
    Early(Error),
    Late(Error),
}

impl Failure {
    pub fn error(self) -> Error {
        match self {
            Failure::Early(e) | Failure::Late(e) => e,
        }
    }
}

/// The origins that said (`Alt-Svc`) they speak HTTP/3, on which port,
/// until when.
/// `(host, port)` → `(HTTP/3 port, until)`.
type AltServices = Mutex<HashMap<(String, u16), (u16, Instant)>>;

fn alt_services() -> &'static AltServices {
    static ALT: OnceLock<AltServices> = OnceLock::new();
    ALT.get_or_init(Default::default)
}

/// Keeps what an `Alt-Svc` header of `host:port` says about HTTP/3 (only
/// alternatives on the same host).
pub(crate) fn remember_alt_svc(host: &str, port: u16, value: &str) {
    let key = (host.to_ascii_lowercase(), port);
    let Ok(mut map) = alt_services().lock() else {
        return;
    };
    if value.trim().eq_ignore_ascii_case("clear") {
        map.remove(&key);
        return;
    }
    for entry in value.split(',') {
        let mut parts = entry.split(';');
        let Some((proto, authority)) = parts.next().and_then(|p| p.split_once('=')) else {
            continue;
        };
        if proto.trim() != "h3" {
            continue;
        }
        let authority = authority.trim().trim_matches('"');
        let Some((alt_host, alt_port)) = authority.rsplit_once(':') else {
            continue;
        };
        let alt_host = alt_host.trim_matches(['[', ']']);
        if !alt_host.is_empty() && !alt_host.eq_ignore_ascii_case(host) {
            continue;
        }
        let Ok(alt_port) = alt_port.parse::<u16>() else {
            continue;
        };
        let max_age = parts
            .filter_map(|p| p.trim().strip_prefix("ma="))
            .find_map(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(86_400);
        map.insert(
            key,
            (alt_port, Instant::now() + Duration::from_secs(max_age)),
        );
        return;
    }
}

/// The HTTP/3 port `host:port` advertised, while it holds.
pub(crate) fn alt_svc_port(host: &str, port: u16) -> Option<u16> {
    let key = (host.to_ascii_lowercase(), port);
    let mut map = alt_services().lock().ok()?;
    match map.get(&key) {
        Some((alt, until)) if *until > Instant::now() => Some(*alt),
        Some(_) => {
            map.remove(&key);
            None
        }
        None => None,
    }
}

/// Forgets an origin's HTTP/3 (QUIC did not get through).
pub(crate) fn forget_alt_svc(host: &str, port: u16) {
    if let Ok(mut map) = alt_services().lock() {
        map.remove(&(host.to_ascii_lowercase(), port));
    }
}

/// Forgets every `Alt-Svc` seen.
pub fn clear_alt_svc() {
    if let Ok(mut map) = alt_services().lock() {
        map.clear();
    }
}

fn quic_error(e: impl std::fmt::Display) -> Error {
    Error::Connect(format!("HTTP/3 (QUIC): {e}"))
}

fn stream_error(e: impl std::fmt::Display) -> Error {
    Error::Protocol(format!("HTTP/3: {e}"))
}

/// Sends `request` over QUIC to `addrs` and reads the response, its body
/// into `sink`. `connect_limit` bounds the handshake (a quick fallback to
/// TCP when the attempt came from `Alt-Svc`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn exchange(
    host: &str,
    addrs: &[SocketAddr],
    tls: Arc<rustls::ClientConfig>,
    request: &Request,
    head_only: bool,
    sink: &mut Sink,
    cancel: &CancelToken,
    deadline: Option<Instant>,
    connect_limit: Duration,
    timings: &mut Timings,
) -> Result<Answer, Failure> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::Early(Error::Io(e.to_string())))?;
    let stage = Cell::new("connection");
    let sent = Cell::new(false);
    let work = run(
        host,
        addrs,
        tls,
        request,
        head_only,
        sink,
        connect_limit,
        timings,
        &stage,
        &sent,
    );
    runtime.block_on(async {
        let cancelled = async {
            while !cancel.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let late = async {
            match deadline {
                Some(d) => tokio::time::sleep_until(tokio::time::Instant::from_std(d)).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            result = work => result,
            _ = cancelled => Err(Failure::Late(Error::Cancelled)),
            _ = late => {
                let e = Error::Timeout(stage.get());
                Err(if sent.get() { Failure::Late(e) } else { Failure::Early(e) })
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
async fn run(
    host: &str,
    addrs: &[SocketAddr],
    tls: Arc<rustls::ClientConfig>,
    request: &Request<'_>,
    head_only: bool,
    sink: &mut Sink,
    connect_limit: Duration,
    timings: &mut Timings,
    stage: &Cell<&'static str>,
    sent: &Cell<bool>,
) -> Result<Answer, Failure> {
    let early = |e: Error| Failure::Early(e);
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)
        .map_err(|e| early(Error::Tls(e.to_string())))?;
    let mut client = quinn::ClientConfig::new(Arc::new(crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Duration::from_secs(60).try_into().ok());
    client.transport_config(Arc::new(transport));

    // The handshake (QUIC carries TLS 1.3), to every address at once: the
    // first that answers wins (an IPv6 address that UDP does not reach
    // does not hold the request up).
    let started = Instant::now();
    let mut attempts = tokio::task::JoinSet::new();
    let mut last = None;
    for addr in addrs {
        let bind: SocketAddr = if addr.is_ipv6() {
            "[::]:0".parse().expect("an IPv6 wildcard")
        } else {
            "0.0.0.0:0".parse().expect("an IPv4 wildcard")
        };
        let mut endpoint = match quinn::Endpoint::client(bind) {
            Ok(e) => e,
            Err(e) => {
                last = Some(quic_error(e));
                continue;
            }
        };
        endpoint.set_default_client_config(client.clone());
        let connecting = match endpoint.connect(*addr, host) {
            Ok(c) => c,
            Err(e) => {
                last = Some(quic_error(e));
                continue;
            }
        };
        attempts.spawn(async move {
            match tokio::time::timeout(connect_limit, connecting).await {
                Ok(Ok(conn)) => Ok((endpoint, conn)),
                Ok(Err(e)) => Err(quic_error(e)),
                Err(_) => Err(Error::Timeout("connection")),
            }
        });
    }
    let mut connected = None;
    while let Some(attempt) = attempts.join_next().await {
        match attempt {
            Ok(Ok(pair)) => {
                connected = Some(pair);
                break;
            }
            Ok(Err(e)) => last = Some(e),
            Err(e) => last = Some(quic_error(e)),
        }
    }
    attempts.abort_all();
    let (endpoint, conn) =
        connected.ok_or_else(|| early(last.unwrap_or_else(|| quic_error("no address"))))?;
    timings.tls = started.elapsed();
    let remote = Some(conn.remote_address());

    stage.set("sending");
    let (mut driver, mut send_request) = h3::client::new(h3_quinn::Connection::new(conn.clone()))
        .await
        .map_err(|e| early(stream_error(e)))?;
    let mut builder = http::Request::builder()
        .method(request.method)
        .uri(request.url.as_str());
    for (name, value) in request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let http_request = builder
        .body(())
        .map_err(|e| early(Error::InvalidUrl(e.to_string())))?;
    let exchange = async {
        let mut stream = send_request
            .send_request(http_request)
            .await
            .map_err(|e| early(stream_error(e)))?;
        sent.set(true);
        let late = |e: Error| Failure::Late(e);
        for chunk in request.body.chunks(64 << 10) {
            stream
                .send_data(bytes::Bytes::copy_from_slice(chunk))
                .await
                .map_err(|e| late(stream_error(e)))?;
        }
        stream.finish().await.map_err(|e| late(stream_error(e)))?;
        let mut answer = Answer {
            sent: Some(Instant::now()),
            remote,
            ..Answer::default()
        };
        stage.set("waiting");
        let response = stream
            .recv_response()
            .await
            .map_err(|e| late(stream_error(e)))?;
        answer.first_byte = Some(Instant::now());
        answer.status = response.status().as_u16();
        for (name, value) in response.headers() {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            answer.head_size += name.as_str().len() + value.len() + 4;
            answer.headers.push((name.as_str().to_string(), value));
        }
        if answer.head_size > 256 * 1024 {
            return Err(late(Error::Protocol("headers too large".into())));
        }
        stage.set("download");
        while let Some(mut chunk) = stream
            .recv_data()
            .await
            .map_err(|e| late(stream_error(e)))?
        {
            let data = chunk.copy_to_bytes(chunk.remaining());
            answer.wire_size += data.len() as u64;
            if !head_only {
                sink.write(&data).map_err(late)?;
            }
        }
        if let Ok(Some(trailers)) = stream.recv_trailers().await {
            for (name, value) in &trailers {
                let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
                answer.headers.push((name.as_str().to_string(), value));
            }
        }
        Ok(answer)
    };
    let closed = std::future::poll_fn(|cx| driver.poll_close(cx));
    let result = tokio::select! {
        result = exchange => result,
        e = closed => {
            let e = stream_error(format!("the connection closed: {e}"));
            Err(if sent.get() { Failure::Late(e) } else { Failure::Early(e) })
        }
    };
    conn.close(quinn::VarInt::from_u32(0), b"");
    endpoint.close(quinn::VarInt::from_u32(0), b"");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_svc_is_remembered_and_cleared() {
        remember_alt_svc("alt.test", 443, r#"h3-29=":443", h3=":8443"; ma=60"#);
        assert_eq!(alt_svc_port("alt.test", 443), Some(8443));
        assert_eq!(alt_svc_port("ALT.test", 443), Some(8443));
        assert_eq!(alt_svc_port("alt.test", 444), None);
        remember_alt_svc("alt.test", 443, "clear");
        assert_eq!(alt_svc_port("alt.test", 443), None);
        // Another host is not taken.
        remember_alt_svc("alt.test", 443, r#"h3="other.test:443""#);
        assert_eq!(alt_svc_port("alt.test", 443), None);
        remember_alt_svc("alt.test", 443, r#"h3=":443"; ma=0"#);
        assert_eq!(alt_svc_port("alt.test", 443), None);
    }
}
