//! The auth modes that sign (L-25) end to end: NTLM's handshake with a
//! server that authenticates connections and through a proxy that wants
//! NTLM (`CONNECT` and plain HTTP), and every mode sent from a collection
//! (inherited, with variables, after a pre-request script) to servers that
//! verify what they receive; both formats keep what was set.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;

use crate::client::{
    send, CancelToken, Error, HttpVersion, Options, Proxy, TlsOptions, WireRequest,
};
use crate::collection::{create_collection, Collection, File, Format};
use crate::cookies::CookieJar;
use crate::exec::{execute, script_flow, Execution, Session, Setup};
use crate::model::*;
use crate::ntlm::Credentials as NtlmCredentials;
use crate::ops;
use crate::prepare::Context;
use crate::secrets::Secrets;
use crate::testing::auth::*;
use crate::testing::net::{tls_dir, TlsSetup};
use crate::testing::TestServer;

fn ntlm_options() -> Options {
    Options {
        ntlm: Some(NtlmCredentials::new(
            &format!("{NTLM_DOMAIN}\\{NTLM_USER}"),
            NTLM_PASSWORD,
            "",
        )),
        ..Options::default()
    }
}

fn json(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

#[test]
fn ntlm_handshake_on_one_keep_alive_connection() {
    let server = NtlmServer::start(false);
    let cancel = CancelToken::new();
    // HTTP/2 asked for: NTLM goes with HTTP/1.1.
    let options = Options {
        http_version: HttpVersion::Http2,
        ..ntlm_options()
    };
    let r = send(
        &WireRequest::new("GET", &server.url("/one")),
        &options,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.version, "HTTP/1.1");
    let body = json(&r.body);
    assert_eq!(body["user"], NTLM_USER);
    assert_eq!(
        body["request"], 2,
        "NEGOTIATE, then AUTHENTICATE with the request"
    );
    let seen = server.seen();
    assert_eq!(
        seen.iter().map(|s| s.message).collect::<Vec<_>>(),
        vec![1, 3]
    );
    assert_eq!(server.connections(), 1, "{seen:?}");
    assert!(crate::client::header(&r.sent_headers, "authorization")
        .unwrap()
        .starts_with("NTLM TlRMTVNTUAADAAAA"));

    // A body goes with both messages, whole.
    let mut post = WireRequest::new("POST", &server.url("/post"));
    post.set_header("Content-Type", "application/json");
    post.body = b"{\"n\": 1}".to_vec();
    let r = send(&post, &options, None, &cancel).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(json(&r.body)["body"], "{\"n\": 1}");

    // A redirect on the same host: a new connection, a new handshake.
    let before = server.seen().len();
    let r = send(
        &WireRequest::new("GET", &server.url("/redirect")),
        &options,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!((r.status, r.hops.len()), (200, 1));
    assert_eq!(json(&r.body)["path"], "/after");
    let after: Vec<u32> = server.seen()[before..].iter().map(|s| s.message).collect();
    assert_eq!(after, vec![1, 3, 1, 3]);

    // The wrong password: the server's 401.
    let wrong = Options {
        ntlm: Some(NtlmCredentials::new(NTLM_USER, "nope", NTLM_DOMAIN)),
        ..Options::default()
    };
    let r = send(
        &WireRequest::new("GET", &server.url("/x")),
        &wrong,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 401);
    // Without NTLM: the 401 that offers it.
    let r = send(
        &WireRequest::new("GET", &server.url("/x")),
        &Options::default(),
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 401);
    assert!(crate::ntlm::is_offered(&r.headers, "www-authenticate"));
}

#[test]
fn ntlm_against_a_server_that_closes_the_connection_is_explained() {
    let server = NtlmServer::start(true);
    let r = send(
        &WireRequest::new("GET", &server.url("/")),
        &ntlm_options(),
        None,
        &CancelToken::new(),
    );
    match r {
        Err(Error::Protocol(e)) => assert!(e.contains("NTLM"), "{e}"),
        other => panic!("{other:?}"),
    }
}

fn ca() -> TlsOptions {
    TlsOptions {
        ca_files: vec![tls_dir().join("ca.pem")],
        ..TlsOptions::default()
    }
}

#[test]
fn a_proxy_that_wants_ntlm_on_connect_and_on_plain_http() {
    let proxy = NtlmProxy::start();
    let secure = TestServer::tls(TlsSetup::default(), TestServer::api_reply);
    let plain = TestServer::api();
    let cancel = CancelToken::new();
    let options = Options {
        proxy: Proxy::manual(&proxy.url(), "", false),
        tls: ca(),
        ..Options::default()
    };
    // HTTPS: Basic refused with 407 NTLM, then the handshake on CONNECT.
    let r = send(
        &WireRequest::new("GET", &secure.https_url("/echo")),
        &options,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 200);
    let seen = proxy.seen();
    assert_eq!(seen[..3], ["407 Basic", "NTLM 1", "NTLM 3"], "{seen:?}");
    assert!(seen[3].starts_with("CONNECT localhost:"), "{seen:?}");
    // Plain HTTP (the absolute form): the proxy is known to want NTLM now.
    let r = send(
        &WireRequest::new("GET", &plain.url("/echo?x=1")),
        &options,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(json(&r.body)["query"]["x"], "1");
    let seen = proxy.seen();
    assert_eq!(seen[4..6], ["NTLM 1", "NTLM 3"], "{seen:?}");
    assert!(seen[6].starts_with("GET http://127.0.0.1:"), "{seen:?}");
    assert!(!seen[4..].iter().any(|s| s.starts_with("407")), "{seen:?}");

    // NTLM to the proxy and to the server, on one connection through it.
    let ntlm_server = NtlmServer::start(false);
    let both = Options {
        proxy: Proxy::manual(&proxy.url(), "", false),
        ..ntlm_options()
    };
    let r = send(
        &WireRequest::new("GET", &ntlm_server.url("/deep")),
        &both,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(ntlm_server.connections(), 1, "{:?}", ntlm_server.seen());

    // A fresh proxy and plain HTTP first: 407 to Basic, then NTLM.
    let fresh = NtlmProxy::start();
    let options = Options {
        proxy: Proxy::manual(&fresh.url(), "", false),
        ..Options::default()
    };
    let r = send(
        &WireRequest::new("GET", &plain.url("/echo")),
        &options,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 200);
    let seen = fresh.seen();
    assert_eq!(seen[..3], ["407 Basic", "NTLM 1", "NTLM 3"], "{seen:?}");

    // The wrong password: said plainly.
    let other = NtlmProxy::start();
    let wrong = Options {
        proxy: Proxy::manual(
            &format!("http://{NTLM_DOMAIN}%5C{NTLM_USER}:nope@{}", other.addr),
            "",
            false,
        ),
        tls: ca(),
        ..Options::default()
    };
    match send(
        &WireRequest::new("GET", &secure.https_url("/echo")),
        &wrong,
        None,
        &cancel,
    ) {
        Err(Error::Proxy(e)) => assert!(e.contains("refused the NTLM credentials"), "{e}"),
        other => panic!("{other:?}"),
    }
    let r = send(
        &WireRequest::new("GET", &plain.url("/echo")),
        &wrong,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 407);
}

// ---------------------------------------------------------------------------
// From a collection.

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("phpide-http-auth-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Bench {
    collection: Collection,
    session: Mutex<Session>,
    jar: Mutex<CookieJar>,
    cancel: CancelToken,
}

impl Bench {
    fn new(root: &Path, format: Format) -> Bench {
        Bench {
            collection: create_collection(root, "Auth", format).unwrap(),
            session: Mutex::default(),
            jar: Mutex::default(),
            cancel: CancelToken::new(),
        }
    }

    fn reload(&mut self) {
        self.collection = Collection::load(&self.collection.root).unwrap();
    }

    fn run(&self, path: &Path) -> Execution {
        let request = File::<Request>::open(self.collection.format, path)
            .unwrap()
            .value;
        let ctx = Context::load(&self.collection, path, None, &Secrets::default());
        let open = |_: &str| Err::<(), String>("no browser in tests".into());
        let setup = Setup {
            collection: &self.collection,
            environment: None,
            flow: script_flow(&self.collection.root, self.collection.format),
            options: Options::default(),
            jar: &self.jar,
            session: &self.session,
            cancel: &self.cancel,
            open_url: &open,
            runner: false,
        };
        execute(&request, path, &ctx, &setup)
    }
}

fn status_ok(r: &mut Request) {
    r.assertions.push(Assertion {
        expression: "res.status".into(),
        value: "eq 200".into(),
        enabled: true,
        ..Assertion::default()
    });
}

/// The modes as a user would set them, with variables.
fn modes(base: &str, ntlm: &str) -> Vec<(Request, AuthMode)> {
    let mut out = Vec::new();
    let mut add = |name: &str, method: &str, url: String, auth: Auth, body: Option<&str>| {
        let mut r = Request::new(name, method, url);
        let mode = auth.mode.clone();
        r.auth = auth;
        if let Some(b) = body {
            r.body.mode = BodyMode::Json;
            r.body.json = b.into();
        }
        r.vars_req.push(Variable::new("secret", "set-by-var"));
        // Scripts see the mode, and change the request before it is signed.
        r.script_req = format!(
            "if (req.getAuthMode() !== '{}') throw new Error('mode ' + req.getAuthMode());\nreq.setHeader('X-Signed-Late', 'yes');",
            mode.bru_name()
        );
        status_ok(&mut r);
        out.push((r, mode));
    };
    add(
        "WSSE",
        "POST",
        format!("{base}/auth/wsse"),
        Auth {
            mode: AuthMode::Wsse,
            wsse: Some(creds(WSSE_USER, "{{wssePassword}}")),
            ..Auth::default()
        },
        None,
    );
    for (i, (method, placement)) in [
        ("HMAC-SHA1", "header"),
        ("HMAC-SHA256", "query"),
        ("HMAC-SHA512", "body"),
        ("PLAINTEXT", "header"),
    ]
    .into_iter()
    .enumerate()
    {
        add(
            &format!("OAuth1 {i}"),
            "POST",
            format!("{base}/auth/oauth1?page=2&q=a+b"),
            Auth {
                mode: AuthMode::OAuth1,
                oauth1: Some(OAuth1 {
                    consumer_key: "ck".into(),
                    consumer_secret: OAUTH1_CONSUMER_SECRET.into(),
                    access_token: "{{token}}".into(),
                    token_secret: OAUTH1_TOKEN_SECRET.into(),
                    signature_method: method.into(),
                    placement: placement.into(),
                    realm: "Photos".into(),
                    include_body_hash: placement == "header",
                    ..OAuth1::default()
                }),
                ..Auth::default()
            },
            (placement != "body").then_some("{\"a\": 1}"),
        );
    }
    for service in ["s3", "execute-api"] {
        add(
            &format!("AWS {service}"),
            "PUT",
            format!("{base}/auth/aws/key%20one?b=2&a=1"),
            Auth {
                mode: AuthMode::AwsV4,
                awsv4: Some(AwsV4 {
                    access_key_id: AWS_ACCESS_KEY.into(),
                    secret_access_key: "{{awsSecret}}".into(),
                    service: service.into(),
                    region: "eu-west-1".into(),
                    ..AwsV4::default()
                }),
                ..Auth::default()
            },
            Some("{\"put\": true}"),
        );
    }
    add(
        "EdgeGrid",
        "POST",
        format!("{base}/auth/edgegrid?x=1"),
        Auth {
            mode: AuthMode::EdgeGrid,
            edgegrid: Some(EdgeGrid {
                access_token: "akab-access".into(),
                client_token: "akab-client".into(),
                client_secret: EDGEGRID_CLIENT_SECRET.into(),
                headers_to_sign: "X-Signed-Late".into(),
                ..EdgeGrid::default()
            }),
            ..Auth::default()
        },
        Some("{\"edge\": true}"),
    );
    add(
        "Digest auth-int",
        "POST",
        format!("{base}/auth/digest-int"),
        Auth {
            mode: AuthMode::Digest,
            digest: Some(creds(DIGEST_USER, DIGEST_PASSWORD)),
            ..Auth::default()
        },
        Some("{\"int\": true}"),
    );
    add(
        "NTLM",
        "POST",
        format!("{ntlm}/ntlm"),
        Auth {
            mode: AuthMode::Ntlm,
            ntlm: Some(Ntlm {
                username: NTLM_USER.into(),
                password: "{{ntlmPassword}}".into(),
                domain: NTLM_DOMAIN.into(),
            }),
            ..Auth::default()
        },
        Some("{\"ntlm\": true}"),
    );
    // The test server learns which headers EdgeGrid signed.
    for (r, mode) in &mut out {
        if *mode == AuthMode::EdgeGrid {
            r.headers
                .push(KeyValue::new("X-Test-Headers-To-Sign", "X-Signed-Late"));
        }
    }
    out
}

fn creds(user: &str, password: &str) -> Credentials {
    Credentials {
        username: user.into(),
        password: password.into(),
    }
}

#[test]
fn every_mode_from_a_collection_in_both_formats() {
    let api = TestServer::api();
    let ntlm = NtlmServer::start(false);
    for format in [Format::Bru, Format::Yaml] {
        let dir = temp(&format!("modes-{format:?}"));
        let root = dir.join("api");
        let mut bench = Bench::new(&root, format);
        // The secrets come from the collection's variables.
        let defaults = Defaults {
            vars_req: vec![
                Variable::new("wssePassword", WSSE_PASSWORD),
                Variable::new("token", "tok"),
                Variable::new("awsSecret", AWS_SECRET_KEY),
                Variable::new("ntlmPassword", NTLM_PASSWORD),
            ],
            ..Defaults::default()
        };
        ops::set_collection_defaults(&bench.collection, &defaults).unwrap();
        bench.reload();
        for (request, mode) in modes(&api.url(""), &ntlm.url("")) {
            let name = request.name.clone();
            let path = ops::create_request(&bench.collection, &root, request.clone()).unwrap();
            // What was written reads back the same.
            let back = File::<Request>::open(format, &path).unwrap().value;
            assert_eq!(back.auth, request.auth, "{format:?} {name}");
            bench.reload();
            let exec = bench.run(&path);
            assert!(exec.passed(), "{format:?} {name}: {exec:#?}");
            assert!(
                exec.warnings.is_empty(),
                "{format:?} {name}: {:?}",
                exec.warnings
            );
            let sent = exec.sent.as_ref().unwrap();
            assert_eq!(sent.header("x-signed-late"), Some("yes"));
            let body = json(&exec.response.as_ref().unwrap().body);
            match mode {
                AuthMode::OAuth1 => {
                    assert_eq!(body["token"], "tok", "{name}");
                    let header = request.auth.oauth1.as_ref().unwrap().placement == "header";
                    assert_eq!(
                        body["bodyHash"].as_str().unwrap().is_empty(),
                        !header,
                        "{name}"
                    );
                }
                AuthMode::AwsV4 => {
                    let service = request.auth.awsv4.as_ref().unwrap().service.clone();
                    assert_eq!(body["service"], service.as_str());
                    assert_eq!(
                        sent.header("x-amz-content-sha256").is_some(),
                        service == "s3"
                    );
                }
                AuthMode::Ntlm => assert_eq!(body["body"], "{\"ntlm\": true}"),
                _ => {}
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn inherited_from_the_folder_and_the_collection() {
    let api = TestServer::api();
    let ntlm = NtlmServer::start(false);
    let dir = temp("inherit");
    let root = dir.join("api");
    let mut bench = Bench::new(&root, Format::Yaml);
    // The collection: NTLM; a folder: WSSE.
    let collection = Defaults {
        auth: Auth {
            mode: AuthMode::Ntlm,
            ntlm: Some(Ntlm {
                username: format!("{NTLM_DOMAIN}\\{NTLM_USER}"),
                password: NTLM_PASSWORD.into(),
                domain: String::new(),
            }),
            ..Auth::default()
        },
        ..Defaults::default()
    };
    ops::set_collection_defaults(&bench.collection, &collection).unwrap();
    let folder = ops::create_folder(&bench.collection, &root, "Soap").unwrap();
    bench.reload();
    let soap = Defaults {
        auth: Auth {
            mode: AuthMode::Wsse,
            wsse: Some(creds(WSSE_USER, WSSE_PASSWORD)),
            ..Auth::default()
        },
        ..Defaults::default()
    };
    ops::set_folder_defaults(&bench.collection, &folder, &soap).unwrap();
    bench.reload();
    let mut at_root = Request::new("At root", "GET", ntlm.url("/x"));
    at_root.auth.mode = AuthMode::Inherit;
    status_ok(&mut at_root);
    let mut in_folder = Request::new("In folder", "POST", api.url("/auth/wsse"));
    in_folder.auth.mode = AuthMode::Inherit;
    status_ok(&mut in_folder);
    let a = ops::create_request(&bench.collection, &root, at_root).unwrap();
    let b = ops::create_request(&bench.collection, &folder, in_folder).unwrap();
    bench.reload();
    let exec = bench.run(&a);
    assert!(exec.passed(), "{exec:#?}");
    let exec = bench.run(&b);
    assert!(exec.passed(), "{exec:#?}");
    assert!(exec.sent.unwrap().header("x-wsse").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn errors_and_profiles() {
    // EdgeGrid without its tokens, an RSA method without a key: the
    // request does not go, and says why.
    let ctx = Context::default();
    let vars = crate::vars::Vars::new();
    let mut r = Request::new("r", "GET", "http://h.test/x");
    r.auth.mode = AuthMode::EdgeGrid;
    let e = crate::prepare::prepare(&r, &ctx, &vars).unwrap_err();
    assert!(
        e.starts_with("EdgeGrid: the access token is required"),
        "{e}"
    );
    r.auth = Auth {
        mode: AuthMode::OAuth1,
        oauth1: Some(OAuth1 {
            signature_method: "RSA-SHA256".into(),
            private_key: "keys/missing.pem".into(),
            private_key_file: true,
            ..OAuth1::default()
        }),
        ..Auth::default()
    };
    let e = crate::prepare::prepare(&r, &ctx, &vars).unwrap_err();
    assert!(e.starts_with("OAuth 1: could not read the key"), "{e}");
    // A key file relative to the collection.
    let dir = temp("rsa");
    std::fs::create_dir_all(dir.join("keys")).unwrap();
    std::fs::copy(
        tls_dir().join("client-key.pem"),
        dir.join("keys/missing.pem"),
    )
    .unwrap();
    let ctx = Context {
        root: dir.clone(),
        ..Context::default()
    };
    let p = crate::prepare::prepare(&r, &ctx, &vars).unwrap();
    assert!(p
        .wire
        .header("authorization")
        .unwrap()
        .contains("oauth_signature_method=\"RSA-SHA256\""));
    // AWS keys from a profile in the shared files.
    std::fs::write(
        dir.join("credentials"),
        "[ide]\naws_access_key_id = AKIDPROFILE\naws_secret_access_key = from-profile\n",
    )
    .unwrap();
    std::fs::write(dir.join("config"), "[profile ide]\nregion = sa-east-1\n").unwrap();
    let keys = crate::aws::profile_in(
        "ide",
        Some(dir.join("credentials")),
        Some(dir.join("config")),
    )
    .unwrap();
    assert_eq!(
        (
            keys.access_key_id.as_str(),
            keys.secret_access_key.as_str(),
            keys.region.as_str()
        ),
        ("AKIDPROFILE", "from-profile", "sa-east-1")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A real S3 server checks the signatures when `PHPIDE_TEST_S3` names it:
/// `http://127.0.0.1:9000 <access key> <secret key>` (MinIO, RustFS…).
#[test]
fn a_real_s3_server_when_there_is_one() {
    let Ok(target) = std::env::var("PHPIDE_TEST_S3") else {
        eprintln!("SKIPPED: PHPIDE_TEST_S3 is not set");
        return;
    };
    let parts: Vec<&str> = target.split_whitespace().collect();
    let [base, key, secret] = parts[..] else {
        panic!("PHPIDE_TEST_S3: <url> <access key> <secret key>");
    };
    let config = crate::aws::Config {
        access_key_id: key.into(),
        secret_access_key: secret.into(),
        service: "s3".into(),
        region: "us-east-1".into(),
        ..crate::aws::Config::default()
    };
    let cancel = CancelToken::new();
    let call = |method: &str, path: &str, body: &[u8], content_type: Option<&str>| {
        let mut wire = WireRequest::new(method, &format!("{base}{path}"));
        if let Some(ct) = content_type {
            wire.set_header("Content-Type", ct);
        }
        wire.set_header("X-Amz-Meta-Note", "  signed   by the IDE ");
        wire.body = body.to_vec();
        crate::aws::sign(&config, &mut wire, None).unwrap();
        let r = send(&wire, &Options::default(), None, &cancel).unwrap();
        eprintln!("{method} {path} -> {}", r.status);
        assert!(
            (200..300).contains(&r.status),
            "{method} {path}: {} {}",
            r.status,
            String::from_utf8_lossy(&r.body)
        );
        r
    };
    let bucket = format!("phpide-{}", std::process::id());
    call("PUT", &format!("/{bucket}"), b"", None);
    let object = format!("/{bucket}/dir/a%20file%20%C3%A7%2B%281%29.json");
    call(
        "PUT",
        &object,
        b"{\"hello\": \"s3\"}",
        Some("application/json"),
    );
    let r = call("GET", &object, b"", None);
    assert_eq!(r.body, b"{\"hello\": \"s3\"}");
    let r = call(
        "GET",
        &format!("/{bucket}?list-type=2&prefix=dir%2F&max-keys=10"),
        b"",
        None,
    );
    assert!(String::from_utf8_lossy(&r.body).contains("a file"));
    // A wrong secret is refused.
    let mut bad = WireRequest::new("GET", &format!("{base}{object}"));
    crate::aws::sign(
        &crate::aws::Config {
            secret_access_key: "wrong".into(),
            ..config.clone()
        },
        &mut bad,
        None,
    )
    .unwrap();
    assert_eq!(
        send(&bad, &Options::default(), None, &cancel)
            .unwrap()
            .status,
        403
    );
    call("DELETE", &object, b"", None);
    call("DELETE", &format!("/{bucket}"), b"", None);
}

/// Another NTLM server (Bruno's testbench, IIS…) when `PHPIDE_TEST_NTLM`
/// names it: `<url> <DOMAIN\user> <password>`.
#[test]
fn a_real_ntlm_server_when_there_is_one() {
    let Ok(target) = std::env::var("PHPIDE_TEST_NTLM") else {
        eprintln!("SKIPPED: PHPIDE_TEST_NTLM is not set");
        return;
    };
    let parts: Vec<&str> = target.split_whitespace().collect();
    let [url, user, password] = parts[..] else {
        panic!("PHPIDE_TEST_NTLM: <url> <DOMAIN\\user> <password>");
    };
    let cancel = CancelToken::new();
    let options = Options {
        ntlm: Some(NtlmCredentials::new(user, password, "")),
        ..Options::default()
    };
    for method in ["GET", "POST"] {
        let mut wire = WireRequest::new(method, url);
        if method == "POST" {
            wire.set_header("Content-Type", "application/json");
            wire.body = b"{\"from\": \"phpide\"}".to_vec();
        }
        let r = send(&wire, &options, None, &cancel).unwrap();
        eprintln!(
            "{method} {url} -> {} {}",
            r.status,
            String::from_utf8_lossy(&r.body)
        );
        assert_eq!(r.status, 200);
    }
    let wrong = Options {
        ntlm: Some(NtlmCredentials::new(user, "wrong", "")),
        ..Options::default()
    };
    let r = send(&WireRequest::new("GET", url), &wrong, None, &cancel).unwrap();
    assert_eq!(r.status, 401);
}

/// curl (another NTLM client) passes the test server and the test proxy:
/// they check what a real client sends, not only what the IDE does.
#[test]
fn curl_passes_the_ntlm_test_server_and_proxy() {
    let has_ntlm = std::process::Command::new("curl")
        .arg("-V")
        .output()
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains(" NTLM"));
    if !has_ntlm {
        eprintln!("SKIPPED: no curl with NTLM");
        return;
    }
    let server = NtlmServer::start(false);
    let user = format!("{NTLM_DOMAIN}\\{NTLM_USER}:{NTLM_PASSWORD}");
    let out = std::process::Command::new("curl")
        .args(["-s", "--ntlm", "-u", &user, &server.url("/curl")])
        .output()
        .unwrap();
    let body = json(&out.stdout);
    assert_eq!(
        body["user"],
        NTLM_USER,
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(server.connections(), 1);
    // Through the proxy, plain HTTP and CONNECT.
    let proxy = NtlmProxy::start();
    let api = TestServer::api();
    for tunnel in [false, true] {
        let mut args = vec![
            "-s".to_string(),
            "--proxy".into(),
            format!("http://{}", proxy.addr),
            "--proxy-ntlm".into(),
            "--proxy-user".into(),
            user.clone(),
        ];
        if tunnel {
            args.push("--proxytunnel".into());
        }
        args.push(api.url("/echo?via=curl"));
        let out = std::process::Command::new("curl")
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(
            json(&out.stdout)["query"]["via"],
            "curl",
            "{:?}",
            proxy.seen()
        );
    }
}

/// A proxy remembered as wanting NTLM that answers Basic now: Basic again,
/// on CONNECT and on plain HTTP.
#[test]
fn a_proxy_that_stops_asking_for_ntlm_gets_basic_again() {
    use crate::testing::net::{ProxyKind, TestProxy};
    let cancel = CancelToken::new();
    let secure = TestServer::tls(TlsSetup::default(), TestServer::api_reply);
    let plain = TestServer::api();
    for target in [secure.https_url("/echo"), plain.url("/echo")] {
        let proxy = TestProxy::start(ProxyKind::Http, Some(("me", "pw")));
        let address = proxy.url("http", Some(("me", "pw")));
        crate::ntlm::remember_ntlm_proxy(&url::Url::parse(&address).unwrap());
        let options = Options {
            proxy: Proxy::manual(&address, "", false),
            tls: ca(),
            ..Options::default()
        };
        let r = send(&WireRequest::new("GET", &target), &options, None, &cancel);
        assert_eq!(r.map(|r| r.status), Ok(200), "{target}");
        assert!(!crate::ntlm::proxy_wants_ntlm(
            &url::Url::parse(&address).unwrap()
        ));
    }
}
