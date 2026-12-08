//! Gate of L-25 — the auth modes that sign — in the request tab, the
//! Collection Settings and the HTTP Client Preferences (Allow NTLMv1):
//! WSSE, OAuth 1.0 (HMAC, the RSA key's fields and passphrase),
//! AWS Signature v4, Akamai EdgeGrid, Digest with `qop=auth-int`, and
//! NTLM (in a request and inherited from the collection), each one set in
//! its form, sent to a server that verifies what it receives
//! (`phpide_http::testing::auth`), and saved with Bruno's fields.

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{File, Format};
use phpide_http::model::{AuthMode, Request};
use phpide_http::testing::auth::*;
use phpide_http::testing::TestServer;

use crate::http_client::tabs::Outcome;
use crate::toolwindows::ToolWindow;
use crate::ui_tests::step_until;
use crate::PhpIdeApp;

type H = Harness<'static, PhpIdeApp>;

fn type_text(h: &mut H, text: &str) {
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(2);
}

/// Replaces the text of the field named `label` drawn last.
fn fill(h: &mut H, label: &str, text: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no field {label}"))
        .click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    type_text(h, text);
}

fn button(h: &mut H, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

fn click(h: &mut H, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .click();
    h.run_steps(3);
}

fn choose(h: &mut H, current: &str, choice: &str) {
    click(h, current);
    click(h, choice);
}

fn new_item(h: &mut H, item: &str) {
    button(h, "New…");
    h.get_by_label(item).click();
    h.run_steps(5);
}

/// A new request (`method`, `url`) with its Auth section open.
fn new_request(h: &mut H, name: &str, method: &str, url: &str) {
    new_item(h, "Request…");
    fill(h, "Name", name);
    if method != "GET" {
        choose(h, "GET", method);
    }
    fill(h, "URL", url);
    button(h, "Create");
    click(h, "Auth");
}

/// Sends the request in front: its status and body.
fn send(h: &mut H) -> (u16, serde_json::Value) {
    button(h, "Send");
    step_until(h, "the response", |h| {
        h.state()
            .http
            .tabs
            .active_tab()
            .is_some_and(|t| t.running.is_none() && t.outcome.is_some())
    });
    h.run_steps(3);
    let tab = h.state().http.tabs.active_tab().expect("a request tab");
    match &tab.outcome {
        Some(Outcome::Done(exchange)) => (
            exchange.response.status,
            serde_json::from_slice(&exchange.response.body).unwrap_or(serde_json::Value::Null),
        ),
        Some(Outcome::Failed(e)) => panic!("the request failed: {e}"),
        None => panic!("no response"),
    }
}

/// Ctrl+S, then the request as written.
fn save(h: &mut H, path: &std::path::Path) -> Request {
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::S);
    h.run_steps(3);
    File::<Request>::open(Format::Yaml, path).unwrap().value
}

/// The tests' harness, taller: the OAuth 1.0 form is long.
fn harness(root: &std::path::Path) -> H {
    let root = root.to_path_buf();
    Harness::builder()
        .with_size(egui::vec2(1280.0, 1400.0))
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |cc| {
            crate::design::install(&cc.egui_ctx, crate::design::Theme::default());
            let mut app = PhpIdeApp::new(root, false, Vec::new());
            if let Some(lsp) = app.lsp.take() {
                lsp.stop();
            }
            app.lsp_init = None;
            app
        })
}

fn no_unnamed_controls(h: &H, place: &str) {
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in {place}: {unnamed:#?}"
    );
}

#[test]
fn gate_http_auth_modes_that_sign() {
    let server = TestServer::api();
    let ntlm = NtlmServer::start(false);
    let base = server.url("");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root);
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| h.state().http.scanned);
    h.run_steps(3);
    new_item(&mut h, "Collection…");
    fill(&mut h, "Name", "Signed API");
    button(&mut h, "Create");
    let api = root.join("http/Signed API");
    assert!(api.join("opencollection.yml").is_file());

    // WSSE.
    new_request(&mut h, "WSSE", "POST", &format!("{base}/auth/wsse"));
    choose(&mut h, "No Auth", "WSSE Auth");
    fill(&mut h, "Username", WSSE_USER);
    fill(&mut h, "Password", WSSE_PASSWORD);
    let (status, body) = send(&mut h);
    assert_eq!((status, body["user"].as_str()), (200, Some(WSSE_USER)));
    no_unnamed_controls(&h, "the WSSE form");
    let saved = save(&mut h, &api.join("WSSE.yml"));
    assert_eq!(saved.auth.mode, AuthMode::Wsse);
    assert_eq!(saved.auth.wsse.unwrap().username, WSSE_USER);

    // OAuth 1.0: HMAC-SHA256 in the query; the RSA method shows the key.
    new_request(
        &mut h,
        "OAuth1",
        "POST",
        &format!("{base}/auth/oauth1?page=2"),
    );
    choose(&mut h, "No Auth", "OAuth 1.0");
    fill(&mut h, "Consumer Key", "ck");
    choose(&mut h, "HMAC-SHA1", "RSA-SHA256");
    assert!(h.query_by_label("Private key (PEM)").is_some());
    assert!(h.query_by_label("Consumer Secret").is_none());
    no_unnamed_controls(&h, "the OAuth 1.0 form with an RSA key");
    fill(&mut h, "Key Passphrase", "secret");
    choose(&mut h, "Text", "File");
    assert!(h.query_by_label("Key File").is_some());
    choose(&mut h, "RSA-SHA256", "HMAC-SHA256");
    fill(&mut h, "Consumer Secret", OAUTH1_CONSUMER_SECRET);
    fill(&mut h, "Access Token", "tok");
    fill(&mut h, "Token Secret", OAUTH1_TOKEN_SECRET);
    fill(&mut h, "Realm", "Photos");
    choose(&mut h, "Header", "Query Params");
    let (status, body) = send(&mut h);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["method"], "HMAC-SHA256");
    assert_eq!(body["token"], "tok");
    let sent = h
        .state()
        .http
        .tabs
        .active_tab()
        .and_then(|t| match &t.outcome {
            Some(Outcome::Done(e)) => Some(e.response.url.clone()),
            _ => None,
        })
        .unwrap();
    assert!(sent.contains("oauth_signature="), "{sent}");
    no_unnamed_controls(&h, "the OAuth 1.0 form");
    let saved = save(&mut h, &api.join("OAuth1.yml"));
    let o = saved.auth.oauth1.unwrap();
    assert_eq!(o.private_key_passphrase, "secret");
    assert_eq!(
        (
            o.signature_method.as_str(),
            o.placement.as_str(),
            o.version.as_str()
        ),
        ("HMAC-SHA256", "query", "1.0")
    );
    let text = std::fs::read_to_string(api.join("OAuth1.yml")).unwrap();
    assert!(text.contains("type: oauth1"), "{text}");
    assert!(text.contains("accessTokenSecret: token-secret"), "{text}");

    // AWS Signature v4 (S3).
    new_request(&mut h, "AWS", "PUT", &format!("{base}/auth/aws/key?x=1"));
    choose(&mut h, "No Auth", "AWS Sig v4");
    fill(&mut h, "Access Key ID", AWS_ACCESS_KEY);
    fill(&mut h, "Secret Access Key", AWS_SECRET_KEY);
    fill(&mut h, "Service", "s3");
    fill(&mut h, "Region", "eu-west-1");
    let (status, body) = send(&mut h);
    assert_eq!(
        (status, body["service"].as_str()),
        (200, Some("s3")),
        "{body}"
    );
    no_unnamed_controls(&h, "the AWS form");
    let saved = save(&mut h, &api.join("AWS.yml"));
    assert_eq!(saved.auth.awsv4.unwrap().region, "eu-west-1");

    // Akamai EdgeGrid.
    new_request(&mut h, "EdgeGrid", "POST", &format!("{base}/auth/edgegrid"));
    choose(&mut h, "No Auth", "Akamai EdgeGrid");
    fill(&mut h, "Access Token", "akab-access");
    fill(&mut h, "Client Token", "akab-client");
    fill(&mut h, "Client Secret", EDGEGRID_CLIENT_SECRET);
    let (status, body) = send(&mut h);
    assert_eq!(status, 200, "{body}");
    no_unnamed_controls(&h, "the EdgeGrid form");
    let saved = save(&mut h, &api.join("EdgeGrid.yml"));
    assert_eq!(saved.auth.mode, AuthMode::EdgeGrid);

    // Digest, the server offering only auth-int (and userhash).
    new_request(&mut h, "Digest", "POST", &format!("{base}/auth/digest-int"));
    choose(&mut h, "No Auth", "Digest Auth");
    fill(&mut h, "Username", DIGEST_USER);
    fill(&mut h, "Password", DIGEST_PASSWORD);
    let (status, body) = send(&mut h);
    assert_eq!((status, body["user"].as_str()), (200, Some(DIGEST_USER)));

    // NTLM in the request: HTTP/1.1, one connection.
    new_request(&mut h, "NTLM", "GET", &ntlm.url("/ntlm"));
    choose(&mut h, "No Auth", "NTLM Auth");
    fill(&mut h, "Username", &format!("{NTLM_DOMAIN}\\{NTLM_USER}"));
    fill(&mut h, "Password", NTLM_PASSWORD);
    assert!(h
        .query_all_by_label_contains("the request goes with HTTP/1.1")
        .next()
        .is_some());
    let (status, body) = send(&mut h);
    assert_eq!((status, body["user"].as_str()), (200, Some(NTLM_USER)));
    no_unnamed_controls(&h, "the NTLM form");
    let saved = save(&mut h, &api.join("NTLM.yml"));
    assert_eq!(saved.auth.ntlm.unwrap().username, "CORP\\ana");

    // NTLM for the whole collection; a request inherits it.
    h.get_all_by_label("Signed API")
        .find(|node| node.accesskit_node().toggled().is_some())
        .expect("the collection row")
        .click_secondary();
    h.run_steps(2);
    click(&mut h, "Collection Settings…");
    h.run_steps(3);
    click(&mut h, "Auth");
    choose(&mut h, "No Auth", "NTLM Auth");
    fill(&mut h, "Username", NTLM_USER);
    fill(&mut h, "Password", NTLM_PASSWORD);
    fill(&mut h, "Domain", NTLM_DOMAIN);
    no_unnamed_controls(&h, "the Collection Settings' NTLM form");
    button(&mut h, "Save");
    assert!(h.state().http.settings_dialog.is_none());
    let collection = std::fs::read_to_string(api.join("opencollection.yml")).unwrap();
    assert!(collection.contains("type: ntlm"), "{collection}");
    assert!(collection.contains("domain: CORP"), "{collection}");
    new_request(&mut h, "Inherited", "GET", &ntlm.url("/inherited"));
    choose(&mut h, "No Auth", "Inherit");
    let (status, body) = send(&mut h);
    assert_eq!((status, body["path"].as_str()), (200, Some("/inherited")));
    let tab = h.state().http.tabs.active_tab().unwrap();
    assert!(tab.warnings.is_empty(), "{:?}", tab.warnings);

    // NTLMv1 is off; the preference turns it on (an old server).
    let old = NtlmServer::start_with(NtlmSetup {
        v1_only: true,
        ..NtlmSetup::default()
    });
    new_request(&mut h, "Old server", "GET", &old.url("/old"));
    choose(&mut h, "No Auth", "Inherit");
    let (status, _) = send(&mut h);
    assert_eq!(status, 401, "NTLMv1 is not sent unless allowed");
    button(&mut h, "HTTP Client Preferences");
    assert!(h.state().http.prefs_dialog.is_some());
    h.get_all_by_label("Allow NTLMv1")
        .find(|node| node.accesskit_node().toggled().is_some())
        .expect("the Allow NTLMv1 checkbox")
        .click();
    h.run_steps(3);
    assert!(
        h.state()
            .http
            .prefs_dialog
            .as_ref()
            .unwrap()
            .prefs
            .allow_ntlm_v1
    );
    no_unnamed_controls(&h, "the HTTP Client Preferences");
    // Cancel: the test leaves the preferences file alone; Save would set
    // what follows.
    button(&mut h, "Cancel");
    h.state_mut().http.prefs.allow_ntlm_v1 = true;
    let (status, body) = send(&mut h);
    assert_eq!((status, body["version"].as_u64()), (200, Some(1)));
}

/// The standard AWS profiles again when the test ends.
struct Profiles;

impl Drop for Profiles {
    fn drop(&mut self) {
        phpide_http::aws::override_profiles(None);
    }
}

/// The request in front once it has finished: its status, or the error.
fn finished(h: &mut H) -> Result<u16, String> {
    step_until(h, "the request to finish", |h| {
        h.state()
            .http
            .tabs
            .active_tab()
            .is_some_and(|t| t.running.is_none() && t.outcome.is_some())
    });
    h.run_steps(3);
    match &h.state().http.tabs.active_tab().unwrap().outcome {
        Some(Outcome::Done(exchange)) => Ok(exchange.response.status),
        Some(Outcome::Failed(e)) => Err(e.clone()),
        None => Err("no outcome".into()),
    }
}

/// Send, then the MFA dialog, with the request waiting and the UI drawing.
fn send_until_mfa(h: &mut H) {
    button(h, "Send");
    step_until(h, "the MFA dialog", |h| {
        h.state().http.mfa.asks.waiting() && h.query_by_label("MFA Code").is_some()
    });
    h.run_steps(10);
    assert!(
        h.state()
            .http
            .tabs
            .active_tab()
            .is_some_and(|t| t.running.is_some()),
        "the request waits for the code"
    );
}

/// A profile whose role asks for MFA (`mfa_serial`): the code is asked
/// in a dialog while the request waits — Cancel, the request cancelled,
/// then the code, sent to STS with the serial; the role's keys are kept,
/// so the next request asks nothing.
#[test]
fn gate_http_auth_aws_mfa_dialog() {
    use std::sync::{Arc, Mutex};
    let codes = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = codes.clone();
    let sts = TestServer::start(move |req| {
        let host = req.header("host").unwrap_or_default().to_string();
        let checked = aws_verify(req, &format!("http://{host}{}", req.target), |id| {
            (id == "AKIDMFASOURCE").then(|| "mfa-source-secret".to_string())
        });
        let form = req.form();
        let f = |k: &str| {
            form.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        if checked.is_err() || f("SerialNumber") != "arn:aws:iam::1:mfa/gate" {
            return phpide_http::testing::Reply::text(403, "<Error><Message>no</Message></Error>");
        }
        seen.lock().unwrap().push(f("TokenCode"));
        if f("TokenCode") != "123456" {
            return phpide_http::testing::Reply::text(
                403,
                "<Error><Message>bad code</Message></Error>",
            );
        }
        phpide_http::testing::Reply::text(
            200,
            &format!(
                "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>{AWS_ACCESS_KEY}</AccessKeyId><SecretAccessKey>{AWS_SECRET_KEY}</SecretAccessKey><SessionToken>mfa-session</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"
            ),
        )
    });
    let server = TestServer::api();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("aws-config"),
        "[profile gate-source]\naws_access_key_id = AKIDMFASOURCE\naws_secret_access_key = mfa-source-secret\n\n\
         [profile gate-mfa]\nrole_arn = arn:aws:iam::1:role/Gate\nsource_profile = gate-source\nmfa_serial = arn:aws:iam::1:mfa/gate\nrole_session_name = gate-mfa-dialog\n",
    )
    .unwrap();
    phpide_http::aws::override_profiles(Some(phpide_http::aws::Profiles {
        credentials: None,
        config: Some(dir.path().join("aws-config")),
        sso_cache: None,
        sts_endpoint: Some(sts.url("")),
        sso_endpoint: None,
        oidc_endpoint: None,
        environment: Some(Default::default()),
    }));
    let _restore = Profiles;
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root);
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| h.state().http.scanned);
    h.run_steps(3);
    new_item(&mut h, "Collection…");
    fill(&mut h, "Name", "MFA API");
    button(&mut h, "Create");
    new_request(&mut h, "With MFA", "GET", &server.url("/auth/aws/mfa"));
    choose(&mut h, "No Auth", "AWS Sig v4");
    fill(&mut h, "Service", "s3");
    fill(&mut h, "Region", "eu-west-1");
    fill(&mut h, "Profile Name", "gate-mfa");

    // Cancel in the dialog: the request fails, STS is not called.
    send_until_mfa(&mut h);
    assert!(h
        .query_all_by_label_contains("arn:aws:iam::1:mfa/gate")
        .next()
        .is_some());
    no_unnamed_controls(&h, "the MFA dialog");
    button(&mut h, "Cancel");
    let e = finished(&mut h).unwrap_err();
    assert!(e.contains("no MFA code"), "{e}");
    assert!(!h.state().http.mfa.asks.waiting());

    // The request cancelled while the dialog is open: the dialog goes.
    send_until_mfa(&mut h);
    let cancel = h
        .state()
        .http
        .tabs
        .active_tab()
        .and_then(|t| t.running.as_ref())
        .map(|r| r.cancel.clone())
        .unwrap();
    cancel.cancel();
    step_until(&mut h, "the dialog to go", |h| {
        !h.state().http.mfa.asks.waiting() && h.query_by_label("MFA Code").is_none()
    });
    let _ = finished(&mut h);
    assert!(codes.lock().unwrap().is_empty());

    // The code: STS gets it, the request is signed with the role's keys.
    send_until_mfa(&mut h);
    fill(&mut h, "MFA Code", "123456");
    button(&mut h, "OK");
    assert_eq!(finished(&mut h), Ok(200));
    assert_eq!(codes.lock().unwrap().clone(), ["123456"]);

    // Kept: the next request asks nothing.
    button(&mut h, "Send");
    assert_eq!(finished(&mut h), Ok(200));
    assert!(h.query_by_label("MFA Code").is_none());
    assert_eq!(codes.lock().unwrap().len(), 1);
}
