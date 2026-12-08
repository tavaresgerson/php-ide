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
            iteration: None,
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
                    // Kept in both formats (unused by HMAC).
                    private_key_passphrase: if i == 0 { "pp".into() } else { String::new() },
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
        crate::ntlm::remember_ntlm_proxy(
            &url::Url::parse(&address).unwrap(),
            crate::ntlm::Scheme::Ntlm,
        );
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

/// Extended Protection: over TLS the server requires the channel bindings
/// of its certificate (and checks the MIC); the IDE sends them. curl does
/// not, and is refused — the server checks.
#[test]
fn ntlm_over_tls_with_channel_bindings_and_mic() {
    let server = NtlmServer::start_tls(NtlmSetup::default());
    let options = Options {
        tls: ca(),
        ..ntlm_options()
    };
    let r = send(
        &WireRequest::new("GET", &server.url("/epa")),
        &options,
        None,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = json(&r.body);
    assert_eq!(
        (&body["version"], &body["mic"], &body["channelBinding"]),
        (&Value::from(2), &Value::from(true), &Value::from(true))
    );
    assert_eq!(server.connections(), 1);
    let has_ntlm = std::process::Command::new("curl")
        .arg("-V")
        .output()
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains(" NTLM"));
    if has_ntlm {
        let user = format!("{NTLM_DOMAIN}\\{NTLM_USER}:{NTLM_PASSWORD}");
        let ca = tls_dir().join("ca.pem");
        let out = std::process::Command::new("curl")
            .args([
                "-s",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "--ntlm",
                "-u",
                &user,
            ])
            .arg("--cacert")
            .arg(&ca)
            .arg(server.url("/curl"))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "401");
    }
}

/// An HTTPS proxy that wants NTLM bound to its own certificate (EPA): the
/// handshake on the `CONNECT` and in the absolute form carries the channel
/// bindings of the TLS connection to the proxy (without them, as curl
/// sends it, the proxy refuses).
#[test]
fn ntlm_to_an_https_proxy_is_bound_to_its_certificate() {
    let proxy = NtlmProxy::start_tls(NtlmSetup::default());
    let secure = TestServer::tls(TlsSetup::default(), TestServer::api_reply);
    let plain = TestServer::api();
    let cancel = CancelToken::new();
    let options = Options {
        proxy: Proxy::manual(&proxy.url(), "", false),
        tls: ca(),
        ..Options::default()
    };
    let r = send(
        &WireRequest::new("GET", &secure.https_url("/echo")),
        &options,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let seen = proxy.seen();
    assert_eq!(seen[..3], ["407 Basic", "NTLM 1", "NTLM 3"], "{seen:?}");
    assert!(seen[3].starts_with("CONNECT localhost:"), "{seen:?}");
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

    // curl's NTLM to a proxy has no channel bindings: refused.
    if std::process::Command::new("curl")
        .arg("--version")
        .output()
        .is_ok()
    {
        let out = std::process::Command::new("curl")
            .args([
                "-s",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "--proxy-ntlm",
            ])
            .args(["--proxy", &proxy.url()])
            .args([
                "--proxy-cacert",
                &tls_dir().join("ca.pem").display().to_string(),
            ])
            .arg(plain.url("/echo"))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "407");
    }
}

#[test]
fn a_server_that_offers_only_negotiate_gets_ntlm_in_spnego() {
    let server = NtlmServer::start_with(NtlmSetup {
        negotiate_only: true,
        ..NtlmSetup::default()
    });
    let mut post = WireRequest::new("POST", &server.url("/spnego"));
    post.body = b"x=1".to_vec();
    let r = send(&post, &ntlm_options(), None, &CancelToken::new()).unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = json(&r.body);
    assert_eq!(
        (&body["spnego"], &body["mic"]),
        (&Value::from(true), &Value::from(true))
    );
    assert_eq!(server.connections(), 1);
    let authorization = crate::client::header(&r.sent_headers, "authorization").unwrap();
    assert!(authorization.starts_with("Negotiate oY"), "{authorization}");
    // A proxy that offers only Negotiate, on CONNECT and plain HTTP.
    let proxy = NtlmProxy::start_with(NtlmSetup {
        negotiate_only: true,
        ..NtlmSetup::default()
    });
    let secure = TestServer::tls(TlsSetup::default(), TestServer::api_reply);
    let plain = TestServer::api();
    let options = Options {
        proxy: Proxy::manual(&proxy.url(), "", false),
        tls: ca(),
        ..Options::default()
    };
    let cancel = CancelToken::new();
    for target in [secure.https_url("/echo"), plain.url("/echo")] {
        let r = send(&WireRequest::new("GET", &target), &options, None, &cancel).unwrap();
        assert_eq!(r.status, 200, "{target} {:?}", proxy.seen());
    }
    let seen = proxy.seen();
    assert!(seen.contains(&"Negotiate 3".to_string()), "{seen:?}");
}

#[test]
fn ntlmv1_only_when_allowed() {
    let server = NtlmServer::start_with(NtlmSetup {
        v1_only: true,
        ..NtlmSetup::default()
    });
    let cancel = CancelToken::new();
    let get = WireRequest::new("GET", &server.url("/old"));
    // Not allowed (the default): the server's 401.
    let r = send(&get, &ntlm_options(), None, &cancel).unwrap();
    assert_eq!(r.status, 401);
    // Allowed: NTLMv2 refused, then NTLMv1 on the same connection.
    let allowed = Options {
        allow_ntlm_v1: true,
        ..ntlm_options()
    };
    let before = server.seen().len();
    let r = send(&get, &allowed, None, &cancel).unwrap();
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(json(&r.body)["version"], 1);
    let seen = &server.seen()[before..];
    assert_eq!(
        seen.iter().map(|s| s.message).collect::<Vec<_>>(),
        vec![1, 3, 1, 3]
    );
    assert!(seen.iter().all(|s| s.connection == seen[0].connection));
    // A server that takes NTLMv2 never sees NTLMv1 even when allowed.
    let modern = NtlmServer::start(false);
    let r = send(
        &WireRequest::new("GET", &modern.url("/new")),
        &allowed,
        None,
        &cancel,
    )
    .unwrap();
    assert_eq!(json(&r.body)["version"], 2);
}

/// AWS profiles that get temporary keys: a role assumed with STS (from
/// another profile, chained, or from the environment's keys) and IAM
/// Identity Center (SSO), against fake STS and SSO servers that check the
/// signature and the token; the keys are kept until they expire.
#[test]
fn aws_profiles_with_roles_and_sso() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let calls = Arc::new(AtomicUsize::new(0));
    let sts_calls = calls.clone();
    let expires = crate::vars::iso_time(crate::sign::now().0 + 3600, 0);
    let sts = TestServer::start(move |req| {
        sts_calls.fetch_add(1, Ordering::SeqCst);
        let host = req.header("host").unwrap_or_default().to_string();
        let checked =
            crate::testing::auth::aws_verify(req, &format!("http://{host}{}", req.target), |id| {
                match id {
                    "AKIDSOURCE" => Some("source-secret".into()),
                    "ASIAADMIN" => Some("admin-secret".into()),
                    "AKIDENV" => Some("env-secret".into()),
                    _ => None,
                }
            });
        let form = req.form();
        let f = |k: &str| {
            form.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        match checked {
            Ok((service, region, key)) if service == "sts" && f("Action") == "AssumeRole" => {
                let id = if f("RoleArn").ends_with("/Admin") {
                    "ASIAADMIN"
                } else {
                    "ASIACHAINED"
                };
                let secret = if id == "ASIAADMIN" {
                    "admin-secret"
                } else {
                    "chained-secret"
                };
                crate::testing::Reply::text(
                    200,
                    &format!(
                        "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>{id}</AccessKeyId><SecretAccessKey>{secret}</SecretAccessKey><SessionToken>tok-{key}-{region}-{}-{}-{}</SessionToken><Expiration>{}</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>",
                        f("RoleSessionName"),
                        f("ExternalId"),
                        f("DurationSeconds"),
                        crate::vars::iso_time(crate::sign::now().0 + 3600, 0)
                    ),
                )
            }
            Ok(_) => {
                crate::testing::Reply::text(400, "<Error><Message>bad action</Message></Error>")
            }
            Err(e) => crate::testing::Reply::text(
                403,
                &format!("<ErrorResponse><Error><Message>{e}</Message></Error></ErrorResponse>"),
            ),
        }
    });
    let sso = TestServer::start(|req| {
        let q = req.query();
        let get = |k: &str| {
            q.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        if req.path() != "/federation/credentials"
            || req.header("x-amz-sso_bearer_token") != Some("sso-access-token")
        {
            return crate::testing::Reply::json(
                401,
                &serde_json::json!({"message": "Session token not found or invalid"}),
            );
        }
        crate::testing::Reply::json(
            200,
            &serde_json::json!({"roleCredentials": {
                "accessKeyId": format!("ASIASSO{}", get("account_id")),
                "secretAccessKey": "sso-secret",
                "sessionToken": format!("sso-{}", get("role_name")),
                "expiration": (crate::sign::now().0 + 3600) * 1000,
            }}),
        )
    });
    let dir = temp("aws-profiles");
    let config = format!(
        "[profile base]\naws_access_key_id = AKIDSOURCE\naws_secret_access_key = source-secret\nregion = eu-west-1\n\n\
         [profile admin]\nrole_arn = arn:aws:iam::123456789012:role/Admin\nsource_profile = base\nexternal_id = ext-1\nduration_seconds = 900\nrole_session_name = ide-test\nendpoint_url = {sts}\n\n\
         [profile chained]\nrole_arn = arn:aws:iam::123456789012:role/Chained\nsource_profile = admin\nrole_session_name = chain\nendpoint_url = {sts}\n\n\
         [profile env]\nrole_arn = arn:aws:iam::123456789012:role/Admin\ncredential_source = Environment\nrole_session_name = from-env\nendpoint_url = {sts}\n\n\
         [profile ec2]\nrole_arn = arn:aws:iam::1:role/x\ncredential_source = Ec2InstanceMetadata\n\n\
         [profile loop]\nrole_arn = arn:aws:iam::1:role/x\nsource_profile = loop2\n[profile loop2]\nrole_arn = arn:aws:iam::1:role/y\nsource_profile = loop\n\n\
         [sso-session corp]\nsso_start_url = https://corp.awsapps.com/start\nsso_region = us-east-1\n\n\
         [profile dev]\nsso_session = corp\nsso_account_id = 123456789012\nsso_role_name = Dev\nregion = sa-east-1\nendpoint_url = {sso}\n\n\
         [profile old]\nsso_start_url = https://old.awsapps.com/start\nsso_region = us-east-1\nsso_account_id = 1\nsso_role_name = Old\nendpoint_url = {sso}\n",
        sts = sts.url(""),
        sso = sso.url(""),
    );
    std::fs::write(dir.join("config"), config).unwrap();
    let cache_dir = dir.join("sso-cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let token_file = |name: &str| {
        cache_dir.join(format!(
            "{}.json",
            crate::sign::hex(&crate::sign::sha1(name.as_bytes()))
        ))
    };
    std::fs::write(
        token_file("corp"),
        format!("{{\"startUrl\": \"https://corp.awsapps.com/start\", \"region\": \"us-east-1\", \"accessToken\": \"sso-access-token\", \"expiresAt\": \"{expires}\"}}"),
    )
    .unwrap();
    std::fs::write(
        token_file("https://old.awsapps.com/start"),
        "{\"accessToken\": \"old\", \"expiresAt\": \"2020-01-01T00:00:00UTC\"}",
    )
    .unwrap();
    let profiles = crate::aws::Profiles {
        credentials: None,
        config: Some(dir.join("config")),
        sso_cache: Some(cache_dir.clone()),
        sts_endpoint: None,
        sso_endpoint: None,
        oidc_endpoint: None,
        environment: Some(
            [
                ("AWS_ACCESS_KEY_ID", "AKIDENV"),
                ("AWS_SECRET_ACCESS_KEY", "env-secret"),
                ("AWS_EC2_METADATA_DISABLED", "true"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ),
    };
    // The role, assumed with the base profile's keys (signed, in its
    // region), with the external id, duration and session name.
    let admin = profiles.resolve("admin").unwrap();
    assert_eq!(admin.access_key_id, "ASIAADMIN");
    assert_eq!(
        admin.session_token,
        "tok-AKIDSOURCE-eu-west-1-ide-test-ext-1-900"
    );
    assert_eq!(admin.region, "eu-west-1");
    assert!(admin.expiration.unwrap() > crate::sign::now().0 + 3000);
    // Kept until it expires: no second call.
    let before = calls.load(Ordering::SeqCst);
    assert_eq!(profiles.resolve("admin").unwrap(), admin);
    assert_eq!(calls.load(Ordering::SeqCst), before);
    // A role from a role; a role from the environment's keys.
    let chained = profiles.resolve("chained").unwrap();
    assert_eq!(chained.access_key_id, "ASIACHAINED");
    assert!(
        chained
            .session_token
            .starts_with("tok-ASIAADMIN-eu-west-1-chain"),
        "{chained:?} {}",
        chained.session_token
    );
    let env = profiles.resolve("env").unwrap();
    assert!(
        env.session_token.starts_with("tok-AKIDENV-"),
        "{}",
        env.session_token
    );
    // What cannot be done is said.
    assert!(profiles
        .resolve("ec2")
        .unwrap_err()
        .contains("AWS_EC2_METADATA_DISABLED"));
    assert!(profiles.resolve("loop").unwrap_err().contains("loop"));
    // SSO: the cached token, GetRoleCredentials.
    let dev = profiles.resolve("dev").unwrap();
    assert_eq!(
        (
            dev.access_key_id.as_str(),
            dev.session_token.as_str(),
            dev.region.as_str()
        ),
        ("ASIASSO123456789012", "sso-Dev", "sa-east-1")
    );
    // An expired token: aws sso login.
    let e = profiles.resolve("old").unwrap_err();
    assert!(
        e.contains("expired") && e.contains("aws sso login --profile old"),
        "{e}"
    );
    std::fs::remove_file(token_file("corp")).unwrap();
    let e = crate::aws::Profiles {
        sso_cache: Some(dir.join("elsewhere")),
        ..profiles.clone()
    }
    .resolve("dev")
    .unwrap_err();
    assert!(e.contains("aws sso login --profile dev"), "{e}");
    // A refused source key: STS's message.
    std::fs::write(
        dir.join("bad"),
        format!("[profile base]\naws_access_key_id = AKIDSOURCE\naws_secret_access_key = wrong\n[profile x]\nrole_arn = arn:aws:iam::1:role/Admin\nsource_profile = base\nrole_session_name = s2\nendpoint_url = {}\n", sts.url("")),
    )
    .unwrap();
    let e = crate::aws::Profiles {
        config: Some(dir.join("bad")),
        ..profiles.clone()
    }
    .resolve("x")
    .unwrap_err();
    assert!(
        e.contains("answered 403") && e.contains("bad signature"),
        "{e}"
    );
    assert_eq!(
        crate::aws::parse_time("2026-12-08T16:00:00Z"),
        Some(1_796_745_600)
    );
    assert_eq!(
        crate::aws::parse_time("2026-12-08T18:00:00.123+02:00"),
        Some(1_796_745_600)
    );
    assert_eq!(
        crate::aws::parse_time("2026-12-08T16:00:00UTC"),
        Some(1_796_745_600)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A role with MFA (the code asked for and sent to STS), an expired SSO
/// token renewed with the cached refresh token, the container's and the
/// instance's credentials (IMDSv2) and the default chain, against fake
/// servers.
#[test]
fn aws_mfa_sso_refresh_container_and_instance() {
    use std::sync::Arc;
    let expires = crate::vars::iso_time(crate::sign::now().0 + 3600, 0);
    let codes = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen = codes.clone();
    let sts = TestServer::start(move |req| {
        let host = req.header("host").unwrap_or_default().to_string();
        let checked =
            crate::testing::auth::aws_verify(req, &format!("http://{host}{}", req.target), |id| {
                match id {
                    "AKIDSOURCE" => Some("source-secret".into()),
                    "ASIACONTAINER" => Some("container-secret".into()),
                    "ASIAINSTANCE" => Some("instance-secret".into()),
                    _ => None,
                }
            });
        let form = req.form();
        let f = |k: &str| {
            form.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let Ok((_, _, key)) = checked else {
            return crate::testing::Reply::text(
                403,
                "<Error><Message>bad signature</Message></Error>",
            );
        };
        let serial = f("SerialNumber");
        if !serial.is_empty() {
            seen.lock().unwrap().push((serial, f("TokenCode")));
            if f("TokenCode") != "123456" {
                return crate::testing::Reply::text(
                    403,
                    "<ErrorResponse><Error><Code>AccessDenied</Code><Message>MultiFactorAuthentication failed with invalid MFA one time pass code.</Message></Error></ErrorResponse>",
                );
            }
        }
        crate::testing::Reply::text(
            200,
            &format!(
                "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAROLE</AccessKeyId><SecretAccessKey>role-secret</SecretAccessKey><SessionToken>role-{key}-{}</SessionToken><Expiration>{}</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>",
                f("RoleSessionName"),
                crate::vars::iso_time(crate::sign::now().0 + 3600, 0)
            ),
        )
    });
    let oidc = TestServer::start(|req| {
        let json: Value = serde_json::from_slice(&req.body).unwrap_or_default();
        if req.method == "POST"
            && req.path() == "/token"
            && json["grantType"] == "refresh_token"
            && json["clientId"] == "client-1"
            && json["clientSecret"] == "client-secret-1"
            && json["refreshToken"] == "refresh-1"
        {
            crate::testing::Reply::json(
                200,
                &serde_json::json!({"accessToken": "renewed-token", "expiresIn": 28800,
                    "refreshToken": "refresh-2", "tokenType": "Bearer"}),
            )
        } else {
            crate::testing::Reply::json(
                400,
                &serde_json::json!({"error": "invalid_grant",
                    "error_description": "Invalid refresh token provided"}),
            )
        }
    });
    let sso = TestServer::start(|req| {
        if req.header("x-amz-sso_bearer_token") != Some("renewed-token") {
            return crate::testing::Reply::json(
                401,
                &serde_json::json!({"message": "Session token not found or invalid"}),
            );
        }
        crate::testing::Reply::json(
            200,
            &serde_json::json!({"roleCredentials": {
                "accessKeyId": "ASIARENEWED",
                "secretAccessKey": "sso-secret",
                "sessionToken": "sso-session",
                "expiration": (crate::sign::now().0 + 3600) * 1000,
            }}),
        )
    });
    let metadata = |id: &str, secret: &str| {
        serde_json::json!({"Code": "Success", "Type": "AWS-HMAC", "AccessKeyId": id,
            "SecretAccessKey": secret, "Token": format!("{id}-token"),
            "Expiration": crate::vars::iso_time(crate::sign::now().0 + 3600, 0)})
    };
    let container_json = metadata("ASIACONTAINER", "container-secret");
    let container = TestServer::start(move |req| {
        if req.path() == "/v2/credentials/abc"
            && req.header("authorization") == Some("container-token")
        {
            crate::testing::Reply::json(200, &container_json)
        } else {
            crate::testing::Reply::json(403, &serde_json::json!({"message": "no"}))
        }
    });
    let instance_json = metadata("ASIAINSTANCE", "instance-secret");
    let imds_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls = imds_calls.clone();
    let imds = TestServer::start(move |req| {
        calls
            .lock()
            .unwrap()
            .push(format!("{} {}", req.method, req.path()));
        let token = req.header("x-aws-ec2-metadata-token");
        match (req.method.as_str(), req.path()) {
            ("PUT", "/latest/api/token")
                if req.header("x-aws-ec2-metadata-token-ttl-seconds") == Some("21600") =>
            {
                crate::testing::Reply::text(200, "imds-token")
            }
            ("GET", _) if token != Some("imds-token") => crate::testing::Reply::text(401, ""),
            ("GET", "/latest/meta-data/iam/security-credentials/") => {
                crate::testing::Reply::text(200, "ide-role")
            }
            ("GET", "/latest/meta-data/iam/security-credentials/ide-role") => {
                crate::testing::Reply::json(200, &instance_json)
            }
            _ => crate::testing::Reply::text(404, ""),
        }
    });

    let dir = temp("aws-mfa");
    std::fs::write(
        dir.join("config"),
        format!(
            "[profile base]\naws_access_key_id = AKIDSOURCE\naws_secret_access_key = source-secret\nregion = eu-west-1\n\n\
             [profile mfa]\nrole_arn = arn:aws:iam::1:role/Admin\nsource_profile = base\nmfa_serial = arn:aws:iam::1:mfa/ana\nrole_session_name = with-mfa\nendpoint_url = {sts}\n\n\
             [profile ecs]\nrole_arn = arn:aws:iam::1:role/Task\ncredential_source = EcsContainer\nrole_session_name = ecs\nendpoint_url = {sts}\n\n\
             [profile ec2]\nrole_arn = arn:aws:iam::1:role/Box\ncredential_source = Ec2InstanceMetadata\nrole_session_name = ec2\nendpoint_url = {sts}\n\n\
             [sso-session corp]\nsso_start_url = https://corp.awsapps.com/start\nsso_region = us-east-1\n\n\
             [profile dev]\nsso_session = corp\nsso_account_id = 1\nsso_role_name = Dev\nendpoint_url = {sso}\n",
            sts = sts.url(""),
            sso = sso.url(""),
        ),
    )
    .unwrap();
    let cache = dir.join("sso-cache");
    std::fs::create_dir_all(&cache).unwrap();
    let token_file = cache.join(format!(
        "{}.json",
        crate::sign::hex(&crate::sign::sha1(b"corp"))
    ));
    let expired = |refresh: &str| {
        format!(
            "{{\"startUrl\": \"https://corp.awsapps.com/start\", \"region\": \"us-east-1\", \"accessToken\": \"old-token\", \"expiresAt\": \"2020-01-01T00:00:00Z\", \"clientId\": \"client-1\", \"clientSecret\": \"client-secret-1\", \"registrationExpiresAt\": \"{expires}\", \"refreshToken\": \"{refresh}\"}}"
        )
    };
    std::fs::write(&token_file, expired("refresh-1")).unwrap();
    std::fs::write(dir.join("container-token"), "container-token\n").unwrap();
    let env = |pairs: &[(&str, String)]| -> Option<std::collections::HashMap<String, String>> {
        Some(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    };
    let profiles = crate::aws::Profiles {
        credentials: None,
        config: Some(dir.join("config")),
        sso_cache: Some(cache.clone()),
        sts_endpoint: None,
        sso_endpoint: None,
        oidc_endpoint: Some(oidc.url("")),
        environment: env(&[
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                container.url("/v2/credentials/abc"),
            ),
            (
                "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
                dir.join("container-token").display().to_string(),
            ),
            ("AWS_EC2_METADATA_SERVICE_ENDPOINT", imds.url("")),
        ]),
    };

    // MFA: nothing to ask with, a refused code, a cancelled dialog, then
    // the code (sent with the serial, cached: not asked again).
    let e = profiles.resolve("mfa").unwrap_err();
    assert!(e.contains("MFA") && e.contains("nothing"), "{e}");
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let answer = Arc::new(Mutex::new(Some("000000".to_string())));
    let prompt: Arc<crate::aws::MfaPrompt> = {
        let (asked, answer) = (asked.clone(), answer.clone());
        Arc::new(move |text: &str| {
            asked.lock().unwrap().push(text.to_string());
            answer.lock().unwrap().clone()
        })
    };
    let e = crate::aws::with_mfa_prompt(prompt.clone(), || profiles.resolve("mfa")).unwrap_err();
    assert!(e.contains("MultiFactorAuthentication failed"), "{e}");
    *answer.lock().unwrap() = None;
    let e = crate::aws::with_mfa_prompt(prompt.clone(), || profiles.resolve("mfa")).unwrap_err();
    assert!(e.contains("no MFA code"), "{e}");
    *answer.lock().unwrap() = Some(" 123456 ".to_string());
    let keys = crate::aws::with_mfa_prompt(prompt.clone(), || profiles.resolve("mfa")).unwrap();
    assert_eq!(keys.session_token, "role-AKIDSOURCE-with-mfa");
    assert_eq!(
        codes.lock().unwrap().clone(),
        vec![
            ("arn:aws:iam::1:mfa/ana".to_string(), "000000".to_string()),
            ("arn:aws:iam::1:mfa/ana".to_string(), "123456".to_string()),
        ]
    );
    assert_eq!(asked.lock().unwrap().len(), 3);
    assert!(asked.lock().unwrap()[0].contains("arn:aws:iam::1:mfa/ana"));
    let again = crate::aws::with_mfa_prompt(prompt.clone(), || profiles.resolve("mfa")).unwrap();
    assert_eq!(again, keys);
    assert_eq!(
        asked.lock().unwrap().len(),
        3,
        "the cached role asks for nothing"
    );

    // SSO: the expired token renewed with the refresh token, the cache
    // rewritten as the AWS CLI writes it.
    let dev = profiles.resolve("dev").unwrap();
    assert_eq!(dev.access_key_id, "ASIARENEWED");
    let written = std::fs::read_to_string(&token_file).unwrap();
    assert!(
        written.starts_with("{\"startUrl\": \"https://corp.awsapps.com/start\", ")
            && written.contains("\"accessToken\": \"renewed-token\"")
            && written.contains("\"refreshToken\": \"refresh-2\"")
            && written.contains("\"clientSecret\": \"client-secret-1\""),
        "{written}"
    );
    let cached: Value = serde_json::from_str(&written).unwrap();
    let at = cached["expiresAt"].as_str().unwrap();
    assert!(at.ends_with('Z') && at.len() == 20, "{at}");
    assert!(crate::aws::parse_time(at).unwrap() > crate::sign::now().0 + 28000);
    // A refused refresh token: aws sso login.
    std::fs::write(&token_file, expired("revoked")).unwrap();
    let e = profiles.resolve("dev").unwrap_err();
    assert!(
        e.contains("Invalid refresh token") && e.contains("aws sso login --profile dev"),
        "{e}"
    );

    // The container's credentials (the token from its file), then a role
    // from them; the instance's (IMDSv2), then a role from them.
    let ecs = profiles.container_keys().unwrap();
    assert_eq!(
        (ecs.access_key_id.as_str(), ecs.session_token.as_str()),
        ("ASIACONTAINER", "ASIACONTAINER-token")
    );
    assert!(ecs.expiration.is_some());
    assert_eq!(
        profiles.resolve("ecs").unwrap().session_token,
        "role-ASIACONTAINER-ecs"
    );
    let instance = profiles.imds_keys().unwrap();
    assert_eq!(instance.access_key_id, "ASIAINSTANCE");
    assert_eq!(
        imds_calls.lock().unwrap().clone(),
        [
            "PUT /latest/api/token",
            "GET /latest/meta-data/iam/security-credentials/",
            "GET /latest/meta-data/iam/security-credentials/ide-role",
        ]
    );
    assert_eq!(
        profiles.resolve("ec2").unwrap().session_token,
        "role-ASIAINSTANCE-ec2"
    );
    // A token from the variable, a refused one.
    let with_token = |token: &str| crate::aws::Profiles {
        environment: env(&[
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                container.url("/v2/credentials/abc"),
            ),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN", token.to_string()),
        ]),
        ..profiles.clone()
    };
    assert!(with_token("container-token").container_keys().is_ok());
    let e = with_token("wrong").container_keys().unwrap_err();
    assert!(e.contains("answered 403"), "{e}");

    // The default chain: the environment's keys; else AWS_PROFILE (or
    // default); else the container; else the instance; else nothing.
    let chain = |pairs: &[(&str, String)], config: Option<PathBuf>| {
        crate::aws::Profiles {
            config,
            environment: env(pairs),
            ..profiles.clone()
        }
        .default_chain()
    };
    let keys = chain(
        &[
            ("AWS_ACCESS_KEY_ID", "AKIDENV".into()),
            ("AWS_SECRET_ACCESS_KEY", "s".into()),
        ],
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(keys.access_key_id, "AKIDENV");
    let keys = chain(&[("AWS_PROFILE", "base".into())], Some(dir.join("config")))
        .unwrap()
        .unwrap();
    assert_eq!(keys.access_key_id, "AKIDSOURCE");
    assert!(
        chain(&[("AWS_PROFILE", "nope".into())], Some(dir.join("config")))
            .unwrap_err()
            .contains("nope")
    );
    let keys = chain(
        &[
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                container.url("/v2/credentials/abc"),
            ),
            (
                "AWS_CONTAINER_AUTHORIZATION_TOKEN",
                "container-token".into(),
            ),
        ],
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(keys.access_key_id, "ASIACONTAINER");
    let keys = chain(&[("AWS_EC2_METADATA_SERVICE_ENDPOINT", imds.url(""))], None)
        .unwrap()
        .unwrap();
    assert_eq!(keys.access_key_id, "ASIAINSTANCE");
    assert_eq!(
        chain(&[("AWS_EC2_METADATA_DISABLED", "true".into())], None).unwrap(),
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Copy as cURL with curl's own flags — `--digest`, `--ntlm`,
/// `--aws-sigv4` with `--user`, `--proxy-ntlm` — instead of headers that
/// only fit one challenge or one second; each command runs against the
/// servers that check them (when there is a curl).
#[test]
fn copy_as_curl_uses_curls_own_auth_flags() {
    use crate::convert::{to_curl_with, CurlAuth};
    let curl = std::process::Command::new("curl")
        .arg("-V")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string());
    // The status and the body curl gets with `command`.
    let run = |command: &str| -> Option<(String, Value)> {
        curl.as_ref()?;
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "{command} --silent --write-out '\\n%{{http_code}}'"
            ))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let (body, status) = text.rsplit_once('\n').unwrap_or(("", &text));
        Some((status.to_string(), json(body.as_bytes())))
    };
    let api = TestServer::api();

    // Digest.
    let wire = WireRequest::new("GET", &api.url("/digest"));
    let auth = CurlAuth {
        digest: Some(("ana".into(), "pw".into())),
        ..CurlAuth::default()
    };
    let command = to_curl_with(&wire, None, &auth);
    assert!(
        command.contains("--digest \\\n  --user ana:pw"),
        "{command}"
    );
    if let Some((status, _)) = run(&command) {
        assert_eq!(status, "200", "{command}");
    }

    // NTLM (DOMAIN\user).
    let server = NtlmServer::start(false);
    let wire = WireRequest::new("GET", &server.url("/copied"));
    let auth = CurlAuth {
        ntlm: Some(NtlmCredentials::new(
            &format!("{NTLM_DOMAIN}\\{NTLM_USER}"),
            NTLM_PASSWORD,
            "",
        )),
        ..CurlAuth::default()
    };
    let command = to_curl_with(&wire, None, &auth);
    assert!(
        command.contains(&format!(
            "--ntlm \\\n  --user '{NTLM_DOMAIN}\\{NTLM_USER}:{NTLM_PASSWORD}'"
        )),
        "{command}"
    );
    if curl.as_ref().is_some_and(|v| v.contains(" NTLM")) {
        let (status, body) = run(&command).unwrap();
        assert_eq!(
            (status.as_str(), body["user"].as_str()),
            ("200", Some(NTLM_USER))
        );
    }

    // AWS v4: S3 and another service, with a session token; curl signs.
    for (service, method, body) in [("s3", "PUT", "data"), ("execute-api", "POST", "{}")] {
        let mut wire = WireRequest::new(method, &api.url(&format!("/auth/aws/{service}?a=1")));
        wire.body = body.as_bytes().to_vec();
        let auth = Auth {
            mode: AuthMode::AwsV4,
            awsv4: Some(AwsV4 {
                access_key_id: AWS_ACCESS_KEY.into(),
                secret_access_key: AWS_SECRET_KEY.into(),
                session_token: "session-token".into(),
                service: service.into(),
                region: "eu-west-1".into(),
                ..AwsV4::default()
            }),
            ..Auth::default()
        };
        let vars = crate::vars::Vars::new();
        let signing = crate::sign::Signing {
            vars: &vars,
            root: Path::new("."),
        };
        let mut warnings = Vec::new();
        let signed = crate::sign::apply(&auth, &signing, &mut wire, &mut warnings).unwrap();
        let config = signed.aws.expect("the keys it was signed with");
        assert_eq!(config.access_key_id, AWS_ACCESS_KEY);
        let command = to_curl_with(
            &wire,
            None,
            &CurlAuth {
                aws: Some(config),
                ..CurlAuth::default()
            },
        );
        assert!(
            command.contains(&format!(
                "--aws-sigv4 aws:amz:eu-west-1:{service} \\\n  --user {AWS_ACCESS_KEY}:"
            )),
            "{command}"
        );
        assert!(!command.contains("Authorization:"), "{command}");
        assert!(!command.contains("X-Amz-Date:"), "{command}");
        assert!(
            command.contains("X-Amz-Security-Token: session-token"),
            "{command}"
        );
        if curl.as_ref().is_some_and(|v| v.contains("libcurl/8")) {
            let (status, body) = run(&command).unwrap();
            assert_eq!(status, "200", "{command}\n{body}");
            assert_eq!(body["service"], service);
        }
    }

    // A proxy that asked for NTLM: --proxy-ntlm (its credentials in the URL).
    let proxy = NtlmProxy::start();
    let proxy_url = url::Url::parse(&proxy.url()).unwrap();
    let wire = WireRequest::new("GET", &api.url("/echo?via=copy"));
    let auth = CurlAuth {
        proxy: Some(proxy_url.clone()),
        ..CurlAuth::default()
    };
    let command = to_curl_with(&wire, None, &auth);
    assert!(command.contains("--proxy http://"), "{command}");
    assert!(
        !command.contains("--proxy-ntlm"),
        "not known yet: {command}"
    );
    crate::ntlm::remember_ntlm_proxy(&proxy_url, crate::ntlm::Scheme::Ntlm);
    let command = to_curl_with(&wire, None, &auth);
    assert!(command.contains("--proxy-ntlm"), "{command}");
    if curl.as_ref().is_some_and(|v| v.contains(" NTLM")) {
        let (status, body) = run(&command).unwrap();
        assert_eq!(status, "200", "{command} {:?}", proxy.seen());
        assert_eq!(body["query"]["via"], "copy");
        assert!(
            proxy.seen().iter().any(|s| s == "NTLM 3"),
            "{:?}",
            proxy.seen()
        );
    }
    crate::ntlm::forget_ntlm_proxy(&proxy_url);
}
