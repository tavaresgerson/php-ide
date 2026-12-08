//! Gate of the HTTP Client's transport (L-22, L-23, L-24, L-26) against
//! in-process servers: the HTTP Client Preferences (a CA file), a
//! collection's settings (client certificate in a PFX file, HTTP version,
//! its own proxy) written to `bruno.json` and used by its requests, a
//! request's own HTTP version and the protocol shown with the response;
//! large bodies (shown by lines, searched, read into the tree in a thread,
//! kept in a file and read by pages, exported whole), images in every
//! format the preview reads, and a binary example kept as Bruno keeps it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::Format;
use phpide_http::model::Request;
use phpide_http::testing::net::{tls_dir, ProxyKind, TestProxy, TlsSetup, PASSPHRASE};
use phpide_http::testing::{Reply, TestRequest, TestServer};

use crate::http_client::tabs::{BodyKind, BodyView, Outcome};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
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

/// Clicks the button named `label` drawn last.
fn button(h: &mut H, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

/// Clicks whatever is named `label` drawn last.
fn click(h: &mut H, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .click();
    h.run_steps(3);
}

/// Opens the select named `select` and picks `choice`.
fn choose(h: &mut H, select: &str, choice: &str) {
    click(h, select);
    click(h, choice);
}

fn send(h: &mut H) {
    button(h, "Send");
    step_until(h, "the response", |h| {
        h.state()
            .http
            .tabs
            .active_tab()
            .is_some_and(|t| t.running.is_none() && t.outcome.is_some())
    });
    h.run_steps(3);
}

fn outcome_text(h: &H) -> Result<String, String> {
    match &h.state().http.tabs.active_tab().expect("a tab").outcome {
        Some(Outcome::Done(e)) => Ok(String::from_utf8_lossy(&e.response.body).into_owned()),
        Some(Outcome::Failed(e)) => Err(e.clone()),
        None => Err("no response".into()),
    }
}

fn no_unnamed_controls(h: &H, place: &str) {
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in {place}: {unnamed:#?}"
    );
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn echo(req: &TestRequest) -> Reply {
    Reply::text(
        200,
        &format!(
            "{} {} {} cert={}",
            req.version, req.method, req.target, req.client_cert
        ),
    )
}

/// A project with a `.bru` collection and a request to `url`, open in a
/// tab; the HTTP Client's preferences in `prefs` (this test's own).
fn project(url: &str, prefs: &Path) -> (tempfile::TempDir, PathBuf, PathBuf, H) {
    crate::http_client::transport::use_file(prefs);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let api = root.join("http/api");
    let c = phpide_http::collection::create_collection(&api, "Secure API", Format::Bru).unwrap();
    let path = phpide_http::ops::create_request(&c, &api, Request::new("Who", "GET", url)).unwrap();
    let mut h = harness(&root, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| h.state().http.scanned);
    assert!(crate::http_client::open_request(h.state_mut(), &path));
    h.run_steps(3);
    (dir, api, path, h)
}

#[test]
fn gate_http_preferences_collection_transport_and_versions() {
    let secure = TestServer::tls(
        TlsSetup {
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            client_auth: true,
        },
        echo,
    );
    let proxy = TestProxy::start(ProxyKind::Http, Some(("me", "pw")));
    let prefs_dir = tempfile::tempdir().unwrap();
    let prefs = prefs_dir.path().join("http-client.json");
    let (_dir, api, request, mut h) = project(&secure.https_url("/who"), &prefs);
    std::fs::create_dir_all(api.join("certs")).unwrap();
    std::fs::copy(tls_dir().join("client.p12"), api.join("certs/me.p12")).unwrap();

    // The test CA is unknown: the error says what to do.
    send(&mut h);
    let error = outcome_text(&h).unwrap_err();
    assert!(error.contains("CA"), "{error}");

    // HTTP Client Preferences: the CA file.
    button(&mut h, "HTTP Client Preferences");
    assert!(h.state().http.prefs_dialog.is_some());
    click(&mut h, "Certificates");
    no_unnamed_controls(&h, "the HTTP Client Preferences");
    let ca = tls_dir().join("ca.pem");
    fill(&mut h, "CA certificate file", &ca.display().to_string());
    click(&mut h, "Proxy");
    no_unnamed_controls(&h, "the proxy preferences");
    button(&mut h, "Save");
    assert!(h.state().http.prefs_dialog.is_none());
    assert_eq!(h.state().http.prefs.ca_file, ca.display().to_string());
    let saved = read(&prefs);
    assert!(saved.contains("\"filePath\""), "{saved}");

    // Trusted now; the server wants a client certificate.
    send(&mut h);
    let error = outcome_text(&h).unwrap_err();
    assert!(error.contains("TLS"), "{error}");

    // The collection's settings: a PFX certificate, HTTP/1.1, its proxy.
    crate::http_client::settings::open(h.state_mut(), &api);
    h.run_steps(5);
    click(&mut h, "Client Certificates");
    button(&mut h, "Add Client Certificate");
    fill(&mut h, "Certificate 1 domain", "localhost");
    choose(&mut h, "Certificate 1 type", "PKCS#12 (PFX)");
    fill(&mut h, "Certificate 1 pfx file", "certs/me.p12");
    fill(&mut h, "Certificate 1 passphrase", PASSPHRASE);
    no_unnamed_controls(&h, "the collection's client certificates");
    click(&mut h, "HTTP");
    choose(&mut h, "HTTP version", "HTTP/1.1");
    click(&mut h, "Proxy");
    choose(&mut h, "Collection proxy", "On (this proxy)");
    fill(&mut h, "Proxy host", "127.0.0.1");
    fill(&mut h, "Proxy port", &proxy.addr.port().to_string());
    fill(&mut h, "Proxy username", "me");
    fill(&mut h, "Proxy password", "pw");
    no_unnamed_controls(&h, "the collection's proxy");
    button(&mut h, "Save");
    assert!(h.state().http.settings_dialog.is_none());
    let json = read(&api.join("bruno.json"));
    assert!(json.contains("\"pfxFilePath\": \"certs/me.p12\""), "{json}");
    assert!(json.contains("\"version\": \"http1\""), "{json}");
    assert!(json.contains("\"inherit\": false"), "{json}");
    assert!(json.contains("\"name\": \"Secure API\""), "{json}");

    // The request goes through the proxy, with the certificate, in HTTP/1.1.
    send(&mut h);
    let body = outcome_text(&h).unwrap();
    assert_eq!(body, "HTTP/1.1 GET /who cert=true");
    assert!(
        h.query_by_label("HTTP/1.1").is_some(),
        "the protocol is shown"
    );
    let seen = proxy.seen();
    assert!(
        seen.iter().any(|s| s.starts_with("CONNECT localhost:")),
        "{seen:?}"
    );

    // The request's own version: HTTP/2, saved in the request.
    click(&mut h, "Settings");
    choose(
        &mut h,
        "HTTP version",
        "HTTP/2 (h2c prior knowledge for http://)",
    );
    no_unnamed_controls(&h, "the request's settings");
    send(&mut h);
    assert!(outcome_text(&h).unwrap().starts_with("HTTP/2 GET /who"));
    assert!(
        h.query_by_label("HTTP/2").is_some(),
        "the protocol is shown"
    );
    crate::http_client::save_tab(h.state_mut(), 0);
    h.run_steps(3);
    let bru = read(&request);
    assert!(bru.contains("httpVersion: http2"), "{bru}");
}

/// Images of every format the preview reads, made here.
fn image_bytes(format: image::ImageFormat) -> Vec<u8> {
    let mut img = image::RgbaImage::new(4, 4);
    for (x, y, p) in img.enumerate_pixels_mut() {
        *p = if (x + y) % 2 == 0 {
            image::Rgba([59, 130, 246, 255])
        } else {
            image::Rgba([245, 158, 11, 255])
        };
    }
    let img = if format == image::ImageFormat::Jpeg {
        image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(img).to_rgb8())
    } else {
        image::DynamicImage::ImageRgba8(img)
    };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, format).expect("encode a test image");
    out.into_inner()
}

/// Three frames of 4×4, shown 50, 100 and 50 ms.
fn animated_gif() -> Vec<u8> {
    use image::codecs::gif::{GifEncoder, Repeat};
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut out);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for (i, ms) in [50u32, 100, 50].into_iter().enumerate() {
            let color = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]][i];
            let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(color));
            let frame =
                image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(ms, 1));
            encoder.encode_frame(frame).unwrap();
        }
    }
    out
}

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="4"><rect width="8" height="4" fill="#3b82f6"/><text x="1" y="3" font-size="3">a</text></svg>"##;

fn big_json() -> String {
    let items: Vec<String> = (0..60_000)
        .map(|i| format!(r#"{{"id":{i},"name":"item-{i}","tags":["a","b"]}}"#))
        .collect();
    format!("[{}]", items.join(","))
}

fn big_text() -> Vec<u8> {
    (0..300_000u32)
        .flat_map(|i| format!("line {i:08} of the large body\n").into_bytes())
        .collect()
}

fn media(req: &TestRequest) -> Reply {
    use image::ImageFormat as F;
    let image = |ct: &str, f| Reply::bytes(200, ct, image_bytes(f));
    match req.path() {
        "/big.json" => Reply::bytes(200, "application/json", big_json().into_bytes()),
        "/big.txt" => Reply::bytes(200, "text/plain", big_text()),
        "/a.png" => image("image/png", F::Png),
        "/a.jpg" => image("image/jpeg", F::Jpeg),
        "/a.gif" => image("image/gif", F::Gif),
        "/a.webp" => image("image/webp", F::WebP),
        "/a.bmp" => image("image/bmp", F::Bmp),
        "/a.ico" => image("image/x-icon", F::Ico),
        // An image the server does not say is one.
        "/sniffed" => image("application/octet-stream", F::Png),
        "/anim.gif" => Reply::bytes(200, "image/gif", animated_gif()),
        "/a.svg" => Reply::bytes(200, "image/svg+xml", SVG.as_bytes().to_vec()),
        _ => Reply::text(404, "no"),
    }
}

fn exchange(h: &H) -> &crate::http_client::tabs::Exchange {
    match &h.state().http.tabs.active_tab().expect("a tab").outcome {
        Some(Outcome::Done(e)) => e,
        Some(Outcome::Failed(e)) => panic!("the request failed: {e}"),
        None => panic!("no response"),
    }
}

fn exchange_mut(h: &mut H) -> &mut crate::http_client::tabs::Exchange {
    match &mut h
        .state_mut()
        .http
        .tabs
        .active_tab_mut()
        .expect("a tab")
        .outcome
    {
        Some(Outcome::Done(e)) => e,
        _ => panic!("no response"),
    }
}

#[test]
fn gate_http_large_bodies_images_and_binary_examples() {
    let server = TestServer::start(media);
    let prefs_dir = tempfile::tempdir().unwrap();
    let (dir, _api, request, mut h) =
        project(&server.url("/big.json"), &prefs_dir.path().join("p.json"));

    // Several megabytes of JSON: pretty-printed in the request's thread,
    // shown by lines; a frame stays quick.
    send(&mut h);
    let e = exchange(&h);
    assert_eq!(e.kind, BodyKind::Json);
    assert!(
        e.json.is_none() && e.json_later,
        "the tree waits for the Tree"
    );
    let lines = e.pretty.lines.len();
    assert!(lines > 400_000, "{lines} lines");
    assert!(h.query_by_label(&format!("{lines} lines")).is_some());
    let started = Instant::now();
    h.run_steps(3);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "three frames took {:?}",
        started.elapsed()
    );
    // The search runs in a thread; Next goes to the match.
    fill(&mut h, "Search in the response", "item-59999");
    step_until(&mut h, "the search", |h| {
        !exchange(h).search.running && !exchange(h).search.matches.is_empty()
    });
    h.run_steps(2);
    assert!(h.query_by_label_contains("match 1 of 1").is_some());
    button(&mut h, "Next match");
    // The tree, read in a thread, then by rows.
    click(&mut h, "Tree");
    step_until(&mut h, "the JSON tree", |h| exchange(h).json.is_some());
    h.run_steps(3);
    assert!(h.query_by_label("(root)").is_some());
    assert!(h.query_by_label("[0]").is_some());
    click(&mut h, "[0]");
    assert!(h.query_by_label("name").is_some());
    no_unnamed_controls(&h, "the JSON tree");

    // Beyond memory: the body in a file, read by pages, exported whole.
    h.state_mut().http.spill_after = 1 << 20;
    fill(&mut h, "URL", &server.url("/big.txt"));
    send(&mut h);
    let e = exchange(&h);
    let file = e.response.body_file.clone().expect("the body in a file");
    assert_eq!(file.len(), big_text().len() as u64);
    let pages = e.pages.as_ref().unwrap().count;
    assert_eq!(pages, big_text().len().div_ceil(4 << 20));
    assert!(e.raw.text.starts_with("line 00000000 of"));
    click(&mut h, "Raw");
    button(&mut h, "Next Page");
    step_until(&mut h, "page 2", |h| {
        exchange(h)
            .pages
            .as_ref()
            .is_some_and(|p| p.page == 1 && !p.loading())
    });
    h.run_steps(2);
    let page_two = exchange(&h).raw.text.clone();
    let expected = &big_text()[4 << 20..];
    assert!(expected.starts_with(&page_two.as_bytes()[..64]));
    assert!(h.query_by_label_contains("page 2 of").is_some());
    // Saving it as an example says why not.
    button(&mut h, "Save as Example");
    let status = h.state().http.tabs.active_tab().unwrap().status.clone();
    assert!(status.contains("too large"), "{status}");
    // Export Response to File… writes all of it.
    let out = dir.path().join("out/big.txt");
    crate::http_client::dialogs::open_save_response(h.state_mut(), 0);
    h.run_steps(3);
    fill(&mut h, "File", &out.display().to_string());
    button(&mut h, "Save");
    assert_eq!(std::fs::read(&out).unwrap(), big_text());

    // Beyond memory, JSON: indented into another file in a thread and
    // shown by pages; the search covers all of the body and goes to the
    // page of each match.
    fill(&mut h, "URL", &server.url("/big.json"));
    send(&mut h);
    assert!(exchange(&h).pages.is_some(), "the body in a file");
    click(&mut h, "Pretty");
    step_until(&mut h, "the indented pages", |h| {
        exchange(h)
            .pretty_pages
            .as_ref()
            .is_some_and(|p| !p.loading() && p.count >= 2)
    });
    h.run_steps(3);
    assert!(
        exchange(&h)
            .pretty
            .text
            .starts_with("[\n  {\n    \"id\": 0,"),
        "{}",
        &exchange(&h).pretty.text[..80]
    );
    fill(&mut h, "Search in the response", "item-59999");
    step_until(&mut h, "the search of the whole body", |h| {
        !exchange(h).search.running && !exchange(h).search.matches.is_empty()
    });
    h.run_steps(2);
    assert!(exchange(&h).search.whole);
    assert!(h
        .query_by_label_contains("match 1 of 1 in the whole body")
        .is_some());
    button(&mut h, "Next match");
    step_until(&mut h, "the page of the match", |h| {
        let e = exchange(h);
        e.pretty_pages.as_ref().is_some_and(|p| !p.loading())
            && e.pretty.text.contains("\"item-59999\"")
    });
    let last = exchange(&h).pretty_pages.as_ref().unwrap();
    assert_eq!(last.page + 1, last.count, "the last page");
    // The limit is the preferences' own.
    assert_eq!(
        phpide_http::config::Preferences::default().spill_after(),
        64 << 20
    );

    // Images: every format, decoded off the UI thread.
    h.state_mut().http.spill_after = 64 << 20;
    for (path, size) in [
        ("/a.png", "4 × 4 px"),
        ("/a.jpg", "4 × 4 px"),
        ("/a.gif", "4 × 4 px"),
        ("/a.webp", "4 × 4 px"),
        ("/a.bmp", "4 × 4 px"),
        ("/a.ico", "4 × 4 px"),
        ("/sniffed", "4 × 4 px"),
        // Drawn at up to four times its size.
        ("/a.svg", "32 × 16 px"),
    ] {
        fill(&mut h, "URL", &server.url(path));
        send(&mut h);
        let tab = h.state().http.tabs.active_tab().unwrap();
        assert_eq!(tab.body_view, BodyView::Preview, "{path}");
        let e = exchange(&h);
        assert_eq!(e.kind, BodyKind::Image, "{path}");
        assert!(e.image_failed.is_none(), "{path}: {:?}", e.image_failed);
        h.run_steps(2);
        assert!(!exchange_mut(&mut h).frames.is_empty(), "{path}");
        assert!(h.query_by_label(size).is_some(), "{path}: {size}");
        assert!(h.query_by_label("Response image").is_some(), "{path}");
    }

    // An animated GIF: all its frames, with their delays.
    fill(&mut h, "URL", &server.url("/anim.gif"));
    send(&mut h);
    step_until(&mut h, "the frames", |h| {
        let e = exchange(h);
        e.decoded.is_empty() && e.frames.len() == 3
    });
    h.run_steps(2);
    let delays: Vec<u128> = exchange(&h)
        .frames
        .iter()
        .map(|f| f.1.as_millis())
        .collect();
    assert_eq!(delays, [50, 100, 50]);
    assert!(exchange(&h).animation_start.is_some(), "it plays");
    assert!(h.query_by_label("4 × 4 px · 3 frames").is_some());

    // A binary example keeps the bytes, in base64, as Bruno does.
    fill(&mut h, "URL", &server.url("/a.png"));
    send(&mut h);
    button(&mut h, "Save as Example");
    let bru = read(&request);
    use base64::Engine;
    let b64 =
        base64::engine::general_purpose::STANDARD.encode(image_bytes(image::ImageFormat::Png));
    assert!(
        bru.contains(&format!(
            "    body: {{\n      type: binary\n      content: '''\n        {b64}\n      '''\n    }}"
        )),
        "{bru}"
    );
    let file = phpide_http::collection::File::<Request>::open(Format::Bru, &request).unwrap();
    let example = &file.value.examples[0];
    assert_eq!(example.response.body_type, "binary");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&example.response.body)
            .unwrap(),
        image_bytes(image::ImageFormat::Png)
    );
    click(&mut h, "Examples 1");
    assert!(h.query_by_label("Example response image").is_some());
    assert!(h.query_by_label_contains("Binary body:").is_some());
}

/// The HTTP Client Preferences: a PAC file decides the proxy.
#[test]
fn gate_http_pac_preferences() {
    let origin = TestServer::start(echo);
    let proxy = TestProxy::start(ProxyKind::Http, None);
    let pac = format!(
        "function FindProxyForURL(url, host) {{ return 'PROXY {}; DIRECT'; }}",
        proxy.addr
    );
    let pac_server = TestServer::start(move |_| Reply::text(200, &pac));
    let prefs_dir = tempfile::tempdir().unwrap();
    let prefs = prefs_dir.path().join("http-client.json");
    let (_dir, _api, _request, mut h) = project(&origin.url("/pac"), &prefs);
    button(&mut h, "HTTP Client Preferences");
    click(&mut h, "Proxy");
    choose(&mut h, "Proxy mode", "Automatic configuration (PAC file)");
    fill(&mut h, "PAC file URL", &pac_server.url("/proxy.pac"));
    // The test's addresses are local: through the proxy too.
    click(&mut h, "Local addresses go direct");
    no_unnamed_controls(&h, "the PAC preferences");
    button(&mut h, "Save");
    assert!(h.state().http.prefs_dialog.is_none());
    let saved = read(&prefs);
    assert!(saved.contains("\"mode\": \"pac\""), "{saved}");
    send(&mut h);
    assert_eq!(outcome_text(&h).unwrap(), "HTTP/1.1 GET /pac cert=false");
    let seen = proxy.seen();
    assert!(seen.iter().any(|s| s.ends_with("/pac")), "{seen:?}");
}
