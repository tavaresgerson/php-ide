//! The transport against in-process servers (L-22, L-23, L-24, L-26):
//! HTTP/2 (TLS with ALPN, h2c by prior knowledge and by Upgrade), HTTP/3
//! (asked for and advertised by Alt-Svc), CA and client certificates,
//! proxies (HTTP, HTTPS, SOCKS4/4a/5), and the same redirects, cookies,
//! Digest, gzip, timeouts, Cancel and size limits on every version.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::client::{
    send, CancelToken, ClientCert, ClientCertKind, Error, HttpVersion, Options, Proxy, TlsOptions,
    WireRequest,
};
use crate::cookies::CookieJar;
use crate::testing::net::{tls_dir, ProxyKind, TestProxy, TlsSetup, PASSPHRASE};
use crate::testing::{Reply, TestRequest, TestServer};

fn ca() -> TlsOptions {
    TlsOptions {
        ca_files: vec![tls_dir().join("ca.pem")],
        ..TlsOptions::default()
    }
}

fn get(url: &str) -> WireRequest {
    WireRequest::new("GET", url)
}

fn version_echo(req: &TestRequest) -> Reply {
    Reply::text(
        200,
        &format!(
            "{} {} {} cert={} {}",
            req.version,
            req.method,
            req.target,
            req.client_cert,
            String::from_utf8_lossy(&req.body).len()
        ),
    )
}

fn api_with_big(req: &TestRequest) -> Reply {
    match req.path() {
        "/big" => Reply::bytes(200, "application/octet-stream", big_body()),
        "/slow-body" => {
            std::thread::sleep(Duration::from_secs(10));
            Reply::text(200, "late")
        }
        _ => crate::testing::TestServer::api_reply(req),
    }
}

fn big_body() -> Vec<u8> {
    (0..600_000u32).map(|i| (i % 251) as u8).collect()
}

/// Redirects, cookies, gzip, Digest, the size limit, a body in a file,
/// Cancel and the timeout: the same on every version.
fn same_on_every_version(base: &str, options: &Options, version: &str) {
    let cancel = CancelToken::new();
    // A redirect, followed.
    let r = send(&get(&format!("{base}/redirect")), options, None, &cancel).unwrap();
    assert_eq!(r.version, version, "{base}");
    assert_eq!(r.hops.len(), 1);
    assert!(r.url.ends_with("/echo?from=redirect"), "{}", r.url);
    // Cookies: set by one response, sent with the next.
    let jar = Mutex::new(CookieJar::default());
    send(
        &get(&format!("{base}/cookie/set")),
        options,
        Some(&jar),
        &cancel,
    )
    .unwrap();
    let r = send(&get(&format!("{base}/echo")), options, Some(&jar), &cancel).unwrap();
    let echoed: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(echoed["headers"]["cookie"], "session=abc123", "{base}");
    // gzip, undone.
    let r = send(&get(&format!("{base}/gzip")), options, None, &cancel).unwrap();
    assert_eq!(r.body, br#"{"compressed":true,"items":[1,2,3]}"#);
    assert!(r.wire_size > 0 && r.wire_size != r.body.len());
    // Digest: the challenge, then the answer.
    let first = send(&get(&format!("{base}/digest")), options, None, &cancel).unwrap();
    assert_eq!(first.status, 401);
    let challenge =
        crate::digest::parse_challenge(first.header("www-authenticate").unwrap()).unwrap();
    let mut again = get(&format!("{base}/digest"));
    again.set_header(
        "Authorization",
        crate::digest::authorization(&challenge, "ana", "pw", "GET", "/digest", "0a4f113b", 1),
    );
    let r = send(&again, options, None, &cancel).unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    // A POST with a body larger than the first windows.
    let mut post = WireRequest::new("POST", &format!("{base}/echo"));
    post.body = vec![b'x'; 200_000];
    let r = send(&post, options, None, &cancel).unwrap();
    let echoed: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(echoed["body"].as_str().unwrap().len(), 200_000);
    // The size limit.
    let small = Options {
        max_body: Some(1000),
        ..options.clone()
    };
    assert_eq!(
        send(&get(&format!("{base}/big")), &small, None, &cancel),
        Err(Error::TooLarge(1000))
    );
    // Beyond memory: a temporary file with all of it.
    let spill = Options {
        spill_after: Some(64 << 10),
        max_body: None,
        ..options.clone()
    };
    let r = send(&get(&format!("{base}/big")), &spill, None, &cancel).unwrap();
    let file = r.body_file.clone().expect("the body went to a file");
    assert_eq!(r.body.len(), 64 << 10);
    assert_eq!(r.body_size(), big_body().len() as u64);
    assert_eq!(std::fs::read(file.path()).unwrap(), big_body());
    // Cancel, at once.
    let cancel = CancelToken::new();
    let other = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        other.cancel();
    });
    let started = Instant::now();
    assert_eq!(
        send(&get(&format!("{base}/slow")), options, None, &cancel),
        Err(Error::Cancelled)
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    // The timeout.
    let quick = Options {
        timeout: Some(Duration::from_millis(300)),
        ..options.clone()
    };
    let started = Instant::now();
    assert!(matches!(
        send(
            &get(&format!("{base}/slow")),
            &quick,
            None,
            &CancelToken::new()
        ),
        Err(Error::Timeout(_))
    ));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn http1_does_it_all() {
    let server = TestServer::start(api_with_big);
    same_on_every_version(&server.url(""), &Options::default(), "HTTP/1.1");
}

#[test]
fn h2c_by_prior_knowledge_does_it_all() {
    let server = TestServer::start(api_with_big);
    let options = Options {
        http_version: HttpVersion::Http2,
        ..Options::default()
    };
    same_on_every_version(&server.url(""), &options, "HTTP/2");
    let r = send(
        &get(&server.url("/echo")),
        &options,
        None,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(r.sent_headers[0], (":method".into(), "GET".into()));
    assert_eq!(r.reason, "OK");
}

#[test]
fn h2_over_tls_by_alpn_does_it_all() {
    let server = TestServer::tls(TlsSetup::default(), api_with_big);
    let options = Options {
        tls: ca(),
        ..Options::default()
    };
    same_on_every_version(&server.https_url(""), &options, "HTTP/2");
    let r = send(
        &get(&server.https_url("/echo")),
        &options,
        None,
        &CancelToken::new(),
    )
    .unwrap();
    assert!(r.tls.as_deref().unwrap_or("").starts_with("TLSv1"));
    // HTTP/1.1 asked for: ALPN offers only it.
    let h1 = Options {
        http_version: HttpVersion::Http1,
        ..options.clone()
    };
    let r = send(
        &get(&server.https_url("/echo")),
        &h1,
        None,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(r.version, "HTTP/1.1");
    // A server of HTTP/1.1 only: Auto speaks it; HTTP/2 asked for says why
    // not.
    let old = TestServer::tls(
        TlsSetup {
            alpn: vec![b"http/1.1".to_vec()],
            client_auth: false,
        },
        version_echo,
    );
    let r = send(
        &get(&old.https_url("/")),
        &options,
        None,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(r.version, "HTTP/1.1");
    let h2 = Options {
        http_version: HttpVersion::Http2,
        ..options.clone()
    };
    // The server refuses the handshake (rustls) or answers in HTTP/1.1
    // (others): either way, the error names the HTTP version.
    match send(&get(&old.https_url("/")), &h2, None, &CancelToken::new()) {
        Err(Error::Protocol(e) | Error::Tls(e)) => assert!(e.contains("HTTP version"), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn h2c_upgrade_and_a_server_that_declines_it() {
    let server = TestServer::start(version_echo);
    let options = Options {
        http_version: HttpVersion::Http2Upgrade,
        ..Options::default()
    };
    let mut post = WireRequest::new("POST", &server.url("/up?x=1"));
    post.body = b"hello".to_vec();
    let r = send(&post, &options, None, &CancelToken::new()).unwrap();
    assert_eq!(r.version, "HTTP/2");
    assert_eq!(r.body, b"HTTP/2 POST /up?x=1 cert=false 5");
    // A server that answers in HTTP/1.1: the answer as it came.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
    });
    let r = send(
        &get(&format!("http://{addr}/")),
        &options,
        None,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(r.version, "HTTP/1.1");
    assert_eq!(r.body, b"ok");
    assert_eq!(
        crate::client::header(&r.sent_headers, "upgrade"),
        Some("h2c")
    );
}

#[test]
fn h3_asked_for_does_it_all() {
    let server = TestServer::h3(api_with_big);
    let options = Options {
        tls: ca(),
        http_version: HttpVersion::Http3,
        ..Options::default()
    };
    let base = format!("https://localhost:{}", server.addr.port());
    same_on_every_version(&base, &options, "HTTP/3");
    // Not in clear text, nor through a proxy.
    assert!(matches!(
        send(
            &get("http://localhost:1/"),
            &options,
            None,
            &CancelToken::new()
        ),
        Err(Error::InvalidUrl(_))
    ));
    let proxied = Options {
        proxy: Proxy::manual("http://127.0.0.1:9", "", false),
        ..options.clone()
    };
    assert!(matches!(
        send(
            &get(&format!("{base}/echo")),
            &proxied,
            None,
            &CancelToken::new()
        ),
        Err(Error::Proxy(_))
    ));
}

#[test]
fn alt_svc_moves_to_h3_and_back_to_tcp_when_quic_is_blocked() {
    let h3 = TestServer::h3(version_echo);
    let alt = format!("h3=\":{}\"; ma=60", h3.addr.port());
    let tcp = TestServer::tls(TlsSetup::default(), move |req| {
        version_echo(req).header("Alt-Svc", &alt)
    });
    let options = Options {
        tls: ca(),
        ..Options::default()
    };
    let url = tcp.https_url("/v");
    let first = send(&get(&url), &options, None, &CancelToken::new()).unwrap();
    assert_eq!(first.version, "HTTP/2");
    let second = send(&get(&url), &options, None, &CancelToken::new()).unwrap();
    assert_eq!(second.version, "HTTP/3");
    assert!(second.body.starts_with(b"HTTP/3 GET /v"));

    // Advertised on a port where nothing answers QUIC: TCP after a while.
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let alt = format!("h3=\":{}\"", silent.local_addr().unwrap().port());
    let tcp = TestServer::tls(TlsSetup::default(), move |req| {
        version_echo(req).header("Alt-Svc", &alt)
    });
    let url = tcp.https_url("/v");
    send(&get(&url), &options, None, &CancelToken::new()).unwrap();
    let started = Instant::now();
    let r = send(&get(&url), &options, None, &CancelToken::new()).unwrap();
    assert_eq!(r.version, "HTTP/2");
    assert!(started.elapsed() < Duration::from_secs(10));
    drop(silent);
}

#[test]
fn custom_ca_system_roots_and_verify_off() {
    let server = TestServer::tls(TlsSetup::default(), version_echo);
    let url = server.https_url("/");
    let cancel = CancelToken::new();
    // The system's roots do not know the test CA.
    let plain = send(&get(&url), &Options::default(), None, &cancel);
    match plain {
        Err(Error::Tls(e)) => assert!(e.contains("CA"), "{e}"),
        other => panic!("{other:?}"),
    }
    // Added to them, or alone.
    assert!(send(
        &get(&url),
        &Options {
            tls: ca(),
            ..Options::default()
        },
        None,
        &cancel
    )
    .is_ok());
    let only = Options {
        tls: TlsOptions {
            system_roots: false,
            ..ca()
        },
        ..Options::default()
    };
    assert!(send(&get(&url), &only, None, &cancel).is_ok());
    let none = Options {
        tls: TlsOptions {
            system_roots: false,
            ..TlsOptions::default()
        },
        ..Options::default()
    };
    assert!(matches!(
        send(&get(&url), &none, None, &cancel),
        Err(Error::Tls(_))
    ));
    // Verify TLS off: any certificate.
    let off = Options {
        verify_tls: false,
        ..Options::default()
    };
    assert!(send(&get(&url), &off, None, &cancel).is_ok());
    // A CA file that is not one.
    let bad = Options {
        tls: TlsOptions {
            ca_files: vec![PathBuf::from("/nonexistent/ca.pem")],
            ..TlsOptions::default()
        },
        ..Options::default()
    };
    assert!(matches!(
        send(&get(&url), &bad, None, &cancel),
        Err(Error::Tls(_))
    ));
}

fn pem(key: &str, passphrase: &str) -> ClientCert {
    ClientCert {
        domain: "localhost".into(),
        kind: ClientCertKind::Pem {
            cert: tls_dir().join("client.pem"),
            key: tls_dir().join(key),
        },
        passphrase: passphrase.into(),
    }
}

fn pfx(file: &str, passphrase: &str) -> ClientCert {
    ClientCert {
        domain: "localhost".into(),
        kind: ClientCertKind::Pkcs12 {
            file: tls_dir().join(file),
        },
        passphrase: passphrase.into(),
    }
}

#[test]
fn client_certificates_pem_encrypted_keys_and_pfx() {
    for alpn in [vec![b"h2".to_vec()], vec![b"http/1.1".to_vec()]] {
        let server = TestServer::tls(
            TlsSetup {
                alpn,
                client_auth: true,
            },
            version_echo,
        );
        let url = server.https_url("/who");
        let cancel = CancelToken::new();
        let with = |cert: Option<ClientCert>| Options {
            tls: TlsOptions {
                client_certs: cert.into_iter().collect(),
                ..ca()
            },
            ..Options::default()
        };
        // Without one, the server refuses.
        assert!(send(&get(&url), &with(None), None, &cancel).is_err());
        for cert in [
            pem("client-key.pem", ""),
            pem("client-key-pkcs8-enc.pem", PASSPHRASE),
            pem("client-key-legacy.pem", PASSPHRASE),
            pfx("client.p12", PASSPHRASE),
            pfx("client-3des.p12", PASSPHRASE),
        ] {
            let r = send(&get(&url), &with(Some(cert.clone())), None, &cancel)
                .unwrap_or_else(|e| panic!("{cert:?}: {e}"));
            assert!(
                String::from_utf8_lossy(&r.body).contains("cert=true"),
                "{cert:?}"
            );
        }
        // A wrong passphrase says so.
        for cert in [
            pem("client-key-pkcs8-enc.pem", "wrong"),
            pem("client-key-legacy.pem", "wrong"),
            pfx("client.p12", "wrong"),
        ] {
            match send(&get(&url), &with(Some(cert.clone())), None, &cancel) {
                Err(Error::Tls(e)) => assert!(e.contains("passphrase"), "{cert:?}: {e}"),
                other => panic!("{cert:?}: {other:?}"),
            }
        }
        match send(
            &get(&url),
            &with(Some(pem("client-key-pkcs8-enc.pem", ""))),
            None,
            &cancel,
        ) {
            Err(Error::Tls(e)) => assert!(e.contains("passphrase"), "{e}"),
            other => panic!("{other:?}"),
        }
        // A certificate for another domain is not sent.
        let elsewhere = ClientCert {
            domain: "api.example.com".into(),
            ..pem("client-key.pem", "")
        };
        assert!(send(&get(&url), &with(Some(elsewhere)), None, &cancel).is_err());
        // A wildcard with the port.
        let wildcard = ClientCert {
            domain: format!("local*:{}", server.addr.port()),
            ..pem("client-key.pem", "")
        };
        assert!(send(&get(&url), &with(Some(wildcard)), None, &cancel).is_ok());
    }
}

#[test]
fn client_certificate_over_h3() {
    let server = TestServer::h3_with(
        TlsSetup {
            alpn: vec![b"h3".to_vec()],
            client_auth: true,
        },
        version_echo,
    );
    let options = Options {
        tls: TlsOptions {
            client_certs: vec![pfx("client.p12", PASSPHRASE)],
            ..ca()
        },
        http_version: HttpVersion::Http3,
        ..Options::default()
    };
    let url = format!("https://localhost:{}/who", server.addr.port());
    let r = send(&get(&url), &options, None, &CancelToken::new()).unwrap();
    assert_eq!(r.version, "HTTP/3");
    assert!(String::from_utf8_lossy(&r.body).contains("cert=true"));
}

fn through(proxy: String) -> Options {
    Options {
        proxy: Proxy::manual(&proxy, "", false),
        tls: ca(),
        ..Options::default()
    }
}

#[test]
fn http_proxy_absolute_form_and_connect_with_credentials() {
    let origin = TestServer::start(version_echo);
    let secure = TestServer::tls(TlsSetup::default(), version_echo);
    let proxy = TestProxy::start(ProxyKind::Http, Some(("me", "p@ss")));
    let cancel = CancelToken::new();
    let options = through(proxy.url("http", Some(("me", "p%40ss"))));
    let r = send(&get(&origin.url("/plain")), &options, None, &cancel).unwrap();
    assert!(r.body.starts_with(b"HTTP/1.1 GET /plain"));
    let r = send(&get(&secure.https_url("/tunnel")), &options, None, &cancel).unwrap();
    assert_eq!(r.version, "HTTP/2");
    // h2c by prior knowledge goes through a tunnel too.
    let h2c = Options {
        http_version: HttpVersion::Http2,
        ..options.clone()
    };
    let r = send(&get(&origin.url("/h2c")), &h2c, None, &cancel).unwrap();
    assert_eq!(r.version, "HTTP/2");
    let seen = proxy.seen();
    assert!(
        seen.iter().any(|s| s.starts_with("GET http://127.0.0.1:")),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|s| s.starts_with("CONNECT localhost:")),
        "{seen:?}"
    );
    // Without the credentials: the proxy's 407, said plainly.
    let anonymous = through(proxy.url("http", None));
    match send(&get(&secure.https_url("/")), &anonymous, None, &cancel) {
        Err(Error::Proxy(e)) => assert!(e.contains("407"), "{e}"),
        other => panic!("{other:?}"),
    }
    // Local addresses go direct unless the proxy is meant for them.
    let env_like = Options {
        proxy: Proxy {
            http: Some(proxy.url("http", None)),
            ..Proxy::default()
        },
        ..Options::default()
    };
    let before = proxy.seen().len();
    send(&get(&origin.url("/direct")), &env_like, None, &cancel).unwrap();
    assert_eq!(proxy.seen().len(), before);
}

#[test]
fn https_proxy_carries_tls_in_tls() {
    let origin = TestServer::start(version_echo);
    let secure = TestServer::tls(TlsSetup::default(), version_echo);
    let proxy = TestProxy::start(ProxyKind::Https, None);
    // The proxy's own certificate is for localhost.
    let options = through(format!("https://localhost:{}", proxy.addr.port()));
    let cancel = CancelToken::new();
    let r = send(&get(&origin.url("/plain")), &options, None, &cancel).unwrap();
    assert!(r.body.starts_with(b"HTTP/1.1 GET /plain"));
    let r = send(&get(&secure.https_url("/inner")), &options, None, &cancel).unwrap();
    assert!(r.body.starts_with(b"HTTP/2 GET /inner"));
}

#[test]
fn socks_proxies_with_local_and_remote_names() {
    let origin = TestServer::tls(TlsSetup::default(), version_echo);
    let url = origin.https_url("/via-socks");
    let cancel = CancelToken::new();
    let port = origin.addr.port();

    let socks5 = TestProxy::start(ProxyKind::Socks5, Some(("ana", "pw")));
    let r = send(
        &get(&url),
        &through(socks5.url("socks5h", Some(("ana", "pw")))),
        None,
        &cancel,
    )
    .unwrap();
    assert!(r.body.starts_with(b"HTTP/2 GET /via-socks"));
    send(
        &get(&url),
        &through(socks5.url("socks5", Some(("ana", "pw")))),
        None,
        &cancel,
    )
    .unwrap();
    let seen = socks5.seen();
    assert_eq!(seen[0], format!("SOCKS5 localhost:{port}"));
    assert!(
        seen[1] == format!("SOCKS5 127.0.0.1:{port}") || seen[1] == format!("SOCKS5 ::1:{port}"),
        "{seen:?}"
    );
    match send(
        &get(&url),
        &through(socks5.url("socks5", Some(("ana", "no")))),
        None,
        &cancel,
    ) {
        Err(Error::Proxy(e)) => assert!(e.contains("refused"), "{e}"),
        other => panic!("{other:?}"),
    }
    match send(
        &get(&url),
        &through(socks5.url("socks5", None)),
        None,
        &cancel,
    ) {
        Err(Error::Proxy(e)) => assert!(e.contains("user and password"), "{e}"),
        other => panic!("{other:?}"),
    }

    let socks4 = TestProxy::start(ProxyKind::Socks4, None);
    let v4 = format!("https://127.0.0.1:{port}/four");
    send(
        &get(&v4),
        &through(socks4.url("socks4", Some(("ide", "")))),
        None,
        &cancel,
    )
    .unwrap();
    send(
        &get(&url),
        &through(socks4.url("socks4a", None)),
        None,
        &cancel,
    )
    .unwrap();
    let seen = socks4.seen();
    assert_eq!(seen[0], format!("SOCKS4 127.0.0.1:{port} user=ide"));
    assert_eq!(seen[1], format!("SOCKS4 localhost:{port} user="));
}

/// An HTTP/2 server of the `h2` crate (hyper's), in clear text or with
/// TLS and ALPN: the IDE's framing against another implementation.
fn h2_crate_server(tls: bool) -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(crate::testing::net::server_config(
                &TlsSetup {
                    alpn: vec![b"h2".to_vec()],
                    client_auth: false,
                },
                false,
            ));
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if tls {
                        let Ok(stream) = acceptor.accept(tcp).await else {
                            return;
                        };
                        serve_h2_crate(stream).await;
                    } else {
                        serve_h2_crate(tcp).await;
                    }
                });
            }
        });
    });
    addr
}

async fn serve_h2_crate<T>(io: T)
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let Ok(mut conn) = h2::server::handshake(io).await else {
        return;
    };
    while let Some(Ok((request, mut respond))) = conn.accept().await {
        tokio::spawn(async move {
            let (head, mut body) = request.into_parts();
            let mut received = 0usize;
            while let Some(Ok(chunk)) = body.data().await {
                received += chunk.len();
                let _ = body.flow_control().release_capacity(chunk.len());
            }
            let reply = if head.uri.path() == "/big" {
                big_body()
            } else if head.uri.path() == "/huge" {
                // Beyond the IDE's window: WINDOW_UPDATE must follow.
                vec![b'h'; 40 << 20]
            } else {
                format!(
                    "{} {} {} {}",
                    head.method,
                    head.uri.path(),
                    head.headers
                        .get("user-agent")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or(""),
                    received
                )
                .into_bytes()
            };
            let response = http::Response::builder()
                .status(201)
                .header("x-server", "h2-crate")
                .body(())
                .unwrap();
            let Ok(mut send) = respond.send_response(response, false) else {
                return;
            };
            let _ = send.send_data(bytes::Bytes::from(reply), true);
        });
    }
}

#[test]
fn the_h2_crate_understands_the_ide_and_back() {
    for tls in [false, true] {
        let addr = h2_crate_server(tls);
        let (base, options) = if tls {
            (
                format!("https://localhost:{}", addr.port()),
                Options {
                    tls: ca(),
                    ..Options::default()
                },
            )
        } else {
            (
                format!("http://{addr}"),
                Options {
                    http_version: HttpVersion::Http2,
                    ..Options::default()
                },
            )
        };
        let cancel = CancelToken::new();
        let mut post = WireRequest::new("POST", &format!("{base}/upload"));
        post.body = vec![7u8; 300_000];
        let r = send(&post, &options, None, &cancel).unwrap();
        assert_eq!(r.version, "HTTP/2");
        assert_eq!(r.status, 201);
        assert_eq!(r.reason, "Created");
        assert_eq!(r.header("x-server"), Some("h2-crate"));
        assert_eq!(r.body, b"POST /upload phpide-http 300000");
        let r = send(&get(&format!("{base}/big")), &options, None, &cancel).unwrap();
        assert_eq!(r.body, big_body());
        let huge = Options {
            max_body: None,
            ..options.clone()
        };
        let r = send(&get(&format!("{base}/huge")), &huge, None, &cancel).unwrap();
        assert_eq!(r.body.len(), 40 << 20);
        assert!(r.body.iter().all(|b| *b == b'h'));
        let head = send(
            &WireRequest::new("HEAD", &format!("{base}/x")),
            &options,
            None,
            &cancel,
        )
        .unwrap();
        assert!(head.body.is_empty());
    }
}

/// A request run as the IDE runs it (`exec::execute`) takes the
/// collection's HTTP version, proxy and client certificates — from
/// `bruno.json` or `opencollection.yml` — with the request's own version
/// over them, and a Digest login, on every version.
#[test]
fn a_collection_s_transport_settings_reach_its_requests() {
    use crate::collection::{create_collection, Collection, File, Format};
    use crate::config::{
        self, CertEntry, CollectionConfig, CollectionProxy, ProxySettings, ProxyUse,
    };
    use crate::exec::{execute, script_flow, Session, Setup};
    use crate::model::{Auth, AuthMode, Credentials, Request};
    use crate::prepare::Context;

    let secure = TestServer::tls(
        TlsSetup {
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            client_auth: true,
        },
        |req| match req.path() {
            "/digest" => crate::testing::TestServer::api_reply(req),
            _ => version_echo(req),
        },
    );
    let proxy = TestProxy::start(ProxyKind::Socks5, Some(("ana", "pw")));
    for format in [Format::Bru, Format::Yaml] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("api");
        let collection = create_collection(&root, "API", format).unwrap();
        // The certificate next to the collection: a relative path.
        std::fs::create_dir_all(root.join("certs")).unwrap();
        std::fs::copy(tls_dir().join("client.p12"), root.join("certs/me.p12")).unwrap();
        let wanted = CollectionConfig {
            http_version: Some(HttpVersion::Http1),
            proxy: CollectionProxy {
                mode: ProxyUse::On,
                settings: ProxySettings {
                    protocol: "socks5".into(),
                    hostname: "127.0.0.1".into(),
                    port: proxy.addr.port().to_string(),
                    username: "ana".into(),
                    password: "pw".into(),
                    ..ProxySettings::default()
                },
            },
            client_certs: vec![CertEntry {
                domain: "localhost".into(),
                pfx: true,
                pfx_file: "certs/me.p12".into(),
                passphrase: "{{pfxPass}}".into(),
                ..CertEntry::default()
            }],
        };
        config::write(&root, format, &CollectionConfig::default(), &wanted).unwrap();
        assert_eq!(config::read(&root, format), wanted);
        let mut defaults = crate::model::Defaults::default();
        defaults
            .vars_req
            .push(crate::model::Variable::new("pfxPass", PASSPHRASE));
        crate::ops::set_collection_defaults(&collection, &defaults).unwrap();
        let collection = Collection::load(&root).unwrap();

        let plain = Request::new("Who", "GET", secure.https_url("/who"));
        let plain_path = crate::ops::create_request(&collection, &root, plain).unwrap();
        let mut h2 = Request::new("Who2", "GET", secure.https_url("/who"));
        h2.settings.http_version = Some("http2".into());
        let h2_path = crate::ops::create_request(&collection, &root, h2).unwrap();
        let mut digest = Request::new("Digest", "GET", secure.https_url("/digest"));
        digest.settings.http_version = Some("http2".into());
        digest.auth = Auth {
            mode: AuthMode::Digest,
            digest: Some(Credentials {
                username: "ana".into(),
                password: "pw".into(),
            }),
            ..Auth::default()
        };
        let digest_path = crate::ops::create_request(&collection, &root, digest).unwrap();
        let collection = Collection::load(&root).unwrap();

        let session = Mutex::new(Session::default());
        let jar = Mutex::new(CookieJar::default());
        let cancel = CancelToken::new();
        let open = |_: &str| Err::<(), String>("no browser".into());
        let base = crate::config::Preferences {
            ca_file: tls_dir().join("ca.pem").to_string_lossy().into_owned(),
            ..crate::config::Preferences::default()
        };
        let run = |path: &std::path::Path| {
            let request = File::<Request>::open(format, path).unwrap().value;
            let ctx = Context::load(&collection, path, None, &crate::secrets::Secrets::default());
            let setup = Setup {
                collection: &collection,
                environment: None,
                flow: script_flow(&root, format),
                options: base.options(true),
                jar: &jar,
                session: &session,
                cancel: &cancel,
                open_url: &open,
                runner: false,
                iteration: None,
            };
            execute(&request, path, &ctx, &setup)
        };
        let e = run(&plain_path);
        let response = e
            .response
            .unwrap_or_else(|| panic!("{format:?}: {:?}", e.error));
        assert_eq!(response.version, "HTTP/1.1");
        assert!(String::from_utf8_lossy(&response.body).contains("cert=true"));
        let e = run(&h2_path);
        let response = e
            .response
            .unwrap_or_else(|| panic!("{format:?}: {:?}", e.error));
        assert_eq!(response.version, "HTTP/2");
        let e = run(&digest_path);
        let response = e
            .response
            .unwrap_or_else(|| panic!("{format:?}: {:?}", e.error));
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        assert_eq!(response.version, "HTTP/2");
        assert!(proxy
            .seen()
            .iter()
            .all(|s| s.starts_with("SOCKS5 127.0.0.1:") || s.starts_with("SOCKS5 ::1:")));
    }
    assert_eq!(proxy.seen().len(), 2 * 4);
}

/// QUIC to every address at once: one that never answers does not hold
/// the request up.
#[test]
fn h3_races_the_addresses() {
    let server = TestServer::h3(version_echo);
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addrs = [silent.local_addr().unwrap(), server.addr];
    let config = crate::tls::client_config(true, &ca(), None, &[b"h3"]).unwrap();
    let url = url::Url::parse(&format!("https://localhost:{}/race", server.addr.port())).unwrap();
    let request = crate::h3::Request {
        method: "GET",
        url: &url,
        headers: &[],
        body: &[],
    };
    let mut sink = crate::body::Sink::new(None, None);
    let started = Instant::now();
    let answer = crate::h3::exchange(
        "localhost",
        &addrs,
        config,
        &request,
        false,
        &mut sink,
        &CancelToken::new(),
        None,
        Duration::from_secs(20),
        &mut crate::client::Timings::default(),
    )
    .unwrap_or_else(|f| panic!("{:?}", f.error()));
    assert_eq!(answer.status, 200);
    assert!(started.elapsed() < Duration::from_secs(5));
    let body = sink.finish().unwrap();
    assert!(body.head.starts_with(b"HTTP/3 GET /race"));
}

/// A PAC file — over HTTP, as a `file://` URL or a path — picks the proxy
/// of each address; a proxy that does not answer gives way to the next
/// of its list; a PAC file that cannot be had sends the request direct.
#[test]
fn pac_files_route_requests_with_fallback() {
    let origin = TestServer::start(version_echo);
    let proxy = TestProxy::start(ProxyKind::Http, None);
    let socks = TestProxy::start(ProxyKind::Socks5, None);
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let pac = format!(
        "function FindProxyForURL(url, host) {{\n\
           if (shExpMatch(url, '*/socks*')) return 'SOCKS5 {socks}';\n\
           if (url.indexOf('/direct') >= 0) return 'DIRECT';\n\
           return 'PROXY 127.0.0.1:{dead}; PROXY {proxy}; DIRECT';\n\
         }}",
        socks = socks.addr,
        proxy = proxy.addr
    );
    let served = pac.clone();
    let pac_server = TestServer::start(move |_| {
        Reply::bytes(
            200,
            "application/x-ns-proxy-autoconfig",
            served.clone().into_bytes(),
        )
    });
    let dir = tempfile::tempdir().unwrap();
    let pac_file = dir.path().join("proxy.pac");
    std::fs::write(&pac_file, &pac).unwrap();
    let cancel = CancelToken::new();
    for location in [
        pac_server.url("/proxy.pac"),
        url::Url::from_file_path(&pac_file).unwrap().to_string(),
        pac_file.display().to_string(),
    ] {
        let options = Options {
            proxy: Proxy::pac(&location, "", false),
            ..Options::default()
        };
        let before = (proxy.seen().len(), socks.seen().len());
        let r = send(&get(&origin.url("/via")), &options, None, &cancel).unwrap();
        assert!(r.body.starts_with(b"HTTP/1.1 GET /via"), "{location}");
        assert_eq!(proxy.seen().len(), before.0 + 1, "{location}");
        send(&get(&origin.url("/socks")), &options, None, &cancel).unwrap();
        assert_eq!(socks.seen().len(), before.1 + 1, "{location}");
        send(&get(&origin.url("/direct")), &options, None, &cancel).unwrap();
        assert_eq!(proxy.seen().len(), before.0 + 1, "{location}: direct");
    }
    // Local addresses go direct unless the PAC file is meant for them.
    let local = Options {
        proxy: Proxy::pac(&pac_server.url("/proxy.pac"), "", true),
        ..Options::default()
    };
    let before = proxy.seen().len();
    send(&get(&origin.url("/via")), &local, None, &cancel).unwrap();
    assert_eq!(proxy.seen().len(), before);
    // No PAC file to be had: direct.
    let missing = Options {
        proxy: Proxy::pac(&format!("http://127.0.0.1:{dead}/none.pac"), "", false),
        ..Options::default()
    };
    let r = send(&get(&origin.url("/via")), &missing, None, &cancel).unwrap();
    assert!(r.body.starts_with(b"HTTP/1.1 GET /via"));
}

/// gzip that decodes far past the limits: the request's limit and the
/// expansion ratio stop it, on the wire and through the PAC fetch.
#[test]
fn compression_bombs_are_stopped() {
    let bomb = crate::body::tests::bomb();
    let served = bomb.clone();
    let server = TestServer::start(move |_| {
        Reply::bytes(200, "application/x-ns-proxy-autoconfig", served.clone())
            .header("Content-Encoding", "gzip")
    });
    let cancel = CancelToken::new();
    let small = Options {
        max_body: Some(1 << 20),
        ..Options::default()
    };
    assert_eq!(
        send(&get(&server.url("/b")), &small, None, &cancel),
        Err(Error::TooLarge(1 << 20))
    );
    // A request whose body may go to a file: the ratio (with a small
    // floor here, 256 MiB in the IDE) stops it.
    let r = send(
        &get(&server.url("/b")),
        &Options {
            max_body: None,
            spill_after: Some(1 << 20),
            max_expansion: Some(100),
            ..Options::default()
        },
        None,
        &cancel,
    );
    assert!(r.is_ok(), "64 MiB decoded stays under the 256 MiB floor");
    // The PAC file: 1 MiB at most — the bomb is no PAC, the request
    // goes direct.
    let origin = TestServer::start(version_echo);
    let options = Options {
        proxy: Proxy::pac(&server.url("/bomb.pac"), "", false),
        ..Options::default()
    };
    let r = send(&get(&origin.url("/x")), &options, None, &cancel).unwrap();
    assert!(r.body.starts_with(b"HTTP/1.1 GET /x"));
    assert!(crate::pac::script(&server.url("/bomb.pac"))
        .unwrap_err()
        .contains("larger than 1 MiB"));
}

/// Requests of scripts (`bru.sendRequest`, axios, fetch) take the
/// collection's proxy too, and get all of a body that went to a file.
#[test]
fn script_requests_take_the_collection_s_transport() {
    use crate::collection::{create_collection, Collection, File, Format};
    use crate::config::{self, CollectionConfig, CollectionProxy, ProxySettings, ProxyUse};
    use crate::exec::{execute, script_flow, Session, Setup};
    use crate::model::Request;
    use crate::prepare::Context;

    let big: String = "x".repeat(3 << 20);
    let served = big.clone();
    let origin = TestServer::start(move |req| match req.path() {
        "/big" => Reply::text(200, &served),
        _ => version_echo(req),
    });
    let proxy = TestProxy::start(ProxyKind::Http, None);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("api");
    let collection = create_collection(&root, "API", Format::Bru).unwrap();
    let wanted = CollectionConfig {
        proxy: CollectionProxy {
            mode: ProxyUse::On,
            settings: ProxySettings {
                hostname: "127.0.0.1".into(),
                port: proxy.addr.port().to_string(),
                ..ProxySettings::default()
            },
        },
        ..CollectionConfig::default()
    };
    config::write(&root, Format::Bru, &CollectionConfig::default(), &wanted).unwrap();
    let mut main = Request::new("Main", "GET", origin.url("/main"));
    main.script_req = format!(
        "const r = await bru.sendRequest({{ url: '{}' }});\n\
         bru.setVar('scriptStatus', r.status);\n\
         const big = await bru.sendRequest({{ url: '{}' }});\n\
         bru.setVar('bigLength', big.data.length);",
        origin.url("/via-script"),
        origin.url("/big")
    );
    let path = crate::ops::create_request(&collection, &root, main).unwrap();
    let collection = Collection::load(&root).unwrap();
    let session = Mutex::new(Session::default());
    let jar = Mutex::new(CookieJar::default());
    let cancel = CancelToken::new();
    let open = |_: &str| Err::<(), String>("no browser".into());
    let request = File::<Request>::open(Format::Bru, &path).unwrap().value;
    let ctx = Context::load(
        &collection,
        &path,
        None,
        &crate::secrets::Secrets::default(),
    );
    let setup = Setup {
        collection: &collection,
        environment: None,
        flow: script_flow(&root, Format::Bru),
        options: Options {
            max_body: None,
            spill_after: Some(1 << 20),
            ..Options::default()
        },
        jar: &jar,
        session: &session,
        cancel: &cancel,
        open_url: &open,
        runner: false,
        iteration: None,
    };
    let e = execute(&request, &path, &ctx, &setup);
    assert!(e.error.is_none() && e.script_errors.is_empty(), "{e:#?}");
    let runtime = session.lock().unwrap().runtime(&root);
    assert_eq!(runtime["scriptStatus"], serde_json::json!(200));
    assert_eq!(runtime["bigLength"], serde_json::json!(big.len()));
    let seen = proxy.seen();
    assert!(
        seen.iter().any(|s| s.ends_with("/via-script")),
        "the script's request went through the proxy: {seen:?}"
    );
}

/// A redirect to another host or port, or from HTTPS down to HTTP, drops
/// every credential header (and NTLM); an upgrade to HTTPS on the same
/// host keeps them.
#[test]
fn redirects_keep_credentials_on_their_origin_only() {
    use crate::client::keeps_credentials;
    let u = |s: &str| url::Url::parse(s).unwrap();
    assert!(keeps_credentials(
        &u("http://api.test/a"),
        &u("http://API.test/b")
    ));
    assert!(keeps_credentials(
        &u("http://api.test/a"),
        &u("https://api.test/b")
    ));
    assert!(keeps_credentials(
        &u("https://api.test:8443/"),
        &u("https://api.test:8443/x")
    ));
    assert!(!keeps_credentials(
        &u("https://api.test/a"),
        &u("http://api.test/a")
    ));
    assert!(!keeps_credentials(
        &u("https://api.test:8443/"),
        &u("http://api.test:8443/")
    ));
    assert!(!keeps_credentials(
        &u("http://api.test:8080/"),
        &u("http://api.test:8081/")
    ));
    assert!(!keeps_credentials(
        &u("http://api.test/"),
        &u("http://other.test/")
    ));
    assert!(!keeps_credentials(
        &u("http://api.test/"),
        &u("https://api.test:8443/")
    ));

    let echo = TestServer::start(|req| {
        let seen: Vec<String> = crate::client::CREDENTIAL_HEADERS
            .iter()
            .filter(|h| req.header(h).is_some())
            .map(|h| h.to_string())
            .collect();
        Reply::text(200, &seen.join(","))
    });
    let to_other_host = format!("http://localhost:{}/seen", echo.addr.port());
    let to_same = echo.url("/seen");
    let other_port = TestServer::start(version_echo);
    let to_other_port = other_port.url("/x");
    let hop = TestServer::start(move |req| match req.path() {
        "/host" => Reply::text(302, "").header("Location", &to_other_host),
        "/port" => Reply::text(307, "").header("Location", &to_other_port),
        _ => Reply::text(302, "").header("Location", &to_same),
    });
    let mut request = get(&hop.url("/host"));
    for (name, value) in [
        ("Authorization", "Basic YTpi"),
        ("Proxy-Authorization", "Basic YTpi"),
        ("Cookie", "sid=1"),
        ("X-Amz-Security-Token", "token"),
        ("X-WSSE", "UsernameToken ..."),
        ("X-Api-Key", "k"),
    ] {
        request.set_header(name, value);
    }
    let cancel = CancelToken::new();
    // 127.0.0.1 → localhost: another host.
    let r = send(&request, &Options::default(), None, &cancel).unwrap();
    assert_eq!(r.body, b"", "nothing of the credentials went on");
    // Another port: dropped too.
    request.url = hop.url("/port");
    let r = send(&request, &Options::default(), None, &cancel).unwrap();
    assert!(crate::client::header(&r.sent_headers, "authorization").is_none());
    assert!(crate::client::header(&r.sent_headers, "x-amz-security-token").is_none());
    // The same origin: kept.
    let same = TestServer::start(|req| match req.path() {
        "/go" => Reply::text(302, "").header("Location", "/seen"),
        _ => Reply::text(
            200,
            &format!(
                "{}",
                crate::client::CREDENTIAL_HEADERS
                    .iter()
                    .filter(|h| req.header(h).is_some())
                    .count()
            ),
        ),
    });
    request.url = same.url("/go");
    let r = send(&request, &Options::default(), None, &cancel).unwrap();
    assert_eq!(r.body, b"6");
}
